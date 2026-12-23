//! The clock of both devices: which sample is due at which host time.

use crate::SAMPLE_RATE;

/// Frames from one zero time stamp to the next.
///
/// Core Audio takes this for the size of a hardware buffer, and lets no app ask for blocks that
/// would not fit into it well. Apple demands at least 10923, which allows the largest blocks there
/// are, of 4096 frames.
pub const PERIOD: u32 = 16_384;

const NANOSECONDS_PER_SECOND: u128 = 1_000_000_000;

/// `mach_timebase_info`: a tick of the host's clock lasts `numerator / denominator` nanoseconds.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct Timebase {
    pub numerator: u32,
    pub denominator: u32,
}

/// Counts samples by the host's clock, from the moment it was made.
///
/// It never stops and never starts over, whoever comes and goes. That gives both devices the same
/// time line without any state that threads would have to agree on, and as every time stamp is
/// computed from the start, rounding errors do not add up.
#[derive(Debug)]
pub struct Clock {
    /// Host time of the first sample.
    start: u64,
    /// Host ticks per period, as the fraction `ticks / periods`.
    ticks: u128,
    periods: u128,
}

impl Clock {
    pub fn new(start: u64, timebase: Timebase) -> Self {
        Self {
            start,
            ticks: u128::from(PERIOD) * NANOSECONDS_PER_SECOND * u128::from(timebase.denominator),
            periods: u128::from(SAMPLE_RATE) * u128::from(timebase.numerator),
        }
    }

    /// The last zero time stamp at the host time `now`: a sample time and its host time.
    pub fn zero_time_stamp(&self, now: u64) -> (u64, u64) {
        let elapsed = u128::from(now.saturating_sub(self.start));
        // The largest `period` whose host time, rounded down below, is not in the future.
        let period = ((elapsed + 1) * self.periods - 1) / self.ticks;
        let host_time = self.start + (period * self.ticks / self.periods) as u64;
        (period as u64 * u64::from(PERIOD), host_time)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const APPLE_SILICON: Timebase = Timebase {
        numerator: 125,
        denominator: 3,
    };
    const INTEL: Timebase = Timebase {
        numerator: 1,
        denominator: 1,
    };

    #[test]
    fn a_period_of_apple_silicon_is_a_whole_number_of_ticks() {
        let clock = Clock::new(1_000, APPLE_SILICON);
        let ticks = 500 * u64::from(PERIOD);
        assert_eq!(clock.zero_time_stamp(1_000), (0, 1_000));
        assert_eq!(clock.zero_time_stamp(1_000 + ticks - 1), (0, 1_000));
        assert_eq!(
            clock.zero_time_stamp(1_000 + ticks),
            (16_384, 1_000 + ticks)
        );
        assert_eq!(
            clock.zero_time_stamp(1_000 + 7 * ticks + 1),
            (7 * 16_384, 1_000 + 7 * ticks)
        );
    }

    #[test]
    fn a_time_stamp_is_the_last_one_and_never_ahead() {
        // On an Intel Mac a period ends between two ticks.
        let clock = Clock::new(0, INTEL);
        for period in 0..if cfg!(miri) { 10 } else { 10_000 } {
            let due = period * u64::from(PERIOD) * 1_000_000_000 / u64::from(SAMPLE_RATE);
            assert_eq!(clock.zero_time_stamp(due), (period * 16_384, due));
            if due > 0 {
                assert_eq!(clock.zero_time_stamp(due - 1).0, (period - 1) * 16_384);
            }
        }
    }

    #[test]
    fn a_century_does_not_wear_it_out() {
        for timebase in [APPLE_SILICON, INTEL] {
            let ticks_per_second =
                1_000_000_000 * u64::from(timebase.denominator) / u64::from(timebase.numerator);
            let now = 100 * 365 * 24 * 3_600 * ticks_per_second;
            let (sample_time, host_time) = Clock::new(0, timebase).zero_time_stamp(now);
            let seconds = sample_time as f64 / f64::from(SAMPLE_RATE);
            assert!((seconds - host_time as f64 / ticks_per_second as f64).abs() < 1e-6);
            assert!(now - host_time < ticks_per_second / 2);
        }
    }

    #[test]
    fn a_time_before_the_start_counts_as_the_start() {
        assert_eq!(Clock::new(5, INTEL).zero_time_stamp(3), (0, 5));
    }
}
