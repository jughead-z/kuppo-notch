//! Moving values for the panel. Drawing asks for a value by name and gets it on its way to the target,
//! so nothing has to be set up beforehand; names that are no longer asked for are forgotten.
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    time::Instant,
};

/// Position, speed, and whether the last frame used it.
type Value = (f32, f32, bool);

pub struct Motion {
    values: RefCell<HashMap<u64, Value>>,
    dt: Cell<f32>,
    last: Cell<Instant>,
    moving: Cell<bool>,
    /// Windows is set to show no animations.
    pub still: bool,
    /// Seconds since the tab and the page appeared.
    pub tab: Cell<f32>,
    pub page: Cell<f32>,
}

/// How long a page takes to settle.
const SETTLED: f32 = 1.3;

pub fn name(of: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    of.hash(&mut h);
    h.finish()
}
/// Fast at first, then slowing down.
pub fn out(t: f32) -> f32 {
    1. - (1. - t.clamp(0., 1.)).powi(3)
}

/// How long one hop of an icon takes.
pub const HOP: f32 = 0.5;
/// How high an icon is, 0 to 1, that hops until `end`. It always lands before it stops.
pub fn hop(t: f32, end: f32) -> Option<f32> {
    let last = (end / HOP).ceil().max(1.) * HOP;
    (0. ..last).contains(&t).then(|| {
        let p = t / HOP;
        // The first one is the highest.
        (p.fract() * std::f32::consts::PI).sin() * if p < 1. { 1. } else { 0.7 }
    })
}
/// When a movement that starts at the pointer gets this far away from it, in seconds.
pub fn wave(far: f32) -> f32 {
    (far.abs() / 7000.).min(0.13)
}
/// How strongly something `far` away from the pointer feels it, 0 to 1. `reach` is where it ends.
pub fn near(far: f32, reach: f32) -> f32 {
    let x = (1. - far.abs() / reach).clamp(0., 1.);
    x * x * (3. - 2. * x)
}

impl Motion {
    pub fn new() -> Self {
        Self {
            values: RefCell::default(),
            dt: Cell::new(0.),
            last: Cell::new(Instant::now()),
            moving: Cell::new(false),
            still: false,
            tab: Cell::new(SETTLED),
            page: Cell::new(SETTLED),
        }
    }
    /// Starts a frame.
    pub fn begin(&self) {
        let dt = self.last.replace(Instant::now()).elapsed().as_secs_f32().min(1. / 30.);
        self.dt.set(dt);
        self.tab.set(self.tab.get() + dt);
        self.page.set(self.page.get() + dt);
        self.moving.set(!self.still && self.page.get() < SETTLED);
        self.values.borrow_mut().retain(|_, v| std::mem::take(&mut v.2));
    }
    pub fn moving(&self) -> bool {
        self.moving.get()
    }
    pub fn stop(&self) {
        self.moving.set(false);
        self.values.borrow_mut().clear();
    }

    fn step(&self, name: u64, to: f32, from: f32, f: impl Fn(&mut f32, &mut f32, f32)) -> f32 {
        if self.still {
            return to;
        }
        let mut all = self.values.borrow_mut();
        let v = all.entry(name).or_insert((from, 0., true));
        v.2 = true;
        if (v.0 - to).abs() < 0.004 && v.1.abs() < 0.05 {
            (v.0, v.1) = (to, 0.);
        } else {
            f(&mut v.0, &mut v.1, self.dt.get());
            self.moving.set(true);
        }
        v.0
    }
    /// Glides to `to`; a new name starts at `from`.
    pub fn ease(&self, name: u64, to: f32, from: f32, speed: f32) -> f32 {
        self.step(name, to, from, |x, _, dt| *x += (to - *x) * (1. - (-speed * dt).exp()))
    }
    /// The same with a little bounce.
    pub fn spring(&self, name: u64, to: f32, from: f32) -> f32 {
        self.step(name, to, from, |x, v, dt| {
            for _ in 0..4 {
                *v += ((to - *x) * 420. - *v * 30.) * dt / 4.;
                *x += *v * dt / 4.;
            }
        })
    }
    /// Something small that was let go: it swings past its place before it rests.
    pub fn bounce(&self, name: u64, to: f32, from: f32) -> f32 {
        self.step(name, to, from, |x, v, dt| {
            for _ in 0..4 {
                *v += ((to - *x) * 640. - *v * 21.) * dt / 4.;
                *x += *v * dt / 4.;
            }
        })
    }
    /// Asks for another frame, for movements that follow a clock of their own.
    pub fn keep(&self) {
        self.moving.set(!self.still);
    }
    /// Sets a value off from `x`; asking for it afterwards brings it back.
    pub fn kick(&self, name: u64, x: f32) {
        self.values.borrow_mut().insert(name, (x, 0., true));
        self.moving.set(!self.still);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hops_end_on_the_ground() {
        // The window came after 0.7 s: the second hop is finished, and there is no third.
        assert!(hop(0.25, 0.7).unwrap() > 0.99 && hop(0.75, 0.7).unwrap() < 0.75);
        assert!(hop(0.99, 0.7).unwrap() < 0.05 && hop(1.01, 0.7).is_none());
        assert!(hop(0.4, 0.).is_some() && hop(0.51, 0.).is_none());
    }
    #[test]
    fn the_pointer_is_felt_nearby() {
        assert!(near(0., 90.) == 1. && near(90., 90.) == 0. && near(-45., 90.) == 0.5 && near(500., 90.) == 0.);
        assert!(wave(0.) == 0. && wave(-300.) == wave(300.) && wave(1e6) < 0.14);
    }

    #[test]
    fn values_arrive_and_stop() {
        let m = Motion::new();
        m.page.set(9.);
        let (mut frames, mut top) = (0, 0f32);
        loop {
            m.begin();
            m.dt.set(1. / 60.);
            m.ease(1, 100., 0., 12.);
            top = top.max(m.spring(2, 100., 0.));
            if !m.moving() {
                break;
            }
            frames += 1;
            assert!(frames < 120, "still moving after two seconds");
        }
        assert!(frames > 10 && top > 100.5 && top < 125.);
        assert_eq!((m.ease(1, 100., 0., 12.), m.spring(2, 100., 0.)), (100., 100.));
        // Unused names are dropped after a frame.
        m.begin();
        m.begin();
        assert!(m.values.borrow().is_empty());
        // Without animations everything is in place at once.
        let still = Motion { still: true, ..Motion::new() };
        still.begin();
        assert!(still.ease(3, 7., 0., 1.) == 7. && !still.moving());
    }
}
