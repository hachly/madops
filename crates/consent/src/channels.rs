// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::z;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    Phone,
    Email,
    Handle,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelInfo {
    pub reach: Reach,
    pub dnd: &'static str,
    pub same: String,
}

impl ChannelInfo {
    pub fn dnd_words(&self) -> &'static str {
        match self.dnd {
            "sms" => "text messages",
            "whatsapp" => "WhatsApp",
            "social" => "social messages",
            other => other,
        }
    }
}

const MESSAGE: (Reach, &str, Option<&str>) = (Reach::Handle, "social", None);

const TABLE: [(&str, (Reach, &str, Option<&str>)); 11] = [
    ("sms", (Reach::Phone, "sms", None)),
    ("mms", (Reach::Phone, "sms", Some("sms"))),
    ("whatsapp", (Reach::Phone, "whatsapp", None)),
    ("call", (Reach::Phone, "calls", None)),
    ("email", (Reach::Email, "email", None)),
    ("facebook", MESSAGE),
    ("instagram", MESSAGE),
    ("telegram", MESSAGE),
    ("tiktok", MESSAGE),
    ("live-chat", MESSAGE),
    ("social-comment", MESSAGE),
];

pub const BUILT_IN_CHANNELS: [&str; 11] = ["sms", "mms", "whatsapp", "call", "email", "facebook", "instagram", "telegram", "tiktok", "live-chat", "social-comment"];

pub fn channel_kind() -> z::Schema {
    z::union(vec![z::enumeration(&BUILT_IN_CHANNELS), z::string().regex("^provider:[0-9a-f-]+$", None).max(45)])
}

pub fn channel_of(channel: &str) -> ChannelInfo {
    let (reach, dnd, same) = TABLE.iter().find(|(name, _)| *name == channel).map_or(MESSAGE, |(_, entry)| *entry);
    ChannelInfo { reach, dnd, same: same.unwrap_or(channel).to_owned() }
}

pub fn same_channel(a: &str, b: &str) -> bool {
    channel_of(a).same == channel_of(b).same
}

pub fn channels_reaching(reach: Reach) -> Vec<String> {
    BUILT_IN_CHANNELS.iter().filter(|c| channel_of(c).reach == reach && channel_of(c).same == **c).map(|c| (*c).to_owned()).collect()
}
