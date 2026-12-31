//! What a message is good for, found in its words: a code to copy, or a meeting to join.
//! Anyone can write a message, so only links of known meeting services count.

/// The code to sign in with, when the text says that it holds one.
pub fn code(text: &str) -> Option<String> {
    const SAYS: [&str; 16] = ["code", "otp", "passcode", "pin", "2fa", "verification", "verify", "código", "codigo", "codice", "kode", "vérification", "رمز", "كود", "验证码", "код"];
    // These have the word in them as well, and numbers that are of no use here.
    const NOT: [&str; 14] = ["promo", "discount", "coupon", "voucher", "zip", "postal", "postcode", "error", "area", "status", "exit", "source", "tracking", "review"];
    let low = text.to_lowercase();
    let words: Vec<&str> = low.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    // Chinese runs its words together.
    let says = words.iter().any(|w| SAYS.contains(w)) || low.contains("验证码") || low.contains("one-time");
    if !says || words.iter().any(|w| NOT.contains(w)) {
        return None;
    }
    let trim = |c: char| ".,:;!?*\u{3002}\u{FF0C}\u{FF1A}".contains(c);
    let parts: Vec<&str> = text.split(|c: char| c.is_whitespace() || "()[]<>\"\u{201C}\u{201D}'".contains(c)).map(|p| p.trim_matches(trim)).filter(|p| !p.is_empty()).collect();
    let digits = |s: &str, n: std::ops::RangeInclusive<usize>| n.contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    let mut found: Vec<String> = vec![];
    let mut i = 0;
    while i < parts.len() {
        let p = parts[i];
        // "123 456", but not three groups or more, as in a phone number.
        let group = parts[i..].iter().take_while(|p| digits(p, 3..=3)).count();
        if group >= 2 {
            if group == 2 {
                found.push(format!("{p}{}", parts[i + 1]));
            }
            i += group;
            continue;
        }
        i += 1;
        // "G-123456" is typed without the letter; "123-456" without the line.
        let bare = p.strip_prefix("G-").unwrap_or(p);
        let joined = bare.split_once('-').filter(|(a, b)| digits(a, 3..=4) && a.len() == b.len() && digits(b, 3..=4)).map(|(a, b)| format!("{a}{b}"));
        let mixed = (5..=8).contains(&bare.len()) && bare.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()) && bare.bytes().any(|b| b.is_ascii_digit()) && bare.bytes().any(|b| b.is_ascii_uppercase());
        if digits(bare, 4..=8) || mixed {
            found.push(bare.into());
        } else {
            found.extend(joined);
        }
    }
    // "验证码123456" has no space to split at.
    if found.is_empty() && low.contains("验证码") {
        found.extend(text.split(|c: char| !c.is_ascii_digit()).filter(|s| digits(s, 4..=8)).map(String::from));
    }
    // A year next to a real code is no code; with two that could be one, better none.
    if found.len() > 1 {
        found.retain(|f| !(f.len() == 4 && (f.starts_with("19") || f.starts_with("20"))));
    }
    found.dedup();
    (found.len() == 1).then(|| found.remove(0))
}

/// The first link to a video meeting in some text.
pub fn meeting(text: &str) -> Option<String> {
    links(text).find(|l| is_meeting(l)).map(String::from)
}
/// The text without its links.
pub fn without_links(text: &str) -> String {
    let mut out = text.to_string();
    for l in links(text) {
        out = out.replace(l, "");
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ").trim_end_matches([' ', '-', ':', '|', '\u{B7}']).into()
}
fn links(text: &str) -> impl Iterator<Item = &str> {
    text.match_indices("https://").map(|(i, _)| {
        let l = &text[i..];
        // A calendar file writes a new line as "\n".
        let end = l.find(|c: char| c.is_whitespace() || c.is_control() || "\"'<>\\,;)]}".contains(c)).unwrap_or(l.len());
        l[..end].trim_end_matches(['.', '!', '?'])
    })
}
fn is_meeting(link: &str) -> bool {
    let Some(rest) = link.strip_prefix("https://") else { return false };
    let (host, path) = rest.find(['/', '?', '#']).map_or((rest, ""), |i| rest.split_at(i));
    // "https://zoom.us@example.com" goes to example.com, and has no place here.
    if host.is_empty() || !host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-') || link.len() > 1500 {
        return false;
    }
    let host = host.to_ascii_lowercase();
    let on = |site: &str| host == site || host.strip_suffix(site).is_some_and(|h| h.ends_with('.'));
    let long = path.len() > 4;
    match () {
        _ if host == "meet.google.com" || host == "meet.jit.si" || host == "whereby.com" => long,
        _ if on("zoom.us") => ["/j/", "/my/", "/w/", "/s/"].iter().any(|p| path.starts_with(p)),
        _ if host == "teams.microsoft.com" || host == "teams.live.com" => path.starts_with("/l/meetup-join/") || path.starts_with("/meet/"),
        _ if on("webex.com") => path.contains("/meet/") || path.contains("/j.php") || path.contains("/join/"),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_codes() {
        for (text, want) in [
            ("Your verification code is 482913", "482913"),
            ("482 913 is your login code. Don't share it.", "482913"),
            ("G-482913 is your Google verification code.", "482913"),
            ("Use code 123-456 to sign in", "123456"),
            ("Votre code de vérification : 5521", "5521"),
            ("Steam Guard code: 7KQ2M", "7KQ2M"),
            ("【App】验证码123456，5分钟内有效", "123456"),
            ("رمز التحقق 904417", "904417"),
            ("Your code is 482913. \u{A9} 2026", "482913"),
        ] {
            assert_eq!(code(text).as_deref(), Some(want), "{text}");
        }
    }

    #[test]
    fn leaves_other_numbers_alone() {
        for text in ["See you at 1830", "Order 482913 has shipped", "Promo code SAVE20 ends today", "Error code 50012", "Your zip code 90210", "The code is 482913 or 482914", "Call 555 123 456 for a code", "Your code is ready", "The code is a mess", ""] {
            assert_eq!(code(text), None, "{text}");
        }
    }

    #[test]
    fn finds_meetings() {
        for l in ["https://meet.google.com/abc-defg-hij", "https://us02web.zoom.us/j/8123?pwd=a.1", "https://teams.microsoft.com/l/meetup-join/19%3ameeting_x/0?context=%7b%7d", "https://teams.live.com/meet/9312?p=x", "https://acme.webex.com/meet/sam"] {
            assert_eq!(meeting(&format!("Join here: {l}.\\nBye")).as_deref(), Some(l));
        }
        assert_eq!(without_links("Standup - https://meet.google.com/abc-defg-hij"), "Standup");
        assert_eq!(without_links("Dinner with Sam"), "Dinner with Sam");
    }

    #[test]
    fn trusts_no_lookalikes() {
        for l in ["http://zoom.us/j/1", "https://zoom.us.example.com/j/1", "https://zoom.us@example.com/j/1", "https://evilzoom.us/j/1", "https://example.com/?u=zoom.us/j/1", "https://zoom.us/download", "https://meet.google.com", "https://teams.microsoft.com/l/app/x"] {
            assert_eq!(meeting(l), None, "{l}");
        }
    }
}
