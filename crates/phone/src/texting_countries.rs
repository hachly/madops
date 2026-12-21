// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use serde_json::{Map, Value, json};

#[derive(Clone, Copy, Debug)]
pub struct TextingCountry {
    pub two_way: bool,
    pub own_numbers: bool,
    pub from_abroad: &'static str,
    pub sender_name: &'static str,
    pub registration_weeks: Option<Option<i64>>,
    pub marketing_hours: Option<&'static str>,
    pub rules: &'static [&'static str],
}

impl TextingCountry {
    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        out.insert("twoWay".into(), json!(self.two_way));
        out.insert("ownNumbers".into(), json!(self.own_numbers));
        out.insert("fromAbroad".into(), json!(self.from_abroad));
        out.insert("senderName".into(), json!(self.sender_name));
        if let Some(weeks) = self.registration_weeks {
            out.insert("registrationWeeks".into(), json!(weeks));
        }
        if let Some(hours) = self.marketing_hours {
            out.insert("marketingHours".into(), json!(hours));
        }
        out.insert("rules".into(), json!(self.rules));
        Value::Object(out)
    }
}

pub const TEXTING_COUNTRIES: &[(&str, TextingCountry)] = &[
    ("AT", TextingCountry { two_way: true, own_numbers: true, from_abroad: "none", sender_name: "registered", registration_weeks: Some(Some(4)), marketing_hours: None, rules: &["Sender names must be registered with the regulator RTR; unregistered ones are blocked since 1 October 2026."] }),
    ("BE", TextingCountry { two_way: true, own_numbers: true, from_abroad: "replaced", sender_name: "none", registration_weeks: None, marketing_hours: None, rules: &["Gambling and betting only for licensed companies."] }),
    ("BG", TextingCountry { two_way: false, own_numbers: false, from_abroad: "replaced", sender_name: "free", registration_weeks: None, marketing_hours: None, rules: &["Marketing texts must say how to opt out by text: a number or an unsubscribe link."] }),
    ("CY", TextingCountry { two_way: false, own_numbers: false, from_abroad: "replaced", sender_name: "free", registration_weeks: None, marketing_hours: None, rules: &["Texts do not reach Northern Cyprus."] }),
    ("CZ", TextingCountry { two_way: true, own_numbers: false, from_abroad: "none", sender_name: "registered", registration_weeks: Some(Some(3)), marketing_hours: None, rules: &["T-Mobile and O2 block every unregistered sender since 14 July 2025: text with a registered sender name."] }),
    ("DE", TextingCountry { two_way: true, own_numbers: true, from_abroad: "kept", sender_name: "free", registration_weeks: None, marketing_hours: None, rules: &["German mobile numbers are sold to businesses only."] }),
    ("DK", TextingCountry { two_way: true, own_numbers: true, from_abroad: "kept", sender_name: "free", registration_weeks: None, marketing_hours: None, rules: &["Gambling and betting only for licensed companies."] }),
    ("EE", TextingCountry { two_way: true, own_numbers: true, from_abroad: "kept", sender_name: "free", registration_weeks: None, marketing_hours: None, rules: &[] }),
    ("ES", TextingCountry { two_way: true, own_numbers: false, from_abroad: "kept", sender_name: "registered", registration_weeks: Some(Some(4)), marketing_hours: None, rules: &["Sender names must be in the CNMC alias registry; unregistered ones are blocked since 15 September 2026."] }),
    ("FI", TextingCountry { two_way: true, own_numbers: false, from_abroad: "replaced", sender_name: "registered", registration_weeks: Some(Some(3)), marketing_hours: None, rules: &["Every sender must be registered: since 2 November 2026 unregistered sender names are blocked or shown as spam, and unregistered Finnish numbers are blocked.", "No gambling or lottery texts."] }),
    ("FR", TextingCountry { two_way: true, own_numbers: false, from_abroad: "replaced", sender_name: "registered", registration_weeks: Some(None), marketing_hours: Some("08:00 to 21:30, Monday to Saturday; never on Sundays or public holidays"), rules: &["Business texts must come from a sender name, with a letter of authorisation (AF2M).", "The way to opt out may be a web link, never a mobile number.", "No texts offering energy-saving or housing adaptation work."] }),
    ("GB", TextingCountry { two_way: true, own_numbers: true, from_abroad: "none", sender_name: "free", registration_weeks: None, marketing_hours: None, rules: &["Marketing texts need the person’s prior consent and a simple, free way to opt out in every text (PECR).", "Generic sender names such as INFO or SMS are blocked."] }),
    ("GE", TextingCountry { two_way: false, own_numbers: false, from_abroad: "none", sender_name: "free", registration_weeks: None, marketing_hours: None, rules: &["Only a sender name reaches Georgian phones: no number, ours or another country’s, texts there, and nobody can reply."] }),
    ("GR", TextingCountry { two_way: false, own_numbers: false, from_abroad: "none", sender_name: "free", registration_weeks: None, marketing_hours: None, rules: &["Generic sender names are blocked."] }),
    ("HR", TextingCountry { two_way: false, own_numbers: false, from_abroad: "kept", sender_name: "free", registration_weeks: None, marketing_hours: None, rules: &["A1 may show a generic sender name in place of yours."] }),
    ("HU", TextingCountry { two_way: true, own_numbers: true, from_abroad: "replaced", sender_name: "replaced", registration_weeks: None, marketing_hours: None, rules: &[] }),
    ("IE", TextingCountry { two_way: true, own_numbers: false, from_abroad: "replaced", sender_name: "registered", registration_weeks: Some(Some(2)), marketing_hours: None, rules: &["Sender names must be registered with ComReg; unregistered ones are shown as “Likely Scam”."] }),
    ("IT", TextingCountry { two_way: true, own_numbers: true, from_abroad: "none", sender_name: "free", registration_weeks: None, marketing_hours: Some("08:00 to 22:00, Monday to Saturday; never on Sundays"), rules: &[] }),
    ("LT", TextingCountry { two_way: true, own_numbers: true, from_abroad: "kept", sender_name: "free", registration_weeks: None, marketing_hours: None, rules: &[] }),
    ("LU", TextingCountry { two_way: false, own_numbers: false, from_abroad: "kept", sender_name: "free", registration_weeks: None, marketing_hours: None, rules: &[] }),
    ("LV", TextingCountry { two_way: false, own_numbers: false, from_abroad: "kept", sender_name: "free", registration_weeks: None, marketing_hours: None, rules: &[] }),
    ("MT", TextingCountry { two_way: false, own_numbers: false, from_abroad: "kept", sender_name: "free", registration_weeks: None, marketing_hours: None, rules: &[] }),
    ("NL", TextingCountry { two_way: true, own_numbers: true, from_abroad: "kept", sender_name: "free", registration_weeks: None, marketing_hours: None, rules: &[] }),
    ("PL", TextingCountry { two_way: true, own_numbers: false, from_abroad: "replaced", sender_name: "free", registration_weeks: None, marketing_hours: None, rules: &["Link shorteners such as bit.ly are not allowed.", "Generic sender names are filtered."] }),
    ("PT", TextingCountry { two_way: true, own_numbers: true, from_abroad: "kept", sender_name: "free", registration_weeks: None, marketing_hours: None, rules: &[] }),
    ("RO", TextingCountry { two_way: false, own_numbers: false, from_abroad: "replaced", sender_name: "registered", registration_weeks: Some(Some(4)), marketing_hours: None, rules: &["Telekom Romania takes only registered sender names; the carrier may charge a registration fee.", "Texts with links are filtered unless the link is registered with the sender name."] }),
    ("SE", TextingCountry { two_way: true, own_numbers: true, from_abroad: "kept", sender_name: "free", registration_weeks: None, marketing_hours: None, rules: &["No gambling, lottery or adult texts."] }),
    ("SI", TextingCountry { two_way: false, own_numbers: false, from_abroad: "kept", sender_name: "free", registration_weeks: None, marketing_hours: None, rules: &[] }),
    ("SK", TextingCountry { two_way: false, own_numbers: false, from_abroad: "replaced", sender_name: "free", registration_weeks: None, marketing_hours: None, rules: &[] }),
];

pub const TEXTING_RULE: &str = "Text only people who agreed to hear from the business, during their daytime unless it is urgent, and offer a way to stop in their language.";

pub fn texting_country(country: Option<&str>) -> Option<&'static TextingCountry> {
    let country = country?;
    TEXTING_COUNTRIES.iter().find(|(c, _)| *c == country).map(|(_, rules)| rules)
}
