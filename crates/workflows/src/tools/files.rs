// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeSet, HashMap};

use madops_base::context::Ctx;
use madops_base::db::Param;
use madops_base::error::{Error, ToolError};
use madops_base::ids::new_id;
use madops_base::json::{js_ordered, stringify};
use madops_base::record::util::{EXAMPLE_ID, slug};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolScope, handler};
use madops_base::z::{self, js_trim};
use serde_json::{Map, Value, json};

use crate::definition::{ParseOptions, bindings_for, parse_definition, public_binding, steps_of};
use crate::js::string;
use crate::publishing::open_bindings;
use crate::schemas::{FORMAT, FORMATS_READ, STICKY_COLOURS, id, workflow};
use crate::store::{NewWorkflow, db_of, insert_workflow, invalid, scope_of, workflow_or_404};
use crate::tools::common::{MODULE, check_type, workflow_tool};
use crate::tools::workflows::{folder_or_404, parse_options, show};

pub struct ReadFile {
    pub definition: Value,
    pub name: Option<String>,
    pub type_: Option<String>,
    pub notes: Value,
}

pub fn read_file(text: &str, prefix: &str, options: &ParseOptions) -> Result<ReadFile, ToolError> {
    let Ok(raw) = serde_json::from_str::<Value>(text) else {
        return Err(invalid(prefix, "The file is not JSON; export a workflow to get a file in the Workflow definition format."));
    };
    let Some(fields) = raw.as_object() else { return Err(invalid(prefix, "The file holds no Workflow definition.")) };
    let format = fields.get("format");
    let known = format.and_then(|f| if f.is_number() { f.as_f64() } else { None }).is_some_and(|f| FORMATS_READ.iter().any(|r| *r as f64 == f));
    if !known {
        let read: Vec<String> = FORMATS_READ.iter().map(ToString::to_string).collect();
        return Err(invalid(format!("{prefix}.format"), format!("This file uses format {}, and this server reads format {} of the Workflow definition.", string(format), read.join(", "))));
    }
    let workflow: Map<String, Value> = fields.iter().filter(|(part, _)| !["name", "type", "notes", "bindings"].contains(&part.as_str())).map(|(part, given)| (part.clone(), given.clone())).collect();
    let definition = parse_definition(&Value::Object(workflow), prefix, options)?;
    let empty = Map::new();
    let notes_in = fields.get("notes").and_then(Value::as_object).unwrap_or(&empty);
    let steps: BTreeSet<String> = steps_of(&definition).iter().filter_map(|s| s.get("id").and_then(Value::as_str).map(str::to_owned)).collect();
    let mut step_notes = Map::new();
    if let Some(Value::Object(given)) = notes_in.get("steps") {
        for (k, v) in given {
            if let Value::String(text) = v
                && steps.contains(k)
            {
                step_notes.insert(k.clone(), json!(text));
            }
        }
    }
    let mut sticky: Vec<Value> = Vec::new();
    if let Some(Value::Array(list)) = notes_in.get("sticky") {
        for n in list {
            let Some(Value::String(text)) = n.as_object().and_then(|o| o.get("text")) else { continue };
            let near = match n.get("nearStepId") {
                Some(Value::String(near)) if steps.contains(near) => json!(near),
                _ => Value::Null,
            };
            let mut note = Map::new();
            note.insert("id".into(), json!(new_id()));
            note.insert("text".into(), json!(text));
            note.insert("nearStepId".into(), near);
            if let Some(Value::String(colour)) = n.get("color")
                && STICKY_COLOURS.contains(&colour.as_str())
                && colour != "yellow"
            {
                note.insert("color".into(), json!(colour));
            }
            sticky.push(Value::Object(note));
        }
    }
    let notes = json!({
        "workflow": match notes_in.get("workflow") { Some(Value::String(w)) => json!(w), _ => Value::Null },
        "steps": step_notes,
        "sticky": sticky,
    });
    let name = match fields.get("name") {
        Some(Value::String(name)) if !js_trim(name).is_empty() => Some(js_trim(name).to_owned()),
        _ => None,
    };
    let type_ = fields.get("type").and_then(Value::as_str).map(str::to_owned);
    Ok(ReadFile { definition, name, type_, notes })
}

fn pretty(value: &Value, indent: usize, out: &mut String) {
    match value {
        Value::Array(items) if !items.is_empty() => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push('\n');
                out.push_str(&" ".repeat(indent + 2));
                pretty(item, indent + 2, out);
            }
            out.push('\n');
            out.push_str(&" ".repeat(indent));
            out.push(']');
        }
        Value::Object(fields) if !fields.is_empty() => {
            out.push('{');
            for (i, (k, v)) in fields.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push('\n');
                out.push_str(&" ".repeat(indent + 2));
                out.push_str(&stringify(&Value::String(k.clone())));
                out.push_str(": ");
                pretty(v, indent + 2, out);
            }
            out.push('\n');
            out.push_str(&" ".repeat(indent));
            out.push('}');
        }
        other => out.push_str(&stringify(other)),
    }
}

fn stringify_indented(value: &Value) -> String {
    let mut out = String::new();
    pretty(&js_ordered(value.clone()), 0, &mut out);
    out
}

async fn export(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let row = workflow_or_404(db, &scope_of(&ctx), input.get("id").and_then(Value::as_str).unwrap_or(""), false, false).await?;
    let shown = show(&ctx, &row).await?;
    let draft = shown.get("draft").cloned().unwrap_or(Value::Null);
    let steps = steps_of(&draft);
    let credential_of = |s: &Value| -> Option<String> {
        if s.get("kind").and_then(Value::as_str) != Some("webhook") {
            return None;
        }
        s.get("credentialId").and_then(Value::as_str).filter(|c| !c.is_empty()).map(str::to_owned)
    };
    let credential_ids: Vec<String> = steps.iter().filter_map(credential_of).collect();
    let mut names: HashMap<String, String> = HashMap::new();
    if !credential_ids.is_empty() {
        let rows = db
            .query("SELECT id, name FROM workflow_credentials WHERE account_id = $1 AND id = ANY($2::uuid[])", &[Param::from(&row.account_id), Param::array(&credential_ids)])
            .await?;
        for r in rows {
            names.insert(r.string("id"), r.string("name"));
        }
    }
    let bindings: Vec<Value> = bindings_for(&draft)
        .iter()
        .map(|b| {
            let step = steps.iter().find(|s| s.get("id").is_some_and(|id| Some(id) == b.get("stepId")));
            let credential = match step {
                Some(step) if b.get("kind").and_then(Value::as_str) == Some("credential") => credential_of(step).and_then(|c| names.get(&c).cloned()),
                _ => None,
            };
            let public = public_binding(b);
            let label = match credential.filter(|c| !c.is_empty()) {
                Some(credential) => json!(format!("the credential \"{credential}\"")),
                None => public.get("label").cloned().unwrap_or(Value::Null),
            };
            json!({
                "key": public.get("key").cloned().unwrap_or(Value::Null),
                "kind": public.get("kind").cloned().unwrap_or(Value::Null),
                "stepId": public.get("stepId").cloned().unwrap_or(Value::Null),
                "triggerId": public.get("triggerId").cloned().unwrap_or(Value::Null),
                "label": label,
            })
        })
        .collect();
    let notes = shown.get("notes").cloned().unwrap_or(Value::Null);
    let pick = |v: &Value, k: &str| v.get(k).cloned().unwrap_or(Value::Null);
    let name = shown.get("name").and_then(Value::as_str).unwrap_or("").to_owned();
    let file = json!({
        "format": FORMAT,
        "name": name,
        "type": pick(&shown, "type"),
        "triggers": pick(&draft, "triggers"),
        "steps": pick(&draft, "steps"),
        "settings": pick(&draft, "settings"),
        "notes": { "workflow": pick(&notes, "workflow"), "steps": pick(&notes, "steps"), "sticky": pick(&notes, "sticky") },
        "bindings": bindings,
    });
    let base = slug(&name);
    let base = if base.is_empty() { "workflow".to_owned() } else { base };
    Ok(json!({ "fileName": format!("{base}.workflow.json"), "file": stringify_indented(&file), "format": FORMAT }))
}

async fn import(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let scope = scope_of(&ctx);
    let db = db_of(&ctx)?;
    let parsing = parse_options(&ctx, &scope).await?;
    let read = read_file(input.get("file").and_then(Value::as_str).unwrap_or(""), "file", &parsing.options())?;
    let given = input.get("name").and_then(Value::as_str).map(|n| js_trim(n).to_owned()).filter(|n| !n.is_empty());
    let name = given.or_else(|| read.name.clone()).unwrap_or_else(|| "Imported workflow".to_owned());
    let type_ = check_type(read.type_.as_deref().unwrap_or("marketing"), "file.type")?;
    let folder_id = input.get("folderId").and_then(Value::as_str).map(str::to_owned);
    if let Some(folder_id) = &folder_id {
        folder_or_404(db, &scope, folder_id).await?;
    }
    let bindings = open_bindings(&ctx, &read.definition, &bindings_for(&read.definition)).await?;
    let row = insert_workflow(&ctx, &scope, NewWorkflow { name, type_, folder_id, draft: read.definition, bindings, notes: Some(read.notes) }).await?;
    show(&ctx, &row).await
}

pub fn tools() -> Vec<Tool> {
    let export_tool = workflow_tool(Tool {
        name: "workflows.export",
        title: "Export a workflow",
        description: "The workflow's draft as a Workflow definition file: format, name, type, triggers, steps, settings, notes and the bindings it needs elsewhere. No secrets.",
        input: z::object([("id", id())]),
        output: z::object([("fileName", z::string()), ("file", z::string()), ("format", z::number().int())]),
        scope: ToolScope::Either,
        tables: vec![],
        action_class: ActionClass::Read,
        permission: Permission { module: MODULE, action: RoleAction::Export },
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(export),
        ..Tool::default()
    });
    let import_tool = workflow_tool(Tool {
        name: "workflows.import",
        title: "Import a workflow",
        description: "Adds a draft from a Workflow definition file. What it names that is not in this Sub-account (senders, Calendars, workflows, Users) and every credential become bindings, which workflows.update chooses before publishing.",
        input: z::object([("file", z::string().min(1)), ("name", z::string().optional()), ("folderId", id().optional())]),
        output: workflow(),
        scope: ToolScope::Either,
        tables: vec!["workflows"],
        action_class: ActionClass::Reversible,
        permission: Permission { module: MODULE, action: RoleAction::Create },
        examples: vec![json!({ "file": stringify(&json!({ "format": FORMAT, "name": "Welcome series", "type": "marketing", "triggers": [], "steps": [], "settings": {} })) })],
        handler: handler(import),
        ..Tool::default()
    });
    vec![export_tool, import_tool]
}
