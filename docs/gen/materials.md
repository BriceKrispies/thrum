# Materials: palettes, markings, shading and baked textures

`crates/thrum-gen-material` turns a creature's genome, development state and mesh into its appearance. `resolve_material` produces one `MaterialDescriptor` (in `crates/thrum-gen-core/src/artifact.rs`). That descriptor is the single description of the surface. `shade` evaluates it at one surface point, and `bake_textures` rasterises the shading function into UV-space textures. The renderer and the glTF export both use the descriptor and the baked textures, so an exported model matches the in-engine one.

```text
species + seed + DevelopmentState + env --resolve_material--> MaterialDescriptor
MaterialDescriptor + AnatomyGraph + marks --prepare--> MaterialContext
MaterialContext + MeshData + AnatomyGraph + size --bake_textures--> BakedTextures
                                                  (base_color, metallic_roughness, normal, fur, fur_params)
MaterialContext + SurfaceSample --shade--> Texel (rgb, roughness, metallic, normal perturbation)
```

## The descriptor

`MaterialDescriptor` holds:

| Field | Meaning |
|---|---|
| `surface` | The surface treatment: `fur`, `scales` or `skin`. |
| `palette` | The id of the chosen palette. |
| `base`, `belly`, `accent`, `feature`, `eye` | The five colours, as sRGB `Rgb` values. |
| `pattern` | A `PatternInstance`: kind (`none`, `spots`, `stripes` or `patches`), scale in metres, contrast, a seed, and the structure kinds it covers. |
| `region_rules` | `ResolvedRegionRule` values: a selector, a colour, a starting point along the structure, a strength and an optional roughness. |
| `countershade` | The strength of the dorsal-to-ventral gradient toward the belly colour. |
| `roughness` | The base roughness. |
| `metallic` | Always zero in the resolved descriptor. |
| `coat`, `greying`, `sheen` | Coat thickness, age greying and sheen, each in `0..1`. |
| `marks` | Feature anchors (scars, cosmetic marks, truncations) that are not orphaned. |

`Rgb` is `[Fx; 3]`, sRGB, and each colour is written as `#rrggbb` in the species file.

## Resolution

`resolve_material(species, seed, env, state)` in `crates/thrum-gen-material/src/resolve.rs` makes every choice. Each choice has its own named stream in the `material` subsystem, so one choice never changes another. The `determinism.md` file lists the stream keys.

* **Palette.** The palette is drawn by weight from the stream `palette`. When the archetype names allowed palettes, the weights of the others are zeroed, unless that would leave no palette. The draw is always consumed. The art value `art.look.palette` pins the palette to a 1-based position in `material.palettes`.
* **Colours.** `base`, `belly`, `accent` and `feature` are each drawn from the palette's colour range, with the streams `palette.<name>`. `eye` uses `palette.eye`.
* **Pattern.** One pattern is chosen by weight from the stream `pattern`. Its scale and contrast are drawn from `pattern.scale` and `pattern.contrast`, and its seed from `pattern.seed`. The trait `trait.marking_intensity` scales the contrast by `0.5 + m`.
* **Sun pigment.** When `adapt.pigment` is above zero, the base and accent colours are multiplied by `1 - 0.45 * p`.
* **Region rules.** Each rule in the species is resolved. Its colour can be a role (`base`, `belly`, `accent`, `feature` or `eye`) or a literal `#rrggbb`.
* **Markings.** Each marking program in `material.markings` has the stream `marking.<program>`. The first draw decides presence, against the program's `chance` expression. The second draw is stored as the variation (`from_t`). The third picks a light or dark colour where the definition leaves it open. All three draws are made whether or not the marking is present, so the stream layout does not depend on the outcome.
* **Dominance and exclusion.** After all draws, a deterministic filter applies. A program listed in an earlier marking's `excludes` is dropped. The major programs are `dorsal_stripe`, `saddle`, `rosettes` and `brindle`, and at most one major program is kept. At most two minor programs are kept.
* **Marking colour.** A marking with an empty colour uses the belly colour for `blaze` and `belly`, the belly colour for `socks` when the light draw succeeded, and the accent colour otherwise.
* **Coat, greying, sheen.** The species expressions `coat`, `greying` and `sheen` are evaluated and clamped to `0..1`.

The marking programs the resolver accepts are sixteen: `dorsal_stripe`, `saddle`, `mask`, `blaze`, `socks`, `tail_rings`, `rosettes`, `brindle`, `points`, `belly`, `cap`, `bib`, `tail_tip`, `ear_tips`, `flank_spots` and `gloves`. `validate_species` accepts only the first ten. The species file documentation (`species-and-genetics.md`) describes the difference.

Expressions read the environment `env`, which for materials provides `trait.*`, `adapt.*` and the art values. `resolve_material_unfiltered` is a test-only variant that keeps markings before the filter, so the draw isolation can be tested.

## Marking programs and placement

`marking.rs` implements the marking programs. Each program is a function of a bind-pose surface point and the creature's landmarks. It returns a mask in `0..1`, which the shader multiplies by the marking's strength and blends toward the marking colour. Edges are made irregular with low-frequency noise on a normalised distance, so the centre of a marking is always fully inside it.

`placement.rs` places marking elements by anatomy. Every element evaluates a signed distance per part and blends the parts by their membership weights. The part decides where the element applies, and the edge falls by the element's own measure, inside a part and not on its boundary.

`parts.rs` gives the semantic part of each vertex a region. `Region` is one of `Skull`, `Muzzle`, `Nose`, `Jaw`, `Mouth`, `Brow`, `Cheek`, `Eye`, `Ear`, `Horn`, `Neck`, `Pelvis`, `Waist`, `Ribcage`, `Trunk`, `Limb`, `Tail` or `Other`. `PartClass` is the parsed form of the part id, with a `LimbSeg` for the segment of a limb (`Girdle`, `Upper`, `Joint`, `Lower`, `Wrist`, `Paw` or `Whole`).

`scheme.rs` holds the authored marking scheme. It is a list of `Placed` elements. Each element is one marking program with one of four palette roles (primary, secondary, accent and dark), and per-individual variation of extent, edge style and size. The scheme names the programs `mask`, `blaze`, `cap`, `bib`, `socks`, `saddle`, `tail_tip`, `tail_rings`, `ear_tips`, `dorsal_stripe`, `flank_spots` and `gloves`.

`lines.rs` paints clean lines: the lip line and the lid rims. The lines are laid along the mesh edges of a fixed-topology face cage, from its named vertex groups. A line is a connected chain of real mesh edges whose two ends both carry a high share of the group's strongest weight. Painting is a distance to those edges in 3D, so the width is constant.

## Shading

`shade(ctx, sample)` in `shade.rs` is a pure function of a `SurfaceSample` (a bind-pose point, normal, region, zone, tissue and flow) and a `MaterialContext`. It returns a `Texel` with `rgb`, `roughness`, `metallic` and a unit normal perturbation in `+Z`-up coordinates. It uses no clocks and no randomness other than the seeds, which are hashed from the descriptor (`coat_seed`, `noise.rs`).

`prepare(desc, graph, marks)` builds the `MaterialContext` once, from the descriptor, the graph and the feature marks. The context holds the feature spheres (`feature_spheres`), the eyeball geometry (`EyeBallF`), the coat seed and the art values the shading reads (`paint.*`, `material.*` and `face.*`).

`shade_impl` builds the albedo from the palette colours, the region rules, the markings and the head features (the eyes, the lid faces, the lips, the nose pad, the cheeks, the ears and the muzzle patch). It then applies the shared shading. The comments in the code name these steps:

* Countershading: the gradient by orientation and by blurred zone weight, with a belly lift. The two combine as a screen. On the head only a surface that really faces down is countershaded, and never the lips.
* Value structure: top plane, spine, chest, extremities and form shadow, kept as shared multiplicative shading.
* Tints: colours that fall off smoothly with distance from their landmark. They belong to the base colour, so markings paint over them.

Lines (`paint_lines`), the detail normal (`detail_normal`, with scales for `scales` treatment and strand groups and fur breaks for `fur`) and the eye texel (`eye_texel`) are separate functions that `shade_impl` calls. The code does not state a single fixed order for every one of them.

The shading uses a `Tissue` class (`classify`, returning a `Class`) to choose roughness and sheen. The values come from the art keys `material.<tissue>_roughness_min`, `_roughness_max` and `_sheen` (for example `material.muscle_sheen`). Coat roughness is `material.coat_roughness` or `paint.coat_roughness`, where the paint value is clamped to `0.05..1`.

`palette_scheme(desc, graph)` returns the `PaletteScheme` built from the descriptor's colours for the shading.

`occlusion.rs` computes ambient occlusion analytically. `Occluders` are the anatomy's swept segments and masses, tested along a fixed fan of directions. `ambient_occlusion(graph, position, normal)` returns an occlusion factor for the point. It is deterministic and uses no lighting.

## Baked textures

`bake_textures(ctx, mesh, graph, size)` in `bake.rs` returns `BakedTextures`:

| Field | Format | Contents |
|---|---|---|
| `base_color` | `size x size` RGBA8 | sRGB base colour, alpha 255. This is the glTF `baseColorTexture`. |
| `metallic_roughness` | `size x size` RGBA8 | `R` is 255, `G` is roughness, `B` is metallic, `A` is 255. The glTF packing is `metallicRoughnessTexture`. The shading sets metallic to zero, so `B` is zero in practice. |
| `normal` | `size x size` RGBA8 | Tangent-space normal, written as `n * 0.5 + 0.5`. The flat normal is `(128, 128, 255)`. This is the glTF `normalTexture`, `+Y` up, handedness from the mesh tangents. |
| `fur` | half the edge, at least 16 texels, RGBA8 linear | The fur description, described below. Empty (0x0) when there is no fur. |
| `fur_params` | `FurParams` | `max_length`, `strand_spacing`, `uv_metres` and `tip_lighten`. All zero when there is no fur. |

The bake works like this:

1. The three images are filled with the base colour, the base roughness and the flat normal.
2. Every triangle is rasterised in UV space with pixel-centre sampling. `(0, 0)` is the top-left corner, as in glTF. A texel on a shared edge is written by both triangles, and the later one wins, which is deterministic.
3. At each covered texel the position and normal are interpolated barycentrically. The triangle's vertices are grouped by node and tissue, and each group is shaded with `region_t` and `flow` interpolated among its own vertices. The zone membership used is blurred over five rounds of neighbour averaging (`ZONE_BLUR_ROUNDS`), so zone boundaries do not follow triangle edges. Up to three zones per group are used (`ZONES_PER_GROUP`). The results are blended by squared barycentric weight.
4. The normal is re-expressed in the mesh's tangent frame when the mesh carries tangents, then blended, normalised and stored.
5. Dilation. Each texel records the UV chart it was rasterised for. The images are grown outward one texel per pass from filled neighbours of the same chart, for `max(ceil(4 * size / 1024), 6)` passes (`GUTTER_TEXELS` is 6). A chart's colour does not leak into another chart's interior.

A mesh with missing or mismatched per-vertex arrays, out-of-range indices, or an empty graph gives textures filled with the base values. `mesh_is_bakeable` decides this, and nothing panics. Triangles with non-finite or degenerate UVs are skipped.

### Threads

The two costly passes run on `std::thread::scope` workers. The thread count is `ONTOGEN_BAKE_THREADS` when that variable is a positive integer, and the machine's parallelism otherwise. Pass 1 cuts texel rows into bands of 8. Edge detection runs per band. The resample of flagged texels runs over chunks of 256. Workers write only to their own rows or texels, and results are collected in index order (`par_map`). The output does not depend on the thread count. The test `tests/threads.rs` bakes with 1, 2, 3 and 8 threads and compares the images and statistics.

`bake_textures_stats` and `bake_textures_threads` expose the statistics and the thread count. `texture_hashes(&BakedTextures)` gives a hash of each image for comparing builds. Setting `ONTOGEN_BAKE_STATS` prints the work counts and the hashes to standard error.

## The fur map

`fur.rs` bakes `BakedTextures::fur`, the description that the renderer uses to grow fur. The renderer is outside this crate. The fur map is linear RGBA8 over the same UV layout as the albedo, at half its edge (`fur_map_size` is `max(size / 2, 16)`).

| Channel | Meaning |
|---|---|
| R | Fur length as a share of `fur_params.max_length`. Encoded as `R = length / max_length` in `0..255`. |
| G | Strand density, `0..1`. |
| B | Droop, `0..1`: how far strands lie down toward gravity instead of along the flow. |
| A | Clumping, `0..1`: how strongly strands gather toward their clump's centre toward the tip. |

`FurParams` carries `max_length` (metres, the length that R = 255 stands for), `strand_spacing` (metres between strands, default `0.0036 * 0.35 m` scaled by height, about 1.26 mm), `uv_metres` (metres of surface per UV unit, the mean scale of the atlas) and `tip_lighten` (how much lighter tips are, default 0.25).

Each vertex is placed in one of eleven regions (`REGIONS`): `face`, `muzzle`, `body`, `belly`, `chest`, `ear`, `tail`, `tail_tip`, `leg`, `feather` and `paw`. The region comes from the semantic part and from the surface normal. The default lengths are in `DEFAULT_LENGTH`, in metres, for a 0.35 m creature. The lengths and the strand spacing scale with the creature's bind-pose height, clamped to `0.25..8` times the reference.

The bare parts are exactly zero. These are the eyes, nose, mouth, horns, and any part whose id contains `/claw`, `/hoof`, `/nail` or `/pad`, along with the zones `nose`, `mouth`, `lips`, `pad`, `hoof` and `horn`, and keratin, pad and eye tissue. The other values are smoothed over the welded mesh (`BLUR_ROUNDS`, 3 rounds), and are interpolated into the map and dilated like the other images.

### Art keys that tune the fur

The fur settings read these keys from `AnatomyGraph.art`:

| Key | Default | Use |
|---|---|---|
| `fur.enabled` | 1 for `fur` surface treatment, otherwise 0 | Fur on when at least 0.5. |
| `fur.length.<region>` | the default table, scaled by height | Length in metres, for the eleven regions. |
| `fur.length_scale` | 1 | Multiplies every length. |
| `fur.density` | 1 | Multiplies the densities, clamped to `0..2`. |
| `fur.clump` | 0.5 | Global clumping strength, clamped to `0..1`. |
| `fur.droop` | 1 | Multiplies droop, clamped to `0..3`. |
| `fur.tip_lighten` | 0.25 | Tip lightening, clamped to `0..1`. |
| `fur.spacing` | `0.0036 * 0.35 * height scale` | Strand spacing in metres, clamped to `1e-4..0.05`. |

`face.ear.fur.length`, when set, gives the ear's fur in ear widths, unless `fur.length.ear` overrides it.

## Surface validation

`surface_findings(...)` in `validate.rs` checks a baked surface and reports category E critique findings (see `design.md`). It evaluates the marking elements over the mesh triangles, placed by the mesh's semantic parts, as the bake did, and reads the baked textures. The module doc gives these finding families:

* `surface.decal_cut.<element>`: a marking boundary that runs along a part boundary over a long stretch, so the marking reads as a decal cut at the part's edge.
* `surface.fragmented.<element>`: an element meant to be one shape whose coverage splits into disconnected islands on one part.
* `surface.seam`: a colour discontinuity across UV seams.
* `surface.roughness.<tissue>`: baked roughness outside the convention for a tissue.
* `surface.contrast.<element>`: a marking whose value contrast against the coat is outside the marking contrast range.

The code also defines `surface.marking_edges_inside_parts`, `surface.marking_is_one_shape`, `surface.marking_contrast`, `surface.roughness_convention` and `surface.no_seam_discontinuity`. `SurfaceChecks` selects which checks run, and `surface_findings_with` takes them explicitly. The conventions checked against come from the art profile for the storybook look (`surface_findings` uses the default conventions).

## Determinism

The descriptor is canonical. Its values are `Fx`, the choices use named RNG streams, and nothing depends on the iteration order of hashed collections. `shade` is `f32` with a fixed operation order. `bake_textures` runs on worker threads but its images and statistics are byte-identical for every thread count. A `HashMap` is used in `lines.rs` and `extract.rs` only for lookups, never to order output. The same inputs give the same images for the same build and target.

## Source files

* `crates/thrum-gen-material/src/resolve.rs`: palette, colours, pattern, markings, coat and the resolved descriptor.
* `crates/thrum-gen-material/src/shade.rs`: `shade`, `prepare`, `palette_scheme`, `MaterialContext`.
* `crates/thrum-gen-material/src/bake.rs`: `bake_textures`, the threads, dilation, statistics.
* `crates/thrum-gen-material/src/fur.rs`: the fur map and its settings.
* `crates/thrum-gen-material/src/marking.rs`: marking programs.
* `crates/thrum-gen-material/src/placement.rs`: part-anchored placement.
* `crates/thrum-gen-material/src/scheme.rs`: the marking scheme.
* `crates/thrum-gen-material/src/parts.rs`: region and part classification.
* `crates/thrum-gen-material/src/lines.rs`: lip and lid lines.
* `crates/thrum-gen-material/src/occlusion.rs`: ambient occlusion.
* `crates/thrum-gen-material/src/validate.rs`: surface findings.
* `crates/thrum-gen-material/src/noise.rs`, `vmath.rs`: noise and vector helpers.
* `crates/thrum-gen-core/src/artifact.rs`: `MaterialDescriptor`, `BakedTextures`, `FurParams`, `TextureImage`, `PatternInstance`, `ResolvedRegionRule`.
* `crates/thrum-gen-material/tests/`: baking, markings, painted, resolve, shading, surface-part, thread and design tests.
