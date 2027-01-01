// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use madops_base::context::{Caller, Ctx, OutsideAgain, OutsideOptions, kept};
use madops_base::db::Param;
use madops_base::error::Error;
use madops_base::identity::crypto::{hmac_sha256, random_bytes};
use madops_base::indexmap::IndexMap;
use madops_base::json::num;
use madops_base::kit::{not_by_a_person, uuidv7};
use madops_base::pricing::{say_whole_cost, words_item};
use madops_base::record::{EXAMPLE_ID, PRINCIPALS, Place, db_of, invalid, not_found, place_of, record_tool, rows, text};
use madops_base::shared::js;
use madops_base::tenant::PrincipalKind;
use madops_base::tool::{ActionClass, Calls, CopyRule, CostEstimate, RoleAction, Spends, Tool, UndoRule, handler};
use madops_base::z;
use madops_base::z::Schema;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::common::{ID, MEMBER, actor, instant, name_of, require_contacts};
use super::learn::{OpenedLesson, complete_lesson, lesson_place, open_lesson};
use super::portal::member_part;
use crate::access::{held_member_here, member_here};
use crate::courses::lesson_data;
use crate::deps::{Deps, deps};
use crate::progress::start_lesson;
use crate::store::member_data;
use crate::util::{at, iso, iso_value};
use crate::video::storage::{audio_key, source_key, stream_prefix};
use crate::video::transcode::{Transcoder, video_container};
use crate::video::videos::{NewVideo, VideoPatch, VideoRow, insert_video, list_videos, live_video, log_video, update_video, video_row};
use crate::store::permission;

pub const STREAM_HOURS: i64 = 6;
const REPLAY_MARGIN_MS: f64 = 15.0 * 60_000.0;
const INLINE_LIMIT: usize = 512 * 1024 * 1024;
const LANGUAGE: &str = "^[a-z]{2,3}(-[A-Za-z0-9]{2,8})*$";

fn rendition_schema() -> Schema {
    z::object([("name", z::string()), ("height", z::number().int()), ("width", z::number().int()), ("bandwidth", z::number().int())])
}

fn caption_out_schema() -> Schema {
    z::object([("language", z::string()), ("label", z::string()), ("status", z::enumeration(&["draft", "published"])), ("source", z::enumeration(&["upload", "generated"]))])
}

pub fn video_out_schema() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("name", z::string()),
        ("status", z::enumeration(&["uploading", "processing", "ready", "failed"])),
        ("failure", z::string().nullable()),
        ("sizeBytes", z::number().int()),
        ("durationSeconds", z::number().nullable()),
        ("renditions", z::array(rendition_schema())),
        ("hasThumbnail", z::boolean()),
        ("captions", z::array(caption_out_schema())),
        ("createdAt", instant()),
        ("deletedAt", instant().nullable()),
    ])
}

fn duration_of(v: &VideoRow) -> f64 {
    v.duration_seconds.as_deref().map_or(0.0, js::number)
}

pub fn video_out(v: &VideoRow) -> Value {
    json!({
        "id": v.id,
        "name": v.name,
        "status": v.status,
        "failure": v.failure,
        "sizeBytes": num(js::number(&v.size_bytes)),
        "durationSeconds": v.duration_seconds.as_deref().map_or(Value::Null, |d| num(js::number(d))),
        "renditions": v.renditions,
        "hasThumbnail": v.thumbnail.is_some(),
        "captions": v.captions().iter().map(|c| json!({ "language": c["language"], "label": c["label"], "status": c["status"], "source": c["source"] })).collect::<Vec<_>>(),
        "createdAt": iso(v.created_at),
        "deletedAt": iso_value(v.deleted_at),
    })
}

fn stream_schema() -> Schema {
    z::object([
        ("videoId", ID.clone()),
        ("url", z::string()),
        ("query", z::string()),
        ("expiresAt", instant()),
        ("thumbnailUrl", z::string().nullable()),
        ("captions", z::array(z::object([("language", z::string()), ("label", z::string()), ("url", z::string())]))),
        ("session", z::string()),
    ])
}

fn session_signature(key: &[u8], parts: &[&str]) -> String {
    let full = URL_SAFE_NO_PAD.encode(hmac_sha256(key, parts.join("\n").as_bytes()));
    full[..32.min(full.len())].to_owned()
}

pub fn player_session(key: &[u8], place: &Place, contact_id: &str, video_id: &str, lesson_id: Option<&str>, expires: i64) -> String {
    let id = URL_SAFE_NO_PAD.encode(random_bytes(12));
    let expires_text = expires.to_string();
    let sig = session_signature(key, &[&id, &place.sub_account_id, contact_id, video_id, lesson_id.unwrap_or(""), &expires_text]);
    format!("{id}.{expires}.{}.{sig}", lesson_id.unwrap_or("-"))
}

static SESSION_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[A-Za-z0-9_-]{8,64}$").expect("a fixed pattern"));

pub struct PlayerSession {
    pub id: String,
    pub lesson_id: Option<String>,
}

pub fn read_player_session(key: &[u8], token: &str, place: &Place, contact_id: &str, video_id: &str, now: i64) -> Option<PlayerSession> {
    let parts: Vec<&str> = token.split('.').collect();
    let piece = |i: usize| parts.get(i).copied().filter(|p| !p.is_empty());
    let (Some(id), Some(expires), Some(lesson), Some(sig)) = (piece(0), piece(1), piece(2), piece(3)) else { return None };
    if !SESSION_ID.is_match(id) {
        return None;
    }
    if js::number(expires) <= now as f64 {
        return None;
    }
    let lesson_id = if lesson == "-" { None } else { Some(lesson) };
    let wanted = session_signature(key, &[id, &place.sub_account_id, contact_id, video_id, lesson_id.unwrap_or(""), expires]);
    if wanted.len() != sig.len() || wanted != sig {
        return None;
    }
    Some(PlayerSession { id: id.to_owned(), lesson_id: lesson_id.map(str::to_owned) })
}

fn stream_of(own: &Deps, place: &Place, video: &VideoRow, contact_id: &str, lesson_id: Option<&str>, now: i64, until: Option<f64>) -> Value {
    let expires_at = ((now + STREAM_HOURS * 3_600_000) as f64).min(until.unwrap_or(f64::INFINITY)) as i64;
    let prefix = stream_prefix(&place.sub_account_id, &video.id);
    let signed = own.signer.sign(&prefix, expires_at);
    let at_file = |file: &str| format!("{}?{}", own.signer.url(&format!("{prefix}{file}")), signed.query);
    let captions: Vec<Value> = video
        .captions()
        .iter()
        .filter(|c| c["status"] == "published")
        .map(|c| json!({ "language": c["language"], "label": c["label"], "url": at_file(c["key"].as_str().unwrap_or("")) }))
        .collect();
    json!({
        "videoId": video.id,
        "url": at_file("master.m3u8"),
        "query": signed.query,
        "expiresAt": iso(signed.expires_at),
        "thumbnailUrl": video.thumbnail.as_deref().map(at_file),
        "captions": captions,
        "session": player_session(&own.player_key, place, contact_id, &video.id, lesson_id, signed.expires_at),
    })
}

const NO_SPEECH: &str = "[No speech]";
const PART_SECONDS: f64 = 840.0;
const PAUSE_SECONDS: f64 = 0.7;

fn minutes_of(seconds: f64) -> i64 {
    ((seconds / 60.0).ceil() as i64).max(1)
}

fn js_round(x: f64) -> f64 {
    let floor = x.floor();
    if x - floor >= 0.5 { floor + 1.0 } else { floor }
}

fn vtt_time(seconds: f64) -> String {
    let ms = js_round(seconds * 1000.0).max(0.0) as i64;
    format!("{:02}:{:02}:{:02}.{:03}", ms / 3_600_000, (ms / 60_000) % 60, (ms / 1000) % 60, ms % 1000)
}

fn last_space_before(units: &[u16], from: usize) -> Option<usize> {
    let start = from.min(units.len().saturating_sub(1));
    (0..=start).rev().find(|&i| units.get(i) == Some(&(' ' as u16)))
}

#[derive(Serialize, Deserialize)]
struct Heard {
    text: String,
    start: f64,
    end: f64,
}

#[derive(Default, Serialize, Deserialize)]
struct Speech {
    language: Option<String>,
    words: Vec<Heard>,
}

fn pause_after(words: &[Heard], from: f64) -> Option<usize> {
    let gap = |i: usize| words[i].start - words[i - 1].end;
    (1..words.len()).filter(|&i| words[i].start > from).max_by(|&a, &b| gap(a).total_cmp(&gap(b)))
}

async fn listen(tools: &Caller, transcoder: &dyn Transcoder, sound: &[u8], seconds: f64) -> Result<Speech, Error> {
    let mut speech = Speech::default();
    let mut from = 0.0;
    loop {
        let part = if seconds > PART_SECONDS { transcoder.cut(sound, from, PART_SECONDS).await? } else { sound.to_vec() };
        if part.is_empty() {
            return Ok(speech);
        }
        let ask = json!({
            "feature": "drafting",
            "kind": "transcribe",
            "words": true,
            "messages": [{ "role": "user", "content": "Write down what is said, with the time of each word." }],
            "files": [{ "name": "audio.m4a", "contentType": "audio/mp4", "contentBase64": STANDARD.encode(&part) }],
        });
        let mut answer = tools.call("ai.gateway.call", ask).await?.into_result()?;
        let mut words: Vec<Heard> = serde_json::from_value(answer["reply"]["words"].take())?;
        speech.language = speech.language.or_else(|| answer["reply"]["language"].as_str().map(str::to_owned));
        for word in &mut words {
            word.start += from;
            word.end += from;
        }
        let end = from + PART_SECONDS;
        from = end;
        if let Some(i) = pause_after(&words, end - 60.0).filter(|_| end < seconds) {
            from = (words[i - 1].end + words[i].start) / 2.0;
            words.truncate(i);
        }
        speech.words.extend(words);
        if end >= seconds {
            return Ok(speech);
        }
    }
}

fn caption_cues(words: &[Heard], duration: f64) -> String {
    let mut cues: Vec<(String, f64, f64)> = Vec::new();
    for word in words {
        let next = cues.last().filter(|(line, _, end)| {
            let ended = line.ends_with(['.', '!', '?', '。', '！', '？']) && js::len16(line) >= 30;
            !ended && word.start - end < PAUSE_SECONDS && js::len16(line) + js::len16(&word.text) <= 84
        });
        if next.is_some() {
            if let Some((line, _, end)) = cues.last_mut() {
                line.push_str(&word.text);
                *end = word.end;
            }
        } else {
            cues.push((js::trim(&word.text).to_owned(), word.start, word.end));
        }
    }
    if cues.is_empty() {
        cues.push((NO_SPEECH.to_owned(), 0.0, duration.max(1.0)));
    }
    let body: Vec<String> = cues
        .iter()
        .enumerate()
        .map(|(i, (cue, start, end))| {
            let until = cues.get(i + 1).map_or(f64::INFINITY, |next| next.1);
            let units = js::units(cue);
            let split = if units.len() > 42 { last_space_before(&units, 42) } else { None };
            let shown = match split {
                Some(s) if s > 0 => format!("{}\n{}", js::from_units(&units[..s]), js::from_units(&units[s + 1..])),
                _ => cue.clone(),
            };
            format!("{} --> {}\n{shown}", vtt_time(*start), vtt_time(end.max(start + 1.0).min(until)))
        })
        .collect();
    format!("WEBVTT\n\n{}\n", body.join("\n\n"))
}

static FIRST_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new("^WEBVTT(?:[ \t][^\n\r\u{2028}\u{2029}]*)?$").expect("a fixed pattern"));
static CUE_TIME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:[0-9]{2,}:)?[0-5][0-9]:[0-5][0-9]\.[0-9]{3}$").expect("a fixed pattern"));

fn split_lines(text: &str) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                lines.push(std::mem::take(&mut current));
            }
            '\n' => lines.push(std::mem::take(&mut current)),
            other => current.push(other),
        }
    }
    lines.push(current);
    lines
}

fn cue_seconds(t: &str) -> f64 {
    t.split(':').fold(0.0, |sum, part| sum * 60.0 + js::number(part))
}

pub fn webvtt_problem(text: &str) -> Option<String> {
    let lines = split_lines(text.strip_prefix('\u{FEFF}').unwrap_or(text));
    if !FIRST_LINE.is_match(lines.first().map_or("", String::as_str)) {
        return Some("Line 1 must start with WEBVTT.".to_owned());
    }
    let mut cues = 0;
    for (i, line) in lines.iter().enumerate() {
        if !line.contains("-->") {
            continue;
        }
        let mut pieces = line.split("-->").map(js::trim);
        let start = pieces.next().unwrap_or("");
        let rest = pieces.next();
        let end = rest.map(|r| r.split(js::is_space).next().unwrap_or(""));
        let shown = js::slice(line, 0, Some(80));
        let (Some(end), false) = (end.filter(|e| !e.is_empty()), start.is_empty()) else {
            return Some(format!("Line {} is not a cue timing (hh:mm:ss.mmm --> hh:mm:ss.mmm): {shown}", i + 1));
        };
        if !CUE_TIME.is_match(start) || !CUE_TIME.is_match(end) {
            return Some(format!("Line {} is not a cue timing (hh:mm:ss.mmm --> hh:mm:ss.mmm): {shown}", i + 1));
        }
        if cue_seconds(end) < cue_seconds(start) {
            return Some(format!("Line {} ends before it starts: {shown}", i + 1));
        }
        cues += 1;
    }
    if cues == 0 { Some("The file holds no cues.".to_owned()) } else { None }
}

async fn upload(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let own = deps(&ctx)?;
    let name = name_of(input["name"].as_str().unwrap_or(""), "name")?;
    let encoded = input["contentBase64"].as_str().unwrap_or("");
    let size = (js::len16(encoded) * 3) / 4;
    if size > INLINE_LIMIT {
        return Err(invalid("contentBase64", format!("The file is larger than {} MB, the most one upload may hold.", INLINE_LIMIT / 1024 / 1024)).into());
    }
    let content = madops_base::js::node_base64(encoded);
    if content.is_empty() {
        return Err(invalid("contentBase64", "The file is empty.").into());
    }
    let id = uuidv7();
    let content_type = match input.get("contentType").and_then(Value::as_str) {
        Some(t) => t.to_owned(),
        None => if video_container(&content) == Some("webm") { "video/webm" } else { "video/mp4" }.to_owned(),
    };
    let video = insert_video(db, &place, ctx.now(), NewVideo { id: id.clone(), name, content_type, size_bytes: content.len() as i64, uploaded_by: actor(&ctx) }).await?;
    own.store.put(&source_key(&place.sub_account_id, &id), &content, &video.content_type).await?;
    log_video(&ctx, None, &video);
    Ok(video_out(&video))
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    Ok(video_out(&live_video(db_of(&ctx)?, &place_of(&ctx.tenant)?, input["id"].as_str().unwrap_or(""), false).await?))
}

fn not_ready(video: &VideoRow, path: &str, processing: &str) -> Error {
    let message = if video.status == "failed" { format!("The video failed: {}.", video.failure.as_deref().unwrap_or("it could not be processed")) } else { processing.to_owned() };
    invalid(path, message).into()
}

async fn preview(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let video = live_video(db, &place, input["id"].as_str().unwrap_or(""), false).await?;
    if video.status != "ready" {
        return Err(not_ready(&video, "id", "The video is still processing."));
    }
    Ok(stream_of(&*deps(&ctx)?, &place, &video, &ctx.tenant.principal.id, None, ctx.now(), None))
}

async fn list(_input: Value, ctx: Ctx) -> Result<Value, Error> {
    let videos = list_videos(db_of(&ctx)?, &place_of(&ctx.tenant)?).await?;
    Ok(json!({ "videos": videos.iter().map(video_out).collect::<Vec<_>>() }))
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = live_video(db, &place, input["id"].as_str().unwrap_or(""), true).await?;
    let after = update_video(db, &place, &before.id, ctx.now(), VideoPatch { deleted_at: Some(Some(ctx.now())), ..VideoPatch::default() }).await?;
    log_video(&ctx, Some(&before), &after);
    Ok(video_out(&after))
}

async fn stream(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    member_part(db, &place, "courses").await?;
    let contact_id = member_here(&ctx, db, &place).await?;
    let OpenedLesson { lesson, .. } = open_lesson(&ctx, db, &place, &contact_id, input["lessonId"].as_str().unwrap_or("")).await?;
    let Some(video_id) = lesson_data(&lesson)["videoId"].as_str().map(str::to_owned) else { return Err(not_found().into()) };
    let video = video_row(db, &place, &video_id, false, false).await?;
    if video.as_ref().is_some_and(|v| v.status == "uploading" || v.status == "processing") {
        return Err(invalid("lessonId", "This video is being prepared. Come back in a few minutes.").into());
    }
    let Some(video) = video.filter(|v| v.status == "ready") else { return Err(not_found().into()) };
    Ok(stream_of(&*deps(&ctx)?, &place, &video, &contact_id, Some(&lesson.id), ctx.now(), None))
}

async fn replay(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let started = input["startedAt"].as_str().and_then(madops_base::js::date_parse);
    let now = ctx.now();
    if started.is_some_and(|s| s > now) {
        return Err(invalid("startedAt", "This recording has not started yet.").into());
    }
    let video = video_row(db, &place, input["videoId"].as_str().unwrap_or(""), false, false).await?;
    let Some(video) = video.filter(|v| v.status == "ready" && v.deleted_at.is_none()) else { return Err(not_found().into()) };
    let duration = duration_of(&video);
    let started = started.map_or(f64::NAN, |s| s as f64);
    let position = duration.min(((now as f64 - started) / 1000.0).max(0.0));
    let until = match input["until"].as_str().and_then(madops_base::js::date_parse) {
        Some(until) => until as f64,
        None => (now as f64).max(started + duration * 1000.0) + REPLAY_MARGIN_MS,
    };
    let mut out = stream_of(&*deps(&ctx)?, &place, &video, &ctx.tenant.principal.id, None, now, Some(until));
    out["positionSeconds"] = num(position);
    out["durationSeconds"] = num(duration);
    Ok(out)
}

async fn events(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let own = deps(&ctx)?;
    let contact_id = held_member_here(&ctx, db, &place, &[]).await?;
    let video_id = input["videoId"].as_str().unwrap_or("").to_owned();
    let Some(session) = read_player_session(&own.player_key, input["session"].as_str().unwrap_or(""), &place, &contact_id, &video_id, ctx.now()) else {
        return Err(invalid("session", "This player session is not valid here; open the lesson again for a new one.").into());
    };
    let Some(lesson_id) = session.lesson_id.clone() else { return Err(not_found().into()) };
    member_part(db, &place, "courses").await?;
    let opened = open_lesson(&ctx, db, &place, &contact_id, &lesson_id).await?;
    if lesson_data(&opened.lesson)["videoId"].as_str() != Some(video_id.as_str()) {
        return Err(not_found().into());
    }
    live_video(db, &place, &video_id, false).await?;
    let now = ctx.now();
    let reported = input["events"].as_array().cloned().unwrap_or_default();
    for e in &reported {
        db.query(
            "INSERT INTO membership_watch_events (sub_account_id, account_id, id, video_id, lesson_id, contact_id, session, kind, position_seconds, at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
            &[
                text(&place.sub_account_id),
                text(&place.account_id),
                text(uuidv7()),
                text(&video_id),
                text(&lesson_id),
                text(&contact_id),
                text(&session.id),
                Param::from(&e["kind"]),
                Param::from(&e["positionSeconds"]),
                at(now),
            ],
        )
        .await?;
    }
    crate::util::event(&ctx, "memberships.video.watched", Some(("contact", &contact_id)), json!({ "contactId": contact_id, "videoId": video_id, "lessonId": lesson_id, "events": reported.len() }));
    let mut lesson_completed = false;
    if reported.iter().any(|e| e["kind"] == "ended") && opened.progress.to_finish(&opened.lesson).is_empty() {
        lesson_completed = complete_lesson(&ctx, db, &place, &contact_id, &opened.lesson, &opened.outline).await?.changed;
    } else {
        start_lesson(&ctx, db, &place, &contact_id, &lesson_place(&opened.lesson, &opened.outline)).await?;
    }
    Ok(json!({ "accepted": reported.len(), "lessonCompleted": lesson_completed }))
}

fn next_version(captions: &[Value], language: &str) -> i64 {
    captions.iter().filter(|c| c["language"] == language).map(|c| c["version"].as_i64().unwrap_or(0)).fold(0, i64::max) + 1
}

fn with_draft(captions: &[Value], draft: Value) -> Value {
    let language = draft["language"].clone();
    let mut out: Vec<Value> = captions.iter().filter(|c| !(c["language"] == language && c["status"] == "draft")).cloned().collect();
    out.push(draft);
    Value::Array(out)
}

async fn captions_upload(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let body = input["text"].as_str().unwrap_or("");
    if let Some(problem) = webvtt_problem(body) {
        return Err(invalid("text", problem).into());
    }
    let before = live_video(db, &place, input["videoId"].as_str().unwrap_or(""), true).await?;
    let language = input["language"].as_str().unwrap_or("");
    let captions = before.captions();
    let version = next_version(&captions, language);
    let key = format!("captions/{language}-{version}.vtt");
    deps(&ctx)?.store.put(&format!("{}{key}", stream_prefix(&place.sub_account_id, &before.id)), body.as_bytes(), "text/vtt").await?;
    let label = input.get("label").cloned().unwrap_or_else(|| json!(language));
    let draft = json!({ "language": language, "label": label, "status": "draft", "key": key, "version": version, "source": "upload" });
    let after = update_video(db, &place, &before.id, ctx.now(), VideoPatch { captions: Some(with_draft(&captions, draft)), ..VideoPatch::default() }).await?;
    log_video(&ctx, Some(&before), &after);
    Ok(video_out(&after))
}

async fn captions_generate(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let own = deps(&ctx)?;
    let id = input["videoId"].as_str().unwrap_or("");
    let before = live_video(db, &place, id, true).await?;
    if before.status != "ready" {
        return Err(not_ready(&before, "videoId", "The video is still processing; generate captions once it is ready."));
    }
    let named = input.get("language").and_then(Value::as_str);
    let captions = before.captions();
    let waiting = captions.iter().position(|c| named.is_none_or(|language| c["language"] == language) && c["status"] == "draft" && c["source"] == "generated");
    if let Some(index) = waiting.filter(|_| input.get("replace") != Some(&Value::Bool(true))) {
        let label = input.get("label");
        if label.is_none() || label == Some(&captions[index]["label"]) {
            return Ok(kept(&ctx, video_out(&before)));
        }
        let mut relabelled = captions.clone();
        if let Some(l) = label {
            relabelled[index]["label"] = l.clone();
        }
        let after = update_video(db, &place, &before.id, ctx.now(), VideoPatch { captions: Some(Value::Array(relabelled)), ..VideoPatch::default() }).await?;
        log_video(&ctx, Some(&before), &after);
        return Ok(video_out(&after));
    }
    let seconds = duration_of(&before);
    let parts = 1 + ((seconds - PART_SECONDS).max(0.0) / (PART_SECONDS - 60.0)).ceil() as i64;
    let minutes = minutes_of(seconds);
    say_whole_cost(&ctx, &[(words_item(&ctx).await?, parts)], format!("AI captions for {minutes} minute{} of video", if minutes == 1 { "" } else { "s" })).await?;
    let Some(sound) = own.store.get(&audio_key(&place.sub_account_id, &before.id)).await? else {
        return Err(invalid("videoId", "This video has no sound to caption.").into());
    };
    let transcoder = own.transcoder.clone();
    let speech = if not_by_a_person(&ctx) {
        listen(&ctx.tools(), &*transcoder, &sound, seconds).await?
    } else {
        let heard = ctx
            .services
            .outside(
                Box::new(move |tools| Box::pin(async move { Ok(serde_json::to_value(listen(&tools, &*transcoder, &sound, seconds).await?)?) })),
                Some(OutsideOptions { limit_seconds: Some(300), again: Ok(OutsideAgain::KeptAnswers) }),
            )
            .await?;
        serde_json::from_value(heard)?
    };
    let language = named.map(str::to_owned).or(speech.language).unwrap_or_else(|| "en".to_owned());
    let db = db_of(&ctx)?;
    let before = live_video(db, &place, id, true).await?;
    let captions = before.captions();
    let version = next_version(&captions, &language);
    let key = format!("captions/{language}-{version}.vtt");
    own.store.put(&format!("{}{key}", stream_prefix(&place.sub_account_id, &before.id)), caption_cues(&speech.words, seconds).as_bytes(), "text/vtt").await?;
    let label = input.get("label").cloned().unwrap_or_else(|| json!(language));
    let draft = json!({ "language": language, "label": label, "status": "draft", "key": key, "version": version, "source": "generated" });
    let after = update_video(db, &place, &before.id, ctx.now(), VideoPatch { captions: Some(with_draft(&captions, draft)), ..VideoPatch::default() }).await?;
    log_video(&ctx, Some(&before), &after);
    Ok(video_out(&after))
}

async fn captions_publish(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let before = live_video(db, &place, input["videoId"].as_str().unwrap_or(""), true).await?;
    let language = input.get("language").and_then(Value::as_str);
    let captions = before.captions();
    let drafts: Vec<&Value> = captions.iter().filter(|c| c["status"] == "draft" && language.is_none_or(|l| c["language"] == l)).collect();
    if drafts.is_empty() {
        return Ok(kept(&ctx, video_out(&before)));
    }
    let languages: Vec<&Value> = drafts.iter().map(|d| &d["language"]).collect();
    let mut next: Vec<Value> = captions.iter().filter(|c| !languages.contains(&&c["language"])).cloned().collect();
    for d in &drafts {
        let mut published = (*d).clone();
        published["status"] = json!("published");
        next.push(published);
    }
    let after = update_video(db, &place, &before.id, ctx.now(), VideoPatch { captions: Some(Value::Array(next)), ..VideoPatch::default() }).await?;
    log_video(&ctx, Some(&before), &after);
    Ok(video_out(&after))
}

struct Viewer {
    furthest: f64,
    ended: bool,
    sessions: i64,
    video: String,
    lesson: Option<String>,
    last_at: i64,
}

async fn analytics(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let mut values: Vec<Param> = vec![text(&place.sub_account_id), text(&place.account_id)];
    let mut clauses: Vec<String> = Vec::new();
    let mut duration = 0.0;
    if let Some(video_id) = input.get("videoId").and_then(Value::as_str) {
        let video = live_video(db, &place, video_id, false).await?;
        duration = duration_of(&video);
        values.push(text(&video.id));
        clauses.push(format!("e.video_id = ${}", values.len()));
    }
    if let Some(lesson_id) = input.get("lessonId").and_then(Value::as_str) {
        let lesson = rows(
            db,
            "SELECT data->>'videoId' AS video FROM membership_objects WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 AND kind = 'lesson'",
            &[text(&place.sub_account_id), text(&place.account_id), text(lesson_id)],
        )
        .await?;
        let Some(first) = lesson.first() else { return Err(not_found().into()) };
        values.push(text(lesson_id));
        clauses.push(format!("e.lesson_id = ${}", values.len()));
        if duration == 0.0 {
            if let Some(video) = first.str("video").filter(|v| !v.is_empty()) {
                duration = video_row(db, &place, &video, false, true).await?.as_ref().map_or(0.0, duration_of);
            }
        }
    }
    let contact = input.get("contactId").and_then(Value::as_str);
    if let Some(contact_id) = contact {
        require_contacts(&ctx, db, &place, &[contact_id.to_owned()]).await?;
        values.push(text(contact_id));
        clauses.push(format!("e.contact_id = ${}", values.len()));
    }
    let sql = format!(
        "SELECT e.session, e.video_id, e.lesson_id, e.contact_id, max(e.position_seconds)::text AS furthest, bool_or(e.kind = 'ended') AS ended,\n                count(*) FILTER (WHERE e.kind = 'play')::text AS plays, max(e.at) AS last_at\n           FROM membership_watch_events e WHERE e.sub_account_id = $1 AND e.account_id = $2 {}\n          GROUP BY e.session, e.video_id, e.lesson_id, e.contact_id",
        clauses.iter().map(|w| format!("AND {w}")).collect::<Vec<_>>().join(" ")
    );
    let sessions = rows(db, &sql, &values).await?;
    let mut viewers: IndexMap<String, Viewer> = IndexMap::new();
    for s in &sessions {
        let key = s.str("contact_id").unwrap_or_else(|| format!("session:{}", s.string("session")));
        let furthest = js::number(&s.string("furthest"));
        let ended = s.bool("ended").unwrap_or(false);
        let last_at = s.ms("last_at").unwrap_or(0);
        let viewer = viewers.entry(key).or_insert_with(|| Viewer {
            furthest: 0.0,
            ended: false,
            sessions: 0,
            video: String::new(),
            lesson: None,
            last_at,
        });
        viewer.furthest = viewer.furthest.max(furthest);
        viewer.ended |= ended;
        viewer.sessions += 1;
        viewer.video = s.string("video_id");
        viewer.lesson = s.str("lesson_id");
        viewer.last_at = viewer.last_at.max(last_at);
    }
    let percent = |v: &Viewer| {
        if v.ended {
            100.0
        } else if duration > 0.0 {
            (v.furthest / duration * 100.0).min(100.0)
        } else {
            0.0
        }
    };
    let all: Vec<&Viewer> = viewers.values().collect();
    let drop_off: Vec<Value> = (0..10)
        .map(|i| {
            let from = (i * 10) as f64;
            let count = all.iter().filter(|v| !v.ended && percent(v) >= from && percent(v) < from + 10.0).count();
            json!({ "fromPercent": i * 10, "viewers": count })
        })
        .collect();
    let average = if all.is_empty() { 0.0 } else { js_round((all.iter().map(|v| percent(v)).sum::<f64>() / all.len() as f64) * 10.0) / 10.0 };
    let history: Vec<Value> = if contact.is_none() {
        Vec::new()
    } else {
        all.iter().map(|v| json!({ "videoId": v.video, "lessonId": v.lesson, "watchedPercent": num(js_round(percent(v) * 10.0) / 10.0), "finished": v.ended, "lastAt": iso(v.last_at) })).collect()
    };
    Ok(json!({
        "starts": all.len(),
        "completions": all.iter().filter(|v| v.ended).count(),
        "averageWatchedPercent": num(average),
        "dropOff": drop_off,
        "rewatches": all.iter().filter(|v| v.sessions > 1).count(),
        "history": history,
    }))
}

fn language_schema() -> Schema {
    z::string().regex(LANGUAGE, None)
}

pub fn tools() -> Vec<Tool> {
    let upload_tool = record_tool(Tool {
        name: "memberships.videos.upload",
        title: "Upload a video",
        description: "Uploads a video (MP4, MOV or WebM) to the Sub-account's video service, for lessons, posts, member pages and replays. It shows processing while a sandboxed job with no network turns it into several stream qualities and a thumbnail, then ready; a file that is not a video, or is damaged, fails alone with a plain reason. Undo sends it to the trash.",
        input: z::object([("name", z::string().max(200)), ("contentType", z::string().max(100).optional()), ("contentBase64", z::string().min(1))]),
        output: video_out_schema(),
        tables: vec!["membership_videos"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Create),
        copy: CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("A course's videos go with it in a Snapshot.") },
        examples: vec![json!({ "name": "Lesson one.mp4", "contentBase64": STANDARD.encode(b"\x00\x00\x00\x18ftypmp42") })],
        handler: handler(upload),
        ..Tool::default()
    });
    let get_tool = record_tool(Tool {
        name: "memberships.videos.get",
        title: "Read a video",
        description: "A video: whether it is processing, ready or failed (and why), its stream qualities, length and captions. memberships.videos.preview gives staff a signed link to watch it.",
        input: z::object([("id", ID.clone())]),
        output: video_out_schema(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        copy: member_data(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(get),
        ..Tool::default()
    });
    let preview_tool = record_tool(Tool {
        name: "memberships.videos.preview",
        title: "Watch a video as staff",
        description: "A signed link on the media domain to watch a ready video, with its captions, for staff building courses. It expires like a Member's.",
        input: z::object([("id", ID.clone())]),
        output: stream_schema(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        copy: member_data(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(preview),
        ..Tool::default()
    });
    let list_tool = record_tool(Tool {
        name: "memberships.videos.list",
        title: "List videos",
        description: "The Sub-account's videos, newest first, with their state.",
        input: z::object([]),
        output: z::object([("videos", z::array(video_out_schema()))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        copy: member_data(),
        examples: vec![json!({})],
        handler: handler(list),
        ..Tool::default()
    });
    let remove_tool = record_tool(Tool {
        name: "memberships.videos.delete",
        title: "Delete a video",
        description: "Sends a video to the trash: lessons that play it stop playing it, and links already issued stop opening it at their expiry. Undo brings it back, and those lessons play it again. Its files are erased for good with the trash's purge.",
        input: z::object([("id", ID.clone())]),
        output: video_out_schema(),
        tables: vec!["membership_videos"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Delete),
        copy: member_data(),
        examples: vec![json!({ "id": EXAMPLE_ID })],
        handler: handler(remove),
        ..Tool::default()
    });
    let stream_tool = record_tool(Tool {
        name: "memberships.videos.stream",
        title: "Get a video stream link",
        description: "A Member's stream link for a lesson's video: a signed address on our media domain that expires, with the signature the player adds to each request, its published captions and a player session for watch events. Issued only while the Member's entitlement and the course's schedule open the lesson; a locked lesson or one they do not hold gets no link, nor does a video still being prepared, which says so.",
        input: z::object([("lessonId", ID.clone())]),
        output: stream_schema(),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        principals: MEMBER.to_vec(),
        copy: member_data(),
        examples: vec![json!({ "lessonId": EXAMPLE_ID })],
        handler: handler(stream),
        ..Tool::default()
    });
    let replay_tool = record_tool(Tool {
        name: "memberships.videos.replay",
        title: "Stream a recording as if live",
        description: "For a webinar's registrants only, inside sites.webinars.watch: the stream of a ready video of the Sub-account, as memberships.videos.stream gives a Member, with how far into it the broadcast that started at startedAt is now (positionSeconds), so the player joins at that point and cannot skip ahead. Its link lasts only until the broadcast ends and 15 minutes after (15 minutes for a visit after the end), so each visit to the watch page gets its own; until names a later end, for a replay watched at one's own pace. A start still to come is refused; a video that is missing, deleted or not ready is not found.",
        input: z::object([("videoId", ID.clone()), ("startedAt", instant()), ("until", instant().optional())]),
        output: stream_schema().extend([("positionSeconds", z::number().min(0)), ("durationSeconds", z::number().min(0))]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        principals: vec![PrincipalKind::Visitor],
        nested_in: Some(vec!["sites.webinars.watch"]),
        copy: member_data(),
        examples: vec![json!({ "videoId": EXAMPLE_ID, "startedAt": "2027-06-16T10:00:00Z" })],
        handler: handler(replay),
        ..Tool::default()
    });
    let events_tool = record_tool(Tool {
        name: "memberships.videos.events",
        title: "Report watch events",
        description: "The player's report of what a Member watched (play, progress, seek, end, each at a position), through our own endpoint, from a player session one of our stream links issued to that Member, while the lesson is still open to them; anything else is refused, so a session issued before an Offer was revoked records nothing after. A report starts the lesson when it was never started (as memberships.lessons.start does), and a lesson's video watched to the end completes the lesson, unless its quiz is still to be passed or its assignment approved.",
        input: z::object([
            ("videoId", ID.clone()),
            ("session", z::string().min(10).max(200)),
            ("events", z::array(z::object([("kind", z::enumeration(&["play", "progress", "seek", "ended"])), ("positionSeconds", z::number().min(0).max(1_000_000))])).min(1).max(100)),
        ]),
        output: z::object([("accepted", z::number().int()), ("lessonCompleted", z::boolean())]),
        tables: vec!["membership_watch_events", "membership_progress", "membership_certificates"],
        action_class: ActionClass::Irreversible,
        undo: UndoRule::none("What was watched stays watched."),
        permission: permission(RoleAction::Create),
        principals: MEMBER.to_vec(),
        includes: vec!["contacts.get"],
        copy: member_data(),
        examples: vec![json!({ "videoId": EXAMPLE_ID, "session": "aaaaaaaaaaaaaaaa.1.-.bbbbbbbb", "events": [{ "kind": "play", "positionSeconds": 0 }] })],
        handler: handler(events),
        ..Tool::default()
    });
    let captions_upload_tool = record_tool(Tool {
        name: "memberships.videos.captions.upload",
        title: "Upload captions for a video",
        description: "Adds a WebVTT caption file in one language to a video, as a draft for review until published. A file that is not valid WebVTT is refused, naming its first bad line; the published captions stay.",
        input: z::object([("videoId", ID.clone()), ("language", language_schema()), ("label", z::string().max(60).optional()), ("text", z::string().min(1).max(5_000_000))]),
        output: video_out_schema(),
        tables: vec!["membership_videos"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        copy: member_data(),
        examples: vec![json!({ "videoId": EXAMPLE_ID, "language": "en", "text": "WEBVTT\n\n00:00:00.000 --> 00:00:02.000\nHello\n" })],
        handler: handler(captions_upload),
        ..Tool::default()
    });
    let captions_generate_tool = record_tool(Tool {
        name: "memberships.videos.captions.generate",
        title: "Generate captions for a video with AI",
        description: "Writes down what is said in a ready video with AI, timed to the words and in the language spoken (it does not translate), as draft captions for review until published with memberships.videos.captions.publish; they replace that language's earlier draft and never touch published captions. The language is found from the words unless named. Paid from the Wallet as AI (drafting), by the video's length: held before the model runs and charged what it used, refused when the Wallet cannot cover it, and a failed transcription saves nothing. A video with no sound gets none; one with no speech gets a draft that says so. Asked again while a generated draft of that language (any, when none is named) is waiting for review, it keeps that draft and charges nothing, unless replace asks for a new transcription. Undo puts that language's earlier draft back; what the transcription cost stays charged.",
        input: z::object([("videoId", ID.clone()), ("language", language_schema().optional()), ("label", z::string().max(60).optional()), ("replace", z::boolean().optional())]),
        output: video_out_schema(),
        tables: vec!["membership_videos", "ai_calls", "ai_cache"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        spends: Some(Spends { estimate: Arc::new(|_, _| CostEstimate { amount_micros: 0, currency: "USD".to_owned(), description: "AI captions, by the length of the video".to_owned() }), reserve: None, when_refused: None, named: None }),
        includes: vec!["ai.gateway.call"],
        calls: Some(Calls::Only(vec!["ai.gateway.call"])),
        copy: member_data(),
        examples: vec![json!({ "videoId": EXAMPLE_ID }), json!({ "videoId": EXAMPLE_ID, "language": "es", "label": "Español" })],
        handler: handler(captions_generate),
        ..Tool::default()
    });
    let captions_publish_tool = record_tool(Tool {
        name: "memberships.videos.captions.publish",
        title: "Publish a video’s captions",
        description: "Publishes the draft captions of a video (one language, or every draft), replacing the published ones of that language, so Members can turn them on in the player. Undo puts the earlier captions back.",
        input: z::object([("videoId", ID.clone()), ("language", z::string().max(20).optional())]),
        output: video_out_schema(),
        tables: vec!["membership_videos"],
        action_class: ActionClass::Reversible,
        permission: permission(RoleAction::Edit),
        copy: member_data(),
        examples: vec![json!({ "videoId": EXAMPLE_ID }), json!({ "videoId": EXAMPLE_ID, "language": "en" })],
        handler: handler(captions_publish),
        ..Tool::default()
    });
    let analytics_tool = record_tool(Tool {
        name: "memberships.videos.analytics.get",
        title: "Read video analytics",
        description: "Watch figures for a video (or a lesson's video, or every video when neither is named): how many Members started, how many finished, where they dropped off (by tenth of the video) and what they watched again; or, for one Contact, their own watch history. Erased Members count in the totals without their identity.",
        input: z::object([("videoId", ID.clone().optional()), ("lessonId", ID.clone().optional()), ("contactId", ID.clone().optional())]),
        output: z::object([
            ("starts", z::number().int()),
            ("completions", z::number().int()),
            ("averageWatchedPercent", z::number()),
            ("dropOff", z::array(z::object([("fromPercent", z::number().int()), ("viewers", z::number().int())]))),
            ("rewatches", z::number().int()),
            ("history", z::array(z::object([("videoId", ID.clone()), ("lessonId", ID.clone().nullable()), ("watchedPercent", z::number()), ("finished", z::boolean()), ("lastAt", instant())]))),
        ]),
        tables: vec![],
        action_class: ActionClass::Read,
        permission: permission(RoleAction::View),
        principals: PRINCIPALS.to_vec(),
        copy: member_data(),
        examples: vec![json!({ "videoId": EXAMPLE_ID }), json!({ "lessonId": EXAMPLE_ID })],
        handler: handler(analytics),
        ..Tool::default()
    });
    vec![
        upload_tool,
        get_tool,
        preview_tool,
        list_tool,
        remove_tool,
        stream_tool,
        replay_tool,
        events_tool,
        captions_upload_tool,
        captions_generate_tool,
        captions_publish_tool,
        analytics_tool,
    ]
}
