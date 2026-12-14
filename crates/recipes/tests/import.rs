#![forbid(unsafe_code)]

use std::collections::BTreeSet;

use domain::IngredientId;
use proptest::prelude::*;
use recipes::import::{
    DraftProposal, Extract, ExtractLine, HYDRATION_TOLERANCE, LineWarning, Match, Proposal,
    Section, SectionHint, StarterProposal, Unit, Warning, propose, propose_recipes, section_kind,
    starter_name, weight_as_read, weight_differs,
};
use recipes::{
    Formula, Ingredient, IngredientRef, IngredientRole, Line, Part, Pct, RecipeKind, Share, flour,
};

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
        starter_flour: None,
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

/// ADR 0053, "Rounding": 12 g of yeast on 5 kg of flour is 0.24%. At 0.2% it would weigh
/// 10 g.
fn large_batch(yeast: ExtractLine) -> Extract {
    extract(vec![
        line("5", Unit::Kg, "tarwebloem", Flour),
        line("3400", Unit::G, "water", Water),
        line("100", Unit::G, "zout", Other),
        yeast,
    ])
}

#[test]
fn a_small_line_in_a_large_batch_keeps_its_grams() {
    let proposal = propose(&large_batch(line("12", Unit::G, "gist", Other)), &pantry());
    assert_eq!(
        pcts(&proposal),
        vec![Some(100_000), Some(68_000), Some(2_000), Some(240)]
    );
    let read: Vec<(Option<u64>, Pct)> = proposal
        .lines
        .iter()
        .map(|line| (line.grams_x1000, line.pct.unwrap()))
        .collect();
    let weight = weight_as_read(&read).unwrap();
    assert_eq!(weight, 8_512);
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
    let back: Vec<u64> = formula
        .scale(u64::from(weight))
        .unwrap()
        .iter()
        .map(|s| s.grams)
        .collect();
    assert_eq!(back, vec![5_000, 3_400, 100, 12]);
}

#[test]
fn a_small_percentage_is_kept_to_two_decimals_and_still_compared_with_the_grams() {
    let printed = |pct: &str, grams: Option<&str>| {
        let mut yeast = match grams {
            Some(grams) => line(grams, Unit::G, "gist", Other),
            None => line("1", Unit::Tl, "gist", Other),
        };
        yeast.pct = Some(pct.to_owned());
        propose(&large_batch(yeast), &pantry()).lines.remove(3)
    };
    // A printed 0.2% next to 12 g: the grams decide, and less than 1% apart is no warning.
    let rounded_on_paper = printed("0,2", Some("12"));
    assert_eq!(rounded_on_paper.pct, Some(pct(240)));
    assert!(
        !rounded_on_paper
            .warnings
            .iter()
            .any(|w| matches!(w, LineWarning::PctDiffers { .. }))
    );
    let differs = printed("2", Some("12"));
    assert_eq!(differs.pct, Some(pct(240)));
    assert!(differs.warnings.contains(&LineWarning::PctDiffers {
        read: pct(2_000),
        computed: pct(240)
    }));
    for (read, stored) in [
        ("0,24", 240),
        ("0,245", 250),
        ("0,004", 10),
        ("0,995", 1_000),
        ("1,04", 1_000),
        ("1,05", 1_100),
    ] {
        assert_eq!(printed(read, None).pct, Some(pct(stored)), "{read}");
    }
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
        for line in &proposal.lines {
            let Some(pct) = line.pct.filter(|p| p.thousandths() <= 1_000_000) else { continue };
            // ADR 0053, "Rounding": only a line that is not flour keeps 0.01% below 1%.
            let small = line.role != Flour && pct.thousandths() < 1_000;
            let step = if small { 10 } else { 100 };
            prop_assert_eq!(pct.thousandths() % step, 0, "{:?}", pct);
            prop_assert_eq!(pct, flour::step_for(Share { pct, flour: line.role == Flour }));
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

fn imported_ingredient(read: &str, pantry: &[Ingredient]) -> recipes::import::ProposedLine {
    propose(&extract(vec![line("100", Unit::G, read, Other)]), pantry)
        .lines
        .remove(0)
}

#[test]
fn f20_search_finds_partial_words_in_the_name_label_and_translations() {
    let mut paste = ingredient(7, "Crème Pâtissière 50/50", Other, None);
    paste.label_name = "Amandelspijs".to_owned();
    let terms = recipes::import::ingredient_search_terms(&paste);
    for query in ["creme patiss", "50/50", "amandelsp", "almond past"] {
        assert!(
            query.split_whitespace().all(|word| terms.contains(word)),
            "{terms}"
        );
    }
    assert!(!terms.contains("flour"));
    assert!(!terms.contains("marzipan"));
    for (stored, query) in [
        ("Organic raisins", "rozijn"),
        ("Almond paste", "amandelspijs"),
        ("Almond paste 50/50", "amandelspijs"),
        ("Brand instant dry yeast 5g", "instantgist"),
        ("Rice flour", "rijstmeel"),
        ("Maize flour", "maismeel"),
        ("Rice milk", "rijstmelk"),
        ("Tarwemeel", "wholewheat"),
        ("Whole rye flour", "roggevolkorenmeel"),
        ("Instantgist", "instant yeast"),
        ("Volkoren roggemeel", "whole rye flour"),
        ("Wheat flour", "tarwebloem"),
        ("Roggedesem", "rye starter"),
    ] {
        let terms = recipes::import::ingredient_search_terms(&ingredient(1, stored, Other, None));
        assert!(
            query.split_whitespace().all(|word| terms.contains(word)),
            "{stored} → {query}: {terms}"
        );
    }
}

#[test]
fn f20_rice_milk_does_not_match_plain_rice() {
    let rice = ingredient(1, "Rice", Other, None);
    let milk = ingredient(2, "Rice milk", Other, None);
    let proposed = imported_ingredient("rijstmelk", &[rice, milk]);
    assert_eq!(proposed.matched, Match::Existing(IngredientId::new(2)));
    assert_eq!(proposed.warnings, [similar("Rice milk")]);
    let mut second = ingredient(3, "Rice milk 2%", Other, None);
    second.label_name = "Rijstmelk".to_owned();
    let proposed = imported_ingredient(
        "Rijstmelk",
        &[ingredient(2, "Rice milk", Other, None), second],
    );
    assert_eq!(proposed.warnings, [LineWarning::AmbiguousMatch]);
}

#[test]
fn f20_qualified_phrases_keep_their_ingredient_identity() {
    let mut sugar = ingredient(1, "Van Gilse", Other, None);
    sugar.label_name = "witte kristalsuiker".to_owned();
    let proposed = imported_ingredient("witte fijne kristalsuiker", &[sugar]);
    assert_eq!(proposed.warnings, [LineWarning::NoMatch]);

    let mut milk = ingredient(2, "Full fat milk 3.5%", Other, None);
    milk.label_name = "Volle melk".to_owned();
    let proposed = imported_ingredient("Volle melk", &[milk]);
    assert_eq!(proposed.matched, Match::Existing(IngredientId::new(2)));
    assert_eq!(proposed.warnings, [similar("Full fat milk 3.5%")]);
}

#[test]
fn f20_inverted_names_with_a_comma_get_a_suggestion() {
    for (read, stored) in [("Olive oil", "Oil, olive"), ("Rye flour", "Flour, rye")] {
        let proposed = imported_ingredient(read, &[ingredient(7, stored, Other, None)]);
        assert_eq!(
            proposed.matched,
            Match::Existing(IngredientId::new(7)),
            "{stored}"
        );
        assert_eq!(proposed.warnings, [similar(stored)]);
    }
}

#[test]
fn f20_a_typo_in_a_recognized_name_still_gets_a_suggestion() {
    for (read, stored) in [
        ("Cinamon", "Cinnamon"),
        ("Cinnamon", "Cinamon"),
        ("Almond paset", "Almond paste"),
    ] {
        let proposed = imported_ingredient(read, &[ingredient(7, stored, Other, None)]);
        assert_eq!(
            proposed.matched,
            Match::Existing(IngredientId::new(7)),
            "{read}"
        );
        assert_eq!(proposed.warnings, [similar(stored)]);
    }
}

#[test]
fn f20_a_qualified_ingredient_with_the_same_label_is_also_a_candidate() {
    let mut paste = ingredient(1, "Banket 60/40", Other, None);
    paste.label_name = "Amandelspijs".to_owned();
    for name in ["Amandelspijs 50/50", "Almond paste 50/50"] {
        let mut other = ingredient(2, name, Other, None);
        other.label_name = paste.label_name.clone();
        let proposed = imported_ingredient("Almond paste", &[paste.clone(), other]);
        assert_eq!(proposed.warnings, [LineWarning::AmbiguousMatch], "{name}");
    }
}

#[test]
fn f20_bakery_ingredients_match_in_both_languages_with_a_warning() {
    for (english, dutch) in [
        ("Raisins", "Rozijnen"),
        ("Currants", "Krenten"),
        ("Almond paste", "Amandelspijs"),
        ("Marzipan", "Marsepein"),
        ("Almond flour", "Amandelmeel"),
        ("Almonds", "Amandelen"),
        ("Hazelnuts", "Hazelnoten"),
        ("Walnuts", "Walnoten"),
        ("Pecans", "Pecannoten"),
        ("Sesame seeds", "Sesamzaad"),
        ("Sunflower seeds", "Zonnebloempitten"),
        ("Pumpkin seeds", "Pompoenpitten"),
        ("Flaxseed", "Lijnzaad"),
        ("Poppy seeds", "Maanzaad"),
        ("Candied peel", "Gekonfijte schil"),
        ("Candied orange peel", "Gekonfijte sinaasappelschil"),
        ("Candied citron peel", "Sukade"),
        ("Cinnamon", "Kaneel"),
        ("Cardamom", "Kardemom"),
        ("Nutmeg", "Nootmuskaat"),
        ("Eggs", "Eieren"),
        ("Egg yolk", "Eidooier"),
        ("Butter", "Roomboter"),
        ("Unsalted butter", "Ongezouten roomboter"),
        ("Milk", "Melk"),
        ("Whole milk", "Volle melk"),
        ("Full-fat milk", "Volle melk"),
        ("Milk chocolate", "Melkchocolade"),
        ("Chocolate milk", "Chocolademelk"),
        ("Buttermilk", "Karnemelk"),
        ("Oat milk", "Havermelk"),
        ("Sugar", "Suiker"),
        ("Icing sugar", "Poedersuiker"),
        ("Caster sugar", "Fijne kristalsuiker"),
        ("Organic caster sugar", "Biologische fijne kristalsuiker"),
        ("Organic raisins", "Biologische rozíjnen"),
        ("ALMOND PASTE", "Àmandelspijs"),
        ("Fresh yeast", "Verse gist"),
        ("Instant dry yeast", "Instantgist"),
        ("Active dry yeast", "Actieve droge gist"),
    ] {
        for (read, stored) in [(english, dutch), (dutch, english)] {
            let pantry = [ingredient(7, stored, Other, None)];
            let proposed = imported_ingredient(read, &pantry);
            assert_eq!(
                proposed.matched,
                Match::Existing(pantry[0].id),
                "{read} → {stored}"
            );
            assert_eq!(proposed.warnings, [similar(stored)], "{read} → {stored}");
        }
    }
}

#[test]
fn f20_ingredient_variants_do_not_match_by_a_shared_word() {
    for (left, right) in [
        ("Almond", "Almond paste"),
        ("Amandelen", "Almond flour"),
        ("Almond paste", "Marsepein"),
        ("Amandelspijs", "Almond flour"),
        ("Nuts", "Hazelnuts"),
        ("Walnuts", "Hazelnoten"),
        ("Seeds", "Sesame seeds"),
        ("Egg", "Egg yolk"),
        ("Egg white", "White egg"),
        ("Egg white", "Organic white egg"),
        ("Egg whites", "White eggs"),
        ("Whole milk", "Magere melk"),
        ("Milk", "Milk powder"),
        ("Melk 2%", "Almond milk 2%"),
        ("Milk 2%", "Almond milk 2%"),
        ("Butter 82%", "Peanut butter 82%"),
        ("Oil", "Virgin olive oil"),
        ("Milk chocolate", "Chocolate milk"),
        ("Milk chocolate 70%", "Chocolate milk 70%"),
        ("Dutch milk chocolate", "Dutch chocolate milk"),
        ("Melk chocolade", "Chocolade melk"),
        ("Melk", "Almond milk"),
        ("Milk", "Havermelk"),
        ("Oat milk", "Amandelmelk"),
        ("Caster sugar", "Kristalsuiker"),
        ("Biologische fijne kristalsuiker", "Granulated sugar"),
        ("Yeast", "Fresh yeast"),
        ("Instant dry yeast", "Dry yeast"),
        ("Active dry yeast", "Instantgist"),
        ("Salted butter", "Ongezouten boter"),
        ("Candied lemon peel", "Gekonfijte sinaasappelschil"),
    ] {
        for (read, stored) in [(left, right), (right, left)] {
            let proposed = imported_ingredient(read, &[ingredient(7, stored, Other, None)]);
            assert!(
                matches!(proposed.matched, Match::New { .. }),
                "{read} → {stored}"
            );
            assert_eq!(
                proposed.warnings,
                [LineWarning::NoMatch],
                "{read} → {stored}"
            );
        }
    }
}

#[test]
fn f20_label_names_are_reviewed_and_never_outrank_the_stored_name() {
    let mut paste = ingredient(1, "Banket 50/50", Other, None);
    paste.label_name = "Amandelspijs".to_owned();
    for read in ["Amandelspijs", "almond paste"] {
        let proposed = imported_ingredient(read, std::slice::from_ref(&paste));
        assert_eq!(proposed.matched, Match::Existing(paste.id));
        assert_eq!(proposed.warnings, [similar("Banket 50/50")]);
    }
    let mut other = ingredient(2, "Banket speciaal", Other, None);
    other.label_name = "Amandelspijs".to_owned();
    let mut pantry = vec![paste, other];
    let ambiguous = imported_ingredient("almond paste", &pantry);
    assert!(matches!(ambiguous.matched, Match::New { .. }));
    assert_eq!(ambiguous.warnings, [LineWarning::AmbiguousMatch]);
    pantry.push(ingredient(3, "Almond paste", Other, None));
    let translated = imported_ingredient("Amandelspijs", &pantry[1..]);
    assert!(matches!(translated.matched, Match::New { .. }));
    assert_eq!(translated.warnings, [LineWarning::AmbiguousMatch]);
    for read in ["almond paste", "paste almond"] {
        let proposed = imported_ingredient(read, &pantry);
        assert_eq!(proposed.matched, Match::Existing(pantry[2].id));
        assert!(proposed.warnings.is_empty());
    }
    let mut same = ingredient(4, "Rozijnen", Other, None);
    same.label_name = "Raisins".to_owned();
    let proposed = imported_ingredient("raisins", &[same]);
    assert_eq!(proposed.matched, Match::Existing(IngredientId::new(4)));
    assert_eq!(proposed.warnings, [similar("Rozijnen")]);
}

#[test]
fn f20_label_names_cannot_override_the_grain_wholegrain_or_starter() {
    for (stored, label, role) in [
        ("Roggebloem", "Tarwebloem", Flour),
        ("Volkoren tarwemeel", "Tarwebloem", Flour),
        ("Tarwe volkoren", "Tarwe", Flour),
        ("Wheat T65", "Volkoren tarwemeel", Flour),
        ("Whole wheat", "Wheat", Flour),
        ("Almond milk 2%", "Milk", Other),
        ("Almond flour 50/50", "Almond paste", Other),
        ("Chocolate milk 2%", "Milk chocolate", Other),
        ("Amandelmelk", "Melk", Other),
        ("Olive oil 80%", "Sunflower oil", Other),
        ("Roggedesem", "Roggebloem", Starter),
    ] {
        let mut item = ingredient(7, stored, role, None);
        item.label_name = label.to_owned();
        let proposed = imported_ingredient(label, &[item]);
        assert!(
            matches!(proposed.matched, Match::New { .. }),
            "{stored} → {label}"
        );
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

/// A line under `section` in grams, nothing printed next to it.
fn part(section: &str, grams: &str, name: &str, role: IngredientRole) -> ExtractLine {
    let mut read = line(grams, Unit::G, name, role);
    read.section = Some(section.to_owned());
    read
}

/// A page with a "Levain" of `levain` lines and a dough of 1000 g flour, 700 g water and
/// 220 g "levain", which is the levain section by its name.
fn with_levain(levain: Vec<ExtractLine>) -> Extract {
    let mut lines = levain;
    lines.extend([
        part("Deeg", "1000", "tarwebloem", Flour),
        part("Deeg", "700", "water", Water),
        part("Deeg", "220", "levain", Starter),
        part("Deeg", "20", "zout", Other),
    ]);
    extract(lines)
}

fn levain_of(lines: &[(&str, &str, IngredientRole)]) -> Extract {
    with_levain(
        lines
            .iter()
            .map(|(grams, name, role)| part("Levain", grams, name, *role))
            .collect(),
    )
}

/// The starter the "Levain" section stands for, and the dough's line that uses it.
fn starter_of(proposal: &Proposal) -> (&StarterProposal, &recipes::import::ProposedLine) {
    let dough = &proposal.main().draft;
    let line = dough
        .lines
        .iter()
        .find(|line| matches!(line.matched, Match::Section(_)))
        .expect("a line that uses the levain");
    (proposal.starter_for(line).expect("a starter"), line)
}

#[test]
fn a_liquid_wheat_levain_section_becomes_one_starter_line() {
    let read = levain_of(&[("100", "tarwebloem", Flour), ("100", "water", Water)]);
    let proposal = propose_recipes(&read, &[]);
    let (starter, used) = starter_of(&proposal);
    assert_eq!(starter.grain, Some("wheat"));
    assert!(!starter.wholegrain && !starter.seed && starter.default);
    assert_eq!(starter.hydration, pct(100_000));
    assert_eq!(starter.existing, None);
    assert_eq!(starter.name, "Liquid levain");

    let line = starter.line(used);
    assert_eq!(
        line.matched,
        Match::New {
            name: "Liquid levain".to_owned()
        }
    );
    assert_eq!(line.role, Starter);
    assert_eq!(line.hydration, Some(pct(100_000)));
    assert_eq!(line.grams_x1000, Some(220_000));
    assert_eq!(line.pct, Some(pct(22_000)));
    assert_eq!(line.text, used.text);

    let dough = &proposal.main().draft;
    assert_eq!(
        pcts(dough),
        vec![Some(100_000), Some(70_000), Some(22_000), Some(2_000)]
    );
    assert_eq!(
        grams(dough),
        vec![Some(1_000_000), Some(700_000), Some(220_000), Some(20_000)]
    );
    // An ordinary line has no section to stand for.
    assert_eq!(proposal.starter_for(&dough.lines[0]), None);
    assert_eq!(proposal.starter_for(&line), None);
}

#[test]
fn a_stiff_levain_section_is_a_stiff_starter() {
    let read = levain_of(&[("100", "tarwebloem", Flour), ("50", "water", Water)]);
    let proposal = propose_recipes(&read, &[]);
    let (starter, used) = starter_of(&proposal);
    assert_eq!(starter.hydration, pct(50_000));
    assert_eq!(starter.name, "Stiff levain");
    assert_eq!(starter.line(used).hydration, Some(pct(50_000)));
}

#[test]
fn the_grain_comes_from_the_flour_of_the_section() {
    for (flour, water, grain, whole, name) in [
        ("roggebloem", "100", "rye", false, "Rye starter"),
        ("roggemeel", "100", "rye", true, "Wholemeal rye starter"),
        (
            "Rye Wholemeal Flour",
            "100",
            "rye",
            true,
            "Wholemeal rye starter",
        ),
        ("speltbloem", "60", "spelt", false, "Spelt stiff starter"),
        ("speltbloem", "80", "spelt", false, "Spelt starter 80%"),
        (
            "volkoren tarwemeel",
            "50",
            "wheat",
            true,
            "Whole wheat stiff starter",
        ),
        ("bloem", "100", "wheat", false, "Liquid levain"),
        ("bread flour", "72,5", "wheat", false, "Levain 72.5%"),
    ] {
        let read = levain_of(&[("100", flour, Flour), (water, "water", Water)]);
        let proposal = propose_recipes(&read, &[]);
        let (starter, _) = starter_of(&proposal);
        assert_eq!(starter.grain, Some(grain), "{flour}");
        assert_eq!(starter.wholegrain, whole, "{flour}");
        assert_eq!(starter.name, name, "{flour}");
    }
}

#[test]
fn mixed_flour_takes_the_grain_with_the_most_weight() {
    let of = |lines: &[(&str, &str, IngredientRole)]| {
        let proposal = propose_recipes(&levain_of(lines), &[]);
        let (starter, _) = starter_of(&proposal);
        (starter.grain, starter.wholegrain, starter.hydration)
    };
    let water = ("100", "water", Water);
    assert_eq!(
        of(&[
            ("30", "roggemeel", Flour),
            ("70", "tarwebloem", Flour),
            water
        ]),
        (Some("wheat"), false, pct(100_000))
    );
    assert_eq!(
        of(&[
            ("70", "roggemeel", Flour),
            ("30", "tarwebloem", Flour),
            water
        ]),
        (Some("rye"), true, pct(100_000))
    );
    // A tie: the first listed, and exactly half wholegrain is not wholegrain.
    assert_eq!(
        of(&[
            ("50", "roggemeel", Flour),
            ("50", "tarwebloem", Flour),
            water
        ]),
        (Some("rye"), false, pct(100_000))
    );
    assert_eq!(
        of(&[
            ("50", "tarwebloem", Flour),
            ("50", "roggemeel", Flour),
            water
        ]),
        (Some("wheat"), false, pct(100_000))
    );
    assert_eq!(
        of(&[
            ("49", "tarwebloem", Flour),
            ("51", "tarwemeel", Flour),
            water
        ]),
        (Some("wheat"), true, pct(100_000))
    );
    // Two grains in one name, or a word that only looks like a grain: not clear.
    assert_eq!(
        of(&[("100", "tarwe-roggebloem", Flour), water]),
        (None, false, pct(100_000))
    );
    assert_eq!(of(&[("100", "rey flour", Flour), water]).0, None);
}

#[test]
fn flour_without_a_grain_word_takes_the_grain_of_its_ingredient() {
    let pantry = vec![
        ingredient(1, "Bloem", Flour, None),
        ingredient(2, "Meel", Flour, None),
        ingredient(3, "Roggebloem", Flour, None),
    ];
    let of = |flour: &str, pantry: &[Ingredient]| {
        let read = levain_of(&[("100", flour, Flour), ("100", "water", Water)]);
        let proposal = propose_recipes(&read, pantry);
        let (starter, _) = starter_of(&proposal);
        (starter.grain, starter.wholegrain)
    };
    assert_eq!(of("bloem", &pantry), (Some("wheat"), false));
    assert_eq!(of("meel", &pantry), (Some("wheat"), true));
    assert_eq!(of("roggebloem", &pantry), (Some("rye"), false));
    // "Flour T65" is the bakery's name for its spelt.
    let renamed = vec![ingredient(1, "Spelt flour T65", Flour, None)];
    let read = levain_of(&[("100", "flour", Flour), ("100", "water", Water)]);
    let mut proposal = propose_recipes(&read, &renamed);
    assert_eq!(starter_of(&proposal).0.grain, Some("wheat"));
    // Chosen by the same words: its grain counts.
    let renamed = vec![ingredient(1, "Volkoren speltmeel", Flour, None)];
    let read = levain_of(&[
        ("100", "volkoren speltmeel", Flour),
        ("100", "water", Water),
    ]);
    proposal = propose_recipes(&read, &renamed);
    assert_eq!(starter_of(&proposal).0.grain, Some("spelt"));
    assert!(starter_of(&proposal).0.wholegrain);
}

fn starters() -> Vec<Ingredient> {
    vec![
        ingredient(1, "Tarwebloem", Flour, None),
        ingredient(2, "Water", Water, None),
        ingredient(6, "Liquid levain", Starter, Some(100_000)),
        ingredient(7, "Whole wheat stiff starter", Starter, Some(50_000)),
        ingredient(8, "Roggedesem", Starter, Some(100_000)),
        ingredient(9, "Stiff rye starter", Starter, Some(50_000)),
    ]
}

#[test]
fn an_existing_starter_of_the_same_grain_and_hydration_is_chosen() {
    assert_eq!(HYDRATION_TOLERANCE, 5_000);
    let existing = |flour: &str, water: &str| {
        let read = levain_of(&[("100", flour, Flour), (water, "water", Water)]);
        let proposal = propose_recipes(&read, &starters());
        let (starter, used) = starter_of(&proposal);
        let line = starter.line(used);
        if let Some((id, stored)) = starter.existing {
            assert_eq!(line.matched, Match::Existing(id));
            assert_eq!(line.hydration, Some(stored));
        }
        (
            starter.existing.map(|(id, _)| id.get()),
            starter.name.clone(),
        )
    };
    assert_eq!(existing("tarwebloem", "100").0, Some(6));
    assert_eq!(existing("tarwebloem", "95").0, Some(6));
    assert_eq!(existing("tarwebloem", "105").0, Some(6));
    assert_eq!(existing("tarwebloem", "94,9").0, None);
    assert_eq!(existing("tarwebloem", "105,1").0, None);
    assert_eq!(existing("volkoren tarwemeel", "54").0, Some(7));
    assert_eq!(existing("roggebloem", "100").0, Some(8));
    assert_eq!(existing("roggebloem", "52").0, Some(9));
    // A name that is taken by a starter that does not fit gets its hydration.
    assert_eq!(
        existing("volkoren tarwemeel", "56"),
        (None, "Whole wheat stiff starter 56%".to_owned())
    );
    assert_eq!(
        existing("tarwebloem", "108"),
        (None, "Liquid levain 108%".to_owned())
    );
}

#[test]
fn the_closest_hydration_wins_and_the_first_on_a_tie() {
    let pantry = vec![
        ingredient(1, "Levain A", Starter, Some(98_000)),
        ingredient(2, "Levain B", Starter, Some(103_000)),
        ingredient(3, "Levain C", Starter, Some(104_000)),
        ingredient(4, "Levain without hydration", Starter, None),
        ingredient(5, "Levainbloem", Flour, None),
    ];
    let existing = |water: &str| {
        let read = levain_of(&[("100", "tarwebloem", Flour), (water, "water", Water)]);
        let proposal = propose_recipes(&read, &pantry);
        starter_of(&proposal).0.existing.map(|(id, _)| id.get())
    };
    assert_eq!(existing("102"), Some(2));
    assert_eq!(existing("99"), Some(1));
    assert_eq!(existing("100,5"), Some(1));
    assert_eq!(existing("104"), Some(3));
}

#[test]
fn a_starter_of_another_grain_is_never_chosen() {
    let rye_only = vec![ingredient(8, "Roggedesem", Starter, Some(100_000))];
    let read = levain_of(&[("100", "tarwebloem", Flour), ("100", "water", Water)]);
    let proposal = propose_recipes(&read, &rye_only);
    assert_eq!(starter_of(&proposal).0.existing, None);

    // Sifted and wholegrain are different starters too.
    let whole = vec![ingredient(7, "Whole wheat starter", Starter, Some(100_000))];
    let proposal = propose_recipes(&read, &whole);
    assert_eq!(starter_of(&proposal).0.existing, None);

    // A grain that is not clear fits nothing, not even a plain starter.
    let plain = vec![ingredient(6, "Levain", Starter, Some(100_000))];
    let read = levain_of(&[("100", "rey flour", Flour), ("100", "water", Water)]);
    let proposal = propose_recipes(&read, &plain);
    assert_eq!(starter_of(&proposal).0.existing, None);
}

#[test]
fn the_starter_a_section_is_fed_with_counts_for_neither_grain_nor_hydration() {
    let read = levain_of(&[
        ("100", "tarwebloem", Flour),
        ("100", "water", Water),
        ("50", "roggedesem", Starter),
    ]);
    let proposal = propose_recipes(&read, &[]);
    let (starter, _) = starter_of(&proposal);
    assert!(starter.seed);
    assert_eq!(starter.grain, Some("wheat"));
    assert_eq!(starter.hydration, pct(100_000));
    // The section keeps its lines and its whole weight, for when it is its own recipe.
    assert_eq!(proposal.sections[0].draft.lines.len(), 3);
    assert_eq!(proposal.sections[0].draft.dough_grams_x1000, Some(250_000));
}

#[test]
fn a_preferment_with_anything_else_stays_its_own_recipe() {
    let none = |title: &str, lines: &[(&str, &str, IngredientRole)]| {
        let mut read: Vec<ExtractLine> = lines
            .iter()
            .map(|(grams, name, role)| part(title, grams, name, *role))
            .collect();
        read.push(part("Deeg", "1000", "tarwebloem", Flour));
        let proposal = propose_recipes(&extract(read), &pantry());
        assert_eq!(proposal.sections[0].kind, RecipeKind::Preferment, "{title}");
        proposal.sections[0].starter.clone()
    };
    let flour = ("100", "tarwebloem", Flour);
    let water = ("100", "water", Water);
    assert_eq!(none("Poolish", &[flour, water, ("1", "gist", Other)]), None);
    assert_eq!(none("Levain", &[flour, water, ("2", "zout", Other)]), None);
    assert_eq!(none("Levain", &[flour, ("100", "melk", Water)]), None);
    assert_eq!(none("Levain", &[flour, ("100", "karnemelk", Water)]), None);
    assert_eq!(none("Levain", &[flour, ("100", "melk, lauw", Water)]), None);
    assert_eq!(
        none("Levain", &[flour, ("100", "milk (warm)", Water)]),
        None
    );
    assert_eq!(none("Levain", &[flour]), None);
    assert_eq!(none("Levain", &[water]), None);
    assert_eq!(none("Levain", &[flour, ("0", "water", Water)]), None);
    assert_eq!(none("Levain", &[("0", "tarwebloem", Flour), water]), None);
    // More water than a starter can have.
    assert_eq!(
        none(
            "Levain",
            &[("10", "tarwebloem", Flour), ("51", "water", Water)]
        ),
        None
    );
    assert!(
        none(
            "Levain",
            &[("10", "tarwebloem", Flour), ("50", "water", Water)]
        )
        .is_some()
    );
    // A poolish or biga without yeast in the lines can be a starter, but is not by default.
    for (title, default) in [("Poolish", false), ("Biga", false), ("Voordeeg", true)] {
        let starter = none(title, &[flour, water]).expect(title);
        assert_eq!(starter.default, default, "{title}");
    }
}

#[test]
fn only_a_preferment_beside_the_main_recipe_can_be_a_starter() {
    // A filling of flour and water is not a starter.
    let read = extract(vec![
        part("Vulling", "100", "tarwebloem", Flour),
        part("Vulling", "100", "water", Water),
        part("Deeg", "1000", "tarwebloem", Flour),
    ]);
    let proposal = propose_recipes(&read, &pantry());
    assert_eq!(proposal.sections[0].kind, RecipeKind::Filling);
    assert_eq!(proposal.sections[0].starter, None);
    assert_eq!(proposal.main().starter, None);

    // A levain on its own is the main recipe.
    let read = extract(vec![
        part("Levain", "100", "tarwebloem", Flour),
        part("Levain", "100", "water", Water),
    ]);
    let proposal = propose_recipes(&read, &pantry());
    assert_eq!(proposal.sections.len(), 1);
    assert_eq!(proposal.main().starter, None);

    // A section that uses another section is not flour and water only.
    let read = extract(vec![
        part("Desem", "50", "tarwebloem", Flour),
        part("Desem", "50", "water", Water),
        part("Levain", "100", "tarwebloem", Flour),
        part("Levain", "100", "water", Water),
        uses(part("Levain", "20", "desem", Starter), "Desem"),
        part("Deeg", "1000", "tarwebloem", Flour),
    ]);
    let proposal = propose_recipes(&read, &pantry());
    assert!(proposal.sections[0].starter.is_some());
    assert_eq!(proposal.sections[1].starter, None);
}

#[test]
fn without_grams_the_printed_percentages_give_the_hydration() {
    let pct_line = |amount: &str, name: &str, role| {
        let mut read = line(amount, Unit::Pct, name, role);
        read.section = Some("Levain".to_owned());
        read
    };
    let read = with_levain(vec![
        pct_line("100", "roggebloem", Flour),
        pct_line("60", "water", Water),
    ]);
    let proposal = propose_recipes(&read, &[]);
    let (starter, _) = starter_of(&proposal);
    assert_eq!(starter.hydration, pct(60_000));
    assert_eq!(starter.grain, Some("rye"));

    // Grams on one line only: neither grams nor percentages on every line.
    let read = with_levain(vec![
        part("Levain", "100", "roggebloem", Flour),
        pct_line("60", "water", Water),
    ]);
    let proposal = propose_recipes(&read, &[]);
    assert_eq!(proposal.sections[0].starter, None);

    // Grams win over the percentages printed next to them.
    let read = with_levain(vec![
        under("Levain", "100", "200", "roggebloem", Flour),
        under("Levain", "75", "100", "water", Water),
    ]);
    let proposal = propose_recipes(&read, &[]);
    assert_eq!(starter_of(&proposal).0.hydration, pct(50_000));
}

#[test]
fn the_hydration_is_rounded_half_up_to_a_tenth() {
    let hydration = |flour: &str, water: &str| {
        let read = levain_of(&[(flour, "tarwebloem", Flour), (water, "water", Water)]);
        let proposal = propose_recipes(&read, &[]);
        starter_of(&proposal).0.hydration
    };
    assert_eq!(hydration("300", "200"), pct(66_700));
    assert_eq!(hydration("300", "100"), pct(33_300));
    assert_eq!(hydration("2000", "1001"), pct(50_100));
    assert_eq!(hydration("2000", "1000,9"), pct(50_000));
}

#[test]
fn starter_names_follow_the_grain_and_the_hydration() {
    let name = |grain, whole, hydration| starter_name(grain, whole, pct(hydration));
    assert_eq!(name(Some("wheat"), false, 100_000), "Liquid levain");
    assert_eq!(name(Some("wheat"), false, 90_000), "Liquid levain");
    assert_eq!(name(Some("wheat"), false, 110_000), "Liquid levain");
    assert_eq!(name(Some("wheat"), false, 110_100), "Levain 110.1%");
    assert_eq!(name(Some("wheat"), false, 89_900), "Levain 89.9%");
    assert_eq!(name(Some("wheat"), false, 50_000), "Stiff levain");
    assert_eq!(name(Some("wheat"), false, 40_000), "Stiff levain");
    assert_eq!(name(Some("wheat"), false, 60_000), "Stiff levain");
    assert_eq!(name(Some("wheat"), false, 39_900), "Levain 39.9%");
    assert_eq!(name(Some("wheat"), false, 75_000), "Levain 75%");
    assert_eq!(name(None, false, 100_000), "Liquid levain");
    assert_eq!(name(Some("wheat"), true, 100_000), "Whole wheat starter");
    assert_eq!(
        name(Some("wheat"), true, 50_000),
        "Whole wheat stiff starter"
    );
    assert_eq!(name(Some("rye"), false, 100_000), "Rye starter");
    assert_eq!(name(Some("rye"), false, 50_000), "Rye stiff starter");
    assert_eq!(name(Some("rye"), true, 80_000), "Wholemeal rye starter 80%");
    assert_eq!(name(Some("spelt"), false, 100_000), "Spelt starter");
    assert_eq!(
        name(Some("spelt"), true, 50_000),
        "Wholemeal spelt stiff starter"
    );
    // The wholegrain share of a recipe (F14) reads the name the same way.
    for grain in ["wheat", "rye", "spelt", "emmer", "einkorn", "barley"] {
        for whole in [false, true] {
            for hydration in [50_000, 75_000, 100_000] {
                let name = name(Some(grain), whole, hydration);
                assert_eq!(recipes::wholegrain::is_wholegrain(&name), whole, "{name}");
            }
        }
    }
}

#[test]
fn a_misspelled_wholegrain_starter_is_not_taken_for_a_sifted_one() {
    let pantry = vec![ingredient(6, "Wheat starter", Starter, Some(100_000))];
    for name in [
        "liquid whol wheat starter",
        "liquid wholemael wheat starter",
    ] {
        let line = starter_line(name, &pantry);
        assert!(matches!(line.matched, Match::New { .. }), "{name}");
    }
    let line = starter_line("liquid wheat starter", &pantry);
    assert_eq!(line.matched, Match::Existing(IngredientId::new(6)));
}

#[test]
fn a_starter_line_beside_the_one_unused_starter_section_takes_its_type() {
    let page = |starter: &str| {
        extract(vec![
            part("Levain", "100", "roggemeel", Flour),
            part("Levain", "100", "water", Water),
            part("Deeg", "1000", "tarwebloem", Flour),
            part("Deeg", "200", starter, Starter),
        ])
    };
    let proposal = propose_recipes(&page("rijpe desem"), &[]);
    assert_eq!(proposal.sections[0].add_to_main, Some(false));
    let line = &proposal.main().draft.lines[1];
    assert_eq!(
        line.matched,
        Match::New {
            name: "Wholemeal rye starter".to_owned()
        }
    );
    assert_eq!(line.hydration, Some(pct(100_000)));
    assert_eq!(line.grams_x1000, Some(200_000));
    assert_eq!(
        line.warnings,
        vec![LineWarning::StarterFromSection {
            title: "Levain".to_owned()
        }]
    );

    // The same grain named on the line fits; another grain does not.
    let proposal = propose_recipes(&page("volkoren roggedesem"), &[]);
    assert!(matches!(
        proposal.main().draft.lines[1].warnings[..],
        [LineWarning::StarterFromSection { .. }]
    ));
    let proposal = propose_recipes(&page("speltdesem"), &[]);
    let line = &proposal.main().draft.lines[1];
    assert_eq!(line.hydration, None);
    assert_eq!(
        line.warnings,
        vec![LineWarning::NoMatch, LineWarning::StarterNoHydration]
    );

    // Two grains on both sides say nothing about being the same starter.
    let mut mixed = page("rye spelt starter");
    mixed.lines[0].name = "wheat rye flour".to_owned();
    let proposal = propose_recipes(&mixed, &[]);
    assert_eq!(
        proposal.sections[0]
            .starter
            .as_ref()
            .expect("a starter")
            .grain,
        None
    );
    assert_eq!(proposal.main().draft.lines[1].hydration, None);

    // An existing starter of the section's type is chosen for the line.
    let pantry = vec![ingredient(8, "Volkoren roggedesem", Starter, Some(102_000))];
    let proposal = propose_recipes(&page("actieve starter"), &pantry);
    let line = &proposal.main().draft.lines[1];
    assert_eq!(line.matched, Match::Existing(IngredientId::new(8)));
    assert_eq!(line.hydration, Some(pct(102_000)));

    // A line that already has its starter or its hydration keeps it.
    let pantry = vec![ingredient(3, "Desem", Starter, Some(80_000))];
    let proposal = propose_recipes(&page("desem"), &pantry);
    let line = &proposal.main().draft.lines[1];
    assert_eq!(line.matched, Match::Existing(IngredientId::new(3)));
    assert!(line.warnings.is_empty());
    let proposal = propose_recipes(&page("stiff levain"), &[]);
    assert_eq!(proposal.main().draft.lines[1].hydration, Some(pct(50_000)));

    // Two unused starter sections: no telling which one the line means.
    let mut two = page("rijpe desem");
    two.lines.extend([
        part("Stijve starter", "100", "tarwebloem", Flour),
        part("Stijve starter", "50", "water", Water),
    ]);
    let proposal = propose_recipes(&two, &[]);
    assert!(
        proposal
            .main()
            .draft
            .lines
            .iter()
            .any(|line| line.warnings.contains(&LineWarning::StarterNoHydration))
    );

    // A section a line already uses is not the one meant either.
    let mut used = page("rijpe desem");
    used.lines.push(part("Deeg", "50", "levain", Starter));
    let proposal = propose_recipes(&used, &[]);
    assert!(
        proposal.main().draft.lines[1]
            .warnings
            .contains(&LineWarning::StarterNoHydration)
    );
}

/// One starter line named `name` against `pantry`, without the warning that a recipe of
/// one starter of unknown hydration has no percentages.
fn starter_line(name: &str, pantry: &[Ingredient]) -> recipes::import::ProposedLine {
    let mut line = propose(&extract(vec![line("150", Unit::G, name, Other)]), pantry)
        .lines
        .remove(0);
    line.warnings
        .retain(|warning| *warning != LineWarning::NoPct);
    line
}

#[test]
fn a_starter_line_says_its_type_in_its_name() {
    let similar = |name: &str| LineWarning::SimilarName {
        ingredient_name: name.to_owned(),
    };
    let existing = |id| Match::Existing(IngredientId::new(id));

    let line = starter_line("active rye starter", &starters());
    assert_eq!(line.matched, existing(8));
    assert_eq!(line.hydration, Some(pct(100_000)));
    assert_eq!(line.warnings, vec![similar("Roggedesem")]);

    let line = starter_line("stiff rye starter", &starters());
    assert_eq!(line.matched, existing(9));
    assert!(line.warnings.is_empty());

    let line = starter_line("stijve roggedesem", &starters());
    assert_eq!(line.matched, existing(9));
    assert_eq!(line.warnings, vec![similar("Stiff rye starter")]);

    let line = starter_line("vloeibare desem", &starters());
    assert_eq!(line.matched, existing(6));
    assert_eq!(line.hydration, Some(pct(100_000)));
    assert_eq!(line.warnings, vec![similar("Liquid levain")]);

    let line = starter_line("levain 97%", &starters());
    assert_eq!(line.matched, existing(6));
    assert_eq!(line.hydration, Some(pct(100_000)));
    assert_eq!(line.warnings, vec![similar("Liquid levain")]);

    // Two rye starters and no word for which: not chosen between.
    let line = starter_line("roggedesem 75%", &starters());
    assert_eq!(
        line.matched,
        Match::New {
            name: "roggedesem 75%".to_owned()
        }
    );
    assert_eq!(line.hydration, Some(pct(75_000)));
    assert_eq!(
        line.warnings,
        vec![
            LineWarning::NoMatch,
            LineWarning::StarterHydrationAssumed {
                hydration: pct(75_000)
            }
        ]
    );
    let two_rye = vec![
        ingredient(8, "Rye starter A", Starter, Some(100_000)),
        ingredient(9, "Rye starter B", Starter, Some(50_000)),
    ];
    let line = starter_line("rye levain", &two_rye);
    assert!(matches!(line.matched, Match::New { .. }));
    assert_eq!(
        line.warnings,
        vec![LineWarning::AmbiguousMatch, LineWarning::StarterNoHydration]
    );
    let two_rye = vec![
        ingredient(8, "Roggedesem 100", Starter, Some(100_000)),
        ingredient(9, "Roggedesem 50", Starter, Some(50_000)),
    ];
    let line = starter_line("active rye starter", &two_rye);
    assert!(matches!(line.matched, Match::New { .. }));
    assert_eq!(
        line.warnings,
        vec![LineWarning::NoMatch, LineWarning::StarterNoHydration]
    );
    let line = starter_line("active stiff rye starter", &two_rye);
    assert_eq!(line.matched, existing(9));

    // No grain word, no "stiff" or "liquid", no number: as before.
    let line = starter_line("sourdough culture starter", &starters());
    assert!(matches!(line.matched, Match::New { .. }));
    assert_eq!(
        line.warnings,
        vec![LineWarning::NoMatch, LineWarning::StarterNoHydration]
    );
}

#[test]
fn stiff_and_liquid_fill_in_a_hydration_and_say_so() {
    for (name, hydration) in [
        ("stiff levain", 50_000),
        ("Firm starter", 50_000),
        ("vaste desem", 50_000),
        ("stijve desem", 50_000),
        ("lievito madre starter", 50_000),
        ("liquid levain", 100_000),
        ("vloeibare desem", 100_000),
        ("vloeibaar desem", 100_000),
    ] {
        let line = starter_line(name, &[]);
        assert_eq!(line.role, Starter, "{name}");
        assert_eq!(line.hydration, Some(pct(hydration)), "{name}");
        assert_eq!(
            line.warnings,
            vec![
                LineWarning::NoMatch,
                LineWarning::StarterHydrationAssumed {
                    hydration: pct(hydration)
                }
            ],
            "{name}"
        );
    }
    // A number in the name wins over the word, and is flagged the same way.
    for (name, hydration) in [
        ("liquid levain 100%", Some(100_000)),
        ("stiff levain (60 %)", Some(60_000)),
        ("levain 72,5%", Some(72_500)),
        ("100% hydration starter", Some(100_000)),
        ("levain 600%", None),
        ("levain %", None),
        ("levain ±%", None),
    ] {
        let line = starter_line(name, &[]);
        assert_eq!(line.hydration, hydration.map(pct), "{name}");
        let expected = if let Some(hydration) = hydration {
            vec![
                LineWarning::NoMatch,
                LineWarning::StarterHydrationAssumed {
                    hydration: pct(hydration),
                },
            ]
        } else {
            vec![LineWarning::NoMatch, LineWarning::StarterNoHydration]
        };
        assert_eq!(line.warnings, expected, "{name}");
    }
    // The hydration read for the line wins over the name.
    let mut read = line("150", Unit::G, "stiff levain 60%", Other);
    read.hydration_pct = Some("55".to_owned());
    let line = &propose(&extract(vec![read]), &[]).lines[0];
    assert_eq!(line.hydration, Some(pct(55_000)));
    // A word in a name that is not a starter says nothing.
    let line = starter_line("stiff peaks 50%", &[]);
    assert_eq!(line.role, Other);
    assert_eq!(line.hydration, None);
}

#[test]
fn a_similar_name_does_not_make_a_stiff_starter_a_liquid_one() {
    let pantry = vec![ingredient(3, "Desem", Starter, Some(100_000))];
    let line = starter_line("stijve desem", &pantry);
    assert_eq!(
        line.matched,
        Match::New {
            name: "stijve desem".to_owned()
        }
    );
    assert_eq!(line.hydration, Some(pct(50_000)));
    assert_eq!(
        line.warnings,
        vec![
            LineWarning::NoMatch,
            LineWarning::StarterHydrationAssumed {
                hydration: pct(50_000)
            }
        ]
    );
    // Within the tolerance the similar name stands, at the edge too.
    for stored in [95_000, 105_000] {
        let pantry = vec![ingredient(3, "Desem", Starter, Some(stored))];
        let line = starter_line("vloeibare desem", &pantry);
        assert_eq!(
            line.matched,
            Match::Existing(IngredientId::new(3)),
            "{stored}"
        );
    }
    for stored in [94_900, 105_100] {
        let pantry = vec![ingredient(3, "Desem", Starter, Some(stored))];
        let line = starter_line("vloeibare desem", &pantry);
        assert!(matches!(line.matched, Match::New { .. }), "{stored}");
    }
    // The same name always stands, and says when the hydration differs.
    let pantry = vec![ingredient(3, "Stijve desem", Starter, Some(65_000))];
    let line = starter_line("stijve desem", &pantry);
    assert_eq!(line.matched, Match::Existing(IngredientId::new(3)));
    assert_eq!(line.hydration, Some(pct(65_000)));
    assert!(line.warnings.is_empty());
    // A similar name of something that is not a starter is left as it was.
    let pantry = vec![ingredient(3, "Desem", Other, None)];
    let line = starter_line("stijve desem", &pantry);
    assert_eq!(line.matched, Match::Existing(IngredientId::new(3)));
    // A starter without a hydration cannot be of another type.
    let pantry = vec![ingredient(3, "Desem", Starter, None)];
    let line = starter_line("stijve desem", &pantry);
    assert_eq!(line.matched, Match::Existing(IngredientId::new(3)));
    assert_eq!(line.hydration, Some(pct(50_000)));
}

const STARTER_GRAINS: [(&str, &str); 4] = [
    ("tarwebloem", "wheat"),
    ("roggebloem", "rye"),
    ("speltbloem", "spelt"),
    ("emmerbloem", "emmer"),
];

proptest! {
    #[test]
    fn a_levain_as_a_starter_keeps_the_dough_as_read(
        flour in 1u64..2_000,
        water in 1u64..4_000,
        seed in prop::option::of(1u64..500),
        used in 1u64..1_000,
        grain in 0usize..4,
        stored in prop::collection::vec((0usize..4, 0u32..=3_000), 0..5),
    ) {
        let pantry: Vec<Ingredient> = stored
            .iter()
            .enumerate()
            .map(|(i, (grain, tenths))| ingredient(
                i64::try_from(i).unwrap() + 1,
                &format!("{} starter {i}", STARTER_GRAINS[*grain].1),
                Starter,
                Some(tenths * 100),
            ))
            .collect();
        let mut lines = vec![
            part("Levain", &flour.to_string(), STARTER_GRAINS[grain].0, Flour),
            part("Levain", &water.to_string(), "water", Water),
        ];
        if let Some(seed) = seed {
            lines.push(part("Levain", &seed.to_string(), "desem", Starter));
        }
        lines.extend([
            part("Deeg", "1000", "tarwebloem", Flour),
            part("Deeg", "650", "water", Water),
            part("Deeg", &used.to_string(), "levain", Starter),
        ]);
        let proposal = propose_recipes(&extract(lines), &pantry);
        let dough = &proposal.main().draft;
        let line = &dough.lines[2];
        prop_assert_eq!(line.matched.clone(), Match::Section(0));
        let exact = u128::from(water) * 100_000;
        let Some(starter) = proposal.starter_for(line) else {
            // Only more water than a starter can hold is not a starter.
            prop_assert!(exact > 500_049 * u128::from(flour));
            return Ok(());
        };
        // Water ÷ flour, half up to 0.1%; the starter it is fed with does not count.
        let hydration = u128::from(starter.hydration.thousandths());
        prop_assert_eq!(hydration % 100, 0);
        prop_assert!(hydration * u128::from(flour) <= exact + 50 * u128::from(flour));
        prop_assert!(hydration * u128::from(flour) > exact - 50 * u128::from(flour).min(exact / 50));
        prop_assert_eq!(starter.seed, seed.is_some());
        prop_assert_eq!(starter.grain, Some(STARTER_GRAINS[grain].1));
        if let Some((id, kept)) = starter.existing {
            let index = usize::try_from(id.get() - 1).unwrap();
            prop_assert_eq!(stored[index].0, grain);
            prop_assert_eq!(kept.thousandths(), stored[index].1 * 100);
            let off = kept.thousandths().abs_diff(starter.hydration.thousandths());
            prop_assert!(off <= HYDRATION_TOLERANCE);
            for (other, tenths) in &stored {
                if *other == grain {
                    prop_assert!(off <= (tenths * 100).abs_diff(starter.hydration.thousandths()));
                }
            }
        } else {
            for (other, tenths) in &stored {
                prop_assert!(
                    *other != grain
                        || (tenths * 100).abs_diff(starter.hydration.thousandths()) > HYDRATION_TOLERANCE
                );
            }
        }
        // As a starter line the dough is what was read: flour at 100%, the same grams.
        let as_starter = starter.line(line);
        prop_assert_eq!(as_starter.role, Starter);
        prop_assert_eq!(as_starter.grams_x1000, Some(used * 1_000));
        prop_assert_eq!(as_starter.pct, line.pct);
        prop_assert_eq!(dough.lines[0].pct, Some(Pct::HUNDRED));
        prop_assert_eq!(dough.lines[0].grams_x1000, Some(1_000_000));
        prop_assert_eq!(dough.lines[1].grams_x1000, Some(650_000));
    }
}

#[test]
fn a_part_adds_up_the_grams_of_its_lines() {
    let total = propose(&tarwedesem(), &pantry()).total().unwrap();
    assert_eq!(total.grams_x1000, 1_920_000);
    assert_eq!(total.uncounted, 0);
    assert_eq!(total.printed_differs, None);
}

#[test]
fn lines_without_grams_are_not_in_the_total_and_are_counted() {
    let mut read = tarwedesem();
    read.lines
        .push(line("1", Unit::Other, "kaneel", IngredientRole::Other));
    read.lines
        .push(line("2", Unit::El, "honing", IngredientRole::Other));
    let total = propose(&read, &pantry()).total().unwrap();
    assert_eq!(total.grams_x1000, 1_920_000);
    assert_eq!(total.uncounted, 2);
}

#[test]
fn a_part_without_any_grams_has_no_total() {
    let mut flour = line("100", Unit::Pct, "tarwebloem", Flour);
    flour.amount = None;
    flour.pct = Some("100".to_owned());
    let mut water = line("70", Unit::Pct, "water", Water);
    water.amount = None;
    water.pct = Some("70".to_owned());
    let mut read = extract(vec![flour, water]);
    read.dough_weight_g = Some("1700".to_owned());
    let proposal = propose(&read, &pantry());
    assert_eq!(proposal.printed_grams_x1000, Some(1_700_000));
    assert_eq!(proposal.total(), None);
    assert_eq!(propose(&extract(Vec::new()), &pantry()).total(), None);
}

#[test]
fn a_printed_weight_is_only_compared_with_the_lines() {
    let mut read = tarwedesem();
    read.dough_weight_g = Some("1920".to_owned());
    let same = propose(&read, &pantry());
    assert_eq!(same.printed_grams_x1000, Some(1_920_000));
    assert_eq!(same.total().unwrap().printed_differs, None);

    read.dough_weight_g = Some("2000".to_owned());
    let other = propose(&read, &pantry());
    let total = other.total().unwrap();
    assert_eq!(total.grams_x1000, 1_920_000, "the lines stay the truth");
    assert_eq!(total.printed_differs, Some(2_000_000));
    assert_eq!(
        pcts(&other),
        pcts(&same),
        "the printed weight changes no percentage"
    );

    read.dough_weight_g = Some("veel".to_owned());
    let unreadable = propose(&read, &pantry());
    assert_eq!(unreadable.printed_grams_x1000, None);
    assert_eq!(unreadable.total().unwrap().printed_differs, None);

    read.dough_weight_g = None;
    let none = propose(&read, &pantry());
    assert_eq!(
        none.printed_grams_x1000, None,
        "a sum is not a printed weight"
    );
    assert_eq!(none.dough_grams_x1000, Some(1_920_000));
}

#[test]
fn only_the_main_recipe_is_compared_with_the_printed_weight() {
    let mut levain_flour = line("100", Unit::G, "tarwebloem", Flour);
    levain_flour.section = Some("Levain".to_owned());
    let mut levain_water = line("100", Unit::G, "water", Water);
    levain_water.section = Some("Levain".to_owned());
    let mut read = extract(vec![
        levain_flour,
        levain_water,
        line("200", Unit::G, "levain", Starter),
        line("1000", Unit::G, "tarwebloem", Flour),
        line("700", Unit::G, "water", Water),
    ]);
    read.dough_weight_g = Some("2500".to_owned());
    let proposal = propose_recipes(&read, &pantry());
    let levain = proposal.total(0, |_| true).unwrap();
    assert_eq!(levain.grams_x1000, 200_000);
    assert_eq!(levain.printed_differs, None);
    let dough = proposal.total(proposal.main, |_| true).unwrap();
    assert_eq!(dough.grams_x1000, 1_900_000, "the levain counts as used");
    assert_eq!(dough.printed_differs, Some(2_500_000));
}

#[test]
fn a_printed_weight_differs_beyond_two_grams_and_one_percent() {
    for (sum, printed, differs) in [
        (100_000, 100_000, false),
        (100_000, 102_000, false),
        (100_000, 102_001, true),
        (102_001, 100_000, true),
        (98_000, 100_000, false),
        (1_920_000, 1_939_000, false),
        (1_920_000, 1_939_400, true),
        (1_940_000, 1_920_000, true),
        (1_939_200, 1_920_000, false),
        (0, 2_000, false),
        (0, u64::MAX, true),
    ] {
        assert_eq!(
            weight_differs(sum, printed),
            differs,
            "{sum} against {printed}"
        );
    }
}

#[test]
fn the_weight_as_read_is_the_sum_when_every_line_has_grams() {
    let lines = [
        (Some(1_000_000), pct(100_000)),
        (Some(700_000), pct(70_000)),
        (Some(200_000), pct(20_000)),
        (Some(20_500), pct(2_050)),
    ];
    assert_eq!(weight_as_read(&lines), Some(1_921), "rounded half up");
    assert_eq!(weight_as_read(&lines[..3]), Some(1_900));
}

#[test]
fn a_line_without_grams_adds_its_share_to_the_weight_as_read() {
    let lines = [
        (Some(1_000_000), pct(100_000)),
        (Some(700_000), pct(70_000)),
        (None, pct(2_000)),
    ];
    assert_eq!(weight_as_read(&lines), Some(1_720));
}

#[test]
fn there_is_no_weight_as_read_without_grams_or_outside_what_a_dough_holds() {
    assert_eq!(weight_as_read(&[]), None);
    assert_eq!(
        weight_as_read(&[(None, pct(100_000)), (None, pct(70_000))]),
        None
    );
    assert_eq!(weight_as_read(&[(Some(400), pct(100_000))]), None, "0 g");
    assert_eq!(weight_as_read(&[(Some(500), pct(100_000))]), Some(1));
    assert_eq!(
        weight_as_read(&[(Some(1_000_000_000), pct(100_000))]),
        Some(1_000_000)
    );
    assert_eq!(weight_as_read(&[(Some(1_000_000_500), pct(100_000))]), None);
    assert_eq!(
        weight_as_read(&[(Some(u64::MAX), pct(1)), (None, pct(u32::MAX))]),
        None
    );
}

proptest! {
    #[test]
    fn at_the_weight_as_read_every_line_weighs_what_was_read(
        grams in prop::collection::vec(1u64..5_000, 1..8),
    ) {
        let flour = grams[0] * 1000;
        let lines: Vec<(Option<u64>, Pct)> = grams
            .iter()
            .map(|g| (Some(g * 1000), pct(u32::try_from(g * 100_000_000 / flour).unwrap().max(1))))
            .collect();
        prop_assert_eq!(weight_as_read(&lines), Some(u32::try_from(grams.iter().sum::<u64>()).unwrap()));
    }
}

#[test]
fn a_printed_weight_may_leave_out_a_part_the_baker_can_leave_out() {
    let mut filling = line("300", Unit::G, "suiker", Other);
    filling.section = Some("Vulling".to_owned());
    let sections = vec![
        Section {
            title: "Deeg".to_owned(),
            hint: SectionHint::Dough,
            text: None,
        },
        Section {
            title: "Vulling".to_owned(),
            hint: SectionHint::Filling,
            text: None,
        },
    ];
    let mut flour = line("1000", Unit::G, "tarwebloem", Flour);
    flour.section = Some("Deeg".to_owned());
    let mut water = line("700", Unit::G, "water", Water);
    water.section = Some("Deeg".to_owned());
    let mut read = extract(vec![flour, water, filling]);
    read.sections = sections;
    for (printed, differs) in [("1700", false), ("2000", false), ("1850", true)] {
        read.dough_weight_g = Some(printed.to_owned());
        let proposal = propose_recipes(&read, &pantry());
        assert!(proposal.sections[1].add_to_main.is_some());
        let total = proposal.total(proposal.main, |_| true).unwrap();
        assert_eq!(total.grams_x1000, 2_000_000, "the filling's line counts");
        assert_eq!(total.printed_differs.is_some(), differs, "{printed}");
        assert_eq!(proposal.total(1, |_| true).unwrap().grams_x1000, 300_000);
        assert_eq!(proposal.total(1, |_| true).unwrap().printed_differs, None);
        let alone = proposal.total(proposal.main, |_| false).unwrap();
        assert_eq!(alone.grams_x1000, 1_700_000, "left out of the main recipe");
        assert_eq!(
            alone.printed_differs.is_some(),
            printed != "1700",
            "{printed}"
        );
    }
    assert_eq!(propose_recipes(&read, &pantry()).total(9, |_| true), None);

    read.dough_weight_g = None;
    read.lines[2] = line("2", Unit::El, "suiker", Other);
    read.lines[2].section = Some("Vulling".to_owned());
    let proposal = propose_recipes(&read, &pantry());
    let total = proposal.total(proposal.main, |_| true).unwrap();
    assert_eq!(total.grams_x1000, 1_700_000);
    assert_eq!(total.uncounted, 0, "the filling's line is not on the photo");
    assert_eq!(proposal.total(1, |_| true), None);
}
