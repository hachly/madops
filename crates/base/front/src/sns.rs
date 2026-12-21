// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use madops_base_core::error::Error;
use madops_base_core::js::node_base64;
use rsa::pkcs8::DecodePublicKey;
use rsa::sha2::{Digest, Sha256};
use rsa::{Pkcs1v15Sign, RsaPublicKey};
use sha1::Sha1;
use x509_parser::parse_x509_certificate;
use x509_parser::pem::Pem;

#[derive(Clone)]
pub struct SnsCertificate {
    pub valid_from_ms: i64,
    pub valid_to_ms: i64,
    key: Option<RsaPublicKey>,
}

impl SnsCertificate {
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        let pem;
        let der = if bytes.first() == Some(&0x30) {
            bytes
        } else {
            pem = Pem::iter_from_buffer(bytes)
                .find(|entry| entry.as_ref().is_ok_and(|part| part.label == "CERTIFICATE") || entry.is_err())
                .ok_or_else(|| Error::other("error:0480006C:PEM routines::no start line"))?
                .map_err(|_| Error::other("error:04800064:PEM routines::bad base64 decode"))?;
            &pem.contents
        };
        let (_, cert) = parse_x509_certificate(der).map_err(|_| Error::other("error:0680009B:asn1 encoding routines::too long"))?;
        Ok(Self {
            valid_from_ms: cert.validity().not_before.timestamp() * 1000,
            valid_to_ms: cert.validity().not_after.timestamp() * 1000,
            key: RsaPublicKey::from_public_key_der(cert.public_key().raw).ok(),
        })
    }

    pub fn valid_at(&self, now_ms: i64) -> bool {
        (self.valid_from_ms..=self.valid_to_ms).contains(&now_ms)
    }

    pub fn verify(&self, version: &str, string_to_sign: &str, signature: &str) -> bool {
        let Some(key) = &self.key else { return false };
        let signature = node_base64(signature);
        match version {
            "1" => key.verify(Pkcs1v15Sign::new::<Sha1>(), &Sha1::digest(string_to_sign), &signature),
            "2" => key.verify(Pkcs1v15Sign::new::<Sha256>(), &Sha256::digest(string_to_sign), &signature),
            _ => return false,
        }
        .is_ok()
    }
}
