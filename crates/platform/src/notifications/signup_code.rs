// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::shared::email_layout::{EmailBlock, EmailBrand, EmailFooter, LaidOutEmail, LayoutEmail, layout_email};

pub fn signup_code_email(look: &EmailBrand, code: &str) -> LaidOutEmail {
    let split = code.len().min(3);
    let spaced = format!("{} {}", &code[..split], &code[split..]);
    let body = vec![
        EmailBlock::Heading { text: "Your sign-up code".into() },
        EmailBlock::Card { place: None, blocks: vec![EmailBlock::Code { code: spaced }] },
        EmailBlock::Note { text: "Didn't ask for it? Ignore this email.".into() },
    ];
    layout_email(&LayoutEmail {
        brand: look.clone(),
        subject: format!("{code} is your {} sign-up code", look.name),
        preheader: None,
        lang: None,
        body,
        text: None,
        footer: EmailFooter::default(),
    })
}
