// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap};

use madops_base::context::Ctx;
use madops_base::db::Db;
use madops_base::error::Error;
use madops_base::json::{js_cmp, stringify};
use madops_base::record::{FilterEnv, KINDS, KindSpec, Place, acting_user, db_of, hidden_anywhere, hidden_field_matches, hidden_keys, invalid, list_param, live_kinds, match_reasons, phone_query, record_names, rows, search_attributes, search_envs, standard_values, still_seen};
use madops_base::kit::RecordVisibility;
use madops_base::roles::{Role, allows};
use madops_base::shared::phone::display_phone;
use madops_base::seams::search::{IndexQuery, SearchFilter, SourceIndex, search_index_of};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::util::{defaults, id, js_trim, platform_tool, role_here};

struct Reader {
    place: Place,
    reader: Ctx,
}

struct Hit {
    sub: String,
    kind: String,
    id: String,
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
    let asked_ids: Option<Vec<String>> = input.get("ids").and_then(Value::as_array).map(|all| all.iter().filter_map(Value::as_str).map(str::to_owned).collect());
    if asked_ids.is_some() && asked_kinds.as_ref().is_none_or(|kinds| kinds.len() != 1) {
        return Err(invalid("kinds", "Name the one kind these ids are of.").into());
    }
    if asked_ids.as_ref().is_some_and(|ids| ids.len() > 500) {
        return Err(invalid("ids", "Ask for at most 500 ids at once, one page of the list.").into());
    }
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
    let mut groups: Vec<(String, IndexQuery)> = Vec::new();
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
            if let Some(ids) = &asked_ids {
                in_postgres.extend(ids.iter().map(|id| Hit { sub: place.sub_account_id.clone(), kind: kind.clone(), id: id.clone() }));
            } else if !hidden.is_empty() {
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
        if asked_ids.is_some() || free.len() + assigned.len() == 0 || attributes.is_empty() {
            continue;
        }
        let viewer = if assigned.is_empty() { None } else { reader.visibility.viewer_id.clone() };
        attributes.sort_by(|a, b| js_cmp(a, b));
        let searched = phone_query(&q).unwrap_or_else(|| q.clone());
        let key = stringify(&json!({ "query": { "q": searched, "attributesToSearchOn": attributes }, "free": free, "assigned": assigned, "viewer": viewer }));
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, group)) => group.filter.subs.push(place.sub_account_id.clone()),
            None => groups.push((
                key,
                IndexQuery {
                    q: searched,
                    filter: SearchFilter { subs: vec![place.sub_account_id.clone()], free, assigned, viewer, ..SearchFilter::default() },
                    attributes_to_search_on: attributes,
                },
            )),
        }
    }
    let queries: Vec<IndexQuery> = groups.into_iter().map(|(_, query)| query).collect();
    let indexed = index.search(SourceIndex::Records, &queries, 50, &["id", "kind", "sub"]).await?;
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
        shown.extend(still_seen(db, env, &reader.reader.visibility, ids).await?);
    }
    let hits: Vec<&Hit> = found.iter().filter(|hit| shown.contains(&hit.id)).take(asked_ids.as_ref().map_or(20, Vec::len)).collect();
    let mut why = HashMap::new();
    for (key, env) in &envs {
        let ids: Vec<String> = hits.iter().filter(|hit| *key == format!("{}/{}", hit.sub, hit.kind)).map(|hit| hit.id.clone()).collect();
        why.extend(match_reasons(db, env, &q, &ids).await?);
    }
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
    let mut about: HashMap<String, String> = HashMap::new();
    for (Reader { place, reader }, _) in &readers {
        let ids: Vec<String> = hits.iter().filter(|hit| hit.sub == place.sub_account_id && hit.kind == "contact").map(|hit| hit.id.clone()).collect();
        about.extend(contacts_about(db, place, &ids, &reader.visibility).await?);
    }
    let out: Vec<Value> = hits
        .iter()
        .map(|hit| {
            let name = names.iter().find(|(id, _)| *id == hit.id).map_or_else(String::new, |(_, name)| name.clone());
            let (field, snippet) = why.remove(&hit.id).unzip();
            let about = about.remove(&hit.id).filter(|a| *a != name && !a.is_empty());
            json!({ "kind": hit.kind, "id": hit.id, "name": name, "field": field, "snippet": snippet, "about": about })
        })
        .collect();
    Ok(json!({ "hits": out }))
}

async fn contacts_about(db: &Db, place: &Place, ids: &[String], visibility: &RecordVisibility) -> Result<Vec<(String, String)>, Error> {
    let hidden = hidden_keys(&[], visibility);
    let fields: Vec<String> = ["phone", "email", "address"].into_iter().filter(|f| !hidden.contains(*f)).map(str::to_owned).collect();
    let found = standard_values(db, place, "contact", ids, &fields, false).await?;
    Ok(found
        .into_iter()
        .map(|(id, values)| {
            let said = |key: &str| values.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
            let phone = said("phone");
            let address = values.get("address").cloned().unwrap_or(Value::Null);
            let street: Vec<&str> = [address["lines"][0].as_str(), address["city"].as_str()].into_iter().flatten().filter(|p| !p.is_empty()).collect();
            let parts = [if phone.is_empty() { phone } else { display_phone(&phone, None) }, said("email"), street.join(", ")];
            (id, parts.into_iter().filter(|p| !p.is_empty()).take(2).collect::<Vec<_>>().join(" · "))
        })
        .collect())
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
        description: "Searches live Records of every kind from the search box, by name, email, phone and other fields you may see, forgiving a typo, best first. When the name does not match, field and snippet say which field did, as in Spouse: Laura Benson. about tells people of one name apart: a Contact's phone, email and street, the first two it has. With ids, Records of one kind, it says that for just these. At Account scope it searches every Sub-account you reach, by your Role in each.",
        input: z::object([("q", z::string()), ("kinds", kinds_param()), ("ids", list_param(id()).optional())]),
        output: z::object([("hits", z::array(z::object([("kind", z::string()), ("id", id()), ("name", z::string()), ("field", z::string().nullable()), ("snippet", z::string().nullable()), ("about", z::string().nullable())])))]),
        tables: vec![],
        action_class: ActionClass::Read,
        scope: ToolScope::Either,
        permission: Permission { module: "contacts", action: RoleAction::View },
        any_role: true,
        examples: vec![json!({ "q": "ada" })],
        handler: handler(query),
        ..defaults()
    })]
}
