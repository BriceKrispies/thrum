mod common;

use thrum_gen::Generator;

#[test]
fn every_species_file_generates_at_low_quality() {
    let species = ["avian", "biped", "gastropod", "hexapod", "hopper", "quadruped", "serpent", "theropod"];
    let mut gen = Generator::new(common::asset_root());
    for name in species {
        let spec = common::cheap_spec(name, 42);
        if let Err(e) = gen.generate(&spec) {
            panic!("species `{name}` failed to generate: {e}");
        }
    }
}
