//! Live pictures of windows. Windows draws them on top of ours and keeps them up to date by itself,
//! so nothing is ever captured or copied here.
use crate::render::Rect;
use std::collections::HashMap;
use windows::Win32::{Foundation::*, Graphics::Dwm::*, UI::WindowsAndMessaging::IsIconic};

/// A window, the room for its picture, and how strongly it shows.
pub type Shot = (isize, Rect, f32);

pub struct Thumbs {
    into: HWND,
    all: HashMap<isize, (isize, Option<(RECT, u8)>)>,
}

/// The largest place inside `room` with the shape of the window, in pixels.
fn fit(room: Rect, (w, h): (i32, i32), scale: f32) -> RECT {
    let (w, h) = (w.max(1) as f32, h.max(1) as f32);
    let k = (room.w * scale / w).min(room.h * scale / h);
    let (w, h) = (w * k, h * k);
    let (x, y) = (room.x * scale + (room.w * scale - w) / 2., room.y * scale + (room.h * scale - h) / 2.);
    RECT { left: x.round() as i32, top: y.round() as i32, right: (x + w).round() as i32, bottom: (y + h).round() as i32 }
}

/// Windows has no picture of a minimised window.
pub fn has(id: isize) -> bool {
    !unsafe { IsIconic(HWND(id as _)) }.as_bool()
}

impl Thumbs {
    pub fn new(into: HWND) -> Self {
        Self { into, all: HashMap::new() }
    }

    /// Shows exactly these.
    pub fn set(&mut self, shots: &[Shot], scale: f32) {
        self.all.retain(|id, t| {
            let keep = shots.iter().any(|s| s.0 == *id);
            if !keep {
                let _ = unsafe { DwmUnregisterThumbnail(t.0) };
            }
            keep
        });
        for (id, room, a) in shots {
            if !self.all.contains_key(id) {
                // A window may close at any moment; its card is simply empty then.
                let Ok(t) = (unsafe { DwmRegisterThumbnail(self.into, HWND(*id as _)) }) else { continue };
                self.all.insert(*id, (t, None));
            }
            let Some((t, last)) = self.all.get_mut(id) else { continue };
            let Ok(size) = (unsafe { DwmQueryThumbnailSourceSize(*t) }) else { continue };
            let now = (fit(*room, (size.cx, size.cy), scale), (a.clamp(0., 1.) * 255.) as u8);
            if *last == Some(now) {
                continue;
            }
            let p = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_OPACITY | DWM_TNP_VISIBLE,
                rcDestination: now.0,
                opacity: now.1,
                fVisible: true.into(),
                ..Default::default()
            };
            if unsafe { DwmUpdateThumbnailProperties(*t, &p) }.is_ok() {
                *last = Some(now);
            }
        }
    }
}
impl Drop for Thumbs {
    fn drop(&mut self) {
        self.set(&[], 1.);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{render::Renderer, system};
    use windows::{
        Win32::{Graphics::Gdi::*, UI::WindowsAndMessaging::*},
        core::w,
    };

    /// Shows a red window's picture inside a window like the bar's for a moment, and looks at that spot.
    /// Run with NOTCH_THUMBS=1.
    #[test]
    fn picture_lies_on_top() {
        if std::env::var_os("NOTCH_THUMBS").is_none() {
            return;
        }
        system::use_com();
        unsafe {
            let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let red = CreateSolidBrush(COLORREF(0x0000FF));
            extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
                unsafe { DefWindowProcW(h, m, wp, lp) }
            }
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), lpszClassName: w!("NotchRed"), hbrBackground: red, ..Default::default() });
            let ex = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            // The source lies at the lower right, the bar's stand-in above it to the left.
            let from = CreateWindowExW(ex, w!("NotchRed"), w!(""), WS_POPUP, 700, 500, 200, 200, None, None, None, None).unwrap();
            let layered = ex | WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOREDIRECTIONBITMAP;
            let into = CreateWindowExW(layered, w!("STATIC"), w!(""), WS_POPUP, 300, 300, 300, 150, None, None, None, None).unwrap();
            SetLayeredWindowAttributes(into, COLORREF(0), 255, LWA_ALPHA).unwrap();
            let r = Renderer::new(into, 300, 150, 1.).unwrap();
            r.begin();
            r.round(Rect::new(0., 0., 300., 150.), 0., [0., 0., 1.], 1.);
            r.end().unwrap();
            let _ = ShowWindow(from, SW_SHOWNOACTIVATE);
            let _ = ShowWindow(into, SW_SHOWNOACTIVATE);
            let mut t = Thumbs::new(into);
            t.set(&[(from.0 as isize, Rect::new(20., 20., 100., 100.), 1.)], 1.);
            let turn = |ms: u64| {
                let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
                let mut m = MSG::default();
                while std::time::Instant::now() < end {
                    while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                        DispatchMessageW(&m);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            };
            let at = |x, y| {
                let dc = GetDC(None);
                let c = GetPixel(dc, x, y).0;
                ReleaseDC(None, dc);
                c
            };
            turn(500);
            let (inside, beside) = (at(370, 370), at(550, 370));
            t.set(&[], 1.);
            turn(200);
            let after = at(370, 370);
            let _ = DestroyWindow(from);
            let _ = DestroyWindow(into);
            println!("inside {inside:06x}, beside {beside:06x}, after {after:06x}");
            assert!(inside == 0x0000FF && beside == 0xFF0000 && after == 0xFF0000);
        }
    }

    #[test]
    fn pictures_keep_their_shape() {
        let r = fit(Rect::new(10., 20., 200., 100.), (1920, 1080), 2.);
        assert_eq!((r.top, r.bottom), (40, 240));
        assert!(((r.right - r.left) as f32 / 200. - 1920. / 1080.).abs() < 0.02);
        assert!((r.left - 20 - (420 - r.right)).abs() <= 1);
        // A tall window, and one that has no size yet.
        let r = fit(Rect::new(0., 0., 200., 100.), (300, 900), 1.);
        assert!(r.bottom - r.top == 100 && (33..=34).contains(&(r.right - r.left)));
        fit(Rect::new(0., 0., 200., 100.), (0, 0), 1.);
    }
}
