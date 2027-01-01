// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Mutex;

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::record::fields::{LoadFields, hidden_keys, load_fields};
use madops_base::record::{Place, access::may_do, find_records, hooks::seen_ids, kinds::resolve_kind};
use madops_base::tool::RoleAction;
use serde_json::{Map, Value, json};

use crate::catalogue::{FactSight, trigger_spec};
use crate::js::Obj;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Need {
    pub fields: Option<Vec<String>>,
    pub record: Option<(String, Vec<String>)>,
    pub module: Option<String>,
    pub keyed: bool,
}

impl Need {
    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        if let Some(fields) = &self.fields {
            out.insert("fields".into(), json!(fields));
        }
        if let Some((kind, ids)) = &self.record {
            out.insert("record".into(), json!({ "kind": kind, "id": if let [id] = ids.as_slice() { json!(id) } else { json!(ids) } }));
        }
        if let Some(module) = &self.module {
            out.insert("module".into(), json!(module));
        }
        if self.keyed {
            out.insert("keyed".into(), json!(true));
        }
        Value::Object(out)
    }
}

pub fn one_or_many(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(id)) => vec![id.clone()],
        other => crate::js::strings(other),
    }
}

const OWN_FACTS: [&str; 5] = ["eventId", "at", "actor", "contactId", "formRef"];

pub fn needs_of(kind: &str, facts: &Obj, values: Option<&BTreeMap<String, Vec<String>>>) -> Vec<(String, Need)> {
    let spec = trigger_spec(kind);
    let mut out: Vec<(String, Need)> = Vec::new();
    for fact in facts.keys() {
        if OWN_FACTS.contains(&fact.as_str()) {
            continue;
        }
        let sight = spec.and_then(|s| s.facts.iter().find(|f| f.name == fact).map(|f| f.sight.clone()));
        if let Some(named) = values.and_then(|v| v.get(fact)) {
            let record = match sight {
                Some(FactSight::RecordName { kind_fact, kind, id_fact }) => {
                    Some((facts.get(kind_fact).and_then(Value::as_str).unwrap_or(kind).to_owned(), one_or_many(facts.get(id_fact))))
                }
                _ => None,
            };
            out.push((fact.clone(), Need { fields: Some(named.clone()), record, ..Need::default() }));
            continue;
        }
        let Some(sight) = sight else {
            if let Some(seen) = spec.and_then(|s| s.seen_in) {
                out.push((fact.clone(), Need { module: Some(seen.to_owned()), ..Need::default() }));
            }
            continue;
        };
        let need = match sight {
            FactSight::Plain | FactSight::RecordName { .. } => continue,
            FactSight::FieldKeyed => Need { keyed: true, ..Need::default() },
            FactSight::Module(module) => Need { module: Some(module.to_owned()), ..Need::default() },
            FactSight::Record { record, id_fact, fields } => {
                Need { fields: Some(fields.iter().map(|s| (*s).to_owned()).collect()), record: Some((record.to_owned(), one_or_many(facts.get(id_fact)))), ..Need::default() }
            }
            FactSight::FieldOf(of) => {
                let field = facts.get(of).and_then(Value::as_str).filter(|s| !s.is_empty());
                Need { fields: Some(field.map(|f| vec![f.to_owned()]).unwrap_or_default()), ..Need::default() }
            }
            FactSight::Fields(fields) => Need { fields: Some(fields.iter().map(|s| (*s).to_owned()).collect()), ..Need::default() },
        };
        set_need(&mut out, fact, need);
    }
    out
}

fn set_need(out: &mut Vec<(String, Need)>, fact: &str, need: Need) {
    if let Some(slot) = out.iter_mut().find(|(name, _)| name == fact) {
        slot.1 = need;
    } else {
        out.push((fact.to_owned(), need));
    }
}

pub fn needs_json(needs: &[(String, Need)]) -> Value {
    Value::Object(needs.iter().map(|(k, n)| (k.clone(), n.to_json())).collect())
}

pub struct Judge<'a> {
    reader: &'a Ctx,
    place: Place,
    hidden: Mutex<HashMap<String, BTreeSet<String>>>,
    rights: Mutex<HashMap<String, bool>>,
    seen: Mutex<HashMap<String, bool>>,
}

impl<'a> Judge<'a> {
    pub fn new(reader: &'a Ctx, place: Place, known: BTreeMap<String, BTreeSet<String>>) -> Self {
        Judge { reader, place, hidden: Mutex::new(known.into_iter().collect()), rights: Mutex::new(HashMap::new()), seen: Mutex::new(HashMap::new()) }
    }

    pub async fn hidden(&self, kind: &str) -> Result<BTreeSet<String>, Error> {
        if let Some(found) = self.hidden.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(kind) {
            return Ok(found.clone());
        }
        let db = self.reader.db()?;
        let defs = load_fields(db, &self.place, Some(kind), LoadFields::default()).await?;
        let keys = hidden_keys(&defs, &self.reader.visibility);
        self.hidden.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(kind.to_owned(), keys.clone());
        Ok(keys)
    }

    pub async fn may(&self, module: &str) -> Result<bool, Error> {
        if let Some(found) = self.rights.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(module) {
            return Ok(*found);
        }
        let asked = may_do(self.reader, &self.place, module, RoleAction::View).await?;
        self.rights.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(module.to_owned(), asked);
        Ok(asked)
    }

    pub async fn sees(&self, kind: &str, id: &str) -> Result<bool, Error> {
        let key = format!("{kind}:{id}");
        if let Some(found) = self.seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&key) {
            return Ok(*found);
        }
        let asked = self.sees_now(kind, id).await?;
        self.seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(key, asked);
        Ok(asked)
    }

    async fn sees_all(&self, kind: &str, ids: &[String]) -> Result<bool, Error> {
        for id in ids {
            if !self.sees(kind, id).await? {
                return Ok(false);
            }
        }
        Ok(!ids.is_empty())
    }

    async fn sees_now(&self, kind: &str, id: &str) -> Result<bool, Error> {
        if id.is_empty() {
            return Ok(false);
        }
        let db = self.reader.db()?;
        let Some(info) = find_records(db, &self.place, &[id.to_owned()], false).await?.shift_remove(id) else { return Ok(false) };
        if info.kind != kind {
            return Ok(false);
        }
        let spec = resolve_kind(db, &self.place, &info.kind).await?;
        if !self.may(&spec.module).await? {
            return Ok(false);
        }
        Ok(seen_ids(self.reader, &self.place, std::slice::from_ref(&info)).await?.contains(&info.id))
    }
}

pub struct AsSeen {
    pub facts: Obj,
    pub withheld: Vec<String>,
}

pub async fn facts_as_seen(facts: &Obj, needs: &[(String, Need)], kind: Option<&str>, judge: Option<&Judge<'_>>) -> Result<AsSeen, Error> {
    let mut withheld: Vec<String> = Vec::new();
    let mut out = facts.clone();
    for (fact, need) in needs {
        if !facts.contains_key(fact) {
            continue;
        }
        let Some(judge) = judge else {
            out.shift_remove(fact);
            withheld.push(fact.clone());
            continue;
        };
        if let Some(module) = &need.module {
            if !judge.may(module).await? {
                out.shift_remove(fact);
                withheld.push(fact.clone());
                continue;
            }
        }
        if let Some((record_kind, record_ids)) = &need.record {
            if !judge.sees_all(record_kind, record_ids).await? {
                out.shift_remove(fact);
                withheld.push(fact.clone());
                continue;
            }
            let hidden = judge.hidden(record_kind).await?;
            if need.fields.as_deref().unwrap_or(&[]).iter().any(|f| hidden.contains(f)) {
                out.shift_remove(fact);
                withheld.push(fact.clone());
            }
            continue;
        }
        let Some(kind) = kind else { continue };
        if let Some(fields) = need.fields.as_ref().filter(|f| !f.is_empty()) {
            let hidden = judge.hidden(kind).await?;
            if fields.iter().any(|f| hidden.contains(f)) {
                out.shift_remove(fact);
                withheld.push(fact.clone());
            }
            continue;
        }
        if need.keyed {
            let Some(value) = facts.get(fact).and_then(Value::as_object) else { continue };
            let hidden = judge.hidden(kind).await?;
            let gone: Vec<String> = value.keys().filter(|k| hidden.contains(*k)).cloned().collect();
            if gone.is_empty() {
                continue;
            }
            out.insert(fact.clone(), Value::Object(value.iter().filter(|(k, _)| !gone.contains(k)).map(|(k, v)| (k.clone(), v.clone())).collect()));
            for key in gone {
                withheld.push(format!("{fact}.{key}"));
            }
        }
    }
    Ok(AsSeen { facts: if withheld.is_empty() { facts.clone() } else { out }, withheld })
}

pub async fn withhold_answers(shown: &mut AsSeen, needs: &[(String, Need)], judge: &Judge<'_>) -> Result<(), Error> {
    for (fact, _) in needs.iter().filter(|(_, need)| need.keyed) {
        if shown.facts.contains_key(fact) && !judge.may("contacts").await? {
            shown.facts.shift_remove(fact);
            shown.withheld.push(fact.clone());
        }
    }
    Ok(())
}

pub fn is_withheld(withheld: &[String], path: &str) -> bool {
    withheld.iter().any(|w| path == w || path.starts_with(&format!("{w}.")))
}
