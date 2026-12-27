//! Keeps the desktop's icons where they are. Putting the Windows bar away or back changes how much room the
//! desktop has, and Windows then spreads its icons anew and doesn't undo that later.
use crate::{record::log, store::Store, system};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        System::{Com::*, SystemInformation::GetTickCount64, Variant::VARIANT},
        UI::{Shell::Common::ITEMIDLIST, Shell::*, WindowsAndMessaging::*},
    },
    core::{Interface, Result},
};

type Places = BTreeMap<String, (i32, i32)>;

/// Where the icons were, for each size of the desktop. Stays on this PC.
#[derive(Serialize, Deserialize, Default)]
struct Memory {
    sizes: BTreeMap<String, Places>,
    /// How we left them after the last change. An icon that is elsewhere now was moved by the user.
    left: Option<Places>,
    /// Notch's own icon while an update replaces its file: its name, its place, and the size that was for.
    #[serde(default)]
    own: Option<(String, (i32, i32), String)>,
}
/// Held while icons are being put in place.
static ONE: Mutex<()> = Mutex::new(());
impl Memory {
    fn path() -> PathBuf {
        Store::path().with_file_name("icons.json")
    }
    /// It can be thrown away without harm, so a damaged file counts as none.
    fn load() -> Self {
        std::fs::read(Self::path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }
    fn save(&self) {
        let path = Self::path();
        let new = path.with_extension("new");
        let done = serde_json::to_vec(self).map_err(Into::into).and_then(|b| std::fs::write(&new, b)).and_then(|_| std::fs::rename(&new, &path));
        if let Err(e) = done {
            log(&format!("icons not remembered: {e}"));
        }
    }
}

struct Desktop(IFolderView2);
impl Desktop {
    /// `None` when Windows arranges the icons by itself, or shows none.
    fn open() -> Option<Self> {
        let find = || -> Result<IFolderView2> {
            unsafe {
                let all: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL)?;
                let mut h = 0;
                let d = all.FindWindowSW(&VARIANT::from(CSIDL_DESKTOP as i32), &VARIANT::default(), SWC_DESKTOP, &mut h, SWFO_NEEDDISPATCH)?;
                let browser: IShellBrowser = d.cast::<IServiceProvider>()?.QueryService(&SID_STopLevelBrowser)?;
                browser.QueryActiveShellView()?.cast()
            }
        };
        let view = find().inspect_err(|e| log(&format!("desktop icons not found: {e}"))).ok()?;
        let flags = unsafe { view.GetCurrentFolderFlags() }.ok()?;
        (flags & (FWF_AUTOARRANGE.0 | FWF_NOICONS.0) as u32 == 0).then_some(Self(view))
    }
    /// Every icon by its full name, and its number.
    fn read(&self) -> Result<Vec<(String, i32, (i32, i32))>> {
        unsafe {
            (0..self.0.ItemCount(SVGIO_ALLVIEW)?)
                .map(|i| {
                    let item: IShellItem = self.0.GetItem(i)?;
                    let name = item.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING)?;
                    let text = name.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(name.0 as _));
                    let id = self.0.Item(i)?;
                    let at = self.0.GetItemPosition(id);
                    CoTaskMemFree(Some(id as _));
                    at.map(|p| (text, i, (p.x, p.y)))
                })
                .collect()
        }
    }
    fn places(&self) -> Places {
        self.read().unwrap_or_default().into_iter().map(|(n, _, p)| (n, p)).collect()
    }
    fn spacing(&self) -> (i32, i32) {
        let mut p = POINT::default();
        let _ = unsafe { self.0.GetSpacing(&mut p) };
        (p.x.max(1), p.y.max(1))
    }
    /// Puts what isn't there yet in its place. `true` when nothing was left to do.
    fn put(&self, want: &Places) -> bool {
        let (_, step) = self.spacing();
        let mut done = true;
        for (name, i, at) in self.read().unwrap_or_default() {
            let Some(to) = want.get(&name).filter(|w| (w.0 - at.0).abs().max((w.1 - at.1).abs()) > step / 3) else { continue };
            done = false;
            unsafe {
                if let Ok(id) = self.0.Item(i) {
                    let ids = [id as *const ITEMIDLIST];
                    let _ = self.0.SelectAndPositionItems(1, ids.as_ptr(), Some(&POINT { x: to.0, y: to.1 }), SVSI_POSITIONITEM.0 as u32);
                    CoTaskMemFree(Some(id as _));
                }
            }
        }
        done
    }
}

/// How much room the desktop has.
fn room() -> RECT {
    let mut r = RECT::default();
    unsafe {
        let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some((&raw mut r).cast()), Default::default());
    }
    r
}
fn size(r: RECT) -> String {
    format!("{},{},{},{} {}", r.left, r.top, r.right, r.bottom, unsafe { GetSystemMetrics(SM_CMONITORS) })
}

/// Where the icons belong: those nobody touched go back to where they were at this size, the others stay
/// in the row and column they are in. The rows of another size are `rows` times as high.
fn wanted(before: &Places, left: Option<&Places>, there: Option<&Places>, rows: f32, bottom: i32) -> Places {
    let spot = |(name, at): (&String, &(i32, i32))| {
        let untouched = left.is_none_or(|l| l.get(name) == Some(at));
        let known = there.and_then(|t| t.get(name)).filter(|_| untouched).copied();
        let to = known.unwrap_or((at.0, (at.1 as f32 * rows).round() as i32));
        // Without room for it, it stays where Windows puts it.
        (known.is_some() || to.1 < bottom).then(|| (name.clone(), to))
    };
    before.iter().filter_map(spot).collect()
}

/// Makes a change that gives the desktop more or less room, and keeps the icons in their places.
pub fn keep(change: impl FnOnce()) {
    let _one = ONE.lock();
    system::use_com();
    let Some(d) = Desktop::open() else { return change() };
    let (before, old, (_, step)) = (d.places(), size(room()), d.spacing());
    change();
    // Windows takes a moment to spread them anew, if it does.
    let (start, mut last) = (Instant::now(), before.clone());
    loop {
        std::thread::sleep(Duration::from_millis(150));
        let now = d.places();
        let (still, moved) = (now == last, now != before);
        last = now;
        if start.elapsed() > Duration::from_millis(2500) || still && (moved || start.elapsed() > Duration::from_millis(900)) {
            break;
        }
    }
    let new = size(room());
    if new == old || before.is_empty() {
        return;
    }
    let mut m = Memory::load();
    // Without knowing how they were left, only a PC that has just started has them untouched for sure.
    let fresh = unsafe { GetTickCount64() } < 10 * 60 * 1000;
    let there = m.sizes.get(&new).filter(|_| m.left.is_some() || fresh);
    let want = wanted(&before, m.left.as_ref(), there, d.spacing().1 as f32 / step as f32, room().bottom - d.spacing().1);
    // An icon can be in another one's way at first.
    for _ in 0..4 {
        if d.put(&want) {
            break;
        }
        std::thread::sleep(Duration::from_millis(120));
    }
    m.sizes.insert(old, before);
    m.left = Some(d.places());
    m.save();
}
/// The same for a thread with windows: they keep answering meanwhile, or Windows would wait for them.
pub fn keep_aside(change: impl FnOnce() + Send + 'static) {
    let work = std::thread::spawn(move || keep(change));
    let mut msg = MSG::default();
    while !work.is_finished() {
        // Looking for messages also answers those sent directly.
        let _ = unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE) };
        std::thread::sleep(Duration::from_millis(10));
    }
}
/// Windows is about to end, so there is no time to put anything back. The next start does.
pub fn remember() {
    // On its own thread: while a message from Windows is being answered, asking the desktop isn't allowed.
    let work = std::thread::spawn(|| {
        system::use_com();
        let Some(before) = Desktop::open().map(|d| d.places()).filter(|p| !p.is_empty()) else { return };
        let mut m = Memory::load();
        m.sizes.insert(size(room()), before);
        m.left = None;
        m.save();
    });
    let start = Instant::now();
    while !work.is_finished() && start.elapsed() < Duration::from_millis(500) {
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// An update is about to replace `exe`. Windows takes the new file for another one and gives its icon the
/// next free place, so where it is now has to be remembered.
pub fn before_update(exe: &Path) {
    let _one = ONE.lock();
    system::use_com();
    let path = exe.to_string_lossy();
    let icon = Desktop::open().and_then(|d| d.places().into_iter().find(|(n, _)| n.eq_ignore_ascii_case(&path)));
    let mut m = Memory::load();
    m.own = icon.map(|(name, at)| (name, at, size(room())));
    m.save();
}
/// The update is through, or came to nothing: Notch's own icon goes back.
pub fn after_update() {
    if Memory::load().own.is_none() {
        return;
    }
    system::use_com();
    let start = Instant::now();
    loop {
        // The place was for the desktop's size back then, which the bar may still be changing.
        let timed_out = start.elapsed() > Duration::from_secs(15);
        let one = ONE.lock();
        let mut m = Memory::load();
        let Some((name, at, then)) = m.own.clone() else { return };
        if timed_out || then == size(room()) {
            m.own = None;
            if !timed_out && let Some(d) = Desktop::open() {
                let want = Places::from([(name.clone(), at)]);
                // The old file's icon is in the way until Windows notices that it's gone.
                for _ in 0..15 {
                    if d.put(&want) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
                // What was noted in between is the place Windows gave it.
                m.sizes.values_mut().for_each(|s| _ = s.remove(&name));
                if let (Some(left), Some(now)) = (&mut m.left, d.places().remove(&name)) {
                    left.insert(name, now);
                }
            }
            m.save();
            return;
        }
        drop(one);
        std::thread::sleep(Duration::from_millis(300));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn places(all: &[(&str, i32, i32)]) -> Places {
        all.iter().map(|(n, x, y)| (n.to_string(), (*x, *y))).collect()
    }

    /// Swaps a file on the real desktop the way an update does. Only with NOTCH_ICONS, and NOTCH_DATA for its notes.
    #[test]
    fn own_icon_keeps_its_place() {
        if std::env::var_os("NOTCH_ICONS").is_none() || Store::trial().is_none() {
            return;
        }
        system::use_com();
        let dir = PathBuf::from(std::env::var_os("USERPROFILE").unwrap()).join("Desktop");
        let exe = dir.join(format!("Kuppo test {}.exe", std::process::id()));
        let name = exe.to_string_lossy().into_owned();
        let old = exe.with_extension("old.exe");
        let d = Desktop::open().unwrap();
        let others = d.places();
        let wait = || std::thread::sleep(Duration::from_millis(1500));
        std::fs::write(&exe, "MZ").unwrap();
        wait();
        d.put(&Places::from([(name.clone(), (1184, 412))]));
        wait();
        let at = d.places().get(&name).copied();
        before_update(&exe);
        std::fs::rename(&exe, &old).unwrap();
        std::fs::write(&exe, "MZ").unwrap();
        wait();
        let moved = d.places().get(&name).copied();
        std::fs::remove_file(&old).unwrap();
        after_update();
        wait();
        let after = d.places().get(&name).copied();
        std::fs::remove_file(&exe).unwrap();
        wait();
        println!("put {at:?}, Windows made it {moved:?}, back at {after:?}");
        assert!(at.is_some() && moved != at && after == at);
        assert!(Memory::load().own.is_none() && d.places() == others);
    }

    #[test]
    fn icons_go_back_unless_moved() {
        // With the whole screen, "low" was in the last row; Windows' bar pushed it elsewhere.
        let whole = places(&[("top", 32, 2), ("low", 1760, 986), ("mine", 32, 84)]);
        let left = places(&[("top", 32, 2), ("low", 128, 758), ("mine", 32, 86)]);
        assert_eq!(wanted(&left, Some(&left), Some(&whole), 82. / 84., 998), whole);
        // One the user moved meanwhile, and a new one, stay in their rows.
        let now = places(&[("top", 32, 2), ("low", 128, 758), ("mine", 512, 422), ("new", 224, 170)]);
        let want = wanted(&now, Some(&left), Some(&whole), 82. / 84., 998);
        assert_eq!((want["low"], want["mine"], want["new"]), ((1760, 986), (512, 412), (224, 166)));
        // The first time there is nothing to go back to, and no room for the last row.
        let first = wanted(&whole, None, None, 84. / 82., 956);
        assert!(first["mine"] == (32, 86) && !first.contains_key("low"));
    }
}
