use std::array;
use std::cell::RefCell;
use std::rc::Rc;

use glam::{Mat3, Vec2};
use niri_config::CornerRadius;
use smithay::backend::renderer::element::{Element, Id, RenderElement};
use smithay::backend::renderer::gles::{
    GlesError, GlesFrame, GlesRenderer, GlesTexProgram, Uniform,
};
use smithay::backend::renderer::utils::{CommitCounter, OpaqueRegions};
use smithay::backend::renderer::{Color32F, Texture as _};
use smithay::utils::user_data::UserDataMap;
use smithay::utils::{Buffer, Logical, Physical, Point, Rectangle, Scale, Size, Transform};

use crate::backend::tty::{TtyFrame, TtyRenderer, TtyRendererError};
use crate::render_helpers::background_effect::{LiquidGlassOptions, RenderParams};
use crate::render_helpers::effect_buffer::EffectBuffer;
use crate::render_helpers::renderer::AsGlesFrame as _;
use crate::render_helpers::shader_element::ShaderProgram;
use crate::render_helpers::shaders::{mat3_uniform, Shaders};
use crate::render_helpers::{RenderCtx, RenderTarget};
use crate::utils::region::TransformedRegion;

#[derive(Debug)]
pub struct Xray {
    // The buffers are per-render-target to avoid constant rerendering when screencasting.
    pub background: [Rc<RefCell<EffectBuffer>>; RenderTarget::COUNT],
    pub backdrop: [Rc<RefCell<EffectBuffer>>; RenderTarget::COUNT],
    pub backdrop_color: Color32F,
    pub workspaces: Vec<(Rectangle<f64, Logical>, Color32F)>,
}

/// Position for drawing xray background.
#[derive(Debug, Clone, Copy)]
pub struct XrayPos {
    /// Position of geometry relative to the backdrop in zoomed coordinates.
    ///
    /// Should be upscaled by `zoom` to get position in backdrop coordinates.
    pub pos_in_backdrop: Point<f64, Logical>,

    /// Zoom factor between backdrop coordinates and geometry.
    pub zoom: f64,
}

impl XrayPos {
    pub fn new(pos_in_backdrop: Point<f64, Logical>, zoom: f64) -> Self {
        Self {
            pos_in_backdrop: pos_in_backdrop.downscale(zoom),
            zoom,
        }
    }

    pub fn offset(mut self, offset: Point<f64, Logical>) -> Self {
        self.pos_in_backdrop += offset;
        self
    }
}

impl Default for XrayPos {
    fn default() -> Self {
        Self {
            pos_in_backdrop: Point::new(0., 0.),
            zoom: 1.,
        }
    }
}

#[derive(Debug)]
pub struct XrayElement {
    buffer: Rc<RefCell<EffectBuffer>>,
    id: Id,
    geometry: Rectangle<f64, Logical>,
    src: Rectangle<f64, Buffer>,
    subregion: Option<TransformedRegion>,
    input_to_clip_geo: Mat3,
    clip_geo_size: Vec2,
    corner_radius: CornerRadius,
    scale: f32,
    blur: bool,
    noise: f32,
    saturation: f32,
    glass: LiquidGlassOptions,
    bg_color: Color32F,
    program: Option<GlesTexProgram>,
    liquid_glass_program: Option<ShaderProgram>,
}

impl Xray {
    pub fn new() -> Self {
        Self {
            background: array::from_fn(|_| Rc::new(RefCell::new(EffectBuffer::new()))),
            backdrop: array::from_fn(|_| Rc::new(RefCell::new(EffectBuffer::new()))),
            backdrop_color: Color32F::TRANSPARENT,
            workspaces: Vec::new(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &self,
        ctx: RenderCtx<GlesRenderer>,
        params: RenderParams,
        xray_pos: XrayPos,
        blur: bool,
        noise: f32,
        saturation: f32,
        glass: LiquidGlassOptions,
        push: &mut dyn FnMut(XrayElement),
    ) {
        let shaders = Shaders::get(ctx.renderer);
        let program = shaders.postprocess_and_clip.clone();
        let liquid_glass_program = glass
            .enabled
            .then(|| shaders.liquid_glass.clone())
            .flatten();

        let zoom = xray_pos.zoom;
        let pos_in_backdrop = xray_pos.pos_in_backdrop.upscale(zoom);

        let (clip_geo, corner_radius) = params
            .clip
            .unwrap_or((params.geometry, CornerRadius::default()));

        let clip_offset = clip_geo.loc - params.geometry.loc;
        let clip_pos_in_backdrop = pos_in_backdrop + clip_offset.upscale(zoom);

        let geo_in_backdrop = Rectangle::new(pos_in_backdrop, params.geometry.size.upscale(zoom));

        let mut backdrop = self.backdrop[ctx.target as usize].borrow_mut();
        let backdrop_geo = Rectangle::from_size(backdrop.logical_size());
        let intersection_with_backdrop = backdrop_geo.intersection(geo_in_backdrop);

        let mut skip_backdrop = intersection_with_backdrop.is_none();

        let mut background = self.background[ctx.target as usize].borrow_mut();
        let prev = background.commit();
        if background.prepare(ctx.renderer, blur) {
            if background.commit() != prev {
                trace!("background damaged");
            }

            let clip_geo_size = Vec2::new(clip_geo.size.w as f32, clip_geo.size.h as f32);
            let buf_size = background.logical_size();

            for (ws_geo, bg_color) in &self.workspaces {
                // If the background color is opaque, check if the workspace fully covers the
                // element. In this case, we will skip the backdrop element since it's fully
                // covered.
                //
                // FIXME: also implement some way to check if the background elements are fully
                // covered in opaque regions, and not just the niri background color is opaque
                let crop = if bg_color.is_opaque() && ws_geo.contains_rect(geo_in_backdrop) {
                    skip_backdrop = true;
                    // No need to intersect, we know it's fully covered.
                    Some(geo_in_backdrop)
                } else {
                    ws_geo.intersection(geo_in_backdrop)
                };

                let Some(crop) = crop else {
                    continue;
                };

                // If crop contains the intersection with backdrop, then the workspace fully
                // covers the backdrop, so we can skip the backdrop.
                //
                // This can happen when the overview is closed (so workspaces align left/right with
                // the backdrop) and the window is peeking out off screen to the side. In this
                // case, this off-screen part is on top of nothing, neither workspace nor backdrop,
                // but since the window doesn't fully cover the workspace, the check above doesn't
                // skip the backdrop.
                if bg_color.is_opaque()
                    && intersection_with_backdrop
                        .is_some_and(|backdrop| crop.contains_rect(backdrop))
                {
                    skip_backdrop = true;
                }

                // This can be different from zoom for surfaces that do not scale with
                // workspaces, e.g. layer-shell top and overlay layer.
                let ws_zoom = ws_geo.size / buf_size;

                let src = Rectangle::new(crop.loc - ws_geo.loc, crop.size).downscale(ws_zoom);
                let src = src.to_buffer(background.scale(), Transform::Normal, &buf_size);

                let buf_size = Vec2::new(buf_size.w as f32, buf_size.h as f32);
                let pos_against_buf = (clip_pos_in_backdrop - ws_geo.loc).downscale(ws_zoom);
                let pos_against_buf = Vec2::new(pos_against_buf.x as f32, pos_against_buf.y as f32);
                let ws_zoom_vec = Vec2::new(ws_zoom.x as f32, ws_zoom.y as f32);
                let input_to_clip_geo = Mat3::from_scale(ws_zoom_vec / zoom as f32)
                    * Mat3::from_scale(buf_size / clip_geo_size)
                    * Mat3::from_translation(-pos_against_buf / buf_size);

                let mut geometry =
                    Rectangle::new(crop.loc - geo_in_backdrop.loc, crop.size).downscale(zoom);
                geometry.loc += params.geometry.loc;

                let elem = XrayElement {
                    buffer: self.background[ctx.target as usize].clone(),
                    id: background.id().clone(),
                    geometry,
                    src,
                    subregion: params.subregion.clone(),
                    input_to_clip_geo,
                    clip_geo_size,
                    corner_radius,
                    scale: params.scale as f32,
                    blur,
                    noise,
                    saturation,
                    glass,
                    bg_color: *bg_color,
                    program: program.clone(),
                    liquid_glass_program: liquid_glass_program.clone(),
                };
                push(elem);
            }
        }

        // If the backdrop is fully covered by opaque background, we can skip it.
        if skip_backdrop {
            return;
        }

        let prev = backdrop.commit();
        if backdrop.prepare(ctx.renderer, blur) {
            if backdrop.commit() != prev {
                trace!("backdrop damaged");
            }

            let buf_size = backdrop.logical_size();
            let src = geo_in_backdrop.to_buffer(backdrop.scale(), Transform::Normal, &buf_size);

            let mut clip_geo_in_backdrop = Rectangle::new(clip_offset, clip_geo.size).upscale(zoom);
            clip_geo_in_backdrop.loc += geo_in_backdrop.loc;

            let clip_pos_in_backdrop = Vec2::new(
                clip_geo_in_backdrop.loc.x as f32,
                clip_geo_in_backdrop.loc.y as f32,
            );
            let clip_geo_size = Vec2::new(
                clip_geo_in_backdrop.size.w as f32,
                clip_geo_in_backdrop.size.h as f32,
            );

            let buf_size = Vec2::new(buf_size.w as f32, buf_size.h as f32);
            let input_to_clip_geo = Mat3::from_scale(buf_size / clip_geo_size)
                * Mat3::from_translation(-clip_pos_in_backdrop / buf_size);

            let elem = XrayElement {
                buffer: self.backdrop[ctx.target as usize].clone(),
                id: backdrop.id().clone(),
                geometry: params.geometry,
                src,
                subregion: params.subregion.clone(),
                input_to_clip_geo,
                clip_geo_size,
                corner_radius: corner_radius.scaled_by(zoom as f32),
                scale: params.scale as f32,
                blur,
                noise,
                saturation,
                glass,
                bg_color: self.backdrop_color,
                program: program.clone(),
                liquid_glass_program: liquid_glass_program.clone(),
            };
            push(elem);
        }
    }
}

impl XrayElement {
    fn compute_uniforms(&self) -> [Uniform<'static>; 7] {
        [
            Uniform::new("niri_scale", self.scale),
            Uniform::new("geo_size", <[f32; 2]>::from(self.clip_geo_size)),
            Uniform::new("corner_radius", <[f32; 4]>::from(self.corner_radius)),
            mat3_uniform("input_to_geo", self.input_to_clip_geo),
            Uniform::new("noise", self.noise),
            Uniform::new("saturation", self.saturation),
            Uniform::new("bg_color", self.bg_color.components()),
        ]
    }
}

impl Element for XrayElement {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> CommitCounter {
        self.buffer.borrow().commit()
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        self.src
    }

    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.geometry.to_physical_precise_round(scale)
    }

    fn opaque_regions(&self, _scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        // FIXME: if bg_color alpha is 1 then compute opaque regions here taking corners into
        // account
        OpaqueRegions::default()
    }
}

impl RenderElement<GlesRenderer> for XrayElement {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        _opaque_regions: &[Rectangle<i32, Physical>],
        _cache: Option<&UserDataMap>,
    ) -> Result<(), GlesError> {
        let mut buffer = self.buffer.borrow_mut();
        let textures = match buffer.render_textures(frame, self.blur) {
            Ok(x) => x,
            Err(err) => {
                warn!("error rendering effect buffer: {err:?}");
                return Ok(());
            }
        };

        if let Some(program) = &self.liquid_glass_program {
            let tex_size = textures.sharp.size().to_f64();
            let input_to_tex = Mat3::from_translation(Vec2::new(
                (src.loc.x / tex_size.w.max(1.0)) as f32,
                (src.loc.y / tex_size.h.max(1.0)) as f32,
            )) * Mat3::from_scale(Vec2::new(
                (src.size.w / tex_size.w.max(1.0)) as f32,
                (src.size.h / tex_size.h.max(1.0)) as f32,
            ));

            let src_to_geo = self.geometry.size / self.src.size;
            let mut crop = src;
            crop.loc -= self.src.loc;
            crop = crop.upscale(src_to_geo);
            let mut crop = crop.to_logical(1., Transform::Normal, &Size::default());
            crop.loc += self.geometry.loc;

            let crop_size = Vec2::new(crop.size.w.max(1.0) as f32, crop.size.h.max(1.0) as f32);
            let tex_bindings = [
                ("tex_sharp", &textures.sharp),
                ("tex_fog", &textures.fog),
                ("tex_frost", &textures.frost),
                ("tex_env", &textures.env),
            ];
            let has_blur = if textures.has_blur { 1.0f32 } else { 0.0 };
            let glass_rims = if self.glass.rims { 1.0f32 } else { 0.0 };
            let glass_dark = if self.glass.dark_mode { 1.0f32 } else { 0.0 };
            let progressive_blur = if self.glass.progressive_blur {
                1.0f32
            } else {
                0.0
            };

            if let Some(subregion) = &self.subregion {
                let mut filtered = Vec::new();
                for pill in subregion.iter_pills() {
                    filtered.clear();
                    subregion.filter_damage_for_pill(&pill, crop, dst, damage, &mut filtered);
                    if filtered.is_empty() {
                        continue;
                    }

                    let pill_size = Vec2::new(
                        pill.rect.size.w.max(1.0) as f32,
                        pill.rect.size.h.max(1.0) as f32,
                    );
                    let offset = crop.loc - pill.rect.loc;
                    let offset_v = Vec2::new(offset.x as f32, offset.y as f32);
                    let input_to_geo = Mat3::from_scale(crop_size / pill_size)
                        * Mat3::from_translation(offset_v / crop_size);

                    let uniforms = [
                        mat3_uniform("input_to_geo", input_to_geo),
                        mat3_uniform("input_to_tex", input_to_tex),
                        Uniform::new("geo_size", (pill_size.x, pill_size.y)),
                        Uniform::new("crop_size", (crop_size.x, crop_size.y)),
                        Uniform::new("corner_radius", <[f32; 4]>::from(pill.corner_radius)),
                        Uniform::new("bg_color", self.bg_color.components()),
                        Uniform::new("has_blur", has_blur),
                        Uniform::new("glass_tint", self.glass.tint),
                        Uniform::new("glass_refraction", self.glass.refraction),
                        Uniform::new("glass_rims", glass_rims),
                        Uniform::new("glass_dark_mode", glass_dark),
                        Uniform::new("progressive_blur", progressive_blur),
                        Uniform::new("progressive_dir", self.glass.progressive_dir),
                        Uniform::new("progressive_strength", self.glass.progressive_strength),
                        Uniform::new("blur_fade", self.glass.blur_fade),
                        Uniform::new("noise", self.noise),
                        Uniform::new("saturation", self.saturation),
                    ];

                    program.render_clamped(
                        frame,
                        dst,
                        &filtered[..],
                        self.scale,
                        1.0,
                        &uniforms,
                        &tex_bindings,
                    )?;
                }
                return Ok(());
            }

            let input_to_geo = self.input_to_clip_geo * input_to_tex;
            let uniforms = [
                mat3_uniform("input_to_geo", input_to_geo),
                mat3_uniform("input_to_tex", input_to_tex),
                Uniform::new("geo_size", <[f32; 2]>::from(self.clip_geo_size)),
                Uniform::new("crop_size", (crop_size.x, crop_size.y)),
                Uniform::new("corner_radius", <[f32; 4]>::from(self.corner_radius)),
                Uniform::new("bg_color", self.bg_color.components()),
                Uniform::new("has_blur", has_blur),
                Uniform::new("glass_tint", self.glass.tint),
                Uniform::new("glass_refraction", self.glass.refraction),
                Uniform::new("glass_rims", glass_rims),
                Uniform::new("glass_dark_mode", glass_dark),
                Uniform::new("progressive_blur", progressive_blur),
                Uniform::new("progressive_dir", self.glass.progressive_dir),
                Uniform::new("progressive_strength", self.glass.progressive_strength),
                Uniform::new("blur_fade", self.glass.blur_fade),
                Uniform::new("noise", self.noise),
                Uniform::new("saturation", self.saturation),
            ];

            return program.render_clamped(
                frame,
                dst,
                damage,
                self.scale,
                1.0,
                &uniforms,
                &tex_bindings,
            );
        }

        let sharp_size = textures.sharp.size().to_f64();
        let texture = textures.frost;
        let tex_size = texture.size().to_f64();
        let scale_x = tex_size.w / sharp_size.w.max(1.0);
        let scale_y = tex_size.h / sharp_size.h.max(1.0);
        let tex_src = Rectangle::new(
            Point::from((src.loc.x * scale_x, src.loc.y * scale_y)),
            Size::from((src.size.w * scale_x, src.size.h * scale_y)),
        );

        // FIXME: avoid reallocating a fresh Vec here somehow.
        let mut filtered_damage = Vec::new();
        let damage = if let Some(subregion) = &self.subregion {
            let src_to_geo = self.geometry.size / self.src.size;

            // Compute crop in geometry coordinates.
            let mut crop = src;
            crop.loc -= self.src.loc;
            crop = crop.upscale(src_to_geo);
            let mut crop = crop.to_logical(1., Transform::Normal, &Size::default());

            // Then convert to subregion coordinates.
            crop.loc += self.geometry.loc;

            subregion.filter_damage(crop, dst, damage, &mut filtered_damage);

            if filtered_damage.is_empty() {
                return Ok(());
            }
            &filtered_damage[..]
        } else {
            damage
        };

        let uniforms = self.program.is_some().then(|| self.compute_uniforms());
        let uniforms = uniforms.as_ref().map_or(&[][..], |x| &x[..]);

        frame.render_texture_from_to(
            &texture,
            tex_src,
            dst,
            damage,
            // FIXME: opaque regions need to be filtered like damage.
            &[],
            Transform::Normal,
            1.,
            self.program.as_ref(),
            uniforms,
        )
    }
}

impl<'render> RenderElement<TtyRenderer<'render>> for XrayElement {
    fn draw(
        &self,
        frame: &mut TtyFrame<'_, '_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        cache: Option<&UserDataMap>,
    ) -> Result<(), TtyRendererError<'render>> {
        let gles_frame = frame.as_gles_frame();
        RenderElement::<GlesRenderer>::draw(
            &self,
            gles_frame,
            src,
            dst,
            damage,
            opaque_regions,
            cache,
        )?;
        Ok(())
    }
}
