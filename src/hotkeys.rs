//! Shortcuts that work from any app, even with the EQ window closed: ⌃⌥⌘ with a key.

use crate::menu::Command;
use eframe::egui;
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use std::sync::mpsc;

/// Every shortcut: the key held with ⌃⌥⌘, what it does, and how the menu names it.
pub const SHORTCUTS: [(Code, Command, &str); 5] = [
    (Code::KeyB, Command::ToggleBypass, "⌃⌥⌘B  Bypass"),
    (Code::KeyA, Command::ToggleAb, "⌃⌥⌘A  Compare A/B"),
    (Code::BracketRight, Command::StepPreset(1), "⌃⌥⌘]  Next preset"),
    (Code::BracketLeft, Command::StepPreset(-1), "⌃⌥⌘[  Previous preset"),
    (Code::KeyE, Command::ShowWindow, "⌃⌥⌘E  Show EQ"),
];

fn modifiers() -> Modifiers {
    Modifiers::CONTROL | Modifiers::ALT | Modifiers::META
}

pub struct Hotkeys {
    manager: GlobalHotKeyManager,
    keys: Vec<(HotKey, Command)>,
    registered: bool,
    commands: mpsc::Receiver<Command>,
}

impl Hotkeys {
    /// Sets up the shortcuts, unregistered. Must run on the main thread.
    pub fn install(ctx: &egui::Context) -> Result<Hotkeys, String> {
        let manager = GlobalHotKeyManager::new().map_err(|e| e.to_string())?;
        let keys: Vec<(HotKey, Command)> =
            SHORTCUTS.iter().map(|&(code, command, _)| (HotKey::new(Some(modifiers()), code), command)).collect();
        let (sender, commands) = mpsc::channel();
        let ctx = ctx.clone();
        let ids: Vec<(u32, Command)> = keys.iter().map(|(key, command)| (key.id(), *command)).collect();
        GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
            if event.state != HotKeyState::Pressed {
                return;
            }
            if let Some(&(_, command)) = ids.iter().find(|(id, _)| *id == event.id) {
                _ = sender.send(command);
                ctx.request_repaint();
            }
        }));
        Ok(Hotkeys { manager, keys, registered: false, commands })
    }

    /// Turns the shortcuts on or off. Returns the ones another app already holds.
    pub fn set_enabled(&mut self, on: bool) -> Vec<&'static str> {
        if on == self.registered {
            return Vec::new();
        }
        self.registered = on;
        let mut taken = Vec::new();
        for ((key, _), (_, _, name)) in self.keys.iter().zip(SHORTCUTS) {
            let result = if on { self.manager.register(*key) } else { self.manager.unregister(*key) };
            if on && result.is_err() {
                taken.push(name);
            }
        }
        taken
    }

    /// Shortcuts pressed since the last call.
    pub fn take_commands(&self) -> Vec<Command> {
        self.commands.try_iter().collect()
    }
}

/// The preset `step` places from `active` in a list of `count`, wrapping around. With no
/// preset active, the first step forward is the first preset and back is the last.
pub fn step_preset(active: Option<usize>, count: usize, step: isize) -> Option<usize> {
    if count == 0 {
        return None;
    }
    let count = count as isize;
    let from = match active {
        Some(index) => index as isize,
        None if step > 0 => -1,
        None => count,
    };
    Some((from + step).rem_euclid(count) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_steps_wrap_around() {
        assert_eq!(step_preset(Some(0), 4, 1), Some(1));
        assert_eq!(step_preset(Some(3), 4, 1), Some(0));
        assert_eq!(step_preset(Some(0), 4, -1), Some(3));
        assert_eq!(step_preset(None, 4, 1), Some(0));
        assert_eq!(step_preset(None, 4, -1), Some(3));
        assert_eq!(step_preset(None, 0, 1), None);
    }

    #[test]
    fn every_shortcut_has_its_own_key() {
        for (i, (code, _, _)) in SHORTCUTS.iter().enumerate() {
            assert!(SHORTCUTS[i + 1..].iter().all(|(other, _, _)| other != code));
        }
    }
}
