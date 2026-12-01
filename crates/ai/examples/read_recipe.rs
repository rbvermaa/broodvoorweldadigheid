#![forbid(unsafe_code)]
//! Sends images to the model server in `AI_BASE_URL` and prints the recipe it read as
//! JSON. `make ai-check` runs it on a synthetic recipe.
//!
//! Usage: `AI_BASE_URL=http://127.0.0.1:8081 AI_MODEL=qwen cargo run -p ai --example read_recipe -- a.png [b.jpg …]`

use std::process::ExitCode;
use std::time::Instant;

use ai::{Client, Config, Image, Provider};

fn mime(path: &str) -> Option<&'static str> {
    let extension = path.rsplit_once('.')?.1.to_ascii_lowercase();
    match extension.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        _ => None,
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("read_recipe: {message}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), String> {
    let paths: Vec<String> = std::env::args().skip(1).collect();
    if paths.is_empty() {
        return Err("give one or more image paths (png, jpg, webp or gif)".to_owned());
    }
    let config = Config::from_env()
        .map_err(|error| error.to_string())?
        .ok_or("set AI_BASE_URL and AI_MODEL")?;
    let mut files = Vec::new();
    for path in &paths {
        let mime = mime(path).ok_or_else(|| format!("{path}: not a png, jpg, webp or gif"))?;
        let bytes = std::fs::read(path).map_err(|error| format!("{path}: {error}"))?;
        files.push((mime, bytes));
    }
    let images: Vec<Image<'_>> = files
        .iter()
        .map(|(mime, bytes)| Image { mime, bytes })
        .collect();
    let provider = Provider::Local(Client::new(&config).map_err(|error| error.to_string())?);
    let started = Instant::now();
    let reply = ai::recipe::extract(&provider, &images)
        .await
        .map_err(|failure| {
            for rejected in &failure.rejected {
                eprintln!("rejected ({}):\n{}", rejected.reason, rejected.raw);
            }
            failure.to_string()
        })?;
    let json = serde_json::to_string_pretty(&reply.value).map_err(|error| error.to_string())?;
    println!("{json}");
    eprintln!(
        "model {}, {:.1} s, {} rejected output(s)",
        reply.model,
        started.elapsed().as_secs_f64(),
        reply.rejected.len()
    );
    Ok(())
}
