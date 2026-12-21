// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::error::Error;
use madops_base::front::log::report_error;
use madops_base::identity::crypto::{hex, hmac_sha256};
use madops_base::json::stringify;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{Twilio, client::Call, store::UnheldRow};

impl Twilio {
    pub(crate) async fn phone_event(&self, account: &str, secret: &str, event_key: &str, kind: &str, data: Value) -> Result<(u16, Value), Error> {
        let payload = stringify(&json!({"id":format!("twilio:{event_key}"),"type":kind,"data":data}));
        let signature = hex(&hmac_sha256(secret.as_bytes(), payload.as_bytes()));
        self.deliver(
            "/phone/events/receive",
            json!({"provider":"twilio","connection":account,"payload":payload,"signature":signature}),
        )
        .await
    }

    async fn number_held(&self, row: &UnheldRow) -> Result<Option<bool>, Error> {
        let Some(connection) = self.find_connection(&row.account_sid).await? else {
            return Ok(Some(false));
        };
        let Some(secret) = connection.secrets.first() else {
            return Ok(None);
        };
        let key = format!("number:{}:{}", row.reference, Uuid::new_v4());
        let (status, body) = self
            .phone_event(&row.account_sid, secret, &key, "number", json!({"carrierRef":row.reference,"number":row.number}))
            .await?;
        if !(200..300).contains(&status) {
            return Ok(None);
        }
        Ok(body["data"]["held"].as_bool())
    }

    async fn check_number(&self, row: &UnheldRow) -> Result<(), Error> {
        match self.number_held(row).await? {
            Some(true) => self.held_number(&row.number).await?,
            Some(false) if row.stale => {
                let path = format!("/2010-04-01/Accounts/{}/IncomingPhoneNumbers/{}.json", row.account_sid, row.number_sid);
                if let Err(e) = self.request(Call::new("DELETE", path)).await
                    && e.status != 404
                {
                    return Err(e.into());
                }
                self.forget_number(&row.number).await?;
                report_error(
                    "twilio",
                    &format!("twilio: released {} in {}, sold to us but held by no Sub-account", row.number, row.account_sid),
                );
            }
            _ => {}
        }
        Ok(())
    }

    pub(crate) async fn sweep_numbers(&self) -> Result<(), Error> {
        for row in self.unheld_numbers(10, 2, 50).await? {
            if let Err(e) = self.check_number(&row).await {
                report_error("twilio", &e.to_string())
            }
        }
        Ok(())
    }
}
