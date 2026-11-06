//! Smooth motion for windows opening and closing (user critique 2026-11-04: "nice motion when opening").

/// Cubic ease-out: fast start, gentle landing. `t` is clamped to 0..1.
pub fn ease_out(t: f32) -> f32 { let u = 1.0 - t.clamp(0.0, 1.0); 1.0 - u * u * u }

/// How long a window takes to open, close, and the panel to grow or tuck (user 2026-11-05: the first 160 ms "too
/// fast and can look buggy").
pub const OPEN_MS: u64 = 240;
pub const CLOSE_MS: u64 = 160;
pub const PANEL_MS: u64 = 280;

/// A window `ms` into opening: (opacity 0 to 1, how far it still sits below its place 1 to 0), eased out.
pub fn opening(ms: u64) -> (f32, f32) { let k = ease_out(ms as f32 / OPEN_MS as f32); (k, 1.0 - k) }

/// A window `ms` into closing: (opacity 1 to 0, how far it has dropped 0 to 1), eased in: it leaves gently, then goes.
pub fn closing(ms: u64) -> (f32, f32) { let t = (ms as f32 / CLOSE_MS as f32).clamp(0.0, 1.0); let k = t * t; (1.0 - k, k) }

/// A rectangle [l, t, r, b] moving from `from` to `to` over `dur_ms`, starting at `start_ms`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tween { pub from: [i32; 4], pub to: [i32; 4], pub start_ms: u64, pub dur_ms: u64 }

impl Tween {
    pub fn at(&self, now_ms: u64) -> [i32; 4] {
        let t = if self.dur_ms == 0 { 1.0 } else { now_ms.saturating_sub(self.start_ms) as f32 / self.dur_ms as f32 };
        let k = ease_out(t);
        std::array::from_fn(|i| (self.from[i] as f32 + (self.to[i] - self.from[i]) as f32 * k).round() as i32)
    }
    pub fn done(&self, now_ms: u64) -> bool { now_ms >= self.start_ms + self.dur_ms }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ease_out_ends() {
        assert_eq!(ease_out(0.0), 0.0);
        assert_eq!(ease_out(1.0), 1.0);
        assert_eq!(ease_out(2.0), 1.0);
        assert_eq!(ease_out(-1.0), 0.0);
        assert!(ease_out(0.5) > 0.5, "ease-out is past halfway at half time: {}", ease_out(0.5));
    }

    #[test]
    fn open_and_close_curves() {
        assert_eq!(opening(0), (0.0, 1.0), "invisible, below its place");
        assert_eq!(opening(OPEN_MS), (1.0, 0.0), "landed");
        assert_eq!(opening(OPEN_MS * 3), (1.0, 0.0));
        let (o, d) = opening(OPEN_MS / 2);
        assert!(o > 0.5 && (o + d - 1.0).abs() < 1e-6, "eased out: mostly there at half time");
        assert_eq!(closing(0), (1.0, 0.0));
        assert_eq!(closing(CLOSE_MS), (0.0, 1.0));
        assert!(closing(CLOSE_MS / 2).0 > 0.5, "eased in: still mostly visible at half time");
        let steps: Vec<f32> = (0..=OPEN_MS).step_by(16).map(|t| opening(t).0).collect();
        assert!(steps.windows(2).all(|w| w[1] >= w[0]), "never flickers back");
    }

    #[test]
    fn tween_midpoint_and_end() {
        let t = Tween { from: [100, 100, 152, 152], to: [0, 0, 152, 152], start_ms: 1000, dur_ms: 160 };
        assert_eq!(t.at(900), [100, 100, 152, 152], "before it starts");
        let mid = t.at(1080);
        assert!(mid[0] < 50 && mid[0] > 0, "{mid:?}");
        assert_eq!(mid[2], 152, "the anchored edge doesn't move");
        assert_eq!(t.at(1160), [0, 0, 152, 152]);
        assert!(!t.done(1159) && t.done(1160));
    }
}
