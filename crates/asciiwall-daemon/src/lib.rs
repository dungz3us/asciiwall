//! The wallpaper renderer: one surface per monitor, drawn on the GPU.
//!
//! Every wallpaper file in use has one `scene` (its clock and its cells on the
//! GPU), shared by the screens that show it. Two windowing backends share one
//! [`Gpu`] and the scenes:
//!
//! - **windowed** (winit): the preview window; GNOME, where the asciiwall
//!   Shell extension launches the daemon with `--monitor` flags, recognizes
//!   its windows by title (`asciiwall@<n>`, `n` = GNOME monitor index) and
//!   pins them to the desktop background; and macOS, where the daemon opens
//!   one window per screen and pins it to the desktop itself (`macos`).
//! - **layer** (Linux): compositors with the wlr layer-shell protocol (Sway,
//!   Hyprland, KDE Plasma, ...). The daemon puts one background-layer surface
//!   on every output itself and restarts when the config file changes.

pub mod atlas;
mod audio;
mod clock;
#[cfg(target_os = "linux")]
mod layer;
#[cfg(target_os = "macos")]
mod macos;
pub mod offscreen;
mod pause;
pub mod player;
pub mod render;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod restart;
mod scene;
mod windowed;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use asciiwall_core::Reader;

pub use asciiwall_config::{Pause, Playlist, Style, Wallpapers};
pub use render::{Gpu, Grid, Layout, Live, View};

/// GPU setups to try, in order.
#[derive(Clone, Copy)]
enum Attempt {
    /// Native API with discrete-GPU and software Vulkan drivers hidden from
    /// the Vulkan loader: a wallpaper should run on the integrated GPU, and
    /// loading the NVIDIA and LLVM-based drivers costs ~40 MB and can wake
    /// a sleeping discrete GPU.
    IntegratedOnly,
    /// Native API, every driver.
    Native,
    /// OpenGL, when the native API is unavailable.
    OpenGl,
}

const ATTEMPTS: [Attempt; 3] = [Attempt::IntegratedOnly, Attempt::Native, Attempt::OpenGl];
const VK_DISABLE: &str = "VK_LOADER_DRIVERS_DISABLE";

impl Attempt {
    /// Prepares the environment and returns the backends to enable, or
    /// `None` to skip this attempt.
    fn prepare(self) -> Option<wgpu::Backends> {
        match self {
            Attempt::IntegratedOnly => {
                let user_chose = [
                    "VK_LOADER_DRIVERS_SELECT",
                    VK_DISABLE,
                    "VK_DRIVER_FILES",
                    "VK_ICD_FILENAMES",
                ]
                .iter()
                .any(|v| std::env::var_os(v).is_some());
                if user_chose || !cfg!(target_os = "linux") {
                    return None;
                }
                // SAFETY: called during startup on the main thread, before
                // wgpu or any other code that reads the environment runs.
                unsafe { std::env::set_var(VK_DISABLE, "*nvidia*,*lvp*") };
                Some(wgpu::Backends::VULKAN)
            }
            Attempt::Native => {
                if cfg!(target_os = "linux")
                    && std::env::var_os(VK_DISABLE).is_some_and(|v| v == "*nvidia*,*lvp*")
                {
                    // SAFETY: as above; undoes our own setting.
                    unsafe { std::env::remove_var(VK_DISABLE) };
                }
                Some(wgpu::Backends::PRIMARY)
            }
            Attempt::OpenGl => Some(wgpu::Backends::GL),
        }
    }
}

/// Prefix of wallpaper window titles; the GNOME extension matches on it.
pub const TITLE_PREFIX: &str = "asciiwall@";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Output {
    /// Monitor index in the compositor's own numbering.
    pub index: u32,
    /// Logical size, used as the initial window size.
    pub width: u32,
    pub height: u32,
    /// Logical position, which tells which screen this is.
    pub position: Option<(i32, i32)>,
}

/// A connected screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Screen {
    /// What [`Wallpapers`] calls it: the display's UUID on macOS, which tells
    /// even two monitors of the same model apart, and the connector (`DP-1`)
    /// on Linux.
    pub id: String,
    /// What people call it.
    pub name: String,
    /// Logical position (y downwards) and size.
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// The connected screens, the way the desktop arranges them. On macOS only
/// the main thread can ask.
pub fn screens() -> Result<Vec<Screen>> {
    #[cfg(target_os = "linux")]
    return layer::screens();
    #[cfg(target_os = "macos")]
    return macos::screens();
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    anyhow::bail!("wallpapers are only supported on Linux and macOS")
}

#[derive(Clone, Debug)]
pub enum Mode {
    /// One decorated window; q or Esc closes it.
    Preview,
    /// One borderless window per output, placed by the desktop (GNOME).
    Windows(Vec<Output>),
    /// The background of every output, placed by the daemon itself: wlr
    /// layer-shell surfaces on Linux, desktop-level windows on macOS.
    Desktop,
}

#[derive(Clone, Debug)]
pub struct Options {
    /// The preview shows the default one.
    pub wallpapers: Wallpapers,
    pub mode: Mode,
    /// Override the files' frame rate.
    pub fps: Option<f64>,
    /// Redraw at most this often; videos skip frames.
    pub max_fps: Option<u16>,
    pub style: Style,
    /// Restart the process when this file changes (desktop mode only).
    pub watch: Option<PathBuf>,
    /// When to stop animating by itself.
    pub pause: Pause,
    /// Files the default wallpaper takes turns with (not in the preview).
    pub playlist: Playlist,
}

/// Drops (with a warning) playlist files that cannot be played. Callers that
/// work out what the playlist shows must do this first, to agree with `run`.
pub fn drop_unreadable_playlist(list: &mut Playlist) {
    list.files.retain(|f| match Reader::open(f) {
        Ok(_) => true,
        Err(e) => {
            eprintln!("asciiwall: skipping {} in the playlist: {e:#}", f.display());
            false
        }
    });
}

/// Runs until the windows are closed (preview) or the process is killed.
pub fn run(mut opts: Options) -> Result<()> {
    drop_unreadable_playlist(&mut opts.playlist);
    drop_unreadable(&mut opts.wallpapers)?;
    match opts.mode {
        #[cfg(target_os = "linux")]
        Mode::Desktop => layer::run(opts),
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        Mode::Desktop => anyhow::bail!("wallpapers are only supported on Linux and macOS"),
        _ => windowed::run(opts),
    }
}

/// Forgets the files that cannot be opened, so that one bad file does not take
/// the other screens' wallpapers with it. Fails when none is left.
fn drop_unreadable(wallpapers: &mut Wallpapers) -> Result<()> {
    let mut failed = None;
    let mut unreadable = |file: &Path| {
        let e = Reader::open(file).err()?;
        let e = e.context(format!("opening {}", file.display()));
        eprintln!("asciiwall: {e:#}");
        failed = Some(e);
        Some(())
    };
    if let Some(file) = &wallpapers.default
        && unreadable(file).is_some()
    {
        wallpapers.default = None;
    }
    for file in wallpapers.screens.values_mut() {
        if !file.as_os_str().is_empty() && unreadable(file).is_some() {
            *file = PathBuf::new();
        }
    }
    match failed {
        Some(e) if wallpapers.files().next().is_none() => Err(e),
        _ => Ok(()),
    }
}

/// Whether the session's compositor offers wlr layer-shell.
pub fn layer_shell_available() -> bool {
    #[cfg(target_os = "linux")]
    return layer::available();
    #[cfg(not(target_os = "linux"))]
    false
}

/// Tries every [`Attempt`] in order. `make` creates an instance and the
/// surfaces to present to for the given backends.
pub(crate) fn create_gpu(
    style: Style,
    mut make: impl FnMut(wgpu::Backends) -> Result<(wgpu::Instance, Vec<wgpu::Surface<'static>>)>,
) -> Result<(wgpu::Instance, Gpu, Vec<wgpu::Surface<'static>>)> {
    let mut last_err = None;
    for backends in ATTEMPTS.iter().filter_map(|a| a.prepare()) {
        let (instance, surfaces) = make(backends)?;
        match Gpu::new(&instance, surfaces.first()) {
            Ok(mut gpu) => {
                gpu.style = style;
                return Ok((instance, gpu, surfaces));
            }
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("no GPU backend")))
}

/// Configures `surface` for presenting at `width` x `height`.
pub(crate) fn configure_surface(
    gpu: &Gpu,
    surface: &wgpu::Surface<'_>,
    width: u32,
    height: u32,
) -> Result<wgpu::SurfaceConfiguration> {
    let mut config = surface
        .get_default_config(&gpu.adapter, width.max(1), height.max(1))
        .context("surface not supported")?;
    let caps = surface.get_capabilities(&gpu.adapter);
    // Colors in .asc files are already sRGB-encoded: write them as-is.
    if let Some(f) = caps.formats.iter().find(|f| f.remove_srgb_suffix() == **f) {
        config.format = *f;
    }
    config.present_mode = wgpu::PresentMode::Fifo;
    config.desired_maximum_frame_latency = 1;
    surface.configure(&gpu.device, &config);
    Ok(config)
}

/// Draws `view` to `surface`. Returns false when the surface needs
/// reconfiguring first (it was lost or outdated).
pub(crate) fn present(
    gpu: &mut Gpu,
    surface: &wgpu::Surface<'_>,
    config: &wgpu::SurfaceConfiguration,
    view: &View,
    live: Live,
    pre_present: impl FnOnce(),
) -> bool {
    let (texture, suboptimal) = match surface.get_current_texture() {
        wgpu::CurrentSurfaceTexture::Success(t) => (t, false),
        wgpu::CurrentSurfaceTexture::Suboptimal(t) => (t, true),
        wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
            surface.configure(&gpu.device, config);
            return false;
        }
        _ => return true, // timeout / occluded: the next frame tries again
    };
    let target = texture.texture.create_view(&Default::default());
    gpu.draw(view, &target, config.format, live);
    pre_present();
    gpu.queue.present(texture);
    if suboptimal {
        surface.configure(&gpu.device, config);
    }
    true
}

/// Renders `file` off-screen as RGBA, no display needed: the frame and the
/// effects as they are `live.time` seconds after the wallpaper starts.
pub fn snapshot(file: &Path, width: u32, height: u32, style: Style, live: Live) -> Result<Vec<u8>> {
    let at = live.time.max(0.0);
    let mut reader = Reader::open(file)?;
    let header = reader.header().clone();
    let (_instance, mut gpu, _) = create_gpu(style, |backends| {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        Ok((instance, Vec::new()))
    })?;
    let index = (at as f64 * header.fps()) as u64 % header.frame_count.max(1) as u64;
    for _ in 0..=index {
        reader.next_frame()?.context("file has no frames")?;
    }
    let grid = Grid::new(&gpu, &header);
    gpu.upload(&grid, reader.frame());
    gpu.snapshot(&grid, width, height, Live { time: at, ..live })
}
