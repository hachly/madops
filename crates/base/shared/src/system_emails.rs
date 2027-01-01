// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::email_layout::{EmailBlock, EmailBrand, EmailFooter, LaidOutEmail, LayoutEmail, layout_email};
use crate::html::escape_html;
use crate::js;
use crate::merge_fields::braced_in;
use crate::own::own_in;
use crate::words::{language_of, words};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SystemEmailKind {
    Invitation,
    PasswordReset,
    SignInPaused,
}

pub const SYSTEM_EMAIL_KINDS: [SystemEmailKind; 3] = [SystemEmailKind::Invitation, SystemEmailKind::PasswordReset, SystemEmailKind::SignInPaused];

impl SystemEmailKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Invitation => "invitation",
            Self::PasswordReset => "password-reset",
            Self::SignInPaused => "sign-in-paused",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        SYSTEM_EMAIL_KINDS.into_iter().find(|k| k.as_str() == text)
    }

    pub fn fields(self) -> &'static [&'static str] {
        match self {
            Self::Invitation => &["brand.name", "inviter.name", "sub_account.name", "place.name", "role.name", "user.email", "accept.within", SYSTEM_EMAIL_LINK],
            Self::PasswordReset => &["brand.name", "user.name", "user.email", SYSTEM_EMAIL_LINK],
            Self::SignInPaused => &["brand.name", "user.name", "user.email", "minutes", SYSTEM_EMAIL_LINK],
        }
    }

    pub fn purpose(self) -> &'static str {
        match self {
            Self::Invitation => "Sent when someone is invited to your team or a Sub-account",
            Self::PasswordReset => "Sent when someone asks to reset their password",
            Self::SignInPaused => "Sent when sign-in is paused after many wrong passwords",
        }
    }

    pub fn action(self, language: &str) -> String {
        let key = match self {
            Self::Invitation => "server.account.acceptAction",
            Self::PasswordReset | Self::SignInPaused => "server.account.newPasswordAction",
        };
        words(language, key, &[])
    }

    pub fn default_text(self) -> SystemEmailText {
        let (subject, body) = match self {
            Self::Invitation => (
                "{{inviter.name}} invited you to {{sub_account.name}}",
                "{{inviter.name}} invited you to {{place.name}}. Accept within {{accept.within}}.\n{{link}}",
            ),
            Self::PasswordReset => (
                "Reset your {{brand.name}} password",
                "Choose a new password within an hour.\n{{link}}\nIf you did not ask for this, ignore this email.",
            ),
            Self::SignInPaused => (
                "Sign-in to {{brand.name}} is paused",
                "After many wrong passwords, sign-in is paused for {{minutes}} minutes. If it was not you, choose a new password within an hour.\n{{link}}",
            ),
        };
        SystemEmailText { subject: subject.to_owned(), body: body.to_owned() }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemEmailText {
    pub subject: String,
    pub body: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemEmailOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemEmailOverrides {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invitation: Option<SystemEmailOverride>,
    #[serde(default, rename = "password-reset", skip_serializing_if = "Option::is_none")]
    pub password_reset: Option<SystemEmailOverride>,
    #[serde(default, rename = "sign-in-paused", skip_serializing_if = "Option::is_none")]
    pub sign_in_paused: Option<SystemEmailOverride>,
}

impl SystemEmailOverrides {
    pub fn get(&self, kind: SystemEmailKind) -> Option<&SystemEmailOverride> {
        match kind {
            SystemEmailKind::Invitation => self.invitation.as_ref(),
            SystemEmailKind::PasswordReset => self.password_reset.as_ref(),
            SystemEmailKind::SignInPaused => self.sign_in_paused.as_ref(),
        }
    }

    fn slot(&mut self, kind: SystemEmailKind) -> &mut Option<SystemEmailOverride> {
        match kind {
            SystemEmailKind::Invitation => &mut self.invitation,
            SystemEmailKind::PasswordReset => &mut self.password_reset,
            SystemEmailKind::SignInPaused => &mut self.sign_in_paused,
        }
    }
}

pub const SYSTEM_EMAIL_LINK: &str = "link";

pub const SYSTEM_EMAIL_FIELD_MEANINGS: [(&str, &str); 10] = [
    ("brand.name", "The Brand's name."),
    ("inviter.name", "Who invited them, or the Brand's name when no person did."),
    ("sub_account.name", "The Sub-account they are invited to, or the Brand's name for your own team."),
    ("place.name", "Where they will work: \"Sub-account on Brand\", or the Brand's name for your own team."),
    ("role.name", "The Role they are given."),
    ("user.name", "The User's name."),
    ("user.email", "The email it is sent to."),
    ("accept.within", "How long the invitation's link works for, such as \"7 days\"."),
    ("minutes", "How many minutes sign-in is paused for."),
    (SYSTEM_EMAIL_LINK, "The link that does what the email is for. It must be in the body."),
];

pub const SYSTEM_EMAIL_SUBJECT_MAX: usize = 200;
pub const SYSTEM_EMAIL_BODY_MAX: usize = 5_000;

enum Piece {
    Text(String),
    Field(String),
}

fn pieces_of(template: &str) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let mut at = 0;
    for b in braced_in(template) {
        if b.index > at {
            pieces.push(Piece::Text(template[at..b.index].to_owned()));
        }
        pieces.push(Piece::Field(js::trim(&b.inner).to_owned()));
        at = b.index + b.whole.len();
    }
    if at < template.len() {
        pieces.push(Piece::Text(template[at..].to_owned()));
    }
    pieces
}

pub fn system_email_fields_in(template: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for piece in pieces_of(template) {
        if let Piece::Field(f) = piece
            && !out.contains(&f)
        {
            out.push(f);
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemEmailProblem {
    pub path: &'static str,
    pub message: String,
}

pub fn system_email_problem(kind: SystemEmailKind, text: &SystemEmailOverride) -> Option<SystemEmailProblem> {
    let fields = kind.fields();
    let named = fields.iter().map(|f| format!("{{{{{f}}}}}")).collect::<Vec<_>>().join(", ");
    for (path, value) in [("subject", &text.subject), ("body", &text.body)] {
        let Some(value) = value else { continue };
        let problem = |message: String| Some(SystemEmailProblem { path, message });
        if js::trim(value).is_empty() {
            return problem(format!("The {path} is empty; leave it out to keep the default."));
        }
        if path == "subject" && value.contains(['\r', '\n']) {
            return problem("The subject is one line: take out its line breaks.".to_owned());
        }
        let max = if path == "subject" { SYSTEM_EMAIL_SUBJECT_MAX } else { SYSTEM_EMAIL_BODY_MAX };
        if js::len16(value) > max {
            return problem(format!("The {path} is at most {max} characters."));
        }
        let used = system_email_fields_in(value);
        if let Some(unknown) = used.iter().find(|f| !fields.contains(&f.as_str())) {
            return problem(format!("{{{{{unknown}}}}} is not a merge field of this email. Use one of {named}."));
        }
        if path == "subject" && used.iter().any(|f| f == SYSTEM_EMAIL_LINK) {
            return problem("The link goes in the body, not the subject: take {{link}} out of the subject.".to_owned());
        }
    }
    if let Some(body) = &text.body
        && !system_email_fields_in(body).iter().any(|f| f == SYSTEM_EMAIL_LINK)
    {
        return Some(SystemEmailProblem { path: "body", message: "The body must keep {{link}}: without it the person cannot do what the email is for.".to_owned() });
    }
    None
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemEmailOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<SystemEmailKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brand: Option<EmailBrand>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
}

static LINE_END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[ \t]*(\r?\n|$)").expect("line end pattern"));
static EDGE_BREAKS: LazyLock<Regex> = LazyLock::new(|| Regex::new("^(<br>\n)+|(<br>\n)+$").expect("edge breaks pattern"));
static NEWLINES: LazyLock<Regex> = LazyLock::new(|| Regex::new("\r?\n").expect("newline pattern"));

fn ends_line(pieces: &[Piece], i: usize) -> bool {
    match pieces.get(i + 1) {
        None => true,
        Some(Piece::Text(t)) => LINE_END.is_match(t),
        Some(Piece::Field(_)) => false,
    }
}

pub type RenderedSystemEmail = LaidOutEmail;

pub fn render_system_email(text: &SystemEmailText, values: &HashMap<String, String>, options: &SystemEmailOptions) -> RenderedSystemEmail {
    let value_of = |field: &str| values.get(field).cloned().unwrap_or_default();
    let plain_of = |pieces: &[Piece]| pieces.iter().map(|p| match p { Piece::Text(t) => t.clone(), Piece::Field(f) => value_of(f) }).collect::<String>();
    let lines = |s: &str| NEWLINES.replace_all(&escape_html(s), "<br>\n").into_owned();
    let link = value_of(SYSTEM_EMAIL_LINK);
    let pieces = pieces_of(&text.body);
    let at = if link.is_empty() { None } else { pieces.iter().enumerate().position(|(i, p)| matches!(p, Piece::Field(f) if f == SYSTEM_EMAIL_LINK) && ends_line(&pieces, i)) };
    let mut blocks: Vec<EmailBlock> = Vec::new();
    let add = |blocks: &mut Vec<EmailBlock>, part: &[Piece]| {
        let joined: String = part
            .iter()
            .map(|p| match p {
                Piece::Text(t) => lines(t),
                Piece::Field(f) => {
                    let value = value_of(f);
                    if f == SYSTEM_EMAIL_LINK && !value.is_empty() { format!(r#"<a href="{0}">{0}</a>"#, escape_html(&value)) } else { lines(&value) }
                }
            })
            .collect();
        let html = EDGE_BREAKS.replace_all(js::trim(&joined), "").into_owned();
        if !html.is_empty() {
            blocks.push(EmailBlock::Html { html, text: plain_of(part) });
        }
    };
    match at {
        None => add(&mut blocks, &pieces),
        Some(at) => {
            add(&mut blocks, &pieces[..at]);
            blocks.push(EmailBlock::Button { label: options.kind.map_or_else(|| "Open the link".to_owned(), |kind| kind.action(language_of(options.lang.as_deref()))), url: link.clone() });
            add(&mut blocks, &pieces[at + 1..]);
        }
    }
    let brand = options.brand.clone().unwrap_or_else(|| EmailBrand { name: value_of("brand.name"), ..EmailBrand::default() });
    let subject = options.subject.clone().unwrap_or_else(|| plain_of(&pieces_of(&text.subject)));
    if !js::trim(&subject).is_empty() {
        blocks.insert(0, EmailBlock::Heading { text: subject.clone() });
    }
    layout_email(&LayoutEmail {
        subject,
        lang: options.lang.clone(),
        preheader: None,
        body: blocks,
        text: Some(plain_of(&pieces)),
        footer: EmailFooter::default(),
        brand,
    })
}

pub fn canonical_system_emails(given: &Value) -> SystemEmailOverrides {
    let mut out = SystemEmailOverrides::default();
    if !given.is_object() {
        return out;
    }
    for kind in SYSTEM_EMAIL_KINDS {
        let Some(one) = own_in(given, kind.as_str()).filter(|o| o.is_object()) else { continue };
        let defaults = kind.default_text();
        let pick = |key: &str, default: &str| one.get(key).and_then(Value::as_str).filter(|v| *v != default).map(str::to_owned);
        let next = SystemEmailOverride { subject: pick("subject", &defaults.subject), body: pick("body", &defaults.body) };
        if next.subject.is_some() || next.body.is_some() {
            *out.slot(kind) = Some(next);
        }
    }
    out
}
