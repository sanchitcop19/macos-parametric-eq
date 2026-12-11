use super::presets;
use super::theme::{self, Palette};
use super::{
    AbRequest, AbView, FULL_MESSAGE, GRAPH_HOVER, LIST_HOVER, OVER_THRESHOLD_DB, Requests, View, display_order, format_balance, format_freq,
    format_gain, graphic, parse_freq, parse_gain,
};
use crate::dsp::effects::{Crossfeed, Effects, loudness_db};
use crate::dsp::graphic::COUNTS;
use crate::dsp::response;
use crate::state::{
    Band, EqState, FilterKind, MAX_BANDS, MAX_FREQ, MAX_GAIN_DB, MAX_Q, MIN_FREQ, MIN_Q, Mode,
    SLIDER_MAX_DB, Settings, SweepType, snap_balance,
};
use eframe::egui::{
    Align, Align2, Button, CentralPanel, Checkbox, Color32, ComboBox, DragValue, FontId, Frame, Id,
    Label, Layout, Margin, Panel, ProgressBar, Response, RichText, ScrollArea, Sense, Slider,
    Stroke, Ui, WidgetInfo, WidgetType, pos2, vec2,
};
use std::cell::Cell;

const ROW_HEIGHT: f32 = 22.0;
/// Column widths shared by the header and every band row.
const NUMBER_WIDTH: f32 = 22.0;
const TYPE_WIDTH: f32 = 116.0;
const VALUE_WIDTH: f32 = 84.0;
const METER_WIDTH: f32 = 96.0;
/// Room kept for the "Clipping" label so the status text does not jump when it appears.
const CLIPPING_WIDTH: f32 = 52.0;
const TONE_SLIDER_WIDTH: f32 = 120.0;
/// The suggested preamp is offered when it differs from the preamp by at least this.
const SUGGEST_THRESHOLD_DB: f32 = 0.5;

/// Output level in dB and whether the signal recently exceeded full scale.
pub struct Level {
    pub output_db: f32,
    pub clipped: bool,
}

/// The status line: the output device, or a message that may offer Undo.
pub struct Status {
    pub text: String,
    pub undo: bool,
}

/// Equalizer switch, sweep toggle, preamp, headroom and presets, and on the trailing side
/// the output level and device.
pub fn top_bar(ui: &mut Ui, settings: &mut Settings, view: &View, requests: &mut Requests) {
    let View { level, status, sample_rate, sweep_open, sweep_ready, .. } = view;
    let (sample_rate, sweep_open, sweep_ready) = (*sample_rate, *sweep_open, *sweep_ready);
    let p = &theme::palette(ui);
    ui.horizontal(|ui| {
        let state = &mut settings.eq;
        let mut on = !state.bypass;
        let toggled = switch(ui, "Equalizer", &mut on, p)
            .on_hover_text("Turn off to compare with the unprocessed sound")
            .changed();
        // The label toggles too, like a system checkbox title.
        let label = ui.add(Label::new("Equalizer").sense(Sense::click()));
        if toggled || label.clicked() {
            state.bypass = !state.bypass;
        }

        ui.add_space(12.0);
        // A sweep is a diagnostic tone; the settings live in a floating panel next to it.
        // EQ starts processing once something plays, and the tone needs it running.
        let sweep = &mut state.sweep;
        ui.add_enabled_ui(sweep_ready || sweep.enabled, |ui| {
            let mut sweep_on = sweep.enabled;
            let sweep_toggled = switch(ui, "Sweep", &mut sweep_on, p)
                .on_hover_text("Play a sweeping tone through the EQ, to find resonances. The EQ is on while it plays.")
                .on_disabled_hover_text("Available once EQ is processing audio. Play something first.")
                .changed();
            let label = ui.add(Label::new("Sweep").sense(Sense::click()));
            if sweep_toggled || label.clicked() {
                sweep.toggle();
            }
        });
        if chevron(ui, sweep_open, "Sweep settings", p).clicked() {
            requests.sweep_panel = Some(!sweep_open);
        }

        ui.add_space(16.0);
        ui.label(RichText::new("Preamp").color(p.secondary));
        // Shorter than elsewhere, to leave the device name room.
        ui.spacing_mut().slider_width = 84.0;
        let preamp = ui
            .add(
                Slider::new(&mut state.preamp_db, -MAX_GAIN_DB..=MAX_GAIN_DB)
                    .suffix(" dB")
                    .fixed_decimals(1),
            )
            .on_hover_text("Lower this if boosts make the output clip. Double-click for 0 dB.");
        if preamp.double_clicked() {
            state.preamp_db = 0.0;
        }
        ui.add_space(4.0);
        ui.checkbox(&mut state.auto_headroom, "Auto headroom")
            .on_hover_text(
                "Prevent clipping from boosts: the preamp used is turned down automatically \
                 so this curve's boosts never take the sound over full scale. The preamp \
                 slider keeps its own value.",
            );
        if state.auto_headroom {
            let auto = response::effective_preamp_db(state, sample_rate);
            ui.label(RichText::new(format_gain(auto)).color(p.secondary))
                .on_hover_text("Preamp in use now, turned down for this curve's loudest boost");
        }
        headroom(ui, state, sample_rate, p);

        ui.add_space(8.0);
        requests.preset = presets::picker(ui, settings);
        if ui
            .button("Apps & Outputs")
            .on_hover_text("Give apps their own preset, and load presets when headphones connect")
            .clicked()
        {
            requests.rules_panel = true;
        }

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            // The device name gives way first when the window is narrow.
            let reserved = METER_WIDTH + CLIPPING_WIDTH + 32.0;
            ui.scope(|ui| {
                ui.set_max_width((ui.available_width() - reserved).max(0.0));
                if status.undo && ui.link("Undo").clicked() {
                    requests.undo = true;
                }
                ui.add(Label::new(RichText::new(&status.text).color(p.secondary)).truncate())
                    .on_hover_text(&status.text);
            });
            ui.add_space(8.0);
            meter(ui, level, p);
            if level.clipped {
                // Text as well as color, so clipping never depends on seeing red.
                ui.label(RichText::new("Clipping").color(p.danger));
            }
        });
    });
}

/// How far the loudest boost stays under full scale with this preamp, and a preamp that
/// would keep it there.
fn headroom(ui: &mut Ui, state: &mut EqState, sample_rate: f64, p: &Palette) {
    if state.bypass {
        return;
    }
    let peak = response::peak_db(state, sample_rate);
    // What plays, not just what the slider says: with auto headroom on the effective
    // preamp is already capped, so this never reports the curve as over when it is not.
    let headroom = -(peak + response::effective_preamp_db(state, sample_rate));
    if headroom < -OVER_THRESHOLD_DB {
        let (color, hint) = if state.clip_protection {
            (p.secondary, "Clip Protection turns the output down while boosts go over full scale")
        } else {
            (p.danger, "The loudest boost goes past full scale, so loud audio will clip")
        };
        ui.label(RichText::new(format!("Over by {:.1} dB", -headroom)).color(color))
            .on_hover_text(hint);
    } else {
        ui.label(
            RichText::new(format!("Headroom {:.1} dB", headroom.max(0.0))).color(p.secondary),
        )
        .on_hover_text("How far the loudest boost stays under full scale");
    }
    let suggested = response::suggested_preamp_db(peak);
    // With auto headroom on it already applies this, live, and leaves the stored
    // preamp alone, so there is nothing to offer.
    if !state.auto_headroom
        && suggested < 0.0
        && (suggested - state.preamp_db).abs() >= SUGGEST_THRESHOLD_DB
        && ui
            .small_button(format!("Apply {}", format_gain(suggested)))
            .on_hover_text("Set the preamp so the loudest boost just reaches full scale")
            .clicked()
    {
        state.preamp_db = suggested;
    }
}

/// A compact on/off switch in the system style.
pub(crate) fn switch(ui: &mut Ui, name: &'static str, on: &mut bool, p: &Palette) -> Response {
    let (rect, mut response) = ui.allocate_exact_size(vec2(34.0, 20.0), Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    let enabled = ui.is_enabled();
    let value = *on;
    response.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, enabled, value, name));

    let t = ui.ctx().animate_bool_responsive(response.id, *on);
    let track = if response.hovered() { p.control_active } else { p.control };
    let painter = ui.painter();
    painter.rect_filled(rect, rect.height() / 2.0, track.lerp_to_gamma(p.accent, t));
    let radius = rect.height() / 2.0 - 2.0;
    let x = rect.left() + rect.height() / 2.0 + t * (rect.width() - rect.height());
    painter.circle_filled(pos2(x, rect.center().y), radius, Color32::WHITE);
    response
}

/// A small chevron button that opens or closes a side panel. Laid out like a button so it
/// is easy to hit.
fn chevron(ui: &mut Ui, open: bool, hint: &str, p: &Palette) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(16.0, 18.0), Sense::click());
    let color = if response.hovered() { p.control_active } else { p.secondary };
    let center = rect.center();
    // Open points down, closed points right.
    let half = 4.0;
    let points = if open {
        vec![center + vec2(-half, -half * 0.5), center + vec2(half, -half * 0.5), center + vec2(0.0, half)]
    } else {
        vec![center + vec2(-half * 0.5, -half), center + vec2(half, 0.0), center + vec2(-half * 0.5, half)]
    };
    ui.painter().add(eframe::egui::Shape::convex_polygon(points, color, eframe::egui::Stroke::NONE));
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, hint));
    response.on_hover_text(hint)
}

/// Mutually exclusive choices drawn as one rounded control, like a macOS segmented
/// control: a shared track with the chosen segment filled. Returns the segment clicked,
/// if any, with its hover text shown.
pub fn segmented(ui: &mut Ui, options: &[(&str, bool, &str)]) -> Option<usize> {
    let p = &theme::palette(ui);
    let mut clicked = None;
    Frame::new()
        .fill(p.control)
        .corner_radius(7)
        .inner_margin(Margin::same(2))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.spacing_mut().button_padding = vec2(10.0, 2.0);
            ui.visuals_mut().widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
            ui.visuals_mut().widgets.inactive.bg_fill = Color32::TRANSPARENT;
            // In a row even where the caller lays out top to bottom, as on a card.
            ui.horizontal(|ui| {
                for (index, &(label, selected, hint)) in options.iter().enumerate() {
                    let response = ui.selectable_label(selected, label);
                    let response = if hint.is_empty() { response } else { response.on_hover_text(hint) };
                    if response.clicked() {
                        clicked = Some(index);
                    }
                }
            });
        });
    clicked
}

/// The sweep's settings, shown in a floating panel next to the Sweep switch: what it
/// sweeps between, how fast, how loud, and how far along it is.
pub fn sweep_panel(ui: &mut Ui, state: &mut EqState, marks: &mut Vec<f32>, playing: Option<(f32, f32)>) {
    let p = &theme::palette(ui);
    let sweep = &mut state.sweep;
    ui.set_min_width(264.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new("Sweep").strong());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some((freq, progress)) = playing {
                ui.add(ProgressBar::new(progress).desired_width(120.0).text(format_freq(freq)));
            }
        });
    });
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new("Type").color(p.secondary));
        ui.selectable_value(&mut sweep.sweep_type, SweepType::Logarithmic, "Logarithmic")
            .on_hover_text("The tone spends equal time per octave, like an audio sweep");
        ui.selectable_value(&mut sweep.sweep_type, SweepType::Linear, "Linear")
            .on_hover_text("The tone gains the same number of Hz every second");
    });
    ui.horizontal(|ui| {
        ui.label(RichText::new("From").color(p.secondary));
        ui.spacing_mut().slider_width = 64.0;
        ui.add(
            DragValue::new(&mut sweep.start_freq)
                .range(MIN_FREQ..=MAX_FREQ)
                .speed(1.0)
                .max_decimals(0)
                .suffix(" Hz"),
        );
        ui.label(RichText::new("to").color(p.secondary));
        ui.add(
            DragValue::new(&mut sweep.end_freq)
                .range(MIN_FREQ..=MAX_FREQ)
                .speed(1.0)
                .max_decimals(0)
                .suffix(" Hz"),
        );
    });
    ui.horizontal(|ui| {
        ui.label(RichText::new("Duration").color(p.secondary));
        ui.spacing_mut().slider_width = 144.0;
        ui.add(Slider::new(&mut sweep.duration, 0.5..=15.0).step_by(0.5).suffix(" s"));
    });
    ui.horizontal(|ui| {
        ui.label(RichText::new("Level").color(p.secondary));
        ui.spacing_mut().slider_width = 144.0;
        ui.add(Slider::new(&mut sweep.level, -48.0..=0.0).step_by(1.0).suffix(" dB").max_decimals(0))
            .on_hover_text("How loud the sweep is, against full scale. Negative keeps it safe.");
    });
    ui.separator();
    ui.horizontal(|ui| {
        ui.label(RichText::new("Marked peaks").color(p.secondary));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.add_enabled(!marks.is_empty(), Button::new("Clear").small()).clicked() {
                marks.clear();
            }
        });
    });
    if marks.is_empty() {
        ui.label(
            RichText::new("Press Space when the sweep rings to mark it on the curve.")
                .small()
                .color(p.secondary),
        );
    } else {
        let mut remove = None;
        ui.horizontal_wrapped(|ui| {
            for (index, &freq) in marks.iter().enumerate() {
                let chip = Button::new(RichText::new(format!("{}  \u{00d7}", format_freq(freq))).color(p.marker)).small();
                if ui.add(chip).on_hover_text("Remove this mark").clicked() {
                    remove = Some(index);
                }
            }
        });
        if let Some(index) = remove {
            marks.remove(index);
        }
    }
    ui.add_space(2.0);
    ui.label(RichText::new("Plays in place of system audio, through the EQ.").small().color(p.secondary));
}

fn meter(ui: &mut Ui, level: &Level, p: &Palette) {
    const FLOOR_DB: f32 = -60.0;
    let (rect, response) = ui.allocate_exact_size(vec2(METER_WIDTH, 4.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 2.0, p.control);
    let fraction = ((level.output_db - FLOOR_DB) / -FLOOR_DB).clamp(0.0, 1.0);
    let mut filled = rect;
    filled.set_width(rect.width() * fraction);
    let color = if level.clipped { p.danger } else { p.accent };
    painter.rect_filled(filled, 2.0, color);
    response.on_hover_text(format!("Output peak {:.1} dB", level.output_db.max(FLOOR_DB)));
}

fn row_frame(fill: Color32) -> Frame {
    Frame::new()
        .fill(fill)
        .corner_radius(6)
        .inner_margin(Margin::symmetric(8, 3))
}

/// The lower half of the window: the mode, the bands or sliders, the buttons that act on
/// them, and bass, treble and balance.
pub fn editor(ui: &mut Ui, settings: &mut Settings, selected: &mut Option<usize>, view: &View, requests: &mut Requests) {
    let p = &theme::palette(ui);
    let (state, effects) = (&mut settings.eq, &mut settings.effects);
    let ab = view.ab.as_ref();
    row_frame(Color32::TRANSPARENT).show(ui, |ui| {
        ui.horizontal(|ui| {
            let parametric = state.mode == Mode::Parametric;
            let hints = [
                ("Parametric", parametric, "Up to 32 bands of any type, placed anywhere (\u{2318}1)"),
                ("Graphic", !parametric, "Fixed bands with a slider each (\u{2318}2)"),
            ];
            let mode = match segmented(ui, &hints) {
                Some(0) => Mode::Parametric,
                Some(_) => Mode::Graphic,
                None => state.mode,
            };
            if mode != state.mode {
                state.mode = mode;
                *selected = None;
            }
            ui.add_space(12.0);
            if ui.button("\u{2039} Simple settings").on_hover_text("Back to bass, treble, fixes and the rest, each with what up and down do").clicked() {
                settings.show_bands = false;
            }
            ui.add_space(12.0);
            match state.mode {
                Mode::Graphic => {
                    let mut count = state.graphic.band_count;
                    ComboBox::from_id_salt("band-count")
                        .selected_text(format!("{count} bands"))
                        .show_ui(ui, |ui| {
                            for n in COUNTS {
                                ui.selectable_value(&mut count, n, format!("{n} bands"));
                            }
                        })
                        .response
                        .on_hover_text("Number of sliders. The curve keeps its shape.");
                    state.graphic.set_band_count(count);
                }
                Mode::Parametric => {
                    ui.label(
                        RichText::new(format!("{} of {MAX_BANDS} bands", state.bands.len()))
                            .color(p.secondary),
                    );
                }
            }
        });
    });

    // The buttons and tone controls take the height they need at the bottom, and the bands
    // or sliders fill what is left. Sizing either by a guess would let the panel outgrow
    // itself a little every frame.
    Panel::bottom("editor-footer")
        .frame(Frame::NONE)
        .show_separator_line(false)
        .resizable(false)
        .show(ui, |ui| {
            row_frame(Color32::TRANSPARENT).show(ui, |ui| {
                ui.horizontal(|ui| {
                    buttons(ui, state, selected, requests);
                    ui.add_space(8.0);
                    ab_controls(ui, ab, requests);
                });
            });
            row_frame(Color32::TRANSPARENT).show(ui, |ui| {
                ui.horizontal(|ui| tone(ui, state));
            });
            row_frame(Color32::TRANSPARENT).show(ui, |ui| {
                ui.horizontal(|ui| effects_row(ui, effects, view.volume_db));
            });
        });
    CentralPanel::default().frame(Frame::NONE).show(ui, |ui| match state.mode {
        Mode::Parametric => band_list(ui, state, selected, requests),
        Mode::Graphic => {
            Frame::new().inner_margin(Margin::symmetric(8, 0)).show(ui, |ui| {
                graphic::sliders(ui, &mut state.graphic);
            });
        }
    });
}

fn buttons(ui: &mut Ui, state: &mut EqState, selected: &mut Option<usize>, requests: &mut Requests) {
    if state.mode == Mode::Parametric {
        let full = state.bands.len() >= MAX_BANDS;
        let add = ui
            .add_enabled(!full, Button::new("Add Band"))
            .on_disabled_hover_text(FULL_MESSAGE);
        if add.clicked() {
            state.add_band(selected);
        }
        let remove = ui
            .add_enabled(!state.bands.is_empty(), Button::new("Remove All"))
            .on_hover_text("Remove every band. Undo with ⌘Z.");
        if remove.clicked() {
            state.bands.clear();
            *selected = None;
            requests.undoable = Some("All bands removed".into());
        }
    }
    let (hint, done) = match state.mode {
        Mode::Parametric => ("Restore the default flat bands and preamp", "Bands and preamp reset"),
        Mode::Graphic => ("Put every slider and the preamp at 0", "Sliders and preamp reset"),
    };
    if ui
        .add_enabled(state.can_reset() || state.tone_set(), Button::new("Reset"))
        .on_hover_text(format!("{hint}. Undo with ⌘Z."))
        .clicked()
    {
        if state.can_reset() {
            state.reset();
            *selected = None;
            requests.undoable = Some(done.into());
        } else {
            requests.notice = Some("Bass, treble and balance reset by double-clicking their sliders".into());
        }
    }
    ui.add_space(8.0);
    ui.checkbox(&mut state.clip_protection, "Clip Protection")
        .on_hover_text("Turns the output down for a moment when boosts would make it clip");
}

/// Set A, then switch between it and the current settings at matched loudness.
pub(crate) fn ab_controls(ui: &mut Ui, ab: Option<&AbView>, requests: &mut Requests) {
    let p = &theme::palette(ui);
    if ui
        .button("Smart & Compare")
        .on_hover_text("Smart EQ for each song, and your sound against the original at matched volume, plainly or blind (\u{2318}K)")
        .clicked()
    {
        requests.listen = true;
    }
    let Some(ab) = ab else {
        if ui
            .button("Set A")
            .on_hover_text("Remember this sound as A, make your change, then compare the two at matched volume (\u{2325}\u{2318}B)")
            .clicked()
        {
            requests.ab = Some(AbRequest::Set);
        }
        return;
    };
    // The two sides as a segmented switch; clicking the other side switches.
    let sides = [
        ("A", ab.hearing_a, "Hear A, the sound you remembered (\u{2325}\u{2318}B to switch)"),
        ("B", !ab.hearing_a, "Hear B, your current settings (\u{2325}\u{2318}B to switch)"),
    ];
    if let Some(side) = segmented(ui, &sides)
        && (side == 0) != ab.hearing_a
    {
        requests.ab = Some(AbRequest::Toggle);
    }
    let (trim_a, trim_b) = ab.trims;
    let text = match (trim_a < -0.05, trim_b < -0.05) {
        (true, _) => format!("Matched: A {}", format_gain(trim_a)),
        (_, true) => format!("Matched: B {}", format_gain(trim_b)),
        _ => "Same loudness".to_owned(),
    };
    ui.label(RichText::new(text).color(p.secondary))
        .on_hover_text("The louder side is turned down by this much, so neither sounds better for being louder");
    if ui.small_button("\u{00d7}").on_hover_text("Forget A").clicked() {
        requests.ab = Some(AbRequest::Clear);
    }
}

/// Bass and treble shelves and the left/right balance, shared by both modes.
fn tone(ui: &mut Ui, state: &mut EqState) {
    let p = &theme::palette(ui);
    ui.spacing_mut().slider_width = TONE_SLIDER_WIDTH;
    let caption = |ui: &mut Ui, text: &str| {
        ui.label(RichText::new(text).color(p.secondary));
    };
    for (name, value, hint) in [
        ("Bass", &mut state.bass_db, "Low shelf. Double-click for 0 dB."),
        ("Treble", &mut state.treble_db, "High shelf. Double-click for 0 dB."),
    ] {
        caption(ui, name);
        let slider = ui
            .add(
                Slider::new(value, -SLIDER_MAX_DB..=SLIDER_MAX_DB)
                    .step_by(0.5)
                    .custom_formatter(|v, _| format_gain(v as f32))
                    .custom_parser(parse_gain),
            )
            .on_hover_text(hint);
        if slider.double_clicked() {
            *value = 0.0;
        }
        ui.add_space(12.0);
    }
    caption(ui, "Balance");
    let slider = ui
        .add(
            Slider::new(&mut state.balance, -1.0..=1.0)
                .step_by(0.01)
                .custom_formatter(|v, _| format_balance(v as f32))
                .custom_parser(parse_balance),
        )
        .on_hover_text("Turns the other side down. Double-click to centre.");
    if slider.double_clicked() {
        state.balance = 0.0;
    }
    state.balance = snap_balance(state.balance);
}

/// Crossfeed and loudness compensation, which stay on whatever preset or output plays.
fn effects_row(ui: &mut Ui, effects: &mut Effects, volume_db: Option<f32>) {
    let p = &theme::palette(ui);
    ui.label(RichText::new("Crossfeed").color(p.secondary)).on_hover_text(
        "For headphones: lets each ear hear a little of the other side, as with speakers, \
         so hard-panned mixes tire you less. Off for speakers.",
    );
    for option in Crossfeed::ALL {
        let hint = match option {
            Crossfeed::Off => "Each ear hears its own channel only",
            Crossfeed::Light => "A touch of the other side (700 Hz, 4.5 dB)",
            Crossfeed::Medium => "Close to speakers in a room (700 Hz, 6 dB)",
            Crossfeed::Strong => "Most like speakers, narrowest (650 Hz, 9.5 dB)",
        };
        ui.selectable_value(&mut effects.crossfeed, option, option.label()).on_hover_text(hint);
    }
    ui.add_space(16.0);
    ui.checkbox(&mut effects.loudness, "Loudness").on_hover_text(
        "Lifts bass and a little treble as you turn the volume down, since the ear hears both \
         less at low levels. Flat near full volume.",
    );
    if effects.loudness {
        let text = match volume_db {
            Some(db) => match loudness_db(db) {
                (bass, _) if bass > 0.0 => format!("Bass {}", format_gain(bass)),
                _ => "Flat at this volume".to_owned(),
            },
            None => "This output has no volume control".to_owned(),
        };
        ui.label(RichText::new(text).color(p.secondary));
    }
}

/// "L 30", "R 30", "Centre", or a number from -100 (left) to 100 (right).
fn parse_balance(text: &str) -> Option<f64> {
    let text = text.trim().to_lowercase();
    if text.starts_with("c") {
        return Some(0.0);
    }
    let (sign, rest) = match text.strip_prefix('l') {
        Some(rest) => (-1.0, rest),
        None => (1.0, text.strip_prefix('r').unwrap_or(&text)),
    };
    parse_gain(rest).map(|v| sign * v / 100.0)
}

/// One editable row per band under a header that names the columns.
fn band_list(ui: &mut Ui, state: &mut EqState, selected: &mut Option<usize>, requests: &mut Requests) {
    let p = &theme::palette(ui);
    let mut delete = None;
    let note = Cell::new(None);
    // Rows are listed by frequency, but storage order is kept for ids and edits.
    let order = display_order(ui, &state.bands);

    row_frame(Color32::TRANSPARENT).show(ui, |ui| {
        ui.horizontal(|ui| {
            let header = |ui: &mut Ui, width: f32, text: &str| {
                ui.add_sized(
                    [width, 14.0],
                    Label::new(RichText::new(text).small().color(p.secondary)),
                );
            };
            header(ui, NUMBER_WIDTH, "");
            header(ui, ROW_HEIGHT, "On");
            header(ui, TYPE_WIDTH, "Type");
            header(ui, VALUE_WIDTH, "Frequency");
            header(ui, VALUE_WIDTH, "Gain");
            header(ui, VALUE_WIDTH, "Q");
            header(ui, ROW_HEIGHT, "");
            // How to edit on the graph, where there is room for it.
            if !state.bands.is_empty() {
                ui.add(
                    Label::new(
                        RichText::new(
                            "On the graph: drag a band to move it \u{00b7} scroll over it for Q \u{00b7} \
                             right-click for more \u{00b7} arrow keys nudge the selected band",
                        )
                        .small()
                        .color(p.secondary.gamma_multiply(0.8)),
                    )
                    .truncate(),
                );
            }
        });
    });

    let mut list_hover = None;
    ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 1.0;
        if state.bands.is_empty() {
            row_frame(Color32::TRANSPARENT).show(ui, |ui| {
                ui.label(
                    RichText::new(
                        "No bands yet. Double-click the curve or use Add Band. Each band \
                         shapes one part of the sound.",
                    )
                    .color(p.secondary),
                );
            });
        }
        let graph_hover = ui.data(|d| d.get_temp::<usize>(Id::new(GRAPH_HOVER)));
        for (display, &index) in order.iter().enumerate() {
            let band = &mut state.bands[index];
            // The selected row, and the one whose node is under the pointer, take a tint
            // of the band's color, tying the row to its node on the graph.
            let color = theme::band_color(ui, display);
            let fill = if *selected == Some(index) {
                color.gamma_multiply(0.16)
            } else if graph_hover == Some(index) {
                color.gamma_multiply(0.08)
            } else {
                Color32::TRANSPARENT
            };
            let shown = row_frame(fill).show(ui, |ui| {
                ui.horizontal(|ui| band_row(ui, index, display + 1, color, band, p, &note)).inner
            });
            if shown.response.contains_pointer() {
                list_hover = Some(index);
            }
            let row = shown.inner;
            if row.touched {
                *selected = Some(index);
            }
            if row.delete {
                delete = Some((index, display + 1));
            }
        }
    });

    ui.data_mut(|d| match list_hover {
        Some(index) => {
            d.insert_temp(Id::new(LIST_HOVER), index);
        }
        None => {
            d.remove_temp::<usize>(Id::new(LIST_HOVER));
        }
    });

    if let Some((index, number)) = delete {
        state.bands.remove(index);
        *selected = None;
        requests.undoable = Some(format!("Band {number} deleted"));
    }
    if let Some(message) = note.get() {
        requests.notice = Some(message.into());
    }
}

struct RowResult {
    /// The row was interacted with and should become the selection.
    touched: bool,
    delete: bool,
}

/// Parses typed text with `parse`, and leaves a message in `note` when the text is not a
/// number or falls outside `range`, which the field then clamps to.
fn checked<'a>(
    parse: fn(&str) -> Option<f64>,
    range: std::ops::RangeInclusive<f64>,
    limited: &'static str,
    note: &'a Cell<Option<&'static str>>,
) -> impl Fn(&str) -> Option<f64> + 'a {
    move |text| match parse(text) {
        None => {
            note.set(Some("Enter a number."));
            None
        }
        Some(value) => {
            if !range.contains(&value) {
                note.set(Some(limited));
            }
            Some(value)
        }
    }
}

fn band_row(
    ui: &mut Ui,
    index: usize,
    number: usize,
    color: Color32,
    band: &mut Band,
    p: &Palette,
    note: &Cell<Option<&'static str>>,
) -> RowResult {
    let mut touched = false;
    let mut track = |response: &Response| {
        touched |= response.clicked() || response.dragged() || response.gained_focus();
    };

    track(&badge(ui, number, band.enabled, color, p));
    ui.scope(|ui| {
        // A tighter radius than buttons, so the box reads as a checkbox and not a radio button.
        let widgets = &mut ui.visuals_mut().widgets;
        for state in [&mut widgets.inactive, &mut widgets.hovered, &mut widgets.active] {
            state.corner_radius = 4.into();
        }
        track(&ui.add_sized(
            [ROW_HEIGHT, ROW_HEIGHT],
            Checkbox::without_text(&mut band.enabled),
        ));
    });
    let kind = ComboBox::from_id_salt(("kind", index))
        .selected_text(band.kind.label())
        .width(TYPE_WIDTH)
        .show_ui(ui, |ui| {
            for kind in FilterKind::ALL {
                ui.selectable_value(&mut band.kind, kind, kind.label());
            }
        });
    track(&kind.response);

    let (freq_speed, q_speed) = (band.freq * 0.01, band.q * 0.01);
    track(&ui.add_sized(
        [VALUE_WIDTH, ROW_HEIGHT],
        DragValue::new(&mut band.freq)
            .range(MIN_FREQ..=MAX_FREQ)
            .speed(freq_speed)
            .custom_formatter(|v, _| {
                if v < 100.0 { format!("{v:.1}") } else { format!("{v:.0}") }
            })
            .custom_parser(checked(
                parse_freq,
                MIN_FREQ as f64..=MAX_FREQ as f64,
                "Frequency limited to 20 Hz to 20 kHz.",
                note,
            ))
            .update_while_editing(false)
            .suffix(" Hz"),
    ));
    ui.add_enabled_ui(band.kind.has_gain(), |ui| {
        let gain = ui.add_sized(
            [VALUE_WIDTH, ROW_HEIGHT],
            DragValue::new(&mut band.gain_db)
                .range(-MAX_GAIN_DB..=MAX_GAIN_DB)
                .speed(0.1)
                .fixed_decimals(1)
                .custom_parser(checked(
                    parse_gain,
                    -MAX_GAIN_DB as f64..=MAX_GAIN_DB as f64,
                    "Gain limited to \u{2212}24 dB to +24 dB.",
                    note,
                ))
                .update_while_editing(false)
                .suffix(" dB"),
        );
        track(&gain.on_disabled_hover_text("Pass filters have no gain"));
    });
    track(&ui.add_sized(
        [VALUE_WIDTH, ROW_HEIGHT],
        DragValue::new(&mut band.q)
            .range(MIN_Q..=MAX_Q)
            .speed(q_speed)
            .fixed_decimals(2)
            .custom_parser(checked(
                parse_gain,
                MIN_Q as f64..=MAX_Q as f64,
                "Q limited to 0.1 to 18.",
                note,
            ))
            .update_while_editing(false),
    ));

    let delete = ui
        .add_sized(
            [ROW_HEIGHT, ROW_HEIGHT],
            Button::new(RichText::new("\u{2212}").color(p.secondary)).frame(false),
        )
        .on_hover_text("Delete Band")
        .clicked();
    RowResult { touched, delete }
}

/// The band's number in a dot of its color, matching its node on the graph. Hollow while
/// the band is off.
fn badge(ui: &mut Ui, number: usize, enabled: bool, color: Color32, p: &Palette) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(NUMBER_WIDTH, ROW_HEIGHT), Sense::click());
    let text = number.to_string();
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, format!("Band {text}")));
    let radius = 9.0;
    let painter = ui.painter();
    let font = FontId::proportional(if number >= 10 { theme::CAPTION } else { theme::SMALL });
    if enabled {
        painter.circle_filled(rect.center(), radius, color);
        painter.text(rect.center(), Align2::CENTER_CENTER, text, font, theme::text_on(color));
    } else {
        painter.circle_stroke(rect.center(), radius - 0.75, Stroke::new(1.5, color.gamma_multiply(0.7)));
        painter.text(rect.center(), Align2::CENTER_CENTER, text, font, p.secondary);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn balance_reads_sides_and_numbers() {
        assert_eq!(parse_balance("L 30"), Some(-0.3));
        assert_eq!(parse_balance("r30"), Some(0.3));
        assert_eq!(parse_balance("Centre"), Some(0.0));
        assert_eq!(parse_balance("-50"), Some(-0.5));
        assert_eq!(parse_balance("left"), None);
    }

    #[test]
    fn typed_values_out_of_range_leave_a_message() {
        let note = Cell::new(None);
        let parse = checked(parse_freq, 20.0..=20_000.0, "limited", &note);
        assert_eq!(parse("1.5k"), Some(1_500.0));
        assert_eq!(note.get(), None);
        assert_eq!(parse("30k"), Some(30_000.0));
        assert_eq!(note.get(), Some("limited"));
        assert_eq!(parse("loud"), None);
        assert_eq!(note.get(), Some("Enter a number."));
    }
}
