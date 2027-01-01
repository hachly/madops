// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::ops::Deref;

use madops_base::Platform;
use madops_base::error::Error;
use madops_base::outside::provider_address;
use madops_base::shared::{is_email_shaped, js::trim};

pub struct Parent {
    pub account_sid: String,
    pub username: String,
    pub password: String,
    pub isv_profile: Option<String>,
}

pub struct Settings {
    pub api: String,
    pub main: Parent,
    pub light: Option<Parent>,
    pub notices_email: Option<String>,
    pub porting_enabled: bool,
    pub mock_brands: bool,
    pub campaign_updates: bool,
    pub hold_music: Option<String>,
}

impl Deref for Settings {
    type Target = Parent;
    fn deref(&self) -> &Parent {
        &self.main
    }
}

pub fn sid(text: &str, prefix: &str) -> bool {
    text.strip_prefix(prefix)
        .is_some_and(|rest| rest.len() == 32 && rest.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
}

fn parent(platform: &Platform, prefix: &str) -> Result<Option<Parent>, Error> {
    let read = |name: &str| trim(platform.env(&format!("{prefix}{name}")).unwrap_or_default());
    let account = read("ACCOUNT_SID");
    if account.is_empty() {
        return Ok(None);
    }
    let isv = read("ISV_PROFILE_SID");
    if !isv.is_empty() && !sid(isv, "BU") {
        return Err(Error::other(format!(
            "{prefix}ISV_PROFILE_SID is not a customer profile SID (BU followed by 32 hex digits)"
        )));
    }
    if !sid(account, "AC") {
        return Err(Error::other(format!(
            "{prefix}ACCOUNT_SID is not an account SID (AC followed by 32 hex digits)"
        )));
    }
    let key = read("API_KEY_SID");
    let secret = read("API_KEY_SECRET");
    let token = read("AUTH_TOKEN");
    let (username, password) = if !key.is_empty() || !secret.is_empty() {
        if !sid(key, "SK") || secret.is_empty() {
            return Err(Error::other(format!(
                "Twilio is set up ({prefix}ACCOUNT_SID) but {prefix}API_KEY_SID or {prefix}API_KEY_SECRET is missing or malformed"
            )));
        }
        (key, secret)
    } else {
        if token.is_empty() {
            return Err(Error::other(format!(
                "Twilio is set up ({prefix}ACCOUNT_SID) but neither {prefix}API_KEY_SID with {prefix}API_KEY_SECRET nor {prefix}AUTH_TOKEN is set"
            )));
        }
        (account, token)
    };
    Ok(Some(Parent {
        account_sid: account.to_owned(),
        username: username.to_owned(),
        password: password.to_owned(),
        isv_profile: (!isv.is_empty()).then(|| isv.to_owned()),
    }))
}

pub fn read(platform: &Platform) -> Result<Option<Settings>, Error> {
    let Some(main) = parent(platform, "TWILIO_")? else {
        if platform.env("TWILIO_LIGHT_ACCOUNT_SID").is_some_and(|s| !trim(s).is_empty()) {
            return Err(Error::other("TWILIO_LIGHT_ACCOUNT_SID is set without TWILIO_ACCOUNT_SID"));
        }
        return Ok(None);
    };
    let light = parent(platform, "TWILIO_LIGHT_")?;
    if light.as_ref().is_some_and(|p| p.account_sid == main.account_sid) {
        return Err(Error::other("TWILIO_LIGHT_ACCOUNT_SID is the same account as TWILIO_ACCOUNT_SID"));
    }
    let notices = trim(platform.env("TWILIO_NOTICES_EMAIL").unwrap_or_default());
    if !notices.is_empty() && !is_email_shaped(notices) {
        return Err(Error::other("TWILIO_NOTICES_EMAIL is not an email address"));
    }
    Ok(Some(Settings {
        api: provider_address("TWILIO_API_URL", platform.env("TWILIO_API_URL"), "https://{host}.twilio.com")?,
        main,
        light,
        notices_email: (!notices.is_empty()).then(|| notices.to_owned()),
        porting_enabled: platform.env("TWILIO_PORTING") != Some("off"),
        mock_brands: platform.env("TWILIO_A2P_MOCK") == Some("on"),
        campaign_updates: platform.env("TWILIO_A2P_CAMPAIGN_UPDATES") == Some("on"),
        hold_music: platform.env("TWILIO_HOLD_MUSIC_URL").filter(|url| !url.is_empty()).map(str::to_owned),
    }))
}
