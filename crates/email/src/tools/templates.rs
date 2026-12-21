// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::ids::new_id;
use madops_base::json::{iso_ms, parse_instant_ms, same_value};
use madops_base::params;
use madops_base::record::access::may_do;
use madops_base::record::merge::MergeSpot;
use madops_base::record::merge_fields::{MergeLookup, canonical_merge_field, contact_merge_text, contact_phone_country, custom_value_field, custom_values_for, unknown_merge_fields};
use madops_base::record::schemas::json_param;
use madops_base::record::{EXAMPLE_ID, PRINCIPALS, Place, configuration, db_of, forbidden, invalid, kept, not_found, one, place_of, record_tool, rows};
use madops_base::seams::engine::SEND_LIMIT_CHECK;
use madops_base::seams::pages::{BrandTheme, Document, EmailDevice, EmailMode, EmailOptions, Fill, FillSpot, Tokens, clean_html, html_text, render_email, resolve_tokens};
use madops_base::shared::email::normalise_email;
use madops_base::shared::js;
use madops_base::shared::templates::{Keyset, TemplateCard, TemplatePreview, keyset_cursor, keyset_of, query_words, query_words_sql, template_cards_page, template_list_input_with, text_preview};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, CostEstimate, Permission, PublicToken, RoleAction, Spends, Tool, VisitorEntry, handler};
use madops_base::z;
use regex::Regex;
use serde_json::{Value, json};

use crate::common::{address_at, address_key, contact_of, sender_name, user_of};
use crate::dns::failing_kinds;
use crate::document::{
    Blocks, block_ids_in, content_warnings, detach, document_content, document_fields, fill, html_content, is_plain, merge_fields_in, page_document, placements, render_checks, unsafe_component,
};
use crate::objects::{BLOCK, TEMPLATE, TEMPLATE_DRAFT, load_row, log_change_json};
use crate::providers::email;
use crate::schemas::{RSS_HTML, block, component, email_record, header_text, page, page_input, spam_warning, template};
use crate::tools::domains::{can_send, default_sender, domain_by_name, live_domain, sender_by_address, verified_reply_to};
use crate::tools::sending::{NewEmail, email_out, insert_email};

fn template_copy() -> CopyRule {
    configuration()
}

fn s<'a>(row: &'a Value, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn list_of(row: &Value, key: &str) -> Vec<Value> {
    row.get(key).and_then(Value::as_array).cloned().unwrap_or_default()
}

fn version_of(row: &Value) -> i64 {
    row.get("versions").and_then(Value::as_array).and_then(|v| v.last()).and_then(|v| v.get("version")).and_then(Value::as_i64).unwrap_or(1)
}

pub fn template_out(row: &Value, draft: bool) -> Value {
    json!({
        "id": row.get("id"),
        "name": row.get("name"),
        "subject": row.get("subject"),
        "document": row.get("document"),
        "version": version_of(row),
        "draft": if draft { row.get("draft").cloned().unwrap_or(Value::Null) } else { Value::Null },
        "detachedBlockIds": row.get("detached_block_ids"),
        "usesBrandStyles": row.get("uses_brand_styles"),
        "checks": row.get("checks"),
        "updatedAt": row.get("updated_at"),
    })
}

async fn sees_drafts(ctx: &Ctx, place: &Place) -> Result<bool, Error> {
    may_do(ctx, place, "email", RoleAction::Edit).await
}

pub fn template_card(row: &Value) -> Value {
    let card = TemplateCard {
        id: s(row, "id").to_owned(),
        kind: "email".into(),
        name: s(row, "name").to_owned(),
        description: None,
        category: None,
        tags: Vec::new(),
        source: "saved".into(),
        updated_at: Some(s(row, "updated_at").to_owned()),
        preview: text_preview(Some(s(row, "subject"))),
        saved: None,
    };
    let _ = TemplatePreview::None;
    serde_json::to_value(card).unwrap_or(Value::Null)
}

pub async fn live_template(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<Value>, Error> {
    let sql = format!("SELECT * FROM email_templates WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL {}", if lock { "FOR UPDATE" } else { "" });
    Ok(one(db, &sql, params![place.sub_account_id.as_str(), place.account_id.as_str(), id]).await?.map(|r| r.to_json()))
}

pub fn at_version(row: &Value, version: Option<i64>) -> Value {
    let saved = version.and_then(|n| row.get("versions").and_then(Value::as_array).and_then(|v| v.iter().find(|x| x.get("version").and_then(Value::as_i64) == Some(n))).cloned());
    match saved {
        None => row.clone(),
        Some(saved) => {
            let mut out = row.clone();
            out["name"] = saved.get("name").cloned().unwrap_or(Value::Null);
            out["subject"] = saved.get("subject").cloned().unwrap_or(Value::Null);
            out["document"] = saved.get("document").cloned().unwrap_or(Value::Null);
            if let Some(styles) = saved.get("usesBrandStyles") {
                out["uses_brand_styles"] = styles.clone();
            }
            out
        }
    }
}

async fn live_block(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<Value>, Error> {
    let sql = format!("SELECT * FROM email_blocks WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL {}", if lock { "FOR UPDATE" } else { "" });
    Ok(one(db, &sql, params![place.sub_account_id.as_str(), place.account_id.as_str(), id]).await?.map(|r| r.to_json()))
}

pub async fn blocks_of(db: &Db, place: &Place) -> Result<Blocks, Error> {
    let found = rows(db, "SELECT id, document FROM email_blocks WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL", params![place.sub_account_id.as_str(), place.account_id.as_str()]).await?;
    Ok(found.into_iter().map(|b| (b.string("id"), b.value("document").as_array().cloned().unwrap_or_default())).collect())
}

static RSS_FIELD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^rss\.").expect("a fixed pattern"));

fn is_rss_field(field: &str) -> bool {
    RSS_FIELD.is_match(js::trim(field))
}

fn check_content(document: Option<&[Value]>) -> Result<(), Error> {
    if let Some(document) = document {
        if let Some(problem) = unsafe_component(document, "document") {
            return Err(invalid(&problem.path, problem.message).into());
        }
    }
    Ok(())
}

fn check_placements(document: Option<&[Value]>, blocks: &Blocks, before: &[Value]) -> Result<(), Error> {
    let Some(document) = document else { return Ok(()) };
    let had = block_ids_in(before);
    for (path, block_id) in placements(document, "document") {
        if !blocks.contains_key(&block_id) && !had.contains(&block_id) {
            let named = if block_id.is_empty() { "(none named)".to_owned() } else { block_id.clone() };
            return Err(invalid(&path, format!("There is no reusable block {named} in this Sub-account: place one of its own reusable blocks.")).into());
        }
    }
    Ok(())
}

async fn unknown_field_warning(ctx: &Ctx, document: &[Value], subject: &str) -> Result<Option<Value>, Error> {
    let mut fields = document_fields(document);
    fields.extend(merge_fields_in(subject));
    let unknown = unknown_merge_fields(ctx, &fields, Some(true), Some(&is_rss_field)).await?;
    if unknown.is_empty() {
        return Ok(None);
    }
    let named: Vec<String> = unknown.iter().map(|f| format!("{{{{{f}}}}}")).collect();
    let message = if named.len() == 1 {
        format!("{} is not a merge field we know, so it will be empty (or its fallback) when the email goes.", named[0])
    } else {
        format!(
            "{} and {} are not merge fields we know, so they will be empty (or their fallbacks) when the email goes.",
            named[..named.len() - 1].join(", "),
            named.last().cloned().unwrap_or_default()
        )
    };
    Ok(Some(json!({ "code": "unknown-merge-field", "message": message, "fix": "Check their spelling, or add the custom field first.", "blocking": false })))
}

async fn users_of(db: &Db, place: &Place, block_id: &str) -> Result<Vec<Value>, Error> {
    let found = rows(
        db,
        "SELECT id, name, document, detached_block_ids FROM email_templates WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL
       AND document::text LIKE '%' || $3 || '%' ORDER BY created_at, id",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), block_id],
    )
    .await?;
    Ok(found
        .iter()
        .map(|r| r.to_json())
        .filter(|t| block_ids_in(&list_of(t, "document")).iter().any(|b| b == block_id) && !list_of(t, "detached_block_ids").iter().any(|b| b.as_str() == Some(block_id)))
        .map(|t| json!({ "id": t.get("id"), "name": t.get("name") }))
        .collect())
}

async fn placers_of(db: &Db, place: &Place, block_id: &str) -> Result<Vec<String>, Error> {
    let found = rows(
        db,
        "SELECT id, document, draft, detached_block_ids FROM email_templates WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL
       AND (document::text LIKE '%' || $3 || '%' OR draft::text LIKE '%' || $3 || '%') ORDER BY created_at, id",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), block_id],
    )
    .await?;
    Ok(found
        .iter()
        .map(|r| r.to_json())
        .filter(|t| {
            let published = block_ids_in(&list_of(t, "document")).iter().any(|b| b == block_id) && !list_of(t, "detached_block_ids").iter().any(|b| b.as_str() == Some(block_id));
            let drafted = block_ids_in(&t.get("draft").map(|d| list_of(d, "document")).unwrap_or_default()).iter().any(|b| b == block_id);
            published || drafted
        })
        .map(|t| s(&t, "id").to_owned())
        .collect())
}

fn number_of(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(text)) => js::number(text),
        _ => f64::NAN,
    }
}

async fn block_out(db: &Db, place: &Place, row: &Value) -> Result<Value, Error> {
    Ok(json!({ "id": row.get("id"), "name": row.get("name"), "document": row.get("document"), "usedBy": users_of(db, place, s(row, "id")).await?, "version": number_of(row.get("version")) }))
}

struct TemplateFill {
    visitor: bool,
    values: BTreeMap<String, String>,
    html: BTreeMap<String, String>,
    custom: MergeLookup,
    contact: Option<Value>,
    country: Option<String>,
}

impl TemplateFill {
    fn merge_value(&self, field: &str, spot: &MergeSpot) -> Option<String> {
        if self.visitor {
            return None;
        }
        if let Some(direct) = self.values.get(&canonical_merge_field(field)) {
            return Some(direct.clone());
        }
        if custom_value_field(field) {
            return (self.custom)(field, Some(spot));
        }
        self.contact.as_ref().and_then(|contact| contact_merge_text(Some(contact), field, Some(spot), self.country.as_deref()).flatten())
    }
}

impl Fill for TemplateFill {
    fn value(&self, field: &str, spot: &FillSpot) -> Option<String> {
        self.merge_value(field, &MergeSpot { in_link: spot.in_link, as_data: spot.as_data, in_query: spot.in_query })
    }

    fn known(&self, _field: &str) -> bool {
        true
    }

    fn html(&self, field: &str) -> Option<String> {
        if self.visitor {
            return None;
        }
        self.html.get(&canonical_merge_field(field)).cloned()
    }
}

async fn values_for(ctx: &Ctx, contact_id: Option<&str>, given: &[(String, String)], used: &[String]) -> Result<TemplateFill, Error> {
    let custom = custom_values_for(ctx, used).await?;
    let contact = match contact_id {
        None => None,
        Some(id) => Some(contact_of(ctx, id).await?.ok_or_else(not_found)?),
    };
    let country = match &contact {
        None => None,
        Some(_) => contact_phone_country(db_of(ctx)?, &place_of(&ctx.tenant)?, used).await?,
    };
    let seams = &email().platform()?.seams;
    let mut values = BTreeMap::new();
    let mut html = BTreeMap::new();
    for (key, raw) in given {
        let name = canonical_merge_field(key);
        if !RSS_HTML.is_match(&name) {
            values.insert(name, raw.clone());
            continue;
        }
        let cleaned = clean_html(seams, raw)?;
        values.insert(name.clone(), html_text(seams, &cleaned)?);
        html.insert(name, cleaned);
    }
    Ok(TemplateFill { visitor: false, values, html, custom, contact, country })
}

async fn tokens_of(ctx: &Ctx, row: &Value) -> Result<Tokens, Error> {
    if row.get("uses_brand_styles") != Some(&Value::Bool(true)) {
        return Ok(resolve_tokens(None, None));
    }
    let theme = ctx.tools().call("brands.theme.get", json!({})).await?;
    let theme: Option<BrandTheme> = theme.into_result().ok().and_then(|data| serde_json::from_value(data).ok());
    Ok(resolve_tokens(theme.as_ref(), None))
}

pub struct RenderOptions<'a> {
    pub contact_id: Option<&'a str>,
    pub values: Vec<(String, String)>,
    pub preview_text: Option<&'a str>,
    pub device: &'a str,
    pub mode: &'a str,
}

pub struct Rendered {
    pub subject: String,
    pub html: String,
    pub text: String,
    pub device: String,
    pub mode: String,
}

impl Rendered {
    pub fn out(&self) -> Value {
        json!({ "subject": self.subject, "html": self.html, "text": self.text, "device": self.device, "mode": self.mode })
    }
}

static CONTROLS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\p{Cc}+").expect("a fixed pattern"));
static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!("{}+", js::SPACE_CLASS)).expect("a fixed pattern"));

pub async fn render_template(ctx: &Ctx, db: &Db, place: &Place, row: &Value, options: RenderOptions<'_>) -> Result<Rendered, Error> {
    let document = list_of(row, "document");
    let filler = if ctx.tenant.principal.kind == PrincipalKind::Visitor {
        TemplateFill { visitor: true, values: BTreeMap::new(), html: BTreeMap::new(), custom: Box::new(|_, _| None), contact: None, country: None }
    } else {
        let mut used = document_fields(&document);
        used.extend(merge_fields_in(s(row, "subject")));
        used.extend(merge_fields_in(options.preview_text.unwrap_or("")));
        values_for(ctx, options.contact_id, &options.values, &used).await?
    };
    let blocks = blocks_of(db, place).await?;
    let value = |field: &str, spot: &MergeSpot| filler.merge_value(field, spot);
    let subject = CONTROLS.replace_all(&fill(s(row, "subject"), &value), " ").into_owned();
    let preview = js::trim(&SPACES.replace_all(&fill(options.preview_text.unwrap_or(""), &value), " ")).to_owned();
    let tokens = tokens_of(ctx, row).await?;
    let page: Document = serde_json::from_value(page_document(&document, &blocks)).map_err(|e| Error::other(format!("an email page did not fit its shape: {e}")))?;
    let seams = &email().platform()?.seams;
    let out = render_email(
        seams,
        &page,
        EmailOptions {
            tokens,
            fill: Arc::new(filler),
            owner: Some(place.sub_account_id.clone()),
            title: Some(subject.clone()),
            preview: if preview.is_empty() { None } else { Some(preview) },
            base: None,
            mode: Some(if options.mode == "dark" { EmailMode::Dark } else { EmailMode::Light }),
            device: Some(if options.device == "mobile" { EmailDevice::Mobile } else { EmailDevice::Desktop }),
        },
    )
    .await?;
    Ok(Rendered { subject, html: out.html, text: out.text, device: options.device.to_owned(), mode: options.mode.to_owned() })
}

fn version_entry(name: &str, subject: &str, document: &[Value], uses_brand_styles: bool, n: i64, at: i64) -> Value {
    json!({ "version": n, "name": name, "subject": subject, "document": document, "usesBrandStyles": uses_brand_styles, "savedAt": iso_ms(at) })
}

struct Next {
    name: String,
    subject: String,
    document: Vec<Value>,
    detached: Vec<String>,
    uses_brand_styles: bool,
    draft: Option<Value>,
}

async fn save_template(ctx: &Ctx, db: &Db, place: &Place, before: &Value, next: Next) -> Result<Value, Error> {
    let draft = next.draft.clone().unwrap_or_else(|| before.get("draft").cloned().unwrap_or(Value::Null));
    let same = next.name == s(before, "name")
        && next.subject == s(before, "subject")
        && before["uses_brand_styles"] == next.uses_brand_styles
        && same_value(&Value::Array(next.document.clone()), before.get("document").unwrap_or(&Value::Null))
        && next.detached.len() == list_of(before, "detached_block_ids").len();
    let before_draft = before.get("draft").cloned().unwrap_or(Value::Null);
    if same && same_value(&draft, &before_draft) {
        return Ok(kept(ctx, template_out(before, true)));
    }
    let id = s(before, "id").to_owned();
    let draft_param = if draft.is_null() { Param::Null } else { Param::json(&draft) };
    if same {
        db.query(
            "UPDATE email_templates SET draft = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id.as_str()), draft_param],
        )
        .await?;
        let after = live_template(db, place, &id, false).await?.ok_or_else(|| Error::other("the template went missing"))?;
        log_change_json(ctx, &TEMPLATE, Some(before), &after);
        return Ok(template_out(&after, true));
    }
    let updated = before.get("updated_at").and_then(Value::as_str).and_then(parse_instant_ms).unwrap_or(0);
    let now = ctx.now().max(updated + 1);
    let checks = render_checks(&next.document, &blocks_of(db, place).await?);
    let mut versions = list_of(before, "versions");
    for saved in versions.iter_mut().filter_map(Value::as_object_mut) {
        saved.entry("usesBrandStyles").or_insert_with(|| before["uses_brand_styles"].clone());
    }
    versions.push(version_entry(&next.name, &next.subject, &next.document, next.uses_brand_styles, version_of(before) + 1, now));
    db.query(
        "UPDATE email_templates SET name = $4, subject = $5, document = $6, detached_block_ids = $7, checks = $8, versions = $9, updated_at = $10, draft = $11, uses_brand_styles = $12, version = version + 1
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(id.as_str()),
            Param::from(next.name.as_str()),
            Param::from(next.subject.as_str()),
            Param::json(&Value::Array(next.document.clone())),
            Param::array(&next.detached),
            Param::json(&Value::Array(checks)),
            Param::json(&Value::Array(versions)),
            Param::from(iso_ms(now)),
            draft_param,
            Param::from(next.uses_brand_styles),
        ],
    )
    .await?;
    let after = live_template(db, place, &id, false).await?.ok_or_else(|| Error::other("the template went missing"))?;
    log_change_json(ctx, &TEMPLATE, Some(before), &after);
    Ok(template_out(&after, true))
}

fn strs(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
}

fn docs(value: Option<&Value>) -> Option<Vec<Value>> {
    value.and_then(Value::as_array).cloned()
}

fn input_str<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str)
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let document = docs(input.get("document")).unwrap_or_default();
    check_content(Some(&document))?;
    let blocks = blocks_of(db, &place).await?;
    check_placements(Some(&document), &blocks, &[])?;
    let now = ctx.now();
    let id = new_id();
    let checks = render_checks(&document, &blocks);
    let uses_brand_styles = input["usesBrandStyles"].as_bool().unwrap_or(true);
    let name = input_str(&input, "name").unwrap_or_default();
    let subject = input_str(&input, "subject").unwrap_or_default();
    db.query(
        "INSERT INTO email_templates (sub_account_id, account_id, id, name, subject, document, uses_brand_styles, checks, versions, created_at, updated_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $10)",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(id.as_str()),
            Param::from(name),
            Param::from(subject),
            Param::json(&Value::Array(document.clone())),
            Param::from(uses_brand_styles),
            Param::json(&Value::Array(checks)),
            Param::json(&json!([version_entry(name, subject, &document, uses_brand_styles, 1, now)])),
            Param::from(iso_ms(now)),
        ],
    )
    .await?;
    let row = live_template(db, &place, &id, false).await?.ok_or_else(|| Error::other("the new template is missing"))?;
    log_change_json(&ctx, &TEMPLATE, None, &row);
    Ok(template_out(&row, true))
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = live_template(db, &place, input_str(&input, "id").unwrap_or_default(), true).await?.ok_or_else(not_found)?;
    let given = docs(input.get("document"));
    check_content(given.as_deref())?;
    check_placements(given.as_deref(), &blocks_of(db, &place).await?, &list_of(&before, "document"))?;
    let mut document = given.unwrap_or_else(|| list_of(&before, "document"));
    let mut detached = strs(before.get("detached_block_ids"));
    for (i, block_id) in strs(input.get("detachBlockIds")).iter().enumerate() {
        if !block_ids_in(&document).contains(block_id) {
            return Err(invalid(&format!("detachBlockIds.{i}"), "This template does not place that global block.").into());
        }
        let Some(block) = live_block(db, &place, block_id, false).await? else {
            return Err(invalid(&format!("detachBlockIds.{i}"), "That global block no longer exists.").into());
        };
        document = detach(&document, block_id, &list_of(&block, "document"));
        if !detached.contains(block_id) {
            detached.push(block_id.clone());
        }
    }
    let next = Next {
        name: input_str(&input, "name").unwrap_or(s(&before, "name")).to_owned(),
        subject: input_str(&input, "subject").unwrap_or(s(&before, "subject")).to_owned(),
        document,
        detached,
        uses_brand_styles: input["usesBrandStyles"].as_bool().unwrap_or(before["uses_brand_styles"] == true),
        draft: Some(Value::Null),
    };
    save_template(&ctx, db, &place, &before, next).await
}

async fn restore(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = live_template(db, &place, input_str(&input, "id").unwrap_or_default(), true).await?.ok_or_else(not_found)?;
    let wanted_n = input.get("version").and_then(Value::as_i64).unwrap_or(0);
    let Some(wanted) = list_of(&before, "versions").into_iter().find(|v| v.get("version").and_then(Value::as_i64) == Some(wanted_n)) else {
        return Err(invalid("version", format!("This template has no version {wanted_n}; its versions go from 1 to {}.", version_of(&before))).into());
    };
    let next = Next {
        name: s(&wanted, "name").to_owned(),
        subject: s(&wanted, "subject").to_owned(),
        document: list_of(&wanted, "document"),
        detached: strs(before.get("detached_block_ids")),
        uses_brand_styles: wanted["usesBrandStyles"].as_bool().unwrap_or(before["uses_brand_styles"] == true),
        draft: Some(Value::Null),
    };
    save_template(&ctx, db, &place, &before, next).await
}

fn with_stale(mut out: Value, stale: bool) -> Value {
    out["stale"] = json!(stale);
    out
}

async fn draft_save(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = live_template(db, &place, input_str(&input, "id").unwrap_or_default(), true).await?.ok_or_else(not_found)?;
    let current = version_of(&before);
    let asked = input.get("version").and_then(Value::as_i64).unwrap_or(0);
    if asked > current {
        return Err(invalid("version", format!("This template has no version {asked}; its versions go from 1 to {current}.")).into());
    }
    let stale = asked < current;
    let document = docs(input.get("document")).unwrap_or_default();
    check_content(Some(&document))?;
    let before_draft = before.get("draft").cloned().unwrap_or(Value::Null);
    let mut had = list_of(&before, "document");
    had.extend(list_of(&before_draft, "document"));
    check_placements(Some(&document), &blocks_of(db, &place).await?, &had)?;
    let typed = input_str(&input, "name").map(js::trim).unwrap_or("").to_owned();
    let name = if !typed.is_empty() { typed } else { before_draft.get("name").and_then(Value::as_str).unwrap_or(s(&before, "name")).to_owned() };
    let subject = input_str(&input, "subject").or_else(|| before_draft.get("subject").and_then(Value::as_str)).unwrap_or(s(&before, "subject")).to_owned();
    let published = name == s(&before, "name") && subject == s(&before, "subject") && same_value(&Value::Array(document.clone()), before.get("document").unwrap_or(&Value::Null));
    if published && before_draft.is_null() {
        return Ok(kept(&ctx, with_stale(template_out(&before, true), stale)));
    }
    let draft = if published { Value::Null } else { json!({ "name": name, "subject": subject, "document": document, "version": asked, "savedAt": iso_ms(ctx.now()) }) };
    if !draft.is_null()
        && !before_draft.is_null()
        && draft.get("name") == before_draft.get("name")
        && draft.get("subject") == before_draft.get("subject")
        && draft.get("version").and_then(Value::as_i64) == before_draft.get("version").and_then(Value::as_i64)
        && same_value(draft.get("document").unwrap_or(&Value::Null), before_draft.get("document").unwrap_or(&Value::Null))
    {
        return Ok(kept(&ctx, with_stale(template_out(&before, true), stale)));
    }
    let id = s(&before, "id").to_owned();
    db.query(
        "UPDATE email_templates SET draft = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(id.as_str()), if draft.is_null() { Param::Null } else { Param::json(&draft) }],
    )
    .await?;
    let after = live_template(db, &place, &id, false).await?.ok_or_else(|| Error::other("the template went missing"))?;
    log_change_json(&ctx, &TEMPLATE_DRAFT, Some(&before), &after);
    Ok(with_stale(template_out(&after, true), stale))
}

async fn draft_discard(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = live_template(db, &place, input_str(&input, "id").unwrap_or_default(), true).await?.ok_or_else(not_found)?;
    if before.get("draft").is_none_or(Value::is_null) {
        return Ok(kept(&ctx, template_out(&before, true)));
    }
    let id = s(&before, "id").to_owned();
    db.query("UPDATE email_templates SET draft = NULL, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str()]).await?;
    let after = live_template(db, &place, &id, false).await?.ok_or_else(|| Error::other("the template went missing"))?;
    log_change_json(&ctx, &TEMPLATE_DRAFT, Some(&before), &after);
    Ok(template_out(&after, true))
}

fn keyset_values(cursor: Option<&str>) -> Result<(Option<String>, Option<String>), Error> {
    match keyset_of(cursor, 2) {
        None => Ok((None, None)),
        Some(Keyset::Problem(problem)) => Err(invalid("cursor", problem).into()),
        Some(Keyset::Values(values)) => Ok((values.first().cloned(), values.get(1).cloned())),
    }
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(50);
    let (at, after_id) = keyset_values(input_str(&input, "cursor"))?;
    if input_str(&input, "source").is_some_and(|s| s != "saved") || input.get("category").is_some_and(|c| !c.is_null()) {
        return Ok(json!({ "templates": [], "cursor": null, "cards": [], "nextCursor": null }));
    }
    let sql = format!(
        "SELECT *, updated_at::text AS at_key FROM email_templates WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL
           AND {}
           AND ($5::timestamptz IS NULL OR updated_at < $5::timestamptz OR (updated_at = $5::timestamptz AND id > $6::uuid))
         ORDER BY updated_at DESC, id LIMIT $3",
        query_words_sql("name || ' ' || coalesce(subject, '')", 4)
    );
    let found = rows(
        db,
        &sql,
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(limit + 1),
            Param::array(&query_words(input_str(&input, "query"))),
            Param::from(at),
            Param::from(after_id),
        ],
    )
    .await?;
    let shown: Vec<Value> = found.iter().take(limit as usize).map(|r| r.to_json()).collect();
    let cursor = match shown.last() {
        Some(last) if found.len() as i64 > limit => Some(keyset_cursor(&[s(last, "at_key").to_owned(), s(last, "id").to_owned()])),
        _ => None,
    };
    let drafts = sees_drafts(&ctx, &place).await?;
    Ok(json!({
        "templates": shown.iter().map(|row| template_out(row, drafts)).collect::<Vec<_>>(),
        "cursor": cursor,
        "cards": shown.iter().map(template_card).collect::<Vec<_>>(),
        "nextCursor": cursor,
    }))
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let row = live_template(db_of(&ctx)?, &place, input_str(&input, "id").unwrap_or_default(), false).await?.ok_or_else(not_found)?;
    Ok(template_out(&row, sees_drafts(&ctx, &place).await?))
}

async fn export(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = live_template(db, &place, input_str(&input, "id").unwrap_or_default(), false).await?.ok_or_else(not_found)?;
    let blocks = blocks_of(db, &place).await?;
    let mut document = list_of(&row, "document");
    let mut depth = 0;
    while depth < 5 && !block_ids_in(&document).is_empty() {
        for block_id in block_ids_in(&document) {
            document = detach(&document, &block_id, blocks.get(&block_id).map(Vec::as_slice).unwrap_or_default());
        }
        depth += 1;
    }
    Ok(json!({ "id": row.get("id"), "name": row.get("name"), "subject": row.get("subject"), "usesBrandStyles": row.get("uses_brand_styles"), "document": document }))
}

fn values_input(value: Option<&Value>) -> Vec<(String, String)> {
    value.and_then(Value::as_object).map(|o| o.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_owned())).collect()).unwrap_or_default()
}

async fn render(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let draft = input.get("draft") == Some(&Value::Bool(true));
    if ctx.tenant.principal.kind == PrincipalKind::Visitor
        && (ctx.via.last().map(String::as_str) != Some("campaigns.review-links.open") || input.get("contactId").is_some() || input.get("values").is_some() || draft)
    {
        return Err(not_found().into());
    }
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = live_template(db, &place, input_str(&input, "id").unwrap_or_default(), false).await?.ok_or_else(not_found)?;
    if draft && !sees_drafts(&ctx, &place).await? {
        return Err(forbidden("Only someone whose Role may change email templates sees a template's draft, its changes not yet published; render it without draft to see the published template.", None).into());
    }
    let mut shown = row.clone();
    if let Some(d) = row.get("draft").filter(|d| draft && !d.is_null()) {
        shown["name"] = d.get("name").cloned().unwrap_or(Value::Null);
        shown["subject"] = d.get("subject").cloned().unwrap_or(Value::Null);
        shown["document"] = d.get("document").cloned().unwrap_or(Value::Null);
    }
    if let Some(subject) = input.get("subject") {
        shown["subject"] = subject.clone();
    }
    let rendered = render_template(
        &ctx,
        db,
        &place,
        &shown,
        RenderOptions {
            contact_id: input_str(&input, "contactId"),
            values: values_input(input.get("values")),
            preview_text: input_str(&input, "previewText"),
            device: input_str(&input, "device").unwrap_or("desktop"),
            mode: input_str(&input, "mode").unwrap_or("light"),
        },
    )
    .await?;
    Ok(rendered.out())
}

fn test_addresses(input: &Value) -> Result<Vec<String>, Error> {
    let mut to: Vec<String> = Vec::new();
    for (i, raw) in input.get("to").and_then(Value::as_array).cloned().unwrap_or_default().iter().enumerate() {
        let raw = raw.as_str().unwrap_or_default();
        let Some(address) = normalise_email(raw) else { return Err(invalid(&format!("to.{i}"), format!("{raw} is not an email address.")).into()) };
        if !to.contains(&address) {
            to.push(address);
        }
    }
    Ok(to)
}

const TEST_DETAIL: &str = "A test, queued for sending. It counts in no statistics and raises no workflow event.";

async fn named_test_sender(db: &Db, place: &Place, raw: &str) -> Result<Value, Error> {
    let Some(sender) = sender_by_address(db, place, &address_at("from", raw)?).await? else {
        return Err(invalid("from", format!("{raw} is not one of this Sub-account's sending addresses.")).into());
    };
    if !can_send(live_domain(db, place, &sender.string("domain_id"), false).await?.as_ref()) {
        return Err(invalid("from", format!("{} is not a verified sender address yet; finish its domain's DNS records first.", sender.string("address"))).into());
    }
    Ok(sender.to_json())
}

async fn test_sender(db: &Db, place: &Place, user_id: Option<&str>) -> Result<Option<Value>, Error> {
    if let Some(preferred) = default_sender(db, place, user_id).await? {
        if live_domain(db, place, &preferred.string("domain_id"), false).await?.is_some_and(|d| d.string("status") == "verified") {
            return Ok(Some(preferred.to_json()));
        }
    }
    Ok(one(
        db,
        "SELECT s.* FROM email_senders s JOIN email_domains d ON d.sub_account_id = s.sub_account_id AND d.account_id = s.account_id AND d.id = s.domain_id
     WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.deleted_at IS NULL AND d.deleted_at IS NULL AND d.status = 'verified' ORDER BY s.created_at, s.id LIMIT 1",
        params![place.sub_account_id.as_str(), place.account_id.as_str()],
    )
    .await?
    .map(|r| r.to_json()))
}

fn test_email(address: &str, from: &Option<Value>, from_address: String, from_name: String, subject: String, html: Option<String>, text: String, template_id: Option<String>, reply_to: Option<String>) -> NewEmail {
    let _ = from;
    NewEmail {
        to: vec![address.to_owned()],
        from: from_address,
        from_name: Some(from_name),
        subject,
        html,
        text: Some(text),
        template_id,
        purpose: "informational:test".into(),
        status: "queued".into(),
        status_detail: Some(TEST_DETAIL.into()),
        reply_to,
        via: "ours".into(),
        test: true,
        ..NewEmail::default()
    }
}

async fn send_test(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = live_template(db, &place, input_str(&input, "id").unwrap_or_default(), false).await?.ok_or_else(not_found)?;
    let to = test_addresses(&input)?;
    let mut shown = row.clone();
    if let Some(subject) = input.get("subject") {
        shown["subject"] = subject.clone();
    }
    let rendered = render_template(
        &ctx,
        db,
        &place,
        &shown,
        RenderOptions { contact_id: input_str(&input, "contactId"), values: Vec::new(), preview_text: input_str(&input, "previewText"), device: "desktop", mode: "light" },
    )
    .await?;
    let from = match input_str(&input, "from") {
        None => test_sender(db, &place, user_of(&ctx).as_deref()).await?,
        Some(raw) => Some(named_test_sender(db, &place, raw).await?),
    };
    let reply_to = match input_str(&input, "replyTo") {
        None => from.as_ref().and_then(|f| f.get("reply_to")).and_then(Value::as_str).map(str::to_owned),
        Some(raw) => Some(verified_reply_to(db, &place, "replyTo", raw).await?),
    };
    let from_address = match from.as_ref().and_then(|f| f.get("address")).and_then(Value::as_str) {
        Some(address) => address.to_owned(),
        None => email().neutral_from().await?,
    };
    let plain = is_plain(&list_of(&row, "document"));
    let mut out = Vec::new();
    for address in &to {
        let from_name = match input_str(&input, "fromName") {
            Some(name) => name.to_owned(),
            None => sender_name(db, &place, from.as_ref().and_then(|f| f.get("display_name")).and_then(Value::as_str)).await?,
        };
        let new = test_email(
            address,
            &from,
            from_address.clone(),
            from_name,
            format!("[Test] {}", rendered.subject),
            if plain { None } else { Some(rendered.html.clone()) },
            rendered.text.clone(),
            Some(s(&row, "id").to_owned()),
            reply_to.clone(),
        );
        let email_row = insert_email(&ctx, db, &place, new).await?;
        out.push(email_out(&email_row));
    }
    Ok(json!({ "emails": out }))
}

async fn send_words_test(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let to = test_addresses(&input)?;
    let from = test_sender(db, &place, user_of(&ctx).as_deref()).await?;
    let html = match input_str(&input, "html") {
        None => None,
        Some(html) => Some(clean_html(&email().platform()?.seams, html)?),
    };
    let from_address = match from.as_ref().and_then(|f| f.get("address")).and_then(Value::as_str) {
        Some(address) => address.to_owned(),
        None => email().neutral_from().await?,
    };
    let reply_to = from.as_ref().and_then(|f| f.get("reply_to")).and_then(Value::as_str).map(str::to_owned);
    let mut out = Vec::new();
    for address in &to {
        let from_name = sender_name(db, &place, from.as_ref().and_then(|f| f.get("display_name")).and_then(Value::as_str)).await?;
        let new = test_email(
            address,
            &from,
            from_address.clone(),
            from_name,
            format!("[Test] {}", input_str(&input, "subject").unwrap_or_default()),
            html.clone(),
            input_str(&input, "text").unwrap_or_default().to_owned(),
            None,
            reply_to.clone(),
        );
        let email_row = insert_email(&ctx, db, &place, new).await?;
        out.push(email_out(&email_row));
    }
    Ok(json!({ "emails": out }))
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = live_template(db, &place, input_str(&input, "id").unwrap_or_default(), true).await?.ok_or_else(not_found)?;
    let id = s(&before, "id").to_owned();
    db.query(
        "UPDATE email_templates SET deleted_at = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str(), iso_ms(ctx.now())],
    )
    .await?;
    let after = load_row(db, &place, &TEMPLATE, &id, false).await?.ok_or_else(|| Error::other("the template went missing"))?;
    log_change_json(&ctx, &TEMPLATE, Some(&before), &after.to_json());
    Ok(template_out(&before, true))
}

fn view() -> Permission {
    Permission { module: "email", action: RoleAction::View }
}

fn edit() -> Permission {
    Permission { module: "email", action: RoleAction::Edit }
}

fn test_spends() -> Option<Spends> {
    Some(Spends {
        estimate: Arc::new(|input, _| {
            let n = input.get("to").and_then(Value::as_array).map_or(0, Vec::len);
            CostEstimate { amount_micros: 100 * n as i64, currency: "USD".into(), description: format!("A test email to {n} address{}", if n == 1 { "" } else { "es" }) }
        }),
        reserve: None,
        when_refused: None,
        named: None,
    })
}

pub fn template_tools() -> Vec<Tool> {
    let doc = json!([{ "type": "heading", "props": { "text": "Welcome, {{contact.first_name|there}}" } }, { "type": "text", "props": { "text": "Glad you are here." } }]);
    let create_tool = record_tool(Tool {
        name: "email-templates.create",
        title: "Create an email template",
        description: "Use this to create an email template from email-safe components (builder.components.list with kind email lists them and their props: section, columns, column, heading, text, image, button, divider, spacer, social, footer, html, and block for a reusable block of this Sub-account by props.blockId). Any block takes props.show (\"desktop\" or \"phone\": shown on that kind of screen only; classic Outlook shows what desktops show) and, but a spacer, props.padding (its space above and below in pixels); a text or footer with props.marks true reads **bold**, *italic*, [words](https://link) and lines starting \"- \" or \"1. \" as lists; a column takes props.width (per cent of its row). Merge fields such as {{contact.first_name|there}} take a fallback. Version 1 comes back with its render checks per mail app, device and mode.",
        input: z::object([
            ("name", z::string().trim().min(1)),
            ("subject", header_text().default(json!(""))),
            ("document", z::array(component())),
            ("usesBrandStyles", z::boolean().default(json!(true))),
        ]),
        output: template(),
        tables: vec!["email_templates"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "email", action: RoleAction::Create },
        copy: template_copy(),
        examples: vec![json!({ "name": "Welcome", "subject": "Welcome {{contact.first_name|there}}", "document": doc })],
        handler: handler(create),
        ..Tool::default()
    });
    let update_tool = record_tool(Tool {
        name: "email-templates.update",
        title: "Change an email template",
        description: "Use this to change and publish an email template: each save is a new version, with its render checks, which every send then uses, and the draft (email-templates.drafts.save) is cleared. Components take what email-templates.create takes (props.show, props.padding, props.marks on a text or footer, a column's props.width). Components outside the email-safe set refuse the save; a merge field we do not know renders empty. detachBlockIds gives the template its own copy of those reusable blocks, so they change alone.",
        input: z::object([
            ("id", crate::schemas::id()),
            ("name", z::string().trim().min(1).optional()),
            ("subject", header_text().optional()),
            ("document", z::array(component()).optional()),
            ("usesBrandStyles", z::boolean().optional()),
            ("detachBlockIds", z::array(crate::schemas::id()).optional()),
        ]),
        output: template(),
        tables: vec!["email_templates"],
        action_class: ActionClass::Reversible,
        permission: edit(),
        copy: template_copy(),
        examples: vec![json!({ "id": EXAMPLE_ID, "name": "Welcome again" })],
        handler: handler(update),
        ..Tool::default()
    });
    let restore_tool = record_tool(Tool {
        name: "email-templates.versions.restore",
        title: "Restore a template version",
        description: "Restores an earlier version of a template by saving a new version equal to it.",
        input: z::object([("id", crate::schemas::id()), ("version", z::number().int().positive())]),
        output: template(),
        tables: vec!["email_templates"],
        action_class: ActionClass::Reversible,
        permission: edit(),
        copy: template_copy(),
        examples: vec![json!({ "id": EXAMPLE_ID, "version": 1 })],
        handler: handler(restore),
        ..Tool::default()
    });
    let draft_saved = template().extend([("stale", z::boolean())]);
    let draft_save_tool = record_tool(Tool {
        name: "email-templates.drafts.save",
        title: "Save an email template's draft",
        description: "Use this to keep changes to an email template as its draft without publishing them (the builder saves one as the user edits): its name, subject and document, and the published version they start from. Sends keep using the published template until email-templates.update saves it; a draft equal to the published template is cleared. Takes the same components as email-templates.update, and only this Sub-account's reusable blocks. A version the template never had is refused; a draft started from an older version than the one published since is still kept, answered stale true, and Save then publishes it over the newer one.",
        input: z::object([
            ("id", crate::schemas::id()),
            ("name", z::string().max(500).optional()),
            ("subject", header_text().optional()),
            ("document", z::array(component())),
            ("version", z::number().int().positive()),
        ]),
        output: draft_saved,
        tables: vec!["email_templates"],
        action_class: ActionClass::Reversible,
        permission: edit(),
        copy: template_copy(),
        examples: vec![json!({ "id": EXAMPLE_ID, "subject": "Welcome, {{contact.first_name|there}}", "document": doc, "version": 1 })],
        handler: handler(draft_save),
        ..Tool::default()
    });
    let draft_discard_tool = record_tool(Tool {
        name: "email-templates.drafts.discard",
        title: "Discard an email template's draft",
        description: "Use this to throw away an email template's draft, the changes not yet published; the published template stays as it is. Undo brings the draft back.",
        input: z::object([("id", crate::schemas::id())]),
        output: template(),
        tables: vec!["email_templates"],
        action_class: ActionClass::Reversible,
        permission: edit(),
        copy: template_copy(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(draft_discard),
        ..Tool::default()
    });
    let remove_tool = record_tool(Tool {
        name: "email-templates.delete",
        title: "Delete an email template",
        description: "Deletes an email template, to the trash: undo brings it back with its versions. Workflow steps and triggers that name it keep the id; a draft that filters on it must pick another before it is published.",
        input: z::object([("id", crate::schemas::id())]),
        output: template(),
        tables: vec!["email_templates"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "email", action: RoleAction::Delete },
        copy: template_copy(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(remove),
        ..Tool::default()
    });
    let list_output = {
        let base = page("templates", template());
        let cards = template_cards_page();
        let shape: Vec<(String, z::Schema)> = cards.shape().map(<[(String, z::Schema)]>::to_vec).unwrap_or_default();
        base.extend(shape.iter().map(|(k, v)| (k.as_str(), v.clone())))
    };
    let list_tool = record_tool(Tool {
        name: "email-templates.list",
        title: "List email templates",
        description: "Lists the email templates of the Sub-account, newest change first, also as template cards (cards). query matches words in the name or subject.",
        input: template_list_input_with(page_input()),
        output: list_output,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: view(),
        examples: vec![json!({ "limit": 50 })],
        handler: handler(list),
        ..Tool::default()
    });
    let get_tool = record_tool(Tool {
        name: "email-templates.get",
        title: "Get an email template",
        description: "One email template of the Sub-account, with its current version, and its draft (changes not yet published) when the caller may change templates (null otherwise).",
        input: z::object([("id", crate::schemas::id())]),
        output: template(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: view(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(get),
        ..Tool::default()
    });
    let export_tool = record_tool(Tool {
        name: "email-templates.export",
        title: "Read an email template to copy it",
        description: "An email template as another Sub-account makes it again (a Snapshot carries it this way): its name, subject, whether it uses the Brand's styles, and its document with every global block it places put in place as its own components, since a global block belongs to this Sub-account. Versions, render checks and sends stay here.",
        input: z::object([("id", crate::schemas::id())]),
        output: z::object([
            ("id", crate::schemas::id()),
            ("name", z::string()),
            ("subject", z::string()),
            ("usesBrandStyles", z::boolean()),
            ("document", z::array(component())),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: view(),
        copy: CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("A Snapshot copies templates through email-templates.create and .update.") },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(export),
        ..Tool::default()
    });
    let mut principals = PRINCIPALS.to_vec();
    principals.push(PrincipalKind::Visitor);
    let render_tool = record_tool(Tool {
        name: "email-templates.render",
        title: "Preview an email template",
        description: "Renders a template for a Contact, or with given merge values, on desktop or mobile, in light or dark mode. Fields the caller's Role hides render as their fallback. With draft true it renders the template's draft (changes not yet published), which only one who may change templates may ask.",
        input: z::object([
            ("id", crate::schemas::id()),
            ("contactId", crate::schemas::id().optional()),
            ("subject", header_text().max(998).optional()),
            ("values", json_param(z::record(z::string(), z::string())).optional()),
            ("previewText", z::string().max(500).optional()),
            ("draft", json_param(z::boolean()).optional()),
            ("device", z::enumeration(&["desktop", "mobile"]).default(json!("desktop"))),
            ("mode", z::enumeration(&["light", "dark"]).default(json!("light"))),
        ]),
        output: z::object([
            ("subject", z::string()),
            ("html", z::string()),
            ("text", z::string()),
            ("device", z::enumeration(&["desktop", "mobile"])),
            ("mode", z::enumeration(&["light", "dark"])),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: view(),
        principals,
        visitor: Some(VisitorEntry {
            turnstile: false,
            token: Arc::new(|_: &Value| -> Option<PublicToken> { None }),
            host: false,
            portal_host: false,
            form_on: None,
            may_call: vec!["brands.theme.get"],
            own_object: false,
            proves: None,
            allowed_hosts: None,
        }),
        examples: vec![json!({ "id": EXAMPLE_ID, "mode": "dark", "device": "mobile" })],
        handler: handler(render),
        ..Tool::default()
    });
    let send_test_tool = record_tool(Tool {
        name: "email-templates.send-test",
        title: "Send a test email",
        description: "Sends a template as a test to up to 5 addresses, from the caller's default sender (or a sender address named in from, such as an email Campaign's), with the template's subject or one given (merge fields filled for contactId). Tests are marked as tests: no workflow event and no statistics count them.",
        input: z::object([
            ("id", crate::schemas::id()),
            ("to", z::array(z::string()).min(1).max(5)),
            ("contactId", crate::schemas::id().optional()),
            ("subject", header_text().min(1).max(998).optional()),
            ("previewText", z::string().max(500).optional()),
            ("from", z::string().max(320).optional()),
            ("fromName", header_text().trim().min(1).max(200).optional()),
            ("replyTo", z::string().max(320).optional()),
        ]),
        output: z::object([("emails", z::array(email_record()))]),
        tables: vec!["email_messages"],
        action_class: ActionClass::Irreversible,
        permission: Permission { module: "conversations", action: RoleAction::Send },
        includes: vec![SEND_LIMIT_CHECK],
        spends: test_spends(),
        examples: vec![json!({ "id": EXAMPLE_ID, "to": ["owner-of-harbor@harbor.example"] })],
        handler: handler(send_test),
        ..Tool::default()
    });
    let send_words_tool = record_tool(Tool {
        name: "email.tests.send",
        title: "Send a test of an email",
        description: "Sends an email's subject and words as a test to up to 5 addresses, from the caller's default sender, such as a snippet tried on oneself. Tests are marked as tests: no workflow event and no statistics count them.",
        input: z::object([
            ("to", z::array(z::string()).min(1).max(5)),
            ("subject", header_text()),
            ("text", z::string().min(1).max(100_000)),
            ("html", z::string().max(500_000).optional()),
        ]),
        output: z::object([("emails", z::array(email_record()))]),
        tables: vec!["email_messages"],
        action_class: ActionClass::Irreversible,
        permission: Permission { module: "conversations", action: RoleAction::Send },
        includes: vec![SEND_LIMIT_CHECK],
        spends: test_spends(),
        examples: vec![json!({ "to": ["owner-of-harbor@harbor.example"], "subject": "Opening hours", "text": "We open at 9am." })],
        handler: handler(send_words_test),
        ..Tool::default()
    });
    vec![create_tool, update_tool, restore_tool, draft_save_tool, draft_discard_tool, remove_tool, list_tool, get_tool, export_tool, render_tool, send_test_tool, send_words_tool]
}

fn block_document_check(document: &[Value]) -> Result<(), Error> {
    if let Some(problem) = unsafe_component(document, "document") {
        return Err(invalid(&problem.path, problem.message).into());
    }
    if document.iter().any(|c| c.get("type").and_then(Value::as_str) == Some("block")) {
        return Err(invalid("document", "A global block cannot place another global block.").into());
    }
    Ok(())
}

async fn block_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let document = docs(input.get("document")).unwrap_or_default();
    block_document_check(&document)?;
    let id = new_id();
    db.query(
        "INSERT INTO email_blocks (sub_account_id, account_id, id, name, document, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $6)",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(id.as_str()),
            Param::from(input_str(&input, "name").unwrap_or_default()),
            Param::json(&Value::Array(document)),
            Param::from(iso_ms(ctx.now())),
        ],
    )
    .await?;
    let row = live_block(db, &place, &id, false).await?.ok_or_else(|| Error::other("the new block is missing"))?;
    log_change_json(&ctx, &BLOCK, None, &row);
    block_out(db, &place, &row).await
}

async fn block_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = live_block(db, &place, input_str(&input, "id").unwrap_or_default(), true).await?.ok_or_else(not_found)?;
    let given = docs(input.get("document"));
    if let Some(document) = &given {
        block_document_check(document)?;
    }
    let name = input_str(&input, "name").unwrap_or(s(&before, "name")).to_owned();
    let document = given.unwrap_or_else(|| list_of(&before, "document"));
    if name == s(&before, "name") && same_value(&Value::Array(document.clone()), before.get("document").unwrap_or(&Value::Null)) {
        let mut out = block_out(db, &place, &before).await?;
        out["templatesUpdated"] = json!(0);
        return Ok(kept(&ctx, out));
    }
    let id = s(&before, "id").to_owned();
    db.query(
        "UPDATE email_blocks SET name = $4, document = $5, updated_at = $6, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(id.as_str()),
            Param::from(name.as_str()),
            Param::json(&Value::Array(document)),
            Param::from(iso_ms(ctx.now())),
        ],
    )
    .await?;
    let after = live_block(db, &place, &id, false).await?.ok_or_else(|| Error::other("the block went missing"))?;
    log_change_json(&ctx, &BLOCK, Some(&before), &after);
    let mut out = block_out(db, &place, &after).await?;
    let count = out.get("usedBy").and_then(Value::as_array).map_or(0, Vec::len);
    out["templatesUpdated"] = json!(count);
    Ok(out)
}

async fn block_remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = live_block(db, &place, input_str(&input, "id").unwrap_or_default(), true).await?.ok_or_else(not_found)?;
    let block_id = s(&before, "id").to_owned();
    let block_document = list_of(&before, "document");
    for id in placers_of(db, &place, &block_id).await? {
        let Some(template) = live_template(db, &place, &id, true).await? else { continue };
        let detached_ids = strs(template.get("detached_block_ids"));
        let published = block_ids_in(&list_of(&template, "document")).contains(&block_id) && !detached_ids.contains(&block_id);
        let mut detached = detached_ids.clone();
        if published {
            detached.push(block_id.clone());
        }
        let document = if published { detach(&list_of(&template, "document"), &block_id, &block_document) } else { list_of(&template, "document") };
        let draft = match template.get("draft") {
            Some(d) if !d.is_null() => {
                let mut d = d.clone();
                d["document"] = Value::Array(detach(&list_of(&d, "document"), &block_id, &block_document));
                d
            }
            _ => Value::Null,
        };
        let next = Next {
            name: s(&template, "name").to_owned(),
            subject: s(&template, "subject").to_owned(),
            document,
            detached,
            uses_brand_styles: template["uses_brand_styles"] == true,
            draft: Some(draft),
        };
        save_template(&ctx, db, &place, &template, next).await?;
    }
    db.query(
        "UPDATE email_blocks SET deleted_at = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), block_id.as_str(), iso_ms(ctx.now())],
    )
    .await?;
    let after = load_row(db, &place, &BLOCK, &block_id, false).await?.ok_or_else(|| Error::other("the block went missing"))?;
    let after = after.to_json();
    log_change_json(&ctx, &BLOCK, Some(&before), &after);
    Ok(json!({ "id": before.get("id"), "name": before.get("name"), "document": before.get("document"), "usedBy": [], "version": number_of(after.get("version")) }))
}

async fn block_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(50);
    let (at, after_id) = keyset_values(input_str(&input, "cursor"))?;
    let sql = format!(
        "SELECT *, updated_at::text AS at_key FROM email_blocks WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL
           AND {}
           AND ($5::timestamptz IS NULL OR updated_at < $5::timestamptz OR (updated_at = $5::timestamptz AND id > $6::uuid))
         ORDER BY updated_at DESC, id LIMIT $3",
        query_words_sql("name", 4)
    );
    let found = rows(
        db,
        &sql,
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(limit + 1),
            Param::array(&query_words(input_str(&input, "query"))),
            Param::from(at),
            Param::from(after_id),
        ],
    )
    .await?;
    let shown: Vec<Value> = found.iter().take(limit as usize).map(|r| r.to_json()).collect();
    let placing: Vec<Value> = rows(
        db,
        "SELECT id, name, document, detached_block_ids FROM email_templates WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL
           AND document::text LIKE '%\"blockId\"%' ORDER BY created_at, id",
        params![place.sub_account_id.as_str(), place.account_id.as_str()],
    )
    .await?
    .iter()
    .map(|r| r.to_json())
    .collect();
    let used_by = |block_id: &str| -> Vec<Value> {
        placing
            .iter()
            .filter(|t| block_ids_in(&list_of(t, "document")).iter().any(|b| b == block_id) && !strs(t.get("detached_block_ids")).iter().any(|b| b == block_id))
            .map(|t| json!({ "id": t.get("id"), "name": t.get("name") }))
            .collect()
    };
    let cursor = match shown.last() {
        Some(last) if found.len() as i64 > limit => Some(keyset_cursor(&[s(last, "at_key").to_owned(), s(last, "id").to_owned()])),
        _ => None,
    };
    Ok(json!({
        "blocks": shown.iter().map(|row| json!({ "id": row.get("id"), "name": row.get("name"), "document": row.get("document"), "usedBy": used_by(s(row, "id")), "version": number_of(row.get("version")) })).collect::<Vec<_>>(),
        "cursor": cursor,
    }))
}

pub fn block_tools() -> Vec<Tool> {
    let footer = json!([{ "type": "footer", "props": { "text": "1 Harbor Street, Washington DC" } }]);
    let create_tool = record_tool(Tool {
        name: "email-blocks.create",
        title: "Add a global block",
        description: "Adds a global block: email-safe components that templates place by id (a component {type: \"block\", props: {blockId}}), so one change reaches them all.",
        input: z::object([("name", z::string().trim().min(1)), ("document", z::array(component()))]),
        output: block(),
        tables: vec!["email_blocks"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "email", action: RoleAction::Create },
        examples: vec![json!({ "name": "Footer", "document": footer })],
        handler: handler(block_create),
        ..Tool::default()
    });
    let update_tool = record_tool(Tool {
        name: "email-blocks.update",
        title: "Change a global block",
        description: "Changes a global block everywhere it is placed, except in templates that detached their own copy. Says how many templates the change reached.",
        input: z::object([("id", crate::schemas::id()), ("name", z::string().trim().min(1).optional()), ("document", z::array(component()).optional())]),
        output: block().extend([("templatesUpdated", z::number().int().nonnegative())]),
        tables: vec!["email_blocks"],
        action_class: ActionClass::Reversible,
        permission: edit(),
        examples: vec![json!({ "id": EXAMPLE_ID, "name": "Footer, new address" })],
        handler: handler(block_update),
        ..Tool::default()
    });
    let remove_tool = record_tool(Tool {
        name: "email-blocks.delete",
        title: "Delete a global block",
        description: "Deletes a global block. Each template that places it keeps a copy of its components in its own document, as a new version; a template whose draft places it keeps a copy in the draft.",
        input: z::object([("id", crate::schemas::id())]),
        output: block(),
        tables: vec!["email_blocks", "email_templates"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "email", action: RoleAction::Delete },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(block_remove),
        ..Tool::default()
    });
    let mut list_input = vec![("query", z::string().trim().max(200).optional())];
    list_input.extend(page_input());
    let list_tool = record_tool(Tool {
        name: "email-blocks.list",
        title: "List global blocks",
        description: "Use this to see the global blocks (reusable email blocks) of the Sub-account, newest change first: each with its components and the templates that place it and have not detached their own copy (usedBy). query matches words in the name.",
        input: z::object(list_input),
        output: page("blocks", block()),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: view(),
        examples: vec![json!({ "limit": 50 }), json!({ "query": "footer" })],
        handler: handler(block_list),
        ..Tool::default()
    });
    vec![create_tool, update_tool, remove_tool, list_tool]
}

const SENDER_SCORE: f64 = 4.0;

fn score_of(code: &str) -> f64 {
    match code {
        "broken-link" => 3.0,
        "image-text-balance" => 2.5,
        "subject" => 2.0,
        "unknown-merge-field" | "placeholder-link" => 0.0,
        _ => 1.0,
    }
}

async fn sender_warning(db: &Db, place: &Place, from: &str) -> Result<Option<Value>, Error> {
    let address = address_key(from);
    let sender = sender_by_address(db, place, &address).await?;
    let domain = match &sender {
        Some(sender) => live_domain(db, place, &sender.string("domain_id"), false).await?,
        None => {
            let at = address.rfind('@').map_or(0, |i| i + 1);
            domain_by_name(db, place, &address[at..]).await?
        }
    };
    let Some(domain) = domain else {
        return Ok(Some(json!({
            "code": "sender-authentication",
            "message": format!("{from} is not on a sending domain of this Sub-account, so mail apps cannot confirm the email is from you."),
            "fix": "Send from an address on a verified sending domain.",
            "blocking": true,
        })));
    };
    if domain.string("status") == "verified" {
        return Ok(None);
    }
    let records = domain.value("records").as_array().cloned().unwrap_or_default();
    let kinds = failing_kinds(&records);
    let problems: Vec<String> = records
        .iter()
        .filter(|r| r.get("status").and_then(Value::as_str) != Some("verified"))
        .map(|r| r.get("problem").and_then(Value::as_str).unwrap_or("").to_owned())
        .filter(|p| !p.is_empty())
        .collect();
    let name = domain.string("domain");
    let plural = if kinds.len() == 1 { "" } else { "s" };
    let joined = problems.join(" ");
    Ok(Some(json!({
        "code": "sender-authentication",
        "message": format!("The {} record{plural} of {name} {} the check, so mail apps cannot confirm the email is from you.", kinds.join(", "), if kinds.len() == 1 { "fails" } else { "fail" }),
        "fix": if joined.is_empty() { format!("Publish the {} record{plural} of {name} and run the check again.", kinds.join(", ")) } else { joined },
        "blocking": true,
    })))
}

async fn spam_check(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut extra = Vec::new();
    let mut subject = input_str(&input, "subject").unwrap_or("").to_owned();
    let content = if let Some(template_id) = input_str(&input, "templateId") {
        let row = live_template(db, &place, template_id, false).await?.ok_or_else(not_found)?;
        let document = list_of(&row, "document");
        let content = document_content(&document, &blocks_of(db, &place).await?);
        subject = input_str(&input, "subject").unwrap_or(s(&row, "subject")).to_owned();
        if let Some(unknown) = unknown_field_warning(&ctx, &document, &subject).await? {
            extra.push(unknown);
        }
        content
    } else if let Some(html) = input_str(&input, "html") {
        html_content(html)
    } else {
        return Err(invalid("templateId", "Give a template in \"templateId\", or the email in \"html\".").into());
    };
    let mut warnings = content_warnings(&content, &subject);
    warnings.extend(extra);
    if let Some(from) = input_str(&input, "from") {
        if let Some(sender) = sender_warning(db, &place, from).await? {
            warnings.push(sender);
        }
    }
    let total: f64 = warnings
        .iter()
        .map(|w| {
            let code = w.get("code").and_then(Value::as_str).unwrap_or_default();
            if code == "sender-authentication" { SENDER_SCORE } else { score_of(code) }
        })
        .sum();
    Ok(json!({ "score": total.min(10.0), "warnings": warnings }))
}

pub fn spam_check_tool() -> Tool {
    record_tool(Tool {
        name: "email.spam-check",
        title: "Check an email for spam problems",
        description: "Checks a template, or HTML, for what spam filters dislike: broken links, mostly images, the subject, a sender whose domain fails its DNS check (naming the record), and merge fields we do not know, which render empty (a warning only). Gives a score from 0 (clean) to 10 and each warning with its fix.",
        input: z::object([
            ("templateId", crate::schemas::id().optional()),
            ("from", z::string().optional()),
            ("subject", z::string().optional()),
            ("html", z::string().optional()),
        ]),
        output: z::object([("score", z::number().min(0).max(10)), ("warnings", z::array(spam_warning()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: view(),
        examples: vec![json!({ "html": "<p>Our spring range is in. <a href=\"https://acme.example/range\">See it</a></p>", "subject": "Spring range" })],
        handler: handler(spam_check),
        ..Tool::default()
    })
}
