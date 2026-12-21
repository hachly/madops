// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, Mutex};

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use madops_base::Platform;
use madops_base::db::{Db, Param, Row, TxOptions};
use madops_base::error::Error;
use madops_base::ids::{is_uuid, new_id};
use madops_base::js::encode_uri_component;
use madops_base::json::{iso_ms, stringify};
use madops_base::kit::{ProviderConnection, find_provider_connection};
use madops_base::secrets::secrets;
use madops_base::seams::declared::ai::sip_login;
use madops_base::seams::declared::email::{AwsCall, AwsOutcome};
use madops_base::seams::declared::phone::{
    BrandAnswer, BrandAsk, BrandOptions, BundleRequirements, BuyOptions, CallChannel, CallControl, CallRequest, CampaignJoined, Carrier, CarrierRef, CarrierResult, DropRequest, LineLookup, NotDone, NumberQuery,
    OfferedNumber, OnAccount, OpenAccountOptions, OpenedAccount, RequirementsQuery, RestoreOptions, ReviewAnswer, ReviewKind, SenderNameOptions, SoftphoneKey, SoftphoneToken, SoleProprietorConfirms, SubmitOptions,
    UseCase, VerificationCall, VerificationOptions,
};
use madops_base::seams::declared::{Done, Nothing, OrRefused};
use madops_base::tenant::{Principal, PrincipalKind, TenantContext};
use regex::Regex;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::relay_events::{PHONE_RECEIVE, deliver};
use crate::telnyx::{E164, hmac_bytes, transport};

pub(crate) mod events;

static OBJECT_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-zA-Z0-9_:.=+/-]{1,400}$").unwrap_or_else(|e| panic!("{e}")));
static ROOM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^sips?:([A-Za-z0-9_.-]{1,180})@([a-zA-Z0-9.-]+)(?::506[01])?$").unwrap_or_else(|e| panic!("{e}")));
static EMERGENCY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:911|112|999)$").unwrap_or_else(|e| panic!("{e}")));
static DIGITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9*#A-DwW]{1,128}$").unwrap_or_else(|e| panic!("{e}")));

#[derive(Clone, Debug)]
pub struct VoiceLine {
    pub account_id: String,
    pub sub_account_id: String,
    pub number: String,
    pub number_id: String,
    pub ring_seconds: f64,
    pub application_id: String,
    pub organization: String,
    pub api_key: String,
    pub public_key: String,
}

pub struct Located {
    pub own: bool,
    pub line: Option<VoiceLine>,
}

pub struct Receipt {
    pub outcome: String,
    pub provider_ref: Option<String>,
    pub guest_recording_armed: Option<bool>,
}

pub struct Leg {
    pub line: VoiceLine,
    pub reference: String,
    pub call_id: Option<String>,
    pub answered_at: Option<i64>,
    pub voicemail: bool,
}

macro_rules! line_sql {
    ($tail:literal) => {
        concat!(
            "SELECT n.account_id, n.sub_account_id, n.key AS number, n.id AS number_id, n.data->>'ownProviderId' AS own_id
                FROM phone.objects n JOIN platform_objects p ON (p.account_id,p.sub_account_id)=(n.account_id,n.sub_account_id)
                  AND p.id::text=n.data->>'ownProviderId' AND p.kind='own-provider' AND p.data->>'provider'='telnyx'",
            $tail
        )
    };
}

const KEY: &str = "SELECT n.data->>'voiceConnectionId' AS application_id, p.data->>'secretId' AS secret_id, c.data->>'accountSecretId' AS account_secret,
                n.data#>'{routing,ringSeconds}' AS ring_seconds
           FROM phone.objects n JOIN phone.objects c ON (c.account_id,c.sub_account_id)=(n.account_id,n.sub_account_id)
             AND c.kind='own-carrier' AND c.key=n.data->>'ownProviderId'
           JOIN platform_objects p ON (p.account_id,p.sub_account_id)=(n.account_id,n.sub_account_id) AND p.id::text=c.key AND p.kind='own-provider'
          WHERE n.account_id=$1 AND n.sub_account_id=$2 AND n.kind='number' AND n.key=$3 AND c.key=$4 AND n.id=$5
            AND n.deleted_at IS NULL AND n.data->>'status'='active' AND n.data->>'source'='own-provider' AND n.data->'abilities' ? 'voice'
            AND c.deleted_at IS NULL AND c.data->>'status'='connected' AND p.deleted_at IS NULL AND p.data->>'status'='healthy'
            AND p.data->>'kind'='phone' AND p.data->>'provider'='telnyx'";

fn t(value: &str) -> Param {
    Param::Text(value.to_owned())
}

fn opt(value: Option<&str>) -> Param {
    value.map_or(Param::Null, t)
}

pub fn tenant_of(account_id: &str, sub_account_id: &str, principal: &str) -> TenantContext {
    TenantContext::new(account_id.to_owned(), Some(sub_account_id.to_owned()), Principal::new(PrincipalKind::System, principal), 1)
}

pub async fn find_connection(platform: &Platform, provider: &str, reference: &str) -> Result<Option<ProviderConnection>, Error> {
    let (provider, reference) = (provider.to_owned(), reference.to_owned());
    platform.database.system(move |db| async move { find_provider_connection(&db, &provider, &reference).await }).await
}

#[derive(Clone)]
pub struct Store {
    pub platform: Platform,
}

impl Store {
    async fn query(&self, sql: &'static str, params: Vec<Param>) -> Result<Vec<Row>, Error> {
        self.platform.database.system(move |db: Db| async move { db.query(sql, &params).await.map_err(Error::from) }).await
    }

    async fn execute(&self, sql: &'static str, params: Vec<Param>) -> Result<u64, Error> {
        self.platform.database.system(move |db: Db| async move { db.execute(sql, &params).await.map_err(Error::from) }).await
    }

    async fn key(&self, row: &Row) -> Result<Option<VoiceLine>, Error> {
        let (account_id, sub_account_id) = (row.string("account_id"), row.string("sub_account_id"));
        let (number, number_id, own_id) = (row.string("number"), row.string("number_id"), row.str("own_id"));
        let tenant = tenant_of(&account_id, &sub_account_id, "carrier");
        let (a, s, n, ni) = (account_id.clone(), sub_account_id.clone(), number.clone(), number_id.clone());
        self.platform
            .database
            .with_tenant(&tenant, &TxOptions::default(), move |db| async move {
                let rows = db.query(KEY, &[t(&a), t(&s), t(&n), opt(own_id.as_deref()), t(&ni)]).await?;
                let Some(current) = rows.first() else { return Ok(None) };
                let (Some(secret_id), Some(account_secret), Some(application_id)) = (current.str("secret_id"), current.str("account_secret"), current.str("application_id")) else { return Ok(None) };
                if secret_id.is_empty() || account_secret.is_empty() || application_id.is_empty() {
                    return Ok(None);
                }
                let raw = secrets::get(&db, &secret_id, "platform.own-provider-keys").await?;
                let organization = secrets::get(&db, &account_secret, "phone.own-carrier-account").await?;
                let credentials: Map<String, Value> = match raw {
                    Some(raw) => serde_json::from_str::<Value>(&raw)?.as_object().cloned().unwrap_or_default(),
                    None => Map::new(),
                };
                let Some(organization) = organization.filter(|o| !o.is_empty()) else { return Ok(None) };
                let (Some(Value::String(api_key)), Some(Value::String(public_key))) = (credentials.get("apiKey"), credentials.get("publicKey")) else { return Ok(None) };
                if credentials.get("voiceApplicationId") != Some(&json!(application_id)) {
                    return Ok(None);
                }
                Ok(Some(VoiceLine {
                    account_id: a,
                    sub_account_id: s,
                    number: n,
                    number_id: ni,
                    ring_seconds: current.value("ring_seconds").as_f64().unwrap_or(20.0),
                    application_id,
                    organization,
                    api_key: api_key.clone(),
                    public_key: public_key.clone(),
                }))
            })
            .await
    }

    async fn locate(&self, rows: Vec<Row>) -> Result<Located, Error> {
        match rows.as_slice() {
            [row] => Ok(Located { own: true, line: self.key(row).await? }),
            _ => Ok(Located { own: !rows.is_empty(), line: None }),
        }
    }

    pub async fn command_receipt(&self, line: &VoiceLine, id: &str) -> Result<Option<Receipt>, Error> {
        let rows = self.query("SELECT outcome,provider_ref,guest_recording_armed FROM phone.telnyx_commands WHERE account_id=$1 AND sub_account_id=$2 AND id=$3", vec![t(&line.account_id), t(&line.sub_account_id), t(id)]).await?;
        Ok(rows.first().map(|r| Receipt { outcome: r.string("outcome"), provider_ref: r.str("provider_ref"), guest_recording_armed: r.bool("guest_recording_armed") }))
    }

    pub async fn by_call(&self, call_id: &str) -> Result<Located, Error> {
        if !is_uuid(call_id) {
            return Ok(Located { own: false, line: None });
        }
        const SQL: &str = line_sql!(" JOIN phone.objects m ON (m.account_id,m.sub_account_id)=(n.account_id,n.sub_account_id)
                  AND m.kind='call' AND m.data->>'channelAccountId'=n.id::text
          WHERE n.kind='number' AND m.id=$1 AND m.deleted_at IS NULL LIMIT 2");
        let rows = self.query(SQL, vec![t(call_id)]).await?;
        self.locate(rows).await
    }

    pub async fn by_number(&self, number: &str, application_id: Option<&str>) -> Result<Located, Error> {
        const SQL: &str = line_sql!(" WHERE n.kind='number' AND n.key=$1 AND n.deleted_at IS NULL
            AND ($2::text IS NULL OR (n.data->>'voiceConnectionId'=$2 AND n.data->>'status'='active'))
          ORDER BY (n.data->>'status'='active') DESC LIMIT 2");
        let rows = self.query(SQL, vec![t(number), opt(application_id)]).await?;
        self.locate(rows).await
    }

    pub async fn by_ref(&self, reference: &str) -> Result<Option<VoiceLine>, Error> {
        const SQL: &str = line_sql!(" JOIN phone.objects m ON (m.account_id,m.sub_account_id)=(n.account_id,n.sub_account_id)
                  AND m.kind='call' AND m.data->>'channelAccountId'=n.id::text
          WHERE n.kind='number' AND m.deleted_at IS NULL AND $1 IN (m.data->>'carrierRef', m.data->>'personRef', m.data->>'contactRef') LIMIT 2");
        let rows = self.query(SQL, vec![t(reference)]).await?;
        Ok(self.locate(rows).await?.line)
    }

    pub async fn by_leg(&self, application_id: &str, leg_id: &str) -> Result<Option<Leg>, Error> {
        const SQL: &str = "SELECT l.control_ref,l.call_id,l.answered_at,l.voicemail,x.* FROM phone.telnyx_call_legs l JOIN LATERAL
          (SELECT n.account_id, n.sub_account_id, n.key AS number, n.id AS number_id, n.data->>'ownProviderId' AS own_id
                FROM phone.objects n JOIN platform_objects p ON (p.account_id,p.sub_account_id)=(n.account_id,n.sub_account_id)
                  AND p.id::text=n.data->>'ownProviderId' AND p.kind='own-provider' AND p.data->>'provider'='telnyx' WHERE n.kind='number' AND n.account_id=l.account_id AND n.sub_account_id=l.sub_account_id AND n.id=l.number_id) x ON true
          WHERE l.application_id=$1 AND l.leg_id=$2";
        let rows = self.query(SQL, vec![t(application_id), t(leg_id)]).await?;
        let Some(row) = rows.first() else { return Ok(None) };
        let line = self.key(row).await?;
        Ok(line.filter(|l| l.application_id == application_id).map(|line| Leg {
            line,
            reference: row.string("control_ref"),
            call_id: row.str("call_id"),
            answered_at: row.ms("answered_at"),
            voicemail: row.bool("voicemail").unwrap_or(false),
        }))
    }

    async fn original_leg(&self, line: &VoiceLine, call_id: &str, reference: &str) -> Result<Option<String>, Error> {
        const SQL: &str = "SELECT l.leg_id FROM phone.telnyx_call_legs l JOIN phone.objects c
           ON (c.account_id,c.sub_account_id,c.id)=(l.account_id,l.sub_account_id,l.call_id)
         WHERE l.account_id=$1 AND l.sub_account_id=$2 AND l.application_id=$3 AND l.number_id=$4
           AND l.call_id=$5 AND l.control_ref=$6 AND c.kind='call' AND c.deleted_at IS NULL
           AND c.data->>'direction'='inbound' AND c.data->>'carrierRef'=$6 AND c.data->>'endedAt' IS NULL LIMIT 2";
        let rows = self.query(SQL, vec![t(&line.account_id), t(&line.sub_account_id), t(&line.application_id), t(&line.number_id), t(call_id), t(reference)]).await?;
        Ok(match rows.as_slice() {
            [row] => row.str("leg_id"),
            _ => None,
        })
    }

    pub async fn bind_leg(&self, line: &VoiceLine, leg_id: &str, reference: &str, call_id: Option<&str>, answered_at: Option<&str>, voicemail: bool) -> Result<bool, Error> {
        const SQL: &str = "INSERT INTO phone.telnyx_call_legs(account_id,sub_account_id,application_id,leg_id,number_id,control_ref,call_id,answered_at,voicemail)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)
         ON CONFLICT (application_id,leg_id) DO UPDATE SET call_id=coalesce(phone.telnyx_call_legs.call_id,excluded.call_id),
           answered_at=coalesce(phone.telnyx_call_legs.answered_at,excluded.answered_at),
           voicemail=phone.telnyx_call_legs.voicemail OR excluded.voicemail
         WHERE (phone.telnyx_call_legs.account_id,phone.telnyx_call_legs.sub_account_id,phone.telnyx_call_legs.number_id,phone.telnyx_call_legs.control_ref)
             =(excluded.account_id,excluded.sub_account_id,excluded.number_id,excluded.control_ref)
           AND (excluded.call_id IS NULL OR phone.telnyx_call_legs.call_id IS NULL OR phone.telnyx_call_legs.call_id=excluded.call_id)";
        let params = vec![
            t(&line.account_id),
            t(&line.sub_account_id),
            t(&line.application_id),
            t(leg_id),
            t(&line.number_id),
            t(reference),
            opt(call_id),
            opt(answered_at),
            t(if voicemail { "true" } else { "false" }),
        ];
        Ok(self.execute(SQL, params).await? == 1)
    }

    pub async fn call_state(&self, line: &VoiceLine, call_id: &str) -> Result<Option<Value>, Error> {
        if !is_uuid(call_id) {
            return Ok(None);
        }
        let rows = self
            .query(
                "SELECT data FROM phone.objects WHERE account_id=$1 AND sub_account_id=$2 AND id=$3 AND kind='call'
           AND data->>'channelAccountId'=$4 AND deleted_at IS NULL",
                vec![t(&line.account_id), t(&line.sub_account_id), t(call_id), t(&line.number_id)],
            )
            .await?;
        Ok(rows.first().map(|r| r.value("data")))
    }

    async fn pending_redirect(&self, line: &VoiceLine, reference: &str, instructions: &str) -> Result<Option<Map<String, Value>>, Error> {
        const SQL: &str = "SELECT c.id AS call_id, l.leg_id, c.data->>'from' AS caller, (c.data->>'menuRevision')::int AS menu_revision, c.data->'instruction' AS routing
           FROM phone.objects c JOIN phone.telnyx_call_legs l ON (l.account_id,l.sub_account_id,l.call_id)=(c.account_id,c.sub_account_id,c.id)
          WHERE c.account_id=$1 AND c.sub_account_id=$2 AND c.kind='call' AND c.deleted_at IS NULL
            AND c.data->>'direction'='inbound' AND c.data->>'endedAt' IS NULL AND c.data->>'redirect'=$3
            AND c.data->>'redirectFromMenu'='true'
            AND c.data->>'carrierRef'=$4 AND l.control_ref=$4 AND c.data->>'channelAccountId'=$5 AND l.number_id=$5::uuid
            AND l.application_id=$6 LIMIT 2";
        let rows = self.query(SQL, vec![t(&line.account_id), t(&line.sub_account_id), t(instructions), t(reference), t(&line.number_id), t(&line.application_id)]).await?;
        Ok(match rows.as_slice() {
            [row] => row.to_json().as_object().cloned(),
            _ => None,
        })
    }

    async fn request_inbound_recording_stop(&self, line: &VoiceLine, reference: &str) -> Result<Option<(String, bool)>, Error> {
        const SQL: &str = "UPDATE phone.telnyx_call_legs l SET recording_stop_requested=true FROM phone.objects c
          WHERE l.account_id=$1 AND l.sub_account_id=$2 AND l.application_id=$3 AND l.number_id=$4 AND l.control_ref=$5
            AND (c.account_id,c.sub_account_id,c.id)=(l.account_id,l.sub_account_id,l.call_id)
            AND c.kind='call' AND c.deleted_at IS NULL AND c.data->>'direction'='inbound' AND c.data->>'carrierRef'=$5
          RETURNING c.id AS call_id, l.voicemail";
        let rows = self.query(SQL, vec![t(&line.account_id), t(&line.sub_account_id), t(&line.application_id), t(&line.number_id), t(reference)]).await?;
        Ok(rows.first().map(|r| (r.string("call_id"), r.bool("voicemail").unwrap_or(false))))
    }

    async fn leg_allows_recording(&self, line: &VoiceLine, reference: &str, leg_id: &str, call_id: &str) -> Result<bool, Error> {
        const SQL: &str = "SELECT 1 FROM phone.telnyx_call_legs l JOIN phone.objects c
                ON (c.account_id,c.sub_account_id,c.id)=(l.account_id,l.sub_account_id,l.call_id)
          WHERE l.account_id=$1 AND l.sub_account_id=$2 AND l.application_id=$3 AND l.number_id=$4
            AND l.control_ref=$5 AND l.leg_id=$6 AND l.call_id=$7 AND NOT l.recording_stop_requested AND NOT l.voicemail
            AND c.kind='call' AND c.deleted_at IS NULL AND c.data->>'recordingStoppedAt' IS NULL";
        let rows = self.query(SQL, vec![t(&line.account_id), t(&line.sub_account_id), t(&line.application_id), t(&line.number_id), t(reference), t(leg_id), t(call_id)]).await?;
        Ok(rows.len() == 1)
    }

    async fn arm_guest_recording(&self, line: &VoiceLine, room_ref: &str) -> Result<bool, Error> {
        const SQL: &str = "UPDATE phone.telnyx_commands SET guest_recording_armed=true
          WHERE account_id=$1 AND sub_account_id=$2 AND provider_ref=$3 AND outcome='sent' AND NOT recording_stop_requested";
        Ok(self.execute(SQL, vec![t(&line.account_id), t(&line.sub_account_id), t(room_ref)]).await? == 1)
    }

    async fn room_recording_stop_requested(&self, line: &VoiceLine, room_ref: &str) -> Result<bool, Error> {
        const SQL: &str = "SELECT 1 FROM phone.telnyx_commands WHERE account_id=$1 AND sub_account_id=$2 AND provider_ref=$3 AND recording_stop_requested";
        Ok(self.query(SQL, vec![t(&line.account_id), t(&line.sub_account_id), t(room_ref)]).await?.len() == 1)
    }

    async fn request_room_recording_stop(&self, line: &VoiceLine, room_ref: &str) -> Result<Option<(String, Option<String>, bool)>, Error> {
        const SQL: &str = "UPDATE phone.telnyx_commands r SET recording_stop_requested=true FROM phone.objects c
          WHERE r.account_id=$1 AND r.sub_account_id=$2 AND r.provider_ref=$3 AND r.outcome='sent'
            AND (c.account_id,c.sub_account_id)=(r.account_id,r.sub_account_id)
            AND c.kind='call' AND c.deleted_at IS NULL AND c.data->>'carrierRef'=$3
            AND c.data->>'channelAccountId'=$4 AND c.data->>'roomFirst'='true'
          RETURNING c.id AS call_id, c.data->>'personRef' AS person_ref, (r.guest_recording_armed IS TRUE) AS armed";
        let rows = self.query(SQL, vec![t(&line.account_id), t(&line.sub_account_id), t(room_ref), t(&line.number_id)]).await?;
        Ok(rows.first().map(|r| (r.string("call_id"), r.str("person_ref"), r.bool("armed").unwrap_or(false))))
    }

    async fn claim(&self, line: &VoiceLine, id: &str, guest_recording: Option<bool>) -> Result<Option<Receipt>, Error> {
        let rows = self
            .query(
                "INSERT INTO phone.telnyx_commands(account_id,sub_account_id,id,guest_recording_armed) VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING RETURNING id",
                vec![t(&line.account_id), t(&line.sub_account_id), t(id), guest_recording.map_or(Param::Null, |g| t(if g { "true" } else { "false" }))],
            )
            .await?;
        if !rows.is_empty() {
            return Ok(None);
        }
        let old = self.command_receipt(line, id).await?;
        Ok(Some(Receipt { outcome: old.as_ref().map_or_else(|| "pending".to_owned(), |o| o.outcome.clone()), provider_ref: old.and_then(|o| o.provider_ref), guest_recording_armed: None }))
    }

    async fn settled(&self, line: &VoiceLine, id: &str, outcome: &str, reference: Option<&str>) -> Result<(), Error> {
        self.execute(
            "UPDATE phone.telnyx_commands SET outcome=$4, provider_ref=$5 WHERE account_id=$1 AND sub_account_id=$2 AND id=$3 AND outcome='pending'",
            vec![t(&line.account_id), t(&line.sub_account_id), t(id), t(outcome), opt(reference)],
        )
        .await
        .map(|_| ())
    }

    async fn not_written(&self, line: &VoiceLine, id: &str) -> Result<(), Error> {
        self.execute("DELETE FROM phone.telnyx_commands WHERE account_id=$1 AND sub_account_id=$2 AND id=$3 AND outcome='pending'", vec![t(&line.account_id), t(&line.sub_account_id), t(id)]).await.map(|_| ())
    }
}

pub fn voice_ref(id: &str) -> String {
    format!("telnyx:{id}")
}

pub fn native_id(reference: &str) -> Option<String> {
    reference.strip_prefix("telnyx:").filter(|id| OBJECT_ID.is_match(id)).map(str::to_owned)
}

fn unavailable(reason: &str) -> CarrierResult {
    Done::Not(NotDone::new(reason))
}

fn uncertain() -> CarrierResult {
    Done::Not(NotDone { unknown: Some(true), ..NotDone::new("Telnyx may have accepted the call command. It will not be sent again.") })
}

fn sent(reference: &str) -> CarrierResult {
    Done::Ok(CarrierRef { reference: reference.to_owned() })
}

fn controlled(answer: CarrierResult) -> Done<Nothing, NotDone> {
    match answer {
        Done::Ok(_) => Done::Ok(Nothing {}),
        Done::Not(not) => Done::Not(not),
    }
}

fn id_of(parts: &[&str]) -> String {
    let mut bytes = Sha256::digest(stringify(&json!(parts)).as_bytes()).to_vec();
    bytes[6] = (bytes[6] & 15) | 80;
    bytes[8] = (bytes[8] & 63) | 128;
    let hex: String = bytes[..16].iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reporter {
    PhoneTool,
    SignedCallback,
}

#[derive(Default)]
struct Send {
    expects_ref: bool,
    reporter: Option<Reporter>,
    guest_recording: Option<bool>,
    may_start: Option<(String, String, String)>,
}

#[derive(Clone)]
pub struct Voice {
    pub platform: Platform,
    pub store: Store,
}

impl Voice {
    pub fn new(platform: &Platform) -> Self {
        Self { platform: platform.clone(), store: Store { platform: platform.clone() } }
    }

    fn webhook(&self) -> Result<String, Error> {
        Ok(format!("{}/telnyx/voice", self.platform.settings()?.hook_base.trim_end_matches('/')))
    }

    fn sip_domain(&self) -> Option<String> {
        self.platform.env("LIVEKIT_SIP_DOMAIN").filter(|d| !d.is_empty()).map(str::to_owned)
    }

    pub fn pack(&self, state: &Map<String, Value>) -> Result<String, Error> {
        let text = stringify(&Value::Object(state.clone()));
        let sig = URL_SAFE_NO_PAD.encode(hmac_bytes(&self.platform.key("telnyx-native-voice")?, &text));
        Ok(STANDARD.encode(stringify(&json!([text, sig]))))
    }

    pub fn unpack(&self, encoded: &str) -> Option<Map<String, Value>> {
        if encoded.is_empty() || encoded.encode_utf16().count() > 6_000 {
            return None;
        }
        let decoded = String::from_utf8_lossy(&madops_base::js::node_base64(encoded)).into_owned();
        let pair: Vec<Value> = serde_json::from_str(&decoded).ok()?;
        let (Some(Value::String(text)), Some(Value::String(sig))) = (pair.first(), pair.get(1)) else { return None };
        let actual = madops_base::js::node_base64(sig);
        let expected = hmac_bytes(&self.platform.key("telnyx-native-voice").ok()?, text);
        if actual.len() != expected.len() || actual.iter().zip(&expected).fold(0u8, |acc, (a, b)| acc | (a ^ b)) != 0 {
            return None;
        }
        serde_json::from_str::<Value>(text).ok()?.as_object().cloned()
    }

    pub fn room_address(&self, address: &str) -> bool {
        let Some(parts) = ROOM.captures(address) else { return false };
        match (parts.get(2), self.sip_domain()) {
            (Some(host), Some(domain)) => host.as_str().to_lowercase() == domain.to_lowercase(),
            _ => false,
        }
    }

    pub fn room_auth(&self, address: &str) -> Map<String, Value> {
        let mut out = Map::new();
        if self.room_address(address)
            && let Some(login) = sip_login(&self.platform.seams, address)
        {
            out.insert("sip_auth_username".into(), json!(login.username));
            out.insert("sip_auth_password".into(), json!(login.password));
        }
        out
    }

    fn receipt_id(line: &VoiceLine, operation: &str) -> String {
        id_of(&[&line.sub_account_id, &line.application_id, operation])
    }

    async fn credentials_refused(&self, line: &VoiceLine, command_id: &str) -> Result<(), Error> {
        let Some(owner) = find_connection(&self.platform, "telnyx", &line.organization).await? else { return Ok(()) };
        let Some(secret) = owner.secrets.first().filter(|_| owner.account_id == line.account_id && owner.sub_account_id.as_deref() == Some(line.sub_account_id.as_str())) else { return Ok(()) };
        let payload = stringify(&json!({ "id": format!("telnyx:credentials-refused:{command_id}"), "type": "credentials-refused", "data": { "numberId": line.number_id } }));
        let signature: String = hmac_bytes(secret.as_bytes(), &payload).iter().map(|b| format!("{b:02x}")).collect();
        let answer = deliver(&self.platform, PHONE_RECEIVE, &stringify(&json!({ "provider": "telnyx", "connection": line.organization, "payload": payload, "signature": signature }))).await;
        if !answer.status().is_success() {
            return Err(Error::other(format!("The Telnyx credential-health notification was refused (HTTP {}).", answer.status().as_u16())));
        }
        Ok(())
    }

    async fn command(&self, line: &VoiceLine, path: &str, payload: Map<String, Value>, operation: &str, send: Send) -> Result<CarrierResult, Error> {
        let id = Self::receipt_id(line, operation);
        if let Some(claim) = self.store.claim(line, &id, send.guest_recording).await? {
            if claim.outcome == "sent" && (!send.expects_ref || claim.provider_ref.as_deref().is_some_and(|r| !r.is_empty())) {
                return Ok(sent(claim.provider_ref.as_deref().unwrap_or("")));
            }
            return Ok(if claim.outcome == "refused" { unavailable("Telnyx refused this call command.") } else { uncertain() });
        }
        if let Some((reference, leg_id, call_id)) = &send.may_start
            && !self.store.leg_allows_recording(line, reference, leg_id, call_id).await?
        {
            self.store.not_written(line, &id).await?;
            return Ok(sent(""));
        }
        let mut body = payload;
        body.insert("command_id".into(), json!(id));
        let mut headers = BTreeMap::new();
        headers.insert("authorization".to_owned(), format!("Bearer {}", line.api_key));
        headers.insert("content-type".to_owned(), "application/json".to_owned());
        let call = AwsCall { host: "api.telnyx.com".into(), method: "POST".into(), path: format!("/v2{path}"), headers, body: stringify(&Value::Object(body)).into_bytes(), timeout_ms: 10_000, may_write: None };
        let answer = transport(&self.platform).send(call).await;
        let answer = match answer {
            AwsOutcome::Answered(a) if a.status == 429 => None,
            AwsOutcome::NotWritten => None,
            AwsOutcome::Uncertain => return Ok(uncertain()),
            AwsOutcome::Answered(a) => Some(a),
        };
        let Some(answer) = answer else {
            self.store.not_written(line, &id).await?;
            return Ok(Done::Not(NotDone { retryable: Some(true), ..NotDone::new("Telnyx did not accept this call command. Try again shortly.") }));
        };
        if answer.status >= 500 || answer.status == 408 {
            return Ok(uncertain());
        }
        if !(200..300).contains(&answer.status) {
            self.store.settled(line, &id, "refused", None).await?;
            let refusal = NotDone::new(format!("Telnyx refused this call command (HTTP {}). Check the application and account permissions.", answer.status));
            if answer.status == 401 || answer.status == 403 {
                if send.reporter == Some(Reporter::PhoneTool) {
                    return Ok(Done::Not(NotDone { credentials_refused: Some(true), ..refusal }));
                }
                if let Err(error) = self.credentials_refused(line, &id).await {
                    eprintln!("{}", json!({ "level": "ERROR", "message": "telnyx.voice", "error": error.to_string() }));
                }
            }
            return Ok(Done::Not(refusal));
        }
        let mut reference: Option<String> = None;
        if send.expects_ref {
            let value = serde_json::from_str::<Value>(&answer.body).ok().and_then(|v| v.get("data").and_then(|d| d.get("call_control_id")).cloned());
            match value {
                Some(Value::String(id)) if OBJECT_ID.is_match(&id) => reference = Some(voice_ref(&id)),
                _ => return Ok(uncertain()),
            }
        }
        self.store.settled(line, &id, "sent", reference.as_deref()).await?;
        Ok(sent(reference.as_deref().unwrap_or("")))
    }

    pub async fn act(&self, line: &VoiceLine, reference: &str, action: &str, data: Map<String, Value>, operation: &str) -> Result<CarrierResult, Error> {
        match native_id(reference) {
            Some(id) => self.command(line, &format!("/calls/{}/actions/{action}", encode_uri_component(&id)), data, operation, Send::default()).await,
            None => Ok(unavailable("This call has no Telnyx reference.")),
        }
    }

    async fn dial(&self, line: &VoiceLine, call: &CallRequest, reporter: Reporter) -> Result<CarrierResult, Error> {
        let call_id = call.call_id.clone().unwrap_or_default();
        if call_id.is_empty() || !is_uuid(&call_id) || call.account.as_deref() != Some(line.organization.as_str()) || line.number != *call.via.as_ref().unwrap_or(&call.from) {
            return Ok(unavailable("This call does not belong to the connected Telnyx number."));
        }
        if call.emergency || EMERGENCY.is_match(&call.to) {
            return Ok(unavailable("Emergency calls require an emergency-enabled carrier softphone."));
        }
        if call.channel == Some(CallChannel::Whatsapp) || call.ring_user.as_deref().is_some_and(|u| !u.is_empty()) || !E164.is_match(&call.to) || !E164.is_match(&call.from) {
            return Ok(unavailable("This Telnyx application serves phone destinations and configured voice rooms. A browser call requires a supported carrier softphone."));
        }
        if self.sip_domain().is_none() {
            return Ok(unavailable("Configure the voice-room SIP domain before placing a server call with this Telnyx application."));
        }
        if call.room.as_ref().is_some_and(|room| !self.room_address(&room.address)) {
            return Ok(unavailable("The call\u{2019}s voice room is outside this install\u{2019}s configured SIP domain."));
        }
        if call.room.is_none() && call.notice {
            return Ok(unavailable("A Telnyx call with a notice needs a voice room to play it before connecting the person."));
        }
        let later = call.detect_machine_later == Some(true);
        let machine = if later { "greeting" } else if call.detect_machine == Some(true) { "answer" } else { "off" };
        let state = json!({
            "application": line.application_id, "number": line.number, "callId": call_id, "callerId": call.from, "target": call.to,
            "stage": if call.room.is_some() { "room" } else { "direct" }, "ringSeconds": call.room.as_ref().map_or(30.0, |r| r.ring_seconds),
            "record": call.record, "machine": machine,
        });
        let mut data = Map::new();
        data.insert("connection_id".into(), json!(line.application_id));
        data.insert("from".into(), json!(if call.room.is_some() { &line.number } else { &call.from }));
        data.insert("to".into(), json!(call.room.as_ref().map_or(&call.to, |r| &r.address)));
        data.insert("webhook_url".into(), json!(self.webhook()?));
        data.insert("webhook_url_method".into(), json!("POST"));
        data.insert("client_state".into(), json!(self.pack(state.as_object().unwrap_or(&Map::new()))?));
        data.insert("retry_on_timeout".into(), json!(false));
        if let Some(name) = call.caller_name.as_deref().filter(|n| !n.is_empty()) {
            data.insert("from_display_name".into(), json!(name));
        }
        match &call.room {
            Some(room) => {
                data.insert("timeout_secs".into(), json!(15));
                data.extend(self.room_auth(&room.address));
            }
            None => {
                if call.record {
                    data.insert("record".into(), json!("record-from-answer"));
                    data.insert("record_channels".into(), json!("dual"));
                }
                if call.detect_machine == Some(true) || later {
                    data.insert("answering_machine_detection".into(), json!(if later { "greeting_end" } else { "detect" }));
                }
            }
        }
        let operation = match &call.room {
            Some(room) => format!("open-room:{}:{}", room.address, call.to),
            None => format!("dial:{call_id}"),
        };
        self.command(line, "/calls", data, &operation, Send { expects_ref: true, reporter: Some(reporter), ..Send::default() }).await
    }

    async fn after_room(&self, line: &VoiceLine, state: &Map<String, Value>, room_ref: &str) -> Result<CarrierResult, Error> {
        let Some(room) = native_id(room_ref) else { return Ok(unavailable("The voice room cannot bridge this call.")) };
        let target = crate::telnyx::field(state, "target");
        if state.get("stage").and_then(Value::as_str) != Some("room") || !E164.is_match(&target) {
            return Ok(unavailable("The voice room cannot bridge this call."));
        }
        let record = state.get("record").is_some_and(madops_base::js::truthy) && self.store.arm_guest_recording(line, room_ref).await?;
        let mut guest = state.clone();
        guest.insert("record".into(), json!(record));
        guest.insert("stage".into(), json!("person"));
        guest.insert("parent".into(), json!(room_ref));
        let mut data = Map::new();
        data.insert("connection_id".into(), json!(line.application_id));
        data.insert("from".into(), json!(state.get("callerId")));
        data.insert("to".into(), json!(target));
        data.insert("link_to".into(), json!(room));
        data.insert("bridge_intent".into(), json!(true));
        data.insert("bridge_on_answer".into(), json!(true));
        data.insert("prevent_double_bridge".into(), json!(true));
        if state.get("machine").and_then(Value::as_str) == Some("greeting") {
            data.insert("answering_machine_detection".into(), json!("greeting_end"));
        }
        let ring = state.get("ringSeconds").and_then(Value::as_f64).map(|n| n.clamp(5.0, 120.0));
        data.insert("timeout_secs".into(), json!(ring));
        data.insert("webhook_url".into(), json!(self.webhook()?));
        data.insert("webhook_url_method".into(), json!("POST"));
        data.insert("retry_on_timeout".into(), json!(false));
        data.insert("client_state".into(), json!(self.pack(&guest)?));
        if record {
            data.insert("record".into(), json!("record-from-answer"));
            data.insert("record_channels".into(), json!("dual"));
        }
        let op = format!("person-after-room:{}", crate::telnyx::field(state, "callId"));
        let send = Send { expects_ref: true, guest_recording: Some(record), ..Send::default() };
        let result = self.command(line, "/calls", data, &op, send).await?;
        if record && let Done::Ok(guest) = &result && self.store.room_recording_stop_requested(line, room_ref).await? {
            self.stop_guest_recording(line, &guest.reference, false).await?;
        }
        Ok(result)
    }

    async fn stop_guest_recording(&self, line: &VoiceLine, reference: &str, person_answered: bool) -> Result<CarrierResult, Error> {
        let operation = format!("{reference}:stop-recording");
        let first = if person_answered { self.store.command_receipt(line, &Self::receipt_id(line, &operation)).await? } else { None };
        let operation = if first.is_some_and(|f| f.outcome != "sent") { format!("{operation}:answered") } else { operation };
        self.act(line, reference, "record_stop", Map::new(), &operation).await
    }

    async fn stop_recording(&self, line: &VoiceLine, reference: &str) -> Result<CarrierResult, Error> {
        let Some((call_id, person_ref, armed)) = self.store.request_room_recording_stop(line, reference).await? else {
            if let Some((call_id, voicemail)) = self.store.request_inbound_recording_stop(line, reference).await?
                && !voicemail
            {
                let started = self.store.command_receipt(line, &Self::receipt_id(line, &format!("record:{call_id}"))).await?;
                match started.as_ref().map(|s| s.outcome.as_str()) {
                    None | Some("refused") => return Ok(sent("")),
                    Some("pending") => return Ok(unavailable("The carrier is still confirming the recording start. Your stop was requested. Try again to confirm it.")),
                    _ => {}
                }
            }
            return self.stop_guest_recording(line, reference, false).await;
        };
        let dial = self.store.command_receipt(line, &Self::receipt_id(line, &format!("person-after-room:{call_id}"))).await?;
        if dial.as_ref().is_some_and(|d| d.guest_recording_armed == Some(false)) {
            return Ok(sent(""));
        }
        let guest = person_ref.clone().or_else(|| dial.as_ref().and_then(|d| d.provider_ref.clone()));
        if let Some(guest) = guest.filter(|g| !g.is_empty()) {
            return self.stop_guest_recording(line, &guest, person_ref.is_some()).await;
        }
        if dial.as_ref().is_some_and(|d| d.outcome == "refused") || (!armed && dial.is_none()) {
            return Ok(sent(""));
        }
        Ok(unavailable("The guest dial is still being confirmed. The recording stop was requested. Try again to confirm it."))
    }

    pub async fn transcribe_recording(&self, line: &VoiceLine, call_id: &str) -> Result<bool, Error> {
        let Some(call) = self.store.call_state(line, call_id).await? else { return Ok(false) };
        let truthy = |v: Option<&Value>| madops_base::js::truthy(v.unwrap_or(&Value::Null));
        let state = |key: &str| call.get(key).and_then(|v| v.get("state")).and_then(Value::as_str).map(str::to_owned);
        Ok(truthy(call.get("nativeTranscript"))
            && !truthy(call.get("aiAgentId"))
            && call.get("callType").and_then(Value::as_str) != Some("ai")
            && state("transcription").as_deref() == Some("pending")
            && state("recording").as_deref() != Some("not-consented")
            && state("recording").as_deref() != Some("expired"))
    }

    pub async fn start_routed_recording(&self, line: &VoiceLine, reference: &str, leg_id: &str, call_id: &str) -> Result<CarrierResult, Error> {
        let Some(id) = native_id(reference) else { return Ok(unavailable("This call has no Telnyx reference.")) };
        let operation = format!("record:{call_id}");
        let transcribe = self.transcribe_recording(line, call_id).await?;
        let mut data = Map::new();
        data.insert("format".into(), json!("mp3"));
        data.insert("channels".into(), json!("dual"));
        if transcribe {
            data.insert("transcription".into(), json!(true));
        }
        let may_start = Some((reference.to_owned(), leg_id.to_owned(), call_id.to_owned()));
        let result = self.command(line, &format!("/calls/{}/actions/record_start", encode_uri_component(&id)), data, &operation, Send { may_start, ..Send::default() }).await?;
        if matches!(result, Done::Ok(_)) && !self.store.leg_allows_recording(line, reference, leg_id, call_id).await? {
            let started = self.store.command_receipt(line, &Self::receipt_id(line, &operation)).await?;
            if started.is_some_and(|s| s.outcome == "sent") {
                return self.stop_guest_recording(line, reference, false).await;
            }
        }
        Ok(result)
    }
}

enum Reported {
    Answer(u16),
    Report { call_id: String, routing: Option<Value>, menu_revision: Option<i64>, controls: Vec<Value> },
}

async fn report_call(platform: &Platform, line: &VoiceLine, secret: &str, receipt_id: &str, data: Map<String, Value>) -> Result<Reported, Error> {
    let event = data.get("event").map(|e| e.as_str().map_or_else(|| e.to_string(), str::to_owned)).unwrap_or_else(|| "undefined".to_owned());
    let payload = stringify(&json!({ "id": format!("telnyx:{receipt_id}:{event}"), "type": "call", "data": data }));
    let signature: String = hmac_bytes(secret.as_bytes(), &payload).iter().map(|b| format!("{b:02x}")).collect();
    let answer = deliver(platform, PHONE_RECEIVE, &stringify(&json!({ "provider": "telnyx", "connection": line.organization, "payload": payload, "signature": signature }))).await;
    let status = answer.status().as_u16();
    if !answer.status().is_success() {
        return Ok(Reported::Answer(if status >= 500 || status == 429 { 503 } else { 403 }));
    }
    let bytes = axum::body::to_bytes(answer.into_body(), usize::MAX).await.map_err(|e| Error::other(e.to_string()))?;
    let out: Value = serde_json::from_slice(&bytes)?;
    let data = &out["data"];
    Ok(Reported::Report {
        call_id: data["callId"].as_str().unwrap_or_default().to_owned(),
        routing: data.get("routing").cloned().filter(|r| !r.is_null()),
        menu_revision: data["menuRevision"].as_i64(),
        controls: data["controls"].as_array().cloned().unwrap_or_default(),
    })
}

struct Routed<'a> {
    voice: &'a Voice,
    reference: &'a str,
    leg_id: &'a str,
    event_id: &'a str,
    report_id: &'a str,
    secret: &'a str,
    base: Map<String, Value>,
    interrupt_audio: bool,
    refused: Mutex<Option<String>>,
}

fn s(route: &Value, key: &str) -> Option<String> {
    route.get(key).and_then(Value::as_str).map(str::to_owned)
}

impl Routed<'_> {
    async fn report(&self, line: &VoiceLine, fields: Map<String, Value>) -> Result<Reported, Error> {
        self.report_as(line, fields, self.report_id).await
    }

    async fn report_as(&self, line: &VoiceLine, fields: Map<String, Value>, receipt_id: &str) -> Result<Reported, Error> {
        let mut data = self.base.clone();
        if self.interrupt_audio {
            let mut redirect = fields;
            redirect.extend(data);
            data = redirect;
        } else {
            data.extend(fields);
        }
        report_call(&self.voice.platform, line, self.secret, receipt_id, data).await
    }

    async fn act(&self, line: &VoiceLine, route: &Value, next: &Map<String, Value>, action: &str, data: Map<String, Value>, operation: Option<String>) -> Result<u16, Error> {
        let operation = operation.unwrap_or_else(|| {
            if action == "transfer" {
                format!("transfer:{}:{}", self.leg_id, data.get("to").and_then(Value::as_str).unwrap_or(""))
            } else if action == "record_start" {
                format!("voicemail:{}", self.leg_id)
            } else if action == "speak" && s(route, "action").as_deref() == Some("bridge") && next.get("stage") == Some(&json!("direct")) {
                format!("room-notice:{}", self.leg_id)
            } else {
                format!("route:{}:{action}", self.event_id)
            }
        });
        let result = self.voice.act(line, self.reference, action, data, &operation).await?;
        if let Done::Not(not) = &result {
            if let Ok(mut refused) = self.refused.lock() {
                *refused = Some(not.reason.clone());
            }
            if not.unknown.is_none() && not.retryable != Some(true) {
                let mut fields = Map::new();
                fields.insert("event".into(), json!("failed"));
                fields.insert("reason".into(), json!(not.reason));
                if let Reported::Answer(status) = self.report(line, fields).await? {
                    return Ok(status);
                }
                if action != "hangup" {
                    self.voice.act(line, self.reference, "hangup", Map::new(), &format!("failed-route:{}", self.event_id)).await?;
                }
            }
        }
        Ok(answered(&result))
    }

    fn carry(&self, next: &Map<String, Value>, stage: &str) -> Result<Value, Error> {
        let mut state = next.clone();
        state.insert("stage".into(), json!(stage));
        Ok(json!(self.voice.pack(&state)?))
    }

    async fn apply(&self, line: &VoiceLine, route: &Value, next: &Map<String, Value>, after_prompt: bool, fallback: bool) -> Result<u16, Error> {
        let action = s(route, "action").unwrap_or_default();
        let notice = madops_base::js::truthy(route.get("notice").unwrap_or(&Value::Null));
        let obj = |pairs: Vec<(&str, Value)>| pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect::<Map<String, Value>>();
        if matches!(action.as_str(), "reject" | "hangup" | "not-in-service") {
            return self.act(line, route, next, "hangup", Map::new(), None).await;
        }
        if matches!(action.as_str(), "none" | "connect") {
            return Ok(204);
        }
        if matches!(action.as_str(), "menu" | "retry") {
            let preface = [if notice { "This call is recorded." } else { "" }, if action == "retry" { "Sorry, that is not an option." } else { "" }].iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join(" ");
            if let Some(recording) = s(route, "greetingRecording").filter(|r| r.starts_with("https://")) {
                let prompt_id = if after_prompt && next.get("stage") == Some(&json!("menu-preface")) { next.get("menuPrompt").and_then(Value::as_str).unwrap_or(self.event_id).to_owned() } else { self.event_id.to_owned() };
                if !preface.is_empty() && !after_prompt {
                    let mut state = next.clone();
                    state.insert("stage".into(), json!("menu-preface"));
                    state.insert("menuPrompt".into(), json!(prompt_id));
                    let data = obj(vec![("voice", json!("Telnyx.KokoroTTS.af")), ("payload", json!(preface)), ("client_state", json!(self.voice.pack(&state)?))]);
                    return self.act(line, route, next, "speak", data, None).await;
                }
                let data = obj(vec![("audio_url", json!(recording)), ("minimum_digits", json!(1)), ("maximum_digits", json!(1)), ("client_state", self.carry(next, "inbound")?)]);
                return self.act(line, route, next, "gather_using_audio", data, Some(format!("menu-audio:{}:{prompt_id}", self.leg_id))).await;
            }
            let greeting = s(route, "greeting").unwrap_or_else(|| "Please enter a digit.".to_owned());
            let prompt = [preface.as_str(), greeting.as_str()].iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join(" ");
            let data = obj(vec![("voice", json!("Telnyx.KokoroTTS.af")), ("payload", json!(prompt)), ("minimum_digits", json!(1)), ("maximum_digits", json!(1)), ("client_state", self.carry(next, "inbound")?)]);
            return self.act(line, route, next, "gather_using_speak", data, None).await;
        }
        if action == "voicemail" {
            let interrupt = if self.interrupt_audio { vec![("stop", json!("all"))] } else { Vec::new() };
            let revision = next.get("menuRevision").filter(|r| !r.is_null()).map_or_else(|| "0".to_owned(), |r| r.as_f64().map_or_else(|| r.to_string(), madops_base::json::js_number));
            let operation = format!("voice-greeting:{}:{revision}", self.leg_id);
            let greeting = s(route, "greetingRecording");
            if let Some(greeting) = greeting.filter(|g| g.starts_with("https://"))
                && (!after_prompt || next.get("stage") == Some(&json!("voicemail-notice")))
            {
                if notice && !after_prompt {
                    let mut pairs = interrupt.clone();
                    pairs.extend([("voice", json!("Telnyx.KokoroTTS.af")), ("payload", json!("This call is recorded.")), ("client_state", self.carry(next, "voicemail-notice")?)]);
                    return self.act(line, route, next, "speak", obj(pairs), Some(format!("{operation}:notice"))).await;
                }
                let mut pairs = interrupt.clone();
                pairs.extend([("audio_url", json!(greeting)), ("client_state", self.carry(next, "voicemail-audio")?)]);
                return self.act(line, route, next, "playback_start", obj(pairs), Some(format!("{operation}:audio"))).await;
            }
            if !after_prompt {
                let text = s(route, "greeting").map(|g| g.trim().to_owned()).filter(|g| !g.is_empty()).unwrap_or_else(|| "Please leave a message after the tone.".to_owned());
                let prompt = [if notice { "This call is recorded." } else { "" }, text.as_str()].iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join(" ");
                let mut pairs = interrupt.clone();
                pairs.extend([("voice", json!("Telnyx.KokoroTTS.af")), ("payload", json!(prompt)), ("client_state", self.carry(next, "voicemail-prompt")?)]);
                return self.act(line, route, next, "speak", obj(pairs), Some(format!("{operation}:text"))).await;
            }
            let call_id = next.get("callId").and_then(Value::as_str).unwrap_or("").to_owned();
            self.voice.store.bind_leg(line, self.leg_id, self.reference, Some(&call_id), None, true).await?;
            let transcribe = self.voice.transcribe_recording(line, &call_id).await?;
            let mut pairs = vec![("format", json!("mp3")), ("channels", json!("single")), ("play_beep", json!(true)), ("timeout_secs", json!(5))];
            if transcribe {
                pairs.push(("transcription", json!(true)));
            }
            pairs.push(("client_state", self.carry(next, "inbound")?));
            return self.act(line, route, next, "record_start", obj(pairs), None).await;
        }
        if notice && !after_prompt {
            let data = obj(vec![("payload", json!("This call is recorded.")), ("voice", json!("Telnyx.KokoroTTS.af")), ("client_state", self.carry(next, "notice")?)]);
            return self.act(line, route, next, "speak", data, None).await;
        }
        let legs: Vec<String> = route.get("legs").and_then(Value::as_array).map(|l| l.iter().map(|x| x.as_str().unwrap_or("").to_owned()).collect()).unwrap_or_default();
        let destination = legs.first().cloned().unwrap_or_default();
        if legs.len() != 1 || destination.is_empty() || !(E164.is_match(&destination) || (action == "bridge" && self.voice.room_address(&destination))) {
            if fallback {
                return self.act(line, route, next, "hangup", Map::new(), None).await;
            }
            let mut fields = Map::new();
            fields.insert("event".into(), json!("no-answer"));
            fields.insert("reason".into(), json!("This Telnyx application cannot ring the selected softphone."));
            fields.insert("dial".into(), json!(true));
            match self.report(line, fields).await? {
                Reported::Answer(status) => return Ok(status),
                Reported::Report { routing: Some(routing), .. } if s(&routing, "action") != Some(action.clone()) => {
                    return Box::pin(self.apply(line, &routing, next, false, true)).await;
                }
                Reported::Report { .. } => return self.act(line, route, next, "hangup", Map::new(), None).await,
            }
        }
        if madops_base::js::truthy(route.get("record").unwrap_or(&Value::Null)) || notice {
            let call_id = next.get("callId").and_then(Value::as_str).unwrap_or("").to_owned();
            let start = self.voice.start_routed_recording(line, self.reference, self.leg_id, &call_id).await?;
            if let Done::Not(not) = &start {
                if let Ok(mut refused) = self.refused.lock() {
                    *refused = Some(not.reason.clone());
                }
                if not.retryable != Some(true) && not.unknown.is_none() {
                    let mut fields = Map::new();
                    fields.insert("event".into(), json!("failed"));
                    fields.insert("reason".into(), json!(not.reason));
                    if let Reported::Answer(status) = self.report(line, fields).await? {
                        return Ok(status);
                    }
                    self.voice.act(line, self.reference, "hangup", Map::new(), &format!("unrecorded-route:{}", self.event_id)).await?;
                }
                return Ok(answered(&start));
            }
        }
        let timeout = if E164.is_match(&destination) { line.ring_seconds.min(600.0).max(5.0) } else { 20.0 };
        let mut target = next.clone();
        target.insert("stage".into(), json!("forwarded"));
        target.insert("parent".into(), json!(self.reference));
        target.insert("legTarget".into(), json!(destination));
        let mut data = obj(vec![("to", json!(destination)), ("from", json!(line.number)), ("timeout_secs", json!(timeout)), ("client_state", self.carry(next, "inbound")?)]);
        data.extend(self.voice.room_auth(&destination));
        data.insert("target_leg_client_state".into(), json!(self.voice.pack(&target)?));
        self.act(line, route, next, "transfer", data, None).await
    }
}

fn answered(result: &CarrierResult) -> u16 {
    match result {
        Done::Not(not) if not.retryable == Some(true) => 503,
        _ => 204,
    }
}

async fn redirect(voice: &Voice, line: &VoiceLine, reference: &str, instructions: &str, event_id: &str) -> Result<Done<Nothing, NotDone>, Error> {
    let refuse = |reason: &str| Ok(Done::Not(NotDone::new(reason)));
    let leg = voice.store.pending_redirect(line, reference, instructions).await?;
    let Some((leg, routing)) = leg.and_then(|l| l.get("routing").cloned().filter(|r| !r.is_null()).map(|r| (l, r))) else {
        return refuse("The original live menu no longer has this fallback.");
    };
    let owner = find_connection(&voice.platform, "telnyx", &line.organization).await?;
    let Some(secret) = owner.as_ref().filter(|o| o.account_id == line.account_id && o.sub_account_id.as_deref() == Some(line.sub_account_id.as_str())).and_then(|o| o.secrets.first().cloned()) else {
        return refuse("The menu\u{2019}s own voice application is disconnected.");
    };
    let action = s(&routing, "action").unwrap_or_default();
    let legs = routing.get("legs").and_then(Value::as_array).cloned().unwrap_or_default();
    let forward = action == "forward" && legs.len() == 1 && E164.is_match(legs.first().and_then(Value::as_str).unwrap_or(""));
    if !forward && !matches!(action.as_str(), "menu" | "voicemail" | "reject" | "hangup" | "not-in-service") {
        return refuse("This native phone menu supports a workflow fallback to a phone number, another menu, voicemail or hangup.");
    }
    let at = iso_ms(voice.platform.now());
    let call_id = leg.get("call_id").cloned().unwrap_or(Value::Null);
    let state = json!({
        "application": line.application_id, "callId": call_id, "number": line.number, "target": leg.get("caller").cloned().unwrap_or(Value::Null),
        "callerId": line.number, "stage": "inbound", "ringSeconds": 20, "record": false, "menuRevision": leg.get("menu_revision").cloned().unwrap_or(Value::Null),
    });
    let key = format!("menu-fallback:{event_id}");
    if forward || action == "voicemail" || action == "menu" {
        let stopped = voice.act(line, reference, "gather_stop", Map::new(), &format!("{key}:stop-gather")).await?;
        if let Done::Not(not) = &stopped
            && not.retryable == Some(true)
        {
            return Ok(Done::Not(NotDone { retryable: Some(true), ..NotDone::new(not.reason.clone()) }));
        }
    }
    let leg_id = leg.get("leg_id").and_then(Value::as_str).unwrap_or("").to_owned();
    let mut base = Map::new();
    base.insert("carrierCallId".into(), json!(reference));
    base.insert("callId".into(), call_id);
    base.insert("at".into(), json!(at));
    let routed = Routed { voice, reference, leg_id: &leg_id, event_id: &key, report_id: &key, secret: &secret, base, interrupt_audio: true, refused: Mutex::new(None) };
    let status = routed.apply(line, &routing, state.as_object().unwrap_or(&Map::new()), false, false).await?;
    let refused = routed.refused.lock().ok().and_then(|r| r.clone());
    if (200..300).contains(&status) && refused.is_none() {
        return Ok(Done::Ok(Nothing {}));
    }
    let not = NotDone::new(refused.unwrap_or_else(|| "The original menu leg could not take its fallback.".to_owned()));
    Ok(Done::Not(if status == 503 { NotDone { retryable: Some(true), ..not } } else { not }))
}

pub struct TelnyxWrap {
    pub inner: Arc<dyn Carrier>,
    pub voice: Voice,
}

#[async_trait]
impl Carrier for TelnyxWrap {
    fn provider(&self) -> &str {
        self.inner.provider()
    }
    fn sole_proprietor_confirms(&self) -> Option<SoleProprietorConfirms> {
        self.inner.sole_proprietor_confirms()
    }
    async fn open_account(&self, sub_account_id: &str, options: Option<&OpenAccountOptions>) -> Result<OpenedAccount, Error> {
        self.inner.open_account(sub_account_id, options).await
    }
    async fn search(&self, query: &NumberQuery) -> Result<OrRefused<Vec<OfferedNumber>>, Error> {
        self.inner.search(query).await
    }
    async fn offered(&self, number: &str) -> Result<Option<OfferedNumber>, Error> {
        self.inner.offered(number).await
    }
    async fn buy(&self, number: &str, options: &BuyOptions) -> Result<CarrierResult, Error> {
        self.inner.buy(number, options).await
    }
    async fn release(&self, reference: &str) -> Result<(), Error> {
        self.inner.release(reference).await
    }
    async fn restore(&self, reference: &str, options: Option<&RestoreOptions>) -> Result<bool, Error> {
        self.inner.restore(reference, options).await
    }
    async fn move_to(&self, reference: &str, account: &str) -> Result<CarrierResult, Error> {
        self.inner.move_to(reference, account).await
    }
    async fn emergency_address(&self, reference: &str, address: &Value) -> Result<Done<Nothing>, Error> {
        self.inner.emergency_address(reference, address).await
    }
    async fn submit(&self, kind: ReviewKind, subject: &str, details: &Map<String, Value>, options: Option<&SubmitOptions>) -> Result<ReviewAnswer, Error> {
        self.inner.submit(kind, subject, details, options).await
    }
    async fn join_campaign(&self, number_ref: &str, campaign_ref: &str) -> Option<Result<Done<CampaignJoined>, Error>> {
        self.inner.join_campaign(number_ref, campaign_ref).await
    }
    async fn use_cases(&self, brand_ref: &str, options: &OnAccount) -> Option<Result<Option<Vec<UseCase>>, Error>> {
        self.inner.use_cases(brand_ref, options).await
    }
    async fn withdraw(&self, kind: ReviewKind, reference: &str, options: &OnAccount) -> Option<Result<Done<Nothing, NotDone>, Error>> {
        self.inner.withdraw(kind, reference, options).await
    }
    async fn requirements(&self, query: &RequirementsQuery) -> Result<Option<BundleRequirements>, Error> {
        self.inner.requirements(query).await
    }
    async fn confirm(&self, kind: ReviewKind, reference: &str, code: &str) -> Result<bool, Error> {
        self.inner.confirm(kind, reference, code).await
    }
    async fn brand(&self, reference: &str, ask: &BrandAsk, options: &BrandOptions) -> Result<BrandAnswer, Error> {
        self.inner.brand(reference, ask, options).await
    }
    async fn lookup(&self, phone: &str) -> Result<LineLookup, Error> {
        self.inner.lookup(phone).await
    }
    async fn call(&self, request: &CallRequest) -> Result<CarrierResult, Error> {
        let store = &self.voice.store;
        let by_call = match request.call_id.as_deref().filter(|c| !c.is_empty()) {
            Some(call_id) => store.by_call(call_id).await?,
            None => Located { own: false, line: None },
        };
        if let Some(line) = &by_call.line {
            return self.voice.dial(line, request, Reporter::SignedCallback).await;
        }
        let number = store.by_number(request.via.as_ref().unwrap_or(&request.from), None).await?;
        let held = &request.own_number;
        if let (false, Some(held), Some(line)) = (by_call.own, held, &number.line)
            && line.account_id == held.account_id
            && line.sub_account_id == held.sub_account_id
            && line.number_id == held.number_id
        {
            if request.room.is_none() {
                return Ok(unavailable(
                    "An outbound Telnyx AI call needs a voice worker that can signal a room-first call. Enable room-first calling and use a compatible voice engine.",
                ));
            }
            return self.voice.dial(line, request, Reporter::PhoneTool).await;
        }
        if held.is_some() || by_call.own || number.own {
            return Ok(unavailable("The Telnyx number has no active voice application for this call."));
        }
        self.inner.call(request).await
    }
    async fn whats_app_number(&self, number: &str, account: &str) -> Result<CarrierResult, Error> {
        self.inner.whats_app_number(number, account).await
    }
    async fn whats_app_call_permission(&self, user: &str, business: &str) -> Result<bool, Error> {
        self.inner.whats_app_call_permission(user, business).await
    }
    async fn request_whats_app_call_permission(&self, user: &str, business: &str) -> Result<Done<Nothing>, Error> {
        self.inner.request_whats_app_call_permission(user, business).await
    }
    async fn control(&self, reference: &str, change: &CallControl) -> Result<Done<Nothing, NotDone>, Error> {
        if !reference.starts_with("telnyx:") {
            return self.inner.control(reference, change).await;
        }
        let Some(line) = self.voice.store.by_ref(reference).await? else {
            return Ok(controlled(unavailable("The Telnyx voice application for this call is disconnected.")));
        };
        if let CallControl::StopRecording { .. } = change {
            return Ok(controlled(self.voice.stop_recording(&line, reference).await?));
        }
        let op = if matches!(change, CallControl::Hangup) { format!("{reference}:hangup") } else { format!("{reference}:{}", new_id()) };
        match change {
            CallControl::Hangup => Ok(controlled(self.voice.act(&line, reference, "hangup", Map::new(), &op).await?)),
            CallControl::Redirect { instructions, event_id: Some(event_id) } if !event_id.is_empty() => redirect(&self.voice, &line, reference, instructions, event_id).await,
            CallControl::Digits { digits } if DIGITS.is_match(digits) => {
                let mut data = Map::new();
                data.insert("digits".into(), json!(digits));
                Ok(controlled(self.voice.act(&line, reference, "send_dtmf", data, &op).await?))
            }
            _ => Ok(controlled(unavailable("This live control is unavailable on the connected Telnyx application."))),
        }
    }
    async fn drop_message(&self, drop: &DropRequest) -> Result<CarrierResult, Error> {
        if self.voice.store.by_number(&drop.from, None).await?.own {
            return Ok(unavailable("Voicemail drops are unavailable on this Telnyx application."));
        }
        self.inner.drop_message(drop).await
    }
    async fn verification_call(&self, phone: &str, options: Option<&VerificationOptions>) -> Result<VerificationCall, Error> {
        self.inner.verification_call(phone, options).await
    }
    async fn port_out_pin(&self, reference: &str) -> Result<OrRefused<String>, Error> {
        self.inner.port_out_pin(reference).await
    }
    async fn softphone_token(&self, account: &str, user_id: &str, key: &SoftphoneKey) -> Option<Result<SoftphoneToken, Error>> {
        self.inner.softphone_token(account, user_id, key).await
    }
    async fn call_countries(&self, account: &str, countries: &[String]) -> Option<Result<Done<Nothing>, Error>> {
        self.inner.call_countries(account, countries).await
    }
    async fn sender_name(&self, account: &str, name: Option<&str>, options: &SenderNameOptions) -> Option<Result<CarrierResult, Error>> {
        self.inner.sender_name(account, name, options).await
    }
}
