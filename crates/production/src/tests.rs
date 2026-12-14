use bakedays::{BakeDay, BakeDayStatus, PickupSlot};
use domain::{BakeDayId, OrderId, PickupLocationId, PickupSlotId, ProductId};
use i18n::Translator;
use orders::{OrderNumber, OrderStatus, PaymentMode};

use crate::needs::Basis;
use crate::{
    Dough, DoughProduct, Extras, IngredientNeeds, Missing, MissingReason, PickupLine, PickupList,
    PickupOrder, ProductTotal, ProductionList, SlotPickups, paper, pdf,
};

fn day() -> BakeDay {
    BakeDay {
        id: BakeDayId::new(1),
        date: "2026-10-31".parse().unwrap(),
        online_ordering: true,
        charity_id: None,
        menu_publish_at: None,
        opens_at: None,
        cutoff_at: Some("2026-10-29T19:00:00Z".parse().unwrap()),
        bake_starts_at: "2026-10-31T03:00:00Z".parse().unwrap(),
        status: BakeDayStatus::Closed,
        cancel_message: None,
    }
}

fn production_list() -> ProductionList {
    ProductionList {
        day: day(),
        products: vec![
            ProductTotal {
                product_id: ProductId::new(1),
                name: "Desem".to_owned(),
                ordered: 1_204,
                sliced: 0,
                extras: Extras {
                    freezer: 6,
                    sumup: 0,
                    samples: 2,
                    spare: 1,
                    other: 0,
                },
            },
            ProductTotal {
                product_id: ProductId::new(2),
                name: "Granola".to_owned(),
                ordered: 0,
                sliced: 0,
                extras: Extras {
                    sumup: 12,
                    other: 1,
                    ..Extras::default()
                },
            },
        ],
    }
}

fn order(
    seq: i32,
    name: &str,
    phone: Option<&str>,
    status: OrderStatus,
    lines: &[(&str, u32)],
) -> PickupOrder {
    PickupOrder {
        order_id: OrderId::new(i64::from(seq)),
        number: OrderNumber { year: 2026, seq },
        customer_name: name.to_owned(),
        customer_erased: false,
        customer_phone: phone.map(str::to_owned),
        status,
        payment_mode: PaymentMode::Online,
        picked_up: status == OrderStatus::PickedUp,
        note: None,
        lines: lines
            .iter()
            .enumerate()
            .map(|(i, (product, qty))| PickupLine {
                product_id: ProductId::new(i64::try_from(i).unwrap() + 1),
                name: (*product).to_owned(),
                qty: *qty,
                sliced: false,
            })
            .collect(),
    }
}

fn slot(id: i64, starts: &str, ends: &str) -> PickupSlot {
    PickupSlot {
        id: PickupSlotId::new(id),
        bake_day_id: BakeDayId::new(1),
        location_id: PickupLocationId::new(1),
        starts_at: starts.parse().unwrap(),
        ends_at: ends.parse().unwrap(),
        max_orders: None,
    }
}

fn pickup_list() -> PickupList {
    let mut on_account = order(
        9,
        "Bakkerij Test",
        None,
        OrderStatus::Confirmed,
        &[("Desem", 10)],
    );
    on_account.payment_mode = PaymentMode::OnAccount;
    PickupList {
        day: day(),
        checks: crate::pickup::PickupChecks::default(),
        slots: vec![
            SlotPickups {
                slot: slot(1, "2026-10-31T10:00:00Z", "2026-10-31T11:00:00Z"),
                location: "De Proef".to_owned(),
                orders: vec![
                    order(
                        3,
                        "Anna Test",
                        Some("0600000000"),
                        OrderStatus::Paid,
                        &[("Desem", 2), ("Koekjes", 1)],
                    ),
                    on_account,
                    order(1, "Piet Test", None, OrderStatus::PickedUp, &[("Desem", 1)]),
                    order(
                        2,
                        "Piet Test",
                        None,
                        OrderStatus::Confirmed,
                        &[("Desem", 1)],
                    ),
                ],
            },
            SlotPickups {
                slot: slot(2, "2026-10-31T11:00:00Z", "2026-10-31T12:00:00Z"),
                location: "De Proef".to_owned(),
                orders: vec![],
            },
        ],
    }
}

fn dutch() -> Translator {
    Translator::dutch().unwrap()
}

/// The staff lists are English (ADR 0060).
fn english() -> Translator {
    Translator::english().unwrap()
}

#[test]
fn production_list_input() {
    let mut data = paper::production(&production_list(), &english()).unwrap();
    // Workspace builds enable serde_json's preserve_order (thirtyfour, in e2e).
    data.sort_all_objects();
    insta::assert_snapshot!(serde_json::to_string_pretty(&data).unwrap());
}

#[test]
fn production_list_on_paper() {
    let data = paper::production(&production_list(), &english()).unwrap();
    let (document, warnings) = pdf::layout(&pdf::PRODUCTION, &data).unwrap();
    assert_eq!(warnings, Vec::<String>::new());
    insta::assert_snapshot!(pdf::text(&document));
}

#[test]
fn an_empty_production_list_says_so() {
    let mut list = production_list();
    list.products.clear();
    let data = paper::production(&list, &dutch()).unwrap();
    let (document, _) = pdf::layout(&pdf::PRODUCTION, &data).unwrap();
    let text = pdf::text(&document);
    assert!(text.contains("Nog niets te bakken."), "{text}");
    assert!(!text.contains("Capaciteit"), "{text}");
}

#[test]
fn pickup_list_input() {
    let mut data = paper::pickup(&pickup_list(), &english()).unwrap();
    data.sort_all_objects();
    insta::assert_snapshot!(serde_json::to_string_pretty(&data).unwrap());
}

#[test]
fn pickup_paper_identifies_a_batch_to_check_without_ingredient_data() {
    let mut list = pickup_list();
    let id = list.slots[0].orders[0].lines[0].product_id;
    list.checks.differences.insert(
        id,
        vec![crate::pickup::BatchDifference {
            code: crate::batches::BatchCode {
                date: list.day.date,
                mix_no: 3,
            },
            computed: None,
        }],
    );
    list.checks.pending.insert(ProductId::new(2));
    let data = paper::pickup(&list, &english()).unwrap();
    let warnings = &data["slots"][0]["orders"][0]["warnings"];
    assert!(warnings[0].as_str().unwrap().contains("Desem · 261031-3"));
    assert!(warnings[1].as_str().unwrap().contains("Koekjes"));
    let (document, issues) = pdf::layout(&pdf::PICKUP, &data).unwrap();
    assert!(issues.is_empty());
    let text = pdf::text(&document);
    assert!(text.contains("261031-3"), "{text}");
}

#[test]
fn pickup_list_on_paper() {
    let data = paper::pickup(&pickup_list(), &english()).unwrap();
    let (document, warnings) = pdf::layout(&pdf::PICKUP, &data).unwrap();
    assert_eq!(warnings, Vec::<String>::new());
    insta::assert_snapshot!(pdf::text(&document));
}

#[test]
fn a_pending_order_never_reaches_the_paper() {
    let mut list = pickup_list();
    list.slots[0].orders[0].status = OrderStatus::PendingPayment;
    assert!(matches!(
        paper::pickup(&list, &dutch()),
        Err(crate::Error::Corrupt(_))
    ));
}

#[test]
fn the_same_list_gives_the_same_pdf() {
    let t = dutch();
    let first = crate::production_pdf(&production_list(), &t).unwrap();
    assert!(first.starts_with(b"%PDF-"));
    assert_eq!(
        first,
        crate::production_pdf(&production_list(), &t).unwrap()
    );
    let pickup = crate::pickup_pdf(&pickup_list(), &t).unwrap();
    assert!(pickup.starts_with(b"%PDF-"));
    assert_eq!(pickup, crate::pickup_pdf(&pickup_list(), &t).unwrap());
    assert_ne!(first, pickup);
}

#[test]
fn templates_read_no_other_files() {
    let template = pdf::Template::inline("/evil.typ", "#read(\"/etc/passwd\")");
    let Err(crate::Error::Pdf(message)) = pdf::layout(&template, &serde_json::json!({})) else {
        panic!("a template read a file");
    };
    assert!(message.contains("denied"), "{message}");
    let template = pdf::Template::inline("/evil.typ", "#include \"/other.typ\"");
    assert!(pdf::layout(&template, &serde_json::json!({})).is_err());
}

#[test]
fn names_are_printed_as_text_never_as_markup() {
    let mut list = pickup_list();
    let name = "*Bo* #read(\"/a\") $x$ ]";
    list.slots[0].orders[0].customer_name = name.to_owned();
    let data = paper::pickup(&list, &dutch()).unwrap();
    let (document, _) = pdf::layout(&pdf::PICKUP, &data).unwrap();
    let text = pdf::text(&document);
    for literal in ["*Bo*", "#read(\"/a\")", "$x$ ]"] {
        assert!(text.contains(literal), "{text}");
    }
}

fn ingredient_needs() -> IngredientNeeds {
    use domain::IngredientId;
    use recipes::{DoughGrams, IngredientRef, IngredientRole};

    let ingredient = |id: i64, name: &str, role| IngredientRef {
        id: IngredientId::new(id),
        name: name.to_owned(),
        role,
        hydration: None,
    };
    let flour = ingredient(1, "Tarwebloem", IngredientRole::Flour);
    let water = ingredient(2, "Water", IngredientRole::Water);
    let salt = ingredient(3, "Zeezout", IngredientRole::Other);
    let doughs = vec![
        Dough {
            batch: None,
            recipe: "Desem".to_owned(),
            version: 3,
            products: vec![
                DoughProduct {
                    product_id: ProductId::new(1),
                    name: "Desem".to_owned(),
                    pieces: 12,
                    dough_g_per_piece: 900,
                },
                DoughProduct {
                    product_id: ProductId::new(3),
                    name: "Desem klein".to_owned(),
                    pieces: 2,
                    dough_g_per_piece: 450,
                },
            ],
            net_g: 11_700,
            loss: domain::DoughLoss::NONE,
            preferments: Vec::new(),
            grams: DoughGrams {
                ingredients: vec![
                    (flour.clone(), 6_667),
                    (water.clone(), 4_867),
                    (salt.clone(), 166),
                ],
            },
        },
        Dough {
            batch: None,
            recipe: "Spelt".to_owned(),
            version: 1,
            products: vec![DoughProduct {
                product_id: ProductId::new(4),
                name: "Spelt".to_owned(),
                pieces: 1,
                dough_g_per_piece: 500,
            }],
            net_g: 500,
            loss: domain::DoughLoss::NONE,
            preferments: Vec::new(),
            grams: DoughGrams {
                ingredients: vec![(flour, 290), (water, 210)],
            },
        },
    ];
    IngredientNeeds {
        day: day(),
        basis: Basis::Recipes,
        ingredients: recipes::shopping_list(doughs.iter().map(|d| &d.grams)),
        doughs,
        builds: Vec::new(),
        missing: vec![Missing {
            product_id: ProductId::new(2),
            name: "Granola".to_owned(),
            pieces: 13,
            reason: MissingReason::NoRecipe,
        }],
    }
}

#[test]
fn ingredient_needs_input() {
    let mut data = paper::needs(&ingredient_needs(), &english()).unwrap();
    data.sort_all_objects();
    insta::assert_snapshot!(serde_json::to_string_pretty(&data).unwrap());
}

#[test]
fn ingredient_needs_on_paper() {
    let data = paper::needs(&ingredient_needs(), &english()).unwrap();
    let (document, warnings) = pdf::layout(&pdf::NEEDS, &data).unwrap();
    assert_eq!(warnings, Vec::<String>::new());
    insta::assert_snapshot!(pdf::text(&document));
}

/// Flour 100, water 72, salt 2 and a 1:1 levain at 20%, for 20 pieces of 900 g with 1.5%
/// dough loss; the levain is built with 100 g extra.
fn needs_with_loss_and_levain() -> IngredientNeeds {
    use std::collections::HashMap;

    use domain::{DoughLoss, IngredientId, RecipeId, RecipeVersionId};
    use recipes::{
        BuildExtra, Formula, IngredientRef, IngredientRole, Line, Part, Pct, RecipeKind, SubRecipe,
    };

    let line = |id: i64, name: &str, role, percent: u32| Line {
        pct: Pct::from_thousandths(percent * 1000),
        part: Part::Ingredient(IngredientRef {
            id: IngredientId::new(id),
            name: name.to_owned(),
            role,
            hydration: None,
        }),
    };
    let levain = Line {
        pct: Pct::from_thousandths(20_000),
        part: Part::Sub(SubRecipe {
            version_id: RecipeVersionId::new(10),
            recipe_id: RecipeId::new(10),
            name: "Levain".to_owned(),
            version: 2,
            kind: RecipeKind::Preferment,
            formula: Formula {
                lines: vec![
                    line(1, "Tarwebloem", IngredientRole::Flour, 100),
                    line(2, "Water", IngredientRole::Water, 100),
                ],
            },
        }),
    };
    let formula = Formula {
        lines: vec![
            line(1, "Tarwebloem", IngredientRole::Flour, 100),
            line(2, "Water", IngredientRole::Water, 72),
            line(3, "Zeezout", IngredientRole::Other, 2),
            levain,
        ],
    };
    let products = vec![DoughProduct {
        product_id: ProductId::new(1),
        name: "Desem".to_owned(),
        pieces: 20,
        dough_g_per_piece: 900,
    }];
    let loss = DoughLoss::from_thousandths(1_500).unwrap();
    let name = (None, "Desem".to_owned(), 3);
    let dough = Dough::weigh(&formula, 18_000, loss, name, products).unwrap();
    let extras = HashMap::from([(RecipeId::new(10), BuildExtra::Grams(100))]);
    let builds = recipes::build::builds([dough.preferments.as_slice()], &extras);
    IngredientNeeds {
        day: day(),
        basis: Basis::Recipes,
        ingredients: recipes::shopping_list(
            std::iter::once(&dough.grams).chain(builds.iter().map(|b| &b.keep)),
        ),
        doughs: vec![dough],
        builds,
        missing: Vec::new(),
    }
}

#[test]
fn a_dough_loss_and_a_levain_extra_are_on_paper_in_plain_words() {
    let needs = needs_with_loss_and_levain();
    assert_eq!(needs.doughs[0].net_g, 18_000);
    assert_eq!(needs.doughs[0].grams.total(), 18_270);
    assert_eq!(needs.builds[0].use_g, 1_883);
    assert_eq!(needs.builds[0].keep_g(), 100);
    assert_eq!(
        needs.ingredients.iter().map(|n| n.grams).sum::<u64>(),
        18_370
    );

    let data = paper::needs(&needs, &english()).unwrap();
    let (document, warnings) = pdf::layout(&pdf::NEEDS, &data).unwrap();
    assert_eq!(warnings, Vec::<String>::new());
    let text = pdf::text(&document);
    for line in [
        "18.000 kg for 20 pieces + 1.5% loss = 18.270 kg",
        "Total | 18.370 kg",
        "Preferments to build",
        "Preferment | Build | Use in the dough | Keep",
        "Levain (version 2) | 1.983 kg | 1.883 kg | 100 g",
    ] {
        assert!(text.contains(line), "{line}\n{text}");
    }

    let dutch = pdf::text(
        &pdf::layout(&pdf::NEEDS, &paper::needs(&needs, &dutch()).unwrap())
            .unwrap()
            .0,
    );
    assert!(
        dutch.contains("18,000 kg voor 20 stuks + 1,5% verlies = 18,270 kg"),
        "{dutch}"
    );

    let csv = crate::ingredient_needs_csv(&needs, &english()).unwrap();
    assert!(csv.contains("Tarwebloem;10410\r\n"), "{csv}");
}

#[test]
fn a_dough_without_loss_or_extra_reads_as_before() {
    let needs = ingredient_needs();
    let data = paper::needs(&needs, &english()).unwrap();
    assert_eq!(data["doughs"][0]["loss"], "");
    assert_eq!(data["builds"], serde_json::json!([]));
    let text = pdf::text(&pdf::layout(&pdf::NEEDS, &data).unwrap().0);
    assert!(!text.contains("loss"), "{text}");
    assert!(!text.contains("Preferments to build"), "{text}");
}

#[test]
fn one_piece_and_a_whole_percentage_read_naturally() {
    let mut needs = needs_with_loss_and_levain();
    needs.doughs[0].products[0].pieces = 1;
    needs.doughs[0].products[0].dough_g_per_piece = 18_000;
    let note = crate::needs::loss_note(&english(), &needs.doughs[0])
        .unwrap()
        .unwrap();
    assert_eq!(note, "18.000 kg for 1 piece + 1.5% loss = 18.270 kg");
    let whole = domain::DoughLoss::from_thousandths(2_000).unwrap();
    assert_eq!(crate::needs::loss_text(&english(), whole), "2");
}

#[test]
fn empty_ingredient_needs_say_so_and_the_pdf_is_stable() {
    let mut needs = ingredient_needs();
    needs.ingredients.clear();
    needs.doughs.clear();
    needs.missing.clear();
    let data = paper::needs(&needs, &dutch()).unwrap();
    let (document, _) = pdf::layout(&pdf::NEEDS, &data).unwrap();
    let text = pdf::text(&document);
    assert!(text.contains("Nog niets nodig."), "{text}");
    assert!(!text.contains("Geen recept"), "{text}");
    let t = dutch();
    let first = crate::ingredient_needs_pdf(&ingredient_needs(), &t).unwrap();
    assert!(first.starts_with(b"%PDF-"));
    assert_eq!(
        first,
        crate::ingredient_needs_pdf(&ingredient_needs(), &t).unwrap()
    );
}

#[test]
fn needs_after_the_deadline_name_their_batches() {
    let mut needs = ingredient_needs();
    needs.basis = Basis::Batches;
    needs.doughs[0].batch = Some(crate::batches::BatchCode {
        date: jiff::civil::date(2026, 10, 31),
        mix_no: 2,
    });
    let data = paper::needs(&needs, &dutch()).unwrap();
    assert_eq!(
        data["basis"],
        dutch().t("needs-basis-batches", None).unwrap()
    );
    assert_eq!(
        data["doughs"][0]["name"],
        "Batch 261031-2: Desem (versie 3)"
    );
    assert_eq!(data["doughs"][1]["name"], "Spelt (versie 1)");
}

#[test]
fn ingredient_needs_as_csv() {
    let mut needs = ingredient_needs();
    needs.missing[0].name = "Granola; groot".to_owned();
    let csv = crate::ingredient_needs_csv(&needs, &dutch()).unwrap();
    assert_eq!(
        csv,
        "\u{feff}Ingrediënt;Gram\r\n\
         Tarwebloem;6957\r\n\
         Water;5077\r\n\
         Zeezout;166\r\n\
         \"Niet meegeteld (geen recept): Granola; groot, 13 stuks\";\r\n"
    );
}

#[test]
fn an_ingredient_name_cannot_start_a_formula_in_the_csv() {
    let mut needs = ingredient_needs();
    needs.ingredients[0].ingredient.name = "=Tarwebloem".to_owned();
    let csv = crate::ingredient_needs_csv(&needs, &dutch()).unwrap();
    assert!(csv.contains("\r\n'=Tarwebloem;6957\r\n"), "{csv}");
}

#[test]
fn needs_with_only_products_without_recipe_list_them_instead_of_nothing() {
    let mut needs = ingredient_needs();
    needs.ingredients.clear();
    needs.doughs.clear();
    let data = paper::needs(&needs, &dutch()).unwrap();
    let (document, _) = pdf::layout(&pdf::NEEDS, &data).unwrap();
    let text = pdf::text(&document);
    assert!(!text.contains("Nog niets nodig."), "{text}");
    assert!(text.contains("Granola | 13 | geen recept"), "{text}");
    assert!(!text.contains("Ingrediënt"), "{text}");
}

#[test]
fn an_erased_customer_is_printed_as_deleted() {
    let mut list = pickup_list();
    let order = &mut list.slots[0].orders[0];
    order.customer_name = "-".to_owned();
    order.customer_phone = None;
    order.customer_erased = true;
    let data = paper::pickup(&list, &dutch()).unwrap();
    let printed = &data["slots"][0]["orders"][0];
    assert_eq!(printed["name"], "verwijderd");
    assert_eq!(printed["erased"], true);
    let (document, warnings) = pdf::layout(&pdf::PICKUP, &data).unwrap();
    assert_eq!(warnings, Vec::<String>::new());
    assert!(pdf::text(&document).contains("verwijderd"));
}

#[test]
fn erased_customers_come_last_in_a_slot() {
    let mut erased = order(1, "-", None, OrderStatus::Paid, &[("Desem", 1)]);
    erased.customer_erased = true;
    let mut orders = vec![
        erased,
        order(2, "Zoë Test", None, OrderStatus::Paid, &[("Desem", 1)]),
        order(3, "anna Test", None, OrderStatus::Paid, &[("Desem", 1)]),
    ];
    crate::pickup::sort_orders(&mut orders);
    let seqs: Vec<i32> = orders.iter().map(|o| o.number.seq).collect();
    assert_eq!(seqs, [3, 2, 1]);
}

/// Flour 100, water 72, salt 2 and a starter ingredient at 20% (100% hydration) fed with
/// the flour, for 20 pieces of 900 g (ADR 0071).
fn needs_with_a_fed_starter(fed: bool) -> IngredientNeeds {
    use std::collections::HashMap;

    use domain::{DoughLoss, IngredientId};
    use recipes::{Formula, IngredientRef, IngredientRole, Line, Part, Pct};

    let ingredient = |id: i64, name: &str, role, hydration: Option<u32>| IngredientRef {
        id: IngredientId::new(id),
        name: name.to_owned(),
        role,
        hydration: hydration.map(Pct::from_thousandths),
    };
    let line = |part, percent: u32| Line {
        pct: Pct::from_thousandths(percent * 1000),
        part: Part::Ingredient(part),
    };
    let flour = ingredient(1, "Tarwebloem", IngredientRole::Flour, None);
    let formula = Formula {
        lines: vec![
            line(flour.clone(), 100),
            line(ingredient(2, "Water", IngredientRole::Water, None), 72),
            line(ingredient(3, "Zeezout", IngredientRole::Other, None), 2),
            line(
                ingredient(4, "Desem", IngredientRole::Starter, Some(100_000)),
                20,
            ),
        ],
    };
    let products = vec![DoughProduct {
        product_id: ProductId::new(1),
        name: "Desem".to_owned(),
        pieces: 20,
        dough_g_per_piece: 900,
    }];
    let name = (None, "Desem".to_owned(), 3);
    let dough = Dough::weigh(&formula, 18_000, DoughLoss::NONE, name, products).unwrap();
    let flours = if fed {
        HashMap::from([(IngredientId::new(4), flour)])
    } else {
        HashMap::new()
    };
    IngredientNeeds {
        day: day(),
        basis: Basis::Recipes,
        ingredients: recipes::buying_list([&dough.grams], &flours),
        doughs: vec![dough],
        builds: Vec::new(),
        missing: Vec::new(),
    }
}

#[test]
fn a_starter_fed_with_a_flour_is_bought_as_flour_and_water() {
    let needs = needs_with_a_fed_starter(true);
    let data = paper::needs(&needs, &english()).unwrap();
    let (document, warnings) = pdf::layout(&pdf::NEEDS, &data).unwrap();
    assert_eq!(warnings, Vec::<String>::new());
    let text = pdf::text(&document);
    for line in [
        "Tarwebloem | 10.206 kg\nincludes 928 g for 1.856 kg Desem",
        "Water for Desem | 928 g",
        "Water | 6.680 kg",
        "Total | 18.000 kg",
    ] {
        assert!(text.contains(line), "{line}\n{text}");
    }
    assert!(!text.contains("Desem | 1.856 kg"), "{text}");

    let dutch = pdf::text(
        &pdf::layout(&pdf::NEEDS, &paper::needs(&needs, &dutch()).unwrap())
            .unwrap()
            .0,
    );
    assert!(
        dutch.contains("Tarwebloem | 10,206 kg\ninclusief 928 g voor 1,856 kg Desem"),
        "{dutch}"
    );

    let csv = crate::ingredient_needs_csv(&needs, &english()).unwrap();
    assert_eq!(
        csv,
        "\u{feff}Ingredient;Grams\r\nTarwebloem;10206\r\nWater;6680\r\nZeezout;186\r\nWater for Desem;928\r\n"
    );
}

#[test]
fn a_starter_without_a_flour_reads_as_before() {
    let needs = needs_with_a_fed_starter(false);
    let data = paper::needs(&needs, &english()).unwrap();
    assert!(
        data["ingredients"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i.get("note").is_none())
    );
    let csv = crate::ingredient_needs_csv(&needs, &english()).unwrap();
    assert_eq!(
        csv,
        "\u{feff}Ingredient;Grams\r\nDesem;1856\r\nTarwebloem;9278\r\nWater;6680\r\nZeezout;186\r\n"
    );
}

#[test]
fn a_note_and_a_sliced_line_are_on_the_pickup_paper_as_text() {
    let mut list = pickup_list();
    let order = &mut list.slots[0].orders[0];
    order.lines[0].sliced = true;
    order.note = Some("Ophalen door *Piet* #read(\"/a\")".to_owned());
    let data = paper::pickup(&list, &english()).unwrap();
    let printed = &data["slots"][0]["orders"][0];
    assert_eq!(printed["lines"][0], "2× Desem, sliced");
    assert_eq!(printed["note"], "Note: Ophalen door *Piet* #read(\"/a\")");
    assert!(data["slots"][0]["orders"][1].get("note").is_none());
    let (document, warnings) = pdf::layout(&pdf::PICKUP, &data).unwrap();
    assert_eq!(warnings, Vec::<String>::new());
    let text = pdf::text(&document);
    assert!(text.contains("2× Desem, sliced"), "{text}");
    assert!(text.contains("Note: Ophalen door *Piet*"), "{text}");
    assert!(text.contains("#read(\"/a\")"), "{text}");
}

#[test]
fn the_production_list_says_how_many_to_slice() {
    let mut list = production_list();
    list.products[0].sliced = 3;
    let data = paper::production(&list, &english()).unwrap();
    assert_eq!(data["products"][0]["name"], "Desem (3 to slice)");
    assert_eq!(data["products"][1]["name"], "Granola");
    assert_eq!(
        list.products[0].label(&dutch()).unwrap(),
        "Desem (waarvan 3 snijden)"
    );
    let (document, warnings) = pdf::layout(&pdf::PRODUCTION, &data).unwrap();
    assert_eq!(warnings, Vec::<String>::new());
    assert!(pdf::text(&document).contains("Desem (3 to slice)"));
}
