use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationOptions, NSApplicationActivationPolicy, NSRunningApplication,
    NSWorkspace,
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

/// Brings EQ to the foreground.
pub fn activate() {
    if let Some(app) = app() {
        app.activate();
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
