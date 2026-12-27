//! Lists microphones and speakers, and plays the short sounds for a saved clip and a new message.
use crate::{Event, Tx, system};
use std::{
    collections::VecDeque,
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::PROPERTYKEY,
        Media::{Audio::{Endpoints::*, *}, MediaFoundation::MFAudioFormat_Float},
        System::Com::*,
    },
    core::{BSTR, GUID, HSTRING, Result, implement},
};

#[derive(Clone, PartialEq)]
pub struct Device {
    pub id: String,
    pub name: String,
}

const FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 14 };
/// Saved in place of a device id when the clip sound is turned off.
pub const NONE: &str = "none";

fn all() -> Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

/// Every microphone (`eCapture`) or output (`eRender`) that is plugged in.
pub fn devices(flow: EDataFlow) -> Vec<Device> {
    let list = || -> Result<Vec<Device>> {
        unsafe {
            let found = all()?.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)?;
            let mut out = vec![];
            for i in 0..found.GetCount()? {
                let d = found.Item(i)?;
                let raw = d.GetId()?;
                let id = raw.to_string().unwrap_or_default();
                CoTaskMemFree(Some(raw.0.cast()));
                let name = d.OpenPropertyStore(STGM_READ)?.GetValue(&FRIENDLY_NAME)?;
                out.push(Device { id, name: String::from_utf16_lossy(&BSTR::try_from(&name)?) });
            }
            Ok(out)
        }
    };
    list().unwrap_or_default()
}

/// The id of the output Windows uses.
pub fn default_output() -> Option<String> {
    all().and_then(|a| unsafe { a.GetDefaultAudioEndpoint(eRender, eConsole) }).ok().map(|d| name_of(&d))
}

/// The output picked for the clip sound: a device id, `NONE`, or nothing for Windows' default.
pub fn chosen_output() -> Option<String> {
    system::text_setting("Output")
}

/// Marks volume changes that come from Notch itself.
pub const OURS: GUID = GUID::from_u128(0x6c1f3a52_0b7e_4d0c_9d35_2f8a4be1c907);

#[implement(IAudioEndpointVolumeCallback)]
struct Heard(Tx);
impl IAudioEndpointVolumeCallback_Impl for Heard_Impl {
    fn OnNotify(&self, d: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> Result<()> {
        // Our own slider shows where it is already.
        if let Some(d) = unsafe { d.as_ref() }
            && d.guidEventContext != OURS
        {
            self.0.send(Event::Volume(d.fMasterVolume, d.bMuted.as_bool()));
        }
        Ok(())
    }
}
fn name_of(d: &IMMDevice) -> String {
    unsafe {
        let Ok(raw) = d.GetId() else { return String::new() };
        let id = raw.to_string().unwrap_or_default();
        CoTaskMemFree(Some(raw.0.cast()));
        id
    }
}
/// Tells about every change of Windows' volume, also after another output is chosen.
pub fn watch_volume(tx: Tx) {
    thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let heard: IAudioEndpointVolumeCallback = Heard(tx).into();
        let mut now: Option<(String, IAudioEndpointVolume)> = None;
        loop {
            let device = all().and_then(|a| a.GetDefaultAudioEndpoint(eRender, eConsole)).ok();
            let id = device.as_ref().map(name_of);
            if id != now.as_ref().map(|n| n.0.clone()) {
                if let Some((_, old)) = now.take() {
                    let _ = old.UnregisterControlChangeNotify(&heard);
                }
                if let (Some(d), Some(id)) = (device, id)
                    && let Ok(v) = d.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
                    && v.RegisterControlChangeNotify(&heard).is_ok()
                {
                    now = Some((id, v));
                }
            }
            thread::sleep(Duration::from_secs(3));
        }
    });
}

/// How loud the PC is right now, for the wave in the notch. Windows only tells a level; the sound itself
/// is never read.
#[derive(Default)]
pub struct Level {
    meter: Option<IAudioMeterInformation>,
    looked: Option<Instant>,
    asked: Option<Instant>,
    peak: f32,
    wave: Wave,
}
impl Level {
    /// The height of each bar, 0 to 1.
    pub fn bars(&mut self) -> [f32; BARS] {
        // Asking takes longer than drawing, so only every other frame does.
        if self.asked.is_some_and(|t| t.elapsed() < Duration::from_millis(45)) {
            self.wave.add(self.peak);
            return self.wave.bars();
        }
        self.asked = Some(Instant::now());
        let old = self.looked.is_none_or(|t| t.elapsed() > Duration::from_secs(3));
        if old {
            // The output may have changed.
            self.looked = Some(Instant::now());
            self.meter = unsafe { all().and_then(|a| a.GetDefaultAudioEndpoint(eRender, eConsole)).and_then(|d| d.Activate(CLSCTX_ALL, None)).ok() };
        }
        let peak = self.meter.as_ref().and_then(|m| unsafe { m.GetPeakValue() }.ok()).unwrap_or(0.);
        self.peak = peak;
        self.wave.add(peak);
        self.wave.bars()
    }
}
pub const BARS: usize = 4;
#[derive(Default)]
struct Wave {
    /// The newest first.
    all: VecDeque<f32>,
    /// The loudest lately, so quiet songs move as much as loud ones.
    top: f32,
    /// A slow average: what stands out from it is the beat.
    calm: f32,
}
impl Wave {
    fn add(&mut self, peak: f32) {
        self.top = (self.top * 0.996).max(peak).max(0.02);
        let v = peak / self.top;
        self.calm += (v - self.calm) * 0.06;
        // Mostly the beat, partly the loudness itself; falls slower than it rises.
        let v = (v * 0.55 + (v - self.calm) * 1.5).clamp(0., 1.);
        let last = self.all.front().copied().unwrap_or(0.);
        self.all.push_front(if v > last { last + (v - last) * 0.75 } else { last + (v - last) * 0.28 });
        self.all.truncate(8);
    }
    /// The beat starts in the second bar and runs outwards.
    fn bars(&self) -> [f32; BARS] {
        [(2, 0.72), (0, 1.), (1, 0.86), (4, 0.6)].map(|(ago, k)| self.all.get(ago).copied().unwrap_or(0.) * k)
    }
}

/// Plays two soft notes in the background.
pub fn chime() {
    let output = chosen_output();
    if output.as_deref() == Some(NONE) {
        return;
    }
    thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = play(output, notes());
    });
}
/// A soft drop for a new message, where Windows plays its own sounds unless another output was picked.
pub fn drop() {
    let output = chosen_output().filter(|o| o != NONE);
    thread::spawn(move || unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = play(output, drops());
    });
}

const RATE: u32 = 48_000;

fn play(output: Option<String>, notes: Vec<f32>) -> Result<()> {
    unsafe {
        let devices = all()?;
        // An unplugged choice falls back to the default.
        let active = |d: &IMMDevice| d.GetState().is_ok_and(|s| s == DEVICE_STATE_ACTIVE);
        let device = match output.and_then(|id| devices.GetDevice(&HSTRING::from(id)).ok()).filter(active) {
            Some(d) => d,
            None => devices.GetDefaultAudioEndpoint(eRender, eConsole)?,
        };
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        let format = WAVEFORMATEXTENSIBLE {
            Format: WAVEFORMATEX {
                wFormatTag: 0xFFFE, // extensible
                nChannels: 2,
                nSamplesPerSec: RATE,
                nAvgBytesPerSec: RATE * 8,
                nBlockAlign: 8,
                wBitsPerSample: 32,
                cbSize: 22,
            },
            Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: 32 },
            dwChannelMask: 3,
            SubFormat: MFAudioFormat_Float,
        };
        let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 10_000_000, 0, (&raw const format).cast(), None)?;
        let render: IAudioRenderClient = client.GetService()?;
        let n = (notes.len() as u32).min(client.GetBufferSize()?);
        let buffer = std::slice::from_raw_parts_mut(render.GetBuffer(n)?.cast::<[f32; 2]>(), n as usize);
        for (out, s) in buffer.iter_mut().zip(notes) {
            *out = [s, s];
        }
        render.ReleaseBuffer(n, 0)?;
        client.Start()?;
        thread::sleep(Duration::from_millis(n as u64 * 1000 / RATE as u64 + 150));
        client.Stop()
    }
}

fn notes() -> Vec<f32> {
    let len = RATE as usize * 45 / 100;
    let note = |i: usize, from: usize, hz: f32| {
        let Some(i) = i.checked_sub(from) else { return 0. };
        let t = i as f32 / RATE as f32;
        (t * 400.).min(1.) * (-t * 14.).exp() * (t * hz * std::f32::consts::TAU).sin() * 0.12
    };
    let fade = |i: usize| ((len - i) as f32 / 2000.).min(1.);
    (0..len).map(|i| (note(i, 0, 880.) + note(i, 5_000, 1318.5)) * fade(i)).collect()
}

/// Two quick drops, the second higher; each starts a little low and lands on its note.
fn drops() -> Vec<f32> {
    let len = RATE as usize * 30 / 100;
    let mut out = vec![0f32; len];
    for (from, hz, loud) in [(0, 784., 0.075), (RATE as usize * 85 / 1000, 1174.7, 0.065)] {
        let mut turn = 0f32;
        for (i, o) in out[from..].iter_mut().enumerate() {
            let t = i as f32 / RATE as f32;
            turn += hz * (1. - 0.22 * (-t * 90.).exp()) / RATE as f32;
            let wave = (turn * std::f32::consts::TAU).sin() + 0.18 * (turn * 2. * std::f32::consts::TAU).sin();
            *o += (t * 350.).min(1.) * (-t * 24.).exp() * wave * loud;
        }
    }
    out.iter().enumerate().map(|(i, s)| s * ((len - i) as f32 / 2000.).min(1.)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wave_follows_the_beat() {
        let mut w = Wave::default();
        // A quiet song: a beat every 15 frames over a soft bed.
        let mut seen = vec![];
        for i in 0..300 {
            w.add(if i % 15 < 3 { 0.1 } else { 0.03 });
            if i > 150 {
                seen.push(w.bars()[1]);
            }
        }
        let (top, low) = seen.iter().fold((0f32, 1f32), |a, b| (a.0.max(*b), a.1.min(*b)));
        assert!(top > 0.7 && low < 0.3, "{low} to {top}");
        // Silence is still.
        (0..60).for_each(|_| w.add(0.));
        assert!(w.bars().iter().all(|b| *b < 0.01));
    }
    /// Reads this PC's level once, changes nothing.
    #[test]
    fn level_is_there() {
        system::use_com();
        assert!(Level::default().bars().iter().all(|b| (0. ..=1.).contains(b)));
    }

    /// One copy with NOTCH_DROP=play makes the sound, another with NOTCH_DROP=hear measures it.
    #[test]
    fn drop_is_heard() {
        let Some(how) = std::env::var_os("NOTCH_DROP") else { return };
        system::use_com();
        if how == "play" {
            std::thread::sleep(std::time::Duration::from_secs(1));
            super::drop();
            return std::thread::sleep(std::time::Duration::from_secs(1));
        }
        let (mut m, mut most, start) = (crate::mixer::Mixer::default(), 0f32, std::time::Instant::now());
        while start.elapsed().as_secs() < 3 {
            most = m.list().iter().filter(|v| v.open.contains("tests")).fold(most, |a, v| a.max(v.peak));
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        println!("loudest {most}");
        assert!(most > 0.02);
    }

    #[test]
    fn chime_is_soft_and_ends_quietly() {
        for n in [super::notes(), super::drops()] {
            let peak = n.iter().fold(0f32, |a, b| a.max(b.abs()));
            assert!(peak > 0.05 && peak < 0.25, "{peak}");
            assert!(n[0].abs() < 1e-3 && n[n.len() - 1].abs() < 1e-3);
        }
    }
}
