// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use futures::future::BoxFuture;
use madops_base::error::Error;
use madops_base::Platform;
use madops_base::seams::calendar_providers::{
    Again, BookedMeeting, ConnectSign, Connected, Direction, MailboxConnected, Meeting, MeetingBooking, MovedMeeting, NoticeListener, OurEvent, OutsideCalendar, OutsideError, OutsideEvent, OutsideKind, OutsideMethod, OutsideProvider, Place,
    Pushed, StopListening,
};
use madops_base::seams::relay::{NetworkOf, RelayConnector, RelayError, Seam, SeamHandles, SeamOptions, SeamRules, SignInStart, SignedIn, define_seam, handle_of, refusal_stands, relay_seam, spend_code, via_relay};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

pub fn calendar_network(provider: &str) -> String {
    format!("calendar.{provider}")
}

const METHODS: [&str; 6] = ["busy", "push", "remove", "meeting", "moveMeeting", "endMeeting"];

const RELAYED: [OutsideMethod; 6] = [OutsideMethod::Busy, OutsideMethod::Push, OutsideMethod::Remove, OutsideMethod::Meeting, OutsideMethod::MoveMeeting, OutsideMethod::EndMeeting];

pub fn outside_seam(provider: &str) -> Seam {
    let handles = SeamHandles {
        network: NetworkOf::One(calendar_network(provider)),
        of: Arc::new(|_method, args| args.first().and_then(Value::as_str).map(|a| vec![a.to_owned()]).unwrap_or_default()),
        free: None,
        account: None,
        put: Some(Arc::new(|_method, args, kept| match args.first().and_then(Value::as_str) {
            Some(account) => std::iter::once(Value::String(kept(account))).chain(args[1..].iter().cloned()).collect(),
            None => args.to_vec(),
        })),
    };
    define_seam(&format!("calendars.outside.{provider}"), &METHODS, SeamRules { handles: Some(handles), ..SeamRules::default() })
}

pub(crate) async fn install(platform: Platform) -> Result<(), Error> {
    use madops_base::seams::calendar_providers::{RELAY_CALENDARS, add_relay_outside_part, outside_notice_receiver, put_outside_either};
    use madops_base::seams::declared::platform::{RelayProvider, require_relay_link};
    #[cfg(feature = "harness")]
    use madops_base::seams::declared::platform::starts_relayed;
    use madops_base::seams::declared::relay::add_relay_event_receiver;
    use madops_base::seams::relay::{SignInFinish, SignInHandle, relay_connector_of, relay_sign_in};

    #[cfg(feature = "harness")]
    if let Some(bridge) = madops_base::harness::bridge(&platform.seams) {
        crate::bridge_fakes(&platform, bridge).await?;
        if !starts_relayed(&platform.seams, RelayProvider::Networks).await? {
            return Ok(());
        }
    }
    let seams = &platform.seams;
    let connector = relay_connector_of(seams)?;
    let link = require_relay_link(seams)?;
    let sign_in = relay_sign_in(&connector);
    for (name, kind, methods) in RELAY_CALENDARS {
        let start = sign_in.clone();
        let finish = sign_in.clone();
        let disconnect = sign_in.clone();
        let options = RelayOutsideOptions {
            kind,
            methods: methods.to_vec(),
            start: Arc::new(move |ask| {
                let port = start.clone();
                Box::pin(async move { Ok(port.start(&ask).await?.url) })
            }),
            finish: Arc::new(move |code, state| {
                let port = finish.clone();
                Box::pin(async move { port.finish(&SignInFinish { code, state }).await })
            }),
            disconnect: Arc::new(move |handle| {
                let port = disconnect.clone();
                Box::pin(async move { port.disconnect(&SignInHandle { handle }).await.map(|_| ()) })
            }),
        };
        let provider = relay_outside_provider(connector.clone(), name, options);
        let link = link.clone();
        let seam = outside_seam(name).name;
        add_relay_outside_part(seams, name, Arc::new(provider), Arc::new(move || link.serves(RelayProvider::Networks, &seam)));
    }
    put_outside_either(seams, Arc::new(|own, relayed, through| Arc::new(outside_either(own, relayed, through))));
    let target = platform.clone();
    add_relay_event_receiver(seams, outside_notice_receiver(Arc::new(move |name, notice| {
        let platform = target.clone();
        Box::pin(async move { crate::sync::notice(&platform, &name, &notice.account, notice.revoked).await })
    })));
    Ok(())
}

pub type StartRelay = Arc<dyn Fn(SignInStart) -> BoxFuture<'static, Result<String, RelayError>> + Send + Sync>;
pub type FinishRelay = Arc<dyn Fn(String, String) -> BoxFuture<'static, Result<SignedIn, RelayError>> + Send + Sync>;
pub type DisconnectRelay = Arc<dyn Fn(String) -> BoxFuture<'static, Result<(), RelayError>> + Send + Sync>;

#[derive(Clone)]
pub struct RelayOutsideOptions {
    pub kind: OutsideKind,
    pub methods: Vec<OutsideMethod>,
    pub start: StartRelay,
    pub finish: FinishRelay,
    pub disconnect: DisconnectRelay,
}

#[derive(Clone)]
pub struct RelayOutsideProvider {
    connector: Arc<dyn RelayConnector>,
    name: String,
    options: RelayOutsideOptions,
    sub_account_id: Option<String>,
}

pub fn relay_outside_provider(connector: Arc<dyn RelayConnector>, name: &str, options: RelayOutsideOptions) -> RelayOutsideProvider {
    RelayOutsideProvider { connector, name: name.to_owned(), options, sub_account_id: None }
}

fn failed(message: &str) -> OutsideError {
    OutsideError::Other(Error::other(message))
}

fn set_param(link: &mut madops_base::url::Url, name: &str, value: &str) {
    let mut pairs: Vec<(String, String)> = link.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
    match pairs.iter().position(|(k, _)| k == name) {
        Some(at) => {
            pairs[at].1 = value.to_owned();
            let mut index = 0;
            pairs.retain(|(k, _)| {
                let keep = k != name || index == at;
                index += 1;
                keep
            });
        }
        None => pairs.push((name.to_owned(), value.to_owned())),
    }
    link.query_pairs_mut().clear().extend_pairs(pairs);
}

impl RelayOutsideProvider {
    fn has(&self, method: OutsideMethod) -> bool {
        self.options.methods.contains(&method)
    }

    async fn call<T: DeserializeOwned>(&self, method: OutsideMethod, name: &str, account: &str, rest: Vec<Value>) -> Option<Result<T, OutsideError>> {
        if !self.has(method) {
            return None;
        }
        let sub_account_id = self.sub_account_id.clone();
        let calls = relay_seam(&self.connector, &outside_seam(&self.name), SeamOptions { sub_account: Some(Arc::new(move |_, _| sub_account_id.clone())), ..SeamOptions::default() });
        let handle = handle_of(Some(account)).unwrap_or_else(|| account.to_owned());
        let args: Vec<Value> = std::iter::once(json!(handle)).chain(rest).collect();
        Some(calls.call_as::<T>(name, args).await.map_err(OutsideError::from))
    }

    async fn done(&self, method: OutsideMethod, name: &str, account: &str, rest: Vec<Value>) -> Option<Result<(), OutsideError>> {
        self.call::<Value>(method, name, account, rest).await.map(|answer| answer.map(|_| ()))
    }
}

fn again(options: Option<Again>) -> Vec<Value> {
    options.map(|o| vec![json!(o)]).unwrap_or_default()
}

#[async_trait]
impl OutsideProvider for RelayOutsideProvider {
    fn kind(&self) -> OutsideKind {
        self.options.kind
    }

    fn offers(&self, method: OutsideMethod) -> bool {
        matches!(method, OutsideMethod::ApprovalUrl | OutsideMethod::Release | OutsideMethod::Spend | OutsideMethod::ForSubAccount) || (RELAYED.contains(&method) && self.has(method))
    }

    async fn connect(&self, code: &str, _user_id: &str, sign: Option<&ConnectSign>) -> Result<Connected, OutsideError> {
        let Some(sign) = sign else { return Err(failed("The sign-in's state is missing; start connecting again from its link.")) };
        let signed = (self.options.finish)(code.to_owned(), sign.state.clone()).await?;
        Ok(Connected {
            meet_account: None,
            account: via_relay(&signed.handle),
            calendars: signed.accounts.iter().map(|a| OutsideCalendar { id: a.reference.clone(), name: a.name.clone(), own: true }).collect(),
            direction: Some(Direction { version: signed.direction.version, given_at: signed.direction.given_at.clone() }),
        })
    }

    async fn spend(&self, code: &str) -> Option<Result<(), OutsideError>> {
        let finish = self.options.finish.clone();
        spend_code(move |given, state| finish(given, state), code).await;
        Some(Ok(()))
    }

    async fn approval_url(&self, state: &str, redirect_uri: &str, user_id: &str, place: Option<&Place>) -> Option<Result<String, OutsideError>> {
        let Some(place) = place else { return Some(Err(failed("An approval through a relay is asked for a Sub-account."))) };
        let asked = SignInStart { network: calendar_network(&self.name), sub_account_id: place.sub_account_id.clone(), return_to: redirect_uri.to_owned(), state: state.to_owned(), user: Some(user_id.to_owned()) };
        let url = match (self.options.start)(asked).await {
            Ok(url) => url,
            Err(error) => return Some(Err(error.into())),
        };
        let mut link = match madops_base::url::Url::parse(&url) {
            Ok(link) => link,
            Err(_) => return Some(Err(failed("Invalid URL"))),
        };
        set_param(&mut link, "state", state);
        set_param(&mut link, "redirect_uri", redirect_uri);
        Some(Ok(link.to_string()))
    }

    async fn release(&self, account: &str) -> Option<Result<(), OutsideError>> {
        let handle = handle_of(Some(account)).unwrap_or_else(|| account.to_owned());
        match (self.options.disconnect)(handle).await {
            Err(error) if !refusal_stands(&error) => Some(Err(error.into())),
            _ => Some(Ok(())),
        }
    }

    fn for_sub_account(&self, sub_account_id: &str) -> Option<Arc<dyn OutsideProvider>> {
        Some(Arc::new(RelayOutsideProvider { sub_account_id: Some(sub_account_id.to_owned()), ..self.clone() }))
    }

    async fn busy(&self, account: &str, calendar_ids: &[String], from: &str, to: &str) -> Option<Result<Vec<OutsideEvent>, OutsideError>> {
        self.call(OutsideMethod::Busy, "busy", account, vec![json!(calendar_ids), json!(from), json!(to)]).await
    }

    async fn push(&self, account: &str, calendar_id: &str, event: &OurEvent, options: Option<Again>) -> Option<Result<Pushed, OutsideError>> {
        let mut rest = vec![json!(calendar_id), json!(event)];
        rest.extend(again(options));
        self.call(OutsideMethod::Push, "push", account, rest).await
    }

    async fn remove(&self, account: &str, calendar_id: &str, our_id: &str) -> Option<Result<(), OutsideError>> {
        self.done(OutsideMethod::Remove, "remove", account, vec![json!(calendar_id), json!(our_id)]).await
    }

    async fn meeting(&self, account: &str, booking: &MeetingBooking, options: Option<Again>) -> Option<Result<Meeting, OutsideError>> {
        let mut rest = vec![json!(booking)];
        rest.extend(again(options));
        self.call(OutsideMethod::Meeting, "meeting", account, rest).await
    }

    async fn move_meeting(&self, account: &str, meeting: &MovedMeeting) -> Option<Result<(), OutsideError>> {
        self.done(OutsideMethod::MoveMeeting, "moveMeeting", account, vec![json!(meeting)]).await
    }

    async fn end_meeting(&self, account: &str, meeting: &BookedMeeting) -> Option<Result<(), OutsideError>> {
        self.done(OutsideMethod::EndMeeting, "endMeeting", account, vec![json!(meeting)]).await
    }
}

pub struct OutsideEither {
    own: Option<Arc<dyn OutsideProvider>>,
    relayed: Arc<dyn OutsideProvider>,
    through: bool,
}

pub fn outside_either(own: Option<Arc<dyn OutsideProvider>>, relayed: Arc<dyn OutsideProvider>, through: bool) -> OutsideEither {
    OutsideEither { own, relayed, through }
}

const GONE: &str = "The provider this account was signed in through is not set up on this server any more.";

impl OutsideEither {
    fn first(&self) -> Option<&Arc<dyn OutsideProvider>> {
        if self.through { Some(&self.relayed) } else { self.own.as_ref() }
    }

    fn of(&self, account: &str) -> Option<&Arc<dyn OutsideProvider>> {
        if handle_of(Some(account)).is_some() { Some(&self.relayed) } else { self.own.as_ref() }
    }

    fn own_offers(&self, method: OutsideMethod) -> bool {
        self.own.as_ref().is_some_and(|own| own.offers(method))
    }

    fn reaches(&self, method: OutsideMethod) -> bool {
        self.relayed.offers(method) || self.own_offers(method)
    }

    fn target(&self, method: OutsideMethod, account: &str) -> Option<Result<&Arc<dyn OutsideProvider>, OutsideError>> {
        if !self.reaches(method) {
            return None;
        }
        Some(self.of(account).filter(|target| target.offers(method)).ok_or_else(|| failed(GONE)))
    }
}

fn gone<T>(asked: Option<Result<T, OutsideError>>) -> Option<Result<T, OutsideError>> {
    Some(asked.unwrap_or_else(|| Err(failed(GONE))))
}

#[async_trait]
impl OutsideProvider for OutsideEither {
    fn kind(&self) -> OutsideKind {
        self.relayed.kind()
    }

    fn includes_google_meet(&self) -> Option<bool> {
        if self.first().and_then(|first| first.includes_google_meet()) == Some(true) { Some(true) } else { None }
    }

    fn offers(&self, method: OutsideMethod) -> bool {
        match method {
            OutsideMethod::ConnectMailbox | OutsideMethod::OnNotice => self.own_offers(method),
            OutsideMethod::ApprovalUrl => self.first().is_some_and(|first| first.offers(method)),
            OutsideMethod::Release | OutsideMethod::Spend | OutsideMethod::ForSubAccount => true,
            _ => self.reaches(method),
        }
    }

    async fn connect(&self, code: &str, user_id: &str, sign: Option<&ConnectSign>) -> Result<Connected, OutsideError> {
        match self.first() {
            Some(first) => first.connect(code, user_id, sign).await,
            None => Err(failed("This provider has no sign-in set up on this server.")),
        }
    }

    async fn connect_mailbox(&self, mailbox_id: &str, user_id: &str, place: &Place) -> Option<Result<MailboxConnected, OutsideError>> {
        if !self.own_offers(OutsideMethod::ConnectMailbox) {
            return None;
        }
        self.own.as_ref()?.connect_mailbox(mailbox_id, user_id, place).await
    }

    async fn approval_url(&self, state: &str, redirect_uri: &str, user_id: &str, place: Option<&Place>) -> Option<Result<String, OutsideError>> {
        let first = self.first().filter(|first| first.offers(OutsideMethod::ApprovalUrl))?;
        first.approval_url(state, redirect_uri, user_id, place).await
    }

    async fn release(&self, account: &str) -> Option<Result<(), OutsideError>> {
        match self.of(account) {
            Some(target) => Some(target.release(account).await.unwrap_or(Ok(()))),
            None => Some(Ok(())),
        }
    }

    async fn spend(&self, code: &str) -> Option<Result<(), OutsideError>> {
        Some(self.relayed.spend(code).await.unwrap_or(Ok(())))
    }

    fn on_notice(&self, listener: NoticeListener) -> Option<StopListening> {
        if !self.own_offers(OutsideMethod::OnNotice) {
            return None;
        }
        self.own.as_ref()?.on_notice(listener)
    }

    fn for_sub_account(&self, sub_account_id: &str) -> Option<Arc<dyn OutsideProvider>> {
        let own = self.own.as_ref().map(|own| own.for_sub_account(sub_account_id).unwrap_or_else(|| own.clone()));
        let relayed = self.relayed.for_sub_account(sub_account_id).unwrap_or_else(|| self.relayed.clone());
        Some(Arc::new(outside_either(own, relayed, self.through)))
    }

    async fn busy(&self, account: &str, calendar_ids: &[String], from: &str, to: &str) -> Option<Result<Vec<OutsideEvent>, OutsideError>> {
        match self.target(OutsideMethod::Busy, account)? {
            Ok(target) => gone(target.busy(account, calendar_ids, from, to).await),
            Err(error) => Some(Err(error)),
        }
    }

    async fn push(&self, account: &str, calendar_id: &str, event: &OurEvent, options: Option<Again>) -> Option<Result<Pushed, OutsideError>> {
        match self.target(OutsideMethod::Push, account)? {
            Ok(target) => gone(target.push(account, calendar_id, event, options).await),
            Err(error) => Some(Err(error)),
        }
    }

    async fn remove(&self, account: &str, calendar_id: &str, our_id: &str) -> Option<Result<(), OutsideError>> {
        match self.target(OutsideMethod::Remove, account)? {
            Ok(target) => gone(target.remove(account, calendar_id, our_id).await),
            Err(error) => Some(Err(error)),
        }
    }

    async fn meeting(&self, account: &str, booking: &MeetingBooking, options: Option<Again>) -> Option<Result<Meeting, OutsideError>> {
        match self.target(OutsideMethod::Meeting, account)? {
            Ok(target) => gone(target.meeting(account, booking, options).await),
            Err(error) => Some(Err(error)),
        }
    }

    async fn move_meeting(&self, account: &str, meeting: &MovedMeeting) -> Option<Result<(), OutsideError>> {
        match self.target(OutsideMethod::MoveMeeting, account)? {
            Ok(target) => gone(target.move_meeting(account, meeting).await),
            Err(error) => Some(Err(error)),
        }
    }

    async fn end_meeting(&self, account: &str, meeting: &BookedMeeting) -> Option<Result<(), OutsideError>> {
        match self.target(OutsideMethod::EndMeeting, account)? {
            Ok(target) => gone(target.end_meeting(account, meeting).await),
            Err(error) => Some(Err(error)),
        }
    }
}
