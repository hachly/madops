// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;
use std::time::Duration;

use madops_base::context::OutsideAgain;
use madops_base::error::{Error, ErrorCode, ToolError};
use madops_base::identity::crypto::sha256_hex;
use madops_base::js::{date_parse, encode_uri_component};
use madops_base::record::{EXAMPLE_ID, ID, record_tool};
use madops_base::seams::networks::{Method, str as text};
use madops_base::tool::{ActionClass, CopyRule, RoleAction, Tool};
use madops_base::z::{self, Schema};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{ABOUT, call, gid, list};
use crate::provider::{Done, Refusal, slowed};
use crate::steps::{Ask, Send, Step, filled, make, said};
use crate::tools::{permission, problems};
use crate::{Setup, dates};

pub static PROJECT: Step = Step {
    tool: "asana.projects.create",
    made: "asana-project",
    event: "integrations.asana.project-made",
    verb: "create projects",
    again: Ok(OutsideAgain::ChecksFirst),
};

static TASK: Step =
    Step { tool: "asana.tasks.create", made: "asana-task", event: "integrations.asana.task-made", verb: "create tasks", again: Ok(OutsideAgain::ChecksFirst) };

const START_DATE: &str = "1";
const POLL_MS: u64 = 1_000;
const POLL_SLOWEST_MS: u64 = 5_000;
const POLL_FOR: Duration = Duration::from_secs(90);
const SHOWS_UP_MS: i64 = 60_000;
const BUILDS_FOR_MS: i64 = 600_000;
const CLOCKS_APART_MS: i64 = 120_000;
const LOOK_PAGES: usize = 30;

fn made(key: &'static str) -> Schema {
    z::object([(key, z::string()), ("link", z::string()), ("postedAt", z::bounded_offset_instant())])
}

pub fn tools(setup: &Setup) -> Vec<Tool> {
    let name = || z::string().min(1).max(1000);
    let saved = |max: usize| z::string().max(max).optional();
    vec![
        record_tool(Tool {
            name: "asana.projects.check",
            title: "Check a saved Asana project step",
            description: "Says what is wrong with an Asana project saved to be made later (a workflow step), as things are set up now: a template or team the Sub-account's Asana connection does not allow. Merge fields are left to when it runs. Nothing is made.",
            input: z::object([("connectionId", saved(200)), ("template", saved(200)), ("team", saved(200)), ("name", saved(4000)), ("startDate", saved(1000)), ("startInDays", dates::days())]),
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
            title: "Create an Asana project from a template",
            description: "Makes a project from one of the Asana templates the Sub-account's connection allows, waits until Asana has built it, and answers its link. It goes to the template's own team unless you name one. When the template asks for a date, it gets startDate (a date, or a moment read in the Sub-account's time zone) or the day startInDays days from now; without either, today. Run again with the same operation id, it finds what it made and never makes a second project.",
            input: z::object([
                ("connectionId", ID.clone()),
                ("template", z::string().min(1).max(200)),
                ("team", z::string().min(1).max(200).optional()),
                ("name", name()),
                ("startDate", dates::date()),
                ("startInDays", dates::days()),
            ]),
            output: made("template"),
            tables: vec!["integration_results"],
            action_class: ActionClass::Irreversible,
            permission: permission(RoleAction::Send),
            includes: vec![dates::ZONE_READ],
            copy: CopyRule::not_applicable("A project elsewhere, not configuration."),
            checked_by: Some("asana.projects.check"),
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
            name: "asana.tasks.check",
            title: "Check a saved Asana task step",
            description: "Says what is wrong with an Asana task saved to be made later (a workflow step), as things are set up now: a project the Sub-account's Asana connection does not allow. Merge fields are left to when it runs. Nothing is made.",
            input: z::object([
                ("connectionId", saved(200)),
                ("project", saved(200)),
                ("title", saved(4000)),
                ("notes", saved(20_000)),
                ("dueDate", saved(1000)),
                ("dueInDays", dates::days()),
                ("assignee", saved(1000)),
            ]),
            output: problems(),
            action_class: ActionClass::Read,
            permission: permission(RoleAction::View),
            copy: CopyRule::not_applicable("A check, not configuration."),
            examples: vec![json!({"connectionId": EXAMPLE_ID, "project": "Acme onboarding"})],
            handler: setup.check_of(&TASK),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: TASK.tool,
            title: "Create an Asana task",
            description: "Makes a task in one of the Asana projects the Sub-account's connection allows, and answers its link. It can carry notes, a due day (dueDate, or dueInDays days from now in the Sub-account's time zone) and an assignee, by the email address they use in Asana. Run again with the same operation id, it finds what it made and never makes a second task.",
            input: z::object([
                ("connectionId", ID.clone()),
                ("project", z::string().min(1).max(200)),
                ("title", name()),
                ("notes", z::string().max(20_000).optional()),
                ("dueDate", dates::date()),
                ("dueInDays", dates::days()),
                ("assignee", z::string().max(320).optional()),
            ]),
            output: made("project"),
            tables: vec!["integration_results"],
            action_class: ActionClass::Irreversible,
            permission: permission(RoleAction::Send),
            includes: vec![dates::ZONE_READ],
            copy: CopyRule::not_applicable("A task elsewhere, not configuration."),
            checked_by: Some("asana.tasks.check"),
            examples: vec![json!({"connectionId": EXAMPLE_ID, "project": "Acme onboarding", "title": "Call Ada", "dueInDays": 1})],
            answer_replay: Some(setup.replay(&TASK)),
            handler: setup.bind(|hub, input, ctx| async move {
                let due = dates::named_day(&ctx, &input, "dueDate", "dueInDays").await?;
                filled(&input, "title", "Give the task a title.")?;
                let send = task(&input, due);
                make(hub, &TASK, input, ctx, send).await
            }),
            ..Tool::default()
        }),
    ]
}

fn refused(refusal: Refusal) -> Error {
    refusal.of_step(ABOUT.name)
}

fn gone(what: &str, refusal: Refusal) -> Done {
    Done::PlaceLost { why: format!("Asana says: {}. Check in Asana that the {what} is there and that whoever connected Asana can use it, or pick another.", refusal.message.trim_end_matches('.')) }
}

fn link(row: &Value) -> Option<String> {
    text(&row["permalink_url"]).filter(|link| link.starts_with("https://")).map(str::to_owned)
}

struct Wanted {
    name: String,
    day: String,
}

#[derive(Serialize, Deserialize)]
struct Asked {
    first: i64,
    last: i64,
    team: String,
    what: String,
    job: Option<String>,
}

fn not_sure() -> Error {
    let wait = ToolError::new(ErrorCode::Internal, "Asana did not say whether it made the project, so we look for it once more before making it again.");
    wait.with_retry_after_seconds(20.0).into()
}

fn project(input: &Value, day: String) -> Send {
    let wanted = Arc::new(Wanted {
        name: said(input, "name").unwrap_or_default(),
        day,
    });
    Arc::new(move |ask| {
        let wanted = wanted.clone();
        Box::pin(async move { make_project(&ask, &wanted).await })
    })
}

async fn make_project(ask: &Ask, wanted: &Wanted) -> Result<Done, Error> {
    let now = ask.hub.now();
    let asked: Option<Asked> = ask.notes.read().await?.and_then(|note| serde_json::from_value(note).ok());
    if let Some(building) = asked.as_ref().filter(|asked| asked.job.is_some()) {
        return built(ask, building).await;
    }
    if let Some(earlier) = &asked {
        match unconfirmed(ask, wanted, earlier).await? {
            Ok(Some(link)) => return Ok(Done::Made { link }),
            Ok(None) if now - earlier.last < SHOWS_UP_MS => return Err(not_sure()),
            Ok(None) => {}
            Err(refusal) if refusal.dead_token() => return Ok(Done::TokenRefused),
            Err(refusal) => return Err(refused(refusal)),
        }
    }
    let path = format!("/project_templates/{}?opt_fields=team,requested_dates", encode_uri_component(&ask.place));
    let template = match call(&ask.hub, &ask.token, Method::Get, &path, None).await? {
        Ok(found) => found["data"].clone(),
        Err(refusal) if refusal.dead_token() => return Ok(Done::TokenRefused),
        Err(refusal) if refusal.closed() && asked.is_none() => return Ok(gone("template", refusal)),
        Err(refusal) => return Err(refused(refusal)),
    };
    let team = ask.also.get("team").cloned().or_else(|| gid(&template["team"])).ok_or_else(|| ToolError::invalid("This Asana template belongs to no team, so pick the team its projects go to."))?;
    let mut data = json!({"name": wanted.name, "team": team, "is_strict": false});
    let dates: Vec<_> = template["requested_dates"].as_array().into_iter().flatten().filter_map(gid).collect();
    if let Some(date) = dates.iter().find(|date| *date == START_DATE).or(dates.first()) {
        data["requested_dates"] = json!([{"gid": date, "value": wanted.day}]);
    }
    let what = sha256_hex(&format!("{} {team} {}", ask.place, wanted.name));
    let mut noted = Asked { first: asked.as_ref().map_or(now, |asked| asked.first), last: now, team, what, job: None };
    ask.notes.write(&serde_json::to_value(&noted)?).await?;
    let path = format!("/project_templates/{}/instantiateProject", encode_uri_component(&ask.place));
    let answer = call(&ask.hub, &ask.token, Method::Post, &path, Some(data)).await;
    if answer.as_ref().is_err_and(slowed) {
        ask.notes.put_back(asked.as_ref()).await?;
    }
    let started = match answer? {
        Ok(started) => started["data"].clone(),
        Err(refusal) => {
            ask.notes.put_back(asked.as_ref()).await?;
            return if refusal.dead_token() { Ok(Done::TokenRefused) } else { Err(refused(refusal)) };
        }
    };
    noted.job = Some(gid(&started).ok_or_else(|| Error::other("Asana started a project without naming its job."))?);
    ask.notes.write(&serde_json::to_value(&noted)?).await?;
    if let Some(project) = gid(&started["new_project"]) {
        ask.notes.claim(&project).await?;
    }
    built(ask, &noted).await
}

async fn built(ask: &Ask, noted: &Asked) -> Result<Done, Error> {
    let until = tokio::time::Instant::now() + POLL_FOR;
    let mut every = POLL_MS;
    let path = format!("/jobs/{}?opt_fields=status,new_project.name,new_project.permalink_url", encode_uri_component(noted.job.as_deref().unwrap_or_default()));
    loop {
        let state = match call(&ask.hub, &ask.token, Method::Get, &path, None).await? {
            Ok(state) => state["data"].clone(),
            Err(refusal) if refusal.dead_token() => return Ok(Done::TokenRefused),
            Err(refusal) => return Err(refused(refusal)),
        };
        match state["status"].as_str() {
            Some("succeeded") => {
                let project = &state["new_project"];
                let id = gid(project).ok_or_else(|| Error::other("Asana built a project without naming it."))?;
                ask.notes.claim(&id).await?;
                return Ok(Done::Made { link: link(project).unwrap_or_else(|| format!("https://app.asana.com/0/{}/list", encode_uri_component(&id))) });
            }
            Some("failed") => {
                ask.notes.forget().await?;
                let why = text(&state["error"]["message"]).or_else(|| text(&state["errors"][0]["message"])).map(|why| format!(": {why}")).unwrap_or_default();
                return Err(ToolError::invalid(format!("Asana could not build the project from this template{why}. Try the template in Asana, then retry this step.")).setup_problem().into());
            }
            _ if tokio::time::Instant::now() >= until => {
                return Err(ToolError::new(ErrorCode::Internal, "Asana is still building the project; we keep waiting for it.").with_retry_after_seconds(30.0).into());
            }
            _ => tokio::time::sleep(Duration::from_millis(every)).await,
        }
        every = (every + POLL_MS).min(POLL_SLOWEST_MS);
    }
}

async fn unconfirmed(ask: &Ask, wanted: &Wanted, earlier: &Asked) -> Result<Result<Option<String>, Refusal>, Error> {
    let team = encode_uri_component(&earlier.team);
    let (rows, more) = match list(&ask.hub, &ask.token, &format!("/teams/{team}/projects?opt_fields=name,created_at,permalink_url,created_from_template"), LOOK_PAGES).await? {
        Ok(found) => found,
        Err(refusal) => return Ok(Err(refusal)),
    };
    for row in &rows {
        let then = row["created_at"].as_str().and_then(date_parse).is_some_and(|at| (earlier.first - CLOCKS_APART_MS..=earlier.last + BUILDS_FOR_MS).contains(&at));
        if then
            && text(&row["name"]) == Some(wanted.name.as_str())
            && gid(&row["created_from_template"]).as_deref() == Some(ask.place.as_str())
            && let (Some(id), Some(link)) = (gid(row), link(row))
        {
            if in_doubt(ask, earlier).await? {
                return Err(not_sure());
            }
            if ask.notes.claim(&id).await? {
                return Ok(Ok(Some(link)));
            }
        }
    }
    if more {
        let why = format!("Asana did not say whether it made the project \"{}\", and its team has too many projects for us to look through. See whether it is there in Asana, and make it there if it is not.", wanted.name);
        return Err(ToolError::invalid(why).setup_problem().into());
    }
    Ok(Ok(None))
}

async fn in_doubt(ask: &Ask, earlier: &Asked) -> Result<bool, Error> {
    let now = ask.hub.now();
    let others = ask.notes.unclaimed(&earlier.what, now - BUILDS_FOR_MS).await?;
    Ok(others.into_iter().filter_map(|note| serde_json::from_value::<Asked>(note).ok()).any(|other| other.job.is_some() || now - other.last < SHOWS_UP_MS))
}

fn task(input: &Value, due: Option<String>) -> Send {
    let (title, notes, assignee) = (said(input, "title"), said(input, "notes"), said(input, "assignee"));
    let mut data = json!({"name": title});
    for (field, value) in [("notes", notes), ("due_on", due), ("assignee", assignee)] {
        if let Some(value) = value {
            data[field] = json!(value);
        }
    }
    Arc::new(move |ask| {
        let data = data.clone();
        Box::pin(async move { make_task(&ask, data).await })
    })
}

async fn make_task(ask: &Ask, mut data: Value) -> Result<Done, Error> {
    let found = call(&ask.hub, &ask.token, Method::Get, &format!("/tasks/external:{}?opt_fields=permalink_url", ask.key), None).await?;
    let task = match found {
        Ok(task) => task,
        Err(refusal) if refusal.dead_token() => return Ok(Done::TokenRefused),
        Err(refusal) if !refusal.missing() => return Err(refused(refusal)),
        Err(_) => {
            data["projects"] = json!([ask.place]);
            data["external"] = json!({"gid": ask.key});
            let assigned = !data["assignee"].is_null();
            match call(&ask.hub, &ask.token, Method::Post, "/tasks?opt_fields=permalink_url", Some(data)).await? {
                Ok(task) => task,
                Err(refusal) if refusal.dead_token() => return Ok(Done::TokenRefused),
                Err(refusal) if refusal.closed() && !assigned => return Ok(gone("project", refusal)),
                Err(refusal) => return Err(refused(refusal)),
            }
        }
    };
    let task = &task["data"];
    let id = gid(task).ok_or_else(|| Error::other("Asana made a task without naming it."))?;
    Ok(Done::Made { link: link(task).unwrap_or_else(|| format!("https://app.asana.com/0/0/{}", encode_uri_component(&id))) })
}
