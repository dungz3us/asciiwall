//! wlr layer-shell backend, for compositors that offer it (Sway, Hyprland,
//! KDE Plasma, river, labwc, ...): one background-layer surface per output,
//! created and sized by the daemon itself. Outputs that come and go are
//! followed. When the watched config file changes, the process re-executes
//! itself so the new settings take effect.

use std::ffi::c_void;
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::ptr::NonNull;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, anyhow};
use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, RawDisplayHandle, RawWindowHandle,
    WaylandDisplayHandle, WaylandWindowHandle,
};
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::EventLoop;
use smithay_client_toolkit::reexports::calloop::channel::{self, Event as ChannelEvent};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::pointer::{PointerEvent, PointerEventKind, PointerHandler};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
    LayerSurfaceConfigure,
};
use smithay_client_toolkit::{
    delegate_compositor, delegate_layer, delegate_output, delegate_pointer, delegate_registry,
    delegate_seat, registry_handlers,
};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_output, wl_pointer, wl_seat, wl_surface};
use wayland_client::{Connection, Proxy, QueueHandle};

use crate::player::Player;
use crate::{Gpu, Live, Options, View};

const LAYER_SHELL: &str = "zwlr_layer_shell_v1";
/// How often the config file is checked for changes.
const WATCH_INTERVAL: Duration = Duration::from_secs(2);
/// Retry delay for a surface that could not be drawn.
const RETRY: Duration = Duration::from_millis(16);

/// Whether a Wayland session with layer-shell is reachable.
pub fn available() -> bool {
    let Ok(conn) = Connection::connect_to_env() else {
        return false;
    };
    let Ok((globals, _queue)) = registry_queue_init::<Probe>(&conn) else {
        return false;
    };
    globals
        .contents()
        .with_list(|list| list.iter().any(|g| g.interface == LAYER_SHELL))
}

/// Registry-only state for [`available`].
struct Probe;

impl
    wayland_client::Dispatch<
        wayland_client::protocol::wl_registry::WlRegistry,
        wayland_client::globals::GlobalListContents,
    > for Probe
{
    fn event(
        _: &mut Self,
        _: &wayland_client::protocol::wl_registry::WlRegistry,
        _: wayland_client::protocol::wl_registry::Event,
        _: &wayland_client::globals::GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

pub fn run(opts: Options) -> Result<()> {
    let player = Player::open(&opts.file, opts.fps, opts.style)?;
    let conn = Connection::connect_to_env().context("cannot connect to the Wayland compositor")?;
    let (globals, queue) = registry_queue_init(&conn).context("reading Wayland globals")?;
    let qh = queue.handle();
    let compositor = CompositorState::bind(&globals, &qh).context("wl_compositor is missing")?;
    let layer_shell = LayerShell::bind(&globals, &qh)
        .context("this compositor does not support the wlr layer-shell protocol")?;

    let mut event_loop: EventLoop<State> = EventLoop::try_new()?;
    WaylandSource::new(conn.clone(), queue)
        .insert(event_loop.handle())
        .map_err(|e| anyhow!("watching the Wayland connection: {e}"))?;

    let (pause_tx, pause_rx) = channel::channel::<bool>();
    crate::pause::watch(opts.pause, move |paused| {
        let _ = pause_tx.send(paused);
    })?;
    event_loop
        .handle()
        .insert_source(pause_rx, |event, _, state: &mut State| {
            if let ChannelEvent::Msg(paused) = event {
                state.player.set_paused(paused, Instant::now());
                if !paused {
                    state.surfs.iter_mut().for_each(|s| s.dirty = true);
                }
            }
        })
        .map_err(|e| anyhow!("watching for pause changes: {e}"))?;

    let mut state = State {
        surfs: Vec::new(),
        gpu: None,
        instance: None,
        player,
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        seats: SeatState::new(&globals, &qh),
        compositor,
        layer_shell,
        pointer: None,
        conn,
        error: None,
    };

    let watch = opts.watch.as_deref().map(|p| (p, modified(p)));
    loop {
        let now = Instant::now();
        let mut timeout = state
            .player
            .next_due(now)
            .map(|d| d.saturating_duration_since(now));
        if watch.is_some() {
            timeout = Some(timeout.map_or(WATCH_INTERVAL, |t| t.min(WATCH_INTERVAL)));
        }
        if state.surfs.iter().any(|s| s.dirty) {
            timeout = Some(timeout.map_or(RETRY, |t| t.min(RETRY)));
        }
        event_loop
            .dispatch(timeout, &mut state)
            .context("Wayland connection failed")?;
        if let Some(e) = state.error.take() {
            return Err(e);
        }

        let now = Instant::now();
        if state.player.next_due(now).is_some_and(|due| now >= due) {
            if let Some(frame) = state.player.advance(now)?
                && let Some(gpu) = &state.gpu
            {
                gpu.upload(frame);
            }
            state.surfs.iter_mut().for_each(|s| s.dirty = true);
        }
        state.draw_dirty();

        if let Some((path, stamp)) = &watch
            && modified(path) != *stamp
        {
            return Err(restart());
        }
    }
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Replaces this process with a fresh copy of itself; returns only on failure.
fn restart() -> anyhow::Error {
    let mut args = std::env::args_os();
    // argv[0], not current_exe(): after a rebuild /proc/self/exe names the
    // deleted old binary.
    let program = args.next().unwrap_or_else(|| "asciiwall".into());
    let err = std::process::Command::new(program).args(args).exec();
    anyhow::Error::new(err).context("restarting after a config change")
}

/// The compositor connection, as wgpu wants it for GL surfaces.
#[derive(Debug)]
struct WlDisplay(NonNull<c_void>);

// SAFETY: a wl_display pointer may be used from any thread; libwayland
// locks internally. It stays valid while `State::conn` lives.
unsafe impl Send for WlDisplay {}
unsafe impl Sync for WlDisplay {}

impl HasDisplayHandle for WlDisplay {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        let raw = RawDisplayHandle::Wayland(WaylandDisplayHandle::new(self.0));
        // SAFETY: see above.
        Ok(unsafe { DisplayHandle::borrow_raw(raw) })
    }
}

/// One output's wallpaper. Field order matters: the wgpu surface must be
/// dropped before the Wayland surface under it.
struct Surf {
    target: Option<Target>,
    layer: LayerSurface,
    output: wl_output::WlOutput,
    /// Logical size from the last configure.
    size: (u32, u32),
    scale: i32,
    mouse: Option<(f32, f32)>,
    dirty: bool,
}

struct Target {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    view: View,
}

impl Surf {
    fn physical(&self) -> (u32, u32) {
        let s = self.scale.max(1) as u32;
        (self.size.0 * s, self.size.1 * s)
    }
}

/// Field order matters here too: surfaces, then the GPU, then the instance,
/// and the Wayland connection last.
struct State {
    surfs: Vec<Surf>,
    gpu: Option<Gpu>,
    instance: Option<wgpu::Instance>,
    player: Player,
    registry: RegistryState,
    outputs: OutputState,
    seats: SeatState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    pointer: Option<wl_pointer::WlPointer>,
    conn: Connection,
    error: Option<anyhow::Error>,
}

impl State {
    fn display(&self) -> Result<NonNull<c_void>> {
        NonNull::new(self.conn.backend().display_ptr() as *mut c_void)
            .context("no Wayland display pointer")
    }

    fn wgpu_surface(
        &self,
        instance: &wgpu::Instance,
        wl: &wl_surface::WlSurface,
    ) -> Result<wgpu::Surface<'static>> {
        let window = NonNull::new(wl.id().as_ptr() as *mut c_void).context("dead wl_surface")?;
        let target = wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: Some(RawDisplayHandle::Wayland(WaylandDisplayHandle::new(
                self.display()?,
            ))),
            raw_window_handle: RawWindowHandle::Wayland(WaylandWindowHandle::new(window)),
        };
        // SAFETY: the display outlives every surface (field order of
        // `State`), and each wgpu surface is dropped before its wl_surface
        // (field order of `Surf`).
        Ok(unsafe { instance.create_surface_unsafe(target)? })
    }

    /// (Re)creates the GPU target of `surfs[i]` at its current size.
    fn setup_target(&mut self, i: usize) -> Result<()> {
        let (width, height) = self.surfs[i].physical();
        let wl = self.surfs[i].layer.wl_surface().clone();
        wl.set_buffer_scale(self.surfs[i].scale.max(1));

        if self.gpu.is_none() {
            let display = self.display()?;
            let header = self.player.header().clone();
            let (instance, gpu, mut surfaces) =
                crate::create_gpu(&header, self.player.style(), |backends| {
                    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
                        backends,
                        display: Some(Box::new(WlDisplay(display))),
                        ..wgpu::InstanceDescriptor::new_without_display_handle()
                    });
                    let surface = self.wgpu_surface(&instance, &wl)?;
                    Ok((instance, vec![surface]))
                })?;
            gpu.upload(self.player.begin()?);
            let surface = surfaces.pop().expect("one surface");
            self.instance = Some(instance);
            self.gpu = Some(gpu);
            self.surfs[i].target = Some(self.target(surface, width, height)?);
        } else if let (Some(gpu), Some(t)) = (self.gpu.as_ref(), self.surfs[i].target.as_mut()) {
            t.config.width = width.max(1);
            t.config.height = height.max(1);
            t.surface.configure(&gpu.device, &t.config);
            t.view = View::new(gpu, t.config.width, t.config.height);
        } else {
            let instance = self.instance.as_ref().expect("created with the GPU");
            let surface = self.wgpu_surface(instance, &wl)?;
            self.surfs[i].target = Some(self.target(surface, width, height)?);
        }
        self.surfs[i].dirty = true;
        Ok(())
    }

    fn target(&self, surface: wgpu::Surface<'static>, width: u32, height: u32) -> Result<Target> {
        let gpu = self.gpu.as_ref().expect("GPU exists");
        let config = crate::configure_surface(gpu, &surface, width, height)?;
        let view = View::new(gpu, config.width, config.height);
        Ok(Target {
            surface,
            config,
            view,
        })
    }

    fn draw_dirty(&mut self) {
        let Some(gpu) = self.gpu.as_mut() else { return };
        let time = self.player.time(Instant::now());
        for s in self.surfs.iter_mut().filter(|s| s.dirty) {
            let Some(t) = &s.target else { continue };
            let live = Live {
                time,
                mouse: s.mouse,
            };
            s.dirty = !crate::present(gpu, &t.surface, &t.config, &t.view, live, || {});
        }
    }

    fn index_of(&self, wl: &wl_surface::WlSurface) -> Option<usize> {
        self.surfs.iter().position(|s| s.layer.wl_surface() == wl)
    }

    fn fail(&mut self, e: anyhow::Error) {
        self.error.get_or_insert(e);
    }
}

impl CompositorHandler for State {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        new_factor: i32,
    ) {
        if let Some(i) = self.index_of(surface) {
            self.surfs[i].scale = new_factor;
            if self.surfs[i].size.0 > 0
                && let Err(e) = self.setup_target(i)
            {
                self.fail(e);
            }
        }
    }

    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }

    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}

    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for State {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }

    fn new_output(&mut self, _: &Connection, qh: &QueueHandle<Self>, output: wl_output::WlOutput) {
        let scale = self
            .outputs
            .info(&output)
            .map_or(1, |info| info.scale_factor);
        let surface = self.compositor.create_surface(qh);
        let layer = self.layer_shell.create_layer_surface(
            qh,
            surface,
            Layer::Background,
            Some("asciiwall"),
            Some(&output),
        );
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.set_size(0, 0);
        // The first commit, with no buffer, asks the compositor to configure.
        layer.commit();
        self.surfs.push(Surf {
            target: None,
            layer,
            output,
            size: (0, 0),
            scale,
            mouse: None,
            dirty: false,
        });
    }

    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        // Mode changes arrive as a new layer-surface configure.
    }

    fn output_destroyed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        self.surfs.retain(|s| s.output != output);
    }
}

impl LayerShellHandler for State {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        self.surfs.retain(|s| &s.layer != layer);
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        let Some(i) = self.surfs.iter().position(|s| &s.layer == layer) else {
            return;
        };
        let (mut w, mut h) = configure.new_size;
        if w == 0 || h == 0 {
            // The compositor leaves the size to us: use the output's.
            let logical = self
                .outputs
                .info(&self.surfs[i].output)
                .and_then(|info| info.logical_size);
            (w, h) = logical.map_or((1920, 1080), |(w, h)| (w.max(1) as u32, h.max(1) as u32));
        }
        if self.surfs[i].size == (w, h) && self.surfs[i].target.is_some() {
            self.surfs[i].dirty = true;
            return;
        }
        self.surfs[i].size = (w, h);
        if let Err(e) = self.setup_target(i) {
            self.fail(e);
        }
    }
}

impl SeatHandler for State {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        // The pointer is only needed for the mouse effect.
        if capability == Capability::Pointer
            && self.pointer.is_none()
            && self.player.style().mouse > 0.0
        {
            self.pointer = self.seats.get_pointer(qh, &seat).ok();
        }
    }

    fn remove_capability(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer
            && let Some(p) = self.pointer.take()
        {
            p.release();
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl PointerHandler for State {
    fn pointer_frame(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        let idle = self.player.next_due(Instant::now()).is_none();
        for event in events {
            let Some(i) = self.index_of(&event.surface) else {
                continue;
            };
            let s = &mut self.surfs[i];
            let scale = s.scale.max(1) as f64;
            s.mouse = match event.kind {
                PointerEventKind::Leave { .. } => None,
                PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => Some((
                    (event.position.0 * scale) as f32,
                    (event.position.1 * scale) as f32,
                )),
                _ => continue,
            };
            // Animated wallpapers pick the new position up on their next frame.
            s.dirty |= idle;
        }
    }
}

impl ProvidesRegistryState for State {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

delegate_compositor!(State);
delegate_output!(State);
delegate_seat!(State);
delegate_pointer!(State);
delegate_layer!(State);
delegate_registry!(State);
