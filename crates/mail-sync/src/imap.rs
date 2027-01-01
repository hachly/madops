// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

mod session;

use std::net::{IpAddr, SocketAddr};
use std::sync::LazyLock;

use madops_base::error::Error;
use madops_base::front::imap::{ImapConnection, ImapError, ImapOptions, ImapTls};
use madops_base::front::smtp::{SmtpConnection, SmtpError, SmtpOptions, SmtpTls};
use madops_base::identity::crypto::{hex, random_bytes};
use madops_base::json::iso_ms;
use madops_base::params;
#[cfg(feature = "harness")]
use madops_base::seams::mail_sync::bridged::Loopback;
use madops_base::seams::mail_sync::{MailboxCredentials, OrderedMailboxSend, SendOutcome, SignInPlace, SignInResult, monostate::True};
use madops_base::secrets::{PutSecret, secrets};
use madops_base::shared::{
    email::is_email_shaped,
    js::{is_space, trim},
    network::is_public_address,
};
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::http::{Failure, Kind, Result as Work};
use crate::mime::Outgoing;
use crate::service::{SendHooks, Service, SignIn, place_of, refused, tenant};

pub use session::Running;

const PURPOSE: &str = "mail-sync.imap-login";
const SESSION_RETRY: i64 = 5_000;
const GOOGLE_WRONG_PASSWORD: &str = "Google didn't accept that app password. Paste the 16-letter app password made for this Google account, not your Google password.";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Login {
    host: String,
    port: u16,
    username: String,
    password: String,
    smtp_host: String,
    smtp_port: u16,
}

fn google_host(host: &str) -> bool {
    static GOOGLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(imap|smtp)\.(gmail|googlemail)\.com\.?$").unwrap());
    GOOGLE.is_match(trim(host))
}

fn password_of(host: &str, password: &str) -> String {
    static APP_PASSWORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-zA-Z]{4}( ?[a-zA-Z]{4}){3}$").unwrap());
    if google_host(host) && APP_PASSWORD.is_match(trim(password)) { password.chars().filter(|&c| !is_space(c)).collect() } else { password.to_owned() }
}

fn google_refusal(text: &str) -> Option<&'static str> {
    static BROWSER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"log ?in via your web ?browser|webalert|accounts\.google\.com/signin/continue").unwrap());
    let text = text.to_ascii_lowercase();
    if text.contains("application-specific password required") || text.contains("invalidsecondfactor") {
        Some(
            "Google needs an app password here, not your Google password. Turn on 2-Step Verification for the account, create an app password at myaccount.google.com/apppasswords and paste it in.",
        )
    } else if text.contains("not enabled for imap") || text.contains("imap access is disabled") {
        Some(
            "Google has IMAP turned off for this account. Turn it on in Gmail's settings (See all settings, Forwarding and POP/IMAP); on Google Workspace, your admin may need to allow it.",
        )
    } else if BROWSER.is_match(&text) {
        Some("Google wants this sign-in confirmed first: sign in to Gmail in your browser, then try again.")
    } else {
        None
    }
}

fn imap_failure(error: ImapError, host: &str) -> Failure {
    static LIMIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\[LIMIT\]|too many (simultaneous )?connections").unwrap());
    static TLS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)STARTTLS|certificate|altnames|self[- ]signed").unwrap());
    static TLS_CODES: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(ERR_TLS_|CERT_|DEPTH_ZERO_SELF_SIGNED_CERT|SELF_SIGNED_CERT_IN_CHAIN|UNABLE_TO_(GET|VERIFY)_|ERR_SSL_)").unwrap());
    static OFFLINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(ECONN|ETIMEDOUT|EHOST|ENET|EPIPE|NoConnection|CONNECT_TIMEOUT|ETIMEOUT)").unwrap());
    let message = error.to_string();
    let text = trim(&message);
    let code = error.server_response_code.as_deref();
    if code == Some("LIMIT") || LIMIT.is_match(text) {
        let mut failure = Failure::new(Kind::RateLimited, format!("The IMAP server is busy: {text}"));
        failure.retry_after = Some(60_000.);
        return failure;
    }
    let google = google_host(host);
    if google && let Some(reason) = google_refusal(text) {
        return Failure::new(Kind::Revoked, reason);
    }
    if error.authentication_failed || code == Some("AUTHENTICATIONFAILED") {
        let reason = if !google {
            "The IMAP server refused the sign-in: the username or password is wrong.".into()
        } else if code == Some("AUTHENTICATIONFAILED") || text.to_ascii_lowercase().contains("invalid credentials") {
            GOOGLE_WRONG_PASSWORD.into()
        } else {
            format!("Google refused the sign-in: {text}")
        };
        return Failure::new(Kind::Revoked, reason);
    }
    if TLS_CODES.is_match(error.code) || TLS.is_match(text) {
        let why = if text.is_empty() { error.code } else { text };
        return Failure::new(Kind::Revoked, format!("The IMAP server could not be reached securely: {why}. Check its name and port, which must offer TLS."));
    }
    if OFFLINE.is_match(error.code) {
        return Failure::new(Kind::Unavailable, format!("The IMAP server could not be reached: {text}"));
    }
    Failure::new(Kind::Unavailable, format!("The IMAP server failed: {text}"))
}

fn smtp_text(error: &SmtpError) -> String {
    trim(&format!("{} {}", error.response.as_deref().unwrap_or_default(), error.message)).to_owned()
}

fn smtp_refusal(error: SmtpError, host: &str) -> Failure {
    let Some(code @ (534 | 535)) = error.response_code else {
        return Failure::refused(format!("The SMTP server could not be used: {}", error.message));
    };
    let text = smtp_text(&error);
    if google_host(host) {
        if let Some(reason) = google_refusal(&text) {
            return Failure::refused(reason);
        }
        if code == 535 {
            return Failure::refused(GOOGLE_WRONG_PASSWORD);
        }
        return Failure::refused(format!("Google refused the sign-in: {text}"));
    }
    if code == 535 {
        return Failure::refused("The SMTP server refused the sign-in: the username or password is wrong.");
    }
    let why = if text.is_empty() { "it asks for another way to sign in." } else { &text };
    Failure::refused(format!("The SMTP server refused the sign-in: {why}"))
}

fn smtp_outcome(error: SmtpError, host: &str, unanswered: SendOutcome) -> SendOutcome {
    match error.response_code {
        Some(code @ (534 | 535)) => {
            let reason = if google_host(host) { google_refusal(&smtp_text(&error)) } else { None };
            SendOutcome::Refused { reason: reason.unwrap_or("The SMTP server refused the sign-in: the mailbox needs its password again.").into(), code: Some(code.to_string()) }
        }
        Some(400..=499) => SendOutcome::Throttled { retry_after_seconds: None },
        Some(code @ 500..) => SendOutcome::Refused { reason: error.message, code: Some(code.to_string()) },
        _ => unanswered,
    }
}

struct Target {
    address: SocketAddr,
    servername: Option<String>,
    ca: Option<Vec<u8>>,
    tls: ImapTls,
}

impl Service {
    async fn reachable(&self, host: &str, port: u16, direct_port: u16) -> Work<Target> {
        let host = trim(host);
        let lower = host.to_lowercase();
        let name = lower.strip_prefix('[').and_then(|s| s.strip_suffix(']')).unwrap_or(&lower);
        if name.is_empty() {
            return Err(Failure::refused("The server details name no host."));
        }
        let missing = || Failure::refused(format!("The mail server {host} could not be found."));
        let ip = name.parse::<IpAddr>().ok();
        let addresses: Vec<_> = match ip {
            Some(ip) => vec![SocketAddr::new(ip, port)],
            None => tokio::net::lookup_host((name, port)).await.map_err(|_| missing())?.collect(),
        };
        let address = *addresses.first().ok_or_else(missing)?;
        let servername = ip.is_none().then_some(lower);
        let tls = if port == direct_port { ImapTls::Tls } else { ImapTls::StartTls };
        #[cfg(feature = "harness")]
        if addresses.iter().all(|a| madops_base::shared::network::is_loopback_address(&a.ip().to_string()))
            && let Some(policy) = self.platform.seams.find::<Loopback>()
        {
            let tls = if policy.ca.is_none() {
                ImapTls::PlaintextLoopback
            } else if policy.direct_ports.contains(&port) {
                ImapTls::Tls
            } else {
                tls
            };
            return Ok(Target { address, servername, ca: policy.ca.clone(), tls });
        }
        if !addresses.iter().all(|a| is_public_address(&a.ip().to_string(), &[])) {
            return Err(Failure::new(Kind::Revoked, format!("The mail server {host} is on a private or internal network, which we never connect to. Give its public address.")));
        }
        Ok(Target { address, servername, ca: None, tls })
    }

    async fn connect_imap(&self, login: &Login) -> Work<ImapConnection> {
        let target = self.reachable(&login.host, login.port, 993).await?;
        ImapConnection::connect(ImapOptions {
            address: target.address,
            servername: target.servername.as_deref(),
            tls: target.tls,
            ca: target.ca.as_deref(),
            username: &login.username,
            password: &login.password,
        })
        .await
        .map_err(|e| imap_failure(e, &login.host))
    }

    async fn verify_login(&self, login: &Login) -> Work<()> {
        self.connect_imap(login).await?.logout().await;
        let target = self.reachable(&login.smtp_host, login.smtp_port, 465).await?;
        target.smtp(login).await.map_err(|e| smtp_refusal(e, &login.smtp_host))?.quit().await;
        Ok(())
    }

    pub async fn imap_sign_in(&self, credentials: &MailboxCredentials, place: Option<&SignInPlace>) -> Result<SignInResult, Error> {
        let MailboxCredentials::Login { host, port, username, password, smtp_host, smtp_port } = credentials else {
            return Ok(refused("An IMAP mailbox needs its server, port, username and password."));
        };
        let (account, sub, user) = place_of(place)?;
        let smtp_port = smtp_port.unwrap_or(587);
        if !(1..=65535).contains(port) || !(1..=65535).contains(&smtp_port) {
            return Ok(refused("a port is a whole number from 1 to 65535."));
        }
        let login = Login {
            host: trim(host).into(),
            port: *port as u16,
            username: trim(username).into(),
            password: password_of(host, password),
            smtp_host: trim(smtp_host.as_ref().unwrap_or(host)).into(),
            smtp_port: smtp_port as u16,
        };
        let address = login.username.to_lowercase();
        if !is_email_shaped(&address) {
            return Ok(refused("give the mailbox's email address as the username."));
        }
        let ours = self
            .system()
            .await?
            .query(
                "SELECT ref FROM mail_sync.sign_ins WHERE provider = 'imap' AND address = $1 AND status = 'live' AND account_id = $2 AND sub_account_id = $3 AND user_id = $4",
                params![&address, account, sub, user],
            )
            .await?;
        for row in ours {
            let reference = row.string("ref");
            self.state.lock().unwrap().session_retry.insert(reference.clone(), self.now() + 6 * SESSION_RETRY);
            self.close_session(&reference).await;
        }
        if let Err(e) = self.verify_login(&login).await {
            return Ok(refused(e.message));
        }
        let reference = format!("cred_ms_{}", hex(&random_bytes(16)));
        let provider_id = format!("{address}@{}", login.host.to_lowercase());
        let value = serde_json::to_string(&login).map_err(|e| Error::other(e.to_string()))?;
        let id = self
            .platform
            .database
            .with_side_tenant(&tenant(account.into(), sub.into()), |db| async move { secrets::put(&db, PutSecret { purpose: PURPOSE.into(), value, ..Default::default() }).await })
            .await?;
        self.system()
            .await?
            .execute(
                "INSERT INTO mail_sync.sign_ins (ref, sub_account_id, account_id, user_id, provider, address, provider_user_id, login_secret_id, created_at)
             VALUES ($1, $2, $3, $4, 'imap', $5, $6, $7, $8)",
                params![&reference, sub, account, user, &address, provider_id, id, iso_ms(self.now())],
            )
            .await?;
        Ok(SignInResult::Signed { ok: True, address, credential_ref: reference })
    }

    async fn imap_login(&self, row: &SignIn) -> Work<Login> {
        let missing = || Failure::new(Kind::Revoked, "The sign-in keeps no server details.");
        let id = row.login_id.as_deref().ok_or_else(missing)?;
        let value = self.platform.database.with_side_tenant(&row.tenant, |db| async move { secrets::get(&db, id, PURPOSE).await }).await?.ok_or_else(missing)?;
        serde_json::from_str(&value).map_err(|e| Failure::new(Kind::Other, e.to_string()))
    }

    pub async fn imap_send(&self, row: &SignIn, mail: &OrderedMailboxSend, hooks: &SendHooks<'_>) -> Work<SendOutcome> {
        let login = self.imap_login(row).await?;
        let session = self.imap_session(row).await.ok();
        let now = self.now();
        let outgoing = Outgoing::new(mail, &row.address, now);
        let raw = outgoing.build(false)?;
        hooks.record(&format!("mid:{}", outgoing.message_id)).await?;
        let target = match self.reachable(&login.smtp_host, login.smtp_port, 465).await {
            Ok(target) => target,
            Err(e) => return Ok(SendOutcome::Refused { reason: e.message, code: None }),
        };
        let recipients: Vec<_> = std::iter::once(&mail.to).chain(mail.cc.iter().flatten()).chain(mail.bcc.iter().flatten()).cloned().collect();
        let content = async { target.smtp(&login).await?.envelope(outgoing.from, &recipients).await }.await;
        let content = match content {
            Ok(content) => content,
            Err(error) => return Ok(smtp_outcome(error, &login.smtp_host, SendOutcome::NotWritten)),
        };
        if !hooks.may_write() {
            return Ok(SendOutcome::NotWritten);
        }
        if let Err(error) = content.send(&raw).await {
            return Ok(smtp_outcome(error, &login.smtp_host, SendOutcome::Uncertain));
        }
        if let Some(session) = session
            && !google_host(&login.smtp_host)
            && let Ok(Some(path)) = session.sent().await
        {
            let copy = outgoing.build(true)?;
            let _ = session.append(path, copy, now).await;
        }
        Ok(SendOutcome::Sent { provider_id: outgoing.message_id })
    }
}

impl Target {
    async fn smtp(&self, login: &Login) -> Result<SmtpConnection, SmtpError> {
        let tls = match self.tls {
            ImapTls::Tls => SmtpTls::Tls,
            ImapTls::StartTls => SmtpTls::StartTls,
            ImapTls::PlaintextLoopback => SmtpTls::Off,
        };
        SmtpConnection::connect(SmtpOptions {
            host: &self.address.ip().to_string(),
            port: self.address.port(),
            servername: self.servername.as_deref(),
            tls,
            ca: self.ca.as_deref(),
            auth: Some((&login.username, &login.password)),
        })
        .await
    }
}
