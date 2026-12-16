//! Vertical navigation in logical units. The renderer supplies the content and
//! viewport heights after layout; no window handles or timers are required.

#[derive(Default, Debug, Clone, Copy)]
pub struct Viewport {
    offset: f32,
    limit: f32,
    height: f32,
}

impl Viewport {
    pub fn offset(self) -> f32 {
        self.offset
    }

    pub fn limit(self) -> f32 {
        self.limit
    }

    /// A true result means this frame was drawn at a stale offset: discard
    /// its hit targets and draw once more at the corrected position.
    pub fn layout(&mut self, content: f32, height: f32) -> bool {
        self.height = height.max(0.0);
        self.limit = (content - self.height).max(0.0);
        self.move_to(self.offset)
    }

    pub fn scroll(&mut self, delta: f32) -> bool {
        self.move_to(self.offset + delta)
    }

    /// Reveal a control whose top is relative to the currently drawn view.
    /// Prefer the top of oversized controls so successive frames cannot
    /// oscillate between two impossible alignments.
    pub fn reveal(&mut self, top: f32, height: f32) -> bool {
        let bottom = top + height;
        if top < 0.0 || height > self.height {
            self.scroll(top)
        } else if bottom > self.height {
            self.scroll(bottom - self.height)
        } else {
            false
        }
    }

    pub fn page(&mut self, forward: bool) -> bool {
        self.scroll(if forward { self.height } else { -self.height })
    }

    pub fn edge(&mut self, end: bool) -> bool {
        self.move_to(if end { self.limit } else { 0.0 })
    }

    fn move_to(&mut self, offset: f32) -> bool {
        let next = offset.clamp(0.0, self.limit);
        let changed = next != self.offset;
        self.offset = next;
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revealing_controls_moves_minimally_without_oscillating() {
        let mut view = Viewport::default();
        view.layout(1200.0, 400.0);
        assert!(!view.reveal(10.0, 30.0));
        assert!(view.reveal(380.0, 45.0));
        assert_eq!(view.offset(), 25.0);
        assert!(!view.reveal(355.0, 45.0));
        assert!(view.reveal(-15.0, 45.0));
        assert_eq!(view.offset(), 10.0);
        assert!(view.reveal(100.0, 550.0));
        assert!(!view.reveal(0.0, 550.0));
        assert_eq!(view.offset(), 110.0);
        assert!(view.reveal(900.0, 700.0));
        assert_eq!(view.offset(), view.limit());
        assert!(!view.reveal(210.0, 700.0));
    }

    #[test]
    fn layout_correction_requires_only_one_extra_frame() {
        let mut v = Viewport::default();
        assert!(!v.layout(1040.0, 400.0));
        assert!(v.edge(true));
        assert_eq!(v.offset(), 640.0);
        assert!(v.layout(1040.0, 800.0));
        assert_eq!(v.offset(), 240.0);
        assert!(!v.layout(1040.0, 800.0));
        assert!(v.layout(100.0, 800.0));
        assert_eq!((v.offset(), v.limit()), (0.0, 0.0));
        assert!(!v.page(true));
    }

    #[test]
    fn page_and_wheel_moves_stop_at_both_edges() {
        let mut v = Viewport::default();
        assert!(!v.page(false));
        v.layout(1200.5, 400.0);
        assert!(v.scroll(0.25));
        assert!(v.page(true));
        assert_eq!(v.offset(), 400.25);
        assert!(v.page(true));
        assert!(v.page(true));
        assert_eq!(v.offset(), 800.5);
        assert!(!v.scroll(20.0));
        assert!(v.page(false));
        assert_eq!(v.offset(), 400.5);
        assert!(v.edge(false));
        assert!(!v.scroll(-50.0));
    }
}
