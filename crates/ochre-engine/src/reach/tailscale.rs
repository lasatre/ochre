//! `tailscale status --json` and `tailscale serve` (T3's `packages/tailscale`): read the node's
//! MagicDNS name, publish Ochre's host port as `https://<name>[:port]/`, and take the route down
//! again when it is ours. Everything goes through the `tailscale` CLI (`OCHRE_TAILSCALE_BIN`).

use crate::process::Tie as _;
use serde::Deserialize;
use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;

pub const DEFAULT_PORT: u16 = 443;

/// Bounds `tailscale status` (T3 measured 1.8 to 2.6 s on Windows).
const STATUS_TIMEOUT: Duration = Duration::from_millis(3_500);
const SERVE_TIMEOUT: Duration = Duration::from_secs(10);

/// What `tailscale status --json` says about this node.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// `tailscale down` keeps `Self` from the last netmap, so the DNS name alone does not mean
    /// the tailnet is reachable. `None` when the CLI omits BackendState.
    pub running: Option<bool>,
    pub magic_dns_name: Option<String>,
    pub tailnet_ipv4: Vec<String>,
    /// `tailscale serve --https` needs the `https` capability, which the control plane grants once
    /// the tailnet enables HTTPS certificates. `None` for a CLI that reports no capability map.
    pub https_enabled: Option<bool>,
}

#[derive(Deserialize)]
struct RawStatus {
    #[serde(rename = "BackendState")]
    backend_state: Option<Value>,
    #[serde(rename = "Self")]
    this: Option<RawSelf>,
}

#[derive(Deserialize)]
struct RawSelf {
    #[serde(rename = "DNSName")]
    dns_name: Option<Value>,
    #[serde(rename = "TailscaleIPs")]
    ips: Option<Value>,
    #[serde(rename = "CapMap")]
    cap_map: Option<Value>,
}

pub fn parse_status(json: &str) -> Result<Status, Error> {
    let raw: RawStatus = serde_json::from_str(json).map_err(|_| Error::Parse)?;
    let this = raw.this;
    let dns = this
        .as_ref()
        .and_then(|s| s.dns_name.as_ref())
        .and_then(Value::as_str)
        .map(|n| n.trim().trim_end_matches('.').to_owned())
        .filter(|n| !n.is_empty());
    let tailnet_ipv4 = this
        .as_ref()
        .and_then(|s| s.ips.as_ref())
        .and_then(Value::as_array)
        .map(|ips| {
            ips.iter()
                .filter_map(Value::as_str)
                .filter(|a| {
                    a.parse::<std::net::Ipv4Addr>()
                        .is_ok_and(super::interfaces::is_tailnet_v4)
                })
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let https_enabled = this
        .as_ref()
        .and_then(|s| s.cap_map.as_ref())
        .and_then(Value::as_object)
        .map(|caps| caps.contains_key("https"));
    Ok(Status {
        running: raw.backend_state.map(|s| s.as_str() == Some("Running")),
        magic_dns_name: dns,
        tailnet_ipv4,
        https_enabled,
    })
}

/// `https://<name>/`, with `:port` unless it is 443.
pub fn base_url(magic_dns_name: &str, serve_port: u16) -> String {
    if serve_port == DEFAULT_PORT {
        format!("https://{magic_dns_name}/")
    } else {
        format!("https://{magic_dns_name}:{serve_port}/")
    }
}

/// Failure kinds named without quoting the CLI: its stderr can hold auth keys and node names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Diagnostic {
    NoExistingHandler,
    NotLoggedIn,
    NotRunning,
    PermissionDenied,
    UnsupportedTarget,
    Unknown,
}

pub fn diagnose(stderr: &str) -> Option<Diagnostic> {
    if stderr.trim().is_empty() {
        return None;
    }
    let s = stderr.to_ascii_lowercase();
    let has = |needle: &str| s.contains(needle);
    Some(if has("handler does not exist") {
        Diagnostic::NoExistingHandler
    } else if has("not logged in") || has("logged out") || has("needs login") || has("need login") {
        Diagnostic::NotLoggedIn
    } else if has("doesn't appear to be running")
        || has("tailscaled.service not running")
        || has("tailscale is stopped")
        || has("tailscaled: the system cannot find the file specified")
        || (has("failed to connect to local tailscale")
            && (has("connection refused")
                || has("no such file or directory")
                || has("cannot find the file")))
    {
        Diagnostic::NotRunning
    } else if has("permission denied")
        || has("access denied")
        || has("must be root")
        || has("operation not permitted")
    {
        Diagnostic::PermissionDenied
    } else if has("doesn't support connecting to remote destinations") {
        Diagnostic::UnsupportedTarget
    } else {
        Diagnostic::Unknown
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The CLI is not there (or could not start).
    Spawn(String),
    Timeout,
    Exit {
        code: i32,
        diagnostic: Option<Diagnostic>,
    },
    Parse,
    /// The tailnet has not enabled HTTPS certificates.
    HttpsDisabled,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Spawn(e) => write!(f, "could not start tailscale: {e}"),
            Self::Timeout => f.write_str("tailscale did not answer in time"),
            Self::Exit { code, .. } => write!(f, "tailscale exited with code {code}"),
            Self::Parse => f.write_str("could not read tailscale's answer"),
            Self::HttpsDisabled => f.write_str(
                "Tailscale Serve needs HTTPS enabled on the tailnet. Enable HTTPS certificates at https://login.tailscale.com/admin/dns.",
            ),
        }
    }
}

/// The `tailscale` executable: `OCHRE_TAILSCALE_BIN`, else `tailscale` on PATH, else where the
/// Windows installer puts it.
pub fn find_binary() -> PathBuf {
    if let Some(bin) = std::env::var_os("OCHRE_TAILSCALE_BIN").filter(|v| !v.is_empty()) {
        return bin.into();
    }
    if let Ok(found) = which::which("tailscale") {
        return found;
    }
    #[cfg(windows)]
    {
        let installed = PathBuf::from(r"C:\Program Files\Tailscale\tailscale.exe");
        if installed.exists() {
            return installed;
        }
    }
    PathBuf::from("tailscale")
}

#[derive(Clone, Debug)]
pub struct Cli {
    pub bin: PathBuf,
}

impl Cli {
    async fn run(&self, args: &[String], limit: Duration) -> Result<String, Error> {
        let mut command = tokio::process::Command::new(&self.bin);
        command
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        command.tie();
        #[cfg(windows)]
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let child = command.spawn().map_err(|e| Error::Spawn(e.to_string()))?;
        // Dropping the future on a timeout drops the child, which kills it.
        let output = tokio::time::timeout(limit, child.wait_with_output())
            .await
            .map_err(|_| Error::Timeout)?
            .map_err(|e| Error::Spawn(e.to_string()))?;
        let code = output.status.code().unwrap_or(-1);
        if code == 0 {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            Err(Error::Exit {
                code,
                diagnostic: diagnose(&String::from_utf8_lossy(&output.stderr)),
            })
        }
    }

    pub async fn status(&self) -> Result<Status, Error> {
        let out = self
            .run(&["status".into(), "--json".into()], STATUS_TIMEOUT)
            .await?;
        parse_status(&out)
    }

    /// Publishes `http://127.0.0.1:<local_port>` at `https://<name>[:serve_port]/`. Without the
    /// `https` capability `tailscale serve` prints an enablement notice and exits 0 (or blocks on
    /// it) having configured nothing, so that is checked first.
    pub async fn serve(&self, local_port: u16, serve_port: u16) -> Result<(), Error> {
        if let Ok(status) = self.status().await
            && status.https_enabled == Some(false)
        {
            return Err(Error::HttpsDisabled);
        }
        let args = [
            "serve".to_owned(),
            "--bg".into(),
            format!("--https={serve_port}"),
            format!("http://127.0.0.1:{local_port}"),
        ];
        self.run(&args, SERVE_TIMEOUT).await.map(|_| ())
    }

    /// Removes the web handler at `/` on `serve_port`. Naming the path matters: without one the
    /// CLI removes every handler on the port.
    pub async fn serve_off(&self, serve_port: u16) -> Result<(), Error> {
        let args = [
            "serve".to_owned(),
            format!("--https={serve_port}"),
            "--set-path=/".into(),
            "off".into(),
        ];
        self.run(&args, SERVE_TIMEOUT).await.map(|_| ())
    }

    pub async fn serve_status(&self) -> Result<String, Error> {
        self.run(
            &["serve".into(), "status".into(), "--json".into()],
            STATUS_TIMEOUT,
        )
        .await
    }
}

/// Who answers at the root of a Serve port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holder {
    /// Nobody.
    None,
    /// Ochre's host port: nothing to do.
    Ours,
    /// A loopback port nothing listens on (an unclean exit leaves one): ours to take back.
    Dead,
    /// Another live server or app: leave it alone.
    Other,
}

/// The loopback port a Serve proxy target dials, or `None` for another kind of target.
fn loopback_port(proxy: &str) -> Option<u16> {
    let proxy = proxy.trim();
    if let Ok(port) = proxy.parse::<u16>() {
        return Some(port);
    }
    let rest = proxy
        .strip_prefix("http://")
        .or_else(|| proxy.strip_prefix("https://"))
        .or_else(|| proxy.strip_prefix("https+insecure://"))
        .unwrap_or(proxy);
    let authority = rest.split(['/', '?', '#']).next()?;
    let (host, port) = authority.rsplit_once(':')?;
    let host = host.trim_matches(['[', ']']);
    matches!(host, "127.0.0.1" | "localhost" | "::1" | "0.0.0.0" | "::").then_some(())?;
    port.parse().ok()
}

/// The handlers at `/` of `serve_port`: for each, the loopback port it dials (`None` when it
/// dials something else). `None` when the status cannot be read.
pub fn root_proxies(json: &str, serve_port: u16) -> Option<Vec<Option<u16>>> {
    let value: Value = serde_json::from_str(json).ok()?;
    if value.is_null() {
        return Some(Vec::new());
    }
    let mut out = Vec::new();
    if let Some(tcp) = value.get("TCP").and_then(Value::as_object)
        && tcp
            .get(&serve_port.to_string())
            .is_some_and(|h| h.get("TCPForward").is_some())
    {
        out.push(None);
    }
    if let Some(web) = value.get("Web").and_then(Value::as_object) {
        for (host_port, site) in web {
            let port = host_port
                .rsplit_once(':')
                .and_then(|(_, p)| p.parse::<u16>().ok());
            if port != Some(serve_port) {
                continue;
            }
            let Some(root) = site.get("Handlers").and_then(|h| h.get("/")) else {
                continue;
            };
            out.push(
                root.get("Proxy")
                    .and_then(Value::as_str)
                    .and_then(loopback_port),
            );
        }
    }
    Some(out)
}

/// Who holds the root of `serve_port`, given a way to ask whether a loopback port has a listener.
pub fn holder(
    json: &str,
    serve_port: u16,
    ours: u16,
    listening: impl Fn(u16) -> bool,
) -> Option<Holder> {
    let proxies = root_proxies(json, serve_port)?;
    if proxies.is_empty() {
        return Some(Holder::None);
    }
    if proxies.contains(&Some(ours)) {
        return Some(Holder::Ours);
    }
    let live = proxies.iter().any(|p| match p {
        Some(port) => listening(*port),
        None => true,
    });
    Some(if live { Holder::Other } else { Holder::Dead })
}

/// Whether anything accepts connections on `127.0.0.1:port`.
pub fn is_listening(port: u16) -> bool {
    std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_millis(300),
    )
    .is_ok()
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    const RUNNING: &str = r#"{"BackendState":"Running","Self":{"DNSName":"desk.tail1234.ts.net.","TailscaleIPs":["100.101.102.103","fd7a:115c:a1e0::1"],"CapMap":{"https":[],"funnel":[]}}}"#;

    #[test]
    fn status_reads_name_addresses_and_the_https_capability() {
        let s = parse_status(RUNNING).unwrap();
        assert_eq!(s.running, Some(true));
        assert_eq!(s.magic_dns_name.as_deref(), Some("desk.tail1234.ts.net"));
        assert_eq!(s.tailnet_ipv4, ["100.101.102.103"]);
        assert_eq!(s.https_enabled, Some(true));
        let down =
            parse_status(r#"{"BackendState":"Stopped","Self":{"DNSName":"x.ts.net."}}"#).unwrap();
        assert_eq!(down.running, Some(false));
        assert_eq!(down.https_enabled, None);
        let off = parse_status(r#"{"BackendState":"Running","Self":{"CapMap":{}}}"#).unwrap();
        assert_eq!(off.https_enabled, Some(false));
        assert_eq!(off.magic_dns_name, None);
        assert_eq!(parse_status("nonsense"), Err(Error::Parse));
    }

    #[test]
    fn the_url_names_the_port_unless_it_is_443() {
        assert_eq!(base_url("desk.ts.net", 443), "https://desk.ts.net/");
        assert_eq!(base_url("desk.ts.net", 8443), "https://desk.ts.net:8443/");
    }

    #[test]
    fn stderr_becomes_a_label_never_quoted() {
        use Diagnostic::*;
        assert_eq!(diagnose(""), None);
        assert_eq!(diagnose("Tailscale is stopped."), Some(NotRunning));
        assert_eq!(
            diagnose("failed to connect to local tailscaled: connection refused"),
            Some(NotRunning)
        );
        assert_eq!(diagnose("Logged out."), Some(NotLoggedIn));
        assert_eq!(
            diagnose("access denied: tskey-secret"),
            Some(PermissionDenied)
        );
        assert_eq!(
            diagnose("serve proxy doesn't support connecting to remote destinations"),
            Some(UnsupportedTarget)
        );
        assert_eq!(diagnose("something else tskey-abc"), Some(Unknown));
    }

    #[test]
    fn the_root_holder_tells_ours_from_dead_from_another_app() {
        let serve = |proxy: &str| {
            format!(
                r#"{{"TCP":{{"443":{{"HTTPS":true}}}},"Web":{{"desk.ts.net:443":{{"Handlers":{{"/":{{"Proxy":"{proxy}"}}}}}}}}}}"#
            )
        };
        let dead = |_| false;
        let live = |_| true;
        assert_eq!(holder("null", 443, 4000, dead), Some(Holder::None));
        assert_eq!(holder("{}", 443, 4000, dead), Some(Holder::None));
        assert_eq!(
            holder(&serve("http://127.0.0.1:4000"), 443, 4000, dead),
            Some(Holder::Ours)
        );
        assert_eq!(
            holder(&serve("127.0.0.1:4000"), 443, 4000, dead),
            Some(Holder::Ours)
        );
        assert_eq!(
            holder(&serve("http://localhost:4000"), 443, 4000, dead),
            Some(Holder::Ours)
        );
        assert_eq!(
            holder(&serve("http://127.0.0.1:5000"), 443, 4000, dead),
            Some(Holder::Dead)
        );
        assert_eq!(
            holder(&serve("http://127.0.0.1:5000"), 443, 4000, live),
            Some(Holder::Other)
        );
        assert_eq!(
            holder(&serve("http://192.168.1.9:80"), 443, 4000, dead),
            Some(Holder::Other)
        );
        // Another port is not this port's business.
        assert_eq!(
            holder(&serve("http://127.0.0.1:5000"), 8443, 4000, live),
            Some(Holder::None)
        );
        assert_eq!(holder("not json", 443, 4000, dead), None);
    }
}
