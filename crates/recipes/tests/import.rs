#![forbid(unsafe_code)]

use std::collections::BTreeSet;

use domain::IngredientId;
use proptest::prelude::*;
use recipes::import::{
    DraftProposal, Extract, ExtractLine, LineWarning, Match, Section, SectionHint, Unit, Warning,
    propose, propose_recipes, section_kind,
};
use recipes::{Formula, Ingredient, IngredientRef, IngredientRole, Line, Part, Pct, RecipeKind};

use IngredientRole::{Flour, Other, Starter, Water};

fn pct(thousandths: u32) -> Pct {
    Pct::from_thousandths(thousandths)
}

fn ingredient(id: i64, name: &str, role: IngredientRole, hydration: Option<u32>) -> Ingredient {
    Ingredient {
        id: IngredientId::new(id),
        name: name.to_owned(),
        label_name: String::new(),
        role,
        hydration: hydration.map(pct),
        supplier_name: String::new(),
        allergens: BTreeSet::new(),
    }
}

fn pantry() -> Vec<Ingredient> {
    vec![
        ingredient(1, "Tarwebloem", Flour, None),
        ingredient(2, "Water", Water, None),
        ingredient(3, "Desem", Starter, Some(100_000)),
        ingredient(4, "Zout", Other, None),
        ingredient(5, "Volkoren roggemeel", Flour, None),
    ]
}

fn line(amount: &str, unit: Unit, name: &str, role: IngredientRole) -> ExtractLine {
    let unit_text = match unit {
        Unit::G => "g",
        Unit::Kg => "kg",
        Unit::Ml => "ml",
        Unit::L => "l",
        Unit::Pct => "%",
        Unit::Pcs => "st",
        Unit::El => "el",
        Unit::Tl => "tl",
        Unit::Other => "snufje",
    };
    ExtractLine {
        text: format!("{amount} {unit_text} {name}"),
        name: name.to_owned(),
        amount: Some(amount.to_owned()),
        unit,
        pct: None,
        role_hint: role,
        section: None,
        refers_to: None,
        hydration_pct: None,
    }
}

fn extract(lines: Vec<ExtractLine>) -> Extract {
    Extract {
        name: "Tarwedesem".to_owned(),
        kind: Some(RecipeKind::Dough),
        yield_text: None,
        dough_weight_g: None,
        sections: Vec::new(),
        lines,
        steps: vec!["Meng alles".to_owned(), "Bak 40 minuten".to_owned()],
        notes: Some("Oven op 240 graden".to_owned()),
    }
}

/// 1000 g tarwebloem, 700 g water, 200 g desem (100% hydration), 20 g zout.
fn tarwedesem() -> Extract {
    let mut desem = line("200", Unit::G, "desem", Other);
    desem.hydration_pct = Some("100".to_owned());
    extract(vec![
        line("1000", Unit::G, "tarwebloem", Flour),
        line("700", Unit::G, "water", Water),
        desem,
        line("20", Unit::G, "zout", Other),
    ])
}

fn pcts(proposal: &DraftProposal) -> Vec<Option<u32>> {
    proposal
        .lines
        .iter()
        .map(|line| line.pct.map(Pct::thousandths))
        .collect()
}

fn grams(proposal: &DraftProposal) -> Vec<Option<u64>> {
    proposal.lines.iter().map(|line| line.grams_x1000).collect()
}

fn one(
    amount: &str,
    unit: Unit,
    name: &str,
    role: IngredientRole,
) -> recipes::import::ProposedLine {
    propose(&extract(vec![line(amount, unit, name, role)]), &pantry())
        .lines
        .remove(0)
}

#[test]
fn grams_become_bakers_percentages_against_the_flour() {
    let proposal = propose(&tarwedesem(), &pantry());
    assert_eq!(
        pcts(&proposal),
        vec![Some(100_000), Some(70_000), Some(20_000), Some(2_000)]
    );
    assert_eq!(
        grams(&proposal),
        vec![Some(1_000_000), Some(700_000), Some(200_000), Some(20_000)]
    );
    assert_eq!(proposal.dough_grams_x1000, Some(1_920_000));
    assert!(proposal.warnings.is_empty());
    for line in &proposal.lines {
        assert!(line.warnings.is_empty(), "{line:?}");
    }
    assert_eq!(proposal.name, "Tarwedesem");
    assert_eq!(proposal.kind, Some(RecipeKind::Dough));
    assert_eq!(proposal.steps.len(), 2);
    assert_eq!(proposal.notes.as_deref(), Some("Oven op 240 graden"));
    assert_eq!(proposal.lines[0].text, "1000 g tarwebloem");
}

#[test]
fn every_flour_line_of_the_main_dough_is_part_of_the_base() {
    let proposal = propose(
        &extract(vec![
            line("800", Unit::G, "tarwebloem", Flour),
            line("200", Unit::G, "volkoren roggemeel", Flour),
            line("750", Unit::G, "water", Water),
        ]),
        &pantry(),
    );
    assert_eq!(
        pcts(&proposal),
        vec![Some(80_000), Some(20_000), Some(75_000)]
    );
}

#[test]
fn rounding_in_grams_ends_at_exactly_hundred_without_a_warning() {
    let proposal = propose(
        &extract(vec![
            line("100", Unit::G, "tarwebloem", Flour),
            line("100", Unit::G, "speltbloem", Flour),
            line("100", Unit::G, "volkoren roggemeel", Flour),
        ]),
        &pantry(),
    );
    assert_eq!(
        pcts(&proposal),
        vec![Some(33_400), Some(33_300), Some(33_300)]
    );
    assert!(proposal.warnings.is_empty());
}

#[test]
fn kilograms_and_litres_become_grams() {
    let proposal = propose(
        &extract(vec![
            line("1,5", Unit::Kg, "tarwebloem", Flour),
            line("1", Unit::L, "water", Water),
        ]),
        &pantry(),
    );
    assert_eq!(grams(&proposal), vec![Some(1_500_000), Some(1_000_000)]);
    assert_eq!(pcts(&proposal), vec![Some(100_000), Some(66_700)]);
}

#[test]
fn millilitres_count_as_grams_only_for_water_and_milk() {
    assert_eq!(
        one("250", Unit::Ml, "water", Water).grams_x1000,
        Some(250_000)
    );
    let milk = one("250", Unit::Ml, "volle melk", Other);
    assert_eq!(milk.grams_x1000, Some(250_000));
    assert_eq!(
        one("0,5", Unit::L, "karnemelk", Other).grams_x1000,
        Some(500_000)
    );

    let oil = one("50", Unit::Ml, "olijfolie", Other);
    assert_eq!(oil.grams_x1000, None);
    assert!(oil.warnings.contains(&LineWarning::NotAWeight(Unit::Ml)));
    let oil = one("1", Unit::L, "olijfolie", Other);
    assert!(oil.warnings.contains(&LineWarning::NotAWeight(Unit::L)));
}

#[test]
fn spoons_pieces_and_other_units_are_flagged_not_guessed() {
    for unit in [Unit::El, Unit::Tl, Unit::Pcs, Unit::Other] {
        let line = one("2", unit, "honing", Other);
        assert_eq!(line.grams_x1000, None);
        assert_eq!(line.pct, None);
        assert!(line.warnings.contains(&LineWarning::NotAWeight(unit)));
        assert!(line.warnings.contains(&LineWarning::NoPct));
    }
    let proposal = propose(
        &extract(vec![
            line("1000", Unit::G, "tarwebloem", Flour),
            line("1", Unit::El, "honing", Other),
        ]),
        &pantry(),
    );
    assert_eq!(pcts(&proposal), vec![Some(100_000), None]);
    assert_eq!(proposal.dough_grams_x1000, None);
}

#[test]
fn an_amount_that_cannot_be_measured_is_flagged() {
    let read = |text: &str, name: &str, amount: Option<&str>, unit: Unit| {
        let mut read = line("1", unit, name, Other);
        read.text = text.to_owned();
        read.amount = amount.map(str::to_owned);
        propose(&extract(vec![read]), &pantry()).lines.remove(0)
    };
    let vague = [
        ("een snufje gist", "gist", Unit::Other),
        ("1 snufje zout", "zout", Unit::Other),
        ("zout naar smaak", "zout", Unit::G),
        ("a pinch of salt", "salt", Unit::G),
        ("salt, to taste", "salt", Unit::G),
        ("1 mespuntje kaneel", "kaneel", Unit::Other),
        ("scheutje olie", "olie", Unit::Ml),
        ("1 handful of seeds", "seeds", Unit::Pcs),
        ("peper", "peper", Unit::G),
        ("a little olive oil", "olive oil", Unit::Ml),
    ];
    for (text, name, unit) in vague {
        let line = read(text, name, Some("1"), unit);
        assert!(
            line.warnings.contains(&LineWarning::AmountNotMeasurable),
            "{text:?}: {:?}",
            line.warnings
        );
    }
    for (text, name) in [
        ("10 g zout", "zout"),
        ("1 snufje", "zout"),
        ("2 g tasty salt", "tasty salt"),
        ("twee eieren", "eieren"),
        ("half a lemon", "lemon"),
        ("½ tl kaneel", "kaneel"),
    ] {
        let line = read(text, name, Some("10"), Unit::G);
        assert_eq!(
            line.warnings.contains(&LineWarning::AmountNotMeasurable),
            text == "1 snufje",
            "{text:?}"
        );
    }
    let no_number = read("peper", "peper", None, Unit::Other);
    assert!(
        !no_number
            .warnings
            .contains(&LineWarning::AmountNotMeasurable)
    );
}

#[test]
fn a_vague_amount_is_flagged_without_guessed_grams() {
    let read = |text: &str, name: &str, amount: Option<&str>, unit: Unit| {
        let mut read = line("1", unit, name, Other);
        read.text = text.to_owned();
        read.amount = amount.map(str::to_owned);
        propose(&extract(vec![read]), &pantry()).lines.remove(0)
    };
    for (text, name, amount, unit) in [
        (
            "an egg-sized piece of butter",
            "butter",
            Some("1"),
            Unit::Pcs,
        ),
        (
            "an egg-sized piece of butter",
            "butter",
            Some("50"),
            Unit::G,
        ),
        ("een eigroot stuk boter", "boter", None, Unit::Other),
        ("a walnut-sized knob of butter", "butter", None, Unit::Other),
        ("a pinch of salt", "salt", None, Unit::Other),
        ("a pinch of salt", "salt", None, Unit::G),
        ("een snufje gist", "gist", None, Unit::Other),
        ("a handful of seeds", "seeds", None, Unit::Other),
        (
            "een handvol zonnebloempitten",
            "zonnebloempitten",
            None,
            Unit::Other,
        ),
        ("een klontje boter", "boter", Some("1"), Unit::Pcs),
    ] {
        let line = read(text, name, amount, unit);
        assert!(
            line.warnings.contains(&LineWarning::AmountNotMeasurable),
            "{text:?} {amount:?} {unit:?}: {:?}",
            line.warnings
        );
        assert_eq!(line.grams_x1000, None, "{text:?} {amount:?}");
        assert_eq!(line.pct, None, "{text:?} {amount:?}");
    }
    let weighed = read("1 snufje zout (2 g)", "zout", Some("2"), Unit::G);
    assert!(weighed.warnings.contains(&LineWarning::AmountNotMeasurable));
    assert_eq!(weighed.grams_x1000, Some(2_000), "a printed weight stays");
}

#[test]
fn percentages_only_are_taken_as_given() {
    let mut desem = line("20", Unit::Pct, "desem", Starter);
    desem.hydration_pct = Some("100".to_owned());
    let proposal = propose(
        &extract(vec![
            line("100", Unit::Pct, "tarwebloem", Flour),
            line("72,5", Unit::Pct, "water", Water),
            desem,
            line("2,2", Unit::Pct, "zout", Other),
        ]),
        &pantry(),
    );
    assert_eq!(
        pcts(&proposal),
        vec![Some(100_000), Some(72_500), Some(20_000), Some(2_200)]
    );
    assert_eq!(grams(&proposal), vec![None; 4]);
    assert!(proposal.warnings.is_empty());
    assert_eq!(proposal.dough_grams_x1000, None);
}

#[test]
fn read_flour_percentages_off_hundred_are_rescaled_with_a_warning() {
    let proposal = propose(
        &extract(vec![
            line("80", Unit::Pct, "tarwebloem", Flour),
            line("30", Unit::Pct, "volkoren roggemeel", Flour),
            line("70", Unit::Pct, "water", Water),
        ]),
        &pantry(),
    );
    assert_eq!(
        pcts(&proposal),
        vec![Some(72_700), Some(27_300), Some(70_000)]
    );
    assert_eq!(
        proposal.warnings,
        vec![Warning::FlourRescaled { from: pct(110_000) }]
    );
}

#[test]
fn with_grams_and_percentages_the_grams_win() {
    let mut water = line("700", Unit::G, "water", Water);
    water.pct = Some("70".to_owned());
    let mut salt = line("20", Unit::G, "zout", Other);
    salt.pct = Some("3,5".to_owned());
    let mut close = line("35", Unit::G, "honing", Other);
    close.pct = Some("2,5".to_owned());
    let proposal = propose(
        &extract(vec![
            line("1000", Unit::G, "tarwebloem", Flour),
            water,
            salt,
            close,
        ]),
        &pantry(),
    );
    assert_eq!(
        pcts(&proposal),
        vec![Some(100_000), Some(70_000), Some(2_000), Some(3_500)]
    );
    assert!(proposal.lines[1].warnings.is_empty());
    assert_eq!(
        proposal.lines[2].warnings,
        vec![LineWarning::PctDiffers {
            read: pct(3_500),
            computed: pct(2_000)
        }]
    );
    assert!(
        !proposal.lines[3]
            .warnings
            .iter()
            .any(|w| matches!(w, LineWarning::PctDiffers { .. }))
    );
}

#[test]
fn a_read_percentage_fills_in_a_line_without_grams() {
    let mut honey = line("1", Unit::El, "honing", Other);
    honey.pct = Some("3".to_owned());
    let proposal = propose(
        &extract(vec![line("500", Unit::G, "tarwebloem", Flour), honey]),
        &pantry(),
    );
    assert_eq!(pcts(&proposal), vec![Some(100_000), Some(3_000)]);
}

#[test]
fn flour_without_grams_leaves_the_grams_without_percentages() {
    let proposal = propose(
        &extract(vec![
            line("2", Unit::Other, "tarwebloem", Flour),
            line("700", Unit::G, "water", Water),
        ]),
        &pantry(),
    );
    assert_eq!(pcts(&proposal), vec![None, None]);
    assert!(proposal.lines[1].warnings.contains(&LineWarning::NoPct));
}

#[test]
fn without_main_flour_the_grams_are_shares_of_the_weight() {
    let proposal = propose(
        &extract(vec![
            line("300", Unit::G, "boter", Other),
            line("100", Unit::G, "suiker", Other),
        ]),
        &pantry(),
    );
    assert_eq!(pcts(&proposal), vec![Some(75_000), Some(25_000)]);
    assert_eq!(proposal.warnings, vec![Warning::NoMainFlour]);
}

#[test]
fn a_starter_heading_becomes_its_own_recipe_linked_into_the_dough() {
    let mut levain_flour = line("100", Unit::G, "tarwebloem", Flour);
    levain_flour.section = Some("Levain".to_owned());
    let mut levain_water = line("100", Unit::G, "water", Water);
    levain_water.section = Some("Levain".to_owned());
    let mut main = line("900", Unit::G, "tarwebloem", Flour);
    main.section = Some("Hoofddeeg".to_owned());
    let proposal = propose_recipes(&extract(vec![levain_flour, levain_water, main]), &pantry());
    assert_eq!(proposal.sections.len(), 2);
    let levain = &proposal.sections[0];
    assert_eq!(levain.kind, RecipeKind::Preferment);
    assert_eq!(pcts(&levain.draft), vec![Some(100_000), Some(100_000)]);
    assert_eq!(levain.add_to_main, Some(true));
    let dough = proposal.main();
    assert_eq!(proposal.main, 1);
    assert_eq!(dough.kind, RecipeKind::Dough);
    assert_eq!(pcts(&dough.draft), vec![Some(100_000), Some(22_200)]);
    assert_eq!(dough.draft.lines[1].matched, Match::Section(0));
    assert_eq!(dough.draft.lines[1].grams_x1000, Some(200_000));
    assert!(dough.draft.lines[0].warnings.is_empty());
}

#[test]
fn starter_names_get_the_starter_role() {
    for name in ["levain", "Zuurdesem", "roggedesem", "Starter", "poolish"] {
        let mut read = line("200", Unit::G, name, Other);
        read.hydration_pct = Some("80".to_owned());
        let proposal = propose(&extract(vec![read]), &[]);
        let line = &proposal.lines[0];
        assert_eq!(line.role, Starter, "{name}");
        assert_eq!(line.hydration, Some(pct(80_000)), "{name}");
        assert_eq!(line.warnings, vec![LineWarning::NoMatch], "{name}");
    }
}

#[test]
fn a_new_starter_without_hydration_is_flagged() {
    let line = &propose(&extract(vec![line("200", Unit::G, "levain", Starter)]), &[]).lines[0];
    assert_eq!(line.hydration, None);
    assert!(line.warnings.contains(&LineWarning::StarterNoHydration));

    let mut bad = self::line("200", Unit::G, "levain", Starter);
    bad.hydration_pct = Some("600".to_owned());
    let line = &propose(&extract(vec![bad]), &[]).lines[0];
    assert_eq!(line.hydration, None);
    assert!(line.warnings.contains(&LineWarning::HydrationUnreadable));
    assert!(line.warnings.contains(&LineWarning::StarterNoHydration));
}

#[test]
fn an_existing_starter_keeps_its_hydration() {
    let plain = one("200", Unit::G, "desem", Starter);
    assert_eq!(plain.hydration, Some(pct(100_000)));
    assert!(plain.warnings.is_empty());

    let mut read = line("200", Unit::G, "desem", Starter);
    read.hydration_pct = Some("80".to_owned());
    let line = &propose(&extract(vec![read]), &pantry()).lines[0];
    assert_eq!(line.hydration, Some(pct(100_000)));
    assert_eq!(
        line.warnings,
        vec![LineWarning::HydrationDiffers {
            read: pct(80_000),
            ingredient: pct(100_000)
        }]
    );

    let stored_without = ingredient(9, "Levain", Starter, None);
    let mut read = self::line("200", Unit::G, "levain", Starter);
    read.hydration_pct = Some("75".to_owned());
    let line = &propose(&extract(vec![read]), &[stored_without]).lines[0];
    assert_eq!(line.hydration, Some(pct(75_000)));
}

#[test]
fn hydration_is_only_kept_for_starters() {
    let mut water = line("700", Unit::G, "water", Water);
    water.hydration_pct = Some("100".to_owned());
    let line = &propose(&extract(vec![water]), &pantry()).lines[0];
    assert_eq!(line.hydration, None);
}

#[test]
fn names_match_exactly_ignoring_case_accents_and_spacing() {
    let pantry = vec![ingredient(7, "Crème fraîche", Other, None)];
    let line = &propose(
        &extract(vec![line("50", Unit::G, "  creme   FRAICHE ", Other)]),
        &pantry,
    )
    .lines[0];
    assert_eq!(line.matched, Match::Existing(IngredientId::new(7)));
    assert!(line.warnings.is_empty());
}

#[test]
fn names_match_the_same_words_in_any_order() {
    let line = one("200", Unit::G, "roggemeel volkoren", Flour);
    assert_eq!(line.matched, Match::Existing(IngredientId::new(5)));
}

#[test]
fn other_names_become_new_ingredients_as_read() {
    let line = one("200", Unit::G, " Roggebloem type 997 ", Flour);
    assert_eq!(
        line.matched,
        Match::New {
            name: "Roggebloem type 997".to_owned()
        }
    );
    assert!(line.warnings.contains(&LineWarning::NoMatch));
    for near in ["tarwebloemm", "volkoren", "bloem"] {
        assert!(matches!(
            one("200", Unit::G, near, Flour).matched,
            Match::New { .. }
        ));
    }
    assert!(matches!(
        one("200", Unit::G, "  ", Other).matched,
        Match::New { .. }
    ));
}

#[test]
fn two_ingredients_with_the_same_words_are_not_chosen_between() {
    let pantry = vec![
        ingredient(1, "spelt bloem", Flour, None),
        ingredient(2, "bloem spelt", Flour, None),
    ];
    let line = &propose(
        &extract(vec![line("1", Unit::Kg, "Bloem  Spelt", Flour)]),
        &pantry,
    )
    .lines[0];
    assert_eq!(line.matched, Match::Existing(IngredientId::new(2)));
    let line = &propose(
        &extract(vec![self::line("1", Unit::Kg, "spelt bloem", Flour)]),
        &pantry,
    )
    .lines[0];
    assert_eq!(line.matched, Match::Existing(IngredientId::new(1)));

    let pantry = vec![
        ingredient(1, "spelt bloem", Flour, None),
        ingredient(2, "Spelt  Bloem", Flour, None),
    ];
    let line = &propose(
        &extract(vec![self::line("1", Unit::Kg, "bloem spelt", Flour)]),
        &pantry,
    )
    .lines[0];
    assert!(matches!(line.matched, Match::New { .. }));
    assert!(line.warnings.contains(&LineWarning::AmbiguousMatch));
}

#[test]
fn an_existing_ingredient_brings_its_role() {
    let line = one("1000", Unit::G, "tarwebloem", Other);
    assert_eq!(line.role, Flour);
    assert_eq!(
        line.warnings,
        vec![LineWarning::RoleDiffers {
            read: Other,
            ingredient: Flour
        }]
    );
}

#[test]
fn amounts_are_read_the_dutch_way() {
    let cases: [(&str, Option<u64>, bool); 18] = [
        ("1000", Some(1_000_000), false),
        ("2,5", Some(2_500), false),
        ("2.5", Some(2_500), false),
        ("0.250", Some(250), false),
        (".5", Some(500), false),
        ("1.000", Some(1_000_000), true),
        ("1,250", Some(1_250), true),
        ("1.000,5", Some(1_000_500), false),
        ("1,000.5", Some(1_000_500), false),
        ("12.500.000", Some(12_500_000_000), false),
        ("1,000,000", Some(1_000_000_000), false),
        ("1,2345", Some(1_235), false),
        ("1,2344", Some(1_234), false),
        (" 7 ", Some(7_000), false),
        ("1/2", None, false),
        ("", None, false),
        ("1.00.0", None, false),
        ("99999999999999999999", None, false),
    ];
    for (amount, expected, ambiguous) in cases {
        let line = one(amount, Unit::G, "zout", Other);
        assert_eq!(line.grams_x1000, expected, "{amount:?}");
        assert_eq!(
            line.warnings.contains(&LineWarning::AmbiguousNumber),
            ambiguous,
            "{amount:?}"
        );
        assert_eq!(
            line.warnings.contains(&LineWarning::AmountUnreadable),
            expected.is_none(),
            "{amount:?}"
        );
    }
    for amount in ["1.000.0", "1234.567,8", ",", "1,0,0.5", "1..5", "12345.678"] {
        assert_eq!(
            one(amount, Unit::G, "zout", Other).grams_x1000,
            None,
            "{amount:?}"
        );
    }
    let mut missing = line("0", Unit::G, "zout", Other);
    missing.amount = None;
    let line = &propose(&extract(vec![missing]), &pantry()).lines[0];
    assert!(line.warnings.contains(&LineWarning::AmountUnreadable));
}

#[test]
fn a_percentage_a_draft_cannot_hold_is_flagged() {
    let proposal = propose(
        &extract(vec![
            line("10", Unit::G, "tarwebloem", Flour),
            line("200", Unit::G, "rozijnen", Other),
            line("0", Unit::G, "zout", Other),
        ]),
        &pantry(),
    );
    assert_eq!(
        pcts(&proposal),
        vec![Some(100_000), Some(2_000_000), Some(0)]
    );
    assert!(
        proposal.lines[1]
            .warnings
            .contains(&LineWarning::PctOutOfRange)
    );
    assert!(
        proposal.lines[2]
            .warnings
            .contains(&LineWarning::PctOutOfRange)
    );
}

#[test]
fn the_dough_weight_read_is_kept() {
    let mut read = tarwedesem();
    read.dough_weight_g = Some("1.900".to_owned());
    assert_eq!(propose(&read, &pantry()).dough_grams_x1000, Some(1_900_000));
    read.dough_weight_g = Some("ca. 2 kg".to_owned());
    let proposal = propose(&read, &pantry());
    assert_eq!(proposal.dough_grams_x1000, None);
    assert_eq!(proposal.warnings, vec![Warning::DoughWeightUnreadable]);
}

#[test]
fn an_empty_extract_proposes_nothing() {
    let proposal = propose(&extract(Vec::new()), &pantry());
    assert!(proposal.lines.is_empty());
    assert_eq!(proposal.dough_grams_x1000, None);
    assert!(proposal.warnings.is_empty());
}

#[test]
fn an_ambiguous_dough_weight_is_flagged() {
    let mut read = tarwedesem();
    read.dough_weight_g = Some("1,920".to_owned());
    let proposal = propose(&read, &pantry());
    assert_eq!(proposal.dough_grams_x1000, Some(1_920));
    assert_eq!(proposal.warnings, vec![Warning::DoughWeightAmbiguous]);
}

#[test]
fn a_dough_line_named_after_the_starter_heading_uses_its_recipe() {
    let mut levain_flour = line("100", Unit::G, "tarwebloem", Flour);
    levain_flour.section = Some("Levain".to_owned());
    let mut levain_water = line("100", Unit::G, "water", Water);
    levain_water.section = Some("Levain".to_owned());
    let mut levain = line("200", Unit::G, "levain", Starter);
    levain.hydration_pct = Some("100".to_owned());
    let proposal = propose_recipes(
        &extract(vec![
            levain_flour,
            levain_water,
            levain,
            line("1000", Unit::G, "tarwebloem", Flour),
            line("700", Unit::G, "water", Water),
        ]),
        &pantry(),
    );
    assert_eq!(
        proposal.main, 1,
        "the lines under no heading are the main dough"
    );
    let dough = &proposal.main().draft;
    assert_eq!(dough.dough_grams_x1000, Some(1_900_000));
    assert_eq!(pcts(dough), vec![Some(20_000), Some(100_000), Some(70_000)]);
    assert_eq!(dough.lines[0].matched, Match::Section(0));
    assert_eq!(dough.lines[0].role, Other);
    assert_eq!(proposal.sections[0].used_in, vec![1]);
    assert_eq!(proposal.sections[0].add_to_main, None);
    assert_eq!(proposal.sections[0].draft.dough_grams_x1000, Some(200_000));
}

#[test]
fn without_main_flour_the_starter_flour_is_the_base() {
    let mut levain = line("200", Unit::G, "levain", Starter);
    levain.hydration_pct = Some("100".to_owned());
    let proposal = propose(
        &extract(vec![levain, line("50", Unit::G, "water", Water)]),
        &pantry(),
    );
    assert_eq!(pcts(&proposal), vec![Some(200_000), Some(50_000)]);
    assert_eq!(proposal.warnings, vec![Warning::NoMainFlour]);

    let proposal = propose(
        &extract(vec![
            line("200", Unit::G, "poolish", Starter),
            line("50", Unit::G, "water", Water),
        ]),
        &pantry(),
    );
    assert_eq!(pcts(&proposal), vec![None, None]);
}

#[test]
fn lines_under_no_heading_beside_a_starter_heading_are_the_main_dough() {
    let mut flour = line("100", Unit::G, "tarwebloem", Flour);
    flour.section = Some("Poolish".to_owned());
    let mut water = line("100", Unit::G, "water", Water);
    water.section = Some("Poolish".to_owned());
    let proposal = propose_recipes(
        &extract(vec![flour, water, line("5", Unit::G, "gist", Other)]),
        &pantry(),
    );
    assert_eq!(proposal.sections.len(), 2);
    assert_eq!(proposal.sections[0].kind, RecipeKind::Preferment);
    assert_eq!(
        pcts(&proposal.sections[0].draft),
        vec![Some(100_000), Some(100_000)]
    );
    assert_eq!(proposal.main, 1);
    let main = proposal.main();
    assert_eq!(main.draft.name, "Tarwedesem");
    assert_eq!(main.kind, RecipeKind::Dough);
    assert_eq!(main.draft.lines[1].matched, Match::Section(0));
    assert_eq!(
        pcts(&main.draft),
        vec![Some(5_000), Some(200_000)],
        "the poolish flour is the base"
    );
    assert_eq!(main.draft.warnings, vec![Warning::NoMainFlour]);
}

#[test]
fn small_amounts_are_converted_before_rounding() {
    assert_eq!(
        one("0,0005", Unit::Kg, "gist", Other).grams_x1000,
        Some(500)
    );
    assert_eq!(
        one("0,00005", Unit::Kg, "gist", Other).grams_x1000,
        Some(50)
    );
    assert_eq!(one("0,00005", Unit::G, "gist", Other).grams_x1000, Some(0));
}

#[test]
fn ambiguous_or_unreadable_percentages_are_flagged() {
    let salt = one("1.000", Unit::Pct, "zout", Other);
    assert!(salt.warnings.contains(&LineWarning::AmbiguousNumber));
    let mut missing = line("1", Unit::Pct, "zout", Other);
    missing.amount = None;
    let line = &propose(&extract(vec![missing]), &pantry()).lines[0];
    assert!(line.warnings.contains(&LineWarning::AmountUnreadable));

    let mut next_to = self::line("20", Unit::G, "zout", Other);
    next_to.pct = Some("2.000".to_owned());
    let line = &propose(&extract(vec![next_to]), &pantry()).lines[0];
    assert!(line.warnings.contains(&LineWarning::AmbiguousNumber));

    let mut both = self::line("1.000", Unit::G, "tarwebloem", Flour);
    both.pct = Some("1.000".to_owned());
    let line = &propose(&extract(vec![both]), &pantry()).lines[0];
    let ambiguous = line
        .warnings
        .iter()
        .filter(|w| **w == LineWarning::AmbiguousNumber)
        .count();
    assert_eq!(ambiguous, 1);

    let mut bad = self::line("20", Unit::G, "zout", Other);
    bad.pct = Some("ca. 2".to_owned());
    let line = &propose(&extract(vec![bad]), &pantry()).lines[0];
    assert!(line.warnings.contains(&LineWarning::PctUnreadable));
}

#[test]
fn without_flour_printed_percentages_are_checked_against_the_weight() {
    let mut butter = line("300", Unit::G, "boter", Other);
    butter.pct = Some("70".to_owned());
    let mut cinnamon = line("1", Unit::Tl, "kaneel", Other);
    cinnamon.pct = Some("1".to_owned());
    let proposal = propose(
        &extract(vec![
            butter,
            line("100", Unit::G, "suiker", Other),
            cinnamon,
        ]),
        &pantry(),
    );
    assert_eq!(
        pcts(&proposal),
        vec![Some(75_000), Some(25_000), Some(1_000)]
    );
    assert!(
        proposal.lines[0]
            .warnings
            .contains(&LineWarning::PctDiffers {
                read: pct(70_000),
                computed: pct(75_000)
            })
    );
}

#[test]
fn only_water_and_milk_themselves_count_millilitres_as_grams() {
    for name in ["lauw water", "kraanwater", "karnemelk", "Volle Melk"] {
        assert_eq!(
            one("100", Unit::Ml, name, Other).grams_x1000,
            Some(100_000),
            "{name}"
        );
    }
    for name in [
        "melkpoeder",
        "melkchocolade",
        "waterkers mix",
        "rozenwaterolie",
    ] {
        let line = one("100", Unit::Ml, name, Other);
        assert_eq!(line.grams_x1000, None, "{name}");
        assert!(line.warnings.contains(&LineWarning::NotAWeight(Unit::Ml)));
    }
}

#[test]
fn huge_amounts_do_not_overflow() {
    assert_eq!(
        one("18446744073709551.9999", Unit::G, "zout", Other).grams_x1000,
        None
    );
    assert_eq!(
        one("18446744073709551,999", Unit::G, "zout", Other).grams_x1000,
        None
    );
    let huge = "10000000000000000";
    let proposal = propose(
        &extract(vec![
            line(huge, Unit::G, "tarwebloem", Flour),
            line(huge, Unit::G, "volkoren roggemeel", Flour),
        ]),
        &pantry(),
    );
    assert_eq!(proposal.dough_grams_x1000, None);
    assert_eq!(pcts(&proposal), vec![None, None]);
    let proposal = propose(
        &extract(vec![
            line(huge, Unit::G, "boter", Other),
            line(huge, Unit::G, "suiker", Other),
        ]),
        &pantry(),
    );
    assert_eq!(pcts(&proposal), vec![None, None]);
}

fn role() -> impl Strategy<Value = IngredientRole> {
    prop_oneof![Just(Flour), Just(Water), Just(Starter), Just(Other)]
}

fn unit() -> impl Strategy<Value = Unit> {
    prop_oneof![
        Just(Unit::G),
        Just(Unit::Kg),
        Just(Unit::Ml),
        Just(Unit::L),
        Just(Unit::Pct),
        Just(Unit::Pcs),
        Just(Unit::El),
        Just(Unit::Tl),
        Just(Unit::Other),
    ]
}

/// A number as a recipe prints it: whole, or with a decimal comma.
fn amount() -> impl Strategy<Value = (String, u64)> {
    prop_oneof![
        (1u64..5_000).prop_map(|n| (n.to_string(), n * 1_000)),
        (0u64..500, 1u64..10).prop_map(|(n, d)| (format!("{n},{d}"), n * 1_000 + d * 100)),
    ]
}

fn extract_line() -> impl Strategy<Value = (ExtractLine, u64)> {
    (
        amount(),
        unit(),
        role(),
        prop::sample::select(vec![
            "tarwebloem",
            "water",
            "desem",
            "zout",
            "speltbloem",
            "melk",
            "olijfolie",
        ]),
        proptest::option::of(amount()),
        proptest::option::of(amount()),
    )
        .prop_map(|((text, value), unit, role, name, pct, hydration)| {
            let mut read = line(&text, unit, name, role);
            read.pct = pct.map(|p| p.0);
            read.hydration_pct = hydration.map(|h| h.0);
            (read, value)
        })
}

proptest! {
    #[test]
    fn main_flour_with_a_percentage_always_ends_at_exactly_hundred(
        lines in prop::collection::vec(extract_line(), 0..10)
    ) {
        let read: Vec<ExtractLine> = lines.into_iter().map(|(line, _)| line).collect();
        let proposal = propose(&extract(read), &pantry());
        let flour: Vec<u32> = proposal
            .lines
            .iter()
            .filter(|line| line.role == Flour)
            .filter_map(|line| line.pct.map(Pct::thousandths))
            .collect();
        prop_assert!(flour.is_empty() || flour.iter().sum::<u32>() == 100_000);
        for pct in proposal.lines.iter().filter_map(|line| line.pct).filter(|p| p.thousandths() <= 1_000_000) {
            prop_assert_eq!(pct.thousandths() % 100, 0, "{:?}", pct);
        }
    }

    #[test]
    fn every_number_comes_from_what_was_read(
        lines in prop::collection::vec(extract_line(), 0..10)
    ) {
        let read: Vec<ExtractLine> = lines.iter().map(|(line, _)| line.clone()).collect();
        let proposal = propose(&extract(read.clone()), &pantry());
        prop_assert_eq!(&proposal, &propose(&extract(read.clone()), &pantry()));
        prop_assert_eq!(proposal.lines.len(), read.len());
        for ((line, value), proposed) in lines.iter().zip(&proposal.lines) {
            let water = proposed.role == Water || ["water", "melk"].contains(&line.name.as_str());
            let expected = match line.unit {
                Unit::G => Some(*value),
                Unit::Kg => Some(value * 1_000),
                Unit::Ml if water => Some(*value),
                Unit::L if water => Some(value * 1_000),
                _ => None,
            };
            prop_assert_eq!(proposed.grams_x1000, expected);
            if proposed.role != Starter {
                prop_assert_eq!(proposed.hydration, None);
            }
            if proposed.grams_x1000.is_none() && line.pct.is_none() && line.unit != Unit::Pct {
                prop_assert_eq!(proposed.pct, None);
            }
            prop_assert_eq!(&proposed.text, &line.text);
        }
        let all: Option<u64> = proposal.lines.iter().map(|line| line.grams_x1000).sum();
        prop_assert_eq!(proposal.dough_grams_x1000, all.filter(|_| !read.is_empty()));
    }

    #[test]
    fn a_read_hydration_is_used_as_read(whole in 0u32..=500, tenths in 0u32..10) {
        let mut read = line("200", Unit::G, "levain", Starter);
        read.hydration_pct = Some(format!("{whole},{tenths}"));
        let proposal = propose(&extract(vec![read]), &[]);
        let expected = whole * 1_000 + tenths * 100;
        prop_assert_eq!(
            proposal.lines[0].hydration,
            (expected <= 500_000).then_some(pct(expected))
        );
    }

    #[test]
    fn grams_to_percentages_and_back_round_trips(
        flour in prop::collection::vec(1u64..3_000, 1..4),
        rest in prop::collection::vec((1u64..2_000, prop_oneof![Just(Water), Just(Other)]), 0..6),
    ) {
        let names = ["tarwebloem", "volkoren roggemeel", "speltbloem"];
        let mut read: Vec<ExtractLine> = flour
            .iter()
            .zip(names)
            .map(|(grams, name)| line(&grams.to_string(), Unit::G, name, Flour))
            .collect();
        read.extend(rest.iter().enumerate().map(|(i, (grams, role))| {
            line(&grams.to_string(), Unit::G, &format!("ingredient {i}"), *role)
        }));
        let proposal = propose(&extract(read), &pantry());

        let formula = Formula {
            lines: proposal
                .lines
                .iter()
                .enumerate()
                .map(|(i, line)| Line {
                    pct: line.pct.unwrap(),
                    part: Part::Ingredient(IngredientRef {
                        id: IngredientId::new(i64::try_from(i).unwrap()),
                        name: String::new(),
                        role: line.role,
                        hydration: None,
                    }),
                })
                .collect(),
        };
        let typed: Vec<u64> = flour.iter().chain(rest.iter().map(|(g, _)| g)).copied().collect();
        let total: u64 = typed.iter().sum();
        let flour_total: u64 = flour.iter().sum();
        let lines = u64::try_from(typed.len()).unwrap();
        // ADR 0053, "Rounding": within (n + 1) times the grams of 0.1% of the flour, plus 2 g.
        let bound = ((lines + 1) * flour_total).div_ceil(1_000) + 2;
        let scaled = formula.scale(total).unwrap();
        for (back, grams) in scaled.iter().zip(&typed) {
            prop_assert!(
                back.grams.abs_diff(*grams) <= bound,
                "{} g back for {} g, bound {}", back.grams, grams, bound
            );
        }
    }
}

#[test]
fn a_percentage_beyond_what_pct_holds_is_flagged() {
    let proposal = propose(
        &extract(vec![
            line("1", Unit::G, "tarwebloem", Flour),
            line("50000", Unit::G, "rozijnen", Other),
        ]),
        &pantry(),
    );
    assert!(
        proposal.lines[1]
            .warnings
            .contains(&LineWarning::PctOutOfRange),
        "{:?}",
        proposal.lines[1]
    );
}

/// The owner's own ingredient names.
fn owner_pantry() -> Vec<Ingredient> {
    vec![
        ingredient(1, "Wheat flour", Flour, None),
        ingredient(2, "Whole wheat flour", Flour, None),
        ingredient(3, "Rye wholemeal flour", Flour, None),
        ingredient(4, "Stiff starter", Starter, Some(50_000)),
        ingredient(5, "Water", Water, None),
        ingredient(6, "Salt", Other, None),
    ]
}

fn owner_match(name: &str, role: IngredientRole) -> recipes::import::ProposedLine {
    propose(
        &extract(vec![line("100", Unit::G, name, role)]),
        &owner_pantry(),
    )
    .lines
    .remove(0)
}

fn similar(name: &str) -> LineWarning {
    LineWarning::SimilarName {
        ingredient_name: name.to_owned(),
    }
}

#[test]
fn similar_names_match_and_say_so() {
    for (read, id, name, role) in [
        ("Rye Whole Flour", 3, "Rye wholemeal flour", Flour),
        ("roggemeel", 3, "Rye wholemeal flour", Flour),
        (
            "Wholemeal rye flour, organic",
            3,
            "Rye wholemeal flour",
            Flour,
        ),
        ("tarwebloem", 1, "Wheat flour", Flour),
        ("Tarwebloem type 550", 1, "Wheat flour", Flour),
        ("fijne tarwebloem T65", 1, "Wheat flour", Flour),
        ("volkoren tarwemeel", 2, "Whole wheat flour", Flour),
        ("tarwemeel", 2, "Whole wheat flour", Flour),
        ("whole-grain wheat flour", 2, "Whole wheat flour", Flour),
        ("wholewheat flour", 2, "Whole wheat flour", Flour),
        ("zout", 6, "Salt", Other),
        ("desem", 4, "Stiff starter", Starter),
        ("levain", 4, "Stiff starter", Starter),
    ] {
        let line = owner_match(read, role);
        assert_eq!(
            line.matched,
            Match::Existing(IngredientId::new(id)),
            "{read}"
        );
        assert_eq!(line.warnings, vec![similar(name)], "{read}");
    }
}

#[test]
fn the_same_words_still_match_without_a_warning() {
    for (read, id) in [
        ("Whole wheat flour", 2),
        ("wheat flour", 1),
        ("flour wheat", 1),
        ("WATER", 5),
    ] {
        let line = owner_match(read, Flour);
        assert_eq!(
            line.matched,
            Match::Existing(IngredientId::new(id)),
            "{read}"
        );
        assert!(
            !line
                .warnings
                .iter()
                .any(|w| matches!(w, LineWarning::SimilarName { .. })),
            "{read}"
        );
    }
}

/// Rye flour is sifted, the ingredient wholemeal: another flour, so a new ingredient.
#[test]
fn sifted_and_wholegrain_flour_do_not_match() {
    for read in ["Rye flour", "roggebloem", "Wheat flour fine"] {
        let pantry = vec![
            ingredient(3, "Rye wholemeal flour", Flour, None),
            ingredient(2, "Whole wheat flour", Flour, None),
        ];
        let line = &propose(&extract(vec![line("100", Unit::G, read, Flour)]), &pantry).lines[0];
        assert!(matches!(line.matched, Match::New { .. }), "{read}");
        assert!(line.warnings.contains(&LineWarning::NoMatch), "{read}");
    }
    let line = owner_match("Rye flour", Flour);
    assert!(matches!(line.matched, Match::New { .. }));
}

#[test]
fn one_typo_in_a_long_word_still_matches() {
    for read in [
        "Rye Wholemael Flour",
        "Wholemeal Rye Fluor",
        "Salt",
        "Stiff startr",
    ] {
        let line = owner_match(read, Flour);
        assert!(matches!(line.matched, Match::Existing(_)), "{read}");
    }
    let line = owner_match("Rye Wholemael Flour", Flour);
    assert_eq!(line.matched, Match::Existing(IngredientId::new(3)));
    assert_eq!(line.warnings, vec![similar("Rye wholemeal flour")]);
}

/// A grain must be spelled right: "Rey" is too short to correct and too close to rye to
/// pass as another word.
#[test]
fn a_misspelled_grain_matches_nothing() {
    for read in [
        "Wholemeal Rey Flour",
        "Wheet flour",
        "Whole whaet flour",
        "Speltt bloem",
    ] {
        let line = owner_match(read, Flour);
        assert!(matches!(line.matched, Match::New { .. }), "{read}");
        assert!(line.warnings.contains(&LineWarning::NoMatch), "{read}");
    }
}

#[test]
fn the_exact_name_wins_over_a_similar_one() {
    let line = owner_match("wheat flour", Flour);
    assert_eq!(line.matched, Match::Existing(IngredientId::new(1)));
    assert!(line.warnings.is_empty());
}

#[test]
fn two_similar_names_are_not_chosen_between() {
    let pantry = vec![
        ingredient(1, "Roggemeel", Flour, None),
        ingredient(2, "Rye wholemeal flour", Flour, None),
    ];
    let line = &propose(
        &extract(vec![line("100", Unit::G, "rye whole flour", Flour)]),
        &pantry,
    )
    .lines[0];
    assert!(matches!(line.matched, Match::New { .. }));
    assert!(line.warnings.contains(&LineWarning::AmbiguousMatch));

    let pantry = vec![
        ingredient(1, "Sea salt", Other, None),
        ingredient(2, "Salt flakes", Other, None),
    ];
    let line = &propose(
        &extract(vec![self::line("10", Unit::G, "zout", Other)]),
        &pantry,
    )
    .lines[0];
    assert!(line.warnings.contains(&LineWarning::AmbiguousMatch));
}

/// Name parts with the grain they name; a misspelled grain is its own grain.
const NAME_PARTS: [(&str, Option<&str>); 27] = [
    ("rye", Some("rye")),
    ("Rogge", Some("rye")),
    ("wheat", Some("wheat")),
    ("tarwe", Some("wheat")),
    ("spelt", Some("spelt")),
    ("roggebloem", Some("rye")),
    ("tarwemeel", Some("wheat")),
    ("speltbloem", Some("spelt")),
    ("wholewheat", Some("wheat")),
    ("rey", Some("rey")),
    ("wheet", Some("wheet")),
    ("speltt", Some("speltt")),
    ("flour", None),
    ("bloem", None),
    ("meel", None),
    ("whole", None),
    ("volkoren", None),
    ("wholemael", None),
    ("organic", None),
    ("T65", None),
    ("stiff", None),
    ("water", None),
    ("buck", None),
    ("ryeflour", Some("ryeflour")),
    ("roggevolkorenmeel", Some("rye")),
    ("rice", Some("rice")),
    ("7", None),
];

fn name_from_parts() -> impl Strategy<Value = (String, BTreeSet<&'static str>)> {
    prop::collection::vec(prop::sample::select(NAME_PARTS.to_vec()), 1..4).prop_map(|parts| {
        let name = parts
            .iter()
            .map(|(word, _)| *word)
            .collect::<Vec<_>>()
            .join(" ");
        let grains = parts.iter().filter_map(|(_, grain)| *grain).collect();
        (name, grains)
    })
}

proptest! {
    #[test]
    fn matching_never_pairs_different_grains(
        read in name_from_parts(),
        names in prop::collection::vec(name_from_parts(), 0..6),
    ) {
        let pantry: Vec<Ingredient> = names
            .iter()
            .enumerate()
            .map(|(i, (name, _))| ingredient(i64::try_from(i).unwrap() + 1, name, Flour, None))
            .collect();
        let line = &propose(&extract(vec![line("100", Unit::G, &read.0, Flour)]), &pantry).lines[0];
        if let Match::Existing(id) = line.matched {
            let index = usize::try_from(id.get() - 1).unwrap();
            prop_assert_eq!(&read.1, &names[index].1, "{} matched {}", read.0, names[index].0);
        }
    }
}

#[test]
fn grains_hidden_in_other_words_still_count() {
    let pantry = vec![
        ingredient(1, "Wheat flour", Flour, None),
        ingredient(2, "Flour", Flour, None),
        ingredient(3, "Rye wholemeal flour", Flour, None),
    ];
    for read in ["Buck wheat flour", "ryeflour", "Rice flour", "Mais bloem"] {
        let line = &propose(
            &extract(vec![self::line("100", Unit::G, read, Flour)]),
            &pantry,
        )
        .lines[0];
        assert!(matches!(line.matched, Match::New { .. }), "{read}");
    }
    let line = &propose(
        &extract(vec![line("100", Unit::G, "roggevolkorenmeel", Flour)]),
        &pantry,
    )
    .lines[0];
    assert_eq!(line.matched, Match::Existing(IngredientId::new(3)));
}

#[test]
fn only_type_numbers_are_left_out() {
    let pantry = vec![ingredient(1, "5-granen meel", Flour, None)];
    let line = &propose(
        &extract(vec![line("100", Unit::G, "7-granen meel", Flour)]),
        &pantry,
    )
    .lines[0];
    assert!(matches!(line.matched, Match::New { .. }));
    let pantry = vec![ingredient(1, "Tarwebloem", Flour, None)];
    for read in [
        "tarwebloem type 405",
        "tarwebloem tipo 00",
        "tarwebloem T45",
    ] {
        let line = &propose(
            &extract(vec![self::line("100", Unit::G, read, Flour)]),
            &pantry,
        )
        .lines[0];
        assert_eq!(
            line.matched,
            Match::Existing(IngredientId::new(1)),
            "{read}"
        );
    }
}

#[test]
fn a_typo_in_the_ingredient_name_is_forgiven_too() {
    let pantry = vec![ingredient(1, "Rye wholemael flour", Flour, None)];
    let line = &propose(
        &extract(vec![line("100", Unit::G, "Rye wholemeal flour", Flour)]),
        &pantry,
    )
    .lines[0];
    assert_eq!(line.matched, Match::Existing(IngredientId::new(1)));
    assert_eq!(line.warnings, vec![similar("Rye wholemael flour")]);
}

#[test]
fn a_misspelled_wholemeal_is_not_taken_for_sifted_flour() {
    let pantry = vec![
        ingredient(1, "Rye flour", Flour, None),
        ingredient(2, "Rye wholemeal flour", Flour, None),
    ];
    let line = &propose(
        &extract(vec![line("100", Unit::G, "Rye Wholemael Flour", Flour)]),
        &pantry,
    )
    .lines[0];
    assert_eq!(line.matched, Match::Existing(IngredientId::new(2)));
}

#[test]
fn split_grain_words_are_joined_first() {
    for read in ["Buck wheat flour", "Buck-wheat flour", "Buck  wheat flour"] {
        let line = owner_match(read, Flour);
        assert!(matches!(line.matched, Match::New { .. }), "{read}");
    }
    let line = owner_match("whole - grain  wheat flour", Flour);
    assert_eq!(line.matched, Match::Existing(IngredientId::new(2)));
}

#[test]
fn a_short_misspelled_whole_is_not_taken_for_sifted_flour() {
    let pantry = vec![
        ingredient(1, "Rye flour", Flour, None),
        ingredient(2, "Rye wholemeal flour", Flour, None),
    ];
    let line = &propose(
        &extract(vec![line("100", Unit::G, "Rye whol flour", Flour)]),
        &pantry,
    )
    .lines[0];
    assert_ne!(line.matched, Match::Existing(IngredientId::new(1)));
}

fn section(title: &str, hint: SectionHint) -> Section {
    Section {
        title: title.to_owned(),
        hint,
        text: None,
    }
}

/// A line under `section` with the baker's percentage printed next to it.
fn under(section: &str, pct: &str, grams: &str, name: &str, role: IngredientRole) -> ExtractLine {
    let mut read = line(grams, Unit::G, name, role);
    read.section = Some(section.to_owned());
    read.pct = Some(pct.to_owned());
    read
}

fn uses(mut read: ExtractLine, to: &str) -> ExtractLine {
    read.refers_to = Some(to.to_owned());
    read
}

/// A synthetic page like a cookbook's cinnamon buns: a starter, a dough that uses it, a
/// cinnamon sugar, a schmear that uses the sugar, an ingredient for the tin and timing.
fn kaneelbroodjes() -> Extract {
    let mut tin = section("Extra", SectionHint::Note);
    tin.text = Some("50 g zachte boter (voor de vorm)".to_owned());
    let mut timing = section("PLANNING", SectionHint::Note);
    timing.text = Some("Dag 1: desem voeden en deeg maken.".to_owned());
    Extract {
        name: "Kaneelbroodjes".to_owned(),
        kind: None,
        yield_text: Some("Voor 8 broodjes van 120 gram".to_owned()),
        dough_weight_g: None,
        sections: vec![
            section("DESEM", SectionHint::Starter),
            section("DEEG", SectionHint::Dough),
            section("KANEELSUIKER", SectionHint::Filling),
            section("KANEELBOTER", SectionHint::Filling),
            tin,
            timing,
        ],
        lines: vec![
            under("DESEM", "100", "60", "warm water", Water),
            under("DESEM", "100", "60", "volkoren tarwebloem", Flour),
            under("DESEM", "20", "12", "tarwedesem", Starter),
            under("DEEG", "50", "200", "tarwebloem", Flour),
            under("DEEG", "50", "200", "patentbloem", Flour),
            under("DEEG", "12", "48", "suiker", Other),
            under("DEEG", "10", "40", "melkpoeder", Other),
            under("DEEG", "15", "60", "eieren", Other),
            under("DEEG", "35", "140", "lauw water", Water),
            uses(
                under("DEEG", "33", "132", "Gevoede desem (hierboven)", Starter),
                "DESEM",
            ),
            under("DEEG", "2", "8", "zout", Other),
            under("DEEG", "1", "4", "instantgist", Other),
            under("DEEG", "25", "100", "boter", Other),
            under("DEEG", "10", "40", "zonnebloemolie", Other),
            under("KANEELSUIKER", "100", "100", "suiker", Other),
            under("KANEELSUIKER", "8", "8", "kaneel", Other),
            under("KANEELSUIKER", "2", "2", "zout", Other),
            under("KANEELBOTER", "100", "120", "zachte boter", Other),
            uses(
                under(
                    "KANEELBOTER",
                    "100",
                    "120",
                    "Kaneelsuiker (hierboven)",
                    Other,
                ),
                "Kaneelsuiker",
            ),
        ],
        steps: vec!["Meng het deeg.".to_owned()],
        notes: None,
    }
}

#[test]
fn a_page_with_sections_becomes_one_recipe_per_section() {
    let proposal = propose_recipes(&kaneelbroodjes(), &pantry());
    let titles: Vec<&str> = proposal.sections.iter().map(|s| s.title.as_str()).collect();
    assert_eq!(titles, ["DESEM", "DEEG", "KANEELSUIKER", "KANEELBOTER"]);
    let kinds: Vec<RecipeKind> = proposal.sections.iter().map(|s| s.kind).collect();
    assert_eq!(
        kinds,
        [
            RecipeKind::Preferment,
            RecipeKind::Dough,
            RecipeKind::Filling,
            RecipeKind::Filling
        ]
    );
    let names: Vec<&str> = proposal
        .sections
        .iter()
        .map(|s| s.draft.name.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "Kaneelbroodjes – Desem",
            "Kaneelbroodjes",
            "Kaneelbroodjes – Kaneelsuiker",
            "Kaneelbroodjes – Kaneelboter"
        ]
    );
    assert_eq!(proposal.main, 1);

    let starter = &proposal.sections[0];
    assert_eq!(
        pcts(&starter.draft),
        vec![Some(100_000), Some(100_000), Some(20_000)]
    );
    assert_eq!(starter.used_in, vec![1]);
    assert_eq!(starter.add_to_main, None);
    assert!(
        starter.draft.warnings.is_empty(),
        "{:?}",
        starter.draft.warnings
    );

    let dough = &proposal.main().draft;
    assert_eq!(
        pcts(dough),
        vec![
            Some(50_000),
            Some(50_000),
            Some(12_000),
            Some(10_000),
            Some(15_000),
            Some(35_000),
            Some(33_000),
            Some(2_000),
            Some(1_000),
            Some(25_000),
            Some(10_000),
            Some(60_000),
        ]
    );
    assert_eq!(dough.lines[6].matched, Match::Section(0));
    assert_eq!(dough.lines[6].grams_x1000, Some(132_000));
    assert_eq!(dough.lines[11].matched, Match::Section(3));
    assert_eq!(dough.lines[11].grams_x1000, Some(240_000));
    assert_eq!(dough.lines[11].text, "Kaneelboter");
    for line in &dough.lines {
        assert!(
            line.warnings
                .iter()
                .all(|w| matches!(w, LineWarning::NoMatch | LineWarning::SimilarName { .. })),
            "{line:?}"
        );
    }
    assert_eq!(dough.steps, ["Meng het deeg."]);
    assert_eq!(
        dough.notes.as_deref(),
        Some(
            "Voor 8 broodjes van 120 gram\n\n\
             Extra\n50 g zachte boter (voor de vorm)\n\n\
             Planning\nDag 1: desem voeden en deeg maken."
        )
    );

    let sugar = &proposal.sections[2];
    assert_eq!(
        pcts(&sugar.draft),
        vec![Some(100_000), Some(8_000), Some(2_000)]
    );
    assert_eq!(sugar.used_in, vec![3]);
    assert_eq!(sugar.add_to_main, None);
    assert!(
        sugar.draft.warnings.is_empty(),
        "{:?}",
        sugar.draft.warnings
    );
    assert_eq!(sugar.draft.dough_grams_x1000, Some(110_000));

    let schmear = &proposal.sections[3];
    assert_eq!(pcts(&schmear.draft), vec![Some(100_000), Some(100_000)]);
    assert_eq!(schmear.draft.lines[1].matched, Match::Section(2));
    assert_eq!(schmear.used_in, Vec::<usize>::new());
    assert_eq!(schmear.add_to_main, Some(true));
    for section in &proposal.sections {
        assert!(section.draft.notes.is_none() || section.draft.name == "Kaneelbroodjes");
        assert!(section.draft.steps.is_empty() || section.draft.name == "Kaneelbroodjes");
    }
}

#[test]
fn note_sections_never_become_lines() {
    let mut read = kaneelbroodjes();
    let mut tin = line("50", Unit::G, "zachte boter (voor de vorm)", Other);
    tin.section = Some("Extra".to_owned());
    read.sections[4].text = None;
    read.lines.push(tin);
    let proposal = propose_recipes(&read, &pantry());
    let all: usize = proposal.sections.iter().map(|s| s.draft.lines.len()).sum();
    assert_eq!(all, 3 + 12 + 3 + 2);
    assert!(
        proposal
            .main()
            .draft
            .notes
            .as_deref()
            .unwrap()
            .contains("Extra\n50 g zachte boter (voor de vorm)")
    );
}

#[test]
fn section_kinds_come_from_the_title_then_the_hint() {
    let titles = [
        ("Starter", RecipeKind::Preferment),
        ("LEVAIN", RecipeKind::Preferment),
        ("Roggedesem", RecipeKind::Preferment),
        ("Poolish", RecipeKind::Preferment),
        ("Biga", RecipeKind::Preferment),
        ("Voordeeg", RecipeKind::Preferment),
        ("Dough", RecipeKind::Dough),
        ("Deeg", RecipeKind::Dough),
        ("Hoofddeeg", RecipeKind::Dough),
        ("Filling", RecipeKind::Filling),
        ("Appelvulling", RecipeKind::Filling),
        ("Cinnamon schmear", RecipeKind::Filling),
        ("Pastry cream", RecipeKind::Filling),
        ("Crème pâtissière", RecipeKind::Filling),
        ("Lemon curd", RecipeKind::Filling),
        ("Topping", RecipeKind::Topping),
        ("Crumble", RecipeKind::Topping),
        ("Streusel", RecipeKind::Topping),
        ("Glaze", RecipeKind::Topping),
        ("Glazuur", RecipeKind::Topping),
        ("Soaker", RecipeKind::Soaker),
        ("Broeiing", RecipeKind::Soaker),
        ("Weeking", RecipeKind::Soaker),
        ("Desemdeeg", RecipeKind::Dough),
        ("Sourdough starter", RecipeKind::Preferment),
        ("Sourdough", RecipeKind::Dough),
    ];
    for (title, kind) in titles {
        assert_eq!(
            section_kind(title, SectionHint::Other),
            Some(kind),
            "{title}"
        );
        assert_eq!(
            section_kind(title, SectionHint::Topping),
            Some(kind),
            "{title}: the title wins"
        );
    }
    let hints = [
        (SectionHint::Starter, Some(RecipeKind::Preferment)),
        (SectionHint::Dough, Some(RecipeKind::Dough)),
        (SectionHint::Filling, Some(RecipeKind::Filling)),
        (SectionHint::Topping, Some(RecipeKind::Topping)),
        (SectionHint::Other, None),
        (SectionHint::Note, None),
    ];
    for (hint, kind) in hints {
        assert_eq!(section_kind("Kaneelsuiker", hint), kind, "{hint:?}");
    }
}

#[test]
fn a_section_without_a_kind_is_a_dough_with_flour_and_else_a_filling() {
    let mut read = extract(vec![
        under("Eerste", "100", "500", "tarwebloem", Flour),
        under("Tweede", "100", "100", "suiker", Other),
    ]);
    read.sections = vec![
        section("Eerste", SectionHint::Other),
        section("Tweede", SectionHint::Other),
    ];
    let proposal = propose_recipes(&read, &pantry());
    assert_eq!(proposal.sections[0].kind, RecipeKind::Dough);
    assert_eq!(proposal.sections[1].kind, RecipeKind::Filling);
    assert_eq!(proposal.main, 0);
}

#[test]
fn without_flour_a_section_is_relative_to_its_line_printed_as_100() {
    let mut read = extract(vec![
        under("Vulling", "50", "60", "suiker", Other),
        under("Vulling", "100", "120", "boter", Other),
        under("Vulling", "5", "7", "kaneel", Other),
    ]);
    read.kind = None;
    read.sections = vec![section("Vulling", SectionHint::Filling)];
    let proposal = propose_recipes(&read, &pantry());
    assert_eq!(
        pcts(&proposal.main().draft),
        vec![Some(50_000), Some(100_000), Some(5_800)]
    );
    assert!(proposal.main().draft.warnings.is_empty());

    for line in &mut read.lines {
        line.pct = None;
    }
    let proposal = propose_recipes(&read, &pantry());
    assert_eq!(
        pcts(&proposal.main().draft),
        vec![Some(32_100), Some(64_200), Some(3_700)],
        "shares of the weight"
    );
}

#[test]
fn every_flour_section_ends_at_exactly_100() {
    let mut read = extract(vec![
        under("Desem", "33", "100", "tarwebloem", Flour),
        under("Desem", "33", "100", "volkoren roggemeel", Flour),
        under("Desem", "33", "100", "speltbloem", Flour),
        under("Deeg", "100", "700", "tarwebloem", Flour),
        uses(under("Deeg", "40", "280", "desem", Starter), "Desem"),
    ]);
    read.sections = vec![
        section("Desem", SectionHint::Starter),
        section("Deeg", SectionHint::Dough),
    ];
    let proposal = propose_recipes(&read, &pantry());
    for section in &proposal.sections {
        let flour: u32 = section
            .draft
            .lines
            .iter()
            .filter(|line| line.role == Flour)
            .filter_map(|line| line.pct.map(Pct::thousandths))
            .sum();
        assert_eq!(flour, 100_000, "{}", section.title);
    }
    assert_eq!(
        pcts(&proposal.main().draft),
        vec![Some(100_000), Some(40_000)]
    );
}

#[test]
fn references_are_found_by_title_by_name_and_by_above() {
    let mut read = extract(vec![
        under("Levain", "100", "100", "tarwebloem", Flour),
        under("Levain", "100", "100", "water", Water),
        under("Deeg", "100", "1000", "tarwebloem", Flour),
        uses(
            under("Deeg", "20", "200", "rijpe levain", Starter),
            "levain ",
        ),
        under("Vulling", "100", "100", "boter", Other),
        under("Topping", "100", "50", "suiker", Other),
        under("Topping", "100", "50", "Vulling (hierboven)", Other),
        under("Topping", "10", "10", "rest van de Vulling", Other),
    ]);
    read.sections = vec![
        section("Levain", SectionHint::Starter),
        section("Deeg", SectionHint::Dough),
        section("Vulling", SectionHint::Filling),
        section("Topping", SectionHint::Topping),
    ];
    let proposal = propose_recipes(&read, &pantry());
    let dough = &proposal.main().draft;
    assert_eq!(dough.lines[1].matched, Match::Section(0), "by refers_to");
    let topping = &proposal.sections[3].draft;
    assert_eq!(
        topping.lines[1].matched,
        Match::Section(2),
        "by \"hierboven\""
    );
    assert!(
        matches!(topping.lines[2].matched, Match::New { .. }),
        "a name that only mentions a section is an ingredient"
    );
    assert_eq!(proposal.sections[2].used_in, vec![3]);
    assert_eq!(proposal.sections[2].add_to_main, None);
    assert_eq!(proposal.sections[3].add_to_main, Some(true));
}

#[test]
fn a_reference_that_cannot_be_used_warns_and_stays_an_ingredient() {
    let mut read = extract(vec![
        under("Deeg", "100", "1000", "tarwebloem", Flour),
        uses(under("Deeg", "20", "200", "poolish", Starter), "Poolish"),
        under("Vulling", "100", "100", "boter", Other),
        uses(under("Vulling", "10", "10", "deeg", Other), "Deeg"),
        uses(under("Vulling", "10", "10", "vulling", Other), "Vulling"),
        uses(under("Vulling", "10", "10", "glazuur", Other), "Glazuur"),
        under("Glazuur", "100", "100", "poedersuiker", Other),
        uses(under("Glazuur", "10", "10", "vulling", Other), "Vulling"),
    ]);
    read.sections = vec![
        section("Deeg", SectionHint::Dough),
        section("Vulling", SectionHint::Filling),
        section("Glazuur", SectionHint::Topping),
    ];
    let proposal = propose_recipes(&read, &pantry());
    let unresolved = |line: &recipes::import::ProposedLine, to: &str| {
        assert!(
            !matches!(line.matched, Match::Section(_)),
            "{line:?} should stay an ingredient"
        );
        assert!(
            line.warnings
                .contains(&LineWarning::UnresolvedReference { to: to.to_owned() }),
            "{line:?}"
        );
    };
    unresolved(&proposal.main().draft.lines[1], "Poolish");
    let filling = &proposal.sections[1].draft;
    unresolved(&filling.lines[1], "Deeg");
    unresolved(&filling.lines[2], "Vulling");
    assert_eq!(filling.lines[3].matched, Match::Section(2));
    unresolved(&proposal.sections[2].draft.lines[1], "Vulling");
    assert_eq!(proposal.sections[1].add_to_main, Some(true));
    assert_eq!(proposal.sections[2].add_to_main, None);
}

#[test]
fn the_main_recipe_is_the_first_dough_and_a_second_dough_is_not_added() {
    let mut read = extract(vec![
        under("Vulling", "100", "100", "boter", Other),
        under("Wit deeg", "100", "500", "tarwebloem", Flour),
        under("Bruin deeg", "100", "500", "volkoren roggemeel", Flour),
    ]);
    read.sections = vec![
        section("Vulling", SectionHint::Filling),
        section("Wit deeg", SectionHint::Dough),
        section("Bruin deeg", SectionHint::Dough),
    ];
    let proposal = propose_recipes(&read, &pantry());
    assert_eq!(proposal.main, 1);
    assert_eq!(proposal.sections[0].add_to_main, Some(true));
    assert_eq!(proposal.sections[2].add_to_main, Some(false));
    let main = &proposal.main().draft;
    assert_eq!(main.lines.len(), 3);
    assert_eq!(main.lines[1].matched, Match::Section(0));
    assert_eq!(main.lines[2].matched, Match::Section(2));
    assert_eq!(pcts(main), vec![Some(100_000), Some(20_000), Some(100_000)]);
}

#[test]
fn without_sections_the_proposal_is_the_one_recipe_as_before() {
    let read = tarwedesem();
    let proposal = propose_recipes(&read, &pantry());
    assert_eq!(proposal.sections.len(), 1);
    assert_eq!(proposal.main, 0);
    let main = proposal.main();
    assert_eq!(main.title, "Tarwedesem");
    assert_eq!(main.kind, RecipeKind::Dough);
    assert_eq!(main.add_to_main, None);
    assert_eq!(main.draft, propose(&read, &pantry()));

    let mut levain = read.clone();
    levain.kind = Some(RecipeKind::Preferment);
    assert_eq!(
        propose_recipes(&levain, &pantry()).main().kind,
        RecipeKind::Preferment
    );
    levain.kind = None;
    assert_eq!(
        propose_recipes(&levain, &pantry()).main().kind,
        RecipeKind::Dough
    );

    let empty = propose_recipes(&extract(Vec::new()), &pantry());
    assert_eq!(empty.sections.len(), 1);
    assert!(empty.main().draft.lines.is_empty());
}

#[test]
fn a_section_without_grams_is_linked_without_a_percentage() {
    let mut read = extract(vec![
        under("Deeg", "100", "500", "tarwebloem", Flour),
        under("Vulling", "100", "100", "boter", Other),
    ]);
    read.lines.push({
        let mut spoon = line("1", Unit::El, "kaneel", Other);
        spoon.section = Some("Vulling".to_owned());
        spoon
    });
    read.sections = vec![
        section("Deeg", SectionHint::Dough),
        section("Vulling", SectionHint::Filling),
    ];
    let proposal = propose_recipes(&read, &pantry());
    let link = &proposal.main().draft.lines[1];
    assert_eq!(link.matched, Match::Section(1));
    assert_eq!(link.grams_x1000, None);
    assert_eq!(link.pct, None);
    assert!(link.warnings.contains(&LineWarning::NoPct));
}

#[test]
fn a_heading_left_out_of_the_sections_is_a_section_too() {
    let mut read = kaneelbroodjes();
    read.sections.retain(|section| section.title != "DESEM");
    let proposal = propose_recipes(&read, &pantry());
    let titles: Vec<&str> = proposal.sections.iter().map(|s| s.title.as_str()).collect();
    assert_eq!(titles, ["DEEG", "KANEELSUIKER", "KANEELBOTER", "DESEM"]);
    assert_eq!(proposal.sections[3].kind, RecipeKind::Preferment);
    assert_eq!(proposal.main().draft.lines[6].matched, Match::Section(3));
}

#[test]
fn a_heading_titled_as_a_note_stays_out_of_the_recipes() {
    let mut read = kaneelbroodjes();
    for section in &mut read.sections {
        section.hint = SectionHint::Other;
    }
    read.sections[4].text = None;
    let mut tin = line("50", Unit::G, "zachte boter (voor de vorm)", Other);
    tin.section = Some("EXTRA".to_owned());
    read.lines.push(tin);
    let mut gear = line("1", Unit::Pcs, "bakvorm", Other);
    gear.section = Some("Equipment".to_owned());
    read.lines.push(gear);
    let proposal = propose_recipes(&read, &pantry());
    let titles: Vec<&str> = proposal.sections.iter().map(|s| s.title.as_str()).collect();
    assert_eq!(titles, ["DESEM", "DEEG", "KANEELSUIKER", "KANEELBOTER"]);
    let notes = proposal.main().draft.notes.clone().unwrap();
    assert!(
        notes.contains("Extra\n50 g zachte boter (voor de vorm)"),
        "{notes}"
    );
    assert!(notes.contains("Equipment\n1 st bakvorm"), "{notes}");
}

#[test]
fn an_unused_starter_section_is_not_added_beside_a_starter_line() {
    let mut read = extract(vec![
        under("Levain", "100", "100", "tarwebloem", Flour),
        under("Levain", "100", "100", "water", Water),
        under("Deeg", "100", "1000", "tarwebloem", Flour),
        under("Deeg", "20", "200", "rijpe desem", Starter),
    ]);
    read.sections = vec![
        section("Levain", SectionHint::Starter),
        section("Deeg", SectionHint::Dough),
    ];
    let proposal = propose_recipes(&read, &pantry());
    assert_eq!(proposal.sections[0].add_to_main, Some(false));
}

#[test]
fn one_heading_keeps_the_kind_read_for_the_recipe() {
    let mut read = extract(vec![
        under("Desem", "100", "500", "tarwebloem", Flour),
        under("Desem", "70", "350", "water", Water),
    ]);
    read.kind = Some(RecipeKind::Dough);
    assert_eq!(
        propose_recipes(&read, &pantry()).main().kind,
        RecipeKind::Dough
    );
    read.kind = None;
    assert_eq!(
        propose_recipes(&read, &pantry()).main().kind,
        RecipeKind::Preferment
    );
}

#[test]
fn a_reference_to_the_main_recipe_is_not_taken_for_a_similar_title() {
    let mut read = extract(vec![
        under("Dough", "100", "500", "tarwebloem", Flour),
        under("Rye dough", "100", "500", "volkoren roggemeel", Flour),
        under("Filling", "100", "100", "boter", Other),
        uses(under("Filling", "10", "10", "dough", Other), "Dough"),
        under("Filling", "10", "10", "desem (hierboven)", Other),
    ]);
    read.sections = vec![
        section("Dough", SectionHint::Dough),
        section("Rye dough", SectionHint::Dough),
        section("Filling", SectionHint::Filling),
    ];
    let proposal = propose_recipes(&read, &pantry());
    let filling = &proposal.sections[2].draft;
    assert!(!matches!(filling.lines[1].matched, Match::Section(_)));
    assert!(
        filling.lines[1]
            .warnings
            .contains(&LineWarning::UnresolvedReference {
                to: "Dough".to_owned()
            })
    );
    assert!(
        filling.lines[2]
            .warnings
            .contains(&LineWarning::UnresolvedReference {
                to: "desem (hierboven)".to_owned()
            }),
        "an \"above\" that fits no section says so"
    );
}

#[test]
fn a_dough_without_flour_of_its_own_is_relative_to_its_starter_flour() {
    let mut read = extract(vec![
        under("Desem", "100", "100", "tarwebloem", Flour),
        under("Desem", "100", "100", "water", Water),
        uses(
            under("Deeg", "200", "200", "desem (hierboven)", Starter),
            "Desem",
        ),
        under("Deeg", "50", "50", "water", Water),
    ]);
    let mut salt = line("2", Unit::Pct, "zout", Other);
    salt.section = Some("Deeg".to_owned());
    read.lines.push(salt);
    read.sections = vec![
        section("Desem", SectionHint::Starter),
        section("Deeg", SectionHint::Dough),
    ];
    let proposal = propose_recipes(&read, &pantry());
    assert_eq!(
        pcts(&proposal.main().draft),
        vec![Some(200_000), Some(50_000), Some(2_000)],
        "the 100 g of flour in the starter is the base"
    );
}
