//! Иконка в меню-баре (macOS) / трее (Windows): режим, плеть (кожа, свет, блик, размер, хоткей), пресет, пауза,
//! отладка, выход; счёт игры в заголовке (macOS) / подсказке (Windows).
//!
//! События меню приходят из muda через `MenuEvent::set_event_handler`
//! (ставится в `main.rs`) и пересылаются в winit как `UserEvent::Menu`.
//! `Tray::action` превращает такое событие в `TrayAction`.

use tray_icon::menu::accelerator::Accelerator;
#[cfg(target_os = "macos")]
use tray_icon::menu::accelerator::{Code, Modifiers};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use crate::settings::{
    Behavior, Frequency, Hotkey, Leather, LightSide, Mode, Scene, Settings, Startup, WHIP_GLOSS,
    WHIP_SIZES,
};
use std::cell::Cell;

/// Готовые сочетания хоткея в меню: ⌃⌥, ⌃⇧, ⌥⇧, ⌃⌥⇧.
const HOTKEY_PRESETS: [Hotkey; 4] = [
    Hotkey::mods(true, true, false, false),
    Hotkey::mods(true, false, true, false),
    Hotkey::mods(false, true, true, false),
    Hotkey::mods(true, true, true, false),
];

/// Что пользователь выбрал в меню.
#[derive(Debug)]
pub enum TrayAction {
    Preset(String),
    Pause(bool),
    Debug(bool),
    Reload,
    Quit,
    /// Режим: паук / игра / просто плеть.
    Mode(crate::settings::Mode),
    Startup(Startup),
    Behavior(Behavior),
    Scene(Scene),
    StopPreview,
    /// Тон кожи плети (только готовые; свой цвет — в config.toml).
    Leather(crate::settings::Leather),
    /// Сторона света.
    Light(crate::settings::LightSide),
    /// Сила блика 0..1.
    Gloss(f32),
    /// Размер плети (множитель).
    Size(f32),
    /// Хоткей плети (из списка готовых сочетаний).
    Hotkey(crate::settings::Hotkey),
}

pub struct Tray {
    _icon: TrayIcon,
    presets_menu: Submenu,
    presets: Vec<(String, CheckMenuItem)>,
    pause: CheckMenuItem,
    debug: DebugMenu,
    reload: MenuItem,
    quit: MenuItem,
    /// Радиогруппа режимов.
    modes: Vec<(Mode, CheckMenuItem)>,
    startups: Vec<(Startup, CheckMenuItem)>,
    behavior: BehaviorMenu,
    /// Радиогруппа тонов кожи.
    leather_menu: Submenu,
    leathers: Vec<(Leather, CheckMenuItem)>,
    /// «Свой #rrggbb (config.toml)» — неактивный пункт с галочкой, только для `Leather::Custom`.
    custom_leather: CheckMenuItem,
    custom_leather_shown: Cell<bool>,
    lights: Vec<(LightSide, CheckMenuItem)>,
    /// Радиогруппа блика; значение не из списка — ни один не отмечен.
    glosses: Vec<(f32, CheckMenuItem)>,
    /// Радиогруппа размеров; если размер из config.toml не из списка — ни один не отмечен.
    sizes: Vec<(f32, CheckMenuItem)>,
    hotkey_menu: Submenu,
    hotkeys: Vec<(Hotkey, CheckMenuItem)>,
    /// «Своё: …» — неактивный пункт с галочкой, если хоткей из config.toml не из списка.
    custom_hotkey: CheckMenuItem,
    custom_shown: Cell<bool>,
}

impl Tray {
    /// Создавать только на главном потоке после старта event loop (в `resumed`).
    pub fn new(presets: &[String], current: &str, debug: bool) -> Result<Self, String> {
        let presets_menu = Submenu::new("Пресет", true);
        let pause = CheckMenuItem::new("Пауза", true, false, None);
        let debug_menu = Submenu::new("Отладка", true);
        let debug = DebugMenu::new(&debug_menu, debug)?;
        let reload = MenuItem::new("Перезагрузить пресеты", true, None);
        let quit = MenuItem::new("Выход", true, quit_accelerator());

        // Режим: три check-пункта, ведут себя как радиокнопки.
        let mode_menu = Submenu::new("Режим", true);
        let modes: Vec<(Mode, CheckMenuItem)> = [
            (Mode::Spider, "Паук"),
            (Mode::Game, "Паук и плеть"),
            (Mode::Whip, "Просто плеть"),
        ]
        .into_iter()
        .map(|(m, t)| (m, CheckMenuItem::new(t, true, m == Mode::default(), None)))
        .collect();
        for (_, item) in &modes {
            mode_menu.append(item).map_err(|e| e.to_string())?;
        }

        let startup_menu = Submenu::new("При запуске", true);
        let startups = check_group(
            &startup_menu,
            [
                (Startup::Spider, "Паук"),
                (Startup::Game, "Паук и плеть"),
                (Startup::Whip, "Просто плеть"),
                (Startup::Last, "Последний использованный режим"),
            ],
        )?;
        let behavior_menu = Submenu::new("Поведение паука", true);
        let behavior = BehaviorMenu::new(&behavior_menu)?;
        // Плеть: подменю кожи, света, блика, размера и хоткея.
        let whip_menu = Submenu::new("Плеть", true);
        let leather_menu = Submenu::new("Кожа", true);
        let leathers: Vec<(Leather, CheckMenuItem)> = Leather::PRESETS
            .into_iter()
            .map(|l| (l, CheckMenuItem::new(l.label(), true, l == Leather::default(), None)))
            .collect();
        for (_, item) in &leathers {
            leather_menu.append(item).map_err(|e| e.to_string())?;
        }
        // Вставляется в конец только для своего цвета (см. set_settings).
        let custom_leather = CheckMenuItem::new("Свой", false, true, None);
        let light_menu = Submenu::new("Свет", true);
        let lights: Vec<(LightSide, CheckMenuItem)> = [LightSide::Left, LightSide::Right]
            .into_iter()
            .map(|l| (l, CheckMenuItem::new(l.label(), true, l == LightSide::default(), None)))
            .collect();
        for (_, item) in &lights {
            light_menu.append(item).map_err(|e| e.to_string())?;
        }
        let gloss_menu = Submenu::new("Блик", true);
        let glosses: Vec<(f32, CheckMenuItem)> = WHIP_GLOSS
            .iter()
            .map(|&(v, t)| (v, CheckMenuItem::new(t, true, v == 0.5, None)))
            .collect();
        for (_, item) in &glosses {
            gloss_menu.append(item).map_err(|e| e.to_string())?;
        }
        let size_menu = Submenu::new("Размер", true);
        let sizes: Vec<(f32, CheckMenuItem)> = WHIP_SIZES
            .iter()
            .map(|&(v, t)| (v, CheckMenuItem::new(t, true, v == 1.0, None)))
            .collect();
        for (_, item) in &sizes {
            size_menu.append(item).map_err(|e| e.to_string())?;
        }
        size_menu
            .append_items(&[
                &PredefinedMenuItem::separator(),
                &MenuItem::new("Любой: whip_size в config.toml (0.5–3)", false, None),
            ])
            .map_err(|e| e.to_string())?;
        let hotkey_menu = Submenu::new("Хоткей (удерживать)", true);
        let hotkeys: Vec<(Hotkey, CheckMenuItem)> = HOTKEY_PRESETS
            .iter()
            .map(|h| (h.clone(), CheckMenuItem::new(h.label(), true, *h == Hotkey::default(), None)))
            .collect();
        for (_, item) in &hotkeys {
            hotkey_menu.append(item).map_err(|e| e.to_string())?;
        }
        // Пункт «Своё» вставляется после пресетов только когда нужен (см. set_settings).
        let custom_hotkey = CheckMenuItem::new("Своё", false, true, None);
        hotkey_menu
            .append_items(&[
                &PredefinedMenuItem::separator(),
                &MenuItem::new("Изменить: config.toml", false, None),
            ])
            .map_err(|e| e.to_string())?;
        whip_menu
            .append_items(&[&leather_menu, &light_menu, &gloss_menu, &size_menu, &hotkey_menu])
            .map_err(|e| e.to_string())?;

        let menu = Menu::new();
        menu.append_items(&[
            &mode_menu,
            &startup_menu,
            &behavior_menu,
            &whip_menu,
            &PredefinedMenuItem::separator(),
            &presets_menu,
            &pause,
            &debug_menu,
            &reload,
            &PredefinedMenuItem::separator(),
            &quit,
        ])
        .map_err(|e| e.to_string())?;

        let builder = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("Desktop Spider");
        // macOS: шаблонная иконка, цвет подставит система под тему меню-бара.
        #[cfg(target_os = "macos")]
        let builder = builder.with_icon_templated(glyph_icon(false));
        // Windows: цветная иконка, тёмный паук с белой обводкой — виден на любой панели задач.
        #[cfg(not(target_os = "macos"))]
        let builder = builder.with_icon(glyph_icon(true));
        let icon = builder.build().map_err(|e| e.to_string())?;

        let mut tray = Self {
            _icon: icon,
            presets_menu,
            presets: Vec::new(),
            pause,
            debug,
            reload,
            quit,
            modes,
            startups,
            behavior,
            leather_menu,
            leathers,
            custom_leather,
            custom_leather_shown: Cell::new(false),
            lights,
            glosses,
            sizes,
            hotkey_menu,
            hotkeys,
            custom_hotkey,
            custom_shown: Cell::new(false),
        };
        tray.set_presets(presets, current);
        tray.set_settings(&Settings::default());
        Ok(tray)
    }

    /// Пересобирает подменю пресетов и отмечает текущий.
    pub fn set_presets(&mut self, names: &[String], current: &str) {
        for (_, item) in self.presets.drain(..) {
            let _ = self.presets_menu.remove(&item);
        }
        for name in names {
            let item = CheckMenuItem::new(name, true, name == current, None);
            let _ = self.presets_menu.append(&item);
            self.presets.push((name.clone(), item));
        }
    }

    /// Ставит галочку только у текущего пресета.
    pub fn set_current(&self, current: &str) {
        for (name, item) in &self.presets {
            item.set_checked(name == current);
        }
    }

    pub fn set_paused(&self, on: bool) {
        self.pause.set_checked(on);
    }

    pub fn update_debug(&self, mode: Mode, paused: bool, busy: bool, playing: bool) {
        self.debug.update(mode, paused, busy, playing);
    }

    /// Разбирает событие меню. Check-пункты переключает сама muda (macOS и Windows),
    /// поэтому новое состояние читаем из `is_checked`.
    pub fn action(&self, ev: &MenuEvent) -> Option<TrayAction> {
        let id = &ev.id;
        if id == self.pause.id() {
            return Some(TrayAction::Pause(self.pause.is_checked()));
        }
        if let Some(action) = self.debug.action(id) {
            return Some(action);
        }
        if id == self.reload.id() {
            return Some(TrayAction::Reload);
        }
        if id == self.quit.id() {
            return Some(TrayAction::Quit);
        }
        // Радиогруппы: muda сама переключила галочку (и могла снять её с уже выбранного) —
        // сразу выставляем одну галочку у нажатого.
        if let Some(m) = pick(&self.modes, id) {
            return Some(TrayAction::Mode(m));
        }
        if let Some(startup) = pick(&self.startups, id) {
            return Some(TrayAction::Startup(startup));
        }
        if let Some(behavior) = self.behavior.action(id) {
            return Some(TrayAction::Behavior(behavior));
        }
        if let Some(l) = pick(&self.leathers, id) {
            self.show_custom_leather(None);
            return Some(TrayAction::Leather(l));
        }
        if id == self.custom_leather.id() {
            // Неактивный пункт; на всякий случай вернуть галочку.
            self.custom_leather.set_checked(true);
            return None;
        }
        if let Some(l) = pick(&self.lights, id) {
            return Some(TrayAction::Light(l));
        }
        if let Some(v) = pick(&self.glosses, id) {
            return Some(TrayAction::Gloss(v));
        }
        if let Some(v) = pick(&self.sizes, id) {
            return Some(TrayAction::Size(v));
        }
        if let Some(h) = pick(&self.hotkeys, id) {
            self.show_custom_hotkey(None);
            return Some(TrayAction::Hotkey(h));
        }
        self.presets
            .iter()
            .find(|(_, item)| id == item.id())
            .map(|(name, _)| TrayAction::Preset(name.clone()))
    }
}

/// Cmd+Q виден в меню и работает, пока меню открыто (Accessory-приложение
/// не бывает активным, глобально хоткей не перехватывается).
#[cfg(target_os = "macos")]
fn quit_accelerator() -> Option<Accelerator> {
    Some(Accelerator::new(Modifiers::META, Code::KeyQ))
}

/// На Windows у контекстного меню трея горячих клавиш нет — не обещаем лишнего.
#[cfg(not(target_os = "macos"))]
fn quit_accelerator() -> Option<Accelerator> {
    None
}

/// Процедурный глиф паука 36×36 (в меню-баре — 18 pt @2x): тело + 8 ломаных ног.
/// `outlined = false`: шаблон, важна только альфа (macOS). `true`: тёмный глиф
/// с белой обводкой ~1 px (Windows, где иконка показывается как есть).
fn glyph_icon(outlined: bool) -> Icon {
    const N: usize = 36;
    let mut a = vec![0f32; N * N]; // расстояние до глифа, px
    let c = N as f32 / 2.0;

    // Расстояние от точки до отрезка.
    fn seg(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let t = (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
        let (qx, qy) = (a.0 + dx * t - p.0, a.1 + dy * t - p.1);
        (qx * qx + qy * qy).sqrt()
    }

    // Ноги: колено вверх-наружу, ступня ниже.
    let mut legs = Vec::new();
    for side in [-1.0f32, 1.0] {
        for (hy, ky, fy) in [(-3.0, -11.0, -16.0), (-1.0, -6.0, -3.0), (1.0, 2.0, 8.0), (3.0, 8.0, 16.0)] {
            let hip = (c + side * 3.0, c + hy);
            let knee = (c + side * 11.0, c + ky);
            let foot = (c + side * 16.0, c + fy);
            legs.push((hip, knee));
            legs.push((knee, foot));
        }
    }

    for y in 0..N {
        for x in 0..N {
            let p = (x as f32 + 0.5, y as f32 + 0.5);
            // Тело (эллипс) и голова.
            let body = (((p.0 - c) / 6.0).powi(2) + ((p.1 - c - 2.0) / 8.0).powi(2)).sqrt() - 1.0;
            let head = ((p.0 - c).powi(2) + (p.1 - c + 8.0).powi(2)).sqrt() - 4.0;
            let mut d = (body * 6.0).min(head);
            for &(s, e) in &legs {
                d = d.min(seg(p, s, e) - 1.3);
            }
            a[y * N + x] = d;
        }
    }

    let rgba = a
        .iter()
        .flat_map(|&d| {
            let core = (0.5 - d).clamp(0.0, 1.0);
            if !outlined {
                return [0, 0, 0, (core * 255.0) as u8];
            }
            let halo = (1.7 - d).clamp(0.0, 1.0);
            // Внутри — почти чёрный, на кромке — белый; альфа по обводке.
            let k = if halo > 0.0 { core / halo } else { 0.0 };
            let c = (255.0 * (1.0 - k) + 30.0 * k) as u8;
            [c, c, c, (halo * 255.0) as u8]
        })
        .collect();
    Icon::from_rgba(rgba, N as u32, N as u32).expect("icon rgba")
}

/// Если `id` из группы — отмечает только его и возвращает значение.
fn pick<T: Clone>(group: &[(T, CheckMenuItem)], id: &MenuId) -> Option<T> {
    let value = group.iter().find(|(_, item)| id == item.id())?.0.clone();
    for (_, item) in group {
        item.set_checked(id == item.id());
    }
    Some(value)
}

fn check_group<T, S: AsRef<str>>(
    menu: &Submenu,
    choices: impl IntoIterator<Item = (T, S)>,
) -> Result<Vec<(T, CheckMenuItem)>, String> {
    choices
        .into_iter()
        .map(|(value, label)| {
            let item = CheckMenuItem::new(label, true, false, None);
            menu.append(&item).map_err(|e| e.to_string())?;
            Ok((value, item))
        })
        .collect()
}

fn set_selected<T: PartialEq>(group: &[(T, CheckMenuItem)], selected: T) {
    for (value, item) in group {
        item.set_checked(*value == selected);
    }
}

struct DebugMenu {
    header: MenuItem,
    scenes: Vec<(Scene, MenuItem)>,
    repeat: MenuItem,
    stop: MenuItem,
    guides: CheckMenuItem,
    last: Cell<Option<Scene>>,
    hint: Cell<Option<&'static str>>,
    playing: Cell<bool>,
}

impl DebugMenu {
    fn new(menu: &Submenu, guides: bool) -> Result<Self, String> {
        let header = MenuItem::new("Запустить анимацию", false, None);
        menu.append(&header).map_err(|e| e.to_string())?;
        let mut scenes = Vec::new();
        for (scene, label) in [
            (Scene::Walk, "Прогулка"),
            (Scene::Trail, "Оставить нить"),
            (Scene::Bridge, "Соединить точки нитью"),
            (Scene::Corner, "Сплести паутину в углу"),
            (Scene::Descend, "Спуститься на нити"),
            (Scene::Hang, "Повиснуть и раскачиваться"),
            (Scene::Night, "Ночная сценка Fap Fap"),
            (Scene::Hunt, "Охота на красный цвет"),
        ] {
            let item = MenuItem::new(label, true, None);
            menu.append(&item).map_err(|e| e.to_string())?;
            scenes.push((scene, item));
        }

        let repeat = MenuItem::new("Повторить последнюю", false, None);
        let stop = MenuItem::new("Остановить анимацию", false, None);
        let guides = CheckMenuItem::new("Показать цели лапок и радиус курсора", true, guides, None);
        menu.append_items(&[
            &PredefinedMenuItem::separator(),
            &repeat,
            &stop,
            &PredefinedMenuItem::separator(),
            &guides,
        ])
        .map_err(|e| e.to_string())?;
        Ok(Self {
            header,
            scenes,
            repeat,
            stop,
            guides,
            last: Cell::new(None),
            hint: Cell::new(None),
            playing: Cell::new(false),
        })
    }

    fn update(&self, mode: Mode, paused: bool, busy: bool, playing: bool) {
        let hint = if mode == Mode::Whip {
            Some("Выберите режим с пауком")
        } else if paused {
            Some("Снимите паузу для запуска")
        } else if busy {
            Some("Дождитесь окончания удара или отпустите плеть")
        } else {
            None
        };
        // Не обращаемся к нативному меню на каждом кадре.
        if self.playing.replace(playing) != playing {
            self.stop.set_enabled(playing);
        }
        if self.hint.replace(hint) == hint {
            return;
        }
        self.header.set_text(hint.unwrap_or("Запустить анимацию"));
        for (_, item) in &self.scenes {
            item.set_enabled(hint.is_none());
        }
        self.repeat.set_enabled(hint.is_none() && self.last.get().is_some());
    }

    fn action(&self, id: &MenuId) -> Option<TrayAction> {
        if id == self.guides.id() {
            return Some(TrayAction::Debug(self.guides.is_checked()));
        }
        if id == self.stop.id() && self.stop.is_enabled() {
            return Some(TrayAction::StopPreview);
        }
        if id == self.repeat.id() && self.repeat.is_enabled() {
            return self.last.get().map(TrayAction::Scene);
        }
        let (scene, item) = self.scenes.iter().find(|(_, item)| id == item.id())?;
        if !item.is_enabled() {
            return None;
        }
        self.last.set(Some(*scene));
        self.repeat.set_enabled(true);
        Some(TrayAction::Scene(*scene))
    }
}

struct NumberMenu {
    menu: Submenu,
    label: &'static str,
    unit: &'static str,
    choices: Vec<(u32, CheckMenuItem)>,
}

impl NumberMenu {
    fn new(label: &'static str, unit: &'static str, choices: &[u32]) -> Result<Self, String> {
        let menu = Submenu::new(label, true);
        let choices = check_group(&menu, choices.iter().map(|&n| (n, format!("{n}{unit}"))))?;
        Ok(Self { menu, label, unit, choices })
    }

    fn set(&self, n: u32) {
        self.menu.set_text(format!("{} ({}{})", self.label, n, self.unit));
        set_selected(&self.choices, n);
    }
}

struct BehaviorMenu {
    current: Cell<Behavior>,
    walk: CheckMenuItem,
    walk_after: NumberMenu,
    webs: CheckMenuItem,
    web_after: NumberMenu,
    red: CheckMenuItem,
    red_percent: NumberMenu,
    night: CheckMenuItem,
    frequencies: Vec<(Frequency, CheckMenuItem)>,
}

impl BehaviorMenu {
    fn new(menu: &Submenu) -> Result<Self, String> {
        let walk = CheckMenuItem::new("Прогулки", true, false, None);
        let walk_after = NumberMenu::new("Бездействие до прогулки", " с", &[30, 60, 120, 300])?;
        let webs = CheckMenuItem::new("Плетение паутины", true, false, None);
        let web_after = NumberMenu::new("Бездействие до плетения", " с", &[60, 120, 180, 300, 600])?;
        let red = CheckMenuItem::new("Реакция на красный цвет экрана", true, false, None);
        let red_percent = NumberMenu::new("Порог красного", "%", &[2, 4, 8, 15, 25])?;
        let night = CheckMenuItem::new("Ночная сценка Fap Fap", true, false, None);
        let frequency_menu = Submenu::new("Частота событий", true);
        let frequencies = check_group(
            &frequency_menu,
            [
                (Frequency::Low, "Низкая"),
                (Frequency::Medium, "Средняя"),
                (Frequency::High, "Высокая"),
            ],
        )?;
        menu.append_items(&[
            &walk,
            &walk_after.menu,
            &webs,
            &web_after.menu,
            &PredefinedMenuItem::separator(),
            &red,
            &red_percent.menu,
            &night,
            &frequency_menu,
        ])
        .map_err(|e| e.to_string())?;
        Ok(Self {
            current: Cell::new(Behavior::default()),
            walk,
            walk_after,
            webs,
            web_after,
            red,
            red_percent,
            night,
            frequencies,
        })
    }

    fn set(&self, behavior: Behavior) {
        self.current.set(behavior);
        self.walk.set_checked(behavior.walk);
        self.walk_after.set(behavior.walk_after);
        self.webs.set_checked(behavior.webs);
        self.web_after.set(behavior.web_after);
        self.red.set_checked(behavior.red);
        self.red_percent.set(behavior.red_percent);
        self.night.set_checked(behavior.night);
        set_selected(&self.frequencies, behavior.frequency);
    }

    fn action(&self, id: &MenuId) -> Option<Behavior> {
        let mut behavior = self.current.get();
        if id == self.walk.id() {
            behavior.walk = self.walk.is_checked();
        } else if id == self.webs.id() {
            behavior.webs = self.webs.is_checked();
        } else if id == self.red.id() {
            behavior.red = self.red.is_checked();
        } else if id == self.night.id() {
            behavior.night = self.night.is_checked();
        } else if let Some(after) = pick(&self.walk_after.choices, id) {
            behavior.walk_after = after;
        } else if let Some(after) = pick(&self.web_after.choices, id) {
            behavior.web_after = after;
        } else if let Some(percent) = pick(&self.red_percent.choices, id) {
            behavior.red_percent = percent;
        } else {
            behavior.frequency = pick(&self.frequencies, id)?;
        }
        Some(behavior)
    }
}

impl Tray {
    /// Отразить настройки приложения в меню.
    pub fn set_settings(&self, s: &Settings) {
        self.behavior.set(s.behavior);
        set_selected(&self.startups, s.startup);
        for (m, item) in &self.modes {
            item.set_checked(*m == s.mode);
        }
        for (l, item) in &self.leathers {
            item.set_checked(*l == s.whip_leather);
        }
        self.show_custom_leather(match s.whip_leather {
            Leather::Custom(_) => Some(s.whip_leather),
            _ => None,
        });
        for (l, item) in &self.lights {
            item.set_checked(*l == s.whip_light);
        }
        for (v, item) in &self.glosses {
            item.set_checked((*v - s.whip_gloss).abs() < 1e-3);
        }
        for (v, item) in &self.sizes {
            item.set_checked((*v - s.whip_size).abs() < 1e-3);
        }
        let mut known = false;
        for (h, item) in &self.hotkeys {
            item.set_checked(*h == s.whip_hotkey);
            known |= *h == s.whip_hotkey;
        }
        self.show_custom_hotkey((!known).then_some(&s.whip_hotkey));
    }

    /// Показать «Свой #rrggbb (config.toml)» после готовых тонов или убрать (`None`).
    fn show_custom_leather(&self, l: Option<Leather>) {
        match l {
            Some(l) => {
                self.custom_leather.set_text(format!("{} (config.toml)", l.label()));
                self.custom_leather.set_checked(true);
                if !self.custom_leather_shown.get() {
                    let _ = self.leather_menu.append(&self.custom_leather);
                    self.custom_leather_shown.set(true);
                }
            }
            None => {
                if self.custom_leather_shown.get() {
                    let _ = self.leather_menu.remove(&self.custom_leather);
                    self.custom_leather_shown.set(false);
                }
            }
        }
    }

    /// Показать «Своё: <хоткей> (config.toml)» после пресетов или убрать (`None`).
    fn show_custom_hotkey(&self, h: Option<&Hotkey>) {
        match h {
            Some(h) => {
                self.custom_hotkey.set_text(format!("Своё: {} (config.toml)", h.label()));
                self.custom_hotkey.set_checked(true);
                if !self.custom_shown.get() {
                    let _ = self.hotkey_menu.insert(&self.custom_hotkey, self.hotkeys.len());
                    self.custom_shown.set(true);
                }
            }
            None => {
                if self.custom_shown.get() {
                    let _ = self.hotkey_menu.remove(&self.custom_hotkey);
                    self.custom_shown.set(false);
                }
            }
        }
    }

    /// Счёт игры: заголовок у иконки (macOS) / подсказка (Windows). `None` — убрать.
    pub fn set_score(&self, text: Option<&str>) {
        #[cfg(target_os = "macos")]
        self._icon.set_title(text);
        #[cfg(not(target_os = "macos"))]
        {
            let tip = match text {
                Some(t) => format!("Desktop Spider — {t}"),
                None => "Desktop Spider".to_string(),
            };
            if let Err(e) = self._icon.set_tooltip(Some(tip)) {
                eprintln!("tray: set_tooltip: {e}");
            }
        }
    }
}
