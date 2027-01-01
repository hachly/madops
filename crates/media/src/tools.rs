// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashSet;
use std::sync::Arc;

use madops_base::record::{AGENT_BULK_LIMIT, EXAMPLE_ID, ID, PRINCIPALS, json_param, record_tool};
use madops_base::shared::js;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Exposure, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, ToolNeed, UndoRule};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::{Media, images, library, page_input};

fn name() -> Schema {
    z::string().trim().min(1).max(255)
}

fn kind() -> Schema {
    z::enumeration(&["image", "video", "audio", "document", "other"])
}

fn ids() -> Schema {
    z::array(ID.clone()).min(1).max(1000)
}

fn link() -> Schema {
    z::object([("url", z::url()), ("expiresAt", z::bounded_instant())])
}

fn positive() -> Schema {
    z::number().int().positive()
}

fn size() -> Schema {
    z::number().int().nonnegative()
}

fn image_operation() -> Schema {
    z::discriminated_union(
        "op",
        vec![
            z::object([
                ("op", z::literal("crop")),
                ("x", size()),
                ("y", size()),
                ("width", positive()),
                ("height", positive()),
            ]),
            z::object([("op", z::literal("resize")), ("width", positive()), ("height", positive())]),
            z::object([
                ("op", z::literal("rotate")),
                ("degrees", z::union(vec![z::literal(90), z::literal(180), z::literal(270)])),
            ]),
            z::object([("op", z::literal("flip")), ("axis", z::enumeration(&["horizontal", "vertical"]))]),
            z::object([
                ("op", z::literal("adjust")),
                ("brightness", z::number().optional()),
                ("contrast", z::number().optional()),
                ("saturation", z::number().optional()),
            ]),
            z::object([
                ("op", z::literal("text")),
                ("text", z::string().min(1).max(500)),
                ("x", size()),
                ("y", size()),
                ("size", positive().max(512).optional()),
                ("color", z::string().optional()),
            ]),
        ],
    )
}

fn file() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("name", z::string()),
        ("kind", kind()),
        ("contentType", z::string()),
        ("size", size()),
        ("width", positive().nullable()),
        ("height", positive().nullable()),
        ("folderId", ID.clone().nullable()),
        ("version", positive()),
        ("uploadedBy", z::string().min(1)),
        ("thumbnail", link().nullable()),
        ("publicUrl", z::url()),
        ("createdAt", z::bounded_instant()),
        ("deletedAt", z::bounded_instant().nullable()),
        ("purgeAt", z::bounded_instant().nullable()),
    ])
}

fn folder() -> Schema {
    z::object([("id", ID.clone()), ("name", z::string()), ("parentId", ID.clone().nullable())])
}

fn detail() -> Schema {
    let usage = z::object([("kind", z::string()), ("id", ID.clone()), ("name", z::string())]);
    let version = z::object([
        ("version", positive()),
        ("size", size()),
        ("width", positive().nullable()),
        ("height", positive().nullable()),
        ("createdAt", z::bounded_instant()),
        ("current", z::boolean()),
    ]);
    file().extend([("link", link()), ("usedIn", z::array(usage).nullable().describe("Null when we couldn't check where it is used.")), ("versions", z::array(version))])
}

fn bulk_export(input: &Value) -> bool {
    input["format"] == "csv"
        && input["content"]
            .as_str()
            .unwrap_or_default()
            .split('\n')
            .filter(|line| !js::trim(line).is_empty())
            .count()
            .saturating_sub(1)
            > AGENT_BULK_LIMIT
}

fn bulk_delete(input: &Value) -> bool {
    input["ids"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect::<HashSet<_>>()
        .len()
        > AGENT_BULK_LIMIT
}

pub fn all(media: &Media) -> Vec<Tool> {
    let by_id = || z::object([("id", ID.clone())]);
    let even_if_used = || ("evenIfUsed", z::boolean().optional().describe("True once the person knows where the files are used and still wants them deleted."));
    let by_ids = || z::object([("ids", ids())]);
    let files = || z::object([("files", z::array(file()))]);
    let file_page = || files().extend([("cursor", z::string().nullable())]);
    vec![
        record_tool(Tool {
            name: "media.files.upload",
            title: "Upload a file",
            description: "Adds an image, video, audio file, document or other common file to the Sub-account's media library, at the top level or in a folder. Its real type is read from its bytes: a file whose bytes are another kind than its name or type says, a program, or a file above its kind's limit (images, documents and other files 25 MB, audio 100 MB, video 500 MB) is refused. Images get a thumbnail. The file has a stable public address for pages and emails.",
            input: z::object([
                ("name", name()),
                ("contentType", z::string().min(1).max(255)),
                ("contentBase64", z::string()),
                ("folderId", ID.clone().optional()),
            ]),
            output: file(),
            tables: vec!["media_files", "media_file_versions", "owned_files", "record_file_blobs"],
            action_class: ActionClass::Reversible,
            permission: Permission {
                module: "media",
                action: RoleAction::Create,
            },
            examples: vec![
                json!({"name": "logo.png", "contentType": "image/png", "contentBase64": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC"}),
            ],
            handler: media.bind(library::upload),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "media.files.copy",
            title: "Copy a file from another library",
            description: "Adds a copy of a file of another Sub-account's media library, given by its link, so what is copied from there keeps its picture when the original goes. An address outside the media library is answered as it is.",
            input: z::object([("url", z::url().max(2000))]),
            output: z::object([("fileId", ID.clone().nullable()), ("publicUrl", z::url())]),
            tables: vec!["media_files", "media_file_versions", "owned_files", "record_file_blobs"],
            action_class: ActionClass::Reversible,
            permission: Permission {
                module: "media",
                action: RoleAction::Create,
            },
            exposure: Exposure::Unlisted {
                reason: "A step of a copy: a Snapshot or Shared item brings its pictures with it.",
            },
            examples: vec![json!({"url": "https://files.example.com/f/p2.example"})],
            handler: media.bind(library::copy),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "media.files.create",
            title: "Write a file",
            description: "Writes a file from text into the media library, as the assistant saves one for the User it acts for: a document (Markdown, saved as written), a CSV, or a diagram (Mermaid or SVG source). The User it is made for is its uploader. Its bytes are checked as an upload's are. For an agent, a CSV of more than 20 rows of Records is a bulk export, which a person approves.",
            input: z::object([
                ("name", name()),
                ("format", z::enumeration(&["document", "csv", "diagram"])),
                ("content", z::string().max(20_000_000)),
                ("folderId", ID.clone().optional()),
            ]),
            output: file(),
            tables: vec!["media_files", "media_file_versions", "owned_files", "record_file_blobs"],
            action_class: ActionClass::Reversible,
            permission: Permission {
                module: "media",
                action: RoleAction::Create,
            },
            sensitive: Some(Sensitivity {
                applies_to: Some(Arc::new(bulk_export)),
                agents_only: true,
                ..Sensitivity::always(SensitiveKind::BulkExport)
            }),
            examples: vec![json!({"name": "Onboarding checklist.md", "format": "document", "content": "# Onboarding\n\n- [ ] Welcome call\n"})],
            handler: media.bind(library::create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "media.files.get",
            title: "Open a media file",
            description: "One media file with a short-lived link to open it (on the file host, at most 15 minutes), where it is used (pages, emails, templates, social posts, products, Offers, courses, Workflows and settings) and its versions. A file in the trash is found too, with its delete and purge dates.",
            input: by_id(),
            output: detail(),
            action_class: ActionClass::Read,
            permission: Permission {
                module: "media",
                action: RoleAction::View,
            },
            examples: vec![json!({"id": EXAMPLE_ID})],
            handler: media.bind(library::get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "media.files.list",
            title: "List a media folder",
            description: "One folder of the media library (the top level when no folder is given), newest first, with the folders inside it; or the trash, with each file's purge date.",
            input: page_input().extend([
                ("folderId", json_param(ID.clone().nullable()).optional()),
                ("trash", json_param(z::boolean()).optional()),
                ("ids", json_param(z::array(ID.clone()).min(1).max(200)).optional().describe("Only these files, whatever folder they are in; one in the trash is left out.")),
            ]),
            output: file_page().extend([("folders", z::array(folder()))]),
            action_class: ActionClass::Read,
            permission: Permission {
                module: "media",
                action: RoleAction::View,
            },
            examples: vec![json!({"limit": 50}), json!({"trash": true})],
            handler: media.bind(library::list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "media.files.search",
            title: "Search the media library",
            description: "Finds live files anywhere in the media library by name (any part, any case), by kind, and within one folder and the folders inside it; newest first.",
            input: page_input().extend([
                ("query", z::string().max(255).optional()),
                ("kind", kind().optional()),
                ("folderId", ID.clone().optional()),
            ]),
            output: file_page(),
            action_class: ActionClass::Read,
            permission: Permission {
                module: "media",
                action: RoleAction::View,
            },
            examples: vec![json!({"query": "logo"}), json!({"kind": "video", "limit": 50})],
            handler: media.bind(library::search),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "media.folders.create",
            title: "Create a media folder",
            description: "Adds a folder to the media library, at the top level or inside another folder.",
            input: z::object([("name", name()), ("parentId", ID.clone().optional())]),
            output: folder(),
            tables: vec!["media_folders"],
            action_class: ActionClass::Reversible,
            permission: Permission {
                module: "media",
                action: RoleAction::Create,
            },
            examples: vec![json!({"name": "Logos"})],
            handler: media.bind(library::create_folder),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "media.folders.delete",
            title: "Delete a media folder",
            description: "Moves a folder to the trash, with the files and folders inside it; the files can be restored from the trash for 90 days, to the top level. When a file in it is used, it is refused first, naming where, until evenIfUsed is true.",
            input: by_id().extend([even_if_used()]),
            output: by_id(),
            tables: vec!["media_folders", "media_files", "owned_files"],
            action_class: ActionClass::Reversible,
            permission: Permission {
                module: "media",
                action: RoleAction::Delete,
            },
            examples: vec![json!({"id": EXAMPLE_ID})],
            handler: media.bind(library::delete_folder),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "media.files.move",
            title: "Move media files",
            description: "Moves files into a folder, or to the top level with folderId null, in one change. What uses a file keeps working: its public address stays the same.",
            input: by_ids().extend([("folderId", ID.clone().nullable())]),
            output: files(),
            tables: vec!["media_files", "owned_files"],
            action_class: ActionClass::Reversible,
            permission: Permission {
                module: "media",
                action: RoleAction::Edit,
            },
            examples: vec![json!({"ids": [EXAMPLE_ID], "folderId": null})],
            handler: media.bind(library::move_files),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "media.files.rename",
            title: "Rename a media file",
            description: "Gives a file a new name. What uses it keeps working: its public address stays the same.",
            input: by_id().extend([("name", name())]),
            output: file(),
            tables: vec!["media_files", "owned_files"],
            action_class: ActionClass::Reversible,
            permission: Permission {
                module: "media",
                action: RoleAction::Edit,
            },
            examples: vec![json!({"id": EXAMPLE_ID, "name": "acme-logo.png"})],
            handler: media.bind(library::rename),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "media.files.delete",
            title: "Delete media files",
            description: "Moves files to the trash for 90 days, from where they can be restored to their folder; after that they are purged. While a file is in the trash, what uses it shows it missing, so a file that is used is refused first, naming where, until evenIfUsed is true. An internal agent deleting more than 20 files in one call waits for a person.",
            input: by_ids().extend([even_if_used()]),
            output: files(),
            tables: vec!["media_files", "owned_files"],
            action_class: ActionClass::Reversible,
            permission: Permission {
                module: "media",
                action: RoleAction::Delete,
            },
            sensitive: Some(Sensitivity {
                applies_to: Some(Arc::new(bulk_delete)),
                ..Sensitivity::always(SensitiveKind::BulkDelete)
            }),
            examples: vec![json!({"ids": [EXAMPLE_ID]})],
            handler: media.bind(library::delete),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "media.files.restore",
            title: "Restore media files",
            description: "Brings files back from the trash (within 90 days of their delete) into the folder each was in, or the top level when that folder is gone. What uses them shows them again.",
            input: by_ids(),
            output: files(),
            tables: vec!["media_files", "owned_files"],
            action_class: ActionClass::Reversible,
            permission: Permission {
                module: "media",
                action: RoleAction::Delete,
            },
            examples: vec![json!({"ids": [EXAMPLE_ID]})],
            handler: media.bind(library::restore),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "media.trash.empty",
            title: "Empty the media trash",
            description: "Purges every file in the media trash now, for good: none of them can be restored. An internal agent waits for a person.",
            input: z::object([]),
            output: z::object([("purged", size())]),
            tables: vec!["media_files", "record_file_blobs"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Purged files are gone for good."),
            permission: Permission {
                module: "media",
                action: RoleAction::Delete,
            },
            sensitive: Some(Sensitivity::always(SensitiveKind::Permanent)),
            examples: vec![json!({})],
            handler: media.bind(library::empty),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "media.files.content",
            title: "Read a media file's bytes",
            description: "The current version's bytes of a media file, for a tool that works on them; it runs only inside those tools. A file in the trash is not found.",
            input: by_id(),
            output: z::object([
                ("id", ID.clone()),
                ("name", z::string()),
                ("kind", kind()),
                ("contentType", z::string()),
                ("size", size()),
                ("contentBase64", z::string()),
            ]),
            action_class: ActionClass::Read,
            permission: Permission {
                module: "media",
                action: RoleAction::View,
            },
            nested_in: Some(vec!["ai.media.edit", "ai.text.draft", "ai.turns.draft", "ai.files.open", "conversations.send", "sites.projects.upload"]),
            examples: vec![json!({"id": EXAMPLE_ID})],
            handler: media.bind(library::content),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "media.files.public-link",
            title: "Read an image's public address",
            description: "The stable public address of one image in the media library, for a public page that shows it to its visitors (the business's logo on its booking page, its review page, its Client portal, its payers' pages and its emails); it runs when a business chooses its logo and when its page or email displays it. A file in the trash, or one that is not an image, is not found.",
            input: by_id(),
            output: by_id().extend([("publicUrl", z::url())]),
            action_class: ActionClass::Read,
            permission: Permission {
                module: "media",
                action: RoleAction::View,
            },
            principals: PRINCIPALS.into_iter().chain([PrincipalKind::Visitor]).collect(),
            nested_in: Some(vec!["email.send", "email-templates.render", "email-templates.send-test", "calendars.pages.get", "clients.update", "review-pages.get", "memberships.portal.name.get", "links.wallet-pass.create", "payments.invoice-pages.get", "payments.estimate-pages.get", "payments.checkout-pages.get", "payments.card-links.page", "payments.card-links.confirm", "payments.trial-pages.get", "payments.trial-pages.cancel", "payments.documents.open", "payments.product-reviews.open"]),
            examples: vec![json!({"id": EXAMPLE_ID})],
            handler: media.bind(library::public_link),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "media.images.edit",
            title: "Edit an image",
            description: r#"Crops, resizes, rotates (clockwise), flips, adjusts (brightness, contrast and saturation, each -100 to 100) or adds text to an image, in the order given, and saves the result as a new file (saveAs "new-file", with its name, in the same folder) or as a new version of the same file (saveAs "version"), which keeps its address, so every page and email that uses it shows the new image. Earlier versions stay listed and can be restored. Only images can be edited here; the editor opens PNG, JPEG and GIF images and saves each in its own type."#,
            input: by_id().extend([
                ("operations", z::array(image_operation()).min(1).max(50)),
                ("saveAs", z::enumeration(&["new-file", "version"])),
                ("name", name().optional()),
            ]),
            output: file(),
            tables: vec!["media_files", "media_file_versions", "owned_files", "record_file_blobs"],
            action_class: ActionClass::Reversible,
            permission: Permission {
                module: "media",
                action: RoleAction::Edit,
            },
            needs: vec![ToolNeed {
                action: RoleAction::Create,
                module: None,
                for_: "saving the edit as a new file",
                when: Some(Arc::new(|input| input["saveAs"] == "new-file")),
            }],
            examples: vec![
                json!({"id": EXAMPLE_ID, "operations": [{"op": "rotate", "degrees": 90}], "saveAs": "version"}),
                json!({"id": EXAMPLE_ID, "operations": [{"op": "crop", "x": 0, "y": 0, "width": 1, "height": 1}], "saveAs": "new-file", "name": "logo-square.png"}),
            ],
            handler: media.bind(images::edit),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "media.files.versions.restore",
            title: "Restore a file's earlier version",
            description: "Makes an earlier version of a file current again, as a new version, so the versions in between stay listed. Everything that uses the file's address shows it.",
            input: by_id().extend([("version", positive())]),
            output: file(),
            tables: vec!["media_files", "media_file_versions", "owned_files"],
            action_class: ActionClass::Reversible,
            permission: Permission {
                module: "media",
                action: RoleAction::Edit,
            },
            examples: vec![json!({"id": EXAMPLE_ID, "version": 1})],
            handler: media.bind(images::restore_version),
            ..Tool::default()
        }),
    ]
}
