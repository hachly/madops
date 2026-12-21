// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::error::Error;
use madops_base::identity::{crypto::hmac_sha256, jwt::b64url};
use madops_base::json::{iso_ms, stringify};
use madops_base::seams::declared::phone::{SoftphoneKey, SoftphoneToken};
use serde_json::json;

use crate::{Twilio, client::Call, voice::identity_of};

const TOKEN_SECONDS: i64 = 3600;

impl Twilio {
    pub(crate) async fn make_key(&self, account: &str) -> Result<SoftphoneKey, Error> {
        let made = self
            .request(Call::new("POST", format!("/2010-04-01/Accounts/{account}/Keys.json")).form(json!({"FriendlyName":"softphone"})))
            .await?;
        let (Some(id), Some(secret)) = (made["sid"].as_str(), made["secret"].as_str()) else {
            return Err(Error::other("The carrier did not make a key for the softphone."));
        };
        Ok(SoftphoneKey {
            id: id.into(),
            secret: Some(secret.into()),
        })
    }

    pub(crate) async fn softphone_token(&self, account: &str, user_id: &str, key: &SoftphoneKey) -> Result<SoftphoneToken, Error> {
        let secret = key
            .secret
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Error::other("The softphone key's secret is not here, so no token is signed."))?;
        let identity = identity_of(&format!("user:{user_id}")).ok_or_else(|| Error::other("A softphone belongs to a User, by their id."))?;
        let issued = self.platform.now().div_euclid(1000);
        let expires = issued + TOKEN_SECONDS;
        let header = json!({"alg":"HS256","typ":"JWT","cty":"twilio-fpa;v=1"});
        let claims = json!({
            "grants":{"identity":identity,"voice":{"incoming":{"allow":true}}},
            "jti":format!("{}-{issued}",key.id),"iss":key.id,"sub":account,
            "iat":issued,"nbf":issued,"exp":expires
        });
        let signed = format!("{}.{}", b64url(stringify(&header).as_bytes()), b64url(stringify(&claims).as_bytes()));
        let signature = b64url(&hmac_sha256(secret.as_bytes(), signed.as_bytes()));
        Ok(SoftphoneToken {
            token: format!("{signed}.{signature}"),
            identity,
            expires_at: iso_ms(expires * 1000),
        })
    }
}
