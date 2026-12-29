//! Reads pictures out of a clip, and writes a shorter or smaller copy of it. The clip itself is never changed.
use crate::record::log;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::{E_FAIL, HMODULE},
        Graphics::{Direct3D::D3D_DRIVER_TYPE_HARDWARE, Direct3D11::*},
        Media::MediaFoundation::*,
        System::Com::StructuredStorage::PROPVARIANT,
    },
    core::{Error, GUID, HSTRING, Interface, Result},
};

/// 100 ns units, as used by Media Foundation.
const SECOND: f64 = 10_000_000.;
/// What Discord takes from everyone (20 MB since August 2026), with a little room to spare.
pub const LIMIT: u64 = 19_000_000;
const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
const AUDIO: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
const ALL: u32 = MF_SOURCE_READER_ALL_STREAMS.0 as u32;
const ENDED: u32 = MF_SOURCE_READERF_ENDOFSTREAM.0 as u32;

fn fail(what: &str) -> Error {
    Error::new(E_FAIL, what)
}
fn pack(a: u32, b: u32) -> u64 {
    (a as u64) << 32 | b as u64
}

/// Rows of BGRA from top to bottom.
#[derive(Clone)]
pub struct Picture {
    pub px: Vec<u8>,
    pub size: (u32, u32),
}

/// The graphics card, which reads and writes films many times faster.
fn card() -> Option<IMFDXGIDeviceManager> {
    unsafe {
        let mut d = None;
        let flags = D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT;
        D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), flags, None, D3D11_SDK_VERSION, Some(&mut d), None, None).ok()?;
        let d = d?;
        // The reader and the writer use it from threads of their own.
        let _ = d.cast::<ID3D11Multithread>().ok()?.SetMultithreadProtected(true);
        let (mut token, mut m) = (0, None);
        MFCreateDXGIDeviceManager(&mut token, &mut m).ok()?;
        let m = m?;
        m.ResetDevice(&d, token).ok()?;
        Some(m)
    }
}

fn reader(path: &Path, card: Option<&IMFDXGIDeviceManager>) -> Result<IMFSourceReader> {
    unsafe {
        let mut a = None;
        MFCreateAttributes(&mut a, 3)?;
        let a = a.ok_or_else(|| fail("no attributes"))?;
        // Scales and turns colours into what is asked for.
        a.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
        a.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
        if let Some(c) = card {
            a.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, c)?;
        }
        let r = MFCreateSourceReaderFromURL(&HSTRING::from(path), &a)?;
        r.SetStreamSelection(ALL, false)?;
        r.SetStreamSelection(VIDEO, true)?;
        Ok(r)
    }
}
fn length(r: &IMFSourceReader) -> Result<f64> {
    let v = unsafe { r.GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)? };
    Ok(u64::try_from(&v)? as f64 / SECOND)
}
fn size(r: &IMFSourceReader) -> Result<(u32, u32)> {
    let s = unsafe { r.GetNativeMediaType(VIDEO, 0)?.GetUINT64(&MF_MT_FRAME_SIZE)? };
    let (w, h) = ((s >> 32) as u32, s as u32);
    if w == 0 || h == 0 { Err(fail("no picture size")) } else { Ok((w, h)) }
}
fn seek(r: &IMFSourceReader, to: f64) -> Result<()> {
    unsafe { r.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from((to.max(0.) * SECOND) as i64)) }
}
/// The next sample of a stream, its number and its time. Without a sample, the stream is at its end when true.
fn next(r: &IMFSourceReader, stream: u32) -> Result<(u32, Option<(IMFSample, i64)>, bool)> {
    let (mut from, mut flags, mut time, mut s) = (0, 0, 0, None);
    unsafe { r.ReadSample(stream, 0, Some(&mut from), Some(&mut flags), Some(&mut time), Some(&mut s))? };
    Ok((from, s.map(|s| (s, time)), flags & ENDED != 0))
}

/// The largest size with the clip's shape that fits, in even numbers.
fn fit((w, h): (u32, u32), (most_w, most_h): (u32, u32)) -> (u32, u32) {
    let k = (most_w as f64 / w as f64).min(most_h as f64 / h as f64).min(1.);
    let even = |v: u32| ((v as f64 * k / 2.).round() as u32 * 2).max(2);
    (even(w), even(h))
}

/// A clip that is open for looking at.
pub struct Film {
    r: IMFSourceReader,
    pub length: f64,
    out: (u32, u32),
    stride: i32,
}
impl Film {
    /// `most` is how large its pictures may be.
    pub fn open(path: &Path, most: (u32, u32)) -> Result<Self> {
        let card = card();
        Self::open_with(path, most, card.as_ref()).or_else(|e| if card.is_some() { Self::open_with(path, most, None) } else { Err(e) })
    }
    fn open_with(path: &Path, most: (u32, u32), card: Option<&IMFDXGIDeviceManager>) -> Result<Self> {
        let r = reader(path, card)?;
        let (length, whole) = (length(&r)?, size(&r)?);
        let out = fit(whole, most);
        unsafe {
            let t = MFCreateMediaType()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            t.SetUINT64(&MF_MT_FRAME_SIZE, pack(out.0, out.1))?;
            r.SetCurrentMediaType(VIDEO, None, &t)?;
            let now = r.GetCurrentMediaType(VIDEO)?;
            let stride = now.GetUINT32(&MF_MT_DEFAULT_STRIDE).map_or(out.0 as i32 * 4, |s| s as i32);
            Ok(Self { r, length, out, stride })
        }
    }
    /// What shows at this moment. `rough` takes the nearest one that can be had at once.
    pub fn at(&self, time: f64, rough: bool) -> Result<Picture> {
        seek(&self.r, time.min(self.length - 0.05))?;
        let mut last = None;
        loop {
            let (_, s, ended) = next(&self.r, VIDEO)?;
            if let Some((s, t)) = s {
                // The screen stays as it was until the next picture.
                if last.is_some() && t as f64 / SECOND > time {
                    break;
                }
                last = Some(s);
                if rough || t as f64 / SECOND >= time {
                    break;
                }
            }
            if ended {
                break;
            }
        }
        self.picture(&last.ok_or_else(|| fail("no picture there"))?)
    }
    fn picture(&self, s: &IMFSample) -> Result<Picture> {
        let (w, h) = (self.out.0 as usize, self.out.1 as usize);
        let row = self.stride.unsigned_abs() as usize;
        let mut px = Vec::with_capacity(w * h * 4);
        unsafe {
            let b = s.ConvertToContiguousBuffer()?;
            let (mut p, mut n) = (std::ptr::null_mut(), 0);
            b.Lock(&mut p, None, Some(&mut n))?;
            let all = std::slice::from_raw_parts(p, n as usize);
            if row >= w * 4 && all.len() >= row * (h - 1) + w * 4 {
                for y in 0..h {
                    let from = if self.stride < 0 { h - 1 - y } else { y } * row;
                    px.extend_from_slice(&all[from..from + w * 4]);
                }
            }
            b.Unlock()?;
        }
        if px.is_empty() {
            return Err(fail("a picture of another size"));
        }
        px.chunks_exact_mut(4).for_each(|p| p[3] = 255);
        Ok(Picture { px, size: self.out })
    }
}

/// The middle of a clip's first picture, `side` wide and high.
pub fn face(path: &Path, side: u32) -> Option<Vec<u8>> {
    let film = Film::open(path, (side * 4, side)).ok()?;
    let p = film.at(0., true).ok()?;
    let ((w, h), side) = ((p.size.0 as usize, p.size.1 as usize), side as usize);
    if w < side || h < side {
        return None;
    }
    let left = (w - side) / 2;
    Some((0..side).flat_map(|y| p.px[(y * w + left) * 4..][..side * 4].to_vec()).collect())
}

/// How a copy is written.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Plan {
    size: (u32, u32),
    fps: u32,
    bits: u32,
}
/// `limit` is in bytes. Fewer pixels look better than blocks when there is little room.
fn plan(whole: (u32, u32), secs: f64, limit: Option<u64>, audio_bits: u32) -> Plan {
    // A little more than the clip was recorded with, as it is packed a second time.
    let full = Plan { size: fit(whole, (u32::MAX, u32::MAX)), fps: 60, bits: 12_000_000 };
    let Some(limit) = limit else { return full };
    let room = (limit as f64 * 8. * 0.94 / secs.max(0.5) - audio_bits as f64).max(100_000.);
    let bits = room.min(full.bits as f64) as u32;
    let (most, fps) = match bits {
        9_000_000.. => ((u32::MAX, u32::MAX), 60),
        4_500_000.. => ((1920, 1080), 60),
        1_300_000.. => ((1280, 720), 30),
        _ => ((854, 480), 30),
    };
    Plan { size: fit(whole, most), fps, bits }
}
/// The same with smaller pictures, for what stays too large however few bits it is given.
fn shrunk(p: Plan, by: f64) -> Plan {
    let less = |v: u32| (v as f64 * by) as u32;
    Plan { size: fit(p.size, (less(p.size.0), less(p.size.1))), ..p }
}

fn video_type(sub: &GUID, p: Plan) -> Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, sub)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, pack(p.size.0, p.size.1))?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
        t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
        Ok(t)
    }
}

/// Writes what is between the two moments. `goes_on` hears how much is done, and stops it by answering false.
/// With a limit, the copy is never larger than that.
pub fn copy(from: &Path, to: &Path, (a, b): (f64, f64), limit: Option<u64>, goes_on: &mut dyn FnMut(f32) -> bool) -> Result<u64> {
    let (mut squeeze, mut shrink, mut card, mut wanted) = (1., 1., card(), true);
    let mut tried = false;
    for _ in 0..5 {
        let done = write(from, to, (a, b), limit.map(|l| (l as f64 * squeeze) as u64), shrink, card.as_ref(), &mut |p| {
            wanted = goes_on(p);
            wanted
        });
        let bytes = match done {
            Ok(()) => std::fs::metadata(to).map_or(0, |m| m.len()),
            Err(e) => {
                let _ = std::fs::remove_file(to);
                // What the graphics card can't do, the processor still can.
                if wanted && card.take().is_some() {
                    log(&format!("cutting without the graphics card: {e}"));
                    continue;
                }
                return Err(e);
            }
        };
        match limit {
            // Some encoders take more room than they were given.
            Some(l) if bytes > l => {
                let less = l as f64 / bytes as f64 * 0.93;
                squeeze *= less;
                // Fewer bits alone did not help, so there have to be fewer pixels.
                if tried {
                    shrink = (shrink * less.sqrt()).max(0.25);
                }
                tried = true;
            }
            _ => return Ok(bytes),
        }
    }
    let _ = std::fs::remove_file(to);
    Err(fail("it stays too large"))
}

fn write(from: &Path, to: &Path, (a, b): (f64, f64), limit: Option<u64>, shrink: f64, card: Option<&IMFDXGIDeviceManager>, goes_on: &mut dyn FnMut(f32) -> bool) -> Result<()> {
    unsafe {
        let r = reader(from, card)?;
        let sound = r.GetNativeMediaType(AUDIO, 0).ok();
        let audio_bits = sound.as_ref().and_then(|s| s.GetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND).ok()).unwrap_or(0) * 8;
        let p = shrunk(plan(size(&r)?, b - a, limit, audio_bits), shrink);
        r.SetCurrentMediaType(VIDEO, None, &video_type(&MFVideoFormat_NV12, p)?)?;
        if sound.is_some() {
            // Sound is taken over as it is.
            r.SetStreamSelection(AUDIO, true)?;
        }

        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 2)?;
        let attrs = attrs.ok_or_else(|| fail("no attributes"))?;
        attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
        if let Some(c) = card {
            attrs.SetUnknown(&MF_SINK_WRITER_D3D_MANAGER, c)?;
        }
        let w = MFCreateSinkWriterFromURL(&HSTRING::from(to), None, &attrs)?;
        let out = video_type(&MFVideoFormat_H264, p)?;
        out.SetUINT32(&MF_MT_AVG_BITRATE, p.bits)?;
        out.SetUINT64(&MF_MT_FRAME_RATE, pack(p.fps, 1))?;
        out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
        let video = w.AddStream(&out)?;
        let into = video_type(&MFVideoFormat_NV12, p)?;
        into.SetUINT64(&MF_MT_FRAME_RATE, pack(p.fps, 1))?;
        w.SetInputMediaType(video, &into, None)?;
        let audio = match &sound {
            Some(s) => {
                let i = w.AddStream(s)?;
                w.SetInputMediaType(i, s, None)?;
                Some(i)
            }
            None => None,
        };
        w.BeginWriting()?;

        let (start, end) = ((a * SECOND) as i64, (b * SECOND) as i64);
        // Nearly a whole frame: recorded frames are never exactly on time.
        let gap = (SECOND / p.fps as f64 * 0.9) as i64;
        seek(&r, a)?;
        // A picture lasts until the next one, so it is written when that comes.
        let mut held: Option<(IMFSample, i64)> = None;
        let put = |s: &IMFSample, time: i64, until: i64| -> Result<()> {
            s.SetSampleTime(time - start)?;
            s.SetSampleDuration((until - time).max(1))?;
            w.WriteSample(video, s)
        };
        let picture = first(&r)?;
        let (mut seen, mut heard, mut said) = (false, audio.is_none(), -1.);
        while !(seen && heard) {
            let (stream, s, ended) = next(&r, ALL)?;
            if stream == picture {
                match s {
                    Some((_, t)) if t >= end => seen = true,
                    Some((s, t)) => {
                        let due = held.as_ref().is_none_or(|h| t <= start || t - h.1 >= gap);
                        if due && let Some((old, at)) = held.take().filter(|_| t > start) {
                            put(&old, at, t)?;
                        }
                        if due {
                            // The one that already showed at the cut becomes the first.
                            held = Some((s, t.max(start)));
                            let part = ((t - start) as f32 / (end - start) as f32).clamp(0., 1.);
                            if part - said > 0.02 {
                                said = part;
                                if !goes_on(part) {
                                    return Err(fail("not wanted any more"));
                                }
                            }
                        }
                    }
                    None => {}
                }
                seen |= ended;
                if seen && ended {
                    r.SetStreamSelection(stream, false)?;
                }
            } else {
                if let (Some((s, t)), Some(i)) = (&s, audio) {
                    if *t >= end {
                        heard = true;
                    } else if *t >= start && !heard {
                        s.SetSampleTime(t - start)?;
                        w.WriteSample(i, s)?;
                    }
                }
                heard |= ended;
            }
        }
        let (last, at) = held.ok_or_else(|| fail("no picture there"))?;
        put(&last, at, end)?;
        w.Finalize()
    }
}
/// The number of the picture's stream.
fn first(r: &IMFSourceReader) -> Result<u32> {
    unsafe {
        for i in 0.. {
            if r.GetNativeMediaType(i, 0)?.GetGUID(&MF_MT_MAJOR_TYPE)? == MFMediaType_Video {
                return Ok(i);
            }
        }
    }
    Err(fail("no picture"))
}

/// Where copies wait until they are pasted or dropped somewhere.
pub fn folder() -> PathBuf {
    std::env::temp_dir().join("Kuppo Notch clips")
}
/// A name nothing has yet: "Clip 2026-12-29 20-11-02 cut.mp4".
pub fn free_name(dir: &Path, of: &Path) -> PathBuf {
    let stem = of.file_stem().unwrap_or_default().to_string_lossy().to_string();
    (1..).map(|i| dir.join(if i == 1 { format!("{stem} cut.mp4") } else { format!("{stem} cut {i}.mp4") })).find(|p| !p.exists()).unwrap_or_default()
}
/// Copies from two days ago are not going to be pasted any more.
pub fn tidy() {
    for f in std::fs::read_dir(folder()).into_iter().flatten().flatten() {
        let old = f.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e > Duration::from_secs(48 * 3600)));
        if old && f.path().extension().is_some_and(|e| e == "mp4") && let Err(e) = std::fs::remove_file(f.path()) {
            log(&format!("an old copy stays: {e}"));
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::time::Instant;

    pub fn ready() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
            MFStartup(MF_VERSION, MFSTARTUP_FULL).unwrap();
        }
    }
    /// A film of `secs` seconds, eight pictures in each: dark in its first half and bright in the second.
    pub fn film(to: &Path, size: (u32, u32), secs: i64, noise: bool) -> Result<()> {
        unsafe {
            let p = Plan { size, fps: 30, bits: 4_000_000 };
            let w = MFCreateSinkWriterFromURL(&HSTRING::from(to), None, None)?;
            let out = video_type(&MFVideoFormat_H264, p)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, p.bits)?;
            out.SetUINT64(&MF_MT_FRAME_RATE, pack(30, 1))?;
            let s = w.AddStream(&out)?;
            let into = video_type(&MFVideoFormat_NV12, p)?;
            into.SetUINT64(&MF_MT_FRAME_RATE, pack(30, 1))?;
            w.SetInputMediaType(s, &into, None)?;
            w.BeginWriting()?;
            let (luma, all) = ((size.0 * size.1) as usize, (size.0 * size.1 * 3 / 2) as usize);
            let mut seed = 7u32;
            for i in 0..secs * 8 {
                let b = MFCreateMemoryBuffer(all as u32)?;
                let mut d = std::ptr::null_mut();
                b.Lock(&mut d, None, None)?;
                let px = std::slice::from_raw_parts_mut(d, all);
                px.fill(128);
                let light = if i < secs * 4 { 40 } else { 200 };
                for v in &mut px[..luma] {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    *v = if noise { (seed >> 24) as u8 } else { light };
                }
                b.Unlock()?;
                b.SetCurrentLength(all as u32)?;
                let one = MFCreateSample()?;
                one.AddBuffer(&b)?;
                one.SetSampleTime(i * SECOND as i64 / 8)?;
                one.SetSampleDuration(SECOND as i64 / 8)?;
                w.WriteSample(s, &one)?;
            }
            w.Finalize()
        }
    }
    fn light(p: &Picture) -> u8 {
        p.px[(p.px.len() / 8 * 4) + 1]
    }

    #[test]
    fn cuts_where_it_should() {
        ready();
        let dir = std::env::temp_dir().join("notch-test-cut");
        std::fs::create_dir_all(&dir).unwrap();
        let (whole, part) = (dir.join("Clip 1.mp4"), dir.join("part.mp4"));
        if let Err(e) = film(&whole, (640, 360), 8, false) {
            return println!("no video encoder on this PC: {e}");
        }
        let before = std::fs::read(&whole).unwrap();
        let f = Film::open(&whole, (320, 320)).unwrap();
        assert!((f.length - 8.).abs() < 0.2 && f.out == (320, 180), "{} {:?}", f.length, f.out);
        assert!(light(&f.at(1., false).unwrap()) < 80 && light(&f.at(6., false).unwrap()) > 160);
        // From half a second before the light goes on until a second after.
        let mut parts = vec![];
        copy(&whole, &part, (3.5, 5.), None, &mut |p| {
            parts.push(p);
            true
        })
        .unwrap();
        let c = Film::open(&part, (640, 640)).unwrap();
        assert!((c.length - 1.5).abs() < 0.15, "{}", c.length);
        assert!(light(&c.at(0.1, false).unwrap()) < 80 && light(&c.at(1., false).unwrap()) > 160);
        assert!(parts.is_sorted() && parts.len() > 3);
        assert_eq!(std::fs::read(&whole).unwrap(), before);
        assert_eq!(face(&whole, 64).unwrap().len(), 64 * 64 * 4);
        assert_eq!(free_name(&dir, &whole), dir.join("Clip 1 cut.mp4"));
        // Called off, nothing stays behind.
        let gone = dir.join("gone.mp4");
        assert!(copy(&whole, &gone, (0., 8.), None, &mut |_| false).is_err() && !gone.exists());
        assert!(Film::open(&dir.join("none.mp4"), (9, 9)).is_err());
        // Nothing is harder to make small than noise.
        drop((f, c));
        film(&whole, (640, 360), 4, true).unwrap();
        let n = copy(&whole, &part, (0., 4.), Some(400_000), &mut |_| true).unwrap();
        assert!(n <= 400_000 && n == std::fs::metadata(&part).unwrap().len(), "{n}");
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn plans_for_the_room_there_is() {
        let p = |w, h, secs, limit| plan((w, h), secs, limit, 192_000);
        assert_eq!(p(2560, 1440, 60., None), Plan { size: (2560, 1440), fps: 60, bits: 12_000_000 });
        // A minute in 19 MB, sound and all.
        let minute = p(2560, 1440, 60., Some(LIMIT));
        assert!(minute.size == (1280, 720) && minute.fps == 30 && (minute.bits + 192_000) as f64 * 60. / 8. < LIMIT as f64);
        assert_eq!((p(2560, 1440, 20., Some(LIMIT)).size, p(3440, 1440, 60., Some(LIMIT)).size), ((1920, 1080), (1280, 536)));
        assert_eq!(p(1366, 767, 5., Some(LIMIT)).size, (1366, 768));
        assert_eq!((shrunk(minute, 1.), shrunk(minute, 0.5).size), (minute, (640, 360)));
    }
    /// How long a real clip takes: `NOTCH_CUT=<file>`.
    #[test]
    fn takes() {
        let Some(file) = std::env::var_os("NOTCH_CUT").map(PathBuf::from) else { return };
        ready();
        let t = Instant::now();
        let f = Film::open(&file, (696, 392)).unwrap();
        println!("open {:?}, {:.1} s long", t.elapsed(), f.length);
        for at in [0.5, 0.31, 0.77] {
            let t = Instant::now();
            f.at(f.length * at, false).unwrap();
            println!("picture {:?}", t.elapsed());
        }
        for limit in [None, Some(LIMIT)] {
            let to = file.with_extension(if limit.is_some() { "small.mp4" } else { "cut.mp4" });
            let t = Instant::now();
            let n = copy(&file, &to, (1.3, f.length - 1.), limit, &mut |_| true).unwrap();
            println!("{limit:?}: {:?}, {n} bytes", t.elapsed());
            // The same moment before and after, one below the other.
            if let Some(d) = std::env::var_os("NOTCH_PICTURES").map(PathBuf::from) {
                let c = Film::open(&to, (696, 392)).unwrap();
                let mut px = f.at(6.3, false).unwrap().px;
                px.extend(c.at(5., false).unwrap().px);
                std::fs::write(d.join(format!("cut-{}-{}.raw", f.out.0, n)), px).unwrap();
            }
        }
    }
}
