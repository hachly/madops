// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

macro_rules! languages {
    ($file:literal, $($language:literal),+) => { [$(($language, include_str!(concat!("../../web/src/locales/", $language, "/", $file)))),+] };
}

const FILES: [(&str, &str); 10] = languages!["server.json", "en", "es", "it", "pt", "de", "fr", "nl", "uk", "ru", "ar"];
const READY_FILES: [(&str, &str); 10] = languages!["ready.json", "en", "es", "it", "pt", "de", "fr", "nl", "uk", "ru", "ar"];

pub fn give() {
    madops_base::shared::words::give_texts(&FILES, &READY_FILES);
}
