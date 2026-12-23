//! Мир без окна и платформы: паук, плеть, режим и счёт. Общий для приложения (`app.rs`)
//! и записи гифок (`record.rs`), поэтому поведение в них совпадает.

use glam::Vec2;

use crate::behavior::Director;
use crate::config::Preset;
use crate::input::WhipInput;
use crate::render::DrawList;
use crate::settings::{Leather, LightSide, Mode};
use crate::whip::skin::{leather_palette, LeatherPalette};
use crate::sim::Creature;
use crate::whip::{Whip, WhipEvent};

pub struct World {
    pub creature: Creature,
    pub director: Director,
    pub whip: Whip,
    mode: Mode,
    /// Вид плети: палитра кожи и сторона света.
    pal: LeatherPalette,
    pub light: LightSide,
    events: Vec<WhipEvent>,
    /// Счёт текущей сессии режима: попадания и удары.
    pub hits: u32,
    pub strikes: u32,
    /// Последний щелчок (для отладки записи).
    pub last_crack: Option<Vec2>,
    /// Край экрана для паука: `None` — без ограничений.
    bounds: Option<(Vec2, Vec2)>,
}

impl World {
    pub fn new(preset: &Preset, mode: Mode, leather: Leather, light: LightSide, whip_size: f32, cursor: Vec2) -> Self {
        let mut creature = Creature::new(preset, cursor);
        creature.set_game(mode == Mode::Game);
        let mut whip = Whip::new(cursor);
        whip.set_scale(whip_size, cursor);
        Self { creature, director: Director::new(cursor), whip, mode, pal: leather_palette(leather), light, events: Vec::new(), hits: 0, strikes: 0, last_crack: None, bounds: None }
    }

    #[allow(dead_code)]
    pub fn mode(&self) -> Mode {
        self.mode
    }

    pub fn set_leather(&mut self, leather: Leather) {
        self.pal = leather_palette(leather);
    }

    /// Смена режима сбрасывает счёт и эффекты.
    pub fn set_mode(&mut self, mode: Mode) {
        if mode == self.mode {
            return;
        }
        self.mode = mode;
        self.creature.set_game(mode == Mode::Game);
        self.creature.cancel_reaction();
        self.whip.cancel();
        self.director.reset();
        self.events.clear();
        self.last_crack = None;
        self.hits = 0;
        self.strikes = 0;
    }

    /// Видимая область (pt). Паук держится внутри с отступом, чтобы его ноги не уходили за край.
    pub fn set_bounds(&mut self, size: Vec2) {
        self.director.resize(size);
        const MARGIN: f32 = 60.0;
        let m = Vec2::splat(MARGIN).min(size * 0.5);
        self.bounds = Some((m, size - m));
    }

    /// Шаг симуляции. Возвращает `true`, если изменился счёт.
    pub fn step(&mut self, dt: f32, cursor: Vec2, input: WhipInput) -> bool {
        if self.mode != Mode::Whip {
            self.creature.snapshot();
            let manual = self.mode == Mode::Game && (input.held || self.whip.is_animating());
            self.director.update(dt, &mut self.creature, cursor, manual);
            if let Some((min, max)) = self.bounds {
                self.creature.keep_inside(min, max);
            }
        }
        if self.mode == Mode::Spider || (!input.held && !self.whip.is_animating()) {
            return false;
        }
        let target = (self.mode == Mode::Game).then(|| self.creature.position());
        self.whip.update(dt, cursor, input, target, &mut self.events);

        let mut score_changed = false;
        for ev in self.events.drain(..) {
            match ev {
                WhipEvent::Crack { pos, dir, big } => {
                    self.strikes += 1;
                    self.last_crack = Some(pos);
                    score_changed = true;
                    match self.mode {
                        Mode::Game => {
                            if self.creature.strike(pos, big) {
                                self.hits += 1;
                            }
                        }
                        Mode::Whip => self.whip.fx_mut().welt(pos, dir, big),
                        Mode::Spider => {}
                    }
                }
                WhipEvent::Caught => {
                    self.creature.grab();
                    self.strikes += 1;
                    self.hits += 1;
                    score_changed = true;
                }
                WhipEvent::Hold { pos } => self.creature.hold_at(pos),
                WhipEvent::Released => self.creature.release(cursor),
            }
        }
        score_changed
    }

    /// Игра меняет цель даже при неподвижном курсоре и без автономной сцены.
    pub fn spider_animating(&self) -> bool {
        self.mode != Mode::Whip
            && (self.director.active() || self.creature.reacting() || self.creature.is_moving())
    }

    /// Идёт ли анимация плети (удар, захват, догорающие эффекты).
    pub fn whip_animating(&self) -> bool {
        self.mode != Mode::Spider && self.whip.is_animating()
    }

    /// `whip_visible` — плеть вместо курсора (хоткей зажат); эффекты рисуются всегда.
    /// `alpha` — доля шага физики для интерполяции паука, нити и плети.
    pub fn draw(&self, list: &mut DrawList, preset: &Preset, cursor: Vec2, whip_visible: bool, debug: bool, alpha: f32) {
        // Кольцо остановки вокруг курсора — только в отладке, как цели ступней.
        if debug && self.mode != Mode::Whip {
            list.ring(cursor, preset.body.stop_radius, 1.0, preset.color_ring);
        }
        if self.mode != Mode::Whip {
            self.director.draw_silk(list, &self.creature, alpha);
            self.creature.draw(list, debug, alpha);
            self.director.draw_hunt(list, &self.pal, self.light.dir(), alpha);
        }
        if self.mode != Mode::Spider {
            self.whip.draw(list, &self.pal, self.light.dir(), whip_visible, alpha);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Scene;

    const DT: f32 = 1.0 / 120.0;
    const CURSOR: Vec2 = Vec2::new(700., 500.);

    fn game() -> World {
        let mut world = World::new(&Preset::default(), Mode::Game, Leather::Natural, LightSide::Left, 2., CURSOR);
        world.set_bounds(Vec2::new(1440., 960.));
        world
    }

    #[test]
    fn movement_keeps_rendering_with_a_stationary_cursor() {
        let mut world = game();
        let mut moving = false;
        for i in 0..720 {
            let before = world.creature.position();
            world.step(DT, CURSOR, WhipInput::default());
            if i > 180 && before.distance(world.creature.position()) > 0.1 {
                moving = true;
                assert!(world.spider_animating());
            }
        }
        assert!(moving);
        world.set_mode(Mode::Spider);
        for _ in 0..1200 {
            world.step(DT, CURSOR, WhipInput::default());
        }
        assert!(!world.spider_animating());
        world.director.preview(Scene::Corner);
        assert!(world.spider_animating());
        world.set_mode(Mode::Whip);
        assert!(!world.spider_animating());
    }

    #[test]
    fn partial_frames_interpolate_body_and_front_legs_without_changing_physics() {
        let mut world = game();
        for _ in 0..30 {
            world.step(DT, CURSOR, WhipInput::default());
        }
        let start = world.creature.position();
        let feet = world.creature.forefeet();
        world.step(DT, CURSOR, WhipInput::default());
        let spider = &world.creature;
        let end = spider.position();
        assert!(start.distance(end) > 1.);
        assert_eq!(spider.position_at(0.0), start);
        assert_eq!(spider.position_at(0.5), start.lerp(end, 0.5));
        assert_eq!(spider.forefeet_at(0.0), feet);
        for (i, foot) in feet.iter().enumerate() {
            assert_eq!(spider.forefeet_at(0.5)[i], foot.lerp(spider.forefeet()[i], 0.5));
        }
        assert_eq!(spider.position(), end);
    }

    fn catch(world: &mut World) {
        for i in 0..250 {
            world.step(DT, CURSOR, WhipInput { held: true, lmb: false, rmb: i < 150 });
            if world.hits > 0 { break; }
        }
        assert!(world.creature.reacting());
        assert_eq!((world.hits, world.strikes), (1, 1));
    }

    #[test]
    fn lasso_counts_once_through_release() {
        let mut world = game();
        catch(&mut world);
        for _ in 0..400 {
            world.step(DT, CURSOR, WhipInput {held:true, ..Default::default()});
        }
        assert!(!world.creature.reacting());
        assert_eq!((world.hits, world.strikes), (1, 1));
    }

    #[test]
    fn switching_while_caught_restores_chase_and_discards_old_whip() {
        let mut world = game();
        catch(&mut world);
        world.set_mode(Mode::Spider);
        assert!(!world.creature.reacting());
        let target = Vec2::new(1200.,500.);
        for _ in 0..600 {
            world.step(DT, target, WhipInput::default());
        }
        assert!(world.creature.position().distance(target) < 70.);
        world.set_mode(Mode::Game);
        for _ in 0..160 {
            world.step(DT, target, WhipInput {held:true, ..Default::default()});
        }
        assert!(!world.creature.reacting());
        assert_eq!((world.hits, world.strikes), (0, 0));
    }

    #[test]
    fn player_overrides_scenes_and_whip_only_never_starts_them() {
        let mut world = game();
        world.director.preview(Scene::Hunt);
        world.step(DT, CURSOR, WhipInput::default());
        assert!(world.director.active());
        world.step(DT, CURSOR, WhipInput {held:true, ..Default::default()});
        assert!(!world.director.active());
        world.set_mode(Mode::Whip);
        for _ in 0..10_000 {
            world.step(DT, CURSOR, WhipInput::default());
        }
        assert!(!world.director.active());
    }
}
