// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use madops_base::error::Error;
use madops_base::front::start::{url_join, whatwg_url};
use madops_base::kit::robots::Robots;
use madops_base::seams::code_runtime::{FetchRequest, Network, Reach, reach_out};
use madops_base::shared::html_text::{HtmlNode, HtmlTextOptions, html_to_text, parse_html};
use madops_base::shared::js::{to_lower, trim as js_trim};
use serde_json::{Value, json};

pub const CRAWLER: &str = "madOpsBot";
const PAGE_BYTES: usize = 2_000_000;

#[derive(Clone, Debug, PartialEq)]
pub struct CrawledPage {
    pub url: String,
    pub title: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CrawlOutcome {
    Pages(Vec<CrawledPage>),
    Failed { reason: String, refused_by_rules: bool },
}

impl CrawlOutcome {
    pub fn to_value(&self) -> Value {
        match self {
            Self::Pages(pages) => json!({ "ok": true, "pages": pages.iter().map(|p| json!({ "url": p.url, "title": p.title, "text": p.text })).collect::<Vec<_>>() }),
            Self::Failed { reason, refused_by_rules } => json!({ "ok": false, "reason": reason, "refusedByRules": refused_by_rules }),
        }
    }

    pub fn of(value: &Value) -> Self {
        if value["ok"] == true {
            let text = |p: &Value, key: &str| p[key].as_str().unwrap_or_default().to_owned();
            return Self::Pages(value["pages"].as_array().into_iter().flatten().map(|p| CrawledPage { url: text(p, "url"), title: text(p, "title"), text: text(p, "text") }).collect());
        }
        Self::Failed { reason: value["reason"].as_str().unwrap_or_default().to_owned(), refused_by_rules: value["refusedByRules"] == true }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SiteUrl {
    pub href: String,
    pub protocol: String,
    pub hostname: String,
    pub origin: String,
    pub pathname: String,
}

fn authority_of(href: &str) -> (&str, &str) {
    let rest = href.split_once("://").map_or("", |(_, rest)| rest);
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    (&rest[..end], &rest[end..])
}

fn web_url(text: &str) -> Option<SiteUrl> {
    let parsed = whatwg_url(text)?;
    let href = parsed.href.split('#').next().unwrap_or_default().to_owned();
    let (authority, rest) = authority_of(&href);
    let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    let path_end = rest.find('?').unwrap_or(rest.len());
    let pathname = if rest[..path_end].is_empty() { "/".to_owned() } else { rest[..path_end].to_owned() };
    let origin = format!("{}//{host}", parsed.protocol);
    Some(SiteUrl { protocol: parsed.protocol, hostname: parsed.hostname, origin, pathname, href })
}

fn carries_login(href: &str) -> bool {
    authority_of(href).0.contains('@')
}

static SCHEME: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^[a-zA-Z]+://").expect("pattern"));

pub fn site_url(text: &str) -> Option<SiteUrl> {
    let full = if SCHEME.is_match(text) { text.to_owned() } else { format!("https://{text}") };
    let raw = whatwg_url(&full)?;
    if raw.protocol != "https:" && raw.protocol != "http:" {
        return None;
    }
    if carries_login(&raw.href) {
        return None;
    }
    web_url(&full)
}

fn join(reference: &str, base: &SiteUrl) -> Result<SiteUrl, Error> {
    url_join(&base.href, reference).and_then(|href| web_url(&href)).ok_or_else(|| Error::other("Invalid URL"))
}

fn site_base(home: &SiteUrl) -> String {
    home.hostname.strip_prefix("www.").unwrap_or(&home.hostname).to_owned()
}

pub fn on_site(home: &SiteUrl, host: &str) -> bool {
    let base = site_base(home);
    host == base || host.ends_with(&format!(".{base}"))
}

fn parse_hex(text: &str) -> u32 {
    u32::from_str_radix(text, 16).unwrap_or(0)
}

pub fn cf_email(hex: &str) -> String {
    let units: Vec<char> = hex.chars().collect();
    let key = parse_hex(&units.iter().take(2).collect::<String>());
    let mut out = String::new();
    let mut i = 2;
    while i + 1 < units.len() {
        let code = parse_hex(&units[i..i + 2].iter().collect::<String>()) ^ key;
        out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
        i += 2;
    }
    out
}

static CF_TAG: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
    regex::bytes::Regex::new(r#"(?i-u)<a\b[^>]*\bdata-cfemail="([0-9a-f]+)"[^>]*>[\s\S]*?</a>|<span\b[^>]*\bdata-cfemail="([0-9a-f]+)"[^>]*>[\s\S]*?</span>"#).expect("pattern")
});
static CF_LINK: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
    regex::bytes::Regex::new(r#"(?i-u)"/cdn-cgi/l/email-protection#([0-9a-f]+)"|'/cdn-cgi/l/email-protection#([0-9a-f]+)'"#).expect("pattern")
});

fn hex_of(caps: &regex::bytes::Captures<'_>) -> String {
    let found = caps.get(1).or_else(|| caps.get(2)).map(|m| m.as_bytes()).unwrap_or_default();
    String::from_utf8_lossy(found).into_owned()
}

pub fn reveal_emails(html: &str) -> String {
    let tags = CF_TAG.replace_all(html.as_bytes(), |caps: &regex::bytes::Captures<'_>| cf_email(&hex_of(caps)).into_bytes());
    let links = CF_LINK.replace_all(&tags, |caps: &regex::bytes::Captures<'_>| {
        let quote = if caps.get(1).is_some() { '"' } else { '\'' };
        format!("{quote}mailto:{}{quote}", cf_email(&hex_of(caps))).into_bytes()
    });
    String::from_utf8_lossy(&links).into_owned()
}

static FIRST: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(^|[/.-])(help|helpcenter|support|docs?|documentation|faqs?|kb|knowledge|guides?|pricing|plans|contact|billing|getting-started|how-to|manual|articles?)([/.-]|$)").expect("pattern")
});
static LAST: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(^|[/.-])(blog|news|press|posts?|stories|careers|jobs|events|webinars?|podcasts?|tags?|category|categories|author|authors|archive)([/.-]|$)").expect("pattern")
});
static PAGED: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"/page/[0-9]+").expect("pattern"));

pub fn page_rank(url: &SiteUrl) -> i64 {
    let path = to_lower(&format!("{}/{}", url.hostname.split('.').next().unwrap_or_default(), url.pathname));
    if FIRST.is_match(&path) {
        return 2;
    }
    if LAST.is_match(&path) || PAGED.is_match(&path) {
        return 0;
    }
    1
}

pub struct ReadPage {
    pub title: String,
    pub text: String,
    pub links: Vec<SiteUrl>,
}

static GAPS: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"\n{3,}").expect("pattern"));

enum Walk<'a> {
    Enter(&'a HtmlNode),
    Leave(&'a str),
}

pub fn read_html(html: &str, base: &SiteUrl) -> Result<ReadPage, Error> {
    let nodes = parse_html(html);
    let mut title = String::new();
    let mut in_title = false;
    let mut links: Vec<SiteUrl> = Vec::new();
    let mut walk: Vec<Walk<'_>> = nodes.iter().rev().map(Walk::Enter).collect();
    while let Some(step) = walk.pop() {
        match step {
            Walk::Leave(name) => {
                if name == "title" {
                    in_title = false;
                }
            }
            Walk::Enter(HtmlNode::Text(text)) => {
                if in_title {
                    title.push_str(text);
                }
            }
            Walk::Enter(HtmlNode::Element(element)) => {
                if element.name == "title" {
                    in_title = true;
                }
                if element.name == "a"
                    && let Some(link) = element.attr("href").and_then(|href| join(href, base).ok())
                {
                    links.push(link);
                }
                walk.push(Walk::Leave(&element.name));
                walk.extend(element.children.iter().rev().map(Walk::Enter));
            }
            Walk::Enter(_) => {}
        }
    }
    let text = html_to_text(html, &HtmlTextOptions { skip: &["img", "nav", "title"], ignore_href: true }).map_err(|error| Error::other(error.0))?;
    let text = GAPS.replace_all(&text, "\n\n");
    Ok(ReadPage { title: js_trim(&title).to_owned(), text: js_trim(&text).to_owned(), links })
}

struct Fetched {
    status: u16,
    kind: String,
    body: String,
    location: Option<String>,
}

async fn fetch_text(network: &Arc<dyn Network>, url: &SiteUrl) -> Result<Fetched, Error> {
    let reach = Reach { network: network.clone(), allow_hosts: BTreeSet::from([url.hostname.clone()]), blocked: Vec::new(), max_response_bytes: PAGE_BYTES, timeout_ms: Some(20_000), stopped: None };
    let answer = reach_out(
        &reach,
        FetchRequest {
            url: url.href.clone(),
            method: "GET".into(),
            headers: vec![("user-agent".into(), format!("{CRAWLER}/1.0")), ("accept".into(), "text/html,text/plain;q=0.9".into())],
            body: None,
        },
    )
    .await
    .map_err(|error| Error::other(error.to_string()))?;
    let header = |name: &str| answer.headers.iter().find(|(k, _)| to_lower(k) == name).map(|(_, v)| v.clone());
    Ok(Fetched { status: answer.status, kind: header("content-type").unwrap_or_default(), body: String::from_utf8_lossy(&answer.body).into_owned(), location: header("location") })
}

#[derive(Clone)]
enum Rules {
    All,
    Robots(Arc<Robots>),
    Failed(String),
}

impl Rules {
    fn allows(&self, url: &SiteUrl) -> bool {
        match self {
            Self::All => true,
            Self::Robots(robots) => robots.is_allowed(&url.href, CRAWLER) != Some(false),
            Self::Failed(_) => false,
        }
    }
}

async fn site_rules(network: &Arc<dyn Network>, home: &SiteUrl) -> Rules {
    let Some(robots) = web_url(&format!("{}/robots.txt", home.origin)) else { return Rules::Failed("Invalid URL".into()) };
    let got = match fetch_text(network, &robots).await {
        Ok(got) => got,
        Err(error) => return Rules::Failed(error.to_string()),
    };
    if got.status == 404 || got.status == 410 {
        return Rules::All;
    }
    if got.status >= 400 {
        return Rules::Failed(format!("the site answered {} for its rules for crawlers", got.status));
    }
    Rules::Robots(Arc::new(Robots::new(&robots.href, &got.body)))
}

fn web_page(protocol: &str) -> bool {
    protocol == "https:" || protocol == "http:"
}

fn starts_with_tag(body: &str) -> bool {
    js_trim(body).starts_with('<')
}

pub async fn crawl_site(network: &Arc<dyn Network>, home: &SiteUrl, limit: usize, skip: &HashSet<String>) -> Result<CrawlOutcome, Error> {
    let rules = site_rules(network, home).await;
    if let Rules::Failed(reason) = &rules {
        return Ok(CrawlOutcome::Failed { reason: reason.clone(), refused_by_rules: false });
    }
    if !rules.allows(home) {
        return Ok(CrawlOutcome::Failed { reason: format!("{}'s rules for crawlers do not allow it to be read", home.hostname), refused_by_rules: true });
    }
    let mut rules_of: HashMap<String, Rules> = HashMap::from([(home.hostname.clone(), rules)]);
    let base = site_base(home);
    let mut hosts: HashSet<String> = HashSet::from([home.hostname.clone(), base.clone(), format!("www.{base}")]);
    let mut pages: Vec<CrawledPage> = Vec::new();
    let mut seen: HashSet<String> = HashSet::from([home.href.clone()]);
    let mut queue: Vec<SiteUrl> = vec![home.clone()];
    let mut first_failure: Option<String> = None;
    while !queue.is_empty() && pages.len() < limit {
        let mut best = 0;
        for i in 1..queue.len() {
            if page_rank(&queue[i]) > page_rank(&queue[best]) {
                best = i;
            }
        }
        let mut url = queue.remove(best);
        if skip.contains(&url.href) || !allowed(network, &mut rules_of, &url).await {
            continue;
        }
        let mut got: Option<Fetched> = None;
        let hopped: Result<(), Error> = async {
            for _ in 0..=5 {
                let fetched = fetch_text(network, &url).await?;
                let location = fetched.location.clone();
                let status = fetched.status;
                got = Some(fetched);
                let Some(location) = location.filter(|_| (300..400).contains(&status)) else { break };
                let next = join(&location, &url)?;
                if !on_site(home, &next.hostname) || !web_page(&next.protocol) || skip.contains(&next.href) || !allowed(network, &mut rules_of, &next).await {
                    break;
                }
                if seen.contains(&next.href) && next.href != url.href {
                    got = None;
                    break;
                }
                seen.insert(next.href.clone());
                hosts.insert(next.hostname.clone());
                url = next;
            }
            Ok(())
        }
        .await;
        if let Err(error) = hopped {
            first_failure.get_or_insert_with(|| error.to_string());
            continue;
        }
        let Some(got) = got else { continue };
        if got.status >= 400 {
            first_failure.get_or_insert_with(|| format!("{} answered {}{}", url.pathname, got.status, if got.status == 403 { " (refused)" } else { "" }));
            continue;
        }
        if got.status >= 300 {
            continue;
        }
        let html = to_lower(&got.kind).contains("html") || starts_with_tag(&got.body);
        let read = if html { read_html(&reveal_emails(&got.body), &url)? } else { ReadPage { title: url.pathname.clone(), text: js_trim(&got.body).to_owned(), links: Vec::new() } };
        let title = if read.title.is_empty() { url.pathname.clone() } else { read.title };
        pages.push(CrawledPage { url: url.href.clone(), title, text: read.text });
        for link in read.links {
            if !hosts.contains(&link.hostname) || !web_page(&link.protocol) {
                continue;
            }
            if seen.contains(&link.href) {
                continue;
            }
            seen.insert(link.href.clone());
            queue.push(link);
        }
    }
    if pages.is_empty() {
        return Ok(CrawlOutcome::Failed { reason: first_failure.unwrap_or_else(|| format!("{} has no page that could be read", home.hostname)), refused_by_rules: false });
    }
    Ok(CrawlOutcome::Pages(pages))
}

async fn allowed(network: &Arc<dyn Network>, rules_of: &mut HashMap<String, Rules>, url: &SiteUrl) -> bool {
    if !rules_of.contains_key(&url.hostname) {
        let found = match web_url(&format!("{}/", url.origin)) {
            Some(root) => site_rules(network, &root).await,
            None => Rules::Failed("Invalid URL".into()),
        };
        rules_of.insert(url.hostname.clone(), found);
    }
    rules_of.get(&url.hostname).is_some_and(|its| its.allows(url))
}
