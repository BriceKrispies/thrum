# Geometry: mesh synthesis

`crates/thrum-gen-mesh` turns an `AnatomyGraph` into one closed, connected triangle mesh (`MeshData`, defined in `crates/thrum-gen-core/src/artifact.rs`), followed by its analytic parts. The crate runs on one thread with fixed iteration orders, so the same graph and quality give a bit-identical mesh. The crate doc lists the stages of the field path, and the head and body cages are separate paths.

## Entry points

| Function | Purpose |
|---|---|
| `synthesize_mesh(graph, quality) -> Result<MeshData>` | Build the mesh. |
| `synthesize_mesh_with_stats(graph, quality) -> Result<(MeshData, MeshStats)>` | The same, with `MeshStats` describing what was done. |
| `validate_mesh(&MeshData) -> MeshReport` | Check a mesh. Never panics. |
| `surface_intersections(mesh, max)` | Non-adjacent triangle pairs that intersect, up to a limit. |
| `field_distance(graph, p)` | The composed field at a point, negative inside, without thin-feature stabilisation. |
| `MeshField::new(graph, quality)` / `MeshField::exact(graph)` | The field a quality level meshes, and the unstabilised field. |
| `cell_size(graph, quality)` | The grid cell size for a quality level. |
| `body_cage(graph, quality)` | The `body.v1` cage result, or `None` when the graph has no designed form. |
| `head_cage(graph, quality)` | The `head.v1` cage result, or `None` when the graph has no head or no landmarks. |
| `head_sculpt(graph, quality)` | The sculpt stack of a face-cage head (`HeadSculpt`). |
| `morph_names()` | The names of the face blend shapes. |
| `eyelid_closing_angle(part)` | The rest-to-closed angle of an eyelid part, about its X axis. |

`MeshQuality` is `Low`, `Medium` or `High`. `MeshStats` records the quality, the cell size, the grid dimensions, the nodes that were thickened, the triangles before cleanup, the filled pocket samples, the collapsed and flipped edges, the dropped components and islands, the UV charts, the chart index of every vertex, and the diagnostics.

## Two paths

`synthesize_mesh_with_stats` first checks the graph (`check_graph`). Then it chooses a path:

1. **Designed body form.** When `graph.form` is present, the body is built as one fixed-topology quad cage, `body.v1` (`body.rs`, `body_mesh.rs`). It is joined ring to ring with the head cage and subdivided twice. No field is extracted.
2. **Field path.** When there is no form, the body is extracted from the implicit field. If the form exists but the body cage fails, the code falls back to the field and adds the warning `mesh.body_cage_fallback`. If there is no form at all, it adds the info `mesh.body_form_missing`.

Heads with landmarks are built separately, as `head.v1` or `face.round.v2`, and stitched to the body at the neck.

## The implicit field

`MeshField` (`field.rs`) composes one smooth swept volume per anatomy node with the masses bound to it. The composition follows the anatomy hierarchy:

* Each node's chain is resampled as a centripetal Catmull-Rom spine through its joints (the module doc of `field.rs`; the point function is the private `catmull_rom`, in Barry-Goldman form). Radii and section shapes are keyed at the joints and interpolated along arc length.
* `own(n)` is the node's swept volume, smooth-unioned with its additive masses and carved by subtractive ones.
* A node meets only its parent with a smooth union (`smooth_min`). Every other pair of nodes meets with a plain `min`, so left and right legs, the two ears and similar pairs never web together.
* The weight of a node's parent blend is 1 within `R = 1.5 * max root radius + 1.5 * blend` of the node's root, and fades to 0 at `2R`.

Blend radii are scaled by tissue. Hard tissue (`bone`, `keratin`, `eye`) uses a crisp blend. Muscle is scaled by `form.softness` and `form.mass_definition`. Other soft tissues use `form.softness`. These are read from the art values in `AnatomyGraph.art`.

### Thin-feature stabilisation

At a quality level with cell size `h`, every radius and every additive mass semi-axis is raised to at least `0.5 * THIN_FEATURE_CELLS * h`, which is `0.8 h`. `THIN_FEATURE_CELLS` is 1.6, so a section is at least 1.6 cells thick. This is what keeps thin ears, fins and tail tips from producing holes. The nodes that needed it are listed in `MeshStats::thickened_nodes`.

## Quality levels and cell size

`cell_size(graph, quality)` in `field.rs` divides the largest extent of the graph's bounding box by a level-dependent divisor, with a floor of 2 mm:

| Quality | Divisor | Smallest cell |
|---|---|---|
| `Low` | 48 | 0.002 m |
| `Medium` | 80 | 0.002 m |
| `High` | 128 | 0.002 m |

The cell size is increased when the sampling grid would exceed a budget of `6.0e6` cells (`CELL_BUDGET`). The grid covers the field's bounds padded by three cells.

## Extraction

`extract.rs` samples the field on a uniform grid and extracts the isosurface by marching tetrahedra on the Kuhn (Freudenthal) decomposition. Each cube is split into six tetrahedra along its main diagonal, so neighbouring cubes agree on every face diagonal.

Before extraction, an exterior flood fill runs over the sampling grid (`extract.rs`, the function that starts "Exterior flood fill"). Every outside sample that cannot be reached from the grid boundary is turned inside. This stops an enclosed cavity from forming, and the count is reported as `filled_pocket_samples`.

The output is a closed 2-manifold with edge-welded vertices.

## Cleanup and fairing

`cleanup.rs` runs the following, in order:

* Short-edge collapse and edge flips under the link condition, which keep the mesh a closed 2-manifold.
* Projection of vertices onto the isosurface.
* Volume-preserving tangential Taubin smoothing, re-projected after each pass (`taubin`, two iterations in the final pass).
* Removal of degenerate triangles.
* Removal of inverted components, which is a safety net behind the flood fill. Tiny detached islands of the grid surface are also removed and counted as `dropped_islands`.
* Outward orientation and position uniqueness.

## Attributes

After cleanup, every vertex receives its attributes:

* `normals`: field-gradient normals (`field_normal`).
* `regions`, `region_t`, `region_names`: the anatomy node that dominates the vertex, and the position along that node's chain from root (0) to tip (1).
* `tissue`: the `Tissue` index of the vertex.
* `zones`, `zone_names`: the material zone. The zone names are chosen by the anatomy compile.
* `flow`: a unit tangent of the surface flow along the body, from root to tip.
* `part_ids`, `vertex_part`: the semantic part of each vertex. The ids come from the structure the vertex came from, not from geometry indices, so an id is stable across individuals, regeneration and revision. The table is sorted. The code is in `partid.rs`, and the design-side id format is in `design.md`.

## Analytic parts

Eyes, eyelids, claws, hooves and teeth are tessellated analytically from their descriptions (`parts.rs`). Each is a closed component appended after the continuous surface, and `MeshData::parts` lists them with their vertex and index ranges. Each part is a lattice of unique positions and a list of rectangular patches whose rows index the lattice.

Eyelids are shells hinged about the eye's X axis. `EYELID_INNER` (1.06) and `EYELID_THICKNESS` (0.06) are the shell's inner radius and thickness, both relative to the eye radius. `eyelid_closing_angle` gives the rotation from rest to closed.

Lofts (`loft.rs`) make the secondary shapes: ears, horns, crests, plumes and tails as closed swept solids. A loft is a designed profile swept along a Catmull-Rom path, in rotation-minimising frames (double reflection). Fur clumps are tapered strips along a path, and feet are small fixed-topology cages. Lofts and clumps are skinned along their node's own bone chain, and the other analytic parts are rigid (see `rig.md`).

## The head: `head.v1` and `face.round.v2`

Heads with landmarks use fixed-topology quad cages, so that every individual has the same vertices, faces, creases, groups, zones and UV layout. Only positions differ. Each cage is subdivided twice with Catmull-Clark (`subdiv.rs`, with semi-sharp creases and boundaries, expressed as explicit linear stencils), so positions, UVs, group weights and morph deltas subdivide with the same weights.

* `head.v1` (`cage.rs`, `head.rs`): 12 rings of 20 columns (`CAGE_RINGS` and `CAGE_COLUMNS`). Loops are snapped to the landmarks (eyes, lips, corners, chin). Other vertices are projected onto the head field along the cage's radial direction. A strip stitches the head to the body's grid surface at the neck.
* `face.round.v2` (`face_cage.rs`): the round-mammal head cage, a tube of 13 rings of 20 columns from the neck seam. It is selected when the graph's archetype names the `face.round.v2` design (`head_form::design(graph)`, with `thrum_gen_design::head_form::FACE_CAGE`). Its sculpt stack is the head archetype's default stack with the graph's sculpt edits applied (`sculpt.rs`, `ontogen.sculpt/1`), so operators act on regions of the cage and not on individual vertices.

A `head.v1` head has no stack. `head_sculpt` returns `None` for it.

## The body cage: `body.v1`

`body.rs` builds the body from the designed form. Every chain is a tube of rings with a fixed column count for its kind. The constants are:

| Constant | Value | Use |
|---|---|---|
| `BODY_ID` | `body.v1` | The cage id. |
| `TRUNK_COLUMNS` | 20 (equal to `COLS`) | Columns around the trunk. |
| `TRUNK_RINGS` | 28 | Rings along the trunk. |
| `LIMB_COLUMNS`, `TAIL_COLUMNS` | 12 | Columns around a limb or tail. |
| `LIMB_RINGS`, `TAIL_RINGS` | 14, 12 | Rings along a limb or tail. |
| `END_DOME_RINGS` | 3 | Rings in each end dome. |
| `REAR_RINGS` | 5 | Rings in the rear of the trunk. |
| `LIMB_PATCH`, `LIMB_PATCH_ALT` | (2, 4), (4, 2) | Patch layouts for a limb. |

`BodyCage`, `BodyChainCage` and `BodyJunction` hold the cage data.

## Morphs

`morph.rs` builds the face blend shapes from a small table of operators on cage vertex groups, in the head frame. Lids rotate about the eye centre so they slide over the eyeball. The jaw rotates about its hinge. Lips, mouth corners, brows, cheeks and the nose translate. Deltas are computed on the cage of the left side and mirrored. `morph_names()` lists the names. The mesh's `morphs` field is a list of `MorphTarget` values with sparse per-vertex deltas.

The open mouth is built by `mouth.rs`. It is set by face values (`mouth.gape`, `mouth.interior.height`, `tongue.*`, `teeth.upper.*`, `teeth.lower.*`). The closed mouth is the construction, and the open mouth is a separate interface.

## UV atlas and tangents

`uv.rs` lays out the atlas. Each anatomy node gets one cylindrical chart: `u` is the angle about the node's spine, scaled by the node's mean radius, and `v` is the arc length. Planar charts cover caps. Each analytic part has its own chart, and the head cage has a fixed chart. `ChartKind` is one of `Cylindrical`, `Planar`, `Part` or `Cage`. `UV_GUTTER` is `8/1024`, the space between charts. Tangents come from the UV derivatives and are stored in `MeshData::tangents` with handedness in `w`.

## Validation

`validate_mesh` (`validate.rs`) welds vertices by exact position before any topological count, so UV seams do not count as boundaries. It reports the checks below. Each check has a field of `MeshReport` and a diagnostic code.

| Check | `MeshReport` field | Code |
|---|---|---|
| Triangle area under 1e-12, or repeated indices | `degenerate_triangles` | `mesh.degenerate` |
| Edges not shared by exactly two triangles, or vertices whose fan is not one closed disc | `non_manifold_edges`, `non_manifold_vertices` | `mesh.non_manifold` |
| Edges used by one triangle | `boundary_edges` | `mesh.boundary` |
| Edges traversed the same way by both triangles | `inconsistent_winding` | `mesh.winding` |
| Components on the welded topology, not equal to 1 plus the number of parts | `connected_components` | `mesh.components` |
| A part range outside the mesh, overlapping another part, or not closed | | `mesh.part` |
| Zones or tissue that are neither empty nor one per vertex | | `mesh.zones` |
| Normals missing, non-finite, or with length outside 0.99 to 1.01 | `invalid_normals` | `mesh.normals` |
| UVs missing, non-finite, or outside `[0, 1]` | `invalid_uvs` | `mesh.uvs` |
| A non-finite vertex attribute | `non_finite_attributes` | `mesh.non_finite` |
| Array lengths that disagree, indices out of range, or a region index past `region_names` | | `mesh.attribute_length` |
| Non-adjacent triangle pairs that intersect | `self_intersections` | `mesh.self_intersection`, or `mesh.self_intersection_partial` when the budget runs out |
| An inward ray leaving the mesh within 0.6 times the median edge length | `thin_vertices` | `mesh.thin` |

The intersection test uses a spatial hash with at most `SELF_INTERSECTION_PAIR_BUDGET` (200000) pair tests. `THIN_TEST_BUDGET` (2000000) bounds the thickness test, and `THIN_THRESHOLD` is 0.6. The report also gives vertex and triangle counts, surface area, signed volume (positive for an outward closed mesh), bounds and `uv_coverage`.

The codes the synthesiser itself emits are `mesh.body_form_missing`, `mesh.body_cage_fallback`, `mesh.head_cage_fallback`, `mesh.head_landmarks_adjusted`, `mesh.sculpt_edit_skipped`, `mesh.body_node_uncovered`, `mesh.too_many_nodes`, `mesh.too_many_zones`, `mesh.grid_budget`, and the cage errors `mesh.head_cage`, `mesh.face_cage` and `mesh.uv_atlas`.

## Analysis

`crates/thrum-gen-mesh/src/analysis/` measures a finished mesh. `analyse` (defined in `analysis/measure.rs`, re-exported from `analysis`) reads positions, indices, `part_ids` and `vertex_part`, and returns a `MeshAnalysis` with a `PartGeometry` per part id, the `SeamMeasure` values between neighbouring parts, intersections and attachments. `analysis/topology.rs` gives surface topology and defects (`Topology`, `Defects`) and a ray caster (`RayCaster`) for any subset of a mesh. `analysis/grid.rs` is the triangle grid behind the ray casts and nearest-point queries. `analysis/realized.rs` exports `shape_measures`, the shape-language proxies that the profile check in `thrum-gen-design` reads.

## Determinism

`MeshData::geometry_hash()` is the SHA-256 of `MeshData::canonical_bytes()`. That byte image covers positions, normals, tangents, UVs, regions, indices, joints, weights, tissue, zones and flow, and begins with the tag `thrum-gen-mesh/1`. The same graph and quality give the same hash on the same build and target. The mesh crate uses no clocks and no threads, and every loop has a fixed order. Hash maps are used only for lookups.

Changing a constant in this crate changes the output and requires a new generator version (see `determinism.md`).

## Source files

* `crates/thrum-gen-mesh/src/lib.rs`: entry points, `MeshStats`, the two paths.
* `crates/thrum-gen-mesh/src/field.rs`: the implicit field, `cell_size`, `MeshField`, thin-feature stabilisation.
* `crates/thrum-gen-mesh/src/extract.rs`: the grid, the exterior flood fill, marching tetrahedra.
* `crates/thrum-gen-mesh/src/cleanup.rs`: collapse, flips, projection, Taubin smoothing, orientation.
* `crates/thrum-gen-mesh/src/parts.rs`: analytic parts.
* `crates/thrum-gen-mesh/src/loft.rs`: lofted secondary shapes.
* `crates/thrum-gen-mesh/src/cage.rs`, `head.rs`, `face_cage.rs`: the head cages.
* `crates/thrum-gen-mesh/src/body.rs`, `body_mesh.rs`: the body cage.
* `crates/thrum-gen-mesh/src/subdiv.rs`: Catmull-Clark subdivision with stencils.
* `crates/thrum-gen-mesh/src/sculpt.rs`: applying the head sculpt stack.
* `crates/thrum-gen-mesh/src/morph.rs`, `mouth.rs`: face blend shapes and the open mouth.
* `crates/thrum-gen-mesh/src/uv.rs`: the UV atlas and tangents.
* `crates/thrum-gen-mesh/src/partid.rs`: semantic part ids.
* `crates/thrum-gen-mesh/src/validate.rs`: `validate_mesh`.
* `crates/thrum-gen-mesh/src/analysis/`: geometry measurements.
* `crates/thrum-gen-mesh/tests/`: the mesh tests. `tests/data/head_form_samples.txt` and `tests/data/head_mesh_hashes.txt` hold pinned head samples and hashes.
* `crates/thrum-gen-mesh/tests_pending/sculptural.rs`: a test file held outside the test set (see `README.md`).
