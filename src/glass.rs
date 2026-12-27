//! Frosted glass behind round shapes: Windows blurs whatever is behind our window, and each pane cuts
//! a rounded piece out of that. It has a window of its own, below the one that is drawn on.
use crate::render::Rect;
use std::ffi::c_void;
use windows::{
    System::DispatcherQueueController,
    UI::Composition::{
        Compositor, CompositionBrush, CompositionRoundedRectangleGeometry, ContainerVisual, Desktop::DesktopWindowTarget, SpriteVisual,
    },
    Win32::{
        Foundation::*,
        System::{
            LibraryLoader::{GetModuleHandleW, GetProcAddress},
            WinRT::{Composition::ICompositorDesktopInterop, CreateDispatcherQueueController, DQTAT_COM_NONE, DQTYPE_THREAD_CURRENT, DispatcherQueueOptions},
        },
        UI::WindowsAndMessaging::*,
    },
    core::{BOOL, Interface, Result, s, w},
};
use windows::Foundation::Numerics::{Vector2, Vector3};

pub struct Glass {
    pub hwnd: HWND,
    maker: Compositor,
    brush: CompositionBrush,
    root: ContainerVisual,
    panes: Vec<(SpriteVisual, CompositionRoundedRectangleGeometry)>,
    last: Vec<(Rect, f32, f32)>,
    _target: DesktopWindowTarget,
}

/// Lets the window use what is behind it.
fn allow(h: HWND) -> Result<()> {
    #[repr(C)]
    struct Policy(i32, i32, u32, i32);
    #[repr(C)]
    struct Attribute(i32, *mut c_void, usize);
    type Set = unsafe extern "system" fn(HWND, *mut Attribute) -> BOOL;
    unsafe {
        let f = GetProcAddress(GetModuleHandleW(w!("user32.dll"))?, s!("SetWindowCompositionAttribute")).ok_or(E_NOTIMPL)?;
        let f: Set = std::mem::transmute(f);
        // 5 is "host backdrop", 19 the attribute that takes it.
        let mut p = Policy(5, 0, 0, 0);
        f(h, &mut Attribute(19, (&raw mut p).cast(), size_of::<Policy>())).ok()
    }
}

extern "system" fn wndproc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(h, m, wp, lp) }
}

thread_local!(static QUEUE: std::cell::RefCell<Option<DispatcherQueueController>> = const { std::cell::RefCell::new(None) });

impl Glass {
    /// Fails on versions of Windows that can't do this; everything must also look right without.
    pub fn new() -> Result<Self> {
        unsafe {
            QUEUE.with(|q| -> Result<()> {
                if q.borrow().is_none() {
                    let o = DispatcherQueueOptions { dwSize: size_of::<DispatcherQueueOptions>() as u32, threadType: DQTYPE_THREAD_CURRENT, apartmentType: DQTAT_COM_NONE };
                    *q.borrow_mut() = Some(CreateDispatcherQueueController(o)?);
                }
                Ok(())
            })?;
            let inst: HINSTANCE = GetModuleHandleW(None)?.into();
            let class = w!("NotchGlass");
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst, lpszClassName: class, ..Default::default() });
            let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOREDIRECTIONBITMAP;
            let hwnd = CreateWindowExW(ex, class, w!("Notch glass"), WS_POPUP, 0, 0, 1, 1, None, None, Some(inst), None)?;
            SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)?;
            allow(hwnd)?;
            let maker = Compositor::new()?;
            let target = maker.cast::<ICompositorDesktopInterop>()?.CreateDesktopWindowTarget(hwnd, false)?;
            let root = maker.CreateContainerVisual()?;
            target.SetRoot(&root)?;
            let brush = maker.CreateHostBackdropBrush()?.cast()?;
            Ok(Self { hwnd, maker, brush, root, panes: vec![], last: vec![], _target: target })
        }
    }

    /// Puts a pane behind each shape: its place, corner radius and strength.
    pub fn set(&mut self, shapes: &[(Rect, f32, f32)], scale: f32) -> Result<()> {
        let same = |a: &(Rect, f32, f32), b: &(Rect, f32, f32)| (a.0.x, a.0.y, a.0.w, a.0.h, a.1, a.2) == (b.0.x, b.0.y, b.0.w, b.0.h, b.1, b.2);
        if self.last.len() == shapes.len() && self.last.iter().zip(shapes).all(|(a, b)| same(a, b)) {
            return Ok(());
        }
        while self.panes.len() < shapes.len() {
            let v = self.maker.CreateSpriteVisual()?;
            let g = self.maker.CreateRoundedRectangleGeometry()?;
            v.SetBrush(&self.brush)?;
            v.SetClip(&self.maker.CreateGeometricClipWithGeometry(&g)?)?;
            self.root.Children()?.InsertAtTop(&v)?;
            self.panes.push((v, g));
        }
        for (i, (v, g)) in self.panes.iter().enumerate() {
            let Some((r, radius, a)) = shapes.get(i) else {
                v.SetOpacity(0.)?;
                continue;
            };
            let size = Vector2 { x: r.w * scale, y: r.h * scale };
            v.SetOffset(Vector3 { x: r.x * scale, y: r.y * scale, z: 0. })?;
            v.SetSize(size)?;
            v.SetOpacity(*a)?;
            g.SetSize(size)?;
            g.SetCornerRadius(Vector2 { x: radius * scale, y: radius * scale })?;
        }
        self.last = shapes.to_vec();
        Ok(())
    }
}
impl Drop for Glass {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Gdi::CreateSolidBrush;
    use std::time::{Duration, Instant};

    /// Shows the glass over coloured stripes for a moment, to be looked at.
    #[test]
    fn shows() {
        if std::env::var_os("NOTCH_GLASS").is_none() {
            return;
        }
        crate::system::use_com();
        unsafe {
            for (i, c) in [0x4080F0u32, 0xF0F0F0, 0x30A050, 0xD05090].iter().cycle().take(14).enumerate() {
                let name = windows::core::HSTRING::from(format!("Stripe{i}"));
                RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(wndproc), lpszClassName: windows::core::PCWSTR(name.as_ptr()), hbrBackground: CreateSolidBrush(COLORREF(*c)), ..Default::default() });
                CreateWindowExW(WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, &name, w!(""), WS_POPUP | WS_VISIBLE, 540 + i as i32 * 60, 900, 60, 80, None, None, None, None).unwrap();
            }
            let mut g = Glass::new().unwrap();
            SetWindowPos(g.hwnd, Some(HWND_TOPMOST), 540, 900, 840, 80, SWP_NOACTIVATE | SWP_SHOWWINDOW).unwrap();
            g.set(&[(Rect::new(20., 18., 300., 44.), 22., 1.), (Rect::new(500., 18., 300., 44.), 22., 1.)], 1.).unwrap();
            let (t, mut m) = (Instant::now(), MSG::default());
            while t.elapsed() < Duration::from_secs(4) {
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&m);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}
