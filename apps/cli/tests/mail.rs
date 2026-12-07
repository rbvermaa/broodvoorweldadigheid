#![forbid(unsafe_code)]

use std::process::ExitCode;

use clap::Parser;
use cli::{Cli, Error, execute};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

/// A one-connection SMTP server on 127.0.0.1 that answers RCPT with `rcpt_reply` and
/// returns everything the client said.
async fn fake_relay(rcpt_reply: &'static str) -> (u16, JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let (read, mut write) = socket.into_split();
        let mut lines = BufReader::new(read).lines();
        let mut said = String::new();
        let mut in_data = false;
        write.write_all(b"220 fake ESMTP\r\n").await.unwrap();
        while let Some(line) = lines.next_line().await.unwrap() {
            said.push_str(&line);
            said.push('\n');
            let reply = if in_data {
                if line != "." {
                    continue;
                }
                in_data = false;
                "250 queued"
            } else {
                let command = line.get(..4).unwrap_or_default().to_ascii_uppercase();
                match command.as_str() {
                    "EHLO" | "HELO" | "MAIL" => "250 OK",
                    "RCPT" => rcpt_reply,
                    "DATA" => {
                        in_data = true;
                        "354 go ahead"
                    }
                    _ => "500 what",
                }
            };
            write
                .write_all(format!("{reply}\r\n").as_bytes())
                .await
                .unwrap();
            if reply.starts_with("250 queued") || !reply.starts_with(['2', '3']) {
                break;
            }
        }
        said
    });
    (port, server)
}

const NOW: &str = "2026-12-07T09:30:00Z";

fn mail_test(port: u16, to: &str) -> cli::Command {
    mail_test_with(port, to, "bakkerij@example.org")
}

/// Every setting is given, so none comes from the environment the tests run in.
fn mail_test_with(port: u16, to: &str, contact: &str) -> cli::Command {
    Cli::try_parse_from([
        "cli",
        "mail",
        "test",
        "--to",
        to,
        "--smtp-host",
        "127.0.0.1",
        "--smtp-port",
        &port.to_string(),
        "--smtp-tls",
        "none",
        "--mail-from",
        "Brood voor Weldadigheid <no-reply@broodvoorweldadigheid.nl>",
        "--bakery-contact-email",
        contact,
        "--smtp-username",
        "",
        "--smtp-password-file",
        "",
    ])
    .expect("valid arguments")
    .command
}

#[tokio::test]
async fn mail_test_sends_one_dutch_message_from_mail_from_through_the_relay() {
    let (port, relay) = fake_relay("250 OK").await;
    let now: jiff::Timestamp = NOW.parse().unwrap();
    let code = execute(mail_test(port, "owner@example.org"), now)
        .await
        .expect("sent");
    assert_eq!(code, ExitCode::SUCCESS);
    let said = relay.await.unwrap();
    assert!(
        said.contains("MAIL FROM:<no-reply@broodvoorweldadigheid.nl>"),
        "{said}"
    );
    assert!(said.contains("RCPT TO:<owner@example.org>"), "{said}");
    assert_eq!(said.matches("RCPT TO:").count(), 1, "{said}");
    assert!(
        said.contains("Subject: Testmail van Brood voor Weldadigheid"),
        "{said}"
    );
    assert!(said.contains("Dit is een testmail."), "{said}");
    assert!(
        said.contains(&format!(
            "Message-ID: <mail-test-{}@broodvoorweldadigheid.nl>",
            now.as_nanosecond()
        )),
        "{said}"
    );
    assert!(
        said.contains("Reply-To: \"Brood voor Weldadigheid\" <bakkerij@example.org>"),
        "{said}"
    );
    assert!(!said.contains("List-Unsubscribe"), "{said}");
}

#[tokio::test]
async fn mail_test_without_a_contact_address_sends_no_reply_to() {
    let (port, relay) = fake_relay("250 OK").await;
    let command = mail_test_with(port, "owner@example.org", "");
    let code = execute(command, NOW.parse().unwrap()).await.expect("sent");
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(!relay.await.unwrap().contains("Reply-To:"));
}

#[tokio::test]
async fn mail_test_reports_the_reply_of_the_relay() {
    let (port, relay) = fake_relay("550 5.7.1 sender not allowed").await;
    let error = execute(mail_test(port, "owner@example.org"), NOW.parse().unwrap())
        .await
        .expect_err("refused");
    relay.await.unwrap();
    assert!(matches!(error, Error::Mail(_)), "{error:?}");
    let message = error.to_string();
    assert!(
        message.starts_with(&format!(
            "the relay 127.0.0.1:{port} did not take the test email: "
        )),
        "{message}"
    );
    assert!(message.contains("5.7.1 sender not allowed"), "{message}");
}

#[tokio::test]
async fn mail_test_refuses_a_bad_recipient_before_it_connects() {
    let error = execute(mail_test(1, "owner"), NOW.parse().unwrap())
        .await
        .expect_err("bad address");
    assert_eq!(error.to_string(), "\"owner\" is not an email address");
}

#[tokio::test]
async fn mail_test_needs_the_smtp_settings() {
    let no_host = Cli::try_parse_from([
        "cli",
        "mail",
        "test",
        "--to",
        "owner@example.org",
        "--smtp-host",
        "",
    ])
    .expect("valid arguments")
    .command;
    let error = execute(no_host, NOW.parse().unwrap())
        .await
        .expect_err("no relay");
    assert_eq!(error.to_string(), "SMTP_HOST is not set");

    let half = Cli::try_parse_from([
        "cli",
        "mail",
        "test",
        "--to",
        "owner@example.org",
        "--smtp-host",
        "smtp.example.org",
        "--smtp-username",
        "bakker",
        "--smtp-password-file",
        "",
        "--mail-from",
        "bakker@example.org",
    ])
    .expect("valid arguments")
    .command;
    let error = execute(half, NOW.parse().unwrap())
        .await
        .expect_err("half a login");
    assert_eq!(
        error.to_string(),
        "SMTP_USERNAME and SMTP_PASSWORD_FILE must be set together"
    );
}

#[tokio::test]
async fn mail_test_reads_the_password_from_its_file_and_never_prints_it() {
    let dir = std::env::temp_dir().join(format!("bvw-mail-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("smtp-password");
    std::fs::write(&file, "hunter2-geheim\n").unwrap();
    let command = Cli::try_parse_from([
        "cli",
        "mail",
        "test",
        "--to",
        "owner@example.org",
        "--smtp-host",
        "127.0.0.1",
        "--smtp-tls",
        "none",
        "--smtp-username",
        "bakker",
        "--smtp-password-file",
        file.to_str().unwrap(),
        "--mail-from",
        "bakker@example.org",
    ])
    .expect("valid arguments");
    assert!(!format!("{command:?}").contains("hunter2"));
    let error = execute(command.command, NOW.parse().unwrap())
        .await
        .expect_err("a login without TLS");
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(!error.to_string().contains("hunter2"), "{error}");
    assert_eq!(
        error.to_string(),
        "SMTP_TLS=none cannot be used with a login: the password would go out unencrypted"
    );
}
