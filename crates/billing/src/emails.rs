// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::shared::js::trim;
use madops_base::shared::{
    EmailBlock, EmailBrand, EmailFooter, LaidOutEmail, LayoutEmail, layout_email,
};
use regex::Regex;

static ROW: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^ {2}(\S.*): (\S.*)$").expect("row pattern"));
static BREAKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\r\n?").expect("break pattern"));
static PARAGRAPHS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\n[ \t]*\n").expect("paragraph pattern"));

pub fn billing_email(look: EmailBrand, subject: &str, heading: Option<&str>, body: &str, action: Option<(&str, &str)>) -> LaidOutEmail {
    let mut blocks = Vec::new();
    if let Some(text) = heading {
        blocks.push(EmailBlock::Heading { text: text.to_owned() });
    }
    let normal = BREAKS.replace_all(body, "\n");
    for paragraph in PARAGRAPHS.split(&normal) {
        let lines: Vec<&str> = paragraph
            .split('\n')
            .filter(|l| !trim(l).is_empty())
            .collect();
        if lines.is_empty() {
            continue;
        }
        let rows: Vec<Option<(String, String)>> = lines
            .iter()
            .map(|l| ROW.captures(l).map(|c| (c[1].to_owned(), c[2].to_owned())))
            .collect();
        if rows.iter().all(Option::is_some) {
            blocks.push(EmailBlock::Rows {
                rows: rows.into_iter().flatten().collect(),
            });
        } else {
            blocks.push(EmailBlock::Text {
                text: lines.join("\n"),
            });
        }
    }
    if let Some((label, url)) = action {
        blocks.push(EmailBlock::Button {
            label: label.to_owned(),
            url: url.to_owned(),
        });
    }
    layout_email(&LayoutEmail {
        brand: look,
        subject: subject.to_owned(),
        preheader: None,
        lang: None,
        body: blocks,
        text: Some(match action {
            Some((label, url)) => format!("{}\n\n{label}: {url}", trim(body)),
            None => body.to_owned(),
        }),
        footer: EmailFooter::default(),
    })
}
