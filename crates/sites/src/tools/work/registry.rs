// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use super::*;

fn estimate(input: &Value, price: Option<&GuidePrice>) -> CostEstimate {
    let (rounds, said) = match (input["goal"].is_string(), input["rounds"].as_i64()) {
        (false, _) => (0, "No AI answers".to_owned()),
        (true, Some(rounds)) => (rounds, format!("Up to {rounds} AI answers")),
        (true, None) => (USUAL_ROUNDS, format!("About {USUAL_ROUNDS} AI answers for a small edit; a long job takes more")),
    };
    draft_estimate(rounds, 0, said, price)
}
fn write() -> Tool {
    Tool {
        output: z::object([("work", z::unknown())]),
        tables: vec!["sites_work", "sites_work_events", "engine.scheduled_event"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("Discard the private changes or restore the previous Site version after accepting them."),
        permission: Permission {
            module: MODULE,
            action: RoleAction::Edit,
        },
        limited_object: project_of_input(),
        ..Tool::default()
    }
}
fn read() -> Tool {
    Tool {
        action_class: ActionClass::Read,
        permission: Permission {
            module: MODULE,
            action: RoleAction::Edit,
        },
        limited_object: project_of_input(),
        ..Tool::default()
    }
}

pub(super) fn intents() -> Vec<(&'static str, &'static str, &'static str, Vec<(&'static str, z::Schema)>, Value)> {
    vec![
        (
            EDIT,
            "Edit a private Site draft",
            "Apply one atomic batch of canvas changes. Use an element id for target. Set replaces its text or URL with a string. Style takes an object with colour, background, fontSize, lineHeight, padding or radius. Move takes a zero-based sibling index. Send move, remove or duplicate alone. Append takes target page and value {type,props}.",
            vec![("operations", operations())],
            json!({"operations":[{"op":"set","target":"example:headline","value":"Welcome"}]}),
        ),
        (
            COMPONENT,
            "Write a Site component",
            "Create or replace a named React component from its complete JSX source: a default function export with semantic HTML, scoped CSS and named string props, which the owner then edits on the page. It has to work at 390 and 1440 pixels wide and by keyboard, and holds no scripts, outside dependencies, tracking or sends. Set insert to add one to the page with the given props. Replacing a component changes every place that uses it.",
            vec![
                ("name", z::string().min(1).max(120)),
                ("code", z::string().min(1).max(100000)),
                ("insert", z::boolean().optional()),
                ("props", z::unknown().optional()),
            ],
            json!({"name":"Greeting","code":"export default function Greeting(){ return <p>Hello</p> }"}),
        ),
        (
            CHECK,
            "Check a private Site draft",
            "Build the candidate, capture desktop and phone previews and check the page for layout, console, link and form problems. Resolve reported issues before accepting.",
            vec![],
            json!({}),
        ),
        (
            ASK,
            "Ask about a Site change",
            "Pause for a missing business fact or design decision. Include a short question and optional choices.",
            vec![
                ("question", z::string().trim().min(1).max(1000)),
                ("options", z::array(z::string().min(1).max(250)).max(6).optional()),
            ],
            json!({"question":"Which photograph should we use?"}),
        ),
        (
            INSPECT,
            "Inspect a private Site draft",
            "Read the page: its texts and their ids, the theme and what the last check found. With name, also the source of a component made for this Site; built-in sections have none.",
            vec![("name", z::string().min(1).max(120).optional())],
            json!({}),
        ),
    ]
}

pub fn wire(module: Module) -> Module {
    let revision = z::number().int().min(0);
    let scope = [("projectId", ID.clone()), ("workId", ID.clone())];
    let mut versioned = scope.to_vec();
    versioned.push(("expectedRevision", revision.clone()));
    let mut control_input = versioned.clone();
    control_input.extend([
        ("action", z::enumeration(&["accept", "discard", "stop", "steer", "continue", "fix"])),
        ("message", z::string().trim().min(1).max(4000).optional()),
    ]);
    let mut tools = vec![
        record_tool(Tool {
            name: "sites.work.destination",
            title: "Open private Site changes",
            description: "Resolve a Notification to this editor's own Site changes after checking current access.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("resultPage", z::string())]),
            action_class: ActionClass::Read,
            permission: Permission {
                module: MODULE,
                action: RoleAction::Edit,
            },
            examples: vec![json!({"id":EXAMPLE_ID})],
            handler: handler(destination),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.work.describe",
            title: "Open a private Site edit from a Notification",
            description: "For the Notifications mailer only. Resolve the saved page and version for the User who requested this draft, after checking current access.",
            input: z::object([
                ("id", ID.clone()),
                ("userId", ID.clone()),
                ("title", z::string()),
                ("timeZone", z::string()),
                ("clock", z::string()),
            ]),
            output: z::object([
                ("seen", z::boolean()),
                ("title", z::string()),
                ("rows", z::array(z::object([("label", z::string()), ("value", z::string())]))),
                ("page", z::string().nullable()),
                ("lead", z::string().nullable().optional()),
                ("card", z::array(z::any()).optional()),
                ("action", z::string().optional()),
            ]),
            action_class: ActionClass::Read,
            permission: Permission {
                module: MODULE,
                action: RoleAction::Edit,
            },
            principals: vec![PrincipalKind::System],
            examples: vec![json!({"id": EXAMPLE_ID,"userId":EXAMPLE_ID,"title":"Draft ready","timeZone":"UTC","clock":"24h"})],
            handler: handler(describe),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.work.open",
            title: "Start a private Site edit",
            description: "Open a private changeset at the current Site draft version. Leave goal out to use your own tools. A User can supply a goal, a change or a question: the drafting agent works on it in the background until it is done, the money for it runs out or, when given, `rounds` AI answers are used.",
            input: z::object([
                ("projectId", ID.clone()),
                ("pageId", ID.clone()),
                ("expectedVersion", z::number().int().positive()),
                ("target", z::string().max(250).optional()),
                ("goal", z::string().trim().min(1).max(4000).optional()),
                ("rounds", z::number().int().min(1).max(MOST_ROUNDS as f64).optional()),
            ]),
            examples: vec![json!({"projectId":EXAMPLE_ID,"pageId":EXAMPLE_ID,"expectedVersion":1})],
            spends: Some(Spends {
                estimate: Arc::new(estimate),
                reserve: None,
                when_refused: None,
                named: None,
            }),
            handler: handler(open),
            ..write()
        }),
        record_tool(Tool {
            name: "sites.work.events",
            title: "Follow private Site changes",
            description: "Read this editor's current changes by pageId or workId. Pass the last event sequence as after to resume the stream.",
            input: z::object([
                ("projectId", ID.clone()),
                ("pageId", ID.clone().optional()),
                ("workId", ID.clone().optional()),
                ("after", revision.clone().optional()),
            ]),
            output: z::object([("work", z::unknown().nullable()), ("events", z::array(z::unknown()))]),
            examples: vec![json!({"projectId":EXAMPLE_ID,"pageId":EXAMPLE_ID})],
            handler: handler(events),
            ..read()
        }),
        record_tool(Tool {
            name: "sites.work.control",
            title: "Review a private Site edit",
            description: "Stop, steer with a message, continue, retry a check with a fix, discard, or accept a verified private revision as one new Site version. Continue takes the work up again after an answer, a stop or a pause.",
            input: z::object(control_input),
            tables: vec!["sites_work", "sites_work_events", "engine.scheduled_event", "sites_projects", "sites_versions"],
            examples: vec![json!({"projectId":EXAMPLE_ID,"workId":EXAMPLE_ID,"expectedRevision":1,"action":"accept"})],
            includes: DRAWN_WITH.to_vec(),
            handler: handler(control),
            ..write()
        }),
        record_tool(Tool {
            name: STEP,
            title: "Continue a private Site edit",
            description: "Run one scheduled step of a private Site edit and persist its result before resuming.",
            input: due_event(),
            output: z::object([("ok", z::boolean())]),
            tables: vec!["sites_work", "sites_work_events", "engine.scheduled_event"],
            action_class: ActionClass::Irreversible,
            undo: UndoRule::none("Discard the private changes."),
            principals: vec![PrincipalKind::System],
            platform_calls: [&[SETTLE][..], &DRAWN_WITH].concat(),
            permission: Permission {
                module: MODULE,
                action: RoleAction::Edit,
            },
            examples: vec![
                json!({"eventId":EXAMPLE_ID,"type":"sites.work.due","recordKind":KIND,"recordId":EXAMPLE_ID,"data":{"workId":EXAMPLE_ID},"activityId":null,"occurredAt":"2026-11-15T09:00:00.000Z"}),
            ],
            handler: handler(agent::step),
            ..Tool::default()
        }),
    ];
    for (name, title, description, params, mut example) in intents() {
        let mut fields = if name == INSPECT { scope.to_vec() } else { versioned.clone() };
        fields.extend(params);
        example["projectId"] = json!(EXAMPLE_ID);
        example["workId"] = json!(EXAMPLE_ID);
        tools.push(record_tool(if name == INSPECT {
            fields.push(("checkpoint", z::number().int().positive().optional().describe("The seq of an event, to see the draft as it was then.")));
            Tool {
                name,
                title,
                description,
                input: z::object(fields),
                output: z::object([
                    ("work", z::unknown()),
                    ("context", z::unknown()),
                    ("canvas", z::unknown()),
                    ("screens", z::unknown().nullable()),
                ]),
                examples: vec![example],
                includes: DRAWN_WITH.to_vec(),
                handler: handler(inspect),
                ..read()
            }
        } else {
            example["expectedRevision"] = json!(0);
            Tool {
                name,
                title,
                description,
                input: z::object(fields),
                examples: vec![example],
                includes: DRAWN_WITH.to_vec(),
                handler: handler(move |input, ctx| manual(input, ctx, name)),
                ..write()
            }
        }));
    }
    module.tools(tools)
}
