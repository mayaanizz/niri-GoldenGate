use std::sync::{Arc, Mutex};

use smithay::delegate_background_effect;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::DisplayHandle;
use smithay::utils::{Logical, Rectangle};
use smithay::wayland::background_effect::{
    self, BackgroundEffectSurfaceCachedState, ExtBackgroundEffectHandler,
};
use smithay::wayland::compositor::{
    add_post_commit_hook, with_states, Cacheable, RegionAttributes, SurfaceData,
};

use crate::niri::State;
use crate::utils::region::{extract_surface_pills, region_to_non_overlapping_rects, SurfacePill};

/// Double-buffered commit flag tracked inside Smithay's `CachedState` so dmabuf-blocked
/// transactions can never drop a subsequent `set_blur_region` or `unset_blur_region` update.
#[derive(Debug, Default)]
struct BlurRegionCommitFlag {
    dirty: bool,
}

impl Cacheable for BlurRegionCommitFlag {
    fn commit(&mut self, _dh: &DisplayHandle) -> Self {
        Self {
            dirty: std::mem::take(&mut self.dirty),
        }
    }

    fn merge_into(self, into: &mut Self, _dh: &DisplayHandle) {
        into.dirty |= self.dirty;
    }
}

/// Cached non-overlapping blur rects and pre-extracted pill components in surface-local space.
#[derive(Debug, Clone)]
pub struct CachedBlurRegion {
    pub rects: Arc<Vec<Rectangle<i32, Logical>>>,
    pub pills: Arc<Vec<SurfacePill>>,
}

impl CachedBlurRegion {
    pub fn is_empty(&self) -> bool {
        self.rects.is_empty()
    }
}

/// Per-surface cache for processed blur region (non-overlapping rects + extracted pills).
#[derive(Default)]
struct CachedBlurRegionUserData(Mutex<CachedBlurRegionInner>);

#[derive(Default)]
struct CachedBlurRegionInner {
    /// Whether the region must be recomputed.
    dirty: bool,
    /// Whether the post-commit hook has been registered for this surface.
    hook_registered: bool,
    /// Cached non-overlapping rects and extracted pills in surface-local coordinates.
    ///
    /// `None` means there's no blur region.
    region: Option<CachedBlurRegion>,
}

/// Gets the cached blur region for a surface, lazily recomputing if dirty.
pub fn get_cached_blur_region(states: &SurfaceData) -> Option<CachedBlurRegion> {
    let cache = states
        .data_map
        .get_or_insert_threadsafe(CachedBlurRegionUserData::default);
    let mut guard = cache.0.lock().unwrap();

    if guard.dirty {
        guard.dirty = false;
        recompute_blur_region(states, &mut guard);
    }

    guard.region.clone()
}

fn recompute_blur_region(states: &SurfaceData, inner: &mut CachedBlurRegionInner) {
    let cached = &states.cached_state;

    if cached.has::<BackgroundEffectSurfaceCachedState>() {
        let mut guard = cached.get::<BackgroundEffectSurfaceCachedState>();
        if let Some(region) = &guard.current().blur_region {
            let mut rects = if let Some(prev) = inner.region.take() {
                match Arc::try_unwrap(prev.rects) {
                    Ok(v) => v,
                    Err(arc) => {
                        debug!("cloning rects due to non-unique reference");
                        (*arc).clone()
                    }
                }
            } else {
                Vec::new()
            };
            region_to_non_overlapping_rects(region, &mut rects);
            let pills = Arc::new(extract_surface_pills(&rects));
            inner.region = Some(CachedBlurRegion {
                rects: Arc::new(rects),
                pills,
            });
        } else {
            inner.region = None;
        }
        return;
    }

    inner.region = None;
}

fn mark_blur_region_pending_dirty(wl_surface: &WlSurface) {
    let register_hook = with_states(wl_surface, |states| {
        states
            .cached_state
            .get::<BlurRegionCommitFlag>()
            .pending()
            .dirty = true;

        let cache = states
            .data_map
            .get_or_insert_threadsafe(CachedBlurRegionUserData::default);
        let mut guard = cache.0.lock().unwrap();

        if guard.hook_registered {
            false
        } else {
            guard.hook_registered = true;
            true
        }
    });

    if register_hook {
        add_post_commit_hook::<State, _>(wl_surface, |_state, _dh, surface| {
            with_states(surface, |states| {
                let blur_changed = if states.cached_state.has::<BlurRegionCommitFlag>() {
                    let mut flag = states.cached_state.get::<BlurRegionCommitFlag>();
                    std::mem::take(&mut flag.current().dirty)
                } else {
                    false
                };

                if blur_changed {
                    if let Some(cache) = states.data_map.get::<CachedBlurRegionUserData>() {
                        let mut guard = cache.0.lock().unwrap();
                        guard.dirty = true;

                        crate::render_helpers::background_effect::damage_surface(states);
                    } else {
                        error!("unexpected missing CachedBlurRegionUserData");
                    }
                }
            });
        });
    }
}

impl ExtBackgroundEffectHandler for State {
    fn capabilities(&self) -> background_effect::Capability {
        background_effect::Capability::Blur
    }

    fn set_blur_region(&mut self, wl_surface: WlSurface, _region: RegionAttributes) {
        mark_blur_region_pending_dirty(&wl_surface);
    }

    fn unset_blur_region(&mut self, wl_surface: WlSurface) {
        mark_blur_region_pending_dirty(&wl_surface);
    }
}
delegate_background_effect!(State);
