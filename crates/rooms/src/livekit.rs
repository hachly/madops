// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use madops_base::error::Error;
use madops_base::json::stringify;
use madops_base::seams::rooms::{CreatedRoom, LiveRooms, ReadRecording, RoomAccess};
use serde_json::{Value, json};
use tokio::time::sleep;

use crate::response::{self, Egress, Status};
use crate::rpc::Client;

const POLL_MS: u64 = 2000;

pub struct Recordings {
    pub bucket: String,
    pub prefix: String,
    pub credentials: Option<String>,
    pub read: ReadRecording,
}

pub struct LiveKitRooms {
    pub client: Client,
    pub empty_timeout_seconds: u32,
    pub recordings: Option<Recordings>,
    pub finish_within_ms: u64,
}

fn string_field(name: &str, value: &str) -> Value {
    if value.is_empty() { json!({}) } else { json!({(name): value}) }
}

impl LiveKitRooms {
    async fn list(&self, room: &str, active: bool) -> Result<Vec<Egress>, String> {
        let mut body = string_field("roomName", room);
        if active {
            body["active"] = json!(true);
        }
        response::listed(&self.client.egress("ListEgress", body).await?)
    }

    async fn change_egress(&self, method: &str, body: Value) -> Result<(), String> {
        response::egress(&self.client.egress(method, body).await?)?;
        Ok(())
    }

    async fn filename(&self, room: &str) -> Result<Option<String>, String> {
        let tries = self.finish_within_ms.div_ceil(POLL_MS).max(1);
        for attempt in 1..=tries {
            let all = self.list(room, false).await?;
            if attempt < tries && all.iter().any(|item| item.status == Status::Writing) {
                sleep(Duration::from_millis(POLL_MS)).await;
                continue;
            }
            let longest = all
                .into_iter()
                .filter(|item| item.status == Status::Complete)
                .flat_map(|item| item.files)
                .filter(|file| !file.filename.is_empty())
                .min_by_key(|file| std::cmp::Reverse(file.duration));
            return Ok(longest.map(|file| file.filename));
        }
        Ok(None)
    }
}

#[async_trait]
impl LiveRooms for LiveKitRooms {
    async fn create_room(&self, name: &str, metadata: &BTreeMap<String, String>) -> Result<CreatedRoom, Error> {
        let mut body = string_field("name", name);
        if self.empty_timeout_seconds != 0 {
            body["emptyTimeout"] = json!(self.empty_timeout_seconds);
        }
        let mut fields = json!({});
        if let Some(sub) = metadata.get("subAccountId") {
            fields["subAccountId"] = json!(sub);
        }
        for (key, value) in metadata {
            fields[key] = json!(value);
        }
        body["metadata"] = json!(stringify(&fields));
        self.client
            .room("CreateRoom", body)
            .await
            .and_then(|room| response::created(&room))
            .map_err(Error::other)
    }

    async fn token(&self, room: &str, identity: &str, access: Option<RoomAccess>) -> Result<String, Error> {
        self.client.join(room, identity, access.unwrap_or_default()).map_err(Error::other)
    }

    async fn recording(&self, room: &str, on: bool) -> Result<(), Error> {
        let active = self.list(room, true).await.map_err(Error::other)?;
        if !on {
            for entry in active {
                let body = string_field("egressId", &entry.id);
                self.change_egress("StopEgress", body).await.map_err(Error::other)?;
            }
            return Ok(());
        }
        if !active.is_empty() {
            return Ok(());
        }
        let recordings = self
            .recordings
            .as_ref()
            .ok_or_else(|| Error::other("Recording live rooms is not set up here (no recordings bucket)."))?;
        let mut gcp = string_field("credentials", recordings.credentials.as_deref().unwrap_or_default());
        if !recordings.bucket.is_empty() {
            gcp["bucket"] = json!(recordings.bucket);
        }
        let mut body = string_field("roomName", room);
        body["fileOutputs"] = json!([{
            "fileType": "MP4",
            "filepath": format!("{}/{room}/{{time}}.mp4", recordings.prefix),
            "gcp": gcp
        }]);
        self.change_egress("StartRoomCompositeEgress", body).await.map_err(Error::other)
    }

    async fn close(&self, room: &str) -> Result<(), Error> {
        self.client
            .room("DeleteRoom", string_field("room", room))
            .await
            .map_err(Error::other)?;
        Ok(())
    }

    async fn recording_file(&self, room: &str) -> Option<Result<Option<Vec<u8>>, Error>> {
        let Some(recordings) = &self.recordings else {
            return Some(Ok(None));
        };
        Some(match self.filename(room).await {
            Ok(Some(name)) => (recordings.read)(name).await,
            Ok(None) => Ok(None),
            Err(message) => Err(Error::other(message)),
        })
    }
}
