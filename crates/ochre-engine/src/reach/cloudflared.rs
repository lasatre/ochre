//! `cloudflared` as a supervised child: a quick tunnel (a throwaway `*.trycloudflare.com` address)
//! or the user's own named tunnel (its token in the secret store). The supervisor is T3's
//! `ManagedEndpointRuntime` without its relay: a crash loop backs off, `/ready` on the
//! connector's metrics port is asked every 30 s and a connector that stays unready is restarted
//! (it resolves its edge only at startup, so a network change leaves it dialing stale
//! addresses), and a connector that ignores a polite stop is killed after a grace period.

use super::{Reach, ReachSettings, Timing, Tunnel, TunnelState, changed};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;

/// The `cloudflared` executable: `OCHRE_CLOUDFLARED_BIN`, else `cloudflared` on PATH, else where
/// the Windows installer puts it.
pub fn find_binary() -> PathBuf {
    if let Some(bin) = std::env::var_os("OCHRE_CLOUDFLARED_BIN").filter(|v| !v.is_empty()) {
        return bin.into();
    }
    if let Ok(found) = which::which("cloudflared") {
        return found;
    }
    #[cfg(windows)]
    {
        for dir in ["ProgramFiles(x86)", "ProgramFiles"] {
            if let Some(base) = std::env::var_os(dir) {
                let installed = PathBuf::from(base)
                    .join("cloudflared")
                    .join("cloudflared.exe");
                if installed.exists() {
                    return installed;
                }
            }
        }
    }
    PathBuf::from("cloudflared")
}

/// The quick tunnel's address in a log line: the first `https://<label>.trycloudflare.com`.
pub fn quick_url(line: &str) -> Option<String> {
    let start = line.find("https://")?;
    let rest = &line[start..];
    let end = rest
        .find(|c: char| c.is_whitespace() || c == '|' || c == '"' || c == '\'')
        .unwrap_or(rest.len());
    let url = &rest[..end];
    let host = url.strip_prefix("https://")?;
    let label = host.strip_suffix(".trycloudflare.com")?;
    (!label.is_empty() && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        .then(|| format!("{url}/"))
}

/// `127.0.0.1:PORT` out of "Starting metrics server on 127.0.0.1:PORT/metrics".
pub fn metrics_address(line: &str) -> Option<String> {
    let at = line.find("Starting metrics server on ")? + "Starting metrics server on ".len();
    let rest = &line[at..];
    let end = rest.find("/metrics").unwrap_or(rest.len());
    let addr = rest[..end].trim();
    let (host, port) = addr.rsplit_once(':')?;
    (host == "127.0.0.1" && port.parse::<u16>().is_ok()).then(|| addr.to_owned())
}

/// A connection to Cloudflare's edge came up.
pub fn is_registered(line: &str) -> bool {
    line.contains("Registered tunnel connection")
}

/// The public hostname of a named tunnel, from the connector's `/config` body: the first ingress
/// rule that names one.
pub fn config_hostname(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    value["config"]["ingress"]
        .as_array()?
        .iter()
        .find_map(|rule| rule["hostname"].as_str().filter(|h| !h.is_empty()))
        .map(str::to_owned)
}

/// Cloudflare saying the token is wrong, not a network problem.
pub fn rejects_token(line: &str) -> bool {
    let l = line.to_ascii_lowercase();
    l.contains("unauthorized")
        || l.contains("provided tunnel token is not valid")
        || l.contains("invalid tunnel secret")
}

/// A log line with the token removed, for the status and the log.
pub fn redact(line: &str, token: Option<&str>) -> String {
    match token {
        Some(t) if !t.is_empty() => line.replace(t, "<redacted>"),
        _ => line.to_owned(),
    }
}

/// How long to wait before the next start after a run of `uptime`, given the previous delay.
pub fn next_delay(previous: Duration, uptime: Duration, timing: &Timing) -> Duration {
    if uptime >= timing.stable_uptime {
        Duration::ZERO
    } else if previous.is_zero() {
        timing.backoff_base
    } else {
        (previous * 2).min(timing.backoff_max)
    }
}

/// What the connector was asked to do; a change restarts it.
#[derive(Clone, PartialEq, Eq, Debug)]
struct Key {
    tunnel: Tunnel,
    host_port: u16,
    token: Option<String>,
}

fn key_of(reach: &Reach, settings: &ReachSettings, port: u16) -> Key {
    Key {
        tunnel: settings.tunnel.clone(),
        host_port: port,
        token: matches!(settings.tunnel, Tunnel::Named { .. })
            .then(|| reach.tunnel_token())
            .flatten(),
    }
}

pub(super) async fn supervisor(reach: Arc<Reach>) {
    let mut rx = reach.subscribe();
    let mut port_rx = reach.subscribe_port();
    loop {
        let settings = rx.borrow_and_update().clone();
        let port = *port_rx.borrow_and_update();
        let key = key_of(&reach, &settings, port);
        let idle = |state: TunnelState| reach.update_status(|s| s.tunnel = state);
        match (&settings.tunnel, port) {
            (Tunnel::Off, _) => idle(TunnelState::Off),
            (_, 0) => idle(TunnelState::Starting),
            (Tunnel::Named { .. }, _) if key.token.is_none() => idle(TunnelState::MissingToken),
            _ => {
                let reach2 = reach.clone();
                let key2 = key.clone();
                tokio::select! {
                    () = supervise(&reach2, &key2) => {}
                    r = changed(&mut rx, &mut port_rx, &key, |s, p| key_of(&reach, s, p)) => {
                        if r.is_none() { return; }
                        continue;
                    }
                }
            }
        }
        // `reach.set_tunnel_token` nudges the settings channel, so a new token wakes this too.
        tokio::select! {
            r = rx.changed() => if r.is_err() { return; },
            r = port_rx.changed() => if r.is_err() { return; },
        }
    }
}

/// Runs the connector until cancelled, restarting it as T3 does. Returns by itself only when the
/// program cannot be found and the user must install it (the status says so; it is looked for
/// again on a timer).
async fn supervise(reach: &Arc<Reach>, key: &Key) {
    let mut delay = Duration::ZERO;
    let mut threshold = reach.timing().unready_checks;
    loop {
        let timing = reach.timing();
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        reach.update_status(|s| s.tunnel = TunnelState::Starting);
        let bin = reach.tools().cloudflared;
        let mut command = Command::new(&bin);
        command
            .args([
                "tunnel",
                "--no-autoupdate",
                "--loglevel",
                "info",
                "--output",
                "default",
                "--metrics",
                "127.0.0.1:0",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        match &key.tunnel {
            Tunnel::Quick => {
                command.args(["--url", &format!("http://127.0.0.1:{}", key.host_port)]);
            }
            Tunnel::Named { .. } => {
                command.arg("run");
                if let Some(token) = &key.token {
                    command.env("TUNNEL_TOKEN", token);
                }
            }
            Tunnel::Off => return,
        }
        #[cfg(windows)]
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let child = match command.spawn() {
            Ok(child) => child,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                reach.update_status(|s| s.tunnel = TunnelState::NotInstalled);
                tokio::time::sleep(timing.missing_every).await;
                continue;
            }
            Err(e) => {
                reach.update_status(|s| {
                    s.tunnel = TunnelState::Failed {
                        message: format!("could not start cloudflared: {e}"),
                    }
                });
                delay = next_delay(delay, Duration::ZERO, &timing);
                continue;
            }
        };
        let started = Instant::now();
        tracing::info!(pid = child.id(), "cloudflared started");
        let outcome = run_connector(reach, key, child, &mut threshold).await;
        let uptime = started.elapsed();
        delay = next_delay(delay, uptime, &timing);
        reach.update_status(|s| {
            s.tunnel = TunnelState::Failed {
                message: outcome.message(delay),
            }
        });
        tracing::warn!(?uptime, ?delay, "cloudflared exited; restarting");
    }
}

struct Outcome {
    exit: Option<i32>,
    /// Why the connector was stopped on purpose, if it was.
    stopped_for: Option<&'static str>,
    rejected_token: bool,
    last_error: Option<String>,
}

impl Outcome {
    fn message(&self, delay: Duration) -> String {
        let why = if self.rejected_token {
            "Cloudflare rejected the tunnel token".to_owned()
        } else if let Some(why) = self.stopped_for {
            why.to_owned()
        } else if let Some(line) = &self.last_error {
            line.clone()
        } else {
            match self.exit {
                Some(code) => format!("cloudflared stopped (exit code {code})"),
                None => "cloudflared stopped".to_owned(),
            }
        };
        if delay.is_zero() {
            why
        } else {
            format!("{why}; trying again in {} s", delay.as_secs().max(1))
        }
    }
}

/// Asks `url` once, answering its status and body; `None` when nothing answered in time.
async fn http_get(url: String, limit: Duration) -> Option<(u16, String)> {
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(limit))
            .http_status_as_error(false)
            .build()
            .into();
        let mut response = agent.get(&url).call().ok()?;
        let status = response.status().as_u16();
        let body = response.body_mut().read_to_string().unwrap_or_default();
        Some((status, body))
    })
    .await
    .ok()
    .flatten()
}

fn spawn_reader<R: tokio::io::AsyncRead + Unpin + Send + 'static>(
    pipe: R,
    tx: mpsc::UnboundedSender<String>,
) {
    tokio::spawn(async move {
        let mut lines = BufReader::new(pipe).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
}

/// Stops the connector: a polite request first where the platform has one, then a kill once the
/// grace has passed (a connector stuck on a dead socket can ignore the request for minutes).
async fn stop(child: &mut Child, grace: Duration) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        let _ = Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
        if tokio::time::timeout(grace, child.wait()).await.is_ok() {
            return;
        }
    }
    #[cfg(not(unix))]
    let _ = grace;
    let _ = child.kill().await;
}

async fn run_connector(
    reach: &Arc<Reach>,
    key: &Key,
    mut child: Child,
    threshold: &mut u32,
) -> Outcome {
    let timing = reach.timing();
    let token = key.token.as_deref();
    let (tx, mut lines) = mpsc::unbounded_channel::<String>();
    if let Some(out) = child.stdout.take() {
        spawn_reader(out, tx.clone());
    }
    if let Some(err) = child.stderr.take() {
        spawn_reader(err, tx);
    }
    let mut lines_open = true;
    let mut metrics: Option<String> = None;
    let mut registered = false;
    let mut public: Option<String> = match &key.tunnel {
        Tunnel::Named {
            hostname: Some(host),
        } if !host.trim().is_empty() => Some(format!("https://{}/", host.trim())),
        _ => None,
    };
    let mut verified = false;
    let mut unready = 0u32;
    let mut signature = reach.interface_signature();
    let mut outcome = Outcome {
        exit: None,
        stopped_for: None,
        rejected_token: false,
        last_error: None,
    };
    let start = tokio::time::Instant::now();
    let mut ready_tick = tokio::time::interval_at(start + timing.ready_every, timing.ready_every);
    let mut probe_tick = tokio::time::interval(timing.probe_every);
    let registration = tokio::time::sleep(timing.registration_timeout);
    tokio::pin!(registration);
    loop {
        tokio::select! {
            status = child.wait() => {
                outcome.exit = status.ok().and_then(|s| s.code());
                return outcome;
            }
            line = lines.recv(), if lines_open => {
                let Some(line) = line else { lines_open = false; continue };
                let line = redact(&line, token);
                tracing::debug!(target: "cloudflared", "{line}");
                if rejects_token(&line) {
                    outcome.rejected_token = true;
                }
                if line.contains(" ERR ") {
                    outcome.last_error = Some(line.chars().take(200).collect());
                }
                if let Some(addr) = metrics_address(&line) {
                    metrics = Some(addr);
                    reach.update_status(|s| s.tunnel = TunnelState::Connecting);
                }
                if matches!(key.tunnel, Tunnel::Quick)
                    && let Some(url) = quick_url(&line)
                {
                    public = Some(url);
                }
                if is_registered(&line) {
                    registered = true;
                    // A fresh connection answers again for the address it serves.
                    verified = false;
                }
            }
            _ = ready_tick.tick(), if metrics.is_some() => {
                let addr = metrics.clone().unwrap_or_default();
                let asked = http_get(format!("http://{addr}/ready"), timing.ready_timeout).await;
                let moved = {
                    let now = reach.interface_signature();
                    let moved = now != signature;
                    signature = now;
                    moved
                };
                match asked.map(|(status, _)| status) {
                    Some(200) => {
                        unready = 0;
                        *threshold = timing.unready_checks;
                    }
                    Some(503) => {
                        unready += 1;
                        if verified {
                            verified = false;
                            reach.update_status(|s| s.tunnel = TunnelState::Connecting);
                        }
                        // A network that came or went while the edge is unreachable is the case
                        // the connector cannot recover from by itself.
                        if unready >= *threshold || moved {
                            *threshold = (*threshold * 2).min(timing.unready_max);
                            outcome.stopped_for =
                                Some("cloudflared lost its connection to Cloudflare");
                            stop(&mut child, timing.kill_grace).await;
                            return outcome;
                        }
                    }
                    _ => {}
                }
            }
            _ = probe_tick.tick(), if registered && !verified => {
                if public.is_none()
                    && let Some(addr) = &metrics
                    && let Some((200, body)) =
                        http_get(format!("http://{addr}/config"), timing.ready_timeout).await
                    && let Some(host) = config_hostname(&body)
                {
                    public = Some(format!("https://{host}/"));
                }
                let Some(url) = public.clone() else { continue };
                if reach.verify(&url).await {
                    verified = true;
                    reach.update_status(|s| s.tunnel = TunnelState::Ready { url });
                } else {
                    reach.update_status(|s| s.tunnel = TunnelState::Unreachable { url });
                }
            }
            () = &mut registration, if !registered => {
                outcome.stopped_for = Some("cloudflared did not connect in time");
                stop(&mut child, timing.kill_grace).await;
                return outcome;
            }
        }
    }
}
