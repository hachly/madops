// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::Arc;

use async_trait::async_trait;
use madops_base::error::Error;
use madops_base::harness::HarnessBridge;
use madops_base::identity::provider::{
    CheckedSession, ExternalPerson, ExternalProvider, ExternalSignIn, Optional, PasskeyCheck, PasskeyStart, PasskeysToRemove, PasswordService, PendingSignIn, PersonName, SecondFactor, SignInError, SignInRefusal, SignInResult,
    SocialProvider,
};
use madops_base::js::truthy;
use madops_base::seams::networks::bridge::call;
use serde_json::{Value, json};

pub async fn confirmation_token(platform: madops_base::Platform, input: Value) -> Result<Value, Error> {
    let claims = json!({ "k": crate::sign_in::EMAIL_CONFIRM_LINK, "u": input["u"], "b": input["b"], "h": input["h"], "x": input["x"] });
    Ok(Value::String(madops_base::kit::sign_claims(&platform.key("tool-links")?, &claims)))
}

pub struct BridgedPasswords {
    bridge: Arc<dyn HarnessBridge>,
}

impl BridgedPasswords {
    pub fn new(bridge: Arc<dyn HarnessBridge>) -> Self {
        Self { bridge }
    }

    async fn ask(&self, method: &str, args: Vec<Value>) -> SignInResult<Value> {
        call(self.bridge.as_ref(), &format!("fakes/passwords/{method}"), args).await.map_err(|thrown| {
            if thrown.is("SignInRefusal") { SignInError::Refused(SignInRefusal(thrown.message)) } else { SignInError::Failed(Error::other(thrown.message)) }
        })
    }
}

fn shape(method: &str, answer: &Value) -> SignInError {
    SignInError::Failed(Error::other(format!("fakes/passwords/{method}: the harness answered {answer} in another shape")))
}

fn field(method: &str, answer: &Value, key: &str) -> SignInResult<String> {
    answer.get(key).and_then(Value::as_str).map(str::to_owned).ok_or_else(|| shape(method, answer))
}

fn checked(email: &str) -> CheckedSession {
    CheckedSession { id: email.to_owned(), token: String::new(), user_id: String::new() }
}

fn or_null<T>(answer: &Value, read: impl FnOnce(&Value) -> SignInResult<T>) -> SignInResult<Option<T>> {
    if answer.is_null() { Ok(None) } else { read(answer).map(Some) }
}

#[async_trait]
impl PasswordService for BridgedPasswords {
    async fn check_password(&self, host: &str, email: &str, password: &str) -> SignInResult<Option<CheckedSession>> {
        Ok(truthy(&self.ask("checkPassword", vec![json!(host), json!(email), json!(password)]).await?).then(|| checked(email)))
    }

    async fn add_person(&self, host: &str, email: &str, password: &str) -> SignInResult<String> {
        let answer = self.ask("addPerson", vec![json!(host), json!(email), json!(password)]).await?;
        field("addPerson", &answer, "subject")
    }

    async fn add_person_of(&self, account_id: &str, email: &str, password: &str) -> Optional<String> {
        Some(match self.ask("addPersonOf", vec![json!(account_id), json!(email), json!(password)]).await {
            Ok(answer) => field("addPersonOf", &answer, "subject"),
            Err(error) => Err(error),
        })
    }

    async fn remove_person(&self, host: &str, email: &str) -> SignInResult<()> {
        self.ask("removePerson", vec![json!(host), json!(email)]).await.map(|_| ())
    }

    async fn end_sessions(&self, host: &str, email: &str) -> Optional<()> {
        Some(self.ask("endSessions", vec![json!(host), json!(email)]).await.map(|_| ()))
    }

    async fn set_active(&self, host: &str, email: &str, active: bool) -> Optional<()> {
        Some(self.ask("setActive", vec![json!(host), json!(email), json!(active)]).await.map(|_| ()))
    }

    async fn set_name(&self, host: &str, email: &str, name: &PersonName) -> Optional<()> {
        let name = json!({ "firstName": name.first_name, "lastName": name.last_name, "displayName": name.display_name });
        Some(self.ask("setName", vec![json!(host), json!(email), name]).await.map(|_| ()))
    }

    async fn add_authenticator(&self, host: &str, email: &str) -> SignInResult<String> {
        let answer = self.ask("addAuthenticator", vec![json!(host), json!(email)]).await?;
        field("addAuthenticator", &answer, "secret")
    }

    async fn add_recovery_codes(&self, host: &str, email: &str) -> SignInResult<Vec<String>> {
        let answer = self.ask("addRecoveryCodes", vec![json!(host), json!(email)]).await?;
        let codes = answer.get("codes").and_then(Value::as_array).ok_or_else(|| shape("addRecoveryCodes", &answer))?;
        Ok(codes.iter().filter_map(Value::as_str).map(str::to_owned).collect())
    }

    async fn check_second_factor(&self, host: &str, email: &str, code: &str, _session: Option<&mut CheckedSession>) -> SignInResult<SecondFactor> {
        let answer = self.ask("checkSecondFactor", vec![json!(host), json!(email), json!(code)]).await?;
        Ok(match answer.as_str() {
            Some("passed") => SecondFactor::Passed,
            Some("paused") => SecondFactor::Paused,
            _ => SecondFactor::Wrong,
        })
    }

    async fn remove_authenticator(&self, host: &str, email: &str) -> Optional<()> {
        Some(self.ask("removeAuthenticator", vec![json!(host), json!(email)]).await.map(|_| ()))
    }

    async fn remove_recovery_codes(&self, host: &str, email: &str) -> Optional<()> {
        Some(self.ask("removeRecoveryCodes", vec![json!(host), json!(email)]).await.map(|_| ()))
    }

    async fn remove_passkeys(&self, host: &str, email: &str, which: &PasskeysToRemove) -> Optional<()> {
        let which = match which {
            PasskeysToRemove::One { passkey_id } => json!({ "passkeyId": passkey_id }),
            PasskeysToRemove::AllBut { keep } => json!({ "keep": keep }),
        };
        Some(self.ask("removePasskeys", vec![json!(host), json!(email), which]).await.map(|_| ()))
    }

    async fn add_identity_provider(&self, host: &str, provider: &ExternalProvider) -> SignInResult<String> {
        let provider = json!({ "issuer": provider.issuer, "clientId": provider.client_id, "clientSecret": provider.client_secret });
        let answer = self.ask("addIdentityProvider", vec![json!(host), provider]).await?;
        field("addIdentityProvider", &answer, "id")
    }

    async fn sign_in_externally(&self, host: &str, provider: &str, code: &str) -> SignInResult<Option<ExternalSignIn>> {
        let answer = self.ask("signInExternally", vec![json!(host), json!(provider), json!(code)]).await?;
        or_null(&answer, |a| field("signInExternally", a, "email").map(|email| ExternalSignIn { session: Some(checked(&email)), email }))
    }

    async fn link_external(&self, host: &str, email: &str, provider: SocialProvider, code: &str) -> SignInResult<bool> {
        Ok(truthy(&self.ask("linkExternal", vec![json!(host), json!(email), json!(provider.as_str()), json!(code)]).await?))
    }

    async fn identify_externally(&self, host: &str, provider: SocialProvider, code: &str) -> Optional<Option<ExternalPerson>> {
        Some(match self.ask("identifyExternally", vec![json!(host), json!(provider.as_str()), json!(code)]).await {
            Ok(answer) => or_null(&answer, |a| {
                Ok(ExternalPerson {
                    email: field("identifyExternally", a, "email")?,
                    name: a.get("name").and_then(Value::as_str).map(str::to_owned),
                    verified: a.get("verified").is_some_and(truthy),
                })
            }),
            Err(error) => Err(error),
        })
    }

    async fn social_providers(&self, host: &str) -> Optional<Vec<SocialProvider>> {
        Some(match self.ask("socialProviders", vec![json!(host)]).await {
            Ok(answer) => match answer.as_array() {
                Some(items) => Ok(items.iter().filter_map(Value::as_str).filter_map(SocialProvider::parse).collect()),
                None => Err(shape("socialProviders", &answer)),
            },
            Err(error) => Err(error),
        })
    }

    async fn start_external(&self, host: &str, provider: &str, success: &str, failure: &str) -> Optional<Option<String>> {
        Some(match self.ask("startExternal", vec![json!(host), json!(provider), json!({ "success": success, "failure": failure })]).await {
            Ok(answer) => or_null(&answer, |a| field("startExternal", a, "url")),
            Err(error) => Err(error),
        })
    }

    async fn start_passkey_check(&self, host: &str, email: &str) -> Optional<Option<PasskeyCheck>> {
        Some(match self.ask("startPasskeyCheck", vec![json!(host), json!(email)]).await {
            Ok(answer) => or_null(&answer, |a| Ok(PasskeyCheck { session: field("startPasskeyCheck", a, "session")?, options: a.get("options").cloned().unwrap_or(Value::Null) })),
            Err(error) => Err(error),
        })
    }

    async fn start_passkey(&self, host: &str, email: &str) -> Optional<Option<PasskeyStart>> {
        Some(match self.ask("startPasskey", vec![json!(host), json!(email)]).await {
            Ok(answer) => or_null(&answer, |a| Ok(PasskeyStart { passkey_id: field("startPasskey", a, "passkeyId")?, options: a.get("options").cloned().unwrap_or(Value::Null) })),
            Err(error) => Err(error),
        })
    }

    async fn add_passkey(&self, host: &str, email: &str, registration: &Value) -> SignInResult<bool> {
        Ok(truthy(&self.ask("addPasskey", vec![json!(host), json!(email), registration.clone()]).await?))
    }

    async fn check_passkey(&self, host: &str, email: &str, assertion: &Value) -> SignInResult<Option<CheckedSession>> {
        Ok(truthy(&self.ask("checkPasskey", vec![json!(host), json!(email), assertion.clone()]).await?).then(|| checked(email)))
    }

    async fn refuse(&self, host: &str) -> Optional<()> {
        Some(self.ask("refuse", vec![json!(host)]).await.map(|_| ()))
    }

    async fn auth_request(&self, host: &str, id: &str) -> Optional<Option<PendingSignIn>> {
        Some(match self.ask("authRequest", vec![json!(host), json!(id)]).await {
            Ok(answer) => or_null(&answer, |a| {
                Ok(PendingSignIn { client_id: field("authRequest", a, "clientId")?, redirect_uri: a.get("redirectUri").and_then(Value::as_str).map(str::to_owned) })
            }),
            Err(error) => Err(error),
        })
    }

    async fn finish_sign_in(&self, host: &str, id: &str, session: &CheckedSession) -> Optional<Option<String>> {
        Some(match self.ask("finishSignIn", vec![json!(host), json!(id), json!(session.id)]).await {
            Ok(answer) => or_null(&answer, |a| field("finishSignIn", a, "callbackUrl")),
            Err(error) => Err(error),
        })
    }

    async fn finish_sign_in_vouched(&self, host: &str, id: &str, email: &str) -> Optional<Option<String>> {
        Some(match self.ask("finishSignInVouched", vec![json!(host), json!(id), json!(email)]).await {
            Ok(answer) => or_null(&answer, |a| field("finishSignInVouched", a, "callbackUrl")),
            Err(error) => Err(error),
        })
    }
}
