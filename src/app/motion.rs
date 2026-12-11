//! Motion: short ease-out tweens (90–150 ms) and smooth wheel scrolling.
//! A frame timer runs only while something is moving.

use std::time::Instant;

/// A value easing toward a target; retargeting starts from the current
/// value so interrupted animations never jump.
#[derive(Debug, Clone, Copy)]
pub struct Tween {
    from: f32,
    to: f32,
    start: Instant,
    secs: f32,
}

impl Tween {
    pub fn new(value: f32) -> Self {
        Self { from: value, to: value, start: Instant::now(), secs: 0.0 }
    }

    fn progress(&self) -> f32 {
        if self.secs <= 0.0 {
            return 1.0;
        }
        (self.start.elapsed().as_secs_f32() / self.secs).clamp(0.0, 1.0)
    }

    pub fn value(&self) -> f32 {
        let t = self.progress();
        let eased = 1.0 - (1.0 - t).powi(3); // ease-out cubic
        self.from + (self.to - self.from) * eased
    }

    pub fn done(&self) -> bool {
        self.progress() >= 1.0
    }

    /// Head toward `target` over `secs`; returns the current value.
    pub fn to(&mut self, target: f32, secs: f32) -> f32 {
        if (self.to - target).abs() > f32::EPSILON {
            *self = Self { from: self.value(), to: target, start: Instant::now(), secs };
        }
        self.value()
    }

    /// Jump (no animation), e.g. when an overlay closes.
    pub fn set(&mut self, value: f32) {
        *self = Self::new(value);
    }

    /// Restart from `from` toward `to` (an overlay just opened).
    pub fn restart(&mut self, from: f32, to: f32, secs: f32) {
        *self = Self { from, to, start: Instant::now(), secs };
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Motion {
    pub rail: Tween,
    pub bar: Tween,
    pub menu: Tween,
    pub find: Tween,
    pub drop: Tween,
    /// Smooth wheel scrolling: pixels still to scroll (focused editor).
    pub scroll_pending: f32,
    pub last_frame: Instant,
    /// Overlay state seen on the previous frame (to detect openings).
    pub bar_was_open: bool,
    pub menu_was_open: bool,
}

impl Default for Motion {
    fn default() -> Self {
        Self {
            rail: Tween::new(0.0),
            bar: Tween::new(0.0),
            menu: Tween::new(0.0),
            find: Tween::new(0.0),
            drop: Tween::new(0.0),
            scroll_pending: 0.0,
            last_frame: Instant::now(),
            bar_was_open: false,
            menu_was_open: false,
        }
    }
}

impl Motion {
    pub fn animating(&self) -> bool {
        !(self.rail.done() && self.bar.done() && self.menu.done() && self.find.done() && self.drop.done())
            || self.scroll_pending.abs() > 0.5
    }

    /// Consume part of the pending scroll for this frame (exponential
    /// approach, ~120 ms to settle).
    pub fn scroll_step(&mut self) -> f32 {
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32().min(0.05);
        self.last_frame = now;
        if self.scroll_pending.abs() <= 0.5 {
            let rest = self.scroll_pending;
            self.scroll_pending = 0.0;
            return rest;
        }
        let k = 1.0 - (-dt * 22.0).exp();
        let step = self.scroll_pending * k.max(0.15);
        self.scroll_pending -= step;
        step
    }
}

pub const RAIL_SECS: f32 = 0.14;
pub const OVERLAY_SECS: f32 = 0.11;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tween_reaches_target_and_retargets_smoothly() {
        let mut t = Tween::new(0.0);
        assert_eq!(t.to(1.0, 0.0), 1.0);
        let mut u = Tween::new(0.0);
        u.to(1.0, 10.0);
        let v = u.value();
        u.to(0.0, 10.0);
        assert!((u.value() - v).abs() < 0.01, "retarget must not jump");
    }
}
