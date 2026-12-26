//! Pull requests linked to a thread and their watches (T3's `PullRequestWatchService`,
//! `pullRequestWatch.ts` and `PullRequestWatchReactor`): every two minutes Ochre reads each
//! watched pull request through `gh` and wakes its thread on failed or passed checks, new
//! comments, conflicts, a required rebase, and once when it merges or closes.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use crate::github::{CheckStatus, Mergeability, PrState, Remark, WatchCheck, WatchRead};
use crate::{Ochre, OchreError};
use ochre_core::{
    Command, CommandError, ItemKind, Millis, Notification, NotifiedPullRequest, PullRequestLink,
    PullRequestWatch, ThreadId, TurnId, WatchBaseline,
};
pub use ochre_wire::pr_watch::{
    Target, TargetInput, WatchOutcome, change_request_url, parse_change_request_url,
    parse_pull_request_url,
};

/// Consecutive comment-only wakes before the watch stops, against bot reply loops.
pub const WAKE_LIMIT: u32 = 10;
/// How long a head may go without any check before the agent is told none reported.
pub const NO_CHECKS_MS: i64 = 15 * 60_000;
/// Checks take minutes; faster sweeps waste the account's shared API quota.
const SWEEP: Duration = Duration::from_secs(120);
const READ_FAILURE_LIMIT: u32 = 8;
const LISTED: usize = 10;
const SNIPPET: usize = 200;

/// T3's `alreadyEndedWatchNext`.
pub fn already_ended_next(state: &str) -> String {
    format!(
        "This PR is already {state}, so there is nothing to watch. Report that and end your turn."
    )
}
pub const CHECKS_ALREADY_PASSED_NEXT: &str = "Checks already pass on this head, so no wake will come for them. Act on that now; the watch still wakes you on later changes.";

fn now_ms() -> Millis {
    crate::provider::now_ms()
}

fn invalid(m: impl Into<String>) -> OchreError {
    CommandError::Invalid(m.into()).into()
}

// ---------------------------------------------------------------------------------------------
// The evaluator (T3's `evaluatePullRequestWatch`)

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    ChecksFailed(Vec<WatchCheck>),
    ChecksPassed {
        count: usize,
        required: bool,
    },
    ChecksFinished {
        passed: usize,
        failing: Vec<WatchCheck>,
    },
    ChecksAwaitingApproval(Vec<WatchCheck>),
    Remarks(Vec<Remark>),
    NoChecks {
        minutes: i64,
    },
    Conflicting,
    NeedsRebase,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub changes: Vec<Change>,
    pub next: PullRequestWatch,
    pub exhausted: bool,
}

fn is_failed(c: &WatchCheck) -> bool {
    matches!(c.status, CheckStatus::Failure | CheckStatus::Cancelled)
}

/// A GitHub Actions job's URL extends its workflow run's URL; their names need not match.
fn workflow_run_of(url: Option<&str>) -> Option<String> {
    let url = url?;
    let at = url.find("/actions/runs/")? + "/actions/runs/".len();
    let digits = url[at..].bytes().take_while(u8::is_ascii_digit).count();
    (digits > 0).then(|| url[..at + digits].to_owned())
}

fn approval_key(c: &WatchCheck) -> String {
    workflow_run_of(c.url.as_deref()).unwrap_or_else(|| c.name.clone())
}

/// Codex's summary comment while its reviews run and have found nothing (T3's
/// `decodeCodexProgress`). The connector edits it once they are done.
fn is_codex_progress(body: &str) -> bool {
    let head: String = body.chars().take(2_000).collect();
    let state = head
        .strip_prefix("<!-- codex-pull-request-review-summary -->")
        .and_then(|rest| {
            rest.trim_start()
                .strip_prefix("<!-- codex-review-state:v1 ")
        })
        .and_then(|rest| rest.lines().next()?.rsplit_once(" -->"))
        .and_then(|(state, _)| serde_json::from_str::<serde_json::Value>(state).ok());
    let nothing = |v: &serde_json::Value| matches!(v.as_bool(), None | Some(false));
    let running = |review: &serde_json::Value| {
        review["status"] == "running"
            && nothing(&review["has_any_findings"])
            && nothing(&review["has_unresolved_findings"])
    };
    // Only the code review runs by default; the other one is then left out or all null.
    let inactive = |review: &serde_json::Value| {
        review
            .as_object()
            .is_none_or(|fields| fields.values().all(serde_json::Value::is_null))
    };
    head.contains("<summary><strong>Codex Review Summary</strong>: \u{1f504} Running</summary>")
        && state.is_some_and(|s| {
            running(&s["code_review"])
                && (inactive(&s["security_review"]) || running(&s["security_review"]))
        })
}

/// CodeRabbit's "Review triggered." reply to a review request says nothing new, nor does Codex's
/// "review running".
fn is_review_acknowledgement(r: &Remark) -> bool {
    let login = r.author.as_deref().unwrap_or_default().to_lowercase();
    if login.trim_end_matches("[bot]") == "chatgpt-codex-connector" {
        let on_the_request = r.path.is_none() && r.review_state.is_none();
        return on_the_request && is_codex_progress(&r.body);
    }
    let bot = login.trim_end_matches("[bot]") == "coderabbitai";
    let head: String = r.body.chars().take(1_000).collect();
    bot && head.contains("<!-- This is an auto-generated reply by CodeRabbit -->")
        && (head.contains("Actions performed</summary>")
            || head.contains("Action performed</summary>"))
        && head.contains("eview triggered.")
}

fn dedup(names: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    names
        .into_iter()
        .filter(|n| seen.insert(n.clone()))
        .collect()
}

/// What changed since the watch last told its thread, and the watch to keep.
pub fn evaluate(
    watch: &PullRequestWatch,
    read: &WatchRead,
    remarks: Option<&[Remark]>,
    viewer: Option<&str>,
    now: Millis,
) -> Report {
    let mut changes = vec![];
    // A read without a head says nothing about pushes, so it keeps the last known one.
    let head_sha = read.head_sha.clone().or_else(|| watch.head_sha.clone());
    let head_moved = watch.head_sha.is_some() && head_sha != watch.head_sha;
    let checks_baseline = watch.awaiting_baseline.is_some() && !head_moved;

    let keep = |v: &Vec<String>| if head_moved { vec![] } else { v.clone() };
    let mut failed_checks = keep(&watch.failed_checks);
    let mut passed = !head_moved && watch.passed;
    let mut passed_checks = keep(&watch.passed_checks);
    let mut owed_checks = keep(&watch.owed_checks);
    let owed_before = owed_checks.clone();
    let mut awaiting_approval = keep(&watch.awaiting_approval);
    let mut approval_announced = !head_moved && watch.approval_announced;
    // A watch with no answer waits only while the no-checks clock runs.
    let mut checks_pending = !head_moved
        && watch
            .checks_pending
            .unwrap_or(watch.checks_awaited_since.is_some());
    let checks = &read.checks;
    let failed: Vec<&WatchCheck> = checks.iter().filter(|c| is_failed(c)).collect();
    let awaiting: Vec<&WatchCheck> = checks
        .iter()
        .filter(|c| c.status == CheckStatus::ActionRequired)
        .collect();
    let failed_before = failed_checks.clone();
    let newly_failed: Vec<WatchCheck> = failed
        .iter()
        .filter(|c| !failed_before.contains(&c.name))
        .map(|c| (*c).clone())
        .collect();
    let pending = |c: &&WatchCheck| c.status == CheckStatus::Pending;
    let mut told_failed = false;
    if !checks.is_empty() {
        // A run awaiting approval waits on a person, like a review, so only running checks count.
        checks_pending = checks.iter().any(|c| pending(&c));
        // The baseline hides failures from before the watch, but CI running at the start can
        // fail before the first read.
        told_failed =
            !newly_failed.is_empty() && (!checks_baseline || watch.checks_pending == Some(true));
        if told_failed {
            changes.push(Change::ChecksFailed(newly_failed.clone()));
        }
        if !approval_announced && !awaiting.is_empty() {
            if !checks_baseline {
                changes.push(Change::ChecksAwaitingApproval(
                    awaiting.iter().map(|c| (*c).clone()).collect(),
                ));
            }
            approval_announced = true;
        }
        failed_checks = failed.iter().map(|c| c.name.clone()).collect();

        // Approval reads can omit gated runs. Keep each hold until its jobs finish.
        let awaiting_now = dedup(awaiting.iter().map(|c| approval_key(c)));
        let name_unfinished = |name: &str| {
            let mut matching = checks.iter().filter(|c| c.name == name).peekable();
            matching.peek().is_none()
                || matching
                    .any(|c| matches!(c.status, CheckStatus::Pending | CheckStatus::ActionRequired))
        };
        // GitHub deduplicates jobs across runs, so a visible pending job may hide one in an
        // awaited run. A pending check without a URL could be such a job.
        let jobs_pending = checks.iter().any(|c| {
            c.status == CheckStatus::Pending
                && (c.url.is_none() || workflow_run_of(c.url.as_deref()).is_some())
        });
        let finished: HashSet<Option<String>> = if jobs_pending {
            HashSet::new()
        } else {
            checks
                .iter()
                .filter(|c| !matches!(c.status, CheckStatus::ActionRequired | CheckStatus::Pending))
                .map(|c| workflow_run_of(c.url.as_deref()))
                .collect()
        };
        let kept: Vec<String> = awaiting_approval
            .iter()
            .filter(|key| {
                !awaiting_now.contains(key)
                    && if workflow_run_of(Some(key)).as_deref() == Some(key.as_str()) {
                        !finished.contains(&Some((*key).clone()))
                    } else {
                        name_unfinished(key)
                    }
            })
            .cloned()
            .collect();
        awaiting_approval = awaiting_now.into_iter().chain(kept).collect();
    }
    let required: Vec<&WatchCheck> = checks.iter().filter(|c| c.required).collect();
    let gate: Vec<&WatchCheck> = if required.is_empty() {
        checks.iter().collect()
    } else {
        required.clone()
    };
    let passed_now = awaiting_approval.is_empty()
        && gate
            .iter()
            .all(|c| c.status != CheckStatus::Pending && !is_failed(c));
    if !checks.is_empty() {
        let gate_names: Vec<String> = gate.iter().map(|c| c.name.clone()).collect();
        let told = if passed && passed_checks.is_empty() {
            gate_names.clone()
        } else {
            passed_checks.clone()
        };
        // Checks can start and finish between sweeps; a new name in the gate is news.
        let gate_grew = gate_names.iter().any(|n| !told.contains(n));
        // Other checks still pending when required ones passed are owed one wake when all
        // settle. Only those are owed, so later advisory churn never wakes.
        // A pass told on this head stays told through reruns until a gate check fails.
        let gate_failed = gate.iter().any(|c| is_failed(c));
        let owed: Vec<String> = if !gate_failed && !told.is_empty() {
            checks
                .iter()
                .filter(|c| !c.required && owed_checks.contains(&c.name))
                .map(|c| c.name.clone())
                .collect()
        } else {
            vec![]
        };
        let settled = failed.is_empty()
            && awaiting_approval.is_empty()
            && checks.iter().all(|c| c.status != CheckStatus::Pending);
        owed_checks = owed.clone();
        if passed_now && (told.is_empty() || gate_grew) {
            // CI running at the start that has since settled green is news. The start rollup
            // can be pending only on optional checks, so a passed gate alone is not.
            if !checks_baseline || (watch.checks_pending == Some(true) && settled) {
                changes.push(Change::ChecksPassed {
                    count: gate.len(),
                    required: !required.is_empty(),
                });
            }
            owed_checks = if required.is_empty() {
                vec![]
            } else {
                checks
                    .iter()
                    .filter(|c| !c.required && c.status == CheckStatus::Pending)
                    .map(|c| c.name.clone())
                    .collect()
            };
        } else if settled && !owed.is_empty() {
            changes.push(Change::ChecksPassed {
                count: checks.len(),
                required: false,
            });
            owed_checks = vec![];
        } else if gate_failed {
            // A failed gate never sends the passed wake. A failure seen while other checks still
            // run, or a failed check that ran again, owes one wake once every check finished;
            // one first told after the others finished gets it now. When every check failed,
            // the failed wake already lists all of them.
            let rerun = failed_before.iter().any(|n| !failed_checks.contains(n));
            let running = !awaiting_approval.is_empty()
                || checks.iter().any(|c| {
                    matches!(c.status, CheckStatus::Pending | CheckStatus::ActionRequired)
                });
            if running {
                if !owed_before.is_empty() || rerun || !newly_failed.is_empty() {
                    owed_checks = failed_checks.clone();
                }
            } else if !owed_before.is_empty()
                || rerun
                || (told_failed && failed.len() < checks.len())
            {
                changes.push(Change::ChecksFinished {
                    passed: checks
                        .iter()
                        .filter(|c| c.status == CheckStatus::Success)
                        .count(),
                    failing: failed.iter().map(|c| (*c).clone()).collect(),
                });
            }
        }
        passed = passed_now;
        // Without required checks, told names add up, so a varying check list cannot wake twice.
        passed_checks = if gate_failed {
            vec![]
        } else if !passed_now {
            told
        } else if !required.is_empty() {
            gate_names
        } else {
            dedup(told.into_iter().chain(gate_names))
        };
    }

    // Only a head never read with checks waits for them. GitHub always reports checks, so
    // running out of time is news.
    let awaited_before = if head_moved || watch.awaiting_baseline == Some(WatchBaseline::All) {
        Some(now)
    } else {
        watch.checks_awaited_since
    };
    let mut checks_awaited_since = if checks.is_empty() {
        awaited_before
    } else {
        None
    };
    let awaited_ms = checks_awaited_since.map_or(0, |s| now - s);
    if awaited_ms >= NO_CHECKS_MS {
        changes.push(Change::NoChecks {
            minutes: (awaited_ms + 30_000) / 60_000,
        });
        checks_awaited_since = None;
        checks_pending = false;
    } else if checks_awaited_since.is_some() {
        checks_pending = true;
    }

    let own = viewer.or(read.author.as_deref()).map(str::to_lowercase);
    let through = watch.remarks_through;
    let active_at = |r: &Remark| r.edited_at.unwrap_or(r.created_at);
    // GitHub stamps remarks to the second, so remarks at the boundary are told apart by id.
    let fresh: Vec<&Remark> = remarks
        .unwrap_or_default()
        .iter()
        .filter(|r| {
            let at = active_at(r);
            (at > through || (at == through && !watch.remark_ids.contains(&r.id)))
                && r.author.as_deref().map(str::to_lowercase) != own
        })
        .collect();
    let actionable: Vec<Remark> = fresh
        .iter()
        .filter(|r| !is_review_acknowledgement(r))
        .map(|r| (*r).clone())
        .collect();
    if !actionable.is_empty() {
        changes.push(Change::Remarks(actionable));
    }
    let latest = fresh.iter().map(|r| active_at(r)).fold(through, i64::max);
    let mut remark_ids: Vec<String> = if latest == through {
        watch.remark_ids.clone()
    } else {
        vec![]
    };
    remark_ids.extend(
        fresh
            .iter()
            .filter(|r| active_at(r) == latest)
            .map(|r| r.id.clone()),
    );

    // Like a failed check, a conflict or rebase a push did not resolve is news for the new head.
    let told_conflict = !head_moved && watch.conflicting;
    let baseline_all = watch.awaiting_baseline == Some(WatchBaseline::All);
    if !baseline_all && read.mergeability == Mergeability::Conflicting && !told_conflict {
        changes.push(Change::Conflicting);
    }
    let told_rebase = !head_moved && watch.rebase_required == Some(true);
    if !baseline_all && read.rebase_required == Some(true) && !told_rebase {
        changes.push(Change::NeedsRebase);
    }
    // "Unknown" is GitHub still computing after a push; only a clean answer clears a conflict.
    let conflicting = match read.mergeability {
        Mergeability::Unknown => told_conflict,
        m => m == Mergeability::Conflicting,
    };

    let comments_only =
        !changes.is_empty() && changes.iter().all(|c| matches!(c, Change::Remarks(_)));
    let progress = head_moved || (!changes.is_empty() && !comments_only);
    let wakes = if progress { 0 } else { watch.wakes } + u32::from(comments_only);
    Report {
        changes,
        next: PullRequestWatch {
            started_at: watch.started_at,
            head_sha,
            failed_checks,
            passed,
            passed_checks,
            owed_checks,
            awaiting_approval,
            approval_announced,
            remarks_through: latest,
            remark_ids,
            conflicting,
            // A push makes the host work it out again: an unknown answer is not the old one.
            rebase_required: read
                .rebase_required
                .or(watch.rebase_required.filter(|_| !head_moved)),
            wakes,
            // Only a read that cannot show the checks leaves the baseline to the next one.
            awaiting_baseline: (checks_baseline && read.head_sha.is_none() && checks.is_empty())
                .then_some(WatchBaseline::Checks),
            checks_awaited_since,
            checks_pending: Some(checks_pending),
            until_merged: watch.until_merged,
            stopped_at: None,
        },
        exhausted: comments_only && wakes >= WAKE_LIMIT,
    }
}

// ---------------------------------------------------------------------------------------------
// Wake messages (T3's `pullRequestWatchMessage` and friends)

const TAGS: &[&str] = &[
    "a",
    "abbr",
    "b",
    "blockquote",
    "br",
    "caption",
    "cite",
    "code",
    "dd",
    "del",
    "details",
    "div",
    "dl",
    "dt",
    "em",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hr",
    "i",
    "img",
    "ins",
    "kbd",
    "li",
    "mark",
    "ol",
    "p",
    "picture",
    "pre",
    "q",
    "s",
    "samp",
    "small",
    "source",
    "span",
    "strike",
    "strong",
    "sub",
    "summary",
    "sup",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "tt",
    "ul",
    "var",
];

/// The HTML tag at the start of `s` (`<name ...>` or `</name>`): its length, name and whether
/// it closes.
fn tag_at(s: &str) -> Option<(usize, &'static str, bool)> {
    let rest = s.strip_prefix('<')?;
    let (closing, rest) = match rest.strip_prefix('/') {
        Some(r) => (true, r),
        None => (false, rest),
    };
    let name_len = rest.bytes().take_while(u8::is_ascii_alphanumeric).count();
    let name = TAGS.iter().find(|t| **t == &rest[..name_len])?;
    let after = &rest[name_len..];
    if !after.starts_with(|c: char| c.is_whitespace() || c == '/' || c == '>') {
        return None;
    }
    let mut quote = None;
    for (i, c) in after.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '<') => return None,
            (None, '>') => {
                let len = 1 + usize::from(closing) + name_len + i + 1;
                return Some((len, name, closing));
            }
            _ => {}
        }
    }
    None
}

/// Drops HTML tags from Markdown prose, leaving code spans literal. An opener glued to an
/// identifier is a type argument (`Vec<code>`); it and its closer stay.
fn without_tags(prose: &str) -> String {
    let mut out = String::new();
    let mut kept: HashMap<&str, usize> = HashMap::new();
    let mut i = 0;
    let bytes = prose.as_bytes();
    while i < prose.len() {
        let rest = &prose[i..];
        if rest.starts_with('`') {
            let ticks = rest.bytes().take_while(|b| *b == b'`').count();
            let fence = &rest[..ticks];
            if let Some(end) = rest[ticks..].find(fence)
                && !rest[ticks..ticks + end].contains("\n\n")
            {
                let len = ticks + end + ticks;
                out.push_str(&rest[..len]);
                i += len;
                continue;
            }
            out.push_str(fence);
            i += ticks;
            continue;
        }
        if rest.starts_with('<')
            && let Some((len, name, closing)) = tag_at(rest)
        {
            let held = kept.get(name).copied().unwrap_or(0);
            let glued = i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
            if closing && held > 0 {
                kept.insert(name, held - 1);
                out.push_str(&rest[..len]);
            } else if !closing && glued {
                kept.insert(name, held + 1);
                out.push_str(&rest[..len]);
            } else {
                out.push(' ');
            }
            i += len;
            continue;
        }
        let c = rest.chars().next().unwrap_or_default();
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// Drops HTML tags from Markdown prose; fenced and indented code passes through.
fn without_markup(body: &str) -> String {
    let mut parts = vec![];
    let mut prose: Vec<&str> = vec![];
    let mut fence: Option<String> = None;
    let mut after_text = false;
    let flush = |prose: &mut Vec<&str>, parts: &mut Vec<String>| {
        if !prose.is_empty() {
            parts.push(without_tags(&prose.join("\n")));
            prose.clear();
        }
    };
    let fence_of = |line: &str| {
        let t = line.trim_start_matches(' ');
        if line.len() - t.len() > 3 {
            return None;
        }
        let ch = t.chars().next().filter(|c| *c == '`' || *c == '~')?;
        let n = t.chars().take_while(|c| *c == ch).count();
        (n >= 3).then(|| (t[..n].to_owned(), t[n..].to_owned()))
    };
    for line in body.split('\n') {
        if let Some(open) = &fence {
            if let Some((closer, tail)) = fence_of(line)
                && tail.trim().is_empty()
                && closer.starts_with(&open[..1])
                && closer.len() >= open.len()
            {
                fence = None;
            }
            flush(&mut prose, &mut parts);
            parts.push(line.to_owned());
            after_text = false;
            continue;
        }
        if let Some((opener, tail)) = fence_of(line)
            && !(opener.starts_with('`') && tail.contains('`'))
        {
            fence = Some(opener);
            flush(&mut prose, &mut parts);
            parts.push(line.to_owned());
            after_text = false;
        } else if !after_text
            && (line.starts_with("    ") || line.trim_start_matches(' ').starts_with('\t'))
            && !line.trim().is_empty()
            && line.len() - line.trim_start_matches(' ').len() <= 4
        {
            // Indented code needs a blank line before it; after text the indent continues it.
            flush(&mut prose, &mut parts);
            parts.push(line.to_owned());
            after_text = false;
        } else {
            prose.push(line);
            after_text = !line.trim().is_empty();
        }
    }
    flush(&mut prose, &mut parts);
    parts.join("\n")
}

fn without_comments(body: &str) -> String {
    let mut out = String::new();
    let mut rest = body;
    while let Some(start) = rest.find("<!--") {
        let Some(end) = rest[start..].find("-->") else {
            break;
        };
        out.push_str(&rest[..start]);
        out.push(' ');
        rest = &rest[start + end + 3..];
    }
    out.push_str(rest);
    out
}

pub fn snippet(body: &str) -> String {
    let text = without_markup(&without_comments(body))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if text.chars().count() <= SNIPPET {
        return text;
    }
    let cut: String = text.chars().take(SNIPPET - 3).collect();
    format!("{cut}...")
}

fn listed<T>(items: &[T], line: impl Fn(&T) -> String) -> Vec<String> {
    let mut lines: Vec<String> = items.iter().take(LISTED).map(line).collect();
    if items.len() > LISTED {
        lines.push(format!("  - and {} more", items.len() - LISTED));
    }
    lines
}

fn status_name(s: CheckStatus) -> String {
    serde_json::to_value(s)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

fn failed_check_line(c: &WatchCheck) -> String {
    let status = if c.status == CheckStatus::Failure {
        String::new()
    } else {
        format!(" ({})", status_name(c.status))
    };
    let url = c.url.as_ref().map(|u| format!(" {u}")).unwrap_or_default();
    format!("  - {}{status}{url}", c.name)
}

fn change_lines(change: &Change, base: &str, commit: &str) -> Vec<String> {
    match change {
        Change::ChecksFailed(failed) => {
            let mut v = vec![format!("- Checks failed{commit}:")];
            v.extend(listed(failed, failed_check_line));
            v
        }
        Change::ChecksFinished { passed, failing } => {
            let mut v = vec![format!(
                "- Every check has finished{commit}: {passed} passed, {} still failing:",
                failing.len()
            )];
            v.extend(listed(failing, failed_check_line));
            v
        }
        Change::ChecksAwaitingApproval(checks) => {
            let mut v = vec![format!(
                "- Checks are waiting for approval or action from a maintainer{commit}:"
            )];
            v.extend(listed(checks, |c| {
                let url = c.url.as_ref().map(|u| format!(" {u}")).unwrap_or_default();
                format!("  - {}{url}", c.name)
            }));
            v
        }
        Change::ChecksPassed { count, required } => vec![format!(
            "- All {count} {}{} passed{commit}.",
            if *required { "required " } else { "" },
            if *count == 1 { "check" } else { "checks" }
        )],
        Change::Remarks(remarks) => {
            let mut v = vec![format!(
                "- {} new {}:",
                remarks.len(),
                if remarks.len() == 1 {
                    "comment"
                } else {
                    "comments"
                }
            )];
            v.extend(listed(remarks, |r| {
                let place = r
                    .path
                    .as_ref()
                    .map(|p| format!(" on {p}"))
                    .unwrap_or_default();
                let body = snippet(&r.body);
                let said = if body.is_empty() {
                    r.review_state.clone().unwrap_or_else(|| "reviewed".into())
                } else {
                    format!("\"{body}\"")
                };
                let url = r.url.as_ref().map(|u| format!(" {u}")).unwrap_or_default();
                format!(
                    "  - {}{place}: {said}{url}",
                    r.author.as_deref().unwrap_or("someone")
                )
            }));
            v
        }
        Change::NoChecks { minutes } => vec![format!(
            "- No checks have reported{commit} after {minutes} minutes. None may be configured to run on this change."
        )],
        Change::NeedsRebase => vec![format!("- The branch requires a rebase onto {base}.")],
        Change::Conflicting => vec![format!("- The branch now conflicts with {base}.")],
    }
}

fn summary_of(change: &Change) -> &'static str {
    match change {
        Change::ChecksFailed(_) => "checks failed",
        Change::ChecksPassed { .. } => "checks passed",
        Change::ChecksFinished { .. } => "checks finished",
        Change::ChecksAwaitingApproval(_) => "checks await approval",
        Change::Remarks(_) => "new comments",
        Change::NoChecks { .. } => "no checks reported",
        Change::Conflicting => "merge conflict",
        Change::NeedsRebase => "rebase required",
    }
}

const WATCHING_CLOSING: &str = "Look into each item and act on it as your task requires. This PR stays linked and watched, so do not link, watch, or list it again. End your turn when you are done, and Ochre wakes you on the next change. When you hand the work back to the user, call unwatch_pull_request first so the thread returns to their inbox.";
const WATCHING_CLOSING_PLURAL: &str = "Look into each item and act on it as your task requires. Each PR Ochre still watches stays linked and watched, so do not link, watch, or list them again. End your turn when you are done, and Ochre wakes you on the next change. When you hand the work back to the user, call unwatch_pull_request for each first so the thread returns to their inbox.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wake {
    pub text: String,
    pub notification: Notification,
}

/// A wake in the words of the host's change requests.
fn reworded(kind: crate::forge::ForgeKind, mut wake: Wake) -> Wake {
    wake.text = crate::forge::reword(kind, wake.text);
    wake.notification.summary = crate::forge::reword(kind, wake.notification.summary);
    wake
}

fn stamp(link: &PullRequestLink, watch_ended: bool) -> NotifiedPullRequest {
    NotifiedPullRequest {
        host: link.host.clone(),
        repository: link.repository.clone(),
        number: link.number,
        watch_ended,
    }
}

pub fn watch_message(
    link: &PullRequestLink,
    base: &str,
    head: Option<&str>,
    report: &Report,
) -> Wake {
    let commit = head
        .map(|h| format!(" on {}", &h[..h.len().min(7)]))
        .unwrap_or_default();
    let mut lines = vec![format!(
        "Update on pull request #{} ({}), which Ochre is watching for you:",
        link.number, link.url
    )];
    for c in &report.changes {
        lines.extend(change_lines(c, base, &commit));
    }
    lines.push(String::new());
    lines.push(if report.exhausted {
        format!("Ochre stopped watching after {WAKE_LIMIT} comment-only updates in a row. Call watch_pull_request to watch it again.")
    } else {
        WATCHING_CLOSING.into()
    });
    let failed = report.changes.iter().any(|c| {
        matches!(
            c,
            Change::ChecksFailed(_)
                | Change::ChecksFinished { .. }
                | Change::Conflicting
                | Change::NeedsRebase
        )
    });
    let mut summary: Vec<&str> = report.changes.iter().map(summary_of).collect();
    if report.exhausted {
        summary.push("stopped watching");
    }
    Wake {
        text: lines.join("\n"),
        notification: Notification {
            outcome: if failed {
                "failed"
            } else if report
                .changes
                .iter()
                .all(|c| matches!(c, Change::ChecksPassed { .. }))
            {
                "completed"
            } else {
                "updated"
            }
            .into(),
            summary: format!("#{}: {}", link.number, summary.join(", ")),
            pull_requests: vec![stamp(link, report.exhausted)],
            task: None,
        },
    }
}

pub fn end_message(link: &PullRequestLink, read: &WatchRead) -> Wake {
    let merged = read.state == PrState::Merged;
    let how = if merged {
        format!(
            "was merged into {}{}{}",
            read.base_branch,
            read.merged_by
                .as_ref()
                .map(|m| format!(" by {m}"))
                .unwrap_or_default(),
            read.merge_commit_sha
                .as_ref()
                .map(|s| format!(" as {}", &s[..s.len().min(7)]))
                .unwrap_or_default()
        )
    } else {
        "was closed without merging".into()
    };
    let mut text = format!(
        "Pull request #{} ({}) {how}, so Ochre stopped watching it.",
        link.number, link.url
    );
    if !merged {
        text.push_str(" If it is reopened, call watch_pull_request to watch it again.");
    }
    Wake {
        text,
        notification: Notification {
            outcome: if merged { "completed" } else { "updated" }.into(),
            summary: format!(
                "#{}: {}, stopped watching",
                link.number,
                if merged { "merged" } else { "closed" }
            ),
            pull_requests: vec![stamp(link, true)],
            task: None,
        },
    }
}

fn give_up_message(link: &PullRequestLink) -> Wake {
    Wake {
        text: format!(
            "Ochre stopped watching pull request #{} ({}) because it failed to read it from the host {READ_FAILURE_LIMIT} times in a row. Check it yourself, and call watch_pull_request only if it is still open.",
            link.number, link.url
        ),
        notification: Notification {
            outcome: "failed".into(),
            summary: format!("#{}: could not be read, stopped watching", link.number),
            pull_requests: vec![stamp(link, true)],
            task: None,
        },
    }
}

/// One wake for news on several pull requests, with the closing instructions said once.
pub fn combine(mut wakes: Vec<Wake>) -> Option<Wake> {
    if wakes.len() <= 1 {
        return wakes.pop();
    }
    let closing = format!("\n\n{WATCHING_CLOSING}");
    let watching = wakes.iter().any(|w| w.text.ends_with(&closing));
    let mut texts: Vec<String> = wakes
        .iter()
        .map(|w| w.text.strip_suffix(&closing).unwrap_or(&w.text).to_owned())
        .collect();
    if watching {
        texts.push(WATCHING_CLOSING_PLURAL.into());
    }
    let outcomes: Vec<&str> = wakes
        .iter()
        .map(|w| w.notification.outcome.as_str())
        .collect();
    Some(Wake {
        text: texts.join("\n\n"),
        notification: Notification {
            outcome: if outcomes.contains(&"failed") {
                "failed"
            } else if outcomes.iter().all(|o| *o == "completed") {
                "completed"
            } else {
                "updated"
            }
            .into(),
            summary: wakes
                .iter()
                .map(|w| w.notification.summary.clone())
                .collect::<Vec<_>>()
                .join("; "),
            pull_requests: wakes
                .into_iter()
                .flat_map(|w| w.notification.pull_requests)
                .collect(),
            task: None,
        },
    })
}

// ---------------------------------------------------------------------------------------------
// Links and watches on threads

fn same(link: &PullRequestLink, t: &Target) -> bool {
    link.host.eq_ignore_ascii_case(&t.host)
        && link.repository.eq_ignore_ascii_case(&t.repository)
        && link.number == t.number
}

fn state_name(s: PrState) -> &'static str {
    match s {
        PrState::Open => "open",
        PrState::Closed => "closed",
        PrState::Merged => "merged",
    }
}

/// The checks' rollup at the start of a watch (T3's `checksState`).
fn checks_state(checks: &[WatchCheck]) -> Option<&'static str> {
    if checks.is_empty() {
        None
    } else if checks.iter().any(is_failed) {
        Some("failing")
    } else if checks
        .iter()
        .any(|c| matches!(c.status, CheckStatus::Pending | CheckStatus::ActionRequired))
    {
        Some("pending")
    } else {
        Some("passing")
    }
}

/// Whether a tool call is the `pull_request_merge` that merges `number` now: not one left to the
/// host for when the checks pass. A stack merge takes the layers below the one it names.
fn merges(name: &str, input: &serde_json::Value, number: u64) -> bool {
    if !name.ends_with("pull_request_merge") {
        return false;
    }
    let fields = if input["args"].is_object() {
        &input["args"]
    } else {
        input
    };
    let named = fields["number"].as_u64().or_else(|| {
        fields["url"]
            .as_str()
            .and_then(parse_change_request_url)
            .map(|t| t.1.number)
    });
    fields["auto"] != true && (fields["stack"] == true || named.is_none_or(|named| named == number))
}

/// What the agent is told ahead of the first turn after Stop ended its watches (T3's
/// `stoppedPullRequestWatchesNote`), until one of its turns got through.
pub(crate) fn stopped_watches_note(
    s: &ochre_core::State,
    thread_id: &ThreadId,
    turn_id: &TurnId,
) -> Option<String> {
    let thread = s.threads.get(thread_id)?;
    // A scheduled run in a session of its own and the conversation do not hear of each other.
    let here = s.turns.get(turn_id).is_some_and(|t| t.own_session);
    let told_at = s
        .turns_of(thread_id)
        .filter(|t| {
            t.id != *turn_id
                && t.own_session == here
                && t.status == ochre_core::TurnStatus::Completed
                && !s.items_of(thread_id).any(|i| {
                    i.turn_id == t.id
                        && matches!(&i.kind, ItemKind::UserMessage { text }
                            if ochre_core::handoff::is_slash_command(text))
                })
        })
        .map(|t| t.created_at)
        .max()
        .unwrap_or(Millis::MIN);
    // A session started since knows nothing of the watches.
    let known_since = s
        .turns_of(thread_id)
        .filter(|t| t.id != *turn_id && t.own_session == here)
        .filter(|t| thread.context_boundary.as_ref().is_none_or(|b| t.id > *b))
        .map(|t| t.created_at)
        .min()?;
    let stopped: Vec<&PullRequestLink> = thread
        .pull_requests
        .iter()
        .filter(|l| {
            l.watch.is_none()
                && !matches!(l.state.as_deref(), Some("merged" | "closed"))
                && l.ended_watch
                    .as_ref()
                    .and_then(|w| w.stopped_at)
                    .is_some_and(|at| known_since <= at && told_at < at)
        })
        .collect();
    if stopped.is_empty() {
        return None;
    }
    let mut lines = vec!["Note: Stop on this thread also stopped watching these pull requests. Ochre will not wake you on their changes unless you call watch_pull_request again:".to_owned()];
    lines.extend(
        stopped
            .iter()
            .take(LISTED)
            .map(|l| format!("- #{} ({})", l.number, l.url)),
    );
    if stopped.len() > LISTED {
        lines.push(format!("- and {} more", stopped.len() - LISTED));
    }
    Some(lines.join("\n"))
}

fn stop_key(thread_id: &ThreadId, target: &Target) -> String {
    format!(
        "{thread_id} {} {} {}",
        target.host.to_lowercase(),
        target.repository.to_lowercase(),
        target.number
    )
}

impl Ochre {
    fn watch_stops(&self) -> std::sync::MutexGuard<'_, HashMap<String, u64>> {
        self.inner
            .watch_stops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// How often this watch, or every watch of the thread, was called off.
    fn times_stopped(&self, thread_id: &ThreadId, target: &Target) -> (u64, u64) {
        let stops = self.watch_stops();
        let of = |key: &str| stops.get(key).copied().unwrap_or(0);
        (of(&stop_key(thread_id, target)), of(thread_id.as_str()))
    }

    fn note_stopped(&self, key: String) {
        *self.watch_stops().entry(key).or_default() += 1;
    }

    /// A target from a URL, or from a repository and number on the project's host.
    pub fn resolve_pull_request(
        &self,
        thread_id: &ThreadId,
        input: &TargetInput,
    ) -> Result<Target, OchreError> {
        if let Some(url) = &input.url {
            return parse_pull_request_url(url)
                .ok_or_else(|| invalid(format!("{url} is not a pull request URL.")));
        }
        let Some(number) = input.number else {
            return Err(invalid("Pass `url`, or `repository` with `number`."));
        };
        // A bare number names a pull request of the thread's own repository.
        let cwd = self
            .git_folder(Some(thread_id), None)
            .map(|p| p.to_string_lossy().into_owned());
        let own = cwd
            .as_deref()
            .and_then(|cwd| self.forge_target(std::path::Path::new(cwd)));
        let (repository, own_host) = match (&input.repository, own) {
            (Some(repository), own) => (repository.clone(), own.map(|t| t.host)),
            (None, Some(t)) => (t.repo, Some(t.host)),
            (None, None) => {
                return Err(invalid(
                    "Pass `url`, or `repository` with `number`: this thread has no repository on a known host.",
                ));
            }
        };
        let host = match &input.host {
            Some(h) => h.to_lowercase(),
            None => own_host
                .or_else(|| {
                    cwd.as_deref().and_then(|cwd| {
                        ochre_git::vcs::github_repo(std::path::Path::new(cwd), "origin")
                            .ok()
                            .flatten()
                            .map(|(h, _)| h)
                    })
                })
                .unwrap_or_else(|| "github.com".to_owned()),
        };
        let kind = self
            .forge_env(
                &cwd.as_deref()
                    .map_or_else(|| self.inner.config.home.clone(), std::path::PathBuf::from),
            )
            .kind_for_host(&host)
            .unwrap_or(crate::forge::ForgeKind::GitHub);
        let depth = repository.split('/').count();
        if repository.split('/').any(str::is_empty)
            || (kind == crate::forge::ForgeKind::GitHub && depth != 2)
            || depth < 2
        {
            return Err(invalid(format!(
                "{repository} is not an owner/name repository."
            )));
        }
        Ok(Target {
            url: change_request_url(kind, &host, &repository, number),
            host,
            repository,
            number,
        })
    }

    fn pull_request_links(&self, thread_id: &ThreadId) -> Result<Vec<PullRequestLink>, OchreError> {
        self.read(|s| s.threads.get(thread_id).map(|t| t.pull_requests.clone()))
            .ok_or_else(|| CommandError::NotFound(format!("thread {thread_id}")).into())
    }

    pub(crate) async fn set_pull_request_links(
        &self,
        thread_id: &ThreadId,
        pull_requests: Vec<PullRequestLink>,
    ) -> Result<(), OchreError> {
        self.dispatch(Command::SetThreadPullRequests {
            thread_id: thread_id.clone(),
            pull_requests,
        })
        .await
    }

    /// Links pull requests to the thread. Already linked ones are read again, which is how an
    /// agent refreshes one whose thread the sweep skips; a watched one is left to its watch.
    pub async fn link_pull_requests(
        &self,
        thread_id: &ThreadId,
        targets: &[Target],
    ) -> Result<(), OchreError> {
        let existing = self.pull_request_links(thread_id)?;
        let fresh: Vec<Target> = targets
            .iter()
            .filter(|t| !existing.iter().any(|l| same(l, t) && l.watch.is_some()))
            .cloned()
            .collect();
        // Their title and state for the list, when GitHub answers; the sweep keeps watched ones
        // current.
        let cwd = self.read(|s| s.thread_cwd(thread_id));
        let forges: Vec<_> = fresh
            .iter()
            .map(|t| self.forge_in(cwd.clone(), &t.host))
            .collect();
        let reads = {
            let fresh = fresh.clone();
            tokio::task::spawn_blocking(move || {
                fresh
                    .iter()
                    .zip(forges)
                    .map(|(t, f)| f.pull_request(&t.host, &t.repository, t.number).ok())
                    .collect::<Vec<_>>()
            })
            .await
            .unwrap_or_default()
        };
        let mut links = self.pull_request_links(thread_id)?;
        for (i, t) in fresh.iter().enumerate() {
            let read = reads.get(i).cloned().flatten();
            if let Some(link) = links.iter_mut().find(|l| same(l, t)) {
                if let Some(read) = read.filter(|_| link.watch.is_none()) {
                    link.state = Some(state_name(read.state).to_owned());
                    link.title = Some(read.title);
                }
                continue;
            }
            links.push(PullRequestLink {
                url: t.url.clone(),
                host: t.host.clone(),
                repository: t.repository.clone(),
                number: t.number,
                linked_at: now_ms(),
                state: read.as_ref().map(|p| state_name(p.state).to_owned()),
                title: read.map(|p| p.title),
                watch: None,
                ended_watch: None,
            });
        }
        self.set_pull_request_links(thread_id, links).await
    }

    /// Unlinks pull requests from the thread, ending their watches; answers how many were linked.
    pub async fn unlink_pull_requests(
        &self,
        thread_id: &ThreadId,
        targets: &[Target],
    ) -> Result<usize, OchreError> {
        let mut links = self.pull_request_links(thread_id)?;
        for target in targets {
            self.note_stopped(stop_key(thread_id, target));
        }
        let before = links.len();
        links.retain(|l| !targets.iter().any(|t| same(l, t)));
        let removed = before - links.len();
        self.set_pull_request_links(thread_id, links).await?;
        Ok(removed)
    }

    /// T3's `findPromptLinkPullRequestThread`: the most recently active thread that has this
    /// GitHub pull request linked. Side chats (which inherit their parent's links), subagents,
    /// workflow threads and archived threads are left out.
    pub fn thread_linked_to_pull_request(&self, repository: &str, number: u64) -> Option<ThreadId> {
        self.read(|s| {
            s.threads
                .values()
                .filter(|t| {
                    !t.archived
                        && t.side_chat.is_none()
                        && t.provider_subagent.is_none()
                        && t.workflow.is_none()
                        && t.pull_requests.iter().any(|l| {
                            l.host.eq_ignore_ascii_case("github.com")
                                && l.repository.eq_ignore_ascii_case(repository)
                                && l.number == number
                        })
                })
                .max_by_key(|t| t.updated_at)
                .map(|t| t.id.clone())
        })
    }

    pub fn thread_pull_requests(
        &self,
        thread_id: &ThreadId,
    ) -> Result<Vec<PullRequestLink>, OchreError> {
        self.pull_request_links(thread_id)
    }

    /// Starts or stops the thread's watch on a pull request, linking it when needed. A new
    /// watch first reads the pull request: an ended one is reported instead of watched.
    /// `until_merged` keeps the thread working until it ends, not only until checks finish.
    pub async fn watch_pull_request(
        &self,
        thread_id: &ThreadId,
        target: &Target,
        watching: bool,
        until_merged: Option<bool>,
    ) -> Result<WatchOutcome, OchreError> {
        let (cwd, delegated) = self
            .read(|s| {
                s.threads.get(thread_id).map(|t| {
                    (
                        s.thread_cwd(thread_id),
                        t.delegated_from.is_some() || t.provider_subagent.is_some(),
                    )
                })
            })
            .ok_or_else(|| {
                OchreError::from(CommandError::NotFound(format!("thread {thread_id}")))
            })?;
        if watching && delegated {
            return Err(invalid(
                "A subagent cannot watch a pull request; its parent thread can.",
            ));
        }
        let before = self
            .pull_request_links(thread_id)?
            .into_iter()
            .find(|l| same(l, target));
        let was_watching = before.as_ref().is_some_and(|l| l.watch.is_some());
        let mut outcome = WatchOutcome {
            target: target.clone(),
            watching,
            was_watching,
            state: None,
            checks_state: None,
            next: None,
        };
        if !watching {
            self.note_stopped(stop_key(thread_id, target));
        }
        let stops = self.times_stopped(thread_id, target);
        let mut start_read = None;
        if watching && !was_watching {
            let gh = self.forge_in(cwd, &target.host);
            let kind = gh.kind();
            let t = target.clone();
            let read = tokio::task::spawn_blocking(move || {
                gh.watch_read(&t.host, &t.repository, t.number)
            })
            .await
            .map_err(|e| invalid(e.to_string()))?;
            // A failed read leaves the start to the sweep, which retries.
            if let Ok(read) = read {
                if read.state != PrState::Open {
                    let state = state_name(read.state);
                    outcome.watching = false;
                    outcome.state = Some(state.into());
                    outcome.next = Some(crate::forge::reword(kind, already_ended_next(state)));
                    return Ok(outcome);
                }
                outcome.checks_state = checks_state(&read.checks).map(str::to_owned);
                start_read = Some(read);
            }
        }
        if !watching && !was_watching {
            return Ok(outcome);
        }
        // Called off while this read the pull request: the stop already returned, so it wins.
        if watching && !was_watching && self.times_stopped(thread_id, target) != stops {
            outcome.watching = false;
            return Ok(outcome);
        }
        let now = now_ms();
        let mut links = self.pull_request_links(thread_id)?;
        if !links.iter().any(|l| same(l, target)) {
            links.push(PullRequestLink {
                url: target.url.clone(),
                host: target.host.clone(),
                repository: target.repository.clone(),
                number: target.number,
                linked_at: now,
                state: None,
                title: None,
                watch: None,
                ended_watch: None,
            });
        }
        for link in links.iter_mut().filter(|l| same(l, target)) {
            if let Some(read) = &start_read {
                link.state = Some(state_name(read.state).into());
                link.title = Some(read.title.clone());
            }
            if !watching {
                link.ended_watch = link.watch.take();
            } else if let Some(w) = &mut link.watch {
                if let Some(u) = until_merged {
                    w.until_merged = u;
                }
            } else {
                // Watching again must not repeat check or conflict news the last watch told.
                let ended = link.ended_watch.clone();
                let pending_now = start_read
                    .as_ref()
                    .map(|r| checks_state(&r.checks) == Some("pending"));
                let mut w = PullRequestWatch {
                    started_at: now,
                    remarks_through: now,
                    awaiting_baseline: Some(WatchBaseline::All),
                    until_merged: until_merged.unwrap_or(false),
                    ..Default::default()
                };
                if let Some(e) = &ended {
                    w.head_sha = e.head_sha.clone();
                    w.failed_checks = e.failed_checks.clone();
                    w.passed = e.passed;
                    w.passed_checks = e.passed_checks.clone();
                    w.conflicting = e.conflicting;
                    w.rebase_required = e.rebase_required;
                    w.awaiting_baseline = e.awaiting_baseline;
                    w.owed_checks = e.owed_checks.clone();
                    w.awaiting_approval = e.awaiting_approval.clone();
                    w.approval_announced = e.approval_announced;
                    w.checks_awaited_since = e.checks_awaited_since;
                }
                // CI pending at the start may fail before the first read.
                let pending = pending_now.unwrap_or_else(|| {
                    ended
                        .as_ref()
                        .is_some_and(|e| e.checks_pending == Some(true))
                });
                if pending {
                    w.checks_pending = Some(true);
                }
                link.watch = Some(w);
            }
        }
        self.set_pull_request_links(thread_id, links).await?;
        if outcome.checks_state.as_deref() == Some("passing") {
            outcome.next = Some(CHECKS_ALREADY_PASSED_NEXT.into());
        }
        Ok(outcome)
    }

    /// Ends every watch on the thread (Stop on a waiting thread, and settling it).
    pub async fn end_pull_request_watches(&self, thread_id: &ThreadId) -> Result<(), OchreError> {
        self.end_watches(thread_id, None).await
    }

    /// [`Ochre::end_pull_request_watches`] by Stop, which the agent hears of with its next turn.
    pub(crate) async fn stop_pull_request_watches(
        &self,
        thread_id: &ThreadId,
    ) -> Result<(), OchreError> {
        self.end_watches(thread_id, Some(now_ms())).await
    }

    async fn end_watches(
        &self,
        thread_id: &ThreadId,
        stopped_at: Option<Millis>,
    ) -> Result<(), OchreError> {
        self.note_stopped(thread_id.to_string());
        let mut links = self.pull_request_links(thread_id)?;
        if !links.iter().any(|l| l.watch.is_some()) {
            return Ok(());
        }
        for l in links.iter_mut().filter(|l| l.watch.is_some()) {
            l.ended_watch = l.watch.take();
            if let Some(w) = &mut l.ended_watch {
                w.stopped_at = stopped_at;
            }
        }
        self.set_pull_request_links(thread_id, links).await
    }

    /// Sends a wake: a message carrying its notification, behind the running turn or, while a
    /// goal keeps that going, into it.
    async fn send_wake(&self, thread_id: &ThreadId, wake: Wake) -> Result<(), OchreError> {
        self.send_notice(thread_id, &wake.text, wake.notification, true)
            .await
    }

    /// The agent merged or closed it itself, through `gh` or `pull_request_merge`, so the end is
    /// no news to it.
    fn ended_by_agent(&self, thread_id: &ThreadId, link: &PullRequestLink, since: Millis) -> bool {
        let number = link.number.to_string();
        self.read(|s| {
            s.items_of(thread_id).any(|i| {
                i.created_at >= since
                    && matches!(&i.kind, ItemKind::ToolCall { name, input, is_error, .. } if {
                        if merges(name, input, link.number) {
                            return !is_error;
                        }
                        let text = input.to_string();
                        (text.contains("pr merge") || text.contains("pr close"))
                            && (text.contains(&number) || !text.chars().any(|c| c.is_ascii_digit()))
                    })
            })
        })
    }

    /// Updates one link's watch in place, unless it was unwatched or restarted meanwhile.
    async fn update_watched(
        &self,
        thread_id: &ThreadId,
        target: &Target,
        started_at: Millis,
        f: impl FnOnce(&mut PullRequestLink),
    ) -> bool {
        let Ok(mut links) = self.pull_request_links(thread_id) else {
            return false;
        };
        let Some(link) = links.iter_mut().find(|l| {
            same(l, target) && l.watch.as_ref().is_some_and(|w| w.started_at == started_at)
        }) else {
            return false;
        };
        f(link);
        self.set_pull_request_links(thread_id, links).await.is_ok()
    }

    /// One pass over every watched pull request: one read per pull request, one wake per thread.
    async fn sweep_pull_request_watches(&self, failures: &mut HashMap<String, u32>) {
        // (pull request) -> [(thread, link, cwd)]
        let mut groups: BTreeMap<String, Vec<(ThreadId, PullRequestLink, Option<String>)>> =
            BTreeMap::new();
        self.read(|s| {
            for t in s.threads.values().filter(|t| !t.archived) {
                for l in t.pull_requests.iter().filter(|l| l.watch.is_some()) {
                    let key = format!("{} {} {}", l.host, l.repository.to_lowercase(), l.number);
                    groups.entry(key).or_default().push((
                        t.id.clone(),
                        l.clone(),
                        s.thread_cwd(&t.id),
                    ));
                }
            }
        });
        failures.retain(|k, _| groups.contains_key(k));
        let mut viewers: HashMap<String, Option<String>> = HashMap::new();
        let mut wakes: BTreeMap<ThreadId, Vec<Wake>> = BTreeMap::new();
        for (key, members) in groups {
            let first = &members[0];
            let target = Target {
                host: first.1.host.clone(),
                repository: first.1.repository.clone(),
                number: first.1.number,
                url: first.1.url.clone(),
            };
            let gh = self.forge_in(first.2.clone(), &target.host);
            let kind = gh.kind();
            let since = members
                .iter()
                .filter_map(|m| m.1.watch.as_ref().map(|w| w.remarks_through))
                .min()
                .unwrap_or(0);
            if !viewers.contains_key(&target.host) {
                let (gh, host) = (gh.clone(), target.host.clone());
                let login = tokio::task::spawn_blocking(move || gh.login(&host).ok())
                    .await
                    .ok()
                    .flatten();
                viewers.insert(target.host.clone(), login);
            }
            let viewer = viewers.get(&target.host).cloned().flatten();
            let t = target.clone();
            let read = tokio::task::spawn_blocking(move || {
                let read = gh.watch_read(&t.host, &t.repository, t.number)?;
                let remarks = gh.remarks(&t.host, &t.repository, t.number, since).ok();
                Ok::<_, String>((read, remarks))
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
            let (read, remarks) = match read {
                Ok(r) => {
                    failures.remove(&key);
                    r
                }
                Err(e) => {
                    let n = failures.entry(key.clone()).or_insert(0);
                    *n += 1;
                    tracing::debug!(pr = %target.url, error = %e, "pull request watch read failed");
                    if *n >= READ_FAILURE_LIMIT {
                        failures.remove(&key);
                        for (thread, link, _) in &members {
                            let started = link.watch.as_ref().map_or(0, |w| w.started_at);
                            if self
                                .update_watched(thread, &target, started, |l| {
                                    l.ended_watch = l.watch.take();
                                })
                                .await
                            {
                                wakes
                                    .entry(thread.clone())
                                    .or_default()
                                    .push(reworded(kind, give_up_message(link)));
                            }
                        }
                    }
                    continue;
                }
            };
            let now = now_ms();
            for (thread, link, _) in &members {
                let Some(watch) = &link.watch else { continue };
                let started = watch.started_at;
                if read.state != PrState::Open {
                    let state = state_name(read.state);
                    let ended = self
                        .update_watched(thread, &target, started, |l| {
                            l.state = Some(state.into());
                            l.title = Some(read.title.clone());
                            l.ended_watch = l.watch.take();
                        })
                        .await;
                    if ended && !self.ended_by_agent(thread, link, started) {
                        wakes
                            .entry(thread.clone())
                            .or_default()
                            .push(reworded(kind, end_message(link, &read)));
                    }
                    continue;
                }
                let report = evaluate(watch, &read, remarks.as_deref(), viewer.as_deref(), now);
                let exhausted = report.exhausted;
                let next = report.next.clone();
                let title = read.title.clone();
                let stored = self
                    .update_watched(thread, &target, started, |l| {
                        l.state = Some("open".into());
                        l.title = Some(title);
                        if exhausted {
                            l.watch = None;
                            l.ended_watch = Some(next);
                        } else {
                            l.watch = Some(next);
                        }
                    })
                    .await;
                if stored && !report.changes.is_empty() {
                    let head = report.next.head_sha.clone();
                    wakes.entry(thread.clone()).or_default().push(reworded(
                        kind,
                        watch_message(link, &read.base_branch, head.as_deref(), &report),
                    ));
                }
            }
        }
        for (thread, list) in wakes {
            if let Some(wake) = combine(list)
                && let Err(e) = self.send_wake(&thread, wake).await
            {
                tracing::warn!(%thread, error = %e, "pull request watch wake failed");
            }
        }
    }

    /// The two-minute sweep.
    pub(crate) fn start_pull_request_watches(&self) {
        let ochre = self.clone();
        tokio::spawn(async move {
            let mut failures = HashMap::new();
            loop {
                tokio::time::sleep(SWEEP).await;
                ochre.sweep_pull_request_watches(&mut failures).await;
            }
        });
    }

    /// Runs one sweep now (tests, and `ochre pr sweep`).
    pub async fn sweep_pull_request_watches_now(&self) {
        self.sweep_pull_request_watches(&mut HashMap::new()).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(name: &str, status: CheckStatus) -> WatchCheck {
        WatchCheck {
            name: name.into(),
            status,
            url: None,
            required: false,
            description: None,
        }
    }

    fn read(head: &str, checks: Vec<WatchCheck>) -> WatchRead {
        WatchRead {
            state: PrState::Open,
            title: "t".into(),
            base_branch: "main".into(),
            head_sha: Some(head.into()),
            checks,
            mergeability: Mergeability::Clean,
            rebase_required: Some(false),
            author: Some("me".into()),
            merged_by: None,
            merge_commit_sha: None,
        }
    }

    fn fresh() -> PullRequestWatch {
        PullRequestWatch {
            started_at: 1_000,
            remarks_through: 1_000,
            awaiting_baseline: Some(WatchBaseline::All),
            ..Default::default()
        }
    }

    fn remark(id: &str, who: &str, at: i64, body: &str) -> Remark {
        Remark {
            id: id.into(),
            author: Some(who.into()),
            body: body.into(),
            created_at: at,
            edited_at: None,
            path: None,
            url: None,
            review_state: None,
        }
    }

    /// T3 #62603: "review running" says nothing; findings and the edited result do.
    #[test]
    fn codex_progress_without_findings_wakes_nobody() {
        let summary = |status: &str, findings: serde_json::Value, heading: &str| {
            let state = serde_json::json!({
                "code_review": {
                    "commit_sha": "aaaaaaaaaa", "status": status,
                    "has_any_findings": findings, "has_unresolved_findings": findings
                },
                "security_review": {
                    "commit_sha": null, "status": null,
                    "has_any_findings": null, "has_unresolved_findings": null
                }
            });
            remark(
                "c1",
                "chatgpt-codex-connector[bot]",
                2_000,
                &format!(
                    "<!-- codex-pull-request-review-summary -->\n<!-- codex-review-state:v1 {state} -->\n\n<details>\n<summary><strong>Codex Review Summary</strong>: {heading}</summary>"
                ),
            )
        };
        let running = "\u{1f504} Running";
        let none = serde_json::Value::Null;
        assert!(is_review_acknowledgement(&summary(
            "running",
            none.clone(),
            running
        )));
        assert!(is_review_acknowledgement(&summary(
            "running",
            false.into(),
            running
        )));
        assert!(!is_review_acknowledgement(&summary(
            "running",
            true.into(),
            running
        )));
        assert!(!is_review_acknowledgement(&summary(
            "completed",
            false.into(),
            "\u{2705} Completed"
        )));
        assert!(!is_review_acknowledgement(&summary(
            "completed",
            none.clone(),
            running
        )));
        let mut inline = summary("running", none.clone(), running);
        inline.path = Some("a.rs".into());
        assert!(!is_review_acknowledgement(&inline));
        let mut somebody = summary("running", none.clone(), running);
        somebody.author = Some("octocat".into());
        assert!(!is_review_acknowledgement(&somebody));
        // A security review that found something is news.
        let mut security = summary("running", none, running);
        security.body = security.body.replace(
            r#""has_any_findings":null,"has_unresolved_findings":null,"status":null"#,
            r#""has_any_findings":true,"has_unresolved_findings":true,"status":"running""#,
        );
        assert!(security.body.contains(r#":true"#));
        assert!(!is_review_acknowledgement(&security));

        let first = evaluate(
            &fresh(),
            &read("a", vec![]),
            Some(&[summary("running", serde_json::Value::Null, running)]),
            Some("me"),
            3_000,
        );
        assert!(
            !first
                .changes
                .iter()
                .any(|c| matches!(c, Change::Remarks(_)))
        );
    }

    #[test]
    fn baseline_hides_old_news_then_failures_and_passes_wake() {
        use CheckStatus::*;
        // A failure from before the watch is no news; later the rerun passes.
        let r = evaluate(
            &fresh(),
            &read("a", vec![check("ci", Failure)]),
            None,
            None,
            2_000,
        );
        assert!(r.changes.is_empty(), "{:?}", r.changes);
        let r = evaluate(
            &r.next,
            &read("a", vec![check("ci", Pending)]),
            None,
            None,
            3_000,
        );
        assert!(r.changes.is_empty());
        let r = evaluate(
            &r.next,
            &read("a", vec![check("ci", Success)]),
            None,
            None,
            4_000,
        );
        assert_eq!(
            r.changes,
            vec![Change::ChecksPassed {
                count: 1,
                required: false
            }]
        );
        // A push that fails is news; the same failure again is not.
        let r = evaluate(
            &r.next,
            &read("b", vec![check("ci", Failure)]),
            None,
            None,
            5_000,
        );
        assert!(matches!(&r.changes[..], [Change::ChecksFailed(f)] if f[0].name == "ci"));
        let r = evaluate(
            &r.next,
            &read("b", vec![check("ci", Failure)]),
            None,
            None,
            6_000,
        );
        assert!(r.changes.is_empty());
    }

    #[test]
    fn pending_ci_at_the_start_reports_its_failure() {
        let mut w = fresh();
        w.checks_pending = Some(true);
        let r = evaluate(
            &w,
            &read("a", vec![check("ci", CheckStatus::Failure)]),
            None,
            None,
            2_000,
        );
        assert!(matches!(&r.changes[..], [Change::ChecksFailed(_)]));
    }

    #[test]
    fn required_checks_gate_and_owed_wake() {
        use CheckStatus::*;
        let mut req = check("build", Success);
        req.required = true;
        let mut w = fresh();
        w.awaiting_baseline = None;
        w.head_sha = Some("a".into());
        let r = evaluate(
            &w,
            &read("a", vec![req.clone(), check("lint", Pending)]),
            None,
            None,
            2_000,
        );
        assert_eq!(
            r.changes,
            vec![Change::ChecksPassed {
                count: 1,
                required: true
            }]
        );
        assert_eq!(r.next.owed_checks, vec!["lint".to_owned()]);
        let r = evaluate(
            &r.next,
            &read("a", vec![req, check("lint", Success)]),
            None,
            None,
            3_000,
        );
        assert_eq!(
            r.changes,
            vec![Change::ChecksPassed {
                count: 2,
                required: false
            }]
        );
    }

    #[test]
    fn comments_wake_and_own_and_seen_ones_do_not() {
        let mut w = fresh();
        w.awaiting_baseline = None;
        let remarks = vec![
            remark("c1", "reviewer", 2_000, "Please <b>rename</b> this `<b>`"),
            remark("c2", "me", 2_000, "done"),
            remark("c0", "reviewer", 500, "old"),
        ];
        let r = evaluate(&w, &read("a", vec![]), Some(&remarks), Some("me"), 2_500);
        let Change::Remarks(list) = &r.changes[0] else {
            panic!("{:?}", r.changes)
        };
        assert_eq!(list.len(), 1);
        assert_eq!(r.next.remarks_through, 2_000);
        assert_eq!(r.next.wakes, 1);
        let wake = watch_message(&link(), "main", Some("abcdef123"), &r);
        assert!(
            wake.text
                .contains("  - reviewer: \"Please rename this `<b>`\""),
            "{}",
            wake.text
        );
        let r = evaluate(
            &r.next,
            &read("a", vec![]),
            Some(&remarks),
            Some("me"),
            3_000,
        );
        assert!(r.changes.is_empty());
    }

    #[test]
    fn comment_only_wakes_run_out() {
        let mut w = fresh();
        w.awaiting_baseline = None;
        w.wakes = WAKE_LIMIT - 1;
        let remarks = vec![remark("c1", "bot", 2_000, "hi")];
        let r = evaluate(&w, &read("a", vec![]), Some(&remarks), Some("me"), 2_500);
        assert!(r.exhausted);
        let wake = watch_message(&link(), "main", None, &r);
        assert!(
            wake.text
                .ends_with("Call watch_pull_request to watch it again.")
        );
        assert!(wake.notification.pull_requests[0].watch_ended);
    }

    #[test]
    fn conflicts_rebases_and_no_checks() {
        let mut w = fresh();
        w.awaiting_baseline = None;
        w.head_sha = Some("a".into());
        w.checks_awaited_since = Some(0);
        let mut rd = read("a", vec![]);
        rd.mergeability = Mergeability::Conflicting;
        rd.rebase_required = Some(true);
        let r = evaluate(&w, &rd, None, None, NO_CHECKS_MS + 1);
        assert_eq!(
            r.changes,
            vec![
                Change::NoChecks { minutes: 15 },
                Change::Conflicting,
                Change::NeedsRebase
            ]
        );
        let wake = watch_message(&link(), "main", Some("a"), &r);
        assert_eq!(wake.notification.outcome, "failed");
        assert_eq!(
            wake.notification.summary,
            "#7: no checks reported, merge conflict, rebase required"
        );
        rd.mergeability = Mergeability::Unknown;
        let r = evaluate(&r.next, &rd, None, None, NO_CHECKS_MS + 2);
        assert!(r.changes.is_empty() && r.next.conflicting);
    }

    #[test]
    fn approval_holds_until_the_run_finishes() {
        use CheckStatus::*;
        let mut w = fresh();
        w.awaiting_baseline = None;
        let url = Some("https://github.com/o/r/actions/runs/42/job/1".to_owned());
        let mut gated = check("deploy", ActionRequired);
        gated.url = url.clone();
        let r = evaluate(&w, &read("a", vec![gated]), None, None, 2_000);
        assert!(matches!(
            &r.changes[..],
            [Change::ChecksAwaitingApproval(_)]
        ));
        assert_eq!(
            r.next.awaiting_approval,
            vec!["https://github.com/o/r/actions/runs/42".to_owned()]
        );
        let mut done = check("deploy", Success);
        done.url = url;
        let r = evaluate(&r.next, &read("a", vec![done]), None, None, 3_000);
        assert!(r.next.awaiting_approval.is_empty());
        assert_eq!(
            r.changes,
            vec![Change::ChecksPassed {
                count: 1,
                required: false
            }]
        );
    }

    fn link() -> PullRequestLink {
        PullRequestLink {
            url: "https://github.com/o/r/pull/7".into(),
            host: "github.com".into(),
            repository: "o/r".into(),
            number: 7,
            linked_at: 0,
            state: None,
            title: None,
            watch: None,
            ended_watch: None,
        }
    }

    #[test]
    fn messages_match_t3() {
        let mut rd = read("abcdef1234", vec![]);
        rd.state = PrState::Merged;
        rd.merged_by = Some("octo".into());
        rd.merge_commit_sha = Some("1234567890".into());
        let end = end_message(&link(), &rd);
        assert_eq!(
            end.text,
            "Pull request #7 (https://github.com/o/r/pull/7) was merged into main by octo as 1234567, so Ochre stopped watching it."
        );
        assert_eq!(end.notification.summary, "#7: merged, stopped watching");
        let a = Wake {
            text: format!("A\n\n{WATCHING_CLOSING}"),
            notification: Notification {
                outcome: "completed".into(),
                summary: "#1: x".into(),
                pull_requests: vec![],
                task: None,
            },
        };
        let both = combine(vec![a.clone(), end]).expect("one wake");
        assert!(both.text.starts_with("A\n\nPull request #7"));
        assert!(both.text.ends_with(WATCHING_CLOSING_PLURAL));
        assert_eq!(
            both.notification.summary,
            "#1: x; #7: merged, stopped watching"
        );
        assert_eq!(
            parse_pull_request_url("https://github.com/o/r/pull/7/files").map(|t| t.url),
            Some("https://github.com/o/r/pull/7".to_owned())
        );
        assert_eq!(
            snippet("<!-- hidden --> <details><summary>Hi</summary>there</details>"),
            "Hi there"
        );
    }

    fn watching(head: &str) -> PullRequestWatch {
        PullRequestWatch {
            awaiting_baseline: None,
            head_sha: Some(head.into()),
            ..fresh()
        }
    }

    fn next(w: &PullRequestWatch, rd: &WatchRead) -> Report {
        evaluate(w, rd, None, None, 2_000)
    }

    #[test]
    fn a_rebase_needed_again_after_a_push_is_news() {
        let mut w = watching("a");
        w.rebase_required = Some(true);
        // The push: the host has not worked it out yet.
        let mut rd = read("b", vec![]);
        rd.rebase_required = None;
        let r = next(&w, &rd);
        assert!(r.changes.is_empty());
        rd.rebase_required = Some(true);
        let r = next(&r.next, &rd);
        assert_eq!(r.changes, vec![Change::NeedsRebase]);
        assert!(next(&r.next, &rd).changes.is_empty());
    }

    #[test]
    fn a_pass_is_told_once_per_head_through_reruns() {
        use CheckStatus::*;
        let r = next(&watching("a"), &read("a", vec![check("ci", Success)]));
        assert!(matches!(&r.changes[..], [Change::ChecksPassed { .. }]));
        let r = next(&r.next, &read("a", vec![check("ci", Pending)]));
        let r = next(&r.next, &read("a", vec![check("ci", Success)]));
        assert!(r.changes.is_empty(), "{:?}", r.changes);
        // After a failure it is news again.
        let r = next(&r.next, &read("a", vec![check("ci", Failure)]));
        let r = next(&r.next, &read("a", vec![check("ci", Success)]));
        assert!(matches!(&r.changes[..], [Change::ChecksPassed { .. }]));
    }

    #[test]
    fn a_failure_first_seen_with_everything_finished_says_so() {
        use CheckStatus::*;
        let rd = read("a", vec![check("ci", Failure), check("lint", Success)]);
        let r = next(&watching("a"), &rd);
        assert!(
            matches!(
                &r.changes[..],
                [
                    Change::ChecksFailed(_),
                    Change::ChecksFinished { passed: 1, .. }
                ]
            ),
            "{:?}",
            r.changes
        );
        assert!(next(&r.next, &rd).changes.is_empty());
        // The failed wake lists every check when all failed.
        let all = next(&watching("a"), &read("a", vec![check("ci", Failure)]));
        assert!(matches!(&all.changes[..], [Change::ChecksFailed(_)]));
    }

    #[test]
    fn the_agents_own_merge_is_known_by_its_call() {
        use serde_json::json;
        let tool = "mcp__ochre__pull_request_merge";
        assert!(merges(tool, &json!({ "number": 7 }), 7));
        assert!(merges(
            "pull_request_merge",
            &json!({ "args": { "number": 7 } }),
            7
        ));
        assert!(merges(
            tool,
            &json!({ "url": "https://github.com/o/r/pull/7" }),
            7
        ));
        assert!(merges(tool, &json!({ "number": 9, "stack": true }), 7));
        assert!(!merges(tool, &json!({ "number": 8 }), 7));
        assert!(!merges(tool, &json!({ "number": 7, "auto": true }), 7));
        assert!(!merges("pull_request_read", &json!({ "number": 7 }), 7));
    }
}
