// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use serde_json::Value;

use crate::js;

pub const WHATSAPP_TEMPLATE_LANGUAGES: [&str; 111] = [
    "af", "sq", "ar", "ar_EG", "ar_AE", "ar_LB", "ar_MA", "ar_QA", "az", "be_BY", "bn", "bn_IN", "bg", "ca", "zh_CN", "zh_HK", "zh_TW", "hr", "cs", "da", "prs_AF", "nl", "nl_BE", "en", "en_GB",
    "en_US", "en_AE", "en_AU", "en_CA", "en_GH", "en_IE", "en_IN", "en_JM", "en_MY", "en_NZ", "en_QA", "en_SG", "en_UG", "en_ZA", "et", "fil", "fi", "fr", "fr_BE", "fr_CA", "fr_CH", "fr_CI",
    "fr_MA", "ka", "de", "de_AT", "de_CH", "el", "gu", "ha", "he", "hi", "hu", "id", "ga", "it", "ja", "kn", "kk", "rw_RW", "ko", "ky_KG", "lo", "lv", "lt", "mk", "ms", "ml", "mr", "nb", "ps_AF",
    "fa", "pl", "pt_BR", "pt_PT", "pa", "ro", "ru", "sr", "si_LK", "sk", "sl", "es", "es_AR", "es_CL", "es_CO", "es_CR", "es_DO", "es_EC", "es_HN", "es_MX", "es_PA", "es_PE", "es_ES", "es_UY",
    "sw", "sv", "ta", "te", "th", "tr", "uk", "ur", "uz", "vi", "zu",
];

pub fn is_whatsapp_language(code: &str) -> bool {
    WHATSAPP_TEMPLATE_LANGUAGES.contains(&code)
}

pub fn whatsapp_language_tag(code: &str) -> String {
    code.replace('_', "-")
}

pub const WHATSAPP_ERRORS: [(i64, &str); 24] = [
    (131026, "This number can't get WhatsApp messages: it has no WhatsApp account, an old app, or hasn't accepted WhatsApp's terms."),
    (131047, "The 24-hour window is closed: send an approved template."),
    (131049, "WhatsApp held this marketing message back. Try again later."),
    (131050, "The person turned off marketing messages from this business on WhatsApp."),
    (131051, "WhatsApp does not take this kind of message."),
    (131052, "WhatsApp could not fetch the file the person sent."),
    (131053, "WhatsApp could not take the file: check its type and size."),
    (131021, "The message would go to the number it is sent from."),
    (131030, "The number is not on this WhatsApp account's list of test recipients."),
    (131031, "WhatsApp locked this business account; see WhatsApp Manager."),
    (131042, "WhatsApp refused the message over the business account's payment method: add or fix it in WhatsApp Manager, under Payment settings."),
    (131045, "The number is not registered with WhatsApp correctly; reconnect it."),
    (131048, "WhatsApp is limiting this number for now because people marked its messages as spam; send less, and only what people asked for."),
    (131057, "The business account is in maintenance at WhatsApp for now."),
    (130472, "WhatsApp held this marketing message back for this person."),
    (132000, "The template's variables do not match the template: send the number of values it takes."),
    (132001, "WhatsApp has no such approved template in this language."),
    (132005, "The template with its values is longer than WhatsApp allows."),
    (132007, "The template's values break WhatsApp's formatting rules."),
    (132012, "The template's values are not in the form the template takes."),
    (132015, "WhatsApp paused this template for its low quality; edit it or use another."),
    (132016, "WhatsApp disabled this template; use another."),
    (133010, "The number is not registered with the WhatsApp Cloud API; reconnect it."),
    (368, "WhatsApp blocked this business account from sending for now for its policies."),
];

pub fn whatsapp_error(code: Option<&Value>, said: Option<&str>) -> Option<String> {
    let (number, shown) = match code? {
        Value::Null => return None,
        Value::String(s) => (js::number(s), s.clone()),
        Value::Number(n) => {
            let f = n.as_f64().unwrap_or(f64::NAN);
            (f, js::number_string(f))
        }
        other => (f64::NAN, other.to_string()),
    };
    let key = js::number_string(number);
    let known = WHATSAPP_ERRORS.iter().find(|(c, _)| c.to_string() == key).map(|(_, m)| *m)?;
    let said = said.filter(|s| !s.is_empty()).map_or_else(String::new, |s| format!(" ({s})"));
    Some(format!("{known}{said} (error {shown})"))
}

const REJECTED: [(&str, &str); 7] = [
    ("ABUSIVE_CONTENT", "WhatsApp found content against its policies. Rewrite it within WhatsApp's commerce and business policies, then send it for review again."),
    ("PROMOTIONAL", "WhatsApp found promotional content in a template not marked as marketing. Choose the marketing category, or take the promotion out, then send it for review again."),
    ("SCAM", "WhatsApp judged the content misleading. Say plainly who is writing and why, with no unclear links, then send it for review again."),
    ("INCORRECT_CATEGORY", "The content does not fit the category chosen. Pick the category that fits (an offer or promotion is marketing; an update on something the person asked for is utility), then send it for review again."),
    ("TAG_CONTENT_MISMATCH", "The content does not fit the category chosen. Pick the category that fits (an offer or promotion is marketing; an update on something the person asked for is utility), then send it for review again."),
    ("INVALID_FORMAT", "The template is not in a form WhatsApp takes: check its variables have text around them, are numbered in order, and are not at the very start or end, then send it for review again."),
    ("CATEGORY_NOT_AVAILABLE", "WhatsApp does not offer this category for the country of this business; choose another category."),
];

pub fn template_rejection(reason: Option<&str>, detail_reason: Option<&str>, recommendation: Option<&str>) -> Option<String> {
    let code = js::trim(reason.unwrap_or(""));
    let upper = code.to_uppercase();
    let words = REJECTED.iter().find(|(k, _)| *k == upper).map(|(_, w)| (*w).to_owned()).or_else(|| (!(code.is_empty() || upper == "NONE")).then(|| code.to_owned()));
    let extra = [detail_reason, recommendation].into_iter().flatten().filter(|p| !js::trim(p).is_empty()).collect::<Vec<_>>().join(" ");
    match words {
        None => (!extra.is_empty()).then_some(extra),
        Some(w) if extra.is_empty() => Some(w),
        Some(w) => Some(format!("{w} WhatsApp says: {extra}")),
    }
}
