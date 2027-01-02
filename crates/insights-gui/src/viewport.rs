//! Viewport arithmetic shared by the timeline and both comparison tracks.
//! Signed presentation bounds allow empty space before the start of either recording.
pub(crate) const DEFAULT_LIVE_WINDOW_NS: u64 = 5_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimelineViewport {
    world: (u64, u64),
    limits: (i128, i128),
    visible: (i128, i128),
    // Empty live workspaces start fitted. Only explicit navigation selects a
    // fixed zoom, even when the first real batch spans just a few microseconds.
    live_fit: bool,
    width_px: f32,
    crosshair_px: Option<f32>,
    measure: Option<(i128, i128)>,
}

impl TimelineViewport {
    pub fn new(start: u64, end: u64, width_px: f32) -> Self {
        let start = start.min(u64::MAX - 1);
        let end = end.max(start + 1);
        let limits = (i128::from(start), i128::from(end));
        Self {
            world: (start, end),
            limits,
            visible: limits,
            live_fit: end - start <= 1,
            width_px: width_px.max(1.),
            crosshair_px: None,
            measure: None,
        }
    }
    fn clamp_interval(self, (lo, hi): (i128, i128)) -> (u64, u64) {
        let clamp = |t: i128| t.clamp(self.world.0 as i128, self.world.1 as i128) as u64;
        (clamp(lo), clamp(hi))
    }
    pub fn visible_range(self) -> (u64, u64) {
        self.clamp_interval(self.visible)
    }
    pub(crate) fn axis(self) -> (i128, i128) {
        self.visible
    }
    pub fn set_width(&mut self, width: f32) {
        let width = width.max(1.);
        self.crosshair_px = self.crosshair_px.map(|x| x / self.width_px * width);
        self.width_px = width;
    }
    pub(crate) fn set_limits(&mut self, limits: Option<(i128, i128)>) {
        self.limits = limits.unwrap_or((self.world.0 as i128, self.world.1 as i128));
        self.clamp_axis(self.visible.0, self.visible.1);
    }
    pub(crate) fn set_axis(&mut self, start: i128, end: i128) {
        self.live_fit = false;
        self.clamp_axis(start, end);
    }
    fn clamp_axis(&mut self, start: i128, end: i128) {
        let (lo, hi) = self.limits;
        let span = (end - start).clamp(1, hi - lo);
        let start = start.clamp(lo, hi - span);
        self.visible = (start, start + span);
    }
    pub(crate) fn mirror(&mut self, source: Self, delta: i128) {
        self.live_fit = source.live_fit;
        self.clamp_axis(source.visible.0 + delta, source.visible.1 + delta);
        self.measure = source.measure.map(|(a, b)| (a + delta, b + delta));
        self.crosshair_px = source
            .crosshair_px
            .map(|x| x / source.width_px * self.width_px);
    }
    pub fn pan_pixels(&mut self, delta: f32) {
        let shift =
            (delta as f64 / self.width_px as f64 * self.visible_duration() as f64).round() as i128;
        self.set_axis(self.visible.0 + shift, self.visible.1 + shift);
    }
    pub fn pan_fraction(&mut self, fraction: f64) {
        if fraction == 0.0 || !fraction.is_finite() {
            return;
        }
        let duration = self.visible.1 - self.visible.0;
        let mut shift = (fraction * duration as f64).round() as i128;
        if shift == 0 {
            shift = if fraction > 0.0 { 1 } else { -1 };
        }
        self.set_axis(self.visible.0 + shift, self.visible.1 + shift);
    }
    pub fn pan_to_start(&mut self, start: u64) {
        self.set_axis(
            start as i128,
            start as i128 + self.visible.1 - self.visible.0,
        );
    }
    pub fn zoom_centered(&mut self, factor: f64) {
        self.zoom_at_ratio(0.5, factor);
    }
    pub(crate) fn zoom_at_ratio(&mut self, ratio: f64, factor: f64) {
        let duration = self.visible.1 - self.visible.0;
        let clamped_factor = factor.clamp(0.1, 10.);
        let raw = (duration as f64 * clamped_factor).round() as i128;
        let stepped = if clamped_factor > 1.0 {
            raw.max(duration + 1)
        } else if clamped_factor < 1.0 {
            raw.min(duration.saturating_sub(1))
        } else {
            raw
        };
        let next = stepped.clamp(1, self.limits.1 - self.limits.0);
        let start = self.visible.0 + ((duration - next) as f64 * ratio).round() as i128;
        self.set_axis(start, start + next);
    }
    pub fn focus_range(&mut self, start: u64, end: u64, padding_ratio: f64) {
        let lo = start.min(end) as i128;
        let hi = (start.max(end) as i128).max(lo + 1);
        let pad = ((hi - lo) as f64 * padding_ratio.max(0.)).round() as i128;
        self.set_axis(lo - pad, hi + pad);
    }
    /// Keep a measured frame in view (including shared-axis margins) when
    /// focusing a sample, or show 5 ms on each side.
    pub(crate) fn focus_sample(&mut self, timestamp_ns: u64) {
        let point = i128::from(timestamp_ns);
        if self
            .measure
            .is_some_and(|(lo, hi)| (lo..hi).contains(&point))
        {
            self.focus_measure();
        } else {
            self.set_axis(point - 5_000_000, point + 5_000_000);
        }
    }

    pub(crate) fn focus_measure(&mut self) {
        if let Some((lo, hi)) = self.measure {
            let pad = (hi - lo) / 5;
            self.set_axis(lo - pad, hi + pad);
        }
    }
    pub fn reset(&mut self) {
        self.visible = self.limits;
        self.live_fit = self.limits.1 - self.limits.0 <= i128::from(DEFAULT_LIVE_WINDOW_NS);
        self.crosshair_px = None;
        self.measure = None;
    }

    pub(crate) fn set_world(&mut self, start: u64, end: u64) {
        let start = start.min(u64::MAX - 1);
        let end = end.max(start + 1);
        self.world = (start, end);
    }

    /// Apply new bounds in primary coordinates. A late event can move the
    /// local origin without moving the user's measurement on the shared axis.
    pub(crate) fn update_live_limits(
        &mut self,
        limits: (i128, i128),
        shift: i128,
        live_tails: Option<(i128, i128)>,
    ) {
        let (lo, hi) = self.visible;
        let span = hi - lo;
        let near_tail = self.limits.1 - hi <= span / 20;
        self.measure = self.measure.map(|(a, b)| (a + shift, b + shift));
        self.limits = limits;
        if self.live_fit {
            // A late connection can put an entire stream outside the default
            // window. Grow in five-second steps with one second of context
            // at the earlier tail. Require three seconds before shrinking
            // again so staggered batches don't keep flipping the zoom.
            let (first, last) = live_tails.unwrap_or((limits.1, limits.1));
            let step = i128::from(DEFAULT_LIVE_WINDOW_NS);
            let round_up = |ns: i128| (ns + step - 1) / step * step;
            let gap = last - first;
            let width =
                round_up(span).clamp(round_up(gap + 1_000_000_000), round_up(gap + 3_000_000_000));
            self.clamp_axis(last - width, last);
        } else if near_tail {
            self.clamp_axis(limits.1 - span, limits.1);
        } else {
            self.clamp_axis(lo + shift, hi + shift);
        }
    }
    pub fn set_measure_range(&mut self, range: Option<(u64, u64)>) {
        self.measure = range.map(|(a, b)| (a.min(b) as i128, a.max(b) as i128));
    }
    /// Keep pointer gestures in presentation coordinates. Clipping here would
    /// discard valid parts of a selection on other, longer recordings.
    pub(crate) fn measure_axis(&mut self, a: i128, b: i128) {
        self.measure = Some((a.min(b), a.max(b)));
    }
    pub(crate) fn measured_axis(self) -> Option<(i128, i128)> {
        self.measure.filter(|(a, b)| a < b)
    }
    pub fn measure_range(self) -> Option<(u64, u64)> {
        self.measure
            .map(|r| self.clamp_interval(r))
            .filter(|(a, b)| a < b)
    }
    pub(crate) fn time_on_axis(self, x: f32) -> i128 {
        self.visible.0
            + ((x as f64 / self.width_px as f64).clamp(0., 1.) * self.visible_duration() as f64)
                .round() as i128
    }
    /// Hit testing uses a half-open data area. Check the pixel before
    /// rounding the time so even the last half of a 1 ns view is usable.
    pub(crate) fn local_time_at(self, x: f32) -> Option<u64> {
        let (lo, hi) = self.visible_range();
        if !(self.project(lo.into())..self.project(hi.into())).contains(&x) {
            return None;
        }
        Some(self.timestamp_at(x).min(hi - 1))
    }
    pub fn timestamp_at(self, x: f32) -> u64 {
        self.time_on_axis(x)
            .clamp(self.world.0 as i128, self.world.1 as i128) as u64
    }
    pub(crate) fn project(self, t: i128) -> f32 {
        ((t - self.visible.0) as f64 / self.visible_duration() as f64 * self.width_px as f64) as f32
    }
    pub fn x_at(self, ns: u64) -> Option<f32> {
        (self.visible.0..=self.visible.1)
            .contains(&(ns as i128))
            .then(|| self.project(ns as i128))
    }
    pub fn world_start(self) -> u64 {
        self.world.0
    }
    pub fn world_end(self) -> u64 {
        self.world.1
    }
    pub fn world_duration(self) -> u64 {
        self.world.1 - self.world.0
    }
    pub fn visible_duration(self) -> u64 {
        (self.visible.1 - self.visible.0).min(u64::MAX as i128) as u64
    }
    pub fn width_px(self) -> f32 {
        self.width_px
    }
    pub fn crosshair(self) -> Option<f32> {
        self.crosshair_px
    }
    /// A mirrored pointer can be visible before or after this recording.
    pub(crate) fn local_crosshair(self) -> Option<u64> {
        self.local_time_at(self.crosshair_px?)
    }
    pub fn set_crosshair(&mut self, x: Option<f32>) {
        self.crosshair_px = x.map(|x| x.clamp(0., self.width_px));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_keeps_center_and_pan_stays_inside_world() {
        let mut viewport = TimelineViewport::new(0, 1_000, 100.0);
        viewport.zoom_centered(0.5);
        assert_eq!(viewport.visible_range(), (250, 750));
        viewport.pan_pixels(100.0);
        assert_eq!(viewport.visible_range(), (500, 1_000));
        viewport.pan_pixels(-1_000.0);
        assert_eq!(viewport.visible_range(), (0, 500));
    }

    #[test]
    fn crosshair_is_clamped_to_viewport() {
        let mut viewport = TimelineViewport::new(0, 100, 80.0);
        viewport.set_crosshair(Some(100.0));
        assert_eq!(viewport.crosshair(), Some(80.0));
        viewport.set_width(120.);
        assert_eq!(viewport.crosshair(), Some(120.0));
    }

    #[test]
    fn sample_focus_preserves_only_a_containing_frame() {
        let mut view = TimelineViewport::new(0, 100_000_000, 500.);
        view.set_measure_range(Some((18_000_000, 38_000_000)));
        view.focus_sample(19_000_000);
        assert_eq!(view.axis(), (14_000_000, 42_000_000));
        view.focus_sample(38_000_000);
        assert_eq!(view.axis(), (33_000_000, 43_000_000));
        view.focus_sample(0);
        assert_eq!(view.axis(), (0, 10_000_000));
        assert_eq!(view.measure_range(), Some((18_000_000, 38_000_000)));
    }

    #[test]
    fn pan_to_start_preserves_duration_and_clamps() {
        let mut viewport = TimelineViewport::new(0, 1_000, 100.0);
        viewport.focus_range(200, 400, 0.0);
        viewport.pan_to_start(500);
        assert_eq!(viewport.visible_range(), (500, 700));
        viewport.pan_to_start(950);
        assert_eq!(viewport.visible_range(), (800, 1_000));
    }

    #[test]
    fn aligned_windows_keep_offsets_and_blank_tails() {
        let mut a = TimelineViewport::new(0, 100, 200.);
        let mut b = TimelineViewport::new(300, 500, 200.);
        a.set_limits(Some((-60, 140)));
        a.set_axis(-30, 110);
        a.set_measure_range(Some((30, 70)));
        a.set_crosshair(Some(100.));
        b.mirror(a, 360);
        assert_eq!(a.visible_range(), (0, 100));
        assert_eq!(b.visible_range(), (330, 470));
        assert_eq!(a.x_at(0), b.x_at(360));
        assert_eq!(a.x_at(40), b.x_at(400));
        assert_eq!(b.measure_range(), Some((390, 430)));
        assert_eq!(b.crosshair(), Some(100.));
        a.zoom_at_ratio(0.25, 0.5);
        b.mirror(a, 360);
        assert_eq!(a.visible_duration(), b.visible_duration());
        assert_eq!(a.x_at(20), b.x_at(380));
        a.set_limits(None);
        assert_eq!(a.axis().0, 0);
    }

    #[test]
    fn one_nanosecond_source_has_no_hits_in_either_margin() {
        let mut view = TimelineViewport::new(0, 1, 300.);
        view.set_limits(Some((-1, 2)));
        view.reset();
        assert_eq!(view.local_time_at(99.9), None);
        assert_eq!(view.local_time_at(100.), Some(0));
        assert_eq!(view.local_time_at(199.9), Some(0));
        assert_eq!(view.local_time_at(200.), None);
        view.set_axis(-1, 0);
        assert_eq!(view.local_time_at(299.9), None);
    }

    #[test]
    fn zoom_and_pan_fraction_make_progress_at_single_nanosecond_window() {
        let mut vp = TimelineViewport::new(0, 100, 1000.0);
        vp.focus_range(50, 51, 0.0);
        assert_eq!(vp.visible_duration(), 1);

        // Zooming out from 1 ns / 2 ns / 3 ns with standard 1.18 wheel factor must never get stuck.
        vp.zoom_centered(1.18);
        assert!(vp.visible_duration() >= 2, "stuck at 1 ns");
        let after_first = vp.visible_duration();
        vp.zoom_centered(1.18);
        assert!(
            vp.visible_duration() > after_first,
            "stuck at {after_first} ns"
        );

        // Panning by a small fraction at 1 ns width must still move by at least 1 ns.
        vp.focus_range(50, 51, 0.0);
        vp.pan_fraction(0.2);
        assert_eq!(vp.visible_range(), (51, 52));
        vp.pan_fraction(-0.2);
        assert_eq!(vp.visible_range(), (50, 51));
    }

    #[test]
    fn live_sub_millisecond_history_stays_fixed_until_reset() {
        let mut view = TimelineViewport::new(0, 1_000_000, 200.);
        view.set_axis(100, 101);
        view.update_live_limits((0, 2_000_000), 0, None);
        assert_eq!(view.axis(), (100, 101));
        view.reset();
        view.update_live_limits((0, 3_000_000), 0, None);
        assert_eq!(view.axis(), (0, 3_000_000));
    }

    #[test]
    fn live_world_extension_follows_tail_only_when_requested() {
        let mut viewport = TimelineViewport::new(0, 0, 100.0);
        viewport.set_world(0, 50_000);
        viewport.update_live_limits((0, 50_000), 0, None);
        assert_eq!(viewport.axis(), (0, 50_000));
        viewport.set_world(0, 6_000_000_000);
        viewport.update_live_limits((0, 6_000_000_000), 0, None);
        assert_eq!(viewport.axis(), (1_000_000_000, 6_000_000_000));
        viewport.set_axis(5_900_000_000, 6_000_000_000);
        viewport.update_live_limits((0, 7_000_000_000), 0, None);
        assert_eq!(viewport.axis(), (6_900_000_000, 7_000_000_000));
        viewport.set_axis(50, 51);
        viewport.measure_axis(50, 51);
        viewport.update_live_limits((0, 8_000_000_000), 100, None);
        assert_eq!(viewport.axis(), (150, 151));
        assert_eq!(viewport.measured_axis(), Some((150, 151)));
    }

    #[test]
    fn live_follow_does_not_oscillate_when_batches_arrive_out_of_phase() {
        const SECOND: i128 = 1_000_000_000;
        let mut view = TimelineViewport::new(0, 1, 500.);
        let mut advance = |early: i128, late: i128| {
            view.update_live_limits((0, 60 * SECOND), 0, Some((early * SECOND, late * SECOND)));
            let (lo, hi) = view.axis();
            assert_eq!(hi, late * SECOND);
            (hi - lo) / SECOND
        };
        assert_eq!(advance(10, 13), 5);
        assert_eq!(advance(10, 15), 10);
        assert_eq!(advance(11, 15), 10);
        assert_eq!(advance(11, 16), 10);
        assert_eq!(advance(14, 16), 5);
    }
}
