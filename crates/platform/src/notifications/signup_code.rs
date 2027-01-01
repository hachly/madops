// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::shared::email_layout::{EmailBlock, EmailBrand, EmailFooter, LaidOutEmail, LayoutEmail, layout_email};
use madops_base::shared::words::words;

pub fn signup_code_email(look: &EmailBrand, language: &str, code: &str) -> LaidOutEmail {
    let say = |key: &str| words(language, key, &[("code", code), ("brand", &look.name)]);
    let split = code.len().min(3);
    let spaced = format!("{} {}", &code[..split], &code[split..]);
    let body = vec![
        EmailBlock::Heading { text: say("server.account.code") },
        EmailBlock::Card { place: None, blocks: vec![EmailBlock::Code { code: spaced }] },
        EmailBlock::Note { text: say("server.account.codeNote") },
    ];
    layout_email(&LayoutEmail {
        brand: look.clone(),
        subject: say("server.account.codeSubject"),
        preheader: None,
        lang: Some(language.to_owned()),
        body,
        text: None,
        footer: EmailFooter::default(),
    })
}
