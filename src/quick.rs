//! What quick settings show and change: radios, the sound output, the screen's brightness, light or dark.
//! All of it may take a moment, so none of it runs where things are drawn.
use crate::{
    sound::{self, Device},
};
use windows::{
    Devices::{
        Bluetooth::{BluetoothConnectionStatus, BluetoothDevice},
        Enumeration::DeviceInformation,
        Radios::*,
    },
    Networking::Connectivity::NetworkInformation,
    Win32::{
        Devices::Display::*,
        Foundation::*,
        Graphics::Gdi::*,
        Media::Audio::eRender,
        System::{Com::*, Power::*, Registry::*},
        UI::WindowsAndMessaging::*,
    },
    core::{GUID, HSTRING, IUnknown, Interface, PCWSTR, w},
};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Wave {
    Wifi,
    Bluetooth,
}

/// A radio that is there, whether it is on, and what it is connected to.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct State {
    pub wifi: Option<bool>,
    pub bluetooth: Option<bool>,
    /// The name of the network, whichever kind it is.
    pub network: String,
    pub headphones: String,
    pub outputs: Vec<Output>,
    /// 0 to 1; nothing when the screen can't be asked.
    pub light: Option<f32>,
    pub dark: bool,
    pub plan: String,
}
#[derive(Clone, PartialEq, Debug)]
pub struct Output {
    pub id: String,
    pub name: String,
    pub on: bool,
}

fn radio(kind: Wave) -> Option<Radio> {
    let want = if kind == Wave::Wifi { RadioKind::WiFi } else { RadioKind::Bluetooth };
    Radio::GetRadiosAsync().and_then(|o| o.join()).ok()?.into_iter().find(|r| r.Kind() == Ok(want))
}
fn is_on(kind: Wave) -> Option<bool> {
    Some(radio(kind)?.State().ok()? == RadioState::On)
}
pub fn set_radio(kind: Wave, on: bool) -> bool {
    let _ = Radio::RequestAccessAsync().and_then(|o| o.join());
    let set = |r: Radio| r.SetStateAsync(if on { RadioState::On } else { RadioState::Off }).and_then(|o| o.join());
    radio(kind).is_some_and(|r| set(r) == Ok(RadioAccessStatus::Allowed))
}
fn connected() -> String {
    let name = || -> windows::core::Result<String> {
        let all = DeviceInformation::FindAllAsyncAqsFilter(&BluetoothDevice::GetDeviceSelectorFromConnectionStatus(BluetoothConnectionStatus::Connected)?)?.join()?;
        Ok(all.GetAt(0)?.Name()?.to_string_lossy())
    };
    name().unwrap_or_default()
}

/// "Speakers (Realtek Audio)" as "Speakers".
pub fn short(name: &str) -> &str {
    name.split(" (").next().filter(|s| !s.is_empty()).unwrap_or(name)
}
fn outputs() -> Vec<Output> {
    let now = sound::default_output();
    sound::devices(eRender).into_iter().map(|Device { id, name }| Output { on: Some(&id) == now.as_ref(), id, name }).collect()
}
/// Windows has no documented way to choose the output; every sound switcher uses this one.
pub fn set_output(id: &str) -> bool {
    const MAKER: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
    const POLICY: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);
    /// Where "set the default device" is in its table.
    const SET: usize = 13;
    unsafe {
        let Ok(it) = CoCreateInstance::<_, IUnknown>(&MAKER, None, CLSCTX_ALL) else { return false };
        let mut p = std::ptr::null_mut();
        if it.query(&POLICY, &mut p).is_err() || p.is_null() {
            return false;
        }
        // Holds the reference, and lets go of it at the end.
        let _held = IUnknown::from_raw(p);
        let table = *(p as *const *const usize);
        let set: extern "system" fn(*mut core::ffi::c_void, PCWSTR, i32) -> i32 = std::mem::transmute(*table.add(SET));
        let id = HSTRING::from(id);
        // For sound in general, for music, and for calls.
        // Every role has to be tried, so no short cut here.
        (0..3).map(|role| set(p, PCWSTR(id.as_ptr()), role) >= 0).fold(true, |a, b| a & b)
    }
}

/// Asks the main screen over its cable.
fn screen<T>(f: impl Fn(HANDLE) -> Option<T>) -> Option<T> {
    unsafe {
        let m = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
        let mut n = 0;
        GetNumberOfPhysicalMonitorsFromHMONITOR(m, &mut n).ok()?;
        let mut all = vec![PHYSICAL_MONITOR::default(); n as usize];
        GetPhysicalMonitorsFromHMONITOR(m, &mut all).ok()?;
        let out = all.iter().find_map(|p| f(p.hPhysicalMonitor));
        let _ = DestroyPhysicalMonitors(&all);
        out
    }
}
fn range(h: HANDLE) -> Option<(u32, u32, u32)> {
    let (mut least, mut now, mut most) = (0, 0, 0);
    let ok = unsafe { GetMonitorBrightness(h, &mut least, &mut now, &mut most) } != 0;
    (ok && most > least).then_some((least, now, most))
}
fn light() -> Option<f32> {
    screen(range).map(|(least, now, most)| now.saturating_sub(least) as f32 / (most - least) as f32)
}
pub fn set_light(v: f32) -> bool {
    screen(|h| {
        let (least, _, most) = range(h)?;
        let v = least + ((most - least) as f32 * v.clamp(0., 1.)).round() as u32;
        (unsafe { SetMonitorBrightness(h, v) } != 0).then_some(())
    })
    .is_some()
}

const LOOKS: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
fn dark() -> bool {
    let (mut v, mut n) = (1u32, 4u32);
    let _ = unsafe { RegGetValueW(HKEY_CURRENT_USER, LOOKS, w!("AppsUseLightTheme"), RRF_RT_REG_DWORD, None, Some((&raw mut v).cast()), Some(&mut n)) };
    v == 0
}
/// Windows' own light or dark setting, for apps and for Windows itself.
pub fn set_dark(on: bool) {
    let v = !on as u32;
    unsafe {
        for name in [w!("AppsUseLightTheme"), w!("SystemUsesLightTheme")] {
            let _ = RegSetKeyValueW(HKEY_CURRENT_USER, LOOKS, name, REG_DWORD.0, Some((&raw const v).cast()), 4);
        }
        // Apps that hang must not hold this up.
        SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, WPARAM(0), LPARAM(w!("ImmersiveColorSet").0 as isize), SMTO_ABORTIFHUNG, 200, None);
    }
}
fn plan() -> String {
    unsafe {
        let mut id = std::ptr::null_mut();
        if PowerGetActiveScheme(None, &mut id).is_err() {
            return String::new();
        }
        let mut b = [0u16; 128];
        let mut n = 256;
        let ok = PowerReadFriendlyName(None, Some(id), None, None, Some(b.as_mut_ptr().cast()), &mut n).is_ok();
        let _ = LocalFree(Some(HLOCAL(id.cast())));
        if ok { String::from_utf16_lossy(&b).trim_end_matches('\0').into() } else { String::new() }
    }
}

/// Keeps Windows' side of all this loaded. It goes away with the last thread that uses it otherwise,
/// and what is remembered of it here would then lead nowhere.
pub fn stay() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| _ = unsafe { CoIncrementMTAUsage() });
}

pub fn look() -> State {
    let bluetooth = is_on(Wave::Bluetooth);
    State {
        wifi: is_on(Wave::Wifi),
        bluetooth,
        network: NetworkInformation::GetInternetConnectionProfile().and_then(|p| p.ProfileName()).map(|n| n.to_string_lossy()).unwrap_or_default(),
        headphones: if bluetooth == Some(true) { connected() } else { String::new() },
        outputs: outputs(),
        light: light(),
        dark: dark(),
        plan: plan(),
    }
}

/// The name to greet.
pub fn user() -> String {
    static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    NAME.get_or_init(|| if crate::store::Store::trial().is_some() { "Sam".into() } else { std::env::var("USERNAME").unwrap_or_default() }).clone()
}
pub fn greeting(hour: i64) -> &'static str {
    match hour {
        5..12 => "Good morning",
        12..18 => "Good afternoon",
        _ => "Good evening",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only looks; changes nothing.
    #[test]
    fn looking_at_this_pc() {
        stay();
        let s = look();
        assert!(s.outputs.iter().filter(|o| o.on).count() <= 1);
        assert!(s.light.is_none_or(|l| (0. ..=1.).contains(&l)));
        println!("wifi {:?}, bluetooth {:?}, network {}, {} outputs, light {:?}, dark {}, plan {:?}", s.wifi, s.bluetooth, !s.network.is_empty(), s.outputs.len(), s.light, s.dark, s.plan);
    }
    /// Really sets things, each to what it is already. Only when asked to, with NOTCH_SAME.
    #[test]
    fn setting_the_same_again() {
        if std::env::var_os("NOTCH_SAME").is_none() {
            return;
        }
        stay();
        let old = look();
        if let Some(o) = old.outputs.iter().find(|o| o.on) {
            println!("output set: {}", set_output(&o.id));
        }
        if let Some(l) = old.light {
            println!("light set: {}", set_light(l));
        }
        for (w, on) in [(Wave::Wifi, old.wifi), (Wave::Bluetooth, old.bluetooth)] {
            if let Some(on) = on {
                println!("{w:?} set: {}", set_radio(w, on));
            }
        }
        let new = look();
        assert!(new.outputs == old.outputs && new.wifi == old.wifi && new.bluetooth == old.bluetooth);
        assert!((new.light.unwrap_or(0.) - old.light.unwrap_or(0.)).abs() < 0.02);
    }
    #[test]
    fn words() {
        assert_eq!([short("Speakers (Realtek(R) Audio)"), short("Headset"), short(" (x)")], ["Speakers", "Headset", " (x)"]);
        assert_eq!([4, 5, 12, 18, 23].map(greeting), ["Good evening", "Good morning", "Good afternoon", "Good evening", "Good evening"]);
    }
}
