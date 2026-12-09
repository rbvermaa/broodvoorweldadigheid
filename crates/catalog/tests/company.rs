#![forbid(unsafe_code)]

use std::collections::BTreeSet;

use catalog::company::KitchenMayContain;
use catalog::{Approval, Error, SourdoughDeadline, company};
use domain::{AiProvider, Allergen, Clock, StaffUserId};
use jiff::civil::time;
use sqlx::pool::PoolConnection;
use sqlx::{PgConnection, Postgres};
use testkit::FakeClock;

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn sourdough_deadline_defaults_to_20_00_two_days_before(mut conn: PoolConnection<Postgres>) {
    assert_eq!(
        company::sourdough_deadline(&mut conn).await.unwrap(),
        SourdoughDeadline {
            days_before: 2,
            at: time(20, 0, 0, 0),
        }
    );
    sqlx::query(
        "UPDATE company SET sourdough_deadline_days_before = 1, sourdough_deadline_time = '17:30'",
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    assert_eq!(
        company::sourdough_deadline(&mut conn).await.unwrap(),
        SourdoughDeadline {
            days_before: 1,
            at: time(17, 30, 0, 0),
        }
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn sourdough_deadline_days_are_limited(mut conn: PoolConnection<Postgres>) {
    for days in [-1_i16, 15] {
        let err = sqlx::query("UPDATE company SET sourdough_deadline_days_before = $1")
            .bind(days)
            .execute(&mut *conn)
            .await
            .unwrap_err();
        assert_eq!(
            err.as_database_error().and_then(|e| e.constraint()),
            Some("company_sourdough_deadline_days_before")
        );
    }
}

const BAKER: StaffUserId = StaffUserId::new(7);

async fn add_baker(conn: &mut PgConnection) {
    sqlx::query(
        "INSERT INTO staff_user (id, oidc_sub, name, role) OVERRIDING SYSTEM VALUE
         VALUES ($1, 'baker-fixture', 'Bakker', 'baker') ON CONFLICT (id) DO NOTHING",
    )
    .bind(BAKER.get())
    .execute(conn)
    .await
    .unwrap();
}

fn traces() -> BTreeSet<Allergen> {
    BTreeSet::from([Allergen::SesameSeeds, Allergen::Nuts])
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn kitchen_may_contain_starts_empty_and_unapproved(mut conn: PoolConnection<Postgres>) {
    assert_eq!(
        company::kitchen_may_contain(&mut conn).await.unwrap(),
        KitchenMayContain::default()
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn approving_the_kitchen_list_records_who_and_when(mut conn: PoolConnection<Postgres>) {
    let clock = FakeClock::new("2026-03-29T01:30:00.250Z".parse().unwrap());
    add_baker(&mut conn).await;
    let saved = company::set_kitchen_may_contain(&mut conn, &traces())
        .await
        .unwrap();
    assert_eq!(saved.allergens, traces());
    assert_eq!(saved.approval, None);

    let approved = company::approve_kitchen_may_contain(&mut conn, &traces(), BAKER, &clock)
        .await
        .unwrap();
    assert_eq!(
        approved.approval,
        Some(Approval {
            by: BAKER,
            at: clock.now(),
        })
    );
    assert_eq!(
        company::kitchen_may_contain(&mut conn).await.unwrap(),
        approved
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn an_empty_kitchen_list_can_be_approved(mut conn: PoolConnection<Postgres>) {
    let clock = FakeClock::new("2026-11-25T10:00:00Z".parse().unwrap());
    add_baker(&mut conn).await;
    let approved = company::approve_kitchen_may_contain(&mut conn, &BTreeSet::new(), BAKER, &clock)
        .await
        .unwrap();
    assert!(approved.approval.is_some());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn approving_a_stale_kitchen_list_is_refused(mut conn: PoolConnection<Postgres>) {
    let clock = FakeClock::new("2026-11-25T10:00:00Z".parse().unwrap());
    add_baker(&mut conn).await;
    company::set_kitchen_may_contain(&mut conn, &traces())
        .await
        .unwrap();
    let mut reviewed = traces();
    reviewed.remove(&Allergen::Nuts);
    assert!(matches!(
        company::approve_kitchen_may_contain(&mut conn, &reviewed, BAKER, &clock).await,
        Err(Error::AllergensChanged)
    ));
    assert_eq!(
        company::kitchen_may_contain(&mut conn)
            .await
            .unwrap()
            .approval,
        None
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn changing_the_kitchen_list_clears_its_approval(mut conn: PoolConnection<Postgres>) {
    let clock = FakeClock::new("2026-11-25T10:00:00Z".parse().unwrap());
    add_baker(&mut conn).await;
    company::approve_kitchen_may_contain(&mut conn, &BTreeSet::new(), BAKER, &clock)
        .await
        .unwrap();
    let changed = company::set_kitchen_may_contain(&mut conn, &traces())
        .await
        .unwrap();
    assert_eq!(changed.approval, None);

    company::approve_kitchen_may_contain(&mut conn, &traces(), BAKER, &clock)
        .await
        .unwrap();
    let same = company::set_kitchen_may_contain(&mut conn, &traces())
        .await
        .unwrap();
    assert!(
        same.approval.is_some(),
        "saving the same list keeps the approval"
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn any_writer_changing_the_kitchen_list_clears_its_approval(
    mut conn: PoolConnection<Postgres>,
) {
    let clock = FakeClock::new("2026-11-25T10:00:00Z".parse().unwrap());
    add_baker(&mut conn).await;
    company::approve_kitchen_may_contain(&mut conn, &BTreeSet::new(), BAKER, &clock)
        .await
        .unwrap();
    sqlx::query("UPDATE company SET may_contain = '{milk}'")
        .execute(&mut *conn)
        .await
        .unwrap();
    assert_eq!(
        company::kitchen_may_contain(&mut conn)
            .await
            .unwrap()
            .approval,
        None
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_same_kitchen_set_in_another_order_keeps_its_approval(
    mut conn: PoolConnection<Postgres>,
) {
    let clock = FakeClock::new("2026-11-25T10:00:00Z".parse().unwrap());
    add_baker(&mut conn).await;
    company::set_kitchen_may_contain(&mut conn, &traces())
        .await
        .unwrap();
    company::approve_kitchen_may_contain(&mut conn, &traces(), BAKER, &clock)
        .await
        .unwrap();
    sqlx::query("UPDATE company SET may_contain = '{sesame_seeds,nuts}'")
        .execute(&mut *conn)
        .await
        .unwrap();
    let kept = company::kitchen_may_contain(&mut conn).await.unwrap();
    assert_eq!(kept.allergens, traces());
    assert!(kept.approval.is_some(), "a reordered list is no change");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn other_company_changes_keep_the_kitchen_approval(mut conn: PoolConnection<Postgres>) {
    let clock = FakeClock::new("2026-11-25T10:00:00Z".parse().unwrap());
    add_baker(&mut conn).await;
    company::approve_kitchen_may_contain(&mut conn, &BTreeSet::new(), BAKER, &clock)
        .await
        .unwrap();
    sqlx::query("UPDATE company SET name = 'Andere naam'")
        .execute(&mut *conn)
        .await
        .unwrap();
    assert!(
        company::kitchen_may_contain(&mut conn)
            .await
            .unwrap()
            .approval
            .is_some()
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn database_refuses_a_bad_kitchen_list(mut conn: PoolConnection<Postgres>) {
    let constraint = |err: sqlx::Error| {
        err.as_database_error()
            .and_then(|e| e.constraint())
            .map(str::to_owned)
    };
    let err = sqlx::query("UPDATE company SET may_contain = '{gluten}'")
        .execute(&mut *conn)
        .await
        .unwrap_err();
    assert_eq!(
        constraint(err).as_deref(),
        Some("company_may_contain_check")
    );
    let err = sqlx::query("UPDATE company SET may_contain = '{milk,NULL}'")
        .execute(&mut *conn)
        .await
        .unwrap_err();
    assert_eq!(
        constraint(err).as_deref(),
        Some("company_may_contain_check")
    );
    let err = sqlx::query("UPDATE company SET may_contain_approved_at = now()")
        .execute(&mut *conn)
        .await
        .unwrap_err();
    assert_eq!(
        constraint(err).as_deref(),
        Some("company_may_contain_approval_complete")
    );
    let err = sqlx::query(
        "UPDATE company SET may_contain_approved_by = 999, may_contain_approved_at = now()",
    )
    .execute(&mut *conn)
    .await
    .unwrap_err();
    assert_eq!(
        constraint(err).as_deref(),
        Some("company_may_contain_approved_by_fkey")
    );
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_public_donation_page_is_off_until_switched_on(mut conn: PoolConnection<Postgres>) {
    assert!(!company::public_donations(&mut conn).await.unwrap());
    company::set_public_donations(&mut conn, true)
        .await
        .unwrap();
    assert!(company::public_donations(&mut conn).await.unwrap());
    company::set_public_donations(&mut conn, false)
        .await
        .unwrap();
    assert!(!company::public_donations(&mut conn).await.unwrap());
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_margin_threshold_is_40_percent_until_set_within_0_to_100(
    mut conn: PoolConnection<Postgres>,
) {
    let threshold = |pct| company::MarginThreshold::new(pct).unwrap();
    assert_eq!(
        company::margin_threshold(&mut conn).await.unwrap(),
        threshold(40)
    );
    assert_eq!(company::MarginThreshold::default(), threshold(40));
    for pct in [0, 55, 100] {
        company::set_margin_threshold(&mut conn, threshold(pct))
            .await
            .unwrap();
        assert_eq!(
            company::margin_threshold(&mut conn)
                .await
                .unwrap()
                .percent(),
            pct
        );
    }
    assert_eq!(company::MarginThreshold::new(-1), None);
    assert_eq!(company::MarginThreshold::new(101), None);
    let refused = sqlx::query("UPDATE company SET margin_threshold_pct = 101")
        .execute(&mut *conn)
        .await;
    assert!(refused.is_err(), "the database keeps it within 0-100 too");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_dough_loss_is_zero_until_set_within_0_to_10_percent(
    mut conn: PoolConnection<Postgres>,
) {
    let loss = |thousandths| domain::DoughLoss::from_thousandths(thousandths).unwrap();
    assert_eq!(
        company::dough_loss(&mut conn).await.unwrap(),
        domain::DoughLoss::NONE
    );
    for thousandths in [1_500, 10_000, 0] {
        company::set_dough_loss(&mut conn, loss(thousandths))
            .await
            .unwrap();
        assert_eq!(
            company::dough_loss(&mut conn).await.unwrap(),
            loss(thousandths)
        );
    }
    for refused in [-100, 10_100, 1_550] {
        let refused = sqlx::query("UPDATE company SET dough_loss_pct_x1000 = $1")
            .bind(refused)
            .execute(&mut *conn)
            .await;
        assert!(
            refused.is_err(),
            "the database keeps the range and step too"
        );
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_dough_target_is_25_and_friction_0_until_set(mut conn: PoolConnection<Postgres>) {
    use domain::{DoughTarget, Friction};
    assert_eq!(
        company::dough_target(&mut conn).await.unwrap(),
        DoughTarget::DEFAULT
    );
    assert_eq!(
        company::mixing_friction(&mut conn).await.unwrap(),
        Friction::NONE
    );
    let target = DoughTarget::from_tenths(265).unwrap();
    let friction = Friction::from_tenths(45).unwrap();
    company::set_dough_target(&mut conn, target).await.unwrap();
    company::set_mixing_friction(&mut conn, friction)
        .await
        .unwrap();
    assert_eq!(company::dough_target(&mut conn).await.unwrap(), target);
    assert_eq!(company::mixing_friction(&mut conn).await.unwrap(), friction);
    for (sql, value) in [
        ("UPDATE company SET dough_target_tenths_c = $1", 149),
        ("UPDATE company SET dough_target_tenths_c = $1", 351),
        ("UPDATE company SET mixing_friction_tenths_c = $1", -1),
        ("UPDATE company SET mixing_friction_tenths_c = $1", 301),
    ] {
        let refused = sqlx::query(sql).bind(value).execute(&mut *conn).await;
        assert!(refused.is_err(), "the database refuses {value} for {sql}");
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn every_kitchen_approval_is_logged_and_a_refused_one_is_not(
    mut conn: PoolConnection<Postgres>,
) {
    add_baker(&mut conn).await;
    let clock = FakeClock::new("2026-11-02T09:00:00Z".parse().unwrap());
    company::set_kitchen_may_contain(&mut conn, &traces())
        .await
        .unwrap();
    company::approve_kitchen_may_contain(&mut conn, &traces(), BAKER, &clock)
        .await
        .unwrap();
    assert!(
        company::approve_kitchen_may_contain(&mut conn, &BTreeSet::new(), BAKER, &clock)
            .await
            .is_err()
    );
    clock.set("2026-11-03T09:00:00Z".parse().unwrap());
    company::set_kitchen_may_contain(&mut conn, &BTreeSet::new())
        .await
        .unwrap();
    company::approve_kitchen_may_contain(&mut conn, &BTreeSet::new(), BAKER, &clock)
        .await
        .unwrap();

    let logged: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT actor, after::text, (at = '2026-11-03T09:00:00Z')::text FROM audit_log
        WHERE entity = 'company' AND entity_id = 1 AND action = 'may_contain_approved' ORDER BY id",
    )
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    assert_eq!(logged.len(), 2, "{logged:?}");
    assert_eq!(logged[0].0, "staff:7");
    assert_eq!(logged[0].1, r#"{"may_contain": ["nuts", "sesame_seeds"]}"#);
    assert_eq!(logged[1].1, r#"{"may_contain": []}"#);
    assert_eq!(logged[1].2, "true");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn recipe_import_reads_with_the_local_model_until_another_is_chosen(
    mut conn: PoolConnection<Postgres>,
) {
    assert_eq!(
        company::import_provider(&mut conn).await.unwrap(),
        AiProvider::Local
    );
    for provider in AiProvider::ALL {
        company::set_import_provider(&mut conn, provider)
            .await
            .unwrap();
        assert_eq!(company::import_provider(&mut conn).await.unwrap(), provider);
    }
    let refused = sqlx::query("UPDATE company SET import_provider = 'openai'")
        .execute(&mut *conn)
        .await;
    assert!(refused.is_err(), "the database knows the providers too");
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn drop_alerts_are_off_and_no_newsletter_link_is_set_at_first(
    mut conn: PoolConnection<Postgres>,
) {
    assert!(!company::drop_alerts(&mut conn).await.unwrap());
    assert_eq!(company::newsletter_url(&mut conn).await.unwrap(), None);
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_newsletter_link_is_stored_and_cleared(mut conn: PoolConnection<Postgres>) {
    let url = company::NewsletterUrl::parse(" https://nieuws.example.org/aanmelden?bron=shop ")
        .unwrap()
        .unwrap();
    company::set_newsletter_url(&mut conn, Some(&url))
        .await
        .unwrap();
    assert_eq!(
        company::newsletter_url(&mut conn).await.unwrap().as_deref(),
        Some("https://nieuws.example.org/aanmelden?bron=shop")
    );
    company::set_newsletter_url(&mut conn, None).await.unwrap();
    assert_eq!(company::newsletter_url(&mut conn).await.unwrap(), None);

    let err = sqlx::query("UPDATE company SET newsletter_url = 'http://nieuws.example.org'")
        .execute(&mut *conn)
        .await
        .unwrap_err();
    assert_eq!(
        err.as_database_error().and_then(|e| e.constraint()),
        Some("company_newsletter_url_check")
    );
}

#[test]
fn a_newsletter_link_is_https_with_a_host_name_or_empty() {
    use company::NewsletterUrl;
    assert_eq!(NewsletterUrl::parse("  ").unwrap(), None);
    for good in [
        "https://example.org",
        "https://nieuws.example.org/aanmelden",
        "https://example.org:8443/a?b=c#d",
    ] {
        assert_eq!(
            NewsletterUrl::parse(good).unwrap().unwrap().as_str(),
            good,
            "{good}"
        );
    }
    let long = format!("https://example.org/{}", "a".repeat(300));
    for bad in [
        "http://example.org",
        "HTTPS://example.org",
        "example.org",
        "//example.org",
        "javascript:alert(1)",
        "mailto:iemand@example.org",
        "https://",
        "https:///pad",
        "https://localhost",
        "https://iemand@example.org",
        "https://example..org",
        "https://-example.org",
        "https://example.org:poort",
        "https://example.org/a b",
        "https://example.org/\"onclick",
        "https://example.org/<script>",
        "https://exämple.org",
        long.as_str(),
    ] {
        assert!(NewsletterUrl::parse(bad).is_err(), "{bad}");
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn instagram_texts_start_as_the_defaults_and_blank_goes_back_to_them(
    mut conn: PoolConnection<Postgres>,
) {
    use company::InstagramText::{Examples, Instructions, Style};
    let texts = company::instagram_texts(&mut conn).await.unwrap();
    assert_eq!(texts.instructions, company::DEFAULT_INSTAGRAM_INSTRUCTIONS);
    assert_eq!(texts.style, company::DEFAULT_INSTAGRAM_STYLE);
    assert_eq!(texts.examples, "");
    assert!(texts.default_instructions && texts.default_style);
    assert!(texts.instructions.contains("Never invent"));
    assert!(texts.style.contains("No hashtags"));

    company::set_instagram_text(&mut conn, Instructions, "  Schrijf kort.  ")
        .await
        .unwrap();
    company::set_instagram_text(&mut conn, Style, "Vrolijk.")
        .await
        .unwrap();
    company::set_instagram_text(&mut conn, Examples, "Voorbeeld een.")
        .await
        .unwrap();
    let texts = company::instagram_texts(&mut conn).await.unwrap();
    assert_eq!(texts.instructions, "Schrijf kort.");
    assert_eq!(texts.style, "Vrolijk.");
    assert_eq!(texts.examples, "Voorbeeld een.");
    assert!(!texts.default_instructions && !texts.default_style);

    let default = company::DEFAULT_INSTAGRAM_STYLE.replace('\n', "\r\n");
    company::set_instagram_text(&mut conn, Style, &default)
        .await
        .unwrap();
    company::set_instagram_text(&mut conn, Examples, "Een.\r\n\r\nTwee.")
        .await
        .unwrap();
    let texts = company::instagram_texts(&mut conn).await.unwrap();
    assert!(
        texts.default_style,
        "the built-in text counts as the default"
    );
    assert_eq!(texts.examples, "Een.\n\nTwee.");

    for which in [Instructions, Style, Examples] {
        let long = "a".repeat(which.max_chars() + 1);
        assert!(matches!(
            company::set_instagram_text(&mut conn, which, &long).await,
            Err(Error::Invalid(_))
        ));
        company::set_instagram_text(&mut conn, which, " ")
            .await
            .unwrap();
    }
    let texts = company::instagram_texts(&mut conn).await.unwrap();
    assert_eq!(texts.instructions, company::DEFAULT_INSTAGRAM_INSTRUCTIONS);
    assert_eq!(texts.style, company::DEFAULT_INSTAGRAM_STYLE);
    assert_eq!(texts.examples, "");
}
