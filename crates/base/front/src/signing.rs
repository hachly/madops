// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use madops_base_core::error::Error;
use rsa::pkcs1::DecodeRsaPrivateKey;
use rsa::pkcs8::DecodePrivateKey;
use rsa::sha2::{Digest, Sha256};
use rsa::{Pkcs1v15Sign, RsaPrivateKey, rand_core::OsRng};

pub struct RsaSigner(RsaPrivateKey);

impl RsaSigner {
    pub fn from_pem(pem: &str) -> Result<Self, Error> {
        let pem = pem.trim();
        let key = RsaPrivateKey::from_pkcs8_pem(pem)
            .or_else(|_| RsaPrivateKey::from_pkcs1_pem(pem))
            .map_err(|_| Error::other("Invalid RSA private key"))?;
        Ok(Self(key))
    }

    pub fn sign_sha256(&self, message: &[u8]) -> Result<Vec<u8>, Error> {
        self.0
            .sign_with_rng(&mut OsRng, Pkcs1v15Sign::new::<Sha256>(), &Sha256::digest(message))
            .map_err(|e| Error::other(e.to_string()))
    }
}

pub fn rsa_sha256_base64url(pem: &str, message: &[u8]) -> Result<String, Error> {
    Ok(URL_SAFE_NO_PAD.encode(RsaSigner::from_pem(pem)?.sign_sha256(message)?))
}
