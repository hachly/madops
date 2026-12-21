// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::ops::Deref;
use std::sync::Arc;

use madops_base::seams::declared::phone::{AcceptedDocument, BundleDocument, BundleRequirements, Carrier, NumberType};
use serde_json::{Value, json};

pub const OPTIONAL: [&str; 6] = ["joinCampaign", "useCases", "withdraw", "softphoneToken", "callCountries", "senderName"];

#[derive(Clone)]
pub struct PhoneCarrier {
    pub inner: Arc<dyn Carrier>,
    pub optional: Arc<Vec<String>>,
}

impl PhoneCarrier {
    pub fn new(inner: Arc<dyn Carrier>, optional: &[&str]) -> Self {
        Self { inner, optional: Arc::new(optional.iter().map(|m| (*m).to_owned()).collect()) }
    }

    pub fn offers(&self, method: &str) -> bool {
        !OPTIONAL.contains(&method) || self.optional.iter().any(|m| m == method)
    }
}

impl Deref for PhoneCarrier {
    type Target = dyn Carrier;

    fn deref(&self) -> &Self::Target {
        self.inner.as_ref()
    }
}

pub fn call_fallback_answer() -> Value {
    json!({ "data": { "instructions": "<Say>We cannot take your call right now. Please try again later.</Say><Hangup/>" } })
}

pub const REFUSING: [&str; 14] = [
    "buy",
    "move",
    "emergencyAddress",
    "joinCampaign",
    "withdraw",
    "brand",
    "call",
    "whatsAppNumber",
    "requestWhatsAppCallPermission",
    "control",
    "drop",
    "portOutPin",
    "callCountries",
    "senderName",
];

pub const CARRIER_SEAM_NAME: &str = "phone.carrier";

pub const CARRIER_SEAM_METHODS: [&str; 27] = [
    "openAccount",
    "search",
    "offered",
    "buy",
    "release",
    "restore",
    "move",
    "emergencyAddress",
    "submit",
    "requirements",
    "joinCampaign",
    "useCases",
    "withdraw",
    "confirm",
    "brand",
    "lookup",
    "call",
    "whatsAppNumber",
    "whatsAppCallPermission",
    "requestWhatsAppCallPermission",
    "control",
    "drop",
    "verificationCall",
    "portOutPin",
    "softphoneToken",
    "callCountries",
    "senderName",
];

const COUNTRIES: [(&str, &str); 45] = [
    ("353", "IE"),
    ("351", "PT"),
    ("358", "FI"),
    ("420", "CZ"),
    ("971", "AE"),
    ("972", "IL"),
    ("20", "EG"),
    ("27", "ZA"),
    ("30", "GR"),
    ("31", "NL"),
    ("32", "BE"),
    ("33", "FR"),
    ("34", "ES"),
    ("36", "HU"),
    ("39", "IT"),
    ("40", "RO"),
    ("41", "CH"),
    ("43", "AT"),
    ("44", "GB"),
    ("45", "DK"),
    ("46", "SE"),
    ("47", "NO"),
    ("48", "PL"),
    ("49", "DE"),
    ("51", "PE"),
    ("52", "MX"),
    ("54", "AR"),
    ("55", "BR"),
    ("56", "CL"),
    ("57", "CO"),
    ("60", "MY"),
    ("61", "AU"),
    ("62", "ID"),
    ("63", "PH"),
    ("64", "NZ"),
    ("65", "SG"),
    ("66", "TH"),
    ("81", "JP"),
    ("82", "KR"),
    ("84", "VN"),
    ("86", "CN"),
    ("90", "TR"),
    ("91", "IN"),
    ("1", "US"),
    ("7", "KZ"),
];

pub fn country_of(number: &str) -> Option<&'static str> {
    let digits = number.strip_prefix('+').unwrap_or(number);
    COUNTRIES.iter().find(|(code, _)| digits.starts_with(code)).map(|(_, country)| *country)
}

pub fn country_code_of(country: &str) -> Option<&'static str> {
    COUNTRIES.iter().find(|(_, c)| *c == country).map(|(code, _)| *code)
}

pub fn number_type_of(number: &str) -> NumberType {
    let toll_free = ["+1800", "+1833", "+1844", "+1855", "+1866", "+1877", "+1888"].iter().any(|p| number.starts_with(p));
    if toll_free {
        NumberType::TollFree
    } else if country_of(number) != Some("US") && number.starts_with("+447") {
        NumberType::Mobile
    } else {
        NumberType::Local
    }
}

pub fn simulated_requirements(country: &str) -> Option<BundleRequirements> {
    let kinds: &[&str] = match country {
        "GB" | "FR" | "AU" => &["proof-of-address"],
        "DE" => &["proof-of-address", "business-registration"],
        _ => return None,
    };
    let documents = kinds
        .iter()
        .map(|kind| {
            let (label, description) = match *kind {
                "proof-of-address" => ("Proof of address", "A utility bill or bank statement for the business address from the last 3 months."),
                "business-registration" => ("Business registration", "The business's registration certificate or an extract from the business register."),
                other => (other, ""),
            };
            BundleDocument {
                key: (*kind).to_owned(),
                label: label.to_owned(),
                description: description.to_owned(),
                accepted: vec![AcceptedDocument { document_type: (*kind).to_owned(), label: label.to_owned(), file: true, fields: vec!["address_sids".to_owned()] }],
            }
        })
        .collect();
    Some(BundleRequirements { fields: Vec::new(), documents, name_field: None, address_in: Some(country.to_owned()), answered: None })
}

#[cfg(feature = "harness")]
pub mod harness {
    use std::sync::Arc;

    use madops_base::error::Error;
    use madops_base::harness::HarnessBridge;
    use madops_base::seams::declared::phone::SoleProprietorConfirms;
    use madops_base::seams::declared::phone::bridged::BridgedCarrier;
    use madops_base::seams::networks::bridge::call;
    use serde_json::Value;

    use super::{OPTIONAL, PhoneCarrier};

    #[derive(Clone)]
    pub struct HarnessFiles {
        pub store: bool,
        pub links: Option<Arc<dyn HarnessBridge>>,
    }

    pub async fn describe(bridge: Arc<dyn HarnessBridge>) -> Result<(PhoneCarrier, HarnessFiles), Error> {
        let described = call(bridge.as_ref(), "fakes/carrier/describe", Vec::new()).await.map_err(|thrown| Error::other(thrown.message))?;
        let provider = described.get("provider").and_then(Value::as_str).unwrap_or("carrier").to_owned();
        let optional: Vec<&str> = OPTIONAL
            .iter()
            .copied()
            .filter(|m| described.get("optional").and_then(Value::as_array).is_some_and(|list| list.iter().any(|v| v.as_str() == Some(m))))
            .collect();
        let confirms = match described.get("soleProprietorConfirms").and_then(Value::as_str) {
            Some("code") => Some(SoleProprietorConfirms::Code),
            Some("reply") => Some(SoleProprietorConfirms::Reply),
            _ => None,
        };
        let carrier = PhoneCarrier::new(Arc::new(BridgedCarrier::new(bridge.clone(), &provider, &optional, confirms)), &optional);
        let files = HarnessFiles {
            store: described["files"] == true,
            links: (described["links"] == true).then_some(bridge),
        };
        Ok((carrier, files))
    }
}
