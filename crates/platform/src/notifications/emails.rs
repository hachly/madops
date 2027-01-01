// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;

use madops_base::shared::email_layout::{EmailBlock, EmailBrand, EmailFooter, EmailLink, LaidOutEmail, LayoutEmail, layout_email};
use madops_base::shared::system_emails::{SystemEmailKind, SystemEmailOptions, SystemEmailText, render_system_email};
use madops_base::shared::words::{counted, words};

use crate::util::js_trim;

fn text(text: impl Into<String>) -> EmailBlock {
    EmailBlock::Text { text: text.into() }
}

fn button(label: impl Into<String>, url: impl Into<String>) -> EmailBlock {
    EmailBlock::Button { label: label.into(), url: url.into() }
}

fn note(text: impl Into<String>) -> EmailBlock {
    EmailBlock::Note { text: text.into() }
}

fn said(language: &str, key: &str, look: &EmailBrand) -> String {
    words(language, &format!("server.account.{key}"), &[("brand", &look.name)])
}

pub fn email_confirm_email(look: &EmailBrand, language: &str, link: &str, sign_in: &str) -> LaidOutEmail {
    let subject = said(language, "confirmSubject", look);
    layout_email(&LayoutEmail {
        brand: look.clone(),
        preheader: Some(String::new()),
        lang: Some(language.to_owned()),
        body: vec![
            EmailBlock::Heading { text: subject.clone() },
            EmailBlock::Card { place: None, blocks: vec![EmailBlock::Field { label: said(language, "signInAddress", look), value: shown_host(sign_in), url: Some(sign_in.to_owned()) }] },
            button(said(language, "confirmAction", look), link),
            note(said(language, "confirmNote", look)),
        ],
        subject,
        text: None,
        footer: EmailFooter::default(),
    })
}

pub fn confirm_by_password_email(look: &EmailBrand, language: &str, link: &str) -> LaidOutEmail {
    plain(
        look,
        language,
        said(language, "confirmSubject", look),
        vec![text(said(language, "confirmByPassword", look)), button(SystemEmailKind::PasswordReset.action(language), link), note(said(language, "confirmNote", look))],
    )
}

pub fn signup_taken_email(look: &EmailBrand, language: &str, sign_in: Option<&str>) -> LaidOutEmail {
    let mut body = vec![text(said(language, "taken", look))];
    match sign_in {
        None => body.push(text(said(language, "takenNoLink", look))),
        Some(link) => body.push(button(said(language, "takenAction", look), link)),
    }
    body.push(note(said(language, "takenNote", look)));
    plain(look, language, said(language, "takenSubject", look), body)
}

pub fn shown_host(link: &str) -> String {
    let rest = link.split_once("://").map_or(link, |(_, rest)| rest);
    rest.split(['/', '?', '#']).next().unwrap_or(rest).to_owned()
}

pub fn signup_notify_email(look: &EmailBrand, business: &str, owner: (&str, &str), rows: Vec<(String, String)>, operator: Option<&str>) -> LaidOutEmail {
    let (name, email) = owner;
    let mut body = vec![EmailBlock::Card {
        place: None,
        blocks: vec![EmailBlock::Person { name: name.to_owned(), detail: Some(email.to_owned()).filter(|e| !e.is_empty()) }, EmailBlock::Rows { rows }],
    }];
    if let Some(link) = operator {
        body.push(button("Open Operator", link));
    }
    plain(look, "en", format!("New sign-up: {business}"), body)
}

fn plain(look: &EmailBrand, language: &str, subject: String, body: Vec<EmailBlock>) -> LaidOutEmail {
    let body = std::iter::once(EmailBlock::Heading { text: subject.clone() }).chain(body).collect();
    layout_email(&LayoutEmail { brand: look.clone(), subject, preheader: None, lang: Some(language.to_owned()), body, text: None, footer: EmailFooter::default() })
}

pub fn invitation_email(look: &EmailBrand, language: &str, place: Option<&str>, role: Option<&str>, inviter: Option<&str>, within: &str, link: &str) -> LaidOutEmail {
    let subject = words(
        language,
        if inviter.is_some() { "server.account.invitedBy" } else { "server.account.invited" },
        &[("inviter", inviter.unwrap_or_default()), ("place", place.unwrap_or(&look.name))],
    );
    let within = (said(language, "acceptWithin", look), within.to_owned());
    let rows = role.map(|role| (said(language, "role", look), role.to_owned())).into_iter().chain(std::iter::once(within)).collect();
    plain(look, language, subject, vec![EmailBlock::Rows { rows }, button(SystemEmailKind::Invitation.action(language), link)])
}

pub fn handover_email(look: &EmailBrand, language: &str, business: &str, from: &str, asked: bool, link: &str) -> LaidOutEmail {
    let subject = words(language, if asked { "server.account.handoverAsked" } else { "server.account.handover" }, &[("business", business), ("from", from)]);
    let rows = vec![(said(language, "handoverGet", look), said(language, "handoverAll", look)), (said(language, "acceptWithin", look), said(language, "handoverDays", look))];
    plain(look, language, subject, vec![EmailBlock::Rows { rows }, button(said(language, "handoverAction", look), link)])
}

pub fn handover_ended_email(look: &EmailBrand, language: &str, business: &str, from: &str) -> LaidOutEmail {
    plain(look, language, words(language, "server.account.handoverEnded", &[("business", business), ("from", from)]), vec![text(said(language, "handoverEndedNote", look))])
}

pub fn password_reset_email(look: &EmailBrand, language: &str, link: &str) -> LaidOutEmail {
    plain(
        look,
        language,
        said(language, "resetSubject", look),
        vec![text(said(language, "reset", look)), button(SystemEmailKind::PasswordReset.action(language), link), note(said(language, "resetNote", look))],
    )
}

pub fn sign_in_paused_email(look: &EmailBrand, language: &str, minutes: u64, link: &str) -> LaidOutEmail {
    plain(
        look,
        language,
        said(language, "pausedSubject", look),
        vec![text(counted(language, "server.account.paused", minutes, &[])), button(SystemEmailKind::SignInPaused.action(language), link)],
    )
}

pub fn worded_sign_in_email(look: &EmailBrand, language: &str, kind: SystemEmailKind, subject: &str, body: &str, values: &HashMap<String, String>) -> LaidOutEmail {
    render_system_email(
        &SystemEmailText { subject: String::new(), body: body.to_owned() },
        values,
        &SystemEmailOptions { kind: Some(kind), brand: Some(look.clone()), lang: Some(language.to_owned()), subject: Some(subject.to_owned()) },
    )
}

pub struct Row {
    pub label: String,
    pub value: String,
}

static INSTANT: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"\b\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(:\d{2}(\.\d{1,9})?)?(Z|[+-]\d{2}:\d{2})").expect("instant pattern"));

pub fn spoken_instant(at: i64, time_zone: &str, clock: &str) -> String {
    const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    let locale = if clock == "24h" { "en-GB" } else { "en-US" };
    let (zone, name) = match madops_base::shared::wall_clock::short_zone_name(at, time_zone, locale) {
        Some(name) => (time_zone, name),
        None => ("UTC", "UTC".to_owned()),
    };
    let p = madops_base::shared::js::parts(at + madops_base::shared::wall_clock::offset_at(at, zone));
    let weekday = DAYS[p.weekday as usize];
    let month = MONTHS[p.month as usize - 1];
    if clock == "24h" {
        format!("{weekday} {} {month} {} at {:02}:{:02} {name}", p.day, p.year, p.hour, p.minute)
    } else {
        let hour = (p.hour + 11) % 12 + 1;
        let period = if p.hour < 12 { "AM" } else { "PM" };
        format!("{weekday}, {month} {}, {} at {hour}:{:02} {period} {name}", p.day, p.year, p.minute)
    }
}

pub fn local_times(text: &str, time_zone: &str, clock: &str) -> String {
    INSTANT
        .replace_all(text, |found: &regex::Captures<'_>| match madops_base::js::date_parse(&found[0]) {
            Some(at) => spoken_instant(at, time_zone, clock),
            None => found[0].to_owned(),
        })
        .into_owned()
}

pub struct NoticeMail<'a> {
    pub title: &'a str,
    pub body: &'a str,
    pub lang: &'a str,
    pub rows: &'a [Row],
    pub card: &'a [EmailBlock],
    pub blocks: &'a [EmailBlock],
    pub place: Option<&'a str>,
    pub action: Option<(&'a str, &'a str)>,
    pub settings: Option<&'a str>,
    pub chosen: bool,
}

pub fn notification_email(look: &EmailBrand, notice: &NoticeMail<'_>) -> LaidOutEmail {
    let described = !notice.blocks.is_empty();
    let mut body = if described { notice.blocks.to_vec() } else { vec![EmailBlock::Heading { text: notice.title.to_owned() }] };
    if !described && !js_trim(notice.body).is_empty() {
        body.push(text(notice.body));
    }
    let mut details: Vec<EmailBlock> = notice.card.iter().filter(|b| b.is_card_detail()).cloned().collect();
    if !notice.rows.is_empty() {
        details.push(EmailBlock::Rows { rows: notice.rows.iter().map(|r| (r.label.clone(), r.value.clone())).collect() });
    }
    let carded = !details.is_empty();
    if carded {
        body.push(EmailBlock::Card { place: notice.place.map(str::to_owned), blocks: details });
    }
    if let Some((label, url)) = notice.action {
        for block in &mut body {
            if let EmailBlock::File { url: opens, .. } = block {
                *opens = Some(url.to_owned());
            }
        }
        body.push(button(label, url));
    }
    let lead = js_trim(notice.body).split('\n').map(js_trim).find(|l| !l.is_empty()).unwrap_or("");
    let preheader = match (notice.place, lead.is_empty()) {
        _ if described => lead.to_owned(),
        (Some(place), true) => format!("In {place}"),
        (Some(place), false) => format!("In {place}: {lead}"),
        (None, _) => lead.to_owned(),
    };
    layout_email(&LayoutEmail {
        brand: look.clone(),
        subject: notice.title.to_owned(),
        preheader: (!preheader.is_empty()).then_some(preheader),
        lang: Some(notice.lang.to_owned()),
        body,
        text: None,
        footer: EmailFooter {
            from: notice.place.filter(|_| !carded).map(|place| vec![place.to_owned()]),
            links: notice.settings.filter(|_| notice.chosen).map(|url| vec![EmailLink { label: words(notice.lang, "server.email.notificationSettings", &[]), url: url.to_owned() }]),
            ..EmailFooter::default()
        },
    })
}

pub fn account_email(look: &EmailBrand, language: &str, subject: &str, body_text: &str, unsubscribe: Option<&str>, action: Option<(&str, &str)>) -> LaidOutEmail {
    layout_email(&LayoutEmail {
        brand: look.clone(),
        subject: subject.to_owned(),
        preheader: None,
        lang: Some(language.to_owned()),
        body: std::iter::once(text(body_text)).chain(action.map(|(label, url)| button(label, url))).collect(),
        text: Some(match action {
            Some((label, url)) => format!("{}\n\n{label}: {url}", js_trim(body_text)),
            None => body_text.to_owned(),
        }),
        footer: EmailFooter { links: unsubscribe.map(|url| vec![EmailLink { label: words(language, "server.email.unsubscribe", &[]), url: url.to_owned() }]), ..EmailFooter::default() },
    })
}
