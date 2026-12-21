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

pub use client::{
    Fail, Fetch, FetchError, INSTANCE_HOST_HEADER, PUBLIC_HOST_HEADER, ReqwestFetch, STARTING_WAIT_MS, ZitadelClient, ZitadelError, ZitadelOptions, instance_host, starting_retry,
    zitadel_client, zitadel_read,
};
pub use keys::{RemoteJwkSet, ZitadelKeys, zitadel_keys};
pub use instances::{CALLBACK_PATH, CLI_REDIRECT, Instances, LOCKOUT_AFTER, MCP_CALLBACK_PATH, PORTAL_PROJECT, STAFF_PROJECT, SignInHosts, ZitadelInstances, zitadel_instances};
pub use lock::SignInLock;
pub use mcp_clients::{MCP_PATHS, MCP_REGISTER_PATH, McpClient, McpClients, OutsideAnswer, OutsideRead, mcp_clients, mcp_server_metadata, redirect_matches};
pub use apps::{AppClientLink, AppClientSecrets, ZitadelAppClients, zitadel_app_clients};
pub use chains::{HANDLE_PREFIX, RefreshChain, RefreshChains, ZitadelRefreshChains, refresh_chains};
pub use passthrough::{AppAudit, ReuseLine, SIGN_IN_PATHS, SignInPassThrough, sign_in_pass_through};
pub use front_door::{FrontBinding, McpFrontDoor, McpFrontDoorOptions, mcp_front_door};
pub use passwords::{
    HostPlace, HostPlaces, LOCKOUT_MS, PortalClients, PortalPlace, SocialClient, SocialClients, SocialSetup, ZitadelMemberPasswords, ZitadelPasswordOptions, ZitadelPasswords, person_id,
    zitadel_member_passwords, zitadel_passwords,
};
pub use sign_in::{ZitadelSignInOptions, ZitadelSignInService, zitadel_sign_in};
