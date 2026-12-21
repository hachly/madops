// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::error::Error;
use madops_base::js::encode_uri_component;
use madops_base::seams::declared::{
    Done,
    conversations::{
        ChannelError, ChannelMedia, ChannelPost, ChannelProfile, ChannelProvider, ChannelSignIn, ConnectOptions, ConnectResult, HideComment,
        MediaAsk, PostAsk, ProfileAsk, TemplateAsk, TemplateReviewed,
    },
};
use madops_base::seams::networks::{Answer, cut, str};
use madops_base::shared::js::{trim, trim_end};
use madops_base::url::Url;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;

use super::{
    Channel,
    graph::{Request, error, failure},
    label, valid_id,
};

pub fn matches_domain(host: &str, domain: &str) -> bool {
    host == domain || host.strip_suffix(domain).is_some_and(|prefix| prefix.ends_with('.'))
}

fn text(value: &Value) -> Option<String> {
    str(value).map(trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

fn address(value: &Value, picture: bool, facebook: bool) -> Option<String> {
    let s = text(value)?;
    let url = if facebook {
        madops_base::urls::join(&Url::parse("https://www.facebook.com").ok()?, &s)
    } else {
        Url::parse(&s)
    }
    .ok()?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let host = url.host_str()?;
    let allowed = if picture {
        ["fbcdn.net", "cdninstagram.com", "fbsbx.com"].iter().any(|d| matches_domain(host, d))
    } else {
        matches_domain(host, "facebook.com") || matches_domain(host, "instagram.com") || host == "fb.watch"
    };
    allowed.then(|| url.to_string())
}

fn excerpt(value: &Value) -> Option<String> {
    let s = text(value)?;
    if s.chars().count() <= 500 {
        Some(s)
    } else {
        Some(format!("{}…", trim_end(&cut(&s, 500))))
    }
}

fn post_id(id: &str) -> bool {
    (1..=80).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

impl Channel {
    async fn hide(&self, r: &HideComment) -> Result<Value, ChannelError> {
        let fail = |code: String, message: String| ChannelError {
            error: Error::other(message),
            kind: None,
            code: Some(code),
            retry_after_seconds: None,
        };
        let Some(key) = r.key.as_deref().filter(|s| !s.is_empty()) else {
            return Err(fail(
                "190".into(),
                format!("{} has no sign-in for this account here; reconnect it.", label(self.name)),
            ));
        };
        let req = Request::post(format!("/{}", encode_uri_component(&r.comment_id)))
            .form(if self.name == "facebook" { "is_hidden" } else { "hide" }, r.hidden.to_string());
        if let Some(e) = failure(&self.meta.request(req, key).await?) {
            return Err(fail(if e.revoked() { "190".into() } else { e.code_text() }, e.said));
        }
        Ok(json!({"success":true}))
    }

    async fn profile_fields(&self, id: &str, token: &str, fields: &str) -> Result<Answer, Error> {
        let req = Request::get(format!("/{id}")).with(&[("fields", fields)]).within(10_000);
        let answer = self.meta.request(req, token).await.map_err(error)?;
        if let Some(e) = failure(&answer)
            && (e.status >= 500 || e.limited() || matches!(e.code, Some(1. | 2.)))
        {
            return Err(Error::other(format!(
                "{} did not answer for a person's profile: {}",
                label(self.name),
                e.said
            )));
        }
        Ok(answer)
    }

    async fn read_profile(&self, r: &ProfileAsk) -> Result<Option<ChannelProfile>, Error> {
        let Some(token) = r.key.as_deref().filter(|s| !s.is_empty() && valid_id(&r.person)) else {
            return Ok(None);
        };
        let facebook = self.name == "facebook";
        let fields = if facebook {
            "first_name,last_name,profile_pic"
        } else {
            "name,username,profile_pic,follower_count,is_verified_user,is_user_follow_business,is_business_follow_user"
        };
        let mut answer = self.profile_fields(&r.person, token, fields).await?;
        if !facebook && failure(&answer).is_some_and(|e| !e.revoked()) {
            answer = self.profile_fields(&r.person, token, "name,username,profile_pic").await?;
        }
        if failure(&answer).is_some() {
            return Ok(None);
        }
        let got = answer.json();
        let flag = |k: &str| if facebook { None } else { got[k].as_bool() };
        Ok(Some(ChannelProfile {
            first_name: text(&got[if facebook { "first_name" } else { "name" }]),
            last_name: if facebook { text(&got["last_name"]) } else { None },
            picture_url: text(&got["profile_pic"]).filter(|s| s.starts_with("https://")),
            username: if facebook { None } else { text(&got["username"]) },
            follower_count: got["follower_count"].as_f64().filter(|n| !facebook && *n >= 0. && n.fract() == 0.),
            verified: flag("is_verified_user"),
            follows_business: flag("is_user_follow_business"),
            business_follows: flag("is_business_follow_user"),
        }))
    }

    async fn read_post(&self, r: &PostAsk) -> Result<Option<ChannelPost>, Error> {
        let Some(token) = r.key.as_deref().filter(|s| !s.is_empty() && post_id(&r.post_id)) else {
            return Ok(None);
        };
        let facebook = self.name == "facebook";
        let fields = if facebook {
            "message,full_picture,permalink_url,created_time"
        } else {
            "caption,media_type,media_url,thumbnail_url,permalink,timestamp"
        };
        let ask = |id: &str, fields: &str| {
            self.meta
                .request(Request::get(format!("/{id}")).with(&[("fields", fields)]).within(10_000), token)
        };
        let comment = r.comment_id.as_deref().filter(|s| facebook && post_id(s));
        let (answer, commented) = tokio::join!(ask(&r.post_id, fields), async { ask(comment?, "permalink_url").await.ok() });
        let answer = answer.map_err(error)?;
        if let Some(e) = failure(&answer) {
            return if e.status >= 500 || e.limited() {
                Err(Error::other(e.said))
            } else {
                Ok(None)
            };
        }
        let got = answer.json();
        let post = if facebook {
            let url = commented
                .filter(|a| failure(a).is_none())
                .and_then(|a| address(&a.json()["permalink_url"], false, true));
            ChannelPost {
                text: excerpt(&got["message"]),
                image_url: address(&got["full_picture"], true, false),
                video: false,
                url: address(&got["permalink_url"], false, true),
                comment_url: comment.map(|_| url),
            }
        } else {
            let video = matches!(str(&got["media_type"]).unwrap_or("").to_uppercase().as_str(), "VIDEO" | "REELS");
            let image_url =
                if video { None } else { address(&got["media_url"], true, false) }.or_else(|| address(&got["thumbnail_url"], true, false));
            ChannelPost {
                text: excerpt(&got["caption"]),
                image_url,
                video,
                url: address(&got["permalink"], false, false),
                comment_url: None,
            }
        };
        Ok(Some(post))
    }
}

#[async_trait]
impl ChannelProvider for Channel {
    fn has_method(&self, method: &str) -> bool {
        match method {
            "connect" | "media" | "signIn" => true,
            "hideComment" | "profile" | "post" => self.name != "whatsapp",
            "submitTemplate" => self.name == "whatsapp",
            _ => false,
        }
    }
    fn sign_in(&self) -> Option<Arc<dyn ChannelSignIn>> {
        Some(Arc::new(self.clone()))
    }
    async fn connect(&self, c: &BTreeMap<String, String>, options: &ConnectOptions) -> Option<Result<ConnectResult, Error>> {
        Some(Ok(self.meta.connect(self.name, c, options.include_linked).await))
    }
    async fn media(&self, r: &MediaAsk) -> Option<Result<Option<ChannelMedia>, Error>> {
        Some(self.read_media(r).await)
    }
    async fn hide_comment_detailed(&self, r: &HideComment) -> Option<Result<Value, ChannelError>> {
        if self.name == "whatsapp" { None } else { Some(self.hide(r).await) }
    }
    async fn hide_comment(&self, r: &HideComment) -> Option<Result<Value, Error>> {
        self.hide_comment_detailed(r).await.map(|res| res.map_err(|e| e.error))
    }
    async fn profile(&self, r: &ProfileAsk) -> Option<Result<Option<ChannelProfile>, Error>> {
        if self.name == "whatsapp" {
            None
        } else {
            Some(self.read_profile(r).await)
        }
    }
    async fn post(&self, r: &PostAsk) -> Option<Result<Option<ChannelPost>, Error>> {
        if self.name == "whatsapp" { None } else { Some(self.read_post(r).await) }
    }
    async fn submit_template(&self, r: &TemplateAsk) -> Option<Result<Done<TemplateReviewed>, Error>> {
        if self.name == "whatsapp" {
            Some(self.meta.template(r).await)
        } else {
            None
        }
    }
}
