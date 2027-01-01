// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod livekit;
mod regions;
mod response;
mod rpc;

use std::sync::Arc;

use madops_base::error::Error;
use madops_base::seams::rooms::{put_live_rooms, recording_reader};
use madops_base::{Module, Platform};

use livekit::{LiveKitRooms, Recordings};
use rpc::Client;

fn meeting_rooms_from_env(platform: &Platform) -> Result<Option<LiveKitRooms>, String> {
    let Some(url) = platform.env("LIVEKIT_URL") else {
        return Ok(None);
    };
    let need = |name: &str| {
        platform
            .env(name)
            .ok_or_else(|| format!("LiveKit is set up (LIVEKIT_URL) but {name} is missing"))
    };
    let client = Client::new(
        platform.env("LIVEKIT_API_URL").unwrap_or(url),
        need("LIVEKIT_API_KEY")?,
        need("LIVEKIT_API_SECRET")?,
        platform.clock.clone(),
    );
    let media_bucket = platform.env.get("MADOS_MEDIA_BUCKET").cloned().unwrap_or_else(|| {
        let environment = platform.env.get("MADOS_ENVIRONMENT").map_or("local", String::as_str);
        format!("{environment}-media")
    });
    let bucket = platform.env("MADOS_LIVE_RECORDINGS_BUCKET").unwrap_or(&media_bucket);
    Ok(Some(LiveKitRooms {
        client,
        empty_timeout_seconds: 300,
        finish_within_ms: 60_000,
        recordings: Some(Recordings {
            bucket: bucket.to_owned(),
            prefix: platform.env("MADOS_LIVE_RECORDINGS_PREFIX").unwrap_or("live-recordings").to_owned(),
            credentials: platform.env("LIVEKIT_EGRESS_GCP_CREDENTIALS").map(str::to_owned),
            read: recording_reader(&platform.env, &media_bucket, bucket),
        }),
    }))
}

pub fn module() -> Module {
    Module::new("rooms").at_start("livekit", |platform| async move {
        #[cfg(feature = "harness")]
        if let Some(bridge) = madops_base::harness::bridge(&platform.seams).filter(|_| platform.env("LIVEKIT_URL").is_none()) {
            use madops_base::seams::rooms::{bridged::BridgedRooms, live_rooms};
            if live_rooms(&platform.seams).is_none() {
                put_live_rooms(&platform.seams, Arc::new(BridgedRooms::new(bridge, false)));
            }
            return Ok(());
        }
        if let Some(rooms) = meeting_rooms_from_env(&platform).map_err(Error::other)? {
            put_live_rooms(&platform.seams, Arc::new(rooms));
        }
        Ok(())
    })
}
