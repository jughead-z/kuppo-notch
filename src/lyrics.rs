//! The words of the song that plays, line by line. They come from lrclib.net, which is asked with the song's
//! title, artist and length, and only once the user switched this on. Nothing is written to the disk.
use crate::{Event, Tx, online, system};
use serde_json::Value;
use std::collections::HashMap;

const SETTING: &str = "Lyrics";
pub fn wanted() -> bool {
    system::text_setting(SETTING).as_deref() == Some("on")
}
pub fn set_wanted(on: bool) {
    system::set_text_setting(SETTING, if on { "on" } else { "off" });
}

#[derive(Clone, PartialEq, Debug)]
pub struct Line {
    pub at: f64,
    /// Empty while only the instruments play.
    pub text: String,
}
#[derive(Clone, PartialEq, Debug, Default)]
pub enum Song {
    #[default]
    Off,
    Looking,
    Nothing,
    Words(Vec<Line>),
}
/// The song they belong to.
pub type Key = (String, String);

#[derive(Default)]
pub struct Lyrics {
    pub found: Song,
    song: Option<Key>,
    /// Songs of this session, so that playing one again asks nobody.
    known: HashMap<Key, Song>,
}
impl Lyrics {
    /// Called whenever the player says something. Asks at most once per song.
    pub fn follow(&mut self, on: bool, song: Option<(&str, &str, f64)>, tx: Option<&Tx>) {
        let Some((title, artist, length)) = song.filter(|_| on) else {
            (self.song, self.found) = (None, Song::Off);
            return;
        };
        let key = (title.to_string(), artist.to_string());
        if self.song.as_ref() == Some(&key) || title.is_empty() {
            return;
        }
        // Players often name the song a moment before its length.
        if length < 1. {
            (self.song, self.found) = (None, Song::Looking);
            return;
        }
        self.song = Some(key.clone());
        self.found = self.known.get(&key).cloned().unwrap_or(Song::Looking);
        if self.found == Song::Looking && let Some(tx) = tx.cloned() {
            std::thread::spawn(move || {
                let found = find(&key.0, &key.1, length);
                tx.send(Event::Lyrics(key, found));
            });
        }
    }
    /// Nothing means there was no connection: next time it is tried again.
    pub fn came(&mut self, key: Key, found: Option<Song>) {
        if self.song.as_ref() == Some(&key) {
            self.found = found.clone().unwrap_or(Song::Nothing);
        }
        if let Some(f) = found {
            if self.known.len() > 50 {
                self.known.clear();
            }
            self.known.insert(key, f);
        }
    }
    /// The line being sung, and how much of it is over, 0 to 1.
    pub fn now(&self, position: f64) -> Option<(usize, &Line, f32)> {
        let Song::Words(lines) = &self.found else { return None };
        // A little early, as reading takes a moment.
        let position = position + 0.15;
        let i = lines.iter().rposition(|l| l.at <= position)?;
        let ends = lines.get(i + 1).map_or(lines[i].at + 6., |n| n.at);
        Some((i, &lines[i], ((position - lines[i].at) / (ends - lines[i].at).max(0.1)).clamp(0., 1.) as f32))
    }
}

/// Lines like "[01:02.34] words". One can carry several times.
fn parse(s: &str) -> Vec<Line> {
    let mut all = vec![];
    for line in s.lines() {
        let (mut rest, mut times) = (line.trim(), vec![]);
        while let Some((time, after)) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
            let Some((m, s)) = time.split_once(':') else { break };
            let (Ok(m), Ok(s)) = (m.parse::<u32>(), s.parse::<f64>()) else { break };
            times.push(m as f64 * 60. + s);
            rest = after.trim();
        }
        let text: String = rest.chars().filter(|c| !c.is_control()).take(200).collect();
        all.extend(times.into_iter().map(|at| Line { at, text: text.clone() }));
    }
    all.sort_by(|a, b| a.at.total_cmp(&b.at));
    all
}

/// Titles on video sites carry more than the song's name.
fn clean(title: &str) -> String {
    const EXTRA: [&str; 12] = ["official", "video", "lyric", "audio", "visualizer", "remaster", " hd", "4k", "(hq", "[hq", "[mv", "(mv"];
    let mut t = title.to_string();
    for (open, close) in [('(', ')'), ('[', ']')] {
        let mut from = 0;
        while let Some(a) = t[from..].find(open).map(|a| a + from) {
            let Some(b) = t[a..].find(close).map(|b| b + a) else { break };
            let inside = t[a..=b].to_lowercase();
            if EXTRA.iter().any(|e| inside.contains(e)) {
                t.replace_range(a..=b, "");
            } else {
                from = b + 1;
            }
        }
    }
    t.split('|').next().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ")
}
fn words(v: &Value) -> Option<Song> {
    let lines = parse(v["syncedLyrics"].as_str()?);
    (!lines.is_empty()).then_some(Song::Words(lines))
}
/// The first one with times that is as long as what plays; otherwise the words would run away from the song.
fn best(all: &Value, length: f64) -> Option<Song> {
    all.as_array()?.iter().filter(|v| v["duration"].as_f64().is_some_and(|d| (d - length).abs() <= 3.)).find_map(words)
}
/// Nothing when the site couldn't be reached.
fn find(title: &str, artist: &str, length: f64) -> Option<Song> {
    // Browsers put " - Topic" after the artist of automatic uploads.
    let artist = artist.trim_end_matches(" - Topic").trim_end_matches("VEVO").trim();
    let (name, q) = (clean(title), online::escape);
    let search = |s: String| online::get(&format!("https://lrclib.net/api/search?{s}"), &[]).ok();
    let mut heard = false;
    let first = (!artist.is_empty()).then(|| format!("track_name={}&artist_name={}", q(&name), q(artist)));
    // "Artist - Song" as a title says it all by itself.
    for s in first.into_iter().chain([format!("q={}", q(&if name.contains(" - ") { name.clone() } else { format!("{artist} {name}").trim().into() }))]) {
        if let Some(all) = search(s) {
            heard = true;
            if let Some(f) = best(&all, length) {
                return Some(f);
            }
        }
    }
    heard.then_some(Song::Nothing)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_lines_and_finds_the_place() {
        let l = parse("[ti:Example]\n[00:10.50] One line\n[00:20.00][01:00.00] Twice\n[00:30.00]\nno time\n[bad:x] odd");
        assert_eq!(l.iter().map(|l| (l.at, &l.text[..])).collect::<Vec<_>>(), [(10.5, "One line"), (20., "Twice"), (30., ""), (60., "Twice")]);
        let y = Lyrics { found: Song::Words(l), ..Default::default() };
        assert!(y.now(5.).is_none());
        let (i, line, part) = y.now(14.85).unwrap();
        assert!(i == 0 && line.text == "One line" && (part - 0.4737).abs() < 0.01);
        assert!(y.now(35.).unwrap().1.text.is_empty() && y.now(500.).unwrap().2 == 1.);
    }

    #[test]
    fn picks_what_fits() {
        assert_eq!(clean("Somebody - A Song (Official Music Video) [4K]"), "Somebody - A Song");
        assert_eq!(clean("A Song (Part 2) | Live"), "A Song (Part 2)");
        assert_eq!(clean("Open (bracket"), "Open (bracket");
        let song = |d: f64, s: Value| json!({"duration": d, "syncedLyrics": s});
        let all = json!([song(200., Value::Null), song(150., json!("[00:01.00] short")), song(201., json!("[00:01.00] right"))]);
        assert!(matches!(best(&all, 200.), Some(Song::Words(l)) if l[0].text == "right"));
        assert!(best(&all, 300.).is_none() && best(&Value::Null, 1.).is_none());
    }

    #[test]
    fn asks_once_and_only_when_wanted() {
        let mut y = Lyrics::default();
        let song = Some(("A", "B", 100.));
        y.follow(false, song, None);
        assert_eq!(y.found, Song::Off);
        y.follow(true, Some(("A", "B", 0.)), None);
        assert!(y.found == Song::Looking && y.song.is_none());
        y.follow(true, song, None);
        let key: Key = ("A".into(), "B".into());
        let words = Song::Words(vec![Line { at: 1., text: "x".into() }]);
        y.came(("Other".into(), "".into()), Some(Song::Nothing));
        assert_eq!(y.found, Song::Looking);
        y.came(key, Some(words.clone()));
        y.follow(true, None, None);
        y.follow(true, song, None);
        assert_eq!(y.found, words);
    }

    /// Asks the real site for two well-known songs. Says only how many lines came.
    #[test]
    fn from_the_site() {
        if std::env::var_os("NOTCH_ONLINE").is_none() {
            return;
        }
        for (t, a, l) in [("Bohemian Rhapsody", "Queen", 354.), ("Rick Astley - Never Gonna Give You Up (Official Video) (4K Remaster)", "Rick Astley", 213.)] {
            let Some(Song::Words(w)) = find(t, a, l) else { panic!("nothing for one of them") };
            println!("{} lines", w.len());
        }
    }
}
