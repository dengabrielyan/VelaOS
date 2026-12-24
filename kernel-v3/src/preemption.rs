//! Evidence policy for the PIT-driven preemptive scheduler.
//!
//! The scheduler itself is `rustos-cpu`; this module only decides whether the
//! observed counters prove that IRQ0 really preempted the shell/controller
//! thread and ran a background kernel thread. It is pure and host-tested.

/// Counters captured after enabling IRQ0 for a bounded window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreemptionEvidence {
    /// PIT ticks observed in the window.
    pub ticks: u64,
    /// Context switches reported by the scheduler.
    pub switches: u64,
    /// Iterations completed by the background thread.
    pub background_iterations: u64,
}

impl PreemptionEvidence {
    /// Minimum PIT ticks for a meaningful observation window.
    pub const MIN_TICKS: u64 = 20;
    /// A switch happens at most once per tick; require a healthy fraction.
    pub const MIN_SWITCHES: u64 = 10;

    /// True only when the timer advanced, the scheduler switched contexts and
    /// the background thread actually made progress.
    pub const fn proves_preemption(self) -> bool {
        self.ticks >= Self::MIN_TICKS
            && self.switches >= Self::MIN_SWITCHES
            && self.background_iterations > 0
    }
}

#[cfg(test)]
mod tests {
    use super::PreemptionEvidence;

    const GOOD: PreemptionEvidence = PreemptionEvidence {
        ticks: 100,
        switches: 99,
        background_iterations: 7,
    };

    #[test]
    fn full_evidence_passes() {
        assert!(GOOD.proves_preemption());
    }

    #[test]
    fn missing_background_progress_fails() {
        assert!(!PreemptionEvidence {
            background_iterations: 0,
            ..GOOD
        }
        .proves_preemption());
    }

    #[test]
    fn too_few_ticks_or_switches_fails() {
        assert!(!PreemptionEvidence { ticks: 1, ..GOOD }.proves_preemption());
        assert!(!PreemptionEvidence { switches: 1, ..GOOD }.proves_preemption());
    }
}
