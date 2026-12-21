// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{Ctx, kept};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::indexmap::IndexSet;
use madops_base::json::{iso_ms, same_value, stringify};
use madops_base::kit::{NewPublicToken, add_public_token};
use madops_base::params;
use madops_base::record::Place;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, RoleAction, Spends, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::card_link_store::business_name;
use crate::checkout_theme::{business_logo, business_logo_schema, checkout_theme, checkout_theme_schema};
use crate::common::{
    Message, PageLinks, RowPlace, SEND_MESSAGE, SMS_ESTIMATE, Text, chosen_address, db_of, each_once, invalid, lock_under, log_row, methods_of, next_number, not_found, page_links, pay_tool, place_of, price_texts, sales_account,
    send_to_contact, settings_of, snap, sql_one, staff_and_visitors, take_referenced, texts_estimate, today, token, visitor_on, visitor_page_on,
};
use crate::deps::{Deps, deps};
use crate::drafts::{DraftSale, change_draft, draft_line, draft_lines, same_lines};
use crate::invoicing::{due_days_of, estimate_prefix, estimate_terms, estimate_title, expiry_days_of};
use madops_base::shared::money::format;
use crate::pricing::{Priced, price_lines, totals};
use crate::schemas::{EXAMPLE_ID, channel, currency, estimate, id, invoice, invoice_line, line_input, local_date, money_schema, send_result, usd};
use crate::store::{invoice_out, invoice_row, line_out};
use crate::tax::{TaxBookOptions, contact_buyer, tax_book};
use crate::tools::invoices::{insert_invoice, visible_contact_or_missing};
use crate::tools::sales::seen;
use crate::util::{arr, b, day, get, iso, n, s, st, unique};

const DAY_MS: i64 = 86_400_000;
const HAS_TOKEN: &str = "(recipient_tokens @> jsonb_build_array(jsonb_build_object('token', $3::text)) OR recipients @> jsonb_build_array(jsonb_build_object('token', $3::text)))";

fn tokens_by_contact(e: &Value) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut set = |contact: String, token: String| {
        if let Some(slot) = out.iter_mut().find(|(c, _)| *c == contact) {
            slot.1 = token;
        } else {
            out.push((contact, token));
        }
    };
    for t in arr(e, "recipient_tokens") {
        set(st(t, "contactId"), st(t, "token"));
    }
    for r in arr(e, "recipients") {
        if let Some(token) = get(r, "token").as_str() {
            set(st(r, "contactId"), token.to_owned());
        }
    }
    out
}

fn token_column(tokens: &[(String, String)]) -> String {
    stringify(&Value::Array(tokens.iter().map(|(c, t)| json!({ "contactId": c, "token": t })).collect()))
}

fn recipient_tokens(e: &Value) -> Vec<(String, Option<String>)> {
    let tokens = tokens_by_contact(e);
    arr(e, "recipients")
        .iter()
        .map(|r| {
            let contact = st(r, "contactId");
            let token = tokens.iter().find(|(c, _)| *c == contact).map(|(_, t)| t.clone());
            (contact, token)
        })
        .collect()
}

fn estimate_event(ctx: &Ctx, type_: &str, row: &Value, contact_id: &str) {
    let mut product_ids = unique(arr(row, "lines").iter().filter(|l| !get(l, "productId").is_null() && (!b(l, "optional") || get(l, "chosen") == &json!(true))).map(|l| st(l, "productId")));
    product_ids.sort();
    let id = st(row, "id");
    let total = s(row, "total_micros").and_then(|t| t.parse::<f64>().ok()).unwrap_or_else(|| n(row, "total_micros") as f64);
    crate::common::record_event(
        ctx,
        type_,
        None,
        "estimate",
        &id,
        json!({ "estimateId": id, "contactId": contact_id, "amount": if total.fract() == 0.0 { json!(total as i64) } else { json!(total) }, "currency": get(row, "currency"), "productIds": product_ids }),
    );
}

fn estimate_status(e: &Value, now: i64) -> String {
    let state = st(e, "state");
    let expired = (state == "sent" || state == "draft") && day(get(e, "expires_on")) < today(now);
    if expired { "expired".to_owned() } else { state }
}

fn theirs(mut out: Value, contact_id: &str) -> Value {
    let own = out["answeredBy"].as_str() == Some(contact_id);
    let recipients: Vec<Value> = out["recipients"].as_array().cloned().unwrap_or_default().into_iter().filter(|r| r["contactId"].as_str() == Some(contact_id)).collect();
    out["recipients"] = Value::Array(recipients);
    if !own {
        out["answeredBy"] = Value::Null;
        out["declineReason"] = Value::Null;
    }
    out
}

fn answer_links() -> Option<(Vec<&'static str>, RoleAction)> {
    Some((vec!["recipients.url"], RoleAction::Send))
}

pub fn estimate_out(links: &PageLinks, e: &Value, now: i64) -> Value {
    let currency = st(e, "currency");
    let created = iso(get(e, "created_at"));
    json!({
        "id": get(e, "id"),
        "number": get(e, "number"),
        "status": estimate_status(e, now),
        "lines": arr(e, "lines").iter().map(|l| line_out(l, &currency)).collect::<Vec<_>>(),
        "total": { "amountMicros": n(e, "total_micros"), "currency": currency },
        "expiresOn": day(get(e, "expires_on")),
        "convertToInvoice": get(e, "convert_to_invoice"),
        "title": get(e, "title"),
        "terms": get(e, "terms"),
        "recipients": recipient_tokens(e).into_iter().map(|(c, t)| json!({ "contactId": c, "url": t.map(|t| links.estimate(&t)) })).collect::<Vec<_>>(),
        "answeredBy": get(e, "answered_by"),
        "declineReason": get(e, "decline_reason"),
        "invoiceId": get(e, "invoice_id"),
        "createdAt": if created.is_null() { json!("") } else { created },
    })
}

async fn estimate_row(ctx: &Ctx, place: &Place, id: &str) -> Result<Value, Error> {
    sql_one(
        db_of(ctx)?,
        "SELECT * FROM payments.estimates WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id],
    )
    .await?
    .ok_or_else(|| not_found().into())
}

async fn taken_estimate(ctx: &Ctx, place: &Place, id: &str, also: &[String]) -> Result<Value, Error> {
    let also: Vec<Option<String>> = also.iter().cloned().map(Some).collect();
    lock_under(ctx, place, "estimate", &[id.to_owned()], || estimate_row(ctx, place, id), &also, &[]).await
}

fn day_after(day: &str, days: i64) -> String {
    let start = madops_base::js::date_parse(&format!("{day}T00:00:00Z")).unwrap_or(0);
    iso_ms(start + days * DAY_MS).chars().take(10).collect()
}

fn priced_json(p: &Priced) -> Value {
    json!({ "lines": p.lines_json(), "currency": p.currency, "subtotal": p.subtotal, "tax": p.tax, "total": p.total, "discount": p.discount })
}

async fn estimate_invoice(ctx: &Ctx, deps: &Deps, place: &Place, row: &Value, contact_id: &str, lines: &[Value], send: bool) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let account = sales_account(db, place).await?;
    let settings = settings_of(db, place, false).await?;
    let chosen: Vec<Value> = lines
        .iter()
        .filter(|l| !b(l, "optional") || madops_base::js::truthy(get(l, "chosen")))
        .map(|l| {
            let mut line = l.clone();
            line["id"] = json!(madops_base::ids::new_id());
            line["optional"] = json!(false);
            line
        })
        .collect();
    let issued_on = today(ctx.now());
    let offered = methods_of(deps, account.as_ref()).await?;
    let methods: Vec<Value> = arr(get(&settings, "methods"), "invoices").iter().filter(|m| m.as_str().is_some_and(|m| offered.iter().any(|o| o == m))).cloned().collect();
    let priced = totals(&chosen, &st(row, "currency"))?;
    insert_invoice(
        ctx,
        place,
        &json!({
            "contactId": contact_id,
            "priced": priced_json(&priced),
            "issuedOn": issued_on,
            "dueOn": day_after(&issued_on, due_days_of(&settings)),
            "allowPartial": false,
            "methods": methods,
            "account": account.clone().unwrap_or(Value::Null),
            "kind": "estimate",
            "state": if send && account.is_some() { "sent" } else { "draft" },
            "estimateId": get(row, "id"),
        }),
    )
    .await
}

async fn get_estimate(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let row = sql_one(
        db_of(&ctx)?,
        "SELECT * FROM payments.estimates WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), st(&input, "id")],
    )
    .await?
    .ok_or_else(not_found)?;
    let contacts: Vec<Option<String>> = arr(&row, "recipients").iter().map(|r| s(r, "contactId")).collect();
    let visible = seen(&ctx, &place, &contacts).await?;
    if !arr(&row, "recipients").iter().all(|r| visible.has(&st(r, "contactId"))) {
        return Err(not_found().into());
    }
    Ok(estimate_out(&page_links(&deps, &place).await?, &row, ctx.now()))
}

async fn convert(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let row = taken_estimate(&ctx, &place, &st(&input, "id"), &[]).await?;
    for r in arr(&row, "recipients") {
        visible_contact_or_missing(&ctx, &place, &st(r, "contactId"), "contact", false).await?;
    }
    let links = page_links(&deps, &place).await?;
    let made = match s(&row, "invoice_id") {
        None => None,
        Some(invoice_id) => invoice_row(db, &place, &invoice_id, false).await?,
    };
    if let Some(made) = made {
        return Ok(kept(&ctx, json!({ "estimate": estimate_out(&links, &row, ctx.now()), "invoice": invoice_out(&links, &made, ctx.now()) })));
    }
    if st(&row, "state") == "declined" {
        return Err(invalid("id", "This estimate was declined, so it makes no invoice.").into());
    }
    let asked = s(&input, "contactId");
    if let Some(asked) = &asked {
        if !arr(&row, "recipients").iter().any(|r| st(r, "contactId") == *asked) {
            return Err(invalid("contactId", "That Contact is not one of this estimate's recipients.").into());
        }
    }
    let answered = s(&row, "answered_by");
    if let (Some(answered), Some(asked)) = (&answered, &asked) {
        if asked != answered {
            return Err(invalid("contactId", "Another recipient accepted this estimate, so its invoice is theirs.").into());
        }
    }
    let Some(contact_id) = answered.or(asked).or_else(|| arr(&row, "recipients").first().and_then(|r| s(r, "contactId"))) else {
        return Err(invalid("id", "This estimate has no recipient to invoice.").into());
    };
    if !arr(&row, "lines").iter().any(|l| !b(l, "optional") || madops_base::js::truthy(get(l, "chosen"))) {
        return Err(invalid("id", "None of this estimate's lines is chosen, so there is nothing to invoice.").into());
    }
    let invoice_made = estimate_invoice(&ctx, &deps, &place, &row, &contact_id, arr(&row, "lines"), false).await?;
    let row_place = RowPlace::from(&place);
    let row_id = st(&row, "id");
    let before = snap(db, "estimate", &row_place, &row_id, false).await?;
    db.execute(
        "UPDATE payments.estimates SET invoice_id = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str(), st(&invoice_made, "id")],
    )
    .await?;
    log_row(&ctx, "estimate", &row_place, &row_id, before.as_ref()).await?;
    Ok(json!({ "estimate": estimate_out(&links, &estimate_row(&ctx, &place, &row_id).await?, ctx.now()), "invoice": invoice_out(&links, &invoice_made, ctx.now()) }))
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let ids: Vec<String> = arr(&input, "contactIds").iter().filter_map(|v| v.as_str().map(str::to_owned)).collect();
    take_referenced(&ctx, &place, &ids.iter().cloned().map(Some).collect::<Vec<_>>(), &[]).await?;
    let mut contacts: Vec<Value> = Vec::new();
    for id in unique(ids) {
        contacts.push(visible_contact_or_missing(&ctx, &place, &id, "contact", false).await?);
    }
    let settings = settings_of(db, &place, false).await?;
    let days = expiry_days_of(&settings);
    let given_expiry = s(&input, "expiresOn");
    if given_expiry.is_none() && days.is_none() {
        return Err(invalid("expiresOn", "Give the day the estimate expires on, or set how many days estimates last in the invoice settings.").into());
    }
    let now_day = today(ctx.now());
    let expires_on = given_expiry.unwrap_or_else(|| day_after(&now_day, days.unwrap_or(0)));
    if expires_on < now_day {
        return Err(invalid("expiresOn", format!("The expiry date {expires_on} is in the past.")).into());
    }
    let buyer = contact_buyer(db, &place, contacts.first().and_then(|c| s(c, "id")).as_deref()).await?;
    let book = tax_book(db, &place, TaxBookOptions { settings: None, deps: Some(&deps), payment_account_id: None, automatic: None }).await?;
    let priced = price_lines(db, &place, arr(&input, "lines"), &buyer, &book, "lines", None, None).await?;
    let id = madops_base::ids::new_id();
    let title = match get(&input, "title") {
        Value::Null => estimate_title(&settings),
        t => t.as_str().filter(|t| !t.is_empty()).map(str::to_owned),
    };
    let terms = match get(&input, "terms") {
        Value::Null => estimate_terms(&settings),
        t => t.as_str().filter(|t| !madops_base::shared::js::trim(t).is_empty()).map(str::to_owned),
    };
    let number = next_number(db, &place, "estimate", Some(&estimate_prefix(&settings))).await?;
    db.execute(
        "INSERT INTO payments.estimates (sub_account_id, account_id, id, number, state, lines, currency, total_micros, expires_on, convert_to_invoice, recipients, title, terms, created_at)
         VALUES ($1, $2, $3, $4, 'draft', $5, $6, $7, $8, $9, $10, $11, $12, clock_timestamp())",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            id.as_str(),
            number.as_str(),
            stringify(&priced.lines_json()),
            priced.currency.as_str(),
            priced.total,
            expires_on.as_str(),
            b(&input, "convertToInvoice"),
            stringify(&Value::Array(contacts.iter().map(|c| json!({ "contactId": get(c, "id") })).collect())),
            title,
            terms
        ],
    )
    .await?;
    log_row(&ctx, "estimate", &RowPlace::from(&place), &id, None).await?;
    Ok(estimate_out(&page_links(&deps, &place).await?, &estimate_row(&ctx, &place, &id).await?, ctx.now()))
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let asked_contacts: Option<Vec<String>> = get(&input, "contactIds").as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect());
    let row = taken_estimate(&ctx, &place, &st(&input, "id"), asked_contacts.as_deref().unwrap_or_default()).await?;
    let recipients: Vec<String> = arr(&row, "recipients").iter().map(|r| st(r, "contactId")).collect();
    for r in &recipients {
        visible_contact_or_missing(&ctx, &place, r, "contact", false).await?;
    }
    let state = st(&row, "state");
    if state == "accepted" || state == "declined" {
        return Err(invalid("id", format!("This estimate was already {state}, so it stays as it was answered.")).into());
    }
    let contact_ids = match &asked_contacts {
        None => recipients.clone(),
        Some(ids) => unique(ids.iter().cloned()),
    };
    for id in &contact_ids {
        if !recipients.contains(id) {
            visible_contact_or_missing(&ctx, &place, id, "contact", false).await?;
        }
    }
    let row_expiry = day(get(&row, "expires_on"));
    let expires_on = s(&input, "expiresOn").unwrap_or_else(|| row_expiry.clone());
    if !get(&input, "expiresOn").is_null() && expires_on < today(ctx.now()) {
        return Err(invalid("expiresOn", format!("The expiry date {expires_on} is in the past.")).into());
    }
    let convert = if get(&input, "convertToInvoice").is_null() { b(&row, "convert_to_invoice") } else { b(&input, "convertToInvoice") };
    let title = match input.get("title") {
        None => s(&row, "title"),
        Some(t) => t.as_str().filter(|t| !t.is_empty()).map(str::to_owned),
    };
    let terms = match input.get("terms") {
        None => s(&row, "terms"),
        Some(t) => t.as_str().filter(|t| !madops_base::shared::js::trim(t).is_empty()).map(str::to_owned),
    };
    let contact_for = contact_ids.first().cloned().or_else(|| recipients.first().cloned()).unwrap_or_default();
    let given_lines = get(&input, "lines").as_array().cloned();
    let priced = draft_lines(
        &ctx,
        &deps,
        &place,
        DraftSale { contact_id: &contact_for, payment_account_id: None, automatic_tax: None, discount: None },
        given_lines.as_deref(),
        "An estimate",
        arr(&row, "lines"),
        Some(&st(&row, "currency")),
    )
    .await?;
    let same_recipients = same_value(&json!(contact_ids), &json!(recipients));
    if same_lines(priced.as_ref(), arr(&row, "lines"))
        && expires_on == row_expiry
        && convert == b(&row, "convert_to_invoice")
        && same_recipients
        && title == s(&row, "title")
        && terms == s(&row, "terms")
    {
        return Ok(kept(&ctx, estimate_out(&page_links(&deps, &place).await?, &row, ctx.now())));
    }
    let row_id = st(&row, "id");
    let (lines, currency, total): (String, String, Param) = match &priced {
        Some(p) => (stringify(&p.lines_json()), p.currency.clone(), Param::from(p.total)),
        None => (stringify(get(&row, "lines")), st(&row, "currency"), Param::from(st(&row, "total_micros"))),
    };
    change_draft(
        &ctx,
        "estimate",
        &place,
        &row_id,
        vec![
            ("lines", Param::from(lines)),
            ("currency", Param::from(currency)),
            ("total_micros", total),
            ("expires_on", Param::from(expires_on)),
            ("convert_to_invoice", Param::from(convert)),
            ("title", Param::from(title)),
            ("terms", Param::from(terms)),
            ("recipients", Param::from(stringify(&Value::Array(contact_ids.iter().map(|c| json!({ "contactId": c })).collect())))),
            ("recipient_tokens", Param::from(token_column(&tokens_by_contact(&row)))),
        ],
    )
    .await?;
    Ok(estimate_out(&page_links(&deps, &place).await?, &estimate_row(&ctx, &place, &row_id).await?, ctx.now()))
}

async fn send(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let row = taken_estimate(&ctx, &place, &st(&input, "id"), &[]).await?;
    let state = st(&row, "state");
    if state == "accepted" || state == "declined" {
        return Err(invalid("id", format!("This estimate was already {state}.")).into());
    }
    let mut contacts: Vec<Value> = Vec::new();
    for r in arr(&row, "recipients") {
        contacts.push(visible_contact_or_missing(&ctx, &place, &st(r, "contactId"), "contact", false).await?);
    }
    let mut picks: Vec<(String, Option<String>, Option<String>)> = Vec::new();
    for (i, pick) in arr(&input, "to").iter().enumerate() {
        let contact_id = st(pick, "contactId");
        if !contacts.iter().any(|c| st(c, "id") == contact_id) {
            return Err(invalid(format!("to.{i}.contactId"), "This Contact is not a recipient of this estimate.").into());
        }
        if picks.iter().any(|(c, _, _)| *c == contact_id) {
            return Err(invalid(format!("to.{i}.contactId"), "This Contact is named twice.").into());
        }
        let email = match s(pick, "email") {
            Some(asked) => Some(chosen_address(&ctx, &place, &contact_id, "email", &asked, &format!("to.{i}.email")).await?),
            None => None,
        };
        let phone = match s(pick, "phone") {
            Some(asked) => Some(chosen_address(&ctx, &place, &contact_id, "sms", &asked, &format!("to.{i}.phone")).await?),
            None => None,
        };
        picks.push((contact_id, email, phone));
    }
    let address_of = |c: &Value, channel: &str| -> Option<String> {
        let cid = st(c, "id");
        let picked = picks.iter().find(|(p, _, _)| *p == cid).and_then(|(_, email, phone)| if channel == "sms" { phone.clone() } else { email.clone() });
        picked.or_else(|| s(c, if channel == "sms" { "phone" } else { "email" })).filter(|v| !v.is_empty())
    };
    let mut tokens = tokens_by_contact(&row);
    let recipients: Vec<(String, String)> = recipient_tokens(&row).into_iter().map(|(c, t)| (c, t.unwrap_or_else(token))).collect();
    for (c, t) in &recipients {
        if let Some(slot) = tokens.iter_mut().find(|(k, _)| k == c) {
            slot.1 = t.clone();
        } else {
            tokens.push((c.clone(), t.clone()));
        }
    }
    let links = page_links(&deps, &place).await?;
    for (_, t) in &recipients {
        add_public_token(db, &NewPublicToken { kind: "payments.estimate".into(), value: Some(t.clone()), expires_at: None, uuid: false }).await?;
    }
    let number = st(&row, "number");
    let amount = format(n(&row, "total_micros"), &st(&row, "currency"));
    let business = crate::card_link_store::business_name(db, &place).await?;
    let subject = if business.is_empty() { format!("Estimate {number} for {amount}") } else { format!("Estimate {number} from {business}") };
    let text_of = |url: &str| format!("Estimate {number} for {amount} is ready. See it and answer here: {url}");
    let channels: Vec<String> = arr(&input, "channels").iter().filter_map(|c| c.as_str().map(str::to_owned)).collect();
    if channels.iter().any(|c| c == "sms") {
        let texts: Vec<Text> = recipients
            .iter()
            .enumerate()
            .filter_map(|(i, (_, t))| {
                let c = contacts.get(i)?;
                let phone = address_of(c, "sms")?;
                Some(Text { contact_id: st(c, "id"), to: Some(phone), body: text_of(&links.estimate(t)) })
            })
            .collect();
        price_texts(&ctx, &texts).await?;
    }
    let mut results: Vec<Value> = Vec::new();
    for (i, (_, t)) in recipients.iter().enumerate() {
        let Some(c) = contacts.get(i) else { continue };
        let url = links.estimate(t);
        let cid = st(c, "id");
        for channel in each_once(&channels) {
            let Some(to) = address_of(c, &channel) else {
                let name = s(c, "name").filter(|n| !n.is_empty()).unwrap_or_else(|| "A recipient".to_owned());
                results.push(json!({ "channel": channel, "contactId": cid, "sent": false, "reason": format!("{name} has no {}.", if channel == "sms" { "phone" } else { "email" }) }));
                continue;
            };
            let sent = send_to_contact(
                &ctx,
                Message {
                    contact_id: cid.clone(),
                    channel: channel.clone(),
                    to: Some(to),
                    subject: subject.clone(),
                    body: text_of(&url),
                    key: Some(format!("{cid}:{channel}")),
                    email: None,
                    action: Some(("See the estimate".to_owned(), url.clone())),
                },
            )
            .await?;
            results.push(json!({ "channel": channel, "contactId": cid, "sent": sent.sent, "reason": sent.reason, "stored": sent.stored, "messageId": sent.message_id }));
        }
    }
    if !results.iter().any(|r| r["sent"] == json!(true)) {
        let reasons: Vec<String> = results.iter().map(|r| r["reason"].as_str().unwrap_or_default().to_owned()).collect();
        return Err(invalid("channels", format!("The estimate was not sent: {}", reasons.join(" "))).into());
    }
    let row_place = RowPlace::from(&place);
    let row_id = st(&row, "id");
    let before = snap(db, "estimate", &row_place, &row_id, false).await?;
    db.execute(
        "UPDATE payments.estimates SET state = 'sent', recipients = $4, recipient_tokens = $5, sent_at = clock_timestamp(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            row_id.as_str(),
            stringify(&Value::Array(recipients.iter().map(|(c, _)| json!({ "contactId": c })).collect())),
            token_column(&tokens)
        ],
    )
    .await?;
    log_row(&ctx, "estimate", &row_place, &row_id, before.as_ref()).await?;
    if state == "draft" {
        let sent_to = unique(results.iter().filter(|r| r["sent"] == json!(true)).map(|r| r["contactId"].as_str().unwrap_or_default().to_owned()));
        for contact_id in sent_to {
            estimate_event(&ctx, "payments.estimate.sent", &row, &contact_id);
        }
    }
    Ok(json!({ "estimate": estimate_out(&page_links(&deps, &place).await?, &estimate_row(&ctx, &place, &row_id).await?, ctx.now()), "results": results }))
}

async fn respond(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let asked_token = st(&input, "token");
    let found = sql_one(
        db,
        &format!("SELECT id FROM payments.estimates WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL AND {HAS_TOKEN}"),
        params![place.sub_account_id.as_str(), place.account_id.as_str(), asked_token.as_str()],
    )
    .await?
    .ok_or_else(not_found)?;
    let row = taken_estimate(&ctx, &place, &st(&found, "id"), &[]).await?;
    let Some((recipient, _)) = recipient_tokens(&row).into_iter().find(|(_, t)| t.as_deref() == Some(asked_token.as_str())) else { return Err(not_found().into()) };
    let decision = st(&input, "decision");
    let state = st(&row, "state");
    if state == if decision == "accept" { "accepted" } else { "declined" } {
        return Ok(kept(&ctx, theirs(estimate_out(&page_links(&deps, &place).await?, &row, ctx.now()), &recipient)));
    }
    if state == "accepted" || state == "declined" {
        return Err(invalid("token", format!("This estimate was already {state}.")).into());
    }
    let expiry = day(get(&row, "expires_on"));
    if expiry < today(ctx.now()) {
        return Err(invalid("token", format!("This estimate expired on {expiry}.")).into());
    }
    let row_place = RowPlace::from(&place);
    let row_id = st(&row, "id");
    let before = snap(db, "estimate", &row_place, &row_id, false).await?;
    if decision == "decline" {
        db.execute(
            "UPDATE payments.estimates SET state = 'declined', answered_by = $4, decline_reason = $5, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str(), recipient.as_str(), s(&input, "reason")],
        )
        .await?;
    } else {
        let chosen: IndexSet<&str> = arr(&input, "optionalLineIds").iter().filter_map(Value::as_str).collect();
        for (i, id) in chosen.iter().enumerate() {
            if !arr(&row, "lines").iter().any(|l| get(l, "id").as_str() == Some(*id) && b(l, "optional")) {
                return Err(invalid(format!("optionalLineIds.{i}"), "That is not one of the estimate's optional lines.").into());
            }
        }
        let lines: Vec<Value> = arr(&row, "lines")
            .iter()
            .map(|l| {
                if b(l, "optional") {
                    let mut line = l.clone();
                    line["chosen"] = json!(chosen.contains(get(l, "id").as_str().unwrap_or_default()));
                    line
                } else {
                    l.clone()
                }
            })
            .collect();
        let priced = totals(&lines, &st(&row, "currency"))?;
        let mut invoice_id = s(&row, "invoice_id");
        if b(&row, "convert_to_invoice") && invoice_id.is_none() {
            invoice_id = Some(st(&estimate_invoice(&ctx, &deps, &place, &row, &recipient, &lines, true).await?, "id"));
        }
        db.execute(
            "UPDATE payments.estimates SET state = 'accepted', answered_by = $4, lines = $5, total_micros = $6, invoice_id = $7, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str(), recipient.as_str(), stringify(&Value::Array(lines)), priced.total, invoice_id],
        )
        .await?;
    }
    log_row(&ctx, "estimate", &row_place, &row_id, before.as_ref()).await?;
    let answered = estimate_row(&ctx, &place, &row_id).await?;
    estimate_event(&ctx, if decision == "accept" { "payments.estimate.accepted" } else { "payments.estimate.declined" }, &answered, &recipient);
    Ok(theirs(estimate_out(&page_links(&deps, &place).await?, &answered, ctx.now()), &recipient))
}

async fn by_token(db: &madops_base::db::Db, place: &Place, token: &str) -> Result<Option<(Value, String)>, Error> {
    let row = sql_one(
        db,
        &format!("SELECT * FROM payments.estimates WHERE sub_account_id = $1 AND account_id = $2 AND state <> 'draft' AND deleted_at IS NULL AND {HAS_TOKEN}"),
        params![place.sub_account_id.as_str(), place.account_id.as_str(), token],
    )
    .await?;
    Ok(row.and_then(|row| {
        let recipient = recipient_tokens(&row).into_iter().find(|(_, t)| t.as_deref() == Some(token)).map(|(c, _)| c)?;
        Some((row, recipient))
    }))
}

async fn estimate_page(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let (row, recipient) = by_token(db, &place, &st(&input, "token")).await?.ok_or_else(not_found)?;
    let currency = st(&row, "currency");
    let counted = totals(arr(&row, "lines"), &currency)?;
    let answered_by = s(&row, "answered_by").map(|a| if a == recipient { "you" } else { "another-recipient" });
    let invoice_made = match (answered_by, s(&row, "invoice_id")) {
        (Some("you"), Some(invoice_id)) => invoice_row(db, &place, &invoice_id, false).await?,
        _ => None,
    };
    let money = |micros: i64| json!({ "amountMicros": micros, "currency": currency });
    let lines: Vec<Value> = arr(&row, "lines")
        .iter()
        .map(|l| {
            let out = line_out(l, &currency);
            json!({
                "id": out["id"],
                "description": out["description"],
                "quantity": out["quantity"],
                "unitAmount": out["unitAmount"],
                "discount": out["discount"],
                "tax": out["tax"],
                "total": out["total"],
                "optional": out["optional"],
                "chosen": !b(l, "optional") || get(l, "chosen") == &json!(true),
            })
        })
        .collect();
    let pay_url = match &invoice_made {
        Some(inv) if st(inv, "state") != "draft" => Some(page_links(&deps, &place).await?.invoice(&st(inv, "pay_token"))),
        _ => None,
    };
    Ok(json!({
        "business": business_name(db, &place).await?,
        "businessLogoUrl": business_logo(&ctx, db, &place).await?,
        "theme": checkout_theme(db, &place).await?,
        "estimate": {
            "number": get(&row, "number"),
            "status": estimate_status(&row, ctx.now()),
            "currency": currency,
            "lines": lines,
            "subtotal": money(counted.subtotal + counted.discount),
            "tax": money(counted.tax),
            "total": money(counted.total),
            "expiresOn": day(get(&row, "expires_on")),
            "convertToInvoice": get(&row, "convert_to_invoice"),
            "title": get(&row, "title"),
            "terms": get(&row, "terms"),
            "answeredBy": answered_by,
            "declineReason": if answered_by == Some("you") { get(&row, "decline_reason").clone() } else { Value::Null },
        },
        "payUrl": pay_url,
    }))
}

async fn estimate_page_view(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let (row, recipient) = by_token(db, &place, &st(&input, "token")).await?.ok_or_else(not_found)?;
    let now = iso_ms(ctx.now());
    let marked = sql_one(
        db,
        "UPDATE payments.estimates SET viewed_events = viewed_events || jsonb_build_object($5::text, $4::text)
          WHERE sub_account_id = $1 AND account_id = $2 AND id = $3
            AND (viewed_events ->> $5::text IS NULL OR (viewed_events ->> $5::text)::timestamptz <= $4::timestamptz - interval '24 hours')
          RETURNING id",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), st(&row, "id"), now.as_str(), recipient.as_str()],
    )
    .await?;
    if marked.is_none() {
        return Ok(kept(&ctx, json!({ "counted": false })));
    }
    estimate_event(&ctx, "payments.estimate.viewed", &row, &recipient);
    Ok(json!({ "counted": true }))
}

fn estimate_status_schema() -> z::Schema {
    z::enumeration(&["draft", "sent", "accepted", "declined", "expired"])
}

fn page_line() -> z::Schema {
    invoice_line().pick(&["id", "description", "quantity", "unitAmount", "discount", "tax", "total", "optional"]).extend([("chosen", z::boolean())])
}

pub fn tools() -> Vec<Tool> {
    let sms_spends = || Spends {
        estimate: Arc::new(|input: &Value, price| {
            let texts = i64::from(get(input, "channels").as_array().is_some_and(|a| a.iter().any(|c| c == "sms")));
            texts_estimate(price, texts, "Texts through conversations.send")
        }),
        reserve: None,
        when_refused: None,
        named: None,
    };
    vec![
        pay_tool(
            RoleAction::Create,
            Tool {
                name: "payments.estimates.create",
                title: "Draft an estimate",
                description: "Drafts an estimate for one or more Contacts, with lines priced as an invoice would be (optional lines the recipient may tick), an expiry date (left out: as many days from today as the invoice settings' expiryDays say), whether accepting makes an invoice, and its title and terms (left out: what the invoice settings start estimates with), which its recipients' page shows.",
                input: z::object([
                    ("contactIds", z::array(id()).min(1)),
                    ("lines", z::array(line_input()).min(1)),
                    ("expiresOn", local_date().optional()),
                    ("convertToInvoice", z::boolean().default(json!(false))),
                    ("title", z::string().trim().max(100).optional()),
                    ("terms", z::string().max(20_000).optional()),
                ]),
                output: estimate(),
                bearer: answer_links(),
                tables: vec!["payments.estimates", "payments.sequences"],
                action_class: ActionClass::Reversible,
                examples: vec![json!({ "contactIds": [EXAMPLE_ID], "lines": [{ "description": "Setup", "unitAmount": usd(100.0), "quantity": 1 }], "expiresOn": "2099-01-01" })],
                handler: handler(create),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.estimates.get",
                title: "Read an estimate",
                description: "One estimate by its id, with its status, lines, total, expiry, recipients and the invoice it became. One any of whose recipients a Role limited to assigned Records may not see is not found.",
                input: z::object([("id", id())]),
                output: estimate(),
                bearer: answer_links(),
                tables: vec![],
                action_class: ActionClass::Read,
                examples: vec![json!({ "id": EXAMPLE_ID })],
                handler: handler(get_estimate),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.estimates.update",
                title: "Change an estimate",
                description: "Changes an estimate no one has answered yet, as a draft invoice is changed: lines given replace its lines (a line kept names its id), and its recipients, expiry date, whether accepting makes an invoice, and its title and terms (null for none). An accepted or declined estimate stays as it was answered.",
                input: z::object([
                    ("id", id()),
                    ("lines", z::array(draft_line()).optional()),
                    ("contactIds", z::array(id()).min(1).optional()),
                    ("expiresOn", local_date().optional()),
                    ("convertToInvoice", z::boolean().optional()),
                    ("title", z::string().trim().max(100).nullable().optional()),
                    ("terms", z::string().max(20_000).nullable().optional()),
                ]),
                output: estimate(),
                bearer: answer_links(),
                tables: vec!["payments.estimates"],
                action_class: ActionClass::Reversible,
                examples: vec![json!({ "id": EXAMPLE_ID, "expiresOn": "2099-01-01" })],
                handler: handler(update),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Create,
            Tool {
                name: "payments.estimates.convert",
                title: "Make an invoice from an estimate",
                description: "Makes a draft invoice from an estimate, for the recipient who accepted it, else the one named (contactId), else its first: its lines as the estimate priced them, an optional line only when the recipient chose it. The estimate keeps the invoice (invoiceId), so asking again answers the same invoice, and a recipient who accepts later gets no second one. A declined estimate makes none. Nothing goes to the Contact until payments.invoices.send sends it.",
                input: z::object([("id", id()), ("contactId", id().optional())]),
                output: z::object([("estimate", estimate()), ("invoice", invoice())]),
                bearer: Some((vec!["estimate.recipients.url"], RoleAction::Send)),
                tables: vec!["payments.estimates", "payments.invoices", "payments.sequences"],
                action_class: ActionClass::Reversible,
                examples: vec![json!({ "id": EXAMPLE_ID })],
                handler: handler(convert),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Send,
            Tool {
                name: "payments.estimates.send",
                title: "Send an estimate",
                description: "Sends an estimate to each of its recipients by email or SMS, each with their own page to accept or decline it, through conversations.send.",
                input: z::object([
                    ("id", id()),
                    ("channels", z::array(channel()).min(1).default(json!(["email"]))),
                    (
                        "to",
                        z::array(z::object([("contactId", id()), ("email", z::string().trim().min(1).max(320).optional()), ("phone", z::string().trim().min(1).max(64).optional())]))
                            .max(200)
                            .optional()
                            .describe("For a recipient, another of their own email addresses or phone numbers (from contacts.get) to send to instead of their primary one."),
                    ),
                ]),
                output: z::object([("estimate", estimate()), ("results", z::array(send_result().extend([("contactId", id())])))]),
                bearer: Some((vec!["estimate.recipients.url"], RoleAction::Send)),
                tables: vec!["payments.estimates"],
                action_class: ActionClass::Irreversible,
                includes: vec![SEND_MESSAGE, SMS_ESTIMATE],
                spends: Some(sms_spends()),
                examples: vec![json!({ "id": EXAMPLE_ID, "channels": ["email"] })],
                handler: handler(send),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Create,
            Tool {
                name: "payments.estimates.respond",
                title: "Accept or decline an estimate",
                description: "A recipient accepts (ticking the optional lines they want) or declines with a reason, on their own page. The first answer wins; accepting can make an invoice with the lines chosen. It answers the estimate as that recipient sees it: their own line among the recipients, and who answered and why only when it was them.",
                input: z::object([("token", z::string()), ("decision", z::enumeration(&["accept", "decline"])), ("optionalLineIds", z::array(id()).optional()), ("reason", z::string().optional())]),
                output: estimate(),
                bearer: answer_links(),
                tables: vec!["payments.estimates", "payments.invoices", "payments.sequences"],
                action_class: ActionClass::Irreversible,
                principals: staff_and_visitors(),
                visitor: Some(visitor_on("payments.estimate", "token")),
                examples: vec![json!({ "token": "estimate-token", "decision": "decline", "reason": "Too expensive" })],
                handler: handler(respond),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.estimate-pages.get",
                visitor: Some(visitor_page_on("payments.estimate", "token")),
                title: "Open an estimate's page",
                description: "What an estimate recipient's own page (their link, by the token at its end) shows: who sends it, its number and title, lines (the optional ones the recipient may tick, and which were chosen once it is accepted), totals, its terms, status and expiry date, whether accepting makes an invoice, whether this recipient or another answered it, this recipient's own reason when they declined it, and, once they accepted it and its invoice was sent, that invoice's pay page (payUrl). The recipient answers with payments.estimates.respond. A draft, an unknown token or another place's estimate is not found.",
                input: z::object([("token", z::string().min(1))]),
                output: z::object([
                    ("business", z::string()),
                    ("businessLogoUrl", business_logo_schema()),
                    ("theme", checkout_theme_schema()),
                    (
                        "estimate",
                        z::object([
                            ("number", z::string()),
                            ("status", estimate_status_schema()),
                            ("currency", currency()),
                            ("lines", z::array(page_line())),
                            ("subtotal", money_schema()),
                            ("tax", money_schema()),
                            ("total", money_schema()),
                            ("expiresOn", local_date()),
                            ("convertToInvoice", z::boolean()),
                            ("title", z::string().nullable()),
                            ("terms", z::string().nullable()),
                            ("answeredBy", z::enumeration(&["you", "another-recipient"]).nullable()),
                            ("declineReason", z::string().nullable()),
                        ]),
                    ),
                    ("payUrl", z::string().nullable()),
                ]),
                tables: vec![],
                action_class: ActionClass::Read,
                principals: staff_and_visitors(),
                examples: vec![json!({ "token": "estimate-token" })],
                handler: handler(estimate_page),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.estimate-pages.view",
                visitor: Some(visitor_on("payments.estimate", "token")),
                title: "Count a view of an estimate's page",
                description: "A recipient opened their page of a sent estimate (by the token at the end of their link): raises payments.estimate.viewed on their Contact for workflows, at most once a day for each recipient, and answers whether this view counted. Only a recipient's own link counts; a draft, an unknown token or another place's estimate is not found.",
                input: z::object([("token", z::string().min(1))]),
                output: z::object([("counted", z::boolean())]),
                tables: vec!["payments.estimates"],
                action_class: ActionClass::Irreversible,
                undo: UndoRule::none("A view is kept as it happened."),
                principals: vec![PrincipalKind::Visitor],
                examples: vec![json!({ "token": "estimate-token" })],
                handler: handler(estimate_page_view),
                ..Tool::default()
            },
        ),
    ]
}
