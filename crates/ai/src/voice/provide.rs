// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::{Arc, LazyLock};

use madops_base::Platform;
use madops_base::seams::declared::ai::{SipLogin, SipLogins, put_sip_logins, room_sip_login};
use madops_base::seams::declared::relay::add_relay_event_receiver;
use regex::Regex;

use crate::voice::relay::{RelayRooms, RoomsEvents, rooms_secret};

static SIP_ROOM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^sip:([^@;]+)@").expect("pattern"));

use super::livekit::LiveKit;

struct RoomLogins {
    live: Option<Arc<LiveKit>>,
    rooms: RelayRooms,
    key: [u8; 32],
}

impl SipLogins for RoomLogins {
    fn login(&self, address: &str) -> Option<SipLogin> {
        let room = SIP_ROOM.captures(address)?.get(1)?.as_str();
        let sip = self
            .live
            .as_ref()
            .map_or_else(|| self.rooms.sip_address(room), |live| live.sip_address(room));
        if sip == address { room_sip_login(&self.key, room) } else { None }
    }
}

pub fn provide(platform: &Platform) {
    let (Ok(secret), Ok(key)) = (rooms_secret(platform), platform.key("room-sip-logins")) else {
        return;
    };
    add_relay_event_receiver(
        &platform.seams,
        Arc::new(RoomsEvents {
            platform: platform.clone(),
            secret: secret.clone(),
        }),
    );
    #[cfg(feature = "harness")]
    if madops_base::harness::bridge(&platform.seams).is_some() {
        return;
    }
    put_sip_logins(
        &platform.seams,
        Arc::new(RoomLogins {
            live: platform.seams.find::<LiveKit>(),
            rooms: RelayRooms::new(platform.clone(), secret),
            key,
        }),
    );
}
