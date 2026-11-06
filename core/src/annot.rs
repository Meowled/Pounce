//! Annotations as data, in image pixels, before they are baked into the picture (Editor.cs tools).

/// The five annotation colours (Theme.Palette): Red, Yellow, Green, Blue, White.
pub const SWATCHES: [[u8; 3]; 5] = [[0xff, 0x61, 0x61], [0xff, 0xc5, 0x33], [0x59, 0xd4, 0x99], [0x57, 0xc1, 0xff], [0xff, 0xff, 0xff]];

/// `u` is the annotation unit (screen-sized at the current zoom: `S / viewScale`).
#[derive(Clone, Debug, PartialEq)]
pub enum Annot {
    Arrow { from: (f32, f32), to: (f32, f32), color: [u8; 3], u: f32 },
    Box { r: [f32; 4], color: [u8; 3], u: f32 },
    Highlight { r: [f32; 4], color: [u8; 3] },
    Callout { at: (f32, f32), text: String, color: [u8; 3], u: f32 },
    Step { c: (f32, f32), n: u32, color: [u8; 3], u: f32 },
    RedactBar { r: [f32; 4] },
}

impl Annot {
    /// Too small to mean anything: an arrow of 4u or less, a box or highlight of 2 px or less either way, blank text.
    pub fn accepts(&self) -> bool {
        let big = |r: &[f32; 4]| r[2].abs() > 2.0 && r[3].abs() > 2.0;
        match self {
            Annot::Arrow { from, to, u, .. } => ((to.0 - from.0).powi(2) + (to.1 - from.1).powi(2)).sqrt() > 4.0 * u,
            Annot::Box { r, .. } | Annot::Highlight { r, .. } | Annot::RedactBar { r } => big(r),
            Annot::Callout { text, .. } => !text.trim().is_empty(),
            Annot::Step { .. } => true,
        }
    }
}

/// Readable text on top of a colour (Theme.On): black on light colours, white on dark.
pub fn ink_on(c: [u8; 3]) -> [u8; 3] {
    if c[0] as f32 * 0.299 + c[1] as f32 * 0.587 + c[2] as f32 * 0.114 > 150.0 { [0, 0, 0] } else { [255, 255, 255] }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_rules() {
        let red = SWATCHES[0];
        assert!(Annot::Arrow { from: (0.0, 0.0), to: (9.0, 0.0), color: red, u: 2.0 }.accepts());
        assert!(!Annot::Arrow { from: (0.0, 0.0), to: (8.0, 0.0), color: red, u: 2.0 }.accepts(), "needs more than 4u");
        assert!(Annot::Box { r: [0.0, 0.0, 3.0, 3.0], color: red, u: 1.0 }.accepts());
        assert!(!Annot::Box { r: [0.0, 0.0, 2.0, 30.0], color: red, u: 1.0 }.accepts(), "more than 2 px each way");
        assert!(!Annot::Highlight { r: [0.0, 0.0, 30.0, 1.0], color: red }.accepts());
        assert!(!Annot::Callout { at: (1.0, 1.0), text: "  \t".into(), color: red, u: 1.0 }.accepts(), "blank text dropped");
        assert!(Annot::Callout { at: (1.0, 1.0), text: "hi".into(), color: red, u: 1.0 }.accepts());
        assert!(Annot::Step { c: (1.0, 1.0), n: 1, color: red, u: 1.0 }.accepts());
    }

    #[test]
    fn ink_on_rules() {
        assert_eq!(ink_on([255, 255, 255]), [0, 0, 0]);
        assert_eq!(ink_on(SWATCHES[0]), [255, 255, 255]); // red: 0.299*255 + 0.587*97 + 0.114*97 = 144 -> white ink
        assert_eq!(ink_on(SWATCHES[1]), [0, 0, 0]); // yellow
    }
}
