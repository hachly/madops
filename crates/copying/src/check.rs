// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;

use madops_base::shared::js::trim;
use serde_json::Value;

use crate::{
    Kind::{self, *},
    settings::OWN_NAME,
    shape::Fields,
    sites::{FORM_KINDS, SITE_TYPES},
};

pub fn check(kind: Kind, d: &Value) -> Option<String> {
    let valid = d.is_object()
        && match kind {
            CustomField | ChatWidget => d["type"].is_string(),
            Tag | Workflow | Calendar | CampaignTemplate | ReviewWidget => true,
            Setting if d["key"] == OWN_NAME => return Some("A business's name is its own and cannot be shared: each Sub-account keeps its name.".into()),
            Setting => d["key"].is_string() && d.get("value").is_some(),
            Pipeline => {
                let mut keys = HashSet::new();
                for stage in d.items("stages") {
                    let Some(name) = stage.text("name").filter(|name| !trim(name).is_empty()) else {
                        return Some("Each stage needs a name.".into());
                    };
                    let key = stage.text("key").unwrap_or(name);
                    if !keys.insert(key) {
                        return Some(format!("Two stages share the key \"{key}\"."));
                    }
                }
                !keys.is_empty()
            }
            Role => d["rights"].is_object(),
            CustomValue => d["value"].is_string(),
            AiSkill => d.text("instructions").is_some_and(|s| !trim(s).is_empty()),
            LiveAgent => d["instructions"].is_object(),
            ProjectTemplate => d["tasks"].is_array(),
            Dashboard => d["widgets"].is_array() && d.get("name").is_none_or(Value::is_string),
            Site => d["site"].text("type").is_some_and(|s| SITE_TYPES.contains(&s)) && d["site"]["files"].is_object(),
            Form => {
                let valid = d["fields"].is_array() && d.items("fields").iter().all(|f| f["label"].is_string() && f["type"].is_string());
                if valid && d.get("formKind").is_some() && !d.text("formKind").is_some_and(|s| FORM_KINDS.contains(&s)) {
                    return Some("A form's formKind is form, survey or quiz.".into());
                }
                valid
            }
            Course => d["name"].is_string() && d["modules"].is_array(),
            EmailTemplate => d["document"].is_array(),
            Snippet => d.text("body").is_some_and(|body| !body.is_empty()),
            DocumentTemplate => d["body"].is_object(),
            InvoiceTemplate => matches!(d.text("type"), Some("invoice" | "estimate")) && !d.items("lines").is_empty(),
            AdTemplate => d["network"].is_string() && d["objective"].is_string() && d["tree"].is_object(),
            KnowledgeBase => d["sources"].is_array(),
            HelpArticle => d["body"].is_string(),
            CalendarGroup => !d.items("calendarIds").is_empty(),
            TriggerLink => d["destination"].is_object(),
            CustomObject => d["singular"].is_string() && d["nameField"].is_object(),
            Product => d["name"].is_string() && d["prices"].is_array(),
            Offer => d["name"].is_string(),
            ReviewSettings => d["channel"].is_string() && d["aiMode"].is_string(),
        };
    (!valid).then(|| message(kind).to_owned())
}

fn message(kind: Kind) -> &'static str {
    match kind {
        CustomField => r#"A custom field needs a type, such as { "type": "text" }."#,
        Tag => r#"A tag is { "color"?, "category"? }."#,
        Setting => r#"A setting is { "value" } under the setting's key."#,
        Pipeline => r#"A pipeline is { "stages": [{ "key", "name" }] } with at least one stage."#,
        Workflow => r#"A workflow is { "type", "draft" }, a Workflow definition."#,
        Calendar => r#"A Calendar is the Calendar options, such as { "durationMinutes": 30 }."#,
        Role => r#"A Role is { "rights": { "<module>": ["<action>", ...] }, "onlyAssigned"?, "hiddenFields"? }."#,
        CustomValue => r#"A custom value is { "value": "<text>" }."#,
        AiSkill => r#"An AI skill is { "instructions": "<what the AI should do>" }, and needs instructions."#,
        LiveAgent => r#"A Live AI agent is its definition, as live-ai-agents.get answers it, with { "instructions": { "prompt" } }."#,
        ProjectTemplate => r#"A Project template is { "roles": [...], "tasks": [{ "title", "dueAfterDays", "role", "parent", "waitsOn", "status" }] }."#,
        Dashboard => r#"A dashboard is { "widgets": [{ "type", "title", "metric", "period", ... }] }."#,
        CampaignTemplate => {
            r#"A Campaign template is { "text", "media": [{ "url", "kind" }], "link", "firstComment", "notes", "networks": { "<network>": { "text", "media", "firstComment" } } }."#
        }
        Site => {
            r#"A site is { "site": { "type": one of website, funnel, store, webinar, blog, "files": { "<path>": "<content>" }, "forms": [...] }, "backend": { "tables", "functions", "linkToContacts" } }."#
        }
        Form => {
            r#"A form is { "formKind": "form", "survey" or "quiz" (form when absent), "fields": [{ "label", "type", "key"?, "mapTo"?, ... }], "slides"?, "scoring"?, "css"? }."#
        }
        Course => {
            r#"A course is { "name", "description", "modules": [{ "key", "name", "release", "lessons": [{ "key", "name", "kind", "body", ... }] }] }, as memberships.courses.export answers it."#
        }
        EmailTemplate => r#"An email template is { "subject", "document": [components], "usesBrandStyles"? }, as email-templates.export answers it."#,
        Snippet => r#"A snippet is { "body", "subject"?, "folder"? }."#,
        DocumentTemplate => {
            r#"A document template is { "body": { "format", "kind": "print", "body": [...] }, "items"?, "payment"? }, as payments.documents.templates.get answers it."#
        }
        InvoiceTemplate => {
            r#"An invoice or estimate template is { "type": "invoice" | "estimate", "lines": [{ "description", "quantity", "unitAmount" }], ... }, as payments.invoice-templates.get answers it."#
        }
        AdTemplate => r#"An ad template is { "network", "objective", "category"?, "tags"?, "tree": { "campaign", "adSets" } }."#,
        KnowledgeBase => {
            r#"A knowledge base is { "sources": [{ "kind": "qa" | "text" | "products" | "records", ... }], "tables": [{ "name", "csv" }] }, as knowledge-bases.export answers it."#
        }
        HelpArticle => r#"A help article is { "body", "category"?, "status"? }, its title as its name."#,
        ReviewWidget => r#"A review widget is { "handReviews", "videos", "minRating", "maxReviews", "layout", "aiSummary", "design" }."#,
        CalendarGroup => r#"A Calendar group is { "calendarIds": [...], "active"? } with at least one Calendar."#,
        TriggerLink => r#"A trigger link is { "destination": { "url" } | { "projectId" } | { "formId" }, "style"?, "fallbackUrl"? }."#,
        CustomObject => {
            r#"A custom object is { "key", "singular", "icon"?, "nameField": { "name", "unique" }, "fields": [{ "name", "type", ... }] }, its plural as its name."#
        }
        Product => {
            r#"A product is { "name", "prices": [{ "amount": { "amountMicros", "currency" }, "recurring"? }], "options"?, "variants"? }, as payments.products.export answers it."#
        }
        Offer => {
            r#"An Offer is { "name", "items": [{ "kind": "course", "id" }], "plans": [{ "name", "amount", "recurring"?, "trialDays"? }], ... }, as memberships.offers.export answers it."#
        }
        ChatWidget => {
            r#"A chat widget is { "type", "preChat", "greeting", "officeHours", "awayMessage", "aiNotice", "color", "spam", "spamAction", "design" }, as sites.chat-widgets.export answers it."#
        }
        ReviewSettings => {
            r#"Review settings are { "channel", "message", "subject", "cooldownDays", "sms", "email", "whatsapp", "aiMode", "aiWait", ... }, as reputation.settings.export answers them."#
        }
    }
}
