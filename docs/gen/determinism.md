# Determinism in the generation crates

The same generation inputs always give the same creature. The inputs are a species definition, a genesis seed, an ordered event log and the generator version:

```text
Creature = Generate(SpeciesDefinition, Seed, OrderedEvents, GeneratorVersion)
```

This document says how the crates achieve that, as the code implements it. The code is in `crates/thrum-gen-core` (`fixed.rs`, `rng.rs`, `canonical.rs`, `document.rs`, `revlog.rs`) and in the crates that use those types.

## What is guaranteed, by layer

| Layer | Data | Arithmetic | What is promised |
|---|---|---|---|
| Genome | `Genome` (`thrum-gen-genetics`) | `Fx` | Same inputs give the same values, on any platform. |
| Development state and phenotype | `DevelopmentState`, `Phenotype` (`thrum-gen-development`) | `Fx` | Same log gives the same state, on any platform. |
| Material descriptor | `MaterialDescriptor` (`thrum-gen-material`, `resolve.rs`) | `Fx` for resolution | The resolved descriptor is the same on any platform. |
| Design revision log | `RevisionLog`, `DesignRevision` (`thrum-gen-design`) | `f32` values in the operations | Revisions serialise to the same bytes on one build. |
| Anatomy, mesh, rig, skin, shading, baked textures | `AnatomyGraph`, `MeshData`, `RigData`, `BakedTextures` | `f32` and `f64` | The same output on the same build and target. |

Canonical state in the strict sense is the genome, the development state, the species definition and the ordered events. They use `Fx` only. The design revision log is canonical too, because `CreatureDocument` records it and the state hash covers it, but its operations carry `f32` values. Those values are written with serde's shortest round-trip form, so their bytes are the same on one build, but the claim of identity across platforms does not hold for them in the same way.

Derived geometry is `f32`. The mesh crate's module doc says it runs on one thread with fixed iteration orders. Transcendental functions (`sin`, `cos`, `atan2`) come from the platform math library, so a derived hash is only meaningful for the build that wrote it.

## Fixed-point arithmetic

`Fx` (`crates/thrum-gen-core/src/fixed.rs`) is Q16.16 signed fixed point, stored as an `i32`. Addition and subtraction saturate. Multiplication is `(a * b) >> 16` in `i64`, then saturated. Division shifts the numerator left by 16 and divides in `i64`. Square root is an integer Newton iteration. Every operation is integer arithmetic, so the result does not depend on the CPU or the compiler.

`Fx` serialises as a JSON number equal to `raw / 65536`. A whole value is written as an integer. Other values are written as a double, which is exact for `raw / 65536`, so reading the number back recovers the same raw integer. Values read from JSON must lie in `-32768 <= v < 32768`, and any other value is rejected.

`fx(v)` and `Fx::from_f64(v)` round a float to the nearest step, and a non-finite input becomes zero.

## Random streams

There is no global random generator. Each consumer derives its own stream from a `StreamDomain`. The fields are `genesis_seed`, `species_id`, `species_revision`, `subsystem`, `anatomical_path`, `trait_id`, `event_id`, `generator_version` and `purpose`. Unused fields stay empty.

The stream key is SHA-256 over these items, in this order, each prefixed with its length as a little-endian `u64`:

1. The algorithm tag `ontogen-rng/1` (`RNG_ALGORITHM`).
2. `genesis_seed` as eight little-endian bytes.
3. `species_id`.
4. `species_revision` as four little-endian bytes.
5. `subsystem`, `anatomical_path`, `trait_id`, `event_id`, `generator_version` and `purpose`.

The 32-byte key seeds the state of xoshiro256**. If the four words are all zero, the first word is set to `0x9E3779B97F4A7C15`.

The stream's draws are:

* `next_u64()`: the xoshiro256** output.
* `unit()`: `next_u64() >> 48` as a raw `Fx`, so a value in `[0, 1)` at 1/65536 steps.
* `range(lo, hi)`: `lo + (hi - lo) * unit()`.
* `bell()`: the mean of four `unit()` draws, centred on 0.5.
* `chance(p)`: true when `unit() < p`, with `p` clamped to `[0, 1]`.
* `index(n)`: `((next_u64() >> 32) * n) >> 32`, for `n > 0`.
* `unit_f32()`: `(next_u64() >> 40) / 2^24`, for derived geometry and textures.

Two streams with different domains are independent. Consequences:

* A trait's value depends only on its own stream. Adding, removing or reordering other traits, palettes or patterns does not change it.
* The order in which consumers draw does not matter, because no consumer uses up another's numbers.
* The algorithm tag is part of the key, so a different generator is a different tag.

The subsystems and purposes in use, verified against the call sites:

| Subsystem | Where | Purposes (`trait_id` or `purpose`) |
|---|---|---|
| `genetics` | `sample.rs` | One stream per trait id, from `draw_position`. |
| `genetics.inherit` | `sample.rs` | One stream per trait id, the mixing draw of `inherit`. |
| `genetics.shape` | `sample.rs` | Purposes `primary`, `secondary`, `blend`, `jitter` (per axis through `trait_id`), `inherit.primary`, `inherit.secondary`, `inherit.blend` and `inherit.jitter`. |
| `material` | `resolve.rs` | Purposes `palette`, `palette.<name>` (per colour role), `palette.eye`, `pattern`, `pattern.scale`, `pattern.contrast`, `pattern.seed`, and `marking.<program>` for each marking. |

The subsystem list in the `StreamDomain` documentation mentions `mesh.detail`, but no vendored crate draws from it. Nothing in the vendored crates draws the random numbers for the anatomy, mesh or rig crates. Those stages are deterministic without randomness.

## Canonical serialisation and content hashes

The canonical form (`canonical.rs`) is UTF-8 with no insignificant whitespace, object keys sorted by their UTF-8 bytes, numbers in serde_json's shortest form, and `null` members kept. A content hash is `sha256:` followed by 64 hex digits of the SHA-256 of the canonical bytes. `pretty_json` gives the same keys in sorted order for files people read.

`CreatureDocument::compute_state_hash` (`document.rs`) hashes a `StateIdentity` made of the contract, the species id, revision and content hash, the seed, the generator version, the RNG tag, the genome, the development state, the events hash, and the design record when it is not the default. It changes if any of those inputs change, and it is equal whenever a creature is rebuilt from the same inputs.

`events_hash(events)` hashes each event reduced to its outcome-deciding fields. The `schema`, `creature_id` and `source` members are provenance and are removed before hashing. Two histories that differ only in provenance have the same events hash and the same state hash.

`Hashes` (`document.rs`) holds `state`, `genome`, `events` and `species`, and optionally `geometry` and `rig`. The geometry hash is `MeshData::geometry_hash()`, the SHA-256 of the mesh's canonical bytes (see `geometry.md`). The rig hash is `RigData::rig_hash()`, which begins with the tag `thrum-gen-rig/1` (see `rig.md`).

`derive_creature_id(species_id, revision, species_hash, seed, generator_version)` hashes those five values joined with newlines, and gives `cr-` followed by the first 16 hex digits.

## Ordering and idempotency of events

Events are ordered by `(tick, seq, id)`. An event whose id is already applied is a no-op. Replaying a log from genesis gives the same state as applying each event in order, for any append-only log. An event inserted before the head of the log is handled by replaying the whole log. These rules are in `development.md`.

## Versioning

`GENERATOR_VERSION` is `ontogen-gen/2` (`crates/thrum-gen-core/src/lib.rs`). Its doc comment says any change that alters what a given species, seed and event log produces must bump it. This covers genome sampling, event rules, phenotype evaluation, anatomy compilation, mesh synthesis, rigging and skinning. The creature document records it, and `CreatureDocument::check_compatibility` refuses a document with a different generator version (`generator.version_mismatch`) or a different RNG tag (`generator.rng_mismatch`). A document with an unsupported contract is refused with `contract.unsupported`.

The species definition is pinned by content hash in every saved creature (`SpeciesRef::content_hash`), so editing a species file does not change creatures that were already saved, when they inline their definition.

## Tests that check the guarantees

The vendored crates contain tests for these guarantees:

* `crates/thrum-gen-core/src/rng.rs` (a unit test): the same domain reproduces the stream, and each field of the domain separates it.
* `crates/thrum-gen-core/src/canonical.rs` (a unit test): key order and whitespace do not change the hash.
* `crates/thrum-gen-core/src/document.rs` (a unit test): the events hash ignores provenance and the creature id, but not parameters.
* `crates/thrum-gen-genetics/tests/sampling.rs` and `validation.rs`.
* `crates/thrum-gen-development/tests/development.rs`.
* `crates/thrum-gen-anatomy/tests/`: `anatomy.rs`, `pinned.rs` and `tests/data/graph_hashes.txt`.
* `crates/thrum-gen-mesh/tests/`: `head.rs`, `synthesis.rs` and `tests/data/head_mesh_hashes.txt`, which pins head mesh hashes.
* `crates/thrum-gen-material/tests/threads.rs`: the bake gives the same images and statistics with 1, 2, 3 and 8 threads.

## Limits

* Bit-identity across platforms is promised for `Fx` state only. Derived geometry is reproducible for one build and target.
* A `u64` seed above 2^53 is a valid value in the Rust types. A parser that reads JSON numbers as doubles will lose precision on it.
* The `ONTOGEN_BAKE_THREADS` variable changes the thread count of the bake, and does not change the output. `ONTOGEN_BAKE_STATS` prints the work counts and image hashes. `ONTOGEN_ZONES` turns on the timing zones report in `crates/thrum-gen-core/src/trace.rs`. These names are kept from the source project.
