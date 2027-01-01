// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::collate::locale_compare;
use madops_base::context::{Ctx, kept};
use madops_base::error::Error;
use madops_base::js::date_parse;
use madops_base::json::same_value;
use madops_base::record::util::EXAMPLE_ID;
use madops_base::record::{db_of, invalid, not_found, place_of, record_tool};
use madops_base::shared::js::{to_lower, trim};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::objects::{CHANNEL_ACCOUNT, change_object};
use madops_base::shared::wall_clock::known_time_zone;
use crate::schemas::{agent_mode, business_hours, consent_box, hex_color, id, instant, pre_chat_field, spam_action, widget_settings};
use crate::store::MODULE;
use crate::tools::channels::channel_account_row;
use crate::util::{Row, get, id_of, num, p, rows_of, s, str_of};
use crate::widget::{DEFAULT_AWAY_MESSAGE, host_of, widget_of};

const FIGURES: [&str; 9] = ["opens", "chats", "withDetails", "replied", "medianFirstReplySeconds", "byPerson", "byAgent", "ratedUp", "ratedDown"];
const SUMMED: [&str; 8] = ["opens", "chats", "withDetails", "replied", "byPerson", "byAgent", "ratedUp", "ratedDown"];

fn figures() -> z::Schema {
    z::object([
        ("opens", z::number().int()),
        ("chats", z::number().int()),
        ("withDetails", z::number().int()),
        ("replied", z::number().int()),
        ("medianFirstReplySeconds", z::number()),
        ("byPerson", z::number().int()),
        ("byAgent", z::number().int()),
        ("ratedUp", z::number().int()),
        ("ratedDown", z::number().int()),
    ])
}

fn empty() -> Map<String, Value> {
    FIGURES.iter().map(|k| ((*k).to_owned(), json!(0))).collect()
}

fn js_round(n: f64) -> f64 {
    let floor = n.floor();
    if n - floor >= 0.5 { floor + 1.0 } else { floor }
}

fn trimmed_or(value: &Value, or: Value) -> Value {
    match value.as_str().map(trim) {
        Some(text) if !text.is_empty() => Value::String(text.to_owned()),
        _ => or,
    }
}

async fn configure(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let row = channel_account_row(db, &place, &input.get("channelAccountId").map(str_of).unwrap_or_default(), true).await?;
    if s(&row, "channel") != "live-chat" {
        return Err(invalid("channelAccountId", "This Channel account is no chat widget.").into());
    }
    let was = widget_of(&row);
    let field = |key: &str| was.get(key).cloned().unwrap_or(Value::Null);
    let given = |key: &str| input.get(key);
    let listed = given("allowedHosts").cloned().unwrap_or_else(|| field("allowedHosts"));
    let mut hosts: Vec<String> = Vec::new();
    for (i, text) in listed.as_array().cloned().unwrap_or_default().iter().enumerate() {
        let text = str_of(text);
        let host = host_of(&text).filter(|h| h.contains('.'));
        let Some(host) = host else { return Err(invalid(&format!("allowedHosts.{i}"), format!("{text} is not a host name, such as www.example.com.")).into()) };
        hosts.push(host);
    }
    let agent = given("agentMode").cloned().unwrap_or_else(|| field("agentMode"));
    let pre_chat = crate::util::unique(crate::util::strings(given("preChat").unwrap_or(&field("preChat"))));
    let consent = given("consent").cloned().unwrap_or_else(|| field("consent"));
    if !consent.is_null() {
        let sms = consent.get("channel").and_then(Value::as_str) == Some("sms");
        if !pre_chat.iter().any(|f| f == if sms { "phone" } else { "email" }) {
            return Err(invalid(
                "consent",
                format!(
                    "The consent box is for {}.",
                    if sms { "texts, so the form must ask for a phone number" } else { "email, so the form must ask for an email address" }
                ),
            )
            .into());
        }
    }
    let mut next = Map::new();
    next.insert("allowedHosts".into(), json!(crate::util::unique(hosts)));
    next.insert("preChat".into(), json!(pre_chat));
    next.insert("greeting".into(), given("greeting").map_or_else(|| field("greeting"), |g| trimmed_or(g, Value::Null)));
    next.insert("officeHours".into(), given("officeHours").cloned().unwrap_or_else(|| field("officeHours")));
    next.insert("awayMessage".into(), given("awayMessage").map_or_else(|| field("awayMessage"), |a| trimmed_or(a, json!(DEFAULT_AWAY_MESSAGE))));
    next.insert("agentMode".into(), agent);
    next.insert("aiNotice".into(), given("aiNotice").map_or_else(|| field("aiNotice"), |a| trimmed_or(a, Value::Null)));
    next.insert("color".into(), given("color").map_or_else(|| field("color"), |c| c.as_str().map_or(Value::Null, |c| json!(to_lower(c)))));
    for key in ["attachments", "rating"] {
        next.insert(key.into(), given(key).cloned().unwrap_or_else(|| field(key)));
    }
    next.insert("consent".into(), consent);
    for key in ["voiceNotes", "spam", "spamAction"] {
        next.insert(key.into(), given(key).cloned().unwrap_or_else(|| field(key)));
    }
    let open = given("open").and_then(Value::as_bool).unwrap_or(was.get("open") != Some(&Value::Bool(false)));
    if !open {
        next.insert("open".into(), json!(false));
    }
    let mut out = Map::new();
    out.insert("channelAccountId".into(), json!(id_of(&row)));
    out.extend(next.clone());
    let next = Value::Object(next);
    if !get(&row, "widget").is_null() && same_value(&next, &was) {
        return Ok(kept(&ctx, Value::Object(out)));
    }
    let mut set = Map::new();
    set.insert("widget".into(), next);
    change_object(&ctx, db, &place, &CHANNEL_ACCOUNT, &row, &set).await?;
    Ok(Value::Object(out))
}

fn bucket(by: Option<&str>, at: &str) -> String {
    match by {
        Some("day") => format!("to_char({at} AT TIME ZONE coalesce((SELECT c.time_zone FROM client_settings c WHERE c.sub_account_id = $1), 'UTC'), 'YYYY-MM-DD')"),
        Some("website") => "host".to_owned(),
        _ => "NULL::text".to_owned(),
    }
}

fn median_of(row: Option<&Row>) -> Value {
    match row.map(|r| get(r, "median")) {
        None | Some(Value::Null) => json!(0),
        Some(median) => z::number_value(js_round(crate::util::num_of(median))),
    }
}

async fn stats(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let from = input.get("from").map(str_of).unwrap_or_default();
    let to = input.get("to").map(str_of).unwrap_or_default();
    if matches!((date_parse(&to), date_parse(&from)), (Some(t), Some(f)) if t < f) {
        return Err(invalid("to", "The range is not valid: it ends before it starts.").into());
    }
    let row = channel_account_row(db, &place, &input.get("channelAccountId").map(str_of).unwrap_or_default(), false).await?;
    if s(&row, "channel") != "live-chat" {
        return Err(not_found().into());
    }
    let by = input.get("by").and_then(Value::as_str);
    let args = [p(place.sub_account_id.as_str()), p(place.account_id.as_str()), p(id_of(&row)), p(from.as_str()), p(to.as_str())];
    let opens = rows_of(
        db,
        &format!(
            "SELECT {} AS key, count(*) AS opens FROM live_chat_opens
          WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND at >= $4 AND at < $5 GROUP BY 1",
            bucket(by, "at")
        ),
        &args,
    )
    .await?;
    let chats = rows_of(
        db,
        &format!(
            "SELECT {} AS key,
                count(*) FILTER (WHERE first_message_at IS NOT NULL) AS chats,
                count(*) FILTER (WHERE email IS NOT NULL OR phone IS NOT NULL) AS with_details,
                count(*) FILTER (WHERE first_reply_at IS NOT NULL) AS replied,
                percentile_cont(0.5) WITHIN GROUP (ORDER BY extract(epoch FROM first_reply_at - first_message_at)) FILTER (WHERE first_reply_at IS NOT NULL) AS median,
                count(*) FILTER (WHERE first_reply_by = 'person') AS by_person,
                count(*) FILTER (WHERE first_reply_by = 'agent') AS by_agent,
                count(*) FILTER (WHERE rating = 'up') AS rated_up,
                count(*) FILTER (WHERE rating = 'down') AS rated_down
           FROM live_chat_visitors
          WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3
            AND coalesce(first_message_at, created_at) >= $4 AND coalesce(first_message_at, created_at) < $5
          GROUP BY 1",
            bucket(by, "coalesce(first_message_at, created_at)")
        ),
        &args,
    )
    .await?;
    let mut by_key: Vec<(Option<String>, Map<String, Value>)> = Vec::new();
    let mut of = |key: Option<String>| -> usize {
        if let Some(at) = by_key.iter().position(|(k, _)| *k == key) {
            return at;
        }
        by_key.push((key, empty()));
        by_key.len() - 1
    };
    let count = |row: &Row, column: &str| z::number_value(num(row, column));
    let mut slots: Vec<(usize, Vec<(&str, Value)>)> = Vec::new();
    for o in &opens {
        slots.push((of(crate::util::text(o, "key")), vec![("opens", count(o, "opens"))]));
    }
    for c in &chats {
        slots.push((
            of(crate::util::text(c, "key")),
            vec![
                ("chats", count(c, "chats")),
                ("withDetails", count(c, "with_details")),
                ("replied", count(c, "replied")),
                ("medianFirstReplySeconds", median_of(Some(c))),
                ("byPerson", count(c, "by_person")),
                ("byAgent", count(c, "by_agent")),
                ("ratedUp", count(c, "rated_up")),
                ("ratedDown", count(c, "rated_down")),
            ],
        ));
    }
    for (at, values) in slots {
        for (name, value) in values {
            by_key[at].1.insert(name.to_owned(), value);
        }
    }
    let whole = rows_of(
        db,
        "SELECT percentile_cont(0.5) WITHIN GROUP (ORDER BY extract(epoch FROM first_reply_at - first_message_at)) AS median FROM live_chat_visitors
          WHERE sub_account_id = $1 AND account_id = $2 AND channel_account_id = $3 AND first_reply_at IS NOT NULL
            AND coalesce(first_message_at, created_at) >= $4 AND coalesce(first_message_at, created_at) < $5",
        &args,
    )
    .await?;
    let mut totals = empty();
    for name in SUMMED {
        let sum: f64 = by_key.iter().map(|(_, f)| f.get(name).map_or(0.0, crate::util::num_of)).sum();
        totals.insert(name.to_owned(), z::number_value(sum));
    }
    totals.insert("medianFirstReplySeconds".into(), median_of(whole.first()));
    let rows: Vec<Value> = if by.is_none() {
        Vec::new()
    } else {
        let mut sorted = by_key;
        sorted.sort_by(|(a, _), (b, _)| locale_compare(a.as_deref().unwrap_or(""), b.as_deref().unwrap_or("")));
        sorted.into_iter().map(|(key, values)| json!({ "key": key, "values": values })).collect()
    };
    Ok(json!({ "totals": totals, "rows": rows }))
}

pub fn tools() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "live-chat.widgets.configure",
            title: "Set a chat widget's settings",
            description: "Sets what a chat widget (its live-chat Channel account) does with a chat: the websites it opens on (allowedHosts; none listed opens anywhere), what its pre-chat form asks (name, email, phone), its greeting, its office hours (outside them each message is marked as written after hours and the visitor is told once per closed spell that the team is away, in awayMessage, unless an AI agent answers), when an AI agent on the account answers (agentMode: off, always, or outside-hours) and the line its first reply in each chat follows saying an AI is answering (aiNotice; off by default: null or empty says nothing) its colour on a page (color, #rrggbb; null for the widget's default), whether visitors may send pictures and PDFs (attachments) and voice notes (voiceNotes) and rate the chat thumbs up or down (rating), spam protection (spam: a chat whose form's hidden field is filled or whose first message is stuffed with links is flagged, and the Contact it makes is tagged for review; spamAction: the tag alone, or the tag and Do Not Disturb on texts, email or both, which the platform's job live-chat.spam.apply turns on after the visitor's call, only for a Contact the chat made; a Contact who existed is only tagged; marking a live chat as spam in the inbox applies the same Do Not Disturb to its Contact), and the pre-chat form's consent box (consent: its exact wording, the Channel and Purpose a tick consents to for the phone or email typed, whether it is required and starts ticked; null for none; its Channel's field must be on the form); open: false closes it, so every visitor is told the chat is not available (a Sites widget in the trash), and open: true opens it again. Fields left out stay as they are; answers the whole settings.",
            input: z::object([
                ("channelAccountId", id()),
                ("allowedHosts", z::array(z::string().max(300.0)).max(50.0).optional()),
                ("preChat", z::array(pre_chat_field()).max(3.0).optional()),
                ("greeting", z::string().max(500.0).nullable().optional()),
                ("officeHours", business_hours(known_time_zone()).nullable().optional()),
                ("awayMessage", z::string().max(1_000.0).nullable().optional()),
                ("agentMode", agent_mode().optional()),
                ("aiNotice", z::string().max(500.0).nullable().optional()),
                ("color", hex_color().nullable().optional()),
                ("attachments", z::boolean().optional()),
                ("rating", z::boolean().optional()),
                ("voiceNotes", z::boolean().optional()),
                ("spam", z::boolean().optional()),
                ("spamAction", spam_action().optional()),
                ("consent", consent_box().nullable().optional()),
                ("open", z::boolean().optional()),
            ]),
            output: widget_settings().extend([("channelAccountId", id())]),
            tables: vec!["channel_accounts"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::ManageSettings },
            examples: vec![json!({ "channelAccountId": EXAMPLE_ID, "allowedHosts": ["www.example.com"], "greeting": "Hi! How can we help?" })],
            handler: handler(configure),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "live-chat.widgets.stats",
            title: "Read a chat widget's figures",
            description: "A chat widget's figures for a period (from inclusive, to exclusive): how often it opened, how many visitors wrote, how many left an email or phone, how many chats someone answered, the median time to the first answer, how many first answers a person and an AI agent gave, and how many chats visitors rated thumbs up and down; by day in the business's time zone or by website when asked. Opens are counted with no identifier, so a visitor who declined analytics counts the same.",
            input: z::object([("channelAccountId", id()), ("from", instant()), ("to", instant()), ("by", z::enumeration(&["day", "website"]).optional())]),
            output: z::object([("totals", figures()), ("rows", z::array(z::object([("key", z::string().nullable()), ("values", figures())])))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            examples: vec![json!({ "channelAccountId": EXAMPLE_ID, "from": "2027-01-01T00:00:00.000Z", "to": "2027-02-01T00:00:00.000Z", "by": "day" })],
            handler: handler(stats),
            ..Tool::default()
        }),
    ]
}
