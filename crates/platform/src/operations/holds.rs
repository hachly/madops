// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::{ChangeLine, Ctx, Place, kept};
use madops_base::db::Param;
use madops_base::error::{Error, ToolError};
use madops_base::json::iso_ms;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, UndoRule, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::util::{defaults, derived_id, instant, migrator, platform_of, platform_tool};

const KINDS: [&str; 3] = ["read-only", "no-send", "no-charge"];

fn kind() -> z::Schema {
    z::enumeration(&KINDS)
}

fn hold_of(kind: &str) -> String {
    format!("kill-switch:{kind}")
}

fn by(id: &str) -> String {
    format!("operator:{id}")
}

fn logged(ctx: &Ctx, kind: &str, on: bool, note: &str) {
    let mut before = Map::new();
    before.insert("kind".into(), json!(kind));
    before.insert("on".into(), json!(!on));
    let mut after = Map::new();
    after.insert("kind".into(), json!(kind));
    after.insert("on".into(), json!(on));
    after.insert("note".into(), json!(note));
    let mut line = ChangeLine::new("kill-switch", derived_id(&["kill-switch", kind]), Some(before), Some(after), Some(if on { 0 } else { 1 }), if on { 1 } else { 2 });
    line.sub_account = Place::Account;
    ctx.activity.change(line);
}

fn hold() -> z::Schema {
    z::object([("stops", kind()), ("hold", z::string()), ("since", instant()), ("why", z::string())])
}

fn text<'a>(input: &'a Value, key: &str) -> &'a str {
    input.get(key).and_then(Value::as_str).unwrap_or("")
}

async fn list_handler(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let m = migrator(&platform_of(&ctx)?).await?;
    let found = m
        .query(
            "SELECT 'read-only' AS stops, hold, since, why FROM engine.write_holds
         UNION ALL SELECT 'no-send', hold, since, why FROM engine.send_holds
         UNION ALL SELECT 'no-charge', hold, since, why FROM engine.charge_holds
         ORDER BY since, hold",
            &[],
        )
        .await?;
    let holds: Vec<Value> = found
        .iter()
        .map(|r| json!({ "stops": r.string("stops"), "hold": r.string("hold"), "since": r.ms("since").map(iso_ms), "why": r.string("why") }))
        .collect();
    Ok(json!({ "holds": holds }))
}

async fn put_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let kind = text(&input, "kind").to_owned();
    let why = text(&input, "why").to_owned();
    let who = by(&ctx.tenant.principal.id);
    let hold = hold_of(&kind);
    let m = migrator(&platform_of(&ctx)?).await?;
    let sql = match kind.as_str() {
        "read-only" => "SELECT engine.write_hold_put($1, $2, $3) AS made",
        "no-send" => "SELECT engine.send_hold_put($1, ARRAY['*'], $2, $3) AS made",
        _ => "SELECT engine.charge_hold_put($1, $2, $3) AS made",
    };
    let found = m.query(sql, &[Param::from(hold), Param::from(why.as_str()), Param::from(who)]).await?;
    let already = found.first().and_then(|r| r.bool("made")) != Some(true);
    let out = json!({ "kind": kind, "on": true, "already": already });
    if already {
        return Ok(kept(&ctx, out));
    }
    logged(&ctx, &kind, true, &why);
    Ok(out)
}

async fn clear_handler(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let kind = text(&input, "kind").to_owned();
    let evidence = text(&input, "evidence").to_owned();
    let function = match kind.as_str() {
        "read-only" => "write_hold_clear",
        "no-send" => "send_hold_clear",
        _ => "charge_hold_clear",
    };
    let m = migrator(&platform_of(&ctx)?).await?;
    let found = m.query(&format!("SELECT engine.{function}($1, $2, $3) AS gone"), &[Param::from(hold_of(&kind)), Param::from(evidence.as_str()), Param::from(by(&ctx.tenant.principal.id))]).await?;
    let Some(row) = found.first() else { return Err(ToolError::internal("The hold could not be read back; nothing is known to have changed.").into()) };
    let was = row.bool("gone") == Some(true);
    let out = json!({ "kind": kind, "on": false, "was": was });
    if !was {
        return Ok(kept(&ctx, out));
    }
    logged(&ctx, &kind, false, &evidence);
    Ok(out)
}

pub fn tools() -> Vec<Tool> {
    vec![
        platform_tool(Tool {
            name: "operations.holds.list",
            title: "List the cell's kill switches",
            description: "Operators only, in the install's own Account: every hold standing on the cell's writes (read-only), sending (no-send) and charging (no-charge), whoever put it (an Operator's kill switch, a restore, a journal outage), with when and why.",
            input: z::object([]),
            output: z::object([("holds", z::array(hold()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: "operations", action: RoleAction::View },
            principals: vec![PrincipalKind::Operator],
            operator_own: true,
            examples: vec![json!({})],
            handler: handler(list_handler),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "operations.holds.put",
            title: "Turn a kill switch on",
            description: "Operators only, in the install's own Account, with no deploy: turns on read-only (every call that is not a read from a person, an agent or an App is refused; the platform's own jobs, signed provider events and Operators go on), no-send (no queued send of any kind leaves; each waits and goes once it is off) or no-charge (no charge, refund or payout reaches a payment provider; each is asked again once it is off) for the whole cell, at once. Kept with why in the hold's log. Already on, it stays as it was.",
            input: z::object([("kind", kind()), ("why", z::string().trim().min(1).max(2000))]),
            output: z::object([("kind", kind()), ("on", z::literal(json!(true))), ("already", z::boolean())]),
            tables: vec!["write_holds", "send_holds", "charge_holds"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Turned off by operations.holds.clear, with the evidence it may go."),
            permission: Permission { module: "operations", action: RoleAction::Edit },
            principals: vec![PrincipalKind::Operator],
            operator_own: true,
            examples: vec![json!({ "kind": "no-send", "why": "A provider is sending duplicates; holding every send while it is looked at." })],
            handler: handler(put_handler),
            ..defaults()
        }),
        platform_tool(Tool {
            name: "operations.holds.clear",
            title: "Turn a kill switch off",
            description: "Operators only, in the install's own Account: turns off the kill switch an Operator put (kill-switch:<kind>), on the evidence that it may go, kept in the hold's log. A hold a restore or a journal outage put is left to its own step. Already off, nothing changes.",
            input: z::object([("kind", kind()), ("evidence", z::string().trim().min(1).max(2000))]),
            output: z::object([("kind", kind()), ("on", z::literal(json!(false))), ("was", z::boolean())]),
            tables: vec!["write_holds", "send_holds", "charge_holds"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Turned on again by operations.holds.put."),
            permission: Permission { module: "operations", action: RoleAction::Edit },
            principals: vec![PrincipalKind::Operator],
            operator_own: true,
            examples: vec![json!({ "kind": "no-send", "evidence": "The provider fixed the duplicates (their incident note); the test send went once." })],
            handler: handler(clear_handler),
            ..defaults()
        }),
    ]
}
