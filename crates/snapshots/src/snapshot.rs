// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use madops_base::context::Ctx;
use madops_base::db::{Db, Param};
use madops_base::error::{Error, NeedsPerson};
use madops_base::tool::SensitiveKind;
use madops_base::ids::new_id;
use madops_base::json::{JsonObject, iso_ms};
use madops_base::record::{db_of, forbidden, invalid, not_found};
use madops_base::seams::copying::{
    Exported, Listed, Made, PERMISSION_KINDS, Placement, Ref, SetupCaller, SetupError, caller_in, copy_print, fingerprint, id_key, is_missing_object, is_missing_tool, is_switched_off,
    not_yet_copyable, reason_of, refs_of, refusal_of, setup_kind,
};
use madops_base::seams::engine::{JobItemOutcome, JobItemStatus, JobPermission, JobStatus, JobStepInput, StartJob, finish_job_item, job_step, read_job, start_job};
use madops_base::shared::js::to_lower;
use madops_base::tenant::PrincipalKind;
use madops_base::z::js_trim;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::reach::require_origin;
use crate::schemas::SNAPSHOT_KINDS;
use crate::starters::starter_by_id;
use crate::store::{
    APPLIED_KIND, Applied, JOB_KIND, Job, JobResult, PlacedItem, Snap, SnapLoad, Version, load_applied, load_job, load_results, load_snap, load_version, load_versions, log_row, protected_placed,
    protected_placements, save_applied, save_job, save_result,
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BindingItem {
    pub kind: String,
    pub name: String,
    pub needed_by: Vec<String>,
}

fn tool_error(error: madops_base::error::ToolError) -> SetupError {
    SetupError::Error(Error::Tool(error))
}

pub fn content_of(value: &Value) -> Result<Vec<Exported>, Error> {
    if value.is_null() {
        return Ok(Vec::new());
    }
    serde_json::from_value(value.clone()).map_err(|e| Error::other(format!("a Snapshot version holds content in an unexpected shape: {e}")))
}

pub fn bindings_of(value: &Value) -> Result<Vec<BindingItem>, Error> {
    if value.is_null() {
        return Ok(Vec::new());
    }
    serde_json::from_value(value.clone()).map_err(|e| Error::other(format!("a Snapshot version holds bindings in an unexpected shape: {e}")))
}

pub fn versions_out(versions: &[Version]) -> Vec<Value> {
    versions
        .iter()
        .map(|v| {
            json!({
                "version": v.version,
                "createdAt": v.created_at,
                "fromSubAccountId": v.from_sub_account_id,
                "items": v.items,
                "bindings": v.bindings,
                "counts": v.counts,
            })
        })
        .collect()
}

pub fn snap_value(snap: &Snap, versions: Vec<Value>) -> Value {
    json!({
        "id": snap.id,
        "name": snap.name,
        "latestVersion": snap.latest_version,
        "versions": versions,
        "source": { "kind": snap.source_kind, "name": snap.source_name },
        "protected": snap.protected,
        "deletedAt": snap.deleted_at,
    })
}

pub async fn snap_out(ctx: &Ctx, snap: &Snap) -> Result<Value, Error> {
    let versions = load_versions(db_of(ctx)?, &snap.id, false).await?;
    Ok(snap_value(snap, versions_out(&versions)))
}

pub async fn job_out(ctx: &Ctx, job: &Job) -> Result<Value, Error> {
    let db = db_of(ctx)?;
    let results = load_results(db, &job.id).await?;
    let run = read_job(db, &job.id).await?;
    let merged: Vec<JobResult> = results
        .into_iter()
        .map(|r| {
            let item = if r.status == "pending" { run.as_ref().and_then(|run| run.items.iter().find(|i| i.sub_account_id == r.sub_account_id)) } else { None };
            match item {
                Some(item) if item.status != JobItemStatus::Pending => JobResult { status: item.status.as_str().to_owned(), error: item.reason.clone(), ..r },
                _ => r,
            }
        })
        .collect();
    let status = match &run {
        None => job.status.clone(),
        Some(run) if run.status == JobStatus::Running => "running".to_owned(),
        Some(run) if run.status == JobStatus::Paused => "paused".to_owned(),
        Some(_) if merged.iter().any(|r| r.status == "failed" || r.status == "pending") => "failed".to_owned(),
        Some(_) => "finished".to_owned(),
    };
    Ok(json!({
        "jobId": job.id,
        "kind": job.kind,
        "snapshotId": job.snapshot_id,
        "starterId": job.starter_id,
        "version": job.version,
        "status": status,
        "attempt": job.attempt,
        "results": merged.iter().map(JobResult::out).collect::<Vec<_>>(),
        "entryId": job.entry_id,
        "at": job.at,
    }))
}

pub async fn live_snap(ctx: &Ctx, id: &str, lock: bool) -> Result<Snap, Error> {
    load_snap(db_of(ctx)?, id, SnapLoad { lock, trash: false }).await?.ok_or_else(|| not_found().into())
}

pub fn failure_text(error: SetupError) -> Result<String, Error> {
    match error {
        SetupError::Error(Error::Tool(tool)) => Err(Error::Tool(tool)),
        SetupError::Failed(_) => Ok(reason_of(&error)),
        SetupError::Error(other) => Ok(other.to_string()),
    }
}

pub fn refusal(error: &SetupError) -> Error {
    Error::Tool(refusal_of(error))
}

fn needs_person(kind: SensitiveKind, message: String) -> Error {
    Error::NeedsPerson(NeedsPerson { kind, message, count: None, cost: None, later: false })
}

pub fn ask_for_sensitive_items(ctx: &Ctx, content: &[Exported], what: &str) -> Result<(), Error> {
    if !ctx.not_by_a_person() || ctx.approved {
        return Ok(());
    }
    if content.iter().any(|e| PERMISSION_KINDS.contains(&e.kind.as_str())) {
        return Err(needs_person(SensitiveKind::KeysPermissionsPayments, format!("{what} holds a Role, which changes permissions, so a person must approve it.")));
    }
    for e in content {
        if let Some(asks) = setup_kind(&e.kind).and_then(|k| k.needs_person(&e.definition)) {
            return Err(needs_person(asks.kind, format!("{what} holds {}, which {}, so a person must approve it.", e.name, asks.reason)));
        }
    }
    Ok(())
}

pub struct Captured {
    pub items: Value,
    pub bindings: Value,
    pub counts: Value,
    pub content: Value,
}

pub fn choice_kind(choice: &Value) -> &str {
    choice.get("kind").and_then(Value::as_str).unwrap_or_default()
}

pub fn choice_id(choice: &Value) -> Option<&str> {
    if choice.get("all").is_some() { None } else { choice.get("id").and_then(Value::as_str) }
}

pub fn check_choice(choice: &[Value]) -> Result<(), Error> {
    if choice.is_empty() {
        return Err(invalid("items", "Choose at least one item, or a whole kind, to put in the Snapshot.").into());
    }
    for (n, c) in choice.iter().enumerate() {
        let kind = choice_kind(c);
        if let Some(waits) = not_yet_copyable(kind) {
            return Err(invalid(format!("items.{n}"), format!("{waits} Leave it out for now.")).into());
        }
        if !SNAPSHOT_KINDS.contains(&kind) {
            return Err(invalid(
                format!("items.{n}"),
                format!("\"{kind}\" cannot be copied: a Snapshot holds setup only, never Records, conversations, payments, credentials, connections, phone numbers or domains."),
            )
            .into());
        }
        if setup_kind(kind).is_none() {
            return Err(invalid(format!("items.{n}"), format!("{kind} items cannot be copied yet: no module here ships the tools a Snapshot copies them with.")).into());
        }
    }
    Ok(())
}

const BINDING_PROBES: [(&str, &str, &str); 2] = [("channel-accounts.list", "phone-number", "sending-number"), ("payments.accounts.list", "payment-account", "payment-account")];

fn from_protected(n: usize) -> madops_base::error::ToolError {
    forbidden(
        format!("items.{n} came from a protected Snapshot, so it cannot be put in another Snapshot."),
        Some(&format!("Leave items.{n} out and call again: what a protected Snapshot placed is used here only.")),
    )
}

fn binding_kind(kind: madops_base::seams::copying::BindingKind) -> String {
    kind.as_str().to_owned()
}

fn push_unique(list: &mut Vec<String>, value: &str) {
    if !list.iter().any(|v| v == value) {
        list.push(value.to_owned());
    }
}

fn counts_of(content: &[Exported]) -> Value {
    let mut counts = Map::new();
    for e in content {
        let now = counts.get(&e.kind).and_then(Value::as_i64).unwrap_or(0);
        counts.insert(e.kind.clone(), json!(now + 1));
    }
    Value::Object(counts)
}

fn as_value<T: Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

pub async fn capture(ctx: &Ctx, sub_account_id: &str, choice: &[Value]) -> Result<Captured, Error> {
    let c = caller_in(ctx, sub_account_id, false);
    let shielded = protected_placed(db_of(ctx)?, sub_account_id).await?;
    for (n, ch) in choice.iter().enumerate() {
        if let Some(id) = choice_id(ch) {
            if shielded.contains(id) {
                return Err(from_protected(n).into());
            }
        }
    }
    let mut named: HashMap<String, usize> = HashMap::new();
    for (n, ch) in choice.iter().enumerate() {
        if let Some(id) = choice_id(ch) {
            named.insert(id_key(choice_kind(ch), id), n);
        }
    }
    captured_in(ctx, &c, choice, &shielded, &named).await.map_err(|e| refusal(&e))
}

async fn captured_in(ctx: &Ctx, c: &SetupCaller, choice: &[Value], shielded: &HashSet<String>, named: &HashMap<String, usize>) -> Result<Captured, SetupError> {
    let copied = protected_copies(ctx, c).await?;
    let mut chosen: Vec<Ref> = Vec::new();
    for ch in choice {
        let kind_name = choice_kind(ch);
        let Some(kind) = setup_kind(kind_name) else { continue };
        match choice_id(ch) {
            None => {
                for l in kind.list(c).await? {
                    if !shielded.contains(&l.id) {
                        chosen.push(Ref { kind: kind_name.to_owned(), id: l.id });
                    }
                }
            }
            Some(id) => chosen.push(Ref { kind: kind_name.to_owned(), id: id.to_owned() }),
        }
    }
    let chosen_keys: HashSet<String> = chosen.iter().map(|r| id_key(&r.kind, &r.id)).collect();
    let mut content: Vec<(String, Exported)> = Vec::new();
    let mut needed_by: HashMap<String, Vec<String>> = HashMap::new();
    let mut queue: VecDeque<Ref> = chosen.into_iter().collect();
    while let Some(r) = queue.pop_front() {
        let key = id_key(&r.kind, &r.id);
        if content.iter().any(|(k, _)| *k == key) || shielded.contains(&r.id) {
            continue;
        }
        let Some(kind) = setup_kind(&r.kind) else { continue };
        let exported = match kind.export(c, &r.id).await {
            Ok(exported) => exported,
            Err(error) => {
                if !chosen_keys.contains(&key) && (is_missing_object(&error) || is_missing_tool(&error) || is_switched_off(&error)) {
                    continue;
                }
                return Err(error);
            }
        };
        if let Some(print) = copy_print(&exported.kind, &exported.definition) {
            if copied.contains(&print) {
                if let Some(n) = named.get(&key) {
                    return Err(tool_error(from_protected(*n)));
                }
                continue;
            }
        }
        let refs = exported.refs.clone();
        let name = exported.name.clone();
        content.push((key, exported));
        for found in refs {
            let rk = id_key(&found.kind, &found.id);
            if !chosen_keys.contains(&rk) {
                push_unique(needed_by.entry(rk.clone()).or_default(), &name);
            }
            if !content.iter().any(|(k, _)| *k == rk) {
                queue.push_back(found);
            }
        }
    }
    let list: Vec<Exported> = content.into_iter().map(|(_, e)| e).collect();
    let mut bindings: Vec<BindingItem> = Vec::new();
    for e in &list {
        for b in &e.bindings {
            match bindings.iter_mut().find(|x| x.name == b.name) {
                Some(found) => push_unique(&mut found.needed_by, &e.name),
                None => bindings.push(BindingItem { kind: binding_kind(b.kind), name: b.name.clone(), needed_by: vec![e.name.clone()] }),
            }
        }
    }
    for (tool, kind, name) in BINDING_PROBES {
        if bindings.iter().any(|b| b.name == name) {
            continue;
        }
        if holds_any(c, tool).await? {
            bindings.push(BindingItem { kind: kind.to_owned(), name: name.to_owned(), needed_by: Vec::new() });
        }
    }
    let items: Vec<Value> = list
        .iter()
        .map(|e| json!({ "kind": e.kind, "sourceId": e.source_id, "name": e.name, "neededBy": needed_by.get(&id_key(&e.kind, &e.source_id)).cloned().unwrap_or_default() }))
        .collect();
    Ok(Captured { items: Value::Array(items), bindings: as_value(&bindings), counts: counts_of(&list), content: as_value(&list) })
}

async fn protected_copies(ctx: &Ctx, c: &SetupCaller) -> Result<HashSet<String>, SetupError> {
    let mut out = HashSet::new();
    for (sub_account_id, item) in protected_placements(db_of(ctx)?).await? {
        if let Some(print) = &item.copy_print {
            out.insert(print.clone());
        }
        if sub_account_id != c.sub_account_id || !setup_kind(&item.kind).is_some_and(|k| k.tells_copies_at_all()) {
            continue;
        }
        if let Some(now) = prints_now(c, &item.kind, &item.new_id).await?.and_then(|p| p.1) {
            out.insert(now);
        }
    }
    Ok(out)
}

async fn holds_any(c: &SetupCaller, tool: &str) -> Result<bool, SetupError> {
    match c.call_value(tool, json!({}), Some(&format!("probe:{tool}"))).await {
        Ok(out) => Ok(out.as_object().is_some_and(|m| m.values().any(|v| v.as_array().is_some_and(|a| !a.is_empty())))),
        Err(SetupError::Error(Error::Tool(error))) => Err(tool_error(error)),
        Err(_) => Ok(false),
    }
}

pub fn describe_content(content: &[Exported]) -> Captured {
    let mut bindings: Vec<BindingItem> = Vec::new();
    for e in content {
        for b in &e.bindings {
            match bindings.iter_mut().find(|x| x.name == b.name) {
                Some(found) => found.needed_by.push(e.name.clone()),
                None => bindings.push(BindingItem { kind: binding_kind(b.kind), name: b.name.clone(), needed_by: vec![e.name.clone()] }),
            }
        }
    }
    let items: Vec<Value> = content.iter().map(|e| json!({ "kind": e.kind, "sourceId": e.source_id, "name": e.name, "neededBy": [] })).collect();
    Captured { items: Value::Array(items), bindings: as_value(&bindings), counts: counts_of(content), content: as_value(&content) }
}

#[derive(Clone, Debug)]
pub struct Source {
    pub key: String,
    pub snapshot_id: Option<String>,
    pub starter_id: Option<String>,
    pub version: Option<i64>,
    pub name: String,
    pub content: Vec<Exported>,
    pub bindings: Vec<BindingItem>,
    pub left: Option<Vec<String>>,
}

const PLAN_SIGNUP_TOOLS: [&str; 2] = ["client-plans.signups.approve", "client-plans.signups.set-up"];

fn in_plan_signup(ctx: &Ctx) -> bool {
    ctx.tenant.principal.kind == PrincipalKind::Workflow || ctx.via.iter().any(|tool| PLAN_SIGNUP_TOOLS.contains(&tool.as_str()))
}

pub fn no_starter(starter_id: &str) -> Error {
    invalid("starterId", format!("There is no starter \"{starter_id}\". snapshots.starters.list lists them.")).into()
}

pub async fn source_of(ctx: &Ctx, id: Option<&str>, starter_id: Option<&str>, version: Option<i64>) -> Result<Source, Error> {
    if let Some(starter_id) = starter_id {
        let s = starter_by_id(starter_id).ok_or_else(|| no_starter(starter_id))?;
        let bindings = bindings_of(&describe_content(&s.content).bindings)?;
        return Ok(Source {
            key: format!("starter:{}", s.id),
            snapshot_id: None,
            starter_id: Some(s.id.to_owned()),
            version: None,
            name: s.name.to_owned(),
            content: s.content.clone(),
            bindings,
            left: None,
        });
    }
    let Some(id) = id else { return Err(invalid("id", "Name a Snapshot by its id, or one of our starters by starterId.").into()) };
    let snap = live_snap(ctx, id, false).await?;
    let version = version_of(ctx, &snap, version).await?;
    if !in_plan_signup(ctx) {
        require_origin(ctx, &snap.name, &[version.from_sub_account_id.clone()], "apply it").await?;
    }
    Ok(Source {
        key: snap.id.clone(),
        snapshot_id: Some(snap.id.clone()),
        starter_id: None,
        version: Some(version.version),
        name: snap.name.clone(),
        content: content_of(&version.content)?,
        bindings: bindings_of(&version.bindings)?,
        left: None,
    })
}

pub async fn version_of(ctx: &Ctx, snap: &Snap, wanted: Option<i64>) -> Result<Version, Error> {
    let db = db_of(ctx)?;
    let Some(wanted) = wanted else {
        let live = load_versions(db, &snap.id, false).await?;
        return live.into_iter().last().ok_or_else(|| invalid("version", format!("{} has no version left.", snap.name)).into());
    };
    match load_version(db, &snap.id, wanted, false).await? {
        Some(v) if v.deleted_at.is_none() => Ok(v),
        found => Err(invalid("version", format!("Version {wanted} of {} {}.", snap.name, if found.is_some() { "was deleted" } else { "does not exist" })).into()),
    }
}

#[derive(Clone, Debug)]
pub enum SkipChoice {
    One { kind: String, source_id: String },
    All { kind: String },
}

impl SkipChoice {
    pub fn kind(&self) -> &str {
        match self {
            Self::One { kind, .. } | Self::All { kind } => kind,
        }
    }

    pub fn value(&self) -> Value {
        match self {
            Self::One { kind, source_id } => json!({ "kind": kind, "sourceId": source_id }),
            Self::All { kind } => json!({ "kind": kind, "all": true }),
        }
    }
}

pub fn skip_of(value: Option<&Value>) -> Option<Vec<SkipChoice>> {
    let list = value?.as_array()?;
    Some(
        list.iter()
            .map(|s| {
                let kind = s.get("kind").and_then(Value::as_str).unwrap_or_default().to_owned();
                if s.get("all").is_some() {
                    SkipChoice::All { kind }
                } else {
                    SkipChoice::One { kind, source_id: s.get("sourceId").and_then(Value::as_str).unwrap_or_default().to_owned() }
                }
            })
            .collect(),
    )
}

fn label_of(kind: &str) -> String {
    setup_kind(kind).map_or_else(|| kind.to_owned(), |k| k.label().to_owned())
}

fn skipped_by(source: &Source, skip: &[SkipChoice]) -> Result<Vec<(String, usize)>, Error> {
    let mut left: Vec<(String, usize)> = Vec::new();
    let has = |left: &[(String, usize)], id: &str| left.iter().any(|(k, _)| k == id);
    for (n, s) in skip.iter().enumerate() {
        match s {
            SkipChoice::All { kind } => {
                for e in &source.content {
                    if e.kind == *kind && !has(&left, &e.source_id) {
                        left.push((e.source_id.clone(), n));
                    }
                }
            }
            SkipChoice::One { kind, source_id } => {
                if !source.content.iter().any(|e| e.kind == *kind && e.source_id == *source_id) {
                    return Err(invalid(format!("skip.{n}"), format!("{} holds no {} with that id in this version; the preview lists its items by kind.", source.name, label_of(kind))).into());
                }
                if !has(&left, source_id) {
                    left.push((source_id.clone(), n));
                }
            }
        }
    }
    Ok(left)
}

pub fn skipped(source: &Source, skip: Option<&[SkipChoice]>) -> Result<Source, Error> {
    let Some(skip) = skip.filter(|s| !s.is_empty()) else { return Ok(source.clone()) };
    let left = skipped_by(source, skip)?;
    let content: Vec<Exported> = source.content.iter().filter(|e| !left.iter().any(|(id, _)| *id == e.source_id)).cloned().collect();
    if content.is_empty() {
        return Err(invalid("skip", format!("That leaves nothing of {} to apply. Keep at least one item.", source.name)).into());
    }
    let names: HashSet<&str> = content.iter().map(|e| e.name.as_str()).collect();
    let bindings = source.bindings.iter().filter(|b| b.needed_by.is_empty() || b.needed_by.iter().any(|n| names.contains(n.as_str()))).cloned().collect();
    Ok(Source { content, bindings, left: Some(left.into_iter().map(|(id, _)| id).collect()), ..source.clone() })
}

pub async fn check_skip(ctx: &Ctx, source: &Source, skip: Option<&[SkipChoice]>, sub_account_ids: &[String]) -> Result<(), Error> {
    let Some(skip) = skip.filter(|s| !s.is_empty()) else { return Ok(()) };
    let left = skipped_by(source, skip)?;
    let db = db_of(ctx)?;
    let mut had: Vec<HashSet<String>> = Vec::new();
    for sub_account_id in sub_account_ids {
        let applied = load_applied(db, sub_account_id, &source.key, false).await?;
        had.push(applied.filter(|a| !a.removed).map(|a| a.ids.keys().cloned().collect()).unwrap_or_default());
    }
    let by_key: HashMap<String, &Exported> = source.content.iter().map(|e| (id_key(&e.kind, &e.source_id), e)).collect();
    let left_of = |id: &str| left.iter().find(|(k, _)| k == id).map(|(_, n)| *n);
    for kept in &source.content {
        if left_of(&kept.source_id).is_some() {
            continue;
        }
        for r in refs_of(&kept.refs, &kept.definition) {
            let key = id_key(&r.kind, &r.id);
            let Some(needed) = by_key.get(&key) else { continue };
            if needed.source_id == kept.source_id {
                continue;
            }
            let Some(n) = left_of(&needed.source_id) else { continue };
            if had.iter().all(|ids| ids.contains(&key)) {
                continue;
            }
            return Err(invalid(
                format!("skip.{n}"),
                format!(
                    "The {} \"{}\" uses the {} \"{}\", which you left out. Keep \"{}\", or leave \"{}\" out too.",
                    label_of(&kept.kind),
                    kept.name,
                    label_of(&needed.kind),
                    needed.name,
                    needed.name,
                    kept.name
                ),
            )
            .into());
        }
    }
    Ok(())
}

pub fn source_kinds(source: &Source) -> Value {
    let held: HashMap<String, &str> = source.content.iter().map(|e| (id_key(&e.kind, &e.source_id), e.source_id.as_str())).collect();
    let mut out: Vec<(String, Vec<Value>)> = Vec::new();
    for e in sorted(&source.content) {
        let mut needs: Vec<String> = Vec::new();
        for r in refs_of(&e.refs, &e.definition) {
            if let Some(id) = held.get(&id_key(&r.kind, &r.id)) {
                if *id != e.source_id {
                    push_unique(&mut needs, id);
                }
            }
        }
        let entry = json!({ "sourceId": e.source_id, "name": e.name, "needs": needs });
        match out.iter_mut().find(|(k, _)| *k == e.kind) {
            Some((_, list)) => list.push(entry),
            None => out.push((e.kind.clone(), vec![entry])),
        }
    }
    Value::Array(out.into_iter().map(|(kind, items)| json!({ "kind": kind, "items": items })).collect())
}

pub fn not_copyable_yet(kind: &str, name: &str, would: bool) -> String {
    format!("{name}: {kind} items cannot be copied yet, since no module here ships the tools to make them, so it {} left out.", if would { "would be" } else { "was" })
}

pub fn left_out_here(name: &str, error: &SetupError, would: bool) -> String {
    format!("{name}: {} It {} left out.", reason_of(error), if would { "would be" } else { "was" })
}

fn about_item(name: &str, said: &str) -> String {
    format!("{name}: {said}")
}

async fn lacks_here(c: &SetupCaller, item: &Exported) -> Result<Vec<String>, SetupError> {
    let Some(kind) = setup_kind(&item.kind) else { return Ok(Vec::new()) };
    Ok(kind.lacks(c, &item.name, &item.definition).await?.iter().map(|w| about_item(&item.name, w)).collect())
}

const ORDER: [&str; 31] = [
    "custom-field",
    "tag",
    "setting",
    "custom-value",
    "role",
    "custom-object",
    "pipeline",
    "calendar",
    "calendar-group",
    "form",
    "email-template",
    "snippet",
    "document-template",
    "invoice-template",
    "campaign-template",
    "ad-template",
    "project-template",
    "ai-skill",
    "dashboard",
    "help-article",
    "review-widget",
    "knowledge-base",
    "site",
    "trigger-link",
    "course",
    "product",
    "membership-offer",
    "live-ai-agent",
    "workflow",
    "review-settings",
    "chat-widget",
];

fn order_of(kind: &str) -> i64 {
    ORDER.iter().position(|k| *k == kind).map_or(-1, |n| i64::try_from(n).unwrap_or(-1))
}

pub fn sorted(content: &[Exported]) -> Vec<Exported> {
    let mut out = content.to_vec();
    out.sort_by_key(|e| order_of(&e.kind));
    out
}

pub fn folded(name: &str) -> String {
    to_lower(js_trim(name))
}

fn same_name(a: &str, b: &str) -> bool {
    folded(a) == folded(b)
}

pub fn replace_key(sub_account_id: &str, kind: &str, name: &str) -> String {
    format!("{sub_account_id}\n{kind}\n{}", folded(name))
}

fn parts_of(kind: &str, ids: &JsonObject) -> BTreeMap<String, String> {
    let prefix = id_key(&format!("{kind}-part"), "");
    ids.iter().filter_map(|(k, v)| k.strip_prefix(prefix.as_str()).map(|rest| (rest.to_owned(), v.as_str().unwrap_or_default().to_owned()))).collect()
}

fn ids_map(ids: &JsonObject) -> BTreeMap<String, String> {
    ids.iter().map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_owned())).collect()
}

async fn prints_now(c: &SetupCaller, kind: &str, id: &str) -> Result<Option<(String, Option<String>)>, SetupError> {
    let Some(adapter) = setup_kind(kind) else { return Ok(None) };
    match adapter.export(c, id).await {
        Ok(now) => Ok(Some((fingerprint(&now.name, &now.definition), copy_print(kind, &now.definition)))),
        Err(SetupError::Error(Error::Tool(error))) => Err(tool_error(error)),
        Err(_) => Ok(None),
    }
}

async fn current_print(c: &SetupCaller, kind: &str, id: &str) -> Result<Option<String>, SetupError> {
    Ok(prints_now(c, kind, id).await?.map(|p| p.0))
}

struct Placing<'a> {
    c: SetupCaller,
    sub_account_id: &'a str,
    replace: &'a HashSet<String>,
    from: Option<HashMap<String, Exported>>,
    items: JsonObject,
    ids: JsonObject,
    placed_ids: HashSet<String>,
    own: HashMap<String, Vec<Listed>>,
    copied: Vec<Value>,
    kept: Vec<Value>,
    warnings: Vec<String>,
    settled: HashSet<String>,
}

impl Placing<'_> {
    fn placed(&self, source_id: &str) -> Option<PlacedItem> {
        self.items.get(source_id).and_then(|v| serde_json::from_value(v.clone()).ok())
    }

    fn unresolved_of(&self, item: &Exported) -> Vec<String> {
        let mut keys: Vec<String> = Vec::new();
        for r in refs_of(&item.refs, &item.definition) {
            if setup_kind(&r.kind).is_some() {
                push_unique(&mut keys, &id_key(&r.kind, &r.id));
            }
        }
        keys.into_iter().filter(|k| !self.ids.contains_key(k)).collect()
    }

    fn placement(&self, parts: BTreeMap<String, String>) -> Placement {
        Placement { ids: ids_map(&self.ids), bound: BTreeMap::new(), parts, live: None }
    }

    fn keep(&mut self, item: &Exported) {
        self.kept.push(json!({ "kind": item.kind, "name": item.name }));
    }

    async fn existing(&mut self, kind: &str) -> Result<Vec<Listed>, SetupError> {
        if let Some(found) = self.own.get(kind) {
            return Ok(found.clone());
        }
        let found = match setup_kind(kind) {
            None => Vec::new(),
            Some(adapter) => match adapter.list(&self.c).await {
                Ok(listed) => listed,
                Err(error) if is_missing_tool(&error) => Vec::new(),
                Err(error) => return Err(error),
            },
        };
        self.own.insert(kind.to_owned(), found.clone());
        Ok(found)
    }

    async fn record(&mut self, item: &Exported, placed_as: Made, made: bool) -> Result<(), SetupError> {
        for said in placed_as.warnings.as_deref().unwrap_or_default() {
            let w = about_item(&item.name, said);
            if !self.warnings.contains(&w) {
                self.warnings.push(w);
            }
        }
        let unresolved = self.unresolved_of(item);
        self.ids.insert(id_key(&item.kind, &item.source_id), json!(placed_as.id));
        for (k, v) in &placed_as.parts {
            self.ids.insert(id_key(&format!("{}-part", item.kind), k), json!(v));
        }
        let now = prints_now(&self.c, &item.kind, &placed_as.id).await?;
        let print = now.as_ref().map_or_else(|| fingerprint(&item.name, &item.definition), |p| p.0.clone());
        let copy = now.and_then(|p| p.1).or_else(|| copy_print(&item.kind, &item.definition));
        let placed = PlacedItem {
            kind: item.kind.clone(),
            new_id: placed_as.id.clone(),
            name: item.name.clone(),
            fingerprint: print,
            enabled: placed_as.enabled,
            unresolved: if unresolved.is_empty() { None } else { Some(unresolved) },
            copy_print: copy,
        };
        self.items.insert(item.source_id.clone(), as_value(&placed));
        self.placed_ids.insert(placed_as.id.clone());
        if made {
            self.copied.push(json!({ "kind": item.kind, "sourceId": item.source_id, "newId": placed_as.id, "name": item.name, "enabled": placed_as.enabled }));
        } else if let Some(listed) = self.copied.iter_mut().find(|x| x.get("sourceId").and_then(Value::as_str) == Some(item.source_id.as_str())) {
            listed["enabled"] = json!(placed_as.enabled);
        }
        Ok(())
    }

    async fn place_one(&mut self, item: &Exported, kind: &dyn madops_base::seams::copying::SetupKind, replace_it: bool) -> Result<(), SetupError> {
        if let Some(placed) = self.placed(&item.source_id) {
            let old = self.from.as_ref().map(|from| from.get(&item.source_id));
            let unchanged = match old {
                None => true,
                Some(Some(old)) => fingerprint(&old.name, &old.definition) == fingerprint(&item.name, &item.definition),
                Some(None) => false,
            };
            if unchanged {
                return Ok(());
            }
            let now = current_print(&self.c, &item.kind, &placed.new_id).await?;
            if now.is_some_and(|now| now != placed.fingerprint) && !replace_it {
                self.keep(item);
                self.settled.insert(item.source_id.clone());
                return Ok(());
            }
            let at = self.placement(parts_of(&item.kind, &self.ids));
            let made = kind.replace(&self.c, &placed.new_id, &item.name, &item.definition, &at).await?;
            return self.record(item, made, true).await;
        }
        let own = self.existing(&item.kind).await?;
        if let Some(clash) = own.iter().find(|o| same_name(&o.name, &item.name) && !self.placed_ids.contains(&o.id)) {
            if !replace_it {
                self.keep(item);
                self.ids.insert(id_key(&item.kind, &item.source_id), json!(clash.id));
                return Ok(());
            }
            let at = self.placement(BTreeMap::new());
            let made = kind.replace(&self.c, &clash.id, &item.name, &item.definition, &at).await?;
            return self.record(item, made, true).await;
        }
        let at = self.placement(BTreeMap::new());
        let made = kind.create(&self.c, &item.name, &item.definition, &at).await?;
        self.record(item, made, true).await
    }

    async fn repoint(&mut self, item: &Exported, kind: &dyn madops_base::seams::copying::SetupKind, placed: &PlacedItem) -> Result<(), SetupError> {
        let now = current_print(&self.c, &item.kind, &placed.new_id).await?;
        if now.is_some_and(|now| now != placed.fingerprint) && !self.replace.contains(&replace_key(self.sub_account_id, &item.kind, &item.name)) {
            self.keep(item);
            return Ok(());
        }
        let at = self.placement(parts_of(&item.kind, &self.ids));
        let again = self.c.with_key_prefix("repoint:");
        let made = kind.replace(&again, &placed.new_id, &item.name, &item.definition, &at).await?;
        self.record(item, made, false).await
    }
}

pub struct Placed {
    pub result: JobResult,
    pub before: Option<Applied>,
    pub after: Applied,
}

pub async fn place_into(ctx: &Ctx, sub_account_id: &str, source: &Source, replace: &HashSet<String>) -> Result<Placed, Error> {
    let db = db_of(ctx)?;
    db.query(
        "SELECT pg_advisory_xact_lock(hashtextextended('snapshots.place:' || tenancy.account_id() || ':' || $1 || ':' || $2, 0))",
        &[Param::from(sub_account_id), Param::from(source.key.as_str())],
    )
    .await?;
    let before = load_applied(db, sub_account_id, &source.key, true).await?;
    let live = before.clone().filter(|b| !b.removed);
    let from = placed_version(db, source, live.as_ref()).await?;
    let items = live.as_ref().map(|l| l.items.clone()).unwrap_or_default();
    let ids = live.as_ref().map(|l| l.ids.clone()).unwrap_or_default();
    let placed_ids = items.values().filter_map(|p| p.get("newId").and_then(Value::as_str).map(str::to_owned)).collect();
    let mut p = Placing {
        c: caller_in(ctx, sub_account_id, false),
        sub_account_id,
        replace,
        from,
        items,
        ids,
        placed_ids,
        own: HashMap::new(),
        copied: Vec::new(),
        kept: Vec::new(),
        warnings: Vec::new(),
        settled: HashSet::new(),
    };
    let mut errors: Vec<String> = Vec::new();
    let mut held_back = false;
    let order = sorted(&source.content);
    for item in &order {
        let Some(kind) = setup_kind(&item.kind) else {
            p.warnings.push(not_copyable_yet(&item.kind, &item.name, false));
            continue;
        };
        let replace_it = replace.contains(&replace_key(sub_account_id, &item.kind, &item.name));
        if let Err(error) = p.place_one(item, kind.as_ref(), replace_it).await {
            if is_missing_tool(&error) || is_switched_off(&error) {
                p.warnings.push(left_out_here(&item.name, &error, false));
                if p.items.contains_key(&item.source_id) {
                    held_back = true;
                }
            } else {
                errors.push(format!("{}: {}", item.name, failure_text(error)?));
            }
            p.settled.insert(item.source_id.clone());
        }
    }
    for item in &order {
        let Some(placed) = p.placed(&item.source_id) else { continue };
        let Some(kind) = setup_kind(&item.kind) else { continue };
        if p.settled.contains(&item.source_id) || !placed.unresolved.as_deref().unwrap_or_default().iter().any(|k| p.ids.contains_key(k)) {
            continue;
        }
        if let Err(error) = p.repoint(item, kind.as_ref(), &placed).await {
            if is_missing_tool(&error) || is_switched_off(&error) {
                p.warnings.push(left_out_here(&item.name, &error, false));
            } else {
                errors.push(format!("{}: {}", item.name, failure_text(error)?));
            }
        }
    }
    let left_placed = source.left.as_deref().unwrap_or_default().iter().any(|id| live.as_ref().is_some_and(|l| l.items.contains_key(id)));
    let version = if errors.is_empty() && !held_back && !left_placed { source.version.unwrap_or(1) } else { live.as_ref().map(|l| l.version).or(source.version).unwrap_or(1) };
    let after = save_applied(
        db,
        &Applied {
            id: live.as_ref().map(|l| l.id.clone()).or_else(|| before.as_ref().map(|b| b.id.clone())).unwrap_or_else(new_id),
            sub_account_id: sub_account_id.to_owned(),
            source_key: source.key.clone(),
            snapshot_id: source.snapshot_id.clone(),
            version,
            items: p.items,
            ids: p.ids,
            removed: false,
            row_version: 0,
        },
    )
    .await?;
    log_row(ctx, APPLIED_KIND, before.as_ref(), &after, Some(sub_account_id))?;
    let failed = !errors.is_empty();
    let result = JobResult {
        sub_account_id: sub_account_id.to_owned(),
        status: if failed { "failed" } else { "done" }.to_owned(),
        copied: Value::Array(p.copied),
        kept: Value::Array(p.kept),
        error: if failed { Some(errors.join(" ")) } else { None },
        warnings: Some(json!(p.warnings)),
    };
    Ok(Placed { result, before, after })
}

async fn placed_version(db: &Db, source: &Source, live: Option<&Applied>) -> Result<Option<HashMap<String, Exported>>, Error> {
    let (Some(live), Some(snapshot_id), Some(version)) = (live, source.snapshot_id.as_deref(), source.version) else { return Ok(None) };
    if live.version == version {
        return Ok(None);
    }
    match load_version(db, snapshot_id, live.version, false).await? {
        Some(placed) => Ok(Some(by_id(&content_of(&placed.content)?))),
        None => Ok(None),
    }
}

pub const JOB_STEP: &str = "snapshots.jobs.step";

pub struct RunOptions<'a> {
    pub replace: &'a HashSet<String>,
    pub replace_list: Vec<String>,
    pub attempt: Option<i64>,
    pub retry_of: Option<String>,
    pub skip: Option<&'a [SkipChoice]>,
}

pub async fn run_job(ctx: &Ctx, kind: &str, source: &Source, sub_account_ids: &[String], options: RunOptions<'_>) -> Result<Job, Error> {
    let db = db_of(ctx)?;
    if !ctx.via.is_empty() {
        return place_now(ctx, kind, &skipped(source, options.skip)?, sub_account_ids, &options).await;
    }
    let id = new_id();
    let mut data = Map::new();
    data.insert("source".into(), json!({ "id": source.snapshot_id, "starterId": source.starter_id, "version": source.version }));
    data.insert("replace".into(), json!(options.replace_list));
    if let Some(skip) = options.skip.filter(|s| !s.is_empty()) {
        data.insert("skip".into(), Value::Array(skip.iter().map(SkipChoice::value).collect()));
    }
    let retried = match options.retry_of.as_deref() {
        Some(retry_of) => read_job(db, retry_of).await?,
        None => None,
    };
    start_job(
        ctx,
        &StartJob {
            kind: format!("snapshots.{kind}"),
            started_by: if kind == "apply" { "snapshots.apply" } else { "snapshots.update-applied" }.to_owned(),
            permission: JobPermission { module: "snapshots".into(), action: "edit".into() },
            step_tool: JOB_STEP.to_owned(),
            sub_account_ids: sub_account_ids.to_vec(),
            data: Some(data),
            retry_of: retried.map(|r| r.id),
            id: Some(id.clone()),
        },
    )
    .await?;
    let job = save_job(
        db,
        &Job {
            id,
            kind: kind.to_owned(),
            snapshot_id: source.snapshot_id.clone(),
            starter_id: source.starter_id.clone(),
            version: source.version,
            status: "running".into(),
            attempt: options.attempt.unwrap_or(1),
            retry_of: options.retry_of.clone(),
            entry_id: Some(ctx.activity.entry_id()),
            undone_at: None,
            at: iso_ms(ctx.now()),
            row_version: 0,
        },
    )
    .await?;
    for sub_account_id in sub_account_ids {
        save_result(db, &job.id, &JobResult::pending(sub_account_id)).await?;
    }
    log_row(ctx, JOB_KIND, None, &job, None)?;
    Ok(job)
}

pub async fn place_here(ctx: &Ctx, source: &Source, sub_account_ids: &[String], replace: &HashSet<String>) -> Result<Value, Error> {
    let mut results: Vec<JobResult> = Vec::new();
    for sub_account_id in sub_account_ids {
        results.push(place_into(ctx, sub_account_id, source, replace).await?.result);
    }
    Ok(json!({
        "jobId": new_id(),
        "kind": "apply",
        "snapshotId": source.snapshot_id,
        "starterId": source.starter_id,
        "version": source.version,
        "status": if results.iter().any(|r| r.status == "failed") { "failed" } else { "finished" },
        "attempt": 1,
        "results": results.iter().map(JobResult::out).collect::<Vec<_>>(),
        "entryId": ctx.activity.entry_id(),
        "at": iso_ms(ctx.now()),
    }))
}

async fn place_now(ctx: &Ctx, kind: &str, source: &Source, sub_account_ids: &[String], options: &RunOptions<'_>) -> Result<Job, Error> {
    let db = db_of(ctx)?;
    let mut results: Vec<JobResult> = Vec::new();
    for sub_account_id in sub_account_ids {
        results.push(place_into(ctx, sub_account_id, source, options.replace).await?.result);
    }
    let job = save_job(
        db,
        &Job {
            id: new_id(),
            kind: kind.to_owned(),
            snapshot_id: source.snapshot_id.clone(),
            starter_id: source.starter_id.clone(),
            version: source.version,
            status: if results.iter().any(|r| r.status == "failed") { "failed" } else { "finished" }.into(),
            attempt: options.attempt.unwrap_or(1),
            retry_of: options.retry_of.clone(),
            entry_id: Some(ctx.activity.entry_id()),
            undone_at: None,
            at: iso_ms(ctx.now()),
            row_version: 0,
        },
    )
    .await?;
    for r in &results {
        save_result(db, &job.id, r).await?;
    }
    log_row(ctx, JOB_KIND, None, &job, None)?;
    Ok(job)
}

pub async fn run_job_step(ctx: &Ctx, job_id: &str, sub_account_id: &str) -> Result<JobResult, Error> {
    let db = db_of(ctx)?;
    let taken = job_step(ctx, &JobStepInput { job_id: job_id.to_owned(), sub_account_id: sub_account_id.to_owned() }).await?;
    let job = match &taken {
        Some(_) => load_job(db, job_id, false).await?,
        None => None,
    };
    let (Some(taken), Some(job)) = (taken, job) else { return Err(not_found().into()) };
    let data = &taken.job.data;
    let source_data = data.get("source").cloned().unwrap_or(Value::Null);
    let text = |key: &str| source_data.get(key).and_then(Value::as_str).map(str::to_owned);
    let whole = source_of(ctx, text("id").as_deref(), text("starterId").as_deref(), source_data.get("version").and_then(Value::as_i64)).await?;
    let skip = skip_of(data.get("skip"));
    let source = skipped(&whole, skip.as_deref())?;
    let replace: HashSet<String> = data.get("replace").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default();
    let placed = place_into(ctx, sub_account_id, &source, &replace).await?;
    save_result(db, &job.id, &placed.result).await?;
    finish_job_item(
        ctx,
        &JobItemOutcome {
            job_id: job_id.to_owned(),
            sub_account_id: sub_account_id.to_owned(),
            status: if placed.result.status == "failed" { JobItemStatus::Failed } else { JobItemStatus::Done },
            reason: placed.result.error.clone(),
            result: None,
        },
    )
    .await?;
    Ok(placed.result)
}

pub struct UpdatePlan {
    pub changed: Vec<Value>,
    pub added: Vec<Value>,
    pub edited_locally: Vec<Value>,
    pub warnings: Vec<String>,
}

struct Planning {
    c: SetupCaller,
    off_of: HashMap<String, Option<String>>,
    warnings: Vec<String>,
}

impl Planning {
    async fn off(&mut self, kind: &str) -> Option<String> {
        if let Some(why) = self.off_of.get(kind) {
            return why.clone();
        }
        let mut why = None;
        if let Some(adapter) = setup_kind(kind) {
            if let Err(error) = adapter.list(&self.c).await {
                if is_missing_tool(&error) || is_switched_off(&error) {
                    why = Some(reason_of(&error));
                }
            }
        }
        self.off_of.insert(kind.to_owned(), why.clone());
        why
    }

    async fn lands(&mut self, item: &Exported) -> bool {
        if setup_kind(&item.kind).is_none() {
            self.warnings.push(not_copyable_yet(&item.kind, &item.name, true));
            return false;
        }
        match self.off(&item.kind).await {
            Some(reason) => {
                self.warnings.push(format!("{}: {reason} It would be left out.", item.name));
                false
            }
            None => true,
        }
    }
}

pub async fn update_plan(ctx: &Ctx, applied: &Applied, from: &HashMap<String, Exported>, to: &[Exported]) -> Result<UpdatePlan, Error> {
    let mut plan = Planning { c: caller_in(ctx, &applied.sub_account_id, false), off_of: HashMap::new(), warnings: Vec::new() };
    let mut changed: Vec<Value> = Vec::new();
    let mut added: Vec<Value> = Vec::new();
    let mut edited_locally: Vec<Value> = Vec::new();
    let named = |item: &Exported| json!({ "kind": item.kind, "name": item.name });
    for item in sorted(to) {
        let placed = applied.placed(&item.source_id);
        let old = from.get(&item.source_id);
        let (Some(placed), Some(old)) = (placed.as_ref(), old) else {
            changed.push(named(&item));
            if placed.is_none() {
                added.push(named(&item));
            }
            if plan.lands(&item).await {
                let lacks = lacks_here(&plan.c, &item).await.map_err(|e| Error::from(e))?;
                plan.warnings.extend(lacks);
            }
            continue;
        };
        if fingerprint(&old.name, &old.definition) == fingerprint(&item.name, &item.definition) {
            continue;
        }
        changed.push(named(&item));
        if !plan.lands(&item).await {
            continue;
        }
        let now = current_print(&plan.c, &item.kind, &placed.new_id).await.map_err(|e| refusal(&e))?;
        if now.is_some_and(|now| now != placed.fingerprint) {
            edited_locally.push(named(&item));
        } else {
            let lacks = lacks_here(&plan.c, &item).await.map_err(|e| refusal(&e))?;
            plan.warnings.extend(lacks);
        }
    }
    Ok(UpdatePlan { changed, added, edited_locally, warnings: plan.warnings })
}

pub fn by_id(content: &[Exported]) -> HashMap<String, Exported> {
    content.iter().map(|e| (e.source_id.clone(), e.clone())).collect()
}
