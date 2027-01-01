// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::Arc;

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::js::js_keys;
use madops_base::record::{ID, list_param, merge_fields_in, of_a_run, offered_merge_field_schema, offered_merge_fields, record_tool, unknown_merge_fields};
use madops_base::shared::{MergeGrammar, js, merge_field_uses};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

use crate::types::Records;

const TEMPLATE_READ: &str = "email-templates.get";

const VIEW: Permission = Permission { module: "contacts", action: RoleAction::View };

fn for_schema() -> z::Schema {
    z::enumeration(&["message", "email"]).default("message").describe(
        "What the text is: \"message\" (a text, an email written for one person, a bulk send, a snippet, a workflow's step) or \"email\" (an email template or Campaign, whose text may also name an RSS feed's items and, where a Workflow sends it, its trigger's and earlier steps' values). Both fill a Contact's fields, custom values, and the business's and the sender's fields.",
    )
}

fn is_rss(field: &str) -> bool {
    js::trim(field).get(..4).is_some_and(|start| start.eq_ignore_ascii_case("rss."))
}

fn texts(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(text) => out.push(text.clone()),
        Value::Array(items) => items.iter().for_each(|item| texts(item, out)),
        Value::Object(map) => js_keys(map).into_iter().filter_map(|key| map.get(key)).for_each(|item| texts(item, out)),
        _ => {}
    }
}

fn without_fallback(all: &[String]) -> HashSet<String> {
    all.iter().flat_map(|text| merge_field_uses(text, MergeGrammar::default())).filter(|u| u.fallback.is_none()).map(|u| u.field).collect()
}

fn fields_in(all: &[String]) -> Vec<String> {
    all.iter().flat_map(|text| merge_fields_in(text)).collect()
}

async fn list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    Ok(json!({ "fields": offered_merge_fields(&ctx, None).await? }))
}

async fn check(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let given: Vec<String> = input.get("texts").and_then(Value::as_array).map_or_else(Vec::new, |all| all.iter().map(|t| t.as_str().unwrap_or("").to_owned()).collect());
    let as_email = input.get("for").and_then(Value::as_str) == Some("email");
    let for_email = |field: &str| is_rss(field) || as_email && of_a_run(field);
    let mut bare = without_fallback(&given);
    let mut unknown = unknown_merge_fields(&ctx, &fields_in(&given), None, if as_email { Some(&for_email) } else { None }).await?;
    if let Some(id) = input.get("emailTemplateId").and_then(Value::as_str) {
        let template = ctx.tools().call(TEMPLATE_READ, json!({ "id": id })).await?.into_result()?;
        let mut found = Vec::new();
        texts(&Value::Array(vec![template.get("subject").cloned().unwrap_or(Value::Null), template.get("document").cloned().unwrap_or(Value::Null)]), &mut found);
        bare.extend(without_fallback(&found));
        unknown.extend(unknown_merge_fields(&ctx, &fields_in(&found), None, Some(&for_email)).await?);
    }
    let mut once: Vec<String> = Vec::new();
    for field in unknown {
        if !once.contains(&field) {
            once.push(field);
        }
    }
    let held: Vec<&String> = once.iter().filter(|f| bare.contains(*f)).collect();
    Ok(json!({ "unknown": once, "held": held }))
}

pub fn tools(_records: &Arc<Records>) -> Vec<Tool> {
    let list = record_tool(Tool {
        name: "merge-fields.list",
        title: "List merge fields",
        description: "Every merge field an editor offers here, from the one vocabulary every module fills: a Contact's standard fields ({{contact.first_name}}, {{contact.email}}, the address parts), the custom fields the caller sees ({{contact.<key>}}), the Sub-account's custom values ({{custom_values.<id>}}) and business hours, the business's ({{business.name}}, {{business.phone}}: its default number, or the one in its profile, as written in its country, E.164 in a tel: link; {{business.email}}, {{business.address}}, {{business.city}}, and {{business.booking_link}}: the page of its first Calendar that takes bookings online) and the sender's ({{user.first_name}}: the User sending, or the Contact's owner where none does, as in a workflow) and the Contact's owner's ({{owner.name}}, {{owner.phone}}, {{owner.email}}). Each comes with what it holds and the older spellings that read the same value ({{record.firstName}}). Write one with a fallback after a bar: {{contact.first_name|there}}. A site's pages, their titles and links fill in the business's fields and the custom values, as they are at each visit. In a site that other businesses will get a copy of (a Snapshot), write these fields; in one business's own site, write the value itself. Where a business has no value yet, its page leaves out the sentence, button or section that needs it, so a headline takes a fallback, and is written to read well with it: \"Plumbers in {{business.city|your area}}\" does, \"What our customers in {{business.city|your area}} say\" doesn't, so it goes without the field.",
        input: z::object([("for", for_schema())]),
        output: z::object([("fields", z::array(offered_merge_field_schema()))]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: VIEW,
        examples: vec![json!({ "for": "message" }), json!({ "for": "email" })],
        handler: handler(list),
        ..Tool::default()
    });

    let check = record_tool(Tool {
        name: "merge-fields.check",
        title: "Check merge fields",
        description: "Names the merge fields of some text (a message, a subject, a snippet) or of an email template (emailTemplateId: its subject and text) that nothing knows, once each. One with a fallback goes out as its fallback; held names those without one: a message written by hand is not sent with one of these, and a message that goes by itself (a workflow, a campaign, an appointment) goes without the sentence it is in. It never refuses: an editor shows them before a send, a save or a publish.",
        input: z::object([
            ("texts", list_param(z::string().max(20_000)).refine(|all| all.as_array().map_or(0, Vec::len) <= 20, "At most 20 texts.").optional()),
            ("emailTemplateId", ID.clone().optional()),
            ("for", for_schema()),
        ]),
        output: z::object([("unknown", z::array(z::string())), ("held", z::array(z::string()))]),
        tables: Vec::new(),
        action_class: ActionClass::Read,
        permission: VIEW,
        examples: vec![json!({ "texts": ["Hi {{contact.first_name|there}}, your size is {{contact.shoe_size}}."] })],
        handler: handler(check),
        ..Tool::default()
    });

    vec![list, check]
}
