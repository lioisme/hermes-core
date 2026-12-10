//! Schema-free token, outcome, and timing statistics.

use std::time::Duration;

/// Measurements for one completed operation. Missing timing is distinct from zero.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UsageSample {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub succeeded: bool,
    pub duration: Option<Duration>,
}

/// Aggregate measurements, including tokens and timing from unsuccessful operations.
/// Totals saturate at their type limits instead of wrapping.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UsageSummary {
    pub count: u64,
    pub success_count: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub duration_count: u64,
    pub total_duration: Duration,
}

impl UsageSummary {
    pub fn record(&mut self, sample: UsageSample) {
        self.count = self.count.saturating_add(1);
        self.success_count = self
            .success_count
            .saturating_add(u64::from(sample.succeeded));
        self.input_tokens = self.input_tokens.saturating_add(sample.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(sample.output_tokens);
        if let Some(duration) = sample.duration {
            self.duration_count = self.duration_count.saturating_add(1);
            self.total_duration = self.total_duration.saturating_add(duration);
        }
    }

    pub fn failure_count(&self) -> u64 {
        self.count.saturating_sub(self.success_count)
    }

    pub fn total_tokens(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }

    /// Fraction of successful operations, or zero when no operations were recorded.
    pub fn success_rate(&self) -> f64 {
        if self.count == 0 {
            0.0
        } else {
            self.success_count as f64 / self.count as f64
        }
    }

    /// Mean of the available durations; operations without timing are excluded.
    pub fn mean_duration(&self) -> Option<Duration> {
        if self.duration_count == 0 {
            return None;
        }
        let nanos = self.total_duration.as_nanos() / u128::from(self.duration_count);
        Some(Duration::new(
            (nanos / 1_000_000_000) as u64,
            (nanos % 1_000_000_000) as u32,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_summary_has_no_timing_or_activity() {
        let summary = UsageSummary::default();
        assert_eq!(summary.count, 0);
        assert_eq!(summary.success_count, 0);
        assert_eq!(summary.failure_count(), 0);
        assert_eq!(summary.total_tokens(), 0);
        assert_eq!(summary.success_rate(), 0.0);
        assert_eq!(summary.total_duration, Duration::ZERO);
        assert_eq!(summary.mean_duration(), None);
    }

    #[test]
    fn mixed_outcomes_include_all_tokens_and_only_available_timings() {
        let mut summary = UsageSummary::default();
        for sample in [
            UsageSample {
                input_tokens: 10,
                output_tokens: 5,
                succeeded: true,
                duration: Some(Duration::from_millis(200)),
            },
            UsageSample {
                input_tokens: 4,
                output_tokens: 2,
                succeeded: false,
                duration: None,
            },
            UsageSample {
                succeeded: true,
                duration: Some(Duration::ZERO),
                ..UsageSample::default()
            },
        ] {
            summary.record(sample);
        }
        assert_eq!(summary.count, 3);
        assert_eq!(summary.success_count, 2);
        assert_eq!(summary.failure_count(), 1);
        assert_eq!(summary.success_rate(), 2.0 / 3.0);
        assert_eq!(summary.input_tokens, 14);
        assert_eq!(summary.output_tokens, 7);
        assert_eq!(summary.total_tokens(), 21);
        assert_eq!(summary.duration_count, 2);
        assert_eq!(summary.total_duration, Duration::from_millis(200));
        assert_eq!(summary.mean_duration(), Some(Duration::from_millis(100)));
    }

    #[test]
    fn totals_saturate_instead_of_overflowing() {
        let mut summary = UsageSummary::default();
        let sample = UsageSample {
            input_tokens: u64::MAX,
            output_tokens: 1,
            succeeded: false,
            duration: Some(Duration::MAX),
        };
        summary.record(sample);
        summary.record(sample);
        assert_eq!(summary.count, 2);
        assert_eq!(summary.failure_count(), 2);
        assert_eq!(summary.success_rate(), 0.0);
        assert_eq!(summary.input_tokens, u64::MAX);
        assert_eq!(summary.output_tokens, 2);
        assert_eq!(summary.total_tokens(), u64::MAX);
        assert_eq!(summary.duration_count, 2);
        assert_eq!(summary.total_duration, Duration::MAX);
        assert_eq!(summary.mean_duration(), Some(Duration::MAX / 2));
    }
}
