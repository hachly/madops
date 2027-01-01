// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use base64::Engine;
use futures::future::BoxFuture;
use madops_base::context::{CallResult, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode, NeedsPerson, ToolError};
use madops_base::json::{iso_ms, num as json_num, same_value, stringify};
use madops_base::kit::{NewPublicToken, add_public_token, bearer_text, event_job_input, not_a_guess, not_by_a_person};
use madops_base::record::changes::field_label;
use madops_base::record::merge_fields::merge_key;
use madops_base::record::{FieldDef, LoadFields, Place, contact_news, place_country, load_fields, place_today, place_zone};
use madops_base::record::access::{may_do, reads_contacts};
use madops_base::record::attachments::FileOwner;
use madops_base::record::country::place_language;
use madops_base::record::hooks::{can_see, merged_into};
use madops_base::record::merge::{MergeSpot, fill_merge_fields};
use madops_base::record::state::find_records;
use madops_base::seams::declared::records::FileMedia;
use madops_base::seams::engine::{ScheduledEventInput, cancel_events, due_event, schedule_event};
use madops_base::seams::pages::{FILL_KINDS, Fillable, fillables_in, map_prose_text};
use madops_base::seams::payment_providers::CardSetupRequest;
use madops_base::shared::templates::{TemplateCard, TemplatePreview, card_matches, template_cards_page, template_list_input};
use madops_base::shared::wall_clock::{add_days, long_day, start_of_day};
use madops_base::shared::words::{money_said, words};
use madops_base::shared::{MergeGrammar, js, merge_field_uses};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, RoleAction, SensitiveKind, Sensitivity, TakesAway, Tool, UndoRule, handler, WhenPaused};
use madops_base::z::{self, Schema};
use regex::{NoExpand, Regex};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::card_link_store::{CardAsk, ask_for_page, business_name};
use crate::checkout_theme::{business_logo, business_logo_schema, page_theme_schema, page_theme, provider_schema};
use crate::common::{
    ContactInfo, DOCUMENT_PDF, MODULE, Message, RowPlace, SEND_MESSAGE, SentLink, account_of, call_error, can_take_payments, chosen_address, contact_info, db_of, due_under, held, held_addresses, invalid, link_mark, links_gone, lock_under,
    log_row, methods_of, not_found, page_links, pay_tool, payable_on, pdf_attached, place_of, provider_of, record_event, records_named, sales_account,
    send_to_contact, send_with_files, settings_of, snap, sql_one, sql_rows, take_referenced, visitor_on, visitor_page_on,
};
use crate::deps::{Deps, deps};
use crate::document_emails::{LinkDoc, completed_message, document_look, link_message, withdrawn_message};
use crate::document_starters::{DocumentStarter, document_starters};
use crate::invoicing::{due_days_of, partial_allowed};
use crate::ledger::{INVOICE_CLOSED, refused_on_page};
use crate::listing::{moments_of, page_of as page_of_list};
use crate::money::{format, money};
use crate::order_receipt::every_said;
use crate::pricing::{Kept, Listed, Priced, choice_open, choose, counts, least, inputs_of, listed, named_taxes, price_again, price_lines, several_to_pick, taken, taxes_by_rate, totals, with_line_currency};
use crate::schemas::{EXAMPLE_ID, id, line_given, line_input, local_date, money_schema, page_input, payment as payment_schema, pick_one};
use crate::store::{due_of, follow_items, invoice_row, payment_out, refunded_of};
use crate::tax::{Buyer, TaxBook, TaxBookOptions, billed_buyer, contact_buyer, no_buyer, tax_book};
use crate::tools::invoices::{asked_now, insert_invoice, insert_schedule, pay_invoice_row, send_invoice, tell_unsent, visible_contact_or_missing, why_unsent};
use crate::tools::sales::seen;
use crate::util::{arr, b, day, get, ids, iso, iso_or_empty, js_join, js_values, n, num, opt, s, st, strings, unique};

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
const EXPIRY_EVENT: &str = "payments.document-expiry-due";
const MAX_REMINDERS: i64 = 10;
const INITIALS_MAX: usize = 10;
const PAGE_IMAGE_BYTES: usize = 2 * 1024 * 1024;
const PAGE_IMAGES_BYTES: usize = 8 * 1024 * 1024;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const STATUSES: [&str; 7] = ["draft", "sent", "completed", "declined", "withdrawn", "expired", "awaiting-payment"];

const DOC_COLUMNS: &str = "id, template_id, template_version, project_id, project_version, title, record_kind, record_id, status, expires_on, items, payment, invoice_id, shown_sha256, sha256, shown_lines, shown_values, withdraw_reason, remind_every_days, sender_role, sender_fills, sender_signature, sender_signed_by, sender_signed_at, body, created_at";

static FIELD_USE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{\{\s*([a-zA-Z_]+\.[a-zA-Z0-9_.-]+)\s*(?:\|[^}]*)?\}\}").expect("field pattern"));
static PNG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^data:image/png;base64,[A-Za-z0-9+/=]+$").expect("png pattern"));
static BUILDER_PAGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(pages\.[0-9]+\.)?document").expect("page pattern"));
static DEVICE_TAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(;\s*[^;()/]{1,160})?;\s*[aA][dD][dD][rR][eE][sS][sS] [0-9a-fA-F]{6,64}$").expect("device pattern"));

fn role() -> Schema {
    z::enumeration(&["signer", "approver", "viewer"])
}

fn payment_mode() -> Schema {
    z::enumeration(&["none", "on-sign", "invoice-after"])
        .describe("When its items are paid, always the whole of them: on-sign, their full total as they sign; invoice-after, one invoice for the full total to the first signer once everyone has signed, due as the invoice settings say; none, no money through the document. An item with a weekly, monthly or yearly price is billed there for its first period, and once the document is completed a recurring invoice goes on with it, a period after that day. A deposit or parts on later dates it can't take: choose none and use an estimate's deposit or an invoice's paymentSchedule.")
}

fn template_copy() -> CopyRule {
    CopyRule { snapshots: "copy", shared_items: "link", reason: None }
}

fn document_items() -> Schema {
    z::array(line_input().extend([pick_one()]))
}

fn document_item() -> Schema {
    line_given().extend([pick_one()])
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
        ("items", z::array(document_item())),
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
        ("name", z::string().nullable().describe("The recipient's name on the document; null on a recipient's own page and once their data was erased.")),
        ("signedAs", z::string().nullable().describe("The name typed to sign, when it isn't theirs: somebody else may have signed on their link. Null when it is, for a drawn signature and on a recipient's own page.")),
        ("signedAt", z::string().nullable()),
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
        ("value", money_schema().nullable().describe("What it sells comes to; the least it can while a signer still chooses among its optional lines.")),
        ("withdrawReason", z::string().nullable()),
        ("remindEveryDays", z::number().int().nullable()),
        ("blanks", z::array(z::string()).describe("On a draft: the merge fields nothing fills, by name. They stay empty on the paper the recipients get; name the Opportunity or Company it is about (recordId), or fill the fields, with payments.documents.update.")),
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

fn document_read_schema() -> Schema {
    let draft = z::object([("body", z::unknown()), ("items", z::array(document_item())), ("roles", z::array(z::string()))]);
    document_out_schema().extend([("draft", draft.nullable().describe("While it is a draft: its words as a print document of the builder (payments.documents.update changes them), what it sells and its roles; null once it was sent."))])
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
        ("chooses", z::boolean().describe("Whether they choose among its optional lines as they sign (payments.documents.sign's optionalLineIds).")),
        ("emailed", z::boolean().describe("Whether the signed copy goes to them by email; else they fetch it from their page.")),
    ])
}

fn signer_view() -> Schema {
    let taxes = z::array(z::object([("name", z::string()), ("rate", z::number()), ("base", money_schema()), ("amount", money_schema())]));
    let line = z::object([
        ("id", z::string()),
        ("name", z::string()),
        ("quantity", z::number()),
        ("unitPrice", money_schema()),
        ("amount", money_schema()),
        ("optional", z::boolean().describe("Whether a signer has yet to take it or leave it; the totals leave it out until then.")),
        ("pickOne", z::boolean().describe("Whether it is one of the lines they pick exactly one of; those are optional too.")),
        ("taxes", taxes.clone()),
        ("total", money_schema().describe("The line with its tax.")),
        ("repeats", z::string().nullable().describe("How often it is paid, for a price that repeats, in the business's language; null when it is paid once.")),
    ]);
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
        ("payUrl", z::string().nullable().describe("Where its invoice is paid, while something is due on it.")),
        ("paid", money_schema().nullable().describe("What was paid on its invoice and not given back; null when nothing was.")),
    ])
}

fn signer_page() -> Schema {
    signer_view().extend([("business", z::string()), ("businessLogoUrl", business_logo_schema()), ("theme", page_theme_schema()), ("fieldsUrl", z::string().nullable()), ("charge", money_schema().nullable()), ("provider", provider_schema())])
}

fn sign_result() -> Schema {
    document_out_schema().extend([
        ("you", you_schema()),
        ("payUrl", z::string().nullable().describe("Where its invoice is paid, while something is due on it.")),
        ("paid", money_schema().nullable().describe("What was paid on its invoice and not given back; null when nothing was.")),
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
    let mut row = sql_one(db, &sql, &with_place(place, vec![Param::from(template_id)])).await?;
    follow_items(db, place, row.iter_mut().collect()).await?;
    if let Some(row) = &mut row {
        keep_items(db, place, row, false).await?;
    }
    Ok(row)
}

async fn keep_items(db: &Db, place: &Place, row: &mut Value, changed: bool) -> Result<(), Error> {
    let sold = sql_rows(
        db,
        "SELECT a.i::int - 1 AS i, p.product_id, p.currency, coalesce(CASE WHEN v.currency = p.currency THEN v.price_micros END, p.amount_micros) AS now, pr.name, v.options,
                p.active AND p.deleted_at IS NULL AND pr.deleted_at IS NULL AND pr.trashed_at IS NULL AND (a.item ->> 'variantId' IS NULL OR (v.id IS NOT NULL AND v.deleted_at IS NULL)) AS sells
           FROM jsonb_array_elements($3::jsonb) WITH ORDINALITY a(item, i)
           JOIN payments.prices p ON p.sub_account_id = $1 AND p.account_id = $2 AND p.id = (a.item ->> 'priceId')::uuid
           JOIN payments.products pr ON pr.sub_account_id = $1 AND pr.account_id = $2 AND pr.id = p.product_id
           LEFT JOIN payments.variants v ON v.sub_account_id = $1 AND v.account_id = $2 AND v.product_id = p.product_id AND v.id = (a.item ->> 'variantId')::uuid",
        &with_place(place, vec![Param::from(stringify(&json!(arr(row, "items"))))]),
    )
    .await?;
    let mut gone = Vec::new();
    for of in sold {
        let i = n(&of, "i") as usize;
        let shown = get(row, "shown_lines");
        let line = arr(shown, "lines").get(i).filter(|_| get(shown, "currency") == get(&of, "currency")).cloned();
        let item = &mut row["items"][i];
        let own = !get(item, "unitAmount").is_null();
        if b(&of, "sells") && (own || !changed || line.as_ref().is_none_or(|line| n(line, "unitMicros") == n(&of, "now"))) {
            continue;
        }
        let options = js_join(&js_values(get(&of, "options")), ", ");
        let name = if options.is_empty() { st(&of, "name") } else { format!("{} ({options})", st(&of, "name")) };
        let was = line.unwrap_or_else(|| json!({ "description": name, "unitMicros": n(&of, "now") }));
        if !own {
            item["unitAmount"] = json!({ "amountMicros": get(&was, "unitMicros"), "currency": get(&of, "currency") });
        }
        if get(item, "description").is_null() {
            item["description"] = get(&was, "description").clone();
        }
        if !b(&of, "sells") {
            let line = json!({ "priceId": get(item, "priceId"), "variantId": get(item, "variantId"), "productId": get(&of, "product_id"), "description": get(item, "description"), "unitMicros": get(get(item, "unitAmount"), "amountMicros"), "currency": get(&of, "currency") });
            gone.insert(if own { gone.len() } else { 0 }, line);
        }
    }
    if get(row, "gone").is_null() {
        row["gone"] = json!(gone);
    }
    Ok(())
}

async fn price_items(db: &Db, place: &Place, items: &[Value], gone: &[Value], buyer: &Buyer, book: &TaxBook) -> Result<Priced, Error> {
    let mut items = items.to_vec();
    let mut lines = Vec::new();
    for item in &mut items {
        if let Some(was) = gone.iter().find(|was| ["priceId", "variantId"].iter().all(|key| s(was, key) == s(item, key))) {
            item["id"] = json!(madops_base::ids::new_id());
            let mut line = was.clone();
            line["id"] = item["id"].clone();
            lines.push(line);
        }
    }
    let currency = gone.first().and_then(|was| s(was, "currency"));
    price_again(db, place, &items, &Kept { lines: &lines, taxed: false }, buyer, book, "items", None, currency.as_deref()).await
}

async fn document_of(db: &Db, place: &Place, document_id: &str, lock: bool) -> Result<Option<Value>, Error> {
    let sql = format!(
        "SELECT {DOC_COLUMNS} FROM payments.documents WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL{}",
        if lock { " FOR UPDATE" } else { "" }
    );
    let mut row = sql_one(db, &sql, &with_place(place, vec![Param::from(document_id)])).await?;
    follow_items(db, place, row.iter_mut().collect()).await?;
    if let Some(row) = &mut row {
        keep_items(db, place, row, false).await?;
    }
    Ok(row)
}

async fn document_of_invoice(db: &Db, place: &Place, invoice_id: &str) -> Result<Option<String>, Error> {
    let found = sql_one(db, "SELECT id FROM payments.documents WHERE sub_account_id = $1 AND account_id = $2 AND invoice_id = $3 AND deleted_at IS NULL", &with_place(place, vec![Param::from(invoice_id)])).await?;
    Ok(found.and_then(|f| s(&f, "id")))
}

pub(crate) fn signer_name(r: &Value) -> Option<String> {
    s(r, "shown_name").filter(|_| st(r, "contact_id") != st(r, "id"))
}

fn signature_given(signature: &Value) -> Result<(String, String), Error> {
    let (kind, value) = (st(signature, "kind"), js::trim(&st(signature, "value")).to_owned());
    if kind == "drawn" && !png(&value) {
        return Err(invalid("signature.value", "A drawn signature is a PNG image (a data:image/png;base64 URL).").into());
    }
    if kind == "typed" && (value.is_empty() || js::len16(&value) > 200) {
        return Err(invalid("signature.value", "A typed signature is your name, at most 200 characters.").into());
    }
    Ok((kind, value))
}

fn signed_as(r: &Value, signature: &Value) -> Option<String> {
    let typed = Some(st(signature, "value")).filter(|_| st(signature, "kind") == "typed")?;
    let (own, given) = (js::name_words(&signer_name(r)?), js::name_words(&typed));
    let (short, long) = if own.len() <= given.len() { (&own, &given) } else { (&given, &own) };
    let mut left: Vec<&String> = long.iter().collect();
    let initial = |a: &str, b: &str| (a.chars().count() == 1 || b.chars().count() == 1) && a.chars().next() == b.chars().next();
    let same = !short.is_empty() && short.iter().all(|w| left.iter().position(|l| *l == w).or_else(|| left.iter().position(|l| initial(l, w))).map(|i| left.remove(i)).is_some());
    (!same).then_some(typed)
}

async fn recipients_of(db: &Db, place: &Place, document_id: &str) -> Result<Vec<Value>, Error> {
    sql_rows(
        db,
        "SELECT * FROM payments.document_recipients WHERE sub_account_id = $1 AND account_id = $2 AND document_id = $3 AND deleted_at IS NULL ORDER BY sign_order NULLS FIRST, id",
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

pub(crate) fn status_of(row: &Value, today: &str) -> String {
    let status = st(row, "status");
    if (status == "sent" || status == "draft") && !get(row, "expires_on").is_null() && day(get(row, "expires_on")).as_str() < today {
        return "expired".into();
    }
    status
}

pub(crate) async fn person_ids(db: &Db, place: &Place, contact_id: &str) -> Result<Vec<String>, Error> {
    let mut all = merged_into(db, place, contact_id).await?;
    all.push(contact_id.to_owned());
    Ok(all)
}

pub(crate) async fn seen_documents(ctx: &Ctx, place: &Place, docs: &[Value]) -> Result<HashSet<String>, Error> {
    if docs.is_empty() {
        return Ok(HashSet::new());
    }
    let doc_ids: Vec<String> = docs.iter().map(|d| st(d, "id")).collect();
    let recipients = sql_rows(
        db_of(ctx)?,
        "SELECT document_id, contact_id FROM payments.document_recipients WHERE sub_account_id = $1 AND account_id = $2 AND document_id = ANY($3::uuid[]) AND deleted_at IS NULL",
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

struct SignedFiles;

#[async_trait]
impl FileOwner for SignedFiles {
    async fn can_open(&self, ctx: &Ctx, place: &Place, owner_id: &str, _file_id: Option<&str>) -> Result<bool, Error> {
        Ok(visible_document(ctx, place, owner_id, false).await.is_ok())
    }

    async fn opens(&self, ctx: &Ctx, place: &Place, files: &[(String, String)]) -> Result<HashSet<String>, Error> {
        let named: Vec<String> = files.iter().map(|(document, _)| document.clone()).collect();
        let docs = sql_rows(db_of(ctx)?, "SELECT id, record_id FROM payments.documents WHERE sub_account_id = $1 AND account_id = $2 AND id = ANY($3::uuid[])", &with_place(place, vec![ids(&named)])).await?;
        let seen = seen_documents(ctx, place, &docs).await?;
        Ok(files.iter().filter(|(document, _)| seen.contains(document)).map(|(_, file)| file.clone()).collect())
    }

    fn right(&self) -> Option<(String, RoleAction)> {
        Some(("payments".into(), RoleAction::View))
    }
}

pub fn signed_file_owner() -> Arc<dyn FileOwner> {
    Arc::new(SignedFiles)
}

async fn visible_document(ctx: &Ctx, place: &Place, document_id: &str, lock: bool) -> Result<Value, Error> {
    if lock {
        return locked_document(ctx, place, document_id, &[]).await;
    }
    if_visible(ctx, place, document_of(db_of(ctx)?, place, document_id, false).await?).await
}

async fn locked_document(ctx: &Ctx, place: &Place, document_id: &str, also: &[Option<String>]) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let row = lock_under(ctx, place, "document", &[document_id.to_owned()], || document_of(db, place, document_id, true), also, &[]).await?;
    if_visible(ctx, place, row).await
}

async fn if_visible(ctx: &Ctx, place: &Place, row: Option<Value>) -> Result<Value, Error> {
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

async fn document_out(ctx: &Ctx, deps: &Deps, place: &Place, today: &str, row: &Value, links: bool, delivery: bool) -> Result<Value, Error> {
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
    let ended = if links { ended_links(db, place, &recipients).await? } else { HashSet::new() };
    let reads = reads_contacts(ctx, place).await?;
    let emails = links && reads && !madops_base::shared::hidden_addresses(&ctx.visibility.hidden_fields).email && status_of(row, today) != "completed";
    let events = sql_rows(
        db,
        "SELECT contact_id, action, at, device, address, seen_sha256 FROM payments.document_events WHERE sub_account_id = $1 AND account_id = $2 AND document_id = $3 AND action NOT LIKE 'channel:%' ORDER BY at, id",
        &with_place(place, vec![Param::from(doc_id.as_str())]),
    )
    .await?;
    let staff = ctx.tenant.principal.kind != PrincipalKind::Visitor;
    let recipients_out: Vec<Value> = recipients
        .iter()
        .map(|r| {
            let url = match (&page, s(r, "token").filter(|t| !t.is_empty() && !ended.contains(&st(r, "id")))) {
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
                "name": if staff { signer_name(r).map_or(Value::Null, Value::from) } else { Value::Null },
                "signedAs": if staff { signed_as(r, get(r, "signature")).map_or(Value::Null, Value::from) } else { Value::Null },
                "signedAt": iso(get(r, "signed_at")),
                "email": if emails { s(r, "shown_email").filter(|e| !e.is_empty()).map_or(Value::Null, Value::from) } else { Value::Null },
                "delivery": deliveries.iter().find(|(id, _)| *id == rid).map_or(Value::Null, |(_, d)| d.clone()),
            })
        })
        .collect();
    let shown_lines = get(row, "shown_lines");
    let offered = arr(shown_lines, "lines");
    let total = if choice_open(offered) { json!(least(offered).micros) } else { get(shown_lines, "total").clone() };
    let value = if shown_lines.is_null() { Value::Null } else { json!({ "amountMicros": total, "currency": get(shown_lines, "currency") }) };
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
                "device": if links && reads { get(e, "device").clone() } else { Value::Null },
                "address": if links && reads { get(e, "address").clone() } else { Value::Null },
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
        "status": status_of(row, today),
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
        "blanks": if st(row, "status") == "draft" { blanks_of(db, place, row).await? } else { Vec::new() },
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

async fn draft_of(db: &Db, place: &Place, row: &Value) -> Result<Value, Error> {
    if st(row, "status") != "draft" {
        return Ok(Value::Null);
    }
    let body = shown_body(db, place, row).await?;
    let mut row = row.clone();
    keep_items(db, place, &mut row, true).await?;
    Ok(json!({ "roles": roles_of(&body), "body": body, "items": get(&row, "items") }))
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

fn chooses(recipients: &[Value], r: &Value) -> bool {
    st(r, "role") == "signer" || (signs(r) && !recipients.iter().any(|x| st(x, "role") == "signer"))
}

fn all_signed(recipients: &[Value]) -> bool {
    recipients.iter().filter(|r| signs(r)).all(|r| st(r, "status") == "signed")
}

async fn new_token(db: &Db) -> Result<String, Error> {
    add_public_token(db, &NewPublicToken { kind: SIGNER_KIND.into(), value: None, expires_at: None, plain: false }).await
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

const LINK_WENT: &str = "channel:to";

async fn link_went(ctx: &Ctx, place: &Place, document_id: &str, contact_id: &str, token: &str, address: Option<&str>) -> Result<(), Error> {
    let Some(address) = address else { return Ok(()) };
    add_event(ctx, place, document_id, Ev { contact_id: Some(contact_id), action: LINK_WENT, device: Some(link_mark(token, "")), address: Some(link_mark(token, address)), ..Ev::default() }).await
}

async fn ended_links(db: &Db, place: &Place, recipients: &[Value]) -> Result<HashSet<String>, Error> {
    let open: Vec<(&Value, String)> = recipients.iter().filter(|r| st(r, "status") != "signed").filter_map(|r| s(r, "token").map(|token| (r, token))).collect();
    if open.is_empty() {
        return Ok(HashSet::new());
    }
    let documents = unique(open.iter().map(|(r, _)| st(r, "document_id")));
    let links: Vec<String> = open.iter().map(|(_, token)| link_mark(token, "")).collect();
    let went = sql_rows(
        db,
        "SELECT device, address FROM payments.document_events WHERE sub_account_id = $1 AND account_id = $2 AND document_id = ANY ($3::uuid[]) AND action = $4 AND device = ANY ($5::text[])",
        &with_place(place, vec![ids(&documents), Param::from(LINK_WENT), Param::array(&links)]),
    )
    .await?;
    if went.is_empty() {
        return Ok(HashSet::new());
    }
    let sent: Vec<SentLink> = open
        .iter()
        .map(|(r, token)| {
            let link = link_mark(token, "");
            SentLink { contact_id: st(r, "contact_id"), token: token.clone(), went: Some(went.iter().filter(|w| st(w, "device") == link).map(|w| st(w, "address")).collect()) }
        })
        .collect();
    let ended = links_gone(db, place, &sent).await?;
    Ok(open.into_iter().filter(|(_, token)| ended.contains(token)).map(|(r, _)| st(r, "id")).collect())
}

async fn shown_elsewhere(db: &Db, place: &Place, r: &Value) -> Result<bool, Error> {
    let Some(shown) = s(r, "shown_email").filter(|e| !e.is_empty() && !get(get(r, "sent_messages"), "email").is_null()) else { return Ok(false) };
    let contact_id = st(r, "contact_id");
    let Some(contact) = contact_info(db, place, Some(&contact_id)).await? else { return Ok(false) };
    let own: Vec<String> = held_addresses(db, place, &contact_id, "email").await?.into_iter().chain(contact.email).collect();
    Ok(held(&own, &shown, "email").is_none())
}

struct How<'a> {
    kind: &'a str,
    message: Option<&'a str>,
    reminder: Option<i64>,
}

async fn send_link(ctx: &Ctx, deps: &Deps, place: &Place, doc: &Value, r: &Value, channels: &[String], how: How<'_>, mut refused: Option<&mut Vec<String>>) -> Result<bool, Error> {
    let db = db_of(ctx)?;
    let rid = st(r, "id");
    let contact_id = st(r, "contact_id");
    let ended = ended_links(db, place, std::slice::from_ref(r)).await?.contains(&rid) || shown_elsewhere(db, place, r).await?;
    let token = match s(r, "token").filter(|_| !ended) {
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
        let look = document_look(business_name(db, place).await?, place_country(db, place).await?, place_language(db, place).await?);
        let title = st(doc, "title");
        let role = st(r, "role");
        Some(link_message(&look, how.kind, &LinkDoc { title: &title, role: &role, url: &url, last_day_ms: last_day_ms(doc), message: how.message }))
    };
    let doc_id = st(doc, "id");
    let picked = if channels.iter().any(|c| c == "email") { email_of(db, place, r).await? } else { None };
    let primary = if channels.is_empty() { None } else { contact_info(db, place, Some(&contact_id)).await? };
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
        if sent.stored {
            let went = if email { picked.clone().or_else(|| primary.as_ref()?.email.clone()) } else { primary.as_ref().and_then(|c| c.phone.clone()) };
            link_went(ctx, place, &doc_id, &contact_id, &token, went.as_deref()).await?;
            if let Some(went) = went.filter(|to| email && !s(r, "shown_email").is_some_and(|shown| shown.trim().eq_ignore_ascii_case(to.trim()))) {
                change_recipient(ctx, place, &rid, "shown_email = $4", vec![Param::from(js::slice(&went, 0, Some(320)))]).await?;
            }
        }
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
    Ok(stored || ended || get(r, "token").is_null() || st(r, "status") == "waiting")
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

async fn expires_at(db: &Db, place: &Place, row: &Value) -> Result<Option<i64>, Error> {
    let last = get(row, "expires_on");
    Ok(if last.is_null() { None } else { Some(start_of_day(&add_days(&day(last), 1), &place_zone(db, place).await?)) })
}

async fn keep_expiry(ctx: &Ctx, place: &Place, row: &Value) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let Some(at) = expires_at(db, place, row).await? else { return Ok(()) };
    let id = st(row, "id");
    let mut data = Map::new();
    data.insert("documentId".into(), json!(id));
    let event = ScheduledEventInput {
        record_kind: Some("document".into()),
        record_id: Some(id.clone()),
        data: Some(data),
        now: Some(ctx.now()),
        tool: Some(REMINDER_TOOL.into()),
        ..ScheduledEventInput::new(format!("payments.document-expiry:{id}"), EXPIRY_EVENT, at)
    };
    schedule_event(db, &event).await
}

async fn tell_expired(ctx: &Ctx, place: &Place, doc: &Value) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let recipients = recipients_of(db, place, &st(doc, "id")).await?;
    let last = day(get(doc, "expires_on"));
    let detail = format!("It could be signed until {}.", long_day(&last, place_country(db, place).await?.as_deref()));
    for r in in_turn(&recipients).into_iter().filter(|r| signs(r) && !["signed", "declined"].contains(&st(r, "status").as_str())) {
        let contact_id = st(r, "contact_id");
        document_event(ctx, "expired", doc, json!({ "contactId": contact_id }), json!({ "expiresOn": last, "attention": answered(doc, &contact_id, "did not sign", &detail) }));
    }
    Ok(())
}

async fn keep_reminder(ctx: &Ctx, place: &Place, row: &Value) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let Some(every) = get(row, "remind_every_days").as_i64() else { return Ok(()) };
    let doc_id = st(row, "id");
    let sent = reminded_count(db, place, &doc_id).await?;
    let at = ctx.now() + every * DAY_MS;
    if sent >= MAX_REMINDERS || expires_at(db, place, row).await?.is_some_and(|expires| at >= expires) {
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

async fn blanks_of(db: &Db, place: &Place, doc: &Value) -> Result<Vec<String>, Error> {
    fn walk(value: &Value, found: &mut Vec<String>) {
        match value {
            Value::Array(items) => items.iter().for_each(|v| walk(v, found)),
            Value::Object(o) => {
                if o.get("type").and_then(Value::as_str) == Some("field")
                    && let Some(path) = o.get("props").and_then(|p| p.get("path")).and_then(Value::as_str)
                {
                    found.push(path.to_owned());
                }
                o.values().for_each(|v| walk(v, found));
            }
            Value::String(text) => found.extend(merge_field_uses(text, MergeGrammar::default()).into_iter().filter(|u| u.fallback.is_none()).map(|u| u.field)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    walk(&shown_body(db, place, doc).await?, &mut found);
    let values = get(doc, "shown_values");
    let paths = found.iter().map(|path| js::trim(path).to_lowercase()).filter(|path| path.contains('.') && !path.starts_with("data.") && values.get(path).is_none());
    let paths = unique(paths.collect::<Vec<String>>());
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let defs = load_fields(db, place, None, LoadFields::default()).await?;
    let name = |path: &String| {
        let key = path.rsplit('.').next().unwrap_or(path);
        let kind = path.split('.').next().unwrap_or("contact");
        let own = |d: &&FieldDef| merge_key(&d.key) == merge_key(key);
        let def = defs.iter().filter(own).find(|d| d.kind == kind).or_else(|| defs.iter().find(own));
        def.map_or_else(|| field_label(&[], &key.replace('_', " ")), |d| d.name.clone())
    };
    Ok(unique(paths.iter().map(name).collect::<Vec<String>>()))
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

async fn render(ctx: &Ctx, of: &Value, own: Option<&Value>, records: &Map<String, Value>, data: Value, values: Option<&Value>, titled: bool) -> Result<Value, Error> {
    let mut input = json!({ "projectId": get(of, "project_id"), "version": get(of, "project_version"), "records": records, "data": data });
    if let Some(own) = own {
        input["document"] = own.clone();
    }
    if let Some(values) = values {
        input["values"] = values.clone();
    }
    if titled {
        input["title"] = get(of, "title").clone();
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

async fn never_daily(db: &Db, place: &Place, payment: &str, items: &[Value]) -> Result<(), Error> {
    for (i, item) in items.iter().enumerate().filter(|_| payment != "none") {
        let Some(price) = price_of(db, place, item).await?.filter(|p| st(p, "interval") == "day") else { continue };
        let why = format!("{} is paid by the day, and a document that takes payment can only have weekly, monthly, yearly and one-time prices. Pick another price, or sell it with a payment link.", st(&price, "name"));
        return Err(invalid(format!("items.{i}.priceId"), why).into());
    }
    Ok(())
}

async fn price_of(db: &Db, place: &Place, line: &Value) -> Result<Option<Value>, Error> {
    let Some(price_id) = s(line, "priceId") else { return Ok(None) };
    sql_one(
        db,
        "SELECT p.interval, p.every, p.payments, pr.name FROM payments.prices p
           JOIN payments.products pr ON pr.sub_account_id = p.sub_account_id AND pr.account_id = p.account_id AND pr.id = p.product_id
          WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.id = $3",
        &with_place(place, vec![Param::from(price_id)]),
    )
    .await
}

async fn mark_repeats(db: &Db, place: &Place, payment: &str, priced: &mut Value) -> Result<(), Error> {
    if payment == "none" {
        return Ok(());
    }
    let Some(lines) = priced["lines"].as_array_mut() else { return Ok(()) };
    for line in lines.iter_mut().filter(|l| n(l, "unitMicros") > 0) {
        if let Some(price) = price_of(db, place, line).await?.filter(|p| !get(p, "interval").is_null()) {
            line["repeats"] = json!({ "interval": price["interval"], "every": n(&price, "every").max(1), "payments": price["payments"] });
        }
    }
    Ok(())
}

fn repeats_said(language: &str, line: &Value, currency: &str) -> Option<String> {
    let repeats = get(line, "repeats");
    if repeats.is_null() {
        return None;
    }
    let mut price = every_said(language, money_said(language, n(line, "totalMicros"), currency), &json!({ "recurring": repeats }));
    if let Some(payments) = get(repeats, "payments").as_i64() {
        price = words(language, "server.receipt.firstOfPayments", &[("price", &price), ("count", &payments.to_string())]);
    }
    Some(words(language, if b(line, "optional") { "server.document.repeatsOptional" } else { "server.document.repeats" }, &[("price", &price)]))
}

fn billed_by(contact: &ContactInfo) -> &'static str {
    let has = |of: &Option<String>| of.as_deref().is_some_and(|v| !v.trim().is_empty());
    if !has(&contact.email) && has(&contact.phone) { "sms" } else { "email" }
}

async fn start_repeats(ctx: &Ctx, place: &Place, doc: &Value) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let shown = get(doc, "shown_lines");
    let repeating: Vec<Value> = taken(arr(shown, "lines")).into_iter().filter(|l| !get(l, "repeats").is_null()).collect();
    let Some(invoice_id) = s(doc, "invoice_id").filter(|_| !repeating.is_empty()) else { return Ok(()) };
    let Some(invoice) = invoice_row(db, place, &invoice_id, false).await? else { return Ok(()) };
    let contact = contact_info(db, place, Some(&st(&invoice, "contact_id"))).await?;
    let channel = contact.as_ref().map_or("email", billed_by);
    let zone = place_zone(db, place).await?;
    let starts_on = place_today(db, place, ctx.now()).await?;
    let mut rhythms: Vec<(Value, Vec<Value>)> = Vec::new();
    for line in repeating {
        let rhythm = get(&line, "repeats").clone();
        let billed = !b(&line, "takenLater");
        let key = json!([rhythm, billed]);
        match rhythms.iter_mut().find(|(k, _)| *k == key) {
            Some((_, lines)) => lines.push(line),
            None => rhythms.push((key, vec![line])),
        }
    }
    for (key, lines) in rhythms {
        let (rhythm, billed) = (&key[0], key[1] == true);
        insert_schedule(
            ctx,
            place,
            &json!({
                "contactId": get(&invoice, "contact_id"),
                "companyId": get(&invoice, "company_id"),
                "name": js::slice(&st(doc, "title"), 0, Some(100)),
                "interval": rhythm["interval"],
                "every": rhythm["every"],
                "count": rhythm["payments"],
                "startsOn": starts_on,
                "timeZone": zone,
                "channels": [channel],
                "issued": if billed { vec![invoice_id.clone()] } else { Vec::new() },
            }),
            &inputs_of(&lines, &st(shown, "currency")),
        )
        .await?;
    }
    Ok(())
}

async fn check_items(ctx: &Ctx, place: &Place, items: &[Value], gone: &[Value]) -> Result<Vec<Value>, Error> {
    if items.is_empty() {
        return Ok(Vec::new());
    }
    let db = db_of(ctx)?;
    let book = tax_book(db, place, TaxBookOptions::default()).await?;
    let priced = price_items(db, place, items, gone, &no_buyer(), &book).await?;
    several_to_pick(&priced.lines, "items")?;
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

async fn priced_for(ctx: &Ctx, deps: &Deps, place: &Place, of: &Value, company_id: Option<&str>, contact_id: Option<&str>) -> Result<Option<Value>, Error> {
    let items = arr(of, "items");
    if items.is_empty() {
        return Ok(None);
    }
    let db = db_of(ctx)?;
    let buyer = billed_buyer(db, place, company_id, contact_id).await?;
    let book = tax_book(db, place, TaxBookOptions { deps: Some(deps), ..TaxBookOptions::default() }).await?;
    Ok(Some(priced_json(&price_items(db, place, items, arr(of, "gone"), &buyer, &book).await?)))
}

struct Totals {
    lines: Vec<Value>,
    open: bool,
    subtotal: Value,
    discount: Value,
    discount_micros: f64,
    taxes: Vec<Value>,
    total: Value,
}

fn priced_totals(language: &str, priced: &Value) -> Totals {
    let all = arr(priced, "lines");
    let counted = taken(all);
    let open = choice_open(all);
    let currency = get(priced, "currency").clone();
    let m = |amount: f64| json!({ "amountMicros": json_num(amount), "currency": currency });
    let f = |v: &Value| crate::util::numf(v);
    let discount = f(get(priced, "discount"));
    let Listed { subtotal, tax_included } = listed(&counted, discount as i64, n(priced, "tax"), n(priced, "total"));
    Totals {
        lines: if open { all } else { counted.as_slice() }
            .iter()
            .map(|l| {
                let unit = f(get(l, "unitMicros"));
                json!({
                    "id": get(l, "id"),
                    "name": get(l, "description"),
                    "quantity": get(l, "quantity"),
                    "unitPrice": m(unit),
                    "amount": m(unit * f(get(l, "quantity"))),
                    "optional": open && b(l, "optional"),
                    "pickOne": open && b(l, "pickOne"),
                    "taxes": named_taxes(language, taxes_by_rate(std::slice::from_ref(l), &st(priced, "currency")), tax_included),
                    "total": m(f(get(l, "totalMicros"))),
                    "repeats": repeats_said(language, l, &st(priced, "currency")),
                })
            })
            .collect(),
        open,
        subtotal: m(subtotal as f64),
        discount: m(discount),
        discount_micros: discount,
        taxes: named_taxes(language, taxes_by_rate(&counted, &st(priced, "currency")), tax_included),
        total: m(f(get(priced, "total"))),
    }
}

fn priced_out(language: &str, priced: &Value) -> Value {
    let t = priced_totals(language, priced);
    json!({ "lines": t.lines, "totals": { "subtotal": t.subtotal, "discountTotal": t.discount, "taxes": t.taxes, "total": t.total } })
}

fn print_data(language: &str, priced: Option<&Value>) -> Map<String, Value> {
    let Some(priced) = priced else { return Map::new() };
    let t = priced_totals(language, priced);
    let mut totals = Map::new();
    totals.insert("subtotal".into(), t.subtotal);
    if t.discount_micros > 0.0 {
        totals.insert("discount".into(), t.discount);
    }
    totals.insert("taxes".into(), Value::Array(t.taxes));
    totals.insert("total".into(), t.total);
    let mut out = Map::new();
    let nothing_yet = t.open && t.lines.iter().all(|l| b(l, "optional"));
    let lines = t.lines.into_iter().map(|l| {
        let mut line = json!({ "name": l["name"], "quantity": l["quantity"], "unitPrice": l["unitPrice"], "amount": l["amount"] });
        let choice = b(&l, "optional").then(|| words(language, if b(&l, "pickOne") { "server.pdf.pickOne" } else { "server.pdf.optional" }, &[]));
        let below: Vec<String> = [choice, s(&l, "repeats")].into_iter().flatten().collect();
        if !below.is_empty() {
            line["description"] = json!(below.join(". "));
        }
        line
    });
    out.insert("lines".into(), Value::Array(lines.collect()));
    if !nothing_yet {
        out.insert("totals".into(), Value::Object(totals));
    }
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

fn own_words(doc: &Value) -> Option<&Value> {
    Some(get(doc, "body")).filter(|body| !body.is_null())
}

async fn shown_body(db: &Db, place: &Place, doc: &Value) -> Result<Value, Error> {
    if let Some(body) = own_words(doc) {
        return Ok(body.clone());
    }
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
    let language = place_language(db, place).await?;
    let the_business = words(language, "server.pdf.theBusiness", &[]);
    let signed_for = match &sender_role {
        None => String::new(),
        Some(_) => {
            let name = business_name(db, place).await?;
            if name.is_empty() { js::slice(&the_business, 0, Some(1)).to_lowercase() + &js::slice(&the_business, 1, None) } else { name }
        }
    };
    let business_text = if signed_for.is_empty() {
        the_business.clone()
    } else {
        words(language, if person.is_empty() { "server.pdf.signedFor" } else { "server.pdf.signedForBy" }, &[("business", &signed_for), ("name", &person)])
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
                        the_business.clone()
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
    events_out.push(json!({ "at": iso_ms(completed_at), "who": the_business, "action": "completed" }));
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

fn answered(doc: &Value, contact_id: &str, did: &str, detail: &str) -> Value {
    contact_news(MODULE, contact_id, format!("{{about}} {did} {}", st(doc, "title")), detail.to_owned(), Some(["document", &st(doc, "id"), "payments.documents.send"]))
}

async fn with_choice(ctx: &Ctx, place: &Place, doc: &Value, recipients: &[Value], r: &Value, asked: Option<&[Value]>) -> Result<Value, Error> {
    let shown = get(doc, "shown_lines");
    let lines = arr(shown, "lines");
    if !choice_open(lines) || !chooses(recipients, r) {
        let took = |id: &Value| lines.iter().any(|l| b(l, "optional") && counts(l) && get(l, "id") == id);
        let same = asked.is_none_or(|asked| asked.iter().all(took) && lines.iter().filter(|l| b(l, "optional") && counts(l)).count() == asked.len());
        return if same { Ok(doc.clone()) } else { Err(invalid("optionalLineIds", "Another signer chose the items first. Look at the document again before you sign.").into()) };
    }
    let mut lines = choose(lines, asked.unwrap_or_default(), "sign", "document")?;
    if !get(doc, "invoice_id").is_null() {
        lines.iter_mut().filter(|l| b(l, "optional") && counts(l)).for_each(|l| l["takenLater"] = json!(true));
    }
    if st(doc, "payment") != "none" && !lines.iter().any(counts) {
        return Err(invalid("optionalLineIds", "Choose at least one item to sign this document.").into());
    }
    let priced = priced_json(&totals(&lines, &st(shown, "currency"))?);
    change_document(ctx, place, &st(doc, "id"), "shown_lines = $4, shown_sha256 = NULL", vec![Param::from(stringify(&priced))]).await
}

async fn with_paper(ctx: &Ctx, place: &Place, doc: &Value) -> Result<Value, Error> {
    if !get(doc, "shown_sha256").is_null() {
        return Ok(doc.clone());
    }
    let shown = render(ctx, doc, own_words(doc), &Map::new(), Value::Object(print_data(place_language(db_of(ctx)?, place).await?, Some(get(doc, "shown_lines")))), Some(get(doc, "shown_values")), true).await?;
    let bytes = bytes_of(&st(&shown, "pdfBase64"));
    change_document(ctx, place, &st(doc, "id"), "shown_pdf = $4, shown_sha256 = $5", vec![Param::bytea(&bytes), Param::from(sha256(&bytes))]).await
}

async fn finish(ctx: &Ctx, deps: &Deps, place: &Place, doc: &Value, recipients: &[Value]) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let doc = &with_paper(ctx, place, doc).await?;
    let doc_id = st(doc, "id");
    let first_signer = recipients.iter().find(|r| signs(r)).map(|r| st(r, "contact_id"));
    let lines = match get(doc, "shown_lines") {
        Value::Null => priced_for(ctx, deps, place, doc, None, first_signer.as_deref()).await?,
        shown => Some(shown.clone()),
    };
    let mut data = print_data(place_language(db, place).await?, lines.as_ref());
    data.insert("signatures".into(), Value::Object(signatures_of(&shown_body(db, place, doc).await?, recipients, Some(doc))));
    data.insert("fields".into(), Value::Object(fills_of(recipients, Some(doc))));
    data.insert("certificate".into(), certificate_of(db, place, doc, recipients, ctx.now()).await?);
    let shown_values = get(doc, "shown_values");
    let out = if shown_values.is_null() {
        let records = records_for(ctx, place, first_signer.as_deref(), s(doc, "record_id").as_deref()).await?;
        render(ctx, doc, own_words(doc), &records, Value::Object(data), None, true).await?
    } else {
        render(ctx, doc, own_words(doc), &Map::new(), Value::Object(data), Some(shown_values), true).await?
    };
    let bytes = bytes_of(&st(&out, "pdfBase64"));
    let completed = change_document(
        ctx,
        place,
        &doc_id,
        "status = 'completed', signed_pdf = $4, sha256 = $5, completed_at = $6",
        vec![Param::bytea(&bytes), Param::from(sha256(&bytes)), Param::from(iso_ms(ctx.now()))],
    )
    .await?;
    add_event(ctx, place, &doc_id, Ev { contact_id: None, action: "completed", seen: Some(sha256(&bytes)), ..Ev::default() }).await?;
    cancel_events(db, &reminder_key(&doc_id)).await?;
    let ids = |of: &dyn Fn(&&Value) -> bool| recipients.iter().filter(of).map(|r| st(r, "contact_id")).collect::<Vec<_>>();
    document_event(ctx, "completed", doc, json!({ "contactId": first_signer, "contactIds": ids(&|_| true), "signerIds": ids(&|r| signs(r)) }), json!({}));
    let links = page_links(deps, place).await?;
    let look = if recipients.iter().any(|r| !get(r, "token").is_null()) { Some(document_look(business_name(db, place).await?, place_country(db, place).await?, place_language(db, place).await?)) } else { None };
    let title = st(doc, "title");
    let named: String = title.replace(['/', '\\'], "-").chars().take(100).collect();
    let signed = pdf_attached(DOCUMENT_PDF, doc_id.clone(), format!("{} (signed).pdf", named.trim_end()), bytes);
    let today = place_today(db, place, ctx.now()).await?;
    let ended = ended_links(db, place, recipients).await?;
    for r in recipients {
        let (Some(mut token), Some(look)) = (s(r, "token"), look.as_ref()) else { continue };
        if ended.contains(&st(r, "id")) {
            token = new_token(db).await?;
            change_recipient(ctx, place, &st(r, "id"), "token = $4", vec![Param::from(token.as_str())]).await?;
        }
        let built = completed_message(look, &title, &links.document(&token), &today);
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
    let mut billed = completed;
    if st(doc, "payment") == "invoice-after" && !arr(doc, "items").is_empty() && get(doc, "invoice_id").is_null()
        && let Some(customer) = recipients.iter().find(|r| st(r, "role") == "signer").map(|r| st(r, "contact_id")).or(first_signer)
    {
        billed = with_invoice(ctx, deps, place, &billed, &customer, "draft").await?;
        let invoice = match s(&billed, "invoice_id") {
            None => None,
            Some(invoice_id) => invoice_row(db, place, &invoice_id, false).await?,
        };
        let contact = contact_info(db, place, Some(&customer)).await?;
        if let (Some(invoice), Some(contact)) = (invoice, contact) {
            let takes = sales_account(db, place).await?.map_or(Value::Null, |a| get(&a, "id").clone());
            let channels = [billed_by(&contact)];
            let sent = send_invoice(ctx, place, &links, &today, &json!({ "row": invoice, "name": contact.name, "email": contact.email, "phone": contact.phone, "takes": takes }), &channels, None).await?;
            if let Some(why) = why_unsent(&sent) {
                tell_unsent(ctx, "invoice", &invoice, &contact.name, &why, &channels, None);
            }
        }
    }
    start_repeats(ctx, place, &billed).await
}

async fn paid_for(db: &Db, place: &Place, doc: &Value) -> Result<bool, Error> {
    let Some(invoice_id) = s(doc, "invoice_id") else { return Ok(false) };
    let invoice = invoice_row(db, place, &invoice_id, false).await?;
    Ok(invoice.is_some_and(|i| st(&i, "state") != "void" && num(get(&i, "paid_micros")) >= num(get(&i, "total_micros"))))
}

async fn document_prices(ctx: &Ctx, deps: &Deps, place: &Place, doc: &Value, contact_id: &str, settings: &Value, account: Option<&Value>) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    if !get(doc, "shown_lines").is_null() {
        let mut priced = get(doc, "shown_lines").clone();
        let mut lines = taken(arr(&priced, "lines"));
        lines.iter_mut().filter_map(Value::as_object_mut).for_each(|l| l.retain(|key, _| key != "repeats" && key != "takenLater"));
        priced["lines"] = json!(lines);
        return Ok(priced);
    }
    let buyer = contact_buyer(db, place, Some(contact_id)).await?;
    let account_id = account.and_then(|a| s(a, "id"));
    let book = tax_book(db, place, TaxBookOptions { settings: Some(settings), deps: Some(deps), payment_account_id: Some(account_id.as_deref()).flatten(), automatic: None }).await?;
    Ok(priced_json(&price_lines(db, place, arr(doc, "items"), &buyer, &book, "items", None, None).await?))
}

async fn charged_on_sign(ctx: &Ctx, deps: &Deps, place: &Place, r: &Value, doc: &Value) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    if let Some(invoice_id) = s(doc, "invoice_id") {
        let today = place_today(db, place, ctx.now()).await?;
        return Ok(invoice_row(db, place, &invoice_id, false).await?.map_or(Value::Null, |i| money(asked_now(&i, &today), &st(&i, "currency"))));
    }
    let settings = settings_of(db, place, false).await?;
    let priced = document_prices(ctx, deps, place, doc, &st(r, "contact_id"), &settings, sales_account(db, place).await?.as_ref()).await?;
    Ok(money(n(&priced, "total"), &st(&priced, "currency")))
}

async fn with_invoice(ctx: &Ctx, deps: &Deps, place: &Place, doc: &Value, contact_id: &str, state: &str) -> Result<Value, Error> {
    if !get(doc, "invoice_id").is_null() {
        return Ok(doc.clone());
    }
    let db = db_of(ctx)?;
    let settings = settings_of(db, place, false).await?;
    let account = sales_account(db, place).await?;
    let priced = document_prices(ctx, deps, place, doc, contact_id, &settings, account.as_ref()).await?;
    let issued_on = place_today(db, place, ctx.now()).await?;
    let offered = methods_of(deps, account.as_ref()).await?;
    let methods: Vec<Value> = arr(get(&settings, "methods"), "invoices").iter().filter(|m| m.as_str().is_some_and(|m| offered.iter().any(|o| o == m))).cloned().collect();
    let invoice = insert_invoice(
        ctx,
        place,
        &json!({
            "contactId": contact_id,
            "companyId": s(doc, "record_id").filter(|_| st(doc, "record_kind") == "company"),
            "priced": priced,
            "issuedOn": issued_on,
            "dueOn": add_days(&issued_on, if state == "draft" { due_days_of(&settings) } else { 0 }),
            "allowPartial": state == "draft" && partial_allowed(&settings),
            "methods": methods,
            "account": account.unwrap_or(Value::Null),
            "kind": "invoice",
            "state": state,
        }),
    )
    .await?;
    change_document(ctx, place, &st(doc, "id"), "invoice_id = $4", vec![Param::from(get(&invoice, "id"))]).await
}

async fn pay_invoice(ctx: &Ctx, deps: &Deps, place: &Place, doc: &Value, card: &str, confirm: &Value, invoice_saved: bool) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let invoice = match s(doc, "invoice_id") {
        None => None,
        Some(invoice_id) => invoice_row(db, place, &invoice_id, true).await?,
    };
    let Some(invoice) = invoice else { return Ok(json!({ "paid": false, "reason": "This document has no invoice to pay.", "payment": null })) };
    let asked = money(asked_now(&invoice, &place_today(db, place, ctx.now()).await?), &st(&invoice, "currency"));
    if !confirm.is_null() && (n(confirm, "amountMicros") != n(&asked, "amountMicros") || get(confirm, "currency") != get(&asked, "currency")) {
        return Err(invalid("confirmAmount", format!("The amount changed: it is now {}. Check it before paying.", format(n(&asked, "amountMicros"), &st(&asked, "currency")))).into());
    }
    match pay_invoice_row(ctx, deps, place, &invoice, &json!({ "method": "card", "card": card, "invoiceSaved": invoice_saved })).await {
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
        (Some(r), Some(doc)) if ended_links(db, place, std::slice::from_ref(&r)).await?.is_empty() => Ok((r, doc)),
        _ => Err(not_found().into()),
    }
}

fn closed(doc: &Value, today: &str) -> Option<String> {
    match status_of(doc, today).as_str() {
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

async fn signing_card(ctx: &Ctx, deps: &Deps, place: &Place, r: &Value, doc: &Value) -> Result<Option<CardAsk>, Error> {
    if st(doc, "payment") != "on-sign" || arr(doc, "items").is_empty() || st(r, "role") == "viewer" || st(doc, "status") == "completed" {
        return Ok(None);
    }
    let db = db_of(ctx)?;
    if closed(doc, &place_today(db, place, ctx.now()).await?).is_some() {
        return Ok(None);
    }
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
    let idempotency_key = format!("document-page:{}:{customer}", st(doc, "id"));
    let request = CardSetupRequest { provider_account_id: st(&account, "provider_account_id"), customer, idempotency_key };
    Ok(Some((provider_of(deps, &st(&account, "provider")).await?, request)))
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
    let today = place_today(db, place, ctx.now()).await?;
    let document = document_out(ctx, deps, place, &today, doc, false, false).await?;
    let me_id = st(&me, "id");
    let your_turn = in_turn(&recipients).iter().any(|x| st(x, "id") == me_id) && st(&me, "status") != "signed";
    let shown_lines = get(doc, "shown_lines");
    let closed = closed(doc, &today);
    let choosing = your_turn && closed.is_none() && choice_open(arr(shown_lines, "lines")) && chooses(&recipients, &me);
    let contact = contact_info(db, place, Some(&st(&me, "contact_id"))).await?;
    let emailed = contact.as_ref().and_then(|c| c.email.as_deref()).is_some_and(|e| !e.trim().is_empty()) || email_of(db, place, &me).await?.is_some();
    let name = s(&me, "shown_name").or(contact.map(|c| c.name)).unwrap_or_default();
    let content = match content {
        None => Value::Null,
        Some(content) => inline_images(deps, &content).await?,
    };
    let pay_url = match invoice.as_ref().filter(|i| st(i, "state") != "void" && due_of(i) > 0) {
        None => Value::Null,
        Some(invoice) => json!(page_links(deps, place).await?.invoice(&st(invoice, "pay_token"))),
    };
    let paid = invoice.as_ref().map(|i| (n(i, "paid_micros") - refunded_of(i), st(i, "currency"))).filter(|(amount, _)| *amount > 0);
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
            "chooses": choosing,
            "emailed": emailed,
        }),
    );
    out.insert("closed".into(), json!(closed));
    out.insert("content".into(), content);
    out.insert("signingFields".into(), fillables_json(fillables_in(&body)));
    out.insert("priced".into(), if shown_lines.is_null() { Value::Null } else { priced_out(place_language(db, place).await?, shown_lines) });
    out.insert("filled".into(), Value::Object(fills_of(&recipients, Some(doc))));
    out.insert("pdfBase64".into(), json!(bytes.as_deref().map(base64_of)));
    out.insert("pdfSha256".into(), if completed { get(doc, "sha256").clone() } else { get(doc, "shown_sha256").clone() });
    out.insert("payUrl".into(), pay_url);
    out.insert("paid".into(), paid.map_or(Value::Null, |(amount, currency)| money(amount, &currency)));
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
    out.insert("paid".into(), page.remove("paid").unwrap_or(Value::Null));
    out.insert("payment".into(), payment);
    Ok(Value::Object(out))
}

async fn fresh_recipient(db: &Db, place: &Place, recipient_id: &str) -> Result<Option<Value>, Error> {
    sql_one(db, "SELECT * FROM payments.document_recipients WHERE sub_account_id = $1 AND account_id = $2 AND id = $3", &with_place(place, vec![Param::from(recipient_id)])).await
}

async fn template_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    template_made(input, &[], ctx).await
}

async fn template_made(input: Value, gone: &[Value], ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    if st(&input, "payment") != "none" && arr(&input, "items").is_empty() {
        return Err(invalid("items", "A template that takes payment needs at least one item to sell.").into());
    }
    never_daily(db, &place, &st(&input, "payment"), arr(&input, "items")).await?;
    let items = check_items(&ctx, &place, arr(&input, "items"), gone).await?;
    let body = get(&input, "body");
    let project = builder(&ctx, BUILDER_CREATE, json!({ "name": get(&input, "title"), "kind": "print", "pages": [{ "path": "index", "document": body }] }), "body").await?;
    refuse_unknown(&render(&ctx, &json!({ "project_id": project["id"], "project_version": project["version"] }), None, &Map::new(), json!({}), None, false).await?)?;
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
    never_daily(db, &place, &payment, &given_items).await?;
    let items = check_items(&ctx, &place, &given_items, arr(&row, "gone")).await?;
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
            refuse_unknown(&render(&ctx, &json!({ "project_id": row["project_id"], "project_version": project_version }), None, &Map::new(), json!({}), None, false).await?)?;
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
    let made = json!({ "title": title, "body": get(&row, "body"), "items": get(&row, "items"), "payment": get(&row, "payment") });
    template_made(made, arr(&row, "gone"), ctx).await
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
    let mut row = row;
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
        row["project_version"] = get(&found, "project_version").clone();
    }
    let contact_id = s(&input, "contactId");
    if let Some(contact_id) = &contact_id {
        visible_contact_or_missing(&ctx, &place, contact_id, "contact", false).await?;
    }
    let records = records_for(&ctx, &place, contact_id.as_deref(), s(&input, "recordId").as_deref()).await?;
    let mut priced = priced_for(&ctx, &deps, &place, &row, records.get("company").and_then(Value::as_str), contact_id.as_deref()).await?;
    if let Some(priced) = &mut priced {
        mark_repeats(db, &place, &st(&row, "payment"), priced).await?;
    }
    let out = render(&ctx, &row, None, &records, Value::Object(print_data(place_language(db, &place).await?, priced.as_ref())), None, true).await?;
    Ok(json!({ "pdfBase64": get(&out, "pdfBase64"), "pages": get(&out, "pages"), "fields": get(&out, "fields") }))
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    document_made(input, None, ctx).await
}

async fn document_made(input: Value, copied: Option<&Value>, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let mut template = template_of(db, &place, &st(&input, "templateId"), false).await?.ok_or_else(not_found)?;
    let was = copied.filter(|of| own_words(of).is_some_and(|body| body.get("body").is_some()) || !arr(of, "gone").is_empty() || !arr(&template, "gone").is_empty());
    if let Some(was) = was {
        template["items"] = get(was, "items").clone();
        template["payment"] = get(was, "payment").clone();
    }
    template["gone"] = was.map_or(Value::Null, |was| get(was, "gone").clone());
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
    let emails = check_recipients(&ctx, &place, &recipients).await?;
    let today = place_today(db, &place, ctx.now()).await?;
    let business_role = s(&input, "businessRole");
    let expires_on = still_to_come(&input, &today)?;
    never_daily(db, &place, &st(&template, "payment"), arr(&template, "items")).await?;
    let Drawn { roles, priced, bytes, values, record_kind } = draw_up(&ctx, &deps, &place, &template, None, &recipients, record_id.as_deref(), business_role.as_deref()).await?;
    let document_id = madops_base::ids::new_id();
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
                opt(record_id),
                opt(expires_on),
                Param::from(stringify(get(&template, "items"))),
                Param::from(get(&template, "payment")),
                Param::bytea(&bytes),
                Param::from(sha256(&bytes)),
                opt(priced.as_ref().map(stringify)),
                Param::from(stringify(&values)),
                opt(get(&input, "remindEveryDays").as_i64()),
                opt(business_role),
            ],
        ),
    )
    .await?;
    log_row(&ctx, "document", &RowPlace::from(&place), &document_id, None).await?;
    for (r, email) in recipients.iter().zip(emails) {
        add_recipient(&ctx, &place, &document_id, r, role_of(&roles, r), email).await?;
    }
    add_event(&ctx, &place, &document_id, Ev { contact_id: None, action: "created", ..Ev::default() }).await?;
    let row = document_of(db, &place, &document_id, false).await?.ok_or_else(not_found)?;
    let links = links_for(&ctx, &place).await?;
    document_out(&ctx, &deps, &place, &today, &row, links, false).await
}

fn still_to_come(input: &Value, today: &str) -> Result<Option<String>, ToolError> {
    let expires_on = s(input, "expiresOn");
    if expires_on.as_deref().is_some_and(|day| day < today) {
        return Err(invalid("expiresOn", "The last day to sign is already past."));
    }
    Ok(expires_on)
}

async fn check_recipients(ctx: &Ctx, place: &Place, recipients: &[Value]) -> Result<Vec<Option<String>>, Error> {
    let mut named: HashSet<String> = HashSet::new();
    let mut emails: Vec<Option<String>> = Vec::new();
    for (i, r) in recipients.iter().enumerate() {
        let contact_id = st(r, "contactId");
        if !named.insert(contact_id.clone()) {
            return Err(invalid(format!("recipients.{i}.contactId"), "This Contact is a recipient already.").into());
        }
        visible_contact_or_missing(ctx, place, &contact_id, "contact", false).await?;
        emails.push(match s(r, "email") {
            Some(asked) => Some(chosen_address(ctx, place, &contact_id, "email", &asked, &format!("recipients.{i}.email")).await?),
            None => None,
        });
    }
    Ok(emails)
}

struct Drawn {
    roles: Vec<(String, String)>,
    priced: Option<Value>,
    bytes: Vec<u8>,
    values: Value,
    record_kind: Option<String>,
}

async fn draw_up(ctx: &Ctx, deps: &Deps, place: &Place, of: &Value, own: Option<&Value>, recipients: &[Value], record_id: Option<&str>, business_role: Option<&str>) -> Result<Drawn, Error> {
    if !recipients.iter().any(signs) {
        return Err(invalid("recipients", "A document needs at least one signer or approver.").into());
    }
    let roles = roles_of(own.unwrap_or_else(|| get(of, "body")));
    if let Some(business_role) = business_role {
        if !roles.iter().any(|r| r == business_role) {
            let listed = if roles.is_empty() { "none".to_owned() } else { roles.join(", ") };
            return Err(invalid("businessRole", format!("This template has no role \"{business_role}\". Its roles are: {listed}.")).into());
        }
        if recipients.iter().any(|r| s(r, "as").as_deref() == Some(business_role)) {
            return Err(invalid("businessRole", format!("A recipient fills \"{business_role}\" already; the business fills another role.")).into());
        }
    }
    let open_roles: Vec<String> = roles.into_iter().filter(|r| Some(r.as_str()) != business_role).collect();
    let roles = assign_roles(&open_roles, recipients)?;
    let mut signing: Vec<(usize, &Value)> = recipients.iter().enumerate().filter(|(_, r)| signs(r)).collect();
    signing.sort_by_key(|(i, r)| (get(r, "order").as_i64().unwrap_or(-1), *i));
    let first_signer = signing.first().map(|(_, r)| st(r, "contactId"));
    let records = records_for(ctx, place, first_signer.as_deref(), record_id).await?;
    let mut priced = priced_for(ctx, deps, place, of, records.get("company").and_then(Value::as_str), first_signer.as_deref()).await?;
    if let Some(priced) = &mut priced {
        mark_repeats(db_of(ctx)?, place, &st(of, "payment"), priced).await?;
    }
    let shown = render(ctx, of, own, &records, Value::Object(print_data(place_language(db_of(ctx)?, place).await?, priced.as_ref())), None, true).await?;
    if own.is_some() {
        refuse_unknown(&shown)?;
    }
    let record_kind = record_id.and_then(|_| records.keys().find(|k| *k != "contact").cloned());
    Ok(Drawn { roles, priced, bytes: bytes_of(&st(&shown, "pdfBase64")), values: get(&shown, "values").clone(), record_kind })
}

fn role_of(roles: &[(String, String)], r: &Value) -> Option<String> {
    let contact_id = st(r, "contactId");
    roles.iter().find(|(c, _)| *c == contact_id).map(|(_, role)| role.clone())
}

async fn add_recipient(ctx: &Ctx, place: &Place, document_id: &str, r: &Value, field_role: Option<String>, email: Option<String>) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let rid = madops_base::ids::new_id();
    let contact_id = st(r, "contactId");
    let who = contact_info(db, place, Some(&contact_id)).await?;
    let shown_email = email.as_deref().or_else(|| who.as_ref().and_then(|w| w.email.as_deref())).unwrap_or("");
    db.query(
        "INSERT INTO payments.document_recipients (sub_account_id, account_id, id, document_id, contact_id, role, sign_order, status, field_role, shown_name, shown_email)
           VALUES ($1, $2, $3, $4, $5, $6, $7, 'waiting', $8, $9, $10)",
        &with_place(
            place,
            vec![
                Param::from(rid.as_str()),
                Param::from(document_id),
                Param::from(contact_id.as_str()),
                Param::from(get(r, "role")),
                opt(get(r, "order").as_i64()),
                opt(field_role),
                Param::from(js::slice(who.as_ref().map_or("", |w| w.name.as_str()), 0, Some(200))),
                Param::from(js::slice(shown_email, 0, Some(320))),
            ],
        ),
    )
    .await?;
    log_row(ctx, "document-recipient", &RowPlace::from(place), &rid, None).await?;
    Ok(())
}

fn recipient_given(r: &Value) -> Value {
    let mut one = json!({ "contactId": get(r, "contact_id"), "role": get(r, "role") });
    for (key, column) in [("order", "sign_order"), ("as", "field_role")] {
        if !get(r, column).is_null() {
            one[key] = get(r, column).clone();
        }
    }
    one
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let also: Vec<Option<String>> = arr(&input, "recipients").iter().map(|r| s(r, "contactId")).chain(std::iter::once(s(&input, "recordId"))).collect();
    let mut row = locked_document(&ctx, &place, &st(&input, "id"), &also).await?;
    keep_items(db, &place, &mut row, true).await?;
    let today = place_today(db, &place, ctx.now()).await?;
    if st(&row, "status") != "draft" {
        return Err(invalid("id", format!("Only a draft can be changed, and this document is {}. Copy it to change it.", status_of(&row, &today))).into());
    }
    if !get(&row, "sender_signed_at").is_null() {
        return Err(invalid("id", "The business already signed this draft, so it stays as it was signed. Copy it to change it.").into());
    }
    let had = recipients_of(db, &place, &st(&row, "id")).await?;
    let words = shown_body(db, &place, &row).await?;
    let body = input.get("body").unwrap_or(&words).clone();
    let title = s(&input, "title").unwrap_or_else(|| st(&row, "title"));
    let items = match input.get("items").and_then(Value::as_array) {
        Some(items) => check_items(&ctx, &place, items, arr(&row, "gone")).await?,
        None => arr(&row, "items").to_vec(),
    };
    let payment = s(&input, "payment").unwrap_or_else(|| st(&row, "payment"));
    if payment != "none" && items.is_empty() {
        return Err(invalid("items", "A document that takes payment needs at least one item to sell.").into());
    }
    let items = Value::Array(items);
    let reworded = title != st(&row, "title") || !same_value(&body, &words) || !same_value(&items, get(&row, "items")) || payment != st(&row, "payment");
    let own = (reworded || !get(&row, "body").is_null()).then_some(&body);
    let roles = roles_of(&body);
    let business_role = match input.get("businessRole") {
        Some(role) => role.as_str().map(str::to_owned),
        None => s(&row, "sender_role").filter(|role| roles.contains(role)),
    };
    let recipients: Vec<Value> = match input.get("recipients").and_then(Value::as_array) {
        Some(asked) => asked.clone(),
        None => had
            .iter()
            .map(|r| {
                let mut one = recipient_given(r);
                if let Some(fields) = one.as_object_mut()
                    && s(r, "field_role").is_some_and(|role| !roles.contains(&role) || Some(&role) == business_role.as_ref())
                {
                    fields.remove("as");
                }
                one
            })
            .collect(),
    };
    let emails = check_recipients(&ctx, &place, &recipients).await?;
    let record_id = if input.get("recordId").is_some() { s(&input, "recordId") } else { s(&row, "record_id") };
    let expires_on = if input.get("expiresOn").is_some() { still_to_come(&input, &today)? } else { Some(get(&row, "expires_on")).filter(|d| !d.is_null()).map(day) };
    let remind = input.get("remindEveryDays").unwrap_or_else(|| get(&row, "remind_every_days")).as_i64();
    let mut of = row.clone();
    of["title"] = json!(title);
    of["items"] = items.clone();
    of["payment"] = json!(payment);
    never_daily(db, &place, &payment, arr(&of, "items")).await?;
    let Drawn { roles, priced, bytes, values, record_kind } = draw_up(&ctx, &deps, &place, &of, Some(&body), &recipients, record_id.as_deref(), business_role.as_deref()).await?;
    let lines_of = |priced: Option<&Value>| Value::Object(print_data("en", priced));
    let mut wrote = reworded
        || record_id != s(&row, "record_id")
        || expires_on != Some(get(&row, "expires_on")).filter(|d| !d.is_null()).map(day)
        || remind != get(&row, "remind_every_days").as_i64()
        || business_role != s(&row, "sender_role")
        || !same_value(&values, get(&row, "shown_values"))
        || !same_value(&lines_of(priced.as_ref()), &lines_of(Some(get(&row, "shown_lines")).filter(|l| !l.is_null())));
    let doc_id = st(&row, "id");
    if wrote {
        change_document(
            &ctx,
            &place,
            &doc_id,
            "title = $4, body = $5, items = $6, payment = $7, record_kind = $8, record_id = $9, expires_on = $10, remind_every_days = $11, sender_role = $12, shown_pdf = $13, shown_sha256 = $14, shown_lines = $15, shown_values = $16",
            vec![
                Param::from(title.as_str()),
                opt(own.map(stringify)),
                Param::from(stringify(&items)),
                Param::from(payment.as_str()),
                opt(record_kind),
                opt(record_id),
                opt(expires_on),
                opt(remind),
                opt(business_role),
                Param::bytea(&bytes),
                Param::from(sha256(&bytes)),
                opt(priced.as_ref().map(stringify)),
                Param::from(stringify(&values)),
            ],
        )
        .await?;
    }
    for r in had.iter().filter(|r| !recipients.iter().any(|x| st(x, "contactId") == st(r, "contact_id"))) {
        change_recipient(&ctx, &place, &st(r, "id"), "contact_id = id, shown_name = NULL, shown_email = NULL, deleted_at = clock_timestamp()", vec![]).await?;
        wrote = true;
    }
    for (asked, email) in recipients.iter().zip(emails) {
        let role = role_of(&roles, asked);
        let Some(r) = had.iter().find(|r| st(r, "contact_id") == st(asked, "contactId")) else {
            add_recipient(&ctx, &place, &doc_id, asked, role, email).await?;
            wrote = true;
            continue;
        };
        let email = email.or_else(|| s(r, "shown_email"));
        if get(asked, "role") == get(r, "role") && get(asked, "order").as_i64() == get(r, "sign_order").as_i64() && role == s(r, "field_role") && email == s(r, "shown_email") {
            continue;
        }
        change_recipient(
            &ctx,
            &place,
            &st(r, "id"),
            "role = $4, sign_order = $5, field_role = $6, shown_email = $7",
            vec![Param::from(get(asked, "role")), opt(get(asked, "order").as_i64()), opt(role), opt(email)],
        )
        .await?;
        wrote = true;
    }
    let row = document_of(db, &place, &doc_id, false).await?.ok_or_else(not_found)?;
    let links = links_for(&ctx, &place).await?;
    let mut out = document_out(&ctx, &deps, &place, &today, &row, links, false).await?;
    out["draft"] = draft_of(db, &place, &row).await?;
    Ok(if wrote { out } else { kept(&ctx, out) })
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
    let today = place_today(db, &place, ctx.now()).await?;
    let mut docs: Vec<Value> = Vec::new();
    for (i, document_id) in document_ids.iter().enumerate() {
        let row = visible_document(&ctx, &place, document_id, true).await?;
        let status = status_of(&row, &today);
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
        if st(doc, "status") == "draft" {
            keep_reminder(&ctx, &place, &row).await?;
            keep_expiry(&ctx, &place, &row).await?;
        }
        let turn_ids: Vec<String> = turn.iter().map(|t| st(t, "id")).collect();
        for r in &recipients {
            if !turn_ids.contains(&st(r, "id")) && st(r, "status") == "waiting" {
                wrote = give_link(&ctx, &place, r).await? || wrote;
            }
        }
        out.push(document_out(&ctx, &deps, &place, &today, &row, true, false).await?);
    }
    let result = json!({ "documents": out });
    Ok(if wrote { result } else { kept(&ctx, result) })
}

async fn withdraw(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let row = visible_document(&ctx, &place, &st(&input, "id"), true).await?;
    let today = place_today(db, &place, ctx.now()).await?;
    let status = st(&row, "status");
    if status == "withdrawn" {
        return Ok(kept(&ctx, document_out(&ctx, &deps, &place, &today, &row, true, false).await?));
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
        let look = if told.is_empty() { None } else { Some(document_look(business_name(db, &place).await?, place_country(db, &place).await?, place_language(db, &place).await?)) };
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
    document_out(&ctx, &deps, &place, &today, &changed, true, false).await
}

async fn remind(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let row = visible_document(&ctx, &place, &st(&input, "id"), true).await?;
    let today = place_today(db_of(&ctx)?, &place, ctx.now()).await?;
    let status = status_of(&row, &today);
    if status != "sent" {
        return Err(invalid(
            "id",
            if status == "awaiting-payment" { "Everyone signed this document; it waits only for payment.".to_owned() } else { format!("This document is {status}, so there is no one to remind.") },
        )
        .into());
    }
    let reminded = remind_due(&ctx, &deps, &place, &row).await?;
    let out = json!({ "document": document_out(&ctx, &deps, &place, &today, &row, true, false).await?, "reminded": reminded });
    Ok(if reminded == 0 { kept(&ctx, out) } else { out })
}

async fn reminders_run(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let document_id = get(get(&input, "data"), "documentId").as_str().map(str::to_owned);
    let place_ref = &place;
    let (due, row) = due_under(&ctx, &place, &st(&input, "eventId"), "document", document_id.as_deref(), move |did: String| async move { document_of(db, place_ref, &did, true).await }).await?;
    let today = place_today(db, &place, ctx.now()).await?;
    let expiry = st(&input, "type") == EXPIRY_EVENT;
    let none = || Ok(kept(&ctx, json!({ "reminded": 0 })));
    let Some(row) = row.filter(|_| due) else { return none() };
    match (status_of(&row, &today).as_str(), expiry) {
        ("sent", false) => {}
        ("sent", true) => {
            keep_expiry(&ctx, &place, &row).await?;
            return none();
        }
        ("expired", true) => {
            tell_expired(&ctx, &place, &row).await?;
            return Ok(json!({ "reminded": 0 }));
        }
        _ => return none(),
    }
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
    let today = place_today(db, &place, ctx.now()).await?;
    if !get(&row, "sender_signed_at").is_null() {
        return Ok(kept(&ctx, document_out(&ctx, &deps, &place, &today, &row, true, false).await?));
    }
    let status = st(&row, "status");
    if let Some(why) = closed(&row, &today)
        && status != "draft"
    {
        return Err(invalid("id", why).into());
    }
    if status == "completed" {
        return Err(invalid("id", "This document is completed already.").into());
    }
    let signature = get(&input, "signature");
    let (_, value) = signature_given(signature)?;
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
    signed.insert("value".into(), json!(value));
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
    document_out(&ctx, &deps, &place, &today, &changed, true, false).await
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
    let mut people: Vec<Value> = recipients.iter().map(recipient_given).collect();
    let own = own_words(&row).filter(|body| body.get("body").is_some());
    let changed_words = own.map(|body| json!({ "title": row["title"], "body": body, "items": row["items"], "payment": row["payment"], "recipients": people, "businessRole": row["sender_role"] }));
    if own.is_some() {
        people.iter_mut().filter_map(Value::as_object_mut).for_each(|r| {
            r.remove("as");
        });
    }
    asked.insert("recipients".into(), Value::Array(people));
    if !get(&row, "remind_every_days").is_null() {
        asked.insert("remindEveryDays".into(), get(&row, "remind_every_days").clone());
    }
    if own.is_none() && !get(&row, "sender_role").is_null() {
        asked.insert("businessRole".into(), get(&row, "sender_role").clone());
    }
    let made = document_made(Value::Object(asked), Some(&row), ctx.clone()).await?;
    let db = db_of(&ctx)?;
    let made_id = st(&made, "id");
    let mut changed = changed_words.is_some();
    if let Some(mut words) = changed_words {
        words["id"] = json!(made_id);
        call_error(ctx.tools().call("payments.documents.update", words).await?)?;
    }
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
    document_out(&ctx, &deps, &place, &place_today(db, &place, ctx.now()).await?, &row, links_for(&ctx, &place).await?, false).await
}

async fn get_document(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let row = visible_document(&ctx, &place, &st(&input, "id"), false).await?;
    let links = links_for(&ctx, &place).await?;
    let mut out = document_out(&ctx, &deps, &place, &place_today(db_of(&ctx)?, &place, ctx.now()).await?, &row, links, links).await?;
    out["draft"] = draft_of(db_of(&ctx)?, &place, &row).await?;
    Ok(out)
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let (from, before) = moments_of(&ctx, &input).await?;
    let today = place_today(db, &place, ctx.now()).await?;
    let people = match s(&input, "contactId") {
        Some(contact_id) => ids(&person_ids(db, &place, &contact_id).await?),
        None => Param::Null,
    };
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
    let by_email = reads_contacts(&ctx, &place).await?;
    let found = sql_rows(
        db,
        &format!(
            "SELECT {DOC_COLUMNS} FROM payments.documents d WHERE d.sub_account_id = $1 AND d.account_id = $2 AND d.deleted_at IS NULL
           AND ($3::uuid[] IS NULL OR EXISTS (SELECT 1 FROM payments.document_recipients r WHERE r.sub_account_id = d.sub_account_id AND r.account_id = d.account_id AND r.document_id = d.id AND r.contact_id = ANY ($3::uuid[])))
           AND ($4::uuid IS NULL OR d.record_id = $4)
           AND ($5::timestamptz IS NULL OR d.created_at >= $5::timestamptz) AND ($6::timestamptz IS NULL OR d.created_at < $6::timestamptz)
           AND ($7::text IS NULL OR d.title ILIKE $7 OR EXISTS (SELECT 1 FROM payments.document_recipients r WHERE r.sub_account_id = d.sub_account_id AND r.account_id = d.account_id AND r.document_id = d.id AND (r.shown_name ILIKE $7 OR ($8 AND r.shown_email ILIKE $7))))
         ORDER BY d.created_at DESC, d.id DESC"
        ),
        &with_place(&place, vec![people, opt(s(&input, "recordId")), opt(from), opt(before), opt(words), Param::from(by_email)]),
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
        let status = status_of(&row, &today);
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
        out.push(document_out(&ctx, &deps, &place, &today, row, links, false).await?);
    }
    Ok(json!({ "documents": out, "cursor": paged.cursor, "counts": counts }))
}

async fn open(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let token = st(&input, "token");
    let (mut r, mut doc) = by_token(&ctx, &place, &token).await?;
    let mut fields = None;
    if let Some(card) = signing_card(&ctx, &deps, &place, &r, &doc).await? {
        (fields, _) = ask_for_page(&ctx, Some(card), None).await?;
        (r, doc) = by_token(&ctx, &place, &token).await?;
        fields = signing_card(&ctx, &deps, &place, &r, &doc).await?.and(fields);
    }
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
    page.insert("theme".into(), page_theme(&ctx, db, &place).await?);
    page.insert("charge".into(), if fields.is_some() { charged_on_sign(&ctx, &deps, &place, &r, &doc).await? } else { Value::Null });
    page.insert("provider".into(), json!(fields.as_ref().map(|(_, by)| by)));
    page.insert("fieldsUrl".into(), json!(fields.map(|(url, _)| url)));
    Ok(Value::Object(page))
}

async fn sign(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let (r, doc) = by_token(&ctx, &place, &st(&input, "token")).await?;
    if let Some(why) = closed(&doc, &place_today(db, &place, ctx.now()).await?) {
        return Err(invalid("token", why).into());
    }
    if st(&r, "role") == "viewer" {
        return Err(invalid("token", "You were sent this document to read; there is nothing for you to sign.").into());
    }
    let signature = get(&input, "signature");
    let (kind, value) = signature_given(signature)?;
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
        current = with_choice(&ctx, &place, &current, &all, &r, input.get("optionalLineIds").and_then(Value::as_array).map(Vec::as_slice)).await?;
        change_recipient(
            &ctx,
            &place,
            &rid,
            "status = 'signed', signature = $4, signed_at = $5, fills = $6",
            vec![Param::from(stringify(&json!({ "kind": kind, "value": value }))), Param::from(iso_ms(ctx.now())), opt(fills.map(|f| stringify(&Value::Object(f))))],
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
        let detail = signed_as(&r, signature).map(|name| format!("Signed as {name}")).unwrap_or_default();
        document_event(&ctx, "signed", &doc, json!({ "contactId": contact_id }), json!({ "attention": answered(&doc, &contact_id, if st(&r, "role") == "approver" { "approved" } else { "signed" }, &detail) }));
    } else if !(on_sign && card.is_some() && !paid_for(db, &place, &doc).await?) {
        return Ok(kept(&ctx, result_of(&ctx, &deps, &place, &r, &doc, Value::Null).await?));
    }
    let mut payment = Value::Null;
    if let Some(card) = card.as_deref().filter(|_| on_sign)
        && !paid_for(db, &place, &doc).await?
    {
        let invoice_saved = !get(&current, "invoice_id").is_null();
        current = with_invoice(&ctx, &deps, &place, &current, &contact_id, "sent").await?;
        payment = pay_invoice(&ctx, &deps, &place, &current, card, get(&input, "confirmAmount"), invoice_saved).await?;
        let paid = get(&payment, "paid") == &Value::Bool(true);
        add_event(&ctx, &place, &doc_id, Ev { contact_id: Some(&contact_id), action: if paid { "paid" } else { "payment-declined" }, device: device_of(&ctx), ..Ev::default() }).await?;
    }
    let recipients = recipients_of(db, &place, &doc_id).await?;
    let unpaid = all_signed(&recipients) && on_sign && !paid_for(db, &place, &current).await?;
    if unpaid && st(&current, "status") != "awaiting-payment" {
        current = change_document(&ctx, &place, &doc_id, "status = 'awaiting-payment'", vec![]).await?;
    }
    if !unpaid || get(&current, "shown_sha256").is_null() {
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
    if let Some(why) = closed(&doc, &place_today(db_of(&ctx)?, &place, ctx.now()).await?) {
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
    document_event(&ctx, "declined", &doc, json!({ "contactId": contact_id }), json!({ "reason": reason, "attention": answered(&doc, &contact_id, "declined", &reason) }));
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
    let remade = get(&doc, "shown_sha256").is_null();
    let doc = with_paper(&ctx, &place, &doc).await?;
    let kept = |out: Value| if remade { out } else { kept(&ctx, out) };
    let recipients = recipients_of(db, &place, &st(&doc, "id")).await?;
    if !all_signed(&recipients) {
        let due: Vec<&Value> = in_turn(&recipients).into_iter().filter(|r| st(r, "status") == "waiting").collect();
        if due.is_empty() {
            return Ok(kept(waiting()));
        }
        let channels = channels_of(db, &place, &st(&doc, "id")).await?;
        for r in due {
            send_link(&ctx, &deps, &place, &doc, r, &channels, How { kind: "turn", message: None, reminder: None }, None).await?;
        }
        return Ok(json!({ "outcome": "sent" }));
    }
    if st(&doc, "payment") == "on-sign" && !paid_for(db, &place, &doc).await? {
        return Ok(kept(waiting()));
    }
    if !get(&doc, "sender_role").is_null() && get(&doc, "sender_signed_at").is_null() {
        return Ok(kept(waiting()));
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
        fields.push(("optionalLineIds", z::array(z::string()).optional().describe("The optional lines the signer takes, by id, among them exactly one of the pickOne ones (payments.documents.open's priced), when you.chooses says they choose.")));
        fields.push(("card", not_a_guess(z::string().min(1)).optional()));
        fields.push(("confirmAmount", money_schema().optional().describe("The amount the signer was shown for the card (payments.documents.open's charge, and the optional lines they take): refused when it is now another.")));
    }
    z::object(fields)
}

fn recipients_input() -> Schema {
    z::array(z::object([
        ("contactId", id()),
        ("role", role().default(json!("signer"))),
        ("order", z::number().int().min(0).optional()),
        ("as", z::string().trim().min(1).max(60).optional()),
        ("email", z::string().trim().min(1).max(320).optional().describe("Another of the Contact's own email addresses (from contacts.get) that the document goes to by email, instead of their primary one.")),
    ]))
    .min(1)
    .max(200)
    .optional()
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
                    ("items", document_items().default(json!([]))),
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
                    ("items", document_items().optional()),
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
                takes_away: TakesAway::Yes,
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
                includes: vec![BUILDER_CREATE, BUILDER_PDF],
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
                    ("recipients", recipients_input()),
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
            RoleAction::Edit,
            Tool {
                name: "payments.documents.update",
                title: "Change a draft document",
                description: "Changes a document that is still a draft, for it alone: its title, words (body, as payments.documents.get answers them in draft), what it sells (items) and when that is paid, and, given anew as payments.documents.create takes them, its recipients, Record, last day, reminders and the role the business fills (null for none). Its template stays as it is. Its paper is made again as you see the Records it names, so a merge field filled since then is filled on it too. Refused once it was sent, or once the business signed it: copy it (payments.documents.clone) to change it.",
                input: z::object([
                    ("id", id()),
                    ("title", z::string().trim().min(1).max(255).optional()),
                    ("body", print_body().optional()),
                    ("items", document_items().optional()),
                    ("payment", payment_mode().optional()),
                    ("recipients", recipients_input()),
                    ("recordId", id().nullable().optional()),
                    ("expiresOn", local_date().nullable().optional()),
                    ("remindEveryDays", z::number().int().min(1).max(30).nullable().optional()),
                    ("businessRole", z::string().trim().min(1).max(60).nullable().optional()),
                ]),
                output: document_read_schema(),
                bearer: signing_links(),
                tables: vec!["payments.documents", "payments.document_recipients"],
                action_class: ActionClass::Reversible,
                includes: vec![BUILDER_PDF],
                examples: vec![json!({ "id": EXAMPLE_ID, "title": "Service agreement (June)" })],
                handler: handler(update),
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
                takes_away: TakesAway::Yes,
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
                description: "For the engine's timers only: every few days, as a document was sent with, sends whoever has not signed yet and whose turn it is their link again, until it is completed, declined, withdrawn or expired; and the day after a document's last day tells the business who left it unsigned.",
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
                tables: vec!["payments.documents", "payments.document_events", "payments.invoices", "payments.schedules"],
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
                description: "Use this to make a new draft from a document, to change (payments.documents.update) and send again (a document already sent never changes: withdraw it, then send its copy): the same template (as it is now) or, where its draft was changed, its own words and items, and its recipients with their roles and order, Record and reminders. Nothing is sent.",
                input: z::object([("id", id())]),
                output: document_out_schema(),
                bearer: signing_links(),
                tables: vec!["payments.documents", "payments.document_recipients", "payments.document_events"],
                action_class: ActionClass::Reversible,
                includes: vec!["payments.documents.update", BUILDER_PDF],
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
                output: document_read_schema(),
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
                input: z::object([("token", bearer_text(z::string().min(1)))]),
                output: signer_page(),
                bearer: own_links(),
                tables: vec!["payments.document_recipients", "payments.document_events"],
                action_class: ActionClass::Irreversible,
                undo: UndoRule::none("A view is kept as it happened."),
                includes: crate::checkout_theme::BUSINESS_LOOK_CALLS.to_vec(),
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
                description: "The recipient on their own link signs (drawn: a PNG data URL; typed: their name), in the document's order, filling in their own fields of the role they take: the signature goes in every signature field of theirs, initials (given, or a typed name's) in every initials field, today's date in every date field, and values by field id in their text, checkbox and dropdown fields; a required field left empty, a field that is someone else's or one that does not exist is refused, naming it. Where it leaves lines to choose, the first signer takes them (optionalLineIds) as they sign, and its paper and price are then of the lines taken. A document that asks for payment on signing takes the card from the provider's hosted fields (card, a token) for its invoice; a declined card keeps the signature, and the document waits for payment, payable again on the same link (sign again with a card, or the invoice's payUrl). Refused when it is not their turn, or the document was withdrawn, declined or expired. Once everyone signed (and paid), the signed PDF is frozen and everyone gets it.",
                input: fill_input(("token", bearer_text(z::string().min(1))), true),
                output: sign_result(),
                bearer: signing_links(),
                tables: vec!["payments.documents", "payments.document_recipients", "payments.document_events", "payments.invoices", "payments.payments", "payments.variants"],
                action_class: ActionClass::Irreversible,
                undo: UndoRule::none("A signature stands as signed; a payment is refunded with payments.refunds.create."),
                principals: vec![PrincipalKind::Visitor],
                visitor: Some(visitor_on(SIGNER_KIND, "token")),
                examples: vec![json!({ "token": "signer-token", "signature": { "kind": "typed", "value": "Ada Lovelace" } })],
                attempt_limits: vec![refused_on_page()],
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
                input: z::object([("token", bearer_text(z::string().min(1))), ("reason", z::string().trim().min(1).max(2000))]),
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
                description: "The platform's own job, after a signature or once a document's invoice is paid in full however it was paid: sends their links to the recipients whose turn came, and once everyone signed (and paid, where the document asks for it) renders the signed PDF with each signature, freezes its bytes and their SHA-256, emails every recipient the signed PDF and their link to it, and makes and sends the invoice of a document that invoices after signing (by email, or by text to a first signer with only a phone; staff is told when it reached nobody) and starts the recurring invoices of its repeating prices.",
                input: event_job_input(),
                output: z::object([("outcome", z::enumeration(&["sent", "completed", "waiting"]))]),
                tables: vec!["payments.documents", "payments.document_recipients", "payments.document_events", "payments.invoices", "payments.schedules", "messages", "message_dispatches"],
                action_class: ActionClass::Irreversible,
                principals: vec![PrincipalKind::System],
                on_events: vec![DOCUMENT_DUE, INVOICE_PAID, INVOICE_CLOSED],
                when_paused: Some(WhenPaused::Hold),
                platform_calls: vec![SEND_MESSAGE, BUILDER_PDF, BRAND_THEME],
                examples: vec![json!({ "eventId": EXAMPLE_ID, "type": DOCUMENT_DUE, "recordKind": "document", "recordId": EXAMPLE_ID })],
                handler: handler(advance),
                ..Tool::default()
            },
        ),
    ]
}
