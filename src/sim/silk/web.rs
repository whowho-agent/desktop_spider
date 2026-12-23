//! У каждой сети свой контур. Узлы спирали лежат на уже натянутых радиусах.
//! Построение зависит от касаний лапки, время само по себе сеть не достраивает.
use super::{silver, smoothstep};
use crate::render::DrawList;
use glam::Vec2;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Frame,
    Radius,
    Spiral,
    Return,
}

struct Span {
    from: Vec2,
    to: Vec2,
    kind: Kind,
    bow: Vec2,
    ink: f32,
    travel: f32,
    knot: f32,
}

impl Span {
    fn point(&self, u: f32) -> Vec2 {
        self.from.lerp(self.to, u) + self.bow * (4.0 * u * (1.0 - u))
    }
}

struct Pattern(u32);

impl Pattern {
    fn between(&mut self, a: f32, b: f32) -> f32 {
        self.0 = self.0.wrapping_mul(1664525).wrapping_add(1013904223);
        a + (b - a) * (self.0 >> 8) as f32 / 16_777_216.0
    }

    fn route(&mut self, corner: Vec2, inward: Vec2, size: f32) -> Vec<Span> {
        let w = size * self.between(0.82, 1.0);
        let h = size * self.between(0.78, 1.0);
        let map = |x, y| corner + inward * Vec2::new(x * w, y * h);
        let hub = map(self.between(0.23, 0.34), self.between(0.24, 0.34));
        // Четыре опоры на краях экрана. Длинная перемычка слегка втянута к центру.
        let pins = [
            map(1.0, 0.005),
            map(0.005, 1.0),
            map(0.005, self.between(0.18, 0.32)),
            map(self.between(0.16, 0.31), 0.005),
        ];
        let mut rim = Vec::new();
        for (i, &a) in pins.iter().enumerate() {
            let b = pins[(i + 1) % pins.len()];
            let steps = [5, 3, 2, 3][i] + (self.between(0., 2.) as usize);
            let sag = self.between(0.09, 0.22);
            for j in 0..steps {
                let t = if j == 0 {
                    0.0
                } else {
                    (j as f32 + self.between(-0.26, 0.26)) / steps as f32
                };
                let pull = 4.0 * t * (1.0 - t) * (sag + self.between(-0.03, 0.03));
                rim.push(a.lerp(b, t).lerp(hub, pull));
            }
        }
        // Каждая несущая нить подходит к своему узелку у центра.
        let roots: Vec<_> = rim
            .iter()
            .map(|p| hub + (*p - hub).normalize_or_zero() * (size * self.between(0.012, 0.023)))
            .collect();
        let mut path = vec![];
        let mut last = rim[0];
        let mut go = |to: Vec2, kind: Kind, rng: &mut Pattern| {
            let d = last.distance(to);
            let toward = (hub - last.lerp(to, 0.5)).normalize_or_zero();
            let (bow, ink, speed, pause) = match kind {
                Kind::Frame => (toward * d * rng.between(0.012, 0.043), 0.58, 335., 0.035),
                Kind::Radius => (Vec2::ZERO, 0.49, 420., 0.038),
                Kind::Spiral => (
                    toward * d * rng.between(0.025, 0.12) + Vec2::Y * d * 0.017,
                    0.46,
                    275.,
                    0.024,
                ),
                Kind::Return => (Vec2::ZERO, 0.0, 475., 0.01),
            };
            path.push(Span {
                from: last,
                to,
                kind,
                bow,
                ink: ink * rng.between(0.74, 1.14),
                travel: (d / speed * rng.between(0.80, 1.16)).max(0.054),
                knot: pause * rng.between(0.5, 1.7),
            });
            last = to;
        };
        // Рама, затем радиусы парами. Между парами паук идёт по существующей кромке.
        for &p in rim.iter().skip(1).chain(rim.first()) {
            go(p, Kind::Frame, self);
        }
        for (i, &p) in rim.iter().enumerate() {
            if i % 2 == 0 {
                if i > 0 {
                    go(p, Kind::Return, self);
                }
                go(roots[i], Kind::Radius, self);
                // Стяжки удерживают пятачок в центре даже при неравномерной нагрузке.
                go(hub, Kind::Spiral, self);
            } else {
                go(roots[i], Kind::Spiral, self);
                go(p, Kind::Radius, self);
            }
        }
        // Спираль идёт от края к ступице. Шаг и натяжение меняются от узла к узлу.
        let n = rim.len();
        let turns = self.between(4.5, 6.0);
        let mut fraction = self.between(0.84, 0.94);
        let mut i = n - 1;
        // Длинные растяжки до стенок оставляем свободными, а не вытягиваем
        // витки до самых опор. К середине интервалы постепенно уменьшаются.
        let crossing = |i: usize, r: f32| {
            let length = roots[i].distance(rim[i]).max(0.1);
            let bound = (0.36 + size * 0.19 / length).min(1.0);
            roots[i].lerp(rim[i], bound * r.powf(1.22))
        };
        go(crossing(i, fraction), Kind::Return, self);
        while fraction > 0.105 {
            i = (i + 1) % n;
            fraction -= self.between(0.64, 1.36) / (n as f32 * turns);
            let r = fraction + self.between(-0.024, 0.024);
            go(crossing(i, r), Kind::Spiral, self);
        }
        path
    }
}

pub(super) struct Web {
    path: Vec<Span>,
    finished: usize,
    elapsed: f32,
    tied: f32,
    hand: Option<Vec2>,
    detached: bool,
    age: f32,
    vibration: f32,
    pull: Vec2,
}

impl Web {
    pub fn new(corner: Vec2, inward: Vec2, size: f32, seed: u32) -> Self {
        let path = Pattern(seed).route(corner, inward, size);
        let pull = path[0].from;
        Self {
            path,
            finished: 0,
            elapsed: 0.,
            tied: 0.0,
            hand: None,
            detached: false,
            age: 0.,
            vibration: 1.,
            pull,
        }
    }

    #[cfg(test)]
    pub fn complete(&self) -> bool {
        self.finished == self.path.len()
    }

    pub fn start(&self) -> Vec2 {
        self.path[0].from
    }

    pub fn update(&mut self, dt: f32) {
        self.age += dt;
        self.vibration += dt;
    }

    pub fn alive(&self) -> bool {
        self.age < super::WEB_LIFE
    }

    pub fn detach(&mut self) {
        self.hand = None;
        self.detached = true;
    }

    pub fn guide(&mut self, dt: f32, foot: Vec2) -> Option<Vec2> {
        if self.detached {
            return None;
        }
        let span = self.path.get(self.finished)?;
        self.age = 0.;
        let u = (self.elapsed / span.travel).min(1.0);
        let tip = span.point(u * 0.65 + smoothstep(0., 1., u) * 0.35);
        if self.hand.is_none() && foot.distance(tip) > 3.0 {
            return Some(tip);
        }
        self.hand = Some(foot);
        // Лапка отстала при развороте — дать корпусу догнать её.
        if foot.distance(tip) < 6.0 {
            self.elapsed += dt;
        }
        if u >= 1.0 && foot.distance(span.to) < 2.5 {
            self.tied += dt;
            if self.tied >= span.knot {
                self.pull = span.to;
                self.vibration = 0.;
                self.finished += 1;
                self.elapsed = 0.;
                self.tied = 0.0;
            }
        }
        Some(tip)
    }

    /// Волна натяжения общая для соседних нитей, поэтому пересечения не разъезжаются.
    fn displace(&self, p: Vec2) -> Vec2 {
        if self.vibration > 0.85 {
            return p;
        }
        let d = p.distance(self.pull);
        let t = self.vibration - d / 620.0;
        if t <= 0.0 {
            return p;
        }
        p + Vec2::Y * (1.65 * (t * 37.0).sin() * (-t * 6.7 - d * 0.012).exp())
    }

    pub fn draw(&self, list: &mut DrawList, foot: Option<Vec2>) {
        let fade = 1.0 - smoothstep(12., super::WEB_LIFE, self.age);
        for span in self.path.iter().take(self.finished) {
            if span.kind == Kind::Return {
                continue;
            }
            let width = match span.kind {
                Kind::Frame => 1.08,
                Kind::Spiral => 0.74,
                _ => 0.87,
            };
            let n = if span.kind == Kind::Radius && self.vibration > 0.85 {
                1
            } else {
                (span.from.distance(span.to) / 22.).ceil().clamp(2., 12.) as usize
            };
            let mut last = self.displace(span.from);
            for i in 1..=n {
                let p = self.displace(span.point(i as f32 / n as f32));
                list.segment(last, p, width, silver(span.ink * fade));
                last = p;
            }
        }
        if let (Some(tip), Some(span)) = (self.hand, self.path.get(self.finished)) {
            if span.kind != Kind::Return {
                super::draw_span(
                    list,
                    self.displace(span.from),
                    foot.unwrap_or(tip),
                    self.elapsed,
                    0.72,
                    0.95,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn different_frames_keep_every_spiral_knot_on_an_existing_radius() {
        let mut previous = Vec2::ZERO;
        for seed in [19, 201, 2025, 314159, 0xffff_ffff] {
            let path = Pattern(seed).route(Vec2::ZERO, Vec2::ONE, 325.);
            assert_ne!(previous, path[0].from);
            previous = path[0].from;
            for pair in path.windows(2) {
                assert_eq!(pair[0].to, pair[1].from);
            }
            let last_return = path.iter().rposition(|s| s.kind == Kind::Return).unwrap();
            let radii = path[..last_return]
                .iter()
                .filter(|s| s.kind == Kind::Radius);
            for span in &path[last_return..] {
                assert!(radii.clone().any(|r| {
                    let d = r.to - r.from;
                    let u = (span.to - r.from).dot(d) / d.length_squared();
                    (0.0..1.0).contains(&u) && r.point(u).distance(span.to) < 0.001
                }));
            }
        }
    }
}
