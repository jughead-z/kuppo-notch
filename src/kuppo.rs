//! Kuppo, who lives in the notch. He hangs from the edge of the screen on a cord in the song's colour,
//! looks at the pointer, sways to music and reacts to what the notch has to say.
//! He only moves when there is a reason to, so he costs nothing while he just hangs there.
use crate::{
    hats::{self, Hat},
    render::{Rect, Renderer, Rgb},
};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Mood {
    #[default]
    Calm,
    Music,
    Happy,
    Worried,
    Asleep,
}

const FUR: Rgb = [0.985, 0.955, 0.915];
const SHADE: Rgb = [0.90, 0.84, 0.80];
const INK: Rgb = [0.13, 0.09, 0.14];
const BLUSH: Rgb = [0.96, 0.56, 0.60];
const BLINK: f32 = 0.16;

pub struct Kuppo {
    look: (f32, f32),
    want: (f32, f32),
    /// How much of each mood shows, 0 to 1.
    music: f32,
    happy: f32,
    worry: f32,
    sleep: f32,
    /// Seconds left of a blink, and how far a hop is from its end.
    blink: f32,
    hop: f32,
    /// He has something of the user's in his paws, and how much of it shows.
    pub holds: bool,
    held: f32,
    pub wears: Hat,
    /// How far his mouth is open: he sings the words.
    pub sings: f32,
    /// He has nothing to hang from inside a page.
    pub loose: bool,
    /// Until when he types along, how much of that shows, and where his paws are.
    typing: Option<Instant>,
    typed: f32,
    taps: f32,
    turn: f32,
    next: Instant,
    glad: Option<Instant>,
    was: Mood,
    blinks: u32,
}

fn go(x: &mut f32, to: f32, speed: f32, dt: f32) -> bool {
    if (*x - to).abs() < 0.01 {
        *x = to;
        return false;
    }
    *x += (to - *x) * (1. - (-speed * dt).exp());
    true
}

impl Kuppo {
    pub fn new() -> Self {
        Self { look: (0., 0.), want: (0., 0.), music: 0., happy: 0., worry: 0., sleep: 0., blink: 0., hop: 0., holds: false, held: 0., wears: Hat::None, sings: 0., loose: false, typing: None, typed: 0., taps: 0., turn: 0., next: Instant::now(), glad: None, was: Mood::Calm, blinks: 0 }
    }
    /// Someone touched him.
    pub fn poke(&mut self) {
        self.hop = 1.;
        self.glad = Some(Instant::now() + Duration::from_millis(1300));
    }
    pub fn is_typing(&self, now: Instant) -> bool {
        self.typing.is_some_and(|t| now < t)
    }
    /// The user is typing. What, nobody here knows.
    pub fn types(&mut self) {
        self.typing = Some(Instant::now() + Duration::from_millis(1400));
    }
    /// Turns his eyes to something so far away from him.
    pub fn look_at(&mut self, x: f32, y: f32) {
        let far = x.hypot(y);
        self.want = if far < 4. { (0., 0.) } else { (x / far * (far / 60.).min(1.), y / far * (far / 60.).min(1.)) };
    }
    /// Once a second: is it time to blink, or to look elsewhere? True when that takes new frames.
    pub fn think(&mut self, now: Instant) -> bool {
        if now >= self.next && self.sleep < 0.5 {
            // Uneven, or it looks like clockwork.
            self.blinks += 1;
            self.next = now + Duration::from_millis([4200, 6900, 3300, 8100, 5200][self.blinks as usize % 5]);
            self.blink = BLINK;
        }
        self.blink > 0. || (self.want.0 - self.look.0).hypot(self.want.1 - self.look.1) > 0.25
    }

    /// Returns true while he moves on his own account; music has its frames already.
    pub fn step(&mut self, mood: Mood, dt: f32) -> bool {
        if mood != self.was {
            if matches!(mood, Mood::Happy | Mood::Worried) || self.was == Mood::Asleep {
                self.hop = 1.;
            }
            self.was = mood;
        }
        let glad = self.glad.is_some_and(|g| Instant::now() < g);
        if !glad {
            self.glad = None;
        }
        let on = |b: bool| b as u8 as f32;
        let mut moving = go(&mut self.music, on(mood == Mood::Music), 6., dt);
        moving |= go(&mut self.happy, on(mood == Mood::Happy || glad), 12., dt);
        moving |= go(&mut self.worry, on(mood == Mood::Worried && !glad), 12., dt);
        moving |= go(&mut self.sleep, on(mood == Mood::Asleep && !glad), 5., dt);
        let types = self.typing.is_some_and(|t| Instant::now() < t) && mood != Mood::Worried;
        moving |= go(&mut self.typed, on(types && !self.holds), 10., dt) || types;
        if self.typed > 0. {
            self.taps = (self.taps + dt) % 60.;
        }
        moving |= go(&mut self.held, on(self.holds), 9., dt);
        moving |= go(&mut self.look.0, self.want.0, 13., dt);
        moving |= go(&mut self.look.1, self.want.1, 13., dt);
        if self.hop > 0. {
            self.hop = (self.hop - dt * 1.5).max(0.);
            moving = true;
        }
        if self.blink > 0. {
            self.blink = (self.blink - dt).max(0.);
            moving = true;
        }
        if self.music > 0. {
            self.turn = (self.turn + dt) % (std::f32::consts::TAU * 10.);
        }
        moving || glad
    }

    /// Draws him around (x, y), hanging from the top edge; `k` 1 makes him about 20 wide.
    pub fn draw(&self, r: &Renderer, (x, y): (f32, f32), k: f32, accent: Rgb, a: f32) {
        if a < 0.01 {
            return;
        }
        let swing = (self.turn * 3.6).sin() * self.music;
        let bounce = (self.hop * 12.6).sin() * self.hop;
        let angle = 0.16 * swing + 0.1 * bounce;
        let (x, y) = (x + 2.2 * swing * k, y - (3.2 * bounce.abs() + 0.9 * (self.turn * 7.2).sin().abs() * self.music - 0.8 * self.sleep) * k);
        let fat = 1. + 0.07 * bounce + 0.02 * (self.turn * 7.2).cos() * self.music;
        let (sin, cos) = angle.sin_cos();
        // Everything below is in his own measure: ten from the middle to the edge.
        let at = |dx: f32, dy: f32, turn: f32, side: f32| r.pose((x + (dx * fat * cos - dy * sin) * k, y + (dx * sin + dy * cos) * k), (side * k * fat, k * (2. - fat)), angle + turn);
        let dot = |dx: f32, dy: f32, rx: f32, ry: f32, c: Rgb, a: f32| {
            at(dx, dy, 0., 1.);
            r.round(Rect::new(-rx, -ry, 2. * rx, 2. * ry), rx.min(ry), c, a);
        };
        let light = accent.map(|v| 0.3 + 0.7 * v);

        // The cord, from the edge of the screen to a loop on his head.
        r.unsquish();
        let head = (x + 9. * sin * k, y - 9. * cos * k);
        if !self.loose {
            r.curve([(x - 2.2 * swing * k, -2.), (x - 2.2 * swing * k, head.1 * 0.6), head], 1.5 * k.max(0.8), light, a);
        }

        // Wings: three feathers each. They beat when he hops, and flutter a little with the music.
        let beat = 0.55 * bounce + 0.18 * (self.turn * 7.2).sin() * self.music - 0.35 * self.worry - 0.45 * self.sleep;
        for side in [-1., 1.] {
            for (i, long) in [7.6, 6.8, 5.4].into_iter().enumerate() {
                let turn = side * (-0.62 + 0.5 * i as f32 - beat);
                at(side * 7.6, 0.6 + 1.3 * i as f32, turn, side);
                r.round(Rect::new(0., -1.6, long, 3.2), 1.6, light.map(|v| v * (1. - 0.07 * i as f32)), a);
            }
        }
        for side in [-1., 1.] {
            dot(side * 6.1, -8.1, 3.1, 3.1, FUR, a);
            dot(side * 6.2, -8.2, 1.5, 1.5, light, a);
        }
        // Fur: little tufts all around, then the round middle.
        for i in 0..12 {
            let (s, c) = (i as f32 / 12. * std::f32::consts::TAU + 0.26).sin_cos();
            dot(7.6 * c, 7.4 * s, 3., 3., if s > 0.75 { SHADE } else { FUR }, a);
        }
        dot(0., -0.2, 9.4, 9.2, FUR, a);

        // The face turns with his eyes; at the keys he looks down.
        let look = (self.look.0 * (1. - self.typed), self.look.1 + (0.9 - self.look.1) * self.typed);
        let (lx, ly) = (look.0 * 1.9 * (1. - self.sleep), look.1 * 1.5 * (1. - self.sleep));
        for side in [-1., 1.] {
            dot(side * 5.9 + lx * 0.5, 3. + ly * 0.5, 1.7, 1.1, BLUSH, a * (0.55 + 0.35 * self.happy));
        }
        let shut = self.sleep.max(self.happy).max(self.music * 0.9);
        let blink = if self.blink > 0. { (self.blink / BLINK * std::f32::consts::PI).sin() } else { 0. };
        for side in [-1., 1.] {
            let (ex, ey) = (side * 3.5 + lx, -0.4 + ly);
            if shut > 0.55 {
                // Smiling eyes bend up, sleeping ones down.
                let bend = if self.sleep > 0.5 { 1.5 } else { -1.9 };
                at(0., 0., 0., 1.);
                r.curve([(ex - 1.6, ey + 0.2), (ex, ey + bend), (ex + 1.6, ey + 0.2)], 0.95, INK, a);
            } else {
                let tall = 1.9 * (1. - shut).max(0.3) * (1. - 0.9 * blink) * (1. + 0.15 * self.worry);
                dot(ex, ey, 1.4, tall.max(0.35), INK, a);
                if tall > 1. {
                    dot(ex + 0.45, ey - 0.75, 0.5, 0.5, [1.; 3], a);
                }
            }
        }
        let smile = 0.9 + 1.1 * self.happy + 0.7 * self.music - 2.1 * self.worry - 0.4 * self.sleep;
        at(0., 0., 0., 1.);
        let (mx, my) = (lx * 0.8, 3.3 + ly * 0.7 + 0.5 * self.worry);
        let sings = self.sings * self.music;
        if sings > 0.08 {
            dot(mx, my + 0.6, 1.1 + 0.5 * sings, 0.5 + 1.5 * sings, INK, a);
            dot(mx, my + 0.9 + 0.9 * sings, 0.8, 0.6 * sings, BLUSH, a);
        } else {
            r.curve([(mx - 1.5, my), (mx, my + smile), (mx + 1.5, my)], 0.85, INK, a);
        }
        hats::draw(self.wears, r, &at, light, a);
        // His own little keyboard, one paw at a time.
        if self.typed > 0. {
            let (t, down) = (a * self.typed.min(1.), 8.7 + 2. * (1. - self.typed));
            at(0., down, 0., 1.);
            r.round(Rect::new(-7.4, -1.5, 14.8, 3.6), 1.3, [0.27, 0.26, 0.33], t);
            for i in 0..5 {
                r.round(Rect::new(-6.2 + 2.6 * i as f32, -0.6, 1.9, 1.6), 0.5, light, t * 0.85);
            }
            let tap = |phase: f32| (self.taps * 15. + phase).sin().max(0.) * 2.4;
            dot(-3.6, down - 1. - tap(0.), 2., 1.8, FUR, t);
            dot(3.6, down - 1. - tap(std::f32::consts::PI), 2., 1.8, FUR, t);
        }
        // A page, held close, with a paw on each side of it.
        if self.held > 0. {
            let (h, up) = (a * self.held.min(1.), 7.6 + 3. * (1. - self.held));
            at(1.2, up, -0.14, 1.);
            r.round(Rect::new(-4.5, -3.6, 9., 7.6), 1.3, SHADE, h);
            r.round(Rect::new(-4.1, -3.2, 8.2, 6.8), 1., [1.; 3], h);
            r.round(Rect::new(-2.9, -1.9, 5.8, 1.1), 0.5, light, h);
            r.round(Rect::new(-2.9, 0.2, 3.8, 1.1), 0.5, light, h * 0.6);
            dot(-3.7, up + 0.9, 1.9, 1.7, FUR, h);
            dot(6., up - 0.1, 1.9, 1.7, FUR, h);
        }
        r.unsquish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rest(k: &mut Kuppo, mood: Mood) -> bool {
        (0..400).map(|_| k.step(mood, 1. / 60.)).last().unwrap()
    }

    #[test]
    fn rests_when_nothing_happens() {
        let mut k = Kuppo::new();
        for mood in [Mood::Calm, Mood::Happy, Mood::Worried, Mood::Asleep, Mood::Music, Mood::Calm] {
            assert!(k.step(mood, 1. / 60.) || mood == Mood::Calm);
            assert!(!rest(&mut k, mood), "{mood:?} never rests");
        }
    }

    #[test]
    fn types_along_and_stops() {
        let mut k = Kuppo::new();
        k.types();
        assert!(rest(&mut k, Mood::Calm) && k.typed == 1.);
        // With his paws full he can't.
        k.holds = true;
        rest(&mut k, Mood::Calm);
        assert!(k.typed == 0. && k.held == 1.);
        (k.holds, k.typing) = (false, None);
        assert!(!rest(&mut k, Mood::Calm));
    }

    #[test]
    fn blinks_and_looks() {
        let (mut k, now) = (Kuppo::new(), Instant::now());
        assert!(k.think(now + Duration::from_millis(1)));
        rest(&mut k, Mood::Calm);
        assert!(!k.think(now + Duration::from_secs(1)));
        assert!(k.think(now + Duration::from_secs(9)));
        rest(&mut k, Mood::Calm);
        k.look_at(500., 0.);
        assert!(k.think(now + Duration::from_secs(10)));
        rest(&mut k, Mood::Calm);
        assert!((k.look.0 - 1.).abs() < 0.02 && k.look.1.abs() < 0.02);
        // Asleep he doesn't blink.
        rest(&mut k, Mood::Asleep);
        assert!(!k.think(now + Duration::from_secs(60)));
    }
}
