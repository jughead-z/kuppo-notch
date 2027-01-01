//! Copies the text, or the QR code, of a part of the screen. Windows' own reader does the reading, on this PC.
//! The picture of the screen is only kept in memory, until the part is chosen.
use crate::{Event, Tx, copies, record, render::Rgb, store::Store, system};
use std::{
    cell::RefCell,
    sync::atomic::{AtomicBool, Ordering::Relaxed},
    thread,
    time::{Duration, Instant},
};
use windows::{
    Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Storage::Streams::DataWriter,
    Win32::{
        Foundation::*,
        Graphics::{Dwm::DwmFlush, Gdi::*},
        System::LibraryLoader::GetModuleHandleW,
        UI::{HiDpi::GetDpiForSystem, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
    core::{Result, w},
};

/// What became of it.
#[derive(Clone, PartialEq, Debug)]
pub enum Told {
    Text(String),
    Code(String),
    Nothing,
    /// Windows has no language to read with.
    NoLanguage,
    /// Another program keeps the clipboard.
    Busy,
}

/// What a code's message in the notch "opens": nothing by itself, as anyone can make a code.
pub const CODE: &str = "notch:code";
/// Smaller than this was a click, in pixels.
const LEAST: i32 = 6;
const TICK: usize = 1;

static BUSY: AtomicBool = AtomicBool::new(false);

/// Lets the user mark a part of the screen. `wait` is for what still fades away, like the menu this came from.
pub fn start(tx: Tx, accent: Rgb, wait: Duration) {
    // A game that owns the whole screen would be thrown out of it.
    let game = unsafe { SHQueryUserNotificationState() }.is_ok_and(|s| s == QUNS_RUNNING_D3D_FULL_SCREEN);
    if game || BUSY.swap(true, Relaxed) {
        return;
    }
    thread::spawn(move || {
        thread::sleep(wait);
        let part = choose(accent);
        // From here on the next one may start.
        BUSY.store(false, Relaxed);
        match part {
            Ok(Some(p)) => {
                system::use_com();
                tx.send(Event::Read(keep(read(&p))));
            }
            Ok(None) => {}
            Err(e) => record::log(&format!("marking a part of the screen: {e}")),
        }
    });
}

/// Puts it on the clipboard. Trial copies leave the real one alone.
fn keep(told: Told) -> Told {
    let (Told::Text(t) | Told::Code(t)) = &told else { return told };
    let done = match Store::trial() {
        Some(dir) => std::fs::write(dir.join("read.txt"), t).is_ok(),
        None => copies::give(&copies::What::Text(t.clone())),
    };
    if done { told } else { Told::Busy }
}

// ---- Reading ----

/// A picture in blue, green, red and a fourth byte that means nothing here.
pub struct Picture {
    pub px: Vec<u8>,
    pub size: (usize, usize),
}
impl Picture {
    /// Larger, with a margin in the colour of its corner: small letters, and those at the edge, are missed otherwise.
    fn larger(&self, by: usize, margin: usize) -> Picture {
        let (w, h) = self.size;
        let (wide, high) = (w * by + 2 * margin, h * by + 2 * margin);
        let mut px: Vec<u8> = self.px[..4].iter().copied().cycle().take(wide * high * 4).collect();
        for y in 0..h * by {
            // The middle of this pixel in the original, in 256ths.
            let place = |v: usize, most: usize| {
                let at = ((v * 2 + 1) * 128 / by).saturating_sub(128);
                (at / 256, (at / 256 + 1).min(most - 1), at % 256)
            };
            let (top, low, down) = place(y, h);
            for x in 0..w * by {
                let (left, right, across) = place(x, w);
                let out = ((y + margin) * wide + x + margin) * 4;
                for c in 0..3 {
                    let at = |x: usize, y: usize| self.px[(y * w + x) * 4 + c] as usize;
                    let a = at(left, top) * (256 - across) + at(right, top) * across;
                    let b = at(left, low) * (256 - across) + at(right, low) * across;
                    px[out + c] = ((a * (256 - down) + b * down) >> 16) as u8;
                }
            }
        }
        Picture { px, size: (wide, high) }
    }
}

/// A code goes before the text around it.
pub fn read(p: &Picture) -> Told {
    let codes = codes(p);
    if !codes.is_empty() {
        return Told::Code(codes.join("\n"));
    }
    match text(p) {
        Ok(Some(t)) if !t.trim().is_empty() => Told::Text(t),
        Ok(Some(_)) => Told::Nothing,
        Ok(None) => Told::NoLanguage,
        Err(e) => {
            record::log(&format!("reading text: {e}"));
            Told::Nothing
        }
    }
}

fn codes(p: &Picture) -> Vec<String> {
    let find = |p: &Picture| {
        let grey = |x: usize, y: usize| {
            let c = &p.px[(y * p.size.0 + x) * 4..];
            ((c[0] as u32 * 29 + c[1] as u32 * 150 + c[2] as u32 * 77) >> 8) as u8
        };
        let mut all: Vec<String> = vec![];
        for g in rqrr::PreparedImage::prepare_from_greyscale(p.size.0, p.size.1, grey).detect_grids() {
            if let Ok((_, t)) = g.decode()
                && !t.trim().is_empty()
                && !all.contains(&t)
            {
                all.push(t);
            }
        }
        all
    };
    let all = find(p);
    // Tiny ones, or those marked without their white edge.
    if all.is_empty() && p.size.0.max(p.size.1) <= 500 { find(&p.larger(3, 24)) } else { all }
}

/// Nothing when Windows can't read any language.
fn text(p: &Picture) -> Result<Option<String>> {
    let engine = OcrEngine::TryCreateFromUserProfileLanguages().or_else(|_| {
        let any = OcrEngine::AvailableRecognizerLanguages()?.GetAt(0)?;
        OcrEngine::TryCreateFromLanguage(&any)
    });
    let Ok(engine) = engine else { return Ok(None) };
    let most = OcrEngine::MaxImageDimension()? as usize;
    let (w, h) = p.size;
    let fits = |by: usize| w.max(h) * by + 80 <= most && w * h * by * by <= 24_000_000;
    // Twice as large read best of one to six times; more of it loses whole lines now and then.
    let by = if fits(2) { 2 } else { 1 };
    if !fits(by) {
        return Ok(Some(String::new()));
    }
    let large = p.larger(by, 40);
    let data = DataWriter::new()?;
    data.WriteBytes(&large.px)?;
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(&data.DetachBuffer()?, BitmapPixelFormat::Bgra8, large.size.0 as i32, large.size.1 as i32)?;
    let found = engine.RecognizeAsync(&bitmap)?.join()?;
    // These languages have no spaces, but the reader puts one after every sign.
    let language = engine.RecognizerLanguage()?.LanguageTag()?.to_string_lossy();
    let between = if ["zh", "ja"].iter().any(|l| language.starts_with(l)) { "" } else { " " };
    let mut lines = vec![];
    for line in found.Lines()? {
        let mut words = vec![];
        for word in line.Words()? {
            words.push(word.Text()?.to_string_lossy());
        }
        lines.push(words.join(between));
    }
    Ok(Some(lines.join("\r\n")))
}

// ---- Choosing ----

/// Something of GDI's to draw on, with its picture.
struct Sheet {
    dc: HDC,
    map: HBITMAP,
    old: HGDIOBJ,
    size: (i32, i32),
}
impl Sheet {
    fn new(like: HDC, size: (i32, i32)) -> Result<Self> {
        unsafe {
            let dc = CreateCompatibleDC(Some(like));
            let map = CreateCompatibleBitmap(like, size.0, size.1);
            if dc.is_invalid() || map.is_invalid() {
                let _ = DeleteDC(dc);
                return Err(E_OUTOFMEMORY.into());
            }
            Ok(Self { dc, map, old: SelectObject(dc, map.into()), size })
        }
    }
    fn take(&self, from: HDC, at: (i32, i32), r: RECT) {
        unsafe {
            let _ = BitBlt(self.dc, r.left, r.top, r.right - r.left, r.bottom - r.top, Some(from), at.0 + r.left, at.1 + r.top, SRCCOPY);
        }
    }
    fn all(&self) -> RECT {
        RECT { left: 0, top: 0, right: self.size.0, bottom: self.size.1 }
    }
    /// Its pixels inside `r`.
    fn cut(&self, r: RECT) -> Result<Picture> {
        unsafe {
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            let part = Sheet::new(self.dc, (w, h))?;
            let _ = BitBlt(part.dc, 0, 0, w, h, Some(self.dc), r.left, r.top, SRCCOPY);
            // Windows wants it in no context while it is read.
            SelectObject(part.dc, part.old);
            let mut i = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() }, ..Default::default() };
            let mut px = vec![0u8; w as usize * h as usize * 4];
            if GetDIBits(part.dc, part.map, 0, h as u32, Some(px.as_mut_ptr().cast()), &mut i, DIB_RGB_COLORS) != h {
                return Err(E_FAIL.into());
            }
            Ok(Picture { px, size: (w as usize, h as usize) })
        }
    }
}
impl Drop for Sheet {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(self.map.into());
        }
    }
}

struct Choice {
    /// The screen as it was, the same but darker, and where the next picture is put together.
    clear: Sheet,
    dark: Sheet,
    next: Sheet,
    accent: COLORREF,
    line: i32,
    from: Option<POINT>,
    to: POINT,
    /// Chosen or given up.
    done: Option<Option<RECT>>,
}
impl Choice {
    fn part(&self) -> Option<RECT> {
        let a = self.from?;
        let b = self.to;
        Some(between(a, b, self.clear.size))
    }
    fn paint(&self, to: HDC, r: RECT) {
        self.next.take(self.dark.dc, (0, 0), r);
        if let Some(p) = self.part() {
            unsafe {
                let edge = CreateSolidBrush(self.accent);
                FillRect(self.next.dc, &grown(p, self.line), edge);
                let _ = DeleteObject(edge.into());
            }
            self.next.take(self.clear.dc, (0, 0), p);
        }
        unsafe {
            let _ = BitBlt(to, r.left, r.top, r.right - r.left, r.bottom - r.top, Some(self.next.dc), r.left, r.top, SRCCOPY);
        }
    }
}
/// The rectangle between two corners, inside the picture.
fn between(a: POINT, b: POINT, (w, h): (i32, i32)) -> RECT {
    RECT { left: a.x.min(b.x).clamp(0, w), top: a.y.min(b.y).clamp(0, h), right: a.x.max(b.x).clamp(0, w), bottom: a.y.max(b.y).clamp(0, h) }
}
fn grown(r: RECT, by: i32) -> RECT {
    RECT { left: r.left - by, top: r.top - by, right: r.right + by, bottom: r.bottom + by }
}

thread_local!(static CHOICE: RefCell<Option<Choice>> = const { RefCell::new(None) });

fn choose(accent: Rgb) -> Result<Option<Picture>> {
    unsafe {
        // What just closed should be gone from the picture.
        let _ = DwmFlush();
        let m = |i| GetSystemMetrics(i);
        let (corner, size) = ((m(SM_XVIRTUALSCREEN), m(SM_YVIRTUALSCREEN)), (m(SM_CXVIRTUALSCREEN), m(SM_CYVIRTUALSCREEN)));
        let screen = GetDC(None);
        let made = prepare(screen, corner, size, accent);
        ReleaseDC(None, screen);
        CHOICE.set(Some(made?));
        let out = ask(corner, size);
        let choice = CHOICE.take();
        match (out?, choice) {
            (Some(r), Some(c)) => c.clear.cut(r).map(Some),
            _ => Ok(None),
        }
    }
}

fn prepare(screen: HDC, corner: (i32, i32), size: (i32, i32), accent: Rgb) -> Result<Choice> {
    unsafe {
        let (clear, dark, next) = (Sheet::new(screen, size)?, Sheet::new(screen, size)?, Sheet::new(screen, size)?);
        BitBlt(clear.dc, 0, 0, size.0, size.1, Some(screen), corner.0, corner.1, SRCCOPY | CAPTUREBLT)?;
        // `dark` is still black, so this only lets part of the screen through.
        FillRect(dark.dc, &dark.all(), HBRUSH(GetStockObject(BLACK_BRUSH).0));
        let through = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, SourceConstantAlpha: 140, ..Default::default() };
        let _ = AlphaBlend(dark.dc, 0, 0, size.0, size.1, clear.dc, 0, 0, size.0, size.1, through);
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromPoint(p, MONITOR_DEFAULTTOPRIMARY), &mut info);
        let on = info.rcMonitor;
        let scale = GetDpiForSystem() as f32 / 96.;
        hint(&dark, ((on.left + on.right) / 2 - corner.0, on.top - corner.1 + (64. * scale) as i32), scale)?;
        let [r, g, b] = accent.map(|v| (v.clamp(0., 1.) * 255.) as u32);
        Ok(Choice { clear, dark, next, accent: COLORREF(r | g << 8 | b << 16), line: (2. * scale).round() as i32, from: None, to: p, done: None })
    }
}

/// Says what to do, in a pill around `middle`. Drawn four times as large and then shrunk, which makes it smooth.
fn hint(on: &Sheet, middle: (i32, i32), scale: f32) -> Result<()> {
    const FINE: i32 = 4;
    unsafe {
        let (w, h) = ((400. * scale) as i32, (38. * scale) as i32);
        let (x, y) = (middle.0 - w / 2, middle.1 - h / 2);
        let big = Sheet::new(on.dc, (w * FINE, h * FINE))?;
        let _ = StretchBlt(big.dc, 0, 0, w * FINE, h * FINE, Some(on.dc), x, y, w, h, SRCCOPY);
        let fill = CreateSolidBrush(COLORREF(0x1c1a19));
        let (brush, pen) = (SelectObject(big.dc, fill.into()), SelectObject(big.dc, GetStockObject(NULL_PEN)));
        let _ = RoundRect(big.dc, 0, 0, w * FINE, h * FINE, h * FINE, h * FINE);
        let tall = -(14. * scale * FINE as f32) as i32;
        let font = CreateFontW(tall, 0, 0, 0, FW_SEMIBOLD.0 as i32, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, ANTIALIASED_QUALITY, 0, w!("Segoe UI"));
        let before = SelectObject(big.dc, font.into());
        SetBkMode(big.dc, TRANSPARENT);
        SetTextColor(big.dc, COLORREF(0xffffff));
        let mut words: Vec<u16> = "Mark text or a QR code  \u{B7}  Esc to cancel".encode_utf16().collect();
        DrawTextW(big.dc, &mut words, &mut big.all(), DT_CENTER | DT_VCENTER | DT_SINGLELINE);
        for o in [before, brush, pen] {
            SelectObject(big.dc, o);
        }
        let _ = DeleteObject(font.into());
        let _ = DeleteObject(fill.into());
        SetStretchBltMode(on.dc, HALFTONE);
        let _ = SetBrushOrgEx(on.dc, 0, 0, None);
        let _ = StretchBlt(on.dc, x, y, w, h, Some(big.dc), 0, 0, w * FINE, h * FINE, SRCCOPY);
    }
    Ok(())
}

fn ask(corner: (i32, i32), size: (i32, i32)) -> Result<Option<RECT>> {
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = w!("NotchReader");
        // From the second time on it is there already.
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst, lpszClassName: class, hCursor: LoadCursorW(None, IDC_CROSS)?, ..Default::default() });
        let before = GetForegroundWindow();
        let win = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, class, w!("Mark what to copy"), WS_POPUP, corner.0, corner.1, size.0, size.1, None, None, Some(inst), None)?;
        let _ = ShowWindow(win, SW_SHOW);
        let _ = SetForegroundWindow(win);
        SetTimer(Some(win), TICK, 30, None);
        let started = Instant::now();
        let mut msg = MSG::default();
        let out = loop {
            if let Some(d) = CHOICE.with_borrow_mut(|c| c.as_mut().and_then(|c| c.done.take())) {
                break d;
            }
            // Nobody looks at a dark screen for so long.
            if started.elapsed() > Duration::from_secs(120) || GetMessageW(&mut msg, None, 0, 0).0 <= 0 {
                break None;
            }
            DispatchMessageW(&msg);
        };
        let ours = GetForegroundWindow() == win;
        let _ = KillTimer(Some(win), TICK);
        let _ = DestroyWindow(win);
        if ours {
            let _ = SetForegroundWindow(before);
        }
        Ok(out)
    }
}

extern "system" fn wndproc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let p = POINT { x: lp.0 as i16 as i32, y: (lp.0 >> 16) as i16 as i32 };
    // Capturing the mouse and the like send messages of their own, so nothing stays borrowed meanwhile.
    let with = |f: &mut dyn FnMut(&mut Choice)| CHOICE.with_borrow_mut(|c| if let Some(c) = c { f(c) });
    let give_up = || with(&mut |c| c.done = c.done.or(Some(None)));
    unsafe {
        match m {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut ps);
                with(&mut |c| c.paint(dc, ps.rcPaint));
                let _ = EndPaint(h, &ps);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_LBUTTONDOWN => {
                SetCapture(h);
                with(&mut |c| (c.from, c.to) = (Some(p), p));
            }
            WM_MOUSEMOVE => {
                let mut dirty = None;
                with(&mut |c| {
                    let old = c.part();
                    c.to = p;
                    dirty = old.zip(c.part()).map(|(a, b)| {
                        let all = RECT { left: a.left.min(b.left), top: a.top.min(b.top), right: a.right.max(b.right), bottom: a.bottom.max(b.bottom) };
                        grown(all, c.line)
                    });
                });
                if let Some(r) = dirty {
                    let _ = InvalidateRect(Some(h), Some(&r), false);
                }
            }
            WM_LBUTTONUP => {
                with(&mut |c| {
                    c.to = p;
                    if let Some(r) = c.part() {
                        // A click by mistake lets the user try again.
                        if r.right - r.left >= LEAST && r.bottom - r.top >= LEAST { c.done = Some(Some(r)) } else { c.from = None }
                    }
                });
                let _ = ReleaseCapture();
                let _ = InvalidateRect(Some(h), None, false);
            }
            WM_RBUTTONUP | WM_CLOSE => give_up(),
            WM_KEYDOWN if wp.0 == VK_ESCAPE.0 as usize => give_up(),
            // Something else came to the front.
            WM_ACTIVATE if wp.0 as u32 & 0xffff == WA_INACTIVE => give_up(),
            // Also when Windows didn't give it the keyboard.
            WM_TIMER if GetAsyncKeyState(VK_ESCAPE.0 as i32) as u16 & 0x8000 != 0 => give_up(),
            WM_TIMER => {}
            _ => return DefWindowProcW(h, m, wp, lp),
        }
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// White paper with black words, drawn by Windows.
    fn paper(words: &str, tall: i32, size: (i32, i32)) -> Picture {
        unsafe {
            let screen = GetDC(None);
            let s = Sheet::new(screen, size).unwrap();
            ReleaseDC(None, screen);
            FillRect(s.dc, &s.all(), HBRUSH(GetStockObject(WHITE_BRUSH).0));
            let font = CreateFontW(-tall, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, ANTIALIASED_QUALITY, 0, w!("Segoe UI"));
            let old = SelectObject(s.dc, font.into());
            let mut r = RECT { left: 2, top: 1, ..s.all() };
            DrawTextW(s.dc, &mut words.encode_utf16().collect::<Vec<_>>(), &mut r, DT_LEFT | DT_NOPREFIX);
            SelectObject(s.dc, old);
            let _ = DeleteObject(font.into());
            s.cut(s.all()).unwrap()
        }
    }

    #[test]
    fn reads_small_words() {
        system::use_com();
        // A PC without any language to read with, such as GitHub's, has nothing to show here.
        match read(&paper("Kuppo reads this line\nand the second one", 12, (170, 36))) {
            Told::NoLanguage => {}
            t => assert_eq!(t, Told::Text("Kuppo reads this line\r\nand the second one".into())),
        }
        assert!(matches!(read(&paper(" ", 12, (80, 40))), Told::Nothing | Told::NoLanguage));
    }

    /// "https://kuppo.devcriss.com" as a code, one row per line.
    const SQUARES: &str = include_str!("reader-test.txt");

    /// The code with squares of `by` pixels and `margin` white ones around it.
    fn code(by: usize, margin: usize) -> Picture {
        let rows: Vec<&[u8]> = SQUARES.lines().map(str::as_bytes).collect();
        let side = rows.len() * by + 2 * margin;
        let dark = |x: usize, y: usize| {
            let at = |v: usize| v.checked_sub(margin).map(|v| v / by).filter(|v| *v < rows.len());
            at(x).zip(at(y)).is_some_and(|(x, y)| rows[y][x] == b'#')
        };
        let px = (0..side * side).flat_map(|i| if dark(i % side, i / side) { [20, 20, 20, 0] } else { [250, 250, 250, 0] }).collect();
        Picture { px, size: (side, side) }
    }

    #[test]
    fn reads_codes() {
        for (by, margin) in [(8, 40), (4, 16), (2, 8)] {
            assert_eq!(read(&code(by, margin)), Told::Code("https://kuppo.devcriss.com".into()), "{by} {margin}");
        }
    }

    #[test]
    fn marks_in_every_direction() {
        let p = |x, y| POINT { x, y };
        let r = |left, top, right, bottom| RECT { left, top, right, bottom };
        assert_eq!(between(p(10, 20), p(50, 60), (100, 100)), r(10, 20, 50, 60));
        assert_eq!(between(p(50, 60), p(10, 20), (100, 100)), r(10, 20, 50, 60));
        // The mouse may leave the picture while it is held.
        assert_eq!(between(p(50, 60), p(-9, 300), (100, 100)), r(0, 60, 50, 100));
    }

    #[test]
    fn shows_what_is_marked() {
        let on = |s: &Sheet, x: i32, y: i32| unsafe { GetPixel(s.dc, x, y).0 };
        unsafe {
            let screen = GetDC(None);
            let (s, out) = (Sheet::new(screen, (1920, 400)).unwrap(), Sheet::new(screen, (1920, 400)).unwrap());
            ReleaseDC(None, screen);
            FillRect(s.dc, &s.all(), HBRUSH(GetStockObject(WHITE_BRUSH).0));
            let mut c = prepare(s.dc, (0, 0), s.size, [1., 0.6, 0.45]).unwrap();
            (c.from, c.to) = (Some(POINT { x: 500, y: 300 }), POINT { x: 300, y: 200 });
            c.paint(out.dc, s.all());
            // Bright inside, an edge in the accent colour around it, and dark everywhere else.
            assert_eq!((on(&out, 400, 250), on(&out, 299, 250)), (0xffffff, 0x7299ff));
            assert!(on(&out, 200, 250) & 255 < 160);
            if let Some(d) = std::env::var_os("NOTCH_PICTURES") {
                std::fs::write(std::path::Path::new(&d).join("reader.raw"), out.cut(out.all()).unwrap().px).unwrap();
            }
        }
    }

    #[test]
    fn grows_evenly() {
        let p = Picture { px: [[0, 0, 0, 0], [200, 200, 200, 0]].concat(), size: (2, 1) };
        let l = p.larger(2, 1);
        assert_eq!(l.size, (6, 4));
        let row: Vec<u8> = (0..6).map(|x| l.px[(6 + x) * 4]).collect();
        assert!(row[0] == 0 && row[1] <= row[2] && row[2] < row[3] && row[3] <= row[4] && row[4] == 200 && row[5] == 0, "{row:?}");
    }
}
