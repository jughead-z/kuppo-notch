//! Listens for "notch clip it" with Windows' built-in offline speech engine.
//! Microphone sound goes straight into that engine and is never stored, sent or recorded.
//! The only thing that leaves this file is `Event::ClipIt`.
use crate::{
    Event, Tx,
    record::log,
    sound::{self, Device as Mic},
    system,
};
use std::{
    cell::Cell,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Media::{
            Audio::{Endpoints::IAudioMeterInformation, *},
            Speech::*,
        },
        System::{Com::*, Threading::WaitForSingleObject},
    },
    core::{HSTRING, IUnknown, Interface, PCWSTR, Result, w},
};

const TARGET: u32 = 1;
const NAME: u32 = 2;
const COMMAND: u32 = 3;
const DECOY: u32 = 4;
const CHATTER: u32 = 5;
/// The phrase, plus how it tends to come out with an accent or in a hurry.
const PHRASES: [PCWSTR; 6] = [
    w!("notch clip it"), w!("hey notch clip it"), w!("nosh clip it"), w!("notch clip eat"), w!("nosh clip eat"), w!("notch cleep it"),
];
/// With a pause in the middle the phrase arrives as these two halves.
const NAMES: [PCWSTR; 3] = [w!("notch"), w!("hey notch"), w!("nosh")];
const COMMANDS: [PCWSTR; 3] = [w!("clip it"), w!("clip eat"), w!("cleep it")];
/// Similar-sounding phrases compete with the real one, so they don't get mistaken for it.
const DECOYS: [PCWSTR; 23] = [
    w!("watch it"), w!("not yet"), w!("not it"), w!("keep it"), w!("skip it"), w!("quit it"), w!("don't quit it"),
    w!("not quit it"), w!("do not quit it"), w!("not equipped"), w!("not click it"), w!("click it"), w!("not that"),
    w!("much better"), w!("I got it"), w!("what is it"), w!("clip"), w!("flip it"),
    w!("top notch"), w!("notch click it"), w!("not cool"), w!("hit it"), w!("he hit it"),
];
/// In real use the phrase scores 0.9 and up; laughs and talk that slipped through scored around 0.6.
const STRICT: f32 = 0.8;
/// For voices and microphones that never score that high. Clips by mistake more often.
const RELAXED: f32 = 0.5;
/// The same for matches the engine itself doubts.
const RELAXED_DOUBTED: f32 = 0.65;

/// Whether the user picked the relaxed trigger. Strict unless they did.
pub fn relaxed() -> bool {
    #[cfg(test)]
    return std::env::var_os("NOTCH_RELAXED").is_some();
    #[cfg(not(test))]
    return system::text_setting("Trigger").as_deref() == Some("relaxed");
}
pub fn set_relaxed(on: bool) {
    system::set_text_setting("Trigger", if on { "relaxed" } else { "" });
}
/// Whether a match is clear enough to act on. `sure` is false when the engine itself rejected it.
fn clear(relaxed: bool, sure: bool, confidence: f32) -> bool {
    confidence >= if !relaxed { STRICT } else if sure { RELAXED } else { RELAXED_DOUBTED }
}
/// Ordinary talk. The phrase only counts when it is said by itself, not in the middle of this.
const COMMON: &str = "the be to of and a in that have it for not on with he as you do at this but his by from they we say her she \
    or an will my one all would there their what so up out if about who get which go me when make can like time \
    no just him know take people into year your good some could them see other than then now look only come its \
    over think also back after use two how our work first well way even new want because any these give day most \
    us is are was were been has had did does am got going gonna wanna yeah yes okay oh bro man dude guys let's \
    stop wait run push left right behind there's here where why shot shoot kill killed dead hit game play \
    playing team enemy win won lost lose nice great crazy funny ha haha oh my god please thanks sorry hello hey \
    bye watch match much catch touch batch such each reach teach which itch rich notches knock knocked lock \
    block rock clock top stop drop shop chop hop pop lip slip skip ship chip dip tip trip flip grip rip zip \
    click quick quit sit bit fit kit clips clipped clipping eat keep sleep cheap deep need read leave believe \
    car door house wall room side map gun ammo bullet reload heal health armor jump climb fall turn move open \
    close start finish begin again never always maybe really very too still last next every something anything \
    nothing everything someone everyone thing things music sound voice mic hear heard listen speak talk talking \
    tell told said call called big small little long short fast slow high low hot cold bad better best worse \
    worst same different easy hard ready done sure true false money buy sell pay food drink water tonight today \
    tomorrow yesterday morning night hour minute second one two three four five six seven eight nine ten eleven \
    twelve twenty hundred";
/// Longer matches are whole sentences squeezed into the phrase.
const MAX_SECONDS: f64 = 2.1;
/// Longest pause between the two halves.
const MAX_PAUSE: f64 = 1.2;

pub fn spawn(tx: Tx, on: Arc<AtomicBool>) {
    thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let (mut turn, mut problem) = (0, String::new());
        loop {
            if on.load(Ordering::Relaxed) {
                let list = candidates();
                if !list.is_empty() {
                    match from_microphone(&tx, &on, &list[turn % list.len()]) {
                        Ok(Ended::Silent) => {
                            system::set_text_setting("LastMic", "");
                            turn = 0;
                        }
                        Ok(Ended::Changed) => turn = 0,
                        Err(e) => {
                            let e = format!("{}: {e}", list[turn % list.len()].name);
                            if e != problem {
                                log(&e);
                                problem = e;
                            }
                            turn += 1;
                            thread::sleep(Duration::from_secs(2));
                        }
                    }
                }
            }
            thread::sleep(Duration::from_millis(500));
        }
    });
}

/// Every microphone Windows offers right now.
pub fn mics() -> Vec<Mic> {
    sound::devices(eCapture)
}

/// The microphone picked in the menu, if it's plugged in.
pub fn chosen() -> Option<String> {
    system::text_setting("Mic")
}

/// Microphones to try, best first. A picked one is the only candidate while it's plugged in.
fn candidates() -> Vec<Mic> {
    let mut all = mics();
    if let Some(m) = chosen().and_then(|id| all.iter().find(|m| m.id == id)) {
        return vec![m.clone()];
    }
    // The one that worked last time, or else whichever is loudest right now.
    let worked = system::text_setting("LastMic");
    if let Some(i) = all.iter().position(|m| worked.as_ref() == Some(&m.id)) {
        all.swap(0, i);
    } else {
        let mut levels: Vec<_> = loudness(&all).into_iter().zip(all).collect();
        levels.sort_by(|a, b| b.0.total_cmp(&a.0));
        all = levels.into_iter().map(|l| l.1).collect();
    }
    all
}

/// Peak level of each microphone over a few seconds. Only the level is read, never the sound.
fn loudness(mics: &[Mic]) -> Vec<f32> {
    let open = |m: &Mic| -> Result<(IAudioClient, IAudioMeterInformation)> {
        unsafe {
            let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let d = devices.GetDevice(&HSTRING::from(&m.id))?;
            // The meter only moves while something has the microphone open.
            let client: IAudioClient = d.Activate(CLSCTX_ALL, None)?;
            let format = client.GetMixFormat()?;
            let ready = client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 2_000_000, 0, format, None);
            CoTaskMemFree(Some(format.cast()));
            ready?;
            client.Start()?;
            Ok((client, d.Activate(CLSCTX_ALL, None)?))
        }
    };
    let open: Vec<_> = mics.iter().map(|m| open(m).ok()).collect();
    let mut peaks = vec![0f32; mics.len()];
    // The first moment can carry a click from switching on.
    thread::sleep(Duration::from_millis(500));
    for _ in 0..200 {
        thread::sleep(Duration::from_millis(20));
        for (peak, o) in peaks.iter_mut().zip(&open) {
            if let Some((_, meter)) = o {
                *peak = peak.max(unsafe { meter.GetPeakValue() }.unwrap_or(0.));
            }
        }
    }
    peaks
}

enum Ended {
    /// Nothing at all came from this microphone; try another.
    Silent,
    /// Turned off, unplugged, or a different one was picked.
    Changed,
}
const SAPI_MICS: &str = r"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Speech\AudioInput\TokenEnums\MMAudioIn\";
/// Peak level that counts as a working microphone; muted and virtual ones sit at exactly zero.
pub const ALIVE: f32 = 0.002;

fn from_microphone(tx: &Tx, on: &AtomicBool, mic: &Mic) -> Result<Ended> {
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let meter: IAudioMeterInformation = devices.GetDevice(&HSTRING::from(&mic.id))?.Activate(CLSCTX_ALL, None)?;
        // SAPI lists microphones by the same ids as the rest of Windows.
        let input: ISpObjectToken = CoCreateInstance(&SpObjectToken, None, CLSCTX_ALL)?;
        input.SetId(PCWSTR::null(), &HSTRING::from(format!("{SAPI_MICS}{}", mic.id)), false)?;
        let ear = Ear::new(&input.cast()?)?;
        let (mut checked, mut last) = (Instant::now(), None::<Instant>);
        let (picked, mut alive) = (chosen(), false);
        while on.load(Ordering::Relaxed) {
            if chosen() != picked {
                break;
            }
            if !alive && meter.GetPeakValue()? > ALIVE {
                alive = true;
                log(&format!("listening on {}", mic.name));
                system::set_text_setting("LastMic", &mic.id);
            }
            for h in ear.heard(200)? {
                let (confidence, how) = match h {
                    Heard::Phrase(c, how) => (c, how),
                    Heard::Near(what) => {
                        log(&format!("near miss: {what}"));
                        continue;
                    }
                    Heard::End => continue,
                };
                log(&format!("heard \"notch clip it\", {:.0}% sure, {how}", confidence * 100.));
                if last.is_none_or(|t| t.elapsed() > Duration::from_secs(3)) {
                    last = Some(Instant::now());
                    tx.send(Event::ClipIt);
                }
            }
            if checked.elapsed() > Duration::from_secs(6) {
                checked = Instant::now();
                if !mics().contains(mic) {
                    break;
                }
                if !alive && picked.is_none() {
                    return Ok(Ended::Silent);
                }
            }
        }
        Ok(Ended::Changed)
    }
}

enum Heard {
    /// The phrase, with how sure the engine is and how it was said.
    Phrase(f32, &'static str),
    /// Part of the phrase, or a doubtful match. Never any other speech.
    Near(String),
    End,
}

struct Ear {
    ctx: ISpRecoContext,
    _grammar: ISpRecoGrammar,
    _engine: ISpRecognizer,
    /// When a lone "notch" ended, in seconds of sound, and how sure that was.
    name: Cell<Option<(f64, f32)>>,
}

impl Ear {
    fn new(input: &IUnknown) -> Result<Self> {
        unsafe {
            let engine: ISpRecognizer = CoCreateInstance(&SpInprocRecognizer, None, CLSCTX_ALL)?;
            // Test aid: compare speech engines by their registry id.
            #[cfg(test)]
            if let Ok(id) = std::env::var("NOTCH_ENGINE") {
                let token: ISpObjectToken = CoCreateInstance(&SpObjectToken, None, CLSCTX_ALL)?;
                token.SetId(PCWSTR::null(), &HSTRING::from(id), false)?;
                engine.SetRecognizer(&token)?;
            }
            engine.SetInput(input, true)?;
            let ctx = engine.CreateRecoContext()?;
            ctx.SetNotifyWin32Event()?;
            // The two extra bits are SAPI's required check flags.
            let interest = 1u64 << SPEI_RECOGNITION.0 | 1 << SPEI_FALSE_RECOGNITION.0 | 1 << SPEI_END_SR_STREAM.0 | 1 << 30 | 1 << 33;
            ctx.SetInterest(interest, interest)?;
            let grammar = ctx.CreateGrammar(1)?;
            let flags = (SPRAF_TopLevel.0 | SPRAF_Active.0) as u32;
            let rule = |id: u32, name: PCWSTR, phrases: &[PCWSTR]| -> Result<()> {
                let mut start = SPSTATEHANDLE::default();
                grammar.GetRule(name, id, flags, true, &mut start)?;
                for &p in phrases {
                    grammar.AddWordTransition(start, SPSTATEHANDLE::default(), p, w!(" "), SPWT_LEXICAL, 1., std::ptr::null())?;
                }
                Ok(())
            };
            rule(TARGET, w!("target"), &PHRASES)?;
            rule(NAME, w!("name"), &NAMES)?;
            rule(COMMAND, w!("command"), &COMMANDS)?;
            rule(DECOY, w!("decoys"), &DECOYS)?;
            // Any run of common words. Without it, the engine squeezes everything it hears into the phrases above.
            let (mut start, mut again) = (SPSTATEHANDLE::default(), SPSTATEHANDLE::default());
            grammar.GetRule(w!("chatter"), CHATTER, flags, true, &mut start)?;
            grammar.CreateNewState(start, &mut again)?;
            for word in COMMON.split_whitespace() {
                let word = HSTRING::from(word);
                for from in [start, again] {
                    for to in [again, SPSTATEHANDLE::default()] {
                        grammar.AddWordTransition(from, to, &word, w!(" "), SPWT_LEXICAL, 1., std::ptr::null())?;
                    }
                }
            }
            grammar.Commit(0)?;
            grammar.SetRuleState(PCWSTR::null(), std::ptr::null_mut(), SPRS_ACTIVE)?;
            Ok(Self { ctx, _grammar: grammar, _engine: engine, name: Cell::new(None) })
        }
    }

    fn heard(&self, wait_ms: u32) -> Result<Vec<Heard>> {
        let mut out = vec![];
        unsafe {
            WaitForSingleObject(self.ctx.GetNotifyEventHandle(), wait_ms);
            loop {
                let (mut e, mut n) = (SPEVENT::default(), 0);
                self.ctx.GetEvents(1, &mut e, &mut n)?;
                if n == 0 {
                    return Ok(out);
                }
                let bits = e._bitfield as u32;
                let (id, holds) = (bits & 0xffff, bits >> 16);
                // Events that carry an object hand over its reference; `obj` releases it.
                let obj = (holds == SPET_LPARAM_IS_OBJECT.0 as u32 && e.lParam.0 != 0).then(|| IUnknown::from_raw(e.lParam.0 as _));
                if id == SPEI_END_SR_STREAM.0 as u32 {
                    out.push(Heard::End);
                } else if let Some(o) = obj {
                    let result = o.cast::<ISpRecoResult>()?;
                    let p = result.GetPhrase()?;
                    if !p.is_null() {
                        let rule = (*p).Base.Rule;
                        let mut t = SPRECORESULTTIMES::default();
                        result.GetResultTimes(&mut t)?;
                        let (start, seconds) = (t.ullStart as f64 / 1e7, t.ullLength as f64 / 1e7);
                        let sure = id == SPEI_RECOGNITION.0 as u32;
                        #[cfg(test)]
                        {
                            let mut text = windows::core::PWSTR::null();
                            result.GetText(SPPR_ALL_ELEMENTS.0 as u32, SPPR_ALL_ELEMENTS.0 as u32, true, &mut text, None)?;
                            if rule.ulId != CHATTER { println!("    sure {sure} rule {} {:.2} {seconds:.2}s {}", rule.ulId, rule.SREngineConfidence, if text.is_null() { String::new() } else { text.to_string().unwrap_or_default() }); }
                            CoTaskMemFree(Some(text.0.cast()));
                        }
                        out.extend(self.judge(rule.ulId, rule.SREngineConfidence, start, seconds, sure));
                        CoTaskMemFree(Some(p.cast()));
                    }
                }
            }
        }
    }
}

impl Ear {
    /// Decides what one match means. `sure` is false when the engine itself rejected it.
    fn judge(&self, rule: u32, confidence: f32, start: f64, seconds: f64, sure: bool) -> Option<Heard> {
        let name = self.name.take();
        let percent = confidence * 100.;
        let relaxed = relaxed();
        match rule {
            TARGET if clear(relaxed, sure, confidence) && seconds <= MAX_SECONDS => Some(Heard::Phrase(confidence, "in one go")),
            TARGET => Some(Heard::Near(format!("whole phrase, {percent:.0}% sure, {seconds:.1} s"))),
            NAME => {
                if sure {
                    self.name.set(Some((start + seconds, confidence)));
                }
                Some(Heard::Near(format!("only \"notch\", {percent:.0}% sure")))
            }
            COMMAND => match name {
                // Both halves have to be clear: talk is full of things that sound a little like one of them.
                // When relaxed, a doubtful "clip it" will do after a clear "notch".
                Some((end, c)) if start - end <= MAX_PAUSE => {
                    let c = confidence.min(c);
                    Some(if clear(relaxed, true, c) { Heard::Phrase(c, "in two halves") } else { Heard::Near(format!("two halves, {:.0}% sure", c * 100.)) })
                }
                _ => Some(Heard::Near(format!("only \"clip it\", {percent:.0}% sure"))),
            },
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strictness() {
        // Real use: 0.91 and up was the phrase, 0.63 was a laugh.
        for (relaxed, sure, confidence, clip) in [
            (false, true, 0.91, true), (false, true, 0.63, false), (false, false, 0.7, false),
            (true, true, 0.63, true), (true, true, 0.45, false), (true, false, 0.6, false), (true, false, 0.7, true),
        ] {
            assert_eq!(clear(relaxed, sure, confidence), clip, "{relaxed} {sure} {confidence}");
        }
    }

    /// Feeds every .wav in NOTCH_WAVS to the recogniser. Files named `yes*` must trigger, `no*` must not;
    /// `known*` are near misses that are only reported (a clear "flip it" can still trigger).
    #[test]
    fn recognises_the_phrase() {
        let Ok(dir) = std::env::var("NOTCH_WAVS") else { return };
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let mut wrong = vec![];
        for f in std::fs::read_dir(dir).unwrap().flatten().filter(|f| f.path().extension().is_some_and(|e| e == "wav")) {
            let name = f.file_name().to_string_lossy().into_owned();
            let ear = unsafe {
                let s: ISpStream = CoCreateInstance(&SpStream, None, CLSCTX_ALL).unwrap();
                let path = HSTRING::from(f.path().as_path());
                s.BindToFile(&path, SPFM_OPEN_READONLY, None, None, 0).unwrap();
                Ear::new(&s.cast().unwrap()).unwrap()
            };
            let (t, mut end, mut best) = (Instant::now(), false, 0f32);
            while !end && t.elapsed() < Duration::from_secs(20) {
                for h in ear.heard(200).unwrap() {
                    match h {
                        Heard::Phrase(confidence, _) => best = best.max(confidence),
                        Heard::Near(_) => {}
                        Heard::End => end = true,
                    }
                }
            }
            println!("{name}: best {best:.2}, finished {end}");
            if !name.starts_with("known") && (best > 0.) != name.starts_with("yes") {
                wrong.push(name);
            }
        }
        assert!(wrong.is_empty(), "wrong: {wrong:?}");
    }
}
