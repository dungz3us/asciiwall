//! GPU side: one shared device, one [`Grid`] per wallpaper file, one [`View`]
//! per output.

use std::borrow::Cow;
use std::collections::HashMap;

use anyhow::{Context, Result};
use asciiwall_core::{CELL_BYTES, Header};
use fontdue::Font;
use wgpu::util::DeviceExt as _;

use crate::Style;
use crate::atlas;

/// Pixel placement of the grid on an output of a given size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub cell_w: u32,
    pub cell_h: u32,
    /// Top-left of the grid; negative when the grid is cropped to cover.
    pub origin_x: i32,
    pub origin_y: i32,
}

impl Layout {
    /// Integer cell size that covers `width` x `height` with the whole grid,
    /// cells twice as tall as wide (the aspect the converter assumes),
    /// centered and cropped like a "cover" wallpaper.
    pub fn cover(cols: u16, rows: u16, width: u32, height: u32) -> Self {
        let (cols, rows) = (cols.max(1) as u32, rows.max(1) as u32);
        let cell_w = width.div_ceil(cols).max(height.div_ceil(rows * 2)).max(1);
        let cell_h = cell_w * 2;
        Layout {
            cell_w,
            cell_h,
            origin_x: (width as i32 - (cols * cell_w) as i32) / 2,
            origin_y: (height as i32 - (rows * cell_h) as i32) / 2,
        }
    }
}

/// What changes from one draw to the next.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Live {
    /// Seconds since the wallpaper started (drives the effects).
    pub time: f32,
    /// Pointer position in physical pixels, when it is over this output.
    pub mouse: Option<(f32, f32)>,
    /// How much of the picture shows, 0-1: below 1 while changing wallpapers.
    pub shown: f32,
}

impl Default for Live {
    fn default() -> Self {
        Live {
            time: 0.0,
            mouse: None,
            shown: 1.0,
        }
    }
}

/// Byte offset of the [`Live`] block (`live` and `live2`) in the uniform buffer.
const LIVE_OFFSET: u64 = 80;

pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub adapter: wgpu::Adapter,
    /// Set before creating views; existing views keep their style.
    pub style: Style,
    fonts: Vec<Font>,
    bind_layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    shader: wgpu::ShaderModule,
    pipelines: HashMap<wgpu::TextureFormat, wgpu::RenderPipeline>,
}

/// The cells of the frame that a wallpaper file is showing, one texel each.
pub struct Grid {
    cols: u16,
    rows: u16,
    glyphs: Vec<char>,
    cells: wgpu::Texture,
    cells_view: wgpu::TextureView,
}

impl Grid {
    pub fn new(gpu: &Gpu, header: &Header) -> Self {
        let cells = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("cells"),
            size: wgpu::Extent3d {
                width: header.cols as u32,
                height: header.rows as u32,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Uint,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        Grid {
            cols: header.cols,
            rows: header.rows,
            glyphs: header.glyphs(),
            cells_view: cells.create_view(&Default::default()),
            cells,
        }
    }
}

impl Gpu {
    pub fn new(instance: &wgpu::Instance, surface: Option<&wgpu::Surface<'_>>) -> Result<Self> {
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            force_fallback_adapter: false,
            compatible_surface: surface,
            apply_limit_buckets: false,
        }))
        .context("no usable GPU adapter")?;

        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("asciiwall"),
            required_limits:
                wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            ..Default::default()
        }))
        .context("could not open the GPU device")?;

        let texture_entry = |binding, sample_type| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type,
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("asciiwall"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                texture_entry(1, wgpu::TextureSampleType::Uint),
                texture_entry(2, wgpu::TextureSampleType::Float { filterable: false }),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("asciiwall"),
            bind_group_layouts: &[Some(&bind_layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("asciiwall"),
            source: wgpu::ShaderSource::Wgsl(Cow::Borrowed(include_str!("shader.wgsl"))),
        });

        Ok(Gpu {
            device,
            queue,
            adapter,
            style: Style::default(),
            fonts: atlas::load_fonts(),
            bind_layout,
            pipeline_layout,
            shader,
            pipelines: HashMap::new(),
        })
    }

    /// Uploads one decoded frame.
    pub fn upload(&self, grid: &Grid, frame: &[u8]) {
        let (cols, rows) = (grid.cols as u32, grid.rows as u32);
        self.queue.write_texture(
            grid.cells.as_image_copy(),
            frame,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(cols * CELL_BYTES as u32),
                rows_per_image: Some(rows),
            },
            wgpu::Extent3d {
                width: cols,
                height: rows,
                depth_or_array_layers: 1,
            },
        );
    }

    fn pipeline(&mut self, format: wgpu::TextureFormat) -> &wgpu::RenderPipeline {
        let Gpu {
            pipelines,
            device,
            pipeline_layout,
            shader,
            ..
        } = self;
        pipelines.entry(format).or_insert_with(|| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("asciiwall"),
                layout: Some(pipeline_layout),
                vertex: wgpu::VertexState {
                    module: shader,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: shader,
                    entry_point: Some("fs_main"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        })
    }

    /// Renders `view` into `target`.
    pub fn draw(
        &mut self,
        view: &View,
        target: &wgpu::TextureView,
        format: wgpu::TextureFormat,
        live: Live,
    ) {
        let (mx, my) = live.mouse.unwrap_or((0.0, 0.0));
        let block = [
            live.time,
            mx,
            my,
            live.mouse.map_or(0.0, |_| 1.0),
            crate::audio::level(),
            live.shown.clamp(0.0, 1.0),
            crate::clock::minutes(),
            0.0,
        ];
        let bytes: Vec<u8> = block.iter().flat_map(|v| v.to_le_bytes()).collect();
        self.queue.write_buffer(&view.uniform, LIVE_OFFSET, &bytes);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let pipeline = self.pipeline(format).clone();
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("asciiwall"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &view.bind, &[]);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit([encoder.finish()]);
    }

    /// Renders the current frame of `grid` at `width` x `height` and reads it
    /// back as tightly packed RGBA. Used for `asciiwall snapshot` and tests.
    pub fn snapshot(
        &mut self,
        grid: &Grid,
        width: u32,
        height: u32,
        live: Live,
    ) -> Result<Vec<u8>> {
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("snapshot"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = View::new(self, grid, width, height);
        self.draw(
            &view,
            &texture.create_view(&Default::default()),
            format,
            live,
        );

        let row = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("snapshot"),
            size: (row * height) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        self.queue.submit([encoder.finish()]);

        buffer.map_async(wgpu::MapMode::Read, .., |r| r.expect("map snapshot buffer"));
        self.device.poll(wgpu::PollType::wait_indefinitely())?;
        let data = buffer.get_mapped_range(..)?;
        let mut out = Vec::with_capacity((width * height * 4) as usize);
        for y in 0..height {
            let start = (y * row) as usize;
            out.extend_from_slice(&data[start..start + (width * 4) as usize]);
        }
        Ok(out)
    }
}

/// Per-output resources: placement, glyph atlas and bind group.
pub struct View {
    pub layout: Layout,
    uniform: wgpu::Buffer,
    bind: wgpu::BindGroup,
}

impl View {
    pub fn new(gpu: &Gpu, grid: &Grid, width: u32, height: u32) -> Self {
        let layout = Layout::cover(grid.cols, grid.rows, width.max(1), height.max(1));
        let max_dim = gpu.device.limits().max_texture_dimension_2d;
        let atlas = atlas::build(
            &gpu.fonts,
            &grid.glyphs,
            layout.cell_w,
            layout.cell_h,
            max_dim,
        );

        let atlas_tex = gpu.device.create_texture_with_data(
            &gpu.queue,
            &wgpu::TextureDescriptor {
                label: Some("atlas"),
                size: wgpu::Extent3d {
                    width: atlas.width,
                    height: atlas.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &atlas.pixels,
        );

        let ints: [i32; 8] = [
            grid.cols as i32,
            grid.rows as i32,
            layout.cell_w as i32,
            layout.cell_h as i32,
            layout.origin_x,
            layout.origin_y,
            atlas.per_row as i32,
            grid.glyphs.len() as i32,
        ];
        let s = gpu.style.clamped();
        let floats: [f32; 20] = [
            s.background,
            s.fade,
            s.bold_above,
            s.mouse,
            s.flicker,
            s.ripple,
            s.glitch,
            s.reveal,
            s.rain,
            s.audio,
            s.clock,
            0.0,
            // live and live2, written by `Gpu::draw`
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
        ];
        let bytes: Vec<u8> = ints
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .chain(floats.iter().flat_map(|v| v.to_le_bytes()))
            .collect();
        debug_assert_eq!(bytes.len() as u64, LIVE_OFFSET + 32);
        let uniform = gpu
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("params"),
                contents: &bytes,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            });

        let bind = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("asciiwall"),
            layout: &gpu.bind_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&grid.cells_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(
                        &atlas_tex.create_view(&Default::default()),
                    ),
                },
            ],
        });
        View {
            layout,
            uniform,
            bind,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Layout;

    #[test]
    fn cover_fills_and_centers() {
        // 200x56 grid on 1920x1080: 10x20 cells → 2000x1120, cropped evenly.
        let l = Layout::cover(200, 56, 1920, 1080);
        assert_eq!(
            (l.cell_w, l.cell_h, l.origin_x, l.origin_y),
            (10, 20, -40, -20)
        );
        // Exact fit.
        let l = Layout::cover(192, 54, 1920, 1080);
        assert_eq!((l.cell_w, l.origin_x, l.origin_y), (10, 0, 0));
    }
}

#[cfg(test)]
mod shader_tests {
    #[test]
    fn shader_compiles() {
        let src = include_str!("shader.wgsl");
        let module = naga::front::wgsl::parse_str(src)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(src)));
        naga::valid::Validator::new(Default::default(), Default::default())
            .validate(&module)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(src)));
    }
}
