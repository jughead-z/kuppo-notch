//! The small icons apps keep next to the clock. Windows 10 has no way to ask for them, so they are read
//! from the lists its own bar shows, and pressed there, which works while that bar is out of sight.
use std::ffi::c_void;
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{Diagnostics::Debug::ReadProcessMemory, Memory::*, Threading::*},
        UI::{Controls::*, WindowsAndMessaging::*},
    },
    core::{BOOL, w},
};

#[derive(Clone, PartialEq, Debug)]
pub struct Small {
    /// The app's window and its own number for the icon: together they name it.
    owner: isize,
    id: u32,
    icon: isize,
    pub tip: String,
}
impl Small {
    /// Changes with the picture, so a new one is loaded when an app changes its icon.
    pub fn picture(&self) -> String {
        format!("small {} {} {}", self.owner, self.id, self.icon)
    }
}

/// The start of what Windows keeps for each icon.
#[repr(C)]
#[derive(Clone, Copy)]
struct Kept {
    owner: isize,
    id: u32,
    message: u32,
    _state: [u32; 2],
    icon: isize,
}

/// A little memory inside Explorer, which the lists write their answers to.
struct Desk {
    process: HANDLE,
    room: *mut c_void,
}
impl Desk {
    fn new(list: HWND) -> Option<Self> {
        unsafe {
            let mut pid = 0;
            GetWindowThreadProcessId(list, Some(&mut pid));
            let process = OpenProcess(PROCESS_VM_OPERATION | PROCESS_VM_READ, false, pid).ok()?;
            let room = VirtualAllocEx(process, None, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            let desk = Self { process, room };
            (!room.is_null()).then_some(desk)
        }
    }
    fn read<T: Copy>(&self, at: *const c_void) -> Option<T> {
        unsafe {
            let mut v = std::mem::MaybeUninit::<T>::uninit();
            ReadProcessMemory(self.process, at, v.as_mut_ptr().cast(), size_of::<T>(), None).ok()?;
            Some(v.assume_init())
        }
    }
    /// Asks a list; a stuck Explorer must not stop us.
    fn ask(&self, list: HWND, m: u32, wp: usize) -> Option<isize> {
        let mut out = 0usize;
        let r = unsafe { SendMessageTimeoutW(list, m, WPARAM(wp), LPARAM(self.room as isize), SMTO_ABORTIFHUNG, 300, Some(&mut out)) };
        (r.0 != 0).then_some(out as isize)
    }
    fn button(&self, list: HWND, i: usize) -> Option<(TBBUTTON, Kept)> {
        self.ask(list, TB_GETBUTTON, i)?;
        let b: TBBUTTON = self.read(self.room)?;
        Some((b, self.read(b.dwData as *const c_void)?))
    }
}
impl Drop for Desk {
    fn drop(&mut self) {
        unsafe {
            if !self.room.is_null() {
                let _ = VirtualFreeEx(self.process, self.room, 0, MEM_RELEASE);
            }
            let _ = CloseHandle(self.process);
        }
    }
}

fn lists() -> Vec<HWND> {
    unsafe extern "system" fn each(h: HWND, out: LPARAM) -> BOOL {
        let mut b = [0u16; 32];
        let n = unsafe { GetClassNameW(h, &mut b) }.max(0) as usize;
        if String::from_utf16_lossy(&b[..n]) == "ToolbarWindow32" {
            unsafe { (*(out.0 as *mut Vec<HWND>)).push(h) };
        }
        true.into()
    }
    let mut all: Vec<HWND> = vec![];
    unsafe {
        let out = LPARAM(&raw mut all as isize);
        let bar = FindWindowW(w!("Shell_TrayWnd"), None).and_then(|t| FindWindowExW(Some(t), None, w!("TrayNotifyWnd"), None));
        for top in [bar, FindWindowW(w!("NotifyIconOverflowWindow"), None)].into_iter().flatten() {
            let _ = EnumChildWindows(Some(top), Some(each), out);
        }
    }
    all
}

/// Every small icon that is there now, the ones Windows always shows first.
pub fn all() -> Vec<Small> {
    let mut out: Vec<Small> = vec![];
    for list in lists() {
        let Some(desk) = Desk::new(list) else { continue };
        for i in 0..desk.ask(list, TB_BUTTONCOUNT, 0).unwrap_or(0).clamp(0, 100) as usize {
            let Some((b, k)) = desk.button(list, i) else { continue };
            // Hidden ones, and what crashed apps left behind.
            let gone = b.fsState & TBSTATE_HIDDEN as u8 != 0 || k.icon == 0 || !unsafe { IsWindow(Some(HWND(k.owner as _))) }.as_bool();
            if gone || out.iter().any(|s| (s.owner, s.id) == (k.owner, k.id)) {
                continue;
            }
            let long = desk.ask(list, TB_GETBUTTONTEXTW, b.idCommand as usize).unwrap_or(0).clamp(0, 256) as usize;
            let text: [u16; 256] = if long > 0 { desk.read(desk.room).unwrap_or([0; 256]) } else { [0; 256] };
            out.push(Small { owner: k.owner, id: k.id, icon: k.icon, tip: String::from_utf16_lossy(&text[..long]) });
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq)]
pub enum Press {
    Left,
    Double,
    Right,
}
/// Presses an icon as if on the Windows bar, so each app gets exactly what it expects.
pub fn press(s: &Small, how: Press) {
    for list in lists() {
        let Some(desk) = Desk::new(list) else { continue };
        for i in 0..desk.ask(list, TB_BUTTONCOUNT, 0).unwrap_or(0).clamp(0, 100) as usize {
            if !desk.button(list, i).is_some_and(|(_, k)| (k.owner, k.id) == (s.owner, s.id)) {
                continue;
            }
            desk.ask(list, TB_GETITEMRECT, i);
            let Some(r) = desk.read::<RECT>(desk.room) else { return };
            let at = LPARAM(((r.top + r.bottom) / 2 << 16 | (r.left + r.right) / 2) as isize);
            let all: &[(u32, usize)] = match how {
                Press::Left => &[(WM_MOUSEMOVE, 0), (WM_LBUTTONDOWN, 1), (WM_LBUTTONUP, 0)],
                Press::Double => &[(WM_LBUTTONDBLCLK, 1), (WM_LBUTTONUP, 0)],
                Press::Right => &[(WM_MOUSEMOVE, 0), (WM_RBUTTONDOWN, 2), (WM_RBUTTONUP, 0)],
            };
            unsafe {
                // Lets the app bring its window or menu to the front.
                let _ = AllowSetForegroundWindow(ASFW_ANY);
                for (m, wp) in all {
                    let _ = PostMessageW(Some(list), *m, WPARAM(*wp), at);
                }
            }
            return;
        }
    }
}

/// The icon and the length of its sides. Some apps destroy theirs after handing it to Windows; those
/// get the app's normal one.
pub fn picture(s: &Small) -> Option<(Vec<u8>, u32)> {
    pixels(s).map(|p| (p, SIDE)).or_else(|| Some((crate::taskbar::face_of(HWND(s.owner as _))?, crate::taskbar::ICON)))
}

/// The icon as 32 rows of BGRA, colours already multiplied by alpha.
fn pixels(s: &Small) -> Option<Vec<u8>> {
    const SIDE: i32 = 32;
    unsafe {
        let mut i = BITMAPINFO::default();
        i.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: SIDE, biHeight: -SIDE, biPlanes: 1, biBitCount: 32, ..Default::default() };
        let draw = |flags| -> Option<Vec<u8>> {
            let dc = CreateCompatibleDC(None);
            let mut bits = std::ptr::null_mut();
            let out = CreateDIBSection(Some(dc), &i, DIB_RGB_COLORS, &mut bits, None, 0).ok().and_then(|b| {
                let old = SelectObject(dc, b.into());
                let ok = DrawIconEx(dc, 0, 0, HICON(s.icon as _), SIDE, SIDE, 0, None, flags).is_ok();
                let _ = GdiFlush();
                let px = std::slice::from_raw_parts(bits as *const u8, (SIDE * SIDE * 4) as usize).to_vec();
                SelectObject(dc, old);
                let _ = DeleteObject(b.into());
                ok.then_some(px)
            });
            let _ = DeleteDC(dc);
            out
        };
        let mut px = draw(DI_NORMAL)?;
        if px.iter().skip(3).step_by(4).all(|a| *a == 0) {
            // An old icon without transparency of its own: its mask is black where it shows.
            let mask = draw(DI_MASK)?;
            for (p, m) in px.chunks_exact_mut(4).zip(mask.chunks_exact(4)) {
                if m[0] == 0 { p[3] = 255 } else { p.fill(0) }
            }
        }
        for p in px.chunks_exact_mut(4) {
            let a = p[3];
            p[..3].iter_mut().for_each(|c| *c = (*c).min(a));
        }
        Some(px)
    }
}
const SIDE: u32 = 32;

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, time::{Duration, Instant}};
    use windows::Win32::UI::Shell::*;

    /// Reads this PC, changes nothing.
    #[test]
    fn reads_the_icons() {
        let all = all();
        for s in &all {
            assert!(picture(s).is_none_or(|(p, side)| p.len() == (side * side * 4) as usize));
        }
        println!("{} small icons", all.len());
    }

    /// Puts an icon of its own next to the clock for a moment and presses it. Only when asked to.
    #[test]
    fn presses_reach_the_app() {
        thread_local!(static GOT: RefCell<Vec<u32>> = const { RefCell::new(vec![]) });
        extern "system" fn wndproc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
            if m == WM_APP {
                GOT.with(|g| g.borrow_mut().push(lp.0 as u32 & 0xFFFF));
            }
            unsafe { DefWindowProcW(h, m, wp, lp) }
        }
        if std::env::var_os("NOTCH_TRAY").is_none() {
            return;
        }
        unsafe {
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(wndproc), lpszClassName: w!("NotchTrayTest"), ..Default::default() });
            let h = CreateWindowExW(WINDOW_EX_STYLE(0), w!("NotchTrayTest"), w!(""), WS_POPUP, 0, 0, 1, 1, None, None, None, None).unwrap();
            let mut n = NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: h, uID: 7, uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP, uCallbackMessage: WM_APP, hIcon: LoadIconW(None, IDI_APPLICATION).unwrap(), ..Default::default() };
            "Notch test".encode_utf16().enumerate().for_each(|(i, c)| n.szTip[i] = c);
            assert!(Shell_NotifyIconW(NIM_ADD, &n).as_bool());
            let pump = || {
                let (t, mut m) = (Instant::now(), MSG::default());
                while t.elapsed() < Duration::from_millis(500) {
                    while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                        DispatchMessageW(&m);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                GOT.with(|g| std::mem::take(&mut *g.borrow_mut()))
            };
            pump();
            // Its window must answer while the list is read, so that happens elsewhere, as in the app.
            let mine = std::thread::spawn(|| all().into_iter().find(|s| s.tip == "Notch test")).join().unwrap();
            let got = mine.as_ref().map(|s| {
                [Press::Left, Press::Double, Press::Right].map(|p| {
                    press(s, p);
                    pump()
                })
            });
            let _ = Shell_NotifyIconW(NIM_DELETE, &n);
            let [left, double, right] = got.expect("icon not found");
            assert!(left.contains(&WM_LBUTTONDOWN) && left.contains(&WM_LBUTTONUP), "{left:x?}");
            assert!(double.contains(&WM_LBUTTONDBLCLK), "{double:x?}");
            assert!(right.contains(&WM_RBUTTONUP), "{right:x?}");
            assert!(mine.and_then(|s| pixels(&s)).is_some_and(|p| p.chunks_exact(4).any(|p| p[3] > 200)));
        }
    }
}
