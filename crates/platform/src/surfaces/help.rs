// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::front::code_mode::assistant_schema;
use madops_base::front::mcp_shape::also_needs;
use madops_base::kit::{Searched, hidden_from, internal_tool, search_by, search_tools};
use madops_base::roles::rights::{BUILT_IN_ROLES, BuiltInRole, allows, built_in_role};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Map, Value, json};

use crate::util::{defaults, platform_of, platform_tool};

const FEATURE_LISTS: &str = include_str!(concat!(env!("OUT_DIR"), "/feature-lists.json"));
const TERMS: &str = include_str!("../../../../tools/feature-lists/terms.json");
const VIEW: Permission = Permission { module: "contacts", action: RoleAction::View };
const LIMITS: [&str; 7] = ["enum", "minLength", "maxLength", "minimum", "maximum", "minItems", "maxItems"];

struct Feature {
    id: String,
    title: String,
    behaviour: String,
    tools: Vec<String>,
    named: String,
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).map(|all| all.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default()
}

fn text(value: &Value, key: &str) -> String {
    value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

static FEATURES: LazyLock<Vec<Feature>> = LazyLock::new(|| {
    let lists: Value = serde_json::from_str(FEATURE_LISTS).unwrap_or(Value::Null);
    lists
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|list| list.get("features").and_then(Value::as_array).cloned().unwrap_or_default())
        .map(|feature| {
            let tools = strings(feature.get("tools"));
            let id = text(&feature, "id");
            Feature { named: format!("{id} {}", tools.join(" ")), id, title: text(&feature, "title"), behaviour: text(&feature, "behaviour"), tools }
        })
        .filter(|feature| !feature.id.is_empty())
        .collect()
});

static TERMS_LIST: LazyLock<Vec<(String, Vec<String>)>> = LazyLock::new(|| {
    let terms: Value = serde_json::from_str(TERMS).unwrap_or(Value::Null);
    terms.get("terms").and_then(Value::as_object).map(|all| all.iter().map(|(term, others)| (term.clone(), strings(Some(others)))).collect()).unwrap_or_default()
});

fn words_in(text: &str) -> Vec<String> {
    text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_owned).collect()
}

fn says(question: &[String], phrase: &str) -> bool {
    let wanted = words_in(phrase);
    !wanted.is_empty() && question.windows(wanted.len()).any(|at| at == wanted.as_slice())
}

fn terms_in(question: &str) -> Vec<&'static (String, Vec<String>)> {
    let asked = words_in(question);
    TERMS_LIST.iter().filter(|(term, others)| says(&asked, term) || others.iter().any(|other| says(&asked, other.split(" (").next().unwrap_or(other)))).collect()
}

fn roles_with(tool: &Tool) -> Vec<&'static str> {
    BUILT_IN_ROLES
        .iter()
        .filter(|role| if tool.owner { **role == BuiltInRole::Owner } else { tool.any_role || tool.caller_own || allows(&built_in_role(**role), tool.permission.module, tool.permission.action) })
        .map(|role| role.name())
        .collect()
}

fn inputs_of(tool: &Tool) -> Vec<Value> {
    let schema = assistant_schema(tool);
    let required: Vec<&str> = schema.get("required").and_then(Value::as_array).map(|all| all.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    let Some(properties) = schema.get("properties").and_then(Value::as_object) else { return Vec::new() };
    properties
        .iter()
        .map(|(name, property)| {
            let mut input = Map::new();
            input.insert("name".into(), json!(name));
            input.insert("required".into(), json!(required.contains(&name.as_str())));
            if let Some(description) = property.get("description").and_then(Value::as_str) {
                input.insert("description".into(), json!(description));
            }
            let limits: Map<String, Value> = LIMITS.iter().filter_map(|key| property.get(*key).map(|value| ((*key).to_owned(), value.clone()))).collect();
            if !limits.is_empty() {
                input.insert("limits".into(), Value::Object(limits));
            }
            Value::Object(input)
        })
        .collect()
}

fn action_of(tool: &Tool) -> Value {
    json!({
        "name": tool.name,
        "title": tool.title,
        "description": tool.description,
        "changes": tool.action_class != ActionClass::Read,
        "irreversible": tool.action_class == ActionClass::Irreversible,
        "needsApproval": tool.sensitive.is_some(),
        "right": format!("{}.{}", tool.permission.module, tool.permission.action.as_str()),
        "builtInRoles": roles_with(tool),
        "alsoNeeds": also_needs(tool).unwrap_or_else(|| json!([])),
        "inputs": inputs_of(tool),
    })
}

async fn help_search(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let question = input.get("question").and_then(Value::as_str).unwrap_or_default();
    let limit = input.get("limit").and_then(Value::as_f64).unwrap_or(5.0);
    let terms = terms_in(question);
    let query = terms.iter().fold(question.to_owned(), |query, (term, _)| format!("{query} {term}"));
    let features: Vec<&Feature> = FEATURES.iter().collect();
    let found = search_by(&features, &query, limit, |f| Searched { name: &f.id, phrases: &[], fields: [&f.title, &f.named, &f.behaviour] });
    let kind = ctx.tenant.principal.kind;
    let tools: Vec<Arc<Tool>> = platform_of(&ctx)?.catalogue().into_iter().filter(|tool| !hidden_from(tool, kind) && !internal_tool(tool)).collect();
    let refs: Vec<&Tool> = tools.iter().map(|tool| &**tool).collect();
    Ok(json!({
        "features": found.iter().map(|f| json!({ "id": f.id, "title": f.title, "behaviour": f.behaviour, "actions": f.tools })).collect::<Vec<_>>(),
        "actions": search_tools(&refs, &query, limit).into_iter().map(action_of).collect::<Vec<_>>(),
        "words": terms.iter().map(|(term, others)| json!({ "term": term, "insteadOf": others })).collect::<Vec<_>>(),
    }))
}

pub fn tools() -> Vec<Tool> {
    vec![platform_tool(Tool {
        name: "help.search",
        title: "Look up how the app works",
        description: "Use this to answer a question about how the app works or who may do something in it, from the app's own definitions: the features that match (what each does, in plain words, and its actions), the actions that match (what each does and takes, whether it changes data or cannot be undone, whether a person may have to approve it, the Role right it takes, any right some inputs take too, and which built-in Roles have that right; only an Owner for an action reserved to Owners) and the app's own words for what was asked about. A custom Role's rights may differ. It reads nothing in any Sub-account.",
        input: z::object([
            ("question", z::string().trim().min(1).max(500).describe("The question in plain words, such as \"who may refund a payment\".")),
            ("limit", z::coerce_number().int().min(1).max(10).optional().describe("At most this many features and this many actions; 5 when absent.")),
        ]),
        output: z::object([
            ("features", z::array(z::object([("id", z::string()), ("title", z::string()), ("behaviour", z::string()), ("actions", z::array(z::string()))]))),
            (
                "actions",
                z::array(z::object([
                    ("name", z::string()),
                    ("title", z::string()),
                    ("description", z::string()),
                    ("changes", z::boolean()),
                    ("irreversible", z::boolean()),
                    ("needsApproval", z::boolean()),
                    ("right", z::string()),
                    ("builtInRoles", z::array(z::string())),
                    ("alsoNeeds", z::array(z::object([("right", z::string()), ("for", z::string())]))),
                    ("inputs", z::array(z::object([("name", z::string()), ("required", z::boolean()), ("description", z::string().optional()), ("limits", z::record(z::string(), z::unknown()).optional())]))),
                ])),
            ),
            ("words", z::array(z::object([("term", z::string()), ("insteadOf", z::array(z::string()))]))),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: VIEW,
        caller_own: true,
        mcp_core: true,
        examples: vec![json!({ "question": "Who may refund a payment?" })],
        handler: handler(help_search),
        ..defaults()
    })]
}
