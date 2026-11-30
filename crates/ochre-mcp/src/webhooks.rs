//! Webhook delivery for the Events extension, as T3 runs it (Effect's `mcpWebhooks.ts` and T3's
//! `McpWebhookTransport.ts`): `events/subscribe` checks the endpoint with a signed challenge,
//! then POSTs each event signed the Standard Webhooks way, retrying with backoff.
//!
//! Subscriptions live in memory. Every grant is finite, so one lost in a restart comes back on
//! the client's next refresh, from its cursor.

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::IpAddr;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use base64::Engine as _;
use hmac::Mac as _;
use ochre_engine::Ochre;
use ochre_engine::milestones::{Filter, FollowItem};
use serde_json::{Value, json};
use sha2::Digest as _;

const MINUTE_MS: i64 = 60_000;
const MIN_TTL_MS: i64 = MINUTE_MS;
// Short grants because subscriptions live in memory: a restart loses them until the next refresh.
const MAX_TTL_MS: i64 = 60 * MINUTE_MS;
const DEFAULT_TTL_MS: i64 = 15 * MINUTE_MS;
const MAX_ATTEMPTS: u32 = 5;
// Retries wait 30 s, 1, 2 and 4 minutes: about 7.5 minutes in all.
const FIRST_RETRY_MS: i64 = 30_000;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
// Deliveries signed with the old secret before a rotation still verify for this long.
const ROTATION_GRACE_MS: i64 = 5 * MINUTE_MS;
const VERIFIED_FOR_MS: i64 = MAX_TTL_MS;
// A failed challenge is answered from here, so repeated subscribes cannot flood the endpoint.
const FAILED_FOR_MS: i64 = 5 * MINUTE_MS;
const VERIFICATIONS_PER_HOST_PER_MINUTE: usize = 10;
const MAX_SUBSCRIPTIONS: usize = 100;
const MAX_CHALLENGE_RESPONSE_BYTES: u64 = 8_192;
const MAX_CURSORS_SINCE_GAP: usize = 1_024;
const SECRET_PREFIX: &str = "whsec_";
/// Hosts that may receive webhooks although they are private or plain `http:` (T3's
/// `T3CODE_MCP_WEBHOOK_ALLOWED_HOSTS`): comma-separated names or addresses.
pub const ALLOWED_HOSTS_ENV: &str = "OCHRE_MCP_WEBHOOK_ALLOWED_HOSTS";
// Ochre has one bearer token, so every client is the same principal.
const PRINCIPAL: &str = "ochre";

type HmacSha256 = hmac::Hmac<sha2::Sha256>;

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn iso(ms: i64) -> String {
    ochre_engine::milestones::iso(ms)
}

fn random(n: usize) -> Vec<u8> {
    let mut bytes = vec![0; n];
    let _ = getrandom::fill(&mut bytes);
    bytes
}

fn b64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn invalid(message: &str) -> Value {
    json!({ "code": -32602, "message": message })
}

/// The grant for a suggested TTL: the default when none is given, `null` the longest.
pub fn grant_ttl(suggested: &Value) -> i64 {
    match suggested {
        Value::Null => MAX_TTL_MS,
        v => v
            .as_i64()
            .map_or(DEFAULT_TTL_MS, |t| t.clamp(MIN_TTL_MS, MAX_TTL_MS)),
    }
}

/// JSON with object keys sorted, so equal arguments serialize equally.
pub fn canonical_json(v: &Value) -> String {
    match v {
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(canonical_json).collect::<Vec<_>>().join(",")
        ),
        Value::Object(o) => {
            let mut keys: Vec<&String> = o.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .into_iter()
                .map(|k| format!("{}:{}", Value::from(k.as_str()), canonical_json(&o[k])))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        other => other.to_string(),
    }
}

fn allowed_hosts() -> HashSet<String> {
    std::env::var(ALLOWED_HOSTS_ENV)
        .unwrap_or_default()
        .split(',')
        .map(|h| h.trim().to_lowercase())
        .filter(|h| !h.is_empty())
        .collect()
}

fn host_of(url: &url::Url) -> String {
    url.host_str()
        .unwrap_or_default()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_lowercase()
}

/// T3's `isGloballyRoutable`: outside the IANA special-purpose ranges; IPv6 also in 2000::/3.
pub fn is_globally_routable(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let n = u32::from(v4);
            ![
                (0x0000_0000, 8),
                (0x0a00_0000, 8),
                (0x6440_0000, 10),
                (0x7f00_0000, 8),
                (0xa9fe_0000, 16),
                (0xac10_0000, 12),
                (0xc000_0000, 24),
                (0xc000_0200, 24),
                (0xc058_6300, 24),
                (0xc0a8_0000, 16),
                (0xc612_0000, 15),
                (0xc633_6400, 24),
                (0xcb00_7100, 24),
                (0xe000_0000, 4),
                (0xf000_0000, 4),
            ]
            .iter()
            .any(|&(net, bits)| n >> (32 - bits) == net >> (32 - bits))
        }
        IpAddr::V6(v6) => {
            let n = u128::from(v6);
            let within = |net: u128, bits: u32| n >> (128 - bits) == net >> (128 - bits);
            within(0x2000 << 112, 3)
                && !within(0x2001 << 112, 23)
                && !within((0x2001 << 112) | (0x0db8 << 96), 32)
                && !within(0x2002 << 112, 16)
                && !within(0x3fff << 112, 20)
        }
    }
}

/// The address check a subscribe makes; one answer whether the host is private or does not
/// resolve, so it reveals neither.
async fn check(url: &url::Url) -> bool {
    let host = host_of(url);
    if allowed_hosts().contains(&host) {
        return true;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return is_globally_routable(ip);
    }
    let target = format!("{host}:{}", url.port_or_known_default().unwrap_or(443));
    match tokio::time::timeout(Duration::from_secs(5), tokio::net::lookup_host(target)).await {
        Ok(Ok(addrs)) => {
            let addrs: Vec<_> = addrs.collect();
            !addrs.is_empty() && addrs.iter().all(|a| is_globally_routable(a.ip()))
        }
        _ => false,
    }
}

/// Resolves again as each delivery connects, to the address it checks, so DNS rebinding cannot
/// reach a private address.
#[derive(Debug)]
struct PublicOnly;

impl ureq::unversioned::resolver::Resolver for PublicOnly {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        let addrs = ureq::unversioned::resolver::DefaultResolver::default()
            .resolve(uri, config, timeout)?;
        let host = uri.host().unwrap_or_default().to_lowercase();
        let host = host.trim_start_matches('[').trim_end_matches(']');
        if !allowed_hosts().contains(host) && addrs.iter().any(|a| !is_globally_routable(a.ip())) {
            return Err(ureq::Error::HostNotFound);
        }
        Ok(addrs)
    }
}

fn agent() -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(REQUEST_TIMEOUT))
        .max_redirects(0)
        .http_status_as_error(false)
        .build();
    ureq::Agent::with_parts(
        config,
        ureq::unversioned::transport::DefaultConnector::new(),
        PublicOnly,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Failure {
    ConnectionRefused,
    Timeout,
    Tls,
    Http4xx,
    Http5xx,
    ChallengeFailed,
}

impl Failure {
    fn as_str(self) -> &'static str {
        match self {
            Failure::ConnectionRefused => "connection_refused",
            Failure::Timeout => "timeout",
            Failure::Tls => "tls_error",
            Failure::Http4xx => "http_4xx",
            Failure::Http5xx => "http_5xx",
            Failure::ChallengeFailed => "challenge_failed",
        }
    }
}

struct Keys {
    secret: String,
    key: Vec<u8>,
    previous: Option<(Vec<u8>, i64)>,
}

struct Sub {
    id: String,
    url: url::Url,
    keys: Mutex<Keys>,
    expires_at: Mutex<i64>,
    deadline_moved: tokio::sync::Notify,
    // Everything at or before it was acknowledged or given up on.
    watermark: Mutex<Option<String>>,
    last_delivery_at: Mutex<Option<i64>>,
    last_error: Mutex<Option<Failure>>,
    // After a gap the endpoint never took: the cursors handed out since, any of which a refresh
    // presents to say it saw past the gap. Until then every refresh is truncated.
    since_gap: Mutex<Option<VecDeque<Option<String>>>>,
    task: Mutex<Option<tokio::task::AbortHandle>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Sub {
    fn advance(&self, cursor: Option<String>) {
        *lock(&self.watermark) = cursor.clone();
        if let Some(since) = lock(&self.since_gap).as_mut() {
            since.push_back(cursor);
            if since.len() > MAX_CURSORS_SINCE_GAP {
                since.pop_front();
            }
        }
    }
}

#[derive(Default)]
struct Registry {
    subs: HashMap<String, Arc<Sub>>,
    pending: usize,
    verified: HashMap<String, i64>,
    failed: HashMap<String, (i64, Failure)>,
    verifying: HashMap<String, Arc<tokio::sync::Mutex<()>>>,
    by_host: HashMap<String, Vec<i64>>,
}

fn registry() -> &'static Mutex<Registry> {
    static R: OnceLock<Mutex<Registry>> = OnceLock::new();
    R.get_or_init(Default::default)
}

fn parse_url(v: &Value) -> Result<url::Url, Value> {
    let Some(text) = v.as_str() else {
        return Err(invalid("delivery.url is required"));
    };
    let Ok(mut url) = url::Url::parse(text) else {
        return Err(invalid("delivery.url is not a valid URL"));
    };
    let plain_ok = url.scheme() == "http" && allowed_hosts().contains(&host_of(&url));
    if url.scheme() != "https" && !plain_ok {
        return Err(invalid("delivery.url must use https"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid("delivery.url must not carry credentials"));
    }
    url.set_fragment(None);
    Ok(url)
}

fn parse_secret(v: &Value) -> Result<(String, Vec<u8>), Value> {
    let fail = || invalid("delivery.secret must be whsec_ and the base64 of 24 to 64 random bytes");
    let text = v.as_str().ok_or_else(fail)?;
    let encoded = text.strip_prefix(SECRET_PREFIX).ok_or_else(fail)?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|_| fail())?;
    if !(24..=64).contains(&bytes.len()) {
        return Err(fail());
    }
    Ok((text.to_owned(), bytes))
}

fn subscription_id(url: &url::Url, name: &str, args: &Value) -> String {
    let text = canonical_json(&json!([PRINCIPAL, url.as_str(), name, args]));
    let hex: String = sha2::Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("sub_{}", &hex[..32])
}

/// Bridge for clients predating SEP-3415 (as T3): the webhook-id is the eventId, derived per
/// subscription so two subscriptions to one URL never share it.
fn delivery_id(sub_id: &str, event_id: &str) -> String {
    let hash = sha2::Sha256::digest(format!("{sub_id}\0{event_id}").as_bytes());
    format!("evt_{}", &b64url(&hash)[..22])
}

pub fn sign(keys: &[&[u8]], webhook_id: &str, timestamp: i64, body: &str) -> String {
    keys.iter()
        .map(|key| {
            let mut mac = HmacSha256::new_from_slice(key).unwrap_or_else(|_| {
                HmacSha256::new_from_slice(&[0]).unwrap_or_else(|_| unreachable!())
            });
            mac.update(format!("{webhook_id}.{timestamp}.{body}").as_bytes());
            format!(
                "v1,{}",
                base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes())
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

enum Outcome {
    Delivered(Option<String>),
    Failed(Failure, bool),
}

/// One POST; the timestamp and signature are fresh on every attempt.
async fn send(sub: &Sub, body: String, webhook_id: String, read_body: bool) -> Outcome {
    if !check(&sub.url).await {
        return Outcome::Failed(Failure::ConnectionRefused, true);
    }
    let now = now_ms();
    let signature = {
        let k = lock(&sub.keys);
        let mut keys: Vec<&[u8]> = vec![&k.key];
        if let Some((prev, until)) = &k.previous
            && now < *until
        {
            keys.push(prev);
        }
        sign(&keys, &webhook_id, now / 1000, &body)
    };
    let (url, sub_id) = (sub.url.to_string(), sub.id.clone());
    let sent = tokio::task::spawn_blocking(move || {
        let response = agent()
            .post(&url)
            .header("content-type", "application/json")
            .header("webhook-id", &webhook_id)
            .header("webhook-timestamp", &(now / 1000).to_string())
            .header("webhook-signature", &signature)
            .header("x-mcp-subscription-id", &sub_id)
            .send(body);
        match response {
            Ok(mut r) => {
                let status = r.status().as_u16();
                if !(200..300).contains(&status) {
                    let category = if status >= 500 {
                        Failure::Http5xx
                    } else {
                        Failure::Http4xx
                    };
                    return Outcome::Failed(category, status != 410 && status != 413);
                }
                if !read_body {
                    return Outcome::Delivered(None);
                }
                let text = r
                    .body_mut()
                    .with_config()
                    .limit(MAX_CHALLENGE_RESPONSE_BYTES)
                    .read_to_string()
                    .ok();
                Outcome::Delivered(text)
            }
            Err(ureq::Error::Timeout(_)) => Outcome::Failed(Failure::Timeout, true),
            // Only the error's kind is read, never what the endpoint sent.
            Err(e) => {
                let text = format!("{e:?}").to_ascii_uppercase();
                let tls = ["CERT", "TLS", "SSL"].iter().any(|w| text.contains(w));
                Outcome::Failed(
                    if tls {
                        Failure::Tls
                    } else {
                        Failure::ConnectionRefused
                    },
                    true,
                )
            }
        }
    })
    .await;
    sent.unwrap_or(Outcome::Failed(Failure::ConnectionRefused, true))
}

/// Retries with backoff; gives up after a 410, a 413 or the last attempt. True once delivered.
async fn deliver(sub: &Arc<Sub>, body: String, webhook_id: String) -> bool {
    for attempt in 1..=MAX_ATTEMPTS {
        // A subscription that ended may have been replaced under its id.
        if lock(registry())
            .subs
            .get(&sub.id)
            .is_some_and(|s| !Arc::ptr_eq(s, sub))
        {
            return false;
        }
        let started = now_ms();
        match send(sub, body.clone(), webhook_id.clone(), false).await {
            Outcome::Delivered(_) => {
                *lock(&sub.last_delivery_at) = Some(now_ms());
                *lock(&sub.last_error) = None;
                return true;
            }
            Outcome::Failed(category, retryable) => {
                *lock(&sub.last_error) = Some(category);
                if !retryable || attempt >= MAX_ATTEMPTS {
                    return false;
                }
                // Counted from the attempt's start, so a slow endpoint does not stretch it.
                let wait = started + FIRST_RETRY_MS * 2i64.pow(attempt - 1) - now_ms();
                if wait > 0 {
                    tokio::time::sleep(Duration::from_millis(wait as u64)).await;
                }
            }
        }
    }
    false
}

fn message_id(kind: &str) -> String {
    format!("msg_{kind}_{}", b64url(&random(18)))
}

async fn control(sub: &Arc<Sub>, kind: &str, mut fields: Value) -> bool {
    fields["type"] = json!(kind);
    deliver(sub, fields.to_string(), message_id(kind)).await
}

fn callback_error(category: Failure) -> Value {
    json!({
        "code": -32027,
        "message": format!("The callback endpoint failed verification: {}", category.as_str()),
        "data": { "reason": category.as_str() }
    })
}

async fn handshake(sub: &Sub) -> Result<(), Failure> {
    let challenge = b64url(&random(32));
    let body = json!({ "type": "verification", "challenge": challenge }).to_string();
    match send(sub, body, message_id("verification"), true).await {
        Outcome::Failed(category, _) => Err(category),
        Outcome::Delivered(text) => {
            let echoed = text
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .and_then(|v| v["challenge"].as_str().map(str::to_owned));
            match echoed {
                Some(e) if constant_eq(e.as_bytes(), challenge.as_bytes()) => Ok(()),
                _ => Err(Failure::ChallengeFailed),
            }
        }
    }
}

fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Cached per URL either way; concurrent subscribes share one handshake.
async fn verify(sub: &Sub) -> Result<(), Value> {
    let key = sub.url.to_string();
    let gate = {
        let mut r = lock(registry());
        let now = now_ms();
        r.verified.retain(|_, until| *until > now);
        r.failed.retain(|_, (until, _)| *until > now);
        if r.verified.contains_key(&key) {
            return Ok(());
        }
        if let Some((_, category)) = r.failed.get(&key) {
            return Err(callback_error(*category));
        }
        r.verifying.entry(key.clone()).or_default().clone()
    };
    let _held = gate.lock().await;
    let host = host_of(&sub.url);
    {
        let mut r = lock(registry());
        if r.verified.contains_key(&key) {
            return Ok(());
        }
        if let Some((_, category)) = r.failed.get(&key) {
            return Err(callback_error(*category));
        }
        let now = now_ms();
        let recent: Vec<i64> = r
            .by_host
            .get(&host)
            .map(|t| {
                t.iter()
                    .copied()
                    .filter(|at| *at > now - MINUTE_MS)
                    .collect()
            })
            .unwrap_or_default();
        if recent.len() >= VERIFICATIONS_PER_HOST_PER_MINUTE {
            r.by_host.insert(host, recent);
            return Err(json!({
                "code": -32025,
                "message": "Too many callback verifications for this host",
                "data": { "limit": "verifications", "max": VERIFICATIONS_PER_HOST_PER_MINUTE }
            }));
        }
        r.by_host
            .retain(|_, times| times.iter().any(|at| *at > now - MINUTE_MS));
        let mut times = recent;
        times.push(now);
        r.by_host.insert(host, times);
    }
    let result = handshake(sub).await;
    let mut r = lock(registry());
    r.verifying.remove(&key);
    match result {
        Ok(()) => {
            r.verified.insert(key, now_ms() + VERIFIED_FOR_MS);
            Ok(())
        }
        Err(category) => {
            r.failed.insert(key, (now_ms() + FAILED_FOR_MS, category));
            Err(callback_error(category))
        }
    }
}

fn refresh(sub: &Arc<Sub>, secret: (String, Vec<u8>), expires_at: i64, cursor: &Value) -> Value {
    {
        let mut k = lock(&sub.keys);
        if k.secret != secret.0 {
            let old = std::mem::replace(&mut k.key, secret.1);
            k.previous = Some((old, now_ms() + ROTATION_GRACE_MS));
            k.secret = secret.0;
        }
    }
    *lock(&sub.expires_at) = expires_at;
    sub.deadline_moved.notify_waiters();
    // Kept until the client shows a cursor from past the gap, so a lost response hides nothing.
    let presented = cursor.as_str().map(str::to_owned);
    let mut since = lock(&sub.since_gap);
    if since.as_ref().is_some_and(|s| s.contains(&presented)) {
        *since = None;
    }
    json!({
        "id": sub.id,
        "refreshBefore": iso(expires_at),
        "cursor": *lock(&sub.watermark),
        "truncated": since.is_some(),
        "deliveryStatus": {
            "active": true,
            "lastDeliveryAt": lock(&sub.last_delivery_at).map(iso),
            "lastError": lock(&sub.last_error).map(Failure::as_str),
        },
        "resultType": "complete",
    })
}

/// `events/subscribe`: a new subscription after the endpoint passes the challenge, or a refresh
/// of a live one (a new deadline, and a rotated secret if it changed).
pub async fn subscribe(ochre: &Ochre, params: &Value) -> Result<Value, Value> {
    let (name, filter) = crate::events::target(params)?;
    let delivery = &params["delivery"];
    if !delivery["mode"].is_null() && delivery["mode"] != "webhook" {
        return Err(invalid("delivery.mode must be 'webhook'"));
    }
    let url = parse_url(&delivery["url"])?;
    let secret = parse_secret(&delivery["secret"])?;
    let args = match &params["arguments"] {
        Value::Null => json!({}),
        a => a.clone(),
    };
    let id = subscription_id(&url, &name, &args);
    let expires_at =
        now_ms() + grant_ttl(params.get("ttlMs").unwrap_or(&Value::from(DEFAULT_TTL_MS)));
    {
        let mut r = lock(registry());
        if let Some(live) = r.subs.get(&id).cloned() {
            drop(r);
            return Ok(refresh(&live, secret, expires_at, &params["cursor"]));
        }
        // The slot is taken before anything asynchronous, so concurrent subscribes cannot pass it.
        if r.subs.len() + r.pending >= MAX_SUBSCRIPTIONS {
            return Err(json!({
                "code": -32025,
                "message": "Too many webhook subscriptions",
                "data": { "limit": "subscriptions", "max": MAX_SUBSCRIPTIONS }
            }));
        }
        r.pending += 1;
    }
    let result = create(ochre, params, id, url, secret, expires_at, name, filter).await;
    lock(registry()).pending -= 1;
    result
}

#[expect(clippy::too_many_arguments)]
async fn create(
    ochre: &Ochre,
    params: &Value,
    id: String,
    url: url::Url,
    secret: (String, Vec<u8>),
    expires_at: i64,
    name: String,
    filter: Filter,
) -> Result<Value, Value> {
    if !check(&url).await {
        return Err(invalid("delivery.url is not allowed"));
    }
    let sub = Arc::new(Sub {
        id: id.clone(),
        url,
        keys: Mutex::new(Keys {
            secret: secret.0.clone(),
            key: secret.1.clone(),
            previous: None,
        }),
        expires_at: Mutex::new(expires_at),
        deadline_moved: tokio::sync::Notify::new(),
        watermark: Mutex::new(params["cursor"].as_str().map(str::to_owned)),
        last_delivery_at: Mutex::new(None),
        last_error: Mutex::new(None),
        since_gap: Mutex::new(None),
        task: Mutex::new(None),
    });
    verify(&sub).await?;
    {
        let mut r = lock(registry());
        // A concurrent subscribe for the same key may have finished while this one verified.
        if let Some(raced) = r.subs.get(&id).cloned() {
            drop(r);
            return Ok(refresh(&raced, secret, expires_at, &params["cursor"]));
        }
        r.subs.insert(id.clone(), sub.clone());
    }
    let follow = ochre.milestones().follow(
        params["cursor"].as_str(),
        params["maxAgeMs"].as_u64(),
        filter,
        now_ms(),
    );
    let (cursor, truncated) = (follow.cursor.clone(), follow.truncated);
    *lock(&sub.watermark) = Some(cursor.clone());
    let task = tokio::spawn(run(sub.clone(), name, follow));
    *lock(&sub.task) = Some(task.abort_handle());
    Ok(json!({
        "id": id,
        "refreshBefore": iso(expires_at),
        "cursor": cursor,
        "truncated": truncated,
        "resultType": "complete",
    }))
}

fn forget(sub: &Arc<Sub>) {
    let mut r = lock(registry());
    if r.subs.get(&sub.id).is_some_and(|s| Arc::ptr_eq(s, sub)) {
        r.subs.remove(&sub.id);
    }
}

/// One delivery in flight per subscription, so the watermark only moves forward once
/// everything before it is resolved. Ends at its deadline.
async fn run(sub: Arc<Sub>, name: String, mut follow: ochre_engine::milestones::Follow) {
    loop {
        let left = *lock(&sub.expires_at) - now_ms();
        if left <= 0 {
            break;
        }
        let item = tokio::select! {
            item = follow.next() => item,
            () = tokio::time::sleep(Duration::from_millis(left as u64)) => continue,
            () = sub.deadline_moved.notified() => continue,
        };
        match item {
            None => break,
            Some(FollowItem::Milestone(e, c)) => {
                let event_id = crate::events::event_id(e["id"].as_str().unwrap_or_default());
                let webhook_id = delivery_id(&sub.id, &event_id);
                let body = json!({
                    "eventId": webhook_id,
                    "name": name,
                    "timestamp": e["occurredAt"],
                    "data": *e,
                    "cursor": c,
                })
                .to_string();
                deliver(&sub, body, webhook_id).await;
                sub.advance(Some(c));
            }
            Some(FollowItem::Position(c)) => sub.advance(Some(c)),
            Some(FollowItem::Gap(c)) => {
                if !control(&sub, "gap", json!({ "cursor": c })).await {
                    *lock(&sub.since_gap) = Some(VecDeque::new());
                }
                sub.advance(Some(c));
            }
        }
    }
    forget(&sub);
}

/// `events/unsubscribe`: ends the subscription the same name, arguments and URL made.
pub fn unsubscribe(params: &Value) -> Result<Value, Value> {
    let name = params["name"].as_str().unwrap_or_default();
    let url = parse_url(&params["delivery"]["url"])?;
    let args = match &params["arguments"] {
        Value::Null => json!({}),
        a => a.clone(),
    };
    let id = subscription_id(&url, name, &args);
    let Some(sub) = lock(registry()).subs.remove(&id) else {
        return Err(json!({
            "code": -32023,
            "message": "No webhook subscription matches",
            "data": { "kind": "subscription" }
        }));
    };
    if let Some(task) = lock(&sub.task).take() {
        task.abort();
    }
    Ok(json!({ "resultType": "complete" }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_follow_standard_webhooks() {
        // From the Standard Webhooks spec's example.
        let key = base64::engine::general_purpose::STANDARD
            .decode("MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw")
            .unwrap_or_default();
        let sig = sign(
            &[&key],
            "msg_p5jXN8AQM9LWM0D4loKWxJek",
            1614265330,
            r#"{"test": 2432232314}"#,
        );
        assert_eq!(sig, "v1,g0hM9SsE+OTPJTGt/tmIKtSyZlE3uFJELVlNIOLJ1OE=");
    }

    #[test]
    fn addresses_and_urls_are_checked_as_t3() {
        for (ip, public) in [
            ("8.8.8.8", true),
            ("127.0.0.1", false),
            ("10.1.2.3", false),
            ("172.20.0.1", false),
            ("100.100.1.1", false),
            ("2606:4700::1111", true),
            ("::1", false),
            ("fe80::1", false),
            ("2001:db8::1", false),
        ] {
            assert_eq!(
                is_globally_routable(ip.parse().unwrap_or(IpAddr::from([0, 0, 0, 0]))),
                public,
                "{ip}"
            );
        }
        assert!(parse_url(&json!("http://example.com/x")).is_err());
        assert!(parse_url(&json!("https://u:p@example.com/x")).is_err());
        assert_eq!(
            parse_url(&json!("https://example.com/x#frag"))
                .map(|u| u.to_string())
                .unwrap_or_default(),
            "https://example.com/x"
        );
        assert!(parse_secret(&json!("whsec_short")).is_err());
        assert!(
            parse_secret(&json!(format!(
                "whsec_{}",
                base64::engine::general_purpose::STANDARD.encode([7u8; 32])
            )))
            .is_ok()
        );
    }

    #[test]
    fn ttls_and_ids_are_stable() {
        assert_eq!(grant_ttl(&Value::Null), MAX_TTL_MS);
        assert_eq!(grant_ttl(&json!(1)), MIN_TTL_MS);
        assert_eq!(grant_ttl(&json!(DEFAULT_TTL_MS)), DEFAULT_TTL_MS);
        assert_eq!(
            canonical_json(&json!({ "b": 1, "a": [true, "x"] })),
            r#"{"a":[true,"x"],"b":1}"#
        );
        let url = url::Url::parse("https://example.com/hook").unwrap_or_else(|_| unreachable!());
        let a = subscription_id(
            &url,
            "thread.needs_input",
            &json!({ "threadIds": ["t"], "projectIds": [] }),
        );
        let b = subscription_id(
            &url,
            "thread.needs_input",
            &json!({ "projectIds": [], "threadIds": ["t"] }),
        );
        assert_eq!(a, b);
        assert!(a.starts_with("sub_") && a.len() == 36);
    }
}
