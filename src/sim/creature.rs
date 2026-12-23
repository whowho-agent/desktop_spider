use glam::Vec2;

use super::body::{smoothstep, Body};
use super::draw::{draw_leg, flash_color};
use super::gait::{leg_index, plan_steps};
use super::leg::Leg;
use super::Pose;
use crate::config::Preset;
use crate::render::DrawList;

// --- Константы игры с плетью ---
/// Радиус попадания по телу: обычный щелчок / усиленный.
const HIT_RADIUS: f32 = 42.0;
const HIT_RADIUS_BIG: f32 = 55.0;
/// Оглушение после удара и после захлёста, с.
const STUN_TIME: f32 = 0.45;
const RELEASE_STUN_TIME: f32 = 0.2;
/// Толчок тела от удара, pt/с, и его затухание, 1/с.
const KICK_SPEED: f32 = 300.0;
const KICK_DECAY: f32 = 7.0;
/// Бегство: длительность, с; скорость в долях `max_speed` (в начале → в конце).
const FLEE_TIME: f32 = 1.4;
const FLEE_SPEED: f32 = 2.2;
const FLEE_SPEED_END: f32 = 1.0;
/// Множитель ускорения на бегстве и увороте.
const BURST_ACCEL: f32 = 2.5;
/// Вспышка красным, с.
const FLASH_TIME: f32 = 0.4;
/// Дрыгание поджатых ног: частота, рад/с, и амплитуда, рад.
const WIGGLE_HELD: (f32, f32) = (30.0, 0.35);
const WIGGLE_STUN: (f32, f32) = (45.0, 0.12);
/// «Игра»: кольцо вокруг курсора, pt.
const RING_MIN: f32 = 250.0;
const RING_MAX: f32 = 400.0;
const GOAL_R: (f32, f32) = (275.0, 375.0);
/// Разброс угла новой цели от текущего пеленга, рад.
const GOAL_SPREAD: f32 = 0.9;
/// Интервал смены цели, с.
const GOAL_INTERVAL: (f32, f32) = (1.5, 3.5);
/// Крейсерская скорость в «Игре» (доля `max_speed`), когда кольцо соблюдено.
const GAME_CRUISE: f32 = 0.45;
/// Уворот: порог скорости курсора, pt/с; дальность; cos угла «летит на паука».
const DODGE_CURSOR_SPEED: f32 = 900.0;
const DODGE_RANGE: f32 = 260.0;
const DODGE_COS: f32 = 0.6;
const DODGE_TIME: f32 = 0.3;
const DODGE_SPEED: f32 = 2.0;
const DODGE_COOLDOWN: f32 = 0.45;
/// Сглаживание оценки скорости курсора, 1/с.
const CURSOR_VEL_RATE: f32 = 30.0;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    /// Погоня (Паук) или держим дистанцию (Игра).
    Normal,
    /// Оглушён: ноги поджаты, тело дёрнуто толчком; потом бегство от `from`.
    Stunned { t: f32, dur: f32, from: Vec2 },
    Flee { t: f32, from: Vec2 },
    /// Пойман захлёстом: позицию задаёт `hold_at`.
    Held,
}

pub struct Creature {
    preset: Preset,
    /// Край экрана (из `keep_inside`); `None` — без ограничений.
    bounds: Option<(Vec2, Vec2)>,
    body: Body,
    previous_body: Body,
    body_offset: Vec2,
    body_tilt: f32,
    night: Option<f32>,
    legs: Vec<Leg>,
    front_pair: usize,
    /// Буфер порядка шагов для `plan_steps` (без аллокаций в тике).
    order: Vec<usize>,
    mode: Mode,
    game: bool,
    /// Цель на кольце: угол вокруг курсора, радиус, время до смены.
    goal_angle: f32,
    goal_r: f32,
    goal_timer: f32,
    /// Оценка скорости курсора по последовательным `target`.
    prev_target: Option<Vec2>,
    cursor_vel: Vec2,
    /// Уворот: оставшееся время, направление, перезарядка.
    dodge_t: f32,
    dodge_dir: Vec2,
    dodge_cd: f32,
    /// Вспышка 1 → 0.
    flash: f32,
    wiggle: f32,
    hold: Option<Vec2>,
    rng: u32,
}

impl Creature {
    pub fn new(preset: &Preset, pos: Vec2) -> Self {
        Self::with_body(preset, Body::new(pos))
    }

    fn with_body(preset: &Preset, body: Body) -> Self {
        let pairs = preset.legs.spread_deg.len().min(preset.legs.hip_along.len());
        let mut legs = Vec::with_capacity(pairs * 2);
        for pair in 0..pairs {
            for side in [-1.0, 1.0] {
                legs.push(Leg::new(pair, side, &body, &preset.body, &preset.legs));
                debug_assert_eq!(legs.len() - 1, leg_index(pair, side));
            }
        }
        let order = Vec::with_capacity(legs.len());
        let front_pair = preset.legs.hip_along.iter().take(pairs).enumerate()
            .max_by(|(_, a), (_, b)| a.total_cmp(b))
            .map_or(0, |(pair, _)| pair);
        let rng = (body.pos.x.to_bits() ^ body.pos.y.to_bits().rotate_left(16)) | 1;
        Self {
            preset: preset.clone(),
            body,
            previous_body: body,
            body_offset: Vec2::ZERO,
            body_tilt: 0.0,
            night: None,
            legs,
            front_pair,
            order,
            mode: Mode::Normal,
            game: false,
            goal_angle: 0.0,
            goal_r: 0.5 * (GOAL_R.0 + GOAL_R.1),
            goal_timer: 0.0,
            prev_target: None,
            cursor_vel: Vec2::ZERO,
            dodge_t: 0.0,
            dodge_dir: Vec2::ZERO,
            dodge_cd: 0.0,
            bounds: None,
            flash: 0.0,
            wiggle: 0.0,
            hold: None,
            rng: rng ^ 0x9e37_79b9,
        }
    }

    /// Смена пресета на лету: тело (позиция, курс, скорость) сохраняется, ноги пересобираются.
    pub fn set_preset(&mut self, preset: &Preset) {
        let (mode, game, flash) = (self.mode, self.game, self.flash);
        *self = Self::with_body(preset, self.body);
        (self.mode, self.game, self.flash) = (mode, game, flash);
    }

    // --- Игра с плетью ---

    /// Центр тела.
    pub fn position(&self) -> Vec2 {
        self.body.pos
    }

    pub fn forward(&self) -> Vec2 {
        self.body.forward()
    }

    /// Рабочая лапка должна дотягиваться до края даже у коротконогих пресетов.
    pub fn weaving_margin(&self) -> f32 {
        (0.68 * self.preset.legs.segments.iter().sum::<f32>()).min(101.0)
    }

    /// Фактические концы передних лапок после решения IK.
    pub fn forefeet(&self) -> [Vec2; 2] {
        self.forefeet_at(1.0)
    }

    pub fn forefeet_at(&self, alpha: f32) -> [Vec2; 2] {
        std::array::from_fn(|side| {
            self.legs.get(2 * self.front_pair + side)
                .map_or(self.body.pos, |leg| leg.joint_at(leg.joints.len() - 1, alpha))
        })
    }

    /// Предыдущая поза нужна только для отрисовки между шагами физики.
    pub fn snapshot(&mut self) {
        self.previous_body = self.visual_body();
        for leg in &mut self.legs {
            leg.snapshot();
        }
    }

    pub fn position_at(&self, alpha: f32) -> Vec2 {
        self.previous_body.pos.lerp(self.visual_body().pos, alpha)
    }

    pub fn reacting(&self) -> bool {
        self.mode != Mode::Normal
    }

    pub fn is_moving(&self) -> bool {
        // При плавной остановке скорость асимптотически стремится к нулю.
        self.body.vel.length_squared() > 1.0 || self.legs.iter().any(Leg::is_stepping)
    }

    pub fn cancel_reaction(&mut self) {
        if self.reacting() {
            self.body.vel = Vec2::ZERO;
        }
        self.mode = Mode::Normal;
        self.hold = None;
        self.flash = 0.0;
        self.wiggle = 0.0;
    }

    /// Не выпускать тело за прямоугольник `min..max` (край экрана): позиция прижимается к краю,
    /// скорость наружу гасится. Ноги догоняют сами (перешагивают, если ступня вне досягаемости).
    pub fn keep_inside(&mut self, min: Vec2, max: Vec2) {
        // Запоминаем: в «Игре» цель на кольце и уворот выбираются внутри этих границ.
        self.bounds = Some((min, max.max(min)));
        let b = &mut self.body;
        let clamped = b.pos.clamp(min, max.max(min));
        if clamped.x != b.pos.x {
            b.vel.x = 0.0;
        }
        if clamped.y != b.pos.y {
            b.vel.y = 0.0;
        }
        b.pos = clamped;
    }

    /// Режим «Игра»: держать 250–400 pt от курсора и уворачиваться вместо погони.
    pub fn set_game(&mut self, on: bool) {
        if on && !self.game {
            self.goal_timer = 0.0;
        }
        self.game = on;
        self.dodge_t = 0.0;
    }

    /// Щелчок плети в `pos`. Если близко (≈ 42 pt, `big` — 55) — оглушение 0,45 с, затем бегство. Возвращает попадание.
    pub fn strike(&mut self, pos: Vec2, big: bool) -> bool {
        let r = if big { HIT_RADIUS_BIG } else { HIT_RADIUS };
        if self.mode == Mode::Held || !pos.is_finite() || self.body.pos.distance(pos) > r {
            return false;
        }
        let away = (self.body.pos - pos).try_normalize().unwrap_or(-self.body.forward());
        self.body.vel = away * KICK_SPEED;
        self.mode = Mode::Stunned { t: 0.0, dur: STUN_TIME, from: pos };
        self.flash = 1.0;
        self.dodge_t = 0.0;
        true
    }

    /// Пойман захлёстом: ноги поджаты, тело ведёт `hold_at`.
    pub fn grab(&mut self) {
        self.mode = Mode::Held;
        self.hold = None;
        self.flash = 1.0;
        self.dodge_t = 0.0;
    }

    /// Пока пойман — тело ставится в `pos` каждый шаг.
    pub fn hold_at(&mut self, pos: Vec2) {
        if pos.is_finite() {
            self.hold = Some(pos);
        }
    }

    /// Отпущен: удирает от `from` (курсор).
    pub fn release(&mut self, from: Vec2) {
        if self.mode != Mode::Held {
            return;
        }
        let from = if from.is_finite() { from } else { self.body.pos - self.body.forward() };
        self.hold = None;
        self.mode = Mode::Stunned { t: 0.0, dur: RELEASE_STUN_TIME, from };
    }

    fn rand(&mut self) -> f32 {
        // xorshift32
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        (x >> 8) as f32 / (1u32 << 24) as f32
    }

    fn rand_range(&mut self, (a, b): (f32, f32)) -> f32 {
        a + (b - a) * self.rand()
    }

    /// Оценка скорости курсора (сглаженная: курсор может обновляться реже шага).
    fn track_cursor(&mut self, dt: f32, target: Vec2) {
        if let Some(prev) = self.prev_target {
            let raw = (target - prev) / dt;
            if raw.is_finite() {
                let k = 1.0 - (-CURSOR_VEL_RATE * dt).exp();
                self.cursor_vel = self.cursor_vel.lerp(raw, k);
            }
        }
        self.prev_target = Some(target);
    }

    /// Желаемая скорость в «Игре»: цель на кольце вокруг курсора, плюс уворот.
    /// Возвращает (скорость, ускорение).
    fn game_desired(&mut self, dt: f32, target: Vec2) -> (Vec2, f32) {
        let bp = &self.preset.body;
        let (max_speed, max_accel) = (bp.max_speed, bp.max_accel);
        let rel = self.body.pos - target;
        let d = rel.length();

        // Уворот: курсор быстро летит на паука — отскок вбок.
        self.dodge_cd = (self.dodge_cd - dt).max(0.0);
        let cv = self.cursor_vel;
        let cs = cv.length();
        if self.dodge_t <= 0.0 && self.dodge_cd <= 0.0 && cs > DODGE_CURSOR_SPEED && d < DODGE_RANGE {
            let toward = cv.dot(rel) / (cs * d.max(1e-3));
            if toward > DODGE_COS {
                // Вбок от линии полёта, в ту сторону, где уже стоим.
                let perp = Vec2::new(-cv.y, cv.x) / cs;
                let mut side = if perp.dot(rel) >= 0.0 { 1.0 } else { -1.0 };
                // У стены — уворачиваться в другую сторону.
                if !self.inside(self.body.pos + perp * side * 120.0) {
                    side = -side;
                }
                self.dodge_dir = perp * side;
                self.dodge_t = DODGE_TIME;
                self.dodge_cd = DODGE_TIME + DODGE_COOLDOWN;
                // После уворота — новая цель на кольце с этой стороны.
                self.goal_timer = 0.0;
            }
        }
        if self.dodge_t > 0.0 {
            self.dodge_t -= dt;
            return (self.dodge_dir * max_speed * DODGE_SPEED, max_accel * BURST_ACCEL * 1.5);
        }

        // Цель на кольце: держится рядом с текущим пеленгом, иногда меняется.
        self.goal_timer -= dt;
        if self.goal_timer <= 0.0 {
            let bearing = if d > 1.0 { rel.to_angle() } else { self.rand() * std::f32::consts::TAU };
            self.goal_angle = bearing + (self.rand() * 2.0 - 1.0) * GOAL_SPREAD;
            self.goal_r = self.rand_range(GOAL_R);
            self.goal_timer = self.rand_range(GOAL_INTERVAL);
        }
        let mut goal = target + Vec2::from_angle(self.goal_angle) * self.goal_r;
        if !self.inside(goal) {
            // Точка кольца за краем экрана — ищем ближайшую по углу внутри, иначе прижимаем к краю.
            let found = (1..=10)
                .flat_map(|k| [k as f32, -(k as f32)])
                .map(|k| self.goal_angle + k * 0.3)
                .map(|a| (a, target + Vec2::from_angle(a) * self.goal_r))
                .find(|&(_, g)| self.inside(g));
            match found {
                Some((a, g)) => {
                    self.goal_angle = a;
                    goal = g;
                }
                None => goal = self.bounds.map_or(goal, |(min, max)| goal.clamp(min, max)),
            }
        }
        let to = goal - self.body.pos;
        // Вне кольца — бегом, в кольце — прогулочным шагом.
        let urgency = 1.0 - smoothstep(RING_MIN - 60.0, RING_MIN, d) + smoothstep(RING_MAX, RING_MAX + 150.0, d);
        let speed = max_speed * (GAME_CRUISE + (1.0 - GAME_CRUISE) * urgency.min(1.0));
        let desired = to.normalize_or_zero() * speed * smoothstep(4.0, 90.0, to.length());
        (desired, max_accel)
    }

    /// Внутри ли границ экрана (без границ — всегда да).
    fn inside(&self, p: Vec2) -> bool {
        self.bounds.map_or(true, |(min, max)| p.cmpge(min).all() && p.cmple(max).all())
    }

    /// Фиксированный шаг симуляции. `target` — позиция курсора.
    pub fn update(&mut self, dt: f32, target: Vec2) {
        if !dt.is_finite() || dt <= 0.0 || !target.is_finite() {
            return;
        }
        self.track_cursor(dt, target);
        self.flash = (self.flash - dt / FLASH_TIME).max(0.0);
        let bp = self.preset.body.clone();

        let mut curl: Option<(f32, f32)> = None;
        match self.mode {
            Mode::Held => {
                if let Some(pos) = self.hold.take() {
                    // Скорость — из перемещения (ограничена), чтобы после отпускания не улетел.
                    let v = ((pos - self.body.pos) / dt).clamp_length_max(bp.max_speed * FLEE_SPEED);
                    self.body.vel = if v.is_finite() { v } else { Vec2::ZERO };
                    self.body.pos = pos;
                } else {
                    self.body.vel *= (-KICK_DECAY * dt).exp();
                }
                curl = Some(WIGGLE_HELD);
            }
            Mode::Stunned { t, dur, from } => {
                // Толчок затухает; тело не поворачивается.
                self.body.vel *= (-KICK_DECAY * dt).exp();
                self.body.pos += self.body.vel * dt;
                let t = t + dt;
                self.mode = if t >= dur { Mode::Flee { t: 0.0, from } } else { Mode::Stunned { t, dur, from } };
                curl = Some(WIGGLE_STUN);
            }
            Mode::Flee { t, from } => {
                let t = t + dt;
                let s = (t / FLEE_TIME).min(1.0);
                let away = (self.body.pos - from).try_normalize().unwrap_or(self.body.forward());
                let flee = away * bp.max_speed * (FLEE_SPEED + (FLEE_SPEED_END - FLEE_SPEED) * s);
                // К концу плавно возвращаемся к обычному поведению.
                let w = smoothstep(0.6, 1.0, s);
                let (normal, accel) = self.normal_desired(dt, target);
                let desired = flee.lerp(normal, w);
                let accel = bp.max_accel * BURST_ACCEL + (accel - bp.max_accel * BURST_ACCEL) * w;
                self.body.steer(dt, desired, accel, bp.turn_rate, target);
                self.mode = if t >= FLEE_TIME { Mode::Normal } else { Mode::Flee { t, from } };
            }
            Mode::Normal => {
                if self.game {
                    let (desired, accel) = self.game_desired(dt, target);
                    self.body.steer(dt, desired, accel, bp.turn_rate, target);
                } else {
                    self.body.update(dt, target, &bp);
                }
            }
        }

        self.blend_body_pose(dt, Pose::Normal);
        let body = self.visual_body();
        let lp = &self.preset.legs;
        if let Some((rate, amp)) = curl {
            self.wiggle += rate * dt;
            let phase = self.wiggle;
            for (i, leg) in self.legs.iter_mut().enumerate() {
                let w = (phase + i as f32 * 1.7).sin() * amp;
                leg.update_curled(dt, &body, lp, w);
            }
        } else {
            self.update_gait(dt, &body, Pose::Normal, None);
        }
    }

    /// Шаг автономной сцены. Скорость задана в pt/с, `face` — точка в мире.
    pub fn autonomous(&mut self, dt: f32, goal: Vec2, speed: f32, face: Vec2, pose: Pose) {
        if !dt.is_finite() || dt <= 0.0 || !goal.is_finite() || !speed.is_finite() || !face.is_finite() {
            return;
        }
        if self.reacting() {
            self.update(dt, face);
            return;
        }
        self.prev_target = None;
        self.cursor_vel = Vec2::ZERO;
        self.dodge_t = 0.0;
        self.goal_timer = 0.0;
        self.flash = (self.flash - dt / FLASH_TIME).max(0.0);
        let bp = &self.preset.body;
        match pose {
            Pose::Freeze => {
                self.body.vel = Vec2::ZERO;
                return;
            }
            Pose::Hang(_) => {
                self.body.pos = goal;
                self.body.vel = Vec2::ZERO;
                self.body.face(face, bp.turn_rate * dt);
            }
            _ if speed <= 0.0 => {
                self.body.advance(dt, Vec2::ZERO, bp.max_accel);
                self.body.face(face, bp.turn_rate * dt);
            }
            _ => {
                let to = goal - self.body.pos;
                let distance = to.length();
                let braking_speed = (2.0 * bp.max_accel * (distance - 0.5).max(0.0)).sqrt();
                let desired = to.normalize_or_zero() * speed.min(braking_speed).min(distance / dt);
                if matches!(pose, Pose::Weave(_)) {
                    self.body.advance(dt, desired, bp.max_accel);
                    if self.body.pos.distance(face) > 24.0 {
                        self.body.face(face, dt * bp.turn_rate * 0.65);
                    }
                } else {
                    self.body.steer(dt, desired, bp.max_accel, bp.turn_rate, face);
                }
            }
        }

        self.blend_body_pose(dt, pose);
        let body = self.visual_body();
        match pose {
            Pose::Night(_) | Pose::Rest(_) | Pose::Hang(_) => {
                let lp = &self.preset.legs;
                for (i, leg) in self.legs.iter_mut().enumerate() {
                    let front = i / 2 == self.front_pair;
                    let night = matches!(pose, Pose::Night(_));
                    let reference = if night { &self.body } else { &body };
                    if let Some(target) = pose.foot_target(leg, i, front, reference, lp) {
                        if night && front {
                            leg.update_gripped(dt, &body, lp, target);
                        } else {
                            leg.update_posed(dt, &body, lp, target);
                        }
                    }
                }
            }
            Pose::Look(_) | Pose::Grip(_) | Pose::Weave(_) => self.update_gait(dt, &body, pose, Some(self.front_pair)),
            _ => self.update_gait(dt, &body, pose, None),
        }
    }

    fn blend_body_pose(&mut self, dt: f32, pose: Pose) {
        self.night = if let Pose::Night(t) = pose { Some(t) } else { None };
        let (mut offset, tilt) = pose.body_motion();
        if matches!(pose, Pose::Night(_)) {
            offset = self.body.forward() * offset.x + Vec2::Y * offset.y;
        }
        let mix = 1.0 - (-28.0 * dt).exp();
        self.body_offset = self.body_offset.lerp(offset, mix);
        self.body_tilt += (tilt - self.body_tilt) * mix;
    }

    fn visual_body(&self) -> Body {
        Body {
            pos: self.body.pos + self.body_offset,
            vel: self.body.vel,
            heading: self.body.heading + self.body_tilt,
        }
    }

    fn update_gait(&mut self, dt: f32, body: &Body, pose: Pose, posed_pair: Option<usize>) {
        let lp = &self.preset.legs;
        // На быстром беге шаги короче по времени, чтобы ноги успевали за телом.
        let speed = body.vel.length();
        let max_speed = self.preset.body.max_speed;
        let scale = if speed > max_speed * 1.05 { (max_speed / speed).max(0.5) } else { 1.0 };
        plan_steps(&mut self.legs, body, lp, &mut self.order, posed_pair);
        for (i, leg) in self.legs.iter_mut().enumerate() {
            if let Some(target) = pose.foot_target(leg, i, Some(i / 2) == posed_pair, body, lp) {
                if matches!(pose, Pose::Grip(_) | Pose::Weave(_)) {
                    leg.update_gripped(dt, body, lp, target);
                } else {
                    leg.update_posed(dt, body, lp, target);
                }
            } else {
                leg.update_scaled(dt, body, lp, scale);
            }
        }
    }

    /// Обычное поведение (погоня или кольцо в «Игре»): (желаемая скорость, ускорение).
    fn normal_desired(&mut self, dt: f32, target: Vec2) -> (Vec2, f32) {
        if self.game {
            self.game_desired(dt, target)
        } else {
            (self.body.chase_desired(target, &self.preset.body), self.preset.body.max_accel)
        }
    }

    /// Добавляет фигуры в DrawList. `debug` — рисовать цели ступней.
    pub fn draw(&self, list: &mut DrawList, debug: bool, alpha: f32) {
        let p = &self.preset;
        let b = self.previous_body.interpolate(self.visual_body(), alpha);

        if debug {
            for leg in &self.legs {
                list.ring(leg.ideal, 4.0, 1.0, p.color_debug);
            }
        }

        // Вспышка попадания: резко красное, к концу — обратно в цвета пресета.
        let flash = self.flash.sqrt();
        for leg in &self.legs {
            draw_leg(list, leg, p, flash, alpha);
        }
        if let Some(t) = self.night {
            super::pose::draw_gesture(list, self.forefeet_at(alpha), b.forward(), t, p.color_joint);
        }
        let color_body = flash_color(p.color_body, flash);

        // Корпус: повёрнутый прямоугольник и «голова» спереди.
        let (hl, hw) = (p.body.half_len, p.body.half_width);
        let c = [
            Vec2::new(hl, -hw),
            Vec2::new(hl, hw),
            Vec2::new(-hl, hw),
            Vec2::new(-hl, -hw),
        ]
        .map(|v| b.to_world(v));
        for i in 0..4 {
            list.segment(c[i], c[(i + 1) % 4], p.line_width, color_body);
        }
        list.dot(b.to_world(Vec2::new(hl * 0.6, 0.0)), hw * 0.45, flash_color(p.color_head, flash * 0.5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::LegStyle;

    fn run_chase(preset: &Preset) {
        let mut c = Creature::new(preset, Vec2::ZERO);
        let target = Vec2::new(600.0, 300.0);
        let n = preset.legs.segments.len();
        let total: f32 = preset.legs.segments.iter().sum();
        for _ in 0..(120 * 4) {
            c.update(1.0 / 120.0, target);
            for l in &c.legs {
                assert_eq!(l.joints.len(), n + 1);
                assert!(l.foot.is_finite() && l.joints.iter().all(|j| j.is_finite()));
                // Длины сегментов сохраняются (для 2 сегментов колено сдвигает подъём).
                if n >= 3 {
                    for (w, len) in l.joints.windows(2).zip(&preset.legs.segments) {
                        assert!((w[0].distance(w[1]) - len).abs() < 1e-2);
                    }
                }
                assert!(l.joints[n].distance(l.joints[0]) <= total + 1e-2);
                // Длинные цепочки — гладкие кривые без изломов.
                if n >= 8 {
                    for w in l.joints.windows(3) {
                        let turn = (w[1] - w[0]).angle_to(w[2] - w[1]).abs();
                        assert!(turn < 1.0, "{}: kink {turn}", preset.name);
                    }
                }
            }
        }
        let d = c.body.pos.distance(target);
        let bp = &preset.body;
        assert!(d > bp.stop_radius - 5.0 && d < bp.slow_radius, "{}: d = {d}", preset.name);
        assert!(c.body.vel.length() < 15.0);
        let mut list = DrawList::default();
        c.draw(&mut list, true, 1.0);
        assert!(!list.shapes.is_empty());
    }

    #[test]
    fn chases_and_stops_at_ring() {
        run_chase(&Preset::default());
    }

    fn multi_segment(segments: Vec<f32>, style: LegStyle, pairs: usize) -> Preset {
        let mut p = Preset::default();
        let total: f32 = segments.iter().sum();
        p.name = format!("{}x{:?}", segments.len(), style);
        p.legs.spread_deg = (0..pairs).map(|i| 30.0 + 130.0 * i as f32 / (pairs - 1) as f32).collect();
        p.legs.hip_along = (0..pairs).map(|i| 0.6 - 1.2 * i as f32 / (pairs - 1) as f32).collect();
        p.legs.rest_dist = total * 0.7;
        p.legs.step_threshold = total * 0.3;
        p.legs.segments = segments;
        p.legs.style = style;
        p
    }

    #[test]
    fn all_styles_and_chain_lengths() {
        for style in [LegStyle::Straight, LegStyle::Curve, LegStyle::Dotted] {
            run_chase(&multi_segment(vec![30.0, 32.0, 28.0], style, 4));
            run_chase(&multi_segment(vec![7.0; 14], style, 3));
            run_chase(&multi_segment(vec![36.0, 38.0], style, 6));
        }
    }

    #[test]
    fn set_preset_keeps_body() {
        let mut c = Creature::new(&Preset::default(), Vec2::ZERO);
        for _ in 0..30 {
            c.update(1.0 / 120.0, Vec2::new(500.0, 0.0));
        }
        let (pos, vel, heading) = (c.body.pos, c.body.vel, c.body.heading);
        c.set_preset(&multi_segment(vec![7.0; 14], LegStyle::Curve, 3));
        assert_eq!((c.body.pos, c.body.vel, c.body.heading), (pos, vel, heading));
        assert_eq!(c.legs.len(), 6);
    }

    const DT: f32 = 1.0 / 120.0;

    #[test]
    fn autonomous_moves_stops_and_turns() {
        let mut c = Creature::new(&Preset::default(), Vec2::ZERO);
        let goal = Vec2::new(220.0, 0.0);
        for _ in 0..360 {
            c.autonomous(DT, goal, 140.0, goal, Pose::Normal);
            assert!(c.body.vel.length() <= 140.01);
            assert_legs_ok(&c);
        }
        assert!(c.position().distance(goal) < 1.0);
        let face = c.position() + Vec2::Y * 100.0;
        for _ in 0..120 {
            c.autonomous(DT, goal, 0.0, face, Pose::Look(0.0));
        }
        assert!(c.forward().dot(Vec2::Y) > 0.99);
        assert_eq!(c.body.vel, Vec2::ZERO);
    }

    #[test]
    fn autonomous_poses_use_ik_and_freeze_the_last_frame() {
        for segments in [vec![36.0, 38.0], vec![7.0; 14]] {
            let p = multi_segment(segments, LegStyle::Curve, 4);
            let mut c = Creature::new(&p, Vec2::ZERO);
            let face = -Vec2::Y * 100.0;
            for frame in 0..900 {
                let t = frame as f32 * DT;
                let (goal, pose) = if t < 5.0 {
                    (Vec2::ZERO, Pose::Night(t))
                } else if t < 6.0 {
                    (Vec2::ZERO, Pose::Rest(t - 5.0))
                } else {
                    (Vec2::new(t.sin() * 25.0, 45.0), Pose::Hang(t - 6.0))
                };
                c.autonomous(DT, goal, 0.0, face, pose);
                assert_eq!(c.position(), goal);
                let body = c.visual_body();
                for leg in &c.legs {
                    assert_eq!(leg.joints[0], leg.hip(&body));
                    for (joint, length) in leg.joints.windows(2).zip(&p.legs.segments) {
                        assert!((joint[0].distance(joint[1]) - length).abs() < 0.01);
                    }
                }
            }
            let pos = c.position();
            let joints = c.legs[0].joints.clone();
            c.autonomous(DT, Vec2::ZERO, 300.0, Vec2::X, Pose::Freeze);
            assert_eq!(c.position(), pos);
            assert_eq!(c.legs[0].joints, joints);
        }
    }

    #[test]
    fn gesture_keeps_the_forefeet_together_and_the_rear_feet_planted() {
        let mut c = Creature::new(&Preset::default(), Vec2::ZERO);
        let mut min = f32::MAX;
        let mut max = 0.0_f32;
        let mut rear = Vec2::ZERO;
        for i in 0..600 {
            let time = DT * i as f32;
            c.autonomous(DT, Vec2::ZERO, 0.0, -Vec2::Y * 300., Pose::Night(time));
            if i == 115 { rear = c.legs.last().unwrap().foot; }
            if i < 116 { continue; }
            let [a,b] = c.forefeet();
            assert!(a.distance(b) < 9., "forefeet at {time}: {a}, {b}");
            let along = c.forward().dot((a+b)*0.5);
            min = min.min(along);
            max = max.max(along);
            assert!(rear.distance(c.legs.last().unwrap().foot) < 0.5);
        }
        assert!(max-min > 60.);
    }

    #[test]
    fn grip_follows_the_handle_and_yields_to_reaction() {
        let mut c = Creature::new(&Preset::default(), Vec2::ZERO);
        let face = -Vec2::Y * 100.0;
        let mut grip = -Vec2::Y * 30.0;
        for _ in 0..120 {
            grip.x += 0.1;
            c.autonomous(DT, Vec2::ZERO, 0.0, face, Pose::Grip(grip));
        }
        for leg in &c.legs[..2] {
            assert!(leg.joints.last().unwrap().distance(grip) < 2.1);
        }
        c.grab();
        c.hold_at(Vec2::new(40.0, 30.0));
        c.autonomous(DT, Vec2::ZERO, 0.0, face, Pose::Hang(0.0));
        assert_eq!(c.position(), Vec2::new(40.0, 30.0));
        assert!(c.reacting());
        c.cancel_reaction();
        assert!(!c.reacting());
    }

    /// Все суставы конечны, ступни в досягаемости.
    fn assert_legs_ok(c: &Creature) {
        let total: f32 = c.preset.legs.segments.iter().sum();
        assert!(c.body.pos.is_finite() && c.body.vel.is_finite());
        for l in &c.legs {
            assert!(l.foot.is_finite() && l.joints.iter().all(|j| j.is_finite()));
            assert!(l.joints.last().unwrap().distance(l.joints[0]) <= total + 1e-2);
            assert!(l.foot.distance(l.hip(&c.body)) <= total * 1.15, "stretched leg");
        }
    }

    fn run(c: &mut Creature, secs: f32, target: Vec2) {
        for _ in 0..(secs / DT) as usize {
            c.update(DT, target);
            assert_legs_ok(c);
        }
    }

    #[test]
    fn game_keeps_distance() {
        for start in [Vec2::ZERO, Vec2::new(590.0, 310.0), Vec2::new(1400.0, 900.0)] {
            let mut c = Creature::new(&Preset::default(), start);
            c.set_game(true);
            let cursor = Vec2::new(600.0, 300.0);
            run(&mut c, 3.0, cursor);
            let d = c.position().distance(cursor);
            assert!((200.0..=450.0).contains(&d), "start {start}: d = {d}");
            // Дальше тоже держит кольцо, гуляя.
            for _ in 0..4 {
                run(&mut c, 1.0, cursor);
                let d = c.position().distance(cursor);
                assert!((200.0..=450.0).contains(&d), "d = {d}");
            }
            // Выключили — снова погоня до кольца остановки.
            c.set_game(false);
            run(&mut c, 3.0, cursor);
            assert!(c.position().distance(cursor) < c.preset.body.slow_radius);
        }
    }

    #[test]
    fn strike_hits_stuns_and_flees() {
        let mut c = Creature::new(&Preset::default(), Vec2::ZERO);
        let cursor = Vec2::new(600.0, 300.0);
        run(&mut c, 2.0, cursor);
        let hit = c.position() + Vec2::new(30.0, 0.0);
        assert!(c.strike(hit, false));
        assert!(c.flash > 0.9);
        let d0 = c.position().distance(hit);
        run(&mut c, 0.3, cursor);
        assert!(matches!(c.mode, Mode::Stunned { .. }));
        // Ноги поджаты к телу.
        let rest = c.preset.legs.rest_dist;
        for l in &c.legs {
            assert!(l.foot.distance(l.hip(&c.body)) < rest * 0.7);
        }
        // Толчок от точки удара.
        assert!(c.position().distance(hit) > d0 + 10.0);
        run(&mut c, 1.2, cursor);
        assert!(matches!(c.mode, Mode::Flee { .. }));
        let d = c.position().distance(hit);
        assert!(d > d0 + 150.0, "d = {d}");
        // Потом возвращается к погоне.
        run(&mut c, 4.0, cursor);
        assert_eq!(c.mode, Mode::Normal);
        assert!(c.position().distance(cursor) < c.preset.body.slow_radius);
        assert_eq!(c.flash, 0.0);
    }

    #[test]
    fn strike_misses_outside_radius() {
        let mut c = Creature::new(&Preset::default(), Vec2::new(100.0, 100.0));
        assert!(!c.strike(Vec2::new(100.0, 145.0), false));
        assert!(!c.strike(Vec2::new(100.0, 160.0), true));
        assert_eq!(c.mode, Mode::Normal);
        assert_eq!(c.flash, 0.0);
        assert!(c.strike(Vec2::new(100.0, 150.0), true));
    }

    #[test]
    fn grab_hold_release() {
        let mut c = Creature::new(&Preset::default(), Vec2::ZERO);
        c.set_game(true);
        let cursor = Vec2::new(300.0, 0.0);
        run(&mut c, 1.0, cursor);
        c.grab();
        let p0 = c.position();
        let n = (1.0 / DT) as usize;
        for i in 0..n {
            let hold = p0 + Vec2::new(300.0 * i as f32 / n as f32, 0.0);
            c.hold_at(hold);
            c.update(DT, cursor);
            assert_legs_ok(&c);
            assert!(c.position().distance(hold) < 1e-3);
            // Удар по пойманному не считается.
            assert!(!c.strike(c.position(), true));
        }
        // Рывок-телепорт.
        c.hold_at(c.position() + Vec2::new(-250.0, 180.0));
        c.update(DT, cursor);
        assert_legs_ok(&c);
        c.release(cursor);
        assert!(matches!(c.mode, Mode::Stunned { .. }));
        let before = c.position().distance(cursor);
        run(&mut c, 1.0, cursor);
        assert!(c.position().distance(cursor) > before);
        run(&mut c, 3.0, cursor);
        assert_eq!(c.mode, Mode::Normal);
    }

    #[test]
    fn dodges_sideways_from_rushing_cursor() {
        let mut c = Creature::new(&Preset::default(), Vec2::new(300.0, 0.0));
        c.set_game(true);
        let mut cursor = Vec2::ZERO;
        run(&mut c, 3.0, cursor);
        let start = c.position();
        let dir = (start - cursor).normalize();
        let perp = Vec2::new(-dir.y, dir.x);
        // Курсор летит на паука 1500 pt/с, пока не подлетит на 40 pt к исходной точке.
        let mut lateral: f32 = 0.0;
        while cursor.distance(start) > 40.0 {
            cursor += dir * 1500.0 * DT;
            c.update(DT, cursor);
            assert_legs_ok(&c);
            lateral = lateral.max((c.position() - start).dot(perp).abs());
        }
        assert!(c.dodge_t > 0.0 || c.dodge_cd > 0.0, "no dodge");
        assert!(lateral > 50.0, "lateral = {lateral}");
        // И паук не там, куда прилетел курсор.
        assert!(c.position().distance(cursor) > 60.0);
    }

    #[test]
    fn spider_mode_ignores_fast_cursor() {
        let mut c = Creature::new(&Preset::default(), Vec2::ZERO);
        let mut cursor = Vec2::new(-400.0, 0.0);
        for _ in 0..60 {
            cursor.x += 1500.0 * DT;
            c.update(DT, cursor);
        }
        assert!(c.dodge_t <= 0.0 && c.dodge_cd <= 0.0);
    }

    #[test]
    fn flash_tints_colours() {
        let mut c = Creature::new(&Preset::default(), Vec2::ZERO);
        let mut plain = DrawList::default();
        c.draw(&mut plain, false, 1.0);
        c.strike(c.position(), false);
        let mut red = DrawList::default();
        c.draw(&mut red, false, 1.0);
        assert_eq!(plain.shapes.len(), red.shapes.len());
        assert!(red.shapes.iter().zip(&plain.shapes).any(|(a, b)| a.color != b.color));
    }

    #[test]
    fn reactions_stable_for_all_leg_kinds() {
        let presets = [
            Preset::default(),
            multi_segment(vec![36.0, 38.0], LegStyle::Straight, 6),
            multi_segment(vec![7.0; 14], LegStyle::Curve, 3),
            multi_segment(vec![30.0, 32.0, 28.0], LegStyle::Dotted, 4),
        ];
        for p in &presets {
            let mut c = Creature::new(p, Vec2::ZERO);
            c.set_game(true);
            let cursor = Vec2::new(500.0, 200.0);
            run(&mut c, 2.0, cursor);
            assert!(c.strike(c.position(), false));
            run(&mut c, 2.5, cursor);
            c.grab();
            let p0 = c.position();
            for i in 0..120 {
                c.hold_at(p0 + Vec2::new(i as f32 * 4.0, (i as f32 * 0.3).sin() * 80.0));
                c.update(DT, cursor);
                assert_legs_ok(&c);
            }
            c.release(cursor);
            run(&mut c, 3.0, cursor);
            assert_eq!(c.mode, Mode::Normal, "{}", p.name);
        }
    }
}
