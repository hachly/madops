// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use async_trait::async_trait;
use madops_base::context::{CallResult, Ctx, kept};
use madops_base::db::{Db, Param};
use madops_base::error::{Error, ErrorCode};
use madops_base::ids::new_id;
use madops_base::json::{js_cmp, same_value, stringify};
use madops_base::record::cursor::{list_key, read_cursor, write_cursor};
use madops_base::record::schemas::ID;
use madops_base::record::state::{RecordUndoTarget, Restored, UndoItem};
use madops_base::record::{EXAMPLE_ID, Place, changed, db_of, invalid, not_found, one, place_of, record_tool, rows};
use madops_base::shared::js;
use madops_base::shared::url::{WEB_SCHEMES, safe_url};
use madops_base::shared::wall_clock::{is_time_zone, time_zone};
use madops_base::tool::{ActionClass, CopyRule, Permission, RoleAction, Tool, ToolNeed, handler};
use madops_base::z::{self, Schema};
use madops_base::{Module, params};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::chat_design::{CHAT_TYPES, DEFAULT_DESIGN, OFFERED_CHANNELS, PALETTES, design_of, starter_design};
use crate::deps::{Deps, deps, now_iso};
use crate::format::Problem;
use crate::save::refuse;
use crate::schemas::instant;
use crate::store::{LoadOptions, MODULE, load_project};
use madops_base::json::str_in as str_of;
use madops_base::json::text_of;

pub const CHAT_LOADER: &str = "(function(){var d=document;d.querySelectorAll('meta[name=\"ps-chat-widget\"]').forEach(function(m){var s=d.createElement('script');s.async=true;s.src=m.getAttribute('data-src');s.setAttribute('data-widget-key',m.getAttribute('content'));d.head.appendChild(s)})})();";

pub async fn chat_scripts(deps: &Deps, db: &Db, place: &Place, project_id: &str) -> Result<String, Error> {
    let widgets = rows(
        db,
        "SELECT widget_key FROM sites_chat_widgets WHERE sub_account_id = $1 AND account_id = $2 AND state->>'deletedAt' IS NULL AND state->'projectIds' ? $3 ORDER BY created_at, id",
        params![&place.sub_account_id, &place.account_id, project_id],
    )
    .await?;
    if widgets.is_empty() {
        return Ok(String::new());
    }
    let src = format!("{}://{}/_ps/chat.js", deps.sites_scheme, deps.sites_domain);
    let metas: String = widgets.iter().map(|w| format!("<meta name=\"ps-chat-widget\" content=\"{}\" data-src=\"{src}\">", w.string("widget_key"))).collect();
    Ok(format!("{metas}<script>{CHAT_LOADER}</script>"))
}

pub const WIDGET_KIND: &str = "sites-chat-widget";
const CONNECT: &str = "channel-accounts.connect";
const AGENT_GET: &str = "live-ai-agents.get";
const AGENTS: &str = "live-ai-agents.list";
const AGENT_CHANNELS: &str = "live-ai-agents.channels.set";
const CONFIGURE: &str = "live-chat.widgets.configure";
const ACCOUNTS: &str = "channel-accounts.list";
const DEFAULT_NAME: &str = "Website chat";
const ACCOUNT_GET: &str = "channel-accounts.get";

const HANDOFF_CHANNELS: [&str; 3] = ["whatsapp", "facebook", "instagram"];

fn handoff_name(channel: &str) -> &'static str {
    match channel {
        "whatsapp" => "WhatsApp number",
        "facebook" => "Facebook Page",
        _ => "Instagram account",
    }
}

fn chat_type() -> Schema {
    z::enumeration(&CHAT_TYPES)
}

fn spam_action() -> Schema {
    z::enumeration(&["tag", "tag-dnd-sms", "tag-dnd-email", "tag-dnd-both"])
}

fn handoff_accounts() -> Schema {
    z::object([
        ("whatsapp", ID.clone().nullable().optional()),
        ("facebook", ID.clone().nullable().optional()),
        ("instagram", ID.clone().nullable().optional()),
        ("facebookPage", z::string().trim().regex("^[A-Za-z0-9.]{3,80}$", Some("the Page's username or id, as in m.me/<username>")).nullable().optional()),
    ])
}

fn no_channels() -> Map<String, Value> {
    let mut out = Map::new();
    for key in ["whatsapp", "facebook", "instagram", "facebookPage"] {
        out.insert(key.into(), Value::Null);
    }
    out
}

fn no_links() -> Map<String, Value> {
    let mut out = Map::new();
    for key in HANDOFF_CHANNELS {
        out.insert(key.into(), Value::Null);
    }
    out
}

static DIGIT: LazyLock<Regex> = LazyLock::new(|| Regex::new("[0-9]").expect("digit"));
static NON_DIGIT: LazyLock<Regex> = LazyLock::new(|| Regex::new("[^0-9]").expect("non digit"));

fn link_for(channel: &str, address: Option<&str>, facebook_page: Option<&str>) -> Option<String> {
    let at = address.map(js::trim).unwrap_or("");
    match channel {
        "whatsapp" => DIGIT.is_match(at).then(|| format!("https://wa.me/{}", NON_DIGIT.replace_all(at, ""))),
        "instagram" => at.strip_prefix('@').map(|rest| format!("https://ig.me/m/{}", madops_base::js::encode_uri_component(rest))),
        _ => facebook_page.filter(|p| !p.is_empty()).map(|p| format!("https://m.me/{}", madops_base::js::encode_uri_component(p))),
    }
}

fn handoffs_wanted(type_: &str, offered: &[String]) -> Vec<&'static str> {
    HANDOFF_CHANNELS.into_iter().filter(|channel| type_ == *channel || (type_ == "all-in-one" && offered.iter().any(|o| o == channel))).collect()
}

fn handoff_unset(type_: &str, channels: &Map<String, Value>) -> Option<&'static str> {
    let own = HANDOFF_CHANNELS.into_iter().find(|channel| *channel == type_)?;
    (channels.get(own) == Some(&Value::Null)).then_some(own)
}

fn channels_of(state: &Value) -> Map<String, Value> {
    state.get("channels").and_then(Value::as_object).cloned().unwrap_or_default()
}

fn answers_visitors(state: &Value) -> bool {
    state.get("deletedAt").is_none_or(Value::is_null) && handoff_unset(text_of(state, "type"), &channels_of(state)).is_none()
}

fn connect_first(channel: &str) -> Error {
    invalid("type", format!("Connect a {} in Settings › Channels first; the chat hands visitors to it.", handoff_name(channel))).into()
}

fn local_time() -> Schema {
    z::string().regex(r"^([01]\d|2[0-3]):[0-5]\d$", None)
}

fn stored_zone() -> Schema {
    z::string().refine(|v| is_time_zone(v.as_str().unwrap_or("")), "a named IANA time zone, such as Europe/London")
}

fn office_hours(time_zone: Schema) -> Schema {
    let window = || z::object([("opens", local_time()), ("closes", z::union(vec![local_time(), z::literal("24:00")]))]);
    z::object([
        ("timeZone", time_zone),
        ("weekly", z::array(z::object([("day", z::enumeration(&["mon", "tue", "wed", "thu", "fri", "sat", "sun"])), ("windows", z::array(window()).min(1))])).max(7)),
        ("exceptions", z::array(z::object([("date", z::bounded_local_date()), ("windows", z::array(window()))])).max(366).default(json!([]))),
    ])
}

fn pre_chat() -> Schema {
    z::array(z::enumeration(&["name", "email", "phone"])).max(3)
}

fn color() -> Schema {
    z::string().regex("^#[0-9a-fA-F]{6}$", Some("a colour as #rrggbb, such as #2563eb"))
}

fn agent_mode() -> Schema {
    z::enumeration(&["off", "always", "outside-hours"])
}

fn words(max: f64) -> Schema {
    z::string().trim().min(1).max(max)
}

fn optional(max: f64) -> Schema {
    z::string().trim().max(max).nullable()
}

fn picture() -> Schema {
    z::string().trim().max(2_000.0).refine(|v| safe_url(v.as_str().unwrap_or(""), WEB_SCHEMES).is_some(), "a web address, such as https://www.example.com/logo.png").nullable()
}

fn page_pattern() -> Schema {
    z::string().trim().min(1).max(300).regex(r"^\S+$", Some("a page path or address with no spaces, such as /pricing, /blog/* or shop.example.com/*"))
}

fn seconds() -> Schema {
    z::number().int().min(0.0).max(600.0)
}

fn minutes() -> Schema {
    z::number().int().min(1.0).max(1_440.0)
}

fn web_link() -> Schema {
    z::string().trim().max(2_000.0).refine(|v| safe_url(v.as_str().unwrap_or(""), WEB_SCHEMES).is_some(), "a web address, such as https://www.example.com").nullable()
}

fn pixels() -> Schema {
    z::number().int().min(200.0).max(1_200.0)
}

pub fn design_schema() -> Schema {
    z::object([
        ("theme", z::enumeration(&["light", "dark", "auto"]).describe("light, dark, or auto (the visitor's own setting)")),
        ("position", z::enumeration(&["right", "left"]).describe("the side of the page it sits on")),
        ("vertical", z::enumeration(&["bottom", "middle", "top"]).describe("where on that side: the bottom corner (the default), the middle, or the top corner")),
        ("placement", z::enumeration(&["sticky", "inline"]).describe("sticky: fixed in a corner of the page; inline: drawn open within the page, where its code or an element with data-chat-widget=\"<widget key>\" is")),
        ("offsetX", z::number().int().min(0.0).max(200.0).describe("pixels from the side of the page")),
        ("offsetY", z::number().int().min(0.0).max(200.0).describe("pixels from the bottom of the page")),
        ("launcherIcon", z::enumeration(&["chat", "message", "help", "headset", "avatar", "bubbles", "square", "dots", "custom"]).describe("the launcher's picture: one of ours, avatarUrl, or iconUrl (custom)")),
        ("iconUrl", picture().describe("the launcher's own picture, for launcherIcon custom")),
        ("palette", z::enumeration(&["blue", "teal", "tan", "golden", "lavender", "custom"]).describe("the preset colour theme it was given (each puts its colour on the widget, color); custom: its own colours")),
        ("launcherShape", z::enumeration(&["circle", "rounded", "square"])),
        ("launcherSize", z::enumeration(&["small", "medium", "large"])),
        ("launcherText", optional(40.0).describe("words beside the launcher's picture, making it a pill; null for the picture alone")),
        ("panelSize", z::enumeration(&["compact", "standard", "large"]).describe("the chat window's size on a computer while dimension is auto (standard: 340 by 625 pixels; a phone's fills the screen)")),
        ("dimension", z::enumeration(&["auto", "custom"]).describe("auto: the window sized by panelSize; custom: width by height")),
        ("width", pixels().describe("the window's width in pixels, for dimension custom")),
        ("height", pixels().describe("the window's height in pixels, for dimension custom")),
        ("font", z::enumeration(&["system", "page", "serif", "rounded", "mono"]).describe("the typeface; page: the website's own")),
        ("corners", z::enumeration(&["square", "soft", "round"])),
        ("headerColor", color().nullable().describe("the header's colour; null: the widget's colour")),
        ("replyColor", color().nullable().describe("the colour of the team's and agent's replies; null: the theme's")),
        ("logoUrl", picture().describe("the logo in the header")),
        ("avatarUrl", picture().describe("the team's or agent's picture beside replies and the prompt")),
        ("avatarOn", z::boolean().describe("whether the avatar shows")),
        ("avatarAlt", words(120.0).describe("the avatar's words for a screen reader")),
        ("title", words(60.0).describe("the header's title")),
        ("subtitle", optional(120.0).describe("the header's second line")),
        ("teamName", words(40.0).describe("who a person's replies are from")),
        ("aiName", words(40.0).describe("who a Live AI agent's replies are from")),
        ("customCss", z::string().max(20_000.0).nullable().describe("CSS of the business's own, which styles the widget only and never the page")),
        ("prompt", optional(300.0).describe("the welcome message beside the launcher before the chat opens; null for none")),
        ("promptOn", z::boolean().describe("whether the prompt shows (its words stay while off)")),
        ("promptStyle", z::enumeration(&["avatar", "plain"]).describe("the prompt with the avatar beside it, or plain")),
        ("returningPrompt", optional(300.0).describe("the prompt for a visitor who has chatted before, {{name}} their name (left out when unknown); null: the prompt")),
        ("promptDelaySeconds", seconds().describe("seconds after the launcher shows before the prompt does")),
        ("quickReplies", z::array(z::string().trim().min(1).max(80.0)).max(6).describe("buttons a visitor taps to send that message, shown until they write")),
        ("formIntro", words(300.0).describe("the pre-chat form's first line")),
        ("optionalFields", z::array(z::enumeration(&["name", "email", "phone"])).max(3).describe("pre-chat fields a visitor may leave empty; the rest are required")),
        ("nameLabel", words(40.0)),
        ("emailLabel", words(40.0)),
        ("phoneLabel", words(40.0)),
        ("startLabel", words(40.0).describe("the pre-chat form's button")),
        ("successMessage", optional(500.0).describe("said once the pre-chat form is sent; null for nothing")),
        ("placeholder", words(80.0).describe("the message box's hint")),
        ("sendLabel", words(30.0)),
        ("typingText", words(40.0)),
        ("awayStatus", words(200.0).describe("the header's line while the team is away")),
        ("legalText", optional(500.0).describe("a line under the form and the message box, such as the privacy policy (markdown links); null for none")),
        (
            "consent",
            z::object([
                ("wording", z::string().trim().min(1).max(1_000.0).describe("the exact words beside the box, kept with each consent it records")),
                ("channel", z::enumeration(&["sms", "email"]).describe("what a tick consents to: texts to the phone typed, or email to the address typed (that field must be on the form)")),
                ("purpose", z::union(vec![z::literal("marketing"), z::string().regex("^informational:[a-z0-9-]+$", None)]).describe("marketing, or informational:<kind>")),
                ("required", z::boolean().describe("the form needs it ticked")),
                ("ticked", z::boolean().describe("it starts ticked")),
            ])
            .nullable()
            .describe("the pre-chat form's consent box, recorded in the consent ledger for the phone or email typed; null for none"),
        ),
        ("consentNeeded", words(120.0).describe("what the form says when a required box is not ticked")),
        ("attachments", z::boolean().describe("a visitor may send pictures and PDFs (at most 5 a message, 10 MB each)")),
        ("voiceNotes", z::boolean().describe("a visitor may record and send voice notes (10 MB each)")),
        ("attachLabel", words(60.0)),
        ("rating", z::boolean().describe("a visitor may rate the chat thumbs up or down once someone answered; the figures count them")),
        ("rateText", words(80.0)),
        ("ratedText", words(120.0)),
        ("devices", z::array(z::enumeration(&["desktop", "mobile"])).min(1).max(2).describe("the devices it shows on: a computer, a phone (a screen under 768 pixels wide), or both")),
        ("pagesShown", z::array(page_pattern()).max(50).describe("the pages it shows on (a path such as /pricing, or an address with its host; * for anything); none: every page")),
        ("pagesHidden", z::array(page_pattern()).max(50).describe("the pages it never shows on, whatever pagesShown says")),
        ("trigger", z::enumeration(&["load", "delay", "scroll", "exit"]).describe("when the launcher appears: at once, after triggerSeconds, once triggerPercent of the page is scrolled, or as the pointer leaves the page (after triggerSeconds on a phone)")),
        ("triggerSeconds", seconds()),
        ("triggerPercent", z::number().int().min(1.0).max(100.0)),
        ("autoOpenSeconds", seconds().nullable().describe("opens the chat by itself this many seconds after it shows; null never")),
        ("oncePerVisitor", z::boolean().describe("the prompt and the opening by itself happen once per visitor, not on every page")),
        ("hideWhenAway", z::boolean().describe("shows nothing while the office hours are closed and no Live AI agent answers, unless the visitor already has a chat")),
        ("sound", z::boolean().describe("a short sound when a reply arrives")),
        ("contactForm", z::boolean().describe("whether the contact form shows (its fields are preChat; off asks nothing)")),
        ("messageLabel", words(40.0).describe("the SMS / Email form's message box label")),
        ("liveMessage", optional(500.0).describe("said after the visitor's first message while a person is to answer; null for nothing")),
        ("liveWelcome", optional(500.0).describe("said as a person first answers; null for nothing")),
        ("idleMinutes", minutes().nullable().describe("minutes the visitor may stay quiet after an answer before idleMessage shows; null never")),
        ("idleMessage", words(500.0)),
        ("closeMinutes", minutes().nullable().describe("minutes without a message, once the visitor wrote, before the chat ends in the widget with closedMessage (then the restart card); null never")),
        ("closedMessage", words(500.0)),
        ("redirectOn", z::boolean().describe("a message with a link button after the contact form (redirectUrl required while on)")),
        ("redirectText", words(300.0)),
        ("redirectLabel", words(60.0)),
        ("redirectUrl", web_link()),
        ("loadOnInteraction", z::boolean().describe("waits for the visitor's first scroll, click, touch or key (or 8 seconds) before it loads")),
        ("poweredBy", z::boolean().describe("whether the \"Powered by\" line shows at the foot of the chat window")),
        ("brandingOn", z::boolean().describe("the agency's own \"Powered by\" line instead of the Brand's (brandingUrl required while on)")),
        ("brandingTitle", words(40.0)),
        ("brandingName", optional(80.0)),
        ("brandingUrl", web_link()),
        ("endedText", words(200.0).describe("the line once the chat has ended")),
        ("feedbackTitle", words(40.0)),
        ("restartText", words(120.0)),
        ("restartLabel", words(40.0)),
        ("ackIcon", z::enumeration(&["chat", "smile", "check"]).describe("the picture beside the feedback card")),
        ("ackColor", color().describe("the feedback card picture's circle colour")),
        ("language", z::enumeration(&["en-US"]).describe("the widget's language (English only for now)")),
        ("channelsOffered", z::array(z::enumeration(&OFFERED_CHANNELS)).min(1).max(5).describe("what an All-in-one widget offers (a hand-off only once its Channel account is set)")),
    ])
}

fn design_change() -> Schema {
    design_schema().partial()
}

fn design_with(was: &Map<String, Value>, change: Option<&Value>) -> Map<String, Value> {
    let mut next = was.clone();
    if let Some(Value::Object(change)) = change {
        for (name, value) in change {
            next.insert(name.clone(), value.clone());
        }
    }
    let names: Vec<String> = next.keys().cloned().collect();
    for name in names {
        let value = next[&name].clone();
        if value == json!("") && DEFAULT_DESIGN.get(&name) == Some(&Value::Null) {
            next.insert(name, Value::Null);
        } else if name.ends_with("Color")
            && let Value::String(text) = value
        {
            next.insert(name, json!(js::to_lower(&text)));
        }
    }
    next
}

fn widget_schema() -> Schema {
    z::object([
        ("id", ID.clone()),
        ("name", z::string()),
        ("channelAccountId", ID.clone()),
        ("widgetKey", z::string()),
        ("installCode", z::string()),
        ("allowedHosts", z::array(z::string())),
        ("projectIds", z::array(ID.clone())),
        ("preChat", pre_chat()),
        ("greeting", z::string().nullable()),
        ("officeHours", office_hours(stored_zone()).nullable()),
        ("awayMessage", z::string().nullable()),
        ("agentId", ID.clone().nullable()),
        ("agentMode", agent_mode()),
        ("aiNotice", z::string().nullable()),
        ("color", z::string().nullable()),
        ("design", design_schema()),
        ("type", chat_type()),
        ("channels", z::object([("whatsapp", ID.clone().nullable()), ("facebook", ID.clone().nullable()), ("instagram", ID.clone().nullable()), ("facebookPage", z::string().nullable())])),
        ("links", z::object([("whatsapp", z::string().nullable()), ("facebook", z::string().nullable()), ("instagram", z::string().nullable())])),
        ("spam", z::boolean()),
        ("spamAction", spam_action()),
        ("previewUrl", z::string()),
    ])
}

fn listed_widget() -> Schema {
    widget_schema().extend([("status", z::enumeration(&["active", "off"])), ("createdAt", instant()), ("updatedAt", instant()), ("deletedAt", instant().nullable())])
}

fn greeting_schema() -> Schema {
    z::string().max(500.0).nullable()
}

fn away_schema() -> Schema {
    z::string().max(1_000.0).nullable()
}

fn notice_schema() -> Schema {
    z::string().max(500.0).nullable()
}

fn chat_definition() -> Schema {
    z::object([
        ("type", chat_type()),
        ("preChat", pre_chat()),
        ("greeting", greeting_schema()),
        ("officeHours", office_hours(stored_zone()).nullable()),
        ("awayMessage", away_schema()),
        ("aiNotice", notice_schema()),
        ("color", color().nullable()),
        ("spam", z::boolean()),
        ("spamAction", spam_action()),
        ("design", design_change().optional().describe("its design; left out, or a field left out, takes the default")),
    ])
}

fn copied_rule() -> CopyRule {
    CopyRule { snapshots: "copy", shared_items: "not-applicable", reason: Some("Snapshots copy chat widgets; each copy is its own live-chat Channel account.") }
}

#[derive(Clone)]
struct WidgetRow {
    id: String,
    channel_account_id: String,
    widget_key: String,
    state: Value,
    version: i64,
    created_at: String,
    updated_at: String,
}

const SELECT: &str = "SELECT id, channel_account_id, widget_key, state, version::text AS version, created_at, updated_at FROM sites_chat_widgets";

fn merged(base: Map<String, Value>, over: Option<&Value>) -> Value {
    let mut out = base;
    if let Some(Value::Object(over)) = over {
        for (k, v) in over {
            out.insert(k.clone(), v.clone());
        }
    }
    Value::Object(out)
}

fn state_of(stored: &Value) -> Value {
    let mut state = stored.as_object().cloned().unwrap_or_default();
    let or_null = |key: &str| stored.get(key).filter(|v| !v.is_null()).cloned().unwrap_or(Value::Null);
    let away = or_null("awayMessage");
    let color = or_null("color");
    state.insert("awayMessage".into(), away);
    state.insert("color".into(), color);
    state.insert("design".into(), Value::Object(design_of(stored.get("design").unwrap_or(&Value::Null))));
    let type_ = stored.get("type").and_then(Value::as_str).filter(|t| CHAT_TYPES.contains(t)).unwrap_or("live");
    state.insert("type".into(), json!(type_));
    state.insert("channels".into(), merged(no_channels(), stored.get("channels")));
    state.insert("links".into(), merged(no_links(), stored.get("links")));
    state.insert("spam".into(), stored.get("spam").filter(|v| !v.is_null()).cloned().unwrap_or(json!(false)));
    state.insert("spamAction".into(), stored.get("spamAction").filter(|v| !v.is_null()).cloned().unwrap_or(json!("tag")));
    Value::Object(state)
}

fn fits(schema: &Schema, value: &Value, fallback: Value) -> Value {
    schema.parse(value).unwrap_or(fallback)
}

fn definition_of(state: &Value) -> Value {
    let design_shape = design_schema();
    let shape = design_shape.shape().map(<[(String, Schema)]>::to_vec).unwrap_or_default();
    let mut design = Map::new();
    if let Some(saved) = state.get("design").and_then(Value::as_object) {
        for (field, value) in saved {
            if shape.iter().find(|(name, _)| name == field).is_some_and(|(_, schema)| schema.parse(value).is_ok()) {
                design.insert(field.clone(), value.clone());
            }
        }
    }
    let get = |key: &str| state.get(key).cloned().unwrap_or(Value::Null);
    json!({
        "type": get("type"),
        "preChat": fits(&pre_chat(), &get("preChat"), json!([])),
        "greeting": fits(&greeting_schema(), &get("greeting"), Value::Null),
        "officeHours": fits(&office_hours(stored_zone()).nullable(), &get("officeHours"), Value::Null),
        "awayMessage": fits(&away_schema(), &get("awayMessage"), Value::Null),
        "aiNotice": fits(&notice_schema(), &get("aiNotice"), Value::Null),
        "color": fits(&color().nullable(), &get("color"), Value::Null),
        "spam": get("spam"),
        "spamAction": get("spamAction"),
        "design": design,
    })
}

fn widget_row(row: &madops_base::db::Row) -> WidgetRow {
    WidgetRow {
        id: row.string("id"),
        channel_account_id: row.string("channel_account_id"),
        widget_key: row.string("widget_key"),
        state: state_of(&row.value("state")),
        version: row.i64("version").unwrap_or(0),
        created_at: row.string("created_at"),
        updated_at: row.string("updated_at"),
    }
}

async fn load_widget(db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<WidgetRow>, Error> {
    let sql = format!("{SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 {}", if lock { "FOR UPDATE" } else { "" });
    Ok(one(db, &sql, params![&place.sub_account_id, &place.account_id, id]).await?.as_ref().map(widget_row))
}

async fn agents_here(ctx: &Ctx) -> Result<Vec<Value>, Error> {
    let mut agents: Vec<Value> = Vec::new();
    let mut input = json!({ "limit": 200 });
    loop {
        let page = call(ctx, AGENTS, input.clone()).await?.map_err(Error::from)?;
        agents.extend(page["agents"].as_array().cloned().unwrap_or_default());
        let Some(cursor) = page["cursor"].as_str() else { break };
        input["cursor"] = json!(cursor);
    }
    agents.sort_by_key(|agent| agent["liveVersion"].is_null());
    Ok(agents)
}

fn show_agent(row: &mut WidgetRow, agents: &[Value]) -> Vec<String> {
    let on: Vec<String> = agents
        .iter()
        .filter(|agent| agent["channelAccountIds"].as_array().is_some_and(|ids| ids.iter().any(|id| *id == row.channel_account_id)))
        .filter_map(|agent| agent["id"].as_str().map(str::to_owned))
        .collect();
    let mode = match on.first() {
        None => "off",
        Some(_) if text_of(&row.state, "agentMode") == "outside-hours" => "outside-hours",
        Some(_) => "always",
    };
    row.state["agentId"] = json!(on.first());
    row.state["agentMode"] = json!(mode);
    on
}

async fn load_shown(ctx: &Ctx, db: &Db, place: &Place, id: &str, lock: bool) -> Result<Option<(WidgetRow, Vec<String>)>, Error> {
    let Some(mut row) = load_widget(db, place, id, lock).await? else { return Ok(None) };
    let on = show_agent(&mut row, &agents_here(ctx).await?);
    Ok(Some((row, on)))
}

fn deleted(state: &Value) -> bool {
    state.get("deletedAt").is_some_and(|d| !d.is_null())
}

pub async fn widget_channel_of(db: &Db, place: &Place, id: &str) -> Result<Option<String>, Error> {
    Ok(load_widget(db, place, id, false).await?.filter(|row| !deleted(&row.state)).map(|row| row.channel_account_id))
}

async fn write_widget(db: &Db, place: &Place, id: &str, state: &Value) -> Result<i64, Error> {
    let saved = one(
        db,
        "UPDATE sites_chat_widgets SET state = $4, version = version + 1, updated_at = now() WHERE sub_account_id = $1 AND account_id = $2 AND id = $3 RETURNING version::text AS version",
        params![&place.sub_account_id, &place.account_id, id, stringify(state)],
    )
    .await?;
    Ok(saved.and_then(|r| r.i64("version")).unwrap_or(0))
}

async fn call(ctx: &Ctx, name: &str, input: Value) -> Result<Result<Value, madops_base::error::ToolError>, Error> {
    Ok(match ctx.tools().call(name, input).await? {
        CallResult::Ok { data, .. } => Ok(data),
        CallResult::Err(error) => Err(error),
    })
}

async fn configure(ctx: &Ctx, channel_account_id: &str, state: &Value) -> Result<(), Error> {
    let design = state.get("design").cloned().unwrap_or(Value::Null);
    let form = design.get("contactForm").is_some_and(madops_base::js::truthy);
    let get = |key: &str| state.get(key).cloned().unwrap_or(Value::Null);
    let set = call(
        ctx,
        CONFIGURE,
        json!({
            "channelAccountId": channel_account_id,
            "allowedHosts": get("allowedHosts"),
            "preChat": if form { get("preChat") } else { json!([]) },
            "greeting": get("greeting"),
            "officeHours": get("officeHours"),
            "awayMessage": get("awayMessage"),
            "agentMode": get("agentMode"),
            "aiNotice": get("aiNotice"),
            "color": get("color"),
            "attachments": design.get("attachments").cloned().unwrap_or(Value::Null),
            "voiceNotes": design.get("voiceNotes").cloned().unwrap_or(Value::Null),
            "rating": design.get("rating").cloned().unwrap_or(Value::Null),
            "consent": if form { design.get("consent").cloned().unwrap_or(Value::Null) } else { Value::Null },
            "spam": get("spam"),
            "spamAction": get("spamAction"),
            "open": answers_visitors(state),
        }),
    )
    .await?;
    set.map(|_| ()).map_err(Error::from)
}

pub struct WidgetTarget;

#[async_trait]
impl RecordUndoTarget for WidgetTarget {
    fn includes(&self) -> Vec<String> {
        vec![CONFIGURE.to_owned(), AGENTS.to_owned()]
    }

    async fn lock_version(&self, db: &Db, place: &Place, record_id: &str) -> Result<Option<i64>, Error> {
        Ok(load_widget(db, place, record_id, true).await?.map(|r| r.version))
    }

    async fn restore(&self, db: &Db, place: &Place, record_id: &str, state: &Value, _was: Option<&Value>, _ctx: Option<&Ctx>) -> Result<Restored, Error> {
        let Some(row) = load_widget(db, place, record_id, true).await? else { return Err(Error::other(format!("chat widget {record_id} is gone"))) };
        let at = one(db, "SELECT now() AS now", &[]).await?.map(|r| r.string("now")).unwrap_or_default();
        let next = if state.is_null() {
            let mut next = row.state.as_object().cloned().unwrap_or_default();
            next.insert("deletedAt".into(), json!(at));
            Value::Object(next)
        } else {
            state.clone()
        };
        Ok(Restored { version: write_widget(db, place, record_id, &next).await?, ..Restored::default() })
    }

    async fn after_undo(&self, ctx: &Ctx, place: &Place, items: &[UndoItem]) -> Result<(), Error> {
        let db = db_of(ctx)?;
        for item in items {
            let Some((row, _)) = load_shown(ctx, db, place, &item.record_id, false).await? else { continue };
            if let Err(error) = configure(ctx, &row.channel_account_id, &row.state).await {
                if error.as_tool().is_some_and(|t| t.code == ErrorCode::NotFound) {
                    continue;
                }
                return Err(error);
            }
        }
        Ok(())
    }
}

pub fn widget_undo_targets() -> Vec<(&'static str, Arc<dyn RecordUndoTarget>)> {
    vec![(WIDGET_KIND, Arc::new(WidgetTarget))]
}

static HOST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?(\.[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?)+$").expect("host"));
static WEB_SCHEME: LazyLock<Regex> = LazyLock::new(|| Regex::new("^https?://").expect("scheme"));

pub fn install_code(all: &Deps, widget_key: &str) -> String {
    format!("<script async src=\"{}://{}/_ps/chat.js\" data-widget-key=\"{widget_key}\"></script>", all.sites_scheme, all.sites_domain)
}

struct Placed {
    id: String,
    channel_account_id: String,
    widget_key: String,
}

fn out(all: &Deps, row: &Placed, state: &Value) -> Map<String, Value> {
    let get = |key: &str| state.get(key).cloned().unwrap_or(Value::Null);
    let mut o = Map::new();
    o.insert("id".into(), json!(row.id));
    o.insert("name".into(), get("name"));
    o.insert("channelAccountId".into(), json!(row.channel_account_id));
    o.insert("widgetKey".into(), json!(row.widget_key));
    o.insert("installCode".into(), json!(install_code(all, &row.widget_key)));
    for key in ["allowedHosts", "projectIds", "preChat", "greeting", "officeHours", "awayMessage", "agentId", "agentMode", "aiNotice", "color", "design", "type", "channels", "links", "spam", "spamAction"] {
        o.insert(key.into(), get(key));
    }
    o.insert("previewUrl".into(), json!(format!("{}://{}/_ps/chat-preview", all.sites_scheme, all.sites_domain)));
    o
}

fn placed(row: &WidgetRow) -> Placed {
    Placed { id: row.id.clone(), channel_account_id: row.channel_account_id.clone(), widget_key: row.widget_key.clone() }
}

fn listed(all: &Deps, row: &WidgetRow) -> Map<String, Value> {
    let mut o = out(all, &placed(row), &row.state);
    o.insert("status".into(), json!(if answers_visitors(&row.state) { "active" } else { "off" }));
    o.insert("createdAt".into(), json!(row.created_at));
    o.insert("updatedAt".into(), json!(row.updated_at));
    o.insert("deletedAt".into(), row.state.get("deletedAt").cloned().unwrap_or(Value::Null));
    o
}

fn with_warnings(mut o: Map<String, Value>, warnings: &[String]) -> Value {
    o.insert("warnings".into(), json!(warnings));
    Value::Object(o)
}

async fn next_name(db: &Db, place: &Place) -> Result<String, Error> {
    let taken = rows(db, "SELECT state->>'name' AS name FROM sites_chat_widgets WHERE sub_account_id = $1 AND account_id = $2 AND state->>'name' ~ '^Website chat( [0-9]{1,6})?$'", params![&place.sub_account_id, &place.account_id]).await?;
    let used: Vec<i64> = taken
        .iter()
        .map(|r| {
            let name = r.string("name");
            if name == DEFAULT_NAME { 1 } else { name[DEFAULT_NAME.len() + 1..].parse().unwrap_or(0) }
        })
        .collect();
    if !used.contains(&1) {
        return Ok(DEFAULT_NAME.to_owned());
    }
    let mut n = 2;
    while used.contains(&n) {
        n += 1;
    }
    Ok(format!("{DEFAULT_NAME} {n}"))
}

struct Account {
    id: String,
    address: Option<String>,
}

async fn account_for(ctx: &Ctx, channel: &str, id: Option<&str>) -> Result<Option<Account>, Error> {
    if let Some(id) = id {
        let found = match call(ctx, ACCOUNT_GET, json!({ "id": id })).await? {
            Ok(found) => found,
            Err(error) if error.code == ErrorCode::NotFound => return Err(invalid(&format!("channels.{channel}"), format!("That {} is not connected here.", handoff_name(channel))).into()),
            Err(error) => return Err(error.into()),
        };
        if found.get("channel").and_then(Value::as_str) != Some(channel) || found.get("status").and_then(Value::as_str) == Some("disconnected") {
            return Err(invalid(&format!("channels.{channel}"), format!("That is not a connected {}.", handoff_name(channel))).into());
        }
        return Ok(Some(Account { id: found.get("id").and_then(Value::as_str).unwrap_or("").to_owned(), address: found.get("address").and_then(Value::as_str).map(str::to_owned) }));
    }
    let listed = call(ctx, ACCOUNTS, json!({ "channel": channel })).await?.map_err(Error::from)?;
    Ok(listed
        .get("channelAccounts")
        .and_then(Value::as_array)
        .and_then(|accounts| accounts.iter().find(|a| a.get("status").and_then(Value::as_str) == Some("healthy")))
        .map(|a| Account { id: a.get("id").and_then(Value::as_str).unwrap_or("").to_owned(), address: a.get("address").and_then(Value::as_str).map(str::to_owned) }))
}

async fn handoffs(ctx: &Ctx, type_: &str, was: &Map<String, Value>, change: Option<&Value>) -> Result<(Map<String, Value>, Map<String, Value>), Error> {
    let mut channels = was.clone();
    if let Some(Value::Object(change)) = change {
        for (k, v) in change {
            channels.insert(k.clone(), v.clone());
        }
    }
    let mut links = no_links();
    for channel in HANDOFF_CHANNELS {
        let own = type_ == channel;
        if channels.get(channel) == Some(&Value::Null) && !own {
            continue;
        }
        let named = str_of(&channels, channel).map(str::to_owned);
        let Some(account) = account_for(ctx, channel, named.as_deref()).await? else { continue };
        channels.insert(channel.into(), json!(account.id));
        links.insert(channel.into(), json!(link_for(channel, account.address.as_deref(), str_of(&channels, "facebookPage"))));
    }
    if let Some(unset) = handoff_unset(type_, &channels) {
        return Err(connect_first(unset));
    }
    Ok((channels, links))
}

fn check_links(design: &Map<String, Value>) -> Result<(), Error> {
    let mut problems = Vec::new();
    let on = |key: &str| design.get(key).is_some_and(madops_base::js::truthy);
    if on("brandingOn") && design.get("brandingUrl") == Some(&Value::Null) {
        problems.push(Problem::new("design.brandingUrl", "Add the agency's website address: the branding links to it."));
    }
    if on("redirectOn") && design.get("redirectUrl") == Some(&Value::Null) {
        problems.push(Problem::new("design.redirectUrl", "Add the address the redirect button opens."));
    }
    if problems.is_empty() { Ok(()) } else { Err(refuse(&problems)) }
}

fn hosts_of(hosts: &[Value]) -> Result<Vec<String>, Error> {
    let mut problems = Vec::new();
    let mut named: Vec<String> = Vec::new();
    for (i, text) in hosts.iter().enumerate() {
        let text = text.as_str().unwrap_or("");
        let lowered = js::to_lower(js::trim(text));
        let unschemed = WEB_SCHEME.replace(&lowered, "");
        let host = unschemed.split('/').next().unwrap_or("").to_owned();
        let length = js::len16(&host);
        if !((1..=253).contains(&length) && HOST.is_match(&host)) {
            problems.push(Problem::new(format!("allowedHosts.{i}"), format!("{text} is not a host name, such as www.example.com.")));
        } else if !named.contains(&host) {
            named.push(host);
        }
    }
    if problems.is_empty() { Ok(named) } else { Err(refuse(&problems)) }
}

fn unique_strings(items: &[Value]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items.iter().filter_map(Value::as_str) {
        if !out.iter().any(|o| o == item) {
            out.push(item.to_owned());
        }
    }
    out
}

async fn check_projects(ctx: &Ctx, db: &Db, place: &Place, ids: &[Value]) -> Result<Vec<String>, Error> {
    let unique = unique_strings(ids);
    for id in &unique {
        if load_project(db, place, id, &now_iso(ctx), LoadOptions::default()).await?.is_none() {
            return Err(not_found().into());
        }
    }
    Ok(unique)
}

async fn place_agent(ctx: &Ctx, channel_account_id: &str, on: &[String], to: Option<&str>) -> Result<(), Error> {
    async fn shift(ctx: &Ctx, channel_account_id: &str, agent_id: &str, add: bool) -> Result<(), Error> {
        let found = match call(ctx, AGENT_GET, json!({ "id": agent_id })).await? {
            Ok(found) => found,
            Err(error) if add => return Err(if error.code == ErrorCode::NotFound { not_found().into() } else { error.into() }),
            Err(_) => return Ok(()),
        };
        let current = unique_strings(found.get("channelAccountIds").and_then(Value::as_array).map_or(&[][..], Vec::as_slice));
        let current_all: Vec<String> = found.get("channelAccountIds").and_then(Value::as_array).map_or(&[][..], Vec::as_slice).iter().filter_map(Value::as_str).map(str::to_owned).collect();
        let next: Vec<String> = if add {
            let mut next = current.clone();
            if !next.iter().any(|c| c == channel_account_id) {
                next.push(channel_account_id.to_owned());
            }
            next
        } else {
            current_all.iter().filter(|c| *c != channel_account_id).cloned().collect()
        };
        let mut a = next.clone();
        a.sort_by(|x, y| js_cmp(x, y));
        let mut b = current_all.clone();
        b.sort_by(|x, y| js_cmp(x, y));
        if same_value(&json!(a), &json!(b)) {
            return Ok(());
        }
        match call(ctx, AGENT_CHANNELS, json!({ "id": agent_id, "channelAccountIds": next })).await? {
            Ok(_) => Ok(()),
            Err(error) if error.code == ErrorCode::InvalidInput => Err(invalid("agentId", error.message.clone()).into()),
            Err(error) => Err(error.into()),
        }
    }
    for from in on.iter().filter(|agent| Some(agent.as_str()) != to) {
        shift(ctx, channel_account_id, from, false).await?;
    }
    if let Some(to) = to {
        shift(ctx, channel_account_id, to, true).await?;
    }
    Ok(())
}

async fn insert_widget(ctx: &Ctx, db: &Db, place: &Place, state: &Value) -> Result<Placed, Error> {
    let connected = call(ctx, CONNECT, json!({ "channel": "live-chat", "name": state.get("name").cloned().unwrap_or(Value::Null), "credentials": {} })).await?.map_err(Error::from)?;
    let account = connected.get("connected").and_then(Value::as_array).and_then(|a| a.first()).cloned().unwrap_or(Value::Null);
    let Some(address) = account.get("address").and_then(Value::as_str).filter(|a| !a.is_empty()).map(str::to_owned) else {
        return Err(Error::other("the live-chat Channel account came back without its key"));
    };
    let account_id = account.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
    let id = new_id();
    db.execute(
        "INSERT INTO sites_chat_widgets (sub_account_id, account_id, id, channel_account_id, widget_key, state, created_at, updated_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $7)",
        params![&place.sub_account_id, &place.account_id, &id, &account_id, &address, stringify(state), now_iso(ctx)],
    )
    .await?;
    configure(ctx, &account_id, state).await?;
    changed(ctx, WIDGET_KIND, &id, None, (state, 1));
    Ok(Placed { id, channel_account_id: account_id, widget_key: address })
}

async fn bind_handoffs(ctx: &Ctx, type_: &str, design: &Map<String, Value>, was: &Map<String, Value>, given: Option<&Value>) -> Result<(Map<String, Value>, Map<String, Value>, Vec<String>), Error> {
    let given = given.and_then(Value::as_object);
    let mut channels = no_channels();
    let page = match given.and_then(|g| g.get("facebookPage")) {
        Some(page) => page.clone(),
        None => was.get("facebookPage").cloned().unwrap_or(Value::Null),
    };
    channels.insert("facebookPage".into(), page);
    let mut links = no_links();
    let mut warnings = Vec::new();
    let offered: Vec<String> = design.get("channelsOffered").and_then(Value::as_array).map_or(&[][..], Vec::as_slice).iter().filter_map(Value::as_str).map(str::to_owned).collect();
    let wanted = handoffs_wanted(type_, &offered);
    for channel in HANDOFF_CHANNELS {
        let named = given.and_then(|g| g.get(channel));
        let mut account = None;
        match named {
            Some(Value::String(id)) => account = account_for(ctx, channel, Some(id)).await?,
            None => {
                if let Some(id) = was.get(channel).and_then(Value::as_str) {
                    account = account_for(ctx, channel, Some(id)).await.unwrap_or(None);
                }
            }
            Some(_) => {}
        }
        if account.is_none() && named.is_none() && wanted.contains(&channel) {
            account = account_for(ctx, channel, None).await?;
        }
        let Some(account) = account else {
            if channel == type_ {
                warnings.push(format!(
                    "No {} is chosen or connected here, so the widget's hand-off is left unset and the widget is off (visitors are told the chat is not available): connect one in Settings › Channels and choose it on the widget to turn it on.",
                    handoff_name(channel)
                ));
            } else if wanted.contains(&channel) {
                warnings.push(format!("No {} is chosen or connected here, so its hand-off is left unset: connect one in Settings › Channels and choose it on the widget.", handoff_name(channel)));
            }
            continue;
        };
        channels.insert(channel.into(), json!(account.id));
        let link = link_for(channel, account.address.as_deref(), str_of(&channels, "facebookPage"));
        links.insert(channel.into(), json!(link));
        if channel == "facebook" && link.is_none() {
            warnings.push("The Facebook Page's username (channels.facebookPage) is left to give here: the Messenger hand-off links to it.".to_owned());
        }
    }
    Ok((channels, links, warnings))
}

fn trimmed_or_null(value: Option<&Value>) -> Value {
    match value.and_then(Value::as_str).map(js::trim) {
        Some(text) if !text.is_empty() => json!(text),
        _ => Value::Null,
    }
}

fn lower_or_null(value: Option<&Value>) -> Value {
    value.and_then(Value::as_str).map_or(Value::Null, |c| json!(js::to_lower(c)))
}

fn palette_color(palette: &str) -> Value {
    PALETTES.iter().find(|(name, _)| *name == palette).map_or(Value::Null, |(_, c)| json!(c))
}

async fn create(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let allowed_hosts = hosts_of(input.get("allowedHosts").and_then(Value::as_array).map_or(&[][..], Vec::as_slice))?;
    let project_ids = check_projects(&ctx, db, &place, input.get("projectIds").and_then(Value::as_array).map_or(&[][..], Vec::as_slice)).await?;
    let typed = input.get("type").and_then(Value::as_str);
    let type_ = typed.unwrap_or("live");
    let base = match typed {
        None => DEFAULT_DESIGN.clone(),
        Some(t) => design_with(&DEFAULT_DESIGN, Some(&Value::Object(starter_design(t)))),
    };
    let design = design_with(&base, input.get("design"));
    check_links(&design)?;
    let (channels, links) = handoffs(&ctx, type_, &no_channels(), input.get("channels")).await?;
    let name = match input.get("name").and_then(Value::as_str) {
        Some(name) => name.to_owned(),
        None => next_name(db, &place).await?,
    };
    let starter: Vec<&str> = match typed {
        None => vec![],
        Some("sms-email") => vec!["name", "phone", "email"],
        Some(_) => vec!["name", "phone"],
    };
    let pre_chat = match input.get("preChat").and_then(Value::as_array) {
        Some(given) => unique_strings(given),
        None => starter.into_iter().map(str::to_owned).collect(),
    };
    let greeting = match trimmed_or_null(input.get("greeting")) {
        Value::Null if typed.is_some() => json!("Write your question below and someone from our team will get back to you."),
        other => other,
    };
    let color = match input.get("color") {
        Some(given) => lower_or_null(Some(given)),
        None if typed.is_none() => Value::Null,
        None => match design.get("palette").and_then(Value::as_str) {
            Some("custom") | None => Value::Null,
            Some(palette) => palette_color(palette),
        },
    };
    let state = json!({
        "name": name,
        "allowedHosts": allowed_hosts,
        "projectIds": project_ids,
        "preChat": pre_chat,
        "greeting": greeting,
        "officeHours": input.get("officeHours").cloned().unwrap_or(Value::Null),
        "awayMessage": trimmed_or_null(input.get("awayMessage")),
        "agentId": null,
        "agentMode": "off",
        "aiNotice": null,
        "color": color,
        "design": design,
        "type": type_,
        "channels": channels,
        "links": links,
        "spam": input.get("spam").and_then(Value::as_bool).unwrap_or(typed.is_some()),
        "spamAction": input.get("spamAction").and_then(Value::as_str).unwrap_or("tag"),
        "deletedAt": null,
    });
    let made = insert_widget(&ctx, db, &place, &state).await?;
    Ok(Value::Object(out(&all, &made, &state)))
}

async fn update(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some((row, on)) = load_shown(&ctx, db, &place, input["id"].as_str().unwrap_or(""), true).await?.filter(|(r, _)| !deleted(&r.state)) else {
        return Err(not_found().into());
    };
    let was = row.state.clone();
    let was_type = text_of(&was, "type").to_owned();
    let was_channels = channels_of(&was);
    let agent_id = match input.get("agentId") {
        Some(given) => given.as_str().map(str::to_owned),
        None => was.get("agentId").and_then(Value::as_str).map(str::to_owned),
    };
    let mut agent_mode = input.get("agentMode").and_then(Value::as_str).unwrap_or(text_of(&was, "agentMode")).to_owned();
    if agent_id.is_none() {
        agent_mode = "off".to_owned();
    } else if input.get("agentId").is_some() && input.get("agentMode").is_none() && agent_mode == "off" {
        agent_mode = "always".to_owned();
    }
    let answering = agent_id.is_some() && agent_mode != "off";
    let ai_notice = match input.get("aiNotice") {
        Some(given) => trimmed_or_null(Some(given)),
        None => was.get("aiNotice").cloned().unwrap_or(Value::Null),
    };
    let was_design = was.get("design").and_then(Value::as_object).cloned().unwrap_or_default();
    let design = match input.get("design") {
        Some(change) => design_with(&was_design, Some(change)),
        None => was_design,
    };
    if input.get("design").is_some() {
        check_links(&design)?;
    }
    let unset = if input.get("channels").is_none() { handoff_unset(&was_type, &was_channels) } else { None };
    let (mut channels, mut links) = match input.get("channels") {
        Some(change) => handoffs(&ctx, &was_type, &was_channels, Some(change)).await?,
        None => (was_channels.clone(), was.get("links").and_then(Value::as_object).cloned().unwrap_or_default()),
    };
    let own = match unset {
        None => None,
        Some(unset) => account_for(&ctx, unset, None).await?,
    };
    if let (Some(unset), Some(own)) = (unset, own) {
        channels.insert(unset.into(), json!(own.id));
        links.insert(unset.into(), json!(link_for(unset, own.address.as_deref(), str_of(&was_channels, "facebookPage"))));
    }
    let mut next = was.as_object().cloned().unwrap_or_default();
    if let Some(name) = input.get("name") {
        next.insert("name".into(), name.clone());
    }
    if let Some(hosts) = input.get("allowedHosts").and_then(Value::as_array) {
        next.insert("allowedHosts".into(), json!(hosts_of(hosts)?));
    }
    if let Some(ids) = input.get("projectIds").and_then(Value::as_array) {
        next.insert("projectIds".into(), json!(check_projects(&ctx, db, &place, ids).await?));
    }
    if let Some(host) = input.get("addHost") {
        let mut hosts = was["allowedHosts"].as_array().cloned().unwrap_or_default();
        if !hosts.is_empty() {
            hosts.push(host.clone());
            let hosts = hosts_of(&hosts)?;
            if hosts.len() > 50 { return Err(crate::save::refuse_one("addHost", "A Chat widget allows up to 50 hosts.")); }
            next.insert("allowedHosts".into(), json!(hosts));
        }
    }
    if let Some(id) = input.get("addProjectId") {
        let mut ids = was["projectIds"].as_array().cloned().unwrap_or_default();
        ids.push(id.clone());
        let ids = check_projects(&ctx, db, &place, &ids).await?;
        if ids.len() > 50 { return Err(crate::save::refuse_one("addProjectId", "A Chat widget allows up to 50 Sites.")); }
        next.insert("projectIds".into(), json!(ids));
    }
    if let Some(pre) = input.get("preChat").and_then(Value::as_array) {
        next.insert("preChat".into(), json!(unique_strings(pre)));
    }
    if let Some(greeting) = input.get("greeting") {
        next.insert("greeting".into(), trimmed_or_null(Some(greeting)));
    }
    if let Some(hours) = input.get("officeHours") {
        next.insert("officeHours".into(), hours.clone());
    }
    if let Some(away) = input.get("awayMessage") {
        next.insert("awayMessage".into(), trimmed_or_null(Some(away)));
    }
    if let Some(color) = input.get("color") {
        next.insert("color".into(), lower_or_null(Some(color)));
    }
    if input.get("color").is_none()
        && let Some(palette) = input.get("design").and_then(|d| d.get("palette")).and_then(Value::as_str)
        && palette != "custom"
    {
        next.insert("color".into(), palette_color(palette));
    }
    next.insert("design".into(), Value::Object(design));
    next.insert("channels".into(), Value::Object(channels));
    next.insert("links".into(), Value::Object(links));
    if let Some(spam) = input.get("spam") {
        next.insert("spam".into(), spam.clone());
    }
    if let Some(action) = input.get("spamAction") {
        next.insert("spamAction".into(), action.clone());
    }
    next.insert("agentId".into(), if answering { json!(agent_id) } else { Value::Null });
    next.insert("agentMode".into(), json!(if answering { agent_mode.as_str() } else { "off" }));
    next.insert("aiNotice".into(), ai_notice);
    let next = Value::Object(next);
    if same_value(&next, &was) {
        return Ok(kept(&ctx, Value::Object(out(&all, &placed(&row), &was))));
    }
    if next["agentId"] != was["agentId"] {
        place_agent(&ctx, &row.channel_account_id, &on, next["agentId"].as_str()).await?;
    }
    configure(&ctx, &row.channel_account_id, &next).await?;
    let version = write_widget(db, &place, &row.id, &next).await?;
    changed(&ctx, WIDGET_KIND, &row.id, Some((&was, row.version)), (&next, version));
    Ok(Value::Object(out(&all, &placed(&row), &next)))
}

async fn list(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let query = input.get("query").and_then(Value::as_str).map(js::trim).unwrap_or("").to_owned();
    let trash = input.get("trash").and_then(Value::as_bool).unwrap_or(false);
    let key = list_key(&json!({ "list": "sites.chat-widgets.list", "query": query, "trash": trash }));
    let offset = match input.get("cursor").and_then(Value::as_str) {
        None => 0,
        Some(cursor) => read_cursor(cursor, &key)?,
    };
    let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(50);
    let found = rows(
        db_of(&ctx)?,
        &format!(
            "{SELECT} WHERE sub_account_id = $1 AND account_id = $2 AND (state->>'deletedAt' IS NOT NULL) = $3
           AND ($4 = '' OR strpos(lower(state->>'name'), lower($4)) > 0)
         ORDER BY updated_at DESC, id DESC LIMIT $5 OFFSET $6"
        ),
        &[Param::from(place.sub_account_id.as_str()), Param::from(place.account_id.as_str()), Param::from(trash), Param::from(query.as_str()), Param::from(limit + 1), Param::from(offset)],
    )
    .await?;
    let agents = if found.is_empty() { Vec::new() } else { agents_here(&ctx).await? };
    let mut widgets: Vec<Value> = Vec::new();
    for mut row in found.iter().take(limit as usize).map(widget_row) {
        show_agent(&mut row, &agents);
        widgets.push(Value::Object(listed(&all, &row)));
    }
    Ok(json!({ "widgets": widgets, "cursor": if found.len() as i64 > limit { Some(write_cursor(offset + limit, &key)) } else { None } }))
}

fn palettes() -> Value {
    let mut out = Map::new();
    for (name, colour) in PALETTES {
        out.insert(name.into(), json!(colour));
    }
    Value::Object(out)
}

async fn get(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let Some((row, _)) = load_shown(&ctx, db_of(&ctx)?, &place_of(&ctx.tenant)?, input["id"].as_str().unwrap_or(""), false).await? else { return Err(not_found().into()) };
    let mut o = listed(&all, &row);
    o.insert("palettes".into(), palettes());
    Ok(Value::Object(o))
}

async fn set_deleted(ctx: &Ctx, input: &Value, gone: bool) -> Result<Value, Error> {
    let all = deps(ctx)?;
    let db = db_of(ctx)?;
    let place = place_of(&ctx.tenant)?;
    let Some((row, _)) = load_shown(ctx, db, &place, input["id"].as_str().unwrap_or(""), true).await? else { return Err(not_found().into()) };
    if deleted(&row.state) == gone {
        return Ok(kept(ctx, Value::Object(listed(&all, &row))));
    }
    let mut next = row.state.as_object().cloned().unwrap_or_default();
    next.insert("deletedAt".into(), if gone { json!(now_iso(ctx)) } else { Value::Null });
    let next = Value::Object(next);
    configure(ctx, &row.channel_account_id, &next).await?;
    let version = write_widget(db, &place, &row.id, &next).await?;
    changed(ctx, WIDGET_KIND, &row.id, Some((&row.state, row.version)), (&next, version));
    let Some(saved) = load_widget(db, &place, &row.id, false).await? else { return Err(not_found().into()) };
    Ok(Value::Object(listed(&all, &saved)))
}

async fn remove(input: Value, ctx: Ctx) -> Result<Value, Error> {
    set_deleted(&ctx, &input, true).await
}

async fn restore(input: Value, ctx: Ctx) -> Result<Value, Error> {
    set_deleted(&ctx, &input, false).await
}

async fn export(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let Some(row) = load_widget(db_of(&ctx)?, &place_of(&ctx.tenant)?, input["id"].as_str().unwrap_or(""), false).await?.filter(|r| !deleted(&r.state)) else {
        return Err(not_found().into());
    };
    Ok(json!({ "id": row.id, "name": row.state.get("name").cloned().unwrap_or(Value::Null), "definition": definition_of(&row.state) }))
}

async fn copy(input: Value, ctx: Ctx) -> Result<Value, Error> {
    let all = deps(&ctx)?;
    let db = db_of(&ctx)?;
    let place = place_of(&ctx.tenant)?;
    let def = input["definition"].clone();
    let design = design_with(&DEFAULT_DESIGN, def.get("design"));
    check_links(&design)?;
    let type_ = text_of(&def, "type").to_owned();
    let defined = [
        ("preChat", json!(unique_strings(def.get("preChat").and_then(Value::as_array).map_or(&[][..], Vec::as_slice)))),
        ("greeting", trimmed_or_null(def.get("greeting"))),
        ("officeHours", def.get("officeHours").cloned().unwrap_or(Value::Null)),
        ("awayMessage", trimmed_or_null(def.get("awayMessage"))),
        ("aiNotice", trimmed_or_null(def.get("aiNotice"))),
        ("color", lower_or_null(def.get("color"))),
        ("design", Value::Object(design.clone())),
        ("type", json!(type_)),
        ("spam", def.get("spam").cloned().unwrap_or(Value::Null)),
        ("spamAction", def.get("spamAction").cloned().unwrap_or(Value::Null)),
    ];
    let given_name = input.get("name").and_then(Value::as_str);
    let Some(into) = input.get("into").and_then(Value::as_str) else {
        let (channels, links, warnings) = bind_handoffs(&ctx, &type_, &design, &no_channels(), input.get("channels")).await?;
        let mut state = Map::new();
        for (k, v) in &defined {
            state.insert((*k).into(), v.clone());
        }
        let name = match given_name {
            Some(name) => name.to_owned(),
            None => next_name(db, &place).await?,
        };
        state.insert("name".into(), json!(name));
        state.insert("allowedHosts".into(), json!([]));
        state.insert("projectIds".into(), json!([]));
        state.insert("agentId".into(), Value::Null);
        state.insert("agentMode".into(), json!("off"));
        state.insert("channels".into(), Value::Object(channels));
        state.insert("links".into(), Value::Object(links));
        state.insert("deletedAt".into(), Value::Null);
        let state = Value::Object(state);
        let made = insert_widget(&ctx, db, &place, &state).await?;
        return Ok(with_warnings(out(&all, &made, &state), &warnings));
    };
    let Some((row, _)) = load_shown(&ctx, db, &place, into, true).await?.filter(|(r, _)| !deleted(&r.state)) else { return Err(not_found().into()) };
    let was = row.state.clone();
    let (channels, links, warnings) = bind_handoffs(&ctx, &type_, &design, &channels_of(&was), input.get("channels")).await?;
    let mut next = was.as_object().cloned().unwrap_or_default();
    for (k, v) in &defined {
        next.insert((*k).into(), v.clone());
    }
    next.insert("name".into(), given_name.map_or_else(|| was.get("name").cloned().unwrap_or(Value::Null), |n| json!(n)));
    next.insert("channels".into(), Value::Object(channels));
    next.insert("links".into(), Value::Object(links));
    let next = Value::Object(next);
    if same_value(&next, &was) {
        return Ok(kept(&ctx, with_warnings(out(&all, &placed(&row), &was), &warnings)));
    }
    configure(&ctx, &row.channel_account_id, &next).await?;
    let version = write_widget(db, &place, &row.id, &next).await?;
    changed(&ctx, WIDGET_KIND, &row.id, Some((&was, row.version)), (&next, version));
    Ok(with_warnings(out(&all, &placed(&row), &next), &warnings))
}

fn widget_fields() -> Vec<(&'static str, Schema)> {
    vec![
        ("allowedHosts", z::array(z::string().max(300.0)).max(50).optional()),
        ("projectIds", z::array(ID.clone()).max(50).optional()),
        ("preChat", pre_chat().optional()),
        ("greeting", z::string().max(500.0).optional()),
        ("officeHours", office_hours(time_zone()).nullable().optional()),
        ("awayMessage", z::string().max(1_000.0).nullable().optional()),
    ]
}

pub fn tools() -> Vec<Tool> {
    let mut create_input = vec![("name", z::string().trim().min(1).max(120.0).optional()), ("type", chat_type().optional())];
    create_input.extend(widget_fields());
    create_input.extend([("color", color().nullable().optional()), ("channels", handoff_accounts().optional()), ("spam", z::boolean().optional()), ("spamAction", spam_action().optional()), ("design", design_change().optional())]);
    let mut update_input = vec![("id", ID.clone()), ("name", z::string().trim().min(1).max(120.0).optional())];
    update_input.extend(widget_fields());
    update_input.extend([("addHost", z::string().max(253).optional()), ("addProjectId", ID.clone().optional())]);
    update_input.extend([
        ("agentId", ID.clone().nullable().optional()),
        ("agentMode", agent_mode().optional()),
        ("aiNotice", z::string().max(500.0).nullable().optional()),
        ("color", color().nullable().optional()),
        ("channels", handoff_accounts().optional()),
        ("spam", z::boolean().optional()),
        ("spamAction", spam_action().optional()),
        ("design", design_change().optional()),
    ]);
    vec![
        record_tool(Tool {
            name: "sites.chat-widgets.create",
            title: "Create a chat widget",
            description: "Makes a chat widget: a live-chat Channel account with its name (left out: \"Website chat\", or \"Website chat 2\" and on once that is taken), its type (type: live, sms-email, whatsapp, facebook, instagram or all-in-one; a hand-off type needs a connected account of that Channel, picked in channels or the first connected; with a type it starts from that type's design), greeting, pre-chat form (name, email, phone), colour on a page (color, #rrggbb), office hours (outside them it takes a message, marked as after hours, and tells the visitor once that the team is away, in awayMessage or the default wording) and the websites it may load on (allowedHosts; empty or left out allows any; a page on any other website is refused), spam protection (spam, spamAction), and its design (design: its look, words, prompt, quick replies and the rules for the pages, devices and moment it shows on; each field left out takes its default). It answers its install code for any website; the projects named (projectIds) carry it on every page from their next publish. Each conversation records which widget it came from.",
            input: z::object(create_input),
            output: widget_schema(),
            tables: vec!["sites_chat_widgets"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Create },
            includes: vec![CONNECT, CONFIGURE, ACCOUNTS, ACCOUNT_GET],
            examples: vec![json!({ "name": "Support", "allowedHosts": [] }), json!({ "type": "live" })],
            handler: handler(create),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.chat-widgets.update",
            title: "Change a chat widget",
            description: "Changes a chat widget's name, greeting, colour, pre-chat form, office hours, away message, allowed websites or projects, its hand-off accounts (channels), spam protection (spam, spamAction), its design (design: only the fields named change, such as { position: 'left', prompt: 'Questions? Ask us.' }: its look, words, prompt, quick replies, and the pages, devices and moment it shows on), and the AI agent that answers it (agentId, agentMode always or outside-hours; off or a null agent takes it off). A WhatsApp, Facebook or Instagram widget that is off because its own hand-off was left unset (a copy made where none was connected) turns on once one is chosen in channels, or, with channels left out, once its Channel has a connected account; a hand-off type with none is refused only when channels are named. While an agent answers, a line saying an AI is answering (aiNotice) shows first in each chat when one is written: off by default, and null or empty turns it off (the agent can say so itself through its instructions).",
            input: z::object(update_input),
            output: widget_schema(),
            tables: vec!["sites_chat_widgets"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Edit },
            includes: vec![AGENTS, AGENT_GET, AGENT_CHANNELS, CONFIGURE, ACCOUNTS, ACCOUNT_GET],
            examples: vec![
                json!({ "id": EXAMPLE_ID, "greeting": "Hi! How can we help?" }),
                json!({ "id": EXAMPLE_ID, "design": { "position": "left", "prompt": "Questions? Ask us here.", "pagesHidden": ["/checkout/*"], "trigger": "delay", "triggerSeconds": 10 } }),
            ],
            handler: handler(update),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.chat-widgets.list",
            title: "List chat widgets",
            description: "The Sub-account's chat widgets, newest change first: each with its install code and key, the websites it opens on, the projects that carry it, its office hours and the AI agent that answers it (agentId, the one with this chat among its Channel accounts; it answers once published); by words of its name, or the trash (deleted widgets, closed to visitors until restored).",
            input: z::object([("query", z::string().max(200.0).optional()), ("trash", z::query_boolean().optional()), ("cursor", z::string().optional()), ("limit", z::coerce_number().int().min(1.0).max(200.0).optional())]),
            output: z::object([("widgets", z::array(listed_widget())), ("cursor", z::string().nullable())]),
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            includes: vec![AGENTS],
            examples: vec![json!({}), json!({ "trash": true })],
            handler: handler(list),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.chat-widgets.get",
            title: "Read a chat widget",
            description: "One chat widget with its install code (for any website) and key, its type, settings, hand-offs and spam protection, the projects that carry it, the AI agent that answers it (agentId, the one with this chat among its Channel accounts; it answers once published), whether it answers visitors (status off: in the trash, or a hand-off type whose own account is unset), and the preset colour themes (palettes) a design may pick.",
            input: z::object([("id", ID.clone())]),
            output: listed_widget().extend([("palettes", z::record(z::string(), z::string()).describe("each preset colour theme (design.palette) and the colour it puts on the widget"))]),
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            includes: vec![AGENTS],
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(get),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.chat-widgets.delete",
            title: "Delete a chat widget",
            description: "Moves a chat widget to the trash: it is closed at once, so on every website and page that carries it visitors are told the chat is not available, and its projects stop carrying it from their next publish. Its conversations stay in the inbox. Restore it with sites.chat-widgets.restore, or undo.",
            input: z::object([("id", ID.clone())]),
            output: listed_widget(),
            tables: vec!["sites_chat_widgets"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Delete },
            includes: vec![AGENTS, CONFIGURE],
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(remove),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.chat-widgets.restore",
            title: "Restore a chat widget from the trash",
            description: "Brings a chat widget back from the trash with its settings, key and install code: it answers visitors again at once (a hand-off type whose own account is unset stays off until one is chosen), and the projects it names carry it again from their next publish.",
            input: z::object([("id", ID.clone())]),
            output: listed_widget(),
            tables: vec!["sites_chat_widgets"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Delete },
            includes: vec![AGENTS, CONFIGURE],
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(restore),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.chat-widgets.export",
            title: "Export a chat widget",
            description: "A chat widget as a copy takes it: its definition is exactly what sites.chat-widgets.copy takes (a Snapshot carries it), its type, words, contact form, office hours, away message, AI notice, colour, spam protection and whole design. Never its live-chat Channel account, key or install code, its hand-off accounts or Facebook Page, the websites it may load on, the projects that carry it or the AI agent that answers it: each Sub-account has its own. One in the trash is not found.",
            input: z::object([("id", ID.clone())]),
            output: z::object([("id", ID.clone()), ("name", z::string()), ("definition", chat_definition())]),
            action_class: ActionClass::Read,
            permission: Permission { module: MODULE, action: RoleAction::View },
            copy: copied_rule(),
            examples: vec![json!({ "id": EXAMPLE_ID })],
            handler: handler(export),
            ..Tool::default()
        }),
        record_tool(Tool {
            name: "sites.chat-widgets.copy",
            title: "Make a chat widget from a definition",
            description: "Makes a chat widget from a definition as sites.chat-widgets.export answers one (its type, words, contact form, office hours, away message, AI notice, colour, spam protection and design), as a Snapshot places one in a Sub-account: a new live-chat Channel account with its own key and install code, loading on any website and carried by no project until those are set here, with no AI agent. Its hand-offs go to this Sub-account's own Channel accounts: those named in channels, else the first connected account of each Channel it hands visitors to; one with none connected is left unset and named in warnings, never refused, and a WhatsApp, Facebook or Instagram widget whose own hand-off is left so is off (its key tells visitors the chat is not available, its status off) until one is chosen with sites.chat-widgets.update. With into, changes that widget to match the definition instead, keeping its id, Channel account, key, websites, projects, agent and the hand-off accounts it still has connected; that needs edit in Sites, as sites.chat-widgets.update does.",
            input: z::object([
                ("name", z::string().trim().min(1).max(120.0).optional().describe("left out: \"Website chat\" (numbered once taken), or with into the widget's own name")),
                ("definition", chat_definition()),
                ("channels", handoff_accounts().optional().describe("this Sub-account's Channel accounts its hand-offs send visitors to, and the Facebook Page's username")),
                ("into", ID.clone().optional().describe("A chat widget of this Sub-account to change to match the definition, instead of making one.")),
            ]),
            output: widget_schema().extend([("warnings", z::array(z::string()).describe("what was left unset here, and where to set it"))]),
            tables: vec!["sites_chat_widgets"],
            action_class: ActionClass::Reversible,
            permission: Permission { module: MODULE, action: RoleAction::Create },
            needs: vec![ToolNeed { action: RoleAction::Edit, module: None, for_: "changing a chat widget (into)", when: Some(Arc::new(|input: &Value| input.get("into").is_some())) }],
            includes: vec![AGENTS, CONNECT, CONFIGURE, ACCOUNTS, ACCOUNT_GET],
            copy: copied_rule(),
            examples: vec![json!({
                "name": "Website chat",
                "definition": { "type": "live", "preChat": ["name", "email"], "greeting": "Hi! How can we help?", "officeHours": null, "awayMessage": null, "aiNotice": null, "color": "#155eef", "spam": true, "spamAction": "tag", "design": { "position": "right", "title": "Have a question?" } },
            })],
            handler: handler(copy),
            ..Tool::default()
        }),
    ]
}

pub fn wire(module: Module) -> Module {
    module.tools(tools())
}
