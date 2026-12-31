//! Reads a calendar file (iCalendar) and finds the next events, repeating ones included.
use crate::{
    offers,
    online::Card,
    store::{day_number, month_days, weekday},
    system,
};
use windows::Win32::Globalization::*;

#[derive(Clone, Default, Debug)]
struct Event {
    title: String,
    /// Wall-clock start: day number and seconds into the day.
    day: i64,
    secs: i64,
    all_day: bool,
    /// None is this PC's zone, "UTC" is UTC.
    zone: Option<String>,
    length: i64,
    rule: String,
    /// Starts that were removed or moved, as written.
    except: Vec<(i64, i64)>,
    id: String,
    /// Which repeat this one replaces.
    instead_of: Option<(i64, i64)>,
    cancelled: bool,
    /// Where to join it, when it is a video meeting.
    join: Option<String>,
}

/// "20261223T193000Z" as a day number and seconds, or just a day.
fn moment(s: &str) -> Option<(i64, i64, bool)> {
    let n = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    let (y, m, d) = (n(0, 4)?, n(4, 6)?, n(6, 8)?);
    if !(1970..=9999).contains(&y) || !(1..=12).contains(&m) || !(1..=month_days(y, m)).contains(&d) {
        return None;
    }
    let day = day_number(y, m, d);
    if s.as_bytes().get(8) != Some(&b'T') {
        return Some((day, 0, true));
    }
    Some((day, n(9, 11)? * 3600 + n(11, 13)? * 60 + n(13, 15)?, false))
}

/// Year, month and day of a day number.
pub fn date(day: i64) -> (i64, i64, i64) {
    let mut y = 1970 + day / 366;
    while day_number(y + 1, 1, 1) <= day {
        y += 1;
    }
    let m = (1..=12).rev().find(|m| day_number(y, *m, 1) <= day).unwrap_or(1);
    (y, m, day - day_number(y, m, 1) + 1)
}

/// Seconds since 1970 for a wall-clock time in a zone, summer time included. Understands both
/// "Europe/Paris" and Windows' "Romance Standard Time".
pub fn instant(day: i64, secs: i64, zone: Option<&str>) -> i64 {
    if zone == Some("UTC") {
        return day * 86400 + secs;
    }
    let (y, m, d) = date(day);
    // Windows may keep this PC's clock another way than the zone's rules, without summer time for example.
    if zone.is_none()
        && let Some(t) = system::utc_of(&system::Local { year: y, month: m, day: d, hour: secs / 3600, minute: secs / 60 % 60 })
    {
        return t + secs % 60;
    }
    unsafe {
        let mut e = UErrorCode(0);
        let id: Vec<u16> = zone.unwrap_or("").encode_utf16().collect();
        let mut buf = [0u16; 128];
        let n = if zone.is_some() {
            ucal_getTimeZoneIDForWindowsID(id.as_ptr(), id.len() as i32, windows::core::s!(""), buf.as_mut_ptr(), 128, &mut e)
        } else {
            0
        };
        let id = if e.0 <= 0 && n > 0 { buf[..(n as usize).min(128)].to_vec() } else { id };
        e = UErrorCode(0);
        // An empty name means this PC's own zone.
        let (p, n) = if id.is_empty() { (std::ptr::null(), 0) } else { (id.as_ptr(), id.len() as i32) };
        let cal = ucal_open(p, n, windows::core::s!("en_US"), UCAL_GREGORIAN, &mut e);
        if e.0 > 0 || cal.is_null() {
            return day * 86400 + secs;
        }
        ucal_setDateTime(cal, y as i32, m as i32 - 1, d as i32, (secs / 3600) as i32, (secs / 60 % 60) as i32, (secs % 60) as i32, &mut e);
        ucal_set(cal, UCAL_MILLISECOND, 0);
        let ms = ucal_getMillis(cal as _, &mut e);
        ucal_close(cal);
        if e.0 > 0 { day * 86400 + secs } else { (ms / 1000.).floor() as i64 }
    }
}

fn parse(text: &str) -> Vec<Event> {
    // A line starting with a space continues the one before.
    let text = text.replace("\r\n", "\n").replace("\n ", "").replace("\n\t", "");
    let (mut out, mut now, mut inner) = (vec![], None::<Event>, 0);
    for line in text.lines() {
        // The value starts at the first colon outside quotes.
        let mut quoted = false;
        let Some(i) = line.find(|c| {
            quoted ^= c == '"';
            c == ':' && !quoted
        }) else {
            continue;
        };
        let (head, value) = (&line[..i], &line[i + 1..]);
        let mut parts = head.split(';');
        let name = parts.next().unwrap_or("").to_uppercase();
        let zone = parts.find_map(|p| p.strip_prefix("TZID=")).map(|z| z.trim_matches('"').to_string());
        let zone = if value.ends_with('Z') { Some("UTC".into()) } else { zone };
        match (name.as_str(), value) {
            ("BEGIN", "VEVENT") => now = Some(Event::default()),
            // Reminders inside an event have fields of their own.
            ("BEGIN", _) if now.is_some() => inner += 1,
            ("END", "VEVENT") => out.extend(now.take()),
            ("END", _) if now.is_some() => inner -= 1,
            _ => {}
        }
        let Some(e) = now.as_mut().filter(|_| inner == 0) else { continue };
        match name.as_str() {
            "SUMMARY" => e.title = value.replace("\\,", ",").replace("\\;", ";").replace("\\n", " ").replace("\\\\", "\\"),
            // Where it is written differs from calendar to calendar.
            "URL" | "LOCATION" | "DESCRIPTION" | "CONFERENCE" | "X-GOOGLE-CONFERENCE" | "X-MICROSOFT-SKYPETEAMSMEETINGURL" => e.join = e.join.take().or_else(|| offers::meeting(value)),
            "UID" => e.id = value.into(),
            "RRULE" => e.rule = value.to_uppercase(),
            "STATUS" => e.cancelled = value == "CANCELLED",
            "DTSTART" => {
                if let Some((d, s, all)) = moment(value) {
                    (e.day, e.secs, e.all_day, e.zone) = (d, s, all, zone);
                }
            }
            "DTEND" => {
                if let Some((d, s, _)) = moment(value) {
                    e.length = (d - e.day) * 86400 + s - e.secs;
                }
            }
            "EXDATE" => e.except.extend(value.split(',').filter_map(moment).map(|m| (m.0, m.1))),
            "RECURRENCE-ID" => e.instead_of = moment(value).map(|m| (m.0, m.1)),
            _ => {}
        }
    }
    out.retain(|e| e.day > 0);
    out
}

/// The days this event falls on from `from` to `to`.
fn days(e: &Event, from: i64, to: i64) -> Vec<i64> {
    let part = |k: &str| e.rule.split(';').find_map(|p| p.strip_prefix(k)?.strip_prefix('='));
    let Some(freq) = part("FREQ") else { return vec![e.day] };
    let every = part("INTERVAL").and_then(|v| v.parse().ok()).unwrap_or(1).max(1i64);
    let most = part("COUNT").and_then(|v| v.parse::<usize>().ok()).unwrap_or(usize::MAX);
    let last = part("UNTIL").and_then(moment).map_or(to, |m| m.0.min(to));
    // "2TU" is the second Tuesday, "-1FR" the last Friday.
    let by: Vec<(i64, i64)> = part("BYDAY")
        .unwrap_or("")
        .split(',')
        .filter_map(|d| {
            let (n, name) = d.split_at(d.len().checked_sub(2)?);
            let i = ["SU", "MO", "TU", "WE", "TH", "FR", "SA"].iter().position(|x| *x == name)?;
            Some((n.parse().unwrap_or(0), i as i64))
        })
        .collect();
    let month_days_wanted: Vec<i64> = part("BYMONTHDAY").unwrap_or("").split(',').filter_map(|d| d.parse().ok()).collect();
    let (y0, m0, d0) = date(e.day);
    let (mut out, mut n) = (vec![], 0);
    for day in e.day..=last {
        let (y, m, d) = date(day);
        let in_month = |(n, wd): (i64, i64)| {
            weekday(day) == wd && (n == 0 || n == (d - 1) / 7 + 1 || n == -((month_days(y, m) - d) / 7 + 1))
        };
        let on = match freq {
            "DAILY" => (day - e.day) % every == 0 && (by.is_empty() || by.iter().any(|b| b.1 == weekday(day))),
            "WEEKLY" => {
                let monday = |x: i64| x - (weekday(x) + 6) % 7;
                let days = if by.is_empty() { weekday(day) == weekday(e.day) } else { by.iter().any(|b| b.1 == weekday(day)) };
                days && (monday(day) - monday(e.day)) / 7 % every == 0
            }
            "MONTHLY" => {
                let right = if !by.is_empty() {
                    by.iter().any(|b| in_month(*b))
                } else if !month_days_wanted.is_empty() {
                    month_days_wanted.iter().any(|w| *w == d || *w == d - month_days(y, m) - 1)
                } else {
                    d == d0
                };
                right && ((y - y0) * 12 + m - m0) % every == 0
            }
            "YEARLY" => m == m0 && (y - y0) % every == 0 && if by.is_empty() { d == d0 } else { by.iter().any(|b| in_month(*b)) },
            _ => day == e.day,
        };
        if on {
            n += 1;
            if n > most {
                break;
            }
            if day >= from {
                out.push(day);
            }
        }
    }
    out
}

/// Starts (in seconds since 1970), all-day flags and titles of what is on now or coming up within two weeks.
pub fn upcoming(text: &str, now: i64) -> Vec<(i64, bool, String)> {
    coming(text, now).into_iter().map(|(start, all_day, title, _)| (start, all_day, title)).collect()
}
/// The same for video meetings only: when they start, their titles, and where to join.
pub fn meetings(text: &str, now: i64) -> Vec<(i64, String, String)> {
    coming(text, now).into_iter().filter(|e| !e.1).filter_map(|(start, _, title, join)| Some((start, title, join?))).collect()
}
fn coming(text: &str, now: i64) -> Vec<(i64, bool, String, Option<String>)> {
    let all = parse(text);
    let today = now / 86400;
    let mut out = vec![];
    for e in all.iter().filter(|e| !e.cancelled) {
        for day in days(e, today - 2, today + 14) {
            let moved = !e.rule.is_empty()
                && (e.except.iter().any(|x| x.0 == day)
                    || all.iter().any(|o| o.id == e.id && o.instead_of.is_some_and(|x| x.0 == day)));
            let start = instant(day, e.secs, e.zone.as_deref());
            let length = if e.all_day { e.length.max(86400) } else { e.length };
            if !moved && start + length > now && start < now + 14 * 86400 {
                out.push((start, e.all_day, e.title.clone(), e.join.clone()));
            }
        }
    }
    out.sort();
    out
}

/// What is on each day from `from` to `to`, in order: the day, the seconds into it (nothing for a whole
/// day, or when it began on a day before) and the title.
pub fn agenda(text: &str, from: i64, to: i64) -> Vec<(i64, Option<i64>, String)> {
    let all = parse(text);
    let midnights: Vec<i64> = (from..=to + 1).map(|d| instant(d, 0, None)).collect();
    let mut out = vec![];
    for e in all.iter().filter(|e| !e.cancelled) {
        let length = if e.all_day { e.length.max(86400) } else { e.length.max(1) };
        for day in days(e, from - length / 86400 - 2, to + 2) {
            let moved = !e.rule.is_empty()
                && (e.except.iter().any(|x| x.0 == day)
                    || all.iter().any(|o| o.id == e.id && o.instead_of.is_some_and(|x| x.0 == day)));
            if moved {
                continue;
            }
            if e.all_day {
                // Whole days are whole days in every zone, also when the clocks change.
                out.extend((day.max(from)..(day + (length + 86399) / 86400).min(to + 1)).map(|d| (d, None, e.title.clone())));
                continue;
            }
            let start = instant(day, e.secs, e.zone.as_deref());
            for (i, w) in midnights.windows(2).enumerate().filter(|(_, w)| start < w[1] && start + length > w[0]) {
                let secs = (start >= w[0]).then(|| {
                    // The wall clock, not the seconds passed, for days on which the clocks change.
                    let guess = start - w[0];
                    guess + (guess - (instant(from + i as i64, guess.min(86399), None) - w[0]))
                });
                out.push((from + i as i64, secs.map(|s| s.clamp(0, 86399)), e.title.clone()));
            }
        }
    }
    out.sort();
    out
}

/// What comes up, given in order.
pub fn card(all: &[(i64, bool, String)], now: i64) -> Card {
    let t = system::local();
    let midnight = instant(day_number(t.year, t.month, t.day), 0, None);
    let rows = all.iter().take(5).map(|(start, all_day, title)| {
        let day = (start - midnight).div_euclid(86400);
        let when = match day {
            i64::MIN..=0 => "Today".to_string(),
            1 => "Tomorrow".into(),
            n => ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"][weekday(day_number(t.year, t.month, t.day) + n) as usize].into(),
        };
        let at = (start - midnight).rem_euclid(86400);
        let time = system::time_of(&system::Local { hour: at / 3600, minute: at / 60 % 60, ..t });
        (title.clone(), if *all_day { when } else { format!("{when} {time}") })
    });
    let big = all.first().map_or("Nothing coming up".into(), |e| e.2.clone());
    let sub = match all.first() {
        None => "In the next two weeks".into(),
        Some(e) if e.0 <= now => "On now".into(),
        Some(e) if e.0 - now < 3600 => format!("In {} min", (e.0 - now + 59) / 60),
        Some(_) => "Next".into(),
    };
    Card { big, sub, rows: rows.collect(), ..Default::default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cal(events: &str) -> String {
        format!("BEGIN:VCALENDAR\r\n{events}END:VCALENDAR\r\n")
    }
    fn ev(fields: &str) -> String {
        format!("BEGIN:VEVENT\r\n{fields}\r\nEND:VEVENT\r\n")
    }
    fn at(s: &str) -> i64 {
        let m = moment(s).unwrap();
        m.0 * 86400 + m.1
    }

    #[test]
    fn dates_go_both_ways() {
        for d in [0, 58, 59, 365, 11_016, 11_017, 20_810, 47_541] {
            let (y, m, dd) = date(d);
            assert_eq!(day_number(y, m, dd), d);
        }
    }

    #[test]
    fn zones_and_summer_time() {
        assert_eq!(instant(moment("20260715").unwrap().0, 9 * 3600, Some("Europe/Paris")), at("20260715T070000"));
        assert_eq!(instant(moment("20261215").unwrap().0, 9 * 3600, Some("Europe/Paris")), at("20261215T080000"));
        assert_eq!(instant(moment("20261215").unwrap().0, 9 * 3600, Some("Romance Standard Time")), at("20261215T080000"));
        assert_eq!(instant(moment("20261215").unwrap().0, 9 * 3600, Some("Tokyo Standard Time")), at("20261215T000000"));
    }

    #[test]
    fn single_events() {
        let now = at("20261223T120000");
        let c = cal(&(ev("SUMMARY:Dinner\\, late\r\nDTSTART:20261223T193000Z\r\nDTEND:20261223T203000Z")
            + &ev("SUMMARY:Over\r\nDTSTART:20261223T080000Z\r\nDTEND:20261223T090000Z")
            + &ev("SUMMARY:On now\r\nDTSTART:20261223T113000Z\r\nDTEND:20261223T123000Z")
            + &ev("SUMMARY:Off\r\nSTATUS:CANCELLED\r\nDTSTART:20261224T113000Z")
            + &ev("SUMMARY:Far\r\nDTSTART:20270301T113000Z")
            + &ev("SUMMARY:A very long ti\r\n tle\r\nBEGIN:VALARM\r\nSUMMARY:Reminder\r\nEND:VALARM\r\nDTSTART;VALUE=DATE:20261225")));
        let names: Vec<_> = upcoming(&c, now).into_iter().map(|e| e.2).collect();
        assert_eq!(names, ["On now", "Dinner, late", "A very long title"]);
    }

    #[test]
    fn video_meetings() {
        let c = cal(&(ev("SUMMARY:Standup\r\nDTSTART:20261224T090000Z\r\nDESCRIPTION:Hi\\nJoin: https://us02web.zoom.us/j/81\r\n 23?pwd=a\\nBye\r\nRRULE:FREQ=DAILY;COUNT=2")
            + &ev("SUMMARY:Lunch\r\nDTSTART:20261224T120000Z\r\nLOCATION:Cafe https://example.com/menu")
            + &ev("SUMMARY:Call\r\nDTSTART:20261224T150000Z\r\nX-GOOGLE-CONFERENCE:https://meet.google.com/abc-defg-hij")));
        let got: Vec<_> = meetings(&c, at("20261224T000000")).into_iter().map(|(t, title, l)| ((t - at("20261224T000000")) / 3600, title, l)).collect();
        let zoom = "https://us02web.zoom.us/j/8123?pwd=a";
        assert_eq!(got, [(9, "Standup".into(), zoom.into()), (15, "Call".into(), "https://meet.google.com/abc-defg-hij".into()), (33, "Standup".into(), zoom.to_string())]);
    }

    #[test]
    fn repeats() {
        let list = |rule: &str, from: &str, start: &str| {
            let e = parse(&cal(&ev(&format!("SUMMARY:x\r\nDTSTART:{start}T100000Z\r\nRRULE:{rule}")))).remove(0);
            let f = moment(from).unwrap().0;
            days(&e, f, f + 30).into_iter().map(|d| date(d).2).collect::<Vec<_>>()
        };
        assert_eq!(list("FREQ=WEEKLY;BYDAY=MO,WE;UNTIL=20261231T000000Z", "20261220", "20261201"), [21, 23, 28, 30]);
        assert_eq!(list("FREQ=WEEKLY;INTERVAL=2", "20261220", "20261209"), [23, 6]);
        assert_eq!(list("FREQ=DAILY;COUNT=3", "20261220", "20261219"), [20, 21]);
        assert_eq!(list("FREQ=MONTHLY;BYDAY=-1FR", "20261220", "20260130"), [25]);
        assert_eq!(list("FREQ=MONTHLY", "20261220", "20260131"), [31]);
        assert_eq!(list("FREQ=YEARLY", "20261220", "20001224"), [24]);
    }

    #[test]
    fn moved_and_removed_repeats() {
        let c = cal(&(ev("UID:1\r\nSUMMARY:Gym\r\nDTSTART:20261221T100000Z\r\nDTEND:20261221T110000Z\r\nRRULE:FREQ=DAILY;COUNT=5\r\nEXDATE:20261224T100000Z")
            + &ev("UID:1\r\nSUMMARY:Gym later\r\nRECURRENCE-ID:20261225T100000Z\r\nDTSTART:20261225T180000Z")));
        let got: Vec<_> = upcoming(&c, at("20261223T000000")).into_iter().map(|e| (e.0 - at("20261223T000000"), e.2)).collect();
        assert_eq!(got, [(36000, "Gym".to_string()), (2 * 86400 + 64800, "Gym later".into())]);
    }

    #[test]
    fn days_of_a_month() {
        let day = |s: &str| moment(s).unwrap().0;
        let c = cal(&(ev("SUMMARY:Dinner\r\nDTSTART:20261224T193000\r\nDTEND:20261224T213000")
            + &ev("SUMMARY:Party\r\nDTSTART:20261231T220000\r\nDTEND:20270101T020000")
            + &ev("SUMMARY:Trip\r\nDTSTART;VALUE=DATE:20261225\r\nDTEND;VALUE=DATE:20261228")
            + &ev("SUMMARY:Gym\r\nDTSTART:20261201T070000\r\nDTEND:20261201T080000\r\nRRULE:FREQ=WEEKLY;UNTIL=20261216T000000Z")
            + &ev("SUMMARY:Later\r\nDTSTART:20270301T100000")));
        let got: Vec<_> = agenda(&c, day("20261129"), day("20270109")).into_iter().map(|(d, s, t)| (date(d).1 * 100 + date(d).2, s.map(|s| s / 60), t)).collect();
        let want = [(1201, Some(420), "Gym"), (1208, Some(420), "Gym"), (1215, Some(420), "Gym"), (1224, Some(1170), "Dinner"), (1225, None, "Trip"), (1226, None, "Trip"), (1227, None, "Trip"), (1231, Some(1320), "Party"), (101, None, "Party")];
        assert_eq!(got, want.map(|(d, s, t)| (d, s, t.to_string())));
        // Cut to what is shown.
        assert_eq!(agenda(&c, day("20261226"), day("20261226")).len(), 1);
    }

    #[test]
    fn odd_files() {
        assert_eq!(card(&upcoming(&cal(""), 0), 0).big, "Nothing coming up");
        for bad in ["DTSTART:garbage", "DTSTART:20261399", "SUMMARY", "RRULE:FREQ=\r\nDTSTART:20261223", "DTSTART;TZID=\"No/Where\":20261224T100000"] {
            upcoming(&cal(&ev(bad)), at("20261223T000000"));
        }
    }
}
