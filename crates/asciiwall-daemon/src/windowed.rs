//! winit backend: the preview window, and per-monitor windows that the GNOME
//! extension pins to the desktop.

use std::sync::Arc;
use std::time::Instant;

use anyhow::Result;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, KeyEvent, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

use crate::player::Player;
use crate::{Gpu, Live, Mode, Options, TITLE_PREFIX, View};

pub fn run(opts: Options) -> Result<()> {
    let player = Player::open(&opts.file, opts.fps, opts.style)?;
    let event_loop = EventLoop::<bool>::with_user_event()
        .build()
        .map_err(|e| anyhow::anyhow!("cannot connect to the display server: {e}"))?;
    if !matches!(opts.mode, Mode::Preview) {
        let proxy = event_loop.create_proxy();
        crate::pause::watch(opts.pause, move |paused| {
            let _ = proxy.send_event(paused);
        })?;
    }
    let mut app = App {
        opts,
        player,
        gpu: None,
        windows: Vec::new(),
        error: None,
    };
    event_loop.run_app(&mut app)?;
    app.error.map_or(Ok(()), Err)
}

struct Win {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    view: View,
    /// Pointer position in physical pixels, while it is over this window.
    mouse: Option<(f32, f32)>,
}

struct App {
    opts: Options,
    player: Player,
    gpu: Option<Gpu>,
    windows: Vec<Win>,
    error: Option<anyhow::Error>,
}

impl App {
    fn preview(&self) -> bool {
        matches!(self.opts.mode, Mode::Preview)
    }

    fn init(&mut self, el: &ActiveEventLoop) -> Result<()> {
        let specs: Vec<(String, u32, u32, bool)> = match &self.opts.mode {
            Mode::Windows(outputs) if !outputs.is_empty() => outputs
                .iter()
                .map(|o| {
                    (
                        format!("{TITLE_PREFIX}{}", o.index),
                        o.width,
                        o.height,
                        false,
                    )
                })
                .collect(),
            _ => vec![("asciiwall preview".into(), 1280, 720, true)],
        };

        let mut windows = Vec::new();
        for (title, w, h, decorated) in specs {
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
            windows.push(Arc::new(el.create_window(attrs)?));
        }

        let header = self.player.header().clone();
        let (_instance, gpu, surfaces) =
            crate::create_gpu(&header, self.player.style(), |backends| {
                let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
                    backends,
                    display: Some(Box::new(el.owned_display_handle())),
                    ..wgpu::InstanceDescriptor::new_without_display_handle()
                });
                let surfaces = windows
                    .iter()
                    .map(|w| instance.create_surface(w.clone()))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok((instance, surfaces))
            })?;
        gpu.upload(self.player.begin()?);

        for (window, surface) in windows.into_iter().zip(surfaces) {
            let size = window.inner_size();
            let config = crate::configure_surface(&gpu, &surface, size.width, size.height)?;
            let view = View::new(&gpu, config.width, config.height);
            window.request_redraw();
            self.windows.push(Win {
                window,
                surface,
                config,
                view,
                mouse: None,
            });
        }
        self.gpu = Some(gpu);
        Ok(())
    }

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
        win.view = View::new(gpu, win.config.width, win.config.height);
        win.window.request_redraw();
    }

    fn redraw(&mut self, id: WindowId) {
        let live_time = self.player.time(Instant::now());
        let (Some(gpu), Some(win)) = (
            self.gpu.as_mut(),
            self.windows.iter_mut().find(|w| w.window.id() == id),
        ) else {
            return;
        };
        let live = Live {
            time: live_time,
            mouse: win.mouse,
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
        if self.player.style().mouse <= 0.0 {
            return;
        }
        let idle = self.player.next_due(Instant::now()).is_none();
        if let Some(win) = self.win(id) {
            win.mouse = pos;
            if idle {
                win.window.request_redraw();
            }
        }
    }

    fn fail(&mut self, el: &ActiveEventLoop, e: anyhow::Error) {
        self.error = Some(e);
        el.exit();
    }
}

impl ApplicationHandler<bool> for App {
    /// Auto-pause changed. Paused windows keep their last frame.
    fn user_event(&mut self, _el: &ActiveEventLoop, paused: bool) {
        self.player.set_paused(paused, Instant::now());
        if !paused {
            for w in &self.windows {
                w.window.request_redraw();
            }
        }
    }

    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.gpu.is_none()
            && let Err(e) = self.init(el)
        {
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
        let Some(gpu) = self.gpu.as_ref() else {
            el.set_control_flow(ControlFlow::Wait);
            return;
        };
        let now = Instant::now();
        let Some(due) = self.player.next_due(now) else {
            el.set_control_flow(ControlFlow::Wait);
            return;
        };
        if now >= due {
            match self.player.advance(now) {
                Ok(Some(frame)) => gpu.upload(frame),
                Ok(None) => {}
                Err(e) => return self.fail(el, e),
            }
            for w in &self.windows {
                w.window.request_redraw();
            }
        }
        match self.player.next_due(now) {
            Some(due) => el.set_control_flow(ControlFlow::WaitUntil(due)),
            None => el.set_control_flow(ControlFlow::Wait),
        }
    }
}
