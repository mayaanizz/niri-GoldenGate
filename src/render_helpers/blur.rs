use std::cmp::max;
use std::iter::zip;
use std::rc::Rc;

use anyhow::{ensure, Context as _};
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::gles::{ffi, link_program, GlesError, GlesRenderer, GlesTexture};
use smithay::backend::renderer::{ContextId, Renderer as _, Texture as _};
use smithay::gpu_span_location;
use smithay::utils::{Buffer, Size};

use crate::render_helpers::shaders::Shaders;

#[derive(Debug)]
pub struct Blur {
    program: BlurProgram,
    /// Context ID of the renderer that created the program and the textures.
    renderer_context_id: ContextId<GlesTexture>,
    /// Output texture followed by intermediate textures, large to small.
    ///
    /// Created lazily and stored here to avoid recreating blur textures frequently.
    textures: Vec<GlesTexture>,
    /// Dedicated medium-blur pyramid texture preserved across upsample passes.
    fog_texture: Option<GlesTexture>,
}

#[derive(Debug, Clone)]
pub struct BlurOutput {
    /// Full blurred output texture.
    pub frost: GlesTexture,
    /// Medium-radius blurred texture.
    pub fog: GlesTexture,
    /// Lowest-resolution downsample used for ambient tint sampling.
    pub env: GlesTexture,
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct BlurOptions {
    pub passes: u8,
    pub offset: f64,
}

impl From<niri_config::Blur> for BlurOptions {
    fn from(config: niri_config::Blur) -> Self {
        Self {
            passes: config.passes,
            offset: config.offset,
        }
    }
}

#[derive(Debug, Clone)]
pub struct BlurProgram(Rc<BlurProgramInner>);

#[derive(Debug)]
struct BlurProgramInner {
    down: BlurProgramInternal,
    up: BlurProgramInternal,
}

#[derive(Debug)]
struct BlurProgramInternal {
    program: ffi::types::GLuint,
    uniform_tex: ffi::types::GLint,
    uniform_half_pixel: ffi::types::GLint,
    uniform_offset: ffi::types::GLint,
    attrib_vert: ffi::types::GLint,
}

unsafe fn compile_program(gl: &ffi::Gles2, src: &str) -> Result<BlurProgramInternal, GlesError> {
    let program = unsafe { link_program(gl, include_str!("shaders/blur.vert"), src)? };

    let vert = c"vert";
    let tex = c"tex";
    let half_pixel = c"half_pixel";
    let offset = c"offset";

    Ok(BlurProgramInternal {
        program,
        uniform_tex: gl.GetUniformLocation(program, tex.as_ptr()),
        uniform_half_pixel: gl.GetUniformLocation(program, half_pixel.as_ptr()),
        uniform_offset: gl.GetUniformLocation(program, offset.as_ptr()),
        attrib_vert: gl.GetAttribLocation(program, vert.as_ptr()),
    })
}

impl BlurProgram {
    pub fn compile(renderer: &mut GlesRenderer) -> anyhow::Result<Self> {
        renderer
            .with_context(move |gl| unsafe {
                let down = compile_program(gl, include_str!("shaders/blur_down.frag"))
                    .context("error compiling blur_down shader")?;
                let up = compile_program(gl, include_str!("shaders/blur_up.frag"))
                    .context("error compiling blur_up shader")?;
                Ok(Self(Rc::new(BlurProgramInner { down, up })))
            })
            .context("error making GL context current")?
    }

    pub fn destroy(self, renderer: &mut GlesRenderer) -> Result<(), GlesError> {
        renderer.with_context(move |gl| unsafe {
            gl.DeleteProgram(self.0.down.program);
            gl.DeleteProgram(self.0.up.program);
        })
    }
}

impl Blur {
    pub fn new(renderer: &mut GlesRenderer) -> Option<Self> {
        let program = Shaders::get(renderer).blur.clone()?;
        Some(Self {
            program,
            renderer_context_id: renderer.context_id(),
            textures: Vec::new(),
            fog_texture: None,
        })
    }

    pub fn context_id(&self) -> ContextId<GlesTexture> {
        self.renderer_context_id.clone()
    }

    pub fn prepare_textures(
        &mut self,
        mut create_texture: impl FnMut(Fourcc, Size<i32, Buffer>) -> Result<GlesTexture, GlesError>,
        source: &GlesTexture,
        options: BlurOptions,
    ) -> anyhow::Result<()> {
        let _span = tracy_client::span!("Blur::prepare_textures");

        let passes = options.passes.clamp(1, 31) as usize;
        let size = source.size();
        // Start pyramid at half resolution (W/2 x H/2): hardware GL_LINEAR upsamples
        // the final half-res frost texture for free, skipping the expensive full-res Up0 pass.
        let half_size = Size::new(max(1, size.w / 2), max(1, size.h / 2));

        let needs_reset = self.textures.first().is_some_and(|t| t.size() != half_size)
            || self.textures.iter_mut().any(|t| !t.is_unique_reference());
        if needs_reset {
            self.textures.clear();
            self.fog_texture = None;
        }

        // Create any missing pyramid textures: textures[0] = W/2, textures[1] = W/4, ...
        let mut w = half_size.w;
        let mut h = half_size.h;
        for i in 0..passes {
            let level_size = Size::new(w, h);
            w = max(1, w / 2);
            h = max(1, h / 2);

            if self.textures.len() > i {
                continue;
            }

            let texture: GlesTexture =
                create_texture(Fourcc::Abgr8888, level_size).context("error creating texture")?;
            self.textures.push(texture);
        }

        // Drop any no longer needed textures.
        self.textures.drain(passes..);

        // For passes >= 3, preserve Down2 (W/4 x H/4) directly in fog_texture so upsampling
        // textures[1] doesn't overwrite it (zero extra fog pass needed).
        if passes >= 3 {
            let fog_size = self.textures[1].size();
            let needs_fog = self
                .fog_texture
                .as_mut()
                .is_none_or(|t| t.size() != fog_size || !t.is_unique_reference());
            if needs_fog {
                let fog_tex = create_texture(Fourcc::Abgr8888, fog_size)
                    .context("error creating fog texture")?;
                self.fog_texture = Some(fog_tex);
            }
        } else {
            self.fog_texture = None;
        }

        Ok(())
    }

    pub fn render(
        &mut self,
        renderer: &mut GlesRenderer,
        source: &GlesTexture,
        options: BlurOptions,
    ) -> anyhow::Result<BlurOutput> {
        let _span = tracy_client::span!("Blur::render");
        trace!("rendering blur");

        ensure!(
            renderer.context_id() == self.renderer_context_id,
            "wrong renderer"
        );

        let passes = options.passes.clamp(1, 31) as usize;
        let size = source.size();
        let half_size = Size::new(max(1, size.w / 2), max(1, size.h / 2));

        ensure!(
            self.textures.len() == passes,
            "wrong textures len: expected {}, got {}",
            passes,
            self.textures.len()
        );

        let output = &mut self.textures[0];
        ensure!(
            output.size() == half_size,
            "wrong output texture size: expected {half_size:?}, got {:?}",
            output.size()
        );

        ensure!(
            output.is_unique_reference(),
            "output texture has a non-unique reference"
        );

        renderer.with_profiled_context(gpu_span_location!("Blur::render"), |gl| unsafe {
            gl.Disable(ffi::BLEND);
            gl.Disable(ffi::SCISSOR_TEST);

            gl.ActiveTexture(ffi::TEXTURE0);

            let mut fbo = 0;
            gl.GenFramebuffers(1, &mut fbo as *mut _);
            gl.BindFramebuffer(ffi::DRAW_FRAMEBUFFER, fbo);

            let program = &self.program.0.down;
            gl.UseProgram(program.program);
            gl.Uniform1i(program.uniform_tex, 0);
            gl.Uniform1f(program.uniform_offset, options.offset as f32);

            let vertices: [f32; 12] = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 0.0, 0.0, 1.0, 1.0, 1.0, 0.0];
            gl.EnableVertexAttribArray(program.attrib_vert as u32);
            gl.BindBuffer(ffi::ARRAY_BUFFER, 0);
            gl.VertexAttribPointer(
                program.attrib_vert as u32,
                2,
                ffi::FLOAT,
                ffi::FALSE,
                0,
                vertices.as_ptr().cast(),
            );

            let use_dedicated_fog = passes >= 3 && self.fog_texture.is_some();
            for i in 0..passes {
                let src_tex: &GlesTexture = if i == 0 {
                    source
                } else if i == 2 && use_dedicated_fog {
                    self.fog_texture.as_ref().unwrap()
                } else {
                    &self.textures[i - 1]
                };
                let dst_tex: &GlesTexture = if i == 1 && use_dedicated_fog {
                    self.fog_texture.as_ref().unwrap()
                } else {
                    &self.textures[i]
                };

                let dst_size = dst_tex.size();
                let w = dst_size.w;
                let h = dst_size.h;
                gl.Viewport(0, 0, w, h);

                // During downsampling, half_pixel is half of the destination pixel.
                gl.Uniform2f(program.uniform_half_pixel, 0.5 / w as f32, 0.5 / h as f32);

                let src = src_tex.tex_id();
                let dst = dst_tex.tex_id();

                trace!("drawing down {src} to {dst}");
                gl.FramebufferTexture2D(
                    ffi::DRAW_FRAMEBUFFER,
                    ffi::COLOR_ATTACHMENT0,
                    ffi::TEXTURE_2D,
                    dst,
                    0,
                );

                gl.BindTexture(ffi::TEXTURE_2D, src);
                gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_MIN_FILTER, ffi::LINEAR as i32);
                gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_MAG_FILTER, ffi::LINEAR as i32);
                gl.TexParameteri(
                    ffi::TEXTURE_2D,
                    ffi::TEXTURE_WRAP_S,
                    ffi::CLAMP_TO_EDGE as i32,
                );
                gl.TexParameteri(
                    ffi::TEXTURE_2D,
                    ffi::TEXTURE_WRAP_T,
                    ffi::CLAMP_TO_EDGE as i32,
                );

                gl.DrawArrays(ffi::TRIANGLES, 0, 6);
            }

            gl.DisableVertexAttribArray(program.attrib_vert as u32);

            // Upsample chain back to half-resolution textures[0] (W/2 x H/2), skipping full-res Up0.
            if passes >= 2 {
                let program = &self.program.0.up;
                gl.UseProgram(program.program);
                gl.Uniform1i(program.uniform_tex, 0);
                gl.Uniform1f(program.uniform_offset, options.offset as f32);

                gl.EnableVertexAttribArray(program.attrib_vert as u32);
                gl.BindBuffer(ffi::ARRAY_BUFFER, 0);
                gl.VertexAttribPointer(
                    program.attrib_vert as u32,
                    2,
                    ffi::FLOAT,
                    ffi::FALSE,
                    0,
                    vertices.as_ptr().cast(),
                );

                let src = self.textures.iter().rev();
                let dst = self.textures.iter().rev().skip(1);
                for (src, dst) in zip(src, dst) {
                    let dst_size = dst.size();
                    let w = dst_size.w;
                    let h = dst_size.h;
                    gl.Viewport(0, 0, w, h);

                    // During upsampling, half_pixel is half of the source pixel.
                    let src_size = src.size();
                    let src_w = src_size.w as f32;
                    let src_h = src_size.h as f32;
                    gl.Uniform2f(program.uniform_half_pixel, 0.5 / src_w, 0.5 / src_h);

                    let src = src.tex_id();
                    let dst = dst.tex_id();

                    trace!("drawing up {src} to {dst}");
                    gl.FramebufferTexture2D(
                        ffi::DRAW_FRAMEBUFFER,
                        ffi::COLOR_ATTACHMENT0,
                        ffi::TEXTURE_2D,
                        dst,
                        0,
                    );

                    gl.BindTexture(ffi::TEXTURE_2D, src);
                    gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_MIN_FILTER, ffi::LINEAR as i32);
                    gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_MAG_FILTER, ffi::LINEAR as i32);
                    gl.TexParameteri(
                        ffi::TEXTURE_2D,
                        ffi::TEXTURE_WRAP_S,
                        ffi::CLAMP_TO_EDGE as i32,
                    );
                    gl.TexParameteri(
                        ffi::TEXTURE_2D,
                        ffi::TEXTURE_WRAP_T,
                        ffi::CLAMP_TO_EDGE as i32,
                    );

                    gl.DrawArrays(ffi::TRIANGLES, 0, 6);
                }

                gl.DisableVertexAttribArray(program.attrib_vert as u32);
            }

            gl.BindFramebuffer(ffi::DRAW_FRAMEBUFFER, 0);
            gl.DeleteFramebuffers(1, &fbo as *const _);
        })?;

        let fog = if passes >= 3 {
            self.fog_texture
                .clone()
                .unwrap_or_else(|| self.textures[0].clone())
        } else if passes == 2 {
            self.textures[1].clone()
        } else {
            self.textures[0].clone()
        };

        Ok(BlurOutput {
            frost: self.textures[0].clone(),
            fog,
            env: self.textures[passes - 1].clone(),
        })
    }
}
