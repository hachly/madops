// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use axum::body::{Body, Bytes};
use axum::http::{HeaderName, HeaderValue, Method, Response, StatusCode};
use madops_base::clock::SharedClock;
use madops_base::db::{Database, Db, Param, Row};
use madops_base::error::Error;
use madops_base::front::Incoming;
use madops_base::js::encode_uri_component;
use madops_base::json::{iso_ms, js_number};
use madops_base::kit::{read_claims, sign_claims};
use madops_base::record::Place;
use madops_base::seams::declared::records::{FileLinks, FilePlace, FileReads, IssuedLink, MediaResponse};
use madops_base::shared::js;
use madops_base::record::attachments::FilePut;
use serde_json::{Value, json};
use regex::Regex;
use sha2::{Digest, Sha256};

pub const FILE_SIZE_LIMIT_BYTES: usize = 25 * 1024 * 1024;
pub const FILE_LINK_MAX_SECONDS: i64 = 15 * 60;
pub const FILE_LINK_SECONDS: i64 = 11 * 60;
const FILE_LINK_STEP_SECONDS: i64 = 5 * 60;
pub const FILE_PATH: &str = "/files/";
const PART_BYTES: i64 = 4 * 1024 * 1024;

pub fn base64_size(content: &str) -> i64 {
    let clean: String = content.chars().filter(|c| !js::is_space(*c)).collect();
    let padding = if clean.ends_with("==") {
        2
    } else if clean.ends_with('=') {
        1
    } else {
        0
    };
    ((js::len16(&clean) as f64 * 3.0) / 4.0).floor() as i64 - padding
}

fn file_place(place: &Place) -> FilePlace {
    FilePlace { account_id: place.account_id.clone(), sub_account_id: place.sub_account_id.clone() }
}

pub struct PostgresFileStore {
    database: Database,
}

impl PostgresFileStore {
    pub fn new(database: Database) -> Self {
        Self { database }
    }

    async fn read(&self, sql: &str, params: &[Param]) -> Result<Option<Row>, Error> {
        let db = Database::borrow(&self.database.migrator).await?;
        Ok(db.query(sql, params).await?.into_iter().next())
    }

    pub async fn get_at(&self, place: &Place, key: &str) -> Result<Option<Vec<u8>>, Error> {
        let row = self
            .read(
                "SELECT content FROM record_file_blobs WHERE sub_account_id = $1 AND account_id = $2 AND storage_key = $3",
                &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(key)],
            )
            .await?;
        Ok(row.and_then(|r| r.get::<Option<Vec<u8>>>("content").ok().flatten()))
    }

    pub async fn size_at(&self, place: &Place, key: &str) -> Result<Option<f64>, Error> {
        let row = self
            .read(
                "SELECT octet_length(content)::bigint::float8 AS size FROM record_file_blobs WHERE sub_account_id = $1 AND account_id = $2 AND storage_key = $3",
                &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(key)],
            )
            .await?;
        Ok(row.and_then(|r| r.f64("size")))
    }

    pub async fn slice_at(&self, place: &Place, key: &str, from: i64, to: i64) -> Result<Option<Vec<u8>>, Error> {
        let row = self
            .read(
                "SELECT substring(content FROM $4::int FOR $5::int) AS part FROM record_file_blobs WHERE sub_account_id = $1 AND account_id = $2 AND storage_key = $3",
                &[
                    Param::from(place.sub_account_id.as_str()),
                    Param::from(place.account_id.as_str()),
                    Param::from(key),
                    Param::from(from + 1),
                    Param::from((to - from).max(0)),
                ],
            )
            .await?;
        Ok(row.and_then(|r| r.get::<Option<Vec<u8>>>("part").ok().flatten()))
    }
}

#[async_trait]
impl FilePut for PostgresFileStore {
    async fn put(&self, db: &Db, place: &Place, key: &str, content: &[u8]) -> Result<(), Error> {
        db.query(
            "INSERT INTO record_file_blobs (sub_account_id, account_id, storage_key, content) VALUES ($1, $2, $3, $4)",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(key), Param::bytea(content)],
        )
        .await?;
        Ok(())
    }
}

fn place_of_file(place: &FilePlace) -> Place {
    Place::new(place.sub_account_id.clone(), place.account_id.clone())
}

#[async_trait]
impl FileReads for PostgresFileStore {
    async fn get(&self, place: &FilePlace, key: &str) -> Result<Option<Vec<u8>>, Error> {
        self.get_at(&place_of_file(place), key).await
    }

    async fn size(&self, place: &FilePlace, key: &str) -> Result<Option<f64>, Error> {
        self.size_at(&place_of_file(place), key).await
    }

    async fn slice(&self, place: &FilePlace, key: &str, from: i64, to: i64) -> Result<Option<Vec<u8>>, Error> {
        self.slice_at(&place_of_file(place), key, from, to).await
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Verified {
    Public { digest: String },
    Claims { a: String, s: String, f: String, public: bool },
}

const JS_SPACE: &str = r"\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

static UUID: LazyLock<Regex> = LazyLock::new(|| Regex::new("^(?i:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})$").expect("a fixed pattern"));
static DIGEST: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[0-9a-f]{64}$").expect("a fixed pattern"));

fn matches(pattern: &Regex, text: &str) -> bool {
    pattern.is_match(text)
}

fn hex_bytes(hex: &str) -> Vec<u8> {
    (0..hex.len() / 2).filter_map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()).collect()
}

fn public_digest(place: &FilePlace, file_id: &str) -> String {
    let mut hash = Sha256::new();
    for id in [&place.account_id, &place.sub_account_id, &file_id.to_owned()] {
        if !matches(&UUID, id) {
            panic!("Expected a file and place with UUIDs.");
        }
        hash.update(hex_bytes(&id.replace('-', "")));
    }
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

pub struct SignedFileLinks {
    pub origin: String,
    secret: [u8; 32],
    clock: SharedClock,
}

impl SignedFileLinks {
    pub fn new(origin: String, secret: [u8; 32], clock: SharedClock) -> Self {
        Self { origin, secret, clock }
    }

    pub fn host(&self) -> String {
        origin_host(&self.origin)
    }

    pub fn verify(&self, token: &str) -> Option<Verified> {
        if let Some(rest) = token.strip_prefix("p2.") {
            return match read_claims(&self.secret, rest) {
                Some(Value::String(digest)) if matches(&DIGEST, &digest) => Some(Verified::Public { digest }),
                _ => None,
            };
        }
        let claims = read_claims(&self.secret, token)?;
        let map = claims.as_object()?;
        let (Some(Value::String(a)), Some(Value::String(s)), Some(Value::String(f))) = (map.get("a"), map.get("s"), map.get("f")) else { return None };
        if map.get("p").and_then(Value::as_f64) == Some(1.0) {
            return Some(Verified::Claims { a: a.clone(), s: s.clone(), f: f.clone(), public: true });
        }
        let expires = map.get("e").filter(|e| e.is_number()).and_then(Value::as_f64)?;
        if expires * 1000.0 <= self.clock.now() as f64 {
            return None;
        }
        Some(Verified::Claims { a: a.clone(), s: s.clone(), f: f.clone(), public: false })
    }
}

impl FileLinks for SignedFileLinks {
    fn issue(&self, place: &FilePlace, file_id: &str) -> IssuedLink {
        let life = FILE_LINK_SECONDS.min(FILE_LINK_MAX_SECONDS);
        let expires = ((self.clock.now().div_euclid(1000) + life) as f64 / FILE_LINK_STEP_SECONDS as f64).floor() as i64 * FILE_LINK_STEP_SECONDS;
        let token = sign_claims(&self.secret, &json!({ "a": place.account_id, "s": place.sub_account_id, "f": file_id, "e": expires }));
        IssuedLink { url: format!("{}{FILE_PATH}{token}", self.origin), expires_at: iso_ms(expires * 1000) }
    }

    fn public_url(&self, place: &FilePlace, file_id: &str) -> String {
        format!("{}{FILE_PATH}p2.{}", self.origin, sign_claims(&self.secret, &Value::String(public_digest(place, file_id))))
    }

    fn previous_public_url(&self, place: &FilePlace, file_id: &str) -> Option<String> {
        Some(format!("{}{FILE_PATH}{}", self.origin, sign_claims(&self.secret, &json!({ "a": place.account_id, "s": place.sub_account_id, "f": file_id, "p": 1 }))))
    }
}

pub fn issue_link(links: &dyn FileLinks, place: &Place, file_id: &str) -> IssuedLink {
    links.issue(&file_place(place), file_id)
}

pub fn public_url(links: &dyn FileLinks, place: &Place, file_id: &str) -> String {
    links.public_url(&file_place(place), file_id)
}

fn origin_host(origin: &str) -> String {
    let after = origin.split_once("://").map_or(origin, |(_, rest)| rest);
    let end = after.find(['/', '?', '#']).unwrap_or(after.len());
    let host = after[..end].to_ascii_lowercase();
    let default_port = if origin.starts_with("https:") { ":443" } else if origin.starts_with("http:") { ":80" } else { "" };
    match host.strip_suffix(default_port) {
        Some(bare) if !default_port.is_empty() => bare.to_owned(),
        _ => host,
    }
}

static INLINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(image/(png|jpeg|gif|webp|avif|bmp)|application/pdf|text/plain|text/csv|audio/[a-z0-9.+-]+|video/[a-z0-9.+-]+)$").expect("a fixed pattern"));
static ACTIVE_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\.(?i:html?|xhtml|svg|xml|js|mjs|wasm)$").expect("a fixed pattern"));
static RANGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"^[{JS_SPACE}]*(?i:bytes)[{JS_SPACE}]*=[{JS_SPACE}]*([0-9]*)[{JS_SPACE}]*-[{JS_SPACE}]*([0-9]*)[{JS_SPACE}]*$")).expect("a fixed pattern")
});

pub fn media_type(content_type: &str) -> String {
    js::to_lower(js::trim(content_type.split(';').next().unwrap_or("")))
}

pub fn is_active_type(content_type: &str, name: &str) -> bool {
    !matches(&INLINE, &media_type(content_type)) || matches(&ACTIVE_NAME, js::trim(name))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ByteRange {
    Range(f64, f64),
    Unsatisfiable,
}

const SAFE: f64 = 9_007_199_254_740_991.0;

fn safe_number(digits: &str) -> Option<f64> {
    let n = digits.parse::<f64>().ok()?;
    (n.fract() == 0.0 && n.abs() <= SAFE).then_some(n)
}

pub fn byte_range(header: Option<&str>, size: f64) -> Option<ByteRange> {
    let header = header?;
    let found = RANGE.captures(header)?;
    let first = found.get(1).map_or("", |m| m.as_str());
    let last = found.get(2).map_or("", |m| m.as_str());
    if first.is_empty() && last.is_empty() {
        return None;
    }
    if first.is_empty() {
        let suffix = safe_number(last)?;
        if suffix == 0.0 || size == 0.0 {
            return Some(ByteRange::Unsatisfiable);
        }
        return Some(ByteRange::Range((size - suffix).max(0.0), size));
    }
    let from = safe_number(first)?;
    let end = if last.is_empty() { None } else { Some(last) };
    let end = match end {
        None => None,
        Some(text) => {
            let n = safe_number(text)?;
            if n < from {
                return None;
            }
            Some(n)
        }
    };
    if from >= size {
        return Some(ByteRange::Unsatisfiable);
    }
    Some(ByteRange::Range(from, end.map_or(size, |e| e.min(size - 1.0) + 1.0)))
}

struct Served {
    status: u16,
    headers: Vec<(String, String)>,
    body: Option<(Place, String, i64, i64)>,
}

fn missing() -> Served {
    Served { status: 404, headers: vec![("cache-control".into(), "no-store".into()), ("x-content-type-options".into(), "nosniff".into())], body: None }
}

pub struct FileServer {
    pub links: Arc<SignedFileLinks>,
    pub store: Arc<PostgresFileStore>,
    database: Database,
}

impl FileServer {
    pub fn new(links: Arc<SignedFileLinks>, store: Arc<PostgresFileStore>, database: Database) -> Self {
        Self { links, store, database }
    }

    async fn serve(&self, method: &Method, host: &str, path: &str, range: Option<String>, if_range: bool) -> Result<Served, Error> {
        if method != Method::GET && method != Method::HEAD {
            return Ok(Served { status: 405, headers: Vec::new(), body: None });
        }
        if host != self.links.host() {
            return Ok(missing());
        }
        let Some(token) = path.strip_prefix(FILE_PATH) else { return Ok(missing()) };
        let Some(claims) = self.links.verify(token) else { return Ok(missing()) };
        let reader = Database::borrow(&self.database.migrator).await?;
        let found = match &claims {
            Verified::Public { digest } => {
                reader
                    .query(
                        "SELECT o.account_id, o.sub_account_id, o.name, o.content_type, o.storage_key FROM owned_files o
           WHERE records_public_file_digest(o.account_id, o.sub_account_id, o.id) = decode($1, 'hex') AND o.deleted_at IS NULL
             AND tenancy.sub_account_live(o.account_id, o.sub_account_id)",
                        &[Param::from(digest.as_str())],
                    )
                    .await?
            }
            Verified::Claims { a, s, f, public } => {
                reader
                    .query(
                        "SELECT f.account_id, f.sub_account_id, f.name, f.content_type, f.storage_key FROM record_files f
           JOIN records r ON r.sub_account_id = f.sub_account_id AND r.account_id = f.account_id AND r.id = f.record_id AND r.deleted_at IS NULL
           WHERE f.sub_account_id = $1 AND f.account_id = $2 AND f.id = $3 AND f.deleted_at IS NULL AND NOT $4::boolean AND tenancy.sub_account_live(f.account_id, f.sub_account_id)
           UNION ALL
           SELECT o.account_id, o.sub_account_id, o.name, o.content_type, o.storage_key FROM owned_files o
           WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.id = $3 AND o.deleted_at IS NULL AND tenancy.sub_account_live(o.account_id, o.sub_account_id)",
                        &[Param::from(s.as_str()), Param::from(a.as_str()), Param::from(f.as_str()), Param::from(*public)],
                    )
                    .await?
            }
        };
        drop(reader);
        let Some(file) = found.into_iter().next() else { return Ok(missing()) };
        let place = Place::new(file.string("sub_account_id"), file.string("account_id"));
        let key = file.string("storage_key");
        let Some(size) = self.store.size_at(&place, &key).await? else { return Ok(missing()) };
        let name = file.string("name");
        let content_type = file.string("content_type");
        let active = is_active_type(&content_type, &name);
        let mut headers: Vec<(String, String)> = vec![
            ("content-type".into(), if active { "application/octet-stream".into() } else { media_type(&content_type) }),
            ("content-disposition".into(), format!("{}; filename*=UTF-8''{}", if active { "attachment" } else { "inline" }, encode_uri_component(&name))),
            ("x-content-type-options".into(), "nosniff".into()),
            ("content-security-policy".into(), "default-src 'none'; sandbox".into()),
            ("cache-control".into(), "private, no-store".into()),
            ("referrer-policy".into(), "no-referrer".into()),
            ("accept-ranges".into(), "bytes".into()),
        ];
        if matches!(claims, Verified::Claims { public: true, .. } | Verified::Public { .. }) {
            headers.push(("access-control-allow-origin".into(), "*".into()));
        }
        let range = if method == Method::GET && !if_range { byte_range(range.as_deref(), size) } else { None };
        if range == Some(ByteRange::Unsatisfiable) {
            headers.push(("content-range".into(), format!("bytes */{}", js_number(size))));
            headers.push(("content-length".into(), "0".into()));
            return Ok(Served { status: 416, headers, body: None });
        }
        let (from, to) = match range {
            Some(ByteRange::Range(from, to)) => (from, to),
            _ => (0.0, size),
        };
        let body = if method == Method::HEAD { None } else { Some((place, key, from as i64, to as i64)) };
        if range.is_none() {
            headers.push(("content-length".into(), js_number(size)));
            return Ok(Served { status: 200, headers, body });
        }
        headers.push(("content-range".into(), format!("bytes {}-{}/{}", js_number(from), js_number(to - 1.0), js_number(size))));
        headers.push(("content-length".into(), js_number(to - from)));
        Ok(Served { status: 206, headers, body })
    }

    pub async fn fetch(self: Arc<Self>, request: Incoming) -> Response<Body> {
        let host = madops_base::identity::request::js_host(&request.url);
        let served = self.serve(&request.method, &host, request.url.path(), request.header("range"), request.has_header("if-range")).await;
        let served = match served {
            Ok(served) => served,
            Err(_) => return answer(500, &[], Body::empty()),
        };
        let text_body = |status: u16| match status {
            404 => Some("Not found."),
            405 => Some("Method not allowed."),
            _ => None,
        };
        if let Some(text) = text_body(served.status) {
            let mut headers = served.headers.clone();
            headers.push(("content-type".into(), "text/plain;charset=UTF-8".into()));
            return answer(served.status, &headers, Body::from(text));
        }
        let body = match served.body {
            None => Body::empty(),
            Some((place, key, from, to)) => Body::from_stream(parts(self.store.clone(), place, key, from, to)),
        };
        answer(served.status, &served.headers, body)
    }

    pub async fn media(&self, url: &str) -> Result<MediaResponse, Error> {
        let after = url.split_once("://").map_or(url, |(_, rest)| rest);
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        let scheme = url.split_once("://").map_or("", |(s, _)| s);
        let host = origin_host(&format!("{scheme}://{}", &after[..end]));
        let rest = &after[end..];
        let path_end = rest.find(['?', '#']).unwrap_or(rest.len());
        let path = if rest[..path_end].is_empty() { "/" } else { &rest[..path_end] };
        let served = self.serve(&Method::GET, &host, path, None, false).await?;
        let mut headers = served.headers.clone();
        let bytes = match served.status {
            404 => {
                headers.push(("content-type".into(), "text/plain;charset=UTF-8".into()));
                b"Not found.".to_vec()
            }
            405 => {
                headers.push(("content-type".into(), "text/plain;charset=UTF-8".into()));
                b"Method not allowed.".to_vec()
            }
            _ => match served.body {
                None => Vec::new(),
                Some((place, key, from, to)) => {
                    let mut all = Vec::new();
                    let mut at = from;
                    while at < to {
                        let end = to.min(at + PART_BYTES);
                        match self.store.slice_at(&place, &key, at, end).await? {
                            Some(part) if part.len() as i64 == end - at => all.extend(part),
                            _ => return Err(Error::other("The file changed while it was being sent.")),
                        }
                        at = end;
                    }
                    all
                }
            },
        };
        Ok(MediaResponse { status: served.status, headers, body: bytes })
    }
}

fn parts(store: Arc<PostgresFileStore>, place: Place, key: String, from: i64, to: i64) -> impl futures::Stream<Item = Result<Bytes, std::io::Error>> + Send {
    futures::stream::unfold(Some(from), move |at| {
        let store = store.clone();
        let place = place.clone();
        let key = key.clone();
        async move {
            let at = at?;
            if at >= to {
                return None;
            }
            let end = to.min(at + PART_BYTES);
            match store.slice_at(&place, &key, at, end).await {
                Ok(Some(part)) if part.len() as i64 == end - at => Some((Ok(Bytes::from(part)), Some(end))),
                _ => Some((Err(std::io::Error::other("The file changed while it was being sent.")), None)),
            }
        }
    })
}

fn answer(status: u16, headers: &[(String, String)], body: Body) -> Response<Body> {
    let mut response = Response::new(body);
    *response.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    for (name, value) in headers {
        if let (Ok(name), Ok(value)) = (HeaderName::from_bytes(name.as_bytes()), HeaderValue::from_str(value)) {
            response.headers_mut().append(name, value);
        }
    }
    response
}
