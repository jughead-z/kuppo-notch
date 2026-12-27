//! The window shown on first start. Nothing looks at the screen or opens the microphone
//! until the boxes in it are ticked.
use crate::{
    Event, record,
    sound::{self, Device},
    system, voice,
};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::Receiver,
    },
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        Media::Audio::{Endpoints::IAudioMeterInformation, *},
        System::{Com::*, LibraryLoader::GetModuleHandleW},
        UI::{Controls::*, HiDpi::GetDpiForSystem, Input::KeyboardAndMouse::EnableWindow, WindowsAndMessaging::*},
    },
    core::{HSTRING, PCWSTR, Result, w},
};

static DONE: AtomicBool = AtomicBool::new(false);
const DONE_BUTTON: usize = 1; // IDOK, so Enter works too

extern "system" fn wndproc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_COMMAND if wp.0 & 0xffff == DONE_BUTTON => DONE.store(true, Ordering::Relaxed),
        WM_CLOSE => DONE.store(true, Ordering::Relaxed),
        WM_CTLCOLORSTATIC => return LRESULT(unsafe { GetStockObject(WHITE_BRUSH) }.0 as isize),
        _ => return unsafe { DefWindowProcW(h, m, wp, lp) },
    }
    LRESULT(0)
}

fn send(h: HWND, m: u32, w: usize, l: isize) -> isize {
    unsafe { SendMessageW(h, m, Some(WPARAM(w)), Some(LPARAM(l))).0 }
}
fn checked(h: HWND) -> bool {
    send(h, BM_GETCHECK, 0, 0) == 1
}
fn picked(h: HWND) -> usize {
    send(h, CB_GETCURSEL, 0, 0).max(0) as usize
}
fn add(h: HWND, s: &str) {
    send(h, CB_ADDSTRING, 0, HSTRING::from(s).as_ptr() as isize);
}
fn enable(h: HWND, on: bool) {
    unsafe {
        let _ = EnableWindow(h, on);
    }
}

fn meter(id: &str) -> Result<IAudioMeterInformation> {
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        devices.GetDevice(&HSTRING::from(id))?.Activate(CLSCTX_ALL, None)
    }
}

/// Asks what to turn on and which devices to use. `listen` switches the voice trigger,
/// whose findings arrive in `events`, so the phrase can be tried right here.
pub fn run(events: &Receiver<Event>, listen: &AtomicBool) -> Result<()> {
    unsafe {
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        InitCommonControlsEx(&INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_PROGRESS_CLASS | ICC_STANDARD_CLASSES,
        })
        .ok()?;
        let class = w!("NotchSetup");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: inst,
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIcon: LoadIconW(Some(inst), PCWSTR(1 as _)).unwrap_or_default(),
            hbrBackground: HBRUSH(GetStockObject(WHITE_BRUSH).0),
            ..Default::default()
        });
        let dpi = GetDpiForSystem() as i32;
        let px = |v: i32| v * dpi / 96;
        let style = WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
        let mut r = RECT { right: px(440), bottom: px(476), ..Default::default() };
        AdjustWindowRect(&mut r, style, false)?;
        let (ww, wh) = (r.right - r.left, r.bottom - r.top);
        let (x, y) = ((GetSystemMetrics(SM_CXSCREEN) - ww) / 2, (GetSystemMetrics(SM_CYSCREEN) - wh) / 2);
        let win = CreateWindowExW(Default::default(), class, w!("Set up Notch"), style, x, y, ww, wh, None, None, Some(inst), None)?;
        let face = w!("Segoe UI");
        let font = CreateFontW(-px(14), 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, Default::default(), Default::default(), CLEARTYPE_QUALITY, 0, face);
        let control = |class: PCWSTR, text: PCWSTR, style: u32, y: i32, h: i32, id: usize| -> Result<HWND> {
            let style = WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style);
            let (x, w) = if id == DONE_BUTTON { (320, 96) } else { (24, 392) };
            let id = Some(HMENU(id as _));
            let c = CreateWindowExW(Default::default(), class, text, style, px(x), px(y), px(w), px(h), Some(win), id, Some(inst), None)?;
            send(c, WM_SETFONT, font.0 as usize, 1);
            Ok(c)
        };
        let label = |text, y, h| control(w!("STATIC"), text, 0, y, h, 0);
        let check = |text, y| control(w!("BUTTON"), text, WS_TABSTOP.0 | BS_AUTOCHECKBOX as u32, y, 22, 0);
        let choice = |y| control(w!("COMBOBOX"), w!(""), WS_TABSTOP.0 | WS_VSCROLL.0 | CBS_DROPDOWNLIST as u32, y, 260, 0);

        let clips = check(w!("Turn on one-minute clips"), 20)?;
        label(w!("Keeps the last minute of your screen and its sound in memory. Saved only when you ask: press Ctrl+Alt+C."), 44, 40)?;
        label(w!("Sound in clips"), 90, 20)?;
        let sound_box = choice(112)?;
        add(sound_box, "Discord only (the people you're with)");
        add(sound_box, "Everything I hear (games, music, all apps)");
        send(sound_box, CB_SETCURSEL, record::everything() as usize, 0);
        let say = check(w!("Also save a clip when I say \u{201C}notch clip it\u{201D}"), 154)?;
        label(w!("Keeps your microphone open to hear the phrase. Your voice is never recorded or sent anywhere."), 178, 40)?;
        label(w!("Microphone (input)"), 230, 20)?;
        let mic_box = choice(252)?;
        let level = control(w!("msctls_progress32"), w!(""), PBS_SMOOTH, 288, 6, 0)?;
        let status = label(w!(""), 300, 40)?;
        label(w!("Headset or speakers (output), for the \u{201C}clip saved\u{201D} sound"), 350, 20)?;
        let out_box = choice(372)?;
        control(w!("BUTTON"), w!("Done"), WS_TABSTOP.0 | BS_DEFPUSHBUTTON as u32, 424, 32, DONE_BUTTON)?;

        let (mics, outs) = (voice::mics(), sound::devices(eRender));
        add(mic_box, "Automatic");
        add(out_box, "Windows default");
        add(out_box, "No sound");
        mics.iter().for_each(|d| add(mic_box, &d.name));
        outs.iter().for_each(|d| add(out_box, &d.name));
        let place = |list: &[Device], id: Option<String>| list.iter().position(|d| Some(&d.id) == id.as_ref());
        let (mut mic, mut out) = (place(&mics, voice::chosen()).map_or(0, |i| i + 1), match sound::chosen_output() {
            Some(s) if s == sound::NONE => 1,
            id => place(&outs, id).map_or(0, |i| i + 2),
        });
        send(mic_box, CB_SETCURSEL, mic, 0);
        send(out_box, CB_SETCURSEL, out, 0);

        let _ = ShowWindow(win, SW_SHOW);
        let _ = SetForegroundWindow(win);
        let mut ears: (String, Option<IAudioMeterInformation>) = Default::default();
        let (mut was, mut shown) = (None, String::new());
        let (mut heard, mut quiet) = (false, Instant::now());
        while !DONE.load(Ordering::Relaxed) {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if !IsDialogMessageW(win, &msg).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            let on = (checked(clips), checked(clips) && checked(say));
            if was != Some(on) {
                was = Some(on);
                enable(say, on.0);
                enable(mic_box, on.1);
                enable(out_box, on.0);
                enable(sound_box, on.0);
                (heard, quiet) = (false, Instant::now());
                listen.store(on.1, Ordering::Relaxed);
            }
            if picked(mic_box) != mic {
                mic = picked(mic_box);
                system::set_text_setting("Mic", mic.checked_sub(1).map_or("", |i| &mics[i].id));
                (heard, quiet) = (false, Instant::now());
            }
            if picked(out_box) != out {
                out = picked(out_box);
                let id = match out {
                    0 => "",
                    1 => sound::NONE,
                    i => &outs[i - 2].id,
                };
                system::set_text_setting("Output", id);
                sound::chime(); // lets them hear where it goes
            }
            for e in events.try_iter() {
                if matches!(e, Event::ClipIt) && on.1 {
                    heard = true;
                    sound::chime();
                }
            }

            // The bar follows the picked microphone, or the one "Automatic" settled on.
            let id = voice::chosen().or_else(|| system::text_setting("LastMic")).filter(|_| on.1).unwrap_or_default();
            if ears.0 != id {
                ears = (id.clone(), meter(&id).ok());
            }
            let peak = ears.1.as_ref().and_then(|m| m.GetPeakValue().ok()).unwrap_or(0.);
            if peak > voice::ALIVE {
                quiet = Instant::now();
            }
            send(level, PBM_SETPOS, (peak.sqrt() * 100.) as usize, 0);
            let text = if !on.1 {
                ""
            } else if heard {
                "Heard you. You're all set."
            } else if quiet.elapsed() > Duration::from_secs(if mic == 0 { 12 } else { 4 }) {
                "This microphone is silent. Is it muted? If not, try another one."
            } else {
                "Try it now: say \u{201C}notch clip it\u{201D}. The bar moves when the microphone hears you."
            };
            if shown != text {
                shown = text.into();
                let _ = SetWindowTextW(status, &HSTRING::from(text));
            }
            MsgWaitForMultipleObjects(None, false, 50, QS_ALLINPUT);
        }
        let (clips, say) = was.unwrap_or_default();
        listen.store(false, Ordering::Relaxed);
        system::set_setting("Clips", clips);
        record::set_everything(picked(sound_box) == 1);
        system::set_setting("Voice", say);
        system::set_text_setting("SetUp", "yes");
        DestroyWindow(win)?;
        let _ = DeleteObject(font.into());
        for _ in events.try_iter() {}
        Ok(())
    }
}
