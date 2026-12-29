use std::collections::{HashSet, VecDeque};

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

pub const PROTOCOL_VERSION: u32 = 1;
pub const LOCK_EXPIRY_SECS: i64 = 60;
const MAX_SEEN_IDS: usize = 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Envelope<P = Value> {
    pub v: u32,
    pub id: String,
    #[serde(rename = "type")]
    pub msg_type: String,
    pub ts: String,
    pub payload: P,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AckStatus {
    Ok,
    Ignored,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AckPayload {
    pub command_id: String,
    pub ok: bool,
    pub status: AckStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl Envelope<Value> {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let env: Self =
            serde_json::from_str(raw).map_err(|e| format!("invalid JSON envelope: {e}"))?;
        if env.v != PROTOCOL_VERSION {
            return Err(format!("unsupported protocol version: {}", env.v));
        }
        if env.id.trim().is_empty() {
            return Err("envelope id must not be empty".to_string());
        }
        if env.msg_type.trim().is_empty() {
            return Err("envelope type must not be empty".to_string());
        }
        Ok(env)
    }

    pub fn parse_timestamp(&self) -> Result<DateTime<Utc>, String> {
        DateTime::parse_from_rfc3339(&self.ts)
            .map(|dt| dt.with_timezone(&Utc))
            .map_err(|e| format!("invalid RFC3339 timestamp '{}': {e}", self.ts))
    }

    pub fn is_expired(&self, now: DateTime<Utc>, max_age_secs: i64) -> Result<bool, String> {
        let ts = self.parse_timestamp()?;
        Ok(now.signed_duration_since(ts) > Duration::seconds(max_age_secs))
    }
}

pub fn make_ack_envelope(
    command_id: impl Into<String>,
    status: AckStatus,
    reason: Option<String>,
    now: DateTime<Utc>,
) -> Envelope<AckPayload> {
    let ok = matches!(status, AckStatus::Ok);
    Envelope {
        v: PROTOCOL_VERSION,
        id: Uuid::new_v4().to_string(),
        msg_type: "ack".to_string(),
        ts: now.to_rfc3339(),
        payload: AckPayload {
            command_id: command_id.into(),
            ok,
            status,
            reason,
        },
    }
}

/// Bounded FIFO tracker for already-seen command IDs.
#[derive(Debug)]
pub struct SeenCommands {
    order: VecDeque<String>,
    set: HashSet<String>,
    capacity: usize,
}

impl Default for SeenCommands {
    fn default() -> Self {
        Self::new(MAX_SEEN_IDS)
    }
}

impl SeenCommands {
    pub fn new(capacity: usize) -> Self {
        Self {
            order: VecDeque::with_capacity(capacity.min(MAX_SEEN_IDS)),
            set: HashSet::with_capacity(capacity.min(MAX_SEEN_IDS)),
            capacity: capacity.max(1),
        }
    }

    /// Returns `true` if `id` was already seen; otherwise records it and returns `false`.
    pub fn check_and_insert(&mut self, id: &str) -> bool {
        if self.set.contains(id) {
            return true;
        }
        if self.order.len() >= self.capacity
            && let Some(oldest) = self.order.pop_front()
        {
            self.set.remove(&oldest);
        }
        let owned = id.to_string();
        self.set.insert(owned.clone());
        self.order.push_back(owned);
        false
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandAction {
    Lock { id: String },
    AckIgnored { id: String, reason: String },
    IgnoreUnknown { msg_type: String },
}

pub fn evaluate_envelope(
    env: &Envelope<Value>,
    seen: &mut SeenCommands,
    now: DateTime<Utc>,
) -> CommandAction {
    if env.msg_type != "command.lock" {
        return CommandAction::IgnoreUnknown {
            msg_type: env.msg_type.clone(),
        };
    }

    if seen.check_and_insert(&env.id) {
        return CommandAction::AckIgnored {
            id: env.id.clone(),
            reason: "duplicate".to_string(),
        };
    }

    match env.is_expired(now, LOCK_EXPIRY_SECS) {
        Ok(true) => CommandAction::AckIgnored {
            id: env.id.clone(),
            reason: "expired".to_string(),
        },
        Err(err) => CommandAction::AckIgnored {
            id: env.id.clone(),
            reason: err,
        },
        Ok(false) => CommandAction::Lock { id: env.id.clone() },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_lock(id: &str, ts: &str) -> String {
        format!(r#"{{"v":1,"id":"{id}","type":"command.lock","ts":"{ts}","payload":{{}}}}"#)
    }

    #[test]
    fn parses_valid_command_lock_envelope() {
        let raw = sample_lock("cmd-1", "2026-12-29T16:00:00Z");
        let env = Envelope::parse(&raw).expect("should parse valid envelope");
        assert_eq!(env.v, 1);
        assert_eq!(env.id, "cmd-1");
        assert_eq!(env.msg_type, "command.lock");
        assert_eq!(env.ts, "2026-12-29T16:00:00Z");
        assert_eq!(env.payload, serde_json::json!({}));
    }

    #[test]
    fn rejects_wrong_version_empty_id_and_invalid_json() {
        assert!(Envelope::parse("not json").is_err());
        assert!(
            Envelope::parse(
                r#"{"v":2,"id":"cmd-1","type":"command.lock","ts":"2026-12-29T16:00:00Z","payload":{}}"#
            )
            .is_err()
        );
        assert!(
            Envelope::parse(
                r#"{"v":1,"id":"","type":"command.lock","ts":"2026-12-29T16:00:00Z","payload":{}}"#
            )
            .is_err()
        );
        assert!(
            Envelope::parse(
                r#"{"v":1,"id":"cmd-1","type":" ","ts":"2026-12-29T16:00:00Z","payload":{}}"#
            )
            .is_err()
        );
    }

    #[test]
    fn expiry_boundary_at_60_seconds() {
        let now = DateTime::parse_from_rfc3339("2026-12-29T16:01:00Z")
            .unwrap()
            .with_timezone(&Utc);

        let exact = Envelope::parse(&sample_lock("cmd-exact", "2026-12-29T16:00:00Z")).unwrap();
        assert!(!exact.is_expired(now, LOCK_EXPIRY_SECS).unwrap());

        let expired = Envelope::parse(&sample_lock("cmd-expired", "2026-12-29T15:59:59Z")).unwrap();
        assert!(expired.is_expired(now, LOCK_EXPIRY_SECS).unwrap());

        let bad_ts = Envelope::parse(&sample_lock("cmd-bad", "not-a-timestamp")).unwrap();
        assert!(bad_ts.is_expired(now, LOCK_EXPIRY_SECS).is_err());
    }

    #[test]
    fn deduplicates_seen_commands_and_evicts_oldest() {
        let mut seen = SeenCommands::new(2);
        assert!(!seen.check_and_insert("a"));
        assert!(seen.check_and_insert("a"));
        assert!(!seen.check_and_insert("b"));
        assert!(!seen.check_and_insert("c")); // evicts "a"
        assert!(!seen.check_and_insert("a"));
    }

    #[test]
    fn evaluates_lock_duplicate_expired_and_unknown() {
        let now = DateTime::parse_from_rfc3339("2026-12-29T16:01:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let mut seen = SeenCommands::default();

        let fresh = Envelope::parse(&sample_lock("fresh-1", "2026-12-29T16:00:30Z")).unwrap();
        assert_eq!(
            evaluate_envelope(&fresh, &mut seen, now),
            CommandAction::Lock {
                id: "fresh-1".to_string()
            }
        );

        assert_eq!(
            evaluate_envelope(&fresh, &mut seen, now),
            CommandAction::AckIgnored {
                id: "fresh-1".to_string(),
                reason: "duplicate".to_string()
            }
        );

        let old = Envelope::parse(&sample_lock("old-1", "2026-12-29T15:59:00Z")).unwrap();
        assert_eq!(
            evaluate_envelope(&old, &mut seen, now),
            CommandAction::AckIgnored {
                id: "old-1".to_string(),
                reason: "expired".to_string()
            }
        );

        let other = Envelope::parse(
            r#"{"v":1,"id":"u-1","type":"welcome","ts":"2026-12-29T16:01:00Z","payload":{}}"#,
        )
        .unwrap();
        assert_eq!(
            evaluate_envelope(&other, &mut seen, now),
            CommandAction::IgnoreUnknown {
                msg_type: "welcome".to_string()
            }
        );
    }

    #[test]
    fn builds_ack_envelope_with_expected_shape() {
        let now = DateTime::parse_from_rfc3339("2026-12-29T16:01:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let ack = make_ack_envelope("cmd-9", AckStatus::Ok, None, now);
        assert_eq!(ack.v, 1);
        assert_eq!(ack.msg_type, "ack");
        assert_eq!(ack.payload.command_id, "cmd-9");
        assert!(ack.payload.ok);
        assert_eq!(ack.payload.status, AckStatus::Ok);
        assert!(ack.payload.reason.is_none());

        let json = serde_json::to_value(&ack).unwrap();
        assert!(json["payload"].get("reason").is_none());
    }
}
