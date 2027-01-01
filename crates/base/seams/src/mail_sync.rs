// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::Arc;

use indexmap::IndexMap;

use async_trait::async_trait;
use madops_base_core::error::Error;
use madops_base_core::seams::Seams;
use madops_base_shared::email::SenderAuthentication;
use serde::{Deserialize, Serialize};

#[cfg(feature = "harness")]
pub mod bridged;

pub const BACKFILL_DAYS: i64 = 30;
pub const MAILBOX_LOOKUP_WAIT_MS: i64 = 30 * 60_000;
pub const MAILBOX_SEND_TIMEOUT_MS: i64 = 20_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MailboxProvider {
    Gmail,
    Outlook,
    Imap,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OauthMailbox {
    Gmail,
    Outlook,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MailboxCredentials {
    Code {
        code: String,
    },
    #[serde(rename_all = "camelCase")]
    Login {
        host: String,
        port: i64,
        username: String,
        password: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        smtp_host: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        smtp_port: Option<i64>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SignInResult {
    #[serde(rename_all = "camelCase")]
    Signed { ok: monostate::True, address: String, credential_ref: String },
    Refused { ok: monostate::False, reason: String },
}

pub mod monostate {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct True;

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct False;

    impl Serialize for True {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_bool(true)
        }
    }

    impl Serialize for False {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            serializer.serialize_bool(false)
        }
    }

    impl<'de> Deserialize<'de> for True {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            if bool::deserialize(deserializer)? { Ok(True) } else { Err(serde::de::Error::custom("expected true")) }
        }
    }

    impl<'de> Deserialize<'de> for False {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            if bool::deserialize(deserializer)? { Err(serde::de::Error::custom("expected false")) } else { Ok(False) }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MailFolder {
    Inbox,
    Sent,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BounceFailure {
    pub recipient: String,
    pub status: Option<String>,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Bounce {
    pub message_id: String,
    pub failed: Vec<BounceFailure>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncedMail {
    pub id: String,
    pub folder: MailFolder,
    pub from: String,
    pub to: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cc: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bcc: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authentication: Option<SenderAuthentication>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounce: Option<Bounce>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automated: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub personal: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_name: Option<String>,
    pub subject: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none", with = "crate::calendar_providers::optional_null")]
    pub html: Option<Option<String>>,
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_reply_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub references: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ours: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<String>,
}

pub const MOST_MAIL_FILE_BYTES: usize = 50 * 1024 * 1024;

pub struct MailFile {
    pub name: String,
    pub content_type: String,
    pub size: usize,
    pub content: Option<Vec<u8>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChangesRefusal {
    RateLimited,
    Revoked,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Changes {
    Pulled { ok: monostate::True, mail: Vec<SyncedMail>, cursor: String, more: bool, backlog: i64 },
    Refused {
        ok: monostate::False,
        reason: ChangesRefusal,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Answers {
    pub provider_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub references: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MailMedia {
    pub file_name: String,
    pub content_type: String,
    pub content_base64: String,
}

macro_rules! mailbox_send {
    ($name:ident, $map:ident, $other:ident) => {
        #[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "camelCase")]
        pub struct $name {
            #[serde(rename = "ref")]
            pub ref_: String,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub account: Option<String>,
            pub to: String,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub from: Option<String>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub from_name: Option<String>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub subject: Option<String>,
            pub body: String,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub html: Option<String>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub cc: Option<Vec<String>>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub bcc: Option<Vec<String>>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub reply_to: Option<String>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub headers: Option<$map<String, String>>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub media: Option<Vec<MailMedia>>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            pub answers: Option<Answers>,
        }

        impl From<$name> for $other {
            fn from(value: $name) -> Self {
                Self {
                    ref_: value.ref_,
                    account: value.account,
                    to: value.to,
                    from: value.from,
                    from_name: value.from_name,
                    subject: value.subject,
                    body: value.body,
                    html: value.html,
                    cc: value.cc,
                    bcc: value.bcc,
                    reply_to: value.reply_to,
                    headers: value.headers.map(|entries| entries.into_iter().collect()),
                    media: value.media,
                    answers: value.answers,
                }
            }
        }
    };
}

mailbox_send!(MailboxSend, BTreeMap, OrderedMailboxSend);
mailbox_send!(OrderedMailboxSend, IndexMap, MailboxSend);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SendOutcome {
    #[serde(rename_all = "camelCase")]
    Sent { provider_id: String },
    Refused {
        reason: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
    },
    Uncertain,
    NotWritten,
    #[serde(rename_all = "camelCase")]
    Throttled {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retry_after_seconds: Option<i64>,
    },
    #[serde(rename_all = "camelCase")]
    Unavailable {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retry_after_seconds: Option<i64>,
        reason: String,
    },
}

pub type MailboxLookup = crate::engine::LookupResult;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LookupOptions {
    pub attempt_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignInPlace {
    pub account_id: String,
    pub sub_account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspacePlace {
    pub account_id: String,
    pub sub_account_id: String,
    pub user_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceAccess {
    pub user_id: String,
    pub token: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthorizeInput {
    pub state: String,
    pub redirect_uri: String,
}

pub struct MailSendOptions {
    pub may_write: Arc<dyn Fn() -> bool + Send + Sync>,
    pub timeout_ms: i64,
}

#[async_trait]
pub trait MailSync: Send + Sync {
    #[cfg(feature = "harness")]
    fn bind_providers(&self, _providers: bridged::Providers) -> Result<(), Error> {
        Err(Error::other("This mail sync service cannot accept providers."))
    }
    fn name(&self) -> String;
    async fn google_workspace_access(&self, reference: &str, place: &WorkspacePlace, scopes: &[String], force: bool) -> Result<Option<WorkspaceAccess>, Error>;
    async fn sign_in(&self, provider: MailboxProvider, credentials: &MailboxCredentials, place: Option<&SignInPlace>) -> Result<SignInResult, Error>;
    fn authorize_url(&self, provider: OauthMailbox, input: &AuthorizeInput) -> Option<String>;
    fn oauth_client_id(&self, provider: OauthMailbox) -> Option<String>;
    fn oauth_app_name(&self, provider: OauthMailbox) -> Option<String>;
    fn signing_secret(&self, credential_ref: &str) -> String;
    async fn changes(&self, credential_ref: &str, cursor: Option<&str>) -> Result<Changes, Error>;
    async fn files(&self, credential_ref: &str, at: &str) -> Result<Option<Vec<MailFile>>, Error>;
    async fn release(&self, credential_ref: &str) -> Result<(), Error>;
    async fn sync_again(&self, credential_ref: &str) -> Result<(), Error>;
    fn backlog(&self, credential_ref: &str) -> i64;
    async fn reconcile(&self) -> Result<(), Error>;
    async fn receive(&self, request: axum::extract::Request) -> axum::response::Response;
    async fn send(&self, request: &MailboxSend, options: MailSendOptions) -> Result<SendOutcome, Error>;
    async fn send_ordered(&self, request: &OrderedMailboxSend, options: MailSendOptions) -> Result<SendOutcome, Error> {
        self.send(&request.clone().into(), options).await
    }
    async fn lookup(&self, reference: &str, options: Option<LookupOptions>) -> Result<MailboxLookup, Error>;
    fn timeout_ms(&self) -> i64;
    fn retry_without_receipt(&self) -> bool {
        true
    }
    async fn stop(&self) -> Result<(), Error>;
}

pub fn put_mail_sync(seams: &Seams, sync: Arc<dyn MailSync>) {
    seams.put::<dyn MailSync>(sync);
}

pub fn find_mail_sync(seams: &Seams) -> Option<Arc<dyn MailSync>> {
    seams.find::<dyn MailSync>()
}

pub fn mail_sync(seams: &Seams) -> Result<Arc<dyn MailSync>, Error> {
    find_mail_sync(seams).ok_or_else(|| Error::other("No mail sync is registered: the mail-sync crate provides it"))
}
