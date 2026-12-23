# Export, import and interchange packages

`crates/thrum-gen-export` turns the plain-data artifacts of a creature (mesh, rig, clips, textures, material descriptor) into standard files, reads ordinary GLB files back, and bundles a creature with its species, event log and generated artifacts into a package with a hashed manifest. It also reads and writes PNG images for baked textures. It does not simulate anything: a package is verified against its own hashes, and nothing here re-runs development.

Conventions throughout: +Y up, +Z forward, metres (as in glTF), column-major matrices, quaternions `[x, y, z, w]`, counter-clockwise triangles, UV (0, 0) at the top left. The crate header in `src/lib.rs` states the same conventions.

## Modules and public surface

| Module | Contents | Public from the crate root |
|---|---|---|
| `glb_write` | GLB writer: `write_glb`, `write_glb_with_root`, `GlbInput`, `GlbRootMotion` | yes |
| `glb_validate` | Internal structural validator: `validate_glb`, `GlbReport`, `GlbStats` | yes |
| `glb_import` | Importer for ordinary GLB files: `import_glb`, `ImportedAsset` | yes |
| `glb_read` | Shared container and accessor reading (`split_container`, `accessor_layout`, `read_f64`, `read_u32`, the `GLB_MAGIC` and chunk constants) | no |
| `metadata` | The metadata contract: `validate_metadata`, `GLB_METADATA_SCHEMA` | yes |
| `khronos` | Bridge to the Khronos `gltf_validator`: `run_khronos_validator`, `KhronosValidation` | yes |
| `package` | Interchange package: `write_package_dir`, `write_package_zip`, `read_package`, `read_package_with_limit`, `validate_package`, and the types `PackageContents`, `PackageManifest`, `ManifestEntry`, `LoadedPackage`, `PACKAGE_FORMAT` | yes |
| `png_io` | `encode_png`, `decode_png` | yes |
| `xform` | Vector, quaternion and matrix helpers (`compose`, `decompose`, `mat_mul`, `affine_inverse`, `qnorm`, `qslerp`, ...) | no (crate-private) |

The crate's dependencies are `thrum-gen-core`, `serde`, `serde_json`, `png` and `zip`. The `gltf` crate is a dev-dependency only, used by tests.

## GLB writer

`write_glb(&GlbInput)` writes glTF 2.0 binary. No extension is required to read the output, and `GlbInput` is the only input: a name, a `MeshData`, a `RigData`, the `AnimationClip`s, `BakedTextures`, a `MaterialDescriptor`, and an `extras` JSON value that is stored unchanged under `asset.extras.ontogen`. The doc comment says the same input always gives the same bytes; the writer builds the JSON in a fixed order and does not read a clock or randomness.

Container: a 12-byte header (magic, version 2, total length), a JSON chunk padded with spaces to 4 bytes, and a BIN chunk padded with zeros.

### Nodes

```
node 0              root, named input.name; it is the scene's first root
  node 1+root_bone  skeleton root bone (the bone whose parent is None)
    ...             one node per bone, children by parent index
node 1+B            "<name>-mesh", mesh 0, skin 0 (B = bone count)
```

Node 0 and the mesh node are both scene roots (`scenes[0].nodes = [0, 1+B]`). The code comment gives the reason: glTF ignores parent transforms of a skinned mesh, so the mesh is not nested under the skeleton. Bone `i` is node `1 + i`.

Each bone node has a sanitised `name`: every character outside `[A-Za-z0-9_-]` becomes `_`, and a name already taken gets `_2`, `_3`, ... appended. The exact bone id is kept in `extras.ontogen`:

```json
{ "ontogen": { "bone": "<bone id>", "node": "<anatomy node id>", "role": "<joint role>" } }
```

Translation and scale come from `bind_local`; the rotation is normalised.

### Skin

The skin is named `<name>-skin`. `joints` lists the bone nodes `1..=B` in rig order, `skeleton` is the root bone node, and `inverseBindMatrices` is a MAT4 float accessor built from each `Bone::inverse_bind`.

### Mesh and vertex attributes

One mesh (named `<name>-mesh`) with one primitive, mode 4 (triangles), material 0:

| Attribute | Type | Notes |
|---|---|---|
| `POSITION` | VEC3 float | `min` / `max` set from the mesh bounds |
| `NORMAL` | VEC3 float | |
| `TANGENT` | VEC4 float | handedness in w |
| `TEXCOORD_0` | VEC2 float | |
| `JOINTS_0` | VEC4 unsigned short | all zeros when the mesh has no joint data |
| `WEIGHTS_0` | VEC4 float | `[1, 0, 0, 0]` when the mesh has no joint data, so every vertex is bound to joint 0 |

Custom attributes, written only when the mesh has the matching per-vertex data (the length must equal the position count):

| Attribute | Type | Source |
|---|---|---|
| `_TISSUE` | SCALAR unsigned byte | `MeshData.tissue` |
| `_ZONE` | SCALAR unsigned short | `MeshData.zones`, an index into the zone table |
| `_PART` | SCALAR unsigned short | `MeshData.vertex_part`, written when `part_ids` is not empty |

Vertex attribute elements must start on a 4-byte boundary, so `_TISSUE`, `_ZONE` and `_PART` each store every value in a 4-byte element (the value, then zero padding) with a `byteStride` of 4. Readers that go through accessors see ordinary scalars.

Index type: unsigned short when the vertex count is at most 65535, otherwise unsigned int. Vertex attribute views carry target 34962 (`ARRAY_BUFFER`); the index view carries 34963.

Morph targets: each `MeshData.morphs` entry becomes a glTF morph target with dense `POSITION` and `NORMAL` deltas. `mesh.weights` starts at zero, and `extras.targetNames` lists the names.

### Parts and zones

Analytic parts (for example eyeballs or claws) are index ranges inside the one primitive; the mesh is never split. The mesh's `extras` carry:

```json
{ "ontogen": { "parts": [ { "name": "...", "bone": "...", "first_index": 0, "index_count": 0 } ],
               "zones": ["..."] },
  "targetNames": ["..."],
  "partIds": ["..."] }
```

`parts` is written when `MeshData.parts` is not empty, `zones` when `zone_names` is not empty, `targetNames` when there are morph targets, and `partIds` when the `_PART` attribute is written.

### Material and textures

The material is named `<name>-material` and uses `pbrMetallicRoughness` with `baseColorTexture` (texture 0), `metallicRoughnessTexture` (texture 1), `baseColorFactor` `[1,1,1,1]`, `metallicFactor` 1 and `roughnessFactor` 1, because the textures carry the values. Its `extras` hold:

```json
{ "ontogen": { "palette": "...", "surface": "<surface>", "pattern": "<pattern kind>" } }
```

The base-colour and metallic-roughness images are always embedded. The normal map is embedded as a third image and referenced as `normalTexture` `{ "index": 2, "scale": 1.0 }` only when `BakedTextures.normal` is present (a texture of size 0x0 with no bytes counts as absent). A texture with zero width or height, or with a byte count other than `width * height * 4`, is refused with `glb.texture_size`.

All textures are PNG files (`mimeType` `image/png`) in buffer views, and they share one sampler: magFilter 9729 (LINEAR), minFilter 9987 (LINEAR_MIPMAP_LINEAR), wrap REPEAT (10497) on both axes.

### Animation

One glTF animation per `AnimationClip`, named after the clip. Every sampler is LINEAR.

* One shared time accessor per clip (SCALAR float, with `min` / `max` set), with times `frame / fps`.
* A rotation channel for a bone when any of its keys differs from the bone's `bind_local.rotation` by more than `1e-6` per component, with `q` and `-q` treated as the same rotation. Rotation keys are normalised and made sign-continuous.
* A translation channel for a bone when any key differs from `bind_local.translation` by more than `1e-6`.
* If no bone changes, one rotation channel is still written for the root bone so the animation is valid.
* A `weights` channel for the morph targets, when any frame has a non-zero weight.
* No scale channels.
* Each animation's `extras.ontogen` is `{ "looping": bool, "fps": number, "frames": count }`. The importer reads `looping` back.

### Root motion

`write_glb_with_root(input, roots)` adds root motion to named clips. A `GlbRootMotion` holds `translation` and `rotation` keys, one per frame, and is written as channels on node 0 (the root node). Its `extras` are merged into that animation's `extras.ontogen`. Keys whose count does not match the clip's frame count are not written. With no `roots`, the bytes are the same as `write_glb`.

### Writer errors

Every writer error is an `OntogenError` with a code and a hint.

| Code | Cause |
|---|---|
| `glb.empty_mesh` | no vertices or no triangles |
| `glb.attribute_length` | normals, tangents, uvs, joints, weights, tissue, zones or vertex_part differ from the position count |
| `glb.index_count` | the index count is not a multiple of 3 |
| `glb.index_range` | an index is out of range for the vertex count |
| `glb.non_finite` | NaN or infinity in geometry, rig, morphs or clip frames |
| `glb.empty_rig` | the rig has no bones |
| `glb.bone_duplicate` | a bone id appears twice |
| `glb.rig_root` | the rig does not have exactly one root bone |
| `glb.bone_parent` | a parent index is out of range or does not precede its child |
| `glb.joint_range`, `glb.skin_weights` | a joint index beyond the rig, or weights that are negative or do not sum to 1 |
| `glb.clip_fps`, `glb.clip_empty` | a clip with non-positive fps, or no frames |
| `glb.clip_pose_length` | a frame with the wrong number of bone transforms |
| `glb.texture_size` | a texture with zero width or height, or the wrong byte count |
| `glb.zone_range` | a zone index beyond the zone table |
| `glb.part_range` | a part that is not a range of whole triangles inside the index buffer, or a `_PART` index beyond the part ids |
| `glb.too_large` | the GLB would exceed 4 GiB |

## Metadata contract (`ontogen.glb-metadata/1`)

`GLB_METADATA_SCHEMA` is `"ontogen.glb-metadata/1"`. The writer does not build this value: the caller assembles it and passes it as `GlbInput::extras`. The shape the contract checks is:

```json
{
  "schema": "ontogen.glb-metadata/1",
  "contract": "ontogen.creature/1",
  "generator": "...",
  "creature_id": "...",
  "seed": "12345678901234567890",
  "lineage":     { "species_id": "...", "species_revision": 3, "species_hash": "...", "shape_families": [] },
  "genotype":    { "hash": "...", "traits": {} },
  "development": { "tick": 120, "stage": "...", "events_hash": "...", "event_count": 4, "milestones": [], "adaptations": [] },
  "phenotype":   { "params": {} },
  "personality": { "axes": {} },
  "art":         { "id": "...", "hash": "..." },
  "geometry":    { "quality": "...", "texture_size": 512, "geometry_hash": "...", "rig_hash": "...", "topology_hash": "..." },
  "nodes": [], "features": [], "anchors": []
}
```

`validate_metadata(&extras) -> Vec<Diagnostic>` checks the keys and JSON types above and does not look inside the number maps. Each finding is one error with the dotted path as its subject (for example `lineage.species_hash`). A missing section is reported once, as the section.

| Code | Meaning |
|---|---|
| `glb.metadata.missing` | a required key or section is absent |
| `glb.metadata.type` | a key has the wrong JSON type, or the extras value is not an object |
| `glb.metadata.schema` | `schema` is not `ontogen.glb-metadata/1` |

`validate_glb` runs `validate_metadata` on `asset.extras.ontogen` only when that object has a `schema` key, and it reports the findings as warnings. A file with incomplete metadata therefore still has `valid` true. `import_glb` returns `asset.extras.ontogen` as `ontogen_origin` whatever its content.

The `seed` is a string because a 64-bit seed does not survive a JSON number.

## Structural validation

`validate_glb(bytes) -> GlbReport { valid, errors, warnings, stats }` checks a GLB's structure. It never panics, whatever the bytes. `valid` is true exactly when `errors` is empty. `stats` (`GlbStats`) holds counts (nodes, meshes, primitives, vertices, triangles, joints, animations, channels, images, materials, total bytes) and the flags `has_skin`, `has_normals`, `has_uvs` and `has_tangents`.

| Code | Checked |
|---|---|
| `glb.header`, `glb.chunk` | magic, version, declared length against the file; chunk layout, JSON first, BIN second |
| `glb.json`, `glb.asset` | the JSON chunk parses; `asset.version` is `"2.0"` |
| `glb.buffer` | buffer 0 against the BIN chunk; external buffers |
| `glb.accessor_bounds`, `glb.alignment` | views and accessors inside their buffers, `byteStride` legal, alignment to the component size |
| `glb.attribute_type`, `glb.attribute_count` | component and type legal for each semantic; `_TISSUE` must be SCALAR unsigned byte and `_ZONE` SCALAR unsigned byte or short; counts agree within a primitive |
| `glb.position_bounds` | `POSITION` `min` / `max` match the data |
| `glb.index_range`, `glb.index_count` | indices below the vertex count; count divisible by 3 |
| `glb.normal_length` | normals of unit length |
| `glb.skin_weights`, `glb.joint_range`, `glb.skin_binding` | weights non-negative and summing to 1 across all `WEIGHTS_n`; joint indices below the joint count; a warning when a mesh has joint attributes but no node binds it to a skin |
| `glb.skin` | joints are distinct nodes; inverse bind count equals joint count; the skeleton node is an ancestor of every joint |
| `glb.node_graph` | valid child indices, one parent at most, no cycles, valid mesh and skin references |
| `glb.rotation` | node and animation rotations are unit quaternions |
| `glb.animation` | sampler input strictly increasing; output count matches input; valid targets; no duplicate targets |
| `glb.texture` | materials reference valid textures, images and buffer views; embedded PNGs start with the PNG signature |
| `glb.part_table`, `glb.part_range` | `_PART` present without `extras.partIds` or with a non-string entry in it (`glb.part_table`); a vertex whose `_PART` index is beyond the part table (`glb.part_range`) |
| `glb.primitive` | error: a primitive references a missing material; warning: no `POSITION` attribute |
| `glb.unused` | warning: accessors or buffer views nothing refers to |
| `glb.extension` | warning: a required extension is not validated |
| `glb.metadata.*` | warnings from `validate_metadata` (see above) |

Sparse accessors are not validated; the validator warns that their sparse data is not checked.

## Khronos extension handling

Three places handle extensions, with different rules.

* **Writer.** The writer declares no `extensionsUsed` or `extensionsRequired`. The output needs no extension.
* **Validator (`validate_glb`).** Each entry of `extensionsRequired` gives the warning `glb.extension` ("required extension ... is not validated"). The validator does not check the data an extension would change.
* **Importer (`import_glb`).** The importer refuses the file with `glb.unsupported` when `extensionsRequired` names an extension it cannot read. `KHR_mesh_quantization`, `KHR_texture_transform` and `KHR_materials_unlit` are accepted. `KHR_draco_mesh_compression` is refused (the hint says to decode it first). `KHR_texture_basisu` and `EXT_texture_webp` are refused with a hint to convert to PNG. Any other required extension is refused. For a primitive with `KHR_draco_mesh_compression` that is not required, the import is refused only when the primitive has no uncompressed `POSITION` accessor.

## Khronos validator bridge

`run_khronos_validator(path) -> KhronosValidation` runs the Khronos `gltf_validator` command-line tool when it is installed. It looks for the executable named by the environment variable `ONTOGEN_GLTF_VALIDATOR` first, then for `gltf_validator` or `gltf_validator.exe` on `PATH`, and runs `gltf_validator -o <path>`. It reads the JSON report from standard output and returns:

* `available`, `errors` and `warnings` (from `issues.numErrors` and `issues.numWarnings`);
* `messages`, the report's messages as diagnostics with code `khronos.<CODE>` and the JSON pointer as subject;
* `raw`, the report verbatim.

The function never returns an error. When the tool is absent, `available` is false and `reason` is `gltf_validator not found on PATH and ONTOGEN_GLTF_VALIDATOR not set`. When it cannot be run, or prints no JSON, `available` is false and `reason` says why.

## GLB import

`import_glb(bytes) -> ImportedAsset` reads an ordinary GLB, not only one written by this crate, so that an external mesh or rig can be brought in as an asset.

* **Meshes.** One `MeshData` per triangle-list primitive, in document order. It reads `POSITION`, `NORMAL`, `TANGENT`, `TEXCOORD_0`, `JOINTS_0` (unsigned byte or short), `WEIGHTS_0` (float or normalised integers, renormalised to sum 1) and the indices. Other primitive modes are skipped with a note. When a primitive has several `JOINTS_n` / `WEIGHTS_n` sets, the four largest influences per vertex are kept and renormalised, and a note records the reduction. The world transform of the first node that instances a mesh is applied to positions and normals when it is not the identity; a mirroring transform also flips the winding. Only UV set 0 is read. Only the first skin is read.
* **Rig.** The first skin becomes a `RigData`. Bone ids come from `extras.ontogen.bone` when present, else from node names, else `joint_<index>`; repeated ids get a suffix. Parents come from the node hierarchy restricted to the skin's joints. Transforms of non-joint nodes between a joint and its parent joint are folded into `bind_local`. If the skin has several top-level joints, a synthetic `root` bone is inserted. If a skin lists a child before its parent, the bones are reordered parent-first and the mesh joint indices are remapped.
* **Clips.** Animations that target skin joints become `AnimationClip`s resampled at 30 fps (a constant in the importer) with linear interpolation, spherical for rotations. STEP and CUBICSPLINE are honoured. Joints without a channel keep their bind-local transform. Morph weight channels are imported when they can be matched to the mesh's morph targets.
* **Textures.** The base-colour, metallic-roughness and normal images of the first used material are decoded when they are embedded PNGs. Images stored by URI, or in another format that the material uses, are refused with `glb.unsupported`; JPEG textures are skipped with a note. `BakedTextures.normal` is empty when the material has no normal map.
* **Not imported.** Custom `_` attributes such as `_TISSUE` and `_ZONE`, and the part list in mesh extras, are ignored; the imported `MeshData` has no tissue, zones or parts.
* **Metadata.** `generator` comes from `asset.generator`, `extras` from `asset.extras`, and `ontogen_origin` from `asset.extras.ontogen` when present. Material names and node counts are listed in `notes`.
* **No history.** `has_developmental_history` is always false. A GLB carries one anatomical state and no seed, species or event history, and a note says so.

Refused with `glb.unsupported` (with a hint): external buffers and buffers other than the GLB-stored one; required extensions as described above; a sparse accessor that the import reads. A structurally broken file is `glb.invalid`, and its hint points to `validate_glb`. Accessors without a `bufferView` read as zeros.

## PNG I/O

* `encode_png(&TextureImage) -> Result<Vec<u8>>` writes an RGBA8 image as an 8-bit RGBA PNG. The output is deterministic. An image whose byte count is not `width * height * 4`, or that has a zero dimension, is refused with `png.invalid_image`.
* `decode_png(bytes) -> Result<TextureImage>` accepts any PNG (grayscale, grayscale with alpha, RGB, RGBA, palette, 1 to 16 bits per channel) and returns RGBA8. Bytes that are not a decodable PNG give `png.decode`.

## Interchange package

A package is a directory or a zip with the same layout. The format string is `ontogen.package/1` (`PACKAGE_FORMAT`).

```
manifest.json
creature.json            CreatureDocument; species.inline and events.inline removed,
                         species.uri = "species.json", events.uri = "events.ndjson"
species.json             pretty JSON of the SpeciesDefinition
events.ndjson            one canonical-JSON event per line, in log order
current.glb              the creature as it is now
design.json              optional: the resolved design, when PackageContents.design is set
stages/<stem>.glb        one complete GLB per life stage
screenshots/<stem>.png   screenshots
assets/gen/schemas/<name>
```

JSON files are written with `pretty_json` (sorted keys). Each event line is `canonical_bytes`, so the line bytes are stable.

### Manifest

`manifest.json` holds `format`, `creature_id`, `contract`, `generator_version`, `species_id`, `species_revision`, `species_hash`, `state_hash`, `event_count`, `created_by`, and `artifacts`. The `artifacts` list has one entry for every file except `manifest.json`, sorted by path. Each entry has:

| Field | Meaning |
|---|---|
| `path` | relative path with `/` separators |
| `role` | `creature`, `species`, `events`, `current`, `design`, `stage:<stem>`, `screenshot:<stem>` or `schema:<name>` |
| `kind` | `json`, `ndjson`, `glb`, `png` or `schema` |
| `hash` | `hash_bytes` of the file bytes |
| `bytes` | file length |
| `depends_on` | `creature.json` depends on `species.json` and `events.ndjson`; GLBs, `design.json` and screenshots depend on `creature.json`; the schemas depend on nothing |

### Writing

`write_package_dir(&PackageContents, dir)` and `write_package_zip(&PackageContents, path)` both return the manifest. Before writing, the creature document's `events.count` and `events.hash`, and its `species.content_hash`, id and revision, must match the supplied events and species; otherwise the write is refused with `package.inconsistent`.

Directory writes go to a temporary sibling named `.<name>.ontogen-tmp`. An existing package is renamed aside (`<name>.old-<n>`), the new one is renamed into place, and only then is the old copy removed; if a step fails, the old package is put back. A target that is non-empty and not a package is refused with `package.target_not_empty`, and so is a package directory that holds files its manifest does not list (the names are the subjects). A target that is a file rather than a directory gives `package.target_not_empty` too.

Zip writes sort the entries by path, use a fixed 1980-01-01 timestamp, deflate compression and permissions 0644, so identical inputs give identical zip bytes. An existing file is replaced only if it begins with the `PK` signature; otherwise the write is refused with `package.target_not_package`.

Names of stages, screenshots and schemas must be plain file names: no path separators or reserved characters, not empty once the extension is removed, no trailing dot or space, and not a Windows device name such as `con`, `nul`, `com1` or `lpt1` (`package.bad_name`). Two paths that differ only in case are `package.duplicate`.

### Reading and verification

`read_package(path)` accepts a directory or a `.zip` and returns a `LoadedPackage` with the manifest, the creature (with `species.inline` and `events.inline` restored), the species, the events, and every manifest-listed file by relative path. It stops at the first error. `read_package_with_limit` takes a per-file byte limit; `read_package` uses 1 GiB (`MAX_FILE_BYTES`). `validate_package(path)` runs the same checks, collects every finding instead of stopping, and also runs `validate_glb` on each GLB, prefixing each message with the file name. Neither function re-simulates the creature.

| Code | Check |
|---|---|
| `package.not_found`, `package.io` | the path does not exist, or it cannot be read |
| `package.unsupported_format` | `manifest.format` is not `ontogen.package/1` |
| `package.manifest_invalid`, `package.creature_invalid`, `package.species_invalid`, `package.events_invalid` | a file does not parse |
| `package.missing_file` | a listed file, `manifest.json`, `creature.json`, `species.json`, `events.ndjson` or `current.glb` is absent |
| `package.size_mismatch` | a file's length differs from the manifest `bytes` |
| `package.hash_mismatch` | a file's hash differs from its manifest hash |
| `package.unlisted_file` | a file the manifest does not list |
| `package.manifest_mismatch` | `contract` or `generator_version` differs from the creature document |
| `package.asset_mismatch` | a `creature.assets` entry has no manifest entry with the same path, hash and role |
| `package.events_mismatch` | the creature's events hash or count disagrees with `events.ndjson` or the manifest |
| `package.species_mismatch` | the species content hash, id or revision disagrees |
| `package.state_mismatch` | `manifest.state_hash` differs from `creature.hashes.state` |
| `package.duplicate` | a zip holds the same entry name twice, or two names differ only in case |
| `package.too_large` | a file, or a zip entry however its header reads, exceeds the per-file limit |
| `package.zip` | zip reading or writing failed |

## Why stage GLBs are separate files

A life stage can change the anatomy: structures appear or are lost, and the rig gains or loses bones and the mesh its vertices. A glTF animation can only move the nodes and morph targets of one fixed scene; it cannot add a joint or change a mesh's topology or vertex count. A growth sequence therefore cannot be an ordinary animation. Each stage is its own complete GLB (`stages/<stem>.glb`), and `current.glb` is the creature as it is now. Within one stage, the clips are ordinary glTF animations on that stage's rig.

## Source files

* `crates/thrum-gen-export/src/lib.rs`: module list and public re-exports.
* `crates/thrum-gen-export/src/glb_write.rs`: GLB writer, root motion, writer errors.
* `crates/thrum-gen-export/src/glb_read.rs`: container split, accessor layout, bounds-checked reads.
* `crates/thrum-gen-export/src/glb_validate.rs`: structural validation and the warning path for metadata.
* `crates/thrum-gen-export/src/glb_import.rs`: GLB import, extension checks, texture and rig import.
* `crates/thrum-gen-export/src/metadata.rs`: the `ontogen.glb-metadata/1` contract.
* `crates/thrum-gen-export/src/khronos.rs`: Khronos `gltf_validator` bridge.
* `crates/thrum-gen-export/src/package.rs`: interchange package writing, reading and verification.
* `crates/thrum-gen-export/src/png_io.rs`: PNG encode and decode.
* `crates/thrum-gen-export/src/xform.rs`: vector, quaternion and matrix helpers (crate-private).

The crate's source is 4,010 lines across these ten files (measured with `wc -l` on `src/`).

## Wired into Thrum

Searched with `grep -rn "thrum_gen_export\|thrum-gen-export" crates --include=*.rs --include=*.toml` from the repository root, with every hit under `crates/thrum-gen-*` removed. No file outside the `thrum-gen-*` crates names the crate.

(a) Thrum code outside `crates/thrum-gen-*` that calls into the crate: none directly. The path is indirect:

* `crates/thrum-tools/Cargo.toml:22` depends on `thrum-gen-runtime`.
* `crates/thrum-tools/src/tools_gen.rs:11` imports `thrum_gen_runtime::{execute, CommandRequest, Session}`, and `dispatch` (`tools_gen.rs:37-48`) runs any runtime command through `execute`.
* `crates/thrum-gen-runtime/Cargo.toml:26` depends on `thrum-gen-export`, and the runtime's commands call it: `render_cmds.rs:612` (`write_glb`), `:636` (`validate_glb`), `:640` (`run_khronos_validator`), `:801-802` (`write_package_zip` / `write_package_dir`), `:817` (`import_glb`), `:828` (`read_package`), `:907` (`validate_package`); `motion_bake_cmds.rs:14,131` (`write_glb_with_root`); `critique_cmds.rs:63` and `qc.rs:217` also call it. The `export` and `import` commands are registered at `render_cmds.rs:1108` and `:1118`.
* So the export and import commands are reachable from Thrum through the `gen.command` tool (`tools_gen.rs:256-262`), which passes any runtime name to `execute`, and through the typed `gen.*` tools. No typed `gen.export` tool exists.

(b) Vendored but unused by any crate outside `crates/thrum-gen-*`: yes, no crate outside those names it. Its only dependent outside the export crate is `thrum-gen-runtime` (`crates/thrum-gen-runtime/Cargo.toml:26`), and the runtime's render, motion-bake, critique and qc commands call it. Thrum reaches those only through `gen.command` and the other `gen.*` tools, as described in (a).
