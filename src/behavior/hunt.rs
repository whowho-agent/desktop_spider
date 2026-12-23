//! У паука своя плеть. Её события никогда не попадают в счёт игрока.
use glam::Vec2;

use crate::input::WhipInput;
use crate::render::DrawList;
use crate::sim::{Creature, Pose};
use crate::whip::{skin::LeatherPalette, Whip, WhipEvent};

use super::Area;

const SIZE: f32 = 0.62;
const GRIP: f32 = 35.0;
const DISTANCE: f32 = GRIP + SIZE * 202.0;

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Notice,
    Fetch,
    Lift,
    Approach,
    Strike,
    Leave,
}

pub(super) struct Hunt {
    whip: Whip,
    events: Vec<WhipEvent>,
    target: Vec2,
    pickup: Vec2,
    stance: Vec2,
    stage: Stage,
    elapsed: f32,
    left: u8,
    next_hit: f32,
    debug_target: bool,
}

impl Hunt {
    pub fn new(pos: Vec2, target: Vec2, area: Area, count: u8, debug_target: bool) -> Self {
        let toward = (target - pos).normalize_or(Vec2::X);
        let side = toward.perp();
        let pickup = [side, -side, toward, -toward]
            .into_iter()
            .map(|dir| area.clamp(pos + dir * 110.0))
            .max_by(|a, b| a.distance_squared(pos).total_cmp(&b.distance_squared(pos)))
            .unwrap();
        // Ближайшая доступная позиция на окружности удара, включая цели у края экрана.
        let stance = (0..32)
            .map(|i| {
                let angle = std::f32::consts::TAU * i as f32 / 32.0;
                area.clamp(target - Vec2::from_angle(angle).rotate(toward) * DISTANCE)
            })
            .min_by(|a, b| {
                let cost =
                    |p: &Vec2| (p.distance(target) - DISTANCE).abs() * 20.0 + p.distance(pickup);
                cost(a).total_cmp(&cost(b))
            })
            .unwrap();
        let mut whip = Whip::new(pickup);
        whip.aim_at(pickup, target);
        whip.set_scale(SIZE, pickup);
        Self {
            whip,
            events: Vec::new(),
            target,
            pickup,
            stance,
            stage: Stage::Notice,
            elapsed: 0.0,
            left: count,
            next_hit: 0.45,
            debug_target,
        }
    }

    fn enter(&mut self, stage: Stage) {
        self.stage = stage;
        self.elapsed = 0.0;
    }

    pub fn step(&mut self, dt: f32, spider: &mut Creature) -> bool {
        self.elapsed += dt;
        let pos = spider.position();
        let t = self.elapsed;
        let mut hand = self.pickup;
        let mut holding = false;
        let mut goal = pos;
        let mut speed = 0.0;
        let mut face = self.target;
        let mut done = false;
        match self.stage {
            Stage::Notice => {
                if t >= 0.65 {
                    self.enter(Stage::Fetch);
                }
            }
            Stage::Fetch => {
                face = self.pickup;
                goal = self.pickup;
                speed = 320.0;
                if pos.distance(goal) < GRIP {
                    self.enter(Stage::Lift);
                }
            }
            Stage::Lift => {
                holding = true;
                hand = self
                    .pickup
                    .lerp(pos + spider.forward() * GRIP, (t / 0.45).min(1.0));
                if t >= 0.45 {
                    self.enter(Stage::Approach);
                }
            }
            Stage::Approach => {
                holding = true;
                goal = self.stance;
                speed = 410.0;
                hand = pos + spider.forward() * GRIP;
                if pos.distance(goal) < 6.0 {
                    self.enter(Stage::Strike);
                }
            }
            Stage::Strike => {
                holding = true;
                let dir = (self.target - pos).normalize_or(spider.forward());
                hand = pos + spider.forward().lerp(dir, (t / 0.35).min(1.0)) * GRIP;
                if t >= self.next_hit {
                    if self.left > 0 {
                        self.whip.strike_at(self.target);
                        self.left -= 1;
                        self.next_hit = t + 0.88;
                    } else {
                        self.pickup = hand;
                        self.enter(Stage::Leave);
                    }
                }
            }
            Stage::Leave => {
                goal = self.stance
                    + (self.stance - self.target).normalize_or(-spider.forward()) * 85.0;
                speed = 150.0;
                done = t >= 0.85;
            }
        }
        self.whip.aim_at(hand, self.target);
        self.whip
            .update(dt, hand, WhipInput::default(), None, &mut self.events);
        for event in self.events.drain(..) {
            if let WhipEvent::Crack { pos, dir, big } = event {
                self.whip.fx_mut().welt(pos, dir, big);
            }
        }
        let pose = if holding {
            Pose::Grip(self.whip.grip())
        } else {
            Pose::Normal
        };
        spider.autonomous(dt, goal, speed, face, pose);
        // Пользовательский пресет может вообще запретить движение.
        done || t > 30.0
    }

    pub fn draw(&self, list: &mut DrawList, pal: &LeatherPalette, light: Vec2, alpha: f32) {
        if self.debug_target {
            list.ring(self.target, 19.0, 1.5, [1.0, 0.13, 0.15, 0.85]);
            list.dot(self.target, 6.0, [1.0, 0.06, 0.1, 0.9]);
        }
        self.whip
            .draw(list, pal, light, self.stage != Stage::Notice, alpha);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Preset;

    #[test]
    fn delivers_requested_number_of_cracks_even_at_screen_edges() {
        let area = Area::new(Vec2::new(1200., 720.));
        let dt = 1. / 120.;
        for (target, count) in [
            (Vec2::new(2., 2.), 1),
            (Vec2::new(1198., 718.), 2),
            (area.size * 0.5, 3),
        ] {
            let mut spider = Creature::new(&Preset::default(), area.size * 0.5);
            let mut hunt = Hunt::new(spider.position(), target, area, count, false);
            let mut cracks = 0;
            let mut was_lit = false;
            for _ in 0..2400 {
                let done = hunt.step(dt, &mut spider);
                spider.keep_inside(area.min, area.max);
                let mut list = DrawList::default();
                hunt.whip.fx_mut().draw_cracks(&mut list);
                let lit = list
                    .shapes
                    .iter()
                    .any(|s| s.ring_width > 0. && Vec2::from(s.a).distance(target) < 0.1);
                if lit && !was_lit {
                    cracks += 1;
                }
                was_lit = lit;
                if done {
                    break;
                }
            }
            assert_eq!(hunt.left, 0);
            assert_eq!(cracks, count);
        }
    }
}
