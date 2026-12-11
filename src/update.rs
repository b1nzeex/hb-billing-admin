//! Updating the app from the build staff published in the panel (Admin → Desktop app).
//!
//! Windows won't let a running exe be overwritten, but it can be renamed: the new build is
//! written next to it, the running one is moved aside to .old, the new one takes its
//! name, and it's started. The .old copy is removed the next time the app starts.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::api::{Api, Release};

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Removes the copy a previous update moved aside. Right after an update it may still be
/// closing, so this tries again a little later.
pub fn clean_up() {
    let Ok(exe) = std::env::current_exe() else { return };
    let old = with_suffix(&exe, ".old");
    if old.exists() && std::fs::remove_file(&old).is_err() {
        std::thread::spawn(move || {
            for _ in 0..10 {
                std::thread::sleep(std::time::Duration::from_secs(2));
                if std::fs::remove_file(&old).is_ok() {
                    break;
                }
            }
        });
    }
}

/// Downloads, checks and installs `release`, then starts it. On Ok the caller exits.
pub fn install(api: &Api, release: &Release) -> Result<(), String> {
    let data = api.download("/app/download").map_err(|e| e.0)?;
    if data.len() as u64 != release.size {
        return Err("The download didn't arrive whole. Try again.".into());
    }
    let digest: String = Sha256::digest(&data).iter().map(|b| format!("{b:02x}")).collect();
    if !digest.eq_ignore_ascii_case(&release.sha256) {
        return Err("The download doesn't match the published build, so it wasn't installed. Try again, or publish the build again in the panel.".into());
    }
    if data.get(..2) != Some(b"MZ") {
        return Err("The download isn't a Windows program, so it wasn't installed.".into());
    }

    let exe = std::env::current_exe().map_err(|e| format!("Couldn't find this app's file: {e}"))?;
    let (new, old) = (with_suffix(&exe, ".new"), with_suffix(&exe, ".old"));
    std::fs::write(&new, &data).map_err(|e| format!("Couldn't save the new version next to the app ({e}). Is its folder read-only?"))?;
    let _ = std::fs::remove_file(&old);
    if let Err(e) = std::fs::rename(&exe, &old) {
        let _ = std::fs::remove_file(&new);
        return Err(format!("Couldn't move the running app aside: {e}"));
    }
    if let Err(e) = std::fs::rename(&new, &exe) {
        // Put the running version back where it was.
        let _ = std::fs::rename(&old, &exe);
        let _ = std::fs::remove_file(&new);
        return Err(format!("Couldn't put the new version in place: {e}"));
    }
    std::process::Command::new(&exe).arg(crate::desktop::TAKEOVER).spawn().map_err(|e| format!("Installed, but couldn't start it: {e}. Open the app again."))?;
    Ok(())
}
