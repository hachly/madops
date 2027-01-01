// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::context::{CallResult, Ctx, OutsideAgain};
use madops_base::error::{Error, ToolError};
use madops_base::identity::crypto::sha256_hex;
use madops_base::js::date_parse;
use madops_base::json::{JsonObject, iso_ms, parse_instant_ms};
use madops_base::kit::{Algorithm, Encoding, app_link};
use madops_base::record::{EXAMPLE_ID, ID, Place, RECORD_ID, db_of, invalid, merge_text, not_found, place_of, record_tool};
use madops_base::seams::networks::{Answer, Call, Method, str as text};
use madops_base::tool::{ActionClass, CopyRule, IngressRequest, RoleAction, Tool};
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::Setup;
use crate::connections::{load, tokens_of};
use crate::follow::{self, Follower};
use crate::hub::Hub;
use crate::provider::{
    About, Approval, Chosen, ClientAuth, Done, Events, Followed, Grant, News, Offered, Places, Provider, Settings, Signed, Thing, Told, TokenOf, Tokens, bearer,
    slow_down,
};
use crate::steps::{Ask, Send, Step, make_for, place_in};
use crate::tools::{permission, problems};

const API: &str = "https://api.linear.app/graphql";
const REVOKE: &str = "https://api.linear.app/oauth/revoke";
const SIGNED_WITHIN_MS: i64 = 60_000;
const ISSUE: &str = "id identifier url updatedAt trashed state { id name type }";
const PRIORITIES: [&str; 5] = ["none", "urgent", "high", "medium", "low"];
const PAGES: usize = 20;

static ABOUT: About = About {
    id: "linear",
    name: "Linear",
    settings: Settings {
        client_id: "MADOS_LINEAR_CLIENT_ID",
        client_secret: "MADOS_LINEAR_CLIENT_SECRET",
        signing_secret: Some("MADOS_LINEAR_SIGNING_SECRET"),
    },
    approval: Approval {
        url: "https://linear.app/oauth/authorize",
        scopes: "read,issues:create",
        also: &[("response_type", "code"), ("actor", "app"), ("prompt", "consent")],
    },
    token_url: "https://api.linear.app/oauth/token",
    client_auth: ClientAuth::Form,
    hosts: &["api.linear.app"],
    token_of: TokenOf::Workspace,
    places: Places { key: "team", field: "teams", one: "team", many: "teams", chosen: Chosen::Afterwards, name: team, example: &["Engineering"] },
    events: Some(Events {
        signed: Signed { header: "linear-signature", prefix: "", timestamp: None, text: |_, body| body.to_owned(), algorithm: Algorithm::Sha256, encoding: Encoding::Hex },
        input: event,
        says: "A change of an issue made for a Ticket here updates its number, link and status on the Ticket, and a new status starts the workflows that start on it. Any other issue changes nothing.",
        example: || json!({"type": "Issue", "action": "update", "organizationId": "example", "createdAt": "2026-01-05T10:00:00.000Z", "webhookTimestamp": 1_767_607_200_000_i64, "data": {"id": EXAMPLE_ID, "updatedAt": "2026-01-05T10:00:00.000Z", "identifier": "ENG-12", "state": {"id": EXAMPLE_ID, "name": "Done", "type": "completed"}}}),
    }),
};

static CREATE: Step = Step {
    tool: "linear.issues.create",
    made: "linear-issue",
    event: "integrations.linear.created",
    verb: "create issues",
    again: Ok(OutsideAgain::KeptAnswers),
};

fn team() -> Schema {
    z::string().min(1).max(200)
}

fn event() -> Schema {
    z::loose_object([
        ("type", z::string()),
        ("action", z::string()),
        ("organizationId", z::string().min(1).max(200).optional()),
        ("createdAt", z::string().max(40).optional()),
        ("webhookTimestamp", z::number().optional()),
        ("data", z::loose_object([("id", z::string().max(200).optional()), ("updatedAt", z::string().max(40).optional())]).optional()),
    ])
}

enum Refusal {
    Token,
    Request(String),
}

impl Refusal {
    fn error(self) -> Error {
        match self {
            Self::Token => Error::other("Linear no longer takes our token."),
            Self::Request(why) => Error::other(format!("Linear refused our request: {why}")),
        }
    }
}

fn read(answer: &Answer) -> Result<Result<Value, Refusal>, Error> {
    if answer.status == 429 {
        return Err(slow_down(ABOUT.name, answer));
    }
    let mut body = answer.json();
    let codes: Vec<&str> = body["errors"].as_array().into_iter().flatten().filter_map(|error| error["extensions"]["code"].as_str()).collect();
    if codes.contains(&"RATELIMITED") {
        return Err(slow_down(ABOUT.name, answer));
    }
    if answer.status == 401 || codes.contains(&"AUTHENTICATION_ERROR") {
        return Ok(Err(Refusal::Token));
    }
    if let Some(error) = body["errors"].as_array().and_then(|errors| errors.first()).filter(|_| answer.status < 500) {
        let why = text(&error["extensions"]["userPresentableMessage"]).or(text(&error["message"])).unwrap_or("no reason given");
        return Ok(Err(Refusal::Request(why.chars().take(300).collect())));
    }
    if answer.status != 200 || !body["data"].is_object() {
        return Err(Error::other(format!("Linear answered HTTP {} without its answer.", answer.status)));
    }
    Ok(Ok(body["data"].take()))
}

async fn ask(hub: &Hub, token: &str, query: &str, variables: Value) -> Result<Result<Value, Refusal>, Error> {
    let mut call = bearer(Call::new(Method::Post, API), token);
    call.json = Some(json!({"query": query, "variables": variables}));
    read(&hub.call(call).await?)
}

async fn every(hub: &Hub, token: &str, query: &str, list: &str, mut variables: Value) -> Result<Result<(Value, Vec<Value>), Refusal>, Error> {
    let mut found = Vec::new();
    let mut first = Value::Null;
    for _ in 0..PAGES {
        let mut page = match ask(hub, token, query, variables.clone()).await? {
            Ok(page) => page,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let mut listed = page[list].take();
        if first.is_null() {
            first = page;
        }
        if let Value::Array(nodes) = listed["nodes"].take() {
            found.extend(nodes);
        }
        if listed["pageInfo"]["hasNextPage"] != true {
            break;
        }
        variables["after"] = listed["pageInfo"]["endCursor"].take();
    }
    Ok(Ok((first, found)))
}

fn by_name(teams: &[Value]) -> Vec<Offered> {
    let named: Vec<_> = teams.iter().filter_map(|team| Some((text(&team["name"])?, text(&team["key"])?, text(&team["id"])?))).collect();
    named
        .iter()
        .map(|&(name, key, id)| {
            let shared = named.iter().filter(|other| other.0 == name).count() > 1;
            Offered { name: if shared { format!("{name} ({key})") } else { name.to_owned() }, id: Some(id.to_owned()) }
        })
        .collect()
}

fn thing(issue: &Value) -> Option<Thing> {
    let state = &issue["state"];
    Some(Thing {
        id: text(&issue["id"])?.to_owned(),
        number: text(&issue["identifier"])?.to_owned(),
        link: text(&issue["url"]).filter(|url| url.starts_with("https://"))?.to_owned(),
        state_id: text(&state["id"])?.to_owned(),
        state: text(&state["name"])?.to_owned(),
        state_kind: text(&state["type"])?.to_owned(),
        at: instant(&issue["updatedAt"])?,
    })
}

fn instant(value: &Value) -> Option<String> {
    Some(iso_ms(date_parse(value.as_str()?)?))
}

pub struct Linear;

#[async_trait]
impl Provider for Linear {
    fn about(&self) -> &'static About {
        &ABOUT
    }

    async fn workspace(&self, hub: &Hub, _answer: &Value, tokens: Tokens) -> Result<Grant, Error> {
        let query = "query($after: String) { organization { id name } viewer { id } teams(first: 100, after: $after) { nodes { id name key } pageInfo { hasNextPage endCursor } } }";
        let (about, teams) = every(hub, &tokens.access, query, "teams", json!({})).await?.map_err(Refusal::error)?;
        let organization = &about["organization"];
        let workspace = text(&organization["id"]).ok_or_else(|| Error::other("Linear named no workspace."))?;
        Ok(Grant {
            workspace: workspace.into(),
            name: text(&organization["name"]).map(str::to_owned),
            places: by_name(&teams),
            own_id: text(&about["viewer"]["id"]).map(str::to_owned),
            tokens,
        })
    }

    async fn ready(&self, hub: &Hub, tokens: &Tokens, _teams: &JsonObject) -> Result<(), Error> {
        ask(hub, &tokens.access, "{ viewer { id } }", json!({})).await?.map(|_| ()).map_err(Refusal::error)
    }

    async fn refuses(&self, hub: &Hub, tokens: &Tokens) -> Result<bool, Error> {
        Ok(matches!(ask(hub, &tokens.access, "{ viewer { id } }", json!({})).await?, Err(Refusal::Token)))
    }

    async fn revoke(&self, hub: &Hub, tokens: &Tokens) -> Result<(), Error> {
        for (token, kind) in [(tokens.refresh.as_deref(), "refresh_token"), (Some(tokens.access.as_str()), "access_token")] {
            let Some(token) = token else { continue };
            let mut call = Call::new(Method::Post, REVOKE);
            call.form = Some(vec![("token".into(), token.into()), ("token_type_hint".into(), kind.into())]);
            match hub.call(call).await?.status {
                200 => return Ok(()),
                400 | 401 => {}
                status => return Err(Error::other(format!("Linear's revoke address answered HTTP {status}."))),
            }
        }
        Ok(())
    }

    fn genuine(&self, events: &Events, request: &IngressRequest, secret: &str) -> bool {
        let sent = || serde_json::from_str::<Value>(request.body.as_deref()?).ok()?["webhookTimestamp"].as_i64();
        events.signed.genuine(request, secret) && request.now.zip(sent()).is_some_and(|(now, sent)| now.abs_diff(sent) <= SIGNED_WITHIN_MS.unsigned_abs())
    }

    fn hear(&self, event: &Value) -> Option<Told> {
        let workspace = event["organizationId"].as_str()?.to_owned();
        let (kind, action) = (event["type"].as_str()?, event["action"].as_str()?);
        let issue = &event["data"];
        let at = instant(&event["createdAt"]);
        let news = match (kind, action) {
            ("Issue", "update" | "remove" | "restore") => changed(event, action).map_or(News::Nothing, News::Followed),
            ("OAuthApp", "revoked") => at.as_deref().and_then(parse_instant_ms).map_or(News::Nothing, |at| News::AccessEnded { at }),
            _ => News::Nothing,
        };
        let said = [kind, action, issue["id"].as_str().unwrap_or_default(), issue["updatedAt"].as_str().unwrap_or_default(), at.as_deref().unwrap_or_default()];
        Some(Told { workspace, event_id: sha256_hex(&said.join(" ")), news })
    }

    fn starts(&self) -> Option<&'static str> {
        Some("linear.status-changed")
    }

    fn steps(&self, setup: &Setup) -> Vec<Tool> {
        tools(setup)
    }
}

fn changed(event: &Value, action: &str) -> Option<Followed> {
    let issue = &event["data"];
    let said = |value: &Value| text(value).unwrap_or_default().to_owned();
    let changed_at = instant(&issue["updatedAt"]);
    let link = said(if issue["url"].is_string() { &issue["url"] } else { &event["url"] });
    Some(Followed {
        thing: Thing {
            id: text(&issue["id"])?.to_owned(),
            number: said(&issue["identifier"]),
            link: if link.starts_with("https://") { link } else { String::new() },
            state_id: said(&issue["state"]["id"]),
            state: said(&issue["state"]["name"]),
            state_kind: said(&issue["state"]["type"]),
            at: if action == "update" { changed_at } else { changed_at.max(instant(&event["createdAt"])) }?,
        },
        gone: action == "remove" || issue["trashed"] == true,
        by: text(&event["actor"]["id"]).map(str::to_owned),
        made: text(&issue["creatorId"]).map(str::to_owned).zip(issue["createdAt"].as_str().and_then(date_parse)),
        event: "integrations.linear.status-changed",
    })
}

fn issue_id(key: &str, turn: u32) -> String {
    let hash = sha256_hex(&format!("{key} {turn}"));
    format!("{}-{}-4{}-a{}-{}", &hash[..8], &hash[8..12], &hash[13..16], &hash[17..20], &hash[20..32])
}

#[derive(Clone)]
struct Issue {
    title: String,
    description: String,
    priority: usize,
    labels: Vec<String>,
}

fn refused(why: &str) -> Error {
    ToolError::invalid(format!("Linear did not take the issue: {why}")).setup_problem().into()
}

async fn label_ids(asked: &Ask, names: &[String]) -> Result<Result<Vec<String>, Refusal>, Error> {
    if names.is_empty() {
        return Ok(Ok(Vec::new()));
    }
    let labels = match labels_of(&asked.hub, &asked.token, &asked.place).await? {
        Ok(labels) => labels,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let mut ids = Vec::new();
    for name in names {
        let Some((_, id)) = labels.iter().find(|(label, _)| label == name) else {
            return Err(invalid("labels", format!("Linear has no label {name} for this team.")).setup_problem().into());
        };
        ids.push(id.clone());
    }
    Ok(Ok(ids))
}

async fn labels_of(hub: &Hub, token: &str, team: &str) -> Result<Result<Vec<(String, String)>, Refusal>, Error> {
    let query = "query($team: ID!, $after: String) { issueLabels(first: 100, after: $after, filter: { isGroup: { eq: false }, or: [{ team: { null: true } }, { team: { id: { eq: $team } } }] }) { nodes { id name } pageInfo { hasNextPage endCursor } } }";
    Ok(every(hub, token, query, "issueLabels", json!({"team": team}))
        .await?
        .map(|(_, labels)| labels.iter().filter_map(|label| Some((text(&label["name"])?.to_owned(), text(&label["id"])?.to_owned()))).collect()))
}

async fn find(asked: &Ask) -> Result<Result<Result<Thing, String>, Refusal>, Error> {
    let ids: Vec<String> = (0..10).map(|turn| issue_id(&asked.key, turn)).collect();
    let query = format!("query($ids: [ID!]) {{ issues(first: 10, includeArchived: true, filter: {{ id: {{ in: $ids }} }}) {{ nodes {{ {ISSUE} }} }} }}");
    let found = match ask(&asked.hub, &asked.token, &query, json!({"ids": ids})).await? {
        Ok(mut found) => found["issues"]["nodes"].take(),
        Err(refusal) => return Ok(Err(refusal)),
    };
    let found: Vec<&Value> = found.as_array().into_iter().flatten().collect();
    if let Some(kept) = found.iter().find(|issue| issue["trashed"] != true) {
        return thing(kept).map(|kept| Ok(Ok(kept))).ok_or_else(|| Error::other("Linear answered an issue without its number, link or status."));
    }
    let free = ids.into_iter().find(|id| found.iter().all(|issue| issue["id"] != **id));
    free.map(|id| Ok(Err(id))).ok_or_else(|| refused("too many issues for this Ticket were deleted in Linear"))
}

async fn send(asked: Ask, issue: Issue) -> Result<Done, Error> {
    let id = match find(&asked).await? {
        Ok(Ok(kept)) => return Ok(Done::Linked(kept)),
        Ok(Err(id)) => id,
        Err(Refusal::Token) => return Ok(Done::TokenRefused),
        Err(refusal) => return Err(refusal.error()),
    };
    let labels = match label_ids(&asked, &issue.labels).await? {
        Ok(labels) => labels,
        Err(Refusal::Token) => return Ok(Done::TokenRefused),
        Err(refusal) => return Err(refusal.error()),
    };
    let query = format!("mutation($input: IssueCreateInput!) {{ issueCreate(input: $input) {{ success issue {{ {ISSUE} }} }} }}");
    let input = json!({"id": id, "teamId": asked.place, "title": issue.title, "description": issue.description, "priority": issue.priority, "labelIds": labels});
    let why = match ask(&asked.hub, &asked.token, &query, json!({"input": input})).await? {
        Ok(made) if made["issueCreate"]["success"] == true => {
            return thing(&made["issueCreate"]["issue"]).map(Done::Linked).ok_or_else(|| Error::other("Linear made an issue and did not say which."));
        }
        Ok(_) => "no reason given".to_owned(),
        Err(Refusal::Token) => return Ok(Done::TokenRefused),
        Err(Refusal::Request(why)) => why,
    };
    match find(&asked).await? {
        Ok(Ok(kept)) => Ok(Done::Linked(kept)),
        _ => Err(refused(&why)),
    }
}

async fn read_here(ctx: &Ctx, tool: &str, input: Value) -> Result<Value, Error> {
    match ctx.tools().call(tool, input).await? {
        CallResult::Ok { data, .. } => Ok(data),
        CallResult::Err(error) => Err(error.into()),
    }
}

fn clip(text: &str, most: usize) -> String {
    if text.chars().count() <= most { text.to_owned() } else { text.chars().take(most - 1).chain(['…']).collect() }
}

fn quoted(text: &str) -> String {
    clip(text.trim(), 10_000).lines().map(|line| format!("> {line}")).collect::<Vec<_>>().join("\n")
}

async fn next_opened(ctx: &Ctx, ticket: &Value, opened: i64) -> Result<i64, Error> {
    let mut next = i64::MAX;
    let mut cursor = Value::Null;
    loop {
        let mut asked = json!({"filter": {"contactId": ticket["contactId"], "status": ["open", "waiting", "solved", "closed"]}, "limit": 200});
        if cursor.is_string() {
            asked["cursor"] = cursor.take();
        }
        let mut page = read_here(ctx, "tickets.list", asked).await?;
        for other in page["tickets"].as_array().into_iter().flatten().filter(|other| other["conversationId"] == ticket["conversationId"] && other["id"] != ticket["id"]) {
            next = other["createdAt"].as_str().and_then(parse_instant_ms).filter(|at| *at >= opened).unwrap_or(next).min(next);
        }
        cursor = page["cursor"].take();
        if !cursor.is_string() {
            return Ok(next);
        }
    }
}

async fn said(ctx: &Ctx, ticket: &Value, notes: bool) -> Result<(Option<String>, Vec<String>), Error> {
    let opened = ticket["createdAt"].as_str().and_then(parse_instant_ms).unwrap_or_default();
    let until = if notes { next_opened(ctx, ticket, opened).await? } else { opened };
    let in_ticket = |message: &Value| ticket["messageIds"].as_array().is_some_and(|ids| ids.contains(&message["id"]));
    let (mut first, mut before, mut written) = (None, None, Vec::new());
    let mut cursor = Value::Null;
    for _ in 0..10 {
        let mut asked = json!({"conversationId": ticket["conversationId"], "sort": "newest", "limit": 100});
        if cursor.is_string() {
            asked["cursor"] = cursor.take();
        }
        let mut page = read_here(ctx, "conversations.messages.list", asked).await?;
        for message in page["messages"].as_array().into_iter().flatten() {
            let body = || message["body"].as_str().filter(|body| !body.trim().is_empty()).map(str::to_owned);
            let at = message["at"].as_str().and_then(parse_instant_ms).unwrap_or_default();
            match (message["kind"].as_str(), message["direction"].as_str()) {
                (Some("message"), Some("inbound")) if in_ticket(message) => first = body().or(first),
                (Some("message"), Some("inbound")) if at <= opened && before.is_none() => before = body(),
                (Some("comment"), _) if notes && at >= opened && at < until => written.extend(body()),
                _ => {}
            }
        }
        cursor = page["cursor"].take();
        if !cursor.is_string() || page["messages"].as_array().and_then(|messages| messages.last()).and_then(|last| last["at"].as_str()).and_then(parse_instant_ms).is_some_and(|at| at < opened && (first.is_some() || before.is_some())) {
            break;
        }
    }
    written.reverse();
    Ok((first.or(before), written))
}

async fn ticket_link(ctx: &Ctx, place: &Place, id: &str) -> Option<String> {
    let theme = read_here(ctx, "brands.theme.get", json!({})).await.ok()?;
    app_link(theme["appHost"].as_str().filter(|host| !host.is_empty())?, &format!("/s/{}/conversations/tickets/{id}", place.sub_account_id)).ok()
}

async fn issue_of(ctx: &Ctx, input: &Value) -> Result<Issue, Error> {
    let ticket = read_here(ctx, "tickets.get", json!({"id": input["ticketId"]})).await?;
    let given = |field: &str| input[field].as_str().map(str::trim).filter(|text| !text.is_empty());
    let names = |field: &str| -> Vec<String> { input[field].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect() };
    let includes = |what: &str| input["include"].as_array().map_or(what == "message", |all| all.iter().any(|one| one == what));
    let mut parts: Vec<String> = given("description").map(|own| clip(own, 50_000)).into_iter().collect();
    if includes("message") || includes("notes") {
        let (message, notes) = said(ctx, &ticket, includes("notes")).await?;
        parts.extend(message.filter(|_| includes("message")).map(|message| quoted(&message)));
        if !notes.is_empty() {
            parts.push(format!("**Internal notes**\n\n{}", notes.iter().map(|note| quoted(note)).collect::<Vec<_>>().join("\n\n")));
        }
    }
    let keys = names("fields");
    if !keys.is_empty() {
        let fields = read_here(ctx, "custom-fields.list", json!({"kind": "ticket"})).await?;
        let lines: Vec<String> = fields["fields"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|field| keys.iter().any(|key| field["key"] == **key))
            .filter_map(|field| {
                let value = merge_text(ticket["fields"].get(field["key"].as_str()?)?, field["type"].as_str())?;
                (!value.trim().is_empty()).then(|| format!("- **{}:** {}", field["name"].as_str().unwrap_or_default(), clip(&value.replace('\n', " "), 2_000)))
            })
            .collect();
        parts.extend((!lines.is_empty()).then(|| lines.join("\n")));
    }
    if let Some(link) = ticket_link(ctx, &place_of(&ctx.tenant)?, ticket["id"].as_str().unwrap_or_default()).await {
        parts.push(format!("[Ticket]({link})"));
    }
    let priority = given("priority").unwrap_or(match ticket["priority"].as_str() {
        Some("urgent") => "urgent",
        Some("high") => "high",
        Some("low") => "low",
        _ => "medium",
    });
    Ok(Issue {
        title: clip(given("title").or(text(&ticket["subject"])).unwrap_or("Ticket"), 250),
        description: parts.join("\n\n"),
        priority: PRIORITIES.iter().position(|one| *one == priority).unwrap_or(0),
        labels: names("labels"),
    })
}

async fn create(hub: Arc<Hub>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let issue = issue_of(&ctx, &input).await?;
    let ticket = Follower { kind: "ticket".into(), id: input["ticketId"].as_str().unwrap_or_default().into() };
    let send: Send = Arc::new(move |asked| Box::pin(send(asked, issue.clone())));
    make_for(hub, &CREATE, input, ctx, Some(ticket), send).await
}

async fn list(hub: Arc<Hub>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let ticket = read_here(&ctx, "tickets.get", json!({"id": input["ticketId"]})).await?;
    let issues = follow::list(db_of(&ctx)?, &hub, &place_of(&ctx.tenant)?, ticket["id"].as_str().unwrap_or_default()).await?;
    Ok(json!({"issues": issues}))
}

async fn labels(hub: Arc<Hub>, input: Value, ctx: Ctx) -> Result<Value, Error> {
    let place = place_of(&ctx.tenant)?;
    let row = load(db_of(&ctx)?, &hub, &place, input["connectionId"].as_str().unwrap_or_default(), false).await?.ok_or_else(not_found)?;
    let team = place_in(&row, input["team"].as_str().unwrap_or_default()).map_err(|problem| invalid("team", problem))?;
    let tokens = tokens_of(&hub, &place, &row, None).await?;
    let labels = match labels_of(&hub, &tokens.access, team.there()).await? {
        Err(Refusal::Token) => {
            let fresh = tokens_of(&hub, &place, &row, Some(&tokens.access)).await?;
            labels_of(&hub, &fresh.access, team.there()).await?
        }
        answered => answered,
    };
    let mut names: Vec<String> = labels.map_err(Refusal::error)?.into_iter().map(|(name, _)| name).collect();
    names.sort();
    names.dedup();
    Ok(json!({"labels": names}))
}

fn tools(setup: &Setup) -> Vec<Tool> {
    let priority = || z::enumeration(&PRIORITIES);
    let include = || z::array(z::enumeration(&["message", "notes"])).max(2);
    let fields = || z::array(z::string().min(1).max(100)).max(50);
    let labels_asked = || z::array(z::string().min(1).max(200)).max(20);
    vec![
        record_tool(Tool {
            name: "linear.issues.check",
            title: "Check a saved Linear issue",
            description: "Says what is wrong with a Linear issue saved to be created later (a workflow step), as things are set up now: a team the Sub-account's Linear connection does not allow. Merge fields are left to when it is created. Nothing is created.",
            input: z::object([
                ("connectionId", z::string().max(200).optional()),
                ("team", z::string().max(200).optional()),
                ("ticketId", z::string().max(200).optional()),
                ("title", z::string().max(1000).optional()),
                ("description", z::string().max(50_000).optional()),
                ("priority", z::string().max(200).optional()),
                ("labels", labels_asked().optional()),
                ("include", include().optional()),
                ("fields", fields().optional()),
            ]),
            output: problems(),
            action_class: ActionClass::Read,
            permission: permission(RoleAction::View),
            copy: CopyRule::not_applicable("A check, not configuration."),
            examples: vec![json!({"connectionId": EXAMPLE_ID, "team": "Engineering"})],
            handler: setup.check(),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: CREATE.tool,
            title: "Create a Linear issue",
            description: "Creates an issue for a Ticket in one of the teams the Sub-account's Linear connection allows, and links the two: the Ticket then shows the issue's number, link and status. A Ticket has one issue in each Linear workspace, so for one that already has an issue this answers that issue. Left out, the title is the Ticket's subject and the priority is the Ticket's. The description is your text, then what include names: message (the customer's message that opened the Ticket, included unless include says otherwise) and notes (the internal notes written since, up to the conversation's next Ticket), then the Ticket's custom fields named in fields, by key. Internal notes and custom fields never go unless you name them.",
            input: z::object([
                ("connectionId", ID.clone()),
                ("team", team()),
                ("ticketId", RECORD_ID.clone()),
                ("title", z::string().max(1000).optional()),
                ("description", z::string().max(50_000).optional()),
                ("priority", priority().optional()),
                ("labels", labels_asked().optional()),
                ("include", include().optional()),
                ("fields", fields().optional()),
            ]),
            output: z::object([
                ("team", z::string()),
                ("number", z::string()),
                ("link", z::string()),
                ("status", z::string()),
                ("statusKind", z::string()),
                ("postedAt", z::bounded_offset_instant()),
            ]),
            tables: vec!["integration_results"],
            action_class: ActionClass::Irreversible,
            permission: permission(RoleAction::Send),
            copy: CopyRule::not_applicable("An issue elsewhere, not configuration."),
            checked_by: Some("linear.issues.check"),
            examples: vec![json!({"connectionId": EXAMPLE_ID, "team": "Engineering", "ticketId": EXAMPLE_ID, "labels": ["Bug"]})],
            answer_replay: Some(setup.replay(&CREATE)),
            handler: setup.bind(create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "linear.issues.list",
            title: "List a Ticket's Linear issues",
            description: "The Linear issues made for a Ticket here, with their number, link and status as Linear last told it. One deleted in Linear stays listed and says so.",
            input: z::object([("ticketId", RECORD_ID.clone())]),
            output: z::object([("issues", z::array(follow::schema("team", team())))]),
            action_class: ActionClass::Read,
            permission: permission(RoleAction::View),
            copy: CopyRule::not_applicable("A read."),
            examples: vec![json!({"ticketId": EXAMPLE_ID})],
            handler: setup.bind(list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "linear.labels.list",
            title: "List a Linear team's labels",
            description: "The labels an issue in one of the teams a Linear connection allows can have, by name, as Linear has them now.",
            input: z::object([("connectionId", ID.clone()), ("team", team())]),
            output: z::object([("labels", z::array(z::string()))]),
            action_class: ActionClass::Read,
            permission: permission(RoleAction::View),
            copy: CopyRule::not_applicable("A read."),
            examples: vec![json!({"connectionId": EXAMPLE_ID, "team": "Engineering"})],
            handler: setup.bind(labels),
            ..Tool::default()
        }),
    ]
}
