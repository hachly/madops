// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use crate::issue::{ErrorMap, Given, Issue, PathItem, finalize};
use crate::js::{self, Opt, as_number, number_string, number_value, ordered_keys, same_value_zero};
use crate::{Check, CheckKind, Def, FormatKind, Node, Schema, url_parser};
use serde_json::{Map, Value};

pub(crate) struct Payload {
    pub value: Opt,
    pub issues: Vec<Issue>,
    pub aborted: bool,
}

impl Payload {
    fn new(value: Opt) -> Self {
        Payload { value, issues: Vec::new(), aborted: false }
    }
}

pub struct Ctx<'a> {
    issues: &'a mut Vec<Issue>,
    keep_going: Option<bool>,
    given: Given,
    owner: Option<Option<ErrorMap>>,
}

impl Ctx<'_> {
    pub fn add_issue(&mut self, mut issue: Issue) {
        if issue.keep_going.is_none() {
            issue.keep_going = self.keep_going;
        }
        if issue.given == Given::Undefined {
            issue.given = self.given;
        }
        match &self.owner {
            Some(owner) => self.issues.push(finalize(issue, owner.as_ref(), None)),
            None => self.issues.push(issue),
        }
    }

    pub fn add(&mut self, message: &str) {
        self.add_issue(Issue::custom(message));
    }
}

impl Issue {
    pub fn fatal(mut self) -> Self {
        self.keep_going = Some(false);
        self
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum In {
    No,
    Optional,
    Defaulted,
}

pub(crate) fn optin(schema: &Schema) -> In {
    match &schema.0.def {
        Def::Optional(inner) => {
            if optin(inner) == In::Defaulted {
                In::Defaulted
            } else {
                In::Optional
            }
        }
        Def::Catch(inner, _) => {
            if optin(inner) == In::Defaulted {
                In::Defaulted
            } else {
                In::Optional
            }
        }
        Def::Nullable(inner) | Def::Readonly(inner) => optin(inner),
        Def::Default(..) | Def::Prefault(..) => In::Defaulted,
        Def::Pipe(input, _) => optin(input),
        Def::Transform(_) => In::Optional,
        Def::Lazy(lazy) => optin(lazy.inner()),
        Def::Union(options) | Def::DiscriminatedUnion { options, .. } => {
            let ins: Vec<In> = options.iter().map(optin).collect();
            if ins.contains(&In::Defaulted) {
                In::Defaulted
            } else if ins.iter().any(|i| *i != In::No) {
                In::Optional
            } else {
                In::No
            }
        }
        _ => In::No,
    }
}

pub(crate) fn optout(schema: &Schema) -> bool {
    match &schema.0.def {
        Def::Optional(_) => true,
        Def::Nullable(inner) | Def::Readonly(inner) | Def::Catch(inner, _) => optout(inner),
        Def::Pipe(_, output) => optout(output),
        Def::Lazy(lazy) => optout(lazy.inner()),
        Def::Union(options) | Def::DiscriminatedUnion { options, .. } => options.iter().any(optout),
        _ => false,
    }
}

pub(crate) fn values_of(schema: &Schema) -> Option<Vec<Opt>> {
    match &schema.0.def {
        Def::Enum(values) | Def::Literal(values) => Some(values.iter().cloned().map(Some).collect()),
        Def::Null => Some(vec![Some(Value::Null)]),
        Def::Optional(inner) => values_of(inner).map(|mut v| {
            v.push(None);
            v
        }),
        Def::Nullable(inner) => values_of(inner).map(|mut v| {
            v.push(Some(Value::Null));
            v
        }),
        Def::Default(inner, _) | Def::Prefault(inner, _) | Def::Catch(inner, _) => values_of(inner),
        Def::NonOptional(inner) => values_of(inner).map(|v| v.into_iter().filter(Option::is_some).collect()),
        Def::Pipe(input, _) => values_of(input),
        Def::Union(options) => {
            let mut all = Vec::new();
            for option in options {
                all.extend(values_of(option)?);
            }
            Some(all)
        }
        _ => None,
    }
}

fn prop_values(schema: &Schema) -> Option<Vec<(String, Vec<Opt>)>> {
    match &schema.0.def {
        Def::Object { shape, .. } => {
            let mut out: Vec<(String, Vec<Opt>)> = Vec::new();
            for (key, field) in shape {
                if let Some(mut values) = values_of(field) {
                    if optin(field) != In::No {
                        values.push(None);
                    }
                    out.push((key.clone(), values));
                }
            }
            Some(out)
        }
        Def::DiscriminatedUnion { options, .. } => {
            let mut out: Vec<(String, Vec<Opt>)> = Vec::new();
            for option in options {
                for (key, values) in prop_values(option).unwrap_or_default() {
                    match out.iter_mut().find(|(k, _)| *k == key) {
                        Some(slot) => slot.1.extend(values),
                        None => out.push((key, values)),
                    }
                }
            }
            Some(out)
        }
        Def::Pipe(input, _) => prop_values(input),
        Def::Lazy(lazy) => prop_values(lazy.inner()),
        _ => None,
    }
}

fn same_opt(a: &Opt, b: &Opt) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => same_value_zero(a, b),
        _ => false,
    }
}

fn discriminator_map<'a>(options: &'a [Schema], discriminator: &str) -> Vec<(Opt, &'a Schema)> {
    let mut map: Vec<(Opt, &Schema)> = Vec::new();
    for (i, option) in options.iter().enumerate() {
        let values = prop_values(option).and_then(|pv| pv.into_iter().find(|(k, _)| k == discriminator).map(|(_, v)| v));
        let Some(values) = values else {
            panic!("Invalid discriminated union option at index \"{i}\"");
        };
        for value in values {
            if map.iter().any(|(v, _)| same_opt(v, &value)) {
                panic!("Duplicate discriminator value");
            }
            map.push((value, option));
        }
    }
    map
}

pub(crate) fn run(schema: &Schema, value: Opt) -> Payload {
    run_payload(schema, Payload::new(value))
}

pub(crate) fn run_payload(schema: &Schema, payload: Payload) -> Payload {
    let mut p = parse_def(schema, payload);
    run_checks(&schema.0, &mut p);
    p
}

fn aborted(p: &Payload, from: usize) -> bool {
    p.aborted || p.issues[from..].iter().any(|i| i.keep_going != Some(true))
}

fn explicitly_aborted(p: &Payload) -> bool {
    p.aborted || p.issues.iter().any(|i| i.keep_going == Some(false))
}

fn own(node: &Node, issue: Issue) -> Issue {
    finalize(issue, node.error.as_ref(), None)
}

fn type_issue(node: &Node, expected: &str, given: Given) -> Issue {
    let mut issue = Issue::raw("invalid_type", given);
    issue.expected = Some(expected.into());
    own(node, issue)
}

fn prefixed(key: PathItem, issues: Vec<Issue>) -> impl Iterator<Item = Issue> {
    issues.into_iter().map(move |mut i| {
        i.path.insert(0, key.clone());
        i
    })
}

fn handle_property(r: Payload, out: &mut Map<String, Value>, issues: &mut Vec<Issue>, key: &str, present: bool, field_in: In, field_out: bool) {
    if !present && field_out && field_in == In::Optional {
        return;
    }
    if !r.issues.is_empty() {
        if field_in != In::No && field_out && !present {
            return;
        }
        issues.extend(prefixed(PathItem::Key(key.into()), r.issues.clone()));
    }
    if !present && field_in == In::No {
        if r.issues.is_empty() {
            let mut issue = Issue::raw("invalid_type", Given::Undefined);
            issue.expected = Some("nonoptional".into());
            issue.path = vec![PathItem::Key(key.into())];
            issues.push(finalize(issue, None, None));
        }
        return;
    }
    if let Some(value) = r.value {
        out.insert(key.into(), value);
    }
}

fn parse_object(node: &Node, shape: &[(String, Schema)], catchall: Option<&Schema>, mut p: Payload) -> Payload {
    let mut input = match p.value {
        Some(Value::Object(map)) => map,
        _ => {
            let given = Given::of(&p.value);
            p.issues.push(type_issue(node, "object", given));
            return p;
        }
    };
    let mut out = Map::with_capacity(input.len().min(shape.len()));
    for (key, field) in shape {
        if key == "__proto__" {
            continue;
        }
        let value = input.get_mut(key).map(Value::take);
        let present = value.is_some();
        let r = run(field, value);
        handle_property(r, &mut out, &mut p.issues, key, present, optin(field), optout(field));
    }
    if let Some(catchall) = catchall {
        let mut unrecognized = Vec::new();
        let never = matches!(catchall.0.def, Def::Never);
        for key in ordered_keys(&input) {
            if shape.iter().any(|(k, _)| k == key) {
                continue;
            }
            if key == "__proto__" || never {
                if never {
                    unrecognized.push(key.clone());
                }
                continue;
            }
            let r = run(catchall, input.get(key).cloned());
            handle_property(r, &mut out, &mut p.issues, key, true, optin(catchall), optout(catchall));
        }
        if !unrecognized.is_empty() {
            let mut issue = Issue::raw("unrecognized_keys", Given::Object);
            issue.keys = Some(unrecognized);
            p.issues.push(own(node, issue).continuing(true));
        }
    }
    p.value = Some(Value::Object(js::js_ordered(out)));
    p
}

fn key_string(value: &Opt) -> Option<String> {
    match value {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Number(n)) => Some(number_string(n.as_f64().unwrap_or(f64::NAN))),
        _ => None,
    }
}

fn number_like(key: &str) -> bool {
    let body = key.strip_prefix('-').unwrap_or(key);
    let (int, frac) = match body.split_once('.') {
        Some((a, b)) => (a, Some(b)),
        None => (body, None),
    };
    !int.is_empty() && int.bytes().all(|b| b.is_ascii_digit()) && frac.is_none_or(|f| !f.is_empty() && f.bytes().all(|b| b.is_ascii_digit()))
}

fn invalid_key(node: &Node, key: &str) -> Issue {
    let mut issue = Issue::raw("invalid_key", Given::Text);
    issue.origin = Some("record".into());
    issue.path = vec![PathItem::Key(key.into())];
    own(node, issue)
}

fn parse_record(node: &Node, key_schema: &Schema, value_schema: &Schema, partial: bool, loose: bool, mut p: Payload) -> Payload {
    let input = match p.value {
        Some(Value::Object(map)) => map,
        _ => {
            let given = Given::of(&p.value);
            p.issues.push(type_issue(node, "record", given));
            return p;
        }
    };
    let mut out = Map::new();
    let values = values_of(key_schema);
    let mut unrecognized: Vec<String> = Vec::new();
    match (&values, partial) {
        (Some(values), false) => {
            let mut record_keys: Vec<String> = Vec::new();
            for key in values {
                let Some(name) = key_string(key) else { continue };
                record_keys.push(name.clone());
                if name == "__proto__" {
                    continue;
                }
                let key_result = run(key_schema, key.clone());
                if !key_result.issues.is_empty() {
                    p.issues.push(invalid_key(node, &name));
                    continue;
                }
                let Some(out_key) = key_string(&key_result.value) else { continue };
                if out_key == "__proto__" {
                    continue;
                }
                let r = run(value_schema, input.get(&name).cloned());
                let item = match key.as_ref().and_then(Value::as_u64) {
                    Some(n) => PathItem::Index(n as usize),
                    None => PathItem::Key(name.clone()),
                };
                p.issues.extend(prefixed(item, r.issues));
                if let Some(v) = r.value {
                    out.insert(out_key, v);
                }
            }
            for key in ordered_keys(&input) {
                if record_keys.contains(key) {
                    continue;
                }
                if loose {
                    if key != "__proto__" {
                        out.insert(key.clone(), input[key].clone());
                    }
                } else {
                    unrecognized.push(key.clone());
                }
            }
        }
        _ => {
            for key in ordered_keys(&input) {
                if key == "__proto__" {
                    continue;
                }
                let mut key_result = run(key_schema, Some(Value::String(key.clone())));
                if !key_result.issues.is_empty() && number_like(key) {
                    let retry = run(key_schema, Some(number_value(js::string_to_number(key))));
                    if retry.issues.is_empty() {
                        key_result = retry;
                    }
                }
                if !key_result.issues.is_empty() {
                    if loose {
                        out.insert(key.clone(), input[key].clone());
                    } else if values.is_some() {
                        unrecognized.push(key.clone());
                    } else {
                        p.issues.push(invalid_key(node, key));
                    }
                    continue;
                }
                let Some(out_key) = key_string(&key_result.value) else { continue };
                if out_key == "__proto__" {
                    continue;
                }
                let r = run(value_schema, Some(input[key].clone()));
                p.issues.extend(prefixed(PathItem::Key(key.clone()), r.issues));
                if let Some(v) = r.value {
                    out.insert(out_key, v);
                }
            }
        }
    }
    if !unrecognized.is_empty() {
        let mut issue = Issue::raw("unrecognized_keys", Given::Object);
        issue.keys = Some(unrecognized);
        p.issues.push(own(node, issue).continuing(true));
    }
    p.value = Some(Value::Object(js::js_ordered(out)));
    p
}

fn union_results(node: &Node, results: Vec<Payload>, mut p: Payload) -> Payload {
    let nonaborted: Vec<usize> = (0..results.len()).filter(|i| !aborted(&results[*i], 0)).collect();
    if nonaborted.len() == 1 {
        return results.into_iter().nth(nonaborted[0]).unwrap_or(p);
    }
    let mut issue = Issue::raw("invalid_union", Given::of(&p.value));
    issue.errors = Some(results.into_iter().map(|r| r.issues).collect());
    p.issues.push(own(node, issue));
    p
}

fn parse_union(node: &Node, options: &[Schema], p: Payload) -> Payload {
    if options.len() == 1 {
        return run_payload(&options[0], p);
    }
    let mut results = Vec::new();
    for option in options {
        let r = run(option, p.value.clone());
        if r.issues.is_empty() {
            return r;
        }
        results.push(r);
    }
    union_results(node, results, p)
}

fn merge_values(a: &Opt, b: &Opt) -> Result<Opt, ()> {
    match (a, b) {
        (None, None) => Ok(None),
        (Some(Value::Object(x)), Some(Value::Object(y))) => {
            let mut out = x.clone();
            for (k, v) in y {
                out.insert(k.clone(), v.clone());
            }
            for (k, xv) in x {
                if let Some(yv) = y.get(k) {
                    match merge_values(&Some(xv.clone()), &Some(yv.clone()))? {
                        Some(v) => {
                            out.insert(k.clone(), v);
                        }
                        None => {
                            out.shift_remove(k);
                        }
                    }
                }
            }
            Ok(Some(Value::Object(out)))
        }
        (Some(Value::Array(x)), Some(Value::Array(y))) => {
            if x.len() != y.len() {
                return Err(());
            }
            let mut out = Vec::new();
            for (a, b) in x.iter().zip(y) {
                out.push(merge_values(&Some(a.clone()), &Some(b.clone()))?.unwrap_or(Value::Null));
            }
            Ok(Some(Value::Array(out)))
        }
        (Some(x), Some(y)) if x == y && !x.is_object() && !x.is_array() => Ok(Some(x.clone())),
        (Some(Value::Number(x)), Some(Value::Number(y))) if x.as_f64() == y.as_f64() => Ok(a.clone()),
        _ => Err(()),
    }
}

fn parse_intersection(left: &Schema, right: &Schema, mut p: Payload) -> Payload {
    let l = run(left, p.value.clone());
    let r = run(right, p.value.clone());
    let mut unrec: Vec<(String, bool, bool)> = Vec::new();
    let mut unrec_issue: Option<Issue> = None;
    let mut key_issues: Vec<(String, Issue)> = Vec::new();
    for (side, issues) in [(0, &l.issues), (1, &r.issues)] {
        for issue in issues {
            let keys: Vec<String> = if issue.code == "unrecognized_keys" && issue.path.is_empty() {
                if unrec_issue.is_none() {
                    unrec_issue = Some(issue.clone());
                }
                issue.keys.clone().unwrap_or_default()
            } else if issue.code == "invalid_key" && issue.origin.as_deref() == Some("record") && issue.path.len() == 1 {
                let k = issue.path[0].to_string();
                if !key_issues.iter().any(|(x, _)| *x == k) {
                    key_issues.push((k.clone(), issue.clone()));
                }
                vec![k]
            } else {
                p.issues.push(issue.clone());
                continue;
            };
            for k in keys {
                let slot = match unrec.iter().position(|(x, _, _)| *x == k) {
                    Some(i) => i,
                    None => {
                        unrec.push((k, false, false));
                        unrec.len() - 1
                    }
                };
                if side == 0 {
                    unrec[slot].1 = true;
                } else {
                    unrec[slot].2 = true;
                }
            }
        }
    }
    let both: Vec<String> = unrec.into_iter().filter(|(_, l, r)| *l && *r).map(|(k, _, _)| k).collect();
    if !both.is_empty() {
        let aggregated: Vec<String> = match &unrec_issue {
            Some(issue) => both.iter().filter(|k| issue.keys.as_ref().is_some_and(|keys| keys.contains(k))).cloned().collect(),
            None => Vec::new(),
        };
        if let Some(mut issue) = unrec_issue.filter(|_| !aggregated.is_empty()) {
            issue.keys = Some(aggregated.clone());
            issue.message.clear();
            p.issues.push(finalize(issue, None, None));
        }
        for k in &both {
            if !aggregated.contains(k)
                && let Some((_, issue)) = key_issues.iter().find(|(x, _)| x == k)
            {
                p.issues.push(issue.clone());
            }
        }
    }
    match merge_values(&l.value, &r.value) {
        Ok(v) => p.value = v,
        Err(()) => {
            if !aborted(&p, 0) {
                panic!("Unmergable intersection");
            }
        }
    }
    p
}

fn parse_tuple(node: &Node, items: &[Schema], rest: Option<&Schema>, mut p: Payload) -> Payload {
    let input = match &p.value {
        Some(Value::Array(items)) => items.clone(),
        _ => {
            let given = Given::of(&p.value);
            p.issues.push(type_issue(node, "tuple", given));
            return p;
        }
    };
    let opt_start = |optional: &dyn Fn(&Schema) -> bool| {
        for i in (0..items.len()).rev() {
            if !optional(&items[i]) {
                return i + 1;
            }
        }
        0
    };
    let optin_start = opt_start(&|s| optin(s) != In::No);
    let optout_start = opt_start(&|s| optout(s));
    if rest.is_none() {
        if input.len() < optin_start {
            let mut issue = Issue::raw("too_small", Given::List);
            issue.minimum = Some(optin_start as f64);
            issue.inclusive = Some(true);
            issue.origin = Some("array".into());
            p.issues.push(own(node, issue));
            return p;
        }
        if input.len() > items.len() {
            let mut issue = Issue::raw("too_big", Given::List);
            issue.maximum = Some(items.len() as f64);
            issue.inclusive = Some(true);
            issue.origin = Some("array".into());
            p.issues.push(own(node, issue));
        }
    }
    let results: Vec<Payload> = items.iter().enumerate().map(|(i, item)| run(item, input.get(i).cloned())).collect();
    let mut out: Vec<Opt> = Vec::new();
    if let Some(rest) = rest {
        for (i, el) in input.iter().enumerate().skip(items.len()) {
            let r = run(rest, Some(el.clone()));
            p.issues.extend(prefixed(PathItem::Index(i), r.issues));
            while out.len() <= i {
                out.push(None);
            }
            out[i] = r.value;
        }
    }
    let mut length = out.len().max(items.len());
    for (i, r) in results.into_iter().enumerate() {
        let present = i < input.len();
        if !present && i >= optout_start && optin(&items[i]) == In::Optional {
            length = i;
            break;
        }
        if !r.issues.is_empty() {
            if !present && i >= optout_start {
                length = i;
                break;
            }
            p.issues.extend(prefixed(PathItem::Index(i), r.issues));
        }
        while out.len() <= i {
            out.push(None);
        }
        out[i] = r.value;
    }
    out.truncate(length);
    while out.len() > input.len() {
        let i = out.len() - 1;
        if i < items.len() && optout(&items[i]) && out[i].is_none() {
            out.pop();
        } else {
            break;
        }
    }
    p.value = Some(Value::Array(out.into_iter().map(|v| v.unwrap_or(Value::Null)).collect()));
    p
}

fn parse_def(schema: &Schema, mut p: Payload) -> Payload {
    let node = &*schema.0;
    match &node.def {
        Def::String { coerce } => {
            if *coerce {
                p.value = Some(Value::String(js::to_string(&p.value)));
            }
            if !matches!(p.value, Some(Value::String(_))) {
                let given = Given::of(&p.value);
                p.issues.push(type_issue(node, "string", given));
            }
            p
        }
        Def::Number { coerce } => {
            let x = if *coerce { js::to_number(&p.value) } else { p.value.as_ref().and_then(as_number).unwrap_or(f64::NAN) };
            let is_number = *coerce || matches!(p.value, Some(Value::Number(_)));
            if is_number && x.is_finite() {
                p.value = Some(number_value(x));
                return p;
            }
            let given = if is_number { Given::Number(x) } else { Given::of(&p.value) };
            let mut issue = Issue::raw("invalid_type", given);
            issue.expected = Some("number".into());
            if is_number {
                issue.received = Some(if x.is_nan() { "NaN".into() } else { number_string(x) });
            }
            p.issues.push(own(node, issue));
            p
        }
        Def::Boolean { coerce } => {
            if *coerce {
                p.value = Some(Value::Bool(js::truthy(&p.value)));
            }
            if !matches!(p.value, Some(Value::Bool(_))) {
                let given = Given::of(&p.value);
                p.issues.push(type_issue(node, "boolean", given));
            }
            p
        }
        Def::Null => {
            if !matches!(p.value, Some(Value::Null)) {
                let given = Given::of(&p.value);
                p.issues.push(type_issue(node, "null", given));
            }
            p
        }
        Def::Any | Def::Unknown | Def::Custom => p,
        Def::Never => {
            let given = Given::of(&p.value);
            p.issues.push(type_issue(node, "never", given));
            p
        }
        Def::Enum(values) | Def::Literal(values) => {
            if let Some(v) = &p.value
                && values.iter().any(|x| same_value_zero(x, v))
            {
                return p;
            }
            let mut issue = Issue::raw("invalid_value", Given::of(&p.value));
            issue.values = Some(values.clone());
            p.issues.push(own(node, issue));
            p
        }
        Def::Array(element) => {
            let items = match &mut p.value {
                Some(Value::Array(items)) => items,
                _ => {
                    let given = Given::of(&p.value);
                    p.issues.push(type_issue(node, "array", given));
                    return p;
                }
            };
            for (i, item) in items.iter_mut().enumerate() {
                let r = run(element, Some(item.take()));
                p.issues.extend(prefixed(PathItem::Index(i), r.issues));
                *item = r.value.unwrap_or(Value::Null);
            }
            p
        }
        Def::Object { shape, catchall } => parse_object(node, shape, catchall.as_ref(), p),
        Def::Record { key, value, partial, loose } => parse_record(node, key, value, *partial, *loose, p),
        Def::Union(options) => parse_union(node, options, p),
        Def::DiscriminatedUnion { discriminator, options, fallback } => {
            let found = match &p.value {
                Some(Value::Object(map)) => map.get(discriminator).cloned(),
                _ => {
                    let given = Given::of(&p.value);
                    p.issues.push(type_issue(node, "object", given));
                    return p;
                }
            };
            let table = discriminator_map(options, discriminator);
            if let Some((_, option)) = table.iter().find(|(v, _)| same_opt(v, &found)) {
                return run_payload(option, p);
            }
            if *fallback {
                return parse_union(node, options, p);
            }
            let mut issue = Issue::raw("invalid_union", Given::Object);
            issue.errors = Some(Vec::new());
            issue.note = Some("No matching discriminator".into());
            issue.discriminator = Some(discriminator.clone());
            issue.options = Some(table.iter().filter_map(|(v, _)| v.clone()).collect());
            issue.path = vec![PathItem::Key(discriminator.clone())];
            p.issues.push(own(node, issue));
            p
        }
        Def::Intersection(left, right) => parse_intersection(left, right, p),
        Def::Tuple { items, rest } => parse_tuple(node, items, rest.as_ref(), p),
        Def::Optional(inner) => {
            if p.value.is_none() {
                if optin(inner) != In::Defaulted {
                    return p;
                }
                let r = run(inner, None);
                p.value = if r.issues.is_empty() { r.value } else { None };
                return p;
            }
            run_payload(inner, p)
        }
        Def::Nullable(inner) => {
            if matches!(p.value, Some(Value::Null)) {
                return p;
            }
            run_payload(inner, p)
        }
        Def::Default(inner, value) => {
            if p.value.is_none() {
                p.value = Some(value.clone());
                return p;
            }
            let mut r = run_payload(inner, p);
            if r.value.is_none() {
                r.value = Some(value.clone());
            }
            r
        }
        Def::Prefault(inner, value) => {
            if p.value.is_none() {
                p.value = Some(value.clone());
            }
            run_payload(inner, p)
        }
        Def::Catch(inner, catch) => {
            let r = run(inner, p.value.clone());
            p.value = if r.issues.is_empty() { r.value } else { Some(catch(&r.issues, p.value.as_ref())) };
            p
        }
        Def::NonOptional(inner) => {
            let mut r = run_payload(inner, p);
            if r.issues.is_empty() && r.value.is_none() {
                r.issues.push(type_issue(node, "nonoptional", Given::Undefined));
            }
            r
        }
        Def::Readonly(inner) => run_payload(inner, p),
        Def::Pipe(input, output) => {
            let mut left = run_payload(input, p);
            if left.issues.iter().any(|i| i.code != "unrecognized_keys") {
                left.aborted = true;
                return left;
            }
            run_payload(output, Payload { value: left.value, issues: left.issues, aborted: false })
        }
        Def::Transform(f) => {
            let value = p.value.take();
            let mut ctx = Ctx { issues: &mut p.issues, keep_going: None, given: Given::of(&value), owner: Some(node.error.clone()) };
            p.value = f(value, &mut ctx);
            p
        }
        Def::Lazy(lazy) => run_payload(lazy.inner(), p),
    }
}

fn length_of(value: &Opt) -> Option<(f64, &'static str)> {
    match value {
        Some(Value::String(s)) => Some((js::code_points(s) as f64, "string")),
        Some(Value::Array(items)) => Some((items.len() as f64, "array")),
        Some(Value::Object(map)) => map.get("length").map(|l| (l.as_f64().unwrap_or(f64::NAN), "unknown")),
        _ => None,
    }
}

fn float_safe_remainder(value: f64, step: f64) -> f64 {
    let ratio = value / step;
    let rounded = ratio.round();
    let tolerance = 4.0 * f64::EPSILON * ratio.abs().max(1.0);
    if (ratio - rounded).abs() < tolerance { 0.0 } else { ratio - rounded }
}

fn number_range(format: &str) -> (f64, f64) {
    match format {
        "safeint" => (crate::MIN_SAFE_INTEGER, crate::MAX_SAFE_INTEGER),
        "int32" => (-2_147_483_648.0, 2_147_483_647.0),
        "uint32" => (0.0, 4_294_967_295.0),
        "float32" => (-3.4028234663852886e38, 3.4028234663852886e38),
        _ => (-f64::MAX, f64::MAX),
    }
}

fn check_issue(code: &str, value: &Opt) -> Issue {
    Issue::raw(code, Given::of(value))
}

fn apply_check(check: &Check, p: &mut Payload) -> Vec<Issue> {
    let keep = !check.abort;
    let mut out = Vec::new();
    match &check.kind {
        CheckKind::LessThan { value, inclusive } => {
            let Some(x) = p.value.as_ref().and_then(as_number) else { return out };
            if (*inclusive && x <= *value) || (!*inclusive && x < *value) {
                return out;
            }
            let mut issue = check_issue("too_big", &p.value);
            issue.origin = Some("number".into());
            issue.maximum = Some(*value);
            issue.inclusive = Some(*inclusive);
            out.push(issue.continuing(keep));
        }
        CheckKind::GreaterThan { value, inclusive } => {
            let Some(x) = p.value.as_ref().and_then(as_number) else { return out };
            if (*inclusive && x >= *value) || (!*inclusive && x > *value) {
                return out;
            }
            let mut issue = check_issue("too_small", &p.value);
            issue.origin = Some("number".into());
            issue.minimum = Some(*value);
            issue.inclusive = Some(*inclusive);
            out.push(issue.continuing(keep));
        }
        CheckKind::MultipleOf(step) => {
            let Some(x) = p.value.as_ref().and_then(as_number) else { return out };
            if float_safe_remainder(x, *step) == 0.0 {
                return out;
            }
            let mut issue = check_issue("not_multiple_of", &p.value);
            issue.origin = Some("number".into());
            issue.divisor = Some(*step);
            out.push(issue.continuing(keep));
        }
        CheckKind::NumberFormat(format) => {
            let Some(x) = p.value.as_ref().and_then(as_number) else { return out };
            let is_int = format.contains("int");
            let origin = if is_int { "int" } else { "number" };
            let (min, max) = number_range(format);
            if is_int {
                if x.fract() != 0.0 {
                    let mut issue = check_issue("invalid_type", &p.value);
                    issue.expected = Some(origin.into());
                    issue.format = Some((*format).into());
                    out.push(issue.continuing(false));
                    return out;
                }
                if x.abs() > crate::MAX_SAFE_INTEGER {
                    let mut issue = check_issue(if x > 0.0 { "too_big" } else { "too_small" }, &p.value);
                    if x > 0.0 {
                        issue.maximum = Some(crate::MAX_SAFE_INTEGER);
                    } else {
                        issue.minimum = Some(crate::MIN_SAFE_INTEGER);
                    }
                    issue.note = Some("Integers must be within the safe integer range.".into());
                    issue.origin = Some(origin.into());
                    issue.inclusive = Some(true);
                    out.push(issue.continuing(keep));
                    return out;
                }
            }
            if x < min {
                let mut issue = check_issue("too_small", &p.value);
                issue.origin = Some("number".into());
                issue.minimum = Some(min);
                issue.inclusive = Some(true);
                out.push(issue.continuing(keep));
            }
            if x > max {
                let mut issue = check_issue("too_big", &p.value);
                issue.origin = Some("number".into());
                issue.maximum = Some(max);
                issue.inclusive = Some(true);
                out.push(issue.continuing(keep));
            }
        }
        CheckKind::MaxLength(n) | CheckKind::MinLength(n) | CheckKind::LengthEquals(n) => {
            let Some((length, origin)) = length_of(&p.value) else { return out };
            let n = *n as f64;
            let mut issue = match &check.kind {
                CheckKind::MaxLength(_) if length > n => {
                    let mut i = check_issue("too_big", &p.value);
                    i.maximum = Some(n);
                    i
                }
                CheckKind::MinLength(_) if length < n => {
                    let mut i = check_issue("too_small", &p.value);
                    i.minimum = Some(n);
                    i
                }
                CheckKind::LengthEquals(_) if length != n => {
                    let mut i = if length > n { check_issue("too_big", &p.value) } else { check_issue("too_small", &p.value) };
                    if length > n {
                        i.maximum = Some(n);
                    } else {
                        i.minimum = Some(n);
                    }
                    i.exact = Some(true);
                    i
                }
                _ => return out,
            };
            issue.origin = Some(origin.into());
            issue.inclusive = Some(true);
            out.push(issue.continuing(keep));
        }
        CheckKind::StringFormat(format) => {
            let Some(Value::String(text)) = &p.value else { return out };
            let text = text.clone();
            let mut issue = check_issue("invalid_format", &p.value);
            issue.format = Some(format.format.clone());
            match &format.kind {
                FormatKind::Pattern => {
                    let Some(pattern) = &format.pattern else { return out };
                    if pattern.test(&text) {
                        return out;
                    }
                    issue.origin = Some("string".into());
                    issue.pattern = Some(pattern.to_string());
                    out.push(issue.continuing(keep));
                }
                FormatKind::Base64 => {
                    if !js::is_base64(&text) {
                        out.push(issue.continuing(keep));
                    }
                }
                FormatKind::Includes { text: needle, position } => {
                    if js::utf16_includes(&text, needle, *position) {
                        return out;
                    }
                    issue.origin = Some("string".into());
                    issue.includes = Some(needle.clone());
                    out.push(issue.continuing(keep));
                }
                FormatKind::StartsWith(prefix) => {
                    if text.starts_with(prefix.as_str()) {
                        return out;
                    }
                    issue.origin = Some("string".into());
                    issue.prefix = Some(prefix.clone());
                    out.push(issue.continuing(keep));
                }
                FormatKind::EndsWith(suffix) => {
                    if text.ends_with(suffix.as_str()) {
                        return out;
                    }
                    issue.origin = Some("string".into());
                    issue.suffix = Some(suffix.clone());
                    out.push(issue.continuing(keep));
                }
                FormatKind::Url { protocol, hostname, normalize } => {
                    let trimmed = js::trim(&text).to_string();
                    let strip = |s: &str| s.chars().filter(|c| !matches!(c, '\t' | '\n' | '\r')).collect::<String>();
                    let parse = url_parser();
                    if protocol.is_none() && hostname.is_none() && !*normalize {
                        if parse(&trimmed).is_some() {
                            p.value = Some(Value::String(strip(&trimmed)));
                        } else {
                            out.push(issue.continuing(keep));
                        }
                        return out;
                    }
                    let http_guard = protocol.as_ref().is_some_and(|re| re.source == "^https?$");
                    let lower = trimmed.to_ascii_lowercase();
                    if !*normalize && http_guard && !(lower.starts_with("http://") || lower.starts_with("https://")) {
                        issue.note = Some("Invalid URL format".into());
                        out.push(issue.continuing(keep));
                        return out;
                    }
                    let Some(url) = parse(&trimmed) else {
                        out.push(issue.continuing(keep));
                        return out;
                    };
                    if let Some(re) = hostname
                        && !re.test(&url.hostname)
                    {
                        let mut i = issue.clone();
                        i.note = Some("Invalid hostname".into());
                        i.pattern = Some(re.source.clone());
                        out.push(i.continuing(keep));
                    }
                    if let Some(re) = protocol {
                        let scheme = url.protocol.strip_suffix(':').unwrap_or(&url.protocol);
                        if !re.test(scheme) {
                            let mut i = issue.clone();
                            i.note = Some("Invalid protocol".into());
                            i.pattern = Some(re.source.clone());
                            out.push(i.continuing(keep));
                        }
                    }
                    p.value = Some(Value::String(if *normalize { url.href } else { strip(&trimmed) }));
                }
            }
        }
        CheckKind::Overwrite(f) => {
            if let Some(v) = p.value.take() {
                p.value = Some(f(v));
            }
        }
        CheckKind::Refine { test, path, params } => {
            if !test(p.value.as_ref()) {
                let mut issue = check_issue("custom", &p.value);
                issue.path = path.clone();
                issue.params = params.clone();
                out.push(issue.continuing(keep));
            }
        }
        CheckKind::SuperRefine(f) => {
            let mut raised = Vec::new();
            let mut ctx = Ctx { issues: &mut raised, keep_going: Some(keep), given: Given::of(&p.value), owner: None };
            f(p.value.as_ref(), &mut ctx);
            out.extend(raised);
        }
    }
    out
}

fn run_checks(node: &Node, p: &mut Payload) {
    let mut is_aborted = aborted(p, 0);
    for check in &node.checks {
        let has_when = matches!(check.kind, CheckKind::MaxLength(_) | CheckKind::MinLength(_) | CheckKind::LengthEquals(_));
        if has_when {
            if explicitly_aborted(p) || length_of(&p.value).is_none() {
                continue;
            }
        } else if is_aborted {
            continue;
        }
        let start = p.issues.len();
        let raised = apply_check(check, p);
        if raised.is_empty() {
            continue;
        }
        for issue in raised {
            p.issues.push(finalize(issue, check.error.as_ref(), node.error.as_ref()));
        }
        if !is_aborted {
            is_aborted = aborted(p, start);
        }
    }
}
