// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base::record::ID;
use madops_base::z::{self, Schema};

pub fn id() -> Schema {
    ID.clone()
}

pub fn instant() -> Schema {
    z::bounded_offset_instant()
}

pub fn currency() -> Schema {
    z::string().regex("^[A-Z]{3}$", None)
}

pub fn money() -> Schema {
    z::object([("amountMicros", z::number().int()), ("currency", currency())])
}

pub fn percent() -> Schema {
    z::number().min(0).max(1000)
}

pub fn commission_input() -> Schema {
    z::object([
        ("type", z::enumeration(&["percent", "fixed"])),
        ("percent", percent().optional()),
        ("amount", money().optional()),
        ("per", z::enumeration(&["sale", "contact"]).optional()),
    ])
}

pub fn commission() -> Schema {
    z::object([
        ("type", z::enumeration(&["percent", "fixed"])),
        ("percent", z::number().nullable()),
        ("amount", money().nullable()),
        ("per", z::enumeration(&["sale", "contact"])),
    ])
}

pub fn duration() -> Schema {
    z::object([("kind", z::enumeration(&["first", "months", "lifetime"])), ("months", z::number().int().min(1).max(120).optional())])
}

pub fn level() -> Schema {
    z::object([("percent", percent())])
}

pub fn rate_step() -> Schema {
    z::object([("afterSales", z::number().int().min(1).max(1_000_000)), ("percent", percent())])
}

pub fn affiliate_program() -> Schema {
    z::object([
        ("id", id()),
        ("name", z::string()),
        ("productIds", z::array(id())),
        ("offerIds", z::array(id())),
        ("commission", commission()),
        ("duration", z::object([("kind", z::enumeration(&["first", "months", "lifetime"])), ("months", z::number().int().nullable())])),
        ("referralWindowDays", z::number().int()),
        ("landingUrl", z::string().nullable()),
        ("waitingDays", z::number().int()),
        ("levels", z::array(z::object([("percent", z::number())]))),
        ("rateSteps", z::array(z::object([("afterSales", z::number().int()), ("percent", z::number())]))),
        ("affiliates", z::number().int()),
        ("createdAt", instant()),
    ])
}

pub fn affiliate_status() -> Schema {
    z::enumeration(&["active", "paused", "removed"])
}

pub fn affiliate() -> Schema {
    z::object([
        ("id", id()),
        ("programId", id()),
        ("contactId", id()),
        ("firstName", z::string().nullable()),
        ("status", affiliate_status()),
        ("referralUrl", z::string()),
        ("recruitUrl", z::string()),
        ("coupon", z::string().nullable()),
        ("parentAffiliateId", id().nullable()),
        ("payoutEmail", z::string().nullable()),
        ("ownerId", id().nullable()),
        ("tags", z::array(z::string())),
        ("sales", z::number().int()),
        ("owed", money()),
        ("paid", money()),
        ("createdAt", instant()),
    ])
}

pub fn commission_status() -> Schema {
    z::enumeration(&["pending", "payable", "paid", "reversed", "void"])
}

pub fn commission_out() -> Schema {
    z::object([
        ("id", id()),
        ("affiliateId", id()),
        ("programId", id()),
        ("level", z::number().int()),
        ("customerFirstName", z::string().nullable()),
        ("amount", money()),
        ("commission", money()),
        ("rate", z::union(vec![z::object([("percent", z::number())]), z::object([("amount", money())])])),
        ("status", commission_status()),
        ("earnedAt", instant()),
        ("payableAt", instant()),
        ("paymentId", id().nullable()),
        ("payoutId", id().nullable()),
    ])
}

pub fn payout() -> Schema {
    z::object([
        ("id", id()),
        ("affiliateId", id()),
        ("amount", money()),
        ("method", z::enumeration(&["provider", "outside"])),
        ("status", z::enumeration(&["pending", "paid", "failed"])),
        ("reason", z::string().nullable()),
        ("commissionIds", z::array(id())),
        ("createdAt", instant()),
    ])
}
