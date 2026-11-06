//! Rectangles in physical pixels (virtual-screen coordinates).

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct RectI { pub l: i32, pub t: i32, pub r: i32, pub b: i32 }

/// Puts a new window where it belongs: nothing on the first pass (it paints off-screen first: no flash), then at
/// the wanted rect, then a few passes of re-checking in case winit rescaled it for a monitor of another DPI; after
/// that the user owns its size and place. The wanted rect is worked out once, when placing.
#[derive(Default)]
pub struct Placement { pass: u8, want: Option<RectI> }

impl Placement {
    /// The rect to put the window at on this pass, if any.
    pub fn step(&mut self, current: RectI, want: impl FnOnce() -> RectI) -> Option<RectI> {
        self.pass = self.pass.saturating_add(1);
        if self.pass < 2 || self.pass > 6 { return None; }
        let w = *self.want.get_or_insert_with(want);
        (current != w).then_some(w)
    }
    pub fn settled(&self) -> bool { self.pass > 6 }
    pub fn placed(&self) -> bool { self.pass >= 2 }
}

impl RectI {
    pub fn w(&self) -> i32 { self.r - self.l }
    pub fn h(&self) -> i32 { self.b - self.t }
    pub fn contains(&self, x: i32, y: i32) -> bool { x >= self.l && x < self.r && y >= self.t && y < self.b }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placement_waits_a_paint_then_places_then_lets_go() {
        let want = RectI { l: 10, t: 10, r: 110, b: 60 };
        let other = RectI { l: -32000, t: -32000, r: -31900, b: -31950 };
        let mut p = Placement::default();
        assert_eq!(p.step(other, || want), None, "pass 1 paints off-screen");
        assert_eq!(p.step(other, || want), Some(want), "pass 2 places it");
        assert_eq!(p.step(want, || other), None, "already right; the wanted rect is fixed at placing");
        let rescaled = RectI { l: 10, t: 10, r: 135, b: 72 };
        assert_eq!(p.step(rescaled, || want), Some(want), "winit rescaled it for another DPI: put it back");
        for _ in 0..3 { p.step(want, || want); }
        assert_eq!(p.step(rescaled, || want), None, "later the user owns its size");
    }
}
