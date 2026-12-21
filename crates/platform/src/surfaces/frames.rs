// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use async_trait::async_trait;
use axum::http::Method;
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::front::hosts::{FrontFirst, LiveHosts};
use madops_base::front::routes::{HostTest, routes as route_table};
use madops_base::front::{Answer, Incoming, Reply};
use madops_base::json::stringify;
use madops_base::shared::js::to_lower;
use madops_base::Platform;
use regex::Regex;
use serde_json::Value;
use tokio::sync::OnceCell;

use crate::util::{js_trim, migrator};

pub const SCRIPT_FRAME_SANDBOX: &str = "allow-scripts allow-forms";

const MAX_HOSTS: usize = 20;
const ANCESTORS_MS: i64 = 30_000;
static HOST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\*\.)?[a-z0-9]([a-z0-9-]*[a-z0-9])?(\.[a-z0-9]([a-z0-9-]*[a-z0-9])?)*(:[0-9]{1,5})?$").expect("frame host pattern"));
static BRAND_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]{32}$").expect("brand key pattern"));
static SCHEME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9+.-]*://").expect("scheme pattern"));
static TAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new("[/?#][^\n\r\u{2028}\u{2029}]*$").expect("tail pattern"));
static DOT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\.$").expect("dot pattern"));

pub fn frame_hosts(hosts: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in hosts {
        let lower = to_lower(js_trim(raw));
        let host = SCHEME.replace(&lower, "");
        let host = TAIL.replace(&host, "");
        let host = DOT.replace(&host, "").into_owned();
        if HOST.is_match(&host) && !out.contains(&host) {
            out.push(host);
        }
    }
    out.truncate(MAX_HOSTS);
    out
}

pub fn script_frame_policy(hosts: &[String]) -> String {
    let listed = hosts.iter().map(|h| format!("https://{h}")).collect::<Vec<_>>().join(" ");
    let or_none = if listed.is_empty() { "'none'".to_owned() } else { listed.clone() };
    [
        "default-src 'none'".to_owned(),
        format!("script-src 'unsafe-inline' {listed}").trim().to_owned(),
        format!("connect-src {or_none}"),
        format!("img-src data: {listed}").trim().to_owned(),
        format!("style-src 'unsafe-inline' {listed}").trim().to_owned(),
        format!("font-src data: {listed}").trim().to_owned(),
        format!("frame-src {or_none}"),
        "form-action 'none'".to_owned(),
        "base-uri 'none'".to_owned(),
    ]
    .join("; ")
}

const BOOTSTRAP: &str = r#"(() => {
  const app = window.parent.parent;
  let port = null;
  let n = 0;
  const waiting = new Map();
  const listeners = { context: [], click: [] };
  let now = null;
  const tell = (event, value) => listeners[event].forEach((f) => { try { f(value); } catch (e) { console.error(e); } });
  const send = (m) => { if (port) port.postMessage(m); };
  const take = (m) => {
    if (m.type === 'ping') send({ type: 'pong', at: m.at });
    else if (m.type === 'result') {
      const w = waiting.get(m.id);
      if (!w) return;
      waiting.delete(m.id);
      if (m.ok) w[0](m.result);
      else { const error = new Error(m.error && m.error.message); error.code = m.error && m.error.code; w[1](error); }
    } else if (m.type === 'context') { now = m.context; tell('context', now); }
    else if (m.type === 'click') tell('click', m.id);
    else if (m.type === 'run') { const s = document.createElement('script'); s.textContent = m.source; document.head.append(s); }
  };
  const connect = (e) => {
    if (port || e.source !== app || !e.data || e.data.type !== 'connect' || !e.ports || !e.ports[0]) return;
    port = e.ports[0];
    window.removeEventListener('message', connect);
    port.onmessage = (ev) => take(ev.data || {});
  };
  window.addEventListener('message', connect);
  const ask = (type, body) => new Promise((ok, no) => { const id = ++n; waiting.set(id, [ok, no]); send(Object.assign({ type, id }, body)); });
  window.madops = Object.freeze({
    tools: Object.freeze({ call: (name, input) => ask('tools.call', { name: String(name), input: input === undefined ? {} : input }) }),
    context: () => now,
    on: (event, f) => { if (listeners[event] && typeof f === 'function') listeners[event].push(f); },
    slots: Object.freeze({ add: (item) => ask('slots.add', { item }), remove: (id) => ask('slots.remove', { itemId: String(id) }) }),
    show: (how) => ask('frame.show', { how: String(how) }),
  });
  window.mados = window.madops;
  app.postMessage({ type: 'ready' }, '*');
})();"#;

fn inner_document(hosts: &[String]) -> String {
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="{}"><script>{BOOTSTRAP}</script></head><body></body></html>"#,
        script_frame_policy(hosts)
    )
}

pub fn script_frame_document(hosts: &[String]) -> String {
    let inner = stringify(&Value::String(inner_document(hosts))).replace('<', "\\u003c");
    let make = format!(
        r#"(() => {{
  const f = document.createElement('iframe');
  f.setAttribute('sandbox', '{SCRIPT_FRAME_SANDBOX}');
  f.setAttribute('referrerpolicy', 'no-referrer');
  f.setAttribute('title', 'script');
  let loads = 0;
  f.addEventListener('load', () => {{
    loads += 1;
    if (loads > 1) {{ f.remove(); parent.postMessage({{ type: 'gone' }}, '*'); }}
  }});
  f.srcdoc = {inner};
  document.body.append(f);
}})();"#
    );
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><meta name="robots" content="noindex, nofollow"><style>html,body,iframe{{margin:0;padding:0;border:0;width:100%;height:100%;display:block;overflow:hidden}}</style></head><body><script>{make}</script></body></html>"#
    )
}

const BASE_HEADERS: [(&str, &str); 5] = [
    ("cache-control", "no-store"),
    ("x-content-type-options", "nosniff"),
    ("referrer-policy", "no-referrer"),
    ("x-robots-tag", "noindex, nofollow"),
    ("permissions-policy", "camera=(), microphone=(), geolocation=(), payment=(), usb=()"),
];

fn base_reply() -> Reply {
    let mut reply = Reply::default();
    for (name, value) in BASE_HEADERS {
        reply.header(name, value);
    }
    reply
}

fn answer(status: u16, text: &str, extra: &[(&str, &str)]) -> Answer {
    let mut reply = base_reply();
    reply.header("content-type", "text/plain; charset=utf-8");
    reply.header("content-security-policy", "default-src 'none'; frame-ancestors 'none'");
    for (name, value) in extra {
        reply.header(name, *value);
    }
    reply.body(status, None, text.as_bytes().to_vec())
}

fn brand_id_of(key: &str) -> String {
    format!("{}-{}-{}-{}-{}", &key[0..8], &key[8..12], &key[12..16], &key[16..20], &key[20..])
}

#[derive(Clone, Debug)]
pub struct FrameOptions {
    pub domain: String,
    pub scheme: String,
    pub dev_ancestors: Vec<String>,
}

impl FrameOptions {
    fn of(domain: Option<&str>, scheme: Option<&str>, dev_ancestors: Vec<String>) -> Self {
        Self { domain: to_lower(domain.unwrap_or("scripts.mados.localhost")), scheme: scheme.unwrap_or("https").to_owned(), dev_ancestors }
    }
}

pub struct ScriptFrames {
    platform: Platform,
    options: OnceCell<FrameOptions>,
    kept: Mutex<HashMap<String, (i64, Vec<String>)>>,
}

fn name_of(host: &str) -> String {
    let lower = to_lower(host);
    let first = lower.split(':').next().unwrap_or("");
    first.strip_suffix('.').unwrap_or(first).to_owned()
}

impl ScriptFrames {
    async fn options(&self) -> Result<&FrameOptions, Error> {
        self.options.get_or_try_init(|| load_options(&self.platform)).await
    }

    fn key_of(options: &FrameOptions, host: &str) -> Option<String> {
        let n = name_of(host);
        let key = n.strip_suffix(&format!(".{}", options.domain))?;
        BRAND_KEY.is_match(key).then(|| key.to_owned())
    }

    fn matches_with(options: &FrameOptions, host: &str) -> bool {
        let n = name_of(host);
        n == options.domain || n.ends_with(&format!(".{}", options.domain))
    }

    pub async fn matches(&self, host: &str) -> bool {
        match self.options().await {
            Ok(options) => Self::matches_with(options, host),
            Err(_) => false,
        }
    }

    async fn app_hosts(&self, key: &str) -> Result<Vec<String>, Error> {
        let now = self.platform.now();
        {
            let kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some((at, hosts)) = kept.get(key) {
                if now - at < ANCESTORS_MS {
                    return Ok(hosts.clone());
                }
            }
        }
        let found = migrator(&self.platform)
            .await?
            .query(
                "SELECT h.host FROM public.brands b
         JOIN identity.hosts h ON h.account_id = b.account_id AND h.brand_id = b.id AND h.kind = 'app' AND h.removed_at IS NULL
        WHERE b.id = $1::uuid
        ORDER BY h.host",
                &[Param::from(brand_id_of(key))],
            )
            .await?;
        let hosts: Vec<String> = found.iter().map(|r| r.string("host")).collect();
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        if kept.len() > 10_000 {
            kept.clear();
        }
        kept.insert(key.to_owned(), (now, hosts.clone()));
        Ok(hosts)
    }

    pub async fn live(&self, host: &str) -> Result<bool, Error> {
        let options = self.options().await?;
        let Some(key) = Self::key_of(options, host) else { return Ok(false) };
        Ok(!self.app_hosts(&key).await?.is_empty())
    }

    pub fn frame_url(&self, brand_id: &str, hosts: &[String]) -> String {
        let fallback;
        let options = match self.options.get() {
            Some(options) => options,
            None => {
                fallback = FrameOptions::of(None, None, Vec::new());
                &fallback
            }
        };
        let listed = frame_hosts(hosts);
        let query = if listed.is_empty() { String::new() } else { format!("?hosts={}", listed.join(",")) };
        format!("{}://{}.{}/frame{query}", options.scheme, to_lower(&brand_id.replace('-', "")), options.domain)
    }

    pub async fn fetch(&self, request: &Incoming) -> Answer {
        if request.method != Method::GET && request.method != Method::HEAD {
            return answer(405, "Method not allowed.", &[("allow", "GET, HEAD")]);
        }
        let options = match self.options().await {
            Ok(options) => options,
            Err(error) => return failed(&error),
        };
        let host = request.url.host_str().unwrap_or("");
        let Some(key) = Self::key_of(options, host) else { return answer(404, "Not found.", &[]) };
        if request.url.path() != "/frame" {
            return answer(404, "Not found.", &[]);
        }
        let listed = request.url.query_pairs().find(|(name, _)| name == "hosts").map(|(_, value)| value.into_owned());
        let hosts: Vec<String> = match listed.as_deref() {
            None | Some("") => Vec::new(),
            Some(listed) => listed.split(',').map(str::to_owned).collect(),
        };
        if hosts.len() > MAX_HOSTS || hosts.iter().any(|h| !HOST.is_match(h)) {
            return answer(400, "The hosts are not valid.", &[]);
        }
        let app_hosts = match self.app_hosts(&key).await {
            Ok(found) => found,
            Err(error) => return failed(&error),
        };
        let ancestors: Vec<String> = app_hosts.iter().map(|h| format!("{}://{h}", options.scheme)).collect();
        if ancestors.is_empty() {
            return answer(404, "Not found.", &[]);
        }
        let all: Vec<String> = ancestors.into_iter().chain(options.dev_ancestors.iter().cloned()).collect();
        let policy = [format!("sandbox {SCRIPT_FRAME_SANDBOX}"), script_frame_policy(&hosts), format!("frame-ancestors {}", all.join(" "))].join("; ");
        let mut reply = base_reply();
        reply.header("content-type", "text/html; charset=utf-8");
        reply.header("content-security-policy", policy);
        if request.method == Method::HEAD {
            return reply.empty(200);
        }
        reply.body(200, None, script_frame_document(&hosts).into_bytes())
    }
}

fn failed(error: &Error) -> Answer {
    madops_base::front::log::report_error("script frames", &error.to_string());
    Reply::default().body(500, Some("text/plain; charset=UTF-8"), b"Internal Server Error".to_vec())
}

async fn load_options(platform: &Platform) -> Result<FrameOptions, Error> {
    #[cfg(feature = "harness")]
    if let Some(bridge) = madops_base::harness::bridge(&platform.seams) {
        let given = madops_base::seams::networks::bridge::call(&*bridge, "fakes/scriptFrames/options", Vec::new()).await.map_err(|thrown| Error::other(thrown.message))?;
        let dev: Vec<String> = given.get("devAncestors").and_then(Value::as_array).map(|all| all.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
        return Ok(FrameOptions::of(given.get("domain").and_then(Value::as_str), given.get("scheme").and_then(Value::as_str), dev));
    }
    let settings = platform.settings()?;
    Ok(FrameOptions::of(settings.scripts_domain.as_deref(), None, Vec::new()))
}

fn bridged(platform: &Platform) -> bool {
    #[cfg(feature = "harness")]
    if madops_base::harness::bridge(&platform.seams).is_some() {
        return true;
    }
    let _ = platform;
    false
}

pub async fn frames_of(platform: &Platform) -> Result<Arc<ScriptFrames>, Error> {
    let frames = platform.seams.find::<ScriptFrames>().ok_or_else(|| Error::other("The script frame host is not composed here."))?;
    frames.options().await?;
    Ok(frames)
}

struct FramesFirst(Arc<ScriptFrames>);

#[async_trait]
impl FrontFirst for FramesFirst {
    async fn answer(&self, request: &Incoming, host: &str) -> Option<Answer> {
        if !self.0.matches(host).await {
            return None;
        }
        Some(self.0.fetch(request).await)
    }
}

struct FramesLive(Arc<ScriptFrames>);

#[async_trait]
impl LiveHosts for FramesLive {
    async fn live(&self, name: &str) -> Result<bool, Error> {
        self.0.live(name).await
    }
}

pub fn provide(platform: &Platform) {
    let frames = Arc::new(ScriptFrames { platform: platform.clone(), options: OnceCell::new(), kept: Mutex::new(HashMap::new()) });
    if !bridged(platform) {
        if let Ok(settings) = platform.settings() {
            let _ = frames.options.set(FrameOptions::of(settings.scripts_domain.as_deref(), None, Vec::new()));
        }
    }
    platform.seams.put(frames.clone());
    platform.seams.add::<dyn FrontFirst>(Arc::new(FramesFirst(frames.clone())));
    platform.seams.add::<dyn LiveHosts>(Arc::new(FramesLive(frames)));
}

pub fn routes(platform: &Platform) -> axum::Router {
    let Some(frames) = platform.seams.find::<ScriptFrames>() else { return axum::Router::new() };
    let tested = frames.clone();
    let host: HostTest = Arc::new(move |host: &str| tested.options.get().is_some_and(|options| ScriptFrames::matches_with(options, host)));
    route_table(platform)
        .on(Method::GET, "*", Some(host), move |request: Incoming| {
            let frames = frames.clone();
            async move { frames.fetch(&request).await }
        })
        .done()
}
