//! Which apps use the microphone or the camera right now, and muting every microphone at once.
//!
//! Windows keeps a list of who uses them, the one behind its privacy settings; this only reads that list.
//! Nothing here opens a microphone or a camera.
use crate::{Event, Tx, system, taskbar};
use std::{
    path::Path,
    sync::Mutex,
    thread,
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, ERROR_SUCCESS},
        Media::Audio::{Endpoints::IAudioEndpointVolume, *},
        System::{
            Com::*,
            Diagnostics::ToolHelp::*,
            Registry::*,
            Threading::{CreateEventW, INFINITE, WaitForSingleObject},
        },
    },
    core::{HSTRING, PWSTR, Result},
};

/// An app, and what it uses.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Use {
    pub app: String,
    pub mic: bool,
    pub cam: bool,
}

const LIST: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore";

struct Key(HKEY);
impl Key {
    fn open(path: &str) -> Option<Self> {
        let mut k = HKEY::default();
        unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(path), None, KEY_READ, &mut k) }.is_ok().then_some(Self(k))
    }
    fn inside(&self) -> Vec<String> {
        let mut out = vec![];
        loop {
            let (mut b, mut n) = ([0u16; 512], 512);
            if unsafe { RegEnumKeyExW(self.0, out.len() as u32, Some(PWSTR(b.as_mut_ptr())), &mut n, None, None, None, None) } != ERROR_SUCCESS {
                return out;
            }
            out.push(String::from_utf16_lossy(&b[..n as usize]));
        }
    }
    fn number(&self, inside: &str, name: &str) -> Option<u64> {
        let (mut v, mut n) = (0u64, 8);
        let done = unsafe { RegGetValueW(self.0, &HSTRING::from(inside), &HSTRING::from(name), RRF_RT_REG_QWORD, None, Some((&raw mut v).cast()), Some(&mut n)) };
        done.is_ok().then_some(v)
    }
}
impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

/// The apps that began to use it and haven't stopped, as Windows writes them down.
fn using(what: &str) -> Vec<String> {
    let mut out = vec![];
    for (sub, desktop) in [("", false), ("\\NonPackaged", true)] {
        let Some(k) = Key::open(&format!("{LIST}\\{what}{sub}")) else { continue };
        for app in k.inside() {
            if k.number(&app, "LastUsedTimeStop") == Some(0) && k.number(&app, "LastUsedTimeStart").is_some_and(|t| t != 0) {
                out.push(if desktop { app.replace('#', "\\") } else { app });
            }
        }
    }
    out
}
/// The programs that run now, by file name.
fn running() -> Vec<String> {
    let mut out = vec![];
    unsafe {
        let Ok(all) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(all, &mut e).is_ok();
        while more {
            let n = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
            out.push(String::from_utf16_lossy(&e.szExeFile[..n]).to_lowercase());
            more = Process32NextW(all, &mut e).is_ok();
        }
        let _ = CloseHandle(all);
    }
    out
}
/// Leaves out Notch itself, whose listening has its own switch, and programs that crashed while they used it:
/// Windows never heard that those stopped.
fn real(app: &str, ours: &str, running: &[String]) -> bool {
    let file = Path::new(app).file_name().unwrap_or_default().to_string_lossy().to_lowercase();
    !app.eq_ignore_ascii_case(ours) && (!app.contains('\\') || running.contains(&file))
}
/// "Maker.Recorder_8wekyb3d8bbwe" without its maker and number, when Windows doesn't know a better name.
fn plain(package: &str) -> String {
    package.split('_').next().unwrap_or("").rsplit('.').next().unwrap_or("").into()
}
fn name(app: &str) -> String {
    if app.contains('\\') {
        return taskbar::name(app);
    }
    let known = taskbar::name(&format!("shell:AppsFolder\\{app}!App"));
    if known.is_empty() || known.contains('!') { plain(app) } else { known }
}
/// One entry per app, the camera first.
fn join(mics: Vec<String>, cams: Vec<String>, name: impl Fn(&str) -> String) -> Vec<Use> {
    let mut out: Vec<Use> = vec![];
    for (app, cam) in cams.into_iter().map(|a| (a, true)).chain(mics.into_iter().map(|a| (a, false))) {
        let app = name(&app);
        let i = out.iter().position(|u| u.app == app).unwrap_or_else(|| {
            out.push(Use { app, ..Default::default() });
            out.len() - 1
        });
        if cam { out[i].cam = true } else { out[i].mic = true }
    }
    out
}

pub fn wanted() -> bool {
    system::setting("UseLight")
}

/// Tells when an app starts or stops using them, or the microphones are muted somewhere else.
pub fn spawn(tx: Tx) {
    thread::spawn(move || {
        system::use_com();
        let ours = std::env::current_exe().unwrap_or_default().to_string_lossy().to_string();
        let changed = unsafe { CreateEventW(None, false, false, None) }.ok();
        let list = Key::open(LIST);
        let mut last = None;
        loop {
            // Asked for before looking, so that nothing in between is missed.
            if let (Some(k), Some(e)) = (&list, changed) {
                unsafe {
                    let _ = RegNotifyChangeKeyValue(k.0, true, REG_NOTIFY_CHANGE_NAME | REG_NOTIFY_CHANGE_LAST_SET | REG_NOTIFY_THREAD_AGNOSTIC, Some(e), true);
                }
            }
            let (mut mics, mut cams) = (using("microphone"), using("webcam"));
            if !(mics.is_empty() && cams.is_empty()) {
                let now = running();
                mics.retain(|a| real(a, &ours, &now));
                cams.retain(|a| real(a, &ours, &now));
            }
            let mute = muted();
            let busy = mute || !(mics.is_empty() && cams.is_empty());
            let now = ((mics, cams), mute);
            if last.as_ref() != Some(&now) {
                let (mics, cams) = now.0.clone();
                last = Some(now);
                tx.send(Event::InUse(join(mics, cams, name), mute));
            }
            // While something is going on, a crash or a switch elsewhere has to be noticed as well.
            let wait = if busy { 2000 } else if list.is_some() { 30_000 } else { INFINITE };
            match changed {
                Some(e) => _ = unsafe { WaitForSingleObject(e, wait) },
                None => thread::sleep(Duration::from_secs(5)),
            }
        }
    });
}

/// Every microphone that is plugged in, by its number.
fn mics() -> Result<Vec<(String, IAudioEndpointVolume)>> {
    unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let found = all.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
        let mut out = vec![];
        for i in 0..found.GetCount()? {
            let d = found.Item(i)?;
            let raw = d.GetId()?;
            let id = raw.to_string().unwrap_or_default();
            CoTaskMemFree(Some(raw.0.cast()));
            // One that can't be asked must not keep the others from being muted.
            if let Ok(v) = d.Activate(CLSCTX_ALL, None) {
                out.push((id, v));
            }
        }
        Ok(out)
    }
}
fn silent(v: &IAudioEndpointVolume) -> bool {
    unsafe { v.GetMute() }.is_ok_and(|m| m.as_bool())
}
/// Whether no microphone can hear anything.
pub fn muted() -> bool {
    mics().is_ok_and(|m| !m.is_empty() && m.iter().all(|m| silent(&m.1)))
}
/// Those muted from here, so that one the user had muted before stays that way.
static OURS: Mutex<Vec<String>> = Mutex::new(vec![]);
/// Which of these to switch: all that hear something, or those we muted; all of them when that is unknown.
fn which(on: bool, all: &[(String, bool)], ours: &[String]) -> Vec<usize> {
    let pick = |f: &dyn Fn(&(String, bool)) -> bool| all.iter().enumerate().filter(|m| f(m.1)).map(|m| m.0).collect::<Vec<_>>();
    if on {
        return pick(&|m| !m.1);
    }
    let known = pick(&|m| m.1 && ours.contains(&m.0));
    if known.is_empty() { pick(&|m| m.1) } else { known }
}
/// Mutes or unmutes them all, `None` for the other way round. Whether they are muted now; nothing when
/// there is no microphone or Windows refuses.
pub fn mute(on: Option<bool>) -> Option<bool> {
    // A copy that is only being tried out must not touch the real microphones.
    if crate::store::Store::trial().is_some() {
        return None;
    }
    let all = mics().ok().filter(|m| !m.is_empty())?;
    let now: Vec<(String, bool)> = all.iter().map(|m| (m.0.clone(), silent(&m.1))).collect();
    let on = on.unwrap_or(!now.iter().all(|m| m.1));
    let mut ours = OURS.lock().unwrap_or_else(|e| e.into_inner());
    let picked = which(on, &now, &ours);
    let mut done = true;
    for i in &picked {
        done &= unsafe { all[*i].1.SetMute(on, &crate::sound::OURS) }.is_ok();
    }
    if on { ours.extend(picked.iter().map(|i| now[*i].0.clone())) } else { ours.clear() }
    (done && all.iter().all(|m| silent(&m.1)) == on).then_some(on)
}
/// The same without keeping anyone waiting; the answer comes as an event.
pub fn mute_soon(tx: Tx, on: Option<bool>) {
    thread::spawn(move || {
        system::use_com();
        tx.send(Event::MicMuted(mute(on)));
    });
}

/// Opens Windows' own page about it.
pub fn open_settings(cam: bool) {
    system::open(if cam { "ms-settings:privacy-webcam" } else { "ms-settings:privacy-microphone" });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_who_uses_them() {
        let all = join(vec!["Chat".into(), "Recorder".into()], vec!["Chat".into()], |a| a.into());
        assert_eq!(all, [Use { app: "Chat".into(), mic: true, cam: true }, Use { app: "Recorder".into(), mic: true, cam: false }]);
        assert_eq!(plain("Maker.VoiceRecorder_8wekyb3d8bbwe"), "VoiceRecorder");
        let now = ["chat.exe".to_string()];
        assert!(real("C:\\Chat\\Chat.exe", "C:\\Notch.exe", &now) && real("Maker.App_123", "C:\\Notch.exe", &now));
        // Crashed, and Notch itself.
        assert!(!real("C:\\Old\\Gone.exe", "C:\\Notch.exe", &now) && !real("c:\\chat\\chat.exe", "C:\\Chat\\Chat.exe", &now));
    }
    #[test]
    fn unmutes_only_what_it_muted() {
        let m = |id: &str, mute| (id.to_string(), mute);
        assert_eq!(which(true, &[m("a", false), m("b", true)], &[]), [0]);
        assert_eq!(which(false, &[m("a", true), m("b", true)], &["a".into()]), [0]);
        // After a restart nobody knows, and staying silent would be worse.
        assert_eq!(which(false, &[m("a", true), m("b", true)], &[]), [0, 1]);
    }
    #[test]
    fn can_be_read_here() {
        system::use_com();
        // Only looks: what is in use on this PC is nobody's business in a test.
        println!("in use here: {} microphone, {} camera; muted: {}", using("microphone").len(), using("webcam").len(), muted());
        assert!(!running().is_empty());
    }
}
