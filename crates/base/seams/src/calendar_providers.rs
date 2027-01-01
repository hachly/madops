// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use madops_base_core::error::Error;
use madops_base_core::js::date_parse;
use madops_base_core::seams::Seams;
use madops_base_core::tool::BoxFuture;
use madops_base_shared::wall_clock::offset_at;
use madops_base_shared::words::long_date;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::networks::{CallError, Trouble, TroubleKind, Unreached};
use crate::relay::RelayError;

pub const GOOGLE_CALENDAR_SCOPES: [&str; 3] = ["openid", "https://www.googleapis.com/auth/calendar.calendarlist.readonly", "https://www.googleapis.com/auth/calendar.events"];
pub const GOOGLE_MEET_SCOPES: [&str; 2] = ["openid", "https://www.googleapis.com/auth/meetings.space.created"];

pub fn outside_provider_title(name: &str) -> &str {
    match name {
        "google" => "Google Calendar",
        "google-meet" => "Google Meet",
        "outlook" => "Outlook",
        "teams" => "Microsoft Teams",
        "icloud" => "iCloud Calendar",
        "zoom" => "Zoom",
        other => other,
    }
}

pub const UNREAD_CALENDAR: &str = "We can't read this calendar any more.";

pub fn last_busy_words(connection: &Value, time_zone: &str) -> Option<String> {
    let blocks = connection["calendars"].as_array()?.iter().any(|c| c["blocks"] == true);
    let at = connection["lastSyncedAt"].as_str().and_then(date_parse).filter(|_| blocks)?;
    let day = long_date("en", at + offset_at(at, time_zone));
    Some(format!("The busy times we last saw on {day} still block your slots; anything added since doesn't."))
}

pub fn broken_calendar_words(connection: &Value, time_zone: &str) -> String {
    let receives = connection["calendars"].as_array().is_some_and(|all| all.iter().any(|c| c["receivesBookings"] == true));
    let not_added = receives.then(|| "New appointments aren't added to it until you reconnect.".to_owned());
    [Some(UNREAD_CALENDAR.to_owned()), last_busy_words(connection, time_zone), not_added].into_iter().flatten().collect::<Vec<_>>().join(" ")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OutsideKind {
    Calendar,
    Video,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CopyChange {
    Moved,
    Deleted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutsideEvent {
    pub id: String,
    pub calendar_id: String,
    pub start: String,
    pub end: String,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "optional_null")]
    pub title: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy: Option<CopyChange>,
}

pub(crate) mod optional_null {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer, T: Serialize>(value: &Option<Option<T>>, serializer: S) -> Result<S::Ok, S::Error> {
        match value {
            Some(inner) => inner.serialize(serializer),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<Option<T>>, D::Error> {
        Option::<T>::deserialize(deserializer).map(Some)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Notice {
    pub account: String,
    pub user_id: String,
    pub event_id: Option<String>,
    pub revoked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Place {
    pub account_id: String,
    pub sub_account_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectSign {
    pub state: String,
    pub redirect_uri: String,
    pub place: Place,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutsideCalendar {
    pub id: String,
    pub name: String,
    #[serde(default = "its_own")]
    pub own: bool,
}

fn its_own() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Direction {
    pub version: i64,
    pub given_at: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Connected {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meet_account: Option<String>,
    pub account: String,
    pub calendars: Vec<OutsideCalendar>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direction: Option<Direction>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailboxConnected {
    pub account: String,
    pub calendars: Vec<OutsideCalendar>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OurEvent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private: Option<bool>,
    pub our_id: String,
    pub title: String,
    pub start: String,
    pub end: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pushed {
    pub event_id: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Again {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub again: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeetingBooking {
    pub booking_id: String,
    pub title: String,
    pub start: String,
    pub end: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Meeting {
    pub id: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookedMeeting {
    pub booking_id: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MovedMeeting {
    pub booking_id: String,
    pub url: String,
    pub title: String,
    pub start: String,
    pub end: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OutsideMethod {
    ConnectMailbox,
    ApprovalUrl,
    Busy,
    Push,
    Remove,
    Meeting,
    MoveMeeting,
    EndMeeting,
    OnNotice,
    Release,
    Spend,
    ForSubAccount,
}

#[derive(Debug)]
pub enum OutsideError {
    Trouble(Trouble),
    WriteRefused(Trouble),
    Unreached(Unreached),
    Relay(RelayError),
    Other(Error),
}

impl OutsideError {
    pub fn kind(&self) -> Option<TroubleKind> {
        match self {
            Self::Trouble(trouble) | Self::WriteRefused(trouble) => Some(trouble.kind),
            _ => None,
        }
    }

    pub fn is_unauthorized(&self) -> bool {
        matches!(self, Self::Trouble(trouble) | Self::WriteRefused(trouble) if trouble.kind == TroubleKind::Revoked)
    }
}

impl std::fmt::Display for OutsideError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Trouble(trouble) | Self::WriteRefused(trouble) => f.write_str(&trouble.message),
            Self::Unreached(unreached) => f.write_str(&unreached.message),
            Self::Relay(relay) => write!(f, "{relay}"),
            Self::Other(error) => write!(f, "{error}"),
        }
    }
}

impl From<Trouble> for OutsideError {
    fn from(trouble: Trouble) -> Self {
        Self::Trouble(trouble)
    }
}

impl From<Unreached> for OutsideError {
    fn from(unreached: Unreached) -> Self {
        Self::Unreached(unreached)
    }
}

impl From<RelayError> for OutsideError {
    fn from(relay: RelayError) -> Self {
        Self::Relay(relay)
    }
}

impl From<Error> for OutsideError {
    fn from(error: Error) -> Self {
        Self::Other(error)
    }
}

impl From<CallError> for OutsideError {
    fn from(error: CallError) -> Self {
        match error {
            CallError::Trouble(trouble) => Self::Trouble(trouble),
            CallError::Unreached(unreached) => Self::Unreached(unreached),
            CallError::Other(error) => Self::Other(error),
        }
    }
}

pub type NoticeListener = Arc<dyn Fn(Notice) -> BoxFuture<()> + Send + Sync>;
pub type StopListening = Box<dyn FnOnce() + Send>;

#[async_trait]
pub trait OutsideProvider: Send + Sync {
    fn kind(&self) -> OutsideKind;
    fn includes_google_meet(&self) -> Option<bool> {
        None
    }
    fn offers(&self, method: OutsideMethod) -> bool;
    async fn connect(&self, code: &str, user_id: &str, sign: Option<&ConnectSign>) -> Result<Connected, OutsideError>;
    async fn connect_mailbox(&self, _mailbox_id: &str, _user_id: &str, _place: &Place) -> Option<Result<MailboxConnected, OutsideError>> {
        None
    }
    async fn approval_url(&self, _state: &str, _redirect_uri: &str, _user_id: &str, _place: Option<&Place>) -> Option<Result<String, OutsideError>> {
        None
    }
    async fn busy(&self, _account: &str, _calendar_ids: &[String], _from: &str, _to: &str) -> Option<Result<Vec<OutsideEvent>, OutsideError>> {
        None
    }
    async fn push(&self, _account: &str, _calendar_id: &str, _event: &OurEvent, _options: Option<Again>) -> Option<Result<Pushed, OutsideError>> {
        None
    }
    async fn remove(&self, _account: &str, _calendar_id: &str, _our_id: &str) -> Option<Result<(), OutsideError>> {
        None
    }
    async fn meeting(&self, _account: &str, _booking: &MeetingBooking, _options: Option<Again>) -> Option<Result<Meeting, OutsideError>> {
        None
    }
    async fn move_meeting(&self, _account: &str, _meeting: &MovedMeeting) -> Option<Result<(), OutsideError>> {
        None
    }
    async fn end_meeting(&self, _account: &str, _meeting: &BookedMeeting) -> Option<Result<(), OutsideError>> {
        None
    }
    fn on_notice(&self, _listener: NoticeListener) -> Option<StopListening> {
        None
    }
    async fn release(&self, _account: &str) -> Option<Result<(), OutsideError>> {
        None
    }
    async fn spend(&self, _code: &str) -> Option<Result<(), OutsideError>> {
        None
    }
    fn for_sub_account(&self, _sub_account_id: &str) -> Option<Arc<dyn OutsideProvider>> {
        None
    }
}

pub type OutsideProviders = BTreeMap<String, Arc<dyn OutsideProvider>>;

pub struct NamedOutsideProvider {
    pub name: String,
    pub provider: Arc<dyn OutsideProvider>,
}

pub fn register_outside_provider(seams: &Seams, name: impl Into<String>, provider: Arc<dyn OutsideProvider>) {
    seams.add::<NamedOutsideProvider>(Arc::new(NamedOutsideProvider { name: name.into(), provider }));
}

pub const OWN_OUTSIDE_ORDER: [&str; 6] = ["google", "google-meet", "outlook", "teams", "icloud", "zoom"];

pub const RELAY_CALENDARS: [(&str, OutsideKind, &[OutsideMethod]); 3] = [
    ("google", OutsideKind::Calendar, &[OutsideMethod::Busy, OutsideMethod::Push, OutsideMethod::Remove]),
    ("outlook", OutsideKind::Calendar, &[OutsideMethod::Busy, OutsideMethod::Push, OutsideMethod::Remove]),
    ("zoom", OutsideKind::Video, &[OutsideMethod::Meeting, OutsideMethod::MoveMeeting, OutsideMethod::EndMeeting]),
];

pub type OutsideServes = Arc<dyn Fn() -> bool + Send + Sync>;

pub struct RelayOutsidePart {
    pub name: String,
    pub provider: Arc<dyn OutsideProvider>,
    pub serves: OutsideServes,
}

pub fn add_relay_outside_part(seams: &Seams, name: impl Into<String>, provider: Arc<dyn OutsideProvider>, serves: OutsideServes) {
    seams.add(Arc::new(RelayOutsidePart { name: name.into(), provider, serves }));
}

pub fn relay_outside_parts(seams: &Seams) -> Vec<Arc<RelayOutsidePart>> {
    seams.all::<RelayOutsidePart>()
}

pub type OutsideEitherOf = Arc<dyn Fn(Option<Arc<dyn OutsideProvider>>, Arc<dyn OutsideProvider>, bool) -> Arc<dyn OutsideProvider> + Send + Sync>;

pub struct OutsideEitherSeam(pub OutsideEitherOf);

pub fn put_outside_either(seams: &Seams, either: OutsideEitherOf) {
    seams.put(Arc::new(OutsideEitherSeam(either)));
}

fn own_outside_listed(seams: &Seams) -> Vec<(String, Arc<dyn OutsideProvider>)> {
    let mut own: Vec<(String, Arc<dyn OutsideProvider>)> = Vec::new();
    for named in seams.all::<NamedOutsideProvider>() {
        match own.iter_mut().find(|(name, _)| *name == named.name) {
            Some(kept) => kept.1 = named.provider.clone(),
            None => own.push((named.name.clone(), named.provider.clone())),
        }
    }
    let rank = |name: &str| OWN_OUTSIDE_ORDER.iter().position(|n| *n == name).unwrap_or(OWN_OUTSIDE_ORDER.len());
    own.sort_by_key(|(name, _)| rank(name));
    own
}

fn through_relay(seams: &Seams, name: &str, own: Option<Arc<dyn OutsideProvider>>) -> Option<Arc<dyn OutsideProvider>> {
    let Some(part) = relay_outside_parts(seams).into_iter().rev().find(|part| part.name == name) else { return own };
    let Some(either) = seams.find::<OutsideEitherSeam>() else { return own };
    Some((either.0)(own, part.provider.clone(), (part.serves)()))
}

pub fn outside_provider_named(seams: &Seams, name: &str) -> Option<Arc<dyn OutsideProvider>> {
    let own = own_outside_listed(seams).into_iter().find(|(n, _)| n == name).map(|(_, provider)| provider);
    through_relay(seams, name, own)
}

pub fn outside_providers_listed(seams: &Seams) -> Vec<(String, Arc<dyn OutsideProvider>)> {
    let mut names: Vec<String> = own_outside_listed(seams).into_iter().map(|(name, _)| name).collect();
    let mut parts = relay_outside_parts(seams);
    let rank = |name: &str| RELAY_CALENDARS.iter().position(|(n, _, _)| *n == name).unwrap_or(RELAY_CALENDARS.len());
    parts.sort_by_key(|part| rank(&part.name));
    for part in parts {
        if !names.contains(&part.name) {
            names.push(part.name.clone());
        }
    }
    names.into_iter().filter_map(|name| outside_provider_named(seams, &name).map(|provider| (name, provider))).collect()
}

#[derive(Default)]
pub struct NoticeHub {
    listeners: Mutex<Vec<(u64, NoticeListener)>>,
    next: Mutex<u64>,
}

impl NoticeHub {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn listen(self: &Arc<Self>, listener: NoticeListener) -> StopListening {
        let id = {
            let mut next = self.next.lock().unwrap_or_else(|e| e.into_inner());
            *next += 1;
            *next
        };
        self.listeners.lock().unwrap_or_else(|e| e.into_inner()).push((id, listener));
        let hub = self.clone();
        Box::new(move || hub.listeners.lock().unwrap_or_else(|e| e.into_inner()).retain(|(at, _)| *at != id))
    }

    pub async fn deliver(&self, notice: Notice) {
        let listeners: Vec<NoticeListener> = self.listeners.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(_, l)| l.clone()).collect();
        for listener in listeners {
            listener(notice.clone()).await;
        }
    }
}

#[cfg(feature = "harness")]
pub mod bridged {
    use std::collections::{BTreeMap, HashSet};
    use std::sync::{Arc, LazyLock, Mutex};

    use async_trait::async_trait;
    use madops_base_core::error::Error;
    use madops_base_core::harness::HarnessBridge;
    use serde::de::DeserializeOwned;
    use serde_json::{Value, json};

    use super::{
        OutsideError, Again, BookedMeeting, ConnectSign, Connected, MailboxConnected, Meeting, MeetingBooking, MovedMeeting, NoticeHub, NoticeListener, OurEvent, OutsideEvent, OutsideKind, OutsideMethod, OutsideProvider, Place, Pushed, StopListening,
    };
    use crate::networks::bridge::{Thrown, call};
    use crate::networks::{Trouble, TroubleKind, Unreached};

    static HUBS: LazyLock<Mutex<BTreeMap<String, Arc<NoticeHub>>>> = LazyLock::new(|| Mutex::new(BTreeMap::new()));

    pub fn notice_hub(name: &str) -> Arc<NoticeHub> {
        HUBS.lock().unwrap_or_else(|e| e.into_inner()).entry(name.to_owned()).or_default().clone()
    }

    #[derive(Clone)]
    pub struct BridgedOutsideProvider {
        bridge: Arc<dyn HarnessBridge>,
        name: String,
        kind: OutsideKind,
        offers: HashSet<OutsideMethod>,
        sub_account_id: Option<String>,
    }

    impl BridgedOutsideProvider {
        pub fn new(bridge: Arc<dyn HarnessBridge>, name: impl Into<String>, kind: OutsideKind, offers: impl IntoIterator<Item = OutsideMethod>) -> Self {
            Self { bridge, name: name.into(), kind, offers: offers.into_iter().collect(), sub_account_id: None }
        }

        async fn ask<T: DeserializeOwned>(&self, method: &str, mut args: Vec<Value>) -> Result<T, OutsideError> {
            let path = if let Some(id) = &self.sub_account_id {
                args.insert(0, json!(id));
                format!("fakes/calendar-providers/{}/forSubAccount/{method}", self.name)
            } else {
                format!("fakes/calendar-providers/{}/{method}", self.name)
            };
            let answer = call(self.bridge.as_ref(), &path, args).await.map_err(outside_error)?;
            serde_json::from_value(answer).map_err(|e| OutsideError::Other(Error::other(format!("{method}: the harness answered in another shape: {e}"))))
        }

        async fn offered<T: DeserializeOwned>(&self, method: OutsideMethod, name: &str, args: Vec<Value>) -> Option<Result<T, OutsideError>> {
            if !self.offers.contains(&method) {
                return None;
            }
            Some(self.ask(name, args).await)
        }

        async fn done(&self, method: OutsideMethod, name: &str, args: Vec<Value>) -> Option<Result<(), OutsideError>> {
            self.offered::<Value>(method, name, args).await.map(|answer| answer.map(|_| ()))
        }
    }

    fn outside_error(thrown: Thrown) -> OutsideError {
        if thrown.is("RelayRefusal") {
            let status = thrown.fields.get("status").and_then(Value::as_u64).unwrap_or_default() as u16;
            let code = thrown.fields.get("code").and_then(Value::as_str).map(str::to_owned);
            return crate::relay::RelayError::refusal(status, thrown.message, code).into();
        }
        if thrown.is("RelayUncertain") {
            return crate::relay::RelayError::uncertain(thrown.message, false).into();
        }
        if thrown.is("Unreached") {
            let before = thrown.fields.get("before").and_then(serde_json::Value::as_bool).unwrap_or(false);
            return OutsideError::Unreached(Unreached::new(thrown.message, before));
        }
        let kind = thrown.fields.get("kind").cloned().and_then(|kind| serde_json::from_value::<TroubleKind>(kind).ok());
        let Some(kind) = kind else {
            return OutsideError::Other(Error::other(thrown.message));
        };
        let code = thrown.fields.get("code").and_then(serde_json::Value::as_str).map(str::to_owned);
        let retry = thrown.fields.get("retryAfterSeconds").and_then(serde_json::Value::as_i64);
        let trouble = Trouble::new(kind, thrown.message).with_code(code).with_retry_after(retry);
        if thrown.name == "CalendarWriteRefused" { OutsideError::WriteRefused(trouble) } else { OutsideError::Trouble(trouble) }
    }

    fn again(options: Option<Again>) -> Vec<Value> {
        options.map(|o| vec![json!(o)]).unwrap_or_default()
    }

    #[async_trait]
    impl OutsideProvider for BridgedOutsideProvider {
        fn kind(&self) -> OutsideKind {
            self.kind
        }
        fn offers(&self, method: OutsideMethod) -> bool {
            self.offers.contains(&method)
        }
        fn for_sub_account(&self, sub_account_id: &str) -> Option<Arc<dyn OutsideProvider>> {
            if !self.offers(OutsideMethod::ForSubAccount) {
                return None;
            }
            Some(Arc::new(Self { sub_account_id: Some(sub_account_id.to_owned()), ..self.clone() }))
        }
        async fn connect(&self, code: &str, user_id: &str, sign: Option<&ConnectSign>) -> Result<Connected, OutsideError> {
            let mut args = vec![json!(code), json!(user_id)];
            if let Some(sign) = sign {
                args.push(json!(sign));
            }
            self.ask("connect", args).await
        }
        async fn connect_mailbox(&self, mailbox_id: &str, user_id: &str, place: &Place) -> Option<Result<MailboxConnected, OutsideError>> {
            self.offered(OutsideMethod::ConnectMailbox, "connectMailbox", vec![json!(mailbox_id), json!(user_id), json!(place)]).await
        }
        async fn approval_url(&self, state: &str, redirect_uri: &str, user_id: &str, place: Option<&Place>) -> Option<Result<String, OutsideError>> {
            let mut args = vec![json!(state), json!(redirect_uri), json!(user_id)];
            if let Some(place) = place {
                args.push(json!(place));
            }
            self.offered(OutsideMethod::ApprovalUrl, "approvalUrl", args).await
        }
        async fn busy(&self, account: &str, calendar_ids: &[String], from: &str, to: &str) -> Option<Result<Vec<OutsideEvent>, OutsideError>> {
            self.offered(OutsideMethod::Busy, "busy", vec![json!(account), json!(calendar_ids), json!(from), json!(to)]).await
        }
        async fn push(&self, account: &str, calendar_id: &str, event: &OurEvent, options: Option<Again>) -> Option<Result<Pushed, OutsideError>> {
            let mut args = vec![json!(account), json!(calendar_id), json!(event)];
            args.extend(again(options));
            self.offered(OutsideMethod::Push, "push", args).await
        }
        async fn remove(&self, account: &str, calendar_id: &str, our_id: &str) -> Option<Result<(), OutsideError>> {
            self.done(OutsideMethod::Remove, "remove", vec![json!(account), json!(calendar_id), json!(our_id)]).await
        }
        async fn meeting(&self, account: &str, booking: &MeetingBooking, options: Option<Again>) -> Option<Result<Meeting, OutsideError>> {
            let mut args = vec![json!(account), json!(booking)];
            args.extend(again(options));
            self.offered(OutsideMethod::Meeting, "meeting", args).await
        }
        async fn move_meeting(&self, account: &str, meeting: &MovedMeeting) -> Option<Result<(), OutsideError>> {
            self.done(OutsideMethod::MoveMeeting, "moveMeeting", vec![json!(account), json!(meeting)]).await
        }
        async fn end_meeting(&self, account: &str, meeting: &BookedMeeting) -> Option<Result<(), OutsideError>> {
            self.done(OutsideMethod::EndMeeting, "endMeeting", vec![json!(account), json!(meeting)]).await
        }
        fn on_notice(&self, listener: NoticeListener) -> Option<StopListening> {
            if !self.offers.contains(&OutsideMethod::OnNotice) {
                return None;
            }
            Some(notice_hub(&self.name).listen(listener))
        }
        async fn release(&self, account: &str) -> Option<Result<(), OutsideError>> {
            self.done(OutsideMethod::Release, "release", vec![json!(account)]).await
        }
        async fn spend(&self, code: &str) -> Option<Result<(), OutsideError>> {
            self.done(OutsideMethod::Spend, "spend", vec![json!(code)]).await
        }
    }
}

pub const OUTSIDE_NOTICE: &str = "calendars.outside.notice";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutsideNoticeIn {
    pub account: String,
    pub event_id: Option<String>,
    pub revoked: bool,
}

pub type OutsideNoticeOf = Arc<dyn Fn(String, OutsideNoticeIn) -> BoxFuture<Result<(), Error>> + Send + Sync>;

struct OutsideNoticeReceiver {
    notice: OutsideNoticeOf,
}

fn notice_answer(status: u16, content_type: &str, body: Vec<u8>) -> axum::response::Response {
    let mut answer = axum::response::Response::new(axum::body::Body::from(body));
    *answer.status_mut() = axum::http::StatusCode::from_u16(status).unwrap_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR);
    if let Ok(value) = axum::http::HeaderValue::from_str(content_type) {
        answer.headers_mut().insert(axum::http::header::CONTENT_TYPE, value);
    }
    answer
}

fn notice_json(status: u16, body: &serde_json::Value) -> axum::response::Response {
    notice_answer(status, "application/json", madops_base_core::json::stringify(body).into_bytes())
}

impl OutsideNoticeReceiver {
    async fn take(&self, body: &str) -> Result<axum::response::Response, Error> {
        let Ok(notice) = serde_json::from_str::<serde_json::Value>(body) else {
            return Ok(notice_json(400, &serde_json::json!({ "reason": "The notice is not JSON." })));
        };
        if notice.is_null() {
            return Err(Error::other("Cannot read properties of null (reading 'provider')"));
        }
        let provider = notice.get("provider").and_then(serde_json::Value::as_str);
        let account = notice.get("account").and_then(serde_json::Value::as_str);
        let (Some(provider), Some(account)) = (provider, account) else {
            return Ok(notice_json(400, &serde_json::json!({ "reason": "The notice names no provider and account of this install." })));
        };
        if !RELAY_CALENDARS.iter().any(|(name, _, _)| *name == provider) {
            return Ok(notice_json(400, &serde_json::json!({ "reason": "The notice names no provider and account of this install." })));
        }
        let event_id = notice.get("eventId").and_then(serde_json::Value::as_str).map(str::to_owned);
        let revoked = notice.get("revoked") == Some(&serde_json::Value::Bool(true));
        (self.notice)(provider.to_owned(), OutsideNoticeIn { account: crate::relay::via_relay(account), event_id, revoked }).await?;
        Ok(notice_json(200, &serde_json::json!({ "data": { "taken": true } })))
    }
}

#[async_trait]
impl crate::declared::relay::RelayEventReceiver for OutsideNoticeReceiver {
    fn to(&self) -> &str {
        OUTSIDE_NOTICE
    }

    async fn receive(&self, body: &str) -> axum::response::Response {
        match self.take(body).await {
            Ok(answer) => answer,
            Err(error) => {
                eprintln!("{error}");
                notice_answer(500, "text/plain; charset=UTF-8", b"Internal Server Error".to_vec())
            }
        }
    }
}

pub fn outside_notice_receiver(notice: OutsideNoticeOf) -> Arc<dyn crate::declared::relay::RelayEventReceiver> {
    Arc::new(OutsideNoticeReceiver { notice })
}
