//! The Smart EQ & Compare window: switch smart EQ on, see what it is doing, and compare
//! your sound with the original, plainly or blind.

use super::{format_gain, theme};
use crate::compare::{Against, Compare, ROUNDS};
use crate::smart::{FILTERS, SmartSettings};
use eframe::egui::{Align2, Button, Context, Id, Key, RichText, Ui, Window, vec2};

const WIDTH: f32 = 330.0;
const REGIONS: [&str; FILTERS] = ["Bass", "Low mids", "Mids", "Presence", "Treble"];

/// What the window shows.
pub struct ListenView<'a> {
    pub smart: &'a SmartSettings,
    /// What smart EQ is playing now, in dB per region.
    pub gains: [f32; FILTERS],
    pub compare: &'a Compare,
}

/// What was asked this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    ToggleSmart,
    ToggleHeavy,
    Against(Against),
    /// Hear the other side (true) or yours.
    HearOther(bool),
    StartBlind,
    /// Hear X (true) or Y in a blind round.
    HearX(bool),
    /// X (true) or Y sounded better.
    Pick(bool),
    EndBlind,
    Close,
}

pub fn show(ctx: &Context, view: &ListenView) -> Vec<Action> {
    let mut actions = Vec::new();
    let mut open = true;
    Window::new("Smart EQ & Compare")
        .id(Id::new("listen"))
        .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .resizable(false)
        .collapsible(false)
        .open(&mut open)
        .show(ctx, |ui| {
            ui.set_width(WIDTH);
            smart_section(ui, view, &mut actions);
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(4.0);
            compare_section(ui, view.compare, &mut actions);
        });
    if !open || ctx.input(|i| i.key_pressed(Key::Escape)) {
        actions.push(Action::Close);
    }
    actions
}

fn smart_section(ui: &mut Ui, view: &ListenView, actions: &mut Vec<Action>) {
    let p = &theme::palette(ui);
    let smart = view.smart;
    ui.label(RichText::new("Smart EQ").strong());
    let mut enabled = smart.enabled;
    if ui
        .checkbox(&mut enabled, "Balance each song")
        .on_hover_text(
            "Listens to each song and nudges bass, mids and treble part of the way towards \
             your usual sound. At most 3 dB, gliding slowly. An estimate from the music, \
             not a measurement.",
        )
        .changed()
    {
        actions.push(Action::ToggleSmart);
    }
    let mut heavy = smart.heavy;
    if ui
        .checkbox(&mut heavy, "Heavy & prog tuning")
        .on_hover_text("A starting point for dense guitar music: more kick, less low-mid mud and upper-mid harshness")
        .changed()
    {
        actions.push(Action::ToggleHeavy);
    }
    let text = if smart.enabled && smart.library.seconds < 60.0 {
        format!("Learning your music: {:.0} of 60 seconds heard", smart.library.seconds)
    } else if view.gains.iter().any(|g| g.abs() >= 0.05) {
        let parts: Vec<String> = REGIONS
            .iter()
            .zip(view.gains)
            .map(|(name, g)| format!("{name} {}", format_gain(g)))
            .collect();
        format!("Now: {}", parts.join(" · "))
    } else if smart.active() {
        "Now: no change needed".into()
    } else {
        "Off".into()
    };
    ui.label(RichText::new(text).small().color(p.secondary));
}

fn compare_section(ui: &mut Ui, compare: &Compare, actions: &mut Vec<Action>) {
    let p = &theme::palette(ui);
    ui.label(RichText::new("Compare").strong());
    ui.horizontal(|ui| {
        ui.label(RichText::new("Against").color(p.secondary));
        for against in [Against::Original, Against::SmartOff] {
            if ui.selectable_label(compare.against == against, against.label()).clicked()
                && compare.against != against
            {
                actions.push(Action::Against(against));
            }
        }
    });
    ui.add_space(4.0);
    let space = ui.input(|i| i.key_pressed(Key::Space));
    match &compare.blind {
        None => {
            ui.horizontal(|ui| {
                let size = vec2((WIDTH - 8.0) / 2.0, 30.0);
                for (label, other) in [("Yours", false), (compare.against.label(), true)] {
                    let button = Button::new(RichText::new(label).strong())
                        .selected(compare.hearing_other == other)
                        .min_size(size);
                    if ui.add(button).clicked() && compare.hearing_other != other {
                        actions.push(Action::HearOther(other));
                    }
                }
            });
            if space {
                actions.push(Action::HearOther(!compare.hearing_other));
            }
            ui.label(
                RichText::new("Space switches. Both play at the same loudness.")
                    .small()
                    .color(p.secondary),
            );
            ui.add_space(4.0);
            if ui
                .button(format!("Blind Test ({ROUNDS} Rounds)"))
                .on_hover_text("Plays the two as X and Y in a random order. Pick the one you like; the result shows which it was.")
                .clicked()
            {
                actions.push(Action::StartBlind);
            }
        }
        Some(blind) if !blind.done() => {
            ui.label(format!("Round {} of {ROUNDS}: which sounds better?", blind.round + 1));
            ui.horizontal(|ui| {
                let size = vec2((WIDTH - 8.0) / 2.0, 30.0);
                for (label, x) in [("Play X", true), ("Play Y", false)] {
                    let button = Button::new(label).selected(blind.hearing_x == x).min_size(size);
                    if ui.add(button).clicked() && blind.hearing_x != x {
                        actions.push(Action::HearX(x));
                    }
                }
            });
            if space {
                actions.push(Action::HearX(!blind.hearing_x));
            }
            ui.horizontal(|ui| {
                let size = vec2((WIDTH - 8.0) / 2.0, 24.0);
                for (label, x) in [("X Is Better", true), ("Y Is Better", false)] {
                    if ui.add(Button::new(label).min_size(size)).clicked() {
                        actions.push(Action::Pick(x));
                    }
                }
            });
            if ui.small_button("Stop").clicked() {
                actions.push(Action::EndBlind);
            }
        }
        Some(blind) => {
            let other = match compare.against {
                Against::Original => "the original",
                Against::SmartOff => "your EQ without smart EQ",
            };
            let verdict = match blind.picked_yours {
                n if n * 5 >= ROUNDS * 4 => "You clearly prefer your sound.".to_owned(),
                n if n * 5 <= ROUNDS => format!("You preferred {other}."),
                _ => "Too close to call: the two are hard to tell apart.".to_owned(),
            };
            ui.label(format!("You picked your sound {} of {ROUNDS} times.", blind.picked_yours));
            ui.label(RichText::new(verdict).color(p.secondary));
            if ui.button("Done").clicked() {
                actions.push(Action::EndBlind);
            }
        }
    }
}
