//! Finds mice and headsets that aren't in `battery.rs`: Bluetooth ones through Windows, Logitech
//! wireless ones through HID++, and otherwise just whether something is connected.
//! Everything here only asks questions; no device setting is ever changed.
use crate::battery::{Battery, Slot, Slots, Source};
use hidapi::{HidApi, HidDevice};
use std::{
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Devices::{DeviceAndDriverInstallation::*, Properties::DEVPROPTYPE},
        Foundation::{DEVPROPKEY, PROPERTYKEY},
        Media::Audio::*,
        System::Com::*,
    },
    core::{GUID, HSTRING, PCWSTR, Result},
};

const POLL: Duration = Duration::from_secs(30);
/// How often to look whether sound goes to a headset now, which costs next to nothing.
const GLANCE: Duration = Duration::from_secs(3);

pub fn spawn(headset: Slots, mouse: Slots) {
    let (h, m) = (headset.clone(), mouse.clone());
    thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        // Windows learns the battery a moment after the headset connects.
        let (mut worn, mut looked, mut soon) = (false, None::<Instant>, 0);
        loop {
            let now = headset_is_output().unwrap_or(false);
            if std::mem::replace(&mut worn, now) != now {
                headset.set(Source::Presence, now.then_some(Slot::Connected));
                soon = 3;
            }
            if soon > 0 || looked.is_none_or(|t| t.elapsed() >= POLL) {
                (looked, soon) = (Some(Instant::now()), (soon - 1).max(0));
                let (b, connected) = from_windows(&nodes());
                headset.set(Source::Windows, b.0.map(Slot::Battery));
                mouse.set(Source::Windows, b.1.map(Slot::Battery));
                mouse.set(Source::Presence, connected.then_some(Slot::Connected));
            }
            thread::sleep(GLANCE);
        }
    });
    thread::spawn(move || {
        let mut before = (None, None);
        loop {
            let found = logitech();
            // One answer may get lost; without a second one the device is off.
            h.set(Source::Logitech, found.0.or(before.0).map(Slot::Battery));
            m.set(Source::Logitech, found.1.or(before.1).map(Slot::Battery));
            before = found;
            thread::sleep(POLL * 2);
        }
    });
}

// ---- What Windows knows ----

/// The parts of a Windows device entry that matter here. One gadget has several entries,
/// tied together by `container`.
#[derive(Default, Clone)]
struct Node {
    container: u128,
    kind: Kind,
    battery: Option<u8>,
    connected: Option<bool>,
}
#[derive(Default, Clone, Copy, PartialEq, Debug)]
enum Kind {
    Mouse,
    Audio,
    #[default]
    Other,
}

fn property(dev: u32, fmtid: u128, pid: u32) -> Option<Vec<u8>> {
    let key = DEVPROPKEY { fmtid: GUID::from_u128(fmtid), pid };
    let (mut kind, mut buf) = (DEVPROPTYPE::default(), [0u8; 256]);
    let mut n = buf.len() as u32;
    let r = unsafe { CM_Get_DevNode_PropertyW(dev, &key, &mut kind, Some(buf.as_mut_ptr()), &mut n, 0) };
    (r == CR_SUCCESS && n > 0).then(|| buf[..n as usize].to_vec())
}

fn nodes() -> Vec<Node> {
    const CONTAINER: u128 = 0x8c7ed206_3f8a_4827_b3ab_ae9e1faefc6c;
    const DEVICE: u128 = 0xa45c254e_df1c_4efd_8020_67d146a850e0;
    const BLUETOOTH: u128 = 0x104ea319_6ee2_4701_bd47_8ddbf425bbe5;
    const LINK: u128 = 0x83da6326_97a6_4088_9453_a1923f573b29;
    const MOUSE_CLASS: GUID = GUID::from_u128(0x4d36e96f_e325_11ce_bfc1_08002be10318);
    const AUDIO_CLASS: GUID = GUID::from_u128(0xc166523c_fe0c_4a94_a586_f1a80cfbbf3e);
    let guid = |b: Vec<u8>| <[u8; 16]>::try_from(b).ok().map(|b| unsafe { std::mem::transmute::<[u8; 16], GUID>(b) });

    let mut out = vec![];
    for family in ["BTHENUM", "BTHLE", "BTHLEDEVICE", "HID", "SWD"] {
        for id in ids(family) {
            let mut dev = 0;
            if unsafe { CM_Locate_DevNodeW(&mut dev, PCWSTR(id.as_ptr()), CM_LOCATE_DEVNODE_NORMAL) } != CR_SUCCESS {
                continue;
            }
            let Some(container) = property(dev, CONTAINER, 2).and_then(guid) else { continue };
            let class = property(dev, DEVICE, 10).and_then(guid);
            out.push(Node {
                container: container.to_u128(),
                kind: match class {
                    Some(MOUSE_CLASS) => Kind::Mouse,
                    Some(AUDIO_CLASS) => Kind::Audio,
                    _ => Kind::Other,
                },
                battery: property(dev, BLUETOOTH, 2).map(|b| b[0]).filter(|&b| b <= 100),
                connected: property(dev, LINK, 15).map(|b| b[0] != 0),
            });
        }
    }
    out
}

/// Ids of the present devices of one family, each ending in a zero.
fn ids(family: &str) -> Vec<Vec<u16>> {
    unsafe {
        let (family, flags) = (HSTRING::from(family), CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT);
        let mut n = 0;
        if CM_Get_Device_ID_List_SizeW(&mut n, &family, flags) != CR_SUCCESS || n == 0 {
            return vec![];
        }
        let mut buf = vec![0u16; n as usize + 64];
        if CM_Get_Device_ID_ListW(&family, &mut buf, flags) != CR_SUCCESS {
            return vec![];
        }
        buf.split(|&c| c == 0).filter(|s| !s.is_empty()).map(|s| [s, &[0]].concat()).collect()
    }
}

/// Battery of the first connected headset and mouse, and whether there is any mouse.
fn from_windows(nodes: &[Node]) -> ((Option<Battery>, Option<Battery>), bool) {
    let find = |kind| {
        nodes.iter().find_map(|n| {
            let level = n.battery?;
            let mut same = nodes.iter().filter(|o| o.container == n.container);
            let away = same.clone().any(|o| o.connected == Some(false));
            (!away && same.any(|o| o.kind == kind)).then_some(Battery { level, charging: false })
        })
    };
    ((find(Kind::Audio), find(Kind::Mouse)), nodes.iter().any(|n| n.kind == Kind::Mouse))
}

/// True when sound, or calls, go to something Windows calls a headset or headphones.
fn headset_is_output() -> Result<bool> {
    const FORM_FACTOR: PROPERTYKEY =
        PROPERTYKEY { fmtid: GUID::from_u128(0x1da5d803_d492_4edd_8c23_e0c0ffee7f0e), pid: 0 };
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        for role in [eConsole, eCommunications] {
            let Ok(d) = devices.GetDefaultAudioEndpoint(eRender, role) else { continue };
            let v = d.OpenPropertyStore(STGM_READ)?.GetValue(&FORM_FACTOR)?;
            if u32::try_from(&v).is_ok_and(|f| f == Headphones.0 as u32 || f == Headset.0 as u32) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

// ---- Logitech HID++ 2.0 ----

const LONG: u8 = 0x11;
/// Marks our own questions, so answers to Logitech's app aren't mistaken for ours.
const ME: u8 = 0x0a;

/// Battery of the first Logitech headset and mouse that answer.
fn logitech() -> (Option<Battery>, Option<Battery>) {
    let mut found = (None, None);
    let Ok(api) = HidApi::new() else { return found };
    for info in api.device_list() {
        // The vendor channel that carries 20-byte messages, on mice and on headset dongles.
        let channel = matches!((info.usage_page(), info.usage()), (0xff00, 2) | (0xff43, 0x0202));
        if info.vendor_id() != 0x046d || !channel {
            continue;
        }
        let Ok(dev) = info.open_device(&api) else { continue };
        // 0xff is the device itself; 1 to 6 are devices paired to a receiver.
        for index in [0xff, 1, 2, 3, 4, 5, 6] {
            let mut ask = |feature, function, args: &[u8]| question(&dev, index, feature, function, args);
            if let Some((kind, b)) = logitech_device(&mut ask) {
                match kind {
                    Kind::Audio => found.0 = found.0.or(Some(b)),
                    Kind::Mouse => found.1 = found.1.or(Some(b)),
                    Kind::Other => {}
                }
            }
        }
    }
    found
}

/// Looks up what a device is and its battery. `ask` takes a feature's position, a function and arguments.
fn logitech_device(ask: &mut dyn FnMut(u8, u8, &[u8]) -> Option<[u8; 16]>) -> Option<(Kind, Battery)> {
    // Position of a feature on this device; 0 means it doesn't have it.
    let place = |ask: &mut dyn FnMut(u8, u8, &[u8]) -> Option<[u8; 16]>, id: u16| {
        ask(0, 0, &id.to_be_bytes()).map(|a| a[0]).filter(|&p| p != 0)
    };
    let name = place(ask, 0x0005)?;
    let kind = match ask(name, 2, &[])?[0] {
        3 | 4 | 5 => Kind::Mouse, // mouse, touchpad, trackball
        8 => Kind::Audio,
        _ => return None,
    };
    if let Some(p) = place(ask, 0x1004) {
        let a = ask(p, 1, &[])?;
        // Some devices only know rough steps, given as bits: critical, low, good, full.
        let level = match (a[0], a[1]) {
            (1..=100, _) => a[0],
            (_, 8) => 100,
            (_, 4) => 50,
            (_, 2) => 20,
            (_, 1) => 5,
            _ => return None,
        };
        return Some((kind, Battery { level, charging: matches!(a[2], 1..=3) }));
    }
    let p = place(ask, 0x1000)?;
    let a = ask(p, 0, &[])?;
    (1..=100).contains(&a[0]).then_some((kind, Battery { level: a[0], charging: matches!(a[2], 1..=4) }))
}

/// Asks one question and waits briefly for its answer. `None` when the device is absent, asleep or refuses.
fn question(dev: &HidDevice, index: u8, feature: u8, function: u8, args: &[u8]) -> Option<[u8; 16]> {
    let mut m = [0u8; 20];
    m[..4].copy_from_slice(&[LONG, index, feature, function << 4 | ME]);
    m[4..4 + args.len()].copy_from_slice(args);
    dev.write(&m).ok()?;
    let (t, mut buf) = (Instant::now(), [0u8; 64]);
    while t.elapsed() < Duration::from_millis(400) {
        let n = dev.read_timeout(&mut buf, 100).ok()?;
        match answer(&m, &buf[..n]) {
            Some(Ok(a)) => return Some(a),
            Some(Err(())) => return None,
            None => {}
        }
    }
    None
}

/// Matches a received message to our question: the answer, a refusal, or something unrelated.
fn answer(asked: &[u8; 20], got: &[u8]) -> Option<std::result::Result<[u8; 16], ()>> {
    match *got {
        [_, i, 0xff | 0x8f, f, c, ..] if i == asked[1] && f == asked[2] && c == asked[3] => Some(Err(())),
        [LONG, i, f, c, ref rest @ ..] if i == asked[1] && f == asked[2] && c == asked[3] => {
            Some(Ok(rest.get(..16)?.try_into().unwrap()))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(container: u128, kind: Kind, battery: Option<u8>, connected: Option<bool>) -> Node {
        Node { container, kind, battery, connected }
    }

    #[test]
    fn bluetooth_battery_goes_to_the_right_gadget() {
        let mut n = vec![
            node(1, Kind::Other, Some(70), Some(true)),
            node(1, Kind::Audio, None, None),
            node(2, Kind::Other, Some(40), Some(true)),
            node(2, Kind::Mouse, None, None),
            node(3, Kind::Other, Some(9), Some(true)), // a phone: neither
        ];
        let ((h, m), any) = from_windows(&n);
        assert_eq!((h.unwrap().level, m.unwrap().level, any), (70, 40, true));
        // Paired but switched off: Windows still remembers the last level.
        n[0].connected = Some(false);
        assert!(from_windows(&n).0.0.is_none());
        assert!(!from_windows(&n[..2]).1);
    }

    /// Follows the published HID++ 2.0 layout; not yet tried on real Logitech hardware.
    #[test]
    fn logitech_battery() {
        let device = |kind: u8, feature: u16, status: [u8; 3]| {
            move |f: u8, function: u8, args: &[u8]| {
                let mut a = [0; 16];
                match (f, function) {
                    (0, 0) => {
                        let id = u16::from_be_bytes([args[0], args[1]]);
                        a[0] = if id == 5 { 3 } else if id == feature { 6 } else { 0 };
                    }
                    (3, 2) => a[0] = kind,
                    (6, _) => a[..3].copy_from_slice(&status),
                    _ => return None,
                }
                Some(a)
            }
        };
        let b = |level, charging| Battery { level, charging };
        assert_eq!(logitech_device(&mut device(3, 0x1004, [83, 8, 0])), Some((Kind::Mouse, b(83, false))));
        assert_eq!(logitech_device(&mut device(8, 0x1004, [0, 4, 1])), Some((Kind::Audio, b(50, true))));
        assert_eq!(logitech_device(&mut device(3, 0x1000, [55, 50, 0])), Some((Kind::Mouse, b(55, false))));
        assert_eq!(logitech_device(&mut device(0, 0x1004, [83, 8, 0])), None); // a keyboard
    }

    #[test]
    fn logitech_answers() {
        let mut asked = [0u8; 20];
        asked[..4].copy_from_slice(&[LONG, 1, 6, 0x1a]);
        let mut got = asked;
        got[4] = 83;
        assert_eq!(answer(&asked, &got).unwrap().unwrap()[0], 83);
        got[3] = 0x11; // someone else's question
        assert!(answer(&asked, &got).is_none());
        assert_eq!(answer(&asked, &[LONG, 1, 0xff, 6, 0x1a, 5]), Some(Err(())));
        assert!(answer(&asked, &[]).is_none());
    }

    /// Prints what detection sees on this PC: `cargo test detects_here -- --nocapture`
    #[test]
    fn detects_here() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let n = nodes();
        let count = |k| n.iter().filter(|n| n.kind == k).count();
        println!("{} entries, {} mice, {} audio", n.len(), count(Kind::Mouse), count(Kind::Audio));
        println!("Windows: {:?}, headset is output: {:?}, Logitech: {:?}", from_windows(&n), headset_is_output(), logitech());
    }
}
