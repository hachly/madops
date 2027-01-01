// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use madops_base::record::{EXAMPLE_ID, ID, record_tool};
use madops_base::tool::{ActionClass, Permission, RoleAction, Tool, ToolNeed, handler, WhenPaused};
use madops_base::z::{self, Schema, bounded_offset_instant as instant};
use serde_json::{Value, json};

use crate::{cards, links, passes, stats};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{UndoBy, UndoRule};

fn destination() -> Schema {
    z::union(vec![
        z::object([("url", z::string().max(4096))]),
        z::object([("projectId", ID.clone()), ("pageId", ID.clone().optional())]),
        z::object([("formId", ID.clone())]),
        z::object([("bookingPageId", ID.clone())]),
        z::object([("reviewPage", z::literal(true))]),
        z::object([
            ("appStore", z::enumeration(&["ios", "android"])),
            ("url", z::string().max(4096)),
        ]),
        z::object([("cardUserId", ID.clone())]),
    ])
}

fn kinds() -> Schema {
    z::enumeration(&["short", "qr", "trigger", "card"])
}

fn style_input() -> Schema {
    let colour = z::string().trim().max(32).optional();
    z::object([
        ("foreground", colour.clone()),
        ("background", colour),
        ("logo", z::boolean().optional()),
    ])
}

fn short_link() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("name", z::string()),
        ("kind", kinds()),
        ("destination", destination()),
        ("target", z::string()),
        ("shortUrl", z::url()),
        ("qrUrl", z::url()),
        (
            "style",
            z::object([
                ("foreground", z::string()),
                ("background", z::string()),
                ("logo", z::boolean()),
            ]),
        ),
        ("expiresAt", instant().nullable()),
        ("fallbackUrl", z::string().nullable()),
        ("status", z::enumeration(&["active", "expired", "deleted"])),
        ("createdAt", instant()),
    ])
}

pub fn all() -> Vec<Tool> {
    let fields = z::enumeration(&[
        "name", "title", "phone", "email", "photo", "address", "website",
    ]);
    let card_text = |max: usize| z::string().trim().max(max).nullable().optional();
    let name = z::string().trim().min(1).max(200).optional();
    vec![
        record_tool(Tool {
            name: "links.create",
            title: "Create a short link or QR code",
            description: "Makes a short link and its QR code, one link pointing at a web address (http or https) or one of the Sub-account's own pages (a published site page, a form, the review page), on the Brand's link domain. The destination can change later without reprinting the code. kind 'trigger' makes a trigger link, which records who clicked when sent to a Contact and starts workflows (needs create in Marketing too). Give csvBase64 (columns name and url) to make many: bad rows are listed with the reason and the rest are made.",
            input: z::object([
                ("name", name.clone()),
                (
                    "kind",
                    z::enumeration(&["short", "qr", "trigger"]).optional(),
                ),
                ("destination", destination().optional()),
                ("style", style_input().optional()),
                ("expiresAt", instant().optional()),
                ("fallbackUrl", z::string().max(4096).optional()),
                ("csvBase64", z::string().max(8 * 1024 * 1024).optional()),
            ]),
            output: z::object([
                ("link", short_link().nullable()),
                ("links", z::array(short_link())),
                (
                    "rejected",
                    z::array(z::object([
                        ("row", z::number().int()),
                        ("reason", z::string()),
                    ])),
                ),
            ]),
            action_class: ActionClass::Reversible,
            permission: Permission {
                module: "sites",
                action: RoleAction::Create,
            },
            tables: vec!["links"],
            includes: vec!["sites.projects.get", "sites.forms.get", "review-pages.get"],
            examples: vec![
                json!({"kind":"qr","name":"Menu code","destination":{"url":"https://acme.example/menu"},"style":{"foreground":"#1a2b3c"}}),
                json!({"kind":"qr","csvBase64":"bmFtZSx1cmwKTWVudSxodHRwczovL2FjbWUuZXhhbXBsZS9tZW51Cg=="}),
            ],
            handler: handler(links::create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "links.update",
            title: "Change a short link or QR code",
            description: "Changes a link's name, destination, code style, expiry or fallback page; its printed code and short link keep working and now lead to the new destination. delete: true deletes it: its addresses then open the fallback page, and wallet passes of it show as void. Undo puts it back.",
            input: z::object([
                ("id", ID.clone()),
                ("name", name),
                ("destination", destination().optional()),
                ("style", style_input().optional()),
                ("expiresAt", instant().nullable().optional()),
                ("fallbackUrl", z::string().max(4096).nullable().optional()),
                ("delete", z::boolean().optional()),
            ]),
            output: short_link(),
            action_class: ActionClass::Reversible,
            permission: Permission {
                module: "sites",
                action: RoleAction::Edit,
            },
            tables: vec!["links"],
            includes: vec!["sites.projects.get", "sites.forms.get", "review-pages.get"],
            needs: vec![ToolNeed {
                action: RoleAction::Delete,
                module: None,
                for_: "deleting a link",
                when: Some(Arc::new(|input| input["delete"] == true)),
            }],
            examples: vec![
                json!({"id":EXAMPLE_ID,"destination":{"url":"https://acme.example/spring-menu"}}),
                json!({"id":EXAMPLE_ID,"delete":true}),
            ],
            handler: handler(links::update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "links.get",
            title: "Read a short link or QR code",
            description: "A link: where it leads, its short link and the address its QR code holds, its style, expiry, fallback page and status.",
            input: z::object([("id", ID.clone())]),
            output: short_link(),
            action_class: ActionClass::Read,
            permission: Permission {
                module: "sites",
                action: RoleAction::View,
            },
            examples: vec![json!({"id":EXAMPLE_ID})],
            handler: handler(links::get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "links.list",
            title: "List short links and QR codes",
            description: "The Sub-account's links, newest first, optionally of one kind (short, qr, trigger, card); query finds words in the name or the destination. Deleted links are left out. Use limit 0 to check availability without returning links.",
            input: z::object([
                ("kind", kinds().optional()),
                ("query", z::string().trim().max(4096).optional()),
                ("cursor", z::string().max(100).optional()),
                ("limit", z::coerce_number().int().min(0).max(200).optional()),
                (
                    "offset",
                    z::coerce_number().int().min(0).max(100_000).optional(),
                ),
            ]),
            output: z::object([
                ("links", z::array(short_link())),
                ("hasMore", z::boolean()),
                ("cursor", z::string().nullable()),
                ("walletPassesAvailable", z::boolean()),
            ]),
            action_class: ActionClass::Read,
            permission: Permission {
                module: "sites",
                action: RoleAction::View,
            },
            examples: vec![json!({"kind":"qr","limit":50})],
            handler: handler(links::list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "links.resolve",
            title: "Resolve a generated link",
            description: "Answers where one of our short links or QR codes leads now: its destination, or its fallback page once it expired or was deleted. A link made before the Brand's link domain changed still resolves on its old host.",
            input: z::object([("url", z::string().max(4096))]),
            output: z::object([
                ("target", z::string()),
                ("kind", z::string()),
                ("subAccountId", ID.clone().nullable()),
            ]),
            action_class: ActionClass::Read,
            permission: Permission {
                module: "sites",
                action: RoleAction::View,
            },
            examples: vec![json!({"url":"https://go.harbor.example/go/Ab3dE9xK"})],
            handler: handler(links::resolve),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "links.personalize",
            title: "Make a message's links the Contact's own",
            description: "Gives each trigger link in a message's text (its short link, https://<link host>/go/<code>) the Contact's own address, so a click records who clicked and starts the link's workflows, and marks a payment link as sent to them, so the order they place with it is theirs. A Contact the caller does not see is not found. A send of SMS or email does this as part of itself; other links and text are left as they are.",
            input: z::object([
                ("text", z::string().max(200_000)),
                ("contactId", ID.clone()),
            ]),
            output: z::object([("text", z::string()), ("linkIds", z::array(ID.clone()))]),
            action_class: ActionClass::Read,
            permission: Permission {
                module: "sites",
                action: RoleAction::View,
            },
            examples: vec![
                json!({"text":"See the menu: https://go.harbor.example/go/Ab3dE9xK","contactId":EXAMPLE_ID}),
            ],
            handler: handler(links::personalize),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "links.qr.render",
            title: "Download a link's QR code",
            description: "The link's QR code as a PNG, SVG or PDF file, in the link's colours. It holds the link's own address (encodes), so it keeps working when the destination changes.",
            input: z::object([
                ("id", ID.clone()),
                ("format", z::enumeration(&["png", "svg", "pdf"])),
            ]),
            output: z::object([
                ("contentType", z::string()),
                ("contentBase64", z::string()),
                ("encodes", z::string()),
            ]),
            action_class: ActionClass::Read,
            permission: Permission {
                module: "sites",
                action: RoleAction::View,
            },
            examples: vec![json!({"id":EXAMPLE_ID,"format":"svg"})],
            handler: handler(crate::qr::render),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "links.stats",
            title: "A link's scans and clicks",
            description: "How often a link was opened in a period: scans of its QR code and clicks on its short link, apart, and fetches by link previews and security scanners, counted apart again. by breaks them down by day (in the Sub-account's time zone), device, country and city.",
            input: z::object([
                ("id", ID.clone()),
                ("from", instant()),
                ("to", instant()),
                (
                    "by",
                    z::preprocess(
                        |v, _| match v {
                            Some(Value::String(source)) => Some(json!(
                                source
                                    .split(',')
                                    .filter(|s| !s.is_empty())
                                    .collect::<Vec<_>>()
                            )),
                            other => other,
                        },
                        z::array(z::enumeration(&["day", "device", "country", "city"])),
                    )
                    .optional(),
                ),
            ]),
            output: z::object([
                ("scans", z::number().int()),
                ("clicks", z::number().int()),
                ("scanners", z::number().int()),
                (
                    "rows",
                    z::array(z::object([
                        ("key", z::record(z::string(), z::string().nullable())),
                        ("scans", z::number().int()),
                        ("clicks", z::number().int()),
                    ])),
                ),
            ]),
            action_class: ActionClass::Read,
            permission: Permission {
                module: "sites",
                action: RoleAction::View,
            },
            includes: vec!["settings.get"],
            examples: vec![
                json!({"id":EXAMPLE_ID,"from":"2027-01-01T00:00:00.000Z","to":"2027-01-08T00:00:00.000Z","by":["day","city"]}),
            ],
            handler: handler(stats::stats),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "links.hits.record",
            title: "Record an opening of a link",
            description: "The platform's own job, run by the link service for each opening of a link's address: records it (a scan or a click, or a link preview's or security scanner's fetch, counted apart) and answers where it leads now, its fallback page once expired or deleted. Every opening is counted. A trigger link's personal address names its Contact for five openings an hour from one address; past them the opening is counted and leads where the link does, but names no Contact and starts nothing.",
            input: z::object([
                ("linkId", ID.clone()),
                ("via", z::enumeration(&["click", "scan"])),
                ("scanner", z::boolean()),
                ("device", device()),
                ("country", z::string().max(8).nullable()),
                ("region", z::string().max(200).nullable()),
                ("city", z::string().max(200).nullable()),
                ("contactId", ID.clone().nullable().optional()),
            ]),
            output: z::object([
                ("target", z::string().nullable()),
                (
                    "status",
                    z::enumeration(&["active", "expired", "deleted", "ended"]),
                ),
                ("kind", z::string()),
            ]),
            action_class: ActionClass::Irreversible,
            permission: Permission {
                module: "sites",
                action: RoleAction::View,
            },
            tables: vec!["link_hits", "outbox_events"],
            undo: UndoRule::none("An opening happened; it is counted as it was."),
            principals: vec![PrincipalKind::System],
            platform_calls: vec!["users.get"],
            attempt_limits: vec![madops_base::tool::AttemptLimit {
                name: stats::OPENINGS,
                per: "place",
                rule: json!({"slowAfter":null,"pauseAfter":5,"pauseMs":3_600_000,"quietMs":3_600_000}),
                past: "skip",
                on_pass: "none",
                message: "Openings past this limit name no Contact and start nothing; they are still counted, and the link still leads where it does.",
            }],
            examples: vec![
                json!({"linkId":EXAMPLE_ID,"via":"scan","scanner":false,"device":"mobile","country":"FR","region":null,"city":"Paris"}),
            ],
            handler: handler(stats::record),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "links.cards.update",
            title: "Turn on or change a digital business card",
            description: "A User's digital business card (their own unless userId, which only Admins may name) or the business's (business: true, Admins only): a page and QR code showing only the details chosen in show (name, title, phone, email, photo, address, website) and a contact file (vcf) to save. Name and email come from the User's profile; phone too unless given. A card needs at least one way to reach its owner. on: false turns it off.",
            input: z::object([
                ("userId", ID.clone().optional()),
                ("business", z::boolean().optional()),
                ("on", z::boolean().optional()),
                ("show", z::array(fields).max(7).optional()),
                ("phone", card_text(40)),
                ("title", card_text(200)),
                ("email", card_text(320)),
                ("website", card_text(2048)),
                ("address", card_text(500)),
            ]),
            output: card(),
            action_class: ActionClass::Reversible,
            undo_by: UndoBy::Doer,
            permission: Permission {
                module: "sites",
                action: RoleAction::Create,
            },
            tables: vec!["links", "link_cards"],
            includes: vec!["users.get", "clients.get"],
            examples: vec![
                json!({"on":true,"show":["name","title","phone","email"]}),
                json!({"business":true,"on":true,"show":["name","phone","website"],"phone":"+12025550111","website":"https://acme.example"}),
            ],
            handler: handler(cards::update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "links.cards.get",
            title: "Read a digital business card",
            description: "A User's digital business card (your own unless userId) or the business's (business: true): what it shows, its page, QR code and contact file, and how often it was scanned and saved.",
            input: z::object([
                ("userId", ID.clone().optional()),
                ("business", z::boolean().optional()),
            ]),
            output: card(),
            action_class: ActionClass::Read,
            permission: Permission {
                module: "sites",
                action: RoleAction::View,
            },
            includes: vec!["users.get"],
            examples: vec![json!({}), json!({"business":true})],
            handler: handler(cards::get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "links.cards.open",
            title: "Open a card's page or contact file",
            description: "The platform's own job, run by the link service when someone opens a card's page or its contact file: answers what the card shows (or that it is no longer available) and counts the opening, a contact file as a save.",
            input: z::object([
                ("linkId", ID.clone()),
                ("as", z::enumeration(&["page", "vcf"])),
                ("scanner", z::boolean()),
                ("device", device()),
            ]),
            output: z::object([
                ("live", z::boolean()),
                ("shown", z::record(z::string(), z::string())),
                ("vcard", z::string().nullable()),
            ]),
            action_class: ActionClass::Irreversible,
            permission: Permission {
                module: "sites",
                action: RoleAction::View,
            },
            tables: vec!["link_hits"],
            undo: UndoRule::none("An opening happened; it is counted as it was."),
            principals: vec![PrincipalKind::System],
            platform_calls: vec!["users.get"],
            examples: vec![
                json!({"linkId":EXAMPLE_ID,"as":"page","scanner":false,"device":"mobile"}),
            ],
            handler: handler(cards::open),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "links.wallet-pass.create",
            title: "Offer a code or card as a wallet pass",
            description: "Offers a link (a QR code, business card or ticket) as a pass for Apple Wallet (ios) or Google Wallet (android): it shows the business's name, logo and code, and its code holds the link's own address, so it keeps working when the destination changes. Deleting the link voids the pass. Answers the address a phone adds the pass from.",
            input: z::object([("linkId", ID.clone()), ("platform", platform())]),
            output: wallet_pass(),
            action_class: ActionClass::Irreversible,
            permission: Permission {
                module: "sites",
                action: RoleAction::Create,
            },
            tables: vec!["link_wallet_passes"],
            undo: UndoRule::none(
                "A pass on a phone cannot be taken back; deleting the link voids it.",
            ),
            includes: vec!["clients.public-profile.get", "media.files.public-link"],
            examples: vec![json!({"linkId":EXAMPLE_ID,"platform":"ios"})],
            handler: handler(passes::create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "links.wallet-passes.get",
            title: "Read a wallet pass",
            description: "A wallet pass: its link, phone platform, the address a phone adds it from, what it shows and whether it is void.",
            input: z::object([("id", ID.clone())]),
            output: wallet_pass(),
            action_class: ActionClass::Read,
            permission: Permission {
                module: "sites",
                action: RoleAction::View,
            },
            examples: vec![json!({"id":EXAMPLE_ID})],
            handler: handler(passes::get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "links.wallet-passes.sync",
            title: "Bring a link's wallet passes up to date",
            description: "The platform's own job: once a link is deleted or brought back, pushes the change to every wallet pass of it, so a deleted link's pass shows as void.",
            input: madops_base::event_jobs::event_job_input(),
            output: z::object([("updated", z::number().int())]),
            action_class: ActionClass::Irreversible,
            permission: Permission {
                module: "sites",
                action: RoleAction::View,
            },
            tables: vec!["link_wallet_passes"],
            undo: UndoRule::none(
                "A pass pushed to phones cannot be taken back; a later change pushes again.",
            ),
            principals: vec![PrincipalKind::System],
            on_events: vec!["links.link.changed"],
            when_paused: Some(WhenPaused::Hold),
            examples: vec![
                json!({"eventId":EXAMPLE_ID,"type":"links.link.changed","recordKind":"short-link","recordId":EXAMPLE_ID}),
            ],
            handler: handler(passes::sync),
            ..Tool::default()
        }),
    ]
}

fn device() -> Schema {
    z::enumeration(&["mobile", "tablet", "desktop", "other"])
}
fn card() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("userId", ID.clone().nullable()),
        ("status", z::enumeration(&["on", "off", "ended"])),
        (
            "show",
            z::array(z::enumeration(&[
                "name", "title", "phone", "email", "photo", "address", "website",
            ])),
        ),
        ("url", z::url()),
        ("qrUrl", z::url()),
        ("vcfUrl", z::url()),
        ("scans", z::number().int()),
        ("saves", z::number().int()),
    ])
}

fn platform() -> Schema {
    z::enumeration(&["ios", "android"])
}
fn wallet_pass() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("linkId", ID.clone()),
        ("platform", platform()),
        ("url", z::string()),
        ("organization", z::string()),
        ("logoUrl", z::string().nullable()),
        ("barcode", z::string()),
        ("voided", z::boolean()),
    ])
}
