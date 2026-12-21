// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap};
use std::sync::LazyLock;

use madops_base::context::{BusinessEventInput, Ctx, kept};
use madops_base::db::{Db, Param, database_now};
use madops_base::error::{Error, ErrorCode, FieldProblem, ToolError};
use madops_base::json::{iso_ms, stringify};
use madops_base::record::references::{ObjectReference, ReferenceLookup, unresolved_references};
use madops_base::record::util::{ACCOUNT_PLAN_LIMIT, EXAMPLE_ID, acting_user};
use madops_base::tool::{ActionClass, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, ToolScope, handler};
use madops_base::z::{self, js_trim};
use serde_json::{Map, Value, json};

use crate::contracts::contracts_for;
use crate::definition::{ParseOptions, ProblemContext, apply_binding, bindings_for, draft_problems, invalid_fields, live_bindings, parse_definition, refusal_path, replace_text, same, steps_of, triggers_of};
use crate::enrollments::{UNPUBLISHED_REASON, end_enrollments, find_enrollments};
use crate::inbound::unsigned_address_problems;
use crate::js::Obj;
use crate::publishing::{READINESS_READS, TRIGGER_OPTION_READS, channel_pair_problems, looked_up_problems, lookup_of, merge_field_warnings, no_owner_key, pins_of, readiness_warnings, require_step_rights, saved_input_problems, stopped_key, unknown_senders};
use crate::running::loop_key;
use crate::schemas::{SETTINGS, definition_example, definition_input, id, key, problem, version_summary as version_summary_schema, workflow};
use crate::store::{Change, NewWorkflow, Scope, WorkflowRow, Shown, add_version, db_of, forbidden, insert_workflow, invalid, parse_definition_value, save_workflow, scope_of, to_workflow, version_of, version_summary, workflow_or_404};
use crate::tools::common::{MODULE, check_type, closed_tool_reason, date_fields_of, hook_base, may_do, step_contracts, workflow_tool};
use crate::tools::files::read_file;

pub async fn show(ctx: &Ctx, row: &WorkflowRow) -> Result<Value, Error> {
    let scope = Scope { account_id: row.account_id.clone(), sub_account_id: row.sub_account_id.clone() };
    let may_edit = may_do(ctx, &scope, MODULE, RoleAction::Edit).await?;
    let base = hook_base();
    to_workflow(db_of(ctx)?, row, Shown { folders: None, may_edit, hook_base: Some(&base) }).await
}

pub struct Parsing {
    dates: Box<dyn Fn(&str) -> Option<BTreeSet<String>> + Send + Sync>,
}

impl Parsing {
    pub fn options(&self) -> ParseOptions<'_> {
        ParseOptions { closed_tool: Some(&closed_tool_reason), date_fields: Some(&*self.dates) }
    }
}

pub async fn parse_options(ctx: &Ctx, scope: &Scope) -> Result<Parsing, Error> {
    let dates: BTreeSet<String> = date_fields_of(db_of(ctx)?, scope).await?.into_iter().collect();
    Ok(Parsing { dates: Box::new(move |_| Some(dates.clone())) })
}

fn definition_of(raw: &Value) -> Result<Value, Error> {
    parse_definition_value(raw)
}

pub async fn problems_of(ctx: &Ctx, row: &WorkflowRow, definition: Option<&Value>, rollback: bool) -> Result<Vec<Value>, Error> {
    let scope = Scope { account_id: row.account_id.clone(), sub_account_id: row.sub_account_id.clone() };
    let draft = definition_of(&row.draft)?;
    let definition = definition.unwrap_or(&draft);
    let is_draft = same(Some(definition), Some(&draft));
    let bindings = if is_draft { live_bindings(definition, &row.bindings) } else { Vec::new() };
    let mut out = draft_problems(definition, &ProblemContext { workflow_id: &row.id, bindings: &bindings, rollback: Some(rollback) });
    out.extend(looked_up_problems(ctx, &scope, &row.id, definition).await?);
    out.extend(unsigned_address_problems(db_of(ctx)?, &row.inbound, definition).await?);
    Ok(out)
}

fn require_unlocked(row: &WorkflowRow) -> Result<(), Error> {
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

pub async fn publish_row(ctx: &Ctx, row: &WorkflowRow, from: Option<PublishFrom>) -> Result<(WorkflowRow, Value), Error> {
    let definition = match &from {
        Some(from) => from.definition.clone(),
        None => definition_of(&row.draft)?,
    };
    let problems = problems_of(ctx, row, Some(&definition), from.is_some()).await?;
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
    let db = db_of(ctx)?;
    let kind = if from.is_some() { "rollback" } else { "publish" };
    let version = add_version(db, row, &definition, kind, from.as_ref().map(|f| f.copied_from), &pins, &contracts, None).await?;
    let status = if row.status == "paused" { "paused" } else { "published" };
    let next = save_workflow(ctx, row, Change { live_version: Some(Some(version.number)), status: Some(status.to_owned()), ..Change::default() }).await?;
    db.query("UPDATE workflow_attention SET step_id = NULL WHERE account_id = $1 AND workflow_id = $2 AND step_id IS NOT NULL", &[Param::from(&row.account_id), Param::from(&row.id)]).await?;
    let mut data = Map::new();
    data.insert("workflowId".into(), json!(row.id));
    data.insert("version".into(), json!(version.number));
    data.insert("attentionResolved".into(), json!(stopped_key(&row.id)));
    ctx.activity.event(BusinessEventInput::new("workflows.published", data));
    let mut cleared = Map::new();
    cleared.insert("workflowId".into(), json!(row.id));
    cleared.insert("attentionResolved".into(), json!(no_owner_key(&row.id)));
    ctx.activity.event(BusinessEventInput::new("workflows.no-owner.cleared", cleared));
    Ok((next, version_summary(&version)))
}

pub const PUBLISHES: Sensitivity = Sensitivity { kind: SensitiveKind::BulkSend, applies_to: None, agents_only: true, agents_at_run_time: false };

static DEFINITION_HELP: LazyLock<String> = LazyLock::new(|| {
    format!(
        "A definition is {{ \"format\": 1, \"triggers\": [...], \"steps\": [...], \"settings\": {{}} }}: each trigger is {{ \"id\", \"kind\" (workflows.triggers.list names them and their options), \"options\", \"filter\": null, \"start\": <the id of the first step> }}, and each step is {{ \"id\", \"kind\" (workflows.steps.list names them, and gives the fields of the kinds it is asked for), ..., \"next\": <the id of the step after it, or null at the end> }}. For example, two days after a tag is added, find the open Opportunity, mark the conversation read, log the follow-up call and add another tag: {}. A tool step calls any tool of workflows.tools.list, which gives the inputs of the tools it is asked for; workflows.validate names every problem of a draft by step and field.",
        stringify(&definition_example())
    )
});

static CREATE_DESCRIPTION: LazyLock<String> = LazyLock::new(|| {
    format!(
        "Adds a draft workflow, in the Sub-account or (at Account scope) for the whole Account, from a blank canvas or a ready-made definition: an exported file's text, or a Workflow definition. A file's references to another Sub-account's objects become bindings to choose before publishing. A whole workflow can be given at once in from, then published with workflows.publish. type is \"marketing\" or \"informational:<category>\" (such as \"informational:reminders\"): what its messages are sent for. {}",
        DEFINITION_HELP.as_str()
    )
});

static UPDATE_DESCRIPTION: LazyLock<String> = LazyLock::new(|| {
    format!(
        "Changes the draft: its name or type, the whole definition (refused when basedOn is older than the draft), a patch of named steps and triggers (only steps someone else changed since basedOn are refused), a find and replace across every step, or the bindings a copied workflow needs. The live version never changes until the draft is published. {}",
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
    let from = input.get("from");
    match from {
        Some(Value::String(text)) => {
            let parsing = parse_options(&ctx, &scope).await?;
            let file = read_file(text, "from", &parsing.options())?;
            draft = file.definition;
            bindings = bindings_for(&draft);
            notes = Some(file.notes);
        }
        Some(raw) => {
            let parsing = parse_options(&ctx, &scope).await?;
            draft = parse_definition(raw, "from", &parsing.options())?;
        }
        None => {}
    }
    if !matches!(from, Some(Value::String(_))) {
        check_reschedule_calendars(&ctx, &draft, "from", None).await?;
    }
    refuse_channel_pairs(&ctx, &draft, "from").await?;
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

fn items_of(definition: &Value) -> Vec<Value> {
    let mut items = steps_of(definition);
    items.extend(triggers_of(definition));
    items
}

fn id_of(item: &Value) -> &str {
    item.get("id").and_then(Value::as_str).unwrap_or("")
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let scope = scope_of(&ctx);
    let db = db_of(&ctx)?;
    let row = workflow_or_404(db, &scope, str_of(&input, "id").unwrap_or(""), true, false).await?;
    require_unlocked(&row)?;
    let parsing = parse_options(&ctx, &scope).await?;
    let options = parsing.options();
    let old = definition_of(&row.draft)?;
    let mut draft = old.clone();
    let mut revisions: Obj = row.step_revisions.as_object().cloned().unwrap_or_default();
    let next_revision = row.revision + 1;
    let mut bindings: Vec<Value> = row.bindings.clone();
    let name = match str_of(&input, "name") {
        None => row.name.clone(),
        Some(name) => js_trim(name).to_owned(),
    };
    if name.is_empty() {
        return Err(invalid("name", "A workflow needs a name.").into());
    }
    let type_ = match str_of(&input, "type") {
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
    if let Some(patch) = input.get("patch") {
        draft = apply_patch(&draft, patch, based_on, &revisions, &options)?;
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
            require_bound(&ctx, &binding, &value, &row.id, &draft).await?;
            let mut set = binding.clone();
            if let Some(set) = set.as_object_mut() {
                set.insert("value".into(), json!(value));
            }
            bindings[at] = set;
            draft = apply_binding(&draft, &binding, &value);
        }
    }
    let bindings = live_bindings(&draft, &bindings);
    let old_items = items_of(&old);
    for item in items_of(&draft) {
        let found = old_items.iter().find(|o| id_of(o) == id_of(&item));
        if found.is_none_or(|o| !same(Some(o), Some(&item))) {
            revisions.insert(id_of(&item).to_owned(), json!(next_revision));
        }
    }
    let draft_changed = !same(Some(&draft), Some(&old));
    if draft_changed {
        check_reschedule_calendars(&ctx, &draft, "definition", Some(&old)).await?;
        refuse_channel_pairs(&ctx, &draft, "definition").await?;
    }
    if !draft_changed && name == row.name && type_ == row.type_ && same(Some(&Value::Array(bindings.clone())), Some(&Value::Array(row.bindings.clone()))) {
        return Ok(kept(&ctx, show(&ctx, &row).await?));
    }
    let next = save_workflow(
        &ctx,
        &row,
        Change { name: Some(name), type_: Some(type_), draft: Some(draft), bindings: Some(bindings), step_revisions: Some(Value::Object(revisions)), revise: draft_changed, ..Change::default() },
    )
    .await?;
    show(&ctx, &next).await
}

async fn validate(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let scope = scope_of(&ctx);
    let row = workflow_or_404(db_of(&ctx)?, &scope, str_of(&input, "id").unwrap_or(""), false, false).await?;
    let problems = problems_of(&ctx, &row, None, false).await?;
    let draft = definition_of(&row.draft)?;
    let mut warnings = merge_field_warnings(&ctx, &scope, &draft).await?;
    warnings.extend(readiness_warnings(&ctx, &scope, &draft).await?);
    Ok(json!({ "problems": problems, "warnings": warnings }))
}

async fn publish(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let scope = scope_of(&ctx);
    let row = workflow_or_404(db_of(&ctx)?, &scope, str_of(&input, "id").unwrap_or(""), true, false).await?;
    require_unlocked(&row)?;
    let (next, version) = publish_row(&ctx, &row, None).await?;
    let draft = definition_of(&row.draft)?;
    let mut warnings = merge_field_warnings(&ctx, &scope, &draft).await?;
    warnings.extend(readiness_warnings(&ctx, &scope, &draft).await?);
    Ok(json!({ "workflow": show(&ctx, &next).await?, "version": version, "warnings": warnings }))
}

async fn discard(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let row = workflow_or_404(db, &scope_of(&ctx), str_of(&input, "id").unwrap_or(""), true, false).await?;
    require_unlocked(&row)?;
    let Some(live_version) = row.live_version else { return Ok(kept(&ctx, show(&ctx, &row).await?)) };
    let live = version_of(db, &row.account_id, &row.id, live_version).await?;
    let definition = definition_of(&live.map(|l| l.definition).unwrap_or_else(|| json!({})))?;
    if same(Some(&definition), Some(&definition_of(&row.draft)?)) {
        return Ok(kept(&ctx, show(&ctx, &row).await?));
    }
    let mut revisions = Map::new();
    for item in items_of(&definition) {
        revisions.insert(id_of(&item).to_owned(), json!(row.revision + 1));
    }
    let next = save_workflow(&ctx, &row, Change { draft: Some(definition), step_revisions: Some(Value::Object(revisions)), revise: true, ..Change::default() }).await?;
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
    if row.status == "paused" && to == "unpublished" {
        let held = find_enrollments(db, "e.account_id = $1 AND e.workflow_id = $2 AND e.status = 'active' FOR UPDATE OF e", &[Param::from(&row.account_id), Param::from(&row.id)], true).await?;
        end_enrollments(&ctx, &held, UNPUBLISHED_REASON).await?;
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

pub fn tools() -> Vec<Tool> {
    let create_tool = workflow_tool(Tool {
        name: "workflows.create",
        title: "Create a workflow",
        description: CREATE_DESCRIPTION.as_str(),
        input: z::object([
            ("name", z::string()),
            ("type", z::string().describe("What its messages are sent for: \"marketing\", or \"informational:<category>\" such as \"informational:reminders\".")),
            ("folderId", id().optional()),
            ("from", z::union(vec![z::string(), definition_input()]).optional()),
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
            (
                "patch",
                z::object([
                    ("steps", z::array(z::record(z::string(), z::unknown())).optional()),
                    ("removeSteps", z::array(key()).optional()),
                    ("triggers", z::array(z::record(z::string(), z::unknown())).optional()),
                    ("removeTriggers", z::array(key()).optional()),
                    ("settings", z::record(z::string(), z::unknown()).optional()),
                ])
                .optional(),
            ),
            ("replace", z::object([("find", z::string().min(1)), ("with", z::string())]).optional()),
            ("bindings", z::record(z::string(), id()).optional()),
        ]),
        output: workflow(),
        scope: ToolScope::Either,
        tables: vec!["workflows"],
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
        description: "Every problem that stops the draft from being published, each with the place in the definition it is about, and the warnings that do not: a merge field nothing knows (it will be empty, or its fallback, when the step runs), an AI call step whose AI agent is not live, a step that calls or texts in a Sub-account with no phone number, and a Book appointment step whose given time is no date and time (a date alone names none).",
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
        description: "Publishes the draft as a new Workflow version, live at once for new Enrollments; running Enrollments stay on their version. Refused with every problem in the draft, or when the publisher's Role lacks a right a step needs, or when it would start running past the Account's Plan's limit on active workflows (Free: 5 published or paused), naming the limit and the Plan that allows more. A merge field nothing knows never refuses it: it is answered in warnings (as workflows.validate names it first), and renders empty or as its fallback. An internal assistant's publish waits for a person's approval.",
        input: z::object([("id", id())]),
        output: z::object([("workflow", workflow()), ("version", version_summary_schema()), ("warnings", z::array(problem()))]),
        scope: ToolScope::Either,
        tables: vec!["workflows", "workflow_versions", "workflow_attention"],
        action_class: ActionClass::Reversible,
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
        tables: vec!["workflows"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Edit },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(discard),
        ..Tool::default()
    });
    let pause = state_tool(
        "workflows.pause",
        "Pause a workflow",
        "Pauses a published workflow: nothing new enrols, and Enrollments hold where they are until it is resumed.",
        &["published"],
        "paused",
        "Only a published workflow can be paused; this one is {status}.",
    );
    let resume = state_tool(
        "workflows.resume",
        "Resume a workflow",
        "Resumes a paused workflow: Enrollments carry on from where they held.",
        &["paused"],
        "published",
        "Only a paused workflow can be resumed; this one is {status}.",
    );
    let unpublish = state_tool(
        "workflows.unpublish",
        "Unpublish a workflow",
        "Stops a published workflow: nothing new enrols, and runs going on carry on to their end. A paused workflow's held runs end with the reason \"workflow unpublished\"; undoing the unpublish makes the workflow paused again and leaves those runs ended. Its versions stay in its history.",
        &["published", "paused"],
        "unpublished",
        "Only a published workflow can be unpublished; this one is {status}.",
    );
    let remove_tool = workflow_tool(Tool {
        name: "workflows.delete",
        title: "Delete a workflow",
        description: "Moves a workflow to the trash for 30 days. With active Enrollments it needs confirm, and they end with the reason \"workflow deleted\".",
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

fn apply_patch(draft: &Value, patch: &Value, based_on: Option<i64>, revisions: &Obj, options: &ParseOptions) -> Result<Value, Error> {
    let parsed = parse_definition(&json!({ "steps": list_of(patch, "steps"), "triggers": list_of(patch, "triggers") }), "patch", options)?;
    let parsed_steps = steps_of(&parsed);
    let parsed_triggers = triggers_of(&parsed);
    let theirs_all = items_of(draft);
    let mut conflicts: Vec<FieldProblem> = Vec::new();
    for (i, item) in parsed_steps.iter().chain(parsed_triggers.iter()).enumerate() {
        let item_id = id_of(item);
        let theirs = theirs_all.iter().find(|s| id_of(s) == item_id);
        let revised = revisions.get(item_id).and_then(Value::as_f64).unwrap_or(0.0);
        if let (Some(theirs), Some(based_on)) = (theirs, based_on)
            && revised > based_on as f64
            && !same(Some(theirs), Some(item))
        {
            let kind = if i < parsed_steps.len() { "steps" } else { "triggers" };
            conflicts.push(FieldProblem::new(
                format!("patch.{kind}.{item_id}"),
                format!("Someone changed {item_id} since revision {based_on}; it now reads {}. Read the draft again before changing it.", stringify(theirs)),
            ));
        }
    }
    if !conflicts.is_empty() {
        return Err(invalid_fields(conflicts, None).into());
    }
    let remove_steps = names_of(patch, "removeSteps");
    let mut steps: Vec<Value> = steps_of(draft).into_iter().filter(|s| !remove_steps.iter().any(|r| r == id_of(s))).collect();
    for step in parsed_steps {
        match steps.iter().position(|s| id_of(s) == id_of(&step)) {
            Some(at) => steps[at] = step,
            None => steps.push(step),
        }
    }
    let remove_triggers = names_of(patch, "removeTriggers");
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
    next.insert("steps".into(), Value::Array(steps));
    next.insert("triggers".into(), Value::Array(triggers));
    next.insert("settings".into(), settings);
    definition_of(&Value::Object(next))
}

async fn check_reschedule_calendars(ctx: &Ctx, draft: &Value, prefix: &str, previous: Option<&Value>) -> Result<(), Error> {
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
    if refs.is_empty() {
        return Ok(());
    }
    let problems = unresolved_references(ctx, &refs).await?;
    if !problems.is_empty() {
        return Err(invalid_fields(problems.iter().map(|p| FieldProblem::new(p.reference.path.clone(), p.message.clone())).collect(), None).into());
    }
    Ok(())
}

async fn refuse_channel_pairs(ctx: &Ctx, definition: &Value, prefix: &str) -> Result<(), Error> {
    let unknown = unknown_senders(ctx, definition, prefix).await?;
    if !unknown.is_empty() {
        return Err(ToolError::new(ErrorCode::NotFound, "Not found.").with_fields(unknown.iter().map(|u| FieldProblem::new(u.path.clone(), "Not found.")).collect()).into());
    }
    let mut problems = channel_pair_problems(ctx, definition, prefix).await?;
    problems.extend(saved_input_problems(ctx, definition, prefix).await?);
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
    let lookup = lookup_of(kind, binding.get("triggerId").and_then(Value::as_str), binding.get("stepId").and_then(Value::as_str), &path, definition);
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
