//! What really ended an Antigravity turn (T3's `AntigravityTurnOutcome.ts`): agy answers a
//! prompt that failed upstream (quota, rate limit, a model error) with a chat message and
//! `end_turn`; only its session log says so. The log is `<profile>/antigravity-acp/
//! conversations/<session>.db`, read-only: the last step since the prompt began, when it is an
//! error step, is classified here.

use std::path::{Path, PathBuf};

use ochre_core::{Millis, TurnStatus};
use serde_json::Value;

const STEP_ERROR: i64 = 17;
const STEP_PLANNER_RESPONSE: i64 = 15;

pub const QUOTA_MESSAGE: &str = "You have reached your Antigravity quota for this period.";
pub const BROKEN_MESSAGE: &str = "Antigravity's saved conversation can no longer be sent to the model. The next message starts a fresh Antigravity session with this thread's context.";
pub const VERIFY_MESSAGE: &str = "Verify your Google account, then retry this turn.";
pub const GENERIC_MESSAGE: &str = "Antigravity stopped this turn because of an error.";

/// The session log of a session, when the profile and id are plain.
pub fn log_path(env: &[(String, String)], session: Option<&str>) -> Option<PathBuf> {
    let session = session.filter(|s| {
        !s.is_empty()
            && s.len() <= 128
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    })?;
    let home = env
        .iter()
        .rev()
        .find(|(k, _)| k == "GEMINI_HOME")
        .map(|(_, v)| PathBuf::from(v))?;
    Some(
        home.join("antigravity-acp")
            .join("conversations")
            .join(format!("{session}.db")),
    )
}

fn open(path: &Path) -> Option<rusqlite::Connection> {
    // A link could point at another session's log.
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let db = rusqlite::Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    let _ = db.busy_timeout(std::time::Duration::from_millis(100));
    Some(db)
}

/// The last step index before a prompt: `-1` when the log does not exist yet.
pub fn start_index(path: &Path) -> i64 {
    if !path.exists() {
        return -1;
    }
    open(path)
        .and_then(|db| {
            db.query_row("SELECT COALESCE(MAX(idx), -1) FROM steps", [], |r| r.get(0))
                .ok()
        })
        .unwrap_or(-1)
}

/// The steps after `start`: the last one's (type, text), and whether the model answered.
pub fn read_since(path: &Path, start: i64) -> Option<(Option<(i64, String)>, bool)> {
    let db = open(path)?;
    let last = db
        .query_row(
            "SELECT step_type, substr(step_payload, 1, 16384) FROM steps WHERE idx > ?1 ORDER BY idx DESC LIMIT 1",
            [start],
            |r| {
                let kind: i64 = r.get(0)?;
                let payload: Vec<u8> = match r.get_ref(1)? {
                    rusqlite::types::ValueRef::Blob(b) | rusqlite::types::ValueRef::Text(b) => b.to_vec(),
                    _ => vec![],
                };
                Ok((kind, String::from_utf8_lossy(&payload).into_owned()))
            },
        )
        .ok();
    let reached = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM steps WHERE idx > ?1 AND step_type = ?2)",
            [start, STEP_PLANNER_RESPONSE],
            |r| r.get::<_, bool>(0),
        )
        .unwrap_or(false);
    Some((last, reached))
}

/// How a turn really ended.
#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    pub status: TurnStatus,
    /// A usage limit stopped it: when it resets, if known.
    pub usage_limit: Option<Option<Millis>>,
    /// The saved conversation is unusable: the next message starts a fresh session.
    pub fresh: bool,
    /// A transient "not found" after the model answered: the turn goes on with `continue`.
    pub retry: bool,
}

fn failed(message: impl Into<String>) -> Outcome {
    Outcome {
        status: TurnStatus::Failed {
            message: message.into(),
        },
        usage_limit: None,
        fresh: false,
        retry: false,
    }
}

/// `word` with no word character just before it.
fn has_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(i, _)| {
        !text[..i]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || c == '_')
    })
}

/// `Error 429, Message: ..., Status: RESOURCE_EXHAUSTED` (or `502 Bad Gateway`), else the 1.5
/// form `RESOURCE_EXHAUSTED (code 429): ...`: (http status, message, status).
pub fn api_error(text: &str) -> Option<(String, String, String)> {
    for (i, _) in text.match_indices("Error ") {
        let rest = &text[i + 6..];
        let code: String = rest.chars().take(3).collect();
        if code.len() != 3 || !code.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Some(rest) = rest[3..].strip_prefix(", Message: ") else {
            continue;
        };
        let Some(end) = rest.find(", Status: ") else {
            continue;
        };
        let message = &rest[..end];
        if message.is_empty() || message.contains(", Message: ") {
            continue;
        }
        let status_text = &rest[end + ", Status: ".len()..];
        let upper: String = status_text
            .chars()
            .take_while(|c| c.is_ascii_uppercase() || *c == '_')
            .collect();
        let status = if !upper.is_empty() {
            upper
        } else if status_text
            .get(..3)
            .is_some_and(|code| code.bytes().all(|b| b.is_ascii_digit()))
        {
            status_text
                .chars()
                .take_while(|c| *c != ',' && *c != '\n')
                .collect()
        } else {
            continue;
        };
        return Some((code, message.to_owned(), status));
    }
    for (i, _) in text.match_indices(" (code ") {
        let before = &text[..i];
        let status: String = before
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_uppercase() || *c == '_')
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        if status.is_empty() {
            continue;
        }
        let rest = &text[i + " (code ".len()..];
        let code: String = rest.chars().take(3).collect();
        if code.len() != 3 || !code.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Some(rest) = rest[3..].strip_prefix("): ") else {
            continue;
        };
        let message: String = rest.chars().take_while(|c| !c.is_control()).collect();
        if message.is_empty() {
            continue;
        }
        return Some((code, message, status));
    }
    None
}

/// The first `{"error": ...}` object in the text.
fn embedded_error(text: &str) -> Option<Value> {
    for (start, _) in text.match_indices("{\"error\":") {
        let mut depth = 0usize;
        let mut in_string = false;
        let mut escaped = false;
        for (j, c) in text[start..].char_indices() {
            if in_string {
                match (escaped, c) {
                    (true, _) => escaped = false,
                    (false, '\\') => escaped = true,
                    (false, '"') => in_string = false,
                    _ => {}
                }
                continue;
            }
            match c {
                '"' => in_string = true,
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        if let Ok(v) = serde_json::from_str::<Value>(&text[start..=start + j]) {
                            return Some(v);
                        }
                        break;
                    }
                }
                _ => {}
            }
        }
    }
    None
}

/// A Go duration (`1h2m3.5s`) at the start of `text`, in milliseconds.
fn go_duration(text: &str) -> Option<i64> {
    let mut total = 0f64;
    let mut rest = text;
    let mut any = false;
    loop {
        let number: String = rest
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        if number.is_empty() {
            break;
        }
        let Ok(value) = number.parse::<f64>() else {
            break;
        };
        let after = &rest[number.len()..];
        let Some((unit_ms, len)) = [
            ("ns", 1e-6),
            ("us", 1e-3),
            ("µs", 1e-3),
            ("μs", 1e-3),
            ("ms", 1.0),
            ("h", 3_600_000.0),
            ("m", 60_000.0),
            ("s", 1000.0),
        ]
        .iter()
        .find(|(u, _)| after.starts_with(u))
        .map(|(u, ms)| (*ms, u.len())) else {
            break;
        };
        total += value * unit_ms;
        any = true;
        rest = &after[len..];
    }
    any.then_some(total as i64)
}

/// When a quota resets: its timestamp, else a delay from now.
pub fn reset_at(text: &str, now: Millis) -> Option<Millis> {
    if let Some(i) = text.find("quotaResetTimeStamp:") {
        let stamp: String = text[i + "quotaResetTimeStamp:".len()..]
            .chars()
            .take_while(|c| !c.is_whitespace() && *c != ']')
            .collect();
        if let Ok(t) = chrono::DateTime::parse_from_rfc3339(&stamp) {
            return Some(t.timestamp_millis());
        }
    }
    ["quotaResetDelay:", "retryDelay:", "Resets in "]
        .iter()
        .find_map(|key| {
            let i = text.find(key)?;
            go_duration(&text[i + key.len()..])
        })
        .map(|d| now + d)
}

/// Classifies a turn agy answered: `refusal` is its quota stop; an error step in the log says
/// what else went wrong. `None` when the turn really completed.
pub fn classify(
    refusal: bool,
    error_step: Option<&str>,
    reached_model: bool,
    now: Millis,
) -> Option<Outcome> {
    let text = error_step.unwrap_or_default();
    if refusal || has_word(text, "reason:QUOTA_EXHAUSTED") {
        return Some(Outcome {
            usage_limit: Some(reset_at(text, now)),
            ..failed(QUOTA_MESSAGE)
        });
    }
    let text = error_step?;
    if text.contains("messages.")
        && (text.contains(".thinking.signature: Field required")
            || text.contains(": Invalid `signature` in `thinking` block"))
    {
        return Some(Outcome {
            fresh: true,
            ..failed(BROKEN_MESSAGE)
        });
    }
    if let Some(e) = embedded_error(text)
        && let Some(detail) = e["error"]["details"]
            .as_array()
            .and_then(|d| d.iter().find(|d| d["reason"] == "VALIDATION_REQUIRED"))
    {
        return Some(match detail["metadata"]["validation_url"].as_str() {
            Some(url) => failed(format!("{VERIFY_MESSAGE}\n{url}")),
            None => failed(VERIFY_MESSAGE),
        });
    }
    let Some((http, message, status)) = api_error(text) else {
        return Some(failed(GENERIC_MESSAGE));
    };
    let message = message.trim().to_owned();
    if http == "429" || status == "RESOURCE_EXHAUSTED" {
        return Some(Outcome {
            usage_limit: Some(reset_at(text, now)),
            ..failed(message)
        });
    }
    Some(Outcome {
        retry: http == "404" && reached_model,
        ..failed(message)
    })
}

/// The outcome of a turn from its session log, read after the prompt answered.
pub fn outcome(path: &Path, start: i64, refusal: bool, now: Millis) -> Option<Outcome> {
    let (last, reached) = read_since(path, start).unwrap_or((None, false));
    let error = last
        .filter(|(kind, _)| *kind == STEP_ERROR)
        .map(|(_, text)| text);
    classify(refusal, error.as_deref(), reached, now)
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    #[test]
    fn api_errors_in_both_forms() {
        assert_eq!(
            api_error(
                "Error 429, Message: Quota exhausted for test model., Status: RESOURCE_EXHAUSTED, Details: []"
            ),
            Some((
                "429".into(),
                "Quota exhausted for test model.".into(),
                "RESOURCE_EXHAUSTED".into()
            ))
        );
        assert_eq!(
            api_error(
                "Error 502, Message: Bad Gateway: Failed to connect to backend API, Status: 502 Bad Gateway, Details: []"
            ),
            Some((
                "502".into(),
                "Bad Gateway: Failed to connect to backend API".into(),
                "502 Bad Gateway".into()
            ))
        );
        assert_eq!(
            api_error("RESOURCE_EXHAUSTED (code 429): Individual quota reached. Resets in 4m42s."),
            Some((
                "429".into(),
                "Individual quota reached. Resets in 4m42s.".into(),
                "RESOURCE_EXHAUSTED".into()
            ))
        );
        assert_eq!(
            api_error("NOT_FOUND (code 404): Requested entity was not found.\u{1a}\u{80}HTTP 404"),
            Some((
                "404".into(),
                "Requested entity was not found.".into(),
                "NOT_FOUND".into()
            ))
        );
        assert_eq!(api_error("all good"), None);
    }

    #[test]
    fn classes_of_failure() {
        let now = 1_000_000;
        let quota = classify(false, Some("Error 429, Message: Quota exhausted., Status: RESOURCE_EXHAUSTED, Details: [map[metadata:map[quotaResetDelay:3600s quotaResetTimeStamp:2026-11-09T01:05:00Z] reason:QUOTA_EXHAUSTED]]"), true, now).unwrap();
        assert_eq!(
            quota.status,
            TurnStatus::Failed {
                message: QUOTA_MESSAGE.into()
            }
        );
        assert_eq!(
            quota.usage_limit,
            Some(Some(
                chrono::DateTime::parse_from_rfc3339("2026-11-09T01:05:00Z")
                    .unwrap()
                    .timestamp_millis()
            ))
        );
        let limited = classify(
            false,
            Some("RESOURCE_EXHAUSTED (code 429): Individual quota reached. Resets in 4m42s."),
            true,
            now,
        )
        .unwrap();
        assert_eq!(limited.usage_limit, Some(Some(now + 282_000)));
        let refused = classify(true, None, false, now).unwrap();
        assert_eq!(refused.usage_limit, Some(None));
        let broken = classify(
            false,
            Some("messages.3.content.0.thinking.signature: Field required"),
            true,
            now,
        )
        .unwrap();
        assert!(broken.fresh);
        let verify = classify(false, Some(r#"x {"error":{"code":403,"status":"PERMISSION_DENIED","details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","domain":"cloudcode-pa.googleapis.com","reason":"VALIDATION_REQUIRED","metadata":{"validation_url":"https://accounts.google.com/v"}}]}} y"#), true, now).unwrap();
        assert_eq!(
            verify.status,
            TurnStatus::Failed {
                message: format!("{VERIFY_MESSAGE}\nhttps://accounts.google.com/v")
            }
        );
        let missing = classify(false, Some("Error 404, Message: Requested entity was not found., Status: NOT_FOUND, Details: []"), true, now).unwrap();
        assert!(missing.retry);
        let unknown_model = classify(false, Some("Error 404, Message: Requested entity was not found., Status: NOT_FOUND, Details: []"), false, now).unwrap();
        assert!(!unknown_model.retry);
        assert_eq!(
            classify(false, Some("garbled"), true, now).unwrap().status,
            TurnStatus::Failed {
                message: GENERIC_MESSAGE.into()
            }
        );
        assert_eq!(classify(false, None, true, now), None);
    }
}
