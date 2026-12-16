//! An app's content security policy and permissions (T3's `readMcpAppCsp`,
//! `mcpAppContentSecurityPolicy`, `injectMcpAppCsp`). The app declares which origins it needs; the
//! policy blocks every other one, Ochre's own included.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

const MAX_DOMAINS: usize = 32;
const MAX_DOMAIN_LENGTH: usize = 256;

/// The origins an app asked to reach, each a scheme-qualified origin with an optional leading
/// `*.`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Csp {
    pub connect_domains: Vec<String>,
    pub resource_domains: Vec<String>,
    pub frame_domains: Vec<String>,
    pub base_uri_domains: Vec<String>,
}

impl Csp {
    pub fn to_json(&self) -> Value {
        let mut object = Map::new();
        for (key, list) in [
            ("connectDomains", &self.connect_domains),
            ("resourceDomains", &self.resource_domains),
            ("frameDomains", &self.frame_domains),
            ("baseUriDomains", &self.base_uri_domains),
        ] {
            if !list.is_empty() {
                object.insert(key.into(), json!(list));
            }
        }
        Value::Object(object)
    }
}

/// What an app asked the browser for besides the network.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Permissions {
    pub camera: bool,
    pub microphone: bool,
    pub geolocation: bool,
    pub clipboard_write: bool,
}

impl Permissions {
    pub fn to_json(&self) -> Value {
        let mut object = Map::new();
        for (key, on) in [
            ("camera", self.camera),
            ("microphone", self.microphone),
            ("geolocation", self.geolocation),
            ("clipboardWrite", self.clipboard_write),
        ] {
            if on {
                object.insert(key.into(), json!({}));
            }
        }
        Value::Object(object)
    }
}

/// `^(?:https?|wss?)://(?:\*\.)?[a-z0-9-]+(?:\.[a-z0-9-]+)*(?::\d{1,5})?$`, case-insensitive:
/// only scheme-qualified origins with optional subdomain wildcards, so a value cannot widen or
/// break the policy.
fn is_domain(domain: &str) -> bool {
    if domain.chars().count() > MAX_DOMAIN_LENGTH {
        return false;
    }
    let lower = domain.to_ascii_lowercase();
    let Some(rest) = ["https://", "http://", "wss://", "ws://"]
        .iter()
        .find_map(|scheme| lower.strip_prefix(scheme))
    else {
        return false;
    };
    let rest = rest.strip_prefix("*.").unwrap_or(rest);
    let (host, port) = match rest.rsplit_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (rest, None),
    };
    if port.is_some_and(|p| !(1..=5).contains(&p.len()) || !p.bytes().all(|b| b.is_ascii_digit())) {
        return false;
    }
    !host.is_empty()
        && host.split('.').all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

fn read_domains(value: Option<&Value>) -> Vec<String> {
    let Some(list) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    list.iter()
        .filter_map(Value::as_str)
        .filter(|domain| is_domain(domain))
        .take(MAX_DOMAINS)
        .map(str::to_owned)
        .collect()
}

/// T3's `readMcpAppCsp`: the valid domains of each kind, or none when there are none.
pub fn read_csp(value: &Value) -> Option<Csp> {
    let object = value.as_object()?;
    let csp = Csp {
        connect_domains: read_domains(object.get("connectDomains")),
        resource_domains: read_domains(object.get("resourceDomains")),
        frame_domains: read_domains(object.get("frameDomains")),
        base_uri_domains: read_domains(object.get("baseUriDomains")),
    };
    (csp != Csp::default()).then_some(csp)
}

/// T3's `readMcpAppPermissions`.
pub fn read_permissions(value: &Value) -> Option<Permissions> {
    let object = value.as_object()?;
    let has = |key: &str| object.get(key).is_some_and(Value::is_object);
    let permissions = Permissions {
        camera: has("camera"),
        microphone: has("microphone"),
        geolocation: has("geolocation"),
        clipboard_write: has("clipboardWrite"),
    };
    (permissions != Permissions::default()).then_some(permissions)
}

/// Blocks undeclared origins, including the page's own (T3's `mcpAppContentSecurityPolicy`).
pub fn content_security_policy(csp: Option<&Csp>) -> String {
    let resources = csp.map_or(String::new(), |c| c.resource_domains.join(" "));
    let list = |domains: Option<&Vec<String>>, fallback: &str| match domains {
        Some(domains) if !domains.is_empty() => domains.join(" "),
        _ => fallback.to_owned(),
    };
    let join = |head: &str| format!("{head} {resources}").trim().to_owned();
    [
        "default-src 'none'".to_owned(),
        join("script-src 'unsafe-inline'"),
        join("style-src 'unsafe-inline'"),
        join("img-src data: blob:"),
        join("font-src data:"),
        join("media-src data: blob:"),
        format!(
            "connect-src {}",
            list(csp.map(|c| &c.connect_domains), "'none'")
        ),
        // A blob: frame holds HTML the app already has and inherits its policy.
        format!(
            "frame-src blob: {}",
            csp.map_or(String::new(), |c| c.frame_domains.join(" "))
        )
        .trim()
        .to_owned(),
        "object-src 'none'".to_owned(),
        format!(
            "base-uri {}",
            list(csp.map(|c| &c.base_uri_domains), "'none'")
        ),
        "form-action 'none'".to_owned(),
    ]
    .join("; ")
}

fn escape_attribute(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
}

/// The doctype at the start of `html` (after an optional BOM and white space), as one slice.
fn doctype_end(html: &str) -> Option<usize> {
    let start = html.len() - html.trim_start_matches('\u{feff}').trim_start().len();
    let rest = &html[start..];
    if rest.len() >= 9 && rest.get(..9)?.eq_ignore_ascii_case("<!doctype") {
        return Some(start + rest.find('>')? + 1);
    }
    None
}

/// Puts the policy right after the doctype so it precedes every script (T3's `injectMcpAppCsp`).
pub fn inject_csp(html: &str, csp: Option<&Csp>) -> String {
    let meta = format!(
        "<meta http-equiv=\"Content-Security-Policy\" content=\"{}\">",
        escape_attribute(&content_security_policy(csp))
    );
    match doctype_end(html) {
        Some(end) => format!("{}{meta}{}", &html[..end], &html[end..]),
        None => format!("<!doctype html>{meta}{html}"),
    }
}

/// The fragment key a color scheme is passed under before `ui/initialize`.
pub const COLOR_SCHEME_KEY: &str = "ochre-color-scheme";

/// Makes the document read its initial scheme from the address fragment (T3's theme bootstrap
/// reads the frame URL's query): a `color-scheme` meta, which unlike an inline style survives the
/// app's own `<html style>`, and a listener that follows the host's `theme`. Placed after the
/// policy, ahead of the app's scripts.
pub fn inject_color_scheme(html: &str) -> String {
    let script = format!(
        "<script>(function(){{try{{var m=/[#&]{COLOR_SCHEME_KEY}=(light|dark)(?:&|$)/.exec(location.hash);if(m){{var t=document.createElement(\"meta\");t.name=\"color-scheme\";t.content=m[1];document.head.append(t);}}}}catch(e){{}}window.addEventListener(\"message\",function(e){{if(e.source!==window.parent)return;var d=e.data;if(!d||d.jsonrpc!==\"2.0\")return;var t=d.method===\"ui/notifications/host-context-changed\"?d.params&&d.params.theme:d.id!==undefined&&d.method===undefined?d.result&&d.result.hostContext&&d.result.hostContext.theme:undefined;if(t===\"light\"||t===\"dark\")document.documentElement.style.colorScheme=t;}});}})();</script>"
    );
    let prefix_end = {
        let after_doctype = doctype_end(html).unwrap_or(0);
        let rest = html[after_doctype..].trim_start();
        let skipped = html.len() - rest.len();
        if rest.starts_with("<meta http-equiv=\"Content-Security-Policy\"") {
            rest.find('>').map_or(after_doctype, |i| skipped + i + 1)
        } else {
            after_doctype
        }
    };
    format!("{}{script}{}", &html[..prefix_end], &html[prefix_end..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_that_declares_nothing_gets_no_network_and_not_ochres_origin() {
        let policy = content_security_policy(None);
        assert!(policy.contains("default-src 'none'"));
        assert!(policy.contains("connect-src 'none'"));
        assert!(policy.contains("frame-src blob:;"));
        assert!(!policy.contains("'self'"));
    }

    #[test]
    fn an_app_may_frame_its_own_blob_documents_beside_declared_frame_origins() {
        let policy = content_security_policy(Some(&Csp {
            frame_domains: vec!["https://embed.test".into()],
            ..Csp::default()
        }));
        assert!(policy.contains("frame-src blob: https://embed.test;"));
    }

    #[test]
    fn the_policy_allows_exactly_the_declared_origins() {
        let policy = content_security_policy(Some(&Csp {
            connect_domains: vec!["https://api.weather.test".into()],
            resource_domains: vec!["https://*.cdn.test".into()],
            ..Csp::default()
        }));
        assert!(policy.contains("connect-src https://api.weather.test"));
        assert!(policy.contains("script-src 'unsafe-inline' https://*.cdn.test"));
        assert!(policy.contains("img-src data: blob: https://*.cdn.test"));
    }

    #[test]
    fn the_policy_goes_after_the_doctype_and_ahead_of_every_script() {
        let html = "<!DOCTYPE html><html><head><script>x()</script></head></html>";
        let injected = inject_csp(html, None);
        assert!(
            injected.starts_with("<!DOCTYPE html><meta http-equiv=\"Content-Security-Policy\"")
        );
        assert!(
            injected.find("connect-src 'none'").expect("policy")
                < injected.find("<script>").expect("script")
        );
        assert!(inject_csp("<p>hi</p>", None).starts_with("<!doctype html><meta"));
    }

    #[test]
    fn the_color_scheme_script_keeps_the_stored_policy_first_and_vendor_scripts_after() {
        let stored = inject_csp("<html><head><script>vendor()</script></head></html>", None);
        let html = inject_color_scheme(&stored);
        let policy = html.find("Content-Security-Policy").expect("policy");
        let ours = html.find("ochre-color-scheme").expect("ours");
        let vendor = html.find("vendor()").expect("vendor");
        assert!(policy < ours && ours < vendor);
        let bare = inject_color_scheme("<p>x</p>");
        assert!(bare.starts_with("<script>"));
    }

    #[test]
    fn entries_that_could_widen_or_break_the_policy_are_dropped() {
        let read = read_csp(&json!({
            "connectDomains": [
                "https://ok.test", "*", "'self'", "https://evil.test; script-src *",
                "http://localhost:3000", "javascript:alert(1)", "https://a.test:123456",
                "https://.bad.test", "https://*.good.test", "wss://sock.test:8080",
            ],
            "resourceDomains": "https://not-an-array.test",
        }))
        .expect("some are valid");
        assert_eq!(
            read.connect_domains,
            [
                "https://ok.test",
                "http://localhost:3000",
                "https://*.good.test",
                "wss://sock.test:8080"
            ]
        );
        assert!(read.resource_domains.is_empty());
        assert_eq!(read_csp(&json!({"connectDomains": ["*"]})), None);
        assert_eq!(read_csp(&json!("x")), None);
    }

    #[test]
    fn at_most_32_domains_of_256_characters_are_kept() {
        let many: Vec<String> = (0..40).map(|n| format!("https://h{n}.test")).collect();
        let read = read_csp(&json!({"frameDomains": many})).expect("csp");
        assert_eq!(read.frame_domains.len(), 32);
        let long = format!("https://{}.test", "a".repeat(260));
        assert_eq!(read_csp(&json!({"frameDomains": [long]})), None);
    }

    #[test]
    fn permissions_are_the_four_the_app_declared_as_objects() {
        let read =
            read_permissions(&json!({"camera": {}, "microphone": true, "clipboardWrite": {}}))
                .expect("some");
        assert_eq!(
            read,
            Permissions {
                camera: true,
                clipboard_write: true,
                ..Permissions::default()
            }
        );
        assert_eq!(read.to_json(), json!({"camera": {}, "clipboardWrite": {}}));
        assert_eq!(read_permissions(&json!({})), None);
    }
}
