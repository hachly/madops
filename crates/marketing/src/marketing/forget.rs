// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::record::schemas::ID;
use madops_base::record::{EXAMPLE_ID, Place, db_of, place_of, record_tool};
use madops_base::seams::engine::{DueEvent, ScheduledEventInput, due_event, schedule_event, take_due};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::marketing::common::{MARKETING, networks_of};
use crate::metrics::FIGURES_EVENT;
use crate::objects::{Row, field, id_of, iso_or_null, number, obj, rows_of, text};
use crate::providers::Net;

pub const FORGET_TOOL: &str = "social-accounts.forget";
const DAY_MS: f64 = 86_400_000.0;

fn time_of(value: &Value) -> Option<i64> {
    iso_or_null(value).and_then(|at| madops_base::js::date_parse(&at))
}

pub async fn plan_forget(db: &Db, ctx: &Ctx, account: &Row, network: Option<&Net>, why: &str) -> Result<(), Error> {
    let Some(keeps) = network.map(|n| n.fact("keeps")).filter(|k| !k.is_null()) else { return Ok(()) };
    let now = ctx.now();
    let refresh = number(keeps.get("refreshDays").unwrap_or(&Value::Null));
    let disconnected = number(keeps.get("disconnectedDays").unwrap_or(&Value::Null));
    let stale = (now as f64).max(time_of(field(account, "synced_at")).unwrap_or(now) as f64 + refresh * DAY_MS);
    let at = if why == "disconnected" { (now as f64 + disconnected * DAY_MS).min(stale) } else { stale };
    let id = id_of(account);
    schedule_event(
        db,
        &ScheduledEventInput {
            data: Some(obj(vec![("accountId", json!(id))])),
            now: Some(now),
            tool: Some(FORGET_TOOL.into()),
            ..ScheduledEventInput::new(format!("{FORGET_TOOL}:{id}"), "social-accounts.forget-due", at as i64)
        },
    )
    .await
}

struct Captured {
    campaigns: Vec<String>,
    targets: Vec<Row>,
}

fn figures_forgotten(ctx: &Ctx, account: &Row, target: &Row) {
    let Some(published_at) = iso_or_null(field(target, "published_at")) else { return };
    ctx.activity.event(BusinessEventInput::new(
        FIGURES_EVENT,
        obj(vec![
            ("postId", field(target, "campaign_id").clone()),
            ("accountId", json!(id_of(account))),
            ("network", json!(text(field(account, "network")))),
            ("publishedAt", json!(published_at)),
            ("figures", json!({})),
            ("forgotten", json!(true)),
        ]),
    ));
}

fn place_params(place: &Place) -> Vec<Param> {
    vec![Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str())]
}

async fn forget_captured(db: &Db, place: &Place, account_id: &str, stale_days: Option<f64>) -> Result<Captured, Error> {
    let mut params = place_params(place);
    params.push(Param::from(account_id));
    params.push(stale_days.map_or(Param::Null, |d| Param::from(madops_base::json::js_number(d))));
    let campaigns = db
        .query(
            "UPDATE campaigns c SET content = CASE WHEN jsonb_typeof(c.content -> 'text') = 'string' THEN jsonb_set(c.content, '{text}', '\"\"'::jsonb) ELSE c.content END,
            figures = '{}'::jsonb, updated_at = now(), version = c.version + 1
      WHERE c.sub_account_id = $1 AND c.account_id = $2 AND c.outside AND $3 = ANY (c.account_ids)
        AND (coalesce(c.content ->> 'text', '') <> '' OR c.figures <> '{}'::jsonb)
        AND ($4::integer IS NULL OR NOT EXISTS (
          SELECT 1 FROM campaign_targets t
           WHERE t.sub_account_id = c.sub_account_id AND t.account_id = c.account_id AND t.campaign_id = c.id
             AND coalesce(t.read_at, now()) >= now() - make_interval(days => $4::integer)))
      RETURNING c.id",
            &params,
        )
        .await?;
    let ids: Vec<String> = rows_of(&campaigns).iter().map(id_of).collect();
    if ids.is_empty() {
        return Ok(Captured { campaigns: Vec::new(), targets: Vec::new() });
    }
    let mut params = place_params(place);
    params.push(Param::array(&ids));
    let targets = db
        .query(
            "UPDATE campaign_targets SET figures = '{}'::jsonb, version = version + 1
      WHERE sub_account_id = $1 AND account_id = $2 AND campaign_id = ANY ($3::uuid[]) AND figures <> '{}'::jsonb
      RETURNING id, campaign_id, published_at",
            &params,
        )
        .await?;
    Ok(Captured { campaigns: ids, targets: rows_of(&targets) })
}

pub async fn forget_stale(ctx: &Ctx, db: &Db, place: &Place, network: &Net, account: &Row) -> Result<usize, Error> {
    let keeps = network.fact("keeps");
    if keeps.is_null() {
        return Ok(0);
    }
    let refresh = number(keeps.get("refreshDays").unwrap_or(&Value::Null));
    let captured = forget_captured(db, place, &id_of(account), Some(refresh)).await?;
    if captured.campaigns.is_empty() {
        return Ok(0);
    }
    for target in &captured.targets {
        figures_forgotten(ctx, account, target);
    }
    db.query("SELECT public.marketing_forget_lines(NULL, NULL, $1::uuid[])", &[Param::array(&captured.campaigns)]).await?;
    ctx.activity.event(BusinessEventInput::new(
        "marketing.social-post.forgotten",
        obj(vec![("accountId", json!(id_of(account))), ("network", json!(text(field(account, "network")))), ("posts", json!(captured.campaigns.len()))]),
    ));
    Ok(captured.campaigns.len())
}

pub struct Forgotten {
    pub posts: usize,
    pub results: usize,
    pub renamed: bool,
}

pub async fn forget_account(ctx: &Ctx, db: &Db, place: &Place, network: &Net, account: &Row) -> Result<Forgotten, Error> {
    let account_id = id_of(account);
    let captured = forget_captured(db, place, &account_id, None).await?;
    let mut params = place_params(place);
    params.push(Param::from(account_id.as_str()));
    params.push(Param::array(&captured.campaigns));
    let own = rows_of(
        &db.query(
            "UPDATE campaign_targets SET figures = '{}'::jsonb, version = version + 1
      WHERE sub_account_id = $1 AND account_id = $2 AND social_account_id = $3 AND figures <> '{}'::jsonb
        AND campaign_id <> ALL ($4::uuid[])
      RETURNING id, campaign_id, published_at",
            &params,
        )
        .await?,
    );
    let label = network.label();
    let mut params = place_params(place);
    params.push(Param::from(account_id.as_str()));
    params.push(Param::from(label.as_str()));
    let renamed = !db
        .query("UPDATE social_accounts SET name = $4, version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND name <> $4 RETURNING id", &params)
        .await?
        .is_empty();
    for target in captured.targets.iter().chain(own.iter()) {
        figures_forgotten(ctx, account, target);
    }
    let changed = captured.campaigns.len() + own.len() > 0 || renamed;
    if changed {
        db.query(
            "SELECT public.marketing_forget_lines($1, $2, $3::uuid[])",
            &[Param::from(account_id.as_str()), Param::from(label.as_str()), Param::array(&captured.campaigns)],
        )
        .await?;
        ctx.activity.event(BusinessEventInput::new(
            "marketing.social-account.forgotten",
            obj(vec![
                ("accountId", json!(account_id)),
                ("network", json!(text(field(account, "network")))),
                ("posts", json!(captured.campaigns.len())),
                ("results", json!(own.len())),
            ]),
        ));
    }
    Ok(Forgotten { posts: captured.campaigns.len(), results: own.len(), renamed })
}

async fn forget(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let event: DueEvent = serde_json::from_value(input).map_err(|e| Error::other(e.to_string()))?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let none = |id: Value| json!({ "accountId": id, "posts": 0, "results": 0 });
    if !take_due(db, &event.event_id).await? {
        return Ok(kept(&ctx, none(Value::Null)));
    }
    let id = match event.data.get("accountId") {
        Some(v @ Value::String(s)) if ID.parse(v).is_ok() => s.clone(),
        _ => return Ok(kept(&ctx, none(Value::Null))),
    };
    let mut params = place_params(&place);
    params.push(Param::from(id.as_str()));
    let found = rows_of(&db.query("SELECT * FROM social_accounts WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE", &params).await?);
    let Some(account) = found.into_iter().next().filter(|a| field(a, "status").as_str() != Some("connected")) else {
        return Ok(kept(&ctx, none(json!(id))));
    };
    let nets = networks_of(&ctx);
    let network = nets.get(&text(field(&account, "network"))).await?;
    let Some(network) = network.filter(|n| !n.fact("keeps").is_null()) else {
        return Ok(kept(&ctx, none(json!(id))));
    };
    let got = forget_account(&ctx, db, &place, &network, &account).await?;
    let out = json!({ "accountId": id, "posts": got.posts, "results": got.results });
    Ok(if got.posts + got.results > 0 || got.renamed { out } else { kept(&ctx, out) })
}

pub fn forget_tools() -> Vec<Tool> {
    let mut example = Map::new();
    example.insert("eventId".into(), json!(EXAMPLE_ID));
    example.insert("type".into(), json!("social-accounts.forget-due"));
    example.insert("recordKind".into(), Value::Null);
    example.insert("recordId".into(), Value::Null);
    example.insert("data".into(), json!({ "accountId": EXAMPLE_ID }));
    example.insert("activityId".into(), Value::Null);
    example.insert("occurredAt".into(), json!("2027-01-18T09:00:00.000Z"));
    vec![record_tool(Tool {
        name: FORGET_TOOL,
        title: "Forget what a network answered for a social account",
        description: "For the platform's timers only: forgets what a network whose terms limit how long it may be kept (YouTube, Google Business Profile) answered for a social account that was disconnected or whose sign-in the network took back, unless it is connected again: its captured posts' words and every post's figures are cleared, its name becomes the network's, and Metrics and the Activity log forget the same. Every Campaign stays with its notes, tags and ids, filled again by a later read. Posts written here stay as written.",
        input: due_event(),
        output: z::object([("accountId", ID.clone().nullable()), ("posts", z::number().int()), ("results", z::number().int())]),
        tables: vec!["campaigns", "campaign_targets", "social_accounts", "social_comments"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("What the network answered is forgotten for good; connecting the account again reads it anew into the same Campaigns."),
        principals: vec![PrincipalKind::System],
        purges: true,
        permission: Permission { module: MARKETING, action: RoleAction::ManageSettings },
        copy: CopyRule { snapshots: "not-applicable", shared_items: "not-applicable", reason: None },
        examples: vec![Value::Object(example)],
        handler: handler(forget),
        ..Tool::default()
    })]
}
