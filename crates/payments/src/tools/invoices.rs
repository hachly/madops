// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine;
use madops_base::attention::fix_page;
use madops_base::context::{CallResult, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode};
use madops_base::json::{iso_ms, same_value, stringify};
use madops_base::kit::{NewPublicToken, add_public_token, bearer_text, not_a_guess};
use madops_base::params;
use madops_base::record::attachments::{CreatedBy, FileOwner, OwnedFile, add_owned_file};
use madops_base::record::country::place_language;
use madops_base::record::schemas::json_param;
use madops_base::record::{Place, RecordUndoTarget, Restored, UndoItem, VisibleOptions, can_see, find_records, place_country, place_today, place_zone, standard_values, visible_record};
use madops_base::seams::engine::{ScheduledEventInput, cancel_events, due_event, due_events, schedule_event};
use madops_base::seams::pages::{BrandTheme, FORMAT_VERSION, Fill, FillSpot, PrintOptions, render_pdf, resolve_tokens, starter};
use madops_base::seams::payment_providers::CardSetupRequest;
use madops_base::seams::declared::records::{FilePlace, require_file_links};
use madops_base::shared::address::{PostalAddress, address_lines};
use madops_base::shared::email_layout::{EmailBlock, EmailLink, email_action_html, email_blocks_html, email_blocks_text};
use madops_base::shared::phone::contact_zone;
use madops_base::shared::regions::region_name_said;
use madops_base::shared::wall_clock::{DEFAULT_SEND_HOURS, DateOrder, date_of, date_order_of, instant_at, shut_until, start_of_day};
use madops_base::shared::words::{labelled, long_day, money_said, number_said, only_left_to_right, right_to_left, words};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CostEstimate, Exposure, RoleAction, SensitiveKind, Sensitivity, Spends, Tool, UndoRule, handler};
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::card_link_store::{ask_for_page, business_name};
use crate::checkout_theme::{business_logo, business_logo_schema, page_theme_schema, page_theme, provider_schema};
use crate::common::{
    Attached, INVOICE_PDF, Message, NUMBER_PREFIX, PageLinks, SEND_MESSAGE, SMS_ESTIMATE, Text, account_of, can_take_payments, changed_since_shown, chosen_address, contact_info, db_of, due_under, each_once,
    Payer, RowUndo, invalid, lock_under, log_place, methods_of, next_number, not_found, number_digits, page_expiry, page_links, pay_tool, payer, pdf_attached, place_of, price_texts,
    provider_of, record_event, renumbered, sales_account, send_to_contact, send_with_files, settings_of, snap_place, sql_one, sql_rows,
    staff, staff_and_visitors, take_referenced, texts_estimate, tool_error, visitor_on, visitor_page_on,
};
use crate::deps::{Deps, deps};
use crate::drafts::{DraftSale, change_draft, draft_line, draft_lines};
use crate::invoice_terms::{
    discount_given, discount_input, discount_stored, fee_due, late_fee_input, late_fee_stored, part_amounts, part_name, part_states, parts_closed, parts_for, parts_given, parts_json, parts_of, parts_spread, parts_stored,
    payment_schedule_input, policy_of, tip_of, tips_input, tips_stored, FeePolicy,
};
use crate::invoicing::{business_details, business_details_schema, default_fee_policy, default_tips, due_days_of, invoice_prefix, invoice_terms, invoice_title, partial_allowed, partial_minimum_bps, sends_receipts};
use crate::ledger::{
    ChargeInput, INVOICE_CLOSED, INVOICE_PAYMENT_FAILED, InvoiceChange, Paid, ReceiptAbout, RecordInput, apply_to_invoice, charge, customer_refused, invoice_event, invoice_unpaid, invoice_unpaid_key, receipt, record, refusal_of,
    paid_in_full, refused_on_page, sold_from_stock, unpaid_notice,
};
use crate::manual_methods::{method_name_input, named_method, offered_manual_method, offered_manual_methods, payable_on_or_by_hand, recorded_method};
use crate::money::{add, format, is_whole_minor, money, share};
use crate::net_sales::count_invoice;
use crate::order_receipt::Words;
use crate::pricing::{Listed, Priced, counts, inputs_of, listed, listed_amount, named_taxes, paid_once, price_lines, tax_rows_schema, taxes_by_rate, with_line_currency};
use crate::processing_fees::{confirmed_fee, fee_shown, payer_fee, payer_on_page};
use madops_base::shared::wall_clock::time_zone;
use crate::renewals::is_planned;
use crate::schemas::{
    EXAMPLE_ID, channel, id, instant, invoice, invoice_schedule, line_input, local_date, money_input_schema, money_schema, payment, payment_method_kind, pick_one, processing_fee_shown, send_result, usd,
};
use crate::store::{covered_of, due_of, follow_prices, free_to_charge, invoice_out, invoice_row, invoice_status, next_due_on, payment_out, selling_price, tax_rates};
use crate::tax::{AutoTax, Buyer, TaxBookOptions, billed_buyer, billed_place, contact_buyer_as_given, or_the_shop, tax_book};
use crate::tools::checks::call_off_open;
use crate::tools::money_tools::asked_once;
use crate::tools::sales::reference_schema;
use crate::util::{arr, b, day, day_of_ms, filled, get, is_null, js_string, ms_of, n, num, numf, opt_i64, s, st};

pub const ISSUE_TOOL: &str = "payments.invoices.schedules.issue";
pub const ISSUE_EVENT: &str = "payments.invoice-schedule-due";
pub const LOOK_TOOL: &str = "payments.invoices.schedules.replan";
pub const DUNNING_TOOL: &str = "payments.invoices.reminders.run";
pub const DUNNING_EVENT: &str = "payments.invoice-dunning-due";
const REMIND_ONLY: &str = "remindInvoiceId";
pub const INVOICE_FILES: &str = "payment-invoice";

const MOST_ATTACHMENTS: usize = 10;
const ATTACHMENT_BYTES: usize = 10 * 1024 * 1024;
const MOST_INVOICES: i64 = 1000;
const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 86_400_000;
const REFUSED: &str = "refused";

fn day_start(date: &str) -> i64 {
    madops_base::js::date_parse(&format!("{date}T00:00:00Z")).unwrap_or(0)
}

fn add_days(date: &str, n: i64) -> String {
    day_of_ms(day_start(date) + n * DAY_MS)
}

fn json_or_null(value: &Value) -> Param {
    if value.is_null() { Param::Null } else { Param::from(stringify(value)) }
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
    let pay_token = add_public_token(db, &NewPublicToken { kind: "payments.invoice".into(), value: None, expires_at, plain: false }).await?;
    let prefix = match s(n, "numberPrefix") {
        Some(p) => p,
        None => invoice_prefix(&settings_of(db, place, false).await?),
    };
    let number = next_number(db, place, "invoice", Some(&prefix)).await?;
    let priced = get(n, "priced");
    let company = if s(n, "state").as_deref() == Some("sent") { billed_company(db, place, &json!({ "company_id": get(n, "companyId") })).await? } else { Vec::new() };
    db.query(
        "INSERT INTO payments.invoices (sub_account_id, account_id, id, number, kind, contact_id, company_id, opportunity_id, state, currency, lines, subtotal_micros, tax_micros,
       total_micros, issued_on, due_on, allow_partial, methods, payment_account_id, pay_token, terms, sent_at, last_sent_at, estimate_id, schedule_id, created_at,
       name, discount, automatic_tax, tips, payment_schedule, late_fee, subscription_id, sent_channels, billed_company)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21,
       CASE WHEN $9 = 'sent' THEN clock_timestamp() END, CASE WHEN $9 = 'sent' THEN clock_timestamp() END, $22, $23, clock_timestamp(),
       $24, $25, $26, $27, $28, $29, $30, $31, $32)",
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
            Param::from(strings_of(get(n, "sentChannels"))),
            kept_company(company),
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

fn line_label(l: &Value, language: &str) -> String {
    let quantity = get(l, "quantity");
    let times = if numf(quantity) != 1.0 { format!(" × {}", number_said(language, &js_string(quantity))) } else { String::new() };
    format!("{}{times}", js_string(get(l, "description")))
}

fn invoice_message(links: &PageLinks, row: &Value, today: &str, business: &str, country: Option<&str>, language: &str) -> Said {
    let out = invoice_out(links, row, today);
    let currency = st(row, "currency");
    let money = |micros: i64| money_said(language, micros, &currency);
    let say = |key: &str| words(language, key, &[]);
    let line = |label: &str, value: &str| labelled(language, label, value);
    let schedule = get(row, "payment_schedule");
    let due = if schedule.is_null() { due_of(row) } else { part_amounts(&parts_of(schedule), covered_of(row), today).0 };
    let discount = n(get(&out, "discountTotal"), "amountMicros");
    let lines: Vec<(String, i64)> = arr(row, "lines").iter().filter(|l| counts(l)).map(|l| (line_label(l, language), listed_amount(l))).collect();
    let due_on = long_day(language, &next_due_on(row), country);
    let parts: Vec<Value> = get(&out, "paymentSchedule").as_array().cloned().unwrap_or_default();
    let tax = n(row, "tax_micros");
    let total = n(row, "total_micros");
    let Listed { subtotal, tax_included } = listed(arr(row, "lines"), discount, tax, total);
    let tax_key = if tax_included { "server.money.taxRateIncluded" } else { "server.money.taxRate" };
    let tax_rows: Vec<(String, String)> = taxes_by_rate(arr(row, "lines"), &currency)
        .iter()
        .map(|t| {
            let rate = format!("{}%", number_said(language, &js_string(get(t, "rate"))));
            let of = words(language, "server.money.taxBase", &[("rate", &rate), ("base", &money(n(get(t, "base"), "amountMicros")))]);
            (words(language, tax_key, &[("rate", &of)]), money(n(get(t, "amount"), "amountMicros")))
        })
        .collect();
    let number = st(row, "number");
    let pay_url = st(&out, "payUrl");
    let paid = |p: &Value, text: String| if st(p, "status") == "paid" { words(language, "server.money.partPaid", &[("text", &text)]) } else { text };
    let part_day = |p: &Value| long_day(language, &st(p, "dueOn"), country);
    let part_amount = |p: &Value| money(n(get(p, "amount"), "amountMicros"));
    let terms = filled(row, "terms");
    let mut text: Vec<String> = Vec::new();
    text.extend(lines.iter().map(|(label, t)| line(label, &money(*t))));
    text.push(String::new());
    if discount > 0 || tax > 0 {
        text.push(line(&say("server.money.subtotal"), &money(subtotal)));
    }
    if discount > 0 {
        text.push(line(&say("server.money.discount"), &format!("-{}", money(discount))));
    }
    text.extend(tax_rows.iter().map(|(label, amount)| line(label, amount)));
    text.push(line(&say("server.money.total"), &money(total)));
    text.extend(parts.iter().map(|p| line(&part_day(p), &paid(p, part_amount(p)))));
    if due != total {
        text.push(line(&say("server.money.amountDue"), &money(due)));
    }
    text.push(words(language, "server.invoice.dueBy", &[("day", &due_on)]));
    text.push(String::new());
    text.push(line(&say("server.invoice.view"), &pay_url));
    let files: Vec<EmailLink> = arr(row, "attachments").iter().map(|a| EmailLink { label: st(a, "name"), url: format!("{pay_url}?file={}", st(a, "fileId")) }).collect();
    text.extend(files.iter().map(|f| format!("{}: {}", f.label, f.url)));
    if let Some(t) = &terms {
        text.push(String::new());
        text.push(t.clone());
    }
    let mut rows: Vec<(String, String)> = lines.iter().map(|(label, t)| (label.clone(), money(*t))).collect();
    if discount > 0 || tax > 0 {
        rows.push((say("server.money.subtotal"), money(subtotal)));
    }
    if discount > 0 {
        rows.push((say("server.money.discount"), format!("-{}", money(discount))));
    }
    rows.extend(tax_rows);
    rows.push((say("server.money.total"), money(total)));
    rows.extend(parts.iter().map(|p| (paid(p, part_day(p)), part_amount(p))));
    if due != total {
        rows.push((say("server.money.amountDue"), money(due)));
    }
    let mut html = vec![
        email_blocks_html(language, &[
            EmailBlock::Text { text: words(language, "server.invoice.amountDueBy", &[("amount", &money(due)), ("day", &due_on)]) },
            EmailBlock::Rows { rows },
        ]),
        email_action_html(&say("server.invoice.view"), &pay_url),
    ];
    if !files.is_empty() {
        html.push(email_blocks_html(language, &[EmailBlock::Links { links: files }]));
    }
    if let Some(t) = &terms {
        html.push(email_blocks_html(language, &[EmailBlock::Note { text: t.clone() }]));
    }
    let (subject, ready) = if business.is_empty() { ("server.invoice.subjectNoBusiness", "server.invoice.readyNoBusiness") } else { ("server.invoice.subject", "server.invoice.ready") };
    let values = [("number", number.as_str()), ("business", business), ("amount", &money(due)), ("link", &pay_url)];
    Said {
        subject: words(language, subject, &values),
        body: words(language, ready, &values),
        text: text.join("\n"),
        html: html.join("\n"),
        url: pay_url,
    }
}

async fn buyer(ctx: &Ctx, place: &Place, company_id: &Value, contact_id: &str) -> Result<Buyer, Error> {
    billed_buyer(db_of(ctx)?, place, company_id.as_str(), Some(contact_id)).await
}

async fn price_invoice_texts(ctx: &Ctx, place: &Place, links: &PageLinks, today: &str, invoices: &[(&Value, Option<String>)], channels: &[String], reminder: Option<&str>) -> Result<(), Error> {
    if !channels.iter().any(|c| c == "sms") {
        return Ok(());
    }
    let business = business_name(db_of(ctx)?, place).await?;
    let country = place_country(db_of(ctx)?, place).await?;
    let language = place_language(db_of(ctx)?, place).await?;
    let texts: Vec<Text> = invoices
        .iter()
        .filter_map(|(row, phone)| {
            let phone = phone.clone().filter(|p| !p.is_empty())?;
            if st(row, "state") == "void" {
                return None;
            }
            let body = invoice_message(links, row, today, &business, country.as_deref(), language).body;
            Some(Text { contact_id: st(row, "contact_id"), to: Some(phone), body: if reminder.is_none() { body } else { words(language, "server.invoice.reminder", &[("text", &body)]) } })
        })
        .collect();
    price_texts(ctx, &texts).await
}

pub async fn send_invoice(ctx: &Ctx, place: &Place, links: &PageLinks, today: &str, invoice: &Value, channels: &[&str], reminder: Option<&str>) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let row = get(invoice, "row");
    let name = st(invoice, "name");
    let email = s(invoice, "email");
    let phone = s(invoice, "phone");
    let takes = s(invoice, "takes");
    let emails = channels.contains(&"email") && email.as_deref().is_some_and(|e| !e.is_empty()) && st(row, "state") != "void";
    let pdf = if emails && reminder.is_none() { invoice_attached(ctx, place, links, today, row, &name).await } else { None };
    let language = place_language(db, place).await?;
    let said = invoice_message(links, row, today, &business_name(db, place).await?, place_country(db, place).await?.as_deref(), language);
    let (subject, body, text, html) = match reminder {
        None => (said.subject.clone(), said.body.clone(), said.text.clone(), said.html.clone()),
        Some(_) => (words(language, "server.invoice.reminderSubject", &[("subject", &said.subject)]), words(language, "server.invoice.reminder", &[("text", &said.body)]), said.text.clone(), said.html.clone()),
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
                    action: Some((words(language, "server.invoice.view", &[]), said.url.clone())),
                },
                files,
            )
            .await?;
            results.push(json!({ "channel": channel, "sent": sent.sent, "reason": sent.reason, "stored": sent.stored, "messageId": sent.message_id }));
        }
    }
    if !results.iter().any(|r| b(r, "sent")) {
        let stays = invoice_row(db, place, &row_id, false).await?;
        return Ok(json!({ "invoice": invoice_out(links, stays.as_ref().unwrap_or(row), today), "results": results }));
    }
    let by = if reminder.is_none() { sent_channels(row, &results) } else { strings_of(get(row, "sent_channels")) };
    let marked = mark_sent(ctx, place, row, takes.as_deref(), by).await?;
    Ok(json!({ "invoice": invoice_out(links, &marked, today), "results": results }))
}

async fn invoice_attached(ctx: &Ctx, place: &Place, links: &PageLinks, today: &str, row: &Value, customer: &str) -> Option<Attached> {
    let mut sending = row.clone();
    if st(row, "state") == "draft" {
        sending["state"] = json!("sent");
    }
    let out = invoice_out(links, &sending, today);
    let made = match deps(ctx) {
        Ok(deps) => invoice_pdf(ctx, &deps, place, &sending, &out, customer).await,
        Err(error) => Err(error),
    };
    match made {
        Ok((bytes, _)) => pdf_attached(INVOICE_PDF, st(row, "id"), format!("Invoice {}.pdf", st(row, "number")), bytes),
        Err(error) => {
            eprintln!("{}", json!({ "level": "WARN", "message": "Invoice PDF not attached", "invoiceId": st(row, "id"), "reason": error.to_string() }));
            None
        }
    }
}

pub fn sent_channels(row: &Value, results: &[Value]) -> Vec<String> {
    let mut all = strings_of(get(row, "sent_channels"));
    all.extend(results.iter().filter(|r| b(r, "sent")).map(|r| st(r, "channel")));
    each_once(&all)
}

fn going_out(row: &Value, today: &str, keep_dates: bool) -> Value {
    let mut out = row.clone();
    if st(row, "state") != "draft" || next_due_on(row).as_str() >= today {
        return out;
    }
    if keep_dates {
        out["days_from"] = json!(today);
        return out;
    }
    let days = (day_start(today) - day_start(&day(get(row, "issued_on")))) / DAY_MS;
    out["issued_on"] = json!(today);
    out["due_on"] = json!(add_days(&day(get(row, "due_on")), days));
    for part in out["payment_schedule"].as_array_mut().into_iter().flatten() {
        part["dueOn"] = json!(add_days(&st(part, "dueOn"), days));
    }
    out
}

fn days_from_of(row: &Value) -> Option<String> {
    if is_null(row, "days_from") { None } else { Some(day(get(row, "days_from"))) }
}

async fn mark_sent(ctx: &Ctx, place: &Place, row: &Value, takes: Option<&str>, by: Vec<String>) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let id = st(row, "id");
    let now = madops_base::json::iso_ms(ctx.now());
    if is_null(row, "sent_at") {
        let mut sending = row.clone();
        sending["state"] = json!("sent");
        sending["sent_channels"] = json!(by);
        sending["sent_at"] = json!(now);
        keep_dunning(ctx, place, &place_zone(db, place).await?, &sending, true, true).await?;
    }
    let stands = crate::tools::estimates::awaits_update(db, place, row).await?;
    let days_from = if stands { Some(place_today(db, place, ctx.now()).await?) } else { days_from_of(row) };
    let before = snap_place(db, "invoice", place, &id).await?;
    db.query(
        "UPDATE payments.invoices SET state = CASE WHEN state = 'draft' THEN 'sent' ELSE state END, sent_at = coalesce(sent_at, $5::timestamptz),
       last_sent_at = $5::timestamptz, payment_account_id = coalesce(payment_account_id, $4::uuid), sent_channels = $10, billed_company = coalesce(billed_company, $11::jsonb), version = version + 1,
       issued_on = CASE WHEN state = 'draft' THEN $6::date ELSE issued_on END, due_on = CASE WHEN state = 'draft' THEN $7::date ELSE due_on END,
       payment_schedule = CASE WHEN state = 'draft' THEN $8::jsonb ELSE payment_schedule END, days_from = CASE WHEN state = 'draft' OR $12 THEN $9::date ELSE days_from END
     WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        &[
            Param::from(place.sub_account_id.as_str()),
            Param::from(place.account_id.as_str()),
            Param::from(id.as_str()),
            Param::from(takes),
            Param::from(now),
            Param::from(day(get(row, "issued_on"))),
            Param::from(day(get(row, "due_on"))),
            json_or_null(get(row, "payment_schedule")),
            Param::from(days_from),
            Param::array(&by),
            kept_company(billed_company(db, place, row).await?),
            Param::from(stands),
        ],
    )
    .await?;
    let logged = log_place(ctx, "invoice", place, &id, before.as_ref()).await?;
    let first = before.as_ref().is_some_and(|b| b.value.get("sent_at").is_none_or(Value::is_null));
    if first && logged.value.get("state").and_then(Value::as_str) == Some("sent") {
        let mut resolved = crate::tools::estimates::accepted_keys(db, place, row).await?;
        resolved.extend([invoice_unpaid_key(&id), invoice_unsent_key(&id)]);
        invoice_event(ctx, place, "payments.invoice.sent", &id, &logged.value, crate::util::object(json!({ "attentionResolved": resolved }))).await?;
    }
    let after = invoice_row(db, place, &id, false).await?.ok_or_else(not_found)?;
    if stands {
        plan_again(ctx, place, &after).await?;
    }
    Ok(after)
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
    let held = due_events(db, &issue_key(&id)).await?.iter().any(|e| e.data.contains_key(REFUSED));
    let Some(next) = next_issue(row) else {
        cancel_events(db, &issue_key(&id)).await?;
        if held {
            goes_on(ctx, &id);
        }
        return Ok(());
    };
    let at = instant_at(&next, "00:00", &st(row, "time_zone"));
    if at <= ctx.now() && is_planned(ctx, &format!("payments.invoice-schedule-lost:{id}")).await? {
        return Ok(());
    }
    let waits = held && at <= ctx.now();
    if held && !waits {
        goes_on(ctx, &id);
    }
    plan_issue(ctx, &id, at, waits.then_some("")).await
}

async fn plan_issue(ctx: &Ctx, id: &str, at: i64, refused: Option<&str>) -> Result<(), Error> {
    let mut data = Map::new();
    data.insert("scheduleId".into(), json!(id));
    if let Some(why) = refused {
        data.insert(REFUSED.into(), json!(why));
    }
    schedule_event(
        db_of(ctx)?,
        &ScheduledEventInput {
            record_kind: Some("invoice-schedule".into()),
            record_id: Some(id.to_owned()),
            data: Some(data),
            now: Some(ctx.now()),
            tool: Some(ISSUE_TOOL.into()),
            ..ScheduledEventInput::new(issue_key(id), ISSUE_EVENT, at)
        },
    )
    .await
}

fn dunning_key(invoice_id: &str) -> String {
    format!("payments.invoice-dunning:{invoice_id}")
}

fn day_from(due_on: &str, days: i64, zone: &str) -> i64 {
    start_of_day(&add_days(due_on, days), zone)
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
    let parts = parts_of(schedule);
    let paid = part_states(&parts, n(row, "paid_micros"));
    part_states(&parts, covered_of(row))
        .into_iter()
        .zip(paid)
        .filter(|(_, paid)| paid.covered_micros < paid.owed_micros)
        .map(|(p, _)| {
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
    from: String,
    reminders: Vec<i64>,
    fee: Option<(i64, i64)>,
    next_fee: Option<i64>,
}

fn dunning_of(row: &Value, settings: &Value, now: i64, zone: &str, hours: &ReminderHours, fees: bool) -> Result<Vec<DunPlan>, Error> {
    if st(row, "state") != "sent" || n(row, "total_micros") <= n(row, "paid_micros") {
        return Ok(Vec::new());
    }
    let currency = st(row, "currency");
    let policy = fee_policy(row, settings).filter(|_| fees);
    let charged: i64 = arr(row, "lines").iter().filter(|l| s(l, "kind").as_deref() == Some("late-fee")).map(|l| n(l, "totalMicros")).sum();
    let mut room = policy.as_ref().and_then(|p| p.max_micros).map(|max| (max - charged).max(0));
    let mut days = ints_of(get(settings, "reminder_days"));
    days.sort_unstable();
    days.dedup();
    let issued_on = day(get(row, "issued_on"));
    let days_from = days_from_of(row);
    let sent_on = ms_of(get(row, "sent_at")).map_or_else(|| issued_on.clone(), |at| date_of(at, zone).into_string()).max(days_from.clone().unwrap_or_default());
    let since = ms_of(get(settings, "reminders_since")).map(|at| date_of(at, &hours.zone).into_string());
    let mut plans = Vec::new();
    for unit in units_of(row) {
        let from = match &days_from {
            Some(on) if unit.due_on < *on => add_days(on, (day_start(&unit.due_on) - day_start(&issued_on)) / DAY_MS),
            _ => unit.due_on.clone(),
        };
        let (fee, next_fee) = match &policy {
            None => (None, None),
            Some(policy) => {
                let due = fee_due(policy, &from, unit.position, unit.remaining, room, now, zone, &currency)?;
                (due.fee.map(|f| (f.amount_micros, f.fee_no)), due.next)
            }
        };
        if let Some(r) = room.as_mut() {
            *r -= fee.map_or(0, |f| f.0);
        }
        let reminders = days
            .iter()
            .copied()
            .filter(|d| !unit.reminded.contains(d) && add_days(&from, *d) > sent_on && since.as_ref().is_none_or(|since| add_days(&from, *d) >= *since))
            .collect();
        plans.push(DunPlan { unit, from, reminders, fee, next_fee });
    }
    Ok(plans)
}

async fn hold_dunning(db: &Db, place: &Place, row: &Value, plans: &mut [DunPlan]) -> Result<bool, Error> {
    let waits = !plans.is_empty() && crate::tools::estimates::awaits_update(db, place, row).await?;
    for p in plans.iter_mut().filter(|_| waits) {
        p.reminders.clear();
        (p.fee, p.next_fee) = (None, None);
    }
    Ok(waits)
}

fn overdue_at(due_on: &str, zone: &str) -> i64 {
    day_from(due_on, 1, zone)
}

fn overdue_key(unit: &DunUnit) -> String {
    format!("{}:{}", unit.part_id.as_deref().unwrap_or("invoice"), unit.due_on)
}

fn reminded_by(row: &Value) -> Vec<String> {
    let by = strings_of(get(row, "sent_channels"));
    if by.is_empty() { vec!["email".to_owned()] } else { by }
}

struct ReminderHours {
    zone: String,
    texts: bool,
}

async fn reminder_hours(ctx: &Ctx, place: &Place, zone: &str, row: &Value) -> Result<ReminderHours, Error> {
    let contact = contact_info(db_of(ctx)?, place, s(row, "contact_id").as_deref()).await?;
    let theirs = contact.and_then(|c| contact_zone(c.time_zone.as_deref(), c.phone.as_deref(), ctx.now()));
    Ok(ReminderHours { zone: theirs.unwrap_or_else(|| zone.to_owned()), texts: reminded_by(row).iter().any(|c| c == "sms") })
}

fn remind_at(due_on: &str, days: i64, hours: &ReminderHours, now: i64) -> i64 {
    let opening = |at: i64| shut_until(Some(DEFAULT_SEND_HOURS), &HashSet::new(), &hours.zone, at, None).unwrap_or(at);
    let at = opening(day_from(due_on, days, &hours.zone));
    if at > now || !hours.texts { at } else { opening(now) }
}

pub async fn keep_dunning(ctx: &Ctx, place: &Place, zone: &str, row: &Value, sending: bool, fees: bool) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let now = ctx.now();
    let id = st(row, "id");
    let hours = reminder_hours(ctx, place, zone, row).await?;
    let mut plans = dunning_of(row, &settings_of(db, place, false).await?, now, zone, &hours, fees)?;
    let waits = hold_dunning(db, place, row, &mut plans).await?;
    let overdue: Vec<&DunPlan> = plans.iter().filter(|p| sending || overdue_at(&p.from, zone) > now).collect();
    let mut moments: Vec<i64> = Vec::new();
    for p in &plans {
        moments.extend(p.reminders.iter().map(|d| remind_at(&p.from, *d, &hours, now)));
        if p.fee.is_some() {
            moments.push(now);
        }
        if let Some(next) = p.next_fee {
            moments.push(next);
        }
    }
    moments.extend(overdue.iter().map(|p| overdue_at(&p.from, zone)));
    moments.extend(waits.then_some(now + DAY_MS));
    let Some(soonest) = moments.iter().copied().min() else {
        cancel_events(db, &dunning_key(&id)).await?;
        return Ok(());
    };
    let mut data = Map::new();
    data.insert(if fees { "invoiceId" } else { REMIND_ONLY }.into(), json!(id));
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

async fn plan_again(ctx: &Ctx, place: &Place, row: &Value) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let waits = "SELECT 1 FROM engine.scheduled_event WHERE sub_account_id = $1 AND account_id = $2 AND key = $3 AND data ->> 'invoiceId' IS NOT NULL";
    let fees = !db.query(waits, params![place.sub_account_id.as_str(), place.account_id.as_str(), dunning_key(&st(row, "id"))]).await?.is_empty();
    keep_dunning(ctx, place, &place_zone(db, place).await?, row, false, fees).await
}

pub async fn look_again(ctx: &Ctx, place: &Place) -> Result<(), Error> {
    db_of(ctx)?
        .query(
            "SELECT engine.schedule_event(i.job, $3, 'invoice', i.id, coalesce(e.data, jsonb_build_object($6::text, i.id)), now(), $4)
               FROM (SELECT *, $5::text || id AS job FROM payments.invoices
                      WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND state = 'sent' AND kind NOT IN ('payment-link', 'proration')
                        AND total_micros > paid_micros) i
               LEFT JOIN engine.scheduled_event e ON e.sub_account_id = i.sub_account_id AND e.account_id = i.account_id AND e.key = i.job
              WHERE e.run_at IS NULL OR e.run_at > now()
              ORDER BY i.id",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), DUNNING_EVENT, DUNNING_TOOL, dunning_key(""), REMIND_ONLY],
        )
        .await?;
    Ok(())
}

pub fn asked_now(row: &Value, today: &str) -> i64 {
    let schedule = get(row, "payment_schedule");
    if schedule.is_null() { due_of(row) } else { part_amounts(&parts_of(schedule), covered_of(row), today).0 }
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
    let choice = if schedule.is_null() { None } else { Some(part_amounts(&parts_of(schedule), covered_of(row), &place_today(db, place, ctx.now()).await?)) };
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
    if amount < due && !on_an_end {
        let least = least_part(row, &settings_of(db, place, false).await?)?;
        if amount < least {
            return Err(invalid("amount", format!("A part payment of this invoice is at least {}, or everything due ({}).", format(least, &currency), format(due, &currency))).into());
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
    let mut saved_card = None;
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
        saved_card = Some(card);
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
    asked.saved_card = saved_card;
    asked.contact_id = Some(contact_id.clone());
    asked.customer = contact_id.clone();
    asked.description = format!("Invoice {number}");
    asked.invoice_id = Some(invoice_id.clone());
    asked.tells_invoice = b(input, "invoiceSaved") && amount == due;
    asked.path = s(input, "path").unwrap_or_else(|| if saved.is_none() { "card".into() } else { "paymentMethodId".into() });
    let payment = match charge(ctx, deps, &asked).await {
        Ok(payment) => payment,
        Err(error) => {
            if let Some(reason) = refusal_of(&error) {
                customer_refused(ctx, place, row, charged, &reason).await?;
            }
            return Err(error);
        }
    };
    if b(&payment, "again") {
        return Ok(payment);
    }
    let succeeded = st(&payment, "status") == "succeeded";
    apply_to_invoice(ctx, place, &invoice_id, if succeeded { InvoiceChange { paid: amount, ..InvoiceChange::default() } } else { InvoiceChange { processing: amount, ..InvoiceChange::default() } }).await?;
    if succeeded {
        let payment_id = st(&payment, "id");
        receipt(ctx, db, place, ReceiptAbout { kind: "payment", id: &payment_id }, Some(&contact_id), Paid::Invoice(&number), charged, &currency, None, None).await?;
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

async fn agreed(db: &Db, place: &Place, lines: &[Value]) -> Result<Vec<Value>, Error> {
    let mut out = Vec::new();
    for line in lines {
        let mut line = line.clone();
        let sold = sql_one(
            db,
            "SELECT coalesce(v.price_micros, p.amount_micros) AS amount_micros, p.currency FROM payments.prices p
         LEFT JOIN payments.variants v ON v.sub_account_id = p.sub_account_id AND v.account_id = p.account_id AND v.product_id = p.product_id AND v.id = $4 AND v.currency = p.currency
        WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), s(&line, "priceId"), s(&line, "variantId")],
        )
        .await?;
        if let Some(sold) = sold {
            if is_null(&line, "unitAmount") {
                line["unitAmount"] = json!({ "amountMicros": n(&sold, "amount_micros"), "currency": get(&sold, "currency") });
            } else if is_null(get(&line, "unitAmount"), "currency") {
                line["unitAmount"]["currency"] = get(&sold, "currency").clone();
            }
            let mut now = line.clone();
            follow_prices(db, place, vec![&mut now]).await?;
            if selling_price(db, place, &st(&now, "priceId")).await?.is_some_and(|p| get(&p, "currency") == get(&sold, "currency")) {
                line = now;
            }
        }
        out.push(line);
    }
    Ok(out)
}

async fn sold_lines(db: &Db, place: &Place, lines: &[Value], stored: &[Value]) -> Result<Vec<Value>, Error> {
    let stored = agreed(db, place, stored).await?;
    let mut out = Vec::new();
    for (i, line) in agreed(db, place, lines).await?.into_iter().enumerate() {
        let price_id = s(&line, "priceId");
        let price = match &price_id {
            None => None,
            Some(p) => selling_price(db, place, p).await?,
        };
        let Some(price_id) = price_id.filter(|_| !price.as_ref().is_some_and(|p| is_null(p, "product_trashed"))) else {
            out.push(line);
            continue;
        };
        let currency = |line: &Value| s(get(line, "unitAmount"), "currency");
        if !stored.iter().any(|had| ["priceId", "variantId"].iter().all(|k| s(had, k) == s(&line, k)) && currency(had) == currency(&line)) {
            return Err(invalid(format!("lines.{i}.priceId"), "That price is not in the catalogue.").into());
        }
        let sold = sql_one(
            db,
            "SELECT p.product_id, pr.name FROM payments.prices p
         LEFT JOIN payments.products pr ON pr.sub_account_id = p.sub_account_id AND pr.account_id = p.account_id AND pr.id = p.product_id
        WHERE p.sub_account_id = $1 AND p.account_id = $2 AND p.id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), price_id.as_str()],
        )
        .await?;
        let Some(sold) = sold else { return Err(invalid("lines", "A line of this schedule names a price that never was in the catalogue.").into()) };
        let mut made = Map::new();
        let description = if is_null(&line, "description") { if is_null(&sold, "name") { json!("Item") } else { get(&sold, "name").clone() } } else { get(&line, "description").clone() };
        made.insert("productId".into(), get(&sold, "product_id").clone());
        made.insert("description".into(), description);
        made.insert("quantity".into(), get(&line, "quantity").clone());
        made.insert("unitAmount".into(), get(&line, "unitAmount").clone());
        for key in ["optional", "noTax", "taxRateId"] {
            if madops_base::js::truthy(get(&line, key)) {
                made.insert(key.into(), get(&line, key).clone());
            }
        }
        out.push(Value::Object(made));
    }
    Ok(out)
}

pub(crate) async fn kept_lines(db: &Db, place: &Place, row: &Value) -> Result<Vec<Value>, Error> {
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
        made.insert("productId".into(), get(&line, "productId").clone());
        made.insert("unitAmount".into(), get(&line, "unitAmount").clone());
        made.insert("description".into(), get(&line, "description").clone());
        made.insert("quantity".into(), get(&line, "quantity").clone());
        if madops_base::js::truthy(get(&line, "optional")) {
            made.insert("optional".into(), json!(true));
        }
        for key in ["pickOne", "noTax"] {
            if b(&line, key) {
                made.insert(key.into(), json!(true));
            }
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

pub async fn opportunity_is_theirs(db: &Db, place: &Place, id: &str, contact_ids: &[String]) -> Result<bool, Error> {
    let values = standard_values(db, place, "opportunity", &[id.to_owned()], &["contactId".to_owned()], false).await?;
    let Some(for_contact) = values.get(id).and_then(|v| v.get("contactId")).and_then(Value::as_str) else { return Ok(true) };
    if contact_ids.iter().any(|c| c == for_contact) {
        return Ok(true);
    }
    let linked = sql_one(
        db,
        "SELECT 1 AS linked FROM record_links WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL
           AND ((from_id = $3 AND to_id = ANY ($4::uuid[])) OR (to_id = $3 AND from_id = ANY ($4::uuid[]))) LIMIT 1",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id, contact_ids.to_vec()],
    )
    .await?;
    Ok(linked.is_some())
}

pub async fn linked_opportunity(ctx: &Ctx, place: &Place, id: &str, contact_ids: &[String]) -> Result<(), Error> {
    visible_contact_or_missing(ctx, place, id, "opportunity", false).await?;
    if opportunity_is_theirs(db_of(ctx)?, place, id, contact_ids).await? { Ok(()) } else { Err(invalid("opportunityId", "That Opportunity is another Contact's.").into()) }
}

pub async fn opportunity_after(ctx: &Ctx, place: &Place, asked: Option<&Value>, own: Option<String>, was_for: &[String], now_for: &[String]) -> Result<Option<String>, Error> {
    let same_people = was_for == now_for;
    let Some(asked) = asked.map(|a| a.as_str().map(str::to_owned)) else {
        let Some(own) = own else { return Ok(None) };
        return Ok(if same_people || opportunity_is_theirs(db_of(ctx)?, place, &own, now_for).await? { Some(own) } else { None });
    };
    if let Some(id) = asked.as_deref().filter(|_| asked != own || !same_people) {
        linked_opportunity(ctx, place, id, now_for).await?;
    }
    Ok(asked)
}

async fn agreed_card(ctx: &Ctx, place: &Place, contact_id: &str, card_id: &str) -> Result<Value, Error> {
    let card = sql_one(
        db_of(ctx)?,
        "SELECT * FROM payments.cards WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), card_id],
    )
    .await?;
    match card {
        Some(card) if is_null(&card, "removed_at") && st(&card, "contact_id") == contact_id && !madops_base::shared::js::trim(&st(&card, "agreement_text")).is_empty() => {
            free_to_charge(db_of(ctx)?, &card).await?;
            Ok(card)
        }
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
    let dates = issue_dates(starts_on, interval, every, count, if count.is_none() { ends_on } else { None });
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
        "companyId": get(row, "company_id"),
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
        "dueDays": opt_i64(row, "due_days"),
        "currentTaxRule": b(row, "current_tax_rule"),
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

fn tax_number(language: &str, from: &Value) -> Option<String> {
    filled(from, "taxNumber").map(|number| words(language, "server.invoice.taxNumber", &[("number", &number)]))
}

fn business_lines(settings: &Value, language: &str) -> Vec<String> {
    let details = business_details(settings);
    let lines = ["address", "phone", "website"].iter().filter_map(|key| filled(&details, key)).map(|v| v.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(", "));
    lines.chain(tax_number(language, &details)).collect()
}

async fn billed_company(db: &Db, place: &Place, row: &Value) -> Result<Vec<String>, Error> {
    let mut out = strings_of(get(row, "billed_company"));
    if !out.is_empty() {
        return Ok(out);
    }
    if let Some(id) = s(row, "company_id")
        && let Some(company) = standard_values(db, place, "company", std::slice::from_ref(&id), &["name", "address", "city", "taxNumber"].map(str::to_owned), true).await?.shift_remove(&id)
    {
        let (company, home, language) = (Value::Object(company), place_country(db, place).await?.unwrap_or_default(), place_language(db, place).await?);
        let at = get(&company, "address");
        let address = PostalAddress { lines: strings_of(get(at, "lines")), city: st(&company, "city"), region: s(at, "region"), postal_code: s(at, "postalCode"), country: s(at, "country").unwrap_or_else(|| home.clone()) };
        out.push(st(&company, "name"));
        out.extend(address_lines(&address, |country| if country == home { String::new() } else { region_name_said(language, country) }));
        out.extend(tax_number(language, &company));
    }
    Ok(out)
}

fn kept_company(lines: Vec<String>) -> Param {
    if lines.is_empty() { Param::Null } else { Param::from(stringify(&json!(lines))) }
}

async fn billed_to(db: &Db, place: &Place, row: &Value, person: String) -> Result<Vec<String>, Error> {
    let mut out = billed_company(db, place, row).await?;
    out.extend(Some(person).filter(|name| !name.is_empty()));
    Ok(out)
}

fn in_a_row(lines: Vec<String>, language: &str) -> String {
    let kept = |line: String| if right_to_left(language) && only_left_to_right(&line) { format!("\u{200e}{line}\u{200e}") } else { line };
    lines.into_iter().map(kept).collect::<Vec<_>>().join(" · ")
}

struct Lines(Vec<String>);

impl Fill for Lines {
    fn value(&self, field: &str, _spot: &FillSpot) -> Option<String> {
        field.strip_prefix("data.line").and_then(|at| at.parse::<usize>().ok()).and_then(|at| self.0.get(at).cloned())
    }

    fn known(&self, _field: &str) -> bool {
        true
    }
}

pub async fn receipt_pdf(ctx: &Ctx, deps: &Deps, place: &Place, customer: &str, paid_at: &str, words: Words) -> Result<Vec<u8>, Error> {
    let db = db_of(ctx)?;
    let settings = settings_of(db, place, false).await?;
    let paid_on = long_day(words.language, &place_today(db, place, ms_of(&json!(paid_at)).unwrap_or_else(|| ctx.now())).await?, place_country(db, place).await?.as_deref());
    let mut lines = vec![business_name(db, place).await?];
    lines.push(in_a_row(business_lines(&settings, words.language), words.language));
    lines.push(words.subject.clone());
    lines.extend([paid_on, customer.to_owned()]);
    lines.extend(email_blocks_text(words.language, &words.blocks).lines().map(str::to_owned));
    let body: Vec<Value> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(at, _)| {
            let text = format!("{{{{data.line{at}|}}}}");
            if at == 0 || at == 2 { json!({ "type": "heading", "props": { "text": text, "level": if at == 0 { 2 } else { 1 } } }) } else { json!({ "type": "text", "props": { "text": text } }) }
        })
        .collect();
    let document = serde_json::from_value(json!({ "format": FORMAT_VERSION, "kind": "print", "body": body }))?;
    let theme = match ctx.tools().call(BRAND_THEME, json!({})).await? {
        CallResult::Ok { data, .. } => serde_json::from_value::<BrandTheme>(data).ok(),
        CallResult::Err(_) => None,
    };
    let rendered = render_pdf(
        &deps.platform.seams,
        &document,
        PrintOptions {
            title: words.subject,
            language: words.language,
            saved_at: Some(paid_at.to_owned()),
            tokens: resolve_tokens(theme.as_ref(), None),
            fill: Arc::new(Lines(lines)),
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

async fn invoice_pdf(ctx: &Ctx, deps: &Deps, place: &Place, row: &Value, out: &Value, customer: &str) -> Result<(Vec<u8>, u32), Error> {
    let settings = settings_of(db_of(ctx)?, place, false).await?;
    let language = place_language(db_of(ctx)?, place).await?;
    let say = |key: &str, values: &[(&str, &str)]| words(language, &format!("server.pdf.{key}"), values);
    let title = invoice_title(&settings).unwrap_or_else(|| say("invoice", &[]));
    let business = business_lines(&settings, language);
    let customer = in_a_row(billed_to(db_of(ctx)?, place, row, customer.to_owned()).await?, language);
    let mut document = starter("invoice").ok_or_else(|| Error::other("the invoice layout is missing"))?.document.clone();
    let own = [
        ("Invoice {{data.number|}}", "{{data.title|}} {{data.number|}}"),
        ("Issued {{data.issuedOn|}}. Due {{data.dueOn|}}. {{data.status|}}", "{{data.dates|}}"),
        ("For: {{contact.full_name|}}", "{{data.for|}}"),
        ("{{data.note|Thank you for your business.}}", "{{data.thanks|}}"),
    ];
    document = serde_json::from_str(&own.iter().fold(serde_json::to_string(&document)?, |text, (from, to)| text.replace(from, to)))?;
    if !business.is_empty() {
        let after = document.body.iter().position(|c| c.type_ == "heading").map_or(0, |i| i + 1);
        document.body.insert(after, serde_json::from_value(json!({ "type": "text", "props": { "text": "{{data.business|}}" } }))?);
    }
    let terms = filled(row, "terms");
    if terms.is_some() {
        let after = document.body.iter().position(|c| c.type_ == "totals").map_or(document.body.len(), |i| i + 1);
        document.body.insert(after, serde_json::from_value(json!({ "type": "prose", "props": { "doc": { "type": "doc", "content": [{ "type": "paragraph", "content": [{ "type": "text", "text": "{{data.terms|}}" }] }] } } }))?);
    }
    let currency = st(row, "currency");
    let order = date_order_of(place_country(db_of(ctx)?, place).await?.as_deref()).filter(|_| language == "en");
    let shown_day = |day: &str| match (order, day.split('-').collect::<Vec<_>>().as_slice()) {
        (Some(DateOrder::Dmy), [y, m, d]) => format!("{d}/{m}/{y}"),
        (Some(DateOrder::Mdy), [y, m, d]) => format!("{}/{}/{y}", m.trim_start_matches('0'), d.trim_start_matches('0')),
        (None, _) => long_day(language, day, None),
        _ => day.to_owned(),
    };
    let m = |amount_micros: i64| json!({ "amountMicros": amount_micros, "currency": currency });
    let amount_of = |key: &str| n(get(out, key), "amountMicros");
    let Listed { subtotal, tax_included } = listed(arr(row, "lines"), amount_of("discountTotal"), n(row, "tax_micros"), n(row, "total_micros"));
    let mut totals = Map::new();
    totals.insert("subtotal".into(), m(subtotal));
    totals.insert("taxes".into(), Value::Array(named_taxes(language, taxes_by_rate(arr(row, "lines"), &currency), tax_included)));
    totals.insert("discount".into(), m(amount_of("discountTotal")));
    totals.insert("total".into(), m(n(row, "total_micros")));
    totals.insert("paid".into(), m(amount_of("amountPaid")));
    totals.insert("refunded".into(), m(amount_of("amountRefunded")));
    totals.insert("amountDue".into(), m(amount_of("amountDue")));
    if let Some(parts) = get(out, "paymentSchedule").as_array() {
        let stored = parts_of(get(row, "payment_schedule"));
        let labelled: Vec<Value> = parts
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let paid = n(get(p, "paid"), "amountMicros");
                let left = n(get(p, "amount"), "amountMicros") - paid;
                let name = part_name(language, &stored, i);
                let label = if paid > 0 && left > 0 {
                    say(if st(p, "status") == "overdue" { "partLeftOverdue" } else { "partLeft" }, &[("part", &name), ("amount", &money_said(language, left, &currency))])
                } else {
                    name
                };
                json!({ "label": label, "dueOn": shown_day(&st(p, "dueOn")), "amount": m(n(get(p, "amount"), "amountMicros")) })
            })
            .collect();
        totals.insert("parts".into(), Value::Array(labelled));
    }
    if !get(out, "tips").is_null() {
        totals.insert("tipsNote".into(), json!(say("invoiceTips", &[])));
    }
    let number = st(row, "number");
    let issued_on = shown_day(&st(out, "issuedOn"));
    let due_on = shown_day(&st(out, "dueOn"));
    let status = say("status", &[("status", &say(&format!("status.{}", st(out, "status")), &[]))]);
    let dates = say("invoiceDates", &[("issued", &issued_on), ("due", &due_on), ("status", &status)]);
    let mut data = Map::new();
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
                        "amount": m(listed_amount(l)),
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
    let fill = InvoiceFill {
        values: vec![("sub_account.name", business_name(db_of(ctx)?, place).await?)],
        texts: vec![("title", title.clone()), ("business", in_a_row(business, language)), ("number", number.clone()), ("dates", dates), ("for", say("invoiceFor", &[("name", &customer)])), ("thanks", say("invoiceThanks", &[])), ("terms", terms.unwrap_or_default())],
    };
    let rendered = render_pdf(
        &deps.platform.seams,
        &document,
        PrintOptions {
            title: format!("{title} {number}"),
            language,
            saved_at: Some(format!("{}T00:00:00.000Z", st(out, "issuedOn"))),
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

fn unsent(mut draft: Value) -> Value {
    draft["note"] = json!("A draft: the Contact has not got it and is not asked to pay until payments.invoices.send sends it.");
    draft
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let contact_id = st(&input, "contactId");
    take_referenced(&ctx, &place, &[Some(contact_id.clone()), s(&input, "companyId"), s(&input, "opportunityId")], &[]).await?;
    visible_contact_or_missing(&ctx, &place, &contact_id, "contact", false).await?;
    if let Some(charge) = input.get("insteadOf") {
        asked_once(&ctx, &place, charge, &contact_id).await?;
    }
    let company_id = company_given(&ctx, &place, &input, &Value::Null).await?;
    if let Some(opportunity_id) = filled(&input, "opportunityId") {
        visible_contact_or_missing(&ctx, &place, &opportunity_id, "opportunity", false).await?;
    }
    let mut lines = arr(&input, "lines").to_vec();
    if lines.is_empty() {
        return Err(invalid("lines", "An invoice needs at least one line.").into());
    }
    if b(&input, "wholePrice") {
        lines.iter_mut().for_each(|line| line["wholePrice"] = json!(true));
    }
    let today = place_today(db, &place, ctx.now()).await?;
    let issued_on = s(&input, "issuedOn").unwrap_or_else(|| today.clone());
    let settings = settings_of(db, &place, false).await?;
    let account = sales_account(db, &place).await?;
    let methods: Vec<Value> = match input.get("methods") {
        Some(given) => given.as_array().cloned().unwrap_or_default(),
        None => arr(get(&settings, "methods"), "invoices").to_vec(),
    };
    check_methods(&deps, account.as_ref(), &methods, "methods").await?;
    let account_id = account.as_ref().map(|a| st(a, "id"));
    let buyer = buyer(&ctx, &place, &company_id, &contact_id).await?;
    let book = tax_book(
        db,
        &place,
        TaxBookOptions { settings: Some(&settings), deps: Some(&deps), payment_account_id: account_id.as_deref(), automatic: input.get("automaticTax").and_then(Value::as_bool) },
    )
    .await?;
    paid_once(db, &place, &lines, "lines", "an invoice").await?;
    let priced = price_lines(db, &place, &lines, &buyer, &book, "lines", input.get("discount").filter(|d| !d.is_null()), None).await?;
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
            "companyId": company_id,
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
    Ok(unsent(invoice_out(&page_links(&deps, &place).await?, &row, &today)))
}

async fn company_given(ctx: &Ctx, place: &Place, input: &Value, row: &Value) -> Result<Value, Error> {
    let kept = get(row, "company_id");
    let given = input.get("companyId").unwrap_or(kept);
    if let Some(company) = given.as_str().filter(|_| given != kept) {
        visible_contact_or_missing(ctx, place, company, "company", false).await?;
    }
    Ok(given.clone())
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let id = st(&input, "id");
    let row = lock_under(&ctx, &place, "invoice", std::slice::from_ref(&id), || invoice_row(db, &place, &id, true), &[s(&input, "contactId"), s(&input, "companyId"), s(&input, "opportunityId")], &[]).await?;
    let row = row.ok_or_else(not_found)?;
    let row_contact = st(&row, "contact_id");
    visible_contact_or_missing(&ctx, &place, &row_contact, "contact", false).await?;
    if st(&row, "state") != "draft" {
        return Err(invalid("id", "This invoice was sent already: change it with payments.invoices.revise instead.").into());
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
    let company_id = company_given(&ctx, &place, &input, &row).await?;
    let row_issued = day(get(&row, "issued_on"));
    let issued_on = s(&input, "issuedOn").unwrap_or_else(|| row_issued.clone());
    let discount = match input.get("discount") {
        None => discount_given(Some(get(&row, "discount"))).unwrap_or(Value::Null),
        Some(given) => given.clone(),
    };
    let row_automatic = get(&row, "automatic_tax").clone();
    let automatic_tax = input.get("automaticTax").cloned().unwrap_or_else(|| row_automatic.clone());
    let again = input.get("lines").is_some() || contact_id != row_contact || input.get("discount").is_some() || automatic_tax != row_automatic || company_id != *get(&row, "company_id");
    let kept_given = if input.get("lines").is_none() && again { Some(inputs_of(arr(&row, "lines"), &st(&row, "currency"))) } else { None };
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
        DraftSale { contact_id: &contact_id, company_id: company_id.as_str(), payment_account_id: payment_account_id.as_deref(), automatic_tax: automatic_tax.as_bool(), discount: Some(&discount).filter(|d| !d.is_null()), sent: false },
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
        "company_id": company_id,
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
        "company_id": get(&row, "company_id"),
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
        return Ok(kept(&ctx, invoice_out(&page_links(&deps, &place).await?, &row, &place_today(db, &place, ctx.now()).await?)));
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
            ("company_id", column("company_id")),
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
    Ok(invoice_out(&page_links(&deps, &place).await?, &after, &place_today(db, &place, ctx.now()).await?))
}

async fn duplicate(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let id = st(&input, "id");
    let row = lock_under(&ctx, &place, "invoice", std::slice::from_ref(&id), || invoice_row(db, &place, &id, true), &[], &[]).await?;
    let Some(row) = row else { return Err(not_found().into()) };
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
    paid_once(db, &place, &lines, "lines", "an invoice").await?;
    let buyer = buyer(&ctx, &place, get(&row, "company_id"), &contact_id).await?;
    let discount = discount_given(Some(get(&row, "discount")));
    let priced = price_lines(db, &place, &lines, &buyer, &book, "lines", discount.as_ref(), None).await?;
    let issued_on = place_today(db, &place, ctx.now()).await?;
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
    Ok(unsent(invoice_out(&page_links(&deps, &place).await?, &made, &issued_on)))
}

async fn pdf(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let row = invoice_row(db_of(&ctx)?, &place, &st(&input, "id"), false).await?.ok_or_else(not_found)?;
    let contact = visible_contact_or_missing(&ctx, &place, &st(&row, "contact_id"), "contact", true).await?;
    let out = invoice_out(&page_links(&deps, &place).await?, &row, &place_today(db_of(&ctx)?, &place, ctx.now()).await?);
    let (bytes, pages) = invoice_pdf(&ctx, &deps, &place, &row, &out, &st(&contact, "name")).await?;
    Ok(json!({ "invoice": out, "pages": pages, "pdfBase64": base64::engine::general_purpose::STANDARD.encode(bytes) }))
}

async fn said(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let row = invoice_row(db_of(&ctx)?, &place, &st(&input, "invoiceId"), false).await?.ok_or_else(not_found)?;
    visible_contact_or_missing(&ctx, &place, &st(&row, "contact_id"), "contact", true).await?;
    let link = if st(&row, "state") == "draft" { Value::Null } else { json!(page_links(&deps, &place).await?.invoice(&st(&row, "pay_token"))) };
    Ok(json!({ "payLink": link }))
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
    let today = place_today(db, &place, ctx.now()).await?;
    let mut found: Vec<Value> = Vec::new();
    for row in locked {
        let Some(row) = row else { return Err(not_found().into()) };
        let row = going_out(&row, &today, b(&input, "keepDates"));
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
            let shown_row = if is_null(row, "sent_at") {
                marked += 1;
                mark_sent(&ctx, &place, row, s(one, "takes").as_deref(), Vec::new()).await?
            } else {
                row.clone()
            };
            out.push(json!({ "invoice": invoice_out(&links, &shown_row, &today), "results": [] }));
        }
        let answer = json!({ "invoices": in_given_order(&given_ids, &out) });
        return Ok(if marked == 0 { kept(&ctx, answer) } else { answer });
    }
    let texts: Vec<(&Value, Option<String>)> = found.iter().map(|one| (get(one, "row"), s(one, "phone"))).collect();
    price_invoice_texts(&ctx, &place, &links, &today, &texts, &channels, None).await?;
    let asked: Vec<&str> = channels.iter().map(String::as_str).collect();
    for one in &found {
        out.push(send_invoice(&ctx, &place, &links, &today, one, &asked, None).await?);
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
    let changed = changed_since_shown(&row, &input, visitor && !is_null(&row, "changed_version"));
    if changed && st(&row, "state") == "sent" && due_of(&row) > 0 {
        return Err(invalid("version", format!("Invoice {} changed since this page was opened. Reload it and check what is due before you pay.", st(&row, "number"))).into());
    }
    let mut paying = input.clone();
    paying["onPage"] = json!(token.is_some() && !saved && payer_on_page(&ctx));
    paying["invoiceSaved"] = json!(true);
    let payment = pay_invoice_row(&ctx, &deps, &place, &row, &paying).await?;
    let after = invoice_row(db, &place, &st(&row, "id"), false).await?.ok_or_else(not_found)?;
    let out = json!({ "invoice": invoice_out(&page_links(&deps, &place).await?, &after, &place_today(db, &place, ctx.now()).await?), "payment": payment_out(&payment) });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

const BRAND_THEME: &str = "brands.theme.get";

const PAGE_KEYS: [&str; 22] =
    ["number", "version", "name", "status", "currency", "lines", "subtotal", "tax", "taxes", "total", "amountPaid", "amountRefunded", "amountDue", "issuedOn", "dueOn", "discountTotal", "tips", "paymentSchedule", "nextDueOn", "terms", "allowPartial", "attachments"];

fn page_invoice() -> Schema {
    let whole = invoice();
    let picked: Vec<(&str, Schema)> = PAGE_KEYS.iter().map(|k| (*k, whole.field(k).cloned().unwrap_or_else(z::never))).collect();
    z::object(picked).extend([("billedTo", z::string().nullable()), ("dueNow", money_schema()), ("leastPart", money_schema().nullable().describe("The least the payer may pay now, where part payments are allowed."))])
}

fn least_part(row: &Value, settings: &Value) -> Result<i64, Error> {
    Ok(partial_minimum_bps(settings).map_or(Ok(0), |bps| share(n(row, "total_micros"), bps, 10_000, &st(row, "currency")))?)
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
    let out = invoice_out(&page_links(&deps, &place).await?, &row, &place_today(db, &place, ctx.now()).await?);
    let customer = contact_info(db, &place, s(&row, "contact_id").as_deref()).await?.map(|c| c.name).unwrap_or_default();
    let (bytes, pages) = invoice_pdf(&ctx, &deps, &place, &row, &out, &customer).await?;
    Ok(json!({ "pages": pages, "pdfBase64": base64::engine::general_purpose::STANDARD.encode(bytes) }))
}

async fn invoice_page(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let row = page_row(db, &place, &st(&input, "token")).await?;
    let today = place_today(db, &place, ctx.now()).await?;
    let out = invoice_out(&page_links(&deps, &place).await?, &row, &today);
    let methods = strings_of(get(&row, "methods"));
    let amount_due = n(get(&out, "amountDue"), "amountMicros");
    let account = match s(&row, "payment_account_id") {
        Some(account_id) if amount_due > 0 && methods.iter().any(|m| m == "card") => account_of(db, &ctx.tenant, &account_id, false).await?,
        _ => None,
    };
    let card = match account.as_ref().filter(|a| can_take_payments(a)) {
        Some(account) => {
            let customer = st(&row, "contact_id");
            let idempotency_key = format!("invoice-page:{}:{customer}", st(&row, "id"));
            let request = CardSetupRequest { provider_account_id: st(account, "provider_account_id"), customer, idempotency_key };
            Some((provider_of(&deps, &st(account, "provider")).await?, request))
        }
        None => None,
    };
    let (fields, _) = ask_for_page(&ctx, card, None).await?;
    let (fields_url, card_provider) = fields.unzip();
    let currency = st(&row, "currency");
    let schedule = get(&row, "payment_schedule");
    let due_now = if st(&row, "state") == "void" {
        0
    } else if schedule.is_null() {
        due_of(&row)
    } else {
        part_amounts(&parts_of(schedule), covered_of(&row), &today).0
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
    let person = contact_info(db, &place, s(&row, "contact_id").as_deref()).await?.map(|c| c.name).unwrap_or_default();
    shown_invoice.insert("billedTo".into(), json!(Some(billed_to(db, &place, &row, person).await?.join("\n")).filter(|lines| !lines.is_empty())));
    let settings = settings_of(db, &place, false).await?;
    shown_invoice.insert("dueNow".into(), json!({ "amountMicros": due_now, "currency": currency }));
    let least = least_part(&row, &settings)?;
    let parted = b(&row, "allow_partial") && due_now > 0 && least < amount_due;
    shown_invoice.insert("leastPart".into(), if parted { json!({ "amountMicros": least, "currency": currency }) } else { Value::Null });
    Ok(json!({
        "business": business_name(db, &place).await?,
        "businessLogoUrl": business_logo(&ctx, db, &place).await?,
        "theme": page_theme(&ctx, db, &place).await?,
        "title": invoice_title(&settings),
        "businessDetails": business_details(&settings),
        "invoice": shown_invoice,
        "fieldsUrl": fields_url,
        "provider": card_provider,
        "manualMethods": manual_methods,
        "receipt": sends_receipts(&settings),
        "processingFee": processing_fee,
    }))
}

async fn invoice_page_file(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let row = page_row(db_of(&ctx)?, &place, &st(&input, "token")).await?;
    let file_id = st(&input, "fileId");
    if !arr(&row, "attachments").iter().any(|a| st(a, "fileId") == file_id) {
        return Err(not_found().into());
    }
    let links = require_file_links(&deps(&ctx)?.platform.seams)?;
    Ok(serde_json::to_value(links.issue(&FilePlace { account_id: place.account_id.clone(), sub_account_id: place.sub_account_id.clone() }, &file_id))?)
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
    if crate::tools::estimates::awaits_update(db, &place, &row).await? {
        return Err(invalid("id", format!("The customer accepted something else than invoice {number} asks for, and was told an updated one follows. Change the invoice, or send it again.")).into());
    }
    let links = page_links(&deps, &place).await?;
    let today = place_today(db, &place, ctx.now()).await?;
    let channels = if get(&input, "channels").is_null() { reminded_by(&row) } else { strings_of(get(&input, "channels")) };
    price_invoice_texts(&ctx, &place, &links, &today, &[(&row, s(&contact, "phone"))], &channels, Some("now")).await?;
    let asked: Vec<&str> = channels.iter().map(String::as_str).collect();
    let sent = send_invoice(&ctx, &place, &links, &today, &contact_to_send(&row, &contact, None), &asked, Some("now")).await?;
    if !arr(&sent, "results").iter().any(|r| b(r, "sent")) {
        return Err(invalid("channels", format!("Nothing was sent: {}", reasons_of(arr(&sent, "results")))).into());
    }
    Ok(sent)
}

async fn attachable(ctx: &Ctx, place: &Place, id: &str) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let row = lock_under(ctx, place, "invoice", &[id.to_owned()], || invoice_row(db, place, id, true), &[], &[]).await?;
    let Some(row) = row else { return Err(not_found().into()) };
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
    Ok(invoice_out(&page_links(deps, place).await?, &after, &place_today(db_of(ctx)?, place, ctx.now()).await?))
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
    let mut row = row.ok_or_else(not_found)?;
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
    let too_much = |due: i64| Err(invalid("amount", format!("That is more than is due: {}.", format(due, &currency))).into());
    let due = due_of(&row) + n(&row, "processing_micros");
    if due == 0 {
        return Err(invalid("id", "This invoice is paid already.").into());
    }
    if amount_micros > due {
        return too_much(due);
    }
    let zone = place_zone(db, &place).await?;
    let today = date_of(ctx.now(), &zone).into_string();
    let paid_on = s(&input, "paidOn");
    if let Some(paid_on) = paid_on.as_deref().filter(|p| *p > today.as_str()) {
        return Err(invalid("paidOn", format!("A payment recorded by hand was paid already: {paid_on} is after today ({today}).")).into());
    }
    let row_id = st(&row, "id");
    if amount_micros > due_of(&row) {
        let open = sql_rows(
            db,
            "SELECT id FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND invoice_id = $3 AND status = 'processing' AND deleted_at IS NULL ORDER BY id",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str()],
        )
        .await?;
        for payment in &open {
            if amount_micros > due_of(&row) {
                call_off_open(&ctx, &deps, &place, &st(payment, "id"), false).await?;
                row = invoice_row(db, &place, &row_id, true).await?.ok_or_else(not_found)?;
            }
        }
        if amount_micros > due_of(&row) {
            return too_much(due_of(&row));
        }
    }
    let payment = record(
        &ctx,
        &place,
        RecordInput {
            paid_at: paid_on.filter(|p| *p != today).map(|p| instant_at(&p, "12:00", &zone)),
            provider_payment_id: None,
            payment_account_id: None,
            amount_micros,
            currency: currency.clone(),
            method: st(&input, "method"),
            method_name: named_method(db, &place, &input).await?,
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
            "UPDATE payments.invoices SET state = 'sent', billed_company = $4::jsonb, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str(), kept_company(billed_company(db, &place, &row).await?)],
        )
        .await?;
        log_place(&ctx, "invoice", &place, &row_id, before.as_ref()).await?;
    }
    apply_to_invoice(&ctx, &place, &row_id, InvoiceChange { paid: amount_micros, ..InvoiceChange::default() }).await?;
    let payment_id = st(&payment, "id");
    receipt(&ctx, db, &place, ReceiptAbout { kind: "payment", id: &payment_id }, Some(&contact_id), Paid::Invoice(&number), amount_micros, &currency, None, None).await?;
    let after = invoice_row(db, &place, &row_id, false).await?.ok_or_else(not_found)?;
    Ok(json!({ "invoice": invoice_out(&page_links(&deps, &place).await?, &after, &today), "payment": payment_out(&payment) }))
}

async fn open_invoice(ctx: &Ctx, place: &Place, input: &Value) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let id = st(input, "id");
    let held = || async {
        let theirs = "SELECT 1 FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND invoice_id = $3 ORDER BY id FOR UPDATE";
        db.query(theirs, params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str()]).await?;
        invoice_row(db, place, &id, true).await
    };
    let row = lock_under(ctx, place, "invoice", std::slice::from_ref(&id), held, &[], &[]).await?.ok_or_else(not_found)?;
    visible_contact_or_missing(ctx, place, &st(&row, "contact_id"), "contact", false).await?;
    let number = st(&row, "number");
    let state = st(&row, "state");
    let refused = |path: &str, why: String| Err(invalid(path, why).into());
    if state == "draft" {
        return refused("id", format!("Invoice {number} is a draft: change it with payments.invoices.update."));
    }
    if state == "void" {
        return refused("id", format!("Invoice {number} is void."));
    }
    if opt_i64(input, "version").is_some_and(|seen| seen != n(&row, "version")) {
        return refused("version", format!("Invoice {number} changed since you opened it, by a payment or someone else. Look at it again first."));
    }
    if !is_null(&row, "subscription_id") {
        return refused("id", format!("Invoice {number} is charged by its subscription, so change the subscription instead."));
    }
    if n(&row, "processing_micros") > 0 {
        return refused("id", format!("A payment of invoice {number} is on its way. Wait until it arrives or fails."));
    }
    if due_of(&row) == 0 {
        return refused("id", format!("Nothing is left to pay on invoice {number}. Make a new invoice for anything more."));
    }
    Ok(row)
}

async fn save_open(ctx: &Ctx, deps: &Deps, place: &Place, row: &Value, mut columns: Vec<(&str, Param)>) -> Result<(Value, Value), Error> {
    let db = db_of(ctx)?;
    let id = st(row, "id");
    columns.push(("changed_at", Param::from(iso_ms(ctx.now()))));
    columns.push(("changed_version", Param::from(n(row, "version") + 1)));
    if crate::tools::estimates::awaits_update(db, place, row).await? {
        columns.push(("days_from", Param::from(place_today(db, place, ctx.now()).await?.as_str())));
    }
    change_draft(ctx, "invoice", place, &id, columns).await?;
    count_invoice(ctx, place, &id).await?;
    let after = invoice_row(db, place, &id, false).await?.ok_or_else(not_found)?;
    if !is_null(&after, "sent_at") {
        plan_again(ctx, place, &after).await?;
    }
    let out = invoice_out(&page_links(deps, place).await?, &after, &place_today(db, place, ctx.now()).await?);
    Ok((after, out))
}

async fn revise(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let row = open_invoice(&ctx, &place, &input).await?;
    let today = place_today(db, &place, ctx.now()).await?;
    let currency = st(&row, "currency");
    let paid = covered_of(&row);
    let discount = input.get("discount").cloned().unwrap_or_else(|| discount_given(Some(get(&row, "discount"))).unwrap_or(Value::Null));
    let (items, fees): (Vec<Value>, Vec<Value>) = arr(&row, "lines").iter().cloned().partition(|l| st(l, "kind") == "item");
    let given = match input.get("lines") {
        Some(_) => Some(arr(&input, "lines").iter().filter(|l| !fees.iter().any(|f| s(f, "id") == s(l, "id"))).cloned().collect()),
        None if input.get("discount").is_some() => Some(inputs_of(&items, &currency)),
        None => None,
    };
    let priced = draft_lines(
        &ctx,
        &deps,
        &place,
        DraftSale { contact_id: &st(&row, "contact_id"), company_id: get(&row, "company_id").as_str(), payment_account_id: s(&row, "payment_account_id").as_deref(), automatic_tax: get(&row, "automatic_tax").as_bool(), discount: Some(&discount).filter(|d| !d.is_null()), sent: true },
        given.as_deref(),
        "An invoice",
        &items,
        Some(&currency),
    )
    .await?;
    if priced.as_ref().is_some_and(|p| p.currency != currency) {
        return Err(invalid("lines", format!("This invoice was sent in {currency}, so its lines stay in {currency}.")).into());
    }
    let fees_micros: i64 = fees.iter().map(|l| n(l, "totalMicros")).sum();
    let (mut lines, subtotal, tax, total) = match &priced {
        None => (get(&row, "lines").clone(), n(&row, "subtotal_micros"), n(&row, "tax_micros"), n(&row, "total_micros")),
        Some(p) => (json!([p.lines.as_slice(), fees.as_slice()].concat()), p.subtotal + fees_micros, p.tax, p.total + fees_micros),
    };
    let too_low = || invalid("lines", format!("{} of this invoice is paid, so it can't come to less. To give some back, refund it.", format(paid, &currency)));
    if total < paid {
        return Err(too_low().into());
    }
    let was_due = day(get(&row, "due_on"));
    let had = parts_of(get(&row, "payment_schedule"));
    let moved_to = s(&input, "dueOn");
    let mut parts = parts_spread(&had, paid, total - n(&row, "total_micros")).ok_or_else(too_low)?;
    if let (Some(to), Some(last)) = (&moved_to, parts.last_mut()) {
        last.due_on = to.clone();
    }
    let open: HashSet<String> = part_states(&had, paid).into_iter().filter(|p| p.covered_micros < p.owed_micros).map(|p| p.part.id).collect();
    for (i, to) in arr(&input, "parts").iter().enumerate() {
        let path = format!("parts.{i}");
        let part = parts.iter_mut().find(|p| p.id == st(to, "id")).ok_or_else(|| invalid(path.clone(), "That part isn't in this invoice's payment schedule."))?;
        if !open.contains(&part.id) && part.due_on != st(to, "dueOn") {
            return Err(invalid(path, "This part is paid, so it stays as it is.").into());
        }
        part.due_on = st(to, "dueOn");
    }
    let payment_schedule = if parts.is_empty() { Value::Null } else { parts_json(&parts) };
    let due_on = due_date(&payment_schedule, moved_to.as_deref(), moved_to.clone().unwrap_or_else(|| was_due.clone()))?;
    let dates_before: Vec<&str> = if had.is_empty() { vec![was_due.as_str()] } else { had.iter().map(|p| p.due_on.as_str()).collect() };
    let dates: Vec<&str> = if parts.is_empty() { vec![due_on.as_str()] } else { parts.iter().map(|p| p.due_on.as_str()).collect() };
    let path = if input.get("parts").is_some() { "parts" } else { "dueOn" };
    if let Some(past) = dates.iter().find(|d| **d < today.as_str() && !dates_before.contains(d)) {
        return Err(invalid(path, format!("{past} is past: give a day from today on.")).into());
    }
    if dates.windows(2).any(|d| d[1] <= d[0]) {
        return Err(invalid(path, "Each part is due after the one before it.").into());
    }
    let discount = discount_stored(Some(&discount)).unwrap_or(Value::Null);
    let terms = input.get("terms").unwrap_or_else(|| get(&row, "terms")).clone();
    let next = json!([lines, total, discount, payment_schedule, due_on, terms]);
    let was = json!([get(&row, "lines"), n(&row, "total_micros"), get(&row, "discount"), get(&row, "payment_schedule"), was_due, get(&row, "terms")]);
    if same_value(&next, &was) {
        return Ok(kept(&ctx, invoice_out(&page_links(&deps, &place).await?, &row, &today)));
    }
    let settled = paid >= total;
    if settled && let Some(sold) = sold_from_stock(&ctx, &place, Some(&lines)).await? {
        lines = serde_json::from_str(&sold)?;
    }
    let columns = vec![
        ("lines", Param::from(stringify(&lines))),
        ("subtotal_micros", Param::from(subtotal)),
        ("tax_micros", Param::from(tax)),
        ("total_micros", Param::from(total)),
        ("discount", json_or_null(&discount)),
        ("payment_schedule", json_or_null(&payment_schedule)),
        ("due_on", Param::from(due_on)),
        ("terms", Param::from(terms)),
    ];
    let (after, out) = save_open(&ctx, &deps, &place, &row, columns).await?;
    let id = st(&row, "id");
    let after = crate::util::object(after);
    if settled {
        paid_in_full(&ctx, &place, &id, &after, None).await?;
    } else {
        let resolved = crate::tools::estimates::accepted_keys(db, &place, &Value::Object(after.clone())).await?;
        let extra = if resolved.is_empty() { Map::new() } else { crate::util::object(json!({ "attentionResolved": resolved })) };
        invoice_event(&ctx, &place, "payments.invoice.revised", &id, &after, extra).await?;
    }
    Ok(out)
}

async fn close(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let row = open_invoice(&ctx, &place, &input).await?;
    let paid = covered_of(&row);
    if paid == 0 {
        return Err(invalid("id", format!("Nothing is paid on invoice {}: void it with payments.invoices.void instead.", st(&row, "number"))).into());
    }
    let left = due_of(&row);
    let (tax, total) = (n(&row, "tax_micros"), n(&row, "total_micros"));
    let tax_off = share(left, tax, total, &st(&row, "currency"))?;
    let mut lines = arr(&row, "lines").to_vec();
    let discounted: i64 = lines.iter().filter(|l| counts(l)).map(|l| n(l, "discountMicros")).sum();
    let shown_off = if listed(&lines, discounted, tax, total).tax_included { left } else { left - tax_off };
    lines.push(json!({
        "id": madops_base::ids::new_id(),
        "kind": "item",
        "closed": true,
        "productId": null,
        "priceId": null,
        "variantId": null,
        "description": words(place_language(db_of(&ctx)?, &place).await?, "server.line.noLongerDue", &[]),
        "quantity": 1,
        "unitMicros": -shown_off,
        "discountMicros": null,
        "taxRateBps": 0,
        "taxMicros": -tax_off,
        "totalMicros": -left,
        "optional": false,
    }));
    let parts = parts_closed(&parts_of(get(&row, "payment_schedule")), paid);
    let lines = Value::Array(lines);
    let sold = sold_from_stock(&ctx, &place, Some(&lines)).await?.unwrap_or_else(|| stringify(&lines));
    let columns = vec![
        ("lines", Param::from(sold)),
        ("subtotal_micros", Param::from(n(&row, "subtotal_micros") - (left - tax_off))),
        ("tax_micros", Param::from(tax - tax_off)),
        ("total_micros", Param::from(paid)),
        ("payment_schedule", if parts.len() > 1 { Param::from(stringify(&parts_json(&parts))) } else { Param::Null }),
    ];
    let (after, out) = save_open(&ctx, &deps, &place, &row, columns).await?;
    let id = st(&row, "id");
    let extra = crate::util::object(json!({ "amountClosed": left, "attentionResolved": invoice_unpaid_key(&id) }));
    invoice_event(&ctx, &place, INVOICE_CLOSED, &id, &crate::util::object(after), extra).await?;
    Ok(out)
}

async fn void(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let id = st(&input, "id");
    let row = lock_under(&ctx, &place, "invoice", std::slice::from_ref(&id), || invoice_row(db, &place, &id, true), &[], &[]).await?;
    let row = row.ok_or_else(not_found)?;
    let closing = crate::util::b(&input, "closing") && ctx.tenant.principal.kind == PrincipalKind::System && n(&row, "paid_micros") < n(&row, "total_micros");
    visible_contact_or_missing(&ctx, &place, &st(&row, "contact_id"), "contact", closing).await?;
    let today = place_today(db, &place, ctx.now()).await?;
    if st(&row, "state") == "void" {
        return Ok(kept(&ctx, invoice_out(&page_links(&deps, &place).await?, &row, &today)));
    }
    if !closing && (n(&row, "paid_micros") > 0 || n(&row, "processing_micros") > 0) {
        return Err(invalid(
            "id",
            format!(
                "Invoice {} is {}, so it cannot be voided: refund the payment instead with payments.refunds.create, or close what is left to pay with payments.invoices.close.",
                st(&row, "number"),
                if invoice_status(&row, &today) == "paid" { "paid" } else { "partly paid" }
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
    invoice_event(&ctx, &place, "payments.invoice.voided", &row_id, &voided.value, crate::util::object(json!({ "attentionResolved": [invoice_unpaid_key(&row_id), invoice_unsent_key(&row_id), invoice_not_accepted_key(&row_id)] }))).await?;
    let after = invoice_row(db, &place, &row_id, false).await?.ok_or_else(not_found)?;
    Ok(invoice_out(&page_links(&deps, &place).await?, &after, &today))
}

async fn tax_preview(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let contact_id = st(&input, "contactId");
    visible_contact_or_missing(&ctx, &place, &contact_id, "contact", false).await?;
    let schedule = match s(&input, "scheduleId") {
        Some(id) => Some(schedule_row(&ctx, &place, &id, false).await?),
        None => None,
    };
    let before = schedule.as_ref().filter(|row| !b(row, "current_tax_rule"));
    let company_id = match input.get("companyId") {
        Some(_) => company_given(&ctx, &place, &input, before.unwrap_or(&Value::Null)).await?,
        None => Value::Null,
    };
    let given_lines = arr(&input, "lines");
    let sold = match &schedule {
        Some(row) => sold_lines(db, &place, given_lines, arr(row, "lines")).await?,
        None => given_lines.to_vec(),
    };
    let lines = sold.as_slice();
    let discount = input.get("discount");
    let book = tax_book(db, &place, TaxBookOptions { deps: Some(&deps), automatic: input.get("automaticTax").and_then(Value::as_bool), ..TaxBookOptions::default() }).await?;
    let given = billed_place(db, &place, company_id.as_str(), Some(&contact_id)).await?;
    let buyer = or_the_shop(db, &place, given.clone()).await?;
    let priced = price_lines(db, &place, lines, &buyer, &book, "lines", discount, None).await?;
    let filled_in = given.country.is_some() && given.region != buyer.region;
    let decides = if book.automatic.is_some() {
        !buyer.own_postcode && priced.tax > 0
    } else {
        filled_in && price_lines(db, &place, lines, &given, &book, "lines", discount, None).await?.tax != priced.tax
    };
    let mut old = None;
    let mut unchanged = false;
    if let Some(row) = before {
        let was = contact_buyer_as_given(db, &place, &st(row, "contact_id")).await?;
        if price_lines(db, &place, lines, &was, &book, "lines", discount, None).await?.tax != priced.tax
            && let Ok(saved) = sold_lines(db, &place, arr(row, "lines"), arr(row, "lines")).await
        {
            old = price_lines(db, &place, &saved, &was, &book, "lines", None, None).await.ok();
            unchanged = company_id == *get(row, "company_id") && same_agreed(db, &place, given_lines, arr(row, "lines"), &priced.currency).await?;
        }
    }
    let (priced, old) = match old {
        Some(old) if unchanged => (old, None),
        old => (priced, old),
    };
    Ok(json!({
        "tax": money(priced.tax, &priced.currency),
        "taxes": taxes_by_rate(&priced.lines, &priced.currency),
        "total": money(priced.total, &priced.currency),
        "shopRegion": buyer.region.filter(|_| filled_in && decides),
        "before": old.map(|old| json!({ "tax": money(old.tax, &old.currency), "total": money(old.total, &old.currency) })),
    }))
}

async fn same_agreed(db: &Db, place: &Place, given: &[Value], saved: &[Value], currency: &str) -> Result<bool, Error> {
    Ok(with_line_currency(&agreed(db, place, given).await?, currency) == with_line_currency(&agreed(db, place, saved).await?, currency))
}

pub async fn insert_schedule(ctx: &Ctx, place: &Place, of: &Value, lines: &[Value]) -> Result<Value, Error> {
    let id = madops_base::ids::new_id();
    db_of(ctx)?
        .query(
            "INSERT INTO payments.schedules (sub_account_id, account_id, id, contact_id, interval, every, starts_on, time_zone, count, ends_on, lines, channels, payment_method_id, name, due_days, company_id, issued_invoice_ids, current_tax_rule, created_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17::uuid[], true, clock_timestamp())",
            &[
                Param::from(place.sub_account_id.as_str()),
                Param::from(place.account_id.as_str()),
                Param::from(id.as_str()),
                Param::from(get(of, "contactId")),
                Param::from(get(of, "interval")),
                Param::from(n(of, "every")),
                Param::from(get(of, "startsOn")),
                Param::from(get(of, "timeZone")),
                Param::from(opt_i64(of, "count")),
                Param::from(s(of, "endsOn")),
                Param::from(stringify(&json!(lines))),
                Param::from(each_once(&strings_of(get(of, "channels")))),
                Param::from(get(of, "paymentMethodId")),
                Param::from(get(of, "name")),
                Param::from(opt_i64(of, "dueDays")),
                Param::from(get(of, "companyId")),
                Param::from(strings_of(get(of, "issued"))),
            ],
        )
        .await?;
    log_place(ctx, "invoice-schedule", place, &id, None).await?;
    let made = schedule_row(ctx, place, &id, false).await?;
    keep_issue(ctx, &made).await?;
    Ok(made)
}

async fn schedule_create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let contact_id = st(&input, "contactId");
    take_referenced(&ctx, &place, &[Some(contact_id.clone()), s(&input, "companyId")], &[]).await?;
    visible_contact_or_missing(&ctx, &place, &contact_id, "contact", false).await?;
    let company_id = company_given(&ctx, &place, &input, &Value::Null).await?;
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
    let buyer = buyer(&ctx, &place, &company_id, &contact_id).await?;
    let book = tax_book(db, &place, TaxBookOptions { deps: Some(&deps), ..TaxBookOptions::default() }).await?;
    let priced = price_lines(db, &place, lines, &buyer, &book, "lines", None, None).await?;
    let card = filled(&input, "paymentMethodId");
    if let Some(card) = &card {
        agreed_card(&ctx, &place, &contact_id, card).await?;
    }
    let lines = with_line_currency(&agreed(db, &place, lines).await?, &priced.currency);
    let mut of = input.clone();
    of["companyId"] = json!(company_id);
    let made = insert_schedule(&ctx, &place, &of, &lines).await?;
    Ok(schedule_out(&made))
}

async fn schedule_update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let id = st(&input, "id");
    let row = lock_under(&ctx, &place, "invoice-schedule", std::slice::from_ref(&id), || schedule_row(&ctx, &place, &id, true), &[s(&input, "companyId")], &[]).await?;
    let contact_id = st(&row, "contact_id");
    let only = |fields: &[&str]| input.as_object().is_some_and(|given| given.keys().all(|k| k == "id" || fields.contains(&k.as_str())));
    visible_contact_or_missing(&ctx, &place, &contact_id, "contact", only(&["endsOn", "count"])).await?;
    let company_id = company_given(&ctx, &place, &input, &row).await?;
    let (lines, same) = match input.get("lines").and_then(Value::as_array) {
        Some(lines) => {
            let buyer = buyer(&ctx, &place, &company_id, &contact_id).await?;
            let book = tax_book(db, &place, TaxBookOptions { deps: Some(&deps), ..TaxBookOptions::default() }).await?;
            let currency = price_lines(db, &place, &sold_lines(db, &place, lines, arr(&row, "lines")).await?, &buyer, &book, "lines", None, None).await?.currency;
            (Value::Array(with_line_currency(&agreed(db, &place, lines).await?, &currency)), same_agreed(db, &place, lines, arr(&row, "lines"), &currency).await?)
        }
        None => (get(&row, "lines").clone(), true),
    };
    if let Some(card) = filled(&input, "paymentMethodId") {
        agreed_card(&ctx, &place, &contact_id, &card).await?;
    }
    let current_tax_rule = b(&row, "current_tax_rule") || company_id != *get(&row, "company_id") || !same;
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
    let mut count = match input.get("count") {
        None => opt_i64(&row, "count"),
        Some(_) => opt_i64(&input, "count"),
    };
    let row_ends = ends_on_of(&row);
    let mut ends_on = match input.get("endsOn") {
        None => row_ends.clone(),
        Some(_) => s(&input, "endsOn"),
    };
    let card = match input.get("paymentMethodId") {
        None => s(&row, "payment_method_id"),
        Some(_) => s(&input, "paymentMethodId"),
    };
    let due_days = if input.get("dueDays").is_some() { opt_i64(&input, "dueDays") } else { opt_i64(&row, "due_days") };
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
    if let Some(end) = ends_on.clone().filter(|e| only(&["endsOn"]) && e.as_str() <= &*date_of(ctx.now(), &st(&row, "time_zone"))) {
        let mut ended = row.clone();
        ended["ends_on"] = json!(end);
        if end < starts_on || next_issue(&ended).is_some() {
            count = Some(arr(&row, "issued_invoice_ids").len() as i64);
            ends_on = ends_on.filter(|e| *e >= starts_on).or_else(|| row_ends.clone());
        }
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
        && due_days == opt_i64(&row, "due_days")
        && company_id == *get(&row, "company_id")
        && current_tax_rule == b(&row, "current_tax_rule")
    {
        return Ok(kept(&ctx, schedule_out(&row)));
    }
    let row_id = st(&row, "id");
    let before = snap_place(db, "invoice-schedule", &place, &row_id).await?;
    db.query(
        "UPDATE payments.schedules SET lines = $4, count = $5, ends_on = $6, payment_method_id = $7, name = $8, channels = $9, interval = $10, every = $11, starts_on = $12, due_days = $13, company_id = $14, current_tax_rule = $15, version = version + 1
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
            Param::from(due_days),
            Param::from(&company_id),
            Param::from(current_tax_rule),
        ],
    )
    .await?;
    log_place(&ctx, "invoice-schedule", &place, &row_id, before.as_ref()).await?;
    let mut changed = schedule_row(&ctx, &place, &row_id, false).await?;
    if next_issue(&row).is_none() && !replanned {
        let today = date_of(ctx.now(), &st(&row, "time_zone")).into_string();
        go_on_after(&ctx, &place, changed, &today).await?;
        changed = schedule_row(&ctx, &place, &row_id, false).await?;
    } else {
        keep_issue(&ctx, &changed).await?;
    }
    Ok(schedule_out(&changed))
}

async fn run_dunning(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let data = get(&input, "data");
    let fees = data.get(REMIND_ONLY).is_none();
    let id = data.get(if fees { "invoiceId" } else { REMIND_ONLY }).and_then(Value::as_str).map(str::to_owned);
    let (is_due, row) = due_under(&ctx, &place, &st(&input, "eventId"), "invoice", id.as_deref(), |iid: String| {
        let place = place.clone();
        async move { invoice_row(db, &place, &iid, true).await }
    })
    .await?;
    let Some(row) = row.filter(|_| is_due) else { return Ok(kept(&ctx, json!({ "reminded": false, "feeAdded": false }))) };
    let row_id = st(&row, "id");
    let settings = settings_of(db, &place, false).await?;
    let now = ctx.now();
    let zone = place_zone(db, &place).await?;
    let hours = reminder_hours(&ctx, &place, &zone, &row).await?;
    let mut plans = dunning_of(&row, &settings, now, &zone, &hours, fees)?;
    let waits = hold_dunning(db, &place, &row, &mut plans).await?;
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
            "description": words(place_language(db, &place).await?, "server.line.lateFee", &[]),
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
    let goes = plans.iter().any(|p| p.reminders.iter().any(|d| remind_at(&p.from, *d, &hours, now) <= now));
    let due: Vec<(&DunUnit, Vec<i64>)> = plans
        .iter()
        .filter(|_| goes)
        .map(|p| (&p.unit, p.reminders.iter().copied().filter(|d| day_from(&p.from, *d, &hours.zone) <= now).collect::<Vec<_>>()))
        .filter(|(_, days)| !days.is_empty())
        .collect();
    if let Some((first_unit, first_days)) = due.iter().find(|(unit, _)| unit.remaining > 0) {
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
        let channels = reminded_by(&current);
        let today = date_of(now, &zone);
        let asked: Vec<&str> = channels.iter().map(String::as_str).collect();
        let sent = send_invoice(&ctx, &place, &links, &today, &to, &asked, Some(&reminder)).await?;
        reminded = arr(&sent, "results").iter().any(|r| b(r, "sent"));
    }
    let mut skipped = Vec::new();
    for (unit, days) in &due {
        let result = match &unit.part_id {
            None => db.query("SELECT payments.invoice_reminded($1, $2::int[]) AS marked", &[Param::from(row_id.as_str()), Param::from(json!(days))]).await?,
            Some(part_id) => {
                db.query("SELECT payments.invoice_part_reminded($1, $2, $3::int[]) AS marked", &[Param::from(row_id.as_str()), Param::from(part_id.as_str()), Param::from(json!(days))]).await?
            }
        };
        if !reminded && unit.remaining > 0 {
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
    let after = invoice_row(db, &place, &row_id, false).await?;
    let to_tell: Vec<String> = data.get("overdue").and_then(Value::as_array).map(|keys| keys.iter().filter_map(|k| k.as_str().map(str::to_owned)).collect()).unwrap_or_default();
    let overdue: Vec<&DunPlan> = match &after {
        None => Vec::new(),
        Some(_) => plans.iter().filter(|p| !waits && p.unit.remaining > 0 && to_tell.contains(&overdue_key(&p.unit)) && overdue_at(&p.from, &zone) <= now).collect(),
    };
    if let Some(after) = &after {
        let country = place_country(db, &place).await?;
        let owed_now: Vec<(Option<String>, i64)> = units_of(after).into_iter().map(|u| (u.part_id, u.remaining)).collect();
        let value = after.as_object().cloned().unwrap_or_default();
        for p in &overdue {
            let owed = owed_now.iter().find(|(part, _)| *part == p.unit.part_id).map_or(p.unit.remaining, |(_, r)| *r);
            let mut extra = Map::new();
            extra.insert("partId".into(), json!(p.unit.part_id));
            extra.insert("dueOn".into(), json!(p.unit.due_on));
            extra.insert("amountOverdue".into(), json!(owed));
            let part = p.unit.part_id.as_ref().and_then(|id| arr(after, "payment_schedule").iter().position(|part| s(part, "id").as_ref() == Some(id)));
            let named = part.map(|at| part_name("en", &parts_of(after.get("payment_schedule").unwrap_or(&Value::Null)), at));
            extra.insert("partOverdue".into(), json!(named));
            let what = named.map_or("Invoice".to_owned(), |name| format!("{name} of invoice"));
            let title = format!("{{about}} has not paid {}", format(owed, &st(after, "currency")));
            let body = format!("{what} {} was due on {}.", st(after, "number"), long_day("en", &p.unit.due_on, country.as_deref()));
            extra.insert("notify".into(), unpaid_notice(db, &place, &st(after, "contact_id"), &["invoice", &row_id, "payments.invoices.send"], title, body).await?);
            invoice_event(&ctx, &place, "payments.invoice.overdue", &row_id, &value, extra).await?;
        }
        keep_dunning(&ctx, &place, &zone, after, false, fees).await?;
    }
    let out = json!({ "reminded": reminded, "feeAdded": fee_added });
    Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) })
}

async fn charge_issued(ctx: &Ctx, deps: &Deps, place: &Place, invoice_id: &str, card_id: &str, name: &str, unsent: Option<&str>) -> Result<(), Error> {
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
                asked.saved_card = Some(card.clone());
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
                if let Some(why) = unsent {
                    issue_unsent(ctx, place, &row_id).await?;
                    tell_unsent(ctx, "recurring invoice", &row, name, why, &["email"], Some(succeeded));
                }
                apply_to_invoice(ctx, place, &row_id, if succeeded { InvoiceChange { paid: amount, ..InvoiceChange::default() } } else { InvoiceChange { processing: amount, ..InvoiceChange::default() } })
                    .await?;
                if succeeded {
                    let payment_id = st(&payment, "id");
                    receipt(ctx, db, place, ReceiptAbout { kind: "payment", id: &payment_id }, Some(&contact_id), Paid::Invoice(&number), amount, &currency, None, None).await?;
                }
                Ok::<(), Error>(())
            }
            .await;
            match attempt {
                Ok(()) => return Ok(()),
                Err(error) => match refusal_of(&error) {
                    Some(reason) => reason,
                    None => return Err(error),
                },
            }
        }
        (Some(_), _) => "The saved card is not on the Payment account this invoice is paid on.".to_owned(),
    };
    let mut data = invoice_unpaid(db, place, &row, due_of(&row), &reason).await?;
    data["attention"] = json!({
        "key": invoice_unpaid_key(&row_id),
        "kind": "payment-failed",
        "title": format!("Automatic payment of invoice {number} failed"),
        "detail": match unsent {
            None => format!("{reason} The Contact got the invoice with its payment link."),
            Some(why) => format!("{reason} Nor was the invoice sent: {why}"),
        },
        "about": { "kind": "invoice", "id": row_id },
        "fix": { "label": "Charge a saved card", "tool": "payments.invoices.pay", "input": { "id": row_id }, "url": null },
        "deadline": null,
        "right": { "module": "payments", "action": "create" },
    });
    record_event(ctx, INVOICE_PAYMENT_FAILED, None, "invoice", &row_id, data);
    Ok(())
}

async fn issue_unsent(ctx: &Ctx, place: &Place, id: &str) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let before = snap_place(db, "invoice", place, id).await?;
    db.query(
        "UPDATE payments.invoices SET state = 'sent', version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND state = 'draft'",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id],
    )
    .await?;
    log_place(ctx, "invoice", place, id, before.as_ref()).await?;
    Ok(())
}

pub fn invoice_not_accepted_key(id: &str) -> String {
    format!("invoice-not-accepted:{id}")
}

fn invoice_unsent_key(id: &str) -> String {
    format!("invoice-unsent:{id}")
}

pub fn tell_unsent(ctx: &Ctx, what: &str, invoice: &Value, name: &str, why: &str, channels: &[&str], charged: Option<bool>) {
    let id = st(invoice, "id");
    let name = if name.is_empty() { "a Contact" } else { name };
    record_event(
        ctx,
        "payments.invoice.unsent",
        None,
        "invoice",
        &id,
        json!({
            "invoiceId": id,
            "contactId": get(invoice, "contact_id"),
            "attention": {
                "key": if charged.is_some() { invoice_unsent_key(&id) } else { invoice_unpaid_key(&id) },
                "kind": "invoice-unsent",
                "title": format!("The {what} {} to {name} was not sent", st(invoice, "number")),
                "detail": match charged {
                    None => format!("{why} It is a draft until you send it."),
                    Some(true) => format!("{why} It is paid."),
                    Some(false) => format!("{why} Its payment has started."),
                },
                "about": { "kind": "invoice", "id": id },
                "fix": { "label": "Send invoice", "tool": "payments.invoices.send", "input": { "ids": [id], "channels": channels }, "url": null },
                "deadline": null,
                "right": { "module": "payments", "action": "create" },
            },
        }),
    );
}

pub fn why_unsent(sent: &Value) -> Option<String> {
    let results = arr(sent, "results");
    (!results.iter().any(|r| b(r, "sent"))).then(|| results.iter().filter_map(|r| s(r, "reason")).collect::<Vec<_>>().join(" "))
}

fn come_due(row: &Value, today: &str) -> Vec<String> {
    let last = ends_on_of(row).filter(|end| end.as_str() < today).unwrap_or_else(|| today.to_owned());
    let dates = issue_dates(&day(get(row, "starts_on")), &st(row, "interval"), n(row, "every"), opt_i64(row, "count").or(Some(i64::MAX)), Some(&last));
    dates.into_iter().skip(arr(row, "issued_invoice_ids").len()).collect()
}

struct ScheduleUndo(RowUndo);

#[async_trait]
impl RecordUndoTarget for ScheduleUndo {
    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        self.0.lock_version_of(db, place, record_id).await
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        self.0.restore_row(db, place, record_id, state).await
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        for item in items {
            let Ok(row) = schedule_row(ctx, place, &item.record_id, false).await else { continue };
            let waits = db_of(ctx)?
                .query(
                    "SELECT 1 FROM engine.scheduled_event WHERE sub_account_id = $1 AND account_id = $2 AND key = $3 AND (run_at <= now() OR data ? $4)",
                    params![place.sub_account_id.as_str(), place.account_id.as_str(), issue_key(&item.record_id), REFUSED],
                )
                .await?;
            if waits.is_empty() {
                let today = date_of(ctx.now(), &st(&row, "time_zone")).into_string();
                go_on_after(ctx, place, row, &today).await?;
            } else {
                keep_issue(ctx, &row).await?;
            }
        }
        Ok(())
    }
}

pub fn schedule_undo_target() -> Arc<dyn RecordUndoTarget> {
    Arc::new(ScheduleUndo(RowUndo { kind: "invoice-schedule" }))
}

fn refused_key(schedule_id: &str) -> String {
    format!("invoice-schedule-refused:{schedule_id}")
}

fn goes_on(ctx: &Ctx, id: &str) {
    record_event(ctx, "payments.invoice-schedule.goes-on", None, "invoice-schedule", id, json!({ "scheduleId": id, "attentionResolved": refused_key(id) }));
}

async fn hold_issue(ctx: &Ctx, place: &Place, row: &Value, due: &str, why: &str, told: Option<&str>) -> Result<Value, Error> {
    let id = st(row, "id");
    let said = format!("{due} {why}");
    plan_issue(ctx, &id, ctx.now() + HOUR_MS, Some(&said)).await?;
    let out = json!({ "outcome": "waiting", "invoiceId": null });
    if told == Some(said.as_str()) {
        return Ok(if ctx.activity.recorded() { out } else { kept(ctx, out) });
    }
    let contact_id = st(row, "contact_id");
    let name = contact_info(db_of(ctx)?, place, Some(&contact_id)).await?.map(|c| c.name).filter(|n| !n.is_empty()).unwrap_or_else(|| "a Contact".to_owned());
    let country = place_country(db_of(ctx)?, place).await?;
    record_event(
        ctx,
        "payments.invoice-schedule.refused",
        None,
        "invoice-schedule",
        &id,
        json!({
            "scheduleId": id,
            "contactId": contact_id,
            "attention": {
                "key": refused_key(&id),
                "kind": "invoice-schedule-refused",
                "title": format!("The recurring invoice to {name} for {} can't be made", long_day("en", due, country.as_deref())),
                "detail": format!("{why} Nothing was sent or charged. It goes out within an hour of being put right."),
                "about": { "kind": "contact", "id": contact_id },
                "fix": { "label": "Open recurring invoices", "tool": null, "input": null, "url": fix_page(ctx.tenant.sub_account_id.as_deref(), "payments?type=recurring") },
                "deadline": null,
                "right": { "module": "payments", "action": "create" },
            },
        }),
    );
    Ok(out)
}

async fn leave_out(ctx: &Ctx, place: &Place, id: &str, dates: usize, who: &Payer) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let before = snap_place(db, "invoice-schedule", place, id).await?;
    db.query(
        "UPDATE payments.schedules SET issued_invoice_ids = issued_invoice_ids || array_fill(coalesce(issued_invoice_ids[cardinality(issued_invoice_ids)], id), ARRAY[$4::int]), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id, dates as i64],
    )
    .await?;
    log_place(ctx, "invoice-schedule", place, id, before.as_ref()).await?;
    let row = schedule_row(ctx, place, id, false).await?;
    let contact_id = st(&row, "contact_id");
    let issued = strings_of(get(&row, "issued_invoice_ids"));
    let last = issued.last().map_or(id, String::as_str);
    let unsent = issued.iter().rev().take_while(|i| *i == last).count() - usize::from(last != id);
    let all = issue_dates(&day(get(&row, "starts_on")), &st(&row, "interval"), n(&row, "every"), Some(issued.len() as i64), None);
    let country = place_country(db, place).await?;
    let times = match &all[all.len().saturating_sub(unsent)..] {
        [first, .., last] => format!("{unsent} times, from {} to {}", long_day("en", first, country.as_deref()), long_day("en", last, country.as_deref())),
        one => format!("on {}", one.iter().map(|d| long_day("en", d, country.as_deref())).collect::<String>()),
    };
    let own_page = format!("contacts/{contact_id}");
    let (name, detail, open, page) = match who.in_trash() {
        Some(name) => {
            let detail = format!("{name} is in the trash, so nothing is sent or charged. Once restored, it goes on with the next date.");
            (name.to_owned(), detail, "Open deleted Contacts", "contacts/trash")
        }
        None => {
            let name = contact_info(db, place, Some(&contact_id)).await?.map(|c| c.name).filter(|n| !n.is_empty()).unwrap_or_else(|| "a Contact".to_owned());
            let today = date_of(ctx.now(), &st(&row, "time_zone")).into_string();
            let next = match next_issue(&row) {
                None => "It has ended now.".to_owned(),
                Some(_) if matches!(who, Payer::PlanEnded) => "It goes on with the next date once the Account is open again.".to_owned(),
                Some(next) if next <= today => format!("The one for {} goes out next.", long_day("en", &next, country.as_deref())),
                Some(next) => format!("The next one goes out on {}.", long_day("en", &next, country.as_deref())),
            };
            (name, format!("None of that was charged. {next}"), "Open the Contact", own_page.as_str())
        }
    };
    record_event(
        ctx,
        "payments.invoice-schedule.left-out",
        None,
        "invoice-schedule",
        id,
        json!({
            "scheduleId": id,
            "contactId": contact_id,
            "attention": {
                "key": format!("invoice-schedule-left-out:{id}"),
                "kind": "invoice-schedule-left-out",
                "title": format!("The recurring invoice to {name} was not sent {times}"),
                "detail": format!("{detail} Send an invoice yourself for what is still owed."),
                "about": { "kind": "contact", "id": contact_id },
                "fix": { "label": open, "tool": null, "input": null, "url": fix_page(ctx.tenant.sub_account_id.as_deref(), page) },
                "deadline": null,
                "right": { "module": "payments", "action": "create" },
            },
        }),
    );
    Ok(row)
}

async fn go_on_after(ctx: &Ctx, place: &Place, mut row: Value, day: &str) -> Result<bool, Error> {
    let missed = come_due(&row, day).len();
    let who = payer(db_of(ctx)?, place, &st(&row, "contact_id")).await?;
    let leaves = missed > 0 && !matches!(who, Payer::Purged);
    if leaves {
        row = leave_out(ctx, place, &st(&row, "id"), missed, &who).await?;
    }
    keep_issue(ctx, &row).await?;
    Ok(leaves)
}

async fn replan(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let id = st(get(&input, "data"), "scheduleId");
    let (asking, at_place) = (&ctx, &place);
    let (_, found) =
        due_under(&ctx, &place, &st(&input, "eventId"), "invoice-schedule", Some(&id), |sid| async move { Ok(schedule_row(asking, at_place, &sid, true).await.ok()) }).await?;
    let Some(row) = found else { return Ok(kept(&ctx, json!({}))) };
    if is_planned(&ctx, &issue_key(&id)).await? {
        return Ok(kept(&ctx, json!({})));
    }
    let yesterday = add_days(date_of(ctx.now(), &st(&row, "time_zone")).as_str(), -1);
    Ok(if go_on_after(&ctx, &place, row, &yesterday).await? { json!({}) } else { kept(&ctx, json!({})) })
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
    let told = s(get(&input, "data"), REFUSED);
    let Some(mut row) = row else {
        if let (Some(id), Some(_)) = (&id, &told) {
            goes_on(&ctx, id);
        }
        let out = json!({ "outcome": "ended", "invoiceId": null });
        return Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) });
    };
    let (row_id, contact_id) = (st(&row, "id"), st(&row, "contact_id"));
    let who = payer(db, &place, &contact_id).await?;
    let mut due = come_due(&row, date_of(ctx.now(), &st(&row, "time_zone")).as_str());
    let zone = st(&row, "time_zone");
    let recent = add_days(date_of(ctx.now(), &zone).as_str(), -7);
    let made_on = date_of(ms_of(get(&row, "created_at")).unwrap_or(0), &zone).into_string();
    let current = if matches!(who, Payer::Live) && (told.is_some() || due.last().is_some_and(|d| *d > recent || *d < made_on)) { due.pop() } else { None };
    if matches!(who, Payer::Purged) {
        let before = snap_place(db, "invoice-schedule", &place, &row_id).await?;
        db.query(
            "UPDATE payments.schedules SET count = cardinality(issued_invoice_ids), payment_method_id = NULL, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str()],
        )
        .await?;
        log_place(&ctx, "invoice-schedule", &place, &row_id, before.as_ref()).await?;
        row = schedule_row(&ctx, &place, &row_id, false).await?;
    } else if !due.is_empty() {
        row = leave_out(&ctx, &place, &row_id, due.len(), &who).await?;
    }
    let Some(due) = current else {
        if told.is_some() {
            goes_on(&ctx, &row_id);
        }
        keep_issue(&ctx, &row).await?;
        let out = json!({ "outcome": if next_issue(&row).is_some() { "waiting" } else { "ended" }, "invoiceId": null });
        return Ok(if ctx.activity.recorded() { out } else { kept(&ctx, out) });
    };
    let settings = settings_of(db, &place, false).await?;
    let account = sales_account(db, &place).await?;
    let account_id = account.as_ref().map(|a| st(a, "id"));
    let buyer = if b(&row, "current_tax_rule") { buyer(&ctx, &place, get(&row, "company_id"), &contact_id).await? } else { contact_buyer_as_given(db, &place, &contact_id).await? };
    let book = tax_book(db, &place, TaxBookOptions { settings: Some(&settings), deps: Some(&deps), payment_account_id: account_id.as_deref(), automatic: None }).await?;
    let priced = match sold_lines(db, &place, arr(&row, "lines"), arr(&row, "lines")).await {
        Ok(lines) => price_lines(db, &place, &lines, &buyer, &book, "lines", None, None).await,
        Err(error) => Err(error),
    };
    let priced = match priced {
        Ok(priced) => priced,
        Err(error) => {
            let refused = error.as_tool().filter(|e| e.code == ErrorCode::InvalidInput).map(|e| e.message.clone());
            let Some(why) = refused.or_else(|| book.automatic.as_ref().and_then(AutoTax::refusal)) else { return Err(error) };
            return hold_issue(&ctx, &place, &row, &due, &why, told.as_deref()).await;
        }
    };
    let made = insert_invoice(
        &ctx,
        &place,
        &json!({
            "contactId": contact_id,
            "priced": priced_json(&priced),
            "issuedOn": due,
            "dueOn": add_days(&due, opt_i64(&row, "due_days").unwrap_or_else(|| due_days_of(&settings))),
            "allowPartial": partial_allowed(&settings),
            "methods": get(get(&settings, "methods"), "invoices"),
            "account": account,
            "kind": "invoice",
            "companyId": get(&row, "company_id"),
            "opportunityId": null,
            "terms": null,
        }),
    )
    .await?;
    let contact = contact_info(db, &place, Some(&contact_id)).await?;
    let links = page_links(&deps, &place).await?;
    let channels: Vec<String> = strings_of(get(&row, "channels")).into_iter().filter(|c| c == "email" || c == "sms").collect();
    let asked: Vec<&str> = channels.iter().map(String::as_str).collect();
    let today = place_today(db, &place, ctx.now()).await?;
    let to = json!({
        "row": going_out(&made, &today, false),
        "name": contact.as_ref().map(|c| c.name.clone()).unwrap_or_default(),
        "email": contact.as_ref().and_then(|c| c.email.clone()),
        "phone": contact.as_ref().and_then(|c| c.phone.clone()),
        "takes": null,
    });
    let sent = send_invoice(&ctx, &place, &links, &today, &to, &asked, None).await?;
    let unsent = why_unsent(&sent);
    let made_id = st(&made, "id");
    if let Some(card_id) = s(&row, "payment_method_id") {
        charge_issued(&ctx, &deps, &place, &made_id, &card_id, &st(&to, "name"), unsent.as_deref()).await?;
    } else if let Some(why) = &unsent {
        tell_unsent(&ctx, "recurring invoice", &made, &st(&to, "name"), why, &asked, None);
    }
    let before = snap_place(db, "invoice-schedule", &place, &row_id).await?;
    db.query(
        "UPDATE payments.schedules SET issued_invoice_ids = array_append(issued_invoice_ids, $4::uuid), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str(), made_id.as_str()],
    )
    .await?;
    log_place(&ctx, "invoice-schedule", &place, &row_id, before.as_ref()).await?;
    if told.is_some() {
        goes_on(&ctx, &row_id);
    }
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
    let language = place_language(db, &place).await?;
    let items = arr(&input, "items");
    let lines: Vec<Value> = if !items.is_empty() {
        items.iter().map(|i| json!({ "priceId": get(i, "priceId"), "quantity": get(i, "quantity") })).collect()
    } else if !amount.is_null() {
        vec![json!({ "description": s(&input, "description").unwrap_or_else(|| words(language, "server.line.payment", &[])), "unitAmount": amount, "quantity": 1 })]
    } else {
        Vec::new()
    };
    if lines.is_empty() {
        return Err(invalid("items", "Give catalogue items or an amount.").into());
    }
    paid_once(db, &place, &lines, "items", "an invoice sent by text").await?;
    let settings = settings_of(db, &place, false).await?;
    let account = sales_account(db, &place).await?;
    let account_id = account.as_ref().map(|a| st(a, "id"));
    let the_contact = st(&contact, "id");
    let buyer = buyer(&ctx, &place, &Value::Null, &the_contact).await?;
    let book = tax_book(db, &place, TaxBookOptions { settings: Some(&settings), deps: Some(&deps), payment_account_id: account_id.as_deref(), automatic: None }).await?;
    let priced = price_lines(db, &place, &lines, &buyer, &book, "lines", None, None).await?;
    let issued_on = place_today(db, &place, ctx.now()).await?;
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
    let said = invoice_message(&page_links(&deps, &place).await?, &row, &issued_on, &business_name(db, &place).await?, place_country(db, &place).await?.as_deref(), language);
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
            action: Some((words(language, "server.invoice.view", &[]), said.url)),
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
        "invoice": invoice_out(&page_links(&deps, &place).await?, &after, &issued_on),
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

pub fn version_seen() -> Schema {
    z::whole_number_in(Some(1.0), None).optional()
}

fn due_days_input() -> z::Schema {
    z::whole_number_in(Some(0.0), Some(3650.0)).nullable().describe("Each invoice is due this many days after it is issued: 0 for the same day; null or left out for the days set in the invoice settings.")
}

pub fn tools() -> Vec<Tool> {
    let mut create_input = vec![
        ("contactId", id()),
        ("lines", z::array(line_input()).describe("Each line is a catalogue price (priceId) or a typed description with its unitAmount.")),
        ("issuedOn", local_date().optional()),
        ("dueOn", local_date().optional()),
        ("allowPartial", z::boolean().optional()),
        ("companyId", id().optional().describe("The Company billed: the invoice shows its name, address and tax number above the Contact.")),
        ("opportunityId", id().optional()),
        ("terms", z::string().optional()),
        ("methods", z::array(payment_method_kind()).optional()),
        ("wholePrice", z::internal_field(z::boolean().describe("The lines are all the Contact pays: no tax is added to them."), &["calendars.rest.charge"]).optional()),
        ("insteadOf", z::internal_field(z::object([("once", z::array(z::string())), ("restOf", reference_schema())]).describe("The card charge it is sent instead of, and those asked for before it."), &["calendars.rest.charge"]).optional()),
    ];
    create_input.extend(terms_input());
    let mut update_input = vec![
        ("id", id()),
        ("lines", z::array(draft_line()).optional()),
        ("contactId", id().optional()),
        ("companyId", id().nullable().optional()),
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
                output: invoice().extend([("note", z::string())]),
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
                description: "Changes a draft: lines given replace its lines (a line kept names its id); and its Contact (its lines are then priced again for them), name, number prefix, issue and due dates, discount, automatic tax, tips, payment schedule, late fee, terms, part payments, payment methods, and the Company billed or the Opportunity it is for (null for none). A change of its total splits a schedule given as shares again and refuses one given as amounts that no longer comes to it. A sent invoice is changed with payments.invoices.revise.",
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
            RoleAction::Edit,
            Tool {
                name: "payments.invoices.revise",
                title: "Change a sent invoice",
                description: "Changes a sent invoice that still has something to pay: its lines (those given replace them; a line that stays names its id, and keeps its tax rate, and its price unless one is given), discount, due date and terms. What is paid stays as it is, so the invoice can't come to less than that, and late fees stay on it. With a payment schedule the last part still open takes up a new total, dueOn is its day, and parts moves any other that isn't paid. Its page and reminders follow at once; nothing is sent, so send it again with payments.invoices.send for the customer to hear of it.",
                input: z::object([
                    ("id", id()),
                    ("version", version_seen().describe("The version you read. Refused when the invoice changed since, for example by a payment.")),
                    ("lines", z::array(draft_line()).optional()),
                    ("discount", discount_input().nullable().optional()),
                    ("dueOn", local_date().optional()),
                    ("parts", z::array(z::object([("id", id()), ("dueOn", local_date())])).optional().describe("New days for parts of its paymentSchedule, by their id.")),
                    ("terms", z::string().nullable().optional()),
                ]),
                output: invoice(),
                tables: vec!["payments.invoices", "payments.variants"],
                action_class: ActionClass::Compensatable,
                undo: UndoRule::none("A sent invoice is put right by changing it again."),
                examples: vec![json!({ "id": EXAMPLE_ID, "dueOn": "2099-01-01" })],
                handler: handler(revise),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Delete,
            Tool {
                name: "payments.invoices.close",
                title: "Close the rest of an invoice",
                description: "Writes off what is left to pay on a partly paid invoice: it takes no more payments, its reminders stop, and it says what is no longer due. What was paid stays. It can't be undone; one nothing is paid on is voided instead.",
                input: z::object([("id", id()), ("version", version_seen().describe("The version you read. Refused when the invoice changed since, for example by a payment."))]),
                output: invoice(),
                tables: vec!["payments.invoices"],
                action_class: ActionClass::Compensatable,
                undo: UndoRule::none("A closed invoice stays closed: make a new one for what is still to pay."),
                examples: vec![json!({ "id": EXAMPLE_ID })],
                handler: handler(close),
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
                output: invoice().extend([("note", z::string())]),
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
            RoleAction::View,
            Tool {
                name: "payments.invoices.said",
                title: "Say an invoice in a message",
                description: "What a message to the customer says of their invoice, as it stands now: their own link to pay it. A draft has none.",
                input: z::object([("invoiceId", id())]),
                output: z::object([("payLink", z::string().nullable())]),
                tables: vec![],
                action_class: ActionClass::Read,
                exposure: Exposure::Unlisted { reason: "Fills the merge fields of a Workflow's message about an invoice." },
                examples: vec![json!({ "invoiceId": EXAMPLE_ID })],
                handler: handler(said),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Send,
            Tool {
                name: "payments.invoices.send",
                title: "Send invoices",
                mcp_core: true,
                description: "Use this to send invoices (ids from payments.invoices.list or payments.invoices.create) to their Contacts by email or SMS, with a link to pay. A send can't be undone and texts are charged to the Wallet; sending again resends the same invoice and link. With no channels nothing goes out: each invoice not sent yet is marked sent and answered with its link (payUrl), to hand over another way.",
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
                    (
                        "keepDates",
                        z::boolean().optional().describe("A draft whose due date has passed goes out issued today, with as many days to pay as it gave. true keeps its dates; reminders and late fees wait those days either way."),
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
                description: "Sends the Contact a reminder of a sent invoice that still has something due, now, by the channels the invoice was sent with unless others are named, with its link to pay (the consent check runs as it goes). It leaves the reminders the payment settings plan as they are. A draft, void or paid invoice is refused. A send can't be undone, and texts are charged to the Wallet.",
                input: z::object([("id", id()), ("channels", z::array(channel()).min(1).optional())]),
                output: z::object([("invoice", invoice()), ("results", z::array(send_result()))]),
                tables: vec!["payments.invoices"],
                action_class: ActionClass::Irreversible,
                undo: UndoRule::none("A reminder that went cannot be taken back."),
                includes: vec![SEND_MESSAGE, SMS_ESTIMATE],
                spends: Some(texts_spends(|input| if get(input, "channels").is_null() || has_sms(input) { 1 } else { 0 }, "A text through conversations.send")),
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
                    ("token", bearer_text(z::string()).optional()),
                    ("id", id().optional()),
                    ("amount", money_input_schema().optional()),
                    ("tip", z::whole_number_in(Some(0.0), Some(2.0)).optional().describe("The payer's tip: the position, from 0, of one of the invoice's tip values. Added on top of the amount, never taxed.")),
                    ("method", payment_method_kind().default("card")),
                    ("card", not_a_guess(z::string()).optional()),
                    ("paymentMethodId", id().optional()),
                    ("version", version_seen().describe("The invoice's version the payer was shown. Refused, with nothing charged, when it changed since; a payer on the page needs it once a sent invoice was changed.")),
                    (
                        "confirmFee",
                        money_input_schema().optional().describe(
                            "The processing fee the payer was shown on the page for the method they chose (payments.invoice-pages.get's processingFee, worked out on what is paid now), where the invoice's Payment account passes one on for that method: needed to pay on the page when there is one, and refused when that method's fee is now more (it went up since). A fee that went down or was switched off since is charged as it is now, the lower. Staff send none.",
                        ),
                    ),
                ]),
                output: z::object([("invoice", invoice()), ("payment", payment())]),
                tables: vec!["payments.invoices", "payments.payments", "payments.variants"],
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
                attempt_limits: vec![refused_on_page()],
                handler: handler(pay),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.invoice-pages.get",
                includes: crate::checkout_theme::BUSINESS_LOOK_CALLS.to_vec(),
                visitor: Some(visitor_page_on("payments.invoice", "token")),
                title: "Open an invoice's pay page",
                description: "What a sent invoice's hosted page (its payUrl, by the token at its end) shows: who sends it, its number, lines, totals, attached files (payments.invoice-pages.file opens one), what is paid and due and by when, and the payment provider's own card fields while something is due and its Payment account takes cards (the card is typed only there, then paid with payments.invoices.pay), and the manual payment methods switched on (cash, cheque, bank transfer) with the business's instructions for each (manualMethods): paying that way changes nothing here, and the invoice stays due until staff record the payment. A draft, an unknown token or another place's invoice is not found.",
                input: z::object([("token", bearer_text(z::string().min(1)))]),
                output: z::object([
                    ("business", z::string()),
                    ("businessLogoUrl", business_logo_schema()),
                    ("theme", page_theme_schema()),
                    ("title", z::string().nullable()),
                    ("businessDetails", business_details_schema()),
                    ("invoice", page_invoice()),
                    ("fieldsUrl", z::string().nullable()),
                    ("provider", provider_schema()),
                    ("manualMethods", z::array(offered_manual_method())),
                    ("receipt", z::boolean().describe("Whether the payer is sent a receipt.")),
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
                input: z::object([("token", bearer_text(z::string().min(1)))]),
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
                name: "payments.invoice-pages.file",
                visitor: Some(visitor_on("payments.invoice", "token")),
                title: "Open a file attached to an invoice from its pay page",
                description: "A short-lived link to one of the files attached to a sent invoice (its page's attachments), by the token at the end of its payUrl, for its payer. A file of another invoice, a draft or an unknown token is not found.",
                input: z::object([("token", bearer_text(z::string().min(1))), ("fileId", id())]),
                output: z::object([("url", z::string()), ("expiresAt", instant())]),
                tables: vec![],
                action_class: ActionClass::Read,
                principals: staff_and_visitors(),
                examples: vec![json!({ "token": "pay-token", "fileId": EXAMPLE_ID })],
                handler: handler(invoice_page_file),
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
                input: z::object([("token", bearer_text(z::string().min(1)))]),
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
                description: "Records cash, a card taken on a card machine at the counter (card-in-person), a cheque, a bank transfer or another payment taken outside the provider against an invoice, in full or in part, with the day it was paid (paidOn, today when left out, never a day to come) and an optional note. A card payment of the same money that has no answer yet is called off at the payment provider first; refused when that one went through or cannot be stopped. Once the invoice is paid in full, the products on it leave the stock by themselves (each line's fromStock says how many), so don't adjust the stock too. The Contact gets a receipt, as for a card payment. To correct it, refund the payment (payments.refunds.create), which asks no provider.",
                input: z::object([
                    ("id", id()),
                    ("amount", money_input_schema()),
                    ("method", recorded_method()),
                    ("methodName", method_name_input()),
                    ("paidOn", local_date().optional()),
                    ("note", z::string().optional()),
                ]),
                output: z::object([("invoice", invoice()), ("payment", payment())]),
                tables: vec!["payments.invoices", "payments.payments", "payments.variants"],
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
                description: "Voids an invoice nothing has been paid on: it keeps its number and can no longer be paid. A paid or part-paid invoice is refunded, or its rest closed, instead. A void cannot be undone.",
                input: z::object([("id", id()), ("closing", z::platform_field(z::boolean()).optional())]),
                output: invoice(),
                tables: vec!["payments.invoices"],
                action_class: ActionClass::Compensatable,
                examples: vec![json!({ "id": EXAMPLE_ID })],
                handler: handler(void),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.taxes.preview",
                title: "Preview the tax on lines",
                description: "The tax and total these lines come to for a Contact when an estimate, an invoice or a recurring invoice is saved with them. shopRegion is set when the customer's address names no state and they are taxed as in the business's own. It stores nothing.",
                input: z::object([
                    ("contactId", id()),
                    ("companyId", id().nullable().optional().describe("The Company billed; none when left out.")),
                    ("lines", z::array(json_param(draft_line().extend([pick_one()]))).min(1)),
                    ("discount", json_param(discount_input()).nullable().optional()),
                    ("automaticTax", z::query_boolean().optional()),
                    ("scheduleId", id().optional().describe("The recurring invoice these lines are for.")),
                ]),
                output: z::object([
                    ("tax", money_schema()),
                    ("taxes", tax_rows_schema()),
                    ("total", money_schema()),
                    ("shopRegion", z::string().nullable()),
                    ("before", z::object([("tax", money_schema()), ("total", money_schema())]).nullable().describe("What the recurring invoice comes to now, when saving these lines changes how it is taxed.")),
                ]),
                tables: vec![],
                action_class: ActionClass::Read,
                examples: vec![json!({ "contactId": EXAMPLE_ID, "lines": [{ "description": "Retainer", "unitAmount": usd(100.0), "quantity": 1 }] })],
                handler: handler(tax_preview),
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
                    ("companyId", id().optional().describe("The Company its invoices bill.")),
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
                    ("dueDays", due_days_input().optional()),
                ]),
                output: invoice_schedule(),
                tables: vec!["payments.schedules"],
                action_class: ActionClass::Reversible,
                examples: vec![json!({
                    "contactId": EXAMPLE_ID,
                    "lines": [{ "description": "Retainer", "unitAmount": usd(100.0), "quantity": 1 }],
                    "interval": "month",
                    "startsOn": "2099-12-01",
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
                description: "Changes the name, the Company billed (null for none), the lines, the channels its invoices go out on, how many days after issue they are due, the number of invoices, the end date or the saved card of a schedule; and, while it has issued no invoice yet, how often it issues (interval, every) and its start date. An ended one goes on with both count and endsOn null: the days that went by get no invoice. Invoices already issued stay as they are.",
                input: z::object([
                    ("id", id()),
                    ("name", schedule_name().nullable().optional()),
                    ("companyId", id().nullable().optional()),
                    ("lines", z::array(line_input()).min(1).optional()),
                    ("channels", z::array(channel()).min(1).optional()),
                    ("interval", z::enumeration(&["week", "month", "year"]).optional()),
                    ("every", z::whole_number_in(Some(1.0), None).optional()),
                    ("startsOn", local_date().optional()),
                    ("count", z::whole_number_in(Some(1.0), None).nullable().optional()),
                    ("endsOn", local_date().nullable().optional()),
                    ("paymentMethodId", id().nullable().optional()),
                    ("dueDays", due_days_input().optional()),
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
                tables: vec!["payments.schedules", "payments.invoices", "payments.sequences", "payments.payments", "payments.variants"],
                action_class: ActionClass::Compensatable,
                principals: vec![PrincipalKind::System],
                platform_calls: vec![SEND_MESSAGE, "brands.theme.get"],
                examples: vec![due_event_example(ISSUE_EVENT, "invoice-schedule", "scheduleId")],
                handler: handler(schedule_issue),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Create,
            Tool {
                name: LOOK_TOOL,
                title: "Plan a lost recurring invoice again",
                description: "The platform's own job, for a recurring schedule whose next invoice is no longer planned: plans it as ever. The days that went by get no invoice and no charge, and staff see them in Needs attention.",
                input: due_event(),
                output: z::object([]),
                tables: vec!["payments.schedules"],
                action_class: ActionClass::Compensatable,
                principals: vec![PrincipalKind::System],
                examples: vec![due_event_example("payments.invoice-schedule-lost", "invoice-schedule", "scheduleId")],
                handler: handler(replan),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Send,
            Tool {
                name: DUNNING_TOOL,
                title: "Remind about an unpaid invoice",
                description: "For the engine's timers only: on the days the payment settings name around an unpaid invoice's due date, sends the Contact a reminder with its payment link by the channels the invoice was sent with, between 9:00 and 20:00 where they are (the consent check runs as it goes), and once its late fee is due adds the fee as its own line, once. Nothing goes once the invoice is paid or void.",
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
