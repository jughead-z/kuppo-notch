//! The handy tools: units, app search, recent files, storage, recycle bin, wallpaper and colours.
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::DwmFlush, Gdi::*},
        Storage::FileSystem::*,
        System::{Com::*, DataExchange::*, Memory::*},
        UI::{Shell::*, WindowsAndMessaging::*},
    },
    core::{HSTRING, PCWSTR, Result, w},
};

/// Names of a unit, how many of its base unit it is, and which kind of thing it measures.
const UNITS: [(&[&str], f64, u8); 34] = [
    (&["mm", "millimeter", "millimeters"], 0.001, 0),
    (&["cm", "centimeter", "centimeters"], 0.01, 0),
    (&["m", "meter", "meters", "metre", "metres"], 1., 0),
    (&["km", "kilometer", "kilometers"], 1000., 0),
    (&["in", "inch", "inches", "\""], 0.0254, 0),
    (&["ft", "foot", "feet", "'"], 0.3048, 0),
    (&["yd", "yard", "yards"], 0.9144, 0),
    (&["mi", "mile", "miles"], 1609.344, 0),
    (&["mg", "milligram", "milligrams"], 1e-6, 1),
    (&["g", "gram", "grams"], 0.001, 1),
    (&["kg", "kilo", "kilos", "kilogram", "kilograms"], 1., 1),
    (&["t", "tonne", "tonnes"], 1000., 1),
    (&["oz", "ounce", "ounces"], 0.028349523125, 1),
    (&["lb", "lbs", "pound", "pounds"], 0.45359237, 1),
    (&["ml", "milliliter", "milliliters"], 0.001, 2),
    (&["cl"], 0.01, 2),
    (&["l", "liter", "liters", "litre", "litres"], 1., 2),
    (&["cup", "cups"], 0.2365882365, 2),
    (&["pt", "pint", "pints"], 0.473176473, 2),
    (&["gal", "gallon", "gallons"], 3.785411784, 2),
    (&["s", "sec", "second", "seconds"], 1., 3),
    (&["min", "minute", "minutes"], 60., 3),
    (&["h", "hour", "hours"], 3600., 3),
    (&["day", "days"], 86400., 3),
    (&["week", "weeks"], 604800., 3),
    (&["kb"], 1e3, 4),
    (&["mb"], 1e6, 4),
    (&["gb"], 1e9, 4),
    (&["tb"], 1e12, 4),
    (&["kph", "km/h", "kmh"], 1. / 3.6, 5),
    (&["mph"], 0.44704, 5),
    (&["m/s"], 1., 5),
    (&["knot", "knots", "kn"], 0.514444444, 5),
    (&["b", "byte", "bytes"], 1., 4),
];

/// "10 km to miles" as (10, "km", "miles"). "in", "to", "as" and "=" all work.
fn question(s: &str) -> Option<(f64, String, String)> {
    let s = s.trim().to_lowercase().replace(',', ".");
    let end = s.find(|c: char| !c.is_ascii_digit() && c != '.' && c != '-').unwrap_or(s.len());
    let n: f64 = s[..end].parse().ok()?;
    let mut words: Vec<&str> = s[end..].split_whitespace().collect();
    // The word between the units only counts as one when there are three.
    if words.len() == 3 && matches!(words[1], "to" | "in" | "as" | "=") {
        words.remove(1);
    }
    let [from, to] = words[..] else { return None };
    Some((n, from.into(), to.into()))
}

/// Up to four decimals, without trailing zeros. Tiny results keep their first digits.
fn number(v: f64) -> String {
    if v != 0. && v.abs() < 0.001 {
        return format!("{v:.3e}");
    }
    let s = format!("{v:.4}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

pub fn convert(s: &str) -> Option<String> {
    let (n, from, to) = question(s)?;
    let degree = |u: &str| match u.trim_start_matches('\u{B0}') {
        "c" | "celsius" => Some('C'),
        "f" | "fahrenheit" => Some('F'),
        "k" | "kelvin" => Some('K'),
        _ => None,
    };
    if let (Some(a), Some(b)) = (degree(&from), degree(&to)) {
        let c = match a {
            'F' => (n - 32.) / 1.8,
            'K' => n - 273.15,
            _ => n,
        };
        let v = match b {
            'F' => c * 1.8 + 32.,
            'K' => c + 273.15,
            _ => c,
        };
        return Some(format!("{} {}{b}", number(v), if b == 'K' { "" } else { "\u{B0}" }));
    }
    let unit = |u: &str| UNITS.iter().find(|x| x.0.contains(&u));
    let (a, b) = (unit(&from)?, unit(&to)?);
    (a.2 == b.2).then(|| format!("{} {to}", number(n * a.1 / b.1)))
}

/// The answer to a sum such as "48 * 12" or "(2 + 3)^2 / 4". Nothing for text that isn't one.
pub fn sum(s: &str) -> Option<String> {
    /// Each level reads its own signs and leaves the tighter ones to the next.
    fn read(s: &mut &[char], level: u8, deep: u8) -> Option<f64> {
        if deep > 60 {
            return None;
        }
        if level == 2 {
            if let Some(('-', rest)) = s.split_first() {
                *s = rest;
                return Some(-read(s, 2, deep + 1)?);
            }
            let v = if let Some(('(', rest)) = s.split_first() {
                *s = rest;
                let v = read(s, 0, deep + 1)?;
                *s = s.strip_prefix(&[')'])?;
                v
            } else {
                let n = s.iter().take_while(|c| c.is_ascii_digit() || **c == '.').count();
                let v = s[..n].iter().collect::<String>().parse().ok()?;
                *s = &s[n..];
                v
            };
            if let Some(('^', rest)) = s.split_first() {
                *s = rest;
                return Some(f64::powf(v, read(s, 2, deep + 1)?));
            }
            return Some(v);
        }
        let mut v = read(s, level + 1, deep + 1)?;
        while let Some((c, rest)) = s.split_first() {
            if !(if level == 0 { ['+', '-'].contains(c) } else { ['*', '/', '%'].contains(c) }) {
                break;
            }
            *s = rest;
            let b = read(s, level + 1, deep + 1)?;
            v = match c {
                '+' => v + b,
                '-' => v - b,
                '*' => v * b,
                '/' => v / b,
                _ => v % b,
            };
        }
        Some(v)
    }
    let tidy = |c: char| match c {
        '\u{D7}' | 'x' | 'X' => '*',
        '\u{F7}' | ':' => '/',
        ',' => '.',
        c => c,
    };
    let all: Vec<char> = s.trim().trim_end_matches('=').chars().filter(|c| !c.is_whitespace()).map(tidy).collect();
    // A plain number, or something like a date or phone number typed as text, is not a question.
    if !all.iter().skip(1).any(|c| "+-*/%^".contains(*c)) {
        return None;
    }
    let mut left = &all[..];
    let v = read(&mut left, 0, 0)?;
    (left.is_empty() && v.is_finite()).then(|| number(v))
}

/// `rates` say how much of each currency one US dollar buys.
pub fn exchange(s: &str, rates: &BTreeMap<String, f64>) -> Option<String> {
    let (n, from, to) = question(s)?;
    let code = |u: &str| match u {
        "$" | "dollar" | "dollars" => "USD".into(),
        "\u{20AC}" | "euro" | "euros" => "EUR".into(),
        "\u{A3}" | "pounds" => "GBP".into(),
        u => u.to_uppercase(),
    };
    let rate = |c: &str| if c == "USD" { Some(1.) } else { rates.get(c).copied() };
    let (a, b) = (code(&from), code(&to));
    Some(format!("{:.2} {b}", n / rate(&a)? * rate(&b)?))
}

/// Something search can open: its name, and what to hand to Windows.
#[derive(Clone, PartialEq, Debug)]
pub struct Found {
    pub name: String,
    pub target: String,
}
const COMMANDS: [(&str, &str); 12] = [
    ("Settings", "ms-settings:"),
    ("Sound settings", "ms-settings:sound"),
    ("Display settings", "ms-settings:display"),
    ("Bluetooth settings", "ms-settings:bluetooth"),
    ("Wi-Fi settings", "ms-settings:network-wifi"),
    ("Windows Update", "ms-settings:windowsupdate"),
    ("Installed apps", "ms-settings:appsfeatures"),
    ("Task Manager", "taskmgr.exe"),
    ("Downloads", "shell:Downloads"),
    ("Documents", "shell:Personal"),
    ("Pictures", "shell:My Pictures"),
    ("Recycle Bin", "shell:RecycleBinFolder"),
];

/// Best matches first: names starting with the text, then words starting with it, then anywhere.
pub fn search(all: &[Found], text: &str, most: usize) -> Vec<Found> {
    let text = text.trim().to_lowercase();
    if text.is_empty() {
        return vec![];
    }
    let mut hits: Vec<_> = all
        .iter()
        .filter_map(|f| {
            let name = f.name.to_lowercase();
            let rank = if name.starts_with(&text) {
                0
            } else if name.split_whitespace().any(|w| w.starts_with(&text)) {
                1
            } else if name.contains(&text) {
                2
            } else {
                return None;
            };
            Some((rank, name.len(), f))
        })
        .collect();
    hits.sort_by_key(|h| (h.0, h.1));
    hits.into_iter().take(most).map(|h| h.2.clone()).collect()
}

/// Every app in the Start menu, store apps included, plus a few places in Windows.
/// Takes a moment, so call it away from the drawing thread.
pub fn apps() -> Vec<Found> {
    let mut all: Vec<_> = COMMANDS.iter().map(|c| Found { name: c.0.into(), target: c.1.into() }).collect();
    let list = || -> Result<Vec<Found>> {
        unsafe {
            let folder: IShellItem = SHCreateItemFromParsingName(w!("shell:AppsFolder"), None)?;
            let items: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
            let text = |i: &IShellItem, kind| -> Result<String> {
                let p = i.GetDisplayName(kind)?;
                let s = p.to_string().unwrap_or_default();
                CoTaskMemFree(Some(p.0.cast()));
                Ok(s)
            };
            let mut out = vec![];
            loop {
                let mut one = [None];
                let _ = items.Next(&mut one, None);
                let Some(i) = one[0].take() else { return Ok(out) };
                if let (Ok(name), Ok(id)) = (text(&i, SIGDN_NORMALDISPLAY), text(&i, SIGDN_PARENTRELATIVEPARSING)) {
                    out.push(Found { name, target: format!("shell:AppsFolder\\{id}") });
                }
            }
        }
    };
    all.extend(list().unwrap_or_default());
    all
}

/// The files opened last, newest first. Windows keeps a shortcut to each.
pub fn recent(most: usize) -> Vec<Found> {
    let dir = PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("Microsoft\\Windows\\Recent");
    let Ok(files) = std::fs::read_dir(dir) else { return vec![] };
    let mut all: Vec<_> = files
        .flatten()
        .filter_map(|f| {
            let path = f.path();
            let name = path.file_stem()?.to_string_lossy().to_string();
            // Folders and web pages are listed too; real files have an extension of their own.
            let web = ["http", "ms-"].iter().any(|w| name.starts_with(w));
            let file = !web && path.extension()? == "lnk" && Path::new(&name).extension().is_some();
            file.then_some((f.metadata().ok()?.modified().ok()?, name, path))
        })
        .collect();
    all.sort_by_key(|f| std::cmp::Reverse(f.0));
    all.into_iter().take(most).map(|f| Found { name: f.1, target: f.2.to_string_lossy().into() }).collect()
}

/// Each fixed drive's letter, free bytes and size.
pub fn drives() -> Vec<(char, u64, u64)> {
    let mask = unsafe { GetLogicalDrives() };
    ('A'..='Z')
        .enumerate()
        .filter(|(i, _)| mask >> i & 1 == 1)
        .filter_map(|(_, c)| {
            let root = HSTRING::from(format!("{c}:\\"));
            let (mut free, mut size) = (0, 0);
            unsafe {
                // 3 is a fixed drive; others may be empty or slow to answer.
                if GetDriveTypeW(&root) != 3 {
                    return None;
                }
                GetDiskFreeSpaceExW(&root, Some(&mut free), Some(&mut size), None).ok()?;
            }
            Some((c, free, size))
        })
        .collect()
}

/// How many things are in the recycle bin, and their size.
pub fn bin() -> (i64, i64) {
    let mut i = SHQUERYRBINFO { cbSize: size_of::<SHQUERYRBINFO>() as u32, ..Default::default() };
    match unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut i) } {
        Ok(()) => (i.i64NumItems, i.i64Size),
        Err(_) => (0, 0),
    }
}
/// Windows asks "are you sure" itself. It waits for the answer, so this runs on its own thread.
pub fn empty_bin() {
    std::thread::spawn(|| unsafe {
        let _ = SHEmptyRecycleBinW(None, PCWSTR::null(), 0);
    });
}

pub fn bytes(n: u64) -> String {
    match n as f64 {
        v if v >= 1e12 => format!("{:.1} TB", v / 1e12),
        v if v >= 1e9 => format!("{:.0} GB", v / 1e9),
        v if v >= 1e6 => format!("{:.0} MB", v / 1e6),
        v => format!("{:.0} KB", (v / 1e3).ceil()),
    }
}

pub fn wallpaper() -> Option<PathBuf> {
    let mut b = [0u16; 260];
    let out = Some(b.as_mut_ptr().cast());
    unsafe { SystemParametersInfoW(SPI_GETDESKWALLPAPER, b.len() as u32, out, Default::default()).ok()? }
    let end = b.iter().position(|c| *c == 0)?;
    (end > 0).then(|| PathBuf::from(String::from_utf16_lossy(&b[..end])))
}
pub fn set_wallpaper(p: &Path) {
    let p = HSTRING::from(p);
    let flags = SPIF_UPDATEINIFILE | SPIF_SENDCHANGE;
    unsafe {
        let _ = SystemParametersInfoW(SPI_SETDESKWALLPAPER, 0, Some(p.as_ptr() as _), flags);
    }
}
/// Pictures to choose from: beside the current wallpaper, in Pictures, and the ones Windows brings.
pub fn wallpapers() -> Vec<PathBuf> {
    let home = PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default());
    let mut dirs = vec![home.join("Pictures\\Wallpapers"), home.join("Pictures")];
    if let Some(d) = wallpaper().as_deref().and_then(Path::parent) {
        dirs.insert(0, d.into());
    }
    if let Ok(more) = std::fs::read_dir("C:\\Windows\\Web\\Wallpaper") {
        dirs.extend(more.flatten().map(|d| d.path()));
    }
    let picture = |p: &PathBuf| {
        p.extension().is_some_and(|e| ["jpg", "jpeg", "png", "bmp"].iter().any(|x| e.eq_ignore_ascii_case(x)))
    };
    let mut out: Vec<PathBuf> = vec![];
    for d in dirs {
        let mut here: Vec<_> = std::fs::read_dir(d).into_iter().flatten().flatten().map(|f| f.path()).filter(picture).collect();
        here.sort();
        for p in here {
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// The colour on screen at a point, as "#1A2B3C". Our own click window must be hidden first.
pub fn colour_at(p: POINT) -> Option<String> {
    unsafe {
        let _ = DwmFlush();
        let dc = GetDC(None);
        let c = GetPixel(dc, p.x, p.y).0;
        ReleaseDC(None, dc);
        (c != CLR_INVALID).then(|| format!("#{:02X}{:02X}{:02X}", c & 255, c >> 8 & 255, c >> 16 & 255))
    }
}

pub fn copy(s: &str) {
    let u: Vec<u16> = s.encode_utf16().chain([0]).collect();
    unsafe {
        if OpenClipboard(None).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(g) = GlobalAlloc(GMEM_MOVEABLE, u.len() * 2) {
            let p = GlobalLock(g) as *mut u16;
            if !p.is_null() {
                p.copy_from_nonoverlapping(u.as_ptr(), u.len());
                let _ = GlobalUnlock(g);
                let _ = SetClipboardData(13, Some(HANDLE(g.0))); // CF_UNICODETEXT
            }
        }
        let _ = CloseClipboard();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units() {
        for (q, a) in [
            ("10 km to miles", "6.2137 miles"),
            ("10km miles", "6.2137 miles"),
            ("5 ft in cm", "152.4 cm"),
            ("12 in in cm", "30.48 cm"),
            ("72 f to c", "22.2222 \u{B0}C"),
            ("-40 c = f", "-40 \u{B0}F"),
            ("0 c to k", "273.15 K"),
            ("2,5 kg to lb", "5.5116 lb"),
            ("1 gb to mb", "1000 mb"),
            ("100 kmh to mph", "62.1371 mph"),
            ("1 mg to t", "1.000e-9 t"),
        ] {
            assert_eq!(convert(q).as_deref(), Some(a), "{q}");
        }
        for q in ["", "km", "10 km", "10 km to kg", "x km to m", "10 to miles", "1.2.3 km to m"] {
            assert_eq!(convert(q), None, "{q}");
        }
    }

    #[test]
    fn sums() {
        for (q, a) in [("48*12", "576"), ("2 + 3 * 4", "14"), ("(2+3)^2 / 4 =", "6.25"), ("-3 + 5", "2"), ("10 / 4", "2.5"), ("2^3^2", "512"), ("7 % 4", "3"), ("1,5 x 2", "3"), ("10-4-3", "3"), ("2*-3", "-6")] {
            assert_eq!(sum(q).as_deref(), Some(a), "{q}");
        }
        for q in ["", "42", "-42", "1/0", "2+", "(2+3", "2+3)", "word-word", "x", "1.2.3+1", "7zip", "c++"] {
            assert_eq!(sum(q), None, "{q}");
        }
        assert_eq!(sum(&"(".repeat(5000)), None);
        assert_eq!(sum(&format!("{}1+1", "(".repeat(5000))), None);
    }

    #[test]
    fn money() {
        let rates = BTreeMap::from([("EUR".to_string(), 0.5), ("GBP".into(), 0.25)]);
        assert_eq!(exchange("100 usd to eur", &rates).unwrap(), "50.00 EUR");
        assert_eq!(exchange("10 eur gbp", &rates).unwrap(), "5.00 GBP");
        assert_eq!(exchange("10 \u{20AC} to $", &rates).unwrap(), "20.00 USD");
        assert_eq!(exchange("10 eur to xyz", &rates), None);
    }

    #[test]
    fn best_match_first() {
        let all = ["Visual Studio Code", "Discord", "Task Manager", "Discover", "Codex"].map(|n| Found { name: n.into(), target: n.into() });
        let names = |t: &str| search(&all, t, 3).into_iter().map(|f| f.name).collect::<Vec<_>>();
        assert_eq!(names("cod"), ["Codex", "Visual Studio Code"]);
        assert_eq!(names("disc"), ["Discord", "Discover"]);
        assert!(names(" ").is_empty() && names("zzz").is_empty());
    }

    /// Reads this PC, changes nothing.
    #[test]
    fn reads_windows() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let all = apps();
        println!("{} apps, {} wallpapers, {} recent, bin {:?}", all.len(), wallpapers().len(), recent(5).len(), bin());
        assert!(all.len() > COMMANDS.len() + 5 && !search(&all, "notepad", 3).is_empty());
        assert!(drives().iter().any(|d| d.0 == 'C' && d.1 > 0 && d.2 > d.1));
        assert!(colour_at(POINT { x: 5, y: 500 }).is_some_and(|c| c.len() == 7));
    }

    #[test]
    fn sizes() {
        assert_eq!([bytes(1), bytes(5_400_000), bytes(256_000_000_000), bytes(2_000_000_000_000)], ["1 KB", "5 MB", "256 GB", "2.0 TB"]);
    }
}
