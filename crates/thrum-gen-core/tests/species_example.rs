use thrum_gen_core::{content_hash, expr::Expr, SpeciesDefinition};

#[test]
fn quadruped_example_parses_and_every_expression_is_well_formed() {
    let text = include_str!("../../../assets/gen/species/quadruped.json");
    let sp: SpeciesDefinition = serde_json::from_str(text).unwrap();
    assert_eq!(sp.schema, "ontogen.species/1");
    let mut exprs: Vec<&str> = sp.phenotype.iter().map(|p| p.expr.as_str()).collect();
    exprs.extend(sp.body_plan.structures.iter().flat_map(|s| s.params.values().map(String::as_str)));
    exprs.extend(sp.integrity.iter().map(|c| c.expr.as_str()));
    exprs.extend(sp.animation.params.values().map(String::as_str));
    exprs.extend(sp.features.iter().filter_map(|f| f.condition.as_deref()));
    exprs.extend(sp.responses.iter().filter_map(|r| r.sensitivity.as_deref()));
    exprs.extend(sp.trait_constraints.iter().flat_map(|c| c.min.as_deref().into_iter().chain(c.max.as_deref())));
    assert!(exprs.len() > 80);
    for e in exprs {
        Expr::parse(e).unwrap_or_else(|err| panic!("{e}: {err}"));
    }
    // Re-serializing and re-parsing keeps the content hash.
    let again: SpeciesDefinition = serde_json::from_str(&serde_json::to_string(&sp).unwrap()).unwrap();
    assert_eq!(content_hash(&sp).unwrap(), content_hash(&again).unwrap());
}
