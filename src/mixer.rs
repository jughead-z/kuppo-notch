//! The volume of each app that plays sound, like Windows' own volume mixer. Only levels are read here,
//! never the sound itself.
use crate::taskbar;
use std::collections::HashMap;
use windows::{
    Win32::{
        Foundation::{HWND, S_OK},
        Media::Audio::{Endpoints::IAudioMeterInformation, *},
        System::Com::*,
    },
    core::{Interface, Result},
};

pub const SYSTEM: &str = "system sounds";

#[derive(Clone, PartialEq, Debug)]
pub struct Voice {
    /// The same for all processes of an app.
    pub key: String,
    pub name: String,
    /// Where its icon comes from.
    pub open: String,
    pub face: String,
    pub volume: f32,
    pub mute: bool,
    /// How loud it is right now, before its volume.
    pub peak: f32,
    pub playing: bool,
}

struct Session {
    control: IAudioSessionControl2,
    pid: u32,
    system: bool,
}
/// Every app's sound, on every output: some, like Discord, may play somewhere else than the rest.
fn sessions() -> Result<Vec<Session>> {
    let mut out = vec![];
    unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let devices = all.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for i in 0..devices.GetCount()? {
            // One broken output must not hide the others.
            let list = || -> Result<IAudioSessionEnumerator> { devices.Item(i)?.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None)?.GetSessionEnumerator() };
            let Ok(list) = list() else { continue };
            for j in 0..list.GetCount().unwrap_or(0) {
                let Ok(control) = list.GetSession(j).and_then(|s| s.cast::<IAudioSessionControl2>()) else { continue };
                if control.GetState().is_ok_and(|s| s == AudioSessionStateExpired) {
                    continue;
                }
                let (pid, system) = (control.GetProcessId().unwrap_or(0), control.IsSystemSoundsSession() == S_OK);
                if system || (pid != 0 && pid != std::process::id()) {
                    out.push(Session { control, pid, system });
                }
            }
        }
    }
    Ok(out)
}

#[derive(Default)]
pub struct Mixer {
    names: HashMap<String, String>,
}
impl Mixer {
    /// Every app that has sound, those playing first.
    pub fn list(&mut self) -> Vec<Voice> {
        let mut out: Vec<Voice> = vec![];
        for s in sessions().unwrap_or_default() {
            let Some((key, open, face)) = key_of(&s) else { continue };
            let read = || -> Result<(f32, bool, f32, bool)> {
                unsafe {
                    let v: ISimpleAudioVolume = s.control.cast()?;
                    let peak = s.control.cast::<IAudioMeterInformation>().and_then(|m| m.GetPeakValue()).unwrap_or(0.);
                    Ok((v.GetMasterVolume()?, v.GetMute()?.as_bool(), peak, s.control.GetState()? == AudioSessionStateActive))
                }
            };
            let Ok((volume, mute, peak, playing)) = read() else { continue };
            let name = self.names.entry(key.clone()).or_insert_with(|| if s.system { "System sounds".into() } else { taskbar::name(&open) }).clone();
            join(&mut out, Voice { key, name, open, face, volume, mute, peak, playing });
        }
        out.sort_by_key(|v| (!v.playing, v.key == SYSTEM, v.name.to_lowercase()));
        out
    }
}
/// Apps with several processes, such as browsers, count as one.
fn join(all: &mut Vec<Voice>, v: Voice) {
    match all.iter_mut().find(|o| o.key == v.key) {
        Some(o) => {
            // What plays matters more than what is silent.
            if v.playing && !o.playing {
                (o.volume, o.mute) = (v.volume, v.mute);
            } else if v.playing == o.playing {
                (o.volume, o.mute) = (o.volume.max(v.volume), o.mute && v.mute);
            }
            (o.peak, o.playing) = (o.peak.max(v.peak), o.playing || v.playing);
        }
        None => all.push(v),
    }
}
fn key_of(s: &Session) -> Option<(String, String, String)> {
    if s.system {
        return Some((SYSTEM.into(), String::new(), String::new()));
    }
    taskbar::owner(HWND::default(), s.pid)
}

/// Sets all of an app's sound at once. Windows remembers it for the app, as its own mixer does.
pub fn set(key: &str, volume: f32, mute: bool) {
    for s in sessions().unwrap_or_default() {
        if key_of(&s).is_some_and(|k| k.0 == key)
            && let Ok(v) = s.control.cast::<ISimpleAudioVolume>()
        {
            unsafe {
                let _ = v.SetMasterVolume(volume.clamp(0., 1.), std::ptr::null());
                let _ = v.SetMute(mute, std::ptr::null());
            }
        }
    }
}

/// Mutes an app and leaves its volume as it is.
pub fn mute(key: &str, on: bool) {
    for s in sessions().unwrap_or_default() {
        if key_of(&s).is_some_and(|k| k.0 == key)
            && let Ok(v) = s.control.cast::<ISimpleAudioVolume>()
        {
            unsafe {
                let _ = v.SetMute(on, std::ptr::null());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn voice(key: &str, volume: f32, mute: bool, playing: bool) -> Voice {
        Voice { key: key.into(), name: key.into(), open: String::new(), face: String::new(), volume, mute, peak: 0.2, playing }
    }

    #[test]
    fn processes_of_an_app_become_one() {
        let mut all = vec![];
        for v in [voice("a", 0.3, true, false), voice("b", 1., false, false), voice("a", 0.6, false, true), voice("a", 0.9, true, false)] {
            join(&mut all, v);
        }
        assert_eq!(all.len(), 2);
        assert!(all[0].volume == 0.6 && !all[0].mute && all[0].playing);
    }

    /// Reads this PC, changes nothing.
    #[test]
    fn reads_the_apps() {
        crate::system::use_com();
        let all = Mixer::default().list();
        assert!(all.iter().all(|v| (0. ..=1.).contains(&v.volume) && !v.name.is_empty()));
        assert!(all.iter().enumerate().all(|(i, v)| all[..i].iter().all(|o| o.key != v.key)));
        println!("{} apps with sound", all.len());
    }

    /// With NOTCH_VOICE set to part of the name of a program that plays silence just for this test.
    #[test]
    fn changes_only_the_asked_app() {
        let Some(who) = std::env::var("NOTCH_VOICE").ok() else { return };
        crate::system::use_com();
        let mut m = Mixer::default();
        let mut look = || -> (Voice, Vec<(String, f32, bool)>) {
            let (mine, rest): (Vec<_>, Vec<_>) = m.list().into_iter().partition(|v| v.key.contains(&who));
            let mut rest: Vec<_> = rest.into_iter().map(|v| (v.key, v.volume, v.mute)).collect();
            rest.sort_by(|a, b| a.0.cmp(&b.0));
            (mine.into_iter().next().expect("the test program plays nothing"), rest)
        };
        let (before, others) = look();
        set(&before.key, 0.3, true);
        let (now, same) = look();
        set(&before.key, before.volume, before.mute);
        let (after, _) = look();
        assert!((now.volume - 0.3).abs() < 0.01 && now.mute && before.playing);
        assert!(others == same && after.volume == before.volume && after.mute == before.mute);
        println!("changed one app, {} others untouched", others.len());
    }
}
