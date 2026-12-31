//! The month behind the clock on the bottom bar, and what is on each day on this PC and behind a private link.
use crate::{
    events::{self, Place, Source},
    ics, online,
    store::{Store, day_number, weekday},
    system,
};
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

/// Weeks shown, always as many, so that nothing moves from one month to the next.
pub const WEEKS: i64 = 6;

/// One line of a day.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Event {
    /// Seconds into the day; nothing for a whole day.
    pub at: Option<i64>,
    pub title: String,
    pub when: String,
    pub source: Source,
    /// All of it, when it can be opened.
    pub whole: Option<events::Event>,
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Link {
    Asking,
    On,
}
/// An answer from both calendars.
pub struct Look {
    pub events: HashMap<i64, Vec<Event>>,
    pub places: Vec<Place>,
}

pub struct Calendar {
    /// Months since the year 0.
    pub month: i64,
    /// Day numbers since 1970.
    pub today: i64,
    pub chosen: i64,
    pub link: Link,
    pub events: HashMap<i64, Vec<Event>>,
    pub places: Vec<Place>,
    /// The number of the last question, and how many changes there were then.
    pub turn: u32,
    pub changes: u32,
    /// The first day of the week, 0 for Sunday, the way this PC has it.
    pub week: i64,
}
pub fn today() -> i64 {
    let t = system::local();
    day_number(t.year, t.month, t.day)
}
fn month_of(day: i64) -> i64 {
    let (y, m, _) = ics::date(day);
    y * 12 + m - 1
}

impl Calendar {
    pub fn new() -> Self {
        let today = today();
        Self { month: month_of(today), today, chosen: today, link: Link::Asking, events: HashMap::new(), places: vec![], turn: 0, changes: 0, week: system::first_weekday() }
    }
    /// Opened anew it starts at today; what was known is kept until the answer is in.
    pub fn open(&mut self) {
        self.today = today();
        (self.month, self.chosen) = (month_of(self.today), self.today);
    }
    pub fn turn(&mut self, by: i64) {
        self.month = (self.month + by).clamp(1970 * 12 + 1, 9998 * 12);
    }
    /// A day of the month before or after brings that month.
    pub fn choose(&mut self, day: i64) {
        (self.chosen, self.month) = (day, month_of(day));
    }
    pub fn today_month(&self) -> i64 {
        month_of(self.today)
    }
    /// The day in the first corner.
    pub fn first(&self) -> i64 {
        let day = day_number(self.month / 12, self.month % 12 + 1, 1);
        day - (weekday(day) - self.week).rem_euclid(7)
    }
    /// The number of a day in its month, and whether that is the month shown.
    pub fn number(&self, day: i64) -> (i64, bool) {
        (ics::date(day).2, month_of(day) == self.month)
    }
    pub fn title(&self) -> String {
        system::date_as(self.month / 12, self.month % 12 + 1, 1, "MMMM yyyy")
    }
    pub fn weekdays(&self) -> [String; 7] {
        // The 4th of January 1970 was a Sunday.
        std::array::from_fn(|i| system::date_as(1970, 1, 4 + (self.week + i as i64) % 7, "ddd").chars().take(2).collect())
    }
    pub fn chosen_name(&self) -> String {
        match self.chosen - self.today {
            0 => "Today".into(),
            1 => "Tomorrow".into(),
            -1 => "Yesterday".into(),
            _ => {
                let (y, m, d) = ics::date(self.chosen);
                system::date_as(y, m, d, "dddd d MMMM")
            }
        }
    }
    pub fn on_chosen(&self) -> &[Event] {
        self.events.get(&self.chosen).map_or(&[], |e| e)
    }
}

/// The file behind a private link is kept for five minutes, so that turning pages asks nobody.
static FILE: Mutex<Option<(Instant, String)>> = Mutex::new(None);
pub fn forget_link() {
    *FILE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}
pub fn link() -> Option<online::Res<String>> {
    let mut file = FILE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((t, text)) = &*file
        && t.elapsed() < Duration::from_secs(300)
    {
        return Some(Ok(text.clone()));
    }
    let new = online::calendar()?;
    *file = new.as_ref().ok().map(|t| (Instant::now(), t.clone()));
    Some(new)
}

/// What is on in the weeks from `first`. Takes as long as the internet does.
pub fn look(first: i64) -> Look {
    let last = first + WEEKS * 7;
    let mut days: HashMap<i64, Vec<Event>> = HashMap::new();
    let mut problem = None;
    for e in events::between(ics::instant(first, 0, None), ics::instant(last, 0, None)) {
        for (day, line) in lines(&e, first, last) {
            days.entry(day).or_default().push(line);
        }
    }
    match (Store::trial().is_none() && events::shown(Source::Link)).then(link).flatten() {
        Some(Ok(text)) => {
            for (day, at, title) in ics::agenda(&text, first, last - 1) {
                let when = at.map_or("All day".into(), events::clock);
                days.entry(day).or_default().push(Event { at, title, when, source: Source::Link, whole: None });
            }
        }
        Some(Err(e)) => problem = Some(e),
        None => {}
    }
    days.values_mut().for_each(|d| d.sort_by(|a, b| (a.at, &a.title).cmp(&(b.at, &b.title))));
    Look { events: days, places: events::places(problem) }
}
/// An event on each day it touches.
fn lines(e: &events::Event, first: i64, last: i64) -> Vec<(i64, Event)> {
    let one = |day, at, when| (day, Event { at, title: e.title.clone(), when, source: Source::Pc, whole: Some(e.clone()) });
    if e.all_day {
        let from = e.start.div_euclid(86400);
        let to = e.end.div_euclid(86400).max(from + 1);
        return (from.max(first)..to.min(last)).map(|d| one(d, None, "All day".into())).collect();
    }
    let ((from, at), (_, until)) = (events::here(e.start), events::here(e.end));
    let to = events::here(e.ends() - 1).0;
    let clock = events::clock;
    (from.max(first)..=to.min(last - 1))
        .map(|d| match (d == from, d == to) {
            (true, true) if e.end <= e.start => one(d, Some(at), clock(at)),
            (true, true) => one(d, Some(at), format!("{} \u{2013} {}", clock(at), clock(until))),
            (true, false) => one(d, Some(at), format!("From {}", clock(at))),
            (false, true) => one(d, None, format!("Until {}", clock(until))),
            _ => one(d, None, "All day".into()),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::month_days;

    /// Only with a folder of its own in NOTCH_DATA: from saving to the month and back.
    #[test]
    fn what_is_saved_shows() {
        if Store::trial().is_none() {
            return;
        }
        let day = today() + 1;
        let start = ics::instant(day, 9 * 3600, None);
        let first = day - 7;
        let e = events::Event { title: "Gym".into(), start, end: start + 3600, remind: Some(10), ..Default::default() };
        events::save(&e).unwrap();
        let l = look(first);
        let line = l.events[&day][0].clone();
        assert!(line.title == "Gym" && line.at == Some(9 * 3600) && l.places.len() == 2 && !l.places[1].on);
        let was = line.whole.unwrap();
        events::save(&events::Event { title: "Swim".into(), ..was.clone() }).unwrap();
        let l = look(first);
        assert!(l.events[&day].len() == 1 && l.events[&day][0].title == "Swim");
        events::show(Source::Pc, false);
        assert!(look(first).events.is_empty());
        events::show(Source::Pc, true);
        assert!(events::card(start - 7200).unwrap().big == "Swim");
        events::remove(&was).unwrap();
        assert!(look(first).events.is_empty());
    }

    #[test]
    fn events_lie_on_their_days() {
        let at = |day, h: i64| ics::instant(day, h * 3600, None);
        let e = |start, end| events::Event { title: "A".into(), start, end, ..Default::default() };
        let days = |e: events::Event| lines(&e, 100, 142).into_iter().map(|(d, l)| (d, l.at)).collect::<Vec<_>>();
        assert_eq!(days(e(at(110, 9), at(110, 10))), [(110, Some(9 * 3600))]);
        // Until midnight is not on the next day; past it is.
        assert_eq!(days(e(at(110, 22), at(111, 0))).len(), 1);
        assert_eq!(days(e(at(110, 22), at(112, 2))), [(110, Some(22 * 3600)), (111, None), (112, None)]);
        // Only the weeks shown.
        assert_eq!(days(e(at(98, 22), at(101, 2))), [(100, None), (101, None)]);
        assert_eq!(days(e(at(110, 9), at(110, 9))).len(), 1);
        let whole = events::Event { all_day: true, ..e(140 * 86400, 144 * 86400) };
        assert_eq!(days(whole), [(140, None), (141, None)]);
    }

    #[test]
    fn months_and_days() {
        let mut c = Calendar::new();
        c.week = 0;
        let day = |y, m, d| day_number(y, m, d);
        c.today = day(2026, 12, 24);
        c.choose(c.today);
        // December 2026 begins on a Tuesday.
        assert_eq!(c.first(), day(2026, 11, 29));
        c.week = 1;
        assert_eq!(c.first(), day(2026, 11, 30));
        assert_eq!(c.number(day(2026, 11, 30)), (30, false));
        assert_eq!(c.number(day(2026, 12, 31)), (31, true));
        c.turn(1);
        assert_eq!(c.first(), day(2026, 12, 28));
        assert_eq!(c.chosen_name(), "Today");
        // A day at the edge brings its month.
        c.choose(day(2026, 12, 29));
        assert_eq!(c.month, 2026 * 12 + 11);
        // Every month fits in the weeks shown, whatever day a week starts with.
        for month in 2024 * 12..2032 * 12 {
            for week in 0..7 {
                (c.month, c.week) = (month, week);
                let last = day(month / 12, month % 12 + 1, 1) + month_days(month / 12, month % 12 + 1) - 1;
                assert!(c.first() <= day(month / 12, month % 12 + 1, 1) && last < c.first() + WEEKS * 7);
                assert_eq!(weekday(c.first()), week);
            }
        }
        assert!(c.weekdays().iter().all(|w| !w.is_empty()));
    }
}
