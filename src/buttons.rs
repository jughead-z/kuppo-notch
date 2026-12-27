//! The buttons in other apps' notifications. Windows only hands out the text, but keeps a notification as
//! the app wrote it in a file of this user, which is read here and never changed. A click does what
//! Windows would do: open the button's link, or tell the app which one it was.
use crate::messages::{Button, Press};
use std::ffi::{c_char, c_int, c_void};
use windows::{
    Data::Xml::Dom::{XmlDocument, XmlElement},
    Win32::{
        Foundation::PROPERTYKEY,
        System::Com::*,
        UI::{
            Notifications::{INotificationActivationCallback, NOTIFICATION_USER_INPUT_DATA},
            Shell::{IShellItem2, SHCreateItemFromParsingName},
            WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow},
        },
    },
    core::{GUID, HSTRING, Interface, Result},
};

/// Which program an app wants to be told by, as its Start menu entry has it.
const TOLD_BY: PROPERTYKEY = PROPERTYKEY { fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3), pid: 26 };

// Windows' own copy of SQLite.
#[link(name = "winsqlite3", kind = "raw-dylib")]
unsafe extern "C" {
    fn sqlite3_open_v2(file: *const c_char, db: *mut *mut c_void, flags: c_int, vfs: *const c_char) -> c_int;
    fn sqlite3_busy_timeout(db: *mut c_void, ms: c_int) -> c_int;
    fn sqlite3_prepare_v2(db: *mut c_void, sql: *const c_char, len: c_int, out: *mut *mut c_void, rest: *mut *const c_char) -> c_int;
    fn sqlite3_bind_int64(s: *mut c_void, i: c_int, v: i64) -> c_int;
    fn sqlite3_step(s: *mut c_void) -> c_int;
    fn sqlite3_column_blob(s: *mut c_void, i: c_int) -> *const u8;
    fn sqlite3_column_bytes(s: *mut c_void, i: c_int) -> c_int;
    fn sqlite3_finalize(s: *mut c_void) -> c_int;
    fn sqlite3_close(db: *mut c_void) -> c_int;
}

/// The notification as its app wrote it.
fn written(id: u32) -> Option<String> {
    let file = format!("{}\\Microsoft\\Windows\\Notifications\\wpndatabase.db\0", std::env::var("LOCALAPPDATA").ok()?);
    let (mut db, mut s, mut out) = (std::ptr::null_mut(), std::ptr::null_mut(), None);
    unsafe {
        // 1: read only.
        if sqlite3_open_v2(file.as_ptr().cast(), &mut db, 1, std::ptr::null()) == 0 {
            sqlite3_busy_timeout(db, 300);
            let sql = c"select Payload from Notification where Id = ? and Type = 'toast'";
            if sqlite3_prepare_v2(db, sql.as_ptr(), -1, &mut s, std::ptr::null_mut()) == 0 && sqlite3_bind_int64(s, 1, id as i64) == 0 && sqlite3_step(s) == 100 {
                let (p, n) = (sqlite3_column_blob(s, 0), sqlite3_column_bytes(s, 0));
                if !p.is_null() && n > 0 {
                    out = String::from_utf8(std::slice::from_raw_parts(p, n as usize).to_vec()).ok();
                }
            }
            sqlite3_finalize(s);
        }
        sqlite3_close(db);
    }
    out
}

/// The buttons as label, what they carry, and whether that is a link.
fn parse(xml: &str) -> Result<Vec<(String, String, bool)>> {
    let doc = XmlDocument::new()?;
    doc.LoadXml(&HSTRING::from(xml.trim_start_matches('\u{FEFF}')))?;
    // With a field to fill in, a button alone says too little.
    if doc.GetElementsByTagName(&HSTRING::from("input"))?.Length()? > 0 {
        return Ok(vec![]);
    }
    let (all, mut out) = (doc.GetElementsByTagName(&HSTRING::from("action"))?, vec![]);
    for i in 0..all.Length()? {
        let e: XmlElement = all.Item(i)?.cast()?;
        let get = |k: &str| e.GetAttribute(&HSTRING::from(k)).map(|s| s.to_string_lossy()).unwrap_or_default();
        let (kind, label) = (get("activationType").to_lowercase(), get("content").split_whitespace().collect::<Vec<_>>().join(" "));
        // "system" is for snoozing and dismissing.
        if label.is_empty() || get("placement").eq_ignore_ascii_case("contextMenu") || !matches!(kind.as_str(), "" | "foreground" | "background" | "protocol") {
            continue;
        }
        out.push((label.chars().take(40).collect(), get("arguments"), kind == "protocol"));
    }
    out.truncate(5);
    Ok(out)
}
/// A link has a scheme; "C:\..." has a drive.
fn is_link(s: &str) -> bool {
    s.split_once(':').is_some_and(|(k, _)| k.len() > 1 && k.starts_with(|c: char| c.is_ascii_alphabetic()) && k.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))) && !s.to_lowercase().starts_with("file:")
}

fn told_by(app: &str) -> Option<GUID> {
    let key = format!("Software\\Classes\\AppUserModelId\\{app}");
    if let Some(g) = crate::system::class_text(&key, "CustomActivator") {
        return GUID::try_from(g.trim_matches(['{', '}'])).ok();
    }
    unsafe {
        let i: IShellItem2 = SHCreateItemFromParsingName(&HSTRING::from(format!("shell:AppsFolder\\{app}")), None).ok()?;
        i.GetCLSID(&TOLD_BY).ok().filter(|g| *g != GUID::zeroed())
    }
}

/// Only buttons that would do something when clicked here.
pub fn of(id: u32, open: &str) -> Vec<Button> {
    let app = open.strip_prefix("shell:AppsFolder\\").unwrap_or("");
    let Some(all) = written(id).and_then(|x| parse(&x).ok()).filter(|a| !a.is_empty()) else { return vec![] };
    let told = std::cell::LazyCell::new(|| told_by(app).filter(|_| !app.is_empty()));
    let press = |args: String, link: bool| match link {
        true => is_link(&args).then_some(Press::Link(args)),
        false => told.map(|g| Press::Tell(g, app.into(), args)),
    };
    all.into_iter().filter_map(|(label, args, link)| Some(Button { label, press: press(args, link)? })).collect()
}

/// Tells an app which of its buttons it was. The app may come to the front for it.
pub fn tell(class: GUID, app: &str, args: &str) -> Result<()> {
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let c: INotificationActivationCallback = CoCreateInstance(&class, None, CLSCTX_LOCAL_SERVER)?;
        c.Activate(&HSTRING::from(app), &HSTRING::from(args), &[] as &[NOTIFICATION_USER_INPUT_DATA])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::core::IUnknown;

    #[test]
    fn reads_buttons() {
        crate::system::use_com();
        let x = |inner: &str| format!("<toast><visual/><actions>{inner}</actions></toast>");
        let got = parse(&x("<action content='Yes &amp; go' arguments='a=1&amp;b=2'/><action content='Web' activationType='protocol' arguments='https://example.com'/><action content='Later' activationType='system' arguments='snooze'/><action content='Off' placement='contextMenu' arguments='x'/>")).unwrap();
        assert_eq!(got, [("Yes & go".into(), "a=1&b=2".into(), false), ("Web".into(), "https://example.com".into(), true)]);
        assert!(parse(&x("<input id='t' type='text'/><action content='Send' arguments='s'/>")).unwrap().is_empty());
        assert!(parse("<toast").is_err());
        assert!(is_link("cursor://open?x=1") && is_link("ms-settings:about"));
        assert!(!is_link("C:\\a.exe") && !is_link("a.exe") && !is_link("file:///c:/a.exe") && !is_link("\\\\pc\\a:b"));
        assert!(of(u32::MAX, "").is_empty());
    }

    #[windows::core::implement(INotificationActivationCallback)]
    struct Told(std::sync::Mutex<std::sync::mpsc::Sender<(String, String)>>);
    impl windows::Win32::UI::Notifications::INotificationActivationCallback_Impl for Told_Impl {
        fn Activate(&self, app: &windows::core::PCWSTR, args: &windows::core::PCWSTR, _: *const NOTIFICATION_USER_INPUT_DATA, _: u32) -> Result<()> {
            let _ = unsafe { self.0.lock().unwrap().send((app.to_string()?, args.to_string()?)) };
            Ok(())
        }
    }
    #[windows::core::implement(IClassFactory)]
    struct Maker(std::sync::Mutex<std::sync::mpsc::Sender<(String, String)>>);
    impl IClassFactory_Impl for Maker_Impl {
        fn CreateInstance(&self, _: windows::core::Ref<IUnknown>, id: *const GUID, out: *mut *mut c_void) -> Result<()> {
            let app: INotificationActivationCallback = Told(std::sync::Mutex::new(self.0.lock().unwrap().clone())).into();
            unsafe { app.query(id, out).ok() }
        }
        fn LockServer(&self, _: windows::core::BOOL) -> Result<()> {
            Ok(())
        }
    }
    /// A made-up app from a script beside this gets told about its button. Run with NOTCH_PRESS=<its class>.
    #[test]
    fn a_real_press() {
        let Ok(class) = std::env::var("NOTCH_PRESS") else { return };
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let class = GUID::try_from(class.as_str()).unwrap();
        let (tx, told) = std::sync::mpsc::channel();
        let maker: IClassFactory = Maker(std::sync::Mutex::new(tx)).into();
        let key = unsafe { CoRegisterClassObject(&class, &maker, CLSCTX_LOCAL_SERVER, REGCLS_MULTIPLEUSE).unwrap() };
        let start = std::time::Instant::now();
        while start.elapsed().as_secs() < 20 {
            std::thread::sleep(std::time::Duration::from_millis(200));
            for o in crate::messages::earlier().unwrap().iter().filter(|o| o.m.app == "Notch test") {
                let b = of(o.m.id, &o.m.open);
                println!("buttons {b:?}, there after {:?}", start.elapsed());
                if b.is_empty() {
                    continue;
                }
                crate::messages::press(&o.m, &b[0]);
                println!("told {:?}", told.recv_timeout(std::time::Duration::from_secs(5)).unwrap());
                std::thread::sleep(std::time::Duration::from_millis(500));
                println!("gone from the list {}", crate::messages::earlier().unwrap().iter().all(|a| a.m.id != o.m.id));
                unsafe { CoRevokeClassObject(key).unwrap() };
                return;
            }
        }
        panic!("nothing came");
    }
}
