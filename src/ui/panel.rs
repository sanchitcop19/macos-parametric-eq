//! The menu bar panel: what a left click on the menu bar icon opens. EQ on or off, the
//! song fix and its settings, and bass, each with a line on what turning it up or down
//! does. Everything else is in the full window.

use super::controls::switch;
use super::{format_gain, theme};
use crate::smart::{FILTERS, STRENGTH_RANGE, SmartSettings};
use crate::state::{SLIDER_MAX_DB, Settings};
use eframe::egui::{Align, Button, Frame, Key, Layout, Margin, RichText, Slider, TextStyle, Ui, vec2};

/// The panel's width in points.
pub const WIDTH: f32 = 320.0;
/// Space around the panel's content.
pub const MARGIN: i8 = 16;

/// What the panel shows besides the settings it edits.
pub struct PanelView<'a> {
    /// The output playing now, if known.
    pub output: Option<&'a str>,
    /// Nothing has come through yet, most likely because audio capture is not allowed.
    pub silent: bool,
    /// What the song fix is playing now, in dB per region.
    pub gains: [f32; FILTERS],
}

/// What was asked of the app this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    /// Open System Settings where EQ is allowed to hear the Mac.
    AllowAudio,
    OpenFull,
    Close,
    Quit,
}

/// Lays out the panel, editing `settings` directly. Returns what else was asked.
pub fn show(ui: &mut Ui, settings: &mut Settings, view: &PanelView) -> Vec<Action> {
    let p = &theme::palette(ui);
    let mut actions = Vec::new();
    ui.spacing_mut().item_spacing.y = 6.0;

    ui.horizontal(|ui| {
        ui.label(RichText::new("EQ").size(17.0).strong());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let mut on = !settings.eq.bypass;
            if switch(ui, "EQ on", &mut on, p).on_hover_text("Off plays your Mac untouched").changed() {
                settings.eq.bypass = !on;
            }
        });
    });
    let mut line = view.output.unwrap_or("Waiting for audio…").to_owned();
    if let Some(preset) = settings.active_preset.as_deref() {
        line = format!("{line} · {preset}");
    }
    ui.label(RichText::new(line).color(p.secondary));

    if view.silent {
        ui.add_space(4.0);
        Frame::new().fill(p.control).corner_radius(8).inner_margin(Margin::same(10)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("Can't hear your Mac yet").strong());
                    ui.label(RichText::new("Allow EQ to hear system audio").small().color(p.secondary));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Allow…").clicked() {
                        actions.push(Action::AllowAudio);
                    }
                });
            });
        });
    }

    section(ui);
    song_fix(ui, &mut settings.smart, view.gains);

    section(ui);
    heading(ui, "Bass", None);
    ui.spacing_mut().slider_width = ui.available_width() - 76.0;
    let bass = ui.add(
        Slider::new(&mut settings.eq.bass_db, -SLIDER_MAX_DB..=SLIDER_MAX_DB)
            .step_by(0.5)
            .custom_formatter(|v, _| format_gain(v as f32)),
    );
    if bass.double_clicked() {
        settings.eq.bass_db = 0.0;
    }
    hint(ui, "Down: thinner, lighter", "Up: fuller, more thump");

    section(ui);
    ui.horizontal(|ui| {
        let open = Button::new(RichText::new("Open full EQ…").strong()).min_size(vec2(0.0, 26.0));
        if ui.add(open).clicked() {
            actions.push(Action::OpenFull);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.add(Button::new("Quit").frame(false)).clicked() {
                actions.push(Action::Quit);
            }
        });
    });
    if ui.input(|i| i.key_pressed(Key::Escape)) {
        actions.push(Action::Close);
    }
    actions
}

/// The song fix: on or off, what it is doing now, how strongly it works, and the heavy
/// & prog tuning.
pub(super) fn song_fix(ui: &mut Ui, smart: &mut SmartSettings, gains: [f32; FILTERS]) {
    let p = &theme::palette(ui);
    heading(ui, "Song fix", Some(("Song fix on", &mut smart.enabled)));
    let status = if !smart.enabled {
        "Off. Turn on to balance each song towards your usual sound".to_owned()
    } else if smart.library.seconds < 60.0 {
        format!("Learning your music: {:.0} of 60 seconds heard", smart.library.seconds)
    } else {
        format!("Now: {}", describe(&gains))
    };
    ui.label(RichText::new(status).small().color(p.secondary));

    ui.add_enabled_ui(smart.enabled, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Strength").small().color(p.secondary));
            ui.spacing_mut().slider_width = ui.available_width() - 76.0;
            ui.add(
                Slider::new(&mut smart.strength, STRENGTH_RANGE)
                    .step_by(0.05)
                    .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
            );
        });
        hint(ui, "Down: songs keep their character", "Up: songs sound more alike");
    });

    ui.add_space(4.0);
    heading(ui, "Heavy & prog tuning", Some(("Heavy & prog tuning on", &mut smart.heavy)));
    ui.label(
        RichText::new("For dense guitar music: more kick, less mud and harshness")
            .small()
            .color(p.secondary),
    );
}

/// A bold row label, with an on/off switch, named for assistive tools, at the right end
/// if one is given.
pub(super) fn heading(ui: &mut Ui, text: &str, switched: Option<(&'static str, &mut bool)>) {
    let p = &theme::palette(ui);
    ui.horizontal(|ui| {
        ui.label(RichText::new(text).strong());
        if let Some((name, on)) = switched {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                switch(ui, name, on, p);
            });
        }
    });
}

/// What turning a setting down and up does, at either end of its slider.
/// Both ends share a line when they fit on it, and otherwise go one under the other.
pub(super) fn hint(ui: &mut Ui, down: &str, up: &str) {
    let p = &theme::palette(ui);
    let (down, up) = (format!("\u{2190} {down}"), format!("{up} \u{2192}"));
    let font = TextStyle::Small.resolve(ui.style());
    let width = |text: &str| ui.painter().layout_no_wrap(text.to_owned(), font.clone(), p.secondary).size().x;
    let fits = width(&down) + width(&up) + 16.0 <= ui.available_width();
    let down = RichText::new(down).small().color(p.secondary);
    let up = RichText::new(up).small().color(p.secondary);
    if fits {
        ui.horizontal(|ui| {
            ui.label(down);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(up));
        });
    } else {
        ui.label(down);
        ui.with_layout(Layout::top_down(Align::Max), |ui| ui.label(up));
    }
}

fn section(ui: &mut Ui) {
    ui.add_space(4.0);
    ui.separator();
    ui.add_space(4.0);
}

/// What the song fix is doing, in plain words, from its largest change: "a touch less
/// harsh".
pub fn describe(gains: &[f32; FILTERS]) -> String {
    let Some((region, gain)) = gains
        .iter()
        .copied()
        .enumerate()
        .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
        .filter(|(_, gain)| gain.abs() >= 0.3)
    else {
        return "no change needed".into();
    };
    let amount = if gain.abs() < 1.5 { "a touch" } else { "noticeably" };
    let change = match (region, gain > 0.0) {
        (0, true) => "more bass",
        (0, false) => "less boomy",
        (1, true) => "warmer",
        (1, false) => "less muddy",
        (2, true) => "fuller",
        (2, false) => "less boxy",
        (3, true) => "clearer",
        (3, false) => "less harsh",
        (_, true) => "brighter",
        (_, false) => "less bright",
    };
    format!("{amount} {change}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    #[test]
    fn the_song_fix_is_described_by_its_largest_change() {
        assert_eq!(describe(&[0.0; FILTERS]), "no change needed");
        assert_eq!(describe(&[0.2, 0.0, 0.0, -0.1, 0.0]), "no change needed");
        assert_eq!(describe(&[0.4, 0.0, 0.0, -1.0, 0.2]), "a touch less harsh");
        assert_eq!(describe(&[2.0, 0.0, 0.0, -1.0, 0.0]), "noticeably more bass");
        assert_eq!(describe(&[0.0, -0.5, 0.0, 0.0, 0.0]), "a touch less muddy");
    }

    fn harness(silent: bool) -> Harness<'static, (Settings, Vec<Action>)> {
        let mut harness = Harness::builder().with_size(vec2(WIDTH, 560.0)).build_ui_state(
            move |ui, (settings, asked): &mut (Settings, Vec<Action>)| {
                let view = PanelView { output: Some("Audeze LCD-2 Classic"), silent, gains: [0.0; FILTERS] };
                asked.extend(show(ui, settings, &view));
            },
            (Settings::default(), Vec::new()),
        );
        harness.run();
        harness
    }

    #[test]
    fn the_panel_turns_the_song_fix_and_eq_on_and_off() {
        let mut harness = harness(false);
        assert!(!harness.state().0.smart.enabled);
        harness.get_by_label("Song fix on").click();
        harness.run();
        assert!(harness.state().0.smart.enabled);
        harness.get_by_label("Heavy & prog tuning on").click();
        harness.run();
        assert!(harness.state().0.smart.heavy);
        harness.get_by_label("EQ on").click();
        harness.run();
        assert!(harness.state().0.eq.bypass);
    }

    #[test]
    fn the_panel_opens_the_full_window_and_asks_for_audio_access() {
        let mut harness = harness(true);
        harness.get_by_label("Allow…").click();
        harness.run();
        harness.get_by_label("Open full EQ…").click();
        harness.run();
        assert_eq!(harness.state().1, vec![Action::AllowAudio, Action::OpenFull]);
    }
}
