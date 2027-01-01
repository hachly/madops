// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::attention::fix_page;
use madops_base::context::{Ctx, kept};
use madops_base::db::Param;
use madops_base::error::{Error, ToolError};
use madops_base::json::{iso_ms, same_value, stringify};
use madops_base::kit::{NewPublicToken, add_public_token, bearer_text};
use madops_base::params;
use madops_base::record::country::place_language;
use madops_base::record::{Place, contact_news, place_today, place_zone};
use madops_base::shared::money::format;
use madops_base::shared::words::{money_said, words};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, RoleAction, Spends, TakesAway, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::card_link_store::business_name;
use crate::checkout_theme::{business_logo, business_logo_schema, page_theme_schema, page_theme};
use crate::common::{
    MODULE, Message, PageLinks, RowPlace, SEND_MESSAGE, SMS_ESTIMATE, SentLink, Text, call_error, changed_since_shown, chosen_address, db_of, each_once, invalid, link_mark, links_gone, lock_under, log_row, methods_of, next_number, not_found, page_links, pay_tool, place_of, price_texts, sales_account,
    send_to_contact, settings_of, snap, sql_one, staff_and_visitors, take_referenced, texts_estimate, visitor_on, visitor_page_on,
};
use crate::deps::{Deps, deps};
use crate::drafts::{DraftSale, change_draft, draft_line, draft_lines, same_lines};
use crate::invoice_terms::{discount_given, discount_input, discount_off, discount_out, discount_stored, in_currency, parts_json, parts_of, parts_stored};
use crate::invoicing::{business_details, business_details_schema, due_days_of, estimate_prefix, estimate_terms, estimate_title, expiry_days_of, partial_allowed};
use crate::manual_methods::{offered_manual_methods, payable_on_or_by_hand};
use crate::pricing::{Priced, choose, counts, least, one_picked, paid_once, price_lines, several_to_pick, taken, totals};
use crate::schemas::{EXAMPLE_ID, channel, currency, deposit, estimate, estimate_status as estimate_status_schema, id, invoice, invoice_line, line_input, local_date, money_schema, pick_one, send_result, usd};
use crate::store::{due_of, invoice_out, invoice_row, line_out};
use crate::tax::{TaxBookOptions, contact_buyer, tax_book};
use crate::tools::invoices::{insert_invoice, invoice_not_accepted_key, keep_dunning, kept_lines, linked_opportunity, opportunity_after, sent_channels, version_seen, visible_contact_or_missing};
use crate::tools::sales::seen;
use crate::util::{arr, b, day, filled, get, iso, ms_of, n, opt_i64, s, st, unique};

const DAY_MS: i64 = 86_400_000;
const HAS_TOKEN: &str = "(recipient_tokens @> jsonb_build_array(jsonb_build_object('token', $3::text)) OR recipients @> jsonb_build_array(jsonb_build_object('token', $3::text)))";

fn sent_links(e: &Value) -> Vec<SentLink> {
    let mut out: Vec<SentLink> = Vec::new();
    for t in arr(e, "recipient_tokens").iter().chain(arr(e, "recipients")) {
        let Some(token) = get(t, "token").as_str() else { continue };
        let went = get(t, "to").as_array().map(|to| to.iter().filter_map(|w| w.as_str().map(str::to_owned)).collect());
        let link = SentLink { contact_id: st(t, "contactId"), token: token.to_owned(), went };
        match out.iter_mut().find(|l| l.contact_id == link.contact_id) {
            Some(slot) => *slot = link,
            None => out.push(link),
        }
    }
    out
}

fn token_column(links: &[SentLink]) -> String {
    stringify(&Value::Array(links.iter().map(|l| json!({ "contactId": l.contact_id, "token": l.token, "to": l.went })).collect()))
}

fn recipient_tokens(e: &Value) -> Vec<(String, Option<String>)> {
    let links = sent_links(e);
    arr(e, "recipients")
        .iter()
        .map(|r| {
            let contact = st(r, "contactId");
            let token = links.iter().find(|l| l.contact_id == contact).map(|l| l.token.clone());
            (contact, token)
        })
        .collect()
}

pub async fn end_links(db: &madops_base::db::Db, place: &Place, estimates: &mut [Value]) -> Result<(), Error> {
    let open: Vec<SentLink> = estimates.iter().filter(|e| st(e, "state") == "sent").flat_map(sent_links).collect();
    let gone = links_gone(db, place, &open).await?;
    if gone.is_empty() {
        return Ok(());
    }
    for e in estimates.iter_mut() {
        if let Some(links) = e.get_mut("recipient_tokens").and_then(Value::as_array_mut) {
            links.retain(|l| !gone.contains(&st(l, "token")));
        }
    }
    Ok(())
}

async fn with_open_links(db: &madops_base::db::Db, place: &Place, row: Option<Value>) -> Result<Option<Value>, Error> {
    let mut rows: Vec<Value> = row.into_iter().collect();
    end_links(db, place, &mut rows).await?;
    Ok(rows.pop())
}

fn estimate_event(ctx: &Ctx, type_: &str, row: &Value, contact_id: &str) {
    let mut product_ids = unique(arr(row, "lines").iter().filter(|l| !get(l, "productId").is_null() && (!b(l, "optional") || get(l, "chosen") == &json!(true))).map(|l| st(l, "productId")));
    product_ids.sort();
    let id = st(row, "id");
    let total = s(row, "total_micros").and_then(|t| t.parse::<f64>().ok()).unwrap_or_else(|| n(row, "total_micros") as f64);
    let mut data = json!({ "estimateId": id, "contactId": contact_id, "opportunityId": get(row, "opportunity_id"), "amount": if total.fract() == 0.0 { json!(total as i64) } else { json!(total) }, "currency": get(row, "currency"), "productIds": product_ids });
    if let Some(did) = type_.strip_prefix("payments.estimate.").filter(|did| matches!(*did, "accepted" | "declined")) {
        let amount = madops_base::shared::money::format(total as i64, &st(row, "currency"));
        data["attention"] = contact_news(MODULE, contact_id, format!("{{about}} {did} estimate {}", st(row, "number")), amount, Some(["estimate", &id, "payments.estimates.send"]));
    }
    crate::common::record_event(
        ctx,
        type_,
        None,
        "estimate",
        &id,
        data,
    );
}

fn withdrawn(e: &Value) -> bool {
    !get(e, "withdrawn_at").is_null()
}

fn estimate_status(e: &Value, today: &str) -> String {
    let state = st(e, "state");
    if withdrawn(e) {
        return "withdrawn".to_owned();
    }
    let expired = (state == "sent" || state == "draft") && day(get(e, "expires_on")).as_str() < today;
    if expired { "expired".to_owned() } else { state }
}

fn theirs(mut out: Value, contact_id: &str) -> Value {
    let own = out["answeredBy"].as_str() == Some(contact_id);
    let recipients: Vec<Value> = out["recipients"].as_array().cloned().unwrap_or_default().into_iter().filter(|r| r["contactId"].as_str() == Some(contact_id)).collect();
    out["recipients"] = Value::Array(recipients);
    if !own {
        out["answeredBy"] = Value::Null;
        out["answeredAt"] = Value::Null;
        out["declineReason"] = Value::Null;
    }
    out
}

fn answer_links() -> Option<(Vec<&'static str>, RoleAction)> {
    Some((vec!["recipients.url"], RoleAction::Send))
}

fn answered(e: &Value) -> bool {
    ["accepted", "declined"].contains(&st(e, "state").as_str())
}

pub fn estimate_out(links: &PageLinks, e: &Value, today: &str) -> Value {
    let currency = st(e, "currency");
    let from = least(arr(e, "lines"));
    let created = iso(get(e, "created_at"));
    json!({
        "id": get(e, "id"),
        "number": get(e, "number"),
        "version": n(e, "version"),
        "status": estimate_status(e, today),
        "lines": arr(e, "lines")
            .iter()
            .map(|l| {
                let mut out = line_out(l, &currency);
                out["chosen"] = json!(counts(l));
                out["pickOne"] = json!(b(l, "pickOne"));
                out
            })
            .collect::<Vec<_>>(),
        "total": { "amountMicros": n(e, "total_micros"), "currency": currency },
        "startsFrom": if from.depends && !answered(e) { json!({ "amountMicros": from.micros, "currency": currency }) } else { Value::Null },
        "expiresOn": day(get(e, "expires_on")),
        "convertToInvoice": get(e, "convert_to_invoice"),
        "deposit": deposit_out(e, get(get(e, "deposit"), "restDueOn")),
        "opportunityId": get(e, "opportunity_id"),
        "title": get(e, "title"),
        "terms": get(e, "terms"),
        "recipients": recipient_tokens(e).into_iter().map(|(c, t)| json!({ "contactId": c, "url": t.map(|t| links.estimate(&t)) })).collect::<Vec<_>>(),
        "answeredBy": get(e, "answered_by"),
        "answeredAt": iso(get(e, "answered_at")),
        "declineReason": get(e, "decline_reason"),
        "invoiceId": get(e, "invoice_id"),
        "sentAt": iso(get(e, "sent_at")),
        "createdAt": if created.is_null() { json!("") } else { created },
    })
}

async fn estimate_row(ctx: &Ctx, place: &Place, id: &str) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let row = sql_one(
        db,
        "SELECT * FROM payments.estimates WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id],
    )
    .await?;
    with_open_links(db, place, row).await?.ok_or_else(|| not_found().into())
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

fn deposit_input() -> z::Schema {
    discount_input()
        .extend([("restDueOn", local_date().nullable().optional().describe("The day the rest is due. Left out or null: the invoice settings' due days after the customer accepts."))])
        .refine(|v| get(v, "amount").is_null() != get(v, "bps").is_null(), "Give an amount or bps, one of them.")
}

fn deposit_out(row: &Value, rest_due_on: &Value) -> Value {
    let mut out = discount_out(Some(get(row, "deposit")), &st(row, "currency"));
    if let Value::Object(deposit) = &mut out {
        deposit.insert("restDueOn".into(), rest_due_on.clone());
    }
    out
}

fn deposit_stored(given: Option<&Value>, before: &Value, today: &str, lines: &[Value], currency: &str) -> Result<Option<Value>, ToolError> {
    let Some(given) = given.filter(|g| !g.is_null()) else { return Ok(None) };
    if get(given, "bps").is_null() {
        let least = least(lines).micros;
        if !(1..=least).contains(&in_currency(get(given, "amount"), currency, "deposit.amount")?) {
            return Err(invalid("deposit.amount", format!("The deposit is more than nothing and at most the least this estimate can come to ({}).", money_said("en", least, currency))));
        }
    }
    let had = get(before, "restDueOn");
    let rest_due_on = given.get("restDueOn").unwrap_or(had);
    if rest_due_on != had && rest_due_on.as_str().is_some_and(|on| on < today) {
        return Err(invalid("deposit.restDueOn", "The day the rest is due is in the past."));
    }
    let mut stored = discount_stored(Some(given));
    if let (Some(Value::Object(deposit)), false) = (&mut stored, rest_due_on.is_null()) {
        deposit.insert("restDueOn".into(), rest_due_on.clone());
    }
    Ok(stored)
}

fn rest_due_on(row: &Value, accepted_on: &str, due_days: i64) -> String {
    match s(get(row, "deposit"), "restDueOn") {
        Some(on) => on.max(day_after(accepted_on, 1)),
        None => day_after(accepted_on, due_days.max(1)),
    }
}

fn deposit_split(row: &Value, total: i64, currency: &str, issued_on: &str, due_days: i64) -> Result<(String, Value), Error> {
    let due_on = day_after(issued_on, due_days);
    let Some(given) = discount_given(Some(get(row, "deposit"))) else { return Ok((due_on, Value::Null)) };
    let now = discount_off(&given, total, currency, "deposit")?;
    if now <= 0 {
        return Ok((due_on, Value::Null));
    }
    if now >= total {
        return Ok((issued_on.to_owned(), Value::Null));
    }
    let rest_on = rest_due_on(row, issued_on, due_days);
    let part = |on: &str, micros: i64| json!({ "dueOn": on, "amount": { "amountMicros": micros } });
    let parts = parts_stored(&[part(issued_on, now), part(&rest_on, total - now)], total, currency, issued_on, "deposit")?;
    Ok((rest_on, parts_json(&parts)))
}

async fn estimate_invoice(ctx: &Ctx, deps: &Deps, place: &Place, row: &Value, contact_id: &str, lines: &[Value], send: bool, draft: Option<&Value>) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let account = sales_account(db, place).await?;
    let settings = settings_of(db, place, false).await?;
    let chosen: Vec<Value> = taken(lines)
        .into_iter()
        .map(|mut line| {
            line["id"] = json!(madops_base::ids::new_id());
            line
        })
        .collect();
    let issued_on = place_today(db, place, ctx.now()).await?;
    let offered = methods_of(deps, account.as_ref()).await?;
    let methods: Vec<Value> = arr(get(&settings, "methods"), "invoices").iter().filter(|m| m.as_str().is_some_and(|m| offered.iter().any(|o| o == m))).cloned().collect();
    let currency = st(row, "currency");
    let priced = totals(&chosen, &currency)?;
    let (due_on, schedule) = deposit_split(row, priced.total, &currency, &issued_on, due_days_of(&settings))?;
    let by_hand = account.is_none() && !get(row, "deposit").is_null() && !offered_manual_methods(db, place).await?.is_empty();
    let sent = send && (account.is_some() || by_hand);
    let in_part = get(row, "deposit").is_null() && partial_allowed(&settings);
    if let Some(draft) = draft {
        let id = st(draft, "id");
        let mut columns = vec![
            ("contact_id", Param::from(contact_id)),
            ("opportunity_id", Param::from(s(row, "opportunity_id"))),
            ("lines", Param::from(stringify(&priced.lines_json()))),
            ("currency", Param::from(currency)),
            ("subtotal_micros", Param::from(priced.subtotal)),
            ("tax_micros", Param::from(priced.tax)),
            ("total_micros", Param::from(priced.total)),
            ("issued_on", Param::from(issued_on)),
            ("due_on", Param::from(due_on)),
            ("payment_schedule", Param::from((!schedule.is_null()).then(|| stringify(&schedule)))),
            ("allow_partial", Param::from(in_part)),
            ("methods", Param::from(&Value::Array(methods))),
            ("payment_account_id", Param::from(account.as_ref().and_then(|a| s(a, "id")))),
        ];
        if sent {
            payable_on_or_by_hand(db, place, account, "paymentAccountId").await?;
            let now = iso_ms(ctx.now());
            columns.extend([("state", Param::from("sent")), ("sent_at", Param::from(now.clone())), ("last_sent_at", Param::from(now)), ("sent_channels", Param::from(sent_channels(row, &[])))]);
        }
        change_draft(ctx, "invoice", place, &id, columns).await?;
        let made = invoice_row(db, place, &id, false).await?.ok_or_else(not_found)?;
        if sent {
            keep_dunning(ctx, place, &place_zone(db, place).await?, &made, true, true).await?;
        }
        return Ok(made);
    }
    let made = insert_invoice(
        ctx,
        place,
        &json!({
            "contactId": contact_id,
            "opportunityId": get(row, "opportunity_id"),
            "priced": priced_json(&priced),
            "issuedOn": issued_on,
            "dueOn": due_on,
            "paymentSchedule": schedule,
            "allowPartial": in_part,
            "methods": methods,
            "account": account.clone().unwrap_or(Value::Null),
            "kind": "estimate",
            "state": if sent { "sent" } else { "draft" },
            "sentChannels": if sent { get(row, "sent_channels").clone() } else { json!([]) },
            "estimateId": get(row, "id"),
        }),
    )
    .await?;
    if sent {
        keep_dunning(ctx, place, &place_zone(db, place).await?, &made, true, true).await?;
    }
    Ok(made)
}

async fn get_estimate(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let row = sql_one(
        db_of(&ctx)?,
        "SELECT * FROM payments.estimates WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), st(&input, "id")],
    )
    .await?;
    let row = with_open_links(db_of(&ctx)?, &place, row).await?.ok_or_else(not_found)?;
    let contacts: Vec<Option<String>> = arr(&row, "recipients").iter().map(|r| s(r, "contactId")).collect();
    let visible = seen(&ctx, &place, &contacts).await?;
    if !arr(&row, "recipients").iter().all(|r| visible.has(&st(r, "contactId"))) {
        return Err(not_found().into());
    }
    Ok(estimate_out(&page_links(&deps, &place).await?, &row, &place_today(db_of(&ctx)?, &place, ctx.now()).await?))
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
    let today = place_today(db, &place, ctx.now()).await?;
    let made = match s(&row, "invoice_id") {
        None => None,
        Some(invoice_id) => invoice_row(db, &place, &invoice_id, false).await?.filter(|i| st(i, "state") != "void"),
    };
    if let Some(made) = made {
        return Ok(kept(&ctx, json!({ "estimate": estimate_out(&links, &row, &today), "invoice": invoice_out(&links, &made, &today) })));
    }
    if withdrawn(&row) || st(&row, "state") == "declined" {
        return Err(invalid("id", format!("This estimate was {}, so it makes no invoice.", estimate_status(&row, &today))).into());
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
    if !arr(&row, "lines").iter().any(counts) {
        return Err(invalid("id", "None of this estimate's lines is chosen, so there is nothing to invoice.").into());
    }
    if !one_picked(arr(&row, "lines")) {
        return Err(invalid("id", "The customer has not picked one of this estimate's options yet, so it makes no invoice.").into());
    }
    let invoice_made = estimate_invoice(&ctx, &deps, &place, &row, &contact_id, arr(&row, "lines"), false, None).await?;
    let row_place = RowPlace::from(&place);
    let row_id = st(&row, "id");
    let before = snap(db, "estimate", &row_place, &row_id, false).await?;
    db.execute(
        "UPDATE payments.estimates SET invoice_id = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str(), st(&invoice_made, "id")],
    )
    .await?;
    log_row(&ctx, "estimate", &row_place, &row_id, before.as_ref()).await?;
    Ok(json!({ "estimate": estimate_out(&links, &estimate_row(&ctx, &place, &row_id).await?, &today), "invoice": invoice_out(&links, &invoice_made, &today) }))
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let ids: Vec<String> = arr(&input, "contactIds").iter().filter_map(|v| v.as_str().map(str::to_owned)).collect();
    take_referenced(&ctx, &place, &ids.iter().cloned().map(Some).chain([s(&input, "opportunityId")]).collect::<Vec<_>>(), &[]).await?;
    let mut contacts: Vec<Value> = Vec::new();
    for id in unique(ids) {
        contacts.push(visible_contact_or_missing(&ctx, &place, &id, "contact", false).await?);
    }
    let settings = settings_of(db, &place, false).await?;
    let now_day = place_today(db, &place, ctx.now()).await?;
    let expires_on = s(&input, "expiresOn").unwrap_or_else(|| day_after(&now_day, expiry_days_of(&settings)));
    if expires_on < now_day {
        return Err(invalid("expiresOn", format!("The expiry date {expires_on} is in the past.")).into());
    }
    let buyer = contact_buyer(db, &place, contacts.first().and_then(|c| s(c, "id")).as_deref()).await?;
    let book = tax_book(db, &place, TaxBookOptions { settings: None, deps: Some(&deps), payment_account_id: None, automatic: None }).await?;
    paid_once(db, &place, arr(&input, "lines"), "lines", "an estimate").await?;
    let priced = price_lines(db, &place, arr(&input, "lines"), &buyer, &book, "lines", None, None).await?;
    several_to_pick(&priced.lines, "lines")?;
    let deposit = deposit_stored(input.get("deposit"), &Value::Null, &now_day, &priced.lines, &priced.currency)?;
    let opportunity_id = filled(&input, "opportunityId");
    if let Some(opportunity_id) = &opportunity_id {
        linked_opportunity(&ctx, &place, opportunity_id, &contacts.iter().map(|c| st(c, "id")).collect::<Vec<_>>()).await?;
    }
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
        "INSERT INTO payments.estimates (sub_account_id, account_id, id, number, state, lines, currency, total_micros, expires_on, convert_to_invoice, recipients, title, terms, deposit, opportunity_id, created_at)
         VALUES ($1, $2, $3, $4, 'draft', $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, clock_timestamp())",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            id.as_str(),
            number.as_str(),
            stringify(&priced.lines_json()),
            priced.currency.as_str(),
            least(&priced.lines).micros,
            expires_on.as_str(),
            b(&input, "convertToInvoice") || deposit.is_some(),
            stringify(&Value::Array(contacts.iter().map(|c| json!({ "contactId": get(c, "id") })).collect())),
            title,
            terms,
            deposit.as_ref().map(stringify),
            opportunity_id
        ],
    )
    .await?;
    log_row(&ctx, "estimate", &RowPlace::from(&place), &id, None).await?;
    Ok(estimate_out(&page_links(&deps, &place).await?, &estimate_row(&ctx, &place, &id).await?, &now_day))
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let asked_contacts: Option<Vec<String>> = get(&input, "contactIds").as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect());
    let also: Vec<String> = asked_contacts.iter().flatten().cloned().chain(filled(&input, "opportunityId")).collect();
    let row = taken_estimate(&ctx, &place, &st(&input, "id"), &also).await?;
    let recipients: Vec<String> = arr(&row, "recipients").iter().map(|r| st(r, "contactId")).collect();
    for r in &recipients {
        visible_contact_or_missing(&ctx, &place, r, "contact", false).await?;
    }
    let state = st(&row, "state");
    let today = place_today(db_of(&ctx)?, &place, ctx.now()).await?;
    if state == "accepted" || state == "declined" {
        return Err(invalid("id", format!("This estimate was already {state}, so it stays as it was answered.")).into());
    }
    if withdrawn(&row) {
        return Err(invalid("id", "This estimate was withdrawn, so it stays as it is. Copy it to change it.").into());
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
    if !get(&input, "expiresOn").is_null() && expires_on < today {
        return Err(invalid("expiresOn", format!("The expiry date {expires_on} is in the past.")).into());
    }
    let row_opportunity = s(&row, "opportunity_id");
    let opportunity_id = opportunity_after(&ctx, &place, input.get("opportunityId"), row_opportunity.clone(), &recipients, &contact_ids).await?;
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
        DraftSale { contact_id: &contact_for, company_id: None, payment_account_id: None, automatic_tax: None, discount: None, sent: false },
        given_lines.as_deref(),
        "An estimate",
        arr(&row, "lines"),
        Some(&st(&row, "currency")),
    )
    .await?;
    if let Some(priced) = &priced {
        several_to_pick(&priced.lines, "lines")?;
    }
    let lines_now = priced.as_ref().map_or_else(|| arr(&row, "lines"), |p| p.lines.as_slice());
    let currency_now = priced.as_ref().map_or_else(|| st(&row, "currency"), |p| p.currency.clone());
    let deposit_asked = input.get("deposit").cloned().or_else(|| discount_given(Some(get(&row, "deposit"))));
    let deposit = deposit_stored(deposit_asked.as_ref(), get(&row, "deposit"), &today, lines_now, &currency_now)?;
    let convert = deposit.is_some() || if get(&input, "convertToInvoice").is_null() { b(&row, "convert_to_invoice") } else { b(&input, "convertToInvoice") };
    let same_recipients = same_value(&json!(contact_ids), &json!(recipients));
    let same_offer = same_lines(priced.as_ref(), arr(&row, "lines"))
        && currency_now == st(&row, "currency")
        && expires_on == row_expiry
        && convert == b(&row, "convert_to_invoice")
        && same_value(&json!(deposit), get(&row, "deposit"))
        && terms == s(&row, "terms");
    if same_offer && same_recipients && opportunity_id == row_opportunity && title == s(&row, "title") {
        return Ok(kept(&ctx, estimate_out(&page_links(&deps, &place).await?, &row, &today)));
    }
    let row_id = st(&row, "id");
    let (lines, total): (String, Param) = match &priced {
        Some(p) => (stringify(&p.lines_json()), Param::from(least(&p.lines).micros)),
        None => (stringify(get(&row, "lines")), Param::from(st(&row, "total_micros"))),
    };
    change_draft(
        &ctx,
        "estimate",
        &place,
        &row_id,
        vec![
            ("lines", Param::from(lines)),
            ("currency", Param::from(currency_now)),
            ("total_micros", total),
            ("expires_on", Param::from(expires_on)),
            ("convert_to_invoice", Param::from(convert)),
            ("title", Param::from(title)),
            ("terms", Param::from(terms)),
            ("deposit", Param::from(deposit.as_ref().map(stringify))),
            ("opportunity_id", Param::from(opportunity_id)),
            ("recipients", Param::from(stringify(&Value::Array(contact_ids.iter().map(|c| json!({ "contactId": c })).collect())))),
            ("recipient_tokens", Param::from(token_column(&sent_links(&row)))),
            ("changed_version", Param::from(if same_offer { opt_i64(&row, "changed_version") } else { Some(n(&row, "version") + 1) })),
        ],
    )
    .await?;
    Ok(estimate_out(&page_links(&deps, &place).await?, &estimate_row(&ctx, &place, &row_id).await?, &today))
}

async fn duplicate(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let row = taken_estimate(&ctx, &place, &st(&input, "id"), &[]).await?;
    let today = place_today(db_of(&ctx)?, &place, ctx.now()).await?;
    let lines: Vec<Value> = kept_lines(db_of(&ctx)?, &place, &row)
        .await?
        .into_iter()
        .map(|mut line| {
            if let Some(fields) = line.as_object_mut() {
                fields.remove("id");
            }
            line
        })
        .collect();
    let mut deposit = discount_given(Some(get(&row, "deposit")));
    if let (Some(deposit), Some(on)) = (&mut deposit, s(get(&row, "deposit"), "restDueOn").filter(|on| *on >= today)) {
        deposit["restDueOn"] = json!(on);
    }
    let mut asked = json!({
        "contactIds": arr(&row, "recipients").iter().map(|r| get(r, "contactId")).collect::<Vec<_>>(),
        "lines": lines,
        "convertToInvoice": get(&row, "convert_to_invoice"),
        "title": st(&row, "title"),
        "terms": st(&row, "terms"),
    });
    if let Some(deposit) = deposit {
        asked["deposit"] = deposit;
    }
    if let Some(opportunity_id) = s(&row, "opportunity_id") {
        asked["opportunityId"] = json!(opportunity_id);
    }
    create(asked, ctx).await
}

async fn withdraw(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let row = taken_estimate(&ctx, &place, &st(&input, "id"), &[]).await?;
    let recipients: Vec<String> = arr(&row, "recipients").iter().map(|r| st(r, "contactId")).collect();
    for r in &recipients {
        visible_contact_or_missing(&ctx, &place, r, "contact", false).await?;
    }
    let links = page_links(&deps, &place).await?;
    let today = place_today(db_of(&ctx)?, &place, ctx.now()).await?;
    if withdrawn(&row) {
        return Ok(kept(&ctx, estimate_out(&links, &row, &today)));
    }
    let state = st(&row, "state");
    if answered(&row) {
        return Err(invalid("id", format!("This estimate was already {state}, so it can no longer be withdrawn.")).into());
    }
    let row_id = st(&row, "id");
    change_draft(&ctx, "estimate", &place, &row_id, vec![("withdrawn_at", Param::from(iso_ms(ctx.now())))]).await?;
    if state == "sent" {
        for r in &recipients {
            estimate_event(&ctx, "payments.estimate.withdrawn", &row, r);
        }
    }
    Ok(estimate_out(&links, &estimate_row(&ctx, &place, &row_id).await?, &today))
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
    if withdrawn(&row) {
        return Err(invalid("id", "This estimate was withdrawn. Copy it to send it again.").into());
    }
    if !get(&row, "deposit").is_null() {
        payable_on_or_by_hand(db, &place, sales_account(db, &place).await?, "id").await?;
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
    let mut tokens: Vec<SentLink> = sent_links(&row).into_iter().filter(|l| l.went.is_some()).collect();
    let mut recipients: Vec<(String, String)> = Vec::new();
    for r in arr(&row, "recipients") {
        let c = st(r, "contactId");
        let t = match tokens.iter().find(|l| l.contact_id == c) {
            Some(link) => link.token.clone(),
            None => {
                let made = add_public_token(db, &NewPublicToken { kind: "payments.estimate".into(), ..NewPublicToken::default() }).await?;
                tokens.push(SentLink { contact_id: c.clone(), token: made.clone(), went: Some(Vec::new()) });
                made
            }
        };
        recipients.push((c, t));
    }
    let links = page_links(&deps, &place).await?;
    let number = st(&row, "number");
    let language = place_language(db, &place).await?;
    let from = least(arr(&row, "lines"));
    let amount = money_said(language, from.micros, &st(&row, "currency"));
    let business = crate::card_link_store::business_name(db, &place).await?;
    let (nameless, ready) = if from.depends { ("server.estimate.subjectFrom", "server.estimate.readyFrom") } else { ("server.estimate.subjectNoBusiness", "server.estimate.ready") };
    let subject = words(language, if business.is_empty() { nameless } else { "server.estimate.subject" }, &[("number", &number), ("amount", &amount), ("business", &business)]);
    let text_of = |url: &str| words(language, ready, &[("number", &number), ("amount", &amount), ("link", url)]);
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
                    to: Some(to.clone()),
                    subject: subject.clone(),
                    body: text_of(&url),
                    key: Some(format!("{cid}:{channel}")),
                    email: None,
                    action: Some((words(language, "server.estimate.view", &[]), url.clone())),
                },
            )
            .await?;
            let mark = link_mark(t, &to);
            if let Some(went) = tokens.iter_mut().find(|l| sent.stored && l.token == *t).and_then(|l| l.went.as_mut()).filter(|w| !w.contains(&mark)) {
                went.push(mark);
            }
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
        "UPDATE payments.estimates SET state = 'sent', recipients = $4, recipient_tokens = $5, sent_channels = $6, sent_at = clock_timestamp(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            row_id.as_str(),
            stringify(&Value::Array(recipients.iter().map(|(c, _)| json!({ "contactId": c })).collect())),
            token_column(&tokens),
            sent_channels(&row, &results)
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
    Ok(json!({ "estimate": estimate_out(&page_links(&deps, &place).await?, &estimate_row(&ctx, &place, &row_id).await?, &place_today(db, &place, ctx.now()).await?), "results": results }))
}

fn same_bill(invoice: &Value, estimate: &Value, lines: &[Value], total: i64) -> Result<bool, Error> {
    let billed = |lines: &[Value]| -> Vec<Value> {
        let items = taken(lines).into_iter().filter(|l| st(l, "kind") == "item");
        items.map(|l| json!([get(&l, "description"), get(&l, "priceId"), get(&l, "quantity"), n(&l, "unitMicros"), n(&l, "discountMicros"), n(&l, "taxMicros"), n(&l, "totalMicros")])).collect()
    };
    let currency = st(estimate, "currency");
    if st(invoice, "currency") != currency || !same_value(&json!(billed(arr(invoice, "lines"))), &json!(billed(lines))) {
        return Ok(false);
    }
    let parts = |schedule: &Value| -> Vec<i64> { parts_of(schedule).iter().map(|p| p.amount_micros).collect() };
    let (_, schedule) = deposit_split(estimate, total, &currency, &day(get(invoice, "issued_on")), 1)?;
    Ok(parts(get(invoice, "payment_schedule")) == parts(&schedule))
}

fn touched_since(invoice: &Value, estimate: &Value) -> bool {
    let answered = ms_of(get(estimate, "answered_at"));
    ["sent_at", "last_sent_at", "changed_at"].iter().any(|at| ms_of(get(invoice, at)) > answered)
}

fn to_follow(invoice: &Value, estimate: &Value) -> Result<bool, Error> {
    Ok(st(invoice, "state") != "draft" && due_of(invoice) > 0 && !touched_since(invoice, estimate) && !same_bill(invoice, estimate, arr(estimate, "lines"), n(estimate, "total_micros"))?)
}

pub async fn awaits_update(db: &madops_base::db::Db, place: &Place, invoice: &Value) -> Result<bool, Error> {
    accepted_estimate(db, place, invoice).await?.map_or(Ok(false), |estimate| to_follow(invoice, &estimate))
}

async fn accepted_estimate(db: &madops_base::db::Db, place: &Place, invoice: &Value) -> Result<Option<Value>, Error> {
    let Some(estimate_id) = s(invoice, "estimate_id") else { return Ok(None) };
    sql_one(
        db,
        "SELECT * FROM payments.estimates WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND state = 'accepted'",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), estimate_id],
    )
    .await
}

pub async fn accepted_keys(db: &madops_base::db::Db, place: &Place, invoice: &Value) -> Result<Vec<String>, Error> {
    let Some(estimate) = accepted_estimate(db, place, invoice).await? else { return Ok(Vec::new()) };
    let agrees = same_bill(invoice, &estimate, arr(&estimate, "lines"), n(&estimate, "total_micros"))?;
    Ok(if agrees { vec![invoice_not_accepted_key(&st(invoice, "id"))] } else { Vec::new() })
}

fn tell_other_bill(ctx: &Ctx, place: &Place, row: &Value, invoice: &Value, contact_id: &str, accepted: i64) -> Result<(), Error> {
    let currency = st(row, "currency");
    let (_, schedule) = deposit_split(row, accepted, &currency, &day(get(invoice, "issued_on")), 1)?;
    let said = |total: i64, currency: &str, schedule: &Value| {
        let first = parts_of(schedule).first().map(|p| format!(" ({} first)", format(p.amount_micros, currency))).unwrap_or_default();
        format!("{}{first}", format(total, currency))
    };
    let id = st(invoice, "id");
    let number = st(invoice, "number");
    crate::common::record_event(
        ctx,
        "payments.needs-attention",
        None,
        "invoice",
        &id,
        json!({
            "invoiceId": id,
            "estimateId": get(row, "id"),
            "contactId": contact_id,
            "attention": {
                "key": invoice_not_accepted_key(&id),
                "kind": "payments",
                "title": format!("Invoice {number} is not what the customer accepted"),
                "detail": format!(
                    "They accepted estimate {} for {}. The invoice made from it earlier is for {}. It sends no reminders and adds no late fees until you change it or send it again.",
                    st(row, "number"),
                    said(accepted, &currency, &schedule),
                    said(n(invoice, "total_micros"), &st(invoice, "currency"), get(invoice, "payment_schedule"))
                ),
                "about": { "kind": "invoice", "id": id },
                "fix": { "label": "Open invoice", "tool": null, "input": null, "url": fix_page(Some(&place.sub_account_id), &format!("payments/invoices/{id}")) },
                "deadline": null,
                "right": { "module": MODULE, "action": "edit" },
            },
        }),
    );
    Ok(())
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
    let today = place_today(db, &place, ctx.now()).await?;
    let state = st(&row, "state");
    if state == if decision == "accept" { "accepted" } else { "declined" } {
        return Ok(kept(&ctx, theirs(estimate_out(&page_links(&deps, &place).await?, &row, &today), &recipient)));
    }
    if state == "accepted" || state == "declined" {
        return Err(invalid("token", format!("This estimate was already {state}.")).into());
    }
    if withdrawn(&row) {
        return Err(invalid("token", "This estimate was withdrawn, so it can no longer be answered.").into());
    }
    let expiry = day(get(&row, "expires_on"));
    if expiry < today {
        return Err(invalid("token", format!("This estimate expired on {expiry}.")).into());
    }
    if decision == "accept" && changed_since_shown(&row, &input, true) {
        return Err(invalid("version", "This estimate may have changed since it was opened. Reload it and check it before you accept.").into());
    }
    let row_place = RowPlace::from(&place);
    let row_id = st(&row, "id");
    let before = snap(db, "estimate", &row_place, &row_id, false).await?;
    if decision == "decline" {
        db.execute(
            "UPDATE payments.estimates SET state = 'declined', answered_by = $4, decline_reason = $5, answered_at = $6, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str(), recipient.as_str(), s(&input, "reason"), iso_ms(ctx.now())],
        )
        .await?;
    } else {
        let lines = choose(arr(&row, "lines"), arr(&input, "optionalLineIds"), "accept", "estimate")?;
        if !lines.iter().any(counts) {
            return Err(invalid("optionalLineIds", "Choose at least one item to accept this estimate.").into());
        }
        let priced = totals(&lines, &st(&row, "currency"))?;
        let mut invoice_id = s(&row, "invoice_id");
        let made = match &invoice_id {
            None => None,
            Some(id) => invoice_row(db, &place, id, true).await?.filter(|i| st(i, "state") != "void"),
        };
        match made {
            None if b(&row, "convert_to_invoice") => invoice_id = Some(st(&estimate_invoice(&ctx, &deps, &place, &row, &recipient, &lines, true, None).await?, "id")),
            None => {}
            Some(made) if st(&made, "state") == "draft" && n(&made, "version") == 1 => {
                estimate_invoice(&ctx, &deps, &place, &row, &recipient, &lines, b(&row, "convert_to_invoice"), Some(&made)).await?;
            }
            Some(made) if same_bill(&made, &row, &lines, priced.total)? => {}
            Some(made) => tell_other_bill(&ctx, &place, &row, &made, &recipient, priced.total)?,
        }
        db.execute(
            "UPDATE payments.estimates SET state = 'accepted', answered_by = $4, lines = $5, total_micros = $6, invoice_id = $7, answered_at = $8, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str(), recipient.as_str(), stringify(&Value::Array(lines)), priced.total, invoice_id, iso_ms(ctx.now())],
        )
        .await?;
    }
    log_row(&ctx, "estimate", &row_place, &row_id, before.as_ref()).await?;
    let answered = estimate_row(&ctx, &place, &row_id).await?;
    estimate_event(&ctx, if decision == "accept" { "payments.estimate.accepted" } else { "payments.estimate.declined" }, &answered, &recipient);
    Ok(theirs(estimate_out(&page_links(&deps, &place).await?, &answered, &today), &recipient))
}

async fn by_token(db: &madops_base::db::Db, place: &Place, token: &str) -> Result<Option<(Value, String)>, Error> {
    let row = sql_one(
        db,
        &format!("SELECT * FROM payments.estimates WHERE sub_account_id = $1 AND account_id = $2 AND state <> 'draft' AND deleted_at IS NULL AND {HAS_TOKEN}"),
        params![place.sub_account_id.as_str(), place.account_id.as_str(), token],
    )
    .await?;
    Ok(with_open_links(db, place, row).await?.and_then(|row| {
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
        (Some("you"), Some(invoice_id)) => invoice_row(db, &place, &invoice_id, false).await?.filter(|i| st(i, "state") != "void"),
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
                "pickOne": b(l, "pickOne"),
                "chosen": counts(l),
            })
        })
        .collect();
    let to_follow = match &invoice_made {
        Some(inv) => to_follow(inv, &row)?,
        None => false,
    };
    let pay_url = match &invoice_made {
        Some(inv) if st(inv, "state") != "draft" && !to_follow => Some(page_links(&deps, &place).await?.invoice(&st(inv, "pay_token"))),
        _ => None,
    };
    let settings = settings_of(db, &place, false).await?;
    let today = place_today(db, &place, ctx.now()).await?;
    Ok(json!({
        "business": business_name(db, &place).await?,
        "businessLogoUrl": business_logo(&ctx, db, &place).await?,
        "theme": page_theme(&ctx, db, &place).await?,
        "businessDetails": business_details(&settings),
        "estimate": {
            "number": get(&row, "number"),
            "version": n(&row, "version"),
            "status": estimate_status(&row, &today),
            "currency": currency,
            "lines": lines,
            "subtotal": money(counted.subtotal + counted.discount),
            "tax": money(counted.tax),
            "total": money(counted.total),
            "expiresOn": day(get(&row, "expires_on")),
            "convertToInvoice": get(&row, "convert_to_invoice"),
            "deposit": deposit_out(&row, &if answered(&row) { Value::Null } else { json!(rest_due_on(&row, &today, due_days_of(&settings))) }),
            "title": get(&row, "title"),
            "terms": get(&row, "terms"),
            "answeredBy": answered_by,
            "declineReason": if answered_by == Some("you") { get(&row, "decline_reason").clone() } else { Value::Null },
        },
        "payUrl": pay_url,
        "invoiceToFollow": to_follow,
    }))
}

async fn estimate_page_view(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let (row, recipient) = by_token(db, &place, &st(&input, "token")).await?.ok_or_else(not_found)?;
    if withdrawn(&row) {
        return Ok(kept(&ctx, json!({ "counted": false })));
    }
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

fn page_line() -> z::Schema {
    invoice_line().pick(&["id", "description", "quantity", "unitAmount", "discount", "tax", "total", "optional"]).extend([("pickOne", z::boolean()), ("chosen", z::boolean())])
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
                description: "Drafts an estimate for one or more Contacts, with lines priced as an invoice would be (optional ones the recipient may add, and pickOne ones they pick exactly one of), an expiry date (left out: as many days from today as the invoice settings' expiryDays say, 30 unless changed), whether accepting makes an invoice, a deposit due on acceptance (it always makes an invoice), the Opportunity it is for, and its title and terms (left out: what the invoice settings start estimates with), which its recipients' page shows.",
                input: z::object([
                    ("contactIds", z::array(id()).min(1)),
                    ("lines", z::array(line_input().extend([pick_one()])).min(1)),
                    ("expiresOn", local_date().optional()),
                    ("convertToInvoice", z::boolean().default(json!(false))),
                    ("deposit", deposit_input().optional().describe("What is due when the customer accepts: an amount, or a share (bps) of the total. The rest is due on restDueOn.")),
                    ("opportunityId", id().optional()),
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
                description: "One estimate by its id, with its status, lines, total, expiry, recipients, who answered it and when, and the invoice it became. One any of whose recipients a Role limited to assigned Records may not see is not found.",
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
                description: "Changes an estimate no one has answered yet, as a draft invoice is changed: lines given replace its lines (a line kept names its id), and its recipients, expiry date, whether accepting makes an invoice, its deposit, the Opportunity it is for, and its title and terms (null for none). An accepted or declined estimate stays as it was answered.",
                input: z::object([
                    ("id", id()),
                    ("lines", z::array(draft_line().extend([pick_one()])).optional()),
                    ("contactIds", z::array(id()).min(1).optional()),
                    ("expiresOn", local_date().optional()),
                    ("convertToInvoice", z::boolean().optional()),
                    ("deposit", deposit_input().nullable().optional().describe("Left out of it, restDueOn stays as it is.")),
                    ("opportunityId", id().nullable().optional()),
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
                name: "payments.estimates.duplicate",
                title: "Copy an estimate",
                description: "Makes a new draft from an estimate, whatever became of it, with the next number: its recipients, lines (priced and taxed again now, each at the amount it was offered at), deposit, Opportunity, title, terms and whether accepting makes an invoice. It expires as a new estimate does. Nothing is sent.",
                input: z::object([("id", id())]),
                output: estimate(),
                bearer: answer_links(),
                tables: vec!["payments.estimates", "payments.sequences"],
                action_class: ActionClass::Reversible,
                examples: vec![json!({ "id": EXAMPLE_ID })],
                handler: handler(duplicate),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Send,
            Tool {
                name: "payments.estimates.withdraw",
                title: "Withdraw an estimate",
                description: "Use this to withdraw an estimate no one has answered yet, such as an older version of one: its recipients' page then says it was withdrawn and it can no longer be accepted, changed or sent, and workflows stop following it up. Nobody is told by message. An undo opens it again. Refused once it was accepted or declined.",
                input: z::object([("id", id())]),
                output: estimate(),
                bearer: answer_links(),
                tables: vec!["payments.estimates"],
                action_class: ActionClass::Reversible,
                takes_away: TakesAway::Yes,
                examples: vec![json!({ "id": EXAMPLE_ID })],
                handler: handler(withdraw),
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
                description: "A recipient accepts (optionalLineIds: the optional lines they want, among them exactly one of the pickOne ones) or declines with a reason, on their own page. Nothing chosen cannot be accepted. The first answer wins; accepting can make an invoice with the lines chosen, its deposit due now and the rest later. It answers the estimate as that recipient sees it: their own line among the recipients, and who answered and why only when it was them.",
                input: z::object([("token", bearer_text(z::string())), ("decision", z::enumeration(&["accept", "decline"])), ("optionalLineIds", z::array(id()).optional()), ("version", version_seen().describe("To accept: the estimate's version the customer was shown. Refused when its lines, prices, deposit, terms or expiry date changed since, or when it is left out.")), ("reason", z::string().optional())]),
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
                includes: crate::checkout_theme::BUSINESS_LOOK_CALLS.to_vec(),
                visitor: Some(visitor_page_on("payments.estimate", "token")),
                title: "Open an estimate's page",
                description: "What an estimate recipient's own page (their link, by the token at its end) shows: who sends it, its number and title, lines (the optional ones the recipient may tick, the pickOne ones they pick one of, and which were chosen once it is accepted), totals, the deposit due on acceptance, its terms, status and expiry date, whether accepting makes an invoice, whether this recipient or another answered it, this recipient's own reason when they declined it, and, once they accepted it and its invoice was sent, that invoice's pay page (payUrl). The recipient answers with payments.estimates.respond. A draft, an unknown token or another place's estimate is not found.",
                input: z::object([("token", bearer_text(z::string().min(1)))]),
                output: z::object([
                    ("business", z::string()),
                    ("businessLogoUrl", business_logo_schema()),
                    ("theme", page_theme_schema()),
                    ("businessDetails", business_details_schema()),
                    (
                        "estimate",
                        z::object([
                            ("number", z::string()),
                            ("version", z::number().int()),
                            ("status", estimate_status_schema()),
                            ("currency", currency()),
                            ("lines", z::array(page_line())),
                            ("subtotal", money_schema()),
                            ("tax", money_schema()),
                            ("total", money_schema()),
                            ("expiresOn", local_date()),
                            ("convertToInvoice", z::boolean()),
                            ("deposit", deposit().nullable().describe("With the day the rest is due if it is accepted today; null once it is answered.")),
                            ("title", z::string().nullable()),
                            ("terms", z::string().nullable()),
                            ("answeredBy", z::enumeration(&["you", "another-recipient"]).nullable()),
                            ("declineReason", z::string().nullable()),
                        ]),
                    ),
                    ("payUrl", z::string().nullable()),
                    ("invoiceToFollow", z::boolean().describe("The invoice was sent before they accepted and bills something else, so payUrl is null until the business changes it or sends it again.")),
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
                input: z::object([("token", bearer_text(z::string().min(1)))]),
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
