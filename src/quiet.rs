//! Keeps Windows' own notifications silent while Notch shows them, with Windows' own switch for that:
//! Focus assist, "alarms only". They still go to Windows' list, just without a pop-up or a sound.
//! What was chosen before is saved first, so it comes back after a crash or a power cut as well.
use crate::system;
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};
use windows::{
    Win32::{Foundation::E_FAIL, System::Com::*},
    core::{GUID, HRESULT, HSTRING, IUnknown, PCWSTR, PWSTR, Result, interface},
};

const SETTINGS: GUID = GUID::from_u128(0xf53321fa_34f8_4b7f_b9a3_361877cb94cf);
/// Not described by Microsoft, but the same in Windows 10 and 11. Without it, pop-ups are put away one by one.
#[interface("6bff4732-81ec-4ffb-ae67-b6c1bc29631f")]
unsafe trait IQuietHoursSettings: IUnknown {
    fn selected(&self, id: *mut PWSTR) -> HRESULT;
    fn select(&self, id: PCWSTR) -> HRESULT;
}

const ALARMS: &str = "Microsoft.QuietHoursProfile.AlarmsOnly";
const BEFORE: &str = "QuietBefore";

fn settings() -> Result<IQuietHoursSettings> {
    unsafe { CoCreateInstance(&SETTINGS, None, CLSCTX_LOCAL_SERVER) }
}
fn selected(s: &IQuietHoursSettings) -> Result<String> {
    unsafe {
        let mut p = PWSTR::null();
        s.selected(&mut p).ok()?;
        let id = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0.cast()));
        Ok(id)
    }
}
fn select(s: &IQuietHoursSettings, id: &str) -> Result<()> {
    // Of two changes close together, Windows may let the older one win a moment later, so this one is
    // done only when it has lasted.
    for _ in 0..5 {
        unsafe { s.select(PCWSTR(HSTRING::from(id).as_ptr())).ok()? };
        let start = Instant::now();
        while selected(s)? == id {
            if start.elapsed() > Duration::from_millis(300) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    Err(E_FAIL.into())
}

/// One change at a time; true once Notch is ending, so that nothing is silenced after that.
static ENDED: Mutex<bool> = Mutex::new(false);

/// Silences Windows. Someone who had it that way already keeps it that way afterwards.
pub fn hush() -> Result<()> {
    let ended = ENDED.lock().unwrap_or_else(|e| e.into_inner());
    if *ended {
        return Ok(());
    }
    let s = settings()?;
    let now = selected(&s)?;
    if now != ALARMS {
        system::set_text_setting(BEFORE, &now);
        select(&s, ALARMS)?;
    }
    Ok(())
}
/// Everything as it was, unless something else was chosen since.
pub fn give_back() {
    let Some(before) = system::text_setting(BEFORE) else { return };
    let back = || -> Result<()> {
        let s = settings()?;
        if selected(&s)? == ALARMS { select(&s, &before) } else { Ok(()) }
    };
    // Kept when it didn't work, for the next try.
    if back().is_ok() {
        system::set_text_setting(BEFORE, "");
    }
}

/// For the very end. On a thread of its own, because Windows allows no such calls while it says goodbye.
pub fn end() {
    let _ = std::thread::spawn(|| {
        *ENDED.lock().unwrap_or_else(|e| e.into_inner()) = true;
        system::use_com();
        give_back();
    })
    .join();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The other half of `comes_back_after_a_kill`: silences Windows and stays until it is killed.
    #[test]
    fn holds() {
        if std::env::var_os("NOTCH_HOLD").is_some() {
            system::use_com();
            hush().unwrap();
            std::thread::sleep(Duration::from_secs(30));
        }
    }
    /// What the guard does, for a process that ends without a word. Run with NOTCH_QUIET=1 and one thread.
    #[test]
    fn comes_back_after_a_kill() {
        if std::env::var_os("NOTCH_QUIET").is_none() {
            return;
        }
        system::use_com();
        assert!(system::text_setting(BEFORE).is_none(), "in use by the real one");
        let now = || selected(&settings().unwrap()).unwrap();
        let was = now();
        let mut other = std::process::Command::new(std::env::current_exe().unwrap()).arg("quiet::tests::holds").env("NOTCH_HOLD", "1").spawn().unwrap();
        let start = Instant::now();
        while now() != ALARMS && start.elapsed().as_secs() < 10 {
            std::thread::sleep(Duration::from_millis(50));
        }
        let quiet = now();
        let pid = other.id();
        let guard = std::thread::spawn(move || {
            system::use_com();
            crate::taskbar::wait_for(pid);
            give_back();
        });
        other.kill().unwrap();
        other.wait().unwrap();
        guard.join().unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        println!("before {was}, held {quiet}, after the kill {}", now());
        assert!(quiet == ALARMS && now() == was && system::text_setting(BEFORE).is_none());
    }

    /// Changes this PC's Focus assist for a moment. Run with NOTCH_QUIET=1.
    #[test]
    fn there_and_back() {
        if std::env::var_os("NOTCH_QUIET").is_none() {
            return;
        }
        system::use_com();
        assert!(system::text_setting(BEFORE).is_none(), "in use by the real one");
        let was = selected(&settings().unwrap()).unwrap();
        hush().unwrap();
        let quiet = selected(&settings().unwrap()).unwrap();
        hush().unwrap();
        give_back();
        std::thread::sleep(Duration::from_millis(1500));
        let after = selected(&settings().unwrap()).unwrap();
        println!("before {was}, quiet {quiet}, after {after}");
        assert!(quiet == ALARMS && after == was && system::text_setting(BEFORE).is_none());
    }
}
