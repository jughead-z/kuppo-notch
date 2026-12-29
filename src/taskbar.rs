//! What the bottom bar needs from Windows: open windows, pinned apps, icons, volume and network,
//! and putting the Windows bar away and back.
use crate::{icons, system, tools};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use windows::{
    Networking::Connectivity::NetworkInformation,
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        Media::Audio::{Endpoints::IAudioEndpointVolume, *},
        Storage::Packaging::Appx::GetApplicationUserModelId,
        System::{Com::*, Threading::*},
        UI::{Input::KeyboardAndMouse::*, Shell::PropertiesSystem::*, Shell::*, WindowsAndMessaging::*},
    },
    core::{BOOL, BSTR, GUID, HSTRING, Interface, PCWSTR, PWSTR, Result, w},
};

/// An app on the bar. `key` is the same for its shortcut and its windows.
#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Debug)]
pub struct Pin {
    pub name: String,
    pub open: String,
    #[serde(default)]
    pub args: String,
    pub key: String,
    /// A program whose icon looks better than the one of `open`.
    #[serde(default)]
    pub face: String,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Window {
    pub id: isize,
    pub key: String,
    /// What starts another one of these.
    pub open: String,
    pub face: String,
    pub title: String,
}

/// Lower case, without the version folder some apps change with every update.
fn key_of(path: &str) -> String {
    let version = |p: &&str| !p.strip_prefix("app-").is_some_and(|v| v.starts_with(|c: char| c.is_ascii_digit()));
    path.to_lowercase().split('\\').filter(version).collect::<Vec<_>>().join("\\")
}

const APP_ID: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3), pid: 5 };
const DESCRIPTION: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x0cef7d53_fa64_11d1_a203_0000f81fedee), pid: 3 };

/// Key, what opens it, and the program with its icon.
pub type Owner = (String, String, String);
/// The program behind a window.
pub fn owner(h: HWND, pid: u32) -> Option<Owner> {
    unsafe {
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let (mut b, mut n) = ([0u16; 1024], 1024);
        let path = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n);
        let path = path.map(|_| String::from_utf16_lossy(&b[..n as usize]));
        let mut n = b.len() as u32;
        let store = GetApplicationUserModelId(p, &mut n, Some(PWSTR(b.as_mut_ptr()))) == ERROR_SUCCESS;
        let mut face = String::new();
        let mut id = store.then(|| String::from_utf16_lossy(&b[..n.saturating_sub(1) as usize]));
        let _ = CloseHandle(p);
        let path = path.ok()?;
        // Store apps' windows belong to a shared Windows program and carry their own name.
        if path.to_lowercase().ends_with("\\applicationframehost.exe") {
            let of = || -> Result<String> {
                let v = SHGetPropertyStoreForWindow::<IPropertyStore>(h)?.GetValue(&APP_ID)?;
                Ok(String::from_utf16_lossy(&BSTR::try_from(&v)?))
            };
            id = Some(of().ok().filter(|s| !s.is_empty())?);
        } else if store {
            face = path.clone();
        }
        Some(match id {
            Some(id) => (id.to_lowercase(), format!("shell:AppsFolder\\{id}"), face),
            None => (key_of(&path), path, face),
        })
    }
}

/// The normal icon of the program behind a window.
pub fn face_of(h: HWND) -> Option<Vec<u8>> {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    let (_, open, face) = owner(h, pid)?;
    icon(if face.is_empty() { &open } else { &face })
}

pub fn title(h: HWND) -> String {
    let mut b = [0u16; 256];
    let n = unsafe { GetWindowTextW(h, &mut b) }.max(0) as usize;
    String::from_utf16_lossy(&b[..n])
}
fn class(h: HWND) -> String {
    let mut b = [0u16; 64];
    let n = unsafe { GetClassNameW(h, &mut b) }.max(0) as usize;
    String::from_utf16_lossy(&b[..n])
}

/// Whether Windows itself would show this window on its bar.
fn belongs(h: HWND) -> bool {
    unsafe {
        if !IsWindowVisible(h).as_bool() {
            return false;
        }
        let ex = WINDOW_EX_STYLE(GetWindowLongPtrW(h, GWL_EXSTYLE) as u32);
        let owned = GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid());
        let asks = ex.contains(WS_EX_APPWINDOW);
        if !asks && (owned || ex.contains(WS_EX_TOOLWINDOW) || ex.contains(WS_EX_NOACTIVATE)) {
            return false;
        }
        // Sleeping store apps and windows on other desktops.
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4);
        cloaked == 0 && !matches!(class(h).as_str(), "Progman" | "WorkerW")
    }
}

/// Windows of our own are left out, except in tests.
const OWN: &str = if cfg!(test) { "Try " } else { "\0" };

/// Remembers which program each window belongs to; asking Windows every time is slow.
#[derive(Default)]
pub struct Windows {
    owners: HashMap<(isize, u32), Option<Owner>>,
}
impl Windows {
    pub fn list(&mut self) -> Vec<Window> {
        let mut out = self.in_front();
        // Oldest first, so the list doesn't shuffle as windows come to the front.
        out.sort_by_key(|w| w.id);
        out
    }
    /// The one used last comes first.
    pub fn in_front(&mut self) -> Vec<Window> {
        unsafe extern "system" fn each(h: HWND, out: LPARAM) -> BOOL {
            unsafe { (*(out.0 as *mut Vec<HWND>)).push(h) };
            true.into()
        }
        let mut all: Vec<HWND> = vec![];
        unsafe {
            let _ = EnumWindows(Some(each), LPARAM(&raw mut all as isize));
        }
        let mut seen = HashMap::new();
        let mut out = vec![];
        for h in all.into_iter().filter(|h| belongs(*h)) {
            let mut pid = 0;
            unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
            let title = title(h);
            if title.is_empty() || pid == std::process::id() && !title.starts_with(OWN) {
                continue;
            }
            let id = (h.0 as isize, pid);
            let who = self.owners.remove(&id).unwrap_or_else(|| owner(h, pid));
            if let Some((key, open, face)) = who.clone() {
                out.push(Window { id: id.0, key, open, face, title });
            }
            seen.insert(id, who);
        }
        self.owners = seen;
        out
    }
}

/// The window in front, or the one it is a dialog of.
pub fn front() -> isize {
    unsafe {
        let h = GetForegroundWindow();
        let top = GetAncestor(h, GA_ROOTOWNER);
        if top.is_invalid() { h.0 as isize } else { top.0 as isize }
    }
}
pub fn show(id: isize) {
    let h = HWND(id as _);
    unsafe {
        if IsIconic(h).as_bool() {
            let _ = ShowWindowAsync(h, SW_RESTORE);
        }
        let _ = SetForegroundWindow(GetLastActivePopup(h));
    }
}
pub fn minimised(id: isize) -> bool {
    unsafe { IsIconic(HWND(id as _)).as_bool() }
}
pub fn minimise(id: isize) {
    unsafe {
        let _ = ShowWindowAsync(HWND(id as _), SW_MINIMIZE);
    }
}
pub fn close(id: isize) {
    unsafe {
        let _ = PostMessageW(Some(HWND(id as _)), WM_SYSCOMMAND, WPARAM(SC_CLOSE as usize), LPARAM(0));
    }
}

pub fn launch(open: &str, args: &str) {
    let dir = Path::new(open).parent().filter(|d| d.is_dir()).map(HSTRING::from).unwrap_or_default();
    let dir = if dir.is_empty() { PCWSTR::null() } else { PCWSTR(dir.as_ptr()) };
    unsafe {
        ShellExecuteW(None, w!("open"), &system::exact(open), &HSTRING::from(args), dir, SW_SHOWNORMAL);
    }
}

/// How an app calls itself.
pub fn name(open: &str) -> String {
    if open.to_lowercase().ends_with("\\windows\\explorer.exe") {
        return "File Explorer".into();
    }
    let of = || -> Result<String> {
        unsafe {
            let i: IShellItem2 = SHCreateItemFromParsingName(&HSTRING::from(open), None)?;
            let p = i.GetString(&DESCRIPTION).or_else(|_| i.GetDisplayName(SIGDN_NORMALDISPLAY))?;
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0.cast()));
            Ok(s)
        }
    };
    let file = || Path::new(open).file_stem().unwrap_or_default().to_string_lossy().to_string();
    of().ok().filter(|s| !s.trim().is_empty()).unwrap_or_else(file)
}

pub const ICON: u32 = 64;
/// An app's icon as `ICON` rows of BGRA, colours already multiplied by alpha.
pub fn icon(open: &str) -> Option<Vec<u8>> {
    if open.is_empty() {
        return None;
    }
    let get = |px: u32| -> Result<Vec<u8>> {
        unsafe {
            let f: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(open), None)?;
            let side = px as i32;
            let b = f.GetImage(SIZE { cx: side, cy: side }, SIIGBF_ICONONLY)?;
            let mut i = BITMAPINFO::default();
            i.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: side,
                biHeight: -side,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            };
            let mut out = vec![0u8; (px * px * 4) as usize];
            let dc = GetDC(None);
            let n = GetDIBits(dc, b, 0, px, Some(out.as_mut_ptr().cast()), &mut i, DIB_RGB_COLORS);
            ReleaseDC(None, dc);
            let _ = DeleteObject(b.into());
            if n == side { Ok(out) } else { Err(E_FAIL.into()) }
        }
    };
    let mut px = get(ICON).ok()?;
    if px.iter().skip(3).step_by(4).all(|a| *a == 0) {
        px.iter_mut().skip(3).step_by(4).for_each(|a| *a = 255);
    }
    // Some icons come with plain colours; those would glow at the edges.
    if px.chunks_exact(4).any(|p| p[..3].iter().any(|c| *c > p[3])) {
        for p in px.chunks_exact_mut(4) {
            let a = p[3] as u32;
            p[..3].iter_mut().for_each(|c| *c = (*c as u32 * a / 255) as u8);
        }
    }
    let side = ICON as usize;
    if [0, side - 1, side * (side - 1), side * side - 1].iter().all(|c| px[c * 4 + 3] == 255) {
        if let Some(near) = get(BIG as u32).ok().and_then(|b| closer(&b)) {
            px = near;
        }
        round_tile(&mut px);
    }
    Some(px)
}

const BIG: usize = 256;
/// Store apps' icons are small logos on large plain tiles. This moves in on the logo.
fn closer(big: &[u8]) -> Option<Vec<u8>> {
    let at = |x: usize, y: usize| &big[(y * BIG + x) * 4..][..4];
    let plain = at(2, 2);
    let differs = |p: &[u8]| p.iter().zip(plain).any(|(a, b)| a.abs_diff(*b) > 12);
    if [(BIG - 3, 2), (2, BIG - 3), (BIG - 3, BIG - 3), (BIG / 2, 2)].iter().any(|c| differs(at(c.0, c.1))) {
        return None;
    }
    let (mut from, mut to) = ((BIG, BIG), (0, 0));
    for (x, y) in (0..BIG * BIG).map(|i| (i % BIG, i / BIG)).filter(|c| differs(at(c.0, c.1))) {
        from = (from.0.min(x), from.1.min(y));
        to = (to.0.max(x), to.1.max(y));
    }
    let logo = (to.0.checked_sub(from.0)?).max(to.1.checked_sub(from.1)?) + 1;
    // The logo takes up about two thirds of the new tile; big ones stay as they are.
    let cut = (logo * 3 / 2).max(ICON as usize);
    if cut >= BIG * 9 / 10 {
        return None;
    }
    let start = |a: usize, b: usize| ((a + b) / 2).saturating_sub(cut / 2).min(BIG - cut);
    let (x0, y0, side) = (start(from.0, to.0), start(from.1, to.1), ICON as usize);
    let mut out = Vec::with_capacity(side * side * 4);
    for (x, y) in (0..side * side).map(|i| (i % side, i / side)) {
        let span = |v: usize| v * cut / side..((v + 1) * cut / side).max(v * cut / side + 1);
        let (mut sum, mut n) = ([0u32; 4], 0);
        for (sx, sy) in span(y).flat_map(|sy| span(x).map(move |sx| (sx, sy))) {
            at(x0 + sx, y0 + sy).iter().zip(&mut sum).for_each(|(c, s)| *s += *c as u32);
            n += 1;
        }
        out.extend(sum.map(|s| (s / n) as u8));
    }
    Some(out)
}

/// Gives a square tile round corners like the rest.
fn round_tile(px: &mut [u8]) {
    const R: f32 = 15.;
    let side = ICON as usize;
    for (i, p) in px.chunks_exact_mut(4).enumerate() {
        let from = |v: usize| (R - (v as f32 + 0.5)).max(v as f32 + 0.5 - (side as f32 - R)).max(0.);
        let k = (R + 0.5 - from(i % side).hypot(from(i / side))).clamp(0., 1.);
        p.iter_mut().for_each(|c| *c = (*c as f32 * k) as u8);
    }
}

/// Turns a shortcut's target into a pin.
fn pin_of(name: &str, path: &str, args: &str) -> Option<Pin> {
    if name == "File Explorer" {
        let open = format!("{}\\explorer.exe", std::env::var("WINDIR").ok()?);
        return Some(Pin { name: name.into(), key: key_of(&open), open, args: String::new(), face: String::new() });
    }
    if path.is_empty() {
        return None;
    }
    // Discord and others start through a helper that is told which program to run.
    let real = args.split_once("--processStart").map(|a| a.1.split_whitespace().next().unwrap_or("").trim_matches('"'));
    let key = match real {
        Some(exe) if !exe.is_empty() => key_of(&Path::new(path).with_file_name(exe).to_string_lossy()),
        _ => key_of(path),
    };
    Some(Pin { name: name.into(), open: path.into(), args: args.into(), key, face: String::new() })
}

/// The apps pinned to the Windows bar, in its order.
pub fn windows_pins() -> Vec<Pin> {
    let dir = PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default())
        .join("Microsoft\\Internet Explorer\\Quick Launch\\User Pinned\\TaskBar");
    let order = system::pinned_order();
    let place = |file: &str| {
        let f: Vec<u8> = file.encode_utf16().flat_map(u16::to_le_bytes).collect();
        order.windows(f.len()).position(|w| w == f).unwrap_or(usize::MAX)
    };
    let read = |path: &Path| -> Result<(String, String)> {
        unsafe {
            let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            l.cast::<IPersistFile>()?.Load(&HSTRING::from(path), STGM_READ)?;
            let (mut p, mut a) = ([0u16; 1024], [0u16; 1024]);
            let _ = l.GetPath(&mut p, std::ptr::null_mut(), 0);
            let _ = l.GetArguments(&mut a);
            let s = |b: &[u16]| String::from_utf16_lossy(&b[..b.iter().position(|c| *c == 0).unwrap_or(0)]);
            Ok((s(&p), s(&a)))
        }
    };
    let mut all: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|f| {
            let path = f.path();
            let file = path.file_name()?.to_string_lossy().to_string();
            let name = file.strip_suffix(".lnk")?;
            let (target, args) = read(&path).ok()?;
            Some((place(&file), pin_of(name, &target, &args)?))
        })
        .collect();
    all.sort_by_key(|p| p.0);
    all.into_iter().map(|p| p.1).collect()
}

/// The pin for something found in the Start menu, matching the windows it will open.
pub fn pin_for(f: &tools::Found) -> Pin {
    const TARGET: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0xb9b4b3fc_2b51_4a42_b5d8_324146afcf25), pid: 2 };
    const ARGUMENTS: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x436f2667_14e2_4feb_b30a_146c53b5b674), pid: 100 };
    let read = |key: &PROPERTYKEY| -> Result<String> {
        unsafe {
            let i: IShellItem2 = SHCreateItemFromParsingName(&HSTRING::from(&f.target), None)?;
            let p = i.GetString(key)?;
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0.cast()));
            Ok(s)
        }
    };
    let id = f.target.strip_prefix("shell:AppsFolder\\").unwrap_or(&f.target);
    if id == "Microsoft.Windows.Explorer" {
        return pin_of("File Explorer", "", "").unwrap();
    }
    let program = read(&TARGET).ok().filter(|t| t.to_lowercase().ends_with(".exe"));
    let mut pin = program.and_then(|t| pin_of(&f.name, &t, &read(&ARGUMENTS).unwrap_or_default())).unwrap_or_else(|| Pin { key: id.to_lowercase(), ..Default::default() });
    // Opening it the way the Start menu does always works.
    (pin.face, pin.name) = (std::mem::replace(&mut pin.open, f.target.clone()), f.name.clone());
    pin.args.clear();
    pin
}

/// Whether the window in front reaches into `r`; None while Windows' own menus or we are in front.
pub fn front_covers(r: RECT) -> Option<bool> {
    unsafe {
        let h = GetForegroundWindow();
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        match class(h).as_str() {
            _ if h.is_invalid() || pid == std::process::id() => return None,
            "Shell_TrayWnd" | "NotifyIconOverflowWindow" | "Windows.UI.Core.CoreWindow" | "MultitaskingViewFrame" | "#32768" => return None,
            "Progman" | "WorkerW" => return Some(false),
            _ => {}
        }
        if IsIconic(h).as_bool() {
            return Some(false);
        }
        let mut w = RECT::default();
        if DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, (&raw mut w).cast(), size_of::<RECT>() as u32).is_err() {
            return None;
        }
        Some(w.left < r.right && w.right > r.left && w.top < r.bottom && w.bottom > r.top)
    }
}

/// Whether a browser is in front.
pub fn front_browses() -> bool {
    let h = unsafe { GetForegroundWindow() };
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    owner(h, pid).is_some_and(|(key, _, face)| {
        // One from the Store has its program in `face`.
        let path = if face.is_empty() { key } else { face.to_lowercase() };
        path.rsplit('\\').next().is_some_and(|exe| browsers().contains(exe))
    })
}
/// Those that may not have told Windows about themselves, such as ones that run without being installed.
const BROWSERS: [&str; 16] = ["chrome.exe", "msedge.exe", "firefox.exe", "brave.exe", "opera.exe", "vivaldi.exe", "arc.exe", "zen.exe", "librewolf.exe", "waterfox.exe", "floorp.exe", "chromium.exe", "thorium.exe", "comet.exe", "dia.exe", "duckduckgo.exe"];
/// The programs of all browsers, in lower case. Each one that is installed is on Windows' own list.
fn browsers() -> &'static HashSet<String> {
    static ALL: std::sync::OnceLock<HashSet<String>> = std::sync::OnceLock::new();
    ALL.get_or_init(|| system::browser_commands().iter().filter_map(|c| program(c)).chain(BROWSERS.map(String::from)).collect())
}
/// `chrome.exe` out of `"C:\Program Files\...\chrome.exe" --flag`.
fn program(command: &str) -> Option<String> {
    let c = command.trim().to_lowercase();
    let path = &c[..c.find(".exe")? + 4];
    path.rsplit(['\\', '"', '/']).next().map(String::from)
}

/// Whether an app has our place. Switching apps leaves it free for an instant, which doesn't count.
#[derive(Default)]
pub struct Cover {
    on: bool,
    free: Option<Instant>,
}
impl Cover {
    pub fn on(&self) -> bool {
        self.on
    }
    /// A free place has to be looked at again soon.
    pub fn unsure(&self) -> bool {
        self.free.is_some()
    }
    /// True when it changed.
    pub fn see(&mut self, covered: Option<bool>, now: Instant) -> bool {
        match covered {
            Some(false) if self.on => {
                if now - *self.free.get_or_insert(now) < Duration::from_millis(250) {
                    return false;
                }
                *self = Self::default();
                true
            }
            Some(true) => {
                self.free = None;
                !std::mem::replace(&mut self.on, true)
            }
            _ => false,
        }
    }
}

/// Brings something out while the pointer rests on an edge of the screen, and for a moment after it leaves.
#[derive(Default)]
pub struct Edge {
    since: Option<Instant>,
    /// Someone clicking at the very edge wants what is there, not us.
    clicked: bool,
    out: Option<Instant>,
}
impl Edge {
    pub fn is_out(&self) -> bool {
        self.out.is_some()
    }
    pub fn reset(&mut self) {
        *self = Self::default();
    }
    /// True when it just came out or went back.
    pub fn watch(&mut self, at_edge: bool, inside: bool, down: bool, rest: Duration, now: Instant) -> bool {
        if let Some(t) = self.out {
            if inside {
                self.out = Some(now);
            } else if now - t > Duration::from_millis(500) {
                self.reset();
                return true;
            }
            return false;
        }
        if !at_edge {
            self.reset();
            return false;
        }
        self.clicked |= down;
        if self.clicked || now - *self.since.get_or_insert(now) < rest {
            return false;
        }
        self.out = Some(now);
        true
    }
}
/// Where the pointer is, and whether a button is held.
pub fn pointer() -> (POINT, bool) {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
        let held = |k: VIRTUAL_KEY| GetAsyncKeyState(k.0 as i32) as u16 & 0x8000 != 0;
        (p, held(VK_LBUTTON) || held(VK_RBUTTON))
    }
}

// ---- Sound and network ----

fn speaker() -> Result<IAudioEndpointVolume> {
    unsafe {
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        all.GetDefaultAudioEndpoint(eRender, eConsole)?.Activate(CLSCTX_ALL, None)
    }
}
/// Loudness from 0 to 1, and whether it is muted.
pub fn volume() -> Option<(f32, bool)> {
    unsafe {
        let s = speaker().ok()?;
        Some((s.GetMasterVolumeLevelScalar().ok()?, s.GetMute().ok()?.as_bool()))
    }
}
pub fn set_volume(v: f32, mute: bool) {
    unsafe {
        if let Ok(s) = speaker() {
            let _ = s.SetMasterVolumeLevelScalar(v.clamp(0., 1.), &crate::sound::OURS);
            let _ = s.SetMute(mute, &crate::sound::OURS);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Net {
    None,
    Cable,
    /// Bars, 0 to 5.
    Wifi(u8),
}
pub fn net() -> Net {
    let Ok(p) = NetworkInformation::GetInternetConnectionProfile() else { return Net::None };
    if p.IsWlanConnectionProfile().unwrap_or(false) {
        return Net::Wifi(p.GetSignalBars().and_then(|b| b.Value()).unwrap_or(5));
    }
    Net::Cable
}

// ---- The Windows bar ----

fn tray() -> Option<HWND> {
    unsafe { FindWindowW(w!("Shell_TrayWnd"), None).ok().filter(|h| !h.is_invalid()) }
}
/// Makes the Windows bar see-through and lets clicks pass, or undoes that. Really hiding it would make
/// Windows rearrange every open window each time, which takes a second or two.
fn clear(t: HWND, on: bool) {
    let ghost = (WS_EX_LAYERED | WS_EX_TRANSPARENT).0 as isize;
    unsafe {
        let style = GetWindowLongPtrW(t, GWL_EXSTYLE);
        if on {
            let (mut alpha, mut flags) = (255, LAYERED_WINDOW_ATTRIBUTES_FLAGS(0));
            let _ = GetLayeredWindowAttributes(t, None, Some(&mut alpha), Some(&mut flags));
            if style & ghost != ghost || alpha != 0 {
                SetWindowLongPtrW(t, GWL_EXSTYLE, style | ghost);
                let _ = SetLayeredWindowAttributes(t, COLORREF(0), 0, LWA_ALPHA);
            }
        } else if style & ghost != 0 {
            let _ = SetLayeredWindowAttributes(t, COLORREF(0), 255, LWA_ALPHA);
            SetWindowLongPtrW(t, GWL_EXSTYLE, style & !ghost);
            let _ = RedrawWindow(Some(t), None, None, RDW_INVALIDATE | RDW_FRAME | RDW_ALLCHILDREN);
        }
    }
}

/// Held while the Windows bar's own setting changes.
static CHANGING: Mutex<()> = Mutex::new(());
/// Remembers that the Windows bar didn't hide by itself before we came.
const BEFORE: &str = "WindowsBar";

fn hides_itself(t: HWND) -> bool {
    let mut d = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, hWnd: t, ..Default::default() };
    unsafe { SHAppBarMessage(ABM_GETSTATE, &mut d) as u32 & ABS_AUTOHIDE != 0 }
}
fn hide_itself(t: HWND, on: bool) {
    let state = if on { ABS_AUTOHIDE } else { ABS_ALWAYSONTOP };
    let mut d = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, hWnd: t, lParam: LPARAM(state as isize), ..Default::default() };
    unsafe {
        SHAppBarMessage(ABM_SETSTATE, &mut d);
    }
}

fn screen() -> RECT {
    unsafe {
        let mut m = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY), &mut m);
        m.rcMonitor
    }
}
/// How far down maximised windows reach.
fn free_bottom() -> i32 {
    let mut now = RECT::default();
    unsafe {
        let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some((&raw mut now).cast()), Default::default());
    }
    now.bottom
}
/// Whether apps are being kept off our place.
static CLAIMED: AtomicBool = AtomicBool::new(false);
/// Asks Windows to keep the lowest `height` pixels free on behalf of our window; 0 gives them back.
fn reserve(ours: HWND, height: i32) {
    let s = screen();
    let mut d = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, hWnd: ours, uCallbackMessage: WM_APP + 1, uEdge: ABE_BOTTOM, ..Default::default() };
    unsafe {
        if height == 0 {
            SHAppBarMessage(ABM_REMOVE, &mut d);
        } else {
            SHAppBarMessage(ABM_NEW, &mut d);
            d.rc = RECT { top: s.bottom - height, ..s };
            SHAppBarMessage(ABM_SETPOS, &mut d);
        }
    }
    CLAIMED.store(height != 0, Ordering::Relaxed);
}

/// Puts the Windows bar away and keeps the lowest `height` pixels free for our window; with 0, apps can
/// use the whole screen. Safe to repeat.
pub fn put_away(ours: HWND, height: i32) {
    let Some(t) = tray() else { return };
    clear(t, true);
    let settled = if height == 0 { !CLAIMED.load(Ordering::Relaxed) } else { free_bottom() == screen().bottom - height };
    if hides_itself(t) && settled {
        return;
    }
    // Windows moves every maximised window before it answers, so not on the drawing thread.
    let (t, ours) = (t.0 as isize, ours.0 as isize);
    std::thread::spawn(move || {
        if let Ok(_one) = CHANGING.try_lock() {
            let (t, ours) = (HWND(t as _), HWND(ours as _));
            if !unsafe { IsWindow(Some(ours)) }.as_bool() {
                return;
            }
            icons::keep(|| {
                if !hides_itself(t) {
                    system::set_text_setting(BEFORE, "shown");
                    hide_itself(t, true);
                }
                if !settled {
                    reserve(ours, height);
                }
            });
        }
    });
}
/// Shows the Windows bar, for its small icons.
pub fn peek() {
    if let Some(t) = tray() {
        unsafe {
            clear(t, false);
            // It slides in when it has the keyboard, and out again when it loses it.
            let _ = SetForegroundWindow(t);
        }
    }
}
/// True while the pointer or an open list of small icons still needs the Windows bar.
pub fn peeking() -> bool {
    unsafe {
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let more = FindWindowW(w!("NotifyIconOverflowWindow"), None).is_ok_and(|h| IsWindowVisible(h).as_bool());
        let menu = FindWindowW(w!("#32768"), None).is_ok_and(|h| IsWindowVisible(h).as_bool());
        let mut r = RECT::default();
        let over = tray().is_some_and(|t| GetWindowRect(t, &mut r).is_ok() && PtInRect(&r, p).as_bool());
        more || menu || over
    }
}
/// Everything as it was. What it needs is saved, so it also works after a crash or a power cut.
pub fn bring_back(ours: HWND) {
    let ours = ours.0 as isize;
    icons::keep_aside(move || give_back(HWND(ours as _)));
}
/// The same while Windows ends, when every moment counts.
pub fn bring_back_now(ours: HWND) {
    icons::remember();
    give_back(ours);
}
fn give_back(ours: HWND) {
    // Waits for a change that is still being made.
    let _one = CHANGING.lock();
    if CLAIMED.load(Ordering::Relaxed) {
        reserve(ours, 0);
    }
    let Some(t) = tray() else { return };
    if system::text_setting(BEFORE).is_some() {
        hide_itself(t, false);
        system::set_text_setting(BEFORE, "");
    }
    clear(t, false);
}
/// True when an earlier run ended without bringing the Windows bar back.
pub fn left_behind() -> bool {
    system::text_setting(BEFORE).is_some()
}

pub const GUARD: &str = "--bar-guard";
static GUARDING: std::sync::Mutex<Option<std::process::Child>> = std::sync::Mutex::new(None);
/// A second, tiny copy of Notch that waits for this one to end, however it ends, and brings back the
/// Windows bar and Windows' notifications. One does for both.
pub fn start_guard() {
    let mut one = GUARDING.lock().unwrap_or_else(|e| e.into_inner());
    if one.as_mut().is_some_and(|g| matches!(g.try_wait(), Ok(None))) {
        return;
    }
    let make = || std::process::Command::new(std::env::current_exe().ok()?).arg(GUARD).arg(std::process::id().to_string()).spawn().ok();
    *one = make();
}
/// Everything is back already.
pub fn end_guard() {
    if let Some(mut g) = GUARDING.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = g.kill();
        let _ = g.wait();
    }
}
/// Returns once that process is gone.
pub fn wait_for(pid: u32) {
    unsafe {
        if let Ok(p) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            WaitForSingleObject(p, INFINITE);
            let _ = CloseHandle(p);
        }
    }
}
pub fn guard(pid: Option<u32>) {
    if let Some(p) = pid {
        wait_for(p);
    }
    // Windows itself drops the claim of a window that is gone.
    if left_behind() {
        bring_back(HWND::default());
    }
    system::use_com();
    crate::quiet::give_back();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browsers_are_known() {
        assert_eq!(program("\"C:\\Program Files\\Mozilla Firefox\\firefox.exe\" -osint").as_deref(), Some("firefox.exe"));
        assert_eq!(program("C:\\Apps\\Some Browser.exe").as_deref(), Some("some browser.exe"));
        assert_eq!(program("nothing"), None);
        assert!(["chrome.exe", "msedge.exe", "firefox.exe", "brave.exe"].iter().all(|b| browsers().contains(*b)));
        assert!(!browsers().contains("explorer.exe") && !browsers().contains("code.exe"));
    }

    #[test]
    fn shortcuts_match_their_windows() {
        let d = "C:\\Users\\Sam\\AppData\\Local\\Discord";
        let pin = pin_of("Discord", &format!("{d}\\Update.exe"), "--processStart Discord.exe").unwrap();
        assert_eq!(pin.key, key_of(&format!("{d}\\app-1.0.9213\\Discord.exe")));
        let new = pin_of("Discord", &format!("{d}\\Discord.exe"), "--processStart Discord.exe").unwrap();
        assert_eq!(new.key, pin.key);
        assert_eq!(key_of("C:\\App-Store\\app-x\\A.exe"), "c:\\app-store\\app-x\\a.exe");
        assert!(pin_of("File Explorer", "", "").unwrap().key.ends_with("\\explorer.exe"));
        assert!(pin_of("Broken", "", "").is_none());
    }

    #[test]
    fn small_logos_come_closer() {
        let tile = |from: usize, to: usize| -> Vec<u8> {
            (0..BIG * BIG).flat_map(|i| if (from..to).contains(&(i % BIG)) && (from..to).contains(&(i / BIG)) { [255; 4] } else { [200, 90, 0, 255] }).collect()
        };
        let near = closer(&tile(100, 156)).unwrap();
        let white = near.chunks_exact(4).filter(|p| p[0] == 255).count() as f32 / (ICON * ICON) as f32;
        assert!((0.35..0.55).contains(&white), "{white}");
        // Large logos, and tiles without any, stay as they are.
        assert!(closer(&tile(30, 226)).is_none() && closer(&tile(0, 0)).is_none());
    }

    #[test]
    fn switching_apps_does_not_uncover() {
        let (t, ms, mut c) = (Instant::now(), Duration::from_millis, Cover::default());
        assert!(!c.see(Some(false), t) && c.see(Some(true), t) && c.on());
        assert!(!c.see(Some(false), t + ms(100)) && c.unsure() && !c.see(None, t + ms(150)));
        assert!(!c.see(Some(true), t + ms(200)) && !c.unsure());
        assert!(!c.see(Some(false), t + ms(1000)) && c.see(Some(false), t + ms(1260)) && !c.on());
    }

    #[test]
    fn edge() {
        let (t, ms, rest) = (Instant::now(), Duration::from_millis, Duration::from_millis(300));
        let mut e = Edge::default();
        // Passing by does nothing, resting does.
        assert!(!e.watch(true, true, false, rest, t) && !e.watch(false, false, false, rest, t + ms(200)));
        assert!(!e.watch(true, true, false, rest, t + ms(300)) && !e.watch(true, true, false, rest, t + ms(500)));
        assert!(e.watch(true, true, false, rest, t + ms(600)) && e.is_out());
        // It stays while the pointer is on it, then goes.
        assert!(!e.watch(false, true, false, rest, t + ms(5000)) && !e.watch(false, false, false, rest, t + ms(5400)));
        assert!(e.watch(false, false, false, rest, t + ms(5600)) && !e.is_out());
        // A click at the edge is for the app there, until the pointer leaves and returns.
        assert!(!e.watch(true, true, true, rest, t + ms(6000)) && !e.watch(true, true, false, rest, t + ms(9000)));
        e.watch(false, false, false, rest, t + ms(9100));
        assert!(!e.watch(true, true, false, rest, t + ms(9200)) && e.watch(true, true, false, rest, t + ms(9600)));
    }

    #[test]
    fn start_menu_pins_match_the_bar() {
        system::use_com();
        let all = tools::apps();
        for p in windows_pins() {
            let same: Vec<_> = all.iter().filter(|f| f.name == p.name).map(|f| pin_for(f).key).collect();
            assert!(same.is_empty() || same.contains(&p.key), "{} is {} but the Start menu says {same:?}", p.name, p.key);
        }
    }

    /// Reads this PC, changes nothing.
    #[test]
    fn reads_the_bar() {
        system::use_com();
        let (pins, all) = (windows_pins(), Windows::default().list());
        for p in &pins {
            println!("pin {} | {} | icon {}", p.name, p.key, icon(&p.open).is_some());
        }
        for w in &all {
            println!("window of {} | {} | icon {}", name(&w.open), w.key, icon(&w.open).is_some());
        }
        println!("{:?} {:?}", volume(), net());
        assert!(pins.iter().all(|p| icon(&p.open).is_some_and(|i| i.len() == (ICON * ICON * 4) as usize)));
    }
}
