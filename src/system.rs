//! Small Windows helpers: clock text, fullscreen detection, start with Windows.
use std::{
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
};
use windows::{
    Win32::{
        Foundation::*,
        Globalization::*,
        Graphics::Gdi::*,
        System::{DataExchange::*, Memory::*, Registry::*, SystemInformation::*, Threading::*, Time::*},
        UI::{Input::KeyboardAndMouse::*, Shell::ShellExecuteW, WindowsAndMessaging::*},
    },
    core::{HSTRING, PCWSTR, w},
};

/// The buffer up to its terminating NUL; `n` counts that NUL.
fn text(buf: &[u16], n: i32) -> String {
    String::from_utf16_lossy(&buf[..(n - 1).max(0) as usize])
}

/// A moment on a wall clock.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Local {
    pub year: i64,
    pub month: i64,
    pub day: i64,
    pub hour: i64,
    pub minute: i64,
}
impl From<SYSTEMTIME> for Local {
    fn from(t: SYSTEMTIME) -> Self {
        let [year, month, day, hour, minute] = [t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute].map(i64::from);
        Self { year, month, day, hour, minute }
    }
}
/// Windows' own count of time (tenths of a microsecond since 1601) on this PC's clock.
pub fn local_of(time: i64) -> Local {
    let f = FILETIME { dwLowDateTime: time as u32, dwHighDateTime: (time >> 32) as u32 };
    let (mut utc, mut here) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        let _ = FileTimeToSystemTime(&f, &mut utc);
        let _ = SystemTimeToTzSpecificLocalTimeEx(None, &utc, &mut here);
    }
    here.into()
}
/// Seconds since 1970 for a time on this PC's clock.
pub fn utc_of(l: &Local) -> Option<i64> {
    let here = SYSTEMTIME { wYear: l.year as u16, wMonth: l.month as u16, wDay: l.day as u16, wHour: l.hour as u16, wMinute: l.minute as u16, ..Default::default() };
    let (mut utc, mut f) = (SYSTEMTIME::default(), FILETIME::default());
    unsafe {
        TzSpecificLocalTimeToSystemTimeEx(None, &here, &mut utc).ok()?;
        SystemTimeToFileTime(&utc, &mut f).ok()?;
    }
    Some(((f.dwHighDateTime as i64) << 32 | f.dwLowDateTime as i64) / 10_000_000 - 11_644_473_600)
}
pub fn local() -> Local {
    unsafe { GetLocalTime() }.into()
}

/// The time now in a zone, by Windows' name for it.
pub fn time_in(zone: &str) -> Option<Local> {
    unsafe {
        let mut z = DYNAMIC_TIME_ZONE_INFORMATION::default();
        for i in 0.. {
            if EnumDynamicTimeZoneInformation(i, &mut z) != 0 {
                return None;
            }
            let end = z.TimeZoneKeyName.iter().position(|c| *c == 0).unwrap_or(0);
            if String::from_utf16_lossy(&z.TimeZoneKeyName[..end]) == zone {
                break;
            }
        }
        let mut t = SYSTEMTIME::default();
        SystemTimeToTzSpecificLocalTimeEx(Some(&z), &GetSystemTime(), &mut t).ok()?;
        Some(t.into())
    }
}

/// Written the way this PC writes times.
pub fn time_of(t: &Local) -> String {
    let [y, mo, d, h, mi] = [t.year, t.month, t.day, t.hour, t.minute].map(|v| v as u16);
    let t = SYSTEMTIME { wYear: y, wMonth: mo, wDay: d, wHour: h, wMinute: mi, ..Default::default() };
    let (mut b, none) = ([0u16; 64], PCWSTR::null());
    let n = unsafe { GetTimeFormatEx(none, TIME_NOSECONDS, Some(&t), none, Some(&mut b)) };
    text(&b, n)
}
pub fn time_text() -> String {
    time_of(&local())
}

/// When the mouse or keyboard was last used, on Windows' own clock; 0 when it doesn't say.
pub fn last_input() -> u32 {
    let mut i = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    unsafe { if GetLastInputInfo(&mut i).as_bool() { i.dwTime } else { 0 } }
}
/// Seconds since the mouse or keyboard was last used.
pub fn idle_seconds() -> u32 {
    let last = last_input();
    if last == 0 { 0 } else { unsafe { GetTickCount() }.wrapping_sub(last) / 1000 }
}

/// Program name of the window in front, without its folder. Never its title.
pub fn front_app() -> Option<String> {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
        if pid == 0 || pid == std::process::id() {
            return None;
        }
        let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let (mut b, mut n) = ([0u16; 512], 512);
        let r = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, windows::core::PWSTR(b.as_mut_ptr()), &mut n);
        let _ = CloseHandle(p);
        r.ok()?;
        let path = String::from_utf16_lossy(&b[..n as usize]);
        let name = std::path::Path::new(&path).file_stem()?.to_string_lossy().to_string();
        let mut c = name.chars();
        Some(c.next()?.to_uppercase().chain(c).collect())
    }
}

/// Whether Windows is set to show animations.
pub fn animations() -> bool {
    // Tests can't depend on this PC's setting: GitHub's machines have animations off.
    if cfg!(test) {
        return true;
    }
    use windows::Win32::UI::WindowsAndMessaging::*;
    let mut on = windows::core::BOOL(1);
    unsafe {
        let _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some((&raw mut on).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
    }
    on.as_bool()
}

/// Needed once on every thread that talks to the Windows shell.
pub fn use_com() {
    use windows::Win32::System::Com::*;
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
}

/// Opens a file or web address with its usual app.
/// Where a program like "explorer.exe" really is. Windows would look next to Notch first, which is often
/// the downloads folder, and start whatever has that name there.
pub fn program(name: &str) -> Option<PathBuf> {
    let windows = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into()));
    let own = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.to_path_buf()));
    let path = std::env::var_os("PATH").unwrap_or_default();
    find_program(name, [windows.join("System32"), windows].into_iter().chain(std::env::split_paths(&path)), own.as_deref())
}
fn find_program(name: &str, folders: impl Iterator<Item = PathBuf>, own: Option<&Path>) -> Option<PathBuf> {
    let same = |a: &Path, b: &Path| a.components().eq(b.components()) || a.to_string_lossy().trim_end_matches('\\').eq_ignore_ascii_case(b.to_string_lossy().trim_end_matches('\\'));
    folders.filter(|d| d.is_absolute() && !own.is_some_and(|o| same(d, o))).map(|d| d.join(name)).find(|p| p.is_file())
}
/// The same for what a click opens; addresses, paths and unknown names stay as they are.
pub fn exact(what: &str) -> HSTRING {
    let bare = what.to_lowercase().ends_with(".exe") && !what.contains(['\\', '/', ':']);
    bare.then(|| program(what)).flatten().map_or_else(|| what.into(), |p| p.as_os_str().into())
}
pub fn open(what: &str) {
    let what = exact(what);
    unsafe {
        ShellExecuteW(None, w!("open"), &what, None, None, SW_SHOWNORMAL);
    }
}

/// Shows a file in its folder.
pub fn reveal(path: &str) {
    if let Some(e) = program("explorer.exe") {
        let _ = std::process::Command::new(e).raw_arg(format!("/select,\"{path}\"")).spawn();
    }
}

/// Text on the clipboard, for pasting.
pub fn clipboard() -> Option<String> {
    unsafe {
        OpenClipboard(None).ok()?;
        let read = || {
            let h = GetClipboardData(13).ok()?; // CF_UNICODETEXT
            let g = HGLOBAL(h.0);
            let p = GlobalLock(g) as *const u16;
            if p.is_null() {
                return None;
            }
            let most = GlobalSize(g) / 2;
            let n = (0..most).take_while(|i| *p.add(*i) != 0).count();
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
            let _ = GlobalUnlock(g);
            Some(s)
        };
        let s = read();
        let _ = CloseClipboard();
        s
    }
}

/// The Windows bar's own list of pinned apps; shortcut names appear in it in order.
pub fn pinned_order() -> Vec<u8> {
    let key = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Taskband");
    let mut b = vec![0u8; 256 * 1024];
    let mut n = b.len() as u32;
    let out = Some(b.as_mut_ptr().cast());
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, key, w!("Favorites"), RRF_RT_REG_BINARY, None, out, Some(&mut n)) };
    b.truncate(if r == ERROR_SUCCESS { n as usize } else { 0 });
    b
}

/// The day, short: "Thu 24 Dec".
pub fn short_date() -> String {
    let (mut b, none) = ([0u16; 64], PCWSTR::null());
    let n = unsafe { GetDateFormatEx(none, ENUM_DATE_FORMATS_FLAGS(0), Some(&GetLocalTime()), w!("ddd d MMM"), Some(&mut b), none) };
    text(&b, n)
}

/// A date written this PC's way after a pattern, such as "MMMM yyyy".
pub fn date_as(y: i64, m: i64, d: i64, pattern: &str) -> String {
    let t = SYSTEMTIME { wYear: y as u16, wMonth: m as u16, wDay: d as u16, ..Default::default() };
    let (mut b, none) = ([0u16; 96], PCWSTR::null());
    let n = unsafe { GetDateFormatEx(none, ENUM_DATE_FORMATS_FLAGS(0), Some(&t), &HSTRING::from(pattern), Some(&mut b), none) };
    text(&b, n)
}
/// The day a week starts with, 0 for Sunday.
pub fn first_weekday() -> i64 {
    let mut b = [0u16; 8];
    let n = unsafe { GetLocaleInfoEx(PCWSTR::null(), LOCALE_IFIRSTDAYOFWEEK, Some(&mut b)) };
    // Windows counts from Monday.
    text(&b, n).parse::<i64>().map_or(0, |d| (d + 1) % 7)
}

pub fn date_text() -> String {
    let mut b = [0u16; 96];
    let none = PCWSTR::null();
    let n = unsafe { GetDateFormatEx(none, DATE_LONGDATE, Some(&GetLocalTime()), none, Some(&mut b), none) };
    text(&b, n)
}

/// Every screen, the main one first and then from left to right.
pub fn screens() -> Vec<RECT> {
    unsafe extern "system" fn one(_: HMONITOR, _: HDC, r: *mut RECT, all: LPARAM) -> windows::core::BOOL {
        unsafe { (*(all.0 as *mut Vec<RECT>)).push(*r) };
        true.into()
    }
    let mut all: Vec<RECT> = vec![];
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(one), LPARAM(&raw mut all as isize));
        if all.is_empty() {
            all.push(RECT { left: 0, top: 0, right: GetSystemMetrics(SM_CXSCREEN), bottom: GetSystemMetrics(SM_CYSCREEN) });
        }
    }
    // The main screen always starts at zero.
    all.sort_by_key(|r| ((r.left, r.top) != (0, 0), r.left, r.top));
    all
}

/// True when the focused window covers the whole main screen (a game or fullscreen video).
pub fn fullscreen() -> bool {
    fullscreen_on(screens()[0])
}
/// The same for any screen.
pub fn fullscreen_on(s: RECT) -> bool {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_invalid() || hwnd == GetShellWindow() {
            return false;
        }
        let mut class = [0u16; 64];
        let n = GetClassNameW(hwnd, &mut class).max(0) as usize;
        if matches!(String::from_utf16_lossy(&class[..n]).as_str(), "Progman" | "WorkerW") {
            return false;
        }
        // Maximised windows also cover the screen when the taskbar auto-hides.
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        if IsZoomed(hwnd).as_bool() && style & WS_CAPTION.0 == WS_CAPTION.0 {
            return false;
        }
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_err() {
            return false;
        }
        r.left <= s.left && r.top <= s.top && r.right >= s.right && r.bottom >= s.bottom
    }
}

const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const NAME: PCWSTR = w!("Notch");

/// Local date and time that is safe in a file name.
pub fn file_stamp() -> String {
    let t = unsafe { GetLocalTime() };
    let (y, mo, d) = (t.wYear, t.wMonth, t.wDay);
    format!("{y}-{mo:02}-{d:02} {:02}-{:02}-{:02}", t.wHour, t.wMinute, t.wSecond)
}

const SETTINGS: PCWSTR = w!("Software\\Notch");

/// A saved on/off choice; everything is on until switched off.
pub fn setting(name: &str) -> bool {
    let (mut v, mut n) = (1u32, 4u32);
    let name = HSTRING::from(name);
    let out = Some((&raw mut v).cast());
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, SETTINGS, &name, RRF_RT_REG_DWORD, None, out, Some(&mut n)) };
    r != ERROR_SUCCESS || v != 0
}
pub fn set_setting(name: &str, on: bool) {
    let (v, name) = (on as u32, HSTRING::from(name));
    unsafe {
        let _ = RegSetKeyValueW(HKEY_CURRENT_USER, SETTINGS, &name, REG_DWORD.0, Some((&raw const v).cast()), 4);
    }
}

/// Text that a program left in the registry about itself, for this user or for all.
pub fn class_text(key: &str, name: &str) -> Option<String> {
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE].into_iter().find_map(|root| {
        let mut b = [0u16; 300];
        let mut n = size_of_val(&b) as u32;
        let r = unsafe { RegGetValueW(root, &key, &name, RRF_RT_REG_SZ, None, Some(b.as_mut_ptr().cast()), Some(&mut n)) };
        let s = text(&b, n as i32 / 2);
        (r == ERROR_SUCCESS && !s.is_empty()).then_some(s)
    })
}
/// What starts each browser that is installed.
pub fn browser_commands() -> Vec<String> {
    const LIST: &str = "SOFTWARE\\Clients\\StartMenuInternet";
    let mut all = vec![];
    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let mut list = HKEY::default();
        if unsafe { RegOpenKeyExW(root, &HSTRING::from(LIST), None, KEY_READ, &mut list) }.is_err() {
            continue;
        }
        for i in 0.. {
            let mut b = [0u16; 256];
            if unsafe { RegEnumKeyW(list, i, Some(&mut b)) }.is_err() {
                break;
            }
            let n = b.iter().position(|c| *c == 0).unwrap_or(b.len());
            all.extend(class_text(&format!("{LIST}\\{}\\shell\\open\\command", String::from_utf16_lossy(&b[..n])), ""));
        }
        unsafe {
            let _ = RegCloseKey(list);
        }
    }
    all
}
pub fn text_setting(name: &str) -> Option<String> {
    let (mut b, name) = ([0u16; 300], HSTRING::from(name));
    let mut n = size_of_val(&b) as u32;
    let out = Some(b.as_mut_ptr().cast());
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, SETTINGS, &name, RRF_RT_REG_SZ, None, out, Some(&mut n)) };
    let s = text(&b, n as i32 / 2);
    (r == ERROR_SUCCESS && !s.is_empty()).then_some(s)
}
pub fn set_text_setting(name: &str, value: &str) {
    let (v, name) = (HSTRING::from(value), HSTRING::from(name));
    let bytes = (v.len() as u32 + 1) * 2;
    unsafe {
        let _ = RegSetKeyValueW(HKEY_CURRENT_USER, SETTINGS, &name, REG_SZ.0, Some(v.as_ptr().cast()), bytes);
    }
}

pub fn autostart() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, NAME, RRF_RT_REG_SZ, None, None, None) == ERROR_SUCCESS }
}

pub fn set_autostart(on: bool) {
    unsafe {
        if !on {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, NAME);
            return;
        }
        let Ok(exe) = std::env::current_exe() else { return };
        let v = HSTRING::from(format!("\"{}\"", exe.display()));
        let bytes = (v.len() as u32 + 1) * 2;
        let _ = RegSetKeyValueW(HKEY_CURRENT_USER, RUN, NAME, REG_SZ.0, Some(v.as_ptr().cast()), bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_real_programs_start() {
        let dir = std::env::temp_dir().join(format!("notch-Program-{}", std::process::id()));
        let (own, tools) = (dir.join("Downloads"), dir.join("tools"));
        for d in [&own, &tools] {
            std::fs::create_dir_all(d).unwrap();
            std::fs::write(d.join("gh.exe"), "").unwrap();
        }
        std::fs::write(own.join("fake.exe"), "").unwrap();
        let shouted = PathBuf::from(own.to_string_lossy().to_uppercase() + "\\");
        let find = |name: &str| find_program(name, [own.clone(), shouted.clone(), PathBuf::from("."), tools.clone()].into_iter(), Some(&own));
        // Never what lies next to Notch, however its folder is written.
        assert_eq!((find("gh.exe"), find("fake.exe")), (Some(tools.join("gh.exe")), None));
        std::fs::remove_dir_all(dir).unwrap();

        let at = |name: &str| program(name).unwrap().to_string_lossy().to_lowercase();
        assert!(at("explorer.exe").ends_with("\\windows\\explorer.exe"));
        for name in ["shutdown.exe", "rundll32.exe", "taskmgr.exe"] {
            assert!(at(name).ends_with(&format!("\\windows\\system32\\{name}")));
        }
        assert_eq!(exact("Explorer.exe").to_string_lossy().to_lowercase(), at("explorer.exe"));
        for same in ["ms-settings:sound", "https://example.com/a.exe", "C:\\Apps\\a.exe", "shell:Downloads", "no such thing.exe"] {
            assert_eq!(exact(same).to_string_lossy(), same);
        }
    }
}
