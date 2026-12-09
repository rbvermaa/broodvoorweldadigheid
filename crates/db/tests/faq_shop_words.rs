#![forbid(unsafe_code)]

use std::borrow::Cow;

use db::PgPool;
use sqlx::migrate::Migrator;

const MIGRATION: i64 = 2026_12_24_000100;

const QUESTIONS: [&str; 8] = [
    "Hoe bestel en betaal ik?",
    "Waar haal ik mijn brood op?",
    "Hoe weet ik welke allergenen erin zitten?",
    "Waar gaat mijn geld naartoe?",
    "Hoe werkt zelf je prijs kiezen?",
    "Kan ik mijn bestelling wijzigen of annuleren?",
    "Wat als ik mijn brood niet kan ophalen?",
    "Mag iemand anders mijn brood ophalen?",
];

async fn entries(pool: &PgPool) -> Vec<(String, String, i32, bool)> {
    sqlx::query_as(
        "SELECT question, answer_md, position, published FROM faq_entry ORDER BY position",
    )
    .fetch_all(pool)
    .await
    .expect("faq entries")
}

fn migrator(keep: impl Fn(i64) -> bool) -> Migrator {
    Migrator {
        migrations: Cow::Owned(
            db::MIGRATOR
                .iter()
                .filter(|m| keep(m.version))
                .cloned()
                .collect(),
        ),
        ..Migrator::DEFAULT
    }
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn the_faq_uses_the_shops_words_and_has_eight_questions(pool: PgPool) {
    let entries = entries(&pool).await;
    let questions: Vec<&str> = entries.iter().map(|e| e.0.as_str()).collect();
    assert_eq!(questions, QUESTIONS);
    for (index, (question, answer, position, published)) in entries.iter().enumerate() {
        assert_eq!(usize::try_from(*position).unwrap(), index, "{question}");
        assert!(published, "{question}");
        assert!(
            !answer.to_lowercase().contains("bakdag"),
            "{question}: {answer}"
        );
    }
    assert!(entries[0].1.contains("Kies in de shop een Bread Drop"));
    assert!(
        entries[3]
            .1
            .contains("Bij een Bread Drop voor een goed doel")
    );
    for index in [2, 5, 6, 7] {
        assert!(
            entries[index].1.contains("](/contact)"),
            "{}",
            entries[index].1
        );
    }
}

#[sqlx::test(migrations = false)]
async fn an_answer_staff_changed_and_a_question_they_added_are_left_alone(pool: PgPool) {
    migrator(|version| version < MIGRATION)
        .run(&pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE faq_entry SET answer_md = 'Onze eigen tekst over de bakdag.' WHERE position = 0",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("DELETE FROM faq_entry WHERE position = 2")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO faq_entry (question, answer_md, position, published)
         VALUES ('Mag iemand anders mijn brood ophalen?', 'Ja, dat mag.', 7, false)",
    )
    .execute(&pool)
    .await
    .unwrap();

    migrator(|version| version <= MIGRATION)
        .run(&pool)
        .await
        .unwrap();

    let entries = entries(&pool).await;
    let find = |question: &str| {
        entries
            .iter()
            .find(|e| e.0 == question)
            .unwrap_or_else(|| panic!("{question} missing"))
    };
    assert_eq!(find(QUESTIONS[0]).1, "Onze eigen tekst over de bakdag.");
    assert!(find(QUESTIONS[3]).1.contains("Bread Drop"));
    assert!(entries.iter().all(|e| e.0 != QUESTIONS[2]), "{entries:?}");
    let own = find(QUESTIONS[7]);
    assert_eq!((own.1.as_str(), own.2, own.3), ("Ja, dat mag.", 7, false));
    let positions: Vec<i32> = entries.iter().map(|e| e.2).collect();
    assert_eq!(positions, [0, 1, 3, 7, 8, 9, 10], "{entries:?}");
    assert_eq!(
        entries.iter().filter(|e| e.0 == QUESTIONS[7]).count(),
        1,
        "{entries:?}"
    );
}
