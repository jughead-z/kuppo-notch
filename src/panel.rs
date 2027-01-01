//! The widgets in the open notch: a row of tabs, then one page of cards.
//! Drawing a button also records where it is, so clicks always match what is on screen.
use crate::{
    Event, Tx,
    agents::{Agent, State},
    calendar,
    copies::{self, What},
    events,
    hats::{self, Hat},
    kuppo,
    lyrics::{self, Lyrics, Song},
    motion::{Motion, name, out},
    online::{self, Card, Service},
    record,
    render::{Align::*, Font, Rect, Renderer, Rgb, WHITE},
    shelf::{self, Thing},
    store::{self, RHYTHMS, Store, day_number, iso_week, leap, month_days, now, parse_length, weekday},
    system::{self, Local},
    tools::{self, Found},
};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::PathBuf,
};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Page {
    Home,
    Timer,
    Focus,
    Stopwatch,
    Countdown,
    Breaks,
    World,
    Week,
    Progress,
    Todos,
    Notes,
    ScreenTime,
    Timeline,
    Shelf,
    Copies,
    Snip,
    Colours,
    Units,
    Search,
    Recent,
    Storage,
    Bin,
    Wallpaper,
    Wardrobe,
    AllLimits,
    MoreAi,
    Agents,
    Words,
    Social,
    Online(Service),
}
use Page::*;

impl Page {
    pub fn name(self) -> &'static str {
        match self {
            Home => "Home",
            Timer => "Timer",
            Focus => "Focus",
            Stopwatch => "Stopwatch",
            Countdown => "Countdown",
            Breaks => "Breaks",
            World => "World",
            Week => "Week",
            Progress => "Progress",
            Todos => "To-dos",
            Notes => "Notes",
            ScreenTime => "Screen time",
            Timeline => "Timeline",
            Shelf => "Shelf",
            Copies => "Clipboard",
            Snip => "Screenshot",
            Colours => "Colours",
            Units => "Units",
            Search => "Search",
            Recent => "Recent files",
            Storage => "Storage",
            Bin => "Recycle Bin",
            Wallpaper => "Wallpaper",
            Wardrobe => "Kuppo",
            AllLimits => "All limits",
            MoreAi => "More AI",
            Agents => "Agents",
            Words => "Lyrics",
            Social => "X, Instagram",
            Online(s) => s.name(),
        }
    }
    fn height(self) -> f32 {
        match self {
            Home => 276.,
            Timer | Focus => 150.,
            Stopwatch | Breaks => 108.,
            Countdown => 194.,
            World => 226.,
            Week => 124.,
            Progress => 116.,
            Todos => 222.,
            Notes => 200.,
            ScreenTime => 280.,
            Timeline => 112.,
            Snip | Bin | MoreAi | Social => 100.,
            Agents => 78.,
            Words => 214.,
            Units => 112.,
            Colours | Wallpaper => 124.,
            Wardrobe => 226.,
            Shelf | Copies => COPIES_TOP + COPIES_SHOWN as f32 * COPY + 8.,
            Search => 200.,
            Recent => 176.,
            Storage => 150.,
            AllLimits => 200.,
            Online(_) => 200.,
        }
    }
}

/// What the tabs are called where the user picks them.
const TAB_NAMES: [&str; 6] = ["Home", "Time", "Day", "Tools", "AI", "Online"];
/// The list where the user picks: where it starts, and how far apart its rows are.
const PICK: (f32, f32) = (38., 33.);
const TABS: [(&str, &[Page]); 6] = [
    ("\u{E80F}", &[Home]),
    ("\u{E823}", &[Timer, Focus, Stopwatch, Countdown, Breaks, World, Week, Progress]),
    ("\u{E787}", &[Todos, Notes, Shelf, Copies, Online(Service::Calendar), Words, ScreenTime, Timeline, Wardrobe]),
    ("\u{E90F}", &[Search, Snip, Colours, Units, Online(Service::Rates), Recent, Storage, Bin, Wallpaper]),
    (
        "\u{E99A}",
        &[AllLimits, Agents, Online(Service::Claude), Online(Service::ClaudeCode), Online(Service::Codex), Online(Service::DeepSeek), MoreAi],
    ),
    (
        "\u{E774}",
        &[
            Online(Service::GitHub),
            Online(Service::Gmail),
            Online(Service::YouTube),
            Social,
            Online(Service::Plausible),
            Online(Service::DataFast),
            Online(Service::Dub),
        ],
    ),
];
pub fn pages() -> impl Iterator<Item = Page> {
    TABS.iter().flat_map(|t| t.1.iter().copied()).filter(|p| *p != Home)
}

/// Shown name and Windows' name for its time zone.
const CITIES: [(&str, &str); 12] = [
    ("Los Angeles", "Pacific Standard Time"),
    ("New York", "Eastern Standard Time"),
    ("S\u{E3}o Paulo", "E. South America Standard Time"),
    ("London", "GMT Standard Time"),
    ("Paris", "Romance Standard Time"),
    ("Casablanca", "Morocco Standard Time"),
    ("Istanbul", "Turkey Standard Time"),
    ("Dubai", "Arabian Standard Time"),
    ("Delhi", "India Standard Time"),
    ("Beijing", "China Standard Time"),
    ("Tokyo", "Tokyo Standard Time"),
    ("Sydney", "AUS Eastern Standard Time"),
];
/// Services that offer no simple, safe way to read figures: these open their own page.
const SOCIAL: [(&str, &str); 3] =
    [("X", "https://x.com"), ("Instagram", "https://www.instagram.com"), ("Search Console", "https://search.google.com/search-console")];
const MORE_AI: [(&str, &str); 5] = [
    ("Cursor", "https://cursor.com/dashboard"),
    ("Gemini", "https://gemini.google.com"),
    ("Grok", "https://grok.com"),
    ("GLM", "https://z.ai"),
    ("OpenCode", "https://opencode.ai/auth"),
];
/// Rows of the clipboard list in view, the height of one, and where they start.
const COPIES_SHOWN: usize = 5;
const AGENTS_SHOWN: usize = 5;
const AGENT: f32 = 46.;
const COPY: f32 = 38.;
const COPIES_TOP: f32 = 50.;
const MOST_CITIES: usize = 4;
/// What the page with all limits can show with figures; those in `MORE_AI` only open their site.
const LIMITS: [Service; 4] = [Service::Claude, Service::ClaudeCode, Service::Codex, Service::DeepSeek];
const LIMIT: f32 = 44.;
/// Small buttons one after the other, wrapped into rows.
fn wrap<'a>(names: impl Iterator<Item = &'a str>, y: f32) -> (Vec<Rect>, f32) {
    let (mut out, mut dx, mut dy) = (vec![], 12., y);
    for n in names {
        let w = n.chars().count() as f32 * 6.8 + 26.;
        if dx + w > 340. {
            (dx, dy) = (12., dy + 32.);
        }
        out.push(Rect::new(dx, dy, w, 26.));
        dx += w + 6.;
    }
    let end = if out.is_empty() { y } else { dy + 34. };
    (out, end)
}
const MOST_ROWS: usize = 5;
const MOST_TODOS: usize = 5;
const MOST_COUNTDOWNS: usize = 4;
const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Field {
    Todo,
    Notes,
    Length,
    Countdown,
    Units,
    Money,
    Search,
    Copies,
    /// One of the fields for connecting a service.
    Connect(usize),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Act {
    Tab(usize),
    Go(Page),
    Type(Field),
    TimerStart(i64),
    /// Opens the card that cuts this clip.
    Cut(usize),
    TimerToggle,
    TimerStop,
    Rhythm(usize),
    FocusStart,
    FocusToggle,
    FocusStop,
    WatchToggle,
    WatchReset,
    Breaks(i64),
    City(usize),
    CountdownDelete(usize),
    Tick(usize),
    TodoDelete(usize),
    /// Switches the words of the songs on or off.
    Lyrics(bool),
    /// Goes to where this agent works.
    OpenAgent(usize),
    /// Puts it on Kuppo.
    Wear(Hat),
    TrackUse(bool),
    /// Which list the home page shows.
    List(usize),
    Clip(usize),
    Snip,
    PickColour,
    CopyColour(usize),
    OpenApp(usize),
    OpenRecent(usize),
    OpenBin,
    EmptyBin,
    /// Steps through the pictures; 0 goes back to the first wallpaper.
    Paper(i32),
    Visit(&'static str),
    /// Taken hold of on the shelf: a click opens it, a pull drags it out. Then all of them.
    Hold(usize),
    HoldAll,
    LetGo(usize),
    ClearShelf,
    /// The clipboard list itself, then what can be done with one thing in it.
    Copies(bool),
    OnlyKept,
    ClearCopies,
    Paste(u64),
    CopyAgain(u64),
    Keep(u64),
    Forget(u64),
    Connect(Service),
    Disconnect(Service),
    /// Shows or puts away the field for a private calendar link.
    Link,
    /// Choose what the page with all limits shows, and one of those choices.
    EditLimits,
    Limit(&'static str),
    /// Choose what the open notch shows: the list itself, the widgets of one tab, one of them, a whole tab.
    Arrange,
    Unfold(usize),
    Show(Page),
    ShowAll(usize),
    Basics,
    Everything,
}

/// Keys the text fields understand.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Key {
    Char(char),
    Back,
    Delete,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    Enter,
    Tab,
    Escape,
}

/// One line or block of text being typed; the caret is a position in characters.
#[derive(Default)]
pub struct Input {
    text: Vec<char>,
    caret: usize,
}
impl Input {
    pub fn new(s: &str) -> Self {
        let text: Vec<char> = s.chars().collect();
        Self { caret: text.len(), text }
    }
    pub fn string(&self) -> String {
        self.text.iter().collect()
    }
    pub fn with_caret(&self) -> String {
        let (a, b) = self.text.split_at(self.caret);
        a.iter().chain(&['|']).chain(b).collect()
    }
    pub fn key(&mut self, k: Key, most: usize) {
        match k {
            Key::Char(c) if self.text.len() < most => {
                self.text.insert(self.caret, c);
                self.caret += 1;
            }
            Key::Back if self.caret > 0 => {
                self.caret -= 1;
                self.text.remove(self.caret);
            }
            Key::Delete if self.caret < self.text.len() => {
                self.text.remove(self.caret);
            }
            Key::Left => self.caret = self.caret.saturating_sub(1),
            Key::Right => self.caret = (self.caret + 1).min(self.text.len()),
            Key::Home => self.caret = 0,
            Key::End => self.caret = self.text.len(),
            _ => {}
        }
    }
}

pub struct Panel {
    pub store: Store,
    /// The keys that save a clip; empty when other programs have them.
    pub clip_keys: &'static str,
    path: PathBuf,
    tab: usize,
    pub page: Page,
    hits: RefCell<Vec<(Rect, Act)>>,
    field: Option<Field>,
    input: Input,
    /// Why the last entry wasn't accepted.
    problem: &'static str,
    /// The newest clips and when they were saved.
    clips: Vec<(PathBuf, String)>,
    /// The clip that was chosen to be cut.
    pub cut: Option<PathBuf>,
    list: usize,
    next_break: i64,

    tx: Option<Tx>,
    /// Answers from connected services and when they came.
    cards: HashMap<Service, (i64, Result<Card, String>)>,
    busy: HashSet<Service>,
    /// What was typed so far to connect the service on screen.
    form: Vec<String>,
    /// Asked to disconnect once; a second click does it.
    leaving: Option<Service>,
    /// Whether a private calendar link is being typed.
    linking: bool,
    /// Whether the page with all limits shows its choices.
    choosing: bool,
    /// Whether the choice of what shows is open, and which tab in it.
    arranging: bool,
    unfolded: Option<usize>,
    /// How many changes to calendars there were when they were asked last.
    changes: u32,
    apps: Vec<Found>,
    found: Vec<Found>,
    recent: Vec<Found>,
    drives: Vec<(char, u64, u64)>,
    bin: (i64, i64),
    pub copies: copies::List,
    only_kept: bool,
    /// The chosen row of the clipboard list, and the first one in view.
    chosen: usize,
    first: usize,
    /// Set when this should go into the window that was in front.
    pub paste: Option<What>,
    /// What each thing on the shelf is; nothing for files that are gone.
    about: Vec<Option<String>>,
    /// The first row of the shelf in view, and what the pointer has hold of.
    shelf_first: usize,
    pub grab: Option<Act>,
    pub agents: Vec<Agent>,
    pub lyrics: Lyrics,
    /// How far the song is, while one plays.
    pub song_at: Option<f64>,
    /// Kuppo lives here, so what he earns is news.
    pub kuppo: bool,
    papers: Vec<PathBuf>,
    /// The wallpaper from before, to go back to.
    first_paper: Option<PathBuf>,
    open: bool,
    pub motion: Motion,
    /// Set when the notch should close, as something else opens.
    pub close: bool,
    /// Set while the next click anywhere picks a colour.
    pub picking: bool,
}

/// What drawing needs, bundled so every helper stays short.
struct Ui<'a> {
    r: &'a Renderer,
    hits: &'a RefCell<Vec<(Rect, Act)>>,
    hover: Option<(f32, f32)>,
    accent: Rgb,
    a: f32,
    m: &'a Motion,
    /// 0 to 1 while a new page's rings and bars fill up.
    grow: f32,
}
impl Ui<'_> {
    fn text(&self, s: &str, f: Font, r: Rect) {
        self.r.text(s, f, Left, r, WHITE, self.a);
    }
    fn dim(&self, s: &str, r: Rect) {
        self.r.text(s, Font::Small, Left, r, WHITE, self.a * 0.6);
    }
    fn card(&self, r: Rect) {
        let c = self.accent.map(|v| 0.65 + 0.35 * v);
        self.r.round(r, 16., c, self.a * 0.085);
        self.r.outline(Rect::new(r.x + 0.5, r.y + 0.5, r.w - 1., r.h - 1.), 15.5, c, self.a * 0.07, 1.);
    }
    /// A smaller box inside a card: a figure and what it counts.
    fn tile(&self, r: Rect, value: &str, label: &str) {
        self.r.round(r, 10., WHITE, self.a * 0.06);
        self.r.text(&count_up(value, self.grow), Font::Title, Left, Rect::new(r.x + 10., r.y + 5., r.w - 14., 21.), WHITE, self.a);
        self.dim(label, Rect::new(r.x + 10., r.y + 25., r.w - 14., 17.));
    }
    /// Bars growing from the left to the right; the last one is today.
    fn chart(&self, r: Rect, days: &[f32]) {
        self.r.round(r, 10., WHITE, self.a * 0.05);
        let most = days.iter().copied().fold(1f32, f32::max);
        let each = (r.w - 16.) / days.len().max(1) as f32;
        for (i, d) in days.iter().enumerate() {
            let p = out(self.grow * 2.2 - i as f32 / days.len() as f32 * 1.2);
            let h = 2.5 + (r.h - 18.) * d / most * p;
            let a = if i + 1 == days.len() { 1. } else { 0.55 };
            self.r.round(Rect::new(r.x + 8. + i as f32 * each, r.y + r.h - 8. - h, (each - 2.5).min(22.), h), 2., self.accent, self.a * a);
        }
    }
    /// Makes an area clickable; true while the pointer is over it.
    fn hit(&self, r: Rect, act: Act) -> bool {
        self.hits.borrow_mut().push((r, act));
        self.hover.is_some_and(|p| r.contains(p))
    }
    /// Clickable, with how much the pointer is over it (0 to 1). Grows a little then, and dips when pressed.
    fn press(&self, r: Rect, act: Act) -> f32 {
        let over = self.hit(r, act);
        let h = self.m.ease(name(("over", act)), over as u8 as f32, 0., 16.);
        let down = self.m.ease(name(("press", act)), 0., 0., 9.);
        self.r.squish(r, 1. + 0.035 * h - 0.13 * down);
        h
    }
    fn pill(&self, s: &str, r: Rect, on: bool, act: Act) {
        let h = self.press(r, act);
        let on = self.m.ease(name(("on", act)), on as u8 as f32, on as u8 as f32, 14.);
        self.r.round(r, r.h / 2., WHITE, self.a * (0.1 + 0.1 * h) * (1. - on));
        self.r.round(r, r.h / 2., self.accent.map(|v| v + (1. - v) * 0.18 * h), self.a * on);
        let dark = on * (luminance(self.accent) > 0.45) as u8 as f32;
        self.r.text(s, Font::Small, Center, r, [1. - 0.95 * dark; 3], self.a);
        self.r.unsquish();
    }
    fn switch(&self, r: Rect, on: bool, act: Act) {
        // Easier to hit than it looks.
        let over = self.hit(Rect::new(r.x - 8., r.y - 5., r.w + 16., r.h + 10.), act);
        let h = self.m.ease(name(("switch over", act)), over as u8 as f32, 0., 16.);
        let on = self.m.ease(name(("switch", act)), on as u8 as f32, on as u8 as f32, 14.);
        self.r.round(r, r.h / 2., WHITE, self.a * (0.16 + 0.08 * h) * (1. - on));
        self.r.round(r, r.h / 2., self.accent, self.a * on);
        let (k, dark) = (r.h - 6., on * (luminance(self.accent) > 0.45) as u8 as f32);
        self.r.round(Rect::new(r.x + 3. + (r.w - r.h) * on, r.y + 3., k, k), k / 2., [1. - 0.92 * dark; 3], self.a);
    }
    fn icon(&self, s: &str, r: Rect, act: Act) {
        let h = self.press(r, act);
        self.r.round(r, r.h / 2., WHITE, self.a * 0.14 * h);
        self.r.text(s, Font::Icon, Center, r, WHITE, self.a * (0.7 + 0.3 * h));
        self.r.unsquish();
    }
    /// A row that lights up under the pointer.
    fn row(&self, r: Rect, act: Act, base: f32) {
        let over = self.hit(r, act);
        let h = self.m.ease(name(("over", act)), over as u8 as f32, 0., 18.);
        self.r.round(r, 9., WHITE, self.a * (base + 0.1 * h));
    }
    fn bar(&self, r: Rect, part: f32) {
        self.r.round(r, r.h / 2., WHITE, self.a * 0.15);
        let w = (r.w * part.clamp(0., 1.) * self.grow).max(if part > 0. { r.h } else { 0. });
        self.r.round(Rect { w, ..r }, r.h / 2., self.accent, self.a);
    }
}

/// The colour of the first or second ring.
fn shade(c: Rgb, i: usize) -> Rgb {
    if i == 0 { c } else { c.map(|v| v + (1. - v) * 0.6) }
}
fn luminance(c: Rgb) -> f32 {
    0.21 * c[0] + 0.72 * c[1] + 0.07 * c[2]
}

/// The number a text starts with, on its way up: "1,359 views" at half way is "680 views".
fn count_up(s: &str, part: f32) -> String {
    let end = s.find(|c: char| !(c.is_ascii_digit() || c == ',' || c == '.')).unwrap_or(s.len());
    let (digits, rest) = s.split_at(end);
    let places = digits.rsplit_once('.').map_or(0, |d| d.1.len());
    match digits.replace(',', "").parse::<f64>() {
        // "7:30 PM" and the like are no amounts.
        Ok(n) if part < 1. && !rest.starts_with(':') => {
            let n = format!("{:.places$}", n * part as f64);
            let whole = n.split('.').next().unwrap_or("").len();
            let commas = digits.contains(',');
            let grouped: String = n.char_indices().flat_map(|(i, c)| (commas && i > 0 && i < whole && (whole - i) % 3 == 0).then_some(',').into_iter().chain([c])).collect();
            grouped + rest
        }
        _ => s.into(),
    }
}

/// Each service's own colour, and a letter for its badge.
fn badge(s: Service) -> (Rgb, &'static str) {
    match s {
        Service::Claude | Service::ClaudeCode => ([0.85, 0.47, 0.34], "C"),
        Service::Codex => ([0.45, 0.42, 0.95], "Cx"),
        Service::DeepSeek => ([0.3, 0.42, 1.], "D"),
        Service::GitHub => ([0.25, 0.65, 0.36], "G"),
        Service::Gmail => ([0.9, 0.3, 0.26], "M"),
        Service::YouTube => ([0.93, 0.13, 0.13], "Y"),
        Service::Plausible => ([0.36, 0.32, 0.9], "P"),
        Service::DataFast => ([0.88, 0.45, 0.25], "Df"),
        Service::Dub => ([0.35, 0.35, 0.4], "d"),
        Service::Calendar => ([0.26, 0.52, 0.96], "31"),
        Service::Rates => ([0.2, 0.6, 0.45], "$"),
    }
}
/// Up to three short figures fit side by side as tiles; the rest is listed.
fn tiles(c: &Card) -> usize {
    let n = c.rows.iter().take_while(|r| !r.1.is_empty() && r.1.len() <= 9 && r.0.len() <= 15).count();
    if (2..=3).contains(&n) && c.rows[n..].iter().all(|r| r.1.is_empty()) { n } else { 0 }
}

/// The name a file's icon has for the renderer.
pub fn picture(path: &str) -> String {
    format!("shelf {path}")
}
fn limit_names() -> impl Iterator<Item = &'static str> {
    LIMITS.into_iter().map(Service::name).chain(MORE_AI.into_iter().map(|m| m.0))
}
/// Fields whose contents nobody looking at the screen should see.
fn hidden(hint: &str) -> bool {
    ["key", "password", "Token", "Secret"].iter().any(|w| hint.contains(w))
}

/// "9:41" or "1:05:00".
pub fn clock(s: i64) -> String {
    crate::clock(s as f64)
}
fn hours(secs: u32) -> String {
    match secs / 60 {
        m if m < 60 => format!("{m}m"),
        m => format!("{}h {}m", m / 60, m % 60),
    }
}
fn today(t: &Local) -> i64 {
    day_number(t.year, t.month, t.day)
}

/// "Trip 2027-01-15" or "Trip 15/1": the name, then the date. Without a year, the next such day.
fn parse_countdown(s: &str, today: (i64, i64, i64)) -> Option<store::Countdown> {
    let (name, date) = s.trim().rsplit_once(' ')?;
    let parts: Vec<i64> = date.split(['-', '/', '.']).map(|p| p.parse().ok()).collect::<Option<_>>()?;
    let now = day_number(today.0, today.1, today.2);
    let valid = |y: i64, m: i64, d: i64| {
        ((1970..=9999).contains(&y) && (1..=12).contains(&m) && d >= 1 && d <= month_days(y, m)).then(|| day_number(y, m, d))
    };
    let day = match parts[..] {
        [y, m, d] if y > 31 => valid(y, m, d)?,
        [d, m, y] => valid(y, m, d)?,
        [d, m] => valid(today.0, m, d).filter(|n| *n >= now).or_else(|| valid(today.0 + 1, m, d))?,
        _ => return None,
    };
    (day >= now).then(|| store::Countdown { name: name.trim().into(), day })
}

/// The newest clips and when they were saved, from their names.
fn newest_clips() -> Vec<(PathBuf, String)> {
    let Ok(all) = std::fs::read_dir(record::folder()) else { return vec![] };
    let clips = all.flatten().map(|f| f.path());
    let mut clips: Vec<_> = clips.filter(|p| p.extension().is_some_and(|e| e == "mp4")).collect();
    clips.sort_by_cached_key(|p| std::cmp::Reverse(p.metadata().and_then(|m| m.modified()).ok()));
    let when = |p: PathBuf| {
        let name = p.file_stem()?.to_string_lossy().trim_start_matches("Clip ").to_string();
        let when = clip_time(&name, &system::local()).unwrap_or(name);
        Some((p, when))
    };
    clips.into_iter().take(3).filter_map(when).collect()
}

/// "2026-12-23 19-31-02" as "today 7:31 PM", "yesterday ..." or "Dec 3, ...".
fn clip_time(name: &str, now: &Local) -> Option<String> {
    let n: Vec<i64> = name.split([' ', '-']).map(|p| p.parse().ok()).collect::<Option<_>>()?;
    let [year, month, day, hour, minute, _] = n[..] else { return None };
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 {
        return None;
    }
    let at = Local { year, month, day, hour, minute };
    let date = match today(now) - today(&at) {
        0 => "today".into(),
        1 => "yesterday".into(),
        _ => {
            const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
            format!("{} {day},", MONTHS[month as usize - 1])
        }
    };
    Some(format!("{date} {}", system::time_of(&at)))
}

impl Panel {
    pub fn new(path: PathBuf, tx: Option<Tx>) -> Self {
        let store = Store::load(&path);
        let mut new = Self {
            clip_keys: "",
            copies: copies::List::with(&store.kept),
            store,
            path,
            tab: 0,
            page: Home,
            hits: RefCell::default(),
            field: None,
            input: Input::default(),
            problem: "",
            clips: vec![],
            cut: None,
            list: 0,
            next_break: 0,
            tx,
            cards: HashMap::new(),
            busy: HashSet::new(),
            form: vec![],
            leaving: None,
            linking: false,
            choosing: false,
            arranging: false,
            unfolded: None,
            changes: 0,
            apps: vec![],
            found: vec![],
            recent: vec![],
            drives: vec![],
            bin: (0, 0),
            only_kept: false,
            chosen: 0,
            first: 0,
            paste: None,
            about: vec![],
            shelf_first: 0,
            grab: None,
            agents: vec![],
            lyrics: Lyrics::default(),
            song_at: None,
            kuppo: false,
            papers: vec![],
            first_paper: None,
            open: false,
            motion: Motion::new(),
            close: false,
            picking: false,
        };
        new.settle();
        new
    }

    pub fn save(&self) {
        if let Err(e) = self.store.save(&self.path) {
            record::log(&format!("widgets not saved: {e}"));
        }
    }

    pub fn shows(&self, p: Page) -> bool {
        !self.store.hidden.iter().any(|h| h == p.name())
    }
    pub fn set_shown(&mut self, p: Page, on: bool) {
        self.store.hidden.retain(|h| h != p.name());
        if !on {
            self.store.hidden.push(p.name().into());
        }
        self.settle();
        self.save();
    }
    /// Leaves a page that was switched off for the nearest one that shows.
    fn settle(&mut self) {
        if !self.shows(self.page) {
            let all = (0..TABS.len()).flat_map(|t| TABS[t].1.iter().map(move |p| (t, *p)));
            let (tab, _) = (self.tab, self.page);
            let mut all: Vec<_> = all.filter(|p| self.shows(p.1)).collect();
            all.sort_by_key(|p| p.0 != tab);
            (self.tab, self.page) = all.first().copied().unwrap_or((0, Home));
        }
    }
    /// The one on screen counts as well: something may lead to a page that is switched off.
    fn shown(&self, tab: usize) -> Vec<Page> {
        TABS[tab].1.iter().copied().filter(|p| self.shows(*p) || *p == self.page && *p != Home).collect()
    }
    /// The tabs with something in them. A single one needs no row.
    fn tabs(&self) -> Vec<usize> {
        let all: Vec<usize> = (0..TABS.len()).filter(|t| !self.shown(*t).is_empty()).collect();
        if all.len() < 2 { vec![] } else { all }
    }
    /// Nothing but Home is left, or not even that, so the music can have more room.
    pub fn is_bare(&self) -> bool {
        !self.arranging && self.page == Home && self.tabs().is_empty()
    }
    /// How many of a tab's widgets are on.
    fn count(&self, tab: usize) -> usize {
        TABS[tab].1.iter().filter(|p| self.shows(**p)).count()
    }
    /// Where things are in the list to choose from: each tab's row, and the widgets of the open one.
    fn picks(&self) -> (Vec<f32>, Vec<(Page, Rect)>, f32) {
        let (mut y, mut rows, mut chips) = (PICK.0, vec![], vec![]);
        for (t, (_, pages)) in TABS.iter().enumerate() {
            rows.push(y);
            y += PICK.1;
            if self.unfolded == Some(t) {
                let (places, end) = wrap(pages.iter().map(|p| p.name()), y);
                chips = pages.iter().copied().zip(places).collect();
                y = end;
            }
        }
        (rows, chips, y)
    }

    /// Chips naming the pages of this tab, wrapped into rows.
    fn chips(&self) -> Vec<(Page, Rect)> {
        let pages = self.shown(self.tab);
        if pages.len() < 2 {
            return vec![];
        }
        let (mut x, mut y, mut out) = (0., 0., vec![]);
        for p in pages {
            let w = 18. + p.name().len() as f32 * 6.4;
            if x + w > 352. {
                (x, y) = (0., y + 30.);
            }
            out.push((p, Rect::new(x, y, w, 24.)));
            x += w + 6.;
        }
        out
    }

    pub fn height(&self) -> f32 {
        if self.arranging {
            return self.picks().2 + 62.;
        }
        let chips = self.chips().last().map_or(0., |c| c.1.y + 32.);
        let tabs = if self.tabs().is_empty() { 0. } else { 42. };
        tabs + chips + self.page_height()
    }

    /// Home has only what belongs to widgets that are on, and the clips: where each part starts, and its end.
    fn home_parts(&self) -> (Option<f32>, f32, Option<f32>, Option<f32>, f32) {
        let mut y = 0.;
        let mut take = |on: bool, tall: f32| {
            let at = y;
            y += if on { tall } else { 0. };
            on.then_some(at)
        };
        let timer = take(self.shows(Timer) || self.shows(Focus), 54.);
        let lists = take(true, 154.).unwrap_or(0.);
        let week = take(self.shows(Week), 70.);
        let next = take(self.next_event().is_some(), 44.);
        (timer, lists, week, next, y - 2.)
    }
    /// The lists on Home, and the one that shows.
    fn lists(&self) -> (Vec<usize>, usize) {
        let all: Vec<usize> = [(0, self.shows(Copies)), (1, self.shows(Todos)), (2, true)].into_iter().filter(|l| l.1).map(|l| l.0).collect();
        let now = if all.contains(&self.list) { self.list } else { all[0] };
        (all, now)
    }

    /// Cards with a varying amount in them are only as tall as they need.
    fn page_height(&self) -> f32 {
        match self.page {
            Home if !self.shows(Home) => 0.,
            Home => self.home_parts().4,
            Words if !matches!(self.lyrics.found, Song::Words(_)) => 96.,
            Agents if self.agents.is_empty() => 78.,
            Agents => 16. + AGENT * self.agents.len().min(AGENTS_SHOWN) as f32 + if self.agents.len() > AGENTS_SHOWN { 20. } else { 0. },
            Copies if !self.store.copies => 134.,
            Shelf if self.store.shelf.is_empty() => 96.,
            Shelf => COPIES_TOP + COPY * self.store.shelf.len().min(COPIES_SHOWN) as f32 + 12.,
            AllLimits => self.limits_height(),
            Storage => 22. + 43. * self.drives.len().clamp(1, 3) as f32,
            Online(Service::Calendar) if self.asks_link() => 132.,
            Online(s) if !self.connected(s) => 96. + 36. * s.fields().len() as f32,
            Online(Service::Rates) => 112.,
            Online(s) => match self.answer(s) {
                Some(Ok(c)) => {
                    let n = tiles(c);
                    let listed = c.rows.len().min(MOST_ROWS) - n;
                    let all = [(!c.bars.is_empty(), 92.), (n > 0, 54.), (!c.days.is_empty(), 90.), (listed > 0, 24. * listed as f32 + 4.)];
                    72. + all.iter().filter(|b| b.0).map(|b| b.1).sum::<f32>() + if s == Service::Calendar && !self.saved(s) { 36. } else { 0. }
                }
                _ if s == Service::Calendar && !self.saved(s) => 112.,
                _ => 80.,
            },
            p => p.height(),
        }
    }

    pub fn opened(&mut self) {
        self.open = true;
        self.settle();
        self.motion.still = !system::animations();
        self.motion.tab.set(0.);
        self.motion.page.set(0.);
        self.clips = newest_clips();
        self.look();
    }
    /// Keeps what was typed in the notes; anything half-typed elsewhere stays in its field.
    pub fn closed(&mut self) {
        self.open = false;
        self.arranging = false;
        self.motion.stop();
        self.leave_field();
    }
    pub fn typing(&self) -> bool {
        self.field.is_some()
    }
    fn leave_field(&mut self) {
        if self.field.take() == Some(Field::Notes) {
            self.store.notes = self.input.string();
            self.save();
        }
        self.problem = "";
    }

    fn connected(&self, s: Service) -> bool {
        self.saved(s) || s == Service::Calendar && events::any()
    }
    fn saved(&self, s: Service) -> bool {
        self.store.connected.iter().any(|c| c == s.name())
    }
    /// Whether the calendar's page asks for its private link.
    fn asks_link(&self) -> bool {
        !self.saved(Service::Calendar) && (self.linking || !events::any())
    }
    fn limits(&self) -> (Vec<Service>, Vec<(&'static str, &'static str)>) {
        let on = |n: &str| self.limit_shown(n);
        (LIMITS.into_iter().filter(|s| on(s.name())).collect(), MORE_AI.into_iter().filter(|m| on(m.0)).collect())
    }
    fn limit_shown(&self, name: &str) -> bool {
        match &self.store.limits {
            Some(l) => l.iter().any(|n| n == name),
            None => ["Claude", "Codex", "DeepSeek"].contains(&name),
        }
    }
    fn limits_height(&self) -> f32 {
        let end = if self.choosing {
            wrap(limit_names(), 40.).1
        } else {
            let (own, sites) = self.limits();
            let top = if own.is_empty() && sites.is_empty() { 40. } else { 10. + own.len() as f32 * LIMIT };
            wrap(sites.iter().map(|s| s.0), top).1
        };
        end + 46.
    }
    pub fn add_link(&mut self) {
        self.linking = true;
    }
    fn answer(&self, s: Service) -> Option<&Result<Card, String>> {
        self.cards.get(&s).map(|c| &c.1)
    }
    pub fn answered(&mut self, s: Service, c: Result<Card, String>) {
        self.busy.remove(&s);
        // Without internet, the last good answer beats an error.
        if c.is_err() && matches!(self.answer(s), Some(Ok(_))) {
            self.cards.entry(s).and_modify(|c| c.0 = now());
        } else if self.connected(s) {
            self.cards.insert(s, (now(), c));
        }
    }
    pub fn apps_found(&mut self, all: Vec<Found>) {
        self.apps = all;
        self.update_found();
    }
    fn update_found(&mut self) {
        let text = if self.field == Some(Field::Search) { self.input.string() } else { String::new() };
        self.found = tools::search(&self.apps, &text, 4);
    }

    /// Asks the services on screen for news, if theirs is old. Never while the notch is closed.
    fn refresh(&mut self) {
        let on_page = match &self.page {
            Online(s) => vec![*s],
            AllLimits => self.limits().0,
            Home if self.shows(Online(Service::Calendar)) => vec![Service::Calendar],
            _ => return,
        };
        if self.changes != events::changes() {
            self.changes = events::changes();
            if let Some(c) = self.cards.get_mut(&Service::Calendar) {
                c.0 = 0;
            }
        }
        for s in &on_page {
            let old = self.cards.get(s).is_none_or(|c| now() - c.0 >= s.fresh_for());
            if self.open && old && self.connected(*s) && let Some(tx) = &self.tx && self.busy.insert(*s) {
                online::ask(tx, *s);
            }
        }
    }

    /// Reads what the page on screen shows about this PC.
    fn look(&mut self) {
        match self.page {
            Search if self.apps.is_empty() => {
                if let Some(tx) = self.tx.clone() {
                    std::thread::spawn(move || {
                        system::use_com();
                        tx.send(Event::Apps(tools::apps()));
                    });
                }
            }
            Recent => self.recent = tools::recent(5),
            Storage => self.drives = tools::drives(),
            Bin => self.bin = tools::bin(),
            Shelf => self.about = self.store.shelf.iter().map(Thing::about).collect(),
            Wallpaper => self.papers = tools::wallpapers(),
            _ => {}
        }
        self.refresh();
    }

    /// A colour was picked, or nothing if it was called off.
    pub fn picked(&mut self, colour: Option<String>) {
        self.picking = false;
        if let Some(c) = colour {
            tools::copy(&c);
            self.store.colours.retain(|x| *x != c);
            self.store.colours.insert(0, c);
            self.store.colours.truncate(6);
            self.save();
        }
    }

    /// Time left on whatever is counting down, for the closed notch.
    pub fn badge(&self) -> Option<String> {
        let t = self.store.timer.filter(|t| t.running()).or(self.store.focus.timer.filter(|t| t.running()))?;
        Some(clock(t.left(now())))
    }

    /// How much is left of it, 1 to 0.
    pub fn badge_part(&self) -> f32 {
        let t = self.store.timer.filter(|t| t.running()).or(self.store.focus.timer.filter(|t| t.running()));
        t.map_or(0., |t| t.left(now()) as f32 / t.length.max(1) as f32)
    }

    /// True while something is still on its way.
    pub fn moving(&self) -> bool {
        self.open && self.motion.moving()
    }

    /// Called every second; returns what to announce.
    pub fn tick(&mut self) -> Vec<String> {
        let (now, mut say, mut changed) = (now(), vec![], false);
        if self.store.timer.is_some_and(|t| t.finished(now)) {
            say.push(format!("Time's up  \u{B7}  {}", clock(self.store.timer.take().map_or(0, |t| t.length))));
            changed = true;
        }
        let rounds = self.store.focus.done;
        if let Some(s) = self.store.focus.tick(now) {
            self.store.together.rounds += self.store.focus.done.saturating_sub(rounds);
            say.push(s.into());
            changed = true;
        }
        if self.store.breaks > 0 {
            // Away from the PC counts as a break.
            if self.next_break == 0 || system::idle_seconds() > 120 {
                self.next_break = now + self.store.breaks * 60;
            } else if now >= self.next_break {
                self.next_break = now + self.store.breaks * 60;
                say.push("Time for a short break".into());
            }
        }
        if self.store.track_use && now % 5 == 0 && system::idle_seconds() < 180 && let Some(app) = system::front_app() {
            let t = system::local();
            self.store.used(today(&t), (t.hour * 60 + t.minute) as u16, &app, 5);
            // Once a minute is plenty for the disk.
            changed |= now % 60 == 0;
        }
        let date = system::local();
        changed |= self.store.together.tick(today(&date), &date);
        if self.kuppo && let Some(h) = self.store.together.news() {
            say.push(format!("Kuppo has something new  \u{B7}  {}", h.name()));
            changed = true;
        }
        if changed {
            self.save();
        }
        self.refresh();
        if self.open && self.page == Bin {
            self.bin = tools::bin();
        }
        say
    }

    pub fn at(&self, p: (f32, f32)) -> Option<Act> {
        self.hits.borrow().iter().rev().find(|h| h.0.contains(p)).map(|h| h.1)
    }

    pub fn click(&mut self, p: (f32, f32)) {
        let act = self.at(p);
        // Connecting uses what is still in the field, and a found app needs the search text.
        let keeps = matches!(act, Some(Act::Connect(_) | Act::OpenApp(_) | Act::Type(Field::Connect(_)) | Act::OnlyKept | Act::CopyAgain(_) | Act::Keep(_) | Act::Forget(_)));
        if !keeps && act != self.field.map(Act::Type) {
            self.leave_field();
        }
        if !matches!(act, Some(Act::Disconnect(_))) {
            self.leaving = None;
        }
        if let Some(a) = act {
            self.motion.kick(name(("press", a)), 1.);
            self.act(a);
        }
    }

    pub fn act(&mut self, a: Act) {
        let (now, s) = (now(), &mut self.store);
        match a {
            Act::Tab(t) => {
                self.tab = t;
                self.page = self.shown(t).first().copied().unwrap_or(Home);
                self.settle();
                self.motion.tab.set(0.);
                self.motion.page.set(0.);
                self.form.clear();
                self.look();
                return;
            }
            Act::Go(p) => {
                self.tab = TABS.iter().position(|t| t.1.contains(&p)).unwrap_or(0);
                if self.page != p {
                    self.motion.page.set(0.);
                }
                self.page = p;
                self.form.clear();
                (self.linking, self.choosing, self.arranging) = (false, false, false);
                self.look();
                return;
            }
            Act::Arrange => {
                self.arranging = !self.arranging;
                self.unfolded = None;
                self.settle();
                self.motion.tab.set(0.);
                self.motion.page.set(0.);
                self.look();
                return;
            }
            Act::Unfold(t) => {
                self.unfolded = if self.unfolded == Some(t) { None } else { Some(t) };
                return;
            }
            Act::Show(p) => return self.set_shown(p, !self.shows(p)),
            Act::ShowAll(t) => {
                let on = self.count(t) == 0;
                TABS[t].1.iter().for_each(|p| self.set_shown(*p, on));
                return;
            }
            Act::Basics => {
                pages().for_each(|p| self.set_shown(p, false));
                return self.set_shown(Home, true);
            }
            Act::Everything => {
                self.store.hidden.clear();
                self.settle();
            }
            Act::Type(f) => {
                if self.field != Some(f) {
                    let start = match f {
                        Field::Notes => s.notes.clone(),
                        Field::Connect(i) => {
                            self.keep_form();
                            self.form.get(i).cloned().unwrap_or_default()
                        }
                        _ => String::new(),
                    };
                    self.input = Input::new(&start);
                    self.field = Some(f);
                }
                return;
            }
            Act::List(i) => {
                self.list = i;
                return;
            }
            Act::Cut(i) => {
                self.cut = self.clips.get(i).map(|c| c.0.clone());
                return;
            }
            Act::Clip(i) => {
                if let Some((p, _)) = self.clips.get(i) {
                    system::open(&p.to_string_lossy());
                    self.close = true;
                }
                return;
            }
            Act::Snip | Act::OpenBin | Act::Visit(_) | Act::OpenApp(_) | Act::OpenRecent(_) => {
                let what = match a {
                    Act::Snip => Some("ms-screenclip:"),
                    Act::OpenBin => Some("shell:RecycleBinFolder"),
                    Act::Visit(url) => Some(url),
                    Act::OpenApp(i) => self.found.get(i).map(|f| &f.target[..]),
                    Act::OpenRecent(i) => self.recent.get(i).map(|f| &f.target[..]),
                    _ => None,
                };
                if let Some(w) = what {
                    system::open(w);
                    self.close = true;
                }
                return;
            }
            Act::OnlyKept => {
                (self.only_kept, self.chosen, self.first) = (!self.only_kept, 0, 0);
                return;
            }
            Act::ClearCopies => {
                self.copies.clear();
                (self.chosen, self.first) = (0, 0);
                return;
            }
            Act::Forget(id) | Act::Keep(id) => {
                if let Act::Keep(_) = a { self.copies.keep(id) } else { self.copies.forget(id) }
                self.store.kept = self.copies.kept();
                self.choose(0);
            }
            Act::CopyAgain(id) => {
                let done = self.copies.get(id).is_some_and(|i| copies::give(&i.what));
                self.problem = if done { "Copied" } else { "Another app is using the clipboard" };
                return;
            }
            Act::Paste(id) => {
                self.paste = self.copies.get(id).map(|i| i.what.clone());
                self.close = self.paste.is_some();
                return;
            }
            Act::Copies(on) => {
                s.copies = on;
                self.copies.clear();
                (self.only_kept, self.chosen, self.first) = (false, 0, 0);
            }
            Act::Hold(_) | Act::HoldAll => {
                self.grab = Some(a);
                return;
            }
            Act::LetGo(i) if i < s.shelf.len() => {
                s.shelf.remove(i);
                self.look();
            }
            Act::ClearShelf => s.shelf.clear(),
            Act::PickColour => {
                (self.picking, self.close) = (true, true);
                return;
            }
            Act::CopyColour(i) => {
                if let Some(c) = s.colours.get(i) {
                    tools::copy(c);
                    self.problem = "Copied";
                }
                return;
            }
            Act::EmptyBin => return tools::empty_bin(),
            Act::Paper(step) => {
                let now = tools::wallpaper();
                let next = if step == 0 {
                    self.first_paper.take()
                } else {
                    let n = self.papers.len() as i32;
                    let i = now.as_ref().and_then(|p| self.papers.iter().position(|x| x == p)).map_or(-1, |i| i as i32);
                    if self.first_paper.is_none() {
                        self.first_paper = now;
                    }
                    (n > 0).then(|| self.papers[(i.max(if step < 0 { 0 } else { -1 }) + step).rem_euclid(n) as usize].clone())
                };
                if let Some(p) = next {
                    tools::set_wallpaper(&p);
                }
                return;
            }
            Act::Connect(service) => return self.connect(service),
            Act::Link => {
                self.linking = !self.linking;
                return;
            }
            Act::EditLimits => {
                self.choosing = !self.choosing;
                return self.refresh();
            }
            Act::Limit(name) => {
                let mut on: Vec<String> = limit_names().filter(|n| self.limit_shown(n)).map(Into::into).collect();
                match on.iter().position(|n| n == name) {
                    Some(i) => _ = on.remove(i),
                    None => on.push(name.into()),
                }
                self.store.limits = Some(on);
            }
            Act::Disconnect(service) => {
                if self.leaving.replace(service) != Some(service) {
                    return;
                }
                self.leaving = None;
                online::forget(service);
                if service == Service::Claude && let Err(e) = online::disconnect_claude(&online::claude_settings()) {
                    record::log(&format!("claude status line: {e}"));
                }
                self.store.connected.retain(|c| c != service.name());
                self.cards.remove(&service);
                if service == Service::Calendar {
                    calendar::forget_link();
                    events::changed();
                }
            }
            Act::TimerStart(n) => s.timer = Some(store::Timer::start(n, now)),
            Act::TimerToggle => s.timer.iter_mut().for_each(|t| t.toggle(now)),
            Act::TimerStop => s.timer = None,
            Act::Rhythm(i) => s.focus = store::Focus { rhythm: i, ..Default::default() },
            Act::FocusStart => s.focus.start(now),
            Act::FocusToggle => s.focus.timer.iter_mut().for_each(|t| t.toggle(now)),
            Act::FocusStop => s.focus.timer = None,
            Act::WatchToggle => s.stopwatch.toggle(now),
            Act::WatchReset => s.stopwatch = Default::default(),
            Act::Breaks(m) => (s.breaks, self.next_break) = (m, now + m * 60),
            Act::City(i) => {
                let name = CITIES[i].0;
                if s.cities.iter().any(|c| c == name) {
                    s.cities.retain(|c| c != name);
                } else if s.cities.len() < MOST_CITIES {
                    s.cities.push(name.into());
                }
            }
            Act::CountdownDelete(i) if i < s.countdowns.len() => drop(s.countdowns.remove(i)),
            Act::Tick(i) => {
                if let Some(t) = s.todos.get_mut(i) {
                    t.done = !t.done;
                    s.together.todos += t.done as u32;
                }
            }
            Act::TodoDelete(i) if i < s.todos.len() => drop(s.todos.remove(i)),
            Act::TrackUse(on) => s.track_use = on,
            // The window asks for them, as it knows the song.
            Act::Lyrics(on) => return lyrics::set_wanted(on),
            Act::OpenAgent(i) => {
                if let Some(o) = self.agents.get(i).and_then(|a| a.open.as_ref()) {
                    system::open(o);
                    self.close = true;
                }
                return;
            }
            Act::Wear(h) => {
                if !h.earned(&s.together) {
                    return;
                }
                s.together.wears = h;
            }
            Act::CountdownDelete(_) | Act::TodoDelete(_) | Act::LetGo(_) => return,
        }
        self.save();
    }

    /// Takes what was dropped on the notch, and says what to tell the user.
    pub fn hold(&mut self, things: Vec<Thing>) -> Option<String> {
        let (n, first) = (things.len(), things.first()?.name());
        let held = shelf::add(&mut self.store.shelf, things);
        if held == 0 {
            return Some("My paws are full".into());
        }
        self.shelf_first = 0;
        // The next look inside is most likely for this. It saves as well.
        self.set_shown(Shelf, true);
        self.act(Act::Go(Shelf));
        Some(if held < n { format!("Got {held} of {n}, my paws are full") } else if n == 1 { format!("Got it  \u{B7}  {first}") } else { format!("Got it  \u{B7}  {n} things") })
    }
    /// The things the pointer has hold of.
    pub fn grabbed(&self, a: Act) -> Vec<Thing> {
        match a {
            Act::Hold(i) => self.store.shelf.get(i).cloned().into_iter().collect(),
            _ => self.store.shelf.clone(),
        }
    }
    /// They were dragged somewhere.
    pub fn taken(&mut self, things: &[Thing]) {
        self.store.shelf.retain(|t| !things.contains(t));
        self.save();
        self.look();
    }
    /// It was only clicked.
    pub fn open_held(&mut self, a: Act) {
        let Act::Hold(i) = a else { return };
        match self.store.shelf.get(i) {
            Some(t @ Thing::File(p)) if t.about().is_some() => system::open(p),
            Some(t @ Thing::Text(l)) if t.is_link() => system::open(l),
            Some(Thing::Text(t)) => {
                tools::copy(t);
                self.problem = "Copied";
                return;
            }
            _ => return self.look(),
        }
        self.close = true;
    }

    /// Whether the clipboard should be followed.
    pub fn follows_copies(&self) -> bool {
        self.store.copies && self.shows(Copies)
    }
    pub fn copied(&mut self, what: What) {
        if self.follows_copies() {
            self.copies.add(what);
        }
    }
    /// Shows the clipboard list, ready to type, or puts it away.
    pub fn go_to_copies(&mut self, open: bool) -> bool {
        if open && self.page == Copies {
            return false;
        }
        self.leave_field();
        if !self.shows(Copies) {
            self.set_shown(Copies, true);
        }
        self.act(Act::Go(Copies));
        (self.only_kept, self.chosen, self.first) = (false, 0, 0);
        if self.store.copies {
            self.act(Act::Type(Field::Copies));
        }
        true
    }
    fn found_copies(&self) -> Vec<&copies::Item> {
        let text = if self.field == Some(Field::Copies) { self.input.string() } else { String::new() };
        self.copies.find(&text, self.only_kept)
    }
    /// Moves the choice, and the list with it.
    fn choose(&mut self, by: i32) {
        let n = self.found_copies().len();
        self.chosen = (self.chosen as i32 + by).clamp(0, n.max(1) as i32 - 1) as usize;
        self.first = self.first.clamp((self.chosen + 1).saturating_sub(COPIES_SHOWN), self.chosen).min(n.saturating_sub(COPIES_SHOWN));
    }
    pub fn wheel(&mut self, by: f32) {
        if self.page == Shelf {
            let most = self.store.shelf.len().saturating_sub(COPIES_SHOWN);
            self.shelf_first = (self.shelf_first as i32 - by.round() as i32).clamp(0, most as i32) as usize;
        }
        if self.page == Copies && self.store.copies {
            let most = self.found_copies().len().saturating_sub(COPIES_SHOWN);
            self.first = (self.first as i32 - by.round() as i32).clamp(0, most as i32) as usize;
            self.chosen = self.chosen.clamp(self.first, self.first + COPIES_SHOWN - 1);
        }
    }

    /// Moves what is in the field being typed into the form.
    fn keep_form(&mut self) {
        if let Some(Field::Connect(i)) = self.field {
            self.form.resize(self.form.len().max(i + 1), String::new());
            self.form[i] = self.input.string().trim().to_string();
        }
    }

    fn connect(&mut self, s: Service) {
        self.keep_form();
        self.form.resize(s.fields().len(), String::new());
        // GitHub can use the sign-in of its own command line tool instead.
        if s != Service::GitHub && self.form.iter().any(String::is_empty) {
            self.problem = "Fill this in first";
            return;
        }
        let exe = std::env::current_exe().unwrap_or_default();
        let done = match s {
            Service::Claude => online::connect_claude(&online::claude_settings(), &exe.to_string_lossy()),
            _ if s.fields().is_empty() => Ok(()),
            _ => online::save(s, &self.form),
        };
        if let Err(e) = done {
            record::log(&format!("{}: {e}", s.name()));
            self.problem = if s == Service::Claude { "Claude Code has a status line of its own already" } else { "Windows couldn't store the key" };
            return;
        }
        (self.field, self.input, self.problem) = (None, Input::default(), "");
        self.form.clear();
        self.store.connected.push(s.name().into());
        self.save();
        if s == Service::Calendar {
            calendar::forget_link();
            events::changed();
            self.linking = false;
        }
        self.refresh();
    }

    /// Returns false when the key wasn't for a text field.
    pub fn key(&mut self, k: Key) -> bool {
        let Some(f) = self.field else { return false };
        self.problem = "";
        match k {
            Key::Escape => {
                self.leave_field();
                // The list was opened for this one thing.
                self.close |= f == Field::Copies;
            }
            Key::Up | Key::Down if f == Field::Copies => self.choose(if k == Key::Up { -1 } else { 1 }),
            Key::Enter if f == Field::Copies => {
                if let Some(id) = self.found_copies().get(self.chosen).map(|i| i.id) {
                    self.act(Act::Paste(id));
                }
            }
            Key::Enter if f == Field::Notes => self.input.key(Key::Char('\n'), 2000),
            Key::Enter => self.submit(f),
            Key::Tab => {
                if let (Field::Connect(i), Online(s)) = (f, self.page) {
                    self.act(Act::Type(Field::Connect((i + 1) % s.fields().len())));
                }
            }
            k => {
                let most = match f {
                    Field::Notes => 2000,
                    Field::Connect(_) => 400,
                    _ => 80,
                };
                let old = self.input.text.len();
                self.input.key(k, most);
                if f == Field::Copies && old != self.input.text.len() {
                    (self.chosen, self.first) = (0, 0);
                }
            }
        }
        if f == Field::Search {
            self.update_found();
        }
        true
    }

    pub fn add_todo(&mut self, text: String) -> Result<(), &'static str> {
        let all = &mut self.store.todos;
        // Finished ones make room first.
        if all.len() >= MOST_TODOS && let Some(i) = all.iter().position(|t| t.done) {
            all.remove(i);
        }
        if all.len() >= MOST_TODOS {
            return Err("Finish one first: the list holds 5");
        }
        all.push(store::Todo { text, done: false });
        self.save();
        Ok(())
    }
    /// A new line at the end of the notes.
    pub fn add_note(&mut self, text: &str) -> Result<(), &'static str> {
        // They may be open right now.
        self.leave_field();
        let old = self.store.notes.trim_end();
        if old.chars().count() + text.chars().count() + 1 > 2000 {
            return Err("Your notes are full");
        }
        self.store.notes = if old.is_empty() { text.into() } else { format!("{old}\n{text}") };
        self.save();
        Ok(())
    }

    fn submit(&mut self, f: Field) {
        let text = self.input.string().trim().to_string();
        if text.is_empty() {
            return;
        }
        let t = system::local();
        let s = &mut self.store;
        match f {
            Field::Todo => {
                if let Err(why) = self.add_todo(text) {
                    self.problem = why;
                    return;
                }
            }
            Field::Length => match parse_length(&text) {
                Some(n) => {
                    s.timer = Some(store::Timer::start(n, now()));
                    self.field = None;
                }
                None => {
                    self.problem = "Try 10, 90s or 1h 30m";
                    return;
                }
            },
            Field::Countdown => match parse_countdown(&text, (t.year, t.month, t.day)) {
                Some(_) if s.countdowns.len() >= MOST_COUNTDOWNS => {
                    self.problem = "Remove one first: there's room for 4";
                    return;
                }
                Some(c) => {
                    s.countdowns.push(c);
                    s.countdowns.sort_by_key(|c| c.day);
                }
                None => {
                    self.problem = "Try: Trip 15/1 or Trip 2027-01-15";
                    return;
                }
            },
            Field::Search => return self.act(Act::OpenApp(0)),
            Field::Connect(i) => {
                if let Online(s) = self.page {
                    let next = if i + 1 < s.fields().len() { Act::Type(Field::Connect(i + 1)) } else { Act::Connect(s) };
                    self.act(next);
                }
                return;
            }
            // The answer is already on screen.
            Field::Notes | Field::Units | Field::Money | Field::Copies => return,
        }
        self.input = Input::default();
        self.save();
    }

    /// `at` is the top left of the panel, which is 380 wide.
    pub fn draw(&self, r: &Renderer, at: (f32, f32), hover: Option<(f32, f32)>, accent: Rgb, a: f32) {
        self.hits.borrow_mut().clear();
        let m = &self.motion;
        m.begin();
        let settled = |t: f32| if m.still { None } else { Some((t, at.1)) };
        let grow = if m.still { 1. } else { out((m.page.get() - 0.12) / 0.8) };
        let ui = Ui { r, hits: &self.hits, hover, accent, a, m, grow };
        let (x, mut y) = (at.0 + 14., at.1);
        // At the right end of the batteries' row, where it is also when nothing else is left.
        ui.icon("\u{E713}", Rect::new(x + 322., y + self.height() + 4., 28., 28.), Act::Arrange);
        if self.arranging {
            r.enter.set(settled(m.page.get()));
            self.draw_choice(&ui, x, y);
            r.enter.set(None);
            return;
        }
        let tabs = self.tabs();
        if let Some(place) = tabs.iter().position(|t| *t == self.tab) {
            let each = 352. / tabs.len() as f32;
            // One light slides from tab to tab, and another from chip to chip.
            let to = each * place as f32;
            let slide = m.spring(name("tab"), to, to);
            let lean = 1. + 0.0035 * (slide - to).abs().min(60.);
            let b = Rect::new(x + slide + 3., y, each - 6., 30.);
            r.round(Rect::new(b.x - b.w * (lean - 1.) / 2., b.y, b.w * lean, b.h), 15., accent.map(|v| 0.5 + 0.5 * v), a * 0.2);
            for (i, t) in tabs.into_iter().enumerate() {
                let b = Rect::new(x + each * i as f32 + 3., y, each - 6., 30.);
                let h = ui.press(b, Act::Tab(t));
                let on = m.ease(name(("tab", t)), (t == self.tab) as u8 as f32, 0., 14.);
                r.text(TABS[t].0, Font::Icon, Center, b, WHITE, a * (0.5 + 0.2 * h * (1. - on) + 0.5 * on));
                r.unsquish();
            }
            y += 42.;
        }
        r.enter.set(settled(m.tab.get()));
        let chips = self.chips();
        if let Some((_, c)) = chips.iter().find(|c| c.0 == self.page) {
            let go = |what, to| m.spring(name((what, self.tab)), to, to);
            let r2 = Rect::new(x + go("x", c.x), y + go("y", c.y), go("w", c.w), c.h);
            r.round(r2, c.h / 2., [0.96; 3], a);
        }
        for (p, c) in &chips {
            let b = Rect::new(x + c.x, y + c.y, c.w, c.h);
            let h = ui.press(b, Act::Go(*p));
            let on = m.ease(name(("chip", *p)), (*p == self.page) as u8 as f32, (*p == self.page) as u8 as f32, 16.);
            r.round(b, c.h / 2., WHITE, a * 0.1 * h * (1. - on));
            r.text(p.name(), Font::Small, Center, b, [1. - 0.93 * on; 3], a * (0.62 + 0.38 * on.max(h)));
            r.unsquish();
        }
        y += chips.last().map_or(0., |c| c.1.y + 32.);
        r.enter.set(if m.still { None } else { Some((m.page.get(), y)) });
        self.draw_page(&ui, x, y);
        r.enter.set(None);
    }

    /// The list to choose from: tabs with a switch each, and the widgets of the one that is open.
    fn draw_choice(&self, ui: &Ui, x: f32, y: f32) {
        let at = |dx: f32, dy: f32, w: f32, h: f32| Rect::new(x + dx, y + dy, w, h);
        ui.text("What shows here", Font::Title, at(10., 0., 220., 28.));
        ui.pill("Done", at(282., 1., 64., 26.), true, Act::Arrange);
        let (rows, chips, end) = self.picks();
        for (t, dy) in rows.into_iter().enumerate() {
            let (all, on) = (TABS[t].1.len(), self.count(t));
            let open = self.unfolded == Some(t);
            let b = at(0., dy, 352., PICK.1 - 3.);
            ui.row(b, if all > 1 { Act::Unfold(t) } else { Act::ShowAll(t) }, 0.05);
            let a = if on > 0 { 1. } else { 0.5 };
            ui.r.text(TABS[t].0, Font::Icon, Center, at(6., dy, 30., b.h), WHITE, ui.a * a);
            ui.r.text(TAB_NAMES[t], Font::Body, Left, at(42., dy, 80., b.h), WHITE, ui.a * a);
            if all > 1 {
                ui.r.text(&format!("{on} of {all}"), Font::Small, Right, at(170., dy, 84., b.h), WHITE, ui.a * 0.55);
                ui.r.text(if open { "\u{E70E}" } else { "\u{E70D}" }, Font::Icon, Center, at(262., dy, 24., b.h), WHITE, ui.a * 0.55);
            }
            ui.switch(at(304., dy + 5., 36., 20.), on > 0, Act::ShowAll(t));
        }
        for (p, c) in chips {
            ui.pill(p.name(), Rect { x: x + c.x, y: y + c.y, ..c }, self.shows(p), Act::Show(p));
        }
        ui.pill("Just the basics", at(4., end + 4., 112., 26.), false, Act::Basics);
        ui.pill("Everything", at(122., end + 4., 84., 26.), false, Act::Everything);
        ui.dim("Right-click the notch for all other settings", at(8., end + 36., 320., 18.));
    }

    fn typed(&self, ui: &Ui, f: Field, hint: &str, r: Rect) {
        let over = ui.hit(r, Act::Type(f));
        let on = self.field == Some(f);
        let h = ui.m.ease(name(("over", f)), over as u8 as f32, 0., 16.);
        let lit = ui.m.ease(name(("field", f)), on as u8 as f32, 0., 14.);
        ui.r.round(r, 9., WHITE, ui.a * (0.08 + 0.04 * h + 0.05 * lit));
        ui.r.outline(r, 9., ui.accent, ui.a * 0.8 * lit, 1.5);
        let inner = Rect::new(r.x + 10., r.y, r.w - 20., r.h);
        if on {
            // The end of a long line matters most.
            let mut s = self.input.with_caret();
            // Keys stay hidden, apart from the caret.
            if hidden(hint) {
                s = s.chars().map(|c| if c == '|' { c } else { '\u{2022}' }).collect();
            }
            let skip = s.chars().count().saturating_sub(46);
            ui.text(&s.chars().skip(skip).collect::<String>(), Font::Body, inner);
        } else {
            let kept = if let Field::Connect(i) = f { self.form.get(i).filter(|v| !v.is_empty()) } else { None };
            match kept {
                Some(v) if !hidden(hint) => ui.text(v, Font::Body, inner),
                Some(_) => ui.text("\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}\u{2022}", Font::Body, inner),
                None => ui.r.text(hint, Font::Body, Left, inner, WHITE, ui.a * 0.45),
            }
        }
    }

    /// A service's page: how to connect it, or what it answered.
    fn draw_service(&self, ui: &Ui, s: Service, x: f32, y: f32) {
        let at = |dx: f32, dy: f32, w: f32, h: f32| Rect::new(x + dx, y + dy, w, h);
        let calendar = s == Service::Calendar;
        if if calendar { self.asks_link() } else { !self.connected(s) } {
            ui.text(s.about(), Font::Small, at(16., 8., 322., 22.));
            let mut dy = 36.;
            for (i, hint) in s.fields().iter().enumerate() {
                self.typed(ui, Field::Connect(i), hint, at(12., dy, 328., 30.));
                dy += 36.;
            }
            ui.pill(if s.fields().is_empty() { "Turn on" } else { "Connect" }, at(12., dy, 92., 28.), true, Act::Connect(s));
            if let Some(h) = s.help() {
                ui.pill("Where do I find it?", at(112., dy, 136., 28.), false, Act::Visit(h));
            }
            return ui.dim(self.problem, at(16., dy + 30., 320., 18.));
        }
        if calendar && !self.saved(s) {
            ui.pill("Add a private link", at(12., self.page_height() - 44., 138., 26.), false, Act::Link);
        } else if self.leaving == Some(s) {
            ui.pill("Disconnect?", at(246., 10., 94., 24.), true, Act::Disconnect(s));
        } else {
            if let Some(url) = s.site() {
                ui.pill("Open", at(256., 10., 54., 24.), false, Act::Visit(url));
            }
            ui.icon("\u{E711}", at(316., 10., 24., 24.), Act::Disconnect(s));
        }
        let c = match self.answer(s) {
            None => return ui.dim("Checking\u{2026}", at(16., 12., 200., 24.)),
            Some(Err(e)) => {
                ui.text("Nothing to show", Font::Time, at(16., 10., 220., 24.));
                return ui.dim(e, at(16., 36., 322., 22.));
            }
            Some(Ok(c)) => c,
        };
        if s == Service::Rates {
            self.typed(ui, Field::Money, "100 USD to EUR", at(12., 10., 236., 30.));
            let text = if self.field == Some(Field::Money) { self.input.string() } else { String::new() };
            ui.text(&tools::exchange(&text, &c.rates).unwrap_or_default(), Font::Title, at(16., 44., 320., 28.));
            return ui.dim(&c.sub, at(16., 74., 320., 20.));
        }
        self.draw_badge(ui, s, at(14., 12., 36., 36.));
        ui.text(&count_up(&c.big, ui.grow), Font::Title, at(60., 9., 184., 24.));
        ui.dim(&c.sub, at(60., 32., 184., 18.));
        let mut dy = 60.;
        if !c.bars.is_empty() {
            self.draw_rings(ui, &c.bars, x + 58., y + dy + 40., 36.);
            for (i, (label, _, note)) in c.bars.iter().enumerate() {
                let dy = dy + 40. - 12. * c.bars.len() as f32 + 24. * i as f32;
                ui.r.round(at(114., dy + 8., 8., 8.), 4., shade(ui.accent, i), ui.a);
                ui.text(label, Font::Small, at(130., dy, 100., 24.));
                ui.r.text(note, Font::Small, Right, at(206., dy, 132., 24.), WHITE, ui.a * 0.6);
            }
            dy += 92.;
        }
        let n = tiles(c);
        for (i, (label, value)) in c.rows[..n].iter().enumerate() {
            let w = (328. - 6. * (n - 1) as f32) / n as f32;
            ui.tile(at(12. + i as f32 * (w + 6.), dy, w, 46.), value, label);
        }
        dy += if n > 0 { 54. } else { 0. };
        if !c.days.is_empty() {
            ui.chart(at(12., dy, 328., 64.), &c.days);
            ui.dim(&format!("The last {} days, today at the right", c.days.len()), at(14., dy + 66., 320., 18.));
            dy += 90.;
        }
        for (label, value) in c.rows.iter().take(MOST_ROWS).skip(n) {
            let w = if value.is_empty() { 320. } else { 196. };
            ui.r.text(label, Font::Small, Left, at(16., dy, w, 22.), WHITE, ui.a * 0.8);
            ui.r.text(value, Font::Small, Right, at(214., dy, 122., 22.), WHITE, ui.a);
            dy += 24.;
        }
    }

    fn draw_badge(&self, ui: &Ui, s: Service, r: Rect) {
        let (c, letter) = badge(s);
        ui.r.round(r, r.h * 0.28, c, ui.a);
        ui.r.text(letter, Font::Title, Center, r, WHITE, ui.a);
    }
    /// One ring inside the other, the fullest limit written in the middle.
    fn draw_rings(&self, ui: &Ui, bars: &[(String, f32, String)], x: f32, y: f32, radius: f32) {
        for (i, (_, part, _)) in bars.iter().take(2).enumerate() {
            ui.r.ring(x, y, radius - i as f32 * 9., 6., part * ui.grow, shade(ui.accent, i), ui.a);
        }
        let left = 1. - bars.iter().fold(0f32, |a, b| a.max(b.1)).min(1.);
        let n = 100. - (100. - left * 100.).round() * ui.grow;
        ui.r.text(&format!("{n:.0}"), Font::Title, Center, Rect::new(x - 20., y - 14., 40., 18.), WHITE, ui.a);
        ui.r.text("LEFT", Font::Tiny, Center, Rect::new(x - 20., y + 2., 40., 12.), WHITE, ui.a * 0.55);
    }

    fn draw_page(&self, ui: &Ui, x: f32, y: f32) {
        let (s, now, t) = (&self.store, now(), system::local());
        let at = |dx: f32, dy: f32, w: f32, h: f32| Rect::new(x + dx, y + dy, w, h);
        let full = at(0., 0., 352., self.page_height() - 8.);
        if self.page == Home && !self.shows(Home) {
            return;
        }
        if self.page != Home {
            ui.card(full);
        }
        match self.page {
            Home => self.draw_home(ui, x, y, &t),
            Timer => {
                let (left, part) = s.timer.map_or((0, 0.), |t| (t.left(now), t.left(now) as f32 / t.length as f32));
                ui.r.ring(x + 71., y + 71., 48., 7., part * ui.grow, ui.accent, ui.a);
                ui.r.text(&clock(left), Font::Title, Center, at(21., 56., 100., 30.), WHITE, ui.a);
                if let Some(t) = s.timer {
                    ui.dim(if t.running() { "Running" } else { "Paused" }, at(146., 26., 190., 20.));
                    ui.pill(if t.running() { "Pause" } else { "Resume" }, at(146., 56., 88., 30.), true, Act::TimerToggle);
                    ui.pill("Stop", at(242., 56., 80., 30.), false, Act::TimerStop);
                } else {
                    for (i, m) in [5, 10, 15, 25, 45, 60].into_iter().enumerate() {
                        let b = at(146. + (i % 3) as f32 * 64., 14. + (i / 3) as f32 * 34., 58., 28.);
                        ui.pill(&format!("{m} min"), b, false, Act::TimerStart(m * 60));
                    }
                    self.typed(ui, Field::Length, "Or type 1h 30m", at(146., 84., 186., 28.));
                    ui.dim(self.problem, at(146., 114., 190., 18.));
                }
            }
            Focus => {
                let f = &s.focus;
                let part = f.timer.map_or(1., |t| t.left(now) as f32 / t.length as f32);
                let left = f.timer.map_or(RHYTHMS[f.rhythm % 3].0 * 60, |t| t.left(now));
                ui.r.ring(x + 71., y + 71., 48., 7., part * ui.grow, ui.accent, ui.a);
                ui.r.text(&clock(left), Font::Title, Center, at(21., 56., 100., 30.), WHITE, ui.a);
                let state = match f.timer {
                    None => "Ready".into(),
                    Some(_) if f.resting => "Break".into(),
                    Some(_) => format!("Focus {} of 4", f.done % 4 + 1),
                };
                ui.text(&state, Font::Time, at(146., 14., 190., 22.));
                if let Some(t) = f.timer {
                    ui.pill(if t.running() { "Pause" } else { "Resume" }, at(146., 46., 88., 30.), true, Act::FocusToggle);
                    ui.pill("Stop", at(242., 46., 80., 30.), false, Act::FocusStop);
                } else {
                    ui.pill("Start", at(146., 46., 88., 30.), true, Act::FocusStart);
                }
                for (i, (work, rest)) in RHYTHMS.into_iter().enumerate() {
                    let b = at(146. + i as f32 * 64., 92., 58., 26.);
                    ui.pill(&format!("{work} / {rest}"), b, i == f.rhythm, Act::Rhythm(i));
                }
            }
            Stopwatch => {
                let w = &s.stopwatch;
                ui.text(&clock(w.elapsed(now)), Font::Big, at(20., 28., 170., 44.));
                ui.pill(if w.running() { "Pause" } else { "Start" }, at(178., 35., 76., 30.), true, Act::WatchToggle);
                ui.pill("Reset", at(262., 35., 70., 30.), false, Act::WatchReset);
            }
            Countdown => {
                for (i, c) in s.countdowns.iter().enumerate() {
                    let dy = 8. + i as f32 * 30.;
                    let left = c.day - today(&t);
                    let when = match left {
                        i64::MIN..0 => "Passed".into(),
                        0 => "Today".into(),
                        1 => "Tomorrow".into(),
                        n => format!("{n} days"),
                    };
                    ui.text(&c.name, Font::Body, at(14., dy, 200., 28.));
                    ui.r.text(&when, Font::Time, Right, at(210., dy, 98., 28.), WHITE, ui.a);
                    ui.icon("\u{E711}", at(316., dy + 2., 24., 24.), Act::CountdownDelete(i));
                }
                if s.countdowns.is_empty() {
                    ui.dim("Days until a trip, a birthday, a release\u{2026}", at(14., 12., 320., 24.));
                }
                self.typed(ui, Field::Countdown, "Name and date, like Trip 15/1", at(12., 130., 328., 30.));
                ui.dim(self.problem, at(14., 162., 320., 18.));
            }
            Breaks => {
                let left = (self.next_break - now).max(0);
                let state = match s.breaks {
                    0 => "Reminds you to look away and stretch".into(),
                    _ => format!("Next one in {}", clock(left)),
                };
                ui.text(&state, Font::Body, at(16., 14., 320., 24.));
                for (i, m) in [0, 20, 30, 45, 60].into_iter().enumerate() {
                    let label = if m == 0 { "Off".into() } else { format!("{m} min") };
                    ui.pill(&label, at(14. + i as f32 * 66., 54., 60., 28.), s.breaks == m, Act::Breaks(m));
                }
            }
            World => {
                for (i, name) in s.cities.iter().enumerate() {
                    let Some(c) = CITIES.iter().find(|c| c.0 == name) else { continue };
                    let dy = 6. + i as f32 * 26.;
                    ui.text(name, Font::Body, at(14., dy, 150., 24.));
                    if let Some(z) = system::time_in(c.1) {
                        let ahead = (today(&z) * 1440 + z.hour * 60 + z.minute) - (today(&t) * 1440 + t.hour * 60 + t.minute);
                        let gap = match ahead {
                            0 => "same time".into(),
                            m if m % 60 == 0 => format!("{:+}h", m / 60),
                            m => format!("{}{}h {}m", if m < 0 { '-' } else { '+' }, m.abs() / 60, m.abs() % 60),
                        };
                        ui.r.text(&gap, Font::Small, Right, at(160., dy, 80., 24.), WHITE, ui.a * 0.6);
                        ui.r.text(&system::time_of(&z), Font::Time, Right, at(244., dy, 94., 24.), WHITE, ui.a);
                    }
                }
                if s.cities.is_empty() {
                    ui.dim("Pick up to four cities", at(14., 10., 300., 24.));
                }
                for (i, c) in CITIES.iter().enumerate() {
                    let b = at(10. + (i % 4) as f32 * 84., 116. + (i / 4) as f32 * 32., 80., 26.);
                    ui.pill(c.0, b, s.cities.iter().any(|n| n == c.0), Act::City(i));
                }
            }
            Week => {
                self.draw_week(ui, x, y + 8., &t);
                let of = 365 + leap(t.year) as i64;
                let n = today(&t) - day_number(t.year, 1, 1) + 1;
                let line = format!("Week {}  \u{B7}  day {n} of {of}", iso_week(t.year, t.month, t.day));
                ui.dim(&line, at(16., 86., 320., 22.));
            }
            Progress => {
                let day = (t.hour * 60 + t.minute) as f32 / 1440.;
                let month = (t.day as f32 - 1. + day) / month_days(t.year, t.month) as f32;
                let year = ((today(&t) - day_number(t.year, 1, 1)) as f32 + day) / (365 + leap(t.year) as i64) as f32;
                for (i, (name, p)) in [("Day", day), ("Month", month), ("Year", year)].into_iter().enumerate() {
                    let dy = 10. + i as f32 * 30.;
                    ui.text(name, Font::Body, at(16., dy, 60., 26.));
                    ui.bar(at(78., dy + 10., 204., 6.), p);
                    ui.r.text(&format!("{}%", (p * 100.) as i32), Font::Time, Right, at(286., dy, 50., 26.), WHITE, ui.a);
                }
            }
            Todos => {
                for (i, d) in s.todos.iter().enumerate() {
                    let dy = 8. + i as f32 * 30.;
                    ui.icon(if d.done { "\u{E73D}" } else { "\u{E739}" }, at(8., dy + 1., 28., 28.), Act::Tick(i));
                    // Ticking something off draws the line through it.
                    let done = ui.m.ease(name(("done", &d.text)), d.done as u8 as f32, d.done as u8 as f32, 9.);
                    ui.r.text(&d.text, Font::Body, Left, at(42., dy, 264., 30.), WHITE, ui.a * (1. - 0.6 * done));
                    ui.r.round(at(42., dy + 15.5, ui.r.width(&d.text, Font::Body).min(264.) * done, 1.5), 0.7, WHITE, ui.a * 0.6);
                    ui.icon("\u{E711}", at(316., dy + 3., 24., 24.), Act::TodoDelete(i));
                }
                if s.todos.is_empty() {
                    ui.dim("Nothing to do", at(16., 12., 300., 24.));
                }
                self.typed(ui, Field::Todo, "Something to do, then Enter", at(12., 162., 328., 30.));
                ui.dim(self.problem, at(14., 193., 320., 18.));
            }
            Notes => {
                let on = self.field == Some(Field::Notes);
                let over = ui.hit(full, Act::Type(Field::Notes));
                let h = ui.m.ease(name("notes"), on as u8 as f32 + 0.5 * (over && !on) as u8 as f32, 0., 14.);
                ui.r.round(full, 16., WHITE, ui.a * 0.06 * h);
                let text = if on { self.input.with_caret() } else { s.notes.clone() };
                let area = at(14., 10., 324., full.h - 20.);
                if text.is_empty() {
                    ui.dim("Click to write something down", at(14., 10., 320., 24.));
                } else {
                    // While typing, keep the end in view.
                    ui.r.paragraph(&text, area, WHITE, ui.a, on);
                }
            }
            Online(service) => self.draw_service(ui, service, x, y),
            Snip => {
                ui.text("Pick an area of the screen", Font::Body, at(16., 12., 320., 24.));
                ui.pill("Take a screenshot", at(14., 48., 134., 30.), true, Act::Snip);
                ui.dim("It goes to the clipboard", at(160., 53., 180., 20.));
            }
            Colours => {
                ui.pill("Pick a colour", at(14., 14., 110., 30.), true, Act::PickColour);
                let hint = if self.problem.is_empty() { "Click anywhere to copy its code" } else { self.problem };
                ui.dim(hint, at(136., 19., 204., 20.));
                for (i, c) in s.colours.iter().enumerate() {
                    let v = u32::from_str_radix(c.trim_start_matches('#'), 16).unwrap_or(0);
                    let rgb = [v >> 16 & 255, v >> 8 & 255, v & 255].map(|v| v as f32 / 255.);
                    let b = at(14. + i as f32 * 55., 56., 49., 48.);
                    ui.press(b, Act::CopyColour(i));
                    ui.r.round(Rect { h: 26., ..b }, 8., rgb, ui.a);
                    ui.r.unsquish();
                    ui.r.text(c.trim_start_matches('#'), Font::Tiny, Center, at(b.x - x, 84., 49., 18.), WHITE, ui.a * 0.8);
                }
            }
            Copies if !s.copies => {
                ui.text("Keep a list of what you copy", Font::Body, at(16., 12., 320., 24.));
                ui.dim("It stays on this PC. Quitting empties it, except what you keep.", at(16., 36., 324., 18.));
                ui.dim("What password managers mark as private is left out.", at(16., 54., 324., 18.));
                ui.pill("Turn on", at(14., 82., 90., 28.), true, Act::Copies(true));
            }
            Shelf => self.draw_shelf(ui, x, y),
            Agents => self.draw_agents(ui, x, y),
            Words => self.draw_words(ui, x, y),
            Wardrobe => self.draw_wardrobe(ui, x, y),
            Copies => self.draw_copies(ui, x, y),
            Units => {
                self.typed(ui, Field::Units, "10 km to miles", at(12., 12., 328., 30.));
                let text = if self.field == Some(Field::Units) { self.input.string() } else { String::new() };
                match tools::convert(&text) {
                    Some(a) => ui.text(&a, Font::Title, at(16., 56., 320., 30.)),
                    None => ui.dim("Length, weight, volume, temperature, speed, time, data", at(16., 58., 324., 24.)),
                }
            }
            Search => {
                self.typed(ui, Field::Search, "An app or a setting, then Enter", at(12., 12., 328., 30.));
                for (i, f) in self.found.iter().enumerate() {
                    let b = at(12., 50. + i as f32 * 33., 328., 30.);
                    ui.row(b, Act::OpenApp(i), if i == 0 { 0.09 } else { 0. });
                    ui.text(&f.name, Font::Body, Rect { x: b.x + 10., w: b.w - 20., ..b });
                }
                if self.found.is_empty() {
                    let line = if self.apps.is_empty() { "Getting your apps\u{2026}" } else if self.typing() { "" } else { "Click above and start typing" };
                    ui.dim(line, at(16., 52., 320., 24.));
                }
            }
            Recent => {
                for (i, f) in self.recent.iter().enumerate() {
                    let b = at(8., 6. + i as f32 * 31., 336., 29.);
                    ui.row(b, Act::OpenRecent(i), 0.);
                    ui.text(&f.name, Font::Body, Rect { x: b.x + 8., w: b.w - 16., ..b });
                }
                if self.recent.is_empty() {
                    ui.dim("Windows isn't keeping a list of recent files", at(16., 12., 320., 24.));
                }
            }
            Storage => {
                for (i, (c, free, size)) in self.drives.iter().take(3).enumerate() {
                    let dy = 8. + i as f32 * 43.;
                    ui.text(&format!("{c}:"), Font::Time, at(16., dy, 60., 22.));
                    let line = format!("{} free of {}", tools::bytes(*free), tools::bytes(*size));
                    ui.r.text(&line, Font::Small, Right, at(116., dy, 220., 22.), WHITE, ui.a * 0.8);
                    ui.bar(at(16., dy + 25., 320., 7.), 1. - *free as f32 / *size as f32);
                }
            }
            Bin => {
                let (n, size) = self.bin;
                let line = match n {
                    0 => "Empty".into(),
                    1 => format!("1 item  \u{B7}  {}", tools::bytes(size as u64)),
                    n => format!("{n} items  \u{B7}  {}", tools::bytes(size as u64)),
                };
                ui.text(&line, Font::Title, at(16., 12., 320., 26.));
                ui.pill("Open", at(14., 50., 70., 28.), false, Act::OpenBin);
                if n > 0 {
                    ui.pill("Empty\u{2026}", at(92., 50., 78., 28.), false, Act::EmptyBin);
                }
            }
            Wallpaper => {
                let now = tools::wallpaper().and_then(|p| Some(p.file_stem()?.to_string_lossy().to_string()));
                ui.text(&now.unwrap_or("No picture".into()), Font::Title, at(16., 10., 320., 26.));
                ui.dim(&format!("{} pictures. Add yours to Pictures\\Wallpapers", self.papers.len()), at(16., 36., 320., 20.));
                ui.pill("Previous", at(14., 70., 84., 28.), false, Act::Paper(-1));
                ui.pill("Next", at(106., 70., 84., 28.), true, Act::Paper(1));
                if self.first_paper.is_some() {
                    ui.pill("Put mine back", at(230., 70., 108., 28.), false, Act::Paper(0));
                }
            }
            AllLimits => {
                let foot = self.page_height() - 42.;
                let lay = |b: &Rect| at(b.x, b.y, b.w, b.h);
                if self.choosing {
                    ui.dim("Click what you want to see here", at(16., 10., 322., 22.));
                    for (name, b) in limit_names().zip(wrap(limit_names(), 40.).0) {
                        ui.pill(name, lay(&b), self.limit_shown(name), Act::Limit(name));
                    }
                    return ui.pill("Done", at(12., foot, 64., 26.), true, Act::EditLimits);
                }
                let (own, sites) = self.limits();
                for (i, service) in own.iter().copied().enumerate() {
                    let dy = 10. + i as f32 * LIMIT;
                    self.draw_badge(ui, service, at(14., dy + 3., 28., 28.));
                    let card = self.answer(service).and_then(|c| c.as_ref().ok());
                    let bar = card.filter(|c| !c.bars.is_empty());
                    let ty = if bar.is_some() { dy } else { dy + 6. };
                    ui.text(service.name(), Font::Time, at(52., ty, 110., 22.));
                    let on = self.connected(service);
                    let state = match card {
                        _ if !on => "Not connected",
                        Some(c) => &c.big,
                        None if self.busy.contains(&service) => "Checking\u{2026}",
                        None => "Nothing yet",
                    };
                    ui.r.text(state, Font::Small, Right, at(150., ty, 122., 22.), WHITE, ui.a * 0.8);
                    ui.pill(if on { "More" } else { "Set up" }, at(282., dy + 4., 58., 24.), !on, Act::Go(Online(service)));
                    if let Some(c) = bar {
                        ui.bar(at(52., dy + 26., 220., 6.), c.bars.iter().fold(0f32, |a, b| a.max(b.1)));
                    }
                }
                let (places, _) = wrap(sites.iter().map(|s| s.0), 10. + own.len() as f32 * LIMIT);
                for ((name, url), b) in sites.iter().zip(places) {
                    ui.pill(name, lay(&b), false, Act::Visit(url));
                }
                if own.is_empty() && sites.is_empty() {
                    ui.dim("Nothing here yet", at(16., 10., 322., 22.));
                }
                ui.pill("Add or remove", at(12., foot, 112., 26.), false, Act::EditLimits);
            }
            MoreAi | Social => {
                let list: &[(&str, &'static str)] = if self.page == Social { &SOCIAL } else { &MORE_AI };
                ui.dim("These keep their figures on their own page. Open:", at(16., 10., 322., 22.));
                // Longer names get more of the width.
                let all: usize = list.iter().map(|l| l.0.len() + 4).sum();
                let mut dx = 13.;
                for (name, url) in list {
                    let w = 332. * (name.len() + 4) as f32 / all as f32;
                    ui.pill(name, at(dx, 46., w - 6., 28.), false, Act::Visit(url));
                    dx += w;
                }
            }
            ScreenTime | Timeline if !s.track_use => {
                ui.text("See how long you use each app", Font::Body, at(16., 14., 320., 24.));
                ui.dim("App names and times only, kept on this PC for a week", at(16., 36., 320., 20.));
                ui.pill("Turn on", at(14., 64., 90., 28.), true, Act::TrackUse(true));
            }
            ScreenTime => {
                let day = s.usage.get(&today(&t)).cloned().unwrap_or_default();
                let mut apps: Vec<_> = day.apps.into_iter().collect();
                apps.sort_by_key(|a| std::cmp::Reverse(a.1));
                let total: u32 = apps.iter().map(|a| a.1).sum();
                ui.text(&format!("{} today", hours(total)), Font::Title, at(16., 10., 200., 26.));
                // The week, day by day.
                let n = today(&t);
                let week: Vec<f32> = (n - 6..=n).map(|d| s.usage.get(&d).map_or(0., |u| u.apps.values().sum::<u32>() as f32)).collect();
                let area = at(12., 192., 328., 74.);
                ui.chart(Rect { h: 58., ..area }, &week);
                for i in 0..7 {
                    ui.r.text(DAYS[weekday(n - 6 + i) as usize], Font::Tiny, Center, at(12. + i as f32 * 44.6, 251., 40., 16.), WHITE, ui.a * if i == 6 { 1. } else { 0.55 });
                }
                ui.pill("Turn off", at(266., 10., 74., 24.), false, Act::TrackUse(false));
                for (i, (name, secs)) in apps.iter().take(5).enumerate() {
                    let dy = 44. + i as f32 * 29.;
                    ui.text(name, Font::Body, at(16., dy, 124., 26.));
                    ui.bar(at(146., dy + 10., 124., 6.), *secs as f32 / apps[0].1.max(1) as f32);
                    ui.r.text(&hours(*secs), Font::Small, Right, at(274., dy, 64., 26.), WHITE, ui.a * 0.8);
                }
            }
            Timeline => {
                let day = s.usage.get(&today(&t)).cloned().unwrap_or_default();
                ui.r.round(at(16., 18., 320., 30.), 7., WHITE, ui.a * 0.1);
                for m in &day.minutes {
                    ui.r.round(at(16. + *m as f32 * 320. / 1440., 18., 1., 30.), 0., ui.accent, ui.a);
                }
                for (i, h) in [0, 6, 12, 18].into_iter().enumerate() {
                    ui.dim(&format!("{h}:00"), at(16. + i as f32 * 80., 50., 60., 18.));
                }
                let (first, last) = (day.minutes.first(), day.minutes.last());
                if let (Some(f), Some(l)) = (first, last) {
                    let hm = |m: &u16| system::time_of(&Local { hour: (*m / 60) as i64, minute: (*m % 60) as i64, ..t });
                    let line = format!("{} to {}  \u{B7}  {} at the PC", hm(f), hm(l), hours(day.minutes.len() as u32 * 60));
                    ui.text(&line, Font::Small, at(16., 74., 320., 20.));
                }
            }
        }
    }

    /// One copied thing: what it is, how old, and what can be done with it.
    fn draw_copy(&self, ui: &Ui, i: &copies::Item, b: Rect, chosen: bool) {
        let over = ui.hover.is_some_and(|p| b.contains(p));
        ui.row(b, Act::Paste(i.id), if chosen { 0.1 } else { 0. });
        let pic = Rect::new(b.x + 6., b.y + 4., 28., 28.);
        match (&i.what, i.colour()) {
            (_, Some(c)) => ui.r.round(Rect::new(pic.x + 3., pic.y + 3., 22., 22.), 7., c, ui.a),
            (What::Picture { .. }, _) if ui.r.image(&i.picture(), pic, ui.a) => {}
            _ => {
                ui.r.round(pic, 8., WHITE, ui.a * 0.08);
                ui.r.text(i.icon(), Font::Icon, Center, pic, WHITE, ui.a * 0.8);
            }
        }
        let text = matches!(i.what, What::Text(_));
        let right = b.x + b.w;
        // Under the pointer, what can be done takes the place of the time.
        let room = if over { if text { 82. } else { 56. } } else if i.kept { 74. } else { 52. };
        ui.text(&i.label(), Font::Body, Rect::new(b.x + 42., b.y, b.w - 46. - room, b.h));
        let mut dx = right - 28.;
        if over {
            ui.icon("\u{E711}", Rect::new(dx, b.y + 6., 24., 24.), Act::Forget(i.id));
            dx -= 26.;
            ui.icon("\u{E8C8}", Rect::new(dx, b.y + 6., 24., 24.), Act::CopyAgain(i.id));
            dx -= 26.;
            if text {
                ui.icon(if i.kept { "\u{E77A}" } else { "\u{E718}" }, Rect::new(dx, b.y + 6., 24., 24.), Act::Keep(i.id));
            }
        } else {
            let when = if i.at == 0 { String::new() } else { copies::age(now() - i.at) };
            ui.r.text(&when, Font::Small, Right, Rect::new(right - 60., b.y, 52., b.h), WHITE, ui.a * 0.5);
            if i.kept {
                let w = if when.is_empty() { 0. } else { ui.r.width(&when, Font::Small) + 4. };
                ui.r.text("\u{E718}", Font::Icon, Center, Rect::new(right - 30. - w, b.y, 24., b.h), ui.accent, ui.a);
            }
        }
    }
    fn draw_wardrobe(&self, ui: &Ui, x: f32, y: f32) {
        let t = &self.store.together;
        for (i, h) in hats::ALL.into_iter().enumerate() {
            let b = Rect::new(x + 10. + (i % 4) as f32 * 84., y + 10. + (i / 4) as f32 * 103., 80., 99.);
            let (earned, on) = (h.earned(t), h == t.wears);
            let over = if earned { ui.press(b, Act::Wear(h)) } else { 0. };
            ui.r.round(b, 12., WHITE, ui.a * (0.05 + 0.06 * over));
            if on {
                ui.r.outline(Rect::new(b.x + 1., b.y + 1., b.w - 2., b.h - 2.), 11., ui.accent, ui.a, 2.);
            }
            ui.r.unsquish();
            ui.r.whole(b.y + 41., |y, k| {
                let mut him = kuppo::Kuppo::new();
                (him.wears, him.loose) = (h, true);
                him.draw(ui.r, (b.x + b.w / 2., y), 1.75 + 0.12 * over, ui.accent, ui.a * k);
            });
            // Drawn whole and then dimmed: see-through, all his tufts would show.
            if !earned {
                ui.r.round(Rect::new(b.x, b.y, b.w, 64.), 12., [0.11, 0.11, 0.14], ui.a * 0.68);
            }
            let (have, need, of) = h.task(t);
            ui.r.text(h.name(), Font::Small, Center, Rect::new(b.x, b.y + 64., b.w, 16.), WHITE, ui.a * if earned { 1. } else { 0.7 });
            let line = match () {
                _ if on => "Wearing it".into(),
                _ if earned => String::new(),
                _ if need == 1 => of.to_string(),
                _ => format!("{have}/{need} {of}"),
            };
            ui.r.text(&line, Font::Tiny, Center, Rect::new(b.x, b.y + 80., b.w, 13.), WHITE, ui.a * 0.6);
        }
    }

    fn draw_words(&self, ui: &Ui, x: f32, y: f32) {
        let at = |dx: f32, dy: f32, w: f32, h: f32| Rect::new(x + dx, y + dy, w, h);
        let say = |head: &str, on: bool| {
            ui.text(head, Font::Body, at(16., 12., 240., 24.));
            ui.pill(if on { "Turn off" } else { "Turn on" }, at(262., 11., 78., 26.), !on, Act::Lyrics(!on));
            ui.dim("Kuppo looks each song up at lrclib.net by its title, artist", at(16., 44., 326., 18.));
            ui.dim("and length. Nothing else is sent.", at(16., 62., 326., 18.));
        };
        let lines = match &self.lyrics.found {
            Song::Words(lines) => lines,
            Song::Off if !lyrics::wanted() => return say("Words that move with the song", false),
            Song::Off => return say("Play a song to see its words", true),
            Song::Looking => return say("Looking for the words\u{2026}", true),
            Song::Nothing => return say("No words for this song", true),
        };
        let now = self.song_at.and_then(|p| self.lyrics.now(p)).map(|n| n.0);
        let place = now.map_or(0., |n| n as f32);
        let place = ui.m.ease(name("words"), place, place, 9.);
        let (middle, step) = (y + 107., 30.);
        ui.r.clip(at(0., 8., 352., 198.));
        for (i, l) in lines.iter().enumerate() {
            let far = i as f32 - place;
            if far.abs() < 4.2 {
                // The line being sung is the brightest; the others fade towards the edges.
                let near = (1. - far.abs()).clamp(0., 1.);
                let a = ui.a * (0.5 - 0.1 * far.abs()).max(0.) + ui.a * 0.5 * near * now.is_some() as u8 as f32;
                let text = if l.text.is_empty() { "\u{266A}" } else { &l.text };
                ui.r.text(text, if now == Some(i) { Font::Title } else { Font::Body }, Center, Rect::new(x + 14., middle + far * step - 15., 324., 30.), WHITE, a);
            }
        }
        ui.r.unclip();
        ui.icon("\u{E7E8}", at(318., 8., 26., 26.), Act::Lyrics(false));
    }

    fn draw_agents(&self, ui: &Ui, x: f32, y: f32) {
        let at = |dx: f32, dy: f32, w: f32, h: f32| Rect::new(x + dx, y + dy, w, h);
        if self.agents.is_empty() {
            ui.text("No agent has worked today", Font::Body, at(16., 12., 320., 24.));
            return ui.dim("Claude Code, Codex and Cursor show up here by themselves.", at(16., 38., 324., 18.));
        }
        for (i, a) in self.agents.iter().take(AGENTS_SHOWN).enumerate() {
            let b = at(8., 8. + i as f32 * AGENT, 336., AGENT - 2.);
            if a.open.is_some() {
                ui.row(b, Act::OpenAgent(i), 0.);
            }
            let (ink, letter) = match a.app {
                "Codex" => badge(Service::Codex),
                "Cursor" => ([0.24, 0.24, 0.28], "Cu"),
                _ => badge(Service::ClaudeCode),
            };
            let pic = Rect::new(b.x + 8., b.y + 7., 30., 30.);
            let a_ = ui.a * if a.state == State::Quiet { 0.5 } else { 1. };
            ui.r.round(pic, 9., ink, a_);
            ui.r.text(letter, Font::Time, Center, pic, WHITE, a_);
            let ago = match (now() - a.at).max(0) / 60 {
                0 => "just now".into(),
                m if m < 60 => format!("{m}m ago"),
                m => format!("{}h ago", m / 60),
            };
            let (colour, state) = match a.state {
                State::Waiting => ([1., 0.72, 0.28], "Needs you".into()),
                State::Working => (ui.accent.map(|v| 0.35 + 0.65 * v), "Working".into()),
                State::Done => ([0.36, 0.86, 0.5], format!("Done {ago}")),
                State::Quiet => (WHITE, format!("Quiet, {ago}")),
            };
            let wide = ui.r.width(&state, Font::Small);
            let right = b.x + b.w - 10.;
            ui.r.round(Rect::new(right - wide - 12., b.y + 19., 6., 6.), 3., colour, a_);
            ui.r.text(&state, Font::Small, Right, Rect::new(right - 130., b.y, 130., b.h), colour, a_);
            let room = right - wide - 22. - (b.x + 48.);
            ui.r.text(&a.title, Font::Time, Left, Rect::new(b.x + 48., b.y + 4., room, 20.), WHITE, a_);
            let of = if a.folder.is_empty() || a.folder == a.title { a.app.into() } else { format!("{}  \u{B7}  {}", a.app, a.folder) };
            ui.dim(&of, Rect::new(b.x + 48., b.y + 23., room, 16.));
        }
        if self.agents.len() > AGENTS_SHOWN {
            ui.dim(&format!("and {} more today", self.agents.len() - AGENTS_SHOWN), at(16., 10. + AGENT * AGENTS_SHOWN as f32, 300., 16.));
        }
    }

    fn draw_shelf(&self, ui: &Ui, x: f32, y: f32) {
        let at = |dx: f32, dy: f32, w: f32, h: f32| Rect::new(x + dx, y + dy, w, h);
        let all = &self.store.shelf;
        if all.is_empty() {
            ui.text("Drag files, links or text onto the notch", Font::Body, at(16., 12., 320., 24.));
            ui.dim("Kuppo holds them until you drag them out again.", at(16., 36., 324., 18.));
            return ui.dim("Files stay where they are, and leave as copies.", at(16., 54., 324., 18.));
        }
        ui.text(&if all.len() == 1 { "1 thing".into() } else { format!("{} things", all.len()) }, Font::Time, at(16., 11., 94., 30.));
        ui.dim(self.problem, at(110., 11., 70., 30.));
        ui.pill("Drag all", at(192., 13., 78., 26.), false, Act::HoldAll);
        ui.pill("Clear", at(276., 13., 62., 26.), false, Act::ClearShelf);
        let more = all.len() > COPIES_SHOWN;
        let first = self.shelf_first.min(all.len().saturating_sub(COPIES_SHOWN));
        for (i, t) in all.iter().enumerate().skip(first).take(COPIES_SHOWN) {
            let b = at(8., COPIES_TOP + (i - first) as f32 * COPY, if more { 332. } else { 336. }, COPY - 2.);
            ui.row(b, Act::Hold(i), if self.grab == Some(Act::Hold(i)) { 0.12 } else { 0. });
            let about = self.about.get(i).cloned().flatten();
            let a = ui.a * if about.is_some() { 1. } else { 0.45 };
            let pic = Rect::new(b.x + 8., b.y + 5., 26., 26.);
            if !matches!(t, Thing::File(p) if ui.r.image(&picture(p), pic, a)) {
                ui.r.text(t.glyph(), Font::Icon, Center, pic, ui.accent, a);
            }
            ui.r.text(&t.name(), Font::Body, Left, Rect::new(b.x + 44., b.y, b.w - 160., b.h), WHITE, a);
            ui.r.text(about.as_deref().unwrap_or("Moved or deleted"), Font::Small, Right, Rect::new(b.x + b.w - 142., b.y, 104., b.h), WHITE, ui.a * 0.55);
            ui.icon("\u{E711}", Rect::new(b.x + b.w - 32., b.y + 6., 24., 24.), Act::LetGo(i));
        }
        if more {
            let tall = COPIES_SHOWN as f32 * COPY - 4.;
            let long = (tall * COPIES_SHOWN as f32 / all.len() as f32).max(24.);
            let part = first as f32 / (all.len() - COPIES_SHOWN) as f32;
            ui.r.round(at(344., COPIES_TOP + (tall - long) * part, 3., long), 1.5, WHITE, ui.a * 0.25);
        }
    }

    fn draw_copies(&self, ui: &Ui, x: f32, y: f32) {
        let at = |dx: f32, dy: f32, w: f32, h: f32| Rect::new(x + dx, y + dy, w, h);
        let found = self.found_copies();
        self.typed(ui, Field::Copies, "Search what you copied", at(12., 11., 178., 30.));
        ui.pill("Kept", at(197., 13., 50., 26.), self.only_kept, Act::OnlyKept);
        ui.pill("Clear", at(253., 13., 52., 26.), false, Act::ClearCopies);
        ui.icon("\u{E7E8}", at(312., 13., 26., 26.), Act::Copies(false));
        if found.is_empty() {
            let line = if self.copies.all.is_empty() { "Copy something and it appears here" } else if self.only_kept { "Nothing kept yet. The pin keeps a text." } else { "Nothing like that" };
            return ui.dim(line, at(16., COPIES_TOP + 4., 320., 24.));
        }
        let more = found.len() > COPIES_SHOWN;
        let wide = if more { 332. } else { 336. };
        for (n, i) in found.iter().enumerate().skip(self.first).take(COPIES_SHOWN) {
            let b = at(8., COPIES_TOP + (n - self.first) as f32 * COPY, wide, COPY - 2.);
            self.draw_copy(ui, i, b, n == self.chosen && self.typing());
        }
        if more {
            let all = COPIES_SHOWN as f32 * COPY - 4.;
            let long = (all * COPIES_SHOWN as f32 / found.len() as f32).max(24.);
            let part = self.first as f32 / (found.len() - COPIES_SHOWN) as f32;
            let part = ui.m.ease(name("copies"), part, part, 18.);
            ui.r.round(at(344., COPIES_TOP + (all - long) * part, 3., long), 1.5, WHITE, ui.a * 0.25);
        }
    }

    fn draw_week(&self, ui: &Ui, x: f32, y: f32, t: &Local) {
        let day = today(t);
        let start = day - weekday(day);
        for i in 0..7 {
            let cell = Rect::new(x + 8. + i as f32 * 48., y, 48., 22.);
            ui.r.text(DAYS[i as usize], Font::Small, Center, cell, WHITE, ui.a * 0.6);
            let n = t.day + start + i - day;
            let before = if t.month == 1 { 31 } else { month_days(t.year, t.month - 1) };
            let n = if n < 1 { n + before } else if n > month_days(t.year, t.month) { n - month_days(t.year, t.month) } else { n };
            let now = start + i == day;
            if now {
                ui.r.round(Rect::new(cell.x + 10., y + 25., 28., 28.), 14., ui.accent, ui.a);
            }
            let ink = if now && luminance(ui.accent) > 0.45 { [0.05; 3] } else { WHITE };
            ui.r.text(&n.to_string(), Font::Time, Center, Rect::new(cell.x, y + 25., 48., 28.), ink, ui.a);
        }
    }

    fn draw_home(&self, ui: &Ui, x: f32, y: f32, t: &Local) {
        let (s, now) = (&self.store, now());
        let at = |dx: f32, dy: f32, w: f32, h: f32| Rect::new(x + dx, y + dy, w, h);

        let (timer, lists, week, next, _) = self.home_parts();

        // A timer and a focus round, one click away.
        if timer.is_some() {
            ui.card(at(0., 0., 352., 46.));
        }
        if !self.shows(Timer) {
        } else if let Some(t) = s.timer {
            ui.r.ring(x + 24., y + 23., 10., 3.5, t.left(now) as f32 / t.length.max(1) as f32 * ui.grow, ui.accent, ui.a);
            ui.text(&clock(t.left(now)), Font::Title, at(44., 0., 74., 46.));
            ui.pill(if t.running() { "Pause" } else { "Resume" }, at(122., 9., 66., 28.), false, Act::TimerToggle);
            ui.pill("Stop", at(194., 9., 50., 28.), false, Act::TimerStop);
        } else {
            self.typed(ui, Field::Length, "Timer: 1h 30m", at(8., 9., 112., 28.));
            if self.problem.is_empty() || self.field != Some(Field::Length) {
                ui.pill("5 min", at(127., 9., 55., 28.), false, Act::TimerStart(300));
                ui.pill("15 min", at(188., 9., 58., 28.), false, Act::TimerStart(900));
            } else {
                ui.dim(self.problem, at(128., 9., 122., 28.));
            }
        }
        let focus = match s.focus.timer {
            None => format!("Focus {}", RHYTHMS[s.focus.rhythm % 3].0),
            Some(t) => format!("{}  {}", if s.focus.resting { "Break" } else { "Focus" }, clock(t.left(now))),
        };
        if self.shows(Focus) {
            ui.pill(&focus, at(252., 9., 92., 28.), true, if s.focus.timer.is_none() { Act::FocusStart } else { Act::Go(Focus) });
        }

        // Up to three lists share the place below.
        let y = y + lists - 54.;
        let at = |dx: f32, dy: f32, w: f32, h: f32| Rect::new(x + dx, y + dy, w, h);
        let (all, list) = self.lists();
        let each = 348. / all.len() as f32;
        let line = at(0., 54., 352., 32.);
        ui.r.round(line, 12., WHITE, ui.a * 0.06);
        let to = 2. + each * all.iter().position(|l| *l == list).unwrap_or(0) as f32;
        let slide = ui.m.spring(name("list"), to, to);
        ui.r.round(Rect::new(x + slide, line.y + 2., each, 28.), 10., WHITE, ui.a * 0.17);
        let open: Vec<_> = s.todos.iter().enumerate().filter(|t| !t.1.done).collect();
        let todo = if open.is_empty() { "To do".into() } else { format!("To do  {}", open.len()) };
        for (place, i) in all.into_iter().enumerate() {
            let label = ["Copied", &todo[..], "Clips"][i];
            let b = at(2. + each * place as f32, 56., each, 28.);
            let h = ui.press(b, Act::List(i));
            let on = ui.m.ease(name(("list", i)), (i == list) as u8 as f32, 0., 14.);
            ui.r.text(label, Font::Time, Center, b, WHITE, ui.a * (0.6 + 0.4 * on.max(h)));
            ui.r.unsquish();
        }
        let row = |i: usize| at(0., 92. + 37. * i as f32, 352., 35.);
        match list {
            0 if !s.copies => {
                ui.text("Keep a list of what you copy", Font::Body, at(12., 100., 330., 22.));
                ui.dim("It stays on this PC. Quitting empties it, except what you keep.", at(12., 122., 336., 18.));
                ui.pill("Turn on", at(10., 150., 90., 28.), true, Act::Copies(true));
            }
            0 => {
                for (i, item) in self.copies.all.iter().take(3).enumerate() {
                    self.draw_copy(ui, item, row(i), false);
                }
                if self.copies.all.is_empty() {
                    ui.dim("Copy something and it appears here", at(12., 100., 330., 22.));
                }
            }
            1 => {
                for (i, (n, d)) in open.iter().take(2).enumerate() {
                    let b = row(i);
                    ui.icon("\u{E739}", Rect::new(b.x + 6., b.y + 4., 28., 28.), Act::Tick(*n));
                    ui.text(&d.text, Font::Body, Rect::new(b.x + 42., b.y, 300., b.h));
                }
                let b = row(open.len().min(2));
                self.typed(ui, Field::Todo, "Something to do, then Enter", Rect::new(b.x + 4., b.y + 2., 344., 31.));
            }
            _ => {
                for (i, (_, when)) in self.clips.iter().enumerate() {
                    let b = row(i);
                    ui.row(b, Act::Clip(i), 0.);
                    let pic = Rect::new(b.x + 6., b.y + 4., 28., 28.);
                    ui.r.round(pic, 8., WHITE, ui.a * 0.08);
                    ui.r.text("\u{E714}", Font::Icon, Center, pic, WHITE, ui.a * 0.85);
                    ui.text(if i == 0 { "Last clip" } else { "Clip" }, Font::Body, Rect::new(b.x + 42., b.y, 120., b.h));
                    ui.r.text(when, Font::Small, Right, Rect::new(b.x + 150., b.y, 156., b.h), WHITE, ui.a * 0.6);
                    ui.icon("\u{E8C6}", Rect::new(b.x + 316., b.y + 3., 30., 29.), Act::Cut(i));
                }
                if self.clips.is_empty() {
                    let how = if self.clip_keys.is_empty() { "No clips yet. Right-click the notch to save one.".into() } else { format!("No clips yet. Press {} to save one.", self.clip_keys) };
                    ui.dim(&how, at(12., 100., 330., 22.));
                }
            }
        }

        // Back to where Home starts.
        let y = y - lists + 54.;
        if let Some(w) = week {
            ui.card(Rect::new(x, y + w, 352., 62.));
            self.draw_week(ui, x, y + w + 3., t);
        }

        // What is next in the calendar.
        if let (Some(n), Some(c)) = (next, self.next_event()) {
            let b = Rect::new(x, y + n, 352., 36.);
            ui.row(b, Act::Go(Online(Service::Calendar)), 0.07);
            ui.r.round(Rect::new(b.x + 4., b.y + 7., 3., 22.), 1.5, ui.accent, ui.a);
            ui.text(&c.big, Font::Time, Rect::new(b.x + 16., b.y, 214., b.h));
            ui.r.text(&c.sub, Font::Small, Right, Rect::new(b.x + 232., b.y, 108., b.h), WHITE, ui.a * 0.65);
        }
    }
    fn next_event(&self) -> Option<&Card> {
        let c = self.answer(Service::Calendar).and_then(|c| c.as_ref().ok())?;
        (self.shows(Online(Service::Calendar)) && self.connected(Service::Calendar) && !c.rows.is_empty()).then_some(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn panel(name: &str) -> Panel {
        Panel::new(std::env::temp_dir().join(format!("notch-panel-{name}-{}", std::process::id())).join("w.json"), None)
    }
    fn type_in(p: &mut Panel, f: Field, s: &str) {
        p.act(Act::Type(f));
        s.chars().for_each(|c| _ = p.key(Key::Char(c)));
        p.key(Key::Enter);
    }

    #[test]
    fn todos_by_keyboard() {
        let mut p = panel("todo");
        for i in 0..5 {
            type_in(&mut p, Field::Todo, &format!("thing {i}"));
        }
        type_in(&mut p, Field::Todo, "one too many");
        assert!(p.store.todos.len() == 5 && !p.problem.is_empty());
        p.act(Act::Tick(1));
        p.key(Key::Enter); // still typed, and there is room now
        assert_eq!(p.store.todos.last().unwrap().text, "one too many");
        assert_eq!(Store::load(&p.path), p.store);
        p.act(Act::TodoDelete(99)); // a stale click does nothing
        std::fs::remove_dir_all(p.path.parent().unwrap()).unwrap();
    }

    #[test]
    fn clipboard_list() {
        let mut p = panel("copies");
        p.copied(What::Text("before it was on".into()));
        assert!(p.copies.all.is_empty());
        // Without the list there is nothing to type into.
        assert!(p.go_to_copies(false) && !p.typing());
        p.act(Act::Copies(true));
        for t in ["one", "two", "three", "four", "five", "six", "seven"] {
            p.copied(What::Text(t.into()));
        }
        // Nothing reaches the disk unless it is kept.
        p.save();
        assert!(!std::fs::read_to_string(&p.path).unwrap().contains("seven"));
        assert!(p.go_to_copies(false) && p.typing());
        // Down past the edge moves the list along, and the wheel brings it back.
        (0..6).for_each(|_| _ = p.key(Key::Down));
        assert_eq!((p.chosen, p.first), (6, 2));
        p.wheel(9.);
        assert_eq!((p.chosen, p.first), (4, 0));
        "TH".chars().for_each(|c| _ = p.key(Key::Char(c)));
        assert_eq!((p.chosen, p.first), (0, 0));
        let id = p.found_copies()[0].id;
        p.act(Act::Keep(id));
        assert_eq!(Store::load(&p.path).kept, ["three"]);
        p.key(Key::Enter);
        assert!(p.close && p.paste.take() == Some(What::Text("three".into())));
        p.close = false;
        assert!(p.key(Key::Escape) && p.close && !p.typing());
        // The same key again puts it away. After a restart, only what was kept is there.
        assert!(!p.go_to_copies(true));
        assert_eq!(Panel::new(p.path.clone(), None).copies.all.len(), 1);
        // Hiding the widget also stops the list.
        p.set_shown(Copies, false);
        assert!(!p.follows_copies());
        p.set_shown(Copies, true);
        p.act(Act::Copies(false));
        assert_eq!(p.copies.all.len(), 1);
        std::fs::remove_dir_all(p.path.parent().unwrap()).unwrap();
    }

    #[test]
    fn connecting_a_service() {
        let mut p = panel("connect");
        p.act(Act::Go(Online(Service::Plausible)));
        p.act(Act::Type(Field::Connect(0)));
        "example.com ".chars().for_each(|c| _ = p.key(Key::Char(c)));
        p.key(Key::Tab);
        assert!(p.field == Some(Field::Connect(1)) && p.form[0] == "example.com");
        p.act(Act::Connect(Service::Plausible)); // the key is still missing
        assert!(!p.problem.is_empty() && !p.connected(Service::Plausible));
        // Nothing from a half-filled form may reach the file on disk.
        p.save();
        assert!(!std::fs::read_to_string(&p.path).unwrap().contains("example.com"));
        p.act(Act::Go(Notes));
        assert!(p.form.is_empty());
        assert!(Service::Gmail.fields().iter().map(|f| hidden(f)).eq([false, true]));
        // An answer that arrives after disconnecting is dropped, and a failure keeps the last good one.
        p.answered(Service::Dub, Ok(Card::default()));
        assert!(p.answer(Service::Dub).is_none());
        p.store.connected.push("Dub".into());
        p.answered(Service::Dub, Ok(Card::default()));
        p.answered(Service::Dub, Err("offline".into()));
        assert!(p.answer(Service::Dub).unwrap().is_ok());
        std::fs::remove_dir_all(p.path.parent().unwrap()).unwrap();
    }

    #[test]
    fn editing_in_the_middle() {
        let mut i = Input::new("ac");
        i.key(Key::Left, 9);
        i.key(Key::Char('b'), 9);
        assert_eq!(i.with_caret(), "ab|c");
        i.key(Key::Delete, 9);
        i.key(Key::Home, 9);
        i.key(Key::Back, 9);
        assert_eq!(i.with_caret(), "|ab");
        i.key(Key::Char('x'), 2);
        assert_eq!(i.string(), "ab");
    }

    #[test]
    fn numbers_count_up() {
        for (s, half) in [("42% left", "21% left"), ("1,358", "679"), ("4,000 views", "2,000 views"), ("7.4M tokens", "3.7M tokens"), ("Dinner", "Dinner"), ("7:30 PM", "7:30 PM"), ("", "")] {
            assert_eq!((count_up(s, 0.5), count_up(s, 1.)), (half.to_string(), s.to_string()));
        }
    }

    #[test]
    fn clip_times() {
        let now = Local { year: 2027, month: 1, day: 1, hour: 9, minute: 0 };
        assert!(clip_time("2027-01-01 08-05-00", &now).unwrap().starts_with("today "));
        assert!(clip_time("2026-12-31 23-59-59", &now).unwrap().starts_with("yesterday "));
        assert!(clip_time("2026-12-23 19-31-02", &now).unwrap().starts_with("Dec 23, "));
        for odd in ["my best clip", "2026-13-01 10-00-00", "", "2026-12-23"] {
            assert_eq!(clip_time(odd, &now), None);
        }
    }

    #[test]
    fn countdown_dates() {
        let t = (2026, 12, 23);
        let days = |s: &str| parse_countdown(s, t).map(|c| (c.name, c.day - day_number(2026, 12, 23)));
        assert_eq!(days("Trip 15/1"), Some(("Trip".into(), 23)));
        assert_eq!(days("New year 2027-01-01"), Some(("New year".into(), 9)));
        assert_eq!(days("Today 23/12"), Some(("Today".into(), 0)));
        for bad in ["Trip", "15/1", "Trip 31/2/2027", "Old 1/1/2020", "Trip 1/13", "Trip soon", "x 0/0"] {
            assert_eq!(days(bad), None, "{bad}");
        }
    }

    #[test]
    fn hidden_widgets_leave_no_gap() {
        let mut p = panel("hidden");
        p.act(Act::Go(Notes));
        for w in pages() {
            p.set_shown(w, false);
        }
        assert!(p.page == Home && p.chips().is_empty());
        p.act(Act::Tab(1));
        assert_eq!(p.page, Home);
        p.set_shown(Timer, true);
        assert!(p.shows(Timer) && !p.shows(Notes));
        // Home keeps the timer and the clips, and there are two tabs to pick from.
        assert!(p.tabs() == [0, 1] && p.lists() == (vec![2], 2) && p.home_parts().2.is_none());
        p.set_shown(Home, false);
        assert!(p.page == Timer && p.tabs().is_empty() && p.height() == Timer.height());
        // Something may still lead to a page that is off, until the notch closes.
        p.act(Act::Go(Wardrobe));
        assert!(p.page == Wardrobe && !p.shows(Wardrobe) && p.tabs() == [1, 2]);
        p.opened();
        assert!(p.page == Timer);
        p.set_shown(Timer, false);
        assert!(p.height() == 0. && Panel::new(p.path.clone(), None).height() == 0.);
        std::fs::remove_dir_all(p.path.parent().unwrap()).unwrap();
    }

    #[test]
    fn choosing_what_shows() {
        let mut p = panel("arrange");
        let whole = p.height();
        p.act(Act::Arrange);
        p.act(Act::Unfold(1));
        p.act(Act::Show(Timer));
        assert!(!p.shows(Timer) && p.count(1) == TABS[1].1.len() - 1);
        // A tab's switch turns off what is left of it, and then all of it on.
        p.act(Act::ShowAll(1));
        assert!(p.count(1) == 0 && !p.tabs().contains(&1));
        p.act(Act::ShowAll(1));
        assert_eq!(p.count(1), TABS[1].1.len());
        p.act(Act::Basics);
        assert!(p.shows(Home) && pages().all(|w| !p.shows(w)));
        assert_eq!(Store::load(&p.path).hidden, p.store.hidden);
        p.act(Act::Everything);
        p.act(Act::Arrange);
        assert!(p.store.hidden.is_empty() && p.height() == whole && whole == 42. + 276.);
        std::fs::remove_dir_all(p.path.parent().unwrap()).unwrap();
    }

    /// Draws every page into the folder named by NOTCH_PICTURES, as raw 940x1220 BGRA.
    #[test]
    fn pictures() {
        use windows::{Win32::UI::WindowsAndMessaging::*, core::w};
        let Some(dir) = std::env::var_os("NOTCH_PICTURES").map(PathBuf::from) else { return };
        let (w, h) = crate::SURFACE;
        let win = unsafe {
            CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP, w!("STATIC"), w!(""), WS_POPUP, 0, 0, 10, 10, None, None, None, None).unwrap()
        };
        let mut r = Renderer::new(win, w as u32 * 2, h as u32 * 2, 2.).unwrap();
        let mut p = panel("pictures");
        p.motion.still = true;
        let (t, n) = (system::local(), now());
        for (text, done) in [("Reply to Sam", false), ("Pick the best clip", false), ("Water the plants", true)] {
            p.store.todos.push(store::Todo { text: text.into(), done });
        }
        p.store.timer = Some(store::Timer::start(900, n - 320));
        p.store.notes = "Ideas for the next video:\n- the 1v4 from last night, with everyone shouting\n- ask Sam for the other angle".into();
        p.store.countdowns = vec![store::Countdown { name: "Trip".into(), day: today(&t) + 23 }, store::Countdown { name: "Birthday".into(), day: today(&t) + 1 }];
        p.store.cities = ["London", "Tokyo", "Delhi"].map(String::from).to_vec();
        (p.store.breaks, p.next_break, p.store.track_use) = (30, n + 1100, true);
        for (app, secs) in [("Discord", 7400), ("Chrome", 5200), ("Code", 3900), ("Spotify", 900)] {
            p.store.used(today(&t), 600, app, secs);
        }
        p.store.usage.get_mut(&today(&t)).unwrap().minutes = (560..700).chain(780..1010).chain(1080..1160).collect();
        p.clips = ["today 7:31 PM", "today 6:02 PM", "yesterday 11:48 PM"].map(|t| (PathBuf::new(), t.into())).to_vec();
        p.store.colours = ["#5B63C4", "#EF9F27", "#1D9E75"].map(String::from).to_vec();
        p.apps_found(["Discord", "Discover", "Disk Cleanup"].map(|n| Found { name: n.into(), target: String::new() }).to_vec());
        let bars = vec![("Session 34%".into(), 0.34, "resets in 2h 14m".into()), ("Weekly 58%".into(), 0.58, "resets in 4d 14h".into())];
        let rows = |r: &[(&str, &str)]| r.iter().map(|r| (r.0.to_string(), r.1.to_string())).collect();
        for (s, c) in [
            (Service::Claude, Card { big: "42% left".into(), sub: "Claude plan".into(), bars, ..Default::default() }),
            (Service::GitHub, Card { big: "5 today".into(), sub: "Contributions by sam".into(), rows: rows(&[("Last 7 days", "23"), ("Last year", "1,359"), ("Unread", "2"), ("Fix the panel height on small screens", ""), ("Release 0.3", "")]), days: (0..30).map(|i| ((i * 7) % 11) as f32).collect(), ..Default::default() }),
            (Service::Calendar, Card { big: "Dinner with Sam".into(), sub: "In 40 min".into(), rows: rows(&[("Dinner with Sam", "Today 7:30 PM"), ("Gym", "Fri 7:00 AM"), ("Birthday", "Sat")]), ..Default::default() }),
        ] {
            p.store.connected.push(s.name().into());
            p.answered(s, Ok(c));
        }
        let small = (0..copies::SMALL * copies::SMALL).flat_map(|i| [200, (i / 64 * 3) as u8, (i % 64 * 3) as u8, 255]).collect::<Vec<u8>>();
        r.add_image("copy 5", &small, copies::SMALL);
        p.store.copies = true;
        for what in ["12 Example Street, Springfield", "gg wp, one more?", "#5B63C4", "https://github.com/jughead-z/notch"] {
            p.copied(What::Text(what.into()));
        }
        p.copied(What::Picture { png: vec![], size: (1920, 1080), small });
        p.copied(What::Files(vec!["C:\\Clip.mp4".into(), "C:\\b".into()]));
        p.copies.keep(4);
        p.store.together = hats::Together { music: 75, todos: 7, rounds: 5, days: 3, december: true, wears: Hat::Wizard, ..Default::default() };
        let line = |at, text: &str| lyrics::Line { at, text: text.into() };
        p.lyrics.found = Song::Words((0..9).map(|i| line(i as f64 * 5., ["The first line of this song", "", "A second one, a little longer", "And here comes the middle of it all"][i % 4])).collect());
        p.song_at = Some(21.);
        let agent = |app, title: &str, folder: &str, state, ago| Agent { app, id: title.into(), title: title.into(), folder: folder.into(), state, at: n - ago, open: Some(String::new()) };
        p.agents = vec![
            agent("Claude Code", "Which colour should the button be", "shop", State::Waiting, 60),
            agent("Codex", "api", "api", State::Working, 200),
            agent("Cursor", "Fix the menu on small screens", "website", State::Done, 1500),
            agent("Codex", "Old experiment", "lab", State::Quiet, 9000),
        ];
        let exe = "C:\\Windows\\explorer.exe";
        p.store.shelf = vec![Thing::File(exe.into()), Thing::File("C:\\Not here\\Old report.pdf".into()), Thing::Text("https://example.com/party".into()), Thing::Text("Bring snacks on Friday".into())];
        system::use_com();
        r.add_image(&picture(exe), &crate::taskbar::icon(exe).unwrap(), crate::taskbar::ICON);
        for page in pages().chain([Home]) {
            p.act(Act::Go(page));
            if page == Countdown {
                p.act(Act::Type(Field::Countdown));
                "Trip soon".chars().for_each(|c| _ = p.key(Key::Char(c)));
                p.key(Key::Enter);
            }
            for (at, f, text) in [(Units, Field::Units, "10 km to miles"), (Search, Field::Search, "disc"), (Online(Service::Plausible), Field::Connect(1), "not a real key")] {
                if page == at {
                    p.act(Act::Type(f));
                    text.chars().for_each(|c| _ = p.key(Key::Char(c)));
                }
            }
            let tall = crate::CLOCK_TOP + p.height() + crate::STATUS;
            r.begin();
            let c = [0.6, 0.64, 1.];
            r.notch(Rect::new(45., 0., 380., tall), 28., 0.6, c, 0., (c, 1., 130.)).unwrap();
            p.draw(&r, (45., crate::CLOCK_TOP), None, [0.6, 0.64, 1.], 1.);
            std::fs::write(dir.join(format!("{}.raw", page.name())), r.pixels(w as u32 * 2, h as u32 * 2).unwrap()).unwrap();
            p.key(Key::Escape);
        }
        p.act(Act::Go(AllLimits));
        p.store.limits = Some(["Claude", "Claude Code", "Cursor", "Gemini"].map(String::from).to_vec());
        for name in ["Limits chosen", "Limits choosing"] {
            r.begin();
            let c = [0.6, 0.64, 1.];
            r.notch(Rect::new(45., 0., 380., crate::CLOCK_TOP + p.height() + crate::STATUS), 28., 0.6, c, 0., (c, 1., 130.)).unwrap();
            p.draw(&r, (45., crate::CLOCK_TOP), None, c, 1.);
            std::fs::write(dir.join(format!("{name}.raw")), r.pixels(w as u32 * 2, h as u32 * 2).unwrap()).unwrap();
            p.act(Act::EditLimits);
        }
        // Choosing what shows, and a few ways Home can look then.
        let hidden = p.store.hidden.clone();
        for (name, acts) in [
            ("Choose", &[Act::Arrange][..]),
            ("Choose day", &[Act::Unfold(2), Act::Show(Timeline), Act::ShowAll(5)]),
            ("Home with less", &[Act::Arrange, Act::Show(Week), Act::Show(Online(Service::Calendar)), Act::Show(Copies), Act::Go(Home)]),
            ("Home with basics", &[Act::Basics]),
        ] {
            acts.iter().for_each(|a| p.act(*a));
            r.begin();
            let c = [0.6, 0.64, 1.];
            r.notch(Rect::new(45., 0., 380., crate::CLOCK_TOP + p.height() + crate::STATUS), 28., 0.6, c, 0., (c, 1., 130.)).unwrap();
            p.draw(&r, (45., crate::CLOCK_TOP), None, c, 1.);
            std::fs::write(dir.join(format!("{name}.raw")), r.pixels(w as u32 * 2, h as u32 * 2).unwrap()).unwrap();
        }
        p.store.hidden = hidden;
        // The home page's other lists, and with a timer still to start.
        p.act(Act::Go(Home));
        for i in 1..3 {
            p.act(Act::List(i));
            p.store.timer = None;
            r.begin();
            let c = [0.6, 0.64, 1.];
            r.notch(Rect::new(45., 0., 380., crate::CLOCK_TOP + p.height() + crate::STATUS), 28., 0.6, c, 0., (c, 1., 130.)).unwrap();
            p.draw(&r, (45., crate::CLOCK_TOP), None, c, 1.);
            std::fs::write(dir.join(format!("Home {i}.raw")), r.pixels(w as u32 * 2, h as u32 * 2).unwrap()).unwrap();
        }
        // The clipboard list in use, with the pointer on its third row, and before it was switched on.
        p.go_to_copies(false);
        for (name, on) in [("Clipboard in use", true), ("Clipboard off", false)] {
            p.store.copies = on;
            for third in [false, true] {
                let row = p.hits.borrow().iter().filter(|h| matches!(h.1, Act::Paste(_))).nth(2).map(|h| (h.0.x + 60., h.0.y + 9.));
                let hover = row.filter(|_| third);
                r.begin();
                let c = [0.6, 0.64, 1.];
                r.notch(Rect::new(45., 0., 380., crate::CLOCK_TOP + p.height() + crate::STATUS), 28., 0.6, c, 0., (c, 1., 130.)).unwrap();
                p.draw(&r, (45., crate::CLOCK_TOP), hover, c, 1.);
                let all = r.pixels(w as u32 * 2, h as u32 * 2).unwrap();
                std::fs::write(dir.join(format!("{name}.raw")), all).unwrap();
            }
        }
    }

    /// Frames of pages coming in, to look at.
    #[test]
    fn film() {
        use windows::{Win32::UI::WindowsAndMessaging::*, core::w};
        let Some(dir) = std::env::var_os("NOTCH_FILM").map(PathBuf::from) else { return };
        let (w, h) = crate::SURFACE;
        let win = unsafe { CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP, w!("STATIC"), w!(""), WS_POPUP, 0, 0, 10, 10, None, None, None, None).unwrap() };
        let r = Renderer::new(win, w as u32 * 2, h as u32 * 2, 2.).unwrap();
        let mut p = panel("film");
        p.open = true;
        let days = (0..30).map(|i| ((i * 7) % 11) as f32).collect();
        let rows = [("Last 7 days", "23"), ("Last year", "1,359"), ("Unread", "2")].map(|r| (r.0.to_string(), r.1.to_string())).to_vec();
        p.store.connected.push("GitHub".into());
        p.answered(Service::GitHub, Ok(Card { big: "15 today".into(), sub: "Contributions by sam".into(), rows, days, ..Default::default() }));
        let frame = |p: &mut Panel, name: String, save: bool| {
            r.begin();
            let c = [0.6, 0.64, 1.];
            r.notch(Rect::new(45., 0., 380., crate::CLOCK_TOP + p.height() + crate::STATUS), 28., 0.6, c, 0., (c, 1., 130.)).unwrap();
            p.draw(&r, (45., crate::CLOCK_TOP), None, c, 1.);
            let all = r.pixels(w as u32 * 2, h as u32 * 2).unwrap();
            if save {
                std::fs::write(dir.join(format!("{name}.raw")), all).unwrap();
            }
        };
        for (name, act) in [("github", Act::Go(Online(Service::GitHub))), ("todos", Act::Go(Todos)), ("home", Act::Go(Home))] {
            p.motion.page.set(0.);
            p.act(act);
            for i in 0..60 {
                frame(&mut p, format!("{name}-{i:02}"), i % 6 == 0 && i < 48);
                std::thread::sleep(std::time::Duration::from_millis(6));
            }
        }
    }

    #[test]
    fn limits_are_the_users_choice() {
        let mut p = panel("limits");
        p.act(Act::Go(AllLimits));
        assert_eq!(p.limits().0, [Service::Claude, Service::Codex, Service::DeepSeek]);
        p.act(Act::EditLimits);
        for n in ["Codex", "Claude Code", "Cursor"] {
            p.act(Act::Limit(n));
        }
        assert_eq!(p.limits(), (vec![Service::Claude, Service::ClaudeCode, Service::DeepSeek], vec![MORE_AI[0]]));
        // It is still so the next time, also when nothing is left.
        assert_eq!(Store::load(&p.path).limits, p.store.limits);
        for n in ["Claude", "Claude Code", "DeepSeek", "Cursor"] {
            p.act(Act::Limit(n));
        }
        assert!(p.limits().0.is_empty() && p.limits().1.is_empty() && p.store.limits.is_some());
        std::fs::remove_dir_all(p.path.parent().unwrap()).unwrap();
    }

    #[test]
    fn every_page_fits_the_surface() {
        let mut p = panel("fit");
        // As tall as they get.
        p.store.copies = true;
        p.store.connected.push("Calendar".into());
        p.answered(Service::Calendar, Ok(Card { rows: vec![Default::default(); MOST_ROWS], ..Default::default() }));
        p.store.limits = Some(limit_names().map(Into::into).collect());
        p.store.shelf = (0..9).map(|i| Thing::Text(i.to_string())).collect();
        p.agents = (0..9).map(|_| Agent { app: "Codex", id: String::new(), title: String::new(), folder: String::new(), state: State::Done, at: 0, open: None }).collect();
        p.lyrics.found = Song::Words(vec![]);
        for w in pages().chain([Home]) {
            p.act(Act::Go(w));
            assert!(crate::PLAYER_TOP + p.height() + crate::STATUS < crate::SURFACE.1 - 24., "{w:?}");
            assert!(p.chips().iter().all(|c| c.1.x + c.1.w <= 352.), "{w:?}");
        }
        p.act(Act::Arrange);
        for t in 1..TABS.len() {
            p.act(Act::Unfold(t));
            assert!(crate::PLAYER_TOP + p.height() + crate::STATUS < crate::SURFACE.1 - 24., "{}", TAB_NAMES[t]);
        }
    }
}
