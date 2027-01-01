//! winit backend: the preview window, per-monitor windows that the GNOME
//! extension pins to the desktop, and the macOS wallpaper, whose windows and
//! periodic checks are in [`crate::macos`].

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context as _, Result};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, KeyEvent, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

#[cfg(target_os = "macos")]
use crate::macos::Desktop;
use crate::pause::Pace;
use crate::scene::{FADE_FRAME, Fade, Rotation, Scenes};
use crate::{Gpu, Live, Mode, Options, TITLE_PREFIX, View};

/// Sent to the event loop from outside of it.
enum Wake {
    /// Auto-pause changed.
    Pace(Pace),
    /// The pointer moved somewhere on the desktop.
    #[cfg(target_os = "macos")]
    Pointer,
    /// Sound started playing (the `audio` style).
    Sound,
}

pub fn run(mut opts: Options) -> Result<()> {
    let scenes = Scenes::new(opts.fps, opts.max_fps, opts.style);
    let playlist = std::mem::take(&mut opts.playlist);
    let rotation = (!playlist.is_empty() && !matches!(opts.mode, Mode::Preview))
        .then(|| Rotation::new(playlist, &mut opts.wallpapers));
    let mut builder = EventLoop::<Wake>::with_user_event();
    #[cfg(target_os = "macos")]
    if matches!(opts.mode, Mode::Desktop) {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS as _};
        // No Dock icon, no menu bar, and never take the focus.
        builder
            .with_activation_policy(ActivationPolicy::Accessory)
            .with_default_menu(false)
            .with_activate_ignoring_other_apps(false);
    }
    let event_loop = builder
        .build()
        .map_err(|e| anyhow::anyhow!("cannot connect to the display server: {e}"))?;
    if opts.style.audio > 0.0 {
        let proxy = event_loop.create_proxy();
        crate::audio::listen(move || {
            let _ = proxy.send_event(Wake::Sound);
        });
    }
    #[cfg(target_os = "macos")]
    let (mut desktop, mut pointer_watch) = (None, None);
    if !matches!(opts.mode, Mode::Preview) {
        let proxy = event_loop.create_proxy();
        let _pause = crate::pause::watch(opts.pause, move |pace| {
            let _ = proxy.send_event(Wake::Pace(pace));
        })?;
        #[cfg(target_os = "macos")]
        if matches!(opts.mode, Mode::Desktop) {
            let watch = opts.watch.as_deref().map(crate::restart::Watch::new);
            desktop = Some(Desktop::new(watch, _pause, opts.pause.covered));
            if scenes.style().mouse > 0.0 {
                let proxy = event_loop.create_proxy();
                pointer_watch = crate::macos::watch_pointer(move || {
                    let _ = proxy.send_event(Wake::Pointer);
                });
            }
        }
    }
    let mut app = App {
        opts,
        scenes,
        rotation,
        started: false,
        gpu: None,
        windows: Vec::new(),
        #[cfg(target_os = "macos")]
        desktop,
        #[cfg(target_os = "macos")]
        _pointer_watch: pointer_watch,
        error: None,
    };
    event_loop.run_app(&mut app)?;
    app.error.map_or(Ok(()), Err)
}

struct Win {
    window: Arc<Window>,
    /// The wallpaper file it shows.
    file: PathBuf,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    view: View,
    /// Pointer position in physical pixels, while it is over this window.
    mouse: Option<(f32, f32)>,
    /// Set while changing to another file.
    fade: Option<Fade>,
}

struct App {
    opts: Options,
    scenes: Scenes,
    rotation: Option<Rotation>,
    started: bool,
    gpu: Option<Gpu>,
    windows: Vec<Win>,
    /// Set in desktop mode.
    #[cfg(target_os = "macos")]
    desktop: Option<Desktop>,
    #[cfg(target_os = "macos")]
    _pointer_watch: Option<crate::macos::PointerWatch>,
    error: Option<anyhow::Error>,
}

impl App {
    fn preview(&self) -> bool {
        matches!(self.opts.mode, Mode::Preview)
    }

    /// One window for every screen that shows something, and its file.
    fn open_windows(&mut self, el: &ActiveEventLoop) -> Result<Vec<(Arc<Window>, PathBuf)>> {
        let wallpapers = &self.opts.wallpapers;
        #[cfg(target_os = "macos")]
        if let Some(desktop) = &mut self.desktop {
            return desktop.open_windows(el, wallpapers);
        }
        let specs: Vec<(String, u32, u32, bool, PathBuf)> = match &self.opts.mode {
            Mode::Windows(outputs) if !outputs.is_empty() => outputs
                .iter()
                .filter_map(|o| {
                    let file = wallpapers.on(output_name(el, o).as_deref())?;
                    let title = format!("{TITLE_PREFIX}{}", o.index);
                    Some((title, o.width, o.height, false, file.into()))
                })
                .collect(),
            _ => {
                let file = wallpapers.default.clone().context("no file to show")?;
                vec![("asciiwall preview".into(), 1280, 720, true, file)]
            }
        };

        let mut windows = Vec::new();
        for (title, w, h, decorated, file) in specs {
            #[allow(unused_mut)]
            let mut attrs = Window::default_attributes()
                .with_title(title)
                .with_inner_size(LogicalSize::new(w, h))
                .with_decorations(decorated);
            #[cfg(all(unix, not(target_os = "macos")))]
            {
                use winit::platform::wayland::WindowAttributesExtWayland as _;
                attrs = attrs.with_name("asciiwall", "asciiwall");
            }
            windows.push((Arc::new(el.create_window(attrs)?), file));
        }
        Ok(windows)
    }

    fn init(&mut self, el: &ActiveEventLoop) -> Result<()> {
        let windows = self.open_windows(el)?;
        if windows.is_empty() {
            // None of these screens has a wallpaper. macOS keeps checking
            // whether that changes; the GNOME extension starts us again.
            if matches!(self.opts.mode, Mode::Windows(_)) {
                el.exit();
            }
            return Ok(());
        }
        let (_instance, gpu, surfaces) = crate::create_gpu(self.scenes.style(), |backends| {
            let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
                backends,
                display: Some(Box::new(el.owned_display_handle())),
                ..wgpu::InstanceDescriptor::new_without_display_handle()
            });
            let surfaces = windows
                .iter()
                .map(|(w, _)| instance.create_surface(w.clone()))
                .collect::<Result<Vec<_>, _>>()?;
            Ok((instance, surfaces))
        })?;

        for ((window, file), surface) in windows.into_iter().zip(surfaces) {
            let size = window.inner_size();
            let config = crate::configure_surface(&gpu, &surface, size.width, size.height)?;
            let scene = self.scenes.open(&gpu, &file)?;
            let view = View::new(&gpu, &scene.grid, config.width, config.height);
            window.request_redraw();
            self.windows.push(Win {
                window,
                file,
                surface,
                config,
                view,
                mouse: None,
                fade: None,
            });
        }
        self.gpu = Some(gpu);
        #[cfg(target_os = "macos")]
        if self.desktop.is_some() {
            // Draw first, so the system wallpaper gives way to a picture.
            for i in 0..self.windows.len() {
                self.redraw(self.windows[i].window.id());
                crate::macos::show(&self.windows[i].window)?;
            }
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    fn win(&mut self, id: WindowId) -> Option<&mut Win> {
        self.windows.iter_mut().find(|w| w.window.id() == id)
    }

    fn resize(&mut self, id: WindowId, width: u32, height: u32) {
        let Some(gpu) = self.gpu.as_ref() else { return };
        let Some(win) = self.windows.iter_mut().find(|w| w.window.id() == id) else {
            return;
        };
        win.config.width = width.max(1);
        win.config.height = height.max(1);
        win.surface.configure(&gpu.device, &win.config);
        if let Some(scene) = self.scenes.get(&win.file) {
            win.view = View::new(gpu, &scene.grid, win.config.width, win.config.height);
        }
        win.window.request_redraw();
    }

    fn redraw(&mut self, id: WindowId) {
        let (Some(gpu), Some(win)) = (
            self.gpu.as_mut(),
            self.windows.iter_mut().find(|w| w.window.id() == id),
        ) else {
            return;
        };
        let Some(scene) = self.scenes.get(&win.file) else {
            return;
        };
        let now = Instant::now();
        let live = Live {
            time: scene.player.time(now),
            mouse: win.mouse,
            shown: win.fade.as_ref().map_or(1.0, |f| f.shown(now)),
        };
        let window = win.window.clone();
        if !crate::present(gpu, &win.surface, &win.config, &win.view, live, || {
            window.pre_present_notify()
        }) {
            window.request_redraw();
        }
    }

    /// Records the pointer; redraws right away unless a frame is coming anyway.
    fn mouse(&mut self, id: WindowId, pos: Option<(f32, f32)>) {
        if self.scenes.style().mouse <= 0.0 {
            return;
        }
        if let Some(win) = self.windows.iter_mut().find(|w| w.window.id() == id)
            && win.mouse != pos
        {
            win.mouse = pos;
            if self.scenes.idle(&win.file, Instant::now()) {
                win.window.request_redraw();
            }
        }
    }

    /// The pointer moved, on the desktop or over other applications.
    #[cfg(target_os = "macos")]
    fn pointer_moved(&mut self) -> Result<()> {
        if self.desktop.as_ref().is_some_and(Desktop::covered) {
            return Ok(());
        }
        for i in 0..self.windows.len() {
            let window = &self.windows[i].window;
            let (id, pos) = (window.id(), crate::macos::pointer(window)?);
            self.mouse(id, pos);
        }
        Ok(())
    }

    /// Desktop mode: follows the config file, the screens and what covers
    /// the wallpaper. `now` limits it to when the next check is due.
    #[cfg(target_os = "macos")]
    fn check_desktop(&mut self, now: Option<Instant>) -> Result<()> {
        let Some(desktop) = &mut self.desktop else {
            return Ok(());
        };
        if let Some(now) = now {
            if now < desktop.next_check() {
                return Ok(());
            }
            desktop.check(now)?;
        }
        desktop.update_covered(self.windows.iter().map(|w| &*w.window))
    }

    /// Follows the playlist: starts changing the windows that show the
    /// default wallpaper, and moves the changes along.
    fn rotate(&mut self, now: Instant) -> Result<()> {
        if let Some((new, Some(old))) = self.rotation.as_mut().and_then(|r| r.check(now)) {
            for w in self.windows.iter_mut().filter(|w| w.file == old) {
                w.fade = Some(Fade::new(new.clone(), now));
            }
            self.opts.wallpapers.default = Some(new);
        }
        let Some(gpu) = self.gpu.as_ref() else {
            return Ok(());
        };
        let mut swapped = false;
        for win in &mut self.windows {
            let Some(fade) = &mut win.fade else { continue };
            let to = fade.swap(now);
            if fade.done(now) {
                win.fade = None;
            }
            if let Some(to) = to {
                win.file = to;
                swapped = true;
                let scene = self.scenes.open(gpu, &win.file)?;
                win.view = View::new(gpu, &scene.grid, win.config.width, win.config.height);
            }
            win.window.request_redraw();
        }
        if swapped {
            let windows = &self.windows;
            self.scenes.retain(|f| windows.iter().any(|w| w.file == f));
        }
        Ok(())
    }

    /// When the event loop has to run next, if nothing happens before.
    fn wake_at(&self, now: Instant) -> Option<Instant> {
        let mut due = self.scenes.next_due(now);
        due = due
            .into_iter()
            .chain(self.rotation.as_ref().and_then(Rotation::due))
            .min();
        if self.windows.iter().any(|w| w.fade.is_some()) {
            due = due.into_iter().chain([now + FADE_FRAME]).min();
        }
        #[cfg(target_os = "macos")]
        if let Some(check) = self.desktop.as_ref().map(Desktop::next_check) {
            return Some(due.map_or(check, |d| d.min(check)));
        }
        due
    }

    fn fail(&mut self, el: &ActiveEventLoop, e: anyhow::Error) {
        self.error = Some(e);
        el.exit();
    }
}

/// The connector of the monitor that the GNOME extension describes.
fn output_name(el: &ActiveEventLoop, output: &crate::Output) -> Option<String> {
    let at = output.position?;
    let here = |m: &winit::monitor::MonitorHandle| {
        let p = m.position().to_logical::<i32>(m.scale_factor());
        (p.x, p.y) == at
    };
    el.available_monitors().find(here)?.name()
}

impl ApplicationHandler<Wake> for App {
    fn user_event(&mut self, _el: &ActiveEventLoop, event: Wake) {
        match event {
            // Paused windows keep their last frame.
            Wake::Pace(pace) => {
                self.scenes.set_pace(pace, Instant::now());
                if !pace.paused {
                    for w in &self.windows {
                        w.window.request_redraw();
                    }
                }
            }
            #[cfg(target_os = "macos")]
            Wake::Pointer => {
                if let Err(e) = self.pointer_moved() {
                    self.fail(_el, e);
                }
            }
            // `about_to_wait` runs next and asks for the frames.
            Wake::Sound => {}
        }
    }

    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.started {
            return;
        }
        self.started = true;
        if let Err(e) = self.init(el) {
            self.fail(el, e);
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::Resized(size) => self.resize(id, size.width, size.height),
            WindowEvent::RedrawRequested => self.redraw(id),
            WindowEvent::CursorMoved { position, .. } => {
                self.mouse(id, Some((position.x as f32, position.y as f32)))
            }
            WindowEvent::CursorLeft { .. } => self.mouse(id, None),
            #[cfg(target_os = "macos")]
            WindowEvent::Occluded(hidden) => {
                if let Err(e) = self.check_desktop(None) {
                    return self.fail(el, e);
                }
                // Frames were skipped while it was hidden.
                if let Some(win) = self.win(id)
                    && !hidden
                {
                    win.window.request_redraw();
                }
            }
            WindowEvent::KeyboardInput {
                event:
                    KeyEvent {
                        logical_key,
                        state: ElementState::Pressed,
                        ..
                    },
                ..
            } if self.preview() => {
                let quit = match &logical_key {
                    Key::Named(NamedKey::Escape) => true,
                    Key::Character(c) => c == "q",
                    _ => false,
                };
                if quit {
                    el.exit();
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        let now = Instant::now();
        if let Some(gpu) = &self.gpu {
            let redraw = |file: &std::path::Path| {
                for w in self.windows.iter().filter(|w| w.file == file) {
                    w.window.request_redraw();
                }
            };
            if let Err(e) = self.scenes.advance(gpu, now, redraw) {
                return self.fail(el, e);
            }
        }
        if let Err(e) = self.rotate(now) {
            return self.fail(el, e);
        }
        #[cfg(target_os = "macos")]
        if let Err(e) = self.check_desktop(Some(now)) {
            return self.fail(el, e);
        }
        match self.wake_at(now) {
            Some(due) => el.set_control_flow(ControlFlow::WaitUntil(due)),
            None => el.set_control_flow(ControlFlow::Wait),
        }
    }
}
