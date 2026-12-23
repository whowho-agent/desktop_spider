//! Один планировщик на мир. Время идёт только с шагами симуляции.
//! Платформенный слой передаёт час и координаты, но не кадры рабочего стола.
mod hunt;

use crate::render::DrawList;
use crate::settings::{Behavior, Scene};
use crate::sim::{Creature, Pose, Silk};
use crate::whip::skin::LeatherPalette;
use glam::Vec2;
use hunt::Hunt;

const NIGHT_INTERVAL: f64 = 300.0;
const NIGHT_COOLDOWN: f64 = 1800.0;
const WEB_INTERVAL: f64 = 30.0;

#[derive(Clone, Copy)]
struct Area {
    size: Vec2,
    min: Vec2,
    max: Vec2,
}

impl Area {
    fn new(size: Vec2) -> Self {
        // Для прогулок оставляем место и для лап. Границы ручной игры задаёт World.
        let min = Vec2::splat(108.0).min(size * 0.5);
        Self {
            size,
            min,
            max: size - min,
        }
    }

    fn clamp(self, p: Vec2) -> Vec2 {
        p.clamp(self.min, self.max)
    }

    fn corner(self, p: Vec2) -> (Vec2, Vec2) {
        let inward = Vec2::new(
            if p.x < self.size.x * 0.5 { 1.0 } else { -1.0 },
            if p.y < self.size.y * 0.5 { 1.0 } else { -1.0 },
        );
        (self.size * (Vec2::ONE - inward) * 0.5, inward)
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Phase {
    Normal,
    Walk,
    Pause,
    Thread,
    ToCorner,
    Weave,
    ToTop,
    Swing,
    Hide,
    Look,
    Dance,
    Rest,
    Freeze,
    Bolt,
    Hunt,
}

impl Phase {
    fn night(self) -> bool {
        matches!(self, Self::Hide | Self::Look | Self::Dance | Self::Rest)
    }
    fn special(self) -> bool {
        self.night() || matches!(self, Self::Hunt | Self::Freeze | Self::Bolt)
    }
}

pub struct Director {
    config: Behavior,
    area: Area,
    rng: u32,
    phase: Phase,
    preview: Option<Scene>,
    requested: Option<Scene>,
    elapsed: f32,
    duration: f32,
    goal: Vec2,
    speed: f32,
    anchor: Vec2,
    links: u8,
    descent: bool,
    silk: Silk,
    hunt: Option<Box<Hunt>>,
    red: Option<Vec2>,
    hour: u8,
    last_cursor: Vec2,
    idle: f64,
    next_web: f64,
    next_night: f64,
    night_cooldown: f64,
    hunt_cooldown: f64,
}

impl Director {
    pub fn new(cursor: Vec2) -> Self {
        let config = Behavior::default();
        Self {
            config,
            area: Area::new(Vec2::ZERO),
            rng: 0x12ed5217,
            phase: Phase::Normal,
            preview: None,
            requested: None,
            elapsed: 0.0,
            duration: 0.0,
            goal: cursor,
            speed: 0.0,
            anchor: cursor,
            links: 0,
            descent: false,
            silk: Silk::default(),
            hunt: None,
            red: None,
            hour: 12,
            last_cursor: cursor,
            idle: 0.0,
            next_web: config.web_after as f64,
            next_night: NIGHT_INTERVAL,
            night_cooldown: 0.0,
            hunt_cooldown: 0.0,
        }
    }

    pub fn seed(&mut self, seed: u32) {
        self.rng = seed.max(1);
    }

    pub fn resize(&mut self, size: Vec2) {
        if size != self.area.size {
            self.area = Area::new(size);
            self.stop();
            self.silk = Silk::default();
            self.red = None;
        }
    }

    pub fn configure(&mut self, config: Behavior) {
        if self.config != config {
            self.config = config;
            self.next_web = config.web_after as f64;
            self.stop();
            self.red = None;
        }
    }

    pub fn reset(&mut self) {
        self.stop();
        self.silk = Silk::default();
        self.red = None;
        self.requested = None;
        self.activity();
    }

    pub fn set_hour(&mut self, hour: u8) {
        self.hour = hour;
    }

    pub fn preview(&mut self, scene: Scene) {
        self.requested = Some(scene);
    }

    pub fn previewing(&self) -> bool {
        self.requested.is_some() || self.preview.is_some()
    }

    pub fn stop_preview(&mut self) {
        self.requested = None;
        if self.preview.is_some() {
            self.stop();
            self.activity();
        }
    }

    pub fn wants_red(&self) -> bool {
        self.config.red
            && self.hunt_cooldown <= 0.0
            && !self.phase.special()
            && !self.previewing()
    }

    pub fn offer_red(&mut self, target: Vec2) {
        if self.wants_red() && target.is_finite() {
            self.red = Some(target.clamp(Vec2::ZERO, self.area.size));
        }
    }

    pub fn active(&self) -> bool {
        // Во время остановки на прогулке паук оглядывается и шевелит лапками.
        self.phase != Phase::Normal || self.requested.is_some()
    }

    fn rand(&mut self) -> f32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        (self.rng >> 8) as f32 / 16_777_216.0
    }

    fn chance(&mut self, probability: f32) -> bool {
        self.rand() < probability * self.config.frequency.multiplier()
    }

    fn enter(&mut self, phase: Phase) {
        if matches!(self.phase, Phase::ToCorner | Phase::Weave) && phase != Phase::Weave {
            self.silk.detach();
        }
        self.phase = phase;
        self.elapsed = 0.0;
    }

    fn stop(&mut self) {
        self.enter(Phase::Normal);
        self.hunt = None;
        self.preview = None;
    }

    fn activity(&mut self) {
        self.idle = 0.0;
        self.next_night = NIGHT_INTERVAL;
        self.next_web = self.config.web_after as f64;
    }

    fn destination(&mut self, pos: Vec2) -> Vec2 {
        // Несколько проб, чтобы паук у стены не выбирал тот же край.
        let mut best = pos;
        for _ in 0..4 {
            let dir = Vec2::from_angle(self.rand() * std::f32::consts::TAU);
            let d = 95.0 + self.rand() * 340.0;
            let p = self.area.clamp(pos + dir * d);
            if p.distance_squared(pos) > best.distance_squared(pos) {
                best = p;
            }
            if best.distance(pos) > 105.0 {
                break;
            }
        }
        best
    }

    fn start(&mut self, scene: Scene, pos: Vec2, red: Option<Vec2>) {
        match scene {
            Scene::Walk => {
                self.goal = self.destination(pos);
                self.speed = if self.rand() < 0.17 {
                    410.0
                } else {
                    65.0 + 105.0 * self.rand()
                };
                self.enter(Phase::Walk);
            }
            Scene::Trail | Scene::Bridge => {
                self.anchor = pos;
                self.goal = self.destination(pos);
                self.links = if scene == Scene::Trail { 1 } else { 4 };
                self.enter(Phase::Thread);
            }
            Scene::Corner => {
                let (corner, inward) = self.area.corner(pos);
                let size = (325.0 + self.rand() * 54.0).min(self.area.size.min_element() * 0.74);
                self.anchor = self.silk.corner(corner, inward, size, self.rng);
                self.goal = self.area.clamp(self.anchor + inward * 35.0);
                self.enter(Phase::ToCorner);
            }
            Scene::Descend | Scene::Hang => {
                self.descent = scene == Scene::Descend;
                self.anchor = Vec2::new(pos.x, 0.0);
                self.goal = if self.descent {
                    self.area.clamp(self.anchor)
                } else {
                    pos
                };
                self.enter(Phase::ToTop);
            }
            Scene::Night => {
                let (corner, inward) = self.area.corner(pos);
                self.goal = self.area.clamp(corner + inward * 135.0);
                if self.goal.distance(self.last_cursor) < 165.0 {
                    self.goal = self.area.size - self.goal;
                }
                self.enter(Phase::Hide);
            }
            Scene::Hunt => {
                let target = red.unwrap_or(self.area.size * Vec2::new(0.65, 0.42));
                let count = 1 + (self.rand() * 3.0) as u8;
                self.hunt = Some(Box::new(Hunt::new(
                    pos,
                    target,
                    self.area,
                    count,
                    red.is_none(),
                )));
                self.enter(Phase::Hunt);
            }
        }
    }

    fn schedule(&mut self, pos: Vec2) {
        let red = self.red.take();
        if let Some(scene) = self.requested.take() {
            self.stop();
            self.preview = Some(scene);
            self.start(scene, pos, None);
            return;
        }
        if self.preview.is_some() {
            return;
        }
        let night = !(8..20).contains(&self.hour);
        if !night && self.phase.night() {
            self.stop();
        }
        if self.idle >= self.next_night {
            self.next_night += NIGHT_INTERVAL;
            if self.config.night
                && night
                && self.night_cooldown <= 0.0
                && !self.phase.special()
                && self.chance(0.10)
            {
                self.night_cooldown = NIGHT_COOLDOWN;
                self.start(Scene::Night, pos, None);
                return;
            }
        }
        if let Some(target) = red {
            if self.wants_red() && self.chance(0.25) {
                self.hunt_cooldown = 300.0 + self.rand() as f64 * 600.0;
                self.start(Scene::Hunt, pos, Some(target));
                return;
            }
        }
        if !matches!(self.phase, Phase::Normal | Phase::Walk | Phase::Pause) {
            return;
        }
        if self.config.webs && self.idle >= self.next_web {
            self.next_web = self.idle + WEB_INTERVAL;
            if self.chance(0.35) {
                let options = [
                    Scene::Trail,
                    Scene::Bridge,
                    Scene::Corner,
                    Scene::Descend,
                    Scene::Hang,
                ];
                let idx = (self.rand() * options.len() as f32) as usize;
                self.start(options[idx], pos, None);
                return;
            }
        }
        if self.phase == Phase::Normal
            && self.config.walk
            && self.idle >= self.config.walk_after as f64
        {
            self.start(Scene::Walk, pos, None);
        }
    }

    pub fn update(&mut self, dt: f32, spider: &mut Creature, cursor: Vec2, manual: bool) {
        self.silk.update(dt);
        self.hunt_cooldown = (self.hunt_cooldown - dt as f64).max(0.0);
        self.night_cooldown = (self.night_cooldown - dt as f64).max(0.0);
        let moved = cursor != self.last_cursor;
        self.last_cursor = cursor;
        let pos = spider.position();
        if moved || manual || self.previewing() {
            self.activity();
        } else {
            self.idle += dt as f64;
        }
        // В меню можно выбрать другую анимацию, не сорвав текущую движением мыши.
        if moved && !self.previewing() {
            if self.phase.night() {
                self.enter(Phase::Freeze);
            } else if !self.phase.special() {
                self.stop();
            }
        }
        if manual || spider.reacting() {
            self.stop();
            self.red = None;
            self.requested = None;
            spider.update(dt, cursor);
            return;
        }
        self.schedule(pos);
        self.elapsed += dt;
        self.animate(dt, spider, cursor);
    }

    fn animate(&mut self, dt: f32, spider: &mut Creature, cursor: Vec2) {
        let pos = spider.position();
        let t = self.elapsed;
        let arrived = pos.distance(self.goal) < 7.0;
        let center = self.area.size * 0.5;
        match self.phase {
            Phase::Normal => spider.update(dt, cursor),
            Phase::Walk => {
                spider.autonomous(dt, self.goal, self.speed, self.goal, Pose::Normal);
                if arrived || t > 9.0 {
                    self.duration = 0.65 + self.rand() * 4.1;
                    self.anchor = pos + spider.forward() * 120.0;
                    self.enter(Phase::Pause);
                }
            }
            Phase::Pause => {
                let pose = if self.duration > 3.4 && t > 0.65 {
                    Pose::Freeze
                } else {
                    Pose::Look(t)
                };
                spider.autonomous(dt, pos, 0.0, self.anchor, pose);
                if t >= self.duration {
                    self.stop();
                }
            }
            Phase::Thread => {
                spider.autonomous(dt, self.goal, 135.0, self.goal, Pose::Normal);
                if arrived || t > 6.0 {
                    self.silk.thread(self.anchor, pos);
                    self.links -= 1;
                    if self.links == 0 {
                        self.stop();
                    } else {
                        self.anchor = pos;
                        self.goal = self.destination(pos);
                        self.elapsed = 0.0;
                    }
                }
            }
            Phase::ToCorner => {
                spider.autonomous(dt, self.goal, 295.0, self.anchor, Pose::Normal);
                if arrived {
                    self.enter(Phase::Weave);
                }
            }
            Phase::Weave => {
                let Some(tip) = self.silk.weave(dt, spider.forefeet()[1]) else {
                    self.stop();
                    return;
                };
                // Подойти к месту крепления, оставив вынос для рабочей лапки.
                // Держать узел перед собой, даже когда траектория пересекает
                // центр тела. Полностью сложить два разных по длине сегмента нельзя.
                let offset = (center - tip).normalize_or(Vec2::X) * 32.0;
                let margin = Vec2::splat(spider.weaving_margin()).min(self.area.size * 0.5);
                let goal = (tip + offset).clamp(margin, self.area.size - margin);
                spider.autonomous(dt, goal, 345.0, tip, Pose::Weave(tip));
            }
            Phase::ToTop => {
                spider.autonomous(dt, self.goal, 320.0, center, Pose::Normal);
                if arrived {
                    self.goal = spider.position();
                    self.enter(Phase::Swing);
                }
            }
            Phase::Swing => {
                let u = (t / 2.4).min(1.0);
                let drop = if self.descent {
                    (self.area.size.y * 0.45).min(330.0) * u * u * (3.0 - 2.0 * u)
                } else {
                    0.0
                };
                let length = self.goal.y + drop;
                let angle = (t * 3.6).sin() * 0.20 * (-0.23 * t).exp();
                let goal = self
                    .area
                    .clamp(self.anchor + Vec2::new(angle.sin(), angle.cos()) * length);
                spider.autonomous(dt, goal, 0.0, goal + Vec2::Y * 80.0, Pose::Hang(t));
                if t > 5.3 {
                    self.silk.thread(self.anchor, goal);
                    self.stop();
                }
            }
            Phase::Hide => {
                spider.autonomous(dt, self.goal, 345.0, center, Pose::Normal);
                if arrived {
                    self.enter(Phase::Look);
                }
            }
            Phase::Look => {
                spider.autonomous(dt, pos, 0.0, center, Pose::Look(t));
                if t >= 1.6 {
                    self.enter(Phase::Dance);
                }
            }
            Phase::Dance => {
                spider.autonomous(dt, pos, 0.0, center, Pose::Night(t));
                if t >= 5.0 {
                    let dir = spider.forward();
                    let [a, b] = spider.forefeet();
                    self.silk.burst(a.lerp(b, 0.5), dir);
                    self.enter(Phase::Rest);
                }
            }
            Phase::Rest => {
                spider.autonomous(dt, pos, 0.0, center, Pose::Rest(t));
                if t >= 3.0 {
                    self.stop();
                }
            }
            Phase::Freeze => {
                spider.autonomous(dt, pos, 0.0, pos, Pose::Freeze);
                if t >= 0.45 {
                    let away = (pos - cursor).normalize_or(Vec2::X);
                    self.goal = self.area.clamp(pos + away * 370.0);
                    if self.goal.distance(pos) < 120.0 {
                        self.goal = self.destination(pos);
                    }
                    self.enter(Phase::Bolt);
                }
            }
            Phase::Bolt => {
                spider.autonomous(dt, self.goal, 690.0, self.goal, Pose::Normal);
                if arrived || t >= 1.1 {
                    self.stop();
                }
            }
            Phase::Hunt => {
                if self.hunt.as_mut().is_none_or(|hunt| hunt.step(dt, spider)) {
                    self.stop();
                }
            }
        }
        // Гарантируем выход из переходной фазы с любым пользовательским пресетом.
        if self.elapsed > 30.0 && !matches!(self.phase, Phase::Hunt | Phase::Normal) {
            self.stop();
        }
    }

    pub fn draw_silk(&self, list: &mut DrawList, spider: &Creature, alpha: f32) {
        let foot = (self.phase == Phase::Weave).then(|| spider.forefeet_at(alpha)[1]);
        self.silk.draw(list, foot);
        if matches!(self.phase, Phase::Thread | Phase::Swing) {
            self.silk.tether(list, self.anchor, spider.position_at(alpha));
        }
    }

    pub fn draw_hunt(&self, list: &mut DrawList, pal: &LeatherPalette, light: Vec2, alpha: f32) {
        if let Some(hunt) = &self.hunt {
            hunt.draw(list, pal, light, alpha);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Preset;
    use crate::settings::{Leather, LightSide, Mode};
    use crate::world::World;

    const DT: f32 = 1.0 / 120.0;
    const C: Vec2 = Vec2::new(420.0, 320.0);

    fn setup() -> (Director, Creature) {
        let mut d = Director::new(C);
        d.resize(Vec2::new(1000., 625.));
        (d, Creature::new(&Preset::default(), C))
    }

    #[test]
    fn walks_on_timeout_in_both_modes_and_interrupts() {
        for game in [false, true] {
            let (mut d, mut spider) = setup();
            spider.set_game(game);
            for _ in 0..7199 {
                d.update(DT, &mut spider, C, false);
            }
            assert_eq!(d.phase, Phase::Normal);
            d.update(DT, &mut spider, C, false);
            assert_eq!(d.phase, Phase::Walk);
            d.update(DT, &mut spider, C + Vec2::X, false);
            assert_eq!(d.phase, Phase::Normal);
            assert_eq!(d.idle, 0.0);
        }
    }

    #[test]
    fn night_boundaries_retry_and_cooldown() {
        for (hour, valid) in [(7, true), (8, false), (19, false), (20, true), (0, true)] {
            let (mut d, _) = setup();
            d.configure(Behavior {
                walk: false,
                webs: false,
                ..Default::default()
            });
            d.set_hour(hour);
            d.seed(1); // первый розыгрыш успешен
            d.idle = 299.99;
            d.schedule(C);
            assert!(!d.phase.night());
            d.idle = 300.0;
            d.schedule(C);
            assert_eq!(d.phase.night(), valid);
            assert_eq!(d.next_night, 600.0);
            if valid {
                assert_eq!(d.night_cooldown, 1800.0);
                d.set_hour(8);
                d.schedule(C);
                assert_eq!(d.phase, Phase::Normal);
                d.set_hour(21);
                d.idle = 600.;
                d.seed(1);
                d.schedule(C);
                assert_eq!(d.phase, Phase::Normal);
            }
        }
    }

    #[test]
    fn startled_spider_freezes_then_runs_even_if_cursor_keeps_moving() {
        let (mut d, mut spider) = setup();
        d.set_hour(22);
        d.start(Scene::Night, C, None);
        for _ in 0..420 {
            d.update(DT, &mut spider, C, false);
        }
        assert_eq!(d.phase, Phase::Dance);
        let before = spider.position();
        for i in 1..40 {
            d.update(DT, &mut spider, C + Vec2::X * i as f32, false);
        }
        assert_eq!(d.phase, Phase::Freeze);
        assert_eq!(spider.position(), before);
        for i in 40..94 {
            d.update(DT, &mut spider, C + Vec2::X * i as f32, false);
        }
        assert_eq!(d.phase, Phase::Bolt);
        assert!(spider.position().distance(before) > 30.);
    }

    #[test]
    fn preview_can_be_restarted_replaced_and_cancelled() {
        let (mut d, mut spider) = setup();
        d.preview(Scene::Night);
        assert!(d.previewing());
        d.stop_preview();
        d.update(DT, &mut spider, C, false);
        assert_eq!(d.phase, Phase::Normal);
        d.preview(Scene::Night);
        for i in 0..420 {
            d.update(DT, &mut spider, C + Vec2::X * i as f32, false);
        }
        assert_eq!(d.phase, Phase::Dance);
        d.preview(Scene::Night);
        d.update(DT, &mut spider, C, false);
        assert!(matches!(d.phase, Phase::Hide | Phase::Look));
        d.preview(Scene::Hunt);
        d.update(DT, &mut spider, C, false);
        assert!(d.hunt.is_some());
        d.stop_preview();
        assert!(d.hunt.is_none());
        assert!(!d.previewing());
        assert_eq!(d.phase, Phase::Normal);
        assert_eq!(d.idle, 0.0);
    }

    #[test]
    fn preview_stop_leaves_automatic_scenes_alone() {
        let (mut d, _) = setup();
        d.start(Scene::Walk, C, None);
        d.stop_preview();
        assert_eq!(d.phase, Phase::Walk);
    }

    #[test]
    fn independent_webs_and_red_are_gated() {
        let (mut d, _) = setup();
        d.configure(Behavior {
            walk: false,
            ..Default::default()
        });
        d.seed(1);
        d.idle = 179.99;
        d.schedule(C);
        assert_eq!(d.phase, Phase::Normal);
        d.idle = 180.;
        d.schedule(C);
        assert_ne!(d.phase, Phase::Normal);
        assert!(!d.wants_red());
        d.configure(Behavior {
            red: true,
            ..Default::default()
        });
        d.seed(1);
        d.offer_red(C);
        d.schedule(C);
        assert_eq!(d.phase, Phase::Hunt);
        assert!((300.0..=900.0).contains(&d.hunt_cooldown));
        d.reset();
        assert!(!d.wants_red());
    }

    #[test]
    fn disabling_red_invalidates_pending_targets_and_preview_needs_no_screen() {
        let (mut d, mut spider) = setup();
        let enabled = Behavior {
            red: true,
            ..Default::default()
        };
        d.configure(enabled);
        d.seed(1);
        d.offer_red(C);
        d.configure(Behavior::default());
        d.configure(enabled);
        d.update(DT, &mut spider, C, false);
        assert_eq!(d.phase, Phase::Normal);
        d.preview(Scene::Hunt);
        assert!(!d.wants_red());
        d.update(DT, &mut spider, C, false);
        assert_eq!(d.phase, Phase::Hunt);
        assert!(!d.wants_red());
        d.configure(Behavior::default());
        assert_eq!(d.phase, Phase::Normal);
        assert!(!d.wants_red());
    }

    #[test]
    fn every_preset_reaches_the_last_knot() {
        for preset in [
            include_str!("../../presets/spider.toml"),
            include_str!("../../presets/blue3.toml"),
            include_str!("../../presets/tentacle.toml"),
            include_str!("../../presets/harvestman.toml"),
            include_str!("../../presets/octopus.toml"),
        ] {
            let p: Preset = toml::from_str(preset).unwrap();
            for (seed, cursor) in [
                (0x12ed5217, Vec2::new(280., 245.)),
                (45, C),
                (56123, Vec2::new(825., 155.)),
                (98420105, Vec2::new(755., 450.)),
            ] {
                let mut world = World::new(
                    &p,
                    Mode::Spider,
                    Leather::Natural,
                    LightSide::Left,
                    1.0,
                    cursor,
                );
                world.set_bounds(Vec2::new(1000., 625.));
                world.director.seed(seed);
                world.director.preview(Scene::Corner);
                for _ in 0..4200 {
                    world.step(DT, cursor, Default::default());
                    if world.director.phase == Phase::Normal {
                        break;
                    }
                }
                assert!(
                    world.director.silk.completed(),
                    "seed {seed}, legs {:?}",
                    p.legs.segments
                );
            }
        }
    }

    #[test]
    fn every_preview_finishes_and_draws_finite_geometry_without_scoring() {
        for scene in [
            Scene::Walk,
            Scene::Trail,
            Scene::Bridge,
            Scene::Corner,
            Scene::Descend,
            Scene::Hang,
            Scene::Night,
            Scene::Hunt,
        ] {
            let preset = Preset::default();
            let mut world = World::new(
                &preset,
                Mode::Game,
                Leather::Natural,
                LightSide::Left,
                1.0,
                C,
            );
            world.set_bounds(Vec2::new(1000., 625.));
            world.director.preview(scene);
            let mut list = DrawList::default();
            let mut longest = 0;
            for step in 0..4200 {
                let cursor = C + Vec2::X * (step % 200) as f32;
                world.step(DT, cursor, Default::default());
                if step == 1 {
                    assert!(world.director.previewing(), "{scene:?}");
                }
                if step % 8 == 0 {
                    list.clear();
                    world.draw(&mut list, &preset, C, false, false, 0.5);
                    longest = longest.max(list.shapes.len());
                    assert!(list.shapes.iter().all(|s| s
                        .a
                        .iter()
                        .chain(s.b.iter())
                        .all(|v| v.is_finite())));
                }
                if world.director.phase == Phase::Normal {
                    break;
                }
            }
            assert_eq!(world.director.phase, Phase::Normal, "{scene:?}");
            assert!(!world.director.previewing());
            assert!(longest > 0);
            if scene == Scene::Hunt {
                assert!(longest > 200);
            }
            assert_eq!((world.hits, world.strikes), (0, 0));
        }
    }
}
