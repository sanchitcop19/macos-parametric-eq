//! The Apps & Outputs panel: presets for single apps, and presets that load when an output
//! becomes the default.

use super::theme;
use crate::rules::{MAX_APP_RULES, MAX_OUTPUT_RULES};
use crate::state::Settings;
use eframe::egui::{Align2, Button, ComboBox, Context, Grid, Id, Label, RichText, Ui, Window, vec2};
use std::time::{Duration, Instant};

/// How often the lists of running apps and outputs are read again while the panel is open.
const RELIST: Duration = Duration::from_secs(2);
const NAME_WIDTH: f32 = 150.0;
const PICKER_WIDTH: f32 = 150.0;

/// What the panel lists to add from, read now and then rather than every frame.
#[derive(Default)]
pub struct Choices {
    /// Running apps, as (bundle ID, name).
    apps: Vec<(String, String)>,
    /// Outputs, as (UID, name).
    outputs: Vec<(String, String)>,
    listed: Option<Instant>,
}

impl Choices {
    fn refresh(&mut self) {
        if self.listed.is_some_and(|t| t.elapsed() < RELIST) {
            return;
        }
        self.listed = Some(Instant::now());
        self.apps = crate::appkit::running_apps();
        self.outputs = crate::audio::devices::output_devices();
    }
}

/// Shows the panel while `open`. `current` is the UID of the output in use.
pub fn show(ctx: &Context, open: &mut bool, settings: &mut Settings, choices: &mut Choices, current: Option<&str>) {
    choices.refresh();
    Window::new("Apps & Outputs")
        .id(Id::new("apps-and-outputs"))
        .anchor(Align2::RIGHT_TOP, vec2(-16.0, 56.0))
        .resizable(false)
        .collapsible(false)
        .open(open)
        .show(ctx, |ui| {
            ui.set_width(NAME_WIDTH + PICKER_WIDTH + 48.0);
            apps(ui, settings, choices);
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(6.0);
            outputs(ui, settings, choices, current);
        });
}

fn heading(ui: &mut Ui, title: &str, hint: &str) {
    let p = theme::palette(ui);
    ui.label(RichText::new(title).strong());
    ui.label(RichText::new(hint).small().color(p.secondary));
    ui.add_space(4.0);
}

/// The names of every preset, built-in first.
fn preset_names(settings: &Settings) -> Vec<String> {
    settings.all_presets().map(|p| p.name.clone()).collect()
}

fn name_cell(ui: &mut Ui, name: &str, current: bool) {
    let p = theme::palette(ui);
    ui.scope(|ui| {
        ui.set_width(NAME_WIDTH);
        let text = if current { RichText::new(name).color(p.accent) } else { RichText::new(name) };
        let label = ui.add(Label::new(text).truncate()).on_hover_text(name);
        if current {
            label.on_hover_text("The output in use");
        }
    });
}

fn remove_button(ui: &mut Ui, hint: &str) -> bool {
    ui.add(Button::new(RichText::new("×").size(16.0)).frame(false)).on_hover_text(hint).clicked()
}

fn apps(ui: &mut Ui, settings: &mut Settings, choices: &Choices) {
    let p = theme::palette(ui);
    heading(ui, "App EQ", "Give an app its own preset. Everything else plays through the main EQ.");
    let names = preset_names(settings);
    let mut remove = None;
    if settings.rules.apps.is_empty() {
        ui.label(RichText::new("No apps yet").color(p.secondary));
    }
    Grid::new("app-rules").num_columns(3).spacing(vec2(8.0, 6.0)).show(ui, |ui| {
        for (index, rule) in settings.rules.apps.iter_mut().enumerate() {
            name_cell(ui, &rule.name, false);
            let title = rule.preset.clone().unwrap_or_else(|| "No EQ".into());
            ComboBox::from_id_salt(("app-preset", index))
                .selected_text(title)
                .width(PICKER_WIDTH)
                .truncate()
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut rule.preset, None, "No EQ");
                    ui.separator();
                    for name in &names {
                        ui.selectable_value(&mut rule.preset, Some(name.clone()), name);
                    }
                });
            if remove_button(ui, "Back to the main EQ") {
                remove = Some(index);
            }
            ui.end_row();
        }
    });
    if let Some(index) = remove {
        settings.rules.apps.remove(index);
    }

    ui.add_space(4.0);
    let full = settings.rules.apps.len() >= MAX_APP_RULES;
    let addable: Vec<_> = choices
        .apps
        .iter()
        .filter(|(id, _)| !settings.rules.apps.iter().any(|rule| &rule.bundle_id == id))
        .collect();
    ui.add_enabled_ui(!full && !addable.is_empty(), |ui| {
        let mut picked = None;
        ComboBox::from_id_salt("add-app")
            .selected_text("Add app…")
            .width(PICKER_WIDTH)
            .show_ui(ui, |ui| {
                for (id, name) in &addable {
                    if ui.selectable_label(false, name).on_hover_text(id).clicked() {
                        picked = Some((id.clone(), name.clone()));
                    }
                }
            })
            .response
            .on_disabled_hover_text(if full {
                format!("Up to {MAX_APP_RULES} apps")
            } else {
                "Open the app first".into()
            });
        if let Some((id, name)) = picked {
            settings.rules.add_app(&id, &name);
        }
    });
    ui.label(
        RichText::new("Safari plays through a system helper, so it can't have its own preset.")
            .small()
            .color(p.secondary),
    );
}

fn outputs(ui: &mut Ui, settings: &mut Settings, choices: &Choices, current: Option<&str>) {
    let p = theme::palette(ui);
    heading(ui, "Output presets", "Load a preset when an output is chosen, like when headphones connect.");
    let names = preset_names(settings);
    let mut changed: Option<(String, String, Option<String>)> = None;
    if settings.rules.outputs.is_empty() {
        ui.label(RichText::new("No outputs yet").color(p.secondary));
    }
    Grid::new("output-rules").num_columns(3).spacing(vec2(8.0, 6.0)).show(ui, |ui| {
        for (index, rule) in settings.rules.outputs.iter().enumerate() {
            name_cell(ui, &rule.name, current == Some(rule.uid.as_str()));
            let mut preset = Some(rule.preset.clone());
            ComboBox::from_id_salt(("output-preset", index))
                .selected_text(&rule.preset)
                .width(PICKER_WIDTH)
                .truncate()
                .show_ui(ui, |ui| {
                    for name in &names {
                        ui.selectable_value(&mut preset, Some(name.clone()), name);
                    }
                    ui.separator();
                    ui.selectable_value(&mut preset, None, "None");
                });
            if remove_button(ui, "Stop loading a preset for this output") {
                preset = None;
            }
            if preset.as_deref() != Some(rule.preset.as_str()) {
                changed = Some((rule.uid.clone(), rule.name.clone(), preset));
            }
            ui.end_row();
        }
    });
    if let Some((uid, name, preset)) = changed {
        settings.rules.set_output(&uid, &name, preset.as_deref());
        // A new preset for the output in use is heard at once.
        if current == Some(uid.as_str()) {
            settings.apply_output_rule(&uid);
        }
    }

    ui.add_space(4.0);
    let full = settings.rules.outputs.len() >= MAX_OUTPUT_RULES;
    let addable: Vec<_> = choices
        .outputs
        .iter()
        .filter(|(uid, _)| settings.rules.output(uid).is_none())
        .collect();
    ui.add_enabled_ui(!full && !addable.is_empty(), |ui| {
        let mut picked = None;
        ComboBox::from_id_salt("add-output")
            .selected_text("Add output…")
            .width(PICKER_WIDTH)
            .show_ui(ui, |ui| {
                for (uid, name) in &addable {
                    let label = if current == Some(uid.as_str()) { format!("{name} (in use)") } else { name.clone() };
                    if ui.selectable_label(false, label).clicked() {
                        picked = Some((uid.clone(), name.clone()));
                    }
                }
            })
            .response
            .on_hover_text("Starts with the preset playing now")
            .on_disabled_hover_text(if full {
                format!("Up to {MAX_OUTPUT_RULES} outputs")
            } else {
                "Every output has a preset".into()
            });
        if let Some((uid, name)) = picked {
            settings.add_output(&uid, &name);
        }
    });
}
