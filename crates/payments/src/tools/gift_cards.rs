// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{Ctx, kept};
use madops_base::db::Db;
use madops_base::error::{Error, ToolError};
use madops_base::json::{iso_ms, stringify};
use madops_base::params;
use madops_base::record::country::place_language;
use madops_base::record::{Place, place_today, place_zone};
use madops_base::seams::engine::{ScheduledEventInput, due_event, schedule_event};
use madops_base::shared::email_layout::{EmailBlock, email_action_html, email_blocks_html, email_blocks_text};
use madops_base::shared::money::format;
use madops_base::shared::wall_clock::{add_days, instant_at};
use madops_base::shared::words::{labelled, money_said, words};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, RoleAction, Tool, WhenPaused, handler};
use madops_base::z::{self, Schema};
use serde_json::{Map, Value, json};

use crate::card_link_store::business_name;
use crate::common::{Message, NO_WAY, SEND_MESSAGE, Sent, call_error, contact_info, db_of, due_under, invalid, lock_under, log_place, not_found, pay_tool, place_of, snap_place, sql_one, sql_rows, take_referenced, tell, way_to};
use crate::ledger::{lost_to_dispute, refundable_micros};
use crate::schemas::{EXAMPLE_ID, gift_card_listed, id, local_date};
use crate::tools::invoices::visible_contact_or_missing;
use crate::tools::money_tools::{gift_code, gift_listed};
use crate::util::{arr, b, filled, get, ms_of, n, s, st};

const SEND_TOOL: &str = "payments.gift-cards.send";
const DELIVER_TOOL: &str = "payments.gift-cards.deliver";
const DUE: &str = "payments.gift-card-due";
const UPSERT: &str = "contacts.upsert";
const MORNING: &str = "09:00";
pub const MOST_AT_ONCE: i64 = 100;

pub fn gifts_input() -> Schema {
    z::array(z::object([
        ("lineId", id()),
        ("name", z::string().trim().min(1).max(100)),
        ("email", z::string().trim().email().max(320)),
        ("message", z::string().trim().max(200).optional()),
        ("sendOn", local_date().optional().describe("The day its email goes, in the morning where the business is; at once when left out.")),
    ]))
    .describe("For a gift card line that is a present: who it is for, a message and the day to send it. A line left out goes to the payer.")
}

pub async fn gifts_given(ctx: &Ctx, place: &Place, input: &Value, lines: &[Value], payer_email: Option<&str>) -> Result<Value, Error> {
    let given = arr(input, "gifts");
    let today = place_today(db_of(ctx)?, place, ctx.now()).await?;
    let (first, last) = (add_days(&today, -1), add_days(&today, 366));
    let mut named: Vec<&Value> = Vec::new();
    for (i, gift) in given.iter().enumerate() {
        let line = get(gift, "lineId");
        if named.contains(&line) || !lines.iter().any(|l| b(l, "giftCard") && get(l, "id") == line) {
            return Err(invalid(format!("gifts.{i}.lineId"), "That is not a gift card of this checkout.").into());
        }
        if let Some(day) = s(gift, "sendOn")
            && (day.as_str() < &*first || day.as_str() > &*last)
        {
            return Err(invalid(format!("gifts.{i}.sendOn"), "Choose a day from today to a year ahead.").into());
        }
        named.push(line);
    }
    if payer_email.is_none() && lines.iter().any(|l| b(l, "giftCard") && !named.contains(&get(l, "id"))) {
        return Err(invalid("customer", "Give an email address to send the gift card to.").into());
    }
    Ok(json!(given))
}

pub fn presents_of(customer: &Value) -> Value {
    json!(arr(customer, "gifts").iter().map(|g| json!({ "name": get(g, "name"), "on": get(g, "sendOn") })).collect::<Vec<_>>())
}

pub fn card_lines_micros(lines: &[Value]) -> i64 {
    lines.iter().filter(|l| b(l, "giftCard")).map(|l| n(l, "totalMicros")).sum()
}

pub async fn issue_sold(ctx: &Ctx, place: &Place, order_id: &str) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let order = sql_one(
        db,
        "SELECT o.lines, o.currency, o.contact_id, k.email, k.customer -> 'gifts' AS gifts FROM payments.orders o
           LEFT JOIN payments.checkouts k ON k.sub_account_id = o.sub_account_id AND k.account_id = o.account_id AND k.id = o.checkout_id
          WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), order_id],
    )
    .await?
    .ok_or_else(not_found)?;
    for line in arr(&order, "lines").iter().filter(|l| b(l, "giftCard") && n(l, "unitMicros") > 0) {
        let gift = arr(&order, "gifts").iter().find(|g| get(g, "lineId") == get(line, "id"));
        let (email, contact_id) = match gift {
            Some(gift) => (s(gift, "email"), None),
            None => (s(&order, "email"), s(&order, "contact_id")),
        };
        let send_at = match gift.and_then(|g| s(g, "sendOn")) {
            Some(day) => Some(iso_ms(instant_at(&day, MORNING, &place_zone(db, place).await?))),
            None => None,
        };
        for unit in 1..=n(line, "quantity") {
            let id = madops_base::ids::new_id();
            let made = db
                .execute(
                    "INSERT INTO payments.gift_cards (sub_account_id, account_id, id, code, initial_micros, balance_micros, currency, contact_id, email, order_id, line_id, unit, send_at, created_at)
                     VALUES ($1, $2, $3, $4, $5, $5, $6, $7, $8, $9, $10, $11, $12, clock_timestamp())
                     ON CONFLICT (sub_account_id, account_id, order_id, line_id, unit) WHERE order_id IS NOT NULL DO NOTHING",
                    params![
                        place.sub_account_id.as_str(),
                        place.account_id.as_str(),
                        id.as_str(),
                        gift_code(),
                        n(line, "unitMicros"),
                        st(&order, "currency"),
                        contact_id.clone(),
                        email.clone(),
                        order_id,
                        st(line, "id"),
                        unit,
                        send_at.clone()
                    ],
                )
                .await?;
            if made == 1 {
                log_place(ctx, "gift-card", place, &id, None).await?;
                keep_delivery(ctx, &id, ctx.now()).await?;
            }
        }
    }
    Ok(())
}

async fn keep_delivery(ctx: &Ctx, id: &str, at: i64) -> Result<(), Error> {
    let mut data = Map::new();
    data.insert("giftCardId".into(), json!(id));
    schedule_event(
        db_of(ctx)?,
        &ScheduledEventInput {
            record_kind: Some("gift-card".into()),
            record_id: Some(id.to_owned()),
            data: Some(data),
            now: Some(ctx.now()),
            tool: Some(DELIVER_TOOL.into()),
            ..ScheduledEventInput::new(format!("gift-card:{id}"), DUE, at)
        },
    )
    .await
}

#[derive(Default)]
pub struct SoldCards {
    pub cards: Vec<Value>,
    pub spent: i64,
    pub unspent: i64,
    held: i64,
}

impl SoldCards {
    pub fn most(&self) -> Option<i64> {
        (!self.cards.is_empty()).then(|| (self.held - self.spent).max(0))
    }

    pub fn spare(&self) -> i64 {
        (self.held - self.spent - self.unspent).max(0)
    }

    fn fullest(&self, line_id: &str, quantity: i64) -> Vec<usize> {
        let mut of_line: Vec<usize> = (0..self.cards.len()).filter(|i| st(&self.cards[*i], "line_id") == line_id && n(&self.cards[*i], "balance_micros") > 0).collect();
        of_line.sort_by_key(|i| std::cmp::Reverse(n(&self.cards[*i], "balance_micros")));
        of_line.truncate(quantity.max(0) as usize);
        of_line
    }

    pub fn worth(&self, line_id: &str, quantity: i64) -> Option<i64> {
        let picked = self.fullest(line_id, quantity);
        (picked.len() as i64 == quantity).then(|| picked.into_iter().map(|i| n(&self.cards[i], "balance_micros")).sum())
    }

    pub fn too_much(&self, most: i64, currency: &str) -> ToolError {
        let gone = format(self.spent, currency);
        invalid(
            "amount",
            if most == 0 { format!("{gone} of this order's gift cards is spent, so nothing is left to refund.") } else { format!("{gone} of this order's gift cards is spent, so at most {} can be refunded.", format(most, currency)) },
        )
    }
}

pub fn taken_off(card: &Value) -> i64 {
    arr(card, "refunds").iter().filter(|r| !b(r, "failed")).map(|r| n(r, "amountMicros")).sum()
}

async fn cards_of(db: &Db, place: &Place, order_id: &str, lock: bool) -> Result<Vec<Value>, Error> {
    sql_rows(
        db,
        &format!("SELECT * FROM payments.gift_cards WHERE sub_account_id = $1 AND account_id = $2 AND order_id = $3 AND deleted_at IS NULL ORDER BY id{}", if lock { " FOR UPDATE" } else { "" }),
        params![place.sub_account_id.as_str(), place.account_id.as_str(), order_id],
    )
    .await
}

pub async fn sold_cards(db: &Db, place: &Place, order_id: Option<&str>, lock: bool) -> Result<SoldCards, Error> {
    let Some(order_id) = order_id else { return Ok(SoldCards::default()) };
    let cards = cards_of(db, place, order_id, lock).await?;
    if cards.is_empty() {
        return Ok(SoldCards::default());
    }
    let payments = sql_rows(
        db,
        "SELECT * FROM payments.payments WHERE sub_account_id = $1 AND account_id = $2 AND order_id = $3 AND method <> 'gift-card' AND NOT duplicate AND deleted_at IS NULL",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), order_id],
    )
    .await?;
    let mut held = 0;
    for payment in &payments {
        held += refundable_micros(payment, lost_to_dispute(db, place, &st(payment, "id")).await?);
    }
    let unspent = cards.iter().map(|c| n(c, "balance_micros")).sum();
    let spent = cards.iter().map(|c| n(c, "initial_micros") - n(c, "balance_micros") - taken_off(c)).sum();
    Ok(SoldCards { cards, spent, unspent, held })
}

pub async fn cut_sold(ctx: &Ctx, place: &Place, order_id: Option<&str>, by: &str, amount: i64, named: &[(String, i64)]) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let sold = sold_cards(db, place, order_id, true).await?;
    if sold.cards.iter().any(|c| arr(c, "refunds").iter().any(|r| st(r, "id") == by)) {
        return Ok(());
    }
    let mut cuts = vec![0; sold.cards.len()];
    let mut of_named = amount;
    for (line_id, quantity) in named {
        for at in sold.fullest(line_id, *quantity) {
            cuts[at] = of_named.min(n(&sold.cards[at], "balance_micros"));
            of_named -= cuts[at];
        }
    }
    let mut over = (sold.spent + sold.unspent - cuts.iter().sum::<i64>() - sold.held).max(0);
    for (card, cut) in sold.cards.iter().zip(&mut cuts) {
        let more = over.min(n(card, "balance_micros") - *cut);
        *cut += more;
        over -= more;
    }
    for (card, cut) in sold.cards.iter().zip(cuts).filter(|(_, cut)| *cut > 0) {
        let mut refunds = arr(card, "refunds").to_vec();
        refunds.push(json!({ "id": by, "amountMicros": cut }));
        write_balance(ctx, place, card, n(card, "balance_micros") - cut, refunds).await?;
    }
    Ok(())
}

pub async fn uncut_sold(ctx: &Ctx, place: &Place, order_id: &str, by: &str) -> Result<(), Error> {
    for card in cards_of(db_of(ctx)?, place, order_id, true).await? {
        let mut refunds = arr(&card, "refunds").to_vec();
        let mut back = 0;
        for refund in refunds.iter_mut().filter(|r| st(r, "id") == by && !b(r, "failed")) {
            back += n(refund, "amountMicros");
            refund["failed"] = json!(true);
        }
        if back > 0 {
            write_balance(ctx, place, &card, n(&card, "balance_micros") + back, refunds).await?;
        }
    }
    Ok(())
}

async fn write_balance(ctx: &Ctx, place: &Place, card: &Value, balance: i64, refunds: Vec<Value>) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let id = st(card, "id");
    let before = snap_place(db, "gift-card", place, &id).await?;
    db.query(
        "UPDATE payments.gift_cards SET balance_micros = $4, refunds = $5::jsonb, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str(), balance, stringify(&Value::Array(refunds))],
    )
    .await?;
    log_place(ctx, "gift-card", place, &id, before.as_ref()).await?;
    Ok(())
}

async fn card_by_id(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<Value>, Error> {
    sql_one(
        db,
        &format!(
            "SELECT g.*, o.number AS order_number FROM payments.gift_cards g
               LEFT JOIN payments.orders o ON o.sub_account_id = g.sub_account_id AND o.account_id = g.account_id AND o.id = g.order_id
              WHERE g.sub_account_id = $1 AND g.account_id = $2 AND g.id = $3 AND g.deleted_at IS NULL{}",
            if lock { " FOR UPDATE OF g" } else { "" }
        ),
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id],
    )
    .await
}

struct Present {
    from: Option<String>,
    name: Option<String>,
    message: Option<String>,
}

async fn present_of(db: &Db, place: &Place, card: &Value) -> Result<Option<Present>, Error> {
    let told = sql_one(
        db,
        "SELECT k.customer FROM payments.orders o JOIN payments.checkouts k ON k.sub_account_id = o.sub_account_id AND k.account_id = o.account_id AND k.id = o.checkout_id
          WHERE o.sub_account_id = $1 AND o.account_id = $2 AND o.id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), s(card, "order_id")],
    )
    .await?;
    Ok(told.as_ref().map(|t| get(t, "customer")).and_then(|customer| {
        let gift = arr(customer, "gifts").iter().find(|g| get(g, "lineId") == get(card, "line_id"))?;
        let from = ["firstName", "lastName"].iter().filter_map(|key| filled(customer, key)).collect::<Vec<_>>().join(" ");
        Some(Present { from: Some(from).filter(|f| !f.is_empty()), name: filled(gift, "name"), message: filled(gift, "message") })
    }))
}

pub async fn send_card(ctx: &Ctx, place: &Place, card: &Value, contact_id: &str, key: Option<String>) -> Result<Sent, Error> {
    let db = db_of(ctx)?;
    let way = match filled(card, "email") {
        Some(email) => Some(("email", email)),
        None => contact_info(db, place, Some(contact_id)).await?.as_ref().and_then(way_to),
    };
    let Some(way) = way else { return Ok(Sent { sent: false, reason: Some(NO_WAY.to_owned()), stored: false, message_id: None, goes_at: None }) };
    let business = business_name(db, place).await?;
    let present = present_of(db, place, card).await?;
    let language = place_language(db, place).await?;
    let worth = money_said(language, n(card, "balance_micros"), &st(card, "currency"));
    let from = present.as_ref().and_then(|p| p.from.clone()).unwrap_or_default();
    let say = |key: &str| words(language, key, &[("business", &business), ("amount", &worth), ("from", &from)]);
    let by_hand = get(card, "order_id").is_null() && !business.is_empty();
    let (headline, subject) = match present.as_ref().map(|p| p.from.is_some()) {
        Some(true) => ("server.giftCard.sent", "server.giftCard.sentFrom"),
        Some(false) => ("server.giftCard.got", "server.giftCard.gotFrom"),
        None if by_hand => ("server.giftCard.subject", "server.giftCard.subject"),
        None => ("server.giftCard.subjectNoBusiness", "server.giftCard.yoursFrom"),
    };
    let subject = say(if business.is_empty() { headline } else { subject });
    let mut blocks = vec![EmailBlock::Heading { text: say(headline) }];
    if let Some(message) = present.as_ref().and_then(|p| p.message.clone()) {
        blocks.push(EmailBlock::Quote { text: message, label: present.and_then(|p| p.from) });
    }
    blocks.push(EmailBlock::Rows { rows: vec![(say("server.giftCard.code"), st(card, "code")), (say("server.giftCard.value"), worth.clone())] });
    let pay = say(if business.is_empty() { "server.giftCard.useNoBusiness" } else { "server.giftCard.use" });
    blocks.push(EmailBlock::Text { text: format!("{pay} {}", say("server.giftCard.online")) });
    blocks.push(EmailBlock::Note { text: say("server.giftCard.note") });
    let site = sql_one(db, "SELECT contact ->> 'website' AS website FROM client_settings WHERE sub_account_id = $1 AND account_id = $2", params![place.sub_account_id.as_str(), place.account_id.as_str()])
        .await?
        .and_then(|r| filled(&r, "website"))
        .filter(|w| w.starts_with("https://") || w.starts_with("http://"));
    let (mut text, mut html) = (email_blocks_text(language, &blocks), email_blocks_html(language, &blocks));
    let headline = if by_hand { "server.giftCard.subjectNoBusiness" } else { headline };
    let mut short = format!("{}. {}. {pay}", say(headline), labelled(language, &say("server.giftCard.code"), &st(card, "code")));
    let action = site.map(|url| (say(if business.is_empty() { "server.giftCard.spend" } else { "server.giftCard.goTo" }), url));
    if let Some((label, url)) = &action {
        text.push_str(&format!("\n\n{}", labelled(language, label, url)));
        html.push_str(&email_action_html(label, url));
        short.push_str(&format!(" {url}"));
    }
    tell(ctx, way, Message { contact_id: contact_id.to_owned(), channel: "email".into(), to: None, subject, body: text.clone(), key, email: Some((text, html)), action }, short).await
}

async fn contact_for(ctx: &Ctx, email: &str, name: Option<&str>) -> Result<Option<String>, Error> {
    let mut ask = json!({ "email": email, "blanksOnly": true });
    if let Some(name) = name {
        let split = madops_base::shared::person_name::split_name(name);
        for (key, part) in [("firstName", split.first_name), ("lastName", split.last_name)] {
            if let Some(part) = part {
                ask[key] = json!(part);
            }
        }
    }
    Ok(s(get(&call_error(ctx.tools().call(UPSERT, ask).await?)?, "contact"), "id"))
}

async fn keep_receiver(ctx: &Ctx, place: &Place, card: &Value, contact_id: &str, email: Option<&str>) -> Result<(), Error> {
    if s(card, "contact_id").as_deref() == Some(contact_id) && s(card, "email").as_deref() == email {
        return Ok(());
    }
    let db = db_of(ctx)?;
    let id = st(card, "id");
    let before = snap_place(db, "gift-card", place, &id).await?;
    db.query(
        "UPDATE payments.gift_cards SET contact_id = $4, email = $5, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id.as_str(), contact_id, email],
    )
    .await?;
    log_place(ctx, "gift-card", place, &id, before.as_ref()).await?;
    Ok(())
}

pub async fn mark_sent(ctx: &Ctx, place: &Place, id: &str) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let before = snap_place(db, "gift-card", place, id).await?;
    db.query(
        "UPDATE payments.gift_cards SET sent_at = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3",
        params![place.sub_account_id.as_str(), place.account_id.as_str(), id, iso_ms(ctx.now())],
    )
    .await?;
    log_place(ctx, "gift-card", place, id, before.as_ref()).await?;
    Ok(())
}

async fn deliver(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let id = filled(get(&input, "data"), "giftCardId");
    let seen = match &id {
        Some(id) => card_by_id(db, &place, id, false).await?,
        None => None,
    };
    let mut receiver = seen.as_ref().and_then(|c| s(c, "contact_id"));
    if let (None, Some(card)) = (&receiver, &seen)
        && let Some(email) = filled(card, "email")
    {
        let name = present_of(db, &place, card).await?.and_then(|p| p.name);
        receiver = contact_for(&ctx, &email, name.as_deref()).await?;
    }
    take_referenced(&ctx, &place, std::slice::from_ref(&receiver), &[]).await?;
    let (is_due, card) = due_under(&ctx, &place, &st(&input, "eventId"), "gift-card", id.as_deref(), |id| {
        let place = place.clone();
        async move { card_by_id(db, &place, &id, true).await }
    })
    .await?;
    let not_sent = |reason: Option<String>| json!({ "sent": false, "reason": reason });
    let (Some(card), Some(receiver)) = (card.filter(|c| is_due && get(c, "sent_at").is_null() && n(c, "balance_micros") > 0), receiver) else {
        return Ok(kept(&ctx, not_sent(None)));
    };
    let id = st(&card, "id");
    keep_receiver(&ctx, &place, &card, &receiver, s(&card, "email").as_deref()).await?;
    if let Some(at) = ms_of(get(&card, "send_at")).filter(|at| *at > ctx.now()) {
        keep_delivery(&ctx, &id, at).await?;
        return Ok(not_sent(None));
    }
    let sent = send_card(&ctx, &place, &card, &receiver, Some(format!("gift-card:{id}"))).await?;
    if !sent.sent {
        return Ok(kept(&ctx, not_sent(sent.reason)));
    }
    mark_sent(&ctx, &place, &id).await?;
    Ok(json!({ "sent": true, "reason": sent.reason }))
}

async fn send(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx)?;
    let db = db_of(&ctx)?;
    let id = st(&input, "id");
    let seen = card_by_id(db, &place, &id, false).await?.ok_or_else(not_found)?;
    if let Some(contact) = s(&seen, "contact_id") {
        visible_contact_or_missing(&ctx, &place, &contact, "contact", true).await?;
    }
    let asked = filled(&input, "email");
    let email = asked.clone().or_else(|| filled(&seen, "email"));
    let receiver = match (&asked, s(&seen, "contact_id"), &email) {
        (None, Some(contact), _) => Some(contact),
        (_, _, Some(email)) => contact_for(&ctx, email, None).await?,
        _ => None,
    };
    let card = lock_under(&ctx, &place, "gift-card", std::slice::from_ref(&id), || card_by_id(db, &place, &id, true), std::slice::from_ref(&receiver), &[]).await?.ok_or_else(not_found)?;
    if n(&card, "balance_micros") == 0 {
        return Err(invalid("id", "Nothing is left on this gift card, so there is nothing to send.").into());
    }
    let Some(receiver) = receiver.filter(|_| email.is_some() || !get(&card, "contact_id").is_null()) else {
        return Err(invalid("email", "Give the email address to send this gift card to.").into());
    };
    keep_receiver(&ctx, &place, &card, &receiver, email.as_deref()).await?;
    let mut card = card;
    card["email"] = json!(email);
    let sent = send_card(&ctx, &place, &card, &receiver, None).await?;
    if !sent.sent {
        return Err(invalid("email", sent.reason.unwrap_or_else(|| "The gift card was not sent.".to_owned())).into());
    }
    mark_sent(&ctx, &place, &id).await?;
    let row = card_by_id(db, &place, &id, false).await?.ok_or_else(not_found)?;
    Ok(gift_listed(&row))
}

pub fn tools() -> Vec<Tool> {
    vec![
        pay_tool(
            RoleAction::Edit,
            Tool {
                name: SEND_TOOL,
                title: "Send a gift card again",
                description: "Sends a gift card's code to whoever it is for, now: again, or before the day it was to go. It goes by email, or by text when they have no email address. email names another address to send it to from now on, added as a Contact when none has it. A card with nothing left on it is not sent.",
                input: z::object([("id", id()), ("email", z::string().trim().email().max(320).optional())]),
                output: gift_card_listed(),
                tables: vec!["payments.gift_cards"],
                action_class: ActionClass::Compensatable,
                includes: vec![SEND_MESSAGE, UPSERT],
                examples: vec![json!({ "id": EXAMPLE_ID })],
                handler: handler(send),
                ..Tool::default()
            },
        ),
        pay_tool(
            RoleAction::View,
            Tool {
                name: DELIVER_TOOL,
                title: "Send a gift card that was sold",
                description: "For the engine's timers only: sends a gift card an order bought to whoever it is for, by email, or by text when they have no email address, at once or in the morning of the day the buyer chose, where the business is. One sent already, or refunded meanwhile, is left as it is.",
                input: due_event(),
                output: z::object([("sent", z::boolean()), ("reason", z::string().nullable())]),
                tables: vec!["payments.gift_cards", "messages", "message_dispatches"],
                action_class: ActionClass::Irreversible,
                principals: vec![PrincipalKind::System],
                when_paused: Some(WhenPaused::Hold),
                platform_calls: vec![SEND_MESSAGE, UPSERT],
                examples: vec![json!({ "eventId": EXAMPLE_ID, "type": DUE, "recordKind": "gift-card", "recordId": EXAMPLE_ID, "data": { "giftCardId": EXAMPLE_ID }, "activityId": null, "occurredAt": "2027-02-04T09:00:00.000Z" })],
                handler: handler(deliver),
                ..Tool::default()
            },
        ),
    ]
}
