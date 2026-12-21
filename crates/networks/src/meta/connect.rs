// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use async_trait::async_trait;
use madops_base::error::Error;
use madops_base::front::{Answer, Incoming};
use madops_base::js::encode_uri_component;
use madops_base::seams::declared::{
    brands::brands,
    conversations::{ChannelSignIn, ChannelSignInPlace},
};
use madops_base::seams::networks::{ConfirmationAsk, SignIn, SignInOptions, SignInPlace};
use serde_json::json;

use super::{Channel, Meta};
use crate::{
    page::{Page, Script, script_value},
    sign_in::{Connection, failed, params, private_reply, query},
};

fn place_of(p: &ChannelSignInPlace) -> SignInPlace {
    SignInPlace {
        sub_account_id: p.sub_account_id.clone(),
        user_id: p.user_id.clone(),
        started_by: None,
    }
}

#[async_trait]
impl ChannelSignIn for Channel {
    async fn authorize(&self, place: &ChannelSignInPlace, origin: Option<&str>) -> Result<Option<String>, Error> {
        if self.meta.config(self.name).is_none() {
            return Ok(None);
        }
        let sign = self.meta.sign_in()?;
        let state = sign.state(&place_of(place), self.name, origin, None);
        Ok(Some(format!("{}?state={}", sign.redirect_uri(self.name), encode_uri_component(&state))))
    }
    async fn check_state(&self, state: &str, place: &ChannelSignInPlace) -> bool {
        self.meta.sign_in().is_ok_and(|sign| sign.check(state, &place_of(place), self.name, None))
    }
    fn required(&self) -> bool {
        true
    }
}

impl Meta {
    fn config(&self, channel: &str) -> Option<&str> {
        if channel == "whatsapp" {
            self.whatsapp.as_deref()
        } else {
            self.pages.as_deref()
        }
    }
    pub fn sign_in(&self) -> Result<Connection, Error> {
        Ok(Connection::new(SignInOptions {
            key: self.platform.key("meta-sign-in")?.to_vec(),
            hook_base: self.platform.settings()?.hook_base.clone(),
            clock: self.platform.clock.clone(),
            purpose: Some("meta".into()),
            path: Some("/meta/connect".into()),
            result_key: Some("channel".into()),
            confirmation: brands(&self.platform.seams).map(|b| b.sign_in_confirmation()),
        }))
    }
    pub async fn page(&self, req: Incoming) -> Answer {
        let Ok(sign) = self.sign_in() else {
            return failed();
        };
        let path = req.url.path();
        let channel = path.rsplit_once("/meta/connect/").map(|(_, name)| name).unwrap_or_default();
        let search = req.url.query().unwrap_or_default();
        let get = query(search);
        if matches!(channel, "facebook" | "instagram") && ["code", "error", "confirm"].iter().any(|k| get(k).is_some()) {
            return sign.respond(path, search, &req.header("cookie").unwrap_or_default()).await;
        }
        let state = get("state").unwrap_or_default();
        let kind = "meta-sign-in";
        let Some(read) = sign
            .read(&state)
            .filter(|s| s.network == channel && matches!(channel, "facebook" | "instagram" | "whatsapp"))
        else {
            let mut page = Page::new(
                400,
                kind,
                "This sign-in link is not valid or has expired. Connect again from Channels.",
            );
            page.heading = Some("Start a new connection");
            return page.render();
        };
        let Some(config) = self.config(channel) else {
            let label = if channel == "facebook" {
                "Facebook Messenger"
            } else {
                super::label(channel)
            };
            return Page::new(404, kind, &format!("{label} cannot be connected on this server yet.")).render();
        };
        if channel != "whatsapp" {
            let search = params(&[
                ("client_id", &self.id),
                ("config_id", config),
                ("redirect_uri", &sign.redirect_uri(channel)),
                ("response_type", "code"),
                ("override_default_response_type", "true"),
                ("state", &state),
            ]);
            let mut reply = private_reply();
            reply.header("location", format!("https://www.facebook.com/{}/dialog/oauth?{search}", self.version));
            return reply.empty(302);
        }
        let mut page = Page::new(
            200,
            kind,
            "Choose the WhatsApp business account and phone number to use.",
        );
        page.heading = Some("Connect WhatsApp");
        page.origin = read.origin.as_deref();
        if let Some(brands) = brands(&self.platform.seams) {
            let ask = ConfirmationAsk {
                origin: read.origin.clone(),
                sub_account_id: read.sub_account_id,
                user_id: read.user,
            };
            page.recipient = match brands.sign_in_confirmation()(ask).await {
                Ok(r) => r,
                Err(_) => return failed(),
            };
        }
        let login = json!({"config_id":config,"response_type":"code","override_default_response_type":true,"extras":{"setup":{},"version":"v5"}});
        let script=[
            format!("var CH=\"whatsapp\",ST={},session={{}},go=document.getElementById('go'),said=document.getElementById('status');",script_value(&json!(state))),
            format!("window.fbAsyncInit=function(){{FB.init({{appId:{},autoLogAppEvents:false,xfbml:false,cookie:false,version:{}}});go.disabled=false;said.dataset.loading='false';said.textContent='';}};",script_value(&json!(self.id)),script_value(&json!(self.version))),
            "setTimeout(function(){if(go.disabled && said.dataset.loading==='true'){said.textContent='Facebook could not load. Close this window and try again from Channels.';}},15000);".into(),
            r"window.addEventListener('message',function(e){if(!/^https:\/\/([a-z0-9-]+\.)*facebook\.com$/.test(e.origin))return;var d=e.data;try{if(typeof d==='string')d=JSON.parse(d);}catch(x){return;}if(!d||d.type!=='WA_EMBEDDED_SIGNUP')return;if(typeof d.event==='string'&&d.event.indexOf('FINISH')===0&&d.data){var waba=d.data.waba_id||(Array.isArray(d.data.messaging_account_ids)?d.data.messaging_account_ids[0]:null);if(waba)session.wabaId=String(waba);if(d.data.phone_number_id)session.phoneNumberId=String(d.data.phone_number_id);}});".into(),
            "function back(code){var out={channel:CH,code:code,state:ST};if(session.wabaId)out.wabaId=session.wabaId;if(session.phoneNumberId)out.phoneNumberId=session.phoneNumberId;done(out);}".into(),
            r#"go.addEventListener('click',function(){go.disabled=true;said.dataset.loading='false';said.textContent='Finish the approval in the window opened by Meta.';FB.login(function(r){var code=r&&r.authResponse&&r.authResponse.code;if(!code){go.disabled=false;said.textContent="The sign-in was not finished. Try again, or close this window.";done({channel:CH,state:ST,error:'cancelled'});return;}"#.into(),
            format!("if(CH==='whatsapp'&&!session.phoneNumberId){{setTimeout(function(){{back(code);}},1500);}}else{{back(code);}}}},{});}});",script_value(&login)),
        ].join("\n");
        page.run = Some(Script {
            script,
            hosts: "https://connect.facebook.net https://*.facebook.com",
            body: r#"<button id="go" type="button" disabled>Continue to WhatsApp</button><p id="status" role="status" data-loading="true">Loading Facebook…</p><script defer crossorigin="anonymous" src="https://connect.facebook.net/en_US/sdk.js"></script>"#,
        });
        page.render()
    }
}
