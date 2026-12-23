//! The biped trunk: pelvis, belly, chest and shoulders over an upright spine.

use crate::library::quadruped_trunk::{StationDef, Trunk, TrunkPlan};

/// Biped: the rear end is a cap under the pelvis (no station), then pelvis, belly, chest and
/// shoulders.
pub(crate) const BIPED: [StationDef; 5] = [
    ("", "pelvis", -1.0, [0.60, 0.62, 0.55, 2.2, 2.2, 0.90, 0.90, 0.10]),
    ("pelvis", "pelvis", 0.16, [1.12, 1.00, 1.00, 2.4, 2.3, 0.85, 0.80, 0.30]),
    ("belly", "belly", 0.45, [0.92, 0.95, 0.88, 2.3, 2.1, 0.90, 0.85, 0.20]),
    ("chest", "chest", 0.72, [1.04, 1.00, 1.18, 2.5, 1.7, 0.80, 0.50, 0.35]),
    ("shoulders", "shoulders", 0.92, [1.00, 1.06, 0.96, 2.6, 2.0, 0.70, 0.60, 0.35]),
];

/// The biped trunk module: the same construction as the quadruped trunk over this station table.
pub(crate) static MODULE: Trunk = Trunk::new("biped_trunk", TrunkPlan::Upright);

/// The trunk of a body with no weight-bearing limbs: the same construction over the sole table,
/// its underside laid on the ground.
pub(crate) static SOLE_MODULE: Trunk = Trunk::new("sole_trunk", TrunkPlan::Sole);
