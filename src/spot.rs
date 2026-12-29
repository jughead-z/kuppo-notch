//! Search from anywhere: Alt+Space opens one line in the middle of the screen that finds apps, files and
//! folders, does sums and units, and hands everything else to the web.
//!
//! It has a thread and windows of its own, like the bar. Another thread keeps the list of files.
use crate::{
    Typed,
    bar::{self, Row},
    find::{File, List},
    glass::Glass,
    motion::{self, Motion},
    mixer::{Mixer, Voice},
    orders::{self, Mark, Order},
    panel::{Input as Line, Key},
    render::{Align::*, Font, Rect, Renderer, Rgb, WHITE},
    store::Store,
    system, taskbar,
    tools::{self, Found},
};
use std::{
    cell::RefCell,
    collections::HashMap,
    os::windows::process::CommandExt,
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicIsize, AtomicUsize, Ordering::Relaxed},
        mpsc,
    },
    thread::JoinHandle,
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

/// The panel's width, the line on top, a row below it, and the room around it all.
const WIDE: f32 = 620.;
const HEAD: f32 = 58.;
const ROW: f32 = 48.;
const FOOT: f32 = 10.;
const NOTE: f32 = 28.;
const ROOM: f32 = 26.;
const APPS: usize = 4;
const FILES: usize = 6;
/// Bookmarks and copied things together, and how many files stay when there are many of those.
const EXTRA: usize = 3;
/// A sum or a command, apps, files and the web.
const MOST: usize = 1 + APPS + FILES + 1;
const DARK: Rgb = [0.043, 0.039, 0.055];

/// How old the list of files may get, and how long it is kept without being used.
const FRESH: Duration = Duration::from_secs(120);
const KEEP: Duration = Duration::from_secs(15 * 60);

const WAKE: u32 = WM_APP + 1;
const OPEN: u32 = WM_APP + 2;
const GAME: u32 = WM_APP + 3;
const HOTKEY: i32 = 1;

static VIEW: AtomicIsize = AtomicIsize::new(0);
static IN_GAME: AtomicBool = AtomicBool::new(false);
/// Which of `KEYS` opens it, counted from one.
static KEY: AtomicUsize = AtomicUsize::new(0);
static THREAD: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);
/// The second is for when another app has the first.
const KEYS: [(HOT_KEY_MODIFIERS, &str); 2] = [(MOD_ALT, "Alt+Space"), (HOT_KEY_MODIFIERS(MOD_CONTROL.0 | MOD_ALT.0), "Ctrl+Alt+Space")];

pub fn wanted() -> bool {
    if Store::trial().is_some() { std::env::var_os("NOTCH_SPOT").is_some() } else { system::setting("Search") }
}
pub fn start() {
    stop();
    *THREAD.lock().unwrap() = Some(std::thread::spawn(|| {
        system::use_com();
        let _ = run();
        VIEW.store(0, Relaxed);
        KEY.store(0, Relaxed);
    }));
}
pub fn stop() {
    if let Some(t) = THREAD.lock().unwrap().take() {
        // It may still be starting up, so ask until it is gone.
        while !t.is_finished() {
            tell(WM_CLOSE);
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = t.join();
    }
}
/// Games keep Alt+Space for themselves.
pub fn game(on: bool) {
    if IN_GAME.swap(on, Relaxed) != on {
        tell(GAME);
    }
}
pub fn open() {
    tell(OPEN);
}
/// The keys that open it.
pub fn shortcut() -> &'static str {
    KEY.load(Relaxed).checked_sub(1).map_or("", |i| KEYS[i].1)
}
fn tell(m: u32) {
    let h = VIEW.load(Relaxed);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as _)), m, WPARAM(0), LPARAM(0));
        }
    }
}

enum In {
    /// The shortcut, which also closes it, or the menu.
    Toggle,
    Open,
    Key(Key),
    Paste,
    /// Enter with Ctrl: show where it is.
    Reveal,
    Away,
    Move(i32, i32),
    Click(i32),
    Wake,
    Game,
    Display,
    Quit,
}
thread_local!(static QUEUE: RefCell<Vec<In>> = const { RefCell::new(vec![]) });

extern "system" fn wndproc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = (lp.0 as i16 as i32, (lp.0 >> 16) as i16 as i32);
    let i = match m {
        // What Ctrl+Enter types.
        WM_CHAR if wp.0 == 10 => In::Reveal,
        WM_KEYDOWN if wp.0 == VK_UP.0 as usize => In::Key(Key::Up),
        WM_KEYDOWN if wp.0 == VK_DOWN.0 as usize => In::Key(Key::Down),
        WM_HOTKEY => In::Toggle,
        OPEN => In::Open,
        WAKE => In::Wake,
        GAME => In::Game,
        WM_CLOSE => In::Quit,
        WM_ACTIVATE if wp.0 as u16 as u32 == WA_INACTIVE => In::Away,
        WM_MOUSEMOVE => In::Move(x, y),
        WM_LBUTTONUP => In::Click(y),
        WM_DISPLAYCHANGE | WM_DPICHANGED => In::Display,
        // Letting go of Alt must not look for a menu here.
        WM_SYSKEYUP | WM_SYSKEYDOWN if wp.0 == VK_MENU.0 as usize => return LRESULT(0),
        _ => match crate::typed(m, wp) {
            Some(Typed::Key(k)) => In::Key(k),
            Some(Typed::Paste) => In::Paste,
            None => return unsafe { DefWindowProcW(h, m, wp, lp) },
        },
    };
    QUEUE.with(|q| q.borrow_mut().push(i));
    LRESULT(0)
}

/// What the threads that look things up are asked, and what they answer.
enum Ask {
    /// It was opened, so the files should be up to date.
    Ready,
    Files(u32, String),
}
enum Told {
    Apps(Vec<Found>),
    /// The browsers' bookmarks, and the apps that make sound.
    More(Vec<Mark>, Vec<Voice>),
    /// For the text with this number; whether there is a list of files yet.
    Files(u32, Vec<File>, bool),
    Icon(String, Option<Vec<u8>>),
}

#[derive(Clone, PartialEq, Debug)]
enum Hit {
    Plain(Row),
    File(File),
    Order(Order),
    Mark(Mark),
    /// Its number in the clipboard list, and what it says.
    Copied(u64, String),
}

/// Files of a kind share their picture; programs and shortcuts have their own.
fn picture(f: &File) -> String {
    if f.folder {
        return "a folder".into();
    }
    let ext = Path::new(&f.name).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if matches!(&ext[..], "exe" | "lnk" | "ico" | "url") { f.path.clone() } else { format!("a .{ext}") }
}

struct Spot {
    view: HWND,
    hit: HWND,
    r: Option<Renderer>,
    glass: Option<Glass>,
    /// Where the drawing surface is, in pixels.
    corner: (i32, i32),
    scale: f32,
    motion: Motion,
    shown: bool,
    line: Line,
    apps: Vec<Found>,
    marks: Vec<Mark>,
    voices: Vec<Voice>,
    files: Vec<File>,
    /// The number of the text now, and whether its files are still being looked for.
    turn: u32,
    waits: bool,
    /// There is a list of files.
    listed: bool,
    rows: Vec<Hit>,
    row: usize,
    mouse: Option<(i32, i32)>,
    /// The window to give the keyboard back to.
    before: Option<HWND>,
    icons: HashMap<String, Option<Vec<u8>>>,
    ask: mpsc::Sender<Ask>,
    want: mpsc::Sender<Option<(String, String)>>,
    accent: Rgb,
}

impl Spot {
    fn open(&mut self) -> Result<()> {
        if self.shown {
            return Ok(());
        }
        (self.line, self.files, self.row, self.mouse) = (Line::default(), vec![], 0, None);
        self.look();
        self.accent = bar::accent_now();
        let _ = self.ask.send(Ask::Ready);
        // New apps appear at the next search.
        let _ = self.want.send(None);
        unsafe {
            let front = GetForegroundWindow();
            let mon = MonitorFromWindow(front, MONITOR_DEFAULTTOPRIMARY);
            let mut m = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(mon, &mut m);
            let (mut dx, mut dy) = (96, 96);
            let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            let s = dx as f32 / 96.;
            let (w, h) = surface(s);
            if self.r.is_none() || self.scale != s {
                // A window can only have one drawing surface, so the old one goes first.
                self.r = None;
                let mut r = Renderer::new(self.view, w as u32, h as u32, s)?;
                for (name, px) in &self.icons {
                    if let Some(px) = px {
                        r.add_image(name, px, taskbar::ICON);
                    }
                }
                (self.r, self.scale) = (Some(r), s);
            }
            if self.glass.is_none() {
                self.glass = Glass::new().ok();
            }
            let a = m.rcMonitor;
            // A little above the middle, and never past the bottom edge.
            let y = ((a.bottom - a.top) * 22 / 100).min(a.bottom - a.top - h).max(0);
            self.corner = (a.left + (a.right - a.left - w) / 2, a.top + y);
            self.motion.stop();
            self.shown = true;
            self.draw()?;
            for win in self.glass.iter().map(|g| g.hwnd).chain([self.view]) {
                let _ = SetWindowPos(win, Some(HWND_TOPMOST), self.corner.0, self.corner.1, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            }
            self.place();
            self.before = Some(front).filter(|f| !f.is_invalid() && *f != self.hit);
            let _ = SetForegroundWindow(self.hit);
        }
        Ok(())
    }
    /// Puts the window that takes clicks right over the panel.
    fn place(&self) {
        let px = |v: f32| (v * self.scale) as i32;
        unsafe {
            let _ = SetWindowPos(self.hit, Some(HWND_TOPMOST), self.corner.0 + px(ROOM), self.corner.1 + px(ROOM), px(WIDE), px(self.tall()), SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }
    }
    /// `back`: the keyboard goes back to where it was, instead of to what opens.
    fn close(&mut self, back: bool) {
        if !std::mem::take(&mut self.shown) {
            return;
        }
        let before = self.before.take().filter(|_| back);
        unsafe {
            if let Some(b) = before
                && GetForegroundWindow() == self.hit
            {
                let _ = SetForegroundWindow(b);
            }
            for win in self.glass.iter().map(|g| g.hwnd).chain([self.view, self.hit]) {
                let _ = ShowWindow(win, SW_HIDE);
            }
        }
    }

    /// The text changed.
    fn look(&mut self) {
        let text = self.line.string();
        self.turn += 1;
        self.row = 0;
        self.waits = text.trim().chars().count() > 1;
        if self.waits {
            let _ = self.ask.send(Ask::Files(self.turn, text));
        } else {
            self.files.clear();
        }
        self.gather();
    }
    fn gather(&mut self) {
        let text = self.line.string();
        let mut first = orders::read(&text, &self.voices);
        let mut plain = bar::rows(&self.apps, &text);
        // The list of commands needs the room, and nobody looks for "?" on the web.
        let web = plain.pop().filter(|_| !matches!(first[..], [Order::Begin(_), ..]));
        let mut apps = 0;
        plain.retain(|r| {
            apps += matches!(r, Row::App(_)) as usize;
            apps <= APPS
        });
        // A whole command goes first; one that is only begun must not get in the way of an app.
        let begun = if first.is_empty() { orders::begins(&text).filter(|_| apps < APPS) } else { None };
        let mut more: Vec<Hit> = orders::find_marks(&self.marks, &text, 2).into_iter().map(Hit::Mark).collect();
        more.extend(orders::copied(&text, 2).into_iter().map(|c| Hit::Copied(c.0, c.1)));
        more.truncate(EXTRA);
        first.truncate(MOST);
        let rows = first.into_iter().map(Hit::Order).chain(plain.into_iter().map(Hit::Plain)).chain(begun.map(Hit::Order));
        self.rows = rows.collect();
        let room = MOST.saturating_sub(self.rows.len() + more.len() + 1);
        self.rows.extend(self.files.iter().take(FILES.min(room)).cloned().map(Hit::File));
        self.rows.extend(more);
        self.rows.extend(web.map(Hit::Plain));
        self.row = self.row.min(self.rows.len().saturating_sub(1));
        for r in &self.rows {
            let (name, path) = match r {
                Hit::Plain(Row::App(f)) => (f.target.clone(), f.target.clone()),
                Hit::File(f) => (picture(f), f.path.clone()),
                _ => continue,
            };
            if !self.icons.contains_key(&name) {
                self.icons.insert(name.clone(), None);
                let _ = self.want.send(Some((name, path)));
            }
        }
    }
    fn note(&self) -> &'static str {
        if self.line.string().is_empty() {
            ""
        } else if self.waits && !self.listed {
            "Looking through your files for the first time\u{2026}"
        } else if matches!(self.rows.get(self.row), Some(Hit::File(_))) {
            "Enter opens it. Ctrl+Enter shows where it is"
        } else if matches!(self.rows.get(self.row), Some(Hit::Copied(..))) {
            "Enter puts it where you were typing"
        } else {
            ""
        }
    }
    fn tall(&self) -> f32 {
        let rows = self.rows.len() as f32 * ROW;
        HEAD + rows + if self.rows.is_empty() { 0. } else if self.note().is_empty() { FOOT } else { NOTE }
    }

    fn told(&mut self, t: Told) {
        match t {
            Told::Apps(all) => {
                self.apps = all;
                self.gather();
            }
            Told::More(marks, voices) => {
                (self.marks, self.voices) = (marks, voices);
                self.gather();
            }
            Told::Files(turn, files, listed) => {
                self.listed = listed;
                if turn == self.turn {
                    // Until there is a list, more is on its way.
                    (self.files, self.waits) = (files, !listed);
                    self.gather();
                }
            }
            Told::Icon(name, px) => {
                if let (Some(r), Some(px)) = (&mut self.r, &px) {
                    r.add_image(&name, px, taskbar::ICON);
                }
                self.icons.insert(name, px);
            }
        }
    }

    fn choose(&mut self, reveal: bool) {
        let Some(r) = self.rows.get(self.row).cloned() else { return };
        if let Hit::Order(Order::Begin(i)) = r {
            self.line = Line::new(orders::ALL[i].0);
            return self.look();
        }
        let copies = matches!(r, Hit::Plain(Row::Sum(_)) | Hit::Order(_) | Hit::Copied(..));
        self.close(copies);
        match r {
            Hit::File(f) if reveal => {
                if let Some(e) = system::program("explorer.exe") {
                    let _ = std::process::Command::new(e).raw_arg(format!("/select,\"{}\"", f.path)).spawn();
                }
            }
            Hit::File(f) => taskbar::launch(&f.path, ""),
            Hit::Plain(Row::App(f)) => taskbar::launch(&f.target, ""),
            Hit::Plain(Row::Sum(s)) => tools::copy(&s),
            Hit::Plain(Row::Web(s)) => bar::search_web(&s),
            Hit::Order(o) => orders::give(o),
            Hit::Mark(m) => system::open(&m.url),
            Hit::Copied(id, _) => orders::give(Order::Paste(id)),
        }
    }

    fn row_at(&self, y: i32) -> Option<usize> {
        let y = y as f32 / self.scale - HEAD;
        (y >= 0.).then_some((y / ROW) as usize).filter(|i| *i < self.rows.len())
    }
    fn input(&mut self, i: In) {
        match i {
            In::Toggle if self.shown => self.close(true),
            In::Toggle | In::Open => {
                if self.open().is_err() {
                    self.close(true);
                    self.r = None;
                }
            }
            In::Key(_) | In::Paste | In::Reveal | In::Move(..) | In::Click(..) if !self.shown => {}
            In::Key(Key::Escape) => {
                // First the text goes, then the search.
                if self.line.string().is_empty() {
                    self.close(true);
                } else {
                    self.line = Line::default();
                    self.look();
                }
            }
            In::Key(Key::Enter) => self.choose(false),
            In::Reveal => self.choose(true),
            In::Key(k @ (Key::Up | Key::Down)) => {
                let n = self.rows.len().max(1);
                self.row = (self.row + if k == Key::Down { 1 } else { n - 1 }) % n;
            }
            In::Key(k) => {
                let old = self.line.string();
                self.line.key(k, 200);
                if self.line.string() != old {
                    self.look();
                }
            }
            In::Paste => {
                for c in system::clipboard().unwrap_or_default().chars().filter(|c| !c.is_control()).take(200) {
                    self.line.key(Key::Char(c), 200);
                }
                self.look();
            }
            In::Away => self.close(false),
            // It may have opened under a resting pointer, which means nothing.
            In::Move(x, y) => {
                if self.mouse.replace((x, y)).is_some_and(|m| m != (x, y))
                    && let Some(i) = self.row_at(y)
                {
                    self.row = i;
                }
            }
            In::Click(y) => {
                if let Some(i) = self.row_at(y) {
                    self.row = i;
                    self.choose(false);
                }
            }
            In::Display => {
                self.close(false);
                self.r = None;
            }
            In::Wake | In::Game | In::Quit => {}
        }
    }

    fn draw(&mut self) -> Result<()> {
        let Some(r) = &self.r else { return Ok(()) };
        r.begin();
        let (panel, a) = self.paint(r)?;
        r.end()?;
        if let Some(g) = &mut self.glass
            && g.set(&[(panel, 24., a)], self.scale).is_err()
        {
            self.glass = None;
        }
        Ok(())
    }
    fn paint(&self, r: &Renderer) -> Result<(Rect, f32)> {
        let m = &self.motion;
        m.begin();
        let a = m.ease(motion::name("all"), 1., 0., 26.);
        let panel = Rect::new(ROOM, ROOM, WIDE, m.ease(motion::name("tall"), self.tall(), self.tall(), 26.));
        r.shadows(&[panel], 24., 11., 0.55 * a)?;
        let tint = [0, 1, 2].map(|i| DARK[i] + (self.accent[i] - DARK[i]) * 0.13);
        r.round(panel, 24., tint, a * if self.glass.is_some() { 0.78 } else { 0.98 });
        r.outline(Rect::new(panel.x + 0.5, panel.y + 0.5, panel.w - 1., panel.h - 1.), 23.5, WHITE, 0.15 * a, 1.);
        r.clip(panel);
        let line = Rect::new(panel.x + 56., panel.y + 9., WIDE - 76., 40.);
        r.text("\u{E721}", Font::Icon, Center, Rect::new(panel.x + 17., line.y, 30., 40.), self.accent, a);
        if self.line.string().is_empty() {
            r.text("|", Font::Title, Left, Rect { x: line.x - 2., ..line }, WHITE, a * 0.8);
            r.text("Search, or type ? for commands", Font::Title, Left, Rect { x: line.x + 5., ..line }, WHITE, a * 0.45);
        } else {
            r.text(&self.line.with_caret(), Font::Title, Left, line, WHITE, a);
        }
        for (i, row) in self.rows.iter().enumerate() {
            let at = Rect::new(panel.x + 9., panel.y + HEAD + i as f32 * ROW, WIDE - 18., ROW - 2.);
            let on = m.ease(motion::name(("row", i)), (i == self.row) as u8 as f32, 0., 24.);
            r.round(at, 14., WHITE, a * 0.1 * on);
            let pic = Rect::new(at.x + 11., at.y + 9., 28., 28.);
            let (icon, label, below, hint) = match row {
                Hit::Plain(Row::App(f)) => (Err(f.target.clone()), f.name.clone(), "", "Open"),
                Hit::Plain(Row::Sum(s)) => (Ok("\u{E8EF}"), format!("= {s}"), "", "Copy"),
                Hit::Plain(Row::Web(s)) => (Ok("\u{E774}"), format!("Search the web for \u{201C}{s}\u{201D}"), "", ""),
                Hit::File(f) => (Err(picture(f)), f.name.clone(), f.path.rsplit_once('\\').map_or("", |p| p.0), "Open"),
                Hit::Mark(m) => (Ok("\u{E734}"), m.name.clone(), &m.url[..], "Open"),
                Hit::Copied(_, s) => (Ok("\u{E8C8}"), s.clone(), "Copied earlier", "Paste"),
                Hit::Order(o) => {
                    let (icon, label, hint) = words(o);
                    let below = if let Order::Begin(i) = o { orders::ALL[*i].2 } else { "" };
                    (Ok(icon), label, below, hint)
                }
            };
            match icon {
                Ok(glyph) => r.text(glyph, Font::Icon, Center, pic, self.accent, a),
                Err(name) if r.image(&name, pic, a) => {}
                Err(_) => r.round(pic, 8., [0, 1, 2].map(|i| DARK[i] + (self.accent[i] - DARK[i]) * 0.4), a),
            }
            let text = Rect::new(at.x + 51., at.y, at.w - 115., at.h);
            if below.is_empty() {
                r.text(&label, Font::Time, Left, text, WHITE, a);
            } else {
                r.text(&label, Font::Time, Left, Rect { y: at.y + 5., h: 20., ..text }, WHITE, a);
                r.text(below, Font::Small, Left, Rect { y: at.y + 24., h: 17., ..text }, WHITE, a * 0.5);
            }
            r.text(hint, Font::Small, Right, Rect::new(at.x + at.w - 60., at.y, 46., at.h), WHITE, a * 0.5 * on);
        }
        if !self.rows.is_empty() {
            r.text(self.note(), Font::Small, Center, Rect::new(panel.x + 20., panel.y + HEAD + self.rows.len() as f32 * ROW, WIDE - 40., NOTE - 4.), WHITE, a * 0.45);
        }
        r.unclip();
        Ok((panel, a))
    }
}
/// A command's picture, what it is going to do, and what Enter means.
fn words(o: &Order) -> (&'static str, String, &'static str) {
    let icon = |i: usize| orders::ALL[i].1;
    match o {
        Order::Timer(n) => (icon(0), format!("Timer for {}", crate::clock(*n as f64)), "Start"),
        Order::StopTimer => (icon(0), "Stop the timer".into(), "Stop"),
        Order::Todo(t) => (icon(1), format!("To do: {t}"), "Add"),
        Order::Note(t) => (icon(2), format!("Note: {t}"), "Add"),
        Order::Focus if bar::FOCUS.load(Relaxed) => (icon(3), "Stop the focus round".into(), "Stop"),
        Order::Focus => (icon(3), "Start a focus round".into(), "Start"),
        Order::Mute(who, on) => {
            let who = who.as_ref().map_or("everything", |w| &w.1);
            if *on { (icon(4), format!("Mute {who}"), "Mute") } else { ("\u{E767}", format!("Unmute {who}"), "Unmute") }
        }
        Order::Mic(true) => ("\u{EC54}", "Mute the microphone everywhere".into(), "Mute"),
        Order::Mic(false) => ("\u{E720}", "Turn the microphone on again".into(), "Unmute"),
        Order::Clip => (icon(5), "Save the last minute as a clip".into(), "Save"),
        Order::Colour => (icon(6), "Pick a colour from the screen".into(), "Pick"),
        Order::Lock => (icon(7), "Lock this PC".into(), "Lock"),
        Order::Begin(i) => (icon(*i), orders::ALL[*i].0.trim().into(), "Write"),
        Order::Paste(_) => ("\u{E8C8}", String::new(), "Paste"),
    }
}
/// The drawing surface in pixels: the tallest panel and the room around it.
fn surface(scale: f32) -> (i32, i32) {
    let tall = HEAD + MOST as f32 * ROW + NOTE;
    (((WIDE + 2. * ROOM) * scale).ceil() as i32, ((tall + 2. * ROOM) * scale).ceil() as i32)
}

fn new_spot(view: HWND, hit: HWND, ask: mpsc::Sender<Ask>, want: mpsc::Sender<Option<(String, String)>>) -> Spot {
    let mut motion = Motion::new();
    motion.still = !system::animations();
    Spot {
        view,
        hit,
        r: None,
        glass: None,
        corner: (0, 0),
        scale: 1.,
        motion,
        shown: false,
        line: Line::default(),
        apps: vec![],
        marks: vec![],
        voices: vec![],
        files: vec![],
        turn: 0,
        waits: false,
        listed: false,
        rows: vec![],
        row: 0,
        mouse: None,
        before: None,
        icons: HashMap::new(),
        ask,
        want,
        accent: WHITE,
    }
}

/// Keeps the list of files and searches in it.
fn keep_files(asked: mpsc::Receiver<Ask>, tell_it: impl Fn(Told)) {
    let mut list: Option<(List, Instant)> = None;
    // What to look for once there is a list.
    let mut last: Option<(u32, String)> = None;
    loop {
        let first = match asked.recv_timeout(if list.is_some() { KEEP } else { Duration::MAX }) {
            Ok(a) => a,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                list = None;
                continue;
            }
            Err(_) => return,
        };
        let mut due = false;
        for a in std::iter::once(first).chain(asked.try_iter()) {
            match a {
                Ask::Ready => due = true,
                Ask::Files(turn, text) => last = Some((turn, text)),
            }
        }
        let answer = |l: &List, last: &Option<(u32, String)>, done| {
            if let Some((turn, text)) = last {
                tell_it(Told::Files(*turn, l.search(text, FILES), done));
            }
        };
        if let Some((l, _)) = &list {
            answer(l, &last, true);
        }
        if due && list.as_ref().is_none_or(|l| l.1.elapsed() > FRESH) {
            // Typing goes on meanwhile. It is answered from the old list, or from what there is of the first one.
            let mut said = Instant::now();
            let mut during = |new: &List| {
                let mut asks = false;
                for a in asked.try_iter() {
                    if let Ask::Files(turn, text) = a {
                        (last, asks) = (Some((turn, text)), true);
                    }
                }
                match &list {
                    Some((old, _)) if asks => answer(old, &last, true),
                    None if asks || said.elapsed() > Duration::from_millis(400) => {
                        answer(new, &last, false);
                        said = Instant::now();
                    }
                    _ => {}
                }
            };
            let mut new = List::default();
            // Their own folder first, as that is where most of it is.
            let home = std::env::var_os("USERPROFILE").map(std::path::PathBuf::from);
            if let Some(h) = &home {
                new.walk(h, None, &mut during);
            }
            for d in tools::drives() {
                new.walk(Path::new(&format!("{}:\\", d.0)), home.as_deref(), &mut during);
            }
            answer(&new, &last, true);
            list = Some((new, Instant::now()));
        }
    }
}

fn run() -> Result<()> {
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = w!("NotchSearch");
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst, lpszClassName: class, hCursor: LoadCursorW(None, IDC_ARROW)?, hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0), ..Default::default() });
        let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED;
        let make = |ex, title| CreateWindowExW(ex, class, title, WS_POPUP, 0, 0, 1, 1, None, None, Some(inst), None);
        let view = make(ex | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_NOREDIRECTIONBITMAP, w!("Notch search"))?;
        SetLayeredWindowAttributes(view, COLORREF(0), 255, LWA_ALPHA)?;
        // Invisible, but receives the clicks and what is typed.
        let hit = make(ex, w!("Notch search input"))?;
        SetLayeredWindowAttributes(hit, COLORREF(0), 1, LWA_ALPHA)?;

        let (say, told) = mpsc::channel::<Told>();
        let (ask, asked) = mpsc::channel();
        let (want, wanted) = mpsc::channel::<Option<(String, String)>>();
        let files = say.clone();
        std::thread::spawn(move || {
            keep_files(asked, |t| {
                let _ = files.send(t);
                tell(WAKE);
            })
        });
        std::thread::spawn(move || {
            system::use_com();
            let mut mixer = Mixer::default();
            for w in wanted {
                let _ = say.send(match w {
                    None => {
                        let _ = say.send(Told::More(orders::marks(), mixer.list()));
                        tell(WAKE);
                        Told::Apps(tools::apps())
                    }
                    Some((name, path)) => {
                        let px = taskbar::icon(&path);
                        Told::Icon(name, px)
                    }
                });
                tell(WAKE);
            }
        });
        let mut s = new_spot(view, hit, ask, want);
        VIEW.store(view.0 as isize, Relaxed);
        listen(view);
        let result = turn(&mut s, &told);
        s.close(true);
        drop(s);
        let _ = UnregisterHotKey(Some(view), HOTKEY);
        let _ = DestroyWindow(view);
        let _ = DestroyWindow(hit);
        result
    }
}
/// Takes the shortcut, or gives it back while a game runs.
fn listen(view: HWND) {
    unsafe {
        let _ = UnregisterHotKey(Some(view), HOTKEY);
        let on = if IN_GAME.load(Relaxed) { None } else { KEYS.iter().position(|k| RegisterHotKey(Some(view), HOTKEY, k.0 | MOD_NOREPEAT, VK_SPACE.0 as u32).is_ok()) };
        KEY.store(on.map_or(0, |i| i + 1), Relaxed);
    }
}

fn turn(s: &mut Spot, told: &mpsc::Receiver<Told>) -> Result<()> {
    let (mut msg, mut used, mut dirty) = (MSG::default(), Instant::now(), false);
    loop {
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        for i in QUEUE.with(|q| std::mem::take(&mut *q.borrow_mut())) {
            match i {
                In::Quit => return Ok(()),
                In::Game => listen(s.view),
                i => s.input(i),
            }
            dirty = true;
        }
        while let Ok(t) = told.try_recv() {
            s.told(t);
            dirty = true;
        }
        if !s.shown {
            // Nothing is kept on the graphics card for long.
            if used.elapsed() > Duration::from_secs(20) {
                (s.r, s.glass) = (None, None);
            }
            unsafe { MsgWaitForMultipleObjects(None, false, if s.r.is_none() && s.glass.is_none() { u32::MAX } else { 5000 }, QS_ALLINPUT) };
            continue;
        }
        used = Instant::now();
        if dirty {
            s.place();
        }
        if (dirty || s.motion.moving()) && s.draw().is_err() {
            // The graphics driver started over; the next one gets a new surface.
            s.close(true);
            s.r = None;
        }
        dirty = false;
        if !s.motion.moving() {
            unsafe { MsgWaitForMultipleObjects(None, false, u32::MAX, QS_ALLINPUT) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spot() -> (Spot, mpsc::Receiver<Ask>) {
        let (ask, asked) = mpsc::channel();
        let mut s = new_spot(HWND::default(), HWND::default(), ask, mpsc::channel().0);
        s.shown = true;
        s.motion.still = true;
        s.apps = ["Discord", "Discover", "Disk Cleanup", "Display settings", "Disk tools", "Budget Planner"].map(|n| Found { name: n.into(), target: format!("app {n}") }).to_vec();
        (s, asked)
    }
    fn write(s: &mut Spot, t: &str) {
        t.chars().for_each(|c| s.input(In::Key(Key::Char(c))));
    }
    fn file(folder: &str, name: &str) -> File {
        File { name: name.into(), path: format!("C:\\Users\\Sam\\{folder}\\{name}"), folder: !name.contains('.') }
    }

    #[test]
    fn answers_follow_the_text() {
        let (mut s, asked) = spot();
        write(&mut s, "bud");
        assert!(matches!(&s.rows[..], [Hit::Plain(Row::App(a)), Hit::Plain(Row::Web(_))] if a.name == "Budget Planner"));
        assert!(matches!(asked.try_iter().last(), Some(Ask::Files(t, w)) if t == s.turn && w == "bud"));
        // The first list is being made.
        s.told(Told::Files(s.turn, vec![], false));
        assert!(s.note().starts_with("Looking"));
        // An answer for what was there before doesn't count.
        s.told(Told::Files(s.turn - 1, vec![file("Old", "bu.txt")], true));
        assert_eq!(s.rows.len(), 2);
        s.told(Told::Files(s.turn, vec![file("Trip", "Budget.xlsx"), file("Trip", "Budgets")], true));
        assert!(s.rows.len() == 4 && matches!(&s.rows[1], Hit::File(f) if f.name == "Budget.xlsx") && matches!(&s.rows[3], Hit::Plain(Row::Web(_))));
        // Around the end, and back to the first when the text changes.
        s.input(In::Key(Key::Up));
        assert_eq!(s.row, 3);
        s.input(In::Key(Key::Down));
        s.input(In::Key(Key::Down));
        assert!(s.row == 1 && s.note().starts_with("Enter"));
        write(&mut s, "g");
        assert_eq!(s.row, 0);
        s.input(In::Key(Key::Escape));
        assert!(s.shown && s.rows.is_empty() && s.files.is_empty() && s.tall() == HEAD);
        s.input(In::Key(Key::Escape));
        assert!(!s.shown);
    }

    #[test]
    fn commands_and_more() {
        let (mut s, _asked) = spot();
        let voice = |n: &str| Voice { key: n.into(), name: n.into(), open: String::new(), face: String::new(), volume: 1., mute: false, peak: 0., playing: true };
        s.told(Told::More(vec![Mark { name: "Disk guide".into(), url: "https://example.org/disk".into() }], vec![voice("Discord")]));
        write(&mut s, "mute dis");
        assert_eq!(s.rows[0], Hit::Order(Order::Mute(Some(("Discord".into(), "Discord".into())), true)));
        s.input(In::Key(Key::Escape));
        // One that is only begun comes after the apps, and Enter writes the rest of the word.
        write(&mut s, "tim");
        assert_eq!(s.rows[0], Hit::Order(Order::Begin(0)));
        s.input(In::Key(Key::Enter));
        assert!(s.shown && s.line.string() == "timer ");
        write(&mut s, "5");
        assert_eq!(s.rows[0], Hit::Order(Order::Timer(300)));
        s.input(In::Key(Key::Escape));
        write(&mut s, "?");
        assert!(s.rows.len() == orders::ALL.len() && s.rows.len() <= MOST);
        s.input(In::Key(Key::Escape));
        write(&mut s, "disk");
        s.told(Told::Files(s.turn, (0..20).map(|i| file("a", &format!("{i}.txt"))).collect(), true));
        assert!(s.rows.len() <= MOST && s.rows.contains(&Hit::Mark(s.marks[0].clone())) && matches!(s.rows.last(), Some(Hit::Plain(Row::Web(_)))));
        assert!(((s.tall() + 2. * ROOM) as i32) <= surface(1.).1);
    }

    #[test]
    fn everything_has_room() {
        let (mut s, _asked) = spot();
        s.told(Told::Files(0, vec![], true));
        write(&mut s, "dis");
        s.told(Told::Files(s.turn, (0..20).map(|i| file("a", &format!("{i}.txt"))).collect(), true));
        assert_eq!(s.rows.len(), APPS + FILES + 1);
        s.row = APPS;
        assert!(((s.tall() + 2. * ROOM) as i32) < surface(1.).1);
        // Resting where it opens chooses nothing; moving does.
        s.row = 0;
        let y = (HEAD + 2.5 * ROW) as i32;
        s.input(In::Move(9, y));
        assert_eq!(s.row, 0);
        s.input(In::Move(10, y));
        assert_eq!(s.row, 2);
        assert!(s.row_at(10).is_none() && s.row_at(5000).is_none());
    }

    #[test]
    fn pictures_are_shared() {
        assert_eq!(picture(&file("a", "x.PDF")), picture(&file("b", "y.pdf")));
        assert_ne!(picture(&file("a", "x.exe")), picture(&file("b", "x.exe")));
        assert_eq!(picture(&file("a", "Folder")), "a folder");
    }

    /// Draws it with made-up files, to be looked at.
    #[test]
    fn looks() {
        let Some(dir) = std::env::var_os("NOTCH_PICTURES").map(std::path::PathBuf::from) else { return };
        system::use_com();
        let (mut s, _asked) = spot();
        s.accent = [1.0, 0.62, 0.48];
        s.apps = tools::apps();
        s.apps.retain(|a| ["Calculator", "Calendar", "Camera"].contains(&&a.name[..]));
        let win = unsafe { CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP, w!("STATIC"), w!(""), WS_POPUP, 0, 0, 10, 10, None, None, None, None).unwrap() };
        let (w, h) = surface(1.);
        let mut r = Renderer::new(win, w as u32, h as u32, 1.).unwrap();
        for (file_, text, files, listed, row) in [
            ("empty", "", vec![], true, 0),
            ("files", "cal", vec![file("Documents\\School", "Calculus notes.pdf"), file("Pictures", "Calendar 2026.png"), file("Documents", "Calls"), file("Documents\\Work\\Reports\\Archive of everything from the past years\\Even more", "Calibration report with a very long name that can't fit in one line at all.txt")], true, 2),
            ("first", "calc", vec![], false, 0),
            ("sum", "5 km to miles", vec![], true, 0),
            ("commands", "?", vec![], true, 1),
            ("timer", "timer 10", vec![], true, 0),
            ("mute", "mute dis", vec![], true, 0),
            ("marks", "cal", vec![file("Documents\\School", "Calculus notes.pdf")], true, 3),
        ] {
            s.line = Line::new(text);
            if file_ == "mute" {
                s.voices = vec![Voice { key: "d".into(), name: "Discord".into(), open: String::new(), face: String::new(), volume: 1., mute: false, peak: 0., playing: true }];
            }
            if file_ == "marks" {
                s.marks = vec![Mark { name: "Calendar of the year".into(), url: "https://example.org/calendar".into() }];
            }
            s.look();
            if file_ == "marks" {
                s.rows.insert(s.rows.len() - 1, Hit::Copied(1, "Call Sam about the calendar on Friday".into()));
            }
            s.told(Told::Files(s.turn, files, listed));
            s.row = row.min(s.rows.len().saturating_sub(1));
            for row in &s.rows {
                let (name, px) = match row {
                    Hit::Plain(Row::App(f)) => (f.target.clone(), taskbar::icon(&f.target)),
                    Hit::File(f) if f.folder => (picture(f), taskbar::icon("C:\\Users")),
                    _ => continue,
                };
                if let Some(px) = px {
                    r.add_image(&name, &px, taskbar::ICON);
                }
            }
            r.begin();
            s.paint(&r).unwrap();
            std::fs::write(dir.join(format!("spot-{file_}.raw")), r.pixels(w as u32, h as u32).unwrap()).unwrap();
        }
    }
}
