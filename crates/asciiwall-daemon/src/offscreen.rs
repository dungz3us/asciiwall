//! Animated off-screen rendering, for front-ends that show a live preview
//! (the GUI): the same pipeline and clocks as the wallpaper, read back as
//! RGBA frames.

use std::path::Path;
use std::time::Instant;

use anyhow::Result;

use crate::player::Player;
use crate::{Gpu, Grid, Live, Style, View};

pub struct Offscreen {
    target: Option<Target>,
    grid: Grid,
    gpu: Gpu,
    _instance: wgpu::Instance,
    player: Player,
    pixels: Vec<u8>,
}

/// Size-dependent resources, reused while the size and style stay the same.
struct Target {
    width: u32,
    height: u32,
    view: View,
    texture: wgpu::Texture,
    texture_view: wgpu::TextureView,
    buffer: wgpu::Buffer,
    row: u32,
}

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

impl Offscreen {
    /// Opens `file` and starts playing it (the reveal starts now).
    pub fn open(file: &Path, style: Style) -> Result<Self> {
        let mut player = Player::open(file, None, style)?;
        let (instance, gpu, _) = crate::create_gpu(player.style(), |backends| {
            let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
                backends,
                ..wgpu::InstanceDescriptor::new_without_display_handle()
            });
            Ok((instance, Vec::new()))
        })?;
        let grid = Grid::new(&gpu, player.header());
        gpu.upload(&grid, player.begin()?);
        Ok(Offscreen {
            target: None,
            grid,
            gpu,
            _instance: instance,
            player,
            pixels: Vec::new(),
        })
    }

    pub fn style(&self) -> Style {
        self.player.style()
    }

    pub fn set_style(&mut self, style: Style) {
        let style = style.clamped();
        if style != self.player.style() {
            self.player.set_style(style);
            self.gpu.style = style;
            self.target = None; // the style lives in the view's uniforms
        }
    }

    /// Limits how often the picture changes, like `Options::max_fps`.
    pub fn set_max_fps(&mut self, fps: Option<u16>) {
        self.player.set_max_fps(fps, Instant::now());
    }

    /// The size of the picture in characters.
    pub fn cells(&self) -> (u16, u16) {
        let h = self.player.header();
        (h.cols, h.rows)
    }

    /// Replays the effects from the start (e.g. the reveal).
    pub fn restart_effects(&mut self) {
        self.player.restart_effects(Instant::now());
    }

    /// When the picture changes next, or `None` if it is still.
    pub fn next_due(&self) -> Option<Instant> {
        self.player.next_due(Instant::now())
    }

    /// Renders the current moment at `width` x `height`; `mouse` is in the
    /// same pixels. Returns tightly packed RGBA.
    pub fn render(&mut self, width: u32, height: u32, mouse: Option<(f32, f32)>) -> Result<&[u8]> {
        let (width, height) = (width.max(1), height.max(1));
        let now = Instant::now();
        if let Some(frame) = self.player.advance(now)? {
            self.gpu.upload(&self.grid, frame);
        }
        let live = Live {
            time: self.player.time(now),
            mouse,
            ..Default::default()
        };
        if self
            .target
            .as_ref()
            .is_none_or(|t| (t.width, t.height) != (width, height))
        {
            self.target = Some(self.make_target(width, height));
        }
        let t = self.target.as_ref().expect("just made");
        self.gpu.draw(&t.view, &t.texture_view, FORMAT, live);

        let mut encoder = self.gpu.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            t.texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &t.buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(t.row),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        self.gpu.queue.submit([encoder.finish()]);
        t.buffer
            .map_async(wgpu::MapMode::Read, .., |r| r.expect("map preview buffer"));
        self.gpu.device.poll(wgpu::PollType::wait_indefinitely())?;
        {
            let data = t.buffer.get_mapped_range(..)?;
            self.pixels.clear();
            for y in 0..height {
                let start = (y * t.row) as usize;
                self.pixels
                    .extend_from_slice(&data[start..start + (width * 4) as usize]);
            }
        }
        t.buffer.unmap();
        Ok(&self.pixels)
    }

    fn make_target(&self, width: u32, height: u32) -> Target {
        let device = &self.gpu.device;
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("preview"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let row = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("preview"),
            size: (row * height) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        Target {
            width,
            height,
            view: View::new(&self.gpu, &self.grid, width, height),
            texture_view: texture.create_view(&Default::default()),
            texture,
            buffer,
            row,
        }
    }
}
