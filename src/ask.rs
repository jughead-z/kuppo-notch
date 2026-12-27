//! Questions from Claude Code and Codex, answered in the notch. They run `Notch.exe --claude-ask` or
//! `--codex-ask` when they want something. That helper hands the question to the running Notch through a pipe on this PC, waits,
//! and gives the answer back. Nothing is saved, and only a click ever answers.
use crate::{
    Event, Tx,
    messages::{Button, Message, Press},
    online, system,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs::File,
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    os::windows::io::{AsRawHandle, FromRawHandle},
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use windows::{
    Win32::{Foundation::*, Storage::FileSystem::*, System::Pipes::*},
    core::HSTRING,
};

/// Someone who asks: the name, what opens the app, how the helper is started, and the setting that allows it.
pub struct Who {
    pub name: &'static str,
    pub open: &'static str,
    pub helper: &'static str,
    setting: &'static str,
    /// Only a click by the user makes it so.
    pub on: AtomicBool,
}
pub static CLAUDE: Who = Who { name: "Claude", open: "shell:AppsFolder\\Claude_pzs8sxrjxfjjc!Claude", helper: "--claude-ask", setting: "ClaudeAnswers", on: AtomicBool::new(false) };
pub static CODEX: Who = Who { name: "Codex", open: "shell:AppsFolder\\OpenAI.Codex_2p2nqsd0c76g0!App", helper: "--codex-ask", setting: "CodexAnswers", on: AtomicBool::new(false) };
pub static ALL: [&Who; 2] = [&CLAUDE, &CODEX];
fn who(name: &Value) -> &'static Who {
    ALL.into_iter().find(|w| *name == w.name).unwrap_or(&CLAUDE)
}
const PIPE: &str = r"\\.\pipe\kuppo-notch-ask";
/// How long a question stays. After that it can still be answered where it came from.
pub const PATIENCE: Duration = Duration::from_secs(90);
/// The one who asks gives up a little later than the notch.
const LIMIT: u64 = 110;

impl Who {
    /// Whether the user wants this.
    pub fn wanted(&self) -> bool {
        system::text_setting(self.setting).as_deref() == Some("on")
    }
    /// Turns it all on or off, and says whether that worked.
    pub fn set(&self, on: bool) -> bool {
        let Ok(exe) = std::env::current_exe() else { return false };
        let exe = exe.to_string_lossy();
        let done = if self.name == CODEX.name { connect_codex(&online::home().join(".codex"), &exe, on) } else { connect(&online::claude_settings(), &exe, on) };
        if done.is_ok() {
            system::set_text_setting(self.setting, if on { "on" } else { "off" });
            self.on.store(on, Ordering::Relaxed);
        }
        done.is_ok()
    }
}

static WAITING: Mutex<Option<HashMap<u64, mpsc::Sender<usize>>>> = Mutex::new(None);
fn waiting<T>(f: impl FnOnce(&mut HashMap<u64, mpsc::Sender<usize>>) -> T) -> T {
    f(WAITING.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default())
}
/// A button was clicked.
pub fn answer(id: u64, button: usize) {
    if let Some(w) = waiting(|w| w.remove(&id)) {
        let _ = w.send(button);
    }
}
/// Put away without an answer: it stays open where it came from.
pub fn leave(id: u64) {
    waiting(|w| w.remove(&id));
}

// ---- In the running Notch ----

pub fn serve(tx: Tx) {
    serve_at(PIPE, tx);
}
fn serve_at(name: &str, tx: Tx) {
    let name = HSTRING::from(name);
    std::thread::spawn(move || {
        let mut first = FILE_FLAG_FIRST_PIPE_INSTANCE;
        loop {
            // Only programs of this user on this PC get in, which is what Windows does by itself here.
            let mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
            let p = unsafe { CreateNamedPipeW(&name, PIPE_ACCESS_DUPLEX | first, mode, PIPE_UNLIMITED_INSTANCES, 65536, 65536, 0, None) };
            if p.is_invalid() {
                // Another Notch has it.
                std::thread::sleep(Duration::from_secs(5));
                continue;
            }
            first = FILE_FLAGS_AND_ATTRIBUTES(0);
            let came = unsafe { ConnectNamedPipe(p, None) };
            let pipe = unsafe { File::from_raw_handle(p.0) };
            if came.is_ok() || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED {
                let tx = tx.clone();
                std::thread::spawn(move || one(pipe, &tx));
            }
        }
    });
}
/// One question, from asking to its answer or its end.
fn one(mut pipe: File, tx: &Tx) -> Option<()> {
    let raw = HANDLE(pipe.as_raw_handle());
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let mut line = String::new();
    BufReader::new((&pipe).take(1 << 20)).read_line(&mut line).ok()?;
    let v: Value = serde_json::from_str(&line).ok()?;
    if !who(&v["from"]).on.load(Ordering::Relaxed) {
        return None;
    }
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let m = message(id, &v)?;
    let (tell, told) = mpsc::channel();
    waiting(|w| w.insert(id, tell));
    tx.send(Event::Message(m));
    let start = Instant::now();
    loop {
        match told.recv_timeout(Duration::from_millis(200)) {
            Ok(i) => {
                let _ = writeln!(pipe, "{i}");
                unsafe {
                    let _ = FlushFileBuffers(raw);
                }
                break;
            }
            // Nobody wants to know any more, or nobody answered.
            Err(mpsc::RecvTimeoutError::Timeout) if start.elapsed() < PATIENCE && unsafe { PeekNamedPipe(raw, None, 0, None, None, None) }.is_ok() => {}
            Err(_) => break,
        }
    }
    leave(id);
    tx.send(Event::Answered(id));
    Some(())
}

/// Characters that could make a command look like another one.
fn plain(s: &str) -> bool {
    !s.chars().any(|c| (c.is_control() && !matches!(c, '\n' | '\t' | '\r')) || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}'))
}
fn message(id: u64, v: &Value) -> Option<Message> {
    let s = |k: &str| v[k].as_str().unwrap_or("").trim().to_string();
    let w = who(&v["from"]);
    let label = |l: &str| l.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(60).collect::<String>();
    let mut buttons: Vec<Button> = v["buttons"].as_array()?.iter().filter_map(|b| b.as_str()).enumerate().map(|(i, b)| Button { label: label(b), press: if v["go"] == true { Press::Link(w.open.into()) } else { Press::Answer(id, i) } }).collect();
    let (mut text, whole) = (s("text"), v["whole"] == true);
    if whole && !plain(&text) {
        too_long(w.name, &mut text, &mut buttons);
    }
    (!buttons.is_empty()).then(|| Message { open: w.open.into(), app: w.name.into(), title: s("title"), text, icon: crate::taskbar::icon(w.open), count: 1, ask: id, whole, buttons, ..Default::default() })
}
/// What can't be read in full can't be allowed from here.
pub fn too_long(app: &str, text: &mut String, buttons: &mut Vec<Button>) {
    *text = format!("It's too long to show here. Click to read it in {app}.");
    buttons.retain(|b| b.label != ALLOW);
}
const ALLOW: &str = "Allow";
const GO: &str = "Open Claude";

// ---- The helper they run ----

/// Says nothing unless there is an answer, so that the one who asks goes on as if it wasn't there.
pub fn helper(who: &Who) {
    let mut s = String::new();
    let _ = std::io::stdin().take(16 << 20).read_to_string(&mut s);
    let v: Value = serde_json::from_str(&s).unwrap_or(Value::Null);
    match v["hook_event_name"].as_str() {
        Some("PermissionRequest") => {
            let mut put = |q: &Value| {
                let mut q = q.clone();
                q["from"] = who.name.into();
                ask(PIPE, &q)
            };
            if let Some(d) = permission(&v, &mut put) {
                println!("{}", json!({"hookSpecificOutput": {"hookEventName": "PermissionRequest", "decision": d}}));
            }
        }
        Some("Stop") if who.name == CLAUDE.name => {
            finished(&v);
        }
        _ => {}
    }
}

fn ask(name: &str, q: &Value) -> Option<usize> {
    let start = Instant::now();
    let mut pipe = loop {
        match File::options().read(true).write(true).open(name) {
            Ok(p) => break p,
            // Someone else is just being let in.
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32) && start.elapsed() < Duration::from_secs(2) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => return None,
        }
    };
    writeln!(pipe, "{q}").ok()?;
    let mut line = String::new();
    BufReader::new(pipe).read_line(&mut line).ok()?;
    line.trim().parse().ok()
}

fn permission(v: &Value, ask: &mut dyn FnMut(&Value) -> Option<usize>) -> Option<Value> {
    let (tool, input) = (v["tool_name"].as_str()?, &v["tool_input"]);
    let field = |k: &str| input[k].as_str().map(str::to_string);
    if tool == "ExitPlanMode" {
        // A plan has to be read.
        return None;
    }
    if tool == "AskUserQuestion" {
        let (mut answers, mut out) = (serde_json::Map::new(), input.clone());
        for q in input["questions"].as_array()? {
            let labels: Vec<&str> = q["options"].as_array()?.iter().filter_map(|o| o["label"].as_str()).collect();
            // Several answers at once need more than a click.
            if q["multiSelect"] == true || labels.is_empty() {
                return None;
            }
            let i = ask(&json!({"title": "Claude asks", "text": q["question"], "buttons": labels}))?;
            answers.insert(q["question"].as_str()?.into(), json!(labels.get(i)?));
        }
        out["answers"] = Value::Object(answers);
        return Some(json!({"behavior": "allow", "updatedInput": out}));
    }
    // Codex changes several files at once, and names them in the change itself.
    let changed = |patch: String| {
        let files: Vec<&str> = patch.lines().filter_map(|l| ["*** Update File: ", "*** Add File: ", "*** Delete File: ", "*** Move to: "].iter().find_map(|s| l.strip_prefix(s))).collect();
        if files.is_empty() { patch.clone() } else { files.join("\n") }
    };
    let (title, text) = match tool {
        "Bash" | "PowerShell" if input["dangerouslyDisableSandbox"] == true => ("Run this without the sandbox?".to_string(), field("command")),
        "Bash" | "PowerShell" | "Monitor" => ("Run this command?".into(), field("command")),
        "Write" | "Edit" | "NotebookEdit" => ("Change this file?".into(), field("file_path").or(field("notebook_path"))),
        "apply_patch" => ("Change these files?".into(), field("command").or(field("input")).map(changed)),
        "Read" => ("Read this file?".into(), field("file_path")),
        "WebFetch" => ("Open this page?".into(), field("url")),
        t => (format!("Use {}?", t.trim_start_matches("mcp__").replace("__", ": ").replace('_', " ")), None),
    };
    let text = text.unwrap_or_else(|| input.to_string());
    match ask(&json!({"title": title, "text": text, "whole": true, "buttons": [ALLOW, "Deny"]}))? {
        0 => Some(json!({"behavior": "allow"})),
        1 => Some(json!({"behavior": "deny", "message": "The user clicked Deny in Kuppo Notch."})),
        _ => None,
    }
}

/// The question Claude ended with, when it is one with buttons, from the end of the conversation's file.
pub fn last_question(lines: &str) -> Option<String> {
    for line in lines.lines().rev() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let content = &v["message"]["content"];
        let of = |kind: &str| content.as_array().into_iter().flatten().filter(|c| c["type"] == kind).cloned().collect::<Vec<_>>();
        match v["type"].as_str() {
            _ if v["isSidechain"] == true => {}
            Some("user") if of("tool_result").is_empty() => return None,
            Some("assistant") => {
                if let Some(t) = of("tool_use").iter().rev().find(|t| t["name"].as_str().is_some_and(|n| n.ends_with("__wrap_up"))) {
                    return t["input"]["ask"].as_str().filter(|q| !q.is_empty()).map(Into::into);
                }
            }
            _ => {}
        }
    }
    None
}
/// The file's end, from a place in it or at most so much of it.
pub fn tail(path: &Path, from: Option<u64>, most: u64) -> Option<(String, u64)> {
    let mut f = File::open(path).ok()?;
    let size = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(from.unwrap_or(size.saturating_sub(most)))).ok()?;
    let mut b = vec![];
    f.read_to_end(&mut b).ok()?;
    Some((String::from_utf8_lossy(&b).into_owned(), size))
}
/// Whether the user has written something since.
fn went_on(new: &str) -> bool {
    new.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).any(|v| v["type"] == "user" && v["isSidechain"] != true)
}
/// Shows the question Claude ended with. Claude Code doesn't take a click on it as the user's own answer,
/// so it is only a way to get there.
fn finished(v: &Value) -> Option<()> {
    let path = v["transcript_path"].as_str()?.to_string();
    let (lines, size) = tail(Path::new(&path), None, 4 << 20)?;
    let question = last_question(&lines)?;
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_secs(1));
            if tail(Path::new(&path), Some(size), 0).is_some_and(|t| went_on(&t.0)) {
                std::process::exit(0);
            }
        }
    });
    ask(PIPE, &json!({"title": "Claude is waiting for you", "text": question, "buttons": [GO], "go": true, "from": CLAUDE.name}))?;
    Some(())
}

// ---- Their settings ----

/// Adds the helper to Claude Code's settings, or takes it out.
pub fn connect(settings: &Path, exe: &str, on: bool) -> Result<(), String> {
    let hook = |event: &str| {
        let mut h = json!({"type": "command", "command": exe.replace('\\', "/"), "args": [CLAUDE.helper], "timeout": LIMIT});
        if event == "Stop" {
            // In the background, so that Claude is done meanwhile, but still with a time limit.
            h["asyncRewake"] = json!(true);
        }
        h
    };
    let ours = |h: &Value| h["args"].as_array().is_some_and(|a| a.iter().any(|a| a == CLAUDE.helper));
    change(settings, &["PermissionRequest", "Stop"], &hook, &ours, on)
}
/// The same for Codex, which wants one line for the shell and asks the user once whether to trust it.
fn connect_codex(dir: &Path, exe: &str, on: bool) -> Result<(), String> {
    if on && std::fs::read_to_string(dir.join("config.toml")).is_ok_and(|c| c.lines().any(|l| l.trim_start().starts_with("[hooks") || l.trim_start().starts_with("[[hooks"))) {
        // It reads its hooks from one of the two places, and those are the user's own.
        return Err("Codex has hooks in config.toml".into());
    }
    // Quotes are read differently from shell to shell, so there must be nothing to quote.
    let exe = if on { short(exe).ok_or("No short path")? } else { String::new() };
    let hook = |_: &str| json!({"type": "command", "command": format!("{exe} {}", CODEX.helper), "timeout": LIMIT, "statusMessage": "Asking in Kuppo Notch"});
    let ours = |h: &Value| h["command"].as_str().is_some_and(|c| c.ends_with(CODEX.helper));
    change(&dir.join("hooks.json"), &["PermissionRequest"], &hook, &ours, on)
}
/// A path without spaces or anything else a shell cares about.
fn short(exe: &str) -> Option<String> {
    let simple = |p: &str| p.chars().all(|c| c.is_ascii_alphanumeric() || ":\\._-~".contains(c));
    if simple(exe) {
        return Some(exe.into());
    }
    let mut b = [0u16; 512];
    let n = unsafe { GetShortPathNameW(&HSTRING::from(exe), Some(&mut b)) } as usize;
    Some(String::from_utf16_lossy(b.get(..n)?)).filter(|p| !p.is_empty() && simple(p))
}
/// Puts one hook of ours at each of these events, or takes them out. All else stays, and a copy is kept.
fn change(settings: &Path, events: &[&str], hook: &dyn Fn(&str) -> Value, ours: &dyn Fn(&Value) -> bool, on: bool) -> Result<(), String> {
    let old = match std::fs::read_to_string(settings) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && on => "{}".into(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.to_string()),
    };
    const BAD: &str = "The settings file can't be read";
    let was: Value = serde_json::from_str(&old).map_err(|_| BAD)?;
    let mut v = was.clone();
    let o = v.as_object_mut().ok_or(BAD)?;
    let hooks = o.entry("hooks").or_insert_with(|| json!({})).as_object_mut().ok_or(BAD)?;
    for event in events {
        let list = hooks.entry(*event).or_insert_with(|| json!([])).as_array_mut().ok_or(BAD)?;
        list.retain_mut(|g| match g["hooks"].as_array_mut() {
            Some(h) if h.iter().any(|h| ours(h)) => {
                h.retain(|h| !ours(h));
                !h.is_empty()
            }
            _ => true,
        });
        if on {
            list.push(json!({"hooks": [hook(event)]}));
        }
        if list.is_empty() {
            hooks.shift_remove(*event);
        }
    }
    if hooks.is_empty() {
        o.shift_remove("hooks");
    }
    if v == was {
        return Ok(());
    }
    let fail = |e: std::io::Error| e.to_string();
    if on && settings.exists() {
        std::fs::copy(settings, settings.with_extension("json.before-notch-answers")).map_err(fail)?;
    } else if let Some(d) = settings.parent() {
        std::fs::create_dir_all(d).map_err(fail)?;
    }
    let new = settings.with_extension("json.notch-new");
    std::fs::write(&new, serde_json::to_vec_pretty(&v).unwrap()).map_err(fail)?;
    std::fs::rename(new, settings).map_err(fail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_kept() {
        let dir = std::env::temp_dir().join(format!("notch-ask-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("settings.json");
        let mine = json!({"theme": "dark", "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "mine"}]}]}});
        std::fs::write(&p, mine.to_string()).unwrap();
        let read = || serde_json::from_str::<Value>(&std::fs::read_to_string(&p).unwrap()).unwrap();
        connect(&p, "C:\\My Apps\\Notch.exe", true).unwrap();
        let v = read();
        assert!(v["theme"] == "dark" && v["hooks"]["Stop"][0]["hooks"][0]["command"] == "mine");
        assert!(v["hooks"]["Stop"][1]["hooks"][0]["asyncRewake"] == true && v["hooks"]["PermissionRequest"][0]["hooks"][0]["command"] == "C:/My Apps/Notch.exe");
        // Again, from another place: still only once.
        connect(&p, "D:/Notch.exe", true).unwrap();
        assert!(read()["hooks"]["Stop"].as_array().unwrap().len() == 2 && read()["hooks"]["PermissionRequest"][0]["hooks"][0]["command"] == "D:/Notch.exe");
        connect(&p, "D:/Notch.exe", false).unwrap();
        assert_eq!(read(), mine);
        std::fs::write(&p, "{ broken").unwrap();
        assert!(connect(&p, "x", true).is_err() && std::fs::read_to_string(&p).unwrap() == "{ broken");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn codex_settings_are_kept() {
        let dir = std::env::temp_dir().join(format!("notch-codex-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("hooks.json");
        let mine = json!({"hooks": {"PermissionRequest": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "mine"}]}]}});
        std::fs::write(&p, mine.to_string()).unwrap();
        let read = || serde_json::from_str::<Value>(&std::fs::read_to_string(&p).unwrap()).unwrap();
        connect_codex(&dir, "C:\\Apps\\Notch.exe", true).unwrap();
        connect_codex(&dir, "D:\\Apps\\Notch.exe", true).unwrap();
        let v = read();
        assert!(v["hooks"]["PermissionRequest"].as_array().unwrap().len() == 2 && v["hooks"]["PermissionRequest"][1]["hooks"][0]["command"] == "D:\\Apps\\Notch.exe --codex-ask");
        connect_codex(&dir, "", false).unwrap();
        assert_eq!(read(), mine);
        std::fs::write(dir.join("config.toml"), "model = 1\n[hooks]\n").unwrap();
        assert!(connect_codex(&dir, "C:\\Apps\\Notch.exe", true).is_err() && read() == mine);
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(connect_codex(&dir, "", false).is_ok() && !dir.exists());
        // A path with spaces gets a shorter name, or is refused.
        let odd = std::env::temp_dir().join(format!("notch odd {}", std::process::id()));
        std::fs::create_dir_all(&odd).unwrap();
        assert!(short(&odd.to_string_lossy()).is_none_or(|s| !s.contains(' ') && Path::new(&s).exists()));
        assert!(short("C:\\not here\\a.exe").is_none());
        std::fs::remove_dir_all(odd).unwrap();
    }

    #[test]
    fn permissions() {
        let mut seen = vec![];
        let mut run = |tool: &str, input: Value, click: Option<usize>| {
            permission(&json!({"tool_name": tool, "tool_input": input}), &mut |q| {
                seen.push(q.clone());
                click
            })
        };
        assert_eq!(run("Bash", json!({"command": "ls\n-la"}), Some(0)).unwrap(), json!({"behavior": "allow"}));
        assert_eq!(run("Edit", json!({"file_path": "C:/a.rs", "new_string": "x"}), Some(1)).unwrap()["behavior"], "deny");
        assert_eq!(run("apply_patch", json!({"command": "*** Begin Patch\n*** Update File: a.rs\n+x\n*** Add File: b.rs\n"}), None), None);
        // No answer decides nothing.
        assert!(run("mcp__notion__create_page", json!({"a": 1}), None).is_none());
        assert!(run("Bash", json!({"command": "ls", "dangerouslyDisableSandbox": true}), None).is_none());
        assert!(run("ExitPlanMode", json!({}), Some(0)).is_none());
        let q = json!({"questions": [{"question": "Which?", "options": [{"label": "A"}, {"label": "B"}], "multiSelect": false}]});
        let a = run("AskUserQuestion", q.clone(), Some(1)).unwrap();
        assert!(a["updatedInput"]["answers"] == json!({"Which?": "B"}) && a["updatedInput"]["questions"] == q["questions"]);
        assert!(run("AskUserQuestion", json!({"questions": [{"question": "Which?", "options": [{"label": "A"}], "multiSelect": true}]}), Some(0)).is_none());
        assert!(seen.len() == 6 && seen[4]["title"] == "Run this without the sandbox?" && seen[2]["text"] == "a.rs\nb.rs");
        assert!(seen[0]["text"] == "ls\n-la" && seen[1]["text"] == "C:/a.rs" && seen[3]["title"] == "Use notion: create page?" && seen[3]["text"] == "{\"a\":1}");
    }

    #[test]
    fn hidden_characters_cannot_be_allowed() {
        let m = |text: &str| message(7, &json!({"title": "Run this command?", "text": text, "whole": true, "buttons": ["Allow", "Deny"]})).unwrap();
        assert_eq!(m("del a.txt").buttons.len(), 2);
        let codex = message(9, &json!({"from": "Codex", "text": "a", "buttons": ["Allow"]})).unwrap();
        assert!(codex.app == "Codex" && codex.open == CODEX.open && m("a").app == "Claude");
        let odd = m("echo \u{202E}txt.a led");
        assert!(odd.buttons.len() == 1 && odd.buttons[0] == Button { label: "Deny".into(), press: Press::Answer(7, 1) } && !odd.text.contains("echo"));
    }

    #[test]
    fn the_end_of_a_task_leads_to_claude() {
        let m = message(8, &json!({"title": "Claude is waiting for you", "text": "Fix it?", "buttons": [GO], "go": true})).unwrap();
        assert!(m.ask == 8 && m.buttons == [Button { label: GO.into(), press: Press::Link(CLAUDE.open.into()) }]);
    }

    #[test]
    fn the_last_question() {
        let user = json!({"type": "user", "message": {"content": "hi"}}).to_string();
        let result = json!({"type": "user", "message": {"content": [{"type": "tool_result"}]}}).to_string();
        let wrap = json!({"type": "assistant", "message": {"content": [{"type": "tool_use", "name": "mcp__ccd_turn__wrap_up", "input": {"recap": "r", "ask": "Fix it?", "actions": [{"label": "Yes"}, {"action": "commit"}, {"label": "No"}]}}]}}).to_string();
        let text = json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "Done"}]}}).to_string();
        let of = |l: &[&String]| last_question(&l.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("\n"));
        assert_eq!(of(&[&user, &wrap, &result, &text]), Some("Fix it?".into()));
        // One from an earlier turn is over.
        assert_eq!(of(&[&user, &wrap, &result, &text, &user, &text]), None);
        assert!(went_on(&user) && !went_on(&text));
    }

    #[test]
    fn through_the_pipe() {
        let name = format!(r"\\.\pipe\notch-test-{}", std::process::id());
        let (tx, got) = mpsc::channel();
        CLAUDE.on.store(true, Ordering::Relaxed);
        serve_at(&name, Tx(tx));
        let q = json!({"title": "Claude asks", "text": "Which?", "buttons": ["A", "B"]});
        let go = |n: String, q: Value| std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            ask(&n, &q)
        });
        let next = |t: &mpsc::Receiver<Event>| t.recv_timeout(Duration::from_secs(5)).unwrap();
        let asked = go(name.clone(), q.clone());
        let Event::Message(m) = next(&got) else { panic!() };
        let Press::Answer(id, i) = m.buttons[1].press else { panic!() };
        answer(id, i);
        assert_eq!(asked.join().unwrap(), Some(1));
        assert!(matches!(next(&got), Event::Answered(i) if i == id));
        // Put away: no answer.
        let asked = go(name.clone(), q.clone());
        let Event::Message(m) = next(&got) else { panic!() };
        leave(m.ask);
        assert_eq!(asked.join().unwrap(), None);
        next(&got);
        // The helper went away: the question goes too.
        let mut p = File::options().read(true).write(true).open(&name).unwrap();
        writeln!(p, "{q}").unwrap();
        let Event::Message(m) = next(&got) else { panic!() };
        std::mem::drop(p);
        assert!(matches!(next(&got), Event::Answered(i) if i == m.ask));
        assert_eq!(ask(r"\\.\pipe\notch-nobody", &q), None);
    }

    /// Stands in for the notch: clicks a button on each question for a while. Run with NOTCH_ASKED=<button>.
    #[test]
    fn stands_in() {
        let Some(n) = std::env::var("NOTCH_ASKED").ok().and_then(|n| n.parse::<usize>().ok()) else { return };
        let (tx, got) = mpsc::channel();
        CLAUDE.on.store(true, Ordering::Relaxed);
        serve(Tx(tx));
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(50) {
            match got.recv_timeout(Duration::from_millis(500)) {
                Ok(Event::Message(m)) => {
                    println!("asked: {} | {} | {:?}", m.title, m.text, m.buttons.iter().map(|b| &b.label[..]).collect::<Vec<_>>());
                    std::thread::sleep(Duration::from_secs(1));
                    answer(m.ask, n);
                }
                Ok(Event::Answered(_)) => println!("over after {:?}", start.elapsed()),
                _ => {}
            }
        }
    }
}
