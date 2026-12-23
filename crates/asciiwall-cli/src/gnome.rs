//! Installs the GNOME Shell extension bundled in this binary.

use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result};

use asciiwall_config as config;

pub const UUID: &str = "asciiwall@dungz3us.github.io";
const EXTENSION_JS: &str = include_str!("../../../gnome-extension/extension.js");
const METADATA_JSON: &str = include_str!("../../../gnome-extension/metadata.json");

/// metadata.json plus the path of this binary, so the extension finds it
/// even when it is not on gnome-shell's PATH.
fn metadata(binary: &Path) -> String {
    let path = binary
        .to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    let body = METADATA_JSON
        .trim_end()
        .strip_suffix('}')
        .expect("metadata.json is an object");
    format!(
        "{},\n  \"asciiwall-binary\": \"{path}\"\n}}\n",
        body.trim_end()
    )
}

/// Installs the extension so that it runs `binary`.
pub fn install(binary: &Path) -> Result<()> {
    let dir = config::gnome_extensions_dir()?.join(UUID);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let files = [
        ("extension.js", EXTENSION_JS.to_string()),
        ("metadata.json", metadata(binary)),
    ];
    let updated = replaces_older(&dir, &files);
    for (name, contents) in &files {
        std::fs::write(dir.join(name), contents)?;
    }
    println!("installed the GNOME extension to {}", dir.display());
    println!("it will run {}", binary.display());

    if enable_now() {
        println!("extension enabled");
        if updated {
            println!("GNOME keeps running the previous version of the extension until you");
            println!("log out and back in.");
        }
    } else {
        add_to_enabled_list()?;
        println!("extension marked as enabled.");
        println!("GNOME only discovers new extensions at login: log out and back in once.");
    }
    Ok(())
}

/// Whether `dir` already holds an installed extension that differs from
/// `files`: gnome-shell keeps the code (and the binary path) it loaded at
/// login, so such an update only takes effect after logging in again.
fn replaces_older(dir: &Path, files: &[(&str, String)]) -> bool {
    files
        .iter()
        .any(|(name, new)| std::fs::read_to_string(dir.join(name)).is_ok_and(|old| old != *new))
}

pub fn is_installed() -> bool {
    config::gnome_extensions_dir().is_ok_and(|d| d.join(UUID).exists())
}

pub fn uninstall() -> Result<()> {
    let _ = Command::new("gnome-extensions")
        .args(["disable", UUID])
        .status();
    let dir = config::gnome_extensions_dir()?.join(UUID);
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
        println!("removed {}", dir.display());
    } else {
        println!("the GNOME extension is not installed");
    }
    Ok(())
}

/// Works when gnome-shell already knows the extension (e.g. a reinstall).
fn enable_now() -> bool {
    Command::new("gnome-extensions")
        .args(["enable", UUID])
        .output()
        .is_ok_and(|o| o.status.success())
}

/// For a first install: gnome-shell picks it up at the next login.
fn add_to_enabled_list() -> Result<()> {
    let out = Command::new("gsettings")
        .args(["get", "org.gnome.shell", "enabled-extensions"])
        .output()
        .context("running gsettings")?;
    let current = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if current.contains(&format!("'{UUID}'")) {
        return Ok(());
    }
    let list = match current.trim_start_matches("@as ").trim() {
        "" | "[]" => format!("['{UUID}']"),
        l => format!("{}, '{UUID}']", l.strip_suffix(']').unwrap_or(l)),
    };
    let status = Command::new("gsettings")
        .args(["set", "org.gnome.shell", "enabled-extensions", &list])
        .status()?;
    anyhow::ensure!(status.success(), "gsettings could not enable the extension");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_gets_binary_path() {
        let m = metadata(Path::new("/home/a \"b\"/asciiwall"));
        assert!(
            m.contains(r#""asciiwall-binary": "/home/a \"b\"/asciiwall""#),
            "{m}"
        );
        assert!(m.contains(UUID));
        assert!(m.trim_end().ends_with('}'));
    }

    #[test]
    fn update_detected_only_when_contents_change() {
        let dir = std::env::temp_dir().join(format!("asciiwall-gnome-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _ = std::fs::remove_file(dir.join("extension.js"));
        let files = [("extension.js", "new".to_string())];
        assert!(!replaces_older(&dir, &files), "first install");
        std::fs::write(dir.join("extension.js"), "new").unwrap();
        assert!(!replaces_older(&dir, &files), "same version");
        std::fs::write(dir.join("extension.js"), "old").unwrap();
        assert!(replaces_older(&dir, &files), "older version");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
