#![windows_subsystem = "windows"]
mod agents;
mod ask;
mod bar;
mod battery;
mod buttons;
mod calendar;
mod copies;
mod cursor;
mod cut;
mod detect;
mod downloads;
mod events;
mod find;
mod glass;
mod icons;
mod ics;
mod hats;
mod inuse;
mod kuppo;
mod lyrics;
mod media;
mod messages;
mod menu;
mod mixer;
mod motion;
mod offers;
mod online;
mod orders;
mod panel;
mod play;
mod quick;
mod quiet;
mod reader;
mod record;
mod render;
mod setup;
mod shelf;
mod sound;
mod spot;
mod store;
mod switch;
mod system;
mod taskbar;
mod thumbs;
mod tools;
mod update;
mod tray;
mod trim;
mod voice;

use battery::{Battery, Slot};
use media::{Command, Cover, Track};
use panel::{Key, Panel};
use record::Recorder;
use render::{Align::*, Font, Rect, Renderer, Rgb, WHITE};
use std::{
    cell::RefCell,
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicIsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        Media::Audio::eRender,
        System::{LibraryLoader::GetModuleHandleW, Threading::CreateMutexW},
        UI::{
            Accessibility::{HWINEVENTHOOK, SetWinEventHook},
            Controls::WM_MOUSELEAVE,
            HiDpi::*,
            Input::{KeyboardAndMouse::*, *},
            WindowsAndMessaging::*,
        },
    },
    core::{Result, w},
};

pub enum Event {
    Track(Option<Track>),
    Cover(Option<Cover>),
    Headset(Option<Slot>),
    Mouse(Option<Slot>),
    /// "Notch clip it" was said.
    ClipIt,
    /// A clip was written or failed.
    Clip(Option<record::Saved>),
    /// News for the card that cuts a clip, with its number.
    Trim(u32, trim::Told),
    /// The apps that use the microphone or the camera, and whether all microphones are muted.
    InUse(Vec<inuse::Use>, bool),
    /// The microphones were muted or not; nothing when that didn't work.
    MicMuted(Option<bool>),
    /// What a connected service answered.
    Online(online::Service, std::result::Result<online::Card, String>),
    Apps(Vec<tools::Found>),
    /// The main colour of the wallpaper.
    Wallpaper(Rgb),
    /// Windows' volume was changed, and whether it is muted.
    Volume(f32, bool),
    /// What the user marked on the screen says.
    Read(reader::Told),
    /// Something was copied while the clipboard list is on.
    Copied(copies::What),
    /// A message or another notification arrived.
    Message(messages::Message),
    /// Files on their way into the Downloads folder.
    Download(downloads::News),
    /// Something about newer versions.
    Update(update::News),
    /// The words of a song; nothing when nobody could be asked.
    Lyrics(lyrics::Key, Option<lyrics::Song>),
    /// The AI agents on this PC, when something about them changed.
    Agents(Vec<agents::Agent>),
    /// This question of an agent is over.
    Answered(u64),
    /// The button for the card in games went down or up.
    GameButton(bool),
    /// The button the user pressed to be that one; nothing when none was.
    PickedButton(Option<u16>),
    /// How loud the game and Discord are, for the card with this number.
    GameSound(u32, play::Rows),
}

/// Sends events from worker threads and wakes the UI loop.
#[derive(Clone)]
pub struct Tx(mpsc::Sender<Event>);
static WAKE: AtomicIsize = AtomicIsize::new(0);
impl Tx {
    pub fn send(&self, e: Event) {
        let _ = self.0.send(e);
        let hwnd = HWND(WAKE.load(Ordering::Relaxed) as _);
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_APP, WPARAM(0), LPARAM(0));
        }
    }
}

/// The bar asks the notch for something, as if by its shortcut.
pub fn press_key(id: usize) {
    let hwnd = HWND(WAKE.load(Ordering::Relaxed) as _);
    unsafe {
        let _ = PostMessageW(Some(hwnd), WM_HOTKEY, WPARAM(id), LPARAM(0));
    }
}

/// Window procedures only queue input; the main loop handles it, so nothing is ever re-entered.
enum Input {
    Click(i32, i32),
    Release,
    Menu,
    Move(i32, i32),
    Leave,
    Hotkey,
    ClipKey,
    CopiesKey,
    MicKey,
    /// Copies text from the screen; how long to wait before.
    Read(Duration),
    /// Something was typed into the search for the notch to do.
    Orders,
    /// From quick settings: pick a colour, start or stop a focus round.
    PickColour,
    /// The page that connects a calendar, asked for by the bar.
    Calendar,
    Focus,
    Wheel(f32),
    /// Something is dragged over the notch, or no longer; and then what was dropped.
    Landing(bool),
    Dropped(Vec<shelf::Thing>),
    PressAnywhere,
    Foreground,
    Key(Key),
    Paste,
    Display,
    Quit,
}
thread_local!(static INPUT: RefCell<Vec<(isize, Input)>> = const { RefCell::new(Vec::new()) });
fn push(i: Input) {
    push_from(0, i);
}
/// With the window it came to, which tells on which screen something happened.
fn push_from(window: isize, i: Input) {
    INPUT.with(|q| q.borrow_mut().push((window, i)));
}

/// Surface size in DIPs: the open notch plus room for its glow and spring overshoot.
const SURFACE: (f32, f32) = (470., 640.);
/// Where the widgets start below the player, or below the clock, and the height of the bottom row.
const PLAYER_TOP: f32 = 164.;
const CLOCK_TOP: f32 = 86.;
const STATUS: f32 = 42.;
/// The row that says who uses the microphone, and its button from the left edge and wide.
const USES: f32 = 38.;
const MUTE: (f32, f32) = (280., 78.);
/// What the light takes in the closed notch.
const LIGHT: f32 = 13.;
const LOW: [u8; 2] = [20, 10];
const RED: Rgb = [1.0, 0.35, 0.32];
const GREEN: Rgb = [0.35, 0.87, 0.47];
const ORANGE: Rgb = [1.0, 0.62, 0.2];
const NEUTRAL: Rgb = [0.55, 0.62, 0.78];
/// The song's progress: left end, middle and length.
const PROGRESS: (f32, f32) = (70., 240.);
/// Where the parts of the open player are. It is bigger when no widgets need the room.
struct Player {
    /// Its height: what comes next starts here.
    top: f32,
    /// The cover's side and its distance from the top.
    cover: (f32, f32),
    /// Middle of the title and of the artist, and how much bigger they are than usual.
    title: (f32, f32),
    artist: (f32, f32),
    progress: f32,
    controls: f32,
    /// How much bigger the buttons are.
    buttons: f32,
}
impl Player {
    /// From 0, the usual one, to 1, the big one.
    fn sized(big: f32) -> Self {
        let at = |small, large| lerp(small, large, big);
        Self {
            top: at(PLAYER_TOP, 254.),
            cover: (at(56., 124.), at(18., 20.)),
            title: (at(33., 67.), at(1., 1.3)),
            artist: (at(56., 96.), at(1., 1.15)),
            progress: at(97., 169.),
            controls: at(131., 214.),
            buttons: at(1., 1.35),
        }
    }
    /// The middle of a button; further apart when they are bigger.
    fn button(&self, i: usize) -> (f32, f32) {
        (190. + (BUTTONS[i].0 - 190.) * self.buttons, self.controls)
    }
}
const BUTTONS: [(f32, Command); 3] =
    [(134., Command::Previous), (190., Command::Toggle), (246., Command::Next)];

struct Spring {
    x: f32,
    v: f32,
}
impl Spring {
    fn step(&mut self, target: f32, stiffness: f32, damping: f32, dt: f32) -> bool {
        let h = dt / 4.;
        for _ in 0..4 {
            self.v += ((target - self.x) * stiffness - self.v * damping) * h;
            self.x += self.v * h;
        }
        if (self.x - target).abs() < 0.05 && self.v.abs() < 0.5 {
            (self.x, self.v) = (target, 0.);
            return false;
        }
        true
    }
}

/// Eases `x` towards `t`; true while still moving.
fn ease(x: &mut f32, t: f32, speed: f32, dt: f32) -> bool {
    if (*x - t).abs() < 0.004 {
        *x = t;
        return false;
    }
    *x += (t - *x) * (1. - (-speed * dt).exp());
    true
}
fn vividness(c: Rgb) -> f32 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}
fn clock(s: f64) -> String {
    let s = s as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Song,
    Warning,
    Good,
    /// What it says is in `App::message`.
    Message,
    /// The headset was switched on.
    Headset,
}
/// Size and corners of the notch when it greets the headset.
const GREETING: (f32, f32, f32) = (244., 52., 22.);
/// How long the search, the menu and the open notch need to fade away.
const FADE: Duration = Duration::from_millis(350);
/// Size and corners of the notch with a message in it.
const MESSAGE: (f32, f32, f32) = (356., 60., 24.);
/// The tallest text of a message with buttons, and the height of a button.
const WORDS: f32 = 108.;
const PRESS: f32 = 30.;
/// Size and corners while something is held over the notch.
const LANDING: (f32, f32, f32) = (312., 78., 26.);
/// How long a message shows. Pointing at it keeps it longer.
const SHOWS: Duration = Duration::from_secs(4);
const MESSAGE_ICON: &str = "message";
/// What a reminder "opens": the notch's own page.
const REMINDER: &str = "notch:calendar";
struct Alert {
    text: String,
    kind: Kind,
    since: Instant,
    until: Instant,
}

/// Opening by pointing instead of clicking.
#[derive(Default)]
struct Rest {
    /// Since when the pointer rests on the closed notch, or is away from the open one.
    since: Option<Instant>,
    /// It has to leave before it can open the notch again.
    spent: bool,
    /// When the pointer opened the notch; nothing when something else did.
    opened: Option<Instant>,
}
/// So long the pointer must rest on the notch, and so long it may be away.
const REST: Duration = Duration::from_millis(280);
const AWAY: Duration = Duration::from_millis(500);

/// The notch on one screen: its windows, what is going on there, and how it looks right now.
struct Place {
    /// The screen it hangs on, in pixels.
    area: RECT,
    view: HWND,
    hit: HWND,
    hit_rect: RECT,
    r: Renderer,
    scale: f32,
    origin: (i32, i32),
    /// Something hangs over the notch, and how much of that shows.
    landing: bool,
    f_land: f32,
    /// How much the words of the song show.
    f_words: f32,
    /// How much the song's name shows.
    f_name: f32,
    /// How big the open player is, from the usual to the big one.
    f_big: f32,

    open: bool,
    /// The card for games shows.
    card: bool,
    game: bool,
    /// The app in front has something under the notch, such as browser tabs.
    covered: bool,
    under: taskbar::Cover,
    edge: taskbar::Edge,
    shown: bool,
    hover: Option<(f32, f32)>,
    rest: Rest,

    w: Spring,
    h: Spring,
    rad: Spring,
    // Fades, 0 to 1.
    f_open: f32,
    f_music: f32,
    f_song: f32,
    f_warn: f32,
    f_game: f32,
    f_badge: f32,
    f_tuck: f32,
    f_volume: f32,
    f_message: f32,
    /// The pointer is on the song's progress, or moves it.
    f_seek: f32,
    /// An app uses the microphone or the camera.
    f_light: f32,
    /// A clip is being cut.
    f_trim: f32,
    f_card: f32,
    /// Where Kuppo is: from the left, size, how visible.
    spot: (f32, f32, f32),
}

impl Place {
    fn new((view, hit): (HWND, HWND), area: RECT) -> Result<Self> {
        let (scale, origin) = place_view(view, area);
        Ok(Self {
            area,
            view,
            hit,
            hit_rect: RECT::default(),
            r: new_renderer(view, scale)?,
            scale,
            origin,
            landing: false,
            f_land: 0.,
            f_words: 0.,
            f_name: 0.,
            f_big: 0.,
            open: false,
            card: false,
            game: system::fullscreen_on(area),
            covered: false,
            under: Default::default(),
            edge: taskbar::Edge::default(),
            shown: true,
            hover: None,
            rest: Rest::default(),
            w: Spring { x: 40., v: 0. },
            h: Spring { x: 0., v: 0. },
            rad: Spring { x: 8., v: 0. },
            f_open: 0.,
            f_music: 0.,
            f_song: 0.,
            f_warn: 0.,
            f_game: 0.,
            f_badge: 0.,
            f_tuck: 0.,
            f_volume: 0.,
            f_message: 0.,
            f_seek: 0.,
            f_light: 0.,
            f_trim: 0.,
            f_card: 0.,
            spot: (18., 0.9, 0.),
        })
    }
    /// Onto this screen, with a new surface.
    fn settle_on(&mut self, area: RECT) -> Result<()> {
        self.area = area;
        (self.scale, self.origin) = place_view(self.view, area);
        self.r.release();
        self.r = new_renderer(self.view, self.scale)?;
        (self.hit_rect, self.shown) = (RECT::default(), true);
        Ok(())
    }
    /// Its screen is gone, or isn't wanted any more.
    fn close(mut self) {
        self.r.release();
        shelf::refuse(self.hit);
        for h in [self.view, self.hit] {
            unsafe {
                let _ = DestroyWindow(h);
            }
        }
    }
}

/// All of them, for what each has to know.
fn each<'a>(at: &'a mut Place, others: &'a mut [Place]) -> impl Iterator<Item = &'a mut Place> {
    std::iter::once(at).chain(others)
}

/// The screens the user wants the notch on, out of all of them. One that is unplugged leaves the main one.
fn chosen_screens(choice: &str, all: &[RECT]) -> Vec<RECT> {
    if choice == EVERY {
        return all.to_vec();
    }
    let one = choice.parse::<usize>().ok().and_then(|i| all.get(i));
    vec![*one.unwrap_or(&all[0])]
}
/// What the setting says for every screen. Otherwise it is the screen's number, 0 for the main one.
const EVERY: &str = "every";
const SCREENS: &str = "NotchScreens";
/// The menu's part about it.
fn screen_items(choice: &str, all: &[RECT]) -> Vec<menu::Item> {
    use menu::{item, note};
    let main = choice != EVERY && choice.parse::<usize>().ok().is_none_or(|i| i == 0 || i >= all.len());
    let mut items = vec![note("Show the notch on")];
    items.extend(all.iter().take(40).enumerate().map(|(i, r)| {
        let name = if i == 0 { "Main screen".into() } else if all.len() == 2 { "Other screen".into() } else { format!("Screen {}", i + 1) };
        let size = format!("{} \u{D7} {}", r.right - r.left, r.bottom - r.top);
        item(600 + i, "", name).hint(&size).pick(if i == 0 { main } else { choice == i.to_string() })
    }));
    items.extend([
        item(650, "", "Every screen").pick(choice == EVERY).grey(all.len() < 2),
        note(if all.len() < 2 { "Connect another screen to choose" } else { "It opens on the one where you click it" }),
    ]);
    items
}
fn screen_choice() -> String {
    system::text_setting(SCREENS).unwrap_or_default()
}

/// Two windows for a notch: one that shows it, and one on top that is invisible but receives clicks.
fn make_windows() -> Result<(HWND, HWND)> {
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED;
        let make = |ex, name| CreateWindowExW(ex, w!("NotchWindow"), name, WS_POPUP, 0, 0, 1, 1, None, None, Some(inst), None);
        let view = make(ex | WS_EX_TRANSPARENT | WS_EX_NOREDIRECTIONBITMAP, w!("Notch"))?;
        SetLayeredWindowAttributes(view, COLORREF(0), 255, LWA_ALPHA)?;
        let hit = make(ex, w!("Notch input"))?;
        SetLayeredWindowAttributes(hit, COLORREF(0), 1, LWA_ALPHA)?;
        Ok((view, hit))
    }
}

struct App {
    /// The notch being used; the only one that can be open.
    at: Place,
    /// Those on other screens, closed.
    others: Vec<Place>,
    /// The window that stays for as long as Notch runs, for shortcuts and messages.
    base: HWND,
    commands: mpsc::Sender<Command>,
    panel: Panel,
    /// The window to give the keyboard back to after typing.
    typed_over: Option<HWND>,
    wall: Rgb,
    wall_path: Option<std::path::PathBuf>,
    tx: Tx,
    /// The keys that open the notch and those that save a clip; empty when other programs have them all.
    shortcut: &'static str,
    clip_shortcut: &'static str,
    /// The notch opens when the pointer rests on it.
    points: bool,
    /// How much has arrived of the files being downloaded.
    arriving: Option<u64>,
    recorder: Recorder,
    voice: Arc<AtomicBool>,
    /// Follows the clipboard, while the user wants its list. With it goes its shortcut.
    watch: Option<copies::Watch>,
    copies_shortcut: &'static str,
    /// The keys that mute the microphones; empty when other programs have them all.
    mic_shortcut: &'static str,
    /// Since when the headset is there without having been greeted, and from when on the next greeting may be.
    greets: Option<Instant>,
    greet_after: Instant,
    /// The keys that copy text from the screen.
    read_shortcut: &'static str,
    /// Until when the usual keys may still come free, see `settle_keys`.
    keys_settle: Option<Instant>,
    /// Who uses the microphone or the camera, whether that shows, and whether nothing hears the user.
    users: Vec<inuse::Use>,
    light: bool,
    mic_muted: bool,
    /// The clip being cut. It takes the place of the widgets while the notch is open.
    trim: Option<trim::Trim>,
    /// Small pictures of copied things that the renderer has.
    copy_pictures: std::collections::HashSet<String>,
    /// The same for files on the shelf.
    shelf_pictures: std::collections::HashSet<String>,
    line: (Option<usize>, f32),
    grabbed_at: (i32, i32),
    /// The last input Windows knows of, where the pointer was, and how often only the first changed.
    last_input: (u32, (i32, i32)),
    /// When something was used with the pointer staying where it is, lately.
    presses: Vec<Instant>,
    /// Seconds of music since the last whole minute.
    heard: u32,
    /// When the last clip was saved.
    saved: Option<Instant>,
    /// The user wants nothing on screen during games.
    hides: bool,
    /// The card for games, whether the user wants it, and the button that opens it.
    card: play::Card,
    has_card: bool,
    button: u16,
    /// Since when that button is held, and where the pointer was.
    hold: Option<(Instant, POINT)>,
    ring: play::Ring,
    track: Option<Track>,
    cover: Option<Cover>,
    laptop: Option<Battery>,
    headset: Option<Slot>,
    mouse: Option<Slot>,
    queue: VecDeque<(String, Kind)>,
    alert: Option<Alert>,
    /// New messages still to show, and the one on show.
    messages: VecDeque<messages::Message>,
    message: Option<messages::Message>,
    /// How tall its text is, where its buttons are, and how tall it all is; for one without buttons, nothing.
    asks: Option<(f32, Vec<Rect>, f32)>,
    seen_first: bool,
    last_title: String,
    time: String,
    date: String,
    /// The volume that was just set, and until when it shows.
    volume: Option<(f32, bool, Instant)>,
    /// The volume as drawn, on its way to the new one.
    volume_at: f32,
    /// Where the song is being moved to, in seconds.
    seek: Option<f64>,
    /// What the player was told, and when: it takes a moment to report it back.
    sought: Option<(f64, Instant)>,
    /// How loud it is, for the wave.
    level: sound::Level,
    wave: [f32; sound::BARS],
    /// Lights the edge up after a clip is saved or a timer ends.
    flash: f32,
    /// A new cover pops in.
    pop: f32,
    /// The player button pressed last.
    pressed: (usize, f32),
    /// Kuppo, whether the user wants him, and where he is: from the left, size, how visible.
    kuppo: kuppo::Kuppo,
    has_kuppo: bool,
    accent: Rgb,
    start: Instant,
}

impl App {
    fn places(&self) -> impl Iterator<Item = &Place> {
        std::iter::once(&self.at).chain(&self.others)
    }
    /// Does something for the notch on each screen. True when it was for any.
    fn on_each(&mut self, mut what: impl FnMut(&mut Self) -> bool) -> bool {
        let mut any = what(self);
        for i in 0..self.others.len() {
            std::mem::swap(&mut self.at, &mut self.others[i]);
            any |= what(self);
            std::mem::swap(&mut self.at, &mut self.others[i]);
        }
        any
    }
    /// Goes on with the notch this is true for, if there is one.
    fn turn_to(&mut self, wanted: impl Fn(&Place) -> bool) {
        if !wanted(&self.at) && let Some(p) = self.others.iter_mut().find(|p| wanted(p)) {
            std::mem::swap(&mut self.at, p);
        }
    }
    /// Input for the notch on the screen it came from. Shortcuts open the one where the pointer is.
    fn take(&mut self, window: isize, i: Input) {
        if matches!(i, Input::Hotkey | Input::CopiesKey | Input::PickColour | Input::Calendar) {
            let p = taskbar::pointer().0;
            if !self.at.open {
                self.turn_to(|at| unsafe { PtInRect(&at.area, p) }.as_bool());
            }
        } else {
            self.turn_to(|at| at.hit.0 as isize == window);
        }
        self.input(i);
        // Whatever else happens is about the open one.
        self.turn_to(|at| at.open || at.card);
    }
    /// Something covers a whole screen that has a notch.
    fn in_game(&self) -> bool {
        self.places().any(|p| p.game)
    }
    fn all_hidden(&self) -> bool {
        self.hides && !self.at.open && !self.carded() && self.places().all(|p| p.game)
    }

    /// The card for games shows somewhere.
    fn carded(&self) -> bool {
        self.places().any(|p| p.card)
    }
    /// Listens for the button only while there is a game to open the card over.
    fn watch_button(&self) {
        play::watch(&self.tx, (self.has_card && self.in_game()).then_some(self.button));
    }
    /// The button went down or up. The wheel has to be held for a while, anything else works at once.
    fn game_button(&mut self, down: bool) {
        self.hold = None;
        self.ring.hide();
        if !down || !self.has_card || !self.in_game() {
            return;
        }
        if play::holds(self.button) {
            self.hold = Some((Instant::now(), taskbar::pointer().0));
        } else {
            self.turn_card();
        }
    }
    /// Counts how long the wheel is held. Moving along with it is something the game does, such as turning its camera.
    fn step_hold(&mut self, pointer: POINT, now: Instant) {
        let Some((since, from)) = self.hold else { return };
        let held = now - since;
        let far = (pointer.x - from.x).abs().max((pointer.y - from.y).abs()) as f32 > 24. * self.at.scale;
        if far || held >= play::HOLD {
            self.hold = None;
            self.ring.hide();
            if !far {
                self.turn_card();
            }
        } else {
            self.ring.show(pointer, held, self.at.scale, self.accent);
        }
    }
    /// Opens the card over the game, or closes it.
    fn turn_card(&mut self) {
        if self.carded() {
            return self.close_card();
        }
        self.set_open(false);
        self.turn_to(|at| at.game);
        self.drop_alert();
        self.kuppo.poke();
        self.card = play::Card::open(&self.tx);
        (self.at.card, self.at.hover) = (true, None);
        // The game may have put itself above the notch.
        self.check_game(true);
    }
    fn close_card(&mut self) {
        if !self.carded() {
            return;
        }
        if self.card.grab.is_some() {
            unsafe {
                let _ = ReleaseCapture();
            }
        }
        self.card = Default::default();
        each(&mut self.at, &mut self.others).filter(|p| p.card).for_each(|p| (p.card, p.hover) = (false, None));
    }
    fn press_card(&mut self, p: (f32, f32)) {
        match self.card.at(p) {
            Some(play::Part::Song(i)) if self.track.is_some() => self.press_song(i),
            Some(play::Part::Mute(row)) => self.card.mute(row),
            Some(play::Part::Slide(row)) => {
                self.card.grab = Some(row);
                self.card.slide(row, p.0);
                unsafe { SetCapture(self.at.hit) };
            }
            Some(play::Part::Mic) => inuse::mute_soon(self.tx.clone(), Some(!self.mic_muted)),
            Some(play::Part::Clip) if self.recorder.on() => {
                self.card.clip(play::Clip::Saving);
                self.recorder.save();
            }
            _ => {}
        }
    }
    fn press_song(&mut self, b: usize) {
        let _ = self.commands.send(BUTTONS[b].1);
        self.pressed = (b, 1.);
        // Flip the icon right away; the player confirms within half a second.
        if b == 1 && let Some(t) = &mut self.track {
            (t.position, t.at) = (t.now(), Instant::now());
            t.playing = !t.playing;
        }
    }

    fn playing(&self) -> bool {
        self.track.as_ref().is_some_and(|t| t.playing)
    }

    /// The user wants the new version.
    fn update(&mut self) {
        self.queue.push_front(("Getting the new version\u{2026}".into(), Kind::Good));
        update::install(self.tx.clone());
    }
    fn follow_lyrics(&mut self) {
        let song = self.track.as_ref().map(|t| (&t.title[..], &t.artist[..], t.length));
        self.panel.lyrics.follow(lyrics::wanted(), song, Some(&self.tx));
    }
    /// The words being sung now, how much of them is over, and which line it is.
    fn sung(&self) -> Option<(&str, f32, usize)> {
        let t = self.track.as_ref().filter(|t| t.playing)?;
        self.panel.lyrics.now(t.now()).filter(|l| !l.1.text.is_empty()).map(|(i, l, part)| (&l.text[..], part, i))
    }
    /// The name of the song that plays, unless its words show: those say enough.
    fn song_name(&self) -> Option<&str> {
        let t = self.track.as_ref().filter(|t| t.playing && !self.at.game)?;
        let silent = match self.panel.lyrics.found {
            lyrics::Song::Words(_) => false,
            // Some players never tell how long the song is, and then nobody can be asked.
            lyrics::Song::Looking => t.length < 1.,
            lyrics::Song::Off | lyrics::Song::Nothing => true,
        };
        // A running timer or download has the place for itself.
        (silent && self.badge().is_none()).then_some(&t.title)
    }
    /// How wide the notch must be for them. Very long lines move past instead.
    fn sung_room(&self, words: &str) -> f32 {
        (self.at.r.width(words, Font::Time) + 2.).clamp(70., 270.)
    }

    /// Someone may hear or see the user, or nobody can.
    fn tells_use(&self) -> bool {
        self.mic_muted || self.light && !self.users.is_empty()
    }
    /// What it says in the open notch, and what the button does. A camera can only be stopped in its app.
    fn use_words(&self) -> (String, &'static str) {
        let shown: &[inuse::Use] = if self.light { &self.users } else { &[] };
        let Some(first) = shown.first() else { return ("The microphone is muted".into(), "Unmute") };
        let (mic, cam) = (shown.iter().any(|u| u.mic), shown.iter().any(|u| u.cam));
        let who = if shown.len() > 1 { format!("{} and {} more", first.app, shown.len() - 1) } else { first.app.clone() };
        let what = match (mic && !self.mic_muted, cam) {
            (true, true) => "camera and microphone on",
            (_, true) => "camera on",
            (true, false) => "microphone on",
            (false, false) => "can't hear you",
        };
        (format!("{who}  \u{B7}  {what}"), if self.mic_muted { "Unmute" } else if mic { "Mute" } else { "Settings" })
    }
    /// A camera matters more than a microphone that hears nothing.
    fn use_colour(&self) -> Rgb {
        if self.light && self.users.iter().any(|u| u.cam) { GREEN } else if self.mic_muted { RED } else { ORANGE }
    }
    fn on_mute(&self, p: (f32, f32)) -> bool {
        let top = self.panel_top() + self.panel.height() + STATUS - 4.;
        self.at.open && self.trim.is_none() && self.tells_use() && Rect::new(MUTE.0, top, MUTE.1, 28.).contains(p)
    }
    /// Shows the card that cuts this clip.
    fn cut(&mut self, path: std::path::PathBuf) {
        self.trim = Some(trim::Trim::new(path, self.at.scale, self.tx.clone()));
        self.set_open(true);
    }
    fn stop_cutting(&mut self) {
        if self.trim.take().is_some() {
            for name in trim::pictures() {
                each(&mut self.at, &mut self.others).for_each(|p| p.r.remove_image(&name));
            }
        }
    }
    fn press_trim(&mut self, x: i32, y: i32) {
        let p = self.local(x, y);
        let Some(t) = &mut self.trim else { return };
        match t.at(p) {
            Some(part @ (trim::Part::View | trim::Part::From | trim::Part::To)) => {
                t.grab = Some(part);
                self.grabbed_at = (x, y);
                unsafe { SetCapture(self.at.hit) };
            }
            Some(trim::Part::Copy) => t.then = Some(trim::Then::Copy),
            Some(trim::Part::Save) => t.then = Some(trim::Then::Save),
            Some(trim::Part::Fit) => t.switch_fit(),
            Some(trim::Part::Leave) => self.set_open(false),
            None => {}
        }
    }
    /// Does what was asked for once the copy is there. True while something is still to come.
    fn step_trim(&mut self) -> bool {
        let Some(t) = &mut self.trim else { return false };
        let waits = t.step();
        if t.stuck() {
            t.then = None;
        }
        let (Some(then), Some(file)) = (t.then, t.ready().map(|r| r.0.to_path_buf())) else { return waits };
        t.then = None;
        let (ok, good, bad) = match then {
            trim::Then::Copy => (copies::give(&copies::What::Files(vec![file.to_string_lossy().to_string()])), "Clip copied. Paste it anywhere", "The clipboard is busy. Try again"),
            trim::Then::Save => (t.keep().is_ok(), "Saved with your clips", "It can't be saved there"),
        };
        self.queue.push_front(if ok { (good.into(), Kind::Good) } else { (bad.into(), Kind::Warning) });
        self.set_open(false);
        true
    }

    /// Something typed into the search.
    fn obey(&mut self, o: orders::Order) {
        use orders::Order::*;
        let told = match o {
            Timer(n) => {
                self.panel.act(panel::Act::TimerStart(n));
                Ok(format!("Timer set  \u{B7}  {}", clock(n as f64)))
            }
            StopTimer => {
                self.panel.act(panel::Act::TimerStop);
                Ok("Timer stopped".into())
            }
            Todo(t) => self.panel.add_todo(t).map(|_| "Added to your to-dos".into()),
            Note(t) => self.panel.add_note(&t).map(|_| "Added to your notes".into()),
            Focus => return self.input(Input::Focus),
            Colour => return self.input(Input::PickColour),
            Read => return self.input(Input::Read(FADE)),
            Clip => return self.clip(),
            Mic(on) => return inuse::mute_soon(self.tx.clone(), Some(on)),
            Mute(None, on) => {
                let v = taskbar::volume().map_or(0.5, |v| v.0);
                taskbar::set_volume(v, on);
                return self.event(Event::Volume(v, on));
            }
            Mute(Some((key, name)), on) => {
                std::thread::spawn(move || {
                    system::use_com();
                    mixer::mute(&key, on);
                });
                Ok(format!("{name} {}", if on { "is muted" } else { "can be heard again" }))
            }
            Lock => {
                if let Some(p) = system::program("rundll32.exe") {
                    let _ = std::process::Command::new(p).arg("user32.dll,LockWorkStation").spawn();
                }
                return;
            }
            Paste(id) => {
                self.panel.act(panel::Act::Paste(id));
                return self.after_panel();
            }
            Begin(_) => return,
        };
        self.queue.push_back(match told {
            Ok(t) => (t, Kind::Good),
            Err(t) => (t.to_string(), Kind::Warning),
        });
        self.after_panel();
    }

    /// The volume shows now; anything there is to say goes first.
    fn tells_volume(&self) -> bool {
        self.volume.is_some() && self.alert.is_none() && !self.at.landing && !self.at.open && !self.at.game
    }
    /// Where on the song's progress this is, in seconds.
    fn progress_at(&self, (x, y): (f32, f32)) -> Option<f64> {
        let t = self.track.as_ref().filter(|t| self.at.open && t.seeks)?;
        let on = (y - self.player().progress).abs() <= 9. && (PROGRESS.0 - 6. ..=PROGRESS.0 + PROGRESS.1 + 6.).contains(&x);
        on.then(|| self.seconds(t, x))
    }
    fn seconds(&self, t: &Track, x: f32) -> f64 {
        ((x - PROGRESS.0) / PROGRESS.1).clamp(0., 1.) as f64 * t.length
    }
    fn stop_seeking(&mut self) {
        if self.seek.take().is_some() {
            unsafe {
                let _ = ReleaseCapture();
            }
        }
    }

    fn open_calendar(&mut self) {
        let page = panel::Page::Online(online::Service::Calendar);
        self.panel.set_shown(page, true);
        self.set_open(true);
        self.panel.act(panel::Act::Go(page));
        self.after_panel();
    }
    /// Tells of what is about to begin.
    fn remind(&mut self) -> bool {
        let due = events::due(store::now());
        for events::Due { title, left, at, join } in &due {
            // Hidden in a game it is read later, when "in 10 min" isn't true any more.
            let text = if self.in_game() { at.clone() } else { format!("{left}  \u{B7}  {at}") };
            self.messages.push_back(messages::Message { open: REMINDER.into(), app: "Calendar".into(), title: title.clone(), text, count: 1, heard: true, buttons: join.iter().cloned().map(messages::join).collect(), ..Default::default() });
        }
        if !due.is_empty() {
            sound::chime();
        }
        !due.is_empty()
    }
    fn lands(&self) -> bool {
        self.at.landing && !self.at.open && !self.at.game && !self.at.card
    }
    fn tells_message(&self) -> bool {
        !self.at.open && !self.at.card && !self.lands() && self.alert.as_ref().is_some_and(|a| a.kind == Kind::Message)
    }
    /// Shows a message, or puts a newer one from the same app in its place.
    fn show_message(&mut self, mut m: messages::Message, since: Instant) {
        // It came during a game and is heard now.
        if !std::mem::replace(&mut m.heard, true) {
            messages::ping();
        }
        if let Some(px) = &m.icon {
            each(&mut self.at, &mut self.others).for_each(|p| p.r.add_image(MESSAGE_ICON, px, taskbar::ICON));
        } else {
            each(&mut self.at, &mut self.others).for_each(|p| p.r.remove_image(MESSAGE_ICON));
        }
        if m.whole && self.at.r.tall(&m.text, MESSAGE.0 - 78.) > WORDS {
            ask::too_long(&m.app, &mut m.text, &mut m.buttons);
        }
        self.asks = (!m.buttons.is_empty()).then(|| self.lay_buttons(&m));
        // A question waits for its answer, and a meeting for whoever wants to join.
        let time = if m.ask != 0 { ask::PATIENCE } else if m.open == REMINDER && self.asks.is_some() { Duration::from_secs(60) } else { SHOWS };
        self.message = Some(m);
        self.alert = Some(Alert { text: String::new(), kind: Kind::Message, since, until: Instant::now() + time });
    }
    /// The text's height, the buttons in rows below it, and the height of it all.
    fn lay_buttons(&self, m: &messages::Message) -> (f32, Vec<Rect>, f32) {
        let side = if self.has_kuppo { 38. } else { 0. };
        let (left, right) = (side + 60., side + MESSAGE.0 - 16.);
        let words = if m.text.is_empty() { 0. } else { self.at.r.tall(&m.text, MESSAGE.0 - 78.).min(WORDS) };
        let (mut x, mut y, mut out) = (left, 33. + words + 9., vec![]);
        for b in &m.buttons {
            let w = (self.at.r.width(&b.label, Font::Time) + 28.).clamp(58., right - left);
            if x > left && x + w > right {
                (x, y) = (left, y + PRESS + 6.);
            }
            out.push(Rect::new(x, y, w, PRESS));
            x += w + 6.;
        }
        (words, out, y + PRESS + 14.)
    }
    fn press_at(&self, p: (f32, f32)) -> Option<usize> {
        self.asks.as_ref().filter(|_| self.tells_message())?.1.iter().position(|r| r.contains(p))
    }
    /// Something else goes first; a message that was cut short comes back later.
    fn drop_alert(&mut self) {
        if self.alert.take().is_some_and(|a| a.kind == Kind::Message)
            && let Some(m) = self.message.clone()
            && !self.messages.iter().any(|w| w.app == m.app && w.ask == 0 && m.ask == 0)
        {
            self.messages.push_front(m);
        }
    }

    /// Out of sight for a game; clips, their shortcut and their sound go on.
    fn hidden(&self) -> bool {
        self.at.game && self.hides && !self.at.open && !self.at.card
    }
    /// Drawn back to a thin line, so that what is under the notch can be seen and clicked.
    fn tucked(&self) -> bool {
        self.at.covered && !self.at.game && !self.at.open && !self.at.landing && self.alert.is_none() && self.volume.is_none() && !self.at.edge.is_out() && !self.panel.picking
    }
    /// Looks at what is under the notch. True when that changed.
    fn check_cover(&mut self) -> bool {
        let old = self.at.covered;
        let half = (90. * self.at.scale) as i32;
        let middle = self.at.origin.0 + (SURFACE.0 / 2. * self.at.scale) as i32;
        let r = RECT { left: middle - half, top: self.at.origin.1, right: middle + half, bottom: self.at.origin.1 + (28. * self.at.scale) as i32 };
        if system::setting("NotchTuck") {
            // Only browsers have their tabs right there; over every other app the notch stays.
            let covered = taskbar::front_covers(r).map(|c| c && taskbar::front_browses());
            self.at.under.see(covered, Instant::now());
        } else {
            self.at.under = Default::default();
        }
        self.at.covered = self.at.under.on();
        if !self.at.covered {
            self.at.edge.reset();
        }
        old != self.at.covered
    }
    /// Brings the notch out while the pointer rests on the thin line. True when that changed.
    fn watch_edge(&mut self) -> bool {
        if self.at.under.unsure() && self.check_cover() {
            return true;
        }
        if !self.at.covered || self.at.game || self.at.open {
            return false;
        }
        let (p, held) = taskbar::pointer();
        let off = (p.x - self.at.origin.0) as f32 / self.at.scale - SURFACE.0 / 2.;
        let at_edge = p.y <= self.at.origin.1 && off.abs() < 70.;
        let inside = p.y < self.at.origin.1 + (40. * self.at.scale) as i32 && off.abs() < 100.;
        self.at.edge.watch(at_edge, inside, held, Duration::from_millis(300), Instant::now())
    }

    fn watch_rest(&mut self) -> bool {
        if !self.points {
            return false;
        }
        let (p, held) = taskbar::pointer();
        let on = unsafe { PtInRect(&self.at.hit_rect, p) }.as_bool();
        self.rest(on, held, Instant::now())
    }
    /// Opens the notch while the pointer rests on it, and closes it again once the pointer is gone. True when it did.
    fn rest(&mut self, on: bool, held: bool, now: Instant) -> bool {
        if self.at.open {
            let busy = held || self.seek.is_some() || self.trim.is_some() || self.panel.grab.is_some() || self.panel.picking || self.panel.typing() || self.at.landing;
            if self.at.rest.opened.is_none() || on || busy {
                self.at.rest.since = None;
            } else if now - *self.at.rest.since.get_or_insert(now) >= AWAY {
                self.set_open(false);
                return true;
            }
            return false;
        }
        // Whatever hangs there has clicks of its own, and a held button is about something else.
        let taken = self.at.game || self.tucked() || self.at.landing || self.alert.is_some() || self.panel.picking || held;
        self.at.rest.spent = on && (self.at.rest.spent || taken);
        if !on || self.at.rest.spent {
            self.at.rest.since = None;
        } else if now - *self.at.rest.since.get_or_insert(now) >= REST {
            self.kuppo.poke();
            self.set_open(true);
            self.at.rest.opened = Some(now);
            return true;
        }
        false
    }
    /// The pointer may be about to open or close something, so it has to be looked at again soon.
    fn rests(&self) -> bool {
        self.points && self.places().any(|p| p.rest.since.is_some() || p.rest.opened.is_some() || p.hover.is_some() && !p.open)
    }
    /// What the closed notch counts: the time left, or how much has arrived.
    fn badge(&self) -> Option<String> {
        // With music, the cover is where the arrow would be.
        let so_far = |n| if self.playing() { format!("\u{2193} {}", downloads::so_far(n)) } else { downloads::so_far(n) };
        self.panel.badge().or(self.arriving.map(so_far))
    }

    /// Resting width, height and corner radius for the current state.
    fn target(&self) -> (f32, f32, f32) {
        if self.at.card {
            return play::SIZE_OF;
        }
        if self.hidden() {
            return (58., 0., 8.);
        }
        if self.tucked() {
            return (90., 0., 4.);
        }
        if self.at.open {
            if self.trim.is_some() {
                return (380., trim::TALL, 28.);
            }
            return (380., self.panel_top() + self.panel.height() + STATUS + if self.tells_use() { USES } else { 0. }, 28.);
        }
        if self.lands() {
            return LANDING;
        }
        if self.tells_message() {
            return (MESSAGE.0 + if self.has_kuppo { 38. } else { 0. }, self.asks.as_ref().map_or(MESSAGE.1, |a| a.2), MESSAGE.2);
        }
        if self.alert.as_ref().is_some_and(|a| a.kind == Kind::Headset) {
            return (GREETING.0 + if self.has_kuppo { 42. } else { 0. }, GREETING.1, GREETING.2);
        }
        if self.alert.is_some() {
            return (290., 34., 15.);
        }
        if self.tells_volume() {
            return (216., 34., 15.);
        }
        if self.at.game {
            return (if self.tells_use() { 58. + LIGHT } else { 58. }, 18., 8.);
        }
        let timing = self.badge().is_some();
        let more = if self.has_kuppo { 26. } else { 0. } + if self.tells_use() { LIGHT } else { 0. };
        let (w, h) = if let Some((words, ..)) = self.sung() { (82. + self.sung_room(words), 32.) } else if let Some(name) = self.song_name() { (82. + self.at.r.width(name, Font::Time).clamp(70., 190.) + 2., 32.) } else if self.playing() { (176., 32.) } else if timing { (112., 30.) } else { (92., 28.) };
        if self.at.hover.is_some() { (w + more + 8., h + 3., 14.) } else { (w + more, h, 13.) }
    }

    /// Where Kuppo belongs now: from the left edge, his size, and whether he shows.
    fn kuppo_spot(&self) -> (f32, f32, f32) {
        let old = (self.at.spot.0, self.at.spot.1, 0.);
        if !self.has_kuppo || self.tucked() || self.hidden() {
            return old;
        }
        if self.at.card {
            return (42., 1.5, 1.);
        }
        if self.at.open {
            return if self.track.is_some() || self.trim.is_some() { old } else { (40., 1.55, 1.) };
        }
        if self.lands() {
            return (46., 2.1, 1.);
        }
        match self.alert.as_ref().map(|a| a.kind) {
            Some(Kind::Message) => (28., 1.35, 1.),
            Some(Kind::Headset) => (27., 1.25, 1.),
            Some(Kind::Song) => old,
            Some(_) => (24., 1.05, 1.),
            None if self.at.game || self.tells_volume() => old,
            None if self.playing() => (47., 0.95, 1.),
            None => (22., 0.95, 1.),
        }
    }
    fn mood(&self) -> kuppo::Mood {
        use kuppo::Mood::*;
        match self.alert.as_ref().map(|a| a.kind) {
            Some(Kind::Warning) => Worried,
            Some(Kind::Good | Kind::Message | Kind::Headset) => Happy,
            _ if self.playing() => Music,
            _ if system::idle_seconds() > 300 => Asleep,
            _ => Calm,
        }
    }
    /// He looks at the pointer, wherever it is. `True` when that takes new frames.
    fn kuppo_thinks(&mut self) -> bool {
        if self.at.spot.2 < 0.5 {
            return false;
        }
        let p = taskbar::pointer().0;
        let left = self.at.origin.0 as f32 + (SURFACE.0 - self.at.w.x) / 2. * self.at.scale;
        self.kuppo.look_at((p.x as f32 - left) / self.at.scale - self.at.spot.0, (p.y - self.at.origin.1) as f32 / self.at.scale - self.at.h.x.min(80.) / 2.);
        self.kuppo.think(Instant::now())
    }
    /// Whether someone could be typing right now, with Kuppo there to join in.
    fn may_type(&self) -> bool {
        self.places().any(|p| p.spot.2 >= 0.5) && system::idle_seconds() < 10
    }
    /// Something was used a few times and the pointer stayed where it is: most likely the keyboard.
    /// This never learns which keys, only that Windows' clock of the last input went on.
    fn notice_typing(&mut self, pointer: (i32, i32), input: u32, now: Instant) -> bool {
        let (last, place) = std::mem::replace(&mut self.last_input, (input, pointer));
        // Typing shakes the desk, and the mouse on it, a little.
        if (pointer.0 - place.0).abs().max((pointer.1 - place.1).abs()) > 2 {
            self.presses.clear();
            return false;
        }
        if input == last || last == 0 {
            return false;
        }
        self.presses.retain(|t| now - *t < Duration::from_millis(1500));
        self.presses.push(now);
        let types = (self.presses.len() >= 3 || self.kuppo.is_typing(now)) && system::setting("KuppoTypes") && system::animations();
        if types {
            self.kuppo.types();
        }
        types
    }
    /// Once a second: what the two of them do together.
    fn keep_company(&mut self) {
        if self.playing() {
            self.heard += 1;
            if self.heard >= 60 {
                self.heard = 0;
                self.panel.store.together.music += 1;
                self.panel.save();
            }
        }
        agents::SEEN.store(self.at.open && self.panel.page == panel::Page::Agents, Ordering::Relaxed);
        agents::WATCH.store(self.panel.shows(panel::Page::Agents), Ordering::Relaxed);
        (self.panel.kuppo, self.kuppo.wears) = (self.has_kuppo, self.panel.store.together.wears);
    }

    /// Follows the wallpaper's colour when it changes.
    fn check_wallpaper(&mut self) {
        let path = tools::wallpaper();
        if path == self.wall_path {
            return;
        }
        self.wall_path = path.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            system::use_com();
            tx.send(Event::Wallpaper(path.and_then(|p| media::colour_of(&p)).unwrap_or(NEUTRAL)));
        });
    }

    /// Does what the panel asked of the window.
    fn after_panel(&mut self) {
        if std::mem::take(&mut self.panel.close) {
            self.set_open(false);
        }
        self.update_keyboard();
        self.follow_copies();
        if let Some(p) = self.panel.cut.take() {
            self.cut(p);
        }
        self.kuppo.wears = self.panel.store.together.wears;
        bar::FOCUS.store(self.panel.store.focus.timer.is_some(), Ordering::Relaxed);
        if let Some(what) = self.panel.paste.take()
            && copies::give(&what)
        {
            copies::press_paste(self.at.hit.0 as isize);
        }
    }
    /// After an update the version before may still have the usual keys for a moment, so they are tried again for a while.
    fn settle_keys(&mut self, now: Instant) {
        let Some(until) = self.keys_settle else { return };
        let w = self.base;
        better_keys(w, 1, VK_N, &NOTCH_KEYS, &mut self.shortcut);
        better_keys(w, 2, VK_C, &CLIP_KEYS, &mut self.clip_shortcut);
        if self.watch.is_some() {
            better_keys(w, 3, VK_X, &COPIES_KEYS, &mut self.copies_shortcut);
        }
        better_keys(w, 4, VK_M, &MIC_KEYS, &mut self.mic_shortcut);
        better_keys(w, READ_ID, VK_T, &READ_KEYS, &mut self.read_shortcut);
        self.panel.clip_keys = self.clip_shortcut;
        if now < until {
            return;
        }
        self.keys_settle = None;
        // Otherwise the keys would seem to do nothing. Once is enough.
        if self.mic_shortcut != MIC_KEYS[0] && !self.mic_shortcut.is_empty() && store::Store::trial().is_none() && system::setting("MicKeyNews") {
            system::set_setting("MicKeyNews", false);
            self.queue.push_back((format!("Mute the microphone with {}", self.mic_shortcut), Kind::Good));
        }
    }
    /// Starts or stops the clipboard list, and gives the renderer the pictures in it.
    fn follow_copies(&mut self) {
        let on = self.panel.follows_copies();
        if on != self.watch.is_some() {
            self.watch = if on { copies::watch(self.tx.clone()) } else { None };
            unsafe {
                if self.watch.is_some() {
                    self.copies_shortcut = take_keys(self.base, 3, VK_X, &COPIES_KEYS);
                } else if !std::mem::take(&mut self.copies_shortcut).is_empty() {
                    let _ = UnregisterHotKey(Some(self.base), 3);
                }
            }
        }
        let mut now = std::collections::HashSet::new();
        for i in &self.panel.copies.all {
            if let copies::What::Picture { small, .. } = &i.what {
                let name = i.picture();
                if !self.copy_pictures.contains(&name) {
                    each(&mut self.at, &mut self.others).for_each(|p| p.r.add_image(&name, small, copies::SMALL));
                }
                now.insert(name);
            }
        }
        for old in self.copy_pictures.difference(&now) {
            each(&mut self.at, &mut self.others).for_each(|p| p.r.remove_image(old));
        }
        self.copy_pictures = now;
        // The search finds them as well.
        let text = |i: &copies::Item| match &i.what {
            copies::What::Text(t) => Some(t.clone()),
            copies::What::Files(f) => Some(f.join(" ")),
            copies::What::Picture { .. } => None,
        };
        orders::share(if on { self.panel.copies.all.iter().filter_map(|i| Some((i.id, i.label(), text(i)?))).collect() } else { vec![] });
    }

    /// Gives the renderer the icons of the files on the shelf, and Kuppo something to hold.
    fn follow_shelf(&mut self) {
        self.kuppo.holds = !self.panel.store.shelf.is_empty();
        let mut now = std::collections::HashSet::new();
        for t in &self.panel.store.shelf {
            if let shelf::Thing::File(p) = t {
                let name = panel::picture(p);
                if self.shelf_pictures.contains(&name) {
                    now.insert(name);
                } else if let Some(px) = taskbar::icon(p) {
                    each(&mut self.at, &mut self.others).for_each(|p| p.r.add_image(&name, &px, taskbar::ICON));
                    now.insert(name);
                }
            }
        }
        for old in self.shelf_pictures.difference(&now) {
            each(&mut self.at, &mut self.others).for_each(|p| p.r.remove_image(old));
        }
        self.shelf_pictures = now;
    }
    /// Pulls things off the shelf; they follow the pointer until the user lets go.
    fn drag_out(&mut self, what: panel::Act) {
        unsafe {
            let _ = ReleaseCapture();
        }
        let things = self.panel.grabbed(what);
        if self.drag_things(&things) {
            self.panel.taken(&things);
            self.follow_shelf();
            self.kuppo.poke();
        }
    }
    /// True when someone took them.
    fn drag_things(&mut self, things: &[shelf::Thing]) -> bool {
        // Out of the way first: what is under the open notch may be where it goes. Nothing moves while Windows drags.
        self.set_open(false);
        let (start, mut last) = (Instant::now(), Instant::now());
        while start.elapsed() < Duration::from_millis(260) {
            let dt = last.elapsed().as_secs_f32().min(1. / 30.);
            last = Instant::now();
            self.step(dt);
            let _ = self.draw();
            std::thread::sleep(Duration::from_millis(5));
        }
        let taken = shelf::drag(self.at.hit, things);
        self.at.hover = None;
        taken
    }

    /// The player as it is once everything has come to rest.
    fn player(&self) -> Player {
        Player::sized(self.panel.is_bare() as u8 as f32)
    }
    fn panel_top(&self) -> f32 {
        if self.track.is_some() { self.player().top } else { CLOCK_TOP }
    }
    /// The same while the player still grows or shrinks.
    fn drawn_top(&self) -> f32 {
        if self.track.is_some() { Player::sized(self.at.f_big).top } else { CLOCK_TOP }
    }

    /// Takes the keyboard while a text field is in use, and hands it back afterwards.
    fn update_keyboard(&mut self) {
        unsafe {
            if self.panel.typing() {
                let front = GetForegroundWindow();
                if front != self.at.hit {
                    self.typed_over = Some(front);
                    let _ = SetForegroundWindow(self.at.hit);
                }
            } else if let Some(h) = self.typed_over.take()
                && GetForegroundWindow() == self.at.hit
            {
                let _ = SetForegroundWindow(h);
            }
        }
    }

    fn set_open(&mut self, open: bool) {
        if self.at.open == open {
            return;
        }
        if open {
            self.close_card();
        }
        // Only one is open at a time.
        if open && let Some(i) = self.others.iter().position(|p| p.open) {
            std::mem::swap(&mut self.at, &mut self.others[i]);
            self.set_open(false);
            std::mem::swap(&mut self.at, &mut self.others[i]);
        }
        self.at.open = open;
        self.at.hover = None;
        self.at.rest = Rest { spent: true, ..Default::default() };
        self.stop_seeking();
        if open { self.panel.opened() } else { self.panel.closed() }
        if !open {
            self.stop_cutting();
        }
        self.update_keyboard();
        // Listen for clicks elsewhere only while open.
        let d = RAWINPUTDEVICE {
            usUsagePage: 1,
            usUsage: 2,
            dwFlags: if open { RIDEV_INPUTSINK } else { RIDEV_REMOVE },
            hwndTarget: if open { self.base } else { HWND::default() },
        };
        unsafe {
            let _ = RegisterRawInputDevices(&[d], size_of::<RAWINPUTDEVICE>() as u32);
        }
    }

    /// Keeps the invisible click window exactly over the notch, and out of the way in games.
    /// Picking a colour takes the whole desktop, for which one window (`used`) is enough.
    fn place_hit(&mut self, used: bool) {
        let (w, h, _) = self.target();
        let s = self.at.scale;
        let show = if self.panel.picking { used } else { self.at.open || self.at.card || !(self.at.game || self.tucked()) };
        let r = if self.panel.picking && used {
            // Everything becomes clickable for one click.
            unsafe {
                let [x, y, w, h] = [SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN].map(|m| GetSystemMetrics(m));
                RECT { left: x, top: y, right: x + w, bottom: y + h }
            }
        } else if show {
            let x = self.at.origin.0 + ((SURFACE.0 - w) / 2. * s) as i32;
            let y = self.at.origin.1;
            RECT { left: x, top: y, right: x + (w * s) as i32, bottom: y + (h * s) as i32 }
        } else {
            RECT::default()
        };
        if r == self.at.hit_rect {
            return;
        }
        self.at.hit_rect = r;
        let flags = SWP_NOACTIVATE | if show { SWP_SHOWWINDOW } else { SWP_HIDEWINDOW };
        unsafe {
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            let _ = SetWindowPos(self.at.hit, Some(HWND_TOPMOST), r.left, r.top, w, h, flags);
        }
    }

    fn local(&self, x: i32, y: i32) -> (f32, f32) {
        (x as f32 / self.at.scale, y as f32 / self.at.scale)
    }

    fn button_at(&self, (x, y): (f32, f32)) -> Option<usize> {
        if !self.at.open || self.track.is_none() {
            return None;
        }
        let p = self.player();
        (0..BUTTONS.len()).position(|i| (x - p.button(i).0).hypot(y - p.button(i).1) <= 21. * p.buttons)
    }

    fn input(&mut self, i: Input) {
        match i {
            Input::Click(..) if self.panel.picking => {
                let mut p = POINT::default();
                unsafe {
                    let _ = GetCursorPos(&mut p);
                    // Our own window must not tint the pixel.
                    let _ = ShowWindow(self.at.hit, SW_HIDE);
                }
                self.panel.picked(tools::colour_at(p));
                self.at.hit_rect = RECT::default();
                self.set_open(true);
            }
            Input::Menu if self.panel.picking => self.panel.picked(None),
            Input::Click(x, y) if self.at.card => self.press_card(self.local(x, y)),
            Input::Move(x, _) if self.at.card && self.card.grab.is_some() => {
                let x = self.local(x, 0).0;
                if let Some(row) = self.card.grab {
                    self.card.slide(row, x);
                }
            }
            Input::Release if self.card.grab.is_some() => {
                self.card.grab = None;
                unsafe {
                    let _ = ReleaseCapture();
                }
            }
            Input::Wheel(by) if self.at.card => {
                if let Some(play::Part::Slide(row) | play::Part::Mute(row)) = self.at.hover.and_then(|p| self.card.at(p)) {
                    self.card.nudge(row, by * 0.05);
                }
            }
            // A menu would take the keyboard away from the game.
            Input::Menu if self.at.card => {}
            // Meant for the closed notch, which opened by itself a moment earlier.
            Input::Click(..) if self.at.rest.opened.is_some_and(|t| t.elapsed() < Duration::from_millis(350)) => {}
            Input::Click(x, y) if self.tells_message() => {
                // It may have slid in right under a click meant for something else.
                if self.alert.as_ref().is_some_and(|a| a.since.elapsed() < Duration::from_millis(400)) {
                    return;
                }
                let (wide, p) = (self.target().0, self.local(x, y));
                if let Some(i) = self.press_at(p) {
                    // More time to see what a click would answer.
                    if let (Some(m), Some(a)) = (&self.message, &self.alert)
                        && (m.ask == 0 || a.since.elapsed() > Duration::from_millis(800))
                    {
                        messages::press(m, &m.buttons[i]);
                        let press = m.buttons[i].press.clone();
                        self.alert = None;
                        match press {
                            messages::Press::Update => self.update(),
                            messages::Press::Cut(p) => self.cut(p),
                            messages::Press::CopyFile(p) => {
                                let done = copies::give(&copies::What::Files(vec![p.to_string_lossy().to_string()]));
                                self.queue.push_front(if done { ("Clip copied. Paste it anywhere".into(), Kind::Good) } else { ("The clipboard is busy. Try again".into(), Kind::Warning) });
                            }
                            messages::Press::CopyCode(c) => {
                                let done = copies::give_secret(&c);
                                self.queue.push_front(if done { ("Code copied".into(), Kind::Good) } else { ("The clipboard is busy. Try again".into(), Kind::Warning) });
                            }
                            _ => {}
                        }
                    }
                    return;
                }
                // Between the buttons is no place to open or close anything.
                if self.asks.as_ref().is_some_and(|a| a.1[0].y - 4. < p.1) {
                    return;
                }
                self.alert = None;
                if let Some(m) = self.message.as_ref().filter(|m| m.ask != 0) {
                    ask::leave(m.ask);
                }
                if p.0 < wide - 42.
                    && let Some(m) = &self.message
                {
                    match m.buttons.last() {
                        Some(b @ messages::Button { press: messages::Press::Show(_), .. }) => messages::press(m, b),
                        _ if m.open == REMINDER => self.open_calendar(),
                        _ if m.open == reader::CODE => {}
                        _ => messages::open(m),
                    }
                }
            }
            Input::Click(x, y) if self.at.open && self.trim.is_some() => self.press_trim(x, y),
            Input::Click(x, y) if self.on_mute(self.local(x, y)) => {
                if self.use_words().1 == "Settings" {
                    inuse::open_settings(true);
                    self.set_open(false);
                } else {
                    inuse::mute_soon(self.tx.clone(), Some(!self.mic_muted));
                }
            }
            Input::Release if self.trim.as_ref().is_some_and(|t| t.grab.is_some()) => {
                unsafe {
                    let _ = ReleaseCapture();
                }
                if let Some(t) = &mut self.trim
                    && t.grab.take() == Some(trim::Part::View)
                {
                    system::open(&t.path().to_string_lossy());
                    self.set_open(false);
                }
            }
            Input::Click(x, y) => {
                let p = self.local(x, y);
                if !self.at.open {
                    self.kuppo.poke();
                    self.set_open(true);
                } else if self.at.spot.2 > 0.5 && self.track.is_none() && (p.0 - self.at.spot.0).hypot(p.1 - 40.) < 20. {
                    self.kuppo.poke();
                    self.panel.act(panel::Act::Go(panel::Page::Wardrobe));
                    self.after_panel();
                } else if let Some(s) = self.progress_at(self.local(x, y)) {
                    self.seek = Some(s);
                    unsafe { SetCapture(self.at.hit) };
                } else if let Some(b) = self.button_at(self.local(x, y)) {
                    self.press_song(b);
                } else {
                    let p = self.local(x, y);
                    self.panel.click((p.0 + (SURFACE.0 - self.target().0) / 2., p.1));
                    self.after_panel();
                    self.follow_shelf();
                    self.follow_lyrics();
                    if self.panel.grab.is_some() {
                        self.grabbed_at = (x, y);
                        unsafe { SetCapture(self.at.hit) };
                    }
                }
            }
            Input::Release if self.panel.grab.is_some() => {
                if let Some(a) = self.panel.grab.take() {
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    self.panel.open_held(a);
                    self.after_panel();
                }
            }
            Input::Landing(on) => self.at.landing = on,
            Input::Dropped(things) => {
                if let Some(text) = self.panel.hold(things) {
                    self.follow_shelf();
                    self.kuppo.poke();
                    self.drop_alert();
                    self.queue.push_front((text, Kind::Good));
                }
            }
            Input::Release => {
                if let (Some(s), Some(t)) = (self.seek, &mut self.track) {
                    (t.position, t.at) = (s, Instant::now());
                    self.sought = Some((s, Instant::now()));
                    let _ = self.commands.send(Command::Seek(s));
                }
                self.stop_seeking();
            }
            Input::Hotkey => {
                self.set_open(!self.at.open);
                self.check_game(true);
            }
            Input::ClipKey => self.clip(),
            Input::Read(wait) => {
                // It would be in the way.
                let wait = if self.at.open { wait.max(FADE) } else { wait };
                self.set_open(false);
                reader::start(self.tx.clone(), self.accent, wait);
            }
            Input::MicKey => inuse::mute_soon(self.tx.clone(), None),
            Input::Orders => orders::given().into_iter().for_each(|o| self.obey(o)),
            Input::CopiesKey => {
                let show = self.panel.go_to_copies(self.at.open);
                self.set_open(show);
                self.after_panel();
                self.check_game(true);
            }
            Input::PickColour => {
                self.panel.act(panel::Act::PickColour);
                self.after_panel();
            }
            Input::Focus => {
                self.panel.act(if self.panel.store.focus.timer.is_some() { panel::Act::FocusStop } else { panel::Act::FocusStart });
                self.after_panel();
            }
            Input::Calendar => {
                self.open_calendar();
                self.panel.add_link();
            }
            Input::Wheel(by) if self.at.open && self.trim.is_none() => self.panel.wheel(by),
            Input::Wheel(_) => {}
            Input::Key(k) if self.trim.is_some() => match (k, &mut self.trim) {
                (Key::Escape, _) => self.set_open(false),
                (Key::Enter, Some(t)) => t.then = Some(trim::Then::Copy),
                _ => {}
            },
            Input::Key(k) => {
                if !self.panel.key(k) && k == Key::Escape {
                    self.set_open(false);
                }
                self.after_panel();
            }
            Input::Paste => {
                let text = system::clipboard().unwrap_or_default();
                for c in text.chars().filter(|c| !c.is_control()).take(2000) {
                    self.panel.key(Key::Char(c));
                }
            }
            Input::PressAnywhere => {
                let mut p = POINT::default();
                let inside = unsafe {
                    GetCursorPos(&mut p).is_ok() && PtInRect(&self.at.hit_rect, p).as_bool()
                };
                if !inside {
                    self.set_open(false);
                }
            }
            Input::Move(..) if self.panel.picking => unsafe {
                SetCursor(LoadCursorW(None, IDC_CROSS).ok());
            },
            Input::Move(x, y) if self.panel.grab.is_some() => {
                if (x - self.grabbed_at.0).abs().max((y - self.grabbed_at.1).abs()) as f32 > 5. * self.at.scale
                    && let Some(a) = self.panel.grab.take()
                {
                    self.drag_out(a);
                }
            }
            Input::Move(x, y) if self.trim.as_ref().is_some_and(|t| t.grab.is_some()) => {
                let p = self.local(x, y);
                let far = (x - self.grabbed_at.0).abs().max((y - self.grabbed_at.1).abs()) as f32 > 5. * self.at.scale;
                let Some(t) = &mut self.trim else { return };
                if t.grab != Some(trim::Part::View) {
                    // A click alone moves nothing.
                    if far {
                        self.grabbed_at = (i32::MIN / 2, 0);
                        t.pull(p.0);
                    }
                } else if far {
                    t.grab = None;
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                    if let Some((file, _)) = t.ready() {
                        let things = [shelf::Thing::File(file.to_string_lossy().to_string())];
                        self.drag_things(&things);
                    }
                }
            }
            Input::Move(x, y) => {
                self.at.hover = Some(self.local(x, y));
                if self.seek.is_some() {
                    self.seek = self.track.as_ref().map(|t| self.seconds(t, self.local(x, y).0));
                }
                let mut t = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: self.at.hit,
                    dwHoverTime: 0,
                };
                unsafe {
                    let _ = TrackMouseEvent(&mut t);
                }
            }
            Input::Leave => self.at.hover = None,
            Input::Menu => self.menu(),
            Input::Foreground => {
                self.check_game(true);
                self.on_each(Self::check_cover);
            }
            Input::Display => {
                let _ = self.rebuild();
            }
            Input::Quit => unsafe { PostQuitMessage(0) },
        }
    }

    fn clip(&mut self) {
        if self.recorder.on() {
            self.recorder.save();
        } else {
            self.queue.push_back(("Clips are turned off".into(), Kind::Warning));
        }
    }

    /// The microphone is open only while both clips and the voice trigger are on.
    fn update_voice(&self) {
        let on = self.recorder.on() && system::setting("Voice");
        self.voice.store(on, Ordering::Relaxed);
    }

    fn menu(&mut self) {
        let mut p = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut p);
        }
        // Looked up once: asking for devices takes a moment.
        let devices = (voice::mics(), sound::devices(eRender));
        let accent = self.accent;
        menu::show(p, accent, &mut |picked| {
            if let Some(id) = picked
                && !self.picked(id, &devices)
            {
                return None;
            }
            Some(self.entries(&devices))
        });
    }

    fn entries(&self, (mics, outs): &(Vec<sound::Device>, Vec<sound::Device>)) -> Vec<menu::Item> {
        use menu::{item, line, note};
        let (rec, voice, all, relaxed) = (self.recorder.on(), system::setting("Voice"), record::everything(), voice::relaxed());
        let clips = vec![
            item(12, "\u{E823}", "Keep the last minute ready").switch(rec),
            item(13, "\u{E720}", "Listen for \u{201C}notch clip it\u{201D}").switch(voice).grey(!rec),
            note("Sound in clips"),
            item(400, "", "Discord only").pick(!all),
            item(401, "", "Everything I hear").pick(all),
            note("Voice trigger"),
            item(410, "", "Strict: fewest clips by mistake").pick(!relaxed),
            item(411, "", "Relaxed: if it keeps missing you").pick(relaxed),
        ];
        let (mic, out) = (voice::chosen(), sound::chosen_output());
        let mut hear = vec![
            item(32, "\u{EC54}", "Mute the microphone everywhere").hint(self.mic_shortcut).switch(self.mic_muted),
            item(33, "\u{E7B3}", "Show who uses the mic or camera").switch(self.light),
            note("From Windows' own list. Nothing is listened to"),
            line(),
            note("Microphone for \u{201C}notch clip it\u{201D}"), item(100, "", "Automatic").pick(mic.is_none()),
        ];
        hear.extend(mics.iter().take(199).enumerate().map(|(i, d)| item(101 + i, "", d.name.clone()).pick(mic.as_ref() == Some(&d.id))));
        hear.extend([
            note("Where \u{201C}clip saved\u{201D} plays"),
            item(300, "", "Windows default").pick(out.is_none()),
            item(301, "", "No sound").pick(out.as_deref() == Some(sound::NONE)),
        ]);
        hear.extend(outs.iter().take(98).enumerate().map(|(i, d)| item(302 + i, "", d.name.clone()).pick(out.as_ref() == Some(&d.id))));
        let widgets = panel::pages().enumerate().map(|(i, p)| item(500 + i, "", p.name()).switch(self.panel.shows(p))).collect();
        let mut screen = screen_items(&screen_choice(), &system::screens());
        screen.extend([
            line(),
            item(34, "\u{E8B0}", "Open when I point at it").switch(self.points),
            item(15, "\u{E73F}", "Tuck away in browsers").switch(system::setting("NotchTuck")),
            item(22, "\u{E76E}", "Kuppo lives here").switch(self.has_kuppo),
            item(26, "\u{E765}", "Kuppo types along with you").switch(system::setting("KuppoTypes")).grey(!self.has_kuppo),
            note("He only notices that you type, never what"),
            item(16, "\u{E7FC}", "Hide in fullscreen games").switch(self.hides),
            note("Clips keep working while it is hidden"),
            item(38, "\u{E90F}", "Open a card over fullscreen games").switch(self.has_card),
            item(39, "\u{E962}", "Choose its button").hint(&play::how(self.button)).grey(!self.has_card),
            note("Music, volumes, mute and clips. The same button closes it"),
            line(),
            item(14, "\u{E75B}", "New bar instead of Windows' one").switch(bar::wanted()),
            item(20, "\u{E8A9}", "New Alt+Tab instead of Windows' one").switch(switch::wanted()),
            item(31, "\u{E721}", "Search from anywhere").hint(spot::shortcut()).switch(spot::wanted()),
            line(),
            item(30, "\u{E895}", "Tell me about new versions").switch(system::setting("Updates")),
            note("Asks GitHub a few times a day. Nothing about you goes along"),
        ]);
        let told = messages::ON.load(Ordering::Relaxed);
        let news = vec![
            item(17, "\u{EA8F}", "Show new messages in the notch").switch(told),
            item(21, "\u{E8BB}", "Keep Windows' own notifications quiet").switch(messages::ONLY_HERE.load(Ordering::Relaxed)).grey(!told),
            item(18, "\u{E890}", "Show what they say").switch(system::setting("MessageText")).grey(!told),
            item(25, "\u{E8C9}", "Show their buttons").switch(messages::with_buttons()).grey(!told || !system::setting("MessageText")),
            item(23, "\u{E767}", "Play a small sound").switch(messages::SOUND.load(Ordering::Relaxed)).grey(!told),
            note("Windows still lists them all, and alarms still ring"),
            note("In fullscreen games, messages wait until you're done"),
            line(),
            item(35, "\u{E896}", "Show downloads").switch(downloads::wanted()),
            item(37, "\u{E95B}", "Show my headset when it connects").switch(system::setting("HeadsetTell")),
            item(36, "\u{E714}", "Offer to join meetings from my private calendar").switch(events::meets()).grey(online::saved(online::Service::Calendar).is_none()),
            note("Looks at that calendar every 15 minutes"),
            line(),
            item(24, "\u{E8F2}", "Answer Claude Code here").switch(ask::CLAUDE.on.load(Ordering::Relaxed)).grey(!system::setting("MessageText")),
            item(27, "\u{E8F2}", "Answer Codex here").switch(ask::CODEX.on.load(Ordering::Relaxed)).grey(!system::setting("MessageText")),
            note("Adds a helper to their settings. Codex asks once to trust it"),
            item(28, "\u{E99A}", "Say when an agent in a terminal is done").switch(system::setting("AgentsTell")).grey(!self.panel.shows(panel::Page::Agents)),
            line(),
            item(19, "\u{E713}", "Choose which apps may notify you"),
        ];
        vec![
            item(10, "\u{E74E}", "Save last minute").hint(self.clip_shortcut).grey(!rec),
            item(11, "\u{E838}", "Open clips folder"),
            line(),
            item(1000, "\u{E714}", "Clips and voice").page(clips),
            item(1001, "\u{E767}", "Microphone and sound").page(hear),
            item(1002, "\u{E71D}", "Widgets").page(widgets),
            item(1003, "\u{E7F4}", "Notch and bar").page(screen),
            item(1004, "\u{E8BD}", "Messages").page(news),
            line(),
            item(1, "\u{E768}", "Start with Windows").switch(system::autostart()),
            match update::found() {
                Some(n) => item(29, "\u{E896}", format!("Update to {}", n.version)),
                None => item(29, "\u{E895}", "Look for a new version").hint(update::VERSION),
            },
            item(5, "\u{E721}", "Search this PC").hint(spot::shortcut()).grey(!spot::wanted()),
            item(6, "\u{E8D2}", "Copy text or a QR code").hint(self.read_shortcut),
            item(4, "\u{E8C8}", "Clipboard list").hint(self.copies_shortcut),
            item(3, "\u{E765}", "Open or close the notch").hint(self.shortcut),
            line(),
            item(2, "\u{E7E8}", "Quit Notch"),
        ]
    }

    /// Does what was chosen in the menu. True when the menu stays open.
    fn picked(&mut self, id: usize, (mics, outs): &(Vec<sound::Device>, Vec<sound::Device>)) -> bool {
        match id {
            1 => system::set_autostart(!system::autostart()),
            2 => {
                unsafe { PostQuitMessage(0) };
                return false;
            }
            3 => {
                self.set_open(!self.at.open);
                return false;
            }
            4 => {
                push(Input::CopiesKey);
                return false;
            }
            6 => {
                push(Input::Read(FADE));
                return false;
            }
            5 => {
                spot::open();
                return false;
            }
            10 => {
                self.clip();
                return false;
            }
            11 => {
                let dir = record::folder();
                let _ = std::fs::create_dir_all(&dir);
                if let Some(e) = system::program("explorer.exe") {
                    let _ = std::process::Command::new(e).arg(dir).spawn();
                }
                return false;
            }
            12 => {
                let on = !self.recorder.on();
                system::set_setting("Clips", on);
                self.recorder.set_on(on);
                self.update_voice();
            }
            13 => {
                system::set_setting("Voice", !system::setting("Voice"));
                self.update_voice();
            }
            14 => {
                let on = !bar::wanted();
                // Alt+Tab goes along until it was chosen on its own.
                let before = switch::wanted();
                bar::set_wanted(on);
                if on { bar::start() } else { bar::stop() }
                if before != switch::wanted() {
                    if on { switch::start() } else { switch::stop() }
                }
            }
            32 => {
                if let Some(on) = inuse::mute(None) {
                    self.mic_muted = on;
                }
            }
            33 => {
                self.light = !self.light;
                system::set_setting("UseLight", self.light);
            }
            22 => {
                self.has_kuppo = !self.has_kuppo;
                system::set_setting("Kuppo", self.has_kuppo);
            }
            37 => system::set_setting("HeadsetTell", !system::setting("HeadsetTell")),
            26 => system::set_setting("KuppoTypes", !system::setting("KuppoTypes")),
            20 => {
                let on = !switch::wanted();
                switch::set_wanted(on);
                if on { switch::start() } else { switch::stop() }
            }
            31 => {
                let on = !spot::wanted();
                system::set_setting("Search", on);
                if on { spot::start() } else { spot::stop() }
            }
            15 => {
                system::set_setting("NotchTuck", !system::setting("NotchTuck"));
                self.on_each(Self::check_cover);
            }
            16 => {
                self.hides = !self.hides;
                system::set_setting("ShowInGames", !self.hides);
            }
            38 => {
                self.has_card = !self.has_card;
                system::set_setting("GameCard", self.has_card);
                if !self.has_card {
                    self.close_card();
                }
                self.watch_button();
            }
            39 => {
                self.set_open(false);
                self.alert = Some(Alert { text: "Press the button you want".into(), kind: Kind::Good, since: Instant::now(), until: Instant::now() + play::ASKS });
                play::ask(self.tx.clone());
                return false;
            }
            17 => {
                let on = !messages::ON.load(Ordering::Relaxed);
                system::set_setting("Messages", on);
                messages::ON.store(on, Ordering::Relaxed);
                if !on {
                    self.messages.clear();
                }
                if on && !messages::allowed() {
                    system::open("ms-settings:privacy-notifications");
                    return false;
                }
            }
            21 => {
                let on = !messages::ONLY_HERE.load(Ordering::Relaxed);
                system::set_setting("MessageOnlyHere", on);
                messages::ONLY_HERE.store(on, Ordering::Relaxed);
            }
            23 => {
                let on = !messages::SOUND.load(Ordering::Relaxed);
                system::set_setting("MessageSound", on);
                messages::SOUND.store(on, Ordering::Relaxed);
                messages::ping();
            }
            24 | 27 => {
                let who = if id == 24 { &ask::CLAUDE } else { &ask::CODEX };
                let on = !who.on.load(Ordering::Relaxed);
                if !who.set(on) {
                    self.queue.push_back((format!("{}'s settings can't be changed", who.name), Kind::Warning));
                } else if on && id == 27 {
                    self.queue.push_back(("Now trust it in Codex, under Hooks".into(), Kind::Good));
                }
            }
            29 => {
                if update::found().is_some() { self.update() } else { update::ask(self.tx.clone()) }
                return false;
            }
            34 => {
                self.points = !self.points;
                system::set_setting("OpenByClick", !self.points);
            }
            35 => system::set_setting("Downloads", !downloads::wanted()),
            36 => {
                system::set_setting("NoMeetings", events::meets());
                events::changed();
            }
            30 => system::set_setting("Updates", !system::setting("Updates")),
            28 => system::set_setting("AgentsTell", !system::setting("AgentsTell")),
            25 => system::set_setting("NoMessageButtons", messages::with_buttons()),
            18 => system::set_setting("MessageText", !system::setting("MessageText")),
            19 => {
                system::open("ms-settings:notifications");
                return false;
            }
            100 => system::set_text_setting("Mic", ""),
            101..300 => {
                if let Some(mic) = mics.get(id - 101) {
                    system::set_text_setting("Mic", &mic.id);
                }
            }
            300..400 => {
                let to = match id - 300 {
                    0 => "",
                    1 => sound::NONE,
                    i => outs.get(i - 2).map_or("", |d| &d.id),
                };
                system::set_text_setting("Output", to);
                sound::chime();
            }
            400 | 401 => record::set_everything(id == 401),
            410 | 411 => voice::set_relaxed(id == 411),
            600..=650 => {
                let to = if id == 650 { EVERY.into() } else { (id - 600).to_string() };
                system::set_text_setting(SCREENS, &to);
                push(Input::Display);
                return false;
            }
            500..600 => {
                if let Some(p) = panel::pages().nth(id - 500) {
                    self.panel.set_shown(p, !self.panel.shows(p));
                    self.follow_copies();
                }
            }
            _ => {}
        }
        true
    }

    fn check_game(&mut self, raise: bool) {
        let game = system::fullscreen();
        switch::game(game);
        spot::game(game);
        for p in each(&mut self.at, &mut self.others) {
            p.game = system::fullscreen_on(p.area);
            // Games may put themselves on top at any time, so keep reclaiming the spot.
            if raise || p.game {
                let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
                for h in [p.view, p.hit] {
                    unsafe {
                        let _ = SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
                    }
                }
            }
        }
        if self.places().any(|p| p.card && !p.game) {
            self.close_card();
        }
        self.watch_button();
    }

    /// Puts a notch on every screen that should have one, and makes all surfaces anew.
    fn rebuild(&mut self) -> Result<()> {
        self.arrange(&chosen_screens(&screen_choice(), &system::screens()))
    }
    fn arrange(&mut self, screens: &[RECT]) -> Result<()> {
        let base = self.base;
        if self.at.view != base {
            // This one may have to go.
            self.set_open(false);
            self.turn_to(|p| p.view == base);
        }
        self.close_card();
        // Its pictures go with the old surface.
        if self.trim.is_some() {
            self.set_open(false);
        }
        self.at.settle_on(screens[0])?;
        while self.others.len() + 1 > screens.len().max(1) {
            self.others.pop().into_iter().for_each(Place::close);
        }
        for (i, s) in screens[1..].iter().enumerate() {
            if let Some(p) = self.others.get_mut(i) {
                p.settle_on(*s)?;
            } else {
                let p = Place::new(make_windows()?, *s)?;
                shelf::accept(p.hit);
                self.others.push(p);
            }
        }
        for p in each(&mut self.at, &mut self.others) {
            p.r.set_cover(self.cover.as_ref().map(|c| &c.pixels[..]))?;
            if let Some(px) = self.message.as_ref().and_then(|m| m.icon.as_ref()) {
                p.r.add_image(MESSAGE_ICON, px, taskbar::ICON);
            }
        }
        self.copy_pictures.clear();
        self.follow_copies();
        self.shelf_pictures.clear();
        self.follow_shelf();
        Ok(())
    }

    fn event(&mut self, e: Event) {
        match e {
            Event::Track(t) => {
                if let Some(t) = &t
                    && t.playing
                    && !t.title.is_empty()
                    && t.title != self.last_title
                {
                    self.last_title = t.title.clone();
                    // With lyrics the words follow, and without any the name stays anyway.
                    if self.seen_first && !self.at.open && !self.in_game() && !lyrics::wanted() {
                        let text = if t.artist.is_empty() {
                            t.title.clone()
                        } else {
                            format!("{}  ·  {}", t.title, t.artist)
                        };
                        // Only the latest song matters when skipping quickly.
                        self.queue.retain(|q| q.1 != Kind::Song);
                        if self.alert.as_ref().is_some_and(|a| a.kind == Kind::Song) {
                            self.alert = None;
                        }
                        self.queue.push_back((text, Kind::Song));
                    }
                }
                self.seen_first = true;
                let same = matches!((&self.track, &t), (Some(a), Some(b)) if a.title == b.title);
                self.track = t.filter(|t| !t.title.is_empty());
                if !same {
                    self.sought = None;
                    self.stop_seeking();
                }
                // Until the player has caught up, it still names the old place.
                if let (Some((s, at)), Some(t)) = (self.sought, &mut self.track) {
                    if at.elapsed() < Duration::from_millis(1500) {
                        let to = s + if t.playing { at.elapsed().as_secs_f64() } else { 0. };
                        if (t.now() - to).abs() > 1.5 {
                            (t.position, t.at) = (to, Instant::now());
                        }
                    } else {
                        self.sought = None;
                    }
                }
                self.follow_lyrics();
            }
            Event::Cover(c) => {
                for p in each(&mut self.at, &mut self.others) {
                    let _ = p.r.set_cover(c.as_ref().map(|c| &c.pixels[..]));
                }
                self.cover = c;
                self.pop = 1.;
            }
            // Saying it again and again must not pile up nearly identical clips.
            Event::ClipIt if cooling(self.saved, Instant::now()) => {}
            Event::ClipIt => self.clip(),
            Event::Clip(done) => {
                if let Some(c) = &done {
                    self.saved = Some(Instant::now());
                    self.panel.store.together.clips += 1;
                    self.panel.save();
                    sound::chime();
                    let text = format!("Clip saved  \u{B7}  {}", clock(c.secs as f64));
                    let mut m = record::message(c);
                    // Several from one game are one message, about the last.
                    m.count += self.messages.iter().find(|w| w.app == m.app).map_or(0, |w| w.count);
                    self.messages.retain(|w| w.app != m.app);
                    let shows = self.at.open || !self.in_game();
                    if shows {
                        // Confirm right away, ahead of anything waiting.
                        self.drop_alert();
                        self.messages.retain(|w| w.app != m.app);
                        self.flash = 1.;
                    }
                    self.messages.push_front(m);
                    if self.carded() {
                        return self.card.clip(play::Clip::Saved);
                    }
                    // Hidden in a game, the sound is enough.
                    if shows || self.all_hidden() {
                        return;
                    }
                    self.drop_alert();
                    self.queue.push_front((text, Kind::Good));
                    return;
                }
                if self.carded() {
                    return self.card.clip(play::Clip::Failed);
                }
                self.drop_alert();
                self.queue.push_front(("Couldn't save the clip".into(), Kind::Warning));
            }
            Event::Trim(id, told) => {
                if let Some(t) = self.trim.as_mut().filter(|t| t.id == id) {
                    t.told(told, &mut |name, p| each(&mut self.at, &mut self.others).for_each(|place| place.r.add_picture(name, &p.px, p.size)));
                }
            }
            Event::GameButton(down) => self.game_button(down),
            Event::GameSound(id, rows) => self.card.hear(id, rows),
            Event::PickedButton(key) => {
                self.alert = None;
                if let Some(key) = key {
                    play::set_button(key);
                    self.button = key;
                    self.queue.push_front((format!("{} in a game", play::how(key)), Kind::Good));
                }
                self.watch_button();
            }
            Event::InUse(all, muted) => (self.users, self.mic_muted) = (all, muted),
            Event::MicMuted(now) => {
                self.mic_muted = now.unwrap_or(self.mic_muted);
                if self.carded() {
                    if now.is_none() {
                        self.card.deaf();
                    }
                } else if self.all_hidden() {
                    messages::ping();
                } else if self.at.open && now.is_some() {
                    // The open notch says so itself.
                } else {
                    self.drop_alert();
                    self.queue.push_front(match now {
                        Some(true) => ("Microphone muted".into(), Kind::Good),
                        Some(false) => ("Microphone on".into(), Kind::Good),
                        None => ("No microphone could be muted".into(), Kind::Warning),
                    });
                }
            }
            Event::Answered(id) => {
                self.messages.retain(|m| m.ask != id);
                if self.tells_message() && self.message.as_ref().is_some_and(|m| m.ask == id) {
                    self.alert = None;
                }
            }
            Event::Message(mut m) if m.ask != 0 => {
                if !system::setting("MessageText") {
                    // Without the question there is nothing to answer.
                    ask::leave(m.ask);
                    return;
                }
                if !self.in_game() {
                    messages::ping();
                    m.heard = true;
                }
                // Claude's own notification about the same is no news any more.
                self.messages.retain(|w| w.ask != 0 || w.app != m.app);
                if self.tells_message() && self.message.as_ref().is_some_and(|w| w.ask == 0 && w.app == m.app) {
                    self.alert = None;
                }
                if self.tells_message() && self.message.as_ref().is_some_and(|w| w.ask == 0) {
                    self.drop_alert();
                }
                self.messages.push_back(m);
            }
            Event::Message(m) if self.messages.iter().chain(self.message.iter().filter(|_| self.tells_message())).any(|w| w.ask != 0 && w.app == m.app) => {}
            Event::Message(mut m) => {
                // Players announce each song, and so does the notch already.
                if !messages::ON.load(Ordering::Relaxed) || self.track.as_ref().is_some_and(|t| t.title == m.title) {
                    return;
                }
                if !system::setting("MessageText") {
                    (m.title, m.text) = (m.app.clone(), "New notification".into());
                    m.buttons.clear();
                }
                if !self.in_game() {
                    messages::ping();
                    m.heard = true;
                }
                // More from the same app: no need to close and open again.
                if self.tells_message()
                    && let (Some(old), Some(a)) = (&self.message, &self.alert)
                    && old.app == m.app
                    && old.ask == 0
                {
                    m.count += old.count;
                    self.show_message(m, a.since);
                } else {
                    messages::queue(&mut self.messages, m);
                }
            }
            Event::Download(downloads::News::Running(n)) => self.arriving = n,
            Event::Download(downloads::News::Done(path, size)) => messages::queue(&mut self.messages, downloads::message(&path, size, system::setting("MessageText"))),
            Event::Online(s, c) => self.panel.answered(s, c),
            Event::Update(update::News::Out(n)) => self.messages.push_back(update::message(&n)),
            Event::Update(update::News::Latest) => self.queue.push_back((format!("This is the latest  \u{B7}  {}", update::VERSION), Kind::Good)),
            Event::Update(update::News::Failed(why)) => self.queue.push_back((why, Kind::Warning)),
            Event::Update(update::News::Ready) => unsafe { PostQuitMessage(0) },
            Event::Lyrics(song, found) => self.panel.lyrics.came(song, found),
            Event::Agents(all) => {
                if system::setting("AgentsTell") {
                    for a in agents::finished(&self.panel.agents, &all) {
                        let what = if a.state == agents::State::Waiting { "needs you" } else { "is done" };
                        self.queue.push_back((format!("{} {what}  \u{B7}  {}", a.app, a.title), Kind::Good));
                    }
                }
                self.panel.agents = all;
            }
            Event::Apps(all) => self.panel.apps_found(all),
            Event::Wallpaper(c) => self.wall = c,
            Event::Read(told) => {
                use reader::Told::*;
                let words = |n: usize| if n == 1 { "1 word".into() } else { format!("{n} words") };
                self.queue.push_front(match told {
                    Text(t) => (format!("Text copied  \u{B7}  {}", words(t.split_whitespace().count())), Kind::Good),
                    Code(c) => return self.messages.push_front(messages::scanned(c)),
                    Nothing => ("No text or QR code found there".into(), Kind::Warning),
                    NoLanguage => ("Windows has no language to read with".into(), Kind::Warning),
                    Busy => ("The clipboard is busy. Try again".into(), Kind::Warning),
                });
            }
            Event::Copied(what) => {
                self.panel.copied(what);
                self.follow_copies();
            }
            Event::Volume(v, mute) => {
                if self.volume.is_none() && self.at.f_volume < 0.05 {
                    self.volume_at = v;
                }
                self.volume = Some((v, mute, Instant::now() + Duration::from_millis(1600)));
            }
            Event::Headset(b) => {
                self.warn("Headset", self.headset, b);
                self.meet_headset(b, Instant::now());
                self.headset = b;
            }
            Event::Mouse(b) => {
                self.warn("Mouse", self.mouse, b);
                self.mouse = b;
            }
        }
    }

    /// Once a second. True when the laptop's battery changed.
    fn check_battery(&mut self, now: Option<Battery>) -> bool {
        self.warn("Laptop", self.laptop.map(Slot::Battery), now.map(Slot::Battery));
        std::mem::replace(&mut self.laptop, now) != now
    }

    /// Some dongles are there all the time, so a battery that answers at last counts as well.
    fn meet_headset(&mut self, new: Option<Slot>, now: Instant) {
        match (self.headset, new) {
            (None, Some(_)) | (Some(Slot::Connected), Some(Slot::Battery(_))) => {
                if now >= self.greet_after && self.greets.is_none() && system::setting("HeadsetTell") {
                    self.greets = Some(now);
                }
            }
            (_, None) => self.greets = None,
            _ => {}
        }
    }
    /// Shows it once the battery is known, or without when that takes too long. True when it did.
    fn greet_headset(&mut self, now: Instant) -> bool {
        let Some(since) = self.greets else { return false };
        if !matches!(self.headset, Some(Slot::Battery(_))) && now - since < Duration::from_secs(8) {
            return false;
        }
        self.greets = None;
        // A battery that answers only now, or a bad connection, is no news.
        self.greet_after = now + Duration::from_secs(90);
        // After a game it would be old news.
        if self.in_game() {
            return false;
        }
        self.queue.push_back((String::new(), Kind::Headset));
        true
    }
    fn warn(&mut self, name: &str, old: Option<Slot>, new: Option<Slot>) {
        let old = if let Some(Slot::Battery(b)) = old { Some(b) } else { None };
        if let Some(Slot::Battery(b)) = new && crossed_low(old, b) {
            self.queue.push_back((format!("{name} battery low  ·  {}%", b.level), Kind::Warning));
        }
    }

    /// Advances state and animation. Returns true while anything is still moving.
    fn step(&mut self, dt: f32) -> bool {
        if self.alert.as_ref().is_some_and(|a| Instant::now() >= a.until) {
            self.alert = None;
        }
        if self.alert.is_none() && !self.places().any(|p| p.landing) && !self.at.open && !self.carded() && !self.all_hidden() && let Some((text, kind)) = self.queue.pop_front() {
            let time = Duration::from_millis(match kind {
                Kind::Warning => 4000,
                Kind::Headset => 3800,
                _ => 2800,
            });
            if kind == Kind::Good {
                self.flash = 1.;
            }
            self.alert = Some(Alert { text, kind, since: Instant::now(), until: Instant::now() + time });
        }
        if self.in_game() && self.tells_message() {
            self.drop_alert();
        }
        if self.alert.is_none() && !self.at.open && !self.in_game() && self.queue.is_empty() && let Some(m) = self.messages.pop_front() {
            self.show_message(m, Instant::now());
        }
        // No hurry while someone is reading.
        if self.places().any(|p| p.hover.is_some()) && self.tells_message() && let Some(a) = &mut self.alert {
            a.until = a.until.max(Instant::now() + Duration::from_millis(1500));
        }
        if self.volume.is_some_and(|v| Instant::now() >= v.2) {
            self.volume = None;
        }
        let cutting = self.step_trim() | self.card.step();
        let line = self.sung().map(|s| s.2);
        self.line = if line == self.line.0 { (line, (self.line.1 + dt).min(1.)) } else { (line, 0.) };
        self.kuppo.sings = if line.is_some() { self.wave.iter().sum::<f32>() / self.wave.len() as f32 } else { 0. };
        self.panel.song_at = self.track.as_ref().map(|t| t.now());
        let (mut used, mut wave) = (true, false);
        let mut moving = self.on_each(|a| {
            wave |= a.playing() && !a.at.open && !a.at.game && !a.tucked();
            a.step_place(std::mem::take(&mut used), dt)
        });
        if let Some((v, mute, _)) = self.volume {
            moving |= ease(&mut self.volume_at, if mute { 0. } else { v }, 22., dt);
        }
        if wave {
            let bars = self.level.bars();
            // The wave is drawn anyway while music plays, so it needs no frames of its own.
            for (w, b) in self.wave.iter_mut().zip(bars) {
                *w += (b - *w) * (1. - (-34. * dt).exp());
            }
        }
        moving |= ease(&mut self.flash, 0., 1.7, dt);
        moving |= ease(&mut self.pop, 0., 7., dt);
        moving |= ease(&mut self.pressed.1, 0., 9., dt);
        moving |= self.panel.moving() | cutting;
        if self.places().any(|p| p.spot.2 > 0.) {
            let mood = self.mood();
            let over = self.places().filter(|p| p.spot.2 > 0.).find_map(|p| p.hover.map(|(x, y)| (x - p.spot.0, y - p.h.x.min(80.) / 2.)));
            if let Some((x, y)) = over {
                self.kuppo.look_at(x, y);
            }
            moving |= self.kuppo.step(mood, dt);
        }
        let accent = match &self.cover {
            Some(c) if self.track.is_some() => c.accent,
            _ => self.wall,
        };
        bar::accent(accent);
        for i in 0..3 {
            moving |= ease(&mut self.accent[i], accent[i], 4., dt);
        }
        moving
    }
    /// The part of it that differs between screens.
    fn step_place(&mut self, used: bool, dt: f32) -> bool {
        self.place_hit(used);

        let (w, h, rad) = self.target();
        // Opening bounces a little; closing settles without overshoot.
        let (k, c) = if self.at.open || self.at.card { (260., 23.) } else { (320., 33.) };
        let mut moving = self.at.w.step(w, k, c, dt);
        moving |= self.at.h.step(h, k, c, dt);
        moving |= self.at.rad.step(rad, k, c, dt);

        let on = |b: bool| if b { 1. } else { 0. };
        let song = self.alert.as_ref().is_some_and(|a| a.kind == Kind::Song);
        let message = self.tells_message();
        let warn = self.alert.is_some() && !song && !message;
        let music = self.playing() && !self.at.game;
        let lands = on(self.lands());
        let tuck = on(self.tucked());
        let loud = on(self.tells_volume());
        let seeking = self.at.open && (self.seek.is_some() || self.at.hover.is_some_and(|p| self.progress_at(p).is_some()));
        let badge = self.badge().is_some();
        let light = on(self.tells_use() && !self.at.open && !self.at.card && !self.at.landing && self.alert.is_none() && !self.tells_volume() && !self.tucked());
        let trims = on(self.trim.is_some());
        let spot = self.kuppo_spot();
        let (sings, named) = (self.line.0.is_some(), self.song_name().is_some());
        let big = on(self.panel.is_bare());
        let at = &mut self.at;
        // It opens at the right size, and only changes it on screen.
        if at.f_open < 0.01 {
            at.f_big = big;
        }
        moving |= ease(&mut at.f_big, big, 13., dt);
        moving |= ease(&mut at.f_open, on(at.open), if at.open { 11. } else { 20. }, dt);
        moving |= ease(&mut at.f_music, on(music), 12., dt);
        moving |= ease(&mut at.f_song, on(song), 12., dt);
        moving |= ease(&mut at.f_warn, on(warn), 12., dt);
        moving |= ease(&mut at.f_words, on(sings), 14., dt);
        moving |= ease(&mut at.f_name, on(named), 14., dt);
        moving |= ease(&mut at.f_land, lands, 14., dt);
        moving |= ease(&mut at.f_message, on(message), 12., dt);
        moving |= ease(&mut at.f_game, on(at.game), 12., dt);
        moving |= ease(&mut at.f_badge, on(badge), 10., dt);
        moving |= ease(&mut at.f_tuck, tuck, 14., dt);
        moving |= ease(&mut at.f_volume, loud, 14., dt);
        moving |= ease(&mut at.f_light, light, 14., dt);
        moving |= ease(&mut at.f_trim, trims, 16., dt);
        moving |= ease(&mut at.f_card, on(at.card), if at.card { 11. } else { 20. }, dt);
        moving |= ease(&mut at.f_seek, on(seeking), 16., dt);
        moving |= ease(&mut at.spot.2, spot.2, 14., dt);
        if at.spot.2 < 0.02 {
            // Out of sight he can go anywhere at once.
            (at.spot.0, at.spot.1) = (spot.0, spot.1);
        }
        moving | ease(&mut at.spot.0, spot.0, 16., dt) | ease(&mut at.spot.1, spot.1, 16., dt)
    }

    fn draw(&mut self) -> Result<()> {
        let mut out = Ok(());
        self.on_each(|a| {
            let done = a.paint().and_then(|_| a.at.r.end());
            if done.is_err() {
                out = done;
            }
            false
        });
        out
    }
    fn paint(&self) -> Result<()> {
        let r = &self.at.r;
        let (w, h) = (self.at.w.x, self.at.h.x);
        let shape = Rect::new((SURFACE.0 - w) / 2., 0., w, h);
        let x = shape.x;
        r.begin();
        // Greyish covers would only add haze, so just vivid ones tint the edge.
        let tint = 0.5 * ((vividness(self.accent) - 0.25) / 0.3).clamp(0., 1.);
        let wide = self.at.f_open.max(self.at.f_card);
        let shadow = (wide * 0.6).max(self.flash * 0.5);
        let (edge, strength) = if self.flash > 0.02 { (GREEN, self.flash) } else { (self.accent, wide * tint) };
        // The light wanders slowly while music plays.
        let t = if self.playing() { self.start.elapsed().as_secs_f32() } else { 0. };
        let light = (self.accent, wide * (0.92 + 0.08 * (t * 1.7).sin()), x + 80. + 60. * (t * 0.45).sin());
        // Drawn back, only a thin line in the song's colour is left.
        if self.at.f_tuck > 0.02 {
            let line = Rect::new((SURFACE.0 - 74.) / 2., 0., 74., 3.);
            r.round(Rect::new(line.x - 1., -2., line.w + 2., 6.), 2.5, [0.; 3], 0.5 * self.at.f_tuck);
            r.round(line, 1.5, self.accent.map(|v| 0.25 + 0.75 * v), 0.9 * self.at.f_tuck);
        }
        if h < 1.5 {
            return Ok(());
        }
        r.notch(shape, self.at.rad.x, shadow, edge, strength, light)?;
        r.clip(shape);
        let full = ((self.at.f_open - 0.35) / 0.65).clamp(0., 1.);
        let open = full * (1. - self.at.f_trim);
        let landing = self.at.f_land * (1. - self.at.f_open);
        let closed = (1. - wide * 3.).clamp(0., 1.) * (1. - self.at.f_land) * (1. - self.at.f_tuck) * (h / 16.).clamp(0., 1.);

        // Collapsed layer.
        let plain = closed * (1. - self.at.f_words) * (1. - self.at.f_name) * (1. - self.at.f_song) * (1. - self.at.f_warn) * (1. - self.at.f_volume) * (1. - self.at.f_message);
        // A running timer takes the clock's place.
        let badge = self.badge();
        let (label, ink) = badge.as_ref().map_or((&self.time, WHITE), |b| (b, self.accent.map(|v| 0.5 + 0.5 * v)));
        // With music, the cover has the left side, so the ring only shows without.
        let ring = self.at.f_badge * (1. - self.at.f_music) * (1. - self.at.f_game);
        let side = if self.has_kuppo { 26. } else { 0. };
        if self.arriving.is_some() && self.panel.badge().is_none() {
            r.text("\u{E896}", Font::Icon, Center, Rect::new(x + 9. + side, 0., 20., h), ink, plain * ring);
        } else {
            r.ring(x + 19. + side, h / 2., 6.5, 2.6, self.panel.badge_part(), self.accent, plain * ring);
        }
        // The light has the right end for itself.
        let inner = w - LIGHT * self.at.f_light * (1. - self.at.f_open);
        let shape = Rect { w: inner, ..shape };
        let words = Rect { x: shape.x + 9. * ring + 0.45 * side * (1. - self.at.f_game), ..shape };
        r.text(label, Font::Time, Center, words, ink, plain * (1. - self.at.f_game));
        r.text(label, Font::Tiny, Center, shape, ink, plain * self.at.f_game * 0.85);
        match &self.alert {
            Some(a) if a.kind == Kind::Song => {
                let area = Rect::new(x + 40., 0., w - 84., h);
                r.text(&a.text, Font::Time, Left, area, WHITE, closed * self.at.f_song);
            }
            Some(a) if a.kind == Kind::Message => {}
            Some(a) if a.kind == Kind::Headset => self.draw_headset(shape, closed * self.at.f_warn),
            Some(a) => {
                let c = if a.kind == Kind::Good { GREEN } else { RED };
                // Beside Kuppo, not under him.
                let side = if self.has_kuppo { 38. } else { 10. };
                r.text(&a.text, Font::Time, Center, Rect { x: x + side, w: w - side - 10., ..shape }, c, closed * self.at.f_warn);
            }
            None => {}
        }
        let shape = Rect { w, ..shape };
        self.draw_message(shape, closed * self.at.f_message);
        if landing > 0.01 {
            let side = if self.has_kuppo { 86. } else { 26. };
            let area = |y: f32, tall: f32| Rect::new(x + side, h / 2. + y, w - side - 16., tall);
            r.outline(Rect::new(x + 7., -20., w - 14., h + 13.), 19., self.accent, landing * 0.55, 1.5);
            r.text(if self.has_kuppo { "Give it to Kuppo" } else { "Drop it here" }, Font::Title, Left, area(-23., 24.), WHITE, landing);
            r.text("Drag it out again whenever you like", Font::Small, Left, area(2., 18.), WHITE, landing * 0.65);
        }
        let loud = closed * self.at.f_volume;
        if loud > 0.01 {
            let (v, mute) = self.volume.map_or((self.volume_at, false), |v| (v.0, v.1));
            r.text(bar::speaker(Some((v, mute))), Font::Icon, Center, Rect::new(x + 10., 0., 26., h), WHITE, loud * 0.95);
            let line = Rect::new(x + 44., h / 2. - 2.5, w - 96., 5.);
            r.round(line, 2.5, WHITE, loud * 0.2);
            r.round(Rect { w: line.w * self.volume_at, ..line }, 2.5, self.accent.map(|v| 0.2 + 0.8 * v), loud);
            let number = if mute { "Off".into() } else { format!("{:.0}", v * 100.) };
            r.text(&number, Font::Time, Right, Rect::new(x + w - 50., 0., 36., h), WHITE, loud * 0.9);
        }
        // What plays: its name, or the words, each line rising into place as it begins.
        let song = closed * self.at.f_music * (1. - self.at.f_warn) * (1. - self.at.f_volume) * (1. - self.at.f_message) * (1. - self.at.f_song);
        let (sing, named) = (song * self.at.f_words, song * self.at.f_name * (1. - self.at.f_words));
        if named > 0.01 && let Some(t) = &self.track {
            let left = x + if self.has_kuppo { 66. } else { 40. };
            r.text(&t.title, Font::Time, Center, Rect::new(left, 0., x + inner - 38. - left, h), WHITE, named * 0.96);
        }
        if sing > 0.01 && let Some((words, part, _)) = self.sung() {
            let left = x + if self.has_kuppo { 66. } else { 40. };
            let room = x + inner - 38. - left;
            let over = (self.at.r.width(words, Font::Time) + 4. - room).max(0.);
            let new = motion::out(self.line.1 / 0.28);
            r.clip(Rect::new(left - 2., 0., room + 4., h));
            let area = Rect::new(left - over * ((part - 0.15) / 0.6).clamp(0., 1.), 9. * (1. - new), room + over + 4., h);
            r.text(words, Font::Time, if over > 0. { Left } else { Center }, area, WHITE, sing * new * 0.96);
            r.unclip();
        }
        let small = (1. - self.at.f_land) * self.at.f_music * (1. - self.at.f_warn) * (1. - self.at.f_volume) * (1. - self.at.f_message);
        self.bars(x + inner - 30., h / 2., closed * small);
        let lit = closed * self.at.f_light;
        if lit > 0.01 {
            let (cx, r_) = (x + w - LIGHT + 1. - 3. * (1. - self.at.f_game), if self.at.f_game > 0.5 { 2.6 } else { 3.4 });
            let c = self.use_colour();
            let dot = Rect::new(cx - r_, h / 2. - r_, 2. * r_, 2. * r_);
            if c == RED {
                // An empty circle: nobody hears anything.
                r.outline(dot, r_, c, lit, 1.6);
            } else {
                r.round(Rect::new(dot.x - 2., dot.y - 2., dot.w + 4., dot.h + 4.), r_ + 2., c, lit * 0.25);
                r.round(dot, r_, c, lit);
            }
        }

        // The cover travels between its collapsed and open positions.
        if let Some(t) = &self.track {
            let o = self.at.f_open;
            let p = Player::sized(self.at.f_big);
            let side = lerp(20., p.cover.0, o);
            let cover = Rect::new(x + lerp(10., 22., o), lerp((h - 20.) / 2., p.cover.1, o), side, side);
            r.squish(cover, 1. - 0.3 * self.pop);
            r.cover(cover, lerp(5., 9. + side / 28., o), (small * (1. - self.at.f_open)).max(open) * (1. - 0.7 * self.pop));
            r.unsquish();
            self.draw_player(t, x, open)?;
        } else {
            // The clock at the right, and next to it someone who is glad to see you.
            let clock = r.width(&self.time, Font::Big);
            r.text(&self.time, Font::Big, Right, Rect::new(x + w - 182., 20., 160., 42.), WHITE, open);
            let side = if self.has_kuppo { 46. } else { 0. };
            let room = w - clock - 56. - side;
            let hello = format!("{}, {}", quick::greeting(system::local().hour), quick::user());
            r.text(&hello, Font::Title, Left, Rect::new(x + 22. + side, 21., room, 22.), WHITE, open);
            r.text(&self.date, Font::Body, Left, Rect::new(x + 22. + side, 43., room, 20.), WHITE, open * 0.6);
        }
        let hover = self.at.hover.filter(|_| self.at.open).map(|p| (p.0 + (SURFACE.0 - self.target().0) / 2., p.1));
        if open > 0.01 || self.at.open && self.trim.is_none() {
            self.panel.draw(r, (x, self.drawn_top()), hover, self.accent, open);
        }
        self.draw_status(x, w, open);
        self.draw_use(x, open);
        if let Some(t) = &self.trim {
            t.draw(r, x, self.at.hover, self.accent, full * self.at.f_trim);
        }
        let carded = ((self.at.f_card - 0.35) / 0.65).clamp(0., 1.);
        if carded > 0. {
            let shows = play::Shows { track: self.track.as_ref(), muted: self.mic_muted, clips: self.recorder.on(), kuppo: self.has_kuppo, hover: self.at.hover.filter(|_| self.at.card), accent: self.accent, pressed: self.pressed };
            if !self.has_kuppo && self.track.is_some() {
                r.cover(Rect::new(x + 20., 18., 44., 44.), 11., carded);
            }
            self.card.draw(r, x, &shows, carded);
        }
        let middle = lerp(h / 2. + 1.5, 41., wide);
        self.kuppo.draw(r, (x + self.at.spot.0, middle), self.at.spot.1, self.accent, self.at.spot.2 * (h / 26.).clamp(0., 1.));
        r.unclip();
        Ok(())
    }

    /// Who wrote, what, and in which app.
    fn draw_message(&self, whole: Rect, a: f32) {
        let side = if self.has_kuppo { 38. } else { 0. };
        let s = Rect { x: whole.x + side, w: whole.w - side, ..whole };
        let (r, Some(m)) = (&self.at.r, &self.message) else { return };
        if a < 0.01 {
            return;
        }
        // It comes up into place while the notch grows.
        let full = self.asks.as_ref().map_or(MESSAGE.1, |a| a.2);
        let y = (s.h - full) / 2.;
        let pic = Rect::new(s.x + 15., y + 13., 34., 34.);
        if m.icon.is_none() || !r.image(MESSAGE_ICON, pic, a) {
            r.round(pic, 10., self.accent, a * 0.9);
            r.text(if m.open == REMINDER { "\u{E787}" } else if m.app == downloads::APP { "\u{E896}" } else if m.open == reader::CODE { "\u{ED14}" } else { "\u{E8BD}" }, Font::Icon, Center, pic, [0.; 3], a);
        }
        let from = if m.count > 1 { format!("{} new", m.count) } else if m.app == m.title { String::new() } else { m.app.clone() };
        let tag = r.width(&from, Font::Small).min(120.);
        let (left, right) = (s.x + 60., s.x + s.w - 18.);
        let over = self.at.hover.filter(|_| self.tells_message());
        r.text(&from, Font::Small, Right, Rect::new(right - tag - 2., y + 11., tag + 2., 19.), self.accent.map(|v| 0.35 + 0.65 * v), if over.is_some() { 0. } else { a });
        let (top, low) = if m.text.is_empty() && self.asks.is_none() { (y + 20., 0.) } else { (y + 11., y + 30.) };
        r.text(&m.title, Font::Time, Left, Rect::new(left, top, right - tag.max(24.) - 12. - left, 20.), WHITE, a);
        if let Some((words, places, _)) = &self.asks {
            r.paragraph(&m.text, Rect::new(left, y + 33., MESSAGE.0 - 78., words + 1.), WHITE, a * 0.85, false);
            let hot = self.at.hover.and_then(|p| self.press_at(p));
            for (i, (b, at)) in m.buttons.iter().zip(places).enumerate() {
                let at = Rect { x: at.x + whole.x, y: at.y + y, ..*at };
                let (first, on) = (i == 0 && matches!(m.buttons.len(), 2 | 3), hot == Some(i));
                // The first is what most would pick, but saying no must be as easy.
                let ink = if first { bar::ink(self.accent) } else { WHITE };
                r.round(at, PRESS / 2., if first { self.accent } else { WHITE }, a * if first { 0.88 + 0.12 * on as u8 as f32 } else { 0.13 + 0.1 * on as u8 as f32 });
                r.text(&b.label, Font::Time, Center, Rect::new(at.x + 8., at.y, at.w - 16., at.h), ink, a);
            }
        } else {
            r.text(&m.text, Font::Body, Left, Rect::new(left, low, right - left - if over.is_some() { 30. } else { 0. }, 20.), WHITE, a * 0.72);
        }
        // The cross sits where a click puts it away.
        if let Some((x, _)) = over {
            let b = Rect::new(right - 24., y + 17., 26., 26.);
            r.round(b, 13., WHITE, a * if x >= whole.w - 42. { 0.22 } else { 0.1 });
            r.squish(b, 0.72);
            r.text("\u{E711}", Font::Icon, Center, b, WHITE, a);
            r.unsquish();
        }
    }

    fn draw_player(&self, t: &Track, x: f32, a: f32) -> Result<()> {
        let r = &self.at.r;
        let p = Player::sized(self.at.f_big);
        let left = x + lerp(92., 162., self.at.f_big);
        for (s, font, (y, k), tall, ink) in [(&t.title, Font::Title, p.title, 22., 1.), (&t.artist, Font::Body, p.artist, 20., 0.6)] {
            r.squish(Rect::new(left, y, 0., 0.), k);
            r.text(s, font, Left, Rect::new(left, y - tall / 2., (x + 358. - left) / k, tall), WHITE, a * ink);
            r.unsquish();
        }
        if t.length > 0. {
            let now = self.seek.unwrap_or(t.now());
            // The line gets thicker under the pointer, and grows a knob to pull at.
            let thick = 4. + 3. * self.at.f_seek;
            let bar = Rect::new(x + PROGRESS.0, p.progress - thick / 2., PROGRESS.1, thick);
            let (left, right) = (Rect::new(x + 22., p.progress - 9., 48., 18.), Rect::new(x + 310., p.progress - 9., 48., 18.));
            r.text(&clock(now), Font::Small, Left, left, WHITE, a * 0.6);
            r.text(&clock(t.length), Font::Small, Right, right, WHITE, a * 0.6);
            r.round(bar, thick / 2., WHITE, a * 0.18);
            let done = bar.w * (now / t.length) as f32;
            r.round(Rect { w: done, ..bar }, thick / 2., self.accent, a);
            let k = 6.5 * self.at.f_seek * if self.seek.is_some() { 1.2 } else { 1. };
            r.round(Rect::new(bar.x + done - k, p.progress - k, 2. * k, 2. * k), k, WHITE, a);
        }
        let hover = self.at.hover.and_then(|p| self.button_at(p));
        for i in 0..BUTTONS.len() {
            let (cx, cy) = (x + p.button(i).0, p.controls);
            let down = if self.pressed.0 == i { self.pressed.1 } else { 0. };
            r.squish(Rect::new(cx, cy, 0., 0.), p.buttons * (1. - 0.22 * down));
            if hover == Some(i) {
                r.round(Rect::new(cx - 19., cy - 19., 38., 38.), 19., WHITE, a * 0.13);
            }
            let bar = |dx: f32, w: f32, half: f32| {
                r.round(Rect::new(cx + dx, cy - half, w, half * 2.), 1.2, WHITE, a)
            };
            match i {
                1 if t.playing => {
                    bar(-7., 4.6, 9.);
                    bar(2.4, 4.6, 9.);
                }
                1 => r.triangle(cx + 1.5, cy, 10., 1., a)?,
                _ => {
                    let d = i as f32 - 1.;
                    r.triangle(cx - 5. * d, cy, 6.5, d, a)?;
                    r.triangle(cx + 4.5 * d, cy, 6.5, d, a)?;
                    bar(if d > 0. { 10. } else { -12. }, 2., 6.5);
                }
            }
            r.unsquish();
        }
        Ok(())
    }

    /// The headset that was just switched on, with how full it is.
    fn draw_headset(&self, s: Rect, a: f32) {
        let r = &self.at.r;
        let side = if self.has_kuppo { 42. } else { 0. };
        // It comes up into place while the notch grows.
        let middle = s.h - GREETING.1 / 2.;
        let pic = Rect::new(s.x + side + 12., middle - 16., 32., 32.);
        r.round(pic, 16., self.accent, a * 0.9);
        r.text("\u{E95B}", Font::Icon, Center, pic, [0.; 3], a);
        let battery = if let Some(Slot::Battery(b)) = self.headset { Some(b) } else { None };
        let below = if battery.is_some_and(|b| b.charging) { "Charging" } else { "Connected" };
        r.text("Headset", Font::Time, Left, Rect::new(pic.x + 43., middle - 18., 110., 19.), WHITE, a);
        r.text(below, Font::Small, Left, Rect::new(pic.x + 43., middle, 110., 17.), WHITE, a * 0.65);
        if let Some(b) = battery {
            let c = if b.low() { RED } else { GREEN };
            let x = s.x + s.w - 32.;
            r.ring(x, middle, 15., 3., b.level as f32 / 100., c, a);
            r.text(&b.level.to_string(), Font::Tiny, Center, Rect::new(x - 15., middle - 10., 30., 20.), WHITE, a);
        }
    }

    /// Bottom row of the open notch: batteries, and the clock when music fills the top.
    fn draw_status(&self, x: f32, w: f32, a: f32) {
        let r = &self.at.r;
        let y = self.drawn_top() + self.panel.height() - 4.;
        let mut cx = x + 22.;
        if let Some(b) = self.laptop {
            let c = if b.charging { GREEN } else if b.low() { RED } else { WHITE };
            r.text(b.icon(), Font::Icon, Left, Rect::new(cx, y + 11., 20., 21.), c, a * 0.85);
            r.text(&format!("{}%", b.level), Font::Time, Left, Rect::new(cx + 23., y + 11., 44., 21.), c, a);
            cx += 72.;
        }
        for (icon, b) in [("\u{E95B}", self.headset), ("\u{E962}", self.mouse)] {
            let at = |dx: f32, w: f32| Rect::new(cx + dx, y + 11., w, 21.);
            let b = match b {
                None => continue,
                Some(Slot::Connected) => {
                    r.text(icon, Font::Icon, Left, at(0., 20.), WHITE, a * 0.85);
                    r.text("Connected", Font::Small, Left, at(23., 72.), WHITE, a * 0.6);
                    cx += 104.;
                    continue;
                }
                Some(Slot::Battery(b)) => b,
            };
            let c = if b.charging {
                GREEN
            } else if b.low() {
                RED
            } else {
                WHITE
            };
            r.text(icon, Font::Icon, Left, at(0., 20.), c, a * 0.85);
            r.text(&format!("{}%", b.level), Font::Time, Left, at(23., 44.), c, a);
            if b.charging {
                r.text("\u{E945}", Font::Icon, Left, at(60., 18.), GREEN, a);
            }
            cx += 86.;
        }
        if self.laptop.is_none() && self.headset.is_none() && self.mouse.is_none() {
            let area = Rect::new(cx, y + 11., 200., 21.);
            r.text("No mouse or headset found", Font::Small, Left, area, WHITE, a * 0.45);
        }
        if self.track.is_some() {
            // Left of the gear.
            let area = Rect::new(x + w - 132., y + 11., 80., 21.);
            r.text(&self.time, Font::Time, Right, area, WHITE, a * 0.75);
        }
    }

    /// Who uses the microphone or the camera, and the button that mutes it.
    fn draw_use(&self, x: f32, a: f32) {
        if !self.tells_use() || a < 0.01 {
            return;
        }
        let r = &self.at.r;
        let top = self.drawn_top() + self.panel.height() + STATUS - 4.;
        let (says, does) = self.use_words();
        let c = self.use_colour();
        r.round(Rect::new(x + 14., top - 2., 352., 32.), 16., c, a * 0.13);
        r.round(Rect::new(x + 26., top + 10., 8., 8.), 4., c, a);
        r.text(&says, Font::Time, Left, Rect::new(x + 44., top, 230., 28.), WHITE, a);
        let b = Rect::new(x + MUTE.0 + 4., top + 2., MUTE.1 - 2., 24.);
        r.round(b, 12., WHITE, a * if self.at.hover.is_some_and(|p| self.on_mute(p)) { 0.28 } else { 0.16 });
        r.text(does, Font::Time, Center, b, WHITE, a);
    }

    /// Music bars that follow how loud it is.
    fn bars(&self, x: f32, cy: f32, a: f32) {
        for (i, v) in self.wave.iter().enumerate() {
            let h = 3. + 15. * v;
            self.at.r.round(Rect::new(x + i as f32 * 5., cy - h / 2., 3., h), 1.5, self.accent, a);
        }
    }
}

/// After a clip is saved, the voice trigger is ignored for a minute. The shortcut always works.
fn cooling(saved: Option<Instant>, now: Instant) -> bool {
    saved.is_some_and(|t| now.duration_since(t) < Duration::from_secs(60))
}

/// True when a discharging battery just reached one of the low marks.
fn crossed_low(old: Option<Battery>, new: Battery) -> bool {
    !new.charging
        && LOW.iter().any(|&t| new.level <= t && old.is_none_or(|o| o.level > t || o.charging))
}

fn new_renderer(view: HWND, scale: f32) -> Result<Renderer> {
    Renderer::new(view, (SURFACE.0 * scale) as u32, (SURFACE.1 * scale) as u32, scale)
}

/// Centres the surface on the top edge of a screen; returns its scale and position.
fn place_view(view: HWND, area: RECT) -> (f32, (i32, i32)) {
    unsafe {
        let mon = MonitorFromRect(&area, MONITOR_DEFAULTTOPRIMARY);
        let (mut dx, mut dy) = (96, 96);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let s = dx as f32 / 96.;
        let (w, h) = ((SURFACE.0 * s) as i32, (SURFACE.1 * s) as i32);
        let x = area.left + (area.right - area.left - w) / 2;
        let _ = SetWindowPos(view, Some(HWND_TOPMOST), x, area.top, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        (s, (x, area.top))
    }
}

pub enum Typed {
    Key(Key),
    Paste,
}
/// What a keyboard message means for a text field.
pub fn typed(m: u32, wp: WPARAM) -> Option<Typed> {
    // Characters beyond the basic set arrive as two halves.
    thread_local!(static HALF: std::cell::Cell<u16> = const { std::cell::Cell::new(0) });
    let u = wp.0 as u16;
    let key = match m {
        WM_CHAR => match u {
            0x16 => return Some(Typed::Paste),
            8 => Key::Back,
            9 => Key::Tab,
            13 => Key::Enter,
            27 => Key::Escape,
            0xD800..=0xDBFF => {
                HALF.set(u);
                return None;
            }
            0xDC00..=0xDFFF => Key::Char(char::decode_utf16([HALF.take(), u]).next()?.ok()?),
            _ => Key::Char(char::from_u32(u as u32).filter(|c| !c.is_control())?),
        },
        WM_KEYDOWN => match VIRTUAL_KEY(u) {
            VK_LEFT => Key::Left,
            VK_RIGHT => Key::Right,
            VK_HOME => Key::Home,
            VK_END => Key::End,
            VK_DELETE => Key::Delete,
            _ => return None,
        },
        _ => return None,
    };
    Some(Typed::Key(key))
}

extern "system" fn wndproc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = (lp.0 as i16 as i32, (lp.0 >> 16) as i16 as i32);
    let from = |i| push_from(h.0 as isize, i);
    if let Some(t) = typed(m, wp) {
        from(match t {
            Typed::Key(k) => Input::Key(k),
            Typed::Paste => Input::Paste,
        });
        return LRESULT(0);
    }
    match m {
        WM_LBUTTONDOWN => from(Input::Click(x, y)),
        WM_LBUTTONUP => from(Input::Release),
        WM_RBUTTONUP => from(Input::Menu),
        WM_MOUSEMOVE => from(Input::Move(x, y)),
        WM_MOUSELEAVE => from(Input::Leave),
        WM_MOUSEWHEEL => from(Input::Wheel((wp.0 >> 16) as i16 as f32 / 120.)),
        WM_KEYDOWN if wp.0 == VK_UP.0 as usize => from(Input::Key(Key::Up)),
        WM_KEYDOWN if wp.0 == VK_DOWN.0 as usize => from(Input::Key(Key::Down)),
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_HOTKEY => from(match wp.0 {
            2 => Input::ClipKey,
            3 => Input::CopiesKey,
            4 => Input::MicKey,
            5 => Input::PickColour,
            6 => Input::Focus,
            7 => Input::Calendar,
            8 => Input::Orders,
            9 => Input::Read(Duration::ZERO),
            _ => Input::Hotkey,
        }),
        WM_DISPLAYCHANGE | WM_DPICHANGED => from(Input::Display),
        WM_CLOSE => from(Input::Quit),
        // Signing out ends everything at once, so this can't wait for its turn.
        WM_ENDSESSION if wp.0 != 0 && store::Store::trial().is_none() => quiet::end(),
        WM_INPUT => unsafe {
            let mut raw = RAWINPUT::default();
            let mut size = size_of::<RAWINPUT>() as u32;
            let header = size_of::<RAWINPUTHEADER>() as u32;
            let out = Some((&raw mut raw).cast());
            GetRawInputData(HRAWINPUT(lp.0 as _), RID_INPUT, out, &mut size, header);
            let buttons = raw.data.mouse.Anonymous.Anonymous.usButtonFlags as u32;
            let down = RI_MOUSE_LEFT_BUTTON_DOWN | RI_MOUSE_RIGHT_BUTTON_DOWN;
            if raw.header.dwType == RIM_TYPEMOUSE.0 && buttons & down != 0 {
                from(Input::PressAnywhere);
            }
            return DefWindowProcW(h, m, wp, lp);
        },
        _ => return unsafe { DefWindowProcW(h, m, wp, lp) },
    }
    LRESULT(0)
}

extern "system" fn on_foreground(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    push(Input::Foreground);
}

/// What each shortcut is called, and what it is with Shift as well. NVIDIA's overlay, among others, takes Ctrl+Alt+M.
type Keys = [&'static str; 2];
const NOTCH_KEYS: Keys = ["Ctrl+Alt+N", "Ctrl+Alt+Shift+N"];
const CLIP_KEYS: Keys = ["Ctrl+Alt+C", "Ctrl+Alt+Shift+C"];
const COPIES_KEYS: Keys = ["Ctrl+Alt+X", "Ctrl+Alt+Shift+X"];
const MIC_KEYS: Keys = ["Ctrl+Alt+M", "Ctrl+Alt+Shift+M"];
const READ_KEYS: Keys = ["Ctrl+Alt+T", "Ctrl+Alt+Shift+T"];
/// The numbers between are what the bar asks for.
const READ_ID: i32 = 9;
/// The first of them that nobody else has.
fn first_free(names: &Keys, mut take: impl FnMut(HOT_KEY_MODIFIERS) -> bool) -> &'static str {
    [HOT_KEY_MODIFIERS(0), MOD_SHIFT].into_iter().zip(names).find(|k| take(k.0)).map_or("", |k| k.1)
}
/// Takes a shortcut for this window, and says which one it became.
fn take_keys(window: HWND, id: i32, key: VIRTUAL_KEY, names: &Keys) -> &'static str {
    let got = first_free(names, |more| unsafe { RegisterHotKey(Some(window), id, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT | more, key.0 as u32) }.is_ok());
    if got != names[0] {
        record::log(&format!("{} belongs to another program, instead: {got:?}", names[0]));
    }
    got
}
/// Changes to the usual keys if they came free. What works now is only given up for them.
fn better_keys(window: HWND, id: i32, key: VIRTUAL_KEY, names: &Keys, now: &mut &'static str) {
    const TRY: i32 = 100;
    unsafe {
        if *now == names[0] || RegisterHotKey(Some(window), TRY + id, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, key.0 as u32).is_err() {
            return;
        }
        let _ = UnregisterHotKey(Some(window), TRY + id);
        let _ = UnregisterHotKey(Some(window), id);
    }
    *now = take_keys(window, id, key, names);
    record::log(&format!("{now} came free"));
}

fn new_app(windows: (HWND, HWND), tx: Tx, commands: mpsc::Sender<Command>, listen: Arc<AtomicBool>, (shortcut, clip_shortcut): (&'static str, &'static str), clips: bool) -> Result<App> {
    let mut panel = Panel::new(store::Store::path(), Some(tx.clone()));
    panel.clip_keys = clip_shortcut;
    Ok(App {
        at: Place::new(windows, chosen_screens(&screen_choice(), &system::screens())[0])?,
        others: vec![],
        base: windows.0,
        commands,
        panel,
        typed_over: None,
        wall: NEUTRAL,
        wall_path: None,
        tx: tx.clone(),
        shortcut,
        clip_shortcut,
        points: !system::setting("OpenByClick"),
        arriving: None,
        recorder: Recorder::spawn(tx, clips),
        voice: listen,
        watch: None,
        copies_shortcut: "",
        mic_shortcut: "",
        read_shortcut: "",
        greets: None,
        // Whatever is found at first was there before.
        greet_after: Instant::now() + Duration::from_secs(45),
        keys_settle: None,
        users: vec![],
        light: inuse::wanted(),
        mic_muted: false,
        trim: None,
        copy_pictures: Default::default(),
        shelf_pictures: Default::default(),
        line: (None, 0.),
        grabbed_at: (0, 0),
        last_input: (0, (0, 0)),
        presses: vec![],
        heard: 0,
        saved: None,
        track: None,
        cover: None,
        laptop: battery::laptop(),
        headset: None,
        mouse: None,
        queue: VecDeque::new(),
        alert: None,
        messages: VecDeque::new(),
        message: None,
        asks: None,
        seen_first: false,
        last_title: String::new(),
        time: system::time_text(),
        date: system::date_text(),
        volume: None,
        volume_at: 0.,
        seek: None,
        sought: None,
        level: Default::default(),
        wave: [0.; sound::BARS],
        hides: !system::setting("ShowInGames"),
        card: Default::default(),
        has_card: system::setting("GameCard"),
        button: play::button(),
        hold: None,
        ring: Default::default(),
        flash: 0.,
        pop: 0.,
        pressed: (0, 0.),
        kuppo: kuppo::Kuppo::new(),
        has_kuppo: system::setting("Kuppo"),
        accent: NEUTRAL,
        start: Instant::now(),
    })
}

fn main() -> Result<()> {
    if std::env::args().nth(1).as_deref() == Some(taskbar::GUARD) {
        taskbar::guard(std::env::args().nth(2).and_then(|p| p.parse().ok()));
        return Ok(());
    }
    if let Some(who) = ask::ALL.into_iter().find(|w| std::env::args().nth(1).as_deref() == Some(w.helper)) {
        ask::helper(who);
        std::process::exit(0);
    }
    if std::env::args().nth(1).as_deref() == Some("--claude-status") {
        online::claude_status();
        return Ok(());
    }
    unsafe {
        let trial = store::Store::trial().is_some();
        let single = CreateMutexW(None, false, w!("NotchSingleInstance"))?;
        if GetLastError() == ERROR_ALREADY_EXISTS && !trial {
            return Ok(());
        }
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        // Also what dragging needs.
        let _ = windows::Win32::System::Ole::OleInitialize(None);
        let (tx, events) = mpsc::channel();
        let listen: Arc<AtomicBool> = Arc::default();
        voice::spawn(Tx(tx.clone()), listen.clone());
        if system::text_setting("SetUp").is_none() && !trial {
            setup::run(&events, &listen)?;
        }
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            lpszClassName: w!("NotchWindow"),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            ..Default::default()
        });
        let (view, hit) = make_windows()?;
        WAKE.store(view.0 as isize, Ordering::Relaxed);
        let shortcut = take_keys(view, 1, VK_N, &NOTCH_KEYS);
        let clip_shortcut = take_keys(view, 2, VK_C, &CLIP_KEYS);
        let fg = EVENT_SYSTEM_FOREGROUND;
        SetWinEventHook(fg, fg, None, Some(on_foreground), 0, 0, WINEVENT_OUTOFCONTEXT);

        let (commands, command_rx) = mpsc::channel();
        let mut app = new_app((view, hit), Tx(tx.clone()), commands, listen, (shortcut, clip_shortcut), system::setting("Clips") && !trial)?;
        app.mic_shortcut = take_keys(view, 4, VK_M, &MIC_KEYS);
        app.read_shortcut = take_keys(view, READ_ID, VK_T, &READ_KEYS);
        app.keys_settle = Some(Instant::now() + Duration::from_secs(10));
        media::spawn(Tx(tx.clone()), command_rx);
        inuse::spawn(Tx(tx.clone()));
        std::thread::spawn(cut::tidy);
        sound::watch_volume(Tx(tx.clone()));
        app.update_voice();
        app.follow_copies();
        app.follow_shelf();
        app.keep_company();
        shelf::accept(hit);
        let screens = chosen_screens(&screen_choice(), &system::screens());
        if screens.len() > 1 {
            app.arrange(&screens)?;
        }
        messages::ON.store(system::setting("Messages") && !trial, Ordering::Relaxed);
        messages::ONLY_HERE.store(system::setting("MessageOnlyHere"), Ordering::Relaxed);
        messages::SOUND.store(system::setting("MessageSound"), Ordering::Relaxed);
        messages::spawn(Tx(tx.clone()));
        agents::spawn(Tx(tx.clone()));
        downloads::spawn(Tx(tx.clone()));
        if !trial {
            // Also puts the settings right when Notch.exe has moved.
            ask::ALL.into_iter().filter(|w| w.wanted()).for_each(|w| _ = w.set(true));
            ask::serve(Tx(tx.clone()));
            update::spawn(Tx(tx.clone()));
            if update::just_updated() {
                app.queue.push_back((format!("Freshly updated  \u{B7}  {}", update::VERSION), Kind::Good));
            }
        }
        battery::spawn(Tx(tx));
        if switch::wanted() {
            switch::start();
        }
        if spot::wanted() {
            spot::start();
        }
        events::watch();
        if bar::wanted() {
            bar::start();
        } else if !trial && taskbar::left_behind() {
            taskbar::bring_back(HWND::default());
        }

        let (mut frame, mut second) = (Instant::now(), Instant::now());
        let mut typing = Instant::now();
        let mut dirty = true;
        let mut msg = MSG::default();
        loop {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    switch::stop();
                    spot::stop();
                    bar::stop();
                    if !trial {
                        quiet::end();
                    }
                    taskbar::end_guard();
                    // The next one wants the same keys.
                    [1, 2, 3, 4, READ_ID].into_iter().for_each(|id| _ = UnregisterHotKey(Some(view), id));
                    // Only one Notch may run, and this one is as good as gone.
                    let _ = CloseHandle(single);
                    update::start_new();
                    return Ok(());
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            // Every window hears of new screens; once is enough.
            let mut display = false;
            for (window, i) in INPUT.with(|q| std::mem::take(&mut *q.borrow_mut())) {
                if matches!(i, Input::Display) { display = true } else { app.take(window, i) }
                dirty = true;
            }
            if display {
                app.input(Input::Display);
            }
            while let Ok(e) = events.try_recv() {
                app.event(e);
                dirty = true;
            }
            let may_type = app.may_type();
            if may_type && typing.elapsed() >= Duration::from_millis(180) {
                typing = Instant::now();
                let p = taskbar::pointer().0;
                dirty |= app.notice_typing((p.x, p.y), system::last_input(), typing);
            }
            if second.elapsed() >= Duration::from_secs(1) {
                second = Instant::now();
                app.check_game(false);
                app.settle_keys(second);
                app.check_wallpaper();
                dirty |= app.on_each(App::check_cover);
                dirty |= app.check_battery(battery::laptop());
                dirty |= app.greet_headset(second);
                dirty |= app.kuppo_thinks();
                app.keep_company();
                bar::FOCUS.store(app.panel.store.focus.timer.is_some(), Ordering::Relaxed);
                for text in app.panel.tick() {
                    app.queue.push_back((text, Kind::Good));
                    sound::chime();
                    dirty = true;
                }
                dirty |= app.remind();
                // Seconds are counting on screen.
                dirty |= app.at.open || app.panel.badge().is_some();
                let t = system::time_text();
                if t != app.time {
                    app.time = t;
                    app.date = system::date_text();
                    dirty = true;
                }
            }
            dirty |= app.on_each(App::watch_edge);
            dirty |= app.on_each(App::watch_rest);
            let dt = frame.elapsed().as_secs_f32().min(1. / 30.);
            frame = Instant::now();
            app.step_hold(taskbar::pointer().0, frame);
            let moving = app.step(dt);
            // Music bars or progress are on screen.
            let live = app.playing() && app.on_each(|a| a.at.open || !(a.at.game || a.tucked()));
            // Really gone while hidden, so it can't cost the game anything.
            app.on_each(|a| {
                let show = !a.hidden() || a.at.h.x > 1.;
                if show != a.at.shown {
                    a.at.shown = show;
                    let _ = ShowWindow(a.at.view, if show { SW_SHOWNOACTIVATE } else { SW_HIDE });
                }
                false
            });
            if (moving || dirty || live) && app.draw().is_err() {
                // A driver reset invalidates everything on the GPU; start over.
                std::thread::sleep(Duration::from_millis(500));
                let _ = app.rebuild();
            }
            dirty = false;
            // Drawing may have set something new in motion.
            if !moving && !app.panel.moving() {
                MsgWaitForMultipleObjects(None, false, if app.hold.is_some() { 12 } else if live { 28 } else if app.card.says() { 200 } else if app.rests() { 50 } else if app.places().any(|p| p.covered && !p.game) || app.volume.is_some() { 100 } else if may_type { 200 } else { 1000 }, QS_ALLINPUT);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(level: u8, charging: bool) -> Battery {
        Battery { level, charging }
    }

    #[test]
    fn low_battery_warns_once_per_mark() {
        assert!(crossed_low(Some(b(21, false)), b(20, false)));
        assert!(!crossed_low(Some(b(20, false)), b(19, false)));
        assert!(crossed_low(Some(b(11, false)), b(10, false)));
        assert!(crossed_low(None, b(15, false)));
        assert!(!crossed_low(Some(b(21, false)), b(20, true)));
        assert!(!crossed_low(None, b(80, false)));
    }

    #[test]
    fn voice_waits_a_minute_after_a_clip() {
        let t = Instant::now();
        assert!(!cooling(None, t));
        assert!(cooling(Some(t), t + Duration::from_secs(59)));
        assert!(!cooling(Some(t), t + Duration::from_secs(60)));
    }

    /// Pictures for the README are drawn larger with `NOTCH_SHARP=2`.
    fn sharp() -> f32 {
        std::env::var("NOTCH_SHARP").ok().and_then(|s| s.parse().ok()).unwrap_or(1.)
    }
    impl App {
        fn hit_shows(&self) -> bool {
            self.at.hit_rect != RECT::default()
        }
    }
    fn test_app() -> (App, mpsc::Receiver<Command>) {
        system::use_com();
        let win = || unsafe { CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP, w!("STATIC"), w!(""), WS_POPUP, 0, 0, 10, 10, None, None, None, None).unwrap() };
        let (view, hit) = (win(), win());
        let (tx, _) = mpsc::channel();
        let (commands, told) = mpsc::channel();
        let mut a = new_app((view, hit), Tx(tx), commands, Arc::default(), (NOTCH_KEYS[0], CLIP_KEYS[0]), false).unwrap();
        // One pixel per unit, whatever screen this runs on, and nothing of the user's.
        a.at.r.release();
        a.at.r = new_renderer(view, sharp()).unwrap();
        (a.at.scale, a.at.game, a.at.covered, a.has_kuppo) = (1., false, false, false);
        a.points = true;
        a.panel = Panel::new(std::env::temp_dir().join("notch-test-none.json"), None);
        (a.time, a.date) = ("1:21 PM".into(), "Thursday, December 24".into());
        (a.accent, a.wall) = ([1.0, 0.62, 0.48], [1.0, 0.62, 0.48]);
        (a, told)
    }
    fn song(position: f64) -> Track {
        Track { title: "Northbound".into(), artist: "Example Artist".into(), playing: true, position, length: 200., seeks: true, at: Instant::now() }
    }
    fn settle(a: &mut App) {
        for _ in 0..240 {
            a.step(1. / 60.);
        }
    }
    fn save(a: &App, name: &str) {
        a.paint().unwrap();
        let px = a.at.r.pixels((470. * sharp()) as u32, (640. * sharp()) as u32).unwrap();
        if let Some(d) = std::env::var_os("NOTCH_PICTURES") {
            std::fs::write(std::path::PathBuf::from(d).join(format!("notch-{name}.raw")), px).unwrap();
        }
    }

    #[test]
    fn mutes_with_keys_that_are_free() {
        assert_eq!(first_free(&MIC_KEYS, |_| true), "Ctrl+Alt+M");
        assert_eq!(first_free(&MIC_KEYS, |more| more == MOD_SHIFT), "Ctrl+Alt+Shift+M");
        assert_eq!(first_free(&MIC_KEYS, |_| false), "");
    }

    #[test]
    fn greets_the_headset() {
        let (mut a, _told) = test_app();
        settle(&mut a);
        let (t, s) = (a.greet_after, Duration::from_secs);
        let full = Some(Slot::Battery(b(80, false)));
        let meet = |a: &mut App, new, at| {
            a.meet_headset(new, at);
            a.headset = new;
            a.greet_headset(at)
        };
        // What is there from the start is no news.
        assert!(!meet(&mut a, full, t - s(30)) && a.greets.is_none());
        assert!(!meet(&mut a, None, t) && !meet(&mut a, Some(Slot::Connected), t + s(10)));
        // It waits for the battery, and says it once.
        assert!(meet(&mut a, full, t + s(12)) && !a.greet_headset(t + s(13)));
        assert!(!meet(&mut a, None, t + s(20)) && !meet(&mut a, full, t + s(25)) && a.greets.is_none());
        // A dongle that is always there, with the headset switched on later.
        assert!(!meet(&mut a, Some(Slot::Connected), t + s(200)) && meet(&mut a, full, t + s(300)));
        // One that never tells its battery.
        assert!(!meet(&mut a, None, t + s(400)) && !meet(&mut a, Some(Slot::Connected), t + s(500)));
        assert!(!a.greet_headset(t + s(505)) && a.greet_headset(t + s(509)));
        a.queue.truncate(1);
        a.headset = full;
        settle(&mut a);
        assert!(a.alert.as_ref().is_some_and(|a| a.kind == Kind::Headset) && a.at.h.x > 50.);
        save(&a, "headset");
        (a.has_kuppo, a.headset) = (true, Some(Slot::Connected));
        settle(&mut a);
        save(&a, "headset-kuppo");
    }

    #[test]
    fn tells_what_was_read() {
        let (mut a, _told) = test_app();
        settle(&mut a);
        a.event(Event::Read(reader::Told::Text("two words".into())));
        assert!(a.queue.pop_front().is_some_and(|q| q.0.ends_with("2 words") && q.1 == Kind::Good));
        a.event(Event::Read(reader::Told::Nothing));
        assert!(a.queue.pop_front().is_some_and(|q| q.1 == Kind::Warning));
        a.event(Event::Read(reader::Told::Code("https://kuppo.devcriss.com/start".into())));
        settle(&mut a);
        let m = a.message.clone().unwrap();
        assert!(a.tells_message() && m.title == "Copied: kuppo.devcriss.com" && m.buttons.len() == 1);
        save(&a, "code");
    }

    #[test]
    fn gets_its_keys_back_after_an_update() {
        // No keyboard has F24, so nobody misses it meanwhile.
        const KEYS: Keys = ["usual", "with Shift"];
        let ((old, _a), (new, _b)) = (test_app(), test_app());
        assert_eq!(take_keys(old.base, 50, VK_F24, &KEYS), "usual");
        let mut now = take_keys(new.base, 50, VK_F24, &KEYS);
        assert_eq!(now, "with Shift");
        better_keys(new.base, 50, VK_F24, &KEYS, &mut now);
        assert_eq!(now, "with Shift");
        unsafe { UnregisterHotKey(Some(old.base), 50).unwrap() };
        better_keys(new.base, 50, VK_F24, &KEYS, &mut now);
        assert_eq!(now, "usual");
        // Those with Shift were let go.
        unsafe {
            RegisterHotKey(Some(old.base), 50, MOD_CONTROL | MOD_ALT | MOD_SHIFT, VK_F24.0 as u32).unwrap();
            let _ = UnregisterHotKey(Some(old.base), 50);
            let _ = UnregisterHotKey(Some(new.base), 50);
        }
    }

    #[test]
    fn opens_when_pointed_at() {
        let (mut a, _told) = test_app();
        settle(&mut a);
        let t = Instant::now();
        let at = |ms: u64| t + Duration::from_millis(ms);
        // Passing by does nothing, and neither does a window being dragged there.
        assert!(!a.rest(true, false, at(0)) && !a.rest(true, false, at(200)) && !a.rest(false, false, at(250)));
        assert!(!a.rest(true, false, at(300)) && !a.rest(true, true, at(400)) && !a.rest(true, false, at(2000)) && !a.at.open);
        a.rest(false, false, at(2100));
        assert!(!a.rest(true, false, at(2200)) && a.rest(true, false, at(2500)) && a.at.open);
        // The click that was meant to open it hits nothing.
        a.at.rest.opened = Some(Instant::now());
        a.input(Input::Click(190, 200));
        assert!(a.at.open);
        // A short way out is forgiven.
        assert!(!a.rest(false, false, at(3000)) && !a.rest(true, false, at(3300)) && !a.rest(false, false, at(3600)));
        assert!(a.rest(false, false, at(4200)) && !a.at.open);
        // Closed by hand it stays closed until the pointer has left; opened by hand it stays open.
        a.set_open(true);
        assert!(!a.rest(false, false, at(5000)) && !a.rest(false, false, at(9000)) && a.at.open);
        a.set_open(false);
        assert!(!a.rest(true, false, at(9100)) && !a.rest(true, false, at(9900)) && !a.at.open);
    }

    #[test]
    fn downloads_show_in_the_notch() {
        let (mut a, _told) = test_app();
        settle(&mut a);
        let plain = a.at.w.x;
        a.event(Event::Download(downloads::News::Running(Some(34_000_000))));
        settle(&mut a);
        assert!(a.badge().as_deref() == Some("34 MB") && a.at.w.x > plain);
        save(&a, "download");
        a.has_kuppo = true;
        settle(&mut a);
        save(&a, "download-kuppo");
        a.track = Some(song(30.));
        settle(&mut a);
        save(&a, "download-music");
        (a.track, a.has_kuppo) = (None, false);
        a.event(Event::Download(downloads::News::Running(None)));
        a.event(Event::Download(downloads::News::Done("C:\\none\\Quarterly report with a rather long name 2026.pdf".into(), 34_000_000)));
        settle(&mut a);
        assert!(a.badge().is_none() && a.tells_message() && a.message.as_ref().is_some_and(|m| m.buttons.len() == 2));
        save(&a, "download-done");
    }

    #[test]
    fn codes_and_meetings_have_buttons() {
        let (mut a, _told) = test_app();
        a.has_kuppo = true;
        let code = messages::Button { label: "Copy 482913".into(), press: messages::Press::CopyCode("482913".into()) };
        a.show_message(messages::Message { app: "Mail".into(), title: "Example Bank".into(), text: "Your verification code is 482913. It works for ten minutes.".into(), count: 1, buttons: vec![code], ..Default::default() }, Instant::now());
        settle(&mut a);
        save(&a, "code");
        let start = store::now() + 60;
        a.alert = None;
        events::soon(vec![events::Event { id: "meeting".into(), title: "Standup".into(), start, end: start + 900, remind: Some(1), join: Some("https://meet.google.com/abc-defg-hij".into()), ..Default::default() }]);
        assert!(a.remind());
        settle(&mut a);
        let m = a.message.as_ref().unwrap();
        assert!(m.title == "Standup" && m.buttons == [messages::join("https://meet.google.com/abc-defg-hij".into())]);
        assert!(a.alert.as_ref().unwrap().until > Instant::now() + Duration::from_secs(40));
        save(&a, "meeting");
    }
    #[test]
    fn shows_who_listens() {
        let (mut a, _told) = test_app();
        let u = |app: &str, mic, cam| inuse::Use { app: app.into(), mic, cam };
        settle(&mut a);
        let plain = a.at.w.x;
        a.light = true;
        a.event(Event::InUse(vec![u("Discord", true, false)], false));
        settle(&mut a);
        assert!(a.at.w.x == plain + LIGHT && a.at.f_light == 1.);
        assert_eq!(a.use_words(), ("Discord  \u{B7}  microphone on".into(), "Mute"));
        save(&a, "mic-dot");
        a.has_kuppo = true;
        a.track = Some(song(30.));
        settle(&mut a);
        save(&a, "mic-dot-music");
        (a.track, a.has_kuppo) = (None, false);
        a.at.game = true;
        settle(&mut a);
        save(&a, "mic-dot-game");
        a.at.game = false;
        a.set_open(true);
        settle(&mut a);
        save(&a, "mic-open");
        let y = a.panel_top() + a.panel.height() + STATUS + 8.;
        assert!(a.at.f_light == 0. && a.on_mute((300., y)) && !a.on_mute((100., y)));
        a.event(Event::InUse(vec![u("Camera", false, true), u("Discord", true, true)], true));
        assert_eq!(a.use_words(), ("Camera and 1 more  \u{B7}  camera on".into(), "Unmute"));
        assert_eq!(a.use_colour(), GREEN);
        settle(&mut a);
        save(&a, "mic-open-camera");
        a.event(Event::InUse(vec![], true));
        assert!(a.use_words().0 == "The microphone is muted" && a.use_colour() == RED);
        a.set_open(false);
        a.event(Event::MicMuted(Some(true)));
        settle(&mut a);
        assert!(a.alert.is_some() && a.at.f_light == 0.);
        a.alert = None;
        settle(&mut a);
        save(&a, "mic-muted");
        a.event(Event::InUse(vec![u("Discord", true, false)], false));
        // Switched off, only a muted microphone still shows.
        a.light = false;
        settle(&mut a);
        assert_eq!(a.at.w.x, plain);
    }

    #[test]
    fn clips_are_offered_and_cut() {
        let (mut a, _told) = test_app();
        let clip = |n: &str| record::Saved { path: n.into(), secs: 58, face: None };
        a.event(Event::Clip(Some(clip("C:\\none\\Clip 1.mp4"))));
        settle(&mut a);
        assert!(a.tells_message() && a.message.as_ref().is_some_and(|m| m.buttons.len() == 2 && m.title.ends_with("0:58")));
        save(&a, "clip-saved");
        // The second in a row takes its place.
        a.event(Event::Clip(Some(clip("C:\\none\\Clip 2.mp4"))));
        settle(&mut a);
        assert!(a.tells_message() && a.messages.is_empty());
        assert_eq!(a.message.as_ref().unwrap().buttons[0].press, messages::Press::Cut("C:\\none\\Clip 2.mp4".into()));
        a.alert.as_mut().unwrap().since = Instant::now() - Duration::from_secs(1);
        let b = a.asks.as_ref().unwrap().1[0];
        a.input(Input::Click(b.x as i32 + 5, b.y as i32 + 5));
        assert!(a.at.open && a.trim.is_some());
        let card = trim::tests::card(&mut |name, p| a.at.r.add_picture(name, &p.px, p.size));
        a.trim = Some(card);
        settle(&mut a);
        assert_eq!((a.at.w.x, a.at.h.x), (380., trim::TALL));
        save(&a, "trim");
        // Pulls the left end to the middle.
        a.input(Input::Click(24, 240));
        a.input(Input::Move(60, 240));
        a.input(Input::Move(183, 240));
        settle(&mut a);
        save(&a, "trim-pull");
        assert!(a.trim.as_ref().unwrap().grab == Some(trim::Part::From) && a.trim.as_ref().unwrap().ready().is_none());
        a.input(Input::Release);
        assert!(a.trim.as_ref().unwrap().grab.is_none() && a.at.open);
        a.at.hover = None;
        a.input(Input::Click(250, 312));
        save(&a, "trim-fit");
        // What it says about an older card goes nowhere.
        a.event(Event::Trim(0, trim::Told::Failed(None)));
        a.input(Input::Key(Key::Escape));
        settle(&mut a);
        assert!(!a.at.open && a.trim.is_none() && a.at.f_trim < 0.01);
        // During a game it waits, and only the last of several is offered.
        (a.alert, a.at.game, a.hides) = (None, true, true);
        a.messages.clear();
        a.event(Event::Clip(Some(clip("3.mp4"))));
        a.event(Event::Clip(Some(clip("4.mp4"))));
        settle(&mut a);
        assert!(!a.tells_message() && a.messages.len() == 1 && a.messages[0].count == 2);
        a.at.game = false;
        settle(&mut a);
        assert!(a.tells_message());
    }

    #[test]
    fn does_what_the_search_says() {
        use orders::Order::*;
        let (mut a, _told) = test_app();
        a.panel = Panel::new(std::env::temp_dir().join("notch-test-orders").join("widgets.json"), None);
        a.obey(Timer(600));
        assert!(a.panel.store.timer.is_some_and(|t| t.length == 600) && a.queue.back().is_some_and(|q| q.0.ends_with("10:00")));
        a.obey(StopTimer);
        a.obey(Focus);
        assert!(a.panel.store.timer.is_none() && a.panel.store.focus.timer.is_some());
        (0..6).for_each(|i| a.obey(Todo(format!("thing {i}"))));
        assert!(a.panel.store.todos.len() == 5 && a.queue.back().is_some_and(|q| q.1 == Kind::Warning));
        a.obey(Note("one".into()));
        a.obey(Note("two".into()));
        assert_eq!(a.panel.store.notes, "one\ntwo");
        a.obey(Note("x".repeat(2000)));
        assert_eq!(a.panel.store.notes, "one\ntwo");
        std::fs::remove_dir_all(std::env::temp_dir().join("notch-test-orders")).unwrap();
    }

    #[test]
    fn laptop_battery_shows_and_warns() {
        let (mut a, _told) = test_app();
        (a.laptop, a.headset, a.mouse) = (Some(b(87, false)), Some(Slot::Battery(b(64, false))), Some(Slot::Battery(b(12, false))));
        a.set_open(true);
        settle(&mut a);
        save(&a, "battery");
        // The widest it gets, next to the clock.
        a.track = Some(song(20.));
        (a.time, a.laptop, a.headset, a.mouse) = ("12:58 PM".into(), Some(b(100, true)), Some(Slot::Connected), Some(Slot::Connected));
        settle(&mut a);
        save(&a, "battery-wide");
        a.set_open(false);
        a.laptop = Some(b(21, false));
        a.queue.clear();
        assert!(a.check_battery(Some(b(20, false))) && a.queue[0].0.starts_with("Laptop battery low"));
        assert!(!a.check_battery(Some(b(20, false))) && a.queue.len() == 1);
        // A PC without a battery.
        assert!(a.check_battery(None) && a.queue.len() == 1);
    }

    #[test]
    fn screens_are_chosen() {
        let r = |left, right| RECT { left, top: 0, right, bottom: 1080 };
        let all = [r(0, 1920), r(-1280, 0), r(1920, 4480)];
        assert_eq!(chosen_screens("", &all), [all[0]]);
        assert_eq!(chosen_screens("0", &all), [all[0]]);
        assert_eq!(chosen_screens("2", &all), [all[2]]);
        assert_eq!(chosen_screens(EVERY, &all), all);
        // Unplugged: back to the main one.
        assert_eq!(chosen_screens("2", &all[..2]), [all[0]]);
        assert_eq!(chosen_screens(EVERY, &all[..1]), [all[0]]);
        let real = system::screens();
        assert!((real[0].left, real[0].top) == (0, 0));
    }

    /// Two notches, on made-up screens that lie side by side on whatever screen this runs on.
    #[test]
    fn a_card_over_games() {
        let (mut a, told) = test_app();
        // Made-up ones instead of what plays on this PC, so nothing here changes Windows' volume.
        let fake = |a: &mut App, both| {
            let (card, told) = play::tests::card(both);
            a.card = card;
            told
        };
        (a.has_card, a.hides, a.has_kuppo, a.button) = (true, true, true, 4);
        a.track = Some(song(70.));
        a.game_button(true);
        assert!(a.hold.is_none() && !a.carded(), "only over a game");
        a.at.game = true;
        settle(&mut a);
        assert!(a.hidden() && a.at.h.x == 0.);
        // A click of the wheel is for the game, and so is moving with it held.
        let (p, t) = (POINT { x: 300, y: 300 }, Instant::now());
        let held = |a: &mut App, to: POINT, ms| {
            a.hold = Some((t, p));
            a.step_hold(to, t + Duration::from_millis(ms));
        };
        a.game_button(true);
        assert!(a.hold.is_some());
        a.game_button(false);
        assert!(a.hold.is_none() && !a.carded());
        held(&mut a, POINT { x: 340, y: 300 }, 600);
        assert!(a.hold.is_none() && !a.carded());
        held(&mut a, p, 100);
        assert!(a.hold.is_some() && !a.carded());
        (a.at.card, a.hold) = (true, None);
        let sliders = fake(&mut a, true);
        settle(&mut a);
        assert!(!a.at.open && (a.at.w.x, a.at.h.x) == (400., 216.) && a.at.spot.2 > 0.9 && a.hit_shows());
        save(&a, "game-card");
        a.input(Input::Click(317, 39));
        assert!(matches!(told.try_recv(), Ok(Command::Toggle)) && a.track.as_ref().is_some_and(|t| !t.playing));
        // Pulls the game down and lets go outside.
        a.input(Input::Click(220, 90));
        a.input(Input::Move(174, 300));
        a.input(Input::Release);
        assert!((a.card.rows[play::GAME].as_ref().unwrap().volume - 0.248).abs() < 0.01 && a.card.grab.is_none());
        assert!(sliders.try_iter().count() == 2);
        a.input(Input::Move(230, 126));
        a.input(Input::Wheel(-2.));
        assert!((a.card.rows[play::DISCORD].as_ref().unwrap().volume - 0.7).abs() < 0.01);
        // News doesn't take its place, and a clip is told on its button.
        a.queue.push_back(("Hello".into(), Kind::Warning));
        a.mic_muted = true;
        a.card.clip(play::Clip::Saved);
        settle(&mut a);
        assert!(a.alert.is_none() && a.at.h.x == 216.);
        save(&a, "game-card-used");
        a.queue.clear();
        (a.mic_muted, a.has_kuppo, a.track) = (false, false, None);
        a.at.hover = None;
        let _sliders = fake(&mut a, false);
        settle(&mut a);
        save(&a, "game-card-empty");
        a.turn_card();
        settle(&mut a);
        assert!(!a.carded() && a.at.h.x == 0. && !a.hit_shows());
        // Opening the notch itself takes its place.
        a.at.card = true;
        a.set_open(true);
        assert!(!a.carded() && a.at.open);
    }

    #[test]
    fn a_notch_on_every_screen() {
        let (mut a, _told) = test_app();
        let class = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: unsafe { GetModuleHandleW(None) }.unwrap().into(), lpszClassName: w!("NotchWindow"), ..Default::default() };
        unsafe { RegisterClassW(&class) };
        let screens = [RECT { left: 0, top: 0, right: 700, bottom: 700 }, RECT { left: 700, top: 0, right: 1400, bottom: 700 }];
        a.arrange(&screens).unwrap();
        // Neither a game nor a browser on the PC this runs on matters here.
        let calm = |a: &mut App| each(&mut a.at, &mut a.others).for_each(|p| (p.game, p.covered) = (false, false));
        calm(&mut a);
        settle(&mut a);
        assert!(a.others.len() == 1 && a.others[0].origin.0 - a.at.origin.0 == 700);
        assert!(a.others[0].w.x == a.at.w.x && a.others[0].h.x == a.at.h.x && a.others[0].hit_rect.left > a.at.hit_rect.left);
        a.draw().unwrap();
        // It opens where it is clicked, and only there.
        let (first, second) = (a.at.hit.0 as isize, a.others[0].hit.0 as isize);
        a.take(second, Input::Click(20, 10));
        settle(&mut a);
        assert!(a.at.open && a.at.hit.0 as isize == second && a.at.h.x > 100. && !a.others[0].open && a.others[0].h.x < 40.);
        a.draw().unwrap();
        // The pointer passing the closed one takes nothing away from the open one.
        a.take(first, Input::Move(20, 10));
        a.take(first, Input::Leave);
        assert!(a.at.open && a.at.hit.0 as isize == second);
        a.take(first, Input::Click(20, 10));
        settle(&mut a);
        assert!(a.at.open && a.at.hit.0 as isize == first && !a.others[0].open && a.others[0].h.x < 40.);
        a.set_open(false);
        // News shows on both.
        a.queue.push_back(("Hello".into(), Kind::Warning));
        settle(&mut a);
        assert!(a.places().all(|p| p.w.x == 290.));
        a.alert = None;
        // A game hides only the one on its screen.
        (a.hides, a.at.game) = (true, true);
        settle(&mut a);
        assert!(a.at.h.x == 0. && a.others[0].h.x > 20. && !a.all_hidden());
        // Unplugged while it was open there: the first is left, closed.
        calm(&mut a);
        a.take(second, Input::Click(20, 10));
        a.arrange(&screens[..1]).unwrap();
        settle(&mut a);
        assert!(a.others.is_empty() && !a.at.open && a.at.hit.0 as isize == first && a.at.view == a.base);
        assert!(!unsafe { IsWindow(Some(HWND(second as _))) }.as_bool());
        a.draw().unwrap();
    }

    #[test]
    fn tells_of_a_new_version() {
        let (mut a, _told) = test_app();
        a.has_kuppo = true;
        let v = serde_json::json!({"tag_name": "v99.0.0", "assets": [{"name": "Notch.exe", "digest": format!("sha256:{}", "a".repeat(64)), "browser_download_url": "https://github.com/jughead-z/kuppo-notch/releases/download/v99.0.0/Notch.exe"}]});
        a.event(Event::Update(update::News::Out(update::newer(&v, update::VERSION).unwrap())));
        settle(&mut a);
        assert!(a.tells_message() && a.asks.is_some());
        save(&a, "update");
    }

    #[test]
    fn reminders_show_in_the_notch() {
        let (mut a, _told) = test_app();
        settle(&mut a);
        let start = store::now() + 600;
        events::soon(vec![events::Event { id: "test".into(), title: "Dinner with Sam".into(), start, end: start + 3600, remind: Some(10), ..Default::default() }]);
        assert!(a.remind() && !a.remind());
        assert!(a.messages.len() == 1 && a.messages[0].text.starts_with("In 10 min"));
        settle(&mut a);
        assert!(a.tells_message() && a.message.as_ref().is_some_and(|m| m.open == REMINDER));
        save(&a, "reminder");
    }

    #[test]
    fn kuppo_types_and_dresses() {
        let (mut a, _told) = test_app();
        a.has_kuppo = true;
        settle(&mut a);
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        // Slow typing, with checks between the keys that see nothing new, and a mouse that shakes.
        assert!(!a.notice_typing((5, 5), 10, at(0)) && !a.notice_typing((5, 5), 20, at(200)) && !a.notice_typing((5, 5), 20, at(400)));
        assert!(!a.notice_typing((6, 5), 30, at(600)) && !a.notice_typing((6, 5), 30, at(800)) && a.notice_typing((5, 5), 40, at(1000)));
        // Then every key keeps him going.
        assert!(a.notice_typing((5, 5), 50, at(1200)));
        // A click without moving is no typing, and neither is moving.
        a.kuppo = kuppo::Kuppo::new();
        a.presses.clear();
        assert!(!a.notice_typing((5, 5), 60, at(9000)) && !a.notice_typing((5, 5), 70, at(9200)) && !a.notice_typing((5, 5), 70, at(9400)));
        assert!((0..9).all(|i| !a.notice_typing((50 + i * 9, 5), 80 + i as u32, at(9600 + i as u64 * 200))));
        a.kuppo.types();
        (0..40).for_each(|_| _ = a.step(1. / 60.));
        save(&a, "kuppo-types");
        for h in &hats::ALL[1..] {
            a.panel.store.together.wears = *h;
            a.kuppo = kuppo::Kuppo::new();
            a.keep_company();
            settle(&mut a);
            save(&a, &format!("hat-{h:?}"));
        }
    }

    #[test]
    fn sings_along() {
        let (mut a, _told) = test_app();
        a.has_kuppo = true;
        a.track = Some(song(20.));
        settle(&mut a);
        let words = |s: &str| lyrics::Song::Words(vec![lyrics::Line { at: 15., text: s.into() }, lyrics::Line { at: 60., text: String::new() }]);
        a.wave.iter_mut().for_each(|w| *w = 0.6);
        a.panel.lyrics.found = words("Dancing under paper stars tonight");
        settle(&mut a);
        assert!(a.at.w.x > 250. && a.at.f_words > 0.99 && a.at.f_name < 0.01);
        a.kuppo.sings = 0.7;
        save(&a, "sings");
        a.panel.lyrics.found = words("A line so long that it can't possibly fit into the notch and has to move along with the song");
        a.track = Some(song(35.));
        settle(&mut a);
        assert!(a.at.w.x < 400.);
        a.kuppo.sings = 0.3;
        save(&a, "sings-long");
        // Only instruments: just the clock, as the words will be back.
        a.track = Some(song(70.));
        settle(&mut a);
        assert!(a.at.f_words == 0. && a.at.f_name == 0. && a.song_name().is_none());
        save(&a, "sings-pause");
    }

    #[test]
    fn names_the_song_without_lyrics() {
        let (mut a, _told) = test_app();
        let file = std::env::temp_dir().join(format!("notch-test-name-{}.json", std::process::id()));
        a.panel = Panel::new(file.clone(), None);
        a.has_kuppo = true;
        a.track = Some(song(20.));
        // Switched off, or none found for this song.
        for found in [lyrics::Song::Off, lyrics::Song::Nothing] {
            a.panel.lyrics.found = found;
            settle(&mut a);
            assert!(a.song_name() == Some("Northbound") && a.at.f_name > 0.99);
        }
        save(&a, "song-name");
        a.panel.lyrics.found = lyrics::Song::Looking;
        assert!(a.song_name().is_none());
        a.track.as_mut().unwrap().length = 0.;
        assert!(a.song_name().is_some());
        a.track = Some(Track { title: "A title so long that it can't possibly fit into the notch (Official Video)".into(), ..song(20.) });
        a.panel.lyrics.found = lyrics::Song::Off;
        settle(&mut a);
        assert!(a.at.w.x < 310.);
        save(&a, "song-name-long");
        // A timer is more urgent, and nothing plays while paused.
        a.panel.act(panel::Act::TimerStart(300));
        assert!(a.song_name().is_none());
        a.panel.act(panel::Act::TimerStop);
        a.track = Some(Track { playing: false, ..song(20.) });
        assert!(a.song_name().is_none());
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn only_the_basics() {
        let (mut a, _told) = test_app();
        let file = std::env::temp_dir().join(format!("notch-test-basics-{}.json", std::process::id()));
        a.panel = Panel::new(file.clone(), None);
        a.headset = Some(Slot::Battery(battery::Battery { level: 80, charging: false }));
        a.mouse = Some(Slot::Battery(battery::Battery { level: 64, charging: false }));
        a.panel.act(panel::Act::Basics);
        a.set_open(true);
        a.panel.motion.still = true;
        settle(&mut a);
        save(&a, "basics");
        a.track = Some(song(70.));
        settle(&mut a);
        save(&a, "basics-music");
        a.panel.act(panel::Act::Show(panel::Page::Home));
        settle(&mut a);
        let big = Player::sized(1.);
        assert!((a.at.h.x - big.top - STATUS).abs() < 0.5 && big.top > PLAYER_TOP && a.at.f_big > 0.99);
        // What is bigger is also clicked where it is.
        assert!(a.button_at(big.button(1)) == Some(1) && a.button_at((190., 131.)).is_none());
        assert!(a.progress_at((190., big.progress)).is_some() && a.progress_at((190., 97.)).is_none());
        save(&a, "nothing-but-music");
        // The gear is still there to bring them back.
        a.input(Input::Click(349, big.top as i32 + 17));
        settle(&mut a);
        assert!(a.at.h.x > 400. && a.at.f_big < 0.01 && a.button_at((190., 131.)) == Some(1));
        save(&a, "choosing");
        let _ = std::fs::remove_file(file);
    }

    #[test]
    fn kuppo_holds_things() {
        let (mut a, _told) = test_app();
        a.has_kuppo = true;
        a.track = Some(song(20.));
        settle(&mut a);
        a.input(Input::Landing(true));
        settle(&mut a);
        assert!(a.at.w.x == LANDING.0 && a.at.f_land > 0.99);
        a.kuppo.look_at(300., 40.);
        settle(&mut a);
        save(&a, "landing");
        a.track = None;
        a.input(Input::Landing(false));
        a.input(Input::Dropped(vec![shelf::Thing::Text("https://example.com/party".into())]));
        (0..60).for_each(|_| _ = a.step(1. / 60.));
        assert!(a.alert.as_ref().is_some_and(|m| m.text.starts_with("Got it")) && a.panel.store.shelf.len() == 1);
        save(&a, "landed");
        a.alert = None;
        settle(&mut a);
        save(&a, "holding");
        // Nothing usable changes nothing.
        a.input(Input::Dropped(vec![]));
        assert!(a.queue.is_empty());
        // A pull is not a click: it only starts once the pointer has really moved.
        a.panel.grab = Some(panel::Act::Hold(0));
        a.grabbed_at = (50, 50);
        a.input(Input::Move(53, 52));
        assert!(a.panel.grab.is_some());
        a.panel.grab = None;
        let things = a.panel.grabbed(panel::Act::HoldAll);
        a.panel.taken(&things);
        a.follow_shelf();
        assert!(a.panel.store.shelf.is_empty() && !a.kuppo.holds);
        let _ = std::fs::remove_file(std::env::temp_dir().join("notch-test-none.json"));
    }

    #[test]
    fn volume_shows_for_a_moment() {
        let (mut a, _told) = test_app();
        settle(&mut a);
        assert_eq!(a.at.w.x, 92.);
        a.event(Event::Volume(0.4, false));
        a.event(Event::Volume(0.62, false));
        settle(&mut a);
        assert!(a.at.w.x == 216. && (a.volume_at - 0.62).abs() < 0.01);
        save(&a, "volume");
        a.event(Event::Volume(0.62, true));
        settle(&mut a);
        assert!(a.volume_at < 0.01);
        save(&a, "muted");
        // What there is to say goes first.
        a.queue.push_back(("Clip saved".into(), Kind::Good));
        settle(&mut a);
        assert!(!a.tells_volume() && a.at.w.x == 290.);
        (a.alert, a.volume) = (None, Some((0.5, false, Instant::now())));
        settle(&mut a);
        assert!(a.volume.is_none() && a.at.w.x == 92.);
        // Never over a game.
        a.at.game = true;
        a.event(Event::Volume(0.4, false));
        assert!(!a.tells_volume());
    }

    /// The film of Kuppo for the README, 25 pictures a second.
    #[test]
    fn kuppo_film() {
        let Some(dir) = std::env::var_os("NOTCH_FILM").map(std::path::PathBuf::from) else { return };
        let (mut a, _told) = test_app();
        a.has_kuppo = true;
        settle(&mut a);
        // A green chat icon, and a cover of our own.
        let side = taskbar::ICON as i32;
        let icon: Vec<u8> = (0..side * side)
            .flat_map(|i| {
                let (x, y) = ((i % side) as f32 + 0.5 - 32., (i / side) as f32 + 0.5 - 32.);
                let edge = (x.abs() - 17.).max(0.).hypot((y.abs() - 17.).max(0.)) - 14.;
                let bubble = ((x / 17.).hypot((y + 2.) / 14.) - 1.) * 15.;
                let tail = if y > 6. && y < 18. && x > -13. && x < -13. + (18. - y) * 0.8 { -1. } else { 1f32 };
                let (all, white) = ((0.5 - edge).clamp(0., 1.), (0.5 - bubble.min(tail)).clamp(0., 1.));
                [96., 190., 72.].map(|c| (lerp(c, 255., white) * all) as u8).into_iter().chain([(255. * all) as u8])
            })
            .collect();
        let cover: Vec<u8> = (0..160 * 160)
            .flat_map(|i| {
                let (x, y) = ((i % 160) as f32, (i / 160) as f32);
                let sun = (x - 80.).hypot(y - 70.) < 38.;
                let hill = y > 105. + 14. * (x / 26.).sin();
                if hill { [92, 44, 70, 255] } else if sun { [150, 214, 255, 255] } else { [(110. + y * 0.2) as u8, (100. + y * 0.3) as u8, 240, 255] }
            })
            .collect();
        a.at.r.set_cover(Some(&cover)).unwrap();
        let start = Instant::now();
        for i in 0..270u64 {
            let t = i as f32 / 25.;
            match i {
                35 => a.kuppo.poke(),
                70 => a.show_message(messages::Message { app: "Chat".into(), title: "Sam".into(), text: "Are you coming tonight? We start at nine".into(), icon: Some(icon.clone()), open: String::new(), count: 1, ..Default::default() }, Instant::now()),
                130 => (a.alert, a.track) = (None, Some(song(20.))),
                200 => {
                    a.track = None;
                    a.queue.push_back(("Mouse battery low  \u{B7}  12%".into(), Kind::Warning));
                }
                250 => a.alert = None,
                _ => {}
            }
            // His eyes: left, right, at you, then wherever something happens.
            match i {
                0..18 => a.kuppo.look_at(-80., 30.),
                18..34 => a.kuppo.look_at(120., 20.),
                70..130 => a.kuppo.look_at(120., 6.),
                _ => a.kuppo.look_at(0., 0.),
            }
            a.kuppo.think(start + Duration::from_millis(i * 40));
            a.wave = [2.1, 3.4, 2.7, 4.1].map(|f| if a.track.is_some() { 0.25 + 0.7 * (t * f * 2.).sin().abs() } else { 0. });
            (0..2).for_each(|_| _ = a.step(1. / 50.));
            a.paint().unwrap();
            let px = a.at.r.pixels((470. * sharp()) as u32, (70. * sharp()) as u32).unwrap();
            std::fs::write(dir.join(format!("{i:03}.raw")), px).unwrap();
        }
    }

    #[test]
    fn kuppo_lives_here() {
        let (mut a, _told) = test_app();
        a.has_kuppo = true;
        settle(&mut a);
        assert!(a.at.w.x == 118. && a.at.spot.2 == 1.);
        save(&a, "kuppo");
        a.queue.push_back(("Mouse battery low  \u{B7}  12%".into(), Kind::Warning));
        settle(&mut a);
        assert!(a.mood() == kuppo::Mood::Worried);
        save(&a, "kuppo-worried");
        a.alert = None;
        let px: Vec<u8> = [240, 110, 90, 255].repeat((taskbar::ICON * taskbar::ICON) as usize);
        a.show_message(messages::Message { app: "Chat".into(), title: "Sam".into(), text: "Are you coming tonight? We start at nine".into(), icon: Some(px), open: String::new(), count: 1, ..Default::default() }, Instant::now());
        a.kuppo.look_at(300., 10.);
        settle(&mut a);
        save(&a, "kuppo-message");
        a.alert = None;
        a.track = Some(song(20.));
        a.wave = [0.4, 0.95, 0.7, 0.3];
        settle(&mut a);
        assert!(a.song_name().is_some() && a.at.w.x > 82. + 70. + 26.);
        a.wave = [0.4, 0.95, 0.7, 0.3];
        save(&a, "kuppo-music");
        // The player needs the room when it is open; without music he is at home.
        a.set_open(true);
        settle(&mut a);
        assert_eq!(a.at.spot.2, 0.);
        a.track = None;
        a.kuppo.look_at(200., 60.);
        settle(&mut a);
        (a.accent, a.wall) = ([0.62, 0.64, 1.0], [0.62, 0.64, 1.0]);
        save(&a, "kuppo-open");
        a.input(Input::Click(40, 40));
        assert!(a.at.open && a.step(1. / 60.));
        (0..12).for_each(|_| _ = a.step(1. / 60.));
        save(&a, "kuppo-poked");
        a.set_open(false);
        a.at.game = true;
        settle(&mut a);
        assert_eq!(a.at.spot.2, 0.);
    }

    #[test]
    fn messages_come_and_go() {
        let (mut a, _told) = test_app();
        messages::ON.store(true, Ordering::Relaxed);
        let px: Vec<u8> = [240, 110, 90, 255].repeat((taskbar::ICON * taskbar::ICON) as usize);
        let m = |app: &str, title: &str, text: &str| messages::Message { app: app.into(), title: title.into(), text: text.into(), icon: (app == "Chat").then(|| px.clone()), open: String::new(), count: 1, ..Default::default() };
        settle(&mut a);
        a.event(Event::Message(m("Chat", "Sam", "Are you coming tonight? We start at nine")));
        a.step(1. / 60.);
        let left = a.alert.as_ref().unwrap().until - Instant::now();
        assert!(left <= SHOWS && left > SHOWS - Duration::from_secs(1));
        settle(&mut a);
        assert!(a.at.w.x == MESSAGE.0 && a.at.h.x == MESSAGE.1 && a.at.f_message > 0.99);
        save(&a, "message");
        // The next from the same app takes its place; another app waits its turn.
        a.event(Event::Message(m("Mail", "Ana Example", "")));
        a.event(Event::Message(m("Chat", "Sam", "Bring the snacks please, and do not forget the drinks this time")));
        assert!(a.message.as_ref().unwrap().count == 2 && a.messages.len() == 1);
        a.at.hover = Some((100., 20.));
        settle(&mut a);
        save(&a, "message-over");
        // A click that comes too soon wasn't meant for it.
        a.alert.as_mut().unwrap().since = Instant::now();
        a.input(Input::Click(345, 20));
        assert!(a.tells_message());
        a.alert.as_mut().unwrap().since = Instant::now() - Duration::from_secs(1);
        a.input(Input::Click(345, 20));
        assert!(!a.tells_message() && !a.at.open);
        a.at.hover = None;
        settle(&mut a);
        assert_eq!(a.message.as_ref().unwrap().app, "Mail");
        save(&a, "message-short");
        // A saved clip goes first, then the message is back.
        a.event(Event::Clip(None));
        settle(&mut a);
        assert!(!a.tells_message() && a.at.w.x == 290.);
        a.alert = None;
        settle(&mut a);
        assert!(a.tells_message());
        // Nothing during a game, everything afterwards.
        a.at.game = true;
        settle(&mut a);
        a.event(Event::Message(m("Mail", "Bo", "Hello")));
        settle(&mut a);
        assert!(a.alert.is_none());
        a.at.game = false;
        settle(&mut a);
        assert!(a.tells_message() && a.message.as_ref().unwrap().count == 2);
        // An open notch is left alone.
        a.alert = None;
        a.set_open(true);
        a.event(Event::Message(m("Mail", "Bo", "Hello")));
        settle(&mut a);
        assert!(a.alert.is_none() && a.messages.len() == 1);
        // The song's own notification says nothing new.
        a.messages.clear();
        a.track = Some(song(1.));
        a.event(Event::Message(m("Player", "Northbound", "Example Artist")));
        assert!(a.messages.is_empty());
    }

    #[test]
    fn questions_are_answered() {
        use messages::{Button, Press};
        let (mut a, _told) = test_app();
        messages::ON.store(true, Ordering::Relaxed);
        let q = |id: u64, text: &str, labels: &[&str]| messages::Message { app: "Claude".into(), title: "Run this command?".into(), text: text.into(), ask: id, whole: true, count: 1, buttons: labels.iter().enumerate().map(|(i, l)| Button { label: l.to_string(), press: Press::Answer(id, i) }).collect(), ..Default::default() };
        let late = |a: &mut App| a.alert.as_mut().unwrap().since = Instant::now() - Duration::from_secs(1);
        settle(&mut a);
        a.event(Event::Message(q(1, "npm run build && npm test", &["Allow", "Deny"])));
        settle(&mut a);
        let (_, places, tall) = a.asks.clone().unwrap();
        assert!(a.at.h.x == tall && tall > MESSAGE.1 && places.len() == 2 && places.iter().all(|r| r.x + r.w <= a.at.w.x && r.y + r.h < tall));
        save(&a, "ask");
        // Too soon, and between the buttons, nothing happens.
        let at = |r: &Rect| ((r.x + r.w / 2.) as i32, (r.y + r.h / 2.) as i32);
        let (x, y) = at(&places[0]);
        a.alert.as_mut().unwrap().since = Instant::now() - Duration::from_millis(500);
        a.input(Input::Click(x, y));
        assert!(a.tells_message());
        late(&mut a);
        a.input(Input::Click(10, y));
        assert!(a.tells_message());
        // Claude's own notification about it says nothing new.
        a.event(Event::Message(messages::Message { app: "Claude".into(), title: "Claude".into(), count: 1, ..Default::default() }));
        assert!(a.messages.is_empty());
        // The next question waits; the click answers the one that shows.
        a.event(Event::Message(q(2, "ls", &["Allow", "Deny"])));
        assert!(a.message.as_ref().unwrap().ask == 1 && a.messages.len() == 1);
        a.input(Input::Click(x, y));
        settle(&mut a);
        assert!(a.message.as_ref().unwrap().ask == 2);
        // Answered elsewhere.
        a.event(Event::Answered(2));
        assert!(!a.tells_message());
        // What doesn't fit can't be allowed, only denied.
        a.event(Event::Message(q(3, &"echo a very long command; ".repeat(40), &["Allow", "Deny"])));
        settle(&mut a);
        assert!(a.message.as_ref().unwrap().buttons.iter().all(|b| b.label == "Deny"));
        save(&a, "ask-long");
        a.event(Event::Answered(3));
        a.event(Event::Message(messages::Message { whole: false, title: "Claude asks".into(), ..q(4, "Which colour should the buttons in the calendar have?", &["Same as the album cover", "White", "A soft blue", "You choose"]) }));
        settle(&mut a);
        save(&a, "ask-options");
    }

    #[test]
    fn a_song_can_be_moved() {
        let (mut a, told) = test_app();
        a.track = Some(song(20.));
        a.wave = [0.4, 0.95, 0.7, 0.3];
        settle(&mut a);
        a.wave = [0.4, 0.95, 0.7, 0.3];
        save(&a, "wave");
        let track = a.track.take();
        a.set_open(true);
        settle(&mut a);
        save(&a, "hello");
        a.set_open(false);
        a.track = track;
        settle(&mut a);
        a.set_open(true);
        settle(&mut a);
        // Grab it, pull it past the end and back to the middle.
        a.input(Input::Click(100, 97));
        a.input(Input::Move(900, 300));
        assert_eq!(a.seek, Some(200.));
        a.input(Input::Move(190, 110));
        assert_eq!(a.seek, Some(100.));
        settle(&mut a);
        save(&a, "seek");
        a.input(Input::Release);
        assert!(a.seek.is_none() && matches!(told.try_recv(), Ok(Command::Seek(s)) if s == 100.));
        // The player still reports the old place for a moment.
        a.event(Event::Track(Some(song(20.5))));
        assert!((a.track.as_ref().unwrap().now() - 100.).abs() < 1.);
        a.sought = Some((100., Instant::now() - Duration::from_secs(3)));
        a.event(Event::Track(Some(song(60.))));
        assert!((a.track.as_ref().unwrap().now() - 60.).abs() < 1.);
        // Not every player can do it.
        a.track.as_mut().unwrap().seeks = false;
        a.input(Input::Click(190, 97));
        assert!(a.seek.is_none());
        a.input(Input::Release);
        assert!(told.try_recv().is_err());
    }

    #[test]
    fn springs_settle() {
        for (k, c) in [(260., 23.), (320., 33.)] {
            let mut s = Spring { x: 90., v: 0. };
            let n = (0..600).take_while(|_| s.step(380., k, c, 1. / 144.)).count();
            assert!(n < 200 && s.x == 380., "{n} frames, at {}", s.x);
        }
    }

    #[test]
    fn clock_text() {
        assert_eq!(clock(72.9), "1:12");
        assert_eq!(clock(3661.), "1:01:01");
    }
}
