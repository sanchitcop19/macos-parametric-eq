//! The headphone picker: search the bundled AutoEq corrections by model and use one.

use super::theme;
use crate::headphones::{self, Headphone};
use eframe::egui::{Align2, Context, Id, Key, RichText, ScrollArea, TextEdit, Window, vec2};

/// Most matches listed at once. A few words narrow 6,000 models to a handful.
const SHOWN: usize = 60;
const WIDTH: f32 = 340.0;

/// What happened in the picker this frame.
pub enum Picked {
    /// Still choosing.
    Nothing,
    Closed,
    Use(&'static Headphone),
}

/// Shows the picker with `query` in its search field.
pub fn show(ctx: &Context, query: &mut String) -> Picked {
    let mut picked = Picked::Nothing;
    let mut open = true;
    Window::new("Headphone correction")
        .id(Id::new("headphone-picker"))
        .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .resizable(false)
        .collapsible(false)
        .open(&mut open)
        .show(ctx, |ui| {
            let p = &theme::palette(ui);
            ui.set_width(WIDTH);
            ui.label(
                RichText::new(
                    "Corrects your model to the Harman target, the sound most listeners \
                     prefer in blind tests. Measurements from AutoEq.",
                )
                .small()
                .color(p.secondary),
            );
            ui.add_space(6.0);
            let field = ui.add(
                TextEdit::singleline(query)
                    .hint_text("Search 6,000 headphones, e.g. HD 600")
                    .desired_width(f32::INFINITY),
            );
            if !field.has_focus() && query.is_empty() {
                field.request_focus();
            }
            let found = headphones::search(query, SHOWN);
            if field.lost_focus()
                && ui.input(|i| i.key_pressed(Key::Enter))
                && let Some(first) = found.first()
            {
                picked = Picked::Use(first);
            }
            ui.add_space(4.0);
            ScrollArea::vertical().max_height(260.0).auto_shrink([false, true]).show(ui, |ui| {
                if query.trim().is_empty() {
                    ui.label(RichText::new("Type your headphone's brand or model.").color(p.secondary));
                } else if found.is_empty() {
                    ui.label(
                        RichText::new("No match. Try fewer words, or just the model number.")
                            .color(p.secondary),
                    );
                }
                for headphone in &found {
                    let row = ui
                        .selectable_label(false, headphone.name)
                        .on_hover_text(format!("Measured by {}", headphone.source));
                    if row.clicked() {
                        picked = Picked::Use(headphone);
                    }
                }
            });
            ui.add_space(4.0);
            ui.label(
                RichText::new("Saved as a preset named after the model. Undo with ⌘Z.")
                    .small()
                    .color(p.secondary),
            );
        });
    if !open || ctx.input(|i| i.key_pressed(Key::Escape)) {
        return Picked::Closed;
    }
    picked
}
