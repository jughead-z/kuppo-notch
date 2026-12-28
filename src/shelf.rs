//! Things Kuppo holds for the user: files, links and text, dragged onto the notch and out of it again.
//! Files stay where they are; the shelf only remembers their place.
use crate::{Input, push_from, record, tools};
use serde::{Deserialize, Serialize};
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};
use windows::{
    Win32::{
        Foundation::*,
        System::{Com::*, Memory::*, Ole::*, SystemServices::MODIFIERKEYS_FLAGS},
        UI::Shell::{Common::ITEMIDLIST, *},
    },
    core::{HSTRING, Ref, Result, implement},
};

const TEXT: u16 = 13;
const FILES: u16 = 15;
/// More than this is no shelf any more.
pub const MOST: usize = 30;
const LONGEST: usize = 100_000;

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub enum Thing {
    File(String),
    Text(String),
}
impl Thing {
    pub fn is_link(&self) -> bool {
        matches!(self, Self::Text(t) if (t.starts_with("https://") || t.starts_with("http://")) && !t.contains(char::is_whitespace))
    }
    pub fn name(&self) -> String {
        match self {
            Self::File(p) => Path::new(p).file_name().map_or(p.clone(), |n| n.to_string_lossy().into()),
            Self::Text(t) => t.split_whitespace().take(40).collect::<Vec<_>>().join(" ").chars().take(120).collect(),
        }
    }
    pub fn glyph(&self) -> &'static str {
        match self {
            Self::File(_) => "\u{E8A5}",
            _ if self.is_link() => "\u{E71B}",
            Self::Text(_) => "\u{E8D2}",
        }
    }
    /// What kind of thing it is; nothing when a file is no longer there.
    pub fn about(&self) -> Option<String> {
        match self {
            Self::File(p) => {
                let m = std::fs::metadata(p).ok()?;
                Some(if m.is_dir() { "Folder".into() } else { tools::bytes(m.len()) })
            }
            _ if self.is_link() => Some("Link".into()),
            Self::Text(_) => Some("Text".into()),
        }
    }
}

/// Puts new things in front, each only once. Says how many there was room for.
pub fn add(all: &mut Vec<Thing>, new: Vec<Thing>) -> usize {
    let mut n = 0;
    for t in new.into_iter().rev() {
        if let Some(i) = all.iter().position(|a| *a == t) {
            all.remove(i);
        } else if all.len() >= MOST {
            continue;
        }
        all.insert(0, t);
        n += 1;
    }
    n
}

// ---- Dragged in ----

/// Our own things on their way out are not news.
static LEAVING: AtomicBool = AtomicBool::new(false);

fn format(kind: u16) -> FORMATETC {
    FORMATETC { cfFormat: kind, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0 as u32, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 }
}
fn read(d: &IDataObject) -> Vec<Thing> {
    unsafe {
        if let Ok(mut m) = d.GetData(&format(FILES)) {
            let drop = HDROP(m.u.hGlobal.0);
            let n = DragQueryFileW(drop, u32::MAX, None).min(500);
            let all = (0..n).map(|i| {
                let mut b = vec![0u16; DragQueryFileW(drop, i, None) as usize + 1];
                let n = DragQueryFileW(drop, i, Some(&mut b)) as usize;
                Thing::File(String::from_utf16_lossy(&b[..n]))
            });
            let all = all.collect();
            ReleaseStgMedium(&mut m);
            return all;
        }
        let Ok(mut m) = d.GetData(&format(TEXT)) else { return vec![] };
        let g = m.u.hGlobal;
        let p = GlobalLock(g) as *const u16;
        let text = if p.is_null() {
            String::new()
        } else {
            let most = (GlobalSize(g) / 2).min(LONGEST);
            let n = (0..most).take_while(|i| *p.add(*i) != 0).count();
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
            let _ = GlobalUnlock(g);
            s
        };
        ReleaseStgMedium(&mut m);
        let text = text.trim();
        if text.is_empty() { vec![] } else { vec![Thing::Text(text.into())] }
    }
}

#[implement(IDropTarget)]
struct Target {
    /// What is over the notch now is something Kuppo can hold.
    fits: AtomicBool,
    /// The window it is for, as a number: there is one on every screen with a notch.
    window: isize,
}
impl Target_Impl {
    fn say(&self, effect: *mut DROPEFFECT) {
        let to = if self.fits.load(Ordering::Relaxed) {
            // Some programs only let their things be linked to, which is all this does anyway.
            let may = unsafe { *effect };
            if may.contains(DROPEFFECT_COPY) { DROPEFFECT_COPY } else { may & DROPEFFECT_LINK }
        } else {
            DROPEFFECT_NONE
        };
        unsafe { *effect = to };
    }
}
impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(&self, d: Ref<IDataObject>, _: MODIFIERKEYS_FLAGS, _: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        let has = |k| d.as_ref().is_some_and(|d| unsafe { d.QueryGetData(&format(k)) } == S_OK);
        let fits = !LEAVING.load(Ordering::Relaxed) && (has(FILES) || has(TEXT));
        self.fits.store(fits, Ordering::Relaxed);
        self.say(effect);
        if fits {
            push_from(self.window, Input::Landing(true));
        }
        Ok(())
    }
    fn DragOver(&self, _: MODIFIERKEYS_FLAGS, _: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        self.say(effect);
        Ok(())
    }
    fn DragLeave(&self) -> Result<()> {
        push_from(self.window, Input::Landing(false));
        Ok(())
    }
    fn Drop(&self, d: Ref<IDataObject>, _: MODIFIERKEYS_FLAGS, _: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        self.say(effect);
        push_from(self.window, Input::Landing(false));
        if self.fits.load(Ordering::Relaxed) {
            push_from(self.window, Input::Dropped(d.as_ref().map(read).unwrap_or_default()));
        }
        Ok(())
    }
}

/// Lets things be dropped on this window, on the thread that owns it.
pub fn accept(h: HWND) {
    let target: IDropTarget = Target { fits: AtomicBool::new(false), window: h.0 as isize }.into();
    if let Err(e) = unsafe { RegisterDragDrop(h, &target) } {
        record::log(&format!("shelf: {e}"));
    }
}

/// Before the window goes.
pub fn refuse(h: HWND) {
    unsafe {
        let _ = RevokeDragDrop(h);
    }
}

// ---- Dragged out ----

/// The things as other programs expect them.
fn pack(things: &[Thing]) -> Result<IDataObject> {
    let files: Vec<HSTRING> = things.iter().filter_map(|t| if let Thing::File(p) = t { Some(HSTRING::from(p)) } else { None }).collect();
    unsafe {
        if files.is_empty() {
            let text = things.iter().map(|t| if let Thing::Text(t) = t { &t[..] } else { "" }).collect::<Vec<_>>().join("\r\n");
            let d: IDataObject = SHCreateDataObject(None, None, None)?;
            let u: Vec<u16> = text.encode_utf16().chain([0]).collect();
            let g = GlobalAlloc(GMEM_MOVEABLE, u.len() * 2)?;
            let p = GlobalLock(g) as *mut u16;
            if p.is_null() {
                return Err(E_OUTOFMEMORY.into());
            }
            std::ptr::copy_nonoverlapping(u.as_ptr(), p, u.len());
            let _ = GlobalUnlock(g);
            let mut m = STGMEDIUM { tymed: TYMED_HGLOBAL.0 as u32, ..Default::default() };
            m.u.hGlobal = g;
            // From here on it belongs to the data object.
            d.SetData(&format(TEXT), &m, true)?;
            return Ok(d);
        }
        let mut ids: Vec<*const ITEMIDLIST> = vec![];
        for f in &files {
            let mut id = std::ptr::null_mut();
            if SHParseDisplayName(f, None, &mut id, 0, None).is_ok() {
                ids.push(id);
            }
        }
        let out = if ids.is_empty() { Err(E_FAIL.into()) } else { SHCreateShellItemArrayFromIDLists(&ids).and_then(|a| a.BindToHandler(None, &BHID_DataObject)) };
        ids.iter().for_each(|i| ILFree(Some(*i)));
        out
    }
}

/// Runs until the user lets go. True when someone took the things. They are only ever copied,
/// so a slip of the hand can't move anyone's files.
pub fn drag(h: HWND, things: &[Thing]) -> bool {
    LEAVING.store(true, Ordering::Relaxed);
    let done = pack(things).and_then(|d| unsafe { SHDoDragDrop(Some(h), &d, None, DROPEFFECT_COPY) });
    LEAVING.store(false, Ordering::Relaxed);
    match done {
        Ok(e) => e != DROPEFFECT_NONE,
        Err(e) => {
            record::log(&format!("shelf: {e}"));
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holds_each_thing_once() {
        let f = |n: &str| Thing::File(format!("C:\\Some\\{n}"));
        let mut all = vec![];
        assert_eq!(add(&mut all, vec![f("a.txt"), f("b.txt")]), 2);
        assert_eq!(add(&mut all, vec![f("b.txt")]), 1);
        assert_eq!(all, [f("b.txt"), f("a.txt")]);
        assert_eq!(add(&mut all, (0..40).map(|i| f(&i.to_string())).collect()), MOST - 2);
        assert!(all.len() == MOST && all.contains(&f("a.txt")));
        assert!(Thing::Text("https://example.com/a".into()).is_link() && !Thing::Text("see https://example.com".into()).is_link());
        assert!(f("a.txt").name() == "a.txt" && f("a.txt").about().is_none());
    }

    /// The way Windows tells the notch of a drag: over it, away, and let go.
    #[test]
    fn takes_what_is_dropped() {
        unsafe { OleInitialize(None) }.unwrap();
        let came = || crate::INPUT.with(|q| std::mem::take(&mut *q.borrow_mut())).into_iter().map(|i| i.1).collect::<Vec<_>>();
        let target: IDropTarget = Target { fits: AtomicBool::new(false), window: 0 }.into();
        let (d, at, keys) = (pack(&[Thing::Text("hi".into())]).unwrap(), POINTL::default(), MODIFIERKEYS_FLAGS(1));
        let mut effect = DROPEFFECT_COPY | DROPEFFECT_MOVE;
        unsafe { target.DragEnter(&d, keys, at, &mut effect) }.unwrap();
        // Never a move: the source would delete its file.
        assert!(effect == DROPEFFECT_COPY && matches!(came()[..], [Input::Landing(true)]));
        unsafe { target.DragLeave() }.unwrap();
        assert!(matches!(came()[..], [Input::Landing(false)]));
        effect = DROPEFFECT_COPY;
        unsafe { target.Drop(&d, keys, at, &mut effect) }.unwrap();
        assert!(matches!(&came()[..], [Input::Landing(false), Input::Dropped(t)] if t[0] == Thing::Text("hi".into())));
        // Something it can't hold.
        let empty: IDataObject = unsafe { SHCreateDataObject(None, None, None) }.unwrap();
        effect = DROPEFFECT_COPY;
        unsafe { target.DragEnter(&empty, keys, at, &mut effect) }.unwrap();
        assert!(effect == DROPEFFECT_NONE && came().is_empty());
    }

    /// What goes out comes in again: the same data, through Windows' own object.
    #[test]
    fn out_and_in() {
        unsafe { OleInitialize(None) }.unwrap();
        let dir = std::env::temp_dir().join(format!("notch-shelf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let make = |n: &&str| {
            let p = dir.join(n);
            std::fs::write(&p, "x").unwrap();
            Thing::File(p.to_string_lossy().into())
        };
        let files: Vec<Thing> = ["one.txt", "t\u{E9}st two.txt"].iter().map(make).collect();
        assert_eq!(read(&pack(&files).unwrap()).iter().map(Thing::name).collect::<Vec<_>>(), ["one.txt", "t\u{E9}st two.txt"]);
        let text = [Thing::Text("hello \u{1F431}".into())];
        assert_eq!(read(&pack(&text).unwrap()), text);
        assert!(pack(&[Thing::File("C:\\not here\\at all.txt".into())]).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
