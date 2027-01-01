// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod agent;
mod along;
mod calendar;
mod catalogue;
mod check;
mod export;
mod fit;
mod list;
mod place;
mod settings;
mod shape;
mod sites;
mod stages;
mod templates;
mod workflow;

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::json::{JsonObject, same_value};
use madops_base::seams::copying::{
    AsksPerson, BindingKind, BindingNeed, CUSTOM_VALUE_NAMES, Change, Exported, InPlace, Listed, Made, Placement, SetupCaller, SetupError, SetupKind, TouchedChange, register_setup_kinds,
    stable_id,
};
use madops_base::tool::SensitiveKind;
use serde_json::{Value, json};

use Kind::*;
use shape::{Fields, binding, holds};

macro_rules! kinds {
    ($($kind:ident => ($name:literal, $module:literal, $label:literal, $tools:literal)),+ $(,)?) => {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Kind { $($kind),+ }

        impl Kind {
            fn metadata(self) -> (&'static str, &'static str, &'static str, &'static str) {
                match self { $(Self::$kind => ($name, $module, $label, $tools)),+ }
            }
        }

        pub fn module() -> madops_base::Module {
            madops_base::Module::new("copying").provide(|_| {
                register_setup_kinds(vec![$(Arc::new(Kind::$kind)),+]);
            })
        }
    }
}

kinds! {
    CustomField => ("custom-field", "contacts", "custom field", "custom-fields"),
    Tag => ("tag", "contacts", "tag", "tags"),
    Setting => ("setting", "settings", "setting", "contacts.settings"),
    Pipeline => ("pipeline", "opportunities", "pipeline", "pipelines"),
    Workflow => ("workflow", "workflows", "workflow", "workflows"),
    Calendar => ("calendar", "calendars", "Calendar", "calendars"),
    Role => ("role", "roles", "Role", "roles"),
    CustomValue => ("custom-value", "settings", "custom value", "custom-values"),
    AiSkill => ("ai-skill", "ai", "AI skill", "ai.skills"),
    LiveAgent => ("live-ai-agent", "ai", "AI agent", "live-ai-agents"),
    ProjectTemplate => ("project-template", "tasks", "Project template", "projects.templates"),
    Dashboard => ("dashboard", "reporting", "dashboard", "dashboards"),
    CampaignTemplate => ("campaign-template", "marketing", "Campaign template", "campaign-templates"),
    Site => ("site", "sites", "site", "sites.projects"),
    Form => ("form", "sites", "form", "sites.forms"),
    Course => ("course", "memberships", "course", "memberships.courses"),
    EmailTemplate => ("email-template", "email", "email template", "email-templates"),
    Snippet => ("snippet", "conversations", "snippet", "conversations.snippets"),
    DocumentTemplate => ("document-template", "payments", "document template", "payments.documents.templates"),
    InvoiceTemplate => ("invoice-template", "payments", "invoice or estimate template", "payments.invoice-templates"),
    AdTemplate => ("ad-template", "marketing", "ad template", "ad-templates"),
    KnowledgeBase => ("knowledge-base", "ai", "knowledge base", "knowledge-bases"),
    HelpArticle => ("help-article", "help-centre", "help article", "help-articles"),
    ReviewWidget => ("review-widget", "reputation", "review widget", "review-widgets"),
    CalendarGroup => ("calendar-group", "calendars", "Calendar group", "calendars.groups"),
    TriggerLink => ("trigger-link", "sites", "trigger link", "links"),
    CustomObject => ("custom-object", "custom-objects", "custom object", "custom-objects"),
    Product => ("product", "payments", "product", "payments.products"),
    Offer => ("membership-offer", "memberships", "Offer", "memberships.offers"),
    ChatWidget => ("chat-widget", "sites", "chat widget", "sites.chat-widgets"),
    ReviewSettings => ("review-settings", "reputation", "review settings", "reputation.settings"),
}

fn review_id(sub: &str) -> String {
    stable_id(&["review-settings", sub])
}

#[async_trait]
impl SetupKind for Kind {
    fn kind(&self) -> &str {
        self.metadata().0
    }
    fn module(&self) -> &str {
        self.metadata().1
    }
    fn label(&self) -> &str {
        self.metadata().2
    }

    fn check(&self, definition: &Value) -> Option<String> {
        check::check(*self, definition)
    }

    fn own_right(&self) -> bool {
        matches!(
            self,
            CustomField
                | Tag
                | Setting
                | Pipeline
                | Calendar
                | Role
                | CustomValue
                | LiveAgent
                | Snippet
                | DocumentTemplate
                | InvoiceTemplate
                | CalendarGroup
                | CustomObject
                | ReviewSettings
        )
    }

    fn tells_copies_at_all(&self) -> bool {
        matches!(self, Workflow | LiveAgent | Site | Course | DocumentTemplate | AdTemplate | KnowledgeBase | Offer)
    }

    fn tells_copies(&self, d: &JsonObject) -> bool {
        match self {
            Workflow => holds(&d.field("draft")["steps"]) || holds(&d.field("draft")["triggers"]),
            LiveAgent => holds(&d.field("instructions")["prompt"]) || holds(d.field("knowledgeBases")),
            Site => holds(&d.field("site")["files"]),
            Course => holds(d.field("modules")),
            DocumentTemplate => holds(&d.field("body")["body"]),
            AdTemplate => holds(&d.field("tree")["adSets"]),
            KnowledgeBase => holds(d.field("sources")) || holds(d.field("tables")),
            Offer => holds(d.field("items")),
            _ => false,
        }
    }

    fn bindings_of(&self, d: &JsonObject) -> Vec<BindingNeed> {
        let mut out = match self {
            Workflow => workflow::bindings(shape::fields(d.field("draft"))),
            Calendar if !d.items("bookedUserIds").is_empty() || d.field("hostUserBinding") == true || !d.field("assignment").items("userIds").is_empty() => {
                vec![binding(BindingKind::User, "user-to-book")]
            }
            Product => vec![binding(BindingKind::PaymentAccount, "payment-account")],
            Offer if catalogue::paid(d) => vec![binding(BindingKind::PaymentAccount, "payment-account")],
            ChatWidget => sites::handoffs(d),
            _ => vec![],
        };
        out.extend(shape::fields(d.field(CUSTOM_VALUE_NAMES)).values().filter_map(Value::as_str).map(|name| binding(BindingKind::CustomValue, name)));
        out
    }

    fn part_overrides(&self) -> bool {
        *self == LiveAgent
    }
    fn card_only(&self) -> bool {
        *self == Site
    }

    fn card_type_of(&self, d: &JsonObject) -> Option<String> {
        if *self != Site {
            return None;
        }
        d.field("site")["type"].as_str().map(str::to_owned)
    }

    fn needs_person(&self, d: &JsonObject) -> Option<AsksPerson> {
        (*self == ReviewSettings && d.field("aiMode") == "auto")
            .then(|| AsksPerson { kind: SensitiveKind::BulkSend, reason: "turns Reviews AI's auto responses to reviews on".into() })
    }

    fn touched(&self, sub: &str, change: &TouchedChange) -> Vec<String> {
        match self {
            Setting => settings::touched(sub, change),
            ReviewSettings if change.record_kind == "reputation-settings" => vec![review_id(sub)],
            _ => vec![],
        }
    }

    fn lands_on(&self, sub: &str, d: &JsonObject) -> Option<String> {
        match self {
            Setting => settings::lands_on(sub, d),
            ReviewSettings => Some(review_id(sub)),
            _ => None,
        }
    }

    fn differences(&self, current: &JsonObject, wanted: &JsonObject) -> Vec<Change> {
        match self {
            Pipeline => stages::differences(current, wanted),
            Workflow if same_value(&Value::Object(current.clone()), &Value::Object(wanted.clone())) => vec![],
            Workflow => vec![Change { path: "draft".into(), description: "The workflow's own steps and triggers are replaced by the shared ones.".into() }],
            Site => sites::differences(current, wanted),
            Calendar => {
                let (mut current, mut wanted) = (current.clone(), wanted.clone());
                for d in [&mut current, &mut wanted] {
                    calendar::carried(d);
                    d.shift_remove("hostUserBinding");
                }
                shape::differences(&current, &wanted)
            }
            _ => shape::differences(current, wanted),
        }
    }

    fn untold(&self, current: &JsonObject, wanted: &JsonObject) -> JsonObject {
        match self {
            Workflow => current.clone(),
            Calendar => calendar::untold(current, wanted),
            _ => JsonObject::new(),
        }
    }

    async fn list(&self, c: &SetupCaller) -> Result<Vec<Listed>, SetupError> {
        list::list(*self, c).await
    }

    async fn export(&self, c: &SetupCaller, id: &str) -> Result<Exported, SetupError> {
        export::export(*self, c, id).await
    }

    async fn create(&self, c: &SetupCaller, name: &str, d: &JsonObject, at: &Placement) -> Result<Made, SetupError> {
        place::place(*self, c, None, name, d, at).await
    }

    async fn replace(&self, c: &SetupCaller, id: &str, name: &str, d: &JsonObject, at: &Placement) -> Result<Made, SetupError> {
        place::place(*self, c, Some(id), name, d, at).await
    }

    async fn taken(&self, from: &SetupCaller, exported: Exported) -> Result<Exported, SetupError> {
        fit::taken(*self, from, exported).await
    }

    fn carried(&self, d: &mut JsonObject) {
        match self {
            Calendar => calendar::carried(d),
            LiveAgent => agent::carried(d),
            _ => {}
        }
    }

    fn sends_to(&self, d: &JsonObject) -> Vec<String> {
        match self {
            Workflow => workflow::sends_to(d.field("draft")),
            _ => vec![],
        }
    }

    async fn portable(&self, from: &SetupCaller, d: JsonObject) -> Result<JsonObject, SetupError> {
        fit::portable(*self, from, d).await
    }

    async fn fitted(&self, c: &SetupCaller, d: &JsonObject) -> Result<(JsonObject, Vec<String>), SetupError> {
        let fitted = fit::fitted(*self, c, d, &Placement::default()).await?;
        Ok((fitted.d, fitted.needs))
    }

    async fn in_place(&self, c: &SetupCaller, id: &str, wanted: &JsonObject) -> Result<InPlace, SetupError> {
        if *self == Setting { settings::in_place(c, id, wanted).await } else { Ok(InPlace::Chosen) }
    }

    async fn is_on(&self, c: &SetupCaller, id: &str) -> Result<Option<bool>, SetupError> {
        if !matches!(self, Workflow | Site | Form | LiveAgent) {
            return Ok(None);
        }
        let got = c.call_value(&self.tool("get"), json!({"id": id}), None).await?;
        Ok(Some(if *self == LiveAgent { !got["liveVersion"].is_null() } else { got["status"] == "published" }))
    }

    async fn switched_off(&self, c: &SetupCaller, id: &str, was_on: bool) -> Result<bool, SetupError> {
        if !matches!(self, Workflow | LiveAgent | Calendar) {
            return Ok(false);
        }
        let got = c.call_value(&self.tool("get"), json!({"id": id}), None).await?;
        Ok(match self {
            Calendar => was_on && got["active"] == false,
            Workflow if was_on && got["status"] == "draft" => true,
            _ => got["status"] == "unpublished",
        })
    }

    async fn switch_on(&self, c: &SetupCaller, id: &str) -> Result<(), SetupError> {
        let (action, input) = match self {
            Form => ("update", json!({"id": id, "publish": true})),
            Workflow => ("publish", json!({"id": id, "fromElsewhere": true})),
            _ => ("publish", json!({"id": id})),
        };
        c.call_value(&self.tool(action), input, Some(&format!("publish:{id}"))).await.map(drop)
    }

    async fn lacks(&self, c: &SetupCaller, name: &str, d: &JsonObject) -> Result<Vec<String>, SetupError> {
        catalogue::lacks(*self, c, name, d).await
    }
}

impl Kind {
    fn tool(self, action: &str) -> String {
        format!("{}.{action}", self.metadata().3)
    }
}
