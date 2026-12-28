//! The right-click menu, in the same style as the notch and the bar. Like Windows' own menus it holds
//! its thread until it closes, but switches can be flipped without closing it.
use crate::{
    Typed,
    glass::Glass,
    motion::{Motion, name},
    panel::Key,
    render::{Align::*, Font, Rect, Renderer, Rgb, WHITE},
};
use std::{
    cell::RefCell,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::{Result, w},
};

#[derive(Clone, PartialEq, Debug)]
enum Kind {
    Do,
    Switch(bool),
    Pick(bool),
    Page(Vec<Item>),
    Note,
    Line,
}
#[derive(Clone, PartialEq, Debug)]
pub struct Item {
    pub id: usize,
    icon: &'static str,
    label: String,
    hint: String,
    kind: Kind,
    grey: bool,
}
pub fn item(id: usize, icon: &'static str, label: impl Into<String>) -> Item {
    Item { id, icon, label: label.into(), hint: String::new(), kind: Kind::Do, grey: false }
}
pub fn note(label: &str) -> Item {
    Item { kind: Kind::Note, ..item(0, "", label) }
}
pub fn line() -> Item {
    Item { kind: Kind::Line, ..item(0, "", "") }
}
impl Item {
    pub fn hint(self, s: &str) -> Self {
        Self { hint: s.into(), ..self }
    }
    pub fn switch(self, on: bool) -> Self {
        Self { kind: Kind::Switch(on), ..self }
    }
    pub fn pick(self, on: bool) -> Self {
        Self { kind: Kind::Pick(on), ..self }
    }
    pub fn page(self, items: Vec<Item>) -> Self {
        Self { kind: Kind::Page(items), ..self }
    }
    pub fn grey(self, grey: bool) -> Self {
        Self { grey, ..self }
    }
    fn height(&self) -> f32 {
        match self.kind {
            Kind::Line => 11.,
            Kind::Note => 28.,
            _ => ROW,
        }
    }
    fn live(&self) -> bool {
        !self.grey && !matches!(self.kind, Kind::Line | Kind::Note)
    }
}

const ROW: f32 = 36.;
const WIDE: f32 = 310.;
/// Room around the menu for its shadow, and the most it may grow.
const EDGE: f32 = 24.;
const MOST: f32 = 560.;
const PAD: f32 = 7.;
const DARK: Rgb = [0.043, 0.039, 0.055];

/// Set while the bar is shutting down, so an open menu can't keep it.
pub static CLOSE: AtomicBool = AtomicBool::new(false);

enum In {
    Down(i32, i32),
    Move(i32, i32),
    Wheel(f32),
    Type(Typed),
    Step(i32),
    Leave,
}
thread_local!(static QUEUE: RefCell<Vec<In>> = const { RefCell::new(Vec::new()) });

extern "system" fn wndproc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let push = |i| QUEUE.with(|q| q.borrow_mut().push(i));
    let (x, y) = (lp.0 as i16 as i32, (lp.0 >> 16) as i16 as i32);
    if let Some(t) = crate::typed(m, wp) {
        push(In::Type(t));
        return LRESULT(0);
    }
    match m {
        WM_LBUTTONDOWN => push(In::Down(x, y)),
        WM_MOUSEMOVE => push(In::Move(x, y)),
        WM_MOUSEWHEEL => push(In::Wheel((wp.0 >> 16) as i16 as f32 / 120.)),
        WM_KEYDOWN if wp.0 == VK_UP.0 as usize => push(In::Step(-1)),
        WM_KEYDOWN if wp.0 == VK_DOWN.0 as usize => push(In::Step(1)),
        WM_CLOSE => push(In::Leave),
        _ => return unsafe { DefWindowProcW(h, m, wp, lp) },
    }
    LRESULT(0)
}

struct Menu {
    items: Vec<Item>,
    /// The entry whose page is open.
    page: Option<usize>,
    /// Row under the pointer or chosen with the arrow keys; 0 is "back" on a page.
    row: Option<usize>,
    scroll: f32,
    motion: Motion,
    accent: Rgb,
    /// Grows upwards from its lower edge.
    up: bool,
    glass: bool,
}
impl Menu {
    /// What is on screen: on a page, the way back comes first.
    fn rows(&self) -> Vec<Item> {
        match self.page.and_then(|p| self.items.iter().find(|i| i.id == p)) {
            Some(Item { label, kind: Kind::Page(all), .. }) => {
                let mut v = vec![item(usize::MAX, "\u{E76B}", label.clone()), line()];
                v.extend(all.iter().cloned());
                v
            }
            _ => self.items.clone(),
        }
    }
    fn full(&self) -> f32 {
        self.rows().iter().map(Item::height).sum::<f32>() + 2. * PAD
    }
    fn height(&self) -> f32 {
        self.full().min(MOST)
    }
    fn place(&self, h: f32) -> Rect {
        Rect::new(EDGE, if self.up { EDGE + MOST - h } else { EDGE }, WIDE, h)
    }
    fn at(&self, p: (f32, f32)) -> Option<usize> {
        let r = self.place(self.height());
        if !r.contains(p) {
            return None;
        }
        let mut y = r.y + PAD - self.scroll;
        for (i, it) in self.rows().iter().enumerate() {
            if p.1 >= y && p.1 < y + it.height() {
                return it.live().then_some(i);
            }
            y += it.height();
        }
        None
    }
    fn step(&mut self, d: i32) {
        let rows = self.rows();
        let n = rows.len() as i32;
        let mut i = self.row.map_or(if d > 0 { -1 } else { n }, |r| r as i32);
        for _ in 0..n {
            i = (i + d).rem_euclid(n);
            if rows[i as usize].live() {
                self.row = Some(i as usize);
                let top: f32 = rows[..i as usize].iter().map(Item::height).sum();
                let room = self.height() - 2. * PAD;
                self.scroll = self.scroll.clamp((top + ROW - room).max(0.), top.max(0.));
                return;
            }
        }
    }
    fn turn(&mut self, page: Option<usize>) {
        (self.page, self.scroll, self.row) = (page, 0., None);
        self.motion.kick(name("turn"), 1.);
    }

    fn paint(&self, r: &Renderer, a: f32) -> Result<Rect> {
        let m = &self.motion;
        let h = m.ease(name("h"), self.height(), self.height(), 20.);
        let at = self.place(h);
        let at = Rect { y: at.y + if self.up { 8. } else { -8. } * (1. - a), ..at };
        r.shadows(&[at], 18., 9., 0.45 * a)?;
        let c = [0, 1, 2].map(|i| DARK[i] + (self.accent[i] - DARK[i]) * 0.1);
        r.round(at, 18., c, a * if self.glass { 0.62 } else { 1. });
        r.outline(Rect::new(at.x + 0.5, at.y + 0.5, at.w - 1., at.h - 1.), 18., WHITE, 0.13 * a, 1.);
        r.clip(Rect::new(at.x, at.y + 3., at.w, at.h - 6.));
        let turn = m.ease(name("turn"), 0., 0., 14.);
        let side = turn * if self.page.is_some() { 26. } else { -26. };
        let a = a * (1. - turn);
        let mut y = at.y + PAD - m.ease(name("scroll"), self.scroll, self.scroll, 22.);
        for (i, it) in self.rows().iter().enumerate() {
            let h = it.height();
            let b = Rect::new(at.x + PAD, y, at.w - 2. * PAD, h);
            y += h;
            if b.y > at.y + at.h || b.y + h < at.y {
                continue;
            }
            match it.kind {
                Kind::Line => {
                    r.round(Rect::new(b.x + 8., b.y + 5., b.w - 16., 1.), 0.5, WHITE, 0.1 * a);
                    continue;
                }
                Kind::Note => {
                    r.text(&it.label, Font::Small, Left, Rect::new(b.x + 12. + side, b.y + 5., b.w - 24., h - 5.), WHITE, 0.5 * a);
                    continue;
                }
                _ => {}
            }
            let hot = m.ease(name(("hot", self.page, i)), (self.row == Some(i)) as u8 as f32, 0., 24.);
            r.round(b, 12., WHITE, 0.1 * hot * a);
            let ink = if it.grey { 0.38 } else { 0.95 } * a;
            r.text(it.icon, Font::Icon, Center, Rect::new(b.x + 8. + side, b.y, 24., h), self.accent.map(|v| 0.35 + 0.65 * v), ink);
            let bold = matches!(it.kind, Kind::Pick(true)) || it.id == usize::MAX;
            let left = if it.icon.is_empty() { 14. } else { 42. };
            let right = Rect::new(b.x + b.w - 100., b.y, 88., h);
            let taken = match it.kind {
                Kind::Switch(_) => 50.,
                _ if !it.hint.is_empty() => 96.,
                _ => 30.,
            };
            r.text(&it.label, if bold { Font::Time } else { Font::Body }, Left, Rect::new(b.x + left + side, b.y, b.w - left - taken, h), WHITE, ink);
            // A chosen one has its tick at the end.
            let hint = if matches!(it.kind, Kind::Pick(true)) { Rect { x: right.x - 24., ..right } } else { right };
            r.text(&it.hint, Font::Small, Right, hint, WHITE, 0.45 * a);
            match it.kind {
                Kind::Switch(on) => {
                    let k = m.ease(name(("switch", it.id)), on as u8 as f32, on as u8 as f32, 18.);
                    let s = Rect::new(b.x + b.w - 44., b.y + h / 2. - 9., 33., 18.);
                    r.round(s, 9., WHITE, 0.2 * (1. - k) * ink);
                    r.round(s, 9., self.accent, k * ink);
                    r.round(Rect::new(s.x + 3. + 15. * k, s.y + 3., 12., 12.), 6., WHITE, ink);
                }
                Kind::Pick(true) => r.text("\u{E73E}", Font::Icon, Right, right, self.accent, ink),
                Kind::Page(_) => r.text("\u{E76C}", Font::Icon, Right, right, WHITE, 0.45 * ink),
                _ => {}
            }
        }
        r.unclip();
        // More to see further down or up.
        if self.full() > MOST {
            let (room, all) = (h - 24., self.full());
            let long = room * h / all;
            let top = at.y + 12. + (room - long) * self.scroll / (all - h).max(1.);
            r.round(Rect::new(at.x + at.w - 5., top, 3., long), 1.5, WHITE, 0.25 * a);
        }
        Ok(at)
    }
}

/// Shows a menu at a point on the screen. `f` gives the entries when called with nothing; called with a
/// chosen entry it acts on it and gives the new entries, or nothing to close.
pub fn show(p: POINT, accent: Rgb, f: &mut dyn FnMut(Option<usize>) -> Option<Vec<Item>>) {
    let _ = open(p, accent, f);
}
fn open(p: POINT, accent: Rgb, f: &mut dyn FnMut(Option<usize>) -> Option<Vec<Item>>) -> Result<()> {
    unsafe {
        let Some(items) = f(None) else { return Ok(()) };
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = w!("NotchMenu");
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst, lpszClassName: class, hCursor: LoadCursorW(None, IDC_ARROW)?, ..Default::default() });
        let mon = MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut info);
        let (mut dx, mut dy) = (96, 96);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let (s, scr) = (dx as f32 / 96., info.rcMonitor);
        let px = |v: f32| (v * s) as i32;
        let up = p.y > (scr.top + scr.bottom) / 2;
        let (w, h) = (px(WIDE + 2. * EDGE), px(MOST + 2. * EDGE));
        let x = (p.x - px(EDGE)).clamp(scr.left - px(EDGE) + 8, (scr.right - w + px(EDGE) - 8).max(scr.left));
        let y = if up { p.y - h + px(EDGE) } else { p.y - px(EDGE) };
        let win = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP, class, w!("Notch menu"), WS_POPUP, x, y, w, h, None, None, Some(inst), None)?;
        let mut glass = Glass::new().ok();
        let r = Renderer::new(win, w as u32, h as u32, s);
        let Ok(r) = r else {
            let _ = DestroyWindow(win);
            return r.map(|_| ());
        };
        let mut motion = Motion::new();
        motion.page.set(9.);
        motion.still = !crate::system::animations();
        let mut m = Menu { items, page: None, row: None, scroll: 0., motion, accent, up, glass: glass.is_some() };
        QUEUE.with(|q| q.borrow_mut().clear());
        let before = GetForegroundWindow();
        if let Some(g) = &glass {
            let _ = SetWindowPos(g.hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
        let _ = SetWindowPos(win, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
        let _ = SetForegroundWindow(win);

        let (start, mut shown, mut msg) = (Instant::now(), true, MSG::default());
        let (mut dirty, mut had) = (true, false);
        loop {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    PostQuitMessage(msg.wParam.0 as i32);
                    shown = false;
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let front = GetForegroundWindow();
            had |= front == win;
            // Without the keyboard, which Windows may refuse, a click anywhere else closes it instead.
            let elsewhere = if had {
                !front.is_invalid() && front != win
            } else {
                let (p, held) = crate::taskbar::pointer();
                let at = (((p.x - x) as f32) / s, ((p.y - y) as f32) / s);
                held && start.elapsed() > Duration::from_millis(300) && !m.place(m.height()).contains(at)
            };
            if elsewhere || CLOSE.load(Ordering::Relaxed) {
                shown = false;
            }
            for i in QUEUE.with(|q| std::mem::take(&mut *q.borrow_mut())) {
                dirty = true;
                if !shown {
                    break;
                }
                let mut chosen = None;
                match i {
                    In::Down(x, y) => {
                        let p = (x as f32 / s, y as f32 / s);
                        chosen = m.at(p);
                        shown = m.place(m.height()).contains(p);
                    }
                    In::Move(x, y) => m.row = m.at((x as f32 / s, y as f32 / s)),
                    In::Wheel(by) => m.scroll = (m.scroll - by * 72.).clamp(0., (m.full() - m.height()).max(0.)),
                    In::Step(d) => m.step(d),
                    In::Leave => shown = false,
                    In::Type(Typed::Key(k)) => match k {
                        Key::Escape | Key::Left if m.page.is_some() => m.turn(None),
                        Key::Escape => shown = false,
                        Key::Enter | Key::Right | Key::Char(' ') => chosen = m.row,
                        Key::Tab => m.step(1),
                        _ => {}
                    },
                    In::Type(_) => {}
                }
                let rows = m.rows();
                let Some(it) = chosen.and_then(|c| rows.get(c)) else { continue };
                match it.kind {
                    _ if it.id == usize::MAX => m.turn(None),
                    Kind::Page(_) => m.turn(Some(it.id)),
                    _ => match f(Some(it.id)) {
                        Some(new) => m.items = new,
                        None => shown = false,
                    },
                }
            }
            if dirty || !shown || m.motion.moving() {
                dirty = false;
                m.motion.begin();
                let a = m.motion.ease(name("open"), shown as u8 as f32, 0., if shown { 18. } else { 30. });
                r.begin();
                let at = m.paint(&r, a)?;
                r.end()?;
                if let Some(g) = &mut glass {
                    let _ = g.set(&[(at, 18., a)], s);
                }
                if !shown && a < 0.03 {
                    break;
                }
            }
            if !m.motion.moving() {
                MsgWaitForMultipleObjects(None, false, 100, QS_ALLINPUT);
            }
        }
        // Whatever was in front before gets the keyboard back, unless something new took it.
        if GetForegroundWindow() == win {
            let _ = SetForegroundWindow(before);
        }
        drop(r);
        let _ = DestroyWindow(win);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn sample() -> Vec<Item> {
        let widgets = (0..25).map(|i| item(100 + i, "", format!("Widget {i}")).switch(i % 3 > 0)).collect();
        let clips = vec![item(12, "\u{E714}", "Keep the last minute ready").switch(true), note("Sound in clips"), item(400, "", "Discord only").pick(true), item(401, "", "Everything I hear").pick(false)];
        vec![
            item(10, "\u{E74E}", "Save last minute").hint("Ctrl+Alt+C"),
            item(11, "\u{E838}", "Open clips folder").grey(true),
            line(),
            item(1, "\u{E714}", "Clips").page(clips),
            item(2, "\u{E8A9}", "Widgets").page(widgets),
            item(14, "\u{E7FC}", "Hide in fullscreen games").switch(true),
            item(15, "\u{E7E8}", "Start with Windows").switch(false),
        ]
    }

    /// Walks through the menu by keyboard, and draws it into the folder named by NOTCH_PICTURES.
    #[test]
    fn walks_and_looks() {
        let mut m = Menu { items: sample(), page: None, row: None, scroll: 0., motion: Motion::new(), accent: [1.0, 0.62, 0.48], up: false, glass: false };
        m.motion.still = true;
        m.step(1);
        assert_eq!(m.row, Some(0));
        // Skips the grey one and the line.
        m.step(1);
        assert_eq!(m.row, Some(3));
        m.step(-1);
        m.step(-1);
        assert_eq!(m.row, Some(6));
        let win = unsafe { CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP, w!("STATIC"), w!(""), WS_POPUP, 0, 0, 10, 10, None, None, None, None).unwrap() };
        let (w, h) = ((WIDE + 2. * EDGE) as u32, (MOST + 2. * EDGE) as u32);
        let r = Renderer::new(win, w, h, 1.).unwrap();
        for (file, page) in [("main", None), ("clips", Some(1)), ("widgets", Some(2))] {
            m.page = page;
            (m.row, m.scroll) = (None, 0.);
            m.step(1);
            m.motion.begin();
            r.begin();
            let at = m.paint(&r, 1.).unwrap();
            assert!(at.y >= EDGE && at.y + at.h <= EDGE + MOST + 0.1);
            let px = r.pixels(w, h).unwrap();
            if let Some(d) = std::env::var_os("NOTCH_PICTURES") {
                std::fs::write(PathBuf::from(d).join(format!("menu-{file}.raw")), px).unwrap();
            }
            // Every live row can be hit where it is drawn.
            let first = m.rows().iter().position(Item::live).unwrap();
            assert_eq!(m.at((EDGE + 50., EDGE + PAD + 10.)), Some(first));
        }
        // Where the notch shows, with one, two and three screens.
        let screens = [(0, 1920), (1920, 4480), (4480, 5760)].map(|(left, right)| windows::Win32::Foundation::RECT { left, top: 0, right, bottom: 1080 });
        for (n, choice, picked) in [(1, "1", 600), (2, "1", 601), (3, crate::EVERY, 650)] {
            let kept = std::mem::replace(&mut m.items, crate::screen_items(choice, &screens[..n]));
            (m.page, m.row, m.scroll) = (None, None, 0.);
            let ids: Vec<usize> = m.items.iter().filter(|i| matches!(i.kind, Kind::Pick(true))).map(|i| i.id).collect();
            assert_eq!(ids, [picked]);
            m.motion.begin();
            r.begin();
            m.paint(&r, 1.).unwrap();
            let px = r.pixels(w, h).unwrap();
            if let Some(d) = std::env::var_os("NOTCH_PICTURES") {
                std::fs::write(PathBuf::from(d).join(format!("menu-screens{n}.raw")), px).unwrap();
            }
            m.items = kept;
        }
        (m.page, m.row, m.scroll) = (Some(2), None, 0.);
        m.step(1);
        // The arrow keys bring the last of many into view.
        m.step(-1);
        assert!(m.row == Some(m.rows().len() - 1) && (m.scroll - (m.full() - MOST)).abs() < 1.);
    }
}
