//! Newer versions of Notch. GitHub is asked now and then what the latest release is; nothing about the user
//! goes along. Only a click downloads it, and only the exact file the release names is put in place.
use crate::{
    Event, Tx, icons,
    messages::{Button, Message, Press},
    online, system, taskbar,
};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use windows::Win32::Security::Cryptography::*;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const LATEST: &str = "https://api.github.com/repos/jughead-z/kuppo-notch/releases/latest";
const PAGE: &str = "https://github.com/jughead-z/kuppo-notch/releases/latest";
/// How soon a new version is noticed, and when to remind of one that is still waiting.
const EVERY: Duration = Duration::from_secs(30 * 60);
const REMIND: Duration = Duration::from_secs(24 * 3600);
const FILES: &str = "https://github.com/jughead-z/kuppo-notch/releases/download/";

#[derive(Clone, PartialEq, Debug)]
pub struct New {
    pub version: String,
    url: String,
    /// SHA-256 of the file, in hex.
    digest: String,
}
pub enum News {
    Out(New),
    /// Asked for by the user, and there is nothing newer.
    Latest,
    /// It is in place and wants to be started.
    Ready,
    Failed(String),
}

/// The one a click would install.
static FOUND: Mutex<Option<New>> = Mutex::new(None);
pub fn found() -> Option<New> {
    FOUND.lock().unwrap_or_else(|e| e.into_inner()).clone()
}
/// The version the user was told of last, and when.
static TOLD: Mutex<Option<(String, Instant)>> = Mutex::new(None);
/// Whether to tell of it: at once when it is new, and then only once in a while.
fn news(told: &mut Option<(String, Instant)>, version: &str, now: Instant) -> bool {
    if told.as_ref().is_some_and(|(v, at)| v == version && now.duration_since(*at) < REMIND) {
        return false;
    }
    *told = Some((version.into(), now));
    true
}
/// Set once the new file is in place: it starts when this one ends.
static START: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicBool = AtomicBool::new(false);

fn numbers(v: &str) -> Option<Vec<u32>> {
    v.trim_start_matches('v').split('.').map(|n| n.parse().ok()).collect()
}
/// The latest release, when it is newer than `mine`.
pub fn newer(v: &Value, mine: &str) -> Option<New> {
    let tag = v["tag_name"].as_str()?;
    if v["draft"] == true || v["prerelease"] == true || numbers(tag)? <= numbers(mine)? {
        return None;
    }
    let file = v["assets"].as_array()?.iter().find(|a| a["name"] == "Notch.exe")?;
    let digest = file["digest"].as_str()?.strip_prefix("sha256:")?.to_lowercase();
    let url = file["browser_download_url"].as_str().filter(|u| u.starts_with(FILES))?;
    (digest.len() == 64).then(|| New { version: tag.trim_start_matches('v').into(), url: url.into(), digest })
}

fn look(tx: &Tx, asked: bool) {
    match online::get(LATEST, &[]) {
        Ok(v) => match newer(&v, VERSION) {
            Some(n) => {
                *FOUND.lock().unwrap_or_else(|e| e.into_inner()) = Some(n.clone());
                if news(&mut TOLD.lock().unwrap_or_else(|e| e.into_inner()), &n.version, Instant::now()) || asked {
                    tx.send(Event::Update(News::Out(n)));
                }
            }
            None if asked => tx.send(Event::Update(News::Latest)),
            None => {}
        },
        Err(e) if asked => tx.send(Event::Update(News::Failed(e))),
        Err(_) => {}
    }
}
/// The user wants to know now.
pub fn ask(tx: Tx) {
    std::thread::spawn(move || look(&tx, true));
}
pub fn spawn(tx: Tx) {
    std::thread::spawn(move || {
        if let Some(old) = std::env::current_exe().ok().map(|e| old_name(&e)) {
            // What the last update left behind.
            let _ = std::fs::remove_file(old);
        }
        icons::after_update();
        std::thread::sleep(Duration::from_secs(45));
        loop {
            if system::setting("Updates") {
                look(&tx, false);
            }
            std::thread::sleep(EVERY);
        }
    });
}

/// How the notch tells of it.
pub fn message(n: &New) -> Message {
    let icon = std::env::current_exe().ok().and_then(|e| taskbar::icon(&e.to_string_lossy()));
    let button = |label: &str, press| Button { label: label.into(), press };
    Message {
        open: PAGE.into(),
        app: "Kuppo Notch".into(),
        title: format!("Version {} is out", n.version),
        text: "It takes one click and a few seconds.".into(),
        icon,
        count: 1,
        buttons: vec![button("Update now", Press::Update), button("Later", Press::Nothing)],
        ..Default::default()
    }
}

fn hash(b: &[u8]) -> String {
    let mut out = [0u8; 32];
    let ok = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, b, &mut out) }.is_ok();
    if ok { out.iter().map(|b| format!("{b:02x}")).collect() } else { String::new() }
}
fn download(n: &New) -> Result<Vec<u8>, String> {
    let b = online::download(&n.url)?;
    if hash(&b) != n.digest || !b.starts_with(b"MZ") {
        return Err("The download was damaged".into());
    }
    Ok(b)
}
fn old_name(exe: &Path) -> PathBuf {
    exe.with_extension("old.exe")
}
/// Windows lets a running program be renamed, though not replaced.
fn put(exe: &Path, new: &[u8]) -> std::io::Result<()> {
    let (fresh, old) = (exe.with_extension("new.exe"), old_name(exe));
    std::fs::write(&fresh, new)?;
    let _ = std::fs::remove_file(&old);
    let swap = std::fs::rename(exe, &old).and_then(|_| {
        std::fs::rename(&fresh, exe).inspect_err(|_| {
            // Never leave the user without a Notch.
            let _ = std::fs::rename(&old, exe);
        })
    });
    if swap.is_err() {
        let _ = std::fs::remove_file(&fresh);
    }
    swap
}
/// The user clicked. Downloads, puts it in place, and asks for a restart.
pub fn install(tx: Tx) {
    let Some(n) = found() else { return };
    if BUSY.swap(true, Ordering::Relaxed) {
        return;
    }
    std::thread::spawn(move || {
        let done = download(&n).and_then(|b| {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            icons::before_update(&exe);
            put(&exe, &b).map_err(|_| {
                icons::after_update();
                "Notch can't write to its folder".to_string()
            })
        });
        BUSY.store(false, Ordering::Relaxed);
        START.store(done.is_ok(), Ordering::Relaxed);
        if done.is_err() {
            // It can still be had by hand.
            system::open(PAGE);
        }
        tx.send(Event::Update(done.map_or_else(News::Failed, |_| News::Ready)));
    });
}
/// Called as the very last thing: the new one only runs once this one is gone.
pub fn start_new() {
    if START.load(Ordering::Relaxed) && let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).spawn();
    }
}
/// Whether this is the first run of this version after another one.
pub fn just_updated() -> bool {
    let last = system::text_setting("LastVersion");
    if last.as_deref() != Some(VERSION) {
        system::set_text_setting("LastVersion", VERSION);
    }
    last.is_some_and(|l| !l.is_empty() && l != VERSION)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn release(tag: &str, url: &str, digest: &str) -> Value {
        json!({"tag_name": tag, "assets": [{"name": "Other.zip"}, {"name": "Notch.exe", "digest": digest, "browser_download_url": url}]})
    }

    #[test]
    fn tells_once_and_reminds_daily() {
        let (mut told, start) = (None, Instant::now());
        assert!(news(&mut told, "1.1.0", start));
        assert!(!news(&mut told, "1.1.0", start + EVERY));
        // One that is newer still doesn't wait.
        assert!(news(&mut told, "1.2.0", start + EVERY * 2));
        assert!(!news(&mut told, "1.2.0", start + REMIND));
        assert!(news(&mut told, "1.2.0", start + EVERY * 2 + REMIND));
    }

    #[test]
    fn only_newer_ones_from_the_right_place() {
        let (url, digest) = (format!("{FILES}v0.10.0/Notch.exe"), format!("sha256:{}", "aB".repeat(32)));
        let new = |v: &str| newer(&release(v, &url, &digest), "0.9.0").map(|n| n.version);
        assert_eq!(new("v0.10.0"), Some("0.10.0".into()));
        assert!(new("v0.9.0").is_none() && new("v0.8.9").is_none() && new("nightly").is_none());
        assert!(newer(&release("v1.0.0", "https://example.com/Notch.exe", &digest), "0.9.0").is_none());
        assert!(newer(&release("v1.0.0", &url, "md5:1"), "0.9.0").is_none());
        assert_eq!(hash(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn swaps_the_file() {
        let dir = std::env::temp_dir().join(format!("notch-update-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("Notch.exe");
        std::fs::write(&exe, "one").unwrap();
        put(&exe, b"two").unwrap();
        put(&exe, b"three").unwrap();
        assert!(std::fs::read(&exe).unwrap() == b"three" && std::fs::read(old_name(&exe)).unwrap() == b"two");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);
        assert!(put(&dir.join("not here\\Notch.exe"), b"x").is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Fetches the real latest release and checks it against what GitHub says it is.
    #[test]
    fn from_the_site() {
        if std::env::var_os("NOTCH_ONLINE").is_none() {
            return;
        }
        let v = online::get(LATEST, &[]).unwrap();
        let n = newer(&v, "0.1.0").unwrap();
        println!("{}: {} bytes", n.version, download(&n).unwrap().len());
        assert!(download(&New { digest: "0".repeat(64), ..n }).is_err());
    }
}
