//! Beside the month: what is on that day, the form for an event, and the list of calendars.
use super::*;
use crate::{
    events::{self, Event, Source},
    ics,
};

pub(super) const WIDE: f32 = 324.;
const ROW: f32 = 46.;
/// Where the rows below the title begin.
const HEAD: f32 = 58.;

/// What the right half shows.
#[derive(Default)]
pub(super) enum Side {
    #[default]
    Day,
    Form(Draft),
    Places,
}
impl Side {
    fn number(&self) -> f32 {
        match self {
            Side::Places => -1.,
            Side::Day => 0.,
            Side::Form(_) => 1.,
        }
    }
}

/// What a click there does.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Do {
    New,
    /// One of that day's events.
    Open(usize),
    Back,
    Title,
    AllDay,
    Step(Part, i64),
    Save,
    Delete,
    Places,
    Show(Source),
}
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Part {
    Day,
    Start,
    Long,
    Remind,
}

/// An event being written.
#[derive(Default)]
pub(super) struct Draft {
    was: Option<Event>,
    line: Line,
    all_day: bool,
    day: i64,
    /// Minutes into the day, and how long it takes; whole days count in days.
    start: i64,
    long: i64,
    days: i64,
    remind: Option<i64>,
    problem: String,
    busy: bool,
    /// Deleting asks for a second click.
    sure: bool,
}

const LONG: [i64; 12] = [15, 30, 45, 60, 90, 120, 180, 240, 360, 480, 720, 1440];
const NEVER: i64 = i64::MIN;
const REMIND: [i64; 9] = [NEVER, 0, 5, 10, 15, 30, 60, 120, 1440];
/// For whole days: that morning at nine, or the morning before.
const REMIND_DAY: [i64; 3] = [NEVER, -540, 900];

/// The next one in a list from any value, also one that isn't in it.
fn next(list: &[i64], now: i64, by: i64) -> i64 {
    let found = if by > 0 { list.iter().find(|v| **v > now) } else { list.iter().rev().find(|v| **v < now) };
    found.copied().unwrap_or(now)
}
fn length(min: i64) -> String {
    match (min / 60, min % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}
fn reminder(r: Option<i64>, all_day: bool) -> String {
    match r {
        None => "Never".into(),
        Some(-540) if all_day => "That morning".into(),
        Some(900) if all_day => "The day before".into(),
        Some(0) => "When it starts".into(),
        Some(1440) => "1 day before".into(),
        Some(m) if m < 0 => "That day".into(),
        Some(m) => format!("{} before", length(m)),
    }
}
/// Each calendar has its own colour.
pub(super) fn colour(s: Source) -> Rgb {
    match s {
        Source::Pc => [1.0, 0.52, 0.66],
        Source::Link => [0.40, 0.66, 1.0],
    }
}

impl Draft {
    fn new(day: i64, today: i64, hour: i64) -> Self {
        let start = if day == today { ((hour + 1) * 60).min(23 * 60) } else { 9 * 60 };
        Self { day, start, long: 60, days: 1, remind: Some(10), ..Default::default() }
    }
    fn of(e: &Event) -> Self {
        let (day, secs) = if e.all_day { (e.start.div_euclid(86400), 9 * 3600) } else { events::here(e.start) };
        Self {
            line: Line::new(&e.title),
            all_day: e.all_day,
            day,
            start: secs / 60,
            long: if e.all_day { 60 } else { (e.end - e.start) / 60 },
            days: if e.all_day { ((e.end - e.start) / 86400).max(1) } else { 1 },
            remind: e.remind,
            was: Some(e.clone()),
            ..Default::default()
        }
    }
    /// An unfinished new one is still there after a click elsewhere.
    fn worth_keeping(&self) -> bool {
        self.was.is_none() && !self.line.string().trim().is_empty()
    }
    fn step(&mut self, p: Part, by: i64) {
        match p {
            Part::Day => self.day += by,
            Part::Start => {
                let part = self.start % 15;
                self.start = (self.start - part + if by < 0 && part != 0 { 0 } else { by * 15 }).rem_euclid(1440);
            }
            Part::Long if self.all_day => self.days = (self.days + by).clamp(1, 366),
            Part::Long => self.long = next(&LONG, self.long, by),
            Part::Remind => {
                let to = next(if self.all_day { &REMIND_DAY } else { &REMIND }, self.remind.unwrap_or(NEVER), by);
                self.remind = (to != NEVER).then_some(to);
            }
        }
    }
    fn whole_day(&mut self) {
        self.all_day = !self.all_day;
        self.remind = self.remind.map(|_| if self.all_day { -540 } else { 10 });
    }
    fn event(&self) -> Event {
        let was = self.was.clone().unwrap_or_default();
        let (start, long) = if self.all_day {
            (self.day * 86400, self.days * 86400)
        } else if self.was.is_some() && !was.all_day && events::here(was.start) == (self.day, self.start * 60) {
            // Untouched it stays exactly where it was.
            (was.start, if (was.end - was.start) / 60 == self.long { was.end - was.start } else { self.long * 60 })
        } else {
            (ics::instant(self.day, self.start * 60, None), self.long * 60)
        };
        Event { title: self.line.string().trim().into(), start, end: start + long, all_day: self.all_day, remind: self.remind, ..was }
    }
}

impl Bar {
    pub(super) fn writing(&self) -> bool {
        self.pop == Some(Pop::Month) && !self.listing && matches!(self.side, Side::Form(_))
    }
    /// Opened anew, only a new event that wasn't finished is still there.
    pub(super) fn open_side(&mut self) {
        self.side_down = 0.;
        if !matches!(&self.side, Side::Form(d) if d.worth_keeping()) {
            self.side = Side::Day;
        }
    }
    pub(super) fn on_side(&self) -> bool {
        self.pop == Some(Pop::Month) && !self.listing && self.mouse.is_some_and(|m| m.1 < TOP && m.0 >= self.width - SIDE - WIDE)
    }
    pub(super) fn wheel_side(&mut self, by: f32) {
        match (&mut self.side, &self.over) {
            (Side::Form(d), Some((Hit::Cal(Do::Step(p, _)), _))) if !d.busy => d.step(*p, if by > 0. { 1 } else { -1 }),
            (Side::Day, _) => {
                let room = self.month_height() - HEAD - 44.;
                let most = (self.calendar.on_chosen().len() as f32 * ROW - room).max(0.);
                self.side_down = (self.side_down - by * ROW).clamp(0., most);
            }
            _ => {}
        }
    }
    pub(super) fn type_side(&mut self, t: Typed) {
        let Side::Form(d) = &mut self.side else { return };
        match t {
            Typed::Key(Key::Escape) => self.cal(Do::Back),
            Typed::Key(Key::Enter) => self.cal(Do::Save),
            // What is being saved can't change any more.
            _ if d.busy => {}
            Typed::Key(k) => d.line.key(k, 200),
            Typed::Paste => {
                for c in system::clipboard().unwrap_or_default().chars().filter(|c| !c.is_control()).take(200) {
                    d.line.key(Key::Char(c), 200);
                }
            }
        }
    }
    /// How saving or deleting went.
    pub(super) fn kept(&mut self, done: std::result::Result<(), String>) {
        if let Side::Form(d) = &mut self.side
            && d.busy
        {
            match done {
                Ok(()) => {
                    let day = d.day;
                    self.calendar.choose(day);
                    self.cal(Do::Back);
                }
                Err(e) => (d.busy, d.problem) = (false, e),
            }
        }
        self.look_month();
    }
    fn write(&mut self, d: Draft) {
        self.side = Side::Form(d);
        self.take_keys();
    }

    pub(super) fn cal(&mut self, what: Do) {
        if let Side::Form(d) = &mut self.side {
            d.sure &= what == Do::Delete;
            // While it is being saved nothing may change under it.
            if d.busy && !matches!(what, Do::Back | Do::Title) {
                return;
            }
            d.problem.clear();
        }
        match (what, &mut self.side) {
            (Do::New, _) => {
                let c = &self.calendar;
                self.write(Draft::new(c.chosen, c.today, system::local().hour));
            }
            (Do::Open(i), _) => {
                let Some(e) = self.calendar.on_chosen().get(i).and_then(|e| e.whole.clone()) else { return };
                self.write(Draft::of(&e));
            }
            (Do::Back, _) => {
                self.side = Side::Day;
                self.give_keys_back();
            }
            (Do::Title, Side::Form(_)) => self.take_keys(),
            (Do::AllDay, Side::Form(d)) => d.whole_day(),
            (Do::Step(p, by), Side::Form(d)) => {
                d.step(p, by);
                let day = d.day;
                if p == Part::Day {
                    self.show_day(day);
                }
            }
            (Do::Save, Side::Form(d)) => {
                if d.line.string().trim().is_empty() {
                    d.problem = "Give it a name first".into();
                    return;
                }
                d.busy = self.jobs.send(Job::Keep(Box::new(d.event()), true)).is_ok();
            }
            (Do::Delete, Side::Form(d)) => {
                if !std::mem::replace(&mut d.sure, true) {
                    return;
                }
                if let Some(e) = d.was.clone() {
                    d.busy = self.jobs.send(Job::Keep(Box::new(e), false)).is_ok();
                }
            }
            (Do::Places, _) => {
                self.side = Side::Places;
                self.give_keys_back();
            }
            (Do::Show(s), _) => {
                if let Some(p) = self.calendar.places.iter_mut().find(|p| p.source == s) {
                    p.shown = !p.shown;
                    events::show(s, p.shown);
                }
                self.look_month();
            }
            _ => {}
        }
    }
    /// Another day; the event being written moves there too.
    pub(super) fn show_day(&mut self, day: i64) {
        let month = self.calendar.month;
        self.calendar.choose(day);
        self.side_down = 0.;
        match &mut self.side {
            Side::Form(d) if !d.busy => d.day = day,
            Side::Places => self.side = Side::Day,
            _ => {}
        }
        if self.calendar.month != month {
            self.look_month();
        }
    }

    // ---- Drawing ----

    pub(super) fn draw_side(&self, r: &Renderer, at: Rect, a: f32, add: &dyn Fn(Rect, Hit)) {
        r.round(Rect::new(at.x, at.y + 16., 1., at.h - 32.), 0.5, WHITE, a * 0.1);
        // Each comes in from the side it lies on.
        let to = self.side.number();
        let off = (to - self.motion.ease(name("side"), to, to, 13.)).clamp(-1., 1.);
        let at = Rect::new(at.x + 16. + off * 34., at.y, at.w - 32., at.h);
        let a = a * (1. - off.abs()).powi(2);
        match &self.side {
            Side::Day => self.draw_day(r, at, a, add),
            Side::Form(d) => self.draw_form(r, at, a, d, add),
            Side::Places => self.draw_places(r, at, a, add),
        }
    }
    /// A round button with a symbol.
    #[allow(clippy::too_many_arguments)]
    fn knob(&self, r: &Renderer, b: Rect, icon: &str, what: Do, fill: Option<Rgb>, a: f32, add: &dyn Fn(Rect, Hit)) {
        let h = Hit::Cal(what);
        let hot = self.hot(&h);
        match fill {
            Some(c) => r.round(b, b.h / 2., mix(c, WHITE, 0.2 * hot), a),
            None => r.round(b, b.h / 2., WHITE, a * (0.05 + 0.1 * hot)),
        }
        r.squish(b, self.squeeze(&h) * 0.78);
        r.text(icon, Font::Icon, Center, b, fill.map_or(WHITE, ink), a * 0.95);
        r.unsquish();
        add(b, h);
    }
    #[allow(clippy::too_many_arguments)]
    fn button(&self, r: &Renderer, b: Rect, text: &str, what: Do, fill: Option<Rgb>, a: f32, add: &dyn Fn(Rect, Hit)) {
        let h = Hit::Cal(what);
        let hot = self.hot(&h);
        r.squish(b, self.squeeze(&h));
        match fill {
            Some(c) => r.round(b, b.h / 2., mix(c, WHITE, 0.2 * hot), a),
            None => r.round(b, b.h / 2., WHITE, a * (0.1 + 0.1 * hot)),
        }
        r.text(text, Font::Small, Center, b, fill.map_or(WHITE, ink), a);
        r.unsquish();
        add(b, h);
    }
    #[allow(clippy::too_many_arguments)]
    fn toggle_switch(&self, r: &Renderer, b: Rect, on: bool, what: Do, c: Rgb, a: f32, add: &dyn Fn(Rect, Hit)) {
        let k = self.motion.ease(name(("switch", what)), on as u8 as f32, on as u8 as f32, 18.);
        let s = Rect::new(b.x + b.w - 34., b.y + b.h / 2. - 9., 33., 18.);
        r.round(s, 9., WHITE, 0.2 * (1. - k) * a);
        r.round(s, 9., c, k * a);
        r.round(Rect::new(s.x + 3. + 15. * k, s.y + 3., 12., 12.), 6., WHITE, a);
        add(b, Hit::Cal(what));
    }
    fn back(&self, r: &Renderer, at: Rect, title: &str, a: f32, add: &dyn Fn(Rect, Hit)) {
        let b = Rect::new(at.x - 4., at.y + 14., 32., 32.);
        let h = Hit::Cal(Do::Back);
        r.round(b, 16., WHITE, a * 0.13 * self.hot(&h));
        r.squish(b, self.squeeze(&h) * 0.8);
        r.text("\u{E76B}", Font::Icon, Center, b, WHITE, a * 0.9);
        r.unsquish();
        r.text(title, Font::Title, Left, Rect::new(at.x + 34., at.y + 13., 190., 34.), WHITE, a);
        add(Rect { w: 170., ..b }, h);
    }

    fn draw_day(&self, r: &Renderer, at: Rect, a: f32, add: &dyn Fn(Rect, Hit)) {
        let c = &self.calendar;
        let on = c.on_chosen();
        r.text(&c.chosen_name(), Font::Title, Left, Rect::new(at.x, at.y + 13., at.w - 78., 34.), WHITE, a);
        self.knob(r, Rect::new(at.x + at.w - 70., at.y + 14., 32., 32.), "\u{E713}", Do::Places, None, a, add);
        self.knob(r, Rect::new(at.x + at.w - 32., at.y + 14., 32., 32.), "\u{E710}", Do::New, Some(self.accent), a, add);

        let bad = c.places.iter().find(|p| p.shown && p.problem.is_some());
        let note = match bad {
            Some(p) => Some((format!("{}: {}", p.source.name(), p.problem.as_deref().unwrap_or("")), ALERT)),
            None if c.link == Link::On && !c.places.iter().any(|p| p.source == Source::Link && p.on) => Some(("Show your Google or Outlook calendar too".into(), self.accent)),
            None => None,
        };
        let list = Rect::new(at.x - 8., at.y + HEAD, at.w + 16., at.h - HEAD - if note.is_some() { 44. } else { 10. });
        if let Some((text, ink)) = note {
            let b = Rect::new(at.x, at.y + at.h - 42., at.w, 34.);
            let hot = self.hot(&Hit::Cal(Do::Places));
            r.text(&text, Font::Small, Left, b, mix(ink, WHITE, 0.35 * hot), a);
            add(b, Hit::Cal(Do::Places));
        }
        if on.is_empty() {
            let mid = list.y + list.h / 2.;
            r.text("\u{E787}", Font::Icon, Center, Rect::new(at.x, mid - 58., at.w, 34.), WHITE, a * 0.3);
            let text = if c.link == Link::Asking { "Looking\u{2026}" } else { "Nothing planned" };
            r.text(text, Font::Body, Center, Rect::new(at.x, mid - 26., at.w, 24.), WHITE, a * 0.6);
            return;
        }
        let down = self.motion.ease(name("side down"), self.side_down, self.side_down, 18.);
        r.clip(list);
        for (i, e) in on.iter().enumerate() {
            let b = Rect::new(list.x, list.y + i as f32 * ROW - down, list.w, ROW - 2.);
            if b.y + b.h < list.y || b.y > list.y + list.h {
                continue;
            }
            let h = Hit::Cal(Do::Open(i));
            let hot = self.hot(&h);
            let can = e.whole.is_some();
            if can {
                r.round(b, 11., WHITE, a * 0.09 * hot);
                let top = b.y.max(list.y);
                add(Rect::new(b.x, top, b.w, (b.y + b.h).min(list.y + list.h) - top), h);
            }
            r.round(Rect::new(at.x, b.y + 7., 3., b.h - 14.), 1.5, colour(e.source), a);
            let title = if e.title.is_empty() { "No title" } else { &e.title };
            r.text(title, Font::Body, Left, Rect::new(at.x + 12., b.y + 3., at.w - 40., 21.), WHITE, a * 0.97);
            r.text(&e.when, Font::Small, Left, Rect::new(at.x + 12., b.y + 22., at.w - 40., 18.), WHITE, a * 0.55);
            let icon = if can { "\u{E70F}" } else { "\u{E72E}" };
            let spot = Rect::new(at.x + at.w - 24., b.y, 24., b.h);
            r.squish(spot, 0.75);
            r.text(icon, Font::Icon, Center, spot, WHITE, a * if can { 0.75 * hot } else { 0.3 });
            r.unsquish();
        }
        r.unclip();
    }

    fn draw_form(&self, r: &Renderer, at: Rect, a: f32, d: &Draft, add: &dyn Fn(Rect, Hit)) {
        self.back(r, at, if d.was.is_some() { "Change event" } else { "New event" }, a, add);
        let field = Rect::new(at.x, at.y + 56., at.w, 38.);
        let h = Hit::Cal(Do::Title);
        r.round(field, 11., WHITE, a * (0.08 + 0.04 * self.hot(&h)));
        r.outline(field, 11., self.accent, a * 0.8, 1.5);
        let inner = Rect::new(field.x + 12., field.y, field.w - 24., field.h);
        if d.line.string().is_empty() {
            r.text("|", Font::Body, Left, Rect { x: inner.x - 2., ..inner }, WHITE, a * 0.8);
            r.text("What's happening?", Font::Body, Left, Rect { x: inner.x + 4., ..inner }, WHITE, a * 0.45);
        } else {
            let s = d.line.with_caret();
            let skip = s.chars().count().saturating_sub(36);
            r.text(&s.chars().skip(skip).collect::<String>(), Font::Body, Left, inner, WHITE, a);
        }
        add(field, h);

        let mut y = field.y + 44.;
        let label = |text: &str, y: f32| r.text(text, Font::Body, Left, Rect::new(at.x + 2., y, 120., 34.), WHITE, a * 0.75);
        label("All day", y);
        self.toggle_switch(r, Rect::new(at.x, y, at.w, 34.), d.all_day, Do::AllDay, self.accent, a, add);
        y += 34.;
        let day = if d.day == self.calendar.today {
            "Today".into()
        } else {
            let (y, m, n) = ics::date(d.day);
            system::date_as(y, m, n, "ddd d MMM")
        };
        let mut rows = vec![("Day", day, Part::Day)];
        if !d.all_day {
            rows.push(("Starts", events::clock(d.start * 60), Part::Start));
        }
        let long = match d.days {
            _ if !d.all_day => length(d.long),
            1 => "1 day".into(),
            n => format!("{n} days"),
        };
        rows.push(("Lasts", long, Part::Long));
        rows.push(("Remind me", reminder(d.remind, d.all_day), Part::Remind));
        for (text, value, part) in rows {
            label(text, y);
            let icons = if part == Part::Day { ["\u{E76B}", "\u{E76C}"] } else { ["\u{E738}", "\u{E710}"] };
            self.knob(r, Rect::new(at.x + at.w - 172., y + 4., 26., 26.), icons[0], Do::Step(part, -1), None, a, add);
            r.text(&value, Font::Body, Center, Rect::new(at.x + at.w - 146., y, 120., 34.), WHITE, a);
            self.knob(r, Rect::new(at.x + at.w - 26., y + 4., 26., 26.), icons[1], Do::Step(part, 1), None, a, add);
            y += 34.;
        }
        let foot = at.y + at.h - 43.;
        let save = if d.busy { "Saving\u{2026}" } else { "Save" };
        self.button(r, Rect::new(at.x + at.w - 88., foot, 88., 32.), save, Do::Save, Some(self.accent), a * if d.busy { 0.6 } else { 1. }, add);
        if !d.problem.is_empty() {
            r.text(&d.problem, Font::Small, Left, Rect::new(at.x + 2., foot, at.w - 100., 32.), ALERT, a);
        } else if d.was.is_some() {
            let b = Rect::new(at.x, foot, if d.sure { 124. } else { 76. }, 32.);
            self.button(r, b, if d.sure { "Yes, delete it" } else { "Delete" }, Do::Delete, d.sure.then_some(ALERT), a, add);
        }
    }

    fn draw_places(&self, r: &Renderer, at: Rect, a: f32, add: &dyn Fn(Rect, Hit)) {
        self.back(r, at, "Calendars", a, add);
        for (i, p) in self.calendar.places.iter().enumerate() {
            let s = p.source;
            let b = Rect::new(at.x, at.y + HEAD + 2. + i as f32 * 60., at.w, 54.);
            r.round(b, 13., WHITE, a * 0.05);
            r.round(Rect::new(b.x + 13., b.y + 22., 10., 10.), 5., colour(s), a * if p.shown { 1. } else { 0.35 });
            r.text(s.name(), Font::Time, Left, Rect::new(b.x + 34., b.y + 6., 150., 22.), WHITE, a);
            let bad = p.problem.as_deref().filter(|_| p.shown);
            let sub = bad.unwrap_or(match s {
                Source::Pc => "Your own events, only here",
                Source::Link if p.on => "Can only be read",
                Source::Link => "Google, Outlook, to read only",
            });
            if p.on {
                self.toggle_switch(r, Rect::new(b.x + b.w - 60., b.y + 8., 48., 38.), p.shown, Do::Show(s), colour(s), a, add);
            } else {
                let (button, hot) = (Rect::new(b.x + b.w - 74., b.y + 13., 64., 28.), self.hot(&Hit::Connect));
                r.round(button, 14., mix(self.accent, WHITE, 0.2 * hot), a);
                r.text("Add", Font::Small, Center, button, ink(self.accent), a);
                add(button, Hit::Connect);
            }
            r.text(sub, Font::Small, Left, Rect::new(b.x + 34., b.y + 27., 184., 20.), if bad.is_some() { ALERT } else { WHITE }, a * if bad.is_some() { 1. } else { 0.55 });
        }
    }
}

#[cfg(test)]
impl Bar {
    /// The states of the right half, for pictures.
    pub(super) fn pose(&mut self, file: &str) {
        let today = self.calendar.today;
        self.side = match file {
            "month-new" => Side::Form(Draft { line: Line::new("Dinner with Sam"), start: 19 * 60 + 30, ..Draft::new(today, today, 13) }),
            "month-change" => Side::Form(Draft { line: Line::new("Trip"), all_day: true, days: 3, remind: Some(-540), was: Some(Event::default()), sure: true, ..Draft::new(today + 2, today, 13) }),
            "month-places" => Side::Places,
            _ => Side::Day,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar() -> (Bar, mpsc::Receiver<Job>) {
        let (jobs, asked) = mpsc::channel();
        let mut b = new_bar(HWND::default(), HWND::default(), false, PathBuf::new(), jobs);
        b.press(Hit::Clock, (0., 0.));
        (b, asked)
    }
    fn sent(asked: &mpsc::Receiver<Job>) -> Option<(Event, bool)> {
        asked.try_iter().find_map(|j| if let Job::Keep(e, keep) = j { Some((*e, keep)) } else { None })
    }
    fn write(b: &mut Bar, s: &str) {
        s.chars().for_each(|c| b.input(In::Type(Typed::Key(Key::Char(c)))));
    }

    #[test]
    fn writes_changes_and_deletes() {
        let (mut b, asked) = bar();
        let today = b.calendar.today;
        b.press(Hit::Day(today + 3), (0., 0.));
        b.press(Hit::Cal(Do::New), (0., 0.));
        assert!(b.writing());
        // Nothing is saved without a name.
        b.cal(Do::Save);
        assert!(sent(&asked).is_none() && matches!(&b.side, Side::Form(d) if !d.problem.is_empty()));
        write(&mut b, "Gym ");
        b.cal(Do::Step(Part::Start, -1));
        b.cal(Do::Step(Part::Long, 1));
        b.cal(Do::Step(Part::Remind, -1));
        // Another day in the month moves it there.
        b.press(Hit::Day(today + 4), (0., 0.));
        b.input(In::Type(Typed::Key(Key::Enter)));
        let (e, keep) = sent(&asked).unwrap();
        assert!(keep && e.id.is_empty() && e.title == "Gym" && events::here(e.start) == (today + 4, 8 * 3600 + 45 * 60) && e.end - e.start == 90 * 60 && e.remind == Some(5));
        // A second Enter doesn't save it twice.
        b.cal(Do::Save);
        assert!(sent(&asked).is_none());
        b.news(News::Kept(Err("No internet connection".into())));
        assert!(b.writing());
        b.cal(Do::Save);
        b.news(News::Kept(Ok(())));
        assert!(matches!(b.side, Side::Day) && b.calendar.chosen == today + 4);

        let e = Event { id: "x".into(), ..e };
        b.calendar.events.insert(today + 4, vec![calendar::Event { whole: Some(e.clone()), ..Default::default() }]);
        let _ = sent(&asked);
        b.cal(Do::Open(0));
        b.cal(Do::Delete);
        // Any other click takes back the first one.
        b.cal(Do::Title);
        b.cal(Do::Delete);
        assert!(sent(&asked).is_none());
        b.cal(Do::Delete);
        assert_eq!(sent(&asked), Some((e, false)));
        // What comes from a private link opens no form.
        b.side = Side::Day;
        b.calendar.events.insert(today + 4, vec![calendar::Event::default()]);
        b.cal(Do::Open(0));
        assert!(matches!(b.side, Side::Day));
    }

    #[test]
    fn an_unfinished_event_is_still_there() {
        let (mut b, _asked) = bar();
        b.cal(Do::New);
        write(&mut b, "Call");
        b.press(Hit::Clock, (0., 0.));
        assert_eq!(b.pop, None);
        b.press(Hit::Clock, (0., 0.));
        assert!(matches!(&b.side, Side::Form(d) if d.line.string() == "Call"));
        b.input(In::Type(Typed::Key(Key::Escape)));
        b.press(Hit::Clock, (0., 0.));
        b.press(Hit::Clock, (0., 0.));
        assert!(matches!(b.side, Side::Day));
    }

    #[test]
    fn untouched_events_stay_as_they_are() {
        let start = ics::instant(20_813, 9 * 3600 + 20 * 60, None) + 30;
        let e = Event { id: "x".into(), title: "A".into(), start, end: start + 1501, remind: Some(20), ..Default::default() };
        assert_eq!(Draft::of(&e).event(), e);
        let day = Event { start: 20_813 * 86400, end: 20_815 * 86400, all_day: true, remind: None, ..e.clone() };
        assert_eq!(Draft::of(&day).event(), day);
        // Steps land on quarters, from both sides.
        let mut d = Draft::of(&e);
        d.step(Part::Start, 1);
        assert_eq!(d.start, 9 * 60 + 30);
        d = Draft::of(&e);
        d.step(Part::Start, -1);
        assert_eq!(d.start, 9 * 60 + 15);
        d.step(Part::Remind, -1);
        assert_eq!(d.remind, Some(15));
        d.step(Part::Remind, 1);
        assert_eq!(d.remind, Some(30));
        d.step(Part::Long, -1);
        assert_eq!(d.long, 15);
        d.start = 23 * 60 + 45;
        d.step(Part::Start, 1);
        assert_eq!(d.start, 0);
    }
}
