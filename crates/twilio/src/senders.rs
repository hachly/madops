// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::seams::declared::{
    Done,
    phone::{CarrierRef, CarrierResult, NotDone, SenderNameOptions},
};
use madops_base::{error::Error, params};
use serde_json::{Value, json};

use crate::{
    Twilio,
    client::{Call, TwilioError},
};

const SENDER_SERVICE: &str = "mados sender name";

pub(crate) struct SenderNameRow {
    pub(crate) account_sid: String,
    pub(crate) service_sid: String,
    pub(crate) name: String,
}

fn sid_of(answer: Value, prefix: &str) -> Result<String, TwilioError> {
    answer["sid"]
        .as_str()
        .filter(|sid| sid.starts_with(prefix))
        .map(str::to_owned)
        .ok_or_else(|| TwilioError::new(502, format!("The carrier did not say which {prefix} resource it made."), None))
}

impl Twilio {
    pub(crate) async fn stored_sender(&self, reference: &str) -> Result<Option<SenderNameRow>, Error> {
        let rows = self
            .query(
                "SELECT ref, account_sid, service_sid, name, sid FROM twilio.sender_names WHERE ref = $1",
                params![reference],
            )
            .await?;
        Ok(rows.first().map(|row| SenderNameRow {
            account_sid: row.string("account_sid"),
            service_sid: row.string("service_sid"),
            name: row.string("name"),
        }))
    }

    async fn set_sender(&self, account: &str, token: &str, name: Option<&str>, reference: &str) -> Result<String, TwilioError> {
        let call = |method, path: &str| Call::new(method, path).host("messaging").auth(account, token);
        let services = self.request(call("GET", "/v1/Services").query(json!({"PageSize":"100"}))).await?;
        let service = services["services"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|s| s["friendly_name"] == SENDER_SERVICE)
            .find_map(|s| s["sid"].as_str());
        let senders = if let Some(service) = service {
            let found = self.request(call("GET", &format!("/v1/Services/{service}/AlphaSenders"))).await?;
            let senders = found["alpha_senders"].as_array().cloned().unwrap_or_default();
            for other in &senders {
                if let Some(sid) = other["sid"].as_str()
                    && other.get("alpha_sender") != Some(&json!(name))
                {
                    self.request(call("DELETE", &format!("/v1/Services/{service}/AlphaSenders/{sid}"))).await?;
                }
            }
            senders
        } else {
            Vec::new()
        };
        let Some(name) = name else {
            self.execute("DELETE FROM twilio.sender_names WHERE ref = $1", params![reference]).await?;
            return Ok(String::new());
        };
        let service = match service {
            Some(s) => s.to_owned(),
            None => sid_of(self.request(call("POST", "/v1/Services").form(json!({"FriendlyName":SENDER_SERVICE}))).await?, "MG")?,
        };
        let same = senders.iter().filter(|s| s["alpha_sender"] == name).find_map(|s| s["sid"].as_str());
        let sid = match same {
            Some(sid) => sid.to_owned(),
            None => {
                let before = senders.iter().filter_map(|s| s["alpha_sender"].as_str()).find(|s| *s != name);
                let add = |sender: &str| self.request(call("POST", &format!("/v1/Services/{service}/AlphaSenders")).form(json!({"AlphaSender":sender})));
                match add(name).await.and_then(|v| sid_of(v, "AI")) {
                    Ok(sid) => sid,
                    Err(e) => {
                        if let Some(before) = before {
                            let _ = add(before).await;
                        }
                        return Err(e);
                    }
                }
            }
        };
        self.execute(
            "INSERT INTO twilio.sender_names (ref, account_sid, service_sid, name, sid) VALUES ($1, $2, $3, $4, $5)
         ON CONFLICT (ref) DO UPDATE SET account_sid = EXCLUDED.account_sid, service_sid = EXCLUDED.service_sid, name = EXCLUDED.name, sid = EXCLUDED.sid, updated_at = now()",
            params![reference, account, &service, name, &sid],
        )
        .await?;
        Ok(sid)
    }

    pub(crate) async fn sender_name(&self, account: &str, name: Option<&str>, options: &SenderNameOptions) -> Result<CarrierResult, Error> {
        let connection = self.find_connection(account).await?;
        let Some(token) = connection.as_ref().and_then(|c| c.secrets.first()) else {
            return Ok(Done::Not(NotDone::new("The carrier account has no credentials to sign in with.")));
        };
        Ok(match self.set_sender(account, token, name, &options.reference).await {
            Ok(reference) => Done::Ok(CarrierRef { reference }),
            Err(e) if (1..500).contains(&e.status) => Done::Not(NotDone::new(e.message)),
            Err(e) if e.not_written => Done::Not(NotDone::new("The carrier could not be reached; try again.")),
            Err(_) => Done::Not(NotDone {
                unknown: Some(true),
                ..NotDone::new("The carrier did not answer.")
            }),
        })
    }
}
