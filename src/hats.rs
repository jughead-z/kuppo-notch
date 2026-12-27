//! What Kuppo can wear. Most of it he earns by spending time with the user.
use crate::{
    render::{Rect, Renderer, Rgb, WHITE},
    system::Local,
};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Hat {
    #[default]
    None,
    Bow,
    Headphones,
    Party,
    Wizard,
    Cap,
    Crown,
    Santa,
}
use Hat::*;
pub const ALL: [Hat; 8] = [None, Bow, Headphones, Party, Wizard, Cap, Crown, Santa];

/// What Kuppo and the user did together, only ever counted on this PC.
#[derive(Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Together {
    pub wears: Hat,
    /// Minutes of music, finished to-dos and focus rounds, saved clips, and days.
    pub music: u32,
    pub todos: u32,
    pub rounds: u32,
    pub clips: u32,
    pub days: u32,
    pub last_day: i64,
    pub december: bool,
    /// Those the user has been told about.
    pub told: Vec<Hat>,
}

impl Hat {
    pub fn name(self) -> &'static str {
        match self {
            None => "Just him",
            Bow => "Bow",
            Headphones => "Headphones",
            Party => "Party hat",
            Wizard => "Wizard hat",
            Cap => "Cap",
            Crown => "Crown",
            Santa => "Santa hat",
        }
    }
    /// How far along it is, how much it takes, and of what.
    pub fn task(self, t: &Together) -> (u32, u32, &'static str) {
        match self {
            None | Bow => (1, 1, ""),
            Headphones => (t.music, 60, "min music"),
            Party => (t.todos, 10, "to-dos"),
            Wizard => (t.rounds, 5, "focuses"),
            Cap => (t.clips, 5, "clips"),
            Crown => (t.days, 7, "days here"),
            Santa => (t.december as u32, 1, "In December"),
        }
    }
    pub fn earned(self, t: &Together) -> bool {
        let (have, need, _) = self.task(t);
        have >= need
    }
}

impl Together {
    /// Once a second. True when something is worth saving.
    pub fn tick(&mut self, day: i64, date: &Local) -> bool {
        if day == self.last_day {
            return false;
        }
        self.last_day = day;
        self.days += 1;
        self.december |= date.month == 12;
        true
    }
    /// The next thing he has earned and nobody knows of yet.
    pub fn news(&mut self) -> Option<Hat> {
        // The first two were never earned, so there is nothing to tell.
        let new = ALL.into_iter().skip(2).find(|h| h.earned(self) && !self.told.contains(h))?;
        self.told.push(new);
        Some(new)
    }
}

const RED: Rgb = [0.90, 0.25, 0.29];
const GOLD: Rgb = [0.98, 0.78, 0.28];
const DARK: Rgb = [0.20, 0.19, 0.25];
const PURPLE: Rgb = [0.44, 0.32, 0.79];
const BLUE: Rgb = [0.25, 0.49, 0.90];

/// Draws it on his head. `at` moves the pen in his own measure: ten from his middle to his edge.
pub fn draw(hat: Hat, r: &Renderer, at: &dyn Fn(f32, f32, f32, f32), light: Rgb, a: f32) {
    let ball = |x: f32, y: f32, s: f32, c: Rgb| r.round(Rect::new(x - s, y - s, 2. * s, 2. * s), s, c, a);
    match hat {
        None => {}
        Bow => {
            at(5.4, -7.8, 0.45, 1.);
            r.shape(&[(0., 0.), (-4.2, -2.6), (-4.2, 2.6)], 1.2, RED, a);
            r.shape(&[(0., 0.), (4.2, -2.6), (4.2, 2.6)], 1.2, RED, a);
            ball(0., 0., 1.6, RED.map(|c| c * 0.78));
        }
        Headphones => {
            at(0., 0., 0., 1.);
            for side in [-1., 1.] {
                r.curve([(side * 9.6, -1.), (side * 9.4, -10.4), (0., -10.6)], 1.9, DARK.map(|c| c + 0.12), a);
                r.round(Rect::new(side * 9.6 - 2.1, -3.6, 4.2, 7.2), 2., DARK.map(|c| c + 0.12), a);
                r.round(Rect::new(side * 10.4 - 0.9, -2.2, 1.8, 4.4), 0.9, light, a);
            }
        }
        Party => {
            at(0.6, -7.2, 0.12, 1.);
            r.shape(&[(-4.4, 0.), (4.4, 0.), (0., -8.4)], 1., light, a);
            r.shape(&[(-3.5, -2.), (3.5, -2.), (2.7, -3.6), (-2.7, -3.6)], 0.2, WHITE, a * 0.9);
            r.shape(&[(-1.9, -5.2), (1.9, -5.2), (1.2, -6.5), (-1.2, -6.5)], 0.2, WHITE, a * 0.9);
            ball(0., -8.8, 1.6, GOLD);
        }
        Wizard => {
            at(0., -6.6, -0.08, 1.);
            r.shape(&[(-5., 0.), (5., 0.), (2.4, -5.6), (3.6, -8.4), (-0.6, -7.2)], 1.2, PURPLE, a);
            r.round(Rect::new(-8.4, -1.2, 16.8, 3.), 1.5, PURPLE.map(|c| c * 0.8), a);
            r.round(Rect::new(-5.2, -2.2, 10.4, 1.4), 0.6, GOLD, a);
            ball(0.9, -5.2, 0.9, GOLD);
        }
        Cap => {
            at(0., -5.6, 0.06, 1.);
            r.shape(&[(-7.2, 0.), (-6.4, -3.6), (-3.2, -6.), (3.2, -6.), (6.4, -3.6), (7.2, 0.)], 1.2, BLUE, a);
            r.round(Rect::new(-1., -1.4, 12.4, 2.7), 1.3, BLUE.map(|c| c * 0.76), a);
            ball(0., -6.6, 0.9, BLUE.map(|c| c * 0.76));
        }
        Crown => {
            at(0., -7.4, 0., 1.);
            r.shape(&[(-5.2, 0.), (5.2, 0.), (6., -5.4), (2.8, -2.9), (0., -6.6), (-2.8, -2.9), (-6., -5.4)], 0.8, GOLD, a);
            for (x, y, c) in [(-3., -0.6, RED), (0., -1., BLUE), (3., -0.6, RED)] {
                ball(x, y, 0.8, c);
            }
        }
        Santa => {
            at(0., -6.2, 0., 1.);
            r.shape(&[(-6., 0.), (6., 0.), (5.4, -4.), (8.2, -4.4), (3., -7.6), (-2.6, -5.8)], 1.2, RED, a);
            r.round(Rect::new(-7.6, -1.6, 15.2, 3.4), 1.7, WHITE, a);
            ball(8.4, -3.8, 1.8, WHITE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn earns_and_tells_once() {
        let mut t = Together::default();
        let date = |month| Local { month, ..crate::system::local() };
        assert!(t.news().is_none() && Bow.earned(&t) && !Santa.earned(&t));
        assert!(t.tick(1, &date(11)) && !t.tick(1, &date(11)) && t.days == 1);
        t.todos = 10;
        assert_eq!(t.news(), Some(Party));
        assert_eq!(t.news(), Option::None);
        (2..8).for_each(|d| _ = t.tick(d, &date(12)));
        assert_eq!((t.news(), t.news(), t.news()), (Some(Crown), Some(Santa), Option::None));
    }
}
