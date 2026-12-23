use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use glam::Vec2;
use winit::window::Window;

#[cfg(target_os = "macos")]
#[path = "red_macos.rs"]
mod capture;
#[cfg(windows)]
#[path = "red_windows.rs"]
mod capture;

const MAX_SIDE: f32 = 320.0;
const MAX_CAPTURE_AGE: Duration = Duration::from_secs(3);

struct State {
    generation: u64,
    busy: bool,
    target: Option<(Instant, Vec2)>,
}

static STATE: Mutex<State> = Mutex::new(State {
    generation: 0,
    busy: false,
    target: None,
});

pub fn request_red_target(window: &Window, percent: u32) {
    let request = {
        let mut state = STATE.lock().unwrap();
        if state.busy {
            return;
        }
        state.busy = true;
        state.target = None;
        Arc::new(Request {
            generation: state.generation,
            started: Instant::now(),
            percent,
        })
    };
    capture::request(window, request);
}

pub fn take_red_target() -> Option<Vec2> {
    let (started, target) = STATE.lock().unwrap().target.take()?;
    (started.elapsed() < MAX_CAPTURE_AGE).then_some(target)
}

pub fn clear_red_target() {
    let mut state = STATE.lock().unwrap();
    state.generation = state.generation.wrapping_add(1);
    state.target = None;
}

// A pending OS callback can outlive clearing the result. Keep the single capture slot occupied
// until it drops its reference, and reject results from old generations and slow captures.
struct Request {
    generation: u64,
    started: Instant,
    percent: u32,
}

impl Request {
    fn is_current(&self) -> bool {
        self.started.elapsed() < MAX_CAPTURE_AGE
            && STATE.lock().unwrap().generation == self.generation
    }

    fn finish(&self, target: Vec2) {
        let mut state = STATE.lock().unwrap();
        if self.started.elapsed() < MAX_CAPTURE_AGE && state.generation == self.generation {
            state.target = Some((self.started, target));
        }
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        STATE.lock().unwrap().busy = false;
    }
}

fn reduced_size(size: Vec2) -> (usize, usize) {
    let scale = (MAX_SIDE / size.max_element()).min(1.0);
    let scaled = (size * scale).round().max(Vec2::ONE);
    (scaled.x as usize, scaled.y as usize)
}

// Both capture paths supply top-down BGR with one unused byte per pixel.
// Return the red pixel nearest the centroid of the red pixels, so a separated or hollow
// red area still yields a target on red.
fn find_red(pixels: &[u8], width: usize, height: usize, percent: u32) -> Option<Vec2> {
    let count = width.checked_mul(height)?;
    if count == 0 || count.checked_mul(4)? != pixels.len() {
        return None;
    }

    let red_pixels = || {
        pixels.as_chunks::<4>().0.iter().enumerate().filter_map(|(i, pixel)| {
            let [blue, green, red, _] = [pixel[0], pixel[1], pixel[2], pixel[3]];
            let other = blue.max(green);
            let spread = red.saturating_sub(blue.min(green));
            (red >= 100
                && red.saturating_sub(other) >= 55
                // In the red hue sector, green minus blue divided by spread is hue / 60°.
                && u16::from(green.abs_diff(blue)) * 5 <= u16::from(spread) * 2)
                .then(|| Vec2::new((i % width) as f32 + 0.5, (i / width) as f32 + 0.5))
        })
    };

    let (red_count, sum) = red_pixels().fold((0, Vec2::ZERO), |(n, sum), p| (n + 1, sum + p));
    if red_count == 0 || red_count * 100 < count * percent.clamp(1, 100) as usize {
        return None;
    }
    let center = sum / red_count as f32;
    red_pixels()
        .min_by(|a, b| {
            a.distance_squared(center)
                .total_cmp(&b.distance_squared(center))
        })
        .map(|p| p / Vec2::new(width as f32, height as f32))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: [u8; 4] = [10, 20, 230, 0];
    const BLUE: [u8; 4] = [240, 20, 10, 0];

    #[test]
    fn exact_screen_percentage() {
        let mut pixels = [BLUE; 100];
        pixels[32..40].fill(RED);
        let pixels = pixels.as_flattened();
        assert_eq!(find_red(pixels, 10, 10, 9), None);
        let point = find_red(pixels, 10, 10, 8).unwrap();
        assert_eq!(point.y, 0.35);
        assert!(point.x >= 0.25);
    }

    #[test]
    fn separate_rectangles_share_the_threshold_and_yield_one_red_point() {
        let mut pixels = [BLUE; 200];
        for y in 3..7 {
            pixels[y * 20 + 1..y * 20 + 3].fill(RED);
            pixels[y * 20 + 17..y * 20 + 19].fill(RED);
        }
        let image = pixels.as_flattened();
        assert_eq!(find_red(image, 20, 10, 9), None);
        let point = find_red(image, 20, 10, 8).unwrap();
        // Каждый прямоугольник занимает 4%. Общий центр находится в пустом промежутке.
        assert!(point.x == 2.5 / 20. || point.x == 17.5 / 20.);
        assert!(point.y == 4.5 / 10. || point.y == 5.5 / 10.);
    }

    #[test]
    fn other_colors_do_not_count_and_target_lands_on_red() {
        let pixels = [
            RED,
            [110, 110, 110, 0],
            [20, 215, 230, 0],
            [0, 165, 255, 0],
            [160, 10, 230, 0],
            RED,
        ];
        let raw = pixels.as_flattened();
        assert_eq!(find_red(raw, 6, 1, 34), None);
        let point = find_red(raw, 6, 1, 33).unwrap();
        assert!(point.x == 0.5 / 6.0 || point.x == 5.5 / 6.0);
    }

    #[test]
    fn preserves_aspect_ratio_and_rejects_empty_or_incomplete_images() {
        assert_eq!(reduced_size(Vec2::new(1920.0, 1080.0)), (320, 180));
        assert_eq!(reduced_size(Vec2::new(1080.0, 1920.0)), (180, 320));
        assert_eq!(find_red(&[], 0, 0, 8), None);
        assert_eq!(find_red(&RED, 2, 1, 8), None);
    }
}
