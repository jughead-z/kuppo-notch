//! The bottom bar: floating pills in place of the Windows bar. It runs on its own thread with its own
//! windows, so neither it nor the notch ever waits for the other.
use crate::{
    battery::{self, Battery},
    Typed,
    calendar::{self, Calendar, Link, Look},
    events::{self, Source},
    glass::Glass,
    menu::{self, item, line},
    messages::{self, Old},
    mixer::{self, Mixer, Voice},
    motion::{self, Motion, name},
    panel::{Input as Line, Key},
    quick::{self, Wave},
    render::{Align::*, Font, Rect, Renderer, Rgb, WHITE},
    store::Store,
    system,
    taskbar::{self, Edge, Net, Pin, Window},
    thumbs::{self, Shot, Thumbs},
    tools::{self, Found},
    tray::{self, Press, Small},
};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicIsize, Ordering},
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
        UI::{Controls::WM_MOUSELEAVE, HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::{Result, w},
};

mod day;
use day::{Do, Side};

/// Height of a pill and the space below it. In DIPs, like everything here.
const PILL: f32 = 44.;
const BELOW: f32 = 8.;
const SIDE: f32 = 12.;
const GAP: f32 = 8.;
/// Room for what opens above the bar.
/// What apps leave free when the bar always stays.
const KEEP: f32 = 58.;
const TALL: f32 = 640.;
const TOP: f32 = TALL - BELOW - PILL;
const CELL: f32 = 42.;
/// The Start menu: its size, columns, and the space above and below its apps.
const START: (f32, f32) = (640., 570.);
const COLUMNS: usize = 6;
/// A section's title in it, and a recent file.
const HEAD: f32 = 32.;
const FILE: f32 = 42.;
/// Quick settings: width, the space around, the big tiles, the small ones, a slider, an output.
const QUICK: f32 = 368.;
/// The calendar: the width of the month, and the height of a week.
const MONTH: f32 = 344.;
const WEEK: f32 = 35.;
/// The list of notifications: an app's name, one of its notifications, and how much shows at once.
const SENDER: f32 = 34.;
const NOTE: f32 = 54.;
const NOTES: f32 = 420.;
const PAD: f32 = 14.;
const BIG: f32 = 58.;
const LITTLE: f32 = 62.;
const SLIDE: f32 = 36.;
const OUTPUT: f32 = 34.;
const OUTPUTS: usize = 8;
const DO: [(&str, &str); 8] = [
    ("\u{E722}", "Screenshot"),
    ("\u{E74E}", "Save clip"),
    ("\u{E8C8}", "Clipboard"),
    ("\u{E708}", "Dark"),
    ("\u{EF3C}", "Pick colour"),
    ("\u{E916}", "Focus"),
    ("\u{E793}", "Night light"),
    ("\u{EC15}", "Cast"),
];
/// Small icons in a row.
const SMALL: usize = 5;
/// Apps in the sound mixer at most, and the height of each.
const VOICES: usize = 9;
const VOICE: f32 = 50.;
/// A card with the live picture of a window.
const CARD: (f32, f32) = (208., 156.);
/// How long the pointer rests on an app before its windows show, and how long they wait for it to come back.
const REST: Duration = Duration::from_millis(380);
const LEFT: Duration = Duration::from_millis(280);
/// How long the light of a click lasts, and how long an icon hops at most.
const BLOOM: f32 = 0.45;
const PATIENCE: f32 = 6.;
/// Windows shown at most.
const CARDS: usize = 10;
const TILE: f32 = 88.;
const ABOVE: f32 = 64.;
const FOOT: f32 = 58.;
/// How strongly the glass is tinted, so that white text reads well over white pages.
const TINT: f32 = 0.52;
const DARK: Rgb = [0.043, 0.039, 0.055];
const ALERT: Rgb = [1.0, 0.62, 0.25];
const UNREAD: Rgb = [0.86, 0.16, 0.22];

/// Whether a focus round runs in the notch.
pub static FOCUS: AtomicBool = AtomicBool::new(false);
static HWND_: AtomicIsize = AtomicIsize::new(0);
static ACCENT: Mutex<Rgb> = Mutex::new([0.55, 0.62, 0.78]);
static THREAD: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

/// Off until the user turns it on.
pub fn wanted() -> bool {
    if Store::trial().is_some() { std::env::var_os("NOTCH_BAR").is_some() } else { system::text_setting("BottomBar").as_deref() == Some("on") }
}
pub fn set_wanted(on: bool) {
    system::set_text_setting("BottomBar", if on { "on" } else { "off" });
}

pub fn start() {
    stop();
    *THREAD.lock().unwrap() = Some(std::thread::spawn(|| {
        system::use_com();
        let _ = run(Store::trial().is_none());
        HWND_.store(0, Ordering::Relaxed);
    }));
}
/// Returns once the Windows bar is back.
pub fn stop() {
    let t = THREAD.lock().unwrap().take();
    if let Some(t) = t {
        menu::CLOSE.store(true, Ordering::Relaxed);
        while !t.is_finished() {
            post(WM_CLOSE);
            // Bringing the Windows bar back sends word to every window, ours on this thread included.
            unsafe {
                MsgWaitForMultipleObjects(None, false, 15, QS_SENDMESSAGE);
                let _ = PeekMessageW(&mut MSG::default(), None, 0, 0, PM_NOREMOVE);
            }
        }
        let _ = t.join();
        menu::CLOSE.store(false, Ordering::Relaxed);
    }
}
/// The colour of the album cover or the wallpaper.
pub fn accent_now() -> Rgb {
    *ACCENT.lock().unwrap()
}
pub fn accent(c: Rgb) {
    let mut a = ACCENT.lock().unwrap();
    if *a != c {
        *a = c;
        post(WM_APP);
    }
}
fn post(m: u32) {
    let h = HWND_.load(Ordering::Relaxed);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as _)), m, WPARAM(0), LPARAM(0));
        }
    }
}

enum In {
    Down(i32, i32),
    Middle(i32, i32),
    Right(i32, i32),
    Move(i32, i32),
    Up,
    Leave,
    Wheel(f32),
    Type(Typed),
    Step(i32),
    /// The keyboard went to another window.
    Lost,
    Shell(usize, isize),
    Wake,
    Display,
    Quit,
}
thread_local! {
    static QUEUE: RefCell<Vec<In>> = const { RefCell::new(Vec::new()) };
    static SHELL: Cell<u32> = const { Cell::new(0) };
}

/// Something on the bar that can be pressed.
#[derive(Clone, PartialEq, Debug, Hash)]
enum Hit {
    Start,
    Search,
    App(String),
    Tray,
    Battery,
    /// One of the small icons.
    Small(usize),
    Net,
    Volume,
    Clock,
    Row(usize),
    Window(isize),
    CloseWindow(isize),
    Slider,
    /// The volume of one app, and its mute button.
    Voice(String),
    VoiceMute(String),
    Mute,
    SoundSettings,
    /// In quick settings: a radio and what more there is to it, the outputs, brightness, a small tile.
    Radio(Wave),
    More(Wave),
    Outputs,
    Output(usize),
    Plan,
    Screen,
    Light,
    Do(usize),
    Mixer,
    AllSettings,
    /// An app in the Start menu.
    Tile(usize),
    Pinned(usize),
    File(usize),
    Files,
    Settings,
    Power,
    /// Lock, sleep, restart, shut down.
    PowerDo(usize),
    /// In the calendar: a day, the month before or after, back to today.
    Day(i64),
    Month(i64),
    Today,
    Connect,
    /// Something in the calendar's right half.
    Cal(Do),
    /// The list of notifications: open it, go back, open one, remove one, remove all, let Notch read them.
    Missed,
    Back,
    Note(u32),
    NoteGone(u32),
    NotesGone,
    Allow,
    /// The background of whatever is open.
    Inside,
}

#[derive(Clone, PartialEq, Debug)]
enum Pop {
    Tray,
    Start,
    Search,
    Volume,
    Quick,
    Month,
    Windows(String),
}

/// What the Start menu is made of, top to bottom.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Cell_ {
    Head(&'static str),
    Pin(usize),
    File(usize),
    App(usize),
}

/// One line of search results.
#[derive(Clone, PartialEq, Debug)]
pub enum Row {
    App(Found),
    Sum(String),
    Web(String),
}

/// The web always comes last.
pub fn rows(apps: &[Found], text: &str) -> Vec<Row> {
    let text = text.trim();
    if text.is_empty() {
        return vec![];
    }
    let sum = tools::sum(text).or_else(|| tools::convert(text)).map(Row::Sum);
    // Some apps are in the Start menu twice.
    let mut names = HashSet::new();
    let found = tools::search(apps, text, 20).into_iter().filter(move |f| names.insert(f.name.to_lowercase())).take(5).map(Row::App);
    sum.into_iter().chain(found).chain([Row::Web(text.into())]).collect()
}
/// The Start menu's apps: each once, by name, without uninstallers and Windows' settings pages.
fn browse(apps: &[Found]) -> Vec<Found> {
    let mut names = HashSet::new();
    let mut all: Vec<Found> = apps
        .iter()
        .filter(|f| f.target.starts_with("shell:AppsFolder") && !f.name.to_lowercase().contains("uninstall") && names.insert(f.name.to_lowercase()))
        .cloned()
        .collect();
    all.sort_by_key(|f| f.name.to_lowercase());
    all
}

pub fn search_web(text: &str) {
    system::open(&format!("https://www.google.com/search?q={}", escaped(text)));
}
/// Safe inside a web address.
fn escaped(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// What the helper thread is asked, and what it answers; icons and app lists can take a moment.
enum Job {
    /// What opens the app, and a program with a better icon.
    Icon(String, String),
    Apps,
    /// Look at the small icons; these pictures are here already.
    Small(HashSet<String>),
    Press(Small, Press),
    Voices,
    SetVoice(String, f32, bool),
    /// Look at the quick settings, after changing one of them. The number tells old answers from new.
    Quick(u32, Option<Change>),
    Light(f32),
    /// What is on in the weeks from this day; the number tells old answers from new.
    Month(u32, i64),
    /// Save this event, or remove it.
    Keep(Box<events::Event>, bool),
    Notes,
    Forget(Vec<u32>),
}
enum Change {
    Radio(Wave, bool),
    Output(String),
    Dark(bool),
}
enum News {
    Icon(String, Option<Vec<u8>>),
    Apps(Vec<Found>, Vec<Found>),
    Quick(u32, quick::State),
    Net(Net),
    Small(Vec<Small>, Vec<(String, (Vec<u8>, u32))>),
    Voices(Vec<Voice>),
    Month(u32, Look),
    Kept(std::result::Result<(), String>),
    /// Nothing when Windows doesn't let Notch read them.
    Notes(Option<Vec<Old>>),
}
fn helper(jobs: mpsc::Receiver<Job>, news: mpsc::Sender<News>) {
    system::use_com();
    // Radios and screens can take a second to answer; icons shouldn't wait for them.
    let (asks, asked) = mpsc::channel();
    let answers = news.clone();
    std::thread::spawn(move || {
        quick::stay();
        while let Ok((turn, change)) = asked.recv() {
            match change {
                Some(Change::Radio(w, on)) => _ = quick::set_radio(w, on),
                Some(Change::Output(id)) => _ = quick::set_output(&id),
                Some(Change::Dark(on)) => quick::set_dark(on),
                None => {}
            }
            let _ = answers.send(News::Quick(turn, quick::look()));
            post(WM_APP);
        }
    });
    let (mut net, mut mixer) = (None, Mixer::default());
    loop {
        let now = taskbar::net();
        if net.replace(now) != Some(now) {
            let _ = news.send(News::Net(now));
            post(WM_APP);
        }
        let mut job = match jobs.recv_timeout(Duration::from_secs(5)) {
            Ok(j) => Some(j),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(_) => return,
        };
        while let Some(j) = job.take() {
            let answer = match j {
                Job::Icon(open, face) => {
                    let i = taskbar::icon(&face).or_else(|| taskbar::icon(&open));
                    News::Icon(open, i)
                }
                Job::Apps => News::Apps(tools::apps(), tools::recent(4)),
                Job::Small(known) => {
                    let all = tray::all();
                    let new = all.iter().filter(|s| !known.contains(&s.picture()));
                    let new = new.filter_map(|s| Some((s.picture(), tray::picture(s)?))).collect();
                    News::Small(all, new)
                }
                Job::Voices => News::Voices(mixer.list()),
                Job::SetVoice(key, v, mute) => {
                    job = jobs.try_recv().ok();
                    // While a slider moves, only the newest place counts.
                    if !matches!(&job, Some(Job::SetVoice(k, ..)) if *k == key) {
                        mixer::set(&key, v, mute);
                    }
                    continue;
                }
                Job::Quick(turn, change) => {
                    let _ = asks.send((turn, change));
                    job = jobs.try_recv().ok();
                    continue;
                }
                Job::Light(v) => {
                    job = jobs.try_recv().ok();
                    // The same here: a screen takes its time for each step.
                    if !matches!(job, Some(Job::Light(_))) {
                        quick::set_light(v);
                    }
                    continue;
                }
                Job::Notes => News::Notes(messages::earlier()),
                Job::Forget(ids) => {
                    messages::remove(&ids);
                    job = jobs.try_recv().ok();
                    continue;
                }
                Job::Month(turn, first) => {
                    let news = news.clone();
                    std::thread::spawn(move || {
                        let _ = news.send(News::Month(turn, calendar::look(first)));
                        post(WM_APP);
                    });
                    job = jobs.try_recv().ok();
                    continue;
                }
                Job::Keep(e, keep) => {
                    let news = news.clone();
                    std::thread::spawn(move || {
                        let done = if keep { events::save(&e) } else { events::remove(&e) };
                        let _ = news.send(News::Kept(done));
                        post(WM_APP);
                    });
                    job = jobs.try_recv().ok();
                    continue;
                }
                Job::Press(s, how) => {
                    tray::press(&s, how);
                    job = jobs.try_recv().ok();
                    continue;
                }
            };
            let _ = news.send(answer);
            post(WM_APP);
            job = jobs.try_recv().ok();
        }
    }
}

/// An app as it stands on the bar.
#[derive(Clone, PartialEq, Debug)]
struct Item {
    pin: Pin,
    pinned: bool,
    windows: Vec<Window>,
}

/// Pinned apps first, in their order, then the other open ones in the order they appeared.
fn items(pins: &[Pin], open: &[Window], extra: &mut Vec<Pin>) -> Vec<Item> {
    extra.retain(|e| open.iter().any(|w| w.key == e.key) && !pins.iter().any(|p| p.key == e.key));
    for w in open {
        if !pins.iter().chain(extra.iter()).any(|p| p.key == w.key) {
            extra.push(Pin { name: taskbar::name(&w.open), open: w.open.clone(), args: String::new(), key: w.key.clone(), face: w.face.clone() });
        }
    }
    let of = |p: &Pin| open.iter().filter(|w| w.key == p.key).cloned().collect();
    let pinned = pins.iter().map(|p| Item { pin: p.clone(), pinned: true, windows: of(p) });
    pinned.chain(extra.iter().map(|p| Item { pin: p.clone(), pinned: false, windows: of(p) })).collect()
}

/// The unread messages a chat app writes into its window title, as in "(3) Chat" or "Chat (3)".
/// Only for these apps: a browser's page or a folder can carry a number that means something else.
fn in_title(app: &str, title: &str) -> usize {
    const CHATS: [&str; 7] = ["discord", "telegram", "whatsapp", "messenger", "slack", "signal", "teams"];
    let app = app.to_lowercase();
    if !CHATS.iter().any(|c| app.contains(c)) {
        return 0;
    }
    let first = title.trim().strip_prefix('(').and_then(|t| t.split_once(')')).map(|t| t.0);
    let last = title.trim().strip_suffix(')').and_then(|t| t.rsplit_once('(')).map(|t| t.1);
    first.into_iter().chain(last).find_map(|n| n.parse().ok()).unwrap_or(0)
}

/// An app that was started from the bar: its icon hops until a window is there.
struct Launch {
    key: String,
    at: Instant,
    /// Windows it had before.
    had: usize,
    /// Seconds after `at` when the new one came.
    came: Option<f32>,
}

/// The time for today, the day for earlier.
fn when(t: &system::Local, today: i64) -> String {
    match today - crate::store::day_number(t.year, t.month, t.day) {
        ..=0 => system::time_of(t),
        1 => "Yesterday".into(),
        2..=6 => system::date_as(t.year, t.month, t.day, "dddd"),
        _ => system::date_as(t.year, t.month, t.day, "d MMM"),
    }
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t)
}

struct Bar {
    view: HWND,
    hit: HWND,
    /// None only while it is being made again.
    r: Option<Renderer>,
    scale: f32,
    width: f32,
    /// False for a test copy, which leaves Windows alone.
    real: bool,
    path: PathBuf,
    jobs: mpsc::Sender<Job>,
    motion: Motion,

    pins: Vec<Pin>,
    extra: Vec<Pin>,
    items: Vec<Item>,
    list: taskbar::Windows,
    front: isize,
    /// Windows asking for attention.
    calls: HashSet<isize>,
    /// How many unread messages each app has, where there are any.
    unread: HashMap<String, usize>,
    icons: HashMap<String, Option<Vec<u8>>>,
    asked: HashSet<String>,

    apps: Vec<Found>,
    /// The same for the Start menu, how far it is scrolled, and its open power row.
    all: Vec<Found>,
    recent: Vec<Found>,
    scroll: f32,
    power: bool,
    /// Restarting and shutting down ask for a second click.
    sure: Option<usize>,
    line: Line,
    rows: Vec<Row>,
    row: usize,
    /// The window to give the keyboard back to after a search.
    before: Option<HWND>,

    pop: Option<Pop>,
    /// The windows of an app came out because the pointer rested on it, so they go when it leaves.
    by_hover: bool,
    /// The app that was just clicked: its windows stay away until the pointer has left it.
    quiet: Option<String>,
    /// When the pointer was last on them, or on their app.
    near: Instant,
    launches: Vec<Launch>,
    /// Lights from clicks: where, and since when.
    blooms: Vec<(Hit, (f32, f32), Instant)>,
    /// Whether the bar is away, since when, and where the pointer was then.
    turned: Cell<(bool, Instant, f32)>,
    shots: RefCell<Vec<Shot>>,
    thumbs: Option<Thumbs>,
    /// What to keep drawing while it closes.
    last_pop: Pop,
    popped: Instant,
    mouse: Option<(f32, f32)>,
    over: Option<(Hit, Instant)>,
    /// The slider being moved.
    dragging: Option<Hit>,
    button_was_down: bool,

    small: Vec<Small>,
    small_turn: u8,
    /// Pictures of the small icons, for when the drawing surface is made again.
    small_px: HashMap<String, (Vec<u8>, u32)>,
    /// The small icon pressed last, to notice a second press.
    small_last: Option<(usize, Instant)>,
    /// What was in front when they were opened.
    small_front: HWND,
    volume: Option<(f32, bool)>,
    /// The apps in the sound mixer, when they were asked for, and whether the answer is still on its way.
    voices: Vec<Voice>,
    voices_asked: Instant,
    voices_due: bool,
    /// The app changed last: what was read just before must not move its slider back.
    voice_set: Option<(String, Instant)>,
    net: Net,
    /// This laptop's own; nothing on other PCs.
    battery: Option<Battery>,
    quick: quick::State,
    quick_turn: u32,
    /// The list of outputs is unfolded.
    outputs: bool,
    calendar: Calendar,
    /// Whether the calendar's panel shows the list of notifications, the list, and how far it is scrolled.
    listing: bool,
    /// What the calendar's right half shows, and how far it is scrolled.
    side: Side,
    side_down: f32,
    notes: Option<Vec<Old>>,
    /// Whether an answer came since the list was opened.
    noted: bool,
    /// Removed here; Windows may still name them for a moment.
    gone_notes: HashSet<u32>,
    down: f32,
    /// Which state of Windows' list was read last.
    notes_from: u32,
    unseen: usize,
    time: String,
    date: String,
    game: bool,
    /// The Windows bar is out for its small icons, since then.
    peek: Option<Instant>,
    accent: Rgb,

    hits: RefCell<Vec<(Rect, Hit)>>,
    zones: RefCell<Vec<Rect>>,
    region: Vec<RECT>,
    /// Slid out of sight completely.
    gone: Cell<bool>,
    glass: Option<Glass>,
    panes: RefCell<Vec<(Rect, f32, f32)>>,
    /// Height of the screen.
    height: f32,
    /// An app reaches into the bar's place, and the bar gives way to it.
    covered: bool,
    cover: taskbar::Cover,
    edge: Edge,
}

impl Bar {
    // ---- State ----

    fn load_pins(&mut self) {
        let saved = std::fs::read_to_string(&self.path).ok().and_then(|t| serde_json::from_str(&t).ok());
        self.pins = saved.unwrap_or_else(taskbar::windows_pins);
    }
    fn save_pins(&self) {
        if let Some(d) = self.path.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        if let Ok(t) = serde_json::to_string_pretty(&self.pins) {
            let _ = std::fs::write(&self.path, t);
        }
    }

    /// Looks at Windows again. True when something on the bar changed.
    fn refresh(&mut self) -> bool {
        let open = self.list.list();
        let mut extra = std::mem::take(&mut self.extra);
        let items = items(&self.pins, &open, &mut extra);
        self.extra = extra;
        let front = taskbar::front();
        self.calls.retain(|c| *c != front && open.iter().any(|w| w.id == *c));
        let unread = items.iter().filter_map(|i| {
            let p = &i.pin;
            if self.real && i.windows.iter().any(|w| w.id == front) {
                messages::all_read(&p.open, &p.key, &p.name);
            }
            let titles = i.windows.iter().map(|w| in_title(&p.name, &w.title)).max().unwrap_or(0);
            let n = messages::unread(&p.open, &p.key, &p.name).max(titles);
            (n > 0).then(|| (p.key.clone(), n))
        });
        let unread = unread.collect();
        let changed = items != self.items || front != self.front || unread != self.unread;
        (self.items, self.front, self.unread) = (items, front, unread);
        for l in &mut self.launches {
            let has = self.items.iter().find(|i| i.pin.key == l.key).map_or(0, |i| i.windows.len());
            if l.came.is_none() && has > l.had {
                l.came = Some(l.at.elapsed().as_secs_f32());
            }
        }
        self.launches.retain(|l| motion::hop(l.at.elapsed().as_secs_f32(), l.came.unwrap_or(PATIENCE)).is_some());
        for (open, face) in self.items.iter().map(|i| (i.pin.open.clone(), i.pin.face.clone())).collect::<Vec<_>>() {
            self.want_icon(&open, &face);
        }
        if let Some(Pop::Windows(key)) = &self.pop
            && self.item(key).is_none_or(|i| i.windows.is_empty())
        {
            self.close();
        }
        changed
    }
    fn item(&self, key: &str) -> Option<&Item> {
        self.items.iter().find(|i| i.pin.key == key)
    }
    fn want_icon(&mut self, open: &str, face: &str) {
        if self.asked.insert(open.into()) {
            let _ = self.jobs.send(Job::Icon(open.into(), face.into()));
        }
    }
    fn news(&mut self, n: News) {
        match n {
            News::Icon(open, px) => {
                if let (Some(r), Some(p)) = (&mut self.r, &px) {
                    r.add_image(&open, p, taskbar::ICON);
                }
                self.icons.insert(open, px);
            }
            News::Notes(all) => {
                self.noted = true;
                self.notes = all.map(|mut all| {
                    all.retain(|o| !self.gone_notes.contains(&o.m.id));
                    all
                });
                let open: HashSet<String> = self.notes.iter().flatten().map(|o| o.m.open.clone()).filter(|o| !o.is_empty()).collect();
                open.iter().for_each(|o| self.want_icon(o, ""));
                self.scroll_notes(0.);
            }
            News::Month(turn, l) => {
                let c = &mut self.calendar;
                if turn == c.turn {
                    (c.link, c.events, c.places) = (Link::On, l.events, l.places);
                }
            }
            News::Kept(done) => self.kept(done),
            News::Quick(turn, s) => {
                if turn == self.quick_turn {
                    self.quick = s;
                }
            }
            News::Apps(a, recent) => {
                self.recent = recent;
                self.all = browse(&a);
                self.apps = a;
                self.tiles();
                self.search();
            }
            News::Net(n) => self.net = n,
            News::Small(all, new) => {
                for (name, px) in new {
                    if let Some(r) = &mut self.r {
                        r.add_image(&name, &px.0, px.1);
                    }
                    self.small_px.insert(name, px);
                }
                // Icons that change all the time would pile up otherwise.
                let old: Vec<String> = self.small_px.keys().filter(|k| !all.iter().any(|s| s.picture() == **k)).cloned().collect();
                for k in old {
                    self.small_px.remove(&k);
                    if let Some(r) = &mut self.r {
                        r.remove_image(&k);
                    }
                }
                self.small = all;
            }
            News::Voices(all) => {
                self.voices_due = false;
                self.take_voices(all);
            }
        }
    }

    /// Whether the app in front needs the bar's place.
    fn check_cover(&mut self) -> bool {
        let (w, h) = ((self.width * self.scale) as i32, (self.height * self.scale) as i32);
        let strip = RECT { left: 0, top: h - ((PILL + BELOW) * self.scale) as i32, right: w, bottom: h };
        let old = self.covered;
        if system::setting("BarTuck") {
            self.cover.see(taskbar::front_covers(strip), Instant::now());
        } else {
            self.cover = Default::default();
        }
        self.covered = self.cover.on();
        if !self.covered {
            self.edge.reset();
        }
        old != self.covered
    }
    /// Pixels that apps leave free: none, unless the user wants the bar to stay in sight.
    fn room(&self) -> i32 {
        if system::setting("BarTuck") { 0 } else { (KEEP * self.scale) as i32 }
    }
    fn tucked(&self) -> bool {
        self.covered && !self.edge.is_out() && self.pop.is_none()
    }
    fn searching(&self) -> bool {
        matches!(self.pop, Some(Pop::Search | Pop::Start))
    }

    /// Everything that is looked at once a second.
    fn tick(&mut self) -> bool {
        let old = (self.volume, self.time.clone(), self.game, self.unseen, self.battery);
        self.volume = taskbar::volume();
        self.battery = battery::laptop();
        self.time = system::time_text();
        self.date = system::short_date();
        self.game = system::fullscreen();
        // What comes while the list is open is seen at once.
        if self.pop == Some(Pop::Month) && self.listing && self.notes_from != messages::CHANGES.load(Ordering::Relaxed) {
            self.look_notes();
        }
        if self.pop == Some(Pop::Month) && self.calendar.changes != events::changes() {
            self.look_month();
        }
        self.unseen = messages::unseen();
        if self.real {
            if self.peek.is_none() {
                taskbar::put_away(self.view, self.room());
            }
            // Something else may have come on top meanwhile.
            if !self.game {
                self.raise();
            }
        }
        // Kept ready, so they are there at once when opened, and follow changes while open.
        self.small_turn = (self.small_turn + 1) % 10;
        if self.pop == Some(Pop::Tray) || self.small_turn == 1 {
            self.look_small();
        }
        if self.pop.is_none() && self.small_turn == 5 {
            self.look_voices();
        }
        let covered = self.check_cover();
        self.refresh() || covered || old != (self.volume, self.time.clone(), self.game, self.unseen, self.battery)
    }
    fn raise(&self) {
        for h in self.glass.iter().map(|g| g.hwnd).chain([self.view, self.hit]) {
            unsafe {
                let _ = SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
    }

    // ---- What opens above the bar ----

    fn toggle(&mut self, p: Pop) {
        if self.pop.as_ref() == Some(&p) {
            return self.close();
        }
        self.close();
        if matches!(p, Pop::Search | Pop::Start) {
            (self.line, self.row, self.scroll, self.power, self.sure) = (Line::default(), 0, 0., false, None);
            self.rows.clear();
            // Newly installed apps appear at the next search.
            let _ = self.jobs.send(Job::Apps);
            self.take_keys();
        }
        self.last_pop = p.clone();
        (self.popped, self.by_hover) = (Instant::now(), false);
        self.pop = Some(p);
        self.tiles();
    }
    /// Brings what is typed here, until `give_keys_back`.
    fn take_keys(&mut self) {
        unsafe {
            let front = GetForegroundWindow();
            if front != self.hit {
                self.before = Some(front);
                let _ = SetForegroundWindow(self.hit);
            }
        }
    }
    fn give_keys_back(&mut self) {
        if let Some(h) = self.before.take() {
            unsafe {
                if GetForegroundWindow() == self.hit {
                    let _ = SetForegroundWindow(h);
                }
            }
        }
    }
    fn close(&mut self) {
        self.dragging = None;
        self.pop = None;
        self.give_keys_back();
    }
    fn look_small(&self) {
        let _ = self.jobs.send(Job::Small(self.small_px.keys().cloned().collect()));
    }
    fn press_small(&mut self, i: usize, right: bool) {
        let Some(s) = self.small.get(i).cloned() else { return };
        let again = self.small_last.take().is_some_and(|l| l.0 == i && l.1.elapsed() < Duration::from_millis(450));
        let how = if right { Press::Right } else if again { Press::Double } else { Press::Left };
        if how == Press::Left {
            self.small_last = Some((i, Instant::now()));
        }
        // A test copy must not press what belongs to the user.
        if self.real {
            unsafe {
                let _ = AllowSetForegroundWindow(ASFW_ANY);
            }
            let _ = self.jobs.send(Job::Press(s, how));
        }
    }

    fn start_height(&self) -> f32 {
        START.1.min(self.height - 90.)
    }
    /// Everything in the Start menu below its search line, and how tall that is.
    fn cells(&self) -> (Vec<(Rect, Cell_)>, f32) {
        let wide = START.0 - 24.;
        let (mut out, mut y) = (vec![], 0.);
        let mut part = |title, n: usize, across: usize, tall: f32, cell: fn(usize) -> Cell_| {
            if n == 0 {
                return;
            }
            out.push((Rect::new(10., y, wide - 20., HEAD), Cell_::Head(title)));
            y += HEAD;
            let w = wide / across as f32;
            out.extend((0..n).map(|i| (Rect::new((i % across) as f32 * w, y + (i / across) as f32 * tall, w, tall), cell(i))));
            y += n.div_ceil(across) as f32 * tall + 6.;
        };
        part("Pinned", self.pins.len(), COLUMNS, TILE, Cell_::Pin);
        part("Recent", self.recent.len(), 2, FILE, Cell_::File);
        part("All apps", self.all.len(), COLUMNS, TILE, Cell_::App);
        (out, y)
    }
    fn scroll_most(&self) -> f32 {
        (self.cells().1 - (self.start_height() - ABOVE - FOOT)).max(0.)
    }
    /// Loads the icons of the apps in view, and of the row after.
    fn tiles(&mut self) {
        if self.pop != Some(Pop::Start) {
            return;
        }
        self.scroll = self.scroll.clamp(0., self.scroll_most());
        let near = self.scroll..self.scroll + self.start_height();
        for (r, c) in self.cells().0 {
            if r.y + r.h < near.start || r.y > near.end {
                continue;
            }
            let (open, face) = match c {
                Cell_::Head(_) => continue,
                Cell_::Pin(i) => (self.pins[i].open.clone(), self.pins[i].face.clone()),
                Cell_::File(i) => (self.recent[i].target.clone(), String::new()),
                Cell_::App(i) => (self.all[i].target.clone(), String::new()),
            };
            self.want_icon(&open, &face);
        }
    }
    fn open_found(&mut self, f: &Found) {
        // What opens gets the keyboard, not the window from before.
        self.before = None;
        self.close();
        taskbar::launch(&f.target, "");
    }
    fn search(&mut self) {
        self.rows = rows(&self.apps, &self.line.string());
        self.row = self.row.min(self.rows.len().saturating_sub(1));
        for r in self.rows.clone() {
            if let Row::App(f) = r {
                self.want_icon(&f.target, "");
            }
        }
    }
    fn choose(&mut self, i: usize) {
        let Some(r) = self.rows.get(i).cloned() else { return };
        // What opens gets the keyboard, not the window from before.
        if let Row::App(f) = &r {
            return self.open_found(f);
        }
        self.before = None;
        self.close();
        match r {
            Row::App(_) => {}
            Row::Sum(s) => tools::copy(&s),
            Row::Web(s) => search_web(&s),
        }
    }

    // ---- Input ----

    fn local(&self, x: i32, y: i32) -> (f32, f32) {
        let (mut x, mut y) = (x as f32 / self.scale, y as f32 / self.scale);
        // The very edge of the screen counts as the pill next to it.
        if y > TOP {
            y = y.clamp(TOP + 1., TOP + PILL - 1.);
            x = x.clamp(SIDE + 1., self.width - SIDE - 1.);
        }
        (x, y)
    }
    fn at(&self, p: (f32, f32)) -> Option<Hit> {
        self.hits.borrow().iter().rev().find(|h| h.0.contains(p)).map(|h| h.1.clone())
    }
    fn set_volume(&mut self, v: f32, mute: bool) {
        let v = (v.clamp(0., 1.) * 100.).round() / 100.;
        self.volume = Some((v, mute));
        // A test copy must not touch the real sound.
        if self.real {
            taskbar::set_volume(v, mute);
        }
    }
    fn drag(&mut self, x: f32) {
        let Some(which) = self.dragging.clone() else { return };
        let track = self.hits.borrow().iter().find(|h| h.1 == which).map(|h| h.0);
        let Some(t) = track else { return };
        let v = (x - t.x - 8.) / (t.w - 16.);
        match which {
            Hit::Voice(key) => self.set_voice(&key, v, false),
            Hit::Light => self.set_light(v),
            _ => self.set_volume(v, false),
        }
    }

    fn set_light(&mut self, v: f32) {
        // Nobody should be left with a black screen.
        self.quick.light = Some(v.clamp(0.02, 1.));
        self.quick_turn += 1;
        if self.real {
            let _ = self.jobs.send(Job::Light(v.clamp(0.02, 1.)));
        }
    }
    /// Shows a change at once, and the truth when it is in.
    fn change(&mut self, c: Change) {
        match &c {
            Change::Radio(Wave::Wifi, on) => self.quick.wifi = Some(*on),
            Change::Radio(Wave::Bluetooth, on) => self.quick.bluetooth = Some(*on),
            Change::Output(id) => self.quick.outputs.iter_mut().for_each(|o| o.on = o.id == *id),
            Change::Dark(on) => self.quick.dark = *on,
        }
        self.quick_turn += 1;
        // A test copy leaves the PC as it is.
        if self.real {
            let _ = self.jobs.send(Job::Quick(self.quick_turn, Some(c)));
        }
    }
    fn quick_height(&self) -> f32 {
        let list = if self.outputs { self.quick.outputs.len().min(OUTPUTS) as f32 * OUTPUT + 8. } else { 0. };
        let sliders = (SLIDE + 8.) * (1. + self.quick.light.is_some() as u8 as f32);
        // A long list takes the place of the small tiles.
        PAD + 2. * (BIG + 8.) + sliders + if self.outputs { list } else { 2. * (LITTLE + 8.) } + 46.
    }

    /// A test copy never reads the real ones.
    fn look_notes(&mut self) {
        if self.real {
            messages::all_seen();
            self.notes_from = messages::CHANGES.load(Ordering::Relaxed);
            let _ = self.jobs.send(Job::Notes);
        }
        self.unseen = 0;
    }
    fn forget(&mut self, ids: Vec<u32>) {
        self.gone_notes.extend(&ids);
        if let Some(all) = &mut self.notes {
            all.retain(|o| !ids.contains(&o.m.id));
        }
        self.scroll_notes(0.);
        if self.real {
            let _ = self.jobs.send(Job::Forget(ids));
        }
    }
    /// Those of an app together, the app with the newest first: where each line is, whether it is an app's
    /// name or one of its notifications, and how tall it all is.
    fn note_rows(&self) -> (Vec<(f32, bool, &Old)>, f32) {
        let mut apps: Vec<Vec<&Old>> = vec![];
        for o in self.notes.iter().flatten() {
            match apps.iter_mut().find(|a| a[0].m.app == o.m.app) {
                Some(a) => a.push(o),
                None => apps.push(vec![o]),
            }
        }
        let (mut y, mut out) = (0., vec![]);
        for a in apps {
            out.push((y, true, a[0]));
            y += SENDER;
            for o in a {
                out.push((y, false, o));
                y += NOTE;
            }
            y += 6.;
        }
        (out, y)
    }
    fn notes_shown(&self) -> f32 {
        self.note_rows().1.clamp(150., NOTES.min(self.height - 200.))
    }
    fn scroll_notes(&mut self, by: f32) {
        self.down = (self.down + by).clamp(0., (self.note_rows().1 - self.notes_shown()).max(0.));
    }
    fn look_month(&mut self) {
        let c = &mut self.calendar;
        (c.turn, c.changes) = (c.turn + 1, events::changes());
        let _ = self.jobs.send(Job::Month(c.turn, c.first()));
    }
    fn month_height(&self) -> f32 {
        62. + 40. + 22. + calendar::WEEKS as f32 * WEEK + 6. + 46.
    }

    fn look_voices(&mut self) {
        if !self.voices_due {
            (self.voices_due, self.voices_asked) = (self.jobs.send(Job::Voices).is_ok(), Instant::now());
        }
    }
    /// Apps keep their place while the mixer is open, so that nothing jumps away from under the pointer.
    fn take_voices(&mut self, mut new: Vec<Voice>) {
        if self.pop == Some(Pop::Volume) {
            let place = |v: &Voice| self.voices.iter().position(|o| o.key == v.key).unwrap_or(usize::MAX);
            new.sort_by_key(place);
        }
        if let Some((key, t)) = &self.voice_set
            && (t.elapsed() < Duration::from_millis(500) || self.dragging.is_some())
            && let Some(old) = self.voices.iter().find(|v| v.key == *key)
            && let Some(v) = new.iter_mut().find(|v| v.key == *key)
        {
            (v.volume, v.mute) = (old.volume, old.mute);
        }
        for v in new.iter().filter(|v| !v.open.is_empty()) {
            self.want_icon(&v.open, &v.face);
        }
        self.voices = new;
    }
    fn set_voice(&mut self, key: &str, v: f32, mute: bool) {
        let v = (v.clamp(0., 1.) * 100.).round() / 100.;
        let Some(old) = self.voices.iter_mut().find(|o| o.key == key) else { return };
        (old.volume, old.mute) = (v, mute);
        self.voice_set = Some((key.into(), Instant::now()));
        // A test copy must not touch the real sound.
        if self.real {
            let _ = self.jobs.send(Job::SetVoice(key.into(), v, mute));
        }
    }

    fn input(&mut self, i: In) {
        match i {
            In::Down(x, y) => {
                let p = self.local(x, y);
                let hit = self.at(p);
                let kept = match (&hit, &self.pop) {
                    (Some(Hit::Search), Some(Pop::Search)) | (Some(Hit::Start), Some(Pop::Start)) | (Some(Hit::Tray), Some(Pop::Tray)) | (Some(Hit::Net), Some(Pop::Quick)) | (Some(Hit::Clock), Some(Pop::Month)) | (Some(Hit::Volume), Some(Pop::Volume)) => true,
                    (Some(Hit::App(k)), Some(Pop::Windows(o))) => k == o,
                    (Some(h), _) => matches!(h, Hit::Small(_) | Hit::Tile(_) | Hit::Pinned(_) | Hit::File(_) | Hit::Radio(_) | Hit::More(_) | Hit::Outputs | Hit::Output(_) | Hit::Plan | Hit::Screen | Hit::Light | Hit::Do(_) | Hit::Mixer | Hit::AllSettings | Hit::Day(_) | Hit::Month(_) | Hit::Today | Hit::Connect | Hit::Cal(_) | Hit::Missed | Hit::Back | Hit::Note(_) | Hit::NoteGone(_) | Hit::NotesGone | Hit::Allow | Hit::Files | Hit::Settings | Hit::Power | Hit::PowerDo(_) | Hit::Row(_) | Hit::Window(_) | Hit::CloseWindow(_) | Hit::Slider | Hit::Mute | Hit::Voice(_) | Hit::VoiceMute(_) | Hit::SoundSettings | Hit::Inside),
                    _ => false,
                };
                if !kept {
                    self.close();
                }
                if let Some(h) = hit {
                    self.motion.kick(name(("press", &h)), 1.);
                    self.blooms.retain(|b| b.0 != h && b.2.elapsed().as_secs_f32() < BLOOM);
                    self.blooms.push((h.clone(), p, Instant::now()));
                    self.press(h, p);
                }
            }
            In::Middle(x, y) => {
                if let Some(Hit::App(k)) = self.at(self.local(x, y)) {
                    self.start_app(&k);
                }
            }
            In::Right(x, y) => {
                let hit = self.at(self.local(x, y));
                if let Some(Hit::Small(i)) = hit {
                    return self.press_small(i, true);
                }
                if !matches!(hit, Some(Hit::Tile(_) | Hit::Pinned(_))) {
                    self.close();
                }
                self.menu(hit);
            }
            In::Move(x, y) => {
                let p = self.local(x, y);
                self.mouse = Some(p);
                if self.dragging.is_some() {
                    self.drag(p.0);
                }
                let now = self.at(p);
                if let Some(Hit::Row(i)) = now {
                    self.row = i;
                }
                if now.as_ref() != self.over.as_ref().map(|o| &o.0) {
                    self.over = now.map(|h| (h, Instant::now()));
                }
                let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: self.hit, dwHoverTime: 0 };
                unsafe {
                    let _ = TrackMouseEvent(&mut t);
                }
            }
            In::Up => {
                self.dragging = None;
                unsafe {
                    let _ = ReleaseCapture();
                }
            }
            In::Leave => (self.mouse, self.over) = (None, None),
            In::Wheel(by) if self.pop == Some(Pop::Start) => {
                self.scroll -= by * TILE;
                self.tiles();
            }
            In::Wheel(by) if self.pop == Some(Pop::Month) && self.listing => self.scroll_notes(-by * NOTE),
            In::Wheel(by) if self.on_side() => self.wheel_side(by),
            In::Wheel(by) if self.pop == Some(Pop::Month) && self.mouse.is_some_and(|m| m.1 < TOP) => {
                self.press(Hit::Month(if by > 0. { -1 } else { 1 }), (0., 0.));
            }
            In::Wheel(by) if matches!(self.over, Some((Hit::Light, _))) => {
                if let Some(v) = self.quick.light {
                    self.set_light(v + by * 0.05);
                }
            }
            In::Wheel(by) if matches!(self.over, Some((Hit::Voice(_) | Hit::VoiceMute(_), _))) => {
                if let Some((Hit::Voice(k) | Hit::VoiceMute(k), _)) = self.over.clone()
                    && let Some(v) = self.voices.iter().find(|v| v.key == k).map(|v| v.volume)
                {
                    self.set_voice(&k, v + by * 0.02, false);
                }
            }
            In::Wheel(by) => {
                if matches!(self.over, Some((Hit::Volume | Hit::Slider | Hit::Mute | Hit::Inside, _))) && self.pop != Some(Pop::Search)
                    && let Some((v, _)) = self.volume
                {
                    self.set_volume(v + by * 0.02, false);
                }
            }
            In::Step(d) if self.pop == Some(Pop::Start) && self.rows.is_empty() => {
                self.scroll += d as f32 * TILE;
                self.tiles();
            }
            In::Step(d) => {
                let n = self.rows.len().max(1) as i32;
                self.row = (self.row as i32 + d).rem_euclid(n) as usize;
            }
            In::Type(t) if self.writing() => self.type_side(t),
            // What was typed so far stays; a click elsewhere closes the panel.
            In::Lost if self.writing() => self.before = None,
            In::Type(t) if self.searching() => match t {
                Typed::Key(Key::Escape) => self.close(),
                Typed::Key(Key::Enter) => self.choose(self.row),
                Typed::Key(Key::Tab) => self.input(In::Step(1)),
                t => {
                    self.row = 0;
                    match t {
                        Typed::Key(k) => self.line.key(k, 200),
                        Typed::Paste => {
                            for c in system::clipboard().unwrap_or_default().chars().filter(|c| !c.is_control()).take(200) {
                                self.line.key(Key::Char(c), 200);
                            }
                        }
                    }
                    self.search();
                }
            },
            In::Lost if self.searching() => {
                self.before = None;
                self.close();
            }
            In::Shell(code, id) => {
                // Asking for attention; the other messages just mean "look again".
                if code == 0x8006 && id != taskbar::front() {
                    self.calls.insert(id);
                }
                self.game = system::fullscreen();
                self.check_cover();
                self.refresh();
            }
            In::Display => {
                let _ = self.rebuild();
            }
            In::Type(_) | In::Lost | In::Wake | In::Quit => {}
        }
    }

    fn press(&mut self, h: Hit, p: (f32, f32)) {
        match h {
            Hit::Start => self.toggle(Pop::Start),
            Hit::Tile(i) => {
                if let Some(f) = self.all.get(i).cloned() {
                    self.open_found(&f);
                }
            }
            Hit::Pinned(i) => {
                if let Some(p) = self.pins.get(i).cloned() {
                    self.before = None;
                    self.close();
                    if self.item(&p.key).is_some() { self.start_app(&p.key) } else { taskbar::launch(&p.open, &p.args) }
                }
            }
            Hit::File(i) => {
                if let Some(f) = self.recent.get(i).cloned() {
                    self.open_found(&f);
                }
            }
            Hit::Radio(w) => {
                let on = if w == Wave::Wifi { self.quick.wifi } else { self.quick.bluetooth };
                match on {
                    Some(on) => self.change(Change::Radio(w, !on)),
                    None => self.press(Hit::More(w), p),
                }
            }
            Hit::More(w) => {
                self.close();
                system::open(match w {
                    Wave::Wifi if self.quick.wifi.is_some() => "ms-availablenetworks:",
                    Wave::Wifi => "ms-settings:network",
                    Wave::Bluetooth => "ms-settings:bluetooth",
                });
            }
            Hit::Outputs => self.outputs = !self.outputs,
            Hit::Output(i) => {
                if let Some(o) = self.quick.outputs.get(i).filter(|o| !o.on) {
                    self.change(Change::Output(o.id.clone()));
                }
            }
            Hit::Plan => {
                self.close();
                system::open("ms-settings:powersleep");
            }
            Hit::Screen => {
                self.close();
                system::open("ms-settings:display");
            }
            Hit::Mixer => {
                self.look_voices();
                self.toggle(Pop::Volume);
            }
            Hit::AllSettings => {
                self.close();
                system::open("ms-settings:");
            }
            Hit::Do(3) => self.change(Change::Dark(!self.quick.dark)),
            Hit::Do(i) => {
                if i != 5 {
                    self.close();
                }
                match i {
                    0 => system::open("ms-screenclip:"),
                    // The notch does these.
                    1 => crate::press_key(2),
                    2 => crate::press_key(3),
                    4 => crate::press_key(5),
                    5 => {
                        FOCUS.fetch_xor(true, Ordering::Relaxed);
                        crate::press_key(6);
                    }
                    6 => system::open("ms-settings:nightlight"),
                    _ => system::open("ms-settings-connectabledevices:devicediscovery"),
                }
            }
            Hit::Files | Hit::Settings => {
                self.before = None;
                self.close();
                system::open(if h == Hit::Files { "explorer.exe" } else { "ms-settings:" });
            }
            Hit::Power => (self.power, self.sure) = (!self.power, None),
            // Losing unsaved work must take more than one stray click.
            Hit::PowerDo(i) if i >= 2 && self.sure != Some(i) => self.sure = Some(i),
            Hit::PowerDo(i) => {
                self.close();
                if self.real {
                    power(i);
                }
            }
            Hit::Search => self.toggle(Pop::Search),
            Hit::Volume => {
                self.look_voices();
                self.toggle(Pop::Volume);
            }
            Hit::App(key) => {
                let Some(i) = self.item(&key) else { return };
                if i.windows.len() < 2 && self.by_hover && self.pop.is_some() {
                    self.close();
                }
                self.quiet = Some(key.clone());
                let Some(i) = self.item(&key) else { return };
                match &i.windows[..] {
                    [] => self.start_app(&key),
                    [one] if one.id == taskbar::front() && !taskbar::minimised(one.id) => taskbar::minimise(one.id),
                    [one] => taskbar::show(one.id),
                    // Already out because the pointer rests here: now they stay.
                    _ if self.by_hover && self.pop == Some(Pop::Windows(key.clone())) => self.by_hover = false,
                    _ => self.toggle(Pop::Windows(key)),
                }
            }
            Hit::Window(id) => {
                self.over = None;
                self.close();
                taskbar::show(id);
            }
            Hit::CloseWindow(id) => taskbar::close(id),
            Hit::Row(i) => self.choose(i),
            Hit::VoiceMute(k) => {
                if let Some((v, m)) = self.voices.iter().find(|v| v.key == k).map(|v| (v.volume, v.mute)) {
                    self.set_voice(&k, v, !m);
                }
            }
            Hit::Slider | Hit::Voice(_) | Hit::Light => {
                self.dragging = Some(h);
                unsafe { SetCapture(self.hit) };
                self.drag(p.0);
            }
            Hit::Mute => {
                if let Some((v, m)) = self.volume {
                    self.set_volume(v, !m);
                }
            }
            Hit::Battery => {
                self.close();
                if self.real {
                    system::open("ms-settings:batterysaver");
                }
            }
            Hit::SoundSettings => {
                self.close();
                system::open("ms-settings:sound");
            }
            Hit::Net => {
                self.quick_turn += 1;
                self.outputs = false;
                let _ = self.jobs.send(Job::Quick(self.quick_turn, None));
                self.toggle(Pop::Quick);
            }
            Hit::Clock => {
                if self.pop != Some(Pop::Month) {
                    self.listing = false;
                    self.calendar.open();
                    self.open_side();
                    self.look_month();
                }
                self.toggle(Pop::Month);
                if self.writing() {
                    self.take_keys();
                }
            }
            Hit::Day(d) => self.show_day(d),
            Hit::Cal(what) => self.cal(what),
            Hit::Month(by) => {
                self.calendar.turn(by);
                self.look_month();
            }
            Hit::Today => {
                self.calendar.open();
                self.show_day(self.calendar.today);
                self.look_month();
            }
            Hit::Connect => {
                self.close();
                // The notch has the page for it.
                crate::press_key(7);
            }
            Hit::Missed => {
                self.give_keys_back();
                (self.listing, self.noted, self.down) = (true, false, 0.);
                self.look_notes();
            }
            Hit::Back => {
                self.listing = false;
                if self.writing() {
                    self.take_keys();
                }
            }
            Hit::Note(id) => {
                if let Some(o) = self.notes.iter().flatten().find(|o| o.m.id == id && !o.m.open.is_empty()).cloned() {
                    self.close();
                    if self.real {
                        messages::open(&o.m);
                    }
                }
            }
            Hit::NoteGone(id) => self.forget(vec![id]),
            // Only what is in the list, not what came since.
            Hit::NotesGone => self.forget(self.notes.iter().flatten().map(|o| o.m.id).collect()),
            Hit::Allow => {
                self.close();
                system::open("ms-settings:privacy-notifications");
            }
            Hit::Tray => {
                self.small_front = unsafe { GetForegroundWindow() };
                self.look_small();
                self.toggle(Pop::Tray);
            }
            Hit::Small(i) => self.press_small(i, false),
            Hit::Inside => {}
        }
    }
    fn start_app(&mut self, key: &str) {
        if let Some(i) = self.item(key) {
            let had = i.windows.len();
            taskbar::launch(&i.pin.open, &i.pin.args);
            self.launches.retain(|l| l.key != key);
            self.launches.push(Launch { key: key.into(), at: Instant::now(), had, came: None });
        }
    }
    fn start_peek(&mut self) {
        self.close();
        if self.real {
            taskbar::peek();
            self.peek = Some(Instant::now());
        }
    }

    fn menu(&mut self, hit: Option<Hit>) {
        let mut p = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut p);
        }
        let accent = self.accent;
        let pin = match &hit {
            Some(Hit::App(k)) => self.item(k).map(|i| i.pin.clone()),
            Some(Hit::Tile(i)) => self.all.get(*i).map(taskbar::pin_for),
            Some(Hit::Pinned(i)) => self.pins.get(*i).cloned(),
            _ => None,
        };
        menu::show(p, accent, &mut |picked| match (&hit, &pin) {
            (_, Some(pin)) => self.app_menu(pin, picked),
            (Some(Hit::Start), _) => start_menu(picked),
            _ => self.bar_menu(picked),
        });
        // The menu took the keyboard, so a Start menu behind it has closed as well.
        self.check_cover();
        self.refresh();
    }

    fn app_menu(&mut self, pin: &Pin, picked: Option<usize>) -> Option<Vec<menu::Item>> {
        let place = self.pins.iter().position(|p| p.key == pin.key);
        let windows = self.item(&pin.key).map_or(vec![], |i| i.windows.clone());
        let Some(id) = picked else {
            let mut all = vec![item(1, "\u{E8A7}", if windows.is_empty() { format!("Open {}", pin.name) } else { format!("New {} window", pin.name) }), line()];
            all.push(if place.is_some() { item(2, "\u{E77A}", "Unpin from the bar") } else { item(2, "\u{E718}", "Pin to the bar") });
            if let Some(n) = place {
                all.push(item(3, "\u{E72B}", "Move left").grey(n == 0));
                all.push(item(4, "\u{E72A}", "Move right").grey(n + 1 == self.pins.len()));
            }
            if !windows.is_empty() {
                all.extend([line(), item(5, "\u{E711}", if windows.len() > 1 { "Close all windows" } else { "Close window" })]);
            }
            return Some(all);
        };
        match (id, place) {
            (1, _) if self.item(&pin.key).is_some() => self.start_app(&pin.key),
            (1, _) => taskbar::launch(&pin.open, &pin.args),
            (2, Some(n)) => _ = self.pins.remove(n),
            (2, None) => self.pins.push(pin.clone()),
            (3, Some(n)) if n > 0 => self.pins.swap(n, n - 1),
            (4, Some(n)) if n + 1 < self.pins.len() => self.pins.swap(n, n + 1),
            (5, _) => windows.iter().for_each(|w| taskbar::close(w.id)),
            _ => {}
        }
        if matches!(id, 2..=4) {
            self.save_pins();
        }
        None
    }

    fn bar_menu(&mut self, picked: Option<usize>) -> Option<Vec<menu::Item>> {
        match picked {
            None => {}
            Some(id @ (1 | 2)) => {
                system::set_setting("BarTuck", id == 1);
                self.check_cover();
                if self.real {
                    taskbar::put_away(self.view, self.room());
                }
            }
            Some(n) => {
                match n {
                    10 => system::open("taskmgr.exe"),
                    11 => self.start_peek(),
                    12 => {
                        set_wanted(false);
                        QUEUE.with(|q| q.borrow_mut().push(In::Quit));
                    }
                    _ => {}
                }
                return None;
            }
        }
        Some(vec![
            menu::note("When an app fills the screen"),
            item(1, "\u{E740}", "Full screen, bar tucks away").pick(system::setting("BarTuck")),
            item(2, "\u{E75B}", "Apps stop above the bar").pick(!system::setting("BarTuck")),
            line(),
            item(10, "\u{E9D9}", "Task Manager"),
            item(11, "\u{E70E}", "Show the Windows bar for a moment").grey(!self.real),
            line(),
            item(12, "\u{E7E8}", "Turn this bar off").grey(!self.real),
        ])
    }

    /// Shows an app's windows while the pointer rests on it, and puts them away when it has left.
    fn hover(&mut self) {
        let shown = matches!(self.pop, Some(Pop::Windows(_)));
        if (self.pop.is_some() && !(shown && self.by_hover)) || self.game || self.dragging.is_some() {
            return;
        }
        let app = match &self.over {
            Some((Hit::App(k), since)) => Some((k.clone(), since.elapsed())),
            _ => None,
        };
        if self.quiet.is_some() {
            if app.as_ref().map(|a| &a.0) == self.quiet.as_ref() {
                return;
            }
            self.quiet = None;
        }
        let on_it = matches!(&self.over, Some((Hit::Inside | Hit::Window(_) | Hit::CloseWindow(_), _)));
        match app {
            Some((k, _)) if shown && self.last_pop == Pop::Windows(k.clone()) => self.near = Instant::now(),
            // From one app to the next there is nothing to wait for.
            Some((k, rested)) if rested > if shown { Duration::from_millis(70) } else { REST } => {
                if self.item(&k).is_some_and(|i| !i.windows.is_empty()) {
                    if !shown {
                        self.popped = Instant::now();
                    }
                    self.last_pop = Pop::Windows(k.clone());
                    self.pop = Some(Pop::Windows(k));
                    (self.by_hover, self.near) = (true, Instant::now());
                } else if shown {
                    self.close();
                }
            }
            Some(_) => {}
            None if on_it => self.near = Instant::now(),
            None if shown && self.near.elapsed() > LEFT => self.close(),
            None => {}
        }
    }

    /// Closes what is open after a click anywhere else, and puts the Windows bar away again.
    fn watch(&mut self) {
        let down = unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000 != 0 };
        if down && !self.button_was_down && self.pop.is_some() && self.mouse.is_none() && self.popped.elapsed() > Duration::from_millis(250) {
            self.close();
        }
        self.button_was_down = down;
        // An app answered with a window or a menu of its own.
        let front = unsafe { GetForegroundWindow() };
        if self.pop == Some(Pop::Tray) && !front.is_invalid() && front != self.small_front {
            self.close();
        }
        // The levels move with the sound.
        if self.pop == Some(Pop::Volume) && self.voices_asked.elapsed() > Duration::from_millis(80) {
            self.look_voices();
        }
        if self.cover.unsure() {
            self.check_cover();
        }
        if self.covered && !self.game {
            let (p, held) = taskbar::pointer();
            let y = (p.y as f32) / self.scale;
            // Stays while the pointer is on it or on what it opened.
            let inside = self.pop.is_some() || (y > self.height - PILL - BELOW - 14. && p.x < (self.width * self.scale) as i32);
            let at_edge = p.y >= (self.height * self.scale) as i32 - 1 && inside;
            self.edge.watch(at_edge, inside, held, Duration::from_millis(120), Instant::now());
        }
        if let Some(t) = self.peek {
            if taskbar::peeking() {
                self.peek = Some(Instant::now());
            } else if t.elapsed() > Duration::from_secs(2) {
                self.peek = None;
                taskbar::put_away(self.view, self.room());
            }
        }
    }

    // ---- Windows ----

    fn rebuild(&mut self) -> Result<()> {
        unsafe {
            let mon = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
            let (mut dx, mut dy) = (96, 96);
            let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
            self.scale = dx as f32 / 96.;
            let (w, h) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
            (self.width, self.height) = (w as f32 / self.scale, h as f32 / self.scale);
            let tall = (TALL * self.scale) as i32;
            for win in self.glass.iter().map(|g| g.hwnd).chain([self.view, self.hit]) {
                let _ = SetWindowPos(win, Some(HWND_TOPMOST), 0, h - tall, w, tall, SWP_NOACTIVATE);
            }
            // A window can only have one drawing surface, so the old one goes first.
            self.r = None;
            let mut r = Renderer::new(self.view, w as u32, tall as u32, self.scale)?;
            for (open, px) in &self.icons {
                if let Some(p) = px {
                    r.add_image(open, p, taskbar::ICON);
                }
            }
            for (name, px) in &self.small_px {
                r.add_image(name, &px.0, px.1);
            }
            self.r = Some(r);
            self.region.clear();
        }
        Ok(())
    }

    /// Lets clicks between the pills through to whatever is behind.
    fn shape(&mut self) {
        let s = self.scale;
        let px = |r: &Rect| RECT { left: (r.x * s) as i32, top: (r.y * s) as i32, right: ((r.x + r.w) * s) as i32, bottom: ((r.y + r.h) * s) as i32 };
        let now: Vec<RECT> = self.zones.borrow().iter().map(px).collect();
        if now == self.region {
            return;
        }
        unsafe {
            let all = CreateRectRgn(0, 0, 0, 0);
            for r in &now {
                let one = CreateRectRgn(r.left, r.top, r.right, r.bottom);
                CombineRgn(Some(all), Some(all), Some(one), RGN_OR);
                let _ = DeleteObject(one.into());
            }
            // The window owns the region from here on.
            SetWindowRgn(self.hit, Some(all), false);
        }
        self.region = now;
    }

    // ---- Drawing ----

    fn hot(&self, h: &Hit) -> f32 {
        let on = self.over.as_ref().is_some_and(|o| &o.0 == h);
        self.motion.ease(name(("hot", h)), on as u8 as f32, 0., 16.)
    }
    /// Shrinks for a moment after a press.
    fn squeeze(&self, h: &Hit) -> f32 {
        1. - 0.14 * self.motion.ease(name(("press", h)), 0., 0., 11.)
    }
    /// How far below its place an island is. They set out from the pointer one after the other,
    /// and turn around where they are when called back.
    fn sunk(&self, i: usize, at: Rect) -> f32 {
        const DOWN: f32 = PILL + BELOW + 30.;
        let (away, since, x) = self.turned.get();
        let ready = self.motion.still || since.elapsed().as_secs_f32() >= motion::wave((at.x - x).max(x - at.x - at.w).max(0.));
        if !ready {
            self.motion.keep();
        }
        let id = name(("bar", i));
        let to = if away == ready { DOWN } else { 0. };
        // Going away never swings back into sight.
        if to > 0. { self.motion.ease(id, to, DOWN, 17.) } else { self.motion.spring(id, to, DOWN) }
    }
    /// The light that spreads from a click.
    fn bloom(&self, r: &Renderer, h: &Hit, at: Rect, radius: f32, a: f32) {
        let Some((_, p, since)) = self.blooms.iter().find(|b| &b.0 == h) else { return };
        let t = since.elapsed().as_secs_f32() / BLOOM;
        if t >= 1. || self.motion.still {
            return;
        }
        self.motion.keep();
        let size = 8. + at.w.max(at.h) * 1.4 * motion::out(t);
        let _ = r.glow(at, radius, *p, size, mix(self.accent, WHITE, 0.55), a * 0.55 * (1. - t).powf(1.4));
    }
    /// Tinted glass, or solid colour where there is none.
    fn pane(&self, r: &Renderer, at: Rect, radius: f32, a: f32, colour: f32) {
        r.round(at, radius, mix(DARK, self.accent, colour), a * if self.glass.is_some() { TINT } else { 1. });
        self.panes.borrow_mut().push((at, radius, a));
    }
    fn pill(&self, r: &Renderer, at: Rect, hot: f32) {
        self.pane(r, at, PILL / 2., 1., 0.13 + 0.1 * hot);
        r.outline(Rect::new(at.x + 0.5, at.y + 0.5, at.w - 1., at.h - 1.), PILL / 2., WHITE, 0.15 + 0.06 * hot, 1.);
        self.zones.borrow_mut().push(Rect { h: TALL - at.y, ..at });
    }
    fn round_button(&self, r: &Renderer, x: f32, y: f32, h: Hit, inside: impl Fn(Rect, f32)) {
        let hot = self.hot(&h);
        let at = Rect::new(x, y - 2. * hot, PILL, PILL);
        r.squish(at, self.squeeze(&h));
        self.pill(r, at, hot);
        self.bloom(r, &h, at, PILL / 2., 1.);
        inside(at, hot);
        r.unsquish();
        self.hits.borrow_mut().push((Rect::new(x, y, PILL, PILL), h));
    }

    fn draw(&self) -> Result<()> {
        let Some(r) = &self.r else { return Ok(()) };
        r.begin();
        self.paint(r)?;
        r.end()
    }

    fn paint(&self, r: &Renderer) -> Result<()> {
        self.motion.begin();
        self.hits.borrow_mut().clear();
        self.zones.borrow_mut().clear();
        self.panes.borrow_mut().clear();
        self.shots.borrow_mut().clear();
        let m = &self.motion;
        let tucked = self.tucked() && !self.game && self.peek.is_none();
        self.draw_handle(r, m.ease(name("handle"), tucked as u8 as f32, 0., 12.));
        let away = self.game || self.peek.is_some() || tucked;
        if self.turned.get().0 != away {
            let x = if self.edge.is_out() || self.tucked() { taskbar::pointer().0.x as f32 / self.scale } else { self.width / 2. };
            self.turned.set((away, Instant::now(), x.clamp(0., self.width)));
        }
        let (w, white) = (self.width, WHITE);

        // Where everything goes, so all shadows can be drawn first.
        let clock_w = 32. + r.width(&self.date, Font::Body) + 8. + r.width(&self.time, Font::Time);
        let mut clock = Rect::new(w - SIDE - clock_w, TOP, clock_w, PILL);
        let charge = self.battery.map(|b| format!("{}%", b.level));
        // The icon, its number and some air.
        let charge_w = charge.as_ref().map_or(0., |t| 24. + r.width(t, Font::Time) + 18.);
        let mut tray = Rect::new(clock.x - GAP - 112. - charge_w, TOP, 112. + charge_w, PILL);
        let n = self.items.len() as f32;
        let room = w - 2. * (w - tray.x + GAP).max(SIDE + 2. * PILL + 2. * GAP);
        let cell = (CELL + 3.).min((room - 11.) / n.max(1.));
        let mid_w = m.ease(name("mid"), 11. + n * cell, 11. + n * cell, 14.);
        let mut mid = Rect::new((w - mid_w) / 2., TOP, mid_w, PILL);
        let pill_at = |x| Rect::new(x, TOP, PILL, PILL);
        let (mut start, mut find) = (pill_at(SIDE), pill_at(SIDE + PILL + GAP));
        for (i, p) in [&mut start, &mut find, &mut mid, &mut tray, &mut clock].into_iter().enumerate() {
            p.y += self.sunk(i, *p);
        }
        self.gone.set([start, find, mid, tray, clock].iter().all(|p| p.y > TALL + 15.));
        if self.gone.get() {
            return Ok(());
        }
        let mut all = vec![start, find, tray, clock];
        if n > 0. {
            all.push(mid);
        }
        r.shadows(&all, PILL / 2., 8., if self.glass.is_some() { 0.24 } else { 0.42 })?;

        self.round_button(r, start.x, start.y, Hit::Start, |b, hot| {
            let c = mix(self.accent, white, 0.25 * hot);
            for (dx, dy) in [(0., 0.), (9.5, 0.), (0., 9.5), (9.5, 9.5)] {
                r.round(Rect::new(b.x + 13.25 + dx, b.y + 13.25 + dy, 8., 8.), 1.6, c, 1.);
            }
        });
        self.round_button(r, find.x, find.y, Hit::Search, |b, _| r.text("\u{E721}", Font::Icon, Center, b, white, 0.95));

        if n > 0. {
            self.pill(r, mid, 0.);
        }
        for (i, item) in self.items.iter().enumerate() {
            self.draw_app(r, item, mid.x + 7. + i as f32 * cell, mid.y, cell - 3.);
        }

        // Small icons, network, volume, and on a laptop its battery.
        self.pill(r, tray, 0.);
        let net = match self.net {
            Net::None => "\u{F384}",
            Net::Cable => "\u{E839}",
            Net::Wifi(b) => ["\u{E871}", "\u{E872}", "\u{E873}", "\u{E874}", "\u{E701}"][(b as usize).clamp(1, 5) - 1],
        };
        let sound = speaker(self.volume);
        for (i, (h, icon)) in [(Hit::Tray, "\u{E70E}"), (Hit::Net, net), (Hit::Volume, sound)].into_iter().enumerate() {
            let at = Rect::new(tray.x + 5. + i as f32 * 34., tray.y + 5., 34., 34.);
            r.round(at, 17., white, 0.11 * self.hot(&h));
            self.bloom(r, &h, at, 17., 1.);
            r.squish(at, self.squeeze(&h));
            r.text(icon, Font::Icon, Center, at, white, 0.95);
            r.unsquish();
            self.hits.borrow_mut().push((Rect::new(at.x, tray.y, 34., PILL), h));
        }
        if let (Some(b), Some(text)) = (self.battery, &charge) {
            let at = Rect::new(tray.x + 107., tray.y + 5., charge_w, 34.);
            let c = if b.low() { crate::RED } else { white };
            r.round(at, 17., white, 0.11 * self.hot(&Hit::Battery));
            self.bloom(r, &Hit::Battery, at, 17., 1.);
            r.text(b.icon(), Font::Icon, Center, Rect::new(at.x + 7., at.y, 20., at.h), c, 0.95);
            r.text(text, Font::Time, Right, Rect::new(at.x + 26., at.y, at.w - 36., at.h), c, 0.95);
            self.hits.borrow_mut().push((Rect::new(at.x, tray.y, at.w, PILL), Hit::Battery));
        }

        self.pill(r, clock, self.hot(&Hit::Clock));
        self.bloom(r, &Hit::Clock, clock, PILL / 2., 1.);
        let inside = Rect::new(clock.x + 16., clock.y, clock.w - 32., PILL);
        r.text(&self.date, Font::Body, Left, Rect { w: inside.w + 4., ..inside }, white, 0.62);
        r.text(&self.time, Font::Time, Right, inside, white, 1.);
        self.hits.borrow_mut().push((clock, Hit::Clock));
        // Something came that nobody has looked at.
        let k = 3.5 * m.ease(name("unseen"), (self.unseen > 0) as u8 as f32, 0., 14.);
        r.round(Rect::new(clock.x + clock.w - 13. - k, clock.y + 10. - k, 2. * k, 2. * k), k, self.accent, (k / 3.5).min(1.));

        self.draw_tip(r, mid.x, cell, mid.y);
        let open = m.ease(name("pop"), self.pop.is_some() as u8 as f32, 0., 15.);
        if open > 0.01 {
            self.draw_pop(r, open, mid.x, cell, tray)?;
        }
        Ok(())
    }

    /// What is left of the bar while an app has its place: a thin line, brighter when an app calls.
    fn draw_handle(&self, r: &Renderer, a: f32) {
        let calls = !self.calls.is_empty();
        let w = self.motion.ease(name("handle w"), if calls { 190. } else { 110. }, 110., 10.);
        let at = Rect::new((self.width - w) / 2., TALL - 6., w, 3.5);
        r.round(Rect::new(at.x - 1., at.y - 1., at.w + 2., at.h + 2.), 2.75, DARK, 0.45 * a);
        r.round(at, 1.75, if calls { ALERT } else { mix(self.accent, WHITE, 0.35) }, a * if calls { 1. } else { 0.75 });
    }

    fn draw_app(&self, r: &Renderer, item: &Item, x: f32, y: f32, w: f32) {
        let (m, key) = (&self.motion, &item.pin.key);
        let hit = Hit::App(key.clone());
        let x = m.ease(name(("x", key)), x, x, 16.);
        let born = m.spring(name(("born", key)), 1., 0.4);
        // Icons grow towards the pointer, and their neighbours a little with them.
        let along = self.mouse.filter(|p| p.1 >= TOP && matches!(&self.over, Some((Hit::App(_), _))));
        let near = m.ease(name(("near", key)), along.map_or(0., |p| motion::near(p.0 - x - w / 2., 2.1 * CELL)), 0., 20.);
        let hop = self.launches.iter().find(|l| &l.key == key).and_then(|l| motion::hop(l.at.elapsed().as_secs_f32(), l.came.unwrap_or(PATIENCE)));
        if hop.is_some() {
            m.keep();
        }
        let hop = hop.filter(|_| !m.still).unwrap_or(0.) * 13.;
        let push = m.bounce(name(("press", &hit)), 0., 0.);
        let front = item.windows.iter().any(|w| w.id == self.front);
        let calls = item.windows.iter().any(|w| self.calls.contains(&w.id));
        let on = m.ease(name(("on", key)), front as u8 as f32, 0., 14.);
        let cell = Rect::new(x, y + 2., w, PILL - 4.);
        r.round(cell, 13., WHITE, 0.11 * on + if calls { 0.08 } else { 0. });
        self.bloom(r, &hit, cell, 13., 1.);
        let side = 28f32.min(w - 4.);
        let icon = Rect::new(x + (w - side) / 2., y + (PILL - side) / 2. - 1. - 1.5 * near - hop, side, side);
        // It gives way to a click and swings back, and stretches a little in the air.
        let (grow, air) = (born * (1. + 0.34 * near), hop / 13. * 0.05);
        r.stretch(icon, grow * (1. + 0.1 * push - air), grow * (1. - 0.2 * push + air));
        if !r.image(&item.pin.open, icon, born.min(1.)) {
            // No picture yet, or none at all: its first letter.
            r.round(icon, 8., mix(DARK, self.accent, 0.5), 1.);
            let letter: String = item.pin.name.chars().take(1).flat_map(char::to_uppercase).collect();
            r.text(&letter, Font::Title, Center, icon, WHITE, 0.9);
        }
        self.draw_unread(r, key, icon);
        r.unsquish();
        let running = !item.windows.is_empty();
        let long = m.ease(name(("dot", key)), if front || calls { 16. } else if running { 5. } else { 0. }, 0., 14.);
        let c = if calls { ALERT } else { mix(WHITE, self.accent, on) };
        r.round(Rect::new(x + (w - long) / 2., y + PILL - 5., long, 3.), 1.5, c, 0.6 + 0.4 * on.max(calls as u8 as f32));
        self.hits.borrow_mut().push((Rect::new(x - 1.5, y, w + 3., PILL), hit));
    }

    /// How many messages wait, in the corner of the app's icon.
    fn draw_unread(&self, r: &Renderer, key: &str, icon: Rect) {
        let n = self.unread.get(key).copied().unwrap_or(0);
        let k = self.motion.spring(name(("unread", key)), (n > 0) as u8 as f32, 0.);
        if k < 0.05 {
            return;
        }
        // On a very full bar there is only room for a dot.
        if icon.w < 22. {
            let at = Rect::new(icon.x + icon.w - 5. * k, icon.y - 1., 6. * k, 6. * k);
            return r.round(at, 3. * k, UNREAD, k.min(1.));
        }
        let text = if n > 99 { "99+".into() } else { n.to_string() };
        let (h, w) = (15. * k, (r.width(&text, Font::Tiny) + 8.).max(15.) * k);
        // It grows to the left of the corner, so that it stays off the next icon.
        let mid = (icon.x + icon.w + 4. - w / 2. / k, icon.y + 4.);
        let at = Rect::new(mid.0 - w / 2., mid.1 - h / 2., w, h);
        r.round(Rect::new(at.x - 1.5, at.y - 1.5, w + 3., h + 3.), h / 2. + 1.5, DARK, 0.9 * k.min(1.));
        r.round(at, h / 2., UNREAD, k.min(1.));
        // On its way out there is no number any more.
        if n > 0 {
            r.text(&text, Font::Tiny, Center, at, WHITE, k.min(1.));
        }
    }

    /// The app's name after resting on it.
    fn draw_tip(&self, r: &Renderer, mid: f32, cell: f32, y: f32) {
        let over = self.over.as_ref().filter(|o| self.pop.is_none() && o.1.elapsed() > Duration::from_millis(350));
        let windows = |i: &Item| !i.windows.is_empty();
        for (i, item) in self.items.iter().enumerate() {
            // Open apps show their windows instead.
            let on = !windows(item) && over.is_some_and(|o| o.0 == Hit::App(item.pin.key.clone()));
            let a = self.motion.ease(name(("tip", &item.pin.key)), on as u8 as f32, 0., 18.);
            if a < 0.02 {
                continue;
            }
            let w = r.width(&item.pin.name, Font::Small).min(260.) + 22.;
            let middle = mid + 7. + i as f32 * cell + (cell - 3.) / 2.;
            let at = Rect::new((middle - w / 2.).clamp(SIDE, self.width - SIDE - w), y - 36. + 6. * (1. - a), w, 27.);
            self.pane(r, at, 13.5, a, 0.16);
            r.outline(at, 13.5, WHITE, 0.1 * a, 1.);
            r.text(&item.pin.name, Font::Small, Center, Rect::new(at.x + 9., at.y, w - 18., at.h), WHITE, a);
        }
    }

    /// Cards next to each other.
    fn across(&self, n: usize) -> usize {
        n.min(((self.width - 2. * SIDE - 16.) / CARD.0) as usize).clamp(1, 5)
    }
    fn real_window(&self, id: isize) -> bool {
        self.thumbs.is_some() && thumbs::has(id)
    }

    fn draw_pop(&self, r: &Renderer, a: f32, mid: f32, cell: f32, tray: Rect) -> Result<()> {
        let what = &self.last_pop;
        let (w, h, x) = match what {
            Pop::Tray => {
                let rows = self.small.len().div_ceil(SMALL).max(1) as f32;
                (16. + SMALL as f32 * 46., 52. + rows * 46., tray.x + 22. - (16. + SMALL as f32 * 46.) / 2.)
            }
            Pop::Start => (START.0, self.start_height(), SIDE),
            Pop::Quick => (QUICK, self.quick_height(), self.width - SIDE - QUICK),
            Pop::Month => {
                let (w, h) = if self.listing { (MONTH, 54. + self.notes_shown() + 50.) } else { (MONTH + day::WIDE, self.month_height()) };
                let w = self.motion.ease(name("month w"), w, w, 16.);
                (w, h, self.width - SIDE - w)
            }
            Pop::Search => (440., 66. + self.rows.len() as f32 * 48. + if self.rows.is_empty() { 26. } else { 8. }, SIDE),
            Pop::Volume => {
                let n = self.voices.len().min(VOICES) as f32;
                (340., 116. + n * VOICE + if n > 0. { 12. } else { 0. }, self.width - SIDE - 340.)
            }
            Pop::Windows(k) => {
                let i = self.items.iter().position(|i| &i.pin.key == k).unwrap_or(0) as f32;
                let n = self.item(k).map_or(0, |i| i.windows.len()).clamp(1, CARDS);
                let across = self.across(n);
                let w = 16. + across as f32 * CARD.0;
                (w, 16. + n.div_ceil(across) as f32 * CARD.1, mid + 7. + i * cell + cell / 2. - w / 2.)
            }
        };
        let h = self.motion.ease(name("pop h"), h, h, 20.);
        let x = x.clamp(SIDE, self.width - SIDE - w);
        // Moving on to the next app, the same panel glides along.
        let (w, x) = if matches!(what, Pop::Windows(_)) {
            (self.motion.ease(name("cards w"), w, w, 20.), self.motion.ease(name("cards x"), x, x, 20.))
        } else {
            (w, x)
        };
        let at = Rect::new(x, TOP - 10. - h + 14. * (1. - a), w, h);
        let live = self.pop.is_some();
        if live {
            self.zones.borrow_mut().push(at);
            self.hits.borrow_mut().push((at, Hit::Inside));
        }
        r.shadows(&[at], 22., 14., 0.4 * a)?;
        self.pane(r, at, 22., a, 0.12);
        // A bit more tint than on the pills: there is more to read here.
        r.round(at, 22., DARK, 0.25 * a);
        r.outline(Rect::new(at.x + 0.5, at.y + 0.5, at.w - 1., at.h - 1.), 22., WHITE, 0.15 * a, 1.);
        r.clip(at);
        let add = |rect, h| {
            if live {
                self.hits.borrow_mut().push((rect, h));
            }
        };
        match what {
            Pop::Search | Pop::Start => {
                let line = Rect::new(at.x + 50., at.y + 14., w - 70., 38.);
                r.text("\u{E721}", Font::Icon, Center, Rect::new(at.x + 14., line.y, 30., 38.), self.accent, a);
                if self.line.string().is_empty() {
                    r.text("|", Font::Title, Left, Rect { x: line.x - 2., ..line }, WHITE, a * 0.8);
                    r.text(if *what == Pop::Start { "Type to search" } else { "Find an app" }, Font::Title, Left, Rect { x: line.x + 5., ..line }, WHITE, a * 0.45);
                    if *what == Pop::Start {
                        self.draw_tiles(r, at, a, &add);
                    }
                    let a = if *what == Pop::Start { 0. } else { a };
                    r.text("You can also type a sum like 48 * 12, or 5 km to miles", Font::Small, Left, Rect::new(at.x + 20., at.y + 56., w - 40., 20.), WHITE, a * 0.5);
                } else {
                    r.text(&self.line.with_caret(), Font::Title, Left, line, WHITE, a);
                }
                for (i, row) in self.rows.iter().enumerate() {
                    let rect = Rect::new(at.x + 8., at.y + 64. + i as f32 * 48., w - 16., 46.);
                    let on = self.motion.ease(name(("row", i)), (i == self.row) as u8 as f32, 0., 22.);
                    r.round(rect, 14., WHITE, a * 0.1 * on);
                    let (icon, label, hint) = match row {
                        Row::App(f) => (Err(&f.target), f.name.clone(), "Open"),
                        Row::Sum(s) => (Ok("\u{E8EF}"), format!("= {s}"), "Copy"),
                        Row::Web(s) => (Ok("\u{E774}"), format!("Search the web for \u{201C}{s}\u{201D}"), ""),
                    };
                    let pic = Rect::new(rect.x + 11., rect.y + 9., 28., 28.);
                    match icon {
                        Ok(glyph) => r.text(glyph, Font::Icon, Center, pic, self.accent, a),
                        Err(open) if r.image(open, pic, a) => {}
                        Err(_) => r.round(pic, 8., mix(DARK, self.accent, 0.4), a),
                    }
                    r.text(&label, Font::Time, Left, Rect::new(rect.x + 51., rect.y, rect.w - 105., 46.), WHITE, a);
                    r.text(hint, Font::Small, Right, Rect::new(rect.x + rect.w - 60., rect.y, 46., 46.), WHITE, a * 0.5 * on);
                    add(rect, Hit::Row(i));
                }
            }
            Pop::Tray => {
                let mut told = "";
                for (i, s) in self.small.iter().enumerate() {
                    let b = Rect::new(at.x + 8. + (i % SMALL) as f32 * 46., at.y + 8. + (i / SMALL) as f32 * 46., 46., 46.);
                    let h = Hit::Small(i);
                    let hot = self.hot(&h);
                    if self.over.as_ref().is_some_and(|o| o.0 == h) {
                        told = s.tip.lines().next().unwrap_or("");
                    }
                    r.round(Rect::new(b.x + 2., b.y + 2., 42., 42.), 13., WHITE, a * (0.05 + 0.1 * hot));
                    let pic = Rect::new(b.x + 13., b.y + 13. - 1.5 * hot, 20., 20.);
                    r.squish(pic, self.squeeze(&h) * (1. + 0.1 * hot));
                    if !r.image(&s.picture(), pic, a) {
                        r.round(pic, 6., WHITE, 0.15 * a);
                    }
                    r.unsquish();
                    add(b, h);
                }
                let line = Rect::new(at.x + 14., at.y + h - 38., w - 28., 28.);
                let (text, ink) = match told {
                    "" if self.small.is_empty() => ("No small icons right now", 0.55),
                    "" => ("Right-click for options", 0.45),
                    t => (t, 0.95),
                };
                r.text(text, Font::Small, Center, line, WHITE, ink * a);
            }
            Pop::Volume => {
                let (v, mute) = self.volume.unwrap_or((0., true));
                r.text("Volume", Font::Time, Left, Rect::new(at.x + 20., at.y + 12., 120., 26.), WHITE, a);
                let number = if mute { "Muted".into() } else { format!("{:.0}%", v * 100.) };
                r.text(&number, Font::Time, Right, Rect::new(at.x + w - 120., at.y + 12., 100., 26.), WHITE, a * 0.7);
                let b = Rect::new(at.x + 13., at.y + 40., 36., 36.);
                r.round(b, 18., WHITE, a * 0.11 * self.hot(&Hit::Mute));
                r.text(speaker(self.volume), Font::Icon, Center, b, WHITE, a * 0.95);
                add(b, Hit::Mute);
                let track = Rect::new(at.x + 52., b.y, w - 66., 36.);
                let (left, long, cy) = (track.x + 8., track.w - 16., track.y + 18.);
                let part = if mute { 0. } else { v };
                r.round(Rect::new(left, cy - 3., long, 6.), 3., WHITE, a * 0.17);
                r.round(Rect::new(left, cy - 3., long * part, 6.), 3., self.accent, a);
                let k = 7. + 1.5 * self.hot(&Hit::Slider);
                r.round(Rect::new(left + long * part - k, cy - k, 2. * k, 2. * k), k, WHITE, a);
                add(track, Hit::Slider);
                for (i, v) in self.voices.iter().take(VOICES).enumerate() {
                    let y = at.y + 86. + i as f32 * VOICE;
                    if i == 0 {
                        r.round(Rect::new(at.x + 20., y - 4., w - 40., 1.), 0.5, WHITE, a * 0.1);
                    }
                    let (set, quiet) = (Hit::Voice(v.key.clone()), Hit::VoiceMute(v.key.clone()));
                    let dim = if v.playing { 1. } else { 0.6 };
                    let b = Rect::new(at.x + 13., y + 7., 36., 36.);
                    r.round(b, 18., WHITE, a * 0.11 * self.hot(&quiet));
                    let pic = Rect::new(b.x + 7., b.y + 7., 22., 22.);
                    r.squish(b, self.squeeze(&quiet));
                    let fade = a * if v.mute { 0.35 } else { dim };
                    if v.open.is_empty() || !r.image(&v.open, pic, fade) {
                        r.text("\u{E7F5}", Font::Icon, Center, b, WHITE, fade);
                    }
                    if v.mute {
                        r.round(Rect::new(b.x + 19., b.y + 19., 17., 17.), 8.5, DARK, a);
                        r.squish(Rect::new(b.x + 19., b.y + 19., 17., 17.), 0.7);
                        r.text("\u{E74F}", Font::Icon, Center, Rect::new(b.x + 15.5, b.y + 15.5, 24., 24.), ALERT, a);
                        r.unsquish();
                    }
                    r.unsquish();
                    add(b, quiet);
                    let track = Rect::new(at.x + 52., y + 18., w - 66., 28.);
                    let (left, long, cy) = (track.x + 8., track.w - 16., y + 33.);
                    r.text(&v.name, Font::Small, Left, Rect::new(left, y + 5., long - 56., 20.), WHITE, a * dim * 0.95);
                    let number = if v.mute { "Muted".into() } else { format!("{:.0}%", v.volume * 100.) };
                    r.text(&number, Font::Small, Right, Rect::new(left + long - 56., y + 5., 56., 20.), WHITE, a * 0.6);
                    let part = if v.mute { 0. } else { v.volume };
                    r.round(Rect::new(left, cy - 2.5, long, 5.), 2.5, WHITE, a * 0.15);
                    r.round(Rect::new(left, cy - 2.5, long * part, 5.), 2.5, self.accent, a * 0.5 * dim);
                    // The bright part moves with what the app plays.
                    let loud = self.motion.ease(name(("loud", &v.key)), part * v.peak.sqrt().min(1.), 0., 16.);
                    r.round(Rect::new(left, cy - 2.5, long * loud, 5.), 2.5, self.accent, a);
                    let k = 5.5 + 1.5 * self.hot(&set);
                    r.round(Rect::new(left + long * part - k, cy - k, 2. * k, 2. * k), k, WHITE, a * if v.playing { 1. } else { 0.8 });
                    add(track, set);
                }
                let link = Rect::new(at.x + 13., at.y + h - 36., 110., 26.);
                r.text("Sound settings", Font::Small, Left, Rect { x: link.x + 7., ..link }, WHITE, a * (0.55 + 0.4 * self.hot(&Hit::SoundSettings)));
                add(link, Hit::SoundSettings);
            }
            Pop::Quick => self.draw_quick(r, at, a, &add),
            Pop::Month => {
                // The two lie side by side, and the panel moves over from one to the other.
                let on = self.listing as u8 as f32;
                let t = self.motion.ease(name("listing"), on, on, 14.);
                let none = |_: Rect, _: Hit| {};
                if t < 0.99 {
                    let month = Rect { x: at.x - w * t, w: MONTH, h: self.month_height(), ..at };
                    let add: &dyn Fn(Rect, Hit) = if self.listing { &none } else { &add };
                    self.draw_month(r, month, a * (1. - t), add);
                    self.draw_side(r, Rect { x: month.x + MONTH, w: day::WIDE, ..month }, a * (1. - t), add);
                }
                if t > 0.01 {
                    let list = Rect { x: at.x + w * (1. - t), w: MONTH, ..at };
                    self.draw_notes(r, list, a * t, if self.listing { &add } else { &none });
                }
            }
            Pop::Windows(k) => {
                let item = self.item(k);
                let windows = item.map_or(&[][..], |i| &i.windows);
                let across = self.across(windows.len().clamp(1, CARDS));
                for (i, win) in windows.iter().take(CARDS).enumerate() {
                    let rect = Rect::new(at.x + 8. + (i % across) as f32 * CARD.0, at.y + 8. + (i / across) as f32 * CARD.1, CARD.0, CARD.1);
                    let (h, x) = (Hit::Window(win.id), Hit::CloseWindow(win.id));
                    let hot = self.hot(&h).max(self.hot(&x));
                    let here = win.id == self.front;
                    let card = Rect::new(rect.x + 2., rect.y + 2., rect.w - 4., rect.h - 4.);
                    r.round(card, 15., WHITE, a * (0.1 * hot + if here { 0.06 } else { 0. }));
                    self.bloom(r, &h, card, 15., a);
                    if here {
                        r.round(Rect::new(rect.x + 13., rect.y + 17., 5., 5.), 2.5, self.accent, a);
                    }
                    let left = if here { 25. } else { 13. };
                    r.text(&win.title, Font::Small, Left, Rect::new(rect.x + left, rect.y + 5., rect.w - left - 38., 29.), WHITE, a);
                    let cross = Rect::new(rect.x + rect.w - 34., rect.y + 6., 27., 27.);
                    r.round(cross, 13.5, WHITE, a * 0.16 * self.hot(&x));
                    r.text("\u{E711}", Font::Icon, Center, cross, WHITE, a * 0.8 * hot);
                    let room = Rect::new(rect.x + 11., rect.y + 38., rect.w - 22., rect.h - 49.);
                    r.round(room, 7., [0.; 3], a * 0.28);
                    if self.real_window(win.id) {
                        self.shots.borrow_mut().push((win.id, Rect::new(room.x + 1., room.y + 1., room.w - 2., room.h - 2.), if a > 0.6 { (a - 0.6) / 0.4 } else { 0. }));
                    } else if let Some(i) = item {
                        // Minimised: Windows has no picture of it.
                        r.image(&i.pin.open, Rect::new(room.x + room.w / 2. - 18., room.y + room.h / 2. - 18., 36., 36.), a * 0.75);
                    }
                    add(rect, h);
                    add(cross, x);
                }
            }
        }
        r.unclip();
        Ok(())
    }
}

impl Bar {
    fn draw_tiles(&self, r: &Renderer, at: Rect, a: f32, add: &dyn Fn(Rect, Hit)) {
        let grid = Rect::new(at.x + 12., at.y + ABOVE, at.w - 24., at.h - ABOVE - FOOT);
        let up = self.motion.ease(name("scroll"), self.scroll, self.scroll, 18.);
        r.clip(grid);
        for (cell, what) in self.cells().0 {
            let cell = Rect::new(grid.x + cell.x, grid.y + cell.y - up, cell.w, cell.h);
            let (top, end) = (cell.y.max(grid.y), (cell.y + cell.h).min(grid.y + grid.h));
            if end - top < 1. {
                continue;
            }
            let wide = cell.w;
            let (h, open, label) = match what {
                Cell_::Head(t) => {
                    r.text(t, Font::Time, Left, cell, WHITE, 0.62 * a);
                    continue;
                }
                Cell_::Pin(i) => (Hit::Pinned(i), &self.pins[i].open, &self.pins[i].name),
                Cell_::File(i) => (Hit::File(i), &self.recent[i].target, &self.recent[i].name),
                Cell_::App(i) => (Hit::Tile(i), &self.all[i].target, &self.all[i].name),
            };
            let hot = self.hot(&h);
            if let Cell_::File(_) = what {
                r.round(Rect::new(cell.x + 2., cell.y + 1., wide - 4., cell.h - 2.), 12., WHITE, 0.1 * hot * a);
                let pic = Rect::new(cell.x + 12., cell.y + 9., 24., 24.);
                if !r.image(open, pic, a) {
                    r.text("\u{E7C3}", Font::Icon, Center, pic, WHITE, 0.7 * a);
                }
                r.text(label, Font::Body, Left, Rect::new(cell.x + 46., cell.y, wide - 58., cell.h), WHITE, 0.92 * a);
                add(Rect::new(cell.x, top, wide, end - top), h);
                continue;
            }
            r.round(Rect::new(cell.x + 2., cell.y + 2., wide - 4., TILE - 4.), 14., WHITE, 0.1 * hot * a);
            let pic = Rect::new(cell.x + (wide - 36.) / 2., cell.y + 13. - 2. * hot, 36., 36.);
            r.squish(pic, self.squeeze(&h) * (1. + 0.06 * hot));
            if !r.image(open, pic, a) {
                r.round(pic, 9., WHITE, 0.08 * a);
            }
            r.unsquish();
            r.text(label, Font::Small, Center, Rect::new(cell.x + 6., cell.y + 55., wide - 12., 20.), WHITE, 0.9 * a);
            add(Rect::new(cell.x, top, wide, end - top), h);
        }
        r.unclip();
        let most = self.scroll_most();
        if most > 0. {
            let long = (grid.h * grid.h / (most + grid.h)).max(30.);
            r.round(Rect::new(at.x + at.w - 8., grid.y + (grid.h - long) * up / most, 3., long), 1.5, WHITE, 0.25 * a);
        }

        // The lower edge: files, settings, and power, which unfolds into its choices.
        let y = at.y + at.h - FOOT;
        r.round(Rect::new(at.x + 16., y, at.w - 32., 1.), 0.5, WHITE, 0.1 * a);
        let button = |x: f32, icon: &str, h: Hit| {
            let b = Rect::new(x, y + 10., 38., 38.);
            r.round(b, 19., WHITE, 0.13 * self.hot(&h) * a);
            r.squish(b, self.squeeze(&h));
            r.text(icon, Font::Icon, Center, b, WHITE, 0.95 * a);
            r.unsquish();
            add(b, h);
        };
        button(at.x + at.w - 52., if self.power { "\u{E711}" } else { "\u{E7E8}" }, Hit::Power);
        if self.power {
            let mut x = at.x + 14.;
            for (i, (icon, label)) in [("\u{E72E}", "Lock"), ("\u{E708}", "Sleep"), ("\u{E777}", "Restart"), ("\u{E7E8}", "Shut down")].into_iter().enumerate() {
                let sure = self.sure == Some(i);
                let label = if sure { "Click again" } else { label };
                let w = r.width(label, Font::Time) + 46.;
                let (b, h) = (Rect::new(x, y + 11., w, 36.), Hit::PowerDo(i));
                r.round(b, 18., if sure { ALERT } else { WHITE }, a * if sure { 0.9 } else { 0.07 + 0.1 * self.hot(&h) });
                let ink = if sure { DARK } else { WHITE };
                r.text(icon, Font::Icon, Center, Rect::new(b.x + 10., b.y, 22., 36.), ink, a);
                r.text(label, Font::Time, Left, Rect::new(b.x + 35., b.y, w - 38., 36.), ink, a);
                add(b, h);
                x += w + 7.;
            }
        } else {
            let name = quick::user();
            let face = Rect::new(at.x + 20., y + 14., 30., 30.);
            r.round(face, 15., self.accent, a);
            r.text(&name.chars().take(1).collect::<String>().to_uppercase(), Font::Time, Center, face, ink(self.accent), a);
            r.text(&name, Font::Time, Left, Rect::new(face.x + 40., y + 10., 220., 38.), WHITE, a);
            button(at.x + at.w - 178., "\u{E8B7}", Hit::Files);
            button(at.x + at.w - 136., "\u{E713}", Hit::Settings);
            button(at.x + at.w - 94., "\u{E72E}", Hit::PowerDo(0));
        }
    }
}

/// Dark or white, whichever reads better on a colour.
pub fn ink(c: Rgb) -> Rgb {
    if 0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2] > 0.5 { DARK } else { WHITE }
}

impl Bar {
    fn draw_month(&self, r: &Renderer, at: Rect, a: f32, add: &dyn Fn(Rect, Hit)) {
        let c = &self.calendar;
        let (left, wide) = (at.x + PAD, at.w - 2. * PAD);
        r.text(&self.time, Font::Big, Left, Rect::new(left + 6., at.y + 12., wide, 44.), WHITE, a);
        let (y, m, d) = crate::ics::date(c.today);
        r.text(&system::date_as(y, m, d, "dddd"), Font::Time, Right, Rect::new(left, at.y + 15., wide - 6., 20.), WHITE, a);
        r.text(&system::date_as(y, m, d, "d MMMM"), Font::Small, Right, Rect::new(left, at.y + 34., wide - 6., 18.), WHITE, a * 0.6);

        // The month, with its arrows; another month than this one has a way back.
        let y = at.y + 66.;
        r.round(Rect::new(left, y - 3., wide, 1.), 0.5, WHITE, a * 0.1);
        let away = self.motion.ease(name("away"), (c.month != c.today_month()) as u8 as f32, 0., 14.);
        r.text(&c.title(), Font::Time, Left, Rect::new(left + 6., y, wide - 140., 34.), WHITE, a);
        let back = Rect::new(left + wide - 132., y + 5., 58., 24.);
        r.round(back, 12., self.accent, a * away * (0.2 + 0.12 * self.hot(&Hit::Today)));
        r.text("Today", Font::Small, Center, back, WHITE, a * away);
        if away > 0.5 {
            add(back, Hit::Today);
        }
        for (dx, icon, h) in [(68., "\u{E76B}", Hit::Month(-1)), (34., "\u{E76C}", Hit::Month(1))] {
            let b = Rect::new(left + wide - dx, y, 34., 34.);
            r.round(b, 17., WHITE, a * 0.13 * self.hot(&h));
            r.squish(b, self.squeeze(&h) * 0.8);
            r.text(icon, Font::Icon, Center, b, WHITE, a * 0.85);
            r.unsquish();
            add(b, h);
        }
        let y = y + 36.;
        let cell = wide / 7.;
        for (i, day) in c.weekdays().iter().enumerate() {
            r.text(day, Font::Small, Center, Rect::new(left + i as f32 * cell, y, cell, 22.), WHITE, a * 0.45);
        }
        // The days come in from the side the month lies on.
        let y = y + 22.;
        let off = (c.month as f32 - self.motion.ease(name("month"), c.month as f32, c.month as f32, 13.)).clamp(-1., 1.);
        let (slide, seen) = (off * 34., a * (1. - off.abs()).powi(2));
        let first = c.first();
        for i in 0..calendar::WEEKS * 7 {
            let day = first + i;
            let (n, here) = c.number(day);
            let h = Hit::Day(day);
            let b = Rect::new(left + (i % 7) as f32 * cell, y + (i / 7) as f32 * WEEK, cell, WEEK);
            let spot = Rect::new(b.x + cell / 2. - 15.5 + slide, b.y + 2., 31., 31.);
            let (today, chosen) = (day == c.today, day == c.chosen);
            r.round(spot, 15.5, WHITE, seen * 0.12 * self.hot(&h));
            r.squish(spot, self.squeeze(&h));
            if today {
                r.round(spot, 15.5, self.accent, seen);
            }
            if chosen && !today {
                r.round(spot, 15.5, WHITE, seen * 0.1);
                r.outline(Rect::new(spot.x + 0.75, spot.y + 0.75, 29.5, 29.5), 14.75, self.accent, seen, 1.5);
            }
            let c_ = if today { ink(self.accent) } else { WHITE };
            r.text(&n.to_string(), if today || chosen { Font::Time } else { Font::Body }, Center, spot, c_, seen * if here { 1. } else { 0.3 });
            // A dot in the colour of each calendar with something on that day.
            let on = c.events.get(&day).map_or(&[][..], |e| e);
            let dots: Vec<Source> = events::SOURCES.into_iter().filter(|s| on.iter().any(|e| e.source == *s)).collect();
            for (i, s) in dots.iter().enumerate() {
                let x = spot.x + 16. - dots.len() as f32 * 2.5 + i as f32 * 5.;
                r.round(Rect::new(x, spot.y + 25., 4., 4.), 2., if today { c_ } else { day::colour(*s) }, seen * if here { 1. } else { 0.4 });
            }
            r.unsquish();
            add(b, h);
        }
        // Every notification, also those that came while nobody looked.
        let foot = Rect::new(left, at.y + at.h - 42., wide, 34.);
        let hot = self.hot(&Hit::Missed);
        r.round(foot, 12., WHITE, a * (0.05 + 0.07 * hot));
        r.squish(Rect::new(foot.x + 4., foot.y, 30., 34.), 0.8);
        r.text("\u{EA8F}", Font::Icon, Center, Rect::new(foot.x + 4., foot.y, 30., 34.), WHITE, a * 0.8);
        r.unsquish();
        r.text("Earlier notifications", Font::Small, Left, Rect::new(foot.x + 36., foot.y, wide - 80., 34.), WHITE, a * (0.7 + 0.3 * hot));
        if self.unseen > 0 {
            r.text(&format!("{} new", self.unseen), Font::Small, Right, Rect::new(foot.x, foot.y, wide - 34., 34.), self.accent, a);
        }
        let arrow = Rect::new(foot.x + wide - 32., foot.y, 28., 34.);
        r.squish(arrow, 0.7);
        r.text("\u{E76C}", Font::Icon, Center, arrow, WHITE, a * (0.5 + 0.5 * hot));
        r.unsquish();
        add(foot, Hit::Missed);
    }
    fn draw_notes(&self, r: &Renderer, at: Rect, a: f32, add: &dyn Fn(Rect, Hit)) {
        let (left, wide) = (at.x + PAD, at.w - 2. * PAD);
        let back = Rect::new(left - 4., at.y + 11., 34., 34.);
        r.round(back, 17., WHITE, a * 0.13 * self.hot(&Hit::Back));
        r.squish(back, self.squeeze(&Hit::Back) * 0.8);
        r.text("\u{E76B}", Font::Icon, Center, back, WHITE, a * 0.9);
        r.unsquish();
        r.text("Notifications", Font::Title, Left, Rect::new(left + 36., at.y + 11., wide - 40., 34.), WHITE, a);
        // The name beside the arrow leads back as well.
        add(Rect::new(back.x, back.y, 170., 34.), Hit::Back);

        let (rows, tall) = self.note_rows();
        let list = Rect::new(at.x, at.y + 54., at.w, at.h - 54. - 50.);
        if rows.is_empty() {
            let mid = Rect::new(left, list.y + list.h / 2. - 34., wide, 34.);
            r.text("\u{EA8F}", Font::Icon, Center, mid, WHITE, a * 0.35);
            let line = Rect { y: mid.y + 34., h: 24., ..mid };
            match &self.notes {
                None => {
                    r.text("Let Notch read your notifications", Font::Body, Center, line, mix(self.accent, WHITE, 0.35 * self.hot(&Hit::Allow)), a);
                    add(line, Hit::Allow);
                }
                Some(_) if !self.noted => r.text("Looking\u{2026}", Font::Body, Center, line, WHITE, a * 0.5),
                Some(_) => r.text("You're all caught up", Font::Body, Center, line, WHITE, a * 0.6),
            }
        }
        let down = self.motion.ease(name("notes"), self.down, self.down, 18.);
        let today = calendar::today();
        r.clip(list);
        for (y, head, o) in rows {
            let y = list.y + y - down;
            if y + NOTE < list.y || y > list.y + list.h {
                continue;
            }
            if head {
                let pic = Rect::new(left + 6., y + 8., 18., 18.);
                if o.m.open.is_empty() || !r.image(&o.m.open, pic, a) {
                    r.squish(pic, 0.85);
                    r.text("\u{EA8F}", Font::Icon, Center, Rect::new(pic.x - 5., pic.y - 5., 28., 28.), WHITE, a * 0.7);
                    r.unsquish();
                }
                r.text(&o.m.app, Font::Small, Left, Rect::new(left + 32., y, wide - 40., SENDER), WHITE, a * 0.65);
                continue;
            }
            let (h, x) = (Hit::Note(o.m.id), Hit::NoteGone(o.m.id));
            let near = self.hot(&h).max(self.hot(&x));
            let card = Rect::new(left, y, wide, NOTE - 4.);
            r.round(card, 13., WHITE, a * (0.06 + 0.06 * near));
            self.bloom(r, &h, card, 13., a);
            r.text(&o.m.title, Font::Time, Left, Rect::new(left + 12., y + 6., wide - 100., 20.), WHITE, a);
            r.text(&o.m.text, Font::Small, Left, Rect::new(left + 12., y + 26., wide - 48., 18.), WHITE, a * 0.65);
            r.text(&when(&o.at, today), Font::Small, Right, Rect::new(left, y + 6., wide - 12., 20.), WHITE, a * 0.5 * (1. - near));
            let cross = Rect::new(left + wide - 34., y + 10., 30., 30.);
            r.round(cross, 15., WHITE, a * 0.16 * self.hot(&x));
            r.squish(cross, 0.62 * self.squeeze(&x));
            r.text("\u{E8BB}", Font::Icon, Center, cross, WHITE, a * near);
            r.unsquish();
            // Only the part that shows can be clicked.
            for (b, h) in [(card, h), (cross, x)] {
                let (top, end) = (b.y.max(list.y), (b.y + b.h).min(list.y + list.h));
                if end - top > 4. {
                    add(Rect { y: top, h: end - top, ..b }, h);
                }
            }
        }
        r.unclip();
        if tall > list.h + 1. {
            let long = (list.h * list.h / tall).max(24.);
            r.round(Rect::new(at.x + at.w - 7., list.y + (list.h - long) * down / (tall - list.h), 3., long), 1.5, WHITE, a * 0.25);
        }
        if self.notes.as_ref().is_some_and(|n| !n.is_empty()) {
            let foot = Rect::new(left, at.y + at.h - 42., wide, 34.);
            let hot = self.hot(&Hit::NotesGone);
            r.round(foot, 12., WHITE, a * (0.05 + 0.07 * hot));
            r.text("Clear all", Font::Small, Center, foot, WHITE, a * (0.7 + 0.3 * hot));
            add(foot, Hit::NotesGone);
        }
    }
    fn draw_quick(&self, r: &Renderer, at: Rect, a: f32, add: &dyn Fn(Rect, Hit)) {
        let (q, on) = (&self.quick, ink(self.accent));
        let (left, wide) = (at.x + PAD, at.w - 2. * PAD);
        let mut y = at.y + PAD;
        // The big ones: what it is, what it is connected to, and more behind the arrow.
        let wifi = match (self.net, q.wifi) {
            (Net::Cable, None | Some(false)) => ("\u{E839}", "Ethernet", true),
            (_, None) => ("\u{F384}", "Network", false),
            (_, Some(on)) => ("\u{E701}", "Wi-Fi", on),
        };
        let network = match (wifi.2, self.net) {
            (false, _) => "Off",
            (_, Net::None) => "Not connected",
            _ if q.network.is_empty() => "Connected",
            _ => &q.network,
        };
        let blue = match q.bluetooth {
            None | Some(false) => "Off",
            _ if q.headphones.is_empty() => "On",
            _ => &q.headphones,
        };
        let screen = format!("{:.0} \u{D7} {:.0}", self.width * self.scale, self.height * self.scale);
        let sound = q.outputs.iter().find(|o| o.on).map_or("No output", |o| quick::short(&o.name));
        let plan = if q.plan.is_empty() { "Sleep and screen" } else { &q.plan };
        let tiles = [
            (wifi.0, wifi.1, network, wifi.2, Hit::Radio(Wave::Wifi), Some(Hit::More(Wave::Wifi)), "\u{E76C}"),
            // A PC without Bluetooth has better use for the place.
            if q.bluetooth.is_none() { ("\u{E7F4}", "Display", &screen[..], false, Hit::Screen, None, "\u{E76C}") } else { ("\u{E702}", "Bluetooth", blue, q.bluetooth == Some(true), Hit::Radio(Wave::Bluetooth), Some(Hit::More(Wave::Bluetooth)), "\u{E76C}") },
            ("\u{E7F6}", "Sound", sound, true, Hit::Outputs, None, if self.outputs { "\u{E70E}" } else { "\u{E70D}" }),
            ("\u{E945}", "Power", plan, false, Hit::Plan, None, "\u{E76C}"),
        ];
        let half = (wide - 8.) / 2.;
        for (i, (icon, name, state, lit, h, more, arrow)) in tiles.into_iter().enumerate() {
            let b = Rect::new(left + (i % 2) as f32 * (half + 8.), y + (i / 2) as f32 * (BIG + 8.), half, BIG);
            let (hot, lit) = (self.hot(&h), self.motion.ease(name_of(i), lit as u8 as f32, lit as u8 as f32, 12.));
            r.squish(b, 1. - 0.05 * self.motion.ease(motion::name(("press", &h)), 0., 0., 11.));
            r.round(b, 16., mix(WHITE, self.accent, lit), a * (0.08 + 0.18 * lit + 0.05 * hot));
            r.outline(Rect::new(b.x + 0.5, b.y + 0.5, b.w - 1., b.h - 1.), 15.5, WHITE, a * 0.06, 1.);
            self.bloom(r, &h, b, 16., a);
            let c = Rect::new(b.x + 11., b.y + 12., 34., 34.);
            r.round(c, 17., WHITE, a * 0.13 * (1. - lit));
            r.round(c, 17., self.accent, a * lit);
            r.text(icon, Font::Icon, Center, c, mix(WHITE, on, lit), a);
            r.text(name, Font::Time, Left, Rect::new(b.x + 53., b.y + 10., half - 78., 20.), WHITE, a);
            r.text(state, Font::Small, Left, Rect::new(b.x + 53., b.y + 29., half - 78., 18.), WHITE, a * 0.65);
            let edge = Rect::new(b.x + b.w - 29., b.y, 26., b.h);
            let bright = more.as_ref().map_or(hot, |m| self.hot(m));
            r.squish(edge, 0.7);
            r.text(arrow, Font::Icon, Center, edge, WHITE, a * (0.55 + 0.45 * bright));
            r.unsquish();
            add(b, h);
            if let Some(m) = more {
                add(edge, m);
            }
        }
        y += 2. * (BIG + 8.);
        if self.outputs {
            for (i, o) in q.outputs.iter().take(OUTPUTS).enumerate() {
                let (b, h) = (Rect::new(left, y + i as f32 * OUTPUT, wide, OUTPUT - 2.), Hit::Output(i));
                r.round(b, 11., WHITE, a * (0.09 * self.hot(&h) + if o.on { 0.06 } else { 0. }));
                r.text(&o.name, Font::Body, Left, Rect::new(b.x + 14., b.y, wide - 52., b.h), WHITE, a * if o.on { 1. } else { 0.75 });
                if o.on {
                    r.text("\u{E73E}", Font::Icon, Center, Rect::new(b.x + wide - 34., b.y, 26., b.h), self.accent, a);
                }
                add(b, h);
            }
            y += q.outputs.len().min(OUTPUTS) as f32 * OUTPUT + 8.;
        }
        // Sliders as wide as a finger; the icon sits in the filled part.
        let (v, mute) = self.volume.unwrap_or((0., true));
        let light = q.light.map(|l| ("\u{E706}", l, Hit::Light));
        for (icon, v, h) in light.into_iter().chain([(speaker(self.volume), if mute { 0. } else { v }, Hit::Slider)]) {
            let b = Rect::new(left, y, wide, SLIDE);
            r.round(b, SLIDE / 2., WHITE, a * (0.13 + 0.05 * self.hot(&h)));
            let v = self.motion.ease(motion::name(("slide", &h)), v, v, 26.);
            // Rounded at both ends however short it is.
            r.round(Rect { w: SLIDE + (wide - SLIDE) * v, ..b }, SLIDE / 2., self.accent, a * (0.35 + 0.65 * (v * 12.).min(1.)));
            r.text(icon, Font::Icon, Center, Rect { w: SLIDE + 4., ..b }, on, a);
            add(b, h.clone());
            if h == Hit::Slider {
                add(Rect { w: SLIDE + 4., ..b }, Hit::Mute);
            }
            y += SLIDE + 8.;
        }
        let w = (wide - 24.) / 4.;
        for (i, (icon, label)) in DO.into_iter().enumerate().filter(|_| !self.outputs) {
            let (b, h) = (Rect::new(left + (i % 4) as f32 * (w + 8.), y + (i / 4) as f32 * (LITTLE + 8.), w, LITTLE), Hit::Do(i));
            let lit = i == 3 && q.dark || i == 5 && FOCUS.load(Ordering::Relaxed);
            let lit = self.motion.ease(motion::name(("lit", i)), lit as u8 as f32, lit as u8 as f32, 12.);
            r.squish(b, self.squeeze(&h) * 0.5 + 0.5);
            r.round(b, 15., mix(WHITE, self.accent, lit), a * (0.08 + 0.92 * lit + 0.07 * self.hot(&h) * (1. - lit)));
            self.bloom(r, &h, b, 15., a);
            let c = mix(WHITE, on, lit);
            r.text(icon, Font::Icon, Center, Rect::new(b.x, b.y + 10., w, 24.), c, a);
            r.text(label, Font::Small, Center, Rect::new(b.x + 2., b.y + 36., w - 4., 18.), c, a * 0.9);
            r.unsquish();
            add(b, h);
        }
        if !self.outputs {
            y += 2. * (LITTLE + 8.);
        }
        let link = Rect::new(left, y, 120., 34.);
        r.text("Volume of each app", Font::Small, Left, Rect { x: link.x + 6., ..link }, WHITE, a * (0.6 + 0.4 * self.hot(&Hit::Mixer)));
        add(link, Hit::Mixer);
        for (dx, icon, h) in [(76., "\u{E72E}", Hit::PowerDo(0)), (36., "\u{E713}", Hit::AllSettings)] {
            let b = Rect::new(left + wide - dx, y, 34., 34.);
            r.round(b, 17., WHITE, a * 0.13 * self.hot(&h));
            r.squish(b, self.squeeze(&h));
            r.text(icon, Font::Icon, Center, b, WHITE, a * 0.9);
            r.unsquish();
            add(b, h);
        }
    }
}
fn name_of(i: usize) -> u64 {
    motion::name(("tile", i))
}

/// Windows' own tools, for a right-click on the Start button.
fn start_menu(picked: Option<usize>) -> Option<Vec<menu::Item>> {
    const ALL: [(&str, &str, &str); 7] = [
        ("\u{E9D9}", "Task Manager", "taskmgr.exe"),
        ("\u{E713}", "Settings", "ms-settings:"),
        ("\u{E71D}", "Installed apps", "ms-settings:appsfeatures"),
        ("\u{E8B7}", "File Explorer", "explorer.exe"),
        ("\u{E772}", "Device Manager", "devmgmt.msc"),
        ("\u{EDA2}", "Disk Management", "diskmgmt.msc"),
        ("\u{E756}", "PowerShell", "powershell.exe"),
    ];
    match picked {
        None => Some(ALL.iter().enumerate().map(|(i, a)| item(i, a.0, a.1)).collect()),
        Some(i) => {
            system::open(ALL[i].2);
            None
        }
    }
}

fn power(i: usize) {
    use std::os::windows::process::CommandExt;
    let start = |name: &str| system::program(name).map(std::process::Command::new);
    let run = |arg: &str| _ = start("shutdown.exe").map(|mut c| c.args([arg, "/t", "0"]).creation_flags(0x0800_0000).spawn());
    match i {
        0 => _ = start("rundll32.exe").map(|mut c| c.arg("user32.dll,LockWorkStation").spawn()),
        1 => _ = unsafe { windows::Win32::System::Power::SetSuspendState(0, 0, 0) },
        2 => run("/r"),
        _ => run("/s"),
    }
}

pub fn speaker(v: Option<(f32, bool)>) -> &'static str {
    match v {
        None | Some((_, true)) => "\u{E74F}",
        Some((v, _)) if v < 0.01 => "\u{E992}",
        Some((v, _)) if v < 0.34 => "\u{E993}",
        Some((v, _)) if v < 0.67 => "\u{E994}",
        _ => "\u{E995}",
    }
}

extern "system" fn wndproc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let push = |i| QUEUE.with(|q| q.borrow_mut().push(i));
    let (x, y) = (lp.0 as i16 as i32, (lp.0 >> 16) as i16 as i32);
    if let Some(t) = crate::typed(m, wp) {
        push(In::Type(t));
        return LRESULT(0);
    }
    match m {
        WM_LBUTTONDOWN => push(In::Down(x, y)),
        WM_LBUTTONUP => push(In::Up),
        WM_MBUTTONDOWN => push(In::Middle(x, y)),
        WM_RBUTTONUP => push(In::Right(x, y)),
        WM_MOUSEMOVE => push(In::Move(x, y)),
        WM_MOUSELEAVE => push(In::Leave),
        WM_MOUSEWHEEL => push(In::Wheel((wp.0 >> 16) as i16 as f32 / 120.)),
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_ACTIVATE if wp.0 & 0xFFFF == 0 => push(In::Lost),
        WM_KEYDOWN if wp.0 == VK_UP.0 as usize => push(In::Step(-1)),
        WM_KEYDOWN if wp.0 == VK_DOWN.0 as usize => push(In::Step(1)),
        WM_DISPLAYCHANGE | WM_DPICHANGED => push(In::Display),
        WM_APP => push(In::Wake),
        WM_CLOSE => push(In::Quit),
        // Signing out ends everything at once, so this can't wait for its turn.
        WM_ENDSESSION if wp.0 != 0 && Store::trial().is_none() => taskbar::bring_back_now(h),
        _ if m != 0 && m == SHELL.get() => push(In::Shell(wp.0, lp.0)),
        _ => return unsafe { DefWindowProcW(h, m, wp, lp) },
    }
    LRESULT(0)
}

fn new_bar(view: HWND, hit: HWND, real: bool, path: PathBuf, jobs: mpsc::Sender<Job>) -> Bar {
    let mut motion = Motion::new();
    motion.still = !system::animations();
    motion.page.set(9.);
    Bar {
        view,
        hit,
        r: None,
        scale: 1.,
        width: 1920.,
        real,
        path,
        jobs,
        motion,
        pins: vec![],
        extra: vec![],
        items: vec![],
        list: Default::default(),
        front: 0,
        calls: HashSet::new(),
        unread: HashMap::new(),
        icons: HashMap::new(),
        asked: HashSet::new(),
        apps: vec![],
        all: vec![],
        recent: vec![],
        scroll: 0.,
        power: false,
        sure: None,
        line: Line::default(),
        rows: vec![],
        row: 0,
        before: None,
        pop: None,
        by_hover: false,
        quiet: None,
        near: Instant::now(),
        launches: vec![],
        blooms: vec![],
        turned: Cell::new((true, Instant::now(), 960.)),
        shots: RefCell::default(),
        thumbs: None,
        last_pop: Pop::Volume,
        popped: Instant::now(),
        mouse: None,
        over: None,
        dragging: None,
        button_was_down: false,
        small: vec![],
        small_turn: 0,
        small_px: HashMap::new(),
        small_last: None,
        small_front: HWND::default(),
        volume: None,
        voices: vec![],
        voices_asked: Instant::now(),
        voices_due: false,
        voice_set: None,
        net: Net::Cable,
        battery: None,
        quick: Default::default(),
        quick_turn: 0,
        outputs: false,
        calendar: Calendar::new(),
        listing: false,
        side: Side::Day,
        side_down: 0.,
        notes: Some(vec![]),
        noted: false,
        gone_notes: HashSet::new(),
        down: 0.,
        notes_from: 0,
        unseen: 0,
        time: String::new(),
        date: String::new(),
        game: false,
        peek: None,
        accent: *ACCENT.lock().unwrap(),
        hits: RefCell::default(),
        zones: RefCell::default(),
        region: vec![],
        gone: Cell::new(false),
        glass: None,
        panes: RefCell::default(),
        height: 1080.,
        covered: false,
        cover: Default::default(),
        edge: Edge::default(),
    }
}

fn run(real: bool) -> Result<()> {
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = w!("NotchBar");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            ..Default::default()
        });
        let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED;
        let make = |ex, title| CreateWindowExW(ex, class, title, WS_POPUP, 0, 0, 1, 1, None, None, Some(inst), None);
        let view = make(ex | WS_EX_TRANSPARENT | WS_EX_NOREDIRECTIONBITMAP, w!("Notch bar"))?;
        SetLayeredWindowAttributes(view, COLORREF(0), 255, LWA_ALPHA)?;
        // Invisible, but receives the clicks.
        let hit = make(ex, w!("Notch bar input"))?;
        SetLayeredWindowAttributes(hit, COLORREF(0), 1, LWA_ALPHA)?;
        HWND_.store(view.0 as isize, Ordering::Relaxed);
        SHELL.set(RegisterWindowMessageW(w!("SHELLHOOK")));
        let _ = RegisterShellHookWindow(view);
        if real {
            taskbar::start_guard();
        }

        let (jobs, job_rx) = mpsc::channel();
        let (news_tx, news) = mpsc::channel();
        std::thread::spawn(move || helper(job_rx, news_tx));
        let mut bar = new_bar(view, hit, real, Store::path().with_file_name("bar.json"), jobs);
        bar.glass = Glass::new().ok();
        bar.thumbs = Some(Thumbs::new(view));
        bar.rebuild()?;
        bar.load_pins();
        let _ = bar.jobs.send(Job::Apps);
        bar.tick();

        let result = turn(&mut bar, &news);
        if real {
            taskbar::bring_back(view);
        }
        let _ = DeregisterShellHookWindow(view);
        drop(bar.thumbs.take());
        drop(bar.r.take());
        let _ = DestroyWindow(view);
        let _ = DestroyWindow(hit);
        result
    }
}

fn turn(bar: &mut Bar, news: &mpsc::Receiver<News>) -> Result<()> {
    let (mut second, mut dirty, mut shown) = (Instant::now(), true, false);
    let mut msg = MSG::default();
    loop {
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        for i in QUEUE.with(|q| std::mem::take(&mut *q.borrow_mut())) {
            if matches!(i, In::Quit) {
                return Ok(());
            }
            bar.input(i);
            dirty = true;
        }
        while let Ok(n) = news.try_recv() {
            bar.news(n);
            dirty = true;
        }
        if second.elapsed() >= Duration::from_secs(1) {
            second = Instant::now();
            dirty |= bar.tick();
        }
        // Follows the album cover smoothly.
        let to = *ACCENT.lock().unwrap();
        if !bar.motion.still && (0..3).any(|i| (bar.accent[i] - to[i]).abs() > 0.004) {
            bar.accent = mix(bar.accent, to, 0.08);
            dirty = true;
        } else {
            bar.accent = to;
        }
        let was = bar.pop.clone();
        bar.hover();
        dirty |= was != bar.pop;
        let waiting = bar.pop.is_some() || bar.peek.is_some() || bar.edge.is_out();
        if waiting || bar.covered {
            let before = (bar.pop.clone(), bar.peek.is_some(), bar.tucked());
            bar.watch();
            dirty |= before != (bar.pop.clone(), bar.peek.is_some(), bar.tucked());
        }
        // Names appear after resting on an app for a moment.
        let resting = bar.over.as_ref().is_some_and(|o| o.1.elapsed() < Duration::from_millis(500));

        if dirty || resting || bar.motion.moving() {
            if bar.draw().is_err() {
                // A driver reset invalidates everything on the graphics card; start over.
                std::thread::sleep(Duration::from_millis(500));
                let _ = bar.rebuild();
                continue;
            }
            dirty = false;
            bar.shape();
            let (panes, shots) = (bar.panes.take(), bar.shots.take());
            if let Some(t) = &mut bar.thumbs {
                t.set(&shots, bar.scale);
            }
            if let Some(g) = &mut bar.glass
                && g.set(&panes, bar.scale).is_err()
            {
                bar.glass = None;
                dirty = true;
            }
        }
        let moving = bar.motion.moving() || (0..3).any(|i| bar.accent[i] != to[i]);
        // In games the windows are really gone, so they can't cost anything.
        let show = !(bar.game && bar.gone.get());
        if show != shown {
            shown = show;
            for h in bar.glass.iter().map(|g| g.hwnd).chain([bar.view, bar.hit]) {
                unsafe {
                    let _ = ShowWindow(h, if show { SW_SHOWNOACTIVATE } else { SW_HIDE });
                }
            }
        }
        if !moving {
            let wait = if waiting || resting { 40 } else if bar.covered && !bar.game { 100 } else { 1000 };
            unsafe { MsgWaitForMultipleObjects(None, false, wait, QS_ALLINPUT) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pin(k: &str) -> Pin {
        Pin { name: k.to_uppercase(), open: k.into(), args: String::new(), key: k.into(), face: String::new() }
    }
    fn window(id: isize, k: &str) -> Window {
        Window { id, key: k.into(), open: k.into(), face: String::new(), title: format!("{k} {id}") }
    }

    #[test]
    fn pinned_first_then_as_they_open() {
        let (pins, mut extra) = ([pin("a"), pin("b")], vec![]);
        let mut keys = |open: &[Window]| items(&pins, open, &mut extra).iter().map(|i| format!("{}{}", i.pin.key, i.windows.len())).collect::<Vec<_>>();
        assert_eq!(keys(&[]), ["a0", "b0"]);
        assert_eq!(keys(&[window(5, "z"), window(6, "b")]), ["a0", "b1", "z1"]);
        // A window with a lower number doesn't push in front of what was already there.
        assert_eq!(keys(&[window(1, "c"), window(5, "z"), window(7, "z")]), ["a0", "b0", "z2", "c1"]);
        assert_eq!(keys(&[window(1, "c")]), ["a0", "b0", "c1"]);
    }

    #[test]
    fn numbers_in_titles() {
        for (app, title, n) in [("Discord", "(3) Discord | #general | Friends", 3), ("Telegram Desktop", "Telegram (12)", 12), ("Discord", "#general (new) | Friends - Discord", 0), ("Discord", "", 0), ("Google Chrome", "(4) Videos - Google Chrome", 0), ("File Explorer", "New folder (2)", 0)] {
            assert_eq!(in_title(app, title), n, "{app}: {title}");
        }
    }

    /// After a driver reset or a new screen size, the same window gets a new surface.
    #[test]
    fn one_surface_at_a_time() {
        let win = unsafe { CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP, w!("STATIC"), w!(""), WS_POPUP, 0, 0, 10, 10, None, None, None, None).unwrap() };
        let mut first = Renderer::new(win, 100, 100, 1.).unwrap();
        assert!(Renderer::new(win, 100, 100, 1.).is_err());
        first.release();
        assert!(Renderer::new(win, 100, 100, 1.).is_ok());
    }

    #[test]
    fn dragging_changes_only_that_app() {
        let v = |k: &str| Voice { key: k.into(), name: k.into(), open: String::new(), face: String::new(), volume: 0.5, mute: false, peak: 0., playing: true };
        let (jobs, asked) = mpsc::channel();
        // Not `real`, which would move windows: only the slider's own request is wanted here.
        let mut b = new_bar(HWND::default(), HWND::default(), false, PathBuf::new(), jobs);
        (b.volume, b.pop) = (Some((0.6, false)), Some(Pop::Volume));
        b.take_voices(vec![v("a"), v("b")]);
        b.hits.borrow_mut().extend([(Rect::new(0., 0., 216., 28.), Hit::Voice("a".into())), (Rect::new(0., 50., 216., 28.), Hit::Voice("b".into())), (Rect::new(0., 90., 30., 30.), Hit::VoiceMute("a".into()))]);
        b.press(Hit::Voice("b".into()), (58., 60.));
        assert_eq!(b.voices[1].volume, 0.25);
        b.drag(500.);
        b.real = true;
        b.drag(158.);
        b.press(Hit::VoiceMute("a".into()), (5., 95.));
        b.real = false;
        assert!(b.voices[1].volume == 0.75 && b.voices[0].volume == 0.5 && b.voices[0].mute && b.volume == Some((0.6, false)));
        let asked: Vec<_> = asked.try_iter().filter_map(|j| if let Job::SetVoice(k, v, m) = j { Some((k, v, m)) } else { None }).collect();
        assert_eq!(asked, [("b".into(), 0.75, false), ("a".into(), 0.5, true)]);
    }

    #[test]
    fn mixer_keeps_places_and_changes() {
        let v = |k: &str, volume| Voice { key: k.into(), name: k.into(), open: String::new(), face: String::new(), volume, mute: false, peak: 0., playing: true };
        let mut b = new_bar(HWND::default(), HWND::default(), false, PathBuf::new(), mpsc::channel().0);
        b.take_voices(vec![v("a", 0.5), v("b", 0.5)]);
        b.pop = Some(Pop::Volume);
        b.set_voice("a", 0.234, false);
        // Read before the change arrived, and in another order.
        b.take_voices(vec![v("c", 1.), v("b", 0.7), v("a", 0.5)]);
        let now: Vec<_> = b.voices.iter().map(|v| (&v.key[..], v.volume)).collect();
        assert_eq!(now, [("a", 0.23), ("b", 0.7), ("c", 1.)]);
        b.voice_set = None;
        b.take_voices(vec![v("a", 0.5)]);
        assert!(b.voices.len() == 1 && b.voices[0].volume == 0.5);
    }

    fn made_up() -> Vec<Old> {
        let t = system::local();
        let day = |back: i64| {
            let (year, month, day) = crate::ics::date(calendar::today() - back);
            system::Local { year, month, day, ..t }
        };
        let texts = [("Chat", "Sam", "Are you coming tonight? We start at nine", 0), ("Mail", "Your invoice for December", "Hello, here is the invoice you asked for last week", 0), ("Chat", "Ana", "Pictures from the mountains", 0), ("Chat", "Sam", "Call me", 1), ("Store", "Update ready", "", 3), ("Mail", "Team lunch", "Friday at noon", 4), ("Photos", "A year ago today", "Look back", 12), ("Photos", "New album", "", 13)];
        let one = |(i, (app, title, text, back)): (usize, (&str, &str, &str, i64))| Old { at: day(back), m: messages::Message { app: app.into(), title: title.into(), text: text.into(), open: "x".into(), id: i as u32 + 1, ..Default::default() } };
        texts.into_iter().enumerate().map(one).collect()
    }

    #[test]
    fn list_of_notifications() {
        let mut b = new_bar(HWND::default(), HWND::default(), false, PathBuf::new(), mpsc::channel().0);
        let p = (0., 0.);
        b.press(Hit::Clock, p);
        b.unseen = 3;
        b.press(Hit::Missed, p);
        assert!(b.pop == Some(Pop::Month) && b.listing && b.unseen == 0);
        b.news(News::Notes(Some(made_up())));
        // An app's own together, the app of the newest first.
        let order = |b: &Bar| b.note_rows().0.iter().filter(|r| !r.1).map(|r| r.2.m.id).collect::<Vec<_>>();
        assert_eq!(order(&b), [1, 3, 4, 2, 6, 5, 7, 8]);
        b.mouse = Some((10., 10.));
        b.input(In::Wheel(-50.));
        assert!(b.down > 0. && b.down == b.note_rows().1 - b.notes_shown());
        // What was removed stays away, also when Windows still names it.
        b.press(Hit::NoteGone(3), p);
        b.news(News::Notes(Some(made_up())));
        assert_eq!(order(&b), [1, 4, 2, 6, 5, 7, 8]);
        b.press(Hit::NotesGone, p);
        assert!(order(&b).is_empty() && b.down == 0. && b.pop == Some(Pop::Month));
        b.press(Hit::Back, p);
        assert!(!b.listing);
        b.news(News::Notes(None));
        assert!(b.notes.is_none());
    }

    #[test]
    fn clock_opens_the_calendar() {
        let (jobs, asked) = mpsc::channel();
        let mut b = new_bar(HWND::default(), HWND::default(), false, PathBuf::new(), jobs);
        let p = (0., 0.);
        b.press(Hit::Clock, p);
        assert_eq!(b.pop, Some(Pop::Month));
        let (first, today) = (b.calendar.first(), b.calendar.today);
        b.press(Hit::Month(1), p);
        b.mouse = Some((10., 10.));
        b.input(In::Wheel(-1.));
        let far = b.calendar.first();
        assert!(far > first + 50);
        // An answer for a month that was left again must not show.
        let on = |d| Look { events: HashMap::from([(d, vec![calendar::Event::default()])]), places: vec![] };
        b.news(News::Month(1, on(today)));
        assert!(b.calendar.events.is_empty() && b.calendar.link == Link::Asking);
        b.news(News::Month(3, on(far)));
        assert_eq!(b.calendar.events.len(), 1);
        b.press(Hit::Today, p);
        assert!(b.calendar.first() == first && b.calendar.chosen == today);
        // A day shown from the month before brings that month, one of this month doesn't ask again.
        b.press(Hit::Day(today), p);
        let asked: Vec<_> = asked.try_iter().filter_map(|j| if let Job::Month(_, f) = j { Some(f) } else { None }).collect();
        assert!(asked.len() == 4 && asked[0] == first && asked[2] == far && asked[3] == first);
        b.press(Hit::Clock, p);
        assert_eq!(b.pop, None);
    }

    #[test]
    fn quick_settings_show_changes_at_once() {
        let mut b = new_bar(HWND::default(), HWND::default(), false, PathBuf::new(), mpsc::channel().0);
        let p = (0., 0.);
        b.press(Hit::Net, p);
        assert_eq!(b.pop, Some(Pop::Quick));
        let asked = b.quick_turn;
        let output = |n: &str, on| quick::Output { id: n.into(), name: n.into(), on };
        let state = quick::State { wifi: Some(true), light: Some(0.5), outputs: vec![output("a", true), output("b", false)], ..Default::default() };
        b.news(News::Quick(asked, state.clone()));
        b.press(Hit::Radio(Wave::Wifi), p);
        b.press(Hit::Output(1), p);
        b.press(Hit::Output(9), p);
        b.press(Hit::Do(3), p);
        // An answer from before the click must not flip anything back.
        b.news(News::Quick(asked, state));
        assert!(b.quick.wifi == Some(false) && b.quick.dark && b.quick.outputs[1].on && !b.quick.outputs[0].on);
        b.set_light(-1.);
        assert_eq!(b.quick.light, Some(0.02));
        assert_eq!(b.pop, Some(Pop::Quick));
        // Even the longest list fits above the bar.
        b.quick.outputs = vec![output("a", false); 20];
        b.press(Hit::Outputs, p);
        assert!(b.quick_height() <= TOP - 10.);
    }

    #[test]
    fn start_menu_sections() {
        let mut b = new_bar(HWND::default(), HWND::default(), false, PathBuf::new(), mpsc::channel().0);
        assert_eq!((b.cells().0.len(), b.scroll_most()), (0, 0.));
        b.all = (0..70).map(|i| Found { name: format!("{i}"), target: String::new() }).collect();
        b.recent = b.all[..3].to_vec();
        let (cells, tall) = b.cells();
        // Nothing pinned: no empty section. Nothing overlaps, and the end can be reached.
        assert_eq!(cells[0].1, Cell_::Head("Recent"));
        assert_eq!(cells.len(), 75);
        for (i, (a, _)) in cells.iter().enumerate() {
            assert!(a.y + a.h <= tall);
            assert!(cells[i + 1..].iter().all(|(c, _)| a.y + a.h <= c.y + 0.01 || a.x + a.w <= c.x + 0.01));
        }
        assert!(b.scroll_most() > 0. && b.scroll_most() < tall);
    }

    #[test]
    fn search_rows() {
        let apps = ["Discord", "Discover"].map(|n| Found { name: n.into(), target: n.into() });
        assert!(rows(&apps, "  ").is_empty());
        assert_eq!(rows(&apps, "48*12"), [Row::Sum("576".into()), Row::Web("48*12".into())]);
        assert!(matches!(&rows(&apps, "disc")[..], [Row::App(a), Row::App(_), Row::Web(_)] if a.name == "Discord"));
        assert_eq!(escaped("a b&c=\u{E9}"), "a%20b%26c%3D%C3%A9");
    }

    fn wait(ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }
    /// The bar with a surface, three open apps and nothing of the user's.
    fn moving_bar() -> Bar {
        system::use_com();
        let win = || unsafe { CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP, w!("STATIC"), w!(""), WS_POPUP, 0, 0, 10, 10, None, None, None, None).unwrap() };
        let mut b = new_bar(win(), win(), false, PathBuf::new(), mpsc::channel().0);
        b.motion.still = false;
        b.r = Some(Renderer::new(b.view, 1920, TALL as u32, 1.).unwrap());
        b.accent = [1.0, 0.62, 0.48];
        (b.time, b.date, b.volume) = ("1:21 PM".into(), "Thu 24 Dec".into(), Some((0.62, false)));
        b.pins = ["a", "b", "c", "d", "e"].map(pin).to_vec();
        b.items = items(&b.pins, &[window(1, "b"), window(2, "c"), window(3, "c")], &mut b.extra);
        b
    }
    fn frame(b: &Bar) -> Vec<u8> {
        let r = b.r.as_ref().unwrap();
        r.begin();
        b.paint(r).unwrap();
        r.pixels(1920, TALL as u32).unwrap()
    }
    fn middle(b: &Bar, key: &str) -> (f32, f32) {
        let hits = b.hits.borrow();
        let r = hits.iter().find(|h| h.1 == Hit::App(key.into())).unwrap().0;
        (r.x + r.w / 2., r.y + r.h / 2.)
    }

    /// Comes out from the pointer, answers to it, hops, and then really rests.
    #[test]
    fn moves_and_rests() {
        let dir = std::env::var_os("NOTCH_PICTURES").map(PathBuf::from);
        let save = |name: &str, px: Vec<u8>| {
            if let Some(d) = &dir {
                std::fs::write(d.join(format!("move-{name}.raw")), px).unwrap();
            }
        };
        let mut b = moving_bar();
        frame(&b);
        b.turned.set((false, Instant::now(), 1900.));
        for i in 0..5 {
            wait(35);
            save(&format!("out{i}"), frame(&b));
        }
        let rest = |b: &Bar| {
            let start = Instant::now();
            loop {
                wait(8);
                frame(b);
                if !b.motion.moving() {
                    return start.elapsed();
                }
                assert!(start.elapsed() < Duration::from_secs(10), "never rests");
            }
        };
        rest(&b);
        let p = middle(&b, "b");
        b.mouse = Some(p);
        b.over = Some((Hit::App("b".into()), Instant::now()));
        rest(&b);
        save("near", frame(&b));
        // A click: the light, and the icon giving way.
        b.motion.kick(name(("press", &Hit::App("b".into()))), 1.);
        b.blooms.push((Hit::App("b".into()), (p.0 - 8., p.1), Instant::now()));
        frame(&b);
        wait(20);
        save("press", frame(&b));
        wait(60);
        save("light", frame(&b));
        rest(&b);
        // Started without a window: it hops, and stops soon after one came.
        b.launches.push(Launch { key: "d".into(), at: Instant::now(), had: 0, came: None });
        wait(230);
        save("hop", frame(&b));
        assert!(b.motion.moving());
        b.launches[0].came = Some(b.launches[0].at.elapsed().as_secs_f32());
        assert!(rest(&b) < Duration::from_millis(900));
    }

    /// Windows come out for a resting pointer, go when it leaves, and stay after a click.
    #[test]
    fn windows_follow_the_pointer() {
        let mut b = moving_bar();
        let on = |b: &mut Bar, h: Option<Hit>, ago: u64| {
            b.over = h.map(|h| (h, Instant::now() - Duration::from_millis(ago)));
            b.hover();
        };
        let app = |k: &str| Some(Hit::App(k.into()));
        let shown = |k: &str| Some(Pop::Windows(k.into()));
        on(&mut b, app("b"), 100);
        assert_eq!(b.pop, None);
        on(&mut b, app("b"), 500);
        assert_eq!(b.pop, shown("b"));
        // The next app takes over at once; one without windows shows none.
        on(&mut b, app("c"), 100);
        assert_eq!(b.pop, shown("c"));
        on(&mut b, Some(Hit::Window(2)), 0);
        // Through the gap between bar and cards.
        b.near = Instant::now() - Duration::from_millis(100);
        on(&mut b, None, 0);
        assert_eq!(b.pop, shown("c"));
        b.near = Instant::now() - Duration::from_millis(400);
        on(&mut b, None, 0);
        assert_eq!(b.pop, None);
        // After a click on several windows they stay.
        on(&mut b, app("c"), 500);
        b.press(Hit::App("c".into()), (0., 0.));
        b.near = Instant::now() - Duration::from_secs(5);
        on(&mut b, None, 0);
        assert!(b.pop == shown("c") && !b.by_hover);
        // What the user opened is never replaced by hovering.
        b.pop = Some(Pop::Volume);
        on(&mut b, app("b"), 900);
        assert_eq!(b.pop, Some(Pop::Volume));
        b.close();
        b.quiet = Some("b".into());
        on(&mut b, app("b"), 900);
        assert_eq!(b.pop, None);
        on(&mut b, None, 0);
        on(&mut b, app("b"), 900);
        assert_eq!(b.pop, shown("b"));
    }

    /// Draws the bar in each state into the folder named by NOTCH_PICTURES, as raw 1920x640 BGRA,
    /// and always checks that nothing overlaps or leaves the screen.
    #[test]
    fn looks() {
        system::use_com();
        let dir = std::env::var_os("NOTCH_PICTURES").map(PathBuf::from);
        let win = || unsafe { CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP, w!("STATIC"), w!(""), WS_POPUP, 0, 0, 10, 10, None, None, None, None).unwrap() };
        let mut b = new_bar(win(), win(), false, PathBuf::new(), mpsc::channel().0);
        b.motion.still = true;
        b.accent = [1.0, 0.62, 0.48];
        (b.time, b.date, b.volume) = ("1:21 PM".into(), "Thu 24 Dec".into(), Some((0.62, false)));
        b.pins = taskbar::windows_pins();
        let mut open = b.list.list();
        open.extend([window(1, "other app"), window(2, "other app")]);
        b.items = items(&b.pins, &open, &mut b.extra);
        b.small = tray::all();
        b.voices = [("Discord", 0.8, false, 0.5, true), ("Spotify", 0.45, false, 0.3, true), ("Google Chrome", 1., true, 0., false), ("System sounds", 0.6, false, 0., false)]
            .map(|(n, volume, mute, peak, playing)| Voice { key: n.into(), name: n.into(), open: b.items.iter().find(|i| i.pin.name == n).map_or(String::new(), |i| i.pin.open.clone()), face: String::new(), volume, mute, peak, playing })
            .to_vec();
        b.apps = tools::apps();
        if crate::store::Store::trial().is_some() {
            // Pictures for the README: apps everyone knows, not the ones on this PC.
            let known = ["Calculator", "Calendar", "Camera", "Clock", "Discord", "File Explorer", "Google Chrome", "Mail", "Microsoft Edge", "Microsoft Store", "Movies & TV", "Notepad", "Paint", "Photos", "Settings", "Snip & Sketch", "Spotify", "Sticky Notes", "Voice Recorder", "Weather", "WordPad"];
            b.apps.retain(|a| known.contains(&a.name.as_str()));
            b.pins.retain(|p| known.contains(&p.name.as_str()));
            b.items.retain(|i| known.contains(&i.pin.name.as_str()));
            b.items.iter_mut().for_each(|i| i.windows.truncate(1));
        }
        b.all = browse(&b.apps);
        b.recent = ["Trip plan.docx", "Clip.mp4", "Budget.xlsx"].map(|n| Found { name: n.into(), target: String::new() }).to_vec();
        let output = |n: &str, on| quick::Output { id: n.into(), name: n.into(), on };
        b.quick = quick::State { wifi: Some(true), bluetooth: Some(true), network: "Lighthouse".into(), headphones: "Headphones".into(), outputs: vec![output("Headset (USB)", true), output("Speakers (Realtek Audio)", false)], light: Some(0.74), dark: true, plan: "Balanced".into() };
        assert!(b.all.len() > 20 && b.all.windows(2).all(|w| w[0].name.to_lowercase() < w[1].name.to_lowercase()));
        for (width, many) in [(1920., 0), (1366., 0), (1280., 30)] {
            b.width = width;
            b.battery = None;
            let mut r = Renderer::new(win(), width as u32, TALL as u32, 1.).unwrap();
            let mut list = b.items.clone();
            for i in 0..many {
                list.push(Item { pin: pin(&format!("app {i}")), pinned: false, windows: vec![] });
            }
            for s in &b.small {
                if let Some((p, side)) = tray::picture(s) {
                    r.add_image(&s.picture(), &p, side);
                }
            }
            let kept = std::mem::replace(&mut b.items, list);
            for i in &b.items {
                if let Some(p) = taskbar::icon(&i.pin.face).or_else(|| taskbar::icon(&i.pin.open)) {
                    r.add_image(&i.pin.open, &p, taskbar::ICON);
                }
            }
            b.front = b.items.iter().find_map(|i| i.windows.first()).map_or(0, |w| w.id);
            for (file, pop, text) in [("plain", None, ""), ("unread", None, ""), ("battery", None, ""), ("battery-low", None, ""), ("battery-full", None, ""), ("search", Some(Pop::Search), "disc"), ("sum", Some(Pop::Search), "48*12"), ("empty", Some(Pop::Search), ""), ("start", Some(Pop::Start), ""), ("power", Some(Pop::Start), ""), ("tucked", None, ""), ("tray", Some(Pop::Tray), ""), ("volume", Some(Pop::Volume), ""), ("quick", Some(Pop::Quick), ""), ("outputs", Some(Pop::Quick), ""), ("month", Some(Pop::Month), ""), ("month-away", Some(Pop::Month), ""), ("month-new", Some(Pop::Month), ""), ("month-change", Some(Pop::Month), ""), ("month-places", Some(Pop::Month), ""), ("notes", Some(Pop::Month), ""), ("notes-none", Some(Pop::Month), ""), ("windows", Some(Pop::Windows("other app".into())), "")] {
                b.line = Line::new(text);
                b.rows = rows(&b.apps, text);
                for row in &b.rows {
                    if let Row::App(f) = row && let Some(p) = taskbar::icon(&f.target) {
                        r.add_image(&f.target, &p, taskbar::ICON);
                    }
                }
                (b.covered, b.power, b.sure) = (file == "tucked", file == "power", (file == "power").then_some(3));
                b.unread = if file == "unread" { b.items.iter().zip([1, 4, 27, 120]).map(|(i, n)| (i.pin.key.clone(), n)).collect() } else { HashMap::new() };
                b.battery = match file {
                    "battery" => Some(Battery { level: 87, charging: false }),
                    "battery-low" => Some(Battery { level: 9, charging: false }),
                    "battery-full" => Some(Battery { level: 100, charging: true }),
                    _ => None,
                };
                b.outputs = file == "outputs";
                if b.outputs {
                    // As long as the list gets, on a PC without radios.
                    (b.quick.wifi, b.quick.bluetooth) = (None, None);
                    b.quick.outputs = (0..OUTPUTS).map(|i| output(&format!("Speakers {i} (Realtek Audio)"), i == 1)).collect();
                }
                if file == "month" {
                    let today = crate::store::day_number(2026, 12, 24);
                    let e = |at: Option<i64>, title: &str, source| {
                        let when = at.map_or("All day".into(), |h| format!("{} \u{2013} {}", events::clock(h * 1800), events::clock(h * 1800 + 3600)));
                        calendar::Event { at, title: title.into(), when, source, whole: (source != Source::Link).then(Default::default) }
                    };
                    b.calendar.today = today;
                    b.calendar.choose(today);
                    b.calendar.link = Link::On;
                    b.calendar.events = [
                        (today, vec![e(None, "Holiday", Source::Link), e(Some(19), "Call with Ana about the trip to the mountains", Source::Pc), e(Some(24), "Lunch", Source::Link), e(Some(39), "Dinner with Sam", Source::Pc)]),
                        (today + 2, vec![e(Some(14), "Gym", Source::Pc)]),
                        (today - 6, vec![e(Some(14), "Gym", Source::Pc)]),
                        (today + 7, vec![e(Some(44), "Party", Source::Link)]),
                    ]
                    .into();
                    b.calendar.places = [Source::Pc, Source::Link].map(|source| events::Place { source, shown: true, on: true, problem: None }).to_vec();
                } else if file == "month-away" {
                    b.calendar.choose(b.calendar.today + 40);
                    (b.calendar.events, b.calendar.places) = (HashMap::new(), vec![]);
                } else if file == "month-new" {
                    b.calendar.choose(b.calendar.today);
                    b.calendar.places = [Source::Pc, Source::Link].map(|source| events::Place { source, shown: true, on: source == Source::Pc, problem: None }).to_vec();
                }
                b.pose(file);
                b.listing = file.starts_with("notes");
                (b.noted, b.unseen) = (true, if file == "month" { 2 } else { 0 });
                b.notes = Some(if file == "notes" { made_up() } else { vec![] });
                b.net = if file == "quick" { Net::Wifi(4) } else { Net::Cable };
                if file == "start" {
                    for f in b.all.iter().take(42) {
                        if let Some(p) = taskbar::icon(&f.target) {
                            r.add_image(&f.target, &p, taskbar::ICON);
                        }
                    }
                }
                b.last_pop = pop.clone().unwrap_or(Pop::Volume);
                b.pop = pop;
                r.begin();
                b.paint(&r).unwrap();
                let px = r.pixels(width as u32, TALL as u32).unwrap();
                if let Some(d) = &dir {
                    std::fs::write(d.join(format!("bar-{width}-{file}.raw")), px).unwrap();
                }
                let zones = b.zones.borrow();
                for (i, a) in zones.iter().enumerate() {
                    assert!(a.x >= 0. && a.y >= 0. && a.x + a.w <= width && a.y + a.h <= TALL, "{file} at {width}");
                    for c in &zones[i + 1..] {
                        assert!(a.x + a.w <= c.x || c.x + c.w <= a.x || a.y + a.h <= c.y || c.y + c.h <= a.y, "{file} overlaps at {width}");
                    }
                }
            }
            b.items = kept;
        }
    }
}
