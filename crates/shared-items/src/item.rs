// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use madops_base::context::{BusinessEventInput, Ctx, Place as LinePlace};
use madops_base::error::{Error, ErrorCode, NeedsPerson};
use madops_base::ids::new_id;
use madops_base::js::js_keys;
use madops_base::json::{JsonObject, iso_ms};
use madops_base::kit::{AGENT_BULK_LIMIT, not_by_a_person};
use madops_base::record::{call_reach, db_of, forbidden, invalid, not_found};
use madops_base::seams::copying::{BindingNeed, CUSTOM_VALUE_NAMES, Change, PERMISSION_KINDS, Placement, SetupCaller, SetupError, SetupKind, caller_in, ids_in, moved, part_prints, reason_of, setup_kind};
use madops_base::seams::engine::{JobPermission, StartJob, start_job};
use madops_base::shared::js::trim;
use madops_base::tool::SensitiveKind;
use serde_json::{Map, Value, json};

use crate::store::{
    BindingValue, CopyRow, ItemRow, PushResult, PushRow, copies_of_objects, definition_of, for_adapter, latest_held_back, load_copies, load_item, log_copy, log_item, log_push, reach, save_copy,
    save_item, save_push, with_job,
};

pub async fn live_item(ctx: &Ctx, id: &str, lock: bool) -> Result<ItemRow, Error> {
    match load_item(db_of(ctx)?, id, lock).await? {
        Some(item) => Ok(item),
        None => Err(not_found().into()),
    }
}

pub fn copy_out(item: &ItemRow, copy: &CopyRow) -> Value {
    json!({
        "subAccountId": copy.sub_account_id,
        "objectId": copy.object_id,
        "version": copy.version,
        "state": if copy.state == "overridden" { "overridden" } else { "following" },
        "readOnly": item.locked,
        "enabled": copy.enabled,
        "switchedOff": copy.placed.contains_key(STAYS_OFF),
        "whyOff": why_off(copy),
        "bindings": copy.bindings,
    })
}

pub async fn reaches_saved(ctx: &Ctx, item: &ItemRow) -> Result<bool, Error> {
    let reach = call_reach(db_of(ctx)?).await?;
    Ok(match item.saved_sub_account() {
        None => reach.whole,
        Some(sub) => reach.has(&sub),
    })
}

pub async fn require_saved_in_reach(ctx: &Ctx, item: &ItemRow, doing: &str) -> Result<(), Error> {
    if reaches_saved(ctx, item).await? {
        return Ok(());
    }
    let place = if item.saved.is_null() {
        "has no Sub-account it was saved from, so only someone who reaches every Sub-account"
    } else {
        "was saved from a Sub-account outside your reach, so only someone who reaches it"
    };
    Err(forbidden(format!("{} {place} can {doing}.", item.name), Some("Ask someone who reaches it, such as the Account's Owner.")).into())
}

pub fn saving(item: &ItemRow, copy: &CopyRow, latest: Option<&JsonObject>, held_back: bool) -> (i64, Vec<BindingValue>) {
    let own = (copy.version, copy.bindings.clone());
    let kind = setup_kind(&item.kind).filter(|_| copy.version < item.version && !held_back);
    let (Some(kind), Some(latest)) = (kind, latest) else { return own };
    let mut next = bindings_for(&kind.bindings_of(latest), &Chosen::new(), &copy.bindings);
    next.retain(|b| b.kind != CUSTOM_VALUE);
    if copy.state == "following" && !copy.bindings.iter().filter(|b| b.kind != CUSTOM_VALUE).chain(&next).any(|b| b.value.is_none()) {
        return own;
    }
    next.extend(own.1.into_iter().filter(|b| b.kind == CUSTOM_VALUE));
    (item.version, next)
}

pub async fn item_out(ctx: &Ctx, item: &ItemRow) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let copies = load_copies(db, &item.id, false, false).await?;
    let definition = if reaches_saved(ctx, item).await? { Some(definition_of(db, item, None).await?) } else { None };
    let held_back = latest_held_back(db, item).await?;
    let shown = |copy: &CopyRow| copy_out(item, &CopyRow { bindings: saving(item, copy, definition.as_ref(), held_back).1, ..copy.clone() });
    let copies: Vec<_> = copies.iter().map(shown).collect();
    Ok(json!({
        "id": item.id,
        "kind": item.kind,
        "name": item.name,
        "version": item.version,
        "definition": definition,
        "locked": item.locked,
        "saved": item.saved,
        "copies": copies,
    }))
}

pub async fn require_reach(ctx: &Ctx, sub_account_ids: &[String]) -> Result<(), Error> {
    let in_reach = reach(db_of(ctx)?, false).await?;
    if sub_account_ids.iter().any(|id| !in_reach.contains(id)) {
        return Err(not_found().into());
    }
    Ok(())
}

pub fn ask_for_bulk_push(ctx: &Ctx, name: &str, sub_account_ids: &[String]) -> Result<(), Error> {
    if sub_account_ids.len() <= AGENT_BULK_LIMIT {
        return Ok(());
    }
    if !not_by_a_person(ctx) || ctx.approved {
        return Ok(());
    }
    let mut sorted = sub_account_ids.to_vec();
    sorted.sort();
    Err(NeedsPerson {
        kind: SensitiveKind::BulkSend,
        message: format!(
            "Pushing {name} to {} Sub-accounts, more than {AGENT_BULK_LIMIT}, is a bulk change, so a person must approve it. The Sub-accounts: {}.",
            sub_account_ids.len(),
            sorted.join(", ")
        ),
        count: Some(sub_account_ids.len() as u64),
        cost: None,
        later: false,
    }
    .into())
}

pub fn ask_for_permission_kinds(ctx: &Ctx, kind: &str, what: &str) -> Result<(), Error> {
    if !PERMISSION_KINDS.contains(&kind) {
        return Ok(());
    }
    if !not_by_a_person(ctx) || ctx.approved {
        return Ok(());
    }
    Err(NeedsPerson { kind: SensitiveKind::KeysPermissionsPayments, message: format!("{what} changes permissions, so a person must approve it."), count: None, cost: None, later: false }.into())
}

pub type Chosen = Map<String, Value>;

fn unasked(needs: &[BindingNeed], chosen: &Chosen) -> Option<Failure> {
    let names: Vec<&str> = chosen.keys().map(String::as_str).filter(|name| !needs.iter().any(|n| n.name == *name)).collect();
    if names.is_empty() {
        return None;
    }
    let asked: Vec<&str> = needs.iter().filter(|n| n.kind.as_str() != CUSTOM_VALUE).map(|n| n.name.as_str()).collect();
    let asked = if asked.is_empty() { "nothing".to_owned() } else { asked.join(", ") };
    Some(Failure::invalid(format!("This version doesn't ask for {}. It asks for: {asked}.", names.join(", "))))
}

pub fn bindings_for(needs: &[BindingNeed], chosen: &Chosen, before: &[BindingValue]) -> Vec<BindingValue> {
    needs
        .iter()
        .map(|n| BindingValue {
            name: n.name.clone(),
            kind: n.kind.as_str().to_owned(),
            value: match chosen.get(&n.name).and_then(Value::as_str) {
                Some(value) => Some(value.to_owned()),
                None => before.iter().find(|b| b.name == n.name).and_then(|b| b.value.clone()),
            },
        })
        .collect()
}

const CUSTOM_VALUE: &str = "custom-value";

async fn own_custom_values(caller: &SetupCaller, bindings: &mut [BindingValue]) -> Result<(), SetupError> {
    if !bindings.iter().any(|b| b.kind == CUSTOM_VALUE) {
        return Ok(());
    }
    let Some(kind) = setup_kind(CUSTOM_VALUE) else { return Ok(()) };
    let own = kind.list(caller).await?;
    for binding in bindings.iter_mut().filter(|b| b.kind == CUSTOM_VALUE) {
        binding.value = own.iter().find(|v| same_name(&v.name, &binding.name)).map(|v| v.id.clone());
    }
    Ok(())
}

fn lacks_custom_value(copy: &CopyRow) -> bool {
    copy.bindings.iter().any(|b| b.kind == CUSTOM_VALUE && b.value.is_none())
}

pub fn up_to_date(copy: &CopyRow, version: i64) -> bool {
    copy.version == version && !lacks_custom_value(copy)
}

pub async fn version_to_copy(ctx: &Ctx, item: &ItemRow, version: Option<i64>) -> Result<JsonObject, Error> {
    let definition = for_adapter(item, &definition_of(db_of(ctx)?, item, version).await?);
    Ok(match (setup_kind(&item.kind), item.saved_sub_account()) {
        (Some(kind), Some(from)) => kind.portable(&caller_in(ctx, &from, false), definition).await?,
        _ => definition,
    })
}

pub async fn wanted_in(ctx: &Ctx, item: &ItemRow, kind: &dyn SetupKind, sub_account_id: &str, version: i64) -> Result<JsonObject, Error> {
    let definition = version_to_copy(ctx, item, Some(version)).await?;
    Ok(match kind.fitted(&caller_in(ctx, sub_account_id, false), &definition).await {
        Ok((fitted, _)) => fitted,
        Err(_) => definition,
    })
}

fn bound_of(bindings: &[BindingValue]) -> BTreeMap<String, String> {
    bindings.iter().filter_map(|b| b.value.as_ref().map(|v| (b.name.clone(), v.clone()))).collect()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub code: ErrorCode,
    pub message: String,
    pub refused_by: Option<String>,
}

impl Failure {
    pub fn invalid(message: impl Into<String>) -> Self {
        Self { code: ErrorCode::InvalidInput, message: message.into(), refused_by: None }
    }

    pub fn to_json(&self) -> Value {
        json!({ "code": self.code.as_str(), "message": self.message })
    }
}

pub fn failure_of(error: SetupError) -> Result<Failure, Error> {
    match error {
        SetupError::Error(Error::Tool(error)) => Err(Error::Tool(error)),
        SetupError::Failed(failed) if failed.error.code == ErrorCode::UnknownTool => Ok(Failure::invalid(reason_of(&SetupError::Failed(failed)))),
        SetupError::Failed(failed) => Ok(Failure { code: failed.error.code, message: failed.error.message, refused_by: Some(failed.tool) }),
        SetupError::Error(other) => Ok(Failure::invalid(other.to_string())),
    }
}

fn same_name(a: &str, b: &str) -> bool {
    madops_base::shared::js::trim(a).to_lowercase() == madops_base::shared::js::trim(b).to_lowercase()
}

pub async fn clash_in(ctx: &Ctx, item: &ItemRow, sub_account_id: &str, except: Option<&str>) -> Result<Value, Error> {
    let Some(kind) = setup_kind(&item.kind) else { return Ok(Value::Null) };
    if kind.card_only() {
        return Ok(Value::Null);
    }
    match kind.list(&caller_in(ctx, sub_account_id, false)).await {
        Ok(listed) => Ok(listed
            .iter()
            .find(|l| Some(l.id.as_str()) != except && same_name(&l.name, &item.name))
            .map_or(Value::Null, |l| json!({ "id": l.id, "name": l.name }))),
        Err(error) => {
            failure_of(error)?;
            Ok(Value::Null)
        }
    }
}

fn parts_of(parts: &JsonObject) -> BTreeMap<String, String> {
    parts.iter().map(|(k, v)| (k.clone(), v.as_str().map_or_else(|| v.to_string(), str::to_owned))).collect()
}

fn object_of(map: &BTreeMap<String, String>) -> JsonObject {
    map.iter().map(|(k, v)| (k.clone(), Value::String(v.clone()))).collect()
}

pub async fn make_copy(ctx: &Ctx, item: &ItemRow, def: &JsonObject, sub_account_id: &str, chosen: &Chosen, before: Option<&CopyRow>) -> Result<Result<CopyRow, Failure>, Error> {
    let Some(kind) = setup_kind(&item.kind) else {
        return Ok(Err(Failure::invalid(format!("No module here makes {}s yet, so this item cannot be linked yet.", item.kind))));
    };
    let needs = kind.bindings_of(def);
    if let Some(failure) = unasked(&needs, chosen) {
        return Ok(Err(failure));
    }
    let mut bindings = bindings_for(&needs, chosen, &[]);
    if let Err(error) = own_custom_values(&caller_in(ctx, sub_account_id, kind.own_right()), &mut bindings).await {
        return Ok(Err(failure_of(error)?));
    }
    if kind.card_only() {
        return Ok(Ok(card_copy(ctx, item, sub_account_id, bindings, before).await?));
    }
    match placed_copy(ctx, item, &kind, def, sub_account_id, bindings, before).await {
        Ok(copy) => Ok(Ok(copy)),
        Err(error) => Ok(Err(failure_of(error)?)),
    }
}

async fn placed_copy(
    ctx: &Ctx,
    item: &ItemRow,
    kind: &Arc<dyn SetupKind>,
    def: &JsonObject,
    sub_account_id: &str,
    bindings: Vec<BindingValue>,
    before: Option<&CopyRow>,
) -> Result<CopyRow, SetupError> {
    let lands_on = kind.lands_on(sub_account_id, def);
    let caller = caller_in(ctx, sub_account_id, kind.own_right());
    let at = Placement { ids: BTreeMap::new(), bound: bound_of(&bindings), parts: BTreeMap::new(), live: Some(true) };
    let made = kind.create(&caller, &item.name, def, &at).await?;
    if let Some(lands_on) = lands_on {
        release_object(ctx, item, sub_account_id, &lands_on).await?;
    }
    let mut placed = prints_of(kind, &caller, &made.id).await;
    let enabled = made.enabled && bindings.iter().all(|b| b.value.is_some() || b.kind == CUSTOM_VALUE);
    keep_needs(&mut placed, enabled, made.warnings);
    let copy = save_copy(
        db_of(ctx)?,
        &CopyRow {
            id: before.map_or_else(new_id, |b| b.id.clone()),
            sub_account_id: sub_account_id.to_owned(),
            item_id: item.id.clone(),
            object_id: made.id.clone(),
            version: item.version,
            state: "following".to_owned(),
            bindings,
            parts: object_of(&made.parts),
            enabled,
            placed,
            note: None,
            row_version: 0,
        },
    )
    .await?;
    log_copy(ctx, before, &copy);
    Ok(copy)
}

async fn card_copy(ctx: &Ctx, item: &ItemRow, sub_account_id: &str, bindings: Vec<BindingValue>, before: Option<&CopyRow>) -> Result<CopyRow, Error> {
    let copy = save_copy(
        db_of(ctx)?,
        &CopyRow {
            id: before.map_or_else(new_id, |b| b.id.clone()),
            sub_account_id: sub_account_id.to_owned(),
            item_id: item.id.clone(),
            object_id: before.map_or_else(new_id, |b| b.object_id.clone()),
            version: item.version,
            state: "following".to_owned(),
            bindings,
            parts: JsonObject::new(),
            enabled: true,
            placed: JsonObject::new(),
            note: None,
            row_version: 0,
        },
    )
    .await?;
    log_copy(ctx, before, &copy);
    Ok(copy)
}

async fn release_object(ctx: &Ctx, item: &ItemRow, sub_account_id: &str, object_id: &str) -> Result<(), Error> {
    let db = db_of(ctx)?;
    let held = copies_of_objects(db, sub_account_id, &[object_id.to_owned()], true, true).await?;
    for found in held {
        let copy = found.copy;
        if copy.item_id == item.id {
            continue;
        }
        let unlinked = save_copy(db, &CopyRow { state: "unlinked".to_owned(), ..copy.clone() }).await?;
        log_copy(ctx, Some(&copy), &unlinked);
        let other = load_item(db, &copy.item_id, true).await?;
        if let Some(other) = other {
            if other.linked.iter().any(|s| s == sub_account_id) {
                let next = save_item(db, &ItemRow { linked: other.linked.iter().filter(|s| *s != sub_account_id).cloned().collect(), ..other.clone() }).await?;
                log_item(ctx, Some(&other), &next);
            }
        }
    }
    Ok(())
}

const STAYS_OFF: &str = "switchedOff";

const NEEDS: &str = "needs";

pub fn why_off(copy: &CopyRow) -> Option<String> {
    if copy.placed.contains_key(STAYS_OFF) {
        return Some("It is switched off there, so it stays off.".to_owned());
    }
    copy.placed.get(NEEDS).and_then(Value::as_str).map(str::to_owned)
}

fn keep_needs(placed: &mut JsonObject, enabled: bool, warnings: Option<Vec<String>>) {
    if let Some(warnings) = warnings.filter(|_| !enabled) {
        placed.insert(NEEDS.to_owned(), Value::String(warnings.join(" ")));
    }
}

async fn prints_of(kind: &Arc<dyn SetupKind>, caller: &SetupCaller, object_id: &str) -> JsonObject {
    if !kind.part_overrides() && kind.kind() != "pipeline" {
        return JsonObject::new();
    }
    match kind.export(caller, object_id).await {
        Ok(exported) => object_of(&part_prints(&exported.definition)),
        Err(_) => JsonObject::new(),
    }
}

pub fn copy_differences(kind: &dyn SetupKind, copy: &CopyRow, current: &JsonObject, wanted: &JsonObject, version: i64) -> Vec<Change> {
    if kind.kind() != "pipeline" {
        return kind.differences(current, wanted);
    }
    if version == copy.version && let Some(placed) = copy.placed.get("stages").and_then(Value::as_str) {
        return if part_prints(current).get("stages").is_some_and(|print| print == placed) { Vec::new() } else { kind.differences(current, wanted) };
    }
    let mut stages = Vec::new();
    for (i, stage) in wanted.get("stages").and_then(Value::as_array).into_iter().flatten().enumerate() {
        let key = stage["key"].as_str().map(str::to_owned).unwrap_or_else(|| format!("stage-{}", i + 1));
        let mut expected = json!({
            "key": copy.parts.get(&key).and_then(Value::as_str).unwrap_or(&key),
            "name": stage["name"].as_str().map(trim),
            "color": stage["color"].as_str().map(trim),
            "inReports": stage["inReports"] != false,
        });
        if stage["probability"].is_number() {
            expected["probability"] = stage["probability"].clone();
        }
        if stage["won"] == true {
            expected["won"] = json!(true);
        }
        stages.push(expected);
    }
    kind.differences(current, &JsonObject::from_iter([("stages".into(), Value::Array(stages))]))
}

async fn own_parts(kind: &Arc<dyn SetupKind>, caller: &SetupCaller, copy: &CopyRow) -> Result<(Vec<String>, JsonObject), SetupError> {
    if !kind.part_overrides() || copy.placed.is_empty() {
        return Ok((Vec::new(), JsonObject::new()));
    }
    let now = match kind.export(caller, &copy.object_id).await {
        Ok(exported) => exported.definition,
        Err(SetupError::Error(Error::Tool(error))) => return Err(SetupError::Error(Error::Tool(error))),
        Err(error) => return Err(Error::other(format!("Its copy could not be read, so nothing was changed: {}", reason_of(&error))).into()),
    };
    let prints = part_prints(&now);
    let keys: Vec<String> = js_keys(&copy.placed)
        .into_iter()
        .filter(|k| now.contains_key(k.as_str()) && prints.get(k.as_str()).map(|p| Value::String(p.clone())).as_ref() != copy.placed.get(k.as_str()))
        .cloned()
        .collect();
    let mut values = JsonObject::new();
    for k in &keys {
        if let Some(value) = now.get(k) {
            values.insert(k.clone(), value.clone());
        }
    }
    Ok((keys, values))
}

#[allow(clippy::too_many_arguments)]
pub async fn place_version(ctx: &Ctx, item: &ItemRow, copy: &CopyRow, version: i64, state: Option<&str>, chosen: &Chosen, keep_own: bool) -> Result<Result<CopyRow, Failure>, Error> {
    let state = state.unwrap_or(&copy.state).to_owned();
    let Some(kind) = setup_kind(&item.kind) else {
        return Ok(Err(Failure::invalid(format!("No module here changes {}s yet.", item.kind))));
    };
    let db = db_of(ctx)?;
    let def = version_to_copy(ctx, item, Some(version)).await?;
    let needs = kind.bindings_of(&def);
    if let Some(failure) = unasked(&needs, chosen) {
        return Ok(Err(failure));
    }
    let mut bindings = bindings_for(&needs, chosen, &copy.bindings);
    if let Err(error) = own_custom_values(&caller_in(ctx, &copy.sub_account_id, kind.own_right()), &mut bindings).await {
        return Ok(Err(failure_of(error)?));
    }
    let missing: Vec<String> = bindings.iter().filter(|b| b.value.is_none() && b.kind != CUSTOM_VALUE).map(|b| format!("{} (a {})", b.name, b.kind)).collect();
    if !missing.is_empty() {
        return Ok(Err(Failure::invalid(format!("A binding is missing: choose {} in this Sub-account first.", missing.join(", ")))));
    }
    if kind.card_only() || (item.kind == "pipeline" && copy.state == "unlinked" && copy.version == version) {
        let next = save_copy(db, &CopyRow { state, version, bindings, ..copy.clone() }).await?;
        log_copy(ctx, Some(copy), &next);
        return Ok(Ok(next));
    }
    match replaced_copy(ctx, item, &kind, copy, def, version, state, bindings, keep_own).await {
        Ok(next) => Ok(Ok(next)),
        Err(error) => Ok(Err(failure_of(error)?)),
    }
}

#[allow(clippy::too_many_arguments)]
async fn replaced_copy(
    ctx: &Ctx,
    item: &ItemRow,
    kind: &Arc<dyn SetupKind>,
    copy: &CopyRow,
    def: JsonObject,
    version: i64,
    state: String,
    bindings: Vec<BindingValue>,
    keep_own: bool,
) -> Result<CopyRow, SetupError> {
    let caller = caller_in(ctx, &copy.sub_account_id, kind.own_right());
    let (own_keys, own_values) = if keep_own { own_parts(kind, &caller, copy).await? } else { (Vec::new(), JsonObject::new()) };
    let mut wanted = def;
    for (k, v) in own_values {
        wanted.insert(k, v);
    }
    let off = kind.switched_off(&caller, &copy.object_id, copy.enabled || copy.placed.contains_key(STAYS_OFF)).await?;
    let at = Placement { ids: BTreeMap::new(), bound: bound_of(&bindings), parts: parts_of(&copy.parts), live: Some(!off) };
    let made = kind.replace(&caller, &copy.object_id, &item.name, &wanted, &at).await?;
    let mut placed = prints_of(kind, &caller, &made.id).await;
    for k in own_keys {
        let kept = copy.placed.get(&k).cloned().unwrap_or_else(|| Value::String(String::new()));
        placed.insert(k, kept);
    }
    if off {
        placed.insert(STAYS_OFF.to_owned(), Value::Bool(true));
    }
    keep_needs(&mut placed, made.enabled, made.warnings);
    let next = save_copy(db_of(ctx)?, &CopyRow { state, version, bindings, parts: object_of(&made.parts), enabled: made.enabled && !off, placed, ..copy.clone() }).await?;
    log_copy(ctx, Some(copy), &next);
    Ok(next)
}

pub async fn version_from(ctx: &Ctx, item: &ItemRow, copy: &CopyRow) -> Result<JsonObject, SetupError> {
    let kind = setup_kind(&item.kind).ok_or_else(|| Error::other(format!("No module here shares {}s yet.", item.kind)))?;
    let from = caller_in(ctx, &copy.sub_account_id, false);
    let exported = kind.export(&from, &copy.object_id).await?;
    let keys = parts_of(&copy.parts).into_iter().map(|(key, id)| (id, key.strip_prefix("kb:").unwrap_or(&key).to_owned())).collect();
    let mut next = moved(&kind.taken(&from, exported).await?.definition, &keys);
    let used = ids_in(&next);
    if let Some(Value::Object(names)) = next.get_mut(CUSTOM_VALUE_NAMES) {
        let last = definition_of(db_of(ctx)?, item, None).await?;
        for (id, name) in last.get(CUSTOM_VALUE_NAMES).and_then(Value::as_object).into_iter().flatten().filter(|(id, _)| used.contains(id)) {
            names.entry(id.clone()).or_insert_with(|| name.clone());
        }
    }
    Ok(next)
}

pub async fn follow_from(ctx: &Ctx, item: &ItemRow, copy: &CopyRow) -> Result<(), Error> {
    let Some(kind) = setup_kind(&item.kind) else { return Ok(()) };
    let placed = prints_of(&kind, &caller_in(ctx, &copy.sub_account_id, kind.own_right()), &copy.object_id).await;
    let next = save_copy(db_of(ctx)?, &CopyRow { state: "following".to_owned(), version: item.version, placed, ..copy.clone() }).await?;
    log_copy(ctx, Some(copy), &next);
    Ok(())
}

pub struct Preview {
    pub update: Vec<String>,
    pub skipped: Vec<(String, String)>,
    pub targets: Vec<CopyRow>,
}

pub async fn preview_push(ctx: &Ctx, item: &ItemRow, only: Option<&HashSet<String>>) -> Result<Preview, Error> {
    let db = db_of(ctx)?;
    let in_reach = reach(db, false).await?;
    let copies = load_copies(db, &item.id, false, false).await?;
    let mut out = Preview { update: Vec::new(), skipped: Vec::new(), targets: Vec::new() };
    let mut linked: Vec<String> = Vec::new();
    for sub in item.linked.iter().chain(copies.iter().map(|c| &c.sub_account_id)) {
        if !linked.contains(sub) {
            linked.push(sub.clone());
        }
    }
    linked.sort();
    for sub_account_id in linked {
        if only.is_some_and(|only| !only.contains(&sub_account_id)) {
            continue;
        }
        if !in_reach.contains(&sub_account_id) {
            let reason = if copies.iter().any(|c| c.sub_account_id == sub_account_id) { "in the trash" } else { "outside your reach" };
            out.skipped.push((sub_account_id, reason.to_owned()));
            continue;
        }
        let Some(copy) = copies.iter().find(|c| c.sub_account_id == sub_account_id) else { continue };
        if copy.state == "overridden" {
            out.skipped.push((sub_account_id, "its copy is overridden, so it no longer follows updates".to_owned()));
            continue;
        }
        out.update.push(sub_account_id);
        out.targets.push(copy.clone());
    }
    Ok(out)
}

pub const PUSH_STEP: &str = "shared-items.pushes.step";

pub async fn run_push(ctx: &Ctx, item: &ItemRow, version: i64, preview: &Preview, stage_size: Option<i64>, started_by: &str, new_version: bool) -> Result<PushRow, Error> {
    let mut results: Vec<PushResult> = Vec::new();
    let mut queued: Vec<String> = Vec::new();
    let mut check_first = new_version;
    let result = |sub: &str, status: &str, reason: Option<String>, from: Option<i64>| PushResult { sub_account_id: sub.to_owned(), status: status.to_owned(), reason, from_version: from };
    for copy in &preview.targets {
        if up_to_date(copy, version) {
            results.push(result(&copy.sub_account_id, "skipped", Some(format!("already on version {version}")), Some(copy.version)));
            continue;
        }
        if check_first {
            check_first = false;
            let placed = place_version(ctx, item, copy, version, None, &Chosen::new(), true).await?;
            if let Err(failure) = &placed {
                if let (Some(refused_by), ErrorCode::InvalidInput) = (&failure.refused_by, failure.code) {
                    return Err(invalid("definition", format!("{refused_by} refuses this version, so it was not published: {}", failure.message)).into());
                }
            }
            results.push(match placed {
                Ok(next) => result(&copy.sub_account_id, "updated", why_off(&next), Some(copy.version)),
                Err(failure) => result(&copy.sub_account_id, "failed", Some(failure.message), Some(copy.version)),
            });
            continue;
        }
        results.push(result(&copy.sub_account_id, "pending", None, Some(copy.version)));
        queued.push(copy.sub_account_id.clone());
    }
    for (sub, reason) in &preview.skipped {
        if reason != "outside your reach" {
            results.push(result(sub, "skipped", Some(reason.clone()), None));
        }
    }
    let id = new_id();
    if !queued.is_empty() {
        start_job(
            ctx,
            &StartJob {
                kind: "shared-items.push".to_owned(),
                started_by: started_by.to_owned(),
                permission: JobPermission { module: "shared-items".to_owned(), action: "edit".to_owned() },
                step_tool: PUSH_STEP.to_owned(),
                sub_account_ids: queued.clone(),
                data: None,
                retry_of: None,
                id: Some(id.clone()),
            },
        )
        .await?;
    }
    let push = save_push(
        db_of(ctx)?,
        &PushRow {
            id,
            item_id: item.id.clone(),
            version,
            stage_size: 1.max(stage_size.unwrap_or(preview.targets.len() as i64)),
            status: if queued.is_empty() { "finished" } else { "running" }.to_owned(),
            results,
            entry_id: Some(ctx.activity.entry_id()),
            row_version: 0,
            started_at: iso_ms(ctx.now()),
        },
    )
    .await?;
    log_push(ctx, None, &push);
    Ok(push)
}

pub async fn push_out(ctx: &Ctx, row: PushRow) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let in_reach = reach(db, false).await?;
    let push = with_job(db, row).await?;
    let results: Vec<Value> = push
        .results
        .iter()
        .filter(|r| in_reach.contains(&r.sub_account_id))
        .map(|r| json!({ "subAccountId": r.sub_account_id, "status": r.status, "reason": r.reason }))
        .collect();
    Ok(json!({
        "id": push.id,
        "itemId": push.item_id,
        "version": push.version,
        "status": push.status,
        "stageSize": push.stage_size,
        "results": results,
        "entryId": push.entry_id,
        "startedAt": push.started_at,
    }))
}

pub fn preview_out(p: &Preview) -> Value {
    json!({
        "update": p.update,
        "skipped": p.skipped.iter().map(|(sub, reason)| json!({ "subAccountId": sub, "reason": reason })).collect::<Vec<_>>(),
    })
}

pub fn log_preview(ctx: &Ctx, type_: &str, item: &ItemRow, data: Value) {
    ctx.activity.event(BusinessEventInput {
        type_: type_.to_owned(),
        schema_version: 1,
        sub_account: LinePlace::Account,
        record_kind: Some("shared-item".to_owned()),
        record_id: Some(item.id.clone()),
        data: match data {
            Value::Object(map) => map,
            _ => JsonObject::new(),
        },
    });
}
