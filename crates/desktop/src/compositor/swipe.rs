//! Desktop history gestures and page transitions.
use super::{Compositor, Role, Shared};
use i_slint_core::item_tree::{visit_items, ItemRc, ItemVisitorResult, TraversalOrder};
use i_slint_core::items::{Flickable, ItemRef};
use i_slint_core::window::WindowInner;
use slint::LogicalPosition;
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
mod appkit;
#[cfg(target_os = "macos")]
pub(super) use appkit::Monitor;
mod wheel;
#[cfg(not(target_os = "macos"))]
pub(super) use wheel::{Action, Wheel};

pub(super) struct Callbacks {
    available: Box<dyn Fn(bool) -> bool>,
    progress: Box<dyn Fn(f32)>,
}

impl Callbacks {
    pub(super) fn available(&self, shared: &Shared, forward: bool) -> bool {
        !shared.awaiting_page.get() && shared.held.get().is_none() && (self.available)(forward)
            && shared.layers.borrow().iter().all(|(layer, _)| WindowInner::from_pub(&layer.window).active_popups().is_empty())
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn show(&self, amount: f32) {
        (self.progress)(amount);
    }
}

impl Shared {
    pub(super) fn swipe_page_at(&self, position: LogicalPosition) -> bool {
        self.layers.borrow().iter().any(|(layer, role)| {
            if role.get() != Some(Role::Page) { return false; }
            let size = layer.window.size().to_logical(layer.window.scale_factor());
            // Protect the sidebar through both halves of its opening and closing animation.
            position.x < size.width - self.sidebar().max(self.sidebar.get().to)
                && self.under(size, position) == Role::Page
                && !horizontal_scroll(&layer.window, position)
        })
    }
}

impl Compositor {
    pub fn page_changing(&self) {
        self.0.awaiting_page.set(true);
    }

    pub fn on_swipe(&self, available: impl Fn(bool) -> bool + 'static, progress: impl Fn(f32) + 'static) {
        self.0.swipe.replace(Some(Callbacks { available: Box::new(available), progress: Box::new(progress) }));
    }
}

/// Only an overflowing strip owns the gesture. Check its full range, not
/// the remaining travel, so reaching either end never turns into Back.
pub(super) fn horizontal_scroll(window: &slint::Window, position: LogicalPosition) -> bool {
    use ItemVisitorResult::{Abort, Continue, SkipChildren};
    let point = i_slint_core::lengths::logical_point_from_api(position);
    visit_items(
        &WindowInner::from_pub(window).component(),
        TraversalOrder::FrontToBack,
        |tree, item, index, &()| {
            let Some(flick) = ItemRef::downcast_pin::<Flickable>(item) else { return Continue(()) };
            let rc = ItemRc::new(tree.clone(), index);
            let mut rect = rc.geometry();
            rect.origin = rc.map_to_window(rect.origin);
            if !rect.contains(point) || !rc.is_visible() {
                SkipChildren
            } else if flick.interactive() && flick.content_width().get() - rect.width() > 0.5 / window.scale_factor() {
                Abort
            } else {
                Continue(())
            }
        },
        (),
    )
    .has_aborted()
}

// Only the departing frame lives alongside the new page, for the duration
// of one transition. No image is kept in Back or Forward history.
pub(super) enum Picture {
    #[cfg(not(target_os = "linux"))]
    Wgpu(slint::wgpu_30::wgpu::TextureView),
    #[cfg(not(target_os = "macos"))]
    Gl(super::gl::Texture),
}

pub(super) struct Transition {
    picture: Picture,
    start: Option<Instant>,
    duration: Duration,
    sidebar: f32,
}

impl Transition {
    // Start on the first frame with the destination laid out, so loading
    // time never eats the animation. The input already goes to the new page.
    pub(super) fn frame<'a>(slot: &'a mut Option<Self>, shared: &Shared, scale: f32) -> Option<(&'a Picture, [f32; 4])> {
        let change = slot.as_mut()?;
        let now = shared.clock.now();
        let start = *change.start.get_or_insert(now);
        let t = now.saturating_duration_since(start).as_secs_f32() / change.duration.as_secs_f32();
        if t >= 1. || change.sidebar != shared.sidebar() {
            *slot = None;
            return None;
        }
        let width = shared.size.get().width as f32 - (change.sidebar * scale).round();
        let progress = 1. - (1. - t).powi(3);
        let shape = [0., width, 0., progress];
        Some((&slot.as_ref()?.picture, shape))
    }
}

impl Compositor {
    pub fn end_transition(&self) {
        self.0.transition.borrow_mut().take();
    }

    pub fn transitioning(&self) -> bool {
        self.0.transition.borrow().is_some()
    }

    pub fn transition(&self, duration: Duration) {
        self.end_transition();
        let shared = &self.0;
        if duration.is_zero() || shared.awaiting_page.get() || shared.sidebar.get().moving(shared.clock.now()) {
            return;
        }
        let layers = shared.layers.borrow();
        let Some((page, _)) = layers.iter().find(|(_, role)| role.get() == Some(Role::Page)) else { return };
        // Include OpenGL's stencil attachment in the temporary layer budget.
        let size = page.size.get();
        if 5 * u64::from(size.width) * u64::from(size.height) > 96 * 1024 * 1024
            || !WindowInner::from_pub(&page.window).active_popups().is_empty() {
            return;
        }
        let Some(picture) = page.gpu.take_picture() else { return };
        page.dirty.set(true);
        shared.transition.replace(Some(Transition { picture, start: None, duration, sidebar: shared.sidebar() }));
        super::redraw(shared);
    }

    pub fn arrow_progress(distance: f32) -> f32 {
        (distance / (wheel::PIXELS - wheel::SLOP)).clamp(-1., 1.)
    }
}
