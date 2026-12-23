//! The metadata contract found at `asset.extras.ontogen` of every GLB written for a creature.
//! The shape is documented in `docs/export.md`.

use serde_json::Value;
use thrum_gen_core::Diagnostic;

/// Value of `asset.extras.ontogen.schema`.
pub const GLB_METADATA_SCHEMA: &str = "ontogen.glb-metadata/1";

const MISSING: &str = "glb.metadata.missing";
const TYPE: &str = "glb.metadata.type";
const SCHEMA: &str = "glb.metadata.schema";

#[derive(Clone, Copy)]
enum Kind {
    Text,
    /// A non-negative whole number.
    Count,
    Object,
    Array,
    /// An array or an object.
    Collection,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Text => "a string",
            Kind::Count => "a non-negative integer",
            Kind::Object => "an object",
            Kind::Array => "an array",
            Kind::Collection => "an array or an object",
        }
    }
    fn accepts(self, v: &Value) -> bool {
        match self {
            Kind::Text => v.is_string(),
            Kind::Count => v.as_u64().is_some(),
            Kind::Object => v.is_object(),
            Kind::Array => v.is_array(),
            Kind::Collection => v.is_array() || v.is_object(),
        }
    }
}

type Field = (&'static str, Kind);

const TOP: [Field; 5] = [("schema", Kind::Text), ("contract", Kind::Text), ("generator", Kind::Text), ("creature_id", Kind::Text), ("seed", Kind::Text)];
const SECTIONS: [(&str, &[Field]); 7] = [
    ("lineage", &[("species_id", Kind::Text), ("species_revision", Kind::Count), ("species_hash", Kind::Text), ("shape_families", Kind::Array)]),
    ("genotype", &[("hash", Kind::Text), ("traits", Kind::Object)]),
    (
        "development",
        &[
            ("tick", Kind::Count),
            ("stage", Kind::Text),
            ("events_hash", Kind::Text),
            ("event_count", Kind::Count),
            ("milestones", Kind::Array),
            ("adaptations", Kind::Collection),
        ],
    ),
    ("phenotype", &[("params", Kind::Object)]),
    ("personality", &[("axes", Kind::Object)]),
    ("art", &[("id", Kind::Text), ("hash", Kind::Text)]),
    (
        "geometry",
        &[("quality", Kind::Text), ("texture_size", Kind::Count), ("geometry_hash", Kind::Text), ("rig_hash", Kind::Text), ("topology_hash", Kind::Text)],
    ),
];
const COLLECTIONS: [Field; 3] = [("nodes", Kind::Collection), ("features", Kind::Collection), ("anchors", Kind::Collection)];

fn check(parent: &Value, path: &str, key: &str, kind: Kind, out: &mut Vec<Diagnostic>) {
    let full = if path.is_empty() { key.to_string() } else { format!("{path}.{key}") };
    match parent.get(key) {
        None => out.push(Diagnostic::error(MISSING, format!("metadata `{full}` is missing")).subject(full).hint("see the metadata contract in docs/export.md")),
        Some(v) if !kind.accepts(v) => out.push(Diagnostic::error(TYPE, format!("metadata `{full}` must be {}", kind.name())).subject(full)),
        Some(_) => {}
    }
}

/// Check `extras` (the value of `asset.extras.ontogen`) against the metadata contract.
///
/// Every missing key and every key of the wrong type is one error diagnostic, with the dotted
/// path as its subject (`lineage.species_id`). A section that is absent is reported once, as the
/// section; its fields are not listed again. An empty result means the metadata is complete.
pub fn validate_metadata(extras: &Value) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    if !extras.is_object() {
        out.push(Diagnostic::error(TYPE, "metadata must be a JSON object").hint("see the metadata contract in docs/export.md"));
        return out;
    }
    for (key, kind) in TOP {
        check(extras, "", key, kind, &mut out);
    }
    if let Some(schema) = extras.get("schema").and_then(Value::as_str) {
        if schema != GLB_METADATA_SCHEMA {
            out.push(Diagnostic::error(SCHEMA, format!("metadata schema is `{schema}`, expected `{GLB_METADATA_SCHEMA}`")).subject("schema"));
        }
    }
    for (section, fields) in SECTIONS {
        check(extras, "", section, Kind::Object, &mut out);
        if let Some(body) = extras.get(section).filter(|v| v.is_object()) {
            for (key, kind) in fields.iter().copied() {
                check(body, section, key, kind, &mut out);
            }
        }
    }
    for (key, kind) in COLLECTIONS {
        check(extras, "", key, kind, &mut out);
    }
    out
}
