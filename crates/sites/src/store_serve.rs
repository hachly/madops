// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use chrono::{TimeZone, Utc};
use madops_base::json::stringify;
use madops_base::shared::html::html_language;
use madops_base::shared::js;
use madops_base::shared::wall_clock::{date_of, offset_at};
use madops_base::shared::money::format_currency_en;
use madops_base::shared::words::{by_english, counted, language_of, long_date, money_said, number_said, words as said};
use madops_base::url::form_urlencoded;
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::visitors::consent::{CONSENT_LOADER, PERSON_LOADER};

static PRODUCT_PATH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^/products/([a-z0-9-]{1,200})/?$").unwrap_or_else(|_| unreachable!()));
pub static REVIEW_PHOTO_PATH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^/products/([0-9a-f-]{36})/review-photos/([0-9a-f-]{36})$").unwrap_or_else(|_| unreachable!()));

const ORDERS: [(&str, &str); 4] = [("newest", "server.store.newest"), ("highest", "server.store.highest"), ("lowest", "server.store.lowest"), ("oldest", "server.store.oldest")];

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

fn say(language: &str, key: &str) -> String {
    esc(&said(language, key, &[]))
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

fn price_said(language: &str, price: &Value) -> String {
    let currency = price["amount"]["currency"].as_str().unwrap_or("");
    let shown = money_said(language, micros(price) as i64, currency);
    let recurring = &price["recurring"];
    let key = match recurring["interval"].as_str() {
        None => return shown,
        Some("day") => "server.money.everyDay",
        Some("week") => "server.money.everyWeek",
        Some("month") => "server.money.everyMonth",
        Some(_) => "server.money.everyYear",
    };
    counted(language, key, count_of(&recurring["every"]).unsigned_abs(), &[("amount", &shown)])
}

pub fn price_text(language: &str, price: &Value) -> String {
    if language != "en" {
        return price_said(language, price);
    }
    let amount = micros(price) / 1e6;
    let currency = price["amount"]["currency"].as_str().unwrap_or("");
    let shown = format_currency_en(amount, currency).unwrap_or_else(|| format!("{} {currency}", to_fixed(amount, 2)));
    let every = match price.get("recurring").filter(|r| !r.is_null()) {
        None => String::new(),
        Some(r) if r["payments"].is_number() => return format!("{} payments of {shown}", crate::serve::text_of(&r["payments"])),
        Some(r) => {
            let interval = r["interval"].as_str().unwrap_or("");
            let n = &r["every"];
            if n.as_f64() == Some(1.0) { format!(" / {interval}") } else { format!(" every {} {interval}s", crate::serve::text_of(n)) }
        }
    };
    format!("{shown}{every}")
}

fn oneplace(language: &str, average: f64) -> String {
    number_said(language, &to_fixed(js_round(average * 10.0) / 10.0, 1))
}

fn reviews_said(language: &str, count: i64) -> String {
    counted(language, "server.reviews.count", count.unsigned_abs(), &[])
}

fn stars(rating: f64, label: &str) -> String {
    let full = js_round(rating).clamp(0.0, 5.0) as usize;
    format!("<span class=\"ps-stars\" role=\"img\" aria-label=\"{}\"><span aria-hidden=\"true\">{}<span class=\"ps-stars-off\">{}</span></span></span>", esc(label), "★".repeat(full), "★".repeat(5 - full))
}

fn count_of(value: &Value) -> i64 {
    value.as_f64().map_or(0, |n| n as i64)
}

pub const IN_STOCK: &str = "server.store.inStock";

fn card_rating(language: &str, product: &Value) -> String {
    let Some(r) = product.get("reviews").filter(|r| r.is_object()) else { return String::new() };
    let count = count_of(&r["count"]);
    let Some(average) = r["average"].as_f64() else { return String::new() };
    if count == 0 {
        return String::new();
    }
    format!(
        " <span class=\"ps-rating\">{} <span aria-hidden=\"true\">{} ({count})</span></span>",
        stars(average, &counted(language, "server.store.rated", count.unsigned_abs(), &[("rating", &oneplace(language, average))])),
        oneplace(language, average)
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

fn filled<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    Some(text(value, key)).filter(|t| !js::trim(t).is_empty())
}

pub fn product_path(product: &Value) -> String {
    format!("/products/{}", text(product, "address"))
}

pub fn product_at<'a>(products: &'a [Value], pathname: &str) -> Option<&'a Value> {
    let name = PRODUCT_PATH.captures(pathname)?.get(1)?.as_str();
    products.iter().find(|p| text(p, "id") == name || text(p, "address") == name)
}

fn variants_of(product: &Value) -> &[Value] {
    product.get("variants").and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

fn variant_price(price: &Value, variant: &Value) -> Value {
    let mut own = price.clone();
    if !variant["price"].is_null() && variant["price"]["currency"] == price["amount"]["currency"] {
        own["amount"] = variant["price"].clone();
    }
    own
}

fn least_price(language: &str, price: &Value, product: &Value) -> String {
    let mut all: Vec<Value> = variants_of(product).iter().map(|v| variant_price(price, v)).collect();
    all.sort_by(|a, b| micros(a).total_cmp(&micros(b)));
    match (all.first(), all.last()) {
        (Some(least), Some(most)) if micros(least) < micros(most) => said(language, "server.store.from", &[("price", &price_text(language, least))]),
        (Some(only), _) => price_text(language, only),
        _ => price_text(language, price),
    }
}

fn picture(product: &Value) -> String {
    filled(product, "imageUrl").map(|url| format!("<img src=\"{}\" alt=\"{}\" loading=\"lazy\">", esc(url), esc(text(product, "name")))).unwrap_or_default()
}

fn pictures(product: &Value) -> Vec<&str> {
    let more = product.get("moreImageUrls").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str);
    let mut all: Vec<&str> = filled(product, "imageUrl").into_iter().chain(more).collect();
    for own in variants_of(product).iter().filter_map(|v| filled(v, "imageUrl")) {
        if !all.contains(&own) {
            all.push(own);
        }
    }
    all
}

fn card(language: &str, product: &Value) -> String {
    let price = prices_of(product).first().map(|p| format!(" <span class=\"ps-price\">{}</span>", esc(&least_price(language, p, product)))).unwrap_or_default();
    format!(
        "<li class=\"ps-product\"><a href=\"{}\">{}<strong>{}</strong></a>{price}{}{}</li>",
        esc(&product_path(product)),
        picture(product),
        esc(text(product, "name")),
        card_rating(language, product),
        if in_stock(product) { String::new() } else { format!(" <em>{}</em>", say(language, "server.store.soldOut")) }
    )
}

const STORE_CSS: &str = concat!(
    "<style>.ps-products{list-style:none;padding:0;margin:0;display:grid;grid-template-columns:repeat(auto-fill,minmax(min(46%,220px),1fr));gap:32px 20px}.ps-product{display:flex;flex-direction:column;gap:4px}.ps-product a{color:inherit;text-decoration:none}.ps-product a:hover strong{text-decoration:underline}",
    ".ps-product img{display:block;width:100%;aspect-ratio:4/5;object-fit:cover;border-radius:8px;margin-bottom:12px}.ps-products .ps-price{margin:0}.ps-product em{font-style:normal;opacity:.7}",
    ".ps-find{display:flex;gap:8px;margin:0 0 16px;max-width:480px}.ps-collections{display:flex;flex-wrap:wrap;gap:4px 20px;margin:0 0 24px}.ps-collections a{color:inherit;text-underline-offset:4px}.ps-collections a[aria-current]{font-weight:600;text-decoration:none}",
    ".ps-find input,.ps-count-in{font:inherit;color:inherit;background:var(--colour-background,#fff);border:1px solid color-mix(in srgb,currentColor 35%,transparent);border-radius:min(var(--radius-button,6px),14px);padding:10px 12px;min-width:0}.ps-find input{flex:1}",
    ".ps-find .ps-button,.ps-buy .ps-button,.ps-cart .ps-button{border:0;cursor:pointer;font:inherit;font-weight:bold}</style>"
);

const ITEM_CSS: &str = concat!(
    "<style>.ps-shop{padding-top:24px}.ps-back{margin:0 0 20px;font-size:.95em}.ps-back a{color:inherit;opacity:.75;text-underline-offset:4px}",
    ".ps-item{display:grid;gap:28px 56px;align-items:start}@media (min-width:800px){.ps-item{grid-template-columns:minmax(0,1.1fr) minmax(0,1fr)}.ps-item:not(:has(.ps-photos)){grid-template-columns:minmax(0,680px)}}",
    ".ps-photos{min-width:0}.ps-photo{display:flex;overflow-x:auto;scroll-snap-type:x mandatory;scrollbar-width:none;border-radius:10px}.ps-photo::-webkit-scrollbar{display:none}.ps-photo img{display:block;flex:0 0 100%;width:100%;aspect-ratio:4/5;object-fit:cover;scroll-snap-align:start}.ps-photo.ps-none{overflow:hidden;background:color-mix(in srgb,currentColor 6%,transparent)}.ps-none img{visibility:hidden}",
    ".ps-thumbs{display:flex;flex-wrap:wrap;gap:10px;margin-top:12px}.ps-thumbs button{padding:0;border:0;background:none;cursor:pointer;border-radius:8px;outline-offset:2px}.ps-thumbs button[aria-current]{outline:2px solid var(--colour-primary)}.ps-none+.ps-thumbs button{outline:0}.ps-thumbs img{display:block;width:64px;height:80px;object-fit:cover;border-radius:8px}",
    ".ps-about h1{margin:0 0 10px}.ps-about>.ps-price{font-size:1.4em;font-weight:600;margin:0 0 4px}.ps-stock{margin:0;font-weight:600}.ps-stock:empty,.ps-buy-note:empty{display:none}.ps-about>.ps-rating-line{margin:0 0 10px}",
    ".ps-buy{margin:24px 0}.ps-choice{border:0;padding:0;margin:0 0 20px;min-width:0}.ps-choice legend{padding:0;margin:0 0 8px;font-weight:600}.ps-choice legend span{font-weight:400}.ps-values{display:flex;flex-wrap:wrap;gap:8px}.ps-values label{position:relative;cursor:pointer}.ps-values input{position:absolute;inset:0;z-index:1;opacity:0;margin:0;cursor:pointer}",
    ".ps-values span{display:flex;align-items:center;justify-content:center;min-width:48px;min-height:46px;padding:8px 16px;border:1px solid color-mix(in srgb,currentColor 35%,transparent);border-radius:min(var(--radius-button,6px),14px)}.ps-values label:hover span{border-color:currentColor}",
    ".ps-values input:checked+span{border-color:var(--colour-primary);box-shadow:inset 0 0 0 1px var(--colour-primary);font-weight:600}.ps-values input:focus-visible+span{outline:2px solid var(--colour-primary);outline-offset:2px}.ps-values .ps-gone span{opacity:.45;text-decoration:line-through}",
    ".ps-add{display:flex;gap:12px;align-items:stretch}.ps-add label{display:flex}.ps-count-in{width:72px;text-align:center}.ps-add .ps-button{flex:1;min-height:52px}.ps-add .ps-button:disabled{opacity:.5;cursor:default}.ps-buy-note{margin:12px 0 0;font-weight:600}",
    ".ps-words{line-height:1.65}.ps-words p{margin:0 0 1em}.ps-unseen{position:absolute;width:1px;height:1px;overflow:hidden;clip-path:inset(50%)}</style>"
);

const CART_CSS: &str = concat!(
    "<style>.ps-cart{position:fixed;inset:0;inset-inline-start:auto;width:min(420px,100vw);height:100dvh;max-width:none;max-height:none;margin:0;padding:0;border:0;background:var(--colour-background,#fff);color:var(--colour-text,#111);box-shadow:-24px 0 60px rgba(0,0,0,.18)}.ps-cart::backdrop{background:rgba(0,0,0,.35)}",
    ".ps-cart-in{display:flex;flex-direction:column;height:100%}.ps-cart-head{display:flex;align-items:center;justify-content:space-between;padding:16px 20px}.ps-cart-head h2{margin:0;font-size:1.35rem}.ps-cart button:not(.ps-button){font:inherit;color:inherit;background:none;border:0;cursor:pointer}.ps-cart-head button{width:44px;height:44px;font-size:1.6rem!important;line-height:1}",
    ".ps-cart ul{list-style:none;margin:0;padding:0 20px;flex:1;overflow-y:auto}.ps-cart li{display:grid;grid-template-columns:72px 1fr auto;gap:4px 14px;padding:16px 0;border-top:1px solid color-mix(in srgb,currentColor 12%,transparent)}.ps-cart li img,.ps-cart li>i{width:72px;height:90px;object-fit:cover;border-radius:8px;background:color-mix(in srgb,currentColor 6%,transparent)}",
    ".ps-cart-what{display:flex;flex-direction:column;gap:2px}.ps-cart-what small{opacity:.7;font-size:.9em}.ps-cart-many{display:flex;align-items:center;margin-top:auto}.ps-cart-many button{width:40px;height:40px;border:1px solid color-mix(in srgb,currentColor 25%,transparent)!important;border-radius:8px}.ps-cart-many output{min-width:36px;text-align:center}.ps-cart-many button:last-child{width:auto;margin-inline-start:10px;border:0!important;text-decoration:underline;text-underline-offset:3px;font-size:.9em}",
    ".ps-cart-foot{padding:16px 20px calc(20px + env(safe-area-inset-bottom));border-top:1px solid color-mix(in srgb,currentColor 12%,transparent)}.ps-cart-foot p{margin:0 0 6px}.ps-cart-sum{display:flex;justify-content:space-between;font-weight:600;font-size:1.1em}.ps-cart-foot small{display:block;opacity:.7;margin-bottom:14px}.ps-cart-foot .ps-button{width:100%;min-height:52px;border:0;cursor:pointer;font:inherit;font-weight:bold}.ps-cart-none{padding:8px 20px;flex:1}",
    ".ps-cart-float{position:fixed;inset-inline-end:16px;bottom:16px;z-index:30;border:0;cursor:pointer;font:inherit;font-weight:bold;box-shadow:0 8px 24px rgba(0,0,0,.2)}.ps-cart [hidden],.ps-cart-float[hidden]{display:none}</style>"
);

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

fn product_grid(language: &str, products: &[Value], limit: usize) -> String {
    let rated = products.iter().any(|p| p.get("reviews").is_some_and(|r| count_of(&r["count"]) > 0));
    let cards: String = products.iter().take(limit).map(|product| card(language, product)).collect();
    format!("{STORE_CSS}{}<ul class=\"ps-products\">{cards}</ul>", if rated { REVIEW_CSS } else { "" })
}

const SEARCHED_ABOVE: usize = 8;

fn collections_of(product: &Value) -> impl Iterator<Item = &str> {
    product.get("collections").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str)
}

fn found_grid(language: &str, products: &[Value], limit: usize, asked: &impl Fn(&str) -> Option<String>) -> String {
    let words = asked("q").map(|q| js::to_lower(js::trim(&q))).filter(|q| !q.is_empty());
    let mut names: Vec<&str> = Vec::new();
    for name in products.iter().flat_map(collections_of) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let collection = asked("collection").filter(|c| names.contains(&c.as_str()));
    let search = if products.len() > SEARCHED_ABOVE || words.is_some() {
        format!(
            "<form class=\"ps-find\" role=\"search\"><input type=\"search\" name=\"q\" maxlength=\"100\" value=\"{}\" placeholder=\"{label}\" aria-label=\"{label}\"><button class=\"ps-button\">{}</button></form>",
            esc(&asked("q").unwrap_or_default()),
            say(language, "server.store.search"),
            label = say(language, "server.store.searchProducts")
        )
    } else {
        String::new()
    };
    let link = |name: Option<&str>| {
        let to = name.map(|n| format!("collection={}", form_urlencoded::byte_serialize(n.as_bytes()).collect::<String>())).unwrap_or_default();
        let here = if collection.as_deref() == name && words.is_none() { " aria-current=\"true\"" } else { "" };
        format!("<a href=\"?{to}\"{here}>{}</a>", name.map_or_else(|| say(language, "server.store.all"), esc))
    };
    let nav = if names.is_empty() { String::new() } else { format!("<nav class=\"ps-collections\" aria-label=\"{}\">{}{}</nav>", say(language, "server.store.collections"), link(None), names.iter().map(|n| link(Some(n))).collect::<String>()) };
    if words.is_none() && collection.is_none() {
        return format!("{search}{nav}{}", product_grid(language, products, limit));
    }
    let fits = |p: &&Value| {
        collection.as_deref().is_none_or(|c| collections_of(p).any(|n| n == c))
            && words.as_deref().is_none_or(|w| [text(p, "name"), text(p, "description")].into_iter().chain(collections_of(p)).any(|t| js::to_lower(t).contains(w)))
    };
    let found: Vec<Value> = products.iter().filter(fits).cloned().collect();
    format!("{search}{nav}{}{}", product_grid(language, &found, found.len()), if found.is_empty() { format!("<p>{}</p>", say(language, "server.store.noneFound")) } else { String::new() })
}

fn day(language: &str, at: &str, zone: &str) -> String {
    match madops_base::js::date_parse(at).and_then(|ms| Utc.timestamp_millis_opt(ms + offset_at(ms, zone)).single()) {
        Some(when) if language != "en" => long_date(language, when.timestamp_millis()),
        Some(when) => when.format("%B %-d, %Y").to_string(),
        None => at.chars().take(10).collect(),
    }
}

static PARAGRAPH_BREAK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n{2,}").unwrap_or_else(|_| unreachable!()));

fn paragraphs(text: &str) -> String {
    PARAGRAPH_BREAK.split(text).map(js::trim).filter(|p| !p.is_empty()).map(|p| format!("<p>{}</p>", esc(p).replace('\n', "<br>"))).collect()
}

fn review_section(language: &str, product: &Value, reviews: Option<&Value>, asked: &Asked, zone: &str) -> String {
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
        .map(|u| format!("<a class=\"ps-button\" href=\"{}\" rel=\"nofollow\">{}</a>", esc(u), say(language, "server.reviews.write")))
        .unwrap_or_default();
    let head = format!("<h2 id=\"ps-reviews-title\">{}</h2>", say(language, "server.reviews.reviews"));
    let count = count_of(&summary["count"]);
    let Some(average) = summary["average"].as_f64().filter(|_| count != 0) else {
        return format!("<section id=\"reviews\" class=\"ps-reviews\" aria-labelledby=\"ps-reviews-title\">{head}<p>{}</p>{write}</section>", say(language, "server.reviews.none"));
    };
    let bars: String = [5_u64, 4, 3, 2, 1]
        .iter()
        .map(|n| {
            let c = summary["stars"].get(n.to_string()).map_or(0, count_of);
            let width = if count == 0 { 0 } else { js_round(c as f64 / count as f64 * 100.0) as i64 };
            format!(
                "<li><span>{}</span><span class=\"ps-bar\" role=\"img\" aria-label=\"{}\"><span style=\"width:{width}%\"></span></span><span>{c}</span></li>",
                esc(&counted(language, "server.store.stars", *n, &[])),
                esc(&said(language, "server.store.starCount", &[("reviews", &reviews_said(language, c)), ("stars", &counted(language, "server.store.stars", *n, &[]))]))
            )
        })
        .collect();
    let order: String = ORDERS
        .iter()
        .map(|(o, key)| (o, say(language, key)))
        .map(|(o, words)| if *o == asked.order { format!("<a aria-current=\"true\">{words}</a>") } else { format!("<a href=\"?reviews={o}#reviews\" rel=\"nofollow\">{words}</a>") })
        .collect();
    let items: String = reviews
        .and_then(|r| r.get("reviews"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|r| {
            let author = text(r, "author");
            let mut meta: Vec<String> = vec![if author.is_empty() { say(language, "server.store.aCustomer") } else { esc(author) }];
            if r.get("verified") == Some(&Value::Bool(true)) {
                meta.push(format!("<span class=\"ps-verified\">{}</span>", say(language, "server.store.verified")));
            }
            meta.push(esc(&day(language, text(r, "submittedAt"), zone)));
            let meta: Vec<String> = meta.into_iter().filter(|m| !m.is_empty()).collect();
            let photo = if r.get("photo") == Some(&Value::Bool(true)) {
                format!(
                    "<img src=\"/products/{}/review-photos/{}\" alt=\"{}\" loading=\"lazy\">",
                    esc(text(product, "id")),
                    esc(text(r, "id")),
                    if author.is_empty() { say(language, "server.store.pictureFromCustomer") } else { esc(&said(language, "server.store.pictureFrom", &[("name", author)])) }
                )
            } else {
                String::new()
            };
            let reply = r
                .get("reply")
                .filter(|x| x.is_object())
                .map(|x| format!("<div class=\"ps-review-reply\"><strong>{}</strong>{}</div>", say(language, "server.store.reply"), paragraphs(text(x, "body"))))
                .unwrap_or_default();
            let rating = r["rating"].as_f64().unwrap_or(0.0);
            let title = text(r, "title");
            format!(
                "<li class=\"ps-review\">{}{}<p class=\"ps-review-meta\">{}</p>{}{photo}{reply}</li>",
                stars(rating, &said(language, "server.store.reviewStars", &[("rating", &number_said(language, &crate::serve::text_of(&r["rating"])))])),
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
        .map(|c| format!("<p><a href=\"?reviews={}&amp;after={}#reviews\" rel=\"nofollow\">{}</a></p>", asked.order, esc(c), say(language, "server.store.moreReviews")))
        .unwrap_or_default();
    format!(
        "<section id=\"reviews\" class=\"ps-reviews\" aria-labelledby=\"ps-reviews-title\">{head}<div class=\"ps-reviews-summary\">{}<span><strong>{}</strong> {}</span><span>{}</span></div><ol class=\"ps-star-bars\">{bars}</ol><div class=\"ps-reviews-tools\"><nav class=\"ps-reviews-order\" aria-label=\"{}\">{order}</nav>{write}</div><ul class=\"ps-review-list\">{items}</ul>{more}</section>",
        stars(average, &said(language, "server.store.reviewStars", &[("rating", &oneplace(language, average))])),
        oneplace(language, average),
        say(language, "server.store.outOf"),
        esc(&reviews_said(language, count)),
        say(language, "server.store.sortReviews")
    )
}

static PRODUCTS_MARK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<!--ps-products:(\d+)-->").unwrap_or_else(|_| unreachable!()));

static PAGE_LANG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)<html[^>]*\slang="([^"]*)""#).unwrap_or_else(|_| unreachable!()));

pub fn store_language(html: Option<&str>, business: &'static str) -> &'static str {
    match language_of(html.and_then(|h| PAGE_LANG.captures(h)).and_then(|c| c.get(1)).map(|m| m.as_str())) {
        "en" => business,
        language => language,
    }
}

pub fn shows_products(html: &str, home: bool) -> bool {
    home || PRODUCTS_MARK.is_match(html)
}

pub fn fill_products(html: &str, products: &[Value], home: bool, business: &'static str, asked: impl Fn(&str) -> Option<String>) -> String {
    let language = store_language(Some(html), business);
    let marked = |grid: String| if store_language(Some(html), "en") == language { grid } else { format!("<div lang=\"{language}\">{grid}</div>") };
    let mut placed = false;
    let filled = PRODUCTS_MARK
        .replace_all(html, |caps: &regex::Captures<'_>| {
            let limit = caps.get(1).map_or(0, |m| m.as_str().parse::<usize>().unwrap_or(0));
            marked(if std::mem::replace(&mut placed, true) { product_grid(language, products, limit) } else { found_grid(language, products, limit, &asked) })
        })
        .into_owned();
    if placed || !home {
        return filled;
    }
    let grid = marked(found_grid(language, products, 100, &asked));
    if filled.contains("</main>") { filled.replacen("</main>", &format!("{grid}</main>"), 1) } else { filled.replacen("</body>", &format!("{grid}</body>"), 1) }
}

fn product_data(product: &Value, url: &str, reviews: Option<&Value>, zone: &str) -> String {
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
    if let Some(url) = filled(product, "imageUrl") {
        data.insert("image".into(), json!(url));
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
                one.insert("datePublished".into(), json!(madops_base::js::date_parse(text(r, "submittedAt")).map(|at| date_of(at, zone).into_string())));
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

static SITE_META: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"<meta name="ps-site" content="([^"]*)" data-src="([^"]*)consent\.js">"#).unwrap_or_else(|_| unreachable!()));

pub fn with_cart(html: &str, business: &'static str) -> String {
    let Some(site) = SITE_META.captures(html) else { return html.to_owned() };
    let language = store_language(Some(html), business);
    let words = by_english(language, "store");
    let words = if words.is_empty() { String::new() } else { format!(" data-language=\"{language}\" data-words=\"{}\"", esc(&stringify(&Value::Object(words)))) };
    html.replacen("</body>", &format!("{CART_CSS}<script async src=\"{}store.js\" data-site-key=\"{}\"{words}></script></body>", &site[2], &site[1]), 1)
}

fn values(legend: &str, name: &str, data: &str, values: &[(String, String)]) -> String {
    let only = if values.len() == 1 { " checked" } else { "" };
    let buttons: String = values.iter().map(|(value, shown)| format!("<label><input type=\"radio\" name=\"{name}\" value=\"{}\"{only}><span>{}</span></label>", esc(value), esc(shown))).collect();
    format!("<fieldset class=\"ps-choice\"{data}><legend>{}</legend><div class=\"ps-values\">{buttons}</div></fieldset>", esc(legend))
}

pub fn priced(language: &str, price: &Value) -> Value {
    json!({ "text": price_text(language, price), "micros": price["amount"]["amountMicros"], "currency": price["amount"]["currency"], "repeats": !price["recurring"].is_null() })
}

fn choices(language: &str, product: &Value, prices: &[Value]) -> String {
    let options: String = product
        .get("options")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(i, o)| {
            let name = text(o, "option");
            let all: Vec<(String, String)> = o["values"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|v| (v.to_owned(), v.to_owned())).collect();
            values(name, &format!("ps-option-{i}"), &format!(" data-option=\"{}\"", esc(name)), &all)
        })
        .collect();
    let ways = if prices.len() > 1 {
        let all: Vec<(String, String)> = prices.iter().map(|p| (text(p, "id").to_owned(), least_price(language, p, product))).collect();
        values(&said(language, "server.store.price", &[]), "ps-price", " data-prices", &all)
    } else {
        String::new()
    };
    let variants: Vec<Value> = variants_of(product)
        .iter()
        .map(|v| {
            let shown: Map<String, Value> = prices.iter().map(|p| (text(p, "id").to_owned(), priced(language, &variant_price(p, v)))).collect();
            json!({ "id": v["id"], "options": v["options"], "inStock": v["inStock"], "stock": stock_said(language, &v["stock"]), "prices": shown, "image": v["imageUrl"] })
        })
        .collect();
    let sold: Map<String, Value> = prices.iter().map(|p| (text(p, "id").to_owned(), priced(language, p))).collect();
    let about = json!({ "id": product["id"], "name": product["name"], "image": product["imageUrl"], "prices": sold, "variants": variants });
    format!(
        "<div class=\"ps-buy\" data-product=\"{}\">{options}{ways}<div class=\"ps-add\"><label><span class=\"ps-unseen\">{}</span><input class=\"ps-count-in\" type=\"number\" min=\"1\" step=\"1\" value=\"1\" inputmode=\"numeric\"></label><button type=\"button\" class=\"ps-button\">{}</button></div><p class=\"ps-buy-note\" role=\"status\"></p></div>",
        esc(&stringify(&about)),
        say(language, "server.store.quantity"),
        say(language, "server.store.addToCart")
    )
}

fn gallery(language: &str, product: &Value) -> String {
    let all = pictures(product);
    if all.is_empty() {
        return String::new();
    }
    let name = esc(text(product, "name"));
    let photos: String = all.iter().enumerate().map(|(i, url)| format!("<img src=\"{}\" alt=\"{name}\"{}>", esc(url), if i == 0 { "" } else { " loading=\"lazy\"" })).collect();
    let thumbs: String = all
        .iter()
        .enumerate()
        .map(|(i, url)| format!("<button type=\"button\" aria-label=\"{}\"{}><img src=\"{}\" alt=\"\" loading=\"lazy\"></button>", esc(&said(language, "server.store.photo", &[("number", &(i + 1).to_string())])), if i == 0 { " aria-current=\"true\"" } else { "" }, esc(url)))
        .collect();
    format!("<div class=\"ps-photos\"><div class=\"ps-photo\">{photos}</div>{}</div>", if all.len() > 1 { format!("<div class=\"ps-thumbs\">{thumbs}</div>") } else { String::new() })
}

static SITE_HEADER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?s)<header[^>]*\bps-b-header\b.*?</header>"#).unwrap_or_else(|_| unreachable!()));
static SITE_FOOTER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?s)<footer[^>]*\bps-b-footer\b.*?</footer>"#).unwrap_or_else(|_| unreachable!()));
static PICKED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#" data-ps-(?:path|field)="[^"]*""#).unwrap_or_else(|_| unreachable!()));

fn part_of_home(home_html: Option<&str>, part: &Regex) -> String {
    let found = home_html.and_then(|h| part.find(h)).map_or("", |m| m.as_str());
    PICKED.replace_all(found, "").replace("href=\"#", "href=\"/#")
}

fn stock_said(language: &str, stock: &Value) -> String {
    match (text(stock, "key"), stock["left"].as_f64()) {
        ("", _) => String::new(),
        (key, Some(left)) => counted(language, key, left as u64, &[]),
        (key, None) => said(language, key, &[]),
    }
}

fn stock_line(language: &str, product: &Value) -> String {
    if !in_stock(product) {
        return say(language, "server.store.soldOut");
    }
    let stocks: Vec<&Value> = variants_of(product).iter().map(|v| &v["stock"]).collect();
    match stocks.as_slice() {
        [only] => esc(&stock_said(language, only)),
        all if all.iter().any(|stock| text(stock, "key") == IN_STOCK) => say(language, IN_STOCK),
        _ => String::new(),
    }
}

pub fn product_page(language: &str, product: &Value, home_html: Option<&str>, url: &str, reviews: Option<&Value>, asked: &Asked, zone: &str) -> String {
    let head = home_html.and_then(|h| HEAD.captures(h)).and_then(|c| c.get(1)).map(|m| m.as_str().to_owned());
    let styles: String = head.as_deref().map(|h| STYLE.find_iter(h).map(|m| m.as_str().to_owned()).collect()).unwrap_or_default();
    let site = head.as_deref().and_then(|h| SITE_META.find(h)).map(|m| format!("{}<script>{CONSENT_LOADER}</script><script>{PERSON_LOADER}</script>", m.as_str())).unwrap_or_default();
    let sold = prices_of(product);
    let price = sold.first().map(|p| least_price(language, p, product)).unwrap_or_default();
    let description_text = product.get("description").and_then(Value::as_str).filter(|d| !d.is_empty());
    let description = filled(&product["seo"], "description")
        .or(description_text)
        .map(|d| {
            let short = esc(&js::slice(d, 0, Some(300)));
            format!("<meta name=\"description\" content=\"{short}\"><meta property=\"og:description\" content=\"{short}\">")
        })
        .unwrap_or_default();
    let name = text(product, "name");
    let title = filled(&product["seo"], "title").unwrap_or(name);
    let image = filled(product, "imageUrl").map(|url| format!("<meta property=\"og:image\" content=\"{}\">", esc(url))).unwrap_or_default();
    let meta = format!("<meta property=\"og:type\" content=\"product\"><meta property=\"og:title\" content=\"{}\">{description}{image}{}", esc(title), product_data(product, url, reviews, zone));
    let section = review_section(language, product, reviews, asked, zone);
    let rating = card_rating(language, product);
    format!(
        "<!doctype html><html {}><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>{}</title>{meta}{styles}{STORE_CSS}{ITEM_CSS}{}{site}</head><body>{}<main class=\"ps-section ps-shop\"><div class=\"ps-container\"><p class=\"ps-back\"><a href=\"/\">{}</a></p><div class=\"ps-item\">{}<div class=\"ps-about\"><h1>{}</h1>{}<p class=\"ps-price\">{}</p><p class=\"ps-stock\">{}</p>{}<div class=\"ps-words\">{}</div></div></div>{section}</div></main>{}</body></html>",
        html_language(language),
        esc(title),
        if !section.is_empty() || !rating.is_empty() { REVIEW_CSS } else { "" },
        part_of_home(home_html, &SITE_HEADER),
        say(language, "server.store.back"),
        gallery(language, product),
        esc(name),
        if rating.is_empty() { String::new() } else { format!("<p class=\"ps-rating-line\">{} <a class=\"ps-reviews-link\" href=\"#reviews\">{}</a></p>", js::trim(&rating), say(language, "server.store.readReviews")) },
        esc(&price),
        stock_line(language, product),
        if in_stock(product) { choices(language, product, &sold) } else { String::new() },
        description_text.map(paragraphs).unwrap_or_default(),
        part_of_home(home_html, &SITE_FOOTER)
    )
}
