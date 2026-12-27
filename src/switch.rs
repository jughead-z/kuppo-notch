//! Alt+Tab with live pictures of the windows, in place of Windows' own.
//!
//! Windows keeps Alt+Tab for itself, so the only way in is to listen to the keyboard. The listener has
//! a thread of its own, looks for the few keys below and passes everything else on untouched. It
//! remembers nothing, and during fullscreen games it is taken away entirely.
use crate::{
    bar,
    glass::Glass,
    motion::{self, Motion},
    render::{Align::*, Font, Rect, Renderer, Rgb, WHITE},
    store::Store,
    system,
    taskbar::{self, Window, Windows},
    thumbs::{self, Shot, Thumbs},
};
use std::{
    cell::RefCell,
    collections::HashMap,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering::Relaxed},
        mpsc,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
        UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::{Result, w},
};

/// A card, its title line, the gap between two, the edge of the panel, and the room around that.
const CARD: (f32, f32) = (244., 182.);
const TITLE: f32 = 36.;
const GAP: f32 = 10.;
const EDGE: f32 = 16.;
const ROOM: f32 = 22.;
const DARK: Rgb = [0.043, 0.039, 0.055];
/// A quick Alt+Tab switches without showing anything.
const WAIT: Duration = Duration::from_millis(110);

const STEP: u32 = WM_APP + 1;
const DONE: u32 = WM_APP + 2;
const CANCEL: u32 = WM_APP + 3;
const WAKE: u32 = WM_APP + 4;
const GAME: u32 = WM_APP + 5;
/// A key that means nothing to anyone. Without it, letting go of Alt would open an app's menu.
const NOTHING: VIRTUAL_KEY = VIRTUAL_KEY(0xE8);

static VIEW: AtomicIsize = AtomicIsize::new(0);
static OPEN: AtomicBool = AtomicBool::new(false);
static LISTENER: AtomicU32 = AtomicU32::new(0);
static IN_GAME: AtomicBool = AtomicBool::new(false);
static THREADS: Mutex<Vec<JoinHandle<()>>> = Mutex::new(vec![]);

pub fn wanted() -> bool {
    if Store::trial().is_some() {
        return std::env::var_os("NOTCH_SWITCH").is_some();
    }
    // Whoever has the new bar gets this with it, until they say otherwise.
    system::text_setting("AltTab").map_or_else(bar::wanted, |s| s == "on")
}
pub fn set_wanted(on: bool) {
    system::set_text_setting("AltTab", if on { "on" } else { "off" });
}

pub fn start() {
    stop();
    *THREADS.lock().unwrap() = vec![
        std::thread::spawn(|| {
            system::use_com();
            let _ = run();
            VIEW.store(0, Relaxed);
            OPEN.store(false, Relaxed);
        }),
        std::thread::spawn(listen),
    ];
}
pub fn stop() {
    let threads = std::mem::take(&mut *THREADS.lock().unwrap());
    for t in threads {
        // It may still be starting up, so ask until it is gone.
        while !t.is_finished() {
            tell(WM_CLOSE, 0);
            unsafe {
                let _ = PostThreadMessageW(LISTENER.load(Relaxed), WM_QUIT, WPARAM(0), LPARAM(0));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = t.join();
    }
}
/// Games get their keyboard to themselves.
pub fn game(on: bool) {
    if IN_GAME.swap(on, Relaxed) != on {
        unsafe {
            let _ = PostThreadMessageW(LISTENER.load(Relaxed), GAME, WPARAM(0), LPARAM(0));
        }
    }
}

fn tell(m: u32, by: isize) {
    let h = VIEW.load(Relaxed);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as _)), m, WPARAM(0), LPARAM(by));
        }
    }
}

/// What a key means here: a message for the switcher, and whether others still get the key.
#[derive(PartialEq, Debug)]
enum Means {
    Nothing,
    Tell(u32, isize, bool),
}
fn meaning(key: VIRTUAL_KEY, down: bool, alt: bool, ctrl: bool, shift: bool, open: bool) -> Means {
    let step = |by| Means::Tell(STEP, by, false);
    match key {
        VK_TAB if down && alt && !ctrl => step(if shift { -1 } else { 1 }),
        _ if !open => Means::Nothing,
        VK_LMENU | VK_RMENU | VK_MENU if !down => Means::Tell(DONE, 0, true),
        VK_ESCAPE if down => Means::Tell(CANCEL, 0, false),
        VK_RIGHT if down => step(1),
        VK_LEFT if down => step(-1),
        VK_DOWN if down => step(1000),
        VK_UP if down => step(-1000),
        _ => Means::Nothing,
    }
}

extern "system" fn key(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if code == HC_ACTION as i32 && VIEW.load(Relaxed) != 0 {
            let k = &*(lp.0 as *const KBDLLHOOKSTRUCT);
            let held = |k: VIRTUAL_KEY| GetAsyncKeyState(k.0 as i32) < 0;
            let down = matches!(wp.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            let open = OPEN.load(Relaxed);
            let vk = VIRTUAL_KEY(k.vkCode as u16);
            // Nothing else about the keyboard is even asked for while typing.
            if (vk == VK_TAB || open)
                && let Means::Tell(m, by, pass) = meaning(vk, down, k.flags.contains(LLKHF_ALTDOWN), held(VK_CONTROL), held(VK_SHIFT), open)
            {
                if m == STEP && !open {
                    OPEN.store(true, Relaxed);
                    let i = |f| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: NOTHING, dwFlags: f, ..Default::default() } } };
                    SendInput(&[i(Default::default()), i(KEYEVENTF_KEYUP)], size_of::<INPUT>() as i32);
                } else if m == DONE || m == CANCEL {
                    OPEN.store(false, Relaxed);
                }
                tell(m, by);
                if !pass {
                    return LRESULT(1);
                }
            }
        }
        CallNextHookEx(None, code, wp, lp)
    }
}

fn listen() {
    unsafe {
        let mut msg = MSG::default();
        // Makes sure this thread can be sent messages before anyone knows of it.
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        LISTENER.store(GetCurrentThreadId(), Relaxed);
        let mut hook: Option<HHOOK> = None;
        loop {
            let game = IN_GAME.load(Relaxed);
            if game && let Some(h) = hook.take() {
                let _ = UnhookWindowsHookEx(h);
            } else if !game && hook.is_none() {
                hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(key), GetModuleHandleW(None).ok().map(Into::into), 0).ok();
            }
            if !GetMessageW(&mut msg, None, 0, 0).as_bool() {
                break;
            }
        }
        if let Some(h) = hook {
            let _ = UnhookWindowsHookEx(h);
        }
        LISTENER.store(0, Relaxed);
    }
}

/// Columns, rows and the scale for so many cards, in the space there is.
fn grid(n: usize, (w, h): (f32, f32)) -> (usize, usize, f32) {
    let fits = |across: usize| {
        let rows = n.div_ceil(across);
        let k = ((w - 2. * EDGE) / (across as f32 * (CARD.0 + GAP) - GAP)).min((h - 2. * EDGE) / (rows as f32 * (CARD.1 + GAP) - GAP));
        (across, rows, k.min(1.))
    };
    // The largest cards win; then the shape that looks best on a wide screen.
    let odd = |(across, rows, _): &(usize, usize, f32)| (*across as f32 / *rows as f32 - if n <= 4 { 4. } else { 1.7 }).abs() + 0.15 * (across * rows - n) as f32;
    (1..=n.clamp(1, 12)).map(fits).min_by(|a, b| b.2.total_cmp(&a.2).then(odd(a).total_cmp(&odd(b)))).unwrap()
}

/// The card to go to from `at`, which may be in another row.
fn step(at: usize, by: isize, n: usize, across: usize) -> usize {
    match by {
        1000 if at + across < n => at + across,
        1000 if at / across < (n - 1) / across => n - 1,
        -1000 if at >= across => at - across,
        1000 | -1000 => at,
        _ => (at as isize + by).rem_euclid(n.max(1) as isize) as usize,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum In {
    Step(isize),
    Done,
    Cancel,
    Move(i32, i32),
    Click(i32, i32),
    Wake,
    Quit,
}
thread_local!(static QUEUE: RefCell<Vec<In>> = const { RefCell::new(vec![]) });

extern "system" fn wndproc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = (lp.0 as i16 as i32, (lp.0 >> 16) as i16 as i32);
    let i = match m {
        STEP => In::Step(lp.0),
        DONE => In::Done,
        CANCEL => In::Cancel,
        WAKE => In::Wake,
        WM_CLOSE => In::Quit,
        WM_MOUSEMOVE => In::Move(x, y),
        WM_LBUTTONUP => In::Click(x, y),
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        _ => return unsafe { DefWindowProcW(h, m, wp, lp) },
    };
    QUEUE.with(|q| q.borrow_mut().push(i));
    LRESULT(0)
}

type Icons = HashMap<String, Option<Vec<u8>>>;

struct Switch {
    view: HWND,
    hit: HWND,
    r: Option<Renderer>,
    glass: Option<Glass>,
    thumbs: Option<Thumbs>,
    /// The size the drawing surface was made for, in pixels.
    made: (i32, i32),
    scale: f32,
    size: (f32, f32),
    space: (f32, f32),
    motion: Motion,
    list: Windows,
    windows: Vec<Window>,
    at: usize,
    since: Option<Instant>,
    shown: bool,
    mouse: Option<(i32, i32)>,
    icons: Icons,
    want: mpsc::Sender<(String, String)>,
    accent: Rgb,
}

impl Switch {
    fn open(&mut self, by: isize) {
        self.windows = self.list.in_front();
        if self.windows.is_empty() {
            OPEN.store(false, Relaxed);
            return;
        }
        // From the desktop, the first window is already another one.
        let from = if self.windows[0].id == taskbar::front() { 0 } else if by > 0 { -1 } else { 0 };
        self.at = (from + by.signum()).rem_euclid(self.windows.len() as isize) as usize;
        self.since = Some(Instant::now());
        self.mouse = None;
        self.accent = bar::accent_now();
        for w in &self.windows {
            if !self.icons.contains_key(&w.open) {
                self.icons.insert(w.open.clone(), None);
                let _ = self.want.send((w.open.clone(), w.face.clone()));
            }
        }
    }

    /// Makes the windows the right size, on the screen that is in use.
    fn show(&mut self) -> Result<()> {
        unsafe {
            let mon = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY);
            let mut m = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(mon, &mut m);
            let (mut dx, mut dy) = (96, 96);
            let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            let s = dx as f32 / 96.;
            let work = m.rcMonitor;
            let (sw, sh) = (work.right - work.left, work.bottom - work.top);
            self.place((sw as f32 / s * 0.86, sh as f32 / s * 0.8));
            let px = (((self.size.0 + 2. * ROOM) * s).ceil() as i32, ((self.size.1 + 2. * ROOM) * s).ceil() as i32);
            if self.r.is_none() || self.made != px || self.scale != s {
                // A window can only have one drawing surface, so the old one goes first.
                self.r = None;
                let mut r = Renderer::new(self.view, px.0 as u32, px.1 as u32, s)?;
                for (open, i) in &self.icons {
                    if let Some(i) = i {
                        r.add_image(open, i, taskbar::ICON);
                    }
                }
                self.r = Some(r);
                (self.made, self.scale) = (px, s);
            }
            if self.glass.is_none() {
                self.glass = Glass::new().ok();
            }
            self.motion.stop();
            self.draw()?;
            let (x, y) = (work.left + (sw - px.0) / 2, work.top + (sh - px.1) / 2);
            for h in self.glass.iter().map(|g| g.hwnd).chain([self.view, self.hit]) {
                let _ = SetWindowPos(h, Some(HWND_TOPMOST), x, y, px.0, px.1, SWP_NOACTIVATE | SWP_SHOWWINDOW);
            }
            self.shown = true;
        }
        Ok(())
    }
    fn place(&mut self, space: (f32, f32)) {
        self.space = space;
        let (across, rows, k) = grid(self.windows.len(), space);
        self.size = (across as f32 * (CARD.0 + GAP) * k - GAP * k + 2. * EDGE, rows as f32 * (CARD.1 + GAP) * k - GAP * k + 2. * EDGE);
    }

    fn hide(&mut self) {
        if std::mem::take(&mut self.shown) {
            for h in self.glass.iter().map(|g| g.hwnd).chain([self.view, self.hit]) {
                unsafe {
                    let _ = ShowWindow(h, SW_HIDE);
                }
            }
            if let Some(t) = &mut self.thumbs {
                t.set(&[], 1.);
            }
        }
        self.since = None;
        OPEN.store(false, Relaxed);
    }
    fn finish(&mut self) {
        if self.since.is_some() {
            let to = self.windows.get(self.at).map(|w| w.id);
            self.hide();
            if let Some(id) = to {
                taskbar::show(id);
            }
        }
    }

    /// The cards, on a surface with `ROOM` around the panel. A shorter last row sits in the middle.
    fn cards(&self) -> Vec<Rect> {
        let n = self.windows.len();
        let (across, rows, k) = grid(n, self.space);
        let (w, h, gap) = (CARD.0 * k, CARD.1 * k, GAP * k);
        let whole = across as f32 * (w + gap) - gap;
        // Fewer cards than at the start, because one was closed: stay in the middle.
        let (x0, y0) = (ROOM + (self.size.0 - whole) / 2., ROOM + (self.size.1 - rows as f32 * (h + gap) + gap) / 2.);
        (0..n)
            .map(|i| {
                let row = i / across;
                let here = if row == rows - 1 { n - row * across } else { across };
                let start = x0 + (whole - here as f32 * (w + gap) + gap) / 2.;
                Rect::new(start + (i % across) as f32 * (w + gap), y0 + row as f32 * (h + gap), w, h)
            })
            .collect()
    }
    fn cross(c: Rect) -> Rect {
        Rect::new(c.x + c.w - 31., c.y + 6., 25., 25.)
    }

    fn input(&mut self, i: In) {
        let local = |x: i32, y: i32| (x as f32 / self.scale, y as f32 / self.scale);
        match i {
            In::Step(by) if self.since.is_none() => self.open(by),
            In::Step(by) => self.at = step(self.at, by, self.windows.len(), grid(self.windows.len(), self.space).0),
            In::Done => self.finish(),
            In::Cancel => self.hide(),
            // It may have opened under a resting pointer, which means nothing.
            In::Move(x, y) => {
                let first = self.mouse.is_none();
                if self.mouse.replace((x, y)).is_some_and(|m| m != (x, y)) && !first {
                    if let Some(i) = self.cards().iter().position(|c| c.contains(local(x, y))) {
                        self.at = i;
                    }
                }
            }
            In::Click(x, y) => {
                let p = local(x, y);
                let Some((i, c)) = self.cards().into_iter().enumerate().find(|(_, c)| c.contains(p)) else { return };
                self.at = i;
                if !Self::cross(c).contains(p) {
                    return self.finish();
                }
                taskbar::close(self.windows.remove(i).id);
                self.at = i.min(self.windows.len().saturating_sub(1));
                if self.windows.is_empty() {
                    self.hide();
                }
            }
            In::Wake | In::Quit => {}
        }
    }

    fn draw(&mut self) -> Result<()> {
        let Some(r) = &self.r else { return Ok(()) };
        r.begin();
        let (panel, a, shots) = self.paint(r)?;
        r.end()?;
        if let Some(t) = &mut self.thumbs {
            t.set(&shots, self.scale);
        }
        if let Some(g) = &mut self.glass
            && g.set(&[(panel, 24., a)], self.scale).is_err()
        {
            self.glass = None;
        }
        Ok(())
    }
    fn paint(&self, r: &Renderer) -> Result<(Rect, f32, Vec<Shot>)> {
        let m = &self.motion;
        m.begin();
        let a = m.ease(motion::name("all"), 1., 0., 26.);
        let cards = self.cards();
        let to = cards.iter().fold((f32::MAX, f32::MAX, 0f32, 0f32), |b, c| (b.0.min(c.x), b.1.min(c.y), b.2.max(c.x + c.w), b.3.max(c.y + c.h)));
        // The panel follows when a window is closed.
        let side = |n: &str, v: f32| m.ease(motion::name(n), v, v, 16.);
        let (x, y, x2, y2) = (side("l", to.0 - EDGE), side("t", to.1 - EDGE), side("r", to.2 + EDGE), side("b", to.3 + EDGE));
        let panel = Rect::new(x, y, x2 - x, y2 - y);
        r.shadows(&[panel], 24., 9., 0.5 * a)?;
        let tint = [0, 1, 2].map(|i| DARK[i] + (self.accent[i] - DARK[i]) * 0.13);
        r.round(panel, 24., tint, a * if self.glass.is_some() { 0.72 } else { 0.98 });
        r.outline(Rect::new(panel.x + 0.5, panel.y + 0.5, panel.w - 1., panel.h - 1.), 23.5, WHITE, 0.15 * a, 1.);

        let mut shots = vec![];
        for (i, (w, c)) in self.windows.iter().zip(&cards).enumerate() {
            let id = |what: &str| motion::name((what, w.id));
            let c = Rect { x: m.ease(id("x"), c.x, c.x, 18.), y: m.ease(id("y"), c.y, c.y, 18.), ..*c };
            let on = m.ease(id("on"), (i == self.at) as u8 as f32, 0., 20.);
            r.round(c, 15., WHITE, a * (0.045 + 0.1 * on));
            let icon = Rect::new(c.x + 11., c.y + 9., 19., 19.);
            if !r.image(&w.open, icon, a) {
                r.round(icon, 5., WHITE, 0.15 * a);
            }
            r.text(&w.title, Font::Small, Left, Rect::new(c.x + 38., c.y + 1., c.w - 48. - 24. * on, TITLE), WHITE, a * (0.75 + 0.25 * on));
            if on > 0.05 {
                let x = Self::cross(c);
                r.squish(x, 0.6);
                r.text("\u{E711}", Font::Icon, Center, x, WHITE, 0.8 * on * a);
                r.unsquish();
            }
            let pic = Rect::new(c.x + 9., c.y + TITLE, c.w - 18., c.h - TITLE - 10.);
            if self.thumbs.is_some() && thumbs::has(w.id) {
                shots.push((w.id, pic, a));
            } else {
                // Windows keeps no picture of a minimised window.
                r.round(pic, 9., WHITE, 0.04 * a);
                let big = Rect::new(pic.x + pic.w / 2. - 22., pic.y + pic.h / 2. - 22., 44., 44.);
                r.image(&w.open, big, a);
            }
        }
        // The frame glides from card to card.
        if let Some(c) = cards.get(self.at) {
            let go = |n: &str, v: f32| m.spring(motion::name(("frame", n)), v, v);
            let f = Rect::new(go("x", c.x) - 1., go("y", c.y) - 1., go("w", c.w) + 2., go("h", c.h) + 2.);
            r.outline(f, 16., self.accent.map(|v| 0.15 + 0.85 * v), a, 2.5);
        }
        Ok((panel, a, shots))
    }
}

fn new_switch(view: HWND, hit: HWND, want: mpsc::Sender<(String, String)>) -> Switch {
    let mut motion = Motion::new();
    motion.still = !system::animations();
    Switch {
        view,
        hit,
        r: None,
        glass: None,
        thumbs: None,
        made: (0, 0),
        scale: 1.,
        size: (0., 0.),
        space: (1600., 860.),
        motion,
        list: Default::default(),
        windows: vec![],
        at: 0,
        since: None,
        shown: false,
        mouse: None,
        icons: HashMap::new(),
        want,
        accent: WHITE,
    }
}

fn run() -> Result<()> {
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = w!("NotchSwitch");
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst, lpszClassName: class, hCursor: LoadCursorW(None, IDC_ARROW)?, hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0), ..Default::default() });
        let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED;
        let make = |ex, title| CreateWindowExW(ex, class, title, WS_POPUP, 0, 0, 1, 1, None, None, Some(inst), None);
        let view = make(ex | WS_EX_TRANSPARENT | WS_EX_NOREDIRECTIONBITMAP, w!("Notch switcher"))?;
        SetLayeredWindowAttributes(view, COLORREF(0), 255, LWA_ALPHA)?;
        // Invisible, but receives the clicks.
        let hit = make(ex, w!("Notch switcher input"))?;
        SetLayeredWindowAttributes(hit, COLORREF(0), 1, LWA_ALPHA)?;

        // Icons take a while the first time, so they come in when they are ready.
        let (want, wanted) = mpsc::channel::<(String, String)>();
        let (give, icons) = mpsc::channel();
        std::thread::spawn(move || {
            system::use_com();
            for (open, face) in wanted {
                let _ = give.send((open.clone(), taskbar::icon(&face).or_else(|| taskbar::icon(&open))));
                tell(WAKE, 0);
            }
        });
        let mut s = new_switch(view, hit, want);
        s.thumbs = Some(Thumbs::new(view));
        // The first time, asking who owns each window takes longest.
        s.list.in_front();
        VIEW.store(view.0 as isize, Relaxed);
        let result = turn(&mut s, &icons);
        s.hide();
        drop(s);
        let _ = DestroyWindow(view);
        let _ = DestroyWindow(hit);
        result
    }
}

fn turn(s: &mut Switch, icons: &mpsc::Receiver<(String, Option<Vec<u8>>)>) -> Result<()> {
    let (mut msg, mut used, mut dirty) = (MSG::default(), Instant::now(), false);
    loop {
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
        }
        for i in QUEUE.with(|q| std::mem::take(&mut *q.borrow_mut())) {
            if i == In::Quit {
                return Ok(());
            }
            s.input(i);
            dirty = true;
        }
        while let Ok((open, px)) = icons.try_recv() {
            if let (Some(r), Some(px)) = (&mut s.r, &px) {
                r.add_image(&open, px, taskbar::ICON);
            }
            s.icons.insert(open, px);
            dirty = true;
        }
        let Some(since) = s.since else {
            // Nothing is kept on the graphics card for long.
            let rest = used.elapsed() > Duration::from_secs(20);
            if rest {
                (s.r, s.glass) = (None, None);
            }
            unsafe { MsgWaitForMultipleObjects(None, false, if s.r.is_none() && s.glass.is_none() { u32::MAX } else { 5000 }, QS_ALLINPUT) };
            continue;
        };
        used = Instant::now();
        // Alt was let go where the listener couldn't see it, such as on the lock screen.
        if since.elapsed() > Duration::from_millis(300) && unsafe { GetAsyncKeyState(VK_MENU.0 as i32) } >= 0 {
            s.finish();
            continue;
        }
        if !s.shown {
            if since.elapsed() >= WAIT {
                if s.show().is_err() {
                    // Switching still works, just unseen.
                    s.r = None;
                    s.shown = true;
                }
                dirty = true;
            }
        } else if (dirty || s.motion.moving()) && s.draw().is_err() {
            s.r = None;
        }
        if s.shown {
            dirty = false;
        }
        if !s.motion.moving() || !s.shown {
            unsafe { MsgWaitForMultipleObjects(None, false, if s.shown { 60 } else { 10 }, QS_ALLINPUT) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys() {
        let m = |k, down, alt, open| meaning(k, down, alt, false, false, open);
        assert_eq!(m(VK_TAB, true, true, false), Means::Tell(STEP, 1, false));
        assert_eq!(meaning(VK_TAB, true, true, false, true, true), Means::Tell(STEP, -1, false));
        // Ctrl+Alt+Tab, plain Tab and everything typed stay as they are.
        assert_eq!(meaning(VK_TAB, true, true, true, false, false), Means::Nothing);
        assert_eq!(m(VK_TAB, true, false, false), Means::Nothing);
        for k in [VK_A, VK_ESCAPE, VK_LEFT, VK_LMENU, VK_RETURN] {
            assert_eq!(m(k, true, true, false), Means::Nothing);
            assert_eq!(m(k, false, true, false), Means::Nothing);
        }
        assert_eq!(m(VK_A, true, true, true), Means::Nothing);
        // Apps must hear that Alt was let go.
        assert_eq!(m(VK_LMENU, false, true, true), Means::Tell(DONE, 0, true));
        assert_eq!(m(VK_ESCAPE, true, true, true), Means::Tell(CANCEL, 0, false));
    }

    #[test]
    fn steps() {
        assert_eq!((step(0, 1, 3, 3), step(2, 1, 3, 3), step(0, -1, 3, 3)), (1, 0, 2));
        // Seven windows in rows of four.
        assert_eq!((step(1, 1000, 7, 4), step(3, 1000, 7, 4), step(5, 1000, 7, 4)), (5, 6, 5));
        assert_eq!((step(5, -1000, 7, 4), step(2, -1000, 7, 4)), (1, 2));
        assert_eq!(step(0, 1, 1, 1), 0);
    }

    fn window(id: isize, title: &str) -> Window {
        Window { id, key: title.into(), open: title.into(), face: String::new(), title: title.into() }
    }

    #[test]
    fn everything_fits() {
        let mut s = new_switch(HWND::default(), HWND::default(), mpsc::channel().0);
        for screen in [(1651., 864.), (1100., 576.), (700., 1000.)] {
            for n in 1..=40 {
                s.windows = (0..n).map(|i| window(i, "w")).collect();
                s.place(screen);
                assert!(s.size.0 <= screen.0 + 0.1 && s.size.1 <= screen.1 + 0.1, "{n} on {screen:?}: {:?}", s.size);
                let c = s.cards();
                assert_eq!(c.len(), n as usize);
                for (i, a) in c.iter().enumerate() {
                    assert!(a.x >= ROOM + EDGE - 0.1 && a.x + a.w <= ROOM + s.size.0 - EDGE + 0.1 && a.y >= ROOM + EDGE - 0.1 && a.y + a.h <= ROOM + s.size.1 - EDGE + 0.1);
                    assert!(c[i + 1..].iter().all(|b| a.x + a.w <= b.x + 0.1 || a.y + a.h <= b.y + 0.1));
                }
            }
        }
    }

    #[test]
    fn shapes() {
        let shape = |n| { let g = grid(n, (1651., 864.)); (g.0, g.1) };
        assert_eq!([2, 3, 4, 5, 6, 8, 9, 12].map(shape), [(2, 1), (3, 1), (4, 1), (3, 2), (3, 2), (4, 2), (3, 3), (4, 3)]);
    }

    #[test]
    fn choosing_with_the_mouse() {
        let mut s = new_switch(HWND::default(), HWND::default(), mpsc::channel().0);
        s.windows = (0..3).map(|i| window(i, "w")).collect();
        s.place((1600., 860.));
        (s.since, s.at) = (Some(Instant::now()), 1);
        let c = s.cards()[2];
        let p = ((c.x + 40.) as i32, (c.y + 80.) as i32);
        // Resting where the switcher opens chooses nothing.
        s.input(In::Move(p.0, p.1));
        s.input(In::Move(p.0, p.1));
        assert_eq!(s.at, 1);
        s.input(In::Move(p.0 + 1, p.1));
        assert_eq!(s.at, 2);
        s.input(In::Cancel);
        assert!(s.since.is_none());
    }

    /// Draws the switcher with made-up windows, to be looked at.
    #[test]
    fn looks() {
        let Some(dir) = std::env::var_os("NOTCH_PICTURES").map(std::path::PathBuf::from) else { return };
        system::use_com();
        let win = unsafe { CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP, w!("STATIC"), w!(""), WS_POPUP, 0, 0, 10, 10, None, None, None, None).unwrap() };
        for n in [2, 6, 9] {
            let mut s = new_switch(HWND::default(), HWND::default(), mpsc::channel().0);
            s.motion.still = true;
            s.accent = [1., 0.62, 0.48];
            s.windows = ["Trip plan", "Recipes for the weekend, with a long title", "Music", "Photos", "Mail", "Calculator", "Notes", "Paint", "Terminal"][..n].iter().enumerate().map(|(i, t)| window(i as isize, t)).collect();
            s.place((1651., 864.));
            s.at = 1;
            let (w, h) = ((s.size.0 + 2. * ROOM).ceil() as u32, (s.size.1 + 2. * ROOM).ceil() as u32);
            let mut r = Renderer::new(win, w, h, 1.).unwrap();
            let px: Vec<u8> = [240, 110, 90, 255].repeat((taskbar::ICON * taskbar::ICON) as usize);
            // Pictures for the README get real icons.
            let apps = if crate::store::Store::trial().is_some() { crate::tools::apps() } else { vec![] };
            for (w, app) in s.windows.iter().zip(["WordPad", "Google Chrome", "Spotify", "Photos", "Mail", "Calculator", "Notepad", "Paint", "Settings"]) {
                let real = apps.iter().find(|a| a.name == app).and_then(|a| taskbar::icon(&a.target));
                r.add_image(&w.open, real.as_ref().unwrap_or(&px), taskbar::ICON);
            }
            r.begin();
            s.paint(&r).unwrap();
            std::fs::write(dir.join(format!("switch-{n}-{w}.raw")), r.pixels(w, h).unwrap()).unwrap();
            r.release();
        }
    }

    /// The real thing with two windows of its own, on the real screen. Run with NOTCH_ALTTAB=1.
    /// It presses Alt+Tab, so it first waits until nobody uses the PC.
    #[test]
    fn really_switches() {
        if std::env::var_os("NOTCH_ALTTAB").is_none() {
            return;
        }
        let start = Instant::now();
        while system::idle_seconds() < 15 {
            assert!(start.elapsed() < Duration::from_secs(540), "the PC is in use");
            std::thread::sleep(Duration::from_millis(300));
        }
        assert!(!system::fullscreen(), "something is fullscreen");
        system::use_com();
        let press = |k: VIRTUAL_KEY, up: bool| unsafe {
            let f = if up { KEYEVENTF_KEYUP } else { Default::default() };
            SendInput(&[INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: k, dwFlags: f, ..Default::default() } } }], size_of::<INPUT>() as i32);
        };
        let turn = |ms: u64| unsafe {
            let (end, mut m) = (Instant::now() + Duration::from_millis(ms), MSG::default());
            while Instant::now() < end {
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&m);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
            unsafe { DefWindowProcW(h, m, wp, lp) }
        }
        unsafe {
            let before = GetForegroundWindow();
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), lpszClassName: w!("NotchTry"), hbrBackground: CreateSolidBrush(COLORREF(0x806040)), ..Default::default() });
            let make = |t, x| CreateWindowExW(WS_EX_APPWINDOW, w!("NotchTry"), t, WS_OVERLAPPEDWINDOW | WS_VISIBLE, x, 300, 420, 300, None, None, None, None).unwrap();
            start_for_test();
            let (a, b) = (make(w!("Try A"), 300), make(w!("Try B"), 800));
            turn(500);
            // A program in the background can't put its window in front, but Alt+Tab can.
            for (k, up) in [(VK_MENU, false), (VK_TAB, false), (VK_TAB, true), (VK_MENU, true)] {
                press(k, up);
            }
            turn(400);
            let was = GetForegroundWindow();
            // A quick tap: the window used before comes to the front, unseen.
            press(VK_MENU, false);
            press(VK_TAB, false);
            press(VK_TAB, true);
            press(VK_MENU, true);
            turn(400);
            let quick = GetForegroundWindow();
            // Held down it shows itself, and Escape leaves everything as it was.
            press(VK_MENU, false);
            press(VK_TAB, false);
            press(VK_TAB, true);
            turn(500);
            let seen = IsWindowVisible(HWND(VIEW.load(Relaxed) as _)).as_bool();
            press(VK_ESCAPE, false);
            press(VK_ESCAPE, true);
            press(VK_MENU, true);
            turn(300);
            let (after, gone) = (GetForegroundWindow(), !IsWindowVisible(HWND(VIEW.load(Relaxed) as _)).as_bool());
            stop();
            let _ = DestroyWindow(a);
            let _ = DestroyWindow(b);
            let _ = SetForegroundWindow(before);
            let name = |h| if h == a { "A" } else if h == b { "B" } else if h == before { "the one before" } else { "another" };
            println!("first {}, quick tap to {}, shown {seen}, after Escape {}, hidden {gone}", name(was), name(quick), name(after));
            // The windows were made in the background, so the one used before B is the user's own.
            assert!(was == b && quick == before && seen && after == before && gone);
        }
    }
    fn start_for_test() {
        start();
        let start = Instant::now();
        while (VIEW.load(Relaxed) == 0 || LISTENER.load(Relaxed) == 0) && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
