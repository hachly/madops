// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::error::Error;
use madops_base::js::js_keys;
use madops_base::json::JsonObject;
use madops_base::record::{MergeSpot, fill_merge_fields, merge_fields_in};
use madops_base::seams::declared::sites::Filled;
use madops_base::seams::pages::{Component, Fill, FillSpot, Kind, PropType, STYLE_TYPES, Tokens, Warning, component_spec, map_prose_text, style_safe, token_ref};
use madops_base::shared::escape_html;
use serde_json::Value;

pub(crate) fn spot(s: &MergeSpot) -> FillSpot {
    FillSpot { in_link: s.in_link, in_query: s.in_query, as_data: s.as_data }
}

struct Body<'a> {
    kind: Kind,
    tokens: &'a Tokens,
    fill: &'a dyn Fill,
    warnings: &'a mut Vec<Warning>,
    warned: HashSet<String>,
}

impl Body<'_> {
    fn text(&mut self, raw: &str, path: &str, html: bool) -> String {
        for field in merge_fields_in(raw) {
            if !self.fill.known(&field) && self.warned.insert(field.clone()) {
                self.warnings.push(Warning {
                    code: "unknown-merge-field".into(),
                    message: format!("{{{{{field}}}}} is not a field we know, so it shows its fallback."),
                    path: Some(path.into()),
                });
            }
        }
        fill_merge_fields(
            raw,
            &|field, at| {
                if html && let Some(value) = self.fill.html(field) {
                    return Some(value);
                }
                self.fill.value(field, &spot(at)).map(|value| if html { escape_html(&value) } else { value })
            },
            MergeSpot::default(),
        )
    }

    fn token(&self, name: &str) -> Value {
        self.tokens.get(name).and_then(Clone::clone).map_or(Value::Null, Value::String)
    }

    fn walk(&mut self, body: &[Component], path: &str) -> Result<Vec<Filled>, Error> {
        let mut result = Vec::with_capacity(body.len());
        for (index, component) in body.iter().enumerate() {
            let at = format!("{path}.{index}");
            let specs = component_spec(self.kind, &component.type_).map_or(&[][..], |s| &s.props);
            let mut props = JsonObject::new();
            if let Some(given) = &component.props {
                for name in js_keys(given) {
                    let raw = &given[name];
                    let prop = specs.iter().find(|p| p.name == *name);
                    let token = token_ref(raw);
                    let value = token.as_deref().map(|t| self.token(t));
                    let filled = value.as_ref().unwrap_or(raw);
                    let mapped = match prop {
                        Some(p) if STYLE_TYPES.contains(&p.type_) => {
                            if !style_safe(p.type_, p.choices.as_deref(), filled) {
                                continue;
                            }
                            filled.clone()
                        }
                        Some(p) if p.type_ == PropType::Prose => {
                            let path = format!("{at}.props.{name}");
                            map_prose_text(raw, &mut |words| self.text(words, &path, false))?
                        }
                        _ if token.is_none() && raw.is_string() => Value::String(self.text(
                            raw.as_str().unwrap_or_default(),
                            &format!("{at}.props.{name}"),
                            prop.is_some_and(|p| p.type_ == PropType::Html),
                        )),
                        _ => filled.clone(),
                    };
                    props.insert(name.clone(), mapped);
                }
            }
            for prop in specs {
                if let Some(token) = &prop.token
                    && props.get(&prop.name).is_none_or(|v| v.is_null() || v == "")
                {
                    props.insert(prop.name.clone(), self.token(token));
                }
            }
            let children = self.walk(component.children.as_deref().unwrap_or_default(), &format!("{at}.children"))?;
            result.push(Filled { type_: component.type_.clone(), props, children, path: at });
        }
        Ok(result)
    }
}

pub(crate) fn fill_body(kind: Kind, body: &[Component], tokens: &Tokens, fill: &dyn Fill, base: &str, warnings: &mut Vec<Warning>) -> Result<Vec<Filled>, Error> {
    Body { kind, tokens, fill, warnings, warned: HashSet::new() }.walk(body, &format!("{base}.body"))
}
