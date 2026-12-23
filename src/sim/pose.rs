use std::f32::consts::TAU;

use glam::Vec2;

use super::body::{smoothstep, Body};
use super::leg::Leg;
use crate::config::LegParams;
use crate::render::DrawList;

/// Поза автономной сцены. Время в вариантах с фазой задаётся в секундах.
#[derive(Clone, Copy, Debug)]
pub enum Pose {
    Normal,
    Look(f32),
    Grip(Vec2),
    Weave(Vec2),
    Night(f32),
    Rest(f32),
    Hang(f32),
    Freeze,
}

impl Pose {
    /// Смещение корпуса в проекции экрана и визуальный поворот относительно курса.
    pub(super) fn body_motion(self) -> (Vec2, f32) {
        match self {
            Self::Look(t) => {
                let t = t.max(0.0);
                let sweep = (TAU * 0.9 * t).sin() * smoothstep(0.0, 0.3, t);
                (Vec2::ZERO, sweep * 0.36)
            }
            Self::Night(t) => {
                // Корпус отзывается на движение лапок с небольшой задержкой.
                let gather = smoothstep(0.0, 0.55, t);
                let pull = stroke(t - 0.048);
                let recoil = smoothstep(4.78, 4.99, t);
                let lift = gather * (5.0 + 5.0 * (1.0 - pull)) + 7.0 * recoil;
                (
                    Vec2::new(gather * (7.0 - 14.0 * pull) - 7.0 * recoil, -lift),
                    gather * (0.12 - 0.21 * pull) - recoil * 0.10,
                )
            }
            Self::Rest(t) => {
                let sink = smoothstep(0.0, 0.45, t) * (1.0 - smoothstep(2.4, 3.0, t));
                (Vec2::new(0.0, 7.0 * sink), 0.0)
            }
            _ => (Vec2::ZERO, 0.0),
        }
    }

    pub(super) fn foot_target(
        self,
        leg: &Leg,
        index: usize,
        front: bool,
        body: &Body,
        lp: &LegParams,
    ) -> Option<Vec2> {
        let pair = index / 2;
        let side = if index.is_multiple_of(2) { -1.0 } else { 1.0 };
        let (extension, swing) = match self {
            Self::Look(t) if front => {
                let wave = (TAU * 1.8 * t + side).sin().max(0.0);
                (1.0 - 0.22 * wave, side * 0.35 * wave)
            }
            Self::Weave(tip) if front => {
                if side > 0.0 {
                    return Some(tip);
                }
                // Свободная лапка придерживает нить у корпуса.
                return Some(leg.hip(body).lerp(tip, 0.61) - body.forward().perp() * 18.);
            }
            Self::Grip(handle) if front && handle.is_finite() => {
                // Две лапки обхватывают разные стороны рукояти.
                let across = body.forward().perp();
                return Some(handle + across * side * 2.0);
            }
            Self::Night(t) => {
                let settled = smoothstep(0.04, 0.52, t);
                let start = leg.posed_target(body, lp, 1.0, 0.0);
                if front {
                    // Обе лапки вместе, на одной оси. Задние точки опоры не ездят за ними.
                    let reach = lp.rest_dist.min(lp.segments.iter().sum::<f32>() * 0.74);
                    let x = (0.27 + 0.73 * stroke(t)) * reach;
                    let grip = body.to_world(Vec2::new(x + side * 1.8, side * 2.6));
                    return Some(start.lerp(grip, settled));
                }
                // Шире расставить опоры, освободив переднюю пару в силуэте.
                let braced = leg.posed_target(body, lp, 1.06, side * 0.19);
                return Some(start.lerp(braced, settled));
            }
            Self::Rest(t) => {
                let settle = smoothstep(0.0, 0.35, t) * (1.0 - smoothstep(2.4, 3.0, t));
                let outward = leg.posed_target(body, lp, 1.0, 0.0);
                let hip = leg.hip(body);
                let extended = Vec2::new((outward.x - hip.x) * 1.3, (outward.y - hip.y) * 0.82);
                let rest = outward.lerp(hip + extended, settle);
                if front && t < 0.48 {
                    let reach = lp.rest_dist.min(lp.segments.iter().sum::<f32>() * 0.74);
                    let release = body.to_world(Vec2::new(reach, side * 2.6));
                    return Some(release.lerp(rest, smoothstep(0.18, 0.48, t)));
                }
                return Some(rest);
            }
            Self::Hang(t) => {
                let wave = (TAU * 1.1 * t + pair as f32 * 0.8 + side).sin();
                (0.66 + 0.10 * wave, side * (0.20 + 0.24 * wave))
            }
            _ => return None,
        };
        Some(leg.posed_target(body, lp, extension, swing))
    }
}

/// Два пробных движения, короткая заминка, ускорение и последний рывок.
/// На обратном ходе паук дольше собирается, на прямом быстро распрямляется.
fn stroke(t: f32) -> f32 {
    const BEATS: [f32; 13] = [
        0.52, 1.22, 1.80, 2.46, 2.90, 3.28, 3.61, 3.90, 4.16, 4.39, 4.60, 4.79, 5.0,
    ];
    let Some(span) = BEATS.windows(2).find(|b| t >= b[0] && t < b[1]) else {
        return if t >= 5.0 { 1.0 } else { 0.0 };
    };
    let u = (t - span[0]) / (span[1] - span[0]);
    if span[0] == 4.79 {
        return smoothstep(0.22, 0.94, u);
    }
    let pause = if span[0] == 1.80 { 0.36 } else { 0.0 };
    let u = ((u - pause) / (1.0 - pause)).max(0.0);
    smoothstep(0.0, 0.40, u) * (1.0 - smoothstep(0.43, 1.0, u))
}

/// Короткие штрихи вдоль траектории помогают увидеть ход передней пары
/// в масштабе рабочего стола. При остановке штрихи исчезают.
pub(super) fn draw_gesture(
    list: &mut DrawList,
    feet: [Vec2; 2],
    forward: Vec2,
    t: f32,
    tint: [f32; 4],
) {
    let k = smoothstep(0.30, 0.57, t);
    if k <= 0.0 {
        return;
    }
    let speed = (stroke(t) - stroke(t - 0.045)) * 3.0;
    for (foot, side) in feet.into_iter().zip([-1.0, 1.0]) {
        list.dot(foot, 2.75 * k, tint);
        let fade = speed.abs().min(1.0);
        if fade < 0.08 {
            continue;
        }
        let mut ink = tint;
        ink[3] *= 0.8 * fade;
        let normal = forward.perp() * side;
        let at = foot + normal * 6.0;
        let trail = -forward * speed.signum() * (9.0 + 22.0 * fade);
        list.segment(at, at + trail, 1.2, ink);
        let short = at + normal * 4.5;
        ink[3] *= 0.66;
        list.segment(short + trail * 0.2, short + trail * 0.67, 1.0, ink);
    }
}
