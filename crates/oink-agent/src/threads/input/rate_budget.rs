//! A two-event token bucket. Refill follows elapsed time, not the last flush.
//! In Unlimited mode, sends 1:1 immediately unless adaptive backpressure is active.
use crate::api::EventFrequency;
use std::time::{Duration, Instant};

const CAPACITY: u32 = 2;

pub(super) struct RateBudget {
    frequency: EventFrequency,
    adaptive_interval: Option<Duration>,
    refilled: Option<Instant>,
    credit: Duration,
}
impl Default for RateBudget {
    fn default() -> Self {
        Self {
            frequency: EventFrequency::default(),
            adaptive_interval: None,
            refilled: None,
            credit: Duration::ZERO,
        }
    }
}
impl RateBudget {
    pub(super) fn frequency(&self) -> EventFrequency {
        self.frequency
    }

    pub(super) fn reset(&mut self, frequency: EventFrequency, now: Instant) {
        self.frequency = frequency;
        self.adaptive_interval = None;
        self.refilled = None;
        self.refill(now);
    }

    /// Update adaptive coalescing for `EventFrequency::Unlimited` under send-queue pressure.
    /// Level 0: 1:1 immediate; Level 1: 2 ms (500 Hz); Level 2+: 4 ms (250 Hz).
    pub(super) fn set_backpressure(&mut self, level: u8, now: Instant) {
        if self.frequency != EventFrequency::Unlimited {
            self.adaptive_interval = None;
            return;
        }
        let next = match level {
            0 => None,
            1 => Some(Duration::from_millis(2)),
            _ => Some(Duration::from_millis(4)),
        };
        if self.adaptive_interval != next {
            self.adaptive_interval = next;
            self.refilled = None;
            self.refill(now);
        }
    }

    fn interval(&self) -> Option<Duration> {
        match self.frequency {
            EventFrequency::Hz125 => Some(Duration::from_millis(8)),
            EventFrequency::Hz250 => Some(Duration::from_millis(4)),
            EventFrequency::Hz500 => Some(Duration::from_millis(2)),
            EventFrequency::Unlimited => self.adaptive_interval,
        }
    }

    fn refill(&mut self, now: Instant) {
        let Some(interval) = self.interval() else {
            return;
        };
        let capacity = interval * CAPACITY;
        self.credit = match self.refilled {
            Some(previous) => self
                .credit
                .saturating_add(now.saturating_duration_since(previous))
                .min(capacity),
            None => capacity,
        };
        // A caller can take its timestamp before waiting for the coalescer lock.
        // Never move the clock back and subsequently count that time twice.
        self.refilled = Some(self.refilled.map_or(now, |previous| previous.max(now)));
    }

    pub(super) fn ready_at(&mut self, now: Instant) -> Instant {
        self.refill(now);
        match self.interval() {
            Some(interval) if self.credit < interval => self.refilled.unwrap_or(now) + (interval - self.credit),
            _ => now,
        }
    }

    pub(super) fn consume(&mut self, now: Instant) {
        self.refill(now);
        if let Some(interval) = self.interval() {
            // An ordering boundary may flush early. It uses any current credit;
            // it does not reset the clock or delay the key/button that follows.
            self.credit = self.credit.saturating_sub(interval);
        }
    }
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::*;

    #[test]
    fn a_timestamp_taken_before_the_lock_cannot_refill_twice() {
        let now = Instant::now();
        let mut budget = RateBudget::default();
        budget.reset(EventFrequency::Hz125, now);
        budget.consume(now);
        budget.consume(now);
        budget.consume(now + Duration::from_millis(8));
        assert_eq!(budget.ready_at(now), now + Duration::from_millis(16));
        assert_eq!(
            budget.ready_at(now + Duration::from_millis(8)),
            now + Duration::from_millis(16)
        );
    }

    #[test]
    fn faster_limits_refill_at_their_own_interval() {
        for (frequency, interval) in [
            (EventFrequency::Hz125, 8),
            (EventFrequency::Hz250, 4),
            (EventFrequency::Hz500, 2),
        ] {
            let now = Instant::now();
            let mut budget = RateBudget::default();
            budget.reset(frequency, now);
            budget.consume(now);
            budget.consume(now);
            assert_eq!(budget.ready_at(now), now + Duration::from_millis(interval));
        }
        let now = Instant::now();
        let mut budget = RateBudget::default();
        budget.reset(EventFrequency::Unlimited, now);
        for _ in 0..10 {
            budget.consume(now);
        }
        assert_eq!(budget.ready_at(now), now);
    }

    #[test]
    fn unlimited_backpressure_coalesces_briefly_then_recovers_to_immediate() {
        let now = Instant::now();
        let mut budget = RateBudget::default();
        assert_eq!(budget.frequency(), EventFrequency::Unlimited);
        budget.set_backpressure(1, now);
        budget.consume(now);
        budget.consume(now);
        assert_eq!(budget.ready_at(now), now + Duration::from_millis(2));
        budget.set_backpressure(2, now);
        budget.consume(now);
        budget.consume(now);
        assert_eq!(budget.ready_at(now), now + Duration::from_millis(4));
        budget.set_backpressure(0, now);
        for _ in 0..5 {
            budget.consume(now);
        }
        assert_eq!(budget.ready_at(now), now);
    }
}
