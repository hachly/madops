// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::record::{EXAMPLE_ID, ID, record_tool};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, SensitiveKind, Sensitivity, Tool, UndoRule, handler};
use madops_base::z::{self, Schema};
use serde_json::json;

use crate::{Setup, connections, events, messages};

fn permission(action: RoleAction) -> Permission {
    Permission { module: "integrations", action }
}

fn channel() -> Schema {
    z::string().regex("^#[a-z0-9._-]+$", None)
}

fn connection() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("subAccountId", ID.clone()),
        ("workspace", z::string()),
        ("workspaceName", z::string().nullable()),
        ("channels", z::array(channel())),
        ("status", z::enumeration(&["connected", "revoked", "disconnected"])),
        ("connectedBy", ID.clone()),
        ("connectedAt", z::bounded_offset_instant()),
    ])
}

fn event() -> Schema {
    z::loose_object([
        ("type", z::string()),
        ("team_id", z::string().min(1).max(200).optional()),
        ("event_id", z::string().min(1).max(200).optional()),
        (
            "event",
            z::loose_object([
                ("type", z::string()),
                ("subtype", z::string().optional()),
                ("channel", z::string().optional()),
                ("user", z::string().optional()),
                ("text", z::string().optional()),
                ("bot_id", z::string().optional()),
            ])
            .optional(),
        ),
    ])
}

pub fn all(setup: &Setup) -> Vec<Tool> {
    vec![
        record_tool(Tool {
            name: "slack.connections.approval",
            title: "Slack's approval screen",
            description: "The address of Slack's approval screen for connecting a Slack workspace here, and the state it carries (made for this Sub-account and User, working an hour). Slack sends the person back to our page, which hands the code and state to the page that asked; slack.connections.create then connects with both and the channels to allow. Refused when this server has no Slack app.",
            input: z::object([]),
            output: z::object([("url", z::url()), ("state", z::string()), ("callbackOrigin", z::string())]),
            action_class: ActionClass::Read,
            permission: permission(RoleAction::ManageSettings),
            copy: CopyRule::not_applicable("A read."),
            examples: vec![json!({})],
            handler: setup.bind(connections::approval),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "slack.connections.create",
            title: "Connect Slack",
            description: "Connects a Slack workspace to this Sub-account with the code Slack's approval screen handed back (and the state slack.connections.approval made, on a server with our Slack app), allowing the public channels you name, which our Slack app joins. A cancelled approval hands back Slack's error instead, and nothing is saved. The token Slack gives is never shown again. An agent needs a person to approve, since it stores a key.",
            input: z::object([
                ("code", z::string().max(2000).optional()),
                ("state", z::string().max(2000).optional()),
                ("error", z::string().max(500).optional()),
                ("channels", z::array(channel()).min(1).max(50)),
            ]),
            output: connection(),
            tables: vec!["slack_connections"],
            action_class: ActionClass::Compensatable,
            undo: UndoRule::none("Disconnect it with slack.connections.delete: the token goes back to Slack and is deleted."),
            sensitive: Some(Sensitivity::always(SensitiveKind::KeysPermissionsPayments)),
            permission: permission(RoleAction::ManageSettings),
            copy: CopyRule::not_applicable("A connection holds a key of one Sub-account."),
            examples: vec![json!({"code": "slack-code", "channels": ["#sales", "#alerts"]})],
            handler: setup.bind(connections::connect),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "slack.connections.delete",
            title: "Disconnect Slack",
            description: "Disconnects Slack: the stored token is deleted, and workflows with Slack steps are named in Needs attention.",
            input: z::object([("id", ID.clone())]),
            output: connection().extend([("affectedWorkflows", z::array(z::object([("id", ID.clone()), ("name", z::string())])))]),
            tables: vec!["slack_connections"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("The token is deleted; connecting again needs Slack's approval."),
            permission: permission(RoleAction::ManageSettings),
            includes: vec![connections::USAGE_FIND],
            copy: CopyRule::not_applicable("A connection holds a key of one Sub-account."),
            examples: vec![json!({"id": EXAMPLE_ID})],
            handler: setup.bind(connections::disconnect),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "slack.connections.list",
            title: "List Slack connections",
            description: "The Sub-account's Slack connections: each workspace, the channels it allows and whether it is connected, revoked (Slack took our access back) or disconnected. Never a token.",
            input: z::object([]),
            output: z::object([("connections", z::array(connection()))]),
            action_class: ActionClass::Read,
            permission: permission(RoleAction::View),
            copy: CopyRule::not_applicable("A read."),
            examples: vec![json!({})],
            handler: handler(connections::list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "slack.messages.check",
            title: "Check a saved Slack post",
            description: "Says what is wrong with a Slack post saved to go later (a workflow step), as things are set up now: a channel the Sub-account's Slack connection does not allow. Merge fields are left to when it posts. Nothing is posted.",
            input: z::object([
                ("connectionId", z::string().max(200).optional()),
                ("channel", z::string().max(200).optional()),
                ("text", z::string().max(4000).optional()),
            ]),
            output: z::object([("problems", z::array(z::object([("path", z::string()), ("message", z::string())])))]),
            action_class: ActionClass::Read,
            permission: permission(RoleAction::View),
            copy: CopyRule::not_applicable("A check, not configuration."),
            examples: vec![json!({"connectionId": EXAMPLE_ID, "channel": "#alerts"})],
            handler: handler(messages::check),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "slack.messages.post",
            title: "Post to Slack",
            description: "Posts a message to one of the channels the Sub-account's Slack connection allows, and answers the message's link.",
            input: z::object([("connectionId", ID.clone()), ("channel", channel()), ("text", z::string().min(1).max(4000))]),
            output: z::object([("channel", channel()), ("link", z::string()), ("postedAt", z::bounded_offset_instant())]),
            tables: vec!["slack_posts"],
            action_class: ActionClass::Irreversible,
            permission: permission(RoleAction::Send),
            copy: CopyRule::not_applicable("A message, not configuration."),
            checked_by: Some("slack.messages.check"),
            examples: vec![json!({"connectionId": EXAMPLE_ID, "channel": "#alerts", "text": "New sign-up"})],
            answer_replay: Some(std::sync::Arc::new(|saved, ctx, _| Box::pin(messages::replay(saved, ctx)))),
            handler: setup.bind(messages::post),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "slack.events.receive",
            title: "Receive Slack's events",
            description: "Takes Slack's signed events from connected workspaces. A message in a channel the connection allows starts the workflows that start on a Slack message, with its text; it never creates or changes a Contact and never reaches Conversations. Trusted only through Slack's signature; each event applies once.",
            input: event(),
            output: z::object([("eventId", z::string()), ("applied", z::boolean()), ("connectionId", ID.clone().nullable())]),
            tables: vec!["slack_connections"],
            action_class: ActionClass::Irreversible,
            principals: vec![PrincipalKind::Provider],
            permission: permission(RoleAction::Edit),
            copy: CopyRule::not_applicable("An outside service's event, not configuration."),
            ingress: Some(events::ingress(setup.clone())),
            examples: vec![
                json!({"type": "event_callback", "team_id": "example", "event_id": "Ev1", "event": {"type": "message", "channel": "#sales", "user": "U1", "text": "Hello"}}),
            ],
            handler: handler(events::receive),
            ..Tool::default()
        }),
    ]
}
