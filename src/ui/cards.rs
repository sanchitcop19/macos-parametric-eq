//! The full window's simple settings: cards grouped as tone, fixes, and space and safety,
//! each saying what turning it down or up does. The bands are one click away, for experts.

use super::controls::{ab_controls, segmented};
use super::panel::{heading, hint, song_fix};
use super::presets::PresetAction;
use super::{AbView, Requests, format_balance, format_freq, format_gain, theme};
use crate::dsp::effects::{Crossfeed, Effects, loudness_db};
use crate::smart::FILTERS;
use crate::state::{BASS_HZ_RANGE, EqState, SLIDER_MAX_DB, Settings, TREBLE_HZ_RANGE, snap_balance};
use eframe::egui::{Align, Frame, Id, Layout, Margin, Response, RichText, ScrollArea, Slider, Stroke, Ui, vec2};

/// Room left beside a slider for its value.
const VALUE_WIDTH: f32 = 76.0;
/// Room for the short name in front of a slider on its row.
const LABEL_WIDTH: f32 = 76.0;

/// What the cards show besides the settings they edit.
pub struct CardsView<'a> {
    /// What the song fix is playing now, in dB per region.
    pub gains: [f32; FILTERS],
    /// The output's volume in dB, read while the quiet listening boost is on.
    pub volume_db: Option<f32>,
    pub ab: Option<&'a AbView>,
}

/// Set when the cards were taller than their room this frame, for the tests.
pub const OVERFLOW: &str = "cards-overflow";

/// Lays out the cards, and under them the way to the bands and the A/B comparison.
pub fn show(ui: &mut Ui, settings: &mut Settings, view: &CardsView, requests: &mut Requests) {
    let p = &theme::palette(ui);
    // The bottom row stays in view however short the window is.
    eframe::egui::Panel::bottom("cards-footer")
        .frame(Frame::new().inner_margin(Margin { left: 8, right: 0, top: 8, bottom: 0 }))
        .show_separator_line(false)
        .resizable(false)
        .show(ui, |ui| {
            Frame::new()
                .stroke(Stroke::new(1.0, p.zero_line))
                .corner_radius(10)
                .inner_margin(Margin::symmetric(12, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let count = settings.eq.bands.len();
                        ui.label(RichText::new(format!("Fine bands ({count}) for experts")).color(p.secondary));
                        if ui.button("Edit bands…").on_hover_text("Every band of the curve, with its type, frequency, gain and width").clicked() {
                            settings.show_bands = true;
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                ab_controls(ui, view.ab, requests);
                            });
                        });
                    });
                });
        });
    // A short window scrolls the cards; at the usual size they all fit.
    let scrolled = ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.columns(3, |columns| {
            group(&mut columns[0], "TONE", |ui| tone(ui, &mut settings.eq));
            group(&mut columns[1], "FIXES", |ui| {
                card(ui, |ui| song_fix(ui, &mut settings.smart, view.gains));
                card(ui, |ui| headphone_fix(ui, settings, requests));
            });
            group(&mut columns[2], "COMFORT AND SAFETY", |ui| {
                space(ui, &mut settings.eq, &mut settings.effects);
                card(ui, |ui| loudness(ui, &mut settings.effects, view.volume_db));
                card(ui, |ui| limiter(ui, &mut settings.eq));
            });
        });
    });
    let overflow = scrolled.content_size.y > scrolled.inner_rect.height() + 0.5;
    ui.ctx().data_mut(|d| d.insert_temp(Id::new(OVERFLOW), overflow));
}

/// A column of cards under a small heading.
fn group(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui)) {
    let p = &theme::palette(ui);
    ui.label(RichText::new(title).small().strong().color(p.secondary));
    ui.add_space(2.0);
    add(ui);
}

/// One setting, on a card of its own.
fn card(ui: &mut Ui, add: impl FnOnce(&mut Ui)) -> Response {
    let p = &theme::palette(ui);
    let card = Frame::new()
        .fill(p.plot)
        .stroke(Stroke::new(1.0, p.hairline))
        .corner_radius(10)
        .inner_margin(Margin::symmetric(12, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 3.0;
            add(ui);
        })
        .response;
    ui.add_space(3.0);
    card
}

fn gain(value: &mut f32) -> Slider<'_> {
    Slider::new(value, -SLIDER_MAX_DB..=SLIDER_MAX_DB).step_by(0.5).custom_formatter(|v, _| format_gain(v as f32))
}

fn freq(value: &mut f32, range: std::ops::RangeInclusive<f32>) -> Slider<'_> {
    Slider::new(value, range).logarithmic(true).custom_formatter(|v, _| format_freq(v as f32))
}

/// A slider across the card.
fn slider(ui: &mut Ui, slider: Slider) -> Response {
    ui.spacing_mut().slider_width = (ui.available_width() - VALUE_WIDTH).max(40.0);
    ui.add(slider)
}

/// A slider with a short name in front of it, on one row.
fn labeled(ui: &mut Ui, label: &str, add: Slider) -> Response {
    let p = &theme::palette(ui);
    ui.horizontal(|ui| {
        name(ui, RichText::new(label).small().color(p.secondary));
        slider(ui, add)
    })
    .inner
}

/// A row's name, in a fixed width so the sliders after it line up.
fn name(ui: &mut Ui, text: RichText) {
    ui.allocate_ui_with_layout(vec2(LABEL_WIDTH, 18.0), Layout::left_to_right(Align::Center), |ui| {
        ui.set_min_width(LABEL_WIDTH);
        ui.label(text);
    });
}

fn tone(ui: &mut Ui, state: &mut EqState) {
    card(ui, |ui| {
        ui.horizontal(|ui| {
            name(ui, RichText::new("Bass").strong());
            slider(ui, gain(&mut state.bass_db));
        });
        hint(ui, "Thinner, cleaner", "Fuller, more thump");
        labeled(ui, "Starts below", freq(&mut state.bass_hz, BASS_HZ_RANGE))
            .on_hover_text("Up to where the bass setting reaches");
        hint(ui, "Only deep rumble", "Reaches into voices");
    });
    card(ui, |ui| {
        ui.horizontal(|ui| {
            name(ui, RichText::new("Treble").strong());
            slider(ui, gain(&mut state.treble_db));
        });
        hint(ui, "Smoother, darker", "More detail, can sting");
        labeled(ui, "Starts above", freq(&mut state.treble_hz, TREBLE_HZ_RANGE))
            .on_hover_text("Down to where the treble setting reaches");
        hint(ui, "Touches voices", "Only air and cymbals");
    });
}

/// How much of the headphone correction is used, or a way to pick one.
fn headphone_fix(ui: &mut Ui, settings: &mut Settings, requests: &mut Requests) {
    let p = &theme::palette(ui);
    heading(ui, "Headphone fix", None);
    match settings.headphone_fix() {
        Some(headphone) => {
            ui.label(RichText::new(format!("For {}", headphone.name)).small().color(p.secondary));
            let mut strength = settings.headphone_strength;
            let slider = Slider::new(&mut strength, 0.0..=1.0)
                .step_by(0.05)
                .custom_formatter(|v, _| format!("{:.0}%", v * 100.0));
            if labeled(ui, "Strength", slider).changed() {
                settings.set_headphone_strength(strength);
            }
            hint(ui, "As they were made", "The sound most prefer");
        }
        None => {
            ui.label(
                RichText::new("Off. Tunes your model toward the sound most listeners prefer")
                    .small()
                    .color(p.secondary),
            );
            ui.horizontal(|ui| {
                if ui.button("Choose headphones…").clicked() {
                    requests.preset = Some(PresetAction::Headphones);
                }
            });
        }
    }
}

fn loudness(ui: &mut Ui, effects: &mut Effects, volume_db: Option<f32>) {
    let p = &theme::palette(ui);
    heading(ui, "Quiet listening boost", Some(("Quiet listening boost on", &mut effects.loudness)));
    let text = match (effects.loudness, volume_db) {
        (false, _) => "Off: the same balance at every volume".to_owned(),
        (true, None) => "This output has no volume control".to_owned(),
        (true, Some(db)) => match loudness_db(db) {
            (bass, _) if bass > 0.0 => format!("Now: bass {} at this volume", format_gain(bass)),
            _ => "Now: flat at this volume".to_owned(),
        },
    };
    ui.label(RichText::new(text).small().color(p.secondary)).on_hover_text(
        "Lifts bass and a little treble as you turn the volume down, since ears hear both less when quiet",
    );
}

fn space(ui: &mut Ui, state: &mut EqState, effects: &mut Effects) {
    card(ui, |ui| {
        let options: Vec<(&str, bool, &str)> =
            Crossfeed::ALL.iter().map(|&c| (c.label(), effects.crossfeed == c, "")).collect();
        ui.horizontal(|ui| {
            name(ui, RichText::new("Crossfeed").strong());
            if let Some(index) = segmented(ui, &options) {
                effects.crossfeed = Crossfeed::ALL[index];
            }
        });
        hint(ui, "Wide, hard left and right", "Like speakers, less tiring");
    })
    .on_hover_text("For headphones. Leave off for speakers.");
    card(ui, |ui| {
        let mut balance = state.balance;
        ui.horizontal(|ui| {
            name(ui, RichText::new("Balance").strong());
            slider(
                ui,
                Slider::new(&mut balance, -1.0..=1.0).step_by(0.01).custom_formatter(|v, _| format_balance(v as f32)),
            );
        });
        state.balance = snap_balance(balance);
        hint(ui, "Moves sound left", "Moves sound right");
    });
}

fn limiter(ui: &mut Ui, state: &mut EqState) {
    let p = &theme::palette(ui);
    heading(ui, "Safety limiter", Some(("Safety limiter on", &mut state.clip_protection)));
    let text = if state.clip_protection {
        "On: loud peaks are held back instead of crackling"
    } else {
        "Off: boosts can clip and crackle on loud music"
    };
    ui.label(RichText::new(text).small().color(p.secondary));
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::vec2;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    fn harness() -> Harness<'static, (Settings, Requests)> {
        let mut harness = Harness::builder().with_size(vec2(1120.0, 420.0)).build_ui_state(
            |ui, (settings, requests): &mut (Settings, Requests)| {
                let view = CardsView { gains: [0.0; FILTERS], volume_db: None, ab: None };
                show(ui, settings, &view, requests);
            },
            (Settings::default(), Requests::default()),
        );
        harness.run();
        harness
    }

    #[test]
    fn the_cards_switch_the_fixes_and_open_the_bands() {
        let mut harness = harness();
        harness.get_by_label("Song fix on").click();
        harness.run();
        assert!(harness.state().0.smart.enabled);
        harness.get_by_label("Quiet listening boost on").click();
        harness.run();
        assert!(harness.state().0.effects.loudness);
        harness.get_by_label("Safety limiter on").click();
        harness.run();
        assert!(!harness.state().0.eq.clip_protection);
        harness.get_by_label("Medium").click();
        harness.run();
        assert_eq!(harness.state().0.effects.crossfeed, Crossfeed::Medium);
        harness.get_by_label("Choose headphones…").click();
        harness.run();
        assert_eq!(harness.state().1.preset, Some(PresetAction::Headphones));
        harness.get_by_label("Edit bands…").click();
        harness.run();
        assert!(harness.state().0.show_bands);
    }

    /// The crossfeed choices once stood one under the other on their card, like an open list.
    #[test]
    fn the_crossfeed_choices_sit_in_a_row() {
        let harness = harness();
        let off = harness.get_by_label("Off").rect();
        let strong = harness.get_by_label("Strong").rect();
        assert!((off.center().y - strong.center().y).abs() < 1.0, "{off:?} {strong:?}");
        assert!(strong.left() > off.right());
    }
}
