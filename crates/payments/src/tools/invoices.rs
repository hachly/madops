// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine;
use madops_base::context::{CallResult, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode};
use madops_base::json::{iso_ms, same_value, stringify};
use madops_base::kit::{NewPublicToken, add_public_token};
use madops_base::params;
use madops_base::record::attachments::{CreatedBy, FileOwner, OwnedFile, add_owned_file};
use madops_base::record::{Place, VisibleOptions, can_see, find_records, visible_record};
use madops_base::seams::engine::{ScheduledEventInput, cancel_events, due_event, schedule_event};
use madops_base::seams::pages::{BrandTheme, Fill, FillSpot, PrintOptions, render_pdf, resolve_tokens, starter};
use madops_base::seams::payment_providers::{CardFieldsRequest, CardSetupRequest};
use madops_base::shared::email_layout::{EmailBlock, email_action_html, email_blocks_html};
use madops_base::shared::wall_clock::instant_at;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CostEstimate, RoleAction, SensitiveKind, Sensitivity, Spends, Tool, UndoRule, handler};
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::card_link_store::business_name;
use crate::checkout_theme::{business_logo, business_logo_schema, checkout_theme, checkout_theme_schema, provider_schema};
use crate::common::{
    Attached, Message, NUMBER_PREFIX, PageLinks, SEND_MESSAGE, SMS_ESTIMATE, Text, account_of, can_take_payments, chosen_address, contact_info, db_of, due_under, each_once,
    invalid, lock_under, log_place, methods_of, next_number, not_found, number_digits, page_expiry, page_links, pay_tool, pdf_attached, place_of, price_texts,
    provider_error, provider_name, provider_of, record_event, renumbered, sales_account, send_to_contact, send_with_files, settings_of, snap_place, sql_one,
    staff, staff_and_visitors, take_referenced, texts_estimate, today, tool_error, visitor_on, visitor_page_on,
};
use crate::deps::{Deps, deps};
use crate::document_emails::long_day;
use crate::drafts::{DraftSale, change_draft, draft_line, draft_lines};
use crate::invoice_terms::{
    discount_given, discount_input, discount_stored, fee_due, late_fee_input, late_fee_stored, part_amounts, part_states, parts_for, parts_given, parts_json, parts_of, parts_stored,
    payment_schedule_input, policy_of, tip_of, tips_input, tips_stored, FeePolicy,
};
use crate::invoicing::{default_fee_policy, default_tips, due_days_of, invoice_prefix, invoice_terms, partial_allowed, partial_minimum_bps};
use crate::ledger::{ChargeInput, InvoiceChange, ReceiptAbout, RecordInput, apply_to_invoice, charge, invoice_event, receipt, record};
use crate::manual_methods::{offered_manual_method, offered_manual_methods, payable_on_or_by_hand};
use crate::money::{add, format, is_whole_minor, share};
use crate::pricing::{Priced, inputs_of, price_lines, with_line_currency};
use crate::processing_fees::{confirmed_fee, fee_shown, payer_fee, payer_on_page};
use crate::schemas::{
    EXAMPLE_ID, channel, id, invoice, invoice_schedule, line_input, local_date, money_input_schema, money_schema, payment, payment_method_kind, processing_fee_shown, send_result, time_zone, usd,
};
use crate::store::{covered_of, due_of, invoice_out, invoice_row, invoice_status, next_due_on, payment_out, selling_price, tax_rates};
use crate::tax::{Buyer, TaxBookOptions, contact_buyer, tax_book};
use crate::util::{arr, b, day, day_of_ms, filled, get, is_null, js_string, ms_of, n, num, numf, opt_i64, s, st};

pub const ISSUE_TOOL: &str = "payments.invoices.schedules.issue";
pub const ISSUE_EVENT: &str = "payments.invoice-schedule-due";
pub const DUNNING_TOOL: &str = "payments.invoices.reminders.run";
pub const DUNNING_EVENT: &str = "payments.invoice-dunning-due";
pub const INVOICE_FILES: &str = "payment-invoice";

const MOST_ATTACHMENTS: usize = 10;
const ATTACHMENT_BYTES: usize = 10 * 1024 * 1024;
const MOST_INVOICES: i64 = 1000;
const DAY_MS: i64 = 86_400_000;

fn day_start(date: &str) -> i64 {
    madops_base::js::date_parse(&format!("{date}T00:00:00Z")).unwrap_or(0)
}

fn add_days(date: &str, n: i64) -> String {
    day_of_ms(day_start(date) + n * DAY_MS)
}

fn json_or_null(value: &Value) -> Param {
    if value.is_null() { Param::Null } else { Param::from(stringify(value)) }
}

fn js_num(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9e15 { json!(value as i64) } else { json!(value) }
}

fn strings_of(value: &Value) -> Vec<String> {
    value.as_array().map(|items| items.iter().map(js_string).collect()).unwrap_or_default()
}

fn has_sms(input: &Value) -> bool {
    get(input, "channels").as_array().is_some_and(|c| c.iter().any(|v| v == "sms"))
}

fn priced_json(p: &Priced) -> Value {
    json!({ "lines": p.lines, "currency": p.currency, "subtotal": p.subtotal, "tax": p.tax, "total": p.total, "discount": p.discount })
}

fn blank_contact(id: &str) -> Value {
    json!({ "id": id, "name": "", "email": null, "phone": null, "city": null })
}

pub async fn insert_invoice(ctx: &Ctx, place: &Place, n: &Value) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let account = get(n, "account");
    if s(n, "state").as_deref() == Some("sent") || s(n, "kind").as_deref() == Some("payment-link") {
        payable_on_or_by_hand(db, place, if account.is_null() { None } else { Some(account.clone()) }, "paymentAccountId").await?;
    }
    let id = madops_base::ids::new_id();
    let expires_at = if ctx.tenant.principal.kind == PrincipalKind::Visitor { ms_of(&page_expiry(db).await?) } else { None };
    let pay_token = add_public_token(db, &NewPublicToken { kind: "payments.invoice".into(), value: None, expires_at, uuid: false }).await?;
    let prefix = match s(n, "numberPrefix") {
        Some(p) => p,
        None => invoice_prefix(&settings_of(db, place, false).await?),
    };
    let number = next_number(db, place, "invoice", Some(&prefix)).await?;
    let priced = get(n, "priced");
    db.query(
        "INSERT INTO payments.invoices (sub_account_id, account_id, id, number, kind, contact_id, company_id, opportunity_id, state, currency, lines, subtotal_micros, tax_micros,
       total_micros, issued_on, due_on, allow_partial, methods, payment_account_id, pay_token, terms, sent_at, last_sent_at, estimate_id, schedule_id, created_at,
       name, discount, automatic_tax, tips, payment_schedule, late_fee, subscription_id)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21,
       CASE WHEN $9 = 'sent' THEN clock_timestamp() END, CASE WHEN $9 = 'sent' THEN clock_timestamp() END, $22, $23, clock_timestamp(),
       $24, $25, $26, $27, $28, $29, $30)",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(id.as_str()),
            Param::from(number.as_str()),
            Param::from(get(n, "kind")),
            Param::from(get(n, "contactId")),
            Param::from(get(n, "companyId")),
            Param::from(get(n, "opportunityId")),
            Param::from(s(n, "state").unwrap_or_else(|| "draft".into())),
            Param::from(get(priced, "currency")),
            Param::from(stringify(get(priced, "lines"))),
            Param::from(get(priced, "subtotal")),
            Param::from(get(priced, "tax")),
            Param::from(get(priced, "total")),
            Param::from(get(n, "issuedOn")),
            Param::from(get(n, "dueOn")),
            Param::from(get(n, "allowPartial")),
            Param::from(get(n, "methods")),
            Param::from(get(account, "id")),
            Param::from(pay_token.as_str()),
            Param::from(get(n, "terms")),
            Param::from(get(n, "estimateId")),
            Param::from(get(n, "scheduleId")),
            Param::from(get(n, "name")),
            json_or_null(get(n, "discount")),
            Param::from(get(n, "automaticTax")),
            json_or_null(get(n, "tips")),
            json_or_null(get(n, "paymentSchedule")),
            json_or_null(get(n, "lateFee")),
            Param::from(get(n, "subscriptionId")),
        ],
    )
    .await?;
    log_place(ctx, "invoice", place, &id, None).await?;
    invoice_row(db, place, &id, false).await?.ok_or_else(|| Error::other("the invoice vanished"))
}

async fn check_methods(deps: &Deps, account: Option<&Value>, methods: &[Value], path: &str) -> Result<(), Error> {
    let supported = methods_of(deps, account).await?;
    for (i, m) in methods.iter().enumerate() {
        let m = js_string(m);
        if !supported.contains(&m) {
            return Err(invalid(format!("{path}.{i}"), format!("The Payment account does not support {m}; it supports {}.", supported.join(", "))).into());
        }
    }
    Ok(())
}

struct Said {
    subject: String,
    body: String,
    text: String,
    html: String,
    url: String,
}

fn line_label(l: &Value) -> String {
    let quantity = get(l, "quantity");
    let times = if numf(quantity) != 1.0 { format!(" × {}", js_string(quantity)) } else { String::new() };
    format!("{}{times}", js_string(get(l, "description")))
}

fn invoice_message(links: &PageLinks, row: &Value, now: i64, business: &str) -> Said {
    let out = invoice_out(links, row, now);
    let currency = st(row, "currency");
    let money = |micros: i64| madops_base::shared::money::format(micros, &currency);
    let schedule = get(row, "payment_schedule");
    let due = if schedule.is_null() { due_of(row) } else { part_amounts(&parts_of(schedule), covered_of(row), &today(now)).0 };
    let from = if business.is_empty() { "We" } else { business };
    let discount = n(get(&out, "discountTotal"), "amountMicros");
    let lines: Vec<(String, i64)> = arr(row, "lines")
        .iter()
        .filter(|l| !madops_base::js::truthy(get(l, "optional")))
        .map(|l| (line_label(l), if discount > 0 { (numf(get(l, "unitMicros")) * numf(get(l, "quantity"))) as i64 } else { n(l, "totalMicros") }))
        .collect();
    let due_on = long_day(&next_due_on(row));
    let subtotal = n(get(&out, "subtotal"), "amountMicros");
    let parts: Vec<Value> = get(&out, "paymentSchedule").as_array().cloned().unwrap_or_default();
    let tax = n(row, "tax_micros");
    let total = n(row, "total_micros");
    let number = st(row, "number");
    let pay_url = st(&out, "payUrl");
    let paid = |p: &Value| if st(p, "status") == "paid" { " (paid)" } else { "" };
    let terms = filled(row, "terms");
    let mut text: Vec<String> = Vec::new();
    text.extend(lines.iter().map(|(label, t)| format!("{label}: {}", money(*t))));
    text.push(String::new());
    if discount > 0 || tax > 0 {
        text.push(format!("Subtotal: {}", money(subtotal)));
    }
    if discount > 0 {
        text.push(format!("Discount: -{}", money(discount)));
    }
    if tax > 0 {
        text.push(format!("Tax: {}", money(tax)));
    }
    text.push(format!("Total: {}", money(total)));
    text.extend(parts.iter().map(|p| format!("{}: {}{}", long_day(&st(p, "dueOn")), money(n(get(p, "amount"), "amountMicros")), paid(p))));
    if due != total {
        text.push(format!("Amount due: {}", money(due)));
    }
    text.push(format!("Due by {due_on}"));
    text.push(String::new());
    text.push(format!("View invoice: {pay_url}"));
    if let Some(t) = &terms {
        text.push(String::new());
        text.push(t.clone());
    }
    let mut rows: Vec<(String, String)> = lines.iter().map(|(label, t)| (label.clone(), money(*t))).collect();
    if discount > 0 || tax > 0 {
        rows.push(("Subtotal".into(), money(subtotal)));
    }
    if discount > 0 {
        rows.push(("Discount".into(), format!("-{}", money(discount))));
    }
    if tax > 0 {
        rows.push(("Tax".into(), money(tax)));
    }
    rows.push(("Total".into(), money(total)));
    rows.extend(parts.iter().map(|p| (format!("{}{}", long_day(&st(p, "dueOn")), paid(p)), money(n(get(p, "amount"), "amountMicros")))));
    if due != total {
        rows.push(("Amount due".into(), money(due)));
    }
    let mut html = vec![
        email_blocks_html(&[
            EmailBlock::Text { text: format!("{} due by {due_on}", money(due)) },
            EmailBlock::Rows { rows },
        ]),
        email_action_html("View invoice", &pay_url),
    ];
    if let Some(t) = &terms {
        html.push(email_blocks_html(&[EmailBlock::Note { text: t.clone() }]));
    }
    Said {
        subject: format!("Invoice {number} from {from}"),
        body: format!("Invoice {number}{} for {} is ready. View invoice: {pay_url}", if business.is_empty() { String::new() } else { format!(" from {business}") }, money(due)),
        text: text.join("\n"),
        html: html.join("\n"),
        url: pay_url,
    }
}

async fn buyer(ctx: &Ctx, place: &Place, contact_id: &str) -> Result<Buyer, Error> {
    contact_buyer(db_of(ctx)?, place, Some(contact_id)).await
}

pub async fn buyer_of(ctx: &Ctx, place: &Place, contact_id: &str) -> Result<Value, Error> {
    Ok(serde_json::to_value(buyer(ctx, place, contact_id).await?).unwrap_or(Value::Null))
}

async fn price_invoice_texts(ctx: &Ctx, place: &Place, links: &PageLinks, invoices: &[(&Value, Option<String>)], channels: &[String], reminder: Option<&str>) -> Result<(), Error> {
    if !channels.iter().any(|c| c == "sms") {
        return Ok(());
    }
    let business = business_name(db_of(ctx)?, place).await?;
    let texts: Vec<Text> = invoices
        .iter()
        .filter_map(|(row, phone)| {
            let phone = phone.clone().filter(|p| !p.is_empty())?;
            if st(row, "state") == "void" {
                return None;
            }
            let body = invoice_message(links, row, ctx.now(), &business).body;
            Some(Text { contact_id: st(row, "contact_id"), to: Some(phone), body: if reminder.is_none() { body } else { format!("A reminder: {body}") } })
        })
        .collect();
    price_texts(ctx, &texts).await
}

pub async fn send_invoice(ctx: &Ctx, place: &Place, links: &PageLinks, invoice: &Value, channels: &[&str], reminder: Option<&str>) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let row = get(invoice, "row");
    let name = st(invoice, "name");
    let email = s(invoice, "email");
    let phone = s(invoice, "phone");
    let takes = s(invoice, "takes");
    let emails = channels.contains(&"email") && email.as_deref().is_some_and(|e| !e.is_empty()) && st(row, "state") != "void";
    let pdf = if emails && reminder.is_none() { invoice_attached(ctx, place, links, row, &name).await } else { None };
    let said = invoice_message(links, row, ctx.now(), &business_name(db, place).await?);
    let (subject, body, text, html) = match reminder {
        None => (said.subject.clone(), said.body.clone(), said.text.clone(), said.html.clone()),
        Some(_) => (format!("Reminder: {}", said.subject), format!("A reminder: {}", said.body), said.text.clone(), said.html.clone()),
    };
    let row_id = st(row, "id");
    let asked: Vec<String> = channels.iter().map(|c| (*c).to_owned()).collect();
    let mut results: Vec<Value> = Vec::new();
    for channel in each_once(&asked) {
        let to = if channel == "sms" { phone.clone() } else { email.clone() };
        if st(row, "state") == "void" {
            results.push(json!({ "channel": channel, "sent": false, "reason": format!("Invoice {} is void, so it is not sent.", st(row, "number")) }));
        } else if to.as_deref().is_none_or(str::is_empty) {
            let who = if name.is_empty() { "The Contact" } else { name.as_str() };
            results.push(json!({ "channel": channel, "sent": false, "reason": format!("{who} has no {}.", if channel == "sms" { "phone" } else { "email" }) }));
        } else {
            let key = match reminder {
                None => format!("{row_id}:{channel}"),
                Some(r) => format!("{row_id}:{channel}:reminder:{r}"),
            };
            let files: &[Attached] = if channel == "email" { pdf.as_slice() } else { &[] };
            let sent = send_with_files(
                ctx,
                Message {
                    contact_id: st(row, "contact_id"),
                    channel: channel.clone(),
                    to,
                    subject: subject.clone(),
                    body: body.clone(),
                    key: Some(key),
                    email: Some((text.clone(), html.clone())),
                    action: Some(("View invoice".into(), said.url.clone())),
                },
                files,
            )
            .await?;
            results.push(json!({ "channel": channel, "sent": sent.sent, "reason": sent.reason, "stored": sent.stored, "messageId": sent.message_id }));
        }
    }
    if !results.iter().any(|r| b(r, "sent")) {
        return Ok(json!({ "invoice": invoice_out(links, row, ctx.now()), "results": results }));
    }
    let marked = mark_sent(ctx, place, row, takes.as_deref()).await?;
    Ok(json!({ "invoice": invoice_out(links, &marked, ctx.now()), "results": results }))
}

async fn invoice_attached(ctx: &Ctx, place: &Place, links: &PageLinks, row: &Value, customer: &str) -> Option<Attached> {
    let mut sending = row.clone();
    if st(row, "state") == "draft" {
        sending["state"] = json!("sent");
    }
    let out = invoice_out(links, &sending, ctx.now());
    let made = match deps(ctx) {
        Ok(deps) => invoice_pdf(ctx, &deps, place, &sending, &out, customer).await,
        Err(error) => Err(error),
    };
    match made {
        Ok((bytes, _)) => pdf_attached(format!("Invoice {}.pdf", st(row, "number")), bytes),
        Err(error) => {
            eprintln!("{}", json!({ "level": "WARN", "message": "Invoice PDF not attached", "invoiceId": st(row, "id"), "reason": error.to_string() }));
            None
        }
    }
}

async fn mark_sent(ctx: &Ctx, place: &Place, row: &Value, takes: Option<&str>) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let id = st(row, "id");
    if st(row, "state") == "draft" {
        let mut sending = row.clone();
        sending["state"] = json!("sent");
        keep_dunning(ctx, place, &sending, true).await?;
    }
    let before = snap_place(db, "invoice", place, &id).await?;
    db.query(
        "UPDATE payments.invoices SET state = CASE WHEN state = 'draft' THEN 'sent' ELSE state END, sent_at = coalesce(sent_at, clock_timestamp()),
       last_sent_at = clock_timestamp(), payment_account_id = coalesce(payment_account_id, $4::uuid), version = version + 1
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str(), takes],
    )
    .await?;
    let logged = log_place(ctx, "invoice", place, &id, before.as_ref()).await?;
    let was_draft = before.as_ref().is_some_and(|b| b.value.get("state").and_then(Value::as_str) == Some("draft"));
    if was_draft && logged.value.get("state").and_then(Value::as_str) == Some("sent") {
        invoice_event(ctx, place, "payments.invoice.sent", &id, &logged.value, Map::new()).await?;
    }
    invoice_row(db, place, &id, false).await?.ok_or_else(|| not_found().into())
}

fn issue_key(schedule_id: &str) -> String {
    format!("payments.invoice-schedule:{schedule_id}")
}

fn ends_on_of(row: &Value) -> Option<String> {
    if is_null(row, "ends_on") { None } else { Some(day(get(row, "ends_on"))) }
}

fn next_issue(row: &Value) -> Option<String> {
    let issued = arr(row, "issued_invoice_ids").len();
    let ends_on = ends_on_of(row);
    let count = opt_i64(row, "count").or(if ends_on.is_none() { Some(issued as i64 + 1) } else { None });
    issue_dates(&day(get(row, "starts_on")), &st(row, "interval"), n(row, "every"), count, ends_on.as_deref()).get(issued).cloned()
}

async fn keep_issue(ctx: &Ctx, row: &Value) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let id = st(row, "id");
    let Some(next) = next_issue(row) else {
        cancel_events(db, &issue_key(&id)).await?;
        return Ok(());
    };
    let mut data = Map::new();
    data.insert("scheduleId".into(), json!(id));
    schedule_event(
        db,
        &ScheduledEventInput {
            record_kind: Some("invoice-schedule".into()),
            record_id: Some(id.clone()),
            data: Some(data),
            now: Some(ctx.now()),
            tool: Some(ISSUE_TOOL.into()),
            ..ScheduledEventInput::new(issue_key(&id), ISSUE_EVENT, instant_at(&next, "00:00", &st(row, "time_zone")))
        },
    )
    .await
}

fn dunning_key(invoice_id: &str) -> String {
    format!("payments.invoice-dunning:{invoice_id}")
}

fn day_from(due_on: &str, days: i64) -> i64 {
    day_start(&add_days(due_on, days))
}

struct DunUnit {
    part_id: Option<String>,
    due_on: String,
    remaining: i64,
    reminded: Vec<i64>,
    position: i64,
}

fn ints_of(value: &Value) -> Vec<i64> {
    value.as_array().map(|items| items.iter().map(num).collect()).unwrap_or_default()
}

fn units_of(row: &Value) -> Vec<DunUnit> {
    let fees: Vec<&Value> = arr(row, "lines").iter().filter(|l| s(l, "kind").as_deref() == Some("late-fee")).collect();
    let position = |own: &[&Value]| own.iter().fold(own.len() as i64, |next, l| next.max(opt_i64(l, "feeNo").unwrap_or(-1) + 1));
    let schedule = get(row, "payment_schedule");
    if schedule.is_null() {
        return vec![DunUnit { part_id: None, due_on: day(get(row, "due_on")), remaining: due_of(row), reminded: ints_of(get(row, "reminded_days")), position: position(&fees) }];
    }
    part_states(&parts_of(schedule), covered_of(row))
        .into_iter()
        .filter(|p| p.covered_micros < p.owed_micros)
        .map(|p| {
            let own: Vec<&Value> = fees.iter().copied().filter(|l| s(l, "partId").as_deref() == Some(p.part.id.as_str())).collect();
            DunUnit {
                part_id: Some(p.part.id.clone()),
                due_on: p.part.due_on.clone(),
                remaining: p.owed_micros - p.covered_micros,
                reminded: ints_of(get(get(row, "reminded_parts"), &p.part.id)),
                position: position(&own),
            }
        })
        .collect()
}

fn fee_policy(row: &Value, settings: &Value) -> Option<FeePolicy> {
    let late_fee = get(row, "late_fee");
    if late_fee.is_null() { default_fee_policy(settings, &st(row, "currency")) } else { policy_of(late_fee) }
}

struct DunPlan {
    unit: DunUnit,
    reminders: Vec<i64>,
    fee: Option<(i64, i64)>,
    next_fee: Option<i64>,
}

fn dunning_of(row: &Value, settings: &Value, now: i64) -> Result<Vec<DunPlan>, Error> {
    if st(row, "state") != "sent" || due_of(row) == 0 {
        return Ok(Vec::new());
    }
    let currency = st(row, "currency");
    let policy = fee_policy(row, settings);
    let charged: i64 = arr(row, "lines").iter().filter(|l| s(l, "kind").as_deref() == Some("late-fee")).map(|l| n(l, "totalMicros")).sum();
    let mut room = policy.as_ref().and_then(|p| p.max_micros).map(|max| (max - charged).max(0));
    let mut days = ints_of(get(settings, "reminder_days"));
    days.sort_unstable();
    days.dedup();
    let mut plans = Vec::new();
    for unit in units_of(row) {
        let (fee, next_fee) = match &policy {
            None => (None, None),
            Some(policy) => {
                let due = fee_due(policy, &unit.due_on, unit.position, unit.remaining, room, now, &currency)?;
                (due.fee.map(|f| (f.amount_micros, f.fee_no)), due.next)
            }
        };
        if let Some(r) = room.as_mut() {
            *r -= fee.map_or(0, |f| f.0);
        }
        let reminders = days.iter().copied().filter(|d| !unit.reminded.contains(d)).collect();
        plans.push(DunPlan { unit, reminders, fee, next_fee });
    }
    Ok(plans)
}

fn overdue_at(due_on: &str) -> i64 {
    day_from(due_on, 1)
}

fn overdue_key(unit: &DunUnit) -> String {
    format!("{}:{}", unit.part_id.as_deref().unwrap_or("invoice"), unit.due_on)
}

async fn keep_dunning(ctx: &Ctx, place: &Place, row: &Value, sending: bool) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let now = ctx.now();
    let id = st(row, "id");
    let plans = dunning_of(row, &settings_of(db, place, false).await?, now)?;
    let overdue: Vec<&DunPlan> = plans.iter().filter(|p| sending || overdue_at(&p.unit.due_on) > now).collect();
    let mut moments: Vec<i64> = Vec::new();
    for p in &plans {
        moments.extend(p.reminders.iter().map(|d| day_from(&p.unit.due_on, *d)));
        if p.fee.is_some() {
            moments.push(now);
        }
        if let Some(next) = p.next_fee {
            moments.push(next);
        }
    }
    moments.extend(overdue.iter().map(|p| overdue_at(&p.unit.due_on)));
    let Some(soonest) = moments.iter().copied().min() else {
        cancel_events(db, &dunning_key(&id)).await?;
        return Ok(());
    };
    let mut data = Map::new();
    data.insert("invoiceId".into(), json!(id));
    data.insert("overdue".into(), json!(overdue.iter().map(|p| overdue_key(&p.unit)).collect::<Vec<_>>()));
    schedule_event(
        db,
        &ScheduledEventInput {
            record_kind: Some("invoice".into()),
            record_id: Some(id.clone()),
            data: Some(data),
            now: Some(now),
            tool: Some(DUNNING_TOOL.into()),
            ..ScheduledEventInput::new(dunning_key(&id), DUNNING_EVENT, soonest.max(now))
        },
    )
    .await
}

pub async fn pay_invoice_row(ctx: &Ctx, deps: &Deps, place: &Place, row: &Value, input: &Value) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let number = st(row, "number");
    let currency = st(row, "currency");
    let state = st(row, "state");
    if state == "void" {
        return Err(invalid("token", format!("Invoice {number} is void, so it can no longer be paid.")).into());
    }
    if state == "draft" {
        return Err(invalid("token", format!("Invoice {number} has not been sent yet.")).into());
    }
    let due = due_of(row);
    if due == 0 {
        return Err(invalid("token", format!("Invoice {number} is already paid{}.", if n(row, "processing_micros") > 0 { ", and its payment is on its way" } else { "" })).into());
    }
    let method = st(input, "method");
    let methods = strings_of(get(row, "methods"));
    if !methods.contains(&method) {
        return Err(invalid("method", format!("This invoice does not offer {method}; it offers {}.", methods.join(", "))).into());
    }
    let schedule = get(row, "payment_schedule");
    let choice = if schedule.is_null() { None } else { Some(part_amounts(&parts_of(schedule), covered_of(row), &today(ctx.now()))) };
    let given = get(input, "amount");
    let amount = if given.is_null() { choice.as_ref().map_or(due, |c| c.0) } else { n(given, "amountMicros") };
    if !given.is_null() && st(given, "currency") != currency {
        return Err(invalid("amount", format!("This invoice is in {currency}.")).into());
    }
    if amount <= 0 || !is_whole_minor(amount, &currency) {
        return Err(invalid("amount", "Pay a positive amount in whole minor units, such as cents.").into());
    }
    if amount > due {
        return Err(invalid("amount", format!("That is more than is due: {}.", format(due, &currency))).into());
    }
    let on_an_end = choice.as_ref().is_some_and(|c| c.1.contains(&amount));
    if amount < due && !b(row, "allow_partial") && !on_an_end {
        return Err(invalid(
            "amount",
            match &choice {
                Some((now, ends)) => format!(
                    "This invoice is paid in parts: pay {} now, or one of {}.",
                    format(*now, &currency),
                    ends.iter().map(|e| format(*e, &currency)).collect::<Vec<_>>().join(", ")
                ),
                None => format!("This invoice does not allow part payment; {} is due.", format(due, &currency)),
            },
        )
        .into());
    }
    let least = if amount < due && !on_an_end { partial_minimum_bps(&settings_of(db, place, false).await?) } else { None };
    if let Some(least) = least {
        if amount < share(n(row, "total_micros"), least, 10_000, &currency)? {
            return Err(invalid(
                "amount",
                format!(
                    "A part payment of this invoice is at least {}, or everything due ({}).",
                    format(share(n(row, "total_micros"), least, 10_000, &currency)?, &currency),
                    format(due, &currency)
                ),
            )
            .into());
        }
    }
    let tip = if get(input, "tip").is_null() { 0 } else { tip_of(Some(get(row, "tips")), n(input, "tip"), amount, &currency, "tip")? };
    let tipped = add((amount, &currency), (tip, &currency), "tip")?;
    let account = match s(row, "payment_account_id") {
        Some(account_id) => account_of(db, &ctx.tenant, &account_id, false).await?,
        None => None,
    };
    let Some(account) = account.filter(can_take_payments) else {
        return Err(invalid("token", "This invoice cannot be paid online yet: its Payment account cannot take payments.").into());
    };
    let fee = if b(input, "onPage") { payer_fee(&account, amount, &currency, &method) } else { 0 };
    confirmed_fee(fee, &currency, input.get("confirmFee").filter(|c| !c.is_null()))?;
    let saved = s(input, "paymentMethodId");
    let mut saved_token = None;
    if let Some(card_id) = &saved {
        let card = sql_one(
            db,
            "SELECT * FROM payments.cards WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), card_id.as_str()],
        )
        .await?;
        let card = card.filter(|c| is_null(c, "removed_at") && get(c, "contact_id") == get(row, "contact_id"));
        let Some(card) = card else { return Err(invalid("paymentMethodId", "That is not one of this Contact's saved cards.").into()) };
        if get(&card, "payment_account_id") != get(&account, "id") {
            return Err(invalid("paymentMethodId", "That card is saved on another Payment account than the one this invoice is paid on.").into());
        }
        saved_token = s(&card, "provider_token");
    } else if ["card", "apple-pay", "google-pay"].contains(&method.as_str()) && filled(input, "card").is_none() {
        return Err(invalid("card", "Enter a card in the payment form.").into());
    }
    let charged = add((tipped, &currency), (fee, &currency), "confirmFee")?;
    let contact_id = st(row, "contact_id");
    let invoice_id = st(row, "id");
    let mut asked = ChargeInput::new(place, &account);
    asked.amount_micros = charged;
    asked.tip_micros = tip;
    asked.fee_micros = fee;
    asked.currency = currency.clone();
    asked.method = method.clone();
    asked.card = s(input, "card");
    asked.saved_token = saved_token;
    asked.contact_id = Some(contact_id.clone());
    asked.customer = contact_id.clone();
    asked.description = format!("Invoice {number}");
    asked.invoice_id = Some(invoice_id.clone());
    asked.path = s(input, "path").unwrap_or_else(|| if saved.is_none() { "card".into() } else { "paymentMethodId".into() });
    let payment = charge(ctx, deps, &asked).await?;
    if b(&payment, "again") {
        return Ok(payment);
    }
    let succeeded = st(&payment, "status") == "succeeded";
    apply_to_invoice(ctx, place, &invoice_id, if succeeded { InvoiceChange { paid: amount, ..InvoiceChange::default() } } else { InvoiceChange { processing: amount, ..InvoiceChange::default() } }).await?;
    if succeeded {
        let payment_id = st(&payment, "id");
        receipt(ctx, db, place, ReceiptAbout { kind: "payment", id: &payment_id }, Some(&contact_id), &format!("invoice {number}"), charged, &currency, None, None).await?;
    }
    Ok(payment)
}

fn invoice_name() -> Schema {
    z::string().trim().min(1).max(200)
}

fn number_prefix() -> Schema {
    z::string().regex(NUMBER_PREFIX, Some("A prefix is 1 to 20 letters, digits, spaces or . _ / # -, and does not end in a digit."))
}

fn terms_input() -> Vec<(&'static str, Schema)> {
    vec![
        ("name", invoice_name().nullable().optional()),
        ("numberPrefix", number_prefix().optional().describe("The prefix of its number, such as \"INV-\"; the digits after it are the next of the sequence.")),
        ("discount", discount_input().nullable().optional().describe("An amount or a share (bps) off the lines before tax; null for none.")),
        ("automaticTax", z::boolean().nullable().optional().describe("true: the Payment account's provider works the tax out; false: the tax rates; null: as the payment settings say.")),
        ("tips", tips_input().nullable().optional().describe("Up to 3 tip values the payer picks one of on the pay page; null for none.")),
        (
            "paymentSchedule",
            payment_schedule_input().nullable().optional().describe("Dated parts that come to the total exactly (amounts), or shares that come to 10000 bps; null for one due date."),
        ),
        ("lateFee", late_fee_input().nullable().optional().describe("Its own late fee, or { kind: 'none' }; null for the payment settings' default.")),
    ]
}

struct InvoiceFiles;

#[async_trait]
impl FileOwner for InvoiceFiles {
    async fn can_open(&self, ctx: &Ctx, place: &Place, owner_id: &str, file_id: Option<&str>) -> Result<bool, Error> {
        let Some(row) = invoice_row(db_of(ctx)?, place, owner_id, false).await? else { return Ok(false) };
        if let Some(file_id) = file_id {
            if !arr(&row, "attachments").iter().any(|a| s(a, "fileId").as_deref() == Some(file_id)) {
                return Ok(false);
            }
        }
        Ok(visible_contact_or_missing(ctx, place, &st(&row, "contact_id"), "contact", true).await.is_ok())
    }

    fn right(&self) -> Option<(String, RoleAction)> {
        Some(("payments".into(), RoleAction::View))
    }
}

pub fn invoice_file_owner() -> Arc<dyn FileOwner> {
    Arc::new(InvoiceFiles)
}

fn schedule_name() -> Schema {
    z::string().trim().min(1).max(200)
}

async fn sold_lines(db: &Db, place: &Place, lines: &[Value]) -> Result<Vec<Value>, Error> {
    let mut out = Vec::new();
    for line in lines {
        let price_id = s(line, "priceId");
        let price = match &price_id {
            None => None,
            Some(p) => selling_price(db, place, p).await?,
        };
        let Some(price_id) = price_id.filter(|_| !price.as_ref().is_some_and(|p| is_null(p, "product_trashed"))) else {
            out.push(line.clone());
            continue;
        };
        let sold = sql_one(
            db,
            "SELECT p.amount_micros, p.currency, pr.name FROM payments.prices p
         LEFT JOIN payments.products pr ON pr.sub_account_id = p.sub_account_id AND pr.account_id = p.account_id AND pr.id = p.product_id
        WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), price_id.as_str()],
        )
        .await?;
        let Some(sold) = sold else { return Err(invalid("lines", "A line of this schedule names a price that never was in the catalogue.").into()) };
        let mut made = Map::new();
        let description = if is_null(line, "description") { if is_null(&sold, "name") { json!("Item") } else { get(&sold, "name").clone() } } else { get(line, "description").clone() };
        made.insert("description".into(), description);
        made.insert("quantity".into(), get(line, "quantity").clone());
        made.insert(
            "unitAmount".into(),
            if is_null(line, "unitAmount") { json!({ "amountMicros": n(&sold, "amount_micros"), "currency": get(&sold, "currency") }) } else { get(line, "unitAmount").clone() },
        );
        if madops_base::js::truthy(get(line, "optional")) {
            made.insert("optional".into(), json!(true));
        }
        out.push(Value::Object(made));
    }
    Ok(out)
}

async fn kept_lines(db: &Db, place: &Place, row: &Value) -> Result<Vec<Value>, Error> {
    let rates: Vec<String> = tax_rates(db, place).await?.iter().map(|r| st(r, "id")).collect();
    let currency = st(row, "currency");
    let mut out = Vec::new();
    for line in inputs_of(arr(row, "lines"), &currency) {
        let price_id = s(&line, "priceId");
        let price = match &price_id {
            None => None,
            Some(p) => selling_price(db, place, p).await?,
        };
        let sells = price.as_ref().is_some_and(|p| is_null(p, "product_trashed") && st(p, "currency") == currency);
        let variant_id = s(&line, "variantId");
        let variant = match (&price, &variant_id) {
            (Some(price), Some(variant_id)) if sells => {
                sql_one(
                    db,
                    "SELECT * FROM payments.variants WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND product_id = $4 AND deleted_at IS NULL",
                    params![place.sub_account_id.as_str(), place.account_id.as_str(), variant_id.as_str(), st(price, "product_id")],
                )
                .await?
            }
            _ => None,
        };
        let mut made = Map::new();
        made.insert("id".into(), get(&line, "id").clone());
        made.insert("unitAmount".into(), get(&line, "unitAmount").clone());
        made.insert("description".into(), get(&line, "description").clone());
        made.insert("quantity".into(), get(&line, "quantity").clone());
        if madops_base::js::truthy(get(&line, "optional")) {
            made.insert("optional".into(), json!(true));
        }
        if let (true, Some(p)) = (sells, &price_id) {
            made.insert("priceId".into(), json!(p));
        }
        if let (Some(_), Some(v)) = (&variant, &variant_id) {
            made.insert("variantId".into(), json!(v));
        }
        if let Some(rate) = s(&line, "taxRateId").filter(|r| rates.contains(r)) {
            made.insert("taxRateId".into(), json!(rate));
        }
        out.push(Value::Object(made));
    }
    Ok(out)
}

fn due_date(parts: &Value, named: Option<&str>, otherwise: String) -> Result<String, Error> {
    let Some(last) = parts.as_array().and_then(|p| p.last()).map(|p| st(p, "dueOn")) else { return Ok(otherwise) };
    if named.is_some_and(|d| d != last) {
        return Err(invalid("dueOn", format!("With a payment schedule the invoice is due when its last part is ({last}): leave dueOn out, or give that date.")).into());
    }
    Ok(last)
}

pub async fn visible_contact_or_missing(ctx: &Ctx, place: &Place, id: &str, kind: &str, erased: bool) -> Result<Value, Error> {
    if ctx.tenant.principal.kind == PrincipalKind::Visitor {
        return Err(not_found().into());
    }
    let seen = match visible_record(ctx, place, id, VisibleOptions::default()).await {
        Ok(record) if record.kind == kind => Ok(()),
        Ok(_) => Err(Error::from(not_found())),
        Err(error) => Err(error),
    };
    if let Err(error) = seen {
        if !erased {
            return Err(error);
        }
        let found = find_records(db_of(ctx)?, place, &[id.to_owned()], false).await?;
        if let Some(there) = found.get(id) {
            if there.deleted_at.is_none() || !can_see(ctx, Some(&there.id), there.owner_id.as_deref(), &there.follower_ids) {
                return Err(error);
            }
        }
        return Ok(blank_contact(id));
    }
    let info = if kind == "contact" { contact_info(db_of(ctx)?, place, Some(id)).await? } else { None };
    Ok(info.map_or_else(|| blank_contact(id), |c| json!({ "id": c.id, "email": c.email, "phone": c.phone, "city": c.city, "name": c.name })))
}

async fn agreed_card(ctx: &Ctx, place: &Place, contact_id: &str, card_id: &str) -> Result<Value, Error> {
    let card = sql_one(
        db_of(ctx)?,
        "SELECT * FROM payments.cards WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), card_id],
    )
    .await?;
    match card {
        Some(card) if is_null(&card, "removed_at") && st(&card, "contact_id") == contact_id && !madops_base::shared::js::trim(&st(&card, "agreement_text")).is_empty() => Ok(card),
        _ => Err(invalid("paymentMethodId", "There is no agreement to automatic payment: that is not one of this Contact's saved cards.").into()),
    }
}

async fn schedule_row(ctx: &Ctx, place: &Place, id: &str, lock: bool) -> Result<Value, Error> {
    let sql = format!(
        "SELECT * FROM payments.schedules WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL{}",
        if lock { " FOR UPDATE" } else { "" }
    );
    sql_one(db_of(ctx)?, &sql, params![place.sub_account_id.as_str(), place.account_id.as_str(), id]).await?.ok_or_else(|| not_found().into())
}

fn utc_year(year: i64) -> i64 {
    if (0..=99).contains(&year) { 1900 + year } else { year }
}

fn last_day(year: i64, month: i64) -> i64 {
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn week_date(y: i64, m: i64, d: i64, step: i64) -> Option<String> {
    let days = days_from_civil(utc_year(y), m, 1).checked_add(d - 1)?.checked_add(step)?;
    if days.checked_mul(DAY_MS).is_none_or(|ms| ms.abs() > 8_640_000_000_000_000) {
        return None;
    }
    let (year, month, day) = civil_from_days(days);
    if year > 9999 {
        return None;
    }
    Some(if year < 0 { format!("-{:06}-{month:02}-{day:02}", -year) } else { format!("{year:04}-{month:02}-{day:02}") })
}

pub fn issue_dates(starts_on: &str, interval: &str, every: i64, count: Option<i64>, ends_on: Option<&str>) -> Vec<String> {
    let parts: Vec<Option<i64>> = starts_on.split('-').map(|p| p.parse::<i64>().ok()).collect();
    let limit = count.unwrap_or(if ends_on.is_none() { 12 } else { 1000 });
    let mut out: Vec<String> = Vec::new();
    let (Some(Some(y)), Some(Some(m)), Some(Some(d))) = (parts.first().copied(), parts.get(1).copied(), parts.get(2).copied()) else { return out };
    let mut k: i64 = 0;
    while (out.len() as i64) < limit {
        let date = if interval == "week" {
            match every.checked_mul(7).and_then(|w| w.checked_mul(k)).and_then(|step| week_date(y, m, d, step)) {
                Some(date) => date,
                None => break,
            }
        } else {
            let Some(months) = (if interval == "month" { every.checked_mul(k) } else { every.checked_mul(12).and_then(|e| e.checked_mul(k)) }) else { break };
            let Some(offset) = (m - 1).checked_add(months) else { break };
            let year = y + offset.div_euclid(12);
            let month = offset.rem_euclid(12) + 1;
            format!("{year}-{month:02}-{:02}", d.min(last_day(utc_year(year), month)))
        };
        if ends_on.is_some_and(|end| date.as_str() > end) {
            break;
        }
        if date.len() != 10 || date.as_str() > "9999-12-31" {
            break;
        }
        out.push(date);
        k += 1;
    }
    out
}

fn check_plan(starts_on: &str, interval: &str, every: i64, count: Option<i64>, ends_on: Option<&str>) -> Result<(), Error> {
    if count.is_some_and(|c| c > MOST_INVOICES) {
        return Err(invalid("count", format!("A schedule issues at most {MOST_INVOICES} invoices; for more, leave the count open or give an end date.")).into());
    }
    let dates = issue_dates(starts_on, interval, every, count, ends_on);
    let wanted = count.unwrap_or(if ends_on.is_none() { 12 } else { 0 });
    if (dates.len() as i64) < wanted {
        return Err(invalid(if count.is_none() { "every" } else { "count" }, "The schedule would run past the year 9999. Give fewer invoices or a shorter interval.").into());
    }
    Ok(())
}

pub fn schedule_out(row: &Value) -> Value {
    let starts_on = day(get(row, "starts_on"));
    let ends_on = ends_on_of(row);
    let count = opt_i64(row, "count");
    let channels: Vec<String> = strings_of(get(row, "channels")).into_iter().filter(|c| c == "email" || c == "sms").collect();
    json!({
        "id": get(row, "id"),
        "name": get(row, "name"),
        "contactId": get(row, "contact_id"),
        "interval": get(row, "interval"),
        "every": n(row, "every"),
        "startsOn": starts_on,
        "timeZone": get(row, "time_zone"),
        "count": count,
        "endsOn": ends_on,
        "lines": get(row, "lines"),
        "upcoming": issue_dates(&starts_on, &st(row, "interval"), n(row, "every"), count, ends_on.as_deref()),
        "nextIssueOn": next_issue(row),
        "issuedInvoiceIds": get(row, "issued_invoice_ids"),
        "autoCharge": !is_null(row, "payment_method_id"),
        "paymentMethodId": get(row, "payment_method_id"),
        "channels": channels,
    })
}

struct InvoiceFill {
    values: Vec<(&'static str, String)>,
    texts: Vec<(&'static str, String)>,
}

impl Fill for InvoiceFill {
    fn value(&self, field: &str, _spot: &FillSpot) -> Option<String> {
        let own = |list: &[(&'static str, String)], key: &str| list.iter().find(|(k, _)| *k == key).map(|(_, v)| v.clone());
        own(&self.values, field).or_else(|| field.strip_prefix("data.").and_then(|rest| own(&self.texts, rest)))
    }

    fn known(&self, _field: &str) -> bool {
        true
    }
}

async fn invoice_pdf(ctx: &Ctx, deps: &Deps, place: &Place, row: &Value, out: &Value, customer: &str) -> Result<(Vec<u8>, u32), Error> {
    let layout = starter("invoice").ok_or_else(|| Error::other("the invoice layout is missing"))?;
    let currency = st(row, "currency");
    let m = |amount_micros: i64| json!({ "amountMicros": amount_micros, "currency": currency });
    let amount_of = |key: &str| n(get(out, key), "amountMicros");
    let mut taxes: BTreeMap<i64, i64> = BTreeMap::new();
    for line in arr(row, "lines") {
        if n(line, "taxMicros") != 0 {
            *taxes.entry(n(line, "taxRateBps")).or_insert(0) += n(line, "taxMicros");
        }
    }
    let mut totals = Map::new();
    totals.insert("subtotal".into(), m(amount_of("subtotal")));
    totals.insert(
        "taxes".into(),
        Value::Array(taxes.iter().map(|(bps, amount)| json!({ "name": "Tax", "rate": js_num(*bps as f64 / 100.0), "amount": m(*amount) })).collect()),
    );
    totals.insert("discount".into(), m(amount_of("discountTotal")));
    totals.insert("total".into(), m(n(row, "total_micros")));
    totals.insert("paid".into(), m(amount_of("amountPaid")));
    totals.insert("refunded".into(), m(amount_of("amountRefunded")));
    totals.insert("amountDue".into(), m(amount_of("amountDue")));
    if let Some(parts) = get(out, "paymentSchedule").as_array() {
        let labelled: Vec<Value> = parts
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let paid = n(get(p, "paid"), "amountMicros");
                let left = n(get(p, "amount"), "amountMicros") - paid;
                let label = if paid > 0 && left > 0 {
                    format!("Part {}, {} left{}", i + 1, format(left, &currency), if st(p, "status") == "overdue" { ", overdue" } else { "" })
                } else {
                    format!("Part {}", i + 1)
                };
                json!({ "label": label, "dueOn": get(p, "dueOn"), "amount": m(n(get(p, "amount"), "amountMicros")) })
            })
            .collect();
        totals.insert("parts".into(), Value::Array(labelled));
    }
    if !get(out, "tips").is_null() {
        totals.insert("tipsNote".into(), json!("Any tip shown on the invoice page is optional."));
    }
    let number = st(row, "number");
    let issued_on = st(out, "issuedOn");
    let status = format!("Status: {}", st(out, "status"));
    let mut data = Map::new();
    data.insert("number".into(), json!(number));
    data.insert("issuedOn".into(), json!(issued_on));
    data.insert("dueOn".into(), get(out, "dueOn").clone());
    data.insert("status".into(), json!(status));
    data.insert(
        "lines".into(),
        Value::Array(
            arr(row, "lines")
                .iter()
                .map(|l| {
                    json!({
                        "name": get(l, "description"),
                        "quantity": get(l, "quantity"),
                        "unitPrice": m(n(l, "unitMicros")),
                        "amount": m((numf(get(l, "unitMicros")) * numf(get(l, "quantity"))) as i64),
                    })
                })
                .collect(),
        ),
    );
    data.insert("totals".into(), Value::Object(totals));
    let theme = match ctx.tools().call(BRAND_THEME, json!({})).await? {
        CallResult::Ok { data, .. } => serde_json::from_value::<BrandTheme>(data).ok(),
        CallResult::Err(_) => None,
    };
    let business = sql_one(db_of(ctx)?, "SELECT name FROM sub_accounts WHERE id = $1 AND account_id = $2", params![place.sub_account_id.as_str(), place.account_id.as_str()]).await?;
    let fill = InvoiceFill {
        values: vec![("contact.full_name", customer.to_owned()), ("sub_account.name", business.as_ref().map(|b| st(b, "name")).unwrap_or_default())],
        texts: vec![("number", number.clone()), ("issuedOn", issued_on.clone()), ("dueOn", st(out, "dueOn")), ("status", status)],
    };
    let rendered = render_pdf(
        &deps.platform.seams,
        &layout.document,
        PrintOptions {
            title: format!("Invoice {number}"),
            saved_at: Some(format!("{issued_on}T00:00:00.000Z")),
            tokens: resolve_tokens(theme.as_ref(), None),
            fill: Arc::new(fill),
            data: Some(data),
            base: None,
            field: None,
            image: None,
            sandbox: None,
            max_pages: None,
            owner: Some(place.sub_account_id.clone()),
        },
    )
    .await?;
    Ok((rendered.bytes, rendered.pages))
}

fn reasons_of(results: &[Value]) -> String {
    results
        .iter()
        .map(|r| {
            let reason = s(r, "reason").unwrap_or_default();
            reason.strip_prefix("Not sent: ").map(str::to_owned).unwrap_or(reason)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn in_given_order(ids: &[String], out: &[Value]) -> Vec<Value> {
    ids.iter().filter_map(|id| out.iter().find(|o| st(get(o, "invoice"), "id") == *id).cloned()).collect()
}

fn contact_to_send(row: &Value, contact: &Value, takes: Option<String>) -> Value {
    json!({ "row": row, "name": get(contact, "name"), "email": get(contact, "email"), "phone": get(contact, "phone"), "takes": takes })
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let contact_id = st(&input, "contactId");
    take_referenced(&ctx, &place, &[Some(contact_id.clone()), s(&input, "companyId"), s(&input, "opportunityId")], &[]).await?;
    visible_contact_or_missing(&ctx, &place, &contact_id, "contact", false).await?;
    if let Some(company_id) = filled(&input, "companyId") {
        visible_contact_or_missing(&ctx, &place, &company_id, "company", false).await?;
    }
    if let Some(opportunity_id) = filled(&input, "opportunityId") {
        visible_contact_or_missing(&ctx, &place, &opportunity_id, "opportunity", false).await?;
    }
    let lines = arr(&input, "lines");
    if lines.is_empty() {
        return Err(invalid("lines", "An invoice needs at least one line.").into());
    }
    let issued_on = s(&input, "issuedOn").unwrap_or_else(|| today(ctx.now()));
    let settings = settings_of(db, &place, false).await?;
    let account = sales_account(db, &place).await?;
    let methods: Vec<Value> = match input.get("methods") {
        Some(given) => given.as_array().cloned().unwrap_or_default(),
        None => arr(get(&settings, "methods"), "invoices").to_vec(),
    };
    check_methods(&deps, account.as_ref(), &methods, "methods").await?;
    let account_id = account.as_ref().map(|a| st(a, "id"));
    let buyer = buyer(&ctx, &place, &contact_id).await?;
    let book = tax_book(
        db,
        &place,
        TaxBookOptions { settings: Some(&settings), deps: Some(&deps), payment_account_id: account_id.as_deref(), automatic: input.get("automaticTax").and_then(Value::as_bool) },
    )
    .await?;
    let priced = price_lines(db, &place, lines, &buyer, &book, "lines", input.get("discount").filter(|d| !d.is_null()), None).await?;
    let payment_schedule = match input.get("paymentSchedule").filter(|p| !p.is_null()) {
        Some(given) => parts_json(&parts_stored(given.as_array().map(Vec::as_slice).unwrap_or(&[]), priced.total, &priced.currency, &issued_on, "paymentSchedule")?),
        None => Value::Null,
    };
    let named = s(&input, "dueOn");
    let otherwise = named.clone().unwrap_or_else(|| add_days(&issued_on, due_days_of(&settings)));
    let due_on = due_date(&payment_schedule, named.as_deref(), otherwise)?;
    if due_on < issued_on {
        return Err(invalid("dueOn", format!("The due date {due_on} is before the issue date {issued_on}.")).into());
    }
    let discount = discount_stored(input.get("discount"));
    let tips = match input.get("tips") {
        None => default_tips(&settings, &priced.currency),
        Some(given) => tips_stored(Some(given), &priced.currency, "tips")?,
    };
    let late_fee = late_fee_stored(input.get("lateFee"), &priced.currency, "lateFee")?;
    let row = insert_invoice(
        &ctx,
        &place,
        &json!({
            "contactId": contact_id,
            "priced": priced_json(&priced),
            "issuedOn": issued_on,
            "dueOn": due_on,
            "allowPartial": input.get("allowPartial").and_then(Value::as_bool).unwrap_or_else(|| partial_allowed(&settings)),
            "methods": methods,
            "account": account,
            "kind": "invoice",
            "companyId": get(&input, "companyId"),
            "opportunityId": get(&input, "opportunityId"),
            "terms": s(&input, "terms").or_else(|| invoice_terms(&settings)),
            "name": get(&input, "name"),
            "numberPrefix": get(&input, "numberPrefix"),
            "discount": discount,
            "automaticTax": get(&input, "automaticTax"),
            "tips": tips,
            "paymentSchedule": payment_schedule,
            "lateFee": late_fee,
        }),
    )
    .await?;
    Ok(invoice_out(&page_links(&deps, &place).await?, &row, ctx.now()))
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let id = st(&input, "id");
    let row = lock_under(&ctx, &place, "invoice", std::slice::from_ref(&id), || invoice_row(db, &place, &id, true), &[s(&input, "contactId"), s(&input, "opportunityId")], &[]).await?;
    let row = row.ok_or_else(not_found)?;
    let row_contact = st(&row, "contact_id");
    visible_contact_or_missing(&ctx, &place, &row_contact, "contact", false).await?;
    if st(&row, "state") != "draft" {
        return Err(invalid("id", "Only a draft invoice can be changed: void it with payments.invoices.void, or refund its payments with payments.refunds.create, instead.").into());
    }
    let account = match s(&row, "payment_account_id") {
        Some(account_id) => account_of(db, &ctx.tenant, &account_id, false).await?,
        None => None,
    };
    if let Some(methods) = input.get("methods").and_then(Value::as_array) {
        check_methods(&deps, account.as_ref(), methods, "methods").await?;
    }
    let contact_id = s(&input, "contactId").unwrap_or_else(|| row_contact.clone());
    if contact_id != row_contact {
        visible_contact_or_missing(&ctx, &place, &contact_id, "contact", false).await?;
    }
    let row_opportunity = get(&row, "opportunity_id").clone();
    let opportunity_id = input.get("opportunityId").cloned().unwrap_or_else(|| row_opportunity.clone());
    if let Some(opportunity) = opportunity_id.as_str() {
        if opportunity_id != row_opportunity {
            visible_contact_or_missing(&ctx, &place, opportunity, "opportunity", false).await?;
        }
    }
    let row_issued = day(get(&row, "issued_on"));
    let issued_on = s(&input, "issuedOn").unwrap_or_else(|| row_issued.clone());
    let discount = match input.get("discount") {
        None => discount_given(Some(get(&row, "discount"))).unwrap_or(Value::Null),
        Some(given) => given.clone(),
    };
    let row_automatic = get(&row, "automatic_tax").clone();
    let automatic_tax = input.get("automaticTax").cloned().unwrap_or_else(|| row_automatic.clone());
    let again = input.get("lines").is_some() || contact_id != row_contact || input.get("discount").is_some() || automatic_tax != row_automatic;
    let kept_given = if input.get("lines").is_none() && again { Some(kept_lines(db, &place, &row).await?) } else { None };
    let given: Option<&[Value]> = match input.get("lines") {
        Some(lines) => Some(lines.as_array().map(Vec::as_slice).unwrap_or(&[])),
        None => kept_given.as_deref(),
    };
    let row_currency = st(&row, "currency");
    let payment_account_id = s(&row, "payment_account_id");
    let priced = draft_lines(
        &ctx,
        &deps,
        &place,
        DraftSale { contact_id: &contact_id, payment_account_id: payment_account_id.as_deref(), automatic_tax: automatic_tax.as_bool(), discount: Some(&discount).filter(|d| !d.is_null()) },
        given,
        "An invoice",
        arr(&row, "lines"),
        Some(&row_currency),
    )
    .await?;
    let currency = priced.as_ref().map_or_else(|| row_currency.clone(), |p| p.currency.clone());
    let total = priced.as_ref().map_or_else(|| n(&row, "total_micros"), |p| p.total);
    if currency != row_currency {
        let late_fee = get(&row, "late_fee");
        let stale = if input.get("discount").is_none() && s(get(&row, "discount"), "kind").as_deref() == Some("amount") {
            Some("discount")
        } else if input.get("tips").is_none() && s(get(&row, "tips"), "kind").as_deref() == Some("amount") {
            Some("tips")
        } else if input.get("lateFee").is_none() && !late_fee.is_null() && (s(late_fee, "kind").as_deref() == Some("amount") || !get(late_fee, "maxMicros").is_null()) {
            Some("lateFee")
        } else if input.get("paymentSchedule").is_none() && get(&row, "payment_schedule").as_array().is_some_and(|parts| parts.iter().any(|p| p.get("bps") == Some(&Value::Null))) {
            Some("paymentSchedule")
        } else {
            None
        };
        if let Some(stale) = stale {
            return Err(invalid(stale, format!("Its lines are now in {currency}, and this was given in {row_currency}: give it again in {currency}, or null for none.")).into());
        }
    }
    let row_schedule = get(&row, "payment_schedule").clone();
    let payment_schedule = match input.get("paymentSchedule") {
        Some(Value::Null) => Value::Null,
        Some(given) => parts_json(&parts_stored(given.as_array().map(Vec::as_slice).unwrap_or(&[]), total, &currency, &issued_on, "paymentSchedule")?),
        None if !row_schedule.is_null() && (total != n(&row, "total_micros") || issued_on != row_issued) => {
            parts_json(&parts_for(&parts_of(&row_schedule), total, &currency, &issued_on, "paymentSchedule")?)
        }
        None => row_schedule.clone(),
    };
    let named = s(&input, "dueOn");
    let due_on = due_date(&payment_schedule, named.as_deref(), named.clone().unwrap_or_else(|| day(get(&row, "due_on"))))?;
    if due_on < issued_on {
        return Err(invalid(
            if input.get("dueOn").is_none() && input.get("issuedOn").is_some() { "issuedOn" } else { "dueOn" },
            format!("The due date {due_on} is before the issue date {issued_on}."),
        )
        .into());
    }
    let row_lines = get(&row, "lines").clone();
    let tips = match input.get("tips") {
        None => get(&row, "tips").clone(),
        Some(given) => tips_stored(Some(given), &currency, "tips")?.unwrap_or(Value::Null),
    };
    let late_fee = match input.get("lateFee") {
        None => get(&row, "late_fee").clone(),
        Some(given) => late_fee_stored(Some(given), &currency, "lateFee")?.unwrap_or(Value::Null),
    };
    let next = json!({
        "lines": priced.as_ref().map_or_else(|| row_lines.clone(), Priced::lines_json),
        "currency": currency,
        "subtotal_micros": priced.as_ref().map_or_else(|| n(&row, "subtotal_micros"), |p| p.subtotal),
        "tax_micros": priced.as_ref().map_or_else(|| n(&row, "tax_micros"), |p| p.tax),
        "total_micros": total,
        "contact_id": contact_id,
        "opportunity_id": opportunity_id,
        "issued_on": issued_on,
        "due_on": due_on,
        "allow_partial": input.get("allowPartial").cloned().unwrap_or_else(|| get(&row, "allow_partial").clone()),
        "methods": input.get("methods").cloned().unwrap_or_else(|| get(&row, "methods").clone()),
        "terms": input.get("terms").cloned().unwrap_or_else(|| get(&row, "terms").clone()),
        "name": input.get("name").cloned().unwrap_or_else(|| get(&row, "name").clone()),
        "number": match s(&input, "numberPrefix") { None => get(&row, "number").clone(), Some(prefix) => json!(renumbered(&st(&row, "number"), &prefix)) },
        "discount": discount_stored(Some(&discount)),
        "automatic_tax": automatic_tax,
        "tips": tips,
        "payment_schedule": payment_schedule,
        "late_fee": late_fee,
    });
    let was = json!({
        "lines": row_lines,
        "currency": row_currency,
        "subtotal_micros": n(&row, "subtotal_micros"),
        "tax_micros": n(&row, "tax_micros"),
        "total_micros": n(&row, "total_micros"),
        "contact_id": row_contact,
        "opportunity_id": row_opportunity,
        "issued_on": row_issued,
        "due_on": day(get(&row, "due_on")),
        "allow_partial": get(&row, "allow_partial"),
        "methods": get(&row, "methods"),
        "terms": get(&row, "terms"),
        "name": get(&row, "name"),
        "number": get(&row, "number"),
        "discount": get(&row, "discount"),
        "automatic_tax": row_automatic,
        "tips": get(&row, "tips"),
        "payment_schedule": row_schedule,
        "late_fee": get(&row, "late_fee"),
    });
    if same_value(&next, &was) {
        return Ok(kept(&ctx, invoice_out(&page_links(&deps, &place).await?, &row, ctx.now())));
    }
    let column = |key: &str| Param::from(get(&next, key));
    change_draft(
        &ctx,
        "invoice",
        &place,
        &id,
        vec![
            ("lines", Param::from(stringify(get(&next, "lines")))),
            ("currency", column("currency")),
            ("subtotal_micros", column("subtotal_micros")),
            ("tax_micros", column("tax_micros")),
            ("total_micros", column("total_micros")),
            ("contact_id", column("contact_id")),
            ("opportunity_id", column("opportunity_id")),
            ("issued_on", column("issued_on")),
            ("due_on", column("due_on")),
            ("allow_partial", column("allow_partial")),
            ("methods", column("methods")),
            ("terms", column("terms")),
            ("name", column("name")),
            ("number", column("number")),
            ("discount", json_or_null(get(&next, "discount"))),
            ("automatic_tax", column("automatic_tax")),
            ("tips", json_or_null(get(&next, "tips"))),
            ("payment_schedule", json_or_null(get(&next, "payment_schedule"))),
            ("late_fee", json_or_null(get(&next, "late_fee"))),
        ],
    )
    .await?;
    let after = invoice_row(db, &place, &id, false).await?.ok_or_else(not_found)?;
    Ok(invoice_out(&page_links(&deps, &place).await?, &after, ctx.now()))
}

async fn duplicate(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let id = st(&input, "id");
    let row = lock_under(&ctx, &place, "invoice", std::slice::from_ref(&id), || invoice_row(db, &place, &id, true), &[], &[]).await?;
    let Some(row) = row.filter(|r| st(r, "kind") != "payment-link") else { return Err(not_found().into()) };
    let contact_id = st(&row, "contact_id");
    visible_contact_or_missing(&ctx, &place, &contact_id, "contact", false).await?;
    let settings = settings_of(db, &place, false).await?;
    let account = sales_account(db, &place).await?;
    let account_id = account.as_ref().map(|a| st(a, "id"));
    let row_automatic = get(&row, "automatic_tax").as_bool();
    let book = match tax_book(db, &place, TaxBookOptions { settings: Some(&settings), deps: Some(&deps), payment_account_id: account_id.as_deref(), automatic: row_automatic }).await {
        Ok(book) => book,
        Err(_) => tax_book(db, &place, TaxBookOptions { settings: Some(&settings), deps: Some(&deps), payment_account_id: account_id.as_deref(), automatic: None }).await?,
    };
    let lines: Vec<Value> = kept_lines(db, &place, &row)
        .await?
        .into_iter()
        .map(|mut line| {
            if let Some(fields) = line.as_object_mut() {
                fields.remove("id");
            }
            line
        })
        .collect();
    let number = st(&row, "number");
    if lines.is_empty() {
        return Err(invalid("id", format!("Invoice {number} has no lines to copy.")).into());
    }
    let buyer = buyer(&ctx, &place, &contact_id).await?;
    let discount = discount_given(Some(get(&row, "discount")));
    let priced = price_lines(db, &place, &lines, &buyer, &book, "lines", discount.as_ref(), None).await?;
    let issued_on = today(ctx.now());
    let later = ((day_start(&issued_on) - day_start(&day(get(&row, "issued_on")))) as f64 / DAY_MS as f64).round() as i64;
    let mut payment_schedule = Value::Null;
    let row_schedule = get(&row, "payment_schedule");
    if !row_schedule.is_null() {
        let moved: Vec<Value> = parts_given(&parts_of(row_schedule))
            .into_iter()
            .map(|mut part| {
                let due_on = add_days(&st(&part, "dueOn"), later);
                part["dueOn"] = json!(due_on);
                part
            })
            .collect();
        match parts_stored(&moved, priced.total, &priced.currency, &issued_on, "paymentSchedule") {
            Ok(parts) => payment_schedule = parts_json(&parts),
            Err(error) if error.code == ErrorCode::InvalidInput => {}
            Err(error) => return Err(error.into()),
        }
    }
    let supported = methods_of(&deps, account.as_ref()).await?;
    let digits = number_digits(&number, "invoice");
    let methods: Vec<Value> = arr(&row, "methods").iter().filter(|m| supported.contains(&js_string(m))).cloned().collect();
    let due_on = due_date(&payment_schedule, None, add_days(&day(get(&row, "due_on")), later))?;
    let made = insert_invoice(
        &ctx,
        &place,
        &json!({
            "contactId": contact_id,
            "priced": priced_json(&priced),
            "issuedOn": issued_on,
            "dueOn": due_on,
            "allowPartial": get(&row, "allow_partial"),
            "methods": methods,
            "account": account,
            "kind": "invoice",
            "companyId": get(&row, "company_id"),
            "opportunityId": get(&row, "opportunity_id"),
            "terms": get(&row, "terms"),
            "name": get(&row, "name"),
            "numberPrefix": digits.map(|d| number[..number.len() - d.len()].to_owned()),
            "discount": get(&row, "discount"),
            "automaticTax": if row_automatic == Some(true) && book.automatic.is_none() { Value::Null } else { get(&row, "automatic_tax").clone() },
            "tips": get(&row, "tips"),
            "paymentSchedule": payment_schedule,
            "lateFee": get(&row, "late_fee"),
        }),
    )
    .await?;
    Ok(invoice_out(&page_links(&deps, &place).await?, &made, ctx.now()))
}

async fn pdf(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let row = invoice_row(db_of(&ctx)?, &place, &st(&input, "id"), false).await?.ok_or_else(not_found)?;
    let contact = visible_contact_or_missing(&ctx, &place, &st(&row, "contact_id"), "contact", true).await?;
    let out = invoice_out(&page_links(&deps, &place).await?, &row, ctx.now());
    let (bytes, pages) = invoice_pdf(&ctx, &deps, &place, &row, &out, &st(&contact, "name")).await?;
    Ok(json!({ "invoice": out, "pages": pages, "pdfBase64": base64::engine::general_purpose::STANDARD.encode(bytes) }))
}

async fn send(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let given_ids = strings_of(get(&input, "ids"));
    let mut ids = crate::util::unique(given_ids.iter().cloned());
    ids.sort();
    let locked = lock_under(
        &ctx,
        &place,
        "invoice",
        &ids,
        || async {
            let mut held = Vec::new();
            for id in &ids {
                held.push(invoice_row(db, &place, id, true).await?);
            }
            Ok(held)
        },
        &[],
        &[],
    )
    .await?;
    let mut found: Vec<Value> = Vec::new();
    for row in locked {
        let Some(row) = row else { return Err(not_found().into()) };
        let takes = if is_null(&row, "payment_account_id") && st(&row, "state") != "void" {
            payable_on_or_by_hand(db, &place, sales_account(db, &place).await?, "ids").await?.map(|a| st(&a, "id"))
        } else {
            None
        };
        let contact = visible_contact_or_missing(&ctx, &place, &st(&row, "contact_id"), "contact", false).await?;
        found.push(contact_to_send(&row, &contact, takes));
    }
    let mut picked: Vec<String> = Vec::new();
    for (i, pick) in arr(&input, "to").iter().enumerate() {
        let contact_id = st(pick, "contactId");
        if !found.iter().any(|one| st(get(one, "row"), "contact_id") == contact_id) {
            return Err(invalid(format!("to.{i}.contactId"), "This Contact is not the Contact of these invoices.").into());
        }
        if picked.contains(&contact_id) {
            return Err(invalid(format!("to.{i}.contactId"), "This Contact is named twice.").into());
        }
        picked.push(contact_id.clone());
        let mut chosen: Vec<(&str, String)> = Vec::new();
        if let Some(asked) = s(pick, "email") {
            chosen.push(("email", chosen_address(&ctx, &place, &contact_id, "email", &asked, &format!("to.{i}.email")).await?));
        }
        if let Some(asked) = s(pick, "phone") {
            chosen.push(("phone", chosen_address(&ctx, &place, &contact_id, "sms", &asked, &format!("to.{i}.phone")).await?));
        }
        for one in found.iter_mut().filter(|one| st(get(one, "row"), "contact_id") == contact_id) {
            for (key, address) in &chosen {
                one[*key] = json!(address);
            }
        }
    }
    let channels = strings_of(get(&input, "channels"));
    let links = page_links(&deps, &place).await?;
    let mut out: Vec<Value> = Vec::new();
    if channels.is_empty() {
        let mut marked = 0;
        for one in &found {
            let row = get(one, "row");
            if st(row, "state") == "void" {
                return Err(invalid("ids", format!("Invoice {} is void, so it is not sent.", st(row, "number"))).into());
            }
            let shown_row = if st(row, "state") == "draft" {
                marked += 1;
                mark_sent(&ctx, &place, row, s(one, "takes").as_deref()).await?
            } else {
                row.clone()
            };
            out.push(json!({ "invoice": invoice_out(&links, &shown_row, ctx.now()), "results": [] }));
        }
        let answer = json!({ "invoices": in_given_order(&given_ids, &out) });
        return Ok(if marked == 0 { kept(&ctx, answer) } else { answer });
    }
    let texts: Vec<(&Value, Option<String>)> = found.iter().map(|one| (get(one, "row"), s(one, "phone"))).collect();
    price_invoice_texts(&ctx, &place, &links, &texts, &channels, None).await?;
    let asked: Vec<&str> = channels.iter().map(String::as_str).collect();
    for one in &found {
        out.push(send_invoice(&ctx, &place, &links, one, &asked, None).await?);
    }
    if !out.iter().any(|o| arr(o, "results").iter().any(|r| b(r, "sent"))) {
        let results: Vec<Value> = out.iter().flat_map(|o| arr(o, "results").to_vec()).collect();
        return Err(invalid("channels", format!("Nothing was sent: {}", reasons_of(&results))).into());
    }
    Ok(json!({ "invoices": in_given_order(&given_ids, &out) }))
}

async fn pay(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let visitor = ctx.tenant.principal.kind == PrincipalKind::Visitor;
    let saved = input.get("paymentMethodId").is_some_and(|v| !v.is_null());
    if saved && visitor {
        return Err(invalid("paymentMethodId", "A saved card is charged by staff. Pay with a card in the payment form.").into());
    }
    let token = s(&input, "token");
    let mut row: Option<Value> = None;
    if let Some(token) = &token {
        let found = sql_one(
            db,
            "SELECT id FROM payments.invoices WHERE sub_account_id = $1 AND account_id = $2 AND pay_token = $3 AND deleted_at IS NULL",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), token.as_str()],
        )
        .await?;
        if let Some(found) = found {
            let id = st(&found, "id");
            row = lock_under(&ctx, &place, "invoice", std::slice::from_ref(&id), || invoice_row(db, &place, &id, true), &[], &[]).await?;
        }
    } else if let (Some(id), true, false) = (s(&input, "id"), saved, visitor) {
        row = lock_under(&ctx, &place, "invoice", std::slice::from_ref(&id), || invoice_row(db, &place, &id, true), &[], &[]).await?;
        if let Some(row) = &row {
            visible_contact_or_missing(&ctx, &place, &st(row, "contact_id"), "contact", false).await?;
        }
    } else {
        return Err(invalid("token", "Pay with the invoice page's token, or as staff with the invoice id and a saved card.").into());
    }
    let row = row.ok_or_else(not_found)?;
    let mut paying = input.clone();
    paying["onPage"] = json!(token.is_some() && !saved && payer_on_page(&ctx));
    let payment = pay_invoice_row(&ctx, &deps, &place, &row, &paying).await?;
    let after = invoice_row(db, &place, &st(&row, "id"), false).await?.ok_or_else(not_found)?;
    let out = json!({ "invoice": invoice_out(&page_links(&deps, &place).await?, &after, ctx.now()), "payment": payment_out(&payment) });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

const BRAND_THEME: &str = "brands.theme.get";

const PAGE_KEYS: [&str; 17] =
    ["number", "name", "status", "currency", "lines", "subtotal", "tax", "total", "amountPaid", "amountDue", "dueOn", "discountTotal", "tips", "paymentSchedule", "nextDueOn", "terms", "allowPartial"];

fn page_invoice() -> Schema {
    let whole = invoice();
    let picked: Vec<(&str, Schema)> = PAGE_KEYS.iter().map(|k| (*k, whole.field(k).cloned().unwrap_or_else(z::never))).collect();
    z::object(picked).extend([("dueNow", money_schema()), ("attachments", z::array(z::string()))])
}

async fn page_row(db: &Db, place: &Place, token: &str) -> Result<Value, Error> {
    let found = sql_one(
        db,
        "SELECT id FROM payments.invoices WHERE sub_account_id = $1 AND account_id = $2 AND pay_token = $3 AND state <> 'draft' AND deleted_at IS NULL",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), token],
    )
    .await?;
    let row = match found {
        Some(found) => invoice_row(db, place, &st(&found, "id"), false).await?,
        None => None,
    };
    Ok(row.ok_or_else(not_found)?)
}

async fn invoice_page_pdf(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let row = page_row(db, &place, &st(&input, "token")).await?;
    let out = invoice_out(&page_links(&deps, &place).await?, &row, ctx.now());
    let customer = contact_info(db, &place, s(&row, "contact_id").as_deref()).await?.map(|c| c.name).unwrap_or_default();
    let (bytes, pages) = invoice_pdf(&ctx, &deps, &place, &row, &out, &customer).await?;
    Ok(json!({ "pages": pages, "pdfBase64": base64::engine::general_purpose::STANDARD.encode(bytes) }))
}

async fn invoice_page(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let row = page_row(db, &place, &st(&input, "token")).await?;
    let out = invoice_out(&page_links(&deps, &place).await?, &row, ctx.now());
    let methods = strings_of(get(&row, "methods"));
    let amount_due = n(get(&out, "amountDue"), "amountMicros");
    let mut fields_url = Value::Null;
    let mut card_provider = Value::Null;
    let account = match s(&row, "payment_account_id") {
        Some(account_id) if amount_due > 0 && methods.iter().any(|m| m == "card") => account_of(db, &ctx.tenant, &account_id, false).await?,
        _ => None,
    };
    if let Some(account) = account.as_ref().filter(|a| can_take_payments(a)) {
        let provider = provider_of(&deps, &st(account, "provider")).await?;
        card_provider = json!(provider_name(provider.as_ref()));
        let setup = provider
            .start_card_setup(CardSetupRequest { provider_account_id: st(account, "provider_account_id"), customer: st(&row, "contact_id"), idempotency_key: format!("invoice-page:{}", st(&row, "id")) })
            .await
            .map_err(provider_error)?;
        fields_url = json!(provider.card_fields_or_refusal(CardFieldsRequest { provider_account_id: st(account, "provider_account_id"), setup_id: setup.setup_id }).map_err(provider_error)?.url);
    }
    let currency = st(&row, "currency");
    let schedule = get(&row, "payment_schedule");
    let due_now = if st(&row, "state") == "void" {
        0
    } else if schedule.is_null() {
        due_of(&row)
    } else {
        part_amounts(&parts_of(schedule), covered_of(&row), &today(ctx.now())).0
    };
    let manual_methods = if amount_due > 0 && st(&row, "state") != "void" { offered_manual_methods(db, &place).await? } else { Vec::new() };
    let fee_account = match s(&row, "payment_account_id") {
        Some(account_id) if due_now > 0 => match account {
            Some(account) => Some(account),
            None => account_of(db, &ctx.tenant, &account_id, false).await?,
        },
        _ => None,
    };
    let page_methods: Vec<&str> = methods.iter().map(String::as_str).collect();
    let processing_fee = fee_shown(fee_account.as_ref(), due_now, &currency, &page_methods);
    let mut shown_invoice = Map::new();
    for key in PAGE_KEYS {
        shown_invoice.insert(key.into(), get(&out, key).clone());
    }
    shown_invoice.insert("dueNow".into(), json!({ "amountMicros": due_now, "currency": currency }));
    shown_invoice.insert("attachments".into(), Value::Array(arr(&out, "attachments").iter().map(|a| get(a, "name").clone()).collect()));
    Ok(json!({
        "business": business_name(db, &place).await?,
        "businessLogoUrl": business_logo(&ctx, db, &place).await?,
        "theme": checkout_theme(db, &place).await?,
        "invoice": shown_invoice,
        "fieldsUrl": fields_url,
        "provider": card_provider,
        "manualMethods": manual_methods,
        "processingFee": processing_fee,
    }))
}

async fn invoice_page_view(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let found = sql_one(
        db,
        "SELECT id, state FROM payments.invoices WHERE sub_account_id = $1 AND account_id = $2 AND pay_token = $3 AND state <> 'draft' AND deleted_at IS NULL",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), st(&input, "token")],
    )
    .await?
    .ok_or_else(not_found)?;
    if st(&found, "state") == "void" {
        return Ok(kept(&ctx, json!({ "counted": false })));
    }
    let id = st(&found, "id");
    let now = iso_ms(ctx.now());
    let marked = sql_one(
        db,
        "UPDATE payments.invoices SET last_viewed_event_at = $4::timestamptz
          WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND state <> 'void' AND (last_viewed_event_at IS NULL OR last_viewed_event_at <= $4::timestamptz - interval '24 hours')
          RETURNING id",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str(), now.as_str()],
    )
    .await?;
    if marked.is_none() {
        return Ok(kept(&ctx, json!({ "counted": false })));
    }
    if let Some(value) = snap_place(db, "invoice", &place, &id).await? {
        invoice_event(&ctx, &place, "payments.invoice.viewed", &id, &value.value, Map::new()).await?;
    }
    Ok(json!({ "counted": true }))
}

async fn remind(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let id = st(&input, "id");
    let row = lock_under(&ctx, &place, "invoice", std::slice::from_ref(&id), || invoice_row(db, &place, &id, true), &[], &[]).await?;
    let row = row.ok_or_else(not_found)?;
    let contact = visible_contact_or_missing(&ctx, &place, &st(&row, "contact_id"), "contact", false).await?;
    let number = st(&row, "number");
    if st(&row, "state") == "draft" {
        return Err(invalid("id", format!("Invoice {number} has not been sent yet: send it with payments.invoices.send.")).into());
    }
    if st(&row, "state") == "void" {
        return Err(invalid("id", format!("Invoice {number} is void, so there is nothing to remind of.")).into());
    }
    if due_of(&row) == 0 {
        return Err(invalid("id", format!("Invoice {number} has nothing due{}.", if n(&row, "processing_micros") > 0 { ": its payment is on its way" } else { "" })).into());
    }
    let links = page_links(&deps, &place).await?;
    let channels = strings_of(get(&input, "channels"));
    price_invoice_texts(&ctx, &place, &links, &[(&row, s(&contact, "phone"))], &channels, Some("now")).await?;
    let asked: Vec<&str> = channels.iter().map(String::as_str).collect();
    let sent = send_invoice(&ctx, &place, &links, &contact_to_send(&row, &contact, None), &asked, Some("now")).await?;
    if !arr(&sent, "results").iter().any(|r| b(r, "sent")) {
        return Err(invalid("channels", format!("Nothing was sent: {}", reasons_of(arr(&sent, "results")))).into());
    }
    Ok(sent)
}

async fn attachable(ctx: &Ctx, place: &Place, id: &str) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let row = lock_under(ctx, place, "invoice", &[id.to_owned()], || invoice_row(db, place, id, true), &[], &[]).await?;
    let Some(row) = row.filter(|r| st(r, "kind") != "payment-link") else { return Err(not_found().into()) };
    visible_contact_or_missing(ctx, place, &st(&row, "contact_id"), "contact", false).await?;
    if st(&row, "state") == "void" {
        return Err(invalid("id", format!("Invoice {} is void.", st(&row, "number"))).into());
    }
    Ok(row)
}

async fn set_attachments(ctx: &Ctx, deps: &Deps, place: &Place, row: &Value, attachments: Vec<Value>) -> Result<Value, Error> {
    let id = st(row, "id");
    change_draft(ctx, "invoice", place, &id, vec![("attachments", Param::from(stringify(&Value::Array(attachments))))]).await?;
    let after = invoice_row(db_of(ctx)?, place, &id, false).await?.ok_or_else(not_found)?;
    Ok(invoice_out(&page_links(deps, place).await?, &after, ctx.now()))
}

fn is_base64(text: &str) -> bool {
    let body = text.strip_suffix("==").or_else(|| text.strip_suffix('=')).unwrap_or(text);
    body.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'+' || c == b'/')
}

async fn attachment_add(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let row = attachable(&ctx, &place, &st(&input, "id")).await?;
    let Some(files) = deps.files() else { return Err(invalid("id", "This install keeps no files, so nothing can be attached.").into()) };
    let mut attached = arr(&row, "attachments").to_vec();
    if attached.len() >= MOST_ATTACHMENTS {
        return Err(invalid("id", format!("An invoice carries at most {MOST_ATTACHMENTS} files.")).into());
    }
    let encoded = st(&input, "contentBase64");
    if !is_base64(&encoded) {
        return Err(invalid("contentBase64", "That is not base64.").into());
    }
    let content = madops_base::js::node_base64(&encoded);
    if content.is_empty() {
        return Err(invalid("contentBase64", "The file is empty.").into());
    }
    if content.len() > ATTACHMENT_BYTES {
        return Err(invalid("contentBase64", format!("A file may hold at most {} MB.", ATTACHMENT_BYTES / 1024 / 1024)).into());
    }
    let by = &ctx.tenant.principal;
    let name = st(&input, "name");
    let content_type = st(&input, "contentType");
    let row_id = st(&row, "id");
    let file = add_owned_file(
        db_of(&ctx)?,
        &place,
        files.as_ref(),
        OwnedFile {
            owner_kind: INVOICE_FILES,
            owner_id: &row_id,
            name: &name,
            content_type: &content_type,
            content: &content,
            created_by: CreatedBy { kind: by.kind.as_str().to_owned(), id: by.id.clone() },
        },
    )
    .await?;
    attached.push(json!({ "fileId": file.id, "name": name, "contentType": content_type, "size": content.len() }));
    set_attachments(&ctx, &deps, &place, &row, attached).await
}

async fn attachment_remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let row = attachable(&ctx, &place, &st(&input, "id")).await?;
    let file_id = st(&input, "fileId");
    let attached = arr(&row, "attachments");
    let left: Vec<Value> = attached.iter().filter(|a| s(a, "fileId").as_deref() != Some(file_id.as_str())).cloned().collect();
    if left.len() == attached.len() {
        return Err(invalid("fileId", "That file is not attached to this invoice.").into());
    }
    set_attachments(&ctx, &deps, &place, &row, left).await
}

async fn record_payment(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let id = st(&input, "id");
    let row = lock_under(&ctx, &place, "invoice", std::slice::from_ref(&id), || invoice_row(db, &place, &id, true), &[], &[]).await?;
    let row = row.ok_or_else(not_found)?;
    let contact_id = st(&row, "contact_id");
    visible_contact_or_missing(&ctx, &place, &contact_id, "contact", false).await?;
    let number = st(&row, "number");
    let currency = st(&row, "currency");
    if st(&row, "state") == "void" {
        return Err(invalid("id", format!("Invoice {number} is void.")).into());
    }
    let amount = get(&input, "amount");
    let amount_micros = n(amount, "amountMicros");
    if st(amount, "currency") != currency {
        return Err(invalid("amount", format!("This invoice is in {currency}.")).into());
    }
    if amount_micros <= 0 || !is_whole_minor(amount_micros, &currency) {
        return Err(invalid("amount", "Record a positive amount in whole minor units, such as cents.").into());
    }
    let due = due_of(&row);
    if amount_micros > due {
        return Err(invalid("amount", format!("That is more than is due: {}.", format(due, &currency))).into());
    }
    let now = today(ctx.now());
    let paid_on = s(&input, "paidOn");
    if let Some(paid_on) = paid_on.as_deref().filter(|p| *p > now.as_str()) {
        return Err(invalid("paidOn", format!("A payment recorded by hand was paid already: {paid_on} is after today ({now}).")).into());
    }
    let row_id = st(&row, "id");
    let payment = record(
        &ctx,
        &place,
        RecordInput {
            paid_at: paid_on.filter(|p| *p != now).and_then(|p| madops_base::js::date_parse(&format!("{p}T12:00:00Z"))),
            provider_payment_id: None,
            payment_account_id: None,
            amount_micros,
            currency: currency.clone(),
            method: st(&input, "method"),
            status: "succeeded".into(),
            contact_id: Some(contact_id.clone()),
            invoice_id: Some(row_id.clone()),
            order_id: None,
            subscription_id: None,
            checkout_id: None,
            note: s(&input, "note"),
            ..RecordInput::default()
        },
    )
    .await?;
    if st(&row, "state") == "draft" {
        let before = snap_place(db, "invoice", &place, &row_id).await?;
        db.query(
            "UPDATE payments.invoices SET state = 'sent', version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str()],
        )
        .await?;
        log_place(&ctx, "invoice", &place, &row_id, before.as_ref()).await?;
    }
    apply_to_invoice(&ctx, &place, &row_id, InvoiceChange { paid: amount_micros, ..InvoiceChange::default() }).await?;
    let payment_id = st(&payment, "id");
    receipt(&ctx, db, &place, ReceiptAbout { kind: "payment", id: &payment_id }, Some(&contact_id), &format!("invoice {number}"), amount_micros, &currency, None, None).await?;
    let after = invoice_row(db, &place, &row_id, false).await?.ok_or_else(not_found)?;
    Ok(json!({ "invoice": invoice_out(&page_links(&deps, &place).await?, &after, ctx.now()), "payment": payment_out(&payment) }))
}

async fn void(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let id = st(&input, "id");
    let row = lock_under(&ctx, &place, "invoice", std::slice::from_ref(&id), || invoice_row(db, &place, &id, true), &[], &[]).await?;
    let row = row.ok_or_else(not_found)?;
    visible_contact_or_missing(&ctx, &place, &st(&row, "contact_id"), "contact", false).await?;
    if st(&row, "state") == "void" {
        return Ok(kept(&ctx, invoice_out(&page_links(&deps, &place).await?, &row, ctx.now())));
    }
    if n(&row, "paid_micros") > 0 || n(&row, "processing_micros") > 0 {
        return Err(invalid(
            "id",
            format!(
                "Invoice {} is {}, so it cannot be voided: refund the payment instead with payments.refunds.create.",
                st(&row, "number"),
                if invoice_status(&row, ctx.now()) == "paid" { "paid" } else { "partly paid" }
            ),
        )
        .into());
    }
    let row_id = st(&row, "id");
    let before = snap_place(db, "invoice", &place, &row_id).await?;
    db.query(
        "UPDATE payments.invoices SET state = 'void', voided_at = clock_timestamp(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str()],
    )
    .await?;
    let voided = log_place(&ctx, "invoice", &place, &row_id, before.as_ref()).await?;
    invoice_event(&ctx, &place, "payments.invoice.voided", &row_id, &voided.value, Map::new()).await?;
    let after = invoice_row(db, &place, &row_id, false).await?.ok_or_else(not_found)?;
    Ok(invoice_out(&page_links(&deps, &place).await?, &after, ctx.now()))
}

async fn schedule_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let contact_id = st(&input, "contactId");
    take_referenced(&ctx, &place, &[Some(contact_id.clone())], &[]).await?;
    visible_contact_or_missing(&ctx, &place, &contact_id, "contact", false).await?;
    let starts_on = st(&input, "startsOn");
    let ends_on = s(&input, "endsOn");
    if let Some(ends) = ends_on.as_deref().filter(|e| !e.is_empty() && *e < starts_on.as_str()) {
        return Err(invalid("endsOn", format!("The schedule would end ({ends}) before it starts ({starts_on}).")).into());
    }
    let interval = st(&input, "interval");
    let every = n(&input, "every");
    let count = opt_i64(&input, "count");
    check_plan(&starts_on, &interval, every, count, ends_on.as_deref())?;
    let lines = arr(&input, "lines");
    let buyer = buyer(&ctx, &place, &contact_id).await?;
    let book = tax_book(db, &place, TaxBookOptions { deps: Some(&deps), ..TaxBookOptions::default() }).await?;
    let priced = price_lines(db, &place, lines, &buyer, &book, "lines", None, None).await?;
    let card = filled(&input, "paymentMethodId");
    if let Some(card) = &card {
        agreed_card(&ctx, &place, &contact_id, card).await?;
    }
    let id = madops_base::ids::new_id();
    db.query(
        "INSERT INTO payments.schedules (sub_account_id, account_id, id, contact_id, interval, every, starts_on, time_zone, count, ends_on, lines, channels, payment_method_id, name, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, clock_timestamp())",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(id.as_str()),
            Param::from(contact_id.as_str()),
            Param::from(interval.as_str()),
            Param::from(every),
            Param::from(starts_on.as_str()),
            Param::from(get(&input, "timeZone")),
            Param::from(count),
            Param::from(ends_on),
            Param::from(stringify(&Value::Array(with_line_currency(lines, &priced.currency)))),
            Param::from(each_once(&strings_of(get(&input, "channels")))),
            Param::from(get(&input, "paymentMethodId")),
            Param::from(get(&input, "name")),
        ],
    )
    .await?;
    log_place(&ctx, "invoice-schedule", &place, &id, None).await?;
    let made = schedule_row(&ctx, &place, &id, false).await?;
    keep_issue(&ctx, &made).await?;
    Ok(schedule_out(&made))
}

async fn schedule_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let id = st(&input, "id");
    let row = lock_under(&ctx, &place, "invoice-schedule", std::slice::from_ref(&id), || schedule_row(&ctx, &place, &id, true), &[], &[]).await?;
    let contact_id = st(&row, "contact_id");
    visible_contact_or_missing(&ctx, &place, &contact_id, "contact", false).await?;
    let given_lines = input.get("lines").and_then(Value::as_array);
    let priced = match given_lines {
        Some(lines) => {
            let buyer = buyer(&ctx, &place, &contact_id).await?;
            let book = tax_book(db, &place, TaxBookOptions { deps: Some(&deps), ..TaxBookOptions::default() }).await?;
            Some(price_lines(db, &place, lines, &buyer, &book, "lines", None, None).await?)
        }
        None => None,
    };
    if let Some(card) = filled(&input, "paymentMethodId") {
        agreed_card(&ctx, &place, &contact_id, &card).await?;
    }
    let lines = match (given_lines, &priced) {
        (Some(lines), Some(priced)) => Value::Array(with_line_currency(lines, &priced.currency)),
        _ => get(&row, "lines").clone(),
    };
    let name = input.get("name").cloned().unwrap_or_else(|| get(&row, "name").clone());
    let row_channels = strings_of(get(&row, "channels"));
    let channels = match input.get("channels") {
        None => row_channels.clone(),
        Some(given) => each_once(&strings_of(given)),
    };
    let row_interval = st(&row, "interval");
    let interval = s(&input, "interval").unwrap_or_else(|| row_interval.clone());
    let every = opt_i64(&input, "every").unwrap_or_else(|| n(&row, "every"));
    let row_starts = day(get(&row, "starts_on"));
    let starts_on = s(&input, "startsOn").unwrap_or_else(|| row_starts.clone());
    let count = match input.get("count") {
        None => opt_i64(&row, "count"),
        Some(_) => opt_i64(&input, "count"),
    };
    let row_ends = ends_on_of(&row);
    let ends_on = match input.get("endsOn") {
        None => row_ends.clone(),
        Some(_) => s(&input, "endsOn"),
    };
    let card = match input.get("paymentMethodId") {
        None => s(&row, "payment_method_id"),
        Some(_) => s(&input, "paymentMethodId"),
    };
    let replanned = interval != row_interval || every != n(&row, "every") || starts_on != row_starts;
    if replanned && !arr(&row, "issued_invoice_ids").is_empty() {
        let path = if input.get("startsOn").is_some() && starts_on != row_starts {
            "startsOn"
        } else if input.get("interval").is_some() && interval != row_interval {
            "interval"
        } else {
            "every"
        };
        return Err(invalid(path, "This schedule has issued an invoice already, so how often it issues and its start date stay: end it (endsOn) and schedule a new one instead.").into());
    }
    if ends_on.as_deref().is_some_and(|e| e < starts_on.as_str()) {
        return Err(invalid("endsOn", "The schedule would end before it starts.").into());
    }
    check_plan(&starts_on, &interval, every, count, ends_on.as_deref())?;
    if same_value(&lines, get(&row, "lines"))
        && name == *get(&row, "name")
        && same_value(&json!(channels), &json!(row_channels))
        && !replanned
        && count == opt_i64(&row, "count")
        && ends_on == row_ends
        && card == s(&row, "payment_method_id")
    {
        return Ok(kept(&ctx, schedule_out(&row)));
    }
    let row_id = st(&row, "id");
    let before = snap_place(db, "invoice-schedule", &place, &row_id).await?;
    db.query(
        "UPDATE payments.schedules SET lines = $4, count = $5, ends_on = $6, payment_method_id = $7, name = $8, channels = $9, interval = $10, every = $11, starts_on = $12, version = version + 1
          WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(row_id.as_str()),
            Param::from(stringify(&lines)),
            Param::from(count),
            Param::from(ends_on),
            Param::from(card),
            Param::from(&name),
            Param::from(channels),
            Param::from(interval.as_str()),
            Param::from(every),
            Param::from(starts_on.as_str()),
        ],
    )
    .await?;
    log_place(&ctx, "invoice-schedule", &place, &row_id, before.as_ref()).await?;
    let changed = schedule_row(&ctx, &place, &row_id, false).await?;
    keep_issue(&ctx, &changed).await?;
    Ok(schedule_out(&changed))
}

async fn run_dunning(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let data = get(&input, "data");
    let id = data.get("invoiceId").and_then(Value::as_str).map(str::to_owned);
    let (is_due, row) = due_under(&ctx, &place, &st(&input, "eventId"), "invoice", id.as_deref(), |iid: String| {
        let place = place.clone();
        async move { invoice_row(db, &place, &iid, true).await }
    })
    .await?;
    let Some(row) = row.filter(|_| is_due) else { return Ok(kept(&ctx, json!({ "reminded": false, "feeAdded": false }))) };
    let row_id = st(&row, "id");
    let settings = settings_of(db, &place, false).await?;
    let now = ctx.now();
    let plans = dunning_of(&row, &settings, now)?;
    let mut reminded = false;
    let mut fee_added = false;
    let mut current = row.clone();
    let mut fee_lines: Vec<Value> = Vec::new();
    let mut parts = get(&row, "payment_schedule").clone();
    for plan in &plans {
        let Some((amount, fee_no)) = plan.fee else { continue };
        let mut line = json!({
            "id": madops_base::ids::new_id(),
            "kind": "late-fee",
            "productId": null,
            "priceId": null,
            "variantId": null,
            "description": "Late fee",
            "quantity": 1,
            "unitMicros": amount,
            "discountMicros": null,
            "taxRateBps": 0,
            "taxMicros": 0,
            "totalMicros": amount,
            "optional": false,
            "feeNo": fee_no,
        });
        if let Some(part_id) = &plan.unit.part_id {
            line["partId"] = json!(part_id);
        }
        fee_lines.push(line);
        if let Some(part) = parts.as_array_mut().and_then(|all| all.iter_mut().find(|p| plan.unit.part_id.as_deref().is_some_and(|id| s(p, "id").as_deref() == Some(id)))) {
            let fee = n(part, "feeMicros") + amount;
            part["feeMicros"] = json!(fee);
        }
    }
    if !fee_lines.is_empty() {
        let amount: i64 = fee_lines.iter().map(|l| n(l, "totalMicros")).sum();
        let before = snap_place(db, "invoice", &place, &row_id).await?;
        db.query(
            "UPDATE payments.invoices SET lines = lines || $4::jsonb, subtotal_micros = subtotal_micros + $5, total_micros = total_micros + $5, payment_schedule = $6::jsonb, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            &[
                Param::from(place.sub_account_id.as_str()),
                Param::from(place.account_id.as_str()),
                Param::from(row_id.as_str()),
                Param::from(stringify(&Value::Array(fee_lines.clone()))),
                Param::from(amount),
                json_or_null(&parts),
            ],
        )
        .await?;
        log_place(&ctx, "invoice", &place, &row_id, before.as_ref()).await?;
        fee_added = true;
        current = invoice_row(db, &place, &row_id, true).await?.unwrap_or_else(|| row.clone());
    }
    let due: Vec<(&DunUnit, Vec<i64>)> =
        plans.iter().map(|p| (&p.unit, p.reminders.iter().copied().filter(|d| day_from(&p.unit.due_on, *d) <= now).collect::<Vec<_>>())).filter(|(_, days)| !days.is_empty()).collect();
    if let Some((first_unit, first_days)) = due.first() {
        let contact = contact_info(db, &place, Some(&st(&current, "contact_id"))).await?;
        let links = page_links(&deps, &place).await?;
        let latest = first_days.last().copied().unwrap_or(0);
        let reminder = match &first_unit.part_id {
            None => latest.to_string(),
            Some(part_id) => format!("{part_id}:{latest}"),
        };
        let to = json!({
            "row": current,
            "name": contact.as_ref().map(|c| c.name.clone()).unwrap_or_default(),
            "email": contact.as_ref().and_then(|c| c.email.clone()),
            "phone": contact.as_ref().and_then(|c| c.phone.clone()),
            "takes": null,
        });
        let sent = send_invoice(&ctx, &place, &links, &to, &["email"], Some(&reminder)).await?;
        reminded = arr(&sent, "results").iter().any(|r| b(r, "sent"));
        let mut skipped = Vec::new();
        for (unit, days) in &due {
            let result = match &unit.part_id {
                None => db.query("SELECT payments.invoice_reminded($1, $2::int[]) AS marked", &[Param::from(row_id.as_str()), Param::from(json!(days))]).await?,
                Some(part_id) => {
                    db.query("SELECT payments.invoice_part_reminded($1, $2, $3::int[]) AS marked", &[Param::from(row_id.as_str()), Param::from(part_id.as_str()), Param::from(json!(days))]).await?
                }
            };
            if !reminded {
                let marked = result.first().map(|row| ints_of(&row.value("marked"))).unwrap_or_default();
                let added: Vec<i64> = days.iter().copied().filter(|day| marked.contains(day)).collect();
                if !added.is_empty() {
                    skipped.push(json!({ "partId": unit.part_id, "days": added }));
                }
            }
        }
        if !skipped.is_empty() {
            record_event(&ctx, "payments.invoice.reminder-skipped", Some(&place.sub_account_id), "invoice", &row_id, json!({ "invoiceId": row_id, "reminders": skipped }));
        }
    }
    let after = invoice_row(db, &place, &row_id, false).await?;
    let to_tell: Vec<String> = data.get("overdue").and_then(Value::as_array).map(|keys| keys.iter().filter_map(|k| k.as_str().map(str::to_owned)).collect()).unwrap_or_default();
    let overdue: Vec<&DunPlan> = match &after {
        None => Vec::new(),
        Some(_) => plans.iter().filter(|p| to_tell.contains(&overdue_key(&p.unit)) && overdue_at(&p.unit.due_on) <= now).collect(),
    };
    if let Some(after) = &after {
        let owed_now: Vec<(Option<String>, i64)> = units_of(after).into_iter().map(|u| (u.part_id, u.remaining)).collect();
        let value = after.as_object().cloned().unwrap_or_default();
        for p in &overdue {
            let owed = owed_now.iter().find(|(part, _)| *part == p.unit.part_id).map_or(p.unit.remaining, |(_, r)| *r);
            let mut extra = Map::new();
            extra.insert("partId".into(), json!(p.unit.part_id));
            extra.insert("dueOn".into(), json!(p.unit.due_on));
            extra.insert("amountOverdue".into(), json!(owed));
            invoice_event(&ctx, &place, "payments.invoice.overdue", &row_id, &value, extra).await?;
        }
        keep_dunning(&ctx, &place, after, false).await?;
    }
    let out = json!({ "reminded": reminded, "feeAdded": fee_added });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

async fn charge_issued(ctx: &Ctx, deps: &Deps, place: &Place, invoice_id: &str, card_id: &str) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let row = invoice_row(db, place, invoice_id, true).await?;
    let card = sql_one(
        db,
        "SELECT * FROM payments.cards WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), card_id],
    )
    .await?;
    let Some(row) = row.filter(|r| st(r, "state") != "void" && due_of(r) != 0) else { return Ok(()) };
    let account = match s(&row, "payment_account_id") {
        Some(account_id) => account_of(db, &ctx.tenant, &account_id, false).await?,
        None => None,
    };
    let row_id = st(&row, "id");
    let number = st(&row, "number");
    let contact_id = st(&row, "contact_id");
    let reason = match (card.filter(|c| is_null(c, "removed_at") && st(c, "contact_id") == contact_id), account) {
        (None, _) => "The saved card for automatic payment was removed.".to_owned(),
        (Some(card), Some(account)) if can_take_payments(&account) && get(&card, "payment_account_id") == get(&account, "id") => {
            let attempt = async {
                let amount = due_of(&row);
                let currency = st(&row, "currency");
                let mut asked = ChargeInput::new(place, &account);
                asked.amount_micros = amount;
                asked.currency = currency.clone();
                asked.method = "card".into();
                asked.saved_token = s(&card, "provider_token");
                asked.contact_id = Some(contact_id.clone());
                asked.customer = contact_id.clone();
                asked.description = format!("Invoice {number}");
                asked.invoice_id = Some(row_id.clone());
                asked.path = "paymentMethodId".into();
                asked.key = Some("scheduled".into());
                let payment = charge(ctx, deps, &asked).await?;
                if b(&payment, "again") {
                    return Ok(());
                }
                let succeeded = st(&payment, "status") == "succeeded";
                apply_to_invoice(ctx, place, &row_id, if succeeded { InvoiceChange { paid: amount, ..InvoiceChange::default() } } else { InvoiceChange { processing: amount, ..InvoiceChange::default() } })
                    .await?;
                if succeeded {
                    let payment_id = st(&payment, "id");
                    receipt(ctx, db, place, ReceiptAbout { kind: "payment", id: &payment_id }, Some(&contact_id), &format!("invoice {number}"), amount, &currency, None, None).await?;
                }
                Ok::<(), Error>(())
            }
            .await;
            match attempt {
                Ok(()) => return Ok(()),
                Err(error) => match error.as_tool() {
                    Some(tool) if tool.code == ErrorCode::InvalidInput => tool.message.clone(),
                    _ => return Err(error),
                },
            }
        }
        (Some(_), _) => "The saved card is not on the Payment account this invoice is paid on.".to_owned(),
    };
    record_event(
        ctx,
        "payments.invoice.payment-failed",
        None,
        "invoice",
        &row_id,
        json!({
            "invoiceId": row_id,
            "contactId": contact_id,
            "attention": {
                "key": format!("invoice-autopay:{row_id}"),
                "kind": "payment-failed",
                "title": format!("Automatic payment of invoice {number} failed"),
                "detail": format!("{reason} The Contact got the invoice with its payment link."),
                "about": { "kind": "invoice", "id": row_id },
                "fix": { "label": "Charge a saved card", "tool": "payments.invoices.pay", "input": { "id": row_id }, "url": null },
                "deadline": null,
                "right": { "module": "payments", "action": "create" },
            },
        }),
    );
    Ok(())
}

async fn schedule_issue(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let id = get(&input, "data").get("scheduleId").and_then(Value::as_str).map(str::to_owned);
    let asking = &ctx;
    let (is_due, row) = due_under(&ctx, &place, &st(&input, "eventId"), "invoice-schedule", id.as_deref(), |sid: String| {
        let place = place.clone();
        async move { Ok(schedule_row(asking, &place, &sid, true).await.ok()) }
    })
    .await?;
    if !is_due {
        return Ok(kept(&ctx, json!({ "outcome": "waiting", "invoiceId": null })));
    }
    let due = row.as_ref().and_then(next_issue);
    let (Some(row), Some(due)) = (row, due) else { return Ok(kept(&ctx, json!({ "outcome": "ended", "invoiceId": null }))) };
    if instant_at(&due, "00:00", &st(&row, "time_zone")) > ctx.now() {
        keep_issue(&ctx, &row).await?;
        return Ok(kept(&ctx, json!({ "outcome": "waiting", "invoiceId": null })));
    }
    let settings = settings_of(db, &place, false).await?;
    let account = sales_account(db, &place).await?;
    let account_id = account.as_ref().map(|a| st(a, "id"));
    let contact_id = st(&row, "contact_id");
    let lines = sold_lines(db, &place, arr(&row, "lines")).await?;
    let buyer = buyer(&ctx, &place, &contact_id).await?;
    let book = tax_book(db, &place, TaxBookOptions { settings: Some(&settings), deps: Some(&deps), payment_account_id: account_id.as_deref(), automatic: None }).await?;
    let priced = price_lines(db, &place, &lines, &buyer, &book, "lines", None, None).await?;
    let made = insert_invoice(
        &ctx,
        &place,
        &json!({
            "contactId": contact_id,
            "priced": priced_json(&priced),
            "issuedOn": due,
            "dueOn": add_days(&due, due_days_of(&settings)),
            "allowPartial": false,
            "methods": get(get(&settings, "methods"), "invoices"),
            "account": account,
            "kind": "invoice",
            "companyId": null,
            "opportunityId": null,
            "terms": null,
        }),
    )
    .await?;
    let contact = contact_info(db, &place, Some(&contact_id)).await?;
    let links = page_links(&deps, &place).await?;
    let channels: Vec<String> = strings_of(get(&row, "channels")).into_iter().filter(|c| c == "email" || c == "sms").collect();
    let asked: Vec<&str> = channels.iter().map(String::as_str).collect();
    let to = json!({
        "row": made,
        "name": contact.as_ref().map(|c| c.name.clone()).unwrap_or_default(),
        "email": contact.as_ref().and_then(|c| c.email.clone()),
        "phone": contact.as_ref().and_then(|c| c.phone.clone()),
        "takes": null,
    });
    send_invoice(&ctx, &place, &links, &to, &asked, None).await?;
    let made_id = st(&made, "id");
    if let Some(card_id) = s(&row, "payment_method_id") {
        charge_issued(&ctx, &deps, &place, &made_id, &card_id).await?;
    }
    let row_id = st(&row, "id");
    let before = snap_place(db, "invoice-schedule", &place, &row_id).await?;
    db.query(
        "UPDATE payments.schedules SET issued_invoice_ids = array_append(issued_invoice_ids, $4::uuid), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str(), made_id.as_str()],
    )
    .await?;
    log_place(&ctx, "invoice-schedule", &place, &row_id, before.as_ref()).await?;
    keep_issue(&ctx, &schedule_row(&ctx, &place, &row_id, false).await?).await?;
    Ok(json!({ "outcome": "issued", "invoiceId": made_id }))
}

async fn link_send(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let amount = get(&input, "amount");
    if ctx.tenant.principal.kind == PrincipalKind::LiveAiAgent && !amount.is_null() {
        return Err(tool_error(ErrorCode::Forbidden, "A Live AI agent texts links only for catalogue items at their catalogue prices.").into());
    }
    let contact_id = st(&input, "contactId");
    take_referenced(&ctx, &place, &[Some(contact_id.clone())], &[]).await?;
    let contact = visible_contact_or_missing(&ctx, &place, &contact_id, "contact", false).await?;
    let Some(phone) = filled(&contact, "phone") else {
        let name = st(&contact, "name");
        return Err(invalid("contactId", format!("{} has no phone, so no link can be texted. Nothing was sent and no invoice was made.", if name.is_empty() { "The Contact" } else { name.as_str() })).into());
    };
    let items = arr(&input, "items");
    let lines: Vec<Value> = if !items.is_empty() {
        items.iter().map(|i| json!({ "priceId": get(i, "priceId"), "quantity": get(i, "quantity") })).collect()
    } else if !amount.is_null() {
        vec![json!({ "description": s(&input, "description").unwrap_or_else(|| "Payment".into()), "unitAmount": amount, "quantity": 1 })]
    } else {
        Vec::new()
    };
    if lines.is_empty() {
        return Err(invalid("items", "Give catalogue items or an amount.").into());
    }
    let settings = settings_of(db, &place, false).await?;
    let account = sales_account(db, &place).await?;
    let account_id = account.as_ref().map(|a| st(a, "id"));
    let the_contact = st(&contact, "id");
    let buyer = buyer(&ctx, &place, &the_contact).await?;
    let book = tax_book(db, &place, TaxBookOptions { settings: Some(&settings), deps: Some(&deps), payment_account_id: account_id.as_deref(), automatic: None }).await?;
    let priced = price_lines(db, &place, &lines, &buyer, &book, "lines", None, None).await?;
    let issued_on = today(ctx.now());
    let supported = methods_of(&deps, account.as_ref()).await?;
    let methods: Vec<Value> = arr(get(&settings, "methods"), "links").iter().filter(|m| supported.contains(&js_string(m))).cloned().collect();
    let row = insert_invoice(
        &ctx,
        &place,
        &json!({
            "contactId": the_contact,
            "priced": priced_json(&priced),
            "issuedOn": issued_on,
            "dueOn": add_days(&issued_on, due_days_of(&settings)),
            "allowPartial": false,
            "methods": methods,
            "account": account,
            "kind": "payment-link",
        }),
    )
    .await?;
    let said = invoice_message(&page_links(&deps, &place).await?, &row, ctx.now(), &business_name(db, &place).await?);
    price_texts(&ctx, &[Text { contact_id: the_contact.clone(), to: Some(phone.clone()), body: said.body.clone() }]).await?;
    let sent = send_to_contact(
        &ctx,
        Message {
            contact_id: the_contact.clone(),
            channel: "sms".into(),
            to: Some(phone),
            subject: said.subject,
            body: said.body,
            key: Some("link".into()),
            email: Some((said.text, said.html)),
            action: Some(("View invoice".into(), said.url)),
        },
    )
    .await?;
    let row_id = st(&row, "id");
    if sent.sent {
        let before = snap_place(db, "invoice", &place, &row_id).await?;
        db.query(
            "UPDATE payments.invoices SET state = 'sent', sent_at = clock_timestamp(), last_sent_at = clock_timestamp(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str()],
        )
        .await?;
        log_place(&ctx, "invoice", &place, &row_id, before.as_ref()).await?;
    }
    let after = invoice_row(db, &place, &row_id, false).await?.ok_or_else(not_found)?;
    Ok(json!({
        "invoice": invoice_out(&page_links(&deps, &place).await?, &after, ctx.now()),
        "sent": sent.sent,
        "reason": sent.reason,
        "stored": sent.stored,
        "messageId": sent.message_id,
    }))
}

fn texts_spends(texts: fn(&Value) -> i64, description: &'static str) -> Spends {
    Spends { estimate: Arc::new(move |input: &Value, price| texts_estimate(price, texts(input), description)), reserve: None, when_refused: None, named: None }
}

fn due_event_example(kind: &str, record_kind: &str, data_key: &str) -> Value {
    json!({
        "eventId": EXAMPLE_ID,
        "type": kind,
        "recordKind": record_kind,
        "recordId": EXAMPLE_ID,
        "data": { data_key: EXAMPLE_ID },
        "activityId": null,
        "occurredAt": "2027-02-04T00:00:00.000Z",
    })
}

pub fn tools() -> Vec<Tool> {
    let mut create_input = vec![
        ("contactId", id()),
        ("lines", z::array(line_input()).describe("Each line is a catalogue price (priceId) or a typed description with its unitAmount.")),
        ("issuedOn", local_date().optional()),
        ("dueOn", local_date().optional()),
        ("allowPartial", z::boolean().optional()),
        ("companyId", id().optional()),
        ("opportunityId", id().optional()),
        ("terms", z::string().optional()),
        ("methods", z::array(payment_method_kind()).optional()),
    ];
    create_input.extend(terms_input());
    let mut update_input = vec![
        ("id", id()),
        ("lines", z::array(draft_line()).optional()),
        ("contactId", id().optional()),
        ("opportunityId", id().nullable().optional()),
        ("issuedOn", local_date().optional()),
        ("dueOn", local_date().optional()),
        ("allowPartial", z::boolean().optional()),
        ("methods", z::array(payment_method_kind()).optional()),
        ("terms", z::string().nullable().optional()),
    ];
    update_input.extend(terms_input());
    let mut link_principals = staff();
    link_principals.push(PrincipalKind::LiveAiAgent);
    vec![
        pay_tool(
            RoleAction::Create,
            Tool {
                name: "payments.invoices.create",
                title: "Draft an invoice",
                mcp_core: true,
                description: "Use this to draft an invoice for a Contact (id from contacts.list) with its lines, and get its id. Nothing goes to the Contact until payments.invoices.send sends it.",
                input: z::object(create_input),
                output: invoice(),
                tables: vec!["payments.invoices", "payments.sequences"],
                action_class: ActionClass::Reversible,
                examples: vec![json!({ "contactId": EXAMPLE_ID, "lines": [{ "description": "Setup", "unitAmount": usd(100.0), "quantity": 1 }] })],
                handler: handler(create),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.invoices.update",
                title: "Change a draft invoice",
                description: "Changes a draft: lines given replace its lines (a line kept names its id); and its Contact (its lines are then priced again for them), name, number prefix, issue and due dates, discount, automatic tax, tips, payment schedule, late fee, terms, part payments, payment methods and the Opportunity it is for (null for none). A change of its total splits a schedule given as shares again and refuses one given as amounts that no longer comes to it. A sent invoice is voided or refunded instead.",
                input: z::object(update_input),
                output: invoice(),
                tables: vec!["payments.invoices"],
                action_class: ActionClass::Reversible,
                examples: vec![json!({ "id": EXAMPLE_ID, "allowPartial": true })],
                handler: handler(update),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Create,
            Tool {
                name: "payments.invoices.duplicate",
                title: "Copy an invoice",
                description: "Makes a new draft from an invoice, with the next number under the same prefix and today as its issue date (due as many days later as the original): its Contact, lines, discount, tips, late fee, terms, payment methods and name. Its lines are priced and taxed again now, each at the amount it was sold at; a catalogue line whose price no longer sells becomes a typed line. Its payment schedule comes with it, each part as many days later, unless its amounts no longer come to the total. Late fees charged, payments and attachments stay with the original.",
                input: z::object([("id", id())]),
                output: invoice(),
                tables: vec!["payments.invoices", "payments.sequences"],
                action_class: ActionClass::Reversible,
                examples: vec![json!({ "id": EXAMPLE_ID })],
                handler: handler(duplicate),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.invoices.pdf",
                title: "Read an invoice and its PDF",
                description: "The invoice as it is now, and its PDF with a header and footer on every page. Also the way to read one invoice.",
                input: z::object([("id", id())]),
                output: z::object([("invoice", invoice()), ("pages", z::number().int().min(1)), ("pdfBase64", z::string())]),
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
                name: "payments.invoices.send",
                title: "Send invoices",
                mcp_core: true,
                description: "Use this to send invoices (ids from payments.invoices.list or payments.invoices.create) to their Contacts by email or SMS, with a link to pay. A send can't be undone and texts are charged to the Wallet; sending again resends the same invoice and link. With no channels nothing goes out: each draft is marked sent and answered with its link (payUrl), to hand over another way.",
                input: z::object([
                    ("ids", z::array(id()).min(1)),
                    ("channels", z::array(channel()).default(json!([]))),
                    (
                        "to",
                        z::array(z::object([("contactId", id()), ("email", z::string().trim().min(1).max(320).optional()), ("phone", z::string().trim().min(1).max(64).optional())]))
                            .max(200)
                            .optional()
                            .describe("For an invoice's Contact, another of their own email addresses or phone numbers (from contacts.get) to send to instead of their primary one."),
                    ),
                ]),
                output: z::object([("invoices", z::array(z::object([("invoice", invoice()), ("results", z::array(send_result()))])))]),
                tables: vec!["payments.invoices"],
                action_class: ActionClass::Irreversible,
                undo: UndoRule::none("A sent invoice cannot be unsent: void it instead, with payments.invoices.void."),
                includes: vec![SEND_MESSAGE, SMS_ESTIMATE],
                spends: Some(texts_spends(|input| if has_sms(input) { arr(input, "ids").len() as i64 } else { 0 }, "Texts through conversations.send")),
                sensitive: Some(Sensitivity { applies_to: Some(Arc::new(|input: &Value| arr(input, "ids").len() > 20)), ..Sensitivity::always(SensitiveKind::BulkSend) }),
                examples: vec![json!({ "ids": [EXAMPLE_ID], "channels": ["email"] })],
                handler: handler(send),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Send,
            Tool {
                name: "payments.invoices.remind",
                title: "Send an invoice reminder now",
                description: "Sends the Contact a reminder of a sent invoice that still has something due, now, by email unless channels are named, with its link to pay (the consent check runs as it goes). It leaves the reminders the payment settings plan as they are. A draft, void or paid invoice is refused. A send can't be undone, and texts are charged to the Wallet.",
                input: z::object([("id", id()), ("channels", z::array(channel()).min(1).default(json!(["email"])))]),
                output: z::object([("invoice", invoice()), ("results", z::array(send_result()))]),
                tables: vec!["payments.invoices"],
                action_class: ActionClass::Irreversible,
                undo: UndoRule::none("A reminder that went cannot be taken back."),
                includes: vec![SEND_MESSAGE, SMS_ESTIMATE],
                spends: Some(texts_spends(|input| if has_sms(input) { 1 } else { 0 }, "A text through conversations.send")),
                examples: vec![json!({ "id": EXAMPLE_ID })],
                handler: handler(remind),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Create,
            Tool {
                name: "payments.invoices.pay",
                title: "Pay a Contact's invoice",
                description: "Pays an invoice: the customer on its hosted page with the page's token and a card from the provider's hosted fields (or a bank debit), or staff charging the Contact's saved card. With no amount, everything due, or with a payment schedule the parts due by today (the next part when none is due yet); an amount then ends on a part or is everything left. A tip, where the invoice offers them, is charged on top. Paid by the payer on its page (a visitor with its token), a processing fee the Payment account passes on for the method they chose is charged on top too, on what is paid now before the tip (never more than 10% of it), as the page shows it for that method (confirmFee; one lower now is charged as it is now, one higher refused); the invoice never counts it as paid. Staff bear none, whatever route they take (the invoice id or the page's token, a saved card or a card typed in).",
                input: z::object([
                    ("token", z::string().optional()),
                    ("id", id().optional()),
                    ("amount", money_input_schema().optional()),
                    ("tip", z::whole_number_in(Some(0.0), Some(2.0)).optional().describe("The payer's tip: the position, from 0, of one of the invoice's tip values. Added on top of the amount, never taxed.")),
                    ("method", payment_method_kind().default("card")),
                    ("card", z::string().optional()),
                    ("paymentMethodId", id().optional()),
                    (
                        "confirmFee",
                        money_input_schema().optional().describe(
                            "The processing fee the payer was shown on the page for the method they chose (payments.invoice-pages.get's processingFee, worked out on what is paid now), where the invoice's Payment account passes one on for that method: needed to pay on the page when there is one, and refused when that method's fee is now more (it went up since). A fee that went down or was switched off since is charged as it is now, the lower. Staff send none.",
                        ),
                    ),
                ]),
                output: z::object([("invoice", invoice()), ("payment", payment())]),
                tables: vec!["payments.invoices", "payments.payments"],
                action_class: ActionClass::Compensatable,
                includes: vec![SEND_MESSAGE],
                principals: staff_and_visitors(),
                visitor: Some(visitor_on("payments.invoice", "token")),
                spends: Some(Spends {
                    estimate: Arc::new(|input: &Value, _| CostEstimate {
                        amount_micros: if filled(input, "paymentMethodId").is_some() { opt_i64(get(input, "amount"), "amountMicros").unwrap_or(0) } else { 0 },
                        currency: s(get(input, "amount"), "currency").unwrap_or_else(|| "USD".into()),
                        description: "A charge on a saved card".into(),
                    }),
                    reserve: None,
                    when_refused: None,
                    named: Some(Arc::new(|_: &Value| true)),
                }),
                sensitive: Some(Sensitivity {
                    applies_to: Some(Arc::new(|input: &Value| input.get("paymentMethodId").is_some() && input.get("amount").is_none())),
                    ..Sensitivity::always(SensitiveKind::MoneyAboveCap)
                }),
                examples: vec![json!({ "token": "pay-token", "card": "tok_fake_visa" })],
                handler: handler(pay),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.invoice-pages.get",
                visitor: Some(visitor_page_on("payments.invoice", "token")),
                title: "Open an invoice's pay page",
                description: "What a sent invoice's hosted page (its payUrl, by the token at its end) shows: who sends it, its number, lines, totals, what is paid and due and by when, and the payment provider's own card fields while something is due and its Payment account takes cards (the card is typed only there, then paid with payments.invoices.pay), and the manual payment methods switched on (cash, cheque, bank transfer) with the business's instructions for each (manualMethods): paying that way changes nothing here, and the invoice stays due until staff record the payment. A draft, an unknown token or another place's invoice is not found.",
                input: z::object([("token", z::string().min(1))]),
                output: z::object([
                    ("business", z::string()),
                    ("businessLogoUrl", business_logo_schema()),
                    ("theme", checkout_theme_schema()),
                    ("invoice", page_invoice()),
                    ("fieldsUrl", z::string().nullable()),
                    ("provider", provider_schema()),
                    ("manualMethods", z::array(offered_manual_method())),
                    ("processingFee", processing_fee_shown()),
                ]),
                tables: vec![],
                action_class: ActionClass::Read,
                principals: staff_and_visitors(),
                examples: vec![json!({ "token": "pay-token" })],
                handler: handler(invoice_page),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.invoice-pages.pdf",
                visitor: Some(madops_base::tool::VisitorEntry { may_call: vec![BRAND_THEME], ..visitor_on("payments.invoice", "token") }),
                title: "Download an invoice's PDF from its pay page",
                description: "The PDF of a sent invoice, by the token at the end of its payUrl, for its payer to keep: who sends it, its number, lines and totals, what is paid and what is still due as it stands now, so once it is paid it is their receipt. A draft, an unknown token or another place's invoice is not found.",
                input: z::object([("token", z::string().min(1))]),
                output: z::object([("pages", z::number().int().min(1)), ("pdfBase64", z::string())]),
                tables: vec![],
                action_class: ActionClass::Read,
                principals: staff_and_visitors(),
                examples: vec![json!({ "token": "pay-token" })],
                handler: handler(invoice_page_pdf),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.invoice-pages.view",
                visitor: Some(visitor_on("payments.invoice", "token")),
                title: "Count a view of an invoice's pay page",
                description: "The payer opened a sent invoice's hosted page (by the token at the end of its payUrl): raises payments.invoice.viewed for workflows, at most once a day for an invoice, and answers whether this view counted. Only the payer's own link counts; a voided invoice's view never counts, and a draft, an unknown token or another place's invoice is not found.",
                input: z::object([("token", z::string().min(1))]),
                output: z::object([("counted", z::boolean())]),
                tables: vec!["payments.invoices"],
                action_class: ActionClass::Irreversible,
                undo: UndoRule::none("A view is kept as it happened."),
                principals: vec![PrincipalKind::Visitor],
                examples: vec![json!({ "token": "pay-token" })],
                handler: handler(invoice_page_view),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.invoices.attachments.add",
                title: "Attach a file to an invoice",
                description: "Attaches a file (at most 10 MB, at most 10 to an invoice) to an invoice that is not void, and answers the invoice with its attachments. records.files.link opens one by its fileId.",
                input: z::object([
                    ("id", id()),
                    ("name", z::string().trim().min(1).max(255)),
                    ("contentType", z::string().trim().min(1).max(200)),
                    ("contentBase64", z::string().min(1)),
                ]),
                output: invoice(),
                tables: vec!["payments.invoices", "owned_files"],
                action_class: ActionClass::Reversible,
                examples: vec![json!({ "id": EXAMPLE_ID, "name": "scope-of-work.pdf", "contentType": "application/pdf", "contentBase64": "JVBERi0xLjQK" })],
                handler: handler(attachment_add),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.invoices.attachments.remove",
                title: "Take a file off an invoice",
                description: "Takes one attached file off an invoice, by its fileId, and answers the invoice with the attachments left.",
                input: z::object([("id", id()), ("fileId", id())]),
                output: invoice(),
                tables: vec!["payments.invoices"],
                action_class: ActionClass::Reversible,
                examples: vec![json!({ "id": EXAMPLE_ID, "fileId": EXAMPLE_ID })],
                handler: handler(attachment_remove),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.invoices.record-payment",
                title: "Record a payment by hand",
                description: "Records cash, a cheque, a bank transfer or another payment taken outside the provider against an invoice, in full or in part, with the day it was paid (paidOn, today when left out, never a day to come) and an optional note. The Contact gets a receipt, as for a card payment. To correct it, refund the payment (payments.refunds.create), which asks no provider.",
                input: z::object([
                    ("id", id()),
                    ("amount", money_input_schema()),
                    ("method", z::enumeration(&["cash", "check", "bank-transfer", "other"])),
                    ("paidOn", local_date().optional()),
                    ("note", z::string().optional()),
                ]),
                output: z::object([("invoice", invoice()), ("payment", payment())]),
                tables: vec!["payments.invoices", "payments.payments"],
                action_class: ActionClass::Compensatable,
                includes: vec![SEND_MESSAGE],
                examples: vec![json!({ "id": EXAMPLE_ID, "amount": usd(49.0), "method": "cash" })],
                handler: handler(record_payment),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Delete,
            Tool {
                name: "payments.invoices.void",
                title: "Void an invoice",
                description: "Voids an invoice nothing has been paid on: it keeps its number and can no longer be paid. A paid or part-paid invoice is refunded instead. A void cannot be undone.",
                input: z::object([("id", id())]),
                output: invoice(),
                tables: vec!["payments.invoices"],
                action_class: ActionClass::Compensatable,
                examples: vec![json!({ "id": EXAMPLE_ID })],
                handler: handler(void),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Create,
            Tool {
                name: "payments.invoices.schedules.create",
                title: "Schedule recurring invoices",
                description: "Plans an invoice every week, month or year from a start date in a time zone, a number of times or until an end date. A day past a short month's end is that month's last day. With a saved card the Contact agreed to, each invoice is charged when issued.",
                input: z::object([
                    ("contactId", id()),
                    ("lines", z::array(line_input()).min(1)),
                    ("interval", z::enumeration(&["week", "month", "year"])),
                    ("every", z::whole_number_in(Some(1.0), None).default(1)),
                    ("startsOn", local_date()),
                    ("timeZone", time_zone()),
                    ("count", z::whole_number_in(Some(1.0), None).optional()),
                    ("endsOn", local_date().optional()),
                    ("channels", z::array(channel()).min(1).default(json!(["email"]))),
                    ("paymentMethodId", id().optional()),
                    ("name", schedule_name().optional()),
                ]),
                output: invoice_schedule(),
                tables: vec!["payments.schedules"],
                action_class: ActionClass::Reversible,
                examples: vec![json!({
                    "contactId": EXAMPLE_ID,
                    "lines": [{ "description": "Retainer", "unitAmount": usd(100.0), "quantity": 1 }],
                    "interval": "month",
                    "startsOn": "2026-12-01",
                    "timeZone": "America/New_York",
                })],
                handler: handler(schedule_create),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.invoices.schedules.update",
                title: "Change a recurring schedule",
                description: "Changes the name, the lines, the channels its invoices go out on, the number of invoices, the end date or the saved card of a schedule; and, while it has issued no invoice yet, how often it issues (interval, every) and its start date. Invoices already issued stay as they are.",
                input: z::object([
                    ("id", id()),
                    ("name", schedule_name().nullable().optional()),
                    ("lines", z::array(line_input()).min(1).optional()),
                    ("channels", z::array(channel()).min(1).optional()),
                    ("interval", z::enumeration(&["week", "month", "year"]).optional()),
                    ("every", z::whole_number_in(Some(1.0), None).optional()),
                    ("startsOn", local_date().optional()),
                    ("count", z::whole_number_in(Some(1.0), None).nullable().optional()),
                    ("endsOn", local_date().nullable().optional()),
                    ("paymentMethodId", id().nullable().optional()),
                ]),
                output: invoice_schedule(),
                tables: vec!["payments.schedules"],
                action_class: ActionClass::Reversible,
                examples: vec![json!({ "id": EXAMPLE_ID, "count": 6 })],
                handler: handler(schedule_update),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Create,
            Tool {
                name: ISSUE_TOOL,
                title: "Issue a scheduled invoice",
                description: "For the engine's timers only: on a recurring schedule's issue date, makes its invoice from the schedule's lines as they are now and sends it on its channels with its payment link; with a saved card the Contact agreed to, charges it at once and sends the receipt, or, when the card is declined, leaves it sent to pay by its link and shows the failed payment in Needs attention.",
                input: due_event(),
                output: z::object([("outcome", z::enumeration(&["issued", "waiting", "ended"])), ("invoiceId", id().nullable())]),
                tables: vec!["payments.schedules", "payments.invoices", "payments.sequences", "payments.payments"],
                action_class: ActionClass::Compensatable,
                principals: vec![PrincipalKind::System],
                platform_calls: vec![SEND_MESSAGE, "brands.theme.get"],
                examples: vec![due_event_example(ISSUE_EVENT, "invoice-schedule", "scheduleId")],
                handler: handler(schedule_issue),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Send,
            Tool {
                name: DUNNING_TOOL,
                title: "Remind about an unpaid invoice",
                description: "For the engine's timers only: on the days the payment settings name around an unpaid invoice's due date, emails the Contact a reminder with its payment link (the consent check runs as it goes), and once its late fee is due adds the fee as its own line, once. Nothing goes once the invoice is paid or void.",
                input: due_event(),
                output: z::object([("reminded", z::boolean()), ("feeAdded", z::boolean())]),
                tables: vec!["payments.invoices"],
                action_class: ActionClass::Irreversible,
                undo: UndoRule::none("A reminder that went cannot be taken back; a late fee is a line of the invoice, removed by voiding and issuing it again."),
                principals: vec![PrincipalKind::System],
                platform_calls: vec![SEND_MESSAGE],
                examples: vec![due_event_example(DUNNING_EVENT, "invoice", "invoiceId")],
                handler: handler(run_dunning),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Send,
            Tool {
                name: "payments.payment-link.send",
                title: "Text a payment link",
                description: "Texts a Contact a link to pay, through conversations.send, with an invoice made behind it: catalogue items at their prices, or an amount. A Contact with no phone gets nothing and no invoice is made.",
                input: z::object([
                    ("contactId", id()),
                    ("items", z::array(z::object([("priceId", id()), ("quantity", z::whole_number_in(Some(1.0), None).default(1))])).optional()),
                    ("amount", money_input_schema().optional()),
                    ("description", z::string().optional()),
                ]),
                output: z::object([("invoice", invoice()), ("sent", z::boolean()), ("reason", z::string().nullable())]),
                tables: vec!["payments.invoices", "payments.sequences"],
                action_class: ActionClass::Irreversible,
                includes: vec![SEND_MESSAGE, SMS_ESTIMATE],
                principals: link_principals,
                spends: Some(texts_spends(|_| 1, "A text through conversations.send")),
                examples: vec![json!({ "contactId": EXAMPLE_ID, "amount": usd(10.0) })],
                handler: handler(link_send),
                ..Tool::default()
            },
        ),
    ]
}
