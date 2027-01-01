// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::shared::js;
pub use madops_base::shared::opt_out::{ReplyMeaning, reply_meaning};
use madops_base::shared::opt_out::{POLITE, STOPS, reply_key};
pub use madops_base::shared::quoted_mail::own_words;

pub fn says_yes(reply: &str) -> bool {
    reply_key(reply).split(' ').next() == Some("yes")
}

pub fn plain_meaning(said: &str) -> ReplyMeaning {
    if reply_key(said).split(' ').any(|w| ["all", "messages", "texts", "stopall"].contains(&w)) { ReplyMeaning::None } else { reply_meaning(said, false) }
}

pub fn email_meaning(own: &str) -> ReplyMeaning {
    let first = own.split('\n').find(|line| !js::trim(line).is_empty()).unwrap_or("");
    let top = plain_meaning(first);
    if matches!(top, ReplyMeaning::OptOut { .. }) { top } else { plain_meaning(own) }
}

pub fn starts_with_opt_out(reply: &str) -> bool {
    reply_key(reply).split(' ').find(|w| !POLITE.contains(w)).is_some_and(|w| STOPS.contains(&w))
}
