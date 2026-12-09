use crate::dsp::effects::Crossfeed;
use crate::state::{Mode, builtins};
use crate::tray::Tray;
use crate::ui::presets::PresetAction;
use eframe::egui;
use muda::accelerator::{Accelerator, Code, Modifiers};
use muda::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use std::sync::mpsc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Undo,
    Redo,
    ToggleBypass,
    SetMode(Mode),
    AddBand,
    DeleteBand,
    RemoveAllBands,
    Reset,
    TogglePerDevice,
    Preset(PresetAction),
    ShowWindow,
    ToggleLogin,
    Quit,
    /// Remember the current sound as A.
    SetAbReference,
    /// Switch between A and the current settings.
    ToggleAb,
    /// Balance each song as it plays.
    ToggleSmart,
    /// Add the heavy & prog tuning.
    ToggleHeavy,
    /// Open the Smart EQ & Compare window.
    OpenListen,
    SetCrossfeed(Crossfeed),
    ToggleLoudness,
    /// Turn the ⌃⌥⌘ shortcuts on or off.
    ToggleShortcuts,
    /// Load the preset this many places on, from a shortcut.
    StepPreset(isize),
}

/// Menu item id of the preset at an index: "preset:3".
const PRESET_ID: &str = "preset:";

impl Command {
    /// Every command with a fixed menu item. Presets get theirs as they are created.
    const FIXED: [Command; 31] = [
        Command::Undo,
        Command::Redo,
        Command::ToggleBypass,
        Command::SetMode(Mode::Parametric),
        Command::SetMode(Mode::Graphic),
        Command::AddBand,
        Command::DeleteBand,
        Command::RemoveAllBands,
        Command::Reset,
        Command::TogglePerDevice,
        Command::Preset(PresetAction::Save),
        Command::Preset(PresetAction::SaveAs),
        Command::Preset(PresetAction::Rename),
        Command::Preset(PresetAction::Delete),
        Command::Preset(PresetAction::Import),
        Command::Preset(PresetAction::Export),
        Command::Preset(PresetAction::Headphones),
        Command::ShowWindow,
        Command::ToggleLogin,
        Command::SetAbReference,
        Command::ToggleAb,
        Command::ToggleSmart,
        Command::ToggleHeavy,
        Command::OpenListen,
        Command::SetCrossfeed(Crossfeed::Off),
        Command::SetCrossfeed(Crossfeed::Light),
        Command::SetCrossfeed(Crossfeed::Medium),
        Command::SetCrossfeed(Crossfeed::Strong),
        Command::ToggleLoudness,
        Command::ToggleShortcuts,
        Command::Quit,
    ];

    pub fn id(self) -> String {
        match self {
            Command::Undo => "undo".into(),
            Command::Redo => "redo".into(),
            Command::ToggleBypass => "bypass".into(),
            Command::SetMode(Mode::Parametric) => "parametric".into(),
            Command::SetMode(Mode::Graphic) => "graphic".into(),
            Command::AddBand => "add-band".into(),
            Command::DeleteBand => "delete-band".into(),
            Command::RemoveAllBands => "remove-all-bands".into(),
            Command::Reset => "reset".into(),
            Command::TogglePerDevice => "per-device".into(),
            Command::Preset(PresetAction::Select(index)) => format!("{PRESET_ID}{index}"),
            Command::Preset(PresetAction::Save) => "save-preset".into(),
            Command::Preset(PresetAction::SaveAs) => "save-preset-as".into(),
            Command::Preset(PresetAction::Rename) => "rename-preset".into(),
            Command::Preset(PresetAction::Delete) => "delete-preset".into(),
            // Only the preset picker's rows rename and delete a preset other than the active
            // one, so these never become menu items.
            Command::Preset(PresetAction::RenameAt(index)) => format!("rename-preset:{index}"),
            Command::Preset(PresetAction::DeleteAt(index)) => format!("delete-preset:{index}"),
            Command::Preset(PresetAction::Import) => "import-preset".into(),
            Command::Preset(PresetAction::Export) => "export-preset".into(),
            Command::Preset(PresetAction::Headphones) => "headphones".into(),
            Command::ShowWindow => "show".into(),
            Command::ToggleLogin => "login".into(),
            Command::Quit => "quit".into(),
            Command::SetAbReference => "set-a".into(),
            Command::ToggleAb => "compare-ab".into(),
            Command::ToggleSmart => "smart".into(),
            Command::ToggleHeavy => "heavy".into(),
            Command::OpenListen => "listen".into(),
            Command::SetCrossfeed(level) => format!("crossfeed:{}", level.label().to_lowercase()),
            Command::ToggleLoudness => "loudness".into(),
            Command::ToggleShortcuts => "shortcuts".into(),
            // Shortcuts only; never a menu item.
            Command::StepPreset(step) => format!("step-preset:{step}"),
        }
    }

    fn from_id(id: &str) -> Option<Command> {
        match id.strip_prefix(PRESET_ID) {
            Some(index) => Some(Command::Preset(PresetAction::Select(index.parse().ok()?))),
            None => Command::FIXED.into_iter().find(|c| c.id() == id),
        }
    }
}

/// What the menu needs to know to enable and check its items.
#[derive(Clone, PartialEq, Eq)]
pub struct MenuState {
    pub can_undo: bool,
    pub can_redo: bool,
    pub bypass: bool,
    pub mode: Mode,
    pub can_add: bool,
    pub has_selection: bool,
    pub can_remove_all: bool,
    pub can_reset: bool,
    pub per_device: bool,
    /// Every preset, built-in ones first.
    pub presets: Vec<String>,
    pub active_preset: Option<usize>,
    pub can_save_preset: bool,
    /// The active preset is one of the user's own, which can be renamed and deleted.
    pub can_change_preset: bool,
    pub open_at_login: bool,
    /// A is set, so A/B can be switched.
    pub can_compare: bool,
    pub smart: bool,
    pub heavy: bool,
    pub crossfeed: Crossfeed,
    pub loudness: bool,
    pub shortcuts: bool,
}

/// One checkable menu item per preset, with a separator after the built-in presets and
/// another after the user's own.
#[derive(Default)]
pub struct PresetItems {
    items: Vec<CheckMenuItem>,
    separators: Vec<PredefinedMenuItem>,
}

impl PresetItems {
    /// Replaces the items, which start at `position` in `menu`.
    pub fn list(&mut self, menu: &Submenu, position: usize, names: &[String]) {
        // Menu edits only fail for items that are not in the menu, which these always are.
        for item in self.items.drain(..) {
            _ = menu.remove(&item);
        }
        for separator in self.separators.drain(..) {
            _ = menu.remove(&separator);
        }
        let mut at = position;
        for (index, name) in names.iter().enumerate() {
            if index == builtins().len() {
                let separator = PredefinedMenuItem::separator();
                _ = menu.insert(&separator, at);
                self.separators.push(separator);
                at += 1;
            }
            let id = Command::Preset(PresetAction::Select(index)).id();
            let item = CheckMenuItem::with_id(id, name, true, false, None);
            _ = menu.insert(&item, at);
            self.items.push(item);
            at += 1;
        }
        if !names.is_empty() {
            let separator = PredefinedMenuItem::separator();
            _ = menu.insert(&separator, at);
            self.separators.push(separator);
        }
    }

    pub fn check(&self, active: Option<usize>) {
        for (index, item) in self.items.iter().enumerate() {
            item.set_checked(active == Some(index));
        }
    }
}

/// The macOS menu bar, so every command in the window is also reachable from a menu, and
/// the menu bar item that stays when the window is closed.
pub struct AppMenu {
    _menu: Menu,
    undo: MenuItem,
    redo: MenuItem,
    bypass: CheckMenuItem,
    parametric: CheckMenuItem,
    graphic: CheckMenuItem,
    add: MenuItem,
    delete: MenuItem,
    remove_all: MenuItem,
    reset: MenuItem,
    per_device: CheckMenuItem,
    presets: Submenu,
    compare: MenuItem,
    smart: CheckMenuItem,
    heavy: CheckMenuItem,
    preset_items: PresetItems,
    open_at_login: CheckMenuItem,
    shortcuts: CheckMenuItem,
    /// Absent only if the menu bar item could not be created.
    tray: Option<Tray>,
    save_preset: MenuItem,
    rename_preset: MenuItem,
    delete_preset: MenuItem,
    commands: mpsc::Receiver<Command>,
    shown: Option<MenuState>,
    /// A chosen check item flips its own mark, which may no longer match `shown`.
    stale: bool,
}

/// Smart EQ's switch, in both the menu bar and the menu bar item.
pub fn smart_item() -> CheckMenuItem {
    CheckMenuItem::with_id(Command::ToggleSmart.id(), "Smart EQ: Balance Each Song", true, false, None)
}

pub fn heavy_item() -> CheckMenuItem {
    CheckMenuItem::with_id(Command::ToggleHeavy.id(), "Heavy & Prog Tuning", true, false, None)
}

fn command_key(code: Code) -> Option<Accelerator> {
    Some(Accelerator::new(Modifiers::META, code))
}

impl AppMenu {
    /// Builds the menu bar. Must run on the main thread after the app has launched.
    pub fn install(ctx: &egui::Context) -> Result<AppMenu, muda::Error> {
        let item = |command: Command, text: &str, key: Option<Accelerator>| {
            MenuItem::with_id(command.id(), text, true, key)
        };
        let undo = item(Command::Undo, "Undo", command_key(Code::KeyZ));
        let redo = item(
            Command::Redo,
            "Redo",
            Some(Accelerator::new(Modifiers::META | Modifiers::SHIFT, Code::KeyZ)),
        );
        let bypass = CheckMenuItem::with_id(
            Command::ToggleBypass.id(),
            "Bypass",
            true,
            false,
            command_key(Code::KeyB),
        );
        let set_a = item(Command::SetAbReference, "Set A", None);
        let compare = item(
            Command::ToggleAb,
            "Compare A/B",
            Some(Accelerator::new(Modifiers::META | Modifiers::ALT, Code::KeyB)),
        );
        let smart = smart_item();
        let heavy = heavy_item();
        let listen = item(Command::OpenListen, "Smart EQ & Compare…", command_key(Code::KeyK));
        let mode = |mode: Mode, text: &str, key: Code| {
            CheckMenuItem::with_id(Command::SetMode(mode).id(), text, true, false, command_key(key))
        };
        let parametric = mode(Mode::Parametric, "Parametric", Code::Digit1);
        let graphic = mode(Mode::Graphic, "Graphic", Code::Digit2);
        let add = item(Command::AddBand, "Add Band", command_key(Code::KeyN));
        let delete = item(Command::DeleteBand, "Delete Band", None);
        let remove_all = item(Command::RemoveAllBands, "Remove All Bands", None);
        let reset = item(Command::Reset, "Reset", None);
        let per_device = CheckMenuItem::with_id(
            Command::TogglePerDevice.id(),
            "Separate EQ per Output Device",
            true,
            true,
            None,
        );
        let save_preset = item(
            Command::Preset(PresetAction::Save),
            "Save Preset",
            command_key(Code::KeyS),
        );
        let save_preset_as = item(
            Command::Preset(PresetAction::SaveAs),
            "Save Preset As…",
            Some(Accelerator::new(Modifiers::META | Modifiers::SHIFT, Code::KeyS)),
        );
        let rename_preset = item(Command::Preset(PresetAction::Rename), "Rename Preset…", None);
        let delete_preset = item(Command::Preset(PresetAction::Delete), "Delete Preset…", None);
        let import_preset = item(Command::Preset(PresetAction::Import), "Import…", None);
        let export_preset = item(Command::Preset(PresetAction::Export), "Export…", None);
        let headphones = item(Command::Preset(PresetAction::Headphones), "Headphone Correction…", None);
        let open_at_login =
            CheckMenuItem::with_id(Command::ToggleLogin.id(), "Open at Login", true, false, None);
        let shortcuts = CheckMenuItem::with_id(
            Command::ToggleShortcuts.id(),
            "Global Shortcuts (⌃⌥⌘)",
            true,
            true,
            None,
        );
        // A custom Quit so settings are saved and audio is restored before exiting.
        let quit = item(Command::Quit, "Quit EQ", command_key(Code::KeyQ));

        let separator = PredefinedMenuItem::separator;
        let app = Submenu::with_items(
            "EQ",
            true,
            &[
                &PredefinedMenuItem::about(Some("About EQ"), None),
                &separator(),
                &open_at_login,
                &shortcuts,
                &separator(),
                &PredefinedMenuItem::hide(Some("Hide EQ")),
                &PredefinedMenuItem::hide_others(None),
                &PredefinedMenuItem::show_all(None),
                &separator(),
                &quit,
            ],
        )?;
        let edit = Submenu::with_items("Edit", true, &[&undo, &redo])?;
        let equalizer = Submenu::with_items(
            "Equalizer",
            true,
            &[
                &bypass,
                &separator(),
                &set_a,
                &compare,
                &separator(),
                &listen,
                &smart,
                &heavy,
                &separator(),
                &parametric,
                &graphic,
                &separator(),
                &add,
                &delete,
                &remove_all,
                &separator(),
                &reset,
                &separator(),
                &per_device,
            ],
        )?;
        let presets = Submenu::with_items(
            "Presets",
            true,
            &[
                &save_preset,
                &save_preset_as,
                &rename_preset,
                &delete_preset,
                &separator(),
                &headphones,
                &import_preset,
                &export_preset,
            ],
        )?;
        let window = Submenu::with_items(
            "Window",
            true,
            &[
                &PredefinedMenuItem::minimize(None),
                &PredefinedMenuItem::maximize(Some("Zoom")),
                &PredefinedMenuItem::fullscreen(None),
                &separator(),
                &PredefinedMenuItem::close_window(None),
            ],
        )?;
        let menu = Menu::with_items(&[&app, &edit, &equalizer, &presets, &window])?;
        menu.init_for_nsapp();
        window.set_as_windows_menu_for_nsapp();

        let (sender, commands) = mpsc::channel();
        let ctx = ctx.clone();
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            if let Some(command) = Command::from_id(&event.id().0) {
                _ = sender.send(command);
                ctx.request_repaint();
            }
        }));

        Ok(AppMenu {
            _menu: menu,
            undo,
            redo,
            bypass,
            parametric,
            graphic,
            add,
            delete,
            remove_all,
            reset,
            per_device,
            presets,
            compare,
            smart,
            heavy,
            preset_items: PresetItems::default(),
            open_at_login,
            shortcuts,
            tray: Tray::install()
                .inspect_err(|error| eprintln!("could not add the menu bar item: {error}"))
                .ok(),
            save_preset,
            rename_preset,
            delete_preset,
            commands,
            shown: None,
            stale: false,
        })
    }

    /// Commands chosen from the menu since the last call.
    pub fn take_commands(&mut self) -> Vec<Command> {
        let commands: Vec<Command> = self.commands.try_iter().collect();
        self.stale |= !commands.is_empty();
        commands
    }

    pub fn sync(&mut self, state: MenuState) {
        if self.shown.as_ref() == Some(&state) && !self.stale {
            return;
        }
        self.stale = false;
        let presets_changed = self.shown.as_ref().map(|s| &s.presets) != Some(&state.presets);
        if presets_changed {
            self.preset_items.list(&self.presets, 0, &state.presets);
        }
        if let Some(tray) = &mut self.tray {
            tray.sync(&state, presets_changed);
        }
        self.undo.set_enabled(state.can_undo);
        self.redo.set_enabled(state.can_redo);
        self.bypass.set_checked(state.bypass);
        self.parametric.set_checked(state.mode == Mode::Parametric);
        self.graphic.set_checked(state.mode == Mode::Graphic);
        self.add.set_enabled(state.can_add);
        self.delete.set_enabled(state.has_selection);
        self.remove_all.set_enabled(state.can_remove_all);
        self.reset.set_enabled(state.can_reset);
        self.per_device.set_checked(state.per_device);
        self.preset_items.check(state.active_preset);
        self.open_at_login.set_checked(state.open_at_login);
        self.shortcuts.set_checked(state.shortcuts);
        self.compare.set_enabled(state.can_compare);
        self.smart.set_checked(state.smart);
        self.heavy.set_checked(state.heavy);
        self.save_preset.set_enabled(state.can_save_preset);
        self.rename_preset.set_enabled(state.can_change_preset);
        self.delete_preset.set_enabled(state.can_change_preset);
        self.shown = Some(state);
    }
}

#[cfg(test)]
mod tray_command_tests {
    use super::*;

    #[test]
    fn crossfeed_and_loudness_items_read_back() {
        for level in Crossfeed::ALL {
            let command = Command::SetCrossfeed(level);
            assert_eq!(Command::from_id(&command.id()), Some(command));
        }
        assert_eq!(Command::from_id("loudness"), Some(Command::ToggleLoudness));
        let mut ids: Vec<String> = Command::FIXED.iter().map(|c| c.id()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), Command::FIXED.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_ids_are_unique_and_read_back() {
        for (i, command) in Command::FIXED.iter().enumerate() {
            assert_eq!(Command::from_id(&command.id()), Some(*command));
            assert!(Command::FIXED[i + 1..].iter().all(|other| other.id() != command.id()));
        }
        // Preset steps come from shortcuts only.
        assert_eq!(Command::from_id(&Command::StepPreset(1).id()), None);
    }
}
