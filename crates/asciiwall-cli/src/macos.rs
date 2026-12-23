//! The macOS side of `asciiwall install`: a launchd agent that keeps the
//! wallpaper running, and an app bundle for the GUI.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use asciiwall_config as config;

use crate::install::{copy_executable, remove, run, write};

/// launchd label of the wallpaper, and the prefix of the app's bundle id.
const LABEL: &str = "io.github.dungz3us.asciiwall";
const ICON: &[u8] = include_bytes!("../assets/asciiwall.icns");

/// Where everything goes, all inside the home directory.
pub struct Paths {
    agent: PathBuf,
    log: PathBuf,
    app: PathBuf,
}

impl Paths {
    pub fn new() -> Result<Self> {
        Ok(Self::under(&config::home()?))
    }

    fn under(home: &Path) -> Self {
        let library = home.join("Library");
        Paths {
            agent: library.join("LaunchAgents").join(format!("{LABEL}.plist")),
            log: library.join("Logs/asciiwall.log"),
            app: home.join("Applications/asciiwall.app"),
        }
    }
}

/// Makes launchd run `asciiwall daemon` now and at every login, and again if
/// it crashes. Replaces an agent installed before, so updates take effect.
pub fn install_agent(paths: &Paths, asciiwall: &Path) -> Result<()> {
    // launchd starts programs without the shell's environment.
    let env: Vec<(&str, String)> = ["XDG_CONFIG_HOME", "XDG_DATA_HOME"]
        .into_iter()
        .filter_map(|name| Some((name, std::env::var(name).ok()?)))
        .collect();
    write(&paths.agent, agent_plist(asciiwall, &paths.log, &env))?;
    let domain = domain()?;
    stop_agent(&domain);
    // launchd may still be tearing the old agent down.
    let mut tries = 0;
    loop {
        let started = run(Command::new("launchctl")
            .args(["bootstrap", &domain])
            .arg(&paths.agent));
        match started {
            Ok(()) => break,
            Err(_) if tries < 10 => std::thread::sleep(Duration::from_millis(300)),
            Err(e) => return Err(e.context("starting the wallpaper")),
        }
        tries += 1;
    }
    println!("the wallpaper runs now and at every login (launchd agent {LABEL})");
    Ok(())
}

/// Wraps the GUI in `~/Applications/asciiwall.app`, for Launchpad, Spotlight
/// and the Dock.
pub fn install_app(paths: &Paths, gui: &Path) -> Result<()> {
    let contents = paths.app.join("Contents");
    write(&contents.join("Info.plist"), app_plist())?;
    write(&contents.join("Resources/asciiwall.icns"), ICON)?;
    let programs = contents.join("MacOS");
    std::fs::create_dir_all(&programs)?;
    copy_executable(gui, &programs.join("asciiwall-gui"))?;
    println!("installed {}", paths.app.display());
    Ok(())
}

pub fn uninstall(paths: &Paths) -> Result<()> {
    if paths.agent.exists() {
        stop_agent(&domain()?);
    }
    remove(&paths.agent)?;
    remove(&paths.log)?;
    if paths.app.exists() {
        std::fs::remove_dir_all(&paths.app)
            .with_context(|| format!("removing {}", paths.app.display()))?;
        println!("removed {}", paths.app.display());
    }
    Ok(())
}

fn stop_agent(domain: &str) {
    // Fails when it is not running, which is fine.
    let _ = Command::new("launchctl")
        .args(["bootout", &format!("{domain}/{LABEL}")])
        .output();
}

/// launchd's name for this user's graphical session.
fn domain() -> Result<String> {
    let out = Command::new("id")
        .arg("-u")
        .output()
        .context("running id")?;
    let uid = String::from_utf8_lossy(&out.stdout).trim().to_string();
    ensure!(!uid.is_empty(), "cannot find out the user id");
    Ok(format!("gui/{uid}"))
}

fn agent_plist(asciiwall: &Path, log: &Path, env: &[(&str, String)]) -> String {
    let mut vars = String::new();
    if !env.is_empty() {
        vars.push_str("    <key>EnvironmentVariables</key>\n    <dict>\n");
        for (name, value) in env {
            vars.push_str(&format!(
                "        <key>{name}</key>\n        <string>{}</string>\n",
                xml(value)
            ));
        }
        vars.push_str("    </dict>\n");
    }
    // Interactive: launchd limits the CPU and I/O of other kinds of agents.
    plist(&format!(
        "    <key>Label</key>\n\
         \x20   <string>{LABEL}</string>\n\
         \x20   <key>ProgramArguments</key>\n\
         \x20   <array>\n\
         \x20       <string>{}</string>\n\
         \x20       <string>daemon</string>\n\
         \x20   </array>\n\
         {vars}\
         \x20   <key>RunAtLoad</key>\n\
         \x20   <true/>\n\
         \x20   <key>KeepAlive</key>\n\
         \x20   <dict>\n\
         \x20       <key>SuccessfulExit</key>\n\
         \x20       <false/>\n\
         \x20   </dict>\n\
         \x20   <key>LimitLoadToSessionType</key>\n\
         \x20   <string>Aqua</string>\n\
         \x20   <key>ProcessType</key>\n\
         \x20   <string>Interactive</string>\n\
         \x20   <key>StandardErrorPath</key>\n\
         \x20   <string>{}</string>\n",
        xml(&asciiwall.to_string_lossy()),
        xml(&log.to_string_lossy()),
    ))
}

fn app_plist() -> String {
    let entries = [
        ("CFBundleName", "asciiwall"),
        ("CFBundleIdentifier", &format!("{LABEL}.gui")),
        ("CFBundleExecutable", "asciiwall-gui"),
        ("CFBundleIconFile", "asciiwall"),
        ("CFBundlePackageType", "APPL"),
        ("CFBundleShortVersionString", env!("CARGO_PKG_VERSION")),
        ("CFBundleVersion", env!("CARGO_PKG_VERSION")),
        ("LSMinimumSystemVersion", "11.0"),
    ];
    let mut body: String = entries
        .iter()
        .map(|(key, value)| format!("    <key>{key}</key>\n    <string>{value}</string>\n"))
        .collect();
    body.push_str("    <key>NSHighResolutionCapable</key>\n    <true/>\n");
    plist(&body)
}

fn plist(body: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n{body}</dict>\n</plist>\n"
    )
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plists_are_valid() {
        let env = [("XDG_DATA_HOME", "/Users/a/<data>".to_string())];
        let agent = agent_plist(Path::new("/Users/a & b/asciiwall"), Path::new("/l"), &env);
        assert!(agent.contains("<string>/Users/a &amp; b/asciiwall</string>"));
        assert!(agent.contains("<string>/Users/a/&lt;data&gt;</string>"));
        // macOS's own checker, where there is one.
        for text in [agent, app_plist()] {
            let file = std::env::temp_dir().join(format!("asciiwall-plist-{}", std::process::id()));
            std::fs::write(&file, &text).unwrap();
            if let Ok(out) = Command::new("plutil").arg("-lint").arg(&file).output() {
                assert!(out.status.success(), "{text}");
            }
            std::fs::remove_file(&file).unwrap();
        }
    }

    #[test]
    fn app_bundle_is_written_and_replaced() {
        let home = std::env::temp_dir().join(format!("asciiwall-app-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let paths = Paths::under(&home);
        std::fs::create_dir_all(&home).unwrap();
        let gui = home.join("gui");
        let installed = paths.app.join("Contents/MacOS/asciiwall-gui");
        for version in ["v1", "v2"] {
            std::fs::write(&gui, version).unwrap();
            install_app(&paths, &gui).unwrap();
            assert_eq!(std::fs::read_to_string(&installed).unwrap(), version);
        }
        assert!(paths.app.join("Contents/Info.plist").is_file());
        assert!(
            paths
                .app
                .join("Contents/Resources/asciiwall.icns")
                .is_file()
        );
        uninstall(&paths).unwrap();
        assert!(!paths.app.exists());
        std::fs::remove_dir_all(&home).unwrap();
    }
}
