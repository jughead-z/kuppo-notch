//! Battery readings for the HyperX Cloud III S Wireless and Attack Shark 2.4G dongles.
//! Packet layouts were documented by the HyperHeadset and Attack-Shark-Battery-KDE projects.
use crate::{Event, Tx, detect};
use hidapi::{HidApi, HidDevice};
use std::{
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Battery {
    pub level: u8,
    pub charging: bool,
}

/// This laptop's own battery; nothing on a PC without one.
pub fn laptop() -> Option<Battery> {
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut s) }.ok()?;
    parse_laptop(s.ACLineStatus, s.BatteryFlag, s.BatteryLifePercent)
}
/// Windows says 255 for what it doesn't know, and sets 128 when there is no battery.
fn parse_laptop(plugged: u8, flags: u8, level: u8) -> Option<Battery> {
    (flags & 128 == 0 && level <= 100).then_some(Battery { level, charging: plugged == 1 })
}

impl Battery {
    pub fn low(self) -> bool {
        !self.charging && self.level <= crate::LOW[0]
    }
    /// A battery as full as this one, with a bolt while it charges.
    pub fn icon(self) -> &'static str {
        const PLAIN: [&str; 11] = ["\u{E850}", "\u{E851}", "\u{E852}", "\u{E853}", "\u{E854}", "\u{E855}", "\u{E856}", "\u{E857}", "\u{E858}", "\u{E859}", "\u{E83F}"];
        const BOLT: [&str; 11] = ["\u{E85A}", "\u{E85B}", "\u{E85C}", "\u{E85D}", "\u{E85E}", "\u{E85F}", "\u{E860}", "\u{E861}", "\u{E862}", "\u{E83E}", "\u{EA93}"];
        let all = if self.charging { BOLT } else { PLAIN };
        all[(self.level.min(100) as usize + 5) / 10]
    }
}

const POLL: Duration = Duration::from_secs(60);
const RETRY: Duration = Duration::from_secs(10);
/// How often a headset that is off is asked, so that it shows soon after it is switched on.
const KNOCK: Duration = Duration::from_secs(4);
/// A sleeping mouse stops reporting; its last value stays believable for a while.
const MOUSE_STALE: Duration = Duration::from_secs(600);

fn open(vid: u16, pids: &[u16], usage_page: u16) -> Option<HidDevice> {
    let api = HidApi::new().ok()?;
    let info = api.device_list().find(|d| {
        d.vendor_id() == vid && pids.contains(&d.product_id()) && d.usage_page() == usage_page
    })?;
    info.open_device(&api).ok()
}

/// What the notch shows for a headset or mouse.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Slot {
    Battery(Battery),
    /// It's there, but doesn't tell its battery level.
    Connected,
}

/// Who found a device, most exact first.
#[derive(Clone, Copy)]
pub enum Source {
    Known,
    Logitech,
    Windows,
    Presence,
}

/// Collects findings about one kind of device and tells the UI the best one when it changes.
#[derive(Clone)]
pub struct Slots {
    tx: Tx,
    make: fn(Option<Slot>) -> Event,
    found: Arc<Mutex<[Option<Slot>; 4]>>,
}
impl Slots {
    pub fn set(&self, source: Source, s: Option<Slot>) {
        let mut found = self.found.lock().unwrap();
        let best = |f: &[Option<Slot>; 4]| f.iter().flatten().next().copied();
        let old = best(&found);
        found[source as usize] = s;
        if best(&found) != old {
            self.tx.send((self.make)(best(&found)));
        }
    }
}

struct Reporter(Slots);
impl Reporter {
    fn set(&self, b: Option<Battery>) {
        self.0.set(Source::Known, b.map(Slot::Battery));
    }
}

pub fn spawn(tx: Tx) {
    let slots = |make| Slots { tx: tx.clone(), make, found: Arc::default() };
    let (headset, mouse) = (slots(Event::Headset), slots(Event::Mouse));
    detect::spawn(headset.clone(), mouse.clone());
    thread::spawn(move || run(Reporter(headset), headset_session));
    thread::spawn(move || run(Reporter(mouse), mouse_session));
}

fn run(r: Reporter, session: fn(&Reporter) -> Option<()>) {
    loop {
        session(&r);
        r.set(None);
        thread::sleep(RETRY);
    }
}

/// Returns when the dongle is missing or unplugged.
fn headset_session(r: &Reporter) -> Option<()> {
    let dev = open(0x03f0, &[0x06be, 0x02cc], 0x01c0)?;
    let (mut level, mut charging) = (None, false);
    let mut asked: Option<Instant> = None;
    // Questions in a row without a reply.
    let mut missed = 0;
    let mut buf = [0u8; 64];
    loop {
        if asked.is_none_or(|t| t.elapsed() >= if missed > 0 { KNOCK } else { POLL }) {
            // One reply may get lost; without a second one the headset is off.
            if missed > 1 {
                r.set(None);
                level = None;
            }
            missed += 1;
            for cmd in [0x48u8, 0x06] {
                let mut p = [0u8; 64];
                p[..6].copy_from_slice(&[0x0c, 0x02, 0x03, 0x01, 0x00, cmd]);
                dev.write(&p).ok()?;
                thread::sleep(Duration::from_millis(60));
            }
            asked = Some(Instant::now());
        }
        let n = dev.read_timeout(&mut buf, 2000).ok()?;
        if n < 7 {
            continue;
        }
        match (buf[0], buf[4], buf[5]) {
            (0x0c, _, 0x06) => {
                missed = 0;
                level = (buf[6] <= 100).then_some(buf[6]);
            }
            (0x0c, _, 0x48) => charging = matches!(buf[6], 1 | 2),
            (0x0d, 1, v) => level = (v <= 100).then_some(v),
            (0x0d, 10, v) => charging = matches!(v, 1 | 2),
            _ => continue,
        }
        r.set(level.map(|level| Battery { level, charging }));
    }
}

fn mouse_session(r: &Reporter) -> Option<()> {
    let dev = open(0x1d57, &[0xfa60], 0x000a)?;
    let mut seen = Instant::now();
    let mut buf = [0u8; 64];
    loop {
        let n = dev.read_timeout(&mut buf, 5000).ok()?;
        if let Some(b) = parse_mouse(&buf[..n]) {
            seen = Instant::now();
            r.set(Some(b));
        } else if seen.elapsed() > MOUSE_STALE {
            r.set(None);
        }
    }
}

/// `03 xx 40 ST NN`, pushed every ~2 s. The second byte varies per unit.
fn parse_mouse(f: &[u8]) -> Option<Battery> {
    match *f {
        [0x03, _, 0x40 | 0x41, st @ (1 | 3), level @ 0..=100, ..] => {
            Some(Battery { level, charging: st == 3 })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn best_source_wins() {
        let (tx, rx) = std::sync::mpsc::channel();
        let s = Slots { tx: Tx(tx), make: Event::Mouse, found: Arc::default() };
        let got = || rx.try_iter().map(|e| if let Event::Mouse(m) = e { m } else { panic!() }).collect::<Vec<_>>();
        let b = Slot::Battery(Battery { level: 60, charging: false });
        s.set(Source::Presence, Some(Slot::Connected));
        s.set(Source::Known, Some(b));
        s.set(Source::Presence, None);
        s.set(Source::Presence, Some(Slot::Connected));
        s.set(Source::Known, None);
        assert_eq!(got(), [Some(Slot::Connected), Some(b), Some(Slot::Connected)]);
    }

    #[test]
    fn laptop_battery() {
        let b = |level, charging| Some(Battery { level, charging });
        assert_eq!(parse_laptop(0, 1, 87), b(87, false));
        assert_eq!(parse_laptop(1, 9, 40), b(40, true));
        // No battery, and one Windows knows nothing about yet.
        assert_eq!(parse_laptop(1, 128, 255), None);
        assert_eq!(parse_laptop(255, 255, 255), None);
        assert_eq!(parse_laptop(0, 0, 255), None);
        let icon = |level, charging| Battery { level, charging }.icon();
        assert_eq!([icon(0, false), icon(4, false), icon(50, false), icon(100, false), icon(100, true)], ["\u{E850}", "\u{E850}", "\u{E855}", "\u{E83F}", "\u{EA93}"]);
    }

    #[test]
    fn mouse_frames() {
        let b = |level, charging| Some(Battery { level, charging });
        assert_eq!(parse_mouse(&[3, 0xb1, 0x40, 1, 0x5b]), b(91, false));
        assert_eq!(parse_mouse(&[3, 0xe5, 0x40, 3, 100]), b(100, true));
        assert_eq!(parse_mouse(&[3, 0xe5, 0x01, 0, 0]), None); // link-blink frame, not 0%
        assert_eq!(parse_mouse(&[3, 0xe5, 0x40, 1, 200]), None);
        assert_eq!(parse_mouse(&[]), None);
    }
}
