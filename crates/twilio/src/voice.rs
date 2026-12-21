// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};
use std::time::Duration;

use axum::{
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use madops_base::{
    error::Error,
    front::{Incoming, log::report_error},
    identity::crypto::sha256_hex,
    js::date_parse,
    json::{iso_ms, js_number, stringify},
    params,
    seams::declared::{
        Done, Nothing,
        ai::sip_login,
        phone::{CallChannel, CallControl, CallRequest, CarrierRef, CarrierResult, DropRequest, NotDone},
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
    paths::{RECORDING_PATH, TRANSCRIPTION_PATH, VOICE_PATH, VOICE_STATUS_PATH},
};

const RECORDING_BYTES: usize = 40 * 1024 * 1024;
const ROOM_NOT_TAKEN: &str = "The voice room did not take the call, so nobody was called.";
const HOLD_MUSIC: &str = "https://com.twilio.music.classical.s3.amazonaws.com/BusyStrings.mp3";

static OUR_CALL: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i-u)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").unwrap());

pub(crate) fn identity_of(leg: &str) -> Option<String> {
    let id = leg.get(5..)?;
    (leg.get(..5)?.eq_ignore_ascii_case("user:") && OUR_CALL.is_match(id)).then(|| format!("user_{}", id.replace('-', "").to_ascii_lowercase()))
}

fn leg_of(party: &str) -> Option<String> {
    let id = party.strip_prefix("client:").unwrap_or(party).strip_prefix("user_")?;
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
    records: bool,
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

    async fn stored_call(&self, call_sid: &str) -> Result<Option<CallRow>, Error> {
        let rows = self
            .query(
                "SELECT call_sid, account_sid, kind, number, conference, joins, records, unrecorded FROM twilio.calls WHERE call_sid = $1",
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
            records: r.bool("records") == Some(true),
            unrecorded: r.bool("unrecorded") == Some(true),
        }))
    }

    async fn in_conference(&self, call_sid: &str, records: Option<bool>) -> Result<(), Error> {
        self.execute(
            "UPDATE twilio.calls SET conference = true, records = coalesce($2, records) WHERE call_sid = $1",
            params![call_sid, records],
        )
        .await?;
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
        url
    }

    fn live_start(&self, sid: &str, inbound: &str, named: Option<&str>) -> String {
        let callback = attr(&self.voice_url(TRANSCRIPTION_PATH, &[("ref", sid), ("inbound", inbound)], named));
        format!(
            r#"<Start><Transcription name="transcript" track="both_tracks" transcriptionEngine="deepgram" speechModel="nova-3" languageCode="multi" statusCallbackUrl="{callback}"/></Start>"#
        )
    }

    fn recording(&self, sid: &str, named: Option<&str>, enabled: bool, conference: bool) -> String {
        if !enabled {
            return String::new();
        }
        let kind = if conference { "record-from-start" } else { "record-from-answer-dual" };
        let callback = attr(&self.voice_url(RECORDING_PATH, &[("ref", sid)], named));
        format!(r#" record="{kind}" recordingStatusCallback="{callback}" recordingStatusCallbackEvent="in-progress completed""#)
    }

    fn join_twiml(&self, sid: &str, label: &str, ends: bool, records: bool) -> String {
        let recording = self.recording(sid, None, records, true);
        format!(
            r#"<Dial><Conference participantLabel="{}" startConferenceOnEnter="true" endConferenceOnExit="{ends}" beep="false"{recording}>{}</Conference></Dial>"#,
            attr(label),
            conference_of(sid)
        )
    }

    fn real_twiml(&self, twiml: &str, sid: &str) -> String {
        static CLIENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<Client>(user:[^<]+)</Client>").unwrap());
        static DIAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?s)<Dial( timeout="[0-9]+")?>(.*?)</Dial>"#).unwrap());
        static LEG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<Number>([^<]+)</Number>|<Client>([^<]+)</Client>").unwrap());
        static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<Number>([^<]+)</Number>").unwrap());
        static SIP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<Sip>([^<]*)</Sip>").unwrap());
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
        let records = out.contains("<Say>This call is recorded.</Say>") || out.contains(r#"<Dial record="dual">"#);
        let recording = self.recording(sid, None, records, false);
        let out = out.replacen(r#"<Dial record="dual">"#, "<Dial>", 1).replace("<Play>hold-music</Play>", "");
        let out = CLIENT.replace_all(&out, |caps: &Captures| identity_of(&caps[1]).map(|id| format!("<Client>{id}</Client>")).unwrap_or_default());
        let out = DIAL.replace_all(&out, |caps: &Captures| {
            let timeout = caps.get(1).map(|m| m.as_str()).unwrap_or_default();
            let legs = &caps[2];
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
            format!(r#"<Dial{timeout} action="{action}"{recording}>{legs}</Dial>"#)
        });
        let out = NUMBER.replace_all(&out, |caps: &Captures| {
            let to = &caps[1];
            let ends = attr(&self.voice_url(VOICE_STATUS_PATH, &[("leg", "added"), ("ref", sid), ("to", to)], None));
            format!(r#"<Number statusCallback="{ends}" statusCallbackMethod="POST" statusCallbackEvent="completed">{to}</Number>"#)
        });
        let ends = attr(&self.voice_url(VOICE_STATUS_PATH, &[("leg", "sip"), ("ref", sid)], None));
        let out = SIP.replace_all(&out, |caps: &Captures| {
            let address = &caps[1];
            let auth = sip_login(&self.platform.seams, address)
                .map(|login| format!(r#" username="{}" password="{}""#, attr(&login.username), attr(&login.password)))
                .unwrap_or_default();
            format!(r#"<Sip{auth} statusCallback="{ends}" statusCallbackMethod="POST" statusCallbackEvent="completed">{address}</Sip>"#)
        });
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
                json!({"To":format!("client:{user}"),"From":from,"Url":url(VOICE_PATH,&query),"StatusCallback":url(VOICE_STATUS_PATH,&[]),"StatusCallbackMethod":"POST"}),
            )
        } else {
            if call.emergency {
                return Ok(Done::Not(NotDone::new("911 is called from the softphone, never placed by the server.")));
            }
            let mut form = json!({
                "To":target.as_ref().map(|id|format!("client:{id}")).unwrap_or_else(||to.to_owned()),
                "From":from,"Url":url(VOICE_PATH,&[("step","answer")]),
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
                if call.record {
                    form["Record"] = json!(true);
                    form["RecordingChannels"] = json!("dual");
                    form["RecordingStatusCallback"] = json!(url(RECORDING_PATH, &[]));
                    form["RecordingStatusCallbackEvent"] = json!("in-progress completed");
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
        let say = drop.script.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        let form = json!({
            "To":drop.to,"From":drop.from,"Twiml":format!("<Response><Say>{say}</Say><Hangup/></Response>"),
            "MachineDetection":"DetectMessageEnd","StatusCallback":self.voice_url(VOICE_STATUS_PATH,&[],None),"StatusCallbackMethod":"POST"
        });
        Ok(self.place_call(&held.account_sid, "drop", &drop.from, &drop.to, form).await)
    }

    async fn region_of(&self, account: &str, conference: &str) -> Option<String> {
        if let Some(region) = self.regions.lock().unwrap().get(conference) {
            return Some(region.clone());
        }
        let path = format!("/2010-04-01/Accounts/{account}/Conferences.json");
        let page = self.request(Call::new("GET", path).query(json!({"FriendlyName":conference}))).await.ok()?;
        let region = page["conferences"][0]["region"].as_str()?;
        if !matches!(region, "us1" | "us2" | "ie1" | "de1" | "sg1" | "br1" | "au1" | "jp1") {
            return None;
        }
        let mut regions = self.regions.lock().unwrap();
        if regions.len() >= 5000 {
            regions.shift_remove_index(0);
        }
        regions.insert(conference.into(), region.into());
        Some(region.to_owned())
    }

    async fn conference(&self, row: &CallRow) -> Result<(), TwilioError> {
        if row.conference {
            return Ok(());
        }
        let calls = format!("/2010-04-01/Accounts/{}/Calls", row.account_sid);
        let recordings = self.request(Call::new("GET", format!("{calls}/{}/Recordings.json", row.call_sid))).await?;
        let records = recordings["recordings"].as_array().into_iter().flatten().any(|r| r["status"] == "in-progress");
        self.in_conference(&row.call_sid, Some(records)).await?;
        let page = self
            .request(Call::new("GET", format!("{calls}.json")).query(json!({"ParentCallSid":row.call_sid,"Status":"in-progress"})))
            .await?;
        for leg in page["calls"].as_array().into_iter().flatten() {
            let Some(sid) = leg["sid"].as_str() else { continue };
            let to = leg["to"].as_str().map(party).unwrap_or_else(|| "contact".to_owned());
            let join = self.join_twiml(&row.call_sid, &to, !to.starts_with("user:"), records);
            self.request(Call::new("POST", format!("{calls}/{sid}.json")).form(json!({"Twiml":format!("<Response>{join}</Response>")})))
                .await?;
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

    async fn joined(&self, row: &CallRow, change: &CallControl) -> Result<Option<(String, Option<String>)>, TwilioError> {
        let until = Instant::now() + Duration::from_secs(8);
        let mut pause = Duration::from_millis(250);
        let mut seen = None;
        let wanted = |label: &str| match change {
            CallControl::Mute { .. } => label.starts_with("user:"),
            CallControl::Hold { .. } => !label.starts_with("user:"),
            CallControl::Leave { to } => label == to,
            _ => true,
        };
        loop {
            if let Some(sid) = self.conference_sid(row).await? {
                let path = format!("/2010-04-01/Accounts/{}/Conferences/{sid}/Participants.json", row.account_sid);
                let page = self.request(Call::new("GET", path)).await?;
                let who = page["participants"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|p| p["label"].as_str().is_some_and(wanted))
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

    async fn stop_recordings(&self, base: &str) -> Result<(), TwilioError> {
        let page = self.request(Call::new("GET", format!("{base}/Recordings.json"))).await?;
        for r in page["recordings"].as_array().into_iter().flatten() {
            if let Some(sid) = r["sid"].as_str()
                && r["status"] == "in-progress"
            {
                self.request(Call::new("POST", format!("{base}/Recordings/{sid}.json")).form(json!({"Status":"stopped"})))
                    .await?;
            }
        }
        Ok(())
    }

    async fn change_call(&self, row: &CallRow, change: &CallControl, moved: &mut bool) -> Result<Done<Nothing, NotDone>, TwilioError> {
        let reference = &row.call_sid;
        let base = format!("/2010-04-01/Accounts/{}", row.account_sid);
        let call = format!("{base}/Calls/{reference}");
        let refused = |reason: &str| Done::Not(NotDone::new(reason));
        match change {
            CallControl::Hangup => {
                self.request(Call::new("POST", format!("{call}.json")).form(json!({"Status":"completed"}))).await?;
                if row.conference
                    && let Some(sid) = self.conference_sid(row).await?
                {
                    self.request(Call::new("POST", format!("{base}/Conferences/{sid}.json")).form(json!({"Status":"completed"})))
                        .await?;
                }
            }
            CallControl::Redirect { instructions, .. } => {
                let twiml = self.real_twiml(instructions, reference);
                self.request(Call::new("POST", format!("{call}.json")).form(json!({"Twiml":format!("<Response>{twiml}</Response>")})))
                    .await?;
            }
            CallControl::StopRecording { transcript } => {
                self.execute("UPDATE twilio.calls SET records = false, unrecorded = true WHERE call_sid = $1", params![reference])
                    .await?;
                if row.records
                    && let Some(sid) = self.conference_sid(row).await?
                {
                    self.stop_recordings(&format!("{base}/Conferences/{sid}")).await?
                }
                self.stop_recordings(&call).await?;
                if *transcript == Some(true) {
                    let _ = self
                        .request(Call::new("POST", format!("{call}/Transcriptions/transcript.json")).form(json!({"Status":"stopped"})))
                        .await;
                }
            }
            CallControl::Connect { .. } => {}
            CallControl::Digits { .. } => return Ok(refused("Keys are pressed on the softphone itself.")),
            CallControl::Bridge { reference: other, .. } => {
                self.in_conference(reference, None).await?;
                self.execute("UPDATE twilio.calls SET joins = $2 WHERE call_sid = $1", params![other, conference_of(reference)])
                    .await?;
            }
            CallControl::Leg { leg } => {
                if let Err(e) = self.conference(row).await {
                    return Ok(refused(&reason(&e)));
                }
                *moved = true;
                let to = match identity_of(&leg.to) {
                    Some(identity) => format!("client:{identity}"),
                    None if !dialable(&leg.to) => return Ok(refused(&not_dialable(&leg.to))),
                    None => leg.to.clone(),
                };
                let ends = self.voice_url(VOICE_STATUS_PATH, &[("leg", "added"), ("ref", reference), ("to", &leg.to)], None);
                let path = format!("{base}/Conferences/{}/Participants.json", conference_of(reference));
                self.request(Call::new("POST", path).form(json!({
                    "From":row.number,"To":to,"Label":leg.to,"Timeout":20,"EarlyMedia":true,"EndConferenceOnExit":false,
                    "Beep":"false","StatusCallback":ends,"StatusCallbackMethod":"POST","StatusCallbackEvent":"completed"
                })))
                .await?;
            }
            CallControl::Leave { .. } if !row.conference => {}
            CallControl::Leave { .. } | CallControl::Mute { .. } | CallControl::Hold { .. } | CallControl::Tone { .. } => {
                self.conference(row).await?;
                *moved = true;
                let Some((conference, joined)) = self.joined(row, change).await? else {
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
                let request = match change {
                    CallControl::Tone { .. } => {
                        Call::new("POST", format!("{conf}.json")).form(json!({"AnnounceUrl":format!("{}{VOICE_PATH}/tone",self.hook_base),"AnnounceMethod":"POST"}))
                    }
                    CallControl::Leave { .. } => Call::new("DELETE", path),
                    CallControl::Mute { on } => Call::new("POST", path).form(json!({"Muted":on})),
                    CallControl::Hold { on } => Call::new("POST", path).form(json!({
                        "Hold":on,"HoldUrl":on.then_some(self.settings.hold_music.as_deref().unwrap_or(HOLD_MUSIC)),"HoldMethod":on.then_some("GET")
                    })),
                    _ => unreachable!(),
                };
                self.request(request).await?;
            }
        }
        Ok(Done::Ok(Nothing {}))
    }

    pub(crate) async fn control(&self, reference: &str, change: &CallControl) -> Result<Done<Nothing, NotDone>, Error> {
        let Some(row) = self.stored_call(reference).await? else {
            return Ok(Done::Not(NotDone::new("The carrier does not know this call.")));
        };
        let mut moved = false;
        let mut outcome = match self.change_call(&row, change, &mut moved).await {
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
}

impl Report {
    fn refused(status: StatusCode) -> Self {
        Self {
            status,
            instructions: String::new(),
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

    async fn asked_control(&self, reference: &str, change: &CallControl) -> Option<String> {
        match Box::pin(self.control(reference, change)).await {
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

    async fn report(&self, step: &str, data: Value) -> Result<Report, Error> {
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
                _ => continue,
            };
            if let Some(why) = self.twilio.asked_control(reference, &parsed).await {
                report_error("twilio", &format!("twilio: a change the phone module asked of call {reference} was not made: {why}"));
            }
        }
        Ok(Report {
            status: StatusCode::OK,
            instructions: body["data"]["instructions"].as_str().unwrap_or_default().to_owned(),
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
                    xml(&twilio.real_twiml(&r.instructions, sid))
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
                let recording = twilio.recording(sid, named, self.query("record") == Some("1") && allowed, false);
                let url = |path, query: &[(&str, &str)]| attr(&twilio.voice_url(path, query, named));
                let status = url(VOICE_STATUS_PATH, &[("leg", "person"), ("ref", sid)]);
                if step == "user" {
                    let answered = url(VOICE_PATH, &[("step", "answer"), ("ref", sid), ("leg", to)]);
                    let action = url(VOICE_PATH, &[("step", "dial"), ("ref", sid), ("leg", to)]);
                    let live = if self.query("transcribe") == Some("1") && allowed {
                        twilio.live_start(sid, "business", named)
                    } else {
                        String::new()
                    };
                    return Ok(xml(&format!(
                        r#"{live}<Dial callerId="{from}" timeout="30" action="{action}"{recording}><Number url="{answered}" statusCallback="{status}" statusCallbackMethod="POST" statusCallbackEvent="completed">{}</Number></Dial>"#,
                        attr(to)
                    )));
                }
                let ring = self
                    .query("ring")
                    .filter(|s| (1..=3).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()))
                    .unwrap_or("30");
                let action = url(VOICE_PATH, &[("step", "dial"), ("ref", sid), ("leg", to), ("room", "1")]);
                let amd = url(VOICE_STATUS_PATH, &[("amd", "1"), ("ref", sid)]);
                Ok(xml(&format!(
                    r#"<Dial callerId="{from}" timeout="{ring}" action="{action}"{recording}><Number statusCallback="{status}" statusCallbackMethod="POST" statusCallbackEvent="initiated ringing answered completed" machineDetection="DetectMessageEnd" amdStatusCallback="{amd}" amdStatusCallbackMethod="POST">{}</Number></Dial>"#,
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
                let mut out = twilio.real_twiml(&r.instructions, reference);
                if let Some(row) = row {
                    if let Some(joins) = row.joins.filter(|s| !s.is_empty()) {
                        out.push_str(&format!(
                            r#"<Dial><Conference participantLabel="contact" endConferenceOnExit="true" beep="false">{}</Conference></Dial>"#,
                            attr(&joins)
                        ));
                    } else if row.kind == "user" && out.is_empty() {
                        twilio.in_conference(sid, None).await?;
                        out = twilio.join_twiml(sid, leg_of(self.get("To")).as_deref().unwrap_or("user"), false, row.records);
                    }
                }
                Ok(xml(&out))
            }
            "dial" => {
                if let Some(row) = twilio.stored_call(reference).await?.filter(|row| row.conference) {
                    let inbound = row.kind == "inbound";
                    let label = if inbound {
                        "contact".into()
                    } else {
                        leg_of(self.get("To")).unwrap_or_else(|| "user".into())
                    };
                    return Ok(xml(&twilio.join_twiml(reference, &label, inbound, row.records)));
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
            _ => Ok(StatusCode::FORBIDDEN.into_response()),
        }
    }

    fn instructions_or_hangup(&self, r: &Report) -> Response {
        if !r.status.is_success() {
            return r.response();
        }
        let out = self.twilio.real_twiml(&r.instructions, self.reference());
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
        if let Some(step @ ("sip" | "added")) = leg {
            if status_event(status).is_none() {
                return no_content();
            }
            let joined = self.query("ref").unwrap_or_default();
            let to = if step == "sip" {
                "sip".into()
            } else {
                self.query("to").map(str::to_owned).unwrap_or_else(|| party(self.get("To")))
            };
            let mut data = json!({"carrierCallId":joined,"event":"leg-ended","leg":to,"legRef":sid,"durationSeconds":if status=="completed"{duration}else{0}});
            if step == "added" && status == "completed" && !joined.is_empty() {
                data = self.with_region(data, Some(&conference_of(joined))).await;
            }
            return Ok(self.report(step, data).await?.response());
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
            let left = status == "completed" && machine;
            let mut data = json!({"carrierCallId":sid,"event":if left{"drop-delivered"}else{"drop-failed"},"durationSeconds":duration});
            if !left {
                data["reason"] = if status == "completed" {
                    json!("A person answered, so no voicemail was left.")
                } else {
                    json!(format!("The call ended {}.", status.replacen('-', " ", 1)))
                };
            }
            return Ok(self.report("drop", data).await?.response());
        }
        if has_parent {
            return no_content();
        }
        let mut data = self.with_name(self.with_error(json!({"carrierCallId":sid,"event":event,"durationSeconds":duration})));
        if event == "completed" {
            let conference = conference.or_else(|| row.and_then(|r| r.joins));
            data = self.with_region(data, conference.as_deref()).await;
        }
        Ok(self.report("status", data).await?.response())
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
            if row.is_some_and(|r| r.unrecorded)
                && let Some(sid) = self.params["RecordingSid"].as_str()
                && let Some(on) = on
            {
                let path = format!("/2010-04-01/Accounts/{account}/{on}/Recordings/{sid}.json");
                self.twilio.request(Call::new("POST", path).form(json!({"Status":"stopped"}))).await?;
            }
            return Ok(StatusCode::NO_CONTENT.into_response());
        }
        let Some(link) = self.params["RecordingUrl"].as_str().filter(|_| self.get("RecordingStatus") == "completed") else {
            return Ok(StatusCode::NO_CONTENT.into_response());
        };
        let Some(token) = self.secret else { return Ok(StatusCode::FORBIDDEN.into_response()) };
        let file = match self.twilio.fetch_file(&format!("{link}.mp3"), RECORDING_BYTES, account, token).await {
            Ok(file) => file,
            Err(e) if e.not_account_file => return Ok(StatusCode::FORBIDDEN.into_response()),
            Err(e) => return Err(e.into()),
        };
        let seconds = self.number("RecordingDuration");
        let event = if self.query("voicemail") == Some("1") { "voicemail" } else { "recording" };
        let data = self.with_name(json!({
            "carrierCallId":reference,"event":event,"durationSeconds":seconds,
            "recording":{"contentType":"audio/mpeg","contentBase64":STANDARD.encode(file.content),"seconds":seconds}
        }));
        Ok(self.report("recording", data).await?.response())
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
