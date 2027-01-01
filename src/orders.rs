//! What can be typed into the search besides names: "timer 10", "todo buy milk", "mute discord".
//! Also the browsers' bookmarks. All of it is read here, on this PC, and goes nowhere.
use crate::{mixer::Voice, press_key, store::parse_length};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Mutex,
};

#[derive(Clone, PartialEq, Debug)]
pub enum Order {
    /// Seconds.
    Timer(i64),
    StopTimer,
    Todo(String),
    Note(String),
    Focus,
    /// An app's key in the mixer and its name; without one, the whole PC.
    Mute(Option<(String, String)>, bool),
    Mic(bool),
    Clip,
    Colour,
    /// Copies text or a QR code from the screen.
    Read,
    Lock,
    /// Puts something from the clipboard list where the user was typing.
    Paste(u64),
    /// Only the beginning of one: which of `ALL`.
    Begin(usize),
}

/// What each begins with, its picture, and what it does.
pub const ALL: [(&str, &str, &str); 9] = [
    ("timer ", "\u{E916}", "Starts a timer: timer 10, timer 90s, timer 1h 30m"),
    ("todo ", "\u{E73A}", "Adds to your to-do list: todo buy milk"),
    ("note ", "\u{E70B}", "Adds a line to your notes: note the door code"),
    ("focus", "\u{E7B3}", "Starts or stops a focus round"),
    ("mute ", "\u{E74F}", "An app, the microphone or everything: mute discord, mute mic"),
    ("clip it", "\u{E714}", "Saves the last minute"),
    ("colour", "\u{EF3C}", "Picks a colour from the screen"),
    ("lock", "\u{E72E}", "Locks this PC"),
    ("copy text", "\u{E8C8}", "Copies text or a QR code from the screen"),
];

/// What the text asks for. The most likely comes first; nothing when it is no command.
pub fn read(text: &str, voices: &[Voice]) -> Vec<Order> {
    let text = text.trim();
    let (word, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    let (word, rest) = (word.to_lowercase(), rest.trim());
    let low = rest.to_lowercase();
    match (&word[..], &low[..]) {
        ("?" | "help" | "commands", "") => (0..ALL.len()).map(Order::Begin).collect(),
        ("timer", "stop" | "off") | ("stop", "timer") => vec![Order::StopTimer],
        ("timer", _) => parse_length(rest).map(Order::Timer).into_iter().collect(),
        ("todo" | "to-do" | "task", l) if !l.is_empty() => vec![Order::Todo(rest.into())],
        ("note", l) if !l.is_empty() => vec![Order::Note(rest.into())],
        ("focus", "") => vec![Order::Focus],
        ("mute" | "unmute", what) => {
            let on = word == "mute";
            match what {
                "" => vec![Order::Mute(None, on)],
                "mic" | "microphone" | "me" => vec![Order::Mic(on)],
                _ => voices.iter().filter(|v| v.name.to_lowercase().contains(what)).take(3).map(|v| Order::Mute(Some((v.key.clone(), v.name.clone())), on)).collect(),
            }
        }
        ("clip", "it" | "that") => vec![Order::Clip],
        ("colour" | "color", "" | "picker") => vec![Order::Colour],
        ("lock", "") => vec![Order::Lock],
        ("copy" | "read", "text" | "qr" | "code" | "qr code") | ("qr" | "ocr", "" | "code") => vec![Order::Read],
        _ => vec![],
    }
}
/// A command that starts like this, to be finished; shown below the apps, which are wanted more often.
pub fn begins(text: &str) -> Option<Order> {
    let text = text.trim().to_lowercase();
    let whole = |c: &str| matches!(c, "focus" | "colour" | "lock" | "mute");
    ALL.iter().position(|c| text.chars().count() > 1 && c.0.trim().starts_with(&text) && !(whole(c.0.trim()) && c.0.trim() == text)).map(Order::Begin)
}

static GIVEN: Mutex<Vec<Order>> = Mutex::new(vec![]);
/// Hands it to the notch, which does it.
pub fn give(o: Order) {
    GIVEN.lock().unwrap_or_else(|e| e.into_inner()).push(o);
    press_key(8);
}
pub fn given() -> Vec<Order> {
    std::mem::take(&mut *GIVEN.lock().unwrap_or_else(|e| e.into_inner()))
}

/// The clipboard list as the search needs it: number, one line, and the text. Empty while the list is off.
static COPIED: Mutex<Vec<(u64, String, String)>> = Mutex::new(vec![]);
pub fn share(all: Vec<(u64, String, String)>) {
    *COPIED.lock().unwrap_or_else(|e| e.into_inner()) = all;
}
pub fn copied(text: &str, most: usize) -> Vec<(u64, String)> {
    let text = text.trim().to_lowercase();
    if text.chars().count() < 3 {
        return vec![];
    }
    let all = COPIED.lock().unwrap_or_else(|e| e.into_inner());
    all.iter().filter(|c| c.2.to_lowercase().contains(&text)).take(most).map(|c| (c.0, c.1.clone())).collect()
}

#[derive(Clone, PartialEq, Debug)]
pub struct Mark {
    pub name: String,
    pub url: String,
}
/// Those of every browser built like Chrome, each address once.
pub fn marks() -> Vec<Mark> {
    let folder = |v: &str| std::env::var_os(v).map(PathBuf::from).unwrap_or_default();
    let (local, roaming) = (folder("LOCALAPPDATA"), folder("APPDATA"));
    let homes = [
        local.join("Google\\Chrome\\User Data"),
        local.join("Microsoft\\Edge\\User Data"),
        local.join("BraveSoftware\\Brave-Browser\\User Data"),
        local.join("Vivaldi\\User Data"),
        local.join("Chromium\\User Data"),
        roaming.join("Opera Software\\Opera Stable"),
        roaming.join("Opera Software\\Opera GX Stable"),
    ];
    let (mut out, mut seen) = (vec![], HashSet::new());
    for home in homes {
        // One folder per profile; Opera also keeps them right here.
        let inside = std::fs::read_dir(&home).into_iter().flatten().flatten().map(|d| d.path());
        for f in std::iter::once(home.clone()).chain(inside).map(|d| d.join("Bookmarks")) {
            out.extend(marks_in(&f).into_iter().filter(|m| seen.insert(m.url.clone())));
        }
    }
    out
}
fn marks_in(file: &Path) -> Vec<Mark> {
    let mut out = vec![];
    if let Ok(v) = std::fs::read(file).map(|b| serde_json::from_slice::<serde_json::Value>(&b).unwrap_or_default())
        && let Some(roots) = v["roots"].as_object()
    {
        roots.values().for_each(|r| collect(r, &mut out));
    }
    out
}
fn collect(v: &serde_json::Value, out: &mut Vec<Mark>) {
    // Some bookmarks are little scripts, which are of no use outside a page.
    if let (Some(url), Some(name)) = (v["url"].as_str().filter(|u| u.starts_with("https://") || u.starts_with("http://")), v["name"].as_str()) {
        out.push(Mark { name: if name.trim().is_empty() { url.into() } else { name.into() }, url: url.into() });
    }
    v["children"].as_array().into_iter().flatten().for_each(|c| collect(c, out));
}
/// Every word has to be in the name or the site's address. Names that start with the text go first.
pub fn find_marks(all: &[Mark], text: &str, most: usize) -> Vec<Mark> {
    let text = text.trim().to_lowercase();
    if text.chars().count() < 2 {
        return vec![];
    }
    let words: Vec<&str> = text.split_whitespace().collect();
    let site = |m: &Mark| m.url.split('/').nth(2).unwrap_or("").to_lowercase();
    let mut found: Vec<(bool, usize, &Mark)> = all
        .iter()
        .filter_map(|m| {
            let (name, site) = (m.name.to_lowercase(), site(m));
            words.iter().all(|w| name.contains(w) || site.contains(w)).then(|| (!name.starts_with(&text), name.len(), m))
        })
        .collect();
    found.sort_by_key(|f| (f.0, f.1));
    found.into_iter().take(most).map(|f| f.2.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use Order::*;

    fn voice(name: &str) -> Voice {
        Voice { key: name.to_lowercase(), name: name.into(), open: String::new(), face: String::new(), volume: 1., mute: false, peak: 0., playing: true }
    }

    #[test]
    fn reads_commands() {
        let v = [voice("Discord"), voice("Google Chrome")];
        let one = |t: &str| read(t, &v).into_iter().next();
        assert_eq!(one("timer 10"), Some(Timer(600)));
        assert_eq!(one(" Timer 1h 30m "), Some(Timer(5400)));
        assert_eq!(one("todo Buy Milk"), Some(Todo("Buy Milk".into())));
        assert_eq!(one("note  Door 4"), Some(Note("Door 4".into())));
        assert_eq!(one("mute disc"), Some(Mute(Some(("discord".into(), "Discord".into())), true)));
        assert_eq!(one("unmute chrome"), Some(Mute(Some(("google chrome".into(), "Google Chrome".into())), false)));
        assert_eq!((one("mute"), one("unmute mic")), (Some(Mute(None, true)), Some(Mic(false))));
        assert_eq!((one("clip it"), one("color"), one("stop timer")), (Some(Clip), Some(Colour), Some(StopTimer)));
        // Close to one is not one.
        for t in ["", "timer", "timer soon", "notepad", "clip", "clipchamp", "focus group", "mute nobody", "locksmith"] {
            assert_eq!(one(t), None, "{t}");
        }
        assert_eq!(read("?", &v).len(), ALL.len());
        assert!(["copy text", "read text", "QR", "qr code"].iter().all(|t| read(t, &v) == [Read]));
    }
    #[test]
    fn finishes_beginnings() {
        assert_eq!((begins("ti"), begins("timer"), begins("fo"), begins("clip")), (Some(Begin(0)), Some(Begin(0)), Some(Begin(3)), Some(Begin(5))));
        assert_eq!((begins("t"), begins("focus"), begins("timers")), (None, None, None));
    }
    #[test]
    fn finds_bookmarks() {
        let dir = std::env::temp_dir().join("notch-test-marks");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Bookmarks");
        let text = r#"{"roots":{"bar":{"children":[{"name":"Rust book","url":"https://doc.example.org/book"},{"children":[{"name":"The rust forum","url":"https://users.example.org/"},{"name":"Trick","url":"javascript:alert(1)"}]}]},"version":1}}"#;
        std::fs::write(&file, text).unwrap();
        let all = marks_in(&file);
        assert_eq!(all.len(), 2);
        assert_eq!(find_marks(&all, "rust", 5).iter().map(|m| &m.name[..]).collect::<Vec<_>>(), ["Rust book", "The rust forum"]);
        assert_eq!(find_marks(&all, "rust users.ex", 5).len(), 1);
        assert!(find_marks(&all, "r", 5).is_empty() && find_marks(&all, "rust cake", 5).is_empty());
        std::fs::write(&file, "broken").unwrap();
        assert!(marks_in(&file).is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
