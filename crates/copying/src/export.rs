// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::error::ToolError;
use madops_base::seams::copying::{BindingKind, CallFailed, Exported, SetupCaller, SetupError, SetupKind};
use serde_json::{Value, json};

use crate::{
    Kind::{self, *},
    agent, catalogue, fit, list, review_id, settings,
    shape::{Fields, binding, error, fields, holds, missing, non_null, object, reference, select},
    sites, stages, templates, workflow,
};

async fn read(kind: Kind, c: &SetupCaller, id: &str) -> Result<Value, SetupError> {
    match kind {
        CustomField => {
            for record in list::FIELD_RECORDS {
                if let Some(found) = list::fields_of(c, record).await?.into_iter().find(|field| field["id"] == id) {
                    return Ok(found);
                }
            }
            Err(error(format!("no {} {id}", kind.label())))
        }
        Tag | Role | Snippet | CalendarGroup => {
            list::single(kind, c).await?.into_iter().find(|entry| entry["id"] == id).ok_or_else(|| match kind {
                Snippet | CalendarGroup => missing(&kind.tool("list"), kind.label()),
                _ => error(format!("no {} {id}", kind.label())),
            })
        }
        ReviewSettings => {
            if id != review_id(&c.sub_account_id) {
                return Err(CallFailed { tool: kind.tool("export"), error: ToolError::not_found("There are no review settings with that id here.") }.into());
            }
            c.call_value(&kind.tool("export"), json!({}), Some(&format!("export:{id}"))).await
        }
        _ => {
            let action = match kind {
                Dashboard | Site | Course | EmailTemplate | KnowledgeBase | Product | Offer | ChatWidget => "export",
                _ => "get",
            };
            let key = if kind == Form { "export" } else { action };
            c.call_value(&kind.tool(action), json!({"id": id}), Some(&format!("{key}:{id}"))).await
        }
    }
}

fn left(kind: Kind, got: &Value) -> Vec<String> {
    let set = |key: &str| holds(&got[key]);
    let away = got["after"].text("url").is_some_and(|url| !url.starts_with('/'));
    let hands_over = &got["handoff"];
    let said = match kind {
        Calendar => vec![
            (set("tellUserIds") || set("notifyEmails"), "Choose who else is told of its bookings.".to_owned()),
            (set("redirectUrl"), "After booking, people went on to a page of the business it came from: set this one's own.".to_owned()),
            (set("visibleTo"), "Only some people saw it. Here everyone does, until you choose who.".to_owned()),
        ],
        Pipeline => vec![(set("visibleTo"), "Only some people saw it. Here everyone does, until you choose who.".to_owned())],
        Form => vec![
            (set("notify") || set("emailTo"), "Choose who is told of its answers.".to_owned()),
            (got.items("fields").iter().any(|field| field["type"] == "payment"), "Choose the Payment account it takes money on.".to_owned()),
            (away, "After sending it, people went on to a page of the business it came from: set this one's own.".to_owned()),
        ],
        LiveAgent => vec![
            (set("channelAccountIds"), "Choose where it answers: its numbers, chats and other Channels.".to_owned()),
            (holds(&hands_over["userId"]) || holds(&hands_over["agentIds"]) || hands_over["ticket"].is_object(), "Choose who it hands over to.".to_owned()),
            (got["transfer"].is_object(), "Choose who it transfers calls to.".to_owned()),
            (set("ownKeyId"), "It ran on the business's own AI key. Here it runs on the Wallet.".to_owned()),
        ],
        DocumentTemplate => {
            vec![(got.items("items").iter().any(|line| line["priceId"].is_string()), "Its lines from Products stayed behind: add this business's own.".to_owned())]
        }
        AiSkill => vec![(set("fileIds"), "Its files stayed behind: add them again.".to_owned())],
        Offer => vec![(set("notCopied"), "It opened more than courses: add this business's own groups, channels, pages, events or files.".to_owned())],
        ReviewSettings => got.items("bindings").iter().filter_map(|b| b.text("detail")).map(|detail| (true, detail.to_owned())).collect(),
        _ => vec![],
    };
    said.into_iter().filter(|(is, _)| *is).map(|(_, said)| said).collect()
}

pub async fn export(kind: Kind, c: &SetupCaller, id: &str) -> Result<Exported, SetupError> {
    if kind == Setting {
        return settings::export(c, id).await;
    }
    let got = read(kind, c, id).await?;
    let row = fields(&got);
    let source_id = match kind {
        Calendar | Site | Form | ReviewSettings => id,
        _ => got.text("id").unwrap_or_default(),
    };
    let name = match kind {
        DocumentTemplate | HelpArticle => got.text("title"),
        CustomObject => got.text("plural"),
        Course | Product | Offer => got["definition"].text("name"),
        ReviewSettings => Some(list::REVIEW_NAME),
        _ => got.text("name"),
    };
    let mut refs = vec![];
    let mut bindings = vec![];
    let definition = match kind {
        Setting => unreachable!(),
        CustomField => {
            let mut d = select(row, &["kind", "type", "required", "options"]);
            d.extend(non_null(row, &["formula", "condition"]));
            d
        }
        Tag => non_null(row, &["color", "category"]),
        Pipeline => {
            let mut d = object(json!({"stages": stages::export(&got)}));
            if got[stages::OWN_PROBABILITY] == true {
                d.insert(stages::OWN_PROBABILITY.into(), json!(true));
            }
            d
        }
        Workflow => {
            let draft = fields(&got["draft"]);
            bindings = workflow::bindings(draft);
            select(row, &["type", "draft"])
        }
        Calendar => {
            if !got["assignment"].items("userIds").is_empty() {
                bindings.push(binding(BindingKind::User, "user-to-book"));
            }
            if let Some(product) = got["product"].text("id") {
                refs.push(reference("product", product));
            }
            let mut d = row.clone();
            for key in ["id", "link", "name", "customSlug", "customLink", "goneUserIds", "tellUserIds", "visibleTo"] {
                d.shift_remove(key);
            }
            if d.shift_remove("followsBusiness") == Some(json!(true)) {
                fit::without_zone(&mut d);
            }
            d
        }
        Role => select(row, &["rights", "onlyAssigned", "hiddenFields"]),
        CustomValue => select(row, &["value"]),
        AiSkill => select(row, &["instructions"]),
        LiveAgent => {
            refs.extend(got.strings("calendarIds").map(|id| reference("calendar", id)));
            refs.extend(got.strings("workflowIds").chain(got["afterCall"]["workflowId"].as_str()).map(|id| reference("workflow", id)));
            agent::export(c, &got).await?
        }
        ProjectTemplate => select(row, &["roles", "tasks"]),
        Dashboard => select(row, &["widgets"]),
        CampaignTemplate => templates::campaign(&got["definition"]),
        Site => {
            let backend = sites::backend(c, id).await?;
            object(json!({"site": select(row, &["type", "files", "forms", "banner"]), "backend": backend}))
        }
        Form => {
            let mut d = object(json!({"formKind": got["kind"]}));
            d.extend(sites::form_input(row));
            d
        }
        Course => fields(&got["definition"]).clone(),
        EmailTemplate => select(row, &["subject", "usesBrandStyles", "document"]),
        Snippet => select(row, &["body", "subject", "folder"]),
        DocumentTemplate => templates::document(row),
        InvoiceTemplate => {
            let mut d = object(json!({"type": got["type"], "lines": templates::portable_lines(got.items("portableLines"))}));
            d.extend(templates::terms(row));
            d
        }
        AdTemplate => {
            let mut d = select(row, &["network", "objective", "category", "tags"]);
            d.insert("tree".into(), got["definition"].clone());
            d
        }
        KnowledgeBase => select(row, &["sources", "tables"]),
        HelpArticle => {
            let mut d = select(row, &["body", "category"]);
            d.insert("published".into(), json!(got["status"] == "published"));
            d
        }
        ReviewWidget => templates::WIDGET_PARTS.iter().map(|&key| (key.to_owned(), got[key].clone())).collect(),
        CalendarGroup => {
            refs.extend(got.strings("calendarIds").map(|id| reference("calendar", id)));
            select(row, &["calendarIds", "active"])
        }
        TriggerLink => {
            if got["kind"] != "trigger" {
                return Err(missing("links.get", "trigger link"));
            }
            let to = &got["destination"];
            if let Some(id) = to.text("projectId") {
                refs.push(reference("site", id));
            } else if let Some(id) = to.text("formId") {
                refs.push(reference("form", id));
            }
            select(row, &["destination", "target", "style", "fallbackUrl"])
        }
        CustomObject => templates::custom_object(&got),
        Product | Offer | ChatWidget => {
            let d = fields(&got["definition"]);
            if kind == Product && catalogue::products_of_offers(c).await?.contains(source_id) {
                let title = name.unwrap_or(id);
                return Err(error(format!(
                    "\"{title}\" is the product a membership Offer sells, so it copies with its Offer, never on its own. Choose that Offer (kind membership-offer) instead."
                )));
            }
            if kind == Offer {
                refs = catalogue::offer_refs(d, source_id);
            }
            bindings = kind.bindings_of(d);
            d.clone()
        }
        ReviewSettings => {
            bindings = serde_json::from_value(got["bindings"].clone()).map_err(|e| error(e.to_string()))?;
            fields(&got["definition"]).clone()
        }
    };
    Ok(Exported { kind: kind.kind().into(), source_id: source_id.into(), name: name.unwrap_or_default().into(), definition, refs, bindings, left: left(kind, &got) })
}
