//! What the window's last frames changed, for frames that draw no more than that: where the CPU draws, a whole
//! window for each step of the playing bars keeps cores busy.

use i_slint_core::partial_renderer::DirtyRegion;
use slint::PhysicalSize;

/// What each of the last frames changed (logical pixels of the window), the newest first; None: all of it.
#[derive(Default)]
pub(super) struct Changed([Option<DirtyRegion>; 4]);

impl Changed {
    /// Adds the frame drawn now.
    pub(super) fn add(&mut self, region: Option<DirtyRegion>) {
        self.0.rotate_right(1);
        self.0[0] = region;
    }

    /// What to draw into a buffer that still holds the frame `age` before the one added last (0: it holds
    /// nothing); None: all of the window.
    pub(super) fn since(&self, age: u32) -> Option<DirtyRegion> {
        let frames = self.0.get(..age as usize).filter(|frames| !frames.is_empty())?;
        frames.iter().try_fold(DirtyRegion::default(), |all, frame| Some(all.union(frame.as_ref()?)))
    }
}

/// `region` as OpenGL counts a window of `size`, from its bottom left: x, y, width and height of each part, with
/// the pixels around it too, as a layer can lie between pixels.
pub(super) fn pixels(region: &DirtyRegion, scale: f32, size: PhysicalSize) -> impl Iterator<Item = [i32; 4]> + '_ {
    let (w, h) = (size.width as i32, size.height as i32);
    region.iter().filter_map(move |part| {
        let (min, max) = (part.min * scale, part.max * scale);
        let (left, right) = ((min.x.floor() as i32 - 1).max(0), (max.x.ceil() as i32 + 1).min(w));
        let (top, bottom) = ((min.y.floor() as i32 - 1).max(0), (max.y.ceil() as i32 + 1).min(h));
        (left < right && top < bottom).then_some([left, h - bottom, right - left, bottom - top])
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use i_slint_core::lengths::LogicalRect;

    fn region(x: f32, y: f32, w: f32, h: f32) -> DirtyRegion {
        let mut region = DirtyRegion::default();
        region.add_rect(LogicalRect::new([x, y].into(), [w, h].into()));
        region
    }

    /// The playing bars of a row and of the queue beside it, four each: what lies between them stays as it is
    /// (`vendor/i-slint-core/NORI.md`).
    #[test]
    fn small_changes_far_apart_repaint_no_page_between() {
        let mut region = DirtyRegion::default();
        let mut bars = Vec::new();
        for (x, y) in [(270.0, 400.0), (1600.0, 230.0)] {
            for bar in 0..4 {
                let rect = LogicalRect::new([x + 5.0 * bar as f32, y].into(), [3.0, 16.0].into());
                region.add_rect(rect);
                bars.push(rect.to_box2d());
            }
        }
        for bar in bars {
            assert!(region.iter().any(|part| part.contains_box(&bar)), "missing {bar:?} in {region:?}");
        }
        let area: f32 = region.iter().map(|part| part.area()).sum();
        assert!(area < 700.0, "{region:?}");
    }

    /// An older buffer lacks what the frames since changed as well; one frame drawn whole, or one no longer
    /// known, and it is drawn whole.
    #[test]
    fn a_buffer_catches_up_on_every_frame_since_it_was_shown() {
        let size = PhysicalSize::new(100, 100);
        let mut changed = Changed::default();
        let parts = |changed: &Changed, age| changed.since(age).map(|r| pixels(&r, 1.0, size).collect::<Vec<_>>());
        changed.add(None);
        changed.add(Some(region(10.0, 10.0, 8.0, 8.0)));
        changed.add(Some(region(50.0, 60.0, 8.0, 8.0)));
        assert_eq!(parts(&changed, 0), None);
        assert_eq!(parts(&changed, 1), Some(vec![[49, 31, 10, 10]]));
        assert_eq!(parts(&changed, 2), Some(vec![[49, 31, 10, 10], [9, 81, 10, 10]]));
        assert_eq!(parts(&changed, 3), None);
        assert_eq!(parts(&changed, 9), None);
        changed.add(Some(DirtyRegion::default()));
        assert_eq!(parts(&changed, 1), Some(vec![]));
        // At 150 %, and at the window's edges.
        assert_eq!(pixels(&region(3.0, 0.0, 200.0, 5.0), 1.5, size).collect::<Vec<_>>(), [[3, 91, 97, 9]]);
    }
}
