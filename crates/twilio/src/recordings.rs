// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::time::{Duration, Instant};

use madops_base::db::Row;
use madops_base::error::Error;
use madops_base::front::erasing::{Pass, RECORDINGS_AT_TWILIO, may_erase};
use madops_base::front::log::report_error;
use madops_base::params;
use serde_json::json;
use uuid::Uuid;

use crate::{Twilio, client::Call};

const REMOVING: Duration = Duration::from_secs(300);

impl Twilio {
    pub(crate) async fn recording_fetched(&self, sid: &str, account: &str, call_id: &str, sha256: &str) -> Result<(), Error> {
        let ours = self.parents().contains(&account) || self.stored_parent(account).await?.is_some_and(|parent| self.parents().contains(&parent.as_str()));
        if !ours {
            return Ok(());
        }
        self.execute(
            "INSERT INTO twilio.recordings (recording_sid, account_sid, call_id, sha256) VALUES ($1, $2, $3::text::uuid, $4) ON CONFLICT DO NOTHING",
            params![sid, account, call_id, sha256],
        )
        .await?;
        Ok(())
    }

    async fn recording_held(&self, account: &str, row: &Row) -> Result<bool, Error> {
        let Some(connection) = self.find_connection(account).await? else {
            return Ok(true);
        };
        let Some(secret) = connection.secrets.first() else {
            return Ok(false);
        };
        let key = format!("recording-held:{}:{}", row.string("recording_sid"), Uuid::new_v4());
        let (status, body) = self
            .phone_event(account, secret, &key, "recording", json!({"callId":row.string("call_id"),"sha256":row.string("sha256")}))
            .await?;
        Ok((200..300).contains(&status) && body["data"]["held"] == true)
    }

    async fn remove_recording(&self, row: &Row) -> Result<bool, Error> {
        let (sid, account) = (row.string("recording_sid"), row.string("account_sid"));
        if row.bool("erased") != Some(true) && !self.recording_held(&account, row).await? {
            return Ok(false);
        }
        match self.request(Call::new("DELETE", format!("/2010-04-01/Accounts/{account}/Recordings/{sid}.json"))).await {
            Err(error) if error.status != 404 => Err(error.into()),
            _ => Ok(true),
        }
    }

    pub(crate) async fn sweep_recordings(&self, pass: Pass) -> Result<(), Error> {
        let known = self.query("SELECT count(*)::bigint AS files, min(created_at)::date::text AS oldest FROM twilio.recordings", &[]).await?;
        let line = json!({ "files": known.first().and_then(|row| row.i64("files")), "oldest": known.first().and_then(|row| row.str("oldest")) });
        let all = may_erase(pass, RECORDINGS_AT_TWILIO, line);
        let started = Instant::now();
        while started.elapsed() < REMOVING {
            let due = self
                .query(
                    "WITH erased AS MATERIALIZED (SELECT id FROM public.phone_erased_calls())
                     UPDATE twilio.recordings SET tried_at = now(), tries = tries + 1 WHERE recording_sid IN (
                       SELECT recording_sid FROM twilio.recordings
                        WHERE (tried_at IS NULL OR tried_at < now() - interval '1 day') AND ($1::boolean OR call_id IN (SELECT id FROM erased))
                       ORDER BY created_at LIMIT 50 FOR UPDATE SKIP LOCKED)
                     RETURNING recording_sid, account_sid, call_id::text AS call_id, sha256, tries >= 30 AS given_up, call_id IN (SELECT id FROM erased) AS erased",
                    params![all],
                )
                .await?;
            if due.is_empty() {
                return Ok(());
            }
            for row in &due {
                let removed = self.remove_recording(row).await.unwrap_or_else(|error| {
                    report_error("twilio.recordings", &error.to_string());
                    false
                });
                let given_up = !removed && row.bool("given_up") == Some(true);
                if given_up {
                    report_error("twilio.recordings", &format!("twilio: recording {} stays in {}", row.string("recording_sid"), row.string("account_sid")));
                }
                if removed || given_up {
                    self.execute("DELETE FROM twilio.recordings WHERE recording_sid = $1", params![row.string("recording_sid")]).await?;
                }
            }
        }
        Ok(())
    }
}
