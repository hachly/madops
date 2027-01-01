// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::{Db, Param, database_now};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::json::{iso_ms, stringify};
use madops_base::record::kinds::kind_spec;
use madops_base::record::references::{ObjectReference, ReferenceLookup, unresolved_references};
use madops_base::record::util::{ACCOUNT_PLAN_LIMIT, EXAMPLE_ID, acting_user};
use madops_base::tool::{ActionClass, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, ToolScope, UndoRule, handler};
use madops_base::z::{self, Schema, js_trim};
use serde_json::{Map, Value, json};

use crate::contracts::contracts_for;
use crate::definition::{ParseOptions, ProblemContext, Reference, apply_binding, bindings_for, draft_problems, invalid_fields, live_bindings, merge_fields, parse_definition, references, refusal_path, refused_on_save, replace_text, same, same_work, steps_of, triggers_of, without_ignored};
use crate::enrollments::{UNPUBLISHED_REASON, end_enrollments, find_enrollments};
use crate::inbound::address_problems;
use crate::other_names::another_crm;
use crate::publishing::{READINESS_READS, TRIGGER_OPTION_READS, asked_by, bindings_to_choose, channel_account_problems, choice_lookup, chooses_account, has_checks, left_blank_problems, let_in_once_key, looked_up_problems, merge_field_warnings, open_bindings, pins_of, readiness_warnings, unready_problems, reference_path, require_step_rights, saved_input_problems, stopped_key, unreadable_key, with_checks_answered, without_key};
use crate::running::loop_key;
use crate::schemas::{FORMAT, SETTINGS, definition_example, definition_input, settings_input, id, key, problem, version_summary as version_summary_schema, workflow};
use crate::store::{Change, NewWorkflow, Scope, VersionRow, WorkflowRow, Shown, add_version, db_of, forbidden, insert_workflow, invalid, items_of, limits_now, limits_running, parse_definition_value, refuse_unseen, row_runs, save_workflow, scope_of, sent_type, to_workflow, version_of, version_summary, workflow_or_404};
use crate::tools::common::{MODULE, check_type, closed_tool_reason, date_fields_of, hook_base, may_do, step_contracts, workflow_tool};
use crate::tools::files::read_file;

pub async fn show(ctx: &Ctx, row: &WorkflowRow) -> Result<Value, Error> {
    let scope = Scope { account_id: row.account_id.clone(), sub_account_id: row.sub_account_id.clone() };
    let may_edit = may_do(ctx, &scope, MODULE, RoleAction::Edit).await?;
    let base = hook_base();
    let row = WorkflowRow { bindings: open_bindings(ctx, &definition_of(&row.draft)?, &row.bindings).await?, ..row.clone() };
    to_workflow(db_of(ctx)?, &row, Shown { folders: None, may_edit, hook_base: Some(&base) }).await
}

pub struct Parsing {
    dates: Box<dyn Fn(&str) -> Option<BTreeSet<String>> + Send + Sync>,
}

impl Parsing {
    pub fn options(&self) -> ParseOptions<'_> {
        ParseOptions { closed_tool: Some(&closed_tool_reason), date_fields: Some(&*self.dates), kept: None }
    }
}

pub async fn parse_options(ctx: &Ctx, scope: &Scope) -> Result<Parsing, Error> {
    let own = date_fields_of(db_of(ctx)?, scope).await?;
    let dates = move |kind: &str| Some(kind_spec(kind).date_columns.iter().chain(own.get(kind).into_iter().flatten()).cloned().collect());
    Ok(Parsing { dates: Box::new(dates) })
}

fn definition_of(raw: &Value) -> Result<Value, Error> {
    parse_definition_value(raw)
}

async fn running_as_is(ctx: &Ctx, row: &WorkflowRow, definition: &Value) -> Result<Option<VersionRow>, Error> {
    let Some(number) = row.live_version.filter(|_| row_runs(row)) else { return Ok(None) };
    let Some(live) = version_of(db_of(ctx)?, &row.account_id, &row.id, number).await? else { return Ok(None) };
    Ok(if same_work(&definition_of(&live.definition)?, definition) { Some(live) } else { None })
}

pub async fn problems_of(ctx: &Ctx, row: &WorkflowRow, definition: Option<&Value>, rollback: bool, ready: bool) -> Result<Vec<Value>, Error> {
    let scope = Scope { account_id: row.account_id.clone(), sub_account_id: row.sub_account_id.clone() };
    let draft = definition_of(&row.draft)?;
    let definition = definition.unwrap_or(&draft);
    let is_draft = same_work(definition, &draft);
    let bindings = if is_draft { open_bindings(ctx, definition, &row.bindings).await? } else { Vec::new() };
    let mut out = draft_problems(definition, &ProblemContext { workflow_id: &row.id, bindings: &bindings, rollback: Some(rollback) });
    let mut looked_up = looked_up_problems(ctx, &scope, &row.id, definition, running_as_is(ctx, row, definition).await?.is_some()).await?;
    looked_up.retain(|p| !bindings.iter().any(|b| b["value"].is_null() && asked_by(b, p)));
    out.extend(looked_up);
    out.extend(address_problems(db_of(ctx)?, &row.inbound, definition).await?);
    for found in saved_input_problems(ctx, definition, None).await? {
        out.push(crate::definition::problem(Some(&found.step_id), None, format!("definition.steps.{}.{}", found.step_id, found.path), found.message));
    }
    if ready {
        out.extend(unready_problems(ctx, &scope, definition).await?);
    }
    if !rollback {
        let live = match row.live_version {
            Some(number) => version_of(db_of(ctx)?, &row.account_id, &row.id, number).await?,
            None => None,
        };
        out.extend(left_blank_problems(ctx, definition, live.as_ref().map(|l| &l.definition)));
    }
    Ok(out)
}

pub fn require_unlocked(row: &WorkflowRow) -> Result<(), Error> {
    if row.shared.get("locked").is_some_and(madops_base::js::truthy) {
        return Err(forbidden("The Account locked this shared workflow; only the Account can change it.", None).into());
    }
    Ok(())
}

pub struct PublishFrom {
    pub definition: Value,
    pub copied_from: i64,
    pub pins: Value,
    pub contracts: Value,
}

pub async fn publish_row(ctx: &Ctx, row: &WorkflowRow, from: Option<PublishFrom>, ready: bool) -> Result<(WorkflowRow, Value), Error> {
    let definition = match &from {
        Some(from) => from.definition.clone(),
        None => definition_of(&row.draft)?,
    };
    let problems = problems_of(ctx, row, Some(&definition), from.is_some(), ready).await?;
    if !problems.is_empty() {
        let what = match &from {
            Some(from) => format!("Version {}", from.copied_from),
            None => "The draft".to_owned(),
        };
        let count = if problems.len() == 1 { "a problem".to_owned() } else { format!("{} problems", problems.len()) };
        let messages: Vec<String> = problems.iter().map(|p| p.get("message").and_then(Value::as_str).unwrap_or("").to_owned()).collect();
        let fields: Vec<FieldProblem> = problems.iter().map(|p| FieldProblem::new(refusal_path(p), p.get("message").and_then(Value::as_str).unwrap_or("").to_owned())).collect();
        return Err(invalid_fields(fields, Some(format!("{what} has {count} to fix before it can go live: {}", messages.join(" ")))).into());
    }
    let scope = Scope { account_id: row.account_id.clone(), sub_account_id: row.sub_account_id.clone() };
    require_step_rights(ctx, &scope, &definition).await?;
    let contracts = match &from {
        Some(from) => from.contracts.clone(),
        None => Value::Object(contracts_for(&definition, &*step_contracts())),
    };
    let pins = match &from {
        Some(from) => from.pins.clone(),
        None => serde_json::to_value(pins_of(ctx, &definition).await?).map_err(|e| Error::other(e.to_string()))?,
    };
    let live = running_as_is(ctx, row, &definition).await?;
    let db = db_of(ctx)?;
    let kind = if from.is_some() { "rollback" } else { "publish" };
    let version = add_version(db, row, &definition, kind, from.as_ref().map(|f| f.copied_from), &pins, &contracts, None).await?;
    let runs_on = live.as_ref().is_some_and(|live| live.runs_as() == version.runs_as());
    let counted = match live {
        Some(_) if runs_on => limits_running(db, row).await?,
        Some(_) => Some(limits_now(db, &definition).await?),
        None => None,
    };
    let counts = |what: &str, id: &String| counted.as_ref().map_or(what == "Calendar" || row_runs(row), |limits| limits.hidden.contains(id));
    refuse_unseen(ctx, &scope, definition.to_string(), counts).await?;
    let status = if row.status == "paused" { "paused" } else { "published" };
    let mut change = Change { live_version: Some(Some(version.number)), status: Some(status.to_owned()), runs_on, ..Change::default() };
    if from.is_some() && !same_work(&definition, &definition_of(&row.draft)?) {
        change.draft = Some(definition.clone());
        change.replaces = true;
    }
    let next = save_workflow(ctx, row, change).await?;
    let mut data = clear_attention(db, row).await?;
    data.insert("version".into(), json!(version.number));
    ctx.activity.event(BusinessEventInput::new("workflows.published", data));
    Ok((next, version_summary(&version)))
}

pub const PUBLISHES: Sensitivity = Sensitivity { kind: SensitiveKind::BulkSend, applies_to: None, agents_only: true, agents_at_run_time: false };

static DEFINITION_HELP: LazyLock<String> = LazyLock::new(|| {
    format!(
        "A definition is {{ \"format\": {FORMAT}, \"triggers\": [...], \"steps\": [...], \"settings\": {{}} }}: each trigger is {{ \"id\", \"kind\" (workflows.triggers.list names them and their options), \"options\", \"filter\": null, \"start\": <the id of the step it begins at> }} (when a trigger that begins at another step comes while a run of the same Record waits before that step, the run leaves its wait and goes on from there, so what follows happens once; when the step is not on that run's way, the Record gets a second run), and each step is {{ \"id\", \"kind\" (workflows.steps.list names them, and gives the fields of the kinds it is asked for), ..., \"next\": <the id of the step after it, or null at the end> }}. For example, two days after a tag is added, find the open Opportunity, mark the conversation read, log the follow-up call and add another tag: {}. With settings left empty the same Contact goes through again each time a trigger happens; \"reentry\": false lets each Contact in once ever. \"endOnReply\", \"endOnBooking\", \"endOnPayment\" and \"endOnTeam\" (a User writes or calls) end a follow-up once the Contact is in touch. What depends on a deposit or an invoice being paid waits for that itself (\"event\": {{ \"kind\": \"deposit-paid\" or \"invoice-paid\", \"within\" }}), and never for a time alone. A tool step calls any tool of workflows.tools.list, which gives the inputs of the tools it is asked for; workflows.validate names every problem of a draft by step and field. When no trigger, step, event or setting does a part of what was asked, build the rest and tell the person which part is missing and why.",
        stringify(&definition_example())
    )
});

static CREATE_DESCRIPTION: LazyLock<String> = LazyLock::new(|| {
    format!(
        "Adds a draft workflow, in the Sub-account or (at Account scope) for the whole Account, from a blank canvas or whole at once: give its triggers and steps in definition, or an exported file's text in from. A file's references to another Sub-account's objects become bindings to choose before publishing. To move one from {}, read workflows.triggers.list and workflows.steps.list with otherNames first. It runs once published with workflows.publish. type is \"marketing\" or \"informational:<category>\" (such as \"informational:reminders\"): what its messages are sent for. {}",
        another_crm!(),
        DEFINITION_HELP.as_str()
    )
});

static UPDATE_DESCRIPTION: LazyLock<String> = LazyLock::new(|| {
    format!(
        "Changes the draft: its name or type, the whole definition (refused when basedOn is older than the draft), a patch of named steps and triggers (only steps someone else changed or removed since basedOn are refused), a find and replace across every step, or the bindings a copied workflow needs. The live version never changes until the draft is published. {}",
        DEFINITION_HELP.as_str()
    )
});

fn str_of<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str)
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let scope = scope_of(&ctx);
    let db = db_of(&ctx)?;
    let name = js_trim(str_of(&input, "name").unwrap_or("")).to_owned();
    if name.is_empty() {
        return Err(invalid("name", "A workflow needs a name.").into());
    }
    if utf16_len(&name) > 200 {
        return Err(invalid("name", "A workflow name is at most 200 characters.").into());
    }
    let type_ = check_type(str_of(&input, "type").unwrap_or(""), "type")?;
    let folder_id = str_of(&input, "folderId").map(str::to_owned);
    if let Some(folder_id) = &folder_id {
        folder_or_404(db, &scope, folder_id).await?;
    }
    let mut draft = definition_of(&json!({}))?;
    let mut bindings: Vec<Value> = Vec::new();
    let mut notes: Option<Value> = None;
    let part = if input.get("definition").is_some() { "definition" } else { "from" };
    let from = input.get(part);
    let from_elsewhere = input.get("fromElsewhere") == Some(&Value::Bool(true));
    match from {
        Some(Value::String(text)) => {
            let parsing = parse_options(&ctx, &scope).await?;
            let file = read_file(text, "from", &ParseOptions { kept: Some(&|_, _| true), ..parsing.options() })?;
            draft = file.definition;
            bindings = open_bindings(&ctx, &draft, &bindings_for(&draft)).await?;
            notes = Some(file.notes);
        }
        Some(raw) => {
            let parsing = parse_options(&ctx, &scope).await?;
            let options = parsing.options();
            draft = parse_definition(raw, part, &if from_elsewhere { ParseOptions { kept: Some(&|_, _| true), ..options } } else { options })?;
            if from_elsewhere {
                bindings = bindings_to_choose(&ctx, &draft).await?;
                keep_trigger_accounts(&mut draft, None, false, &[], &mut bindings);
            }
        }
        None => {}
    }
    if !from_elsewhere && !matches!(from, Some(Value::String(_))) {
        check_named(&ctx, &draft, part, None).await?;
        new_agents_act_at_once(&mut draft, None);
    }
    with_checks_answered(&ctx, &[(draft.clone(), None)], refuse_channel_pairs(&ctx, &draft, part, None, &bindings)).await?;
    let row = insert_workflow(&ctx, &scope, NewWorkflow { name, type_, folder_id, draft, bindings, notes }).await?;
    show(&ctx, &row).await
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let scope = scope_of(&ctx);
    let row = workflow_or_404(db, &scope, str_of(&input, "id").unwrap_or(""), false, false).await?;
    let user_id = acting_user(&ctx.tenant);
    let notify = match (&user_id, &scope.sub_account_id) {
        (Some(user_id), Some(sub)) => db
            .query(
                "SELECT notify FROM workflow_failure_watchers WHERE sub_account_id = $1 AND account_id = $2 AND workflow_id = $3 AND user_id = $4",
                &[Param::from(sub), Param::from(&scope.account_id), Param::from(&row.id), Param::from(user_id)],
            )
            .await?
            .first()
            .and_then(|r| r.bool("notify")),
        _ => None,
    };
    let mut out = show(&ctx, &row).await?;
    if let Some(out) = out.as_object_mut() {
        out.insert("failureNotify".into(), json!(notify.unwrap_or(false)));
    }
    Ok(out)
}

fn new_agents_act_at_once(draft: &mut Value, old: Option<&Value>) {
    let before = old.map(steps_of).unwrap_or_default();
    for step in draft.get_mut("steps").and_then(Value::as_array_mut).into_iter().flatten() {
        if step["task"] == "agent" && step.get("approvals").is_none() {
            match before.iter().find(|b| id_of(b) == id_of(step) && b["task"] == "agent") {
                None => step["approvals"] = json!("at-once"),
                Some(had) if had.get("approvals").is_some() => step["approvals"] = had["approvals"].clone(),
                Some(_) => {}
            }
        }
    }
}

fn id_of(item: &Value) -> &str {
    item.get("id").and_then(Value::as_str).unwrap_or("")
}

struct Updated {
    row: WorkflowRow,
    old: Value,
    draft: Value,
    bindings: Vec<Value>,
    name: String,
    type_: String,
}

fn is_trigger_account(binding: &Value) -> bool {
    binding["triggerId"].is_string() && binding["path"] == json!(["options", "channelAccountId"])
}

fn keep_trigger_accounts(draft: &mut Value, chosen: Option<(&Value, bool)>, picked: bool, before: &[Value], bindings: &mut [Value]) {
    let (had, live) = chosen.map_or((Vec::new(), false), |(definition, live)| (triggers_of(definition), live));
    for trigger in draft.get_mut("triggers").and_then(Value::as_array_mut).into_iter().flatten() {
        let mut asked = bindings.iter_mut().find(|b| is_trigger_account(b) && b["triggerId"] == trigger["id"]);
        let here = had.iter().find(|t| t["id"] == trigger["id"] && t["kind"] == trigger["kind"]);
        let was = here.filter(|_| live || asked.is_some());
        let lead_form = trigger["kind"] == "lead-form.submitted";
        let Some(options) = trigger["options"].as_object_mut() else { continue };
        if picked && asked.is_none() {
            match here.filter(|here| lead_form && options.get("channelAccountId").is_some_and(|id| here["options"]["channelAccountId"] == *id)).map(|was| was["options"].get("formId")) {
                Some(Some(form)) => options.insert("formId".into(), form.clone()),
                Some(None) if live => options.shift_remove("formId"),
                _ => None,
            };
        } else if let Some(was) = was {
            for key in ["channelAccountId", "formId"].into_iter().take(if lead_form { 2 } else { 1 }) {
                match was["options"].get(key) {
                    Some(value) => options.insert(key.into(), value.clone()),
                    None => options.shift_remove(key),
                };
            }
            if let Some(asked) = asked.as_mut().filter(|a| live || !before.iter().any(|b| b["key"] == a["key"] && b["value"].is_null())) {
                asked["value"] = was["options"]["channelAccountId"].clone();
            }
        } else if lead_form && asked.is_some() {
            options.shift_remove("formId");
        }
    }
}

async fn updated(input: &Value, ctx: &Ctx) -> Result<Updated, Error> {
    let scope = scope_of(ctx);
    let row = workflow_or_404(db_of(ctx)?, &scope, str_of(input, "id").unwrap_or(""), true, false).await?;
    require_unlocked(&row)?;
    let parsing = parse_options(ctx, &scope).await?;
    let old = definition_of(&row.draft)?;
    let from_elsewhere = input.get("fromElsewhere") == Some(&Value::Bool(true));
    let carried: HashSet<(String, String)> = steps_of(&old).iter().chain(&triggers_of(&old)).flat_map(|item| refused_on_save(item).into_iter().map(|(path, _)| (id_of(item).to_owned(), path))).collect();
    let already = |id: &str, path: &str| from_elsewhere || carried.contains(&(id.to_owned(), path.to_owned()));
    let options = ParseOptions { kept: Some(&already), ..parsing.options() };
    let mut draft = old.clone();
    let mut bindings: Vec<Value> = row.bindings.clone();
    let name = match str_of(input, "name") {
        None => row.name.clone(),
        Some(name) => js_trim(name).to_owned(),
    };
    if name.is_empty() {
        return Err(invalid("name", "A workflow needs a name.").into());
    }
    let type_ = match str_of(input, "type") {
        None => row.type_.clone(),
        Some(type_) => check_type(type_, "type")?,
    };
    let based_on = input.get("basedOn").and_then(Value::as_i64);
    if let Some(definition) = input.get("definition") {
        if let Some(based_on) = based_on
            && based_on != row.revision
        {
            return Err(invalid("basedOn", format!("The draft changed since revision {based_on}; it is at revision {}. Read it again, or send a patch of the steps you changed.", row.revision)).into());
        }
        draft = parse_definition(definition, "definition", &options)?;
    }
    if from_elsewhere {
        let before = std::mem::replace(&mut bindings, bindings_to_choose(ctx, &draft).await?);
        for binding in bindings.iter_mut().filter(|b| !is_trigger_account(b)) {
            let Some(chosen) = before.iter().find(|b| b.get("key") == binding.get("key")).and_then(|b| b.get("value")).and_then(Value::as_str) else { continue };
            draft = apply_binding(&draft, binding, chosen);
            binding["value"] = json!(chosen);
        }
        let live = match row.live_version.filter(|_| row.status == "published") {
            Some(number) => version_of(db_of(ctx)?, &row.account_id, &row.id, number).await?,
            None => None,
        };
        keep_trigger_accounts(&mut draft, Some(live.as_ref().map_or((&old, false), |l| (&l.definition, true))), input.get("accountsChosen") == Some(&Value::Bool(true)), &before, &mut bindings);
    }
    if let Some(patch) = input.get("patch") {
        draft = apply_patch(&draft, patch, based_on, &row.step_revisions, &options)?;
    }
    if let Some(replace) = input.get("replace") {
        let find = str_of(replace, "find").unwrap_or("");
        let (replaced, changed) = replace_text(&draft, find, str_of(replace, "with").unwrap_or(""));
        if changed == 0 {
            return Err(invalid("replace.find", format!("No step or trigger holds \"{find}\".")).into());
        }
        draft = definition_of(&replaced)?;
    }
    if let Some(Value::Object(chosen)) = input.get("bindings") {
        for (key, value) in chosen {
            let value = value.as_str().unwrap_or("").to_owned();
            let Some(at) = bindings.iter().position(|b| b.get("key").and_then(Value::as_str) == Some(key.as_str())) else {
                return Err(invalid(format!("bindings.{key}"), format!("This workflow has no binding {key}.")).into());
            };
            let binding = bindings[at].clone();
            require_bound(ctx, &binding, &value, &row.id, &draft).await?;
            let mut set = binding.clone();
            if let Some(set) = set.as_object_mut() {
                set.insert("value".into(), json!(value));
            }
            bindings[at] = set;
            draft = apply_binding(&draft, &binding, &value);
        }
    }
    if !from_elsewhere {
        draft = without_ignored(&draft, &old);
        new_agents_act_at_once(&mut draft, Some(&old));
        let (before, now) = (references(&old), references(&draft));
        bindings.retain(|b| now.iter().any(|r| b["key"] == r.key.as_str()));
        for picked in now.iter().filter(|r| !before.iter().any(|b| b.key == r.key && b.value == r.value)) {
            if let Some(choice) = bindings.iter_mut().find(|b| b["key"] == picked.key.as_str()) {
                choice["value"] = json!(picked.value);
            }
        }
    }
    let bindings = live_bindings(&draft, &bindings);
    Ok(Updated { row, old, draft, bindings, name, type_ })
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let first = updated(&input, &ctx).await?;
    if !has_checks(&first.draft, &first.old) {
        return save_update(&input, &ctx, first).await;
    }
    with_checks_answered(&ctx, &[(first.draft, Some(first.old))], async { save_update(&input, &ctx, updated(&input, &ctx).await?).await }).await
}

async fn save_update(input: &Value, ctx: &Ctx, update: Updated) -> Result<Value, Error> {
    let Updated { row, old, draft, bindings, name, type_ } = update;
    let draft_changed = !same_work(&draft, &old);
    let from_elsewhere = input.get("fromElsewhere") == Some(&Value::Bool(true));
    if draft_changed {
        if !from_elsewhere {
            check_named(ctx, &draft, "definition", Some(&old)).await?;
        }
    }
    if draft_changed || input.get("bindings").is_some() {
        refuse_channel_pairs(ctx, &draft, "definition", Some(&old), &bindings).await?;
    }
    if !draft_changed && name == row.name && type_ == row.type_ && same(Some(&Value::Array(bindings.clone())), Some(&Value::Array(row.bindings.clone()))) {
        return Ok(kept(ctx, show(ctx, &row).await?));
    }
    let next = save_workflow(
        ctx,
        &row,
        Change { name: Some(name), type_: Some(type_), draft: Some(draft), replaces: input.get("definition").is_some(), bindings: Some(bindings), ..Change::default() },
    )
    .await?;
    show(ctx, &next).await
}

async fn validate(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let scope = scope_of(&ctx);
    let row = workflow_or_404(db_of(&ctx)?, &scope, str_of(&input, "id").unwrap_or(""), false, false).await?;
    let problems = with_checks_answered(&ctx, &[(definition_of(&row.draft)?, None)], problems_of(&ctx, &row, None, false, true)).await?;
    let draft = definition_of(&row.draft)?;
    let mut warnings = merge_field_warnings(&ctx, &scope, &draft).await?;
    warnings.extend(readiness_warnings(&ctx, &scope, &draft).await?);
    Ok(json!({ "problems": problems, "warnings": warnings }))
}

pub async fn inside_of(db: &Db, live: &WorkflowRow) -> Result<Option<Value>, Error> {
    let found = db
        .query(
            "SELECT count(*) FILTER (WHERE e.version = $3) AS moved, count(*) FILTER (WHERE e.version < $3 AND p.lease_until <= now()) AS gone, count(*) FILTER (WHERE p.lease_until > now()) AS busy
               FROM workflow_enrollments e
               JOIN engine.pending p ON p.sub_account_id = e.sub_account_id AND p.account_id = e.account_id AND p.enrollment_id = e.id
              WHERE e.account_id = $1 AND e.workflow_id = $2 AND e.status = 'active' AND NOT e.test AND e.deleted_at IS NULL",
            &[Param::from(&live.account_id), Param::from(&live.id), Param::from(live.live_version)],
        )
        .await?;
    let count = |column: &str| found.first().and_then(|row| row.i64(column)).unwrap_or(0);
    let (moved, gone, busy) = (count("moved"), count("gone"), count("busy"));
    if moved + gone + busy == 0 {
        return Ok(None);
    }
    let words = [
        (moved, if moved == 1 { "1 person inside goes on with the new version.".to_owned() } else { format!("{moved} people inside go on with the new version.") }),
        (gone, if gone == 1 { "1 stays on the old one: their step is gone.".to_owned() } else { format!("{gone} stay on the old one: their step is gone.") }),
        (busy, if busy == 1 { "1 was in the middle of a step and finishes the old one.".to_owned() } else { format!("{busy} were in the middle of a step and finish the old one.") }),
    ];
    let words: Vec<String> = words.into_iter().filter(|(count, _)| *count > 0).map(|(_, words)| words).collect();
    Ok(Some(json!({ "words": words.join(" "), "moved": moved, "stepGone": gone, "midStep": busy })))
}

pub fn inside_schema() -> z::Schema {
    z::object([("words", z::string()), ("moved", z::number().int()), ("stepGone", z::number().int()), ("midStep", z::number().int())])
}

async fn publish(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let scope = scope_of(&ctx);
    let id = str_of(&input, "id").unwrap_or("");
    let row = workflow_or_404(db_of(&ctx)?, &scope, id, false, false).await?;
    require_unlocked(&row)?;
    let from_elsewhere = input.get("fromElsewhere") == Some(&Value::Bool(true));
    with_checks_answered(&ctx, &[(definition_of(&row.draft)?, None)], publish_locked(&ctx, &scope, id, from_elsewhere)).await
}

async fn publish_locked(ctx: &Ctx, scope: &Scope, id: &str, from_elsewhere: bool) -> Result<Value, Error> {
    let row = workflow_or_404(db_of(ctx)?, scope, id, true, false).await?;
    require_unlocked(&row)?;
    let (next, version) = publish_row(ctx, &row, None, !from_elsewhere).await?;
    let draft = definition_of(&row.draft)?;
    let mut warnings = merge_field_warnings(ctx, scope, &draft).await?;
    if from_elsewhere {
        warnings.extend(unready_problems(ctx, scope, &draft).await?);
    }
    warnings.extend(readiness_warnings(ctx, scope, &draft).await?);
    let mut out = json!({});
    if !warnings.is_empty() {
        let said: Vec<&str> = warnings.iter().filter_map(|w| w.get("message").and_then(Value::as_str)).collect();
        out["attention"] = json!(format!("The workflow is live. Tell the User what may not go as they expect: {}", said.join(" ")));
    }
    out["warnings"] = json!(warnings);
    out["version"] = version;
    if let Some(inside) = inside_of(db_of(ctx)?, &next).await? {
        out["inside"] = inside;
    }
    out["workflow"] = show(ctx, &next).await?;
    Ok(out)
}

async fn clear_attention(db: &Db, row: &WorkflowRow) -> Result<Map<String, Value>, Error> {
    db.query("UPDATE workflow_attention SET step_id = NULL, open = '{}' WHERE account_id = $1 AND workflow_id = $2", &[Param::from(&row.account_id), Param::from(&row.id)]).await?;
    let keys = json!([stopped_key(&row.id), without_key(&row.id), let_in_once_key(&row.id), unreadable_key(&row.id), format!("workflow-stopped:{}", row.id), format!("workflow-no-owner:{}", row.id)]);
    Ok(Map::from_iter([("workflowId".to_owned(), json!(row.id)), ("attentionResolved".to_owned(), keys)]))
}

async fn discard(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let row = workflow_or_404(db, &scope_of(&ctx), str_of(&input, "id").unwrap_or(""), true, false).await?;
    require_unlocked(&row)?;
    let Some(live_version) = row.live_version else { return Ok(kept(&ctx, show(&ctx, &row).await?)) };
    let live = version_of(db, &row.account_id, &row.id, live_version).await?;
    let definition = definition_of(&live.map(|l| l.definition).unwrap_or_else(|| json!({})))?;
    let type_ = sent_type(db, &row).await?.unwrap_or_else(|| row.type_.clone());
    if type_ == row.type_ && same_work(&definition, &definition_of(&row.draft)?) {
        return Ok(kept(&ctx, show(&ctx, &row).await?));
    }
    let next = save_workflow(&ctx, &row, Change { type_: Some(type_), draft: Some(definition), replaces: true, ..Change::default() }).await?;
    show(&ctx, &next).await
}

async fn change_state(input: Value, ctx: Ctx, from: &[&str], to: &str, refusal: &str) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let row = workflow_or_404(db, &scope_of(&ctx), str_of(&input, "id").unwrap_or(""), true, false).await?;
    if row.status == to {
        return Ok(kept(&ctx, show(&ctx, &row).await?));
    }
    if !from.contains(&row.status.as_str()) {
        return Err(invalid("id", refusal.replacen("{status}", &row.status, 1)).into());
    }
    let next = save_workflow(&ctx, &row, Change { status: Some(to.to_owned()), ..Change::default() }).await?;
    if to == "unpublished" && (row.status == "paused" || input.get("stop") == Some(&Value::Bool(true))) {
        let held = find_enrollments(db, "e.account_id = $1 AND e.workflow_id = $2 AND e.status = 'active' FOR UPDATE OF e", &[Param::from(&row.account_id), Param::from(&row.id)], true).await?;
        end_enrollments(&ctx, &held, UNPUBLISHED_REASON).await?;
    }
    if to == "unpublished" {
        ctx.activity.event(BusinessEventInput::new("workflows.attention.cleared", clear_attention(db, &row).await?));
    }
    if row.status == "paused" {
        let mut data = Map::new();
        data.insert("workflowId".into(), json!(row.id));
        data.insert("attentionResolved".into(), json!(loop_key(&row.id)));
        ctx.activity.event(BusinessEventInput::new("workflows.loop.cleared", data));
    }
    show(&ctx, &next).await
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let row = delete_row(&ctx, db, &scope_of(&ctx), str_of(&input, "id").unwrap_or(""), input.get("confirm").and_then(Value::as_bool).unwrap_or(false)).await?;
    show(&ctx, &row).await
}

async fn restore(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = workflow_or_404(db_of(&ctx)?, &scope_of(&ctx), str_of(&input, "id").unwrap_or(""), true, true).await?;
    if row.deleted_at.is_none() {
        return Err(ToolError::new(ErrorCode::NotFound, "Not found.").into());
    }
    let next = save_workflow(&ctx, &row, Change { deleted_at: Some(None), status: Some("draft".to_owned()), live_version: Some(None), ..Change::default() }).await?;
    show(&ctx, &next).await
}

fn unique_reads(reads: &[&'static str]) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    for read in reads {
        if !out.contains(read) {
            out.push(read);
        }
    }
    out
}

fn state_tool(name: &'static str, title: &'static str, description: &'static str, from: &'static [&'static str], to: &'static str, refusal: &'static str) -> Tool {
    workflow_tool(Tool {
        name,
        title,
        description,
        input: z::object([("id", id())]),
        output: workflow(),
        scope: ToolScope::Either,
        tables: vec!["workflows", "workflow_enrollments", "workflow_pauses"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        includes: vec!["settings.get"],
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(move |input, ctx| change_state(input, ctx, from, to, refusal)),
        ..Tool::default()
    })
}

fn from_elsewhere() -> Schema {
    z::boolean().optional().describe("The definition comes from another Sub-account: whatever it names that is not here becomes a binding to choose before publishing.")
}

pub fn tools() -> Vec<Tool> {
    let create_tool = workflow_tool(Tool {
        name: "workflows.create",
        title: "Create a workflow",
        description: CREATE_DESCRIPTION.as_str(),
        input: z::object([
            ("name", z::string()),
            ("type", z::string().describe("What its messages are sent for: \"marketing\", or \"informational:<category>\" such as \"informational:reminders\".")),
            ("folderId", id().optional()),
            ("definition", definition_input().optional().describe("The whole workflow: its triggers and steps, as workflows.get answers them.")),
            ("from", z::union(vec![z::string(), definition_input()]).optional().describe("An exported workflow file's text.")),
            ("fromElsewhere", from_elsewhere()),
        ]),
        output: workflow(),
        scope: ToolScope::Either,
        tables: vec!["workflows"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Create },
        examples: vec![json!({ "name": "Welcome series", "type": "marketing" })],
        handler: handler(create),
        ..Tool::default()
    });
    let get_tool = workflow_tool(Tool {
        name: "workflows.get",
        title: "Read a workflow",
        description: "A workflow with its draft definition, live version, bindings, notes and counts, and whether you chose a Notification when one of its steps fails (failureNotify, workflows.failure-notifications.set).",
        input: z::object([("id", id())]),
        output: workflow().extend([("failureNotify", z::boolean())]),
        scope: ToolScope::Either,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(get),
        ..Tool::default()
    });
    let update_tool = workflow_tool(Tool {
        name: "workflows.update",
        title: "Change a workflow's draft",
        description: UPDATE_DESCRIPTION.as_str(),
        input: z::object([
            ("id", id()),
            ("basedOn", z::number().int().optional()),
            ("name", z::string().optional()),
            ("type", z::string().optional()),
            ("definition", definition_input().optional()),
            ("fromElsewhere", from_elsewhere()),
            ("accountsChosen", z::boolean().optional().describe("With fromElsewhere: the accounts its triggers name were chosen for this Sub-account, so they replace the ones there now.")),
            (
                "patch",
                z::object([
                    ("steps", z::array(z::record(z::string(), z::unknown())).optional()),
                    ("removeSteps", z::array(key()).optional()),
                    ("triggers", z::array(z::record(z::string(), z::unknown())).optional()),
                    ("removeTriggers", z::array(key()).optional()),
                    ("settings", settings_input().optional()),
                ])
                .optional(),
            ),
            ("replace", z::object([("find", z::string().min(1)), ("with", z::string())]).optional()),
            ("bindings", z::record(z::string(), id()).optional()),
        ]),
        output: workflow(),
        scope: ToolScope::Either,
        tables: vec!["workflows", "workflow_draft_points"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "id": EXAMPLE_ID, "name": "Welcome series" })],
        handler: handler(update),
        ..Tool::default()
    });
    let mut validate_reads: Vec<&'static str> = READINESS_READS.to_vec();
    validate_reads.extend(TRIGGER_OPTION_READS);
    let validate_tool = workflow_tool(Tool {
        name: "workflows.validate",
        title: "Check a draft",
        description: "Every problem that stops the draft from being published, each with the place in the definition it is about, and the warnings that do not: no trigger, so nothing starts it, a merge field nothing knows (it will be empty, or its fallback, when the step runs), a [blank in square brackets] still to fill in, a review request with no review link that works, texts and calls while there is no number (a text is skipped, a call takes its \"failed\" branch and without one the run ends there), and a tag it looks for that nobody has and nothing adds. A step that would fail for everyone is a problem: it calls or writes from a number or account that is gone or disconnected, or on a Channel the Sub-account has no account for, its AI agent is not live, its From address cannot send, or a Book appointment step's given time is no date and time (a date alone names none).",
        input: z::object([("id", id())]),
        output: z::object([("problems", z::array(problem())), ("warnings", z::array(problem()))]),
        scope: ToolScope::Either,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::View },
        includes: validate_reads.clone(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(validate),
        ..Tool::default()
    });
    let mut publish_reads = validate_reads;
    publish_reads.extend(["settings.get", ACCOUNT_PLAN_LIMIT]);
    let publish_tool = workflow_tool(Tool {
        name: "workflows.publish",
        title: "Publish a workflow",
        description: "Run workflows.validate first and solve every problem it names: a person may be asked to approve a publish that is then refused. Publishes the draft as a new Workflow version, live at once for new Enrollments; the people inside go on with it from the step where they are, a wait counting from when it began, and inside.words says so: tell the person. One whose step is gone stays on the old version (workflows.enrollments.list with behind finds them). Refused with every problem in the draft, a step that would fail for everyone included, or when the publisher's Role lacks a right a step needs, or when it would start running past the Account's Plan's limit on active workflows (Free: 5 published or paused), naming the limit and the Plan that allows more. A merge field nothing knows never refuses it: it is answered in warnings (as workflows.validate names it first), and renders empty or as its fallback. Nor does a tag it looks for that nobody has and nothing adds, which warnings names too: build what adds it, or tell the person, before saying the workflow does its work. An internal assistant's publish waits for a person's approval, and is refused while a step holds a [blank in square brackets] it left to fill in.",
        input: z::object([
            ("id", id()),
            ("fromElsewhere", z::boolean().optional().describe("The workflow was copied from another Sub-account: it goes live although a number, account or AI agent its steps use is not there yet, with a warning for each.")),
        ]),
        output: z::object([("attention", z::string().optional().describe("What of the live workflow will not work, will not go out or may surprise the User, and why. Absent when nothing is amiss.")), ("workflow", workflow()), ("version", version_summary_schema()), ("warnings", z::array(problem())), ("inside", inside_schema().optional())]),
        scope: ToolScope::Either,
        tables: vec!["workflows", "workflow_versions", "workflow_enrollments", "workflow_attention"],
        action_class: ActionClass::Reversible,
        undo: UndoRule::none("Roll back to an earlier version, or unpublish the workflow, instead."),
        permission: Permission { module: MODULE, action: RoleAction::Publish },
        sensitive: Some(PUBLISHES),
        includes: unique_reads(&publish_reads),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(publish),
        ..Tool::default()
    });
    let discard_tool = workflow_tool(Tool {
        name: "workflows.drafts.discard",
        title: "Discard a draft",
        description: "Puts the draft back to the live version, dropping every unpublished change.",
        input: z::object([("id", id())]),
        output: workflow(),
        scope: ToolScope::Either,
        tables: vec!["workflows", "workflow_draft_points"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(discard),
        ..Tool::default()
    });
    let pause = state_tool(
        "workflows.pause",
        "Pause a workflow",
        "Pauses a published workflow: Enrollments hold where they are until it is resumed, and whoever its triggers match meanwhile is not enrolled, then or later.",
        &["published"],
        "paused",
        "Only a published workflow can be paused; this one is {status}.",
    );
    let resume = state_tool(
        "workflows.resume",
        "Resume a workflow",
        "Resumes a paused workflow: Enrollments carry on from where they held. Whoever its triggers matched while it was paused is not enrolled; add them with workflows.enrol.",
        &["paused"],
        "published",
        "Only a paused workflow can be resumed; this one is {status}.",
    );
    let mut unpublish = state_tool(
        "workflows.unpublish",
        "Unpublish a workflow",
        "Stops a published workflow: nothing new enrols, and runs going on carry on to their end, or end now with stop. A paused workflow's held runs end with the reason \"workflow unpublished\"; undoing the unpublish leaves ended runs ended. Its versions stay in its history.",
        &["published", "paused"],
        "unpublished",
        "Only a published workflow can be unpublished; this one is {status}.",
    );
    unpublish.input = z::object([("id", id()), ("stop", z::boolean().default(false))]);
    let remove_tool = workflow_tool(Tool {
        name: "workflows.delete",
        title: "Delete a workflow",
        description: "Moves a workflow to the trash, where it can be restored. With active Enrollments it needs confirm, and they end with the reason \"workflow deleted\".",
        input: z::object([("id", id()), ("confirm", z::boolean().default(false))]),
        output: workflow(),
        scope: ToolScope::Either,
        tables: vec!["workflows", "workflow_enrollments"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Delete },
        examples: vec![json!({ "id": EXAMPLE_ID, "confirm": true })],
        handler: handler(remove),
        ..Tool::default()
    });
    let restore_tool = workflow_tool(Tool {
        name: "workflows.restore",
        title: "Restore a workflow",
        description: "Brings a workflow back from the trash as a draft, with its version history.",
        input: z::object([("id", id())]),
        output: workflow(),
        scope: ToolScope::Either,
        tables: vec!["workflows"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Delete },
        includes: vec!["settings.get"],
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(restore),
        ..Tool::default()
    });
    vec![create_tool, get_tool, update_tool, validate_tool, publish_tool, discard_tool, pause, resume, unpublish, remove_tool, restore_tool]
}

pub async fn delete_row(ctx: &Ctx, db: &Db, scope: &Scope, id: &str, confirm: bool) -> Result<WorkflowRow, Error> {
    let row = workflow_or_404(db, scope, id, true, true).await?;
    if row.deleted_at.is_some() {
        ctx.activity.keep();
        return Ok(row);
    }
    let active = find_enrollments(db, "e.account_id = $1 AND e.workflow_id = $2 AND e.status = 'active' AND NOT e.test FOR UPDATE OF e", &[Param::from(&row.account_id), Param::from(&row.id)], true).await?;
    if !active.is_empty() && !confirm {
        return Err(invalid(
            "confirm",
            format!("This workflow has {} active Enrollment{}; they end with the reason \"workflow deleted\". Send confirm to delete it.", active.len(), if active.len() == 1 { "" } else { "s" }),
        )
        .into());
    }
    end_enrollments(ctx, &active, "workflow deleted").await?;
    ctx.activity.event(BusinessEventInput::new("workflows.attention.cleared", clear_attention(db, &row).await?));
    let now = database_now(db).await.map_err(Error::from)?;
    save_workflow(ctx, &row, Change { deleted_at: Some(Some(iso_ms(now))), ..Change::default() }).await
}

pub async fn folder_or_404(db: &Db, scope: &Scope, id: &str) -> Result<(), Error> {
    let rows = db
        .query(
            "SELECT 1 FROM workflow_folders WHERE account_id = $1 AND sub_account_id IS NOT DISTINCT FROM $2 AND id = $3 AND deleted_at IS NULL",
            &[Param::from(&scope.account_id), Param::from(scope.sub_account_id.clone()), Param::from(id)],
        )
        .await?;
    if rows.is_empty() {
        return Err(ToolError::new(ErrorCode::NotFound, "Not found.").into());
    }
    Ok(())
}

fn list_of(patch: &Value, key: &str) -> Vec<Value> {
    patch.get(key).and_then(Value::as_array).cloned().unwrap_or_default()
}

fn names_of(patch: &Value, key: &str) -> Vec<String> {
    patch.get(key).and_then(Value::as_array).map(|l| l.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
}

fn apply_patch(draft: &Value, patch: &Value, based_on: Option<i64>, revisions: &Value, options: &ParseOptions) -> Result<Value, Error> {
    let parsed = parse_definition(&json!({ "steps": list_of(patch, "steps"), "triggers": list_of(patch, "triggers"), "settings": patch.get("settings") }), "patch", options)?;
    let parsed_steps = steps_of(&parsed);
    let parsed_triggers = triggers_of(&parsed);
    let (remove_steps, remove_triggers) = (names_of(patch, "removeSteps"), names_of(patch, "removeTriggers"));
    let theirs_all = items_of(draft);
    let mut conflicts: Vec<FieldProblem> = Vec::new();
    let asked = [("steps", &parsed_steps), ("triggers", &parsed_triggers)].into_iter().flat_map(|(part, items)| items.iter().map(move |item| (part, id_of(item), Some(item))));
    let removed = [("removeSteps", &remove_steps), ("removeTriggers", &remove_triggers)].into_iter().flat_map(|(part, ids)| ids.iter().map(move |id| (part, id.as_str(), None)));
    for (part, item_id, mine) in asked.chain(removed) {
        let theirs = theirs_all.iter().find(|s| id_of(s) == item_id);
        let revised = revisions.get(item_id).and_then(Value::as_i64).unwrap_or(0);
        let Some(based_on) = based_on.filter(|n| revised > *n && !same(theirs, mine)) else { continue };
        let now = theirs.map_or_else(|| "it was removed".to_owned(), |theirs| format!("it now reads {}", stringify(theirs)));
        conflicts.push(FieldProblem::new(format!("patch.{part}.{item_id}"), format!("Someone changed {item_id} since revision {based_on}; {now}. Read the draft again before changing it.")));
    }
    if !conflicts.is_empty() {
        return Err(invalid_fields(conflicts, None).into());
    }
    let mut steps: Vec<Value> = steps_of(draft).into_iter().filter(|s| !remove_steps.iter().any(|r| r == id_of(s))).collect();
    for step in parsed_steps {
        match steps.iter().position(|s| id_of(s) == id_of(&step)) {
            Some(at) => steps[at] = step,
            None => steps.push(step),
        }
    }
    let mut triggers: Vec<Value> = triggers_of(draft).into_iter().filter(|t| !remove_triggers.iter().any(|r| r == id_of(t))).collect();
    for trigger in parsed_triggers {
        match triggers.iter().position(|t| id_of(t) == id_of(&trigger)) {
            Some(at) => triggers[at] = trigger,
            None => triggers.push(trigger),
        }
    }
    let mut settings = draft.get("settings").cloned().unwrap_or(Value::Null);
    if let Some(Value::Object(more)) = patch.get("settings") {
        let mut merged = settings.as_object().cloned().unwrap_or_default();
        for (k, v) in more {
            merged.insert(k.clone(), v.clone());
        }
        settings = SETTINGS.parse(&Value::Object(merged)).map_err(|issues| {
            Error::from(invalid_fields(
                issues
                    .iter()
                    .map(|issue| {
                        let mut path = vec!["patch".to_owned(), "settings".to_owned()];
                        path.extend(issue.path.iter().map(ToString::to_string));
                        FieldProblem::new(path.join("."), issue.message.clone())
                    })
                    .collect(),
                None,
            ))
        })?;
    }
    let mut next = draft.as_object().cloned().unwrap_or_default();
    next.insert("format".into(), json!(FORMAT));
    next.insert("steps".into(), Value::Array(steps));
    next.insert("triggers".into(), Value::Array(triggers));
    next.insert("settings".into(), settings);
    definition_of(&Value::Object(next))
}

fn people_in(definition: &Value) -> impl Iterator<Item = Reference> {
    references(definition).into_iter().filter(|r| r.kind == "user" && !r.value.is_empty() && merge_fields(&json!(r.value)).is_empty())
}

async fn check_named(ctx: &Ctx, draft: &Value, prefix: &str, previous: Option<&Value>) -> Result<(), Error> {
    let previous_calendars: HashMap<String, Value> = previous
        .map(|p| {
            triggers_of(p)
                .into_iter()
                .filter(|t| t.get("kind").and_then(Value::as_str) == Some("appointment.rescheduled"))
                .map(|t| (id_of(&t).to_owned(), t.get("options").and_then(|o| o.get("calendarId")).cloned().unwrap_or(Value::Null)))
                .collect()
        })
        .unwrap_or_default();
    let mut refs: Vec<ObjectReference> = Vec::new();
    for (i, trigger) in triggers_of(draft).iter().enumerate() {
        let Some(Value::String(calendar)) = trigger.get("options").and_then(|o| o.get("calendarId")) else { continue };
        if trigger.get("kind").and_then(Value::as_str) != Some("appointment.rescheduled") || js_trim(calendar).is_empty() {
            continue;
        }
        if previous_calendars.get(id_of(trigger)).and_then(Value::as_str) == Some(calendar.as_str()) {
            continue;
        }
        refs.push(ObjectReference {
            path: format!("{prefix}.triggers.{i}.options.calendarId"),
            id: calendar.clone(),
            label: "a Calendar".to_owned(),
            lookup: ReferenceLookup::Tool { tool: "calendars.get".to_owned(), input: None, found: None, next: None },
        });
    }
    let known: HashSet<String> = previous.map(|p| people_in(p).map(|r| r.value).collect()).unwrap_or_default();
    refs.extend(people_in(draft).filter(|r| !known.contains(&r.value)).map(|r| ObjectReference {
        path: reference_path(&r).replacen("definition", prefix, 1),
        id: r.value,
        label: r.label,
        lookup: ReferenceLookup::Staff,
    }));
    if refs.is_empty() {
        return Ok(());
    }
    let problems = unresolved_references(ctx, &refs).await?;
    if !problems.is_empty() {
        return Err(invalid_fields(problems.iter().map(|p| FieldProblem::new(p.reference.path.clone(), p.message.clone())).collect(), None).into());
    }
    Ok(())
}

async fn refuse_channel_pairs(ctx: &Ctx, definition: &Value, prefix: &str, before: Option<&Value>, bindings: &[Value]) -> Result<(), Error> {
    let (mut unknown, mut mixed) = channel_account_problems(ctx, definition, prefix).await?;
    for problems in [&mut unknown, &mut mixed] {
        problems.retain(|p| !bindings.iter().any(|b| b["value"].is_null() && chooses_account(b, p)));
    }
    if !unknown.is_empty() {
        return Err(ToolError::new(ErrorCode::NotFound, "Not found.").with_fields(unknown.iter().map(|u| FieldProblem::new(str_of(u, "path").unwrap_or(""), "Not found.")).collect()).into());
    }
    let mut problems: Vec<FieldProblem> = mixed.iter().map(|p| FieldProblem::new(str_of(p, "path").unwrap_or(""), str_of(p, "message").unwrap_or(""))).collect();
    problems.extend(
        saved_input_problems(ctx, definition, before).await?.into_iter().map(|p| FieldProblem::new(format!("{prefix}.steps.{}.{}", p.index, p.path), p.message)),
    );
    if !problems.is_empty() {
        let message: Vec<String> = problems.iter().map(|p| p.message.clone()).collect();
        return Err(ToolError::new(ErrorCode::InvalidInput, message.join(" ")).with_fields(problems).into());
    }
    Ok(())
}

async fn require_bound(ctx: &Ctx, binding: &Value, id: &str, self_id: &str, definition: &Value) -> Result<(), Error> {
    let kind = binding.get("kind").and_then(Value::as_str).unwrap_or("");
    let key = binding.get("key").and_then(Value::as_str).unwrap_or("");
    let path: Vec<Value> = binding.get("path").and_then(Value::as_array).cloned().unwrap_or_default();
    let lookup = choice_lookup(kind, binding.get("triggerId").and_then(Value::as_str), binding.get("stepId").and_then(Value::as_str), &path, definition);
    let found = if kind == "workflow" && id == self_id {
        true
    } else if let Some(lookup) = lookup {
        let refs = [ObjectReference { path: format!("bindings.{key}"), id: id.to_owned(), label: binding.get("label").and_then(Value::as_str).unwrap_or("").to_owned(), lookup }];
        !unresolved_references(ctx, &refs).await?.is_empty()
    } else {
        false
    };
    if found {
        return Err(ToolError::new(ErrorCode::NotFound, "Not found.").with_fields(vec![FieldProblem::new(format!("bindings.{key}"), "Not found.")]).into());
    }
    Ok(())
}
