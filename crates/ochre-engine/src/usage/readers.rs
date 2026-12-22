//! What each CLI's own logs say it used (T3's per-provider usage readers): one parser per
//! JSONL format, fed a line at a time with the state it carries through a file, so a file that
//! grew is read on from where it was left.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Provider, Record, Speed, Totals};

/// What a reader carries from one line of a file to the next.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ParserState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex: Option<CodexState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pi: Option<PiState>,
}

fn count(v: &Value) -> u64 {
    v.as_f64()
        .filter(|n| n.is_finite() && *n > 0.0)
        .map_or(0, |n| n as u64)
}

fn timestamp(v: &Value) -> Option<i64> {
    let s = v.as_str()?;
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|t| t.timestamp_millis())
}

/// Bytes a line must contain to carry usage, checked before parsing it.
pub fn marker(provider: Provider) -> &'static [&'static [u8]] {
    match provider {
        Provider::Claude => &[b"\"usage\""],
        Provider::Codex => &[
            b"\"session_meta\"",
            b"\"turn_context\"",
            b"\"token_count\"",
            b"\"token_usage_record\"",
            b"\"thread_settings_applied\"",
        ],
        Provider::Grok => &[b"\"turn_completed\""],
        Provider::Opencode => &[],
        Provider::Pi => &[b"\"usage\"", b"\"session\""],
        Provider::Muse => &[b"\"model_completed\"", b"\"automated_review_completed\""],
    }
}

/// One line of a provider's log; records it carries go to `out`, a line that contradicts the
/// ones before it counts as malformed.
pub fn parse_line(
    provider: Provider,
    state: &mut ParserState,
    line: &[u8],
    out: &mut Vec<Record>,
    malformed: &mut u32,
) {
    if !marker(provider)
        .iter()
        .any(|m| line.windows(m.len()).any(|w| w == *m))
    {
        return;
    }
    let Ok(v) = serde_json::from_slice::<Value>(line) else {
        return;
    };
    match provider {
        Provider::Claude => claude(&v, out),
        Provider::Codex => codex(
            state.codex.get_or_insert_with(Default::default),
            &v,
            out,
            malformed,
        ),
        Provider::Grok => grok(&v, out),
        Provider::Opencode => {}
        Provider::Pi => pi(state.pi.get_or_insert_with(Default::default), &v, out),
        Provider::Muse => muse(&v, out),
    }
}

/// Claude Code: an assistant message's `usage` (and its advisor iterations). Every content block
/// of a message repeats it under one key.
fn claude(v: &Value, out: &mut Vec<Record>) {
    if v["type"] != "assistant" {
        return;
    }
    let m = &v["message"];
    let usage = &m["usage"];
    let (Some(ts), true) = (timestamp(&v["timestamp"]), usage.is_object()) else {
        return;
    };
    let Some(model) = m["model"]
        .as_str()
        .filter(|s| !s.is_empty() && *s != "<synthetic>")
    else {
        return;
    };
    let id = m["id"].as_str();
    let request = v["requestId"].as_str();
    let key = (id.is_some() || request.is_some())
        .then(|| format!("{}:{}", id.unwrap_or_default(), request.unwrap_or_default()));
    let speed = if usage["speed"] == "fast" {
        Speed::Fast
    } else {
        Speed::Standard
    };
    let session = v["sessionId"].as_str().unwrap_or_default().to_owned();
    // Thinking tokens are folded into the output; recent transcripts break them out (T3 #55115).
    let totals = |u: &Value| {
        let output = count(&u["output_tokens"]);
        Totals {
            uncached_input: count(&u["input_tokens"]),
            cached_input: count(&u["cache_read_input_tokens"]),
            cache_creation: count(&u["cache_creation_input_tokens"]),
            output,
            reasoning: output.min(count(&u["output_tokens_details"]["thinking_tokens"])),
        }
    };
    out.push(Record {
        provider: Provider::Claude,
        ts,
        model: model.to_owned(),
        rate_model: None,
        session: session.clone(),
        totals: totals(usage),
        cache_1h: count(&usage["cache_creation"]["ephemeral_1h_input_tokens"]),
        reported_cost: v["costUSD"].as_f64().filter(|c| c.is_finite()),
        speed,
        model_calls: 1,
        dedupe: key.clone(),
        tier_turn: None,
    });
    for (i, it) in usage["iterations"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        let Some(advisor) = it["model"]
            .as_str()
            .filter(|s| it["type"] == "advisor_message" && !s.is_empty() && *s != "<synthetic>")
        else {
            continue;
        };
        out.push(Record {
            provider: Provider::Claude,
            ts,
            model: advisor.to_owned(),
            rate_model: None,
            session: session.clone(),
            totals: totals(it),
            cache_1h: 0,
            reported_cost: None,
            speed,
            model_calls: 1,
            dedupe: key.as_ref().map(|k| format!("{k}:advisor:{i}")),
            tier_turn: None,
        });
    }
}

/// What a Pi session file's header said.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PiState {
    session: String,
}

/// Pi (T3's `provider-pi/usage.ts`): the assistant messages and the `usage`, `compaction` and
/// `branch_summary` entries of a session file. Pi's input and cache counters are already
/// disjoint. Entries that name no model are tools and summaries.
fn pi(s: &mut PiState, v: &Value, out: &mut Vec<Record>) {
    let kind = v["type"].as_str().unwrap_or_default();
    if kind == "session" {
        if let Some(id) = v["id"].as_str().filter(|i| !i.is_empty()) {
            s.session = id.to_owned();
        }
        return;
    }
    let (Some(id), Some(ts)) = (
        v["id"].as_str().filter(|i| !i.is_empty()),
        timestamp(&v["timestamp"]),
    ) else {
        return;
    };
    let source = match kind {
        "message" => &v["message"],
        "usage" | "compaction" | "branch_summary" => v,
        _ => return,
    };
    let (usage, with_model) = match (kind, source["role"].as_str()) {
        ("message", Some("assistant")) => (&source["usage"], true),
        ("message", Some("toolResult")) => (&source["usage"], false),
        ("message", _) => return,
        ("usage", _) => (&source["usage"], true),
        _ => (&source["usage"], false),
    };
    if !usage.is_object() {
        return;
    }
    let named = |k: &str| source[k].as_str().filter(|n| !n.is_empty());
    let (model, rate_model) = match (with_model, named("provider"), named("model")) {
        (true, Some(provider), Some(model)) => {
            let rate = named("responseModel").unwrap_or(model);
            (format!("{provider}/{rate}"), Some(rate.to_owned()))
        }
        (true, _, _) => return,
        _ => ("Tools/summaries".to_owned(), None),
    };
    let output = count(&usage["output"]);
    let totals = Totals {
        uncached_input: count(&usage["input"]),
        cached_input: count(&usage["cacheRead"]),
        cache_creation: count(&usage["cacheWrite"]),
        output,
        reasoning: count(&usage["reasoning"]).min(output),
    };
    let cost = usage["cost"]["total"]
        .as_f64()
        .filter(|c| c.is_finite() && *c > 0.0);
    if totals.sum() == 0 && cost.is_none() {
        return;
    }
    out.push(Record {
        provider: Provider::Pi,
        ts,
        // Forks keep ids and timestamps, so the key adds the model.
        dedupe: Some(serde_json::json!(["pi", id, v["timestamp"], model]).to_string()),
        model,
        rate_model,
        session: s.session.clone(),
        totals,
        cache_1h: count(&usage["cacheWrite1h"]).min(totals.cache_creation),
        reported_cost: cost,
        speed: Speed::Standard,
        model_calls: 1,
        tier_turn: None,
    });
}

/// Muse (T3's `provider-muse/usage.ts`): a session log's `model_completed` and
/// `automated_review_completed` events. Its cache counters are subsets of input, reasoning a
/// subset of output. A copied runtime envelope keeps the source record's id, which is the key.
fn muse(v: &Value, out: &mut Vec<Record>) {
    if v["schema_version"] != 1
        || v["record_type"] != "event"
        || v["payload_type"] != "runtime.session"
        || !matches!(v["payload_schema_version"].as_i64(), Some(1 | 3))
    {
        return;
    }
    let event = &v["payload"]["event"];
    if !matches!(
        event["kind"].as_str(),
        Some("model_completed" | "automated_review_completed")
    ) {
        return;
    }
    let (Some(id), Some(recorded), Some(session)) = (
        v["id"].as_str().filter(|i| !i.is_empty()),
        v["recorded_at"].as_i64().filter(|t| *t >= 0),
        v["stream"]["id"].as_str().filter(|i| !i.is_empty()),
    ) else {
        return;
    };
    let Some(model) = event["model"]
        .as_str()
        .or_else(|| event["model"]["model_id"].as_str())
        .filter(|m| !m.is_empty())
    else {
        return;
    };
    let usage = &event["usage"];
    if !usage.is_object() {
        return;
    }
    let input = count(&usage["input_tokens"]);
    let cached = input.min(count(if usage["cache_read_tokens"].is_null() {
        if usage["cached_input_tokens"].is_null() {
            &usage["cached_tokens"]
        } else {
            &usage["cached_input_tokens"]
        }
    } else {
        &usage["cache_read_tokens"]
    }));
    let written = (input - cached).min(count(&usage["cache_write_tokens"]));
    let output = count(&usage["output_tokens"]);
    let totals = Totals {
        uncached_input: input - cached - written,
        cached_input: cached,
        cache_creation: written,
        output,
        reasoning: output.min(count(&usage["reasoning_tokens"])),
    };
    if totals.sum() == 0 {
        return;
    }
    out.push(Record {
        provider: Provider::Muse,
        // Recorded in microseconds.
        ts: recorded / 1_000,
        model: model.to_owned(),
        rate_model: None,
        session: session.to_owned(),
        totals,
        cache_1h: 0,
        reported_cost: None,
        speed: Speed::Standard,
        model_calls: 1,
        dedupe: Some(
            serde_json::json!([
                "muse",
                v["payload"]["source_run_record_id"].as_str().unwrap_or(id)
            ])
            .to_string(),
        ),
        tier_turn: None,
    });
}

/// Codex's token counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tok {
    input: u64,
    cached: u64,
    cache_write: u64,
    output: u64,
    reasoning: u64,
    total: u64,
}

impl Tok {
    fn parse(v: &Value) -> Option<Tok> {
        if !v.is_object() {
            return None;
        }
        let n = |k: &str| v[k].as_u64();
        let input = n("input_tokens")?;
        let output = n("output_tokens")?;
        Some(Tok {
            input,
            cached: n("cached_input_tokens").unwrap_or(0),
            cache_write: n("cache_write_input_tokens").unwrap_or(0),
            output,
            reasoning: n("reasoning_output_tokens").unwrap_or(0),
            total: n("total_tokens").unwrap_or(input + output),
        })
    }

    fn valid(&self) -> bool {
        self.cached + self.cache_write <= self.input
            && self.reasoning <= self.output
            && self.total >= self.input + self.output
    }

    fn minus(&self, o: &Tok) -> Option<Tok> {
        Some(Tok {
            input: self.input.checked_sub(o.input)?,
            cached: self.cached.checked_sub(o.cached)?,
            cache_write: self.cache_write.checked_sub(o.cache_write)?,
            output: self.output.checked_sub(o.output)?,
            reasoning: self.reasoning.checked_sub(o.reasoning)?,
            total: self.total.checked_sub(o.total)?,
        })
    }

    fn plus(&self, o: &Tok) -> Tok {
        Tok {
            input: self.input + o.input,
            cached: self.cached + o.cached,
            cache_write: self.cache_write + o.cache_write,
            output: self.output + o.output,
            reasoning: self.reasoning + o.reasoning,
            total: self.total + o.total,
        }
    }

    /// Codex's input includes its cached part.
    fn totals(&self) -> Totals {
        Totals {
            uncached_input: self.input.saturating_sub(self.cached + self.cache_write),
            cached_input: self.cached,
            cache_creation: self.cache_write,
            output: self.output,
            reasoning: self.reasoning,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CodexState {
    session: String,
    /// The turn the requests belong to, and whether OpenAI serves it.
    turn: String,
    openai: bool,
    /// The log says its service tier; older Codex versions did not.
    says_tier: bool,
    model: String,
    speed: Speed,
    started: bool,
    /// A fork's copy of its parent's history leads the file: usage lines less than a second
    /// apart from the session's start are copies.
    forked: bool,
    fork_last: Option<i64>,
    fork_done: bool,
    last_cumulative: Option<Tok>,
    last_signature: Option<Tok>,
    /// `token_usage_record`s with response ids are the requests; snapshots only rebase.
    ledger: bool,
    /// Requests without response ids, billed when a snapshot's delta accounts for them.
    unreported: Vec<(i64, Tok)>,
}

fn codex(s: &mut CodexState, v: &Value, out: &mut Vec<Record>, malformed: &mut u32) {
    let p = &v["payload"];
    let ts = timestamp(&v["timestamp"]);
    let emit = |s: &CodexState, out: &mut Vec<Record>, ts: i64, t: &Tok, key: Option<String>| {
        out.push(Record {
            provider: Provider::Codex,
            ts,
            model: s.model.clone(),
            rate_model: None,
            session: s.session.clone(),
            totals: t.totals(),
            cache_1h: 0,
            reported_cost: None,
            speed: s.speed,
            model_calls: 1,
            dedupe: key,
            tier_turn: (!s.says_tier && s.openai && !s.session.is_empty() && !s.turn.is_empty())
                .then(|| s.turn.clone()),
        });
    };
    match v["type"].as_str().unwrap_or_default() {
        "session_meta" if !s.started => {
            s.started = true;
            s.session = p["id"]
                .as_str()
                .or(p["session_id"].as_str())
                .unwrap_or_default()
                .to_owned();
            s.openai = p["model_provider"] == "openai";
            s.forked = p["forked_from_id"].is_string()
                || p["source"]["subagent"]["thread_spawn"]["parent_thread_id"].is_string();
        }
        "turn_context" => {
            // A context that names no model does not say which turn the carried one is for.
            s.turn.clear();
            if let Some(m) = p["model"].as_str().filter(|m| !m.is_empty()) {
                s.model = m.to_owned();
                s.turn = p["turn_id"].as_str().unwrap_or_default().to_owned();
            }
            s.ledger = false;
            s.unreported.clear();
        }
        "token_usage_record" => {
            let (Some(ts), Some(t)) = (ts, Tok::parse(&p["usage"])) else {
                return;
            };
            if s.model.is_empty() {
                return;
            }
            if !t.valid() {
                *malformed += 1;
                return;
            }
            match p["response_id"].as_str().filter(|r| !r.is_empty()) {
                Some(id) => {
                    s.ledger = true;
                    let key = serde_json::json!(["codex", s.session, id]).to_string();
                    emit(s, out, ts, &t, Some(key));
                }
                None => s.unreported.push((ts, t)),
            }
        }
        "event_msg" => match p["type"].as_str().unwrap_or_default() {
            "thread_settings_applied" => {
                s.says_tier = true;
                s.speed = match p["thread_settings"]["service_tier"].as_str() {
                    Some("priority" | "fast") => Speed::Fast,
                    Some("ultrafast") => Speed::Ultrafast,
                    _ => Speed::Standard,
                };
            }
            "token_count" => {
                let Some(ts) = ts else { return };
                if s.model.is_empty() {
                    return;
                }
                let last = Tok::parse(&p["info"]["last_token_usage"]);
                let total = Tok::parse(&p["info"]["total_token_usage"]);
                if last.is_some_and(|l| !l.valid()) || total.is_some_and(|t| !t.valid()) {
                    *malformed += 1;
                    return;
                }
                if s.forked && !s.fork_done {
                    if s.fork_last.is_none_or(|prev| ts - prev < 1000) {
                        s.fork_last = Some(ts);
                        if let Some(t) = total {
                            s.last_cumulative = Some(t);
                        }
                        return;
                    }
                    s.fork_done = true;
                }
                if s.ledger {
                    if let Some(t) = total {
                        s.last_cumulative = Some(t);
                    }
                    return;
                }
                let Some(last) = last else {
                    if let Some(t) = total {
                        s.last_cumulative = Some(t);
                    }
                    return;
                };
                if last.input + last.output == 0 {
                    return;
                }
                match total {
                    Some(total) => {
                        let previous = s.last_cumulative;
                        s.last_cumulative = Some(total);
                        if previous == Some(total) {
                            return;
                        }
                        let pending = s
                            .unreported
                            .iter()
                            .fold(Tok::default(), |a, (_, t)| a.plus(t));
                        match previous.and_then(|p| total.minus(&p)) {
                            Some(delta) if delta == last => emit(s, out, ts, &last, None),
                            Some(delta)
                                if !s.unreported.is_empty() && delta == last.plus(&pending) =>
                            {
                                for (at, t) in std::mem::take(&mut s.unreported) {
                                    emit(s, out, at, &t, None);
                                }
                                emit(s, out, ts, &last, None);
                            }
                            // Counters started over, or went back: this request still counts.
                            None => emit(s, out, ts, &last, None),
                            Some(_) if total == last => emit(s, out, ts, &last, None),
                            Some(_) => *malformed += 1,
                        }
                        s.unreported.clear();
                    }
                    None => {
                        if s.last_signature == Some(last) {
                            return;
                        }
                        s.last_signature = Some(last);
                        emit(s, out, ts, &last, None);
                    }
                }
            }
            _ => {}
        },
        _ => {}
    }
}

/// Grok's turns: per-model totals, cost in ticks (10^10 per dollar).
fn grok(v: &Value, out: &mut Vec<Record>) {
    let u = &v["params"]["update"];
    if u["sessionUpdate"] != "turn_completed" || !u["usage"].is_object() {
        return;
    }
    let Some(session) = v["params"]["sessionId"].as_str() else {
        return;
    };
    let ts = v["params"]["_meta"]["agentTimestampMs"]
        .as_f64()
        .or_else(|| {
            v["timestamp"]
                .as_f64()
                .map(|t| if t > 1e12 { t } else { t * 1000.0 })
        });
    let Some(ts) = ts.map(|t| t as i64) else {
        return;
    };
    let prompt = u["prompt_id"].as_str();
    let usage = &u["usage"];
    let totals = |t: &Value| {
        let input = count(&t["inputTokens"]);
        let read = count(&t["cachedReadTokens"]);
        let write = count(&t["cacheCreationTokens"]);
        let output = count(&t["outputTokens"]);
        Totals {
            uncached_input: input.saturating_sub(read + write),
            cached_input: read,
            cache_creation: write,
            output,
            reasoning: output.min(count(&t["reasoningTokens"])),
        }
    };
    // One check decides whether a cost was reported, so a split cannot count a model both ways.
    let ticks = |t: &Value| {
        t["costUsdTicks"]
            .as_f64()
            .filter(|n| n.is_finite() && *n >= 0.0)
    };
    let mut entries: Vec<(String, &Value)> = usage["modelUsage"]
        .as_object()
        .map(|m| m.iter().map(|(k, v)| (k.clone(), v)).collect())
        .unwrap_or_default();
    entries.retain(|(_, t)| totals(t).sum() > 0);
    let single = entries.len() == 1;
    if entries.is_empty() {
        if totals(usage).sum() == 0 {
            return;
        }
        entries.push(("grok".into(), usage));
    }
    // Entries without their own ticks share what the turn's total leaves, by tokens.
    let top = ticks(usage).unwrap_or(0.0);
    let ticked: f64 = entries.iter().filter_map(|(_, t)| ticks(t)).sum();
    let untagged: u64 = entries
        .iter()
        .filter(|(_, t)| ticks(t).is_none())
        .map(|(_, t)| totals(t).sum())
        .sum();
    for (model, t) in &entries {
        let tot = totals(t);
        let cost_ticks = ticks(t).or_else(|| {
            (untagged > 0 && top > ticked)
                .then(|| (top - ticked) * tot.sum() as f64 / untagged as f64)
        });
        let calls = count(&t["modelCalls"]).max(if single {
            count(&usage["modelCalls"])
        } else {
            0
        });
        out.push(Record {
            provider: Provider::Grok,
            ts,
            model: model.clone(),
            rate_model: None,
            session: session.to_owned(),
            totals: tot,
            cache_1h: 0,
            reported_cost: cost_ticks.map(|c| c / 1e10),
            speed: Speed::Standard,
            model_calls: calls.max(1) as u32,
            dedupe: prompt.map(|p| format!("{session}:{p}:{ts}:{model}")),
            tier_turn: None,
        });
    }
}

/// OpenCode's databases: `message` rows, and OpenCode 2's `session_message` assistant and
/// compaction rows. A fork's copies of its parent's messages count as the originals.
pub fn opencode_db(path: &std::path::Path, since_ms: i64) -> Result<Vec<Record>, String> {
    let db = rusqlite::Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| e.to_string())?;
    let _ = db.busy_timeout(std::time::Duration::from_millis(100));
    let tables: Vec<String> = db
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
        .and_then(|mut s| s.query_map([], |r| r.get(0))?.collect())
        .map_err(|e| e.to_string())?;
    let has = |t: &str| tables.iter().any(|n| n == t);
    let columns = |t: &str| -> Vec<String> {
        db.prepare(&format!("PRAGMA table_info({t})"))
            .and_then(|mut s| s.query_map([], |r| r.get::<_, String>(1))?.collect())
            .unwrap_or_default()
    };
    // fork id -> (parent, last copied seq, created)
    let mut forks: std::collections::HashMap<String, (String, i64, i64)> = Default::default();
    if has("session_v2")
        && has("session_message")
        && columns("session_message").iter().any(|c| c == "seq")
        && columns("session_v2").iter().any(|c| c == "fork_boundary")
        && let Ok(mut q) = db.prepare(
            "SELECT fork.id, fork.fork_session_id, fork.time_created,
               (SELECT MAX(copied.seq) FROM session_message AS copied
                WHERE copied.session_id = fork.fork_session_id
                  AND CASE json_extract(fork.fork_boundary, '$.type')
                    WHEN 'through' THEN copied.seq <= boundary.seq
                    WHEN 'before' THEN copied.seq < boundary.seq
                  END)
             FROM session_v2 AS fork
             JOIN session_message AS boundary
               ON boundary.session_id = fork.fork_session_id
              AND boundary.id = json_extract(fork.fork_boundary, '$.messageID')
             WHERE fork.fork_session_id IS NOT NULL AND json_valid(fork.fork_boundary)",
        )
    {
        let rows = q.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<i64>>(2)?,
                r.get::<_, Option<i64>>(3)?,
            ))
        });
        for (id, parent, created, last) in rows.into_iter().flatten().flatten() {
            if let (Some(created), Some(last)) = (created, last) {
                forks.insert(id, (parent, last, created));
            }
        }
    }
    let original = |session: &str, seq: i64, created: i64| {
        let mut s = session.to_owned();
        let mut seen = std::collections::HashSet::new();
        while let Some((parent, last, fork_created)) = forks.get(&s) {
            if seq > *last || created >= *fork_created || !seen.insert(s.clone()) {
                break;
            }
            s = parent.clone();
        }
        format!("{s}:{seq}")
    };
    let mut out = vec![];
    for table in ["message", "session_message"] {
        if !has(table) {
            continue;
        }
        let cols = columns(table);
        let col = |c: &str| cols.iter().any(|n| n == c);
        let filter = if table == "session_message" {
            "type IN ('assistant', 'compaction') AND "
        } else {
            ""
        };
        let created_col = if col("time_created") {
            "time_created"
        } else {
            "NULL"
        };
        let seq_col = if table == "session_message" && !forks.is_empty() && col("seq") {
            "seq"
        } else {
            "NULL"
        };
        let sql = format!(
            "SELECT id, session_id, data, {seq_col} FROM {table} WHERE {filter}({created_col} IS NULL OR {created_col} >= ?1)"
        );
        let mut q = db.prepare(&sql).map_err(|e| e.to_string())?;
        let rows = q
            .query_map([since_ms], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        for (id, session, data, seq) in rows.flatten() {
            let Ok(d) = serde_json::from_str::<Value>(&data) else {
                continue;
            };
            if !d["role"].is_null() && d["role"] != "assistant" {
                continue;
            }
            let session = session
                .or_else(|| d["sessionID"].as_str().map(str::to_owned))
                .unwrap_or_default();
            let tokens = &d["tokens"];
            let reasoning = count(&tokens["reasoning"]);
            let totals = Totals {
                uncached_input: count(&tokens["input"]),
                cached_input: count(&tokens["cache"]["read"]),
                cache_creation: count(&tokens["cache"]["write"]),
                output: count(&tokens["output"]) + reasoning,
                reasoning,
            };
            let model = d["model"]["id"]
                .as_str()
                .or(d["model"]["modelID"].as_str())
                .or(d["modelID"].as_str());
            let provider_id = d["model"]["providerID"]
                .as_str()
                .or(d["providerID"].as_str())
                .unwrap_or_default();
            let Some(ts) = d["time"]["created"].as_f64().map(|t| t as i64) else {
                continue;
            };
            let Some(model) = model.filter(|m| !m.is_empty()) else {
                continue;
            };
            let cost = d["cost"].as_f64().filter(|c| c.is_finite());
            if totals.sum() == 0 && cost.is_none_or(|c| c <= 0.0) {
                continue;
            }
            let gateway = matches!(provider_id, "opencode" | "opencode-go");
            // Free gateway models without the usual `-free` suffix.
            let free = model.ends_with("-free")
                || matches!(
                    (provider_id, model),
                    ("opencode", "big-pickle") | ("opencode-go", "beam-contributor")
                );
            let reported = match cost {
                Some(c) if c > 0.0 => Some(c),
                Some(c) if c == 0.0 && gateway && free => Some(0.0),
                _ => None,
            };
            let key = match (seq, created_col) {
                (Some(seq), _) => original(&session, seq, ts),
                _ => id.clone(),
            };
            out.push(Record {
                provider: Provider::Opencode,
                ts,
                model: model.to_owned(),
                rate_model: (provider_id == "opencode-go" && !model.contains('/'))
                    .then(|| format!("opencode_go/{model}")),
                session,
                totals,
                cache_1h: 0,
                reported_cost: reported,
                speed: Speed::Standard,
                model_calls: 1,
                dedupe: Some(format!("opencode:{key}")),
                tier_turn: None,
            });
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    fn run(provider: Provider, lines: &[&str]) -> (Vec<Record>, u32) {
        let mut state = ParserState::default();
        let (mut out, mut bad) = (vec![], 0);
        for l in lines {
            parse_line(provider, &mut state, l.as_bytes(), &mut out, &mut bad);
        }
        (out, bad)
    }

    #[test]
    fn claude_messages_and_advisors() {
        let line = r#"{"type":"assistant","timestamp":"2026-11-17T07:27:58.032Z","sessionId":"s1","requestId":"req_1","message":{"id":"msg_1","model":"claude-opus-5-5","usage":{"input_tokens":2,"cache_creation_input_tokens":15085,"cache_read_input_tokens":31825,"output_tokens":71,"cache_creation":{"ephemeral_1h_input_tokens":15085},"speed":"standard","iterations":[{"type":"advisor_message","model":"claude-fable-5-2","input_tokens":5,"output_tokens":6}]}}}"#;
        let (recs, _) = run(Provider::Claude, &[line, r#"{"type":"user"}"#]);
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0].dedupe.as_deref(), Some("msg_1:req_1"));
        assert_eq!(recs[0].totals.cached_input, 31825);
        assert_eq!(recs[0].cache_1h, 15085);
        assert_eq!(recs[1].model, "claude-fable-5-2");
        assert_eq!(recs[1].dedupe.as_deref(), Some("msg_1:req_1:advisor:0"));
    }

    #[test]
    fn claude_thinking_tokens_are_split_out_of_the_output() {
        let line = r#"{"type":"assistant","timestamp":"2026-11-17T07:27:58.032Z","sessionId":"s1","message":{"id":"m","model":"claude-opus-5-5","usage":{"input_tokens":2,"output_tokens":71,"output_tokens_details":{"thinking_tokens":40}}}}"#;
        let (recs, _) = run(Provider::Claude, &[line]);
        assert_eq!((recs[0].totals.output, recs[0].totals.reasoning), (71, 40));
        let over = line.replace("40", "900");
        let (recs, _) = run(Provider::Claude, &[over.as_str()]);
        assert_eq!(recs[0].totals.reasoning, 71, "never more than the output");
    }

    #[test]
    fn a_grok_cost_below_zero_is_not_a_reported_cost() {
        let line = r#"{"params":{"sessionId":"g1","_meta":{"agentTimestampMs":1793044805624},"update":{"sessionUpdate":"turn_completed","prompt_id":"p1","usage":{"inputTokens":300,"outputTokens":30,"costUsdTicks":30000000000,"modelUsage":{"grok-4":{"inputTokens":200,"outputTokens":20,"costUsdTicks":-5},"grok-mini":{"inputTokens":100,"outputTokens":10}}}}}}"#;
        let (recs, _) = run(Provider::Grok, &[line]);
        let cost = |m: &str| {
            recs.iter()
                .find(|r| r.model == m)
                .and_then(|r| r.reported_cost)
        };
        // Both models share the turn's 3 dollars by tokens, none counted twice.
        let total = cost("grok-4").unwrap_or(0.0) + cost("grok-mini").unwrap_or(0.0);
        assert!((total - 3.0).abs() < 1e-9, "{total}");
    }

    #[test]
    fn codex_counts_each_request_once() {
        let tc = |ts: &str, last: (u64, u64, u64), total: (u64, u64, u64)| {
            format!(
                r#"{{"timestamp":"{ts}","type":"event_msg","payload":{{"type":"token_count","info":{{"last_token_usage":{{"input_tokens":{},"cached_input_tokens":{},"output_tokens":{}}},"total_token_usage":{{"input_tokens":{},"cached_input_tokens":{},"output_tokens":{}}}}}}}}}"#,
                last.0, last.1, last.2, total.0, total.1, total.2
            )
        };
        let lines = [
            r#"{"timestamp":"2026-11-17T07:00:00Z","type":"session_meta","payload":{"id":"sess"}}"#.to_owned(),
            r#"{"timestamp":"2026-11-17T07:00:01Z","type":"turn_context","payload":{"model":"gpt-5.5"}}"#.to_owned(),
            tc("2026-11-17T07:00:02Z", (100, 40, 10), (100, 40, 10)),
            // The same snapshot again.
            tc("2026-11-17T07:00:03Z", (100, 40, 10), (100, 40, 10)),
            tc("2026-11-17T07:00:04Z", (50, 0, 5), (150, 40, 15)),
            // Does not add up.
            tc("2026-11-17T07:00:05Z", (50, 0, 5), (999, 40, 15)),
        ];
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let (recs, bad) = run(Provider::Codex, &refs);
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0].totals.uncached_input, 60);
        assert_eq!(recs[0].totals.cached_input, 40);
        assert_eq!(recs[0].session, "sess");
        assert_eq!(bad, 1);
    }

    #[test]
    fn grok_turns_split_cost_by_model() {
        let line = r#"{"params":{"sessionId":"g1","_meta":{"agentTimestampMs":1793044805624},"update":{"sessionUpdate":"turn_completed","prompt_id":"p1","usage":{"inputTokens":300,"outputTokens":30,"costUsdTicks":30000000000,"modelUsage":{"grok-4":{"inputTokens":200,"outputTokens":20},"grok-mini":{"inputTokens":100,"outputTokens":10,"costUsdTicks":10000000000}}}}}}"#;
        let (recs, _) = run(Provider::Grok, &[line]);
        assert_eq!(recs.len(), 2);
        let cost = |m: &str| {
            recs.iter()
                .find(|r| r.model == m)
                .unwrap()
                .reported_cost
                .unwrap()
        };
        assert!((cost("grok-mini") - 1.0).abs() < 1e-9);
        assert!((cost("grok-4") - 2.0).abs() < 1e-9);
    }

    #[test]
    fn muse_session_logs_count_what_a_model_call_used() {
        let line = |id: &str, source: Option<&str>, input: u64, cached: u64, written: u64| {
            serde_json::json!({
                "schema_version": 1, "record_type": "event", "payload_type": "runtime.session",
                "payload_schema_version": 1, "id": id, "recorded_at": 1_800_000_000_000_000_i64,
                "stream": { "kind": "session", "id": "s1" },
                "payload": {
                    "source_run_record_id": source,
                    "event": { "kind": "model_completed", "model": "muse-spark-1.3",
                        "usage": { "input_tokens": input, "output_tokens": 50, "cache_read_tokens": cached,
                                   "cache_write_tokens": written, "reasoning_tokens": 80 } } } })
            .to_string()
        };
        let a = line("e1", Some("run-1"), 1000, 600, 100);
        // A copied envelope has its own id and the same source record.
        let copy = line("e2", Some("run-1"), 1000, 600, 100);
        let other = line("e3", None, 10, 0, 0);
        let (out, bad) = run(Provider::Muse, &[&a, &copy, &other, "{\"x\":1}"]);
        assert_eq!(bad, 0);
        assert_eq!(out.len(), 3);
        let t = out[0].totals;
        // Cache counters are subsets of input, reasoning a subset of output.
        assert_eq!(
            (
                t.uncached_input,
                t.cached_input,
                t.cache_creation,
                t.output,
                t.reasoning
            ),
            (300, 600, 100, 50, 50)
        );
        assert_eq!(out[0].ts, 1_800_000_000_000);
        assert_eq!(
            (out[0].model.as_str(), out[0].session.as_str()),
            ("muse-spark-1.3", "s1")
        );
        assert_eq!(out[0].dedupe, out[1].dedupe);
        assert_ne!(out[0].dedupe, out[2].dedupe);
    }

    #[test]
    fn pis_one_hour_cache_writes_are_told_apart() {
        let line = |hour: &str| {
            format!(
                r#"{{"type":"message","id":"m1","timestamp":"2026-11-17T07:27:58.032Z","message":{{"role":"assistant","provider":"anthropic","model":"claude-opus-5-5","usage":{{"input":10,"output":5,"cacheRead":0,"cacheWrite":100{hour}}}}}}}"#
            )
        };
        let of = |hour: &str| run(Provider::Pi, &[&line(hour)]).0[0].cache_1h;
        assert_eq!(of(r#","cacheWrite1h":60"#), 60);
        assert_eq!(of(r#","cacheWrite1h":600"#), 100, "never more than written");
        assert_eq!(of(""), 0);
    }

    #[test]
    fn opencode_counts_free_gateway_models_and_spend_without_tokens() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("opencode.db");
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE message (id TEXT, session_id TEXT, time_created INTEGER, data TEXT)",
        )
        .unwrap();
        let add = |id: &str, provider: &str, model: &str, cost: f64, input: u64| {
            let data = serde_json::json!({ "role": "assistant", "providerID": provider, "modelID": model,
                "cost": cost, "tokens": { "input": input, "output": 0 }, "time": { "created": 1000 } });
            db.execute(
                "INSERT INTO message VALUES (?1, 's', 1000, ?2)",
                [id, &data.to_string()],
            )
            .unwrap();
        };
        add("free", "opencode", "big-pickle", 0.0, 10);
        add("free-go", "opencode-go", "beam-contributor", 0.0, 10);
        add("other", "openrouter", "big-pickle", 0.0, 10);
        add("paid", "openrouter", "tool", 0.25, 0);
        add("nothing", "openrouter", "tool", 0.0, 0);
        let mut found: Vec<_> = opencode_db(&path, 0)
            .unwrap()
            .into_iter()
            .map(|r| (r.dedupe.unwrap(), r.reported_cost))
            .collect();
        found.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            found,
            [
                ("opencode:free".to_owned(), Some(0.0)),
                ("opencode:free-go".to_owned(), Some(0.0)),
                ("opencode:other".to_owned(), None),
                ("opencode:paid".to_owned(), Some(0.25)),
            ]
        );
    }
}
