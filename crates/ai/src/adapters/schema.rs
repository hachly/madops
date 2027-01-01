// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::js::truthy;
use madops_base::json::stringify;
use serde_json::{Value, json};

use super::direct::{array, unavailable};
use crate::ports::ModelError;

pub(super) fn vertex(schema: &Value) -> Result<Option<Value>, ModelError> {
    convert(schema, schema, true, &mut Vec::new())
}

pub(super) fn vertex_answer(schema: &Value) -> Result<Option<Value>, ModelError> {
    fn ordered(shape: &mut Value) {
        match shape {
            Value::Object(map) => {
                map.values_mut().for_each(ordered);
                if map.get("type").is_some_and(|t| t == "object")
                    && let Some(names) = map.get("properties").and_then(Value::as_object).map(|p| p.keys().cloned().collect::<Vec<_>>())
                {
                    map.insert("propertyOrdering".into(), json!(names));
                }
            }
            Value::Array(list) => list.iter_mut().for_each(ordered),
            _ => {}
        }
    }
    let mut shape = vertex(schema)?;
    shape.iter_mut().for_each(ordered);
    Ok(shape)
}

fn convert(s: &Value, root: &Value, first: bool, refs: &mut Vec<String>) -> Result<Option<Value>, ModelError> {
    if s.is_null() {
        return Ok(None);
    }
    if s.is_boolean() {
        return Ok(Some(json!({"type":"boolean","properties":{}})));
    }
    if let Some(reference) = s["$ref"].as_str() {
        if let Some(pointer) = reference.strip_prefix('#')
            && let Some(target) = root.pointer(pointer)
            && !refs.iter().any(|r| r == reference)
            && refs.len() < 32
        {
            refs.push(reference.into());
            let result = convert(target, root, first, refs);
            refs.pop();
            return result;
        }
        return Err(unavailable(format!("Unsupported JSON Schema reference: {reference}")));
    }
    let mut out = json!({});
    if truthy(&s["description"]) {
        out["description"] = s["description"].clone();
    }
    let ty = &s["type"];
    if ty == "object" && s["properties"].as_object().is_none_or(|p| p.is_empty()) && !truthy(&s["additionalProperties"]) {
        out["type"] = json!("object");
        return Ok((!first).then_some(out));
    }
    for k in ["required", "format"] {
        if truthy(&s[k]) {
            out[k] = s[k].clone();
        }
    }
    if let Some(types) = ty.as_array() {
        let other: Vec<_> = types.iter().filter(|t| *t != "null").collect();
        match other.as_slice() {
            [] => out["type"] = json!("null"),
            [one] => out["type"] = (*one).clone(),
            _ => out["anyOf"] = Value::Array(other.iter().map(|t| json!({"type":t})).collect()),
        }
        if !other.is_empty() && other.len() != types.len() {
            out["nullable"] = json!(true);
        }
    } else if truthy(ty) {
        out["type"] = ty.clone();
    }
    if let Some(list) = s["enum"]
        .as_array()
        .map(Vec::as_slice)
        .or_else(|| s.get("const").map(std::slice::from_ref))
    {
        let nullable = if ty.is_null() {
            list.contains(&Value::Null)
        } else {
            array(ty).iter().any(|v| v == "null")
        };
        let allowed = |kind: &str| ty.is_null() || ty == kind || array(ty).iter().any(|v| v == kind);
        let vals: Vec<_> = list.iter().filter(|v| !nullable || !v.is_null()).collect();
        let kind = if !list.is_empty() && list.iter().all(Value::is_null) && allowed("null") {
            "null"
        } else if !vals.is_empty() && vals.iter().all(|v| v.is_string()) && allowed("string") {
            "string"
        } else if !vals.is_empty() && vals.iter().all(|v| v.is_number()) && allowed("number") {
            "number"
        } else if !vals.is_empty() && vals.iter().all(|v| v.as_f64().is_some_and(|f| f.fract() == 0.0)) && allowed("integer") {
            "integer"
        } else if !vals.is_empty() && vals.iter().all(|v| v.is_boolean()) && allowed("boolean") {
            "boolean"
        } else {
            return Err(unavailable(
                "Google does not support this JSON Schema enum. Enum values must share one supported primitive type and match the schema type.",
            ));
        };
        out["type"] = json!(kind);
        if ty.is_array() {
            out.as_object_mut().unwrap().remove("anyOf");
        }
        if kind != "null" {
            if nullable {
                out["nullable"] = json!(true);
            }
            if kind == "string" {
                out["enum"] = json!(vals);
            } else {
                out["format"] = json!("enum");
                out["enum"] = json!(vals.into_iter().map(stringify).collect::<Vec<_>>());
            }
        }
    }
    if let Some(props) = s["properties"].as_object() {
        let mut properties = json!({});
        for (k, v) in props {
            if let Some(shape) = convert(v, root, false, refs)? {
                properties[k] = shape;
            }
        }
        out["properties"] = properties;
    }
    for k in ["items", "allOf", "anyOf", "oneOf"] {
        if !truthy(&s[k]) {
            continue;
        }
        if let Some(list) = s[k].as_array() {
            let mut shapes = Vec::new();
            for value in list {
                if k == "anyOf" && value["type"] == "null" {
                    continue;
                }
                shapes.push(convert(value, root, false, refs)?.unwrap_or_default());
            }
            if shapes.len() != list.len() {
                out["nullable"] = json!(true);
                if shapes.len() == 1 {
                    if let Some(shape) = shapes[0].as_object() {
                        out.as_object_mut().unwrap().extend(shape.clone());
                    }
                    continue;
                }
            }
            out[k] = Value::Array(shapes);
        } else if let Some(shape) = convert(&s[k], root, false, refs)? {
            out[k] = shape;
        }
    }
    if let Some(min) = s.get("minLength") {
        out["minLength"] = min.clone();
    }
    Ok(Some(out))
}

pub(super) fn anthropic(schema: &Value) -> Value {
    if !schema.is_object() {
        return schema.clone();
    }
    let mut out = json!({});
    for k in ["definitions", "$defs", "properties"] {
        if let Some(map) = schema[k].as_object() {
            out[k] = Value::Object(map.iter().map(|(name, s)| (name.to_owned(), anthropic(s))).collect());
        }
    }
    if let Some(reference) = schema.get("$ref") {
        out["$ref"] = reference.clone();
        out.as_object_mut().unwrap().remove("properties");
        return out;
    }
    for k in ["$schema", "$id", "title", "description", "default", "const", "enum", "type"] {
        if let Some(v) = schema.get(k) {
            out[k] = v.clone();
        }
    }
    for k in ["anyOf", "allOf", "items"] {
        if let Some(v) = schema.get(k).or_else(|| if k == "anyOf" { schema.get("oneOf") } else { None }) {
            out[k] = if let Some(list) = v.as_array() {
                Value::Array(list.iter().map(anthropic).collect())
            } else {
                anthropic(v)
            };
        }
    }
    if schema["type"] == "object" || schema.get("properties").is_some() {
        out["additionalProperties"] = json!(false);
        if let Some(required) = schema.get("required") {
            out["required"] = required.clone();
        }
    }
    let mut constraints = Vec::new();
    for k in [
        "minimum",
        "maximum",
        "exclusiveMinimum",
        "exclusiveMaximum",
        "multipleOf",
        "minLength",
        "maxLength",
        "pattern",
        "minItems",
        "maxItems",
        "uniqueItems",
        "minProperties",
        "maxProperties",
        "not",
        "format",
    ] {
        let v = &schema[k];
        if v.is_null() || v == false {
            continue;
        }
        if k == "format"
            && matches!(
                v.as_str(),
                Some("date-time" | "time" | "date" | "duration" | "email" | "hostname" | "uri" | "ipv4" | "ipv6" | "uuid")
            )
        {
            out[k] = v.clone();
            continue;
        }
        let mut name = String::new();
        for c in k.chars() {
            if c.is_ascii_uppercase() {
                name.push(' ');
            }
            name.push(c.to_ascii_lowercase());
        }
        let desc = v.as_str().map(str::to_owned).unwrap_or_else(|| stringify(v));
        constraints.push(format!("{name}: {desc}"));
    }
    if !constraints.is_empty() {
        let said = out["description"].as_str().map(|v| format!("{v}\n")).unwrap_or_default();
        out["description"] = json!(format!("{said}{}.", constraints.join("; ")));
    }
    out
}

pub(super) fn openai(schema: &Value) -> Value {
    fn walk(value: &Value, root: bool) -> Value {
        let Some(obj) = value.as_object() else { return value.clone() };
        let mut out = json!({});
        for (k, v) in obj {
            out[k] = match k.as_str() {
                "properties" | "patternProperties" | "definitions" | "$defs" if v.is_object() => Value::Object(
                    v.as_object()
                        .unwrap()
                        .iter()
                        .map(|(key, child)| (key.clone(), walk(child, false)))
                        .collect(),
                ),
                "items" | "allOf" | "anyOf" | "oneOf" if v.is_array() => Value::Array(array(v).iter().map(|s| walk(s, false)).collect()),
                "items" | "additionalProperties" => walk(v, false),
                _ => v.clone(),
            };
        }
        if out["type"] == "object" && out.get("additionalProperties").is_none() {
            out["additionalProperties"] = json!(false);
        }
        if let [item] = array(&out["allOf"])
            && item.as_object().is_some_and(|m| m.len() == 1)
            && let Some(reference) = item["$ref"].as_str()
        {
            if !root {
                out["$ref"] = json!(reference);
            } else if (reference.starts_with("#/$defs/") || reference.starts_with("#/definitions/"))
                && let Some(shape) = reference.strip_prefix('#').and_then(|p| out.pointer(p)).and_then(Value::as_object)
            {
                let mut fields = shape.clone();
                fields.extend(out.as_object().unwrap().clone());
                out = Value::Object(fields);
            } else {
                return out;
            }
            out.as_object_mut().unwrap().remove("allOf");
        }
        out
    }
    walk(schema, true)
}
