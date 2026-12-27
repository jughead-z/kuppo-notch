//! What the widgets remember between starts: one small JSON file on this PC. Never holds keys or passwords.
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Todo {
    pub text: String,
    pub done: bool,
}

/// A countdown. Its end is a clock time, so it carries on across a restart.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug, Default)]
pub struct Timer {
    pub length: i64,
    ends: Option<i64>,
    /// What was left when it was paused.
    left: i64,
}
impl Timer {
    pub fn start(length: i64, now: i64) -> Self {
        Self { length, ends: Some(now + length), left: length }
    }
    pub fn left(&self, now: i64) -> i64 {
        self.ends.map_or(self.left, |e| e - now).clamp(0, self.length)
    }
    pub fn running(&self) -> bool {
        self.ends.is_some()
    }
    pub fn toggle(&mut self, now: i64) {
        self.left = self.left(now);
        self.ends = if self.running() { None } else { Some(now + self.left) };
    }
    pub fn finished(&self, now: i64) -> bool {
        self.running() && self.left(now) == 0
    }
}

/// Work and break lengths in minutes.
pub const RHYTHMS: [(i64, i64); 3] = [(25, 5), (50, 10), (15, 3)];

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug, Default)]
pub struct Focus {
    pub rhythm: usize,
    pub timer: Option<Timer>,
    pub resting: bool,
    /// Finished stretches of work; every fourth earns a long break.
    pub done: u32,
}
impl Focus {
    fn rhythm(&self) -> (i64, i64) {
        RHYTHMS[self.rhythm % RHYTHMS.len()]
    }
    pub fn start(&mut self, now: i64) {
        self.resting = false;
        self.timer = Some(Timer::start(self.rhythm().0 * 60, now));
    }
    /// Moves between work and rest when time is up; returns what to tell the user.
    pub fn tick(&mut self, now: i64) -> Option<&'static str> {
        if !self.timer?.finished(now) {
            return None;
        }
        if self.resting {
            self.start(now);
            return Some("Break over  \u{B7}  back to focus");
        }
        self.done += 1;
        self.resting = true;
        let long = self.done % 4 == 0;
        let rest = self.rhythm().1 * 60 * if long { 3 } else { 1 };
        self.timer = Some(Timer::start(rest, now));
        Some(if long { "Well done  \u{B7}  take a long break" } else { "Well done  \u{B7}  take a break" })
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug, Default)]
pub struct Stopwatch {
    since: Option<i64>,
    before: i64,
}
impl Stopwatch {
    pub fn elapsed(&self, now: i64) -> i64 {
        self.before + self.since.map_or(0, |s| (now - s).max(0))
    }
    pub fn running(&self) -> bool {
        self.since.is_some()
    }
    pub fn toggle(&mut self, now: i64) {
        self.before = self.elapsed(now);
        self.since = if self.running() { None } else { Some(now) };
    }
}

/// Days until something, by date.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Countdown {
    pub name: String,
    /// Days since 1970-01-01.
    pub day: i64,
}

/// Seconds in front of each app, and the minutes of the day the PC was in use.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
pub struct Usage {
    pub apps: BTreeMap<String, u32>,
    pub minutes: Vec<u16>,
}

/// Every field has a default, so files from older versions keep loading.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct Store {
    pub todos: Vec<Todo>,
    pub notes: String,
    pub timer: Option<Timer>,
    pub focus: Focus,
    pub stopwatch: Stopwatch,
    pub countdowns: Vec<Countdown>,
    /// Minutes between break reminders; 0 is off.
    pub breaks: i64,
    pub cities: Vec<String>,
    /// By day number. Only the last week is kept.
    pub usage: BTreeMap<i64, Usage>,
    pub colours: Vec<String>,
    pub hidden: Vec<String>,
    /// Screen time is counted only once switched on.
    pub track_use: bool,
    /// Names of the services the user connected or switched on.
    pub connected: Vec<String>,
    /// What the page with all limits shows, by name; nothing until the user chooses.
    pub limits: Option<Vec<String>>,
    /// The clipboard list runs only once switched on. Just what the user keeps is saved.
    pub copies: bool,
    pub kept: Vec<String>,
    /// What Kuppo holds: where files are, not the files.
    pub shelf: Vec<crate::shelf::Thing>,
    pub together: crate::hats::Together,
}

impl Store {
    /// A folder for trying things out: no clips, no microphone, and it may run beside the real one.
    pub fn trial() -> Option<PathBuf> {
        std::env::var_os("NOTCH_DATA").map(PathBuf::from)
    }
    pub fn path() -> PathBuf {
        if let Some(dir) = Self::trial() {
            return dir.join("widgets.json");
        }
        PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("Notch").join("widgets.json")
    }

    /// An unreadable file is set aside, never overwritten: it may hold the user's notes.
    pub fn load(path: &Path) -> Self {
        let Ok(text) = std::fs::read_to_string(path) else { return Self::default() };
        serde_json::from_str(&text).unwrap_or_else(|_| {
            let _ = std::fs::rename(path, path.with_extension(format!("damaged-{}.json", now())));
            Self::default()
        })
    }

    /// Written beside the old file first, so a crash midway can't lose anything.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let new = path.with_extension("new");
        std::fs::write(&new, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(new, path)
    }

    /// Counts `secs` in front of `app` at `minute` of `day`.
    pub fn used(&mut self, day: i64, minute: u16, app: &str, secs: u32) {
        let u = self.usage.entry(day).or_default();
        *u.apps.entry(app.to_string()).or_default() += secs;
        if u.minutes.last() != Some(&minute) {
            u.minutes.push(minute);
        }
        self.usage.retain(|d, _| *d > day - 7);
    }
}

pub fn leap(y: i64) -> bool {
    y % 4 == 0 && (y % 100 != 0 || y % 400 == 0)
}
pub fn month_days(y: i64, m: i64) -> i64 {
    match m {
        2 => 28 + leap(y) as i64,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}
/// Days since 1970-01-01.
pub fn day_number(y: i64, m: i64, d: i64) -> i64 {
    let years: i64 = (y - 1) * 365 + (y - 1) / 4 - (y - 1) / 100 + (y - 1) / 400;
    years + (1..m).map(|m| month_days(y, m)).sum::<i64>() + d - 1 - 719_162
}
/// 0 is Sunday.
pub fn weekday(day: i64) -> i64 {
    (day + 4).rem_euclid(7)
}
/// ISO week of the year, where weeks start on Monday.
pub fn iso_week(y: i64, m: i64, d: i64) -> i64 {
    let day = day_number(y, m, d);
    // The Thursday of a week decides which year the week belongs to.
    let thursday = day - (weekday(day) + 6) % 7 + 3;
    let year = if thursday < day_number(y, 1, 1) {
        y - 1
    } else if thursday >= day_number(y + 1, 1, 1) {
        y + 1
    } else {
        y
    };
    (thursday - day_number(year, 1, 1)) / 7 + 1
}

/// Reads "10", "90s", "1h 30m" or "5:30" as seconds. A bare number is minutes.
pub fn parse_length(s: &str) -> Option<i64> {
    let s = s.trim().to_lowercase();
    let total = if let Some((m, sec)) = s.split_once(':') {
        let sec: i64 = sec.parse().ok().filter(|v| (0..60).contains(v))?;
        m.parse::<i64>().ok()?.checked_mul(60)?.checked_add(sec)?
    } else if let Ok(m) = s.parse::<i64>() {
        m.checked_mul(60)?
    } else {
        let (mut total, mut n) = (0i64, String::new());
        for c in s.chars().filter(|c| !c.is_whitespace()) {
            if c.is_ascii_digit() {
                n.push(c);
                continue;
            }
            let unit = match c {
                'h' => 3600,
                'm' => 60,
                's' => 1,
                _ => return None,
            };
            total = total.checked_add(n.parse::<i64>().ok()?.checked_mul(unit)?)?;
            n.clear();
        }
        if !n.is_empty() {
            return None;
        }
        total
    };
    (1..=24 * 3600).contains(&total).then_some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timer_pauses_and_finishes() {
        let mut t = Timer::start(600, 1000);
        assert_eq!(t.left(1100), 500);
        t.toggle(1100);
        assert!(!t.running() && t.left(9999) == 500 && !t.finished(9999));
        t.toggle(2000);
        assert!(t.left(2100) == 400 && !t.finished(2499) && t.finished(2500));
        assert_eq!(t.left(99_999), 0);
        assert_eq!(t.left(0), 600); // the clock was set back
    }

    #[test]
    fn focus_alternates_with_a_long_fourth_break() {
        let (mut f, mut now) = (Focus::default(), 0);
        f.start(now);
        for n in 1..=4 {
            assert_eq!(f.tick(now + 25 * 60 - 1), None);
            now += 25 * 60;
            assert!(f.tick(now).is_some() && f.resting && f.done == n);
            let rest = if n == 4 { 15 * 60 } else { 5 * 60 };
            assert_eq!(f.timer.unwrap().left(now), rest);
            now += rest;
            assert!(f.tick(now).is_some() && !f.resting);
        }
    }

    #[test]
    fn stopwatch_adds_up() {
        let mut s = Stopwatch::default();
        s.toggle(10);
        s.toggle(25);
        assert_eq!(s.elapsed(100), 15);
        s.toggle(100);
        assert_eq!(s.elapsed(105), 20);
    }

    #[test]
    fn dates() {
        assert_eq!(day_number(1970, 1, 1), 0);
        assert_eq!(day_number(2000, 3, 1), 11_017);
        assert_eq!(weekday(day_number(2026, 12, 23)), 3); // a Wednesday
        assert_eq!(iso_week(2026, 12, 23), 52);
        assert_eq!(iso_week(2027, 1, 1), 53);
        assert_eq!(iso_week(2024, 12, 30), 1);
        assert!(leap(2028) && leap(2000) && !leap(2100));
    }

    #[test]
    fn lengths() {
        for (s, want) in [("10", 600), ("90s", 90), ("1h 30m", 5400), ("5:30", 330), (" 2H ", 7200)] {
            assert_eq!(parse_length(s), Some(want), "{s}");
        }
        for s in ["", "0", "abc", "5x", "1h30", "5:75", "25h", "-5", "99999999999999999999", "9223372036854775807"] {
            assert_eq!(parse_length(s), None, "{s}");
        }
    }

    #[test]
    fn saves_and_never_overwrites_a_damaged_file() {
        let dir = std::env::temp_dir().join(format!("notch-store-{}", std::process::id()));
        let path = dir.join("widgets.json");
        assert_eq!(Store::load(&path), Store::default());
        let mut s = Store { notes: "caf\u{E9} \u{1F600}".into(), ..Default::default() };
        s.todos.push(Todo { text: "Pick the best clip".into(), done: false });
        s.timer = Some(Timer::start(60, 5));
        s.save(&path).unwrap();
        s.save(&path).unwrap(); // replacing works too
        assert_eq!(Store::load(&path), s);
        std::fs::write(&path, r#"{"notes":"old version"}"#).unwrap();
        assert_eq!(Store::load(&path).notes, "old version");
        std::fs::write(&path, "{ broken").unwrap();
        assert_eq!(Store::load(&path), Store::default());
        let kept = std::fs::read_dir(&dir).unwrap().flatten().any(|f| std::fs::read_to_string(f.path()).unwrap() == "{ broken");
        assert!(kept);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn usage_keeps_a_week() {
        let mut s = Store::default();
        for day in 100..110 {
            s.used(day, 600, "Discord", 5);
            s.used(day, 600, "Discord", 5);
        }
        assert_eq!(s.usage.keys().copied().collect::<Vec<_>>(), (103..110).collect::<Vec<_>>());
        assert_eq!(s.usage[&109].apps["Discord"], 10);
        assert_eq!(s.usage[&109].minutes, [600]);
    }
}
