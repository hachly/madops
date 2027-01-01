// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::LazyLock;

use madops_base_core::json::js_cmp;
use madops_base_core::permission::{Right, also_allowed_by};
use madops_base_core::tool::{ROLE_ACTIONS, RoleAction};
use regex::Regex;
use serde::{Deserialize, Serialize};

pub use madops_base_core::permission::Rights;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BuiltInRole {
    Owner,
    Admin,
    User,
}

pub const BUILT_IN_ROLES: [BuiltInRole; 3] = [BuiltInRole::Owner, BuiltInRole::Admin, BuiltInRole::User];

impl BuiltInRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Admin => "admin",
            Self::User => "user",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Owner => "Owner",
            Self::Admin => "Admin",
            Self::User => "User",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "owner" => Some(Self::Owner),
            "admin" => Some(Self::Admin),
            "user" => Some(Self::User),
            _ => None,
        }
    }
}

pub const BUILT_IN_ROLE_VERSION: i64 = 1;

pub const ADMINISTRATION_MODULES: [&str; 9] = ["roles", "users", "keys", "apps", "operator-access", "billing", "client-plans", "rebilling", "reselling"];

pub const BUILT_IN_USER_LACKS: [&str; 3] = ["clients:create", "clients:edit", "clients:delete"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Role {
    pub id: Option<String>,
    pub built_in: Option<BuiltInRole>,
    pub name: String,
    pub sub_account_id: Option<String>,
    pub rights: Option<Rights>,
    pub only_assigned: bool,
    pub hidden_fields: Vec<String>,
    pub version: i64,
    pub deleted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RangeError(pub String);

impl std::fmt::Display for RangeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

static MODULE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9-]{0,62}$").expect("module pattern"));
static FIELD_KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9:._-]{0,127}$").expect("field key pattern"));

pub fn is_built_in_role(value: &str) -> bool {
    BuiltInRole::parse(value).is_some()
}

pub fn built_in_role(built_in: BuiltInRole) -> Role {
    Role {
        id: None,
        built_in: Some(built_in),
        name: built_in.name().to_owned(),
        sub_account_id: None,
        rights: None,
        only_assigned: false,
        hidden_fields: Vec::new(),
        version: BUILT_IN_ROLE_VERSION,
        deleted: false,
    }
}

pub fn allows(role: &Role, module: &str, action: RoleAction) -> bool {
    if role.deleted {
        return false;
    }
    match role.built_in {
        Some(BuiltInRole::Owner | BuiltInRole::Admin) => true,
        Some(BuiltInRole::User) => {
            let pair = format!("{module}:{}", action.as_str());
            action != RoleAction::ManageSettings && !ADMINISTRATION_MODULES.contains(&module) && !BUILT_IN_USER_LACKS.contains(&pair.as_str())
        }
        None => {
            let holds = |module: &str| role.rights.as_ref().and_then(|r| r.get(module)).is_some_and(|actions| actions.contains(&action));
            holds(module) || (module == "orders" && holds("payments"))
        }
    }
}

pub fn allows_tool(role: &Role, tool: &str, module: &str, action: RoleAction) -> bool {
    allows(role, module, action) || also_allowed_by(tool).is_some_and(|also| allows(role, also, action))
}

pub fn missing_rights(role: &Role, rights: &Rights) -> Vec<Right> {
    let mut missing = Vec::new();
    for (module, actions) in rights {
        for action in actions {
            if !allows(role, module, *action) {
                missing.push(Right { module: module.clone(), action: *action });
            }
        }
    }
    missing
}

pub fn normalise_rights<K, V, A>(rights: impl IntoIterator<Item = (K, V)>) -> Result<Rights, RangeError>
where
    K: AsRef<str>,
    V: IntoIterator<Item = A>,
    A: AsRef<str>,
{
    let mut entries: Vec<(String, Vec<String>)> =
        rights.into_iter().map(|(k, v)| (k.as_ref().to_owned(), v.into_iter().map(|a| a.as_ref().to_owned()).collect())).collect();
    entries.sort_by(|a, b| js_cmp(&a.0, &b.0));
    let mut out = Rights::new();
    for (module, actions) in entries {
        if !MODULE.is_match(&module) {
            return Err(RangeError(format!("\"{module}\" is not a module name")));
        }
        let mut seen: Vec<RoleAction> = Vec::new();
        for action in &actions {
            let Some(parsed) = RoleAction::parse(action) else {
                return Err(RangeError(format!("\"{action}\" is not a Role action")));
            };
            if !seen.contains(&parsed) {
                seen.push(parsed);
            }
        }
        if !seen.is_empty() {
            out.insert(module, ROLE_ACTIONS.iter().copied().filter(|a| seen.contains(a)).collect());
        }
    }
    Ok(out)
}

pub(crate) fn rights_as_text(rights: &Rights) -> BTreeMap<String, Vec<String>> {
    rights.iter().map(|(m, a)| (m.clone(), a.iter().map(|x| x.as_str().to_owned()).collect())).collect()
}

pub fn normalise_field_keys<A: AsRef<str>>(keys: &[A]) -> Result<Vec<String>, RangeError> {
    for key in keys {
        if !FIELD_KEY.is_match(key.as_ref()) {
            return Err(RangeError(format!("\"{}\" is not a field key", key.as_ref())));
        }
    }
    let mut out: Vec<String> = Vec::new();
    for key in keys {
        if !out.iter().any(|k| k == key.as_ref()) {
            out.push(key.as_ref().to_owned());
        }
    }
    out.sort_by(|a, b| js_cmp(a, b));
    Ok(out)
}

pub fn rights_to_rows(rights: &Rights) -> Vec<String> {
    rights.iter().flat_map(|(module, actions)| actions.iter().map(move |a| format!("{module}:{}", a.as_str()))).collect()
}

pub fn rights_from_rows<A: AsRef<str>>(rows: &[A]) -> Result<Rights, RangeError> {
    let mut grouped: Vec<(String, Vec<String>)> = Vec::new();
    for row in rows {
        let row = row.as_ref();
        let (module, action) = match row.rfind(':') {
            Some(at) => (row[..at].to_owned(), row[at + 1..].to_owned()),
            None => {
                let mut chars = row.chars();
                chars.next_back();
                (chars.as_str().to_owned(), row.to_owned())
            }
        };
        match grouped.iter_mut().find(|(m, _)| *m == module) {
            Some((_, actions)) => actions.push(action),
            None => grouped.push((module, vec![action])),
        }
    }
    normalise_rights(grouped)
}

#[derive(Clone, Copy, Debug)]
pub struct RoleShape<'a> {
    pub built_in: Option<BuiltInRole>,
    pub rights: Option<&'a Rights>,
    pub only_assigned: bool,
    pub hidden_fields: &'a [String],
}

impl<'a> From<&'a Role> for RoleShape<'a> {
    fn from(role: &'a Role) -> Self {
        Self { built_in: role.built_in, rights: role.rights.as_ref(), only_assigned: role.only_assigned, hidden_fields: &role.hidden_fields }
    }
}

pub fn widening_reason<'a>(inner: impl Into<RoleShape<'a>>, outer: &Role) -> Option<String> {
    let inner = inner.into();
    if outer.deleted {
        return Some("the Role it is measured against was deleted".to_owned());
    }
    if let Some(inner_built_in) = inner.built_in {
        if outer.built_in == Some(BuiltInRole::Owner) {
            return None;
        }
        if inner_built_in == BuiltInRole::Owner {
            return Some("it is the Owner Role, which only an Owner gives".to_owned());
        }
        if outer.built_in == Some(BuiltInRole::Admin) {
            return None;
        }
        if inner_built_in == BuiltInRole::User && outer.built_in == Some(BuiltInRole::User) {
            return None;
        }
        return Some(format!("it is the built-in {} Role, which allows more", inner_built_in.name()));
    }
    let empty = Rights::new();
    let missing = missing_rights(outer, inner.rights.unwrap_or(&empty));
    if !missing.is_empty() {
        let list: Vec<String> = missing.iter().map(|m| format!("{} in {}", m.action.as_str(), m.module)).collect();
        return Some(format!("it allows {}", list.join(", ")));
    }
    if outer.only_assigned && !inner.only_assigned {
        return Some("it shows Records beyond those assigned".to_owned());
    }
    let shown: Vec<&String> = outer.hidden_fields.iter().filter(|f| !inner.hidden_fields.contains(f)).collect();
    if !shown.is_empty() {
        let list: Vec<&str> = shown.iter().map(|s| s.as_str()).collect();
        return Some(format!("it shows the hidden field{} {}", if shown.len() > 1 { "s" } else { "" }, list.join(", ")));
    }
    None
}
