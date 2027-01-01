// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use std::sync::LazyLock;

use madops_base::{
    seams::declared::wallet::{RateMargin, RatePart, SupplierRate},
    shared::js_regex::js_regex,
};

pub(crate) const REVIEWED: &str = "2026-11-29";
const SMS_US: &str = "https://www.twilio.com/en-us/sms/pricing/us";
const SMS_CA: &str = "https://www.twilio.com/en-us/sms/pricing/ca";
const VOICE_US: &str = "https://www.twilio.com/en-us/voice/pricing/us";
const CONFERENCE: &str = "https://www.twilio.com/en-us/voice/conference/pricing";
const FAILED_TEXT: &str = "https://www.twilio.com/en-us/changelog/twilio-will-bill-for-failed-messages-starting-september-30--2024";
const A2P: &str = "https://support.twilio.com/hc/en-us/articles/1260803965530";
const LOOKUP: &str = "https://www.twilio.com/en-us/user-authentication-identity/pricing/lookup";

pub(crate) const NO_TEXT_FEE_COUNTRIES: &[&str] = &[
    "AT", "BE", "BG", "CY", "CZ", "DE", "DK", "EE", "ES", "FI", "FR", "GB", "GE", "GR", "HR", "HU",
    "IE", "IT", "LT", "LU", "LV", "MT", "NL", "PL", "PT", "RO", "SE", "SI", "SK",
];

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Sender {
    Local,
    TollFree,
}

impl Sender {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::TollFree => "toll-free",
        }
    }

    pub(crate) fn mms_base(self, outbound: bool) -> i64 {
        match (self, outbound) {
            (_, true) => 22_000,
            (Self::Local, false) => 16_500,
            (Self::TollFree, false) => 20_000,
        }
    }
}

pub(crate) struct CarrierFee {
    pub(crate) name: Option<&'static str>,
    pattern: Option<fancy_regex::Regex>,
    amounts: [i64; 4],
    toll_free: [i64; 4],
}

impl CarrierFee {
    pub(crate) fn amount(&self, sender: Sender, mms: bool, outbound: bool) -> i64 {
        let prices = if sender == Sender::Local {
            self.amounts
        } else {
            self.toll_free
        };
        prices[usize::from(mms) * 2 + usize::from(!outbound)]
    }
}

fn network(name: &'static str, pattern: &str, amounts: [i64; 4]) -> CarrierFee {
    CarrierFee {
        name: Some(name),
        pattern: Some(js_regex(pattern, "i").unwrap()),
        amounts,
        toll_free: amounts,
    }
}

fn other(amounts: [i64; 4]) -> CarrierFee {
    CarrierFee {
        name: None,
        pattern: None,
        amounts,
        toll_free: amounts,
    }
}

static US: LazyLock<[CarrierFee; 5]> = LazyLock::new(|| {
    [
        network(
            "AT&T",
            r"\bat&t\b|\bat\s*&\s*t\b|cingular",
            [3500, 3500, 9000, 9000],
        ),
        network(
            "T-Mobile",
            r"t-?mobile|sprint|metropcs|metro by",
            [4500, 2500, 10000, 10000],
        ),
        network("Verizon", "verizon", [5000, 0, 7000, 0]),
        CarrierFee {
            toll_free: [4500, 2500, 10000, 10000],
            ..network(
                "US Cellular",
                r"u\.?\s?s\.?\s?cellular",
                [5000, 2500, 10000, 10000],
            )
        },
        other([4200, 0, 10000, 0]),
    ]
});

static CA: LazyLock<[CarrierFee; 6]> = LazyLock::new(|| {
    [
        network("Bell & Virgin", r"\bbell\b|virgin", [8700, 0, 32300, 0]),
        network("Freedom Mobile", "freedom", [6700, 0, 8900, 0]),
        network("Rogers & Fido", "rogers|fido", [8400, 0, 17000, 0]),
        network("Telus", "telus|koodo", [7300, 0, 14600, 0]),
        network("Videotron", "vid[eé]otron", [6700, 0, 8900, 0]),
        other([6400, 0, 7900, 0]),
    ]
});

pub(crate) struct CarrierFees {
    pub(crate) source: &'static str,
    fees: &'static [CarrierFee],
}

impl CarrierFees {
    pub(crate) fn on(day: &str, country: &str) -> Option<Self> {
        if day < REVIEWED {
            return None;
        }
        match country {
            "US" => Some(Self {
                source: SMS_US,
                fees: &*US,
            }),
            "CA" => Some(Self {
                source: SMS_CA,
                fees: &*CA,
            }),
            _ => None,
        }
    }

    pub(crate) fn outbound(&self, carrier: &str) -> &CarrierFee {
        self.fees
            .iter()
            .find(|fee| {
                fee.pattern
                    .as_ref()
                    .is_none_or(|pattern| pattern.is_match(carrier).unwrap_or(false))
            })
            .unwrap()
    }

    pub(crate) fn inbound(&self, sender: Sender, mms: bool) -> &CarrierFee {
        self.fees
            .iter()
            .min_by_key(|fee| -fee.amount(sender, mms, false))
            .unwrap()
    }
}

const A2P_FEES: &[(&str, i64, &str)] = &[
    (
        "a2p.brand.standard",
        46_000_000,
        "A standard brand's registration and its secondary vetting",
    ),
    (
        "a2p.brand.low-volume",
        4_500_000,
        "A low-volume standard brand's registration",
    ),
    (
        "a2p.brand.sole-proprietor",
        4_500_000,
        "A sole proprietor brand's registration",
    ),
    (
        "a2p.brand.vetting",
        41_500_000,
        "A brand's secondary vetting",
    ),
    ("a2p.brand.appeal", 11_000_000, "A brand's vetting appeal"),
    (
        "a2p.brand.authentication-retry",
        12_500_000,
        "A public company brand's Authentication+ retry",
    ),
    (
        "a2p.campaign",
        15_000_000,
        "A campaign's vetting, at each submission",
    ),
    (
        "a2p.campaign.month.standard",
        10_000_000,
        "A standard campaign's month",
    ),
    (
        "a2p.campaign.month.low-volume",
        1_500_000,
        "A low-volume mixed campaign's month",
    ),
    (
        "a2p.campaign.month.sole-proprietor",
        2_000_000,
        "A sole proprietor campaign's month",
    ),
    (
        "a2p.campaign.month.charity",
        3_000_000,
        "A charity campaign's month",
    ),
    (
        "a2p.campaign.month.emergency",
        5_000_000,
        "An emergency services campaign's month",
    ),
    (
        "a2p.campaign.month.agents-franchises",
        30_000_000,
        "An agents and franchises campaign's month",
    ),
];

const CONFERENCE_RATES: &[(&str, &str, i64)] = &[
    ("us1", "the US", 1800),
    ("us2", "the US", 1800),
    ("ie1", "Dublin", 2500),
    ("de1", "Frankfurt", 2500),
    ("jp1", "Tokyo", 3000),
    ("sg1", "Singapore", 3000),
    ("au1", "Sydney", 3000),
    ("br1", "São Paulo", 4000),
];

pub(crate) fn own_fee_rates(day: &str) -> Vec<SupplierRate> {
    let mut rates = vec![];
    let mut add = |item: &str, cost: i64, unit: &str, label: &str, source: &str| {
        rates.push(SupplierRate {
            item: item.into(),
            cost,
            per: None,
            margin: if source == A2P {
                RateMargin::Fees
            } else {
                RateMargin::Usage
            },
            unit: unit.into(),
            currency: "USD".into(),
            label: label.into(),
            scope: "fees".into(),
            route: None,
            parts: vec![RatePart {
                amount: cost,
                what: label.into(),
                source: source.into(),
                at: REVIEWED.into(),
            }],
        })
    };
    if day >= "2025-08-01" {
        for &(item, cost, label) in A2P_FEES {
            let unit = if item.starts_with("a2p.campaign.month.") {
                "month"
            } else {
                "fee"
            };
            add(item, cost, unit, label, A2P);
        }
    }
    if day >= REVIEWED {
        add(
            "lookup",
            8000,
            "lookup",
            "A phone number's carrier and line type",
            LOOKUP,
        );
        add(
            "voice.app",
            4000,
            "minute",
            "A minute of the leg a person (in the app) or an AI agent (over SIP) is on",
            VOICE_US,
        );
        let mut dearest = 0;
        for &(region, place, cost) in CONFERENCE_RATES {
            dearest = dearest.max(cost);
            add(
                &format!("voice.conference.{region}"),
                cost,
                "minute",
                &format!("A participant's minute in a call's conference mixed in {place}"),
                CONFERENCE,
            );
        }
        add(
            "voice.conference",
            dearest,
            "minute",
            "A participant's minute in a call's conference whose region could not be read: the dearest region's",
            CONFERENCE,
        );
    }
    if day >= "2024-09-30" {
        add(
            "sms.failed",
            1000,
            "message",
            "A text the carrier reported failed: its processing fee",
            FAILED_TEXT,
        );
    }
    if day >= REVIEWED {
        add(
            "voice.amd",
            7500,
            "call",
            "Answering machine detection on a call we place",
            VOICE_US,
        );
        add(
            "voice.recording",
            2500,
            "minute",
            "A minute of a call's or a voicemail's recording",
            VOICE_US,
        );
    }
    if day >= "2026-12-01" {
        add(
            "voice.transcript.live",
            27000,
            "minute",
            "A minute of a call's live transcript",
            VOICE_US,
        );
    }
    rates
}
