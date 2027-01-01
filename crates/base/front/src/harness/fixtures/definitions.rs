// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base_core::bearer::bearer_text;
use madops_base_core::error::Error;
use madops_base_core::tool::*;
use madops_base_schema as z;
use serde_json::Value;

fn schema(v: &Value) -> Result<z::Schema, Error> {
    let mut field = if let Some(options) = v["anyOf"].as_array() {
        z::union(options.iter().map(schema).collect::<Result<_, _>>()?)
    } else if let Some(types) = v["type"].as_array() {
        z::union(types.iter().map(|kind| schema(&serde_json::json!({ "type": kind }))).collect::<Result<_, _>>()?)
    } else if let Some(values) = v["enum"].as_array() {
        z::enum_values(values.clone())
    } else if let Some(value) = v.get("const") {
        z::literal(value.clone())
    } else {
        match v["type"].as_str() {
            Some("object") if v["properties"].is_object() => {
                let mut fields = vec![];
                for (key, item) in v["properties"].as_object().into_iter().flatten() {
                    let required = v["required"].as_array().is_some_and(|names| names.iter().any(|s| s == key));
                    let shape = schema(item)?;
                    fields.push((key.as_str(), if required || item.get("default").is_some() { shape } else { shape.optional() }));
                }
                if v["additionalProperties"].is_object() || v["additionalProperties"] == true { z::loose_object(fields) } else { z::object(fields) }
            }
            Some("object") => z::record(z::string(), schema(&v["additionalProperties"])?),
            Some("array") => z::array(schema(&v["items"])?),
            Some("integer") => z::number().int(),
            Some("number") => z::number(),
            Some("boolean") => z::boolean(),
            Some("null") => z::null(),
            Some("string") => match v["format"].as_str() {
                Some("uuid") => z::uuid(),
                Some("date-time") => z::datetime(),
                _ if v["trim"] == true => z::string().trim(),
                _ => z::string(),
            },
            None => z::unknown(),
            Some(other) => return Err(Error::other(format!("Unsupported fixture schema {other}"))),
        }
    };
    for key in ["minimum", "minLength", "minItems"] {
        if let Some(n) = v[key].as_f64() {
            field = field.min(n);
        }
    }
    for key in ["maximum", "maxLength", "maxItems"] {
        if let Some(n) = v[key].as_f64() {
            field = field.max(n);
        }
    }
    if let Some(n) = v["exclusiveMinimum"].as_f64() {
        field = field.gt(n);
    }
    if let Some(value) = v.get("default") {
        field = field.default(value.clone());
    }
    if let Some(text) = v["description"].as_str() {
        field = field.describe(text);
    }
    Ok(match v["transform"].as_str() {
        Some("strip-nul") => field.transform(|value| {
            let stripped = value.as_str().unwrap_or_default().replace('\0', "");
            Value::String(if stripped.is_empty() { "x".into() } else { stripped })
        }),
        Some("boolean-as-text") => field.transform(|value| Value::Bool(madops_base_core::js::truthy(&value))),
        _ => field,
    })
}

fn strings(v: &'static Value) -> Vec<&'static str> {
    v.as_array().into_iter().flatten().filter_map(Value::as_str).collect()
}

fn text(v: &'static Value) -> &'static str {
    v.as_str().unwrap_or_default()
}

fn visitor(v: &'static Value, token: &'static Value) -> VisitorEntry {
    VisitorEntry {
        token: Arc::new(move |input| Some(PublicToken { kind: token["kind"].as_str()?.into(), value: input.get(token["value"].as_str()?)?.as_str()?.into() })),
        turnstile: v["turnstile"] == true,
        host: v["host"] == true,
        portal_host: v["portalHost"] == true,
        form_on: v["formOn"].as_str(),
        may_call: strings(&v["mayCall"]),
        own_object: v["ownObject"] == true,
        proves: v["proves"].as_str(),
        allowed_hosts: None,
    }
}

fn spends(name: &'static str, guide: CostEstimate) -> Spends {
    Spends {
        estimate: Arc::new(move |input, _| {
            let mut cost = guide.clone();
            let to = input["to"].as_str().unwrap_or_default();
            match name {
                "attack.poke" => cost.amount_micros = 1000 + input["note"].as_str().unwrap_or_default().encode_utf16().count() as i64,
                "wallet.pay" | "supplier.pay" => {
                    cost.amount_micros = input["amountMicros"].as_i64().unwrap_or_default();
                    cost.description = format!("Pay {to}");
                }
                "supplier.order" | "supplier.order-elsewhere" => {
                    cost.amount_micros = input["ownMicros"].as_i64().unwrap_or_default();
                    cost.description = format!("Order from {to}");
                }
                _ => {}
            }
            cost
        }),
        reserve: None,
        when_refused: None,
        named: None,
    }
}

pub(super) fn apply(tool: &mut Tool, v: &'static Value) -> Result<(), Error> {
    if let Some(permission) = v.get("permission") {
        tool.permission = Permission { module: text(&permission["module"]), action: serde_json::from_value(permission["action"].clone())? };
    }
    if let Some(principals) = v.get("principals") {
        tool.principals = serde_json::from_value(principals.clone())?;
    }
    if let Some(flag) = v["operatorOwn"].as_bool() {
        tool.operator_own = flag;
    }
    if let Some(includes) = v.get("includes") {
        tool.includes = strings(includes);
    }
    if let Some(calls) = v.get("calls") {
        tool.calls = match calls {
            Value::Null => None,
            Value::String(s) if s == "any" => Some(Calls::Any),
            _ => Some(Calls::Only(strings(calls))),
        };
    }
    if let Some(input) = v.get("input") {
        tool.input = schema(input)?;
    }
    if let Some(output) = v.get("output") {
        tool.output = schema(output)?;
    }
    if let Some(sensitive) = v.get("sensitive") {
        tool.sensitive = if sensitive == false { None } else { Some(Sensitivity::always(serde_json::from_value(sensitive["kind"].clone())?)) };
    }
    Ok(())
}

pub(super) fn build(v: &'static Value) -> Result<Tool, Error> {
    let name = text(&v["name"]);
    let undo = &v["undo"];
    let mut tool = Tool {
        name,
        title: text(&v["title"]),
        description: text(&v["description"]),
        scope: serde_json::from_value(v["scope"].clone())?,
        tables: strings(&v["tables"]),
        action_class: serde_json::from_value(v["actionClass"].clone())?,
        undo: if let Some(target) = undo["tool"].as_str() {
            UndoRule::Tool {
                tool: target,
                restores_paused: undo.get("restoresPaused").map(|value| serde_json::from_value(value.clone())).transpose()?,
                remade_as: undo.get("remadeAs").map(|value| serde_json::from_value(value.clone())).transpose()?,
                leaves: undo.get("leaves").map(strings).unwrap_or_default(),
            }
        } else {
            UndoRule::None { none: text(&undo["none"]), leaves: strings(&undo["leaves"]) }
        },
        exposure: if let Some(closed) = v["exposure"].get("closedTo") {
            Exposure::ClosedTo { surfaces: serde_json::from_value(closed.clone())?, reason: text(&v["exposure"]["reason"]) }
        } else {
            Exposure::All
        },
        copy: CopyRule { snapshots: text(&v["copy"]["snapshots"]), shared_items: text(&v["copy"]["sharedItems"]), reason: v["copy"]["reason"].as_str() },
        examples: serde_json::from_value(v["examples"].clone())?,
        mcp_core: v["mcp"]["core"] == true,
        spends: if v["estimate"].is_object() { Some(spends(name, serde_json::from_value(v["estimate"].clone())?)) } else { None },
        nested_in: v.get("nestedIn").map(strings),
        visitor: v.get("visitor").map(|entry| visitor(entry, &v["token"])),
        refuses_by_contract: v["refusesByContract"]["code"].as_str(),
        stands: v.get("stands").map(|s| (text(&s["kind"]), strings(&s["keeps"]))),
        on_events: strings(&v["onEvents"]),
        when_paused: v.get("onEvents").map(|_| if v["whenPaused"] == "drop" { WhenPaused::Drop } else { WhenPaused::Hold }),
        ..Tool::default()
    };
    if let Some(r) = v.get("runsAs") {
        tool.runs_as = Some(RunsAs {
            principal: serde_json::from_value(r["principal"].clone())?,
            through: text(&r["through"]),
            work: text(&r["work"]),
            names: r.get("names").map(|n| (text(&n["kind"]), text(&n["table"]), text(&n["column"]))),
        });
    }
    if v["performs"] == true {
        tool.performs = Some(Arc::new(|input| vec![PerformedAction { tool: "fixture.remove".into(), input: input.clone() }]));
    }
    apply(&mut tool, v)?;
    if let (Some(name), z::Def::Object { shape, .. }) = (v["token"]["value"].as_str(), &tool.input.0.def) {
        for (_, field) in shape.iter().filter(|(key, _)| key == name) {
            bearer_text(field.clone());
        }
    }
    Ok(tool)
}
