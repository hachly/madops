// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};

use madops_base::indexmap::{IndexMap, IndexSet};
use madops_base::json::JsonObject;
use madops_base::context::{CallResult, ChangeLine, Ctx, NestedCallOptions, OutsideAgain, OutsideOptions, Place as CorePlace, kept};
use madops_base::db::{Db, Param, Row};
use madops_base::error::{Error, NeedsPerson, ToolError};
use madops_base::kit::{AGENT_BULK_LIMIT, COPY_OVERRIDE, hide_secrets_in, refuse_locked_copies};
use madops_base::kit::outbox::{UndoLine as VersionLine, unchanged_since};
use madops_base::outbox::{WORK_REFERENCE, called_in};
use madops_base::permission::{CheckedTool, PermissionDecision, PermissionRequest, Right};
use madops_base::record::{
    ARRIVAL, AfterProvider, RecordUndoTarget, SaveOptions, SharedState, StateChange, UndoItem, UndoLine as HeldLine, follow_on_records, hold_before_undo, holds_owner_role, json_object, lock_key,
    require_kind_right, save_states, tags_by_name,
};
use madops_base::runtime::deletes;
use madops_base::seams::copying::setting_id;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ROLE_ACTIONS, SensitiveKind, UndoBy, UndoRule};
use madops_base::words::right_in_words;
use std::collections::BTreeMap;

use crate::tools::kind_names::is_kind_tool;
use crate::tools::{fields, files, links, notes, smart_lists};
use madops_base::js::date_parse;
use madops_base::json::{iso_ms, same_value};
use madops_base::record::{
    EXAMPLE_ID, FilterEnv, ID, ListViewer, LoadFields, PRINCIPAL_REF, Place, RecordInfo, TimelineSubject, timeline_of, account_role_allows, acting_user, db_of, fields_read, filter_read, find_records, forbidden, hidden_keys, hooks_of, TrashMove, ahead_choice, ahead_of, ahead_shown, asked_ahead, cancel_ahead, invalid, is_admin,
    is_record_kind, is_state_snapshot, json_param, kind_hidden, load_fields, load_smart_list, logged_seen, may_do, names_shown, not_found, one, out_of_reach, place_of, record_tool, rows, seen_ids, sees_list,
    sees_record, text, trash_followers, unseen_objects,
};
use madops_base::record::contact_sight;
use madops_base::shared::js;
use madops_base::shared::{with_other_forms, with_other_forms_set};
use madops_base::tool::{ActionClass, Calls, Permission, RoleAction, Tool, ToolScope, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::schemas::activity_entry;
use crate::tools::kind_names::is_undo_tool;
use crate::types::Records;

const SNAPSHOT_KEPT: [&str; 12] = ["id", "version", "kind", "objectId", "ownerId", "followerIds", "tagIds", "tags", "fields", "attached", "createdAt", "deletedAt"];

const OBJECT_KINDS: [&str; 10] = ["custom-field", "field-folder", "tag", "link-label", "smart-list", "note", "file", "file-folder", "link", "conversation-link"];

fn is_object_kind(kind: &str) -> bool {
    OBJECT_KINDS.contains(&kind)
}

fn snapshot_without(kind: &str, value: &Value, hidden: &BTreeSet<String>, hidden_ids: &BTreeSet<String>) -> Value {
    if hidden.is_empty() || !value.is_object() {
        return value.clone();
    }
    if is_record_kind(kind) || is_state_snapshot(value) {
        return logged_seen(Some(kind), value, &with_other_forms_set(hidden.iter()), hidden_ids);
    }
    let Some(fields) = value.get("fields").and_then(Value::as_object) else { return value.clone() };
    let gone: BTreeSet<String> = with_other_forms(hidden.iter()).into_iter().filter(|key| !SNAPSHOT_KEPT.contains(&key.as_str())).collect();
    let mut out: Map<String, Value> = value.as_object().map_or_else(Map::new, |map| map.iter().filter(|(key, _)| !gone.contains(*key)).map(|(k, v)| (k.clone(), v.clone())).collect());
    let kept: Map<String, Value> = fields.iter().filter(|(id, _)| !hidden_ids.contains(*id) && !hidden.contains(*id)).map(|(k, v)| (k.clone(), v.clone())).collect();
    out.insert("fields".into(), Value::Object(kept));
    Value::Object(out)
}

fn filtered_kind<'a>(kind: &str, value: &'a Value) -> Option<&'a str> {
    match kind {
        _ if value.get("filter").is_none_or(Value::is_null) => None,
        "smart-list" => Some(value.get("kind").and_then(Value::as_str).unwrap_or("")),
        "opportunity-smart-tag" => Some("opportunity"),
        _ => None,
    }
}

fn records_of(value: &Value) -> Vec<String> {
    let Some(v) = value.as_object() else { return Vec::new() };
    let mut out = Vec::new();
    for key in ["recordId", "fromId", "toId"] {
        if let Some(Value::String(id)) = v.get(key) {
            out.push(id.clone());
        }
    }
    if let Some(Value::Array(ids)) = v.get("recordIds") {
        out.extend(ids.iter().filter_map(Value::as_str).map(str::to_owned));
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
struct Writing {
    writers: Option<Vec<String>>,
    own: bool,
    by_me: bool,
}

const UNKNOWN: Writing = Writing { writers: None, own: false, by_me: false };

#[derive(Clone, Debug)]
struct Logged {
    kind: String,
    id: String,
    writing: Writing,
}

#[derive(Clone, Debug)]
struct WrittenEntry {
    id: String,
    action: String,
    reason: Option<String>,
    principal_kind: String,
    principal_id: String,
    on_behalf_of: Option<String>,
}

#[derive(Default)]
struct SightCache {
    callable: HashMap<String, bool>,
    rights: HashMap<String, bool>,
}

const WHOLE_LOG: (&str, RoleAction) = ("settings", RoleAction::ManageSettings);

const WHOLE_LOG_ONLY: [&str; 1] = ["approvals."];

const GATE_PAGE: usize = 100;
const REASONS_SAID: usize = 3;
const GATE_PAGES: usize = 10;

fn ran_by(action: &str, reason: Option<&str>) -> Vec<String> {
    std::iter::once(action.to_owned()).chain(called_in(reason)).filter(|name| !is_undo_tool(name)).collect()
}

const PASS_ON: [&str; 2] = ["tools.call", "scripts.tools.call"];

fn changed_back(records: &Records, action: &str, reason: Option<&str>) -> Option<&'static str> {
    let ran = ran_by(action, reason).into_iter().find(|name| !PASS_ON.contains(&name.as_str()))?;
    records.tool(&ran)?.changed_back()
}

async fn set_back_by_hand(records: &Records, db: &Db, page: &[EntryRow]) -> Result<HashSet<String>, Error> {
    let undoing: Vec<String> = page.iter().filter(|e| e.undo_of.is_some()).map(|e| e.id.clone()).collect();
    let chains = if undoing.is_empty() { HashMap::new() } else { chains_of(db, &undoing).await? };
    let by_hand = |e: &&EntryRow| {
        let first = chains.get(&e.id).and_then(|chain| chain.first());
        let (action, reason) = first.map_or((&e.action, &e.reason), |first| (&first.action, &first.reason));
        changed_back(records, action, reason.as_deref()).is_some()
    };
    Ok(page.iter().filter(by_hand).map(|e| e.id.clone()).collect())
}

fn contacts_of(value: &Value) -> Vec<String> {
    let Some(v) = value.as_object() else { return Vec::new() };
    let nested = v.get("data").and_then(Value::as_object).and_then(|d| d.get("contactId"));
    [v.get("contactId"), v.get("contact_id"), nested].into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
}

fn line_records(kind: &str, id: &str, before: &Value, after: &Value) -> Vec<String> {
    let state = is_state_snapshot(before) || is_state_snapshot(after);
    if state || !is_object_kind(kind) {
        let named = if state || is_record_kind(kind) { Vec::new() } else { contacts_of(after).into_iter().chain(contacts_of(before)).collect() };
        return std::iter::once(id.to_owned()).chain(records_of(after)).chain(records_of(before)).chain(named).collect();
    }
    records_of(after).into_iter().chain(records_of(before)).collect()
}

fn judged_by_writers(kind: &str) -> bool {
    let hooks = hooks_of(kind);
    hooks.as_ref().is_none_or(|h| h.read_by.is_none() && h.sees_objects.is_none() && h.sees_logged.is_none()) && !is_record_kind(kind) && !is_object_kind(kind)
}

fn list_input_schema() -> z::Schema {
    z::object([
        ("recordId", z::guid().optional()),
        ("principal", json_param(PRINCIPAL_REF.clone()).optional()),
        ("action", z::string().optional()),
        ("module", z::string().optional()),
        ("from", z::bounded_offset_instant().optional()),
        ("to", z::bounded_offset_instant().optional()),
        ("wholeAccount", z::boolean().optional()),
        ("cursor", z::string().optional()),
        ("limit", z::whole_number().optional()),
    ])
}

const IN_SCOPE: &str = "(sub_account_id = ANY ((SELECT tenancy.sub_account_ids())::uuid[]) OR (sub_account_id IS NULL AND (SELECT tenancy.sub_account_id()) IS NULL))";
const IN_SCOPE_E: &str = "(e.sub_account_id = ANY ((SELECT tenancy.sub_account_ids())::uuid[]) OR (e.sub_account_id IS NULL AND (SELECT tenancy.sub_account_id()) IS NULL))";

#[derive(Clone, Debug)]
struct ListLine {
    entry_id: String,
    sub_account_id: Option<String>,
    record_kind: String,
    record_id: String,
    before: Value,
    after: Value,
}

impl ListLine {
    fn from_row(row: &Row) -> Self {
        Self {
            entry_id: row.string("entry_id"),
            sub_account_id: row.str("sub_account_id"),
            record_kind: row.string("record_kind"),
            record_id: row.string("record_id"),
            before: row.value("before"),
            after: row.value("after"),
        }
    }

    fn records(&self) -> Vec<String> {
        line_records(&self.record_kind, &self.record_id, &self.before, &self.after)
    }
}

#[derive(Clone, Debug)]
struct EntryRow {
    id: String,
    at: String,
    action: String,
    action_class: String,
    principal_kind: String,
    principal_id: String,
    on_behalf_of: Option<String>,
    undo_of: Option<String>,
    reason: Option<String>,
    sub_account_id: Option<String>,
}

impl EntryRow {
    fn from_row(row: &Row) -> Self {
        Self {
            id: row.string("id"),
            at: row.string("at"),
            action: row.string("action"),
            action_class: row.string("action_class"),
            principal_kind: row.string("principal_kind"),
            principal_id: row.string("principal_id"),
            on_behalf_of: row.str("on_behalf_of"),
            undo_of: row.str("undo_of"),
            reason: row.str("reason"),
            sub_account_id: row.str("sub_account_id"),
        }
    }

    fn written(&self) -> WrittenEntry {
        WrittenEntry {
            id: self.id.clone(),
            action: self.action.clone(),
            reason: self.reason.clone(),
            principal_kind: self.principal_kind.clone(),
            principal_id: self.principal_id.clone(),
            on_behalf_of: self.on_behalf_of.clone(),
        }
    }
}

fn own_entry(ctx: &Ctx, entry: &WrittenEntry) -> bool {
    let principal = &ctx.tenant.principal;
    entry.principal_kind == principal.kind.as_str() && entry.principal_id == principal.id && entry.on_behalf_of == principal.on_behalf_of
}

fn made_by_me(ctx: &Ctx, entry: &WrittenEntry) -> bool {
    let by_user = (entry.principal_kind == PrincipalKind::User.as_str()).then(|| entry.principal_id.clone());
    own_entry(ctx, entry) || acting_user(&ctx.tenant).is_some_and(|me| entry.on_behalf_of.clone().or(by_user) == Some(me))
}

async fn permits(records: &Records, ctx: &Ctx, db: &Db, tool: &Tool) -> Result<bool, Error> {
    let checked = CheckedTool { name: tool.name.to_owned(), permission: Some(Right::from(tool.permission)), action_class: Some(tool.action_class), any_role: tool.any_role, ..CheckedTool::default() };
    let mut request = PermissionRequest::new(ctx.tenant.clone(), ctx.surface, checked);
    request.db = Some(db.clone());
    Ok(matches!(records.permissions().check(&request).await?, PermissionDecision::Allow { .. }))
}

async fn hidden_record_lines(ctx: &Ctx, place: &Place, lines: &[(String, String)]) -> Result<HashSet<String>, Error> {
    let mut out = HashSet::new();
    for (kind, id) in lines {
        if is_record_kind(kind) && kind_hidden(ctx, place, kind).await? {
            out.insert(id.clone());
        }
    }
    Ok(out)
}

static BUILT_INS: LazyLock<Mutex<HashMap<String, Option<String>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn built_in_module(records: &Records, name: &str) -> Option<String> {
    if let Some(known) = BUILT_INS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(name) {
        return known.clone();
    }
    let at = name.rfind('.').filter(|at| *at > 0);
    let namespace = at.map(|at| &name[..=at]);
    let mut modules: Vec<String> = Vec::new();
    if let Some(namespace) = namespace.filter(|n| !WHOLE_LOG_ONLY.contains(n)) {
        for tool in records.tools() {
            if tool.name.starts_with(namespace) && !modules.iter().any(|m| m == tool.permission.module) {
                modules.push(tool.permission.module.to_owned());
            }
        }
    }
    let module = if modules.len() == 1 { modules.pop() } else { None };
    BUILT_INS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(name.to_owned(), module.clone());
    module
}

async fn views_writers(records: &Records, ctx: &Ctx, place: Option<&Place>, writers: Option<&[String]>, rights: &mut HashMap<String, bool>, whole: bool) -> Result<bool, Error> {
    let Some(writers) = writers.filter(|w| !w.is_empty()) else { return Ok(false) };
    for name in writers {
        let of = if whole {
            None
        } else {
            match records.tool(name) {
                Some(tool) => Some(tool.permission.module.to_owned()),
                None => built_in_module(records, name),
            }
        };
        let (module, action) = match &of {
            None => (WHOLE_LOG.0.to_owned(), WHOLE_LOG.1),
            Some(module) => (module.clone(), RoleAction::View),
        };
        let key = format!("{module}:{}", action.as_str());
        let may = match rights.get(&key) {
            Some(may) => *may,
            None => {
                let may = match place {
                    None => ctx.services.may_do(&module, action).await?,
                    Some(place) => may_do(ctx, place, &module, action).await?,
                };
                rights.insert(key, may);
                may
            }
        };
        if !may {
            return Ok(false);
        }
    }
    Ok(true)
}

async fn unreadable(records: &Records, ctx: &Ctx, db: &Db, place: Option<&Place>, objects: &[Logged], cache: &mut SightCache) -> Result<HashSet<usize>, Error> {
    let pairs: Vec<(String, String)> = objects.iter().map(|o| (o.kind.clone(), o.id.clone())).collect();
    let unseen = unseen_objects(ctx, place, &pairs).await?;
    let mut out: HashSet<usize> = objects.iter().enumerate().filter(|(_, o)| unseen.contains(&o.id)).map(|(i, _)| i).collect();
    if place.is_none() {
        let others: Vec<(String, String)> = objects.iter().filter(|o| !o.writing.by_me).map(|o| (o.kind.clone(), o.id.clone())).collect();
        let beyond = out_of_reach(ctx, &others).await?;
        out.extend(objects.iter().enumerate().filter(|(_, o)| !o.writing.by_me && beyond.contains(&o.id)).map(|(i, _)| i));
    }
    let hidden = match place {
        None => HashSet::new(),
        Some(place) => hidden_record_lines(ctx, place, &pairs).await?,
    };
    for (i, object) in objects.iter().enumerate() {
        if out.contains(&i) {
            continue;
        }
        if hidden.contains(&object.id) {
            out.insert(i);
            continue;
        }
        if let (true, Some(place)) = (object.kind == "note", place) {
            if !cache.rights.contains_key("notes:view") {
                let may = may_do(ctx, place, "notes", RoleAction::View).await?;
                cache.rights.insert("notes:view".into(), may);
            }
            if cache.rights.get("notes:view") != Some(&true) {
                out.insert(i);
                continue;
            }
        }
        let hooks = hooks_of(&object.kind);
        if let Some(name) = hooks.as_ref().and_then(|h| h.read_by.clone()) {
            if !cache.callable.contains_key(&name) {
                let callable = match records.tool(&name) {
                    None => false,
                    Some(tool) => {
                        let wrong_scope = tool.scope == if ctx.tenant.sub_account_id.is_none() { ToolScope::SubAccount } else { ToolScope::Account };
                        !wrong_scope && tool.principals.contains(&ctx.tenant.principal.kind) && permits(records, ctx, db, &tool).await?
                    }
                };
                cache.callable.insert(name.clone(), callable);
            }
            if cache.callable.get(&name) != Some(&true) {
                out.insert(i);
            }
            continue;
        }
        if !judged_by_writers(&object.kind) || object.writing.own {
            continue;
        }
        let private = hooks.as_ref().is_some_and(|h| h.private);
        if !views_writers(records, ctx, place, object.writing.writers.as_deref(), &mut cache.rights, private).await? {
            out.insert(i);
        }
    }
    Ok(out)
}

async fn unreadable_lines(records: &Records, ctx: &Ctx, db: &Db, place: Option<&Place>, lines: &[(usize, &ListLine)], writing: &HashMap<String, Writing>) -> Result<HashSet<usize>, Error> {
    let objects: Vec<Logged> = lines
        .iter()
        .map(|(_, l)| Logged { kind: l.record_kind.clone(), id: l.record_id.clone(), writing: writing.get(&l.entry_id).cloned().unwrap_or(UNKNOWN) })
        .collect();
    let hidden = unreadable(records, ctx, db, place, &objects, &mut SightCache::default()).await?;
    Ok(lines.iter().enumerate().filter(|(i, _)| hidden.contains(i)).map(|(_, (at, _))| *at).collect())
}

async fn chains_of(db: &Db, ids: &[String]) -> Result<HashMap<String, Vec<Change>>, Error> {
    let found = rows(
        db,
        "WITH RECURSIVE chain (start, id, action, reason, undo_of, depth) AS (
         SELECT id, id, action, reason, undo_of, 0 FROM activity_log WHERE account_id = tenancy.account_id() AND id = ANY ($1::uuid[])
         UNION ALL
         SELECT c.start, e.id, e.action, e.reason, e.undo_of, c.depth + 1 FROM chain c JOIN activity_log e ON e.account_id = tenancy.account_id() AND e.id = c.undo_of
          WHERE c.depth < 1000)
       SELECT start::text AS start, id, action, reason, undo_of FROM chain ORDER BY start, depth DESC",
        &[Param::array(ids)],
    )
    .await?;
    let mut out: HashMap<String, Vec<Change>> = HashMap::new();
    for row in &found {
        out.entry(row.string("start")).or_default().push(Change { id: row.string("id"), action: row.string("action"), reason: row.str("reason"), undo_of: row.str("undo_of") });
    }
    Ok(out)
}

fn ran_in(chain: &[Change]) -> Option<Vec<String>> {
    let first = chain.first().filter(|first| first.undo_of.is_none() && !is_undo_tool(&first.action))?;
    if called_in(first.reason.as_deref()).iter().any(|name| is_undo_tool(name)) {
        return None;
    }
    let all: IndexSet<String> = chain.iter().flat_map(|change| ran_by(&change.action, change.reason.as_deref())).collect();
    Some(all.into_iter().collect())
}

async fn writers_by_entry(db: &Db, entries: &[&WrittenEntry]) -> Result<HashMap<String, Option<Vec<String>>>, Error> {
    if entries.is_empty() {
        return Ok(HashMap::new());
    }
    let ids: Vec<String> = entries.iter().map(|e| e.id.clone()).collect::<IndexSet<_>>().into_iter().collect();
    Ok(chains_of(db, &ids).await?.into_iter().map(|(id, chain)| (id, ran_in(&chain))).collect())
}

async fn writing_of(ctx: &Ctx, db: &Db, entries: &[WrittenEntry], lines: &[(String, String)]) -> Result<HashMap<String, Writing>, Error> {
    let judged: HashSet<&String> = lines.iter().filter(|(_, kind)| judged_by_writers(kind)).map(|(entry, _)| entry).collect();
    let own: HashSet<&String> = entries.iter().filter(|e| own_entry(ctx, e)).map(|e| &e.id).collect();
    let asked: Vec<&WrittenEntry> = entries.iter().filter(|e| judged.contains(&e.id) && !own.contains(&e.id)).collect();
    let writers = writers_by_entry(db, &asked).await?;
    Ok(entries.iter().map(|e| (e.id.clone(), Writing { writers: writers.get(&e.id).cloned().flatten(), own: own.contains(&e.id), by_me: made_by_me(ctx, e) })).collect())
}

struct View {
    unseen: HashSet<String>,
    hidden_lines: HashSet<usize>,
    list_seen: HashMap<String, bool>,
    hidden_key_set: BTreeSet<String>,
    hidden_ids: BTreeSet<String>,
    names: IndexMap<String, String>,
    shown_as: HashMap<usize, (Value, Value)>,
    filtered: HashMap<String, Option<FilterEnv>>,
}

fn in_hidden_field(value: &Value, hidden_ids: &BTreeSet<String>) -> bool {
    matches!(value.get("fieldId"), Some(Value::String(id)) if hidden_ids.contains(id))
}

impl View {
    fn strip(&self, kind: &str, value: &Value) -> Value {
        let mut out = snapshot_without(kind, value, &self.hidden_key_set, &self.hidden_ids);
        if let Some(of) = filtered_kind(kind, value) {
            out["filter"] = filter_read(self.filtered.get(of).and_then(Option::as_ref), &value["filter"]);
        }
        out
    }

    fn shows(&self, at: usize, l: &ListLine) -> bool {
        if l.records().iter().any(|id| self.unseen.contains(id)) {
            return false;
        }
        if self.hidden_lines.contains(&at) {
            return false;
        }
        if l.record_kind == "smart-list" && self.list_seen.get(&l.record_id) == Some(&false) {
            return false;
        }
        if l.record_kind == "custom-field" && self.hidden_ids.contains(&l.record_id) {
            return false;
        }
        if in_hidden_field(&l.before, &self.hidden_ids) || in_hidden_field(&l.after, &self.hidden_ids) {
            return false;
        }
        if l.record_kind == "bulk-job" && !self.hidden_key_set.is_empty() {
            let field = |v: &Value| v.get("action").and_then(|a| a.get("field")).cloned().unwrap_or(Value::Null);
            if [field(&l.before), field(&l.after)].iter().any(|f| matches!(f, Value::String(f) if self.hidden_key_set.contains(f))) {
                return false;
            }
        }
        true
    }

    fn line_out(&self, at: usize, l: &ListLine) -> (Value, Value) {
        self.shown_as.get(&at).cloned().unwrap_or_else(|| (self.strip(&l.record_kind, &l.before), self.strip(&l.record_kind, &l.after)))
    }
}

async fn view_in(records: &Records, ctx: &Ctx, db: &Db, place: &Place, lines: &[(usize, &ListLine)], writing: &HashMap<String, Writing>) -> Result<View, Error> {
    let defs = load_fields(db, place, None, LoadFields { deleted: true, lock: false }).await?;
    let hidden_key_set = hidden_keys(&defs, &ctx.visibility);
    let hidden_ids: BTreeSet<String> = defs.iter().filter(|d| hidden_key_set.contains(&d.key)).map(|d| d.id.clone()).collect();
    let asked: Vec<String> = lines.iter().flat_map(|(_, l)| l.records()).collect::<IndexSet<_>>().into_iter().collect();
    let about = find_records(db, place, &asked, false).await?;
    let found: Vec<RecordInfo> = about.values().cloned().collect();
    let seen = seen_ids(ctx, place, &found).await?;
    let unseen: HashSet<String> = found.iter().filter(|r| !seen.contains(&r.id)).map(|r| r.id.clone()).collect();
    let hidden_lines = unreadable_lines(records, ctx, db, Some(place), lines, writing).await?;
    let me = acting_user(&ctx.tenant);
    let admin = if lines.iter().any(|(_, l)| l.record_kind == "smart-list") { is_admin(ctx, place, None).await? } else { true };
    let mut list_seen: HashMap<String, bool> = HashMap::new();
    for (_, l) in lines {
        if l.record_kind != "smart-list" || admin || list_seen.contains_key(&l.record_id) {
            continue;
        }
        let current = load_smart_list(db, place, &l.record_id, false).await?;
        let viewer = me.clone().map_or(ListViewer::Nobody, ListViewer::User);
        let sees = current.is_some_and(|list| me.as_deref() == Some(list.owner_id.as_str()) || sees_list(&list, &viewer));
        list_seen.insert(l.record_id.clone(), sees);
    }
    let named: Vec<String> = found.iter().filter(|r| seen.contains(&r.id)).map(|r| r.id.clone()).collect();
    let names = names_shown(ctx, place, &named).await?;
    let theirs = hidden_keys(&defs, &contact_sight(ctx, place).await?);
    let mut kinds: BTreeSet<String> = BTreeSet::new();
    for (_, l) in lines {
        kinds.extend([&l.before, &l.after].into_iter().filter_map(|value| filtered_kind(&l.record_kind, value)).map(str::to_owned));
    }
    let mut filtered: HashMap<String, Option<FilterEnv>> = HashMap::new();
    for of in kinds {
        let env = if of.is_empty() { None } else { fields_read(ctx, place, &of).await? };
        filtered.insert(of, env);
    }
    let mut view = View { unseen, hidden_lines, list_seen, hidden_key_set, hidden_ids, names, shown_as: HashMap::new(), filtered };
    for (at, l) in lines {
        let Some(as_) = hooks_of(&l.record_kind).and_then(|h| h.logged_as.clone()) else { continue };
        if !view.shows(*at, l) {
            continue;
        }
        let before = as_(ctx.clone(), place.clone(), view.strip(&l.record_kind, &l.before), theirs.clone()).await?;
        let after = as_(ctx.clone(), place.clone(), view.strip(&l.record_kind, &l.after), theirs.clone()).await?;
        view.shown_as.insert(*at, (before, after));
    }
    Ok(view)
}

fn page_out(by_hand: &HashSet<String>, page: &[EntryRow], lines: &[ListLine], view: &dyn Fn(usize, &ListLine) -> (bool, Value, Value, Option<String>), with_place: bool) -> Vec<Value> {
    let mut out = Vec::new();
    for e in page {
        let mut had = 0;
        let mut shown: Vec<Value> = Vec::new();
        for (at, l) in lines.iter().enumerate() {
            if l.entry_id != e.id || l.record_kind == WORK_REFERENCE {
                continue;
            }
            had += 1;
            let (shows, before, after, name) = view(at, l);
            if !shows {
                continue;
            }
            let joined = l.before.get("attached").is_some() && l.after.get("attached").is_some();
            if !same_value(&before, &after) || before.is_null() || joined {
                let mut line = json!({ "recordKind": l.record_kind, "recordId": l.record_id, "before": hide_secrets_in(&before), "after": hide_secrets_in(&after) });
                if let (Some(line), Some(name)) = (line.as_object_mut(), name) {
                    line.insert("recordName".into(), json!(name));
                }
                shown.push(line);
            }
        }
        if had != 0 && shown.is_empty() {
            continue;
        }
        let mut entry = Map::new();
        entry.insert("id".into(), Value::String(e.id.clone()));
        entry.insert("at".into(), Value::String(e.at.clone()));
        entry.insert("action".into(), Value::String(e.action.clone()));
        let class = if by_hand.contains(&e.id) { "compensatable" } else { &e.action_class };
        entry.insert("actionClass".into(), json!(class));
        entry.insert("principal".into(), json!({ "kind": e.principal_kind, "id": e.principal_id }));
        entry.insert("onBehalfOf".into(), json!(e.on_behalf_of));
        entry.insert("undoOf".into(), json!(e.undo_of));
        if with_place {
            entry.insert("subAccountId".into(), json!(e.sub_account_id));
        }
        entry.insert("lines".into(), Value::Array(shown));
        out.push(Value::Object(entry));
    }
    out
}

fn input_str<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str)
}

fn entry_filters(records: &Records, input: &Value, next: usize) -> Result<(String, Vec<Param>), Error> {
    if let (Some(from), Some(to)) = (input_str(input, "from"), input_str(input, "to")) {
        if let (Some(t), Some(f)) = (date_parse(to), date_parse(from)) {
            if t < f {
                return Err(invalid("to", format!("The end date {} is before the start date {}.", js::slice(to, 0, Some(10)), js::slice(from, 0, Some(10)))).into());
            }
        }
    }
    let mut params: Vec<Param> = Vec::new();
    let mut p = |value: Param| {
        params.push(value);
        format!("${}", next + params.len() - 1)
    };
    let mut parts: Vec<String> = Vec::new();
    if let Some(principal) = input.get("principal") {
        let kind = p(Param::from_value(principal.get("kind").unwrap_or(&Value::Null)));
        let id = p(Param::from_value(principal.get("id").unwrap_or(&Value::Null)));
        parts.push(format!("e.principal_kind = {kind} AND e.principal_id = {id}"));
    }
    if let Some(action) = input_str(input, "action") {
        parts.push(format!("e.action = {}", p(text(action))));
    }
    if let Some(module) = input_str(input, "module") {
        let actions: Vec<String> = records.tools().iter().filter(|tool| tool.permission.module == module).map(|tool| tool.name.to_string()).collect();
        parts.push(format!("(split_part(e.action, '.', 1) = {} OR e.action = ANY ({}::text[]))", p(text(module)), p(Param::array(&actions))));
    }
    if let Some(from) = input_str(input, "from") {
        parts.push(format!("e.at >= {}::timestamptz", p(text(from))));
    }
    if let Some(to) = input_str(input, "to") {
        parts.push(format!("e.at <= {}::timestamptz", p(text(to))));
    }
    Ok((parts.iter().map(|part| format!(" AND {part}")).collect(), params))
}

async fn require_whole_log(ctx: &Ctx, place: Option<&Place>) -> Result<(), Error> {
    let allowed = match place {
        None => ctx.services.may_do(WHOLE_LOG.0, WHOLE_LOG.1).await?,
        Some(place) => may_do(ctx, place, WHOLE_LOG.0, WHOLE_LOG.1).await?,
    };
    if !allowed {
        return Err(forbidden("Reading the whole Activity log needs manage-settings in Settings; a Record's own history needs only view of it.", None).into());
    }
    Ok(())
}

async fn reads_logged(records: &Records, ctx: &Ctx, db: &Db, place: &Place, id: &str) -> Result<bool, Error> {
    let mut cache = SightCache::default();
    let mut after: Option<(String, String)> = None;
    let contacts_hidden = kind_hidden(ctx, place, "contact").await?;
    for _ in 0..GATE_PAGES {
        let found = rows(
            db,
            &format!(
                "SELECT DISTINCT e.id, l.record_kind, e.action, e.reason, e.principal_kind, e.principal_id, e.on_behalf_of
           FROM activity_log_lines l JOIN activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
          WHERE l.account_id = $1 AND (l.sub_account_id = $2 OR l.sub_account_id IS NULL) AND l.record_id = $3
            AND ($4::uuid IS NULL OR (e.id, l.record_kind) < ($4::uuid, $5::text))
          ORDER BY e.id DESC, l.record_kind DESC LIMIT {GATE_PAGE}"
            ),
            &[
                text(&place.account_id),
                text(&place.sub_account_id),
                text(id),
                after.as_ref().map_or(Param::Null, |(id, _)| text(id)),
                after.as_ref().map_or(Param::Null, |(_, kind)| text(kind)),
            ],
        )
        .await?;
        let logged: Vec<(WrittenEntry, String)> = found
            .iter()
            .map(|r| {
                (
                    WrittenEntry {
                        id: r.string("id"),
                        action: r.string("action"),
                        reason: r.str("reason"),
                        principal_kind: r.string("principal_kind"),
                        principal_id: r.string("principal_id"),
                        on_behalf_of: r.str("on_behalf_of"),
                    },
                    r.string("record_kind"),
                )
            })
            .collect();
        let entries: Vec<WrittenEntry> = logged.iter().map(|(e, _)| e.clone()).collect();
        let kinds: Vec<(String, String)> = logged.iter().map(|(e, kind)| (e.id.clone(), kind.clone())).collect();
        let writing = writing_of(ctx, db, &entries, &kinds).await?;
        let objects: Vec<Logged> = logged.iter().filter(|(_, kind)| !(contacts_hidden && object_table(kind).is_some_and(|(_, settings)| settings))).map(|(e, kind)| Logged { kind: kind.clone(), id: id.to_owned(), writing: writing.get(&e.id).cloned().unwrap_or(UNKNOWN) }).collect();
        if unreadable(records, ctx, db, Some(place), &objects, &mut cache).await?.len() < objects.len() {
            return Ok(true);
        }
        let Some((last, kind)) = logged.last() else { return Ok(false) };
        if logged.len() < GATE_PAGE {
            return Ok(false);
        }
        after = Some((last.id.clone(), kind.clone()));
    }
    Ok(false)
}

fn bounds(input: &Value) -> (f64, f64) {
    let limit = input.get("limit").and_then(Value::as_f64).unwrap_or(50.0).max(1.0).min(200.0);
    let offset = input.get("cursor").and_then(Value::as_str).map_or(0.0, js::number);
    (limit, if offset.is_nan() || offset == 0.0 { 0.0 } else { offset })
}

fn number(value: f64) -> Param {
    text(js::number_string(value))
}

fn cursor_of(found: usize, limit: f64, offset: f64) -> Value {
    if found as f64 > limit { Value::String(js::number_string(offset + limit)) } else { Value::Null }
}

async fn list_at_account(records: &Records, ctx: &Ctx, db: &Db, input: &Value) -> Result<Value, Error> {
    let where_ = if input.get("wholeAccount") == Some(&Value::Bool(true)) { IN_SCOPE_E } else { "e.sub_account_id IS NULL" };
    let record_id = input_str(input, "recordId").map(str::to_owned);
    if record_id.is_none() {
        require_whole_log(ctx, None).await?;
    }
    let (filters, filter_params) = entry_filters(records, input, 4)?;
    if let Some(record_id) = &record_id {
        let logged = one(
            db,
            &format!(
                "SELECT 1 FROM activity_log e JOIN activity_log_lines l ON l.account_id = e.account_id AND l.entry_id = e.id
         WHERE e.account_id = tenancy.account_id() AND {where_} AND l.record_id = $1 LIMIT 1"
            ),
            &[text(record_id)],
        )
        .await?;
        if logged.is_none() {
            return Err(not_found().into());
        }
    }
    let (limit, offset) = bounds(input);
    let mut params = vec![record_id.as_ref().map_or(Param::Null, text), number(limit + 1.0), number(offset)];
    params.extend(filter_params);
    let found: Vec<EntryRow> = rows(
        db,
        &format!(
            "SELECT e.id, e.at, e.action, e.action_class, e.principal_kind, e.principal_id, e.on_behalf_of, e.undo_of, e.reason, e.sub_account_id FROM activity_log e
       WHERE e.account_id = tenancy.account_id() AND {where_}
         AND {of_record}{filters}
       ORDER BY e.at DESC, e.id DESC LIMIT $2 OFFSET $3",
            of_record = if record_id.is_some() { "e.id = ANY (ARRAY(SELECT l.entry_id FROM activity_log_lines l WHERE l.account_id = tenancy.account_id() AND l.record_id = $1))" } else { "$1::uuid IS NULL" },
        ),
        &params,
    )
    .await?
    .iter()
    .map(EntryRow::from_row)
    .collect();
    let page: Vec<EntryRow> = found.iter().take(limit as usize).cloned().collect();
    let page_ids: Vec<String> = page.iter().map(|e| e.id.clone()).collect();
    let lines: Vec<ListLine> = rows(
        db,
        &format!(
            "SELECT entry_id, sub_account_id, record_kind, record_id, before, after FROM activity_log_lines
       WHERE account_id = tenancy.account_id() AND entry_id = ANY ($1::uuid[]) AND {IN_SCOPE}
         AND ($2::uuid IS NULL OR record_id = $2) ORDER BY entry_id, line"
        ),
        &[Param::array(&page_ids), record_id.as_ref().map_or(Param::Null, text)],
    )
    .await?
    .iter()
    .map(ListLine::from_row)
    .collect();
    let entries: Vec<WrittenEntry> = page.iter().map(EntryRow::written).collect();
    let kinds: Vec<(String, String)> = lines.iter().map(|l| (l.entry_id.clone(), l.record_kind.clone())).collect();
    let writing = writing_of(ctx, db, &entries, &kinds).await?;
    let mut views: HashMap<String, View> = HashMap::new();
    let subs: IndexSet<_> = lines.iter().filter_map(|l| l.sub_account_id.clone()).collect();
    for sub in subs {
        let place = Place { sub_account_id: sub.clone(), account_id: ctx.tenant.account_id.clone() };
        let mut there = ctx.clone();
        there.visibility = ctx.services.visibility_in(&sub).await?;
        let group: Vec<(usize, &ListLine)> = lines.iter().enumerate().filter(|(_, l)| l.sub_account_id.as_deref() == Some(sub.as_str())).collect();
        let view = view_in(records, &there, db, &place, &group, &writing).await?;
        views.insert(sub, view);
    }
    let own_lines: Vec<(usize, &ListLine)> = lines.iter().enumerate().filter(|(_, l)| l.sub_account_id.is_none()).collect();
    let unread_own = unreadable_lines(records, ctx, db, None, &own_lines, &writing).await?;
    let mut own_as: HashMap<usize, (Value, Value)> = HashMap::new();
    for (at, l) in &own_lines {
        let Some(as_) = hooks_of(&l.record_kind).and_then(|h| h.account_logged_as.clone()) else { continue };
        if unread_own.contains(at) {
            continue;
        }
        let before = as_(ctx.clone(), l.before.clone()).await?;
        let after = as_(ctx.clone(), l.after.clone()).await?;
        own_as.insert(*at, (before, after));
    }
    let view = |at: usize, l: &ListLine| -> (bool, Value, Value, Option<String>) {
        match l.sub_account_id.as_ref().and_then(|sub| views.get(sub)) {
            Some(v) => {
                let (before, after) = v.line_out(at, l);
                (v.shows(at, l), before, after, v.names.get(&l.record_id).cloned())
            }
            None => {
                let (before, after) = own_as.get(&at).cloned().unwrap_or_else(|| (l.before.clone(), l.after.clone()));
                (!unread_own.contains(&at), before, after, None)
            }
        }
    };
    let shown = page_out(&set_back_by_hand(records, db, &page).await?, &page, &lines, &view, true);
    if record_id.is_some() && shown.is_empty() && offset == 0.0 && found.len() as f64 <= limit {
        let hidden: Vec<(String, String)> = own_lines.iter().map(|(_, l)| (l.record_kind.clone(), l.record_id.clone())).collect();
        if !out_of_reach(ctx, &hidden).await?.is_empty() {
            return Err(not_found().into());
        }
    }
    Ok(json!({ "entries": shown, "cursor": cursor_of(found.len(), limit, offset) }))
}

async fn with_what_it_holds(ctx: &Ctx, db: &Db, place: &Place, record: &RecordInfo) -> Result<Vec<String>, Error> {
    let own = rows(
        db,
        "SELECT note_id AS id FROM record_note_records WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3
         UNION ALL SELECT id FROM record_files WHERE sub_account_id = $1 AND account_id = $2 AND record_id = $3",
        &[text(&place.sub_account_id), text(&place.account_id), text(&record.id)],
    )
    .await?;
    let subject = TimelineSubject { record: record.clone(), types: vec!["payment".into(), "document".into()], conversations: Vec::new() };
    let told = timeline_of(ctx, place, &subject).await?;
    Ok(std::iter::once(record.id.clone()).chain(own.iter().map(|r| r.string("id"))).chain(told.into_iter().filter_map(|e| e.ref_id)).collect())
}

async fn list(records: Arc<Records>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    if ctx.tenant.sub_account_id.is_none() {
        return list_at_account(&records, &ctx, db, &input).await;
    }
    let place = place_of(&ctx.tenant)?;
    let record_id = input_str(&input, "recordId").map(str::to_owned);
    if record_id.is_none() {
        require_whole_log(&ctx, Some(&place)).await?;
    }
    let (filters, filter_params) = entry_filters(&records, &input, 6)?;
    let mut about: Option<Vec<String>> = record_id.clone().map(|id| vec![id]);
    if let Some(record_id) = &record_id {
        let found = find_records(db, &place, std::slice::from_ref(record_id), false).await?;
        match found.get(record_id) {
            Some(record) => {
                if !sees_record(&ctx, &place, record).await? {
                    return Err(not_found().into());
                }
                about = Some(with_what_it_holds(&ctx, db, &place, record).await?);
            }
            None => {
                if !reads_logged(&records, &ctx, db, &place, record_id).await? {
                    return Err(not_found().into());
                }
            }
        }
    }
    let (limit, offset) = bounds(&input);
    let about = about.as_ref().map_or(Param::Null, |ids| Param::array(ids));
    let mut params = vec![text(&place.account_id), text(&place.sub_account_id), about.clone(), number(limit + 1.0), number(offset)];
    params.extend(filter_params);
    let found: Vec<EntryRow> = rows(
        db,
        &format!(
            "SELECT e.id, e.at, e.action, e.action_class, e.principal_kind, e.principal_id, e.on_behalf_of, e.undo_of, e.reason, e.sub_account_id FROM activity_log e
         WHERE e.account_id = $1
           AND (e.sub_account_id = $2
             OR (e.sub_account_id IS NULL AND e.id IN (SELECT w.entry_id FROM activity_log_lines w WHERE w.account_id = $1 AND w.sub_account_id = $2)))
           AND {of_record}{filters}
         ORDER BY e.at DESC, e.id DESC LIMIT $4 OFFSET $5",
            of_record = if record_id.is_some() { "e.id = ANY (ARRAY(SELECT l.entry_id FROM activity_log_lines l WHERE l.account_id = $1 AND l.record_id = ANY ($3::uuid[])))" } else { "$3::uuid[] IS NULL" },
        ),
        &params,
    )
    .await?
    .iter()
    .map(EntryRow::from_row)
    .collect();
    let page: Vec<EntryRow> = found.iter().take(limit as usize).cloned().collect();
    let page_ids: Vec<String> = page.iter().map(|e| e.id.clone()).collect();
    let lines: Vec<ListLine> = rows(
        db,
        "SELECT entry_id, sub_account_id, record_kind, record_id, before, after FROM activity_log_lines WHERE account_id = $1 AND entry_id = ANY ($2::uuid[])
           AND ($3::uuid[] IS NULL OR record_id = ANY ($3::uuid[])) ORDER BY entry_id, line",
        &[text(&place.account_id), Param::array(&page_ids), about],
    )
    .await?
    .iter()
    .map(ListLine::from_row)
    .collect();
    let entries: Vec<WrittenEntry> = page.iter().map(EntryRow::written).collect();
    let kinds: Vec<(String, String)> = lines.iter().map(|l| (l.entry_id.clone(), l.record_kind.clone())).collect();
    let writing = writing_of(&ctx, db, &entries, &kinds).await?;
    let all: Vec<(usize, &ListLine)> = lines.iter().enumerate().collect();
    let seen = view_in(&records, &ctx, db, &place, &all, &writing).await?;
    let view = |at: usize, l: &ListLine| -> (bool, Value, Value, Option<String>) {
        let (before, after) = seen.line_out(at, l);
        (seen.shows(at, l), before, after, seen.names.get(&l.record_id).cloned())
    };
    let by_hand = set_back_by_hand(&records, db, &page).await?;
    Ok(json!({ "entries": page_out(&by_hand, &page, &lines, &view, false), "cursor": cursor_of(found.len(), limit, offset) }))
}

struct Ordered<K, V> {
    items: Vec<(K, V)>,
    at: HashMap<K, usize>,
}

impl<K: Clone + Eq + std::hash::Hash, V> Default for Ordered<K, V> {
    fn default() -> Self {
        Self { items: Vec::new(), at: HashMap::new() }
    }
}

impl<K: Clone + Eq + std::hash::Hash, V> Ordered<K, V> {
    fn new() -> Self {
        Self::default()
    }

    fn get<Q: ?Sized + Eq + std::hash::Hash>(&self, key: &Q) -> Option<&V>
    where
        K: std::borrow::Borrow<Q>,
    {
        self.at.get(key).map(|i| &self.items[*i].1)
    }

    fn contains_key<Q: ?Sized + Eq + std::hash::Hash>(&self, key: &Q) -> bool
    where
        K: std::borrow::Borrow<Q>,
    {
        self.at.contains_key(key)
    }

    fn insert(&mut self, key: K, value: V) {
        match self.at.get(&key) {
            Some(i) => self.items[*i].1 = value,
            None => {
                self.at.insert(key.clone(), self.items.len());
                self.items.push((key, value));
            }
        }
    }

    fn or_insert_with(&mut self, key: K, make: impl FnOnce() -> V) -> &mut V {
        let i = match self.at.get(&key) {
            Some(i) => *i,
            None => {
                self.at.insert(key.clone(), self.items.len());
                self.items.push((key, make()));
                self.items.len() - 1
            }
        };
        &mut self.items[i].1
    }

    fn len(&self) -> usize {
        self.items.len()
    }

    fn values(&self) -> impl Iterator<Item = &V> {
        self.items.iter().map(|(_, v)| v)
    }

    fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        self.items.iter().map(|(k, v)| (k, v))
    }
}

impl<K: Clone + Eq + std::hash::Hash, V> FromIterator<(K, V)> for Ordered<K, V> {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(items: I) -> Self {
        let mut out = Self::new();
        for (k, v) in items {
            out.insert(k, v);
        }
        out
    }
}

impl<K, V> IntoIterator for Ordered<K, V> {
    type Item = (K, V);
    type IntoIter = std::vec::IntoIter<(K, V)>;
    fn into_iter(self) -> Self::IntoIter {
        self.items.into_iter()
    }
}

const LINES_IN_SCOPE: &str = "(sub_account_id = ANY ((SELECT tenancy.sub_account_ids())::uuid[]) OR sub_account_id IS NULL)";

fn object_table(kind: &str) -> Option<(&'static str, bool)> {
    Some(match kind {
        "custom-field" => ("field_definitions", true),
        "field-folder" => ("field_folders", true),
        "tag" => ("tags", true),
        "link-label" => ("link_labels", true),
        "smart-list" => ("smart_lists", false),
        "note" => ("record_notes", false),
        "file" => ("record_files", false),
        "file-folder" => ("record_file_folders", false),
        "link" => ("record_links", false),
        "conversation-link" => ("conversation_links", false),
        _ => return None,
    })
}

async fn restore_object(kind: &str, db: &Db, place: &Place, id: &str, state: Option<&Map<String, Value>>) -> Result<i64, Error> {
    match kind {
        "custom-field" => fields::restore_field(db, place, id, state).await,
        "field-folder" => fields::restore_folder(db, place, id, state).await,
        "tag" => restore_tag(db, place, id, state).await,
        "link-label" => links::restore_label(db, place, id, state).await,
        "smart-list" => smart_lists::restore_smart_list(db, place, id, state).await,
        "note" => notes::restore_note(db, place, id, state).await,
        "file" => files::restore_file(db, place, id, state).await,
        "file-folder" => files::restore_folder_snapshot(db, place, id, state).await,
        "link" => links::restore_link(db, place, id, state).await,
        "conversation-link" => links::restore_conversation_link(db, place, id, state).await,
        _ => Ok(0),
    }
}

fn param_of(state: &Map<String, Value>, key: &str) -> Param {
    match state.get(key) {
        None | Some(Value::Null) => Param::Null,
        Some(Value::String(text)) => Param::from(text.as_str()),
        Some(other) => Param::from_value(other),
    }
}

async fn restore_tag(db: &Db, place: &Place, id: &str, state: Option<&Map<String, Value>>) -> Result<i64, Error> {
    if let Some(state) = state {
        if matches!(state.get("deletedAt"), None | Some(Value::Null)) {
            if let Some(Value::String(name)) = state.get("name") {
                let found = tags_by_name(db, place, std::slice::from_ref(name)).await?;
                if let Some(clash) = found.get(&js::to_lower(name)) {
                    if clash.id != id {
                        return Err(invalid(
                            "entryId",
                            format!("The tag \"{}\" now has that name, so this one cannot come back as \"{name}\". Rename or delete that tag first.", clash.name),
                        )
                        .into());
                    }
                }
            }
        }
    }
    let row = match state {
        None => one(
            db,
            "UPDATE tags SET deleted_at = now(), version = version + 1 WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version",
            &[text(&place.sub_account_id), text(&place.account_id), text(id)],
        )
        .await?,
        Some(state) => one(
            db,
            "UPDATE tags SET name = $4, former_names = array_remove(former_names, lower($4::text)), color = $5, category = $6, deleted_at = $7, version = version + 1
         WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version",
            &[
                text(&place.sub_account_id),
                text(&place.account_id),
                text(id),
                param_of(state, "name"),
                param_of(state, "color"),
                param_of(state, "category"),
                param_of(state, "deletedAt"),
            ],
        )
        .await?,
    };
    Ok(row.map_or(0, |r| row_number(&r.value("version")) as i64))
}

fn row_number(value: &Value) -> f64 {
    match value {
        Value::Number(n) => n.as_f64().unwrap_or(0.0),
        Value::String(s) => js::number(s),
        _ => 0.0,
    }
}

async fn object_version(db: &Db, place: &Place, table: &str, id: &str) -> Result<Option<i64>, Error> {
    if table == "record_files" || table == "record_file_folders" {
        return files::file_version(db, place, table, id).await;
    }
    let row = one(
        db,
        &format!("SELECT version FROM {table} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 FOR UPDATE"),
        &[text(&place.sub_account_id), text(&place.account_id), text(id)],
    )
    .await?;
    Ok(row.map(|r| row_number(&r.value("version")) as i64))
}

#[derive(Clone, Debug)]
struct LineRow {
    line: f64,
    record_kind: String,
    record_id: String,
    sub_account_id: Option<String>,
    before: Value,
    after: Value,
    version_after: String,
}

fn line_row(row: &Row) -> LineRow {
    LineRow {
        line: row_number(&row.value("line")),
        record_kind: row.string("record_kind"),
        record_id: row.string("record_id"),
        sub_account_id: row.str("sub_account_id"),
        before: row.value("before"),
        after: row.value("after"),
        version_after: row.string("version_after"),
    }
}

fn line_key(kind: &str, id: &str) -> String {
    format!("{kind}:{id}")
}

fn key_of(line: &LineRow) -> String {
    line_key(&line.record_kind, &line.record_id)
}

fn version_line(line: &LineRow) -> VersionLine {
    VersionLine {
        sub_account_id: line.sub_account_id.clone(),
        record_kind: line.record_kind.clone(),
        record_id: line.record_id.clone(),
        version_after: js::number(&line.version_after),
        after: Some(line.after.clone()),
    }
}

async fn unchanged(db: &Db, line: &LineRow, version: Option<i64>, history_kinds: Option<Vec<String>>) -> Result<bool, Error> {
    let kinds = history_kinds.unwrap_or_default();
    let kinds: Vec<&str> = kinds.iter().map(String::as_str).collect();
    unchanged_since(db, &version_line(line), version.map(|v| v as f64), &kinds).await
}

fn last_changed_first(latest: &Ordered<String, LineRow>) -> Vec<LineRow> {
    let mut out: Vec<LineRow> = latest.values().cloned().collect();
    out.sort_by(|a, b| b.line.partial_cmp(&a.line).unwrap_or(std::cmp::Ordering::Equal));
    out
}

fn object_of(value: &Value) -> Option<JsonObject> {
    value.as_object().cloned()
}

fn wherever(line: &LineRow) -> CorePlace {
    if line.sub_account_id.is_none() { CorePlace::Account } else { CorePlace::Unset }
}

fn state_line(line: &LineRow) -> bool {
    is_state_snapshot(&line.after) || is_state_snapshot(&line.before)
}

fn strings_in(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).map_or_else(Vec::new, |items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect())
}

fn shared_state_of(state: &Value) -> SharedState {
    SharedState {
        owner_id: state.get("ownerId").and_then(Value::as_str).map(str::to_owned),
        follower_ids: strings_in(state.get("followerIds")),
        tag_ids: strings_in(state.get("tagIds")),
        fields: json_object(state.get("fields").unwrap_or(&Value::Null)),
        deleted_at: state.get("deletedAt").and_then(Value::as_str).map(str::to_owned),
    }
}

#[derive(Clone, Debug)]
struct UndoneEntry {
    written: WrittenEntry,
    action_class: String,
    sub_account_id: Option<String>,
}

fn undone_entry(row: &Row) -> UndoneEntry {
    UndoneEntry {
        written: WrittenEntry {
            id: row.string("id"),
            action: row.string("action"),
            reason: row.str("reason"),
            principal_kind: row.string("principal_kind"),
            principal_id: row.string("principal_id"),
            on_behalf_of: row.str("on_behalf_of"),
        },
        action_class: row.string("action_class"),
        sub_account_id: row.str("sub_account_id"),
    }
}

#[derive(Clone, Debug)]
struct Change {
    id: String,
    action: String,
    reason: Option<String>,
    undo_of: Option<String>,
}

struct Undoing {
    entry: UndoneEntry,
    change: Change,
    tools: Vec<String>,
}

#[derive(Clone, Debug)]
struct Conflict {
    record_id: String,
    reason: String,
}

fn conflict(record_id: &str, reason: impl Into<String>) -> Conflict {
    Conflict { record_id: record_id.to_owned(), reason: reason.into() }
}

fn conflicts_out(conflicts: &[Conflict]) -> Value {
    Value::Array(conflicts.iter().map(|c| json!({ "recordId": c.record_id, "reason": c.reason })).collect())
}

fn why_not(class: &str) -> &'static str {
    match class {
        "irreversible" => "it was a send, an export, an erasure or another change that cannot be taken back",
        "compensatable" => "it can only be corrected, not undone",
        _ => "it is not reversible",
    }
}

const UNDO_SELECT: &str = "SELECT id, action, action_class, sub_account_id, reason, principal_kind, principal_id, on_behalf_of FROM activity_log WHERE account_id = tenancy.account_id() AND id = $1 AND ";

pub const CHECK_UNDONE: &str = "activity-log.check-undone";
const UNDO_TABLES: [&str; 10] = ["activity_log", "record_state", "record_tags", "record_followers", "tags", "field_definitions", "smart_lists", "record_notes", "record_files", "record_links"];

async fn context_in(ctx: &Ctx, place: &Place) -> Result<Ctx, Error> {
    let mut out = ctx.clone();
    out.visibility = ctx.services.visibility_in(&place.sub_account_id).await?;
    Ok(out)
}

fn undo_place(account_id: &str, sub_account_id: Option<&str>) -> Place {
    Place::new(sub_account_id.unwrap_or(""), account_id)
}

enum Step {
    Again(bool),
    Done(Value),
}

struct Asked {
    line: LineRow,
    place: Place,
    at: Option<Ctx>,
}

fn spared_kind_rights(ctx: &Ctx, undoing: &Undoing) -> bool {
    let action = undoing.change.action.as_str();
    own_entry(ctx, &undoing.entry.written) && action != "records.bulk.start" && !is_kind_tool(action)
}

async fn require_kind_edit(ctx: &Ctx, place: &Place, kind: &str) -> Result<(), Error> {
    require_kind_right(ctx, place, kind, RoleAction::Edit, Some(if ctx.via.is_empty() { "contacts" } else { "" }), None).await
}

async fn seen_before(ctx: &Ctx, place: &Place, undoing: &Undoing, lines: &[LineRow], records: &[RecordInfo]) -> Result<HashSet<String>, Error> {
    if !own_entry(ctx, &undoing.entry.written) {
        return Ok(HashSet::new());
    }
    let was: Vec<RecordInfo> = records
        .iter()
        .filter_map(|record| {
            let before = shared_state_of(&lines.iter().find(|l| l.record_id == record.id && is_state_snapshot(&l.before))?.before);
            Some(RecordInfo { owner_id: before.owner_id, follower_ids: before.follower_ids, ..record.clone() })
        })
        .collect();
    Ok(seen_ids(ctx, place, &was).await?.into_iter().collect())
}

async fn require_owner_for(ctx: &Ctx, db: &Db, target: &Arc<dyn RecordUndoTarget>, sub_account_id: Option<&str>) -> Result<(), Error> {
    if !target.owner() {
        return Ok(());
    }
    if holds_owner_role(db, &ctx.tenant, None).await? {
        return Ok(());
    }
    if let Some(sub) = sub_account_id {
        if holds_owner_role(db, &ctx.tenant, Some(sub)).await? {
            return Ok(());
        }
    }
    Err(forbidden("Only an Owner makes this change, so only an Owner undoes it, whatever their Role allows.", None).into())
}

fn not_undone(records: &Records, action: &str, action_class: &str, reason: Option<&str>) -> String {
    let words = |name: &str| -> Option<(String, String)> {
        let tool = records.tool(name)?;
        match &tool.undo {
            UndoRule::None { none, .. } => Some((tool.action_class.as_str().to_owned(), (*none).to_owned())),
            UndoRule::Tool { .. } => None,
        }
    };
    let chain: Vec<(String, String)> = std::iter::once(action.to_owned()).chain(called_in(reason)).filter_map(|name| words(&name)).collect();
    let own_at = chain.iter().position(|(cls, _)| cls == action_class);
    let own = own_at.map(|i| chain[i].clone()).or_else(|| words(action));
    let others = chain.iter().enumerate().filter(|(i, (cls, _))| Some(*i) != own_at && cls != "read" && cls != "reversible").map(|(_, (_, none))| none.clone());
    let mut said: Vec<String> = Vec::new();
    for none in own.map(|(_, none)| none).into_iter().chain(others) {
        if !said.contains(&none) {
            said.push(none);
        }
    }
    format!("This change cannot be undone: {}.{}", why_not(action_class), said.iter().map(|none| format!(" {none}")).collect::<String>())
}

fn left_by_undo(records: &Records, undoing: &Undoing) -> HashSet<String> {
    let mut kinds: HashSet<String> = HashSet::from([WORK_REFERENCE.to_owned()]);
    let written = &undoing.entry.written;
    let called = [&written.reason, &undoing.change.reason].into_iter().flat_map(|reason| called_in(reason.as_deref()));
    for name in [written.action.clone(), undoing.change.action.clone()].into_iter().chain(called) {
        if let Some(tool) = records.tool(&name) {
            let (UndoRule::None { leaves, .. } | UndoRule::Tool { leaves, .. }) = &tool.undo;
            kinds.extend(leaves.iter().map(|k| (*k).to_owned()));
        }
    }
    kinds
}

fn copied_setting(place: &Place, line: &ChangeLine) -> Option<ChangeLine> {
    let word = |state: &Option<JsonObject>, key: &str| state.as_ref()?.get(key)?.as_str().map(str::to_owned);
    let key = match line.record_kind.as_str() {
        "platform.setting" => word(&line.after, "key").or_else(|| word(&line.before, "key"))?,
        "client" if word(&line.before, "timeZone") != word(&line.after, "timeZone") => "general.time-zone".to_owned(),
        _ => return None,
    };
    Some(ChangeLine::new("setting", setting_id(&place.sub_account_id, &key), None, None, None, 0))
}

async fn require_change_rights(records: &Records, ctx: &Ctx, db: &Db, entry: UndoneEntry) -> Result<Undoing, Error> {
    let chain = chains_of(db, std::slice::from_ref(&entry.written.id)).await?.remove(&entry.written.id).unwrap_or_default();
    let (Some(tools), Some(change)) = (ran_in(&chain), chain.into_iter().next()) else { return Err(not_found().into()) };
    ctx.services.authorize_change(&tools).await?;
    if !made_by_me(ctx, &entry.written) && tools.iter().filter_map(|name| records.tool(name)).any(|tool| tool.undo_by == UndoBy::Doer) {
        return Err(forbidden("Only whoever made this change can undo it. You can still change it directly if your Role allows.", None).into());
    }
    let mut ids = vec![entry.written.id.clone()];
    if change.id != entry.written.id {
        ids.push(change.id.clone());
    }
    require_needed_rights(ctx, db, &ids).await?;
    Ok(Undoing { entry, change, tools })
}

async fn require_needed_rights(ctx: &Ctx, db: &Db, entry_ids: &[String]) -> Result<(), Error> {
    let needs = rows(
        db,
        "SELECT DISTINCT n ->> 'module' AS module, n ->> 'action' AS action, n ->> 'subAccountId' AS sub_account_id
         FROM activity_log_lines l CROSS JOIN LATERAL jsonb_array_elements(l.needs) AS n
        WHERE l.account_id = tenancy.account_id() AND l.entry_id = ANY ($1::uuid[]) AND jsonb_typeof(l.needs) = 'array'
        ORDER BY 1, 2, 3",
        &[Param::array(entry_ids)],
    )
    .await?;
    for need in &needs {
        let module = need.str("module");
        let action = need.str("action").and_then(|a| ROLE_ACTIONS.iter().copied().find(|known| known.as_str() == a));
        let (Some(module), Some(action)) = (module, action) else {
            return Err(forbidden("Undoing this change needs a right your Role cannot be checked for.", None).into());
        };
        let sub = need.str("sub_account_id");
        let allowed = match &sub {
            None => account_role_allows(db, &ctx.tenant, &module, action).await?,
            Some(sub) => may_do(ctx, &Place::new(sub.clone(), ctx.tenant.account_id.clone()), &module, action).await?,
        };
        if !allowed {
            return Err(forbidden(format!("Undoing this change needs what it needed: your Role does not allow you to {}.", right_in_words(&module, action.as_str())), None).into());
        }
        ctx.activity.needed(&module, action, sub);
    }
    Ok(())
}

async fn require_delete_right(records: &Records, ctx: &Ctx, db: &Db, undoing: &Undoing, reverse: &[ChangeLine]) -> Result<(), Error> {
    let Some(tool) = records.tool(&undoing.change.action) else { return Ok(()) };
    let module = tool.permission.module;
    if !reverse.iter().any(deletes) || own_entry(ctx, &undoing.entry.written) {
        return Ok(());
    }
    let allowed = match ctx.tenant.sub_account_id {
        None => account_role_allows(db, &ctx.tenant, module, RoleAction::Delete).await?,
        Some(_) => may_do(ctx, &place_of(&ctx.tenant)?, module, RoleAction::Delete).await?,
    };
    if !allowed {
        return Err(forbidden(format!("Undoing this change deletes, so it needs the right to delete in {module}."), None).into());
    }
    Ok(())
}

fn logged_of(lines: &[LineRow], writing: &Writing) -> Vec<Logged> {
    lines.iter().map(|l| Logged { kind: l.record_kind.clone(), id: l.record_id.clone(), writing: writing.clone() }).collect()
}

fn pairs_of(lines: &[LineRow]) -> Vec<(String, String)> {
    lines.iter().map(|l| (l.record_kind.clone(), l.record_id.clone())).collect()
}

async fn writing_of_entry(ctx: &Ctx, db: &Db, entry: &WrittenEntry, kinds: &[String]) -> Result<Writing, Error> {
    let lines: Vec<(String, String)> = kinds.iter().map(|kind| (entry.id.clone(), kind.clone())).collect();
    Ok(writing_of(ctx, db, std::slice::from_ref(entry), &lines).await?.remove(&entry.id).unwrap_or(UNKNOWN))
}

async fn require_sight(records: &Records, ctx: &Ctx, db: &Db, place: &Place, lines: &[LineRow], writing: &Writing, undoing: &Undoing) -> Result<(), Error> {
    let put_back = if spared_kind_rights(ctx, undoing) { hidden_record_lines(ctx, place, &pairs_of(lines)).await? } else { HashSet::new() };
    let ids: Vec<String> = lines
        .iter()
        .flat_map(|line| line_records(&line.record_kind, &line.record_id, &line.before, &line.after))
        .collect::<IndexSet<_>>()
        .into_iter()
        .collect();
    let found = find_records(db, place, &ids, false).await?;
    let all: Vec<RecordInfo> = found.values().cloned().collect();
    let mut seen = seen_ids(ctx, place, &all).await?;
    seen.extend(seen_before(ctx, place, undoing, lines, &all).await?);
    if all.iter().any(|record| !seen.contains(&record.id) && !put_back.contains(&record.id)) {
        return Err(not_found().into());
    }
    let judged: Vec<LineRow> = lines.iter().filter(|l| !put_back.contains(&l.record_id)).cloned().collect();
    if !unreadable(records, ctx, db, Some(place), &logged_of(&judged, writing), &mut SightCache::default()).await?.is_empty() {
        return Err(not_found().into());
    }
    let me = acting_user(&ctx.tenant);
    let mut admin: Option<bool> = None;
    for line in lines.iter().filter(|l| l.record_kind == "smart-list") {
        let Some(list) = load_smart_list(db, place, &line.record_id, false).await? else { continue };
        if me.as_deref() == Some(list.owner_id.as_str()) {
            continue;
        }
        if admin.is_none() {
            admin = Some(is_admin(ctx, place, None).await?);
        }
        if admin == Some(true) {
            continue;
        }
        let viewer = me.clone().map_or(ListViewer::Nobody, ListViewer::User);
        if sees_list(&list, &viewer) {
            return Err(forbidden("Only the User who saved this smart list, or an Admin, may change it.", None).into());
        }
        return Err(not_found().into());
    }
    Ok(())
}

async fn hides_a_line(records: &Records, ctx: &Ctx, db: &Db, place: Option<&Place>, lines: &[(Option<String>, String, String)], writing: &Writing) -> Result<bool, Error> {
    let logged = |group: &[&(Option<String>, String, String)]| -> Vec<Logged> { group.iter().map(|(_, kind, id)| Logged { kind: kind.clone(), id: id.clone(), writing: writing.clone() }).collect() };
    if let Some(place) = place {
        let all: Vec<&(Option<String>, String, String)> = lines.iter().collect();
        return Ok(!unreadable(records, ctx, db, Some(place), &logged(&all), &mut SightCache::default()).await?.is_empty());
    }
    let mut by_sub: Ordered<Option<String>, Vec<&(Option<String>, String, String)>> = Ordered::new();
    for line in lines {
        by_sub.or_insert_with(line.0.clone(), Vec::new).push(line);
    }
    for (sub, group) in by_sub {
        let hidden = match sub {
            None => unreadable(records, ctx, db, None, &logged(&group), &mut SightCache::default()).await?,
            Some(sub) => {
                let at = Place::new(sub, ctx.tenant.account_id.clone());
                let there = context_in(ctx, &at).await?;
                unreadable(records, &there, db, Some(&at), &logged(&group), &mut SightCache::default()).await?
            }
        };
        if !hidden.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

async fn refuse_not_undoable(records: &Records, ctx: &Ctx, db: &Db, place: Option<&Place>, entry: &UndoneEntry) -> Result<(), Error> {
    let chain = chains_of(db, std::slice::from_ref(&entry.written.id)).await?.remove(&entry.written.id).unwrap_or_default();
    let instead = chain.first().and_then(|first| changed_back(records, &first.action, first.reason.as_deref()));
    if entry.action_class == "reversible" && instead.is_none() {
        return Ok(());
    }
    let scope = if place.is_none() { IN_SCOPE } else { LINES_IN_SCOPE };
    let found = rows(
        db,
        &format!("SELECT sub_account_id, record_kind, record_id FROM activity_log_lines WHERE account_id = tenancy.account_id() AND entry_id = $1 AND {scope}"),
        &[text(&entry.written.id)],
    )
    .await?;
    let lines: Vec<(Option<String>, String, String)> = found.iter().map(|r| (r.str("sub_account_id"), r.string("record_kind"), r.string("record_id"))).collect();
    let kinds: Vec<String> = lines.iter().map(|(_, kind, _)| kind.clone()).collect();
    let writing = writing_of_entry(ctx, db, &entry.written, &kinds).await?;
    if hides_a_line(records, ctx, db, place, &lines, &writing).await? {
        return Err(not_found().into());
    }
    if let Some(instead) = instead {
        return Err(invalid("entryId", format!("This change cannot be undone. {instead}")).into());
    }
    Err(invalid("entryId", not_undone(records, &entry.written.action, &entry.action_class, entry.written.reason.as_deref())).into())
}

fn parents_first(targets: &BTreeMap<String, Arc<dyn RecordUndoTarget>>, lines: &[LineRow]) -> Vec<LineRow> {
    fn depth_of(kind: &str, seen: &[String], depth: &mut HashMap<String, f64>, targets: &BTreeMap<String, Arc<dyn RecordUndoTarget>>) -> f64 {
        if let Some(known) = depth.get(kind) {
            return *known;
        }
        let parents: Vec<String> = targets.get(kind).map_or_else(Vec::new, |t| t.after()).into_iter().filter(|parent| !seen.contains(parent)).collect();
        let value = if parents.is_empty() {
            0.0
        } else {
            let mut next = seen.to_vec();
            next.push(kind.to_owned());
            1.0 + parents.iter().map(|parent| depth_of(parent, &next, depth, targets)).fold(f64::NEG_INFINITY, f64::max)
        };
        depth.insert(kind.to_owned(), value);
        value
    }
    let mut depth: HashMap<String, f64> = HashMap::new();
    let mut keyed: Vec<(f64, LineRow)> = lines.iter().map(|l| (depth_of(&l.record_kind, &[], &mut depth, targets), l.clone())).collect();
    keyed.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    keyed.into_iter().map(|(_, l)| l).collect()
}

fn edited_since(now: &str) -> String {
    if now.is_empty() { "It was edited since.".to_owned() } else { format!("It was edited since; {now}.") }
}

fn before_all(mut before: Value, after: &Value) -> Value {
    if let (Some(were), Some(now)) = (before.pointer_mut("/attached/notesWere"), after.pointer("/attached/notes")) {
        *were = now.clone();
    }
    before
}

#[allow(clippy::too_many_arguments)]
async fn restore_objects(
    records: &Records,
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    lines: &[LineRow],
    firsts: &Ordered<String, LineRow>,
    conflicts: &mut Vec<Conflict>,
    own: bool,
    implicit_settings: &HashSet<String>,
) -> Result<Vec<ChangeLine>, Error> {
    let targets = records.undo_targets();
    let mut out: Vec<ChangeLine> = Vec::new();
    if !own {
        let ids: Vec<String> = lines
            .iter()
            .filter(|line| object_table(&line.record_kind).is_none() && targets.get(&line.record_kind).is_some_and(|t| t.right().is_none()))
            .map(|line| line.record_id.clone())
            .collect::<IndexSet<_>>()
            .into_iter()
            .collect();
        if !ids.is_empty() {
            let kinds: IndexSet<_> = find_records(db, place, &ids, false).await?.values().map(|record| record.kind.clone()).collect();
            for kind in kinds {
                require_kind_edit(ctx, place, &kind).await?;
            }
        }
    }
    let unseen = hidden_record_lines(ctx, place, &pairs_of(lines)).await?;
    let mut many: Ordered<String, Vec<LineRow>> = Ordered::new();
    let before_of = |line: &LineRow| firsts.get(&key_of(line)).map_or(Value::Null, |f| before_all(f.before.clone(), &line.after));
    for line in parents_first(&targets, lines) {
        let before = before_of(&line);
        let Some((table, settings)) = object_table(&line.record_kind) else {
            let Some(target) = targets.get(&line.record_kind) else {
                if line.record_kind != "ai-call" {
                    conflicts.push(conflict(&line.record_id, "There is no Undo for this, so it stays as it is."));
                }
                continue;
            };
            if !own {
                if let Some((module, action)) = target.right() {
                    if !may_do(ctx, place, &module, action).await? {
                        return Err(forbidden(format!("Undoing this change needs the right to {} in {module}.", action.as_str()), None).into());
                    }
                }
            }
            require_owner_for(ctx, db, target, Some(&place.sub_account_id)).await?;
            target.may_undo(ctx, place, &line.record_id).await?;
            if target.can_lock_many() && target.can_restore_many() {
                many.or_insert_with(line.record_kind.clone(), Vec::new).push(line);
                continue;
            }
            let version = target.lock_version(db, place, &line.record_id).await?;
            let erased = [&before, &line.after].iter().any(|state| state["erased"] == true);
            let stands = if erased {
                false
            } else if target.judges_itself() && version.is_some() {
                true
            } else {
                unchanged(db, &line, version, target.history_kinds()).await?
            };
            let left = target.goes_with(&line.after).is_some_and(|id| conflicts.iter().any(|c| c.record_id == id));
            if !stands || left || (!conflicts.is_empty() && target.only_whole(&before, &line.after)?) {
                let now = if unseen.contains(&line.record_id) { String::new() } else { target.describe(db, place, &line.record_id, &ctx.visibility).await?.unwrap_or_default() };
                conflicts.push(conflict(&line.record_id, edited_since(&now)));
                continue;
            }
            let restored = target.restore(db, place, &line.record_id, &before, Some(&line.after), Some(ctx)).await?;
            let (put_before, put_after) = match restored.put {
                Some(put) => (put.before, put.after),
                None => (object_of(&line.after), object_of(&before)),
            };
            let mut change = ChangeLine::new(&line.record_kind, &line.record_id, put_before, put_after, version, restored.version);
            change.sub_account = wherever(&line);
            out.push(change);
            out.extend(restored.also_changed.unwrap_or_default());
            continue;
        };
        let made_by_change = implicit_settings.contains(&key_of(&line));
        if settings && !made_by_change && !may_do(ctx, place, "contacts", RoleAction::ManageSettings).await? {
            return Err(forbidden("Undoing this change needs the right to manage settings.", None).into());
        }
        if line.record_kind == "link-label" && before.is_null() && made_by_change {
            let used = one(
                db,
                "SELECT 1 FROM record_links WHERE sub_account_id = $1 AND account_id = $2 AND label_id = $3 AND deleted_at IS NULL LIMIT 1",
                &[text(&place.sub_account_id), text(&place.account_id), text(&line.record_id)],
            )
            .await?;
            if used.is_some() {
                conflicts.push(conflict(&line.record_id, "The label still links Records linked since, so it stays."));
                continue;
            }
        }
        if line.record_kind == "tag" && before.is_null() {
            let carried = one(
                db,
                "SELECT 1 FROM record_tags WHERE sub_account_id = $1 AND account_id = $2 AND tag_id = $3 LIMIT 1",
                &[text(&place.sub_account_id), text(&place.account_id), text(&line.record_id)],
            )
            .await?;
            if carried.is_some() {
                conflicts.push(conflict(&line.record_id, "The tag is still on a Record that was edited since, so it stays."));
                continue;
            }
        }
        let version = object_version(db, place, table, &line.record_id).await?;
        if version.is_none() || !unchanged(db, &line, version, None).await? {
            let now = one(
                db,
                &format!("SELECT * FROM {table} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3"),
                &[text(&place.sub_account_id), text(&place.account_id), text(&line.record_id)],
            )
            .await?;
            let name = now.map(|row| match row.value("name") {
                Value::Null => row.value("body"),
                name => name,
            });
            let reason = match name {
                Some(Value::String(name)) => format!("It was edited since; it is now \"{name}\"."),
                _ => "It was edited since.".to_owned(),
            };
            conflicts.push(conflict(&line.record_id, reason));
            continue;
        }
        let restored = restore_object(&line.record_kind, db, place, &line.record_id, before.as_object()).await?;
        out.push(ChangeLine::new(&line.record_kind, &line.record_id, object_of(&line.after), object_of(&before), version, restored));
    }
    for (record_kind, list) in many {
        let Some(target) = targets.get(&record_kind) else { continue };
        if !target.can_lock_many() || !target.can_restore_many() {
            continue;
        }
        let ids: Vec<String> = list.iter().map(|l| l.record_id.clone()).collect();
        let versions = target.lock_versions(db, place, &ids).await?.unwrap_or_default();
        let mut ready: Vec<(LineRow, i64)> = Vec::new();
        for line in list {
            let version = versions.get(&line.record_id).copied();
            let stands = match version {
                None => false,
                Some(version) => unchanged(db, &line, Some(version), target.history_kinds()).await?,
            };
            if !stands {
                let now = if version.is_some() && !unseen.contains(&line.record_id) {
                    target.describe(db, place, &line.record_id, &ctx.visibility).await?.unwrap_or_default()
                } else {
                    String::new()
                };
                conflicts.push(conflict(&line.record_id, edited_since(&now)));
                continue;
            }
            if let Some(version) = version {
                ready.push((line, version));
            }
        }
        let items: Vec<UndoItem> = ready.iter().map(|(line, _)| UndoItem { record_id: line.record_id.clone(), state: before_of(line), was: Some(line.after.clone()) }).collect();
        let restored = target.restore_many(db, place, &items).await?.unwrap_or_default();
        for (line, version) in ready {
            let before = before_of(&line);
            let got = restored.get(&line.record_id);
            let (put_before, put_after) = match got.and_then(|g| g.put.clone()) {
                Some(put) => (put.before, put.after),
                None => (object_of(&line.after), object_of(&before)),
            };
            let version_after = got.map_or(version + 1, |g| g.version);
            let mut change = ChangeLine::new(&record_kind, &line.record_id, put_before, put_after, Some(version), version_after);
            change.sub_account = wherever(&line);
            out.push(change);
        }
    }
    Ok(out)
}

async fn follow_on_lines(db: &Db, place: &Place, shared: &[LineRow], firsts: &Ordered<String, LineRow>, found: &Ordered<String, RecordInfo>) -> Result<HashSet<String>, Error> {
    let mut by_kind: Ordered<String, Vec<String>> = Ordered::new();
    for record in found.values() {
        by_kind.or_insert_with(record.kind.clone(), Vec::new).push(record.id.clone());
    }
    let mut named: HashSet<String> = HashSet::new();
    if by_kind.len() < 2 {
        return Ok(named);
    }
    for (kind, ids) in by_kind.iter() {
        for id in follow_on_records(db, place, kind, ids).await? {
            if found.get(&id).is_some_and(|r| r.kind != *kind) {
                named.insert(id);
            }
        }
    }
    let people = |value: &Value| -> Value {
        if !is_state_snapshot(value) {
            return Value::Null;
        }
        let mut out = value.clone();
        if let Value::Object(map) = &mut out {
            map.insert("ownerId".into(), Value::Null);
            map.insert("followerIds".into(), json!([]));
        }
        out
    };
    let people_only = |line: &LineRow| {
        let before = people(&firsts.get(&key_of(line)).map_or(Value::Null, |f| f.before.clone()));
        !before.is_null() && same_value(&before, &people(&line.after))
    };
    Ok(shared.iter().filter(|line| named.contains(&line.record_id) && people_only(line)).map(|line| line.record_id.clone()).collect())
}

async fn hold_lines(db: &Db, place: &Place, lines: &[LineRow]) -> Result<(), Error> {
    let held: Vec<HeldLine> = lines.iter().map(|l| HeldLine { record_kind: l.record_kind.clone(), record_id: l.record_id.clone(), before: l.before.clone(), after: l.after.clone() }).collect();
    hold_before_undo(db, place, &held).await?;
    let taken: Vec<(&str, &str, &Value, &Value)> = lines.iter().map(|l| (l.record_kind.as_str(), l.record_id.as_str(), &l.before, &l.after)).collect();
    links::take_link_records(db, place, &taken).await
}

#[allow(clippy::too_many_arguments)]
async fn undo_lines_in(
    records: &Records,
    ctx: &Ctx,
    db: &Db,
    place: &Place,
    undoing: &Undoing,
    lines: &[LineRow],
    conflicts: &mut Vec<Conflict>,
    own: bool,
    mine: bool,
) -> Result<Vec<ChangeLine>, Error> {
    hold_lines(db, place, lines).await?;
    let mut reverse: Vec<ChangeLine> = Vec::new();
    let mut latest: Ordered<String, LineRow> = Ordered::new();
    for line in lines {
        latest.insert(key_of(line), line.clone());
    }
    let mut firsts: Ordered<String, LineRow> = Ordered::new();
    for line in lines {
        firsts.or_insert_with(key_of(line), || line.clone());
    }
    let action = undoing.change.action.as_str();
    let could_be_implicit = |kind: &str| (kind == "tag" && action != "tags.create") || (kind == "link-label" && action != "records.link-labels.create");
    let candidates: Vec<&LineRow> = firsts.values().filter(|l| could_be_implicit(&l.record_kind)).collect();
    let creations: Vec<(String, String, Value)> = if !candidates.is_empty() && undoing.entry.written.id != undoing.change.id {
        let ids: Vec<String> = candidates.iter().map(|l| l.record_id.clone()).collect();
        rows(
            db,
            "SELECT DISTINCT ON (record_kind, record_id) record_kind, record_id, before FROM activity_log_lines
           WHERE account_id = $1 AND sub_account_id = $2 AND entry_id = $3 AND record_id = ANY($4::uuid[])
             AND record_kind IN ('tag', 'link-label') ORDER BY record_kind, record_id, line",
            &[text(&place.account_id), text(&place.sub_account_id), text(&undoing.change.id), Param::array(&ids)],
        )
        .await?
        .iter()
        .map(|r| (r.string("record_kind"), r.string("record_id"), r.value("before")))
        .collect()
    } else {
        candidates.iter().map(|l| (l.record_kind.clone(), l.record_id.clone(), l.before.clone())).collect()
    };
    let implicit_settings: HashSet<String> = creations.iter().filter(|(kind, _, before)| before.is_null() && could_be_implicit(kind)).map(|(kind, id, _)| line_key(kind, id)).collect();
    let takes_setting_away = |line: &LineRow| implicit_settings.contains(&key_of(line)) && firsts.get(&key_of(line)).is_some_and(|f| f.before.is_null());
    let targets = records.undo_targets();
    let only_whole = |line: &LineRow| targets.get(&line.record_kind).is_some_and(|t| t.goes_with(&line.after).is_some() || t.only_whole(&firsts.get(&key_of(line)).map_or(Value::Null, |f| f.before.clone()), &line.after).unwrap_or(true));
    let shared: Vec<LineRow> = latest.values().filter(|l| state_line(l) && firsts.get(&key_of(l)).is_some_and(state_line)).cloned().collect();
    if shared.is_empty() {
        let objects = last_changed_first(&latest);
        let (whole, first): (Vec<LineRow>, Vec<LineRow>) = objects.iter().filter(|l| !takes_setting_away(l)).cloned().partition(only_whole);
        reverse.extend(restore_objects(records, ctx, db, place, &first, &firsts, conflicts, own, &implicit_settings).await?);
        reverse.extend(restore_objects(records, ctx, db, place, &whole, &firsts, conflicts, own, &implicit_settings).await?);
        let last: Vec<LineRow> = objects.iter().filter(|l| takes_setting_away(l)).cloned().collect();
        reverse.extend(restore_objects(records, ctx, db, place, &last, &firsts, conflicts, own, &implicit_settings).await?);
    } else {
        let ids: Vec<String> = shared.iter().map(|l| l.record_id.clone()).collect();
        let found: Ordered<String, RecordInfo> = find_records(db, place, &ids, true).await?.into_iter().collect();
        let all: Vec<RecordInfo> = found.values().cloned().collect();
        let mut seen = seen_ids(ctx, place, &all).await?;
        let away: HashSet<String> = seen_before(ctx, place, undoing, lines, &all).await?.into_iter().filter(|id| !seen.contains(id)).collect();
        seen.extend(away.iter().cloned());
        if own {
            for id in hidden_record_lines(ctx, place, &pairs_of(&shared)).await? {
                seen.insert(id);
            }
        }
        let along = if !own && mine { follow_on_lines(db, place, &shared, &firsts, &found).await? } else { HashSet::new() };
        let mut changes: Vec<StateChange> = Vec::new();
        let mut edited: Vec<String> = Vec::new();
        for line in &shared {
            let before = firsts.get(&key_of(line)).map_or(Value::Null, |f| f.before.clone());
            let Some(record) = found.get(&line.record_id).filter(|r| seen.contains(&r.id)) else {
                conflicts.push(conflict(&line.record_id, "The Record is gone or you may not see it."));
                continue;
            };
            if !unchanged(db, line, Some(record.version), None).await? {
                edited.push(line.record_id.clone());
                continue;
            }
            if !is_state_snapshot(&before) {
                conflicts.push(conflict(&line.record_id, "This change made the Record; delete it instead."));
                continue;
            }
            if !own && !along.contains(&record.id) {
                require_kind_edit(ctx, place, &record.kind).await?;
            }
            changes.push(StateChange { record: record.clone(), next: shared_state_of(&before) });
        }
        let names = names_shown(ctx, place, &edited).await?;
        for id in &edited {
            conflicts.push(conflict(id, format!("{} was edited since.", names.get(id).map_or("The Record", String::as_str))));
        }
        let shared_keys: HashSet<String> = shared.iter().map(key_of).collect();
        let objects: Vec<LineRow> = last_changed_first(&latest).into_iter().filter(|l| !shared_keys.contains(&key_of(l))).collect();
        let (whole, first): (Vec<LineRow>, Vec<LineRow>) = objects.iter().filter(|l| !takes_setting_away(l)).cloned().partition(only_whole);
        reverse.extend(restore_objects(records, ctx, db, place, &first, &firsts, conflicts, own, &implicit_settings).await?);
        reverse.extend(restore_objects(records, ctx, db, place, &whole, &firsts, conflicts, own, &implicit_settings).await?);
        let defs = Records::defs_of(db, place);
        let saved = save_states(db, place, &changes, &defs, SaveOptions { follow: None, owners: Some(false) }).await?;
        let mut followed: HashMap<String, ChangeLine> = HashMap::new();
        for line in &saved {
            followed.insert(line.record_id.clone(), line.clone());
        }
        for c in conflicts.iter_mut() {
            let Some(line) = followed.get(&c.record_id) else { continue };
            let after = line.after.clone().map_or(Value::Null, Value::Object);
            let into = is_state_snapshot(&after) && !matches!(after.get("deletedAt"), Some(Value::Null));
            c.reason = format!(
                "{} Its edits since stay, but it went {} with the Records this put back, which take it with them.",
                c.reason,
                if into { "to the trash" } else { "out of the trash" }
            );
        }
        reverse.extend(saved);
        let last: Vec<LineRow> = objects.iter().filter(|l| takes_setting_away(l)).cloned().collect();
        reverse.extend(restore_objects(records, ctx, db, place, &last, &firsts, conflicts, own, &implicit_settings).await?);
    }
    Ok(reverse
        .into_iter()
        .map(|mut line| {
            line.sub_account = if line.sub_account == CorePlace::Account { CorePlace::Account } else { CorePlace::SubAccount(place.sub_account_id.clone()) };
            line
        })
        .collect())
}

async fn ask_providers(records: &Records, ctx: &Ctx, db: &Db, undoing: &Undoing, items: Vec<Asked>) -> Result<bool, Error> {
    let targets = records.undo_targets();
    let mut latest: Ordered<String, usize> = Ordered::new();
    let mut firsts: HashMap<String, Value> = HashMap::new();
    for (i, item) in items.iter().enumerate() {
        let key = format!("{}:{}", item.place.sub_account_id, key_of(&item.line));
        latest.insert(key.clone(), i);
        firsts.entry(key).or_insert_with(|| item.line.before.clone());
    }
    let mut work: Vec<AfterProvider> = Vec::new();
    let mut put_back: Vec<ChangeLine> = Vec::new();
    for (key, at) in latest {
        let Asked { line, place, at: there } = &items[at];
        let Some(target) = targets.get(&line.record_kind) else { continue };
        if !target.has_provider() || object_table(&line.record_kind).is_some() || is_state_snapshot(&line.after) || is_state_snapshot(&line.before) {
            continue;
        }
        if let Some(there) = there {
            if let Some((module, action)) = target.right() {
                if !may_do(there, place, &module, action).await? {
                    return Err(forbidden(format!("Undoing this change needs the right to {} in {module}.", action.as_str()), None).into());
                }
            }
            require_owner_for(there, db, target, place.sub_account()).await?;
            target.may_undo(there, place, &line.record_id).await?;
        }
        let version = target.lock_version(db, place, &line.record_id).await?;
        if !unchanged(db, line, version, target.history_kinds()).await? {
            continue;
        }
        let before = firsts.get(&key).unwrap_or(&Value::Null);
        let Some(asked) = target.provider(db, place, &line.record_id, before, Some(there.as_ref().unwrap_or(ctx))).await? else { continue };
        work.push(asked);
        put_back.push(ChangeLine::new(&line.record_kind, &line.record_id, object_of(&line.after), object_of(before), version, version.unwrap_or(0) + 1));
    }
    if work.is_empty() {
        return Ok(false);
    }
    require_delete_right(records, ctx, db, undoing, &put_back).await?;
    if ctx.not_by_a_person() && !ctx.approved && put_back.iter().filter(|l| deletes(l)).count() > AGENT_BULK_LIMIT as usize {
        return Err(NeedsPerson {
            kind: SensitiveKind::BulkDelete,
            message: format!("This undo deletes more than {AGENT_BULK_LIMIT} items, so a person must approve it."),
            count: None,
            cost: None,
            later: false,
        }
        .into());
    }
    ctx.services
        .outside(
            Box::new(move |_| {
                Box::pin(async move {
                    for ask in work {
                        ask().await?;
                    }
                    Ok(Value::Null)
                })
            }),
            Some(OutsideOptions { limit_seconds: None, again: Ok(OutsideAgain::ChecksFirst) }),
        )
        .await?;
    Ok(true)
}

async fn refuse_merge_out_of_order(db: &Db, place: &Place, entry_id: &str, lines: &[LineRow]) -> Result<(), Error> {
    let trashed = |state: &Value| state.get("deletedAt").is_some_and(Value::is_string);
    let live = |state: &Value| matches!(state.get("deletedAt"), Some(Value::Null));
    let attached = |state: &Value| state.as_object().is_some_and(|m| m.contains_key("attached"));
    let sides: Vec<&LineRow> = lines.iter().filter(|l| attached(&l.before) && attached(&l.after) && is_record_kind(&l.record_kind)).collect();
    for merged in &sides {
        let undone = trashed(&merged.before) && live(&merged.after);
        if !undone && !(live(&merged.before) && trashed(&merged.after)) {
            continue;
        }
        let mut chars = merged.record_kind.chars();
        let word = chars.next().map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect());
        let again = if undone { "made again" } else { "undone" };
        for kept_line in &sides {
            if kept_line.record_kind != merged.record_kind || kept_line.record_id == merged.record_id || !live(&kept_line.before) || !live(&kept_line.after) {
                continue;
            }
            let now = find_records(db, place, std::slice::from_ref(&kept_line.record_id), false).await?;
            let Some(now) = now.get(&kept_line.record_id) else { continue };
            if now.deleted_at.is_none() {
                continue;
            }
            let later = one(
                db,
                "SELECT l.entry_id FROM activity_log_lines l JOIN activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
            WHERE l.account_id = tenancy.account_id() AND l.record_kind = $1 AND l.record_id = $2
              AND l.before ? 'attached' AND l.before ->> 'deletedAt' IS NULL AND l.after ->> 'deletedAt' IS NOT NULL
            ORDER BY e.at DESC, e.id DESC LIMIT 1",
                &[text(&kept_line.record_kind), text(&kept_line.record_id)],
            )
            .await?;
            let since = match later {
                Some(row) => format!("was merged into another since: undo that merge first (Activity log entry {})", row.string("entry_id")),
                None => "is in the trash: restore it first".to_owned(),
            };
            return Err(invalid("entryId", format!("This merge cannot be {again} yet: the {word} it kept {since}. Nothing was put back.")).into());
        }
        if !undone {
            continue;
        }
        let older = rows(
            db,
            "WITH RECURSIVE chain AS (
           SELECT e.id AS merge_id, e.id AS last_id, e.at AS last_at, 0 AS undos
             FROM activity_log_lines l JOIN activity_log e ON e.account_id = l.account_id AND e.id = l.entry_id
            WHERE l.account_id = tenancy.account_id() AND l.record_kind = $1 AND l.record_id = $2 AND e.undo_of IS NULL
              AND l.before ? 'attached' AND l.before ->> 'deletedAt' IS NULL AND l.after ->> 'deletedAt' IS NULL
              AND EXISTS (
                SELECT 1 FROM activity_log_lines o
                 WHERE o.account_id = l.account_id AND o.entry_id = l.entry_id AND o.record_kind = l.record_kind AND o.record_id <> l.record_id
                   AND o.before ? 'attached' AND o.before ->> 'deletedAt' IS NULL AND o.after ->> 'deletedAt' IS NOT NULL)
           UNION ALL
           SELECT c.merge_id, u.id, u.at, c.undos + 1 FROM chain c JOIN activity_log u ON u.account_id = tenancy.account_id() AND u.undo_of = c.last_id
         )
         SELECT c.last_id FROM chain c JOIN activity_log mine ON mine.account_id = tenancy.account_id() AND mine.id = $3
          WHERE c.undos % 2 = 1 AND (c.last_at, c.last_id) > (mine.at, mine.id)
            AND NOT EXISTS (SELECT 1 FROM chain n WHERE n.merge_id = c.merge_id AND n.undos > c.undos)
          ORDER BY c.last_at DESC, c.last_id DESC LIMIT 1",
            &[text(&merged.record_kind), text(&merged.record_id), text(entry_id)],
        )
        .await?;
        if let Some(first) = older.first() {
            return Err(invalid(
                "entryId",
                format!(
                    "This merge cannot be made again yet: an older merge into the {word} it merged was undone since: make that merge again first (undo Activity log entry {}). Nothing was put back.",
                    first.string("last_id")
                ),
            )
            .into());
        }
    }
    Ok(())
}

async fn check_after_undo(records: &Records, ctx: &Ctx, place: &Place, reverse: &[ChangeLine]) -> Result<(), Error> {
    let targets = records.undo_targets();
    let snapshot = |line: &ChangeLine| line.after.clone().is_some_and(|a| is_state_snapshot(&Value::Object(a))) || line.before.clone().is_some_and(|b| is_state_snapshot(&Value::Object(b)));
    let shared_ids: Vec<String> = reverse.iter().filter(|l| snapshot(l)).map(|l| l.record_id.clone()).collect();
    let kinds: Ordered<String, RecordInfo> = if shared_ids.is_empty() { Ordered::new() } else { find_records(db_of(ctx)?, place, &shared_ids, false).await?.into_iter().collect() };
    let mut by_kind: Ordered<String, Vec<UndoItem>> = Ordered::new();
    for line in reverse {
        let kind = if snapshot(line) { kinds.get(&line.record_id).map(|r| r.kind.clone()) } else { Some(line.record_kind.clone()) };
        let Some(kind) = kind.filter(|k| targets.contains_key(k)) else { continue };
        by_kind.or_insert_with(kind, Vec::new).push(UndoItem { record_id: line.record_id.clone(), state: Value::Null, was: Some(line.before.clone().map_or(Value::Null, Value::Object)) });
    }
    if ctx.tenant.sub_account_id.is_none() {
        let items: Vec<Value> = by_kind.iter().flat_map(|(kind, items)| items.iter().map(move |item| json!({ "recordKind": kind, "recordId": item.record_id, "was": item.was }))).collect();
        if items.is_empty() {
            return Ok(());
        }
        let options = NestedCallOptions { sub_account_id: Some(place.sub_account_id.clone()), ..NestedCallOptions::default() };
        return match ctx.tools().call_with(CHECK_UNDONE, json!({ "items": items }), options).await? {
            CallResult::Ok { .. } => Ok(()),
            CallResult::Err(error) => Err(error.into()),
        };
    }
    for (kind, items) in by_kind {
        if let Some(target) = targets.get(&kind) {
            target.after_undo(ctx, place, &items).await?;
        }
    }
    Ok(())
}

async fn check_undone(records: Arc<Records>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let mut by_kind: Ordered<String, Vec<UndoItem>> = Ordered::new();
    for item in input["items"].as_array().into_iter().flatten() {
        let word = |key: &str| item[key].as_str().unwrap_or("").to_owned();
        by_kind.or_insert_with(word("recordKind"), Vec::new).push(UndoItem { record_id: word("recordId"), state: Value::Null, was: Some(item["was"].clone()) });
    }
    let targets = records.undo_targets();
    for (kind, items) in by_kind {
        if let Some(target) = targets.get(&kind) {
            target.after_undo(&ctx, &place, &items).await?;
        }
    }
    Ok(if ctx.activity.recorded() { json!({}) } else { kept(&ctx, json!({})) })
}

async fn select_lines(db: &Db, entry: &UndoneEntry, scope: &str, left: &HashSet<String>) -> Result<Vec<LineRow>, Error> {
    Ok(rows(
        db,
        &format!(
            "SELECT $2::text AS action, line, sub_account_id, record_kind, record_id, before, after, version_after::text AS version_after FROM activity_log_lines
         WHERE account_id = tenancy.account_id() AND entry_id = $1 AND {scope} ORDER BY record_kind, record_id, line"
        ),
        &[text(&entry.written.id), text(&entry.written.action)],
    )
    .await?
    .iter()
    .map(line_row)
    .filter(|line| line.record_kind != ARRIVAL && !left.contains(&line.record_kind))
    .collect())
}

fn kinds_of(lines: &[LineRow]) -> Vec<String> {
    lines.iter().map(|l| l.record_kind.clone()).collect()
}

fn nothing_undone(conflicts: &[Conflict]) -> Error {
    let reasons: IndexSet<&str> = conflicts.iter().map(|c| c.reason.as_str()).collect();
    let more = reasons.len().saturating_sub(REASONS_SAID);
    let mut said: Vec<String> = reasons.into_iter().take(REASONS_SAID).map(str::to_owned).collect();
    if said.is_empty() {
        said.push("the change left nothing to put back.".to_owned());
    }
    if more > 0 {
        said.push(format!("And {more} more."));
    }
    let why = said.join(" ");
    ToolError { message: format!("Nothing could be undone: {why}"), ..invalid("entryId", why) }.into()
}

async fn staying(records: &Records, ctx: &Ctx, db: &Db, place: &Place, undoing: &Undoing, lines: &[LineRow], input: &Value) -> Result<Option<HashSet<String>>, Error> {
    let leaving = leaving_with(db, place, lines).await?;
    let gone: Vec<ChangeLine> = leaving.iter().map(|id| ChangeLine::new("contact", id, Some(JsonObject::new()), None, None, 0)).collect();
    require_delete_right(records, ctx, db, undoing, &gone).await?;
    let keep = input["appointments"] == "keep";
    let ahead = asked_ahead(ctx, place, &leaving, "appointments", input).await?;
    if ahead.is_empty() || keep {
        return Ok(Some(ahead.into_iter().map(|a| a.record_id).collect()));
    }
    if let Some(paid) = ahead.iter().find(|a| a.paid.as_ref().is_some_and(|paid| paid.back_micros > 0 && !paid.promised)) {
        let names = names_shown(ctx, place, std::slice::from_ref(&paid.record_id)).await?;
        let who = names.get(&paid.record_id).map_or("A Contact", String::as_str);
        return Err(invalid("entryId", format!("{who} has a coming appointment whose payment goes back when it is cancelled. Cancel that appointment first, then undo this, or keep the Contact and the appointment. Nothing was undone.")).into());
    }
    cancel_ahead(ctx, &ahead).await?;
    Ok(None)
}

async fn leaving_with(db: &Db, place: &Place, lines: &[LineRow]) -> Result<Vec<String>, Error> {
    let mut going: Ordered<String, (&LineRow, &LineRow)> = Ordered::new();
    for line in lines.iter().filter(|l| l.record_kind == "contact") {
        going.or_insert_with(line.record_id.clone(), || (line, line)).1 = line;
    }
    let absent = |state: &Value| state.is_null() || state.get("deletedAt").is_some_and(Value::is_string);
    let ids: Vec<String> = going.iter().filter(|(_, (first, last))| absent(&first.before) && !absent(&last.after) && last.after.get("attached").is_none()).map(|(id, _)| id.clone()).collect();
    if ids.is_empty() {
        return Ok(ids);
    }
    let others: Vec<LineRow> = lines.iter().filter(|l| !["contact", "booking"].contains(&l.record_kind.as_str())).cloned().collect();
    hold_lines(db, place, &others).await?;
    let all: Vec<String> = lines.iter().filter(|l| is_record_kind(&l.record_kind)).map(|l| l.record_id.clone()).collect();
    let found = find_records(db, place, &all, true).await?;
    let mut leaving: Vec<String> = Vec::new();
    for id in ids {
        let (Some(record), Some((_, last))) = (found.get(&id).filter(|r| r.deleted_at.is_none()), going.get(&id)) else { continue };
        if unchanged(db, last, Some(record.version), None).await? {
            leaving.push(id);
        }
    }
    Ok(leaving)
}

async fn undo_step(records: &Records, ctx: &Ctx, entry_id: &str, asked: bool, input: &Value) -> Result<Step, Error> {
    let db = db_of(ctx)?;
    if ctx.tenant.sub_account_id.is_none() {
        return undo_at_account(records, ctx, db, entry_id, asked).await;
    }
    let place = place_of(&ctx.tenant)?;
    let found = one(db, &format!("{UNDO_SELECT}{IN_SCOPE}"), &[text(entry_id)]).await?;
    let Some(entry) = found.as_ref().map(undone_entry) else { return Err(not_found().into()) };
    refuse_not_undoable(records, ctx, db, Some(&place), &entry).await?;
    lock_key(db, &["activity-log.undo", &place.account_id, &entry.written.id]).await?;
    let undoing = require_change_rights(records, ctx, db, entry).await?;
    let left = left_by_undo(records, &undoing);
    let mut lines = select_lines(db, &undoing.entry, LINES_IN_SCOPE, &left).await?;
    let mut conflicts: Vec<Conflict> = Vec::new();
    let writing = writing_of_entry(ctx, db, &undoing.entry.written, &kinds_of(&lines)).await?;
    require_sight(records, ctx, db, &place, &lines, &writing, &undoing).await?;
    let entry_id = undoing.entry.written.id.clone();
    let undone_by = one(db, "SELECT id FROM activity_log WHERE account_id = tenancy.account_id() AND undo_of = $1", &[text(&entry_id)]).await?;
    if let Some(row) = undone_by {
        return Ok(Step::Done(kept(ctx, json!({ "entryId": row.string("id"), "undoOf": entry_id, "conflicts": [] }))));
    }
    refuse_merge_out_of_order(db, &place, &entry_id, &lines).await?;
    let Some(stay) = staying(records, ctx, db, &place, &undoing, &lines, input).await? else { return Ok(Step::Again(asked)) };
    let names = names_shown(ctx, &place, &stay.iter().cloned().collect::<Vec<_>>()).await?;
    conflicts.extend(stay.iter().map(|id| conflict(id, format!("{} keeps an appointment that is still to come.", names.get(id).map_or("A Contact", String::as_str)))));
    let mut theirs = stay.clone();
    let away: Vec<TrashMove> = stay.iter().map(|id| TrashMove { id: id.clone(), kind: "contact".to_owned(), was: None, deleted_at: Some(iso_ms(ctx.now())) }).collect();
    if !away.is_empty() {
        db.execute("SAVEPOINT undo_keeps", &[]).await?;
        for hook in trash_followers() {
            theirs.extend(hook(db.clone(), place.clone(), away.clone()).await?.into_iter().map(|f| f.id));
        }
        db.execute("ROLLBACK TO SAVEPOINT undo_keeps", &[]).await?;
    }
    lines.retain(|line| !theirs.contains(&line.record_id) && !line_records(&line.record_kind, &line.record_id, &line.before, &line.after).iter().any(|id| stay.contains(id)));
    if !asked {
        let items: Vec<Asked> = lines.iter().map(|line| Asked { line: line.clone(), place: place.clone(), at: Some(ctx.clone()) }).collect();
        if ask_providers(records, ctx, db, &undoing, items).await? {
            return Ok(Step::Again(true));
        }
    }
    let spared = spared_kind_rights(ctx, &undoing);
    let mine = own_entry(ctx, &undoing.entry.written);
    let reverse = undo_lines_in(records, ctx, db, &place, &undoing, &lines, &mut conflicts, spared, mine).await?;
    require_delete_right(records, ctx, db, &undoing, &reverse).await?;
    if reverse.is_empty() {
        return Err(nothing_undone(&conflicts));
    }
    for line in &reverse {
        ctx.activity.change(line.clone());
    }
    if undoing.tools.iter().filter_map(|name| records.tool(name)).any(|tool| tool.includes(COPY_OVERRIDE)) {
        let settings = reverse.iter().filter_map(|line| copied_setting(&place, line));
        refuse_locked_copies(ctx, &reverse.iter().cloned().chain(settings).collect::<Vec<_>>()).await?;
    }
    check_after_undo(records, ctx, &place, &reverse).await?;
    ctx.activity.undo_of(&entry_id)?;
    Ok(Step::Done(json!({ "entryId": ctx.activity.entry_id(), "undoOf": entry_id, "conflicts": conflicts_out(&conflicts) })))
}

async fn undo_at_account(records: &Records, ctx: &Ctx, db: &Db, entry_id: &str, asked: bool) -> Result<Step, Error> {
    let account_id = ctx.tenant.account_id.clone();
    let found = one(db, &format!("{UNDO_SELECT}{IN_SCOPE}"), &[text(entry_id)]).await?;
    let Some(entry) = found.as_ref().map(undone_entry) else { return Err(not_found().into()) };
    if entry.sub_account_id.is_some() {
        return Err(invalid("entryId", "This change was made in a Sub-account; undo it in that Sub-account.").into());
    }
    let outside = one(db, "SELECT activity_log_lines_outside_scope($1) AS outside", &[text(&entry.written.id)]).await?;
    if outside.map(|r| r.value("outside")) != Some(Value::Bool(false)) {
        return Err(not_found().into());
    }
    refuse_not_undoable(records, ctx, db, None, &entry).await?;
    if ctx.not_by_a_person() && !ctx.approved {
        return Err(NeedsPerson {
            kind: SensitiveKind::KeysPermissionsPayments,
            message: "Undoing a change to the Account's settings needs a person's approval.".to_owned(),
            count: None,
            cost: None,
            later: false,
        }
        .into());
    }
    let undoing = require_change_rights(records, ctx, db, entry).await?;
    let entry_id = undoing.entry.written.id.clone();
    lock_key(db, &["activity-log.undo", &account_id, &entry_id]).await?;
    let undone_by = one(db, "SELECT id FROM activity_log WHERE account_id = tenancy.account_id() AND undo_of = $1", &[text(&entry_id)]).await?;
    if let Some(row) = undone_by {
        return Ok(Step::Done(kept(ctx, json!({ "entryId": row.string("id"), "undoOf": entry_id, "conflicts": [] }))));
    }
    let left = left_by_undo(records, &undoing);
    let written = select_lines(db, &undoing.entry, IN_SCOPE, &left).await?;
    let places: Vec<String> = written.iter().filter_map(|line| line.sub_account_id.clone()).collect::<IndexSet<_>>().into_iter().collect();
    let trashed: HashSet<String> = if places.is_empty() {
        HashSet::new()
    } else {
        rows(db, "SELECT s::text AS id FROM unnest($1::uuid[]) AS s WHERE NOT tenancy.sub_account_live(tenancy.account_id(), s)", &[Param::array(&places)])
            .await?
            .iter()
            .map(|r| r.string("id"))
            .collect()
    };
    let in_trash = |line: &LineRow| line.sub_account_id.as_ref().is_some_and(|sub| line.record_id != *sub && trashed.contains(sub));
    let lines: Vec<LineRow> = written.iter().filter(|l| !in_trash(l)).cloned().collect();
    let targets = records.undo_targets();
    let by_account = |line: &LineRow| {
        targets.get(&line.record_kind).is_some_and(|t| t.account().is_some()) && !is_state_snapshot(&line.after) && !is_state_snapshot(&line.before) && object_table(&line.record_kind).is_none()
    };
    let mut in_sub_accounts: Ordered<String, Vec<LineRow>> = Ordered::new();
    for line in &lines {
        let Some(sub) = &line.sub_account_id else { continue };
        if by_account(line) {
            continue;
        }
        in_sub_accounts.or_insert_with(sub.clone(), Vec::new).push(line.clone());
    }
    let own_lines: Vec<LineRow> = lines.iter().filter(|l| l.sub_account_id.is_none() || by_account(l)).cloned().collect();
    let writing = writing_of_entry(ctx, db, &undoing.entry.written, &kinds_of(&lines)).await?;
    let at_account: Vec<LineRow> = own_lines.iter().filter(|l| l.sub_account_id.is_none()).cloned().collect();
    if !unreadable(records, ctx, db, None, &logged_of(&at_account, &writing), &mut SightCache::default()).await?.is_empty() {
        return Err(not_found().into());
    }
    let spared = spared_kind_rights(ctx, &undoing);
    let mut back_from_account: Ordered<String, Vec<LineRow>> = Ordered::new();
    for line in &own_lines {
        if let Some(sub) = &line.sub_account_id {
            back_from_account.or_insert_with(sub.clone(), Vec::new).push(line.clone());
        }
    }
    for (sub, group) in back_from_account.iter() {
        let place = Place::new(sub.clone(), account_id.clone());
        require_sight(records, &context_in(ctx, &place).await?, db, &place, group, &writing, &undoing).await?;
    }
    let mut latest: Ordered<String, LineRow> = Ordered::new();
    let mut firsts: Ordered<String, LineRow> = Ordered::new();
    for line in &own_lines {
        latest.insert(key_of(line), line.clone());
        firsts.or_insert_with(key_of(line), || line.clone());
    }
    let me = acting_user(&ctx.tenant);
    let owned_by_me = |target: &Arc<dyn RecordUndoTarget>, line: &LineRow| {
        let first = firsts.get(&key_of(line)).map_or(Value::Null, |f| f.before.clone());
        me.is_some() && [&first, &line.before, &line.after].into_iter().any(|state| !state.is_null() && target.owner_of(state).flatten() == me)
    };
    let mut chosen: Ordered<String, Arc<dyn RecordUndoTarget>> = Ordered::new();
    for line in latest.values() {
        let Some(target) = targets.get(&line.record_kind) else { continue };
        let Some((module, action)) = target.account() else { continue };
        if !by_account(line) {
            continue;
        }
        if !owned_by_me(target, line) && !account_role_allows(db, &ctx.tenant, &module, action).await? {
            return Err(forbidden(format!("Undoing this change needs the right to {} in {module}.", action.as_str()), None).into());
        }
        require_owner_for(ctx, db, target, None).await?;
        chosen.insert(line.record_kind.clone(), target.clone());
    }
    let mut there: HashMap<String, Ctx> = HashMap::new();
    for (sub, group) in in_sub_accounts.iter() {
        let place = Place::new(sub.clone(), account_id.clone());
        let in_place = context_in(ctx, &place).await?;
        there.insert(sub.clone(), in_place.clone());
        if !may_do(ctx, &place, "contacts", RoleAction::Edit).await? {
            return Err(forbidden("Undoing this change needs the right to edit in every Sub-account it changed.", None).into());
        }
        require_sight(records, &in_place, db, &place, group, &writing, &undoing).await?;
        if !ahead_of(db, &place, &leaving_with(db, &place, group).await?, ctx.now()).await?.is_empty() {
            return Err(invalid("entryId", "This would delete a Contact who has an appointment still to come. Delete the Contact in its Sub-account, where you choose what happens to the appointment. Nothing was undone.").into());
        }
    }
    if !asked {
        let mut items: Vec<Asked> = Vec::new();
        for (sub, group) in in_sub_accounts.iter() {
            for line in group {
                items.push(Asked { line: line.clone(), place: Place::new(sub.clone(), account_id.clone()), at: Some(there.get(sub).cloned().unwrap_or_else(|| ctx.clone())) });
            }
        }
        for line in latest.values().filter(|l| chosen.contains_key(&l.record_kind)) {
            items.push(Asked { line: line.clone(), place: undo_place(&account_id, line.sub_account_id.as_deref()), at: None });
        }
        if ask_providers(records, ctx, db, &undoing, items).await? {
            return Ok(Step::Again(true));
        }
    }
    let mut conflicts: Vec<Conflict> = Vec::new();
    let mut conflicted = HashSet::new();
    for line in written.iter().filter(|l| in_trash(l)) {
        if conflicted.insert(&line.record_id) {
            conflicts.push(conflict(&line.record_id, "Its Sub-account is in the trash, so it stays as it is; restore the Sub-account and undo this there."));
        }
    }
    let mut reverse: Vec<ChangeLine> = Vec::new();
    let mut back_at_account: Ordered<String, Vec<UndoItem>> = Ordered::new();
    let mine = own_entry(ctx, &undoing.entry.written);
    for (sub, group) in in_sub_accounts.iter() {
        let place = Place::new(sub.clone(), account_id.clone());
        let at = there.get(sub).cloned().unwrap_or_else(|| ctx.clone());
        let back = undo_lines_in(records, &at, db, &place, &undoing, group, &mut conflicts, spared, mine).await?;
        check_after_undo(records, &at, &place, &back).await?;
        reverse.extend(back);
    }
    for line in last_changed_first(&latest) {
        let Some(target) = chosen.get(&line.record_kind) else {
            conflicts.push(conflict(&line.record_id, "There is no Undo for this at Account scope, so it stays as it is."));
            continue;
        };
        let at = undo_place(&account_id, line.sub_account_id.as_deref());
        target.may_undo(ctx, &at, &line.record_id).await?;
        let version = target.lock_version(db, &at, &line.record_id).await?;
        if !unchanged(db, &line, version, target.history_kinds()).await? {
            conflicts.push(conflict(&line.record_id, "It was edited since."));
            continue;
        }
        let before = firsts.get(&key_of(&line)).map_or(Value::Null, |f| f.before.clone());
        let restored = target.restore(db, &at, &line.record_id, &before, None, Some(ctx)).await?;
        let (put_before, put_after) = match restored.put {
            Some(put) => (put.before, put.after),
            None => (object_of(&line.after), object_of(&before)),
        };
        let mut change = ChangeLine::new(&line.record_kind, &line.record_id, put_before, put_after, version, restored.version);
        change.sub_account = CorePlace::of(line.sub_account_id.clone());
        reverse.push(change);
        for mut also in restored.also_changed.unwrap_or_default() {
            if !matches!(also.sub_account, CorePlace::SubAccount(_)) {
                also.sub_account = CorePlace::of(line.sub_account_id.clone());
            }
            reverse.push(also);
        }
        back_at_account.or_insert_with(line.record_kind.clone(), Vec::new).push(UndoItem { record_id: line.record_id.clone(), state: Value::Null, was: Some(line.after.clone()) });
    }
    require_delete_right(records, ctx, db, &undoing, &reverse).await?;
    if reverse.is_empty() {
        return Err(nothing_undone(&conflicts));
    }
    for line in reverse {
        ctx.activity.change(line);
    }
    let at = undo_place(&account_id, None);
    for (kind, items) in back_at_account {
        if let Some(target) = targets.get(&kind) {
            target.after_undo(ctx, &at, &items).await?;
        }
    }
    ctx.activity.undo_of(&entry_id)?;
    Ok(Step::Done(json!({ "entryId": ctx.activity.entry_id(), "undoOf": entry_id, "conflicts": conflicts_out(&conflicts) })))
}

async fn undo(records: Arc<Records>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let entry_id = input.get("entryId").and_then(Value::as_str).unwrap_or("").to_owned();
    let mut asked = false;
    loop {
        match undo_step(&records, &ctx, &entry_id, asked, &input).await? {
            Step::Again(now) => asked = now,
            Step::Done(out) => return Ok(out),
        }
    }
}

pub fn activity_tools(records: Arc<Records>) -> Vec<Tool> {
    let undoes = records.clone();
    let checks = records.clone();
    let check = record_tool(Tool {
        name: CHECK_UNDONE,
        title: "Check what an undo put back",
        description: "The part of activity-log.undo at Account scope that checks one Sub-account after its lines are back.",
        input: z::object([("items", z::array(z::object([("recordKind", z::string()), ("recordId", z::string()), ("was", z::unknown())])))]),
        output: z::object([]),
        tables: UNDO_TABLES.to_vec(),
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        scope: ToolScope::SubAccount,
        permission: Permission { module: "contacts", action: RoleAction::Edit },
        nested_in: Some(vec!["activity-log.undo"]),
        examples: vec![json!({ "items": [{ "recordKind": "contact", "recordId": EXAMPLE_ID, "was": null }] })],
        handler: handler(move |input, ctx| check_undone(checks.clone(), input, ctx)),
        ..Tool::default()
    });
    let undo = record_tool(Tool {
        name: "activity-log.undo",
        title: "Undo a change",
        description: "Undoes one Activity log entry as a new entry. Objects edited since are left as they are and listed as conflicts. Sends, exports and erasures cannot be undone. An entry is undone at most once: undoing it again answers the undo that did it. One that would take away a Contact with coming appointments is refused, naming them, until appointments says what happens to them.",
        input: z::object([("entryId", z::guid()), ("appointments", ahead_choice()), ("appointmentsShown", ahead_shown())]),
        output: z::object([("entryId", ID.clone()), ("undoOf", z::guid()), ("conflicts", z::array(z::object([("recordId", z::guid()), ("reason", z::string())])))]),
        tables: UNDO_TABLES.to_vec(),
        action_class: ActionClass::Reversible,
        undo: UndoRule::by("activity-log.undo"),
        calls: Some(Calls::Only(vec!["calendars.bookings.cancel", "payments.payments.get"])),
        includes: vec![CHECK_UNDONE],
        scope: ToolScope::Either,
        permission: Permission { module: "contacts", action: RoleAction::Edit },
        examples: vec![json!({ "entryId": EXAMPLE_ID })],
        handler: handler(move |input, ctx| undo(undoes.clone(), input, ctx)),
        ..Tool::default()
    });
    let list = record_tool(Tool {
        name: "activity-log.list",
        title: "Read the Activity log",
        description: "Who changed what and when, newest first, for one Record or object or the whole Sub-account, optionally only one principal's (principal), one action or module's, or a period (from, to). From Account scope, the Account's own entries, or with wholeAccount those of every Sub-account in reach too. A Record's own history includes its notes, files, invoices and documents, and needs view of it; the whole log needs manage-settings in Settings. Values of fields the caller's Role hides are left out.",
        input: list_input_schema(),
        output: z::object([("entries", z::array(activity_entry())), ("cursor", z::string().nullable())]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        scope: ToolScope::Either,
        permission: Permission { module: "contacts", action: RoleAction::View },
        any_role: true,
        examples: vec![json!({ "recordId": EXAMPLE_ID })],
        handler: handler(move |input, ctx| list(records.clone(), input, ctx)),
        ..Tool::default()
    });
    vec![undo, check, list]
}
