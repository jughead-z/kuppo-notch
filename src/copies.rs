//! What was copied lately. It lives in memory only and ends with Notch; the one exception is text the
//! user chose to keep. What password managers mark as private is never looked at.
use crate::{Event, Tx, record, store::now};
use std::{sync::mpsc, thread, time::Duration};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{Gdi::BITMAPINFOHEADER, Imaging::*},
        System::{Com::StructuredStorage::*, Com::*, DataExchange::*, LibraryLoader::GetModuleHandleW, Memory::*},
        UI::{Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
    core::{HSTRING, PCWSTR, Result, w},
};

const TEXT: u32 = 13;
const DIB: u32 = 8;
const FILES: u32 = 15;
/// More than this is no longer something one pastes again by hand.
const LONGEST: usize = 200_000;
const LARGEST: usize = 80 << 20;
const MOST: usize = 60;
/// Pictures are kept as PNG, up to this many bytes together.
const PICTURES: usize = 32 << 20;
/// Side of a small picture in the list.
pub const SMALL: u32 = 64;

#[derive(Clone, PartialEq)]
pub enum What {
    Text(String),
    Files(Vec<String>),
    /// As a PNG file, its size, and a small square of it.
    Picture { png: Vec<u8>, size: (u32, u32), small: Vec<u8> },
}

#[derive(Clone)]
pub struct Item {
    pub id: u64,
    pub what: What,
    pub at: i64,
    pub kept: bool,
}
impl Item {
    /// One line that says what it is.
    pub fn label(&self) -> String {
        match &self.what {
            What::Text(t) => t.split_whitespace().take(40).collect::<Vec<_>>().join(" ").chars().take(120).collect(),
            What::Files(f) => {
                let name = f.first().map_or("", |p| p.trim_end_matches('\\').rsplit('\\').next().unwrap_or(p));
                if f.len() > 1 { format!("{name} and {} more", f.len() - 1) } else { name.into() }
            }
            What::Picture { size, .. } => format!("Picture  \u{B7}  {} \u{D7} {}", size.0, size.1),
        }
    }
    pub fn icon(&self) -> &'static str {
        match &self.what {
            What::Text(t) if is_link(t) => "\u{E71B}",
            What::Text(_) => "\u{E8D2}",
            What::Files(_) => "\u{E8B7}",
            What::Picture { .. } => "\u{E8B9}",
        }
    }
    /// The name its small picture has for the renderer.
    pub fn picture(&self) -> String {
        format!("copy {}", self.id)
    }
    /// Text that is just a colour, like "#5B63C4".
    pub fn colour(&self) -> Option<[f32; 3]> {
        let What::Text(t) = &self.what else { return None };
        let hex = t.trim().strip_prefix('#').filter(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()))?;
        let part = |i| u8::from_str_radix(&hex[i..i + 2], 16).map_or(0., |v| v as f32 / 255.);
        Some([part(0), part(2), part(4)])
    }
    fn has(&self, find: &str) -> bool {
        find.is_empty()
            || match &self.what {
                What::Text(t) => t.to_lowercase().contains(find),
                What::Files(f) => f.iter().any(|p| p.to_lowercase().contains(find)),
                What::Picture { .. } => "picture screenshot image".contains(find),
            }
    }
}
fn is_link(t: &str) -> bool {
    let t = t.trim();
    (t.starts_with("https://") || t.starts_with("http://")) && !t.contains(char::is_whitespace)
}
/// "now", "5 min", "3 h", "2 d".
pub fn age(secs: i64) -> String {
    match secs.max(0) {
        s if s < 60 => "now".into(),
        s if s < 3600 => format!("{} min", s / 60),
        s if s < 86_400 => format!("{} h", s / 3600),
        s => format!("{} d", s / 86_400),
    }
}

/// The newest first.
#[derive(Default)]
pub struct List {
    pub all: Vec<Item>,
    next: u64,
}
impl List {
    /// What was kept in an earlier run goes to the end.
    pub fn with(kept: &[String]) -> Self {
        let mut l = Self::default();
        for t in kept {
            l.next += 1;
            l.all.push(Item { id: l.next, what: What::Text(t.clone()), at: 0, kept: true });
        }
        l
    }
    /// The same thing copied again only moves to the front.
    pub fn add(&mut self, what: What) {
        let same = |a: &What| match (a, &what) {
            (What::Picture { size: a, small: b, .. }, What::Picture { size: c, small: d, .. }) => a == c && b == d,
            (a, b) => a == b,
        };
        let item = match self.all.iter().position(|i| same(&i.what)) {
            Some(i) => Item { at: now(), ..self.all.remove(i) },
            None => {
                self.next += 1;
                Item { id: self.next, what, at: now(), kept: false }
            }
        };
        self.all.insert(0, item);
        let (mut n, mut bytes) = (0, 0);
        self.all.retain(|i| {
            if i.kept {
                return true;
            }
            n += 1;
            if let What::Picture { png, .. } = &i.what {
                bytes += png.len();
                // The newest picture stays, however large it is.
                return n == 1 || bytes <= PICTURES;
            }
            n <= MOST
        });
    }
    pub fn find(&self, text: &str, only_kept: bool) -> Vec<&Item> {
        let text = text.trim().to_lowercase();
        self.all.iter().filter(|i| (i.kept || !only_kept) && i.has(&text)).collect()
    }
    pub fn get(&self, id: u64) -> Option<&Item> {
        self.all.iter().find(|i| i.id == id)
    }
    pub fn forget(&mut self, id: u64) {
        self.all.retain(|i| i.id != id);
    }
    pub fn clear(&mut self) {
        self.all.retain(|i| i.kept);
    }
    /// Pictures and files can't be kept: only text goes to the disk.
    pub fn keep(&mut self, id: u64) {
        if let Some(i) = self.all.iter_mut().find(|i| i.id == id && matches!(i.what, What::Text(_))) {
            i.kept = !i.kept;
        }
    }
    pub fn kept(&self) -> Vec<String> {
        let text = |i: &Item| if let What::Text(t) = &i.what { Some(t.clone()) } else { None };
        self.all.iter().filter(|i| i.kept).filter_map(text).collect()
    }
}

// ---- Listening ----

/// Its own number: events wake the main window with WM_APP, and before there is one, this thread.
const CHANGED: u32 = WM_APP + 31;

/// Listens for as long as it exists.
pub struct Watch(isize);
impl Drop for Watch {
    fn drop(&mut self) {
        unsafe {
            let _ = PostMessageW(Some(HWND(self.0 as _)), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

extern "system" fn wndproc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match m {
            // Posted on, as this one arrives without waking the loop below.
            WM_CLIPBOARDUPDATE => _ = PostMessageW(Some(h), CHANGED, WPARAM(0), LPARAM(0)),
            WM_CLOSE => PostQuitMessage(0),
            _ => return DefWindowProcW(h, m, wp, lp),
        }
        LRESULT(0)
    }
}

/// Programs that hold the clipboard, or fill it slowly, only ever stop this thread.
pub fn watch(tx: Tx) -> Option<Watch> {
    let (ready, made) = mpsc::channel();
    thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let make = || -> Result<HWND> {
            let inst: HINSTANCE = GetModuleHandleW(None)?.into();
            let class = w!("NotchCopies");
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst, lpszClassName: class, ..Default::default() });
            let h = CreateWindowExW(WINDOW_EX_STYLE(0), class, w!(""), WS_POPUP, 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(inst), None)?;
            AddClipboardFormatListener(h)?;
            Ok(h)
        };
        let h = match make() {
            Ok(h) => h,
            Err(e) => return record::log(&format!("clipboard list: {e}")),
        };
        let _ = ready.send(h.0 as isize);
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).0 > 0 {
            if m.message == CHANGED && m.hwnd == h {
                if let Some(what) = read(h) {
                    tx.send(Event::Copied(what));
                }
            } else {
                DispatchMessageW(&m);
            }
        }
        let _ = RemoveClipboardFormatListener(h);
        let _ = DestroyWindow(h);
    });
    made.recv().ok().map(Watch)
}

/// Opens the clipboard, which another program may be using for a moment.
fn opened<T>(h: Option<HWND>, f: impl FnOnce() -> T) -> Option<T> {
    for _ in 0..12 {
        if unsafe { OpenClipboard(h) }.is_ok() {
            let out = f();
            unsafe {
                let _ = CloseClipboard();
            }
            return Some(out);
        }
        thread::sleep(Duration::from_millis(20));
    }
    None
}
fn bytes(format: u32, most: usize) -> Option<Vec<u8>> {
    unsafe {
        let g = HGLOBAL(GetClipboardData(format).ok()?.0);
        let n = GlobalSize(g);
        if n == 0 || n > most {
            return None;
        }
        let p = GlobalLock(g) as *const u8;
        if p.is_null() {
            return None;
        }
        let out = std::slice::from_raw_parts(p, n).to_vec();
        let _ = GlobalUnlock(g);
        Some(out)
    }
}
/// Marked by the program it comes from as nothing for lists like this one.
fn private() -> bool {
    unsafe {
        let named = |n: PCWSTR| RegisterClipboardFormatW(n);
        let has = |f: u32| IsClipboardFormatAvailable(f).is_ok();
        if has(named(w!("ExcludeClipboardContentFromMonitorProcessing"))) || has(named(w!("Clipboard Viewer Ignore"))) {
            return true;
        }
        let may = named(w!("CanIncludeInClipboardHistory"));
        has(may) && bytes(may, 1 << 10).is_none_or(|b| b.iter().take(4).all(|v| *v == 0))
    }
}

fn read(h: HWND) -> Option<What> {
    enum Raw {
        Text(String),
        Files(Vec<String>),
        Dib(Vec<u8>),
    }
    let raw = opened(Some(h), || unsafe {
        if private() {
            return None;
        }
        let has = |f: u32| IsClipboardFormatAvailable(f).is_ok();
        if has(FILES) {
            let drop = HDROP(GetClipboardData(FILES).ok()?.0);
            let n = DragQueryFileW(drop, u32::MAX, None).min(500);
            let names = (0..n).map(|i| {
                let mut b = vec![0u16; DragQueryFileW(drop, i, None) as usize + 1];
                let n = DragQueryFileW(drop, i, Some(&mut b)) as usize;
                String::from_utf16_lossy(&b[..n])
            });
            return Some(Raw::Files(names.collect()));
        }
        if has(TEXT) {
            let b = bytes(TEXT, (LONGEST + 1) * 2)?;
            let u: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_ne_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
            return Some(Raw::Text(String::from_utf16_lossy(&u)));
        }
        if has(DIB) { bytes(DIB, LARGEST).map(Raw::Dib) } else { None }
    })??;
    // The clipboard is free again while a picture is packed.
    match raw {
        Raw::Text(t) => (!t.trim().is_empty()).then_some(What::Text(t)),
        Raw::Files(f) => (!f.is_empty()).then_some(What::Files(f)),
        Raw::Dib(d) => match pack(&d) {
            Ok(p) => Some(p),
            Err(e) => {
                record::log(&format!("copied picture: {e}"));
                None
            }
        },
    }
}

// ---- Pictures ----

fn factory() -> Result<IWICImagingFactory> {
    unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
}
fn frame(f: &IWICImagingFactory, file: &[u8]) -> Result<IWICBitmapFrameDecode> {
    unsafe {
        let s = f.CreateStream()?;
        s.InitializeFromMemory(file)?;
        f.CreateDecoderFromStream(&s, std::ptr::null(), WICDecodeMetadataCacheOnLoad)?.GetFrame(0)
    }
}
fn convert(f: &IWICImagingFactory, from: &IWICBitmapSource, to: &windows::core::GUID) -> Result<IWICFormatConverter> {
    unsafe {
        let c = f.CreateFormatConverter()?;
        c.Initialize(from, to, WICBitmapDitherTypeNone, None, 0., WICBitmapPaletteTypeCustom)?;
        Ok(c)
    }
}
/// The file header that a picture on the clipboard lacks.
fn bmp(dib: &[u8]) -> Option<Vec<u8>> {
    let u32_at = |i: usize| dib.get(i..i + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let header = u32_at(0)?;
    let (bits, packed, used) = (u32_at(12)? >> 16, u32_at(16)?, u32_at(32)?);
    let masks = if packed == 3 && header == 40 { 12 } else { 0 };
    let colours = if used > 0 { used } else if bits <= 8 { 1 << bits } else { 0 };
    let start = header.checked_add(masks)?.checked_add(colours.checked_mul(4)?)?;
    if header < 40 || start as usize >= dib.len() {
        return None;
    }
    let mut out = b"BM".to_vec();
    for v in [14 + dib.len() as u32, 0, 14 + start] {
        out.extend(v.to_le_bytes());
    }
    out.extend(dib);
    Some(out)
}
fn pack(dib: &[u8]) -> Result<What> {
    let f = factory()?;
    let file = bmp(dib).ok_or(E_INVALIDARG)?;
    unsafe {
        let from: IWICBitmapSource = windows::core::Interface::cast(&frame(&f, &file)?)?;
        // What programs leave in the fourth byte is rarely transparency.
        let plain = convert(&f, &from, &GUID_WICPixelFormat24bppBGR)?;
        let (mut w, mut h) = (0, 0);
        plain.GetSize(&mut w, &mut h)?;
        let out = CreateStreamOnHGlobal(HGLOBAL::default(), true)?;
        let encoder = f.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
        encoder.Initialize(&out, WICBitmapEncoderNoCache)?;
        let (mut page, mut options) = (None, None);
        encoder.CreateNewFrame(&mut page, &mut options)?;
        let page = page.ok_or(E_FAIL)?;
        page.Initialize(None)?;
        page.SetSize(w, h)?;
        page.WriteSource(&plain, std::ptr::null())?;
        page.Commit()?;
        encoder.Commit()?;
        let mut stat = STATSTG::default();
        out.Stat(&mut stat, STATFLAG_NONAME)?;
        let g = GetHGlobalFromStream(&out)?;
        let p = GlobalLock(g) as *const u8;
        let png = std::slice::from_raw_parts(p, (stat.cbSize as usize).min(GlobalSize(g))).to_vec();
        let _ = GlobalUnlock(g);

        // The middle of it, as a small square.
        let side = w.min(h).max(1) as i32;
        let clip = f.CreateBitmapClipper()?;
        clip.Initialize(&plain, &WICRect { X: (w as i32 - side) / 2, Y: (h as i32 - side) / 2, Width: side, Height: side })?;
        let scale = f.CreateBitmapScaler()?;
        scale.Initialize(&clip, SMALL, SMALL, WICBitmapInterpolationModeFant)?;
        let mut small = vec![0; (SMALL * SMALL * 4) as usize];
        convert(&f, &windows::core::Interface::cast(&scale)?, &GUID_WICPixelFormat32bppPBGRA)?.CopyPixels(std::ptr::null(), SMALL * 4, &mut small)?;
        round(&mut small);
        Ok(What::Picture { png, size: (w, h), small })
    }
}
/// Round corners, like the icons around it have.
fn round(px: &mut [u8]) {
    const R: f32 = 18.;
    let far = |v: usize| (R - (v as f32 + 0.5).min(SMALL as f32 - v as f32 - 0.5)).max(0.);
    for (i, p) in px.chunks_exact_mut(4).enumerate() {
        let (x, y) = (far(i % SMALL as usize), far(i / SMALL as usize));
        let a = (R + 0.5 - x.hypot(y)).clamp(0., 1.);
        p.iter_mut().for_each(|c| *c = (*c as f32 * a) as u8);
    }
}
/// The other way, for programs that only know pictures of this kind.
fn unpack(png: &[u8]) -> Result<Vec<u8>> {
    let f = factory()?;
    unsafe {
        let from: IWICBitmapSource = windows::core::Interface::cast(&frame(&f, png)?)?;
        let c = convert(&f, &from, &GUID_WICPixelFormat32bppBGR)?;
        let (mut w, mut h) = (0, 0);
        c.GetSize(&mut w, &mut h)?;
        let row = w as usize * 4;
        let mut px = vec![0; row * h as usize];
        c.CopyPixels(std::ptr::null(), row as u32, &mut px)?;
        let head = BITMAPINFOHEADER { biSize: 40, biWidth: w as i32, biHeight: h as i32, biPlanes: 1, biBitCount: 32, biSizeImage: px.len() as u32, ..Default::default() };
        let mut out = std::slice::from_raw_parts((&raw const head).cast::<u8>(), 40).to_vec();
        // Its last row comes first.
        px.chunks_exact(row).rev().for_each(|r| out.extend(r));
        Ok(out)
    }
}

// ---- Giving back ----

fn put(format: u32, data: &[u8]) -> bool {
    unsafe {
        let Ok(g) = GlobalAlloc(GMEM_MOVEABLE, data.len()) else { return false };
        let p = GlobalLock(g) as *mut u8;
        if p.is_null() {
            return false;
        }
        p.copy_from_nonoverlapping(data.as_ptr(), data.len());
        let _ = GlobalUnlock(g);
        SetClipboardData(format, Some(HANDLE(g.0))).is_ok()
    }
}
fn wide(s: &str) -> Vec<u8> {
    HSTRING::from(s).iter().chain(&[0]).flat_map(|u| u.to_ne_bytes()).collect()
}
/// Puts a code on the clipboard, and asks every clipboard list, Windows' own included, to leave it out.
pub fn give_secret(text: &str) -> bool {
    let named = |n: PCWSTR| unsafe { RegisterClipboardFormatW(n) };
    put_all(&[
        (TEXT, wide(text)),
        (named(w!("ExcludeClipboardContentFromMonitorProcessing")), vec![0; 4]),
        (named(w!("CanIncludeInClipboardHistory")), vec![0; 4]),
        (named(w!("CanUploadToCloudClipboard")), vec![0; 4]),
    ])
}
/// Puts it on the clipboard again. False when another program won't let go of that.
pub fn give(what: &What) -> bool {
    let all: Vec<(u32, Vec<u8>)> = match what {
        What::Text(t) => vec![(TEXT, wide(t))],
        What::Files(f) => {
            // Where the names start, twenty bytes in, and that they are wide.
            let mut b: Vec<u8> = [20u32, 0, 0, 0, 1].iter().flat_map(|v| v.to_le_bytes()).collect();
            f.iter().for_each(|p| b.extend(wide(p)));
            b.extend([0, 0]);
            vec![(FILES, b)]
        }
        What::Picture { png, .. } => {
            let format = unsafe { RegisterClipboardFormatW(w!("PNG")) };
            unpack(png).map(|d| (DIB, d)).into_iter().chain([(format, png.clone())]).collect()
        }
    };
    put_all(&all)
}
fn put_all(all: &[(u32, Vec<u8>)]) -> bool {
    opened(None, || {
        let _ = unsafe { EmptyClipboard() };
        // Every kind has to be tried, so no short cut here.
        all.iter().map(|(f, d)| put(*f, d)).fold(false, |a, b| a | b)
    })
    .unwrap_or(false)
}

/// Presses Ctrl+V for the window that has the keyboard, once it does and every key is up: an Enter
/// still held down would go there as well, and send a half-written message.
pub fn press_paste(ours: isize) {
    thread::spawn(move || unsafe {
        let held = |k: VIRTUAL_KEY| GetAsyncKeyState(k.0 as i32) as u16 & 0x8000 != 0;
        let mut calm = 0;
        for _ in 0..100 {
            thread::sleep(Duration::from_millis(15));
            let front = GetForegroundWindow();
            let ready = !front.is_invalid() && front.0 as isize != ours && ![VK_RETURN, VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN, VK_LBUTTON].into_iter().any(held);
            calm = if ready { calm + 1 } else { 0 };
            if calm >= 4 {
                let key = |k: VIRTUAL_KEY, up: bool| INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: k, dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) }, ..Default::default() } },
                };
                SendInput(&[key(VK_CONTROL, false), key(VK_V, false), key(VK_V, true), key(VK_CONTROL, true)], size_of::<INPUT>() as i32);
                return;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> What {
        What::Text(s.into())
    }

    #[test]
    fn newest_first_and_no_doubles() {
        let mut l = List::with(&["address".into()]);
        ["one", "two", "one"].iter().for_each(|t| l.add(text(t)));
        let labels = |l: &List| l.all.iter().map(|i| i.label()).collect::<Vec<_>>();
        assert_eq!(labels(&l), ["one", "two", "address"]);
        let id = l.all[1].id;
        l.keep(id);
        assert_eq!(l.kept(), ["two", "address"]);
        assert_eq!(l.find(" TW", false).len(), 1);
        assert_eq!(l.find("", true).len(), 2);
        // Kept things outlast any number of new ones, and clearing.
        (0..200).for_each(|i| l.add(text(&format!("n{i}"))));
        assert_eq!(l.all.len(), MOST + 2);
        l.clear();
        assert_eq!(labels(&l), ["two", "address"]);
        l.forget(id);
        l.forget(999);
        assert_eq!(l.all.len(), 1);
    }

    #[test]
    fn pictures_take_limited_room() {
        let mut l = List::default();
        let picture = |n: u8, mb: usize| What::Picture { png: vec![n; mb << 20], size: (9, 9), small: vec![n; 4] };
        (0..5).for_each(|n| l.add(picture(n, 10)));
        assert_eq!(l.all.len(), 3);
        l.add(picture(9, 50));
        assert_eq!(l.all.len(), 1);
        l.keep(l.all[0].id);
        assert!(l.kept().is_empty());
    }

    #[test]
    fn labels() {
        let item = |what| Item { id: 1, what, at: 0, kept: false };
        assert_eq!(item(text("  a\r\n\tb  c ")).label(), "a b c");
        assert_eq!(item(What::Files(vec!["C:\\x\\film.mp4".into(), "C:\\y".into()])).label(), "film.mp4 and 1 more");
        assert_eq!(item(What::Files(vec!["D:\\".into()])).label(), "D:");
        assert!(item(text("#5B63C4 ")).colour().is_some() && item(text("#5B63Cx")).colour().is_none() && item(text("#\u{E9}\u{E9}\u{E9}")).colour().is_none());
        assert!(is_link("https://a.b/c\n") && !is_link("see https://a.b"));
        assert_eq!([0, 59, 60, 7300, 200_000].map(age), ["now", "now", "1 min", "2 h", "2 d"]);
    }

    /// Everything through a real clipboard. Runs only on a window station of its own, whose clipboard
    /// is not the user's: see NOTCH_STATION.
    #[test]
    fn through_the_clipboard() {
        if std::env::var_os("NOTCH_STATION").is_none() {
            return;
        }
        #[link(name = "user32")]
        unsafe extern "system" {
            fn GetProcessWindowStation() -> *mut core::ffi::c_void;
            fn GetUserObjectInformationW(h: *mut core::ffi::c_void, i: i32, p: *mut u16, n: u32, need: *mut u32) -> i32;
        }
        let mut name = [0u16; 64];
        unsafe { GetUserObjectInformationW(GetProcessWindowStation(), 2, name.as_mut_ptr(), 128, &mut 0) };
        let name = String::from_utf16_lossy(&name);
        assert!(!name.trim_end_matches('\0').is_empty() && !name.to_lowercase().starts_with("winsta0"), "the user's own clipboard");

        crate::system::use_com();
        let (tx, rx) = mpsc::channel();
        let watch = watch(Tx(tx)).unwrap();
        // All that arrives from one copy, which has to end at some point.
        let next = || {
            let mut all: Vec<What> = vec![];
            let mut n = 0;
            while let Ok(Event::Copied(w)) = rx.recv_timeout(Duration::from_millis(700)) {
                println!("heard {}", Item { id: 0, what: w.clone(), at: 0, kept: false }.label());
                n += 1;
                assert!(n < 4, "it hears itself");
                all = vec![w];
            }
            all.pop()
        };
        let head = [40u32, 300, 200, 1 | 32 << 16, 0, 0, 0, 0, 0, 0];
        let mut dib: Vec<u8> = head.iter().flat_map(|v| v.to_le_bytes()).collect();
        (0..300 * 200).for_each(|i| dib.extend([i as u8, (i / 300) as u8, 7, 0]));
        let all = [text("h\u{E9}llo \u{1F600}\r\nsecond"), What::Files(vec!["C:\\a b.txt".into(), "C:\\\u{E9}".into()]), pack(&dib).unwrap()];
        for what in &all {
            assert!(give(what));
            assert!(next().as_ref() == Some(what), "{}", Item { id: 0, what: what.clone(), at: 0, kept: false }.label());
        }
        // Set by password managers, in the ways they do.
        let marked = |mark: PCWSTR, value: u32| {
            opened(None, || unsafe {
                let _ = EmptyClipboard();
                assert!(put(TEXT, &wide("secret")) && put(RegisterClipboardFormatW(mark), &value.to_le_bytes()));
            })
            .unwrap();
            next()
        };
        assert!(marked(w!("ExcludeClipboardContentFromMonitorProcessing"), 0).is_none());
        assert!(marked(w!("Clipboard Viewer Ignore"), 0).is_none());
        assert!(marked(w!("CanIncludeInClipboardHistory"), 0).is_none());
        assert!(marked(w!("CanIncludeInClipboardHistory"), 1) == Some(text("secret")));
        // Switched off, nothing is heard any more.
        drop(watch);
        thread::sleep(Duration::from_millis(300));
        assert!(give(&all[0]) && next().is_none());
        println!("clipboard round trip done");
    }

    /// A picture as programs copy it, there and back.
    #[test]
    fn pictures_survive() {
        crate::system::use_com();
        let (w, h) = (5usize, 3usize);
        let head = [40u32, w as u32, h as u32, 1 | 32 << 16, 0, 0, 0, 0, 0, 0];
        let mut dib: Vec<u8> = head.iter().flat_map(|v| v.to_le_bytes()).collect();
        // Fourth byte zero, as many programs leave it.
        (0..w * h).for_each(|i| dib.extend([i as u8 * 10, 200, 7, 0]));
        let Ok(What::Picture { png, size, small }) = pack(&dib) else { panic!() };
        assert!(png.starts_with(b"\x89PNG") && size == (5, 3));
        // Solid, apart from its round corners.
        let solid = |x: usize, y: usize| small[(y * SMALL as usize + x) * 4 + 3];
        assert_eq!([solid(32, 32), solid(0, 32), solid(32, 63), solid(0, 0), solid(63, 63)], [255, 255, 255, 0, 0]);
        let back = unpack(&png).unwrap();
        let colours = |d: &[u8]| d[40..].chunks_exact(4).map(|p| [p[0], p[1], p[2]]).collect::<Vec<_>>();
        assert_eq!(colours(&back), colours(&dib));
        for bad in [&dib[..20], &dib[..40], &[0; 60]] {
            assert!(pack(bad).is_err());
        }
    }
}
