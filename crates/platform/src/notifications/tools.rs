// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use madops_base::context::{BusinessEventInput, ChangeLine, Ctx, kept};
use madops_base::db::{Param, Row};
use madops_base::error::Error;
use madops_base::json::iso_ms;
use madops_base::kit::{app_link, fix_page, reader_as};
use madops_base::record::{acting_user, db_of, forbidden, invalid, json_object, not_found, one, rows};
use madops_base::seams::declared::brands::brands;
use madops_base::shared::domain_name::routable;
use madops_base::tenant::{Principal, PrincipalKind};
use madops_base::tool::{ActionClass, Calls, Permission, RoleAction, Tool, ToolScope, handler};
use madops_base::z;
use regex::Regex;
use serde_json::{Map, Value, json};

use super::notify::{ABOUT, CHOICES_KIND, DEFAULTS_KEY, NOTIFICATION_KINDS, SITE_REVIEW, WAITING, WAYS, choice_for, choices_for_realm, choices_id, defaults_in, spread, titled, with_own};
use super::notify_now;
use super::subjects::{AboutRow, MAIL_SUBJECT, SUBJECT_READS, Seen, Subject, kind_page, notification_body, subject_page, subjects_of};
use super::texts::{TEXTING_READS, TextSend, text_outcome, text_users};
use super::version_of;
use crate::access::common::GRANT;
use crate::settings::{own_setting, write_setting};
use crate::store::{FindOptions, NewObject, create, find, save_as};
use crate::util::{EXAMPLE_ID, PEOPLE, defaults, id, instant, migrator, platform_of, platform_tool, require_user, same};

pub(crate) const ALL: &str = "(SELECT n.account_id, n.id, n.sub_account_id, n.user_id, n.kind, n.record_id, n.record_kind, n.created_at, n.title, n.body, n.fix, n.in_app, r.read_at, r.version
   FROM (SELECT account_id, id, sub_account_id, user_id, kind, record_id, record_kind, created_at, title, body, NULL::jsonb AS fix, in_app FROM platform_notifications
         UNION ALL SELECT account_id, id, sub_account_id, user_id, kind, record_id, record_kind, created_at, title, body, fix, in_app FROM platform_inbox) n
   LEFT JOIN platform_notification_reads r ON r.account_id = n.account_id AND r.notification_id = n.id
   WHERE n.account_id = tenancy.account_id())";

fn about() -> z::Schema {
    z::object([("kind", z::string()), ("id", id()), ("name", z::string()), ("subAccountId", id()), ("page", z::string().optional())])
}

fn notification() -> z::Schema {
    z::object([
        ("id", id()),
        ("ids", z::array(id())),
        ("count", z::number().int()),
        ("kind", z::string()),
        ("subAccountId", id().nullable()),
        ("recordId", id().nullable()),
        ("about", about().nullable()),
        ("url", z::string().nullable()),
        ("at", instant()),
        ("title", z::string()),
        ("body", z::string()),
        ("read", z::boolean()),
    ])
}

fn choice_in() -> z::Schema {
    z::object([("kind", z::string()), ("inApp", z::boolean().optional()), ("email", z::boolean().optional()), ("push", z::boolean().optional()), ("sms", z::boolean().optional())])
}

fn choice_out() -> z::Schema {
    z::object([("kind", z::string()), ("inApp", z::boolean()), ("email", z::boolean()), ("push", z::boolean()), ("sms", z::boolean())])
}

fn choices_out() -> z::Schema {
    z::object([("choices", z::array(choice_out().extend([("own", z::boolean())])))])
}

fn iso_of(row: &Row, column: &str) -> String {
    row.ms(column).map(iso_ms).unwrap_or_default()
}

fn about_row(row: &Row) -> AboutRow {
    AboutRow { id: row.string("id"), sub_account_id: row.str("sub_account_id"), record_id: row.str("record_id"), record_kind: row.str("record_kind") }
}

const GRANT_REVOKED: &str = "grant.revoked";
const GROUP: &str = "a.sub_account_id, a.kind, a.record_id, a.title, CASE WHEN a.record_id IS NULL THEN a.body END";
const PASSES: usize = 10;
const RECENT: usize = 1000;

fn recent_sql(until: bool) -> String {
    format!(
        "(SELECT * FROM {ALL} a WHERE a.user_id = $1 AND a.in_app AND {here} {until} ORDER BY a.created_at DESC, a.id DESC LIMIT {RECENT})",
        here = here_sql(2),
        until = if until { "AND a.created_at <= transaction_timestamp()" } else { "" },
    )
}

fn here_sql(n: usize) -> String {
    format!(
        "(${n}::uuid IS NULL OR a.sub_account_id = ${n}::uuid OR (a.sub_account_id IS NULL AND (a.kind <> '{GRANT_REVOKED}' OR EXISTS (
           SELECT 1 FROM platform_objects g WHERE g.account_id = a.account_id AND g.kind = '{GRANT}' AND g.id = a.record_id
             AND g.data->'accountScope' IS DISTINCT FROM 'true'::jsonb AND (g.sub_account_id = ${n}::uuid OR g.data->'subAccountIds' ? (${n}::uuid)::text)))))"
    )
}

#[derive(Default)]
struct Window {
    unread: bool,
    until: bool,
    limit: Option<usize>,
    offset: usize,
}

async fn groups(ctx: &Ctx, user_id: &str, window: Window) -> Result<Vec<Row>, Error> {
    let sql = format!(
        "SELECT g.* FROM (
           SELECT a.id, a.kind, a.sub_account_id, a.record_id, a.record_kind, a.created_at, a.title, a.body, a.fix,
             row_number() OVER (PARTITION BY {GROUP} ORDER BY a.created_at DESC, a.id DESC) AS nth,
             (count(*) FILTER (WHERE a.read_at IS NULL) OVER (PARTITION BY {GROUP}))::int AS unread
           FROM {recent} a) g
         WHERE g.nth = 1 {unread} ORDER BY g.created_at DESC, g.id DESC LIMIT $3 OFFSET $4",
        recent = recent_sql(window.until),
        unread = if window.unread { "AND g.unread > 0" } else { "" },
    );
    let limit = window.limit.map_or(Param::Null, |n| Param::Text(n.to_string()));
    rows(db_of(ctx)?, &sql, &[Param::from(user_id), Param::from(ctx.tenant.sub_account_id.clone()), limit, Param::Text(window.offset.to_string())]).await
}

async fn ids_of(ctx: &Ctx, user_id: &str, page: &[&Row]) -> Result<HashMap<String, Vec<String>>, Error> {
    let array = |items: Vec<Option<String>>| Param::from_value(&Value::Array(items.into_iter().map(|item| item.map_or(Value::Null, Value::String)).collect()));
    let column = |name: &str| array(page.iter().map(|r| r.str(name)).collect());
    let bodies = array(page.iter().map(|r| if r.str("record_id").is_some() { None } else { Some(r.string("body")) }).collect());
    let found = rows(
        db_of(ctx)?,
        &format!(
            "SELECT p.id::text AS id, jsonb_agg(a.id::text ORDER BY a.created_at DESC, a.id DESC) AS ids
               FROM unnest($3::uuid[], $4::uuid[], $5::text[], $6::uuid[], $7::text[], $8::text[]) AS p(id, sub_account_id, kind, record_id, title, body)
               JOIN {recent} a ON a.kind = p.kind AND a.title = p.title
                 AND a.sub_account_id IS NOT DISTINCT FROM p.sub_account_id AND a.record_id IS NOT DISTINCT FROM p.record_id
                 AND (p.record_id IS NOT NULL OR a.body = p.body)
              GROUP BY p.id",
            recent = recent_sql(false)
        ),
        &[
            Param::from(user_id),
            Param::from(ctx.tenant.sub_account_id.clone()),
            column("id"),
            column("sub_account_id"),
            column("kind"),
            column("record_id"),
            column("title"),
            bodies,
        ],
    )
    .await?;
    Ok(found
        .iter()
        .map(|r| {
            let ids = match r.value("ids") {
                Value::Array(ids) => ids.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
                _ => Vec::new(),
            };
            (r.string("id"), ids)
        })
        .collect())
}

fn unread_in(row: &Row) -> i64 {
    row.i64("unread").unwrap_or(0)
}

fn named(title: &str, subject: &Subject) -> String {
    if !subject.name.is_empty() {
        return titled(title, Some(&subject.name));
    }
    if subject.word.is_empty() {
        return titled(title, None);
    }
    let article = if subject.word.starts_with(['A', 'E', 'I', 'O', 'U', 'a', 'e', 'i', 'o', 'u']) { "an" } else { "a" };
    let rest = format!("{article} {}", subject.word);
    match title.strip_prefix(ABOUT) {
        Some(tail) => {
            let mut chars = rest.chars();
            let first = chars.next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default();
            format!("{first}{}{}", chars.as_str(), titled(tail, Some(&rest)))
        }
        None => titled(title, Some(&rest)),
    }
}

fn notification_out(row: &Row, ids: Vec<String>, seen: Option<&Seen>, grant: Option<&GrantWords>, here: Option<&str>) -> Value {
    let kind = row.string("kind");
    let title = row.string("title");
    let subject = match seen {
        Some(Seen::Subject(subject)) => Some(subject),
        _ => None,
    };
    let (title, body, url) = match (grant, subject) {
        (Some(grant), _) => (grant.title.clone(), grant.body.clone(), grant.reconnect.then(|| fix_page(here, "settings/connected-assistants"))),
        (None, Some(subject)) => (
            named(&title, subject),
            notification_body(&kind, row.string("body"), Some(subject.name.as_str())),
            subject.page.clone().or_else(|| subject_page(Some(&subject.kind), Some(subject.sub_account_id.as_str()), &subject.id)),
        ),
        (None, None) => (
            titled(&title, None),
            notification_body(&kind, row.string("body"), None),
            row.str("record_id")
                .and_then(|id| subject_page(row.str("record_kind").as_deref(), row.str("sub_account_id").as_deref(), &id))
                .or_else(|| kind_page(&kind, row.str("sub_account_id").as_deref()).map(|(page, _)| page)),
        ),
    };
    let url = row.value("fix")["url"].as_str().map(str::to_owned).or(url);
    let mut out = Map::new();
    out.insert("id".into(), json!(row.string("id")));
    out.insert("count".into(), json!(ids.len()));
    out.insert("ids".into(), json!(ids));
    out.insert("kind".into(), json!(kind));
    out.insert("subAccountId".into(), json!(row.str("sub_account_id")));
    out.insert("recordId".into(), json!(row.str("record_id")));
    out.insert("about".into(), subject.map_or(Value::Null, Subject::to_json));
    out.insert("url".into(), json!(url));
    out.insert("at".into(), json!(iso_of(row, "created_at")));
    out.insert("title".into(), json!(title));
    out.insert("body".into(), json!(body));
    out.insert("read".into(), Value::Bool(unread_in(row) == 0));
    Value::Object(out)
}

fn left_out(row: &Row, seen: Option<&Seen>) -> bool {
    if row.string("title").is_empty() && row.string("body").is_empty() {
        return true;
    }
    match seen {
        Some(Seen::Unseen) => true,
        Some(Seen::Subject(_)) => false,
        None => row.str("record_id").is_some() && row.str("sub_account_id").is_some() && row.string("title").contains(ABOUT),
    }
}

pub(crate) async fn unread_of(ctx: &Ctx, user_id: &str, until: bool, shown: &HashSet<String>) -> Result<i64, Error> {
    let mut found = groups(ctx, user_id, Window { unread: true, until, ..Window::default() }).await?;
    let unread = found.len();
    found.retain(|row| !shown.contains(&row.string("id")));
    let about: Vec<AboutRow> = found.iter().map(about_row).collect();
    let subjects = subjects_of(ctx, &about, false, false).await?;
    Ok((unread - found.iter().filter(|row| left_out(row, subjects.get(&row.string("id")))).count()) as i64)
}

struct GrantWords {
    title: String,
    body: String,
    reconnect: bool,
}

static LEGACY_GRANT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^The Grant for (.+) was revoked\.$").expect("legacy grant pattern"));

fn assistant_name(client: &str, names: &HashMap<String, String>) -> String {
    if client == "in-app-assistant" {
        return "The In-app assistant".to_owned();
    }
    if client.starts_with("routine:") {
        return "A Routine".to_owned();
    }
    if let Some(name) = names.get(client).filter(|n| !crate::util::js_trim(n).is_empty()) {
        return name.clone();
    }
    let host = ["https://", "http://"].iter().find_map(|scheme| client.strip_prefix(scheme)).and_then(|rest| rest.split(['/', '?', '#']).next()).filter(|h| !h.is_empty());
    host.map_or_else(|| "An assistant".to_owned(), str::to_owned)
}

fn listed(names: &[String], total: usize) -> String {
    let more = total.saturating_sub(names.len().min(2));
    match names {
        [] if total > 1 => format!("{total} Sub-accounts"),
        [] => "a Sub-account".to_owned(),
        [one] if more == 0 => one.clone(),
        [one] => format!("{one} and {more} more"),
        [one, two] if more == 0 => format!("{one} and {two}"),
        [one, two, ..] => format!("{one}, {two} and {more} more"),
    }
}

async fn grant_words(ctx: &Ctx, user_id: &str, notices: &[&Row]) -> Result<HashMap<String, GrantWords>, Error> {
    let notices: Vec<(String, Option<String>, Option<String>)> = notices
        .iter()
        .filter(|r| r.string("kind") == GRANT_REVOKED)
        .map(|r| (r.string("id"), r.str("record_id"), LEGACY_GRANT.captures(&r.string("body")).map(|c| c[1].to_owned())))
        .collect();
    if notices.is_empty() {
        return Ok(HashMap::new());
    }
    let grant_ids: Vec<String> = notices.iter().filter_map(|n| n.1.clone()).collect();
    let legacy: Vec<String> = notices.iter().filter(|n| n.1.is_none()).filter_map(|n| n.2.clone()).collect();
    let grants = rows(
        db_of(ctx)?,
        "SELECT id::text AS id, data FROM platform_objects WHERE account_id = tenancy.account_id() AND kind = $1
           AND (id = ANY ($2::uuid[]) OR (data->>'sponsorId' = $3 AND data->>'status' = 'revoked' AND data->>'clientId' = ANY ($4::text[])))
         ORDER BY updated_at DESC",
        &[Param::from(GRANT), Param::array(&grant_ids), Param::from(user_id), Param::array(&legacy)],
    )
    .await?;
    let data_of = |row: &Row| row.value("data");
    let text = |data: &Value, key: &str| data.get(key).and_then(Value::as_str).map(str::to_owned);
    let mut clients: Vec<String> = legacy.clone();
    let mut places: Vec<String> = Vec::new();
    for row in &grants {
        let data = data_of(row);
        clients.extend(text(&data, "clientId"));
        if let Some(Value::Array(subs)) = data.get("subAccountIds") {
            places.extend(subs.iter().filter_map(Value::as_str).map(str::to_owned));
        }
    }
    let account_id = ctx.tenant.account_id.as_str();
    let m = migrator(&platform_of(ctx)?).await?;
    let mut names: HashMap<String, String> = HashMap::new();
    for row in m
        .query(
            "SELECT client_id, service_client_id, name FROM identity.mcp_clients WHERE account_id = $1 AND (client_id = ANY ($2::text[]) OR service_client_id = ANY ($2::text[]))",
            &[Param::from(account_id), Param::array(&clients)],
        )
        .await?
    {
        names.insert(row.string("client_id"), row.string("name"));
        if let Some(service) = row.str("service_client_id") {
            names.insert(service, row.string("name"));
        }
    }
    let sub_names: HashMap<String, String> = m
        .query(
            "SELECT s.id::text AS id, s.name FROM sub_accounts s JOIN users u ON u.account_id = s.account_id AND u.id = $3::uuid
              WHERE s.account_id = $1 AND s.id = ANY ($2::uuid[])
                AND (u.reach = 'all' OR EXISTS (SELECT 1 FROM user_reach r WHERE r.account_id = s.account_id AND r.user_id = u.id AND r.sub_account_id = s.id))",
            &[Param::from(account_id), Param::array(&places), Param::from(user_id)],
        )
        .await?
        .iter()
        .map(|r| (r.string("id"), r.string("name")))
        .collect();
    let account = m.query("SELECT name FROM accounts WHERE id = $1", &[Param::from(account_id)]).await?.first().map(|r| r.string("name")).unwrap_or_default();
    let here = ctx.tenant.sub_account_id.as_deref();
    let mut out = HashMap::new();
    for (notice, grant_id, client) in notices {
        let grant = match &grant_id {
            Some(id) => grants.iter().find(|g| g.string("id") == *id),
            None => grants.iter().find(|g| client.is_some() && text(&data_of(g), "clientId") == client),
        };
        let data = grant.map(data_of).unwrap_or(Value::Null);
        let client = text(&data, "clientId").or(client).unwrap_or_default();
        let name = assistant_name(&client, &names);
        let reconnect = client != "in-app-assistant" && !client.starts_with("routine:");
        if grant.is_none() {
            out.insert(notice, GrantWords { title: format!("{name} lost its access"), body: String::new(), reconnect });
            continue;
        }
        let reached: Vec<String> = match data.get("subAccountIds") {
            Some(Value::Array(subs)) => subs.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
            _ => Vec::new(),
        };
        let place = if data.get("accountScope") == Some(&Value::Bool(true)) && !account.is_empty() {
            account.clone()
        } else if let Some(here) = here.filter(|h| reached.iter().any(|s| s == h)) {
            sub_names.get(here).cloned().unwrap_or_default()
        } else {
            listed(&reached.iter().filter_map(|s| sub_names.get(s)).filter(|n| !n.is_empty()).cloned().collect::<Vec<String>>(), reached.len())
        };
        let body = if grant_id.is_some() { "Someone on your team revoked it.".to_owned() } else { String::new() };
        out.insert(notice, GrantWords { title: format!("{name} lost access to {place}"), body, reconnect });
    }
    Ok(out)
}

fn js_to_number(text: &str) -> f64 {
    let trimmed = crate::util::js_trim(text);
    if trimmed.is_empty() {
        return 0.0;
    }
    let decimal = Regex::new(r"^[+-]?(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?$").map(|re| re.is_match(trimmed)).unwrap_or(false);
    if decimal {
        return trimmed.parse::<f64>().unwrap_or(f64::NAN);
    }
    match trimmed {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    let radix = |prefix: [&str; 2], base: u32| {
        prefix.iter().find_map(|p| trimmed.strip_prefix(p)).filter(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_digit(base))).map(|rest| {
            rest.chars().fold(0f64, |acc, c| acc * f64::from(base) + f64::from(c.to_digit(base).unwrap_or(0)))
        })
    };
    radix(["0x", "0X"], 16).or_else(|| radix(["0o", "0O"], 8)).or_else(|| radix(["0b", "0B"], 2)).unwrap_or(f64::NAN)
}

async fn list_notifications(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Some(user_id) = acting_user(&ctx.tenant) else { return Ok(json!({ "notifications": [], "unread": 0, "cursor": null })) };
    let limit = input.get("limit").and_then(Value::as_f64).unwrap_or(50.0).max(1.0).min(200.0) as usize;
    let offset = match input.get("cursor") {
        Some(Value::String(cursor)) => js_to_number(cursor),
        _ => 0.0,
    };
    let start = if offset.is_finite() && offset > 0.0 { offset as usize } else { 0 };
    let mut at = start;
    let unread = input.get("unread") == Some(&Value::Bool(true));
    let mut page: Vec<(Row, Option<Seen>)> = Vec::new();
    let mut more = false;
    for _ in 0..PASSES {
        let want = limit - page.len();
        let found = groups(&ctx, &user_id, Window { unread, until: false, limit: Some(want + 1), offset: at }).await?;
        more = found.len() > want;
        let taken: Vec<Row> = found.into_iter().take(want).collect();
        let about: Vec<AboutRow> = taken.iter().map(about_row).collect();
        let mut subjects = subjects_of(&ctx, &about, true, true).await?;
        for row in taken {
            at += 1;
            let seen = subjects.remove(&row.string("id"));
            if !left_out(&row, seen.as_ref()) {
                page.push((row, seen));
            }
        }
        if !more || page.len() >= limit {
            break;
        }
    }
    let rows_shown: Vec<&Row> = page.iter().map(|(row, _)| row).collect();
    let grants = grant_words(&ctx, &user_id, &rows_shown).await?;
    let here = ctx.tenant.sub_account_id.as_deref();
    let mut ids = ids_of(&ctx, &user_id, &rows_shown).await?;
    let notifications: Vec<Value> = page
        .iter()
        .map(|(row, seen)| {
            let id = row.string("id");
            let ids = ids.remove(&id).filter(|ids| !ids.is_empty()).unwrap_or_else(|| vec![id.clone()]);
            notification_out(row, ids, seen.as_ref(), grants.get(&id), here)
        })
        .collect();
    let cursor = if more { json!(at.to_string()) } else { Value::Null };
    let unread = if start == 0 && !more {
        page.iter().filter(|(row, _)| unread_in(row) > 0).count() as i64
    } else {
        unread_of(&ctx, &user_id, false, &page.iter().map(|(row, _)| row.string("id")).collect()).await?
    };
    Ok(json!({ "notifications": notifications, "unread": unread, "cursor": cursor }))
}

async fn mark_read(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let user_id = require_user(&ctx.tenant)?;
    let ids: Option<Vec<String>> = input.get("ids").and_then(Value::as_array).map(|ids| ids.iter().filter_map(Value::as_str).map(str::to_owned).collect());
    if ids.is_none() && input.get("all") != Some(&Value::Bool(true)) {
        return Err(invalid("ids", "Name the Notifications to mark read, or say all.").into());
    }
    let db = db_of(&ctx)?;
    let target = match &ids {
        Some(ids) => rows(db, &format!("SELECT a.id, a.sub_account_id, a.read_at, a.version, a.user_id FROM {ALL} a WHERE a.id = ANY ($1::uuid[])"), &[Param::array(ids)]).await?,
        None => {
            rows(
                db,
                &format!(
                    "SELECT a.id, a.sub_account_id, a.read_at, a.version, a.user_id FROM {ALL} a
                     WHERE a.user_id = $1 AND a.in_app AND a.read_at IS NULL AND a.created_at <= transaction_timestamp() AND {}",
                    here_sql(2)
                ),
                &[Param::from(user_id.as_str()), Param::from(ctx.tenant.sub_account_id.clone())],
            )
            .await?
        }
    };
    if let Some(ids) = &ids {
        let distinct: HashSet<&String> = ids.iter().collect();
        if target.len() != distinct.len() || target.iter().any(|n| n.str("user_id").as_deref() != Some(user_id.as_str())) {
            return Err(not_found().into());
        }
    }
    let unread: Vec<&Row> = target.iter().filter(|n| n.value("read_at").is_null()).collect();
    if unread.is_empty() {
        return Ok(kept(&ctx, json!({ "unread": unread_of(&ctx, &user_id, true, &HashSet::new()).await? })));
    }
    let at = iso_ms(ctx.now());
    for n in unread {
        let id = n.string("id");
        let row = one(
            db,
            "INSERT INTO platform_notification_reads (account_id, notification_id, sub_account_id, user_id, read_at) VALUES (tenancy.account_id(), $1, $2, $3, $4)
           ON CONFLICT (account_id, notification_id) DO UPDATE SET read_at = EXCLUDED.read_at, sub_account_id = EXCLUDED.sub_account_id, version = platform_notification_reads.version + 1 RETURNING version",
            &[Param::from(id.as_str()), Param::from(n.str("sub_account_id")), Param::from(user_id.as_str()), Param::from(at.as_str())],
        )
        .await?;
        let mut before = Map::new();
        before.insert("read".into(), Value::Bool(false));
        before.insert("readAt".into(), Value::Null);
        let mut after = Map::new();
        after.insert("read".into(), Value::Bool(true));
        after.insert("readAt".into(), json!(at));
        let version_before = if n.value("version").is_null() { 0 } else { version_of(n) };
        ctx.activity.change(ChangeLine::new(super::NOTIFICATION_LINE, id, Some(before), Some(after), Some(version_before), row.map_or(0, |r| version_of(&r))));
    }
    Ok(json!({ "unread": unread_of(&ctx, &user_id, true, &HashSet::new()).await? }))
}

fn check_kinds(choices: &[Value]) -> Result<(), Error> {
    for (n, choice) in choices.iter().enumerate() {
        let kind = choice.get("kind").and_then(Value::as_str).unwrap_or("");
        if !NOTIFICATION_KINDS.contains(&kind) {
            return Err(invalid(format!("choices.{n}.kind"), format!("\"{kind}\" is not a kind of Notification. The kinds are: {}.", NOTIFICATION_KINDS.join(", "))).into());
        }
    }
    Ok(())
}

fn given_ways(choice: &Value) -> Map<String, Value> {
    let mut given = Map::new();
    for way in WAYS {
        if let Some(value) = choice.get(way) {
            given.insert(way.into(), value.clone());
        }
    }
    given
}

fn merged(onto: &Map<String, Value>, kind: &str, given: Map<String, Value>) -> Value {
    let mut out = Map::new();
    spread(&mut out, onto.get(kind).filter(|v| !v.is_null()));
    for (way, value) in given {
        out.insert(way, value);
    }
    Value::Object(out)
}

fn choices_json(all: &[(super::notify::Choice, bool)]) -> Value {
    Value::Array(all.iter().map(|(choice, own)| with_own(choice, *own)).collect())
}

async fn set_preferences(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let operator = ctx.tenant.principal.kind == PrincipalKind::Operator;
    let me = if operator { ctx.tenant.principal.id.clone() } else { require_user(&ctx.tenant)? };
    if let Some(Value::String(user_id)) = input.get("userId")
        && *user_id != me
    {
        return Err(forbidden("You may change only your own Notification choices, not another User's.", None).into());
    }
    let choices = input.get("choices").and_then(Value::as_array).cloned().unwrap_or_default();
    if operator {
        if choices.iter().any(|c| c["kind"] != SITE_REVIEW || !c["email"].is_boolean() || ["inApp", "push", "sms"].iter().any(|k| c.get(k).is_some())) {
            return Err(invalid("choices", "Choose email for Site review.").into());
        }
    } else {
        check_kinds(&choices)?;
    }
    let db = db_of(&ctx)?;
    let account_id = ctx.tenant.account_id.clone();
    let sub_account_id = ctx.tenant.sub_account_id.clone();
    let id = choices_id(&account_id, &me);
    let found = find(db, CHOICES_KIND, &id, FindOptions { lock: true, deleted: true, account_id: None }).await?;
    let stored: Map<String, Value> = match &found {
        Some(f) if f.deleted_at.is_none() => match f.get("choices") {
            Some(Value::Object(map)) => map.clone(),
            _ => Map::new(),
        },
        _ => Map::new(),
    };
    let mut mine = stored.clone();
    for choice in &choices {
        let kind = choice.get("kind").and_then(Value::as_str).unwrap_or("").to_owned();
        let value = merged(&stored, &kind, given_ways(choice));
        mine.insert(kind, value);
    }
    let mine = Value::Object(mine);
    if let Some(f) = &found
        && f.deleted_at.is_none()
        && same(f.get("choices").unwrap_or(&Value::Null), &mine)
    {
        return Ok(kept(&ctx, json!({ "choices": choices_json(&choices_for_realm(db, &account_id, sub_account_id.as_deref(), &me, operator).await?) })));
    }
    match &found {
        None => {
            create(&ctx, NewObject::new(CHOICES_KIND, json!({ "choices": mine })).with_id(id).account().of_user(me.clone())).await?;
        }
        Some(f) => {
            save_as(&ctx, f, json!({ "choices": mine }), Some(false)).await?;
        }
    }
    Ok(json!({ "choices": choices_json(&choices_for_realm(db, &account_id, sub_account_id.as_deref(), &me, operator).await?) }))
}

async fn get_preferences(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let operator = ctx.tenant.principal.kind == PrincipalKind::Operator;
    let me = if operator { ctx.tenant.principal.id.clone() } else { require_user(&ctx.tenant)? };
    Ok(json!({ "choices": choices_json(&choices_for_realm(db_of(&ctx)?, &ctx.tenant.account_id, ctx.tenant.sub_account_id.as_deref(), &me, operator).await?) }))
}

async fn set_defaults(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let choices = input.get("choices").and_then(Value::as_array).cloned().unwrap_or_default();
    check_kinds(&choices)?;
    let db = db_of(&ctx)?;
    let account_id = ctx.tenant.account_id.clone();
    let sub_account_id = ctx.tenant.sub_account_id.clone();
    let own = match own_setting(db, &account_id, sub_account_id.as_deref(), DEFAULTS_KEY).await? {
        None | Some(Value::Null) => Map::new(),
        Some(value) => {
            let mut map = Map::new();
            spread(&mut map, Some(&value));
            map
        }
    };
    let mut set = own.clone();
    for choice in &choices {
        let kind = choice.get("kind").and_then(Value::as_str).unwrap_or("").to_owned();
        let value = merged(&own, &kind, given_ways(choice));
        set.insert(kind, value);
    }
    write_setting(&ctx, DEFAULTS_KEY, Value::Object(set)).await?;
    let shown: Vec<Value> = defaults_in(db, &account_id, sub_account_id.as_deref())
        .await?
        .iter()
        .map(|choice| {
            let mut out = Map::new();
            for key in ["kind", "inApp", "email", "push", "sms"] {
                if let Some(value) = choice.0.get(key) {
                    out.insert(key.into(), value.clone());
                }
            }
            Value::Object(out)
        })
        .collect();
    Ok(json!({ "defaults": shown }))
}

async fn conversation_link(ctx: &Ctx, conversation_id: Option<&str>) -> Result<Option<String>, Error> {
    let (Some(id), Some(brands)) = (conversation_id, brands(&ctx.services.seams())) else { return Ok(None) };
    let sub_account_id = ctx.tenant.sub_account_id.as_deref();
    let host = brands.app_host(&ctx.tenant.account_id, sub_account_id, true).await?.filter(|h| routable(h));
    host.map(|host| app_link(&host, &fix_page(sub_account_id, &format!("conversations/{id}")))).transpose()
}

async fn send(input: Value, ctx: Ctx) -> Result<Value, Error> {
    if input["kind"] == SITE_REVIEW {
        return Err(invalid("kind", "Site review is for Operators only.").into());
    }
    let db = db_of(&ctx)?;
    let sub_account_id = ctx.tenant.sub_account_id.clone();
    let ids_in = |key: &str| -> Vec<String> { input.get(key).and_then(Value::as_array).map(|ids| ids.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default() };
    let user_ids = ids_in("userIds");
    let staff = rows(
        db,
        "SELECT u.id FROM users u WHERE u.account_id = tenancy.account_id() AND u.id = ANY ($1::uuid[]) AND u.deactivated_at IS NULL
           AND (u.reach = 'all' OR EXISTS (SELECT 1 FROM user_reach r WHERE r.account_id = u.account_id AND r.user_id = u.id AND r.sub_account_id = $2))",
        &[Param::array(&user_ids), Param::from(sub_account_id.clone())],
    )
    .await?;
    let staff: Vec<String> = staff.iter().map(|s| s.string("id")).collect();
    if let Some(missing) = user_ids.iter().position(|id| !staff.contains(id)) {
        return Err(invalid(format!("userIds.{missing}"), "Not a User of this Sub-account.").into());
    }
    let kind = input.get("kind").and_then(Value::as_str).unwrap_or("").to_owned();
    let title = input.get("title").and_then(Value::as_str).unwrap_or("").to_owned();
    let body = input.get("body").and_then(Value::as_str).unwrap_or("").to_owned();
    let record_id = input.get("recordId").and_then(Value::as_str).map(str::to_owned);
    let waiting = kind == WAITING;
    let about = waiting.then_some("conversation");
    let mut out: Vec<(String, String)> = Vec::new();
    let mut seen: Vec<&String> = Vec::new();
    for user_id in &user_ids {
        if seen.contains(&user_id) {
            continue;
        }
        seen.push(user_id);
        let id = notify_now(&ctx, user_id, &kind, &title, &body, record_id.as_deref(), about).await?;
        out.push((user_id.clone(), id));
    }
    let others = ids_in("others");
    if !others.is_empty() {
        let shown = json!({ "notify": { "others": others, "kind": kind, "title": title, "body": body, "recordId": record_id, "recordKind": about } });
        ctx.activity.event(BusinessEventInput::new("notifications.shown", json_object(&shown)));
    }
    let mut sends = Vec::new();
    let mut unreached: Vec<&String> = Vec::new();
    for (user_id, id) in &out {
        let choice = choice_for(db, &ctx.tenant.account_id, sub_account_id.as_deref(), user_id, &kind).await?;
        if ["inApp", "email"].iter().all(|way| !choice.wants(way)) {
            unreached.push(user_id);
        }
        if input.get("sms") == Some(&Value::Bool(true)) {
            sends.push(TextSend { user_id: user_id.clone(), notification_id: id.clone(), wants: choice.wants("sms") });
        }
    }
    let said = if waiting { conversation_link(&ctx, record_id.as_deref()).await?.unwrap_or_default() } else { body };
    let texts = text_users(&ctx, &sends, &title, &said).await?;
    let told = out.iter().map(|(user_id, id)| {
        let mut one = json!({ "userId": user_id, "id": id });
        if unreached.contains(&user_id) {
            one["off"] = json!(true);
        }
        if let Some(text) = texts.get(user_id) {
            one["sms"] = text.to_json();
        }
        one
    });
    Ok(json!({ "notifications": told.collect::<Vec<Value>>() }))
}

async fn mail_subject(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Some(sub_account_id) = ctx.tenant.sub_account_id.clone() else { return Err(not_found().into()) };
    let user_id = input.get("userId").and_then(Value::as_str).unwrap_or("").to_owned();
    let record_id = input.get("recordId").and_then(Value::as_str).unwrap_or("").to_owned();
    let record_kind = input.get("recordKind").and_then(Value::as_str).map(str::to_owned);
    let principal = Principal { kind: PrincipalKind::User, id: user_id, on_behalf_of: None };
    let Some(reader) = reader_as(&ctx, principal, "notifications.list").await? else { return Ok(json!({ "seen": "unseen", "name": null })) };
    let about = [AboutRow { id: record_id.clone(), sub_account_id: Some(sub_account_id), record_id: Some(record_id.clone()), record_kind }];
    Ok(match subjects_of(&reader, &about, true, false).await?.get(&record_id) {
        None => json!({ "seen": "kept", "name": null }),
        Some(Seen::Unseen) => json!({ "seen": "unseen", "name": null }),
        Some(Seen::Subject(subject)) => json!({ "seen": "named", "name": if subject.name.is_empty() { Value::Null } else { json!(subject.name) } }),
    })
}

const CONTACTS_VIEW: Permission = Permission { module: "contacts", action: RoleAction::View };

pub fn notification_tools() -> Vec<Tool> {
    let list_tool = platform_tool(Tool {
        name: "notifications.list",
        title: "List your Notifications",
        description: "Your Notifications here, newest first, with how many are unread. In a Sub-account they are its own and the Account's that apply to it; from the Account, all of yours. Repeats of the same kind about the same thing come as one, the newest, with count and the ids of all of them (mark them all read together). Each says what happened and names what it is about (about: its kind, id and name, and the Sub-account it is in) as you may see it now, with url, the page in the app it opens; one about something you no longer see, or that is gone, is left out and not counted. It covers your newest 1,000 here.",
        input: z::object([("unread", z::query_boolean().optional()), ("cursor", z::string().optional()), ("limit", z::coerce_number().int().optional())]),
        output: z::object([("notifications", z::array(notification())), ("unread", z::number().int()), ("cursor", z::string().nullable())]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: CONTACTS_VIEW,
        any_role: true,
        calls: Some(Calls::Only(SUBJECT_READS.to_vec())),
        examples: vec![json!({})],
        handler: handler(list_notifications),
        ..defaults()
    });
    let read = platform_tool(Tool {
        name: "notifications.read",
        title: "Mark Notifications read",
        description: "Marks some of your Notifications read, by id (for one that stands for repeats, every id in its ids), or all of those notifications.list shows here.",
        input: z::object([("ids", z::array(id()).min(1).optional()), ("all", z::literal(json!(true)).optional())]),
        output: z::object([("unread", z::number().int())]),
        tables: vec!["platform_notification_reads"],
        action_class: ActionClass::Reversible,
        principals: PEOPLE.to_vec(),
        permission: CONTACTS_VIEW,
        any_role: true,
        examples: vec![json!({ "all": true })],
        handler: handler(mark_read),
        ..defaults()
    });
    let preferences = platform_tool(Tool {
        name: "notifications.preferences.set",
        title: "Choose your Notifications",
        description: "Chooses, per kind, whether your Notifications reach you in the app, by email, by push and, for those sent as texts, by SMS to your phone. Sent as texts are only a workflow\u{2019}s notifications (kind workflow) and a customer who waits for a person (kind conversation.waiting), so to be texted about some things only, change which workflows text you. Kinds you do not choose follow the defaults. Nobody changes another User\u{2019}s choices.",
        input: z::object([("userId", id().optional()), ("choices", z::array(choice_in()).min(1))]),
        output: choices_out(),
        tables: vec!["platform_objects"],
        action_class: ActionClass::Reversible,
        principals: vec![PrincipalKind::User, PrincipalKind::InAppAssistant, PrincipalKind::Operator],
        operator_own: true,
        permission: CONTACTS_VIEW,
        any_role: true,
        examples: vec![
            json!({ "choices": [{ "kind": "message.new", "email": false }] }),
            json!({ "choices": [{ "kind": "mention", "push": false }] }),
            json!({ "choices": [{ "kind": "message.new", "email": true }] }),
        ],
        handler: handler(set_preferences),
        ..defaults()
    });
    let preferences_get = platform_tool(Tool {
        name: "notifications.preferences.get",
        title: "Read your Notification choices",
        description: "Every kind of Notification with how it reaches you, in the app, by email, by push and by SMS: your own choice, or the default it follows (own is false).",
        input: z::object([]),
        output: choices_out(),
        tables: vec![],
        action_class: ActionClass::Read,
        principals: vec![PrincipalKind::User, PrincipalKind::InAppAssistant, PrincipalKind::Operator],
        operator_own: true,
        permission: CONTACTS_VIEW,
        any_role: true,
        examples: vec![json!({})],
        handler: handler(get_preferences),
        ..defaults()
    });
    let defaults_tool = platform_tool(Tool {
        name: "notifications.defaults.set",
        title: "Set Notification defaults",
        description: "Sets, per kind, how Notifications reach Users here who have not chosen for themselves. A User\u{2019}s own choice always wins.",
        input: z::object([("choices", z::array(choice_in()).min(1))]),
        output: z::object([("defaults", z::array(choice_out()))]),
        tables: vec!["platform_objects"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: "settings", action: RoleAction::ManageSettings },
        examples: vec![
            json!({ "choices": [{ "kind": "booking.new", "email": false }] }),
            json!({ "choices": [{ "kind": "task.due", "push": false }] }),
            json!({ "choices": [{ "kind": "booking.new", "email": true }] }),
        ],
        handler: handler(set_defaults),
        ..defaults()
    });
    let send_tool = platform_tool(Tool {
        name: "notifications.send",
        title: "Send Users a Notification",
        description: "Sends staff Users of this Sub-account a Notification, such as a workflow's internal notification. Each reaches the User in the app or by email as they chose for its kind. With sms, it is also texted to each User's own phone (the one in their profile, else the mobile they confirmed for their texts), from the number or sender name the sending order picks for that phone, as an internal notification, not a conversation: it needs no Contact or consent, the Send limit does not hold it, each text is charged to the Wallet, and a User who turned texts off for its kind, or has no phone, is not texted, nor is one whose text the send check stops before the carrier, such as from a US number in no approved A2P campaign (sms in the answer says why). off in the answer: the User turned this kind off in the app and by email.",
        input: z::object([
            ("userIds", z::array(id()).min(1)),
            ("others", z::array(id()).optional().describe("Users who may see it too: they find it in the app, and get no email, push or text.")),
            ("kind", z::string().min(1)),
            ("title", z::string()),
            ("body", z::string()),
            ("recordId", id().optional()),
            ("sms", z::boolean().optional()),
        ]),
        output: z::object([("notifications", z::array(z::object([("userId", id()), ("id", id()), ("off", z::boolean().optional()), ("sms", text_outcome().nullable().optional())])))]),
        tables: vec!["platform_notifications", "platform_objects"],
        action_class: ActionClass::Irreversible,
        scope: ToolScope::SubAccount,
        permission: Permission { module: "contacts", action: RoleAction::Edit },
        includes: TEXTING_READS.to_vec(),
        examples: vec![
            json!({ "userIds": [EXAMPLE_ID], "kind": "workflow", "title": "A lead is waiting", "body": "Call Ada back today." }),
            json!({ "userIds": [EXAMPLE_ID], "kind": "workflow", "title": "A lead is waiting", "body": "Call Ada back today.", "sms": true }),
        ],
        handler: handler(send),
        ..defaults()
    });
    let mail_subject_tool = platform_tool(Tool {
        name: MAIL_SUBJECT,
        title: "Name a Notification's subject for its email",
        description: "For the Notifications mailer only: what a Notification is about, as the User it goes to may see it now (their Role's sight and rights here, each kind's own rule), as notifications.list names it: its name, or that they no longer see it. A conversation or an internal chat is judged by its own rule and named by nothing; any other object that is no Record is answered as kept.",
        input: z::object([("userId", id()), ("recordId", z::string().min(1).max(200)), ("recordKind", z::string().max(200).nullable())]),
        output: z::object([("seen", z::enumeration(&["named", "unseen", "kept"])), ("name", z::string().nullable())]),
        tables: vec![],
        action_class: ActionClass::Read,
        scope: ToolScope::SubAccount,
        principals: vec![PrincipalKind::System],
        settles: true,
        permission: CONTACTS_VIEW,
        examples: vec![json!({ "userId": EXAMPLE_ID, "recordId": EXAMPLE_ID, "recordKind": "contact" })],
        handler: handler(mail_subject),
        ..defaults()
    });
    vec![list_tool, read, preferences, preferences_get, defaults_tool, send_tool, mail_subject_tool]
}
