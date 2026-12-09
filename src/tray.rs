use crate::dsp::effects::Crossfeed;
use crate::menu::{self, Command, MenuState, PresetItems};
use muda::{CheckMenuItem, MenuItem, PredefinedMenuItem, Submenu};
use eframe::egui;
use std::sync::mpsc;
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

/// Pixels per side: 18 pt, the height of a menu bar icon, at 2x.
const ICON_SIZE: u32 = 36;
/// Where the preset items go in the menu: after Bypass, the two smart EQ switches, Compare
/// A/B and a separator.
const PRESETS_AT: usize = 5;
/// How visible the icon stays while the EQ is bypassed, so it reads as switched off.
const BYPASSED_ALPHA: f32 = 0.4;

/// The menu bar item, which keeps EQ within reach while its window is closed.
pub struct Tray {
    icon: TrayIcon,
    menu: Submenu,
    bypass: CheckMenuItem,
    smart: CheckMenuItem,
    heavy: CheckMenuItem,
    compare: MenuItem,
    presets: PresetItems,
    crossfeed: Vec<(Crossfeed, CheckMenuItem)>,
    loudness: CheckMenuItem,
    login: CheckMenuItem,
    /// Whether the icon is drawn dimmed, as it is while bypassed.
    dimmed: bool,
}

/// Three sliders at different heights, drawn as a template image so the system colors it.
/// `alpha` dims it as a whole.
fn icon(alpha: f32) -> Icon {
    Icon::from_rgba(icon_rgba(alpha), ICON_SIZE, ICON_SIZE).expect("the buffer matches the icon size")
}

fn icon_rgba(alpha: f32) -> Vec<u8> {
    const SLIDERS: [(f32, f32); 3] = [(8.0, 23.0), (18.0, 11.0), (28.0, 19.0)];
    let mut rgba = Vec::with_capacity((ICON_SIZE * ICON_SIZE * 4) as usize);
    for y in 0..ICON_SIZE {
        for x in 0..ICON_SIZE {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let distance = SLIDERS
                .iter()
                .map(|&(sx, knob)| {
                    let track = (px - sx).hypot(py - py.clamp(5.0, 31.0)) - 1.25;
                    let knob = (px - sx).hypot(py - knob) - 4.5;
                    track.min(knob)
                })
                .fold(f32::MAX, f32::min);
            let coverage = (0.5 - distance).clamp(0.0, 1.0);
            rgba.extend([0, 0, 0, (coverage * alpha * 255.0) as u8]);
        }
    }
    rgba
}

impl Tray {
    /// Adds the item to the menu bar. Must run on the main thread after the app has launched.
    pub fn install() -> Result<Tray, Box<dyn std::error::Error>> {
        let bypass =
            CheckMenuItem::with_id(Command::ToggleBypass.id(), "Bypass", true, false, None);
        let smart = menu::smart_item();
        let heavy = menu::heavy_item();
        let compare = MenuItem::with_id(Command::ToggleAb.id(), "Compare A/B", false, None);
        let crossfeed: Vec<(Crossfeed, CheckMenuItem)> = Crossfeed::ALL
            .into_iter()
            .map(|level| {
                let id = Command::SetCrossfeed(level).id();
                (level, CheckMenuItem::with_id(id, level.label(), true, level == Crossfeed::Off, None))
            })
            .collect();
        let crossfeed_items: Vec<&dyn muda::IsMenuItem> =
            crossfeed.iter().map(|(_, item)| item as &dyn muda::IsMenuItem).collect();
        let crossfeed_menu = Submenu::with_items("Crossfeed", true, &crossfeed_items)?;
        let loudness = CheckMenuItem::with_id(
            Command::ToggleLoudness.id(),
            "Loudness Compensation",
            true,
            false,
            None,
        );
        let show = MenuItem::with_id(Command::ShowWindow.id(), "Show EQ", true, None);
        let login =
            CheckMenuItem::with_id(Command::ToggleLogin.id(), "Open at Login", true, false, None);
        let quit = MenuItem::with_id(Command::Quit.id(), "Quit EQ", true, None);
        let separator = PredefinedMenuItem::separator;
        let menu = Submenu::with_items(
            "EQ",
            true,
            &[
                &bypass,
                &smart,
                &heavy,
                &compare,
                &separator(),
                &crossfeed_menu,
                &loudness,
                &separator(),
                &show,
                &login,
                &separator(),
                &quit,
            ],
        )?;
        let icon = TrayIconBuilder::new()
            .with_icon_templated(icon(1.0))
            .with_tooltip("EQ")
            // A left click opens the panel (see `clicks`); a right click, the menu.
            .with_menu_on_left_click(false)
            .with_menu(Box::new(menu.clone()))
            .build()?;
        Ok(Tray {
            icon,
            menu,
            bypass,
            smart,
            heavy,
            compare,
            presets: PresetItems::default(),
            crossfeed,
            loudness,
            login,
            dimmed: false,
        })
    }

    pub fn sync(&mut self, state: &MenuState, presets_changed: bool) {
        if presets_changed {
            self.presets.list(&self.menu, PRESETS_AT, &state.presets);
        }
        self.presets.check(state.active_preset);
        self.bypass.set_checked(state.bypass);
        self.smart.set_checked(state.smart);
        self.heavy.set_checked(state.heavy);
        self.compare.set_enabled(state.can_compare);
        for (level, item) in &self.crossfeed {
            item.set_checked(*level == state.crossfeed);
        }
        self.loudness.set_checked(state.loudness);
        self.login.set_checked(state.open_at_login);
        if self.dimmed != state.bypass {
            self.dimmed = state.bypass;
            let alpha = if state.bypass { BYPASSED_ALPHA } else { 1.0 };
            _ = self.icon.set_icon_templated(Some(icon(alpha)));
            _ = self.icon.set_tooltip(Some(if state.bypass { "EQ (bypassed)" } else { "EQ" }));
        }
    }
}

/// Left clicks on the menu bar icon, each with where the icon is: its left edge and width
/// in pixels, counted from the left of the main display. Each wakes the app.
pub fn clicks(ctx: &egui::Context) -> mpsc::Receiver<(f64, f64)> {
    let (sender, receiver) = mpsc::channel();
    let ctx = ctx.clone();
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        if let TrayIconEvent::Click {
            rect,
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = event
        {
            _ = sender.send((rect.position.x, f64::from(rect.size.width)));
            ctx.request_repaint();
        }
    }));
    receiver
}

#[cfg(test)]
mod tests {
    use super::*;

    fn darkest(alpha: f32) -> u8 {
        icon_rgba(alpha).chunks(4).map(|pixel| pixel[3]).max().unwrap_or(0)
    }

    #[test]
    fn bypassed_icon_is_dimmed_but_visible() {
        assert_eq!(darkest(1.0), 255);
        let dimmed = darkest(BYPASSED_ALPHA);
        assert!(dimmed > 64 && dimmed < 128, "{dimmed}");
    }
}
