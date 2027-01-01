//! Now-playing info and controls through the Windows media session API.
use crate::{Event, Tx};
use std::{
    sync::mpsc::{Receiver, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};
use windows::{
    Media::Control::{
        GlobalSystemMediaTransportControlsSession as Session,
        GlobalSystemMediaTransportControlsSessionManager as Manager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
    },
    Storage::Streams::{DataReader, IRandomAccessStreamReference},
    Win32::{
        Graphics::Imaging::*,
        System::{Com::*, SystemInformation::GetSystemTimeAsFileTime},
    },
    core::Result,
};

#[derive(Clone, Debug)]
pub struct Track {
    pub title: String,
    pub artist: String,
    pub playing: bool,
    /// Seconds, valid at `at`. `length` is 0 when the player doesn't say.
    pub position: f64,
    pub length: f64,
    /// The player lets others change the position.
    pub seeks: bool,
    pub at: Instant,
}
impl Track {
    pub fn now(&self) -> f64 {
        let p = self.position + if self.playing { self.at.elapsed().as_secs_f64() } else { 0.0 };
        p.clamp(0.0, self.length)
    }
}

pub const COVER: u32 = 256;
pub struct Cover {
    pub pixels: Vec<u8>,
    pub accent: [f32; 3],
}

#[derive(Clone, Copy)]
pub enum Command {
    Previous,
    Toggle,
    Next,
    /// To this many seconds from the start.
    Seek(f64),
}

pub fn spawn(tx: Tx, commands: Receiver<Command>) {
    thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let mut manager = None;
        let (mut key, mut art_bytes, mut art_tries) = (String::new(), Vec::new(), 0);
        loop {
            let command = match commands.recv_timeout(Duration::from_millis(500)) {
                Ok(c) => Some(c),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            if manager.is_none() {
                manager = Manager::RequestAsync().and_then(|o| o.join()).ok();
            }
            let Some(session) = manager.as_ref().and_then(pick) else {
                tx.send(Event::Track(None));
                continue;
            };
            if let Some(c) = command {
                let _ = match c {
                    Command::Previous => session.TrySkipPreviousAsync(),
                    Command::Toggle => session.TryTogglePlayPauseAsync(),
                    Command::Next => session.TrySkipNextAsync(),
                    Command::Seek(s) => session.GetTimelineProperties().and_then(|t| t.StartTime()).and_then(|t| session.TryChangePlaybackPositionAsync(t.duration + (s * 1e7) as i64)),
                }
                .and_then(|o| o.join());
                thread::sleep(Duration::from_millis(80));
            }
            let Ok((track, thumb)) = read(&session) else {
                tx.send(Event::Track(None));
                continue;
            };
            let new_key = format!("{}\n{}", track.title, track.artist);
            // Players often publish the title before the artwork, so keep looking for a few seconds.
            if new_key != key {
                key = new_key;
                art_tries = 8;
            }
            tx.send(Event::Track(Some(track)));
            if art_tries > 0 {
                art_tries -= 1;
                let bytes = thumb.and_then(|t| read_all(&t).ok()).unwrap_or_default();
                if bytes != art_bytes && (!bytes.is_empty() || art_tries == 0) {
                    let cover = if bytes.is_empty() { None } else { decode(&bytes, from_spotify(&session)).ok() };
                    art_bytes = bytes;
                    tx.send(Event::Cover(cover));
                }
            }
        }
    });
}

fn playing(s: &Session) -> bool {
    s.GetPlaybackInfo().and_then(|p| p.PlaybackStatus()).is_ok_and(|s| s == Status::Playing)
}

/// The session Windows considers current, unless it's paused while another one plays.
fn pick(m: &Manager) -> Option<Session> {
    let current = m.GetCurrentSession().ok();
    if current.as_ref().is_some_and(playing) {
        return current;
    }
    m.GetSessions().ok().and_then(|l| l.into_iter().find(playing)).or(current)
}

fn read(s: &Session) -> Result<(Track, Option<IRandomAccessStreamReference>)> {
    let p = s.TryGetMediaPropertiesAsync()?.join()?;
    let t = s.GetTimelineProperties()?;
    let secs = |ticks: i64| ticks as f64 / 1e7;
    let playing = playing(s);
    let start = secs(t.StartTime()?.duration);
    let length = (secs(t.EndTime()?.duration) - start).max(0.0);
    let mut position = secs(t.Position()?.duration) - start;
    let updated = t.LastUpdatedTime()?.universal_time;
    if playing && updated > 0 {
        let f = unsafe { GetSystemTimeAsFileTime() };
        let now = ((f.dwHighDateTime as i64) << 32) | f.dwLowDateTime as i64;
        position += secs(now - updated).max(0.0);
    }
    let track = Track {
        title: p.Title()?.to_string_lossy(),
        artist: p.Artist()?.to_string_lossy(),
        playing,
        position,
        length,
        seeks: length > 0. && s.GetPlaybackInfo().and_then(|p| p.Controls()).and_then(|c| c.IsPlaybackPositionEnabled()).unwrap_or(false),
        at: Instant::now(),
    };
    Ok((track, p.Thumbnail().ok()))
}

fn read_all(r: &IRandomAccessStreamReference) -> Result<Vec<u8>> {
    let stream = r.OpenReadAsync()?.join()?;
    let size = stream.Size()?.min(16 << 20) as u32;
    let reader = DataReader::CreateDataReader(&stream)?;
    let n = reader.LoadAsync(size)?.join()?;
    let mut v = vec![0; n as usize];
    reader.ReadBytes(&mut v)?;
    Ok(v)
}

fn from_spotify(s: &Session) -> bool {
    s.SourceAppUserModelId().is_ok_and(|id| id.to_string_lossy().contains("Spotify"))
}

fn decode(bytes: &[u8], spotify: bool) -> Result<Cover> {
    unsafe {
        let f: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = f.CreateStream()?;
        stream.InitializeFromMemory(bytes)?;
        let frame = f
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?
            .GetFrame(0)?;
        let (mut w, mut h) = (0, 0);
        frame.GetSize(&mut w, &mut h)?;
        let mut side = w.min(h) as i32;
        let (mut left, mut top) = ((w as i32 - side) / 2, (h as i32 - side) / 2);
        // Spotify shrinks the art to the top centre of a square and prints its logo underneath.
        if spotify && w == h {
            (left, top, side) = (side * 11 / 100, 0, side * 78 / 100);
        }
        let clip = f.CreateBitmapClipper()?;
        clip.Initialize(&frame, &WICRect { X: left, Y: top, Width: side, Height: side })?;
        let scale = f.CreateBitmapScaler()?;
        scale.Initialize(&clip, COVER, COVER, WICBitmapInterpolationModeFant)?;
        let conv = f.CreateFormatConverter()?;
        conv.Initialize(
            &scale,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        let mut pixels = vec![0; (COVER * COVER * 4) as usize];
        conv.CopyPixels(std::ptr::null(), COVER * 4, &mut pixels)?;
        let accent = accent(&pixels);
        Ok(Cover { pixels, accent })
    }
}

/// The most common vivid hue in the cover, lightened enough to read on black.
/// The main colour of a picture file.
pub fn colour_of(path: &std::path::Path) -> Option<[f32; 3]> {
    decode(&std::fs::read(path).ok()?, false).ok().map(|c| c.accent)
}

fn accent(bgra: &[u8]) -> [f32; 3] {
    let mut bins = [(0f32, [0f32; 3]); 24];
    let mut grey = 0f32;
    for p in bgra.chunks_exact(4).step_by(3) {
        let c = [p[2] as f32 / 255., p[1] as f32 / 255., p[0] as f32 / 255.];
        let (max, min) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
        let d = max - min;
        if d < 0.12 || max < 0.15 {
            grey += 1.0;
            continue;
        }
        let hue = if max == c[0] {
            ((c[1] - c[2]) / d).rem_euclid(6.)
        } else if max == c[1] {
            (c[2] - c[0]) / d + 2.
        } else {
            (c[0] - c[1]) / d + 4.
        };
        let weight = d * max;
        let bin = &mut bins[(hue * 4.) as usize % 24];
        bin.0 += weight;
        for i in 0..3 {
            bin.1[i] += c[i] * weight;
        }
    }
    let (weight, sum) = bins.into_iter().max_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
    if weight == 0.0 || weight < grey * 0.01 {
        return [0.82, 0.84, 0.88];
    }
    let c = sum.map(|v| v / weight);
    let max = c[0].max(c[1]).max(c[2]);
    c.map(|v| {
        let v = v / max * max.max(0.85);
        v + (1. - v) * 0.12
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(b: u8, g: u8, r: u8) -> Vec<u8> {
        [b, g, r, 255].repeat(900)
    }

    #[test]
    fn accent_follows_cover() {
        let red = accent(&solid(20, 20, 120));
        assert!(red[0] > 0.8 && red[0] > red[1] * 2.);
        let blue = accent(&solid(200, 60, 30));
        assert!(blue[2] > blue[0] * 2.);
        let grey = accent(&solid(90, 90, 90));
        assert!((grey[0] - grey[2]).abs() < 0.1 && grey[0] > 0.7);
    }
}
