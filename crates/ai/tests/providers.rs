//! F20 (ADR 0061): Claude and Gemini against fake servers, the second OpenAI-compatible
//! endpoint, and choosing a provider from the environment. No test calls a real API.
#![forbid(unsafe_code)]

use std::time::Duration;

use ai::recipe::{self, RECIPE_PROMPT, RECIPE_USER_TEXT};
use ai::{
    AiProvider, ApiKey, CLAUDE_DEFAULT_MODEL, ClaudeConfig, Config, Error, GEMINI_DEFAULT_MODEL,
    GeminiConfig, Image, Output, Provider, Providers, RecipeExtract,
};
use serde_json::{Value, json};

#[path = "support/mock.rs"]
mod mock;

use mock::{MockServer, Reply};

const CLAUDE_KEY: &str = "sk-ant-test-0123456789";
const GEMINI_KEY: &str = "gm-test-0123456789";
const HETZNER_KEY: &str = "hz-test-0123456789";

const GOOD: &str = r#"{"name": "Desembrood", "kind": null, "dough_weight_g": "900",
    "lines": [{"text": "500 g tarwebloem", "name": "tarwebloem", "amount": "500",
               "unit": "g", "role_hint": "flour", "section": null}],
    "steps": ["Meng alles."], "notes": null}"#;

fn images() -> [Image<'static>; 2] {
    [
        Image {
            mime: "image/png",
            bytes: b"png bytes",
        },
        Image {
            mime: "image/jpeg",
            bytes: b"jpeg bytes",
        },
    ]
}

async fn claude(replies: Vec<Reply>) -> (MockServer, Provider) {
    let server = MockServer::start_at("/v1/messages", replies).await;
    let config = ClaudeConfig {
        base_url: server.base_url().parse().unwrap(),
        model: CLAUDE_DEFAULT_MODEL.to_owned(),
        api_key: ApiKey::new(CLAUDE_KEY).unwrap(),
        timeout: Duration::from_secs(5),
    };
    let providers = Providers {
        claude: Some(config),
        ..Providers::default()
    };
    let provider = providers.provider(AiProvider::Claude).unwrap().unwrap();
    (server, provider)
}

fn message(stop_reason: &str, content: &Value) -> Reply {
    message_from(CLAUDE_DEFAULT_MODEL, stop_reason, content)
}

fn message_from(model: &str, stop_reason: &str, content: &Value) -> Reply {
    Reply::new(
        200,
        json!({
            "id": "msg_1",
            "type": "message",
            "role": "assistant",
            "model": model,
            "content": content,
            "stop_reason": stop_reason,
            "stop_details": null,
            "usage": { "input_tokens": 10, "output_tokens": 20 },
        })
        .to_string(),
    )
}

/// A thinking block with its text left out, as Opus 5.5 returns by default, then the JSON.
fn answer(text: &str) -> Reply {
    message(
        "end_turn",
        &json!([
            { "type": "thinking", "thinking": "", "signature": "sig" },
            { "type": "text", "text": text },
        ]),
    )
}

#[tokio::test]
async fn the_claude_request_has_the_headers_images_and_output_config() {
    let (fake, provider) = claude(vec![answer(GOOD)]).await;

    recipe::extract(&provider, &images()).await.unwrap();

    let received = fake.received();
    assert_eq!(received.len(), 1);
    let headers = &received[0].headers;
    assert_eq!(received[0].target, "/v1/messages");
    assert_eq!(headers["x-api-key"], CLAUDE_KEY);
    assert_eq!(headers["anthropic-version"], "2026-10-21");
    assert_eq!(headers["anthropic-beta"], "server-side-fallback-2026-07-01");
    assert_eq!(headers["content-type"], "application/json");
    assert!(!headers.contains_key("authorization"));

    let body = &fake.requests()[0];
    assert_eq!(body["model"], "claude-opus-5-5");
    assert_eq!(body["max_tokens"], 16_000);
    assert_eq!(body["system"], RECIPE_PROMPT);
    assert_eq!(body["fallbacks"], "default");
    for absent in ["temperature", "top_p", "top_k", "thinking"] {
        assert!(body.get(absent).is_none(), "{absent} must not be sent");
    }
    let output_config = &body["output_config"];
    assert_eq!(output_config["effort"], "medium");
    assert_eq!(output_config["format"]["type"], "json_schema");
    assert_eq!(output_config["format"]["schema"], RecipeExtract::schema());

    let messages = body["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["role"], "user");
    let content = messages[0]["content"].as_array().unwrap();
    assert_eq!(content.len(), 3);
    assert_eq!(
        content[0],
        json!({ "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "cG5nIGJ5dGVz" } })
    );
    assert_eq!(content[1]["source"]["media_type"], "image/jpeg");
    assert_eq!(content[1]["source"]["data"], "anBlZyBieXRlcw==");
    assert_eq!(
        content[2],
        json!({ "type": "text", "text": RECIPE_USER_TEXT })
    );
}

/// Structured outputs only take objects with `additionalProperties: false` and no length
/// or number limits.
#[test]
fn the_schema_fits_structured_outputs() {
    fn walk(schema: &Value) {
        if let Some(object) = schema.as_object() {
            for banned in ["minLength", "maxLength", "minimum", "maximum", "multipleOf"] {
                assert!(!object.contains_key(banned), "{banned} in {schema}");
            }
            if object.get("type") == Some(&json!("object")) {
                assert_eq!(object["additionalProperties"], false, "{schema}");
            }
            object.values().for_each(walk);
        }
    }
    walk(&RecipeExtract::schema());
}

#[tokio::test]
async fn a_good_claude_answer_is_parsed_and_tagged() {
    let (_fake, provider) = claude(vec![answer(GOOD)]).await;

    let reply = recipe::extract(&provider, &images()).await.unwrap();

    assert_eq!(reply.value.name, "Desembrood");
    assert_eq!(reply.raw, GOOD);
    assert!(reply.rejected.is_empty());
    assert_eq!(reply.model, "claude:claude-opus-5-5");
    assert_eq!(provider.task_model(), "claude:claude-opus-5-5");
    assert_eq!(provider.kind(), AiProvider::Claude);
    assert_eq!(provider.model(), "claude-opus-5-5");
}

#[tokio::test]
async fn an_answer_from_the_fallback_model_names_that_model() {
    let content = json!([
        { "type": "fallback", "from": { "model": "claude-opus-5-5" }, "to": { "model": "claude-opus-5" } },
        { "type": "text", "text": GOOD },
    ]);
    let (_fake, provider) = claude(vec![message_from("claude-opus-5", "end_turn", &content)]).await;

    let reply = recipe::extract(&provider, &images()).await.unwrap();

    assert_eq!(reply.model, "claude:claude-opus-5");
}

#[tokio::test]
async fn a_refusal_is_a_typed_failure_without_a_retry() {
    let refusal = Reply::new(
        200,
        json!({
            "type": "message",
            "model": "claude-opus-5-5",
            "content": [],
            "stop_reason": "refusal",
            "stop_details": { "type": "refusal", "category": "cyber", "explanation": "x" },
        })
        .to_string(),
    );
    let (fake, provider) = claude(vec![refusal]).await;

    let failure = recipe::extract(&provider, &images()).await.unwrap_err();

    assert!(
        matches!(&failure.error, Error::Refused { category } if category.as_deref() == Some("cyber")),
        "{failure:?}"
    );
    assert_eq!(failure.to_string(), "the model refused to answer (cyber)");
    assert_eq!(failure.rejected.len(), 1, "the refusal is kept for audit");
    assert!(failure.rejected[0].raw.contains("\"refusal\""));
    assert_eq!(failure.rejected[0].reason, failure.to_string());
    assert_eq!(fake.requests().len(), 1);
}

#[tokio::test]
async fn hitting_max_tokens_is_a_typed_failure_without_a_parse() {
    let cut = message(
        "max_tokens",
        &json!([{ "type": "text", "text": "{\"name\": \"Desem" }]),
    );
    let (fake, provider) = claude(vec![cut]).await;

    let failure = recipe::extract(&provider, &images()).await.unwrap_err();

    assert!(matches!(failure.error, Error::CutOff), "{failure:?}");
    assert_eq!(
        failure.rejected.len(),
        1,
        "the cut-off answer is kept for audit"
    );
    assert!(failure.rejected[0].raw.contains("Desem"));
    assert_eq!(fake.requests().len(), 1);
}

#[tokio::test]
async fn bad_json_from_claude_is_retried_once_with_the_reason() {
    let broken = "{\"name\": \"Desem";
    let (fake, provider) = claude(vec![answer(broken), answer(GOOD)]).await;

    let reply = recipe::extract(&provider, &images()).await.unwrap();

    assert_eq!(reply.value.name, "Desembrood");
    assert_eq!(reply.rejected.len(), 1);
    assert_eq!(reply.rejected[0].raw, broken);
    let requests = fake.requests();
    assert_eq!(requests.len(), 2);
    let retry = requests[1]["messages"].as_array().unwrap();
    assert_eq!(retry.len(), 3);
    assert_eq!(retry[0], requests[0]["messages"][0]);
    assert_eq!(retry[1], json!({ "role": "assistant", "content": broken }));
    assert_eq!(retry[2]["role"], "user");
    let feedback = retry[2]["content"].as_str().unwrap();
    assert!(feedback.contains(&reply.rejected[0].reason), "{feedback}");
    assert!(requests[1].get("temperature").is_none());
}

#[tokio::test]
async fn a_rejected_answer_that_is_not_shown_again_adds_the_reason_to_the_question() {
    let long = format!("{{\"name\": \"{}", "x".repeat(5000));
    let (fake, provider) = claude(vec![answer(&long), answer(GOOD)]).await;

    recipe::extract(&provider, &images()).await.unwrap();

    let retry = &fake.requests()[1]["messages"];
    assert_eq!(retry.as_array().unwrap().len(), 1);
    let content = retry[0]["content"].as_array().unwrap();
    assert_eq!(content.len(), 4);
    assert!(
        content[3]["text"]
            .as_str()
            .unwrap()
            .starts_with("Your answer was rejected")
    );
}

#[tokio::test]
async fn a_claude_body_without_an_answer_counts_as_invalid() {
    let no_text = message("end_turn", &json!([{ "type": "thinking", "thinking": "" }]));
    let paused = message("pause_turn", &json!([]));
    let (_fake, provider) = claude(vec![no_text, paused]).await;

    let failure = recipe::extract(&provider, &images()).await.unwrap_err();

    assert!(matches!(failure.error, Error::InvalidOutput { .. }));
    assert!(failure.rejected[0].reason.contains("no text"));
    assert!(failure.rejected[1].reason.contains("pause_turn"));

    let (_fake, provider) = claude(vec![
        Reply::new(200, "<html>proxy</html>"),
        Reply::new(200, "[]"),
    ])
    .await;
    let failure = recipe::extract(&provider, &images()).await.unwrap_err();
    assert!(failure.rejected[0].reason.starts_with("not a message"));
}

fn assert_no_key(failure: &ai::Failure, key: &str) {
    assert!(!failure.to_string().contains(key), "{failure}");
    assert!(!format!("{failure:?}").contains(key), "{failure:?}");
    assert!(failure.to_string().contains("[redacted]"), "{failure}");
}

#[tokio::test]
async fn a_401_is_a_status_error_without_the_key() {
    let unauthorized = Reply::new(
        401,
        json!({
            "type": "error",
            "error": { "type": "authentication_error", "message": format!("invalid x-api-key {CLAUDE_KEY}") },
        })
        .to_string(),
    );
    let (fake, provider) = claude(vec![unauthorized]).await;

    let failure = recipe::extract(&provider, &images()).await.unwrap_err();

    assert!(
        matches!(&failure.error, Error::Status { status: 401, body } if body.contains("authentication_error")),
        "{failure:?}"
    );
    assert_no_key(&failure, CLAUDE_KEY);
    assert!(!format!("{provider:?}").contains(CLAUDE_KEY));
    assert_eq!(fake.requests().len(), 1);
}

async fn gemini(replies: Vec<Reply>) -> (MockServer, Provider) {
    let server = MockServer::start_at("/v1beta/openai/chat/completions", replies).await;
    let providers = Providers {
        gemini: Some(GeminiConfig {
            base_url: format!("{}/v1beta/openai/", server.base_url())
                .parse()
                .unwrap(),
            model: GEMINI_DEFAULT_MODEL.to_owned(),
            api_key: ApiKey::new(GEMINI_KEY).unwrap(),
            timeout: Duration::from_secs(5),
        }),
        ..Providers::default()
    };
    let provider = providers.provider(AiProvider::Gemini).unwrap().unwrap();
    (server, provider)
}

fn completion(model: &str, content: &str) -> Reply {
    Reply::new(
        200,
        json!({
            "model": model,
            "choices": [{ "message": { "role": "assistant", "content": content }, "finish_reason": "stop" }],
        })
        .to_string(),
    )
}

#[tokio::test]
async fn the_gemini_request_uses_the_openai_endpoint_with_a_bearer_key() {
    let (fake, provider) = gemini(vec![completion("gemini-4-hydrogen", GOOD)]).await;

    let reply = recipe::extract(&provider, &images()).await.unwrap();

    assert_eq!(reply.value.name, "Desembrood");
    assert_eq!(reply.model, "gemini:gemini-4-hydrogen");
    assert_eq!(provider.task_model(), "gemini:gemini-4-hydrogen");
    let received = fake.received();
    assert_eq!(received[0].target, "/v1beta/openai/chat/completions");
    assert_eq!(
        received[0].headers["authorization"],
        format!("Bearer {GEMINI_KEY}")
    );
    let body = &fake.requests()[0];
    assert_eq!(body["model"], "gemini-4-hydrogen");
    assert_eq!(body["messages"][0]["content"], RECIPE_PROMPT);
    assert_eq!(
        body["messages"][1]["content"][1]["image_url"]["url"],
        "data:image/png;base64,cG5nIGJ5dGVz"
    );
    assert_eq!(body["response_format"]["type"], "json_schema");
    assert_eq!(
        body["response_format"]["json_schema"]["schema"],
        RecipeExtract::schema()
    );
}

#[tokio::test]
async fn a_gemini_error_does_not_show_the_key() {
    let (_fake, provider) = gemini(vec![Reply::new(
        403,
        format!("{{\"error\": \"API key {GEMINI_KEY} not valid\"}}"),
    )])
    .await;

    let failure = recipe::extract(&provider, &images()).await.unwrap_err();

    assert!(matches!(failure.error, Error::Status { status: 403, .. }));
    assert_no_key(&failure, GEMINI_KEY);
}

#[tokio::test]
async fn a_hosted_openai_endpoint_gets_its_key_and_keeps_it_out_of_errors() {
    let server = MockServer::start(vec![
        completion("glm-5.3-flash", GOOD),
        Reply::new(401, format!("bad key {HETZNER_KEY}")),
    ])
    .await;
    let providers = Providers {
        local2: Some(Config {
            base_url: server.base_url().parse().unwrap(),
            model: "glm-5.3-flash".to_owned(),
            timeout: Duration::from_secs(5),
            api_key: ApiKey::new(HETZNER_KEY),
            label: Some("Hetzner".to_owned()),
        }),
        ..Providers::default()
    };
    let provider = providers.provider(AiProvider::Local2).unwrap().unwrap();

    let reply = recipe::extract(&provider, &images()).await.unwrap();
    assert_eq!(reply.model, "local2:glm-5.3-flash");
    assert_eq!(
        server.received()[0].headers["authorization"],
        format!("Bearer {HETZNER_KEY}")
    );

    let failure = recipe::extract(&provider, &images()).await.unwrap_err();
    assert_no_key(&failure, HETZNER_KEY);
}

#[tokio::test]
async fn a_server_on_the_lan_gets_no_authorization_header() {
    let server = MockServer::start(vec![completion("qwen", GOOD)]).await;
    let providers = Providers::from_vars(|name| match name {
        "AI_BASE_URL" => Some(server.base_url()),
        "AI_MODEL" => Some("qwen".to_owned()),
        _ => None,
    })
    .unwrap();
    let provider = providers.provider(AiProvider::Local).unwrap().unwrap();

    recipe::extract(&provider, &images()).await.unwrap();

    assert!(!server.received()[0].headers.contains_key("authorization"));
}

fn from(pairs: &[(&str, &str)]) -> Result<Providers, ai::ConfigError> {
    Providers::from_vars(|name| {
        pairs
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| (*value).to_owned())
    })
}

#[test]
fn nothing_set_means_no_provider() {
    let providers = from(&[]).unwrap();
    assert!(providers.configured().is_empty());
    assert_eq!(providers.pick(AiProvider::Local), None);
    for provider in AiProvider::ALL {
        assert!(providers.provider(provider).unwrap().is_none());
    }
}

#[test]
fn a_key_alone_sets_up_claude_or_gemini_with_the_default_model() {
    let providers = from(&[("ANTHROPIC_API_KEY", CLAUDE_KEY), ("GEMINI_API_KEY", " ")]).unwrap();
    let configured = providers.configured();
    assert_eq!(configured.len(), 1);
    assert_eq!(configured[0].provider, AiProvider::Claude);
    assert_eq!(configured[0].model, "claude-opus-5-5");
    assert_eq!(configured[0].label, None);
    assert_eq!(
        providers.pick(AiProvider::Local),
        Some(AiProvider::Claude),
        "the default falls back to one that is set up"
    );
    let claude = providers.claude.as_ref().unwrap();
    assert_eq!(claude.base_url.as_str(), "https://api.anthropic.com/");
    assert_eq!(claude.timeout, ai::DEFAULT_TIMEOUT);

    let providers = from(&[("GEMINI_API_KEY", GEMINI_KEY)]).unwrap();
    let gemini = providers.gemini.as_ref().unwrap();
    assert_eq!(gemini.model, "gemini-4-hydrogen");
    assert_eq!(
        gemini.base_url.as_str(),
        "https://generativelanguage.googleapis.com/v1beta/openai/"
    );
}

#[test]
fn every_provider_can_be_set_up_at_once() {
    let providers = from(&[
        ("AI_BASE_URL", "http://host.docker.internal:8081"),
        ("AI_MODEL", "qwen2.5-vl-7b"),
        ("AI2_BASE_URL", "https://inference.example/v1"),
        ("AI2_MODEL", "glm-5.3-flash"),
        ("AI2_API_KEY", HETZNER_KEY),
        ("AI2_LABEL", "Hetzner"),
        ("ANTHROPIC_API_KEY", CLAUDE_KEY),
        ("CLAUDE_MODEL", "claude-sonnet-5-5"),
        ("CLAUDE_TIMEOUT_SECS", "240"),
        ("GEMINI_API_KEY", GEMINI_KEY),
        ("GEMINI_MODEL", "gemini-4-neon"),
    ])
    .unwrap();
    let choices = providers.configured();
    assert_eq!(
        choices.iter().map(|c| c.provider).collect::<Vec<_>>(),
        AiProvider::ALL
    );
    assert_eq!(choices[1].label.as_deref(), Some("Hetzner"));
    assert_eq!(choices[0].label, None);
    assert_eq!(choices[2].model, "claude-sonnet-5-5");
    assert_eq!(choices[3].model, "gemini-4-neon");
    assert_eq!(
        providers.claude.as_ref().unwrap().timeout,
        Duration::from_secs(240)
    );
    assert_eq!(providers.pick(AiProvider::Gemini), Some(AiProvider::Gemini));
    let claude = providers.provider(AiProvider::Claude).unwrap().unwrap();
    assert_eq!(claude.task_model(), "claude:claude-sonnet-5-5");
    let local = providers.provider(AiProvider::Local).unwrap().unwrap();
    assert_eq!(local.task_model(), "local:qwen2.5-vl-7b");
    let debug = format!("{providers:?}");
    for key in [CLAUDE_KEY, GEMINI_KEY, HETZNER_KEY] {
        assert!(!debug.contains(key), "{debug}");
    }
}

#[test]
fn a_half_set_up_endpoint_or_a_bad_timeout_is_an_error() {
    assert_eq!(
        from(&[("AI2_BASE_URL", "http://x")]),
        Err(ai::ConfigError::Incomplete("AI2_BASE_URL", "AI2_MODEL"))
    );
    assert_eq!(
        from(&[
            ("ANTHROPIC_API_KEY", CLAUDE_KEY),
            ("CLAUDE_TIMEOUT_SECS", "0")
        ]),
        Err(ai::ConfigError::Timeout(
            "CLAUDE_TIMEOUT_SECS",
            "0".to_owned()
        ))
    );
    assert!(from(&[("GEMINI_API_KEY", GEMINI_KEY), ("GEMINI_TIMEOUT_SECS", "x")]).is_err());
}

#[test]
fn a_key_a_header_cannot_carry_is_an_error_that_names_only_the_variable() {
    for name in ["ANTHROPIC_API_KEY", "GEMINI_API_KEY"] {
        let error = from(&[(name, "sk-bad\u{7f}key")]).unwrap_err();
        assert_eq!(error, ai::ConfigError::ApiKey(name));
        assert!(!error.to_string().contains("sk-bad"));
    }
    let error = from(&[
        ("AI_BASE_URL", "http://x"),
        ("AI_MODEL", "m"),
        ("AI_API_KEY", "bad\u{7f}"),
    ])
    .unwrap_err();
    assert_eq!(error, ai::ConfigError::ApiKey("AI_API_KEY"));
}

/// A key a server writes with JSON escapes only appears once decoded; it is removed then.
#[tokio::test]
async fn a_key_in_json_escapes_is_removed_after_decoding() {
    let escaped = CLAUDE_KEY.replacen('s', "\\u0073", 1);
    let refusal = Reply::new(
        200,
        format!(
            r#"{{"model": "claude-opus-5-5", "content": [], "stop_reason": "refusal", "stop_details": {{"category": "{escaped}"}}}}"#
        ),
    );
    let (_fake, provider) = claude(vec![refusal]).await;
    let failure = recipe::extract(&provider, &images()).await.unwrap_err();
    assert!(matches!(failure.error, Error::Refused { .. }));
    assert_no_key(&failure, CLAUDE_KEY);
    assert!(
        failure
            .rejected
            .iter()
            .all(|r| !r.reason.contains(CLAUDE_KEY))
    );

    let echoed = || {
        Reply::new(
            200,
            format!(
                r#"{{"model": "claude-opus-5-5", "stop_reason": "end_turn", "content": [{{"type": "text", "text": "{escaped}"}}]}}"#
            ),
        )
    };
    let (_fake, provider) = claude(vec![echoed(), echoed()]).await;
    let failure = recipe::extract(&provider, &images()).await.unwrap_err();
    assert_eq!(failure.rejected.len(), 2);
    for rejected in &failure.rejected {
        assert!(!rejected.raw.contains(CLAUDE_KEY), "{rejected:?}");
        assert!(!rejected.reason.contains(CLAUDE_KEY), "{rejected:?}");
    }
    assert!(!failure.to_string().contains(CLAUDE_KEY));
}

fn redirect() -> Reply {
    Reply {
        location: Some("/elsewhere".to_owned()),
        ..Reply::new(307, "")
    }
}

#[tokio::test]
async fn no_provider_follows_a_redirect() {
    let (claude_server, claude) = claude(vec![redirect()]).await;
    let (gemini_server, gemini) = gemini(vec![redirect()]).await;
    let hosted_server = MockServer::start(vec![redirect()]).await;
    let hosted = Providers {
        local2: Some(Config {
            base_url: hosted_server.base_url().parse().unwrap(),
            model: "glm-5.3-flash".to_owned(),
            timeout: Duration::from_secs(5),
            api_key: ApiKey::new(HETZNER_KEY),
            label: None,
        }),
        ..Providers::default()
    }
    .provider(AiProvider::Local2)
    .unwrap()
    .unwrap();

    for (provider, server) in [
        (claude, claude_server),
        (gemini, gemini_server),
        (hosted, hosted_server),
    ] {
        let failure = recipe::extract(&provider, &images()).await.unwrap_err();
        assert!(
            matches!(failure.error, Error::Status { status: 307, .. }),
            "{:?}: {:?}",
            provider.kind(),
            failure.error
        );
        assert_eq!(server.received().len(), 1, "{:?}", provider.kind());
    }
}
