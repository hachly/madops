// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;
use std::time::Duration;

use madops_base::context::{Ctx, OutsideAgain};
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::identity::crypto::sha256_hex;
use madops_base::ids::new_id;
use madops_base::js::{date_parse, encode_uri_component};
use madops_base::record::{EXAMPLE_ID, ID, db_of, invalid, not_found, place_of, record_tool};
use madops_base::seams::networks::str as text;
use madops_base::shared::html::escape_html;
use madops_base::tool::{ActionClass, CopyRule, RoleAction, Tool};
use madops_base::z::{self, Schema};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{ABOUT, Account, Replied, id};
use crate::connections::load;
use crate::hub::Hub;
use crate::provider::{Done, Offered, Refusal, slowed};
use crate::steps::{Ask, Send, Step, filled, make, place_in, read, said, unless_refused};
use crate::tools::{permission, problems};
use crate::{Setup, dates};

pub static PROJECT: Step = Step {
    tool: "basecamp.projects.create",
    made: "basecamp-project",
    event: "integrations.basecamp.project-made",
    verb: "create projects",
    again: Ok(OutsideAgain::ChecksFirst),
};

static TODO: Step = Step {
    tool: "basecamp.todos.create",
    made: "basecamp-todo",
    event: "integrations.basecamp.todo-made",
    verb: "create to-dos",
    again: Ok(OutsideAgain::ChecksFirst),
};

const POLL_MS: u64 = 1_500;
const POLL_SLOWEST_MS: u64 = 5_000;
const POLL_FOR: Duration = Duration::from_secs(90);
const KEY_LASTS_MS: i64 = 50 * 60_000;
const SHOWS_UP_MS: i64 = 60_000;
const BUILDS_FOR_MS: i64 = 600_000;
const CLOCKS_APART_MS: i64 = 120_000;

pub fn tools(setup: &Setup) -> Vec<Tool> {
    let name = || z::string().min(1).max(1000);
    let saved = |max: usize| z::string().max(max).optional();
    let made = |key: &'static str| z::object([(key, z::string()), ("link", z::string()), ("postedAt", z::bounded_offset_instant())]);
    let named: Schema = z::object([("id", z::string()), ("name", z::string())]);
    vec![
        record_tool(Tool {
            name: "basecamp.projects.check",
            title: "Check a saved Basecamp project step",
            description: "Says what is wrong with a Basecamp project saved to be made later (a workflow step), as things are set up now: a template the Sub-account's Basecamp connection does not allow. Merge fields are left to when it runs. Nothing is made.",
            input: z::object([("connectionId", saved(200)), ("template", saved(200)), ("name", saved(4000)), ("description", saved(20_000)), ("startDate", saved(1000)), ("startInDays", dates::days())]),
            output: problems(),
            action_class: ActionClass::Read,
            permission: permission(RoleAction::View),
            copy: CopyRule::not_applicable("A check, not configuration."),
            examples: vec![json!({"connectionId": EXAMPLE_ID, "template": "Client onboarding"})],
            handler: setup.check_of(&PROJECT),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: PROJECT.tool,
            title: "Create a Basecamp project from a template",
            description: "Makes a project from one of the Basecamp templates the Sub-account's connection allows, waits until Basecamp has built it, and answers its link. The template's dates count from the week of startDate (a date, or a moment read in the Sub-account's time zone) or of the day startInDays days from now; without either, today. Run again with the same operation id, it answers what it made and never makes a second project.",
            input: z::object([
                ("connectionId", ID.clone()),
                ("template", z::string().min(1).max(200)),
                ("name", name()),
                ("description", z::string().max(20_000).optional()),
                ("startDate", dates::date()),
                ("startInDays", dates::days()),
            ]),
            output: made("template"),
            tables: vec!["integration_results"],
            action_class: ActionClass::Irreversible,
            permission: permission(RoleAction::Send),
            includes: vec![dates::ZONE_READ],
            copy: CopyRule::not_applicable("A project elsewhere, not configuration."),
            checked_by: Some("basecamp.projects.check"),
            examples: vec![json!({"connectionId": EXAMPLE_ID, "template": "Client onboarding", "name": "Acme onboarding", "startInDays": 3})],
            answer_replay: Some(setup.replay(&PROJECT)),
            handler: setup.bind(|hub, input, ctx| async move {
                let day = match dates::named_day(&ctx, &input, "startDate", "startInDays").await? {
                    Some(day) => day,
                    None => dates::today(&ctx).await?,
                };
                filled(&input, "name", "Give the project a name.")?;
                let send = project(&input, day);
                make(hub, &PROJECT, input, ctx, send).await
            }),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "basecamp.lists.list",
            title: "List a Basecamp project's to-do lists",
            description: "Lists the to-do lists of one Basecamp project the Sub-account's connection allows, to pick where a to-do goes.",
            input: z::object([("connectionId", ID.clone()), ("project", z::string().min(1).max(200))]),
            output: z::object([("lists", z::array(named))]),
            action_class: ActionClass::Read,
            permission: permission(RoleAction::View),
            copy: CopyRule::not_applicable("A read."),
            examples: vec![json!({"connectionId": EXAMPLE_ID, "project": "Acme onboarding"})],
            handler: setup.bind(lists),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "basecamp.todos.check",
            title: "Check a saved Basecamp to-do step",
            description: "Says what is wrong with a Basecamp to-do saved to be made later (a workflow step), as things are set up now: a project the Sub-account's Basecamp connection does not allow. Merge fields are left to when it runs. Nothing is made.",
            input: z::object([
                ("connectionId", saved(200)),
                ("project", saved(200)),
                ("list", saved(200)),
                ("title", saved(4000)),
                ("notes", saved(20_000)),
                ("dueDate", saved(1000)),
                ("dueInDays", dates::days()),
            ]),
            output: problems(),
            action_class: ActionClass::Read,
            permission: permission(RoleAction::View),
            copy: CopyRule::not_applicable("A check, not configuration."),
            examples: vec![json!({"connectionId": EXAMPLE_ID, "project": "Acme onboarding"})],
            handler: setup.check_of(&TODO),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: TODO.tool,
            title: "Create a Basecamp to-do",
            description: "Makes a to-do in a list of one of the Basecamp projects the Sub-account's connection allows, and answers its link. basecamp.lists.list gives the lists. It can carry notes and a due day (dueDate, or dueInDays days from now in the Sub-account's time zone). Run again with the same operation id, it answers what it made and never makes a second to-do.",
            input: z::object([
                ("connectionId", ID.clone()),
                ("project", z::string().min(1).max(200)),
                ("list", z::string().min(1).max(200)),
                ("title", name()),
                ("notes", z::string().max(20_000).optional()),
                ("dueDate", dates::date()),
                ("dueInDays", dates::days()),
            ]),
            output: made("project"),
            tables: vec!["integration_results"],
            action_class: ActionClass::Irreversible,
            permission: permission(RoleAction::Send),
            includes: vec![dates::ZONE_READ],
            copy: CopyRule::not_applicable("A to-do elsewhere, not configuration."),
            checked_by: Some("basecamp.todos.check"),
            examples: vec![json!({"connectionId": EXAMPLE_ID, "project": "Acme onboarding", "list": "1069480012", "title": "Call Ada", "dueInDays": 1})],
            answer_replay: Some(setup.replay(&TODO)),
            handler: setup.bind(|hub, input, ctx| async move {
                let due = dates::named_day(&ctx, &input, "dueDate", "dueInDays").await?;
                filled(&input, "title", "Give the to-do a title.")?;
                let send = todo(&input, due);
                make(hub, &TODO, input, ctx, send).await
            }),
            ..Tool::default()
        }),
    ]
}

fn link(row: &Value) -> Option<String> {
    text(&row["app_url"]).filter(|link| link.starts_with("https://")).map(str::to_owned)
}

fn account(ask: &Ask) -> Account<'_> {
    Account { hub: &ask.hub, token: &ask.token, id: &ask.workspace }
}

#[derive(Serialize, Deserialize)]
struct Asked {
    key: String,
    person: Option<String>,
    first: i64,
    last: i64,
    what: String,
    body: String,
    kept: bool,
    started: Option<String>,
}

struct Making<'a> {
    path: String,
    body: Value,
    before: String,
    in_place: bool,
    shows_in: Vec<String>,
    named: (&'static str, &'a str),
    due: Option<&'a str>,
}

enum Sent {
    Answered(Value),
    Found(String),
}

fn refused<T>(refusal: Refusal) -> Result<Result<T, Done>, Error> {
    if refusal.dead_token() { Ok(Err(Done::TokenRefused)) } else { Err(refusal.of_step(ABOUT.name)) }
}

fn gone(refusal: Refusal) -> Done {
    Done::PlaceLost { why: format!("Basecamp says: {}. Check in Basecamp that the template is there and that whoever connected Basecamp can use it, or pick another.", refusal.message.trim_end_matches('.')) }
}

fn once_more(seconds: f64) -> Error {
    ToolError::new(ErrorCode::Internal, "Basecamp did not say whether it was made, so we look for it once more before making it again.").with_retry_after_seconds(seconds).into()
}

async fn send_once(ask: &Ask, asked: Option<Asked>, making: Making<'_>, check: impl Fn(&Replied) -> Result<(), Error>) -> Result<Result<Sent, Done>, Error> {
    let (now, account) = (ask.hub.now(), account(ask));
    let what = sha256_hex(&format!("{} {}", making.path, making.named.1));
    let mut same = None;
    if let Some(earlier) = asked.as_ref() {
        if earlier.kept && earlier.person == ask.person && now - earlier.first < KEY_LASTS_MS {
            same = Some(earlier);
        } else {
            match unconfirmed(ask, &making, earlier).await? {
                Ok(Some(link)) => return Ok(Ok(Sent::Found(link))),
                Ok(None) if now - earlier.last < SHOWS_UP_MS => return Err(once_more(20.0)),
                Ok(None) => {}
                Err(refusal) => return refused(refusal),
            }
        }
    }
    let kept = match account.get(&making.before).await? {
        Ok(target) => {
            check(&target)?;
            target.keeps_keys
        }
        Err(refusal) if making.in_place && asked.is_none() && refusal.closed() => return Ok(Err(gone(refusal))),
        Err(refusal) => return refused(refusal),
    };
    if let Some(earlier) = same.filter(|_| !kept) {
        ask.notes.write(&json!({"key": earlier.key, "person": earlier.person, "first": earlier.first, "last": earlier.last, "what": earlier.what, "body": earlier.body, "kept": false, "started": null})).await?;
        return Err(once_more(20.0));
    }
    let sending = Asked {
        key: same.map_or_else(new_id, |earlier| earlier.key.clone()),
        person: ask.person.clone(),
        first: same.map_or(now, |earlier| earlier.first),
        last: now,
        what: what.clone(),
        body: same.map_or_else(|| making.body.to_string(), |earlier| earlier.body.clone()),
        kept,
        started: None,
    };
    ask.notes.write(&serde_json::to_value(&sending)?).await?;
    let answer = account.create(&making.path, serde_json::from_str(&sending.body)?, &sending.key).await;
    if answer.as_ref().is_err_and(slowed) {
        ask.notes.put_back(asked.as_ref()).await?;
    }
    let refusal = match answer? {
        Ok(answer) => return Ok(Ok(Sent::Answered(answer.body))),
        Err(refusal) => refusal,
    };
    match refusal.message.as_str() {
        "idempotency_in_progress" => Err(once_more(5.0)),
        "idempotency_outcome_unknown" | "idempotency_key_expired" | "idempotency_key_reused" => {
            let unsure = Asked { kept: false, ..sending };
            ask.notes.write(&serde_json::to_value(&unsure)?).await?;
            Err(once_more(20.0))
        }
        _ => {
            ask.notes.put_back(asked.as_ref()).await?;
            refused(refusal)
        }
    }
}

async fn unconfirmed(ask: &Ask, making: &Making<'_>, earlier: &Asked) -> Result<Result<Option<String>, Refusal>, Error> {
    let (since, until) = (earlier.first - CLOCKS_APART_MS, earlier.last + BUILDS_FOR_MS);
    let made_at = |row: &Value| row["created_at"].as_str().and_then(date_parse);
    let (field, name) = making.named;
    let due = making.due.map(|_| serde_json::from_str::<Value>(&earlier.body).map(|body| body["due_on"].clone())).transpose()?;
    let ours = |row: &Value| {
        made_at(row).is_some_and(|at| (since..=until).contains(&at)) && text(&row[field]) == Some(name) && due.as_ref().is_none_or(|due| row["due_on"] == *due)
    };
    let newest_first = making.path.starts_with("/templates/");
    let (mut rows, mut more) = (Vec::new(), false);
    for list in &making.shows_in {
        match account(ask).list(list, |rows| !newest_first || rows.last().and_then(made_at).is_none_or(|at| at >= since)).await? {
            Ok((found, left)) => {
                rows.extend(found);
                more |= left;
            }
            Err(refusal) => return Ok(Err(refusal)),
        }
    }
    for row in rows.iter().filter(|row| ours(row)) {
        if let (Some(id), Some(link)) = (id(row), link(row)) {
            if in_doubt(ask, &earlier.what).await? {
                return Err(once_more(20.0));
            }
            if ask.notes.claim(&id).await? {
                return Ok(Ok(Some(link)));
            }
        }
    }
    if more {
        let why = format!("Basecamp did not say whether it made \"{name}\", and there is too much there for us to look through. See whether it is there in Basecamp, and make it there if it is not.");
        return Err(ToolError::invalid(why).setup_problem().into());
    }
    Ok(Ok(None))
}

async fn in_doubt(ask: &Ask, what: &str) -> Result<bool, Error> {
    let now = ask.hub.now();
    let others = ask.notes.unclaimed(what, now - BUILDS_FOR_MS).await?;
    Ok(others.into_iter().filter_map(|note| serde_json::from_value::<Asked>(note).ok()).any(|other| other.started.is_some() || now - other.last < SHOWS_UP_MS))
}

struct Wanted {
    name: String,
    body: Value,
}

fn project(input: &Value, day: String) -> Send {
    let name = said(input, "name").unwrap_or_default();
    let mut project = json!({"name": name, "start_date": day});
    if let Some(description) = said(input, "description") {
        project["description"] = description.into();
    }
    let wanted = Arc::new(Wanted { name, body: json!({"project": project}) });
    Arc::new(move |ask| {
        let wanted = wanted.clone();
        Box::pin(async move { make_project(&ask, &wanted).await })
    })
}

async fn make_project(ask: &Ask, wanted: &Wanted) -> Result<Done, Error> {
    let template = format!("/templates/{}", encode_uri_component(&ask.place));
    let asked: Option<Asked> = ask.notes.read().await?.and_then(|note| serde_json::from_value(note).ok());
    let making = Making {
        path: format!("{template}/project_constructions.json"),
        body: wanted.body.clone(),
        before: format!("{template}.json"),
        in_place: true,
        shows_in: vec!["/projects.json".into(), "/projects.json?status=archived".into()],
        named: ("name", &wanted.name),
        due: None,
    };
    if let Some((earlier, started)) = asked.as_ref().and_then(|asked| Some((asked, asked.started.as_ref()?))) {
        let refusal = match built(ask, &template, started).await? {
            Ok(done) => return Ok(done),
            Err(refusal) => refusal,
        };
        return match unconfirmed(ask, &making, earlier).await? {
            Ok(Some(link)) => Ok(Done::Made { link }),
            Ok(None) => Err(refusal.of_step(ABOUT.name)),
            Err(refusal) => refused(refusal).map(|done: Result<Done, Done>| done.unwrap_or_else(|done| done)),
        };
    }
    let started = match send_once(ask, asked, making, |_| Ok(())).await? {
        Ok(Sent::Answered(started)) => id(&started).ok_or_else(|| Error::other("Basecamp started a project without naming its making."))?,
        Ok(Sent::Found(link)) => return Ok(Done::Made { link }),
        Err(done) => return Ok(done),
    };
    if let Some(mut noted) = ask.notes.read().await?.and_then(|note| serde_json::from_value::<Asked>(note).ok()) {
        noted.started = Some(started.clone());
        ask.notes.write(&serde_json::to_value(&noted)?).await?;
    }
    built(ask, &template, &started).await?.or_else(|refusal| Err(refusal.of_step(ABOUT.name)))
}

async fn built(ask: &Ask, template: &str, started: &str) -> Result<Result<Done, Refusal>, Error> {
    let until = tokio::time::Instant::now() + POLL_FOR;
    let mut every = POLL_MS;
    let path = format!("{template}/project_constructions/{}.json", encode_uri_component(started));
    loop {
        let state = match account(ask).get(&path).await? {
            Ok(state) => state.body,
            Err(refusal) if refusal.dead_token() => return Ok(Ok(Done::TokenRefused)),
            Err(refusal) if refusal.closed() => return Ok(Err(refusal)),
            Err(refusal) => return Err(refusal.of_step(ABOUT.name)),
        };
        if state["status"] == json!("completed") {
            let link = link(&state["project"]).ok_or_else(|| Error::other("Basecamp built a project without its link."))?;
            if let Some(id) = id(&state["project"]) {
                ask.notes.claim(&id).await?;
            }
            return Ok(Ok(Done::Made { link }));
        }
        if tokio::time::Instant::now() >= until {
            return Err(ToolError::new(ErrorCode::Internal, "Basecamp is still building the project; we keep waiting for it.").with_retry_after_seconds(30.0).into());
        }
        tokio::time::sleep(Duration::from_millis(every)).await;
        every = (every + POLL_MS).min(POLL_SLOWEST_MS);
    }
}

fn todo(input: &Value, due: Option<String>) -> Send {
    let name = said(input, "title").unwrap_or_default();
    let list = input["list"].as_str().unwrap_or_default().to_owned();
    let mut body = json!({"content": name});
    if let Some(notes) = said(input, "notes") {
        body["description"] = format!("<div>{}</div>", escape_html(&notes).replace("\r\n", "\n").replace('\n', "<br>")).into();
    }
    if let Some(due) = due {
        body["due_on"] = due.into();
    }
    let wanted = Arc::new(Wanted { name, body });
    Arc::new(move |ask| {
        let (wanted, list) = (wanted.clone(), list.clone());
        Box::pin(async move { make_todo(&ask, &wanted, &list).await })
    })
}

async fn make_todo(ask: &Ask, wanted: &Wanted, list: &str) -> Result<Done, Error> {
    let list = format!("/todolists/{}", encode_uri_component(list));
    let making = Making {
        path: format!("{list}/todos.json"),
        body: wanted.body.clone(),
        before: format!("{list}.json"),
        in_place: false,
        shows_in: ["", "?completed=true", "?status=archived"].iter().map(|which| format!("{list}/todos.json{which}")).collect(),
        named: ("content", &wanted.name),
        due: wanted.body["due_on"].as_str(),
    };
    let asked = ask.notes.read().await?.and_then(|note| serde_json::from_value(note).ok());
    let in_project = |found: &Replied| {
        if id(&found.body["bucket"]).as_deref() == Some(ask.place.as_str()) { Ok(()) } else { Err(invalid("list", "This to-do list is not in the chosen project.").into()) }
    };
    match send_once(ask, asked, making, in_project).await? {
        Ok(Sent::Answered(todo)) => {
            if let Some(id) = id(&todo) {
                ask.notes.claim(&id).await?;
            }
            Ok(Done::Made { link: link(&todo).ok_or_else(|| Error::other("Basecamp made a to-do without its link."))? })
        }
        Ok(Sent::Found(link)) => Ok(Done::Made { link }),
        Err(done) => Ok(done),
    }
}

async fn lists(hub: Arc<Hub>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let row = load(db_of(&ctx)?, &hub, &place_of(&ctx.tenant)?, input["connectionId"].as_str().unwrap_or_default(), false).await?.ok_or_else(not_found)?;
    let project = place_in(&row, input["project"].as_str().unwrap_or_default()).map_err(|problem| invalid("project", problem))?.there().to_owned();
    let workspace = row.string("workspace");
    let lists: Vec<Offered> = read(&hub, &ctx, &row, "list its to-do lists", move |hub, tokens| {
        let (project, workspace) = (project.clone(), workspace.clone());
        async move {
            let found = lists_of(&Account { hub: &hub, token: &tokens.access, id: &workspace }, &project).await;
            unless_refused(&hub, &tokens, found).await
        }
    })
    .await?;
    Ok(json!({"lists": lists}))
}

async fn lists_of(account: &Account<'_>, project: &str) -> Result<Vec<Offered>, Error> {
    let found = account.get(&format!("/projects/{}.json", encode_uri_component(project))).await?.map_err(|refusal| refusal.of_read(ABOUT.name))?.body;
    let sets = found["dock"].as_array().into_iter().flatten().filter(|tool| tool["name"] == json!("todoset") && tool["enabled"] == json!(true));
    let mut lists = Vec::new();
    for set in sets.filter_map(id) {
        lists.extend(account.named(&format!("/todosets/{set}/todolists.json")).await?.0);
    }
    Ok(lists)
}
