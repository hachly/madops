// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use crate::context::Ctx;
use crate::db::Param;
use crate::error::Error;
use crate::ids::is_uuid;
use crate::json::iso_ms;
use crate::record::{EXAMPLE_ID, ListAfter, ListPosition, PRINCIPALS, input_key, invalid, read_position, record_data, write_list_position};
use crate::tenant::PrincipalKind;
use crate::tool::{ActionClass, Exposure, Permission, RoleAction, Tool, ToolScope, handler, leak};
use crate::z::{self, Schema};
use serde_json::{Value, json};

pub use crate::staff_mcp::{GET, LIST, PARTNERS, SIGNUPS, STUCK};

pub fn operator() -> Tool {
    Tool {
        action_class: ActionClass::Read,
        scope: ToolScope::Account,
        permission: Permission { module: "cloud", action: RoleAction::View },
        principals: vec![PrincipalKind::Operator],
        operator_own: true,
        copy: record_data(),
        ..Tool::default()
    }
}

pub fn page_input(fields: Vec<(&str, Schema)>) -> Schema {
    z::strict_object(fields.into_iter().chain([
        ("cursor", z::string().max(512).optional()),
        ("limit", z::coerce_number().int().min(1).max(100).optional()),
    ]))
}

pub fn page_output(fields: Vec<(&str, Schema)>) -> Schema {
    z::object(fields.into_iter().chain([("asOf", z::bounded_instant()), ("nextCursor", z::string().nullable())]))
}

pub struct Page {
    pub limit: usize,
    pub after: Option<String>,
    pub now: i64,
    key: String,
}

impl Page {
    pub async fn new(ctx: &Ctx, name: &str, input: &Value) -> Result<Self, Error> {
        let key = input_key(name, input);
        let cursor = input["cursor"].as_str();
        let after = read_position(cursor, &key)?.after.map(|p| p.id);
        if cursor.is_some() && !after.as_deref().is_some_and(is_uuid) {
            return Err(invalid("cursor", "Ask for the first page again.").into());
        }
        let now = ctx.db()?.query_opt("SELECT now() AS at", &[]).await?.and_then(|r| r.ms("at")).ok_or_else(|| Error::other("No database time"))?;
        Ok(Self { limit: input["limit"].as_u64().unwrap_or(50) as usize, after, now, key })
    }

    pub fn answer(&self, field: &str, mut items: Vec<Value>) -> Value {
        let at = iso_ms(self.now);
        let next = (items.len() > self.limit).then(|| {
            let id = items[self.limit - 1]["id"].as_str().unwrap_or_default().to_owned();
            write_list_position(&ListPosition { after: Some(ListAfter { at: at.clone(), id }), ..ListPosition::default() }, &self.key)
        });
        items.truncate(self.limit);
        json!({ (field): items, "asOf": at, "nextCursor": next })
    }
}

pub fn batch(name: &'static str, callers: Vec<&'static str>, sql: String, fields: Vec<(&str, Schema)>, days: bool) -> Tool {
    let mut input = vec![("ids", z::array(z::uuid()).min(1).max(100))];
    if days {
        input.push(("days", z::number().int().min(1).max(90).optional()));
    }
    let row = z::object(std::iter::once(("id", z::uuid())).chain(fields));
    Tool {
        name,
        title: "Read Cloud summary fields",
        description: "Use this to read a bounded batch of status and usage fields inside the Cloud overview.",
        input: z::object(input),
        output: z::object([("rows", z::array(row))]),
        nested_in: Some(callers),
        exposure: Exposure::Unlisted { reason: "Only part of the Cloud overview." },
        examples: vec![json!({ "ids": [EXAMPLE_ID] })],
        handler: handler(move |input, ctx| {
            let sql = sql.clone();
            async move {
                let ids: Vec<&str> = input["ids"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                let mut params = vec![Param::array(&ids)];
                if days {
                    params.push(Param::from(input["days"].as_i64().unwrap_or(7)));
                }
                let rows = ctx.db()?.query(&sql, &params).await?;
                Ok(json!({ "rows": rows.iter().map(|r| r.to_json()).collect::<Vec<_>>() }))
            }
        }),
        ..operator()
    }
}

pub fn setup(module: &'static str, flags: &[&str], connections: &[&str], counts: &[&str], extra: Option<&str>, days: bool) -> Vec<Tool> {
    let mut fields = flags.iter().map(|k| (*k, z::boolean()))
        .chain(connections.iter().map(|k| (*k, z::boolean().nullable())))
        .chain(counts.iter().map(|k| (*k, z::number().int()))).collect::<Vec<_>>();
    let columns = |fields: &[(&str, Schema)]| fields.iter().map(|(k, _)| format!("\"{k}\"")).collect::<Vec<_>>().join(", ");
    let local = format!("SELECT {} FROM public.{module}_setup(tenancy.account_id(), tenancy.sub_account_id())", columns(&fields));
    let checklist = Tool {
        name: leak(format!("{module}.setup")),
        title: "Read setup progress",
        description: "Use this to check the current Sub-account's setup for the onboarding checklist.",
        output: z::object(fields.clone()),
        permission: Permission { module, action: RoleAction::View },
        principals: PRINCIPALS.to_vec(),
        copy: record_data(),
        exposure: Exposure::Unlisted { reason: "Only part of the onboarding checklist." },
        nested_in: Some(vec!["get-started.get", "get-started.update", "onboarding-checklists.get", "onboarding-checklists.update", "account.home.get"]),
        examples: vec![json!({})],
        handler: handler(move |_, ctx| {
            let sql = local.clone();
            async move {
                ctx.db()?.query_opt(&sql, &[]).await?.map(|r| r.to_json()).ok_or_else(|| Error::other("Setup check returned no row"))
            }
        }),
        ..Tool::default()
    };
    if let Some(field) = extra {
        fields.push((field, z::number().int()));
    }
    let args = if days { "$1, $2" } else { "$1" };
    let dates: Vec<&'static str> = flags.iter().chain(connections).flat_map(|k| [leak(format!("{k}DoneAt")), leak(format!("{k}StartedAt"))]).collect();
    fields.extend(dates.into_iter().map(|k| (k, z::bounded_instant().nullable())));
    if days {
        fields.push((leak(format!("{module}Failures")), z::array(z::object([
            ("channel", z::string().optional()), ("status", z::string()), ("reason", z::string()), ("count", z::number().int()), ("lastAt", z::bounded_instant()),
        ]))));
    }
    let sql = format!("SELECT id, {} FROM public.cloud_{module}({args}) JOIN public.cloud_{module}_detail({args}) USING (id)", columns(&fields));
    vec![checklist, batch(leak(format!("cloud.{module}.read")), vec![GET, LIST, STUCK], sql, fields, days)]
}
