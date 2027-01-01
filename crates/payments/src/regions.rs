// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::shared::js::{to_lower, trim};

const CODES: &str = "alabama al|alaska ak|arizona az|arkansas ar|california ca|colorado co|connecticut ct|delaware de|district of columbia dc|florida fl|georgia ga|hawaii hi|idaho id|illinois il|indiana in|iowa ia|kansas ks|kentucky ky|louisiana la|maine me|maryland md|massachusetts ma|michigan mi|minnesota mn|mississippi ms|missouri mo|montana mt|nebraska ne|nevada nv|new hampshire nh|new jersey nj|new mexico nm|new york ny|north carolina nc|north dakota nd|ohio oh|oklahoma ok|oregon or|pennsylvania pa|puerto rico pr|rhode island ri|south carolina sc|south dakota sd|tennessee tn|texas tx|utah ut|vermont vt|virginia va|washington wa|west virginia wv|wisconsin wi|wyoming wy|\
alberta ab|british columbia bc|manitoba mb|new brunswick nb|newfoundland and labrador nl|northwest territories nt|nova scotia ns|nunavut nu|ontario on|prince edward island pe|quebec qc|québec qc|saskatchewan sk|yukon yt|\
australian capital territory act|new south wales nsw|northern territory nt|queensland qld|south australia sa|tasmania tas|victoria vic|western australia wa";

fn key(region: &str) -> String {
    let said = to_lower(trim(region));
    CODES.split('|').filter_map(|line| line.rsplit_once(' ')).find(|(name, _)| *name == said).map_or(said, |(_, code)| code.to_owned())
}

pub fn same_region(a: Option<&str>, b: &str) -> bool {
    a.is_some_and(|a| key(a) == key(b))
}
