//! Widgets that need an account or the internet. Nothing here runs until the user connects that
//! service. Keys live in Windows Credential Manager and are only ever sent to their own service.
use crate::{Event, Tx, events, store::now};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};
use windows::{
    Win32::{Foundation::FILETIME, Networking::WinHttp::*, Security::Credentials::*},
    core::{HSTRING, PCWSTR, PWSTR, w},
};

pub type Res<T> = std::result::Result<T, String>;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Service {
    Rates,
    Calendar,
    Claude,
    ClaudeCode,
    Codex,
    DeepSeek,
    GitHub,
    Gmail,
    YouTube,
    Plausible,
    DataFast,
    Dub,
}
use Service::*;

/// What a connected service shows.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Card {
    pub big: String,
    pub sub: String,
    /// Label, part used (0 to 1), and a note.
    pub bars: Vec<(String, f32, String)>,
    pub rows: Vec<(String, String)>,
    pub rates: BTreeMap<String, f64>,
    /// One figure per day, the last one today.
    pub days: Vec<f32>,
}

impl Service {
    pub fn name(self) -> &'static str {
        match self {
            Rates => "Currency",
            Calendar => "Calendar",
            Claude => "Claude",
            ClaudeCode => "Claude Code",
            Codex => "Codex",
            DeepSeek => "DeepSeek",
            GitHub => "GitHub",
            Gmail => "Gmail",
            YouTube => "YouTube",
            Plausible => "Plausible",
            DataFast => "DataFast",
            Dub => "Dub",
        }
    }
    /// What to ask for when connecting; the last one is always secret when `secret` says so.
    pub fn fields(self) -> &'static [&'static str] {
        match self {
            Rates | Claude | ClaudeCode | Codex => &[],
            Calendar => &["Secret iCal address (https://\u{2026}.ics)"],
            DeepSeek => &["API key"],
            GitHub => &["Token (leave empty to use GitHub CLI)"],
            Gmail => &["Gmail address", "App password (16 letters)"],
            YouTube => &["Channel, like @name", "YouTube Data API key"],
            Plausible => &["Site, like example.com", "Stats API key"],
            DataFast => &["Website API key (df_\u{2026})"],
            Dub => &["API key (dub_\u{2026})"],
        }
    }
    pub fn about(self) -> &'static str {
        match self {
            Rates => "Gets daily rates from frankfurter.dev",
            Calendar => "Google or Outlook, by its private calendar address",
            Claude => "Adds a status line to Claude Code that reports your limits",
            ClaudeCode => "Counts today's tokens from Claude Code's files on this PC",
            Codex => "Reads your limit from Codex's files on this PC",
            DeepSeek => "Shows the balance left on your account",
            GitHub => "Contributions and notifications, read only",
            Gmail => "Unread mail. Needs 2-step sign-in and an app password",
            YouTube => "Subscribers, views and videos of a channel",
            Plausible | DataFast => "Visitors to your site today",
            Dub => "Clicks on your links today",
        }
    }
    /// Where to find the key.
    pub fn help(self) -> Option<&'static str> {
        Some(match self {
            Rates | ClaudeCode | Codex | Claude => return None,
            Calendar => "https://support.google.com/calendar/answer/37648",
            DeepSeek => "https://platform.deepseek.com/api_keys",
            GitHub => "https://github.com/settings/tokens",
            Gmail => "https://myaccount.google.com/apppasswords",
            YouTube => "https://console.cloud.google.com/apis/library/youtube.googleapis.com",
            Plausible => "https://plausible.io/settings/api-keys",
            DataFast => "https://datafa.st/dashboard",
            Dub => "https://app.dub.co/settings/tokens",
        })
    }
    pub fn site(self) -> Option<&'static str> {
        Some(match self {
            Rates | ClaudeCode => return None,
            Calendar => "https://calendar.google.com",
            Claude => "https://claude.ai/settings/usage",
            Codex => "https://chatgpt.com/codex/settings/usage",
            DeepSeek => "https://platform.deepseek.com/usage",
            GitHub => "https://github.com/notifications",
            Gmail => "https://mail.google.com",
            YouTube => "https://studio.youtube.com",
            Plausible => "https://plausible.io/sites",
            DataFast => "https://datafa.st/dashboard",
            Dub => "https://app.dub.co",
        })
    }
    /// Seconds before asking again.
    pub fn fresh_for(self) -> i64 {
        match self {
            Rates => 6 * 3600,
            Claude | ClaudeCode | Codex => 30,
            _ => 300,
        }
    }
}

/// Fetches in the background; the answer arrives as an event.
pub fn ask(tx: &Tx, s: Service) {
    let tx = tx.clone();
    std::thread::spawn(move || tx.send(Event::Online(s, fetch(s))));
}

/// The connected calendar as a file; nothing when none is.
pub fn calendar() -> Option<Res<String>> {
    let keys = saved(Calendar)?;
    Some(request("GET", &keys[0], &[], None).and_then(|t| if t.contains("BEGIN:VCALENDAR") { Ok(t) } else { Err("Not a calendar".into()) }))
}

fn fetch(s: Service) -> Res<Card> {
    let keys = || saved(s).ok_or_else(|| "Not connected".to_string());
    match s {
        Rates => rates(&get("https://api.frankfurter.dev/v1/latest?base=USD", &[])?),
        Calendar => events::card(now()),
        Claude => claude(&std::fs::read_to_string(claude_file()).map_err(|_| "Waiting for Claude Code. Use it in a terminal once.")?, now()),
        ClaudeCode => claude_code(&home().join(".claude\\projects")),
        Codex => codex(&home().join(".codex\\sessions"), now()),
        DeepSeek => deepseek(&get("https://api.deepseek.com/user/balance", &[bearer(&keys()?[0])])?),
        GitHub => {
            let k = keys()?.first().cloned().filter(|k| !k.is_empty()).map_or_else(gh_token, Ok)?;
            let auth = [bearer(&k), ("Accept", "application/vnd.github+json".into())];
            let q = json!({"query": "{viewer{login contributionsCollection{contributionCalendar{totalContributions weeks{contributionDays{contributionCount}}}}}}"});
            let v = post("https://api.github.com/graphql", &auth, &q)?;
            // Not every token may read notifications; the rest still works.
            let n = get("https://api.github.com/notifications?per_page=50", &auth).unwrap_or(Value::Null);
            github(&v, &n)
        }
        Gmail => {
            let k = keys()?;
            gmail(&k[0], &k[1])
        }
        YouTube => {
            let k = keys()?;
            let handle: String = k[0].trim_start_matches('@').chars().filter(|c| c.is_alphanumeric() || "._-".contains(*c)).collect();
            let url = format!("https://www.googleapis.com/youtube/v3/channels?part=snippet,statistics&forHandle=@{}", escape(&handle));
            youtube(&get(&url, &[("X-Goog-Api-Key", k[1].clone())])?)
        }
        Plausible => {
            let k = keys()?;
            let q = |range: &str| {
                let q = json!({"site_id": k[0], "metrics": ["visitors", "pageviews", "bounce_rate"], "date_range": range});
                post("https://plausible.io/api/v2/query", &[bearer(&k[1])], &q)
            };
            plausible(&q("day")?, &q("7d")?)
        }
        DataFast => datafast(&get("https://datafa.st/api/v1/analytics/overview", &[bearer(&keys()?[0])])?),
        Dub => {
            let auth = [bearer(&keys()?[0])];
            let q = |i: &str| get(&format!("https://api.dub.co/analytics?event=clicks&groupBy=count&interval={i}"), &auth);
            dub(&q("24h")?, &q("30d")?)
        }
    }
}

pub fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default())
}
fn bearer(key: &str) -> (&'static str, String) {
    ("Authorization", format!("Bearer {key}"))
}
pub fn escape(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// "1,234", "56.7K" or "1.2M".
pub fn short(n: f64) -> String {
    match n {
        n if n >= 1e9 => format!("{:.1}B", n / 1e9),
        n if n >= 1e6 => format!("{:.1}M", n / 1e6),
        n if n >= 1e4 => format!("{:.1}K", n / 1e3),
        n if n >= 1e3 => format!("{},{:03}", n as i64 / 1000, n as i64 % 1000),
        n => format!("{n:.0}"),
    }
}
/// "2h 14m" or "3d 4h" until a moment.
fn until(t: i64, now: i64) -> String {
    let m = (t - now).max(0) / 60;
    match m {
        m if m >= 1440 => format!("{}d {}h", m / 1440, m % 1440 / 60),
        m if m >= 60 => format!("{}h {}m", m / 60, m % 60),
        m => format!("{m}m"),
    }
}
fn num(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.parse().ok())
}
const ODD: &str = "The answer wasn't in the expected form";

// ---- One reader per service, kept apart from the network so they can be tested ----

fn rates(v: &Value) -> Res<Card> {
    let rates: BTreeMap<_, _> = v["rates"].as_object().ok_or(ODD)?.iter().filter_map(|(k, v)| Some((k.clone(), num(v)?))).collect();
    Ok(Card { sub: format!("Rates from {}", v["date"].as_str().unwrap_or("today")), rates, ..Default::default() })
}

fn deepseek(v: &Value) -> Res<Card> {
    let b = &v["balance_infos"][0];
    let total = b["total_balance"].as_str().ok_or(ODD)?;
    Ok(Card { big: format!("{total} {}", b["currency"].as_str().unwrap_or("")), sub: "Balance left".into(), ..Default::default() })
}

fn github(v: &Value, notifications: &Value) -> Res<Card> {
    let me = &v["data"]["viewer"];
    let cal = &me["contributionsCollection"]["contributionCalendar"];
    let year = num(&cal["totalContributions"]).ok_or(ODD)?;
    let days: Vec<f64> = cal["weeks"].as_array().ok_or(ODD)?.iter().flat_map(|w| w["contributionDays"].as_array().into_iter().flatten()).filter_map(|d| num(&d["contributionCount"])).collect();
    let today = days.last().copied().unwrap_or(0.);
    let week: f64 = days.iter().rev().take(7).sum();
    let mut rows = vec![("Last 7 days".into(), short(week)), ("Last year".into(), short(year))];
    if let Some(n) = notifications.as_array() {
        rows.push(("Unread".into(), n.len().to_string()));
        for n in n.iter().take(2) {
            rows.push((n["subject"]["title"].as_str().unwrap_or("").into(), String::new()));
        }
    }
    Ok(Card { big: format!("{today:.0} today"), sub: format!("Contributions by {}", me["login"].as_str().unwrap_or("you")), rows, days: days.iter().skip(days.len().saturating_sub(30)).map(|d| *d as f32).collect(), ..Default::default() })
}

fn youtube(v: &Value) -> Res<Card> {
    let c = v["items"].get(0).ok_or("No channel with that name")?;
    let s = |k: &str| num(&c["statistics"][k]).map_or("hidden".into(), short);
    Ok(Card {
        big: s("subscriberCount"),
        sub: format!("Subscribers  \u{B7}  {}", c["snippet"]["title"].as_str().unwrap_or("")),
        rows: vec![("Views".into(), s("viewCount")), ("Videos".into(), s("videoCount"))],
        ..Default::default()
    })
}

fn plausible(day: &Value, week: &Value) -> Res<Card> {
    let m = |v: &Value, i: usize| num(&v["results"][0]["metrics"][i]);
    let show = |v: Option<f64>| v.map_or("0".into(), short);
    Ok(Card {
        big: short(m(day, 0).ok_or(ODD)?),
        sub: "Visitors today".into(),
        rows: vec![("Pageviews".into(), show(m(day, 1))), ("Bounce rate".into(), format!("{}%", show(m(day, 2)))), ("Last 7 days".into(), show(m(week, 0)))],
        ..Default::default()
    })
}

fn datafast(v: &Value) -> Res<Card> {
    let d = if v["data"].is_array() { &v["data"][0] } else { &v["data"] };
    let row = |name: &str, k: &str| num(&d[k]).map(|n| (name.to_string(), short(n)));
    Ok(Card {
        big: short(num(&d["visitors"]).ok_or(ODD)?),
        sub: "Visitors".into(),
        rows: [row("Sessions", "sessions"), row("Bounce rate %", "bounce_rate"), row("Revenue", "revenue")].into_iter().flatten().collect(),
        ..Default::default()
    })
}

fn dub(day: &Value, month: &Value) -> Res<Card> {
    let clicks = |v: &Value| num(&v["clicks"]).ok_or(ODD);
    Ok(Card { big: short(clicks(day)?), sub: "Clicks in 24 hours".into(), rows: vec![("Last 30 days".into(), short(clicks(month)?))], ..Default::default() })
}

// ---- Claude and Codex, from files on this PC ----

fn claude_file() -> PathBuf {
    crate::store::Store::path().with_file_name("claude.json")
}

/// Run by Claude Code as its status line (`Notch.exe --claude-status`): keeps the limits it reports.
/// Nothing else from the session is stored.
pub fn claude_status() {
    let mut s = String::new();
    let _ = std::io::stdin().take(4 << 20).read_to_string(&mut s);
    let v: Value = serde_json::from_str(&s).unwrap_or(Value::Null);
    let limits = &v["rate_limits"];
    if limits.is_object() {
        let path = claude_file();
        let _ = path.parent().map(std::fs::create_dir_all);
        let _ = std::fs::write(path, limits.to_string());
    }
    let part = |k: &str| num(&limits[k]["used_percentage"]).map(|n| format!("{n:.0}%"));
    let line = [part("five_hour").map(|p| format!("5h {p}")), part("seven_day").map(|p| format!("week {p}"))];
    let model = v["model"]["display_name"].as_str().unwrap_or("Claude").to_string();
    println!("{}", [Some(model)].into_iter().chain(line).flatten().collect::<Vec<_>>().join("  "));
}

/// Adds that status line to Claude Code's settings. Refuses if there is one already, and keeps a
/// copy of the settings as they were.
pub fn connect_claude(settings: &Path, exe: &str) -> Res<()> {
    let old = std::fs::read_to_string(settings).unwrap_or_else(|_| "{}".into());
    let mut v: Value = serde_json::from_str(&old).map_err(|_| "Claude Code's settings file can't be read")?;
    let o = v.as_object_mut().ok_or("Claude Code's settings file can't be read")?;
    if let Some(s) = o.get("statusLine") {
        return if s["command"].as_str().is_some_and(|c| c.contains("--claude-status")) { Ok(()) } else { Err("Claude Code already has its own status line".into()) };
    }
    let command = format!("\"{}\" --claude-status", exe.replace('\\', "/"));
    o.insert("statusLine".into(), json!({"type": "command", "command": command}));
    let fail = |e: std::io::Error| e.to_string();
    if settings.exists() {
        std::fs::copy(settings, settings.with_extension("json.before-notch")).map_err(fail)?;
    } else if let Some(d) = settings.parent() {
        std::fs::create_dir_all(d).map_err(fail)?;
    }
    let new = settings.with_extension("json.notch-new");
    std::fs::write(&new, serde_json::to_vec_pretty(&v).unwrap()).map_err(fail)?;
    std::fs::rename(new, settings).map_err(fail)
}
pub fn claude_settings() -> PathBuf {
    home().join(".claude\\settings.json")
}

/// Takes our status line out again; one of the user's own is left alone.
pub fn disconnect_claude(settings: &Path) -> Res<()> {
    let Ok(old) = std::fs::read_to_string(settings) else { return Ok(()) };
    let mut v: Value = serde_json::from_str(&old).map_err(|_| "Claude Code's settings file can't be read")?;
    if !v["statusLine"]["command"].as_str().is_some_and(|c| c.contains("--claude-status")) {
        return Ok(());
    }
    v.as_object_mut().ok_or(ODD)?.shift_remove("statusLine");
    let new = settings.with_extension("json.notch-new");
    std::fs::write(&new, serde_json::to_vec_pretty(&v).unwrap()).and_then(|_| std::fs::rename(new, settings)).map_err(|e| e.to_string())
}

fn claude(s: &str, now: i64) -> Res<Card> {
    let v: Value = serde_json::from_str(s).map_err(|_| ODD)?;
    let bars: Vec<_> = [("Session", "five_hour"), ("Weekly", "seven_day"), ("Spending", "spend_limit")]
        .into_iter()
        .filter_map(|(name, k)| {
            let ends = num(&v[k]["resets_at"])? as i64;
            // Once a window has reset, the old figure no longer counts.
            let used = if ends <= now { 0. } else { num(&v[k]["used_percentage"])? };
            let note = if ends <= now { "has reset".into() } else { format!("resets in {}", until(ends, now)) };
            Some((format!("{name} {used:.0}%"), used as f32 / 100., note))
        })
        .collect();
    if bars.is_empty() {
        return Err(ODD.into());
    }
    let most = bars.iter().fold(0f32, |a, b| a.max(b.1));
    Ok(Card { big: format!("{:.0}% left", (1. - most).max(0.) * 100.), sub: "Claude plan".into(), bars, ..Default::default() })
}

pub fn files(dir: &Path, out: &mut Vec<(std::time::SystemTime, PathBuf)>) {
    for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(m) = f.metadata() else { continue };
        let p = f.path();
        if m.is_dir() {
            files(&p, out);
        } else if p.extension().is_some_and(|e| e == "jsonl") {
            out.push((m.modified().unwrap_or(std::time::UNIX_EPOCH), p));
        }
    }
}

fn codex(dir: &Path, now: i64) -> Res<Card> {
    let mut all = vec![];
    files(dir, &mut all);
    all.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, p) in all.iter().take(40) {
        let Ok(f) = std::fs::File::open(p) else { continue };
        let last = BufReader::new(f).lines().map_while(|l| l.ok()).filter(|l| l.contains("\"rate_limits\":{")).last();
        if let Some(c) = last.and_then(|l| codex_limits(&serde_json::from_str(&l).ok()?, now)) {
            return Ok(c);
        }
    }
    Err("No limits found. Codex notes them down as you use it.".into())
}
fn codex_limits(line: &Value, now: i64) -> Option<Card> {
    let l = [&line["payload"]["rate_limits"], &line["rate_limits"], &line["payload"]["info"]["rate_limits"]].into_iter().find(|v| v.is_object())?;
    let bars: Vec<_> = ["primary", "secondary"]
        .iter()
        .filter_map(|k| {
            let ends = num(&l[k]["resets_at"])? as i64;
            let used = if ends <= now { 0. } else { num(&l[k]["used_percent"])? };
            let name = match num(&l[k]["window_minutes"])? as i64 {
                m if m >= 40_000 => "Monthly".to_string(),
                m if m >= 10_000 => "Weekly".into(),
                m => format!("{}-hour", m / 60),
            };
            let note = if ends <= now { "has reset".into() } else { format!("resets in {}", until(ends, now)) };
            Some((format!("{name} {used:.0}%"), used as f32 / 100., note))
        })
        .collect();
    let most = bars.iter().map(|b| b.1).reduce(f32::max)?;
    let plan = l["plan_type"].as_str().unwrap_or("").to_string();
    Some(Card { big: format!("{:.0}% left", (1. - most).max(0.) * 100.), sub: format!("Codex {plan}").trim().into(), bars, ..Default::default() })
}

/// How far each of today's files was read, and the tokens found: (written, read back, answers).
#[derive(Default)]
struct Tally {
    day: String,
    read: HashMap<PathBuf, u64>,
    /// By message, as one answer is written down several times while it grows.
    seen: HashMap<String, (u64, u64)>,
}
static TALLY: Mutex<Option<Tally>> = Mutex::new(None);

fn claude_code(dir: &Path) -> Res<Card> {
    // The files use UTC, so the day turns at midnight UTC.
    let day = {
        let days = now() / 86400;
        let y = (1970..).find(|y| crate::store::day_number(y + 1, 1, 1) > days).unwrap_or(1970);
        let m = (1..=12).rev().find(|m| crate::store::day_number(y, *m, 1) <= days).unwrap_or(1);
        format!("{y}-{m:02}-{:02}", days - crate::store::day_number(y, m, 1) + 1)
    };
    let mut guard = TALLY.lock().unwrap_or_else(|e| e.into_inner());
    if guard.as_ref().is_none_or(|t| t.day != day) {
        *guard = Some(Tally { day: day.clone(), ..Default::default() });
    }
    let tally = guard.as_mut().unwrap();
    let mut all = vec![];
    files(dir, &mut all);
    let since = std::time::UNIX_EPOCH + Duration::from_secs(now() as u64 / 86400 * 86400);
    for (_, p) in all.into_iter().filter(|f| f.0 >= since) {
        let at = tally.read.entry(p.clone()).or_default();
        count_tokens(&p, at, &day, &mut tally.seen);
    }
    let (new, cached) = tally.seen.values().fold((0, 0), |a, s| (a.0 + s.0, a.1 + s.1));
    Ok(Card {
        big: format!("{} tokens", short(new as f64)),
        sub: "New today in Claude Code".into(),
        rows: vec![("Read from cache".into(), short(cached as f64)), ("Answers".into(), short(tally.seen.len() as f64))],
        ..Default::default()
    })
}
/// Reads what was added since `at`, leaving a half-written last line for next time.
fn count_tokens(p: &Path, at: &mut u64, day: &str, seen: &mut HashMap<String, (u64, u64)>) {
    let Ok(mut f) = std::fs::File::open(p) else { return };
    if f.seek(SeekFrom::Start(*at)).is_err() {
        return;
    }
    let (mut r, mut line) = (BufReader::new(f), vec![]);
    while let Ok(n) = r.read_until(b'\n', &mut line) {
        if n == 0 || line.last() != Some(&b'\n') {
            return;
        }
        *at += n as u64;
        // Parsing only the lines that can matter keeps this quick on big files.
        let text = String::from_utf8_lossy(&line);
        if text.contains("\"output_tokens\"") && let Ok(v) = serde_json::from_str::<Value>(&text) {
            let (m, u) = (&v["message"], &v["message"]["usage"]);
            if v["timestamp"].as_str().is_some_and(|t| t.starts_with(day)) && let Some(id) = m["id"].as_str() {
                let n = |k: &str| u[k].as_u64().unwrap_or(0);
                let new = n("input_tokens") + n("cache_creation_input_tokens") + n("output_tokens");
                seen.insert(id.into(), (new, n("cache_read_input_tokens")));
            }
        }
        line.clear();
    }
}

fn gh_token() -> Res<String> {
    use std::os::windows::process::CommandExt;
    let none = "Sign in with GitHub CLI, or paste a token";
    let out = std::process::Command::new(crate::system::program("gh.exe").ok_or(none)?).args(["auth", "token"]).creation_flags(0x0800_0000).output().map_err(|_| none)?;
    let t = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if t.is_empty() { Err(none.into()) } else { Ok(t) }
}

// ---- Gmail over IMAP ----

fn gmail(user: &str, password: &str) -> Res<Card> {
    let fail = |e: &dyn std::fmt::Display| format!("Gmail: {e}");
    let addr = std::net::ToSocketAddrs::to_socket_addrs(&("imap.gmail.com", 993)).map_err(|e| fail(&e))?.next().ok_or("Gmail can't be found")?;
    let tcp = std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(10)).map_err(|e| fail(&e))?;
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(15)));
    let tls = native_tls::TlsConnector::new().map_err(|e| fail(&e))?.connect("imap.gmail.com", tcp).map_err(|e| fail(&e))?;
    let mut s = BufReader::new(tls);
    let mut first = String::new();
    s.read_line(&mut first).map_err(|e| fail(&e))?;
    // Google shows app passwords in groups of four.
    let password: String = password.chars().filter(|c| !c.is_whitespace()).collect();
    imap(&mut s, &format!("LOGIN {} {}", quoted(user)?, quoted(&password)?)).map_err(|_| "Gmail didn't accept the address or app password")?;
    // EXAMINE and PEEK leave everything as it is: nothing gets marked as read.
    imap(&mut s, "EXAMINE INBOX")?;
    let found = imap(&mut s, "SEARCH UNSEEN")?;
    let ids: Vec<&str> = found.lines().find_map(|l| l.strip_prefix("* SEARCH")).unwrap_or("").split_whitespace().collect();
    let mut rows = vec![];
    for id in ids.iter().rev().take(3) {
        let h = imap(&mut s, &format!("FETCH {id} (BODY.PEEK[HEADER.FIELDS (FROM SUBJECT)])"))?;
        rows.push((format!("{}: {}", sender(&header(&h, "From")), header(&h, "Subject")), String::new()));
    }
    let _ = imap(&mut s, "LOGOUT");
    Ok(Card { big: format!("{} unread", ids.len()), sub: user.into(), rows, ..Default::default() })
}
fn quoted(s: &str) -> Res<String> {
    if s.chars().any(char::is_control) || !s.is_ascii() {
        return Err("Only plain letters, digits and symbols work here".into());
    }
    Ok(format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")))
}
/// Sends one command and returns everything up to its closing line.
fn imap(s: &mut (impl BufRead + Stream), command: &str) -> Res<String> {
    let io = |e: std::io::Error| e.to_string();
    s.put(format!("a {command}\r\n").as_bytes()).map_err(io)?;
    let mut all = String::new();
    loop {
        let mut line = vec![];
        if s.read_until(b'\n', &mut line).map_err(io)? == 0 || all.len() > 1 << 20 {
            return Err("Gmail closed the connection".into());
        }
        let line = String::from_utf8_lossy(&line);
        if let Some(end) = line.strip_prefix("a ") {
            return if end.starts_with("OK") { Ok(all) } else { Err(end.trim().into()) };
        }
        all.push_str(&line);
    }
}
trait Stream {
    fn put(&mut self, b: &[u8]) -> std::io::Result<()>;
}
impl<T: Read + Write> Stream for BufReader<T> {
    fn put(&mut self, b: &[u8]) -> std::io::Result<()> {
        self.get_mut().write_all(b)?;
        self.get_mut().flush()
    }
}
/// A header's value, with continued lines joined and encoded words decoded.
fn header(all: &str, name: &str) -> String {
    let mut out: Option<String> = None;
    for l in all.lines() {
        match &mut out {
            Some(v) if l.starts_with([' ', '\t']) => {
                v.push(' ');
                v.push_str(l.trim());
            }
            Some(_) => break,
            None => {
                if let Some((n, v)) = l.split_once(':') && n.eq_ignore_ascii_case(name) {
                    out = Some(v.trim().into());
                }
            }
        }
    }
    decode_words(&out.unwrap_or_default())
}
fn sender(from: &str) -> String {
    let name = from.split('<').next().unwrap_or("").trim().trim_matches('"');
    if name.is_empty() { from.trim_matches(['<', '>']).into() } else { name.into() }
}
/// "=?UTF-8?B?...?=" and "=?UTF-8?Q?...?=" as text.
fn decode_words(s: &str) -> String {
    let (mut out, mut rest) = (String::new(), s);
    while let Some(i) = rest.find("=?") {
        let parts: Vec<&str> = rest[i + 2..].splitn(4, '?').collect();
        let [set, kind, data, after] = parts[..] else { break };
        let Some(after) = after.strip_prefix('=') else { break };
        // Spaces between two encoded words don't count.
        if !(out.is_empty() || rest[..i].trim().is_empty()) || out.is_empty() {
            out.push_str(&rest[..i]);
        }
        let bytes = if kind.eq_ignore_ascii_case("b") { base64(data) } else { quoted_printable(data) };
        if set.to_ascii_lowercase().starts_with("utf-8") {
            out.push_str(&String::from_utf8_lossy(&bytes));
        } else {
            out.extend(bytes.iter().map(|b| *b as char));
        }
        rest = after;
    }
    out + rest
}
fn base64(s: &str) -> Vec<u8> {
    const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let six: Vec<u32> = s.bytes().filter_map(|b| ABC.iter().position(|a| *a == b)).map(|n| n as u32).collect();
    six.chunks(4)
        .flat_map(|c| {
            let n = c.iter().fold(0, |a, v| a << 6 | v) << (6 * (4 - c.len()));
            [(n >> 16) as u8, (n >> 8) as u8, n as u8].into_iter().take(c.len() * 6 / 8)
        })
        .collect()
}
fn quoted_printable(s: &str) -> Vec<u8> {
    let (b, mut i, mut out) = (s.as_bytes(), 0, vec![]);
    while i < b.len() {
        let hex = (b[i] == b'=').then(|| s.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(hex.unwrap_or(if b[i] == b'_' { b' ' } else { b[i] }));
        i += if hex.is_some() { 3 } else { 1 };
    }
    out
}

// ---- Web requests through Windows' own HTTPS ----

pub fn get(url: &str, headers: &[(&str, String)]) -> Res<Value> {
    serde_json::from_str(&request("GET", url, headers, None)?).map_err(|_| ODD.into())
}
fn post(url: &str, headers: &[(&str, String)], body: &Value) -> Res<Value> {
    serde_json::from_str(&request("POST", url, headers, Some(body.to_string()))?).map_err(|_| ODD.into())
}

struct Handle(*mut core::ffi::c_void);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}
fn made(h: *mut core::ffi::c_void) -> Res<Handle> {
    if h.is_null() { Err("No internet connection".into()) } else { Ok(Handle(h)) }
}

/// A public file. It may lie somewhere else than its address says, but only behind HTTPS.
pub fn download(url: &str) -> Res<Vec<u8>> {
    send("GET", url, &[], None, true)
}
fn request(method: &str, url: &str, headers: &[(&str, String)], body: Option<String>) -> Res<String> {
    send(method, url, headers, body, false).map(|b| String::from_utf8_lossy(&b).into())
}
/// HTTPS only. Redirects are followed only when `moves`: otherwise they could carry a key to somewhere else.
fn send(method: &str, url: &str, headers: &[(&str, String)], body: Option<String>, moves: bool) -> Res<Vec<u8>> {
    let rest = url.strip_prefix("https://").ok_or("The address must start with https://")?;
    let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    if host.is_empty() || host.contains(['@', ':']) || headers.iter().any(|h| h.1.chars().any(char::is_control)) {
        return Err("That address or key can't be used".into());
    }
    let offline = |_| "No internet connection".to_string();
    unsafe {
        let session = made(WinHttpOpen(w!("Notch"), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0))?;
        WinHttpSetTimeouts(session.0, 8000, 8000, 10000, 20000).map_err(offline)?;
        let con = made(WinHttpConnect(session.0, &HSTRING::from(host), 443, 0))?;
        let path = if path.is_empty() { "/" } else { path };
        let req = made(WinHttpOpenRequest(con.0, &HSTRING::from(method), &HSTRING::from(path), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), WINHTTP_FLAG_SECURE))?;
        let never = if moves { WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP } else { WINHTTP_OPTION_REDIRECT_POLICY_NEVER }.to_ne_bytes();
        WinHttpSetOption(Some(req.0), WINHTTP_OPTION_REDIRECT_POLICY, Some(&never)).map_err(offline)?;
        let mut all: String = headers.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
        if body.is_some() {
            all += "Content-Type: application/json\r\n";
        }
        let all: Vec<u16> = all.encode_utf16().collect();
        let body = body.unwrap_or_default();
        let data = (!body.is_empty()).then_some(body.as_ptr().cast());
        let len = body.len() as u32;
        WinHttpSendRequest(req.0, (!all.is_empty()).then_some(&all[..]), data, len, len, 0).map_err(offline)?;
        WinHttpReceiveResponse(req.0, std::ptr::null_mut()).map_err(offline)?;
        let (mut status, mut n) = (0u32, 4u32);
        let what = WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER;
        WinHttpQueryHeaders(req.0, what, PCWSTR::null(), Some((&raw mut status).cast()), &mut n, std::ptr::null_mut()).map_err(offline)?;
        match status {
            200..=299 => {}
            300..=399 => return Err("That address has moved. Copy it again".into()),
            400 | 401 | 403 => return Err("The key wasn't accepted".into()),
            404 => return Err("Not found. Check the name or address".into()),
            429 => return Err("Asked too often. Try again later".into()),
            s => return Err(format!("The service has a problem ({s})")),
        }
        let mut out = vec![];
        loop {
            let (mut buf, mut got) = ([0u8; 16384], 0);
            WinHttpReadData(req.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut got).map_err(offline)?;
            if got == 0 {
                return Ok(out);
            }
            out.extend_from_slice(&buf[..got as usize]);
            if out.len() > 20 << 20 {
                return Err("The answer is too big".into());
            }
        }
    }
}

// ---- Keys, in Windows Credential Manager ----

fn target(s: Service) -> HSTRING {
    HSTRING::from(format!("Notch/{}", s.name()))
}
pub fn save(s: Service, values: &[String]) -> Res<()> {
    let mut blob = serde_json::to_vec(values).unwrap();
    let (name, user) = (target(s), HSTRING::from("Notch"));
    let c = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(name.as_ptr() as _),
        UserName: PWSTR(user.as_ptr() as _),
        LastWritten: FILETIME::default(),
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        ..Default::default()
    };
    unsafe { CredWriteW(&c, 0) }.map_err(|_| "Windows couldn't store the key".into())
}
pub fn saved(s: Service) -> Option<Vec<String>> {
    unsafe {
        let mut c = std::ptr::null_mut();
        CredReadW(&target(s), CRED_TYPE_GENERIC, None, &mut c).ok()?;
        let blob = std::slice::from_raw_parts((*c).CredentialBlob, (*c).CredentialBlobSize as usize);
        let v = serde_json::from_slice::<Vec<String>>(blob).ok();
        CredFree(c.cast());
        v.filter(|v| v.len() == s.fields().len())
    }
}
pub fn forget(s: Service) {
    unsafe {
        let _ = CredDeleteW(&target(s), CRED_TYPE_GENERIC, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readers() {
        let v = |s: &str| serde_json::from_str::<Value>(s).unwrap();
        assert_eq!(rates(&v(r#"{"date":"2026-12-23","rates":{"EUR":0.9}}"#)).unwrap().rates["EUR"], 0.9);
        assert_eq!(deepseek(&v(r#"{"balance_infos":[{"currency":"USD","total_balance":"18.42"}]}"#)).unwrap().big, "18.42 USD");
        let g = v(r#"{"data":{"viewer":{"login":"sam","contributionsCollection":{"contributionCalendar":{"totalContributions":1359,"weeks":[{"contributionDays":[{"contributionCount":2},{"contributionCount":5}]}]}}}}}"#);
        let c = github(&g, &v(r#"[{"subject":{"title":"Fix it"}}]"#)).unwrap();
        assert!(c.big == "5 today" && c.rows[0].1 == "7" && c.rows[1].1 == "1,359" && c.rows[3].0 == "Fix it");
        assert_eq!(github(&g, &Value::Null).unwrap().rows.len(), 2);
        let y = youtube(&v(r#"{"items":[{"snippet":{"title":"N"},"statistics":{"subscriberCount":"18400","viewCount":"2400000","videoCount":"96"}}]}"#)).unwrap();
        assert!(y.big == "18.4K" && y.rows[0].1 == "2.4M");
        assert!(youtube(&v(r#"{"pageInfo":{}}"#)).is_err());
        let p = v(r#"{"results":[{"metrics":[120,300,41],"dimensions":[]}]}"#);
        assert_eq!(plausible(&p, &p).unwrap().rows[1].1, "41%");
        assert_eq!(datafast(&v(r#"{"status":"success","data":[{"visitors":12,"sessions":15}]}"#)).unwrap().rows.len(), 1);
        assert_eq!(dub(&v(r#"{"clicks":7}"#), &v(r#"{"clicks":900}"#)).unwrap().big, "7");
        for f in [rates, deepseek, youtube, datafast] {
            assert!(f(&Value::Null).is_err() && f(&v(r#"{"error":"x"}"#)).is_err());
        }
    }

    #[test]
    fn limits() {
        let s = r#"{"five_hour":{"used_percentage":34.4,"resets_at":10000},"seven_day":{"used_percentage":58,"resets_at":400000}}"#;
        let c = claude(s, 1940).unwrap();
        assert!(c.big == "42% left" && c.bars[0].0 == "Session 34%" && c.bars[0].2 == "resets in 2h 14m" && c.bars[1].2 == "resets in 4d 14h");
        assert_eq!(claude(s, 20000).unwrap().bars[0].0, "Session 0%"); // that window is over
        assert!(claude("{}", 0).is_err());
        let l: Value = serde_json::from_str(r#"{"payload":{"rate_limits":{"primary":{"used_percent":1.0,"window_minutes":43200,"resets_at":90000},"secondary":null,"plan_type":"free"}}}"#).unwrap();
        let c = codex_limits(&l, 0).unwrap();
        assert!(c.big == "99% left" && c.sub == "Codex free" && c.bars[0].0 == "Monthly 1%");
    }

    #[test]
    fn mail_headers() {
        let h = "* 1 FETCH (BODY[HEADER.FIELDS (FROM SUBJECT)] {90}\r\nSubject: =?UTF-8?B?Y2Fmw6k=?=\r\n =?UTF-8?Q?_at_no=C3=B3n?=\r\nFrom: \"Sam B\" <sam@example.com>\r\n\r\n)\r\n";
        assert_eq!(header(h, "Subject"), "caf\u{E9} at no\u{F3}n");
        assert_eq!(sender(&header(h, "From")), "Sam B");
        assert_eq!(sender("<a@b.c>"), "a@b.c");
        assert_eq!(decode_words("=?broken"), "=?broken");
        assert_eq!(quoted("a\"b\\").unwrap(), "\"a\\\"b\\\\\"");
        assert!(quoted("x\r\na LOGOUT").is_err());
    }

    #[test]
    fn claude_settings_are_kept() {
        let dir = std::env::temp_dir().join(format!("notch-claude-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("settings.json");
        std::fs::write(&p, r#"{"theme":"dark","hooks":{"a":[1]}}"#).unwrap();
        connect_claude(&p, "C:\\My Apps\\Notch.exe").unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert!(v["theme"] == "dark" && v["hooks"]["a"][0] == 1);
        assert_eq!(v["statusLine"]["command"], "\"C:/My Apps/Notch.exe\" --claude-status");
        assert!(dir.join("settings.json.before-notch").exists());
        connect_claude(&p, "x").unwrap(); // already ours
        disconnect_claude(&p).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&std::fs::read_to_string(&p).unwrap()).unwrap(), json!({"theme": "dark", "hooks": {"a": [1]}}));
        std::fs::write(&p, r#"{"statusLine":{"command":"mine"}}"#).unwrap();
        assert!(connect_claude(&p, "x").is_err());
        disconnect_claude(&p).unwrap();
        assert!(std::fs::read_to_string(&p).unwrap().contains("mine"));
        std::fs::write(&p, "{ broken").unwrap();
        assert!(connect_claude(&p, "x").is_err() && std::fs::read_to_string(&p).unwrap() == "{ broken");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn tokens_count_once_and_continue() {
        let p = std::env::temp_dir().join(format!("notch-tokens-{}.jsonl", std::process::id()));
        let line = |id: &str, day: &str, out: u32| format!("{{\"timestamp\":\"{day}T10:00:00Z\",\"message\":{{\"id\":\"{id}\",\"usage\":{{\"input_tokens\":1,\"cache_creation_input_tokens\":10,\"cache_read_input_tokens\":500,\"output_tokens\":{out}}}}}}}\n");
        std::fs::write(&p, line("a", "2026-12-23", 5) + &line("a", "2026-12-23", 9) + &line("old", "2026-12-22", 9) + "{\"half").unwrap();
        let (mut at, mut seen) = (0, HashMap::new());
        count_tokens(&p, &mut at, "2026-12-23", &mut seen);
        assert_eq!((seen.len(), seen["a"]), (1, (20, 500)));
        let before = std::fs::read(&p).unwrap();
        std::fs::write(&p, [&before[..before.len() - 6], line("b", "2026-12-23", 1).as_bytes()].concat()).unwrap();
        count_tokens(&p, &mut at, "2026-12-23", &mut seen);
        assert_eq!(seen["b"], (12, 500));
        std::fs::remove_file(p).unwrap();
    }

    #[test]
    fn keys_are_stored_and_forgotten() {
        // Dub's slot, only if the user has nothing there.
        if saved(Dub).is_none() {
            save(Dub, &["not a real key".into()]).unwrap();
            assert_eq!(saved(Dub).unwrap(), ["not a real key"]);
            forget(Dub);
            assert!(saved(Dub).is_none());
        }
    }

    #[test]
    fn only_safe_addresses() {
        for u in ["http://example.com", "file:///c:/x", "https://", "https://a@b.com/", "https://host:99/"] {
            assert!(request("GET", u, &[], None).is_err(), "{u}");
        }
        assert!(request("GET", "https://example.com", &[("A", "x\r\nB: y".into())], None).is_err());
    }

    /// Really goes online, sending no keys. Run with NOTCH_ONLINE=1.
    #[test]
    fn live() {
        if std::env::var_os("NOTCH_ONLINE").is_none() {
            return;
        }
        println!("rates {:?}", fetch(Rates).map(|c| (c.sub, c.rates.len())));
        println!("codex {:?}", fetch(Codex));
        for _ in 0..2 {
            let t = std::time::Instant::now();
            println!("claude code {:?} in {:?}", fetch(ClaudeCode), t.elapsed());
        }
        assert_eq!(get("https://api.deepseek.com/user/balance", &[bearer("wrong")]).unwrap_err(), "The key wasn't accepted");
        if let Ok(t) = gh_token() {
            let q = json!({"query": "{viewer{login contributionsCollection{contributionCalendar{totalContributions weeks{contributionDays{contributionCount}}}}}}"});
            let v = post("https://api.github.com/graphql", &[bearer(&t)], &q).unwrap();
            println!("github {:?}", github(&v, &Value::Null).map(|c| (c.big, c.rows)));
        }
        println!("gmail {:?}", gmail("nobody@example.com", "wrong"));
    }
}
