// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Mutex;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use madops_base::error::Error;
use madops_base::front::Incoming;
use madops_base::ids::is_uuid;
use madops_base::js::{date_parse, truthy};
use madops_base::json::{JsonObject, iso_ms, same_value};
use madops_base::seams::declared::Done;
use serde_json::{Value, json};

use super::{Leg, Reported, Routed, Voice, VoiceLine, answered, find_connection, native_id, voice_ref};
use crate::telnyx::{E164, telnyx_signed};
use crate::telnyx_routes::{download, media_url};

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or("")
}

fn fields(value: Value) -> JsonObject {
    match value {
        Value::Object(map) => map,
        _ => JsonObject::new(),
    }
}

fn revision(value: &Value) -> i64 {
    value["menuRevision"].as_i64().unwrap_or(0)
}

fn duration(start: i64, end: i64) -> i64 {
    ((end - start).max(0) + 500) / 1000
}

pub(crate) async fn receive(voice: &Voice, request: &Incoming, raw: &[u8], body: Value) -> Result<u16, Error> {
    let payload = &body["payload"];
    let kind = text(&body["event_type"]);
    let event_id = text(&body["id"]);
    let app = text(&payload["connection_id"]);
    let leg_id = text(&payload["call_leg_id"]);
    let Some(occurred) = date_parse(text(&body["occurred_at"])) else { return Ok(403) };
    if event_id.is_empty() || event_id.encode_utf16().count() > 200 || app.is_empty() || leg_id.is_empty() || leg_id.encode_utf16().count() > 200 {
        return Ok(403);
    }
    let at = iso_ms(occurred);
    let state = voice.unpack(text(&payload["client_state"])).map(Value::Object).unwrap_or_default();
    let stage = text(&state["stage"]);
    let known = voice.store.by_leg(app, leg_id).await?;
    let from = text(&payload["from"]);
    let to = text(&payload["to"]);
    let first = kind == "call.initiated" && payload["direction"] == "incoming";
    let mut line = match &known {
        Some(leg) => Some(leg.line.clone()),
        None if state["application"] == app => voice.store.by_call(text(&state["callId"])).await?.line,
        None if first && E164.is_match(to) => voice.store.by_number(to, Some(app)).await?.line,
        None => None,
    };
    if line.is_none() && stage == "room" && state["application"] == app {
        line = voice.store.by_number(text(&state["number"]), Some(app)).await?.line;
    }
    let recording = matches!(kind, "call.recording.saved" | "call.recording.error" | "call.recording.transcription.saved");
    let Some(line) = line else { return Ok(if known.is_none() && recording { 503 } else { 403 }) };
    if line.application_id != app || (!state.is_null() && (state["application"] != app || state["number"] != line.number)) {
        return Ok(403);
    }
    if !telnyx_signed(raw, request, &line.public_key, voice.platform.now()) {
        return Ok(403);
    }
    let Some(owner) = find_connection(&voice.platform, "telnyx", &line.organization).await? else { return Ok(403) };
    let Some(secret) = owner.secrets.first().filter(|v| !v.is_empty()) else { return Ok(403) };
    if owner.account_id != line.account_id || owner.sub_account_id.as_deref() != Some(&line.sub_account_id) {
        return Ok(403);
    }
    let control = text(&payload["call_control_id"]);
    let provided = (!control.is_empty()).then(|| voice_ref(control));
    let reference = provided.as_deref().or_else(|| known.as_ref().map(|leg| leg.reference.as_str())).unwrap_or("");
    if reference.is_empty() && recording && !state.is_null() {
        return Ok(503);
    }
    if native_id(reference).is_none() || known.as_ref().is_some_and(|leg| leg.reference != reference) {
        return Ok(403);
    }
    if first && (to != line.number || !E164.is_match(from)) {
        return Ok(403);
    }
    let local_id = state["callId"].as_str().or_else(|| known.as_ref()?.call_id.as_deref());
    let local = match local_id.filter(|id| !id.is_empty()) {
        Some(id) => voice.store.call_state(&line, id).await?.unwrap_or_default(),
        None => Value::Null,
    };
    if stage == "room" && local.is_null() {
        return Ok(503);
    }
    if !state.is_null() && (local.is_null()
        || (local["direction"] == "outbound" && (local["to"] != state["target"] || local["callerId"] != state["callerId"]))
        || (local["direction"] == "inbound" && local["from"] != state["target"])) {
        return Ok(403);
    }
    if truthy(&local["endedAt"]) {
        if stage == "direct" && matches!(kind, "call.initiated" | "call.answered") {
            let op = format!("cancelled-before-dial:{}", local_id.unwrap_or_default());
            return Ok(answered(&voice.act(&line, reference, "hangup", JsonObject::new(), &op).await?));
        }
        if !recording && kind != "call.hangup" {
            return Ok(204);
        }
    }
    let menu_callback = matches!(kind, "call.gather.ended" | "call.speak.ended" | "call.playback.ended" | "call.answered");
    if local["direction"] == "inbound" && menu_callback && revision(&state) != revision(&local) {
        return Ok(204);
    }
    if !to.is_empty() && match stage {
        "room" => !voice.room_address(to),
        "person" | "direct" => state["target"] != to,
        "forwarded" => state["legTarget"] != to,
        _ => false,
    } {
        return Ok(403);
    }
    let person_answered = kind == "call.bridged" || (kind == "call.answered" && matches!(stage, "person" | "direct" | "forwarded"));
    if !voice.store.bind_leg(&line, leg_id, reference, local_id, person_answered.then_some(at.as_str()), false).await? {
        return Ok(403);
    }
    let parent = text(&state["parent"]);
    if person_answered && stage == "person" && truthy(&state["record"]) && !parent.is_empty()
        && voice.store.room_recording_stop_requested(&line, parent).await?
        && let Done::Not(stop) = voice.stop_guest_recording(&line, reference, true).await?
        && stop.retryable == Some(true)
    {
        return Ok(503);
    }
    let carrier = if matches!(stage, "person" | "forwarded") && !parent.is_empty() {
        parent
    } else if recording && truthy(&local["carrierRef"]) {
        text(&local["carrierRef"])
    } else {
        reference
    };
    let mut base = fields(json!({ "carrierCallId": carrier, "at": at }));
    if let Some(id) = local_id.filter(|id| !id.is_empty()) {
        base.insert("callId".into(), json!(id));
    }
    if stage == "person" {
        base.insert("legRef".into(), json!(reference));
    }
    let routed = Routed { voice, reference, leg_id, event_id, report_id: event_id, secret, base, interrupt_audio: false, refused: Mutex::new(None) };
    let event = Event { kind, occurred, payload, state: &state, known: known.as_ref(), local: &local, line: &line, routed };
    Box::pin(event.handle(first)).await
}

struct Event<'a> {
    kind: &'a str,
    occurred: i64,
    payload: &'a Value,
    state: &'a Value,
    known: Option<&'a Leg>,
    local: &'a Value,
    line: &'a VoiceLine,
    routed: Routed<'a>,
}

impl Event<'_> {
    async fn incoming(&self) -> Result<u16, Error> {
        let route = &self.routed;
        let from = text(&self.payload["from"]);
        let to = text(&self.payload["to"]);
        let ringing = fields(json!({ "event": "ringing", "from": from, "to": to, "channel": "call" }));
        let (call_id, routing) = match route.report(self.line, ringing).await? {
            Reported::Answer(code) => return Ok(code),
            Reported::Report { call_id, routing, .. } => (call_id, routing),
        };
        if !is_uuid(&call_id) || !route.voice.store.bind_leg(self.line, route.leg_id, route.reference, Some(&call_id), None, false).await? {
            return Ok(403);
        }
        if matches!(routing.as_ref().map(|r| text(&r["action"])), Some("reject" | "not-in-service")) {
            let op = format!("reject:{}", route.leg_id);
            let data = fields(json!({ "cause": "CALL_REJECTED" }));
            return Ok(answered(&route.voice.act(self.line, route.reference, "reject", data, &op).await?));
        }
        let state = fields(json!({
            "application": self.line.application_id, "number": self.line.number, "callId": call_id,
            "target": from, "callerId": to, "stage": "inbound", "ringSeconds": 20, "record": false,
        }));
        let data = fields(json!({ "client_state": route.voice.pack(&state)? }));
        let accepted = route.voice.act(self.line, route.reference, "answer", data, &format!("answer:{}", route.leg_id)).await?;
        if let Done::Not(no) = &accepted && no.retryable != Some(true) && no.unknown.is_none()
            && let Reported::Answer(code) = route.report(self.line, fields(json!({ "event": "failed", "reason": no.reason }))).await?
        {
            return Ok(code);
        }
        Ok(answered(&accepted))
    }

    async fn room_answered(&self, state: &JsonObject) -> Result<u16, Error> {
        let route = &self.routed;
        if !truthy(&self.local["roomFirst"]) || truthy(&self.local["endedAt"]) {
            let op = format!("closed-room:{}", route.leg_id);
            return Ok(answered(&route.voice.act(self.line, route.reference, "hangup", JsonObject::new(), &op).await?));
        }
        let result = route.voice.after_room(self.line, state, route.reference).await?;
        if let Done::Not(no) = &result && no.unknown.is_none() && no.retryable != Some(true) {
            let failed = fields(json!({ "event": "failed", "leg": "room", "reason": no.reason }));
            if let Reported::Answer(code) = route.report(self.line, failed).await? {
                return Ok(code);
            }
            route.voice.act(self.line, route.reference, "hangup", JsonObject::new(), &format!("failed-room:{}", route.leg_id)).await?;
        }
        Ok(answered(&result))
    }

    async fn greeting_ended(&self, instruction: &Value, state: &JsonObject) -> Result<u16, Error> {
        let stage = text(&self.state["stage"]);
        let status = text(&self.payload["status"]);
        if stage == "voicemail-audio" && self.kind != "call.playback.ended" {
            return Ok(204);
        }
        if matches!(stage, "voicemail-notice" | "menu-preface") && self.kind != "call.speak.ended" {
            return Ok(204);
        }
        if self.kind == "call.playback.ended" && matches!(status, "file_not_found" | "failed")
            && instruction["action"] == "voicemail" && matches!(stage, "voicemail-audio" | "voicemail-prompt")
        {
            let mut fallback = instruction.clone();
            fallback["greetingRecording"] = Value::Null;
            fallback["greeting"] = Value::Null;
            fallback["notice"] = json!(false);
            return self.routed.apply(self.line, &fallback, state, false, false).await;
        }
        if !status.is_empty() && status != "completed" {
            return Ok(204);
        }
        if stage == "menu-preface" && !matches!(text(&instruction["action"]), "menu" | "retry") {
            return Ok(204);
        }
        if matches!(stage, "notice" | "menu-preface" | "voicemail-notice" | "voicemail-audio" | "voicemail-prompt") {
            return self.routed.apply(self.line, instruction, state, true, false).await;
        }
        Ok(204)
    }

    async fn recording(&self, voicemail: bool) -> Result<Result<Value, u16>, Error> {
        if voicemail && self.payload["channels"] == "dual" {
            return Ok(Err(204));
        }
        if self.local.is_null() {
            return Ok(Err(503));
        }
        let state = text(&self.local["recording"]["state"]);
        if state == "expired" || (!voicemail && state == "not-consented") {
            return Ok(Err(204));
        }
        let sources = [&self.payload["recording_urls"], &self.payload["public_recording_urls"]];
        let Some(source) = sources.into_iter().find(|v| !text(&v["mp3"]).is_empty() || !text(&v["wav"]).is_empty()) else { return Ok(Err(403)) };
        let mp3 = text(&source["mp3"]);
        let (link, mime) = if mp3.is_empty() { (text(&source["wav"]), "audio/wav") } else { (mp3, "audio/mpeg") };
        let Some(url) = media_url(link) else { return Ok(Err(403)) };
        let Some(file) = download(&self.routed.voice.platform, &url, 40 * 1024 * 1024, 15_000).await? else { return Ok(Err(503)) };
        let start = date_parse(text(&self.payload["recording_started_at"]));
        let end = date_parse(text(&self.payload["recording_ended_at"]));
        let mut value = json!({ "event": if voicemail { "voicemail" } else { "recording" } });
        let id = text(&self.payload["recording_id"]);
        if !id.is_empty() {
            value["recordingId"] = json!(id);
        }
        let mut recording = json!({});
        if let Some(end) = end {
            recording["endedAt"] = json!(iso_ms(end));
        }
        recording["contentType"] = json!(mime);
        recording["contentBase64"] = Value::String(STANDARD.encode(file.body));
        recording["seconds"] = json!(start.zip(end).map_or(0, |(a, b)| duration(a, b)));
        value["recording"] = recording;
        Ok(Ok(value))
    }

    fn transcript(&self) -> Result<(String, Value), u16> {
        let local = self.local;
        let Some(leg) = self.known.filter(|leg| leg.call_id.is_some() && !local.is_null()) else { return Err(503) };
        let origin = &local["nativeTranscript"];
        if !truthy(origin) || local["callType"] == "ai" || truthy(&local["aiAgentId"])
            || matches!(text(&local["recording"]["state"]), "expired" | "not-consented")
            || !matches!(text(&local["transcription"]["state"]), "pending" | "stopped") || self.payload["status"] != "completed"
        {
            return Err(204);
        }
        let id = text(&self.payload["recording_id"]);
        if id.is_empty() || id.encode_utf16().count() > 200 || !self.payload["transcription_text"].is_string() {
            return Err(403);
        }
        if !truthy(&local["endedAt"]) || !truthy(&local["recordingFileId"]) || (leg.voicemail && !truthy(&local["voicemail"])) {
            return Err(503);
        }
        if origin["recordingId"] != id || (truthy(&origin["stoppedAt"]) &&
            (!truthy(&origin["recordingEnd"]) || text(&origin["recordingEnd"]) > text(&origin["stoppedAt"]))) {
            return Err(204);
        }
        let call_id = self.routed.base.get("callId").map(text).unwrap_or_default();
        let fields = json!({ "event": "recording-transcript", "recordingId": id, "words": self.payload["transcription_text"] });
        Ok((format!("transcription-{call_id}-{id}"), fields))
    }

    async fn unanswered_forward(&self, state: &JsonObject) -> Result<u16, Error> {
        let destination = text(&self.state["legTarget"]);
        let parent = text(&self.state["parent"]);
        let missed = matches!(text(&self.payload["hangup_cause"]), "no_answer" | "user_busy" | "call_rejected" | "timeout");
        if !missed || self.known.is_some_and(|leg| leg.answered_at.is_some()) || self.local["direction"] != "inbound"
            || truthy(&self.local["answeredAt"]) || truthy(&self.local["endedAt"]) || parent.is_empty()
            || self.local["carrierRef"] != parent || !E164.is_match(destination)
        {
            return Ok(204);
        }
        let call_id = text(&self.state["callId"]);
        let route = &self.routed;
        let store = &route.voice.store;
        let Some(original) = store.original_leg(self.line, call_id, parent).await?.filter(|id| !id.is_empty()) else { return Ok(204) };
        let key = format!("unanswered-forward:{}", route.leg_id);
        let missed = fields(json!({ "event": "no-answer", "leg": destination, "dial": true }));
        let (routing, expected) = match route.report_as(self.line, missed, &key).await? {
            Reported::Answer(code) => return Ok(code),
            Reported::Report { routing: Some(routing), menu_revision, .. } => (routing, menu_revision.unwrap_or(0)),
            Reported::Report { .. } => return Ok(204),
        };
        let Some(current) = store.call_state(self.line, call_id).await? else { return Ok(204) };
        if truthy(&current["endedAt"]) || truthy(&current["answeredAt"]) || revision(&current) != expected || !same_value(&current["instruction"], &routing) {
            return Ok(204);
        }
        let mut next = state.clone();
        next.insert("stage".into(), json!("inbound"));
        next.insert("menuRevision".into(), json!(revision(&current)));
        let original = Routed {
            voice: route.voice, reference: parent, leg_id: &original, event_id: &key, report_id: route.report_id, secret: route.secret,
            base: route.base.clone(), interrupt_audio: false, refused: Mutex::new(None),
        };
        original.apply(self.line, &routing, &next, false, false).await
    }

    async fn handle(&self, first: bool) -> Result<u16, Error> {
        let route = &self.routed;
        let stage = text(&self.state["stage"]);
        let instruction = &self.local["instruction"];
        let state = self.state.as_object();
        let kind = self.kind;
        if first {
            return self.incoming().await;
        }
        if let Some(state) = state {
            if kind == "call.answered" && stage == "room" {
                return self.room_answered(state).await;
            }
            if truthy(&self.local["answeredAt"]) && stage == "direct" && kind == "call.answered" {
                return if instruction["action"] == "bridge" { route.apply(self.line, instruction, state, false, false).await } else { Ok(204) };
            }
            if truthy(instruction) && stage != "forwarded" {
                if self.local["direction"] == "inbound" && kind == "call.answered" {
                    return route.apply(self.line, instruction, state, false, false).await;
                }
                if matches!(kind, "call.speak.ended" | "call.playback.ended") {
                    return self.greeting_ended(instruction, state).await;
                }
            }
            if stage == "forwarded" && kind == "call.hangup" {
                return self.unanswered_forward(state).await;
            }
        }
        let mut receipt_id = route.event_id.to_owned();
        let voicemail = self.known.is_some_and(|leg| leg.voicemail);
        let data = match kind {
            "call.initiated" => {
                if state.is_none() || matches!(stage, "person" | "forwarded") {
                    return Ok(204);
                }
                if stage == "room" { json!({ "event": "ringing", "leg": "room" }) } else { json!({ "event": "ringing" }) }
            }
            "call.answered" | "call.bridged" => {
                if stage == "room" {
                    return Ok(204);
                }
                json!({ "event": "answered" })
            }
            "call.hangup" => {
                let terminal = match text(&self.payload["hangup_cause"]) {
                    "user_busy" => "busy",
                    "no_answer" | "originator_cancel" | "timeout" => "no-answer",
                    "normal_clearing" | "time_limit" => "completed",
                    _ => "failed",
                };
                let mut data = json!({ "event": terminal });
                if stage == "room" {
                    data["leg"] = json!("room");
                } else if let Some(start) = self.known.and_then(|leg| leg.answered_at) {
                    data["durationSeconds"] = json!(duration(start, self.occurred));
                }
                data
            }
            "call.gather.ended" => {
                if stage != "inbound" || self.local["direction"] != "inbound" || !matches!(text(&instruction["action"]), "menu" | "retry")
                    || matches!(text(&self.payload["status"]), "call_hangup" | "cancelled" | "cancelled_amd")
                {
                    return Ok(204);
                }
                json!({ "event": "digits", "digits": text(&self.payload["digits"]), "menuRevision": revision(self.state) })
            }
            "call.machine.greeting.ended" | "call.machine.detection.ended" => {
                let to = text(&self.payload["to"]);
                let machine = text(&self.state["machine"]);
                if state.is_none() || self.local["direction"] != "outbound" || matches!(stage, "room" | "forwarded")
                    || machine == "off" || (!to.is_empty() && self.state["target"] != to)
                {
                    return Ok(204);
                }
                let result = text(&self.payload["result"]);
                if kind == "call.machine.detection.ended" {
                    if machine == "greeting" || !matches!(result, "machine" | "human") {
                        return Ok(204);
                    }
                    json!({ "event": "answered", "answeredBy": result })
                } else {
                    if machine == "answer" || !matches!(result, "ended" | "beep_detected") {
                        return Ok(204);
                    }
                    if !truthy(&self.local["answeredAt"]) {
                        return Ok(503);
                    }
                    receipt_id = format!("greeting-{}", text(&self.state["callId"]));
                    json!({ "event": "machine" })
                }
            }
            "call.recording.transcription.saved" => match self.transcript() {
                Err(code) => return Ok(code),
                Ok((id, data)) => {
                    receipt_id = id;
                    data
                }
            },
            "call.recording.error" => {
                if self.known.and_then(|leg| leg.call_id.as_ref()).is_none() {
                    return Ok(503);
                }
                if voicemail && self.payload["channels"] != "single" {
                    return Ok(204);
                }
                if voicemail { json!({ "event": "recording-failed", "voicemailRecording": true }) } else { json!({ "event": "recording-failed" }) }
            }
            "call.recording.saved" => match self.recording(voicemail).await? {
                Ok(data) => data,
                Err(code) => return Ok(code),
            },
            _ => return Ok(204),
        };
        let (routing, menu_revision, controls) = match route.report_as(self.line, fields(data), &receipt_id).await? {
            Reported::Answer(code) => return Ok(code),
            Reported::Report { routing, menu_revision, controls, .. } => (routing, menu_revision, controls),
        };
        for control in controls {
            let other = text(&control["ref"]);
            if control["change"]["kind"] != "hangup" || native_id(other).is_none() {
                continue;
            }
            if let Some(on) = route.voice.store.by_ref(other).await?
                && on.account_id == self.line.account_id && on.sub_account_id == self.line.sub_account_id && on.application_id == self.line.application_id
            {
                let op = format!("companion:{}:{other}", route.event_id);
                let result = route.voice.act(&on, other, "hangup", JsonObject::new(), &op).await?;
                if let Done::Not(_) = result {
                    return Ok(answered(&result));
                }
            }
        }
        if let Some(state) = state {
            if kind == "call.answered" && stage == "direct" {
                if let Some(routing) = routing.filter(|r| r["action"] != "none") {
                    return route.apply(self.line, &routing, state, false, false).await;
                }
                let op = format!("unanswered-application:{}", route.leg_id);
                return Ok(answered(&route.voice.act(self.line, route.reference, "hangup", JsonObject::new(), &op).await?));
            }
            if kind == "call.gather.ended" && let Some(routing) = routing {
                let expected = menu_revision.unwrap_or_else(|| revision(self.state));
                if let Some(current) = route.voice.store.call_state(self.line, text(&self.state["callId"])).await?
                    && !truthy(&current["endedAt"]) && revision(&current) == expected
                {
                    let mut next = state.clone();
                    next.insert("menuRevision".into(), json!(expected));
                    return route.apply(self.line, &routing, &next, false, false).await;
                }
            }
        }
        Ok(204)
    }
}
