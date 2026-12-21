// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::{Arc, LazyLock};

use base64::Engine;
use futures::future::BoxFuture;
use madops_base::context::{CallResult, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, NeedsPerson, ToolError};
use madops_base::json::{iso_ms, num as json_num, same_value, stringify};
use madops_base::kit::{NewPublicToken, add_public_token, bearer_text, event_job_input, not_by_a_person};
use madops_base::record::Place;
use madops_base::record::access::may_do;
use madops_base::record::hooks::can_see;
use madops_base::record::merge::{MergeSpot, fill_merge_fields};
use madops_base::record::state::find_records;
use madops_base::seams::declared::records::FileMedia;
use madops_base::seams::engine::{ScheduledEventInput, cancel_events, due_event, schedule_event};
use madops_base::seams::pages::{FILL_KINDS, Fillable, fillables_in, map_prose_text};
use madops_base::seams::payment_providers::{CardFieldsRequest, CardSetupRequest};
use madops_base::shared::templates::{TemplateCard, TemplatePreview, card_matches, template_cards_page, template_list_input};
use madops_base::shared::{MergeGrammar, js, merge_field_uses};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, RoleAction, SensitiveKind, Sensitivity, Tool, UndoRule, handler};
use madops_base::z::{self, Schema};
use regex::{NoExpand, Regex};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::card_link_store::business_name;
use crate::checkout_theme::{business_logo, business_logo_schema, checkout_theme, checkout_theme_schema, provider_schema};
use crate::common::{
    Message, RowPlace, SEND_MESSAGE, account_of, call_error, can_take_payments, chosen_address, contact_info, db_of, due_under, held, held_addresses, invalid, lock_under,
    log_row, methods_of, not_found, page_links, pay_tool, payable_on, pdf_attached, place_of, provider_error, provider_name, provider_of, record_event, records_named, sales_account,
    send_to_contact, send_with_files, settings_of, snap, sql_one, sql_rows, take_referenced, today, visitor_on, visitor_page_on,
};
use crate::deps::{Deps, deps};
use crate::document_emails::{LinkDoc, completed_message, document_look, link_message, withdrawn_message};
use crate::document_starters::{DocumentStarter, document_starters};
use crate::listing::page_of as page_of_list;
use crate::pricing::{Priced, price_lines, with_line_currency};
use crate::schemas::{EXAMPLE_ID, id, line_given, line_input, local_date, money_schema, page_input, payment as payment_schema};
use crate::store::{invoice_row, payment_out};
use crate::tax::{TaxBookOptions, contact_buyer, no_buyer, tax_book};
use crate::tools::invoices::{insert_invoice, pay_invoice_row, send_invoice, visible_contact_or_missing};
use crate::tools::sales::{check_range, seen};
use crate::util::{arr, day, get, ids, iso, iso_or_empty, ms_of, n, num, opt, s, st, strings, unique};

pub const SIGNER_KIND: &str = "payments.document-signer";
pub const DOCUMENT_DUE: &str = "payments.document.due";
const INVOICE_PAID: &str = "payments.invoice.paid";
const ADVANCE_TOOL: &str = "payments.documents.advance";
const BUILDER_CREATE: &str = "builder.projects.create";
const BUILDER_UPDATE: &str = "builder.projects.update";
const BUILDER_PDF: &str = "builder.pdfs.render";
const MESSAGE_GET: &str = "conversations.messages.get";
const BRAND_THEME: &str = "brands.theme.get";
const BULK_SEND: u64 = 20;
const REMINDER_TOOL: &str = "payments.documents.reminders.run";
const REMINDER_EVENT: &str = "payments.document-reminder-due";
const MAX_REMINDERS: i64 = 10;
const INITIALS_MAX: usize = 10;
const PAGE_IMAGE_BYTES: usize = 2 * 1024 * 1024;
const PAGE_IMAGES_BYTES: usize = 8 * 1024 * 1024;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const STATUSES: [&str; 7] = ["draft", "sent", "completed", "declined", "withdrawn", "expired", "awaiting-payment"];

const DOC_COLUMNS: &str = "id, template_id, template_version, project_id, project_version, title, record_kind, record_id, status, expires_on, items, payment, invoice_id, shown_sha256, sha256, shown_lines, shown_values, withdraw_reason, remind_every_days, sender_role, sender_fills, sender_signature, sender_signed_by, sender_signed_at, created_at";

static FIELD_USE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{\{\s*([a-zA-Z_]+\.[a-zA-Z0-9_.-]+)\s*(?:\|[^}]*)?\}\}").expect("field pattern"));
static PNG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^data:image/png;base64,[A-Za-z0-9+/=]+$").expect("png pattern"));
static BUILDER_PAGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^pages\.[0-9]+\.document").expect("page pattern"));
static DEVICE_TAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(;\s*[^;()/]{1,160})?;\s*[aA][dD][dD][rR][eE][sS][sS] [0-9a-fA-F]{6,64}$").expect("device pattern"));

fn role() -> Schema {
    z::enumeration(&["signer", "approver", "viewer"])
}

fn payment_mode() -> Schema {
    z::enumeration(&["none", "on-sign", "invoice-after"])
}

fn template_copy() -> CopyRule {
    CopyRule { snapshots: "copy", shared_items: "link", reason: None }
}

fn rendered_field() -> Schema {
    z::object([("path", z::string()), ("label", z::string()), ("value", z::string())])
}

fn signing_field() -> Schema {
    z::object([
        ("id", z::string()),
        ("kind", z::enumeration(&FILL_KINDS)),
        ("role", z::string()),
        ("required", z::boolean()),
        ("label", z::string()),
        ("options", z::array(z::string())),
    ])
}

pub fn document_template() -> Schema {
    z::object([
        ("id", id()),
        ("title", z::string()),
        ("version", z::number().int()),
        ("body", z::unknown()),
        ("fields", z::array(z::string())),
        ("items", z::array(line_given())),
        ("payment", payment_mode()),
        ("projectId", id()),
        ("roles", z::array(z::string())),
        ("signingFields", z::array(signing_field())),
    ])
}

fn template_version() -> Schema {
    z::object([
        ("version", z::number().int()),
        ("title", z::string()),
        ("projectVersion", z::number().int()),
        ("payment", payment_mode()),
        ("savedAt", z::string()),
        ("savedBy", z::object([("kind", z::string()), ("id", z::string())])),
    ])
}

fn signer_status() -> Schema {
    z::enumeration(&["waiting", "sent", "viewed", "signed", "declined"])
}

fn signer() -> Schema {
    z::object([
        ("contactId", id()),
        ("role", role()),
        ("order", z::number().int().nullable()),
        ("url", bearer_text(z::string()).nullable()),
        ("status", signer_status()),
        ("declineReason", z::string().nullable()),
        ("as", z::string().nullable()),
        ("email", z::string().nullable().describe("The email address the document goes to for this recipient while the Contact holds it, else to their primary one; null once it is completed, and when your Role hides Contacts' email addresses or may not send documents.")),
        (
            "delivery",
            z::object([
                ("channel", z::enumeration(&["email", "sms"])),
                ("status", z::enumeration(&["sent", "delivered", "failed", "complained", "blocked"])),
                ("reason", z::string().nullable()),
            ])
            .nullable(),
        ),
    ])
}

fn document_status() -> Schema {
    z::enumeration(&STATUSES)
}

fn document_out_schema() -> Schema {
    z::object([
        ("id", id()),
        ("title", z::string()),
        ("templateId", id()),
        ("templateVersion", z::number().int()),
        ("recordId", id().nullable()),
        ("status", document_status()),
        ("recipients", z::array(signer())),
        ("expiresOn", local_date().nullable()),
        ("payment", payment_mode()),
        ("invoiceId", id().nullable()),
        ("shownSha256", z::string().nullable()),
        ("sha256", z::string().nullable()),
        ("value", money_schema().nullable()),
        ("withdrawReason", z::string().nullable()),
        ("remindEveryDays", z::number().int().nullable()),
        (
            "business",
            z::object([
                ("role", z::string()),
                ("signedBy", z::string().nullable()),
                ("signedName", z::string().nullable()),
                ("signedAt", z::string().nullable()),
                ("fields", z::array(signing_field())),
            ])
            .nullable(),
        ),
        (
            "history",
            z::array(z::object([
                ("contactId", id().nullable()),
                ("action", z::string()),
                ("at", z::string()),
                ("device", z::string().nullable()),
                ("address", z::string().nullable()),
                ("seenSha256", z::string().nullable()),
            ])),
        ),
    ])
}

fn signing_links() -> Option<(Vec<&'static str>, RoleAction)> {
    Some((vec!["recipients.url"], RoleAction::Send))
}

fn signing_links_in_list() -> Option<(Vec<&'static str>, RoleAction)> {
    Some((vec!["documents.recipients.url"], RoleAction::Send))
}

fn own_links() -> Option<(Vec<&'static str>, RoleAction)> {
    Some((vec!["document.recipients.url"], RoleAction::Send))
}

fn starter_out() -> Schema {
    z::object([("id", z::string()), ("title", z::string()), ("description", z::string()), ("body", z::unknown())])
}

fn print_body() -> Schema {
    z::object([("format", z::number().int()), ("kind", z::literal("print")), ("body", z::array(z::unknown()))])
}

fn mark_input(max: i64) -> Schema {
    z::object([("kind", z::enumeration(&["drawn", "typed"])), ("value", z::string().min(1).max(max))])
}

fn fill_values() -> Schema {
    z::record(z::string().max(64), z::union(vec![z::string().max(2_000), z::boolean()])).default(json!({}))
}

fn you_schema() -> Schema {
    z::object([
        ("contactId", id()),
        ("role", role()),
        ("status", signer_status()),
        ("yourTurn", z::boolean()),
        ("as", z::string().nullable()),
        ("name", z::string()),
    ])
}

fn signer_view() -> Schema {
    let line = z::object([("name", z::string()), ("quantity", z::number()), ("unitPrice", money_schema()), ("amount", money_schema())]);
    let taxes = z::array(z::object([("name", z::string()), ("rate", z::number()), ("amount", money_schema())]));
    z::object([
        ("document", document_out_schema()),
        ("you", you_schema()),
        ("closed", z::string().nullable()),
        ("content", z::unknown().nullable()),
        ("signingFields", z::array(signing_field())),
        (
            "priced",
            z::object([
                ("lines", z::array(line)),
                ("totals", z::object([("subtotal", money_schema()), ("discountTotal", money_schema()), ("taxes", taxes), ("total", money_schema())])),
            ])
            .nullable(),
        ),
        (
            "filled",
            z::record(
                z::string(),
                z::object([("text", z::string().optional()), ("image", z::string().optional()), ("checked", z::boolean().optional()), ("at", z::string().optional())]),
            ),
        ),
        ("pdfBase64", z::string().nullable()),
        ("pdfSha256", z::string().nullable()),
        ("payUrl", z::string().nullable()),
    ])
}

fn signer_page() -> Schema {
    signer_view().extend([("business", z::string()), ("businessLogoUrl", business_logo_schema()), ("theme", checkout_theme_schema()), ("fieldsUrl", z::string().nullable()), ("provider", provider_schema())])
}

fn sign_result() -> Schema {
    document_out_schema().extend([
        ("you", you_schema()),
        ("payUrl", z::string().nullable()),
        ("payment", z::object([("paid", z::boolean()), ("reason", z::string().nullable()), ("payment", payment_schema().nullable())]).nullable()),
    ])
}

fn saved_card(row: &Value) -> TemplateCard {
    TemplateCard {
        id: st(row, "id"),
        kind: "document".into(),
        name: st(row, "title"),
        description: None,
        category: None,
        tags: Vec::new(),
        source: "saved".into(),
        updated_at: iso(get(row, "created_at")).as_str().map(str::to_owned),
        preview: TemplatePreview::None,
        saved: None,
    }
}

fn starter_card(s: &DocumentStarter) -> TemplateCard {
    TemplateCard {
        id: s.id.to_owned(),
        kind: "document".into(),
        name: s.title.to_owned(),
        description: Some(s.description.to_owned()),
        category: None,
        tags: Vec::new(),
        source: "built-in".into(),
        updated_at: None,
        preview: TemplatePreview::None,
        saved: None,
    }
}

fn card_json(card: TemplateCard) -> Value {
    serde_json::to_value(card).unwrap_or(Value::Null)
}

fn fillables_json(list: Vec<Fillable>) -> Value {
    serde_json::to_value(list).unwrap_or_else(|_| json!([]))
}

fn kind_of(f: &Fillable) -> &str {
    f.kind.as_ref().and_then(Value::as_str).unwrap_or("")
}

fn place_params(place: &Place) -> Vec<Param> {
    vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]
}

fn with_place(place: &Place, more: Vec<Param>) -> Vec<Param> {
    let mut all = place_params(place);
    all.extend(more);
    all
}

async fn template_of(db: &Db, place: &Place, template_id: &str, lock: bool) -> Result<Option<Value>, Error> {
    let sql = format!(
        "SELECT * FROM payments.document_templates WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL{}",
        if lock { " FOR UPDATE" } else { "" }
    );
    sql_one(db, &sql, &with_place(place, vec![Param::from(template_id)])).await
}

async fn document_of(db: &Db, place: &Place, document_id: &str, lock: bool) -> Result<Option<Value>, Error> {
    let sql = format!(
        "SELECT {DOC_COLUMNS} FROM payments.documents WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL{}",
        if lock { " FOR UPDATE" } else { "" }
    );
    sql_one(db, &sql, &with_place(place, vec![Param::from(document_id)])).await
}

async fn document_of_invoice(db: &Db, place: &Place, invoice_id: &str) -> Result<Option<String>, Error> {
    let found = sql_one(db, "SELECT id FROM payments.documents WHERE sub_account_id = $1 AND account_id = $2 AND invoice_id = $3 AND deleted_at IS NULL", &with_place(place, vec![Param::from(invoice_id)])).await?;
    Ok(found.and_then(|f| s(&f, "id")))
}

async fn recipients_of(db: &Db, place: &Place, document_id: &str) -> Result<Vec<Value>, Error> {
    sql_rows(
        db,
        "SELECT * FROM payments.document_recipients WHERE sub_account_id = $1 AND account_id = $2 AND document_id = $3 ORDER BY sign_order NULLS FIRST, id",
        &with_place(place, vec![Param::from(document_id)]),
    )
    .await
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn base64_of(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn bytes_of(text: &str) -> Vec<u8> {
    let mut clean: String = text
        .chars()
        .take_while(|c| *c != '=')
        .filter_map(|c| match c {
            '-' => Some('+'),
            '_' => Some('/'),
            c if c.is_ascii_alphanumeric() || c == '+' || c == '/' => Some(c),
            _ => None,
        })
        .collect();
    if clean.len() % 4 == 1 {
        clean.pop();
    }
    let engine = base64::engine::GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        base64::engine::GeneralPurposeConfig::new().with_decode_padding_mode(base64::engine::DecodePaddingMode::RequireNone).with_decode_allow_trailing_bits(true),
    );
    engine.decode(clean).unwrap_or_default()
}

fn device_of(ctx: &Ctx) -> Option<String> {
    let place = ctx
        .client_place
        .as_ref()
        .map(|p| [&p.city, &p.region, &p.country].into_iter().filter_map(|x| x.as_deref()).filter(|x| !x.is_empty()).collect::<Vec<_>>().join(", "))
        .unwrap_or_default();
    let address = ctx.client_address.as_deref().filter(|a| !a.is_empty()).map(|a| format!("address {}", &sha256(a.as_bytes())[..16])).unwrap_or_default();
    let parts: Vec<String> = [ctx.client_agent.clone().unwrap_or_default(), place, address].into_iter().filter(|p| !p.is_empty()).collect();
    if parts.is_empty() { None } else { Some(parts.join("; ")) }
}

fn status_of(row: &Value, now: i64) -> String {
    let status = st(row, "status");
    if (status == "sent" || status == "draft") && !get(row, "expires_on").is_null() && day(get(row, "expires_on")) < today(now) {
        return "expired".into();
    }
    status
}

async fn seen_documents(ctx: &Ctx, place: &Place, docs: &[Value]) -> Result<HashSet<String>, Error> {
    if docs.is_empty() {
        return Ok(HashSet::new());
    }
    let doc_ids: Vec<String> = docs.iter().map(|d| st(d, "id")).collect();
    let recipients = sql_rows(
        db_of(ctx)?,
        "SELECT document_id, contact_id FROM payments.document_recipients WHERE sub_account_id = $1 AND account_id = $2 AND document_id = ANY($3::uuid[])",
        &with_place(place, vec![ids(&doc_ids)]),
    )
    .await?;
    let named: Vec<Option<String>> = recipients.iter().map(|r| s(r, "contact_id")).chain(docs.iter().map(|d| s(d, "record_id"))).collect();
    let visible = seen(ctx, place, &named).await?;
    let hidden: HashSet<String> = recipients.iter().filter(|r| !visible.has(&st(r, "contact_id"))).map(|r| st(r, "document_id")).collect();
    Ok(docs
        .iter()
        .filter(|d| !hidden.contains(&st(d, "id")) && s(d, "record_id").is_none_or(|r| visible.has(&r)))
        .map(|d| st(d, "id"))
        .collect())
}

async fn visible_document(ctx: &Ctx, place: &Place, document_id: &str, lock: bool) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let row = if lock {
        lock_under(ctx, place, "document", &[document_id.to_owned()], || document_of(db, place, document_id, true), &[], &[]).await?
    } else {
        document_of(db, place, document_id, false).await?
    };
    let Some(row) = row else { return Err(not_found().into()) };
    if !seen_documents(ctx, place, std::slice::from_ref(&row)).await?.contains(&st(&row, "id")) {
        return Err(not_found().into());
    }
    Ok(row)
}

async fn links_for(ctx: &Ctx, place: &Place) -> Result<bool, Error> {
    may_do(ctx, place, "payments", RoleAction::Send).await
}

fn delivery_status(status: &str) -> Option<&'static str> {
    Some(match status {
        "scheduled" | "queued" | "sent" => "sent",
        "delivered" | "read" => "delivered",
        "failed" | "undelivered" => "failed",
        "complained" => "complained",
        "blocked" | "cancelled" => "blocked",
        _ => return None,
    })
}

fn delivery_rank(status: &str) -> i64 {
    match status {
        "delivered" => 1,
        "blocked" => 2,
        "complained" => 3,
        "failed" => 4,
        _ => 0,
    }
}

async fn delivery_of(ctx: &Ctx, r: &Value) -> Result<Value, Error> {
    let mut found: Option<(&'static str, Value)> = None;
    for channel in ["email", "sms"] {
        let Some(message_id) = get(r, "sent_messages").get(channel) else { continue };
        let read = ctx.tools().call(MESSAGE_GET, json!({ "id": message_id })).await?;
        let CallResult::Ok { data: message, .. } = read else { continue };
        let Some(status) = message.get("status").and_then(Value::as_str).and_then(delivery_status) else { continue };
        let problem = status == "failed" || status == "complained" || status == "blocked";
        let detail = message.get("statusDetail").and_then(Value::as_str).filter(|d| problem && !d.is_empty());
        let delivery = json!({ "channel": channel, "status": status, "reason": detail });
        if found.as_ref().is_none_or(|(at, _)| delivery_rank(status) > delivery_rank(at)) {
            found = Some((status, delivery));
        }
    }
    Ok(found.map_or(Value::Null, |(_, d)| d))
}

async fn document_out(ctx: &Ctx, deps: &Deps, place: &Place, row: &Value, links: bool, delivery: bool) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let doc_id = st(row, "id");
    let recipients = recipients_of(db, place, &doc_id).await?;
    let mut deliveries: Vec<(String, Value)> = Vec::new();
    if delivery && links {
        for r in &recipients {
            deliveries.push((st(r, "id"), delivery_of(ctx, r).await?));
        }
    }
    let page = if links { Some(page_links(deps, place).await?) } else { None };
    let emails = links && !madops_base::shared::hidden_addresses(&ctx.visibility.hidden_fields).email && status_of(row, ctx.now()) != "completed";
    let events = sql_rows(
        db,
        "SELECT contact_id, action, at, device, address, seen_sha256 FROM payments.document_events WHERE sub_account_id = $1 AND account_id = $2 AND document_id = $3 AND action NOT LIKE 'channel:%' ORDER BY at, id",
        &with_place(place, vec![Param::from(doc_id.as_str())]),
    )
    .await?;
    let recipients_out: Vec<Value> = recipients
        .iter()
        .map(|r| {
            let url = match (&page, s(r, "token").filter(|t| !t.is_empty())) {
                (Some(page), Some(token)) => json!(page.document(&token)),
                _ => Value::Null,
            };
            let rid = st(r, "id");
            json!({
                "contactId": get(r, "contact_id"),
                "role": get(r, "role"),
                "order": get(r, "sign_order"),
                "url": url,
                "status": get(r, "status"),
                "declineReason": get(r, "decline_reason"),
                "as": get(r, "field_role"),
                "email": if emails { s(r, "shown_email").filter(|e| !e.is_empty()).map_or(Value::Null, Value::from) } else { Value::Null },
                "delivery": deliveries.iter().find(|(id, _)| *id == rid).map_or(Value::Null, |(_, d)| d.clone()),
            })
        })
        .collect();
    let shown_lines = get(row, "shown_lines");
    let value = if shown_lines.is_null() { Value::Null } else { json!({ "amountMicros": get(shown_lines, "total"), "currency": get(shown_lines, "currency") }) };
    let business = match s(row, "sender_role") {
        None => Value::Null,
        Some(sender_role) => {
            let body = shown_body(db, place, row).await?;
            let fields: Vec<Fillable> = fillables_in(&body).into_iter().filter(|f| f.role == sender_role).collect();
            let signed_name = if links { get(row, "sender_signature").get("name").cloned().unwrap_or(Value::Null) } else { Value::Null };
            json!({
                "role": sender_role,
                "signedBy": get(row, "sender_signed_by"),
                "signedName": signed_name,
                "signedAt": iso(get(row, "sender_signed_at")),
                "fields": fillables_json(fields),
            })
        }
    };
    let history: Vec<Value> = events
        .iter()
        .map(|e| {
            json!({
                "contactId": get(e, "contact_id"),
                "action": get(e, "action"),
                "at": iso_or_empty(get(e, "at")),
                "device": if links { get(e, "device").clone() } else { Value::Null },
                "address": if links { get(e, "address").clone() } else { Value::Null },
                "seenSha256": get(e, "seen_sha256"),
            })
        })
        .collect();
    let expires = get(row, "expires_on");
    Ok(json!({
        "id": get(row, "id"),
        "title": get(row, "title"),
        "templateId": get(row, "template_id"),
        "templateVersion": get(row, "template_version"),
        "recordId": get(row, "record_id"),
        "status": status_of(row, ctx.now()),
        "recipients": recipients_out,
        "expiresOn": if expires.is_null() { Value::Null } else { json!(day(expires)) },
        "payment": get(row, "payment"),
        "invoiceId": get(row, "invoice_id"),
        "shownSha256": get(row, "shown_sha256"),
        "sha256": get(row, "sha256"),
        "value": value,
        "withdrawReason": get(row, "withdraw_reason"),
        "remindEveryDays": get(row, "remind_every_days"),
        "business": business,
        "history": history,
    }))
}

fn address_of(ctx: &Ctx) -> Option<String> {
    ctx.client_address.as_deref().filter(|a| !a.is_empty()).map(|a| js::slice(a, 0, Some(64)))
}

#[derive(Default)]
struct Ev<'a> {
    contact_id: Option<&'a str>,
    action: &'a str,
    device: Option<String>,
    seen: Option<String>,
    address: Option<String>,
}

async fn add_event(ctx: &Ctx, place: &Place, document_id: &str, event: Ev<'_>) -> Result<(), Error> {
    db_of(ctx)?
        .query(
            "INSERT INTO payments.document_events (sub_account_id, account_id, id, document_id, contact_id, action, device, seen_sha256, at, address)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
            &with_place(
                place,
                vec![
                    Param::from(madops_base::ids::new_id()),
                    Param::from(document_id),
                    opt(event.contact_id),
                    Param::from(event.action),
                    opt(event.device),
                    opt(event.seen),
                    Param::from(iso_ms(ctx.now())),
                    opt(event.address),
                ],
            ),
        )
        .await?;
    Ok(())
}

async fn change_document(ctx: &Ctx, place: &Place, document_id: &str, set: &str, values: Vec<Param>) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let row_place = RowPlace::from(place);
    let before = snap(db, "document", &row_place, document_id, false).await?;
    db.query(
        &format!("UPDATE payments.documents SET {set}, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3"),
        &with_place(place, std::iter::once(Param::from(document_id)).chain(values).collect()),
    )
    .await?;
    log_row(ctx, "document", &row_place, document_id, before.as_ref()).await?;
    document_of(db, place, document_id, false).await?.ok_or_else(|| not_found().into())
}

async fn change_recipient(ctx: &Ctx, place: &Place, recipient_id: &str, set: &str, values: Vec<Param>) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let row_place = RowPlace::from(place);
    let before = snap(db, "document-recipient", &row_place, recipient_id, false).await?;
    db.query(
        &format!("UPDATE payments.document_recipients SET {set}, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3"),
        &with_place(place, std::iter::once(Param::from(recipient_id)).chain(values).collect()),
    )
    .await?;
    log_row(ctx, "document-recipient", &row_place, recipient_id, before.as_ref()).await?;
    Ok(())
}

fn signs(r: &Value) -> bool {
    st(r, "role") != "viewer"
}

fn order_of(r: &Value) -> i64 {
    get(r, "sign_order").as_i64().unwrap_or(-1)
}

fn in_turn(recipients: &[Value]) -> Vec<&Value> {
    if recipients.iter().any(|r| st(r, "status") == "declined") {
        return Vec::new();
    }
    let first = recipients.iter().filter(|r| signs(r) && st(r, "status") != "signed").map(order_of).min();
    recipients.iter().filter(|r| !signs(r) || (st(r, "status") != "signed" && Some(order_of(r)) == first)).collect()
}

fn all_signed(recipients: &[Value]) -> bool {
    recipients.iter().filter(|r| signs(r)).all(|r| st(r, "status") == "signed")
}

async fn new_token(db: &Db) -> Result<String, Error> {
    add_public_token(db, &NewPublicToken { kind: SIGNER_KIND.into(), value: None, expires_at: None, uuid: false }).await
}

async fn give_link(ctx: &Ctx, place: &Place, r: &Value) -> Result<bool, Error> {
    if !get(r, "token").is_null() {
        return Ok(false);
    }
    let token = new_token(db_of(ctx)?).await?;
    change_recipient(ctx, place, &st(r, "id"), "token = $4", vec![Param::from(token)]).await?;
    Ok(true)
}

fn last_day_ms(doc: &Value) -> Option<i64> {
    let expires = get(doc, "expires_on");
    if expires.is_null() {
        return None;
    }
    madops_base::js::date_parse(&format!("{}T00:00:00Z", day(expires)))
}

async fn email_of(db: &Db, place: &Place, r: &Value) -> Result<Option<String>, Error> {
    let Some(shown) = s(r, "shown_email").filter(|e| !e.is_empty()) else { return Ok(None) };
    let contact_id = st(r, "contact_id");
    let primary = contact_info(db, place, Some(&contact_id)).await?.and_then(|c| c.email);
    if primary.is_some_and(|p| p.trim().eq_ignore_ascii_case(shown.trim())) {
        return Ok(None);
    }
    Ok(held(&held_addresses(db, place, &contact_id, "email").await?, &shown, "email").cloned())
}

struct How<'a> {
    kind: &'a str,
    message: Option<&'a str>,
    reminder: Option<i64>,
}

async fn send_link(ctx: &Ctx, deps: &Deps, place: &Place, doc: &Value, r: &Value, channels: &[String], how: How<'_>, mut refused: Option<&mut Vec<String>>) -> Result<bool, Error> {
    let db = db_of(ctx)?;
    let rid = st(r, "id");
    let token = match s(r, "token") {
        None => {
            let token = new_token(db).await?;
            change_recipient(ctx, place, &rid, "token = $4, status = 'sent'", vec![Param::from(token.as_str())]).await?;
            token
        }
        Some(token) => {
            if st(r, "status") == "waiting" {
                change_recipient(ctx, place, &rid, "status = 'sent'", vec![]).await?;
            }
            token
        }
    };
    let url = page_links(deps, place).await?.document(&token);
    let mut stored = false;
    let mut messages = Map::new();
    let built = if channels.is_empty() {
        None
    } else {
        let look = document_look(&business_name(db, place).await?);
        let title = st(doc, "title");
        let role = st(r, "role");
        Some(link_message(&look, how.kind, &LinkDoc { title: &title, role: &role, url: &url, last_day_ms: last_day_ms(doc), message: how.message }))
    };
    let contact_id = st(r, "contact_id");
    let doc_id = st(doc, "id");
    let picked = if channels.iter().any(|c| c == "email") { email_of(db, place, r).await? } else { None };
    for channel in channels {
        let Some(built) = &built else { break };
        let email = channel == "email";
        let key = match how.reminder {
            None => format!("document-link-{doc_id}-{contact_id}-{channel}"),
            Some(n) => format!("document-reminder-{doc_id}-{contact_id}-{channel}-{n}"),
        };
        let sent = send_to_contact(
            ctx,
            Message {
                contact_id: contact_id.clone(),
                channel: channel.clone(),
                to: if email { picked.clone() } else { None },
                subject: built.subject.clone(),
                body: built.sms.clone(),
                key: Some(key),
                email: if email { Some((built.text.clone(), built.html.clone())) } else { None },
                action: if email { built.action.clone() } else { None },
            },
        )
        .await?;
        stored = stored || sent.stored;
        if let Some(message_id) = sent.message_id {
            messages.insert(channel.clone(), json!(message_id));
        }
        if !sent.stored
            && let Some(reason) = sent.reason
            && let Some(list) = refused.as_deref_mut()
        {
            list.push(reason);
        }
    }
    if !messages.is_empty() {
        change_recipient(ctx, place, &rid, "sent_messages = $4::jsonb", vec![Param::from(stringify(&Value::Object(messages)))]).await?;
    }
    if stored {
        add_event(ctx, place, &doc_id, Ev { contact_id: Some(&contact_id), action: if how.reminder.is_none() { "sent" } else { "reminded" }, ..Ev::default() }).await?;
    }
    Ok(stored || get(r, "token").is_null() || st(r, "status") == "waiting")
}

fn waits_for(recipients: &[Value]) -> String {
    let roles = unique(in_turn(recipients).into_iter().filter(|r| signs(r)).map(|r| st(r, "role")));
    if roles.is_empty() { "those before you".into() } else { format!("the {} before you", roles.join(" and the ")) }
}

async fn channels_of(db: &Db, place: &Place, document_id: &str) -> Result<Vec<String>, Error> {
    let found = sql_rows(
        db,
        "SELECT DISTINCT action FROM payments.document_events WHERE sub_account_id = $1 AND account_id = $2 AND document_id = $3 AND (action LIKE 'channel:%' OR action = 'link')",
        &with_place(place, vec![Param::from(document_id)]),
    )
    .await?;
    let list: Vec<String> = found.iter().map(|f| js::slice(&st(f, "action"), 8, None)).filter(|c| c == "email" || c == "sms").collect();
    if !list.is_empty() {
        return Ok(list);
    }
    Ok(if found.iter().any(|f| st(f, "action") == "link") { Vec::new() } else { vec!["email".into()] })
}

fn reminder_key(document_id: &str) -> String {
    format!("payments.document-reminder:{document_id}")
}

async fn reminded_count(db: &Db, place: &Place, document_id: &str) -> Result<i64, Error> {
    let found = sql_one(
        db,
        "SELECT count(*)::int AS n FROM payments.document_events WHERE sub_account_id = $1 AND account_id = $2 AND document_id = $3 AND action = 'reminded'",
        &with_place(place, vec![Param::from(document_id)]),
    )
    .await?;
    Ok(found.map_or(0, |f| n(&f, "n")))
}

async fn keep_reminder(ctx: &Ctx, place: &Place, row: &Value) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let Some(every) = get(row, "remind_every_days").as_i64() else { return Ok(()) };
    let doc_id = st(row, "id");
    let sent = reminded_count(db, place, &doc_id).await?;
    let at = ctx.now() + every * DAY_MS;
    let expires = get(row, "expires_on");
    let last_day = if expires.is_null() { None } else { madops_base::js::date_parse(&format!("{}T23:59:59Z", day(expires))) };
    if sent >= MAX_REMINDERS || last_day.is_some_and(|l| at > l) {
        cancel_events(db, &reminder_key(&doc_id)).await?;
        return Ok(());
    }
    let mut data = Map::new();
    data.insert("documentId".into(), json!(doc_id));
    schedule_event(
        db,
        &ScheduledEventInput {
            record_kind: Some("document".into()),
            record_id: Some(doc_id.clone()),
            data: Some(data),
            now: Some(ctx.now()),
            tool: Some(REMINDER_TOOL.into()),
            ..ScheduledEventInput::new(reminder_key(&doc_id), REMINDER_EVENT, at)
        },
    )
    .await
}

async fn remind_due(ctx: &Ctx, deps: &Deps, place: &Place, row: &Value) -> Result<i64, Error> {
    let db = db_of(ctx)?;
    let doc_id = st(row, "id");
    let recipients = recipients_of(db, place, &doc_id).await?;
    let channels = channels_of(db, place, &doc_id).await?;
    let count = reminded_count(db, place, &doc_id).await?;
    let mut reminded = 0;
    for r in in_turn(&recipients) {
        let status = st(r, "status");
        if !signs(r) || status == "signed" || status == "declined" {
            continue;
        }
        if send_link(ctx, deps, place, row, r, &channels, How { kind: "reminder", message: None, reminder: Some(count + 1) }, None).await? {
            reminded += 1;
        }
    }
    Ok(reminded)
}

fn utf16_order(a: &String, b: &String) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

fn fields_in(body: &Value) -> Vec<String> {
    fn walk(value: &Value, found: &mut Vec<String>) {
        match value {
            Value::Array(items) => items.iter().for_each(|v| walk(v, found)),
            Value::Object(o) => {
                if o.get("type").and_then(Value::as_str) == Some("field")
                    && let Some(props) = o.get("props").and_then(Value::as_object)
                    && let Some(path) = props.get("path").and_then(Value::as_str)
                    && !js::trim(path).is_empty()
                {
                    found.push(js::trim(path).to_owned());
                }
                o.values().for_each(|v| walk(v, found));
            }
            Value::String(text) => {
                for m in FIELD_USE.captures_iter(text) {
                    if let Some(field) = m.get(1) {
                        found.push(field.as_str().to_owned());
                    }
                }
            }
            _ => {}
        }
    }
    let mut found = Vec::new();
    walk(body, &mut found);
    let mut out = unique(found);
    out.sort_by(utf16_order);
    out
}

async fn builder(ctx: &Ctx, tool: &str, input: Value, base: &str) -> Result<Value, Error> {
    match ctx.tools().call(tool, input).await? {
        CallResult::Ok { data, .. } => Ok(data),
        CallResult::Err(mut error) => {
            if let Some(fields) = error.fields.as_mut() {
                for f in fields.iter_mut() {
                    f.path = BUILDER_PAGE.replace(&f.path, NoExpand(base)).into_owned();
                }
            }
            Err(error.into())
        }
    }
}

async fn render(ctx: &Ctx, project_id: &Value, version: &Value, records: &Map<String, Value>, data: Value, values: Option<&Value>, title: Option<&Value>) -> Result<Value, Error> {
    let mut input = json!({ "projectId": project_id, "version": version, "records": records, "data": data });
    if let Some(values) = values {
        input["values"] = values.clone();
    }
    if let Some(title) = title {
        input["title"] = title.clone();
    }
    builder(ctx, BUILDER_PDF, input, "body").await
}

fn template_out(row: &Value) -> Value {
    let body = get(row, "body");
    json!({
        "id": get(row, "id"),
        "title": get(row, "title"),
        "version": get(row, "template_version"),
        "body": body,
        "fields": get(row, "fields"),
        "items": get(row, "items"),
        "payment": get(row, "payment"),
        "projectId": get(row, "project_id"),
        "roles": roles_of(body),
        "signingFields": fillables_json(fillables_in(body)),
    })
}

fn refuse_unknown(rendered: &Value) -> Result<(), ToolError> {
    let merge = arr(rendered, "warnings")
        .iter()
        .filter(|w| st(w, "code") == "unknown-merge-field")
        .flat_map(|w| merge_field_uses(&st(w, "message"), MergeGrammar::default()).into_iter().take(1).map(|u| u.field));
    let mut unknown = unique(strings(rendered, "unknownFields").into_iter().chain(merge));
    unknown.sort_by(utf16_order);
    if unknown.is_empty() {
        return Ok(());
    }
    let names = unknown.iter().map(|f| format!("\"{f}\"")).collect::<Vec<_>>().join(", ");
    let one = unknown.len() == 1;
    Err(invalid(
        "body",
        format!(
            "The template names {}: {names}. Remove {}, or add the custom field first.",
            if one { "a field that does not exist" } else { "fields that do not exist" },
            if one { "it" } else { "them" }
        ),
    ))
}

async fn add_version(ctx: &Ctx, place: &Place, row: &Value) -> Result<(), Error> {
    let by = &ctx.tenant.principal;
    db_of(ctx)?
        .query(
            "INSERT INTO payments.document_template_versions (sub_account_id, account_id, template_id, template_version, title, body, project_version, items, payment, saved_at, saved_by_kind, saved_by_id)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
            &with_place(
                place,
                vec![
                    Param::from(get(row, "id")),
                    Param::from(get(row, "template_version")),
                    Param::from(get(row, "title")),
                    Param::from(stringify(get(row, "body"))),
                    Param::from(get(row, "project_version")),
                    Param::from(stringify(get(row, "items"))),
                    Param::from(get(row, "payment")),
                    Param::from(iso_ms(ctx.now())),
                    Param::from(by.kind.as_str()),
                    Param::from(by.id.as_str()),
                ],
            ),
        )
        .await?;
    Ok(())
}

async fn next_version(db: &Db, place: &Place, template_id: &str) -> Result<i64, Error> {
    let found = sql_one(
        db,
        "SELECT coalesce(max(template_version), 0) + 1 AS n FROM payments.document_template_versions WHERE sub_account_id = $1 AND account_id = $2 AND template_id = $3",
        &with_place(place, vec![Param::from(template_id)]),
    )
    .await?;
    Ok(found.map_or(1, |f| n(&f, "n")))
}

async fn check_items(ctx: &Ctx, place: &Place, items: &[Value]) -> Result<Vec<Value>, Error> {
    if items.is_empty() {
        return Ok(Vec::new());
    }
    let db = db_of(ctx)?;
    let book = tax_book(db, place, TaxBookOptions::default()).await?;
    let priced = price_lines(db, place, items, &no_buyer(), &book, "items", None, None).await?;
    Ok(with_line_currency(items, &priced.currency))
}

fn priced_json(p: &Priced) -> Value {
    json!({ "lines": p.lines_json(), "currency": p.currency, "subtotal": p.subtotal, "tax": p.tax, "total": p.total, "discount": p.discount })
}

fn name_of(contact: &Value) -> String {
    s(contact, "name").filter(|n| !n.is_empty()).unwrap_or_else(|| "This Contact".into())
}

async fn may_create(ctx: &Ctx, place: &Place) -> Result<bool, Error> {
    may_do(ctx, place, "payments", RoleAction::Create).await
}

async fn records_for(ctx: &Ctx, place: &Place, contact_id: Option<&str>, record_id: Option<&str>) -> Result<Map<String, Value>, Error> {
    let mut records = Map::new();
    if let Some(contact_id) = contact_id {
        records.insert("contact".into(), json!(contact_id));
    }
    if let Some(record_id) = record_id {
        let found = find_records(db_of(ctx)?, place, &[record_id.to_owned()], false).await?.shift_remove(record_id);
        match found {
            Some(found) if (found.kind == "opportunity" || found.kind == "company") && can_see(ctx, Some(&found.id), found.owner_id.as_deref(), &found.follower_ids) => {
                records.insert(found.kind.clone(), json!(record_id));
            }
            _ => return Err(invalid("recordId", "That is not an Opportunity or a Company you can see.").into()),
        }
    }
    Ok(records)
}

async fn priced_for(ctx: &Ctx, deps: &Deps, place: &Place, items: &[Value], contact_id: Option<&str>) -> Result<Option<Value>, Error> {
    if items.is_empty() {
        return Ok(None);
    }
    let db = db_of(ctx)?;
    let buyer = match contact_id {
        None => no_buyer(),
        Some(contact_id) => contact_buyer(db, place, Some(contact_id)).await?,
    };
    let book = tax_book(db, place, TaxBookOptions { deps: Some(deps), ..TaxBookOptions::default() }).await?;
    Ok(Some(priced_json(&price_lines(db, place, items, &buyer, &book, "items", None, None).await?)))
}

struct Totals {
    lines: Vec<Value>,
    subtotal: Value,
    discount: Value,
    discount_micros: f64,
    taxes: Vec<Value>,
    total: Value,
}

fn priced_totals(priced: &Value) -> Totals {
    let currency = get(priced, "currency").clone();
    let m = |amount: f64| json!({ "amountMicros": json_num(amount), "currency": currency });
    let f = |v: &Value| crate::util::numf(v);
    let mut taxes: Vec<(f64, f64)> = Vec::new();
    for line in arr(priced, "lines") {
        let tax = f(get(line, "taxMicros"));
        if tax != 0.0 {
            let bps = f(get(line, "taxRateBps"));
            match taxes.iter_mut().find(|(b, _)| *b == bps) {
                Some(slot) => slot.1 += tax,
                None => taxes.push((bps, tax)),
            }
        }
    }
    taxes.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let discount = f(get(priced, "discount"));
    Totals {
        lines: arr(priced, "lines")
            .iter()
            .map(|l| {
                let unit = f(get(l, "unitMicros"));
                json!({
                    "name": get(l, "description"),
                    "quantity": get(l, "quantity"),
                    "unitPrice": m(unit),
                    "amount": m(if discount > 0.0 { unit * f(get(l, "quantity")) } else { f(get(l, "totalMicros")) }),
                })
            })
            .collect(),
        subtotal: m(f(get(priced, "subtotal")) + discount),
        discount: m(discount),
        discount_micros: discount,
        taxes: taxes.into_iter().map(|(bps, amount)| json!({ "name": "Tax", "rate": json_num(bps / 100.0), "amount": m(amount) })).collect(),
        total: m(f(get(priced, "total"))),
    }
}

fn priced_out(priced: &Value) -> Value {
    let t = priced_totals(priced);
    json!({ "lines": t.lines, "totals": { "subtotal": t.subtotal, "discountTotal": t.discount, "taxes": t.taxes, "total": t.total } })
}

fn print_data(priced: Option<&Value>) -> Map<String, Value> {
    let Some(priced) = priced else { return Map::new() };
    let t = priced_totals(priced);
    let mut totals = Map::new();
    totals.insert("subtotal".into(), t.subtotal);
    if t.discount_micros > 0.0 {
        totals.insert("discount".into(), t.discount);
    }
    totals.insert("taxes".into(), Value::Array(t.taxes));
    totals.insert("total".into(), t.total);
    let mut out = Map::new();
    out.insert("lines".into(), Value::Array(t.lines));
    out.insert("totals".into(), Value::Object(totals));
    out
}

fn legacy_signers(body: &Value) -> Vec<String> {
    fn walk(value: &Value, names: &mut Vec<String>) {
        match value {
            Value::Array(items) => items.iter().for_each(|v| walk(v, names)),
            Value::Object(o) => {
                let type_ = o.get("type").and_then(Value::as_str);
                if matches!(type_, Some("signature" | "initials" | "signed-date"))
                    && let Some(props) = o.get("props").and_then(Value::as_object)
                    && let Some(signer) = props.get("signer").and_then(Value::as_str)
                {
                    let name = js::trim(signer);
                    if !name.is_empty() && !names.iter().any(|n| n == name) {
                        names.push(name.to_owned());
                    }
                }
                o.values().for_each(|v| walk(v, names));
            }
            _ => {}
        }
    }
    let mut names = Vec::new();
    walk(body, &mut names);
    names
}

pub fn roles_of(body: &Value) -> Vec<String> {
    let mut roles: Vec<String> = Vec::new();
    for name in fillables_in(body).into_iter().map(|f| f.role).chain(legacy_signers(body)) {
        if !roles.contains(&name) {
            roles.push(name);
        }
    }
    roles
}

async fn shown_body(db: &Db, place: &Place, doc: &Value) -> Result<Value, Error> {
    let found = sql_one(
        db,
        "SELECT body FROM payments.document_template_versions WHERE sub_account_id = $1 AND account_id = $2 AND template_id = $3 AND template_version = $4",
        &with_place(place, vec![Param::from(get(doc, "template_id")), Param::from(get(doc, "template_version"))]),
    )
    .await?;
    Ok(found.map_or(Value::Null, |f| get(&f, "body").clone()))
}

fn mark_of(s: &Value, at: Option<&Value>) -> Value {
    let value = get(s, "value").clone();
    let mut entry = Map::new();
    if st(s, "kind") == "drawn" {
        entry.insert("image".into(), value);
    } else {
        entry.insert("text".into(), value);
    }
    if let Some(at) = at.filter(|a| !a.is_null()) {
        entry.insert("at".into(), iso(at));
    }
    Value::Object(entry)
}

fn signatures_of(body: &Value, recipients: &[Value], doc: Option<&Value>) -> Map<String, Value> {
    let names = legacy_signers(body);
    let mut out = Map::new();
    for (i, r) in recipients.iter().filter(|r| signs(r) && !get(r, "signature").is_null()).enumerate() {
        let entry = mark_of(get(r, "signature"), Some(get(r, "signed_at")));
        out.insert(st(r, "contact_id"), entry.clone());
        let name = s(r, "field_role").or_else(|| names.get(i).cloned());
        if let Some(name) = name {
            out.insert(name, entry);
        }
    }
    if let Some(doc) = doc {
        let signature = get(doc, "sender_signature");
        if let Some(sender_role) = s(doc, "sender_role").filter(|r| !r.is_empty())
            && !signature.is_null()
        {
            out.insert(sender_role, mark_of(signature, Some(get(doc, "sender_signed_at"))));
        }
    }
    out
}

fn fills_of(recipients: &[Value], doc: Option<&Value>) -> Map<String, Value> {
    let mut out = Map::new();
    for r in recipients {
        if st(r, "status") == "signed"
            && let Some(fills) = get(r, "fills").as_object()
        {
            for (k, v) in fills {
                out.insert(k.clone(), v.clone());
            }
        }
    }
    if let Some(fills) = doc.and_then(|d| get(d, "sender_fills").as_object()) {
        for (k, v) in fills {
            out.insert(k.clone(), v.clone());
        }
    }
    out
}

fn initials_of(name: &str) -> String {
    let joined: String = name
        .split(char::is_whitespace)
        .filter(|w| !w.is_empty())
        .map(|w| w.chars().next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default())
        .collect();
    js::slice(&joined, 0, Some(6))
}

fn shown_content(body: &Value, values: &Value) -> Result<Option<Value>, Error> {
    let parts = get(body, "body").as_array().cloned().unwrap_or_default();
    let Some(prose) = parts.iter().find(|c| c.get("type").and_then(Value::as_str) == Some("prose")) else { return Ok(None) };
    let doc = get(get(prose, "props"), "doc");
    let lookup = |field: &str, _: &MergeSpot| -> Option<String> { values.get(js::trim(field).to_lowercase()).and_then(Value::as_str).map(str::to_owned) };
    Ok(Some(map_prose_text(doc, &mut |text| fill_merge_fields(text, &lookup, MergeSpot::default()))?))
}

fn assign_roles(roles: &[String], recipients: &[Value]) -> Result<Vec<(String, String)>, ToolError> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut taken: Vec<String> = Vec::new();
    let set = |out: &mut Vec<(String, String)>, contact: String, role: String| match out.iter_mut().find(|(c, _)| *c == contact) {
        Some(slot) => slot.1 = role,
        None => out.push((contact, role)),
    };
    for (i, r) in recipients.iter().enumerate() {
        let Some(as_) = s(r, "as") else { continue };
        let path = format!("recipients.{i}.as");
        if st(r, "role") == "viewer" {
            return Err(invalid(path, "A viewer reads the document and fills in nothing, so they take no role."));
        }
        if !roles.contains(&as_) {
            return Err(invalid(
                path,
                if roles.is_empty() { "This template has no fields to fill, so there is no role to take.".to_owned() } else { format!("This template has no role \"{as_}\". Its roles are: {}.", roles.join(", ")) },
            ));
        }
        if taken.contains(&as_) {
            return Err(invalid(path, format!("Another recipient fills \"{as_}\" already; each role is one recipient's.")));
        }
        taken.push(as_.clone());
        set(&mut out, st(r, "contactId"), as_);
    }
    let left: Vec<&String> = roles.iter().filter(|role| !taken.contains(role)).collect();
    let mut rest: Vec<(usize, &Value)> = recipients.iter().enumerate().filter(|(_, r)| st(r, "role") != "viewer" && s(r, "as").is_none()).collect();
    rest.sort_by_key(|(i, r)| (get(r, "order").as_i64().unwrap_or(-1), *i));
    for (j, (_, r)) in rest.into_iter().enumerate() {
        if let Some(role) = left.get(j) {
            set(&mut out, st(r, "contactId"), (*role).clone());
        }
    }
    Ok(out)
}

fn png(value: &str) -> bool {
    PNG.is_match(value)
}

fn fills_for(mine: &[Fillable], input: &Value, at: &str) -> Result<Option<Map<String, Value>>, ToolError> {
    let values = get(input, "values").as_object().cloned().unwrap_or_default();
    for key in values.keys() {
        let ok = mine.iter().find(|f| f.id == *key).is_some_and(|f| matches!(kind_of(f), "text" | "checkbox" | "dropdown"));
        if !ok {
            return Err(invalid(format!("values.{key}"), "This is not one of your fields to fill in."));
        }
    }
    if mine.is_empty() {
        return Ok(None);
    }
    let mark = |given: &Value, path: &str| -> Result<Value, ToolError> {
        let value = st(given, "value");
        if st(given, "kind") == "drawn" {
            if !png(&value) {
                return Err(invalid(format!("{path}.value"), "A drawn mark is a PNG image (a data:image/png;base64 URL)."));
            }
            return Ok(json!({ "image": value, "at": at }));
        }
        Ok(json!({ "text": js::slice(js::trim(&value), 0, Some(200)), "at": at }))
    };
    let signature = get(input, "signature");
    let mut out = Map::new();
    for f in mine {
        let trimmed = js::trim(&f.label);
        let label = if trimmed.is_empty() { kind_of(f).to_owned() } else { trimmed.to_owned() };
        let given = values.get(&f.id);
        let path = format!("values.{}", f.id);
        match kind_of(f) {
            "signature" => {
                out.insert(f.id.clone(), mark(signature, "signature")?);
            }
            "initials" => {
                let typed = if st(signature, "kind") == "typed" { initials_of(&st(signature, "value")) } else { String::new() };
                let given_initials = match input.get("initials").filter(|i| !i.is_null()) {
                    Some(i) => Some(i.clone()),
                    None if typed.is_empty() => None,
                    None => Some(json!({ "kind": "typed", "value": typed })),
                };
                let Some(given_initials) = given_initials else { return Err(invalid("initials", "This document asks for your initials: type or draw them.")) };
                if st(&given_initials, "kind") == "typed" && js::trim(&st(&given_initials, "value")).chars().count() > INITIALS_MAX {
                    return Err(invalid("initials.value", format!("Initials are at most {INITIALS_MAX} characters (\"AL\" for Ada Lovelace): type your initials, not your name.")));
                }
                out.insert(f.id.clone(), mark(&given_initials, "initials")?);
            }
            "date" => {
                out.insert(f.id.clone(), json!({ "at": at }));
            }
            "text" => {
                if given.is_some_and(|v| !v.is_string()) {
                    return Err(invalid(path, format!("\"{label}\" takes words.")));
                }
                let text = js::trim(given.and_then(Value::as_str).unwrap_or("")).to_owned();
                if text.is_empty() && f.required {
                    return Err(invalid(path, format!("Fill in \"{label}\": it is required.")));
                }
                if !text.is_empty() {
                    out.insert(f.id.clone(), json!({ "text": text, "at": at }));
                }
            }
            "checkbox" => {
                if given.is_some_and(|v| !v.is_boolean()) {
                    return Err(invalid(path, format!("\"{label}\" is ticked (true) or not (false).")));
                }
                let ticked = given == Some(&Value::Bool(true));
                if !ticked && f.required {
                    return Err(invalid(path, format!("Tick \"{label}\": it is required.")));
                }
                out.insert(f.id.clone(), json!({ "checked": ticked, "at": at }));
            }
            "dropdown" => {
                if let Some(v) = given
                    && (!v.is_string() || v.as_str().is_some_and(|t| !t.is_empty() && !f.options.iter().any(|o| o == t)))
                {
                    return Err(invalid(path, format!("Pick one of the options for \"{label}\": {}.", f.options.join(", "))));
                }
                let picked = given.and_then(Value::as_str).unwrap_or("");
                if picked.is_empty() && f.required {
                    return Err(invalid(path, format!("Pick an option for \"{label}\": it is required.")));
                }
                if !picked.is_empty() {
                    out.insert(f.id.clone(), json!({ "text": picked, "at": at }));
                }
            }
            _ => {}
        }
    }
    Ok(Some(out))
}

fn starts_with_ci(text: &str, prefix: &str) -> bool {
    text.len() >= prefix.len() && text.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

const IMAGE_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];

fn walk_images<'a>(media: Option<&'a Arc<dyn FileMedia>>, node: &'a Value, total: &'a mut usize) -> BoxFuture<'a, Result<Value, Error>> {
    Box::pin(async move {
        let Some(n) = node.as_object() else { return Ok(node.clone()) };
        if n.get("type").and_then(Value::as_str) == Some("image") {
            let src = n.get("attrs").and_then(|a| a.get("src")).and_then(Value::as_str).unwrap_or("");
            if *total >= PAGE_IMAGES_BYTES {
                return Ok(Value::Null);
            }
            let length = js::len16(src);
            if IMAGE_TYPES.iter().any(|t| starts_with_ci(src, &format!("data:{t};base64,"))) && (length as f64) <= PAGE_IMAGE_BYTES as f64 * 1.4 {
                *total += length;
                return Ok(node.clone());
            }
            let response = match media {
                Some(media) if starts_with_ci(src, "https://") => media.media(src).await?,
                _ => None,
            };
            let content_type = response.as_ref().and_then(|r| r.header("content-type")).unwrap_or("").split(';').next().unwrap_or("").trim().to_lowercase();
            let Some(response) = response.filter(|r| r.status == 200 && IMAGE_TYPES.contains(&content_type.as_str())) else { return Ok(Value::Null) };
            let bytes = response.body;
            if bytes.len() > PAGE_IMAGE_BYTES || *total + bytes.len() > PAGE_IMAGES_BYTES {
                return Ok(Value::Null);
            }
            *total += bytes.len();
            let mut attrs = n.get("attrs").and_then(Value::as_object).cloned().unwrap_or_default();
            attrs.insert("src".into(), json!(format!("data:{content_type};base64,{}", base64_of(&bytes))));
            let mut out = n.clone();
            out.insert("attrs".into(), Value::Object(attrs));
            return Ok(Value::Object(out));
        }
        let Some(content) = n.get("content").and_then(Value::as_array) else { return Ok(node.clone()) };
        let mut kids = Vec::new();
        for k in content {
            let out = walk_images(media, k, total).await?;
            if !out.is_null() {
                kids.push(out);
            }
        }
        let mut out = n.clone();
        out.insert("content".into(), Value::Array(kids));
        Ok(Value::Object(out))
    })
}

async fn inline_images(deps: &Deps, content: &Value) -> Result<Value, Error> {
    let media = deps.media();
    let mut total = 0usize;
    walk_images(media.as_ref(), content, &mut total).await
}

fn device_for(device: &str) -> String {
    let length = js::len16(device);
    if length <= 400 {
        return device.to_owned();
    }
    let tail = DEVICE_TAIL.find(device).map_or("", |m| m.as_str());
    format!("{}{tail}", js::slice(device, 0, Some(400 - js::len16(tail) as i64)))
}

async fn certificate_of(db: &Db, place: &Place, doc: &Value, recipients: &[Value], completed_at: i64) -> Result<Value, Error> {
    let mut people: Vec<(String, String, String)> = Vec::new();
    for r in recipients {
        let contact_id = st(r, "contact_id");
        let (name, email) = match s(r, "shown_name") {
            Some(shown) => (js::slice(&shown, 0, Some(200)), js::slice(&s(r, "shown_email").unwrap_or_default(), 0, Some(320))),
            None => {
                let c = contact_info(db, place, Some(&contact_id)).await?;
                (js::slice(c.as_ref().map_or("", |c| c.name.as_str()), 0, Some(200)), js::slice(c.as_ref().and_then(|c| c.email.as_deref()).unwrap_or(""), 0, Some(320)))
            }
        };
        match people.iter_mut().find(|(c, _, _)| *c == contact_id) {
            Some(slot) => *slot = (contact_id, name, email),
            None => people.push((contact_id, name, email)),
        }
    }
    let person_of = |contact_id: &str| people.iter().find(|(c, _, _)| c == contact_id);
    let events = sql_rows(
        db,
        "SELECT * FROM ((SELECT contact_id, action, at, device, address, id FROM payments.document_events WHERE sub_account_id = $1 AND account_id = $2 AND document_id = $3 AND action NOT LIKE 'channel:%' ORDER BY at, id LIMIT 1000) UNION (SELECT contact_id, action, at, device, address, id FROM payments.document_events WHERE sub_account_id = $1 AND account_id = $2 AND document_id = $3 AND action NOT LIKE 'channel:%' ORDER BY at DESC, id DESC LIMIT 998)) e ORDER BY at, id",
        &with_place(place, vec![Param::from(get(doc, "id"))]),
    )
    .await?;
    let sig = get(doc, "sender_signature");
    let sig_name = sig.get("name").and_then(Value::as_str);
    let handle = match (sig_name, sig.get("email").and_then(Value::as_str)) {
        (Some(name), Some(email)) => name.to_lowercase() == email.split('@').next().unwrap_or("").to_lowercase(),
        _ => false,
    };
    let person_raw = match sig_name {
        Some(name) if !handle => name.to_owned(),
        _ if st(sig, "kind") == "typed" => st(sig, "value"),
        _ => String::new(),
    };
    let person = js::trim(&person_raw).to_owned();
    let sender_role = s(doc, "sender_role");
    let signed_for = match &sender_role {
        None => String::new(),
        Some(_) => {
            let name = business_name(db, place).await?;
            if name.is_empty() { "the business".to_owned() } else { name }
        }
    };
    let business_text = if signed_for.is_empty() {
        "The business".to_owned()
    } else if person.is_empty() {
        format!("Signed for {signed_for}")
    } else {
        format!("Signed for {signed_for} by {person}")
    };
    let business = js::slice(&business_text, 0, Some(200));
    let mut recipients_out: Vec<Value> = recipients
        .iter()
        .map(|r| {
            let found = person_of(&st(r, "contact_id"));
            let mut entry = Map::new();
            entry.insert("name".into(), json!(found.map_or("", |p| p.1.as_str())));
            entry.insert("email".into(), json!(found.map_or("", |p| p.2.as_str())));
            entry.insert("role".into(), get(r, "role").clone());
            if let Some(as_) = s(r, "field_role") {
                entry.insert("as".into(), json!(as_));
            }
            Value::Object(entry)
        })
        .collect();
    if let Some(sender_role) = &sender_role {
        let mut entry = Map::new();
        entry.insert("name".into(), json!(business));
        entry.insert("email".into(), sig.get("email").cloned().filter(|e| !e.is_null()).unwrap_or_else(|| json!("")));
        entry.insert("role".into(), json!("signer"));
        entry.insert("as".into(), json!(sender_role));
        if !person.is_empty() {
            entry.insert("person".into(), json!(js::slice(&person, 0, Some(200))));
        }
        entry.insert("business".into(), json!(js::slice(&signed_for, 0, Some(200))));
        recipients_out.push(Value::Object(entry));
    }
    let mut events_out: Vec<Value> = events
        .iter()
        .map(|e| {
            let who = match s(e, "contact_id") {
                None => {
                    if st(e, "action") == "countersigned" {
                        business.clone()
                    } else {
                        "The business".to_owned()
                    }
                }
                Some(contact_id) => person_of(&contact_id).map_or_else(String::new, |p| p.1.clone()),
            };
            let mut entry = Map::new();
            entry.insert("at".into(), iso(get(e, "at")));
            entry.insert("who".into(), json!(who));
            entry.insert("action".into(), get(e, "action").clone());
            if let Some(device) = s(e, "device") {
                entry.insert("device".into(), json!(device_for(&device)));
            }
            if !get(e, "address").is_null() {
                entry.insert("address".into(), get(e, "address").clone());
            }
            Value::Object(entry)
        })
        .collect();
    events_out.push(json!({ "at": iso_ms(completed_at), "who": "The business", "action": "completed" }));
    Ok(json!({
        "title": get(doc, "title"),
        "documentId": get(doc, "id"),
        "shownSha256": get(doc, "shown_sha256"),
        "completedAt": iso_ms(completed_at),
        "recipients": recipients_out,
        "events": events_out,
    }))
}

fn document_event(ctx: &Ctx, kind: &str, doc: &Value, who: Value, extra: Value) {
    let mut data = json!({ "documentId": get(doc, "id"), "templateId": get(doc, "template_id"), "title": get(doc, "title") });
    for part in [who, extra] {
        if let (Some(into), Value::Object(from)) = (data.as_object_mut(), part) {
            into.extend(from);
        }
    }
    record_event(ctx, &format!("payments.document.{kind}"), None, "document", &st(doc, "id"), data);
}

async fn finish(ctx: &Ctx, deps: &Deps, place: &Place, doc: &Value, recipients: &[Value]) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let doc_id = st(doc, "id");
    let first_signer = recipients.iter().find(|r| signs(r)).map(|r| st(r, "contact_id"));
    let lines = match get(doc, "shown_lines") {
        Value::Null => priced_for(ctx, deps, place, arr(doc, "items"), first_signer.as_deref()).await?,
        shown => Some(shown.clone()),
    };
    let mut data = print_data(lines.as_ref());
    data.insert("signatures".into(), Value::Object(signatures_of(&shown_body(db, place, doc).await?, recipients, Some(doc))));
    data.insert("fields".into(), Value::Object(fills_of(recipients, Some(doc))));
    data.insert("certificate".into(), certificate_of(db, place, doc, recipients, ctx.now()).await?);
    let shown_values = get(doc, "shown_values");
    let out = if shown_values.is_null() {
        let records = records_for(ctx, place, first_signer.as_deref(), s(doc, "record_id").as_deref()).await?;
        render(ctx, get(doc, "project_id"), get(doc, "project_version"), &records, Value::Object(data), None, Some(get(doc, "title"))).await?
    } else {
        render(ctx, get(doc, "project_id"), get(doc, "project_version"), &Map::new(), Value::Object(data), Some(shown_values), Some(get(doc, "title"))).await?
    };
    let bytes = bytes_of(&st(&out, "pdfBase64"));
    let mut completed = change_document(
        ctx,
        place,
        &doc_id,
        "status = 'completed', signed_pdf = $4, sha256 = $5, completed_at = $6",
        vec![Param::bytea(&bytes), Param::from(sha256(&bytes)), Param::from(iso_ms(ctx.now()))],
    )
    .await?;
    add_event(ctx, place, &doc_id, Ev { contact_id: None, action: "completed", seen: Some(sha256(&bytes)), ..Ev::default() }).await?;
    cancel_events(db, &reminder_key(&doc_id)).await?;
    document_event(ctx, "completed", doc, json!({ "contactIds": recipients.iter().map(|r| st(r, "contact_id")).collect::<Vec<_>>() }), json!({}));
    let links = page_links(deps, place).await?;
    let look = if recipients.iter().any(|r| !get(r, "token").is_null()) { Some(document_look(&business_name(db, place).await?)) } else { None };
    let title = st(doc, "title");
    let named: String = title.replace(['/', '\\'], "-").chars().take(100).collect();
    let signed = pdf_attached(format!("{} (signed).pdf", named.trim_end()), bytes);
    for r in recipients {
        let (Some(token), Some(look)) = (s(r, "token"), look.as_ref()) else { continue };
        let built = completed_message(look, &title, &links.document(&token), ctx.now());
        let contact_id = st(r, "contact_id");
        send_with_files(
            ctx,
            Message {
                contact_id: contact_id.clone(),
                channel: "email".into(),
                to: email_of(db, place, r).await?,
                subject: built.subject.clone(),
                body: built.sms.clone(),
                key: Some(format!("document-signed-{doc_id}-{contact_id}")),
                email: Some((built.text.clone(), built.html.clone())),
                action: built.action.clone(),
            },
            signed.as_slice(),
        )
        .await?;
    }
    if st(doc, "payment") == "invoice-after" && !arr(doc, "items").is_empty() && get(doc, "invoice_id").is_null() {
        let mut signers: Vec<&Value> = recipients.iter().filter(|r| signs(r)).collect();
        signers.sort_by_key(|r| ms_of(get(r, "signed_at")).unwrap_or(0));
        if let Some(last) = signers.last() {
            let last_contact = st(last, "contact_id");
            completed = with_invoice(ctx, deps, place, &completed, &last_contact, "draft").await?;
            let invoice = match s(&completed, "invoice_id") {
                None => None,
                Some(invoice_id) => invoice_row(db, place, &invoice_id, false).await?,
            };
            let contact = contact_info(db, place, Some(&last_contact)).await?;
            if let (Some(invoice), Some(contact)) = (invoice, contact) {
                let takes = sales_account(db, place).await?.map_or(Value::Null, |a| get(&a, "id").clone());
                send_invoice(ctx, place, &links, &json!({ "row": invoice, "name": contact.name, "email": contact.email, "phone": contact.phone, "takes": takes }), &["email"], None).await?;
            }
        }
    }
    Ok(())
}

async fn paid_for(db: &Db, place: &Place, doc: &Value) -> Result<bool, Error> {
    let Some(invoice_id) = s(doc, "invoice_id") else { return Ok(false) };
    let invoice = invoice_row(db, place, &invoice_id, false).await?;
    Ok(invoice.is_some_and(|i| st(&i, "state") != "void" && num(get(&i, "paid_micros")) >= num(get(&i, "total_micros"))))
}

async fn with_invoice(ctx: &Ctx, deps: &Deps, place: &Place, doc: &Value, contact_id: &str, state: &str) -> Result<Value, Error> {
    if !get(doc, "invoice_id").is_null() {
        return Ok(doc.clone());
    }
    let db = db_of(ctx)?;
    let settings = settings_of(db, place, false).await?;
    let account = sales_account(db, place).await?;
    let priced = match get(doc, "shown_lines") {
        Value::Null => {
            let buyer = contact_buyer(db, place, Some(contact_id)).await?;
            let account_id = account.as_ref().and_then(|a| s(a, "id"));
            let book = tax_book(db, place, TaxBookOptions { settings: Some(&settings), deps: Some(deps), payment_account_id: Some(account_id.as_deref()).flatten(), automatic: None }).await?;
            priced_json(&price_lines(db, place, arr(doc, "items"), &buyer, &book, "items", None, None).await?)
        }
        shown => shown.clone(),
    };
    let issued_on = today(ctx.now());
    let offered = methods_of(deps, account.as_ref()).await?;
    let methods: Vec<Value> = arr(get(&settings, "methods"), "invoices").iter().filter(|m| m.as_str().is_some_and(|m| offered.iter().any(|o| o == m))).cloned().collect();
    let invoice = insert_invoice(
        ctx,
        place,
        &json!({
            "contactId": contact_id,
            "priced": priced,
            "issuedOn": issued_on,
            "dueOn": issued_on,
            "allowPartial": false,
            "methods": methods,
            "account": account.unwrap_or(Value::Null),
            "kind": "invoice",
            "state": state,
        }),
    )
    .await?;
    change_document(ctx, place, &st(doc, "id"), "invoice_id = $4", vec![Param::from(get(&invoice, "id"))]).await
}

async fn pay_invoice(ctx: &Ctx, deps: &Deps, place: &Place, doc: &Value, card: &str) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let invoice = match s(doc, "invoice_id") {
        None => None,
        Some(invoice_id) => invoice_row(db, place, &invoice_id, true).await?,
    };
    let Some(invoice) = invoice else { return Ok(json!({ "paid": false, "reason": "This document has no invoice to pay.", "payment": null })) };
    match pay_invoice_row(ctx, deps, place, &invoice, &json!({ "method": "card", "card": card })).await {
        Ok(row) => {
            let payment = payment_out(&row);
            Ok(json!({ "paid": st(&payment, "status") == "succeeded", "reason": null, "payment": payment }))
        }
        Err(Error::Tool(error)) if error.code == ErrorCode::InvalidInput => Ok(json!({ "paid": false, "reason": error.message, "payment": null })),
        Err(error) => Err(error),
    }
}

async fn recipient_by_token(db: &Db, place: &Place, token: &str, lock: bool) -> Result<Option<Value>, Error> {
    let sql = format!("SELECT * FROM payments.document_recipients WHERE sub_account_id = $1 AND account_id = $2 AND token = $3{}", if lock { " FOR UPDATE" } else { "" });
    sql_one(db, &sql, &with_place(place, vec![Param::from(token)])).await
}

async fn by_token(ctx: &Ctx, place: &Place, token: &str) -> Result<(Value, Value), Error> {
    let db = db_of(ctx)?;
    let Some(seen_row) = recipient_by_token(db, place, token, false).await? else { return Err(not_found().into()) };
    let (r, doc) = lock_under(
        ctx,
        place,
        "document",
        &[st(&seen_row, "document_id")],
        || async {
            let held = recipient_by_token(db, place, token, true).await?;
            let doc = match &held {
                None => None,
                Some(h) => document_of(db, place, &st(h, "document_id"), true).await?,
            };
            Ok((held, doc))
        },
        &[],
        &[],
    )
    .await?;
    match (r, doc) {
        (Some(r), Some(doc)) => Ok((r, doc)),
        _ => Err(not_found().into()),
    }
}

fn closed(doc: &Value, now: i64) -> Option<String> {
    match status_of(doc, now).as_str() {
        "withdrawn" => Some(match s(doc, "withdraw_reason").filter(|r| !r.is_empty()) {
            Some(reason) => format!("This document was withdrawn, so nothing can be signed: {reason}"),
            None => "This document was withdrawn, so nothing can be signed.".into(),
        }),
        "declined" => Some("This document was declined, so nothing more can be signed.".into()),
        "expired" => {
            let expires = get(doc, "expires_on");
            Some(format!("This document expired on {}, so it can no longer be signed.", if expires.is_null() { String::new() } else { day(expires) }))
        }
        "draft" => Some("This document has not been sent yet.".into()),
        _ => None,
    }
}

async fn signing_fields(ctx: &Ctx, deps: &Deps, place: &Place, r: &Value, doc: &Value) -> Result<Option<(String, String)>, Error> {
    if st(doc, "payment") != "on-sign" || arr(doc, "items").is_empty() || st(r, "role") == "viewer" || st(doc, "status") == "completed" || closed(doc, ctx.now()).is_some() {
        return Ok(None);
    }
    let db = db_of(ctx)?;
    if paid_for(db, place, doc).await? {
        return Ok(None);
    }
    let invoice = match s(doc, "invoice_id") {
        None => None,
        Some(invoice_id) => invoice_row(db, place, &invoice_id, false).await?,
    };
    if invoice.as_ref().is_some_and(|i| st(i, "state") == "void") {
        return Ok(None);
    }
    let (account, methods): (Option<Value>, Vec<String>) = match &invoice {
        Some(invoice) => {
            let account = match s(invoice, "payment_account_id").filter(|a| !a.is_empty()) {
                Some(account_id) => account_of(db, &ctx.tenant, &account_id, false).await?,
                None => None,
            };
            (account, strings(invoice, "methods"))
        }
        None => {
            let account = sales_account(db, place).await?;
            let offered = methods_of(deps, account.as_ref()).await?;
            let settings = settings_of(db, place, false).await?;
            let methods = strings(get(&settings, "methods"), "invoices").into_iter().filter(|m| offered.contains(m)).collect();
            (account, methods)
        }
    };
    let Some(account) = account.filter(|a| can_take_payments(a) && methods.iter().any(|m| m == "card")) else { return Ok(None) };
    let customer = invoice.as_ref().and_then(|i| s(i, "contact_id")).unwrap_or_else(|| st(r, "contact_id"));
    let provider = provider_of(deps, &st(&account, "provider")).await?;
    let provider_account_id = st(&account, "provider_account_id");
    let setup = provider
        .start_card_setup(CardSetupRequest { provider_account_id: provider_account_id.clone(), customer: customer.clone(), idempotency_key: format!("document-page:{}:{customer}", st(doc, "id")) })
        .await
        .map_err(provider_error)?;
    Ok(Some((provider.card_fields_or_refusal(CardFieldsRequest { provider_account_id, setup_id: setup.setup_id }).map_err(provider_error)?.url, provider_name(provider.as_ref()))))
}

async fn signer_page_of(ctx: &Ctx, deps: &Deps, place: &Place, r: &Value, doc: &Value) -> Result<Map<String, Value>, Error> {
    let db = db_of(ctx)?;
    let doc_id = st(doc, "id");
    let recipients = recipients_of(db, place, &doc_id).await?;
    let me = recipients.iter().find(|x| st(x, "id") == st(r, "id")).unwrap_or(r).clone();
    let pdf = db.query("SELECT shown_pdf, signed_pdf FROM payments.documents WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &with_place(place, vec![Param::from(doc_id.as_str())])).await?;
    let completed = st(doc, "status") == "completed";
    let bytes: Option<Vec<u8>> = match pdf.first() {
        None => None,
        Some(row) => row.get(if completed { "signed_pdf" } else { "shown_pdf" })?,
    };
    let invoice = match s(doc, "invoice_id") {
        None => None,
        Some(invoice_id) => invoice_row(db, place, &invoice_id, false).await?,
    };
    let body = shown_body(db, place, doc).await?;
    let content = shown_content(&body, get(doc, "shown_values"))?;
    let document = document_out(ctx, deps, place, doc, false, false).await?;
    let me_id = st(&me, "id");
    let your_turn = in_turn(&recipients).iter().any(|x| st(x, "id") == me_id) && st(&me, "status") != "signed";
    let name = match s(&me, "shown_name") {
        Some(name) => name,
        None => contact_info(db, place, Some(&st(&me, "contact_id"))).await?.map(|c| c.name).unwrap_or_default(),
    };
    let content = match content {
        None => Value::Null,
        Some(content) => inline_images(deps, &content).await?,
    };
    let shown_lines = get(doc, "shown_lines");
    let pay_url = match &invoice {
        None => Value::Null,
        Some(invoice) => json!(page_links(deps, place).await?.invoice(&st(invoice, "pay_token"))),
    };
    let mut out = Map::new();
    out.insert("document".into(), document);
    out.insert(
        "you".into(),
        json!({
            "contactId": get(&me, "contact_id"),
            "role": get(&me, "role"),
            "status": get(&me, "status"),
            "yourTurn": your_turn,
            "as": get(&me, "field_role"),
            "name": js::slice(&name, 0, Some(200)),
        }),
    );
    out.insert("closed".into(), json!(closed(doc, ctx.now())));
    out.insert("content".into(), content);
    out.insert("signingFields".into(), fillables_json(fillables_in(&body)));
    out.insert("priced".into(), if shown_lines.is_null() { Value::Null } else { priced_out(shown_lines) });
    out.insert("filled".into(), Value::Object(fills_of(&recipients, Some(doc))));
    out.insert("pdfBase64".into(), json!(bytes.as_deref().map(base64_of)));
    out.insert("pdfSha256".into(), if completed { get(doc, "sha256").clone() } else { get(doc, "shown_sha256").clone() });
    out.insert("payUrl".into(), pay_url);
    Ok(out)
}

async fn result_of(ctx: &Ctx, deps: &Deps, place: &Place, r: &Value, doc: &Value, payment: Value) -> Result<Value, Error> {
    let mut page = signer_page_of(ctx, deps, place, r, doc).await?;
    let mut out = match page.remove("document") {
        Some(Value::Object(document)) => document,
        _ => Map::new(),
    };
    out.insert("you".into(), page.remove("you").unwrap_or(Value::Null));
    out.insert("payUrl".into(), page.remove("payUrl").unwrap_or(Value::Null));
    out.insert("payment".into(), payment);
    Ok(Value::Object(out))
}

async fn fresh_recipient(db: &Db, place: &Place, recipient_id: &str) -> Result<Option<Value>, Error> {
    sql_one(db, "SELECT * FROM payments.document_recipients WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &with_place(place, vec![Param::from(recipient_id)])).await
}

async fn template_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    if st(&input, "payment") != "none" && arr(&input, "items").is_empty() {
        return Err(invalid("items", "A template that takes payment needs at least one item to sell.").into());
    }
    let items = check_items(&ctx, &place, arr(&input, "items")).await?;
    let body = get(&input, "body");
    let project = builder(&ctx, BUILDER_CREATE, json!({ "name": get(&input, "title"), "kind": "print", "pages": [{ "path": "index", "document": body }] }), "body").await?;
    refuse_unknown(&render(&ctx, get(&project, "id"), get(&project, "version"), &Map::new(), json!({}), None, None).await?)?;
    let template_id = madops_base::ids::new_id();
    db.query(
        "INSERT INTO payments.document_templates (sub_account_id, account_id, id, title, project_id, project_version, template_version, body, fields, items, payment, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, 1, $7, $8, $9, $10, clock_timestamp())",
        &with_place(
            &place,
            vec![
                Param::from(template_id.as_str()),
                Param::from(get(&input, "title")),
                Param::from(get(&project, "id")),
                Param::from(get(&project, "version")),
                Param::from(stringify(body)),
                Param::array(&fields_in(body)),
                Param::from(stringify(&Value::Array(items))),
                Param::from(get(&input, "payment")),
            ],
        ),
    )
    .await?;
    log_row(&ctx, "document-template", &RowPlace::from(&place), &template_id, None).await?;
    let row = template_of(db, &place, &template_id, false).await?.ok_or_else(not_found)?;
    add_version(&ctx, &place, &row).await?;
    Ok(template_out(&row))
}

async fn template_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let row = template_of(db, &place, &st(&input, "id"), true).await?.ok_or_else(not_found)?;
    let row_id = st(&row, "id");
    let title = s(&input, "title").unwrap_or_else(|| st(&row, "title"));
    let given = input.get("items").cloned().unwrap_or_else(|| get(&row, "items").clone());
    let payment = s(&input, "payment").unwrap_or_else(|| st(&row, "payment"));
    let body_changed = input.get("body").is_some_and(|b| !same_value(b, get(&row, "body")));
    let title_changed = title != st(&row, "title");
    if !title_changed && !body_changed && same_value(&given, get(&row, "items")) && payment == st(&row, "payment") {
        return Ok(kept(&ctx, template_out(&row)));
    }
    let given_items = given.as_array().cloned().unwrap_or_default();
    if payment != "none" && given_items.is_empty() {
        return Err(invalid("items", "A template that takes payment needs at least one item to sell.").into());
    }
    let items = check_items(&ctx, &place, &given_items).await?;
    let mut project_version = get(&row, "project_version").clone();
    if body_changed || title_changed {
        let mut asked = Map::new();
        asked.insert("id".into(), get(&row, "project_id").clone());
        if not_by_a_person(&ctx) {
            asked.insert("expectedVersion".into(), get(&row, "project_version").clone());
        }
        if title_changed {
            asked.insert("name".into(), json!(title));
        }
        if body_changed {
            asked.insert("pages".into(), json!([{ "path": "index", "document": get(&input, "body") }]));
        }
        let project = builder(&ctx, BUILDER_UPDATE, Value::Object(asked), "body").await?;
        project_version = get(&project, "version").clone();
        if body_changed {
            refuse_unknown(&render(&ctx, get(&row, "project_id"), &project_version, &Map::new(), json!({}), None, None).await?)?;
        }
    }
    let body = if body_changed { get(&input, "body").clone() } else { get(&row, "body").clone() };
    let version = next_version(db, &place, &row_id).await?;
    let row_place = RowPlace::from(&place);
    let before = snap(db, "document-template", &row_place, &row_id, false).await?;
    db.query(
        "UPDATE payments.document_templates SET title = $4, body = $5, fields = $6, items = $7, payment = $8, project_version = $9, template_version = $10, version = version + 1
          WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &with_place(
            &place,
            vec![
                Param::from(row_id.as_str()),
                Param::from(title.as_str()),
                Param::from(stringify(&body)),
                Param::array(&fields_in(&body)),
                Param::from(stringify(&Value::Array(items))),
                Param::from(payment.as_str()),
                Param::from(&project_version),
                Param::from(version),
            ],
        ),
    )
    .await?;
    log_row(&ctx, "document-template", &row_place, &row_id, before.as_ref()).await?;
    let after = template_of(db, &place, &row_id, false).await?.ok_or_else(not_found)?;
    add_version(&ctx, &place, &after).await?;
    Ok(template_out(&after))
}

async fn template_get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let row = template_of(db_of(&ctx)?, &place, &st(&input, "id"), false).await?.ok_or_else(not_found)?;
    Ok(template_out(&row))
}

async fn template_versions(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let row = template_of(db, &place, &st(&input, "templateId"), false).await?.ok_or_else(not_found)?;
    let history = sql_rows(
        db,
        "SELECT * FROM payments.document_template_versions WHERE sub_account_id = $1 AND account_id = $2 AND template_id = $3 ORDER BY template_version DESC",
        &with_place(&place, vec![Param::from(get(&row, "id"))]),
    )
    .await?;
    Ok(json!({
        "versions": history
            .iter()
            .map(|v| json!({
                "version": get(v, "template_version"),
                "title": get(v, "title"),
                "projectVersion": get(v, "project_version"),
                "payment": get(v, "payment"),
                "savedAt": iso_or_empty(get(v, "saved_at")),
                "savedBy": { "kind": get(v, "saved_by_kind"), "id": get(v, "saved_by_id") },
            }))
            .collect::<Vec<_>>(),
    }))
}

async fn template_delete(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let row = template_of(db, &place, &st(&input, "id"), true).await?.ok_or_else(not_found)?;
    let row_id = st(&row, "id");
    let row_place = RowPlace::from(&place);
    let before = snap(db, "document-template", &row_place, &row_id, false).await?;
    db.query(
        "UPDATE payments.document_templates SET deleted_at = clock_timestamp(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &with_place(&place, vec![Param::from(row_id.as_str())]),
    )
    .await?;
    log_row(&ctx, "document-template", &row_place, &row_id, before.as_ref()).await?;
    Ok(json!({ "id": row_id, "deleted": true }))
}

async fn template_duplicate(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let row = template_of(db_of(&ctx)?, &place, &st(&input, "id"), false).await?.ok_or_else(not_found)?;
    let title = s(&input, "title").unwrap_or_else(|| js::slice(&format!("Copy of {}", st(&row, "title")), 0, Some(255)));
    let made = ctx
        .tools()
        .call("payments.documents.templates.create", json!({ "title": title, "body": get(&row, "body"), "items": get(&row, "items"), "payment": get(&row, "payment") }))
        .await?;
    call_error(made)
}

async fn template_list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let list = sql_rows(
        db_of(&ctx)?,
        "SELECT * FROM payments.document_templates WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL ORDER BY created_at DESC, id DESC",
        &place_params(&place),
    )
    .await?;
    let query = s(&input, "query");
    let category = s(&input, "category");
    let source = s(&input, "source");
    let matches = |card: &TemplateCard| card_matches(card, query.as_deref(), category.as_deref(), source.as_deref());
    let saved: Vec<Value> = list.into_iter().filter(|row| matches(&saved_card(row))).collect();
    let starters: Vec<DocumentStarter> = document_starters().into_iter().filter(|s| matches(&starter_card(s))).collect();
    let mut cards: Vec<Value> = saved.iter().map(|row| card_json(saved_card(row))).collect();
    cards.extend(starters.iter().map(|s| card_json(starter_card(s))));
    Ok(json!({
        "templates": saved.iter().map(template_out).collect::<Vec<_>>(),
        "starters": starters.iter().map(|s| json!({ "id": s.id, "title": s.title, "description": s.description, "body": s.body })).collect::<Vec<_>>(),
        "cards": cards,
        "nextCursor": null,
    }))
}

async fn template_preview(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let row = template_of(db, &place, &st(&input, "id"), false).await?.ok_or_else(not_found)?;
    let mut project_version = get(&row, "project_version").clone();
    if let Some(version) = input.get("version").and_then(Value::as_i64)
        && Some(version) != get(&row, "template_version").as_i64()
    {
        let found = sql_one(
            db,
            "SELECT project_version FROM payments.document_template_versions WHERE sub_account_id = $1 AND account_id = $2 AND template_id = $3 AND template_version = $4",
            &with_place(&place, vec![Param::from(get(&row, "id")), Param::from(version)]),
        )
        .await?;
        let Some(found) = found else { return Err(invalid("version", format!("This template has no version {version}.")).into()) };
        project_version = get(&found, "project_version").clone();
    }
    let contact_id = s(&input, "contactId");
    if let Some(contact_id) = &contact_id {
        visible_contact_or_missing(&ctx, &place, contact_id, "contact", false).await?;
    }
    let records = records_for(&ctx, &place, contact_id.as_deref(), s(&input, "recordId").as_deref()).await?;
    let priced = priced_for(&ctx, &deps, &place, arr(&row, "items"), contact_id.as_deref()).await?;
    let out = render(&ctx, get(&row, "project_id"), &project_version, &records, Value::Object(print_data(priced.as_ref())), None, Some(get(&row, "title"))).await?;
    Ok(json!({ "pdfBase64": get(&out, "pdfBase64"), "pages": get(&out, "pages"), "fields": get(&out, "fields") }))
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let template = template_of(db, &place, &st(&input, "templateId"), false).await?.ok_or_else(not_found)?;
    let recipients: Vec<Value> = match input.get("recipients").and_then(Value::as_array) {
        Some(list) => list.clone(),
        None => match s(&input, "contactId") {
            None => Vec::new(),
            Some(contact_id) => vec![json!({ "contactId": contact_id, "role": "signer" })],
        },
    };
    if recipients.is_empty() {
        return Err(invalid("recipients", "Name the recipients, or the one Contact who signs (contactId).").into());
    }
    let record_id = s(&input, "recordId");
    let named: Vec<Option<String>> = recipients.iter().map(|r| s(r, "contactId")).chain(std::iter::once(record_id.clone())).collect();
    take_referenced(&ctx, &place, &named, &[]).await?;
    let mut seen_contacts: HashSet<String> = HashSet::new();
    let mut emails: Vec<Option<String>> = Vec::new();
    for (i, r) in recipients.iter().enumerate() {
        let contact_id = st(r, "contactId");
        if seen_contacts.contains(&contact_id) {
            return Err(invalid(format!("recipients.{i}.contactId"), "This Contact is a recipient already.").into());
        }
        seen_contacts.insert(contact_id.clone());
        visible_contact_or_missing(&ctx, &place, &contact_id, "contact", false).await?;
        emails.push(match s(r, "email") {
            Some(asked) => Some(chosen_address(&ctx, &place, &contact_id, "email", &asked, &format!("recipients.{i}.email")).await?),
            None => None,
        });
    }
    if !recipients.iter().any(|r| st(r, "role") != "viewer") {
        return Err(invalid("recipients", "A document needs at least one signer or approver.").into());
    }
    let roles = roles_of(get(&template, "body"));
    let business_role = s(&input, "businessRole");
    if let Some(business_role) = &business_role {
        if !roles.contains(business_role) {
            let listed = if roles.is_empty() { "none".to_owned() } else { roles.join(", ") };
            return Err(invalid("businessRole", format!("This template has no role \"{business_role}\". Its roles are: {listed}.")).into());
        }
        if recipients.iter().any(|r| s(r, "as").as_deref() == Some(business_role.as_str())) {
            return Err(invalid("businessRole", format!("A recipient fills \"{business_role}\" already; the business fills another role.")).into());
        }
    }
    let open_roles: Vec<String> = roles.into_iter().filter(|r| Some(r) != business_role.as_ref()).collect();
    let field_roles = assign_roles(&open_roles, &recipients)?;
    if let Some(expires_on) = s(&input, "expiresOn")
        && expires_on < today(ctx.now())
    {
        return Err(invalid("expiresOn", "The last day to sign is already past.").into());
    }
    let mut signing: Vec<(usize, &Value)> = recipients.iter().enumerate().filter(|(_, r)| st(r, "role") != "viewer").collect();
    signing.sort_by_key(|(i, r)| (get(r, "order").as_i64().unwrap_or(-1), *i));
    let first_signer = signing.first().map(|(_, r)| st(r, "contactId"));
    let records = records_for(&ctx, &place, first_signer.as_deref(), record_id.as_deref()).await?;
    let document_id = madops_base::ids::new_id();
    let priced = priced_for(&ctx, &deps, &place, arr(&template, "items"), first_signer.as_deref()).await?;
    let shown = render(&ctx, get(&template, "project_id"), get(&template, "project_version"), &records, Value::Object(print_data(priced.as_ref())), None, Some(get(&template, "title"))).await?;
    let bytes = bytes_of(&st(&shown, "pdfBase64"));
    let record_kind = if record_id.is_none() { None } else { records.keys().find(|k| *k != "contact").cloned() };
    db.query(
        "INSERT INTO payments.documents (sub_account_id, account_id, id, template_id, template_version, project_id, project_version, title, record_kind, record_id, status, expires_on, items, payment,
                                         shown_pdf, shown_sha256, shown_lines, shown_values, remind_every_days, sender_role, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 'draft', $11, $12, $13, $14, $15, $16, $17, $18, $19, clock_timestamp())",
        &with_place(
            &place,
            vec![
                Param::from(document_id.as_str()),
                Param::from(get(&template, "id")),
                Param::from(get(&template, "template_version")),
                Param::from(get(&template, "project_id")),
                Param::from(get(&template, "project_version")),
                Param::from(get(&template, "title")),
                opt(record_kind),
                opt(record_id.clone()),
                opt(s(&input, "expiresOn")),
                Param::from(stringify(get(&template, "items"))),
                Param::from(get(&template, "payment")),
                Param::bytea(&bytes),
                Param::from(sha256(&bytes)),
                opt(priced.as_ref().map(stringify)),
                Param::from(stringify(get(&shown, "values"))),
                opt(get(&input, "remindEveryDays").as_i64()),
                opt(business_role.clone()),
            ],
        ),
    )
    .await?;
    log_row(&ctx, "document", &RowPlace::from(&place), &document_id, None).await?;
    for (r, email) in recipients.iter().zip(&emails) {
        let rid = madops_base::ids::new_id();
        let contact_id = st(r, "contactId");
        let who = contact_info(db, &place, Some(&contact_id)).await?;
        let shown_email = email.as_deref().or_else(|| who.as_ref().and_then(|w| w.email.as_deref())).unwrap_or("");
        db.query(
            "INSERT INTO payments.document_recipients (sub_account_id, account_id, id, document_id, contact_id, role, sign_order, status, field_role, shown_name, shown_email)
           VALUES ($1, $2, $3, $4, $5, $6, $7, 'waiting', $8, $9, $10)",
            &with_place(
                &place,
                vec![
                    Param::from(rid.as_str()),
                    Param::from(document_id.as_str()),
                    Param::from(contact_id.as_str()),
                    Param::from(get(r, "role")),
                    opt(get(r, "order").as_i64()),
                    opt(field_roles.iter().find(|(c, _)| *c == contact_id).map(|(_, role)| role.clone())),
                    Param::from(js::slice(who.as_ref().map_or("", |w| w.name.as_str()), 0, Some(200))),
                    Param::from(js::slice(shown_email, 0, Some(320))),
                ],
            ),
        )
        .await?;
        log_row(&ctx, "document-recipient", &RowPlace::from(&place), &rid, None).await?;
    }
    add_event(&ctx, &place, &document_id, Ev { contact_id: None, action: "created", ..Ev::default() }).await?;
    let row = document_of(db, &place, &document_id, false).await?.ok_or_else(not_found)?;
    let links = links_for(&ctx, &place).await?;
    document_out(&ctx, &deps, &place, &row, links, false).await
}

async fn sent_count(db: &Db, place: &Place, document_id: &str) -> Result<i64, Error> {
    let found = sql_one(
        db,
        "SELECT count(*)::int AS n FROM payments.document_events WHERE sub_account_id = $1 AND account_id = $2 AND document_id = $3 AND action = 'sent'",
        &with_place(place, vec![Param::from(document_id)]),
    )
    .await?;
    Ok(found.map_or(0, |f| n(&f, "n")))
}

async fn has_event(db: &Db, place: &Place, document_id: &str, action: &str) -> Result<bool, Error> {
    Ok(sql_one(
        db,
        "SELECT 1 FROM payments.document_events WHERE sub_account_id = $1 AND account_id = $2 AND document_id = $3 AND action = $4",
        &with_place(place, vec![Param::from(document_id), Param::from(action)]),
    )
    .await?
    .is_some())
}

async fn send(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let asked = strings(&input, "channels");
    let channels: Vec<String> = unique(asked.iter().cloned()).into_iter().filter(|c| c != "link").collect();
    let document_ids = strings(&input, "ids");
    let named: Vec<Option<String>> = records_named(db, &place, "document", &document_ids).await?.into_iter().map(Some).collect();
    take_referenced(&ctx, &place, &named, &[]).await?;
    let mut docs: Vec<Value> = Vec::new();
    for (i, document_id) in document_ids.iter().enumerate() {
        let row = visible_document(&ctx, &place, document_id, true).await?;
        let status = status_of(&row, ctx.now());
        if matches!(status.as_str(), "withdrawn" | "declined" | "completed" | "expired") {
            return Err(invalid(format!("ids.{i}"), format!("This document is {status}, so it cannot be sent.")).into());
        }
        docs.push(row);
    }
    if docs.iter().any(|d| !arr(d, "items").is_empty()) && !may_create(&ctx, &place).await? {
        return Err(ToolError::new(ErrorCode::Forbidden, "Sending a document that sells items makes an invoice, which your Role may not create in Payments.").into());
    }
    if docs.iter().any(|d| st(d, "payment") == "on-sign") {
        payable_on(sales_account(db, &place).await?, "ids", None)?;
    }
    let mut count: u64 = 0;
    for doc in &docs {
        for r in recipients_of(db, &place, &st(doc, "id")).await? {
            count += 1;
            let contact = visible_contact_or_missing(&ctx, &place, &st(&r, "contact_id"), "contact", false).await?;
            for channel in &channels {
                if channel == "sms" && s(&contact, "phone").filter(|p| !p.is_empty()).is_none() {
                    return Err(invalid("channels", format!("{} has no phone, so the document cannot go by SMS.", name_of(&contact))).into());
                }
                if channel == "email" && s(&contact, "email").filter(|e| !e.is_empty()).is_none() {
                    return Err(invalid("channels", format!("{} has no email, so the document cannot go by email.", name_of(&contact))).into());
                }
            }
        }
    }
    let mut picks: Vec<(String, String)> = Vec::new();
    for (i, pick) in arr(&input, "to").iter().enumerate() {
        let contact_id = st(pick, "contactId");
        if picks.iter().any(|(c, _)| *c == contact_id) {
            return Err(invalid(format!("to.{i}.contactId"), "This Contact is named twice.").into());
        }
        let mut to_sign = false;
        for doc in &docs {
            to_sign = to_sign || recipients_of(db, &place, &st(doc, "id")).await?.iter().any(|r| st(r, "contact_id") == contact_id && !matches!(st(r, "status").as_str(), "signed" | "declined"));
        }
        if !to_sign {
            return Err(invalid(format!("to.{i}.contactId"), "This Contact is not a recipient of these documents who has yet to sign.").into());
        }
        picks.push((contact_id.clone(), chosen_address(&ctx, &place, &contact_id, "email", &st(pick, "email"), &format!("to.{i}.email")).await?));
    }
    if count > BULK_SEND && not_by_a_person(&ctx) && !ctx.approved {
        return Err(Error::NeedsPerson(NeedsPerson {
            kind: SensitiveKind::BulkSend,
            message: format!("This sends documents to {count} recipients, so a person must approve it."),
            count: Some(count),
            cost: None,
            later: false,
        }));
    }
    let message = s(&input, "message");
    let mut out: Vec<Value> = Vec::new();
    let mut wrote = false;
    for doc in &docs {
        let doc_id = st(doc, "id");
        for channel in &channels {
            let action = format!("channel:{channel}");
            if !has_event(db, &place, &doc_id, &action).await? {
                add_event(&ctx, &place, &doc_id, Ev { contact_id: None, action: &action, ..Ev::default() }).await?;
                wrote = true;
            }
        }
        let mut row = doc.clone();
        if st(&row, "status") == "draft" {
            row = change_document(&ctx, &place, &doc_id, "status = 'sent'", vec![]).await?;
            wrote = true;
        }
        for r in recipients_of(db, &place, &doc_id).await? {
            let Some((_, email)) = picks.iter().find(|(c, _)| *c == st(&r, "contact_id")) else { continue };
            if matches!(st(&r, "status").as_str(), "signed" | "declined") || s(&r, "shown_email").is_some_and(|e| e == *email) {
                continue;
            }
            change_recipient(&ctx, &place, &st(&r, "id"), "shown_email = $4", vec![Param::from(email.as_str())]).await?;
            wrote = true;
        }
        let recipients = recipients_of(db, &place, &doc_id).await?;
        let turn = in_turn(&recipients);
        let mut refused: Vec<String> = Vec::new();
        let before = sent_count(db, &place, &doc_id).await?;
        for r in &turn {
            wrote = send_link(&ctx, &deps, &place, &row, r, &channels, How { kind: "request", message: message.as_deref(), reminder: None }, Some(&mut refused)).await? || wrote;
        }
        let after = sent_count(db, &place, &doc_id).await?;
        if !channels.is_empty() && !refused.is_empty() && after == before {
            return Err(invalid("channels", format!("Nothing was sent: {} You can still share the links by hand.", refused.first().cloned().unwrap_or_default())).into());
        }
        if channels.is_empty() && asked.iter().any(|c| c == "link") && !has_event(db, &place, &doc_id, "link").await? {
            add_event(&ctx, &place, &doc_id, Ev { contact_id: None, action: "link", ..Ev::default() }).await?;
            wrote = true;
        }
        if !get(&row, "remind_every_days").is_null() && st(doc, "status") == "draft" {
            keep_reminder(&ctx, &place, &row).await?;
        }
        let turn_ids: Vec<String> = turn.iter().map(|t| st(t, "id")).collect();
        for r in &recipients {
            if !turn_ids.contains(&st(r, "id")) && st(r, "status") == "waiting" {
                wrote = give_link(&ctx, &place, r).await? || wrote;
            }
        }
        out.push(document_out(&ctx, &deps, &place, &row, true, false).await?);
    }
    let result = json!({ "documents": out });
    Ok(if wrote { result } else { kept(&ctx, result) })
}

async fn withdraw(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let row = visible_document(&ctx, &place, &st(&input, "id"), true).await?;
    let status = st(&row, "status");
    if status == "withdrawn" {
        return Ok(kept(&ctx, document_out(&ctx, &deps, &place, &row, true, false).await?));
    }
    if status == "completed" || status == "declined" {
        return Err(invalid("id", format!("This document is {status}, so it can no longer be withdrawn.")).into());
    }
    let invoice = match s(&row, "invoice_id") {
        None => None,
        Some(invoice_id) => invoice_row(db, &place, &invoice_id, false).await?,
    };
    if invoice.is_some_and(|i| num(get(&i, "paid_micros")) + num(get(&i, "processing_micros")) > 0) {
        return Err(invalid("id", "A payment was taken for this document, so it cannot be withdrawn: refund the payment first.").into());
    }
    let reason = s(&input, "reason").filter(|r| !r.is_empty());
    let doc_id = st(&row, "id");
    let changed = change_document(&ctx, &place, &doc_id, "status = 'withdrawn', withdraw_reason = $4", vec![opt(reason.clone())]).await?;
    add_event(&ctx, &place, &doc_id, Ev { contact_id: None, action: "withdrawn", ..Ev::default() }).await?;
    cancel_events(db, &reminder_key(&doc_id)).await?;
    if input.get("notify") == Some(&Value::Bool(true)) && status != "draft" {
        let told: Vec<Value> = recipients_of(db, &place, &doc_id).await?.into_iter().filter(|r| !get(r, "token").is_null() && st(r, "status") != "waiting").collect();
        let look = if told.is_empty() { None } else { Some(document_look(&business_name(db, &place).await?)) };
        let title = st(&row, "title");
        for r in &told {
            let Some(look) = &look else { break };
            let built = withdrawn_message(look, &title, reason.as_deref());
            let contact_id = st(r, "contact_id");
            send_to_contact(
                &ctx,
                Message {
                    contact_id: contact_id.clone(),
                    channel: "email".into(),
                    to: email_of(db, &place, r).await?,
                    subject: built.subject.clone(),
                    body: built.sms.clone(),
                    key: Some(format!("document-withdrawn-{doc_id}-{contact_id}")),
                    email: Some((built.text.clone(), built.html.clone())),
                    action: built.action.clone(),
                },
            )
            .await?;
        }
    }
    document_out(&ctx, &deps, &place, &changed, true, false).await
}

async fn remind(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let row = visible_document(&ctx, &place, &st(&input, "id"), true).await?;
    let status = status_of(&row, ctx.now());
    if status != "sent" {
        return Err(invalid(
            "id",
            if status == "awaiting-payment" { "Everyone signed this document; it waits only for payment.".to_owned() } else { format!("This document is {status}, so there is no one to remind.") },
        )
        .into());
    }
    let reminded = remind_due(&ctx, &deps, &place, &row).await?;
    let out = json!({ "document": document_out(&ctx, &deps, &place, &row, true, false).await?, "reminded": reminded });
    Ok(if reminded == 0 { kept(&ctx, out) } else { out })
}

async fn reminders_run(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let document_id = get(get(&input, "data"), "documentId").as_str().map(str::to_owned);
    let place_ref = &place;
    let (due, row) = due_under(&ctx, &place, &st(&input, "eventId"), "document", document_id.as_deref(), move |did: String| async move { document_of(db, place_ref, &did, true).await }).await?;
    let Some(row) = row.filter(|r| due && status_of(r, ctx.now()) == "sent") else { return Ok(kept(&ctx, json!({ "reminded": 0 }))) };
    let reminded = remind_due(&ctx, &deps, &place, &row).await?;
    keep_reminder(&ctx, &place, &row).await?;
    let out = json!({ "reminded": reminded });
    Ok(if reminded == 0 { kept(&ctx, out) } else { out })
}

async fn countersign(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let row = visible_document(&ctx, &place, &st(&input, "id"), true).await?;
    let Some(sender_role) = s(&row, "sender_role") else { return Err(invalid("id", "This document has no role for the business to sign.").into()) };
    if !get(&row, "sender_signed_at").is_null() {
        return Ok(kept(&ctx, document_out(&ctx, &deps, &place, &row, true, false).await?));
    }
    let status = st(&row, "status");
    if let Some(why) = closed(&row, ctx.now())
        && status != "draft"
    {
        return Err(invalid("id", why).into());
    }
    if status == "completed" {
        return Err(invalid("id", "This document is completed already.").into());
    }
    let signature = get(&input, "signature");
    let value = st(signature, "value");
    if st(signature, "kind") == "drawn" && !png(&value) {
        return Err(invalid("signature.value", "A drawn signature is a PNG image (a data:image/png;base64 URL).").into());
    }
    let now = iso_ms(ctx.now());
    let mine: Vec<Fillable> = fillables_in(&shown_body(db, &place, &row).await?).into_iter().filter(|f| f.role == sender_role).collect();
    let fills = fills_for(&mine, &input, &now)?;
    let session = ctx.tools().call("session.get", json!({})).await?;
    let user = match session {
        CallResult::Ok { data, .. } => data.get("user").cloned().unwrap_or(Value::Null),
        CallResult::Err(_) => Value::Null,
    };
    let mut signed = Map::new();
    signed.insert("kind".into(), get(signature, "kind").clone());
    signed.insert("value".into(), json!(js::trim(&value)));
    if let Some(name) = user.get("name").and_then(Value::as_str).filter(|n| !n.is_empty()) {
        signed.insert("name".into(), json!(js::slice(name, 0, Some(200))));
    }
    if let Some(email) = user.get("email").and_then(Value::as_str).filter(|e| !e.is_empty()) {
        signed.insert("email".into(), json!(js::slice(email, 0, Some(320))));
    }
    let doc_id = st(&row, "id");
    let mut changed = change_document(
        &ctx,
        &place,
        &doc_id,
        "sender_fills = $4, sender_signature = $5, sender_signed_by = $6, sender_signed_at = $7",
        vec![opt(fills.map(|f| stringify(&Value::Object(f)))), Param::from(stringify(&Value::Object(signed))), Param::from(ctx.tenant.principal.id.as_str()), Param::from(now.as_str())],
    )
    .await?;
    add_event(&ctx, &place, &doc_id, Ev { contact_id: None, action: "countersigned", device: device_of(&ctx), address: address_of(&ctx), ..Ev::default() }).await?;
    let recipients = recipients_of(db, &place, &doc_id).await?;
    let changed_status = st(&changed, "status");
    if (changed_status == "sent" || changed_status == "awaiting-payment") && all_signed(&recipients) && !(st(&changed, "payment") == "on-sign" && !paid_for(db, &place, &changed).await?) {
        finish(&ctx, &deps, &place, &changed, &recipients).await?;
        if let Some(fresh) = document_of(db, &place, &doc_id, false).await? {
            changed = fresh;
        }
    }
    document_out(&ctx, &deps, &place, &changed, true, false).await
}

async fn clone(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let row = visible_document(&ctx, &place, &st(&input, "id"), false).await?;
    let recipients = recipients_of(db_of(&ctx)?, &place, &st(&row, "id")).await?;
    let mut asked = Map::new();
    asked.insert("templateId".into(), get(&row, "template_id").clone());
    if !get(&row, "record_id").is_null() {
        asked.insert("recordId".into(), get(&row, "record_id").clone());
    }
    asked.insert(
        "recipients".into(),
        Value::Array(
            recipients
                .iter()
                .map(|r| {
                    let mut one = Map::new();
                    one.insert("contactId".into(), get(r, "contact_id").clone());
                    one.insert("role".into(), get(r, "role").clone());
                    if !get(r, "sign_order").is_null() {
                        one.insert("order".into(), get(r, "sign_order").clone());
                    }
                    if !get(r, "field_role").is_null() {
                        one.insert("as".into(), get(r, "field_role").clone());
                    }
                    Value::Object(one)
                })
                .collect(),
        ),
    );
    if !get(&row, "remind_every_days").is_null() {
        asked.insert("remindEveryDays".into(), get(&row, "remind_every_days").clone());
    }
    if !get(&row, "sender_role").is_null() {
        asked.insert("businessRole".into(), get(&row, "sender_role").clone());
    }
    let made = call_error(ctx.tools().call("payments.documents.create", Value::Object(asked)).await?)?;
    let db = db_of(&ctx)?;
    let made_id = st(&made, "id");
    let mut changed = false;
    for r in recipients_of(db, &place, &made_id).await? {
        let Some(source) = recipients.iter().find(|x| st(x, "contact_id") == st(&r, "contact_id")) else { continue };
        let Some(email) = email_of(db, &place, source).await? else { continue };
        change_recipient(&ctx, &place, &st(&r, "id"), "shown_email = $4", vec![Param::from(email)]).await?;
        changed = true;
    }
    if !changed {
        return Ok(made);
    }
    let deps = deps(&ctx)?;
    let row = document_of(db, &place, &made_id, false).await?.ok_or_else(not_found)?;
    document_out(&ctx, &deps, &place, &row, links_for(&ctx, &place).await?, false).await
}

async fn get_document(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let row = visible_document(&ctx, &place, &st(&input, "id"), false).await?;
    let links = links_for(&ctx, &place).await?;
    document_out(&ctx, &deps, &place, &row, links, links).await
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    check_range(s(&input, "from").as_deref(), s(&input, "to").as_deref())?;
    let words = s(&input, "query").map(|q| {
        let mut escaped = String::new();
        for c in q.chars() {
            if matches!(c, '\\' | '%' | '_') {
                escaped.push('\\');
            }
            escaped.push(c);
        }
        format!("%{escaped}%")
    });
    let found = sql_rows(
        db,
        &format!(
            "SELECT {DOC_COLUMNS} FROM payments.documents d WHERE d.sub_account_id = $1 AND d.account_id = $2 AND d.deleted_at IS NULL
           AND ($3::uuid IS NULL OR EXISTS (SELECT 1 FROM payments.document_recipients r WHERE r.sub_account_id = d.sub_account_id AND r.account_id = d.account_id AND r.document_id = d.id AND r.contact_id = $3))
           AND ($4::uuid IS NULL OR d.record_id = $4)
           AND ($5::date IS NULL OR d.created_at >= $5::date) AND ($6::date IS NULL OR d.created_at < $6::date + 1)
           AND ($7::text IS NULL OR d.title ILIKE $7 OR EXISTS (SELECT 1 FROM payments.document_recipients r WHERE r.sub_account_id = d.sub_account_id AND r.account_id = d.account_id AND r.document_id = d.id AND (r.shown_name ILIKE $7 OR r.shown_email ILIKE $7)))
         ORDER BY d.created_at DESC, d.id DESC"
        ),
        &with_place(&place, vec![opt(s(&input, "contactId")), opt(s(&input, "recordId")), opt(s(&input, "from")), opt(s(&input, "to")), opt(words)]),
    )
    .await?;
    let visible = seen_documents(&ctx, &place, &found).await?;
    let mut counts = Map::new();
    for status in STATUSES {
        counts.insert(status.into(), json!(0));
    }
    let wanted = s(&input, "status");
    let mut matching: Vec<Value> = Vec::new();
    for row in found {
        if !visible.contains(&st(&row, "id")) {
            continue;
        }
        let status = status_of(&row, ctx.now());
        let current = counts.get(&status).and_then(Value::as_i64).unwrap_or(0);
        counts.insert(status.clone(), json!(current + 1));
        if wanted.as_ref().is_none_or(|w| *w == status) {
            matching.push(row);
        }
    }
    let paged = page_of_list(&matching, &input, "payments.documents", |d| get(d, "created_at").clone(), false, None)?;
    let links = links_for(&ctx, &place).await?;
    let mut out = Vec::new();
    for row in &paged.rows {
        out.push(document_out(&ctx, &deps, &place, row, links, false).await?);
    }
    Ok(json!({ "documents": out, "cursor": paged.cursor, "counts": counts }))
}

async fn open(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let (r, doc) = by_token(&ctx, &place, &st(&input, "token")).await?;
    let contact_id = st(&r, "contact_id");
    let first_view = st(&r, "status") == "sent";
    if first_view {
        change_recipient(&ctx, &place, &st(&r, "id"), "status = 'viewed'", vec![]).await?;
    }
    let kind = if first_view { "viewed" } else { "opened" };
    document_event(&ctx, kind, &doc, json!({ "contactId": contact_id }), json!({}));
    let seen_sha = if st(&doc, "status") == "completed" { s(&doc, "sha256") } else { s(&doc, "shown_sha256") };
    add_event(&ctx, &place, &st(&doc, "id"), Ev { contact_id: Some(&contact_id), action: "viewed", device: device_of(&ctx), seen: seen_sha, address: address_of(&ctx) }).await?;
    let mut page = signer_page_of(&ctx, &deps, &place, &r, &doc).await?;
    page.insert("business".into(), json!(business_name(db, &place).await?));
    page.insert("businessLogoUrl".into(), business_logo(&ctx, db, &place).await?);
    page.insert("theme".into(), checkout_theme(db, &place).await?);
    let fields = signing_fields(&ctx, &deps, &place, &r, &doc).await?;
    page.insert("provider".into(), json!(fields.as_ref().map(|(_, by)| by)));
    page.insert("fieldsUrl".into(), json!(fields.map(|(url, _)| url)));
    Ok(Value::Object(page))
}

async fn sign(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let (r, doc) = by_token(&ctx, &place, &st(&input, "token")).await?;
    if let Some(why) = closed(&doc, ctx.now()) {
        return Err(invalid("token", why).into());
    }
    if st(&r, "role") == "viewer" {
        return Err(invalid("token", "You were sent this document to read; there is nothing for you to sign.").into());
    }
    let signature = get(&input, "signature");
    let value = st(signature, "value");
    let kind = st(signature, "kind");
    if kind == "drawn" && !png(&value) {
        return Err(invalid("signature.value", "A drawn signature is a PNG image (a data:image/png;base64 URL).").into());
    }
    if kind == "typed" && js::len16(js::trim(&value)) > 200 {
        return Err(invalid("signature.value", "A typed signature is your name, at most 200 characters.").into());
    }
    let doc_id = st(&doc, "id");
    let contact_id = st(&r, "contact_id");
    let card = s(&input, "card");
    let on_sign = st(&doc, "payment") == "on-sign";
    let mut current = doc.clone();
    if st(&r, "status") != "signed" {
        if st(&doc, "status") == "completed" {
            return Err(invalid("token", "This document is completed already.").into());
        }
        let all = recipients_of(db, &place, &doc_id).await?;
        let rid = st(&r, "id");
        if !in_turn(&all).iter().any(|x| st(x, "id") == rid) {
            return Err(invalid("token", format!("It is not your turn to sign yet: it waits for {} to sign first, and you are sent it then.", waits_for(&all))).into());
        }
        let field_role = s(&r, "field_role");
        let mine: Vec<Fillable> = fillables_in(&shown_body(db, &place, &doc).await?).into_iter().filter(|f| field_role.as_ref().is_some_and(|role| f.role == *role)).collect();
        let fills = fills_for(&mine, &input, &iso_ms(ctx.now()))?;
        change_recipient(
            &ctx,
            &place,
            &rid,
            "status = 'signed', signature = $4, signed_at = $5, fills = $6",
            vec![Param::from(stringify(&json!({ "kind": kind, "value": js::trim(&value) }))), Param::from(iso_ms(ctx.now())), opt(fills.map(|f| stringify(&Value::Object(f))))],
        )
        .await?;
        add_event(
            &ctx,
            &place,
            &doc_id,
            Ev {
                contact_id: Some(&contact_id),
                action: if st(&r, "role") == "approver" { "approved" } else { "signed" },
                device: device_of(&ctx),
                seen: s(&doc, "shown_sha256"),
                address: address_of(&ctx),
            },
        )
        .await?;
        document_event(&ctx, "signed", &doc, json!({ "contactId": contact_id }), json!({}));
    } else if !(on_sign && card.is_some() && !paid_for(db, &place, &doc).await?) {
        return Ok(kept(&ctx, result_of(&ctx, &deps, &place, &r, &doc, Value::Null).await?));
    }
    let mut payment = Value::Null;
    if let Some(card) = card.as_deref().filter(|_| on_sign)
        && !paid_for(db, &place, &doc).await?
    {
        current = with_invoice(&ctx, &deps, &place, &current, &contact_id, "sent").await?;
        payment = pay_invoice(&ctx, &deps, &place, &current, card).await?;
        let paid = get(&payment, "paid") == &Value::Bool(true);
        add_event(&ctx, &place, &doc_id, Ev { contact_id: Some(&contact_id), action: if paid { "paid" } else { "payment-declined" }, device: device_of(&ctx), ..Ev::default() }).await?;
    }
    let recipients = recipients_of(db, &place, &doc_id).await?;
    if all_signed(&recipients) && on_sign && !paid_for(db, &place, &current).await? {
        if st(&current, "status") != "awaiting-payment" {
            current = change_document(&ctx, &place, &doc_id, "status = 'awaiting-payment'", vec![]).await?;
        }
    } else {
        record_event(&ctx, DOCUMENT_DUE, None, "document", &doc_id, json!({ "documentId": doc_id }));
    }
    let fresh = fresh_recipient(db, &place, &st(&r, "id")).await?;
    result_of(&ctx, &deps, &place, fresh.as_ref().unwrap_or(&r), &current, payment).await
}

async fn decline(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let (r, doc) = by_token(&ctx, &place, &st(&input, "token")).await?;
    if st(&r, "role") == "viewer" {
        return Err(invalid("token", "You were sent this document to read; there is nothing for you to decline.").into());
    }
    let status = st(&r, "status");
    if status == "signed" || status == "declined" {
        return Err(invalid("token", format!("You {status} this document already.")).into());
    }
    if let Some(why) = closed(&doc, ctx.now()) {
        return Err(invalid("token", why).into());
    }
    if st(&doc, "status") == "completed" {
        return Err(invalid("token", "This document is completed already.").into());
    }
    let reason = st(&input, "reason");
    let contact_id = st(&r, "contact_id");
    let doc_id = st(&doc, "id");
    change_recipient(&ctx, &place, &st(&r, "id"), "status = 'declined', decline_reason = $4", vec![Param::from(reason.as_str())]).await?;
    let changed = change_document(&ctx, &place, &doc_id, "status = 'declined'", vec![]).await?;
    add_event(&ctx, &place, &doc_id, Ev { contact_id: Some(&contact_id), action: "declined", device: device_of(&ctx), seen: s(&doc, "shown_sha256"), address: address_of(&ctx) }).await?;
    document_event(&ctx, "declined", &doc, json!({ "contactId": contact_id }), json!({ "reason": reason }));
    let fresh = fresh_recipient(db_of(&ctx)?, &place, &st(&r, "id")).await?;
    result_of(&ctx, &deps, &place, fresh.as_ref().unwrap_or(&r), &changed, Value::Null).await
}

async fn pdf(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let document_id = st(&input, "id");
    visible_document(&ctx, &place, &document_id, false).await?;
    let found = db
        .query(
            "SELECT status, shown_pdf, signed_pdf FROM payments.documents WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
            &with_place(&place, vec![Param::from(document_id.as_str())]),
        )
        .await?;
    let Some(row) = found.first() else { return Err(not_found().into()) };
    let completed = row.to_json().get("status").and_then(Value::as_str) == Some("completed");
    let signed: Option<Vec<u8>> = row.get("signed_pdf")?;
    let shown: Option<Vec<u8>> = row.get("shown_pdf")?;
    let signed_pdf = signed.is_some();
    let bytes = if completed && signed_pdf { signed } else { shown };
    let Some(bytes) = bytes else { return Err(not_found().into()) };
    Ok(json!({ "pdfBase64": base64_of(&bytes), "sha256": sha256(&bytes), "signed": completed && signed_pdf }))
}

async fn advance(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let waiting = || json!({ "outcome": "waiting" });
    let record_kind = st(&input, "recordKind");
    let Some(record_id) = s(&input, "recordId").filter(|_| record_kind == "document" || record_kind == "invoice") else { return Ok(kept(&ctx, waiting())) };
    let document_id = if record_kind == "document" { Some(record_id) } else { document_of_invoice(db, &place, &record_id).await? };
    let Some(document_id) = document_id else { return Ok(kept(&ctx, waiting())) };
    let doc = lock_under(&ctx, &place, "document", std::slice::from_ref(&document_id), || document_of(db, &place, &document_id, true), &[], &[]).await?;
    let Some(doc) = doc.filter(|d| !matches!(st(d, "status").as_str(), "completed" | "withdrawn" | "declined")) else { return Ok(kept(&ctx, waiting())) };
    let recipients = recipients_of(db, &place, &st(&doc, "id")).await?;
    if !all_signed(&recipients) {
        let due: Vec<&Value> = in_turn(&recipients).into_iter().filter(|r| st(r, "status") == "waiting").collect();
        if due.is_empty() {
            return Ok(kept(&ctx, waiting()));
        }
        let channels = channels_of(db, &place, &st(&doc, "id")).await?;
        for r in due {
            send_link(&ctx, &deps, &place, &doc, r, &channels, How { kind: "turn", message: None, reminder: None }, None).await?;
        }
        return Ok(json!({ "outcome": "sent" }));
    }
    if st(&doc, "payment") == "on-sign" && !paid_for(db, &place, &doc).await? {
        return Ok(kept(&ctx, waiting()));
    }
    if !get(&doc, "sender_role").is_null() && get(&doc, "sender_signed_at").is_null() {
        return Ok(kept(&ctx, waiting()));
    }
    finish(&ctx, &deps, &place, &doc, &recipients).await?;
    Ok(json!({ "outcome": "completed" }))
}

fn fill_input(token_or_id: (&'static str, Schema), card: bool) -> Schema {
    let mut fields = vec![
        token_or_id,
        ("signature", mark_input(400_000)),
        ("initials", mark_input(200_000).optional()),
        ("values", fill_values()),
    ];
    if card {
        fields.push(("card", z::string().min(1).optional()));
    }
    z::object(fields)
}

pub fn tools() -> Vec<Tool> {
    let page_shape: Vec<(String, Schema)> = template_cards_page().shape().map(<[(String, Schema)]>::to_vec).unwrap_or_default();
    vec![
        pay_tool(
            RoleAction::ManageSettings,
            Tool {
                name: "payments.documents.templates.create",
                title: "Make a document template",
                description: "Use this to make a proposal or contract template. Its body is a print document of the builder, best written as one prose component, as the document editor writes it: { type: 'prose', props: { doc } }, doc a tree { type: 'doc', content: [...] } of paragraph, heading (attrs.level 1-3), bulletList/orderedList of listItem, blockquote, table/tableRow/tableCell/tableHeader, image (attrs.src: a media library address), horizontalRule, pageBreak, lineItems and totals; text nodes with marks bold, italic, underline, strike, link (attrs.href); merge fields as {{contact.first_name}} in the words; and fill-in fields as inline { type: 'fillable', attrs: { id, kind: signature|initials|date|text|checkbox|dropdown, role: 'Client', required, label, options } }, each role filled by one recipient. Older block bodies (heading, text, field, line-items, totals, signature, initials, signed-date blocks) still work. Items (catalogue prices) are what a document made from it sells, and payment says when they are paid: 'on-sign' (the signer pays as they sign), 'invoice-after' (an invoice is made and sent once everyone has signed) or 'none'. A field that does not exist is refused, naming it. Version 1 comes back; every save keeps its version in the template's history.",
                input: z::object([
                    ("title", z::string().trim().min(1).max(255)),
                    ("body", print_body()),
                    ("items", z::array(line_input()).default(json!([]))),
                    ("payment", payment_mode().default(json!("none"))),
                ]),
                output: document_template(),
                tables: vec!["payments.document_templates", "payments.document_template_versions"],
                action_class: ActionClass::Reversible,
                copy: template_copy(),
                includes: vec![BUILDER_CREATE, BUILDER_PDF],
                examples: vec![json!({ "title": "Service agreement", "body": { "format": 1, "kind": "print", "body": [{ "type": "heading", "props": { "text": "Service agreement" } }, { "type": "signature", "props": { "signer": "Client" } }] } })],
                handler: handler(template_create),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::ManageSettings,
            Tool {
                name: "payments.documents.templates.update",
                title: "Change a document template",
                description: "Saves a new version of a document template: its title, look (body), items or when they are paid. A field that does not exist is refused, naming it. The earlier versions stay in its history (payments.documents.template-versions.list), and an undo puts the one before back. Documents already made keep the version they were made from. Saving what is already there changes nothing.",
                input: z::object([
                    ("id", id()),
                    ("title", z::string().trim().min(1).max(255).optional()),
                    ("body", print_body().optional()),
                    ("items", z::array(line_input()).optional()),
                    ("payment", payment_mode().optional()),
                ]),
                output: document_template(),
                tables: vec!["payments.document_templates", "payments.document_template_versions"],
                action_class: ActionClass::Reversible,
                copy: template_copy(),
                includes: vec![BUILDER_UPDATE, BUILDER_PDF],
                examples: vec![json!({ "id": EXAMPLE_ID, "title": "Service agreement (2027)" })],
                handler: handler(template_update),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::ManageSettings,
            Tool {
                name: "payments.documents.templates.delete",
                title: "Delete a document template",
                description: "Use this to delete a document template: it leaves the list, and documents already made from it keep it as they were made. An undo brings it back.",
                input: z::object([("id", id())]),
                output: z::object([("id", id()), ("deleted", z::boolean())]),
                tables: vec!["payments.document_templates"],
                action_class: ActionClass::Reversible,
                copy: template_copy(),
                examples: vec![json!({ "id": EXAMPLE_ID })],
                handler: handler(template_delete),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::ManageSettings,
            Tool {
                name: "payments.documents.templates.duplicate",
                title: "Duplicate a document template",
                description: "Use this to make a new template from one: the same body, fields, items and payment, under a new title (\"Copy of\" its title unless one is given), at version 1.",
                input: z::object([("id", id()), ("title", z::string().trim().min(1).max(255).optional())]),
                output: document_template(),
                tables: vec!["payments.document_templates", "payments.document_template_versions"],
                action_class: ActionClass::Reversible,
                copy: template_copy(),
                includes: vec!["payments.documents.templates.create"],
                examples: vec![json!({ "id": EXAMPLE_ID })],
                handler: handler(template_duplicate),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.documents.templates.get",
                title: "Read a document template",
                description: "A document template as it is now. Every version it was saved at is in payments.documents.template-versions.list.",
                input: z::object([("id", id())]),
                output: document_template(),
                tables: vec![],
                action_class: ActionClass::Read,
                examples: vec![json!({ "id": EXAMPLE_ID })],
                handler: handler(template_get),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.documents.template-versions.list",
                title: "List a document template's versions",
                description: "A document template's history: every version it was saved at, newest first, with who saved it and when. An undo puts an earlier version back as the template and keeps every version here.",
                input: z::object([("templateId", id())]),
                output: z::object([("versions", z::array(template_version()))]),
                tables: vec![],
                action_class: ActionClass::Read,
                examples: vec![json!({ "templateId": EXAMPLE_ID })],
                handler: handler(template_versions),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.documents.templates.list",
                title: "List document templates",
                description: "The Sub-account's document templates, newest first; our ready ones to start from (starters, each with the body payments.documents.templates.create takes); and both as template cards (cards: source saved or built-in).",
                input: template_list_input(),
                output: z::object([("templates", z::array(document_template())), ("starters", z::array(starter_out()))]).extend(page_shape.iter().map(|(k, s)| (k.as_str(), s.clone())).collect::<Vec<_>>()),
                tables: vec![],
                action_class: ActionClass::Read,
                examples: vec![json!({}), json!({ "source": "built-in" })],
                handler: handler(template_list),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.documents.templates.preview",
                title: "Preview a document template",
                description: "Renders a document template (as it is now, or a version) for a Contact and a Record it is about (an Opportunity or a Company), as you see them: the PDF, and each Record field it shows with its readable label and value. Fields your Role hides are left out.",
                input: z::object([("id", id()), ("version", z::coerce_number().int().positive().optional()), ("contactId", id().optional()), ("recordId", id().optional())]),
                output: z::object([("pdfBase64", z::string()), ("pages", z::number().int()), ("fields", z::array(rendered_field()))]),
                tables: vec![],
                action_class: ActionClass::Read,
                includes: vec![BUILDER_PDF],
                examples: vec![json!({ "id": EXAMPLE_ID, "contactId": EXAMPLE_ID })],
                handler: handler(template_preview),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Create,
            Tool {
                name: "payments.documents.create",
                title: "Make a document",
                description: "Makes a document from a template for its recipients (Contacts; or contactId alone for one signer), each a signer, an approver or a viewer, with an optional signing order (lower first; recipients with no order sign alongside the first) and the template role whose fields they fill (as: one of the template's roles, such as 'Client'; signers who name none take the roles left, in signing order), about a Record (recordId: an Opportunity or a Company; the first signer is the Contact its fields name), and an optional last day. It is rendered now, as you see the Records it names, and that PDF is what each recipient is shown. Nothing is sent until payments.documents.send.",
                input: z::object([
                    ("templateId", id()),
                    ("recordId", id().optional()),
                    (
                        "recipients",
                        z::array(z::object([
                            ("contactId", id()),
                            ("role", role().default(json!("signer"))),
                            ("order", z::number().int().min(0).optional()),
                            ("as", z::string().trim().min(1).max(60).optional()),
                            ("email", z::string().trim().min(1).max(320).optional().describe("Another of the Contact's own email addresses (from contacts.get) that the document goes to by email, instead of their primary one.")),
                        ]))
                        .min(1)
                        .max(200)
                        .optional(),
                    ),
                    ("contactId", id().optional()),
                    ("expiresOn", local_date().optional()),
                    ("remindEveryDays", z::number().int().min(1).max(30).optional()),
                    ("businessRole", z::string().trim().min(1).max(60).optional()),
                ]),
                output: document_out_schema(),
                bearer: signing_links(),
                tables: vec!["payments.documents", "payments.document_recipients", "payments.document_events"],
                action_class: ActionClass::Reversible,
                includes: vec![BUILDER_PDF],
                examples: vec![json!({ "templateId": EXAMPLE_ID, "contactId": EXAMPLE_ID })],
                handler: handler(create),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Send,
            Tool {
                name: "payments.documents.send",
                title: "Send documents for signing",
                description: "Sends each document by email or SMS: every recipient whose turn it is gets their own link at once (viewers, and the first signers in order); later signers get theirs when it is their turn. A document that sells items also needs create in Payments, since it makes an invoice. A recipient with no email or phone for a channel refuses the send, naming them; nothing goes. Sending to more than 20 recipients at once is a bulk send, which an agent needs a person's approval for. Sending again sends the same links to whoever's turn it is.",
                input: z::object([
                    ("ids", z::array(id()).min(1).max(100)),
                    ("channels", z::array(z::enumeration(&["email", "sms", "link"])).min(1)),
                    ("message", z::string().trim().max(2000).optional()),
                    (
                        "to",
                        z::array(z::object([("contactId", id()), ("email", z::string().trim().min(1).max(320))]))
                            .max(200)
                            .optional()
                            .describe("For a recipient who has yet to sign, another of their own email addresses (from contacts.get) that the documents go to by email from now on."),
                    ),
                ]),
                output: z::object([("documents", z::array(document_out_schema()))]),
                bearer: signing_links_in_list(),
                tables: vec!["payments.documents", "payments.document_recipients", "payments.document_events"],
                action_class: ActionClass::Irreversible,
                includes: vec![SEND_MESSAGE, BRAND_THEME],
                sensitive: Some(Sensitivity { applies_to: Some(Arc::new(|_: &Value| false)), agents_at_run_time: true, ..Sensitivity::always(SensitiveKind::BulkSend) }),
                examples: vec![json!({ "ids": [EXAMPLE_ID], "channels": ["email"] })],
                handler: handler(send),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Send,
            Tool {
                name: "payments.documents.withdraw",
                title: "Withdraw a document",
                description: "Use this to withdraw (void) a document at any time before everyone has signed it, with an optional reason: its links then say it was withdrawn (and why), nothing more can be signed, its reminders stop, and each recipient who was sent it is told by email unless notify is false. Refused once it is completed or declined, and once a payment was taken for it (refund that first).",
                input: z::object([("id", id()), ("reason", z::string().trim().max(2000).optional()), ("notify", z::boolean().default(json!(true)))]),
                output: document_out_schema(),
                bearer: signing_links(),
                tables: vec!["payments.documents", "payments.document_events"],
                action_class: ActionClass::Irreversible,
                includes: vec![SEND_MESSAGE, BRAND_THEME],
                examples: vec![json!({ "id": EXAMPLE_ID, "reason": "The prices changed; a new copy follows." })],
                handler: handler(withdraw),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Send,
            Tool {
                name: "payments.documents.remind",
                title: "Remind recipients to sign",
                description: "Use this to remind whoever has not signed a sent document yet and whose turn it is: they get their own link again, by the channels it was sent by. Refused once it is completed, declined, withdrawn or expired.",
                input: z::object([("id", id())]),
                output: z::object([("document", document_out_schema()), ("reminded", z::number().int())]),
                bearer: own_links(),
                tables: vec!["payments.document_recipients", "payments.document_events"],
                action_class: ActionClass::Irreversible,
                includes: vec![SEND_MESSAGE, BRAND_THEME],
                examples: vec![json!({ "id": EXAMPLE_ID })],
                handler: handler(remind),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Send,
            Tool {
                name: REMINDER_TOOL,
                title: "Remind about a document waiting for signatures",
                description: "For the engine's timers only: every few days, as a document was sent with, sends whoever has not signed yet and whose turn it is their link again, until it is completed, declined, withdrawn or expired.",
                input: due_event(),
                output: z::object([("reminded", z::number().int())]),
                tables: vec!["payments.document_recipients", "payments.document_events"],
                action_class: ActionClass::Irreversible,
                undo: UndoRule::none("A reminder that went cannot be taken back."),
                principals: vec![PrincipalKind::System],
                platform_calls: vec![SEND_MESSAGE, BRAND_THEME],
                examples: vec![json!({ "eventId": EXAMPLE_ID, "type": REMINDER_EVENT, "recordKind": "document", "recordId": EXAMPLE_ID, "data": { "documentId": EXAMPLE_ID }, "activityId": null, "occurredAt": "2027-02-04T00:00:00.000Z" })],
                handler: handler(reminders_run),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Send,
            Tool {
                name: "payments.documents.countersign",
                title: "Sign a document for the business",
                description: "Use this when a User signs the role a document's business fills itself (its businessRole, such as 'Business'), in the app, before or after its recipients: the signature goes in every signature field of that role, initials in every initials field, today's date in its date fields, and values by field id in its text, checkbox and dropdown fields (a field not of that role, or a required one left empty, is refused). Only a person signs: no agent, workflow or App. Once its recipients have signed too (and paid, where it asks), the document is completed and everyone gets the signed copy.",
                input: fill_input(("id", id()), false),
                output: document_out_schema(),
                bearer: signing_links(),
                tables: vec!["payments.documents", "payments.document_events", "payments.invoices"],
                action_class: ActionClass::Irreversible,
                undo: UndoRule::none("A signature stands as signed; withdraw the document and send a new one instead."),
                principals: vec![PrincipalKind::User],
                includes: vec![SEND_MESSAGE, BUILDER_PDF, BRAND_THEME, "session.get"],
                examples: vec![json!({ "id": EXAMPLE_ID, "signature": { "kind": "typed", "value": "Jordan Reyes" } })],
                handler: handler(countersign),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Create,
            Tool {
                name: "payments.documents.clone",
                title: "Copy a document",
                description: "Use this to make a new draft from a document, to change and send again (a document already sent never changes: withdraw it, then send its copy): the same template (as it is now), recipients with their roles and order, Record and reminders. Nothing is sent.",
                input: z::object([("id", id())]),
                output: document_out_schema(),
                bearer: signing_links(),
                tables: vec!["payments.documents", "payments.document_recipients", "payments.document_events"],
                action_class: ActionClass::Reversible,
                includes: vec!["payments.documents.create"],
                examples: vec![json!({ "id": EXAMPLE_ID })],
                handler: handler(clone),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.documents.get",
                title: "Read a document",
                description: "A document: its status, recipients with their links and turn, its history (every send, view, signature and decline with its time, device and the SHA-256 of what was shown), its invoice, and once completed its signed PDF's file (records.files.link) and SHA-256. For a Role that may send documents, each recipient's delivery says how the latest link or reminder sent to them fared (its message read from Conversations): failed (an email bounced, a text not delivered), complained (marked as spam) or blocked (never sent), with the reason, which sending again fixes once their email or phone is right.",
                input: z::object([("id", id())]),
                output: document_out_schema(),
                bearer: signing_links(),
                tables: vec![],
                action_class: ActionClass::Read,
                includes: vec![MESSAGE_GET],
                examples: vec![json!({ "id": EXAMPLE_ID })],
                handler: handler(get_document),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.documents.list",
                title: "List documents",
                description: "The Sub-account's documents, newest first, a page at a time (cursor, limit: 50 unless given), optionally of one status, one recipient (contactId), about one Record (recordId: an Opportunity or a Company), made from one day to another (from, to) or whose title or a recipient's name or email holds words (query). counts says how many there are of each status with the other filters, for tabs.",
                input: page_input().extend([
                    ("status", document_status().optional()),
                    ("contactId", id().optional()),
                    ("recordId", id().optional()),
                    ("query", z::string().trim().min(1).max(200).optional()),
                    ("from", local_date().optional()),
                    ("to", local_date().optional()),
                ]),
                output: z::object([("documents", z::array(document_out_schema())), ("cursor", z::string().nullable()), ("counts", z::record(document_status(), z::number().int()))]),
                bearer: signing_links_in_list(),
                tables: vec![],
                action_class: ActionClass::Read,
                examples: vec![json!({})],
                handler: handler(list),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.documents.open",
                title: "Open a document to sign",
                description: "What a recipient's own link shows: who sends it, the document's PDF (the signed one once everyone signed), whether it is their turn, why nothing can be signed when it was withdrawn, declined or expired, and, while it asks for payment on signing and is not paid yet, the payment provider's own card fields (fieldsUrl), whose token payments.documents.sign takes as card. Each opening is kept in the document's history with its time, device and the SHA-256 of the PDF shown.",
                input: z::object([("token", z::string().min(1))]),
                output: signer_page(),
                bearer: own_links(),
                tables: vec!["payments.document_recipients", "payments.document_events"],
                action_class: ActionClass::Irreversible,
                undo: UndoRule::none("A view is kept as it happened."),
                principals: vec![PrincipalKind::Visitor],
                visitor: Some(visitor_page_on(SIGNER_KIND, "token")),
                examples: vec![json!({ "token": "signer-token" })],
                handler: handler(open),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Create,
            Tool {
                name: "payments.documents.sign",
                title: "Sign a document",
                description: "The recipient on their own link signs (drawn: a PNG data URL; typed: their name), in the document's order, filling in their own fields of the role they take: the signature goes in every signature field of theirs, initials (given, or a typed name's) in every initials field, today's date in every date field, and values by field id in their text, checkbox and dropdown fields; a required field left empty, a field that is someone else's or one that does not exist is refused, naming it. A document that asks for payment on signing takes the card from the provider's hosted fields (card, a token) for its invoice; a declined card keeps the signature, and the document waits for payment, payable again on the same link (sign again with a card, or the invoice's payUrl). Refused when it is not their turn, or the document was withdrawn, declined or expired. Once everyone signed (and paid), the signed PDF is frozen and everyone gets it.",
                input: fill_input(("token", z::string().min(1)), true),
                output: sign_result(),
                bearer: signing_links(),
                tables: vec!["payments.documents", "payments.document_recipients", "payments.document_events", "payments.invoices", "payments.payments"],
                action_class: ActionClass::Irreversible,
                undo: UndoRule::none("A signature stands as signed; a payment is refunded with payments.refunds.create."),
                principals: vec![PrincipalKind::Visitor],
                visitor: Some(visitor_on(SIGNER_KIND, "token")),
                examples: vec![json!({ "token": "signer-token", "signature": { "kind": "typed", "value": "Ada Lovelace" } })],
                handler: handler(sign),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Create,
            Tool {
                name: "payments.documents.decline",
                title: "Decline a document",
                description: "The recipient on their own link declines the document with their reason: it is declined, nobody after them is asked to sign, and its history keeps the reason with the time and device.",
                input: z::object([("token", z::string().min(1)), ("reason", z::string().trim().min(1).max(2000))]),
                output: sign_result(),
                bearer: signing_links(),
                tables: vec!["payments.documents", "payments.document_recipients", "payments.document_events"],
                action_class: ActionClass::Irreversible,
                undo: UndoRule::none("A decline stands; send a new document instead."),
                principals: vec![PrincipalKind::Visitor],
                visitor: Some(visitor_on(SIGNER_KIND, "token")),
                examples: vec![json!({ "token": "signer-token", "reason": "The dates are wrong." })],
                handler: handler(decline),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.documents.pdf",
                title: "Read a document's PDF",
                description: "A document's PDF and its SHA-256: the signed one once completed (its bytes frozen when the last signer finished), else the one made for its recipients to sign.",
                input: z::object([("id", id())]),
                output: z::object([("pdfBase64", z::string()), ("sha256", z::string()), ("signed", z::boolean())]),
                tables: vec![],
                action_class: ActionClass::Read,
                examples: vec![json!({ "id": EXAMPLE_ID })],
                handler: handler(pdf),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Send,
            Tool {
                name: ADVANCE_TOOL,
                title: "Take a document on",
                description: "The platform's own job, after a signature or once a document's invoice is paid in full however it was paid: sends their links to the recipients whose turn came, and once everyone signed (and paid, where the document asks for it) renders the signed PDF with each signature, freezes its bytes and their SHA-256, emails every recipient the signed PDF and their link to it, and makes and sends the invoice of a document that invoices after signing.",
                input: event_job_input(),
                output: z::object([("outcome", z::enumeration(&["sent", "completed", "waiting"]))]),
                tables: vec!["payments.documents", "payments.document_recipients", "payments.document_events", "payments.invoices", "messages", "message_dispatches"],
                action_class: ActionClass::Irreversible,
                principals: vec![PrincipalKind::System],
                on_events: vec![DOCUMENT_DUE, INVOICE_PAID],
                platform_calls: vec![SEND_MESSAGE, BUILDER_PDF, BRAND_THEME],
                examples: vec![json!({ "eventId": EXAMPLE_ID, "type": DOCUMENT_DUE, "recordKind": "document", "recordId": EXAMPLE_ID })],
                handler: handler(advance),
                ..Tool::default()
            },
        ),
    ]
}
