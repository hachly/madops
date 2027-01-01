// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use axum::http::Method;
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use madops_base::Platform;
use madops_base::context::{CallResult, Ctx};
use madops_base::db::{Param, Row};
use madops_base::error::Error;
use madops_base::front::{Answer, Incoming};
use madops_base::identity::APP_HOST_ORDER;
use madops_base::indexmap::IndexMap;
use madops_base::js::encode_uri_component;
use madops_base::json::{js_number, stringify};
use madops_base::kit::Turnstile;
use madops_base::params;
use madops_base::runtime::CallOptions;
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use madops_base::tool::Surface;
use madops_base::record::{Place, db_of, place_of, rows};
use madops_base::shared::form_fields::{FieldPayment, FormField};
use madops_base::shared::html::{figures_kept, html_language};
use madops_base::shared::js;
use madops_base::shared::number_format_of;
use madops_base::shared::postal_address::countries;
use madops_base::shared::words::{by_english, money_said, right_to_left, words, words_in};
use regex::Regex;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::business_name::form_name;
use crate::deps::Deps;
use crate::form_assets::{FORM_CSS, FORM_SCRIPT, FORM_WIDGET};
use crate::format::{TOKEN_NAME, styles_file_schema, token_value_problem};
use crate::forms::definition::{field_values, fields_of, slides_of};
use crate::gone::{Gone, gone_page};
use crate::jsjson::js_parse;
use crate::serve::{Headers, headers_of, respond, with};
use crate::store_serve::price_text;
use crate::tools::forms::{FORM_PRICES, sold_prices};
use crate::visitors::site::page_language;
pub(crate) use crate::html::escaped as esc;

fn json_attr(value: &Value) -> String {
    esc(&stringify(value))
}

fn person_field(map_to: &str) -> Option<&'static str> {
    match map_to {
        "contact.firstName" => Some("firstName"),
        "contact.lastName" => Some("lastName"),
        "contact.email" => Some("email"),
        "contact.phone" => Some("phone"),
        _ => None,
    }
}

const MOST_TILES: usize = 12;
const LETTERS: &str = "ABCDEFGHIJKL";

const ADDRESS_PARTS: [(&str, &str, &str); 5] = [("lines", "server.form.street", "street-address"), ("city", "server.form.city", "address-level2"), ("region", "server.form.region", "address-level1"), ("postalCode", "server.form.postcode", "postal-code"), ("country", "server.form.country", "country")];

pub type Prefill = IndexMap<String, String>;

fn letter(i: usize) -> &'static str {
    LETTERS.get(i..i + 1).unwrap_or("")
}

struct Field<'a> {
    field: &'a FormField,
    raw: &'a Value,
}

struct Spoken<'a> {
    language: &'a str,
    country: Option<&'a str>,
    prices: &'a [Value],
}

fn sold_html(label: &str, sold: &[(&str, String)]) -> String {
    let said: Vec<String> = sold
        .iter()
        .map(|(name, price)| [*name, price.as_str()].into_iter().filter(|part| !part.is_empty() && !label.contains(part)).collect::<Vec<_>>().join(" · "))
        .filter(|line| !line.is_empty())
        .collect();
    if said.is_empty() { String::new() } else { format!("<p class=\"ps-help\">{}</p>", said.iter().map(|line| esc(line)).collect::<Vec<_>>().join("<br>")) }
}

fn prices_in(definition: &Value) -> Vec<String> {
    let payments = fields_of(definition).into_iter().filter(|f| f.kind == "payment").filter_map(|f| f.payment);
    payments.flat_map(|p| p.price_ids.into_iter().flatten().chain(p.extra.map(|e| e.price_id))).collect()
}

fn field_html(spoken: &Spoken<'_>, f: &Field<'_>, prefill: &Prefill, block_src: &dyn Fn(&str) -> String, labels_hidden: bool) -> String {
    let Spoken { language, country, prices } = *spoken;
    let field = f.field;
    let id = format!("f-{}", esc(&field.key));
    let hint = if labels_hidden { format!(" placeholder=\"{}\"", esc(&field.label)) } else { String::new() };
    let key = esc(&field.key);
    let required_field = field.required == Some(true) && !matches!(field.kind.as_str(), "calculated" | "content");
    let star = if required_field { "<span class=\"ps-req\" aria-hidden=\"true\"> *</span>" } else { "" };
    let label = format!("<label class=\"ps-label\" for=\"{id}\">{}{star}</label>", esc(&field.label));
    let required = if required_field { " required" } else { "" };
    let show_when = f.raw.get("showWhen").filter(|v| !v.is_null());
    let boxed = |inner: &str, extra: &str, tag: &str| {
        format!(
            "<{tag} class=\"ps-field{extra}\" data-key=\"{key}\"{}{}>{inner}</{tag}>",
            if required_field && field.kind != "consent" { " data-required=\"1\"" } else { "" },
            show_when.map(|c| format!(" data-show-when=\"{}\"", json_attr(c))).unwrap_or_default()
        )
    };
    match field.kind.as_str() {
        "content" => {
            if !js::trim(field.html.as_deref().unwrap_or("")).is_empty() {
                return boxed(
                    &format!(
                        "<iframe class=\"ps-block-frame\" src=\"{}\" title=\"{}\" sandbox=\"allow-scripts allow-popups allow-popups-to-escape-sandbox\" loading=\"lazy\" referrerpolicy=\"no-referrer\"></iframe>",
                        esc(&block_src(&field.key)),
                        esc(&field.label)
                    ),
                    " ps-content",
                    "div",
                );
            }
            boxed(&format!("<p class=\"ps-text\">{}</p>", esc(field.text.as_deref().unwrap_or("")).replace('\n', "<br>")), " ps-content", "div")
        }
        "choice" => {
            let options = field.options.clone().unwrap_or_default();
            if options.len() > MOST_TILES {
                let list: String = options.iter().map(|o| format!("<option value=\"{}\">{}</option>", esc(o), esc(o))).collect();
                return boxed(&format!("{label}<select class=\"ps-input\" id=\"{id}\" name=\"{key}\"{required}><option value=\"\"></option>{list}</select>"), "", "div");
            }
            let tiles: String = options
                .iter()
                .enumerate()
                .map(|(i, o)| {
                    format!(
                        "<label class=\"ps-option\" data-letter=\"{l}\"><input type=\"radio\" name=\"{key}\" value=\"{v}\"><span class=\"ps-letter\" aria-hidden=\"true\">{l}</span><span class=\"ps-option-text\">{v}</span></label>",
                        l = letter(i),
                        v = esc(o)
                    )
                })
                .collect();
            boxed(&format!("<legend class=\"ps-label\">{}{star}</legend><div class=\"ps-options\">{tiles}</div>", esc(&field.label)), " ps-choice", "fieldset")
        }
        "checkbox" | "consent" => {
            if field.kind == "checkbox"
                && let Some(options) = &field.options
            {
                let tiles: String = options
                    .iter()
                    .enumerate()
                    .map(|(i, o)| {
                        format!(
                            "<label class=\"ps-option ps-multi\" data-letter=\"{l}\"><input type=\"checkbox\" name=\"{key}\" value=\"{v}\" data-multi=\"1\"><span class=\"ps-letter\" aria-hidden=\"true\">{l}</span><span class=\"ps-option-text\">{v}</span></label>",
                            l = letter(i),
                            v = esc(o)
                        )
                    })
                    .collect();
                return boxed(&format!("<legend class=\"ps-label\">{}{star}</legend><div class=\"ps-options\">{tiles}</div>", esc(&field.label)), " ps-choice", "fieldset");
            }
            let help = field.consent.as_ref().map(|c| format!("<label class=\"ps-help\" for=\"{id}\">{}</label>", esc(&c.wording))).unwrap_or_default();
            let ticked = if field.consent.as_ref().is_some_and(|c| c.checked_by_default == Some(true)) { " checked" } else { "" };
            boxed(&format!("<div class=\"ps-check\"><input type=\"checkbox\" id=\"{id}\" name=\"{key}\"{ticked}><label for=\"{id}\">{}{star}</label></div>{help}", esc(&field.label)), " ps-tick", "div")
        }
        "hidden" => {
            let from = field.prefill_from.as_deref().unwrap_or(&field.key);
            format!("<input type=\"hidden\" name=\"{key}\" value=\"{}\">", esc(prefill.get(from).map_or("", String::as_str)))
        }
        "payment" => {
            if let Some(donation) = field.payment.as_ref().and_then(|p| p.donation.as_ref()) {
                return boxed(
                    &format!(
                        "{label}<input class=\"ps-input\" type=\"number\" id=\"{id}\" name=\"{key}\" min=\"{}\" step=\"0.01\" inputmode=\"decimal\" data-currency=\"{}\"{required}><p class=\"ps-help\">{}</p>",
                        js_number(donation.minimum.amount_micros as f64 / 1e6),
                        esc(&donation.minimum.currency),
                        esc(&words(language, "server.form.atLeast", &[("amount", &money_said(language, donation.minimum.amount_micros, &donation.minimum.currency))]))
                    ),
                    "",
                    "div",
                );
            }
            let at_price = |id: &String| prices.iter().find(|p| p["id"] == id.as_str()).map(|p| (p["name"].as_str().unwrap_or(""), price_text(language, p)));
            let picks_one = field.payment.as_ref().is_some_and(FieldPayment::picks_one);
            let own: Vec<(&str, String)> = match field.payment.as_ref() {
                Some(FieldPayment { price_ids: Some(ids), .. }) if !ids.is_empty() => ids.iter().filter_map(at_price).collect(),
                Some(FieldPayment { amount: Some(amount), .. }) => vec![("", money_said(language, amount.amount_micros, &amount.currency))],
                _ => Vec::new(),
            };
            let own = sold_html(&field.label, &own);
            let extra = field.payment.as_ref().and_then(|p| p.extra.as_ref().zip(p.price_ids.as_ref())).map_or_else(String::new, |(extra, sold)| {
                format!(
                    "<div class=\"ps-check\"><input type=\"checkbox\" id=\"{id}-extra\" data-extra=\"{key}\" value=\"{}\"><label for=\"{id}-extra\">{}</label></div>{}",
                    esc(&sold.iter().chain([&extra.price_id]).cloned().collect::<Vec<_>>().join(",")),
                    esc(&extra.label),
                    sold_html(&extra.label, &at_price(&extra.price_id).into_iter().collect::<Vec<_>>())
                )
            });
            if picks_one {
                let offered = field.payment.iter().flat_map(|p| p.price_ids.iter().flatten()).filter_map(|id| at_price(id).map(|(name, price)| (id, name, price)));
                let tiles: String = offered
                    .map(|(price_id, name, price)| {
                        format!(
                            "<label class=\"ps-option\"><input type=\"radio\" name=\"{key}\" value=\"{}\" data-price=\"1\"><span class=\"ps-option-text\">{}</span><span class=\"ps-option-price\">{}</span></label>",
                            esc(price_id),
                            esc(name),
                            esc(&price)
                        )
                    })
                    .collect();
                return boxed(&format!("<legend class=\"ps-label\">{}{star}</legend><div class=\"ps-options\">{tiles}</div>{extra}", esc(&field.label)), " ps-choice", "fieldset");
            }
            boxed(&format!("<div class=\"ps-check\"><input type=\"checkbox\" id=\"{id}\" name=\"{key}\"{required}><label for=\"{id}\">{}{star}</label></div>{own}{extra}", esc(&field.label)), " ps-tick", "div")
        }
        "address" => {
            let parts: String = ADDRESS_PARTS
                .iter()
                .filter(|(part, ..)| *part != "region" || country == Some("US"))
                .map(|(part, key, auto)| {
                    let label = esc(&words_in(language, country, key, &[]));
                    if *part != "country" {
                        return format!("<input class=\"ps-input\" name=\"address.{part}\" aria-label=\"{label}\" placeholder=\"{label}\" autocomplete=\"{auto}\">");
                    }
                    let options: String = countries().iter().map(|(code, name)| format!("<option value=\"{code}\"{}>{}</option>", if country == Some(code) { " selected" } else { "" }, esc(name))).collect();
                    format!("<select class=\"ps-input\" name=\"address.{part}\" aria-label=\"{label}\" autocomplete=\"{auto}\"><option value=\"\">{label}</option>{options}</select>")
                })
                .collect();
            boxed(&format!("<legend class=\"ps-label\">{}{star}</legend><div class=\"ps-address\" id=\"{id}\" data-address=\"{key}\">{parts}</div>", esc(&field.label)), "", "fieldset")
        }
        "file" => {
            let ask = if labels_hidden { format!("{}{star}", esc(&field.label)) } else { esc(&words(language, "server.form.addFile", &[])) };
            boxed(
                &format!("{label}<ul class=\"ps-files\" hidden></ul><label class=\"ps-add\"><input type=\"file\" id=\"{id}\" data-files=\"{key}\" accept=\"image/*,application/pdf\" multiple><span>{ask}</span></label>"),
                " ps-file",
                "div",
            )
        }
        "calculated" => boxed(&format!("{label}<output class=\"ps-output\" id=\"{id}\" name=\"{key}\"></output>"), "", "div"),
        kind => {
            let dotted = kind == "number" && number_format_of(country).group == ".";
            let type_ = match kind {
                "email" => "email",
                "phone" => "tel",
                "date" => "date",
                "number" if !dotted => "number",
                _ => "text",
            };
            let map_to = field.map_to.as_ref().and_then(Option::as_deref).unwrap_or("");
            let auto = match (kind, map_to) {
                ("email", _) => " autocomplete=\"email\"",
                ("phone", _) => " autocomplete=\"tel\"",
                (_, "contact.name") => " autocomplete=\"name\"",
                (_, "contact.firstName") => " autocomplete=\"given-name\"",
                (_, "contact.lastName") => " autocomplete=\"family-name\"",
                _ => "",
            };
            if kind == "text" && field.multiline == Some(true) {
                return boxed(&format!("{label}<textarea class=\"ps-input\" id=\"{id}\" name=\"{key}\" rows=\"4\"{hint}{required}></textarea>"), " ps-wide", "div");
            }
            let person = person_field(map_to).map(|p| format!(" data-person=\"{p}\"")).unwrap_or_default();
            let decimal = if type_ == "number" { " inputmode=\"decimal\"" } else { "" };
            let dotted = if dotted { format!(" inputmode=\"decimal\" data-decimal=\"{}\"", esc(&words(language, "server.answer.number", &[("label", &field.label)]))) } else { String::new() };
            boxed(&format!("{label}<input class=\"ps-input\" type=\"{type_}\" id=\"{id}\" name=\"{key}\"{hint}{auto}{decimal}{dotted}{person}{required}>"), "", "div")
        }
    }
}

struct Screen<'a> {
    fields: Vec<Field<'a>>,
    slide: Option<String>,
    jumps: Value,
}

fn screens_of<'a>(definition: &Value, kind: &str, fields: &'a [FormField], raw: &'a [Value]) -> Vec<Screen<'a>> {
    let asked: Vec<Field<'a>> = fields.iter().zip(raw.iter()).filter(|(f, _)| f.kind != "hidden").map(|(field, raw)| Field { field, raw }).collect();
    let layout = definition.get("design").and_then(|d| d.get("layout")).and_then(Value::as_str);
    let slides = slides_of(definition);
    if layout == Some("one-page") || (layout.is_none() && kind == "form" && slides.is_empty()) {
        return vec![Screen { fields: asked, slide: None, jumps: Value::Array(Vec::new()) }];
    }
    if !slides.is_empty() {
        let last = slides.len() as i64 - 1;
        return slides
            .iter()
            .enumerate()
            .map(|(i, slide)| Screen {
                fields: asked.iter().filter(|f| f.field.slide.unwrap_or(0).max(0).min(last) == i as i64).map(|f| Field { field: f.field, raw: f.raw }).collect(),
                slide: slide.get("id").and_then(Value::as_str).map(str::to_owned),
                jumps: slide.get("jumpTo").cloned().unwrap_or(Value::Array(Vec::new())),
            })
            .collect();
    }
    let mut screens: Vec<Vec<Field<'a>>> = Vec::new();
    let mut held: Vec<Field<'a>> = Vec::new();
    for f in asked {
        let content = f.field.kind == "content";
        held.push(f);
        if !content {
            screens.push(std::mem::take(&mut held));
        }
    }
    if !held.is_empty() {
        match screens.last_mut() {
            Some(last) => last.extend(held),
            None => screens.push(held),
        }
    }
    screens.into_iter().map(|fields| Screen { fields, slide: None, jumps: Value::Array(Vec::new()) }).collect()
}

fn form_body(spoken: &Spoken<'_>, definition: &Value, kind: &str, prefill: &Prefill, scripted: bool, block_src: &dyn Fn(&str) -> String) -> String {
    let language = spoken.language;
    let fields = fields_of(definition);
    let raw = field_values(definition);
    let screens: Vec<Screen<'_>> = screens_of(definition, kind, &fields, raw).into_iter().filter(|s| !s.fields.is_empty()).collect();
    let paged = scripted && screens.len() > 1;
    let hidden: String = fields.iter().zip(raw.iter()).filter(|(f, _)| f.kind == "hidden").map(|(field, raw)| field_html(spoken, &Field { field, raw }, prefill, block_src, false)).collect();
    let labels_hidden = definition.get("design").and_then(|d| d.get("labels")).and_then(Value::as_str) == Some("hidden");
    let shown: String = screens
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let jumps = s.jumps.as_array().is_some_and(|j| !j.is_empty());
            format!(
                "<div class=\"ps-screen\"{}{}{}>{}</div>",
                s.slide.as_ref().map(|id| format!(" data-slide=\"{}\"", esc(id))).unwrap_or_default(),
                if jumps { format!(" data-jumps=\"{}\"", json_attr(&s.jumps)) } else { String::new() },
                if paged && i > 0 { " hidden" } else { "" },
                s.fields.iter().map(|f| field_html(spoken, f, prefill, block_src, labels_hidden)).collect::<String>()
            )
        })
        .collect();
    let submit = definition.get("submitText").and_then(Value::as_str).filter(|t| *t != "Send").map_or_else(|| words(language, "server.form.send", &[]), str::to_owned);
    let back = esc(&words(language, "server.form.back", &[]));
    format!("{hidden}{shown}<div class=\"ps-actions\"><button type=\"button\" class=\"ps-back\" hidden>{back}</button><button type=\"submit\">{}</button></div>", esc(&submit))
}

const FORM_TYPES: [&str; 3] = ["form", "survey", "quiz"];

pub fn tokens_of(text: Option<&str>) -> Map<String, Value> {
    let Some(text) = text else { return Map::new() };
    let Ok(parsed) = js_parse(text) else { return Map::new() };
    match styles_file_schema().parse(&parsed) {
        Ok(value) => value.get("tokens").and_then(Value::as_object).cloned().unwrap_or_default(),
        Err(_) => Map::new(),
    }
}

pub(crate) fn token_vars(tokens: &Map<String, Value>) -> String {
    let vars: Vec<String> = tokens
        .iter()
        .filter_map(|(name, value)| {
            let value = value.as_str()?;
            (TOKEN_NAME.is_match(name) && token_value_problem(name, value).is_none()).then(|| format!("--{}:{}", name.replace('.', "-"), value.chars().filter(|c| !matches!(c, '<' | '>' | '{' | '}' | ';' | '\\')).collect::<String>()))
        })
        .collect();
    format!(":root{{{}}}", vars.join(";"))
}

const BLOCK_SCRIPT: &str = "(function(){var last=0;function tell(){var n=Math.ceil(document.documentElement.getBoundingClientRect().height);if(n!==last){last=n;parent.postMessage({type:'ps-height',height:n},'*')}}tell();addEventListener('load',tell);if(window.ResizeObserver)new ResizeObserver(tell).observe(document.documentElement)})();";

const BLOCK_POLICY: &str = "sandbox allow-scripts allow-popups allow-popups-to-escape-sandbox; default-src 'none'; script-src 'unsafe-inline' https:; style-src 'unsafe-inline' https:; img-src https: data: blob:; media-src https: data: blob:; font-src https: data:; connect-src https:; frame-src https:; base-uri 'none'; form-action 'none'";

pub fn block_html_of(definition: &Value) -> String {
    fields_of(definition).iter().filter(|f| f.kind == "content" && !js::trim(f.html.as_deref().unwrap_or("")).is_empty()).map(|f| f.html.clone().unwrap_or_default()).collect::<Vec<_>>().join("\n")
}

const PREVIEW_WINDOW_S: i64 = 600;

fn preview_mac(key: &[u8], id: &str, until: i64) -> String {
    let Ok(mut mac) = <Hmac<Sha256> as KeyInit>::new_from_slice(key) else { return String::new() };
    mac.update(format!("sites.form-preview:{id}:{until}").as_bytes());
    let text = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
    text[..32].to_owned()
}

static PREVIEWED_FORM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([0-9a-f-]{36})\?site=[a-z0-9]*&amp;ps-editing=1").unwrap_or_else(|_| unreachable!()));

pub fn with_draft_forms(key: &[u8], html: &str, until: i64) -> String {
    PREVIEWED_FORM.replace_all(html, |found: &regex::Captures<'_>| format!("{}&amp;preview={until}.{}", &found[0], preview_mac(key, &found[1], until))).into_owned()
}

pub async fn canvas_forms(ctx: &Ctx, styles: Option<&str>, ids: &[String]) -> Result<Map<String, Value>, Error> {
    if ids.is_empty() {
        return Ok(Map::new());
    }
    let place = place_of(&ctx.tenant)?;
    let found = rows(
        db_of(ctx)?,
        "SELECT f.id, f.name, f.kind, f.draft AS definition, (SELECT c.country FROM public.client_settings c WHERE c.sub_account_id = f.sub_account_id AND c.account_id = f.account_id) AS country
           FROM sites_forms f JOIN sites_projects p ON p.sub_account_id = f.sub_account_id AND p.account_id = f.account_id AND p.id = f.project_id
          WHERE f.sub_account_id = $1 AND f.account_id = $2 AND f.id::text = ANY ($3::text[]) AND p.deleted_at IS NULL",
        params![&place.sub_account_id, &place.account_id, ids.to_vec()],
    )
    .await?;
    let prefill = Prefill::new();
    let mut pages = Map::new();
    for form in &found {
        let (id, name, kind, definition) = (form.string("id"), form.string("name"), form.string("kind"), form.value("definition"));
        let prices = sold_prices(ctx, &prices_in(&definition)).await?;
        let html = form_page(&FormPage {
            id: &id,
            name: &name,
            business: None,
            language: "en",
            kind: &kind,
            definition: Some(&definition),
            open: true,
            tokens: tokens_of(styles),
            country: form.str("country").as_deref(),
            api: None,
            framed: true,
            bare: true,
            preview: true,
            editing: true,
            turnstile: false,
            paid: false,
            prefill: &prefill,
            prices: &prices,
            blocks: &|_| String::new(),
        });
        pages.insert(id, Value::String(html));
    }
    Ok(pages)
}

pub fn form_preview_url(deps: &Deps, id: &str) -> Result<String, Error> {
    let until = (deps.now().div_euclid(1000).div_euclid(PREVIEW_WINDOW_S) + 3) * PREVIEW_WINDOW_S;
    Ok(format!("{}{id}?preview={until}.{}", deps.form_base, preview_mac(&deps.preview_key()?, id, until)))
}

fn preview_holds(key: &[u8], id: &str, token: Option<&str>, now: i64) -> bool {
    let Some(token) = token else { return false };
    let mut parts = token.split('.');
    let at = parts.next().unwrap_or("");
    let mac = parts.next().unwrap_or("");
    let until = js::number(at);
    if !(until.is_finite() && until.fract() == 0.0 && until.abs() <= 9_007_199_254_740_991.0) || until * 1000.0 < now as f64 {
        return false;
    }
    let want = preview_mac(key, id, until as i64);
    want.len() == mac.len() && want.bytes().zip(mac.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
}

fn design_css(design: Option<&Value>, framed: bool) -> String {
    let Some(design) = design else { return String::new() };
    let text = |key: &str| design.get(key).and_then(Value::as_str);
    let fonts: String = design
        .get("fonts")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .map(|f| {
            let get = |k: &str| f.get(k).and_then(Value::as_str);
            format!(
                "@font-face{{font-family:\"{}\";src:url(\"{}\");font-weight:{};font-style:{};font-display:swap}}",
                get("family").unwrap_or(""),
                get("url").unwrap_or(""),
                get("weight").unwrap_or("400"),
                get("style").unwrap_or("normal")
            )
        })
        .collect();
    let width = design.get("width").filter(|w| !w.is_null()).map(|w| format!(".ps-card{{max-width:{}px}}", crate::serve::text_of(w))).unwrap_or_default();
    let background = match text("background") {
        Some(url) if !framed => format!("html{{background:var(--page-background,transparent) url(\"{url}\") center/cover fixed}}"),
        _ => String::new(),
    };
    let columns = if design.get("columns").and_then(Value::as_f64) == Some(2.0) {
        "@media (min-width:560px){.ps-screen{display:grid;grid-template-columns:1fr 1fr;column-gap:16px}.ps-screen>fieldset,.ps-screen>.ps-content,.ps-screen>.ps-tick,.ps-screen>.ps-wide{grid-column:1/-1}}"
    } else {
        ""
    };
    let line = if text("inputStyle") == Some("line") {
        ".ps-input{border-width:0 0 1.5px;border-radius:0;background:transparent;padding-inline:2px}.ps-input:focus,.ps-input:focus-visible{box-shadow:0 1.5px 0 0 var(--ps-p);background:transparent}"
    } else {
        ""
    };
    let labels = match text("labels") {
        Some("hidden") => "div.ps-field>.ps-label{position:absolute;width:1px;height:1px;overflow:hidden;clip:rect(0 0 0 0);white-space:nowrap}",
        Some("left") => "@media (min-width:560px){div.ps-field:not(.ps-content):not(.ps-tick){display:grid;grid-template-columns:minmax(110px,32%) 1fr;align-items:center;column-gap:16px}div.ps-field>.ps-label{margin:0}div.ps-field>.ps-error,div.ps-field>.ps-help{grid-column:2}}",
        _ => "",
    };
    let spacing = design.get("spacing").filter(|w| !w.is_null()).map(|s| format!(".ps-screen{{gap:{}px}}", crate::serve::text_of(s))).unwrap_or_default();
    format!("{fonts}{width}{background}{columns}{line}{labels}{spacing}")
}

fn script_hash(script: &str) -> String {
    format!("'sha256-{}'", STANDARD.encode(Sha256::digest(script.as_bytes())))
}

static SCRIPT_HASH: LazyLock<String> = LazyLock::new(|| script_hash(FORM_SCRIPT));
static WIDGET_HASH: LazyLock<String> = LazyLock::new(|| script_hash(FORM_WIDGET));

fn page_policy(api: Option<&str>, own: &str, turnstile: bool) -> String {
    let widget = if turnstile { format!(" {} https://challenges.cloudflare.com", *WIDGET_HASH) } else { String::new() };
    let frame = if turnstile { " https://challenges.cloudflare.com" } else { "" };
    format!(
        "default-src 'none'; script-src {}{widget}; style-src 'unsafe-inline'; img-src https: data: blob:; font-src https: data:; connect-src {}; frame-src {own}{frame}; form-action 'none'; base-uri 'none'; object-src 'none'",
        *SCRIPT_HASH,
        api.unwrap_or("'none'")
    )
}

static SITE_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[a-z0-9]{8,40}$").expect("site key"));

pub struct FormHost {
    pub platform: Platform,
    pub deps: Arc<Deps>,
    host: String,
    scheme: &'static str,
    origin: String,
    pathname: String,
    page: Option<Regex>,
    block: Option<Regex>,
}

fn base_headers() -> Headers {
    headers_of(&[("cache-control", "no-cache"), ("x-content-type-options", "nosniff"), ("referrer-policy", "strict-origin-when-cross-origin"), ("x-robots-tag", "noindex")])
}

async fn system_rows(platform: &Platform, sql: &'static str, args: Vec<Param>) -> Result<Vec<Row>, Error> {
    platform.database.system(move |db| async move { Ok(db.query(sql, &args).await?) }).await
}

const FORM_SQL: &str = "SELECT f.name, f.kind, (SELECT btrim(s.name) FROM public.sub_accounts s WHERE s.id = f.sub_account_id AND s.account_id = f.account_id) AS business, p.settings->'formHosts' AS form_hosts, CASE WHEN $2 AND NOT ($3 AND f.live IS NOT NULL) THEN f.draft ELSE f.live END AS live, f.open OR ($2 AND NOT ($3 AND f.live IS NOT NULL)) AS open, f.live IS NOT NULL AS published, f.sub_account_id, f.account_id, v.files->>'styles.json' AS styles, t.tokens AS theme,
                  (SELECT c.country FROM public.client_settings c WHERE c.sub_account_id = f.sub_account_id AND c.account_id = f.account_id) AS country
           FROM sites_forms f
           JOIN sites_projects p ON p.sub_account_id = f.sub_account_id AND p.account_id = f.account_id AND p.id = f.project_id
           LEFT JOIN sites_versions v ON v.sub_account_id = p.sub_account_id AND v.account_id = p.account_id AND v.project_id = p.id AND v.version = p.draft_version
           LEFT JOIN sites_form_themes t ON t.sub_account_id = f.sub_account_id AND t.account_id = f.account_id AND t.id::text = (CASE WHEN $2 AND NOT ($3 AND f.live IS NOT NULL) THEN f.draft ELSE f.live END)->>'themeId' AND t.deleted_at IS NULL
          WHERE f.id = $1 AND p.deleted_at IS NULL AND p.purged_at IS NULL AND tenancy.sub_account_live(f.account_id, f.sub_account_id)
            AND NOT EXISTS (SELECT 1 FROM sites_suspensions m WHERE m.site_key = p.site_key AND m.suspended)";

const SITE_SQL: &str = "SELECT v.files->>'styles.json' AS styles FROM sites_projects p
                   JOIN sites_versions v ON v.sub_account_id = p.sub_account_id AND v.account_id = p.account_id AND v.project_id = p.id AND v.version = (p.live->>'version')::int
                  WHERE p.site_key = $1 AND p.sub_account_id = $2 AND p.account_id = $3 AND p.live IS NOT NULL AND p.deleted_at IS NULL AND p.purged_at IS NULL AND NOT (p.type = ANY ($4::text[]))
                    AND NOT EXISTS (SELECT 1 FROM sites_suspensions m WHERE m.site_key = p.site_key AND m.suspended)";

static API_SQL: LazyLock<String> = LazyLock::new(|| format!("SELECT h.host FROM public.sub_accounts s
             JOIN identity.hosts h ON h.account_id = s.account_id AND h.brand_id = s.brand_id AND h.kind = 'app' AND h.removed_at IS NULL
            WHERE s.id = $1 AND s.account_id = $2 AND s.deleted_at IS NULL ORDER BY {APP_HOST_ORDER} LIMIT 1"));

pub struct FormPage<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub business: Option<&'a str>,
    pub language: &'a str,
    pub kind: &'a str,
    pub definition: Option<&'a Value>,
    pub open: bool,
    pub tokens: Map<String, Value>,
    pub country: Option<&'a str>,
    pub api: Option<&'a str>,
    pub framed: bool,
    pub bare: bool,
    pub preview: bool,
    pub editing: bool,
    pub turnstile: bool,
    pub paid: bool,
    pub prefill: &'a Prefill,
    pub prices: &'a [Value],
    pub blocks: &'a dyn Fn(&str) -> String,
}

pub fn form_page(page: &FormPage<'_>) -> String {
    let FormPage { id, name, business, language, kind, definition: live, open, tokens, country, api, framed, bare, preview, editing, turnstile, paid, prefill, prices, blocks } = page;
    let (framed, scripted) = (*framed, api.is_some());
    let design = live.and_then(|l| l.get("design")).filter(|d| !d.is_null());
    let mut tokens = tokens.clone();
    if let Some(Value::Object(own)) = design.and_then(|d| d.get("tokens")) {
        for (k, v) in own {
            tokens.insert(k.clone(), v.clone());
        }
    }
    let say = |key: &str| esc(&words(language, key, &[]));
    let status = |text: &str| format!("<div class=\"ps-closed\"><p role=\"status\">{text}</p></div>");
    let fields_raw;
    let paged = match live {
        Some(l) if scripted => {
            fields_raw = fields_of(l);
            screens_of(l, kind, &fields_raw, field_values(l)).iter().filter(|s| !s.fields.is_empty()).count() > 1
        }
        _ => false,
    };
    let after = |key: &str| live.and_then(|l| l["after"][key].as_str());
    let body = if *paid {
        format!("<div class=\"ps-done\"><p role=\"status\">{}</p></div>", after("message").map_or_else(|| say("server.form.paidThanks"), esc))
    } else {
        match live {
            None if *editing => status("Publish this form in Forms to take answers here."),
            None => status(&say("server.form.closed")),
            Some(l) if !open => status(&l.get("closedMessage").and_then(Value::as_str).map_or_else(|| say("server.form.closed"), esc)),
            Some(l) => {
                let mut spoken = by_english(language, "form");
                let lacks = |country| words_in("en", country, "server.form.taxAddress", &[]);
                if spoken.is_empty() && lacks(*country) != lacks(None) {
                    spoken.insert(lacks(None), Value::from(lacks(*country)));
                }
                let spoken = if spoken.is_empty() { String::new() } else { format!(" data-words=\"{}\"", json_attr(&Value::Object(spoken))) };
                let css = l.get("css").and_then(Value::as_str).filter(|c| !c.is_empty()).map(|c| format!("<style>{}</style>", c.replace('<', ""))).unwrap_or_default();
                format!(
                    "{}<form data-form=\"{id}\" data-kind=\"{}\"{}{}{}{}{}{spoken} novalidate>{}{}</form><p id=\"ps-status\" role=\"status\" aria-live=\"polite\"></p>{css}{}{}",
                    if paged { "<div class=\"ps-progress\" aria-hidden=\"true\"><span></span></div>" } else { "" },
                    esc(kind),
                    if paged { " data-paged" } else { "" },
                    if *preview { " data-preview" } else { "" },
                    api.map(|a| format!(" data-api=\"{}\"", esc(a))).unwrap_or_default(),
                    after("message").map(|m| format!(" data-done=\"{}\"", esc(m))).unwrap_or_default(),
                    after("url").map(|u| format!(" data-next=\"{}\"", esc(u))).unwrap_or_default(),
                    form_body(&Spoken { language, country: *country, prices }, l, kind, prefill, scripted, blocks),
                    if *turnstile { "<div id=\"ps-visitor-check\"></div>" } else { "" },
                    if *turnstile { format!("<script type=\"module\">{FORM_WIDGET}</script>") } else { String::new() },
                    if scripted { format!("<script>{FORM_SCRIPT}</script>") } else { String::new() }
                )
            }
        }
    };
    let design_text = |key: &str| design.and_then(|d| d.get(key));
    let title = match design_text("title") {
        Some(Value::Null) => String::new(),
        Some(Value::String(t)) => format!("<h1 class=\"ps-title\">{}</h1>", esc(t)),
        _ => format!("<h1 class=\"ps-title\">{}</h1>", esc(name)),
    };
    let cover = match design_text("cover").and_then(Value::as_str) {
        Some(cover) if !framed => format!("<img class=\"ps-cover\" src=\"{}\" alt=\"\">", esc(cover)),
        _ => String::new(),
    };
    let logo = design_text("logo").and_then(Value::as_str).map(|l| format!("<img class=\"ps-logo\" src=\"{}\" alt=\"\">", esc(l))).unwrap_or_default();
    let intro = design_text("intro").and_then(Value::as_str).filter(|i| !i.is_empty()).map(|i| format!("<p class=\"ps-intro\">{}</p>", esc(i))).unwrap_or_default();
    let business = business.filter(|b| !b.is_empty() && !framed && logo.is_empty()).map(|b| format!("<p class=\"ps-from\">{}</p>", esc(b))).unwrap_or_default();
    let head_html = format!("{cover}{logo}{business}{title}{intro}");
    let design_tokens = design_text("tokens");
    let own = design_tokens.is_some_and(|t| t.get("colour.background").is_some() || t.get("colour.text").is_some());
    let classes: Vec<&str> = [if framed { "ps-framed" } else { "" }, if framed && *bare && !own { "ps-bare" } else { "" }, if design_text("card") == Some(&Value::Bool(false)) { "ps-plain" } else { "" }]
        .into_iter()
        .filter(|c| !c.is_empty())
        .collect();
    let class_attr = if classes.is_empty() { String::new() } else { format!(" class=\"{}\"", classes.join(" ")) };
    let html = format!(
        "<!doctype html><html {}{class_attr}><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><meta name=\"robots\" content=\"noindex\"><title>{}</title><style>{}{FORM_CSS}{}</style></head><body><main class=\"ps-page\"><div class=\"ps-card\">{head_html}{body}</div></main></body></html>",
        html_language(language),
        esc(name),
        token_vars(&tokens),
        design_css(design, framed)
    );
    figures_kept(right_to_left(language), html)
}

impl FormHost {
    pub fn new(platform: Platform, deps: Arc<Deps>) -> Self {
        let base = crate::url::parse(&deps.form_base);
        let scheme = if base.as_ref().is_some_and(|b| b.protocol == "http:") { "http" } else { "https" };
        let pathname = base.as_ref().map(|b| b.pathname.clone()).unwrap_or_default();
        let prefix = regex::escape(&pathname);
        Self {
            host: base.as_ref().map(|b| b.hostname.clone()).unwrap_or_default(),
            origin: base.as_ref().map(|b| b.origin.clone()).unwrap_or_default(),
            page: Regex::new(&format!("^{prefix}([0-9a-f-]{{36}})$")).ok(),
            block: Regex::new(&format!("^{prefix}([0-9a-f-]{{36}})/block/([A-Za-z][A-Za-z0-9_-]{{0,63}})$")).ok(),
            pathname,
            scheme,
            platform,
            deps,
        }
    }

    pub fn matches(&self, host: &str) -> bool {
        host.to_lowercase().split(':').next().unwrap_or("") == self.host
    }

    pub async fn fetch(&self, request: Incoming) -> Answer {
        match self.serve(&request).await {
            Ok(answer) => answer,
            Err(error) => {
                eprintln!("sites: form host failed: {error}");
                crate::serve::thrown()
            }
        }
    }

    async fn serve(&self, request: &Incoming) -> Result<Answer, Error> {
        let headers = base_headers();
        let path = request.url.path().to_owned();
        let block = self.block.as_ref().and_then(|r| r.captures(&path)).map(|c| (c[1].to_owned(), c[2].to_owned()));
        let id = match &block {
            Some((id, _)) => Some(id.clone()),
            None => self.page.as_ref().and_then(|r| r.captures(&path)).map(|c| c[1].to_owned()),
        };
        let missing = || respond(404, &with(&headers, &[("content-type", "text/plain; charset=utf-8")]), Some(b"Not found.".to_vec()));
        let head = request.method == Method::HEAD;
        let post = request.method == Method::POST && block.is_none() && request.url.query().is_none();
        let Some(id) = id.filter(|_| request.method == Method::GET || head || post) else { return Ok(missing()) };
        let mut params = Prefill::new();
        for (key, value) in request.url.query_pairs() {
            params.entry(key.into_owned()).or_insert_with(|| value.into_owned());
        }
        let param = |name: &str| params.get(name).cloned();
        let preview_param = param("preview");
        let preview = match self.deps.preview_key() {
            Ok(key) => preview_holds(&key, &id, preview_param.as_deref(), self.deps.now()),
            Err(_) => false,
        };
        let on_page = preview && param("ps-editing").as_deref() == Some("1");
        let found = system_rows(&self.platform, FORM_SQL, vec![Param::from(id.as_str()), Param::from(preview), Param::from(on_page)]).await?;
        let Some(form) = found.first() else {
            if post || block.is_some() {
                return Ok(missing());
            }
            return gone_page(&self.deps, Gone::Form, &id, &headers, head).await;
        };
        let preview = preview && !(on_page && form.bool("published").unwrap_or(false));
        let preview_query = if preview { format!("?preview={}", encode_uri_component(preview_param.as_deref().unwrap_or(""))) } else { String::new() };
        let live = form.value("live");
        let live = (!live.is_null()).then_some(live);
        let open = form.bool("open").unwrap_or(false);
        let kind = form.string("kind");
        let name = form_name(&form.string("name"));
        if let Some((_, key)) = &block {
            let field = if open { live.as_ref().and_then(|l| fields_of(l).into_iter().find(|f| f.kind == "content" && &f.key == key)) } else { None };
            let Some(html) = field.and_then(|f| f.html).filter(|h| !js::trim(h).is_empty()) else { return Ok(missing()) };
            let page = format!(
                "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><base target=\"_blank\"><style>html,body{{margin:0;background:transparent}}</style></head><body>{html}<script>{BLOCK_SCRIPT}</script></body></html>"
            );
            let reply = with(&headers, &[("content-type", "text/html; charset=utf-8"), ("content-security-policy", BLOCK_POLICY)]);
            return Ok(respond(200, &reply, (!head).then(|| page.into_bytes())));
        }
        let site_key = param("site");
        let sub_account = form.string("sub_account_id");
        let account = form.string("account_id");
        let site = match site_key.as_deref().filter(|k| SITE_KEY.is_match(k)) {
            Some(key) => system_rows(&self.platform, SITE_SQL, vec![Param::from(key), Param::from(sub_account.as_str()), Param::from(account.as_str()), Param::array(&FORM_TYPES)]).await?.into_iter().next(),
            None => None,
        };
        let tokens = match &site {
            Some(site) => tokens_of(site.str("styles").as_deref()),
            None => {
                let mut own = tokens_of(form.str("styles").as_deref());
                if let Value::Object(theme) = form.value("theme") {
                    for (k, v) in theme {
                        own.insert(k, v);
                    }
                }
                own
            }
        };
        let api = system_rows(&self.platform, &API_SQL, vec![Param::from(sub_account.as_str()), Param::from(account.as_str())]).await?.first().and_then(|r| r.str("host"));
        let api_origin = api.map(|host| format!("{}://{host}", self.scheme));
        if post {
            let (Some(api), Some(live)) = (api_origin.as_deref(), live.as_ref()) else { return Ok(missing()) };
            return Ok(crate::forms::html::submit(&self.platform, request, &id, api, live, &form.value("form_hosts")).await);
        }
        let editing = param("ps-editing").as_deref() == Some("1");
        let paid = param("paid").as_deref() == Some("1");
        if let Some(url) = live.as_ref().and_then(|l| l["after"]["url"].as_str()).filter(|_| paid).and_then(|url| madops_base::url::Url::parse(url).ok()) {
            return Ok(respond(303, &with(&headers, &[("location", url.as_str())]), None));
        }
        let mut prefill = params;
        if let Some(page) = request.header("referer").filter(|p| !p.is_empty())
            && let Some(url) = crate::url::parse(&page)
        {
            prefill.extend(url.params);
        }
        let turnstile = api_origin.is_some() && live.is_some() && open && !preview && !paid && self.platform.seams.find::<dyn Turnstile>().is_some();
        let language = {
            let (place, page) = (Place::new(sub_account.clone(), account.clone()), prefill.get("lang").cloned());
            self.platform.database.system(move |db| async move { page_language(&db, &place, page.as_deref()).await }).await?
        };
        let business = form.str("business");
        let prices = match live.as_ref().filter(|_| open && !paid).map(prices_in).filter(|ids| !ids.is_empty()) {
            Some(ids) => {
                let tenant = TenantContext::new(account.clone(), Some(sub_account.clone()), Principal::new(PrincipalKind::System, "sites.forms"), 1);
                match self.platform.runtime().run(FORM_PRICES, json!({ "priceIds": ids }), CallOptions::new(tenant, Surface::Workflow)).await {
                    CallResult::Ok { data, .. } => data["prices"].as_array().cloned().unwrap_or_default(),
                    CallResult::Err(_) => Vec::new(),
                }
            }
            None => Vec::new(),
        };
        let html = form_page(&FormPage {
            id: &id,
            name: &name,
            business: business.as_deref(),
            language,
            kind: &kind,
            definition: live.as_ref(),
            open,
            tokens,
            country: form.str("country").as_deref(),
            api: api_origin.as_deref(),
            framed: site_key.is_some() || !preview && request.header("sec-fetch-dest").as_deref() == Some("iframe"),
            bare: site.is_some(),
            preview,
            editing,
            turnstile,
            paid,
            prefill: &prefill,
            prices: &prices,
            blocks: &|key: &str| format!("{}{}{id}/block/{key}{preview_query}", self.origin, self.pathname),
        });
        let policy = page_policy(api_origin.as_deref(), &self.origin, turnstile);
        let reply = with(&headers, &[("content-type", "text/html; charset=utf-8"), ("content-security-policy", policy.as_str())]);
        Ok(respond(200, &reply, (!head).then(|| html.into_bytes())))
    }
}
