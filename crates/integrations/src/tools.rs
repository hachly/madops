// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::kit::not_a_guess;
use madops_base::record::{EXAMPLE_ID, ID, record_tool};
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, SensitiveKind, Sensitivity, TakesAway, Tool, UndoRule};
use madops_base::z::{self, Schema};
use serde_json::json;

use crate::provider::{Chosen, Places, Provider, TokenOf};
use crate::{Setup, connections, events};

pub fn name(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

pub fn permission(action: RoleAction) -> Permission {
    Permission { module: "integrations", action }
}

pub fn problems() -> Schema {
    z::object([("problems", z::array(z::object([("path", z::string()), ("message", z::string())])))])
}

fn every(kinds: &[&Places], schema: impl Fn(&Places) -> Schema) -> Vec<(&'static str, Schema)> {
    kinds.iter().map(|kind| (kind.field, schema(kind))).collect()
}

pub fn connection(provider: &dyn Provider) -> Schema {
    let about = provider.about();
    z::object([
        ("id", ID.clone()),
        ("subAccountId", ID.clone()),
        ("workspace", z::string()),
        ("workspaceName", z::string().nullable()),
        ("status", z::enumeration(&["connected", "revoked", "disconnected"])),
        ("connectedBy", ID.clone()),
        ("connectedAt", z::bounded_offset_instant()),
        ("problems", z::array(z::object([("place", (about.places.name)()), ("message", z::string())]))),
    ])
    .extend(every(&provider.kinds(), |kind| z::array((kind.name)())))
}

const MOST_PICKED_THERE: usize = 2_000;

pub fn all(setup: &Setup) -> Vec<Tool> {
    let about = setup.about();
    let (id, app, places) = (about.id, about.name, &about.places);
    let many = places.many;
    let given_back = match about.token_of {
        TokenOf::Workspace => format!("The token goes back to {app} once no other Sub-account uses the workspace."),
        TokenOf::Approval => format!("The token goes back to {app}."),
        TokenOf::Person => format!("The access goes back to {app} with the last connection the same person approved."),
    };
    let given_back = setup.provider.given_back().unwrap_or(given_back);
    let installed = setup.provider.installed();
    let kinds = setup.provider.kinds();
    let kind_words = match kinds.iter().map(|kind| kind.many).collect::<Vec<_>>().as_slice() {
        [words @ .., last] if !words.is_empty() => format!("{} and {last}", words.join(", ")),
        _ => many.to_owned(),
    };
    let several = about.token_of == TokenOf::Person;
    let given_back = if installed { format!("Our app stays installed in {app} until someone uninstalls it there.") } else { given_back };
    let hands = if places.chosen == Chosen::WithApproval { format!("both and the {} to allow", places.field) } else { "both".to_owned() };
    let connects = if installed {
        format!("Connects a {app} workspace to this Sub-account with the code {app} handed back once our app was installed there, and the state {id}.connections.approval made (a person who began the install in {app} has none). It hears nothing until places in it are matched. Installing again keeps what was matched before. A cancelled approval")
    } else if several {
        format!("Connects {app} to this Sub-account with the code its approval screen handed back and the state {id}.connections.approval made. The approval covers every workspace the person is in: a first connection takes one of them and allows nothing in it yet, and connecting again keeps the workspace and what it allowed. {id}.connections.places then says what there is and {id}.connections.update chooses. A cancelled approval")
    } else {
        format!("Connects a {app} workspace to this Sub-account with the code {app}'s approval screen handed back (and the state {id}.connections.approval made, on a server with our {app} app), allowing the {many} you name. Other Sub-accounts may connect the same workspace; each hears and uses only what it chose. A cancelled approval")
    };
    let mut create = z::object([
        ("code", not_a_guess(z::string().max(2000)).optional()),
        ("state", z::string().max(2000).optional()),
        ("error", z::string().max(500).optional()),
    ]);
    let mut example = json!({"code": format!("{id}-code")});
    let mut choosing = String::new();
    let most = if setup.provider.picked_there() { MOST_PICKED_THERE } else { 50 };
    match places.chosen {
        Chosen::WithApproval => create = create.extend([(places.field, z::array((places.name)()).min(1).max(50))]),
        Chosen::Afterwards if several => {}
        Chosen::Afterwards => {
            create = create.extend([(places.field, z::array((places.name)()).max(most).optional())]);
            let first = if setup.provider.picked_there() { format!("and those the person newly picked on {app}'s screen, short of what another Sub-account already uses") } else { "none on a first connection".to_owned() };
            choosing = format!(" Left out, it allows the {many} it allowed before, {first}: {id}.connections.places says what there is and {id}.connections.update chooses.");
        }
        Chosen::Matched => {}
    }
    if places.chosen != Chosen::Matched && !several {
        example[places.field] = json!(places.example);
    }
    let mut tools = vec![
        record_tool(Tool {
            name: name(format!("{id}.connections.approval")),
            title: name(format!("{app}'s approval screen")),
            description: name(format!("The address of {app}'s approval screen for connecting a {app} workspace here, and the state it carries (made for this Sub-account and User, working an hour). {app} sends the person back to our page, which hands the code and state to the page that asked; {id}.connections.create then connects with {hands}. Refused when this server has no {app} app.")),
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
            name: name(format!("{id}.connections.create")),
            title: name(format!("Connect {app}")),
            description: name(format!("{connects} hands back {app}'s error instead, and nothing is saved. The token {app} gives is never shown again. An agent needs a person to approve, since it stores a key.{choosing}")),
            input: create,
            output: connection(&*setup.provider),
            tables: vec!["integration_connections"],
            action_class: ActionClass::Compensatable,
            undo: UndoRule::none(name(format!("Disconnect it with {id}.connections.delete: our copy of the token is deleted. {given_back}"))),
            sensitive: Some(Sensitivity::always(SensitiveKind::KeysPermissionsPayments)),
            permission: permission(RoleAction::ManageSettings),
            copy: CopyRule::not_applicable("A connection holds a key of one Sub-account."),
            examples: vec![example],
            handler: setup.bind(connections::connect),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: name(format!("{id}.connections.delete")),
            title: name(format!("Disconnect {app}")),
            description: name(format!("Disconnects {app} here: the stored token is deleted, workflows with {app} steps are named in Needs attention, and leftToDo says what a person must still do in {app}, if anything. {given_back}")),
            input: z::object([("id", ID.clone())]),
            output: connection(&*setup.provider).extend([("affectedWorkflows", z::array(z::object([("id", ID.clone()), ("name", z::string())]))), ("leftToDo", z::string().optional())]),
            tables: vec!["integration_connections"],
            action_class: ActionClass::Irreversible,
            takes_away: TakesAway::Yes,
            undo: UndoRule::none(name(format!("The token is deleted; connecting again needs {app}'s approval."))),
            permission: permission(RoleAction::ManageSettings),
            includes: vec![connections::USAGE_FIND],
            copy: CopyRule::not_applicable("A connection holds a key of one Sub-account."),
            examples: vec![json!({"id": EXAMPLE_ID})],
            handler: setup.bind(connections::disconnect),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: name(format!("{id}.connections.list")),
            title: name(format!("List {app} connections")),
            description: name(format!("The Sub-account's {app} connections: each workspace, the {kind_words} it allows and whether it is connected, revoked ({app} took our access back) or disconnected, what a person must fix at one of them (problems), and whether this server has a {app} app to connect with. Never a token.")),
            input: z::object([]),
            output: z::object([("available", z::boolean()), ("connections", z::array(connection(&*setup.provider)))]),
            action_class: ActionClass::Read,
            permission: permission(RoleAction::View),
            copy: CopyRule::not_applicable("A read."),
            examples: vec![json!({})],
            handler: setup.bind(connections::list),
            ..Tool::default()
        }),
    ];
    if places.chosen == Chosen::Afterwards {
        let at_workspace = |input: Schema| if several { input.extend([("workspace", z::string().min(1).max(200).optional())]) } else { input };
        let (elsewhere, moves) = if several {
            (
                " Name one of its workspaces, by id, to see what another one offers; more says there was too much to list.",
                " A list left out stays as it is. Naming another workspace moves the connection there, where it allows only what you name.",
            )
        } else {
            ("", "")
        };
        let own = setup.provider.persons_own();
        let (sees, allows) = if own {
            (
                format!(" Those not allowed here come from the connecting person's own {app}, so only that person sees them; mayAllow says whether that is you."),
                format!(" Any Admin may take one away; only the person who connected {app} may allow another."),
            )
        } else {
            (String::new(), String::new())
        };
        let late = if setup.provider.lists_late() { format!(" One marked missing is allowed, but {app} leaves it out of its list.") } else { String::new() };
        let offered = |places: &Places| z::object([("id", z::string()), ("name", (places.name)()), ("allowed", z::boolean()), ("nameNow", z::string().optional()), ("missing", z::boolean().optional()), ("problem", z::string().optional())]);
        tools.extend([
            record_tool(Tool {
                name: name(format!("{id}.connections.places")),
                title: name(format!("List the {kind_words} of a {app} connection")),
                description: name(format!("Every one of the {kind_words} {app} offers a connection now, by id and name, and whether the connection allows it; problem says what stops a step from using one, and how to fix it.{sees}{late}{elsewhere}")),
                input: at_workspace(z::object([("id", ID.clone())])),
                output: z::object([("mayAllow", z::boolean())]).extend(every(&kinds, |kind| z::array(offered(kind)))).extend(if several {
                    vec![("workspaces", z::array(z::object([("id", z::string()), ("name", z::string())]))), ("workspace", z::string()), ("more", z::boolean())]
                } else {
                    vec![]
                }),
                action_class: ActionClass::Read,
                permission: permission(RoleAction::ManageSettings),
                copy: CopyRule::not_applicable("A read."),
                examples: vec![json!({"id": EXAMPLE_ID})],
                handler: setup.bind(connections::places),
                ..Tool::default()
            }),
            record_tool(Tool {
                name: name(format!("{id}.connections.update")),
                title: name(format!("Choose the {kind_words} of a {app} connection")),
                description: name(format!("Sets which {kind_words} a {app} connection allows here, by the ids or names {id}.connections.places gives. Steps in one that is no longer allowed are refused.{allows}{moves}")),
                input: at_workspace(z::object([("id", ID.clone())]).extend(every(&kinds, |kind| {
                    let list = z::array((kind.name)()).max(most);
                    if kinds.len() > 1 { list.optional() } else { list }
                }))),
                output: connection(&*setup.provider),
                tables: vec!["integration_connections"],
                action_class: ActionClass::Compensatable,
                undo: UndoRule::none("Choose the earlier ones again."),
                permission: permission(RoleAction::ManageSettings),
                copy: CopyRule::not_applicable("A connection holds a key of one Sub-account."),
                examples: vec![kinds.iter().fold(json!({"id": EXAMPLE_ID}), |mut example, kind| {
                    example[kind.field] = json!(kind.example);
                    example
                })],
                handler: setup.bind(connections::update),
                ..Tool::default()
            }),
        ]);
    }
    tools.extend(setup.provider.steps(setup));
    tools.extend(about.events.as_ref().map(|heard| {
        record_tool(Tool {
            name: name(format!("{id}.events.receive")),
            title: name(format!("Receive {app}'s events")),
            description: name(format!("Takes {app}'s signed events, for every Sub-account connected to the workspace they come from. {} Trusted only through {app}'s signature; each event applies once in each.", heard.says)),
            input: (heard.input)(),
            output: z::object([("eventId", z::string()), ("applied", z::boolean()), ("connectionId", ID.clone().nullable())]),
            tables: vec!["integration_connections"],
            action_class: ActionClass::Irreversible,
            principals: vec![PrincipalKind::Provider],
            permission: permission(RoleAction::Edit),
            copy: CopyRule::not_applicable("An outside service's event, not configuration."),
            ingress: Some(events::ingress(setup, heard)),
            examples: vec![(heard.example)()],
            handler: setup.bind(events::receive),
            ..Tool::default()
        })
    }));
    tools
}
