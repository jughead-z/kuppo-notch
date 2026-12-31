//! Files that arrive in the Downloads folder. Only their names, sizes and Windows' mark for files
//! from the internet are looked at, never what is in them.
use crate::{
    Event, Tx,
    messages::{Button, Message, Press},
    record,
    store::Store,
    system, taskbar, tools,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};
use windows::{
    Win32::{
        Foundation::{HANDLE, WAIT_OBJECT_0},
        Storage::FileSystem::{FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification},
        System::{Com::CoTaskMemFree, Threading::WaitForSingleObject},
        UI::Shell::{FOLDERID_Downloads, KF_FLAG_DEFAULT, SHGetKnownFolderPath},
    },
    core::HSTRING,
};

pub const APP: &str = "Downloads";
/// Whether the user wants to hear of them.
pub fn wanted() -> bool {
    system::setting("Downloads")
}

pub enum News {
    /// How much has arrived of everything on its way; nothing when all is done.
    Running(Option<u64>),
    Done(PathBuf, u64),
}

/// How much of it is here, as the closed notch says it.
pub fn so_far(n: u64) -> String {
    if n >= 1_000_000_000 { format!("{:.1} GB", n as f64 / 1e9) } else { tools::bytes(n) }
}

/// What browsers call a file until it is complete.
fn unfinished(name: &str) -> bool {
    let end = name.rsplit_once('.').map_or(String::new(), |e| e.1.to_lowercase());
    matches!(end.as_str(), "crdownload" | "part" | "partial" | "opdownload" | "download" | "tmp")
}

/// Long without a new byte, it was paused or left behind.
const STILL: Duration = Duration::from_secs(20);
/// How long after its last sign of life a finished file may still turn up under its own name.
const LATE: Duration = Duration::from_secs(5);

struct Going {
    size: u64,
    grew: Option<Instant>,
}
/// A file in the folder. `fresh` is whether it came from the internet a moment ago.
struct Found {
    name: String,
    size: u64,
    fresh: bool,
}
#[derive(Default)]
struct Watcher {
    /// Everything complete that was seen; nothing before the first look.
    known: Option<HashMap<String, u64>>,
    going: HashMap<String, Going>,
    /// Those whose unfinished file has gone: its name, its last size, and when.
    ended: Vec<(String, u64, Instant)>,
}
impl Watcher {
    /// What has arrived so far of those on their way, and which are complete now.
    fn look(&mut self, all: &[Found], now: Instant) -> (Option<u64>, Vec<(String, u64)>) {
        let (parts, files): (Vec<_>, Vec<_>) = all.iter().partition(|f| unfinished(&f.name));
        let first = self.known.is_none();
        for f in &parts {
            let g = self.going.entry(f.name.clone()).or_insert(Going { size: if first { f.size } else { 0 }, grew: None });
            if f.size > g.size {
                g.grew = Some(now);
            }
            g.size = f.size;
        }
        self.going.retain(|name, g| {
            let here = parts.iter().any(|p| p.name == *name);
            if !here {
                self.ended.push((name.clone(), g.size, now));
            }
            here
        });
        self.ended.retain(|e| now - e.2 < LATE);
        let known = self.known.get_or_insert_default();
        known.retain(|name, _| files.iter().any(|f| f.name == *name));
        let mut done = vec![];
        // A browser may put an empty file there first, to keep the name.
        for f in files.iter().filter(|f| f.size > 0) {
            if known.contains_key(&f.name) {
                continue;
            }
            let part = self.ended.iter().position(|(n, size, _)| n.rsplit_once('.').is_some_and(|n| n.0 == f.name) || *size == f.size);
            // Firefox still has its other file for a moment, and the mark comes last.
            if !first && part.is_none() && !f.fresh {
                continue;
            }
            known.insert(f.name.clone(), f.size);
            if !first {
                part.map(|i| self.ended.remove(i));
                done.push((f.name.clone(), f.size));
            }
        }
        let live: Vec<u64> = self.going.values().filter(|g| g.grew.is_some_and(|t| now - t < STILL)).map(|g| g.size).collect();
        ((!live.is_empty()).then(|| live.iter().sum()), done)
    }
}

fn folder() -> Option<PathBuf> {
    // A trial copy leaves the user's own alone.
    if let Some(d) = std::env::var_os("NOTCH_DOWNLOADS") {
        return Some(d.into());
    }
    if Store::trial().is_some() {
        return None;
    }
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Downloads, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0.cast()));
        s.map(PathBuf::from)
    }
}
/// Windows marks what a browser brought from the internet.
fn marked(path: &Path) -> bool {
    let mut mark = path.as_os_str().to_owned();
    mark.push(":Zone.Identifier");
    std::fs::metadata(mark).is_ok()
}
fn list(dir: &Path, known: Option<&HashMap<String, u64>>) -> std::io::Result<Vec<Found>> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir)?.flatten() {
        let (name, path) = (e.file_name().to_string_lossy().to_string(), e.path());
        // Only new names need a closer look, however full the folder is.
        if let Some(size) = known.and_then(|k| k.get(&name)) {
            out.push(Found { name, size: *size, fresh: false });
            continue;
        }
        // The folder's own list has old sizes for files still being written.
        let Ok(m) = std::fs::metadata(&path) else { continue };
        if m.is_file() {
            let new = m.created().is_ok_and(|t| SystemTime::now().duration_since(t).unwrap_or_default() < Duration::from_secs(60));
            let fresh = known.is_some() && new && !unfinished(&name) && marked(&path);
            out.push(Found { name, size: m.len(), fresh });
        }
    }
    Ok(out)
}

struct Changes(HANDLE);
impl Changes {
    fn of(dir: &Path) -> Option<Self> {
        let what = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_SIZE | FILE_NOTIFY_CHANGE_LAST_WRITE;
        unsafe { FindFirstChangeNotificationW(&HSTRING::from(dir), false, what) }.ok().map(Self)
    }
    /// Sleeps until something changes, but not longer than this. Whether it did; nothing when the folder is gone.
    fn wait(&self, most: Duration) -> Option<bool> {
        unsafe {
            let changed = WaitForSingleObject(self.0, most.as_millis() as u32) == WAIT_OBJECT_0;
            (!changed || FindNextChangeNotification(self.0).is_ok()).then_some(changed)
        }
    }
}
impl Drop for Changes {
    fn drop(&mut self) {
        unsafe {
            let _ = FindCloseChangeNotification(self.0);
        }
    }
}

/// Sleeps while nothing happens in the folder.
pub fn spawn(tx: Tx) {
    let Some(dir) = folder() else { return };
    std::thread::spawn(move || {
        system::use_com();
        let mut told = None;
        loop {
            if let (true, Some(changes)) = (wanted(), Changes::of(&dir)) {
                watch(&dir, &changes, &tx, &mut told);
            }
            if told.take().is_some() {
                tx.send(Event::Download(News::Running(None)));
            }
            std::thread::sleep(Duration::from_secs(5));
        }
    });
}
/// Goes on until it is switched off, or the folder can't be read any more.
fn watch(dir: &Path, changes: &Changes, tx: &Tx, told: &mut Option<u64>) {
    let mut w = Watcher::default();
    loop {
        let all = match list(dir, w.known.as_ref()) {
            Ok(all) => all,
            Err(e) => return record::log(&format!("downloads: {e}")),
        };
        let (running, done) = w.look(&all, Instant::now());
        if *told != running {
            *told = running;
            tx.send(Event::Download(News::Running(running)));
        }
        for (name, size) in done {
            tx.send(Event::Download(News::Done(dir.join(name), size)));
        }
        let busy = running.is_some() || !w.ended.is_empty();
        loop {
            let Some(changed) = changes.wait(Duration::from_millis(if busy { 700 } else { 5000 })).filter(|_| wanted()) else { return };
            if changed || busy {
                break;
            }
        }
        // Changes come in bursts.
        std::thread::sleep(Duration::from_millis(300));
    }
}

/// Kinds that are only looked at when they are opened. Everything else could be a program, or bring
/// one along, so the notch shows where it is and leaves the rest to the user.
fn opens_safely(path: &Path) -> bool {
    const KINDS: [&str; 27] = ["pdf", "txt", "csv", "png", "jpg", "jpeg", "gif", "webp", "bmp", "avif", "heic", "mp4", "mkv", "mov", "webm", "avi", "mp3", "wav", "flac", "m4a", "ogg", "zip", "7z", "rar", "docx", "xlsx", "pptx"];
    path.extension().is_some_and(|e| KINDS.contains(&e.to_string_lossy().to_lowercase().as_str()))
}
/// How the notch tells of one that is complete.
pub fn message(path: &Path, size: u64, names: bool) -> Message {
    let button = |label: &str, press| Button { label: label.into(), press };
    let show = button("Show in folder", Press::Show(path.into()));
    let name = path.file_name().unwrap_or_default().to_string_lossy().to_string();
    Message {
        app: APP.into(),
        title: if names { name } else { "Download done".into() },
        text: format!("Downloaded  \u{B7}  {}", tools::bytes(size)),
        icon: taskbar::icon(&path.to_string_lossy()),
        count: 1,
        // The browser has made its own fuss.
        heard: true,
        buttons: if opens_safely(path) { vec![button("Open", Press::Open(path.into())), show] } else { vec![show] },
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(name: &str, size: u64) -> Found {
        Found { name: name.into(), size, fresh: false }
    }
    fn names(d: Vec<(String, u64)>) -> Vec<String> {
        d.into_iter().map(|d| d.0).collect()
    }

    #[test]
    fn follows_a_browser() {
        let (mut w, t) = (Watcher::default(), Instant::now());
        let at = |s: u64| t + Duration::from_secs(s);
        // What was there before is no news, half files included.
        assert!(matches!(w.look(&[f("old.pdf", 5), f("left.crdownload", 9)], at(0)), (None, d) if d.is_empty()));
        let left = || f("left.crdownload", 9);
        assert_eq!(w.look(&[f("old.pdf", 5), left(), f("Unconfirmed 1.crdownload", 100)], at(1)).0, Some(100));
        assert_eq!(w.look(&[f("old.pdf", 5), left(), f("report.pdf.crdownload", 300)], at(2)).0, Some(300));
        let (going, done) = w.look(&[f("old.pdf", 5), left(), f("report.pdf", 420)], at(3));
        assert!(going.is_none() && names(done) == ["report.pdf"]);
        assert!(w.look(&[f("old.pdf", 5), left(), f("report.pdf", 420)], at(4)).1.is_empty());
    }

    #[test]
    fn follows_firefox() {
        let (mut w, t) = (Watcher::default(), Instant::now());
        w.look(&[], t);
        assert_eq!(w.look(&[f("a.zip", 0), f("x1.zip.part", 50)], t).0, Some(50));
        assert_eq!(names(w.look(&[f("a.zip", 50)], t).1), ["a.zip"]);
    }

    #[test]
    fn small_ones_and_strangers() {
        let (mut w, t) = (Watcher::default(), Instant::now());
        w.look(&[], t);
        // Saved there by another program: nobody downloaded that.
        assert!(w.look(&[f("notes.txt", 3)], t).1.is_empty());
        // Too quick to be seen half done, but marked.
        assert_eq!(names(w.look(&[f("notes.txt", 3), Found { fresh: true, ..f("tiny.png", 2) }], t).1), ["tiny.png"]);
    }

    #[test]
    fn cancelled_and_paused() {
        let (mut w, t) = (Watcher::default(), Instant::now());
        w.look(&[], t);
        assert_eq!(w.look(&[f("big.iso.crdownload", 10)], t).0, Some(10));
        assert_eq!(w.look(&[f("big.iso.crdownload", 10)], t + STILL).0, None);
        assert_eq!(w.look(&[f("big.iso.crdownload", 11)], t + STILL).0, Some(11));
        let (going, done) = w.look(&[], t + STILL);
        assert!(going.is_none() && done.is_empty());
    }

    #[test]
    fn programs_are_only_shown() {
        let b = |n: &str| message(Path::new(n), 2_000_000, true).buttons.into_iter().map(|b| b.label).collect::<Vec<_>>();
        assert_eq!(b("C:\\d\\report.pdf"), ["Open", "Show in folder"]);
        for n in ["C:\\d\\setup.exe", "C:\\d\\x.pdf.lnk", "C:\\d\\a.docm", "C:\\d\\a.HTML", "C:\\d\\none"] {
            assert_eq!(b(n), ["Show in folder"]);
        }
        assert_eq!(message(Path::new("C:\\d\\a.pdf"), 1, false).title, "Download done");
    }

    /// The real watcher on a folder of its own, with a file that grows and gets its name.
    #[test]
    fn sees_a_real_folder() {
        let dir = std::env::temp_dir().join(format!("notch-downloads-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (tx, got) = std::sync::mpsc::channel();
        let d = dir.clone();
        std::thread::spawn(move || watch(&d, &Changes::of(&d).unwrap(), &Tx(tx), &mut None));
        std::thread::sleep(Duration::from_millis(500));
        let part = dir.join("film.mp4.crdownload");
        std::fs::write(&part, [1; 5000]).unwrap();
        let next = || got.recv_timeout(Duration::from_secs(8)).unwrap();
        assert!(matches!(next(), Event::Download(News::Running(Some(5000)))));
        std::fs::rename(&part, dir.join("film.mp4")).unwrap();
        assert!(matches!(next(), Event::Download(News::Running(None))));
        assert!(matches!(next(), Event::Download(News::Done(p, 5000)) if p.ends_with("film.mp4")));
        // The watcher ends by itself once its folder is gone.
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
