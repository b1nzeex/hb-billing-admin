//! Installing the app on this PC for the signed-in Windows user: a copy in their own
//! programs folder (%LOCALAPPDATA%\Programs\Hosting Bot Admin, which needs no admin rights
//! and lets updates replace the exe), a Start menu shortcut, and optionally one in Startup
//! so it runs from login. Uninstalling removes them again.

use std::path::{Path, PathBuf};
use std::process::Command;

const FOLDER: &str = "Hosting Bot Admin";
const EXE: &str = "HostingBotAdmin.exe";
const LINK: &str = "Hosting Bot Admin.lnk";

pub fn dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Programs").join(FOLDER))
}

pub fn exe() -> Option<PathBuf> {
    dir().map(|d| d.join(EXE))
}

fn programs() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("Microsoft").join("Windows").join("Start Menu").join("Programs"))
}

fn start_menu_link() -> Option<PathBuf> {
    programs().map(|p| p.join(LINK))
}

fn startup_link() -> Option<PathBuf> {
    programs().map(|p| p.join("Startup").join(LINK))
}

/// Installed: the copy and its Start menu shortcut are there.
pub fn is_installed() -> bool {
    exe().is_some_and(|e| e.exists()) && start_menu_link().is_some_and(|l| l.exists())
}

/// This is the installed copy running (not a download or a build).
pub fn running_installed() -> bool {
    let (Ok(current), Some(installed)) = (std::env::current_exe(), exe()) else { return false };
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    canon(&current) == canon(&installed)
}

pub fn starts_with_windows() -> bool {
    startup_link().is_some_and(|l| l.exists())
}

/// A shortcut, made by Windows' own shell (WScript.Shell) through PowerShell. Paths go in
/// as single-quoted strings, so nothing in them is run.
fn shortcut(link: &Path, target: &Path) -> Result<(), String> {
    let quote = |p: &Path| format!("'{}'", p.display().to_string().replace('\'', "''"));
    let working = target.parent().unwrap_or(target);
    let script = format!(
        "$s = (New-Object -ComObject WScript.Shell).CreateShortcut({}); $s.TargetPath = {}; $s.WorkingDirectory = {}; $s.IconLocation = {}; $s.Description = 'Hosting Bot staff admin'; $s.Save()",
        quote(link),
        quote(target),
        quote(working),
        format!("'{},0'", target.display().to_string().replace('\'', "''")),
    );
    if let Some(parent) = link.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Couldn't make {}: {e}", parent.display()))?;
    }
    let mut cmd = Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &script]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // No console window flashing up.
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().map_err(|e| format!("Couldn't run PowerShell to make the shortcut: {e}"))?;
    if !out.status.success() || !link.exists() {
        let why = String::from_utf8_lossy(&out.stderr).lines().next().unwrap_or("").trim().to_string();
        return Err(format!("Couldn't make the shortcut {}{}", link.display(), if why.is_empty() { String::new() } else { format!(": {why}") }));
    }
    Ok(())
}

/// Installs this copy: copies it into place (unless it's already the installed one) and
/// makes the shortcuts. Returns the installed exe.
pub fn install(start_with_windows: bool) -> Result<PathBuf, String> {
    let (Some(dir), Some(target), Some(menu)) = (dir(), exe(), start_menu_link()) else {
        return Err("Windows didn't say where your programs and Start menu are.".into());
    };
    if !running_installed() {
        let current = std::env::current_exe().map_err(|e| format!("Couldn't find this app's file: {e}"))?;
        std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn't make {}: {e}", dir.display()))?;
        std::fs::copy(&current, &target).map_err(|e| {
            if e.raw_os_error() == Some(32) {
                "The installed copy is running. Quit it from its tray icon, then try again.".to_string()
            } else {
                format!("Couldn't copy the app to {}: {e}", target.display())
            }
        })?;
    }
    shortcut(&menu, &target)?;
    set_start_with_windows(start_with_windows)?;
    Ok(target)
}

pub fn set_start_with_windows(on: bool) -> Result<(), String> {
    let Some(link) = startup_link() else { return Err("Windows didn't say where Startup is.".into()) };
    if on {
        // The installed copy when there is one, otherwise this one.
        let target = exe().filter(|e| e.exists()).map(Ok).unwrap_or_else(|| std::env::current_exe().map_err(|e| e.to_string()))?;
        shortcut(&link, &target)
    } else {
        match std::fs::remove_file(&link) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("Couldn't remove it from Startup: {e}")),
        }
    }
}

/// Removes the shortcuts and the installed copy. When that copy is the one running, its
/// folder is removed a few seconds after it exits (the caller exits next).
pub fn uninstall() -> Result<(), String> {
    for link in [start_menu_link(), startup_link()].into_iter().flatten() {
        if let Err(e) = std::fs::remove_file(&link) {
            if e.kind() != std::io::ErrorKind::NotFound {
                return Err(format!("Couldn't remove {}: {e}", link.display()));
            }
        }
    }
    let Some(dir) = dir() else { return Ok(()) };
    if !dir.exists() {
        return Ok(());
    }
    if running_installed() {
        // Can't delete a running exe: a hidden PowerShell waits for this process to end.
        let script = format!(
            "Wait-Process -Id {} -Timeout 30 -ErrorAction SilentlyContinue; Remove-Item -LiteralPath '{}' -Recurse -Force -ErrorAction SilentlyContinue",
            std::process::id(),
            dir.display().to_string().replace('\'', "''"),
        );
        let mut cmd = Command::new("powershell.exe");
        cmd.args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &script]);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        cmd.spawn().map_err(|e| format!("Couldn't remove {}: {e}", dir.display()))?;
        Ok(())
    } else {
        std::fs::remove_dir_all(&dir).map_err(|e| {
            if e.raw_os_error() == Some(32) || e.raw_os_error() == Some(5) {
                "The installed copy is running. Quit it from its tray icon, then try again.".to_string()
            } else {
                format!("Couldn't remove {}: {e}", dir.display())
            }
        })
    }
}
