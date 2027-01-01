//! New messages and other notifications, as Windows itself gets them. They are shown and forgotten:
//! nothing is saved or sent anywhere.
use crate::{Event, Tx, ask, buttons, offers, quiet, reader, sound, store::Store, system, taskbar};
use std::{
    cell::Cell,
    collections::{BTreeSet, HashSet},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};
use windows::{
    UI::Notifications::{
        Management::{UserNotificationListener, UserNotificationListenerAccessStatus},
        NotificationKinds, UserNotification,
    },
    Win32::{
        Foundation::{CloseHandle, HWND},
        Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
        System::{
            Com::{CLSCTX_ALL, CoCreateInstance},
            Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW},
            Variant::VARIANT,
        },
        UI::{Accessibility::*, WindowsAndMessaging::*},
    },
    core::{GUID, PWSTR},
};

/// Whether the user wants them. The reader looks at this each time.
pub static ON: AtomicBool = AtomicBool::new(false);
/// Whether Windows' own notifications are kept quiet, so that nothing shows twice.
pub static ONLY_HERE: AtomicBool = AtomicBool::new(false);
/// Whether a new one makes a small sound.
pub static SOUND: AtomicBool = AtomicBool::new(false);

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Message {
    /// What opens the app, and its name.
    pub open: String,
    pub app: String,
    pub title: String,
    pub text: String,
    pub icon: Option<Vec<u8>>,
    /// How many came from this app without being shown on their own.
    pub count: usize,
    /// Its sound was played.
    pub heard: bool,
    /// Windows' number for it.
    pub id: u32,
    /// What can be clicked, and the number of the question when Claude waits for it.
    pub buttons: Vec<Button>,
    pub ask: u64,
    /// Only to be answered when all of the text shows.
    pub whole: bool,
}
#[derive(Clone, PartialEq, Debug)]
pub struct Button {
    pub label: String,
    pub press: Press,
}
/// Whether other apps' buttons are wanted; not until the user says so.
pub fn with_buttons() -> bool {
    !system::setting("NoMessageButtons")
}
/// What a click on a button does.
#[derive(Clone, PartialEq, Debug)]
pub enum Press {
    /// Answers a question of Claude's with this button.
    Answer(u64, usize),
    Link(String),
    /// Tells the app: whom, its name, and what the button carries.
    Tell(GUID, String, String),
    /// Installs the new version of Notch.
    Update,
    /// Cuts this clip, or copies the file.
    Cut(std::path::PathBuf),
    CopyFile(std::path::PathBuf),
    /// Copies a code to sign in with.
    CopyCode(String),
    /// Opens a downloaded file, or shows where it is.
    Open(std::path::PathBuf),
    Show(std::path::PathBuf),
    Nothing,
}
pub fn press(m: &Message, b: &Button) {
    UNSEEN.lock().unwrap_or_else(|e| e.into_inner()).remove(&m.id);
    let (id, asked, itself, press) = (m.id, m.ask, m.open.clone(), b.press.clone());
    std::thread::spawn(move || {
        system::use_com();
        match press {
            Press::Answer(id, i) => return ask::answer(id, i),
            // The window sees to this one itself.
            Press::Update | Press::Cut(_) | Press::CopyFile(_) | Press::CopyCode(_) | Press::Nothing => return,
            Press::Open(p) => return system::open(&p.to_string_lossy()),
            Press::Show(p) => return system::reveal(&p.to_string_lossy()),
            Press::Link(l) => {
                system::open(&l);
                if asked != 0 {
                    return ask::leave(asked);
                }
            }
            Press::Tell(class, app, args) => {
                if buttons::tell(class, &app, &args).is_err() {
                    // It isn't listening, but the user still wants to get there.
                    return system::open(&itself);
                }
            }
        }
        // As Windows does with one that was answered. The notch's own aren't in its list.
        if id != 0 {
            remove(&[id]);
        }
    });
}

/// One from Windows' list.
#[derive(Clone, PartialEq, Debug)]
pub struct Old {
    pub at: system::Local,
    /// Without its icon.
    pub m: Message,
}

/// Those that came while Notch ran and that nobody has looked at in the list.
static UNSEEN: Mutex<BTreeSet<u32>> = Mutex::new(BTreeSet::new());
pub fn unseen() -> usize {
    UNSEEN.lock().unwrap_or_else(|e| e.into_inner()).len()
}
pub fn all_seen() {
    UNSEEN.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// New ones whose app hasn't been in front since: Windows' number, what opens the app, and its name.
static UNREAD: Mutex<Vec<(u32, String, String)>> = Mutex::new(Vec::new());
/// How many wait for this app. Notifications and pins may name the same app differently.
pub fn unread(open: &str, key: &str, name: &str) -> usize {
    UNREAD.lock().unwrap_or_else(|e| e.into_inner()).iter().filter(|u| is_of(u, open, key, name)).count()
}
/// The app came to the front.
pub fn all_read(open: &str, key: &str, name: &str) {
    UNREAD.lock().unwrap_or_else(|e| e.into_inner()).retain(|u| !is_of(u, open, key, name));
}
fn is_of(u: &(u32, String, String), open: &str, key: &str, name: &str) -> bool {
    let id = u.1.strip_prefix("shell:AppsFolder\\").unwrap_or(&u.1).to_lowercase();
    !id.is_empty() && (u.1.eq_ignore_ascii_case(open) || id == key) || u.2.to_lowercase() == name.to_lowercase()
}

/// Goes up whenever Windows' list has changed.
pub static CHANGES: AtomicU32 = AtomicU32::new(0);

/// Everything in Windows' list, the newest first; nothing when Windows doesn't let Notch read it.
/// Read anew each time and never saved.
pub fn earlier() -> Option<Vec<Old>> {
    if !allowed() {
        return None;
    }
    let hide = !system::setting("MessageText");
    let mut out: Vec<(i64, Old)> = all()
        .unwrap_or_default()
        .iter()
        .filter_map(|n| {
            let (time, mut m) = (n.CreationTime().map_or(0, |t| t.universal_time), words(n)?);
            if hide {
                (m.title, m.text) = ("New notification".into(), String::new());
            }
            Some((time, Old { at: system::local_of(time), m }))
        })
        .collect();
    out.sort_by_key(|o| std::cmp::Reverse(o.0));
    Some(out.into_iter().map(|o| o.1).collect())
}
/// Takes these out of Windows' list, for good.
pub fn remove(ids: &[u32]) {
    if let Ok(l) = UserNotificationListener::Current() {
        for id in ids {
            let _ = l.RemoveNotification(*id);
        }
    }
}

/// Windows has a switch of its own for this.
pub fn allowed() -> bool {
    UserNotificationListener::Current().and_then(|l| l.GetAccessStatus()).is_ok_and(|s| s == UserNotificationListenerAccessStatus::Allowed)
}

fn all() -> windows::core::Result<Vec<UserNotification>> {
    let found = UserNotificationListener::Current()?.GetNotificationsAsync(NotificationKinds::Toast)?.join()?;
    Ok(found.into_iter().collect())
}

/// Which are new. The first look only learns what was there before.
fn fresh(seen: &mut Option<HashSet<u32>>, now: &[u32]) -> Vec<u32> {
    let new = seen.as_ref().map_or(vec![], |s| now.iter().copied().filter(|i| !s.contains(i)).collect());
    *seen = Some(now.iter().copied().collect());
    new
}

/// Text on one line, however it was written, and not endless.
fn tidy(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect()
}

fn read(n: &UserNotification) -> Option<Message> {
    let m = words(n)?;
    let mut more = offered(&m.title, &m.text);
    if with_buttons() {
        more.extend(buttons::of(m.id, &m.open));
        more.truncate(5);
    }
    Some(Message { icon: taskbar::icon(&m.open), buttons: more, ..m })
}
/// What the notch itself can do about it.
fn offered(title: &str, text: &str) -> Vec<Button> {
    let all = format!("{title}\n{text}");
    let code = offers::code(&all).map(|c| Button { label: format!("Copy {c}"), press: Press::CopyCode(c) });
    code.into_iter().chain(offers::meeting(&all).map(join)).collect()
}
pub fn join(link: String) -> Button {
    Button { label: "Join".into(), press: Press::Link(link) }
}
/// What a QR code on the screen said. It is copied already; a link only opens when the user wants it.
pub fn scanned(said: String) -> Message {
    let host = host(&said);
    let buttons = host.iter().map(|_| Button { label: "Open link".into(), press: Press::Link(said.clone()) }).collect();
    // Which site it leads to matters most, and a long link would hide that.
    let title = host.map_or("QR code copied".into(), |h| format!("Copied: {h}"));
    Message { open: reader::CODE.into(), app: "QR code".into(), title, text: tidy(&said), count: 1, heard: true, buttons, ..Default::default() }
}
/// The site of a web link that is all there is, without the name and password it may carry.
fn host(link: &str) -> Option<String> {
    let low = link.to_lowercase();
    let rest = low.strip_prefix("https://").or(low.strip_prefix("http://"))?;
    if link.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    // Browsers read a backslash as a slash.
    let site = rest.split(['/', '?', '#', '\\']).next()?.rsplit('@').next()?;
    (!site.is_empty()).then(|| site.into())
}
fn words(n: &UserNotification) -> Option<Message> {
    let mut lines = vec![];
    for b in n.Notification().ok()?.Visual().ok()?.Bindings().ok()? {
        lines = b.GetTextElements().ok()?.into_iter().filter_map(|t| t.Text().ok()).map(|t| tidy(&t.to_string_lossy())).filter(|t| !t.is_empty()).collect();
        if !lines.is_empty() {
            break;
        }
    }
    let app = n.AppInfo().ok();
    let id = app.as_ref().and_then(|a| a.AppUserModelId().ok()).map(|i| i.to_string_lossy()).unwrap_or_default();
    let open = if id.is_empty() { String::new() } else { format!("shell:AppsFolder\\{id}") };
    let name = app.and_then(|a| a.DisplayInfo().ok()?.DisplayName().ok()).map(|n| tidy(&n.to_string_lossy())).filter(|n| !n.is_empty());
    let name = name.unwrap_or_else(|| if open.is_empty() { "Windows".into() } else { taskbar::name(&open) });
    let mut lines = lines.into_iter();
    Some(Message { title: lines.next()?, text: lines.next().unwrap_or_default(), icon: None, open, app: name, count: 1, id: n.Id().unwrap_or(0), ..Default::default() })
}

thread_local!(static POPPED: Cell<HWND> = const { Cell::new(HWND(std::ptr::null_mut())) });

/// Some window came on screen. Only Windows' own pop-ups matter here.
extern "system" fn on_show(_: HWINEVENTHOOK, _: u32, h: HWND, object: i32, _: i32, _: u32, _: u32) {
    if object == 0 && is_shell(h) {
        POPPED.set(h);
    }
}
fn is_shell(h: HWND) -> bool {
    unsafe {
        let mut b = [0u16; 512];
        let n = GetClassNameW(h, &mut b).max(0) as usize;
        if String::from_utf16_lossy(&b[..n]) != "Windows.UI.Core.CoreWindow" {
            return false;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let mut n = b.len() as u32;
        let ok = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n).is_ok();
        let _ = CloseHandle(p);
        ok && String::from_utf16_lossy(&b[..n as usize]).to_lowercase().ends_with("\\shellexperiencehost.exe")
    }
}

/// Whether there is something to press in the pop-up, such as answering a call. The notch can't do that.
/// A place to type a reply doesn't count: the app has one too, a click away.
fn needs_answer(h: HWND) -> windows::core::Result<bool> {
    unsafe {
        let ui: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_ALL)?;
        let root = ui.ElementFromHandle(h)?;
        let find = |kind: UIA_CONTROLTYPE_ID| root.FindAll(TreeScope_Descendants, &ui.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(kind.0))?);
        let all = find(UIA_ButtonControlTypeId)?;
        // Not filled in yet; every pop-up has a button to dismiss it.
        if all.Length()? == 0 {
            return Err(windows::core::Error::empty());
        }
        let mut answers = false;
        for i in 0..all.Length()? {
            let id = all.GetElement(i)?.CurrentAutomationId().map(|s| String::from_utf16_lossy(&s))?;
            if cfg!(test) {
                println!("  button {id:?}");
            }
            answers |= !matches!(id.as_str(), "DismissButton" | "SettingsButton");
        }
        Ok(answers && find(UIA_EditControlTypeId)?.Length()? == 0)
    }
}

/// Puts Windows' pop-up away; the notification stays in Windows' list. When in doubt, it is left alone.
fn put_away(h: HWND) {
    unsafe {
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4);
        // The calendar and such take the keyboard; pop-ups never do.
        if cloaked != 0 || !IsWindowVisible(h).as_bool() || GetForegroundWindow() == h {
            return;
        }
        let start = Instant::now();
        let mut answer = needs_answer(h);
        while answer.is_err() && start.elapsed() < Duration::from_millis(300) {
            std::thread::sleep(Duration::from_millis(15));
            answer = needs_answer(h);
        }
        if cfg!(test) {
            println!("  needs an answer: {answer:?}, known after {:?}", start.elapsed());
        }
        if answer == Ok(false) {
            let _ = ShowWindowAsync(h, SW_HIDE);
        }
    }
}

/// Lets a second pass, or less when a pop-up comes.
fn wait(time: Duration) {
    let end = Instant::now() + time;
    let mut m = MSG::default();
    unsafe {
        while POPPED.get().is_invalid() && Instant::now() < end {
            let left = end.saturating_duration_since(Instant::now()).as_millis() as u32;
            MsgWaitForMultipleObjects(None, false, left.max(1), QS_ALLINPUT);
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&m);
            }
        }
    }
}

/// Windows only tells packaged apps when something arrives, so this looks once a second.
pub fn spawn(tx: Tx) {
    std::thread::spawn(move || {
        system::use_com();
        let (mut seen, mut hook, mut came) = (None, None, None::<Instant>);
        // When Windows was last told to be quiet, and whether that worked.
        let (mut told, mut quiet) = (None::<Instant>, false);
        // An earlier run may have ended without giving it back. A trial copy leaves it to the real one.
        if Store::trial().is_none() && !(ON.load(Ordering::Relaxed) && ONLY_HERE.load(Ordering::Relaxed)) {
            quiet::give_back();
        }
        loop {
            // Without Windows' leave to read them they would be lost, so then nothing is silenced.
            let hush = ON.load(Ordering::Relaxed) && ONLY_HERE.load(Ordering::Relaxed) && allowed();
            if hush && told.is_none_or(|t| t.elapsed() > Duration::from_secs(30)) {
                if told.is_none() {
                    taskbar::start_guard();
                }
                (told, quiet) = (Some(Instant::now()), quiet::hush().is_ok());
            } else if !hush && told.take().is_some() {
                quiet::give_back();
                quiet = false;
            }
            // Where Windows can't be told, its pop-ups are put away one by one, but not over a game.
            let (on, game) = (ON.load(Ordering::Relaxed), system::fullscreen());
            let tidy = hush && !quiet && !game;
            if tidy && hook.is_none() {
                hook = Some(unsafe { SetWinEventHook(EVENT_OBJECT_UNCLOAKED, EVENT_OBJECT_UNCLOAKED, None, Some(on_show), 0, 0, WINEVENT_OUTOFCONTEXT) });
            } else if !tidy && let Some(h) = hook.take() {
                let _ = unsafe { UnhookWinEvent(h) };
            }
            wait(Duration::from_secs(if on && game { 4 } else { 1 }));
            let popped = POPPED.replace(HWND::default());
            if !ON.load(Ordering::Relaxed) {
                seen = None;
                continue;
            }
            let Ok(now) = all() else { continue };
            let ids: Vec<u32> = now.iter().map(|n| n.Id().unwrap_or(0)).collect();
            let before = seen.clone();
            let new = fresh(&mut seen, &ids);
            if before != seen {
                CHANGES.fetch_add(1, Ordering::Relaxed);
            }
            {
                // An app takes back what was read in it.
                let mut u = UNSEEN.lock().unwrap_or_else(|e| e.into_inner());
                u.retain(|i| ids.contains(i));
                u.extend(&new);
            }
            UNREAD.lock().unwrap_or_else(|e| e.into_inner()).retain(|u| ids.contains(&u.0));
            if !new.is_empty() {
                came = Some(Instant::now());
            }
            // Several at once are shown one after the other, so some come up late.
            if !popped.is_invalid() && tidy && came.is_some_and(|c| c.elapsed() < Duration::from_secs(12)) {
                put_away(popped);
            }
            for (n, _) in now.iter().zip(&ids).filter(|(_, i)| new.contains(i)) {
                if let Some(m) = read(n) {
                    UNREAD.lock().unwrap_or_else(|e| e.into_inner()).push((m.id, m.open.clone(), m.app.clone()));
                    tx.send(Event::Message(m));
                }
            }
        }
    });
}

/// The small sound of a new message; several at once make one.
pub fn ping() {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if SOUND.load(Ordering::Relaxed) && last.is_none_or(|t| t.elapsed() > Duration::from_millis(1500)) {
        *last = Some(Instant::now());
        sound::drop();
    }
}

/// Brings the app forward, or starts it.
pub fn open(m: &Message) {
    let (what, app) = (m.open.clone(), m.app.to_lowercase());
    UNSEEN.lock().unwrap_or_else(|e| e.into_inner()).remove(&m.id);
    std::thread::spawn(move || {
        system::use_com();
        let id = what.to_lowercase();
        let its = |w: &taskbar::Window| w.open.to_lowercase() == id || !w.open.starts_with("shell:") && taskbar::name(&w.open).to_lowercase() == app;
        match taskbar::Windows::default().list().iter().find(|w| its(w)) {
            Some(w) => taskbar::show(w.id),
            None if what.is_empty() => system::open("ms-actioncenter:"),
            None => taskbar::launch(&what, ""),
        }
    });
}

/// Puts a new one with those still waiting: one line for each app, the newest in front.
pub fn queue(waiting: &mut std::collections::VecDeque<Message>, mut m: Message) {
    if m.ask != 0 {
        return waiting.push_front(m);
    }
    if let Some(i) = waiting.iter().position(|w| w.app == m.app && w.ask == 0) {
        m.count += waiting.remove(i).map_or(0, |w| w.count);
    }
    waiting.push_back(m);
    // After a long game, the latest few are enough.
    while waiting.len() > 4 {
        waiting.pop_front();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_where_a_code_leads() {
        let of = |s: &str| {
            let m = scanned(s.into());
            (m.title, m.buttons.len())
        };
        assert_eq!(of("https://Example.com/a?b"), ("Copied: example.com".into(), 1));
        // What is before the @ only looks like the site.
        assert_eq!(of("https://bank.com@evil.test/login"), ("Copied: evil.test".into(), 1));
        assert_eq!(of("https://evil.test\\@bank.com"), ("Copied: evil.test".into(), 1));
        // Only web links can be opened.
        for other in ["file:///C:/x.exe", "ms-settings:", "WIFI:S:Home;;", "see https://a.b", "https://a.b\ncalc", "https://"] {
            assert_eq!(of(other), ("QR code copied".into(), 0), "{other}");
        }
    }

    #[test]
    fn only_new_ones() {
        let mut seen = None;
        assert!(fresh(&mut seen, &[1, 2]).is_empty());
        assert_eq!(fresh(&mut seen, &[3, 2, 1]), [3]);
        assert!(fresh(&mut seen, &[3]).is_empty());
        assert_eq!(fresh(&mut seen, &[5, 4]), [5, 4]);
    }

    #[test]
    fn unread_until_opened() {
        let u = |i, open: &str, app: &str| (i, open.to_string(), app.to_string());
        *UNREAD.lock().unwrap() = vec![u(1, "shell:AppsFolder\\com.squirrel.Chat.Chat", "Chat"), u(2, "shell:AppsFolder\\com.squirrel.Chat.Chat", "Chat"), u(3, "shell:AppsFolder\\Mail_x!App", "Mail"), u(4, "", "Windows")];
        // A desktop app is known by its name, a store app by its number.
        let (chat, mail) = (("C:\\chat\\update.exe", "c:\\chat\\chat.exe", "chat"), ("x", "mail_x!app", "Post"));
        assert_eq!((unread(chat.0, chat.1, chat.2), unread(mail.0, mail.1, mail.2), unread("", "", "Other")), (2, 1, 0));
        all_read(chat.0, chat.1, chat.2);
        assert_eq!((unread(chat.0, chat.1, chat.2), unread(mail.0, mail.1, mail.2)), (0, 1));
    }

    #[test]
    fn offers_what_it_finds() {
        assert_eq!(offered("Bank", "Your code is 482913"), [Button { label: "Copy 482913".into(), press: Press::CopyCode("482913".into()) }]);
        assert_eq!(offered("Standup", "https://meet.google.com/abc-defg-hij"), [join("https://meet.google.com/abc-defg-hij".into())]);
        assert!(offered("Sam", "See you at 1830, https://example.com/abc").is_empty());
    }

    #[test]
    fn one_line_per_app() {
        let m = |app: &str, title: &str| Message { app: app.into(), title: title.into(), count: 1, ..Default::default() };
        let mut q = Default::default();
        for (a, t) in [("Chat", "Sam"), ("Mail", "Invoice"), ("Chat", "Ana")] {
            queue(&mut q, m(a, t));
        }
        assert_eq!(q.iter().map(|m| (&m.title[..], m.count)).collect::<Vec<_>>(), [("Invoice", 1), ("Ana", 2)]);
        (0..9).for_each(|i| queue(&mut q, m(&format!("{i}"), "x")));
        assert_eq!(q.len(), 4);
        assert_eq!(tidy("  two\r\n lines\t here "), "two lines here");
    }

    /// The real loop for a while, so that a script beside it can see what happens to pop-ups, and how loud
    /// Windows was. Run with NOTCH_TIDY=1, or NOTCH_TIDY=off to leave Windows as it is.
    #[test]
    fn pop_ups() {
        let Some(how) = std::env::var_os("NOTCH_TIDY") else { return };
        system::use_com();
        let (mut mixer, mut loud) = (crate::mixer::Mixer::default(), std::collections::BTreeMap::<String, f32>::new());
        ON.store(true, Ordering::Relaxed);
        ONLY_HERE.store(how != "off", Ordering::Relaxed);
        let (tx, got) = std::sync::mpsc::channel();
        spawn(Tx(tx));
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(24) {
            for v in mixer.list() {
                if v.key == crate::mixer::SYSTEM || v.open.to_lowercase().contains("shellexperience") || v.open.contains("tests") {
                    let most = loud.entry(v.name).or_default();
                    *most = most.max(v.peak);
                }
            }
            if let Ok(Event::Message(m)) = got.recv_timeout(Duration::from_millis(15))
                && m.title.starts_with("Notch banner")
            {
                println!("in the notch: {} ({})", m.title, m.app);
            }
        }
        quiet::end();
        println!("loudest: {loud:?}");
    }

    /// Finds made-up ones from a script beside it in Windows' list and removes them. Run with NOTCH_LIST=1.
    /// The user's own are only counted.
    #[test]
    fn list_and_remove() {
        if std::env::var_os("NOTCH_LIST").is_none() {
            return;
        }
        system::use_com();
        let (start, mut done) = (Instant::now(), 0);
        while start.elapsed() < Duration::from_secs(18) && done < 2 {
            std::thread::sleep(Duration::from_millis(200));
            let looked = Instant::now();
            let all = earlier().expect("not allowed");
            let took = looked.elapsed();
            let Some(o) = all.iter().find(|o| o.m.app == "Notch test") else { continue };
            let (n, now) = (all.len(), system::local());
            println!("{} at {:?}, first {}, a look at {n} takes {took:?}", o.m.title, o.at, all[0].m.id == o.m.id);
            assert!(o.at.day == now.day && (o.at.hour * 60 + o.at.minute - now.hour * 60 - now.minute).abs() <= 1);
            remove(&[o.m.id]);
            std::thread::sleep(Duration::from_millis(300));
            let after = earlier().unwrap();
            println!("gone {}, others kept {}", after.iter().all(|a| a.m.id != o.m.id), after.len() + 1 >= n);
            done += 1;
        }
        assert_eq!(done, 2);
    }

    /// Two made-up ones from PowerShell, counted for its icon until they are taken back. Run with NOTCH_UNREAD=1.
    #[test]
    fn counts_real_ones() {
        if std::env::var_os("NOTCH_UNREAD").is_none() {
            return;
        }
        system::use_com();
        ON.store(true, Ordering::Relaxed);
        let (tx, _got) = std::sync::mpsc::channel();
        spawn(Tx(tx));
        std::thread::sleep(Duration::from_secs(3));
        let script = r#"[void][Windows.UI.Notifications.ToastNotificationManager,Windows.UI.Notifications,ContentType=WindowsRuntime]
            $x = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent(5)
            [void]$x.GetElementsByTagName('text').Item(0).AppendChild($x.CreateTextNode('Kuppo badge test'))
            $n = [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe')
            1..2 | % { $n.Show([Windows.UI.Notifications.ToastNotification]::new($x)); Start-Sleep -Milliseconds 400 }"#;
        std::process::Command::new("powershell").args(["-NoProfile", "-Command", script]).status().unwrap();
        let count = || unread("", "", "Windows PowerShell");
        let until = |n| (0..80).any(|_| count() == n || { std::thread::sleep(Duration::from_millis(100)); false });
        let came = until(2);
        println!("came: {came}, counted {}", count());
        let ours: Vec<u32> = earlier().unwrap().iter().filter(|o| o.m.title == "Kuppo badge test").map(|o| o.m.id).collect();
        remove(&ours);
        assert!(came && until(0), "left {}", count());
    }

    /// Waits for one real notification with a known title. The user's own are never printed.
    #[test]
    fn a_real_one() {
        let Some(title) = std::env::var("NOTCH_TOAST").ok() else { return };
        system::use_com();
        println!("allowed: {}", allowed());
        let mut seen = None;
        fresh(&mut seen, &all().unwrap().iter().map(|n| n.Id().unwrap()).collect::<Vec<_>>());
        println!("ready");
        let start = std::time::Instant::now();
        while start.elapsed() < Duration::from_secs(25) {
            std::thread::sleep(Duration::from_millis(500));
            let looked = std::time::Instant::now();
            let now = all().unwrap();
            let took = looked.elapsed();
            let new = fresh(&mut seen, &now.iter().map(|n| n.Id().unwrap()).collect::<Vec<_>>());
            if let Some(m) = now.iter().filter(|n| new.contains(&n.Id().unwrap())).filter_map(read).find(|m| m.title == title) {
                println!("{} / {} / {} / {}, icon {}, a look at {} takes {took:?}", m.app, m.title, m.text, m.open, m.icon.is_some(), now.len());
                return;
            }
        }
        panic!("nothing came");
    }
}
