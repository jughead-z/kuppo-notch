//! Keeps the last minute of the main screen and its sound, compressed, in memory.
//! Nothing touches the disk until a clip is saved.
//!
//! Sound is only ever what apps *play*: Discord alone (the people in the call), or everything,
//! as picked by the user. This file never opens a microphone; the voice trigger lives in `voice.rs` and hands over nothing but a "save" signal.
use crate::{
    Event, Tx,
    cursor::Cursor,
    messages::{Button, Message, Press},
};
use std::{
    collections::VecDeque,
    mem::ManuallyDrop,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HMODULE},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
            Direct3D11::*,
            Dxgi::{Common::*, *},
        },
        Media::{Audio::*, MediaFoundation::*},
        System::{
            Com::{StructuredStorage::*, *},
            Diagnostics::ToolHelp::*,
            Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
            Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST},
            Variant::{VARIANT, VT_BLOB},
        },
        UI::Shell::{FOLDERID_Videos, KF_FLAG_DEFAULT, SHGetKnownFolderPath},
    },
    core::{Error, HSTRING, IUnknown, Interface, Ref, Result, implement},
};

/// 100 ns units, as used by Media Foundation.
const SECOND: i64 = 10_000_000;
const CLIP: i64 = 60 * SECOND;
const FPS: u32 = 60;
const VIDEO_BITS: u32 = 8_000_000;
/// An unchanged screen is encoded only this often.
const IDLE: i64 = SECOND / 2;
const RATE: u32 = 48_000;

fn now() -> i64 {
    let (mut c, mut f) = (0, 0);
    unsafe {
        let _ = QueryPerformanceCounter(&mut c);
        let _ = QueryPerformanceFrequency(&mut f);
    }
    (c as i128 * SECOND as i128 / f.max(1) as i128) as i64
}

#[derive(Clone)]
struct Packet {
    time: i64,
    length: i64,
    key: bool,
    data: Arc<[u8]>,
}

#[derive(Clone, Default)]
struct Ring {
    video: VecDeque<Packet>,
    audio: VecDeque<Packet>,
    video_type: Option<IMFMediaType>,
    audio_type: Option<IMFMediaType>,
    /// Loudness over time as it arrived, and where it came from. Only for the log.
    levels: VecDeque<(i64, f32)>,
    sources: String,
}
// Media types are plain attribute stores, which Media Foundation makes free-threaded.
unsafe impl Send for Ring {}

impl Ring {
    /// Drops whatever is no longer needed to rebuild the last minute. Video can only start on
    /// a key frame, so whole groups are dropped at once.
    fn trim(&mut self) {
        let Some(end) = self.video.back().map(|p| p.time) else { return };
        while let Some(next) = self.video.iter().skip(1).position(|p| p.key) {
            if self.video[next + 1].time > end - CLIP {
                break;
            }
            self.video.drain(..=next);
        }
        let start = self.video[0].time;
        while self.audio.front().is_some_and(|p| p.time < start) {
            self.audio.pop_front();
        }
        while self.levels.front().is_some_and(|l| l.0 < start) {
            self.levels.pop_front();
        }
    }
}

#[derive(Clone)]
pub struct Recorder {
    ring: Arc<Mutex<Ring>>,
    on: Arc<AtomicBool>,
    saving: Arc<AtomicBool>,
    tx: Tx,
}

impl Recorder {
    pub fn spawn(tx: Tx, on: bool) -> Self {
        let r = Self { ring: Default::default(), on: Arc::new(on.into()), saving: Default::default(), tx };
        unsafe {
            let _ = MFStartup(MF_VERSION, MFSTARTUP_FULL);
        }
        for work in [video, audio] {
            let r = r.clone();
            thread::spawn(move || {
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                }
                let mut problem = String::new();
                loop {
                    if r.on()
                        && let Err(e) = work(&r)
                    {
                        // A PC that can't record would fail the same way forever.
                        let e = e.to_string();
                        if e == problem {
                            thread::sleep(Duration::from_secs(5));
                        } else {
                            log(&format!("recording restarted: {e}"));
                            problem = e;
                        }
                    }
                    thread::sleep(Duration::from_millis(500));
                }
            });
        }
        r
    }

    pub fn on(&self) -> bool {
        self.on.load(Ordering::Relaxed)
    }
    pub fn set_on(&self, on: bool) {
        self.on.store(on, Ordering::Relaxed);
        if !on {
            *self.ring.lock().unwrap() = Ring::default();
        }
    }

    /// Writes the buffered minute to a file in the background, then reports with `Event::Clip`.
    pub fn save(&self) {
        if self.saving.swap(true, Ordering::Relaxed) {
            return;
        }
        let ring = self.ring.lock().unwrap().clone();
        let (tx, saving) = (self.tx.clone(), self.saving.clone());
        thread::spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            log(&sound_summary(&ring));
            let r = write_clip(ring);
            if let Err(e) = &r {
                log(&format!("clip failed: {e}"));
            }
            saving.store(false, Ordering::Relaxed);
            tx.send(Event::Clip(r.ok().map(|(path, secs)| Saved { face: crate::cut::face(&path, crate::taskbar::ICON), path, secs })));
        });
    }
}

/// A new clip: where it is, its length in seconds, and a small square picture of it.
pub struct Saved {
    pub path: PathBuf,
    pub secs: u32,
    pub face: Option<Vec<u8>>,
}
/// Says so in the notch, with what one may want to do next.
pub fn message(c: &Saved) -> Message {
    let button = |label: &str, press| Button { label: label.into(), press };
    let whole = format!("{}:{:02}", c.secs / 60, c.secs % 60);
    Message {
        app: "Clips".into(),
        title: format!("Clip saved  \u{B7}  {whole}"),
        text: "Cut it, or share it as it is.".into(),
        icon: c.face.clone(),
        count: 1,
        heard: true,
        buttons: vec![button("Cut and share", Press::Cut(c.path.clone())), button("Copy", Press::CopyFile(c.path.clone()))],
        ..Default::default()
    }
}

pub fn log(s: &str) {
    use std::io::Write;
    let path = std::env::temp_dir().join("notch.log");
    let big = std::fs::metadata(&path).is_ok_and(|m| m.len() > 200_000);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).write(true).append(!big).truncate(big).open(path) {
        let _ = writeln!(f, "{} {s}", crate::system::time_text());
    }
}

pub fn folder() -> PathBuf {
    let videos = unsafe {
        SHGetKnownFolderPath(&FOLDERID_Videos, KF_FLAG_DEFAULT, None).ok().and_then(|p| {
            let s = p.to_string().ok();
            CoTaskMemFree(Some(p.0.cast()));
            s
        })
    };
    PathBuf::from(videos.unwrap_or_else(|| ".".into())).join("Notch Clips")
}

/// How loud the sound in a clip was, to tell "nobody spoke" from "nothing was captured".
fn sound_summary(ring: &Ring) -> String {
    let loudest = ring.levels.iter().fold(0f32, |a, l| a.max(l.1));
    let share = ring.levels.iter().filter(|l| l.1 > QUIET).count() * 100 / ring.levels.len().max(1);
    format!("clip sound: from {}, loudest {loudest:.3}, something to hear {share}% of the time", ring.sources)
}

fn missing(what: &str) -> Error {
    Error::new(windows::Win32::Foundation::E_FAIL, what)
}

// ---------------------------------------------------------------- saving

/// Copies the compressed packets into an MP4 as they are; returns the file and its length in seconds.
fn write_clip(ring: Ring) -> Result<(PathBuf, u32)> {
    let first = ring.video.iter().position(|p| p.key).ok_or_else(|| missing("nothing recorded yet"))?;
    let video: Vec<_> = ring.video.iter().skip(first).collect();
    let (start, end) = (video[0].time, video.last().unwrap().time);
    let audio: Vec<_> = ring.audio.iter().filter(|p| p.time >= start && p.time <= end).collect();
    let dir = folder();
    std::fs::create_dir_all(&dir).map_err(|e| missing(&e.to_string()))?;
    let path = dir.join(format!("Clip {}.mp4", crate::system::file_stamp()));
    let done = mux(&path, &ring, &video, &audio, start);
    if done.is_err() {
        let _ = std::fs::remove_file(&path);
    }
    done.map(|_| (path, ((end - start + SECOND / 2) / SECOND) as u32))
}

fn mux(path: &Path, ring: &Ring, video: &[&Packet], audio: &[&Packet], start: i64) -> Result<()> {
    unsafe {
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 1)?;
        let attrs = attrs.unwrap();
        attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
        let w = MFCreateSinkWriterFromURL(&HSTRING::from(path), None, &attrs)?;
        let vt = ring.video_type.as_ref().ok_or_else(|| missing("no video format"))?;
        if vt.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER).is_err() {
            vt.SetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &parameter_sets(&video[0].data))?;
        }
        // Same type in and out means the writer stores packets without re-encoding.
        let vs = w.AddStream(vt)?;
        w.SetInputMediaType(vs, vt, None)?;
        let sound = match &ring.audio_type {
            Some(at) if !audio.is_empty() => {
                let s = w.AddStream(at)?;
                w.SetInputMediaType(s, at, None)?;
                Some(s)
            }
            _ => None,
        };
        w.BeginWriting()?;
        let mut a = audio.iter().peekable();
        for (i, v) in video.iter().enumerate() {
            if let Some(s) = sound {
                while let Some(p) = a.next_if(|p| p.time <= v.time) {
                    w.WriteSample(s, &sample(p, start)?)?;
                }
            }
            // Frames are skipped while the screen is still, so each lasts until the next one.
            let s = sample(v, start)?;
            if let Some(after) = video.get(i + 1) {
                s.SetSampleDuration(after.time - v.time)?;
            }
            w.WriteSample(vs, &s)?;
        }
        w.Finalize()
    }
}

fn sample(p: &Packet, start: i64) -> Result<IMFSample> {
    unsafe {
        let s = MFCreateSample()?;
        s.AddBuffer(&buffer(&p.data)?)?;
        s.SetSampleTime(p.time - start)?;
        s.SetSampleDuration(p.length)?;
        if p.key {
            s.SetUINT32(&MFSampleExtension_CleanPoint, 1)?;
        }
        Ok(s)
    }
}

fn buffer(data: &[u8]) -> Result<IMFMediaBuffer> {
    unsafe {
        let b = MFCreateMemoryBuffer(data.len() as u32)?;
        let mut p = std::ptr::null_mut();
        b.Lock(&mut p, None, None)?;
        std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
        b.Unlock()?;
        b.SetCurrentLength(data.len() as u32)?;
        Ok(b)
    }
}

/// The H.264 SPS and PPS units (types 7 and 8) from the front of a key frame.
fn parameter_sets(data: &[u8]) -> Vec<u8> {
    let starts: Vec<usize> = (0..data.len().saturating_sub(3)).filter(|&i| data[i..i + 3] == [0, 0, 1]).collect();
    let mut out = vec![];
    for (n, &i) in starts.iter().enumerate() {
        if matches!(data[i + 3] & 31, 7 | 8) {
            let mut end = starts.get(n + 1).copied().unwrap_or(data.len());
            while end > i + 4 && data[end - 1] == 0 {
                end -= 1;
            }
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(&data[i + 3..end]);
        }
    }
    out
}

// ---------------------------------------------------------------- encoders

fn pack(a: u32, b: u32) -> u64 {
    (a as u64) << 32 | b as u64
}

fn find_encoder(category: windows::core::GUID, flags: MFT_ENUM_FLAG, major: windows::core::GUID, sub: windows::core::GUID) -> Result<IMFTransform> {
    unsafe {
        let want = MFT_REGISTER_TYPE_INFO { guidMajorType: major, guidSubtype: sub };
        let (mut list, mut n) = (std::ptr::null_mut(), 0);
        MFTEnumEx(category, flags | MFT_ENUM_FLAG_SORTANDFILTER, None, Some(&want), &mut list, &mut n)?;
        let found: Vec<Option<IMFActivate>> = (0..n as usize).map(|i| std::ptr::read(list.add(i))).collect();
        CoTaskMemFree(Some(list.cast()));
        let first = found.into_iter().flatten().next().ok_or_else(|| missing("no encoder found"))?;
        first.ActivateObject()
    }
}

/// Pulls one finished packet. `None` when the encoder wants more input first.
fn pull(enc: &IMFTransform, clean: bool) -> Result<Option<Packet>> {
    unsafe {
        let info = enc.GetOutputStreamInfo(0)?;
        let own = info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32 == 0;
        let provided = if own {
            let s = MFCreateSample()?;
            s.AddBuffer(&MFCreateMemoryBuffer(info.cbSize.max(8192))?)?;
            Some(s)
        } else {
            None
        };
        let mut out = [MFT_OUTPUT_DATA_BUFFER { pSample: ManuallyDrop::new(provided), ..Default::default() }];
        let mut status = 0;
        let r = enc.ProcessOutput(0, &mut out, &mut status);
        let s = ManuallyDrop::take(&mut out[0].pSample);
        drop(ManuallyDrop::take(&mut out[0].pEvents));
        match r {
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                enc.SetOutputType(0, &enc.GetOutputAvailableType(0, 0)?, 0)?;
                return Ok(None);
            }
            r => r?,
        }
        let s = s.ok_or_else(|| missing("encoder returned no data"))?;
        let b = s.ConvertToContiguousBuffer()?;
        let (mut p, mut n) = (std::ptr::null_mut(), 0);
        b.Lock(&mut p, None, Some(&mut n))?;
        let data: Arc<[u8]> = std::slice::from_raw_parts(p, n as usize).into();
        b.Unlock()?;
        Ok(Some(Packet {
            time: s.GetSampleTime()?,
            length: s.GetSampleDuration().unwrap_or(0),
            key: clean || s.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0,
            data,
        }))
    }
}

// ---------------------------------------------------------------- video

fn texture(dev: &ID3D11Device, w: u32, h: u32, format: DXGI_FORMAT) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        ..Default::default()
    };
    let mut t = None;
    unsafe { dev.CreateTexture2D(&desc, None, Some(&mut t))? };
    Ok(t.unwrap())
}

/// The graphics card and output showing the main screen (the one at 0,0).
fn main_output() -> Result<(IDXGIAdapter1, IDXGIOutput1)> {
    unsafe {
        let f: IDXGIFactory1 = CreateDXGIFactory1()?;
        for i in 0.. {
            let adapter = f.EnumAdapters1(i)?;
            for o in 0.. {
                let Ok(out) = adapter.EnumOutputs(o) else { break };
                let r = out.GetDesc()?.DesktopCoordinates;
                if r.left == 0 && r.top == 0 {
                    return Ok((adapter, out.cast()?));
                }
            }
        }
        unreachable!()
    }
}

/// Converts desktop pixels to the encoder's format on the GPU.
struct Converter {
    ctx: ID3D11VideoContext1,
    proc: ID3D11VideoProcessor,
    input: ID3D11VideoProcessorInputView,
    outputs: Vec<(ID3D11Texture2D, ID3D11VideoProcessorOutputView)>,
}
impl Converter {
    fn new(dev: &ID3D11Device, dc: &ID3D11DeviceContext, src: &ID3D11Texture2D, w: u32, h: u32) -> Result<Self> {
        unsafe {
            let vd: ID3D11VideoDevice = dev.cast()?;
            let ctx: ID3D11VideoContext1 = dc.cast()?;
            let rate = DXGI_RATIONAL { Numerator: FPS, Denominator: 1 };
            let en = vd.CreateVideoProcessorEnumerator(&D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: rate,
                InputWidth: w,
                InputHeight: h,
                OutputFrameRate: rate,
                OutputWidth: w,
                OutputHeight: h,
                Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
            })?;
            let proc = vd.CreateVideoProcessor(&en, 0)?;
            ctx.VideoProcessorSetStreamColorSpace1(&proc, 0, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
            ctx.VideoProcessorSetOutputColorSpace1(&proc, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
            ctx.VideoProcessorSetStreamAutoProcessingMode(&proc, 0, false);
            let mut input = None;
            let desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC { ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D, ..Default::default() };
            vd.CreateVideoProcessorInputView(src, &en, &desc, Some(&mut input))?;
            // The encoder may still be reading earlier frames, so rotate through several.
            let mut outputs = vec![];
            for _ in 0..6 {
                let t = texture(dev, w, h, DXGI_FORMAT_NV12)?;
                let desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC { ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D, ..Default::default() };
                let mut v = None;
                vd.CreateVideoProcessorOutputView(&t, &en, &desc, Some(&mut v))?;
                outputs.push((t, v.unwrap()));
            }
            Ok(Self { ctx, proc, input: input.unwrap(), outputs })
        }
    }
    fn run(&self, slot: usize) -> Result<()> {
        let mut s = [D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            pInputSurface: ManuallyDrop::new(Some(self.input.clone())),
            ..Default::default()
        }];
        unsafe {
            let r = self.ctx.VideoProcessorBlt(&self.proc, &self.outputs[slot].1, 0, &s);
            ManuallyDrop::drop(&mut s[0].pInputSurface);
            r
        }
    }
}

fn h264_encoder(dev: &ID3D11Device, w: u32, h: u32) -> Result<(IMFTransform, IMFDXGIDeviceManager)> {
    unsafe {
        let enc = find_encoder(MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE, MFMediaType_Video, MFVideoFormat_H264)?;
        enc.GetAttributes()?.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
        let (mut token, mut manager) = (0, None);
        MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
        let manager = manager.unwrap();
        manager.ResetDevice(dev, token)?;
        enc.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;

        // Optional tuning; encoders that lack a setting keep their default.
        if let Ok(c) = enc.cast::<ICodecAPI>() {
            for (key, v) in [
                (CODECAPI_AVEncCommonRateControlMode, eAVEncCommonRateControlMode_PeakConstrainedVBR.0 as u32),
                (CODECAPI_AVEncCommonMeanBitRate, VIDEO_BITS),
                (CODECAPI_AVEncCommonMaxBitRate, VIDEO_BITS * 3 / 2),
                (CODECAPI_AVEncMPVGOPSize, FPS),
                (CODECAPI_AVEncMPVDefaultBPictureCount, 0),
            ] {
                let _ = c.SetValue(&key, &VARIANT::from(v));
            }
        }
        let kind = |sub| -> Result<IMFMediaType> {
            let t = MFCreateMediaType()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            t.SetGUID(&MF_MT_SUBTYPE, sub)?;
            t.SetUINT64(&MF_MT_FRAME_SIZE, pack(w, h))?;
            t.SetUINT64(&MF_MT_FRAME_RATE, pack(FPS, 1))?;
            t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
            t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
            t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
            t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
            t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
            Ok(t)
        };
        let out = kind(&MFVideoFormat_H264)?;
        out.SetUINT32(&MF_MT_AVG_BITRATE, VIDEO_BITS)?;
        out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
        enc.SetOutputType(0, &out, 0)?;
        enc.SetInputType(0, &kind(&MFVideoFormat_NV12)?, 0)?;
        enc.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
        enc.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        Ok((enc, manager))
    }
}

/// Runs until recording is turned off or the display changes (new resolution, game mode switch).
fn video(rec: &Recorder) -> Result<()> {
    unsafe {
        let (adapter, output) = main_output()?;
        let (mut dev, mut dc) = (None, None);
        let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT
            | D3D11_CREATE_DEVICE_VIDEO_SUPPORT
            | D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS;
        D3D11CreateDevice(
            &adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            flags,
            None,
            D3D11_SDK_VERSION,
            Some(&mut dev),
            None,
            Some(&mut dc),
        )?;
        let (dev, dc): (ID3D11Device, ID3D11DeviceContext) = (dev.unwrap(), dc.unwrap());
        let _ = dc.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
        let dup = output.DuplicateOutput(&dev)?;
        let mode = dup.GetDesc().ModeDesc;
        let (w, h) = (mode.Width & !1, mode.Height & !1);

        let desktop = texture(&dev, mode.Width, mode.Height, DXGI_FORMAT_B8G8R8A8_UNORM)?;
        let frame = texture(&dev, mode.Width, mode.Height, DXGI_FORMAT_B8G8R8A8_UNORM)?;
        let mut cursor = Cursor::new(&dev, &frame)?;
        let conv = Converter::new(&dev, &dc, &frame, w, h)?;
        let (enc, _manager) = h264_encoder(&dev, w, h)?;
        let events: IMFMediaEventGenerator = enc.cast()?;
        let codec: ICodecAPI = enc.cast()?;

        // Packets from before a restart have different settings, so they can't share a file.
        rec.ring.lock().unwrap().video.clear();
        rec.ring.lock().unwrap().video_type = None;
        let gap = SECOND / FPS as i64;
        let (mut credits, mut slot, mut started) = (0u32, 0usize, false);
        let mut next = now();
        let (mut sent, mut keyed, mut stale) = (0i64, 0i64, false);
        while rec.on() {
            let wait = next - now();
            if wait > 0 {
                thread::sleep(Duration::from_nanos(wait as u64 * 100));
            }
            // Encoder progress.
            while let Ok(e) = events.GetEvent(MF_EVENT_FLAG_NO_WAIT) {
                e.GetStatus()?.ok()?;
                let kind = e.GetType()?;
                if kind == METransformNeedInput.0 as u32 {
                    credits += 1;
                } else if kind == METransformHaveOutput.0 as u32
                    && let Some(p) = pull(&enc, false)?
                {
                    let mut ring = rec.ring.lock().unwrap();
                    if ring.video_type.is_none() {
                        ring.video_type = Some(enc.GetOutputCurrentType(0)?);
                    }
                    let key = p.key;
                    ring.video.push_back(p);
                    if key {
                        ring.trim();
                    }
                }
            }
            // Newest picture, if anything changed since the last one.
            let (mut info, mut res) = (DXGI_OUTDUPL_FRAME_INFO::default(), None);
            let mut changed = false;
            match dup.AcquireNextFrame(0, &mut info, &mut res) {
                Ok(()) => {
                    if info.LastPresentTime != 0 || !started {
                        let t: ID3D11Texture2D = res.unwrap().cast()?;
                        dc.CopyResource(&desktop, &t);
                        started = true;
                        changed = true;
                    }
                    changed |= cursor.update(&dup, &info)?;
                    dup.ReleaseFrame()?;
                }
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {}
                Err(e) => return Err(e),
            }
            stale |= changed;
            if started && credits > 0 && (stale || next - sent >= IDLE) {
                // Skipped frames stretch the encoder's own key frame spacing, so keep it by time.
                if next - keyed >= SECOND {
                    let _ = codec.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT::from(1u32));
                    keyed = next;
                }
                sent = next;
                if std::mem::take(&mut stale) {
                    slot = (slot + 1) % conv.outputs.len();
                    dc.CopyResource(&frame, &desktop);
                    cursor.draw()?;
                    conv.run(slot)?;
                }
                let b = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, &conv.outputs[slot].0, 0, false)?;
                b.SetCurrentLength(b.cast::<IMF2DBuffer>()?.GetContiguousLength()?)?;
                let s = MFCreateSample()?;
                s.AddBuffer(&b)?;
                s.SetSampleTime(next)?;
                s.SetSampleDuration(gap)?;
                enc.ProcessInput(0, &s, 0)?;
                credits -= 1;
            }
            next += gap;
            // After a stall, skip ahead instead of racing to catch up.
            if now() - next > SECOND / 10 {
                next = now();
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------- sound

/// Sound from one or more devices, mixed on a shared timeline and encoded to AAC.
struct Sound {
    enc: IMFTransform,
    base: i64,
    /// Frames since `base` already handed to the encoder; `mix` starts there.
    done: i64,
    mix: VecDeque<[f32; 2]>,
    /// Set for Discord, where some people are far quieter than others.
    level: Option<Leveller>,
}
const BLOCK: usize = 1024;
/// How long to wait for late packets before a stretch of sound is final.
const SETTLE: i64 = SECOND * 3 / 10;

/// Below this is background, not speech.
const QUIET: f32 = 0.002;

/// Brings quiet voices up to a normal level. Never turns anything down, and leaves silence alone.
struct Leveller {
    /// Recent peak: follows louder sound at once and forgets it over about a second.
    peak: f32,
    gain: f32,
}
impl Leveller {
    const TARGET: f32 = 0.4;
    const MAX: f32 = 12.;

    fn new() -> Self {
        Self { peak: 0., gain: 1. }
    }

    fn next(&mut self, f: [f32; 2]) -> [f32; 2] {
        let now = f[0].abs().max(f[1].abs());
        self.peak = now.max(self.peak * (1. - 1. / RATE as f32));
        if self.peak > QUIET {
            let want = (Self::TARGET / self.peak).clamp(1., Self::MAX);
            // Down at once, so a sudden shout doesn't distort; up over about a third of a second.
            self.gain = if want < self.gain { want } else { self.gain + (want - self.gain) * 3. / RATE as f32 };
        }
        f.map(|s| s * self.gain)
    }
}

impl Sound {
    fn new() -> Result<Self> {
        unsafe {
            let enc = find_encoder(MFT_CATEGORY_AUDIO_ENCODER, MFT_ENUM_FLAG_SYNCMFT, MFMediaType_Audio, MFAudioFormat_AAC)?;
            let kind = |sub, bytes| -> Result<IMFMediaType> {
                let t = MFCreateMediaType()?;
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
                t.SetGUID(&MF_MT_SUBTYPE, sub)?;
                t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
                t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE)?;
                t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
                t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bytes)?;
                Ok(t)
            };
            let pcm = kind(&MFAudioFormat_PCM, RATE * 4)?;
            pcm.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
            enc.SetInputType(0, &pcm, 0)?;
            enc.SetOutputType(0, &kind(&MFAudioFormat_AAC, 24_000)?, 0)?;
            enc.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            enc.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(Self { enc, base: now(), done: 0, mix: VecDeque::new(), level: None })
        }
    }

    fn frame_at(&self, time: i64) -> i64 {
        (time - self.base) * RATE as i64 / SECOND
    }

    /// Mixes `frames` in, starting at timeline position `at`. Anything already encoded is skipped.
    fn add(&mut self, at: i64, frames: impl Iterator<Item = [f32; 2]>) {
        for (i, f) in (at - self.done..).zip(frames) {
            let Ok(i) = usize::try_from(i) else { continue };
            if i >= self.mix.len() {
                self.mix.resize(i + 1, [0.; 2]);
            }
            self.mix[i][0] += f[0];
            self.mix[i][1] += f[1];
        }
    }

    /// Encodes everything that has settled. Quiet stretches become silence, keeping sound in sync.
    fn encode(&mut self, rec: &Recorder) -> Result<()> {
        let settled = self.frame_at(now() - SETTLE) - self.done;
        for _ in 0..settled.max(0) as usize / BLOCK {
            if self.mix.len() < BLOCK {
                self.mix.resize(BLOCK, [0.; 2]);
            }
            let block: Vec<[f32; 2]> = self.mix.drain(..BLOCK).collect();
            let loudest = block.iter().flatten().fold(0f32, |a, s| a.max(s.abs()));
            let at = self.base + self.done * SECOND / RATE as i64;
            rec.ring.lock().unwrap().levels.push_back((at, loudest));
            let pcm: Vec<u8> = block
                .into_iter()
                .map(|f| self.level.as_mut().map_or(f, |l| l.next(f)))
                .flatten()
                .flat_map(|s| ((s.clamp(-1., 1.) * 32767.) as i16).to_le_bytes())
                .collect();
            unsafe {
                let s = MFCreateSample()?;
                s.AddBuffer(&buffer(&pcm)?)?;
                s.SetSampleTime(at)?;
                s.SetSampleDuration(BLOCK as i64 * SECOND / RATE as i64)?;
                self.enc.ProcessInput(0, &s, 0)?;
                self.done += BLOCK as i64;
                while let Some(p) = pull(&self.enc, true)? {
                    let mut ring = rec.ring.lock().unwrap();
                    if ring.audio_type.is_none() {
                        ring.audio_type = Some(self.enc.GetOutputCurrentType(0)?);
                    }
                    ring.audio.push_back(p);
                }
            }
        }
        Ok(())
    }
}

/// Every process of every running Discord (stable, PTB, Canary), each with its parent.
fn discord_processes() -> Vec<(u32, u32)> {
    let mut found = vec![];
    unsafe {
        let Ok(list) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return vec![] };
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut next = Process32FirstW(list, &mut e);
        while next.is_ok() {
            let end = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
            if is_discord(&String::from_utf16_lossy(&e.szExeFile[..end])) {
                found.push((e.th32ProcessID, e.th32ParentProcessID));
            }
            next = Process32NextW(list, &mut e);
        }
        let _ = CloseHandle(list);
    }
    found
}

/// Their main processes. The helpers, one of which plays the sound, are children of these.
fn discords(all: &[(u32, u32)]) -> Vec<u32> {
    all.iter().filter(|p| !all.iter().any(|o| o.0 == p.1)).map(|p| p.0).collect()
}

/// The outputs apps normally play to: the default one, and the one for calls if different.
/// Not a headset's final output, which a headset app could mix the microphone into.
fn outputs(devices: &IMMDeviceEnumerator) -> Vec<String> {
    let mut found = vec![];
    for role in [eConsole, eCommunications] {
        if let Ok(id) = unsafe { devices.GetDefaultAudioEndpoint(eRender, role) }.and_then(|d| device_id(&d))
            && !found.contains(&id)
        {
            found.push(id);
        }
    }
    found
}

fn device_id(d: &IMMDevice) -> Result<String> {
    unsafe {
        let raw = d.GetId()?;
        let id = raw.to_string().unwrap_or_default();
        CoTaskMemFree(Some(raw.0.cast()));
        Ok(id)
    }
}

/// True when one of `pids` is playing on an output, but on none of `outputs`.
fn plays_elsewhere(devices: &IMMDeviceEnumerator, pids: &[(u32, u32)], outputs: &[String]) -> Result<bool> {
    let mut elsewhere = false;
    unsafe {
        let all = devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for i in 0..all.GetCount()? {
            let d = all.Item(i)?;
            let sessions = d.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None)?.GetSessionEnumerator()?;
            for j in 0..sessions.GetCount()? {
                let s: IAudioSessionControl2 = sessions.GetSession(j)?.cast()?;
                let pid = s.GetProcessId().unwrap_or(0);
                if s.GetState()? == AudioSessionStateActive && pids.iter().any(|p| p.0 == pid) {
                    if outputs.contains(&device_id(&d)?) {
                        return Ok(false);
                    }
                    elsewhere = true;
                }
            }
        }
    }
    Ok(elsewhere)
}

/// Something to record sound from.
#[derive(Clone, PartialEq)]
enum From {
    Discord(u32),
    Output(String),
}

/// What to record right now. `everything` is the user's choice.
fn wanted(devices: &IMMDeviceEnumerator, everything: bool) -> Vec<From> {
    let pids = discord_processes();
    let discord = discords(&pids).into_iter().map(From::Discord);
    if !everything {
        return discord.collect();
    }
    let outputs = outputs(devices);
    // Discord can be set to its own output, which the usual ones don't carry.
    let alone = plays_elsewhere(devices, &pids, &outputs).unwrap_or(false);
    outputs.into_iter().map(From::Output).chain(discord.filter(|_| alone)).collect()
}

/// The user's choice: everything they hear instead of Discord only.
pub fn everything() -> bool {
    crate::system::text_setting("Sound").as_deref() == Some("everything")
}
pub fn set_everything(on: bool) {
    crate::system::set_text_setting("Sound", if on { "everything" } else { "" });
}

pub fn is_discord(exe: &str) -> bool {
    ["discord.exe", "discordptb.exe", "discordcanary.exe"].contains(&exe.to_lowercase().as_str())
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Activated(mpsc::Sender<()>);
impl IActivateAudioInterfaceCompletionHandler_Impl for Activated_Impl {
    fn ActivateCompleted(&self, _: Ref<IActivateAudioInterfaceAsyncOperation>) -> Result<()> {
        let _ = self.0.send(());
        Ok(())
    }
}

/// An audio client that hears only what process `pid` and its children play.
fn loopback_of(pid: u32) -> Result<IAudioClient> {
    unsafe {
        let params = Box::new(AUDIOCLIENT_ACTIVATION_PARAMS {
            ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
            Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
                ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                    TargetProcessId: pid,
                    ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
                },
            },
        });
        // Only borrows `params`, so it must not be cleared like an owning PROPVARIANT.
        let blob = ManuallyDrop::new(PROPVARIANT {
            Anonymous: PROPVARIANT_0 {
                Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                    vt: VT_BLOB,
                    Anonymous: PROPVARIANT_0_0_0 {
                        blob: BLOB {
                            cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                            pBlobData: (&raw const *params).cast_mut().cast(),
                        },
                    },
                    ..Default::default()
                }),
            },
        });
        let (tx, rx) = mpsc::channel();
        let handler: IActivateAudioInterfaceCompletionHandler = Activated(tx).into();
        let op = ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, &IAudioClient::IID, Some(&**(&raw const blob)), &handler)?;
        if rx.recv_timeout(Duration::from_secs(5)).is_err() {
            Box::leak(params); // Windows may still read it
            return Err(missing("answer from Windows' app sound capture"));
        }
        let (mut code, mut client) = (windows::core::HRESULT(0), None::<IUnknown>);
        op.GetActivateResult(&mut code, &mut client)?;
        code.ok()?;
        client.ok_or_else(|| missing("app sound"))?.cast()
    }
}

/// One open recording of what is being played.
struct Source {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    channels: usize,
    next: i64,
    /// When something last arrived. Discord's capture delivers constantly, even in silence.
    fed: Instant,
}

impl Source {
    fn open(from: &From, devices: &IMMDeviceEnumerator) -> Result<Self> {
        unsafe {
            // Every channel is taken and folded here: Windows' own surround-to-stereo mix is far too quiet.
            let (client, channels, mask) = match from {
                From::Discord(pid) => (loopback_of(*pid)?, 8, 0x63F), // 7.1 surround
                From::Output(id) => {
                    let client: IAudioClient = devices.GetDevice(&HSTRING::from(id))?.Activate(CLSCTX_ALL, None)?;
                    let own = client.GetMixFormat()?;
                    let wide = (*own).cbSize >= 22;
                    let mask = if wide { (*own.cast::<WAVEFORMATEXTENSIBLE>()).dwChannelMask } else { 0 };
                    let channels = (*own).nChannels;
                    CoTaskMemFree(Some(own.cast()));
                    (client, channels, mask)
                }
            };
            let format = WAVEFORMATEXTENSIBLE {
                Format: WAVEFORMATEX {
                    wFormatTag: 0xFFFE, // extensible
                    nChannels: channels,
                    nSamplesPerSec: RATE,
                    nAvgBytesPerSec: RATE * channels as u32 * 4,
                    nBlockAlign: channels * 4,
                    wBitsPerSample: 32,
                    cbSize: 22,
                },
                Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: 32 },
                dwChannelMask: mask,
                SubFormat: MFAudioFormat_Float,
            };
            let flags = AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, SECOND / 2, 0, (&raw const format).cast(), None)?;
            let capture = client.GetService()?;
            client.Start()?;
            Ok(Self { client, capture, channels: channels as usize, next: 0, fed: Instant::now() })
        }
    }

    fn read(&mut self, sound: &mut Sound) -> Result<()> {
        unsafe {
            while self.capture.GetNextPacketSize()? > 0 {
                let (mut p, mut n, mut flags, mut qpc) = (std::ptr::null_mut(), 0, 0, 0u64);
                self.capture.GetBuffer(&mut p, &mut n, &mut flags, None, Some(&mut qpc))?;
                self.fed = Instant::now();
                // Packets normally follow each other exactly; jump only for a real gap.
                let at = sound.frame_at(qpc as i64);
                if (at - self.next).abs() > RATE as i64 / 20 {
                    self.next = at;
                }
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 == 0 {
                    let all = std::slice::from_raw_parts(p.cast::<f32>(), n as usize * self.channels);
                    sound.add(self.next, all.chunks_exact(self.channels).map(stereo));
                }
                self.next += n as i64;
                self.capture.ReleaseBuffer(n)?;
            }
        }
        Ok(())
    }
}
impl Drop for Source {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}

/// Folds one frame to stereo. Plain stereo passes through at full volume.
/// Channel order is Windows' standard: L R C LFE, then back and side pairs.
fn stereo(c: &[f32]) -> [f32; 2] {
    const K: f32 = 0.707;
    match *c {
        [] => [0.; 2],
        [m] => [m, m],
        [l, r] => [l, r],
        [l, r, c] => [l + K * c, r + K * c],
        [l, r, bl, br] => [l + K * bl, r + K * br],
        [l, r, c, _, ref rest @ ..] => {
            let side = |n: usize| rest.iter().skip(n).step_by(2).sum::<f32>() * K;
            [l + K * c + side(0), r + K * c + side(1)]
        }
    }
}

/// Records what was picked: Discord, or everything. Silence while nothing plays.
fn audio(rec: &Recorder) -> Result<()> {
    unsafe {
        // A busy game must not starve this thread, or stretches of sound would be lost.
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
    }
    let devices: IMMDeviceEnumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
    let mut sound = Sound::new()?;
    let mut open: Vec<(From, Source)> = vec![];
    let (mut checked, mut problem) = (None::<Instant>, String::new());
    while rec.on() {
        if checked.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            checked = Some(Instant::now());
            let everything = everything();
            if everything == sound.level.is_some() {
                sound.level = (!everything).then(Leveller::new);
            }
            let want = wanted(&devices, everything);
            open.retain(|o| want.contains(&o.0));
            for from in want {
                if open.iter().any(|o| o.0 == from) {
                    continue;
                }
                match Source::open(&from, &devices) {
                    Ok(s) => open.push((from, s)),
                    Err(e) if e.to_string() != problem => {
                        problem = e.to_string();
                        log(&format!("clip sound: {problem}"));
                    }
                    Err(_) => {}
                }
            }
            rec.ring.lock().unwrap().sources = match (open.len(), everything) {
                (0, false) => "nothing (Discord isn't running)".into(),
                (0, true) => "nothing (no output found)".into(),
                (n, false) => format!("Discord ({n})"),
                (n, true) => format!("everything ({n} outputs)"),
            };
        }
        // One that fails or goes dead is dropped here and reopened right away.
        open.retain_mut(|(from, s)| {
            let dead = matches!(from, From::Discord(_)) && s.fed.elapsed() > Duration::from_secs(1);
            let ok = !dead && s.read(&mut sound).is_ok();
            if !ok {
                log("clip sound: capture stopped, restarting it");
                checked = None;
            }
            ok
        });
        sound.encode(rec)?;
        thread::sleep(Duration::from_millis(15));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(sec: f64, key: bool) -> Packet {
        Packet { time: (sec * SECOND as f64) as i64, length: 0, key, data: Arc::new([]) }
    }

    #[test]
    fn ring_keeps_just_over_a_minute() {
        let mut r = Ring::default();
        for i in 0..900 {
            let s = i as f64 / 10.;
            r.audio.push_back(packet(s, true));
            r.video.push_back(packet(s, i % 10 == 0));
            r.trim();
        }
        let kept = (r.video.back().unwrap().time - r.video[0].time) as f64 / SECOND as f64;
        assert!((60. ..61.1).contains(&kept), "{kept}");
        assert!(r.video[0].key);
        assert!(r.audio[0].time >= r.video[0].time);
    }

    /// Prints, once a second, how loud and how late Discord's sound arrives. Stores nothing.
    /// `NOTCH_WATCH=50 cargo test watch_discord -- --nocapture`
    #[test]
    fn watch_discord() {
        let Some(secs) = std::env::var("NOTCH_WATCH").ok().and_then(|s| s.parse::<u64>().ok()) else { return };
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let only = std::env::var("NOTCH_PID").ok().and_then(|s| s.parse().ok());
        let devices: IMMDeviceEnumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).unwrap() };
        let from = only.map_or_else(|| discords(&discord_processes()), |p| vec![p]);
        let src: Vec<_> = from.into_iter().map(|p| (p, Source::open(&From::Discord(p), &devices).unwrap())).collect();
        println!("watching {:?}", src.iter().map(|s| s.0).collect::<Vec<_>>());
        for _ in 0..secs {
            let t = Instant::now();
            let (mut peak, mut late, mut early, mut packets, mut silent, mut odd) = (0f32, i64::MIN, i64::MAX, 0, 0, 0);
            while t.elapsed() < Duration::from_secs(1) {
                for (_, s) in &src {
                    unsafe {
                        while s.capture.GetNextPacketSize().unwrap() > 0 {
                            let (mut p, mut n, mut flags, mut qpc) = (std::ptr::null_mut(), 0, 0, 0u64);
                            s.capture.GetBuffer(&mut p, &mut n, &mut flags, None, Some(&mut qpc)).unwrap();
                            let l = (now() - qpc as i64) / 10_000;
                            (late, early, packets) = (late.max(l), early.min(l), packets + 1);
                            silent += (flags & 2 != 0) as u32;
                            odd += (flags & !2 != 0) as u32;
                            for v in std::slice::from_raw_parts(p.cast::<f32>(), n as usize * s.channels) {
                                peak = peak.max(v.abs());
                            }
                            s.capture.ReleaseBuffer(n).unwrap();
                        }
                    }
                }
                thread::sleep(Duration::from_millis(15));
            }
            println!("W {} peak {peak:.4} packets {packets} silent {silent} odd {odd} age {early}..{late} ms", now() / SECOND);
        }
    }

    #[test]
    fn quiet_voices_come_up_and_loud_ones_stay() {
        let mut l = Leveller::new();
        let mut run = |amp: f32, secs: f32| {
            let mut peak = 0f32;
            for i in 0..(secs * RATE as f32) as usize {
                let v = l.next([(i as f32 * 0.05).sin() * amp; 2])[0].abs();
                if i as f32 > (secs - 0.2) * RATE as f32 {
                    peak = peak.max(v);
                }
                assert!(v <= 0.95, "distorts: {v}");
            }
            peak
        };
        assert!((0.3..0.45).contains(&run(0.04, 2.))); // a quiet friend
        assert!((0.75..0.85).contains(&run(0.8, 1.))); // then a loud one, untouched
        assert!(run(0.01, 4.) > 0.1); // someone barely audible
        assert!(run(0.0005, 8.) < 0.01); // silence isn't blown up into noise
    }

    #[test]
    fn discord_main_process() {
        assert_eq!(discords(&[(10, 1), (11, 10), (12, 10), (50, 2), (51, 50)]), [10, 50]);
        assert!(discords(&[]).is_empty());
    }

    #[test]
    fn only_discord_counts() {
        assert!(is_discord("Discord.exe") && is_discord("DiscordPTB.exe"));
        assert!(!is_discord("chrome.exe") && !is_discord("NotDiscord.exe") && !is_discord(""));
    }

    #[test]
    fn stereo_keeps_volume() {
        assert_eq!(stereo(&[0.5, -0.5]), [0.5, -0.5]);
        assert_eq!(stereo(&[0.5, 0.25, 0., 0., 0., 0., 0., 0.]), [0.5, 0.25]);
        // Back left + side left, with the bass channel ignored.
        let [l, r] = stereo(&[0., 0., 0., 1., 0.1, 0., 0.1, 0.]);
        assert!((l - 0.1414).abs() < 1e-3 && r == 0.);
    }

    #[test]
    fn finds_parameter_sets() {
        let d = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 3, 0, 0, 1, 0x65, 9, 9];
        assert_eq!(parameter_sets(&d), [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 3]);
    }
}
