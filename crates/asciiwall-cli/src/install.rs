//! `asciiwall install`, `uninstall` and `update`: put the programs that sit
//! next to this binary (a release tarball, or a build) into `~/.local/bin`,
//! add the desktop app to the application menu, and set the wallpaper up
//! for the running desktop.

use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};
use asciiwall_config as config;

use crate::{gnome, macos};

/// Installed programs; only the first is required.
const PROGRAMS: [&str; 3] = ["asciiwall", "asciiwall-tui", "asciiwall-gui"];
/// Matches the GUI's Wayland app id, so the desktop links its window to
/// this entry (icon in the dock, name in the window list).
const APP_ID: &str = "asciiwall";
const ICON_SVG: &str = include_str!("../assets/asciiwall.svg");
/// What release files for this computer are called, after the version.
const PLATFORM: Option<&str> = if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    Some("x86_64-linux")
} else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
    Some("aarch64-macos")
} else {
    None
};

/// Where everything goes.
struct Paths {
    bin: PathBuf,
    desktop_file: PathBuf,
    icon: PathBuf,
    /// XDG autostart entry for the daemon (KDE Plasma).
    autostart: PathBuf,
}

impl Paths {
    fn new() -> Result<Self> {
        let data = config::data_home()?;
        Ok(Paths {
            bin: config::bin_dir()?,
            desktop_file: data.join("applications").join(format!("{APP_ID}.desktop")),
            icon: data
                .join("icons/hicolor/scalable/apps")
                .join(format!("{APP_ID}.svg")),
            autostart: config::config_home()?
                .join("autostart")
                .join("asciiwall-daemon.desktop"),
        })
    }
}

#[derive(Debug, PartialEq)]
enum Desktop {
    MacOs,
    Gnome,
    Kde,
    /// Another compositor with wlr layer-shell (Sway, Hyprland, river, ...).
    LayerShell(String),
    /// Nothing asciiwall can draw a wallpaper on.
    Other(String),
}

fn detect_desktop() -> Desktop {
    if cfg!(target_os = "macos") {
        return Desktop::MacOs;
    }
    let name = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let has = |d: &str| name.split(':').any(|p| p.eq_ignore_ascii_case(d));
    if has("GNOME") {
        Desktop::Gnome
    } else if has("KDE") {
        Desktop::Kde
    } else if asciiwall_daemon::layer_shell_available() {
        Desktop::LayerShell(name)
    } else {
        Desktop::Other(name)
    }
}

pub fn install() -> Result<()> {
    let exe = std::env::current_exe()?.canonicalize()?;
    let source = exe.parent().context("this binary has no directory")?;
    let paths = Paths::new()?;
    let desktop = detect_desktop();
    install_programs(source, &paths.bin)?;
    let gui = paths.bin.join("asciiwall-gui");
    if gui.is_file() {
        if desktop == Desktop::MacOs {
            macos::install_app(&macos::Paths::new()?, &gui)?;
        } else {
            add_menu_entry(&paths, &gui)?;
        }
    }

    let asciiwall = paths.bin.join("asciiwall");
    println!();
    match desktop {
        Desktop::MacOs => macos::install_agent(&macos::Paths::new()?, &asciiwall)?,
        Desktop::Gnome => {
            gnome::install(&asciiwall)?;
            // A running daemon restarts (on the new binary) when the config
            // file changes.
            if config::config_path()?.exists() {
                config::Config::load()?.save()?;
            }
        }
        Desktop::Kde => {
            write(&paths.autostart, autostart_entry(&asciiwall))?;
            println!(
                "added {} so the wallpaper starts at login",
                paths.autostart.display()
            );
            println!("to start it now: {} daemon &", asciiwall.display());
        }
        Desktop::LayerShell(name) => {
            let line = match name.to_ascii_lowercase().as_str() {
                n if n.contains("hyprland") => "exec-once = asciiwall daemon".to_string(),
                n if n.contains("sway") => "exec asciiwall daemon".to_string(),
                _ => "asciiwall daemon".to_string(),
            };
            println!("To show the wallpaper, start the daemon from your compositor's");
            println!("autostart, e.g. in its config file:\n\n    {line}\n");
        }
        Desktop::Other(name) => {
            let name = if name.is_empty() {
                "this desktop"
            } else {
                &name
            };
            println!("asciiwall cannot draw wallpapers on {name} yet (it needs GNOME or a");
            println!("compositor with wlr layer-shell); the app, the TUI and previews work.");
        }
    }

    let (install_ffmpeg, profile) = if cfg!(target_os = "macos") {
        ("brew install ffmpeg", "~/.zprofile")
    } else {
        ("sudo apt install ffmpeg", "~/.profile")
    };
    if find_in_path("ffmpeg").is_none() {
        println!("\nnote: converting videos and images needs ffmpeg, which is not installed");
        println!("      (e.g. {install_ffmpeg})");
    }
    if !on_path(&paths.bin) {
        println!(
            "\nnote: {} is not on your PATH; add it, e.g. in {profile}:",
            paths.bin.display()
        );
        println!("      export PATH=\"$HOME/.local/bin:$PATH\"");
    }
    if config::Config::load()?.wallpapers.files().next().is_none() {
        println!("\nnext: open the asciiwall app, or run: asciiwall set <video or image>");
    }
    Ok(())
}

fn install_programs(source: &Path, bin: &Path) -> Result<()> {
    std::fs::create_dir_all(bin).with_context(|| format!("creating {}", bin.display()))?;
    for name in PROGRAMS {
        let src = source.join(name);
        if !src.is_file() {
            ensure!(name != "asciiwall", "{} not found", src.display());
            println!("skipped {name} (not in {})", source.display());
            continue;
        }
        let dst = bin.join(name);
        if same_file(&src, &dst) {
            println!("{} is already in place", dst.display());
            continue;
        }
        copy_executable(&src, &dst)?;
        println!("installed {}", dst.display());
    }
    Ok(())
}

/// Writes the menu entry and icon.
fn add_menu_entry(paths: &Paths, gui: &Path) -> Result<()> {
    write(&paths.icon, ICON_SVG)?;
    write(&paths.desktop_file, app_entry(gui))?;
    println!("added asciiwall to the application menu");
    // Best effort: menus usually notice new files by themselves.
    let applications = paths.desktop_file.parent().expect("has a parent");
    let _ = Command::new("update-desktop-database")
        .arg(applications)
        .output();
    Ok(())
}

pub fn uninstall(purge: bool) -> Result<()> {
    let paths = Paths::new()?;
    let desktop = detect_desktop();
    if desktop == Desktop::MacOs {
        macos::uninstall(&macos::Paths::new()?)?;
    }
    if gnome::is_installed() {
        gnome::uninstall()?;
    }
    for file in [&paths.autostart, &paths.desktop_file, &paths.icon] {
        remove(file)?;
    }
    for name in PROGRAMS {
        remove(&paths.bin.join(name))?;
    }
    if purge {
        let data = config::data_dir()?;
        if desktop != Desktop::MacOs {
            reset_gnome_background(&data);
        }
        for dir in [
            config::config_path()?.parent().map(Path::to_path_buf),
            Some(data),
        ]
        .into_iter()
        .flatten()
        {
            if dir.exists() {
                std::fs::remove_dir_all(&dir)
                    .with_context(|| format!("removing {}", dir.display()))?;
                println!("removed {}", dir.display());
            }
        }
    } else {
        println!("kept your settings and converted wallpapers (--purge removes them)");
    }
    if !matches!(desktop, Desktop::Gnome | Desktop::MacOs) {
        println!("a running `asciiwall daemon` keeps going until you log out");
    }
    Ok(())
}

/// The lock-screen stills live in the data directory: if GNOME's background
/// points there, go back to the default picture before deleting them.
fn reset_gnome_background(data: &Path) {
    let prefix = format!("file://{}", data.display());
    for key in ["picture-uri", "picture-uri-dark"] {
        let current = Command::new("gsettings")
            .args(["get", "org.gnome.desktop.background", key])
            .output();
        if let Ok(out) = current
            && String::from_utf8_lossy(&out.stdout).contains(&prefix)
        {
            let _ = Command::new("gsettings")
                .args(["reset", "org.gnome.desktop.background", key])
                .status();
        }
    }
}

/// A release on GitHub.
struct Release {
    version: String,
    tarball: String,
    checksum: String,
}

pub fn update(check_only: bool, beta: bool, force: bool) -> Result<()> {
    let platform =
        PLATFORM.context("releases are only built for x86_64 Linux and Apple silicon Macs")?;
    let release = latest_release(beta, platform)?;
    let current = env!("CARGO_PKG_VERSION");
    let channel = if beta { "beta" } else { "stable" };
    let newer = version_key(&release.version) > version_key(current);
    if !newer && !force {
        println!(
            "asciiwall {current} is up to date (latest {channel}: {})",
            release.version
        );
        return Ok(());
    }
    println!(
        "asciiwall {} is available ({channel}); you have {current}",
        release.version
    );
    if check_only {
        println!(
            "run `asciiwall update{}` to install it",
            if beta { " --beta" } else { "" }
        );
        return Ok(());
    }

    let dir = std::env::temp_dir().join(format!("asciiwall-update-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    let result = (|| -> Result<()> {
        for url in [&release.tarball, &release.checksum] {
            let name = url.rsplit('/').next().unwrap_or("download");
            run(Command::new("curl")
                .args(["-fsSL", "--retry", "2", "-o", name, url])
                .current_dir(&dir))
            .with_context(|| format!("downloading {url}"))?;
        }
        let sums = release.checksum.rsplit('/').next().unwrap_or_default();
        let mut check = if cfg!(target_os = "macos") {
            Command::new("shasum")
        } else {
            Command::new("sha256sum")
        };
        run(check.args(["--quiet", "-c", sums]).current_dir(&dir))
            .context("the download is damaged (checksum mismatch)")?;
        let tarball = release.tarball.rsplit('/').next().unwrap_or_default();
        run(Command::new("tar")
            .args(["-xzf", tarball])
            .current_dir(&dir))?;
        let folder = tarball.strip_suffix(".tar.gz").unwrap_or(tarball);
        let status = Command::new(dir.join(folder).join("asciiwall"))
            .arg("install")
            .status()
            .context("running the new installer")?;
        ensure!(status.success(), "the new version could not install itself");
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&dir);
    result
}

fn latest_release(beta: bool, platform: &str) -> Result<Release> {
    let repo = env!("CARGO_PKG_REPOSITORY")
        .trim_end_matches('/')
        .strip_prefix("https://github.com/")
        .context("the repository is not on GitHub")?;
    let which = if beta { "tags/latest-beta" } else { "latest" };
    let url = format!("https://api.github.com/repos/{repo}/releases/{which}");
    let out = Command::new("curl")
        .args(["-fsSL", "-H", "Accept: application/vnd.github+json", &url])
        .output()
        .map_err(|e| match e.kind() {
            ErrorKind::NotFound => anyhow::anyhow!("updating needs curl, which is not installed"),
            _ => anyhow::Error::new(e).context("running curl"),
        })?;
    ensure!(
        out.status.success(),
        "could not reach GitHub: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    parse_release(&out.stdout, platform)
}

/// Picks the files for `platform`: asciiwall-<version>-<platform>.tar.gz and
/// its .sha256.
fn parse_release(json: &[u8], platform: &str) -> Result<Release> {
    let suffix = format!("-{platform}.tar.gz");
    let v: serde_json::Value =
        serde_json::from_slice(json).context("unexpected reply from GitHub")?;
    let urls: Vec<&str> = v["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| a["browser_download_url"].as_str())
        .collect();
    let tarball = urls
        .iter()
        .find(|u| u.ends_with(&suffix))
        .with_context(|| format!("the release has no {platform} build"))?;
    let checksum = urls
        .iter()
        .find(|u| **u == format!("{tarball}.sha256"))
        .context("the release has no checksum")?;
    let file = tarball.rsplit('/').next().unwrap_or_default();
    let version = file
        .strip_prefix("asciiwall-")
        .and_then(|f| f.strip_suffix(&suffix))
        .context("unexpected file name in the release")?;
    Ok(Release {
        version: version.to_string(),
        tarball: tarball.to_string(),
        checksum: checksum.to_string(),
    })
}

/// "0.10.2" -> [0, 10, 2]; compares numerically.
fn version_key(v: &str) -> Vec<u64> {
    v.trim_start_matches('v')
        .split(['.', '-', '+'])
        .map_while(|p| p.parse().ok())
        .collect()
}

fn app_entry(gui: &Path) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=asciiwall\n\
         GenericName=ASCII Wallpaper\n\
         Comment=Animated colored-ASCII wallpapers from videos and images\n\
         Exec={}\n\
         Icon={APP_ID}\n\
         Terminal=false\n\
         Categories=Graphics;Settings;DesktopSettings;\n\
         Keywords=wallpaper;background;ascii;video;\n\
         StartupWMClass={APP_ID}\n",
        exec_quote(gui)
    )
}

fn autostart_entry(asciiwall: &Path) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=asciiwall wallpaper\n\
         Exec={} daemon\n\
         NoDisplay=true\n\
         OnlyShowIn=KDE;\n",
        exec_quote(asciiwall)
    )
}

/// Quotes a path for a desktop entry's Exec key (Desktop Entry spec).
fn exec_quote(path: &Path) -> String {
    let s = path.to_string_lossy();
    if !s.contains(|c: char| c.is_whitespace() || "\"'\\`$;&|<>()*?#~=%".contains(c)) {
        return s.into_owned();
    }
    let mut out = String::from("\"");
    for c in s.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    // `%` is special in Exec even inside quotes.
    out.replace('%', "%%")
}

/// Copies through a temporary file and renames it into place, which works
/// even while the old program is running.
pub fn copy_executable(src: &Path, dst: &Path) -> Result<()> {
    let name = dst.file_name().context("no file name")?.to_string_lossy();
    let tmp = dst.with_file_name(format!(".{name}.new"));
    std::fs::copy(src, &tmp).with_context(|| format!("copying {}", src.display()))?;
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
    std::fs::rename(&tmp, dst).with_context(|| format!("replacing {}", dst.display()))
}

pub fn write(path: &Path, contents: impl AsRef<[u8]>) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, contents).with_context(|| format!("writing {}", path.display()))
}

pub fn remove(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => {
            println!("removed {}", path.display());
            Ok(())
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("removing {}", path.display())),
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn find_in_path(program: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(program))
        .find(|p| p.is_file())
}

fn on_path(dir: &Path) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| same_file(&d, dir)))
}

pub fn run(cmd: &mut Command) -> Result<()> {
    let program = cmd.get_program().to_string_lossy().into_owned();
    let out = cmd.output().map_err(|e| match e.kind() {
        ErrorKind::NotFound => anyhow::anyhow!("{program} is not installed"),
        _ => anyhow::Error::new(e).context(format!("running {program}")),
    })?;
    if !out.status.success() {
        bail!(
            "{program} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_numerically() {
        assert!(version_key("0.10.0") > version_key("0.9.9"));
        assert!(version_key("v0.2.0") > version_key("0.1.1"));
        assert_eq!(version_key("0.2.0"), version_key("v0.2.0"));
    }

    #[test]
    fn exec_paths_are_quoted() {
        assert_eq!(
            exec_quote(Path::new("/home/a/.local/bin/x")),
            "/home/a/.local/bin/x"
        );
        assert_eq!(
            exec_quote(Path::new("/home/my name/$x/50%")),
            r#""/home/my name/\$x/50%%""#
        );
        let entry = app_entry(Path::new("/opt/a b/asciiwall-gui"));
        assert!(
            entry.contains("Exec=\"/opt/a b/asciiwall-gui\"\n"),
            "{entry}"
        );
        assert!(entry.contains("StartupWMClass=asciiwall\n"));
    }

    #[test]
    fn release_json_is_parsed() {
        let json = br#"{"tag_name":"v0.2.0","assets":[
            {"browser_download_url":"https://x/v0.2.0/asciiwall-0.2.0-aarch64-macos.tar.gz"},
            {"browser_download_url":"https://x/v0.2.0/asciiwall-0.2.0-aarch64-macos.tar.gz.sha256"},
            {"browser_download_url":"https://x/v0.2.0/asciiwall-0.2.0-x86_64-linux.tar.gz.sha256"},
            {"browser_download_url":"https://x/v0.2.0/asciiwall-0.2.0-x86_64-linux.tar.gz"}]}"#;
        for platform in ["x86_64-linux", "aarch64-macos"] {
            let r = parse_release(json, platform).unwrap();
            assert_eq!(r.version, "0.2.0");
            assert!(r.tarball.ends_with(&format!("-{platform}.tar.gz")));
            assert_eq!(r.checksum, format!("{}.sha256", r.tarball));
            assert!(parse_release(br#"{"assets":[]}"#, platform).is_err());
        }
    }

    #[test]
    fn files_are_installed_and_replaced() {
        let root = std::env::temp_dir().join(format!("asciiwall-install-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let source = root.join("release");
        std::fs::create_dir_all(&source).unwrap();
        for (name, body) in [("asciiwall", "v1"), ("asciiwall-gui", "gui")] {
            std::fs::write(source.join(name), body).unwrap();
        }
        let paths = Paths {
            bin: root.join("bin"),
            desktop_file: root.join("share/applications/asciiwall.desktop"),
            icon: root.join("share/icons/asciiwall.svg"),
            autostart: root.join("autostart/asciiwall-daemon.desktop"),
        };
        install_programs(&source, &paths.bin).unwrap();
        add_menu_entry(&paths, &paths.bin.join("asciiwall-gui")).unwrap();
        let installed = paths.bin.join("asciiwall");
        assert_eq!(std::fs::read_to_string(&installed).unwrap(), "v1");
        let mode = std::fs::metadata(&installed).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
        assert!(
            !paths.bin.join("asciiwall-tui").exists(),
            "missing ones are skipped"
        );
        let entry = std::fs::read_to_string(&paths.desktop_file).unwrap();
        assert!(entry.contains(&format!(
            "Exec={}",
            paths.bin.join("asciiwall-gui").display()
        )));
        assert!(
            std::fs::read_to_string(&paths.icon)
                .unwrap()
                .starts_with("<svg")
        );

        // Reinstalling replaces the program.
        std::fs::write(source.join("asciiwall"), "v2").unwrap();
        install_programs(&source, &paths.bin).unwrap();
        assert_eq!(std::fs::read_to_string(&installed).unwrap(), "v2");
        // Installing from the bin directory itself copies nothing.
        install_programs(&paths.bin, &paths.bin).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }
}
