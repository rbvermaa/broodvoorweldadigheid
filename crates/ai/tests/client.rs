//! F20: the chat client against a fake OpenAI-compatible server.
#![forbid(unsafe_code)]

use std::time::Duration;

use ai::recipe::{self, RECIPE_PROMPT};
use ai::{Client, Config, Error, Image, Provider, RecipeExtract, RoleHint, Unit};
use serde_json::json;

#[path = "support/mock.rs"]
mod mock;

use mock::{MockServer, Reply};

async fn serve(replies: Vec<Reply>) -> (MockServer, Config) {
    let server = MockServer::start(replies).await;
    let config = Config {
        base_url: server.base_url().parse().unwrap(),
        model: "fake-vl".to_owned(),
        timeout: Duration::from_millis(500),
        api_key: None,
        label: None,
    };
    (server, config)
}

fn completion(content: &str) -> Reply {
    Reply::new(
        200,
        json!({
            "id": "chatcmpl-1",
            "object": "chat.completion",
            "model": "fake-vl-q4",
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": content },
                "finish_reason": "stop",
            }],
        })
        .to_string(),
    )
}

const GOOD: &str = r#"{
    "name": "Desembrood wit",
    "kind": "brood",
    "dough_weight_g": "1700",
    "lines": [
        {"text": "1000 g tarwebloem", "name": "tarwebloem", "amount": "1000", "unit": "g",
         "role_hint": "flour", "section": "Deeg"},
        {"text": "70% water", "name": "water", "amount": "70", "unit": "%",
         "role_hint": "water", "section": "Deeg"},
        {"text": "200 g desem", "name": "desem", "amount": "200", "unit": "g",
         "role_hint": "starter", "section": "Levain"},
        {"text": "snufje zout", "name": "zout", "amount": null, "unit": "other",
         "role_hint": "other", "section": null}
    ],
    "steps": ["Meng alles.", "Laat 12 uur rijzen."],
    "notes": null
}"#;

const PNG: &[u8] = b"png bytes";
const JPEG: &[u8] = b"jpeg bytes";

fn images() -> [Image<'static>; 2] {
    [
        Image {
            mime: "image/png",
            bytes: PNG,
        },
        Image {
            mime: "image/jpeg",
            bytes: JPEG,
        },
    ]
}

#[tokio::test]
async fn a_good_answer_is_parsed() {
    let (fake, config) = serve(vec![completion(GOOD)]).await;
    let client = Provider::from(Client::new(&config).unwrap());

    let reply = recipe::extract(&client, &images()).await.unwrap();

    assert!(reply.rejected.is_empty());
    assert_eq!(reply.raw, GOOD);
    assert_eq!(reply.model, "local:fake-vl-q4");
    let extract: RecipeExtract = reply.value;
    assert_eq!(extract.name, "Desembrood wit");
    assert_eq!(extract.kind.as_deref(), Some("brood"));
    assert_eq!(extract.dough_weight_g.as_deref(), Some("1700"));
    assert_eq!(extract.lines.len(), 4);
    assert_eq!(extract.lines[1].unit, Unit::Percent);
    assert_eq!(extract.lines[2].role_hint, RoleHint::Starter);
    assert_eq!(extract.lines[2].section.as_deref(), Some("Levain"));
    assert_eq!(extract.lines[3].amount, None);
    assert_eq!(extract.steps.len(), 2);
    assert_eq!(fake.requests().len(), 1);
}

#[tokio::test]
async fn the_request_carries_the_prompt_the_images_and_the_schema() {
    let (fake, config) = serve(vec![completion(GOOD)]).await;
    let client = Provider::from(Client::new(&config).unwrap());

    recipe::extract(&client, &images()).await.unwrap();

    let request = &fake.requests()[0];
    assert_eq!(request["model"], "fake-vl");
    assert_eq!(request["temperature"], 0);
    assert!(request["max_tokens"].as_u64().unwrap() > 0);
    assert_eq!(request["messages"].as_array().unwrap().len(), 2);
    assert_eq!(request["messages"][0]["role"], "system");
    assert_eq!(request["messages"][0]["content"], RECIPE_PROMPT);
    let content = request["messages"][1]["content"].as_array().unwrap();
    assert_eq!(content[0]["type"], "text");
    assert_eq!(content[1]["type"], "image_url");
    assert_eq!(
        content[1]["image_url"]["url"],
        "data:image/png;base64,cG5nIGJ5dGVz"
    );
    assert_eq!(
        content[2]["image_url"]["url"],
        "data:image/jpeg;base64,anBlZyBieXRlcw=="
    );
    assert_eq!(content.len(), 3);
    let format = &request["response_format"];
    assert_eq!(format["type"], "json_schema");
    assert_eq!(format["json_schema"]["name"], "recipe_extract");
    assert_eq!(format["json_schema"]["strict"], true);
    assert_eq!(
        format["json_schema"]["schema"],
        <RecipeExtract as ai::Output>::schema()
    );
}

#[tokio::test]
async fn broken_json_is_retried_once_with_the_reason() {
    let broken = "{\"name\": \"Desem";
    let (fake, config) = serve(vec![completion(broken), completion(GOOD)]).await;
    let client = Provider::from(Client::new(&config).unwrap());

    let reply = recipe::extract(&client, &images()).await.unwrap();

    assert_eq!(reply.value.name, "Desembrood wit");
    assert_eq!(reply.raw, GOOD);
    assert_eq!(reply.rejected.len(), 1);
    assert_eq!(reply.rejected[0].raw, broken);
    let requests = fake.requests();
    assert_eq!(requests.len(), 2);
    let first = requests[0]["messages"].as_array().unwrap();
    let retry = requests[1]["messages"].as_array().unwrap();
    assert_eq!(retry.len(), 4);
    assert_eq!(retry[..2], first[..]);
    assert_eq!(retry[2]["role"], "assistant");
    assert_eq!(retry[2]["content"], broken);
    assert_eq!(retry[3]["role"], "user");
    let feedback = retry[3]["content"].as_str().unwrap();
    assert!(feedback.contains(&reply.rejected[0].reason), "{feedback}");
    assert_eq!(
        requests[1]["response_format"],
        requests[0]["response_format"]
    );
}

#[tokio::test]
async fn broken_json_twice_is_an_error_with_both_outputs() {
    let (fake, config) = serve(vec![completion("not json"), completion("[1, 2]")]).await;
    let client = Provider::from(Client::new(&config).unwrap());

    let failure = recipe::extract(&client, &images()).await.unwrap_err();

    let Error::InvalidOutput { reason } = &failure.error else {
        panic!("expected invalid output, got {failure:?}");
    };
    assert_eq!(*reason, failure.rejected[1].reason);
    assert_eq!(
        failure.to_string(),
        format!("model output is invalid: {reason}")
    );
    let raws: Vec<&str> = failure.rejected.iter().map(|r| r.raw.as_str()).collect();
    assert_eq!(raws, ["not json", "[1, 2]"]);
    assert!(failure.rejected.iter().all(|r| !r.reason.is_empty()));
    assert_eq!(fake.requests().len(), 2);
}

#[tokio::test]
async fn a_server_error_on_the_retry_keeps_the_rejected_output() {
    let (_server, config) = serve(vec![
        completion("not json"),
        Reply::new(503, "loading model"),
    ])
    .await;
    let client = Provider::from(Client::new(&config).unwrap());

    let failure = recipe::extract(&client, &images()).await.unwrap_err();

    assert!(
        matches!(failure.error, Error::Status { status: 503, .. }),
        "{failure:?}"
    );
    assert_eq!(failure.rejected.len(), 1);
    assert_eq!(failure.rejected[0].raw, "not json");
}

fn last_reason(failure: &ai::Failure) -> &str {
    assert_eq!(failure.rejected.len(), 2);
    match &failure.error {
        Error::InvalidOutput { reason } => reason,
        other => panic!("expected invalid output, got {other:?}"),
    }
}

#[tokio::test]
async fn output_that_breaks_the_checks_counts_as_invalid() {
    let computed = GOOD.replace(r#""amount": "1000""#, r#""amount": "1.000,0""#);
    let (_server, config) = serve(vec![completion(&computed), completion(&computed)]).await;
    let client = Provider::from(Client::new(&config).unwrap());

    let error = recipe::extract(&client, &images()).await.unwrap_err();

    assert!(last_reason(&error).contains("not a decimal"), "{error:?}");
}

#[tokio::test]
async fn a_body_that_is_not_a_completion_counts_as_invalid() {
    let not_completion = Reply::new(200, "<html>proxy</html>");
    let no_message = Reply::new(200, json!({ "choices": [] }).to_string());
    let (_server, config) = serve(vec![not_completion, no_message]).await;
    let client = Provider::from(Client::new(&config).unwrap());

    let error = recipe::extract(&client, &images()).await.unwrap_err();

    assert!(last_reason(&error).contains("no message"), "{error:?}");
}

#[tokio::test]
async fn a_missing_model_name_falls_back_to_the_configured_one() {
    let answer = Reply::new(
        200,
        json!({ "choices": [{ "message": { "content": GOOD } }] }).to_string(),
    );
    let (_server, config) = serve(vec![answer]).await;
    let client = Provider::from(Client::new(&config).unwrap());

    let reply = recipe::extract(&client, &images()).await.unwrap();

    assert_eq!(reply.model, "local:fake-vl");
    assert_eq!(client.model(), "fake-vl");
}

#[tokio::test]
async fn a_slow_server_times_out() {
    let mut slow = completion(GOOD);
    slow.delay = Duration::from_secs(5);
    let (fake, config) = serve(vec![slow]).await;
    let client = Provider::from(Client::new(&config).unwrap());

    let error = recipe::extract(&client, &images()).await.unwrap_err();

    assert!(matches!(error.error, Error::Timeout), "{error:?}");
    assert!(error.rejected.is_empty());
    assert_eq!(fake.requests().len(), 1);
}

#[tokio::test]
async fn an_error_status_is_not_retried() {
    let failing = Reply::new(503, "loading model");
    let (fake, config) = serve(vec![failing]).await;
    let client = Provider::from(Client::new(&config).unwrap());

    let error = recipe::extract(&client, &images()).await.unwrap_err();

    assert!(
        matches!(&error.error, Error::Status { status: 503, body } if body == "loading model"),
        "{error:?}"
    );
    assert_eq!(fake.requests().len(), 1);
}

#[tokio::test]
async fn an_unreachable_server_is_an_http_error() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let config = Config {
        base_url: format!("http://{addr}").parse().unwrap(),
        model: "fake-vl".to_owned(),
        timeout: Duration::from_secs(5),
        api_key: None,
        label: None,
    };
    let client = Provider::from(Client::new(&config).unwrap());

    let error = recipe::extract(&client, &images()).await.unwrap_err();

    assert!(matches!(error.error, Error::Http(_)), "{error:?}");
}

fn roles(request: &serde_json::Value) -> Vec<&str> {
    request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["role"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn a_body_that_is_not_the_model_is_not_sent_back() {
    let (fake, config) = serve(vec![
        Reply::new(200, "<html>proxy</html>"),
        completion(GOOD),
    ])
    .await;
    let client = Provider::from(Client::new(&config).unwrap());

    let reply = recipe::extract(&client, &images()).await.unwrap();

    assert_eq!(reply.rejected[0].raw, "<html>proxy</html>");
    let retry = &fake.requests()[1];
    assert_eq!(roles(retry), ["system", "user", "user"]);
    assert!(!retry.to_string().contains("proxy"));
}

#[tokio::test]
async fn a_cut_off_answer_is_not_sent_back() {
    let cut = Reply::new(
        200,
        json!({
            "model": "fake-vl-q4",
            "choices": [{
                "message": { "role": "assistant", "content": "{\"name\": \"Desem" },
                "finish_reason": "length",
            }],
        })
        .to_string(),
    );
    let (fake, config) = serve(vec![cut, completion(GOOD)]).await;
    let client = Provider::from(Client::new(&config).unwrap());

    let reply = recipe::extract(&client, &images()).await.unwrap();

    assert_eq!(reply.rejected[0].reason, "the answer was cut off");
    let retry = &fake.requests()[1];
    assert_eq!(roles(retry), ["system", "user", "user"]);
    assert!(
        retry["messages"][2]["content"]
            .as_str()
            .unwrap()
            .contains("cut off")
    );
}

#[tokio::test]
async fn a_long_rejected_answer_is_not_sent_back() {
    let long = format!("{{\"name\": \"{}", "x".repeat(5000));
    let (fake, config) = serve(vec![completion(&long), completion(GOOD)]).await;
    let client = Provider::from(Client::new(&config).unwrap());

    let reply = recipe::extract(&client, &images()).await.unwrap();

    assert_eq!(reply.rejected[0].raw, long);
    assert_eq!(roles(&fake.requests()[1]), ["system", "user", "user"]);
}

fn rejects_format(what: &str) -> Reply {
    Reply::new(
        400,
        json!({ "error": { "message": format!("response_format type {what} is not supported") } })
            .to_string(),
    )
}

#[tokio::test]
async fn a_server_without_json_schema_gets_json_object_and_is_remembered() {
    let (fake, config) = serve(vec![
        rejects_format("json_schema"),
        completion(GOOD),
        completion(GOOD),
    ])
    .await;
    let client = Provider::from(Client::new(&config).unwrap());

    let reply = recipe::extract(&client, &images()).await.unwrap();

    assert!(
        reply.rejected.is_empty(),
        "a refused format is not an output"
    );
    let requests = fake.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0]["response_format"]["type"], "json_schema");
    assert_eq!(
        requests[1]["response_format"],
        json!({ "type": "json_object" })
    );
    let system = requests[1]["messages"][0]["content"].as_str().unwrap();
    assert!(system.starts_with(RECIPE_PROMPT));
    assert!(
        system.contains("\"role_hint\""),
        "the schema is in the prompt"
    );

    let again = Provider::from(Client::new(&config).unwrap());
    recipe::extract(&again, &images()).await.unwrap();
    let requests = fake.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(
        requests[2]["response_format"],
        json!({ "type": "json_object" })
    );
}

#[tokio::test]
async fn a_server_without_json_modes_gets_the_schema_in_the_prompt_only() {
    let (fake, config) = serve(vec![
        rejects_format("json_schema"),
        rejects_format("json_object"),
        completion(GOOD),
        completion(GOOD),
    ])
    .await;
    let client = Provider::from(Client::new(&config).unwrap());

    let reply = recipe::extract(&client, &images()).await.unwrap();

    assert_eq!(reply.value.name, "Desembrood wit");
    let requests = fake.requests();
    assert_eq!(requests.len(), 3);
    assert!(requests[2].get("response_format").is_none());
    let system = requests[2]["messages"][0]["content"].as_str().unwrap();
    assert!(system.contains("follows this JSON schema"), "{system}");

    recipe::extract(&client, &images()).await.unwrap();
    assert!(fake.requests()[3].get("response_format").is_none());
}

#[tokio::test]
async fn a_server_that_refuses_every_format_is_an_error() {
    let (fake, config) = serve(vec![
        rejects_format("json_schema"),
        rejects_format("json_object"),
        rejects_format("text"),
    ])
    .await;
    let client = Provider::from(Client::new(&config).unwrap());

    let failure = recipe::extract(&client, &images()).await.unwrap_err();

    assert!(
        matches!(failure.error, Error::Status { status: 400, .. }),
        "{failure:?}"
    );
    assert_eq!(fake.requests().len(), 3);
}

#[tokio::test]
async fn another_400_keeps_the_format() {
    let (fake, config) = serve(vec![Reply::new(400, "image too large")]).await;
    let client = Provider::from(Client::new(&config).unwrap());

    let failure = recipe::extract(&client, &images()).await.unwrap_err();

    assert!(matches!(failure.error, Error::Status { status: 400, .. }));
    assert_eq!(fake.requests().len(), 1);
}

#[tokio::test]
async fn a_lan_server_under_a_path_gets_no_authorization() {
    let server = MockServer::start_at("/llm/v1/chat/completions", vec![completion(GOOD)]).await;
    let config = Config {
        base_url: format!("{}/llm", server.base_url()).parse().unwrap(),
        model: "fake-vl".to_owned(),
        timeout: Duration::from_secs(5),
        api_key: None,
        label: None,
    };
    let client = Provider::from(Client::new(&config).unwrap());

    recipe::extract(&client, &images()).await.unwrap();

    let received = server.received();
    assert_eq!(received[0].target, "/llm/v1/chat/completions");
    assert!(!received[0].headers.contains_key("authorization"));
    assert!(!received[0].body.is_empty());
}

#[tokio::test]
async fn an_unrelated_400_that_echoes_the_request_does_not_change_the_format() {
    let echo = || {
        Reply::new(
            400,
            r#"{"detail": "image too large", "input": {"response_format": {"type": "json_schema"}}}"#,
        )
    };
    let (fake, config) = serve(vec![echo(), echo(), echo(), completion(GOOD)]).await;
    let client = Provider::from(Client::new(&config).unwrap());

    let failure = recipe::extract(&client, &images()).await.unwrap_err();
    assert!(matches!(failure.error, Error::Status { status: 400, .. }));
    assert!(fake.requests()[2].get("response_format").is_none());

    recipe::extract(&client, &images()).await.unwrap();
    assert_eq!(fake.requests()[3]["response_format"]["type"], "json_schema");
}
