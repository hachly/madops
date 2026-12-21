// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::LazyLock;

use madops_base::error::Error;
use madops_base::javascript::{self, GetSpan, JsxSyntax, Literal, ast};
use madops_base::json::{num, stringify};
use madops_base::seams::declared::sites::ComponentInfo as BuiltInfo;
use madops_base::seams::pages::PropType;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::format::Problem;

pub const ALLOWED_IMPORTS: [&str; 2] = ["react", "react/jsx-runtime"];

pub const SITE_PACKAGES: [&str; 18] = [
    "class-variance-authority",
    "clsx",
    "tailwind-merge",
    "radix-ui",
    "@base-ui/react",
    "lucide-react",
    "motion",
    "gsap",
    "@gsap/react",
    "lenis",
    "@number-flow/react",
    "@lottiefiles/dotlottie-react",
    "embla-carousel-react",
    "sonner",
    "cobe",
    "three",
    "@react-three/fiber",
    "@react-three/drei",
];

pub fn is_site_package(id: &str) -> bool {
    SITE_PACKAGES.iter().any(|name| id == *name || id.starts_with(&format!("{name}/")))
}

pub const EDITABLE_TYPES: [&str; 9] = ["text", "rich-text", "url", "colour", "number", "boolean", "choice", "image", "list"];

pub const MAX_COMPONENT_BYTES: usize = 200_000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EditableProp {
    pub name: String,
    #[serde(rename = "type")]
    pub type_: PropType,
    pub label: Option<String>,
    pub default: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choices: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ComponentInfo {
    pub name: String,
    pub path: String,
    pub editable: Vec<EditableProp>,
    pub imports: Vec<String>,
}

impl ComponentInfo {
    pub fn built(&self) -> BuiltInfo {
        BuiltInfo {
            name: self.name.clone(),
            path: self.path.clone(),
            editable: self.editable.iter().map(|e| serde_json::to_value(e).unwrap_or(Value::Null)).collect(),
            imports: self.imports.clone(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ReadComponent {
    pub info: Option<ComponentInfo>,
    pub problems: Vec<Problem>,
}

static COMPONENT_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^components/([A-Za-z0-9]+)\.(?:tsx|jsx)$").expect("component name"));
static LOCAL_IMPORT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\./([A-Z][A-Za-z0-9]*)(?:\.(?:tsx|jsx))?$").expect("local import"));

const MAX_LITERAL_DEPTH: usize = 2_048;

fn json_literal(value: &Literal, depth: usize) -> Result<Value, Error> {
    if depth >= MAX_LITERAL_DEPTH && matches!(value, Literal::Array(_) | Literal::Object(_)) {
        return Err(Error::other("Maximum call stack size exceeded"));
    }
    Ok(match value {
        Literal::Undefined | Literal::Null => Value::Null,
        Literal::Boolean(b) => Value::Bool(*b),
        Literal::Number(n) => num(*n),
        Literal::String(s) => Value::String(s.clone()),
        Literal::RegExp(_) => Value::Object(Default::default()),
        Literal::BigInt(_) => return Err(Error::other("Do not know how to serialize a BigInt")),
        Literal::Array(items) => Value::Array(items.iter().map(|item| json_literal(item, depth + 1)).collect::<Result<_, _>>()?),
        Literal::Object(fields) => {
            let mut object = serde_json::Map::new();
            for (key, field) in fields {
                if !matches!(field, Literal::Undefined) {
                    object.insert(key.clone(), json_literal(field, depth + 1)?);
                }
            }
            Value::Object(object)
        }
    })
}

fn editable_literal(init: &ast::Expression<'_>) -> Literal {
    let mut value = javascript::literal(init);
    let (Literal::Object(props), ast::Expression::ObjectExpression(object)) = (&mut value, init.get_inner_expression()) else { return value };
    let mut seen = HashSet::new();
    for prop in object.properties.iter().rev().filter_map(|p| p.as_property()) {
        let Some(name) = prop.key.literal_name().and_then(|k| k.into_cow_str()) else { continue };
        let Some(Literal::Object(fields)) = props.get_mut(name.as_ref()) else { continue };
        if !seen.insert(name) {
            continue;
        }
        let mut spec = prop.value.get_inner_expression();
        while let ast::Expression::ObjectExpression(current) = spec {
            let Some(proto) = current.find_property("__proto__").and_then(|p| p.as_property()) else { break };
            spec = proto.value.get_inner_expression();
            let ast::Expression::ObjectExpression(parent) = spec else { break };
            if parent.properties.iter().any(|p| p.key().and_then(|k| k.literal_name()).is_none()) {
                break;
            }
            for field in parent.properties.iter().rev() {
                let Some(key) = field.key().and_then(|k| k.literal_name()) else { continue };
                if let Some(key @ ("type" | "label" | "choices" | "default")) = key.as_str() {
                    fields.entry(key.to_owned()).or_insert_with(|| field.as_property().map_or(Literal::Undefined, |p| javascript::literal(&p.value)));
                }
            }
        }
    }
    value
}

fn string_value(value: &Literal) -> Option<String> {
    match value {
        Literal::String(s) => Some(s.clone()),
        _ => None,
    }
}

fn editable_props(value: &Literal, path: &str, problems: &mut Vec<Problem>) -> Result<Vec<EditableProp>, Error> {
    let props = match value {
        Literal::Undefined | Literal::Null | Literal::RegExp(_) => return Ok(Vec::new()),
        Literal::Object(props) => props,
        _ => {
            problems.push(Problem::new(format!("{path}#editable"), r#"editable must be an object of plain values, such as { title: "text", colour: "colour" }."#));
            return Ok(Vec::new());
        }
    };
    let mut out = Vec::new();
    for (name, raw) in props {
        let at = || format!("{path}#editable.{name}");
        let field = |key: &str| match raw {
            Literal::Object(fields) => fields.get(key).unwrap_or(&Literal::Undefined),
            _ => &Literal::Undefined,
        };
        let kind = match raw {
            Literal::String(_) => raw,
            Literal::Object(_) | Literal::RegExp(_) => field("type"),
            _ => {
                problems.push(Problem::new(at(), format!(r#"The editable prop {name} must be a type name, such as "text", or {{ type, default, label }}."#)));
                continue;
            }
        };
        let type_ = match kind {
            Literal::String(s) if EDITABLE_TYPES.contains(&s.as_str()) => serde_json::from_value(Value::String(s.clone())).ok(),
            _ => None,
        };
        let Some(type_) = type_ else {
            let shown = match kind {
                Literal::Undefined => "undefined".to_owned(),
                _ => stringify(&json_literal(kind, 0)?),
            };
            problems.push(Problem::new(at(), format!("The editable prop {name} has the type {shown}; the types are: {}.", EDITABLE_TYPES.join(", "))));
            continue;
        };
        let choices = if type_ == PropType::Choice {
            let choices = match field("choices") {
                Literal::Array(items) if !items.is_empty() => items.iter().map(string_value).collect::<Option<Vec<_>>>(),
                _ => None,
            };
            let Some(choices) = choices else {
                problems.push(Problem::new(at(), format!("The editable prop {name} is a choice, so it needs choices: a list of words.")));
                continue;
            };
            Some(choices)
        } else {
            None
        };
        let label = string_value(field("label"));
        out.push(json_literal(field("default"), 0).map(|default| EditableProp { name: name.clone(), type_, label, default, choices }));
    }
    if problems.is_empty() { out.into_iter().collect() } else { Ok(Vec::new()) }
}

fn component(path: &str, source: &str, program: &ast::Program<'_>) -> Result<ReadComponent, Error> {
    let name = COMPONENT_NAME.captures(path).map(|c| c[1].to_owned()).unwrap_or_default();
    let mut problems = Vec::new();
    let mut imports = Vec::new();
    let mut has_default = false;
    let mut editable = Literal::Undefined;
    let (mut previous, mut line) = (0, 1);
    let mut line_at = |byte: u32| {
        line += javascript::location(&source[previous as usize..], byte - previous).line - 1;
        previous = byte;
        line
    };
    for statement in &program.body {
        if let Some(from) = javascript::module_source(statement) {
            if let Some(local) = LOCAL_IMPORT.captures(&from) {
                imports.push(local[1].to_owned());
            } else if !ALLOWED_IMPORTS.contains(&from.as_str()) && !is_site_package(&from) {
                let line = line_at(statement.span().start);
                problems.push(Problem::new(
                    path,
                    format!(
                        r#"Line {line}: "{from}" cannot be imported. A component imports only react, the project's other components ("./Name") and the site packages: {}."#,
                        SITE_PACKAGES.join(", ")
                    ),
                ));
            }
        }
        has_default |= javascript::is_default_export(statement);
        for var in javascript::exported_variables(statement) {
            if matches!(&var.id, ast::BindingPattern::BindingIdentifier(id) if id.name == "editable") {
                editable = var.init.as_ref().map_or(Literal::Undefined, editable_literal);
                if matches!(editable, Literal::Undefined) {
                    let line = line_at(var.span.start);
                    problems.push(Problem::new(path, format!(r#"Line {line}: editable must be written out as plain values, such as {{ title: "text" }}."#)));
                }
            }
        }
    }
    if !has_default {
        problems.push(Problem::new(path, format!("{name} needs a default export: the React component itself.")));
    }
    let editable = editable_props(&editable, path, &mut problems)?;
    let info = problems.is_empty().then(|| ComponentInfo { name, path: path.to_owned(), editable, imports });
    Ok(ReadComponent { info, problems })
}

pub fn read_component(path: &str, source: &str) -> Result<ReadComponent, Error> {
    let problem = |message| Ok(ReadComponent { info: None, problems: vec![Problem::new(path, message)] });
    if source.len() > MAX_COMPONENT_BYTES {
        return problem(format!("A component file holds at most {} KB.", MAX_COMPONENT_BYTES / 1000));
    }
    let syntax = if path.ends_with(".jsx") { JsxSyntax::Jsx } else { JsxSyntax::Tsx };
    match javascript::parse_jsx(source, syntax, |program| component(path, source, program)) {
        Ok(read) => read,
        Err(errors) => {
            let first = &errors[0];
            let line = javascript::location(source, first.span.start).line;
            problem(format!("Line {line}: {}.", first.message))
        }
    }
}
