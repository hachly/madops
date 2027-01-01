// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use madops_base::context::{ChangeLine, Ctx, NestedCallOptions, kept};
use madops_base::db::{Db, Param, Row};
use madops_base::error::Error;
use madops_base::kit::{NewPublicToken, add_public_token, bearer_text, uuidv7};
use madops_base::record::country::place_language;
use madops_base::record::csv::to_csv;
use madops_base::record::kinds::standard_values;
use madops_base::record::merge::{MergeSpot, fill_merge_fields, merge_fields_in};
use madops_base::record::merge_fields::{canonical_merge_field, contact_merge_field, MergeWords, contact_merge_text, unknown_merge_fields};
use madops_base::record::state::Restored;
use madops_base::record::{EXAMPLE_ID, PRINCIPALS, Place, RecordUndoTarget, db_of, hold_records, invalid, json_object, not_found, one, place_country, place_of, place_zone, record_tool, rows, text};
use madops_base::seams::engine::{ScheduledEventInput, due_event, schedule_event, take_due};
use madops_base::seams::pages::{BrandTheme, Document, Fill, FillSpot, PrintOptions, render_pdf, resolve_tokens};
use madops_base::shared::js;
use madops_base::shared::wall_clock::date_of;
use madops_base::shared::words;
use madops_base::shared::templates::{TemplateCard, card_matches, template_cards_page, template_list_input, text_preview};
use madops_base::shared::merge_fields::{MergeFieldUse, MergeGrammar, merge_field_uses};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, PublicToken, RoleAction, SensitiveKind, Sensitivity, TakesAway, Tool, UndoRule, VisitorEntry, handler};
use madops_base::z;
use madops_base::z::Schema;
use rand::RngExt;
use serde_json::{Value, json};

use super::common::{ID, actor, held_contacts, instant, name_of, require_contacts};
use super::portal::business_name;
use crate::access::member_here;
use crate::members::{contact_email, live_member, member_name};
use crate::portal::{PORTAL_URL_CALLS, portal_action, portal_of_place, portal_url};
use crate::store::{Find, NewObject, ObjectPatch, ObjectRow, find_object, get_object, insert_object, list_objects, log_object, member_data, patch_holds, update_object, config_copy};
use crate::util::{at, at_opt, big, iso, iso_value, ms_of};
use crate::store::permission;

pub const CERTIFICATE_LINE: &str = "membership-certificate";
pub const VERIFY_TOKEN: &str = "memberships.certificate";
pub const CERTIFICATE_ISSUED: &str = "memberships.certificate.issued";
const CERTIFICATE_EXPIRING: &str = "memberships.certificate.expiring";
const REMIND_TOOL: &str = "memberships.certificates.remind";
const REMIND_PURPOSE: &str = "informational:portal-certificates";
const DAY_MS: i64 = 86_400_000;

fn template_out_schema() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("name", z::string()),
        ("title", z::string()),
        ("body", z::string()),
        ("fallbacks", z::record(z::string(), z::string())),
        ("expiresDays", z::number().int().nullable()),
        ("reminderDays", z::number().int().nullable()),
        ("projectId", ID.clone().nullable()),
    ])
}

fn status_schema() -> Schema {
    z::enumeration(&["valid", "expired", "revoked"])
}

fn certificate_out_schema() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("templateId", ID.clone()),
        ("contactId", ID.clone()),
        ("number", z::string()),
        ("holderName", z::string()),
        ("title", z::string()),
        ("body", z::string()),
        ("status", status_schema()),
        ("issuedAt", instant()),
        ("expiresAt", instant().nullable()),
        ("revokedAt", instant().nullable()),
        ("verification", z::string().nullable()),
    ])
}

#[derive(Clone, Debug, PartialEq)]
pub struct CertificateRow {
    pub id: String,
    pub template_id: String,
    pub contact_id: String,
    pub number: String,
    pub holder_name: String,
    pub title: String,
    pub fields: Value,
    pub issued_at: i64,
    pub expires_at: Option<i64>,
    pub revoked_at: Option<i64>,
    pub version: i64,
}

impl CertificateRow {
    fn from_row(row: &Row) -> Self {
        Self {
            id: row.string("id"),
            template_id: row.string("template_id"),
            contact_id: row.string("contact_id"),
            number: row.string("number"),
            holder_name: row.string("holder_name"),
            title: row.string("title"),
            fields: row.value("fields"),
            issued_at: ms_of(row, "issued_at"),
            expires_at: row.ms("expires_at"),
            revoked_at: row.ms("revoked_at"),
            version: big(row, "version"),
        }
    }

    fn body(&self) -> String {
        self.fields.get("body").and_then(Value::as_str).unwrap_or("").to_owned()
    }
}

const COLUMNS: &str = "id, template_id, contact_id, number, holder_name, title, fields, issued_at, expires_at, revoked_at, version";

fn part(kind: &str, props: Value, children: Option<Vec<Value>>) -> Value {
    match children {
        None => json!({ "type": kind, "props": props }),
        Some(children) => json!({ "type": kind, "props": props, "children": children }),
    }
}

fn default_layout() -> Result<Document, Error> {
    let layout = json!({
        "format": madops_base::seams::pages::FORMAT_VERSION,
        "kind": "print",
        "body": [
            part("page-footer", json!({}), Some(vec![part("text", json!({ "text": "{{sub_account.name|}}", "align": "center" }), None)])),
            part("spacer", json!({ "height": 80 }), None),
            part("heading", json!({ "text": "{{data.title|Certificate}}", "level": 1, "align": "center" }), None),
            part("spacer", json!({ "height": 24 }), None),
            part("heading", json!({ "text": "{{data.name|}}", "level": 2, "align": "center" }), None),
            part("text", json!({ "text": "{{data.body|}}", "align": "center" }), None),
            part("spacer", json!({ "height": 24 }), None),
            part("divider", json!({}), None),
            part("text", json!({ "text": "{{data.issued|}}", "align": "center" }), None),
            part("text", json!({ "text": "{{data.number|}}", "align": "center" }), None),
        ],
    });
    serde_json::from_value(layout).map_err(|e| Error::other(e.to_string()))
}

struct Texts(BTreeMap<&'static str, String>);

impl Fill for Texts {
    fn value(&self, field: &str, _spot: &FillSpot) -> Option<String> {
        self.0.get(field).cloned()
    }

    fn known(&self, _field: &str) -> bool {
        true
    }
}

async fn default_pdf(ctx: &Ctx, place: &Place, c: &CertificateRow) -> Result<Vec<u8>, Error> {
    let theme = ctx.tools().call("brands.theme.get", json!({})).await?;
    let db = db_of(ctx)?;
    let (language, country) = (place_language(db, place).await?, place_country(db, place).await?);
    let zone = place_zone(db, place).await?;
    let day = |ms: i64| words::long_day(language, date_of(ms, &zone).as_str(), country.as_deref());
    let issued = match c.expires_at {
        Some(until) => words::words(language, "server.pdf.issuedUntil", &[("day", &day(c.issued_at)), ("until", &day(until))]),
        None => words::words(language, "server.pdf.issued", &[("day", &day(c.issued_at))]),
    };
    let texts = Texts(BTreeMap::from([
        ("data.title", c.title.clone()),
        ("data.name", c.holder_name.clone()),
        ("data.body", c.body()),
        ("data.issued", issued),
        ("data.number", words::words(language, "server.pdf.certificateNumber", &[("number", &c.number)])),
        ("sub_account.name", madops_base::record::business_name(db, place).await?),
    ]));
    let theme: Option<BrandTheme> = theme.data().and_then(|d| serde_json::from_value(d.clone()).ok());
    let rendered = render_pdf(
        &ctx.services.seams(),
        &default_layout()?,
        PrintOptions {
            title: format!("{} {}", c.title, c.number),
            language,
            saved_at: Some(iso(c.issued_at)),
            tokens: resolve_tokens(theme.as_ref(), None),
            fill: Arc::new(texts),
            data: None,
            base: None,
            field: None,
            image: None,
            sandbox: None,
            max_pages: None,
            owner: Some(place.sub_account_id.clone()),
        },
    )
    .await?;
    Ok(rendered.bytes)
}

async fn shown_certificates(ctx: &Ctx, place: &Place, found: Vec<CertificateRow>) -> Result<Vec<CertificateRow>, Error> {
    if ctx.tenant.principal.kind == PrincipalKind::Member {
        return Ok(found);
    }
    let ids: Vec<String> = found.iter().map(|c| c.contact_id.clone()).collect();
    let hidden = madops_base::record::asked::unseen_ids(ctx, place, &ids).await?;
    Ok(found.into_iter().filter(|c| !hidden.contains(&c.contact_id)).collect())
}

async fn certificate_row(db: &Db, place: &Place, id: &str) -> Result<Option<CertificateRow>, Error> {
    let sql = format!("SELECT {COLUMNS} FROM membership_certificates WHERE sub_account_id = $1 AND account_id = $2 AND id = $3");
    Ok(one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?.map(|r| CertificateRow::from_row(&r)))
}

fn data_or(t: &ObjectRow, key: &str, fallback: Value) -> Value {
    match t.data.get(key) {
        None | Some(Value::Null) => fallback,
        Some(v) => v.clone(),
    }
}

fn template_out(t: &ObjectRow) -> Value {
    json!({
        "id": t.id,
        "name": t.name,
        "title": data_or(t, "title", json!(t.name)),
        "body": data_or(t, "body", json!("")),
        "fallbacks": data_or(t, "fallbacks", json!({})),
        "expiresDays": data_or(t, "expiresDays", Value::Null),
        "reminderDays": data_or(t, "reminderDays", Value::Null),
        "projectId": data_or(t, "projectId", Value::Null),
    })
}

fn certificate_card(t: &Value) -> TemplateCard {
    let title = t["title"].as_str().unwrap_or("");
    TemplateCard {
        id: t["id"].as_str().unwrap_or("").to_owned(),
        kind: "certificate".to_owned(),
        name: t["name"].as_str().unwrap_or("").to_owned(),
        description: if title.is_empty() { None } else { Some(title.to_owned()) },
        category: None,
        tags: Vec::new(),
        source: "saved".to_owned(),
        updated_at: None,
        preview: text_preview(t["body"].as_str()),
        saved: None,
    }
}

fn status(c: &CertificateRow, at_ms: i64) -> &'static str {
    if c.revoked_at.is_some() {
        return "revoked";
    }
    if c.expires_at.is_some_and(|e| e <= at_ms) {
        return "expired";
    }
    "valid"
}

fn certificate_out(c: &CertificateRow, at_ms: i64) -> Value {
    json!({
        "id": c.id,
        "templateId": c.template_id,
        "contactId": c.contact_id,
        "number": c.number,
        "holderName": c.holder_name,
        "title": c.title,
        "body": c.body(),
        "status": status(c, at_ms),
        "issuedAt": iso(c.issued_at),
        "expiresAt": iso_value(c.expires_at),
        "revokedAt": iso_value(c.revoked_at),
        "verification": c.fields.get("verifyToken").cloned().unwrap_or(Value::Null),
    })
}

const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

fn number() -> String {
    let mut rng = rand::rng();
    (0..3).map(|_| (0..4).map(|_| ALPHABET[rng.random_range(0..ALPHABET.len())] as char).collect::<String>()).collect::<Vec<_>>().join("-")
}

async fn contact_of(ctx: &Ctx, contact_id: &str) -> Result<Value, Error> {
    let read = ctx.tools().call("contacts.get", json!({ "id": contact_id })).await?;
    match read.data() {
        Some(data) if data.is_object() || data.is_array() => Ok(data.clone()),
        _ => Err(not_found().into()),
    }
}

fn fallback_of(template: &ObjectRow, field: &str) -> Option<String> {
    let fallbacks = template.data.get("fallbacks")?;
    [field, field.strip_prefix("contact.").unwrap_or(field)].iter().filter_map(|key| fallbacks.get(*key)?.as_str()).find(|s| !js::trim(s).is_empty()).map(str::to_owned)
}

fn contact_field(field: &str) -> String {
    if field.contains('.') { field.to_owned() } else { format!("contact.{field}") }
}

fn is_name(field: &str) -> bool {
    contact_merge_field(&contact_field(field)).is_some_and(|f| f.key == "firstName" || f.key == "lastName")
}

async fn check_fields(ctx: &Ctx, body: &str) -> Result<(), Error> {
    let used: Vec<String> = merge_fields_in(body).iter().map(|f| contact_field(f)).collect();
    let mut unknown = unknown_merge_fields(ctx, &used, Some(false), None).await?;
    unknown.extend(used.into_iter().filter(|f| !canonical_merge_field(f).starts_with("contact.")));
    match unknown.first() {
        Some(field) => Err(invalid("body", format!("{{{{ {field} }}}} is not a field of a Contact. Check its spelling, or add the custom field first.")).into()),
        None => Ok(()),
    }
}

async fn fill(ctx: &Ctx, template: &ObjectRow, contact_id: &str, holder: &str) -> Result<String, Error> {
    let body = template.data.get("body").and_then(Value::as_str).unwrap_or("").to_owned();
    let mut contact = contact_of(ctx, contact_id).await?;
    let uses = merge_field_uses(&body, MergeGrammar::default());
    let used: Vec<String> = uses.iter().map(|u| contact_field(&u.field)).collect();
    let words = MergeWords::for_contact(db_of(ctx)?, &place_of(&ctx.tenant)?, &used, Some(&mut contact)).await?;
    let value_of = |field: &str| -> Option<String> {
        contact_merge_text(Some(&contact), &contact_field(field), Some(&MergeSpot::default()), words.as_ref()).flatten().filter(|v| !js::trim(v).is_empty()).or_else(|| fallback_of(template, field))
    };
    let prints = |u: &&MergeFieldUse| value_of(&u.field).is_some() || !js::trim(u.fallback.as_deref().unwrap_or("")).is_empty();
    if let Some(u) = uses.iter().find(|u| !prints(u) && !is_name(&u.field)) {
        return Err(invalid("contactIds", format!("The template prints {}, which is empty for this Contact and has no fallback: fill the field, or give it a fallback.", u.field)).into());
    }
    let names: Vec<&MergeFieldUse> = uses.iter().filter(|u| is_name(&u.field)).collect();
    let stand_in = if names.iter().any(prints) { None } else { names.first().map(|u| canonical_merge_field(&contact_field(&u.field))) };
    let value = |field: &str, _spot: &MergeSpot| value_of(field).or_else(|| (stand_in.as_deref() == Some(canonical_merge_field(&contact_field(field)).as_str())).then(|| holder.to_owned()));
    Ok(fill_merge_fields(&body, &value, MergeSpot::default()))
}

async fn plan_reminder(ctx: &Ctx, db: &Db, cert: &CertificateRow, days: Option<i64>) -> Result<(), Error> {
    let (Some(expires), Some(days)) = (cert.expires_at, days) else { return Ok(()) };
    if days <= 0 {
        return Ok(());
    }
    let now = ctx.now();
    let when = (expires - days * DAY_MS).max(now);
    if when >= expires {
        return Ok(());
    }
    let mut due = ScheduledEventInput::new(format!("{CERTIFICATE_EXPIRING}:{}", cert.id), CERTIFICATE_EXPIRING, when);
    due.record_kind = Some("contact".to_owned());
    due.record_id = Some(cert.contact_id.clone());
    due.data = Some(json_object(&json!({ "certificateId": cert.id, "expiresAt": iso(expires) })));
    due.now = Some(now);
    due.tool = Some(REMIND_TOOL.to_owned());
    schedule_event(db, &due).await?;
    Ok(())
}

pub async fn issue_certificate(ctx: &Ctx, db: &Db, place: &Place, template: &ObjectRow, contact_id: &str, source: &str, course_id: Option<&str>) -> Result<Option<CertificateRow>, Error> {
    let at_ms = ctx.now();
    let valid = one(
        db,
        "SELECT id FROM membership_certificates WHERE sub_account_id = $1 AND account_id = $2 AND template_id = $3 AND contact_id = $4 AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > $5)",
        &[text(&place.sub_account_id), text(&place.account_id), text(&template.id), text(contact_id), at(at_ms)],
    )
    .await?;
    if valid.is_some() {
        return Ok(None);
    }
    let named = member_name(db, place, contact_id).await?;
    let email = if named.is_none() { contact_email(db, place, contact_id).await?.and_then(|e| e.as_str().map(str::to_owned)).filter(|e| !e.is_empty()) } else { None };
    let holder = named.unwrap_or_else(|| "Member".to_owned());
    let body = fill(ctx, template, contact_id, email.as_deref().unwrap_or(&holder)).await?;
    let days = template.data.get("expiresDays").and_then(Value::as_i64);
    let verify_token = add_public_token(db, &NewPublicToken { kind: VERIFY_TOKEN.to_owned(), plain: true, ..NewPublicToken::default() }).await?;
    let title = match template.data.get("title") {
        None | Some(Value::Null) => template.name.clone(),
        Some(t) => t.as_str().unwrap_or("").to_owned(),
    };
    let sql = format!(
        "INSERT INTO membership_certificates (sub_account_id, account_id, id, template_id, contact_id, number, holder_name, title, course_id, source, issued_by, issued_at, expires_at, fields)\n     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11::jsonb, $12, $13, $14::jsonb) RETURNING {COLUMNS}"
    );
    let row = one(
        db,
        &sql,
        &[
            text(&place.sub_account_id),
            text(&place.account_id),
            text(uuidv7()),
            text(&template.id),
            text(contact_id),
            text(number()),
            text(holder),
            text(title),
            Param::from(course_id.map(str::to_owned)),
            text(source),
            Param::json(&actor(ctx)),
            at(at_ms),
            at_opt(days.map(|d| at_ms + d * DAY_MS)),
            Param::json(&json!({ "body": body, "verifyToken": verify_token })),
        ],
    )
    .await?;
    let row = row.map(|r| CertificateRow::from_row(&r)).ok_or_else(|| Error::other("a new certificate came back empty"))?;
    log_certificate(ctx, None, &row);
    plan_reminder(ctx, db, &row, template.data.get("reminderDays").and_then(Value::as_i64)).await?;
    crate::util::event(ctx, CERTIFICATE_ISSUED, Some(("contact", contact_id)), json!({ "contactId": contact_id, "certificateId": row.id, "templateId": template.id }));
    Ok(Some(row))
}

fn certificate_state(c: &CertificateRow) -> Value {
    json!({
        "templateId": c.template_id,
        "contactId": c.contact_id,
        "number": c.number,
        "holderName": c.holder_name,
        "title": c.title,
        "fields": c.fields,
        "issuedAt": iso(c.issued_at),
        "expiresAt": iso_value(c.expires_at),
        "revokedAt": iso_value(c.revoked_at),
    })
}

fn log_certificate(ctx: &Ctx, before: Option<&CertificateRow>, after: &CertificateRow) {
    ctx.activity.change(ChangeLine::new(
        CERTIFICATE_LINE,
        after.id.clone(),
        before.map(|b| json_object(&certificate_state(b))),
        Some(json_object(&certificate_state(after))),
        before.map(|b| b.version),
        after.version,
    ));
}

pub struct CertificateUndo;

#[async_trait]
impl RecordUndoTarget for CertificateUndo {
    async fn lock_version(&self, db: &Db, place: &Place, id: &str) -> Result<Option<i64>, Error> {
        let row = one(db, "SELECT version FROM membership_certificates WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?;
        Ok(row.map(|r| big(&r, "version")))
    }

    async fn restore(&self, db: &Db, place: &Place, id: &str, s: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        if s.is_null() {
            let gone = one(db, "DELETE FROM membership_certificates WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version", &[text(&place.sub_account_id), text(&place.account_id), text(id)]).await?;
            let gone = gone.ok_or_else(not_found)?;
            return Ok(Restored { version: big(&gone, "version") + 1, ..Restored::default() });
        }
        let field = |key: &str| Param::from(s.get(key).cloned().unwrap_or(Value::Null));
        let fields = match s.get("fields") {
            None | Some(Value::Null) => json!({}),
            Some(f) => f.clone(),
        };
        let row = one(
            db,
            "INSERT INTO membership_certificates (sub_account_id, account_id, id, template_id, contact_id, number, holder_name, title, source, issued_at, expires_at, revoked_at, fields)\n       VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'hand', $9, $10, $11, $12::jsonb)\n       ON CONFLICT (sub_account_id, account_id, id) DO UPDATE SET revoked_at = EXCLUDED.revoked_at, version = membership_certificates.version + 1 RETURNING version",
            &[
                text(&place.sub_account_id),
                text(&place.account_id),
                text(id),
                field("templateId"),
                field("contactId"),
                field("number"),
                field("holderName"),
                field("title"),
                field("issuedAt"),
                field("expiresAt"),
                field("revokedAt"),
                Param::json(&fields),
            ],
        )
        .await?;
        let row = row.ok_or_else(not_found)?;
        Ok(Restored { version: big(&row, "version"), ..Restored::default() })
    }
}

fn given_or(input: &Value, key: &str, fallback: &Value) -> Value {
    match input.get(key) {
        None | Some(Value::Null) => fallback.clone(),
        Some(v) => v.clone(),
    }
}

fn present_or(input: &Value, key: &str, fallback: &Value) -> Value {
    input.get(key).cloned().unwrap_or_else(|| fallback.clone())
}

async fn templates(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    if let Some(project_id) = input.get("projectId").and_then(Value::as_str).filter(|p| !p.is_empty()) {
        if !ctx.tools().call("builder.projects.get", json!({ "id": project_id })).await?.ok() {
            return Err(not_found().into());
        }
    }
    if let Some(body) = input.get("body").and_then(Value::as_str) {
        check_fields(&ctx, body).await?;
    }
    let Some(id) = input.get("id").and_then(Value::as_str) else {
        let asked = input.get("name").and_then(Value::as_str).or_else(|| input.get("title").and_then(Value::as_str)).unwrap_or("");
        let name = name_of(asked, "name")?;
        let data = json!({
            "title": input.get("title").cloned().unwrap_or_else(|| json!(name)),
            "body": input.get("body").cloned().unwrap_or(json!("")),
            "fallbacks": input.get("fallbacks").cloned().unwrap_or(json!({})),
            "expiresDays": input.get("expiresDays").cloned().unwrap_or(Value::Null),
            "reminderDays": input.get("reminderDays").cloned().unwrap_or(Value::Null),
            "projectId": input.get("projectId").cloned().unwrap_or(Value::Null),
        });
        let made = insert_object(db, &place, ctx.now(), NewObject { name: Some(name), status: Some("live".to_owned()), ..NewObject::new("certificate-template", data) }).await?;
        log_object(&ctx, None, &made);
        return Ok(template_out(&made));
    };
    let before = get_object(db, &place, "certificate-template", id, Find { lock: true, trash: false }).await?;
    let d = template_out(&before);
    let data = json!({
        "title": given_or(&input, "title", &d["title"]),
        "body": given_or(&input, "body", &d["body"]),
        "fallbacks": given_or(&input, "fallbacks", &d["fallbacks"]),
        "expiresDays": present_or(&input, "expiresDays", &d["expiresDays"]),
        "reminderDays": present_or(&input, "reminderDays", &d["reminderDays"]),
        "projectId": present_or(&input, "projectId", &d["projectId"]),
    });
    let mut patch = ObjectPatch { data: Some(data), ..ObjectPatch::default() };
    if let Some(name) = input.get("name").and_then(Value::as_str) {
        patch.name = Some(name_of(name, "name")?);
    }
    if patch_holds(&before, &patch) {
        return Ok(kept(&ctx, template_out(&before)));
    }
    let after = update_object(db, &place, &before, ctx.now(), patch).await?;
    log_object(&ctx, Some(&before), &after);
    Ok(template_out(&after))
}

async fn templates_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let found = list_objects(db_of(&ctx)?, &place_of(&ctx.tenant)?, "certificate-template", Default::default()).await?;
    let query = input.get("query").and_then(Value::as_str);
    let category = input.get("category").and_then(Value::as_str);
    let source = input.get("source").and_then(Value::as_str);
    let templates: Vec<Value> = found.iter().map(template_out).filter(|t| card_matches(&certificate_card(t), query, category, source)).collect();
    let cards: Vec<Value> = templates.iter().map(|t| serde_json::to_value(certificate_card(t)).unwrap_or(Value::Null)).collect();
    Ok(json!({ "templates": templates, "cards": cards, "nextCursor": null }))
}

async fn issue(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let template = get_object(db, &place, "certificate-template", input["templateId"].as_str().unwrap_or(""), Find::default()).await?;
    let ids: Vec<String> = input["contactIds"].as_array().cloned().unwrap_or_default().iter().filter_map(|v| v.as_str().map(str::to_owned)).collect();
    let contacts = held_contacts(&ctx, db, &place, &ids).await?;
    let source = if matches!(ctx.tenant.principal.kind, PrincipalKind::Workflow | PrincipalKind::WorkflowAiStep) { "workflow" } else { "hand" };
    let mut made = Vec::new();
    for contact_id in &contacts {
        live_member(db, &place, contact_id, false).await?;
        if let Some(row) = issue_certificate(&ctx, db, &place, &template, contact_id, source, input.get("courseId").and_then(Value::as_str)).await? {
            made.push(row);
        }
    }
    if made.is_empty() {
        return Ok(kept(&ctx, json!({ "certificates": [] })));
    }
    Ok(json!({ "certificates": made.iter().map(|c| certificate_out(c, ctx.now())).collect::<Vec<_>>() }))
}

async fn revoke(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let sql = format!("SELECT {COLUMNS} FROM membership_certificates WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE");
    let found = one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(input["id"].as_str().unwrap_or(""))]).await?.map(|r| CertificateRow::from_row(&r));
    let shown = match found {
        Some(c) => shown_certificates(&ctx, &place, vec![c]).await?,
        None => Vec::new(),
    };
    let Some(before) = shown.into_iter().next() else { return Err(not_found().into()) };
    if before.revoked_at.is_some() {
        return Ok(kept(&ctx, certificate_out(&before, ctx.now())));
    }
    let sql = format!("UPDATE membership_certificates SET revoked_at = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING {COLUMNS}");
    let after = one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(&before.id), at(ctx.now())]).await?.map(|r| CertificateRow::from_row(&r));
    let Some(after) = after else { return Err(not_found().into()) };
    log_certificate(&ctx, Some(&before), &after);
    Ok(certificate_out(&after, ctx.now()))
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut values: Vec<Param> = vec![text(&place.sub_account_id), text(&place.account_id)];
    let mut clauses: Vec<String> = Vec::new();
    let mut contact = input.get("contactId").and_then(Value::as_str).map(str::to_owned);
    if ctx.tenant.principal.kind == PrincipalKind::Member {
        let me = member_here(&ctx, db, &place).await?;
        if contact.as_ref().is_some_and(|c| *c != me) {
            return Err(not_found().into());
        }
        contact = Some(me);
    } else if let Some(c) = &contact {
        require_contacts(&ctx, db, &place, std::slice::from_ref(c)).await?;
    }
    if let Some(c) = &contact {
        values.push(text(c));
        clauses.push(format!("contact_id = ${}", values.len()));
    }
    if let Some(t) = input.get("templateId").and_then(Value::as_str) {
        values.push(text(t));
        clauses.push(format!("template_id = ${}", values.len()));
    }
    let sql = format!(
        "SELECT {COLUMNS} FROM membership_certificates WHERE sub_account_id = $1 AND account_id = $2 {} ORDER BY issued_at DESC, id DESC LIMIT 1000",
        clauses.iter().map(|w| format!("AND {w}")).collect::<Vec<_>>().join(" ")
    );
    let found: Vec<CertificateRow> = rows(db, &sql, &values).await?.iter().map(CertificateRow::from_row).collect();
    let shown = shown_certificates(&ctx, &place, found).await?;
    Ok(json!({ "certificates": shown.iter().map(|c| certificate_out(c, ctx.now())).collect::<Vec<_>>() }))
}

async fn pdf(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let found = certificate_row(db, &place, input["id"].as_str().unwrap_or("")).await?;
    let shown = match found {
        Some(c) => shown_certificates(&ctx, &place, vec![c]).await?,
        None => Vec::new(),
    };
    let Some(c) = shown.into_iter().next() else { return Err(not_found().into()) };
    if ctx.tenant.principal.kind == PrincipalKind::Member && c.contact_id != member_here(&ctx, db, &place).await? {
        return Err(not_found().into());
    }
    let template = find_object(db, &place, "certificate-template", &c.template_id, Find { lock: false, trash: true }).await?;
    let project_id = template.as_ref().and_then(|t| t.data.get("projectId")).filter(|p| madops_base::js::truthy(p)).cloned();
    let file_name = format!("{} {}.pdf", c.title, c.number);
    let Some(project_id) = project_id else {
        return Ok(json!({ "fileName": file_name, "pdfBase64": STANDARD.encode(default_pdf(&ctx, &place, &c).await?) }));
    };
    let rendered = ctx
        .tools()
        .call(
            "builder.pdfs.render",
            json!({
                "projectId": project_id,
                "data": { "certificate": { "number": c.number, "name": c.holder_name, "title": c.title, "body": c.body(), "issuedAt": iso(c.issued_at), "expiresAt": iso_value(c.expires_at) } },
            }),
        )
        .await?;
    let Some(data) = rendered.data() else { return Err(invalid("id", "The certificate could not be rendered now; try again.").into()) };
    Ok(json!({ "fileName": file_name, "pdfBase64": data["pdfBase64"] }))
}

async fn verify(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let sql = format!("SELECT {COLUMNS} FROM membership_certificates WHERE sub_account_id = $1 AND account_id = $2 AND fields->>'verifyToken' = $3");
    let c = one(db, &sql, &[text(&place.sub_account_id), text(&place.account_id), text(input["token"].as_str().unwrap_or(""))]).await?.map(|r| CertificateRow::from_row(&r));
    let Some(c) = c else { return Err(not_found().into()) };
    Ok(json!({ "number": c.number, "holderName": c.holder_name, "title": c.title, "issuedAt": iso(c.issued_at), "expiresAt": iso_value(c.expires_at), "status": status(&c, ctx.now()) }))
}

async fn export(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut values: Vec<Param> = vec![text(&place.sub_account_id), text(&place.account_id)];
    let template = input.get("templateId").and_then(Value::as_str);
    if let Some(t) = template {
        values.push(text(t));
    }
    let sql = format!(
        "SELECT {COLUMNS} FROM membership_certificates WHERE sub_account_id = $1 AND account_id = $2 {} ORDER BY issued_at, number",
        if template.is_some_and(|t| !t.is_empty()) { "AND template_id = $3" } else { "" }
    );
    let found = shown_certificates(&ctx, &place, rows(db, &sql, &values).await?.iter().map(CertificateRow::from_row).collect()).await?;
    let now = ctx.now();
    let mut table: Vec<Vec<Value>> = vec![["Number", "Holder", "Title", "Issued", "Expires", "Status"].iter().map(|h| json!(h)).collect()];
    for c in &found {
        table.push(vec![json!(c.number), json!(c.holder_name), json!(c.title), json!(iso(c.issued_at)), json!(c.expires_at.map(iso).unwrap_or_default()), json!(status(c, now))]);
    }
    let csv = to_csv(&table);
    ctx.activity.change(ChangeLine::new(
        "membership-export",
        uuidv7(),
        None,
        Some(json_object(&json!({ "what": "certificates", "count": found.len(), "numbers": found.iter().map(|c| c.number.clone()).collect::<Vec<_>>() }))),
        None,
        1,
    ));
    Ok(json!({ "fileName": "certificates.csv", "csv": csv, "count": found.len() }))
}

async fn remind(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let nothing = |skipped: &str| Ok(kept(&ctx, json!({ "sent": false, "skipped": skipped })));
    let id = input["data"].get("certificateId").and_then(Value::as_str);
    let planned = input["data"].get("expiresAt").and_then(Value::as_str);
    let holder = if input["recordKind"] == "contact" { input.get("recordId").and_then(Value::as_str) } else { None };
    if let (Some(holder), Some(_), Some(_)) = (holder, id, planned) {
        hold_records(db, &place, &[holder.to_owned()]).await?;
    }
    if !take_due(db, input["eventId"].as_str().unwrap_or("")).await? {
        return nothing("Not due, or taken already.");
    }
    let (Some(id), Some(planned), Some(holder)) = (id, planned, holder) else { return nothing("The event names no certificate and holder.") };
    let cert = certificate_row(db, &place, id).await?;
    let Some(cert) = cert.filter(|c| c.contact_id == holder) else { return nothing("The holder has no such certificate.") };
    let now = ctx.now();
    if status(&cert, now) != "valid" {
        return nothing(&format!("The certificate is {}.", status(&cert, now)));
    }
    let Some(expires) = cert.expires_at.filter(|e| iso(*e) == planned) else { return nothing("Its expiry changed since the reminder was planned.") };
    let reach = standard_values(db, &place, "contact", std::slice::from_ref(&cert.contact_id), &["email".to_owned()], false).await?;
    let email = reach.get(&cert.contact_id).and_then(|r| r.get("email")).and_then(Value::as_str).unwrap_or("");
    if email.is_empty() {
        return nothing("The holder has no email.");
    }
    let portal = portal_of_place(db, &place, false).await?;
    let name = business_name(&ctx, &portal).await?;
    let base = if portal.published {
        let url = portal_url(&ctx, &portal).await?.unwrap_or_default();
        url.strip_suffix('/').map(str::to_owned).unwrap_or(url)
    } else {
        String::new()
    };
    let language = place_language(db, &place).await?;
    let when = words::long_day(language, date_of(expires, &place_zone(db, &place).await?).as_str(), place_country(db, &place).await?.as_deref());
    let said = [("title", cert.title.as_str()), ("day", &when), ("business", &name), ("number", &cert.number)];
    let subject = words::words(language, "server.portal.certificateSubject", &said);
    let link = if base.is_empty() { String::new() } else { format!("\n\n{}", words::labelled(language, &words::words(language, "server.portal.certificateAction", &[]), &base)) };
    let body = format!("{}{link}", words::words(language, "server.portal.certificate", &said));
    let sent = ctx
        .tools()
        .call_with(
            "conversations.send",
            json!({ "contactId": cert.contact_id, "channel": "email", "subject": subject, "body": body, "purpose": REMIND_PURPOSE, "system": portal_action(language, &base, "server.portal.certificateAction") }),
            NestedCallOptions { key: Some(format!("certificate-expiring-{}", cert.id)), ..NestedCallOptions::default() },
        )
        .await?;
    match sent.into_result() {
        Ok(_) => Ok(json!({ "sent": true, "skipped": null })),
        Err(error) => Ok(json!({ "sent": false, "skipped": error.message })),
    }
}

pub fn tools() -> Vec<Tool> {
    let templates_tool = record_tool(Tool {
        name: "memberships.certificates.templates.update",
        title: "Create or change a certificate template",
        description: "Creates a certificate template (no id) or changes one: its title, its text with Contact fields (one no Contact has is refused) and their fallbacks, the builder's print project that lays it out, how many days it lasts and how many days before expiry a reminder goes out.",
        input: z::object([
            ("id", ID.clone().optional()),
            ("name", z::string().max(200).optional()),
            ("title", z::string().max(200).optional()),
            ("body", z::string().max(20_000).optional()),
            ("fallbacks", z::record(z::string().max(100), z::string().max(500)).optional()),
            ("expiresDays", z::number().int().min(1).max(36500).nullable().optional()),
            ("reminderDays", z::number().int().min(1).max(365).nullable().optional()),
            ("projectId", ID.clone().nullable().optional()),
        ]),
        output: template_out_schema(),
        tables: vec!["membership_objects"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        includes: vec!["custom-fields.list"],
        copy: config_copy(),
        examples: vec![json!({ "name": "Yoga graduate", "title": "Yoga graduate", "body": "This certifies that {{ contact.first_name }} completed Yoga basics." })],
        handler: handler(templates),
        ..Tool::default()
    });
    let page_shape: Vec<(String, Schema)> = template_cards_page().shape().map(<[(String, Schema)]>::to_vec).unwrap_or_default();
    let templates_list_tool = record_tool(Tool {
        name: "memberships.certificates.templates.list",
        title: "List certificate templates",
        description: "The Sub-account's certificate templates, oldest first, each with its title, its text with Contact fields and their fallbacks, its print project, how many days it lasts and when its reminder goes out. Also as template cards (cards).",
        input: template_list_input(),
        output: z::object([("templates", z::array(template_out_schema()))]).extend(page_shape.iter().map(|(k, s)| (k.as_str(), s.clone()))),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        copy: config_copy(),
        examples: vec![json!({})],
        handler: handler(templates_list),
        ..Tool::default()
    });
    let issue_tool = record_tool(Tool {
        name: "memberships.certificates.issue",
        title: "Issue a certificate",
        description: "Issues a template's certificate to Members, by hand or from a workflow: each gets a unique number and a public verification page. An empty name prints the Member\u{2019}s name or email; another field that is empty for the Contact and has no fallback refuses, naming the field. A Member who holds a valid one of the template keeps it.",
        input: z::object([("templateId", ID.clone()), ("contactIds", z::array(ID.clone()).min(1).max(1000)), ("courseId", ID.clone().optional())]),
        output: z::object([("certificates", z::array(certificate_out_schema()))]),
        tables: vec!["membership_certificates", "engine.scheduled_event"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Create),
        includes: vec!["contacts.get"],
        copy: member_data(),
        examples: vec![json!({ "templateId": EXAMPLE_ID, "contactIds": [EXAMPLE_ID] })],
        handler: handler(issue),
        ..Tool::default()
    });
    let revoke_tool = record_tool(Tool {
        name: "memberships.certificates.revoke",
        title: "Revoke a certificate",
        description: "Revokes an issued certificate: its verification page says it is no longer valid. Undo makes it valid again.",
        input: z::object([("id", ID.clone())]),
        output: certificate_out_schema(),
        tables: vec!["membership_certificates"],
        action_class: ActionClass::Reversible,
        takes_away: TakesAway::Yes,
        permission: permission(RoleAction::Edit),
        copy: member_data(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(revoke),
        ..Tool::default()
    });
    let list_tool = record_tool(Tool {
        name: "memberships.certificates.list",
        title: "List certificates",
        description: "Issued certificates: a Member's own, or for staff every one (or a template's, or a Contact's).",
        input: z::object([("templateId", ID.clone().optional()), ("contactId", ID.clone().optional())]),
        output: z::object([("certificates", z::array(certificate_out_schema()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        principals: [PRINCIPALS.as_slice(), &[PrincipalKind::Member]].concat(),
        copy: member_data(),
        examples: vec![json!({})],
        handler: handler(list),
        ..Tool::default()
    });
    let pdf_tool = record_tool(Tool {
        name: "memberships.certificates.pdf",
        title: "Download a certificate",
        description: "A certificate as a PDF, laid out by its template's print project (a plain certificate layout in the Brand's styles until it has one): a Member's own, or any for staff.",
        input: z::object([("id", ID.clone())]),
        output: z::object([("fileName", z::string()), ("pdfBase64", z::string())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        principals: [PRINCIPALS.as_slice(), &[PrincipalKind::Member]].concat(),
        copy: member_data(),
        includes: vec!["builder.pdfs.render", "brands.theme.get"],
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(pdf),
        ..Tool::default()
    });
    let verify_tool = record_tool(Tool {
        name: "memberships.certificates.verify",
        title: "Verify a certificate",
        description: "The public verification page of a certificate, by its page's token, with no sign-in: only the holder's name, the certificate's title, its number, its dates and whether it is valid, expired or revoked.",
        input: z::object([("token", bearer_text(z::string().min(1).max(200)))]),
        output: z::object([("number", z::string()), ("holderName", z::string()), ("title", z::string()), ("issuedAt", instant()), ("expiresAt", instant().nullable()), ("status", status_schema())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        principals: [PRINCIPALS.as_slice(), &[PrincipalKind::Visitor]].concat(),
        visitor: Some(VisitorEntry {
            turnstile: false,
            token: Arc::new(|input: &Value| Some(PublicToken { kind: VERIFY_TOKEN.to_owned(), value: input.get("token").and_then(Value::as_str).unwrap_or("").to_owned() })),
            host: false,
            portal_host: false,
            form_on: None,
            may_call: Vec::new(),
            own_object: false,
            proves: None,
            allowed_hosts: None,
        }),
        copy: member_data(),
        examples: vec![json!({ "token": "0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b" })],
        handler: handler(verify),
        ..Tool::default()
    });
    let export_tool = record_tool(Tool {
        name: "memberships.certificates.export",
        title: "Export issued certificates",
        description: "Exports issued certificates (every one, or a template's) as CSV: number, holder, title and dates. It is a bulk export, so an internal agent needs a person's approval, and the approved file lists exactly the certificates it named.",
        input: z::object([("templateId", ID.clone().optional())]),
        output: z::object([("fileName", z::string()), ("csv", z::string()), ("count", z::number().int())]),
        tables: vec!["membership_certificates"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("An export is a disclosure; it cannot be taken back."),
        sensitive: Some(Sensitivity::always(SensitiveKind::BulkExport)),
        permission: permission(RoleAction::View),
        copy: member_data(),
        examples: vec![json!({})],
        handler: handler(export),
        ..Tool::default()
    });
    let remind_tool = record_tool(Tool {
        name: REMIND_TOOL,
        title: "Remind a holder their certificate expires",
        description: "The platform's own job, the template's reminder days before a certificate expires: emails its holder once that it expires and when, in its own informational category (portal certificates) they can turn off. A certificate revoked, already expired or with another expiry since gets none.",
        input: due_event(),
        output: z::object([("sent", z::boolean()), ("skipped", z::string().nullable())]),
        tables: vec!["messages"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("A message sent cannot be taken back."),
        principals: vec![PrincipalKind::System],
        permission: permission(RoleAction::View),
        copy: member_data(),
        platform_calls: [&["conversations.send"], PORTAL_URL_CALLS.as_slice()].concat(),
        examples: vec![json!({
            "eventId": EXAMPLE_ID,
            "type": CERTIFICATE_EXPIRING,
            "recordKind": "contact",
            "recordId": EXAMPLE_ID,
            "data": { "certificateId": EXAMPLE_ID, "expiresAt": "2026-12-09T09:00:00.000Z" },
            "activityId": null,
            "occurredAt": "2026-11-09T09:00:00.000Z"
        })],
        handler: handler(remind),
        ..Tool::default()
    });
    vec![templates_tool, templates_list_tool, issue_tool, revoke_tool, list_tool, pdf_tool, verify_tool, export_tool, remind_tool]
}
