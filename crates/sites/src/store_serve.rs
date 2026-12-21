// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use chrono::{TimeZone, Utc};
use madops_base::json::stringify;
use madops_base::shared::js;
use madops_base::shared::money::format_currency_en;
use regex::Regex;
use serde_json::{Map, Value, json};

pub static PRODUCT_PATH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^/products/([0-9a-f-]{36})/?$").unwrap_or_else(|_| unreachable!()));
pub static REVIEW_PHOTO_PATH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^/products/([0-9a-f-]{36})/review-photos/([0-9a-f-]{36})$").unwrap_or_else(|_| unreachable!()));

const ORDERS: [(&str, &str); 4] = [("newest", "Newest"), ("highest", "Highest rated"), ("lowest", "Lowest rated"), ("oldest", "Oldest")];

#[derive(Clone, Debug)]
pub struct Asked {
    pub order: &'static str,
    pub after: Option<String>,
}

impl Default for Asked {
    fn default() -> Self {
        Self { order: "newest", after: None }
    }
}

static AFTER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{1,500}$").unwrap_or_else(|_| unreachable!()));

pub fn review_query(param: impl Fn(&str) -> Option<String>) -> Asked {
    let asked = param("reviews");
    let order = ORDERS.iter().find(|(o, _)| asked.as_deref() == Some(*o)).map_or("newest", |(o, _)| *o);
    let after = param("after").filter(|a| AFTER.is_match(a));
    Asked { order, after }
}

fn esc(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

pub fn to_fixed(value: f64, digits: usize) -> String {
    if !value.is_finite() || value.abs() >= 1e21 {
        return madops_base::json::js_number(value);
    }
    let text = format!("{:.*}", digits + 30, value.abs());
    let (whole, fraction) = text.split_once('.').unwrap_or((text.as_str(), ""));
    let mut kept: Vec<u8> = whole.bytes().chain(fraction.bytes().take(digits)).collect();
    if fraction.as_bytes().get(digits).is_some_and(|d| *d >= b'5') {
        let mut at = kept.len();
        loop {
            if at == 0 {
                kept.insert(0, b'1');
                break;
            }
            at -= 1;
            if kept[at] == b'9' {
                kept[at] = b'0';
            } else {
                kept[at] += 1;
                break;
            }
        }
    }
    let split = kept.len() - digits;
    let (int, frac) = kept.split_at(split);
    let sign = if value < 0.0 { "-" } else { "" };
    let int = String::from_utf8_lossy(int);
    if digits == 0 { format!("{sign}{int}") } else { format!("{sign}{int}.{}", String::from_utf8_lossy(frac)) }
}

fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

fn micros(price: &Value) -> f64 {
    price["amount"]["amountMicros"].as_f64().unwrap_or(0.0)
}

pub fn price_text(price: &Value) -> String {
    let amount = micros(price) / 1e6;
    let currency = price["amount"]["currency"].as_str().unwrap_or("");
    let shown = format_currency_en(amount, currency).unwrap_or_else(|| format!("{} {currency}", to_fixed(amount, 2)));
    let every = match price.get("recurring").filter(|r| !r.is_null()) {
        None => String::new(),
        Some(r) => {
            let interval = r["interval"].as_str().unwrap_or("");
            let n = &r["every"];
            if n.as_f64() == Some(1.0) { format!(" / {interval}") } else { format!(" every {} {interval}s", crate::serve::text_of(n)) }
        }
    };
    format!("{shown}{every}")
}

fn oneplace(average: f64) -> String {
    to_fixed(js_round(average * 10.0) / 10.0, 1)
}

fn plural(n: i64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn stars(rating: f64, label: &str) -> String {
    let full = js_round(rating).clamp(0.0, 5.0) as usize;
    format!("<span class=\"ps-stars\" role=\"img\" aria-label=\"{}\"><span aria-hidden=\"true\">{}<span class=\"ps-stars-off\">{}</span></span></span>", esc(label), "★".repeat(full), "★".repeat(5 - full))
}

fn count_of(value: &Value) -> i64 {
    value.as_f64().map_or(0, |n| n as i64)
}

fn card_rating(product: &Value) -> String {
    let Some(r) = product.get("reviews").filter(|r| r.is_object()) else { return String::new() };
    let count = count_of(&r["count"]);
    let Some(average) = r["average"].as_f64() else { return String::new() };
    if count == 0 {
        return String::new();
    }
    format!(
        " <span class=\"ps-rating\">{} <span aria-hidden=\"true\">{} ({count})</span></span>",
        stars(average, &format!("Rated {} out of 5 from {}", oneplace(average), plural(count, "review", "reviews"))),
        oneplace(average)
    )
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

fn prices_of(product: &Value) -> Vec<Value> {
    product.get("prices").and_then(Value::as_array).cloned().unwrap_or_default()
}

fn in_stock(product: &Value) -> bool {
    product.get("inStock") == Some(&Value::Bool(true))
}

fn card(product: &Value) -> String {
    let price = prices_of(product).first().map(|p| format!(" <span class=\"ps-price\">{}</span>", esc(&price_text(p)))).unwrap_or_default();
    format!(
        "<li class=\"ps-product\"><a href=\"/products/{}\"><strong>{}</strong></a>{price}{}{}</li>",
        esc(text(product, "id")),
        esc(text(product, "name")),
        card_rating(product),
        if in_stock(product) { "" } else { " <em>Sold out</em>" }
    )
}

const REVIEW_CSS: &str = concat!(
    "<style>.ps-stars{color:var(--colour-primary,#b45309);letter-spacing:1px;white-space:nowrap}.ps-stars-off{opacity:.25}.ps-rating{white-space:nowrap;font-size:.9em}",
    ".ps-reviews{margin-top:48px;border-top:1px solid color-mix(in srgb,currentColor 15%,transparent);padding-top:32px}.ps-reviews h2{margin:0 0 12px}",
    ".ps-reviews-summary{display:flex;flex-wrap:wrap;align-items:center;gap:8px 16px;margin-bottom:16px}.ps-reviews-summary strong{font-size:1.6em}",
    ".ps-star-bars{list-style:none;padding:0;margin:0 0 16px;max-width:360px}.ps-star-bars li{display:grid;grid-template-columns:4.5em 1fr 2.5em;gap:8px;align-items:center;font-size:.9em}",
    ".ps-bar{height:8px;border-radius:4px;background:color-mix(in srgb,currentColor 12%,transparent);overflow:hidden}.ps-bar span{display:block;height:100%;background:var(--colour-primary,#b45309)}",
    ".ps-reviews-tools{display:flex;flex-wrap:wrap;gap:12px 24px;align-items:center;justify-content:space-between;margin:16px 0}.ps-reviews-order{display:flex;flex-wrap:wrap;gap:4px 16px}.ps-reviews-order a{white-space:nowrap}.ps-reviews a:not(.ps-button),.ps-reviews-link{color:inherit;text-underline-offset:3px}.ps-reviews-order a[aria-current]{font-weight:600;text-decoration:none}",
    ".ps-review-list{list-style:none;padding:0;margin:0}.ps-review{padding:20px 0;border-bottom:1px solid color-mix(in srgb,currentColor 12%,transparent)}.ps-review h3{margin:6px 0 4px;font-size:1.05em}",
    ".ps-review-meta{margin:0 0 8px;opacity:.7;font-size:.9em}.ps-verified{font-weight:600;opacity:1}.ps-review p{margin:0 0 8px;overflow-wrap:anywhere}.ps-review img{display:block;max-width:min(100%,320px);height:auto;border-radius:8px;margin:8px 0}",
    ".ps-review-reply{margin:12px 0 0;padding:12px 16px;border-inline-start:3px solid var(--colour-primary,#b45309);background:color-mix(in srgb,currentColor 5%,transparent);border-radius:4px}.ps-review-reply p{margin:4px 0 0}",
    "</style>"
);

pub fn product_grid(products: &[Value], limit: usize) -> String {
    let rated = products.iter().any(|p| p.get("reviews").is_some_and(|r| count_of(&r["count"]) > 0));
    let cards: String = products.iter().take(limit).map(card).collect();
    format!("{}<ul class=\"ps-products\">{cards}</ul>", if rated { REVIEW_CSS } else { "" })
}

fn day(at: &str) -> String {
    match madops_base::js::date_parse(at).and_then(|ms| Utc.timestamp_millis_opt(ms).single()) {
        Some(when) => when.format("%B %-d, %Y").to_string(),
        None => at.chars().take(10).collect(),
    }
}

static PARAGRAPH_BREAK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n{2,}").unwrap_or_else(|_| unreachable!()));

fn paragraphs(text: &str) -> String {
    PARAGRAPH_BREAK.split(text).map(js::trim).filter(|p| !p.is_empty()).map(|p| format!("<p>{}</p>", esc(p).replace('\n', "<br>"))).collect()
}

fn review_section(product: &Value, reviews: Option<&Value>, asked: &Asked) -> String {
    let summary = match reviews {
        Some(r) => Some(r["summary"].clone()),
        None => product.get("reviews").filter(|r| r.is_object()).map(|r| json!({ "count": r["count"], "average": r["average"], "stars": {} })),
    };
    let Some(summary) = summary else { return String::new() };
    if reviews.is_some_and(|r| r.get("on") != Some(&Value::Bool(true))) {
        return String::new();
    }
    let write = reviews
        .and_then(|r| r.get("writeUrl"))
        .and_then(Value::as_str)
        .filter(|u| !u.is_empty())
        .map(|u| format!("<a class=\"ps-button\" href=\"{}\" rel=\"nofollow\">Write a review</a>", esc(u)))
        .unwrap_or_default();
    let head = "<h2 id=\"ps-reviews-title\">Reviews</h2>";
    let count = count_of(&summary["count"]);
    let Some(average) = summary["average"].as_f64().filter(|_| count != 0) else {
        return format!("<section id=\"reviews\" class=\"ps-reviews\" aria-labelledby=\"ps-reviews-title\">{head}<p>No reviews yet</p>{write}</section>");
    };
    let bars: String = [5, 4, 3, 2, 1]
        .iter()
        .map(|n| {
            let c = summary["stars"].get(n.to_string()).map_or(0, count_of);
            let width = if count == 0 { 0 } else { js_round(c as f64 / count as f64 * 100.0) as i64 };
            format!(
                "<li><span>{}</span><span class=\"ps-bar\" role=\"img\" aria-label=\"{}\"><span style=\"width:{width}%\"></span></span><span>{c}</span></li>",
                plural(*n, "star", "stars"),
                esc(&format!("{} with {}", plural(c, "review", "reviews"), plural(*n, "star", "stars")))
            )
        })
        .collect();
    let order: String = ORDERS
        .iter()
        .map(|(o, words)| if *o == asked.order { format!("<a aria-current=\"true\">{words}</a>") } else { format!("<a href=\"?reviews={o}#reviews\" rel=\"nofollow\">{words}</a>") })
        .collect();
    let items: String = reviews
        .and_then(|r| r.get("reviews"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|r| {
            let author = text(r, "author");
            let mut meta: Vec<String> = vec![esc(if author.is_empty() { "A customer" } else { author })];
            if r.get("verified") == Some(&Value::Bool(true)) {
                meta.push("<span class=\"ps-verified\">Verified purchase</span>".into());
            }
            meta.push(esc(&day(text(r, "submittedAt"))));
            let meta: Vec<String> = meta.into_iter().filter(|m| !m.is_empty()).collect();
            let photo = if r.get("photo") == Some(&Value::Bool(true)) {
                format!(
                    "<img src=\"/products/{}/review-photos/{}\" alt=\"{}\" loading=\"lazy\">",
                    esc(text(product, "id")),
                    esc(text(r, "id")),
                    esc(&format!("Picture from {}", if author.is_empty() { "a customer" } else { author }))
                )
            } else {
                String::new()
            };
            let reply = r
                .get("reply")
                .filter(|x| x.is_object())
                .map(|x| format!("<div class=\"ps-review-reply\"><strong>Reply from the store</strong>{}</div>", paragraphs(text(x, "body"))))
                .unwrap_or_default();
            let rating = r["rating"].as_f64().unwrap_or(0.0);
            let title = text(r, "title");
            format!(
                "<li class=\"ps-review\">{}{}<p class=\"ps-review-meta\">{}</p>{}{photo}{reply}</li>",
                stars(rating, &format!("{} out of 5 stars", crate::serve::text_of(&r["rating"]))),
                if title.is_empty() { String::new() } else { format!("<h3>{}</h3>", esc(title)) },
                meta.join(" · "),
                paragraphs(text(r, "body"))
            )
        })
        .collect();
    let more = reviews
        .and_then(|r| r.get("cursor"))
        .and_then(Value::as_str)
        .filter(|c| !c.is_empty())
        .map(|c| format!("<p><a href=\"?reviews={}&amp;after={}#reviews\" rel=\"nofollow\">More reviews</a></p>", asked.order, esc(c)))
        .unwrap_or_default();
    format!(
        "<section id=\"reviews\" class=\"ps-reviews\" aria-labelledby=\"ps-reviews-title\">{head}<div class=\"ps-reviews-summary\">{}<span><strong>{}</strong> out of 5</span><span>{}</span></div><ol class=\"ps-star-bars\">{bars}</ol><div class=\"ps-reviews-tools\"><nav class=\"ps-reviews-order\" aria-label=\"Sort reviews\">{order}</nav>{write}</div><ul class=\"ps-review-list\">{items}</ul>{more}</section>",
        stars(average, &format!("{} out of 5 stars", oneplace(average))),
        oneplace(average),
        plural(count, "review", "reviews")
    )
}

static PRODUCTS_MARK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<!--ps-products:(\d+)-->").unwrap_or_else(|_| unreachable!()));

pub fn fill_products(html: &str, products: &[Value], home: bool) -> String {
    let mut placed = false;
    let filled = PRODUCTS_MARK
        .replace_all(html, |caps: &regex::Captures<'_>| {
            placed = true;
            let limit = caps.get(1).map_or(0.0, |m| m.as_str().parse::<f64>().unwrap_or(0.0));
            product_grid(products, if limit > 0.0 { limit as usize } else { 0 })
        })
        .into_owned();
    if placed || !home {
        return filled;
    }
    let grid = product_grid(products, 100);
    if filled.contains("</main>") { filled.replacen("</main>", &format!("{grid}</main>"), 1) } else { filled.replacen("</body>", &format!("{grid}</body>"), 1) }
}

fn product_data(product: &Value, url: &str, reviews: Option<&Value>) -> String {
    let offers: Vec<Value> = prices_of(product)
        .iter()
        .map(|p| {
            json!({
                "@type": "Offer",
                "price": to_fixed(micros(p) / 1e6, 2),
                "priceCurrency": p["amount"]["currency"],
                "availability": if in_stock(product) { "https://schema.org/InStock" } else { "https://schema.org/OutOfStock" },
                "url": url,
            })
        })
        .collect();
    let summary = reviews.filter(|r| r.get("on") == Some(&Value::Bool(true))).map(|r| r["summary"].clone());
    let rated = summary.as_ref().is_some_and(|s| count_of(&s["count"]) > 0 && !s["average"].is_null());
    let shown: Vec<Value> = if rated { reviews.and_then(|r| r.get("reviews")).and_then(Value::as_array).map(|r| r.iter().take(5).cloned().collect()).unwrap_or_default() } else { Vec::new() };
    let mut data = Map::new();
    data.insert("@context".into(), json!("https://schema.org"));
    data.insert("@type".into(), json!("Product"));
    data.insert("name".into(), product["name"].clone());
    if let Some(d) = product.get("description").and_then(Value::as_str).filter(|d| !d.is_empty()) {
        data.insert("description".into(), json!(d));
    }
    if !offers.is_empty() {
        data.insert("offers".into(), if offers.len() == 1 { offers[0].clone() } else { Value::Array(offers.clone()) });
    }
    if let Some(s) = summary.as_ref().filter(|_| rated) {
        data.insert("aggregateRating".into(), json!({ "@type": "AggregateRating", "ratingValue": s["average"], "reviewCount": s["count"], "bestRating": 5, "worstRating": 1 }));
    }
    if !shown.is_empty() {
        let review: Vec<Value> = shown
            .iter()
            .map(|r| {
                let author = text(r, "author");
                let mut one = Map::new();
                one.insert("@type".into(), json!("Review"));
                one.insert("reviewRating".into(), json!({ "@type": "Rating", "ratingValue": r["rating"], "bestRating": 5, "worstRating": 1 }));
                one.insert("author".into(), json!({ "@type": "Person", "name": if author.is_empty() { "A customer" } else { author } }));
                one.insert("datePublished".into(), json!(text(r, "submittedAt").chars().take(10).collect::<String>()));
                if !text(r, "title").is_empty() {
                    one.insert("name".into(), r["title"].clone());
                }
                if !text(r, "body").is_empty() {
                    one.insert("reviewBody".into(), r["body"].clone());
                }
                Value::Object(one)
            })
            .collect();
        data.insert("review".into(), Value::Array(review));
    }
    format!("<script type=\"application/ld+json\">{}</script>", stringify(&Value::Object(data)).replace('<', "\\u003c"))
}

static HEAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<head>(.*?)</head>").unwrap_or_else(|_| unreachable!()));
static STYLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<style[^>]*>.*?</style>").unwrap_or_else(|_| unreachable!()));

pub fn product_page(product: &Value, home_html: Option<&str>, url: &str, reviews: Option<&Value>, asked: &Asked) -> String {
    let head = home_html.and_then(|h| HEAD.captures(h)).and_then(|c| c.get(1)).map(|m| m.as_str().to_owned());
    let styles: String = head.as_deref().map(|h| STYLE.find_iter(h).map(|m| m.as_str().to_owned()).collect()).unwrap_or_default();
    let stock = in_stock(product);
    let prices: String = prices_of(product)
        .iter()
        .map(|p| {
            format!(
                "<li><span class=\"ps-price\">{}</span> <button type=\"button\" class=\"ps-button\" data-price-id=\"{}\"{}>{}</button></li>",
                esc(&price_text(p)),
                esc(text(p, "id")),
                if stock { "" } else { " disabled" },
                if stock { "Add to cart" } else { "Sold out" }
            )
        })
        .collect();
    let description_text = product.get("description").and_then(Value::as_str).filter(|d| !d.is_empty());
    let description = description_text
        .map(|d| {
            let short = esc(&js::slice(d, 0, Some(300)));
            format!("<meta name=\"description\" content=\"{short}\"><meta property=\"og:description\" content=\"{short}\">")
        })
        .unwrap_or_default();
    let name = text(product, "name");
    let meta = format!("<meta property=\"og:type\" content=\"product\"><meta property=\"og:title\" content=\"{}\">{description}{}", esc(name), product_data(product, url, reviews));
    let section = review_section(product, reviews, asked);
    let rating = card_rating(product);
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>{}</title>{meta}{styles}{}</head><body><main class=\"ps-section\"><div class=\"ps-container\"><p><a href=\"/\">Back to the store</a></p><h1>{}</h1>{}{}<ul class=\"ps-prices\">{prices}</ul>{section}</div></main></body></html>",
        esc(name),
        if !section.is_empty() || !rating.is_empty() { REVIEW_CSS } else { "" },
        esc(name),
        if rating.is_empty() { String::new() } else { format!("<p>{} <a class=\"ps-reviews-link\" href=\"#reviews\">Read the reviews</a></p>", js::trim(&rating)) },
        description_text.map(|d| format!("<p>{}</p>", esc(d))).unwrap_or_default()
    )
}
