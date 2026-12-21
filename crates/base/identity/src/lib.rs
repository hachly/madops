// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub mod app_clients;
pub mod authenticate;
pub mod crypto;
pub mod ed25519;
pub mod forwarded;
pub mod hosts;
pub mod jwt;
pub mod outside;
pub mod provider;
pub mod request;
pub mod sign_in_lock;
pub mod unassigned_staff;
pub mod zitadel;

pub use app_clients::{AppClientRegistration, AppClientSync, create_app_client_sync};
pub use authenticate::{
    Authenticate, AuthenticateOptions, Authenticated, CREDENTIAL_PREFIXES, Credential, CredentialEnded, CredentialFound, CredentialLookup, FRONT_ACCESS_PREFIX, FrontToken, FrontTokens,
    Grant, GrantLookup, MemberLookup, PORTAL_VISITOR_KINDS, PortalMember, RefusalReason, SCOPED_PREFIX, SUB_ACCOUNT_HEADER, ScopedCredential, ScopedCredentialLookup, ScopedHolder,
    SessionsFrom, SignedIn, VISITOR_SESSION_HEADER, create_authenticate,
};
pub use forwarded::{EdgePlace, ProxyTrust, RequestOrigin, TrustedProxies, edge_place, normalize_host, request_origin, trusted_peer};
pub use hosts::{BrandHost, HostClients, app_hosts_of, portal_hosts_of, provision_brand_host, retire_brand_host};
pub use provider::{
    AppClient, AppClientService, OidcProvider, PROTECTED_RESOURCE_PATHS, PasswordService, SignInError, SignInRefusal, in_email_domains, issued_to, issuer_for_host, normal_email_domain,
    protected_resource_metadata, sign_in_endpoints,
};
pub use request::Request;
pub use sign_in_lock::lock_sign_in;
pub use unassigned_staff::UNASSIGNED_STAFF_BRAND;
pub use zitadel::{ZitadelError, zitadel_keys};
