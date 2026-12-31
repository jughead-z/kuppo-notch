//! The events the user writes, kept on this PC, together with those behind a private link.
//! Reminders come from here too.
use crate::{
    calendar, ics, offers,
    online::{self, Card, Res},
    store::{self, Store, day_number},
    system,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Source {
    #[default]
    Pc,
    /// A private calendar address, which can only be read.
    Link,
}
pub const SOURCES: [Source; 2] = [Source::Pc, Source::Link];
impl Source {
    pub fn name(self) -> &'static str {
        match self {
            Source::Pc => "This PC",
            Source::Link => "Private link",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(default)]
pub struct Event {
    pub id: String,
    pub title: String,
    /// Seconds since 1970. Whole days are midnights of the days themselves, whatever the zone.
    pub start: i64,
    pub end: i64,
    pub all_day: bool,
    /// Minutes before the start; negative is after midnight, for whole days.
    pub remind: Option<i64>,
    /// Where to join it, when it is a video meeting. Found anew each time.
    #[serde(skip)]
    pub join: Option<String>,
}
impl Event {
    pub fn starts(&self) -> i64 {
        if self.all_day { ics::instant(self.start.div_euclid(86400), 0, None) } else { self.start }
    }
    pub fn ends(&self) -> i64 {
        if self.all_day { ics::instant(self.end.div_euclid(86400), 0, None) } else { self.end.max(self.start + 1) }
    }
}

/// The day here, and the seconds into it.
pub fn here(t: i64) -> (i64, i64) {
    let l = system::local_of((t + 11_644_473_600) * 10_000_000);
    (day_number(l.year, l.month, l.day), l.hour * 3600 + l.minute * 60)
}
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ---- On this PC ----

static PC: Mutex<Option<Vec<Event>>> = Mutex::new(None);

fn path() -> PathBuf {
    Store::path().with_file_name("events.json")
}
/// An unreadable file is set aside, never overwritten.
fn load(path: &Path) -> Vec<Event> {
    let Ok(text) = std::fs::read_to_string(path) else { return vec![] };
    serde_json::from_str(&text).unwrap_or_else(|_| {
        let _ = std::fs::rename(path, path.with_extension(format!("damaged-{}.json", store::now())));
        vec![]
    })
}
fn store_all(path: &Path, all: &[Event]) -> Res<()> {
    let fail = |e: std::io::Error| format!("This can't be saved: {e}");
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(fail)?;
    }
    let new = path.with_extension("new");
    std::fs::write(&new, serde_json::to_vec_pretty(all).unwrap()).map_err(fail)?;
    std::fs::rename(new, path).map_err(fail)
}
/// Changes the list; it only counts once it is saved.
fn on_pc(change: impl FnOnce(&mut Vec<Event>)) -> Res<()> {
    let mut pc = lock(&PC);
    let mut all = pc.take().unwrap_or_else(|| load(&path()));
    let was = all.clone();
    change(&mut all);
    let done = store_all(&path(), &all);
    *pc = Some(if done.is_ok() { all } else { was });
    done
}
fn pc() -> Vec<Event> {
    lock(&PC).get_or_insert_with(|| load(&path())).clone()
}

// ---- All together ----

/// Counts changes, so that whoever shows events looks again.
static CHANGES: AtomicU32 = AtomicU32::new(0);
pub fn changed() {
    CHANGES.fetch_add(1, Ordering::Relaxed);
}
pub fn changes() -> u32 {
    CHANGES.load(Ordering::Relaxed)
}
/// Whether there are events on this PC, so that drawing doesn't ask the disk.
static ANY: AtomicBool = AtomicBool::new(false);
pub fn any() -> bool {
    ANY.load(Ordering::Relaxed)
}

/// The calendars switched off. A test copy keeps them to itself.
static HIDDEN: Mutex<Option<String>> = Mutex::new(None);
const SETTING: &str = "HiddenCalendars";
fn private() -> bool {
    cfg!(test) || Store::trial().is_some()
}
pub fn shown(s: Source) -> bool {
    let mut hidden = lock(&HIDDEN);
    let hidden = hidden.get_or_insert_with(|| if private() { None } else { system::text_setting(SETTING) }.unwrap_or_default());
    !hidden.split(',').any(|h| h == s.name())
}
pub fn show(s: Source, on: bool) {
    let list: Vec<&str> = SOURCES.iter().filter(|o| if **o == s { !on } else { !shown(**o) }).map(|o| o.name()).collect();
    let list = list.join(",");
    if !private() {
        system::set_text_setting(SETTING, &list);
    }
    *lock(&HIDDEN) = Some(list);
    changed();
}

/// One line in the list of calendars.
#[derive(Clone, PartialEq, Debug)]
pub struct Place {
    pub source: Source,
    pub shown: bool,
    /// Whether it is there; a private link has to be added first.
    pub on: bool,
    pub problem: Option<String>,
}
/// Both calendars, and why the private link can't be read, if so.
pub fn places(problem: Option<String>) -> Vec<Place> {
    let link = Store::trial().is_none() && online::saved(online::Service::Calendar).is_some();
    vec![
        Place { source: Source::Pc, shown: shown(Source::Pc), on: true, problem: None },
        Place { source: Source::Link, shown: shown(Source::Link), on: link, problem },
    ]
}

/// The events on this PC between two moments, unless they are switched off.
pub fn between(from: i64, to: i64) -> Vec<Event> {
    if shown(Source::Pc) { pc().into_iter().filter(|e| e.starts() < to && e.ends() > from).collect() } else { vec![] }
}

/// Saves a changed event, or a new one, which has no `id` yet.
pub fn save(e: &Event) -> Res<()> {
    on_pc(|all| match all.iter_mut().find(|o| o.id == e.id && !e.id.is_empty()) {
        Some(o) => *o = e.clone(),
        None => {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            all.push(Event { id: format!("{:x}-{}", store::now(), NEXT.fetch_add(1, Ordering::Relaxed)), ..e.clone() });
        }
    })?;
    changed();
    Ok(())
}
pub fn remove(e: &Event) -> Res<()> {
    on_pc(|all| all.retain(|o| o.id != e.id))?;
    changed();
    Ok(())
}

/// What comes up, for the notch's own page.
pub fn card(now: i64) -> Res<Card> {
    let mut all: Vec<(i64, bool, String)> = vec![];
    let mut problem = None;
    match (Store::trial().is_none() && shown(Source::Link)).then(online::calendar).flatten() {
        Some(Ok(text)) => all.extend(ics::upcoming(&text, now)),
        Some(Err(e)) => problem = Some(e),
        None => {}
    }
    all.extend(between(now, now + 14 * 86400).into_iter().map(|e| (e.starts(), e.all_day, e.title)));
    all.sort();
    match problem {
        Some(e) if all.is_empty() => Err(e),
        _ => Ok(ics::card(&all, now)),
    }
}

// ---- Reminders ----

static SOON: Mutex<Vec<Event>> = Mutex::new(vec![]);
/// Whether the calendar behind the private link is asked for meetings now and then. Only once the user
/// says so: otherwise nobody is asked unless a calendar is on screen.
pub fn meets() -> bool {
    !system::setting("NoMeetings")
}
/// A minute before a meeting is when its button is of use.
const JOIN: i64 = 1;
fn with_join(mut e: Event) -> Event {
    e.join = offers::meeting(&e.title);
    if e.join.is_some() {
        e.title = offers::without_links(&e.title);
        e.remind = e.remind.or(Some(JOIN));
    }
    e
}
/// Keeps the next two days at hand: again every five minutes, and at once after a change.
pub fn watch() {
    std::thread::spawn(|| {
        let (mut linked, mut asked) = (vec![], None::<Instant>);
        loop {
            let (seen, now) = (changes(), store::now());
            ANY.store(!pc().is_empty(), Ordering::Relaxed);
            if !meets() || !shown(Source::Link) || Store::trial().is_some() {
                (linked, asked) = (vec![], None);
            } else if asked.is_none_or(|t| t.elapsed() >= Duration::from_secs(900)) {
                asked = Some(Instant::now());
                match calendar::link() {
                    Some(Ok(text)) => {
                        let one = |(start, title, link): (i64, String, String)| Event { id: format!("link {title}"), title, start, end: start, remind: Some(JOIN), join: Some(link), ..Default::default() };
                        linked = ics::meetings(&text, now).into_iter().map(one).collect();
                    }
                    // Without the internet, what was there last is the best there is.
                    Some(Err(_)) => {}
                    None => linked.clear(),
                }
            }
            let ours = between(now - 86400, now + 2 * 86400).into_iter().map(with_join).filter(|e| e.remind.is_some());
            *lock(&SOON) = ours.chain(linked.iter().cloned()).collect();
            let since = Instant::now();
            while changes() == seen && since.elapsed() < Duration::from_secs(300) {
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    });
}
#[cfg(test)]
pub fn soon(all: Vec<Event>) {
    *lock(&SOON) = all;
}
/// Something that is about to begin: how long it still is, and the time.
#[derive(Debug, PartialEq)]
pub struct Due {
    pub title: String,
    pub left: String,
    pub at: String,
    pub join: Option<String>,
}
/// What is due now. Each is told once.
pub fn due(now: i64) -> Vec<Due> {
    static TOLD: Mutex<Option<HashSet<(String, i64)>>> = Mutex::new(None);
    due_of(&lock(&SOON), lock(&TOLD).get_or_insert_default(), now)
}
fn due_of(soon: &[Event], told: &mut HashSet<(String, i64)>, now: i64) -> Vec<Due> {
    let mut out = vec![];
    for e in soon {
        let (Some(before), start) = (e.remind, e.starts()) else { continue };
        let at = start - before * 60;
        // Also a little late, when the PC was asleep.
        if now < at || now >= at.max(start) + 300 || !told.insert((e.id.clone(), at)) {
            continue;
        }
        let title = if e.title.is_empty() { if e.join.is_some() { "Meeting" } else { "No title" }.into() } else { e.title.clone() };
        let (left, at) = match e.all_day {
            true if start <= now => ("Today".into(), "All day".into()),
            true => ("Tomorrow".into(), "All day".into()),
            false => (wait(start - now), clock(here(start).1)),
        };
        out.push(Due { title, left, at, join: e.join.clone() });
    }
    out
}
fn wait(secs: i64) -> String {
    match (secs + 59) / 60 {
        i64::MIN..=0 => "Now".into(),
        m @ 1..60 => format!("In {m} min"),
        m if m < 1440 && m % 60 == 0 => format!("In {} h", m / 60),
        m if m < 1440 => format!("In {} h {} min", m / 60, m % 60),
        m => format!("In {} days", (m + 1439) / 1440),
    }
}
pub fn clock(secs: i64) -> String {
    system::time_of(&system::Local { year: 2000, month: 1, day: 1, hour: secs / 3600 % 24, minute: secs / 60 % 60 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_on_this_pc() {
        let dir = std::env::temp_dir().join(format!("notch-events-{}", std::process::id()));
        let p = dir.join("events.json");
        assert!(load(&p).is_empty());
        let e = Event { id: "a".into(), title: "Dinner \u{1F35D}".into(), start: 5, end: 9, remind: Some(10), ..Default::default() };
        store_all(&p, std::slice::from_ref(&e)).unwrap();
        assert_eq!(load(&p), [e]);
        // One damaged file is put aside.
        std::fs::write(&p, "[ broken").unwrap();
        assert!(load(&p).is_empty() && !p.exists());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn days_and_times_go_both_ways() {
        for (day, secs) in [(20_813, 0), (20_813, 52_200), (20_640, 86_340)] {
            assert_eq!(here(ics::instant(day, secs, None)), (day, secs));
        }
    }

    #[test]
    fn reminders_come_once() {
        let start = ics::instant(20_813, 19 * 3600 + 1800, None);
        let e = |id: &str, remind| Event { id: id.into(), title: "Dinner".into(), start, end: start + 3600, remind, ..Default::default() };
        let mut told = HashSet::new();
        let soon = [e("a", Some(10)), e("b", None), e("c", Some(0))];
        assert!(due_of(&soon, &mut told, start - 601).is_empty());
        let got = due_of(&soon, &mut told, start - 600);
        assert!(got.len() == 1 && got[0].title == "Dinner" && got[0].left == "In 10 min");
        assert!(due_of(&soon, &mut told, start - 599).is_empty());
        assert!(due_of(&soon, &mut told, start)[0].left == "Now");
        // Hours after it began there is nothing to remind of.
        assert!(due_of(&soon, &mut HashSet::new(), start + 7200).is_empty());
        // A whole day: at nine that morning.
        let day = Event { id: "d".into(), title: "Holiday".into(), start: 20_813 * 86400, end: 20_814 * 86400, all_day: true, remind: Some(-540), ..Default::default() };
        let nine = ics::instant(20_813, 9 * 3600, None);
        assert!(due_of(std::slice::from_ref(&day), &mut told, nine - 1).is_empty());
        assert_eq!(due_of(&[day], &mut told, nine), [Due { title: "Holiday".into(), left: "Today".into(), at: "All day".into(), join: None }]);
    }

    #[test]
    fn meetings_can_be_joined() {
        let link = "https://meet.google.com/abc-defg-hij";
        let e = with_join(Event { id: "m".into(), title: format!("Standup {link}"), start: 1_000_000, end: 1_001_000, ..Default::default() });
        assert!(e.title == "Standup" && e.remind == Some(JOIN));
        let due = due_of(&[e], &mut HashSet::new(), 1_000_000 - 60);
        assert!(due[0].left == "In 1 min" && due[0].join.as_deref() == Some(link));
        let plain = Event { title: "Gym".into(), ..Default::default() };
        assert_eq!(with_join(plain.clone()), plain);
    }

    #[test]
    fn waiting_times() {
        assert_eq!([0, 30, 600, 3600, 5400, 172_800].map(wait), ["Now", "In 1 min", "In 10 min", "In 1 h", "In 1 h 30 min", "In 2 days"]);
    }
}
