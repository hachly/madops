// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

pub(crate) mod aws;
mod prices;
mod send;
mod setup;
mod sns;

use async_trait::async_trait;
use futures::{StreamExt, stream};
use madops_base::front::log::{Severity, log, report_error};
use madops_base::seams::declared::email::{AwsTransport, xml_text};
use madops_base::shared::js::{is_space, trim};
use madops_base::{Platform, error::Error};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, atomic::AtomicUsize};
use tokio::sync::OnceCell;
use tokio::time::{Duration, Instant};

use crate::providers::{EmailZones, ValidationProvider, unreachable_domain};
use aws::{Aws, Credentials, Failure};
pub(crate) use prices::AmazonPrices;
pub(crate) use send::{from_mailbox, is_tracked_reply, reply_name, send_body, send_result};
pub(crate) use sns::routes;

const SUB_TAG: &str = "mados-sub-account";
const REF_TAG: &str = "mados-ref";
const PURPOSE_TAG: &str = "mados-purpose";
const CREDENTIALS_REFUSED: &str = "our sending credentials were not accepted";
static DOMAIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,63}$").unwrap());
fn domain_valid(domain: &str) -> bool {
    domain.len() <= 253 && DOMAIN.is_match(domain)
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum Receiving {
    Enabled(bool),
    Own(String),
}

#[derive(Default, Deserialize)]
pub struct Pools {
    transactional: Option<String>,
    marketing: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub(crate) region: String,
    credentials: Credentials,
    prefix: String,
    dkim_private_key: String,
    #[serde(default)]
    pools: Pools,
    receiving: Receiving,
    rule_set: Option<String>,
    #[serde(default)]
    inbound_bucket: Option<String>,
}

impl Settings {
    pub fn from_env(p: &Platform) -> Result<Option<Self>, Error> {
        let set = |name: &str| p.env(name).map(trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let required = ["MADOS_SES_REGION", "MADOS_SES_ACCESS_KEY_ID", "MADOS_SES_SECRET_ACCESS_KEY", "MADOS_SES_DKIM_PRIVATE_KEY", "MADOS_EMAIL_ZONE"];
        let missing = required.iter().filter(|n| set(n).is_none()).collect::<Vec<_>>();
        if !missing.is_empty() {
            if missing.len() < required.len() {
                log(Severity::Info, "SES is not set up", json!({"missing":missing}));
            }
            return Ok(None);
        }
        let region = set("MADOS_SES_REGION").unwrap();
        if !Regex::new(r"^[a-z]{2}(-[a-z]+)+-[0-9]$").unwrap().is_match(&region) {
            return Err(Error::other(format!("MADOS_SES_REGION is not an AWS Region: {region}")));
        }
        Ok(Some(Self {
            region,
            credentials: Credentials {
                access_key_id: set("MADOS_SES_ACCESS_KEY_ID").unwrap(),
                secret_access_key: set("MADOS_SES_SECRET_ACCESS_KEY").unwrap(),
                session_token: set("MADOS_SES_SESSION_TOKEN"),
            },
            prefix: set("MADOS_SES_PREFIX").unwrap_or_else(|| "mados".into()),
            dkim_private_key: set("MADOS_SES_DKIM_PRIVATE_KEY").unwrap(),
            pools: Pools { transactional: set("MADOS_SES_TRANSACTIONAL_POOL"), marketing: set("MADOS_SES_MARKETING_POOL") },
            receiving: match set("MADOS_SES_RECEIVING").as_deref() {
                Some("own") => Receiving::Own("own".into()),
                Some("off") => Receiving::Enabled(false),
                _ => Receiving::Enabled(true),
            },
            rule_set: set("MADOS_SES_RULE_SET"),
            inbound_bucket: set("MADOS_SES_INBOUND_BUCKET"),
        }))
    }
}

pub(crate) const INBOUND_KEYS: &str = "inbound/";

#[derive(Clone)]
pub struct Ses(Arc<Inner>);

pub struct Inner {
    aws: Aws,
    hook_base: String,
    zones: EmailZones,
    prefix: String,
    dkim_key: String,
    transactional: String,
    marketing: String,
    rule_set: String,
    pools: Pools,
    receiving: Receiving,
    inbound_bucket: Option<String>,
    account: OnceCell<String>,
    held: Mutex<HashMap<String, Arc<OnceCell<()>>>>,
    kept: AtomicUsize,
    inbound: OnceCell<String>,
    written: Mutex<Option<String>>,
    certificates: sns::Certificates,
}

impl std::ops::Deref for Ses {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

impl Ses {
    pub fn new(platform: Platform, settings: Settings, zones: EmailZones, hook_base: String, transport: Arc<dyn AwsTransport>) -> Result<Self, Error> {
        let prefix = settings.prefix;
        if !Regex::new(r"^[a-z0-9][a-z0-9-]{0,23}$").unwrap().is_match(&prefix) {
            return Err(Error::other("the SES prefix must be 1 to 24 lower-case letters, digits or dashes"));
        }
        if let Some(bucket) = settings.inbound_bucket.as_deref().filter(|b| !Regex::new(r"^[a-z0-9][a-z0-9-]{1,61}[a-z0-9]$").unwrap().is_match(b)) {
            return Err(Error::other(format!("MADOS_SES_INBOUND_BUCKET is not an S3 bucket name without dots: {bucket}")));
        }
        let markers = Regex::new(r"-----(BEGIN|END)[A-Z ]*-----").unwrap();
        let dkim_key = markers.replace_all(&settings.dkim_private_key, "").chars().filter(|&c| !is_space(c)).collect();
        Ok(Self(Arc::new(Inner {
            aws: Aws { platform, region: settings.region, credentials: settings.credentials, transport, china: false },
            hook_base,
            zones,
            dkim_key,
            transactional: format!("{prefix}-transactional"),
            marketing: format!("{prefix}-marketing"),
            rule_set: settings.rule_set.unwrap_or_else(|| format!("{prefix}-inbound")),
            prefix,
            pools: settings.pools,
            receiving: settings.receiving,
            inbound_bucket: settings.inbound_bucket,
            account: OnceCell::new(),
            held: Mutex::default(),
            kept: AtomicUsize::new(0),
            inbound: OnceCell::new(),
            written: Mutex::default(),
            certificates: Default::default(),
        })))
    }

    async fn report(&self, error: impl std::fmt::Display + Send) {
        let message = error.to_string();
        #[cfg(feature = "harness")]
        if let Some(Some(bridge)) = crate::email().harness.get() {
            let _ = bridge.ask("aws/report", vec![json!(message)]).await;
            return;
        }
        report_error("email.ses", &message);
    }

    async fn account_id(&self) -> Result<&String, Failure> {
        self.account
            .get_or_try_init(|| async {
                let xml = self.aws.query("sts", "GetCallerIdentity", &[]).await?;
                xml_text(&xml, "Account").filter(|s| s.len() == 12 && s.bytes().all(|b| b.is_ascii_digit())).ok_or_else(|| Failure::other("STS named no AWS account"))
            })
            .await
    }

    fn arn(&self, service: &str, account: &str, resource: &str) -> String {
        format!("arn:aws:{service}:{}:{account}:{resource}", self.aws.region)
    }

    async fn once(&self, key: String, path: &str, body: Value) -> Result<(), Failure> {
        let cell = self.held.lock().unwrap().entry(key.clone()).or_default().clone();
        let result = cell
            .get_or_try_init(|| async {
                match self.aws.json("POST", path, body).await {
                    Err(error) if !error.exists() => Err(error),
                    _ => Ok(()),
                }
            })
            .await;
        if result.is_err() {
            self.held.lock().unwrap().remove(&key);
        }
        result.copied()
    }

    async fn tenant_with(&self, sub: &str, domain: &str) -> Result<String, Failure> {
        let tenant = format!("{}-{}", self.prefix, sub.replace('-', "").to_lowercase());
        let id = self.account_id().await?;
        self.once(format!("tenant:{tenant}"), "/v2/email/tenants", json!({"TenantName":tenant,"Tags":[{"Key":SUB_TAG,"Value":sub}]})).await?;
        for path in [format!("configuration-set/{}", self.transactional), format!("configuration-set/{}", self.marketing), format!("identity/{domain}")] {
            let resource = self.arn("ses", id, &path);
            self.once(format!("{tenant}|{resource}"), "/v2/email/tenants/resources", json!({"TenantName":tenant,"ResourceArn":resource})).await?;
        }
        Ok(tenant)
    }

    fn signing_attributes(&self) -> Value {
        json!({"DomainSigningSelector":"ps1","DomainSigningPrivateKey":self.dkim_key})
    }

    async fn identity(&self, domain: &str) -> Result<Value, Failure> {
        let result = self
            .aws
            .json("POST", "/v2/email/identities", json!({"EmailIdentity":domain,"DkimSigningAttributes":self.signing_attributes(),"ConfigurationSetName":self.transactional}))
            .await;
        match result {
            Err(error) if error.exists() => self.aws.json("GET", &format!("/v2/email/identities/{}", madops_base::js::encode_uri_component(domain)), Value::Null).await,
            other => other,
        }
    }

    pub async fn domain(&self, name: &str, sub_account_id: Option<&str>) -> Value {
        let domain = name.to_lowercase();
        if !domain_valid(&domain) {
            return json!({"ready":false,"reason":format!("{name} is not a domain SES can send from.")});
        }
        let checked: Result<bool, Failure> = async {
            let found = self.identity(&domain).await?;
            let tenant = match sub_account_id {
                Some(sub) => self.tenant_with(sub, &domain).await.map(drop),
                None => Ok(()),
            };
            if found["VerifiedForSendingStatus"] == true {
                return tenant.map(|()| true);
            }
            if let Err(error) = tenant {
                self.report(error).await;
            }
            if matches!(found["DkimAttributes"]["Status"].as_str(), Some("FAILED" | "NOT_STARTED")) {
                let path = format!("/v2/email/identities/{domain}/dkim/signing");
                if let Err(error) = self.aws.json("PUT", &path, json!({"SigningAttributesOrigin":"EXTERNAL","SigningAttributes":self.signing_attributes()})).await {
                    self.report(error).await;
                }
            }
            Ok(false)
        }
        .await;
        match checked {
            Ok(true) => json!({"ready":true}),
            Ok(false) => {
                json!({"ready":false,"reason":format!("Our sending provider has not confirmed the DKIM record of {domain} yet: it checks again within the hour. Run the check again later.")})
            }
            Err(error) => {
                self.report(error).await;
                unreachable_domain(&domain)
            }
        }
    }
}

fn insight(address: &str, answer: &Value) -> Value {
    let validation = &answer["MailboxValidation"];
    let verdict = |key: &str| validation["Evaluations"][key]["ConfidenceVerdict"].as_str();
    let (result, reason) = if verdict("HasValidSyntax") == Some("LOW") {
        ("invalid", Some("invalid syntax"))
    } else if verdict("HasValidDnsRecords") == Some("LOW") {
        ("invalid", Some("no mail server"))
    } else if verdict("MailboxExists") == Some("LOW") {
        ("invalid", Some("no mailbox"))
    } else if verdict("IsDisposable") == Some("HIGH") {
        ("risky", Some("disposable"))
    } else if verdict("IsRoleAddress") == Some("HIGH") {
        ("risky", Some("role"))
    } else if verdict("IsRandomInput") == Some("HIGH") {
        ("risky", Some("random"))
    } else {
        match validation["IsValid"]["ConfidenceVerdict"].as_str() {
            Some("HIGH") => ("valid", None),
            Some("MEDIUM") => ("risky", Some("uncertain")),
            Some("LOW") => ("invalid", Some("invalid")),
            _ => ("unknown", None),
        }
    };
    json!({"address":address,"result":result,"reason":reason})
}

#[async_trait]
impl ValidationProvider for Ses {
    async fn check(&self, addresses: &[String]) -> Result<Vec<Value>, Error> {
        let until = Instant::now() + Duration::from_secs(20);
        let answers = stream::iter(addresses.to_vec())
            .map(|address| async move {
                if Instant::now() >= until {
                    return None;
                }
                match self.aws.json("POST", "/v2/email/email-address-insights", json!({"EmailAddress":address})).await {
                    Ok(answer) => Some(insight(&address, &answer)),
                    Err(error) => {
                        self.report(error).await;
                        None
                    }
                }
            })
            .buffer_unordered(5)
            .filter_map(std::future::ready)
            .collect()
            .await;
        Ok(answers)
    }
}
