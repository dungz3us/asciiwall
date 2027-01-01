mod gnome;
mod install;
mod lockscreen;
mod macos;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
use asciiwall_convert::Options;
use asciiwall_core::{Header, Reader};
use clap::builder::BoolishValueParser;
use clap::{Args, Parser, Subcommand};

use asciiwall_config::{self as config, Config, OnBattery, Pause, Style, StyleConfig, Wallpapers};
use asciiwall_daemon::Screen;

#[derive(Parser)]
#[command(
    name = "asciiwall",
    version,
    about = "Ultra-light animated ASCII wallpapers"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Convert an image or video into an .asc file
    Convert {
        input: PathBuf,
        /// Output file [default: <input name>.asc]
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Width in characters
        #[arg(short, long, default_value_t = 160)]
        cols: u16,
        #[command(flatten)]
        convert: ConvertArgs,
    },
    /// Set the desktop wallpaper (converts images and videos first)
    Set {
        /// An image, a video or an .asc file
        input: PathBuf,
        /// Only on this screen: its name or number from `asciiwall screens`
        /// [default: every screen]
        #[arg(short, long)]
        screen: Option<String>,
        /// Width in characters when converting
        #[arg(short, long, default_value_t = 200)]
        cols: u16,
        #[command(flatten)]
        convert: ConvertArgs,
    },
    /// Remove the desktop wallpaper
    Unset {
        /// Only from this screen: its name or number from `asciiwall screens`
        #[arg(short, long)]
        screen: Option<String>,
    },
    /// List the connected screens and what they show
    Screens,
    /// Change how the wallpaper is drawn (saved; applies immediately)
    Style {
        #[command(flatten)]
        style: StyleArgs,
        /// Forget all style settings and use the defaults
        #[arg(long, conflicts_with = "plain")]
        reset: bool,
    },
    /// Choose when the wallpaper pauses by itself (saved; applies immediately)
    AutoPause {
        /// Pause while windows cover every monitor: on or off
        #[arg(long, value_parser = BoolishValueParser::new())]
        covered: Option<bool>,
        /// Pause while running on battery: on, off, slow (plays at 10 fps),
        /// or the frames per second to play at
        #[arg(long, value_parser = parse_battery)]
        battery: Option<OnBattery>,
    },
    /// Draw at most this many pictures a second, to save power (saved;
    /// applies immediately)
    ///
    /// Videos keep their speed and skip frames.
    MaxFps {
        /// A number, or "off" [default: show the setting]
        #[arg(value_parser = parse_max_fps)]
        limit: Option<FpsLimit>,
    },
    /// Play an .asc file in the terminal (q or Esc to quit)
    Play {
        file: PathBuf,
        /// Stop at the end instead of looping
        #[arg(long)]
        once: bool,
        /// Override the frame rate
        #[arg(long)]
        fps: Option<f64>,
    },
    /// Show an .asc file in a window, rendered like the wallpaper
    Preview {
        file: PathBuf,
        #[arg(long)]
        fps: Option<f64>,
        #[command(flatten)]
        style: StyleArgs,
    },
    /// Render the first frame of an .asc file to an image (PNG if the output ends in .png, else PPM)
    Snapshot {
        file: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        /// Image size, WIDTHxHEIGHT
        #[arg(long, default_value = "1920x1080", value_parser = parse_size)]
        size: (u32, u32),
        /// Render the moment this many seconds after the start
        #[arg(long, default_value_t = 0.0)]
        at: f32,
        /// Draw as if the mouse were at X,Y (pixels), to try --mouse
        #[arg(long, value_parser = parse_point)]
        pointer: Option<(f32, f32)>,
        #[command(flatten)]
        style: StyleArgs,
    },
    /// Show information about an .asc file
    Info { file: PathBuf },
    /// Wallpapers that take turns on every screen (without one of its own)
    Playlist {
        #[command(subcommand)]
        action: Option<PlaylistAction>,
    },
    /// Run the wallpaper renderer. Without --monitor it draws on every output
    /// itself: on macOS (`install` makes launchd run it), and on Sway,
    /// Hyprland, KDE Plasma, ... (start it from your compositor's autostart)
    Daemon {
        /// Wallpaper window for a monitor: INDEX:WIDTHxHEIGHT[@X,Y]
        /// (repeatable; used by the GNOME extension)
        #[arg(long = "monitor", value_parser = parse_monitor)]
        monitors: Vec<asciiwall_daemon::Output>,
        /// Show this file instead of the configured wallpaper
        #[arg(long)]
        file: Option<PathBuf>,
    },
    /// Install the programs next to this one into ~/.local/bin, add the app
    /// to the menu (macOS: ~/Applications) and set the wallpaper up for this desktop (also updates)
    Install,
    /// Remove what `install` added
    Uninstall {
        /// Also delete your settings and converted wallpapers
        #[arg(long)]
        purge: bool,
    },
    /// Download and install the latest release from GitHub
    Update {
        /// Only say whether a newer version exists
        #[arg(long)]
        check: bool,
        /// Use the latest beta build instead of the latest stable release
        #[arg(long)]
        beta: bool,
        /// Reinstall even if the version is not newer
        #[arg(long)]
        force: bool,
    },
    /// Manage the GNOME Shell integration
    Gnome {
        #[command(subcommand)]
        action: GnomeAction,
    },
}

#[derive(Subcommand)]
enum GnomeAction {
    /// Install and enable the GNOME Shell extension
    Install,
    /// Disable and remove the GNOME Shell extension
    Uninstall,
    /// Show the wallpaper on the lock screen, by making a still of it the
    /// GNOME background picture (on by default)
    LockScreen {
        /// on or off; omit to show the setting
        #[arg(value_parser = BoolishValueParser::new())]
        enabled: Option<bool>,
    },
}

#[derive(Subcommand)]
enum PlaylistAction {
    /// Show the playlist
    Show,
    /// Add images, videos or .asc files (converting them first)
    Add {
        #[arg(required = true)]
        inputs: Vec<PathBuf>,
        /// Width in characters when converting
        #[arg(short, long, default_value_t = 200)]
        cols: u16,
        #[command(flatten)]
        convert: ConvertArgs,
    },
    /// Remove a file, by its number in the list or its name
    Remove { file: String },
    /// Remove every file: the wallpaper set with `asciiwall set` shows again
    Clear,
    /// How many minutes each wallpaper stays
    Every { minutes: f64 },
    /// Play the files in random order: on or off
    Shuffle {
        #[arg(value_parser = BoolishValueParser::new())]
        on: bool,
    },
}

#[derive(Args, Clone)]
struct ConvertArgs {
    /// Height in characters [default: from the source aspect ratio]
    #[arg(short, long)]
    rows: Option<u16>,
    /// Frame rate [default: the source's, at most --max-fps]
    #[arg(long)]
    fps: Option<f64>,
    #[arg(long, default_value_t = 30.0)]
    max_fps: f64,
    /// Glyphs from darkest to brightest, or a named set: classic, detailed,
    /// blocks, dots, binary
    #[arg(long, default_value = "classic")]
    charset: String,
    /// Bright glyphs for dark pixels (light backgrounds)
    #[arg(long)]
    invert: bool,
    /// Keep the source's brightness; dark and strongly colored sources are
    /// brightened otherwise
    #[arg(long)]
    no_auto_brightness: bool,
    /// Bits per color channel, 1-8 (fewer = smaller file)
    #[arg(long, default_value_t = 6)]
    color_bits: u8,
    /// Width/height of one character cell
    #[arg(long, default_value_t = 0.5)]
    cell_aspect: f64,
    /// Only convert the first N seconds
    #[arg(short = 't', long)]
    max_seconds: Option<f64>,
    /// zstd compression level, 1-22
    #[arg(long, default_value_t = 12)]
    level: i32,
}

/// Overrides for the configured style.
#[derive(Args)]
struct StyleArgs {
    /// Fill behind each letter, as a fraction of its color (0 = black, 1 = solid)
    #[arg(long, value_parser = parse_fraction)]
    background: Option<f32>,
    /// How much dark letters fade into the background (0 = all opaque)
    #[arg(long, value_parser = parse_fraction)]
    fade: Option<f32>,
    /// Use bold letters for cells at least this bright (0-1)
    #[arg(long, value_parser = parse_fraction)]
    bold_above: Option<f32>,
    /// Never use bold letters
    #[arg(long, conflicts_with = "bold_above")]
    no_bold: bool,
    /// Effect: cells flicker at random (0-1)
    #[arg(long, value_parser = parse_fraction)]
    flicker: Option<f32>,
    /// Effect: waves ripple out from the center (0-1)
    #[arg(long, value_parser = parse_fraction)]
    ripple: Option<f32>,
    /// Effect: rows glitch sideways now and then (0-1)
    #[arg(long, value_parser = parse_fraction)]
    glitch: Option<f32>,
    /// Effect: type the picture in over this many seconds at start (0 = off)
    #[arg(long, value_parser = parse_seconds)]
    reveal: Option<f32>,
    /// Effect: glow around the mouse, radius in cells (0 = off)
    #[arg(long, value_parser = parse_radius)]
    mouse: Option<f32>,
    /// Effect: columns of letters fall like rain (0-1)
    #[arg(long, value_parser = parse_fraction)]
    rain: Option<f32>,
    /// Effect: the picture pulses with the sound playing (0-1; Linux, needs
    /// pw-record or parec)
    #[arg(long, value_parser = parse_fraction)]
    audio: Option<f32>,
    /// A clock in big letters, as a fraction of the screen height (0 = off,
    /// e.g. 0.25)
    #[arg(long, value_parser = parse_clock)]
    clock: Option<f32>,
    /// Turn every effect off
    #[arg(long, conflicts_with_all = ["flicker", "ripple", "glitch", "reveal", "mouse", "rain", "audio"])]
    no_effects: bool,
    /// The original look: black background, regular letters, no effects
    #[arg(long, conflicts_with_all = ["background", "fade", "bold_above", "no_bold", "flicker", "ripple", "glitch", "reveal", "mouse", "rain", "audio", "clock", "no_effects"])]
    plain: bool,
}

impl StyleArgs {
    fn apply(&self, c: StyleConfig) -> StyleConfig {
        if self.plain {
            return StyleConfig::from_style(Style::PLAIN);
        }
        let off = |v: Option<f32>| if self.no_effects { Some(0.0) } else { v };
        let pick = |new: Option<f32>, old: Option<f32>| new.or(old);
        StyleConfig {
            background: pick(self.background, c.background),
            fade: pick(self.fade, c.fade),
            bold_above: if self.no_bold {
                Some(Style::PLAIN.bold_above)
            } else {
                pick(self.bold_above, c.bold_above)
            },
            flicker: off(pick(self.flicker, c.flicker)),
            ripple: off(pick(self.ripple, c.ripple)),
            glitch: off(pick(self.glitch, c.glitch)),
            reveal: off(pick(self.reveal, c.reveal)),
            mouse: off(pick(self.mouse, c.mouse)),
            rain: off(pick(self.rain, c.rain)),
            audio: off(pick(self.audio, c.audio)),
            clock: pick(self.clock, c.clock),
        }
    }

    /// The configured style with these overrides on top.
    fn resolve(&self) -> Result<Style> {
        Ok(self.apply(Config::load()?.style).resolve())
    }
}

fn parse_point(s: &str) -> Result<(f32, f32), String> {
    let (x, y) = s.split_once(',').ok_or("expected X,Y")?;
    let x: f32 = x.trim().parse().map_err(|_| "bad X")?;
    let y: f32 = y.trim().parse().map_err(|_| "bad Y")?;
    Ok((x, y))
}

fn parse_seconds(s: &str) -> Result<f32, String> {
    let v: f32 = s.parse().map_err(|_| "expected a number of seconds")?;
    if (0.0..=600.0).contains(&v) {
        Ok(v)
    } else {
        Err("must be between 0 and 600 seconds".into())
    }
}

fn parse_clock(s: &str) -> Result<f32, String> {
    let v: f32 = s
        .parse()
        .map_err(|_| "expected a fraction of the screen height")?;
    if (0.0..=0.8).contains(&v) {
        Ok(v)
    } else {
        Err("must be between 0 (off) and 0.8".into())
    }
}

fn parse_radius(s: &str) -> Result<f32, String> {
    let v: f32 = s.parse().map_err(|_| "expected a radius in cells")?;
    if (0.0..=200.0).contains(&v) {
        Ok(v)
    } else {
        Err("must be between 0 and 200 cells".into())
    }
}

fn parse_fraction(s: &str) -> Result<f32, String> {
    let v: f32 = s.parse().map_err(|_| "expected a number from 0 to 1")?;
    if (0.0..=1.0).contains(&v) {
        Ok(v)
    } else {
        Err("must be between 0 and 1".into())
    }
}

impl ConvertArgs {
    fn options(self, cols: u16) -> Options {
        Options {
            cols,
            rows: self.rows,
            fps: self.fps,
            max_fps: self.max_fps,
            charset: asciiwall_core::charset(&self.charset).into(),
            cell_aspect: self.cell_aspect,
            color_bits: self.color_bits,
            invert: self.invert,
            auto_brightness: !self.no_auto_brightness,
            max_seconds: self.max_seconds,
            level: self.level,
        }
    }
}

fn parse_size(s: &str) -> Result<(u32, u32), String> {
    let (w, h) = s.split_once('x').ok_or("expected WIDTHxHEIGHT")?;
    let w: u32 = w.parse().map_err(|_| "bad width")?;
    let h: u32 = h.parse().map_err(|_| "bad height")?;
    if w == 0 || h == 0 || w > 16384 || h > 16384 {
        return Err("size must be between 1 and 16384".into());
    }
    Ok((w, h))
}

fn parse_monitor(s: &str) -> Result<asciiwall_daemon::Output, String> {
    let (index, rest) = s
        .split_once(':')
        .ok_or("expected INDEX:WIDTHxHEIGHT[@X,Y]")?;
    let (size, position) = match rest.split_once('@') {
        Some((size, at)) => {
            let at = at.split_once(',').ok_or("expected X,Y after @")?;
            let number = |s: &str| s.parse().map_err(|_| "bad position");
            (size, Some((number(at.0)?, number(at.1)?)))
        }
        None => (rest, None),
    };
    let (width, height) = parse_size(size)?;
    let index = index.parse().map_err(|_| "bad monitor index")?;
    Ok(asciiwall_daemon::Output {
        index,
        width,
        height,
        position,
    })
}

/// A screen the user picked, connected or not.
#[derive(Debug, PartialEq)]
struct Pick {
    id: String,
    name: String,
}

impl Pick {
    /// The screen that `wanted` means.
    fn find(wanted: &str, configured: &Wallpapers) -> Result<Pick> {
        match asciiwall_daemon::screens() {
            Ok(screens) => pick_screen(wanted, &screens, configured),
            // Not in a graphical session: take it literally.
            Err(_) => Ok(Pick {
                id: wanted.into(),
                name: wanted.into(),
            }),
        }
    }
}

/// A number in the list, or a name or id in any case. Screens that are
/// unplugged but configured can be picked by id.
fn pick_screen(wanted: &str, screens: &[Screen], configured: &Wallpapers) -> Result<Pick> {
    let is = |s: &str| s.to_lowercase() == wanted.to_lowercase();
    let number = wanted.parse::<usize>().ok();
    let connected = number
        .and_then(|n| screens.get(n.checked_sub(1)?))
        .or_else(|| screens.iter().find(|s| is(&s.name) || is(&s.id)))
        .map(|s| (&s.id, &s.name));
    let unplugged = || configured.screens.keys().find(|id| is(id));
    let found = connected.or_else(|| unplugged().map(|id| (id, id)));
    let found = found.map(|(id, name)| Pick {
        id: id.clone(),
        name: name.clone(),
    });
    found.with_context(|| {
        let list: Vec<_> = screens
            .iter()
            .enumerate()
            .map(|(i, s)| format!("\n  {}  {}", i + 1, s.name))
            .collect();
        format!("no screen {wanted:?}; connected are:{}", list.concat())
    })
}

fn print_screens(screens: &[Screen], wallpapers: &Wallpapers) {
    let width = |f: fn(&Screen) -> usize| screens.iter().map(f).max().unwrap_or(0);
    let name_width = width(|s| s.name.chars().count());
    for (i, s) in screens.iter().enumerate() {
        let file = wallpapers.on(Some(&s.id));
        println!(
            "{}  {:name_width$}  {:>9}  {}",
            i + 1,
            s.name,
            format!("{}x{}", s.width, s.height),
            file.map_or("nothing".into(), |f| f.display().to_string())
        );
    }
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Convert {
            input,
            output,
            cols,
            convert,
        } => {
            let output = output.unwrap_or_else(|| {
                PathBuf::from(input.file_name().unwrap_or_default()).with_extension("asc")
            });
            convert_file(&input, &output, &convert.options(cols))?;
        }
        Command::Set {
            input,
            screen,
            cols,
            convert,
        } => {
            // Before a conversion that may take a while.
            let mut config = Config::load()?;
            let screen = screen
                .map(|s| Pick::find(&s, &config.wallpapers))
                .transpose()?;
            let file = to_asc(&input, &convert.options(cols))?;
            let id = screen.as_ref().map(|s| s.id.as_str());
            config.wallpapers.set(id, Some(file.clone()));
            config.save()?;
            match &screen {
                Some(s) => println!("wallpaper of {} set to {}", s.name, file.display()),
                None => println!("wallpaper set to {}", file.display()),
            }
            if screen.is_none() && !config.playlist.is_empty() {
                println!("note: the playlist still decides what every screen shows;");
                println!("      `asciiwall playlist clear` stops it");
            }
        }
        Command::Unset { screen } => {
            let mut config = Config::load()?;
            let screen = screen
                .map(|s| Pick::find(&s, &config.wallpapers))
                .transpose()?;
            let id = screen.as_ref().map(|s| s.id.as_str());
            config.wallpapers.set(id, None);
            config.save()?;
            match screen {
                Some(s) => println!("wallpaper of {} removed", s.name),
                None => println!("wallpaper removed"),
            }
        }
        Command::Screens => {
            print_screens(&asciiwall_daemon::screens()?, &Config::load()?.showing())
        }
        Command::Style { style, reset } => {
            let mut config = Config::load()?;
            config.style = if reset {
                StyleConfig::default()
            } else {
                style.apply(config.style)
            };
            config.save()?;
            print_style(config.style.resolve());
        }
        Command::AutoPause { covered, battery } => {
            let mut config = Config::load()?;
            if covered.is_some() || battery.is_some() {
                config.pause.covered = covered.or(config.pause.covered);
                if battery.is_some() {
                    config.pause.set_battery(battery);
                }
                config.save()?;
            }
            let p = config.pause.resolve();
            let on = |b: bool| if b { "on" } else { "off" };
            println!("pause when covered: {}", on(p.covered));
            let battery = match p.battery {
                OnBattery::Pause => "on".into(),
                OnBattery::Slow(fps) => format!("no, but at most {fps} fps"),
                OnBattery::Play => "off".into(),
            };
            println!("pause on battery:   {battery}");
        }
        Command::MaxFps { limit } => {
            let mut config = Config::load()?;
            if let Some(FpsLimit(limit)) = limit {
                config.max_fps = limit;
                config.save()?;
            }
            match config.max_fps {
                Some(fps) => println!("max fps: {fps}"),
                None => println!("max fps: off"),
            }
        }
        Command::Play { file, once, fps } => {
            let opts = asciiwall_term::PlayOptions {
                looping: !once,
                fps,
            };
            asciiwall_term::play(&file, &opts)?;
        }
        Command::Preview { file, fps, style } => {
            asciiwall_daemon::run(asciiwall_daemon::Options {
                wallpapers: Wallpapers::everywhere(file),
                mode: asciiwall_daemon::Mode::Preview,
                fps,
                max_fps: None,
                style: style.resolve()?,
                watch: None,
                pause: Pause::NEVER,
                playlist: Default::default(),
            })?;
        }
        Command::Playlist { action } => playlist(action.unwrap_or(PlaylistAction::Show))?,
        Command::Snapshot {
            file,
            output,
            size: (w, h),
            at,
            pointer,
            style,
        } => {
            let live = asciiwall_daemon::Live {
                time: at,
                mouse: pointer,
                ..Default::default()
            };
            let rgba = asciiwall_daemon::snapshot(&file, w, h, style.resolve()?, live)?;
            let png = output
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("png"));
            if png {
                lockscreen::write_png(&output, w, h, &rgba)?;
            } else {
                write_ppm(&output, w, h, &rgba)?;
            }
            println!("wrote {} ({w}x{h})", output.display());
        }
        Command::Info { file } => print_info(&file)?,
        Command::Daemon { monitors, file } => {
            let standalone = monitors.is_empty();
            let mut config = Config::load()?;
            if let Some(file) = file {
                config.wallpapers = Wallpapers::everywhere(file);
                config.playlist = Default::default();
            }
            asciiwall_daemon::drop_unreadable_playlist(&mut config.playlist);
            // The daemon follows the playlist from here; this tells whether
            // there is anything to show, and what the lock screen shows.
            config.wallpapers = config.showing();
            if config.wallpapers.files().next().is_none() {
                if !standalone {
                    // Exit 0: the GNOME extension treats this as "nothing to show".
                    eprintln!("asciiwall: no wallpaper set (use `asciiwall set <file>`)");
                    return Ok(());
                }
                // Nothing runs us again later, so wait for `asciiwall set`.
                eprintln!("asciiwall: no wallpaper set yet; waiting for `asciiwall set <file>`");
                config = wait_for_wallpaper()?;
            }
            let style = config.style.resolve();
            let mode = if standalone {
                asciiwall_daemon::Mode::Desktop
            } else {
                // GNOME: the lock screen shows the background picture, not us.
                let size = monitors.iter().map(|m| (m.width, m.height)).max();
                let file = config.wallpapers.files().next().map(PathBuf::from);
                if config.lock_screen.unwrap_or(true)
                    && let (Some(size), Some(file)) = (size, file)
                {
                    let playlist = config.playlist.clone();
                    std::thread::spawn(move || lockscreen::follow(file, &playlist, style, size));
                }
                asciiwall_daemon::Mode::Windows(monitors)
            };
            asciiwall_daemon::run(asciiwall_daemon::Options {
                wallpapers: config.wallpapers,
                mode,
                fps: config.fps,
                max_fps: config.max_fps,
                style,
                watch: standalone.then(config::config_path).transpose()?,
                pause: config.pause.resolve(),
                playlist: config.playlist,
            })?;
        }
        Command::Install => install::install()?,
        Command::Uninstall { purge } => install::uninstall(purge)?,
        Command::Update { check, beta, force } => install::update(check, beta, force)?,
        Command::Gnome {
            action: GnomeAction::Install,
        } => {
            gnome::install(&std::env::current_exe()?.canonicalize()?)?;
            if Config::load()?.wallpapers.files().next().is_none() {
                println!("\nnext: asciiwall set <image, video or .asc file>");
            }
        }
        Command::Gnome {
            action: GnomeAction::Uninstall,
        } => gnome::uninstall()?,
        Command::Gnome {
            action: GnomeAction::LockScreen { enabled },
        } => {
            let mut config = Config::load()?;
            if let Some(on) = enabled {
                config.lock_screen = Some(on);
                config.save()?;
            }
            if config.lock_screen.unwrap_or(true) {
                println!("lock screen: shows the wallpaper");
            } else {
                println!("lock screen: left alone (pick a picture in Settings > Appearance)");
            }
        }
    }
    Ok(())
}

/// Polls the config file until it names a wallpaper.
fn wait_for_wallpaper() -> Result<Config> {
    loop {
        std::thread::sleep(std::time::Duration::from_secs(2));
        let config = Config::load()?;
        if config.wallpapers.files().next().is_some() {
            return Ok(config);
        }
    }
}

fn is_asc(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("asc"))
}

fn convert_file(input: &Path, output: &Path, opts: &Options) -> Result<Header> {
    let started = Instant::now();
    let header = asciiwall_convert::convert(input, output, opts, |n| {
        if n % 10 == 0 {
            eprint!("\rconverting… {n} frames");
            let _ = std::io::stderr().flush();
        }
    })?;
    let size = std::fs::metadata(output)?.len();
    eprintln!(
        "\r{} → {}  {}x{}, {} frame(s) @ {:.2} fps, {} in {:.1}s",
        input.display(),
        output.display(),
        header.cols,
        header.rows,
        header.frame_count,
        header.fps(),
        human_size(size),
        started.elapsed().as_secs_f64(),
    );
    Ok(header)
}

/// `input` as an .asc file: itself, or converted into the data directory.
fn to_asc(input: &Path, options: &Options) -> Result<PathBuf> {
    let file = if is_asc(input) {
        input
            .canonicalize()
            .with_context(|| format!("{} not found", input.display()))?
    } else {
        let dir = config::data_dir()?;
        std::fs::create_dir_all(&dir)?;
        let name = input.file_stem().context("input has no file name")?;
        let output = dir.join(name).with_extension("asc");
        convert_file(input, &output, options)?;
        // Only the desktop app's "Convert again" misses it.
        let _ = asciiwall_convert::sources::remember(&output, input, options);
        output
    };
    Reader::open(&file)?;
    Ok(file)
}

fn playlist(action: PlaylistAction) -> Result<()> {
    let mut config = Config::load()?;
    let list = &mut config.playlist;
    match action {
        PlaylistAction::Show => {
            if list.is_empty() {
                println!("the playlist is empty (add files with `asciiwall playlist add`)");
                return Ok(());
            }
            let minutes = list.every.unwrap_or(config::Playlist::DEFAULT_MINUTES);
            let order = if list.shuffle.unwrap_or(false) {
                "random order"
            } else {
                "in order"
            };
            println!("every {minutes} min, {order}:");
            let on = list.at(config::unix_now()).map(|(f, _)| f.to_path_buf());
            for (i, f) in list.files.iter().enumerate() {
                let mark = if on.as_deref() == Some(f) { "*" } else { " " };
                println!("{mark} {}. {}", i + 1, f.display());
            }
            return Ok(());
        }
        PlaylistAction::Add {
            inputs,
            cols,
            convert,
        } => {
            for input in inputs {
                let file = to_asc(&input, &convert.clone().options(cols))?;
                if list.files.contains(&file) {
                    println!("already in the playlist: {}", file.display());
                } else {
                    println!("added {}", file.display());
                    list.files.push(file);
                }
            }
        }
        PlaylistAction::Remove { file } => {
            let index = match file.parse::<usize>() {
                Ok(n) if (1..=list.files.len()).contains(&n) => Some(n - 1),
                _ => list.files.iter().position(|f| {
                    f.as_os_str() == file.as_str()
                        || f.file_stem().is_some_and(|s| s == file.as_str())
                        || f.file_name().is_some_and(|s| s == file.as_str())
                }),
            };
            let index = index.with_context(|| format!("{file} is not in the playlist"))?;
            println!("removed {}", list.files.remove(index).display());
        }
        PlaylistAction::Clear => {
            list.files.clear();
            println!("playlist cleared");
        }
        PlaylistAction::Every { minutes } => {
            anyhow::ensure!(
                minutes.is_finite() && minutes >= 0.2,
                "give at least 0.2 minutes"
            );
            list.every = Some(minutes);
            println!("each wallpaper stays {minutes} min");
        }
        PlaylistAction::Shuffle { on } => {
            list.shuffle = Some(on);
            println!("shuffle {}", if on { "on" } else { "off" });
        }
    }
    config.save()
}

fn print_style(s: Style) {
    let off = |v: f32, unit: &str| {
        if v > 0.0 {
            format!("{v:.2}{unit}")
        } else {
            "off".to_string()
        }
    };
    println!("background: {:.2}", s.background);
    println!("fade:       {:.2}", s.fade);
    if s.bold_above > 1.0 {
        println!("bold:       never");
    } else {
        println!("bold above: {:.2}", s.bold_above);
    }
    println!("flicker:    {}", off(s.flicker, ""));
    println!("ripple:     {}", off(s.ripple, ""));
    println!("glitch:     {}", off(s.glitch, ""));
    println!("reveal:     {}", off(s.reveal, " s"));
    println!("mouse:      {}", off(s.mouse, " cells"));
    println!("rain:       {}", off(s.rain, ""));
    println!("audio:      {}", off(s.audio, ""));
    println!("clock:      {}", off(s.clock, " of the height"));
}

fn print_info(file: &Path) -> Result<()> {
    let reader = Reader::open(file)?;
    let h = reader.header();
    let size = std::fs::metadata(file)?.len();
    println!("file:     {}", file.display());
    println!("grid:     {} x {} cells", h.cols, h.rows);
    println!("frames:   {}", h.frame_count);
    println!("fps:      {:.3}", h.fps());
    println!("duration: {:.2}s", h.frame_count as f64 / h.fps());
    println!("charset:  {:?}", h.charset);
    println!(
        "size:     {} ({} per frame)",
        human_size(size),
        human_size(size / h.frame_count.max(1) as u64)
    );
    Ok(())
}

fn write_ppm(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<()> {
    let mut out = format!("P6\n{width} {height}\n255\n").into_bytes();
    out.extend(
        rgba.as_chunks::<4>()
            .0
            .iter()
            .flat_map(|&[r, g, b, _]| [r, g, b]),
    );
    std::fs::write(path, out).with_context(|| format!("writing {}", path.display()))
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut v = bytes as f64;
    let mut unit = 0;
    while v >= 1024.0 && unit < UNITS.len() - 1 {
        v /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", UNITS[unit])
    }
}

/// `None` = no limit.
#[derive(Clone, Copy, Debug, PartialEq)]
struct FpsLimit(Option<u16>);

fn parse_max_fps(s: &str) -> Result<FpsLimit, String> {
    match s.to_lowercase().as_str() {
        "off" | "none" => Ok(FpsLimit(None)),
        s => match s.parse() {
            Ok(fps) if fps > 0 => Ok(FpsLimit(Some(fps))),
            _ => Err("expected a whole number from 1, or \"off\"".into()),
        },
    }
}

fn parse_battery(s: &str) -> Result<OnBattery, String> {
    match s.to_lowercase().as_str() {
        // "1" and "0" have always meant on and off here.
        "on" | "yes" | "y" | "true" | "t" | "1" => Ok(OnBattery::Pause),
        "off" | "no" | "n" | "false" | "f" | "0" => Ok(OnBattery::Play),
        "slow" => Ok(OnBattery::Slow(OnBattery::SLOW_FPS)),
        s => s
            .parse()
            .map(OnBattery::Slow)
            .map_err(|_| "expected on, off, slow or a number of frames per second".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_frame_rate_limits() {
        assert_eq!(parse_max_fps("20"), Ok(FpsLimit(Some(20))));
        assert_eq!(parse_max_fps("Off"), Ok(FpsLimit(None)));
        assert!(parse_max_fps("0").is_err() && parse_max_fps("fast").is_err());
        assert_eq!(parse_battery("on"), Ok(OnBattery::Pause));
        assert_eq!(parse_battery("0"), Ok(OnBattery::Play));
        assert_eq!(parse_battery("slow"), Ok(OnBattery::Slow(10)));
        assert_eq!(parse_battery("15"), Ok(OnBattery::Slow(15)));
        assert!(parse_battery("-3").is_err());
    }

    #[test]
    fn parses_monitors() {
        let m = parse_monitor("1:2560x1440").unwrap();
        assert_eq!((m.index, m.width, m.height), (1, 2560, 1440));
        assert_eq!(m.position, None);
        let m = parse_monitor("0:1080x1920@-1080,-240").unwrap();
        assert_eq!((m.width, m.position), (1080, Some((-1080, -240))));
        assert!(parse_monitor("0:1080x1920@7").is_err());
        assert!(parse_monitor("1x2").is_err());
        assert!(parse_size("0x10").is_err());
    }

    #[test]
    fn screens_are_found_by_number_and_name() {
        let screen = |id: &str, name: &str| Screen {
            id: id.into(),
            name: name.into(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        };
        let screens = [screen("AA-11", "LG (2)"), screen("DP-1", "DP-1")];
        let mut configured = Wallpapers::default();
        configured.set(Some("Projector"), Some("/a.asc".into()));
        let pick = |s: &str| pick_screen(s, &screens, &configured);
        assert_eq!(pick("2").unwrap().id, "DP-1");
        assert_eq!(pick("lg (2)").unwrap().id, "AA-11");
        assert_eq!(pick("aa-11").unwrap().name, "LG (2)");
        assert_eq!(pick("projector").unwrap().id, "Projector");
        for wrong in ["0", "3", "LG"] {
            let e = pick(wrong).unwrap_err().to_string();
            assert!(e.contains("2  DP-1"), "{e}");
        }
    }
}
