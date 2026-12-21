// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use serde::de::{DeserializeOwned, Error as _};
use serde::ser::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

pub mod account;
pub mod ai;
pub mod billing;
pub mod brands;
pub mod conversations;
pub mod email;
pub mod marketing;
pub mod media;
pub mod payments;
pub mod phone;
pub mod platform;
pub mod records;
pub mod relay;
pub mod reporting;
pub mod sites;
pub mod twilio;
pub mod wallet;

pub(crate) fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(deserializer: D) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(deserializer).map(Some)
}

#[derive(Clone, Debug, PartialEq)]
pub enum Done<T, N = Refused> {
    Ok(T),
    Not(N),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Nothing {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refused {
    pub reason: String,
}

impl<T> Done<T, Refused> {
    pub fn refused(reason: impl Into<String>) -> Self {
        Self::Not(Refused { reason: reason.into() })
    }
}

impl<T: Serialize, N: Serialize> Serialize for Done<T, N> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let (ok, fields) = match self {
            Self::Ok(value) => (true, serde_json::to_value(value)),
            Self::Not(value) => (false, serde_json::to_value(value)),
        };
        let mut out = Map::new();
        out.insert("ok".into(), Value::Bool(ok));
        match fields.map_err(S::Error::custom)? {
            Value::Object(fields) => out.extend(fields),
            Value::Null => {}
            other => return Err(S::Error::custom(format!("an outcome holds fields, not {other}"))),
        }
        Value::Object(out).serialize(serializer)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum OrRefused<T> {
    Given(T),
    Refused(Refused),
}

impl<T: Serialize> Serialize for OrRefused<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Given(value) => value.serialize(serializer),
            Self::Refused(refused) => Done::<Nothing, Refused>::Not(refused.clone()).serialize(serializer),
        }
    }
}

impl<'de, T: DeserializeOwned> Deserialize<'de> for OrRefused<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if value.get("ok") == Some(&Value::Bool(false)) {
            return serde_json::from_value(value).map(Self::Refused).map_err(D::Error::custom);
        }
        serde_json::from_value(value).map(Self::Given).map_err(D::Error::custom)
    }
}

impl<'de, T: DeserializeOwned, N: DeserializeOwned> Deserialize<'de> for Done<T, N> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value.get("ok") {
            Some(Value::Bool(true)) => serde_json::from_value(value).map(Self::Ok).map_err(D::Error::custom),
            Some(Value::Bool(false)) => serde_json::from_value(value).map(Self::Not).map_err(D::Error::custom),
            _ => Err(D::Error::custom("an outcome carries ok: true or ok: false")),
        }
    }
}
