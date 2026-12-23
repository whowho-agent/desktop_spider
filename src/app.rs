use std::sync::Arc;
use std::time::{Duration, Instant};

use glam::Vec2;
use tray_icon::menu::MenuEvent;
use winit::application::ApplicationHandler;
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow};
use winit::window::{Window, WindowId};

use crate::config::{self, Preset, PresetWatcher};
use crate::input::WhipInput;
use crate::platform;
use crate::render::{DrawList, Renderer};
use crate::settings::{Mode, Settings};
use crate::tray::{Tray, TrayAction};
use crate::world::World;

/// Шаг симуляции: 120 Гц, независимо от частоты кадров.
const STEP: f32 = 1.0 / 120.0;
/// Не догоняем больше этого после подвисаний (сон, перетаскивание и т.п.).
const MAX_FRAME_DT: f32 = 0.1;
/// Не переключать частоту посреди короткой остановки паука или мыши.
const IDLE_AFTER: Duration = Duration::from_millis(1500);
/// Экономная перерисовка только в покое. Ввод проверяем чаще.
const IDLE_TICK: Duration = Duration::from_micros(1_000_000 / 15);
const INPUT_TICK: Duration = Duration::from_micros(1_000_000 / 60);
const RED_INTERVAL: Duration = Duration::from_secs(15);
/// На паузе кадров нет, но раз в полсекунды проверяем изменения пресетов.
const PAUSED_TICK: Duration = Duration::from_millis(500);

/// События из других потоков/библиотек в winit-цикл.
#[derive(Debug)]
pub enum UserEvent {
    Menu(MenuEvent),
}

#[derive(Default)]
pub struct App {
    state: Option<State>,
}

struct State {
    window: Arc<Window>,
    renderer: Renderer,
    world: World,
    preset: Preset,
    /// Имя файла текущего пресета (ключ для перезагрузки).
    preset_name: String,
    list: DrawList,
    last: Instant,
    acc: f32,
    debug: bool,

    tray: Option<Tray>,
    watcher: PresetWatcher,
    /// Пауза: симуляция заморожена, на экране остаётся последний кадр (окно не перерисовывается).
    paused: bool,
    cursor: Vec2,
    last_move: Instant,
    next_idle_tick: Instant,
    next_red: Instant,
    next_clock: Instant,

    settings: Settings,
    /// Ввод плети: `held` — хоткей зажат (и режим не «Паук»), кнопки — из событий окна при захвате.
    input: WhipInput,
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }
        let attrs = platform::overlay_attributes();
        let window = Arc::new(event_loop.create_window(attrs).expect("create window"));
        platform::configure_overlay(&window);

        let mut renderer = Renderer::new(window.clone());
        renderer.resize(window.inner_size(), window.scale_factor());

        let mut settings = Settings::load();
        settings.mode = settings.startup.resolve(settings.mode);
        let mut name = std::env::var("SPIDER_PRESET")
            .ok()
            .or_else(|| Some(settings.preset.clone()).filter(|p| !p.is_empty()))
            .unwrap_or_else(|| "spider".into());
        let preset = config::load_preset(&name).unwrap_or_else(|e| {
            eprintln!("пресет {name}: {e}; беру встроенный");
            let p = Preset::default();
            name = p.name.clone();
            p
        });
        let cursor = platform::cursor_position(&window);
        let mut world = World::new(&preset, settings.mode, settings.whip_leather, settings.whip_light, settings.whip_size, cursor);
        world.set_bounds(logical_size(&window));
        world.director.configure(settings.behavior);
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default().subsec_nanos();
        world.director.seed(seed);
        let debug = std::env::var_os("SPIDER_DEBUG").is_some();

        // Меню-бар / трей: только на главном потоке после старта цикла, т.е. здесь.
        let tray = Tray::new(&config::list_presets(), &name, debug)
            .map_err(|e| eprintln!("иконка в меню-баре не создана: {e}"))
            .ok();
        if let Some(t) = &tray {
            t.set_settings(&settings);
        }

        window.request_redraw();
        let now = Instant::now();
        self.state = Some(State {
            window,
            renderer,
            world,
            preset,
            preset_name: name,
            list: DrawList::default(),
            last: now,
            acc: 0.0,
            debug,
            tray,
            watcher: PresetWatcher::new(),
            paused: false,
            cursor,
            last_move: now,
            next_idle_tick: now,
            next_red: now + RED_INTERVAL,
            next_clock: now,
            settings,
            input: WhipInput::default(),
        });
        if let Some(s) = self.state.as_mut() {
            s.apply_lighting();
            s.show_score();
            s.update_debug_menu();
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let Some(s) = self.state.as_mut() else { return };
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                s.reset_capture_timer();
                s.renderer.resize(size, s.window.scale_factor());
                s.world.set_bounds(logical_size(&s.window));
            }
            WindowEvent::ScaleFactorChanged { scale_factor, mut inner_size_writer } => {
                platform::on_scale_factor_changed(&s.window, &mut inner_size_writer);
                s.reset_capture_timer();
                s.renderer.resize(s.window.inner_size(), scale_factor);
                let size = s.window.inner_size().to_logical::<f32>(scale_factor);
                s.world.set_bounds(Vec2::new(size.width, size.height));
            }
            // Кнопки приходят, только пока оверлей захватывает мышь (хоткей плети зажат).
            WindowEvent::MouseInput { state, button, .. } if s.input.held => {
                let down = state == ElementState::Pressed;
                match button {
                    MouseButton::Left => s.input.lmb = down,
                    MouseButton::Right => s.input.rmb = down,
                    _ => {}
                }
                s.window.request_redraw();
            }
            WindowEvent::RedrawRequested => {
                s.frame();
                // Непрерывный рендер (vsync) только в активном режиме;
                // idle-кадры планирует about_to_wait.
                if s.is_active(Instant::now()) {
                    s.window.request_redraw();
                }
            }
            _ => {}
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        let Some(s) = self.state.as_mut() else { return };
        let UserEvent::Menu(ev) = event;
        let Some(action) = s.tray.as_ref().and_then(|t| t.action(&ev)) else { return };
        match action {
            TrayAction::Quit => event_loop.exit(),
            TrayAction::Preset(name) => s.switch_preset(&name),
            TrayAction::Reload => {
                let name = s.preset_name.clone();
                if let Some(t) = s.tray.as_mut() {
                    t.set_presets(&config::list_presets(), &name);
                }
                s.switch_preset(&name);
            }
            TrayAction::Pause(on) => {
                s.paused = on;
                s.reset_capture_timer();
                s.next_clock = Instant::now();
                if let Some(t) = &s.tray {
                    t.set_paused(on);
                }
                // Сохраняем долю шага для неподвижного кадра, время паузы не догоняем.
                s.last = Instant::now();
                s.last_move = s.last;
            }
            TrayAction::Mode(m) => s.set_mode(m),
            TrayAction::Startup(startup) => {
                s.settings.startup = startup;
                s.save_settings();
            }
            TrayAction::Behavior(config) => {
                if config.red && !s.settings.behavior.red {
                    platform::request_red_access();
                }
                s.settings.behavior = config;
                s.world.director.configure(config);
                s.reset_capture_timer();
                s.save_settings();
            }
            TrayAction::Scene(scene) => {
                if !s.paused && s.settings.mode != Mode::Whip {
                    s.reset_capture_timer();
                    s.world.director.preview(scene);
                }
            }
            TrayAction::StopPreview => s.world.director.stop_preview(),
            TrayAction::Leather(l) => {
                s.settings.whip_leather = l;
                s.world.set_leather(l);
                s.save_settings();
            }
            TrayAction::Light(l) => {
                s.settings.whip_light = l;
                s.world.light = l;
                s.apply_lighting();
                s.save_settings();
            }
            TrayAction::Gloss(g) => {
                s.settings.whip_gloss = g;
                s.apply_lighting();
                s.save_settings();
            }
            TrayAction::Size(v) => {
                if v != s.settings.whip_size && s.world.creature.reacting() {
                    s.world.creature.release(s.cursor);
                }
                s.settings.whip_size = v;
                s.world.whip.set_scale(v, s.cursor);
                s.save_settings();
            }
            TrayAction::Hotkey(hk) => {
                s.settings.whip_hotkey = hk;
                s.save_settings();
            }
            TrayAction::Debug(on) => s.debug = on,
        }
        s.update_debug_menu();
        // Любое изменение из меню показываем сразу, даже на паузе.
        s.window.request_redraw();
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let Some(s) = self.state.as_mut() else { return };

        if s.watcher.poll() {
            let name = s.preset_name.clone();
            s.switch_preset(&name);
            s.window.request_redraw();
        }

        let now = Instant::now();
        if s.paused {
            event_loop.set_control_flow(ControlFlow::WaitUntil(now + PAUSED_TICK));
            return;
        }

        let was_active = s.is_active(now);
        s.track_cursor(now);
        // Хоткей опрашивается и в idle: зажал — сразу полная частота кадров.
        if s.poll_hotkey() {
            s.last_move = now;
        }
        if s.is_active(now) {
            // Курсор сдвинулся после idle → сразу назад к vsync-кадрам.
            if !was_active {
                s.window.request_redraw();
            }
            event_loop.set_control_flow(ControlFlow::Wait);
        } else {
            if now >= s.next_idle_tick {
                s.window.request_redraw();
                s.next_idle_tick = now + IDLE_TICK;
            }
            event_loop.set_control_flow(ControlFlow::WaitUntil(s.next_idle_tick.min(now + INPUT_TICK)));
        }
    }
}

impl State {
    fn update_debug_menu(&self) {
        if let Some(tray) = &self.tray {
            let busy = self.input.held || self.world.whip_animating() || self.world.creature.reacting();
            tray.update_debug(self.settings.mode, self.paused, busy, self.world.director.previewing());
        }
    }

    fn frame(&mut self) {
        let now = Instant::now();
        self.track_cursor(now);
        let cursor = self.cursor;

        self.poll_hotkey();

        if !self.paused {
            self.update_environment(now);
            // dt ограничен сверху, так что редкие idle-кадры не ломают аккумулятор.
            self.acc += (now - self.last).as_secs_f32().min(MAX_FRAME_DT);
            let mut score_changed = false;
            while self.acc >= STEP {
                score_changed |= self.world.step(STEP, cursor, self.input);
                self.acc -= STEP;
            }
            if score_changed {
                self.show_score();
            }
            if self.world.spider_animating() {
                self.last_move = now;
            }
        }
        self.last = now;
        self.update_debug_menu();

        self.list.clear();
        // Плеть видна, пока зажат хоткей; эффекты (вспышки, следы) догорают и без него.
        self.world.draw(&mut self.list, &self.preset, cursor, self.input.held, self.debug, self.acc / STEP);
        self.renderer.render(&self.list);
    }

    fn reset_capture_timer(&mut self) {
        platform::clear_red_target();
        self.next_red = Instant::now() + RED_INTERVAL;
    }

    fn update_environment(&mut self, now: Instant) {
        if self.settings.mode == Mode::Whip { return; }
        let director = &mut self.world.director;
        if now >= self.next_clock {
            director.set_hour(platform::local_hour());
            self.next_clock = now + Duration::from_secs(1);
        }
        if !director.wants_red() || self.input.held || self.world.whip.is_animating() || self.world.creature.reacting() {
            return;
        }
        if let Some(point) = platform::take_red_target() {
            director.offer_red(point);
        }
        if now >= self.next_red {
            platform::request_red_target(&self.window, self.settings.behavior.red_percent);
            self.next_red = now + RED_INTERVAL;
        }
    }

    /// Паук продолжает двигаться и при неподвижной мыши.
    fn is_active(&self, now: Instant) -> bool {
        !self.paused
            && (now.duration_since(self.last_move) < IDLE_AFTER
                || self.input.held
                || self.world.whip_animating())
    }

    /// Опрашивает хоткей; на переходах включает/выключает захват мыши. Возвращает «только что зажали».
    fn poll_hotkey(&mut self) -> bool {
        let held = self.settings.mode != Mode::Spider && !self.paused && platform::hotkey_held(&self.settings.whip_hotkey);
        if held == self.input.held {
            return false;
        }
        self.input.held = held;
        if !held {
            self.input.lmb = false;
            self.input.rmb = false;
        } else if !self.world.whip.is_animating() {
            self.world.whip.reset(self.cursor);
        }
        platform::set_whip_capture(&self.window, held);
        held
    }

    /// Счёт у иконки меню-бара / в подсказке трея; только в режиме «Игра».
    fn show_score(&self) {
        let Some(t) = &self.tray else { return };
        if self.settings.mode == Mode::Game {
            t.set_score(Some(&format!("{} / {}", self.world.hits, self.world.strikes)));
        } else {
            t.set_score(None);
        }
    }

    fn set_mode(&mut self, mode: Mode) {
        if mode == self.settings.mode {
            return;
        }
        self.settings.mode = mode;
        self.world.set_mode(mode);
        self.reset_capture_timer();
        self.next_clock = Instant::now();
        if mode == Mode::Spider && self.input.held {
            self.input = WhipInput::default();
            platform::set_whip_capture(&self.window, false);
        }
        self.last_move = Instant::now();
        self.save_settings();
        self.show_score();
    }

    /// Сторона света и сила блика — в шейдер (объёмная плеть v2).
    fn apply_lighting(&mut self) {
        self.renderer.set_lighting(self.settings.whip_light.dir(), self.settings.whip_gloss);
    }

    fn save_settings(&self) {
        self.settings.save();
        if let Some(t) = &self.tray {
            t.set_settings(&self.settings);
        }
    }

    fn track_cursor(&mut self, now: Instant) {
        let c = platform::cursor_position(&self.window);
        if c.distance_squared(self.cursor) > 0.25 {
            self.cursor = c;
            self.last_move = now;
        }
    }

    /// Загружает пресет по имени; при ошибке остаёмся на текущем.
    fn switch_preset(&mut self, name: &str) {
        match config::load_preset(name) {
            Ok(p) => {
                eprintln!("пресет загружен: {name}");
                self.world.creature.set_preset(&p);
                self.preset = p;
                self.preset_name = name.to_string();
                if self.settings.preset != name {
                    self.settings.preset = name.to_string();
                    self.save_settings();
                }
                // Новые ноги должны успеть встать на место, даже если курсор стоит.
                self.last_move = Instant::now();
            }
            Err(e) => eprintln!("пресет {name}: {e}"),
        }
        if let Some(t) = &self.tray {
            t.set_current(&self.preset_name);
        }
    }
}

/// Размер окна-оверлея в логических точках — поле, где живёт паук.
fn logical_size(window: &Window) -> Vec2 {
    let s = window.inner_size().to_logical::<f32>(window.scale_factor());
    Vec2::new(s.width, s.height)
}
