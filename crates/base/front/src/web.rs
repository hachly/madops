// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};

use axum::body::Bytes;
use reqwest::Url;

use crate::log::js_trim;
use crate::paths::decode_uri_component;
use crate::reply::{Answer, Reply};

pub const HSTS: &str = "max-age=86400";
pub const PERMISSIONS_POLICY: &str = "camera=(self), microphone=(self), display-capture=(self), geolocation=(), usb=(), midi=(), magnetometer=(), gyroscope=(), accelerometer=()";

pub const WAITING_PAGE: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><meta name=\"robots\" content=\"noindex\"><meta http-equiv=\"refresh\" content=\"2\"><title>One moment</title></head><body style=\"font:16px system-ui,sans-serif;max-width:32rem;margin:4rem auto;padding:0 1rem\"><h1 style=\"font-size:1.25rem\">Getting your account ready</h1><p>The page opens by itself</p></body></html>";
pub const AWAY_PAGE: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><meta name=\"robots\" content=\"noindex\"><meta http-equiv=\"refresh\" content=\"2\"><title>One moment</title></head><body style=\"font:16px system-ui,sans-serif;max-width:32rem;margin:4rem auto;padding:0 1rem\"><h1 style=\"font-size:1.25rem\">This page cannot open right now</h1><p>It tries again by itself</p></body></html>";

const TYPES: [(&str, &str); 15] = [
    (".html", "text/html; charset=utf-8"),
    (".js", "text/javascript; charset=utf-8"),
    (".mjs", "text/javascript; charset=utf-8"),
    (".css", "text/css; charset=utf-8"),
    (".json", "application/json"),
    (".svg", "image/svg+xml"),
    (".png", "image/png"),
    (".jpg", "image/jpeg"),
    (".ico", "image/x-icon"),
    (".webp", "image/webp"),
    (".woff2", "font/woff2"),
    (".woff", "font/woff"),
    (".map", "application/json"),
    (".txt", "text/plain; charset=utf-8"),
    (".webmanifest", "application/manifest+json"),
];

pub type Headers = Vec<(String, String)>;

fn origin_of(value: Option<&str>) -> Option<String> {
    let value = js_trim(value?);
    if value.is_empty() {
        return None;
    }
    let url = Url::parse(value).ok()?;
    if !matches!(url.scheme(), "https" | "http" | "wss" | "ws") {
        return None;
    }
    Some(url.origin().ascii_serialization())
}

pub fn page_connect_sources(env: &BTreeMap<String, String>, origins: &[Option<String>]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |value: Option<String>| {
        if let Some(value) = value {
            if !out.contains(&value) {
                out.push(value);
            }
        }
    };
    for own in origins {
        add(origin_of(own.as_deref()));
    }
    let file_origin = origins.first().cloned().flatten();
    let media = match env.get("MADOS_MEDIA_ORIGIN") {
        Some(media) => Some(media.clone()),
        None => file_origin.as_deref().and_then(|f| Url::parse(f).ok()).map(|u| format!("https://media.{}", madops_base_identity::request::js_host(&u))),
    };
    add(origin_of(media.as_deref()));
    if let Some(rooms) = origin_of(env.get("LIVEKIT_URL").map(String::as_str)) {
        let host = Url::parse(&rooms).map(|u| madops_base_identity::request::js_host(&u)).unwrap_or_default();
        let secure = !rooms.starts_with("ws:") && !rooms.starts_with("http:");
        if host.ends_with(".livekit.cloud") {
            add(Some("wss://*.livekit.cloud".into()));
            add(Some("https://*.livekit.cloud".into()));
        } else {
            add(Some(format!("{}://{host}", if secure { "wss" } else { "ws" })));
            add(Some(format!("{}://{host}", if secure { "https" } else { "http" })));
        }
    }
    for fixed in ["wss://*.twilio.com", "https://*.twilio.com", "https://media.twiliocdn.com", "https://api.stripe.com", "https://js.stripe.com", "https://cloudflareinsights.com"] {
        add(Some(fixed.into()));
    }
    out
}

fn set(headers: &mut Headers, name: &str, value: String) {
    match headers.iter_mut().find(|(n, _)| n == name) {
        Some(slot) => slot.1 = value,
        None => headers.push((name.to_owned(), value)),
    }
}

fn get<'a>(headers: &'a Headers, name: &str) -> Option<&'a str> {
    headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
}

pub fn web_page_headers(analytics: Option<&str>, connect: Option<&[String]>) -> Headers {
    let collector = analytics.map(|a| format!(" {a}")).unwrap_or_default();
    let policy = |calls: &str, forms: &str| {
        format!(
            "default-src 'self'; script-src 'self' https://static.cloudflareinsights.com; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob: https:; media-src 'self' blob: https:; font-src 'self' data:; connect-src 'self'{calls}{collector}; frame-src 'self' https:; worker-src 'self' blob:; object-src 'none'; base-uri 'self';{forms} frame-ancestors 'self'"
        )
    };
    let mut headers = vec![("content-security-policy".to_owned(), policy(" https: wss:", ""))];
    if let Some(connect) = connect {
        let calls = if connect.is_empty() { String::new() } else { format!(" {}", connect.join(" ")) };
        headers.push(("content-security-policy-report-only".to_owned(), policy(&calls, " form-action 'self';")));
    }
    headers.push(("x-frame-options".into(), "SAMEORIGIN".into()));
    headers.push(("referrer-policy".into(), "strict-origin-when-cross-origin".into()));
    headers.push(("strict-transport-security".into(), HSTS.into()));
    headers.push(("permissions-policy".into(), PERMISSIONS_POLICY.into()));
    headers
}

pub fn booking_page_headers(connect: Option<&[String]>) -> Headers {
    let page = web_page_headers(None, connect);
    let framable = |policy: &str| policy.replacen("frame-ancestors 'self'", "frame-ancestors https: http://localhost:* http://*.localhost:*", 1);
    let mut headers = vec![("content-security-policy".to_owned(), framable(get(&page, "content-security-policy").unwrap_or_default()))];
    if let Some(reported) = get(&page, "content-security-policy-report-only") {
        headers.push(("content-security-policy-report-only".into(), framable(reported)));
    }
    for name in ["referrer-policy", "strict-transport-security", "permissions-policy"] {
        headers.push((name.into(), get(&page, name).unwrap_or_default().to_owned()));
    }
    headers
}

pub fn signup_page_headers(page: &Headers, turnstile: bool) -> Headers {
    let challenge = if turnstile { " https://challenges.cloudflare.com" } else { "" };
    let scripts = format!("script-src 'self'{challenge} https://js.stripe.com https://*.js.stripe.com");
    let mut headers = page.clone();
    for (name, policy) in &mut headers {
        if matches!(name.as_str(), "content-security-policy" | "content-security-policy-report-only") {
            *policy = policy.replacen("script-src 'self'", &scripts, 1);
        }
    }
    headers
}

pub fn booking_page(pathname: &str) -> bool {
    pathname == "/book" || pathname.starts_with("/book/") || pathname.starts_with("/webinar/watch/")
}

pub fn signup_document(pathname: &str) -> bool {
    pathname == "/sign-up" || pathname == "/sign-up/"
}

pub fn linked_document(pathname: &str) -> bool {
    signup_document(pathname) || pathname == "/sign-in" || pathname == "/sign-in/"
}

fn signup_html(page: &[u8], product: &str) -> Vec<u8> {
    let product = madops_base_shared::html::escape_html(product);
    let head = format!("<title>Create your Account · {product}</title><meta name=\"description\" content=\"Create your {product} account.\" />");
    String::from_utf8_lossy(page).replacen("<title></title>", &head, 1).into_bytes()
}

fn extname(file: &str) -> String {
    let base = file.rsplit('/').next().unwrap_or(file);
    match base.rfind('.') {
        Some(0) | None => String::new(),
        Some(at) => base[at..].to_owned(),
    }
}

fn type_of(file: &str) -> &'static str {
    let ext = extname(file).to_lowercase();
    TYPES.iter().find(|(e, _)| *e == ext).map_or("application/octet-stream", |(_, t)| t)
}

#[derive(Debug, Eq, PartialEq, Clone, Copy)]
enum Encoding {
    Brotli,
    Gzip,
}

struct Weights {
    br: f32,
    gzip: f32,
    identity: f32,
}

fn weights(header: &str) -> Option<Weights> {
    let mut br = None;
    let mut gzip = None;
    let mut other = 0.0f32;
    let mut identity = 0.0f32;
    for choice in header.split(',') {
        let mut parts = choice.split(';');
        let name = parts.next()?.trim();
        let q = parts
            .find_map(|part| {
                let (key, value) = part.split_once('=')?;
                key.trim().eq_ignore_ascii_case("q").then(|| value.trim().parse::<f32>().ok().filter(|v| (0.0..=1.0).contains(v)).unwrap_or(0.0))
            })
            .unwrap_or(1.0);
        if name.eq_ignore_ascii_case("br") {
            br = Some(q);
        } else if name.eq_ignore_ascii_case("gzip") {
            gzip = Some(q);
        } else if name == "*" {
            other = q;
        } else if name.eq_ignore_ascii_case("identity") {
            identity = q;
        }
    }
    let br = br.unwrap_or(other);
    let gzip = gzip.unwrap_or(other);
    Some(Weights { br, gzip, identity })
}

fn preferred(header: &str) -> Option<Encoding> {
    let Weights { br, gzip, identity } = weights(header)?;
    if br > 0.0 && br >= gzip && br >= identity {
        Some(Encoding::Brotli)
    } else if gzip > 0.0 && gzip >= identity {
        Some(Encoding::Gzip)
    } else {
        None
    }
}

pub fn takes_gzip(header: &str) -> bool {
    weights(header).is_some_and(|w| w.gzip > 0.0 && w.gzip >= w.identity)
}

fn brotli_bytes(body: &[u8], quality: u32) -> std::io::Result<Vec<u8>> {
    let window = if quality == 2 && (16 * 1024..4 * 1024 * 1024).contains(&body.len()) { (body.len() + 16).next_power_of_two().ilog2().clamp(18, 22) } else { 22 };
    let mut out = Vec::new();
    {
        let mut writer = brotli::CompressorWriter::new(&mut out, 4096, quality, window);
        std::io::Write::write_all(&mut writer, body)?;
    }
    Ok(out)
}

fn gzip_bytes(body: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut writer = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    std::io::Write::write_all(&mut writer, body)?;
    writer.finish()
}

pub async fn encode_json(body: String, accept: &str) -> Option<(&'static str, Vec<u8>)> {
    let encoding = preferred(accept)?;
    tokio::task::spawn_blocking(move || {
        let data = match encoding {
            Encoding::Brotli => brotli_bytes(body.as_bytes(), 2).ok()?,
            Encoding::Gzip => gzip_bytes(body.as_bytes()).ok()?,
        };
        let name = match encoding {
            Encoding::Brotli => "br",
            Encoding::Gzip => "gzip",
        };
        (data.len() < body.len()).then_some((name, data))
    })
    .await
    .ok()
    .flatten()
}

struct Versions {
    br: Bytes,
    gzip: Bytes,
}

pub struct Assets {
    versions: HashMap<String, Versions>,
}

impl Assets {
    pub fn new(directory: &Path) -> Self {
        let mut versions = HashMap::new();
        if let Ok(entries) = std::fs::read_dir(directory) {
            for entry in entries.flatten() {
                let path = entry.path();
                let is_file = entry.file_type().is_ok_and(|t| t.is_file());
                if !is_file || !matches!(path.extension().and_then(|s| s.to_str()), Some("js" | "css")) {
                    continue;
                }
                let Some(name) = path.file_name().and_then(|s| s.to_str()) else { continue };
                let Ok(br) = std::fs::read(directory.join(format!("{name}.br"))) else { continue };
                let Ok(gzip) = std::fs::read(directory.join(format!("{name}.gz"))) else { continue };
                versions.insert(format!("/assets/{name}"), Versions { br: br.into(), gzip: gzip.into() });
            }
        }
        Self { versions }
    }

    fn get(&self, pathname: &str, accept: &str) -> Option<(&'static str, Bytes)> {
        let versions = self.versions.get(pathname)?;
        match preferred(accept)? {
            Encoding::Brotli => Some(("br", versions.br.clone())),
            Encoding::Gzip => Some(("gzip", versions.gzip.clone())),
        }
    }
}

pub fn web_file(root: &Path, pathname: &str) -> Option<PathBuf> {
    let decoded = if pathname.contains('%') {
        let decoded = decode_uri_component(pathname);
        if decoded == pathname && percent_malformed(pathname) {
            return None;
        }
        decoded
    } else {
        pathname.to_owned()
    };
    let mut file = root.to_path_buf();
    for part in format!(".{decoded}").split('/') {
        match part {
            "" | "." => {}
            ".." => {
                file.pop();
            }
            other => file.push(other),
        }
    }
    let inside = file.components().count() > root.components().count() && file.starts_with(root) && !file.components().any(|c| matches!(c, Component::ParentDir));
    if !inside {
        return None;
    }
    std::fs::metadata(&file).ok().filter(std::fs::Metadata::is_file).map(|_| file)
}

fn percent_malformed(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let Some(byte) = bytes.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok()) else { return true };
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).is_err()
}

pub struct Analytics {
    pub origin: String,
    pub website_id: String,
}

#[derive(Default)]
pub struct WebOptions {
    pub web_root: Option<String>,
    pub analytics: Option<Analytics>,
    pub connect: Option<Vec<String>>,
    pub signup_hosts: Vec<String>,
    pub turnstile_enabled: bool,
}

pub struct Web {
    pub root: Option<PathBuf>,
    assets: Option<Assets>,
    analytics: Option<Analytics>,
    web_headers: Headers,
    signup_headers: Headers,
    booking_headers: Headers,
    signup_hosts: Vec<String>,
}

fn resolve(root: &str) -> PathBuf {
    let start = if root.starts_with('/') { PathBuf::from("/") } else { std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")) };
    let mut out = start;
    for part in root.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

impl Web {
    pub fn new(options: WebOptions) -> Self {
        let root = options.web_root.filter(|r| !r.is_empty() && Path::new(r).join("index.html").exists()).map(|r| resolve(&r));
        let assets = root.as_ref().map(|r| Assets::new(&r.join("assets")));
        let web_headers = web_page_headers(options.analytics.as_ref().map(|a| a.origin.as_str()), options.connect.as_deref());
        let signup_headers = signup_page_headers(&web_headers, options.turnstile_enabled);
        let booking_headers = booking_page_headers(options.connect.as_deref());
        Self { root, assets, analytics: options.analytics, web_headers, signup_headers, booking_headers, signup_hosts: options.signup_hosts }
    }

    pub fn none() -> Self {
        Self::new(WebOptions::default())
    }

    fn send_file(&self, name: &str, bytes: Bytes, immutable: bool, headers: &Headers, encoding: Option<&str>) -> Answer {
        let kind = type_of(name);
        let mut reply = Reply::default();
        reply.header("content-type", kind);
        reply.header("content-length", bytes.len().to_string());
        if immutable {
            reply.header("vary", "Accept-Encoding");
        }
        if let Some(encoding) = encoding {
            reply.header("content-encoding", encoding);
        }
        reply.header("cache-control", if immutable { "public, max-age=31536000, immutable" } else { "no-cache" });
        reply.header("x-content-type-options", "nosniff");
        let mut rest: Headers = vec![("strict-transport-security".into(), HSTS.into()), ("permissions-policy".into(), PERMISSIONS_POLICY.into())];
        if kind.starts_with("text/html") {
            for (name, value) in headers {
                set(&mut rest, name, value.clone());
            }
        }
        for (name, value) in rest {
            reply.header(&name, value);
        }
        reply.body(200, None, bytes.to_vec())
    }

    fn send_page(body: &[u8], headers: &Headers) -> Answer {
        let mut all: Headers = vec![
            ("content-type".into(), "text/html; charset=utf-8".into()),
            ("content-length".into(), body.len().to_string()),
            ("cache-control".into(), "no-cache".into()),
            ("x-content-type-options".into(), "nosniff".into()),
        ];
        for (name, value) in headers {
            set(&mut all, name, value.clone());
        }
        let mut reply = Reply::default();
        for (name, value) in all {
            reply.header(&name, value);
        }
        reply.body(200, None, body.to_vec())
    }

    pub fn signup_page(&self, url: &Url) -> bool {
        signup_document(url.path()) && self.signup_hosts.contains(&madops_base_identity::request::js_host(url).to_lowercase())
    }

    pub async fn serve(&self, url: &Url, accept_encoding: &str, html: bool, product: Option<&str>) -> Option<Answer> {
        let pathname = url.path();
        let immutable = pathname.starts_with("/assets/");
        if immutable {
            if let Some((encoding, bytes)) = self.assets.as_ref().and_then(|a| a.get(pathname, accept_encoding)) {
                return Some(self.send_file(pathname, bytes, true, &self.web_headers, Some(encoding)));
            }
        }
        let root = self.root.as_ref()?;
        if let Some(file) = web_file(root, pathname) {
            let bytes = tokio::fs::read(&file).await.ok()?;
            return Some(self.send_file(&file.to_string_lossy(), bytes.into(), immutable, &self.web_headers, None));
        }
        if !html {
            return None;
        }
        let signup = self.signup_page(url);
        let product = product.filter(|_| signup);
        let booking = booking_page(pathname);
        let headers = if signup { &self.signup_headers } else if booking { &self.booking_headers } else { &self.web_headers };
        let html = tokio::fs::read(root.join("index.html")).await.ok()?;
        let mut tags = format!("<meta name=\"web-version\" content=\"{}\" />", *crate::log::VERSION);
        if let Some(analytics) = self.analytics.as_ref().filter(|_| !booking) {
            tags += &format!("<meta name=\"analytics-origin\" content=\"{}\" /><meta name=\"analytics-website\" content=\"{}\" />", analytics.origin, analytics.website_id);
        }
        let page = String::from_utf8_lossy(&html).replacen("</head>", &format!("{tags}</head>"), 1).into_bytes();
        Some(match product {
            Some(product) => Self::send_page(&signup_html(&page, product), headers),
            None => Self::send_page(&page, headers),
        })
    }
}
