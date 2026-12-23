//! Серебристые нити для плетения, подвеса и коротких струй.
use std::collections::VecDeque;
use std::f32::consts::PI;
mod web;
use web::Web;

use glam::Vec2;

use super::body::smoothstep;
use crate::render::DrawList;

const SILVER: [f32; 3] = [0.83, 0.9, 0.96];
const THREAD_LIMIT: usize = 24;
const WEB_LIMIT: usize = 3;
const JET_LIMIT: usize = 18;
const THREAD_LIFE: f32 = 18.0;
const WEB_LIFE: f32 = 30.0;
const JET_LIFE: f32 = 1.65;

#[derive(Default)]
pub struct Silk {
    threads: VecDeque<Thread>,
    webs: VecDeque<Web>,
    jets: VecDeque<Jet>,
    osc_time: f32,
}

struct Thread {
    a: Vec2,
    b: Vec2,
    age: f32,
}

struct Jet {
    origin: Vec2,
    velocity: Vec2,
    delay: f32,
    age: f32,
}

impl Silk {
    pub fn update(&mut self, dt: f32) {
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        self.osc_time = (self.osc_time + dt).rem_euclid(5.0);
        for thread in &mut self.threads {
            thread.age += dt;
        }
        self.threads.retain(|thread| thread.age < THREAD_LIFE);
        for web in &mut self.webs {
            web.update(dt);
        }
        self.webs.retain(Web::alive);
        for jet in &mut self.jets {
            jet.age += dt;
        }
        self.jets.retain(|jet| jet.age < JET_LIFE);
    }

    /// Оставляет тонкое соединение между двумя точками.
    pub fn thread(&mut self, a: Vec2, b: Vec2) {
        if valid_span(a, b) {
            push_bounded(&mut self.threads, Thread { a, b, age: 0.0 }, THREAD_LIMIT);
        }
    }

    pub fn corner(&mut self, corner: Vec2, inward: Vec2, size: f32, seed: u32) -> Vec2 {
        let web = Web::new(corner, inward, size, seed);
        let start = web.start();
        push_bounded(&mut self.webs, web, WEB_LIMIT);
        start
    }

    #[cfg(test)]
    pub fn completed(&self) -> bool {
        self.webs.back().is_some_and(Web::complete)
    }

    pub fn weave(&mut self, dt: f32, foot: Vec2) -> Option<Vec2> {
        self.webs.back_mut()?.guide(dt, foot)
    }

    /// На оборванной работе остаются только закреплённые участки.
    pub fn detach(&mut self) {
        if let Some(web) = self.webs.back_mut() {
            web.detach();
        }
    }

    /// Несколько коротких струй, вылетающих веером с небольшим разбросом по времени.
    pub fn burst(&mut self, origin: Vec2, dir: Vec2) {
        if !origin.is_finite() || !dir.is_finite() {
            return;
        }
        let dir = dir.try_normalize().unwrap_or(-Vec2::Y);
        for (i, (angle, speed)) in [
            (-0.12, 340.0),
            (0.28, 265.0),
            (-0.43, 210.0),
            (0.55, 175.0),
            (0.06, 290.0),
        ]
        .into_iter()
        .enumerate()
        {
            let jet = Jet {
                origin,
                velocity: dir.rotate(Vec2::from_angle(angle)) * speed,
                delay: [0.0, 0.025, 0.11, 0.15, 0.24][i],
                age: 0.0,
            };
            push_bounded(&mut self.jets, jet, JET_LIMIT);
        }
    }

    /// Нить текущего подвеса или следа. Не создаёт запись в истории.
    pub fn tether(&self, list: &mut DrawList, a: Vec2, b: Vec2) {
        if valid_span(a, b) {
            draw_span(list, a, b, self.osc_time, 0.60, 0.9);
        }
    }

    pub fn draw(&self, list: &mut DrawList, foot: Option<Vec2>) {
        for web in &self.webs {
            web.draw(list, foot);
        }
        for thread in &self.threads {
            let alpha = 0.48 * (1.0 - smoothstep(THREAD_LIFE * 0.4, THREAD_LIFE, thread.age));
            draw_span(list, thread.a, thread.b, thread.age, alpha, 0.85);
        }
        for jet in &self.jets {
            jet.draw(list);
        }
    }
}

impl Jet {
    fn draw(&self, list: &mut DrawList) {
        let t = self.age - self.delay;
        if t <= 0.0 {
            return;
        }
        let head = 0.62 * (1.0 - (-4.5 * t).exp());
        let tail = head * smoothstep(0.20, 1.32, t);
        let alpha = 0.94 * (1.0 - smoothstep(0.3, JET_LIFE - self.delay, t));
        let across = self.velocity.normalize_or_zero().perp();
        let curve = |s: f32| {
            self.origin
                + self.velocity * s
                + Vec2::Y * (220.0 * s * s)
                + across * ((35.0 * s - 5.0 * t).sin() * 17.0 * s)
        };
        let mut last = curve(tail);
        for i in 1..=8 {
            let point = curve(tail + (head - tail) * i as f32 / 8.0);
            list.segment(last, point, 1.9 - i as f32 * 0.1, silver(alpha));
            last = point;
        }
        let radius = 2.15 * (1.0 - smoothstep(0.35, 1.25, t));
        if radius > 0.0 {
            list.dot(last, radius, silver(alpha));
        }
    }
}

fn draw_span(list: &mut DrawList, a: Vec2, b: Vec2, time: f32, alpha: f32, width: f32) {
    let line = b - a;
    let length = line.length();
    let across = line.normalize_or_zero().perp();
    let sag = (length * 0.065).min(24.0);
    let wave = (length * 0.025).min(5.0);
    let samples = ((length / 32.0).ceil() as usize).clamp(5, 24);
    let mut last = a;
    for i in 1..samples {
        let s = i as f32 / samples as f32;
        let sway = (2.4 * PI * time - 5.0 * s).sin() * wave;
        let shape = 4.0 * s * (1.0 - s);
        let point = a.lerp(b, s) + (Vec2::Y * sag + across * sway) * shape;
        list.segment(last, point, width, silver(alpha));
        last = point;
    }
    list.segment(last, b, width, silver(alpha));
}

fn silver(alpha: f32) -> [f32; 4] {
    [SILVER[0], SILVER[1], SILVER[2], alpha]
}

fn valid_span(a: Vec2, b: Vec2) -> bool {
    let distance = a.distance_squared(b);
    distance.is_finite() && distance > 0.25
}

fn push_bounded<T>(items: &mut VecDeque<T>, item: T, limit: usize) {
    if items.len() == limit {
        items.pop_front();
    }
    items.push_back(item);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_moving_foot_can_weave_and_interruption_keeps_the_knots() {
        let mut silk = Silk::default();
        let mut foot = silk.corner(Vec2::ZERO, Vec2::ONE, 320.0, 7);
        let mut list = DrawList::default();
        silk.update(5.0);
        silk.draw(&mut list, None);
        assert!(list.shapes.is_empty());
        for _ in 0..290 {
            foot = silk.weave(1. / 120., foot).unwrap();
        }
        silk.detach();
        silk.draw(&mut list, None);
        let count = list.shapes.len();
        assert!(count > 0);
        assert!(silk.weave(1. / 120., foot).is_none());
        silk.update(12.0);
        list.clear();
        silk.draw(&mut list, None);
        assert_eq!(list.shapes.len(), count);
        silk.update(WEB_LIFE);
        list.clear();
        silk.draw(&mut list, None);
        assert!(list.shapes.is_empty());
    }

    #[test]
    fn silk_keeps_bounded_history_and_tether_does_not_accumulate() {
        let a = Vec2::ZERO;
        let b = Vec2::new(200.0, 0.0);
        let mut silk = Silk::default();
        for _ in 0..64 {
            silk.thread(a, b);
            silk.corner(a, Vec2::ONE, 120.0, 42);
            silk.burst(a, Vec2::X);
        }
        assert_eq!(silk.threads.len(), THREAD_LIMIT);
        assert_eq!(silk.webs.len(), WEB_LIMIT);
        assert_eq!(silk.jets.len(), JET_LIMIT);

        let mut list = DrawList::default();
        silk.tether(&mut list, a, b);
        assert_eq!(list.shapes[0].a, a.to_array());
        assert_eq!(list.shapes.last().unwrap().b, b.to_array());
        assert!(list.shapes.iter().any(|shape| shape.b[1] > 1.0));
        assert_eq!(silk.threads.len(), THREAD_LIMIT);
        silk.update(JET_LIFE);
        assert!(silk.jets.is_empty());
        silk.update(WEB_LIFE);
        assert!(silk.threads.is_empty() && silk.webs.is_empty());
    }
}
