//! Bitbucket Pipelines behind a pull request's checks (T3 #58527): the logs of the steps that
//! failed, and running a pipeline again.

use std::collections::HashMap;

use serde_json::{Value, json};

use super::json::{status_error, text, trimmed};
use super::{BitbucketHost, MAX_PAGES};
use crate::forge::{ForgeError, ForgeErrorReason};
use crate::github_pr::{CheckLog, CheckRef, CheckRerun, tail_log_lines};

/// A pipeline keeps one log per step; these many failed ones fit a reply.
const MAX_STEP_LOGS: usize = 3;
const LOG_MAX_BYTES: usize = 16 * 1024 * 1024;
const NOT_A_PIPELINE: &str =
    "This check does not link to a Bitbucket Pipelines run in this repository.";
const NO_STEP_LOG: &str = "Bitbucket holds no log for this step.";
const READ_DENIED: &str = "Your Bitbucket token can't read Pipelines. Use an API token with the read:pipeline:bitbucket scope, or an access token with Pipelines read access.";
const WRITE_DENIED: &str = "Your Bitbucket token can't run Pipelines. Use an API token with the write:pipeline:bitbucket scope, or an access token with Pipelines write access.";

/// The run a check links to, and the commit the check is on.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Run {
    build: String,
    commit: String,
}

/// The run's number in a link to a pipeline of `repo`: by its path, or in the fragment of
/// `addon/pipelines/home`.
fn build_number(link: &str, repo: &str) -> Option<String> {
    let url = url::Url::parse(link).ok()?;
    if url.origin().ascii_serialization() != "https://bitbucket.org" {
        return None;
    }
    let full = match url.fragment() {
        Some(fragment) => format!("{}#{fragment}", url.path()),
        None => url.path().to_owned(),
    };
    let mut parts = full.strip_prefix('/')?.splitn(3, '/');
    let (workspace, slug, rest) = (parts.next()?, parts.next()?, parts.next()?);
    if !format!("{workspace}/{slug}").eq_ignore_ascii_case(repo) {
        return None;
    }
    let after = ["pipelines/results/", "addon/pipelines/home#!/results/"]
        .iter()
        .find_map(|prefix| rest.strip_prefix(prefix))?;
    let digits = after.bytes().take_while(u8::is_ascii_digit).count();
    let (number, end) = after.split_at(digits);
    (!number.is_empty()
        && !number.starts_with('0')
        && (end.is_empty() || end.starts_with(['/', '#'])))
    .then(|| number.to_owned())
}

struct Pipeline {
    uuid: String,
    completed: bool,
    /// The "Run a pipeline" body that starts it again; none when that would not repeat this run.
    rerun: Option<Value>,
}

/// The target "Run a pipeline" documents for each kind of pipeline, filled in from one that ran.
/// Bitbucket picks a branch's or tag's pipeline from the ref, so only a custom one is named.
fn rerun_target(target: &Value) -> Option<Value> {
    let commit = trimmed(&target["commit"]["hash"])?;
    let selector = trimmed(&target["selector"]["type"]);
    let pattern = trimmed(&target["selector"]["pattern"]);
    let custom = (selector.as_deref() == Some("custom"))
        .then(|| Some(json!({ "type": "custom", "pattern": pattern.clone()? })))
        .flatten();
    let kind = target["type"].as_str()?;
    Some(match kind {
        "pipeline_pullrequest_target" => {
            let mut named = json!({ "type": selector? });
            if let Some(pattern) = pattern {
                named["pattern"] = json!(pattern);
            }
            json!({
                "type": kind,
                "source": trimmed(&target["source"])?,
                "destination": trimmed(&target["destination"])?,
                "destination_commit": { "hash": trimmed(&target["destination_commit"]["hash"])? },
                "commit": { "hash": commit },
                "pullrequest": { "id": target["pullrequest"]["id"].as_u64()?.to_string() },
                "selector": named,
            })
        }
        "pipeline_ref_target" => {
            let mut body = json!({
                "type": kind,
                "ref_type": trimmed(&target["ref_type"])?,
                "ref_name": trimmed(&target["ref_name"])?,
                "commit": { "type": "commit", "hash": commit },
            });
            if let Some(custom) = custom {
                body["selector"] = custom;
            }
            body
        }
        "pipeline_commit_target" => json!({
            "type": kind,
            "commit": { "type": "commit", "hash": commit },
            "selector": custom?,
        }),
        _ => return None,
    })
}

struct Step {
    uuid: String,
    name: String,
    /// False for a step that waits, or that Bitbucket passed over.
    ran: bool,
    failed: bool,
}

fn step(v: &Value) -> Option<Step> {
    let result = text(&v["state"]["result"]["name"]).to_uppercase();
    // Bitbucket dates a step it passed over too: after a failure, or by its condition.
    let ran =
        trimmed(&v["started_on"]).is_some() && !matches!(result.as_str(), "NOT_RUN" | "SKIPPED");
    Some(Step {
        uuid: trimmed(&v["uuid"])?,
        name: trimmed(&v["name"]).unwrap_or_else(|| "Unnamed step".to_owned()),
        ran,
        failed: ran && matches!(result.as_str(), "FAILED" | "ERROR"),
    })
}

fn encoded(text: &str) -> String {
    url::form_urlencoded::byte_serialize(text.as_bytes()).collect()
}

/// Sign-in and rate limit failures fail the call (`Err`); the rest are this check's (`Ok(Err)`).
fn or_detail<T>(
    read: Result<T, ForgeError>,
    denied: &str,
    not_found: &str,
) -> Result<Result<T, String>, ForgeError> {
    match read {
        Ok(v) => Ok(Ok(v)),
        Err(e) => match e.reason {
            ForgeErrorReason::Unauthenticated | ForgeErrorReason::RateLimited => Err(e),
            ForgeErrorReason::Forbidden => Ok(Err(denied.to_owned())),
            ForgeErrorReason::NotFound => Ok(Err(not_found.to_owned())),
            _ => Ok(Err(e.message)),
        },
    }
}

impl BitbucketHost {
    fn run_of(&self, check: &CheckRef, repo: &str) -> Option<Run> {
        let link = check.url.as_deref()?;
        let commits = self.check_commits.lock().unwrap_or_else(|e| e.into_inner());
        Some(Run {
            build: build_number(link, repo)?,
            commit: commits.get(link)?.clone(),
        })
    }

    /// The run, which must have built the commit the check is on: the link alone is the word of
    /// whoever posted the status.
    fn pipeline(&self, path: &str, run: &Run) -> Result<Result<Pipeline, String>, ForgeError> {
        let read = or_detail(
            self.get(&format!("{path}/pipelines/{}", run.build)),
            READ_DENIED,
            &format!(
                "Bitbucket has no pipeline {} in this repository.",
                run.build
            ),
        )?;
        let v = match read {
            Ok(v) => v,
            Err(detail) => return Ok(Err(detail)),
        };
        let target = &v["target"];
        let built = trimmed(&target["commit"]["hash"]).unwrap_or_default();
        if !built.eq_ignore_ascii_case(&run.commit) {
            return Ok(Err(
                "This check links to a pipeline that built another commit.".to_owned(),
            ));
        }
        Ok(trimmed(&v["uuid"])
            .map(|uuid| Pipeline {
                uuid,
                completed: text(&v["state"]["name"]).eq_ignore_ascii_case("COMPLETED"),
                // A secured variable reads back empty, so a run that had some cannot be repeated.
                rerun: (v["has_variables"] != true)
                    .then(|| rerun_target(target))
                    .flatten()
                    .map(|target| json!({ "target": target })),
            })
            .ok_or_else(|| "Bitbucket returned an incomplete pipeline.".to_owned()))
    }

    /// One step's log and whether it was cut.
    fn step_log(&self, path: &str) -> Result<(String, bool), ForgeError> {
        let mut http = self.http()?;
        http.log = true;
        http.max_bytes = LOG_MAX_BYTES;
        let resp = http
            .request("GET", path, None, "application/json")
            .map_err(|m| ForgeError::failed(format!("Bitbucket API failed. {m}")))?;
        if resp.ok() {
            Ok((resp.text(), resp.cut))
        } else {
            Err(status_error(&resp))
        }
    }

    /// The log tails of the steps that failed in each check's pipeline, or of its last step.
    pub(super) fn pipeline_logs(
        &self,
        repo: &str,
        checks: &[CheckRef],
        tail_lines: usize,
    ) -> Result<Vec<CheckLog>, ForgeError> {
        let path = Self::repo_path(repo)?;
        checks
            .iter()
            .map(|check| {
                let mut log = CheckLog {
                    name: check.name.clone(),
                    url: check.url.clone(),
                    log: None,
                    truncated: false,
                    detail: None,
                };
                match self.run_of(check, repo) {
                    None => log.detail = Some(NOT_A_PIPELINE.to_owned()),
                    Some(run) => {
                        if let Err(detail) = self.pipeline_log(&path, &run, tail_lines, &mut log)? {
                            log.detail = Some(detail);
                        }
                    }
                }
                Ok(log)
            })
            .collect()
    }

    fn pipeline_log(
        &self,
        path: &str,
        run: &Run,
        tail_lines: usize,
        out: &mut CheckLog,
    ) -> Result<Result<(), String>, ForgeError> {
        let pipeline = match self.pipeline(path, run)? {
            Ok(p) => p,
            Err(detail) => return Ok(Err(detail)),
        };
        let steps_path = format!("{path}/pipelines/{}/steps", encoded(&pipeline.uuid));
        let listed = or_detail(
            self.values(&format!("{steps_path}?pagelen=100"), MAX_PAGES),
            READ_DENIED,
            "Bitbucket has no steps for this pipeline.",
        )?;
        let steps: Vec<Step> = match listed {
            Ok((rows, _)) => rows.iter().filter_map(step).collect(),
            Err(detail) => return Ok(Err(detail)),
        };
        let failed: Vec<&Step> = steps.iter().filter(|s| s.failed).collect();
        // A check that is not failing has no failed step, so its last step stands for it. A
        // failed step shows only while the tail has a line for it.
        let shown: Vec<&Step> = if failed.is_empty() {
            steps.iter().rfind(|s| s.ran).into_iter().collect()
        } else {
            failed
                .iter()
                .copied()
                .take(MAX_STEP_LOGS.min(tail_lines.max(1)))
                .collect()
        };
        if shown.is_empty() {
            return Ok(Err("No step of this pipeline has run.".to_owned()));
        }
        let lines = tail_lines / shown.len();
        let (mut logs, mut notes) = (Vec::new(), Vec::new());
        for step in &shown {
            let read = or_detail(
                self.step_log(&format!("{steps_path}/{}/log", encoded(&step.uuid))),
                READ_DENIED,
                NO_STEP_LOG,
            )?;
            let (text, cut) = match read {
                Ok((text, _)) if text.is_empty() => {
                    notes.push(format!("{}: {NO_STEP_LOG}", step.name));
                    continue;
                }
                Ok(read) => read,
                Err(detail) => {
                    notes.push(format!("{}: {detail}", step.name));
                    continue;
                }
            };
            // A finished step's log ends with a blank line, which would take one of the tail's.
            let (tail, truncated) = tail_log_lines(text.trim_end(), lines);
            logs.push(format!("Step: {}\n{tail}", step.name));
            out.truncated |= truncated || cut;
            if cut {
                notes.push(format!(
                    "{}: The log is too large; this is from its start.",
                    step.name
                ));
            }
        }
        if failed.len() > shown.len() {
            let names: Vec<&str> = failed[shown.len()..]
                .iter()
                .map(|s| s.name.as_str())
                .collect();
            notes.push(format!("Failed steps not shown: {}.", names.join(", ")));
        }
        out.log = (!logs.is_empty()).then(|| logs.join("\n\n"));
        out.detail = (!notes.is_empty()).then(|| notes.join(" "));
        Ok(Ok(()))
    }

    /// Starts each check's pipeline again whole, once for checks that share it: Bitbucket
    /// documents no re-run of failed steps.
    pub(super) fn rerun_pipelines(&self, repo: &str, checks: &[CheckRef]) -> Vec<CheckRerun> {
        let mut outcomes: HashMap<Run, Option<String>> = HashMap::new();
        checks
            .iter()
            .map(|check| {
                let detail = match self.run_of(check, repo) {
                    None => Some(NOT_A_PIPELINE.to_owned()),
                    Some(run) => outcomes
                        .entry(run.clone())
                        .or_insert_with(|| {
                            self.rerun(repo, &run).unwrap_or_else(|e| Some(e.message))
                        })
                        .clone(),
                };
                CheckRerun {
                    name: check.name.clone(),
                    rerun: detail.is_none(),
                    detail,
                }
            })
            .collect()
    }

    /// `None` once the pipeline has started again, else why it did not.
    fn rerun(&self, repo: &str, run: &Run) -> Result<Option<String>, ForgeError> {
        let path = Self::repo_path(repo)?;
        let pipeline = match self.pipeline(&path, run)? {
            Ok(p) => p,
            Err(detail) => return Ok(Some(detail)),
        };
        if !pipeline.completed {
            return Ok(Some(
                "This pipeline has not finished, so there is nothing to re-run.".to_owned(),
            ));
        }
        let Some(body) = pipeline.rerun else {
            return Ok(Some(
                "Bitbucket's API cannot repeat this pipeline as it ran. Re-run it in Bitbucket."
                    .to_owned(),
            ));
        };
        Ok(or_detail(
            self.send("POST", &format!("{path}/pipelines/"), &body),
            WRITE_DENIED,
            "Bitbucket has no Pipelines for this repository.",
        )?
        .err())
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn only_a_link_to_this_repositorys_pipelines_names_a_run() {
        let number = |link: &str| build_number(link, "o/r");
        for link in [
            "https://bitbucket.org/o/r/pipelines/results/12",
            "https://bitbucket.org/O/R/pipelines/results/12/steps/%7Ba%7D",
            "https://bitbucket.org/o/r/addon/pipelines/home#!/results/12",
        ] {
            assert_eq!(number(link).as_deref(), Some("12"), "{link}");
        }
        for link in [
            "https://bitbucket.org/o/other/pipelines/results/12",
            "https://evil.example/o/r/pipelines/results/12",
            "http://bitbucket.org/o/r/pipelines/results/12",
            "https://bitbucket.org/o/r/pipelines/results/12x",
            "https://bitbucket.org/o/r/pipelines/results/0",
            "https://bitbucket.org/o/r/pull-requests/12",
            "u1",
        ] {
            assert_eq!(number(link), None, "{link}");
        }
    }

    #[test]
    fn a_run_is_repeated_only_as_it_ran() {
        let commit = json!({ "hash": "abc1234", "type": "commit" });
        let branch = json!({ "type": "pipeline_ref_target", "ref_type": "branch",
            "ref_name": "f1", "commit": commit, "selector": { "type": "branches", "pattern": "f*" } });
        assert_eq!(
            rerun_target(&branch).unwrap(),
            json!({ "type": "pipeline_ref_target", "ref_type": "branch", "ref_name": "f1",
                "commit": { "type": "commit", "hash": "abc1234" } })
        );
        let custom = json!({ "type": "custom", "pattern": "deploy" });
        let by_commit =
            json!({ "type": "pipeline_commit_target", "commit": commit, "selector": custom });
        assert_eq!(rerun_target(&by_commit).unwrap()["selector"], custom);
        let mut plain = by_commit.clone();
        plain["selector"] = json!({ "type": "default" });
        assert_eq!(rerun_target(&plain), None);
        let pull_request = json!({ "type": "pipeline_pullrequest_target", "source": "f1",
            "destination": "main", "destination_commit": { "hash": "def" }, "commit": commit,
            "pullrequest": { "id": 5 }, "selector": { "type": "pull-requests", "pattern": "**" } });
        let body = rerun_target(&pull_request).unwrap();
        assert_eq!(body["pullrequest"]["id"], "5");
        assert_eq!(body["selector"]["pattern"], "**");
        assert_eq!(
            rerun_target(&json!({ "type": "new_kind", "commit": commit })),
            None
        );
    }
}
