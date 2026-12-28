//! Wedge detector: audio should flow, but the context's clock or its output
//! clock stands still or crawls. The page feeds it clock readings; evidence
//! is counted in time, so the sampling interval does not matter.

use std::cell::RefCell;

/// Audio flows, or none should.
pub const WEDGE_OK: i32 = 0;
/// No verdict yet.
pub const WEDGE_PENDING: i32 = 1;
/// Wedged, but the next recovery is not due yet.
pub const WEDGE_STUCK: i32 = 2;
/// Wedged: recover now.
pub const WEDGE_TRIGGER: i32 = 3;

/// Nothing should flow.
pub const GATE_CLOSED: i32 = 0;
pub const GATE_OPEN: i32 = 1;
/// A recovery or output switch is running: the clocks may stop.
pub const GATE_HOLD: i32 = 2;

/// Shortest window in which progress is judged.
const MIN_WINDOW_MS: f64 = 200.0;
/// Most evidence one window counts for (throttled timers, page stalls), so a
/// verdict always takes two.
const MAX_EVIDENCE_MS: f64 = 400.0;
/// Below this share of real time a clock stands still.
const FROZEN: f64 = 0.1;
/// Below this share it crawls: a starved device stream.
const SLOW: f64 = 0.5;
const FROZEN_LIMIT_MS: f64 = 450.0;
/// Until the clock has run once: devices take a moment to start.
const STARTING_LIMIT_MS: f64 = 1500.0;
/// Longer, because a busy computer also slows the clock for a while.
const SLOW_LIMIT_MS: f64 = 2000.0;
/// Pause before the next recovery; doubles while they do not last.
const RETRY_MS: f64 = 2000.0;
const MAX_RETRY_MS: f64 = 16_000.0;
/// Flow for this long means the last recovery worked.
const STABLE_MS: f64 = 10_000.0;

#[derive(Clone, Copy)]
struct Reading {
    at_ms: f64,
    context_s: f64,
    output_s: f64,
}

#[derive(Default)]
pub struct Detector {
    last: Option<Reading>,
    ran: bool,
    frozen_ms: f64,
    slow_ms: f64,
    healthy_ms: f64,
    recoveries: i32,
    retry_at_ms: f64,
}

impl Detector {
    fn forget(&mut self) {
        self.last = None;
        self.ran = false;
        self.frozen_ms = 0.0;
        self.slow_ms = 0.0;
    }

    /// `state`: 0 running, 1 suspended or interrupted, 2 other. `output_s` is
    /// the output timestamp's context time, NaN or 0 if unknown; `buffer_s`
    /// is the device buffer, the step in which the clocks advance.
    pub fn sample(&mut self, now_ms: f64, gate: i32, state: i32, context_s: f64, output_s: f64, buffer_s: f64) -> i32 {
        if gate == GATE_CLOSED || state == 2 {
            self.forget();
            return WEDGE_OK;
        }
        if gate == GATE_HOLD {
            self.forget();
            return WEDGE_PENDING;
        }
        let reading = Reading { at_ms: now_ms, context_s, output_s };
        let Some(last) = self.last else {
            self.last = Some(reading);
            return WEDGE_PENDING;
        };
        let wall_ms = now_ms - last.at_ms;
        let progress_s = context_s - last.context_s;
        if wall_ms < 0.0 || progress_s < 0.0 {
            self.forget();
            self.last = Some(reading);
            return WEDGE_PENDING;
        }
        let buffer_s = if buffer_s.is_finite() { buffer_s.clamp(0.0, 1.0) } else { 0.0 };
        if wall_ms < MIN_WINDOW_MS.max(buffer_s * 2500.0) {
            return WEDGE_PENDING;
        }
        self.last = Some(reading);
        let wall_s = wall_ms / 1000.0;
        let output_known = output_s > 0.0 && last.output_s > 0.0;
        let evidence_ms = wall_ms.min(MAX_EVIDENCE_MS);
        let frozen = state != 0
            || progress_s < FROZEN * wall_s
            || (output_known && output_s - last.output_s < FROZEN * wall_s);
        if frozen || progress_s + buffer_s < SLOW * wall_s {
            self.frozen_ms = if frozen { self.frozen_ms + evidence_ms } else { 0.0 };
            self.slow_ms += evidence_ms;
            self.healthy_ms = 0.0;
        } else {
            self.ran = true;
            self.frozen_ms = 0.0;
            self.slow_ms = (self.slow_ms - evidence_ms / 2.0).max(0.0);
            self.healthy_ms += wall_ms;
            if self.healthy_ms >= STABLE_MS {
                self.recoveries = 0;
            }
        }
        let limit_ms = if self.ran { FROZEN_LIMIT_MS } else { STARTING_LIMIT_MS };
        if self.frozen_ms >= limit_ms || self.slow_ms >= SLOW_LIMIT_MS {
            if now_ms >= self.retry_at_ms {
                WEDGE_TRIGGER
            } else {
                WEDGE_STUCK
            }
        } else if self.healthy_ms > 0.0 {
            WEDGE_OK
        } else {
            WEDGE_PENDING
        }
    }

    /// A recovery the detector asked for has ended.
    pub fn recovered(&mut self, now_ms: f64) {
        self.forget();
        self.healthy_ms = 0.0;
        self.retry_at_ms = now_ms + (RETRY_MS * f64::from(1 << self.recoveries.min(4))).min(MAX_RETRY_MS);
        self.recoveries += 1;
    }
}

/// Wait before the next attempt to restore the output, or -1 to go on to a new
/// audio context. `since_change_ms`: since the device list last changed; a new
/// device needs time, a settled one does not.
pub fn retry_wait_ms(attempt: i32, since_change_ms: f64, can_recreate: bool) -> f64 {
    if since_change_ms < 5000.0 {
        return if attempt < 2 { 700.0 } else { 1400.0 };
    }
    match attempt {
        1 => 250.0,
        _ if can_recreate => -1.0,
        _ => 500.0,
    }
}

thread_local! {
    static DETECTOR: RefCell<Detector> = RefCell::default();
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn wedge_sample(now_ms: f64, gate: i32, state: i32, context_s: f64, output_s: f64, buffer_s: f64) -> i32 {
    DETECTOR.with_borrow_mut(|d| d.sample(now_ms, gate, state, context_s, output_s, buffer_s))
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn wedge_recovered(now_ms: f64) {
    DETECTOR.with_borrow_mut(|d| d.recovered(now_ms));
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn wedge_reset() {
    DETECTOR.set(Detector::default());
}

#[cfg_attr(feature = "ffi", no_mangle)]
pub extern "C" fn wedge_retry_wait_ms(attempt: i32, since_change_ms: f64, can_recreate: i32) -> f64 {
    retry_wait_ms(attempt, since_change_ms, can_recreate != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feeds samples `step_ms` apart; returns the time of the first trigger.
    fn run(d: &mut Detector, from_ms: f64, for_ms: f64, step_ms: f64, buffer_s: f64, clock: impl Fn(f64) -> (f64, f64)) -> Option<f64> {
        let mut t = from_ms;
        while t < from_ms + for_ms {
            let (context_s, output_s) = clock(t);
            if d.sample(t, GATE_OPEN, 0, context_s, output_s, buffer_s) == WEDGE_TRIGGER {
                return Some(t - from_ms);
            }
            t += step_ms;
        }
        None
    }

    fn running() -> Detector {
        let mut d = Detector::default();
        assert_eq!(run(&mut d, 0.0, 2000.0, 250.0, 0.0, |t| (t / 1e3 + 1.0, t / 1e3 + 1.0)), None);
        d
    }

    #[test]
    fn detects_faults() {
        let at = |clock: &dyn Fn(f64) -> (f64, f64)| run(&mut running(), 2000.0, 10_000.0, 250.0, 0.0, clock);
        assert!(at(&|_| (3.0, 3.0)).unwrap() <= 750.0);
        assert!(at(&|t| (t / 1e3 + 1.0, 3.0)).unwrap() <= 750.0);
        assert!(at(&|t| (3.0 + (t - 2000.0) * 0.2e-3, f64::NAN)).unwrap() <= 2500.0);
        // Hidden page, timers once a second.
        assert_eq!(run(&mut running(), 2000.0, 9000.0, 1000.0, 0.0, |_| (3.0, 3.0)), Some(2000.0));
    }

    #[test]
    fn healthy_clocks_pass() {
        for buffer in [0.003, 0.05, 0.1, 0.25, 0.5, 1.0] {
            for step in [200.0, 240.0, 333.0, 1000.0, 60_000.0] {
                let stepped = move |t: f64| {
                    let s = (t / 1e3 / buffer).floor() * buffer;
                    (s + 1.0, s + 0.9)
                };
                assert_eq!(run(&mut Detector::default(), 0.0, 100.0 * step, step, buffer, stepped), None, "{buffer} {step}");
            }
        }
        // Unknown output clock, one 400 ms dropout, one long stall.
        assert_eq!(run(&mut running(), 2000.0, 60_000.0, 250.0, 0.0, |t| (t / 1e3 + 1.0, 0.0)), None);
        assert_eq!(run(&mut running(), 2000.0, 60_000.0, 250.0, 0.0, |t| (t.min(5000.0).max(t - 400.0) / 1e3 + 1.0, f64::NAN)), None);
        let mut d = running();
        assert_ne!(d.sample(60_000.0, GATE_OPEN, 0, 3.0, 3.0, 0.0), WEDGE_TRIGGER);
        assert_eq!(d.sample(60_250.0, GATE_OPEN, 0, 3.25, 3.25, 0.0), WEDGE_OK);
    }

    #[test]
    fn gates_and_states() {
        let mut d = running();
        assert_eq!(d.sample(2000.0, GATE_CLOSED, 0, 3.0, 3.0, 0.0), WEDGE_OK);
        assert_eq!(d.sample(2250.0, GATE_OPEN, 0, 3.0, 3.0, 0.0), WEDGE_PENDING);
        assert_eq!(d.sample(9000.0, GATE_HOLD, 0, 3.0, 3.0, 0.0), WEDGE_PENDING);
        assert_eq!(d.sample(9250.0, GATE_OPEN, 0, 0.5, 0.5, 0.0), WEDGE_PENDING);
        assert_eq!(d.sample(9500.0, GATE_OPEN, 2, 0.5, 0.5, 0.0), WEDGE_OK);
        // Suspended context, or one that never starts: after the longer limit.
        let mut d = Detector::default();
        let at = (0..20).find(|i| d.sample(f64::from(*i) * 250.0, GATE_OPEN, 1, 0.0, 0.0, 0.0) == WEDGE_TRIGGER);
        assert_eq!(at, Some(6));
    }

    #[test]
    fn retries_back_off() {
        let mut d = running();
        let mut now = 2000.0;
        for wait in [0.0, 2000.0, 4000.0, 8000.0, 16_000.0, 16_000.0] {
            let at = run(&mut d, now, 60_000.0, 250.0, 0.0, |_| (3.0, 3.0)).unwrap();
            assert!((wait..=wait + 1750.0).contains(&at), "{wait} {at}");
            now += at;
            d.recovered(now);
        }
        // 10 s of flow: prompt again.
        assert_eq!(run(&mut d, now, 20_000.0, 250.0, 0.0, |t| (t / 1e3, t / 1e3)), None);
        d.recovered(now + 20_000.0);
        assert_eq!(d.retry_at_ms, now + 22_000.0);
    }

    #[test]
    fn retry_waits() {
        assert_eq!([1, 2].map(|a| retry_wait_ms(a, 100.0, true)), [700.0, 1400.0]);
        assert_eq!([1, 2].map(|a| retry_wait_ms(a, 1e9, true)), [250.0, -1.0]);
        assert_eq!([1, 2].map(|a| retry_wait_ms(a, 1e9, false)), [250.0, 500.0]);
    }
}
