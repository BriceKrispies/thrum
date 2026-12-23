//! Named thresholds: the validator constants of docs/motion-authoring.md section 3.6 and the
//! measurement parameters of docs/observatory.md section 2.1. Every value can be overridden by
//! name; the set that was used is echoed by every report.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use thrum_gen_core::{OntogenError, Result};

/// One named constant with its default, unit and meaning.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ConstantDef {
    pub name: &'static str,
    pub value: f32,
    pub unit: &'static str,
    pub meaning: &'static str,
}

macro_rules! constants {
    ($( $id:ident => $name:expr, $value:expr, $unit:expr, $meaning:expr; )*) => {
        $( pub const $id: &str = $name; )*
        /// Every constant, in table order.
        pub const TABLE: &[ConstantDef] = &[
            $( ConstantDef { name: $name, value: $value, unit: $unit, meaning: $meaning }, )*
        ];
    };
}

constants! {
    SAMPLE_RATE_DEFAULT => "SAMPLE_RATE_DEFAULT", 60.0, "Hz", "default sampling rate";
    SAMPLE_RATE_MIN => "SAMPLE_RATE_MIN", 24.0, "Hz", "lowest allowed rate";
    SAMPLE_RATE_MAX => "SAMPLE_RATE_MAX", 240.0, "Hz", "highest allowed rate";
    STANCE_WEIGHT_MIN => "STANCE_WEIGHT_MIN", 0.5, "weight", "effective plant weight at or above which a contact is a stance";
    CONTACT_MIN_SAMPLES => "CONTACT_MIN_SAMPLES", 2.0, "samples", "an episode must last this many samples to be a finding";
    SLIP_DRIFT_MAX => "SLIP_DRIFT_MAX", 0.01, "L", "horizontal drift of a stance contact from its plant point";
    SLIP_SPEED_MAX => "SLIP_SPEED_MAX", 0.1, "L/s", "horizontal speed of a stance contact";
    PENETRATION_MAX => "PENETRATION_MAX", 0.02, "L", "depth below the ground or a walkable surface";
    FLOAT_MAX => "FLOAT_MAX", 0.03, "L", "height of a stance contact above the ground at mid-stance";
    ROOT_UNSUPPORTED_TRAVEL_MAX => "ROOT_UNSUPPORTED_TRAVEL_MAX", 0.1, "L", "root travel with no planted support and no leap";
    BALANCE_LOOKAHEAD_S => "BALANCE_LOOKAHEAD_S", 0.3, "s", "how far ahead of the supports the centre of mass may lead along the travel";
    CONTACT_SETTLE => "CONTACT_SETTLE", 0.1, "s", "time after blend_in before a plant must be achieved";
    PLANT_TOLERANCE_DEFAULT => "PLANT_TOLERANCE_DEFAULT", 0.01, "L", "plant tolerance when the constraint's is 0";
    REACH_TOLERANCE_DEFAULT => "REACH_TOLERANCE_DEFAULT", 0.02, "L", "reach and keep tolerance when the constraint's is 0";
    AIM_TOLERANCE_DEFAULT => "AIM_TOLERANCE_DEFAULT", 5.0, "degrees", "look_at, aim and level tolerance when the constraint's is 0";
    BALANCE_TOLERANCE_DEFAULT => "BALANCE_TOLERANCE_DEFAULT", 0.02, "L", "balance margin shortfall when the constraint's is 0";
    CONSTRAINT_ERROR_FACTOR => "CONSTRAINT_ERROR_FACTOR", 4.0, "ratio", "residual over tolerance at which a constraint finding becomes an error";
    CONFLICT_WEIGHT_MIN => "CONFLICT_WEIGHT_MIN", 0.1, "weight", "both constraints must exceed this for constraint.conflict";
    UNREACHABLE_SHORTFALL_MIN => "UNREACHABLE_SHORTFALL_MIN", 0.01, "L", "shortfall below which reach.unreachable is not raised";
    LIMIT_COMPRESSION_MAX => "LIMIT_COMPRESSION_MAX", 0.02, "range", "fraction of the range by which the soft knee changed an authored value";
    VELOCITY_JUMP_MIN => "VELOCITY_JUMP_MIN", 1.5, "L/s", "change of speed between consecutive samples";
    ACCELERATION_JUMP_MIN => "ACCELERATION_JUMP_MIN", 60.0, "L/s^2", "change of acceleration between consecutive samples";
    JUMP_MEDIAN_FACTOR => "JUMP_MEDIAN_FACTOR", 6.0, "ratio", "a jump must also exceed this multiple of the median change in the window";
    JUMP_MEDIAN_WINDOW => "JUMP_MEDIAN_WINDOW", 0.5, "s", "window of that median";
    SNAP_CHANNEL_MAX => "SNAP_CHANNEL_MAX", 0.25, "range", "value jump of a channel between consecutive samples";
    SNAP_LANDMARK_MAX => "SNAP_LANDMARK_MAX", 0.25, "L", "jump of a landmark between consecutive samples";
    LOOP_CHANNEL_MAX => "LOOP_CHANNEL_MAX", 0.02, "range", "end-to-start difference of a channel";
    LOOP_LANDMARK_MAX => "LOOP_LANDMARK_MAX", 0.01, "L", "end-to-start difference of a landmark";
    LOOP_VELOCITY_MAX => "LOOP_VELOCITY_MAX", 0.25, "L/s", "end-to-start difference of landmark velocity";
    LOOP_FOLLOWER_RESIDUAL_MAX => "LOOP_FOLLOWER_RESIDUAL_MAX", 0.01, "L", "follower residual after the warm-up";
    BALANCE_OUTSIDE_MAX => "BALANCE_OUTSIDE_MAX", 0.1, "L", "distance of the centre of mass projection outside the support region";
    BALANCE_MIN_DURATION => "BALANCE_MIN_DURATION", 0.25, "s", "how long it must stay outside";
    GRAVITY => "GRAVITY", 9.81, "m/s^2", "gravity in world space, for flight";
    FLIGHT_MIN_DURATION => "FLIGHT_MIN_DURATION", 0.1, "s", "shortest flight that is checked";
    FLIGHT_DEVIATION_WARN => "FLIGHT_DEVIATION_WARN", 0.25, "ratio", "RMS relative deviation of vertical acceleration (warning)";
    FLIGHT_DEVIATION_ERROR => "FLIGHT_DEVIATION_ERROR", 0.6, "ratio", "RMS relative deviation of vertical acceleration (error)";
    TWIN_MIN_MOVES => "TWIN_MIN_MOVES", 3.0, "count", "simultaneous mirrored moves for timing.twinned";
    TWIN_MOVE_MIN => "TWIN_MOVE_MIN", 0.1, "range", "size of each such move";
    TWIN_POSE_PAIRS => "TWIN_POSE_PAIRS", 2.0, "count", "mirrored limb pairs with equal values for pose.twinned";
    TWIN_POSE_TOLERANCE => "TWIN_POSE_TOLERANCE", 0.02, "range", "equality of those values";
    TWIN_HOLD_MIN => "TWIN_HOLD_MIN", 0.25, "s", "how long the twinned pose is held";
    OVERLAP_TRAVEL_MIN => "OVERLAP_TRAVEL_MIN", 0.2, "L", "travel of a soft chain's base, in the parent frame, for overlap.none";
    OVERLAP_LAG_MIN => "OVERLAP_LAG_MIN", 1.0, "samples", "lag below this is overlap.none";
    ATTRIBUTION_CHANNELS => "ATTRIBUTION_CHANNELS", 3.0, "count", "channels named by recorded attribution";
    ATTRIBUTION_CANDIDATES => "ATTRIBUTION_CANDIDATES", 3.0, "count", "candidates kept by deep attribution";
    ATTRIBUTION_REDUCTION => "ATTRIBUTION_REDUCTION", 0.5, "ratio", "fraction of the excess a removal must take away";
    SIGNAL_CHANGE_MIN => "SIGNAL_CHANGE_MIN", 0.05, "ratio", "relative change at which a comparison reports a signal";
    STEP_S => "step_s", 1.0 / 60.0, "s", "sample grid step";
    V_MOVE => "v_move", 0.10, "L/s", "moving versus held (enter at 1.2 times, leave at 0.8 times)";
    V_STILL => "v_still", 0.02, "L/s", "still hold versus moving hold";
    HOLD_MIN_S => "hold_min_s", 0.10, "s", "shortest run reported as a hold or a move";
    MIN_RUN => "min_run", 2.0, "samples", "every run-based test: one noisy sample is not an event";
    CURVATURE_SPEED => "curvature_speed", 0.02, "L/s", "below this a trail has no defined curvature";
    CUSP_DEG => "cusp_deg", 120.0, "degrees", "trail direction reversal";
    KEY_MARGIN_S => "key_margin_s", 1.0 / 60.0, "s", "how close an event is to a key time to be at it (default: the grid step)";
    REST_CLEARANCE => "rest_clearance", 0.005, "L", "unlabelled contact clearance";
    REST_SPEED => "rest_speed", 0.05, "L/s", "unlabelled contact speed";
    SOLVER_AGREE => "solver_agree", 0.01, "L/s", "disagreement of measured and solver slip";
    SPEED_REF => "speed_ref", 3.0, "L/s", "top of the trail speed colour ramp";
}

/// The thresholds of one call: the defaults with any overrides applied.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Thresholds {
    values: BTreeMap<String, f32>,
    overridden: BTreeSet<String>,
}

impl Default for Thresholds {
    fn default() -> Self {
        Thresholds::defaults()
    }
}

impl Thresholds {
    /// Every constant at its default.
    pub fn defaults() -> Thresholds {
        Thresholds { values: TABLE.iter().map(|c| (c.name.to_string(), c.value)).collect(), overridden: BTreeSet::new() }
    }

    /// The defaults with `overrides` applied by name; an unknown name is `observe.unknown_constant`.
    pub fn with_overrides(overrides: &BTreeMap<String, f32>) -> Result<Thresholds> {
        let mut t = Thresholds::defaults();
        for (k, v) in overrides {
            t.set(k, *v)?;
        }
        Ok(t)
    }

    /// Override one constant by name.
    pub fn set(&mut self, name: &str, value: f32) -> Result<()> {
        if !self.values.contains_key(name) {
            return Err(OntogenError::new("observe.unknown_constant", format!("there is no constant named `{name}`"))
                .subject(name)
                .hint("use a name of docs/motion-authoring.md section 3.6 or docs/observatory.md section 2.1"));
        }
        if !value.is_finite() {
            return Err(OntogenError::new("observe.constant_value", format!("`{name}` must be a finite number")).subject(name));
        }
        self.values.insert(name.to_string(), value);
        self.overridden.insert(name.to_string());
        Ok(())
    }

    /// The value of a constant; unknown names read as NaN, which fails every comparison.
    pub fn get(&self, name: &str) -> f32 {
        self.values.get(name).copied().unwrap_or(f32::NAN)
    }

    /// True when the constant was overridden.
    pub fn is_overridden(&self, name: &str) -> bool {
        self.overridden.contains(name)
    }

    /// Every constant with the value used.
    pub fn used(&self) -> &BTreeMap<String, f32> {
        &self.values
    }

    /// The names that were overridden.
    pub fn overrides(&self) -> &BTreeSet<String> {
        &self.overridden
    }

    /// `key_margin_s`, which defaults to the grid step `h` of the analysis.
    pub fn key_margin(&self, h: f32) -> f32 {
        if self.is_overridden(KEY_MARGIN_S) {
            self.get(KEY_MARGIN_S)
        } else {
            h
        }
    }

    /// `min_run` and `CONTACT_MIN_SAMPLES` as sample counts (at least 1).
    pub fn samples(&self, name: &str) -> usize {
        let v = self.get(name);
        if v.is_finite() && v >= 1.0 {
            v.round() as usize
        } else {
            1
        }
    }
}
