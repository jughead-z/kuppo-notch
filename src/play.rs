//! The card for fullscreen games: music, how loud the game and Discord are, the microphone and a clip.
//! It opens with one button the player picked. Only that button is looked at, only while a game is in
//! front, and it reaches the game as well. Nothing is put into the game itself.
use crate::{
    Event, Tx, bar,
    media::Track,
    mixer::{self, Mixer, Voice},
    record,
    render::{Align::*, Font, Rect, Renderer, Rgb, WHITE},
    system, taskbar,
};
use std::{
    sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicU16, Ordering::Relaxed},
        mpsc,
    },
    thread::{self, Thread},
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::w,
};

// ---- The button ----

const WHEEL: u16 = VK_MBUTTON.0;
const BUTTON: &str = "GameButton";
/// The wheel has to be held so long, because games use its click too.
pub const HOLD: Duration = Duration::from_millis(500);
/// Before that, nothing shows: most clicks of the wheel are for the game.
const QUIET: Duration = Duration::from_millis(130);

/// What it is called, for the buttons that can be picked. Letters and digits can't: they are for chatting.
fn name(key: u16) -> Option<String> {
    Some(match VIRTUAL_KEY(key) {
        VK_MBUTTON => "the mouse wheel".into(),
        VK_XBUTTON1 => "the back side button".into(),
        VK_XBUTTON2 => "the front side button".into(),
        VK_PAUSE => "Pause".into(),
        VK_PRIOR => "Page Up".into(),
        VK_NEXT => "Page Down".into(),
        VK_END => "End".into(),
        VK_HOME => "Home".into(),
        VK_INSERT => "Insert".into(),
        VK_DELETE => "Delete".into(),
        VK_SCROLL => "Scroll Lock".into(),
        VK_MULTIPLY => "Num *".into(),
        VK_ADD => "Num +".into(),
        VK_SUBTRACT => "Num -".into(),
        VK_DIVIDE => "Num /".into(),
        VIRTUAL_KEY(k @ 0x60..=0x69) => format!("Num {}", k - 0x60),
        VIRTUAL_KEY(k @ 0x70..=0x87) => format!("F{}", k - 0x6F),
        _ => return None,
    })
}
/// How to open the card, as in "Hold the mouse wheel".
pub fn how(key: u16) -> String {
    format!("{} {}", if holds(key) { "Hold" } else { "Press" }, name(key).unwrap_or_default())
}
pub fn holds(key: u16) -> bool {
    key == WHEEL
}
fn read(saved: Option<&str>) -> u16 {
    saved.and_then(|s| s.parse().ok()).filter(|&k| name(k).is_some()).unwrap_or(WHEEL)
}
pub fn button() -> u16 {
    read(system::text_setting(BUTTON).as_deref())
}
pub fn set_button(key: u16) {
    system::set_text_setting(BUTTON, &key.to_string());
}

/// Whether it is down, and whether it went down since the last look.
fn state(key: u16) -> (bool, bool) {
    let s = unsafe { GetAsyncKeyState(key as i32) } as u16;
    (s & 0x8000 != 0, s & 1 != 0)
}

/// The button looked at now; 0 for none.
static WATCHED: AtomicU16 = AtomicU16::new(0);
static WATCHER: OnceLock<Thread> = OnceLock::new();
/// Tells when this button goes down and up. Without one, the thread sleeps.
pub fn watch(tx: &Tx, key: Option<u16>) {
    let key = key.unwrap_or(0);
    if WATCHED.swap(key, Relaxed) == key || key == 0 {
        return;
    }
    let tx = tx.clone();
    WATCHER.get_or_init(|| thread::spawn(move || look(&tx)).thread().clone()).unpark();
}
fn look(tx: &Tx) {
    // The button, and whether it was down; nothing before the first look at it.
    let mut last = None;
    loop {
        let key = WATCHED.load(Relaxed);
        if key == 0 {
            last = None;
            thread::park();
            continue;
        }
        let (down, tapped) = state(key);
        match last {
            Some((k, was)) if k == key => {
                if down != was {
                    tx.send(Event::GameButton(down));
                } else if !down && tapped {
                    tx.send(Event::GameButton(true));
                    tx.send(Event::GameButton(false));
                }
            }
            _ => {}
        }
        last = Some((key, down));
        thread::sleep(Duration::from_millis(25));
    }
}

/// How long the player has to press the button they want.
pub const ASKS: Duration = Duration::from_secs(10);
/// Waits for the first button that can be picked, and looks at no others. `Esc` leaves it as it was.
pub fn ask(tx: Tx) {
    static BUSY: AtomicBool = AtomicBool::new(false);
    if BUSY.swap(true, Relaxed) {
        return;
    }
    thread::spawn(move || {
        let keys: Vec<u16> = (1..=0xFE).filter(|&k| name(k).is_some()).collect();
        let start = Instant::now();
        keys.iter().for_each(|&k| _ = state(k));
        let mut picked = None;
        while start.elapsed() < ASKS && picked.is_none() && !state(VK_ESCAPE.0).0 {
            thread::sleep(Duration::from_millis(20));
            picked = keys.iter().copied().find(|&k| state(k).0);
        }
        BUSY.store(false, Relaxed);
        tx.send(Event::PickedButton(picked));
    });
}

// ---- The ring around the pointer ----

/// Fills up while the wheel is held. A small window of its own, drawn without the graphics card.
#[derive(Default)]
pub struct Ring {
    window: Option<HWND>,
    shown: bool,
}
const RING: f32 = 64.;
impl Ring {
    /// Around this place, for so long held.
    pub fn show(&mut self, at: POINT, held: Duration, scale: f32, c: Rgb) {
        if held < QUIET {
            return;
        }
        let part = (held - QUIET).as_secs_f32() / (HOLD - QUIET).as_secs_f32();
        let side = (RING * scale).round() as i32;
        unsafe {
            if self.window.is_none() {
                let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT;
                self.window = CreateWindowExW(ex, w!("STATIC"), w!("Notch ring"), WS_POPUP, 0, 0, 1, 1, None, None, None, None).ok();
            }
            let Some(h) = self.window else { return };
            put(h, at, side, &pixels(side, part, c));
            if !self.shown {
                self.shown = true;
                let _ = SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            }
        }
    }
    pub fn hide(&mut self) {
        if std::mem::take(&mut self.shown) && let Some(h) = self.window {
            unsafe {
                let _ = ShowWindow(h, SW_HIDE);
            }
        }
    }
}
/// A square of premultiplied colours with a ring that is filled so far, from the top.
fn pixels(side: i32, part: f32, c: Rgb) -> Vec<u32> {
    let k = side as f32 / RING;
    let edge = |d: f32| (d * k + 0.5).clamp(0., 1.);
    let one = |i: i32| {
        let (x, y) = (((i % side) as f32 + 0.5) / k - RING / 2., ((i / side) as f32 + 0.5) / k - RING / 2.);
        let d = x.hypot(y);
        let line = edge(2.5 - (d - 24.).abs());
        let round = x.atan2(-y).rem_euclid(std::f32::consts::TAU) / std::f32::consts::TAU;
        let (ink, a) = if round <= part { (c.map(|v| 0.3 + 0.7 * v), line) } else { (WHITE, line * 0.25) };
        // Dark below, so that it can be seen over anything.
        let dark = edge(27.5 - d) * 0.45 * (1. - a);
        let [r, g, b] = ink.map(|v| (v * a * 255.) as u32);
        (((a + dark) * 255.) as u32) << 24 | r << 16 | g << 8 | b
    };
    (0..side * side).map(one).collect()
}
fn put(h: HWND, at: POINT, side: i32, px: &[u32]) {
    unsafe {
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: side, biHeight: -side, biPlanes: 1, biBitCount: 32, ..Default::default() },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        if let Ok(b) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            std::ptr::copy_nonoverlapping(px.as_ptr(), bits.cast(), px.len());
            let old = SelectObject(dc, b.into());
            let to = POINT { x: at.x - side / 2, y: at.y - side / 2 };
            let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8, ..Default::default() };
            let _ = UpdateLayeredWindow(h, Some(screen), Some(&to), Some(&SIZE { cx: side, cy: side }), Some(dc), Some(&POINT::default()), COLORREF(0), Some(&blend), ULW_ALPHA);
            SelectObject(dc, old);
            let _ = DeleteObject(b.into());
        }
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
    }
}

// ---- The card ----

/// Size and corners of the notch while the card shows.
pub const SIZE_OF: (f32, f32, f32) = (400., 216., 28.);
/// The two sliders, in the order of `Rows`.
#[cfg(test)]
pub const GAME: usize = 0;
#[cfg(test)]
pub const DISCORD: usize = 1;

/// How loud the game or Discord is.
#[derive(Clone, PartialEq, Debug)]
pub struct Loud {
    key: String,
    pub volume: f32,
    pub mute: bool,
}
pub type Rows = [Option<Loud>; 2];

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Part {
    /// Back, play or pause, next.
    Song(usize),
    Mute(usize),
    Slide(usize),
    Mic,
    Clip,
}
#[derive(Clone, Copy, PartialEq)]
pub enum Clip {
    Saving,
    Saved,
    Failed,
}

/// What the card shows that only it needs.
#[derive(Default)]
pub struct Card {
    /// Tells its answers from those for an earlier card.
    id: u32,
    pub rows: Rows,
    /// The apps were looked up, so a missing one really makes no sound.
    known: bool,
    /// The slider being pulled.
    pub grab: Option<usize>,
    /// When a slider was last moved: answers from before would throw it back.
    changed: Option<Instant>,
    clip: Option<(Clip, Instant)>,
    /// No microphone could be muted.
    deaf: Option<Instant>,
    orders: Option<mpsc::Sender<Loud>>,
}
/// How long the buttons say what came of a click, and how long a clip may take.
const SAYS: Duration = Duration::from_millis(2500);
const TAKES: Duration = Duration::from_secs(20);

fn song(i: usize) -> Rect {
    Rect::new(252. + 46. * i as f32, 20., 38., 38.)
}
fn icon(row: usize) -> Rect {
    Rect::new(14., 72. + 36. * row as f32, 28., 36.)
}
fn track(row: usize) -> Rect {
    Rect::new(118., 72. + 36. * row as f32, 226., 36.)
}
fn press(i: usize) -> Rect {
    Rect::new(18. + 187. * i as f32, 156., 177., 40.)
}

impl Card {
    /// A new one for the game in front.
    pub fn open(tx: &Tx) -> Self {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
        let id = NEXT.fetch_add(1, Relaxed);
        let (orders, todo) = mpsc::channel();
        let (tx, front) = (tx.clone(), taskbar::front());
        thread::spawn(move || follow(&tx, id, front, &todo));
        Self { id, orders: Some(orders), ..Default::default() }
    }
    pub fn hear(&mut self, id: u32, rows: Rows) {
        if id != self.id || self.grab.is_some() || self.changed.is_some_and(|t| t.elapsed() < Duration::from_millis(900)) {
            return;
        }
        (self.rows, self.known) = (rows, true);
    }
    pub fn clip(&mut self, c: Clip) {
        self.clip = Some((c, Instant::now()));
    }
    pub fn deaf(&mut self) {
        self.deaf = Some(Instant::now());
    }
    /// True when something it said is over.
    pub fn step(&mut self) -> bool {
        let over = self.clip.is_some_and(|(c, t)| t.elapsed() > if c == Clip::Saving { TAKES } else { SAYS });
        let heard = self.deaf.is_some_and(|t| t.elapsed() > SAYS);
        if over {
            self.clip = None;
        }
        if heard {
            self.deaf = None;
        }
        over || heard
    }
    /// It says something that has to go again soon.
    pub fn says(&self) -> bool {
        self.clip.is_some() || self.deaf.is_some()
    }

    /// What is at this place, if it does something.
    pub fn at(&self, p: (f32, f32)) -> Option<Part> {
        let rows = (0..2).filter(|&i| self.rows[i].is_some());
        (0..3)
            .map(|i| (song(i), Part::Song(i)))
            .chain(rows.flat_map(|i| [(icon(i), Part::Mute(i)), (Rect { x: track(i).x - 8., w: track(i).w + 16., ..track(i) }, Part::Slide(i))]))
            .chain([(press(0), Part::Mic), (press(1), Part::Clip)])
            .find(|(r, _)| r.contains(p))
            .map(|(_, part)| part)
    }
    /// Moves the slider under the pointer.
    pub fn slide(&mut self, row: usize, x: f32) {
        self.set(row, ((x - track(row).x) / track(row).w).clamp(0., 1.));
    }
    pub fn nudge(&mut self, row: usize, by: f32) {
        if let Some(v) = self.rows[row].as_ref().map(|l| l.volume) {
            self.set(row, (v + by).clamp(0., 1.));
        }
    }
    fn set(&mut self, row: usize, volume: f32) {
        self.change(row, |l| (l.volume, l.mute) = (volume, false));
    }
    pub fn mute(&mut self, row: usize) {
        self.change(row, |l| l.mute = !l.mute);
    }
    fn change(&mut self, row: usize, how: impl Fn(&mut Loud)) {
        let Some(l) = &mut self.rows[row] else { return };
        how(l);
        self.changed = Some(Instant::now());
        if let Some(o) = &self.orders {
            let _ = o.send(l.clone());
        }
    }

    pub fn draw(&self, r: &Renderer, x: f32, s: &Shows, a: f32) {
        if a < 0.01 {
            return;
        }
        let at = |q: Rect| Rect { x: q.x + x, ..q };
        let over = s.hover.and_then(|p| self.at(p));
        let bright = s.accent.map(|v| 0.2 + 0.8 * v);
        let left = if s.kuppo || s.track.is_some() { 76. } else { 20. };
        let room = song(0).x - 12. - left;
        let (title, artist) = s.track.map_or(("Nothing is playing", ""), |t| (&t.title, &t.artist));
        let tall = if artist.is_empty() { (29., 20.) } else { (19., 20.) };
        r.text(title, Font::Title, Left, at(Rect::new(left, tall.0, room, tall.1)), WHITE, a * if s.track.is_some() { 1. } else { 0.6 });
        r.text(artist, Font::Body, Left, at(Rect::new(left, 39., room, 18.)), WHITE, a * 0.6);
        for i in 0..3 {
            let b = at(song(i));
            let on = over == Some(Part::Song(i)) && s.track.is_some();
            let face = match i {
                0 => "\u{E892}",
                1 if s.track.is_some_and(|t| t.playing) => "\u{E769}",
                1 => "\u{E768}",
                _ => "\u{E893}",
            };
            r.squish(b, if s.pressed.0 == i { 1. - 0.16 * s.pressed.1 } else { 1. });
            r.round(b, b.h / 2., if on { bright } else { WHITE }, a * if on { 1. } else { 0.11 });
            r.text(face, Font::Icon, Center, b, if on { bar::ink(bright) } else { WHITE }, a * if s.track.is_some() { 1. } else { 0.35 });
            r.unsquish();
        }
        for (i, (name, face)) in [("Game", "\u{E7FC}"), ("Discord", "\u{E8BD}")].into_iter().enumerate() {
            let (line, pic) = (at(track(i)), at(icon(i)));
            let label = Rect::new(x + 46., line.y, 66., line.h);
            let Some(l) = &self.rows[i] else {
                r.text(face, Font::Icon, Center, pic, WHITE, a * 0.35);
                r.text(name, Font::Time, Left, label, WHITE, a * 0.45);
                r.text(if self.known { "No sound from it yet" } else { "\u{2026}" }, Font::Small, Left, line, WHITE, a * 0.45);
                continue;
            };
            if over == Some(Part::Mute(i)) {
                r.round(Rect::new(pic.x, pic.y + 4., 28., 28.), 14., WHITE, a * 0.14);
            }
            r.text(if l.mute { "\u{E74F}" } else { face }, Font::Icon, Center, pic, WHITE, a * 0.8);
            r.text(name, Font::Time, Left, label, WHITE, a);
            let v = if l.mute { 0. } else { l.volume };
            let bar = Rect::new(line.x, line.y + line.h / 2. - 3., line.w, 6.);
            r.round(bar, 3., WHITE, a * 0.15);
            r.round(Rect { w: bar.w * v, ..bar }, 3., bright, a);
            let k = if over == Some(Part::Slide(i)) || self.grab == Some(i) { 8.5 } else { 7. };
            r.round(Rect::new(bar.x + bar.w * v - k, bar.y + 3. - k, 2. * k, 2. * k), k, WHITE, a);
            r.text(&if l.mute { "Off".into() } else { format!("{:.0}", l.volume * 100.) }, Font::Small, Right, Rect::new(line.x + line.w + 8., line.y, 30., line.h), WHITE, a * 0.65);
        }
        let mic = if self.deaf.is_some() { "No microphone" } else if s.muted { "Unmute mic" } else { "Mute mic" };
        let clip = match self.clip {
            Some((Clip::Saving, _)) => "Saving\u{2026}",
            Some((Clip::Saved, _)) => "Clip saved",
            Some((Clip::Failed, _)) => "Couldn't save it",
            None if s.clips => "Save clip",
            None => "Clips are off",
        };
        for (i, (face, words, part, live)) in [(if s.muted { "\u{EC54}" } else { "\u{E720}" }, mic, Part::Mic, true), (if matches!(self.clip, Some((Clip::Saved, _))) { "\u{E73E}" } else { "\u{E74E}" }, clip, Part::Clip, s.clips)].into_iter().enumerate() {
            let b = at(press(i));
            let hot = over == Some(part) && live;
            let red = i == 0 && s.muted;
            let (c, k) = if red { (crate::RED, 0.3) } else { (WHITE, 0.11) };
            r.round(b, b.h / 2., c, a * (k + if hot { 0.1 } else { 0. }));
            let wide = r.width(words, Font::Time) + 27.;
            let from = b.x + (b.w - wide) / 2.;
            let ink = a * if live { 1. } else { 0.45 };
            r.text(face, Font::Icon, Left, Rect::new(from, b.y, 20., b.h), WHITE, ink);
            r.text(words, Font::Time, Left, Rect::new(from + 25., b.y, wide, b.h), WHITE, ink);
        }
    }
}
/// What the card shows of the notch's own state.
pub struct Shows<'a> {
    pub track: Option<&'a Track>,
    pub muted: bool,
    pub clips: bool,
    pub kuppo: bool,
    pub hover: Option<(f32, f32)>,
    pub accent: Rgb,
    pub pressed: (usize, f32),
}

/// Those two out of all apps with sound. The game is known by its own window.
fn rows(all: &[Voice], game: Option<&str>) -> Rows {
    let loud = |v: &Voice| Loud { key: v.key.clone(), volume: v.volume, mute: v.mute };
    let discord = |v: &&Voice| v.key.rsplit('\\').next().is_some_and(record::is_discord);
    [all.iter().find(|v| Some(&v.key[..]) == game).map(loud), all.iter().find(discord).map(loud)]
}
/// Looks at the volumes while the card is open, and sets them.
fn follow(tx: &Tx, id: u32, front: isize, todo: &mpsc::Receiver<Loud>) {
    system::use_com();
    let mut pid = 0;
    let h = HWND(front as _);
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    let game = taskbar::owner(h, pid).map(|o| o.0);
    let mut mixer = Mixer::default();
    loop {
        tx.send(Event::GameSound(id, rows(&mixer.list(), game.as_deref())));
        let mut next = match todo.recv_timeout(Duration::from_secs(1)) {
            Ok(l) => Some(l),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(_) => return,
        };
        while let Some(l) = next.take() {
            next = todo.try_recv().ok();
            // While a slider moves, only the newest place counts.
            if next.as_ref().is_none_or(|n| n.key != l.key) {
                mixer::set(&l.key, l.volume, l.mute);
            }
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn voice(key: &str, volume: f32) -> Voice {
        Voice { key: key.into(), name: key.into(), open: String::new(), face: String::new(), volume, mute: false, peak: 0., playing: true }
    }
    /// A card whose changes go to this receiver instead of to Windows.
    pub fn card(both: bool) -> (Card, mpsc::Receiver<Loud>) {
        let all = [voice("c:\\games\\moba.exe", 0.45), voice("c:\\apps\\discord\\discord.exe", 0.8)];
        let (orders, told) = mpsc::channel();
        let mut c = Card { id: 7, orders: Some(orders), ..Default::default() };
        c.hear(7, rows(&all[..if both { 2 } else { 0 }], Some("c:\\games\\moba.exe")));
        (c, told)
    }

    #[test]
    fn buttons_have_names_and_letters_are_left_alone() {
        assert_eq!(how(WHEEL), "Hold the mouse wheel");
        assert_eq!((how(0x78), how(VK_XBUTTON1.0)), ("Press F9".into(), "Press the back side button".into()));
        assert!([VK_LBUTTON, VK_RBUTTON, VK_A, VK_5, VK_RETURN, VK_SPACE, VK_TAB, VK_SHIFT, VK_ESCAPE].iter().all(|k| name(k.0).is_none()));
        // Whatever else is in the setting, there is a button.
        assert_eq!([read(None), read(Some("nonsense")), read(Some("65")), read(Some("120"))], [WHEEL, WHEEL, WHEEL, 0x78]);
    }

    #[test]
    fn finds_the_game_and_discord() {
        let all = [voice("c:\\apps\\music.exe", 1.), voice("c:\\x\\discordcanary\\discordcanary.exe", 0.7), voice("c:\\games\\moba.exe", 0.4)];
        let [game, discord] = rows(&all, Some("c:\\games\\moba.exe"));
        assert!(game.unwrap().volume == 0.4 && discord.unwrap().volume == 0.7);
        assert_eq!(rows(&all[..1], None), [None, None]);
    }

    #[test]
    fn sliders_tell_only_their_app() {
        let (mut c, told) = card(true);
        let t = track(DISCORD);
        assert_eq!(c.at((t.x + t.w / 2., t.y + 18.)), Some(Part::Slide(DISCORD)));
        c.slide(DISCORD, t.x + t.w / 4.);
        let l = told.try_recv().unwrap();
        assert!(l.key.ends_with("discord.exe") && l.volume == 0.25 && !l.mute);
        c.mute(GAME);
        let l = told.try_recv().unwrap();
        assert!(l.key.ends_with("moba.exe") && l.volume == 0.45 && l.mute);
        // An answer from before the change would throw it back, and one for an earlier card is not about this one.
        c.hear(7, [None, None]);
        c.changed = None;
        c.hear(6, [None, None]);
        assert!(c.rows[DISCORD].as_ref().unwrap().volume == 0.25);
        // Without sound there is nothing to pull at.
        c.hear(7, [None, None]);
        assert_eq!(c.at((t.x + t.w / 2., t.y + 18.)), None);
    }

    #[test]
    fn the_ring_fills_from_the_top() {
        let px = pixels(64, 0.5, [0., 0., 0.]);
        let a = |x: usize, y: usize| px[y * 64 + x] >> 24;
        // The right half is full, the left one faint, and the corners are empty.
        assert!(a(56, 32) > 240 && a(7, 32) < 200 && a(7, 32) > 100 && a(0, 0) == 0);
        // Premultiplied: no colour is brighter than it is opaque.
        assert!(px.iter().all(|p| [16, 8, 0].iter().all(|s| p >> s & 0xFF <= p >> 24)));
    }
}
