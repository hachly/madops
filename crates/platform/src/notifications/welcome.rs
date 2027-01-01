// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::db::{Db, Param};
use madops_base::error::Error;
use madops_base::identity::APP_HOST_ORDER;
use madops_base::kit::app_link;
use madops_base::record::country::reader_language;
use madops_base::runtime::Platform;
use madops_base::seams::declared::billing::{TrialTerms, trial_terms};
use madops_base::seams::declared::platform::OutgoingEmail;
use madops_base::seams::declared::media::media_links;
use madops_base::shared::email_layout::{EmailBlock, EmailBrand, EmailFooter, EmailLink, LaidOutEmail, LayoutEmail, layout_email};
use madops_base::shared::words::{labelled, long_date, money_said, words};
use madops_base::shared::{DEFAULT_PRODUCT_NAME, escape_html};
use serde_json::{Map, Value};

use super::emails::shown_host;
use super::mail::{FromOf, brand_name, from_of};
use crate::settings::own_setting;
use crate::sign_in::{Who, email_unconfirmed, sign_in_user};
use crate::util::derived_id;

pub const COMMUNITY_LINK: &str = "operators.community-link";
pub const PRODUCT_COMMUNITY: &str = "https://discord.gg/Q69wuvfr7d";
pub const EMAIL_CONFIRMED: &str = "auth.email.confirmed";
pub const SIGNED_UP: &str = "accounts.created";
pub const JOINED: &str = "users.joined";
const ONCE: &str = "platform.welcome-email";

fn text_of<'a>(data: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    data.get(key).and_then(Value::as_str).filter(|v| !v.is_empty())
}

pub fn welcomes(event_type: &str, data: &Map<String, Value>) -> bool {
    match event_type {
        SIGNED_UP => text_of(data, "madeBy") == Some("signup") && text_of(data, "emailFrom") != Some("typed"),
        EMAIL_CONFIRMED => true,
        JOINED => text_of(data, "invitationId").is_some(),
        _ => false,
    }
}

pub async fn community_link(db: &Db, install_account_id: &str) -> Result<Option<String>, Error> {
    match own_setting(db, install_account_id, None, COMMUNITY_LINK).await? {
        Some(Value::String(link)) => Ok(Some(link).filter(|l| !crate::util::js_trim(l).is_empty())),
        Some(_) => Ok(None),
        None => Ok((brand_name(db, install_account_id, None, None).await? == DEFAULT_PRODUCT_NAME).then(|| PRODUCT_COMMUNITY.to_owned())),
    }
}

struct SignedUp {
    install: String,
    agency: bool,
    own: Option<String>,
    by_operator: bool,
}

async fn signed_up(db: &Db, account_id: &str) -> Result<Option<SignedUp>, Error> {
    let found = db
        .query(
            "SELECT c.account_id::text AS install, a.kind, a.operating_business_id::text AS own, c.made_by
               FROM account_creations c JOIN accounts a ON a.id = c.id
              WHERE c.id = $1 AND c.made_by IN ('signup', 'operator') AND a.closed_at IS NULL",
            &[Param::from(account_id)],
        )
        .await?;
    Ok(found.first().map(|r| SignedUp {
        install: r.string("install"),
        agency: r.str("kind").as_deref() != Some("single-business"),
        own: r.str("own"),
        by_operator: r.str("made_by").as_deref() == Some("operator"),
    }))
}

async fn invited_as_owner(db: &Db, account_id: &str, user_id: &str) -> Result<bool, Error> {
    let found = db
        .query(
            "SELECT 1 FROM platform_objects WHERE account_id = $1 AND data->>'userId' = $2 AND kind = 'invitation' AND data->'role'->>'builtIn' = 'owner'",
            &[Param::from(account_id), Param::from(user_id)],
        )
        .await?;
    Ok(!found.is_empty())
}

async fn app_host(db: &Db, account_id: &str, brand_id: &str) -> Result<Option<String>, Error> {
    let found = db
        .query(
            &format!("SELECT h.host FROM identity.hosts h WHERE h.account_id = $1 AND h.brand_id::text = $2 AND h.kind = 'app' AND h.removed_at IS NULL ORDER BY {APP_HOST_ORDER} LIMIT 1"),
            &[Param::from(account_id), Param::from(brand_id)],
        )
        .await?;
    Ok(found.first().and_then(|r| r.str("host")))
}

fn owner_of(data: &Map<String, Value>) -> Option<&str> {
    text_of(data, "ownerUserId").or_else(|| text_of(data, "userId"))
}

pub async fn queue(db: &Db, event_id: &str, account_id: &str, data: &Map<String, Value>) -> Result<bool, Error> {
    let Some(owner) = owner_of(data) else { return Ok(false) };
    let Some(made) = signed_up(db, account_id).await? else { return Ok(false) };
    let joined = text_of(data, "invitationId").is_some();
    let confirmed = !joined && text_of(data, "ownerUserId").is_none();
    if (!confirmed && made.by_operator != joined) || email_unconfirmed(db, account_id, owner).await? {
        return Ok(false);
    }
    if (joined || confirmed) && !invited_as_owner(db, account_id, owner).await? {
        return Ok(false);
    }
    let first = db
        .execute(
            "INSERT INTO outbox_receipts (consumer, event_id, account_id) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
            &[Param::from(ONCE), Param::from(derived_id(&["welcome-email", account_id])), Param::from(account_id)],
        )
        .await?;
    if first == 0 {
        return Ok(false);
    }
    db.execute(
        "INSERT INTO platform_mail_log (account_id, notification_id, sub_account_id, result) VALUES ($1, $2, NULL, 'queued') ON CONFLICT DO NOTHING",
        &[Param::from(account_id), Param::from(event_id)],
    )
    .await?;
    Ok(true)
}

pub struct Welcome {
    pub sign_in: String,
    pub start: String,
    pub video: Option<(Option<String>, String)>,
    pub help: Option<String>,
    pub community: Option<String>,
    pub trial: Option<(TrialTerms, String)>,
}

pub fn welcome_email(look: &EmailBrand, language: &str, w: &Welcome) -> LaidOutEmail {
    let say = |key: &str| words(language, key, &[("brand", &look.name)]);
    let subject = say("server.account.welcomeSubject");
    let mut body = vec![EmailBlock::Heading { text: subject.clone() }];
    if let Some((poster, watch)) = &w.video {
        body.push(EmailBlock::Video { poster: poster.clone().unwrap_or_default(), url: watch.clone(), label: say("server.account.welcomeVideo") });
    }
    body.push(EmailBlock::Card { place: None, blocks: vec![EmailBlock::Field { label: say("server.account.signInAddress"), value: shown_host(&w.sign_in), url: Some(w.sign_in.clone()) }] });
    body.push(EmailBlock::Button { label: say("server.account.welcomeAction"), url: w.start.clone() });
    if let Some((terms, billing)) = &w.trial {
        let key = if terms.every == "year" { "server.account.trialYear" } else { "server.account.trialMonth" };
        let (day, price, page) = (long_date(language, terms.ends_at), money_said(language, terms.price_micros, &terms.currency), say("server.account.billing"));
        let said = |billing: &str| words(language, key, &[("day", &day), ("price", &price), ("billing", billing)]);
        let link = format!(r#"<a href="{}" target="_blank" class="ml-muted" style="text-decoration:underline">{}</a>"#, escape_html(billing), escape_html(&page));
        body.push(EmailBlock::Html {
            html: format!(r#"<span class="ml-muted" style="font-size:13px;line-height:20px">{}</span>"#, escape_html(&said("{link}")).replace("{link}", &link)),
            text: said(&labelled(language, &page, billing)),
        });
    }
    let links: Vec<EmailLink> = [w.help.as_ref().map(|url| ("server.account.help", url)), w.community.as_ref().map(|url| ("server.account.community", url))]
        .into_iter()
        .flatten()
        .map(|(label, url)| EmailLink { label: say(label), url: url.clone() })
        .collect();
    if !links.is_empty() {
        body.push(EmailBlock::Links { links });
    }
    layout_email(&LayoutEmail { brand: look.clone(), subject, preheader: Some(String::new()), lang: Some(language.to_owned()), body, text: None, footer: EmailFooter::default() })
}

const ONBOARDING_VIDEO: &str = "MADOS_ONBOARDING_VIDEO_URL";
const POSTER_LINK_MS: i64 = 365 * 86_400_000;

fn onboarding_poster(platform: &Platform) -> Option<String> {
    let url = platform.env(ONBOARDING_VIDEO).filter(|url| url.starts_with("https://"))?;
    let (folder, file) = url.rsplit_once('/')?;
    let name = file.rsplit_once('.').map_or(file, |(name, _)| name);
    let poster = format!("{folder}/{name}.jpg");
    let query = media_links(&platform.seams)?.file_query(&poster, platform.now() + POSTER_LINK_MS)?;
    Some(format!("{poster}?{query}"))
}

pub async fn prepare(platform: &Platform, db: &Db, account_id: &str, notification_id: &str, data: &Value) -> Result<Option<OutgoingEmail>, Error> {
    let Some(made) = signed_up(db, account_id).await? else { return Ok(None) };
    let Some(data) = data.as_object() else { return Ok(None) };
    let (Some(user_id), Some(brand_id)) = (owner_of(data), text_of(data, "brandId")) else { return Ok(None) };
    let (user_id, brand_id) = (user_id.to_owned(), brand_id.to_owned());
    let host = match text_of(data, "signupHost").or_else(|| text_of(data, "host")) {
        Some(host) => host.to_owned(),
        None => match app_host(db, account_id, &brand_id).await? {
            Some(host) => host,
            None => return Ok(None),
        },
    };
    let Some(user) = sign_in_user(db, account_id, &brand_id, Who::UserId(&user_id)).await? else { return Ok(None) };
    if email_unconfirmed(db, account_id, &user.id).await? {
        return Ok(None);
    }
    let help = db
        .query(
            "SELECT s.help_url FROM brands b JOIN brand_settings s ON s.account_id = b.account_id AND s.brand_id = b.id WHERE b.account_id = $1 ORDER BY b.is_default DESC, b.created_at LIMIT 1",
            &[Param::from(made.install.as_str())],
        )
        .await?;
    let start = if made.agency {
        app_link(&host, "/agency")?
    } else {
        match &made.own {
            Some(own) => app_link(&host, &format!("/s/{own}/home"))?,
            None => app_link(&host, "/")?,
        }
    };
    let video = match platform.env(ONBOARDING_VIDEO) {
        Some(_) if made.agency => Some((onboarding_poster(platform), app_link(&host, "/agency?video=1")?)),
        _ => None,
    };
    let welcome = Welcome {
        sign_in: app_link(&host, "/sign-in")?,
        start,
        video,
        help: help.first().and_then(|r| r.str("help_url")).filter(|h| !h.is_empty()),
        community: community_link(db, &made.install).await?,
        trial: match trial_terms(&platform.seams) {
            Some(read) => read.trial_terms(account_id, db).await?.map(|terms| app_link(&host, "/agency/settings/billing").map(|billing| (terms, billing))).transpose()?,
            None => None,
        },
    };
    let FromOf { from, look, .. } = from_of(platform, db, &made.install, None, None).await?;
    let laid = welcome_email(&look, reader_language(db, account_id, Some(&brand_id), Some(&user.id)).await?, &welcome);
    Ok(Some(OutgoingEmail { from, to: vec![user.email], subject: laid.subject, text: laid.text, html: laid.html, key: Some(format!("welcome:{notification_id}")), ..OutgoingEmail::default() }))
}
