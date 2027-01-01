// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub mod apps;
pub mod chains;
pub mod client;
pub mod front_door;
pub mod instances;
pub mod keys;
pub mod lock;
pub mod mcp_clients;
pub mod passthrough;
pub mod passwords;
pub mod sign_in;

pub use client::{Fail, Fetch, FetchError, ZitadelOptions};
pub use keys::{ZitadelKeys, zitadel_keys};
pub use instances::{CALLBACK_PATH, SignInHosts, ZitadelInstances};
pub use mcp_clients::{MCP_PATHS, McpClients, OutsideAnswer, OutsideRead, mcp_server_metadata};
pub use apps::{AppClientSecrets, ZitadelAppClients};
pub use passthrough::{AppAudit, ReuseLine, SIGN_IN_PATHS, SignInPassThrough};
pub use front_door::{McpFrontDoor, McpFrontDoorOptions, mcp_front_door};
pub use passwords::{
    HostPlace, PortalPlace, SignInProof, SocialClient, SocialClients, SocialSetup, ZitadelMemberPasswords, ZitadelPasswords, authenticator_code_matches,
    new_authenticator_secret,
};
pub use sign_in::{ZitadelSignInOptions, ZitadelSignInService, zitadel_sign_in};
