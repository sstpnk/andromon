//! Feedback-driven quality with fast congestion response and slow recovery.
use andromon_net::ClientStats;
use std::time::{Duration, Instant};

const PROFILES: [(u32, u32); 6] = [
    (1500, 15),
    (2500, 20),
    (4000, 24),
    (6000, 30),
    (8000, 30),
    (12000, 30),
];

pub struct AdaptiveQuality {
    automatic: bool,
    ceiling: (u32, u32),
    current: (u32, u32),
    previous_counts: Option<(u64, u64)>,
    last_sample: Option<Instant>,
    last_change: Instant,
    bad_samples: u8,
    good_since: Option<Instant>,
}

impl AdaptiveQuality {
    pub fn new(now: Instant) -> Self {
        Self {
            automatic: false,
            ceiling: (12000, 30),
            current: (12000, 30),
            previous_counts: None,
            last_sample: None,
            last_change: now,
            bad_samples: 0,
            good_since: None,
        }
    }

    pub fn configure(&mut self, automatic: bool, bitrate: u32, fps: u32, now: Instant) {
        self.automatic = automatic;
        self.ceiling = (bitrate, fps);
        self.current = (bitrate, fps);
        self.previous_counts = None;
        self.last_sample = None;
        self.last_change = now;
        self.bad_samples = 0;
        self.good_since = None;
    }

    pub fn feedback(&mut self, stats: &ClientStats, now: Instant) -> Option<(u32, u32)> {
        if !self.automatic
            || self
                .last_sample
                .is_some_and(|last| now.duration_since(last) < Duration::from_secs(1))
        {
            return None;
        }
        self.last_sample = Some(now);
        let previous = self.previous_counts.replace((stats.decoded, stats.dropped));
        let decoded = previous.map_or(0, |p| stats.decoded.saturating_sub(p.0));
        let dropped = previous.map_or(0, |p| stats.dropped.saturating_sub(p.1));
        // A static desktop legitimately renders few frames; low FPS alone is not congestion.
        let loss = dropped > 0 && dropped.saturating_mul(50) > decoded.saturating_add(dropped);
        let severe = stats.queue_ms > 400.0 || stats.rtt_ms > 450.0 || dropped > 10;
        let bad = severe
            || loss
            || stats.queue_ms > 130.0
            || stats.rtt_ms > 180.0
            || stats.jitter_ms > 100.0;
        if bad {
            self.good_since = None;
            self.bad_samples = self.bad_samples.saturating_add(1);
            if now.duration_since(self.last_change) < Duration::from_secs(2)
                || (!severe && self.bad_samples < 2)
            {
                return None;
            }
            let steps = if severe { 2 } else { 1 };
            let level = PROFILES
                .iter()
                .rposition(|p| p.0 < self.current.0)
                .map(|p| p.saturating_sub(steps - 1));
            if let Some(level) = level {
                return self.change(PROFILES[level], now);
            }
        } else {
            self.bad_samples = 0;
            let healthy = stats.rtt_ms > 0.0
                && stats.rtt_ms < 90.0
                && stats.queue_ms < 60.0
                && stats.jitter_ms < 40.0
                && dropped == 0;
            if healthy && decoded > 0 {
                let good_since = *self.good_since.get_or_insert(now);
                if now.duration_since(good_since) >= Duration::from_secs(16) {
                    let next = PROFILES.iter().find(|p| p.0 > self.current.0).copied();
                    if let Some(next) = next {
                        return self.change(next, now);
                    }
                }
            } else {
                self.good_since = None;
            }
        }
        None
    }

    fn change(&mut self, profile: (u32, u32), now: Instant) -> Option<(u32, u32)> {
        let next = (profile.0.min(self.ceiling.0), profile.1.min(self.ceiling.1));
        if next == self.current {
            return None;
        }
        self.current = next;
        self.last_change = now;
        self.bad_samples = 0;
        self.good_since = None;
        Some(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(decoded: u64, queue_ms: f64) -> ClientStats {
        ClientStats {
            fps: 30.0,
            decoded,
            dropped: 0,
            queue_ms,
            rtt_ms: 20.0,
            jitter_ms: 0.0,
        }
    }
    #[test]
    fn manual_mode_is_never_overridden() {
        let now = Instant::now();
        let mut controller = AdaptiveQuality::new(now);
        controller.configure(false, 4000, 20, now);
        assert_eq!(
            controller.feedback(&sample(60, 900.0), now + Duration::from_secs(2)),
            None
        );
    }
    #[test]
    fn congestion_falls_fast_and_recovery_waits_for_stable_video() {
        let now = Instant::now();
        let mut controller = AdaptiveQuality::new(now);
        controller.configure(true, 12000, 30, now);
        assert_eq!(
            controller.feedback(&sample(60, 600.0), now + Duration::from_secs(2)),
            Some((6000, 30))
        );
        for seconds in (4..20).step_by(2) {
            assert_eq!(
                controller.feedback(
                    &sample(seconds * 30, 10.0),
                    now + Duration::from_secs(seconds)
                ),
                None
            );
        }
        assert_eq!(
            controller.feedback(&sample(600, 10.0), now + Duration::from_secs(20)),
            Some((8000, 30))
        );
    }
    #[test]
    fn idle_desktop_does_not_reduce_quality_or_trigger_recovery() {
        let now = Instant::now();
        let mut controller = AdaptiveQuality::new(now);
        controller.configure(true, 12000, 30, now);
        let mut stats = sample(1, 0.0);
        stats.fps = 0.0;
        for seconds in (2..60).step_by(2) {
            assert_eq!(
                controller.feedback(&stats, now + Duration::from_secs(seconds)),
                None
            );
        }
    }
}
