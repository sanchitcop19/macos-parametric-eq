//! Keeps an installed EQ up to date from the fork's GitHub releases.
//!
//! Every merge to main publishes a release tagged `build-N` (see .github/workflows/
//! auto-release.yml), built with `EQ_BUILD=N`. A copy built that way checks for a higher
//! build a minute after it starts and every few hours after that. A newer one is downloaded
//! with curl, so it carries no quarantine flag and Gatekeeper does not stop it, checked
//! against its published SHA-256, re-signed with this Mac's own certificate (scripts/
//! local-sign.sh) and staged next to the running app. EQ then quits at a quiet moment (see
//! `restart_pending`) and a small script swaps the bundles and opens the new one in the
//! background.
//!
//! Only a bundle in an Applications folder updates. One built by hand, without `EQ_BUILD`,
//! counts as build 0, so the next release replaces it.

use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// This copy's build number, set by the release workflow.
pub const BUILD: Option<&str> = option_env!("EQ_BUILD");

/// The GitHub repository whose releases this copy follows.
const REPO: &str = match option_env!("EQ_UPDATE_REPO") {
    Some(repo) => repo,
    None => "sanchitcop19/macos-parametric-eq",
};

const TAG_PREFIX: &str = "build-";
const FIRST_CHECK: Duration = Duration::from_secs(60);
const CHECK_EVERY: Duration = Duration::from_secs(4 * 60 * 60);

/// Set once a newer build is staged and the swap script is waiting for EQ to quit.
static RESTART: AtomicBool = AtomicBool::new(false);

/// True once an update is ready and EQ should quit so it can be swapped in.
pub fn restart_pending() -> bool {
    RESTART.load(Ordering::Relaxed)
}

/// Starts checking for updates in the background, if this copy can update itself.
pub fn start() {
    // A copy built by hand counts as build 0, so the first release replaces it.
    let current = BUILD.and_then(|b| b.parse::<u64>().ok()).unwrap_or(0);
    let Some(app) = running_bundle().filter(|app| installed(app)) else {
        return;
    };
    std::thread::Builder::new()
        .name("updates".into())
        .spawn(move || {
            std::thread::sleep(FIRST_CHECK);
            loop {
                match check(current, &app) {
                    Ok(true) => {
                        RESTART.store(true, Ordering::Relaxed);
                        return;
                    }
                    Ok(false) => {}
                    Err(error) => eprintln!("update check failed: {error}"),
                }
                std::thread::sleep(CHECK_EVERY);
            }
        })
        .ok();
}

/// The .app bundle this process runs from.
fn running_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let app = exe.parent()?.parent()?.parent()?;
    (app.extension()? == "app").then(|| app.to_path_buf())
}

/// Only a copy in an Applications folder updates itself, not one in target/ or a download.
fn installed(app: &Path) -> bool {
    app.parent().and_then(Path::file_name).is_some_and(|name| name == "Applications")
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

/// The newest build release above `current`: (build, zip URL, checksum URL).
fn newest(json: &[u8], current: u64) -> Result<Option<(u64, String, String)>, String> {
    let releases: Vec<Release> = serde_json::from_slice(json).map_err(|e| e.to_string())?;
    let best = releases
        .into_iter()
        .filter(|r| !r.draft)
        .filter_map(|r| Some((r.tag_name.strip_prefix(TAG_PREFIX)?.parse::<u64>().ok()?, r)))
        .filter(|(build, _)| *build > current)
        .max_by_key(|(build, _)| *build);
    Ok(best.and_then(|(build, release)| {
        let url = |name: &str| {
            release.assets.iter().find(|a| a.name == name).map(|a| a.browser_download_url.clone())
        };
        Some((build, url("EQ.zip")?, url("EQ.zip.sha256")?))
    }))
}

fn run(command: &mut Command) -> Result<Vec<u8>, String> {
    let output = command.stdin(Stdio::null()).output().map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(output.stdout)
}

fn curl(url: &str) -> Command {
    let mut command = Command::new("/usr/bin/curl");
    command.args(["-fsSL", "--max-time", "300", "-H", "User-Agent: eq-updater", url]);
    command
}

/// Downloads and stages a newer build, if there is one. True once it is staged.
fn check(current: u64, app: &Path) -> Result<bool, String> {
    let parent = app.parent().ok_or("the app has no folder")?;
    let url = format!("https://api.github.com/repos/{REPO}/releases?per_page=30");
    let json = run(curl(&url).args(["-H", "Accept: application/vnd.github+json"]))?;
    let Some((build, zip_url, sum_url)) = newest(&json, current)? else {
        return Ok(false);
    };

    let work = std::env::temp_dir().join(format!("eq-update-{build}"));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let zip = work.join("EQ.zip");
    run(curl(&zip_url).arg("-o").arg(&zip))?;
    let published = String::from_utf8_lossy(&run(&mut curl(&sum_url))?).to_string();
    let actual = String::from_utf8_lossy(&run(Command::new("/usr/bin/shasum").args(["-a", "256"]).arg(&zip))?)
        .to_string();
    let first = |s: &str| s.split_whitespace().next().unwrap_or_default().to_lowercase();
    if first(&published).len() != 64 || first(&published) != first(&actual) {
        return Err(format!("build {build}: EQ.zip does not match its checksum"));
    }
    let unpacked = work.join("unpacked");
    run(Command::new("/usr/bin/ditto").args(["-x", "-k"]).arg(&zip).arg(&unpacked))?;
    let new_app = unpacked.join("EQ.app");
    run(Command::new("/usr/bin/codesign").args(["--verify", "--deep", "--strict"]).arg(&new_app))?;
    // Re-signed with this Mac's own certificate, as scripts/install.sh did, so the signature
    // and the system audio permission macOS ties to it stay the same from build to build.
    run(Command::new("/bin/sh").arg(new_app.join("Contents/Resources/local-sign.sh")).arg(&new_app))?;

    // Staged beside the app, on the same volume, so the swap is two renames.
    let staged = parent.join(format!(".EQ-build-{build}.app"));
    let _ = std::fs::remove_dir_all(&staged);
    run(Command::new("/usr/bin/ditto").arg(&new_app).arg(&staged))?;
    let _ = Command::new("/usr/bin/xattr").args(["-dr", "com.apple.quarantine"]).arg(&staged).status();
    let _ = std::fs::remove_dir_all(&work);

    Command::new("/bin/sh")
        .args(["-c", SWAP, "eq-swap"])
        .arg(std::process::id().to_string())
        .arg(app)
        .arg(&staged)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(true)
}

/// Waits up to ten minutes for EQ ($1) to quit, swaps the staged bundle ($3) in for the app
/// ($2), keeping the old one if that fails, and opens it without bringing it forward.
const SWAP: &str = r#"
pid=$1 app=$2 staged=$3
i=0
while kill -0 "$pid" 2>/dev/null; do
    i=$((i + 1))
    [ "$i" -gt 3000 ] && { rm -rf "$staged"; exit 1; }
    sleep 0.2
done
old="$app.old"
rm -rf "$old"
if mv "$app" "$old" && mv "$staged" "$app"; then
    rm -rf "$old"
else
    [ -d "$old" ] && [ ! -d "$app" ] && mv "$old" "$app"
    rm -rf "$staged"
fi
open -g "$app"
"#;

#[cfg(test)]
mod tests {
    use super::*;

    const JSON: &str = r#"[
        {"tag_name": "build-12", "draft": false, "assets": [
            {"name": "EQ.zip", "browser_download_url": "https://x/12/EQ.zip"},
            {"name": "EQ.zip.sha256", "browser_download_url": "https://x/12/EQ.zip.sha256"}]},
        {"tag_name": "build-14", "draft": true, "assets": [
            {"name": "EQ.zip", "browser_download_url": "https://x/14/EQ.zip"},
            {"name": "EQ.zip.sha256", "browser_download_url": "https://x/14/EQ.zip.sha256"}]},
        {"tag_name": "v0.6.0", "draft": false, "assets": []},
        {"tag_name": "build-9", "draft": false, "assets": [
            {"name": "EQ.zip", "browser_download_url": "https://x/9/EQ.zip"},
            {"name": "EQ.zip.sha256", "browser_download_url": "https://x/9/EQ.zip.sha256"}]}
    ]"#;

    #[test]
    fn picks_the_highest_published_build_above_this_one() {
        let (build, zip, sum) = newest(JSON.as_bytes(), 10).unwrap().unwrap();
        assert_eq!(build, 12);
        assert_eq!(zip, "https://x/12/EQ.zip");
        assert_eq!(sum, "https://x/12/EQ.zip.sha256");
    }

    #[test]
    fn nothing_newer_means_no_update() {
        assert!(newest(JSON.as_bytes(), 12).unwrap().is_none());
        assert!(newest(b"[]", 0).unwrap().is_none());
    }

    #[test]
    fn only_a_copy_in_applications_updates() {
        assert!(installed(Path::new("/Applications/EQ.app")));
        assert!(installed(Path::new("/Users/me/Applications/EQ.app")));
        assert!(!installed(Path::new("/Users/me/eq/target/EQ.app")));
    }

    #[test]
    fn a_release_without_both_files_is_skipped() {
        let json = r#"[{"tag_name": "build-20", "assets": [
            {"name": "EQ.zip", "browser_download_url": "https://x/20/EQ.zip"}]}]"#;
        assert!(newest(json.as_bytes(), 1).unwrap().is_none());
    }
}
