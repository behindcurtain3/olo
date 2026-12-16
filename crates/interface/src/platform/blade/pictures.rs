//! Small scenes drawn on the GPU. Draw into a texture with its own
//! depth buffer, then show it as an ordinary image in painter order.
//! The shader sees pixels relative to the picture even if the window
//! clips it, moves it, or redraws only part of it.

use crate::{AtlasTextureId, AtlasTextureKind, AtlasTile, Bounds, DevicePixels, PaintSurface, PolychromeSprite, Scene, ShadeBlend, ShadeDraw, ShadePicture, SurfaceFrame, TileId, size};
use blade_graphics as gpu;
use blade_util::BufferBelt;

const COLOUR: gpu::TextureFormat = gpu::TextureFormat::Rgba8Unorm;
const DEPTH: gpu::TextureFormat = gpu::TextureFormat::Depth32Float;

#[derive(blade_macros::ShaderData)]
struct Inputs {
    b_scene: gpu::BufferPiece,
}

struct Program {
    source: &'static str,
    shader: gpu::Shader,
    passes: Vec<(ShadeDraw, gpu::RenderPipeline)>,
}

impl Program {
    fn prepare(&mut self, gpu: &gpu::Context, draw: ShadeDraw) -> usize {
        use gpu::ShaderData as _;
        // Counts change with the picture's size and the amount in view.
        if let Some(i) = self.passes.iter().position(|(d, _)| (d.vertex, d.fragment, d.blend) == (draw.vertex, draw.fragment, draw.blend)) {
            return i;
        }
        let blend = match draw.blend {
            ShadeBlend::Opaque => None,
            ShadeBlend::Alpha => Some(gpu::BlendState::ALPHA_BLENDING),
            ShadeBlend::Additive => Some(gpu::BlendState::ADDITIVE),
        };
        let pipeline = gpu.create_render_pipeline(gpu::RenderPipelineDesc {
            name: draw.vertex,
            data_layouts: &[&Inputs::layout()],
            vertex: self.shader.at(draw.vertex),
            vertex_fetches: &[],
            primitive: gpu::PrimitiveState { topology: gpu::PrimitiveTopology::TriangleList, ..Default::default() },
            depth_stencil: Some(gpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: draw.blend == ShadeBlend::Opaque,
                depth_compare: gpu::CompareFunction::LessEqual,
                stencil: Default::default(),
                bias: Default::default(),
            }),
            fragment: Some(self.shader.at(draw.fragment)),
            color_targets: &[gpu::ColorTargetState { format: COLOUR, blend, write_mask: gpu::ColorWrites::COLOR }],
            multisample_state: gpu::MultisampleState::default(),
        });
        self.passes.push((draw, pipeline));
        self.passes.len() - 1
    }
}

pub(super) struct Target {
    extent: gpu::Extent,
    colour: (gpu::Texture, gpu::TextureView),
    depth: (gpu::Texture, gpu::TextureView),
}

impl Target {
    fn new(gpu: &gpu::Context, encoder: &mut gpu::CommandEncoder, extent: gpu::Extent) -> Self {
        let mut make = |name, format, usage| {
            let texture = gpu.create_texture(gpu::TextureDesc {
                name,
                format,
                size: extent,
                array_layer_count: 1,
                mip_level_count: 1,
                sample_count: 1,
                dimension: gpu::TextureDimension::D2,
                usage: gpu::TextureUsage::TARGET | usage,
                external: None,
            });
            encoder.init_texture(texture);
            let view = gpu.create_texture_view(texture, gpu::TextureViewDesc { name, format, dimension: gpu::ViewDimension::D2, subresources: &Default::default() });
            (texture, view)
        };
        Self { extent, colour: make("picture", COLOUR, gpu::TextureUsage::RESOURCE), depth: make("picture depth", DEPTH, gpu::TextureUsage::empty()) }
    }

    pub(super) fn destroy(self, gpu: &gpu::Context) {
        for (texture, view) in [self.colour, self.depth] {
            gpu.destroy_texture_view(view);
            gpu.destroy_texture(texture);
        }
    }

    /// Bind the whole texture directly. Only the tile bounds reach the
    /// sampler. The normal image pipeline handles clipping and gamut.
    pub(super) fn sprite(&self, surface: &PaintSurface, opacity: f32) -> (gpu::TextureView, PolychromeSprite) {
        let tile = AtlasTile {
            texture_id: AtlasTextureId { index: 0, kind: AtlasTextureKind::Polychrome },
            tile_id: TileId(0),
            padding: 0,
            bounds: Bounds { origin: Default::default(), size: size(DevicePixels(self.extent.width as i32), DevicePixels(self.extent.height as i32)) },
        };
        let sprite = PolychromeSprite {
            order: surface.order,
            nearest: 0,
            grayscale: false,
            opacity,
            bounds: surface.bounds,
            content_mask: surface.content_mask.clone(),
            corner_radii: Default::default(),
            tile,
        };
        (self.colour.1, sprite)
    }
}

/// Allocated on the first shaded picture. The window keeps the programs
/// for later frames and only as many textures as it currently needs.
#[derive(Default)]
pub(super) struct Pictures {
    programs: Vec<Program>,
    pub(super) targets: Vec<Target>,
    pub(super) retired: Vec<Target>,
    order: Vec<usize>,
}

impl Pictures {
    pub(super) fn prepare(&mut self, scene: &Scene, gpu: &gpu::Context, encoder: &mut gpu::CommandEncoder, belt: &mut BufferBelt) {
        let mut slot = 0;
        for surface in &scene.surfaces {
            if let SurfaceFrame::Paint(picture, _) = &surface.frame {
                let extent = gpu::Extent { width: surface.bounds.size.width.0 as u32, height: surface.bounds.size.height.0 as u32, depth: 1 };
                if slot == self.targets.len() {
                    self.targets.push(Target::new(gpu, encoder, extent));
                } else if self.targets[slot].extent != extent {
                    self.retired.push(std::mem::replace(&mut self.targets[slot], Target::new(gpu, encoder, extent)));
                }
                self.draw(gpu, encoder, belt, picture, slot);
                slot += 1;
            }
        }
        self.retired.extend(self.targets.drain(slot..));
    }

    fn draw(&mut self, gpu: &gpu::Context, encoder: &mut gpu::CommandEncoder, belt: &mut BufferBelt, picture: &ShadePicture, slot: usize) {
        let index = self.programs.iter().position(|p| std::ptr::eq(p.source, picture.shader)).unwrap_or_else(|| {
            let shader = gpu.create_shader(gpu::ShaderDesc { source: picture.shader });
            self.programs.push(Program { source: picture.shader, shader, passes: Vec::new() });
            self.programs.len() - 1
        });
        let program = &mut self.programs[index];
        self.order.clear();
        self.order.extend(picture.draws.iter().map(|&d| program.prepare(gpu, d)));
        let target = &self.targets[slot];
        let mut pass = encoder.render(
            "shaded picture",
            gpu::RenderTargetSet {
                colors: &[gpu::RenderTarget { view: target.colour.1, init_op: gpu::InitOp::Clear(gpu::TextureColor::OpaqueBlack), finish_op: gpu::FinishOp::Store }],
                depth_stencil: Some(gpu::RenderTarget { view: target.depth.1, init_op: gpu::InitOp::Clear(gpu::TextureColor::White), finish_op: gpu::FinishOp::Discard }),
            },
        );
        // SAFETY: a nonempty slice of four-float rows with no padding.
        let data = unsafe { belt.alloc_typed(&picture.data, gpu) };
        for (&index, draw) in self.order.iter().zip(&picture.draws) {
            let mut draw_pass = pass.with(&program.passes[index].1);
            draw_pass.bind(0, &Inputs { b_scene: data });
            draw_pass.draw(0, draw.count, 0, 1);
        }
    }

    pub(super) fn release(&mut self, gpu: &gpu::Context) {
        for target in self.retired.drain(..) {
            target.destroy(gpu);
        }
    }

    pub(super) fn destroy(&mut self, gpu: &gpu::Context) {
        self.retired.append(&mut self.targets);
        self.release(gpu);
        for mut program in self.programs.drain(..) {
            for (_, pipeline) in &mut program.passes {
                gpu.destroy_render_pipeline(pipeline);
            }
        }
    }
}
