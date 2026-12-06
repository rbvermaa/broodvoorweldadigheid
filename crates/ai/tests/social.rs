//! ADR 0066: Instagram post drafts. The prompt, the request per provider, the checks on a
//! draft and its storage. No test calls a real API.
#![forbid(unsafe_code)]

use std::time::Duration;

use ai::social::{
    self, Attempt, Caption, CharityFact, Facts, MenuFact, NewDraft, PickupFact, Texts, Warning,
};
use ai::tasks::{self, Kind, Status};
use ai::{
    AiProvider, ApiKey, CLAUDE_DEFAULT_MODEL, ClaudeConfig, Client, Config, Error, Output,
    Provider, Providers,
};
use domain::BakeDayId;
use jiff::Timestamp;
use serde_json::json;
use sqlx::PgPool;
use testkit::FakeClock;

#[path = "support/mock.rs"]
mod mock;

use mock::{MockServer, Reply};

fn facts() -> Facts {
    Facts {
        bakery: "Brood voor Weldadigheid".to_owned(),
        bake_day: "zaterdag 12 december 2026".to_owned(),
        pickup: Some(PickupFact {
            day: "zaterdag 12 december 2026".to_owned(),
            from: "11:00".to_owned(),
            until: "12:00".to_owned(),
            place: "De Proef".to_owned(),
            address: "Voorbeeldlaan 1,\nFrederiksoord".to_owned(),
        }),
        deadline: Some("donderdag 10 december 2026, 22:00".to_owned()),
        menu: vec![
            MenuFact {
                name: "Desem wit".to_owned(),
                description: "Tarwe en\neen beetje rogge".to_owned(),
                weight_g: Some(800),
                price: "€ 6,50".to_owned(),
            },
            MenuFact {
                name: "Speltbrood".to_owned(),
                description: String::new(),
                weight_g: None,
                price: "€ 7,25".to_owned(),
            },
        ],
        charity: Some(CharityFact {
            name: "Voedselbank Voorbeeld".to_owned(),
            text: "Eten voor wie het nodig heeft.".to_owned(),
        }),
    }
}

const TEXTS: Texts<'static> = Texts {
    instructions: "Write a caption. Never invent facts.",
    style: "Short. No hashtags.",
    examples: "",
};

const FIRST: Attempt<'static> = Attempt {
    earlier: &[],
    hint: "",
};

#[test]
fn the_facts_are_always_in_the_prompt_after_the_owners_texts() {
    let prompt = social::prompt(TEXTS, &facts(), FIRST);
    assert_eq!(
        prompt.system,
        "Write a caption. Never invent facts.\n\nStyle of the posts:\nShort. No hashtags."
    );
    let block = facts().block();
    assert!(prompt.user.starts_with(&block), "{}", prompt.user);
    for line in [
        "- Bakery: Brood voor Weldadigheid\n",
        "- Bake day: zaterdag 12 december 2026\n",
        "- Pickup: zaterdag 12 december 2026, between 11:00 and 12:00, at De Proef \
         (Voorbeeldlaan 1, Frederiksoord)\n",
        "- Order deadline: donderdag 10 december 2026, 22:00\n",
        "  - Desem wit; Tarwe en een beetje rogge; 800 g; € 6,50\n",
        "  - Speltbrood; € 7,25\n",
        "- Charity: Voedselbank Voorbeeld; Eten voor wie het nodig heeft.\n",
        "link is in the Instagram bio",
    ] {
        assert!(block.contains(line), "{line}\n{block}");
    }
    assert!(!block.contains("\n\n"), "one block without blank lines");
    assert!(prompt.user.ends_with("Write the caption now, in Dutch."));
    assert!(!prompt.user.contains("Earlier draft"));
    assert!(!prompt.user.contains("baker's wish"));

    let stored = prompt.stored();
    assert!(stored.contains(&prompt.system) && stored.contains(&prompt.user));
    let chat = prompt.chat();
    assert!(chat.contains(&block) && chat.ends_with("Answer with only the caption text."));
}

#[test]
fn a_drop_without_pickup_deadline_menu_or_charity_says_so() {
    let bare = Facts {
        pickup: None,
        deadline: None,
        menu: Vec::new(),
        charity: None,
        ..facts()
    };
    let block = bare.block();
    for line in [
        "- Pickup: not set yet; do not mention a pickup time or place\n",
        "- Order deadline: none; do not mention one\n",
        "- Menu: not set yet; do not name any bread\n",
        "- Charity: none this time; do not name a charity\n",
    ] {
        assert!(block.contains(line), "{line}\n{block}");
    }
}

#[test]
fn examples_earlier_drafts_and_the_hint_are_added_when_there() {
    let earlier: Vec<String> = (1..=5).map(|n| format!("Concept nummer {n}.")).collect();
    let prompt = social::prompt(
        Texts {
            examples: "Voorbeeldpost een.\n\nVoorbeeldpost twee.",
            ..TEXTS
        },
        &facts(),
        Attempt {
            earlier: &earlier,
            hint: "  korter,\nen noem het doel eerst ",
        },
    );
    assert!(prompt.system.ends_with(
        "Example posts in this style. Copy their tone, never their facts:\nVoorbeeldpost \
         een.\n\nVoorbeeldpost twee."
    ));
    assert!(prompt.user.contains("Write a clearly different one"));
    for shown in &earlier[..social::MAX_EARLIER] {
        assert!(prompt.user.contains(shown), "{shown}");
    }
    for hidden in &earlier[social::MAX_EARLIER..] {
        assert!(!prompt.user.contains(hidden), "{hidden}");
    }
    assert!(
        prompt
            .user
            .contains("The baker's wish for this draft: korter, en noem het doel eerst\n")
    );

    let other = social::prompt(
        TEXTS,
        &facts(),
        Attempt {
            earlier: &earlier[..1],
            hint: "",
        },
    );
    let angle = |user: &str| {
        user.lines()
            .find(|line| line.starts_with("For this draft: "))
            .map(str::to_owned)
    };
    let first = social::prompt(TEXTS, &facts(), FIRST);
    assert!(angle(&first.user).is_some());
    assert_ne!(angle(&first.user), angle(&other.user));
}

fn completion(content: &str) -> Reply {
    Reply::new(
        200,
        json!({
            "model": "fake-q4",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": content },
                "finish_reason": "stop",
            }],
        })
        .to_string(),
    )
}

async fn local(replies: Vec<Reply>) -> (MockServer, Provider) {
    let server = MockServer::start(replies).await;
    let config = Config {
        base_url: server.base_url().parse().unwrap(),
        model: "fake".to_owned(),
        timeout: Duration::from_millis(500),
        api_key: None,
        label: None,
    };
    (server, Provider::from(Client::new(&config).unwrap()))
}

const GOOD: &str = r#"{"caption": "Zaterdag bak ik weer.\n\nBestellen via de link in bio."}"#;

#[tokio::test]
async fn the_request_has_the_prompt_no_images_a_temperature_and_the_caption_schema() {
    let (fake, provider) = local(vec![completion(GOOD)]).await;
    let prompt = social::prompt(TEXTS, &facts(), FIRST);

    let reply = social::draft(&provider, &prompt).await.unwrap();

    assert_eq!(
        reply.value.caption,
        "Zaterdag bak ik weer.\n\nBestellen via de link in bio."
    );
    assert_eq!(reply.model, "local:fake-q4");
    assert_eq!(social::caption_of(&reply.raw), Some(reply.value.caption));
    let request = &fake.requests()[0];
    assert_eq!(request["temperature"], 0.9);
    assert_eq!(request["messages"][0]["content"], prompt.system);
    let content = request["messages"][1]["content"].as_array().unwrap();
    assert_eq!(content.len(), 1, "text only");
    assert_eq!(content[0]["text"], prompt.user);
    let format = &request["response_format"];
    assert_eq!(format["json_schema"]["name"], "instagram_caption");
    assert_eq!(format["json_schema"]["schema"], Caption::schema());
}

#[tokio::test]
async fn an_empty_or_broken_caption_is_asked_again_once_and_then_fails() {
    let (fake, provider) = local(vec![completion(r#"{"caption": "  "}"#), completion(GOOD)]).await;
    let prompt = social::prompt(TEXTS, &facts(), FIRST);
    let reply = social::draft(&provider, &prompt).await.unwrap();
    assert_eq!(reply.rejected.len(), 1);
    assert_eq!(reply.rejected[0].reason, "the caption is empty");
    assert_eq!(fake.requests().len(), 2);

    let (fake, provider) = local(vec![
        completion("Hier is je post!"),
        completion(r#"{"caption": ""}"#),
    ])
    .await;
    let failure = social::draft(&provider, &prompt).await.unwrap_err();
    assert!(matches!(failure.error, Error::InvalidOutput { .. }));
    assert_eq!(failure.rejected.len(), 2);
    assert_eq!(fake.requests().len(), 2);
    assert_eq!(social::caption_of("Hier is je post!"), None);
    assert_eq!(social::caption_of(r#"{"caption": " "}"#), None);
}

#[tokio::test]
async fn claude_gets_no_temperature() {
    let message = json!({
        "id": "msg_1",
        "type": "message",
        "role": "assistant",
        "model": CLAUDE_DEFAULT_MODEL,
        "content": [{ "type": "text", "text": GOOD }],
        "stop_reason": "end_turn",
        "stop_details": null,
        "usage": { "input_tokens": 10, "output_tokens": 20 },
    });
    let server =
        MockServer::start_at("/v1/messages", vec![Reply::new(200, message.to_string())]).await;
    let providers = Providers {
        claude: Some(ClaudeConfig {
            base_url: server.base_url().parse().unwrap(),
            model: CLAUDE_DEFAULT_MODEL.to_owned(),
            api_key: ApiKey::new("sk-ant-test-0123456789").unwrap(),
            timeout: Duration::from_secs(5),
        }),
        ..Providers::default()
    };
    let provider = providers.provider(AiProvider::Claude).unwrap().unwrap();
    let prompt = social::prompt(TEXTS, &facts(), FIRST);

    let reply = social::draft(&provider, &prompt).await.unwrap();

    assert!(reply.value.caption.starts_with("Zaterdag bak ik weer."));
    let request = &server.requests()[0];
    for absent in ["temperature", "top_p", "top_k"] {
        assert!(request.get(absent).is_none(), "{absent}");
    }
    assert_eq!(
        server.received()[0]
            .headers
            .get("x-api-key")
            .map(String::as_str),
        Some("sk-ant-test-0123456789")
    );
}

#[test]
fn a_draft_that_keeps_to_the_facts_gets_no_warning() {
    let block = facts().block();
    let caption = "Zaterdag 12 december bak ik weer Desem wit (800 g).\n\nDe opbrengst gaat naar \
                   Voedselbank Voorbeeld.\n\nBestellen kan tot donderdagavond 22:00 via de \
                   website (link in bio), ophalen op zaterdag tussen 11:00 en 12 uur, bij De \
                   Proef. Met dank aan @een.bakker 🙏";
    assert_eq!(social::check(caption, &block, true), []);
}

#[test]
fn a_draft_is_checked_for_links_hashtags_unknown_times_and_days_and_length() {
    let block = facts().block();
    assert_eq!(
        social::check("Bestel op voorbeeld.nl/drops", &block, true),
        [Warning::Url]
    );
    assert_eq!(
        social::check("Vers brood #zuurdesem", &block, true),
        [Warning::Hashtag]
    );
    assert_eq!(social::check("Vers brood #zuurdesem", &block, false), []);
    assert_eq!(social::check("Brood nr. # 1", &block, true), []);
    assert_eq!(
        social::check("Ophalen tussen 10:30 en 12:00, of om 9 uur.", &block, true),
        [
            Warning::UnknownTime("10:30".to_owned()),
            Warning::UnknownTime("9:00".to_owned())
        ]
    );
    assert_eq!(
        social::check(
            "Bestellen tot vrijdagavond, ophalen zaterdag.",
            &block,
            true
        ),
        [Warning::UnknownDay("vrijdag".to_owned())]
    );
    assert_eq!(
        social::check("Op 13 december en in januari bak ik weer.", &block, true),
        [
            Warning::UnknownDay("13 december".to_owned()),
            Warning::UnknownDay("januari".to_owned())
        ]
    );
    assert_eq!(
        social::check("Op 5 januari bak ik weer.", &block, true),
        [Warning::UnknownDay("5 januari".to_owned())]
    );
    let long = "a".repeat(social::MAX_CAPTION_CHARS + 1);
    assert_eq!(
        social::check(&long, &block, true),
        [Warning::TooLong(social::MAX_CAPTION_CHARS + 1)]
    );
    assert_eq!(
        social::check(&"é".repeat(social::MAX_CAPTION_CHARS), &block, true),
        []
    );
}

#[test]
fn the_style_decides_whether_hashtags_get_a_warning() {
    assert!(social::forbids_hashtags(
        "Kort.\n- No hashtags. Geen emoji."
    ));
    assert!(social::forbids_hashtags("Schrijf zonder hashtags"));
    assert!(social::forbids_hashtags("Geen hashtags."));
    assert!(!social::forbids_hashtags("Eindig met drie hashtags."));
}

#[sqlx::test(migrator = "db::MIGRATOR")]
async fn drafts_are_kept_per_drop_newest_first_with_prompt_output_and_model(pool: PgPool) {
    let clock = FakeClock::new("2026-12-06T09:00:00Z".parse::<Timestamp>().unwrap());
    let mut conn = pool.acquire().await.unwrap();
    let day = bake_day_on(&pool, "2026-12-12").await;
    let prompt = social::prompt(TEXTS, &facts(), FIRST);
    let block = facts().block();
    let new = NewDraft {
        day,
        model: "local:fake",
        prompt: &prompt,
        facts: &block,
        no_hashtags: true,
        hint: "",
        staff_user_id: None,
    };
    let first = social::create(&mut conn, &clock, &new).await.unwrap();
    let second = social::create(
        &mut conn,
        &clock,
        &NewDraft {
            hint: "korter",
            ..new
        },
    )
    .await
    .unwrap();
    tasks::claim(&mut conn, &clock, first).await.unwrap();
    tasks::finish(&mut conn, &clock, first, "local:fake-q4", GOOD, &[])
        .await
        .unwrap();

    let drafts = social::for_day(&mut conn, day).await.unwrap();
    assert_eq!(drafts.len(), 2);
    assert_eq!(drafts[0].task.id, second);
    assert_eq!(drafts[0].hint, "korter");
    assert_eq!(drafts[0].task.status, Status::Pending);
    assert_eq!(drafts[0].caption(), None);
    assert_eq!(drafts[1].task.id, first);
    assert_eq!(drafts[1].task.kind, Kind::InstagramPost);
    assert_eq!(drafts[1].task.model, "local:fake");
    assert_eq!(drafts[1].task.prompt, prompt.stored());
    assert_eq!(
        drafts[1].task.answered_model.as_deref(),
        Some("local:fake-q4")
    );
    assert_eq!(drafts[1].facts, block);
    let caption = drafts[1].caption().unwrap();
    assert!(caption.starts_with("Zaterdag bak ik weer."));
    assert_eq!(drafts[1].warnings(&caption), []);
    assert_eq!(
        drafts[1].warnings("Kom om 10:30 #brood"),
        [Warning::Hashtag, Warning::UnknownTime("10:30".to_owned())]
    );

    let other = bake_day_on(&pool, "2026-12-19").await;
    assert!(social::for_day(&mut conn, other).await.unwrap().is_empty());
    let long = "a".repeat(social::MAX_HINT_CHARS + 1);
    assert!(
        social::create(&mut conn, &clock, &NewDraft { hint: &long, ..new })
            .await
            .is_err()
    );
    assert_eq!(social::for_day(&mut conn, day).await.unwrap().len(), 2);
}

async fn bake_day_on(pool: &PgPool, date: &str) -> BakeDayId {
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO bake_day (date, bake_starts_at, cutoff_at)
        VALUES ($1::date, now(), now()) RETURNING id",
    )
    .bind(date)
    .fetch_one(pool)
    .await
    .unwrap();
    BakeDayId::new(id)
}
