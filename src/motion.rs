//! Scroll positions are logical pixels. Only the visible slice is painted.
use super::*;
type Popup = (i32, i32, u8);

#[derive(Default)]
pub struct Motion {
    pub offset: f64,
    pub review_offset: f64,
    goal: Option<f64>,
    tick: Option<Instant>,
    pub closing: Option<Popup>,
    menu_start: Option<Instant>,
    pub opacity: f32,
}
fn approach(pos: f64, goal: f64, seconds: f64) -> f64 {
    let gap = (goal - pos) * (-seconds / 0.048).exp();
    if gap.abs() < 0.25 { goal } else { goal - gap }
}
fn animations() -> bool {
    let mut on = 1i32;
    unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            (&mut on as *mut i32).cast(),
            0,
        );
    }
    on != 0
}
impl Motion {
    pub fn idle(&self) -> bool {
        self.goal.is_none() && self.menu_start.is_none()
    }
    pub fn freeze(&mut self) {
        self.goal = None;
        self.tick = None;
    }
    pub fn stop(&mut self) {
        self.freeze();
        self.offset = 0.;
    }
    pub fn transition(&mut self, old: Option<Popup>, new: Option<Popup>, allowed: bool) {
        if new.is_some() {
            self.freeze();
        }
        self.closing = None;
        self.menu_start = None;
        self.opacity = 1.;
        if allowed && animations() {
            if new.is_none() {
                self.closing = old;
            } else {
                self.opacity = 0.28;
            }
            self.menu_start = Some(Instant::now());
        }
    }
}
impl Ui {
    pub fn reset_scroll(&mut self) {
        self.top = 0;
        self.motion.stop();
    }
    fn pitch(&self) -> f64 {
        if self.review.is_some() {
            23.
        } else if self.page < 3 {
            paint::PITCH as f64
        } else {
            40.
        }
    }
    fn max_scroll(&self) -> f64 {
        if let Some(r) = &self.review {
            return r.limit as f64 * 23.;
        }
        self.count().saturating_sub(self.visible.max(1)) as f64 * self.pitch()
    }
    fn set_scroll(&mut self, pos: f64) {
        let pitch = self.pitch();
        let index = (pos / pitch).floor() as usize;
        let offset = pos - index as f64 * pitch;
        if let Some(r) = &mut self.review {
            r.scroll = index;
            self.motion.review_offset = offset;
        } else {
            self.top = index;
            self.motion.offset = offset;
        }
    }
    fn scroll_position(&self) -> f64 {
        match &self.review {
            Some(r) => r.scroll as f64 * 23. + self.motion.review_offset,
            None => self.top as f64 * self.pitch() + self.motion.offset,
        }
    }
    pub fn wheel(&mut self, delta: i16, rows: usize) -> bool {
        let pitch = self.pitch();
        let pos = self.scroll_position();
        let step = -f64::from(delta) * rows as f64 * pitch / 120.;
        let base = self
            .motion
            .goal
            .filter(|g| (*g - pos) * step > 0.)
            .unwrap_or(pos);
        let goal = (base + step).clamp(0., self.max_scroll());
        if goal == pos {
            self.motion.freeze();
            return false;
        }
        // Precision devices supply their own inertia. Preserve subpixel deltas.
        if delta % 120 != 0 || !animations() {
            self.motion.goal = None;
            self.set_scroll(goal);
        } else {
            self.motion.goal = Some(goal);
            self.motion.tick = Some(Instant::now());
            self.set_scroll(approach(pos, goal, 0.008));
        }
        true
    }
    pub fn advance(&mut self) {
        let now = Instant::now();
        if let Some(goal) = self.motion.goal {
            let goal = goal.min(self.max_scroll());
            let pos = self.scroll_position();
            let elapsed = now
                .duration_since(self.motion.tick.replace(now).unwrap_or(now))
                .as_secs_f64();
            let next = approach(pos, goal, elapsed);
            self.set_scroll(next);
            if next == goal {
                self.motion.goal = None;
            }
        }
        if let Some(start) = self.motion.menu_start {
            let closing = self.motion.closing.is_some();
            let t = (now.duration_since(start).as_secs_f32() / if closing { 0.082 } else { 0.124 })
                .min(1.);
            self.motion.opacity = if closing {
                (1. - t).powi(2)
            } else {
                1. - 0.72 * (1. - t).powi(3)
            };
            if t >= 1. {
                self.motion.closing = None;
                self.motion.menu_start = None;
            }
        }
    }
}
#[test]
fn frame_independent() {
    let a = approach(0., 126., 0.032);
    let b = approach(approach(0., 126., 0.016), 126., 0.016);
    assert!((a - b).abs() < 1e-8);
    assert_eq!(approach(126., 0., 1.), 0.);
    assert!(Motion::default().idle());
}
