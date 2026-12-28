//! A list of the names of the user's files and folders, to search in while they type.
//!
//! It is made when the search is first opened, lives in memory only and is gone when Notch closes.
//! What's inside files is never read.
use std::{cmp::Reverse, os::windows::fs::MetadataExt, path::Path, time::UNIX_EPOCH};
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_SYSTEM};

/// More than this many are left out, so that the list always stays small.
const MOST: usize = 2_000_000;
const NONE: u32 = u32::MAX;
/// At the start of a drive these belong to Windows and to programs, which the app list already has.
const NOT_AT_TOP: [&str; 5] = ["windows", "program files", "program files (x86)", "programdata", "windows.old"];
/// Up to a million files that nobody made by hand.
const NOWHERE: [&str; 2] = ["node_modules", "appdata"];

struct Item {
    start: u32,
    len: u16,
    folder: bool,
    /// The folder it is in, as a place in the list.
    parent: u32,
    /// When it last changed, in minutes.
    changed: u32,
}
#[derive(Default)]
pub struct List {
    items: Vec<Item>,
    names: String,
    /// The same in small letters, with every letter in the same place.
    small: String,
}

#[derive(Clone, PartialEq, Debug)]
pub struct File {
    pub name: String,
    pub path: String,
    pub folder: bool,
}

/// Small letters, but only where they take as much room.
fn small(s: &str) -> String {
    s.chars()
        .map(|c| {
            let mut low = c.to_lowercase();
            match (low.next(), low.next()) {
                (Some(l), None) if l.len_utf8() == c.len_utf8() => l,
                _ => c,
            }
        })
        .collect()
}

impl List {
    pub fn len(&self) -> usize {
        self.items.len()
    }
    fn add(&mut self, name: &str, parent: u32, folder: bool, changed: u32) -> u32 {
        let start = self.names.len() as u32;
        self.names.push_str(name);
        self.small.push_str(&small(name));
        self.items.push(Item { start, len: name.len() as u16, folder, parent, changed });
        self.items.len() as u32 - 1
    }
    /// Everything in this folder and below. `known` is there already. As this takes a while, `during` is
    /// called again and again with what there is so far.
    pub fn walk(&mut self, root: &Path, known: Option<&Path>, during: &mut dyn FnMut(&List)) {
        let drive = root.parent().is_none();
        let top = self.add(&root.to_string_lossy(), NONE, true, 0);
        let mut left = vec![(root.to_path_buf(), top)];
        while let Some((dir, at)) = left.pop() {
            during(self);
            // Some folders can't be opened, which is as it should be.
            let Ok(all) = std::fs::read_dir(&dir) else { continue };
            for e in all.flatten() {
                let (Ok(kind), Ok(about), name) = (e.file_type(), e.metadata(), e.file_name()) else { continue };
                let Some(name) = name.to_str() else { continue };
                // Links lead to what is listed elsewhere, or in circles.
                if self.len() >= MOST || kind.is_symlink() || name.starts_with(['.', '$', '~']) || about.file_attributes() & (FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0) != 0 {
                    continue;
                }
                let folder = kind.is_dir();
                let low = name.to_lowercase();
                if folder && (NOWHERE.contains(&&low[..]) || drive && at == top && NOT_AT_TOP.contains(&&low[..])) {
                    continue;
                }
                let path = folder.then(|| e.path());
                if path.is_some() && path.as_deref() == known {
                    continue;
                }
                let changed = about.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| (d.as_secs() / 60) as u32);
                let i = self.add(name, at, folder, changed);
                left.extend(path.map(|p| (p, i)));
            }
        }
    }
    fn text<'a>(&self, all: &'a str, i: &Item) -> &'a str {
        &all[i.start as usize..i.start as usize + i.len as usize]
    }
    fn path(&self, i: &Item) -> String {
        let (mut parts, mut at) = (vec![self.text(&self.names, i)], i.parent);
        while let Some(p) = self.items.get(at as usize) {
            parts.push(self.text(&self.names, p));
            at = p.parent;
        }
        let mut path = String::new();
        for p in parts.iter().rev() {
            if !path.is_empty() && !path.ends_with('\\') {
                path.push('\\');
            }
            path.push_str(p);
        }
        path
    }
    /// The best few that have every word in their name: names that start with the text first, then those
    /// where a word does, and the newest first among equals.
    pub fn search(&self, text: &str, most: usize) -> Vec<File> {
        let text = small(text.trim());
        // One letter is in nearly everything.
        if text.chars().count() < 2 {
            return vec![];
        }
        let words: Vec<&str> = text.split_whitespace().collect();
        let mut hits: Vec<_> = self
            .items
            .iter()
            .filter(|i| i.parent != NONE)
            .filter_map(|i| {
                let name = self.text(&self.small, i);
                let all = words.iter().all(|w| name.contains(w));
                all.then(|| (if name.starts_with(&text) { 0 } else if words.iter().all(|w| starts_a_word(name, w)) { 1 } else { 2 }, Reverse(i.changed), i.len, i))
            })
            .collect();
        hits.sort_by_key(|h| (h.0, h.1, h.2));
        hits.into_iter().take(most).map(|h| File { name: self.text(&self.names, h.3).into(), path: self.path(h.3), folder: h.3.folder }).collect()
    }
}
fn starts_a_word(name: &str, word: &str) -> bool {
    name.match_indices(word).any(|(at, _)| !name[..at].ends_with(char::is_alphanumeric))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_files() {
        let dir = std::env::temp_dir().join(format!("notch-find-{}", std::process::id()));
        let make = |p: &str, minutes: u64| {
            let p = dir.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "x").unwrap();
            std::fs::File::options().write(true).open(&p).unwrap().set_modified(UNIX_EPOCH + std::time::Duration::from_secs(minutes * 60)).unwrap();
        };
        make("Trip\\Budget 2026.xlsx", 10);
        make("Trip\\Old budget.xlsx", 30);
        make("Work\\Budget 2025.xlsx", 20);
        make("Work\\Notabudget.txt", 90);
        make("Work\\\u{C9}T\u{C9} \u{130}stanbul.txt", 5);
        make("node_modules\\budget.js", 99);
        make(".git\\budget", 99);
        make("AppData\\budget.dat", 99);
        make("Known\\budget.txt", 99);
        let mut l = List::default();
        let mut calls = 0;
        l.walk(&dir, Some(&dir.join("Known")), &mut |_| calls += 1);
        assert_eq!(calls, 3);
        let names = |t: &str| l.search(t, 9).into_iter().map(|f| f.name).collect::<Vec<_>>();
        assert_eq!(names("budget"), ["Budget 2025.xlsx", "Budget 2026.xlsx", "Old budget.xlsx", "Notabudget.txt"]);
        assert_eq!(names("  BUDGET 26 "), ["Budget 2026.xlsx"]);
        // Letters that change their size must not move the others.
        assert_eq!(names("\u{E9}t\u{E9}").len(), 1);
        assert_eq!(names("stanbul.txt").len(), 1);
        assert!(names("b").is_empty() && names("").is_empty() && names("nothing like it").is_empty());
        let trip = &l.search("trip", 9)[0];
        assert!(trip.folder && trip.path == dir.join("Trip").to_string_lossy());
        assert_eq!(l.search("2026", 1)[0].path, dir.join("Trip\\Budget 2026.xlsx").to_string_lossy());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn drives_have_one_slash() {
        let mut l = List::default();
        let c = l.add("C:\\", NONE, true, 0);
        l.add("notes.txt", c, false, 0);
        assert_eq!(l.search("notes", 1)[0].path, "C:\\notes.txt");
    }

    /// How long it takes on this PC. Tells numbers only, never names.
    #[test]
    fn how_fast() {
        if std::env::var_os("NOTCH_FIND").is_none() {
            return;
        }
        let t = std::time::Instant::now();
        let mut l = List::default();
        l.walk(Path::new("C:\\"), None, &mut |_| {});
        println!("{} names, {} KB, {:?}", l.len(), (l.names.len() * 2 + l.len() * size_of::<Item>()) / 1024, t.elapsed());
        for q in ["re", "report", "a b"] {
            let t = std::time::Instant::now();
            println!("{} found in {:?}", l.search(q, usize::MAX).len(), t.elapsed());
        }
    }
}
