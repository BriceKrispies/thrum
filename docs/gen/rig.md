# Rig: bones, skin, articulation and pose

`crates/thrum-gen-rig` builds a skeleton from the anatomy graph, computes skin weights for a mesh, and derives the semantic articulation: the controls a creature can be moved by, in what units and over what ranges. It also turns a control state into a pose. The rig is generated from the graph and never inferred from a mesh. The crate doc says so, and it gives the rule that the skeleton has one bone per anatomy segment plus a `root` bone.

## Pieces

| Module | Contents |
|---|---|
| `build` | `build_rig(graph) -> Result<RigData>`: the bones. |
| `skin` | `skin_mesh(mesh, rig, graph, max_influences)`: skin weights. |
| `validate` | `validate_rig`, `validate_skin`. |
| `articulate` | `articulate(graph, rig, mesh) -> Result<Articulation>`: the controls, chains, supports, girdles, landmarks, masses and proxies. |
| `control` | `ControlState`, the channel table, range maps, the limit policy and swing-twist rotations. |
| `solve` | `solve_pose(art, rig, state, opts) -> Solved`: control state to pose. |
| `plan` | `SolvePlan`, `SolveScratch`, `solve_pose_planned`, and the dense state paths. |
| `ik` | The analytic two-bone limb solve, damped least squares for chains, and the aim solver. |
| `pose` | `bind_pose`, `world_matrices`, `skin_matrices`, `deform_positions`, `clamp_pose`. |
| `collide` | Self-collision proxies, pair rules and the `World` used to check contacts. |
| `landmark` | `landmark_position`, `landmark_positions`, `landmark_world`, `center_of_mass`, `effector_world`, `root_matrix`, `to_world`, `tissue_density`. |
| `axes` | `JointAxes`: the geometric directions of the semantic rotation components. |
| `expand` | `expand_attitudes`, `apply_drivers`, `mirror_state`, `validate_drivers`. |
| `select` | Channel names, channel patterns and control selectors (`match_channels`, `match_controls`, `describe_channel`). |
| `identity` | `signature`, `proportion_key`, `diff_articulation` (the identity of an articulation). |
| `derive` | The face control, the groups and the landmarks of an articulation. |

## Bones

`RigData` (in `thrum-gen-core/src/artifact.rs`) holds `bones: Vec<Bone>`. Each `Bone` has:

| Field | Meaning |
|---|---|
| `id` | The anatomy segment id, or `root` for the root bone. |
| `parent` | Index of the parent bone. `None` only for `root`. Parents come before their children. |
| `node` | The anatomy node the bone belongs to. Empty for `root`. |
| `role` | The semantic joint role, copied from the segment's `JointDef`. |
| `joint` | The `JointDef`: kind (`ball`, `hinge` or `fixed`) and limits. |
| `bind_local` | The bind transform relative to the parent (`Transform`: translation, rotation as a quaternion `xyzw`, and scale). |
| `bind_world` | The column-major model-space bind matrix. |
| `inverse_bind` | The column-major inverse of `bind_world`. |
| `length` | The bone's length along its local +Y. |

`RigData::topology_hash()` hashes only bone ids and parent ids. `RigData::rig_hash()` hashes the byte image `canonical_bytes()`, which begins with the tag `thrum-gen-rig/1` and includes the bind matrices.

`build_rig` in `build.rs` sets the bind frames from each segment's geometry. It returns `rig.empty_graph` when the graph has no segments. A segment whose end points are closer than `MIN_BONE_LENGTH` (`1e-5`) is refused with `rig.degenerate_segment`, and a repeated segment id is `rig.duplicate_bone`. The bind frames are the `BindFrames` type in `lib.rs`, which holds the model-space origin and rotation of every bone.

## Validation of the rig

`validate_rig(rig) -> Vec<Diagnostic>` checks the structure: a single root (`rig.multiple_roots`), parents that come before children (`rig.parent_order`), unique ids (`rig.duplicate_bone`), finite values (`rig.non_finite`), and that bind matrices are consistent with their inverses within `INVERSE_BIND_TOLERANCE` (`1e-4`, `rig.inverse_bind`). A parent that does not exist is refused earlier, when `build_rig` runs (`rig.missing_parent_bone`). Rotations must be unit quaternions within `ROTATION_TOLERANCE` (`1e-3`, `rig.rotation`). Joint limits must be ordered (`rig.joint_limits`). A rig with more than one parentless bone is `rig.multiple_roots`.

## Skin weights

`skin_mesh(mesh, rig, graph, max_influences)` in `skin.rs` fills `mesh.joints` and `mesh.weights`. `max_influences` must be between 1 and 4 (`skin.bad_influence_limit`). The mesh format carries at most four influences per vertex.

The rules, from the module doc and the constants in `skin.rs`:

* A vertex is influenced only by the bones of its own node, by the bone its node hangs from (near the node's root), and by the first bone of child nodes rooted near it. Distance alone never selects a bone, so a vertex cannot take weight from an unrelated neighbouring limb.
* Masses that span a joint (bridges) add the two bones they are bound to (`MassBinding`). A mass has full influence within `MASS_CORE` (0.5) of its radii and falls off smoothly to nothing at `MASS_REACH` (1.25).
* The jaw shares weight along the lip line (`LIP_SHARE`, 0.3) and along the jaw seam (`JAW_SEAM_SHARE`, 0.3).
* Brow masses pull on the brow bones.
* Analytic parts are rigid, so they take one bone. Lofts and clumps are skinned along their node's own bone chain, or, without one, like the body surface beneath them.
* A node whose stiffness is at least `RIGID_STIFFNESS` (0.75) is rigid. The stiffness table in `anatomy.md` makes the eye, horn, jaw, eyelid and head rigid. For a rigid node the root blend is scaled by `RIGID_ROOT_FACTOR` (0.3).
* Blending between bones uses a width of `BLEND_K * radius * softness`, limited to `MAX_HALF_FRACTION` (0.5) of the shorter segment. Weights at or below `WEIGHT_EPS` (`1e-6`) are dropped.

The result is that each vertex has up to `max_influences` joint indices and weights. Each row sums to 1 (`skin.not_normalized` if not), and a weight that is not finite is `skin.weight_invalid`. `validate_skin(mesh, rig)` checks the joint indices (`skin.joint_range`), the rows that sum to 1 and the finite weights (`skin.not_normalized`, `skin.weight_invalid`), vertices with no weight (`skin.unweighted`), and the array lengths (`skin.attribute_length`). `skin_mesh` refuses an influence limit outside 1 to 4 (`skin.bad_influence_limit`), a mesh whose region indices fall outside the graph's nodes (`skin.region_out_of_range`), a rig that lacks a bone a graph node requires (`skin.rig_mismatch`), a part skinned to a bone the rig does not have (`skin.unknown_part_bone`), and a rig with more bones than a 16-bit joint index can hold (`skin.too_many_bones`, above 65536).

## Articulation

`articulate(graph, rig, mesh)` (`articulate.rs`) derives the articulation: the controls the creature can be moved by. Its schema is `ontogen.articulation/1` (`ARTICULATION_SCHEMA`). `mesh` contributes only the names of its morph targets, which belong to the `face` control. `UNBOUNDED` is `f32::MAX`, used for an unlimited range.

`Articulation` holds:

| Field | Meaning |
|---|---|
| `signature`, `proportion_key` | Identity of the articulation (see below). |
| `reference_length`, `mass_kg` | The creature's length and mass. |
| `body: BodyDef` | The body bone, its height, and its `axis`. |
| `controls: Vec<Control>` | The controls. |
| `chains: Vec<Chain>` | Chains of joints driven by one control, with their length. |
| `supports: Vec<Support>` | The points that carry the body: an effector control, its node and side, the girdle it belongs to, its rest and attach points, reach limits and contact radius. |
| `girdles: Vec<Girdle>` | Groups of supports, each with an index and a station along the body. |
| `landmarks: BTreeMap<String, LandmarkDef>` | Named points, either a bone offset (`BoneLandmark`) or a centre of mass over point masses (`ComLandmark`). |
| `groups`, `modes` | Named groups of controls, and the modes the creature supports. |
| `drivers: Vec<ControlDriver>` | Controls that set other controls. |
| `axes: BTreeMap<String, JointAxes>` | The semantic axes of each joint. |
| `proxies: Vec<Proxy>` | The collision proxies. |

A `Control` has an `id`, a `kind`, a `node`, the `bones` it moves, a `side`, an optional `mirror`, a list of `Component` values and a `doc`. `ControlKind` has nine variants: `root`, `body`, `attitude`, `chain`, `orient`, `effector`, `gaze`, `face` and `joint`. A `Component` has a `name`, a `unit` (`deg`, `range`, `len`, `metres` or `unit`), a `neutral`, `min` and `max`, a `mirror_sign` and a `doc`.

Two constants shape the derived supports. `GROUND_SHARE` (0.04) is the height, as a share of the body height, under which an effector with no declared role counts as a ground contact. `GIRDLE_SHARE` (0.1) is the share of the body length within which consecutive supports are grouped into one girdle.

## Control state and the solve

A `ControlState` is a map of control channel names to values. `solve_pose(art, rig, state, opts)` (`solve.rs`) turns it into a `Pose`. The stages run in this order, as the solve module doc states: attitudes (expanded), chains and orients, joints, body, effectors and goals, gaze, and limits.

`SolveOptions` carries the limit policy (`limits`, a function from control id to a `LimitMode`), and the goals (`Goal`: an effector, a position, an optional pitch and a weight). The result `Solved` holds the `Pose` and a list of `SolveNote` values. The notes report what the solve did:

* `ClampNote`: a value was held at a limit.
* `ConflictNote`: two requests disagreed.
* `UnboundNote`: a control has no bone to drive.
* `UnreachableNote`: a goal is beyond the reach of its effector.

`LimitMode` (in `control.rs`) defaults to `Clamp`, which uses a soft knee. The limit helpers are `limit_angle`, `limit_swing`, `soft_knee`, `range_map` and `range_unmap`. Rotations are split into swing and twist with `swing_twist` and `decompose_swing_twist`.

`clamp_pose` in `pose.rs` clamps a pose to its limits. Its tolerance is `CLAMP_EPSILON_DEG` (`1e-3` degrees). `plan.rs` resolves everything the solve needs once (bone and channel indices, limit keys, limb geometry, attitude and driver tables) into a `SolvePlan`. `solve_pose_planned` takes that plan and a `SolveScratch`, so a dense state is solved without looking anything up by name.

## Inverse kinematics

`ik.rs` has three solvers:

* The analytic limb solve: two bones with a hinge at the middle, plus an end segment. The source comment records that it follows the leg solve of the animation crate, which is not vendored.
* Damped least squares for chains and longer limbs, with `DLS_LAMBDA` (0.05), `DLS_STEP` (`1e-3`) and `DLS_ITERATIONS` (24).
* An aim solver, for gaze and orientation.

## Pose and skinning

`pose.rs` provides the forward kinematics: `world_matrices` composes the local transforms down the hierarchy, `skin_matrices` gives the matrices the skin applies (world times inverse bind), and `deform_positions` applies linear-blend skinning to the bind positions. `bind_pose` gives the rest pose.

## Collision proxies

`collide.rs` derives self-collision proxies from the anatomy, not from a mesh or from a body-plan string. There is one tapered capsule per bone, sized by the segment's own radii, and one sphere per sizeable blob (haunch, shoulder, chest), with a minimum radius of `BLOB_MIN_RADIUS` (0.035 m). Each `Proxy` has an `id`, its `bone` and `node`, a `PartClass`, two end points `a` and `b`, and radii `ra` and `rb`.

`CollisionModel` holds the proxies, their bones and the `PairInfo` values, which say which pairs may touch. `CollideOptions` carries the strength of the response, the allowed fraction of overlap (`allow_frac`), per-class and per-pair allowances (`class_allow`, `pair_allow`), and caps on swivel, abduction and chain angles. `demand` gives the separation a pair demands once it is `over` metres beyond its allowance. The demand grows smoothly from zero, and below zero it is the clearance the pair may still use up. `demand_soft` is the same demand, except that it gives up on overlaps too deep to be soft tissue pressing together (an overlap beyond 0.6 of the smaller radius, gone by 1.4 times it). `World` holds the world-space proxies of one pose (end points and radii, as parallel vectors), and `Contact` records one contact.

## Identity

`identity.rs` gives an articulation its identity. `signature` is the structural signature. `proportion_key` is a key over the proportions. `diff_articulation(a, b)` returns an `ArticulationDiff`, with `ComponentChange` and `SupportChange` values for each change. These let a change to a creature be reported in terms of its controls.

## Source files

* `crates/thrum-gen-rig/src/build.rs`: bones and the bind frames.
* `crates/thrum-gen-rig/src/skin.rs`: skin weights.
* `crates/thrum-gen-rig/src/validate.rs`: rig and skin validation.
* `crates/thrum-gen-rig/src/articulate.rs`: the articulation.
* `crates/thrum-gen-rig/src/solve.rs`, `plan.rs`, `control.rs`, `expand.rs`: the solve and the control state.
* `crates/thrum-gen-rig/src/ik.rs`: the solvers.
* `crates/thrum-gen-rig/src/pose.rs`: forward kinematics and skinning.
* `crates/thrum-gen-rig/src/collide.rs`: collision proxies and pair rules.
* `crates/thrum-gen-rig/src/landmark.rs`, `axes.rs`, `select.rs`, `derive.rs`, `identity.rs`: the rest of the articulation.
* `crates/thrum-gen-rig/tests/`: `rig_structure.rs` and `skinning.rs`, with `tests/common/mod.rs`.
* `crates/thrum-gen-core/src/artifact.rs`: `RigData`, `Bone`, `Pose`, `Transform`.
