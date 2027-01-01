// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use crate::imports;
use crate::{record_tools, records};
use madops_base::record::{CUSTOM_FIELD, DATE_ORDER, EXAMPLE_ID, FIELD_TYPE, ID, RECORD_KIND, WORKFLOW_USAGE, configuration, record_tool};
use madops_base::record::{FILTER, LIST_COUNT, SORT, TAG, json_param, list_param};
use madops_base::record::{IMPORT_OUTCOME, IMPORT_STATUS, import_counts};
use madops_base::shared::templates::{template_cards_page, template_list_input};
use madops_base::tool::{ActionClass, Permission, RoleAction, TakesAway, Tool, handler};
use madops_base::z::{self, Schema};
use serde_json::json;
use std::sync::Arc;

use crate::definitions::{self, BUILT_IN_KINDS};
use crate::templates;

fn name() -> Schema {
    z::string().trim().min(1).max(100)
}

fn field_spec() -> Schema {
    z::object([
        ("name", name()),
        ("type", FIELD_TYPE.clone()),
        ("unique", z::boolean().default(false)),
        ("required", z::boolean().default(false)),
        ("options", z::array(z::string()).optional()),
        ("folder", name().optional()),
    ])
}

fn object() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("kind", RECORD_KIND.clone()),
        ("key", z::string()),
        ("singular", z::string()),
        ("plural", z::string()),
        ("icon", z::string().nullable()),
        ("nameFieldKey", z::string()),
        ("rightsModule", z::string().regex("^[a-z][a-z0-9-]{0,62}$", None)),
        ("fields", z::array(CUSTOM_FIELD.clone().extend([("unique", z::boolean())]))),
        ("folders", z::array(z::object([("id", ID.clone()), ("name", z::string())]))),
        ("linkLabelIds", z::array(ID.clone())),
        ("deletedAt", z::bounded_instant().nullable()),
    ])
}

fn contents() -> [(&'static str, Schema); 3] {
    [
        (
            "fields",
            z::array(z::object([
                ("name", z::string()),
                ("type", FIELD_TYPE.clone()),
                ("folder", z::string().nullable()),
            ])),
        ),
        ("folders", z::array(z::string())),
        ("links", z::array(z::object([("toKind", RECORD_KIND.clone()), ("name", z::string())]))),
    ]
}

fn preview() -> Schema {
    z::object([("singular", z::string()), ("plural", z::string()), ("key", z::string())])
        .extend(contents())
        .extend([("clashes", z::array(z::string()))])
}

fn templates_out() -> Schema {
    let template = z::object([
        ("id", z::string()),
        ("name", z::string()),
        ("category", z::string()),
        ("singular", z::string()),
        ("plural", z::string()),
    ])
    .extend(contents());
    let page = template_cards_page();
    z::object([("templates", z::array(template))]).extend(page.shape().unwrap_or_default().iter().map(|(k, v)| (k.as_str(), v.clone())))
}

fn create_input() -> Schema {
    z::object([
        ("templateId", z::string().optional()),
        ("singular", name().optional()),
        ("plural", name().optional()),
        ("key", z::string().optional()),
        ("icon", z::string().max(100).optional()),
        ("nameField", z::object([("name", name()), ("unique", z::boolean().default(false))]).optional()),
        ("fields", z::array(field_spec()).max(200).optional()),
        (
            "links",
            z::array(z::object([("toKind", RECORD_KIND.clone()), ("name", name()), ("otherName", name().optional())]))
                .max(20)
                .optional(),
        ),
        ("preview", z::boolean().default(false)),
    ])
}

fn update_input() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("singular", name().optional()),
        ("plural", name().optional()),
        ("icon", z::string().max(100).nullable().optional()),
        ("key", z::string().optional()),
        ("addFields", z::array(field_spec()).max(200).optional()),
        ("unique", z::record(z::string(), z::boolean()).optional()),
    ])
}

fn delete_output() -> Schema {
    z::object([
        ("object", object()),
        ("records", z::int()),
        (
            "usedBy",
            z::array(z::object([("kind", z::string()), ("id", ID.clone()), ("name", z::string())])),
        ),
        ("deleted", z::boolean()),
    ])
}

pub fn definitions() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "custom-objects.create",
            title: "Define a custom object",
            description: "Defines a custom object in the Sub-account: singular and plural names, an icon, the text field that names its Records, fields in folders (unique ones refuse a value another Record holds), and links to other kinds. templateId starts from a template; names and fields given replace the template's. preview: true answers what would be made, and any clashing names, and writes nothing. Its key is fixed once set.",
            input: create_input(),
            output: z::object([("object", object().nullable()), ("preview", preview())]),
            tables: vec![
                "custom_objects",
                "custom_object_fields",
                "custom_fields",
                "field_definitions",
                "field_folders",
                "link_labels",
            ],
            copy: configuration(),
            action_class: ActionClass::Reversible,
            permission: Permission {
                module: "custom-objects",
                action: RoleAction::ManageSettings,
            },
            examples: vec![
                json!({"singular":"Property","plural":"Properties","nameField":{"name":"Address"},"fields":[{"name":"Price","type":"money"}]}),
                json!({"templateId":"automotive-vehicles","preview":true}),
            ],
            handler: handler(definitions::create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "custom-objects.update",
            title: "Change a custom object",
            description: "Renames a custom object (its key stays: it is fixed once set), changes its icon, adds fields, and marks fields unique or not by key. Marking a field unique is refused while Records already share a value.",
            input: update_input(),
            output: object(),
            tables: vec!["custom_objects", "custom_object_fields", "custom_fields", "field_definitions", "field_folders"],
            copy: configuration(),
            action_class: ActionClass::Reversible,
            permission: Permission {
                module: "custom-objects",
                action: RoleAction::ManageSettings,
            },
            examples: vec![json!({"id":EXAMPLE_ID,"singular":"Listing","plural":"Listings"})],
            handler: handler(definitions::update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "custom-objects.get",
            title: "Read a custom object",
            description: "A custom object's definition, by id or by key: its names, kind, naming field, rights module, fields with their folders, and link labels.",
            input: z::object([("id", ID.clone().optional()), ("key", z::string().optional())]),
            output: object(),
            action_class: ActionClass::Read,
            permission: Permission {
                module: "custom-objects",
                action: RoleAction::View,
            },
            examples: vec![json!({"id":EXAMPLE_ID}), json!({"key":"properties"})],
            handler: handler(definitions::get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "custom-objects.list",
            title: "List custom objects",
            description: "The Sub-account's custom objects, as its menu shows them, or those in the trash.",
            input: z::object([("trash", z::query_boolean().optional())]),
            output: z::object([("objects", z::array(object()))]),
            action_class: ActionClass::Read,
            permission: Permission {
                module: "custom-objects",
                action: RoleAction::View,
            },
            examples: vec![json!({}), json!({"trash":true})],
            handler: handler(definitions::list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "custom-objects.delete",
            title: "Delete a custom object",
            description: "Moves a custom object, its Records and their links to the trash, where they can be restored together for 90 days. preview: true answers how many Records would go and what uses the object, and writes nothing. Built-in kinds cannot be deleted. For agents, deleting an object with more than 20 Records needs a person's approval.",
            input: z::object([
                ("id", z::union(vec![ID.clone(), z::enumeration(&BUILT_IN_KINDS)])),
                ("preview", z::boolean().default(false)),
            ]),
            output: delete_output(),
            tables: vec!["custom_objects", "records"],
            copy: configuration(),
            includes: vec![WORKFLOW_USAGE],
            action_class: ActionClass::Reversible,
            takes_away: TakesAway::Yes,
            permission: Permission {
                module: "custom-objects",
                action: RoleAction::ManageSettings,
            },
            examples: vec![json!({"id":EXAMPLE_ID,"preview":true})],
            handler: handler(definitions::delete),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "custom-objects.restore",
            title: "Restore a custom object",
            description: "Brings a custom object back from the trash with the Records that went there with it, and their links.",
            input: z::object([("id", ID.clone())]),
            output: object(),
            tables: vec!["custom_objects", "records"],
            copy: configuration(),
            action_class: ActionClass::Reversible,
            permission: Permission {
                module: "custom-objects",
                action: RoleAction::ManageSettings,
            },
            examples: vec![json!({"id":EXAMPLE_ID})],
            handler: handler(definitions::restore),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "custom-objects.templates.list",
            title: "List custom object templates",
            description: "Ready-made custom objects, such as properties, vehicles and pets, with their fields, folders and links. custom-objects.create with templateId makes one. Also as template cards (cards: category is the business it suits, its fields the preview).",
            input: template_list_input(),
            output: templates_out(),
            action_class: ActionClass::Read,
            permission: Permission {
                module: "custom-objects",
                action: RoleAction::View,
            },
            examples: vec![json!({})],
            handler: handler(templates::list),
            ..Tool::default()
        }),
    ]
}

fn record() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("objectId", ID.clone()),
        ("kind", RECORD_KIND.clone()),
        ("version", z::int()),
        ("name", z::string().optional()),
        ("ownerId", ID.clone().nullable()),
        ("followerIds", z::array(ID.clone())),
        ("tags", z::array(TAG.clone())),
        ("fields", z::record(z::string(), z::unknown())),
        ("createdAt", z::bounded_instant()),
        ("deletedAt", z::bounded_instant().nullable()),
    ])
}

fn record_list() -> Schema {
    z::object([
        ("objectId", ID.clone()),
        ("filter", json_param(FILTER.clone()).optional()),
        ("sort", list_param(json_param(SORT.clone())).optional()),
        ("columns", list_param(z::string()).optional()),
        ("smartListId", ID.clone().optional()),
        ("trash", z::query_boolean().optional()),
        ("cursor", z::string().optional()),
        ("limit", z::coerce_number().int().min(1).max(500).optional()),
        ("count", LIST_COUNT.clone()),
    ])
}

pub fn records() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "custom-objects.records.create",
            title: "Add a custom object Record",
            description: "Adds a Record of a custom object with its field values by key (the naming field is required), an owner and tags. A unique field refuses a value another live Record of the object holds. Needs create in the object's rights module.",
            input: z::object([
                ("objectId", ID.clone()),
                ("fields", z::record(z::string(), z::unknown())),
                ("ownerId", ID.clone().optional()),
                ("tags", z::array(z::string()).optional()),
            ]),
            output: record(),
            tables: vec!["records", "record_state", "record_tags", "tags", "custom_field_index"],
            answer_replay: Some(Arc::new(|saved, ctx, _| Box::pin(records::replay(saved, ctx)))),
            action_class: ActionClass::Reversible,
            permission: Permission {
                module: "custom-objects",
                action: RoleAction::Create,
            },
            examples: vec![json!({"objectId":EXAMPLE_ID,"fields":{"address":"12 Rue Royale","price":400000}})],
            handler: handler(record_tools::create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "custom-objects.records.get",
            title: "Read a custom object Record",
            description: "A custom object Record's name, field values by key, owner, followers and tags. Fields the caller's Role hides are left out. A Record in the trash, or one the caller may not see, is not found.",
            input: z::object([("id", ID.clone())]),
            output: record(),
            action_class: ActionClass::Read,
            permission: Permission {
                module: "custom-objects",
                action: RoleAction::View,
            },
            examples: vec![json!({"id":EXAMPLE_ID})],
            handler: handler(record_tools::get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "custom-objects.records.update",
            title: "Edit a custom object Record",
            description: "Changes a custom object Record's field values by key; null clears one (not the naming field). Give the version you saw to refuse the save when someone saved a newer one. Unique fields stay unique. Needs edit in the object's rights module.",
            input: z::object([
                ("id", ID.clone()),
                ("version", z::int().optional()),
                ("fields", z::record(z::string(), z::unknown())),
            ]),
            output: record(),
            tables: vec!["records", "record_state", "custom_field_index"],
            answer_replay: Some(Arc::new(|saved, ctx, _| Box::pin(records::replay(saved, ctx)))),
            action_class: ActionClass::Reversible,
            permission: Permission {
                module: "custom-objects",
                action: RoleAction::Edit,
            },
            examples: vec![json!({"id":EXAMPLE_ID,"fields":{"price":380000}})],
            handler: handler(record_tools::update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "custom-objects.records.delete",
            title: "Delete a custom object Record",
            description: "Moves a custom object Record, with its notes, files and links, to the trash, where it can be restored for 90 days. Needs delete in the object's rights module.",
            input: z::object([("id", ID.clone())]),
            output: record(),
            tables: vec!["records"],
            answer_replay: Some(Arc::new(|saved, ctx, _| Box::pin(records::replay(saved, ctx)))),
            action_class: ActionClass::Reversible,
            permission: Permission {
                module: "custom-objects",
                action: RoleAction::Delete,
            },
            examples: vec![json!({"id":EXAMPLE_ID})],
            handler: handler(|input, ctx| record_tools::trash(input, ctx, false)),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "custom-objects.records.restore",
            title: "Restore a custom object Record",
            description: "Brings a custom object Record back from the trash with its links, notes and files. Refused while a live Record holds one of its unique values. Needs delete in the object's rights module.",
            input: z::object([("id", ID.clone())]),
            output: record(),
            tables: vec!["records"],
            answer_replay: Some(Arc::new(|saved, ctx, _| Box::pin(records::replay(saved, ctx)))),
            action_class: ActionClass::Reversible,
            permission: Permission {
                module: "custom-objects",
                action: RoleAction::Delete,
            },
            examples: vec![json!({"id":EXAMPLE_ID})],
            handler: handler(|input, ctx| record_tools::trash(input, ctx, true)),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "custom-objects.records.list",
            title: "List custom object Records",
            description: "Records of a custom object matching a filter (conditions in all/any groups), sorted, a page at a time, with the count of every match the caller may see. Fields: the object's field keys, ownerId, followerIds, tags, createdAt, and a linked Record's field as \"linked.<kind, object key or label>.<field>\", such as linked.contact.tags. Columns add fields to each row's fields; linked.contact.name lists the linked Contacts' names. trash lists the trash, which needs delete in the object's rights module.",
            input: record_list(),
            output: z::object([("records", z::array(record())), ("count", z::int()), ("cursor", z::string().nullable())]),
            action_class: ActionClass::Read,
            permission: Permission {
                module: "custom-objects",
                action: RoleAction::View,
            },
            examples: vec![
                json!({"objectId":EXAMPLE_ID}),
                json!({"objectId":EXAMPLE_ID,"filter":{"field":"city","op":"is","value":"Nice"},"sort":[{"field":"price","direction":"asc"}]}),
            ],
            handler: handler(record_tools::list),
            ..Tool::default()
        }),
    ]
}

fn import_job() -> Schema {
    let result = z::object([
        ("row", z::int()),
        ("outcome", IMPORT_OUTCOME.clone()),
        ("recordId", ID.clone().nullable()),
        ("reason", z::string().nullable()),
        ("unlinked", z::array(z::object([("column", z::string()), ("reason", z::string())]))),
    ]);
    z::object([("id", ID.clone()), ("status", IMPORT_STATUS.clone())])
        .extend(import_counts())
        .extend([
            ("linked", z::int()),
            ("unlinked", z::int()),
            ("rejectedFileId", ID.clone().nullable()),
            ("undone", z::boolean()),
            ("results", z::array(result).optional()),
        ])
}

fn import_input() -> Schema {
    let link = z::object([("labelId", ID.clone()), ("matchBy", z::string().min(1))]);
    z::object([
        ("objectId", ID.clone()),
        ("fileName", z::string().min(1).max(255)),
        ("contentBase64", z::string().max(140_000_000)),
        (
            "mapping",
            z::record(z::string(), z::union(vec![z::string(), z::object([("link", link)]), z::null()])),
        ),
        ("updateExisting", z::boolean().default(false)),
        ("dateOrder", DATE_ORDER.clone()),
    ])
}

pub fn imports() -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "custom-objects.import.start",
            title: "Import custom object Records from a CSV file",
            description: "Imports a CSV file of a custom object's Records: each column mapped to a field key, to a link ({ link: { labelId, matchBy } }: a Contact by email, a Company by domain, another object's Record by a unique field key), or null to skip it. A link that cannot be made is reported with its reason while the Record is still added. A row whose unique field matches a Record updates it when updateExisting is on, and is rejected naming the clash otherwise; with updateExisting, a row that gives no unique field updates the one Record of the same name. One Activity log entry, undone in one step.",
            input: import_input(),
            output: import_job(),
            tables: vec![
                "custom_object_imports",
                "records",
                "record_state",
                "custom_field_index",
                "record_links",
                "owned_files",
            ],
            action_class: ActionClass::Reversible,
            permission: Permission {
                module: "custom-objects",
                action: RoleAction::Create,
            },
            examples: vec![
                json!({"objectId":EXAMPLE_ID,"fileName":"properties.csv","contentBase64":"YWRkcmVzcwoxMiBSdWUgUm95YWxlCg==","mapping":{"address":"address"}}),
            ],
            handler: handler(imports::start),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "custom-objects.import.get",
            title: "Read a custom object import's progress",
            description: "An import's status and counts; with results, a result per row (added, updated or rejected, with the reason, and the links it could not make).",
            input: z::object([("id", ID.clone()), ("results", z::query_boolean().optional())]),
            output: import_job(),
            action_class: ActionClass::Read,
            permission: Permission {
                module: "custom-objects",
                action: RoleAction::View,
            },
            examples: vec![json!({"id":EXAMPLE_ID,"results":true})],
            handler: handler(imports::get),
            ..Tool::default()
        }),
    ]
}
