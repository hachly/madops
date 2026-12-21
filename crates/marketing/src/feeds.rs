// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base::error::Error;
use madops_base::front::start::whatwg_url;
use madops_base::seams::Seams;
use madops_base::seams::code_runtime::{FetchRequest, Network, Reach, ReachError, internet_network, reach_out};
use madops_base::seams::feeds::parse_feed;
use madops_base::shared::html_text::{HtmlTextOptions, html_to_text};
use madops_base::shared::js_regex::js_regex;
use serde_json::{Value, json};

use crate::objects::{js_collapse, js_slice, js_trim};

#[async_trait]
pub trait FeedReader: Send + Sync {
    async fn read(&self, url: &str) -> Result<Value, Error>;
}

const MAX_BYTES: usize = 5 * 1024 * 1024;
const TIME_LIMIT_MS: u64 = 15_000;
const ACCEPT: &str = "application/rss+xml, application/atom+xml, application/xml, text/xml;q=0.9, */*;q=0.1";

static FEED_ROOT: LazyLock<fancy_regex::Regex> = LazyLock::new(|| js_regex(r"<(rss|feed|rdf:RDF)[\s>]", "i").expect("feed root"));
static IMAGE_FILE: LazyLock<fancy_regex::Regex> = LazyLock::new(|| js_regex(r"\.(jpe?g|png|gif|webp)(\?|$)", "i").expect("image file"));
static CODE_STEPS: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?-u:\b)(?:a )?code steps?(?-u:\b)").expect("code steps"));

fn plain(html: &str) -> Result<String, Error> {
    let text = html_to_text(html, &HtmlTextOptions { skip: &["img"], ignore_href: true }).map_err(|e| Error::other(e.0))?;
    Ok(js_trim(&js_collapse(&text)))
}

fn refusal(kind: &str, reason: impl Into<String>) -> Value {
    json!({ "ok": false, "kind": kind, "reason": reason.into() })
}

fn text_of<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn image_of(media: &Value) -> bool {
    text_of(media, "medium") == Some("image")
        || text_of(media, "type").unwrap_or("").starts_with("image/")
        || (media.get("medium").is_none() && IMAGE_FILE.is_match(text_of(media, "url").unwrap_or("")).unwrap_or(false))
}

pub fn feed_of(body: &[u8]) -> Result<Value, Error> {
    let text = String::from_utf8_lossy(body);
    let feed = if FEED_ROOT.is_match(text.as_ref()).unwrap_or(false) { parse_feed(&text) } else { None };
    let Some(feed) = feed else { return Ok(refusal("not-feed", "That address answers with a web page, not an RSS or Atom feed.")) };
    let mut items = Vec::new();
    for item in feed["items"].as_array().into_iter().flatten() {
        let link = text_of(item, "link").map(js_trim).filter(|l| !l.is_empty());
        let Some(key) = text_of(item, "id").map(js_trim).filter(|k| !k.is_empty()).or_else(|| link.clone()) else { continue };
        let image = item["media"].as_array().into_iter().flatten().find(|m| image_of(m)).and_then(|m| text_of(m, "url"));
        let description = text_of(item, "description").unwrap_or("");
        items.push(json!({
            "key": key,
            "title": plain(text_of(item, "title").unwrap_or(""))?,
            "link": link,
            "summary": js_slice(&plain(description)?, 0, Some(500)),
            "html": js_slice(description, 0, Some(100_000)),
            "image": image.filter(|i| i.starts_with("https://")),
            "publishedAt": text_of(item, "pubDate"),
        }));
    }
    Ok(json!({ "ok": true, "title": plain(text_of(&feed, "title").unwrap_or(""))?, "items": items }))
}

pub async fn read_feed(network: Arc<dyn Network>, url: &str) -> Result<Value, Error> {
    let Some(parsed) = whatwg_url(url) else { return Ok(refusal("refused", "That is not a web address.")) };
    if parsed.protocol != "https:" {
        return Ok(refusal("refused", "Feeds are read over https; use the feed's https address."));
    }
    let host = parsed.hostname.clone();
    let reach = Reach { network, allow_hosts: BTreeSet::from([host.clone()]), blocked: Vec::new(), max_response_bytes: MAX_BYTES, timeout_ms: Some(TIME_LIMIT_MS), stopped: None };
    let request = FetchRequest { url: parsed.href, method: "GET".into(), headers: vec![("accept".into(), ACCEPT.into())], body: None };
    let answer = match reach_out(&reach, request).await {
        Ok(answer) => answer,
        Err(ReachError::Refused(refused)) => {
            let message = refused.message;
            let why = if ["private", "loopback", "link-local"].iter().any(|w| message.contains(w)) {
                format!("{host} points at a private or internal address; feeds are read only from public ones.")
            } else if message.contains("redirect") {
                format!("{host} answered with a redirect; use the address it points to.")
            } else if message.contains("does not resolve") {
                format!("{host} does not resolve.")
            } else {
                format!("The feed could not be read: {}", CODE_STEPS.replace_all(&message, "feeds"))
            };
            return Ok(refusal("refused", why));
        }
        Err(ReachError::Failed(error)) => return Ok(refusal("unreadable", format!("The feed could not be read: {error}"))),
    };
    if !(200..300).contains(&answer.status) {
        return Ok(refusal("unreadable", format!("The feed's address answered {}.", answer.status)));
    }
    feed_of(&answer.body)
}

struct WebFeeds(Seams);

#[async_trait]
impl FeedReader for WebFeeds {
    async fn read(&self, url: &str) -> Result<Value, Error> {
        read_feed(internet_network(&self.0)?, url).await
    }
}

pub fn web_feeds(seams: Seams) -> Arc<dyn FeedReader> {
    Arc::new(WebFeeds(seams))
}
