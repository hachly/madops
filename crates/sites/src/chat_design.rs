// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use serde_json::{Map, Value, json};

pub const CHAT_TYPES: [&str; 6] = ["all-in-one", "sms-email", "live", "facebook", "instagram", "whatsapp"];
pub const OFFERED_CHANNELS: [&str; 5] = ["live", "sms-email", "whatsapp", "facebook", "instagram"];
pub const PALETTES: [(&str, &str); 5] = [("blue", "#155eef"), ("teal", "#0e9384"), ("tan", "#b54708"), ("golden", "#ca8504"), ("lavender", "#6938ef")];

const DEFAULT_TEXT: &str = r##"{"theme": "light", "position": "right", "vertical": "bottom", "placement": "sticky", "offsetX": 20, "offsetY": 20, "launcherIcon": "chat", "iconUrl": null, "palette": "custom", "launcherShape": "circle", "launcherSize": "medium", "launcherText": null, "panelSize": "standard", "dimension": "auto", "width": 340, "height": 625, "font": "system", "corners": "round", "headerColor": null, "replyColor": null, "logoUrl": null, "avatarUrl": null, "avatarOn": true, "avatarAlt": "Team photo", "title": "Chat with us", "subtitle": null, "teamName": "Team", "aiName": "AI assistant", "customCss": null, "prompt": null, "promptOn": true, "promptStyle": "avatar", "returningPrompt": null, "promptDelaySeconds": 5, "quickReplies": [], "formIntro": "Write your question, then tell us how to reach you.", "optionalFields": [], "nameLabel": "Name", "emailLabel": "Email", "phoneLabel": "Phone", "startLabel": "Start chat", "successMessage": null, "placeholder": "Write a message…", "sendLabel": "Send", "typingText": "Typing…", "awayStatus": "We're away now. Leave a message and we'll reply soon.", "legalText": null, "consent": null, "consentNeeded": "Tick the box to start the chat.", "attachments": true, "voiceNotes": false, "attachLabel": "Attach a picture or PDF", "rating": true, "rateText": "How was this chat?", "ratedText": "Thanks for letting us know.", "devices": ["desktop", "mobile"], "pagesShown": [], "pagesHidden": [], "trigger": "load", "triggerSeconds": 5, "triggerPercent": 50, "autoOpenSeconds": null, "oncePerVisitor": true, "hideWhenAway": false, "sound": true, "contactForm": true, "messageLabel": "Message", "liveMessage": null, "liveWelcome": null, "idleMinutes": null, "idleMessage": "Are you still there? Write back to keep this chat open.", "closeMinutes": null, "closedMessage": "This chat closed after a quiet spell.", "redirectOn": false, "redirectText": "Have a look while you wait.", "redirectLabel": "Visit our website", "redirectUrl": null, "loadOnInteraction": false, "poweredBy": true, "brandingOn": false, "brandingTitle": "Powered by", "brandingName": null, "brandingUrl": null, "endedText": "This chat has ended.", "feedbackTitle": "Feedback", "restartText": "To start a new chat,", "restartLabel": "click here", "ackIcon": "chat", "ackColor": "#12b76a", "language": "en-US", "channelsOffered": ["live", "sms-email"]}"##;

pub static DEFAULT_DESIGN: LazyLock<Map<String, Value>> = LazyLock::new(|| {
    let value: Value = serde_json::from_str(DEFAULT_TEXT).unwrap_or(Value::Null);
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
});

pub fn starter_design(type_: &str) -> Map<String, Value> {
    let live = type_ == "live" || type_ == "all-in-one";
    let mut shared = json!({
        "palette": "blue",
        "offsetY": 24,
        "title": "Have a question?",
        "prompt": "Hi! Have a question? Chat with us here.",
        "returningPrompt": null,
        "liveMessage": if live { json!("Thanks! Someone from our team will be with you shortly.") } else { Value::Null },
        "formIntro": "Write your question and leave your details so we can reach you.",
        "startLabel": "Send",
    });
    if type_ == "sms-email" {
        shared["optionalFields"] = json!(["email"]);
    }
    match shared {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

pub fn design_of(saved: &Value) -> Map<String, Value> {
    let mut design = DEFAULT_DESIGN.clone();
    if let Value::Object(saved) = saved {
        for (name, value) in saved {
            if let Some(slot) = design.get_mut(name) {
                *slot = value.clone();
            }
        }
    }
    design
}
