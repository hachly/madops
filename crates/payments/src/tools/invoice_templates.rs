// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, kept};
use madops_base::error::{Error, ToolError};
use madops_base::json::{iso_ms, same_value, stringify};
use madops_base::params;
use madops_base::record::{Place, place_today};
use madops_base::shared::templates::{Keyset, TEMPLATE_PAGE_SIZE, TemplateCard, card_matches, keyset_cursor, keyset_of, query_words, query_words_sql, template_cards_page, template_list_input_with, text_preview};
use madops_base::tool::{ActionClass, CopyRule, RoleAction, TakesAway, Tool, handler};
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::common::{RowPlace, call_error, db_of, invalid, log_row, not_found, pay_tool, place_of, snap, sql_one, sql_rows};
use crate::invoice_terms::{discount_given, discount_input, discount_out, discount_stored, late_fee_given, late_fee_input, late_fee_out, late_fee_stored, tips_given, tips_input, tips_out, tips_stored};
use crate::money::format;
use crate::pricing::{inputs_of, paid_once, price_lines, with_line_currency};
use crate::schemas::{EXAMPLE_ID, discount, estimate, id, instant, invoice, late_fee, line_given, line_input, local_date, pick_one, tips, usd};
use crate::store::{follow_prices, invoice_row};
use crate::tax::{TaxBookOptions, no_buyer, tax_book};
use crate::tools::invoices::visible_contact_or_missing;
use crate::tools::sales::seen;
use crate::util::{arr, b, day, get, iso, js_string, n, s, st};

const DAY_MS: i64 = 86_400_000;
const INVOICE_CREATE: &str = "payments.invoices.create";
const ESTIMATE_CREATE: &str = "payments.estimates.create";
const TERM_KEYS: [&str; 11] = ["title", "terms", "discount", "tips", "lateFee", "paymentSchedule", "dueDays", "allowPartial", "expiryDays", "convertToInvoice", "deposit"];
const INVOICE_KEYS: [&str; 7] = ["terms", "discount", "tips", "lateFee", "paymentSchedule", "dueDays", "allowPartial"];
const ESTIMATE_KEYS: [&str; 5] = ["title", "terms", "expiryDays", "convertToInvoice", "deposit"];

fn template_kind() -> Schema {
    z::enumeration(&["invoice", "estimate"])
}

fn template_name() -> Schema {
    z::string().trim().min(1).max(200)
}

fn template_part() -> Schema {
    z::object([("afterDays", z::whole_number_in(Some(0.0), Some(3650.0))), ("bps", z::whole_number_in(Some(1.0), Some(10_000.0)))])
}

fn template_terms() -> Vec<(&'static str, Schema)> {
    vec![
        ("title", z::string().trim().max(100).nullable().optional().describe("The title of an estimate from it.")),
        ("terms", z::string().max(20_000).nullable().optional()),
        ("discount", discount_input().nullable().optional()),
        ("tips", tips_input().nullable().optional()),
        ("lateFee", late_fee_input().nullable().optional()),
        ("paymentSchedule", z::array(template_part()).min(2).max(24).nullable().optional().describe("Shares that come to 10000 bps, each due so many days after the issue date.")),
        ("dueDays", z::whole_number_in(Some(0.0), Some(3650.0)).nullable().optional().describe("An invoice from it is due so many days after it is issued; the invoice settings' days when left out.")),
        ("allowPartial", z::boolean().nullable().optional()),
        ("expiryDays", z::whole_number_in(Some(1.0), Some(3650.0)).nullable().optional().describe("An estimate from it expires so many days after it is made.")),
        ("convertToInvoice", z::boolean().nullable().optional()),
        ("deposit", discount_input().nullable().optional().describe("What an estimate from it asks for when it is accepted: an amount, or a share (bps) of its total.")),
    ]
}

pub fn invoice_template() -> Schema {
    z::object([
        ("id", id()),
        ("type", template_kind()),
        ("name", z::string()),
        ("currency", z::string()),
        ("lines", z::array(line_given().extend([pick_one()]))),
        ("title", z::string().nullable()),
        ("terms", z::string().nullable()),
        ("discount", discount().nullable()),
        ("tips", tips().nullable()),
        ("lateFee", late_fee().nullable()),
        ("paymentSchedule", z::array(template_part()).nullable()),
        ("dueDays", z::number().int().nullable()),
        ("allowPartial", z::boolean().nullable()),
        ("expiryDays", z::number().int().nullable()),
        ("convertToInvoice", z::boolean().nullable()),
        ("deposit", discount().nullable()),
        ("createdAt", instant()),
        ("updatedAt", instant()),
    ])
}

fn invoice_template_read() -> Schema {
    invoice_template().extend([("portableLines", z::array(line_given().extend([pick_one()])))])
}

fn template_out(row: &Value) -> Result<Value, Error> {
    let d = get(row, "definition");
    let currency = st(row, "currency");
    let some = |key: &str| d.get(key).filter(|v| !v.is_null());
    let created = iso(get(row, "created_at"));
    let updated = iso(get(row, "updated_at"));
    Ok(json!({
        "id": get(row, "id"),
        "type": get(row, "kind"),
        "name": get(row, "name"),
        "currency": currency,
        "lines": get(d, "lines"),
        "title": some("title").cloned().unwrap_or(Value::Null),
        "terms": some("terms").cloned().unwrap_or(Value::Null),
        "discount": discount_out(discount_stored(some("discount")).as_ref(), &currency),
        "tips": tips_out(tips_stored(some("tips"), &currency, "tips")?.as_ref(), &currency),
        "lateFee": late_fee_out(late_fee_stored(some("lateFee"), &currency, "lateFee")?.as_ref(), &currency),
        "paymentSchedule": some("paymentSchedule").cloned().unwrap_or(Value::Null),
        "dueDays": some("dueDays").cloned().unwrap_or(Value::Null),
        "allowPartial": some("allowPartial").cloned().unwrap_or(Value::Null),
        "expiryDays": some("expiryDays").cloned().unwrap_or(Value::Null),
        "convertToInvoice": some("convertToInvoice").cloned().unwrap_or(Value::Null),
        "deposit": discount_out(discount_stored(some("deposit")).as_ref(), &currency),
        "createdAt": if created.is_null() { json!("") } else { created },
        "updatedAt": if updated.is_null() { json!("") } else { updated },
    }))
}

fn template_card(row: &Value) -> Value {
    let words: Vec<String> = arr(get(row, "definition"), "lines")
        .iter()
        .map(|l| {
            let description = s(l, "description").unwrap_or_else(|| "Item".to_owned());
            let quantity = get(l, "quantity");
            let times = if quantity.as_f64() != Some(1.0) { format!(" × {}", js_string(quantity)) } else { String::new() };
            let unit = get(l, "unitAmount");
            let amount = if unit.is_object() { format!(" {}", format(n(unit, "amountMicros"), &st(unit, "currency"))) } else { String::new() };
            format!("{description}{times}{amount}")
        })
        .collect();
    let updated = iso(get(row, "updated_at"));
    let card = TemplateCard {
        id: st(row, "id"),
        kind: st(row, "kind"),
        name: st(row, "name"),
        description: None,
        category: None,
        tags: Vec::new(),
        source: "saved".into(),
        updated_at: updated.as_str().map(str::to_owned),
        preview: text_preview(Some(&words.join(", "))),
        saved: None,
    };
    serde_json::to_value(card).unwrap_or(Value::Null)
}

async fn template_row(ctx: &Ctx, place: &Place, id: &str, lock: bool) -> Result<Value, Error> {
    let mut row = sql_one(
        db_of(ctx)?,
        &format!("SELECT * FROM payments.invoice_templates WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL{}", if lock { " FOR UPDATE" } else { "" }),
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id],
    )
    .await?
    .ok_or_else(not_found)?;
    follow_prices(db_of(ctx)?, place, row["definition"]["lines"].as_array_mut().into_iter().flatten().collect()).await?;
    Ok(row)
}

fn definition_of(kind: &str, lines: Value, given: &Map<String, Value>, current: Option<&Value>, currency: &str) -> Result<Value, ToolError> {
    let pick = |key: &str| -> Value {
        let chosen = match given.get(key) {
            None => current.and_then(|c| c.get(key)).cloned(),
            Some(v) => Some(v.clone()),
        };
        chosen.unwrap_or(Value::Null)
    };
    let mut all = Map::new();
    all.insert("lines".into(), lines.clone());
    for key in TERM_KEYS {
        all.insert(key.into(), pick(key));
    }
    let mine: &[&str] = if kind == "invoice" { &INVOICE_KEYS } else { &ESTIMATE_KEYS };
    if let Some(refused) = TERM_KEYS.iter().find(|key| given.get(**key).is_some_and(|v| !v.is_null()) && !mine.contains(key)) {
        return Err(invalid(
            *refused,
            if kind == "invoice" {
                "An invoice template has no title, no expiry and no deposit: those are an estimate template's."
            } else {
                "An estimate template keeps its title, its lines, its terms, its expiry days, its deposit and whether accepting makes an invoice; the rest is an invoice template's."
            },
        ));
    }
    for key in ["discount", "deposit"] {
        if let Some(given_currency) = all[key].get("amount").and_then(|a| a.get("currency")).and_then(Value::as_str) {
            if given_currency != currency {
                return Err(invalid(format!("{key}.amount"), format!("This template's lines are in {currency}, so its {key} cannot be in {given_currency}.")));
            }
        }
    }
    tips_stored(Some(&all["tips"]).filter(|v| !v.is_null()), currency, "tips")?;
    late_fee_stored(Some(&all["lateFee"]).filter(|v| !v.is_null()), currency, "lateFee")?;
    if let Some(parts) = all["paymentSchedule"].as_array() {
        let bps: i64 = parts.iter().map(|p| n(p, "bps")).sum();
        if bps != 10_000 {
            return Err(invalid("paymentSchedule", format!("The parts' shares come to {bps} basis points; they must come to 10000 (100%).")));
        }
        for (i, p) in parts.iter().enumerate() {
            if i > 0 && n(p, "afterDays") <= n(&parts[i - 1], "afterDays") {
                return Err(invalid(format!("paymentSchedule.{i}.afterDays"), "Each part is due after the one before it."));
            }
        }
    }
    let mut out = Map::new();
    out.insert("lines".into(), lines);
    for key in mine {
        if !all[*key].is_null() {
            out.insert((*key).to_owned(), all[*key].clone());
        }
    }
    Ok(Value::Object(out))
}

fn add_days(date: &str, days: i64) -> String {
    let start = madops_base::js::date_parse(&format!("{date}T00:00:00Z")).unwrap_or(0);
    iso_ms(start + days * DAY_MS).chars().take(10).collect()
}

fn copy() -> CopyRule {
    CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("Snapshots copy invoice and estimate templates; Shared items do not link them.") }
}

async fn checked_lines(ctx: &Ctx, place: &Place, lines: &[Value]) -> Result<(Value, String), Error> {
    let db = db_of(ctx)?;
    let book = tax_book(db, place, TaxBookOptions { settings: None, deps: None, payment_account_id: None, automatic: None }).await?;
    let priced = price_lines(db, place, lines, &no_buyer(), &book, "lines", None, None).await?;
    Ok((Value::Array(with_line_currency(lines, &priced.currency)), priced.currency))
}

async fn insert(ctx: &Ctx, place: &Place, kind: &str, name: &str, currency: &str, definition: &Value) -> Result<Value, Error> {
    paid_once(db_of(ctx)?, place, arr(definition, "lines"), "lines", "a saved template").await?;
    let id = madops_base::ids::new_id();
    db_of(ctx)?
        .execute(
            "INSERT INTO payments.invoice_templates (sub_account_id, account_id, id, kind, name, currency, definition, created_at, updated_at)
       VALUES ($1, $2, $3, $4, $5, $6, $7, clock_timestamp(), clock_timestamp())",
            params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str(), kind, name, currency, stringify(definition)],
        )
        .await?;
    log_row(ctx, "invoice-template", &RowPlace::from(place), &id, None).await?;
    template_row(ctx, place, &id, false).await
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let after = match keyset_of(s(&input, "cursor").as_deref(), 2) {
        Some(Keyset::Problem(problem)) => return Err(invalid("cursor", problem).into()),
        Some(Keyset::Values(values)) => Some(values),
        None => None,
    };
    let found = sql_rows(
        db_of(&ctx)?,
        &format!(
            "SELECT *, lower(name) AS name_key FROM payments.invoice_templates WHERE sub_account_id = $1 AND account_id = $2 AND deleted_at IS NULL
           AND ($3::text IS NULL OR kind = $3)
           AND {}
           AND ($5::text IS NULL OR lower(name) > $5 OR (lower(name) = $5 AND id > $6::uuid))
         ORDER BY lower(name), id LIMIT {}",
            query_words_sql("name || ' ' || coalesce((SELECT string_agg(coalesce(l->>'description', ''), ' ') FROM jsonb_array_elements(definition->'lines') l), '')", 4),
            TEMPLATE_PAGE_SIZE + 1
        ),
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            s(&input, "type"),
            query_words(s(&input, "query").as_deref()),
            after.as_ref().map(|v| v[0].clone()),
            after.as_ref().map(|v| v[1].clone())
        ],
    )
    .await?;
    let page: Vec<Value> = found.iter().take(TEMPLATE_PAGE_SIZE).cloned().collect();
    let next_cursor = match page.last() {
        Some(last) if found.len() > TEMPLATE_PAGE_SIZE => Value::String(keyset_cursor(&[st(last, "name_key"), st(last, "id")])),
        _ => Value::Null,
    };
    let (category, source) = (s(&input, "category"), s(&input, "source"));
    let shown: Vec<&Value> = page
        .iter()
        .filter(|row| serde_json::from_value::<TemplateCard>(template_card(row)).is_ok_and(|card| card_matches(&card, None, category.as_deref(), source.as_deref())))
        .collect();
    let templates: Vec<Value> = shown.iter().map(|r| template_out(r)).collect::<Result<_, _>>()?;
    Ok(json!({ "templates": templates, "cards": shown.iter().map(|r| template_card(r)).collect::<Vec<_>>(), "nextCursor": next_cursor }))
}

async fn get_template(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let row = template_row(&ctx, &place, &st(&input, "id"), false).await?;
    let book = tax_book(db, &place, TaxBookOptions { settings: None, deps: None, payment_account_id: None, automatic: None }).await?;
    let mut portable: Vec<Value> = Vec::new();
    for line in arr(get(&row, "definition"), "lines") {
        if line.get("priceId").is_none() {
            portable.push(line.clone());
            continue;
        }
        let Ok(priced) = price_lines(db, &place, std::slice::from_ref(line), &no_buyer(), &book, "lines", None, None).await else { continue };
        let Some(sold) = priced.lines.first() else { continue };
        let mut out = json!({ "description": get(sold, "description"), "quantity": get(sold, "quantity"), "unitAmount": { "amountMicros": get(sold, "unitMicros"), "currency": priced.currency } });
        for key in ["optional", "pickOne", "noTax"] {
            if b(sold, key) {
                out[key] = json!(true);
            }
        }
        portable.push(out);
    }
    let mut out = template_out(&row)?;
    out["portableLines"] = Value::Array(portable);
    Ok(out)
}

fn given_of(input: &Value) -> Map<String, Value> {
    TERM_KEYS.iter().filter_map(|k| input.get(*k).map(|v| ((*k).to_owned(), v.clone()))).collect()
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let kind = st(&input, "type");
    let (lines, currency) = checked_lines(&ctx, &place, arr(&input, "lines")).await?;
    let definition = definition_of(&kind, lines, &given_of(&input), None, &currency)?;
    template_out(&insert(&ctx, &place, &kind, &st(&input, "name"), &currency, &definition).await?)
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let row = template_row(&ctx, &place, &st(&input, "id"), true).await?;
    let kind = st(&row, "kind");
    let current = get(&row, "definition").clone();
    let (lines, currency) = match get(&input, "lines").as_array() {
        None => (get(&current, "lines").clone(), st(&row, "currency")),
        Some(given) => {
            paid_once(db, &place, given, "lines", "a saved template").await?;
            checked_lines(&ctx, &place, given).await?
        }
    };
    let definition = definition_of(&kind, lines, &given_of(&input), Some(&current), &currency)?;
    let name = s(&input, "name").unwrap_or_else(|| st(&row, "name"));
    let unchanged = definition_of(&kind, get(&current, "lines").clone(), &Map::new(), Some(&current), &st(&row, "currency"))?;
    if name == st(&row, "name") && currency == st(&row, "currency") && same_value(&definition, &unchanged) {
        return Ok(kept(&ctx, template_out(&row)?));
    }
    let row_place = RowPlace::from(&place);
    let row_id = st(&row, "id");
    let before = snap(db, "invoice-template", &row_place, &row_id, false).await?;
    db.execute(
        "UPDATE payments.invoice_templates SET name = $4, currency = $5, definition = $6, updated_at = clock_timestamp(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str(), name.as_str(), currency.as_str(), stringify(&definition)],
    )
    .await?;
    log_row(&ctx, "invoice-template", &row_place, &row_id, before.as_ref()).await?;
    template_out(&template_row(&ctx, &place, &row_id, false).await?)
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let row = template_row(&ctx, &place, &st(&input, "id"), true).await?;
    let row_place = RowPlace::from(&place);
    let row_id = st(&row, "id");
    let before = snap(db, "invoice-template", &row_place, &row_id, false).await?;
    db.execute(
        "UPDATE payments.invoice_templates SET deleted_at = clock_timestamp(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), row_id.as_str()],
    )
    .await?;
    log_row(&ctx, "invoice-template", &row_place, &row_id, before.as_ref()).await?;
    Ok(json!({ "id": row_id, "deleted": true }))
}

fn given_lines(lines: &[Value], currency: &str) -> Value {
    Value::Array(
        inputs_of(lines, currency)
            .into_iter()
            .map(|l| {
                let mut out = Map::new();
                out.insert("description".into(), get(&l, "description").clone());
                out.insert("quantity".into(), get(&l, "quantity").clone());
                match l.get("priceId") {
                    None => {
                        out.insert("unitAmount".into(), get(&l, "unitAmount").clone());
                    }
                    Some(price) => {
                        out.insert("priceId".into(), price.clone());
                        if let Some(variant) = l.get("variantId") {
                            out.insert("variantId".into(), variant.clone());
                        }
                    }
                }
                if let Some(rate) = l.get("taxRateId") {
                    out.insert("taxRateId".into(), rate.clone());
                }
                for key in ["optional", "pickOne", "noTax"] {
                    if b(&l, key) {
                        out.insert(key.into(), json!(true));
                    }
                }
                Value::Object(out)
            })
            .collect(),
    )
}

async fn save(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let invoice_id = s(&input, "invoiceId");
    let estimate_id = s(&input, "estimateId");
    if invoice_id.is_none() == estimate_id.is_none() {
        return Err(invalid("invoiceId", "Give invoiceId or estimateId, one of them.").into());
    }
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let name = st(&input, "name");
    if let Some(invoice_id) = invoice_id {
        let row = invoice_row(db, &place, &invoice_id, false).await?.ok_or_else(not_found)?;
        visible_contact_or_missing(&ctx, &place, &st(&row, "contact_id"), "contact", true).await?;
        let issued = madops_base::js::date_parse(&format!("{}T00:00:00Z", day(get(&row, "issued_on")))).unwrap_or(0);
        let days_after = |date: &Value| -> i64 {
            let at = madops_base::js::date_parse(&format!("{}T00:00:00Z", day(date))).unwrap_or(0);
            (((at - issued) as f64 / DAY_MS as f64).round() as i64).max(0)
        };
        let schedule = get(&row, "payment_schedule");
        let shares = match schedule.as_array() {
            Some(parts) if parts.iter().all(|p| !get(p, "bps").is_null()) => json!(parts.iter().map(|p| json!({ "afterDays": days_after(get(p, "dueOn")), "bps": n(p, "bps") })).collect::<Vec<_>>()),
            _ => Value::Null,
        };
        let currency = st(&row, "currency");
        fn opt_of(v: &Value) -> Option<&Value> {
            Some(v).filter(|v| !v.is_null())
        }
        let mut given = Map::new();
        given.insert("terms".into(), get(&row, "terms").clone());
        given.insert("discount".into(), discount_given(opt_of(get(&row, "discount"))).unwrap_or(Value::Null));
        given.insert("tips".into(), tips_given(opt_of(get(&row, "tips"))).unwrap_or(Value::Null));
        given.insert("lateFee".into(), late_fee_given(opt_of(get(&row, "late_fee"))).unwrap_or(Value::Null));
        given.insert("paymentSchedule".into(), shares);
        given.insert("dueDays".into(), json!(days_after(get(&row, "due_on"))));
        given.insert("allowPartial".into(), get(&row, "allow_partial").clone());
        let definition = definition_of("invoice", given_lines(arr(&row, "lines"), &currency), &given, None, &currency)?;
        return template_out(&insert(&ctx, &place, "invoice", &name, &currency, &definition).await?);
    }
    let row = sql_one(
        db,
        "SELECT * FROM payments.estimates WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND deleted_at IS NULL",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), estimate_id],
    )
    .await?
    .ok_or_else(not_found)?;
    let contacts: Vec<Option<String>> = arr(&row, "recipients").iter().map(|r| s(r, "contactId")).collect();
    let visible = seen(&ctx, &place, &contacts).await?;
    if !arr(&row, "recipients").iter().all(|r| visible.has(&st(r, "contactId"))) {
        return Err(not_found().into());
    }
    let currency = st(&row, "currency");
    let mut given = Map::new();
    given.insert("title".into(), get(&row, "title").clone());
    given.insert("terms".into(), get(&row, "terms").clone());
    given.insert("convertToInvoice".into(), get(&row, "convert_to_invoice").clone());
    given.insert("deposit".into(), discount_given(Some(get(&row, "deposit"))).unwrap_or(Value::Null));
    let definition = definition_of("estimate", given_lines(arr(&row, "lines"), &currency), &given, None, &currency)?;
    template_out(&insert(&ctx, &place, "estimate", &name, &currency, &definition).await?)
}

async fn use_template(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let row = template_row(&ctx, &place, &st(&input, "id"), false).await?;
    let d = get(&row, "definition");
    let today = place_today(db_of(&ctx)?, &place, ctx.now()).await?;
    let set = |key: &str| d.get(key).filter(|v| !v.is_null());
    if st(&row, "kind") == "invoice" {
        if !get(&input, "expiresOn").is_null() {
            return Err(invalid("expiresOn", "This is an invoice template: an invoice has a due date, not an expiry. Leave expiresOn out.").into());
        }
        let Some(contact_id) = s(&input, "contactId") else { return Err(invalid("contactId", "Give the Contact the invoice is for.").into()) };
        let issued_on = s(&input, "issuedOn").unwrap_or_else(|| today.clone());
        let mut call = Map::new();
        call.insert("contactId".into(), json!(contact_id));
        call.insert("lines".into(), get(d, "lines").clone());
        call.insert("issuedOn".into(), json!(issued_on));
        if let Some(parts) = set("paymentSchedule").and_then(Value::as_array).filter(|_| madops_base::js::truthy(get(d, "paymentSchedule"))) {
            call.insert("paymentSchedule".into(), json!(parts.iter().map(|p| json!({ "dueOn": add_days(&issued_on, n(p, "afterDays")), "bps": get(p, "bps") })).collect::<Vec<_>>()));
        } else if let Some(due_days) = set("dueDays") {
            call.insert("dueOn".into(), json!(add_days(&issued_on, due_days.as_i64().unwrap_or(0))));
        }
        for key in ["terms", "discount", "tips", "lateFee"] {
            if madops_base::js::truthy(get(d, key)) {
                call.insert(key.into(), get(d, key).clone());
            }
        }
        if let Some(partial) = set("allowPartial") {
            call.insert("allowPartial".into(), partial.clone());
        }
        let made = call_error(ctx.tools().call(INVOICE_CREATE, Value::Object(call)).await?)?;
        return Ok(json!({ "invoice": made, "estimate": null }));
    }
    let contact_ids = match get(&input, "contactIds").as_array() {
        Some(ids) => Value::Array(ids.clone()),
        None => s(&input, "contactId").map_or_else(|| json!([]), |c| json!([c])),
    };
    if contact_ids.as_array().is_none_or(Vec::is_empty) {
        return Err(invalid("contactIds", "Give the Contacts the estimate is for.").into());
    }
    let mut call = Map::new();
    call.insert("contactIds".into(), contact_ids);
    call.insert("lines".into(), get(d, "lines").clone());
    if let Some(expires) = s(&input, "expiresOn") {
        call.insert("expiresOn".into(), json!(expires));
    } else if let Some(days) = set("expiryDays") {
        call.insert("expiresOn".into(), json!(add_days(&today, days.as_i64().unwrap_or(0))));
    }
    for key in ["title", "terms", "convertToInvoice", "deposit"] {
        if let Some(value) = set(key) {
            call.insert(key.into(), value.clone());
        }
    }
    let made = call_error(ctx.tools().call(ESTIMATE_CREATE, Value::Object(call)).await?)?;
    Ok(json!({ "invoice": null, "estimate": made }))
}

pub fn tools() -> Vec<Tool> {
    let terms = template_terms();
    let mut create_input: Vec<(&'static str, Schema)> = vec![("type", template_kind()), ("name", template_name()), ("lines", z::array(line_input().extend([pick_one()])).min(1).max(200))];
    create_input.extend(terms.clone());
    let mut update_input: Vec<(&'static str, Schema)> = vec![("id", id()), ("name", template_name().optional()), ("lines", z::array(line_input().extend([pick_one()])).min(1).max(200).optional())];
    update_input.extend(terms);
    let settings_tool = |name: &'static str, title: &'static str, description: &'static str, input: Schema, output: Schema, examples: Vec<Value>, h: madops_base::tool::Handler| {
        pay_tool(
            RoleAction::ManageSettings,
            Tool { name, title, description, input, output, tables: vec!["payments.invoice_templates"], action_class: ActionClass::Reversible, copy: copy(), examples, handler: h, ..Tool::default() },
        )
    };
    vec![
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.invoice-templates.list",
                title: "List invoice and estimate templates",
                description: "Use this to find the Sub-account's invoice and estimate templates by name, of one type (invoice or estimate) or both, also as template cards (cards). payments.invoice-templates.use starts a draft from one.",
                input: template_list_input_with([("type", template_kind().optional())]),
                output: z::object([("templates", z::array(invoice_template()))]).extend(template_cards_page().shape().map(<[(String, Schema)]>::to_vec).unwrap_or_default().iter().map(|(k, s)| (k.as_str(), s.clone())).collect::<Vec<_>>()),
                tables: vec![],
                action_class: ActionClass::Read,
                copy: copy(),
                examples: vec![json!({}), json!({ "type": "estimate" })],
                handler: handler(list),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.invoice-templates.get",
                title: "Read an invoice or estimate template",
                description: "One invoice or estimate template by its id: its lines as given and what it starts a document with besides.",
                input: z::object([("id", id())]),
                output: invoice_template_read(),
                tables: vec![],
                action_class: ActionClass::Read,
                copy: copy(),
                examples: vec![json!({ "id": EXAMPLE_ID })],
                handler: handler(get_template),
                ..Tool::default()
            },
        ),
        settings_tool(
            "payments.invoice-templates.create",
            "Make an invoice or estimate template",
            "Makes a template to start invoices or estimates from: its lines (catalogue prices or typed amounts, in one currency) and, for an invoice, its terms, discount, tips, late fee, payment schedule as shares, due days and part payments; for an estimate, its expiry days, its deposit and whether accepting makes an invoice. A catalogue line keeps no amount: a document started from it takes the price the catalogue has then.",
            z::object(create_input),
            invoice_template(),
            vec![json!({ "type": "invoice", "name": "Monthly retainer", "lines": [{ "description": "Retainer", "unitAmount": usd(1500.0), "quantity": 1 }] })],
            handler(create),
        ),
        settings_tool(
            "payments.invoice-templates.update",
            "Change an invoice or estimate template",
            "Changes a template: its name, its lines (those given replace them) and what it starts a document with besides; a field given as null is cleared. Documents started from it before stay as they are.",
            z::object(update_input),
            invoice_template(),
            vec![json!({ "id": EXAMPLE_ID, "name": "Quarterly retainer" })],
            handler(update),
        ),
        Tool {
            takes_away: TakesAway::Yes,
            ..settings_tool(
                "payments.invoice-templates.delete",
                "Delete an invoice or estimate template",
                "Deletes a template. Invoices and estimates started from it stay as they are.",
                z::object([("id", id())]),
                z::object([("id", id()), ("deleted", z::boolean())]),
                vec![json!({ "id": EXAMPLE_ID })],
                handler(remove),
            )
        },
        settings_tool(
            "payments.invoice-templates.save",
            "Save an invoice or estimate as a template",
            "Saves an invoice (invoiceId) or an estimate (estimateId) as a template under a name: its lines (a catalogue line keeps its price's id and no amount, a typed line its amount) and, from an invoice, its terms, discount, tips, own late fee, part payments, the days it was due after and a payment schedule given as shares. Its Contact, number, dates, payments, late fees charged and attachments are not part of a template.",
            z::object([("name", template_name()), ("invoiceId", id().optional()), ("estimateId", id().optional())]),
            invoice_template(),
            vec![json!({ "name": "Monthly retainer", "invoiceId": EXAMPLE_ID })],
            handler(save),
        ),
        pay_tool(
            RoleAction::Create,
            Tool {
                name: "payments.invoice-templates.use",
                title: "Start an invoice or estimate from a template",
                description: "Starts a draft from a template: an invoice for a Contact (contactId), or an estimate for one or more (contactIds), made as payments.invoices.create or payments.estimates.create makes one, so every line is priced and taxed again now and a catalogue price that no longer sells is refused, naming the line. Nothing goes to anyone until it is sent. An estimate takes expiresOn (its last day to accept) when its template keeps no number of days, or to set another day.",
                input: z::object([("id", id()), ("contactId", id().optional()), ("contactIds", z::array(id()).min(1).optional()), ("issuedOn", local_date().optional()), ("expiresOn", local_date().optional())]),
                output: z::object([("invoice", invoice().nullable()), ("estimate", estimate().nullable())]),
                bearer: Some((vec!["estimate.recipients.url"], RoleAction::Send)),
                tables: vec!["payments.invoices", "payments.estimates", "payments.sequences"],
                action_class: ActionClass::Reversible,
                includes: vec![INVOICE_CREATE, ESTIMATE_CREATE],
                examples: vec![json!({ "id": EXAMPLE_ID, "contactId": EXAMPLE_ID })],
                handler: handler(use_template),
                ..Tool::default()
            },
        ),
    ]
}
