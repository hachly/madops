// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub const PLACE_KINDS: [&str; 24] = [
    "email-body",
    "email-subject",
    "email-preview-text",
    "email-text-block",
    "email-heading",
    "email-button",
    "sms",
    "chat",
    "comment-reply",
    "review-reply",
    "note",
    "campaign-notes",
    "snippet",
    "social-post",
    "ad-primary-text",
    "ad-headline",
    "ad-description",
    "blog-post",
    "help-article",
    "page-section",
    "document",
    "lesson-text",
    "lesson-notes",
    "community-post",
];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DraftPlace {
    pub kind: String,
    pub max_characters: Option<i64>,
    pub network: Option<String>,
}

pub const PLACE_MOST_CHARACTERS: i64 = 100_000;
pub const NETWORK_NAME_LENGTH: usize = 60;
pub const NETWORK_KINDS: [&str; 1] = ["social-post"];

pub fn not_in_a_network(text: &str) -> bool {
    text.chars().any(|c| c.is_control() || c == '\u{2028}' || c == '\u{2029}' || matches!(c, '<' | '>' | '{' | '}'))
}

const MERGE_SUCH_AS: &str = " Keep merge fields such as {{contact.first_name}} as they are.";
const MERGE: &str = " Keep merge fields as they are.";

fn of(max: Option<i64>) -> String {
    max.map_or(String::new(), |m| format!(" of at most {m} characters"))
}

fn comma_of(max: Option<i64>) -> String {
    max.map_or(String::new(), |m| format!(", of at most {m} characters"))
}

fn said(kind: &str, max: Option<i64>, network: Option<&str>) -> (String, bool) {
    let plain = |w: String| (w, false);
    let limited = |w: String| (w, true);
    match kind {
        "email-body" => plain(format!("It is the body of an email, with no subject line.{MERGE_SUCH_AS}")),
        "email-subject" => plain(format!("It is an email's subject line: one short line, with no quotation marks.{MERGE}")),
        "email-preview-text" => plain("It is an email's preview text, the one short line an inbox shows after the subject.".into()),
        "email-text-block" => plain(format!("It is a block of words in an email's body, as plain text with no subject line.{MERGE}")),
        "email-heading" => plain("It is a heading in an email: one short line.".into()),
        "email-button" => plain("It is the words on a button in an email: a few words.".into()),
        "sms" => limited(format!("It is a text message (SMS){}.{MERGE_SUCH_AS}", of(max))),
        "chat" => plain("It is a short chat message, with no subject line.".into()),
        "comment-reply" => plain("It is a short public reply to a comment on a social media post.".into()),
        "review-reply" => plain("It is the business's short public reply to a customer's review.".into()),
        "note" => plain("It is an internal note for the team, never sent to the contact.".into()),
        "campaign-notes" => plain("It is the team's internal notes about an email campaign.".into()),
        "snippet" => plain(format!("It is a saved reply the team reuses in conversations.{MERGE_SUCH_AS}")),
        "social-post" => limited(match network {
            None => format!("It is a social media post{}.", of(max)),
            Some(network) => format!("It is the {network} version of a social media post{}.", comma_of(max)),
        }),
        "ad-primary-text" => limited(format!("It is an ad's primary text{}.", comma_of(max))),
        "ad-headline" => limited(format!("It is an ad's headline{}.", comma_of(max))),
        "ad-description" => limited(format!("It is an ad's description{}.", comma_of(max))),
        "blog-post" => plain("It is the body of a blog post, as plain text with no title.".into()),
        "help-article" => plain("It is a help centre article for customers, as plain text with no title.".into()),
        "page-section" => plain("It is the words of a section of a web page, as plain text.".into()),
        "document" => plain("It is the words of a business document such as a proposal, estimate or contract, as plain text.".into()),
        "lesson-text" => plain("It is the text of a lesson in an online course, as plain text.".into()),
        "lesson-notes" => plain("It is the notes shown with a lesson in an online course, as plain text.".into()),
        _ => plain("It is a post to the members of a community group.".into()),
    }
}

pub fn place_limit(place: &DraftPlace) -> Option<i64> {
    place.max_characters.or(if place.kind == "sms" { Some(160) } else { None })
}

pub fn place_words(place: &DraftPlace) -> String {
    let max = place_limit(place);
    let network = place.network.as_deref().map(madops_base::shared::js::trim);
    let (words, says_limit) = said(&place.kind, max, network);
    match max {
        Some(max) if !says_limit => format!("{words} Keep it to at most {max} characters."),
        _ => words,
    }
}
