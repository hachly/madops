// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod making;

use async_trait::async_trait;
use madops_base::Platform;
use madops_base::error::{Error, ToolError};
use madops_base::json::JsonObject;
use madops_base::seams::networks::{Answer, Call, Method, str as text};
use madops_base::tool::Tool;
use madops_base::z::{self, Schema};
use serde_json::{Value, json};

use crate::Setup;
use crate::hub::Hub;
use crate::provider::{
    About, Approval, Chosen, ClientAuth, Grant, Offered, Offers, Places, Provider, Refusal, Refused, Settings, TokenOf, Tokens, bearer, slow_down,
};

const CONTACT: &str = "MADOS_BASECAMP_CONTACT";
const ME: &str = "https://launchpad.37signals.com/authorization.json";
const OUR_SITE: &str = "https://madops.ai";
const NAME: usize = 200;
const PAGES: usize = 20;
const OUT_OF_ROOM: u16 = 507;

static ABOUT: About = About {
    id: "basecamp",
    name: "Basecamp",
    settings: Settings { client_id: "MADOS_BASECAMP_CLIENT_ID", client_secret: "MADOS_BASECAMP_CLIENT_SECRET", signing_secret: None },
    approval: Approval { url: "https://launchpad.37signals.com/authorization/new", scopes: "", also: &[("response_type", "code")] },
    token_url: "https://launchpad.37signals.com/authorization/token",
    client_auth: ClientAuth::Form,
    hosts: &["launchpad.37signals.com", "3.basecampapi.com"],
    token_of: TokenOf::Person,
    places: Places { key: "project", field: "projects", one: "project", many: "projects", chosen: Chosen::Afterwards, name: place, example: &["Acme onboarding"] },
    events: None,
};

static TEMPLATES: Places = Places {
    key: "template",
    field: "templates",
    one: "project template",
    many: "project templates",
    chosen: Chosen::Afterwards,
    name: place,
    example: &["Client onboarding"],
};

fn place() -> Schema {
    z::string().min(1).max(NAME)
}

pub struct Basecamp;

struct Account<'a> {
    hub: &'a Hub,
    token: &'a str,
    id: &'a str,
}

struct Replied {
    body: Value,
    keeps_keys: bool,
    next: Option<String>,
}

fn next_page(answer: &Answer) -> Option<String> {
    let links = answer.headers.get("link")?;
    links.split(',').find(|link| link.contains("rel=\"next\""))?.split_once('<')?.1.split_once('>').map(|(url, _)| url.to_owned())
}

async fn send(hub: &Hub, token: &str, method: Method, url: String, json: Option<Value>, key: Option<&str>) -> Result<Result<Replied, Refusal>, Error> {
    let mut call = bearer(Call::new(method, url), token);
    call.headers.push(("accept".into(), "application/json".into()));
    call.headers.extend(key.map(|key| ("idempotency-key".into(), format!("\"{key}\""))));
    call.json = json;
    let answer = hub.call(call).await?;
    match answer.status {
        200..=299 => Ok(Ok(Replied {
            keeps_keys: answer.headers.get("idempotency-key-honored").is_some_and(|kept| kept.trim() == "?1"),
            next: next_page(&answer),
            body: answer.json(),
        })),
        429 => Err(slow_down(ABOUT.name, &answer)),
        status @ (400..=499 | OUT_OF_ROOM) => Ok(Err(Refusal { status, message: why(status, &answer) })),
        status => Err(Error::other(format!("Basecamp answered HTTP {status}."))),
    }
}

fn why(status: u16, answer: &Answer) -> String {
    let body = answer.json();
    if let Some(code) = text(&body["code"]) {
        return code.to_owned();
    }
    if let Some(said) = text(&body["error"]).or_else(|| text(&body["message"])) {
        return said.chars().take(300).collect();
    }
    match status {
        404 if answer.headers.get("reason").is_some_and(|reason| reason.eq_ignore_ascii_case("account inactive")) => "this account is no longer active".into(),
        403 | 404 => "it is gone, or the person who connected Basecamp may not use it".into(),
        OUT_OF_ROOM => "this account has no room for another project".into(),
        status => format!("HTTP {status}"),
    }
}

impl Account<'_> {
    fn at(&self, path: &str) -> String {
        format!("https://3.basecampapi.com/{}{path}", madops_base::js::encode_uri_component(self.id))
    }

    async fn get(&self, path: &str) -> Result<Result<Replied, Refusal>, Error> {
        send(self.hub, self.token, Method::Get, self.at(path), None, None).await
    }

    async fn create(&self, path: &str, body: Value, key: &str) -> Result<Result<Replied, Refusal>, Error> {
        send(self.hub, self.token, Method::Post, self.at(path), Some(body), Some(key)).await
    }

    async fn list(&self, path: &str, more: impl Fn(&[Value]) -> bool) -> Result<Result<(Vec<Value>, bool), Refusal>, Error> {
        let (mut rows, mut url) = (Vec::new(), self.at(path));
        for _ in 0..PAGES {
            let page = match send(self.hub, self.token, Method::Get, url, None, None).await? {
                Ok(page) => page,
                Err(refusal) => return Ok(Err(refusal)),
            };
            rows.extend(page.body.as_array().cloned().unwrap_or_default());
            match page.next.filter(|_| more(&rows)) {
                Some(next) => url = next,
                None => return Ok(Ok((rows, false))),
            }
        }
        Ok(Ok((rows, true)))
    }

    async fn named(&self, path: &str) -> Result<(Vec<Offered>, bool), Error> {
        let (rows, more) = self.list(path, |_| true).await?.map_err(|refusal| refusal.of_read(ABOUT.name))?;
        Ok((named(&rows), more))
    }

    async fn offered(&self, path: &str) -> Result<(Vec<Offered>, bool), Error> {
        match self.list(path, |_| true).await? {
            Ok((rows, more)) => Ok((named(&rows), more)),
            Err(refusal) if refusal.dead_token() => Err(refusal.of_read(ABOUT.name)),
            Err(_) => Ok((Vec::new(), false)),
        }
    }
}

fn named(rows: &[Value]) -> Vec<Offered> {
    let name = |row: &Value| Some(text(&row["name"]).or_else(|| text(&row["title"]))?.chars().take(NAME).collect());
    rows.iter().filter_map(|row| Some(Offered { id: Some(id(row)?), name: name(row)? })).collect()
}

fn id(row: &Value) -> Option<String> {
    row["id"].as_i64().map(|id| id.to_string())
}

async fn me(hub: &Hub, token: &str) -> Result<(String, Vec<Offered>), Error> {
    let me = send(hub, token, Method::Get, ME.to_owned(), None, None).await?.map_err(|refusal| refusal.of_read(ABOUT.name))?.body;
    let person = id(&me["identity"]).ok_or_else(|| Error::other("Basecamp did not say who approved."))?;
    let accounts = me["accounts"].as_array().into_iter().flatten().filter(|one| one["product"] == json!("bc3"));
    Ok((person, accounts.filter_map(|one| Some(Offered { id: Some(id(one)?), name: text(&one["name"])?.to_owned() })).collect()))
}

fn over(why: &str) -> bool {
    let why = why.to_lowercase();
    !why.contains("client") && ["invalid_grant", "expired", "revoked"].iter().any(|word| why.contains(word))
}

#[async_trait]
impl Provider for Basecamp {
    fn about(&self) -> &'static About {
        &ABOUT
    }

    fn agent(&self, platform: &Platform) -> Option<String> {
        let contact = platform.env(CONTACT).map(str::trim).filter(|contact| !contact.is_empty()).unwrap_or(OUR_SITE);
        Some(format!("madOps ({contact})"))
    }

    async fn workspace(&self, hub: &Hub, _answer: &Value, tokens: Tokens) -> Result<Grant, Error> {
        let (person, accounts) = me(hub, &tokens.access).await?;
        let first = accounts.into_iter().next().ok_or_else(|| {
            ToolError::invalid("This login has no Basecamp account that apps can use. Basecamp 2 and Classic are too old for this; sign in with one that is newer.")
        })?;
        Ok(Grant { workspace: first.id.unwrap_or_default(), name: Some(first.name), places: Vec::new(), own_id: None, tokens: Tokens { person: Some(person), ..tokens } })
    }

    async fn refresh(&self, hub: &Hub, refresh: &str) -> Result<Option<Tokens>, Error> {
        match hub.ask_for_tokens(&[("grant_type", "refresh_token"), ("refresh_token", refresh)]).await? {
            Ok(answer) => {
                let mut tokens = self.tokens(&answer, hub.now()).ok_or_else(|| Error::other("Basecamp answered the refresh without a token."))?;
                tokens.refresh.get_or_insert_with(|| refresh.to_owned());
                Ok(Some(tokens))
            }
            Err(Refused(why)) if over(&why) => Ok(None),
            Err(Refused(why)) => Err(hub.settings_refused(&why)),
        }
    }

    async fn ready(&self, hub: &Hub, tokens: &Tokens, _places: &JsonObject) -> Result<(), Error> {
        me(hub, &tokens.access).await.map(|_| ())
    }

    async fn revoke(&self, _hub: &Hub, _tokens: &Tokens) -> Result<(), Error> {
        Ok(())
    }

    async fn leave(&self, _hub: &Hub, _tokens: &Tokens, _workspace: &str) -> Result<Option<String>, Error> {
        Ok(Some("Basecamp still lists our app as approved. Whoever approved it can remove it at launchpad.37signals.com, under their own apps.".into()))
    }

    fn given_back(&self) -> Option<String> {
        Some("Basecamp keeps listing our app as approved until the person who approved it removes it there.".into())
    }

    fn steps(&self, setup: &Setup) -> Vec<Tool> {
        making::tools(setup)
    }

    fn also_places(&self) -> &'static [Places] {
        std::slice::from_ref(&TEMPLATES)
    }

    fn named_by(&self, step: &str) -> Vec<&'static Places> {
        vec![if step == making::PROJECT.tool { &TEMPLATES } else { &ABOUT.places }]
    }

    fn persons_own(&self) -> bool {
        true
    }

    fn lists_late(&self) -> bool {
        true
    }

    async fn refuses(&self, hub: &Hub, tokens: &Tokens) -> Result<bool, Error> {
        Ok(send(hub, &tokens.access, Method::Get, ME.to_owned(), None, None).await?.is_err_and(|refusal| refusal.dead_token()))
    }

    async fn workspaces(&self, hub: &Hub, tokens: &Tokens) -> Result<Vec<Offered>, Error> {
        Ok(me(hub, &tokens.access).await?.1)
    }

    async fn offers(&self, hub: &Hub, tokens: &Tokens, workspace: &str) -> Result<Offers, Error> {
        let account = Account { hub, token: &tokens.access, id: workspace };
        let (projects, templates) = futures::try_join!(account.offered("/projects.json"), account.offered("/templates.json"))?;
        Ok(Offers { more: projects.1 || templates.1, lists: vec![projects.0, templates.0] })
    }
}
