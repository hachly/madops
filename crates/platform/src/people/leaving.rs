// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet, HashMap};

use madops_base::context::{BusinessEventInput, CallResult, Ctx, NestedCallOptions, kept};
use madops_base::db::{Db, Param, Row};
use madops_base::error::{Error, ErrorCode};
use madops_base::record::kinds::built_in;
use madops_base::record::state::UndoItem;
use madops_base::record::{Given, GiveAs, GiveTo, Holding, Leaving, OwnConnection, Place, UNDO_TOOL, all_hooks, db_of, give_records, invalid, json_object, not_found, one, place_of, require_staff, rows, user_in_sub_account};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, handler};
use madops_base::z;
use serde_json::{Value, json};

use super::common::{reach_has, reach_of, refuse_wider_user, require_all_of, user_row};
use crate::util::{EXAMPLE_ID, defaults, id, instant, platform_tool};

const TOOL: &str = "users.hand-over";
const HERE: &str = "users.hand-over-here";
pub const CONNECTIONS_HERE: &str = "users.connections-here";

fn ruled() -> Vec<(String, Leaving)> {
    let mut out: Vec<(String, Leaving)> = all_hooks().into_iter().filter_map(|(kind, hooks)| Some((kind, hooks.leaving.clone()?))).collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn names(ruled: &[(String, Leaving)]) -> Vec<String> {
    ruled.iter().map(|(kind, _)| kind.clone()).collect()
}

pub async fn still_theirs(db: &Db, account_id: &str, user_ids: &[String]) -> Result<Vec<String>, Error> {
    let owners = rows(
        db,
        "SELECT DISTINCT s.owner_id FROM record_state s JOIN records r ON r.sub_account_id = s.sub_account_id AND r.account_id = s.account_id AND r.id = s.record_id
      WHERE s.account_id = $1 AND s.sub_account_id = ANY ((SELECT tenancy.sub_account_ids())::uuid[]) AND s.owner_id = ANY ($2::uuid[]) AND r.deleted_at IS NULL",
        &[Param::from(account_id), Param::array(user_ids)],
    )
    .await?;
    let held = holdings_of(db, account_id, user_ids).await?;
    Ok(owners.iter().map(|r| r.string("owner_id")).chain(held.into_iter().map(|held| held.user_id)).collect())
}

pub async fn holdings_of(db: &Db, account_id: &str, user_ids: &[String]) -> Result<Vec<Holding>, Error> {
    let ruled = ruled();
    let owned = rows(
        db,
        "SELECT s.owner_id::text AS user_id, s.sub_account_id::text AS sub, r.kind, count(*) AS n
       FROM record_state s JOIN records r ON r.sub_account_id = s.sub_account_id AND r.account_id = s.account_id AND r.id = s.record_id
      WHERE s.account_id = $1 AND s.sub_account_id = ANY ((SELECT tenancy.sub_account_ids())::uuid[]) AND s.owner_id = ANY ($2::uuid[])
        AND r.deleted_at IS NULL AND r.kind <> ALL ($3::text[]) GROUP BY 1, 2, 3",
        &[Param::from(account_id), Param::array(user_ids), Param::array(&names(&ruled))],
    )
    .await?;
    let mut out: Vec<Holding> = owned.iter().map(|r| Holding { user_id: r.string("user_id"), sub_account_id: r.string("sub"), kind: r.string("kind"), count: r.i64("n").unwrap_or(0) }).collect();
    for (_, hooks) in ruled {
        out.extend((hooks.held)(db.clone(), account_id.to_owned(), user_ids.to_vec()).await?);
    }
    Ok(out)
}

fn counted(by_kind: &BTreeMap<String, i64>) -> Value {
    json!(by_kind.iter().map(|(kind, count)| json!({ "kind": kind, "count": count })).collect::<Vec<_>>())
}

fn counts() -> z::Schema {
    z::array(z::object([("kind", z::string().describe("contact, opportunity (still open), task (still to do), conversation (assigned to them), ticket (assigned to them, not solved yet), manual-action (a call or text to make by hand), booking (an appointment still ahead), phone-number (its calls, also through its phone menu, ring them), or another kind of Record they own.")), ("count", z::number().int())]))
}

async fn reached(ctx: &Ctx, user_id: &str, lock: bool) -> Result<Row, Error> {
    Ok(user_row(db_of(ctx)?, user_id, lock).await?.filter(|user| user.bool("reached") == Some(true)).ok_or_else(not_found)?)
}

async fn own_connections(db: &Db, account_id: &str, user_id: &str) -> Result<Vec<(String, OwnConnection)>, Error> {
    let mut out = Vec::new();
    for (kind, hooks) in all_hooks() {
        if let Some(own) = &hooks.own {
            out.extend((own.held)(db.clone(), account_id.to_owned(), user_id.to_owned()).await?.into_iter().map(|c| (kind.clone(), c)));
        }
    }
    Ok(out)
}

pub async fn follow_connections(ctx: &Ctx, user_id: &str, works_in: impl Fn(&str) -> bool) -> Result<(), Error> {
    let own = own_connections(db_of(ctx)?, &ctx.tenant.account_id, user_id).await?;
    let places: BTreeSet<String> = own.into_iter().map(|(_, c)| c).filter(|c| !c.shared && c.ended == works_in(&c.sub_account_id)).map(|c| c.sub_account_id).collect();
    for place in places {
        let input = json!({ "userId": user_id, "worksHere": works_in(&place) });
        let there = NestedCallOptions { sub_account_id: Some(place.clone()), key: Some(place), ..NestedCallOptions::default() };
        match ctx.tools().call_with(CONNECTIONS_HERE, input, there).await? {
            CallResult::Err(refused) if refused.code != ErrorCode::Forbidden => return Err(refused.into()),
            _ => {}
        }
    }
    Ok(())
}

pub async fn follow_undone(ctx: &Ctx, items: &[UndoItem]) -> Result<(), Error> {
    for item in items {
        let gone = user_row(db_of(ctx)?, &item.record_id, false).await?.is_none_or(|user| user.ms("deactivated_at").is_some());
        let reach = reach_of(db_of(ctx)?, &item.record_id).await?;
        follow_connections(ctx, &item.record_id, |place| !gone && reach_has(&reach, place)).await?;
    }
    Ok(())
}

async fn connections_here(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let user_id = input["userId"].as_str().unwrap_or_default();
    for own in all_hooks().into_iter().filter_map(|(_, hooks)| hooks.own.clone()) {
        (own.follow)(ctx.clone(), place.clone(), user_id.to_owned(), input["worksHere"] == json!(true)).await?;
    }
    Ok(if ctx.activity.recorded() { json!({}) } else { kept(&ctx, json!({})) })
}

pub fn connections_here_tool() -> Tool {
    platform_tool(Tool {
        name: CONNECTIONS_HERE,
        title: "End or bring back a User's own connections in one Sub-account",
        description: "The part of removing or restoring a User, or changing which Sub-accounts they reach, that acts on what they connected for themself in one Sub-account: their private mailboxes and their calendar and video accounts are disconnected where they stop working, and wait for their own new sign-in where they are back.",
        scope: ToolScope::SubAccount,
        input: z::object([("userId", id()), ("worksHere", z::boolean())]),
        output: z::object([]),
        nested_in: Some(vec!["users.remove", "users.restore", "users.reach.set", UNDO_TOOL, "activity-log.check-undone"]),
        tables: vec!["email_mailboxes", "calendar_objects", "bookings"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "users", action: RoleAction::ManageSettings },
        examples: vec![json!({ "userId": EXAMPLE_ID, "worksHere": false })],
        handler: handler(connections_here),
        ..defaults()
    })
}

async fn holdings(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let user = reached(&ctx, input["userId"].as_str().unwrap_or_default(), false).await?;
    let mut by_kind: BTreeMap<String, i64> = BTreeMap::new();
    for held in holdings_of(db_of(&ctx)?, &ctx.tenant.account_id, &[user.string("id")]).await? {
        *by_kind.entry(held.kind).or_insert(0) += held.count;
    }
    let own = own_connections(db_of(&ctx)?, &ctx.tenant.account_id, &user.string("id")).await?;
    let mut connections: Vec<Value> = Vec::new();
    for (kind, c) in own.iter().filter(|(_, c)| !c.ended) {
        let place = one(db_of(&ctx)?, "SELECT name FROM sub_accounts WHERE id = $1", &[Param::from(c.sub_account_id.as_str())]).await?.map(|row| row.string("name"));
        connections.push(json!({ "kind": kind, "name": Some(&c.name).filter(|_| c.shared), "shared": c.shared, "subAccountId": c.sub_account_id, "subAccount": place.unwrap_or_default() }));
    }
    Ok(json!({ "userId": user.string("id"), "holdings": counted(&by_kind), "connections": connections }))
}

pub fn holdings_tool() -> Tool {
    platform_tool(Tool {
        name: "users.holdings",
        title: "Count what a User looks after",
        description: "How many Contacts, open Opportunities and other Records a staff User owns, Tasks they still have to do, conversations and open Tickets assigned to them, calls and texts to make by hand, appointments ahead they are booked for, and phone numbers that ring them, here or across the Sub-accounts you reach; and what they connected for themself (connections). Use it before users.remove or users.hand-over.",
        input: z::object([("userId", id())]),
        output: z::object([
            ("userId", id()),
            ("holdings", counts()),
            (
                "connections",
                z::array(z::object([("kind", z::string().describe("email-mailbox or calendar-connection (a calendar or video account).")), ("name", z::string().nullable()), ("shared", z::boolean()), ("subAccountId", id()), ("subAccount", z::string())]))
                    .describe("What they connected for themself. Removing them disconnects each one that is not shared; a shared mailbox (name: its address) stays connected until someone disconnects it."),
            ),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: "users", action: RoleAction::ManageSettings },
        examples: vec![json!({ "userId": EXAMPLE_ID })],
        handler: handler(holdings),
        ..defaults()
    })
}

async fn give_owned(ctx: &Ctx, db: &Db, place: &Place, to: &GiveTo, ruled: &[String]) -> Result<Given, Error> {
    let owned = rows(
        db,
        "SELECT r.id, r.kind FROM record_state s JOIN records r ON r.sub_account_id = s.sub_account_id AND r.account_id = s.account_id AND r.id = s.record_id
      WHERE s.sub_account_id = $1 AND s.account_id = $2 AND s.owner_id = $3 AND r.deleted_at IS NULL AND r.kind <> ALL ($4::text[]) ORDER BY r.kind, r.id",
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(to.from.as_str()), Param::array(ruled)],
    )
    .await?;
    let mut by_kind: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for row in &owned {
        by_kind.entry(row.string("kind")).or_default().push(row.string("id"));
    }
    let mut given = Given::default();
    for (kind, ids) in by_kind {
        join(&mut given, give_records(ctx, db, place, &kind, &ids, to, &HashMap::new(), GiveAs::Owner).await?);
    }
    Ok(given)
}

fn words(kind: &str, n: i64) -> String {
    let word = match (kind, built_in(kind)) {
        ("booking", _) => if n == 1 { "Appointment".to_owned() } else { "Appointments".to_owned() },
        ("ticket", _) => if n == 1 { "Ticket".to_owned() } else { "Tickets".to_owned() },
        ("manual-action", _) => if n == 1 { "Call or text to make by hand".to_owned() } else { "Calls and texts to make by hand".to_owned() },
        ("phone-number", _) => if n == 1 { "Phone number".to_owned() } else { "Phone numbers".to_owned() },
        ("conversation", _) => if n == 1 { "Conversation".to_owned() } else { "Conversations".to_owned() },
        (_, Some(spec)) => if n == 1 { spec.word.clone() } else { spec.words.clone() },
        _ => if n == 1 { "Record".to_owned() } else { "Records".to_owned() },
    };
    let mut chars = word.chars();
    format!("{n} {}{}", chars.next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default(), chars.as_str())
}

fn listed(parts: &[String]) -> String {
    match parts {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

fn join(all: &mut Given, more: Given) {
    for (user, by_kind) in more.counts {
        for (kind, n) in by_kind {
            *all.counts.entry(user.clone()).or_default().entry(kind).or_insert(0) += n;
        }
    }
    all.not_free.extend(more.not_free);
}

pub fn given_fields() -> Vec<(&'static str, z::Schema)> {
    vec![
        ("given", z::array(z::object([("userId", id().nullable()), ("holdings", counts())])).describe("Who got how many of each; userId null for what was left with nobody.")),
        (
            "notFree",
            z::array(z::object([("bookingId", id()), ("userId", id()), ("name", z::string()), ("start", instant()), ("when", z::string())])).describe("Appointments given to someone who has something else on then."),
        ),
    ]
}

fn given_out(given: &Given) -> Value {
    json!({
        "given": given.counts.iter().map(|(user, by_kind)| json!({ "userId": Some(user).filter(|u| !u.is_empty()), "holdings": counted(by_kind) })).collect::<Vec<_>>(),
        "notFree": given.not_free.iter().map(|n| json!({ "bookingId": n.record_id, "userId": n.user_id, "name": n.name, "start": n.start, "when": n.when })).collect::<Vec<_>>(),
    })
}

fn read_given(out: &Value) -> Given {
    let text = |v: &Value, key: &str| v[key].as_str().unwrap_or_default().to_owned();
    let mut given = Given::default();
    for one in out["given"].as_array().into_iter().flatten() {
        let counts = one["holdings"].as_array().into_iter().flatten().map(|h| (text(h, "kind"), h["count"].as_i64().unwrap_or(0)));
        given.counts.insert(text(one, "userId"), counts.collect());
    }
    given.not_free = out["notFree"].as_array().into_iter().flatten().map(|n| madops_base::record::NotFree { record_id: text(n, "bookingId"), user_id: text(n, "userId"), name: text(n, "name"), start: text(n, "start"), when: text(n, "when") }).collect();
    given
}

async fn asked(input: &Value, ctx: &Ctx) -> Result<(Row, GiveTo), Error> {
    let user = reached(ctx, input["userId"].as_str().unwrap_or_default(), true).await?;
    refuse_wider_user(ctx, &user.string("id")).await?;
    let mut to: Vec<String> = Vec::new();
    for given in input["toUserIds"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        if given == user.string("id") {
            return Err(invalid("toUserIds", format!("Give it to someone other than {}.", user.string("name"))).into());
        }
        if !to.iter().any(|id| id == given) {
            to.push(given.to_owned());
        }
    }
    let to = GiveTo { from: user.string("id"), to };
    Ok((user, to))
}

async fn hand_over(input: Value, ctx: Ctx) -> Result<Value, Error> {
    if ctx.tenant.sub_account_id.is_some() {
        return hand_over_here(input, ctx).await;
    }
    let (user, to) = asked(&input, &ctx).await?;
    require_all_of(&ctx, &to.from).await?;
    let db = db_of(&ctx)?;
    let mut places: Vec<String> = holdings_of(db, &ctx.tenant.account_id, std::slice::from_ref(&to.from)).await?.into_iter().map(|h| h.sub_account_id).collect();
    places.sort();
    places.dedup();
    let mut all = Given::default();
    for place in places {
        for id in &to.to {
            let receiver = user_in_sub_account(db, &Place { account_id: ctx.tenant.account_id.clone(), sub_account_id: place.clone() }, id).await?;
            if !receiver.ok {
                let sub = one(db, "SELECT name FROM sub_accounts WHERE id = $1", &[Param::from(place.as_str())]).await?.map(|row| row.string("name")).unwrap_or_default();
                return Err(invalid("toUserIds", format!("{} does not work in {sub}, where {} still has something.", receiver.name, user.string("name"))).into());
            }
        }
        let there = NestedCallOptions { sub_account_id: Some(place.clone()), key: Some(place), ..NestedCallOptions::default() };
        match ctx.tools().call_with(HERE, input.clone(), there).await? {
            CallResult::Ok { data, .. } => join(&mut all, read_given(&data)),
            CallResult::Err(refused) => return Err(refused.into()),
        }
    }
    if all.counts.is_empty() {
        return Ok(kept(&ctx, given_out(&all)));
    }
    Ok(given_out(&all))
}

async fn hand_over_here(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let (user, to) = asked(&input, &ctx).await?;
    let place = place_of(&ctx.tenant)?;
    for id in &to.to {
        require_staff(db, &place, id, "toUserIds").await?;
    }
    let ruled = ruled();
    let mut all = give_owned(&ctx, db, &place, &to, &names(&ruled)).await?;
    for (_, hooks) in ruled {
        join(&mut all, (hooks.give)(ctx.clone(), place.clone(), to.clone()).await?);
    }
    for (receiver, by_kind) in all.counts.iter().filter(|(id, _)| !id.is_empty()) {
        let parts: Vec<String> = by_kind.iter().map(|(kind, n)| words(kind, *n)).collect();
        let one = by_kind.values().sum::<i64>() == 1;
        let title = format!("{} {} yours now", listed(&parts), if one { "is" } else { "are" });
        let notify = json!({ "userIds": [receiver], "kind": "record.assigned", "title": title, "body": format!("From {}.", user.string("name")) });
        ctx.activity.event(BusinessEventInput::new("users.handed-over", json_object(&json!({ "fromUserId": to.from, "userId": receiver, "notify": notify }))));
    }
    if all.counts.is_empty() && ctx.activity.held().lines.is_empty() {
        return Ok(kept(&ctx, given_out(&all)));
    }
    Ok(given_out(&all))
}

pub fn hand_over_tool() -> Tool {
    platform_tool(Tool {
        name: TOOL,
        title: "Give a User's work to others",
        description: "Gives everything a staff User looks after to others in one step that one undo reverses: the Contacts, open Opportunities and other Records they own, their Tasks still to do, the conversations and open Tickets assigned to them, the calls and texts they were to make by hand, their appointments ahead, and the phone numbers and phone menus that ring them. Closed Opportunities stay theirs, so won money still counts for them, and whoever takes over follows those. toUserIds with one User gives it all to them, with several shares it out (what is about one Contact stays together), and empty leaves it with nobody (phone numbers then stay as they are, and calls pass over them). A conversation, Ticket, call or text goes only to someone who may view Conversations. Works for a User who was removed too. Each receiver gets one Notification, and people with an appointment are told who it is with now. The answer says who got what, and notFree lists appointments given to someone who has something else on then.",
        input: z::object([("userId", id()), ("toUserIds", z::array(id()).max(50))]),
        output: z::object(given_fields()),
        includes: vec![HERE],
        tables: vec!["record_state", "record_followers", "records", "tasks", "task_series", "conversations", "tickets", "conversation_manual_actions", "bookings", "calendar_objects", "phone.objects"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "users", action: RoleAction::ManageSettings },
        examples: vec![json!({ "userId": EXAMPLE_ID, "toUserIds": [EXAMPLE_ID] }), json!({ "userId": EXAMPLE_ID, "toUserIds": [] })],
        handler: handler(hand_over),
        ..defaults()
    })
}

pub fn hand_over_here_tool() -> Tool {
    Tool {
        name: HERE,
        title: "Give a User's work in one Sub-account to others",
        description: "The part of users.hand-over that acts in one Sub-account. Call users.hand-over instead.",
        scope: ToolScope::SubAccount,
        includes: vec![],
        handler: handler(hand_over_here),
        ..hand_over_tool()
    }
}
