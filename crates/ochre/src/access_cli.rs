//! `ochre pair` and `ochre auth list|revoke|insecure` (T3's `t3 pair` and `t3 auth`): they talk to
//! the owner's HTTP routes with `endpoint.json`'s token, the owner credential, so a pairing link
//! is made by the machine's own user.

use anyhow::{Context, bail};
use clap::Subcommand;
use ochre_engine::access::pairing_url;
use ochre_mcp::Endpoint;
use ochre_wire::{AccessList, CreatedGrant, Scope};
use serde_json::{Value, json};

#[derive(Subcommand)]
pub enum AuthCmd {
    /// Open pairing links and paired sessions (no secrets).
    List {
        #[arg(long)]
        json: bool,
    },
    /// Ends a paired session (`s_...`) or cancels an unused pairing link (`g_...`), or every session
    /// with `--all`. Sockets of a revoked session close at once.
    Revoke {
        id: Option<String>,
        #[arg(long, conflicts_with = "id")]
        all: bool,
    },
    /// Allow (`on`) or refuse (`off`, the default) other machines over plain HTTP, pairing and
    /// paired sessions alike. Anyone on the network between can then read the traffic and use the
    /// session; HTTPS (`ochre network tailscale on`, `ochre network tunnel ...`) needs no such leave.
    Insecure { state: Switch },
}

#[derive(Clone, clap::ValueEnum)]
pub enum Switch {
    On,
    Off,
}

pub struct PairArgs {
    pub scopes: Vec<String>,
    pub label: Option<String>,
    pub url: Option<String>,
    /// A route id or kind from `ochre network status`.
    pub route: Option<String>,
    /// Turn Tailscale HTTPS on and use its address.
    pub tailscale: bool,
}

fn parse_scopes(names: &[String]) -> anyhow::Result<Vec<Scope>> {
    if names.is_empty() {
        // Not admin: a device that can hand out access is asked for by name.
        return Ok(vec![Scope::Read, Scope::Operate, Scope::Files]);
    }
    names
        .iter()
        .map(|n| {
            Scope::parse(n)
                .with_context(|| format!("unknown scope '{n}'; use read, operate, files or admin"))
        })
        .collect()
}

fn request(
    endpoint: &Endpoint,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> anyhow::Result<Value> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .into();
    let url = format!("http://127.0.0.1:{}{path}", endpoint.port);
    let builder = ureq::http::Request::builder()
        .method(method)
        .uri(url)
        .header("authorization", format!("Bearer {}", endpoint.token))
        .header("content-type", "application/json");
    let request = builder.body(body.map(|b| b.to_string()).unwrap_or_default())?;
    let mut response = agent.run(request)?;
    let status = response.status();
    let text = response.body_mut().read_to_string()?;
    let value: Value = serde_json::from_str(&text).unwrap_or(Value::String(text));
    if !status.is_success() {
        bail!(
            "{}",
            value["message"]
                .as_str()
                .map_or_else(|| format!("the owner answered {status}"), str::to_owned)
        );
    }
    Ok(value)
}

/// A pairing code for a window that signed in to this computer over SSH.
pub(crate) fn one_time_code(endpoint: &Endpoint, admin: bool) -> anyhow::Result<String> {
    let mut scopes = parse_scopes(&[])?;
    scopes.extend(admin.then_some(Scope::Admin));
    let body = json!({ "label": null, "scopes": scopes });
    let made = request(endpoint, "POST", "/api/auth/grants", Some(body))?;
    Ok(serde_json::from_value::<CreatedGrant>(made)?.secret)
}

/// The terminal QR for `text`, two rows of modules per line.
pub fn qr_text(text: &str) -> anyhow::Result<String> {
    use qrcode::render::unicode::Dense1x2;
    let code = qrcode::QrCode::new(text.as_bytes())?;
    Ok(code.render::<Dense1x2>().quiet_zone(true).build())
}

pub async fn pair(args: PairArgs) -> anyhow::Result<()> {
    let scopes = parse_scopes(&args.scopes)?;
    let endpoint = crate::owner::connect().await?;
    // The address first: no link is made when there is nowhere to point it.
    let (base, route) = crate::network_cli::pairing_base(
        &endpoint,
        args.url,
        args.route.as_deref(),
        args.tailscale,
    )?;
    let created: CreatedGrant = serde_json::from_value(request(
        &endpoint,
        "POST",
        "/api/auth/grants",
        Some(json!({ "label": args.label, "scopes": scopes })),
    )?)?;
    let url = pairing_url(&base, &created.secret);
    println!("{}", qr_text(&url)?);
    println!("{url}");
    let names: Vec<_> = created.scopes.iter().map(|s| s.name()).collect();
    println!(
        "\nOne-time link for {} ({}); it works once and expires in 10 minutes.\nTreat it like a password: do not paste it into logs or screenshots.",
        created.label.as_deref().unwrap_or("a new device"),
        names.join(", ")
    );
    if let Some(route) = route {
        println!("Address: {} ({}).", route.url, route.label());
    }
    if base.contains("127.0.0.1") || base.contains("localhost") {
        println!(
            "\nThis address only works on this machine. Other devices need a route to it: `ochre network tailscale on` or `ochre network tunnel quick`."
        );
    }
    Ok(())
}

pub async fn auth(cmd: AuthCmd) -> anyhow::Result<()> {
    let endpoint = crate::owner::connect().await?;
    match cmd {
        AuthCmd::List { json } => {
            let value = request(&endpoint, "GET", "/api/auth/access", None)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&value)?);
                return Ok(());
            }
            let list: AccessList = serde_json::from_value(value)?;
            println!("{}", describe(&list));
        }
        AuthCmd::Revoke { id, all } => {
            if all {
                let r = request(&endpoint, "POST", "/api/auth/revoke-others", None)?;
                println!("Revoked {} session(s).", r["revoked"]);
                return Ok(());
            }
            let id = id.context("give a session or link id, or --all")?;
            let path = if id.starts_with("g_") {
                format!("/api/auth/grants/{id}/revoke")
            } else {
                format!("/api/auth/sessions/{id}/revoke")
            };
            request(&endpoint, "POST", &path, None)?;
            println!("Revoked {id}.");
        }
        AuthCmd::Insecure { state } => {
            let allow = matches!(state, Switch::On);
            request(
                &endpoint,
                "POST",
                "/api/auth/insecure-pairing",
                Some(json!({ "allow": allow })),
            )?;
            println!(
                "Plain HTTP from other machines is {}.",
                if allow { "allowed" } else { "refused" }
            );
        }
    }
    Ok(())
}

fn describe(list: &AccessList) -> String {
    let names = |scopes: &[Scope]| {
        scopes
            .iter()
            .map(|s| s.name())
            .collect::<Vec<_>>()
            .join(",")
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    let mut out = String::new();
    if list.sessions.is_empty() && list.grants.is_empty() {
        return "No pairing links or client sessions.".to_owned();
    }
    for s in &list.sessions {
        out += &format!(
            "session {}  {}  [{}]  last seen {} min ago\n",
            s.id,
            s.label.as_deref().unwrap_or("-"),
            names(&s.scopes),
            (now - s.last_seen).max(0) / 60_000
        );
    }
    for g in &list.grants {
        out += &format!(
            "link    {}  {}  [{}]  expires in {} min\n",
            g.id,
            g.label.as_deref().unwrap_or("-"),
            names(&g.scopes),
            (g.expires_at - now).max(0) / 60_000
        );
    }
    out.trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    #![expect(clippy::unwrap_used, reason = "tests")]
    use super::*;

    #[test]
    fn scopes_default_to_everything_but_admin_and_unknown_names_fail() {
        assert_eq!(
            parse_scopes(&[]).unwrap(),
            [Scope::Read, Scope::Operate, Scope::Files]
        );
        assert_eq!(parse_scopes(&["admin".into()]).unwrap(), [Scope::Admin]);
        assert!(parse_scopes(&["root".into()]).is_err());
    }

    #[test]
    fn the_secret_stays_in_the_fragment_and_a_qr_renders() {
        let url = pairing_url("http://127.0.0.1:9/", "abc");
        assert_eq!(url, "http://127.0.0.1:9/pair#abc");
        let qr = qr_text(&url).unwrap();
        assert!(qr.lines().count() > 10);
    }
}
