//! Opt-in activity modulation of the flat medium's dynamics (research only).
//!
//! SCRC campaign `ks-substrate-sense`: can an activity's physical state be
//! carried as a reversible change in how the substrate moves? This module
//! holds the three knobs that study turns:
//!
//! * `coupling_gain` multiplies the phase-coupling strength (0.05Â·dt);
//! * `damping_gain` multiplies the damping rate Î· (0.02);
//! * `phase_perturbation` is the Î· passed to
//!   [`Medium::apply_chiral_field_perturbation`] once after each dynamics step
//!   (0 = no perturbation).
//!
//! A medium carries no modulation unless one is set with
//! [`Medium::set_activity`]. It is never saved: a loaded medium starts without
//! one. With none set, `apply_dynamics` runs exactly the code it ran before
//! this module existed (the golden-digest test pins that).

use super::Medium;

/// Multipliers on the medium's dynamics while an activity is under way.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ActivityModulation {
    /// Multiplies the phase-coupling strength (1.0 = unchanged).
    pub coupling_gain: f32,
    /// Multiplies the damping rate Î· (1.0 = unchanged).
    pub damping_gain: f32,
    /// Chiral field perturbation Î· applied after each dynamics step (0.0 = none).
    pub phase_perturbation: f32,
}

impl ActivityModulation {
    /// No change to anything.
    pub const IDENTITY: ActivityModulation =
        ActivityModulation { coupling_gain: 1.0, damping_gain: 1.0, phase_perturbation: 0.0 };

    /// True when every knob is at its neutral value.
    pub fn is_identity(&self) -> bool {
        *self == Self::IDENTITY
    }

    /// Values outside these bounds are refused: gains must be finite and
    /// positive, the perturbation finite and non-negative.
    pub fn validate(&self) -> Result<(), String> {
        let ok_gain = |g: f32| g.is_finite() && g > 0.0;
        if !ok_gain(self.coupling_gain) {
            return Err(format!("coupling_gain must be finite and > 0, got {}", self.coupling_gain));
        }
        if !ok_gain(self.damping_gain) {
            return Err(format!("damping_gain must be finite and > 0, got {}", self.damping_gain));
        }
        if !(self.phase_perturbation.is_finite() && self.phase_perturbation >= 0.0) {
            return Err(format!("phase_perturbation must be finite and >= 0, got {}", self.phase_perturbation));
        }
        Ok(())
    }
}

impl Medium {
    /// Set (or clear, with `None`) the activity modulation. Not persisted.
    pub fn set_activity(&mut self, activity: Option<ActivityModulation>) -> Result<(), String> {
        if let Some(a) = &activity {
            a.validate()?;
        }
        self.activity = activity;
        Ok(())
    }

    /// The modulation in force, if any.
    pub fn activity(&self) -> Option<ActivityModulation> {
        self.activity
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::medium::types::WAVEFRONT_DIM;
    use sha2::{Digest, Sha256};

    const ROWS: usize = 12;

    /// A fixed medium whose every dot product is exact in f32: sparse rows of
    /// 0.25 entries, 12 shared positions (pairwise dot 0.75, over the 0.5
    /// interference threshold) plus 16 private ones. Exact dots make the Gram
    /// matrix the same on every CPU and summation order, so the golden digest
    /// does not depend on SIMD/FMA. Phases are spread (0.25·i) so coupling acts.
    fn built() -> Medium {
        let mut m = Medium::new();
        for i in 0..ROWS {
            let mut v = vec![0.0f32; WAVEFRONT_DIM];
            for k in 0..12 {
                v[k] = 0.25;
            }
            for k in 0..16 {
                v[100 + i * 16 + k] = 0.25;
            }
            m.add_wavefront(&v, format!("row {i}"), 0.375 + 0.0625 * i as f32).unwrap();
        }
        for i in 0..m.wavefront_count() {
            m.store.phase[i] = 0.25 * i as f32;
        }
        m
    }

    fn run(m: &mut Medium) {
        for _ in 0..10 {
            m.apply_dynamics(0.1);
        }
    }

    /// sha256 over the state dynamics can touch: energy, phase, frequency.
    fn digest(m: &Medium) -> String {
        let mut h = Sha256::new();
        for i in 0..m.wavefront_count() {
            h.update(m.store.energy[i].to_le_bytes());
            h.update(m.store.phase[i].to_le_bytes());
            h.update(m.store.frequency[i].to_le_bytes());
        }
        h.update(m.total_energy_dampened.to_le_bytes());
        h.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Golden digest of `built()` + `run()` with no modulation, recorded with
    /// master d243ad5's dynamics.rs on Windows and on Linux (same value). If this changes, the
    /// unmodulated dynamics changed.
    const GOLDEN: &str = "9bf668dfe7ffc4fe3ac90df0712ee4c963f6d27ed4ffde6969c812abb8c0ccee";

    #[test]
    fn unset_is_byte_identical_to_master() {
        let mut m = built();
        assert!(m.activity().is_none(), "a new medium carries no modulation");
        run(&mut m);
        assert_eq!(digest(&m), GOLDEN, "unmodulated dynamics changed");
    }

    #[test]
    fn identity_equals_unset() {
        let mut a = built();
        let mut b = built();
        b.set_activity(Some(ActivityModulation::IDENTITY)).unwrap();
        run(&mut a);
        run(&mut b);
        assert_eq!(digest(&a), digest(&b));
    }

    #[test]
    fn each_knob_changes_the_dynamics() {
        let mut base = built();
        run(&mut base);
        for a in [
            ActivityModulation { coupling_gain: 3.0, ..ActivityModulation::IDENTITY },
            ActivityModulation { damping_gain: 1.3, ..ActivityModulation::IDENTITY },
            ActivityModulation { phase_perturbation: 0.04, ..ActivityModulation::IDENTITY },
        ] {
            let mut m = built();
            m.set_activity(Some(a)).unwrap();
            run(&mut m);
            assert_ne!(digest(&m), digest(&base), "{a:?} did nothing");
        }
    }

    #[test]
    fn clearing_restores_unmodulated_steps() {
        // Modulate, clear, then step: the cleared steps follow the unmodulated rule.
        let mut a = built();
        a.set_activity(Some(ActivityModulation { coupling_gain: 2.0, damping_gain: 1.2, phase_perturbation: 0.03 })).unwrap();
        run(&mut a);
        let mut b = a.clone();
        a.set_activity(None).unwrap();
        b.set_activity(Some(ActivityModulation::IDENTITY)).unwrap();
        run(&mut a);
        run(&mut b);
        assert_eq!(digest(&a), digest(&b));
    }

    #[test]
    fn not_saved() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("m.hrm");
        let mut m = built();
        m.set_activity(Some(ActivityModulation { coupling_gain: 2.0, ..ActivityModulation::IDENTITY })).unwrap();
        m.save(&p).unwrap();
        let back = Medium::load(&p).unwrap();
        assert!(back.activity().is_none());
    }

    #[test]
    fn bad_values_refused() {
        let mut m = Medium::new();
        for a in [
            ActivityModulation { coupling_gain: 0.0, ..ActivityModulation::IDENTITY },
            ActivityModulation { damping_gain: f32::NAN, ..ActivityModulation::IDENTITY },
            ActivityModulation { phase_perturbation: -0.1, ..ActivityModulation::IDENTITY },
        ] {
            assert!(m.set_activity(Some(a)).is_err(), "{a:?} accepted");
        }
        assert!(m.activity().is_none());
    }
}
