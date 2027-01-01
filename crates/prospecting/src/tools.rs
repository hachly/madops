// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::kit::{NamedBy, names_id};
use madops_base::record::{EXAMPLE_ID, ID, record_tool};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Calls, Permission, PublicToken, RoleAction, Tool, ToolNeed, UndoRule, VisitorEntry, handler};
use madops_base::z::{self, Schema};
use serde_json::json;

use crate::{audits, crm, import, prospects, provider};

fn text(max: usize) -> Schema {
    z::string().trim().min(1).max(max)
}

fn prospect() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("name", z::string()),
        ("category", z::string().nullable()),
        ("address", z::string().nullable()),
        ("city", z::string().nullable()),
        ("phone", z::string().nullable()),
        ("email", z::string().nullable()),
        ("website", z::string().nullable()),
        ("rating", z::number().nullable()),
        ("reviewCount", z::number().int().nullable()),
        (
            "source",
            z::object([
                ("kind", z::enumeration(&["manual", "provider"])),
                ("provider", z::string().nullable()),
                ("ref", z::string().nullable()),
            ]),
        ),
        ("ownerId", ID.clone().nullable()),
        ("tags", z::array(z::string())),
        ("version", z::number().int()),
        ("createdAt", z::string()),
    ])
}

fn hit() -> Schema {
    z::object([
        ("ref", z::string()),
        ("name", z::string()),
        ("category", z::string().nullable()),
        ("address", z::string().nullable()),
        ("city", z::string().nullable()),
        ("phone", z::string().nullable()),
        ("email", z::string().nullable()),
        ("website", z::string().nullable()),
        ("rating", z::number().nullable()),
        ("reviewCount", z::number().int()),
        ("prospectId", ID.clone().nullable()),
    ])
}

fn draft() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("prospectId", ID.clone()),
        ("channel", z::enumeration(&["email", "sms"])),
        ("subject", z::string().nullable()),
        ("body", z::string()),
        ("createdAt", z::string()),
    ])
}

pub fn all() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "prospects.search",
            title: "Search for prospects",
            description: "Searches the business data provider for businesses of a category in a city (bakeries in Lyon), with their public details, rating and reviews, and whether each is a prospect here already. One search is charged to the Wallet; a search the provider cannot answer costs nothing. Add a result with prospects.create { ref } within a day.",
            input: z::object([
                ("category", text(200)),
                ("city", text(200)),
                ("limit", z::number().int().min(1).max(50).optional()),
            ]),
            output: z::object([("provider", z::string()), ("results", z::array(hit()))]),
            spends: Some(provider::spends(provider::SEARCH, "One business data search")),
            tables: vec!["prospect_search_results"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("A search was made and charged; its results expire on their own."),
            permission: Permission {
                module: "marketing",
                action: RoleAction::Create,
            },
            examples: vec![json!({"category":"bakery","city":"Lyon"})],
            handler: handler(prospects::search),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "prospects.create",
            title: "Add a prospect",
            description: "Adds a prospect: a search result by its ref (with its public details and the provider as source), or a business by hand (name, with category, address, city, phone, email and website). A business already a prospect here (the same result, or the same name in the same city) is refused, naming it. Prospects are Records: owners, tags, notes, Tasks and workflows work on them through the Records tools.",
            input: z::object([
                ("ref", z::string().min(1).max(300).optional()),
                ("name", text(300).optional()),
                ("category", z::string().max(200).optional()),
                ("address", z::string().max(500).optional()),
                ("city", z::string().max(200).optional()),
                ("phone", z::string().max(40).optional()),
                ("email", z::string().trim().email().max(320).optional()),
                ("website", z::string().max(2048).optional()),
                ("ownerId", ID.clone().optional()),
            ]),
            output: prospect(),
            tables: vec!["records", "prospects", "record_state"],
            action_class: ActionClass::Reversible,
            permission: Permission {
                module: "marketing",
                action: RoleAction::Create,
            },
            examples: vec![json!({"name":"Northwind Bakery","city":"Lyon","website":"https://northwind.example"})],
            handler: handler(prospects::create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "prospects.import",
            title: "Import prospects from a CSV",
            description: "Use this to add businesses from a CSV supplied by the caller, up to 100 rows and 1 MiB. Map a column to name, and optionally category, address, city, phone, email or website. Each row goes through the same checks as adding a prospect by hand. Invalid and duplicate rows are reported by number. Existing records stay as they are.",
            input: z::object([
                ("fileName", text(255)),
                ("contentBase64", z::string().min(1).max(import::MAX_BYTES.div_ceil(3) * 4)),
                ("mapping", z::record(z::string(), z::enumeration(import::FIELDS).nullable())),
            ]),
            output: z::object([
                ("id", z::string()),
                ("status", z::literal("finished")),
                ("rows", z::number().int()),
                ("added", z::number().int()),
                ("updated", z::literal(0)),
                ("rejected", z::number().int()),
                ("rejectedFileId", z::null()),
                ("rejections", z::array(z::object([("row", z::number().int()), ("reason", z::string())]))),
            ]),
            tables: vec!["records", "prospects", "record_state"],
            action_class: ActionClass::Reversible,
            permission: Permission {
                module: "marketing",
                action: RoleAction::Create,
            },
            calls: Some(Calls::Only(vec!["prospects.create"])),
            examples: vec![
                json!({"fileName":"businesses.csv","contentBase64":"QnVzaW5lc3MsQ2l0eQpPcmNoYXJkIEJvb2tzLExlZWRz","mapping":{"Business":"name","City":"city"}}),
            ],
            handler: handler(import::import),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "prospects.get",
            title: "Read a prospect",
            description: "A prospect: its business details, source, owner and tags, the outreach drafted for it, and the Contact it was added to the CRM as (prospects.add-to-crm), when the caller may see it. One in the trash, or one the caller may not see, is not found.",
            input: z::object([("id", ID.clone())]),
            output: prospect().extend([
                ("drafts", z::array(draft())),
                (
                    "contactId",
                    ID.clone()
                        .nullable()
                        .describe("The Contact it was added to the CRM as, or null: not added, or a Contact the caller may not see."),
                ),
            ]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission {
                module: "marketing",
                action: RoleAction::View,
            },
            examples: vec![json!({"id":EXAMPLE_ID})],
            handler: handler(prospects::get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "prospects.list",
            title: "List prospects",
            description: "Prospects the caller may see, newest first: all of them, or those of a category or city.",
            input: z::object([
                ("category", z::string().max(200).optional()),
                ("city", z::string().max(200).optional()),
                ("cursor", z::string().max(100).optional()),
                ("limit", z::coerce_number().int().min(1).max(500).optional()),
            ]),
            output: z::object([("prospects", z::array(prospect())), ("cursor", z::string().nullable()), ("providerSearchAvailable", z::boolean())]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission {
                module: "marketing",
                action: RoleAction::View,
            },
            examples: vec![json!({}), json!({"city":"Lyon"})],
            handler: handler(prospects::list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "prospects.drafts.save",
            title: "Save an outreach draft for a prospect",
            description: "Saves outreach for a prospect (an email with its subject, or a text) as a draft on the prospect, as an assistant or a person wrote it. Nothing is sent: a person sends it. Undo removes the draft.",
            input: z::object([
                ("prospectId", ID.clone()),
                ("channel", z::enumeration(&["email", "sms"])),
                ("subject", z::string().trim().max(300).optional()),
                ("body", text(20_000)),
            ]),
            output: draft(),
            tables: vec!["prospect_drafts"],
            action_class: ActionClass::Reversible,
            permission: Permission {
                module: "marketing",
                action: RoleAction::Edit,
            },
            examples: vec![
                json!({"prospectId":EXAMPLE_ID,"channel":"email","subject":"Your website","body":"Hello, we noticed your bakery has no online ordering yet."}),
            ],
            handler: handler(prospects::save_draft),
            ..Tool::default()
        }),
        crm_tool(),
        record_tool(Tool {
            name: "prospects.audits.run",
            title: "Run a marketing audit for a prospect",
            description: "Runs a marketing audit of a prospect's business and website: website checks, reviews, listings, social and ad presence, and how AI assistants describe it, each area scored 0 to 100 with plain fixes, and an overall score. The audit is kept on the prospect and charged to the Wallet; nothing is charged when the business is not found or the data provider cannot answer.",
            input: z::object([("prospectId", ID.clone())]),
            output: audit(),
            spends: Some(provider::spends(audits::AUDIT, "One marketing audit")),
            tables: vec!["prospect_audits"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("An audit was made and charged; it stays on the prospect."),
            permission: Permission {
                module: "marketing",
                action: RoleAction::Create,
            },
            examples: vec![json!({"prospectId":EXAMPLE_ID})],
            handler: handler(audits::run),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "prospects.audits.get",
            title: "Read a prospect audit",
            description: "An audit of a prospect's business: each area's score, findings and fixes, the overall score, and its share link while it is shared.",
            input: z::object([("id", ID.clone())]),
            output: audit(),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission {
                module: "marketing",
                action: RoleAction::View,
            },
            examples: vec![json!({"id":EXAMPLE_ID})],
            handler: handler(audits::get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "prospects.audits.list",
            title: "List a prospect's audits",
            description: "The audits run for a prospect, newest first.",
            input: z::object([("prospectId", ID.clone())]),
            output: z::object([("audits", z::array(audit()))]),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission {
                module: "marketing",
                action: RoleAction::View,
            },
            examples: vec![json!({"prospectId":EXAMPLE_ID})],
            handler: handler(audits::list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "prospects.audits.share",
            title: "Share a prospect audit",
            description: "Shares an audit by a link anyone holding it may open without signing in, on the Brand's link domain or a custom domain connected to this Sub-account (domain). It shows the report and the Brand's name, nothing else. Shared already on that domain, the same link is answered; revoke it to end it.",
            input: z::object([("id", ID.clone()), ("domain", z::string().trim().to_lower_case().min(3).max(253).optional())]),
            output: z::object([("url", z::string())]),
            tables: vec!["prospect_audits"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Revoke the link to end it."),
            permission: Permission {
                module: "marketing",
                action: RoleAction::Edit,
            },
            includes: vec!["sites.domains.list"],
            examples: vec![json!({"id":EXAMPLE_ID})],
            handler: handler(audits::share),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "prospects.audits.revoke",
            title: "Revoke a prospect audit's link",
            description: "Ends an audit's share link at once: whoever opens it sees no report. Sharing again makes a new link.",
            input: z::object([("id", ID.clone())]),
            output: audit(),
            tables: vec!["prospect_audits"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Share the audit again for a new link."),
            permission: Permission {
                module: "marketing",
                action: RoleAction::Edit,
            },
            examples: vec![json!({"id":EXAMPLE_ID})],
            handler: handler(audits::revoke),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "prospects.audits.open",
            title: "Open a shared audit",
            description: "A visitor holding a shared audit's link reads the report and the Brand's name, nothing else. A revoked link is not found.",
            input: token(),
            output: shared_audit(),
            visitor: Some(VisitorEntry {
                token: Arc::new(|input| {
                    Some(PublicToken {
                        kind: audits::AUDIT.into(),
                        value: input["audit"].as_str()?.into(),
                    })
                }),
                turnstile: false,
                host: false,
                portal_host: false,
                form_on: None,
                may_call: vec![],
                own_object: false,
                proves: None,
                allowed_hosts: None,
            }),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission {
                module: "marketing",
                action: RoleAction::View,
            },
            principals: vec![PrincipalKind::Visitor],
            examples: vec![json!({"audit":"AbCdEfGhIjKlMnOpQrStUvWx"})],
            handler: handler(audits::shared),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: audits::PAGE,
            title: "Show a shared audit's page",
            description: "The platform's own job, run by the audit page service for each opening of a shared audit's link on the host the link names: the report and the Brand's name. A revoked link is not found.",
            input: token(),
            output: shared_audit(),
            tables: vec![],
            action_class: ActionClass::Read,
            permission: Permission {
                module: "marketing",
                action: RoleAction::View,
            },
            principals: vec![PrincipalKind::System],
            examples: vec![json!({"audit":"AbCdEfGhIjKlMnOpQrStUvWx"})],
            handler: handler(audits::shared),
            ..Tool::default()
        }),
    ]
}

fn crm_tool() -> Tool {
    let opportunity = z::object([
        (
            "pipelineId",
            names_id(NamedBy::Read("pipelines.get".into())).describe("The pipeline each prospect gets an open Opportunity in (ids from pipelines.list)."),
        ),
        (
            "stageId",
            z::uuid()
                .optional()
                .describe("A stage of that pipeline; the pipeline's first when none is given."),
        ),
    ]);
    let outcome = z::object([
        ("prospectId", z::uuid()),
        ("outcome", z::enumeration(&["created","matched","already","skipped"]).describe(
            "created: a new Contact was made; matched: an existing Contact holding its email or phone; already: it was linked to a Contact before; skipped: see reason."
        )),
        ("contactId", z::uuid().nullable()),
        ("opportunityId", z::uuid().nullable()),
        ("reason", z::string().nullable()),
    ]);
    record_tool(Tool {
        name: "prospects.add-to-crm",
        title: "Add prospects to the CRM",
        description: "Adds one or more prospects to the CRM: each makes or matches its Contact by the business's email or phone, as contacts.upsert does (a new Contact takes the business's name as its company, its city and \"Prospecting\" as its source; one matched takes the company and city only where it has none, and keeps its own source), is linked to that Contact, and, with opportunity, gets an open Opportunity in that pipeline named after the business (its first stage unless stageId is given; a Contact's open one there is kept and moved to that stage). A prospect linked to a Contact already is left as it is (already), and one with neither email nor phone is skipped, saying so. The caller needs their own rights to add Contacts and, with opportunity, Opportunities (refused as forbidden before anything is read or written). Each prospect added starts the workflow trigger \"Added from prospecting\" on its Contact.",
        input: z::object([
            (
                "prospectIds",
                z::array(names_id(NamedBy::Record))
                    .min(1)
                    .max(100)
                    .describe("Prospects to add (ids from prospects.list)."),
            ),
            ("opportunity", opportunity.optional()),
        ]),
        output: z::object([("results", z::array(outcome))]),
        needs: vec![ToolNeed {
            module: Some("opportunities"),
            action: RoleAction::Create,
            for_: "adding prospects with an Opportunity",
            when: Some(Arc::new(|input| input.get("opportunity").is_some())),
        }],
        tables: vec!["link_labels"],
        action_class: ActionClass::Reversible,
        permission: Permission {
            module: "marketing",
            action: RoleAction::Edit,
        },
        includes: vec!["contacts.upsert.holders", "companies.contacts.holders", "opportunities.upsert.holders"],
        calls: Some(Calls::Only(vec!["contacts.upsert", "records.links.add", "opportunities.upsert"])),
        examples: vec![
            json!({"prospectIds":[EXAMPLE_ID]}),
            json!({"prospectIds":[EXAMPLE_ID],"opportunity":{"pipelineId":"0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1c"}}),
        ],
        handler: handler(crm::add_to_crm),
        ..Tool::default()
    })
}

fn section() -> Schema {
    z::object([
        ("area", z::enumeration(audits::AREAS)),
        ("score", z::number().int()),
        ("findings", z::array(z::string())),
        ("fixes", z::array(z::string())),
    ])
}

fn audit() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("prospectId", ID.clone()),
        ("businessName", z::string()),
        ("website", z::string().nullable()),
        ("score", z::number().int()),
        ("sections", z::array(section())),
        ("shareUrl", z::string().nullable()),
        ("createdAt", z::string()),
    ])
}

fn token() -> Schema {
    z::object([("audit", z::string().min(22).max(64))])
}

fn shared_audit() -> Schema {
    z::object([
        ("businessName", z::string()),
        ("website", z::string().nullable()),
        ("score", z::number().int()),
        ("sections", z::array(section())),
        ("brandName", z::string().nullable()),
        ("createdAt", z::string()),
    ])
}
