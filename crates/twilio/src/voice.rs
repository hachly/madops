// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::cell::Cell;
use std::collections::HashSet;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use axum::{
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use madops_base::{
    error::{Error, ErrorCode, ToolError},
    front::{Incoming, log::{Severity, log, report_error}},
    identity::crypto::{hex, sha256, sha256_hex},
    js::date_parse,
    json::{iso_ms, js_number, stringify},
    params,
    seams::declared::{
        Done, Nothing,
        ai::sip_login,
        phone::{CallChannel, CallControl, CallLegKind, CallRequest, CarrierRef, CarrierResult, DropRequest, NotDone, RingApart},
        twilio::CarrierMedia,
    },
    shared::{
        dialable_phone, display_phone,
        js::{slice, trim},
        phone_calling_code, phone_country, refused_for_now,
        regions::region_name_or_code,
    },
    url::form_urlencoded,
};
use regex::{Captures, Regex};
use serde_json::{Value, json};
use tokio::time::{Instant, sleep};

use crate::{
    Twilio,
    client::{Call, TwilioError},
    paths::{ASKED_AGAIN, RECORDING_PATH, TRANSCRIPTION_PATH, VOICE_PATH, VOICE_STATUS_PATH},
};

const RECORDING_BYTES: usize = 40 * 1024 * 1024;
const LEAST_BYTES_A_SECOND: u64 = 2_000;
const ROOM_NOT_TAKEN: &str = "The voice room did not take the call, so nobody was called.";
const BEGIN_WITHIN: u64 = 3_000;
const MOVE_WITHIN: u64 = 9_000;
const NOT_PUT_THROUGH: &str = "<Say>Sorry, the call could not be put through.</Say><Hangup/>";
const HOLD_MUSIC: &str = "https://s3.amazonaws.com/com.twilio.music.classical/BusyStrings.mp3";
const REGION_ASK_MS: u64 = 4_000;

static OUR_CALL: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i-u)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").unwrap());

pub(crate) fn identity_of(leg: &str) -> Option<String> {
    let id = leg.get(5..)?;
    (leg.get(..5)?.eq_ignore_ascii_case("user:") && OUR_CALL.is_match(id)).then(|| format!("user_{}", id.replace('-', "").to_ascii_lowercase()))
}

fn client_of(identity: &str, call: Option<&str>) -> String {
    match call {
        Some(call) => format!("client:{identity}?call={call}"),
        None => format!("client:{identity}"),
    }
}

fn leg_of(party: &str) -> Option<String> {
    let id = party.strip_prefix("client:").unwrap_or(party).strip_prefix("user_")?;
    let id = id.split_once('?').map_or(id, |(id, _)| id);
    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return None;
    }
    Some(format!("user:{}-{}-{}-{}-{}", &id[..8], &id[8..12], &id[12..16], &id[16..20], &id[20..]))
}

fn party(value: &str) -> String {
    if let Some(leg) = leg_of(value) {
        return leg;
    }
    if let Some((user, _)) = value.strip_prefix("sip:").and_then(|address| address.split_once('@'))
        && !user.is_empty()
        && !user.contains(';')
    {
        return user.into();
    }
    value.into()
}

fn dialable(number: &str) -> bool {
    phone_calling_code(number).is_some() && (dialable_phone(number, None).is_some() || dialable_phone(&display_phone(number, None), None).is_some())
}

fn not_dialable(number: &str) -> String {
    format!("{number} is not a phone number the carrier can dial. Check it, with its country code (such as +44 for the UK).")
}

fn dial_refusal(code: Option<&str>, number: &str) -> Option<String> {
    match code? {
        "21215" | "13227" => {
            let country = phone_country(number)
                .and_then(|iso| region_name_or_code(&iso).map(str::to_owned))
                .unwrap_or_else(|| "that country".into());
            Some(format!(
                "Calls to {country} are not switched on for this Sub-account, so {number} was not called. An agency admin can switch them on in the phone settings."
            ))
        }
        "13223" | "13224" | "21211" | "21217" => Some(not_dialable(number)),
        _ => None,
    }
}

fn reason(error: &TwilioError) -> String {
    if error.status != 0 {
        format!("The carrier refused: {}", error.message)
    } else {
        "The carrier could not be reached.".into()
    }
}

fn unknown(reason: &str) -> NotDone {
    NotDone {
        unknown: Some(true),
        ..NotDone::new(reason)
    }
}

fn not_done(error: &TwilioError, number: Option<&str>) -> NotDone {
    if (1..500).contains(&error.status) || error.not_written {
        NotDone::new(number.and_then(|n| dial_refusal(error.code.as_deref(), n)).unwrap_or_else(|| reason(error)))
    } else {
        unknown("The carrier did not answer.")
    }
}

fn line_over(line: &Value) -> bool {
    match line["status"].as_str().unwrap_or_default() {
        "completed" => !line["duration"].is_null(),
        status => status_event(status).is_some(),
    }
}

fn line_ended(line: &Value) -> Option<i64> {
    ["end_time", "date_updated"].iter().find_map(|at| date_parse(line[*at].as_str()?))
}

fn status_event(status: &str) -> Option<&str> {
    match status {
        "completed" | "busy" | "no-answer" | "failed" => Some(status),
        "canceled" => Some("failed"),
        _ => None,
    }
}

fn attr(value: &str) -> String {
    value.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;").replace('>', "&gt;")
}

fn xml(body: &str) -> Response {
    (
        [(header::CONTENT_TYPE, "text/xml")],
        format!(r#"<?xml version="1.0" encoding="UTF-8"?><Response>{body}</Response>"#),
    )
        .into_response()
}

fn conference_of(call_sid: &str) -> String {
    format!("call-{call_sid}")
}

struct CallRow {
    call_sid: String,
    account_sid: String,
    kind: String,
    number: String,
    conference: bool,
    joins: Option<String>,
    unrecorded: bool,
}

impl Twilio {
    async fn keep_call(&self, call_sid: &str, account_sid: &str, kind: &str, number: &str) -> Result<(), Error> {
        self.execute(
            "INSERT INTO twilio.calls (call_sid, account_sid, kind, number) VALUES ($1, $2, $3, $4) ON CONFLICT (call_sid) DO NOTHING",
            params![call_sid, account_sid, kind, number],
        )
        .await?;
        self.sweep().await
    }

    async fn keep_leg(&self, sid: &str, account_sid: &str, to: &str, reference: &str) -> Result<(), Error> {
        self.keep_call(sid, account_sid, "call", to).await?;
        self.execute("UPDATE twilio.calls SET joins = $2 WHERE call_sid = $1 AND joins IS DISTINCT FROM 'ended'", params![sid, format!("leg:{reference}")]).await?;
        Ok(())
    }

    async fn stored_call(&self, call_sid: &str) -> Result<Option<CallRow>, Error> {
        let rows = self
            .query(
                "SELECT call_sid, account_sid, kind, number, conference, joins, unrecorded FROM twilio.calls WHERE call_sid = $1",
                params![call_sid],
            )
            .await?;
        Ok(rows.first().map(|r| CallRow {
            call_sid: r.string("call_sid"),
            account_sid: r.string("account_sid"),
            kind: r.string("kind"),
            number: r.string("number"),
            conference: r.bool("conference") == Some(true),
            joins: r.str("joins"),
            unrecorded: r.bool("unrecorded") == Some(true),
        }))
    }

    async fn in_conference(&self, call_sid: &str) -> Result<(), Error> {
        self.execute("UPDATE twilio.calls SET conference = true WHERE call_sid = $1", params![call_sid]).await?;
        Ok(())
    }

    fn voice_url(&self, path: &str, query: &[(&str, &str)], named: Option<&str>) -> String {
        let mut url = format!("{}{path}", self.hook_base);
        if !query.is_empty() || named.is_some() {
            let mut encoded = form_urlencoded::Serializer::new(String::new());
            encoded.extend_pairs(query.iter().copied());
            if let Some(id) = named {
                encoded.append_pair("call", id);
            }
            url.push('?');
            url.push_str(&encoded.finish());
        }
        url + ASKED_AGAIN
    }

    fn live_start(&self, sid: &str, inbound: &str, named: Option<&str>) -> String {
        let callback = attr(&self.voice_url(TRANSCRIPTION_PATH, &[("ref", sid), ("inbound", inbound)], named));
        format!(
            r#"<Start><Transcription name="transcript" track="both_tracks" transcriptionEngine="deepgram" speechModel="nova-3" languageCode="multi" statusCallbackUrl="{callback}"/></Start>"#
        )
    }

    fn begin_url(&self, sid: &str, named: Option<&str>) -> String {
        self.voice_url(VOICE_PATH, &[("step", "begin"), ("ref", sid)], named)
    }

    fn start_recording(&self, sid: &str, named: Option<&str>) -> String {
        let callback = attr(&self.voice_url(RECORDING_PATH, &[("ref", sid)], named));
        format!(
            r#"<Start><Recording channels="dual" trim="do-not-trim" recordingStatusCallback="{callback}" recordingStatusCallbackEvent="in-progress completed absent"/></Start>"#
        )
    }

    fn join_twiml(&self, sid: &str, label: &str, ends: bool) -> String {
        format!(
            r#"<Dial><Conference participantLabel="{}" startConferenceOnEnter="true" endConferenceOnExit="{ends}" beep="false">{}</Conference></Dial>"#,
            attr(label),
            conference_of(sid)
        )
    }

    fn join_quietly(&self, sid: &str, label: &str, ends: bool) -> String {
        self.join_twiml(sid, label, ends).replacen("<Conference ", r#"<Conference waitUrl="" "#, 1)
    }

    fn real_twiml(&self, twiml: &str, sid: &str, call: Option<&str>) -> String {
        static CLIENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<Client>(user:[^<]+)</Client>").unwrap());
        static DIAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?s)<Dial( record="dual")?( timeout="[0-9]+")?>(.*?)</Dial>"#).unwrap());
        static LEG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<Number>([^<]+)</Number>|<Client[^>]*>(?:<Identity>)?([^<]+)<").unwrap());
        static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<Number>([^<]+)</Number>").unwrap());
        static SIP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<Sip>([^<]*)</Sip>").unwrap());
        static DIALLED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<(Client|Number|Sip)([ >])").unwrap());
        static GATHER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?s)<Gather numDigits="1">(.*?)</Gather>"#).unwrap());
        let start = madops_base::shared::js::trim_start(twiml);
        let start = start
            .strip_prefix("<?xml")
            .and_then(|s| s.split_once('>'))
            .map(|(_, body)| madops_base::shared::js::trim_start(body))
            .unwrap_or(start);
        let inner = start.strip_prefix("<Response>").unwrap_or(twiml);
        let inner = madops_base::shared::js::trim_end(inner).strip_suffix("</Response>").unwrap_or(inner);
        let out = inner.replacen("<Start><Transcription/></Start>", &self.live_start(sid, "contact", None), 1);
        let out = out.replace("<Play>hold-music</Play>", "");
        let named = call.map(|call| format!(r#"<Parameter name="call" value="{}"/>"#, attr(call))).unwrap_or_default();
        let out = CLIENT.replace_all(&out, |caps: &Captures| {
            let ends = attr(&self.voice_url(VOICE_STATUS_PATH, &[("leg", "added"), ("ref", sid), ("to", &format!("first:{}", &caps[1]))], None));
            identity_of(&caps[1])
                .map(|id| format!(r#"<Client statusCallback="{ends}" statusCallbackMethod="POST" statusCallbackEvent="completed"><Identity>{id}</Identity>{named}</Client>"#))
                .unwrap_or_default()
        });
        let records = Cell::new(false);
        let out = DIAL.replace_all(&out, |caps: &Captures| {
            records.set(caps.get(1).is_some());
            let timeout = caps.get(2).map(|m| m.as_str()).unwrap_or_default();
            let legs = &caps[3];
            let mut dialled = LEG.captures_iter(legs).map(|c| match c.get(1) {
                Some(n) => n.as_str().to_owned(),
                None => leg_of(&c[2]).unwrap_or_default(),
            });
            let mut query = vec![("step", "dial"), ("ref", sid)];
            let leg = dialled.next();
            if let Some(leg) = leg.as_deref()
                && !leg.is_empty()
                && dialled.next().is_none()
            {
                query.push(("leg", leg));
            }
            let action = attr(&self.voice_url(VOICE_PATH, &query, None));
            format!(r#"<Dial{timeout} action="{action}">{legs}</Dial>"#)
        });
        let out = NUMBER.replace_all(&out, |caps: &Captures| {
            let to = &caps[1];
            let ends = attr(&self.voice_url(VOICE_STATUS_PATH, &[("leg", "added"), ("ref", sid), ("to", to)], None));
            format!(r#"<Number statusCallback="{ends}" statusCallbackMethod="POST" statusCallbackEvent="answered completed">{to}</Number>"#)
        });
        let ends = attr(&self.voice_url(VOICE_STATUS_PATH, &[("leg", "sip"), ("ref", sid)], None));
        let out = SIP.replace_all(&out, |caps: &Captures| {
            let address = &caps[1];
            let auth = sip_login(&self.platform.seams, address)
                .map(|login| format!(r#" username="{}" password="{}""#, attr(&login.username), attr(&login.password)))
                .unwrap_or_default();
            format!(r#"<Sip{auth} statusCallback="{ends}" statusCallbackMethod="POST" statusCallbackEvent="answered completed">{address}</Sip>"#)
        });
        let out = if records.get() {
            let begin = attr(&self.begin_url(sid, None));
            DIALLED.replace_all(&out, |caps: &Captures| format!(r#"<{} url="{begin}"{}"#, &caps[1], &caps[2]))
        } else {
            out
        };
        let url = |path, query: &[(&str, &str)]| attr(&self.voice_url(path, query, None));
        let out = GATHER.replace_all(&out, |caps: &Captures| {
            let action = url(VOICE_PATH, &[("step", "gather"), ("ref", sid)]);
            let redirect = url(VOICE_PATH, &[("step", "gather"), ("ref", sid), ("empty", "1")]);
            format!(
                r#"<Gather numDigits="1" input="dtmf" timeout="6" action="{action}">{}</Gather><Redirect method="POST">{redirect}</Redirect>"#,
                &caps[1]
            )
        });
        let action = url(VOICE_PATH, &[("step", "recorded"), ("ref", sid)]);
        let callback = url(RECORDING_PATH, &[("ref", sid), ("voicemail", "1")]);
        out.replace(
            "<Record/>",
            &format!(r#"<Record playBeep="true" maxLength="300" action="{action}" recordingStatusCallback="{callback}" recordingStatusCallbackEvent="completed"/>"#),
        )
    }
}

impl Twilio {
    async fn place_call(&self, account: &str, kind: &str, from: &str, to: &str, form: Value) -> CarrierResult {
        let path = format!("/2010-04-01/Accounts/{account}/Calls.json");
        let made = match self.request(Call::new("POST", path).form(form)).await {
            Ok(made) => made,
            Err(e) => return Done::Not(not_done(&e, Some(to))),
        };
        let Some(sid) = made["sid"].as_str() else {
            return Done::Not(unknown("The carrier did not say which call it placed."));
        };
        if self.keep_call(sid, account, kind, from).await.is_err() {
            return Done::Not(unknown("The carrier did not answer."));
        }
        Done::Ok(CarrierRef { reference: sid.into() })
    }

    pub(crate) async fn call(&self, call: &CallRequest) -> Result<CarrierResult, Error> {
        if call.channel == Some(CallChannel::Whatsapp) {
            return Ok(Done::Not(NotDone::new("WhatsApp calls are not set up with the carrier yet.")));
        }
        let through = call.via.as_deref().unwrap_or(&call.from);
        let Some(held) = self.number(through).await?.filter(|r| r.number_sid.is_some()) else {
            return Ok(Done::Not(NotDone::new(format!("{through} is not held in our carrier account, so it cannot call."))));
        };
        if call.account.as_deref().is_some_and(|account| account != held.account_sid) {
            return Ok(Done::Not(NotDone::new(format!(
                "{} is not on that carrier account, so it cannot call through it.",
                call.from
            ))));
        }
        let named = call.call_id.as_deref().filter(|id| OUR_CALL.is_match(id));
        let url = |path, query: &[(&str, &str)]| self.voice_url(path, query, named);
        let user = call.ring_user.as_deref().and_then(|id| identity_of(&format!("user:{id}")));
        let target = identity_of(&call.to);
        if target.is_none() && !call.emergency && !dialable(&call.to) {
            return Ok(Done::Not(NotDone::new(not_dialable(&call.to))));
        }
        let record = if call.record { "1" } else { "0" };
        let from = call.from.as_str();
        let to = call.to.as_str();
        let (kind, form) = if let Some(room) = &call.room {
            if user.is_some() || target.is_some() || call.emergency {
                return Ok(Done::Not(NotDone::new("Only a Live AI agent's call to a phone number goes to its voice room first.")));
            }
            let sip = sip_login(&self.platform.seams, &room.address);
            let route = url(
                VOICE_PATH,
                &[("step", "room"), ("to", to), ("from", from), ("record", record), ("ring", &js_number(room.ring_seconds))],
            );
            (
                "call",
                json!({
                    "To":room.address,"From":through,
                    "SipAuthUsername":sip.as_ref().map(|s|&s.username),"SipAuthPassword":sip.as_ref().map(|s|&s.password),
                    "Url":route,"StatusCallback":url(VOICE_STATUS_PATH,&[("leg","room")]),"StatusCallbackMethod":"POST","Timeout":30
                }),
            )
        } else if let Some(user) = user {
            let mut query = vec![("step", "user"), ("to", to), ("from", from), ("record", record)];
            if call.transcribe == Some(true) {
                query.push(("transcribe", "1"))
            }
            (
                "user",
                json!({"To":client_of(&user, named),"From":from,"Url":url(VOICE_PATH,&query),"StatusCallback":url(VOICE_STATUS_PATH,&[]),"StatusCallbackMethod":"POST"}),
            )
        } else {
            if call.emergency {
                return Ok(Done::Not(NotDone::new("911 is called from the softphone, never placed by the server.")));
            }
            let mut form = json!({
                "To":target.as_ref().map(|id|client_of(id, named)).unwrap_or_else(||to.to_owned()),
                "From":from,"Url":url(VOICE_PATH,if call.record && target.is_none() {&[("step","answer"),("record","1")]} else {&[("step","answer")]}),
                "StatusCallback":url(VOICE_STATUS_PATH,&[]),"StatusCallbackMethod":"POST",
            });
            if target.is_none() {
                if call.detect_machine == Some(true) {
                    form["MachineDetection"] = json!("Enable");
                }
                if call.detect_machine_later == Some(true) {
                    form["MachineDetection"] = json!("DetectMessageEnd");
                    form["AsyncAmd"] = json!("true");
                    form["AsyncAmdStatusCallback"] = json!(url(VOICE_STATUS_PATH, &[("amd", "1")]));
                    form["AsyncAmdStatusCallbackMethod"] = json!("POST");
                }
            }
            (if target.is_none() { "call" } else { "user" }, form)
        };
        Ok(self.place_call(&held.account_sid, kind, from, to, form).await)
    }

    pub(crate) async fn drop_message(&self, drop: &DropRequest) -> Result<CarrierResult, Error> {
        let Some(held) = self.number(&drop.from).await?.filter(|r| r.number_sid.is_some()) else {
            return Ok(Done::Not(NotDone::new(format!("{} is not held in our carrier account.", drop.from))));
        };
        let safe = |text: &str| text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        let left = drop.play.as_deref().map_or_else(|| format!("<Say>{}</Say>", safe(&drop.script)), |url| format!("<Play>{}</Play>", safe(url)));
        let spoken = self.store.put_media("text/xml", format!("{left}<Hangup/>").as_bytes()).await?;
        let form = json!({
            "To":drop.to,"From":drop.from,"Url":self.voice_url(VOICE_PATH,&[("step","drop"),("say",&spoken)],None),"Method":"POST",
            "MachineDetection":"DetectMessageEnd","StatusCallback":self.voice_url(VOICE_STATUS_PATH,&[],None),"StatusCallbackMethod":"POST"
        });
        Ok(self.place_call(&held.account_sid, "drop", &drop.from, &drop.to, form).await)
    }

    pub(crate) async fn sweep_calls(&self) -> Result<(), Error> {
        let open = self
            .query(
                "SELECT call_sid, account_sid, kind, joins, created_at < now() - interval '1 day' AS given_up FROM twilio.calls
                 WHERE (joins IS NULL OR joins LIKE 'leg:%') AND created_at < now() - interval '10 minutes' AND (kind = 'drop' OR created_at > now() - interval '2 days')
                 ORDER BY joins IS NOT NULL, created_at DESC",
                &[],
            )
            .await?;
        let mut refused = HashSet::new();
        for row in open {
            let (sid, account, drop) = (row.string("call_sid"), row.string("account_sid"), row.string("kind") == "drop");
            let given_up = row.bool("given_up") == Some(true);
            if refused.contains(&account) && !(drop && given_up) {
                continue;
            }
            let asked = if drop {
                self.ask_drop(&sid, &account, given_up).await
            } else if row.str("joins").is_some() {
                self.ask_leg(&sid).await
            } else {
                self.ask_call(&sid).await.map(|_| ())
            };
            match asked {
                Err(error) if matches!(error.status, 401 | 403 | 429) => {
                    refused.insert(account);
                }
                Err(error) => report_error("twilio", &error.message),
                Ok(()) => {}
            }
        }
        Ok(())
    }

    async fn ask_call(&self, sid: &str) -> Result<bool, TwilioError> {
        let Some(row) = self.stored_call(sid).await? else { return Ok(false) };
        let calls = format!("/2010-04-01/Accounts/{}/Calls", row.account_sid);
        let own = self.request(Call::new("GET", format!("{calls}/{sid}.json"))).await?;
        if !line_over(&own) {
            return Ok(false);
        }
        let page = self.request(Call::new("GET", format!("{calls}.json")).query(json!({"ParentCallSid":sid}))).await?;
        let Some(dialled) = page["calls"].as_array() else { return Err(Error::other(format!("twilio: the lines of call {sid} were not listed")).into()) };
        let room = own["to"].as_str().is_some_and(|to| to.starts_with("sip:"));
        let mut lines: Vec<(Value, Value)> = dialled
            .iter()
            .map(|line| {
                let to = line["to"].as_str().unwrap_or_default();
                let query = if to.starts_with("sip:") {
                    json!({"leg":"sip","ref":sid})
                } else if let Some(user) = leg_of(to) {
                    json!({"leg":"added","ref":sid,"to":format!("first:{user}")})
                } else if row.kind == "user" || (row.kind == "call" && room) {
                    json!({"leg":"person","ref":sid})
                } else {
                    json!({"leg":"added","ref":sid,"to":to})
                };
                (line.clone(), query)
            })
            .collect();
        for joined in self.query("SELECT call_sid FROM twilio.calls WHERE joins = $1", params![conference_of(sid)]).await? {
            lines.push((self.request(Call::new("GET", format!("{calls}/{}.json", joined.string("call_sid")))).await?, json!({})));
        }
        if !lines.iter().all(|(line, _)| line_over(line)) {
            return Ok(false);
        }
        lines.sort_by_key(|(line, _)| std::cmp::Reverse(line_ended(line)));
        let first = row.kind != "inbound" && lines.first().is_some_and(|(line, _)| line_ended(&own) < line_ended(line));
        let query = if row.kind == "call" && room { json!({"leg":"room"}) } else { json!({}) };
        lines.insert(if first { 0 } else { lines.len() }, (own, query));
        for (line, query) in lines {
            if !self.tell_end(&row.account_sid, &line, query).await? {
                return Ok(false);
            }
        }
        self.call_over(sid).await?;
        Ok(true)
    }

    async fn ask_leg(&self, sid: &str) -> Result<(), TwilioError> {
        let Some(row) = self.stored_call(sid).await? else { return Ok(()) };
        let later = "SELECT 1 AS n FROM twilio.calls l, twilio.calls c WHERE c.call_sid = $1 AND l.joins = c.joins AND l.number = c.number AND l.created_at > c.created_at";
        if !self.query(later, params![sid]).await?.is_empty() {
            return Ok(());
        }
        let line = self.request(Call::new("GET", format!("/2010-04-01/Accounts/{}/Calls/{sid}.json", row.account_sid))).await?;
        if line_over(&line) {
            let reference = row.joins.as_deref().and_then(|joins| joins.strip_prefix("leg:"));
            self.tell_end(&row.account_sid, &line, json!({"leg":"added","ref":reference,"to":row.number})).await?;
        }
        Ok(())
    }

    async fn tell_end(&self, account: &str, line: &Value, mut query: Value) -> Result<bool, Error> {
        if let Some(at) = line_ended(line) {
            query["at"] = json!(iso_ms(at));
        }
        let connection = self.find_connection(account).await?;
        let post = VoicePost {
            twilio: self,
            params: &json!({"CallSid":line["sid"],"AccountSid":account,"CallStatus":line["status"],"CallDuration":line["duration"],"From":line["from"],"To":line["to"]}),
            secret: connection.as_ref().and_then(|c| c.secrets.first()).map(String::as_str),
            query,
        };
        Ok(Box::pin(post.status()).await?.status() != StatusCode::SERVICE_UNAVAILABLE)
    }

    async fn call_over(&self, sid: &str) -> Result<(), Error> {
        self.execute("UPDATE twilio.calls SET joins = 'ended' WHERE call_sid = $1 AND joins IS NULL", params![sid]).await?;
        Ok(())
    }

    async fn ask_drop(&self, sid: &str, account: &str, given_up: bool) -> Result<(), TwilioError> {
        let connection = self.find_connection(account).await?;
        let asked = self.request(Call::new("GET", format!("/2010-04-01/Accounts/{account}/Calls/{sid}.json"))).await;
        let call = match asked {
            Err(error) if !given_up => return Err(error),
            asked => asked.unwrap_or_default(),
        };
        let post = VoicePost {
            twilio: self,
            params: &json!({"CallSid":sid,"AccountSid":account,"CallStatus":call["status"],"CallDuration":call["duration"],"AnsweredBy":call["answered_by"]}),
            secret: connection.as_ref().and_then(|c| c.secrets.first()).map(String::as_str),
            query: json!({}),
        };
        if status_event(post.get("CallStatus")).is_some() {
            post.status().await?;
        } else if given_up {
            post.drop_ended(json!({"carrierCallId":sid,"event":"drop-failed","durationSeconds":0,"reason":"The carrier never said how this call ended."})).await?;
        }
        Ok(())
    }

    async fn region_of(&self, account: &str, conference: &str) -> Option<String> {
        if let Some(region) = self.regions.lock().unwrap().get(conference) {
            return Some(region.clone());
        }
        let mut why = "Twilio lists no such conference";
        for status in ["in-progress", "completed"] {
            let path = format!("/2010-04-01/Accounts/{account}/Conferences.json");
            let ask = Call::new("GET", path).query(json!({"FriendlyName":conference,"Status":status})).timeout(REGION_ASK_MS);
            let Ok(page) = self.request(ask).await else {
                why = "Twilio did not answer";
                continue;
            };
            let Some(region) = page["conferences"][0]["region"].as_str() else { continue };
            if !matches!(region, "us1" | "us2" | "ie1" | "de1" | "sg1" | "br1" | "au1" | "jp1") {
                why = "Twilio named a region without a rate";
                continue;
            }
            let mut regions = self.regions.lock().unwrap();
            if regions.len() >= 5000 {
                regions.shift_remove_index(0);
            }
            regions.insert(conference.into(), region.into());
            return Some(region.to_owned());
        }
        log(Severity::Warning, "conference region unknown", json!({"conference":conference,"why":why}));
        None
    }

    async fn conference(&self, row: &CallRow) -> Result<(), TwilioError> {
        if row.conference {
            return Ok(());
        }
        let calls = format!("/2010-04-01/Accounts/{}/Calls", row.account_sid);
        self.in_conference(&row.call_sid).await?;
        let page = self
            .request(Call::new("GET", format!("{calls}.json")).query(json!({"ParentCallSid":row.call_sid,"Status":"in-progress"})))
            .await?;
        for leg in page["calls"].as_array().into_iter().flatten() {
            let Some(sid) = leg["sid"].as_str() else { continue };
            let agent = leg["to"].as_str().is_some_and(|to| to.starts_with("sip:"));
            let to = leg["to"].as_str().map(party).unwrap_or_else(|| "contact".to_owned());
            let join = self.join_twiml(&row.call_sid, &to, !agent && !to.starts_with("user:"));
            let mut form = json!({"Twiml":format!("<Response>{join}</Response>")});
            if agent {
                form["StatusCallback"] = json!(self.voice_url(VOICE_STATUS_PATH, &[("leg", "sip"), ("ref", &row.call_sid)], None));
                form["StatusCallbackMethod"] = json!("POST");
            }
            self.request(Call::new("POST", format!("{calls}/{sid}.json")).form(form)).await?;
        }
        Ok(())
    }

    async fn conference_sid(&self, row: &CallRow) -> Result<Option<String>, TwilioError> {
        let path = format!("/2010-04-01/Accounts/{}/Conferences.json", row.account_sid);
        let page = self
            .request(Call::new("GET", path).query(json!({"FriendlyName":conference_of(&row.call_sid),"Status":"in-progress"})))
            .await?;
        Ok(page["conferences"][0]["sid"].as_str().map(str::to_owned))
    }

    async fn everybody_left(&self, row: &CallRow, rung: &str) -> Result<bool, TwilioError> {
        let ask = |path: String, query: Value| self.request(Call::new("GET", format!("/2010-04-01/Accounts/{}/{path}.json", row.account_sid)).query(query).timeout(BEGIN_WITHIN));
        let first = ask(format!("Calls/{}", row.call_sid), json!({})).await?;
        if first["status"].as_str().and_then(status_event).is_none() {
            return Ok(false);
        }
        let lines = ask("Calls".into(), json!({"ParentCallSid":row.call_sid,"Status":"in-progress"})).await?;
        if lines["calls"].as_array().is_none_or(|lines| !lines.is_empty()) {
            return Ok(false);
        }
        let open = ask("Conferences".into(), json!({"FriendlyName":conference_of(&row.call_sid),"Status":"in-progress"})).await?;
        let Some(conference) = open["conferences"][0]["sid"].as_str() else { return Ok(true) };
        let on = ask(format!("Conferences/{conference}/Participants"), json!({})).await?;
        Ok(on["participants"].as_array().is_some_and(|on| on.iter().all(|p| p["call_sid"] == rung)))
    }

    async fn joined(&self, row: &CallRow, change: &CallControl, seconds: u64) -> Result<Option<(String, Option<String>)>, TwilioError> {
        let until = Instant::now() + Duration::from_secs(seconds);
        let mut pause = Duration::from_millis(250);
        let mut seen = None;
        let wanted = |p: &&Value| {
            p["label"].as_str().is_some_and(|label| match change {
                CallControl::Mute { to, .. } => to.as_ref().map_or(label.starts_with("user:"), |to| label == party(to)),
                CallControl::Hold { .. } => p["end_conference_on_exit"] == true,
                CallControl::Leave { to } => label == party(to),
                _ => true,
            })
        };
        loop {
            if let Some(sid) = self.conference_sid(row).await? {
                let path = format!("/2010-04-01/Accounts/{}/Conferences/{sid}/Participants.json", row.account_sid);
                let page = self.request(Call::new("GET", path)).await?;
                let who = page["participants"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(wanted)
                    .find_map(|p| p["call_sid"].as_str());
                seen = Some((sid, who.map(str::to_owned)));
                if who.is_some() {
                    return Ok(seen);
                }
            }
            if Instant::now() + pause > until {
                return Ok(seen);
            }
            sleep(pause).await;
            pause = (pause * 2).min(Duration::from_secs(1));
        }
    }

    async fn stop_recording(&self, on: &str, sid: &str) -> Result<(), TwilioError> {
        let path = format!("{on}/Recordings/{sid}.json");
        match self.request(Call::new("POST", path).form(json!({"Status":"stopped"}))).await {
            Err(e) if e.code.as_deref() == Some("21220") => Ok(()),
            done => done.map(drop),
        }
    }

    async fn begin_recording(&self, account: &str, leg: &str, sid: &str, named: Option<&str>) -> Result<(), TwilioError> {
        let path = format!("/2010-04-01/Accounts/{account}/Calls/{leg}/Recordings.json");
        self.request(Call::new("POST", path).timeout(BEGIN_WITHIN).form(json!({
            "RecordingTrack":"both","RecordingChannels":"dual","RecordingStatusCallback":self.voice_url(RECORDING_PATH, &[("ref", sid)], named),
            "RecordingStatusCallbackEvent":"in-progress completed"
        })))
        .await
        .map(drop)
    }

    async fn stop_call(&self, row: &CallRow) -> Result<(), TwilioError> {
        let calls = format!("/2010-04-01/Accounts/{}/Calls", row.account_sid);
        self.stop_recording(&format!("{calls}/{}", row.call_sid), "Twilio.CURRENT").await?;
        if row.kind == "inbound" {
            return Ok(());
        }
        let page = self
            .request(Call::new("GET", format!("{calls}.json")).query(json!({"ParentCallSid":row.call_sid,"Status":"in-progress"})))
            .await?;
        for leg in page["calls"].as_array().into_iter().flatten().filter(|leg| leg["to"].as_str().is_some_and(|to| to.starts_with('+'))) {
            if let Some(sid) = leg["sid"].as_str() {
                self.stop_recording(&format!("{calls}/{sid}"), "Twilio.CURRENT").await?;
            }
        }
        Ok(())
    }

    async fn change_call(&self, row: &CallRow, change: &CallControl, moved: &mut bool, over: &mut bool) -> Result<Done<Nothing, NotDone>, TwilioError> {
        let reference = &row.call_sid;
        let base = format!("/2010-04-01/Accounts/{}", row.account_sid);
        let call = format!("{base}/Calls/{reference}");
        let refused = |reason: &str| Done::Not(NotDone::new(reason));
        match change {
            CallControl::Hangup => {
                let ended = self.request_twice(|| Call::new("POST", format!("{call}.json")).form(json!({"Status":"completed"}))).await;
                let gone = matches!(&ended, Err(e) if e.code.as_deref() == Some("21220"));
                let conference = if row.conference { self.conference_sid(row).await } else { Ok(None) };
                *over = gone && !matches!(conference, Ok(Some(_)));
                match conference? {
                    Some(sid) => {
                        self.request_twice(|| Call::new("POST", format!("{base}/Conferences/{sid}.json")).form(json!({"Status":"completed"})))
                            .await?;
                    }
                    None if gone => {}
                    None => {
                        ended?;
                    }
                }
            }
            CallControl::Redirect { instructions, call_id, .. } => {
                let twiml = self.real_twiml(instructions, reference, call_id.as_deref());
                if let Err(e) = self.stop_recording(&call, "Twilio.CURRENT").await {
                    report_error("twilio", &format!("twilio: the recording of call {reference} was not ended ({})", reason(&e)));
                }
                self.request(Call::new("POST", format!("{call}.json")).form(json!({"Twiml":format!("<Response>{twiml}</Response>")})))
                    .await?;
            }
            CallControl::StopRecording { transcript } => {
                self.execute("UPDATE twilio.calls SET unrecorded = true WHERE call_sid = $1", params![reference]).await?;
                self.stop_call(row).await?;
                if *transcript == Some(true) {
                    let _ = self
                        .request(Call::new("POST", format!("{call}/Transcriptions/transcript.json")).form(json!({"Status":"stopped"})))
                        .await;
                }
            }
            CallControl::Connect { .. } => {}
            CallControl::Digits { .. } => return Ok(refused("Keys are pressed on the softphone itself.")),
            CallControl::Bridge { reference: other, .. } => {
                self.in_conference(reference).await?;
                self.execute(
                    "UPDATE twilio.calls SET joins = $2, unrecorded = unrecorded OR $3 WHERE call_sid = $1",
                    params![other, conference_of(reference), row.unrecorded],
                )
                .await?;
            }
            CallControl::Leg { leg } => {
                if leg.apart.is_none() {
                    if let Err(e) = self.conference(row).await {
                        return Ok(refused(&reason(&e)));
                    }
                    *moved = true;
                }
                let to = match identity_of(&leg.to) {
                    Some(identity) => client_of(&identity, leg.call_id.as_deref()),
                    None if !dialable(&leg.to) => return Ok(refused(&not_dialable(&leg.to))),
                    None => leg.to.clone(),
                };
                let transfer = leg.kind == CallLegKind::Transfer;
                let mut query = vec![("leg", "added"), ("ref", reference), ("to", leg.to.as_str())];
                let said = match &leg.notice {
                    Some(notice) => Some(self.store.put_media("text/xml", notice.as_bytes()).await?),
                    None => None,
                };
                if let Some(RingApart { until, line }) = &leg.apart {
                    let until = until.to_string();
                    let mut answered = vec![("step", "taken"), ("ref", reference), ("to", leg.to.as_str()), ("line", line.as_str()), ("until", until.as_str())];
                    answered.extend(said.as_deref().map(|said| ("notice", said)));
                    query.push(("ring", until.as_str()));
                    let rung = self
                        .request(Call::new("POST", format!("{base}/Calls.json")).form(json!({
                            "From":row.number,"To":to,"Timeout":20,"Url":self.voice_url(VOICE_PATH, &answered, None),
                            "StatusCallback":self.voice_url(VOICE_STATUS_PATH, &query, None),"StatusCallbackMethod":"POST"
                        })))
                        .await?;
                    if let Some(sid) = rung["sid"].as_str() {
                        self.keep_leg(sid, &row.account_sid, &leg.to, reference).await?;
                    }
                    return Ok(Done::Ok(Nothing {}));
                }
                if let Some(said) = &said {
                    query.push(("notice", said));
                }
                if !transfer {
                    query.push(("joins", "1"));
                }
                let ends = self.voice_url(VOICE_STATUS_PATH, &query, None);
                let path = format!("{base}/Conferences/{}/Participants.json", conference_of(reference));
                let told: &[&str] = if transfer || leg.notice.is_some() { &["answered", "completed"] } else { &["completed"] };
                let rung = self.request(Call::new("POST", path).form(json!({
                    "From":row.number,"To":to,"Label":leg.to,"Timeout":20,"EarlyMedia":true,"EndConferenceOnExit":false,
                    "Beep":"false","StatusCallback":ends,"StatusCallbackMethod":"POST","StatusCallbackEvent":told
                })))
                .await?;
                if let Some(sid) = rung["call_sid"].as_str() {
                    self.keep_leg(sid, &row.account_sid, &leg.to, reference).await?;
                }
                if let Some(sid) = rung["call_sid"].as_str()
                    && self.everybody_left(row, sid).await.unwrap_or(false)
                    && self.request(Call::new("POST", format!("{base}/Calls/{sid}.json")).form(json!({"Status":"completed"})).timeout(BEGIN_WITHIN)).await.is_ok()
                {
                    return Ok(refused("The call has ended."));
                }
            }
            CallControl::Leave { .. } if !row.conference => {}
            CallControl::Leave { .. } | CallControl::Mute { .. } | CallControl::Hold { .. } | CallControl::Tone { .. } => {
                self.conference(row).await?;
                *moved = true;
                let leaves = matches!(change, CallControl::Leave { .. });
                let on = self.joined(row, change, if leaves { 2 } else { 8 }).await?;
                if leaves && on.as_ref().is_none_or(|(_, who)| who.is_none()) {
                    return Ok(Done::Ok(Nothing {}));
                }
                let Some((conference, joined)) = on else {
                    return Ok(refused(
                        "Nobody has joined the call yet, so there is nobody on it to change. Try again once it is answered.",
                    ));
                };
                let Some(sid) = joined else {
                    return Ok(refused(if matches!(change, CallControl::Mute { .. }) {
                        "Your line has not joined the call yet. Try again in a moment."
                    } else {
                        "The person on the call has not joined it yet. Try again in a moment."
                    }));
                };
                let conf = format!("{base}/Conferences/{conference}");
                let path = format!("{conf}/Participants/{sid}.json");
                let request = || match change {
                    CallControl::Tone { .. } => {
                        Call::new("POST", format!("{conf}.json")).form(json!({"AnnounceUrl":format!("{}{VOICE_PATH}/tone",self.hook_base),"AnnounceMethod":"POST"}))
                    }
                    CallControl::Leave { .. } => Call::new("DELETE", path.as_str()),
                    CallControl::Mute { on, .. } => Call::new("POST", path.as_str()).form(json!({"Muted":on})),
                    CallControl::Hold { on } => Call::new("POST", path.as_str()).form(json!({
                        "Hold":on,"HoldUrl":on.then_some(self.settings.hold_music.as_deref().unwrap_or(HOLD_MUSIC)),"HoldMethod":on.then_some("GET")
                    })),
                    _ => unreachable!(),
                };
                let done = if leaves || matches!(change, CallControl::Hold { on: false }) { self.request_twice(request).await } else { self.request(request()).await };
                match done {
                    Err(e) if leaves && e.code.as_deref() == Some("20404") => {}
                    done => {
                        done?;
                    }
                }
            }
        }
        Ok(Done::Ok(Nothing {}))
    }

    pub(crate) async fn control(&self, reference: &str, change: &CallControl, told: bool) -> Result<Done<Nothing, NotDone>, Error> {
        let Some(row) = self.stored_call(reference).await? else {
            return Ok(Done::Not(NotDone::new("The carrier does not know this call.")));
        };
        let (mut moved, mut over) = (false, false);
        let mut outcome = match self.change_call(&row, change, &mut moved, &mut over).await {
            Ok(done) => done,
            Err(e) => Done::Not(not_done(
                &e,
                match change {
                    CallControl::Leg { leg } => Some(leg.to.as_str()),
                    _ => None,
                },
            )),
        };
        if moved && let Done::Not(ref mut failure) = outcome {
            failure.moved = Some(true);
        }
        if over && told {
            if !self.ask_call(reference).await.unwrap_or(false) {
                let unsaid = "The carrier has not said yet how this call ended. Try again in a minute.";
                return Err(ToolError::new(ErrorCode::OperationInProgress, unsaid).into());
            }
            outcome = Done::Ok(Nothing {});
        }
        Ok(outcome)
    }
}

struct VoicePost<'a> {
    twilio: &'a Twilio,
    params: &'a Value,
    secret: Option<&'a str>,
    query: Value,
}

struct Report {
    status: StatusCode,
    instructions: String,
    call: Option<String>,
}

impl Report {
    fn refused(status: StatusCode) -> Self {
        Self {
            status,
            instructions: String::new(),
            call: None,
        }
    }
    fn response(&self) -> Response {
        if self.status.is_success() {
            StatusCode::NO_CONTENT.into_response()
        } else {
            self.status.into_response()
        }
    }
}

impl Twilio {
    pub(crate) async fn voice_route(self: &Arc<Self>, request: &Incoming) -> Result<Response, Error> {
        let path = request.url.path();
        if path == "/twilio/voice/tone" {
            return Ok(xml(r#"<Play digits="w9"/>"#));
        }
        if path == "/twilio/voice/notice" {
            let token = request.url.query_pairs().find(|(key, _)| key == "say").map(|(_, value)| value.into_owned()).unwrap_or_default();
            let said = self.store.media(&token).await?;
            return Ok(xml(&said.map(|file| String::from_utf8_lossy(&file.content).into_owned()).unwrap_or_default()));
        }
        let Some(verified) = self.verified_post(request, path).await? else {
            return Ok(StatusCode::FORBIDDEN.into_response());
        };
        let mut query = serde_json::Map::new();
        for (k, v) in request.url.query_pairs() {
            query.entry(k.into_owned()).or_insert_with(|| Value::String(v.into_owned()));
        }
        let post = VoicePost {
            twilio: self,
            params: &verified.params,
            secret: verified.account.secrets.first().map(String::as_str),
            query: Value::Object(query),
        };
        match path {
            VOICE_PATH => post.voice().await,
            VOICE_STATUS_PATH => post.status().await,
            RECORDING_PATH => post.recording().await,
            TRANSCRIPTION_PATH => post.transcription().await,
            _ => Ok(StatusCode::FORBIDDEN.into_response()),
        }
    }

    async fn still_to_do(&self, reference: &str, change: &CallControl) -> Result<bool, TwilioError> {
        let Some(row) = self.stored_call(reference).await? else { return Ok(false) };
        let Some(conference) = self.conference_sid(&row).await? else { return Ok(false) };
        let path = format!("/2010-04-01/Accounts/{}/Conferences/{conference}/Participants.json", row.account_sid);
        let page = self.request(Call::new("GET", path)).await?;
        Ok(page["participants"].as_array().into_iter().flatten().any(|p| match change {
            CallControl::Leave { to } => p["label"].as_str() == Some(party(to).as_str()),
            _ => p["end_conference_on_exit"] == true && p["hold"] == true,
        }))
    }

    async fn asked_control(&self, reference: &str, change: &CallControl) -> Option<String> {
        match Box::pin(self.control(reference, change, false)).await {
            Ok(Done::Ok(_)) => None,
            Ok(Done::Not(answer)) => Some(answer.reason),
            Err(error) => Some(format!("Error: {error}")),
        }
    }
}

impl VoicePost<'_> {
    fn get(&self, key: &str) -> &str {
        self.params[key].as_str().unwrap_or_default()
    }
    fn query(&self, key: &str) -> Option<&str> {
        self.query[key].as_str()
    }
    fn named(&self) -> Option<&str> {
        self.query("call").filter(|id| OUR_CALL.is_match(id))
    }
    fn with_name(&self, mut data: Value) -> Value {
        if let Some(id) = self.named() {
            data["callId"] = json!(id);
        }
        data
    }
    fn number(&self, key: &str) -> u64 {
        self.get(key).parse().unwrap_or(0)
    }
    fn reference(&self) -> &str {
        self.query("ref").unwrap_or_else(|| self.get("CallSid"))
    }

    fn key(&self, step: &str) -> String {
        let mut pairs: Vec<_> = self
            .params
            .as_object()
            .into_iter()
            .flatten()
            .map(|(k, v)| (k.as_str(), v.as_str().unwrap_or_default()))
            .collect();
        pairs.sort_by_cached_key(|(k, v)| format!("{k},{v}").encode_utf16().collect::<Vec<_>>());
        let digest = sha256_hex(&stringify(&json!(pairs)));
        format!("{}:{step}:{}", self.get("CallSid"), &digest[..24])
    }

    async fn report(&self, step: &str, mut data: Value) -> Result<Report, Error> {
        if let Some(at) = self.query("at") {
            data["at"] = json!(at);
        }
        let Some(secret) = self.secret else { return Ok(Report::refused(StatusCode::FORBIDDEN)) };
        let event = data["event"].as_str().unwrap_or_default().to_owned();
        let (status, body) = self.twilio.phone_event(self.get("AccountSid"), secret, &self.key(step), "call", data).await?;
        if !(200..300).contains(&status) {
            let code = body["error"]["code"].as_str();
            let message = slice(body["error"]["message"].as_str().unwrap_or_default(), 0, Some(300));
            report_error(
                "twilio",
                &format!(
                    "twilio: phone.events.receive refused a call's {event} report ({status} {}): {message}",
                    code.unwrap_or_default()
                ),
            );
            return Ok(Report::refused(if refused_for_now(status, code) {
                StatusCode::SERVICE_UNAVAILABLE
            } else {
                StatusCode::FORBIDDEN
            }));
        }
        for ask in body["data"]["controls"].as_array().into_iter().flatten() {
            let Some(reference) = ask["ref"].as_str() else { continue };
            let change = &ask["change"];
            let parsed = match change["kind"].as_str() {
                Some("hangup") => CallControl::Hangup,
                Some("bridge") if change["ref"].is_string() => CallControl::Bridge {
                    reference: change["ref"].as_str().unwrap_or_default().into(),
                    notice: change["notice"] == true,
                },
                Some("leave") => CallControl::Leave { to: change["to"].as_str().unwrap_or_default().into() },
                Some("hold") => CallControl::Hold { on: change["on"] == true },
                _ => continue,
            };
            if let Some(why) = self.twilio.asked_control(reference, &parsed).await {
                report_error("twilio", &format!("twilio: a change the phone module asked of call {reference} was not made: {why}"));
                let (step, not_done) = match &parsed {
                    CallControl::Leave { to } => (format!("leave-not-done:{to}"), json!({"carrierCallId":reference,"event":"leave-not-done","leg":to})),
                    CallControl::Hold { on: false } => ("hold-not-lifted".to_owned(), json!({"carrierCallId":reference,"event":"hold-not-lifted"})),
                    _ => continue,
                };
                if self.twilio.still_to_do(reference, &parsed).await.unwrap_or(false) {
                    Box::pin(self.report(&step, not_done)).await?;
                }
                continue;
            }
            if let CallControl::Bridge { reference: other, .. } = &parsed
                && let Some(row) = self.twilio.stored_call(other).await?.filter(|row| row.unrecorded)
                && let Err(e) = self.twilio.stop_call(&row).await
            {
                report_error("twilio", &format!("twilio: the recording of call {other} was not stopped ({})", reason(&e)));
                Box::pin(self.report("recording-not-stopped", json!({"carrierCallId":reference,"event":"recording-not-stopped"}))).await?;
            }
        }
        Ok(Report {
            status: StatusCode::OK,
            instructions: body["data"]["instructions"].as_str().unwrap_or_default().to_owned(),
            call: body["data"]["callId"].as_str().map(str::to_owned),
        })
    }

    async fn known(&self) -> Result<Option<CallRow>, Error> {
        let sid = self.get("CallSid");
        let row = self.twilio.stored_call(sid).await?;
        if row.is_some() || self.named().is_none() || self.params.get("ParentCallSid").is_some() {
            return Ok(row);
        }
        let kind = if leg_of(self.get("To")).is_some() { "user" } else { "call" };
        self.twilio.keep_call(sid, self.get("AccountSid"), kind, &party(self.get("From"))).await?;
        self.twilio.stored_call(sid).await
    }

    async fn why_not_dialled(&self, number: &str) -> Result<Option<String>, Error> {
        if let Some(reason) = dial_refusal(self.params["ErrorCode"].as_str(), number) {
            return Ok(Some(reason));
        }
        let Some(iso) = phone_country(number) else { return Ok(None) };
        let account = self.get("AccountSid");
        let connection = self.twilio.find_connection(account).await?;
        let Some(token) = connection.as_ref().and_then(|c| c.secrets.first()) else {
            return Ok(None);
        };
        let country = self
            .twilio
            .request(Call::new("GET", format!("/v1/DialingPermissions/Countries/{iso}")).host("voice").auth(account, token))
            .await;
        if country.is_ok_and(|c| c["low_risk_numbers_enabled"] == false) {
            return Ok(dial_refusal(Some("13227"), number));
        }
        Ok(None)
    }

    async fn answered_by(&self) -> Result<String, Error> {
        if !self.get("AnsweredBy").is_empty() {
            return Ok(self.get("AnsweredBy").to_owned());
        }
        let path = format!("/2010-04-01/Accounts/{}/Calls/{}.json", self.get("AccountSid"), self.get("CallSid"));
        let call = self.twilio.request(Call::new("GET", path)).await?;
        Ok(call["answered_by"].as_str().unwrap_or_default().to_owned())
    }

    async fn begin(&self, reference: &str, sid: &str) -> Result<(), Error> {
        if let Some(row) = self.twilio.stored_call(reference).await?.filter(|row| !row.unrecorded) {
            let leg = if row.kind == "inbound" { reference } else { sid };
            self.twilio.begin_recording(&row.account_sid, leg, reference, self.named()).await?;
        }
        Ok(())
    }

    async fn voice(&self) -> Result<Response, Error> {
        let sid = self.get("CallSid");
        let reference = self.reference();
        let step = self.query("step").unwrap_or("ring");
        let twilio = self.twilio;
        match step {
            "ring" => {
                let to = party(self.get("To"));
                twilio.keep_call(sid, self.get("AccountSid"), "inbound", &to).await?;
                let channel = if self.get("To").starts_with("sip:") { "whatsapp" } else { "call" };
                let r = self
                    .report(
                        step,
                        json!({"carrierCallId":sid,"event":"ringing","from":party(self.get("From")),"to":to,"channel":channel}),
                    )
                    .await?;
                Ok(if r.status.is_success() {
                    xml(&twilio.real_twiml(&r.instructions, sid, r.call.as_deref()))
                } else {
                    r.response()
                })
            }
            "user" | "room" => {
                let to = self.query("to").unwrap_or_default();
                let from = attr(self.query("from").unwrap_or_default());
                let row = self.known().await?;
                let allowed = !row.is_some_and(|r| r.unrecorded);
                let named = self.named();
                let records = self.query("record") == Some("1") && allowed;
                let url = |path, query: &[(&str, &str)]| attr(&twilio.voice_url(path, query, named));
                let status = url(VOICE_STATUS_PATH, &[("leg", "person"), ("ref", sid)]);
                if step == "user" {
                    let mut asked = vec![("step", "answer"), ("ref", sid), ("leg", to)];
                    if records {
                        asked.push(("record", "1"));
                    }
                    let answered = url(VOICE_PATH, &asked);
                    let action = url(VOICE_PATH, &[("step", "dial"), ("ref", sid), ("leg", to)]);
                    let live = if self.query("transcribe") == Some("1") && allowed {
                        twilio.live_start(sid, "business", named)
                    } else {
                        String::new()
                    };
                    return Ok(xml(&format!(
                        r#"{live}<Dial callerId="{from}" timeout="30" action="{action}"><Number url="{answered}" statusCallback="{status}" statusCallbackMethod="POST" statusCallbackEvent="completed">{}</Number></Dial>"#,
                        attr(to)
                    )));
                }
                let ring = self
                    .query("ring")
                    .filter(|s| (1..=3).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()))
                    .unwrap_or("30");
                let action = url(VOICE_PATH, &[("step", "dial"), ("ref", sid), ("leg", to), ("room", "1")]);
                let amd = url(VOICE_STATUS_PATH, &[("amd", "1"), ("ref", sid)]);
                let begin = if records { format!(r#" url="{}""#, attr(&twilio.begin_url(sid, named))) } else { String::new() };
                Ok(xml(&format!(
                    r#"<Dial callerId="{from}" timeout="{ring}" action="{action}"><Number{begin} statusCallback="{status}" statusCallbackMethod="POST" statusCallbackEvent="initiated ringing answered completed" machineDetection="DetectMessageEnd" amdStatusCallback="{amd}" amdStatusCallbackMethod="POST">{}</Number></Dial>"#,
                    attr(to)
                )))
            }
            "answer" => {
                let leg = self.query("leg");
                if leg.is_none() {
                    self.known().await?;
                }
                let mut data = json!({"carrierCallId":reference,"event":"answered","leg":leg.map(str::to_owned).unwrap_or_else(||party(self.get("To")))});
                if let Some(by) = self.params["AnsweredBy"].as_str().filter(|s| *s != "unknown") {
                    data["answeredBy"] = json!(if by == "human" { "human" } else { "machine" });
                }
                let r = self.report(step, self.with_name(data)).await?;
                if !r.status.is_success() {
                    return Ok(r.response());
                }
                let row = if leg.is_none() { self.known().await? } else { twilio.stored_call(sid).await? };
                let mut out = twilio.real_twiml(&r.instructions, reference, r.call.as_deref());
                let records = self.query("record") == Some("1") && !row.as_ref().is_some_and(|row| row.unrecorded) && !out.contains("<Hangup/>");
                let told = out.find("</Say>").filter(|_| out.starts_with("<Say")).map_or(0, |at| at + "</Say>".len());
                if let Some(row) = row {
                    if let Some(joins) = row.joins.filter(|s| !s.is_empty()) {
                        out.push_str(&format!(
                            r#"<Dial><Conference participantLabel="contact" endConferenceOnExit="true" beep="false">{}</Conference></Dial>"#,
                            attr(&joins)
                        ));
                    } else if row.kind == "user" && out.is_empty() {
                        twilio.in_conference(sid).await?;
                        out = twilio.join_twiml(sid, leg_of(self.get("To")).as_deref().unwrap_or("user"), false);
                    }
                }
                if records && leg.is_none() {
                    out.insert_str(told, &twilio.start_recording(sid, self.named()));
                } else if records {
                    out.push_str(&format!(r#"<Redirect method="POST">{}</Redirect>"#, attr(&twilio.begin_url(reference, self.named()))));
                }
                Ok(xml(&out))
            }
            "begin" => {
                if let Err(e) = self.begin(reference, sid).await {
                    report_error("twilio", &format!("twilio: the recording of call {reference} did not start ({e})"));
                    let told = self.report("recording-not-started", self.with_name(json!({"carrierCallId":reference,"event":"recording-not-started"}))).await;
                    if let Err(e) = told {
                        report_error("twilio", &format!("twilio: call {reference} still shows a recording that did not start ({e})"));
                    }
                }
                Ok(xml(""))
            }
            "taken" => self.taken(reference).await,
            "moved" if twilio.stored_call(reference).await?.is_some_and(|row| row.conference) => Ok(xml(&twilio.join_quietly(reference, "contact", true))),
            "moved" => Ok(xml(NOT_PUT_THROUGH)),
            "dial" => {
                if let Some(row) = twilio.stored_call(reference).await?.filter(|row| row.conference) {
                    let handed_over = "SELECT 1 AS n FROM twilio.calls WHERE joins = $1 AND conference";
                    if self.get("To").starts_with("sip:") && !twilio.query(handed_over, params![format!("leg:{reference}")]).await?.is_empty() {
                        return Ok(xml("<Hangup/>"));
                    }
                    let contact = row.kind == "inbound" || (row.kind == "call" && !self.get("To").starts_with("sip:"));
                    let label = if contact {
                        "contact".into()
                    } else {
                        leg_of(self.get("To")).or_else(|| self.get("To").starts_with("sip:").then(|| party(self.get("To")))).unwrap_or_else(|| "user".into())
                    };
                    return Ok(xml(&twilio.join_twiml(reference, &label, contact)));
                }
                let event = match self.params["DialCallStatus"].as_str().unwrap_or("completed") {
                    "answered" | "completed" => "completed",
                    "busy" => "busy",
                    "failed" => "failed",
                    _ => "no-answer",
                };
                let mut data = json!({"carrierCallId":reference,"event":event});
                if event == "completed" {
                    data["durationSeconds"] = json!(self.number("DialCallDuration"));
                } else if let Some(leg) = self.query("leg") {
                    data["leg"] = json!(leg);
                    if event == "failed"
                        && !leg.starts_with("user:")
                        && let Some(reason) = self.why_not_dialled(leg).await?
                    {
                        data["reason"] = json!(reason);
                    }
                }
                data["dial"] = json!(true);
                if let Some(leg_sid) = self.params.get("DialCallSid") {
                    data["legRef"] = leg_sid.clone();
                }
                let r = self.report(step, self.with_name(data)).await?;
                if !r.status.is_success() {
                    return Ok(r.response());
                }
                if event == "completed" {
                    return Ok(xml("<Hangup/>"));
                }
                Ok(self.instructions_or_hangup(&r))
            }
            "gather" => {
                let digits = if self.query("empty") == Some("1") { "" } else { self.get("Digits") };
                let r = self.report(step, json!({"carrierCallId":reference,"event":"digits","digits":digits})).await?;
                Ok(self.instructions_or_hangup(&r))
            }
            "recorded" => Ok(xml("<Hangup/>")),
            "drop" => {
                let spoken = match self.query("say").filter(|_| self.get("AnsweredBy").starts_with("machine_end")) {
                    Some(token) => twilio.store.media(token).await?,
                    None => None,
                };
                Ok(xml(&spoken.map_or("<Hangup/>".into(), |s| String::from_utf8_lossy(&s.content).into_owned())))
            }
            _ => Ok(StatusCode::FORBIDDEN.into_response()),
        }
    }

    async fn taken(&self, reference: &str) -> Result<Response, Error> {
        let (twilio, sid, account) = (self.twilio, self.get("CallSid"), self.get("AccountSid"));
        let [to, line, until] = ["to", "line", "until"].map(|key| self.query(key).unwrap_or_default());
        let Some(row) = twilio.stored_call(reference).await? else { return Ok(xml("<Hangup/>")) };
        let next = twilio.voice_url(VOICE_PATH, &[("step", "taken"), ("ref", reference), ("to", to), ("line", line), ("until", until)], None);
        if let Some(notice) = self.query("notice")
            && !row.unrecorded
            && let Some(said) = twilio.store.media(notice).await?
        {
            let said = String::from_utf8_lossy(&said.content).into_owned();
            return Ok(xml(&format!(r#"{said}<Redirect method="POST">{}</Redirect>"#, attr(&next))));
        }
        if identity_of(to).is_none() && self.get("Digits") != "1" {
            let ask = r#"<Say loop="2">You have a call. Press 1 to take it.</Say>"#;
            return Ok(xml(&format!(r#"<Gather numDigits="1" input="dtmf" timeout="5" action="{}">{ask}</Gather><Hangup/>"#, attr(&next))));
        }
        let sorry = || Ok(xml(NOT_PUT_THROUGH));
        let ring: u64 = until.parse().unwrap_or(0);
        twilio.keep_leg(sid, account, to, reference).await?;
        let taken = self.report("taken", json!({"carrierCallId":reference,"event":"answered","leg":to,"legRef":sid,"ring":ring})).await?;
        if !taken.status.is_success() {
            return if taken.status == StatusCode::SERVICE_UNAVAILABLE { Ok(taken.response()) } else { sorry() };
        }
        if !row.conference || twilio.conference_sid(&row).await?.is_none() {
            let both = params![reference, sid];
            twilio.execute("UPDATE twilio.calls SET conference = true WHERE call_sid IN ($1, $2)", both).await?;
            let path = format!("/2010-04-01/Accounts/{account}/Calls/{line}.json");
            let moved = Call::new("POST", path.as_str()).form(json!({"Url":twilio.voice_url(VOICE_PATH, &[("step", "moved"), ("ref", reference)], None),"Method":"POST"})).timeout(MOVE_WITHIN);
            if let Err(e) = twilio.request(moved).await
                && (not_done(&e, None).unknown.is_none() || twilio.conference_sid(&row).await.ok().flatten().is_none())
            {
                twilio.execute("UPDATE twilio.calls SET conference = false WHERE call_sid IN ($1, $2)", both).await?;
                let back = self.report("not-taken", json!({"carrierCallId":reference,"event":"leave-not-done","leg":to,"ring":ring})).await?;
                return if back.status.is_success() { sorry() } else { Ok(back.response()) };
            }
            if twilio.stored_call(sid).await?.is_some_and(|row| row.joins.as_deref() == Some("ended")) {
                let _ = twilio.request_twice(|| Call::new("POST", path.as_str()).form(json!({"Status":"completed"}))).await;
                return Ok(xml("<Hangup/>"));
            }
        }
        Ok(xml(&twilio.join_quietly(reference, to, false)))
    }

    fn instructions_or_hangup(&self, r: &Report) -> Response {
        if !r.status.is_success() {
            return r.response();
        }
        let out = self.twilio.real_twiml(&r.instructions, self.reference(), r.call.as_deref());
        xml(if out.is_empty() { "<Hangup/>" } else { &out })
    }

    async fn with_region(&self, mut data: Value, conference: Option<&str>) -> Value {
        if let Some(conference) = conference
            && let Some(region) = self.twilio.region_of(self.get("AccountSid"), conference).await
        {
            data["conferenceRegion"] = json!(region);
        }
        data
    }

    async fn tell_joined(&self, reference: &str, to: &str) {
        let Some(notice) = self.query("notice") else { return };
        let twilio = self.twilio;
        let told: Result<(), Error> = async {
            let Some(row) = twilio.stored_call(reference).await?.filter(|row| !row.unrecorded) else { return Ok(()) };
            let Some((conference, Some(who))) = twilio.joined(&row, &CallControl::Leave { to: to.to_owned() }, 8).await.map_err(|e| Error::other(reason(&e)))? else { return Ok(()) };
            let path = format!("/2010-04-01/Accounts/{}/Conferences/{conference}/Participants/{who}.json", row.account_sid);
            let form = json!({"AnnounceUrl":format!("{}{VOICE_PATH}/notice?say={notice}",twilio.hook_base),"AnnounceMethod":"POST"});
            twilio.request(Call::new("POST", path).form(form)).await.map(drop).map_err(|e| Error::other(reason(&e)))
        }
        .await;
        if let Err(error) = told {
            report_error("twilio", &format!("twilio: who joined call {reference} did not hear its notice: {error}"));
        }
    }

    fn with_error(&self, mut data: Value) -> Value {
        if data["event"] == "failed" && !self.get("ErrorMessage").is_empty() {
            data["reason"] = json!(self.get("ErrorMessage"));
        }
        data
    }

    async fn status(&self) -> Result<Response, Error> {
        let sid = self.get("CallSid");
        let status = self.get("CallStatus");
        let leg = self.query("leg");
        let duration = self.number("CallDuration");
        let no_content = || Ok(StatusCode::NO_CONTENT.into_response());
        if leg == Some("sip") && status == "in-progress" {
            if let Some(joined) = self.query("ref") {
                let path = format!("/2010-04-01/Accounts/{}/Calls/{joined}/Transcriptions/transcript.json", self.get("AccountSid"));
                let _ = self.twilio.request(Call::new("POST", path).form(json!({"Status":"stopped"}))).await;
            }
            return no_content();
        }
        if leg == Some("added") && self.twilio.stored_call(sid).await?.is_some_and(|row| row.joins.as_deref() == Some("ended")) {
            return no_content();
        }
        if let Some(step @ ("sip" | "added")) = leg {
            let answered = step == "added" && status == "in-progress";
            if !answered && status_event(status).is_none() {
                return no_content();
            }
            let joined = self.query("ref").unwrap_or_default();
            let to = if step == "sip" {
                "sip".into()
            } else {
                self.query("to").map(str::to_owned).unwrap_or_else(|| party(self.get("To")))
            };
            let mut data = json!({"carrierCallId":joined,"event":"leg-ended","leg":to,"legRef":sid,"durationSeconds":if status=="completed"{duration}else{0}});
            if let Some(ring) = self.query("ring").and_then(|ring| ring.parse::<u64>().ok()) {
                data["ring"] = json!(ring);
            }
            if answered {
                if self.query("joins").is_some() {
                    self.tell_joined(joined, &to).await;
                    return no_content();
                }
                data = json!({"carrierCallId":joined,"event":"answered","leg":to});
            } else if step == "sip" {
                data["moved"] = json!(self.twilio.stored_call(joined).await?.is_some_and(|row| row.conference));
            } else if step == "added"
                && status == "completed"
                && !to.starts_with("first:")
                && self.twilio.stored_call(joined).await?.is_some_and(|row| row.conference)
            {
                data = self.with_region(data, Some(&conference_of(joined))).await;
            }
            let reported = self.report(step, data).await?.response();
            if answered {
                self.tell_joined(joined, &to).await;
            } else if reported.status() != StatusCode::SERVICE_UNAVAILABLE {
                self.twilio.execute("UPDATE twilio.calls SET joins = 'ended' WHERE call_sid = $1 AND joins LIKE 'leg:%'", params![sid]).await?;
            }
            return Ok(reported);
        }
        let amd = self.query("amd") == Some("1");
        let row = if amd && self.query("ref").is_some() { None } else { self.known().await? };
        let machine = self.get("AnsweredBy").starts_with("machine_end");
        if amd {
            if !machine {
                return no_content();
            }
            let data = self.with_name(json!({"carrierCallId":self.reference(),"event":"machine"}));
            return Ok(self.report("amd", data).await?.response());
        }
        let caller = match leg {
            Some("person") => self.query("ref").or(self.params["ParentCallSid"].as_str()),
            None => row.as_ref().filter(|row| matches!(row.kind.as_str(), "inbound" | "call")).map(|row| row.call_sid.as_str()),
            _ => None,
        };
        if let Some(caller) = caller.filter(|_| status_event(status).is_some()) {
            self.let_go(caller).await?;
        }
        if leg == Some("person") {
            let parent = self.query("ref").unwrap_or_else(|| self.get("ParentCallSid"));
            let event = match status {
                "in-progress" => "answered",
                "canceled" => "no-answer",
                _ => match status_event(status) {
                    Some(event) => event,
                    None => return no_content(),
                },
            };
            let mut data = json!({"carrierCallId":parent,"event":event,"leg":party(self.get("To")),"legRef":sid});
            if event == "failed" && let Some(reason) = self.why_not_dialled(&party(self.get("To"))).await? {
                data["reason"] = json!(reason);
            }
            if event == "completed" {
                data["durationSeconds"] = json!(duration);
            }
            let r = self.report("person", self.with_name(self.with_error(data))).await?;
            if !r.status.is_success() && event == "answered" {
                let done = match self.twilio.asked_control(parent, &CallControl::Hangup).await {
                    Some(reason) => format!("not hung up ({reason})"),
                    None => "hung up".to_owned(),
                };
                report_error("twilio", &format!("twilio: the person's answer on call {parent} was refused, so the call was {done}"));
            }
            return Ok(r.response());
        }
        let Some(event) = status_event(status) else { return no_content() };
        let has_parent = self.params.get("ParentCallSid").is_some();
        let conference = row.as_ref().filter(|r| r.conference).map(|_| conference_of(sid));
        if leg == Some("room") {
            if has_parent {
                return no_content();
            }
            let data = if event == "completed" {
                json!({"carrierCallId":sid,"event":"completed","leg":"room","durationSeconds":duration})
            } else {
                json!({"carrierCallId":sid,"event":"failed","leg":"room","reason":ROOM_NOT_TAKEN,"durationSeconds":duration})
            };
            let data = self.with_region(self.with_name(data), conference.as_deref()).await;
            return Ok(self.report("room", data).await?.response());
        }
        if row.as_ref().is_some_and(|r| r.kind == "drop") {
            let by = if status == "completed" { self.answered_by().await? } else { String::new() };
            let left = by.starts_with("machine_end");
            let mut data = json!({"carrierCallId":sid,"event":if left{"drop-delivered"}else{"drop-failed"},"durationSeconds":duration});
            if !left {
                data["reason"] = json!(match (status, by.as_str()) {
                    ("completed", "human") => "A person answered, so no voicemail was left.".to_owned(),
                    ("completed", _) => "The end of a voicemail greeting was not heard, so nothing was left.".to_owned(),
                    _ => format!("The call ended {}.", status.replacen('-', " ", 1)),
                });
            }
            return self.drop_ended(data).await;
        }
        if has_parent {
            return no_content();
        }
        if conference.is_some() && row.as_ref().is_some_and(|r| r.kind == "inbound") && self.query("at").is_none() && self.twilio.ask_call(sid).await.unwrap_or(false) {
            return no_content();
        }
        let mut data = self.with_name(self.with_error(json!({"carrierCallId":sid,"event":event,"durationSeconds":duration})));
        if event == "completed" {
            let conference = conference.or_else(|| row.as_ref()?.joins.clone().filter(|joins| joins != "ended"));
            data = self.with_region(data, conference.as_deref()).await;
        }
        Ok(self.report("status", data).await?.response())
    }

    async fn let_go(&self, reference: &str) -> Result<(), Error> {
        for line in self.twilio.query("SELECT call_sid, account_sid FROM twilio.calls WHERE joins = $1", params![format!("leg:{reference}")]).await? {
            let path = format!("/2010-04-01/Accounts/{}/Calls/{}.json", line.string("account_sid"), line.string("call_sid"));
            let _ = self.twilio.request(Call::new("POST", path).form(json!({"Status":"completed"})).timeout(BEGIN_WITHIN)).await;
        }
        Ok(())
    }

    async fn drop_ended(&self, data: Value) -> Result<Response, Error> {
        let told = self.report("drop", data).await?;
        if told.status != StatusCode::SERVICE_UNAVAILABLE {
            self.twilio.call_over(self.get("CallSid")).await?;
        }
        Ok(told.response())
    }

    async fn recording(&self) -> Result<Response, Error> {
        let account = self.get("AccountSid");
        let reference = self.reference();
        if self.get("RecordingStatus") == "in-progress" {
            let row = self.twilio.stored_call(reference).await?;
            let on = self.params["CallSid"]
                .as_str()
                .map(|sid| format!("Calls/{sid}"))
                .or_else(|| self.params["ConferenceSid"].as_str().map(|sid| format!("Conferences/{sid}")));
            let event = if row.is_some_and(|r| r.unrecorded) {
                let (Some(sid), Some(on)) = (self.params["RecordingSid"].as_str(), on) else { return Ok(StatusCode::NO_CONTENT.into_response()) };
                match self.twilio.stop_recording(&format!("/2010-04-01/Accounts/{account}/{on}"), sid).await {
                    Ok(()) => return Ok(StatusCode::NO_CONTENT.into_response()),
                    Err(_) => "recording-not-stopped",
                }
            } else {
                "recording-started"
            };
            self.report(event, self.with_name(json!({"carrierCallId":reference,"event":event}))).await?;
            return Ok(StatusCode::NO_CONTENT.into_response());
        }
        if self.get("RecordingStatus") == "absent" {
            let failed = self.with_name(json!({"carrierCallId":reference,"event":"recording-failed"}));
            return Ok(self.report("recording-failed", failed).await?.response());
        }
        let Some(link) = self.params["RecordingUrl"].as_str().filter(|_| self.get("RecordingStatus") == "completed") else {
            return Ok(StatusCode::NO_CONTENT.into_response());
        };
        let Some(token) = self.secret else { return Ok(StatusCode::FORBIDDEN.into_response()) };
        let voicemail = self.query("voicemail") == Some("1");
        if !self.get("EncryptionDetails").is_empty() {
            let failed = json!({"carrierCallId":reference,"event":"recording-failed","voicemailRecording":voicemail});
            return Ok(self.report("recording-failed", self.with_name(failed)).await?.response());
        }
        let file = match self.twilio.fetch_file(&format!("{link}.mp3"), RECORDING_BYTES, account, token).await {
            Ok(file) => file,
            Err(e) if e.not_account_file => return Ok(StatusCode::FORBIDDEN.into_response()),
            Err(e) => return Err(e.into()),
        };
        let seconds = self.number("RecordingDuration");
        if !file.content_type.starts_with("audio/") || (file.content.len() as u64) < seconds * LEAST_BYTES_A_SECOND {
            return Err(Error::other(format!("twilio: {link} answered {} bytes of {} for {seconds} seconds", file.content.len(), file.content_type)));
        }
        let sum = hex(&sha256(&file.content));
        let event = if voicemail { "voicemail" } else { "recording" };
        let data = self.with_name(json!({
            "carrierCallId":reference,"event":event,"durationSeconds":seconds,
            "recording":{"contentType":"audio/mpeg","contentBase64":STANDARD.encode(file.content),"seconds":seconds}
        }));
        let told = self.report("recording", data).await?;
        if let (Some(call), Some(sid)) = (&told.call, link.rsplit('/').next()) {
            self.twilio.recording_fetched(sid, account, call, &sum).await?;
        }
        Ok(told.response())
    }

    async fn transcription(&self) -> Result<Response, Error> {
        let event = self.get("TranscriptionEvent");
        if event == "transcription-error" {
            report_error(
                "twilio",
                &format!(
                    "twilio: the live transcription of call {} failed ({}): {}",
                    self.query("ref").unwrap_or_default(),
                    self.get("TranscriptionErrorCode"),
                    slice(self.get("TranscriptionError"), 0, Some(300))
                ),
            );
        }
        if event != "transcription-content" || self.get("Final") == "false" {
            return Ok(StatusCode::NO_CONTENT.into_response());
        }
        let transcript = serde_json::from_str::<Value>(self.get("TranscriptionData")).unwrap_or_default();
        let words = trim(transcript["transcript"].as_str().unwrap_or_default());
        let track = self.get("Track");
        if words.is_empty() || !matches!(track, "inbound_track" | "outbound_track") {
            return Ok(StatusCode::NO_CONTENT.into_response());
        }
        let mut data = json!({"carrierCallId":self.reference(),"event":"speech","words":words});
        if (track == "inbound_track") == (self.query("inbound") == Some("business")) {
            data["leg"] = json!("business");
        }
        if let Some(heard) = date_parse(self.get("Timestamp")) {
            data["at"] = json!(iso_ms(heard));
        }
        Ok(self.report("speech", self.with_name(data)).await?.response())
    }
}
