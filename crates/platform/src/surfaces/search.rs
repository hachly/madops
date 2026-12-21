// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeSet;

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::json::{js_cmp, stringify};
use madops_base::record::{FilterEnv, KINDS, KindSpec, Place, acting_user, db_of, hidden_anywhere, hidden_field_matches, invalid, live_kinds, phone_query, recheck_records, record_names, rows, search_attributes, search_envs};
use madops_base::roles::{Role, allows};
use madops_base::seams::search::{IndexName, IndexQuery, quoted, search_index, search_index_of};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::util::{defaults, id, js_trim, platform_tool, role_here};

struct Reader {
    place: Place,
    reader: Ctx,
}

struct Group {
    subs: Vec<String>,
    q: String,
    attributes: Vec<String>,
    free: Vec<String>,
    assigned: Vec<String>,
    viewer: Option<String>,
}

struct Hit {
    sub: String,
    kind: String,
    id: String,
}

fn listed(values: &[String]) -> String {
    format!("[{}]", values.iter().map(|v| quoted(v)).collect::<Vec<_>>().join(", "))
}

async fn query(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let q = js_trim(input.get("q").and_then(Value::as_str).unwrap_or_default()).to_owned();
    if q.is_empty() {
        return Err(invalid("q", "Type something to search for.").into());
    }
    let Some(index) = search_index_of(&ctx.services.seams()) else {
        return Err(Error::other("search.query needs the text index (createPlatform search), which this composition does not give"));
    };
    let asked_kinds: Option<Vec<String>> = input.get("kinds").and_then(Value::as_array).map(|all| all.iter().filter_map(Value::as_str).map(str::to_owned).collect());
    let db = db_of(&ctx)?;
    let mut readers: Vec<(Reader, Role)> = Vec::new();
    match &ctx.tenant.sub_account_id {
        Some(sub) => {
            if let Some(role) = role_here(&ctx).await? {
                readers.push((Reader { place: Place { sub_account_id: sub.clone(), account_id: ctx.tenant.account_id.clone() }, reader: ctx.clone() }, role));
            }
        }
        None => {
            let user_id = acting_user(&ctx.tenant);
            let reach = match &user_id {
                None => Vec::new(),
                Some(_) => rows(db, "SELECT unnest(tenancy.sub_account_ids())::text AS id", &[]).await?.iter().map(|r| r.string("id")).collect(),
            };
            for id in reach {
                let place = Place { sub_account_id: id.clone(), account_id: ctx.tenant.account_id.clone() };
                let role = match &user_id {
                    None => None,
                    Some(user) => madops_base::record::role_of(db, &place, user).await?,
                };
                if let Some(role) = role {
                    let mut reader = ctx.clone();
                    reader.visibility = ctx.services.visibility_in(&id).await?;
                    readers.push((Reader { place, reader }, role));
                }
            }
        }
    }
    let mut envs: Vec<(String, FilterEnv)> = Vec::new();
    let mut in_postgres: Vec<Hit> = Vec::new();
    let mut groups: Vec<(String, Group)> = Vec::new();
    for (Reader { place, reader }, role) in &readers {
        let live = live_kinds(db, place).await?;
        let mut kinds: Vec<String> = KINDS.iter().map(|(name, _)| name.clone()).collect();
        for kind in live.keys() {
            if !KINDS.iter().any(|(name, _)| name == kind) {
                kinds.push(kind.clone());
            }
        }
        kinds.retain(|kind| live.get(kind).copied().unwrap_or(0) > 0 && asked_kinds.as_ref().is_none_or(|asked| asked.contains(kind)));
        let mut attributes: Vec<String> = Vec::new();
        let mut free: Vec<String> = Vec::new();
        let mut assigned: Vec<String> = Vec::new();
        let hidden: BTreeSet<String> = hidden_anywhere(db, place).await?.into_iter().collect();
        let modules_off = reader.visibility.modules_off.clone();
        let visible = move |spec: &KindSpec| allows(role, &spec.module, RoleAction::View) && !modules_off.as_ref().is_some_and(|off| off.contains(&spec.module));
        for env in search_envs(db, place, &kinds, reader, Some(&visible)).await? {
            let kind = env.kind.clone();
            if env.sight.as_ref().is_some_and(|s| s.none) || (reader.visibility.only_assigned && reader.visibility.viewer_id.is_none()) {
                continue;
            }
            for attribute in search_attributes(&env) {
                if !attributes.contains(&attribute) {
                    attributes.push(attribute);
                }
            }
            if !hidden.is_empty() {
                for id in hidden_field_matches(db, &env, &q, &hidden, 20).await? {
                    in_postgres.push(Hit { sub: place.sub_account_id.clone(), kind: kind.clone(), id });
                }
            }
            let unnarrowed = env.sight.as_ref().is_none_or(|s| s.owned.is_none() && s.where_.is_none());
            if reader.visibility.only_assigned && unnarrowed {
                assigned.push(kind.clone());
            } else {
                free.push(kind.clone());
            }
            let key = format!("{}/{kind}", place.sub_account_id);
            match envs.iter_mut().find(|(k, _)| *k == key) {
                Some(slot) => slot.1 = env,
                None => envs.push((key, env)),
            }
        }
        if free.len() + assigned.len() == 0 || attributes.is_empty() {
            continue;
        }
        let viewer = if assigned.is_empty() { None } else { reader.visibility.viewer_id.clone() };
        attributes.sort_by(|a, b| js_cmp(a, b));
        let searched = phone_query(&q).unwrap_or_else(|| q.clone());
        let key = stringify(&json!({ "query": { "q": searched, "attributesToSearchOn": attributes }, "free": free, "assigned": assigned, "viewer": viewer }));
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, group)) => group.subs.push(place.sub_account_id.clone()),
            None => groups.push((key, Group { subs: vec![place.sub_account_id.clone()], q: searched, attributes, free, assigned, viewer })),
        }
    }
    let queries: Vec<IndexQuery> = groups
        .iter()
        .map(|(_, group)| {
            let mut kinds: Vec<String> = Vec::new();
            if !group.free.is_empty() {
                kinds.push(format!("kind IN {}", listed(&group.free)));
            }
            if let Some(viewer) = group.viewer.as_ref().filter(|_| !group.assigned.is_empty()) {
                kinds.push(format!("(kind IN {} AND seers = {})", listed(&group.assigned), quoted(viewer)));
            }
            IndexQuery { q: group.q.clone(), filter: format!("sub IN {} AND ({})", listed(&group.subs), kinds.join(" OR ")), attributes_to_search_on: group.attributes.clone() }
        })
        .collect();
    let retrieve: Vec<String> = ["id", "kind", "sub"].iter().map(|s| (*s).to_owned()).collect();
    let indexed = search_index(&*index, IndexName::Records, &queries, 50, &retrieve).await?;
    let text = |hit: &serde_json::Map<String, Value>, key: &str| hit.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    let mut found: Vec<Hit> = indexed.iter().map(|hit| Hit { sub: text(hit, "sub"), kind: text(hit, "kind"), id: text(hit, "id") }).collect();
    let indexed_ids: Vec<String> = found.iter().map(|hit| hit.id.clone()).collect();
    found.extend(in_postgres.into_iter().filter(|hit| !indexed_ids.contains(&hit.id)));
    let mut by_group: Vec<(String, Vec<String>)> = Vec::new();
    for hit in &found {
        let key = format!("{}/{}", hit.sub, hit.kind);
        match by_group.iter_mut().find(|(k, _)| *k == key) {
            Some((_, ids)) => ids.push(hit.id.clone()),
            None => by_group.push((key, vec![hit.id.clone()])),
        }
    }
    let mut shown: BTreeSet<String> = BTreeSet::new();
    for (key, ids) in &by_group {
        let Some((_, env)) = envs.iter().find(|(k, _)| k == key) else { continue };
        let sub = key.split('/').next().unwrap_or_default();
        let Some((reader, _)) = readers.iter().find(|(r, _)| r.place.sub_account_id == sub) else { continue };
        for id in recheck_records(db, env, &reader.reader.visibility, &q, ids).await? {
            shown.insert(id);
        }
    }
    let hits: Vec<&Hit> = found.iter().filter(|hit| shown.contains(&hit.id)).take(20).collect();
    let mut subs: Vec<&str> = Vec::new();
    for hit in &hits {
        if !subs.contains(&hit.sub.as_str()) {
            subs.push(&hit.sub);
        }
    }
    let mut names: Vec<(String, String)> = Vec::new();
    for sub in subs {
        let Some((reader, _)) = readers.iter().find(|(r, _)| r.place.sub_account_id == sub) else { continue };
        let ids: Vec<String> = hits.iter().filter(|hit| hit.sub == sub).map(|hit| hit.id.clone()).collect();
        for (id, name) in record_names(db, sub, &ids, Some(&reader.reader.visibility)).await? {
            match names.iter_mut().find(|(k, _)| *k == id) {
                Some(slot) => slot.1 = name,
                None => names.push((id, name)),
            }
        }
    }
    let out: Vec<Value> = hits
        .iter()
        .map(|hit| {
            let name = names.iter().find(|(id, _)| *id == hit.id).map_or_else(String::new, |(_, name)| name.clone());
            json!({ "kind": hit.kind, "id": hit.id, "name": name, "snippet": null })
        })
        .collect();
    Ok(json!({ "hits": out }))
}

fn kinds_param() -> z::Schema {
    z::preprocess(
        |value, _| match value {
            Some(Value::String(text)) => Some(Value::Array(text.split(',').filter(|part| !part.is_empty()).map(|part| Value::String(part.to_owned())).collect())),
            other => other,
        },
        z::array(z::string()),
    )
    .optional()
}

pub fn tools() -> Vec<Tool> {
    vec![platform_tool(Tool {
        name: "search.query",
        title: "Search Records",
        description: "Searches live Records of every kind from the search box, by name, email, phone and other fields you may see, forgiving a typo, best first. At Account scope it searches every Sub-account you reach, by your Role in each.",
        input: z::object([("q", z::string()), ("kinds", kinds_param())]),
        output: z::object([("hits", z::array(z::object([("kind", z::string()), ("id", id()), ("name", z::string()), ("snippet", z::string().nullable())])))]),
        tables: vec![],
        action_class: ActionClass::Read,
        scope: ToolScope::Either,
        permission: Permission { module: "contacts", action: RoleAction::View },
        examples: vec![json!({ "q": "ada" })],
        handler: handler(query),
        ..defaults()
    })]
}
