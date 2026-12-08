use std::sync::Mutex;
use std::time::Instant;

use niri_config::{CornerRadius, ProgressiveBlurDirection};
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::utils::{Logical, Point, Rectangle, Scale};
use smithay::wayland::compositor::{with_states, SurfaceData};
use wayland_server::protocol::wl_surface::WlSurface;

use crate::handlers::background_effect::{get_cached_blur_region, CachedBlurRegion};
use crate::niri_render_elements;
use crate::render_helpers::blur::BlurOptions;
use crate::render_helpers::damage::ExtraDamage;
use crate::render_helpers::framebuffer_effect::{FramebufferEffect, FramebufferEffectElement};
use crate::render_helpers::xray::{XrayElement, XrayPos};
use crate::render_helpers::RenderCtx;
use crate::utils::region::TransformedRegion;
use crate::utils::surface_geo;

#[derive(Debug)]
pub struct BackgroundEffect {
    nonxray: FramebufferEffect,
    /// Damage when options change.
    damage: ExtraDamage,
    /// Corner radius for clipping.
    ///
    /// Stored here in addition to `RenderParams` to damage when it changes.
    // FIXME: would be good to remove this duplication of radius.
    corner_radius: CornerRadius,
    blur_config: niri_config::Blur,
    options: Options,
    /// Tracks fade-in blur reveal whenever a surface's blur region transitions from hidden to visible.
    was_visible: bool,
    fade_start: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LiquidGlassOptions {
    pub enabled: bool,
    pub tint: f32,
    pub refraction: f32,
    pub rims: bool,
    pub dark_mode: bool,
    pub progressive_blur: bool,
    pub progressive_dir: f32,
    pub progressive_strength: f32,
    pub blur_fade: f32,
}

impl Default for LiquidGlassOptions {
    fn default() -> Self {
        Self {
            enabled: false,
            tint: 0.38,
            refraction: 1.0,
            rims: true,
            dark_mode: true,
            progressive_blur: false,
            progressive_dir: 0.0,
            progressive_strength: 0.85,
            blur_fade: 1.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Options {
    pub blur: bool,
    pub xray: bool,
    pub noise: Option<f64>,
    pub saturation: Option<f64>,
    pub liquid_glass: Option<bool>,
    pub glass_tint: Option<f64>,
    pub glass_refraction: Option<f64>,
    pub glass_rims: Option<bool>,
    pub glass_dark_mode: Option<bool>,
    pub progressive_blur: Option<bool>,
    pub progressive_blur_direction: Option<ProgressiveBlurDirection>,
    pub progressive_blur_strength: Option<f64>,
    pub fade_in_blur: Option<bool>,
    pub fade_in_blur_duration: Option<u32>,
}

impl Options {
    fn is_visible(&self) -> bool {
        self.xray
            || self.blur
            || self.liquid_glass == Some(true)
            || self.noise.is_some_and(|x| x > 0.)
            || self.saturation.is_some_and(|x| x != 1.)
    }
}

/// Render-time parameters.
#[derive(Debug)]
pub struct RenderParams {
    /// Geometry of the background effect.
    pub geometry: Rectangle<f64, Logical>,
    /// Effect subregion, will be clipped to `geometry`.
    ///
    /// `subregion.iter()` should return `geometry`-relative rectangles.
    pub subregion: Option<TransformedRegion>,
    /// Geometry and radius for clipping in the same coordinate space as `geometry`.
    pub clip: Option<(Rectangle<f64, Logical>, CornerRadius)>,
    /// Scale to use for rounding to physical pixels.
    pub scale: f64,
}

impl RenderParams {
    fn fit_clip_radius(&mut self) {
        if let Some((geo, radius)) = &mut self.clip {
            // HACK: increase radius to avoid slight bleed on rounded corners.
            *radius = radius.expanded_by(1.);

            *radius = radius.fit_to(geo.size.w as f32, geo.size.h as f32);
        }
    }
}

niri_render_elements! {
    BackgroundEffectElement => {
        FramebufferEffect = FramebufferEffectElement,
        Xray = XrayElement,
        ExtraDamage = ExtraDamage,
    }
}

impl BackgroundEffect {
    pub fn new() -> Self {
        Self {
            nonxray: FramebufferEffect::new(),
            damage: ExtraDamage::new(),
            corner_radius: CornerRadius::default(),
            blur_config: niri_config::Blur::default(),
            options: Options::default(),
            was_visible: false,
            fade_start: None,
        }
    }

    fn effective_fade_in_enabled(&self) -> bool {
        self.options
            .fade_in_blur
            .unwrap_or(self.blur_config.fade_in_blur)
            && !self.blur_config.off
    }

    fn effective_fade_duration_ms(&self) -> u32 {
        self.options
            .fade_in_blur_duration
            .unwrap_or(self.blur_config.fade_in_blur_duration)
            .clamp(40, 2000)
    }

    pub fn is_fading(&self) -> bool {
        if !self.effective_fade_in_enabled() {
            return false;
        }
        let Some(start) = self.fade_start else {
            return false;
        };
        let dur_ms = self.effective_fade_duration_ms() as f64;
        start.elapsed().as_secs_f64() * 1000.0 < dur_ms
    }

    fn compute_fade_progress(&mut self) -> f32 {
        if !self.effective_fade_in_enabled() {
            self.fade_start = None;
            return 1.0;
        }
        let Some(start) = self.fade_start else {
            return 1.0;
        };
        let dur_ms = self.effective_fade_duration_ms() as f64;
        let raw = (start.elapsed().as_secs_f64() * 1000.0 / dur_ms).clamp(0.0, 1.0) as f32;
        if raw >= 1.0 {
            self.fade_start = None;
            return 1.0;
        }
        // Smooth quadratic ease-out so blur & optical lens refraction build gradually
        // across the full fade-in instead of snapping early
        let inv = 1.0 - raw;
        1.0 - inv * inv
    }

    /// Damage the background effect, for example when a blur subregion changes.
    pub fn damage(&mut self) {
        self.damage.damage_all();
        self.nonxray.damage();
    }

    pub fn update_config(&mut self, config: niri_config::Blur) {
        if self.blur_config == config {
            return;
        }

        self.blur_config = config;
        self.damage.damage_all();
        self.nonxray.damage();
    }

    pub fn update_render_elements(
        &mut self,
        corner_radius: CornerRadius,
        effect: niri_config::BackgroundEffect,
        has_blur_region: bool,
    ) {
        // If the surface explicitly requests a blur region, default blur to true.
        let blur = if has_blur_region {
            effect.blur != Some(false)
        } else {
            effect.blur == Some(true)
        };

        let mut options = Options {
            blur,
            xray: effect.xray == Some(true),
            noise: effect.noise,
            saturation: effect.saturation,
            liquid_glass: effect.liquid_glass,
            glass_tint: effect.glass_tint,
            glass_refraction: effect.glass_refraction,
            glass_rims: effect.glass_rims,
            glass_dark_mode: effect.glass_dark_mode,
            progressive_blur: effect.progressive_blur,
            progressive_blur_direction: effect.progressive_blur_direction,
            progressive_blur_strength: effect.progressive_blur_strength,
            fade_in_blur: effect.fade_in_blur,
            fade_in_blur_duration: effect.fade_in_blur_duration,
        };

        // If we have some background effect but xray wasn't explicitly set, default it to true
        // since it's cheaper.
        if options.is_visible() && effect.xray.is_none() {
            options.xray = true;
        }

        if self.options == options && self.corner_radius == corner_radius {
            return;
        }

        self.options = options;
        self.corner_radius = corner_radius;
        self.damage.damage_all();
        self.nonxray.damage();
    }

    pub fn is_visible(&self) -> bool {
        self.options.is_visible()
    }

    pub fn render(
        &mut self,
        ctx: RenderCtx<GlesRenderer>,
        ns: Option<usize>,
        mut params: RenderParams,
        xray_pos: XrayPos,
        push: &mut dyn FnMut(BackgroundEffectElement),
    ) {
        if !self.is_visible() {
            self.was_visible = false;
            self.fade_start = None;
            return;
        }

        if !self.was_visible {
            self.was_visible = true;
            if self.effective_fade_in_enabled() {
                self.fade_start = Some(Instant::now());
            }
        }

        let blur_fade = self.compute_fade_progress();
        if blur_fade < 1.0 {
            self.damage.damage_all();
            self.nonxray.damage();
        }

        if let Some(clip) = &mut params.clip {
            clip.1 = self.corner_radius;
        }
        params.fit_clip_radius();

        let damage = self.damage.render(params.geometry);

        // Use noise/saturation from options, falling back to blur defaults if blurred, and
        // to no effect if not blurred.
        let blur = self.options.blur && !self.blur_config.off;
        let blur_options = blur.then_some(BlurOptions::from(self.blur_config));
        let noise = if blur { self.blur_config.noise } else { 0. };
        let noise = self.options.noise.unwrap_or(noise) as f32;
        let saturation = if blur {
            self.blur_config.saturation
        } else {
            1.
        };
        let saturation = self.options.saturation.unwrap_or(saturation) as f32;
        let progressive_blur = self
            .options
            .progressive_blur
            .unwrap_or(self.blur_config.progressive_blur);
        let progressive_dir = self
            .options
            .progressive_blur_direction
            .unwrap_or(self.blur_config.progressive_blur_direction)
            .as_shader_id();
        let progressive_strength = self
            .options
            .progressive_blur_strength
            .unwrap_or(self.blur_config.progressive_blur_strength)
            .clamp(0.15, 1.0) as f32;
        let glass = LiquidGlassOptions {
            enabled: self
                .options
                .liquid_glass
                .unwrap_or(self.blur_config.liquid_glass)
                && !self.blur_config.off
                && (blur || self.options.liquid_glass == Some(true)),
            tint: self
                .options
                .glass_tint
                .unwrap_or(self.blur_config.glass_tint)
                .clamp(0.0, 1.0) as f32,
            refraction: self
                .options
                .glass_refraction
                .unwrap_or(self.blur_config.glass_refraction)
                .max(0.0) as f32,
            rims: self
                .options
                .glass_rims
                .unwrap_or(self.blur_config.glass_rims),
            dark_mode: self
                .options
                .glass_dark_mode
                .unwrap_or(self.blur_config.glass_dark_mode),
            progressive_blur,
            progressive_dir,
            progressive_strength,
            blur_fade,
        };

        if self.options.xray {
            let Some(xray) = ctx.xray else {
                return;
            };

            push(damage.into());
            xray.render(
                ctx,
                params,
                xray_pos,
                blur,
                noise,
                saturation,
                glass,
                &mut |elem| push(elem.into()),
            );
        } else {
            // Render non-xray effect.
            let elem = self
                .nonxray
                .render(ns, params, blur_options, noise, saturation, glass);
            push(elem.into());
        }
    }
}

fn render_params_for_tile(
    geometry: Rectangle<f64, Logical>,
    scale: f64,
    clip_to_geometry: bool,
    block_out: bool,
    blur_region: Option<CachedBlurRegion>,
    surface_geo: Rectangle<f64, Logical>,
    surface_anim_scale: Scale<f64>,
) -> Option<RenderParams> {
    // Effects not requested by the surface itself are drawn to match the geometry.
    let mut clip = true;

    let mut effect_geometry = geometry;
    let mut subregion = None;
    if let Some(region) = blur_region {
        if region.is_empty() {
            // Surface has a set, but empty blur region.
            return None;
        } else {
            // If the surface itself requests the effects, apply different defaults.
            clip = clip_to_geometry;

            // Use geometry-shaped blur for blocked-out windows to avoid unintentionally
            // leaking any surface shapes. We render those windows as geometry-shaped solid
            // rectangles anyway.
            if block_out {
                clip = true;
            } else {
                let mut surface_geo = surface_geo.upscale(surface_anim_scale);
                surface_geo.loc += geometry.loc;

                subregion = Some(TransformedRegion {
                    rects: region.rects,
                    pills: region.pills,
                    scale: surface_anim_scale,
                    offset: surface_geo.loc,
                });

                surface_geo = surface_geo
                    .to_physical_precise_round(scale)
                    .to_logical(scale);
                effect_geometry = surface_geo;
            }
        }
    }

    // This corner radius is reset to self.corner_radius in render().
    let clip = clip.then_some((geometry, CornerRadius::default()));

    Some(RenderParams {
        geometry: effect_geometry,
        subregion,
        clip,
        scale,
    })
}

/// Per-surface background effect stored in its data map.
struct SurfaceBackgroundEffect(Mutex<BackgroundEffect>);

impl SurfaceBackgroundEffect {
    fn get(states: &SurfaceData) -> &Self {
        states
            .data_map
            .get_or_insert(|| SurfaceBackgroundEffect(Mutex::new(BackgroundEffect::new())))
    }
}

pub fn damage_surface(states: &SurfaceData) {
    if let Some(effect) = states.data_map.get::<SurfaceBackgroundEffect>() {
        effect.0.lock().unwrap().damage();
    }
}

pub fn is_surface_animating(surface: &WlSurface) -> bool {
    with_states(surface, |states| {
        states
            .data_map
            .get::<SurfaceBackgroundEffect>()
            .is_some_and(|effect| effect.0.lock().unwrap().is_fading())
    })
}

// Silence, Clippy
// A Smithay user is talking
#[allow(clippy::too_many_arguments)]
pub fn render_for_tile(
    ctx: RenderCtx<GlesRenderer>,
    ns: Option<usize>,
    geometry: Rectangle<f64, Logical>,
    scale: f64,
    clip_to_geometry: bool,
    surface: &WlSurface,
    surface_off: Point<f64, Logical>,
    surface_anim_scale: Scale<f64>,
    blur_config: niri_config::Blur,
    radius: CornerRadius,
    effect: niri_config::BackgroundEffect,
    should_block_out: bool,
    xray_pos: XrayPos,
    push: &mut dyn FnMut(BackgroundEffectElement),
) {
    with_states(surface, |states| {
        let background_effect = SurfaceBackgroundEffect::get(states);
        let mut background_effect = background_effect.0.lock().unwrap();

        let blur_region = get_cached_blur_region(states);
        let has_blur_region = blur_region.as_ref().is_some_and(|r| !r.is_empty());

        background_effect.update_config(blur_config);
        background_effect.update_render_elements(radius, effect, has_blur_region);

        if !background_effect.is_visible() {
            background_effect.was_visible = false;
            background_effect.fade_start = None;
            return;
        }

        let mut surface_geo = surface_geo(states).unwrap_or_default().to_f64();
        surface_geo.loc += surface_off;

        let Some(params) = render_params_for_tile(
            geometry,
            scale,
            clip_to_geometry,
            should_block_out,
            blur_region,
            surface_geo,
            surface_anim_scale,
        ) else {
            background_effect.was_visible = false;
            background_effect.fade_start = None;
            return;
        };

        let xray_pos = xray_pos.offset(params.geometry.loc - geometry.loc);
        background_effect.render(ctx, ns, params, xray_pos, push);
    });
}
