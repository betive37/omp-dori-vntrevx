//! Setup reads the installed hub's own observations. In particular, opening the window must
//! never execute the configured OMP, start a hub, or publish a missing extension.

use std::io::ErrorKind;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{Client, Failure, Paths, block_on, frame, start_onboarding_hub, token_path};
use crate::cli::client::{ClientError, launch_token};
use crate::cli::lead::LIFECYCLE_TIMEOUT;
use crate::config::{self, Config, Language};
use crate::omp::extension;
use crate::proto::{Status, code, method};
use crate::relay::intake::read_secret;
use crate::sys::{fs, install::Layout, lock, release};

const CHECK: Duration = Duration::from_secs(2);

// Only fixed protocol words cross the pipe, never config, RPC errors or session output.
type Check<T> = Result<T, &'static str>;

enum Finding {
    Ready,
    Bridge,
    Hub {
        running: bool,
        language: Language,
        digest: String,
    },
    Chat(Client),
}

pub(super) fn run(recover: bool) -> Result<(), Failure> {
    frame('G', "check-config")?;
    let token = match examine(recover) {
        Ok(Finding::Ready) => "ready",
        // A repair which left the same actionable fault is not a second invitation
        // to start chat. Require a new read-only check before offering another attempt.
        Ok(_) if recover => "failed",
        Ok(Finding::Bridge) => "bridge",
        Ok(Finding::Hub { running: false, .. }) => "hub-off",
        Ok(Finding::Hub { running: true, .. }) => "stale",
        Ok(Finding::Chat(_)) => "chat-off",
        Err(reason) => reason,
    };
    frame('R', token)
}

fn examine(recover: bool) -> Check<Finding> {
    let paths = Paths::from_env().map_err(|_| "config")?;
    let mut next = inspect(&paths, true)?;
    if !recover || matches!(next, Finding::Ready) {
        return Ok(next);
    }
    frame('G', "repair").map_err(|_| "failed")?;
    // One pass in dependency order. Re-read permissions and state between actions; a concurrent
    // change can stop this pass, never send it back to retry a start or overwrite another file.
    if matches!(next, Finding::Bridge) {
        extension::check_for_start().map_err(|_| "bridge-conflict")?;
        next = inspect(&paths, false)?;
    }
    if let Finding::Hub {
        language, digest, ..
    } = next
    {
        let started = block_on(start_onboarding_hub(&paths, language, &digest));
        // The socket can be live before the first OMP probe and Discord catch-up finish.
        let deadline = Instant::now() + Duration::from_secs(6);
        next = loop {
            match inspect(&paths, false) {
                Err("starting" | "hub-timeout") if started.is_ok() => {
                    if Instant::now() >= deadline {
                        return Err("starting");
                    }
                    std::thread::sleep(Duration::from_millis(300));
                }
                result => break result?,
            }
        };
        if started.is_err() {
            return Ok(next);
        }
    }
    if let Finding::Chat(mut client) = next {
        // Never turn a racing autostart, recovery or hold into a second owner start. Keep the
        // same authorized pipe so a replacement hub cannot receive the request.
        if chat_state(&status(&mut client, "chat")?)? == Chat::Off
            && let Err(error) = client.call(
                method::LEAD_START,
                json!({"fresh": false}),
                LIFECYCLE_TIMEOUT,
            )
        {
            // Autostart may have won the race. Never send the start twice.
            return match inspect(&paths, false) {
                Ok(Finding::Ready) => Ok(Finding::Ready),
                Err(reason) => Err(reason),
                Ok(_) => Err(connection_error(error)),
            };
        }
        return inspect(&paths, false);
    }
    Ok(next)
}

fn connection_error(error: ClientError) -> &'static str {
    match error {
        ClientError::Unsafe(_) => "blocked",
        ClientError::Io(e) if e.kind() == ErrorKind::PermissionDenied => "blocked",
        ClientError::Remote(body) if body.code == code::VERSION_MISMATCH => "version",
        ClientError::Remote(body) if body.code == code::BUSY => "busy",
        ClientError::Remote(_) => "failed",
        ClientError::Protocol(message)
            if message.starts_with("the hub speaks control protocol") =>
        {
            "version"
        }
        ClientError::Io(_)
        | ClientError::Protocol(_)
        | ClientError::Closed
        | ClientError::NoHub => "hub-timeout",
    }
}

fn locked(path: &Path) -> Check<bool> {
    match lock::is_held(path) {
        Ok(held) => Ok(held),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(_) => Err("blocked"),
    }
}

// The same owner check as owner_only, but with a short deadline and no fallback on timeout.
fn owner(paths: &Paths) -> Check<Option<Client>> {
    let mut client = match Client::connect(&paths.socket) {
        Ok(client) => client,
        Err(ClientError::NoHub) if launch_token().is_some() => return Err("blocked"),
        Err(ClientError::NoHub) if locked(&paths.lock_file())? => return Err("hub-timeout"),
        Err(ClientError::NoHub) => return Ok(None),
        Err(error) => return Err(connection_error(error)),
    };
    let caller = client
        .call(method::WHOAMI, json!({}), CHECK)
        .map_err(connection_error)?;
    if caller.get("role").and_then(Value::as_str) != Some("owner") {
        return Err("blocked");
    }
    Ok(Some(client))
}

fn status(client: &mut Client, area: &str) -> Check<Value> {
    client
        .call(method::STATUS, json!({"area": area}), CHECK)
        .map_err(connection_error)
}

fn missing_bridge() -> Check<bool> {
    if extension::check().is_ok() {
        return Ok(false);
    }
    let link = extension::link().map_err(|_| "bridge-conflict")?;
    match fs::open_checked_private(&link) {
        Ok(None) => Ok(true),
        _ => Err("bridge-conflict"),
    }
}

fn inspect(paths: &Paths, progress: bool) -> Check<Finding> {
    let client = owner(paths)?;
    let cfg = config::load(&paths.config_file).map_err(|_| "config")?;
    let digest = cfg.source_digest.as_deref().ok_or("setup")?;
    match fs::check_private_dir(&paths.state_dir) {
        Ok(()) => {}
        Err(fs::FsError::Io { source, .. }) if source.kind() == ErrorKind::NotFound => {}
        Err(_) => return Err("blocked"),
    }
    if cfg.discord.intake() {
        read_secret(&token_path(&cfg, &paths.config_file)).map_err(|_| "discord")?;
    }
    let layout = Layout::of_running().map_err(|_| "failed")?;
    if layout.current_version().as_deref() != Some(release::VERSION) {
        return Err("version");
    }
    if locked(&layout.lock())? {
        return Err("busy");
    }
    let missing = missing_bridge()?;
    if progress {
        frame('G', "check-hub").map_err(|_| "failed")?;
    }
    let hub_action = |running| {
        if missing {
            Finding::Bridge
        } else {
            Finding::Hub {
                running,
                language: cfg.hub.language,
                digest: digest.to_owned(),
            }
        }
    };
    let Some(mut client) = client else {
        return Ok(hub_action(false));
    };
    let reply = status(&mut client, "hub")?;
    if reply.get("version").and_then(Value::as_str) != Some(release::VERSION) {
        return Err("version");
    }
    let hub: Status = serde_json::from_value(reply).map_err(|_| "failed")?;
    if Path::new(&hub.config_file) != paths.config_file {
        return Err("blocked");
    }
    if progress {
        frame('G', "check-chat").map_err(|_| "failed")?;
    }
    let chat = chat_state(&status(&mut client, "chat")?)?;
    let stale = hub.config_error.is_some() || hub.config_digest.as_deref() != Some(digest);
    if !missing && !stale {
        check_chat(&cfg, &hub, &mut client)?;
        if chat == Chat::Ready {
            return Ok(Finding::Ready);
        }
        if hub.resumed.is_none() {
            return Err("starting");
        }
    }
    if hub.jobs_running != 0 || work_active(&mut client)? {
        return Err("busy");
    }
    if missing || stale {
        Ok(hub_action(true))
    } else {
        Ok(Finding::Chat(client))
    }
}

fn work_active(client: &mut Client) -> Check<bool> {
    let work = status(client, "work")?;
    let rows = work.as_array().ok_or("failed")?;
    Ok(rows
        .iter()
        .any(|row| row.get("live").and_then(Value::as_bool) != Some(false)))
}

fn check_chat(cfg: &Config, hub: &Status, client: &mut Client) -> Check<()> {
    if !cfg.discord.intake() || cfg.discord.home().is_none() {
        return Err("setup");
    }
    let report = hub.omp.as_ref().ok_or("starting")?;
    if hub.sessions_refused.is_some()
        || !report.meets_minimum
        || report.sessions().is_err()
        || !report
            .path
            .as_deref()
            .is_some_and(|p| Path::new(p).is_file())
    {
        return Err("omp");
    }
    if cfg.lead.is_none() || hub.lead.is_none() {
        return Err("setup");
    }
    let discord = status(client, "discord")?;
    match discord.pointer("/health/state").and_then(Value::as_str) {
        Some("starting" | "connecting") => Err("starting"),
        Some("connected")
            if discord
                .pointer("/health/caught_up")
                .and_then(Value::as_bool)
                != Some(true) =>
        {
            Err("starting")
        }
        Some("connected")
            if discord.get("healthy").and_then(Value::as_bool) == Some(true)
                && discord.pointer("/counts/held").and_then(Value::as_u64) == Some(0) =>
        {
            Ok(())
        }
        _ => Err("discord"),
    }
}

#[derive(PartialEq, Eq)]
enum Chat {
    Ready,
    Off,
}

fn chat_state(chat: &Value) -> Check<Chat> {
    if chat.get("recovering").and_then(Value::as_bool) == Some(true) {
        return Err("starting");
    }
    let session = chat.get("session").unwrap_or(&Value::Null);
    // A saved startup hold can outlive the process which first reported phase=held.
    if session
        .get("quota_blocked")
        .is_some_and(|value| !value.is_null())
        || matches!(
            chat.pointer("/recovery/state").and_then(Value::as_str),
            Some("held" | "cancelled")
        )
    {
        return Err("blocked");
    }
    match chat.get("phase").and_then(Value::as_str) {
        Some("starting") => Err("starting"),
        Some("asleep") => Ok(Chat::Ready),
        Some("stopped" | "not_started") => Ok(Chat::Off),
        Some("live") => {
            let status = session.get("status").and_then(Value::as_str);
            if status == Some("working")
                || session.get("background_pending").and_then(Value::as_bool) == Some(true)
            {
                return Err("busy");
            }
            let goal = session.pointer("/goal/status").and_then(Value::as_str);
            if status == Some("idle")
                && session.get("input_blocked").and_then(Value::as_bool) == Some(false)
                && session.get("fresh").and_then(Value::as_bool) == Some(true)
                && session.get("model").is_some_and(Value::is_string)
                && chat.pointer("/bridge/connected").and_then(Value::as_bool) == Some(true)
                && !matches!(goal, Some("paused" | "blocked"))
            {
                Ok(Chat::Ready)
            } else {
                Err("blocked")
            }
        }
        _ => Err("blocked"),
    }
}

#[test]
fn recovery_never_resumes_a_hold_or_an_automatic_restart() {
    for chat in [
        json!({"phase":"held"}),
        json!({"phase":"not_started","recovery":{"state":"held"}}),
        json!({"phase":"stopped","recovery":{"state":"cancelled"}}),
        json!({"phase":"stopped","recovering":true}),
        json!({"phase":"stopped","session":{"quota_blocked":"limit"}}),
        json!({"phase":"live","session":{"status":"working"}}),
    ] {
        assert!(chat_state(&chat).is_err());
    }
    assert!(matches!(
        chat_state(&json!({"phase":"asleep"})),
        Ok(Chat::Ready)
    ));
}

#[test]
fn an_idle_session_can_still_be_unable_to_take_input() {
    let mut chat = json!({
        "phase":"live", "bridge":{"connected":true},
        "session":{"status":"idle","fresh":true,"model":"local/test","input_blocked":false}
    });
    assert!(matches!(chat_state(&chat), Ok(Chat::Ready)));
    chat["session"]["goal"] = json!({"status":"paused"});
    assert!(matches!(chat_state(&chat), Err("blocked")));
    chat["session"]["goal"] = Value::Null;
    chat["session"]["input_blocked"] = Value::Bool(true);
    assert!(matches!(chat_state(&chat), Err("blocked")));
}
