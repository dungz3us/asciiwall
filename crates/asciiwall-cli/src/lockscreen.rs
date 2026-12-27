//! GNOME draws its lock screen (blurred) from the desktop background picture,
//! not from our windows, so the daemon renders one still of the wallpaper to a
//! PNG and points `org.gnome.desktop.background` at it.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use asciiwall_config::{self as config, Playlist, Style};

const SCHEMA: &str = "org.gnome.desktop.background";
const PREFIX: &str = "lockscreen-";

/// Keeps the lock screen on the wallpaper: `file`, or whatever the playlist
/// shows, updated whenever it moves on. Runs for the life of the daemon.
pub fn follow(file: PathBuf, playlist: &Playlist, style: Style, size: (u32, u32)) {
    let mut file = file;
    loop {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let next = playlist.at(now.as_secs()).map(|(f, next)| {
            file = f.to_path_buf();
            next
        });
        if let Err(e) = update(&file, style, size) {
            eprintln!("asciiwall: lock screen image not updated: {e:#}");
        }
        let Some(next) = next else { return };
        // A little after the daemon's own switch, which is not a race: each
        // side reads the same clock.
        let wait = Duration::from_secs(next).saturating_sub(now) + Duration::from_secs(1);
        std::thread::sleep(wait);
    }
}

/// Renders `file` as it looks a moment into playback (after any reveal) and
/// makes it the GNOME background. Does nothing if that image is already set.
pub fn update(file: &Path, style: Style, (width, height): (u32, u32)) -> Result<()> {
    // A still clock would show the wrong time; the lock screen has its own.
    let style = Style {
        clock: 0.0,
        ..style
    };
    let dir = config::data_dir()?;
    let path = dir.join(format!(
        "{PREFIX}{:016x}.png",
        key(file, style, width, height)
    ));
    if !path.exists() {
        let at = style.reveal + 2.0;
        let live = asciiwall_daemon::Live {
            time: at,
            ..Default::default()
        };
        let rgba = asciiwall_daemon::snapshot(file, width, height, style, live)?;
        std::fs::create_dir_all(&dir)?;
        write_png(&path, width, height, &rgba)?;
    }
    let uri = format!("file://{}", path.display());
    for name in ["picture-uri", "picture-uri-dark"] {
        gsettings(&["set", SCHEMA, name, &uri])?;
    }
    remove_old(&dir, &path);
    Ok(())
}

/// Same wallpaper, style and size give the same name, so restarts reuse the
/// image, while a change gets a new name, which makes GNOME reload it.
fn key(file: &Path, style: Style, width: u32, height: u32) -> u64 {
    let mut h = DefaultHasher::new();
    file.hash(&mut h);
    std::fs::metadata(file)
        .and_then(|m| m.modified())
        .ok()
        .hash(&mut h);
    format!("{style:?}").hash(&mut h);
    (width, height).hash(&mut h);
    h.finish()
}

pub fn write_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<()> {
    let tmp = path.with_extension("png.tmp");
    let out = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
    let mut encoder = png::Encoder::new(out, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(rgba)?;
    writer.finish()?;
    std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))
}

fn gsettings(args: &[&str]) -> Result<()> {
    let status = Command::new("gsettings")
        .args(args)
        .status()
        .context("running gsettings")?;
    anyhow::ensure!(status.success(), "gsettings {} failed", args.join(" "));
    Ok(())
}

fn remove_old(dir: &Path, keep: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let old = entries.flatten().map(|e| e.path()).filter(|p: &PathBuf| {
        p != keep
            && p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(PREFIX) && n.ends_with(".png"))
    });
    for p in old {
        let _ = std::fs::remove_file(p);
    }
}
