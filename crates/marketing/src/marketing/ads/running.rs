// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::LazyLock;

use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::kit::visibility::sees_nothing;
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, Place, db_of, place_of, record_tool};
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, ToolScope, handler};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::marketing::ads::common::{ad_networks_of, closed_to_caller};
use crate::objects::{Row, field, js_number_value, number, rows_of, text};
use crate::providers::Net;

static LIST: LazyLock<String> = LazyLock::new(|| {
    let there = |row: &str, column: &str, field: &str, cast: &str| {
        format!("CASE WHEN {row}.synced #>> '{{whilePaused,since}}' = extract(epoch FROM p.paused_at)::text AND {row}.synced #>> '{{whilePaused,was}}' = {row}.delivery THEN ({row}.synced #>> '{{whilePaused,{field}}}')::{cast} ELSE {row}.{column} END")
    };
    let mut sql = ONE.replace("{set_ends}", &there("s", "ends_at", "endsAt", "timestamptz"));
    for row in ["c", "s", "d"] {
        sql = sql.replace(&format!("{{{row}_delivery}}"), &there(row, "delivery", "status", "text"));
    }
    sql
});

const ONE: &str = "
WITH one AS (
  SELECT d.sub_account_id, p.name AS place, a.network, a.own_credentials, a.currency, m.name AS ad_name, m.outside AS ad_outside, d.id AS ad_id,
         s.id AS set_id, s.name AS set_name, s.outside AS set_outside, c.id AS campaign_id, c.name AS campaign_name, c.outside AS campaign_outside,
         c.budget_at IS NOT DISTINCT FROM 'ad-set' AS at_set,
         CASE WHEN c.budget_at = 'ad-set' THEN s.budget ELSE coalesce(c.budget, m.content -> 'budget') END AS budget,
         c.id IS NOT NULL AND c.external_ref IS NOT NULL AS campaign_there, coalesce({c_delivery} IN ('active', 'in-review', 'held'), false) AS campaign_runs,
         s.id IS NOT NULL AND s.external_ref IS NOT NULL AS set_there, coalesce({s_delivery} IN ('active', 'in-review', 'held') AND ({set_ends} IS NULL OR CASE a.network WHEN 'google-ads' THEN (date_trunc('day', {set_ends} AT TIME ZONE a.time_zone) + interval '1 day') AT TIME ZONE a.time_zone ELSE {set_ends} END > now()), false) AS set_runs,
         d.external_ref IS NOT NULL AND {d_delivery} IN ('active', 'in-review', 'held') AS ad_runs,
         coalesce(d.publish_intent ->> 'state' = 'asking' OR d.publish_intent ->> 'unsure' IN ('ad', 'unknown'), false) AS unanswered
    FROM ads d
    JOIN campaigns m ON m.sub_account_id = d.sub_account_id AND m.account_id = d.account_id AND m.id = d.id
    JOIN sub_accounts p ON p.id = d.sub_account_id AND p.account_id = d.account_id AND p.deleted_at IS NULL
    JOIN ad_accounts a ON a.sub_account_id = d.sub_account_id AND a.account_id = d.account_id AND a.id = d.ad_account_id
    LEFT JOIN ad_sets s ON s.sub_account_id = d.sub_account_id AND s.account_id = d.account_id AND s.id = d.ad_set_id
    LEFT JOIN ad_campaigns c ON c.sub_account_id = s.sub_account_id AND c.account_id = s.account_id AND c.id = s.ad_campaign_id
   WHERE d.account_id = $1 AND m.deleted_at IS NULL AND ($2::uuid IS NULL OR d.sub_account_id = $2) AND ($3::uuid IS NULL OR d.ad_account_id = $3)
     AND ($4::uuid IS NULL OR (public.running_client_plan(d.account_id, d.sub_account_id) = $4
          AND NOT EXISTS (SELECT 1 FROM client_settings s WHERE s.account_id = d.account_id AND s.sub_account_id = d.sub_account_id AND s.features -> 'marketing' ->> 'setBy' = 'account')))
     AND ($5::boolean IS NOT TRUE OR EXISTS (SELECT 1 FROM client_settings s JOIN plan_subscriptions q ON q.account_id = s.account_id AND q.sub_account_id = s.sub_account_id AND q.id = s.plan_pause_subscription_id
           WHERE s.account_id = d.account_id AND s.sub_account_id = d.sub_account_id AND s.paused_at IS NOT NULL AND q.status = 'ended'))
), spends AS (
  SELECT one.*, CASE WHEN campaign_there AND NOT campaign_outside THEN 'ad-campaign' WHEN set_there AND NOT set_outside THEN 'ad-set' WHEN NOT ad_outside THEN 'ad' END AS what
    FROM one
   WHERE (campaign_runs OR NOT campaign_there) AND (set_runs OR NOT set_there) AND (ad_runs OR unanswered)
), sets AS (
  SELECT DISTINCT sub_account_id, place, network, own_credentials, currency, what, at_set, budget, set_id,
         CASE what WHEN 'ad-campaign' THEN campaign_id WHEN 'ad-set' THEN set_id ELSE ad_id END AS id,
         CASE what WHEN 'ad-campaign' THEN campaign_name WHEN 'ad-set' THEN set_name ELSE ad_name END AS name,
         what = 'ad' AND NOT ad_runs AS unanswered
    FROM spends WHERE what IS NOT NULL
)
SELECT id, name, what, unanswered, sub_account_id, place, network, own_credentials, currency, min(budget ->> 'kind') AS kind,
       (CASE WHEN at_set THEN sum((budget ->> 'amountMicros')::numeric) ELSE max((budget ->> 'amountMicros')::numeric) END)::text AS amount
  FROM sets GROUP BY id, name, what, unanswered, sub_account_id, place, network, own_credentials, currency, at_set
 ORDER BY place, sub_account_id, name, id";

async fn running(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let given = |key: &str| Param::from_value(input.get(key).unwrap_or(&Value::Null));
    listed(&ctx, given("subAccountId"), Param::Null, given("clientPlanId"), input["planEnded"] == true).await
}

async fn running_in(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    listed(&ctx, Param::from(place.sub_account_id.as_str()), Param::from_value(&input["id"]), Param::Null, false).await
}

pub async fn running_there(db: &Db, place: &Place, ad_account_id: &str) -> Result<Vec<Row>, Error> {
    Ok(rows_of(&db.query(&LIST, &[Param::from(place.account_id.as_str()), Param::from(place.sub_account_id.as_str()), Param::from(ad_account_id), Param::Null, Param::from(false)]).await?))
}

async fn listed(ctx: &Ctx, sub_account_id: Param, ad_account_id: Param, client_plan_id: Param, plan_ended: bool) -> Result<Value, Error> {
    let nets = ad_networks_of(ctx).await?;
    let found = rows_of(
        &db_of(ctx)?
            .query(&LIST, &[Param::from(ctx.tenant.account_id.as_str()), sub_account_id, ad_account_id, client_plan_id, Param::from(plan_ended)])
            .await?,
    );
    let mut places: Vec<String> = found.iter().map(|r| text(field(r, "sub_account_id"))).collect();
    places.dedup();
    let sight = ctx.services.visibility_across(&places).await?;
    let (seen, unseen): (Vec<&Row>, Vec<&Row>) = found.iter().partition(|r| sight.get(&text(field(r, "sub_account_id"))).is_some_and(|seen| !sees_nothing(seen)) && !closed_to_caller(ctx, &nets, r));
    let mut hidden: BTreeMap<String, u64> = BTreeMap::new();
    for r in unseen {
        *hidden.entry(text(field(r, "sub_account_id"))).or_default() += 1;
    }
    let hidden: Vec<Value> = hidden.into_iter().map(|(id, count)| json!({ "subAccountId": id, "count": count })).collect();
    let ads: Vec<Value> = seen
        .iter()
        .map(|r| {
            let network = text(field(r, "network"));
            json!({
                "id": field(r, "id"),
                "name": field(r, "name"),
                "what": field(r, "what"),
                "unanswered": field(r, "unanswered"),
                "subAccount": { "id": field(r, "sub_account_id"), "name": field(r, "place") },
                "network": nets.get(&network).map_or(network, Net::label),
                "currency": text(field(r, "currency")),
                "budget": {
                    "kind": if field(r, "kind").as_str() == Some("lifetime") { "lifetime" } else { "daily" },
                    "amountMicros": js_number_value(Some(number(field(r, "amount"))).filter(|n| !n.is_nan()).unwrap_or(0.0)),
                },
            })
        })
        .collect();
    Ok(json!({ "ads": ads, "hidden": hidden }))
}

fn ads_out() -> Schema {
    z::object([
        ("hidden", z::array(z::object([("subAccountId", ID.clone()), ("count", z::number().int())])).describe("How many more run that you may not see, or that their network keeps from outside agents.")),
        ("ads", z::array(z::object([
            ("id", ID.clone()),
            ("name", z::string()),
            ("what", z::enumeration(&["ad-campaign", "ad-set", "ad"])),
            ("unanswered", z::boolean().describe("Its publish got no answer from the network, so it may run there: it can't be paused before ads.publish has found it.")),
            ("subAccount", z::object([("id", ID.clone()), ("name", z::string())])),
            ("network", z::string()),
            ("currency", z::string()),
            ("budget", z::object([("kind", z::enumeration(&["daily", "lifetime"])), ("amountMicros", z::number())])),
        ]))),
    ])
}

pub fn running_tools() -> Vec<Tool> {
    vec![record_tool(Tool {
        name: "ad-campaigns.running",
        title: "List the ads that still run",
        description: "From the Account: what was made here and spends now, or starts once its network has reviewed it, in one Sub-account, in those a Client plan gives their Marketing (clientPlanId) or in all of them, or only in the clients that are paused because their Client plan ended (planEnded), each with its Sub-account, network and budget (of its running Ad sets together, when the budget sits on those). It names the Ad campaign, or only the Ad set or ad when those sit in a campaign made in the network's own ad manager. An ad whose publish got no answer is named too, as it may run. What was made at the network and what belongs to a deleted Sub-account is left out. clients.pause, clients.delete, accounts.close, clients.features.set, clients.bulk.start, client-plans.change, client-plans.assign and client-plans.update ask what becomes of them.",
        input: z::object([("subAccountId", ID.clone().optional()), ("clientPlanId", ID.clone().optional()), ("planEnded", z::query_boolean().optional())]),
        output: ads_out(),
        scope: ToolScope::Account,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "clients", action: RoleAction::Edit },
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An ad runs on one Sub-account's own ad account.") },
        examples: vec![json!({}), json!({ "subAccountId": EXAMPLE_ID })],
        handler: handler(running),
        ..Tool::default()
    }),
    record_tool(Tool {
        name: "ad-accounts.running",
        title: "List an ad account's ads that still run",
        description: "What was made here in one ad account and spends now, or starts once its network has reviewed it: the ads ad-accounts.disconnect asks about. Each as in ad-campaigns.running.",
        input: z::object([("id", ID.clone())]),
        output: ads_out(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "marketing", action: RoleAction::ManageSettings },
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: Some("An ad runs on one Sub-account's own ad account.") },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(running_in),
        ..Tool::default()
    })]
}
