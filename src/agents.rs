//! Which AI agents work on this PC, which wait and which are done. Claude Code, Codex and Cursor each note
//! their conversations down in files of the user; this only looks at how those end. Nothing is kept or sent.
use crate::{Event, Tx, ask, online, store};
use serde_json::Value;
use std::{
    collections::HashMap,
    fs::File,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// Whether anyone wants to know.
pub static WATCH: AtomicBool = AtomicBool::new(false);
/// Someone is looking at them right now.
pub static SEEN: AtomicBool = AtomicBool::new(false);
/// Older conversations are history.
const RECENT: i64 = 12 * 3600;
/// Working, but nothing was written for so long: most likely it was closed midway.
const QUIET: i64 = 20 * 60;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum State {
    Waiting,
    Working,
    Done,
    Quiet,
}
#[derive(Clone, PartialEq, Debug)]
pub struct Agent {
    /// The program, and what tells its conversations apart.
    pub app: &'static str,
    pub id: String,
    pub title: String,
    pub folder: String,
    pub state: State,
    /// When that began, or was last heard of.
    pub at: i64,
    /// What a click opens; nothing for one in a terminal.
    pub open: Option<String>,
}
impl Agent {
    /// Apps with a window of their own already say when something is done.
    pub fn tells(&self) -> bool {
        self.open.as_ref().is_some_and(|o| o.starts_with("shell:"))
    }
}

/// How the last turn in these lines stands, and since when; nothing when they don't say.
type End = Option<(State, Option<i64>)>;

/// Seconds since 1970 from "2026-12-27T13:21:05.123Z".
fn moment(v: &Value) -> Option<i64> {
    let s = v["timestamp"].as_str()?;
    let n = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    Some(store::day_number(n(0, 4)?, n(5, 7)?, n(8, 10)?) * 86400 + n(11, 13)? * 3600 + n(14, 16)? * 60 + n(17, 19)?)
}
fn back(lines: &str) -> impl Iterator<Item = Value> {
    lines.split('\n').rev().filter_map(|l| serde_json::from_str(l).ok())
}

fn claude(lines: &str) -> End {
    for v in back(lines) {
        if v["isSidechain"] == true || v["isMeta"] == true {
            continue;
        }
        let content = &v["message"]["content"];
        let text = content.as_str().or_else(|| content[0]["text"].as_str()).unwrap_or("");
        let state = match v["type"].as_str() {
            Some("user") if text.starts_with("[Request interrupted") => State::Done,
            // Commands of the program itself, not a task.
            Some("user") if text.starts_with("<local-command") || text.starts_with("<command-") => continue,
            Some("user") => State::Working,
            Some("assistant") => {
                let asks = content.as_array().into_iter().flatten().any(|c| matches!(c["name"].as_str(), Some("AskUserQuestion" | "ExitPlanMode")));
                match v["message"]["stop_reason"].as_str() {
                    _ if asks => State::Waiting,
                    Some("end_turn" | "stop_sequence" | "max_tokens" | "refusal") if ask::last_question(lines).is_some() => State::Waiting,
                    Some("end_turn" | "stop_sequence" | "max_tokens" | "refusal") => State::Done,
                    _ => State::Working,
                }
            }
            _ => continue,
        };
        return Some((state, moment(&v)));
    }
    None
}
fn codex(lines: &str) -> End {
    back(lines).find_map(|v| {
        let state = match v["payload"]["type"].as_str()? {
            _ if v["type"] != "event_msg" => return None,
            "task_started" => State::Working,
            "task_complete" | "turn_aborted" => State::Done,
            _ => return None,
        };
        Some((state, moment(&v)))
    })
}
fn cursor(lines: &str) -> End {
    let last = back(lines).next()?;
    Some((if last["type"] == "turn_ended" { State::Done } else { State::Working }, None))
}

/// Finds the folder behind a name like "c-Users-Sam-my-app", where everything odd became a dash.
fn folder_of(dir: &Path, rest: &str) -> Option<PathBuf> {
    if rest.is_empty() {
        return Some(dir.into());
    }
    std::fs::read_dir(dir).ok()?.flatten().filter(|f| f.file_type().is_ok_and(|t| t.is_dir())).find_map(|f| {
        let name: String = f.file_name().to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
        let after = rest.strip_prefix(name.trim_start_matches('-'))?;
        let after = if after.is_empty() { "" } else { after.strip_prefix('-')? };
        folder_of(&f.path(), after)
    })
}
fn link(scheme: &str, folder: &str) -> String {
    format!("{scheme}://file/{}", folder.replace('\\', "/").replace('%', "%25").replace(' ', "%20").replace('#', "%23"))
}
fn last_part(p: &str) -> String {
    Path::new(p).file_name().map_or(String::new(), |n| n.to_string_lossy().into())
}

/// What stays the same about a conversation: its folder, and what opens it.
fn origin(app: &str, path: &Path) -> Option<(String, Option<String>)> {
    if app == "Cursor" {
        // projects\<folder>\agent-transcripts\<id>\<id>.jsonl
        let slug = last_part(&path.ancestors().nth(3)?.to_string_lossy()).to_lowercase();
        let (drive, rest) = slug.split_once('-')?;
        let found = folder_of(&PathBuf::from(format!("{drive}:\\")), rest).filter(|_| drive.len() == 1);
        return Some(match found {
            Some(f) => (f.to_string_lossy().into(), Some(link("cursor", &f.to_string_lossy()))),
            None => (String::new(), Some("shell:AppsFolder\\Anysphere.Cursor".into())),
        });
    }
    let mut f = BufReader::new(File::open(path).ok()?).take(8 << 20);
    let mut line = String::new();
    while f.read_line(&mut line).ok()? > 0 {
        let v: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
        line.clear();
        if app == "Codex" {
            let p = &v["payload"];
            // One that another agent started is part of that one.
            let cwd = p["cwd"].as_str().filter(|_| p["source"].is_string())?;
            let window = p["originator"].as_str().is_some_and(|o| o.contains("Desktop"));
            return Some((cwd.into(), window.then(|| ask::CODEX.open.into())));
        }
        if let Some(cwd) = v["cwd"].as_str() {
            let open = match v["entrypoint"].as_str() {
                // Run by a program, not by the user.
                Some(e) if e.starts_with("sdk") => return None,
                Some("claude-desktop") => Some(ask::CLAUDE.open.into()),
                Some("claude-vscode") => Some(link("vscode", cwd)),
                _ => None,
            };
            return Some((cwd.into(), open));
        }
    }
    None
}
fn title(lines: &str) -> Option<String> {
    let named = |k: &str| back(lines).find_map(|v| v[k].as_str().filter(|t| !t.trim().is_empty()).map(|t| t.trim().to_string()));
    named("customTitle").or_else(|| named("aiTitle"))
}

#[derive(Default)]
struct Watcher {
    /// Per file: when it was written, how long it was, and what was found.
    seen: HashMap<PathBuf, (SystemTime, u64, Option<Agent>)>,
    origins: HashMap<PathBuf, Option<(String, Option<String>)>>,
}
impl Watcher {
    fn look(&mut self, home: &Path, now: i64) -> Vec<Agent> {
        let mut files: Vec<(&str, SystemTime, PathBuf)> = vec![];
        let under = |p: &str| std::fs::read_dir(home.join(p)).into_iter().flatten().flatten().map(|d| d.path());
        let mut add = |app: &'static str, dir: &Path| {
            for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                if let Ok(m) = f.metadata() && m.is_file() && f.path().extension().is_some_and(|e| e == "jsonl") {
                    files.push((app, m.modified().unwrap_or(UNIX_EPOCH), f.path()));
                }
            }
        };
        under(".claude\\projects").for_each(|d| add("Claude Code", &d));
        for project in under(".cursor\\projects") {
            std::fs::read_dir(project.join("agent-transcripts")).into_iter().flatten().flatten().for_each(|d| add("Cursor", &d.path()));
        }
        let mut codex_files = vec![];
        online::files(&home.join(".codex\\sessions"), &mut codex_files);
        files.extend(codex_files.into_iter().map(|(at, p)| ("Codex", at, p)));

        let secs = |t: SystemTime| t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        files.retain(|f| now - secs(f.1) < RECENT);
        self.seen.retain(|p, _| files.iter().any(|f| f.2 == *p));
        self.origins.retain(|p, _| files.iter().any(|f| f.2 == *p));
        let mut all = vec![];
        for (app, at, path) in files {
            let size = std::fs::metadata(&path).map_or(0, |m| m.len());
            if self.seen.get(&path).is_none_or(|s| s.0 != at || s.1 != size) {
                let origin = self.origins.entry(path.clone()).or_insert_with(|| origin(app, &path)).clone();
                let agent = origin.and_then(|(cwd, open)| read(app, &path, cwd, open, secs(at)));
                self.seen.insert(path.clone(), (at, size, agent));
            }
            if let Some((_, _, Some(a))) = self.seen.get(&path) {
                let mut a = a.clone();
                if a.state == State::Working && now - secs(at) > QUIET {
                    a.state = State::Quiet;
                }
                all.push(a);
            }
        }
        all.sort_by_key(|a| (a.state, -a.at));
        all
    }
}
fn read(app: &str, path: &Path, cwd: String, open: Option<String>, written: i64) -> Option<Agent> {
    let (end, app): (fn(&str) -> End, _) = match app {
        "Codex" => (codex, "Codex"),
        "Cursor" => (cursor, "Cursor"),
        _ => (claude, "Claude Code"),
    };
    // Most of the time the end of the file says it all.
    let (lines, state, at) = [256 << 10, 8 << 20].into_iter().find_map(|most| {
        let lines = ask::tail(path, None, most)?.0;
        let (state, at) = end(&lines)?;
        Some((lines, state, at))
    })?;
    let folder = last_part(&cwd);
    let title = title(&lines).unwrap_or_else(|| if folder.is_empty() { app.into() } else { folder.clone() });
    Some(Agent { app, id: path.to_string_lossy().into(), title, folder, state, at: at.unwrap_or(written), open })
}

/// Those that finished since the last look and have no other way to say so.
pub fn finished<'a>(old: &[Agent], new: &'a [Agent]) -> Vec<&'a Agent> {
    let worked = |a: &Agent| old.iter().any(|o| o.id == a.id && o.state == State::Working);
    new.iter().filter(|a| matches!(a.state, State::Done | State::Waiting) && !a.tells() && worked(a)).collect()
}

pub fn spawn(tx: Tx) {
    std::thread::spawn(move || {
        let (mut w, mut told) = (Watcher::default(), None);
        loop {
            if WATCH.load(Ordering::Relaxed) {
                let all = w.look(&online::home(), store::now());
                if told.as_ref() != Some(&all) {
                    told = Some(all.clone());
                    tx.send(Event::Agents(all));
                }
            }
            // Every look costs a little, so without anyone watching they are further apart.
            for _ in 0..5 {
                std::thread::sleep(Duration::from_secs(3));
                if SEEN.load(Ordering::Relaxed) {
                    break;
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn lines(l: &[Value]) -> String {
        l.iter().map(|v| v.to_string() + "\n").collect()
    }

    #[test]
    fn reads_how_it_stands() {
        let say = |stop: &str, content: Value| json!({"type": "assistant", "timestamp": "2026-12-27T10:00:05.1Z", "message": {"stop_reason": stop, "content": content}});
        let user = |t: &str| json!({"type": "user", "timestamp": "2026-12-27T10:00:00.1Z", "message": {"content": t}});
        let state = |l: &[Value]| claude(&lines(l)).map(|e| e.0);
        assert_eq!(state(&[user("go")]), Some(State::Working));
        assert_eq!(state(&[user("go"), say("tool_use", json!([{"type": "tool_use", "name": "Bash"}])), json!({"type": "mode"})]), Some(State::Working));
        assert_eq!(state(&[user("go"), say("tool_use", json!([{"type": "tool_use", "name": "AskUserQuestion"}]))]), Some(State::Waiting));
        assert_eq!(state(&[user("go"), say("end_turn", json!([{"type": "text", "text": "ok"}])), user("<local-command-stdout>")]), Some(State::Done));
        assert_eq!(state(&[user("go"), user("[Request interrupted by user]")]), Some(State::Done));
        assert_eq!(state(&[json!({"type": "mode"})]), None);
        assert_eq!(claude(&lines(&[user("go")])).unwrap().1, Some(store::day_number(2026, 12, 27) * 86400 + 36000));

        let event = |t: &str| json!({"type": "event_msg", "payload": {"type": t}});
        assert_eq!(codex(&lines(&[event("task_started"), event("token_count")])).unwrap().0, State::Working);
        assert_eq!(codex(&lines(&[event("task_started"), event("task_complete"), event("token_count")])).unwrap().0, State::Done);
        assert_eq!(cursor(&lines(&[json!({"role": "user"}), json!({"type": "turn_ended", "status": "success"})])).unwrap().0, State::Done);
        assert_eq!(cursor(&lines(&[json!({"role": "assistant"})])).unwrap().0, State::Working);
    }

    #[test]
    fn follows_the_files() {
        let home = std::env::temp_dir().join(format!("notch-agents-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let write = |p: &str, l: &[Value]| {
            let p = home.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, lines(l)).unwrap();
        };
        let meta = |source: Value| json!({"type": "session_meta", "payload": {"cwd": "C:\\work\\shop", "source": source, "originator": "codex_cli"}});
        let event = |t: &str| json!({"type": "event_msg", "payload": {"type": t}});
        write(".codex\\sessions\\2026\\a.jsonl", &[meta(json!("cli")), event("task_started")]);
        write(".codex\\sessions\\2026\\b.jsonl", &[meta(json!({"subagent": 1})), event("task_started")]);
        let end = json!({"type": "assistant", "cwd": "C:\\work\\site", "entrypoint": "claude-desktop", "message": {"stop_reason": "end_turn", "content": []}});
        write(".claude\\projects\\x\\c.jsonl", &[end, json!({"type": "custom-title", "customTitle": "New look"})]);
        let now = store::now();
        let mut w = Watcher::default();
        let old = w.look(&home, now);
        let short = |l: &[Agent]| l.iter().map(|a| (a.app, a.title.clone(), a.folder.clone(), a.state, a.tells())).collect::<Vec<_>>();
        assert_eq!(short(&old), [("Codex", "shop".into(), "shop".into(), State::Working, false), ("Claude Code", "New look".into(), "site".into(), State::Done, true)]);
        write(".codex\\sessions\\2026\\a.jsonl", &[meta(json!("cli")), event("task_started"), event("task_complete")]);
        let new = w.look(&home, now);
        assert_eq!(finished(&old, &new).len(), 1);
        assert!(finished(&new, &new).is_empty() && w.look(&home, now + RECENT + 60).is_empty());
        std::fs::create_dir_all(home.join("My App\\src-x")).unwrap();
        assert_eq!(folder_of(&home, "my-app-src-x"), Some(home.join("My App\\src-x")));
        std::fs::remove_dir_all(home).unwrap();
    }

    /// The user's real ones: only how many of each kind, and how long the look took.
    #[test]
    fn on_this_pc() {
        if std::env::var_os("NOTCH_AGENTS").is_none() {
            return;
        }
        let (mut w, start) = (Watcher::default(), std::time::Instant::now());
        let all = w.look(&online::home(), store::now());
        let first = start.elapsed();
        w.look(&online::home(), store::now());
        println!("{:?}, then {:?}", first, start.elapsed() - first);
        all.iter().for_each(|a| println!("{} {:?} titled {} folder {} opens {}", a.app, a.state, a.title != a.folder, !a.folder.is_empty(), a.open.is_some()));
    }
}
