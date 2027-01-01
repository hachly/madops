// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::context::Ctx;
use madops_base::shared::email_layout::{
    EMAIL_ACTION_END, EMAIL_ACTION_MARK, EmailBlock, EmailBrand, EmailFooter, EmailLink, LaidOutEmail, LayoutEmail, SystemEmailInput, layout_email, system_email_allowed, system_email_input,
};
use madops_base::shared::js;
use madops_base::shared::words::{labelled, language_of};
use madops_base::z;
use regex::Regex;

pub fn system_email() -> z::Schema {
    z::platform_field(system_email_input())
}

pub fn system_allowed(ctx: &Ctx) -> bool {
    system_email_allowed(ctx.tenant.principal.kind.as_str(), &ctx.via, ctx.chosen)
}

pub struct SystemFrame {
    pub business: String,
    pub logo: Option<String>,
    pub colour: Option<String>,
    pub from: Vec<String>,
    pub links: Vec<(String, String)>,
}

pub struct FramedEmail<'a> {
    pub subject: &'a str,
    pub html: Option<&'a str>,
    pub text: &'a str,
}

static TRAILING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?mR)[ \t]+$").expect("a fixed pattern"));

pub fn frame_system_email(system: &SystemEmailInput, email: FramedEmail<'_>, frame: SystemFrame) -> LaidOutEmail {
    let action = system.action.as_ref().filter(|a| email.text.contains(&a.url) || email.html.unwrap_or("").contains(&a.url));
    let button: Vec<EmailBlock> = action.map(|a| EmailBlock::Button { label: a.label.clone(), url: a.url.clone() }).into_iter().collect();
    let body: Vec<EmailBlock> = if let Some(html) = email.html {
        let at = html.find(EMAIL_ACTION_MARK);
        let end = at.and_then(|at| html[at..].find(EMAIL_ACTION_END).map(|e| at + e));
        let marked = at.is_some() && action.is_some();
        let before = if marked { &html[..at.unwrap_or(0)] } else { html };
        let after = if marked {
            match end {
                None => &html[at.unwrap_or(0) + EMAIL_ACTION_MARK.len()..],
                Some(end) => &html[end + EMAIL_ACTION_END.len()..],
            }
        } else {
            ""
        };
        let mut body = vec![EmailBlock::Html { html: before.to_owned(), text: email.text.to_owned() }];
        body.extend(button);
        if !js::trim(after).is_empty() {
            body.push(EmailBlock::Html { html: after.to_owned(), text: String::new() });
        }
        body
    } else if action.is_none_or(|a| !email.text.contains(&a.url)) {
        let mut body = vec![EmailBlock::Text { text: email.text.to_owned() }];
        body.extend(button);
        body
    } else {
        let url = action.map(|a| a.url.as_str()).unwrap_or_default();
        let label = action.map(|a| labelled(language_of(system.lang.as_deref()), js::trim(&a.label), "")).unwrap_or_default();
        let at = email.text.find(url).unwrap_or(0);
        let tidy = |words: &str| TRAILING.replace_all(&words.split(url).collect::<Vec<_>>().join(""), "").into_owned();
        let before = tidy(&email.text[..at]);
        let before = match js::trim_end(&before).strip_suffix(js::trim_end(&label)) {
            Some(lead) if !label.is_empty() => lead.to_owned(),
            _ => before,
        };
        let mut body = vec![EmailBlock::Text { text: before }];
        body.extend(button);
        body.push(EmailBlock::Text { text: tidy(&email.text[at + url.len()..]) });
        body
    };
    let mut body: Vec<EmailBlock> = system.heading.iter().map(|text| EmailBlock::Heading { text: text.clone() }).chain(body).collect();
    let card: Vec<EmailBlock> = system.card.iter().flatten().filter(|b| b.is_card_detail()).cloned().collect();
    if !card.is_empty() {
        let at = body.iter().position(|b| matches!(b, EmailBlock::Button { .. })).unwrap_or(body.len());
        body.insert(at, EmailBlock::Card { place: None, blocks: card });
    }
    if action.is_some_and(|a| a.quiet) {
        body = body.into_iter().map(|b| if let EmailBlock::Button { label, url } = b { EmailBlock::Link { label, url } } else { b }).collect();
    }
    layout_email(&LayoutEmail {
        brand: EmailBrand { name: frame.business.clone(), logo_url: frame.logo, colour: frame.colour },
        subject: email.subject.to_owned(),
        preheader: None,
        lang: system.lang.clone(),
        body,
        text: Some(email.text.to_owned()),
        footer: EmailFooter {
            from: Some(frame.from),
            links: Some(frame.links.into_iter().map(|(label, url)| EmailLink { label, url }).collect()),
            ..EmailFooter::default()
        },
    })
}
