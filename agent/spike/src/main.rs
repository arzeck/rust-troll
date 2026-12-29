mod protocol;

use std::collections::HashMap;
use std::env;
use std::fs;
use std::process::ExitCode;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use protocol::{
    AckStatus, CommandAction, Envelope, SeenCommands, evaluate_envelope, make_ack_envelope,
};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;

const INITIAL_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(60);

struct Config {
    server_url: String,
    dev_token: String,
    dry_run: bool,
}

fn parse_dotenv(contents: &str) -> HashMap<String, String> {
    let mut vars = HashMap::new();
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let line = trimmed.strip_prefix("export ").unwrap_or(trimmed);
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() {
            continue;
        }
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
            .unwrap_or(value);
        vars.insert(key.to_string(), value.to_string());
    }
    vars
}

fn load_dotenv_fallback() -> HashMap<String, String> {
    for path in [".env", "../.env"] {
        if let Ok(contents) = fs::read_to_string(path) {
            return parse_dotenv(&contents);
        }
    }
    HashMap::new()
}

fn get_required_var(name: &str, dotenv: &HashMap<String, String>) -> Result<String, String> {
    let raw = match env::var(name) {
        Ok(val) if !val.trim().is_empty() => val,
        _ => dotenv.get(name).cloned().ok_or_else(|| {
            format!("{name} environment variable must be set (or present in .env / ../.env)")
        })?,
    };
    let trimmed = raw.trim().to_string();
    if trimmed.is_empty() {
        return Err(format!("{name} environment variable must not be empty"));
    }
    Ok(trimmed)
}

fn parse_dotenv(contents: &str) -> HashMap<String, String> {
    let mut vars = HashMap::new();
    for line in contents.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let line = trimmed.strip_prefix("export ").unwrap_or(trimmed);
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() {
            continue;
        }
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
            .unwrap_or(value);
        vars.insert(key.to_string(), value.to_string());
    }
    vars
}

fn load_dotenv_fallback() -> HashMap<String, String> {
    for path in [".env", "../.env"] {
        if let Ok(contents) = fs::read_to_string(path) {
            return parse_dotenv(&contents);
        }
    }
    HashMap::new()
}

fn get_required_var(name: &str, dotenv: &HashMap<String, String>) -> Result<String, String> {
    let raw = match env::var(name) {
        Ok(val) if !val.trim().is_empty() => val,
        _ => dotenv
            .get(name)
            .cloned()
            .ok_or_else(|| format!("{name} environment variable must be set (or present in .env / ../.env)"))?,
    };
    let trimmed = raw.trim().to_string();
    if trimmed.is_empty() {
        return Err(format!("{name} environment variable must not be empty"));
    }
    Ok(trimmed)
}

fn parse_config() -> Result<Config, String> {
    let mut dry_run = false;
    for arg in env::args().skip(1) {
        match arg.as_str() {
            "--dry-run" => dry_run = true,
            other => {
                return Err(format!(
                    "unknown argument '{other}'. Usage: rust-troll-agent [--dry-run]"
                ));
            }
        }
    }

    let dotenv = load_dotenv_fallback();
    let server_url = get_required_var("SERVER_URL", &dotenv)?;
    let dev_token = get_required_var("DEV_TOKEN", &dotenv)?;

    Ok(Config {
        server_url,
        dev_token,
        dry_run,
    })
}

fn backoff_with_jitter(attempt: u32) -> Duration {
    let exp_secs = INITIAL_BACKOFF
        .as_secs()
        .saturating_mul(1u64.checked_shl(attempt.min(6)).unwrap_or(64))
        .min(MAX_BACKOFF.as_secs());

    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64 ^ d.as_secs())
        .unwrap_or(0);
    // Add up to 25% jitter, capped at MAX_BACKOFF.
    let jitter_window_ms = (exp_secs * 1000) / 4;
    let jitter_ms = if jitter_window_ms > 0 {
        (seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1)) % jitter_window_ms
    } else {
        0
    };

    Duration::from_millis((exp_secs * 1000).saturating_add(jitter_ms)).min(MAX_BACKOFF)
}

#[cfg(windows)]
fn lock_workstation() -> Result<(), String> {
    use windows::Win32::System::Shutdown::LockWorkStation;

    // SAFETY: LockWorkStation takes no arguments and has no memory-safety preconditions.
    unsafe { LockWorkStation() }.map_err(|e| format!("LockWorkStation failed: {e}"))
}

#[cfg(not(windows))]
fn lock_workstation() -> Result<(), String> {
    Err("LockWorkStation is only supported on Windows".to_string())
}

async fn run_connection(config: &Config, seen: &mut SeenCommands) -> Result<(), String> {
    let mut request = config
        .server_url
        .as_str()
        .into_client_request()
        .map_err(|e| format!("invalid SERVER_URL '{}': {e}", config.server_url))?;

    let auth_value = HeaderValue::from_str(&format!("Bearer {}", config.dev_token))
        .map_err(|e| format!("invalid DEV_TOKEN header value: {e}"))?;
    request.headers_mut().insert("Authorization", auth_value);

    let (ws_stream, response) = connect_async(request)
        .await
        .map_err(|e| format!("WebSocket connect failed: {e}"))?;
    println!(
        "[agent] connected to {} (status {}, dry_run={})",
        config.server_url,
        response.status(),
        config.dry_run
    );

    let (mut write, mut read) = ws_stream.split();

    while let Some(item) = read.next().await {
        let msg = item.map_err(|e| format!("WebSocket read error: {e}"))?;
        match msg {
            Message::Text(text) => {
                let env = match Envelope::parse(text.as_str()) {
                    Ok(env) => env,
                    Err(err) => {
                        eprintln!("[agent] ignoring invalid envelope: {err}");
                        continue;
                    }
                };

                match evaluate_envelope(&env, seen, Utc::now()) {
                    CommandAction::Lock { id } => {
                        let (status, reason) = if config.dry_run {
                            println!("[agent] [dry-run] would lock workstation (command {id})");
                            (AckStatus::Ok, None)
                        } else {
                            match lock_workstation() {
                                Ok(()) => {
                                    println!("[agent] locked workstation (command {id})");
                                    (AckStatus::Ok, None)
                                }
                                Err(err) => {
                                    eprintln!("[agent] lock failed (command {id}): {err}");
                                    (AckStatus::Error, Some(err))
                                }
                            }
                        };
                        let ack = make_ack_envelope(id, status, reason, Utc::now());
                        let payload = serde_json::to_string(&ack)
                            .map_err(|e| format!("failed to serialize ack: {e}"))?;
                        write
                            .send(Message::text(payload))
                            .await
                            .map_err(|e| format!("failed to send ack: {e}"))?;
                    }
                    CommandAction::AckIgnored { id, reason } => {
                        eprintln!("[agent] ignoring command {id}: {reason}");
                        let ack =
                            make_ack_envelope(id, AckStatus::Ignored, Some(reason), Utc::now());
                        let payload = serde_json::to_string(&ack)
                            .map_err(|e| format!("failed to serialize ignored ack: {e}"))?;
                        write
                            .send(Message::text(payload))
                            .await
                            .map_err(|e| format!("failed to send ignored ack: {e}"))?;
                    }
                    CommandAction::IgnoreUnknown { msg_type } => {
                        eprintln!("[agent] ignoring message type '{msg_type}'");
                    }
                }
            }
            Message::Ping(payload) => {
                write
                    .send(Message::Pong(payload))
                    .await
                    .map_err(|e| format!("failed to send pong: {e}"))?;
            }
            Message::Close(frame) => {
                println!("[agent] server closed connection: {frame:?}");
                return Ok(());
            }
            Message::Binary(_) | Message::Pong(_) | Message::Frame(_) => {}
        }
    }

    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    let config = match parse_config() {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("ERROR: {err}");
            return ExitCode::FAILURE;
        }
    };

    let mut seen = SeenCommands::default();
    let mut attempt: u32 = 0;

    loop {
        let started = tokio::time::Instant::now();
        let result = tokio::select! {
            res = run_connection(&config, &mut seen) => res,
            _ = tokio::signal::ctrl_c() => {
                println!("[agent] shutting down");
                return ExitCode::SUCCESS;
            }
        };

        if started.elapsed() >= Duration::from_secs(10) {
            attempt = 0;
        }

        match result {
            Ok(()) => eprintln!("[agent] disconnected, reconnecting..."),
            Err(err) => eprintln!("[agent] {err}"),
        }

        let delay = backoff_with_jitter(attempt);
        attempt = attempt.saturating_add(1);
        eprintln!("[agent] retrying in {:.1}s", delay.as_secs_f64());

        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            _ = tokio::signal::ctrl_c() => {
                println!("[agent] shutting down");
                return ExitCode::SUCCESS;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dotenv_lines_comments_quotes_and_export() {
        let input = r#"
# comment line
SERVER_URL=ws://127.0.0.1:3000/v1/agent/ws
DEV_TOKEN="quoted-token"
SINGLE='single-val'
export EXPORTED=value-with=equals
BLANK=
"#;
        let vars = parse_dotenv(input);
        assert_eq!(
            vars.get("SERVER_URL").map(String::as_str),
            Some("ws://127.0.0.1:3000/v1/agent/ws")
        );
        assert_eq!(
            vars.get("DEV_TOKEN").map(String::as_str),
            Some("quoted-token")
        );
        assert_eq!(vars.get("SINGLE").map(String::as_str), Some("single-val"));
        assert_eq!(
            vars.get("EXPORTED").map(String::as_str),
            Some("value-with=equals")
        );
        assert_eq!(vars.get("BLANK").map(String::as_str), Some(""));
    }

    #[test]
    fn get_required_var_reads_dotenv_fallback_and_rejects_empty() {
        let mut dotenv = HashMap::new();
        dotenv.insert("RUST_TROLL_TEST_KEY".to_string(), "from-dotenv".to_string());
        dotenv.insert("RUST_TROLL_TEST_EMPTY".to_string(), "   ".to_string());

        assert_eq!(
            get_required_var("RUST_TROLL_TEST_KEY", &dotenv).unwrap(),
            "from-dotenv"
        );
        assert!(get_required_var("RUST_TROLL_TEST_EMPTY", &dotenv).is_err());
        assert!(get_required_var("RUST_TROLL_TEST_MISSING", &dotenv).is_err());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dotenv_lines_comments_quotes_and_export() {
        let input = r#"
# comment line
SERVER_URL=ws://127.0.0.1:3000/v1/agent/ws
DEV_TOKEN="quoted-token"
SINGLE='single-val'
export EXPORTED=value-with=equals
BLANK=
"#;
        let vars = parse_dotenv(input);
        assert_eq!(
            vars.get("SERVER_URL").map(String::as_str),
            Some("ws://127.0.0.1:3000/v1/agent/ws")
        );
        assert_eq!(vars.get("DEV_TOKEN").map(String::as_str), Some("quoted-token"));
        assert_eq!(vars.get("SINGLE").map(String::as_str), Some("single-val"));
        assert_eq!(
            vars.get("EXPORTED").map(String::as_str),
            Some("value-with=equals")
        );
        assert_eq!(vars.get("BLANK").map(String::as_str), Some(""));
    }

    #[test]
    fn get_required_var_reads_dotenv_fallback_and_rejects_empty() {
        let mut dotenv = HashMap::new();
        dotenv.insert("RUST_TROLL_TEST_KEY".to_string(), "from-dotenv".to_string());
        dotenv.insert("RUST_TROLL_TEST_EMPTY".to_string(), "   ".to_string());

        assert_eq!(
            get_required_var("RUST_TROLL_TEST_KEY", &dotenv).unwrap(),
            "from-dotenv"
        );
        assert!(get_required_var("RUST_TROLL_TEST_EMPTY", &dotenv).is_err());
        assert!(get_required_var("RUST_TROLL_TEST_MISSING", &dotenv).is_err());
    }
}
