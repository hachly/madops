// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::context::{Ctx, kept};
use madops_base::db::Db;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::kit::{bearer_text, not_a_guess};
use madops_base::params;
use madops_base::record::Place;
use madops_base::record::country::place_language;
use madops_base::record::util::derived_id;
use madops_base::seams::payment_providers::{CardFieldsRequest, ProviderEvent};
use madops_base::shared::words::words;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, RoleAction, Spends, Tool, UndoRule, VisitorEntry, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::card_link_store::{CARD_LINK_KIND, CardLinkAsked, agree_on_card_link, business_name, confirm_card_setup, make_card_link};
use crate::checkout_theme::{BUSINESS_LOOK_CALLS, business_logo, page_theme};
use crate::common::{
    Message, RowPlace, SEND_MESSAGE, SMS_ESTIMATE, Text, account_of, can_take_payments, db_of, each_once, invalid, lock_under, log_row, not_found, page_links, pay_tool, payable, place_of, plan_ended, price_texts, provider_error, provider_name, provider_of,
    sales_account, send_to_contact, snap, sql_one, sql_rows, staff_and_visitors, take_referenced, texts_estimate, visitor_page_on,
};
use crate::deps::{Deps, deps};
use crate::money::money_of;
use crate::schemas::{EXAMPLE_ID, card_link_page, channel, id, instant, money_input_schema, saved_card, send_result};
use crate::store::{KEPT_FOR_REST_SQL, card_out, card_row, subscription_row};
use crate::tools::invoices::visible_contact_or_missing;
use crate::tools::subscriptions::{OFFER_ACCESS, charged_at_once, paid_in_full, stopped, subscription_card_saved};
use crate::util::{get, iso, s, st};

const PAGE_CALLS: [&str; 4] = [BUSINESS_LOOK_CALLS[0], BUSINESS_LOOK_CALLS[1], BUSINESS_LOOK_CALLS[2], OFFER_ACCESS];

async fn link_by_token(db: &Db, place: &Place, token: &str, lock: bool) -> Result<Option<Value>, Error> {
    sql_one(
        db,
        &format!("SELECT * FROM payments.card_links WHERE sub_account_id = $1 AND account_id = $2 AND token = $3 AND deleted_at IS NULL{}", if lock { " FOR UPDATE" } else { "" }),
        params![place.sub_account_id.as_str(), place.account_id.as_str(), token],
    )
    .await
}

async fn staff_see(ctx: &Ctx, place: &Place, row: &Value) -> Result<(), Error> {
    if ctx.tenant.principal.kind != PrincipalKind::Visitor {
        visible_contact_or_missing(ctx, place, &st(row, "contact_id"), "contact", false).await?;
    }
    Ok(())
}

async fn open_payment(db: &Db, place: &Place, link: &Value) -> Result<Value, Error> {
    let (Some(subscription_id), Some(card_id)) = (s(link, "subscription_id"), s(link, "card_id")) else { return Ok(Value::Null) };
    let tried = sql_one(
        db,
        "SELECT status, amount_micros, currency FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND subscription_id = $3 AND deleted_at IS NULL
          AND (status = 'processing' OR (status = 'succeeded' AND provider_key LIKE '%:card:' || $4::text || '%')) ORDER BY created_at DESC, id DESC LIMIT 1",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), subscription_id.as_str(), card_id.as_str()],
    )
    .await?;
    if let Some(tried) = tried {
        let outcome = if st(&tried, "status") == "succeeded" { "paid" } else { "processing" };
        return Ok(json!({ "outcome": outcome, "amount": money_of(get(&tried, "amount_micros"), &st(&tried, "currency")) }));
    }
    let owes = subscription_row(db, place, &subscription_id, false, None).await?.is_some_and(|sub| st(&sub, "status") == "past-due") && !plan_ended(db, place).await?;
    Ok(if owes { json!({ "outcome": "refused", "amount": null }) } else { Value::Null })
}

async fn ended(db: &Db, place: &Place, link: &Value, open: &Value) -> Result<bool, Error> {
    let Some(id) = s(link, "subscription_id") else { return Ok(false) };
    let Some(sub) = subscription_row(db, place, &id, false, None).await? else { return Ok(true) };
    Ok(st(&sub, "status") == "cancelled" && !(get(open, "outcome") == "paid" && paid_in_full(db, place, &sub).await?))
}

async fn page_out(ctx: &Ctx, deps: &Deps, place: &Place, row: &Value) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let card = match s(row, "card_id") {
        None => None,
        Some(card_id) => card_row(db, place, &card_id).await?,
    };
    let open = open_payment(db, place, row).await?;
    let ended = ended(db, place, row, &open).await?;
    let account = if card.is_none() && !ended { account_of(db, &ctx.tenant, &st(row, "payment_account_id"), false).await? } else { None };
    let fields = match &account {
        Some(account) if can_take_payments(account) => {
            let provider = provider_of(deps, &st(account, "provider")).await?;
            Some((provider.card_fields_or_refusal(CardFieldsRequest { provider_account_id: st(account, "provider_account_id"), setup_id: st(row, "provider_setup_id") }).map_err(provider_error)?, provider_name(provider.as_ref())))
        }
        _ => None,
    };
    let charged_now = if fields.is_some() { charged_at_once(ctx, deps, place, row).await.ok().flatten() } else { None };
    let status = if card.is_some() {
        "saved"
    } else if !get(row, "agreed_at").is_null() {
        "agreed"
    } else {
        "open"
    };
    Ok(json!({
        "business": business_name(db, place).await?,
        "businessLogoUrl": business_logo(ctx, db, place).await?,
        "theme": page_theme(ctx, db, place).await?,
        "agreement": get(row, "agreement_text"),
        "status": status,
        "provider": fields.as_ref().map(|(_, by)| by.clone()),
        "fieldsUrl": fields.map(|(f, _)| f.url),
        "card": card.as_ref().map_or(Value::Null, |c| json!({ "brand": get(c, "brand"), "last4": get(c, "last4"), "expMonth": get(c, "exp_month"), "expYear": get(c, "exp_year") })),
        "openPayment": open,
        "ended": ended,
        "chargedNow": charged_now,
        "expiresAt": iso(get(row, "expires_at")),
    }))
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let contact_id = st(&input, "contactId");
    take_referenced(&ctx, &place, &[Some(contact_id.clone())], &[]).await?;
    let contact = visible_contact_or_missing(&ctx, &place, &contact_id, "contact", false).await?;
    let subscription_id = s(&input, "subscriptionId");
    let subscription = match &subscription_id {
        None => None,
        Some(id) => subscription_row(db, &place, id, true, None).await?,
    };
    let named_account = s(&input, "paymentAccountId");
    if subscription_id.is_some() {
        let Some(sub) = subscription.as_ref().filter(|sub| s(sub, "contact_id").as_deref() == Some(contact_id.as_str())) else {
            return Err(invalid("subscriptionId", "That is not one of this Contact's subscriptions.").into());
        };
        if stopped(sub) {
            return Err(invalid("subscriptionId", "That subscription is ending or has ended, so it takes no new card.").into());
        }
        if st(sub, "status") == "moving" {
            return Err(invalid("subscriptionId", "That subscription is moving to another Payment account: its move link saves its card.").into());
        }
        if named_account.as_ref().is_some_and(|named| Some(named.as_str()) != s(sub, "payment_account_id").as_deref()) {
            return Err(invalid("paymentAccountId", "A subscription keeps its card on the Payment account it renews on: leave paymentAccountId out, or move it with payments.subscriptions.move.").into());
        }
    }
    let account = if let Some(sub) = &subscription {
        account_of(db, &ctx.tenant, &st(sub, "payment_account_id"), false).await?
    } else if let Some(named) = &named_account {
        Some(account_of(db, &ctx.tenant, named, false).await?.ok_or_else(not_found)?)
    } else {
        sales_account(db, &place).await?
    };
    let business = business_name(db, &place).await?;
    let language = place_language(db, &place).await?;
    let (subject, asked, nameless, action) = if subscription.is_some() {
        ("server.card.updateSubject", "server.card.update", "server.card.updateNoBusiness", "server.card.updateAction")
    } else {
        ("server.card.saveSubject", "server.card.save", "server.card.saveNoBusiness", "server.card.saveAction")
    };
    let text_of = |url: &str| words(language, if business.is_empty() { nameless } else { asked }, &[("business", &business), ("link", url)]);
    let channels: Vec<String> = get(&input, "channels").as_array().map(|a| a.iter().filter_map(|c| c.as_str().map(str::to_owned)).collect()).unwrap_or_default();
    let phone = s(&contact, "phone").filter(|p| !p.is_empty());
    if channels.iter().any(|c| c == "sms") && phone.is_some() {
        let probe = page_links(&deps, &place).await?.card(&"x".repeat(64));
        price_texts(&ctx, &[Text { contact_id: st(&contact, "id"), to: phone.clone(), body: text_of(&probe) }]).await?;
    }
    let account = payable(account, "paymentAccountId")?;
    let made = make_card_link(
        &ctx,
        &deps,
        &place,
        CardLinkAsked {
            contact_id: &contact_id,
            account: &account,
            agreement: s(&input, "agreement").as_deref(),
            subscription: subscription.as_ref().map(|sub| (get(sub, "id").as_str().unwrap_or_default(), "card")),
            agreed: false, only_for: None
        },
    )
    .await?;
    let link_id = st(&made, "id");
    let url = st(&made, "url");
    let mut results: Vec<Value> = Vec::new();
    for channel in each_once(&channels) {
        let to = if channel == "sms" { phone.clone() } else { s(&contact, "email").filter(|e| !e.is_empty()) };
        let Some(to) = to else {
            let name = s(&contact, "name").filter(|n| !n.is_empty()).unwrap_or_else(|| "The Contact".to_owned());
            results.push(json!({ "channel": channel, "sent": false, "reason": format!("{name} has no {}.", if channel == "sms" { "phone" } else { "email" }) }));
            continue;
        };
        let sent = send_to_contact(
            &ctx,
            Message {
                contact_id: st(&contact, "id"),
                channel: channel.clone(),
                to: Some(to),
                subject: words(language, subject, &[]),
                body: text_of(&url),
                key: Some(format!("{link_id}:{channel}")),
                email: None,
                action: Some((words(language, action, &[]), url.clone())),
            },
        )
        .await?;
        results.push(json!({ "channel": channel, "sent": sent.sent, "reason": sent.reason }));
    }
    if !results.is_empty() && !results.iter().any(|r| r["sent"] == json!(true)) {
        let reasons: Vec<String> = results.iter().map(|r| r["reason"].as_str().unwrap_or_default().to_owned()).collect();
        return Err(invalid("channels", format!("The link was not sent: {}", reasons.join(" "))).into());
    }
    Ok(json!({ "id": link_id, "url": url, "expiresAt": iso(get(&made, "expiresAt")), "results": results }))
}

async fn page(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let row = link_by_token(db_of(&ctx)?, &place, &st(&input, "token"), false).await?.ok_or_else(not_found)?;
    staff_see(&ctx, &place, &row).await?;
    page_out(&ctx, &deps, &place, &row).await
}

async fn confirm(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let deps = deps(&ctx)?;
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let token = st(&input, "token");
    let found = link_by_token(db, &place, &token, false).await?.ok_or_else(not_found)?;
    let row = lock_under(&ctx, &place, "card-link", &[st(&found, "id")], || link_by_token(db, &place, &token, true), &[], &[]).await?;
    let row = row.ok_or_else(not_found)?;
    staff_see(&ctx, &place, &row).await?;
    if !get(&row, "card_id").is_null() {
        let out = page_out(&ctx, &deps, &place, &row).await?;
        return Ok(kept(&ctx, out));
    }
    if ended(db, &place, &row, &Value::Null).await? {
        return Err(invalid("token", "This subscription has ended, so it takes no card.").into());
    }
    let account = account_of(db, &ctx.tenant, &st(&row, "payment_account_id"), false).await?;
    let Some(account) = account.filter(can_take_payments) else {
        return Err(invalid("token", "This link cannot save a card any more: its Payment account cannot take payments.").into());
    };
    if let Some(shown) = input.get("confirmTotal")
        && *shown != charged_at_once(&ctx, &deps, &place, &row).await.ok().flatten().unwrap_or(Value::Null)
    {
        return Err(invalid("confirmTotal", "What is charged now has changed. Check it, then save the card.").into());
    }
    let row_place = RowPlace::from(&place);
    let row_id = st(&row, "id");
    let before = snap(db, "card-link", &row_place, &row_id, false).await?;
    agree_on_card_link(db, &st(&row, "token")).await?;
    log_row(&ctx, "card-link", &row_place, &row_id, before.as_ref()).await?;
    let confirmed = confirm_card_setup(&deps, &account, &st(&row, "provider_setup_id"), &st(&input, "card"), "card").await?;
    let after = link_by_token(db, &place, &token, false).await?.ok_or_else(not_found)?;
    let mut out = page_out(&ctx, &deps, &place, &after).await?;
    out["check"] = confirmed.check.map_or(Value::Null, |c| json!({ "url": c.url }));
    Ok(out)
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let given = |key: &str| input.get(key).and_then(Value::as_str);
    if given("contactId").is_none() && given("id").is_none() {
        return Err(invalid("contactId", "Name a Contact or a card.").into());
    }
    let cards = sql_rows(
        db_of(&ctx)?,
        &format!("SELECT * FROM payments.cards k WHERE sub_account_id = $1 AND account_id = $2 AND ($3::uuid IS NULL OR contact_id = $3) AND ($4::uuid IS NULL OR id = $4) AND deleted_at IS NULL AND removed_at IS NULL AND ($5 OR NOT {KEPT_FOR_REST_SQL}) ORDER BY created_at, id"),
        params![place.sub_account_id.as_str(), place.account_id.as_str(), given("contactId"), given("id"), input["alsoKept"] == true],
    )
    .await?;
    let contact_id = given("contactId").map(str::to_owned).or_else(|| cards.first().map(|card| st(card, "contact_id"))).ok_or_else(not_found)?;
    visible_contact_or_missing(&ctx, &place, &contact_id, "contact", false).await?;
    Ok(json!({ "cards": cards.iter().map(card_out).collect::<Vec<_>>() }))
}

fn word(data: &serde_json::Map<String, Value>, key: &str) -> Option<String> {
    data.get(key).and_then(Value::as_str).filter(|v| !v.is_empty()).map(str::to_owned)
}

fn whole(data: &serde_json::Map<String, Value>, key: &str) -> Option<i64> {
    let v = data.get(key)?;
    if let Some(i) = v.as_i64() {
        return (i.abs() <= 9_007_199_254_740_991).then_some(i);
    }
    v.as_f64().filter(|f| f.fract() == 0.0 && f.abs() <= 9_007_199_254_740_991.0).map(|f| f as i64)
}

pub async fn card_saved(ctx: &Ctx, deps: &Deps, account: &Value, place: &Place, event: &ProviderEvent) -> Result<bool, Error> {
    let db = db_of(ctx)?;
    let data = &event.data;
    let (Some(setup_id), Some(token), Some(brand), Some(last4), Some(exp_month), Some(exp_year)) =
        (word(data, "setupId"), word(data, "token"), word(data, "brand"), word(data, "last4"), whole(data, "expMonth"), whole(data, "expYear"))
    else {
        return Ok(false);
    };
    if !(last4.len() == 4 && last4.bytes().all(|c| c.is_ascii_digit())) {
        return Ok(false);
    }
    let link = sql_one(
        db,
        "SELECT * FROM payments.card_links WHERE sub_account_id = $1 AND account_id = $2 AND payment_account_id = $3 AND provider_setup_id = $4 AND deleted_at IS NULL FOR UPDATE",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), st(account, "id"), setup_id.as_str()],
    )
    .await?;
    let Some(link) = link else {
        if event.type_ != "card.saved" {
            return Ok(false);
        }
        return Err(ToolError::new(ErrorCode::InvalidInput, "No card link holds this card setup yet; send the event again.").into());
    };
    if !get(&link, "card_id").is_null() {
        return Ok(false);
    }
    if get(&link, "agreed_at").is_null() {
        return Err(ToolError::new(ErrorCode::InvalidInput, "No one has agreed on this card link yet, so the card is not saved; send the event again once they have.").into());
    }
    let id = derived_id(&["saved-card", &st(&link, "id"), &token]);
    db.execute(
        "INSERT INTO payments.cards (sub_account_id, account_id, id, contact_id, payment_account_id, provider_token, brand, last4, exp_month, exp_year, agreement_text, agreement_at, created_at)
     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, clock_timestamp())",
        params![
            place.sub_account_id.as_str(),
            place.account_id.as_str(),
            id.as_str(),
            st(&link, "contact_id"),
            st(account, "id"),
            token.as_str(),
            brand.as_str(),
            last4.as_str(),
            exp_month,
            exp_year,
            st(&link, "agreement_text"),
            st(&link, "agreed_at")
        ],
    )
    .await?;
    let row_place = RowPlace::from(place);
    log_row(ctx, "saved-card", &row_place, &id, None).await?;
    let link_id = st(&link, "id");
    let before = snap(db, "card-link", &row_place, &link_id, false).await?;
    let saved = sql_one(db, "SELECT payments.card_link_saved($1, $2) AS saved", params![link_id.as_str(), id.as_str()]).await?;
    if saved.as_ref().map(|r| get(r, "saved")) != Some(&json!(true)) {
        return Err(Error::other("the card link did not take the card the provider saved"));
    }
    log_row(ctx, "card-link", &row_place, &link_id, before.as_ref()).await?;
    if let (Some(subscription_id), Some(change)) = (s(&link, "subscription_id"), s(&link, "subscription_change")) {
        subscription_card_saved(ctx, deps, place, &json!({ "subscriptionId": subscription_id, "change": change, "paymentAccountId": st(account, "id") }), &id).await?;
    }
    Ok(true)
}

pub fn tools() -> Vec<Tool> {
    vec![
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: "payments.card-links.create",
                title: "Send a link to save a card",
                description: "Use this to get a card on file, or to change the card a running subscription is paid with (subscriptionId). Makes a link where a Contact saves a card for later charges, in the provider's hosted fields, agreeing to the wording shown (the agreement given, or the Sub-account's standard wording), and sends it by email or SMS when channels are given. The card is held at the Payment account named, or the one new sales use, and shows on the Contact once the provider confirms it. The link works for 29 days.",
                input: z::object([
                    ("contactId", id()),
                    ("channels", z::array(channel()).default(json!([]))),
                    ("paymentAccountId", id().optional()),
                    ("agreement", z::string().trim().min(1).optional()),
                    ("subscriptionId", id().optional().describe("The Contact's running subscription the card is for: the card saved becomes its card, on its own Payment account, and pays it at once when it is past due.")),
                ]),
                output: z::object([("id", id()), ("url", z::string()), ("expiresAt", instant()), ("results", z::array(send_result()))]),
                tables: vec!["payments.card_links"],
                action_class: ActionClass::Irreversible,
                undo: UndoRule::none("A link sent cannot be taken back; a card saved through it is removed with payments.cards.remove."),
                includes: vec![SEND_MESSAGE, SMS_ESTIMATE],
                spends: Some(Spends {
                    estimate: Arc::new(|input: &Value, price| {
                        let texts = i64::from(get(input, "channels").as_array().is_some_and(|a| a.iter().any(|c| c == "sms")));
                        texts_estimate(price, texts, "Texts through conversations.send")
                    }),
                    reserve: None,
                    when_refused: None,
                    named: None,
                }),
                examples: vec![json!({ "contactId": EXAMPLE_ID, "channels": ["email"] })],
                handler: handler(create),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.card-links.page",
                includes: PAGE_CALLS.to_vec(),
                title: "Open a link to save a card",
                description: "What a link to save a card shows: who asks, the wording the Contact agrees to, the provider's hosted card fields, and the card once the provider has confirmed it.",
                input: z::object([("token", bearer_text(z::string().min(1)))]),
                output: card_link_page(),
                tables: vec![],
                action_class: ActionClass::Read,
                principals: staff_and_visitors(),
                visitor: Some(VisitorEntry { may_call: PAGE_CALLS.to_vec(), ..visitor_page_on(CARD_LINK_KIND, "token") }),
                examples: vec![json!({ "token": "card-link-token" })],
                handler: handler(page),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::Create,
            Tool {
                name: "payments.card-links.confirm",
                includes: PAGE_CALLS.to_vec(),
                title: "Save a card through its link",
                description: "The Contact on a link to save a card agrees to the wording it shows and hands the card from the provider's hosted fields (their token, never a card number) to the provider, which checks it with the bank. The card is saved, with the agreement and its time, once the provider confirms it with its signed event. When the bank asks the Contact for its own check (3D Secure), it answers that check, which the page shows in a frame; the card is saved once they pass it. A card the provider refuses records nothing.",
                input: z::object([("token", bearer_text(z::string().min(1))), ("card", not_a_guess(z::string().min(1))), ("confirmTotal", money_input_schema().nullable().optional().describe("The chargedNow the page showed: refused, with no card saved, when it changed since."))]),
                output: card_link_page(),
                tables: vec!["payments.card_links"],
                action_class: ActionClass::Irreversible,
                undo: UndoRule::none("A card handed to the provider cannot be taken back; remove a saved card with payments.cards.remove."),
                principals: staff_and_visitors(),
                visitor: Some(VisitorEntry { may_call: PAGE_CALLS.to_vec(), ..visitor_page_on(CARD_LINK_KIND, "token") }),
                examples: vec![json!({ "token": "card-link-token", "card": "tok_fake_visa" })],
                handler: handler(confirm),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: "payments.cards.list",
                title: "List a Contact's saved cards",
                description: "A Contact's saved cards, oldest first, as their record shows them: brand, last four digits, expiry, the Payment account holding each, and the agreement to future charges with its time. Removed cards are left out, and so is a card kept only for the rest of a booking unless asked for (alsoKept): nothing else can be charged to it. Name the Contact (contactId), or one card (id).",
                input: z::object([("contactId", id().optional()), ("id", id().optional()), ("alsoKept", z::boolean().optional())]),
                output: z::object([("cards", z::array(saved_card()))]),
                tables: vec![],
                action_class: ActionClass::Read,
                examples: vec![json!({ "contactId": EXAMPLE_ID })],
                handler: handler(list),
                ..Tool::default()
            },
        ),
    ]
}
