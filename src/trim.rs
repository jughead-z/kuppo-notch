//! The card that cuts a clip: its picture, a strip with two ends to pull, and the ways to share it.
//! What it makes is a copy, ready shortly after the last change; the clip stays as it is.
use crate::{
    Event, GREEN, Tx, clock,
    cut::{self, Film, Picture},
    record::{self, log},
    render::{Align::*, Font, Rect, Renderer, Rgb, WHITE},
};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering::Relaxed},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};

pub const TALL: f32 = 344.;
/// Places, seen from the card's left edge.
const VIEW: Rect = Rect { x: 16., y: 14., w: 348., h: 196. };
const STRIP: Rect = Rect { x: 30., y: 222., w: 320., h: 40. };
const HANDLE: f32 = 14.;
const PICTURES: usize = 8;
const COPY: Rect = Rect { x: 16., y: 298., w: 86., h: 32. };
const SAVE: Rect = Rect { x: 108., y: 298., w: 70., h: 32. };
const FIT: Rect = Rect { x: 184., y: 298., w: 138., h: 32. };
const LEAVE: Rect = Rect { x: 332., y: 298., w: 32., h: 32. };
/// Nothing shorter can be cut out.
const SHORTEST: f64 = 1.;
/// How long the ends rest before a copy is made.
const REST: Duration = Duration::from_millis(700);
const SHOWN: &str = "trim picture";

/// The cut in milliseconds, and whether it has to be small enough for Discord.
type Want = (i64, i64, bool);

pub enum Told {
    /// How long the clip is, and the size of its file.
    Open(f64, u64),
    Strip(usize, Picture),
    Show(Picture),
    Part(Want, f32),
    Made(Want, PathBuf, u64),
    /// It can't be opened (nothing), or this can't be made.
    Failed(Option<Want>),
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Part {
    View,
    From,
    To,
    Copy,
    Save,
    Fit,
    Leave,
}
/// What is waiting for the copy.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Then {
    Copy,
    Save,
}

static LAST: AtomicU32 = AtomicU32::new(0);

pub struct Trim {
    /// Tells its own answers from those for a card that is gone.
    pub id: u32,
    path: PathBuf,
    length: f64,
    bytes: u64,
    from: f64,
    to: f64,
    fit: bool,
    pub grab: Option<Part>,
    /// The pictures the renderer has been given.
    strip: Vec<(usize, (u32, u32))>,
    shown: Option<(u32, u32)>,
    making: Option<(Want, f32)>,
    made: Option<(Want, PathBuf, u64)>,
    failed: Option<Option<Want>>,
    changed: Instant,
    pub then: Option<Then>,
    look: mpsc::Sender<f64>,
    /// Counts up to stop the copy being made.
    turn: Arc<AtomicU32>,
    tx: Tx,
}
impl Drop for Trim {
    fn drop(&mut self) {
        self.turn.fetch_add(1, Relaxed);
    }
}

fn worker(work: impl FnOnce() + Send + 'static) {
    thread::spawn(|| {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        work();
    });
}

impl Trim {
    /// `scale` makes the pictures as sharp as the screen is.
    pub fn new(path: PathBuf, scale: f32, tx: Tx) -> Self {
        let id = LAST.fetch_add(1, Relaxed) + 1;
        let (look, asked) = mpsc::channel::<f64>();
        let (file, tell) = (path.clone(), tx.clone());
        worker(move || {
            let say = |t| tell.send(Event::Trim(id, t));
            let px = |v: f32| (v * scale).ceil() as u32;
            let film = match Film::open(&file, (px(VIEW.w), px(VIEW.h))) {
                Ok(f) => f,
                Err(e) => {
                    log(&format!("a clip can't be opened: {e}"));
                    return say(Told::Failed(None));
                }
            };
            say(Told::Open(film.length, std::fs::metadata(&file).map_or(0, |m| m.len())));
            if let Ok(p) = film.at(0., true) {
                say(Told::Show(p));
            }
            // Small ones have a reader of their own, so that the strip doesn't hold up the large picture.
            if let Ok(small) = Film::open(&file, (px(STRIP.w), px(STRIP.h))) {
                for i in 0..PICTURES {
                    if let Ok(p) = small.at((i as f64 + 0.5) / PICTURES as f64 * small.length, true) {
                        say(Told::Strip(i, p));
                    }
                    if let Some(t) = asked.try_iter().last() {
                        show(&film, t, &say);
                    }
                }
            }
            while let Ok(t) = asked.recv() {
                // Only where the hand is now matters.
                show(&film, asked.try_iter().last().unwrap_or(t), &say);
            }
        });
        Self {
            id,
            path,
            length: 0.,
            bytes: 0,
            from: 0.,
            to: 0.,
            fit: false,
            grab: None,
            strip: vec![],
            shown: None,
            making: None,
            made: None,
            failed: None,
            changed: Instant::now(),
            then: None,
            look,
            turn: Arc::default(),
            tx,
        }
    }

    pub fn told(&mut self, t: Told, renderers: &mut dyn FnMut(&str, &Picture)) {
        match t {
            Told::Open(length, bytes) => (self.length, self.bytes, self.to) = (length, bytes, length),
            Told::Strip(i, p) => {
                renderers(&strip_name(i), &p);
                self.strip.push((i, p.size));
            }
            Told::Show(p) => {
                renderers(SHOWN, &p);
                self.shown = Some(p.size);
            }
            Told::Part(w, part) => {
                if let Some(m) = self.making.as_mut().filter(|m| m.0 == w) {
                    m.1 = part;
                }
            }
            Told::Made(w, path, bytes) => {
                if self.making.is_some_and(|m| m.0 == w) {
                    (self.making, self.made) = (None, Some((w, path, bytes)));
                }
            }
            Told::Failed(w) => {
                if w.is_none() || self.making.map(|m| m.0) == w {
                    (self.making, self.failed, self.then) = (None, Some(w), None);
                }
            }
        }
    }

    fn want(&self) -> Want {
        ((self.from * 1000.) as i64, (self.to * 1000.) as i64, self.fit)
    }
    /// The file to share, once there is one: the clip itself when nothing has to change.
    pub fn ready(&self) -> Option<(&Path, u64)> {
        if self.length <= 0. {
            return None;
        }
        let whole = self.from <= 0. && self.to >= self.length;
        if whole && (!self.fit || self.bytes <= cut::LIMIT) {
            return Some((&self.path, self.bytes));
        }
        self.made.as_ref().filter(|m| m.0 == self.want()).map(|m| (m.1.as_path(), m.2))
    }
    pub fn stuck(&self) -> bool {
        self.failed.is_some_and(|f| f.is_none_or(|w| w == self.want()))
    }
    /// Starts the copy when it is time. True while one is still to come.
    pub fn step(&mut self) -> bool {
        if self.length <= 0. || self.ready().is_some() || self.stuck() || self.grab.is_some() {
            return false;
        }
        let want = self.want();
        if self.making.is_some_and(|m| m.0 == want) {
            return false;
        }
        if self.then.is_none() && self.changed.elapsed() < REST {
            return true;
        }
        self.making = Some((want, 0.));
        let (mine, turn) = (self.turn.fetch_add(1, Relaxed) + 1, self.turn.clone());
        let (id, tx, path, cut) = (self.id, self.tx.clone(), self.path.clone(), (self.from, self.to));
        worker(move || {
            let done = std::fs::create_dir_all(cut::folder()).map_err(|e| e.to_string()).and_then(|_| {
                let to = cut::free_name(&cut::folder(), &path);
                let mut goes_on = |part| {
                    tx.send(Event::Trim(id, Told::Part(want, part)));
                    turn.load(Relaxed) == mine
                };
                cut::copy(&path, &to, cut, want.2.then_some(cut::LIMIT), &mut goes_on).map(|n| (to, n)).map_err(|e| e.to_string())
            });
            // Nobody waits for one that was called off.
            if turn.load(Relaxed) != mine {
                return;
            }
            tx.send(Event::Trim(
                id,
                match done {
                    Ok((to, bytes)) => Told::Made(want, to, bytes),
                    Err(e) => {
                        log(&format!("a clip can't be cut: {e}"));
                        Told::Failed(Some(want))
                    }
                },
            ));
        });
        true
    }

    fn x_of(&self, t: f64) -> f32 {
        STRIP.x + STRIP.w * if self.length > 0. { (t / self.length) as f32 } else { 0. }
    }
    /// What is at this place on the card.
    pub fn at(&self, p: (f32, f32)) -> Option<Part> {
        if let Some(b) = [(COPY, Part::Copy), (SAVE, Part::Save), (FIT, Part::Fit), (LEAVE, Part::Leave)].into_iter().find(|b| b.0.contains(p)) {
            return Some(b.1);
        }
        if VIEW.contains(p) {
            return Some(Part::View);
        }
        let near = Rect { x: STRIP.x - HANDLE - 4., w: STRIP.w + 2. * HANDLE + 8., ..STRIP };
        if self.length <= 0. || !near.contains(p) {
            return None;
        }
        // The nearer end comes along, so a press anywhere does something.
        let (a, b) = (self.x_of(self.from) - HANDLE / 2., self.x_of(self.to) + HANDLE / 2.);
        Some(if (p.0 - a).abs() <= (p.0 - b).abs() { Part::From } else { Part::To })
    }
    /// Moves the end that is held to this place.
    pub fn pull(&mut self, x: f32) {
        let off = if self.grab == Some(Part::From) { HANDLE / 2. } else { -HANDLE / 2. };
        let t = ((x + off - STRIP.x) / STRIP.w).clamp(0., 1.) as f64 * self.length;
        let least = SHORTEST.min(self.length);
        let old = (self.from, self.to);
        match self.grab {
            Some(Part::From) => self.from = t.min(self.to - least).max(0.),
            Some(Part::To) => self.to = t.max(self.from + least).min(self.length),
            _ => return,
        }
        if old != (self.from, self.to) {
            self.changed = Instant::now();
            let _ = self.look.send(if self.grab == Some(Part::From) { self.from } else { self.to });
        }
    }
    pub fn switch_fit(&mut self) {
        (self.fit, self.changed) = (!self.fit, Instant::now());
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    /// Puts what is ready next to the other clips. Nothing to do when that is the clip itself.
    pub fn keep(&self) -> std::io::Result<()> {
        match self.ready() {
            Some((p, _)) if p != self.path => std::fs::copy(p, cut::free_name(&record::folder(), &self.path)).map(|_| ()),
            _ => Ok(()),
        }
    }

    fn says(&self) -> (String, Rgb) {
        let mb = |n: u64| format!("{:.1} MB", n as f64 / 1e6);
        if self.failed == Some(None) {
            return ("This clip can't be opened".into(), crate::RED);
        }
        if self.stuck() {
            return ("That didn't work. Try another cut".into(), crate::RED);
        }
        match (self.ready(), self.making) {
            (Some((_, n)), _) if self.fit => (format!("{}  \u{B7}  fits Discord, drag it in", mb(n)), GREEN),
            (Some((_, n)), _) => (format!("{}  \u{B7}  drag the picture anywhere", mb(n)), WHITE),
            (None, Some((_, part))) => (format!("Getting it ready  \u{B7}  {:.0}%", part * 100.), WHITE),
            _ => (String::new(), WHITE),
        }
    }

    /// `x` is the card's left edge.
    pub fn draw(&self, r: &Renderer, x: f32, hover: Option<(f32, f32)>, accent: Rgb, a: f32) {
        if a < 0.01 {
            return;
        }
        let on = |r: Rect| Rect { x: r.x + x, ..r };
        let over = self.grab.or(hover.and_then(|p| self.at(p)));
        let view = on(VIEW);
        r.round(view, 14., [0.; 3], a);
        if let Some((w, h)) = self.shown {
            let k = (view.w / w as f32).min(view.h / h as f32);
            let (w, h) = (w as f32 * k, h as f32 * k);
            r.picture(SHOWN, Rect::new(view.x + (view.w - w) / 2., view.y + (view.h - h) / 2., w, h), 14., a);
        }
        r.outline(view, 14., WHITE, a * 0.14, 1.);
        // A click plays it; this says so.
        if over == Some(Part::View) {
            let play = Rect::new(view.x + view.w / 2. - 22., view.y + view.h / 2. - 22., 44., 44.);
            r.round(play, 22., [0.; 3], a * 0.6);
            let _ = r.triangle(play.x + 23.5, play.y + 22., 10., 1., a);
        }

        let strip = on(STRIP);
        r.round(Rect::new(strip.x - HANDLE, strip.y, strip.w + 2. * HANDLE, strip.h), 6., WHITE, a * 0.08);
        let one = strip.w / PICTURES as f32;
        for (i, (w, h)) in &self.strip {
            let part = Rect::new(strip.x + one * *i as f32, strip.y, one, strip.h);
            let wide = (strip.h * *w as f32 / *h as f32).max(one);
            r.clip(part);
            r.image(&strip_name(*i), Rect::new(part.x + (one - wide) / 2., part.y, wide, part.h), a);
            r.unclip();
        }
        if self.length > 0. {
            let (from, to) = (x + self.x_of(self.from), x + self.x_of(self.to));
            // What falls away is dark.
            for (l, w) in [(strip.x, from - strip.x), (to, strip.x + strip.w - to)] {
                if w > 0. {
                    r.round(Rect::new(l, strip.y, w, strip.h), 0., [0.; 3], a * 0.68);
                }
            }
            let light = accent.map(|v| 0.35 + 0.65 * v);
            for y in [strip.y, strip.y + strip.h - 2.5] {
                r.round(Rect::new(from - 2., y, to - from + 4., 2.5), 0., light, a);
            }
            for (at, part) in [(from - HANDLE, Part::From), (to, Part::To)] {
                r.round(Rect::new(at, strip.y, HANDLE, strip.h), 5., if over == Some(part) { WHITE } else { light }, a);
                r.round(Rect::new(at + HANDLE / 2. - 1., strip.y + 12., 2., strip.h - 24.), 1., [0.; 3], a * 0.6);
            }
            let long = self.to - self.from;
            let length = if long < 9.95 { format!("{long:.1} s") } else { clock(long.round()) };
            r.text(&length, Font::Time, Left, on(Rect::new(18., 269., 90., 22.)), WHITE, a);
        }
        let (says, c) = self.says();
        r.text(&says, Font::Small, Right, on(Rect::new(106., 270., 256., 20.)), c, a * 0.75);

        let button = |b: Rect, part: Part, label: &str, full: bool| {
            let (b, hot) = (on(b), (over == Some(part)) as u8 as f32);
            r.round(b, b.h / 2., if full { accent } else { WHITE }, a * if full { 0.88 + 0.12 * hot } else { 0.13 + 0.1 * hot });
            r.text(label, Font::Time, Center, b, if full { crate::bar::ink(accent) } else { WHITE }, a);
        };
        button(COPY, Part::Copy, if self.then == Some(Then::Copy) { "Soon\u{2026}" } else { "Copy" }, true);
        button(SAVE, Part::Save, if self.then == Some(Then::Save) { "Soon\u{2026}" } else { "Save" }, false);
        // A switch: a tick in a circle, and what it does.
        let fit = on(FIT);
        r.round(fit, 16., if self.fit { GREEN } else { WHITE }, a * (0.13 + 0.1 * (over == Some(Part::Fit)) as u8 as f32));
        let dot = Rect::new(fit.x + 9., fit.y + 8., 16., 16.);
        if self.fit {
            r.round(dot, 8., GREEN, a);
            r.squish(dot, 0.6);
            r.text("\u{E73E}", Font::Icon, Center, dot, [0.; 3], a);
            r.unsquish();
        } else {
            r.outline(dot, 8., WHITE, a * 0.5, 1.5);
        }
        r.text("Fit Discord", Font::Time, Left, Rect::new(fit.x + 33., fit.y, fit.w - 38., fit.h), WHITE, a);
        let b = on(LEAVE);
        r.round(b, 16., WHITE, a * if over == Some(Part::Leave) { 0.23 } else { 0.1 });
        r.squish(b, 0.7);
        r.text("\u{E711}", Font::Icon, Center, b, WHITE, a);
        r.unsquish();
    }
}
fn show(film: &Film, t: f64, say: &dyn Fn(Told)) {
    if let Ok(p) = film.at(t, false) {
        say(Told::Show(p));
    }
}
fn strip_name(i: usize) -> String {
    format!("trim strip {i}")
}
/// Everything the renderer was given for the card.
pub fn pictures() -> impl Iterator<Item = String> {
    (0..PICTURES).map(strip_name).chain([SHOWN.into()])
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A card with a clip that isn't there, and made-up pictures.
    pub fn card(renderers: &mut dyn FnMut(&str, &Picture)) -> Trim {
        let mut t = Trim::new("C:\\none\\Clip 1.mp4".into(), 1., Tx(mpsc::channel().0));
        t.told(Told::Open(58., 52_000_000), renderers);
        let paint = |w: u32, h: u32, k: f32| {
            let px = (0..w * h).flat_map(|i| [(60. + 150. * (i % w) as f32 / w as f32) as u8, (40. + 60. * k) as u8, (190. - 120. * (i / w) as f32 / h as f32) as u8, 255]).collect();
            Picture { px, size: (w, h) }
        };
        for i in 0..PICTURES {
            t.told(Told::Strip(i, paint(71, 40, i as f32 / 8.)), renderers);
        }
        t.told(Told::Show(paint(348, 196, 0.5)), renderers);
        t
    }

    /// With a real film: opens it, pulls an end, and waits for the copy, as the notch does.
    #[test]
    fn makes_a_copy_in_time() {
        cut::tests::ready();
        let dir = std::env::temp_dir().join("notch-test-trim");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Clip trimmed by a test.mp4");
        if cut::tests::film(&file, (640, 360), 6, false).is_err() {
            return println!("no video encoder on this PC");
        }
        let (tx, events) = mpsc::channel();
        let mut t = Trim::new(file.clone(), 1., Tx(tx));
        let mut names = std::collections::HashSet::new();
        let mut until = |t: &mut Trim, done: &dyn Fn(&Trim) -> bool| {
            let start = Instant::now();
            while !done(t) {
                assert!(start.elapsed() < Duration::from_secs(30), "takes too long: {}", t.says().0);
                t.step();
                if let Ok(Event::Trim(id, told)) = events.recv_timeout(Duration::from_millis(20)) {
                    assert_eq!(id, t.id);
                    t.told(told, &mut |n, _| _ = names.insert(n.to_string()));
                }
            }
        };
        until(&mut t, &|t| t.strip.len() == PICTURES && t.shown.is_some());
        assert!((t.length - 6.).abs() < 0.2 && t.ready().is_some_and(|r| r.0 == file));
        t.grab = Some(Part::From);
        t.pull(STRIP.x + STRIP.w / 2. - HANDLE / 2.);
        t.grab = None;
        until(&mut t, &|t| t.ready().is_some());
        let made = t.ready().unwrap().0.to_path_buf();
        assert!(made != file && made.starts_with(cut::folder()) && file.exists());
        assert!((Film::open(&made, (320, 180)).unwrap().length - 3.).abs() < 0.2);
        std::fs::remove_file(&made).unwrap();
        drop(t);
        assert_eq!(names.len(), PICTURES + 1);
        // The reader lets go of the file a moment after the card is gone.
        for _ in 0..100 {
            if std::fs::remove_dir_all(&dir).is_ok() {
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
        panic!("the clip stays locked");
    }

    #[test]
    fn ends_can_be_pulled() {
        let mut t = card(&mut |_, _| {});
        assert!(t.ready().is_some_and(|r| r.1 == 52_000_000) && !t.step());
        // Too large for Discord, so that needs a copy.
        t.switch_fit();
        assert!(t.ready().is_none() && t.step() && t.making.is_none());
        t.switch_fit();
        assert_eq!((t.at((32., 240.)), t.at((348., 240.)), t.at((60., 310.)), t.at((60., 5.))), (Some(Part::From), Some(Part::To), Some(Part::Copy), None));
        t.grab = Some(Part::From);
        t.pull(STRIP.x + STRIP.w / 2. - HANDLE / 2.);
        assert!((t.from - 29.).abs() < 0.1 && t.ready().is_none());
        // Never past the other end.
        t.pull(5000.);
        assert!((t.to - t.from - SHORTEST).abs() < 0.001);
        t.pull(-50.);
        t.grab = Some(Part::To);
        t.pull(0.);
        assert!(t.from == 0. && (t.to - SHORTEST).abs() < 0.001);
        // An answer for an older cut doesn't count.
        t.grab = None;
        t.making = Some((t.want(), 0.));
        t.told(Told::Made((0, 5, false), "old.mp4".into(), 1), &mut |_, _| {});
        assert!(t.ready().is_none());
        t.told(Told::Made(t.want(), "new.mp4".into(), 7), &mut |_, _| {});
        assert!(t.ready().is_some_and(|r| r.0 == Path::new("new.mp4") && r.1 == 7));
        t.told(Told::Failed(None), &mut |_, _| {});
        assert!(t.says().0.contains("can't be opened"));
    }
}
