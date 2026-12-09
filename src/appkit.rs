use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationOptions, NSApplicationActivationPolicy, NSEvent, NSRunningApplication,
    NSScreen, NSWindowButton, NSWorkspace,
};

fn app() -> Option<objc2::rc::Retained<NSApplication>> {
    MainThreadMarker::new().map(NSApplication::sharedApplication)
}

/// Hides EQ the way ⌘H does, handing the foreground to the app behind it.
pub fn hide() {
    if let Some(app) = app() {
        app.hide(None);
    }
}

/// Brings EQ to the foreground, with its windows.
///
/// EQ closes to the menu bar by hiding itself (see `hide`), and a hidden app's windows stay
/// out of sight even once told to show. So it unhides first: `activate` alone can be
/// declined from the background, as after a click on the menu bar icon, which left the
/// panel hidden.
pub fn activate() {
    record("unhide");
    record("activate");
    if let Some(app) = app() {
        app.unhideWithoutActivation();
        // `activate` asks politely and macOS can refuse it; a click on EQ's own menu bar
        // icon is reason enough to come forward.
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
    }
}

#[cfg(test)]
thread_local! {
    static CALLS: std::cell::RefCell<Vec<&'static str>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Notes a call, so tests can check what was asked of AppKit and in what order.
fn record(_call: &'static str) {
    #[cfg(test)]
    CALLS.with(|calls| calls.borrow_mut().push(_call));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coming_forward_unhides_eq_before_activating_it() {
        CALLS.with(|calls| calls.borrow_mut().clear());
        activate();
        CALLS.with(|calls| assert_eq!(*calls.borrow(), ["unhide", "activate"]));
    }
}

/// True while EQ is the foreground app, as it becomes when its Dock icon is clicked.
pub fn is_active() -> bool {
    app().is_some_and(|app| app.isActive())
}

/// Brings forward another running copy of EQ, which shows its window if it was closed.
pub fn activate_other_instance() {
    let current = NSRunningApplication::currentApplication();
    let Some(id) = current.bundleIdentifier() else {
        return;
    };
    for other in NSRunningApplication::runningApplicationsWithBundleIdentifier(&id) {
        if other != current {
            other.activateWithOptions(NSApplicationActivationOptions::empty());
        }
    }
}

/// The apps open in the Dock, other than EQ, as (bundle ID, name), sorted by name.
pub fn running_apps() -> Vec<(String, String)> {
    let own = NSRunningApplication::currentApplication().bundleIdentifier().map(|id| id.to_string());
    let mut apps: Vec<(String, String)> = NSWorkspace::sharedWorkspace()
        .runningApplications()
        .iter()
        .filter(|app| app.activationPolicy() == NSApplicationActivationPolicy::Regular)
        .filter_map(|app| {
            let id = app.bundleIdentifier()?.to_string();
            let name = app.localizedName().map_or_else(|| id.clone(), |name| name.to_string());
            Some((id, name))
        })
        .filter(|(id, _)| own.as_ref() != Some(id))
        .collect();
    apps.sort_by_key(|(_, name)| name.to_lowercase());
    apps.dedup_by(|a, b| a.0 == b.0);
    apps
}

/// A display, in points with the origin at the top left of the main display, as window
/// positions are given.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Screen {
    /// Pixels per point.
    pub scale: f32,
    /// The area windows can use, below the menu bar and beside the Dock: left, top, width
    /// and height.
    pub visible: [f32; 4],
}

/// The display the pointer is on, as when the menu bar icon is clicked.
pub fn screen_at_pointer() -> Option<Screen> {
    let mtm = MainThreadMarker::new()?;
    let screens = NSScreen::screens(mtm);
    // AppKit counts up from the bottom of the main display, the first in the list.
    let main_height = screens.firstObject()?.frame().size.height;
    let pointer = NSEvent::mouseLocation();
    let contains = |screen: &NSScreen| {
        let frame = screen.frame();
        (frame.origin.x..=frame.origin.x + frame.size.width).contains(&pointer.x)
            && (frame.origin.y..=frame.origin.y + frame.size.height).contains(&pointer.y)
    };
    let screen = screens.iter().find(|screen| contains(screen)).or_else(|| screens.firstObject())?;
    let visible = screen.visibleFrame();
    Some(Screen {
        scale: screen.backingScaleFactor() as f32,
        visible: [
            visible.origin.x as f32,
            (main_height - visible.origin.y - visible.size.height) as f32,
            visible.size.width as f32,
            visible.size.height as f32,
        ],
    })
}

/// Shows or hides the close, minimize and zoom buttons of the windows titled `title`.
pub fn show_window_buttons(title: &str, shown: bool) {
    let Some(app) = app() else {
        return;
    };
    for window in app.windows().iter().filter(|window| window.title().to_string() == title) {
        for kind in [NSWindowButton::CloseButton, NSWindowButton::MiniaturizeButton, NSWindowButton::ZoomButton] {
            if let Some(button) = window.standardWindowButton(kind) {
                button.setHidden(!shown);
            }
        }
    }
}

/// Opens the part of System Settings where EQ is allowed to hear system audio.
pub fn open_audio_capture_settings() {
    const PANE: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";
    if let Err(error) = std::process::Command::new("open").arg(PANE).spawn() {
        eprintln!("could not open System Settings: {error}");
    }
}
