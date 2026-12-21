// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::context::Ctx;
use madops_base::error::Error;
use madops_base::record::record_tool;
use madops_base::seams::pages::{
    BrandTheme, FORMAT_VERSION, KINDS, STARTERS, SUPPORTED_VERSIONS, TOKENS, Tokens, component_set, document_schema, kind_schema, resolve_tokens,
};
use madops_base::shared::templates::{TemplateCard, TemplatePreview, card_matches, template_card, template_list_input_with};
use madops_base::tool::{Permission, RoleAction, Tool, handler};
use madops_base::z;
use serde_json::{Value, json};

pub async fn tokens_for(ctx: &Ctx, styles: &Value) -> Result<Tokens, Error> {
    let theme = ctx.tools().call("brands.theme.get", json!({})).await?.into_result().ok().map(serde_json::from_value::<BrandTheme>).transpose()?;
    Ok(resolve_tokens(theme.as_ref(), styles["tokens"].as_object()))
}

async fn format(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let tokens = tokens_for(&ctx, &Value::Null).await?;
    let entries = TOKENS.map(|name| json!({"name": name, "value": tokens.get(name)}));
    Ok(json!({"current": FORMAT_VERSION, "supported": SUPPORTED_VERSIONS, "kinds": KINDS, "tokens": entries}))
}

async fn components(input: Value, _ctx: Ctx) -> Result<Value, Error> {
    let kind = serde_json::from_value(input["kind"].clone())?;
    let components: Vec<_> = component_set(kind).iter().map(|c| json!({"type": c.type_, "title": c.title, "props": c.props, "children": c.children})).collect();
    Ok(json!({"kind": kind, "components": components}))
}

async fn starters(input: Value, _ctx: Ctx) -> Result<Value, Error> {
    let mut starters = Vec::new();
    let mut cards = Vec::new();
    for s in STARTERS.iter().filter(|s| input["kind"].as_str().is_none_or(|kind| kind == s.kind.as_str())) {
        let card = TemplateCard {
            id: s.id.clone(),
            kind: "page-starter".into(),
            name: s.name.clone(),
            description: s.description.clone(),
            category: Some(s.kind.as_str().into()),
            tags: vec![],
            source: "built-in".into(),
            updated_at: None,
            preview: TemplatePreview::None,
            saved: None,
        };
        if card_matches(&card, input["query"].as_str(), input["category"].as_str(), input["source"].as_str()) {
            starters.push(s);
            cards.push(card);
        }
    }
    Ok(json!({"starters": starters, "cards": cards, "nextCursor": null}))
}

pub fn tools() -> Vec<Tool> {
    let prop = z::object([
        ("name", z::string()),
        ("type", z::string()),
        ("required", z::boolean()),
        ("token", z::string().nullable()),
        ("choices", z::array(z::string()).optional()),
        ("fields", z::array(z::object([("name", z::string()), ("type", z::enumeration(&["text", "url", "image"]))])).optional()),
    ]);
    let component = z::object([("type", z::string()), ("title", z::string()), ("props", z::array(prop)), ("children", z::boolean())]);
    let starter = z::object([
        ("id", z::string()),
        ("name", z::string()),
        ("kind", kind_schema()),
        ("document", document_schema()),
        ("description", z::string().optional()),
        ("subject", z::string().optional()),
    ]);
    let token = z::object([("name", z::string()), ("value", z::string().nullable())]);
    const VIEW: Permission = Permission { module: "builder", action: RoleAction::View };
    vec![
        record_tool(Tool {
            name: "builder.format.get",
            title: "Read the page format",
            description: "The page format every web page, email and print document is written in: its current version and the versions a document may name, the three kinds (web, email, print, each with its own component set: see builder.components.list), and the design tokens as they resolve for this Sub-account's Brand. A document is { format, kind, body }, its body a tree of components { type, props, children? }; a prop { token: \"colour.primary\" } takes a token's value.",
            input: z::object([]),
            output: z::object([
                ("current", z::number().int().positive()),
                ("supported", z::array(z::number().int().positive())),
                ("kinds", z::array(kind_schema())),
                ("tokens", z::array(token)),
            ]),
            permission: VIEW,
            examples: vec![json!({})],
            handler: handler(format),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "builder.components.list",
            title: "List a component set",
            description: "The components one kind of document may hold, each with the props it takes (name, type, whether it is required, the token a colour or font prop takes when unset, and the values a choice takes) and whether it holds children. Email-safe components leave out what mail apps break (forms, video, signature fields: a video-link block is the picture of a video linked to where it plays); a list prop whose items are objects names their fields; print-safe ones add page headers and footers, page breaks and numbers, line items, totals, Record fields and signing fields.",
            input: z::object([("kind", kind_schema())]),
            output: z::object([("kind", kind_schema()), ("components", z::array(component))]),
            answers_credential: Some(None),
            permission: VIEW,
            examples: vec![json!({"kind":"email"}), json!({"kind":"print"})],
            handler: handler(components),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "builder.starters.list",
            title: "List the ready layouts",
            description: "The ready layouts a project can start from (builder.projects.create with starter): an invoice, an estimate and a receipt to print, a receipt email, a notification email and ready emails for a small business (a newsletter, a promotion, a welcome, an appointment reminder, a review request, a reactivation and a holiday greeting, each with its subject), and a blank web page. They take the Brand's styles. Also as template cards (cards: category is the kind, print, email or web).",
            input: template_list_input_with([("kind", kind_schema().optional())]),
            output: z::object([("starters", z::array(starter)), ("cards", z::array(template_card())), ("nextCursor", z::string().nullable())]),
            permission: VIEW,
            examples: vec![json!({}), json!({"kind":"print"})],
            handler: handler(starters),
            ..Tool::default()
        }),
    ]
}
