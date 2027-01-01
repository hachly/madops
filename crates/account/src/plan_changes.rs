// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ToolError};
use madops_base::json::stringify;
use madops_base::outbox::{ActionInput, AppendOptions, append_action};
use madops_base::record::{db_of, invalid, kept};
use madops_base::tool::ActionClass;
use serde_json::{Value, json};

use crate::plan_store::{SUBSCRIPTION_KIND, SubscriptionRow, SubscriptionState, log_subscription, subscribers_plan, subscription_line, write_subscription};
use crate::subscription_pages::{Changed, HeldSubscription, Terms, asked_of, change_at_provider, preview_asked};
use crate::tools::plan_events::{account_event, sub_account_event};
use crate::tools::plans::{PERIOD_END_TOOL, coupon_price_key, keep_seats_renew, provider_references};

const HELD: [&str; 4] = ["trialing", "active", "past-due", "cancelling"];

pub fn is_held(status: &str) -> bool {
    HELD.contains(&status)
}

pub fn held_plan(id: &str, status: &str, client_name: &str) -> Option<HeldSubscription> {
    is_held(status).then(|| HeldSubscription { kind: SUBSCRIPTION_KIND, id: id.to_owned(), sub_account_id: None, name: format!("{client_name}'s Client plan") })
}

pub fn unsent_price_key(id: &str) -> String {
    format!("client-plans:provider-price:{id}")
}

fn change_key(id: &str) -> String {
    format!("client-plans:change:{id}")
}

pub fn kept_unless_recorded(ctx: &Ctx, output: Value) -> Value {
    if ctx.activity.recorded() { output } else { kept(ctx, output) }
}

pub async fn ask(ctx: &Ctx, current: &SubscriptionRow, next: &SubscriptionState, terms: &Terms, client: &str, what: &str) -> Result<Changed, Error> {
    let refs = provider_references(db_of(ctx)?, &current.id, &current.sub_account_id, &current.payment_account_id).await?;
    let done = change_at_provider(ctx, Some(&current.payment_account_id), &refs, terms, held_plan(&current.id, &current.status, client)).await;
    if done.as_ref().is_err_and(Error::in_progress) {
        let mut set = next.to_json();
        let was = current.to_json();
        if let Value::Object(set) = &mut set {
            set.retain(|key, value| was[key.as_str()] != *value);
        }
        let open = json!({ "asked": asked_of(Some(&current.payment_account_id), &refs, terms), "set": set, "what": format!("{client}'s {what}"), "at": ctx.now() });
        let id = current.id.clone();
        ctx.keep(Box::new(move |db: Db| Box::pin(async move { keep_open(&db, &id, Some(&open), 0).await })));
    }
    let done = done?;
    if done.changed == Some(true) && ctx.tenant.sub_account_id.is_none() && (current.override_price.is_some() || next.override_price.is_some() || current.coupon.is_some()) {
        let resolved = [unsent_price_key(&current.id), coupon_price_key(&current.id)];
        ctx.activity.event(account_event("client-plans.renewal-price-confirmed", json!({ "subscriptionId": current.id, "attentionResolved": resolved })));
    }
    Ok(done)
}

pub async fn ask_and_save(ctx: &Ctx, db: &Db, current: &SubscriptionRow, next: SubscriptionState, terms: &Terms, client: &str, what: &str) -> Result<SubscriptionRow, Error> {
    let done = ask(ctx, current, &next, terms, client, what).await?;
    let period_end = done.period_end.filter(|_| terms.from == "now").or(next.current_period_end.clone());
    save(ctx, db, current, SubscriptionState { current_period_end: period_end, ..next }).await
}

async fn save(ctx: &Ctx, db: &Db, current: &SubscriptionRow, next: SubscriptionState) -> Result<SubscriptionRow, Error> {
    if next == current.state {
        return Ok(SubscriptionRow { open_change: None, ..current.clone() });
    }
    let version = write_subscription(db, &current.id, &next, None).await?;
    log_subscription(ctx, &current.id, Some((&current.state, current.version)), (&next, version));
    resolve(ctx, current);
    Ok(SubscriptionRow { id: current.id.clone(), version, state: next, open_change: None })
}

fn resolve(ctx: &Ctx, sub: &SubscriptionRow) {
    ctx.activity.event(sub_account_event("client-plans.change-settled", &sub.sub_account_id, json!({ "subscriptionId": sub.id, "attentionResolved": change_key(&sub.id) })));
}

pub fn unanswered(field: &str) -> ToolError {
    invalid(field, "The payment provider hasn't said yet whether the last change to this Client plan went through, and nothing else changes until it does. Try again in a few minutes.")
}

pub async fn settled(ctx: &Ctx, db: &Db, sub: SubscriptionRow) -> Result<(SubscriptionRow, bool), Error> {
    let Some(open) = sub.open_change.clone() else { return Ok((sub, true)) };
    let mut asked = open["asked"].clone();
    let at_once = asked["from"] == "now";
    asked["from"] = json!("renewal");
    let seen = match preview_asked(ctx, asked).await {
        Err(Error::Tool(_)) => return Err(unanswered("subAccountId").into()),
        seen => seen?,
    };
    if !seen.applied && ctx.now() < open["at"].as_i64().unwrap_or(0) + 60_000 {
        return Err(unanswered("subAccountId").into());
    }
    keep_open(db, &sub.id, None, 0).await?;
    let mut state = sub.to_json();
    if let (true, Value::Object(state), Value::Object(set)) = (seen.applied, &mut state, &open["set"]) {
        state.extend(set.clone());
        if let Some(end) = seen.period_end.filter(|_| at_once) {
            state.insert("currentPeriodEnd".into(), json!(end));
        }
    }
    let found = SubscriptionState::from_json(&state);
    if found == sub.state {
        return Ok((SubscriptionRow { open_change: None, ..sub }, seen.applied));
    }
    let version = write_subscription(db, &sub.id, &found, None).await?;
    let action = ActionInput {
        action: PERIOD_END_TOOL.into(),
        action_class: Some(ActionClass::Irreversible),
        lines: vec![subscription_line(&sub.id, Some((&sub.state, sub.version)), (&found, version))],
        ..ActionInput::default()
    };
    append_action(db, &ctx.tenant, &action, &AppendOptions { tenant_entered: true, continues: None }).await?;
    resolve(ctx, &sub);
    Ok((SubscriptionRow { id: sub.id, version, state: found, open_change: None }, seen.applied))
}

pub async fn look_up(ctx: &Ctx, db: &Db, sub: SubscriptionRow, tries: i64) -> Result<Value, Error> {
    let known = json!({ "subscriptionId": sub.id, "status": sub.status });
    let tell = |title: String, detail: &str| {
        let attention = json!({
            "key": change_key(&sub.id), "kind": "client-plans", "title": title, "detail": detail,
            "about": { "kind": SUBSCRIPTION_KIND, "id": sub.id }, "right": { "module": "client-plans", "action": "edit" },
        });
        ctx.activity.event(sub_account_event("client-plans.change-unanswered", &sub.sub_account_id, json!({ "subscriptionId": sub.id, "attention": attention })));
    };
    let what = sub.open_change.as_ref().map(|open| open["what"].as_str().unwrap_or_default());
    match settled(ctx, db, sub.clone()).await {
        Err(Error::Tool(_)) => {
            keep_open(db, &sub.id, sub.open_change.as_ref(), tries + 1).await?;
            if tries == 0 {
                tell(format!("We don't know yet whether {} went through", what.unwrap_or_default()), "The payment provider did not answer. We ask it again until it does.");
            }
        }
        done => {
            let (now, went_through) = done?;
            match what {
                Some(what) if !went_through && is_held(&now.status) => tell(format!("{what} did not go through"), "The payment provider did not make the change and charged nothing for it. Try it again."),
                _ => resolve(ctx, &now),
            }
            let plan = subscribers_plan(db, &now.client_plan_id, false).await?;
            keep_seats_renew(ctx, db, plan.per_seat, &now.id, now.current_period_end.as_deref()).await?;
        }
    }
    Ok(kept_unless_recorded(ctx, known))
}

async fn keep_open(db: &Db, id: &str, open: Option<&Value>, tries: i64) -> Result<(), Error> {
    let seconds = 60 * 5_i64.pow(tries.clamp(0, 4) as u32);
    db.query("SELECT account_keep_open_change($1, $2::jsonb, $3, $4)", &[Param::from(id), Param::from(open.map(stringify)), Param::from(tries), Param::from(seconds)]).await?;
    Ok(())
}
