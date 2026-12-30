//! The thresholds of a machine.

use core::fmt;

/// A usage in whole percent. It can be above 100.
///
/// What it measures is the program's choice. It is only compared with the
/// thresholds of a [`MachineConfig`], never multiplied.
///
/// Source: `docs/design/machine-limit.md`, "Usage";
/// `docs/design/deviations.md`, D5 (no floating point) and D25.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Percent(pub u32);

/// From which usage a machine signals, and from which it limits.
///
/// The fields are private, so every value of this type has passed the
/// validation. There is no default for the two thresholds: no source has a
/// value.
///
/// Source: `DynamoDB` ATC'22 §4.3 (a threshold percentage of the maximum of a
/// node); `docs/design/machine-limit.md`, "The thresholds";
/// `docs/design/deviations.md`, D25.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MachineConfig {
    signal: Percent,
    limit: Percent,
    margin: Percent,
}

impl MachineConfig {
    /// Asks for a rebalance from `signal` on, and limits from `limit` on. Each
    /// one ends below its threshold less a margin of 5 points, unless
    /// [`with_margin`](Self::with_margin) says otherwise.
    ///
    /// Source: `docs/design/machine-limit.md`, "The thresholds".
    ///
    /// # Errors
    ///
    /// When `signal` is above `limit`, or not above the margin of 5 points.
    pub fn new(signal: Percent, limit: Percent) -> Result<Self, MachineConfigError> {
        if signal > limit {
            return Err(MachineConfigError::SignalAboveLimit);
        }
        let margin = Percent(5);
        Self {
            signal,
            limit,
            margin,
        }
        .with_margin(margin)
    }

    /// Sets how far below its threshold the usage must be to end the signal or
    /// the limitation. Zero is allowed.
    ///
    /// Source: `docs/design/machine-limit.md`, "The thresholds".
    ///
    /// # Errors
    ///
    /// When `margin` is not below the signal threshold: the signal would never
    /// end.
    pub fn with_margin(mut self, margin: Percent) -> Result<Self, MachineConfigError> {
        if margin >= self.signal {
            return Err(MachineConfigError::MarginNotBelowSignal);
        }
        self.margin = margin;
        Ok(self)
    }

    /// The usage from which the machine asks for a rebalance.
    ///
    /// Source: `DynamoDB` ATC'22 §4.3; `docs/design/machine-limit.md`, "The
    /// thresholds".
    #[must_use]
    pub fn signal(&self) -> Percent {
        self.signal
    }

    /// The usage from which the machine limits what it admits.
    ///
    /// Source: `docs/design/machine-limit.md`, "The thresholds".
    #[must_use]
    pub fn limit(&self) -> Percent {
        self.limit
    }

    /// How far below a threshold its effect ends.
    ///
    /// Source: `docs/design/machine-limit.md`, "The thresholds".
    #[must_use]
    pub fn margin(&self) -> Percent {
        self.margin
    }

    /// Whether a usage is low enough to end what `threshold` started.
    pub(super) fn is_under(&self, usage: Percent, threshold: Percent) -> bool {
        // The margin is below the signal, which is at most the limit.
        usage.0 < threshold.0 - self.margin.0
    }
}

/// Why a [`MachineConfig`] was refused.
///
/// Source: `docs/design/machine-limit.md`, "The thresholds".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum MachineConfigError {
    /// The machine would limit before it asks for a rebalance.
    SignalAboveLimit,
    /// The signal would never end.
    MarginNotBelowSignal,
}

impl fmt::Display for MachineConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::SignalAboveLimit => "the signal threshold must be at most the limit",
            Self::MarginNotBelowSignal => "the margin must be below the signal threshold",
        })
    }
}

impl core::error::Error for MachineConfigError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_thresholds_are_validated() {
        let new = |signal, limit| MachineConfig::new(Percent(signal), Percent(limit));
        assert_eq!(new(96, 95), Err(MachineConfigError::SignalAboveLimit));
        assert_eq!(new(5, 95), Err(MachineConfigError::MarginNotBelowSignal));
        assert_eq!(new(0, 95), Err(MachineConfigError::MarginNotBelowSignal));
        assert!(new(95, 95).is_ok());
        assert!(new(100, 250).is_ok());

        let config = new(80, 95).unwrap();
        assert_eq!(
            (config.signal(), config.limit(), config.margin()),
            (Percent(80), Percent(95), Percent(5))
        );
        assert_eq!(
            config.with_margin(Percent(80)),
            Err(MachineConfigError::MarginNotBelowSignal)
        );
        assert_eq!(config.with_margin(Percent(0)).unwrap().margin(), Percent(0));
    }
}
