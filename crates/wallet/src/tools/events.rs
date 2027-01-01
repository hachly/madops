// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use futures::future::BoxFuture;
use madops_base::context::{BusinessEventInput, Ctx, Place};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::ids::uuidv7;
use madops_base::kit::wallet_top_up_page;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, UndoRule};
use madops_base::z;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::common::{failed, migrator, not_copied, say, service, sub_name, tool_handler};
use super::topups::{RETRY_KEY, TOPUP_COLUMNS, TopUpRow, ask_key_of, charge_client_top_up, charge_top_up, top_up_row};
use super::views::sub_wallet;
use crate::close::Actor;
use crate::db::{R, at, text};
use crate::deps::Deps;
use crate::disputes::DisputeAsk;
use crate::money::M;
use crate::wallet::{dispute_key, dispute_won_key};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderEvent {
    pub provider: String,
    pub payment_account_id: String,
    pub account_id: Option<String>,
    pub id: String,
    #[serde(rename = "type")]
    pub type_: String,
    pub data: Map<String, Value>,
}

fn big(v: Option<&Value>) -> M {
    match v {
        Some(Value::Number(n)) => match n.as_i64() {
            Some(i) if i.unsigned_abs() <= 9_007_199_254_740_991 => M::from(i),
            _ => 0,
        },
        Some(Value::String(s)) => {
            let digits = s.strip_prefix('-').unwrap_or(s);
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) { s.parse().unwrap_or(0) } else { 0 }
        }
        _ => 0,
    }
}

fn data_str<'a>(event: &'a ProviderEvent, key: &str) -> Option<&'a str> {
    event.data.get(key).and_then(Value::as_str)
}

async fn alert(deps: &Deps, kind: &str, event: &ProviderEvent, detail: &[(&str, String)]) -> R<()> {
    let mut body = Map::new();
    body.insert("provider".into(), json!(event.provider));
    body.insert("paymentAccount".into(), json!(event.payment_account_id));
    body.insert("event".into(), json!(event.id));
    body.insert("type".into(), json!(event.type_));
    for (k, v) in detail {
        body.insert((*k).to_owned(), json!(v));
    }
    migrator(deps)?
        .execute(
            "insert into wallet.internal_alert (id, kind, account_id, sub_account_id, detail, created_at) values ($1, $2, $3, null, $4, $5)",
            &[Param::from(uuidv7(deps.now())), Param::from(kind), Param::from(event.account_id.clone()), Param::from(Value::Object(body).to_string()), at(deps.now())],
        )
        .await?;
    Ok(())
}

#[derive(Clone, Debug)]
pub struct DisputeApplied {
    pub funded: &'static str,
    pub account_id: String,
    pub sub_account_id: Option<String>,
    pub won: bool,
    pub refunded: bool,
    pub amount: M,
    pub currency: String,
}

#[derive(Clone, Debug, Default)]
pub struct Applied {
    pub applied: bool,
    pub dispute: Option<DisputeApplied>,
}

pub fn apply_provider_event<'a>(deps: &'a Deps, event: &'a ProviderEvent) -> BoxFuture<'a, R<Applied>> {
    Box::pin(async move {
        let key = format!("{}:{}:{}", event.provider, event.payment_account_id, event.id);
        let pool = migrator(deps)?;
        let seen = pool.query("select 1 from wallet.provider_event where event_key = $1", &[Param::from(key.as_str())]).await?;
        if !seen.is_empty() {
            return Ok(Applied::default());
        }
        let done = match apply(deps, event).await? {
            Ok(done) => done,
            Err(payment_ref) => {
                pool.execute(
                    "insert into wallet.waiting_provider_event (event_key, account_id, payment_ref, event, received_at) values ($1, $2, $3, $4, $5) on conflict (event_key) do nothing",
                    &[Param::from(key.as_str()), Param::from(event.account_id.clone()), Param::from(payment_ref), Param::from(serde_json::to_string(event)?), at(deps.now())],
                )
                .await?;
                return Ok(Applied::default());
            }
        };
        pool.execute(
            "insert into wallet.provider_event (event_key, type, applied, received_at) values ($1, $2, $3, $4) on conflict (event_key) do nothing",
            &[Param::from(key.as_str()), Param::from(event.type_.as_str()), Param::from(done.applied), at(deps.now())],
        )
        .await?;
        Ok(done)
    })
}

pub async fn apply_waiting(deps: &Deps, payment_ref: Option<&str>) -> R<()> {
    let Some(payment_ref) = payment_ref.filter(|p| !p.is_empty()) else { return Ok(()) };
    let pool = migrator(deps)?;
    let rows = pool.query("select event_key, event from wallet.waiting_provider_event where payment_ref = $1 order by received_at", &[Param::from(payment_ref)]).await?;
    for waiting in &rows {
        let event: ProviderEvent = serde_json::from_value(waiting.value("event"))?;
        apply_provider_event(deps, &event).await?;
        pool.execute("delete from wallet.waiting_provider_event where event_key = $1", &[Param::from(text(waiting, "event_key"))]).await?;
    }
    Ok(())
}

pub fn dispute_attention_key(sub_account_id: &str) -> String {
    format!("wallet-dispute:{sub_account_id}")
}

async fn dispute_attention(deps: &Deps, d: &DisputeApplied) -> Result<Option<Map<String, Value>>, Error> {
    let (true, Some(sub)) = (d.funded == "client", d.sub_account_id.as_deref()) else { return Ok(None) };
    let key = dispute_attention_key(sub);
    let mut out = Map::new();
    if d.won {
        out.insert("attentionResolved".into(), json!(key));
        return Ok(Some(out));
    }
    let pool = migrator(deps)?;
    let Some(wallet) = sub_wallet(&pool, &d.account_id, sub).await?.filter(|w| w.available < 0) else { return Ok(None) };
    let name = sub_name(&pool, sub).await?;
    let how = if d.refunded { "refunded" } else { "disputed" };
    out.insert(
        "attention".into(),
        json!({
            "key": key,
            "kind": "wallet-dispute",
            "title": format!("{name}'s Sub-account Wallet is below zero after a {how} top-up"),
            "detail": format!(
                "A top-up of {} was taken back: it holds {}, and {name}'s sending is paused",
                say(d.amount, &d.currency),
                say(wallet.available, &wallet.currency),
            ),
            "about": { "kind": "wallet", "id": sub },
            "fix": { "label": format!("Top up {name}'s Sub-account Wallet"), "tool": null, "input": null, "url": wallet_top_up_page(Some(sub)) },
            "right": { "module": "billing", "action": "manage-settings" },
            "forAccount": true,
        }),
    );
    Ok(Some(out))
}

async fn raise_dispute_attention(deps: &Deps, ctx: &Ctx, d: &DisputeApplied) -> Result<(), Error> {
    let Some(data) = dispute_attention(deps, d).await? else { return Ok(()) };
    let Some(sub) = d.sub_account_id.clone() else { return Ok(()) };
    let stands = migrator(deps)?
        .query("select 1 from sub_accounts where account_id = $1 and id = $2 and purged_at is null", &[Param::from(d.account_id.as_str()), Param::from(sub.as_str())])
        .await
        .map_err(failed)?;
    if stands.is_empty() {
        return Ok(());
    }
    let mut body = Map::new();
    body.insert("subAccountId".into(), json!(sub));
    body.insert("won".into(), json!(d.won));
    body.extend(data);
    let mut event = BusinessEventInput::new("wallet.dispute.changed", body);
    event.sub_account = Place::SubAccount(sub);
    ctx.activity.event(event);
    Ok(())
}

struct Fund {
    account_id: String,
    sub_account_id: Option<String>,
    payment_account: String,
    currency: String,
}

async fn funded_by(deps: &Deps, payment_ref: &str) -> R<Option<Fund>> {
    let r = migrator(deps)?
        .first(
            "select account_id, sub_account_id, coalesce(payment_account, 'platform') as payment_account, currency from wallet.topup where payment_ref = $1 and state = 'posted' limit 1",
            &[Param::from(payment_ref)],
        )
        .await?;
    Ok(r.map(|row| Fund { account_id: text(&row, "account_id"), sub_account_id: row.str("sub_account_id"), payment_account: text(&row, "payment_account"), currency: text(&row, "currency") }))
}

async fn may_still_post(deps: &Deps, account_id: Option<&str>, payment_account_id: &str) -> R<bool> {
    let Some(account_id) = account_id else { return Ok(false) };
    let rows = migrator(deps)?
        .query(
            "select 1 from wallet.topup where account_id = $1 and state = 'charging'
        and (payment_account::text = $2 or (payment_account is null and (kind = 'topup') = ($2 = 'platform'))) limit 1",
            &[Param::from(account_id), Param::from(payment_account_id)],
        )
        .await?;
    Ok(!rows.is_empty())
}

#[derive(Default)]
struct How {
    won: bool,
    refund: bool,
    dispute: Option<String>,
}

async fn count_transfers(deps: &Deps, payment_ref: &str) -> R<i64> {
    let r = migrator(deps)?.first("select count(*)::int as n from wallet.transfer where payment_ref = $1", &[Param::from(payment_ref)]).await?;
    Ok(r.and_then(|row| row.i64("n")).unwrap_or(0))
}

async fn take(deps: &Deps, event: &ProviderEvent, fund: Option<Fund>, payment_ref: &str, op_id: String, how: How) -> R<Applied> {
    let before = count_transfers(deps, payment_ref).await?;
    let matched = service(deps)?
        .dispute_by_payment(&DisputeAsk {
            amount: big(event.data.get("amountMicros")),
            fee: if how.refund { 0 } else { big(event.data.get("feeMicros")) },
            op_id,
            payment_ref: payment_ref.to_owned(),
            won: how.won,
            refund: how.refund,
            dispute: how.dispute,
        })
        .await?;
    let Some(fund) = fund.filter(|_| matched != "unmatched") else { return Ok(Applied::default()) };
    let after = count_transfers(deps, payment_ref).await?;
    if after <= before {
        return Ok(Applied::default());
    }
    Ok(Applied {
        applied: true,
        dispute: Some(DisputeApplied {
            funded: matched,
            account_id: fund.account_id,
            sub_account_id: fund.sub_account_id,
            won: how.won,
            refunded: how.refund,
            amount: big(event.data.get("amountMicros")),
            currency: fund.currency,
        }),
    })
}

async fn apply(deps: &Deps, event: &ProviderEvent) -> R<Result<Applied, String>> {
    let none = || Ok(Ok(Applied::default()));
    let payment_ref = data_str(event, "paymentId").map(str::to_owned);
    if event.type_ == "dispute.created" || event.type_ == "dispute.won" {
        let Some(payment_ref) = payment_ref else {
            alert(deps, "dispute_without_payment", event, &[]).await?;
            return none();
        };
        let fund = funded_by(deps, &payment_ref).await?;
        if let Some(f) = &fund
            && (Some(f.account_id.as_str()) != event.account_id.as_deref() || f.payment_account != event.payment_account_id)
        {
            alert(deps, "dispute_wrong_account", event, &[("paymentRef", payment_ref.clone())]).await?;
            return none();
        }
        if fund.is_none() && may_still_post(deps, event.account_id.as_deref(), &event.payment_account_id).await? {
            return Ok(Err(payment_ref));
        }
        if fund.is_none() && event.payment_account_id != "platform" {
            return none();
        }
        let won = event.type_ == "dispute.won";
        if let Some(dispute_id) = data_str(event, "disputeId").filter(|d| !d.is_empty()) {
            let dispute = format!("{}:{dispute_id}", event.provider);
            let op_id = if won { dispute_won_key(&dispute) } else { dispute_key(&dispute) };
            return Ok(Ok(take(deps, event, fund, &payment_ref, op_id, How { won, refund: false, dispute: Some(dispute) }).await?));
        }
        return Ok(Ok(take(deps, event, fund, &payment_ref, format!("dispute:{}:{}", event.provider, event.id), How { won, ..How::default() }).await?));
    }
    if event.type_ == "dispute.lost" {
        return none();
    }
    if (event.type_ == "refund.succeeded" || event.type_ == "refund.failed")
        && let (Some(payment_ref), Some(account_id)) = (&payment_ref, &event.account_id)
    {
        let refund_id = data_str(event, "refundId").map(str::to_owned);
        let reference = data_str(event, "reference").map(str::to_owned);
        let found = migrator(deps)?
            .first(
                "select op_key from wallet.refund_request where account_id = $1 and payment_ref = $2 and (provider_refund_id = $3 or ask_key = $4) limit 1",
                &[Param::from(account_id.as_str()), Param::from(payment_ref.as_str()), Param::from(refund_id.clone()), Param::from(reference.clone())],
            )
            .await?;
        let Some(refund) = found.map(|r| text(&r, "op_key")).filter(|r| !r.is_empty()) else {
            let fund = funded_by(deps, payment_ref).await?;
            let own = fund.as_ref().is_some_and(|f| &f.account_id == account_id && f.payment_account == event.payment_account_id);
            if own && event.type_ == "refund.succeeded" && reference.is_none() {
                let op_id = format!("provider-refund:{}:{}", event.provider, refund_id.as_deref().unwrap_or(&event.id));
                return Ok(Ok(take(deps, event, fund, payment_ref, op_id, How { refund: true, ..How::default() }).await?));
            }
            if fund.is_none() && event.type_ == "refund.succeeded" && reference.is_none() && may_still_post(deps, Some(account_id), &event.payment_account_id).await? {
                return Ok(Err(payment_ref.clone()));
            }
            if event.payment_account_id == "platform" || own {
                alert(deps, "refund_result_unmatched", event, &[("paymentRef", payment_ref.clone()), ("refundId", refund_id.clone().unwrap_or_default())]).await?;
            }
            return none();
        };
        if event.payment_account_id != "platform" {
            return none();
        }
        let answer = crate::disputes::RefundAnswer {
            account_id: account_id.clone(),
            amount: big(event.data.get("amountMicros")),
            op_id: format!("refund-result:{}:{}", event.provider, event.id),
            payment_ref: payment_ref.clone(),
            paid: event.type_ == "refund.succeeded",
            refund: Some(refund),
            provider_refund_id: refund_id,
        };
        return match service(deps)?.refund_result(&answer).await {
            Ok(done) => Ok(Ok(Applied { applied: done == "applied", dispute: None })),
            Err(_) => none(),
        };
    }
    if event.type_ == "payment.succeeded"
        && let Some(payment_ref) = &payment_ref
    {
        return Ok(Ok(top_up_succeeded(deps, event, payment_ref).await?));
    }
    none()
}

async fn top_up_succeeded(deps: &Deps, event: &ProviderEvent, payment_ref: &str) -> R<Applied> {
    let Some(account_id) = &event.account_id else { return Ok(Applied::default()) };
    let key = data_str(event, "idempotencyKey");
    let platform = event.payment_account_id == "platform";
    let pool = migrator(deps)?;
    let waiting = pool
        .query(
            &format!(
                "select {TOPUP_COLUMNS} from wallet.topup
      where account_id = $1 and kind = $2 and state in ('charging', 'declined') and payment_ref is null and ($3::boolean or target_payment_account = $4)
      order by created_at"
            ),
            &[Param::from(account_id.as_str()), Param::from(if platform { "topup" } else { "client-topup" }), Param::from(platform), Param::from(event.payment_account_id.as_str())],
        )
        .await?;
    let Some(found) = waiting.iter().find(|r| {
        let row = top_up_row(r);
        row.charge_ref.as_deref() == Some(payment_ref) || key.is_some_and(|k| ask_key_of(&row) == k)
    }) else {
        if let Some(key) = key.filter(|k| ["topup:", "client-topup:", "auto:", RETRY_KEY].iter().any(|ours| k.starts_with(ours))) {
            let held = pool
                .query("select 1 from wallet.topup where account_id = $1 and payment_ref = $2 limit 1", &[Param::from(account_id.as_str()), Param::from(payment_ref)])
                .await?;
            if held.is_empty() {
                alert(deps, "topup_payment_without_topup", event, &[("key", key.to_owned()), ("paymentRef", payment_ref.to_owned())]).await?;
            }
        }
        return Ok(Applied::default());
    };
    let row: TopUpRow = top_up_row(found);
    let amount = big(event.data.get("amountMicros"));
    let currency = data_str(event, "currency").map_or_else(|| row.currency.clone(), str::to_uppercase);
    if amount != row.amount + row.tax || currency != row.currency {
        alert(deps, "topup_payment_mismatch", event, &[("op", row.op_key.clone()), ("paymentRef", payment_ref.to_owned()), ("amount", amount.to_string()), ("currency", currency)]).await?;
        return Ok(Applied::default());
    }
    let payment_account = if platform { "platform".to_owned() } else { event.payment_account_id.clone() };
    let kept = pool
        .execute(
            "update wallet.topup set state = 'charging', payment_account = $2, payment_ref = $3 where id = $1 and state in ('charging', 'declined') and payment_ref is null and attempt = $4",
            &[Param::from(row.id.as_str()), Param::from(payment_account.as_str()), Param::from(payment_ref), Param::from(row.attempt)],
        )
        .await?;
    if kept == 0 {
        return Ok(Applied::default());
    }
    let charged = TopUpRow { payment_account: Some(payment_account), payment_ref: Some(payment_ref.to_owned()), ..row.clone() };
    let actor = Actor { kind: text(found, "principal_kind"), id: text(found, "principal_id") };
    let automatic = row.op_key.starts_with("auto:");
    if platform {
        charge_top_up(deps, &charged, &actor, if automatic { "Automatic Wallet top-up" } else { "Wallet top-up" }).await?;
    } else {
        charge_client_top_up(deps, &charged, &actor, if automatic { "Automatic Sub-account Wallet top-up" } else { "Sub-account Wallet top-up" }).await?;
    }
    let left = pool
        .query("select 1 from wallet.internal_alert where kind = 'topup_outcome_unknown' and detail ->> 'op' = $1 limit 1", &[Param::from(row.op_key.as_str())])
        .await?;
    if !left.is_empty() {
        alert(deps, "topup_posted_on_event", event, &[("op", row.op_key.clone()), ("paymentRef", payment_ref.to_owned())]).await?;
    }
    Ok(Applied { applied: true, dispute: None })
}

async fn provider_events_apply(deps: Arc<Deps>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let s = |k: &str| input[k].as_str().unwrap_or_default().to_owned();
    let event = ProviderEvent {
        provider: s("provider"),
        payment_account_id: s("paymentAccountId"),
        account_id: Some(ctx.tenant.account_id.clone()),
        id: s("eventId"),
        type_: s("type"),
        data: input["data"].as_object().cloned().unwrap_or_default(),
    };
    let done = apply_provider_event(&deps, &event).await?;
    if let Some(dispute) = &done.dispute {
        raise_dispute_attention(&deps, &ctx, dispute).await?;
    }
    let mut data = Map::new();
    data.insert("provider".into(), json!(event.provider));
    data.insert("paymentAccountId".into(), json!(event.payment_account_id));
    data.insert("eventId".into(), json!(event.id));
    data.insert("eventType".into(), json!(event.type_));
    data.insert("applied".into(), json!(done.applied));
    ctx.activity.event(BusinessEventInput::new("wallet.provider-event", data));
    Ok(json!({ "applied": done.applied }))
}

pub fn event_tools(deps: &Arc<Deps>) -> Vec<Tool> {
    vec![Tool {
        name: "wallet.provider-events.apply",
        title: "Apply a payment provider event to the Wallet",
        description: "Applies a verified payment provider event to the Wallet: a dispute of a top-up, a refund of a top-up made at the provider, a refund result of our own payment account, or the payment of a top-up whose answer never came. Only payments.events.receive calls it, inside a signed event; each event applies once.",
        input: z::object([
            ("provider", z::string().min(1)),
            ("paymentAccountId", z::string().min(1)),
            ("eventId", z::string().min(1)),
            ("type", z::string().min(1)),
            ("data", z::record(z::string(), z::unknown())),
        ]),
        output: z::object([("applied", z::boolean())]),
        scope: ToolScope::Either,
        tables: vec!["wallet.provider_event", "wallet.transfer", "wallet.balance_row", "wallet.internal_alert"],
        action_class: ActionClass::Compensatable,
        undo: UndoRule::none("A provider event is corrected by a later event, such as a won dispute."),
        principals: vec![PrincipalKind::Provider],
        permission: Permission { module: "billing", action: RoleAction::Edit },
        copy: not_copied(),
        examples: vec![json!({ "provider": "fake", "paymentAccountId": "platform", "eventId": "evt_example", "type": "dispute.created", "data": { "paymentId": "ch_example", "amountMicros": 1_000_000 } })],
        handler: tool_handler(deps, provider_events_apply),
        ..Tool::default()
    }]
}
