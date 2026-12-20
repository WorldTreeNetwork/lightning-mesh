// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 World Tree Network Foundation and the Lightning Mesh contributors
// Lightning Mesh is dual-licensed (AGPL-3.0-or-later or commercial); see LICENSE
// and COMMERCIAL-LICENSE.md at the repository root.

//! ACME account key and RFC 7515 flattened JWS (ES256), plus the HS256 inner
//! JWS of RFC 8555 §7.3.4 external account binding.
//!
//! The account key authenticates a gateway to a certificate authority. It is
//! not a TLS key and not a mesh key. Nothing here formats key material for
//! display: the types deliberately have no `Debug`.

use std::{fs, io, path::Path};

use data_encoding::BASE64URL_NOPAD;
use ring::{
    digest, hmac,
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair},
};
use serde_json::{Value, json};

pub(crate) fn b64(bytes: &[u8]) -> String {
    BASE64URL_NOPAD.encode(bytes)
}

/// An ECDSA P-256 ACME account key.
pub struct AccountKey {
    pair: EcdsaKeyPair,
    rng: SystemRandom,
}

impl AccountKey {
    /// A fresh key and its PKCS#8 encoding, for the caller to store.
    pub fn generate() -> io::Result<(Self, Vec<u8>)> {
        let rng = SystemRandom::new();
        let document = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)
            .map_err(|_| io::Error::other("account key generation failed"))?;
        let key = Self::from_pkcs8(document.as_ref())?;
        Ok((key, document.as_ref().to_vec()))
    }

    pub fn from_pkcs8(pkcs8: &[u8]) -> io::Result<Self> {
        let rng = SystemRandom::new();
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8, &rng)
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "account key is not a P-256 PKCS#8 key",
                )
            })?;
        Ok(Self { pair, rng })
    }

    /// Load the PKCS#8 key at `path`, creating it (mode 0600) when absent.
    /// A file that exists but does not parse is an error, never overwritten.
    pub fn load_or_create(path: &Path) -> io::Result<Self> {
        match fs::read(path) {
            Ok(bytes) => Self::from_pkcs8(&bytes),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                let (key, pkcs8) = Self::generate()?;
                crate::install::write_private(path, &pkcs8)?;
                Ok(key)
            }
            Err(err) => Err(err),
        }
    }

    fn coordinates(&self) -> (String, String) {
        // Uncompressed SEC1 point: 0x04 || X (32) || Y (32).
        let point = self.pair.public_key().as_ref();
        (b64(&point[1..33]), b64(&point[33..65]))
    }

    pub fn jwk(&self) -> Value {
        let (x, y) = self.coordinates();
        json!({"crv": "P-256", "kty": "EC", "x": x, "y": y})
    }

    /// RFC 7638 thumbprint: SHA-256 over the required members in lexical order.
    pub fn thumbprint(&self) -> String {
        let (x, y) = self.coordinates();
        let canonical = format!(r#"{{"crv":"P-256","kty":"EC","x":"{x}","y":"{y}"}}"#);
        b64(digest::digest(&digest::SHA256, canonical.as_bytes()).as_ref())
    }

    /// Flattened JWS. `payload` of `None` is the empty payload of POST-as-GET.
    pub(crate) fn jws(&self, protected: &Value, payload: Option<&Value>) -> io::Result<String> {
        let protected = b64(protected.to_string().as_bytes());
        let payload = payload
            .map(|value| b64(value.to_string().as_bytes()))
            .unwrap_or_default();
        let signature = self
            .pair
            .sign(&self.rng, format!("{protected}.{payload}").as_bytes())
            .map_err(|_| io::Error::other("JWS signing failed"))?;
        Ok(
            json!({"protected": protected, "payload": payload, "signature": b64(signature.as_ref())})
                .to_string(),
        )
    }
}

/// Credentials an issuer hands out to tie an ACME account to a customer
/// account (ZeroSSL and Google Trust Services require this).
pub struct ExternalAccountBinding {
    key_id: String,
    hmac_key: Vec<u8>,
}

impl ExternalAccountBinding {
    /// `hmac_key` is the issuer's base64url text, with or without padding.
    pub fn new(key_id: impl Into<String>, hmac_key: &str) -> io::Result<Self> {
        let hmac_key = BASE64URL_NOPAD
            .decode(hmac_key.trim().trim_end_matches('=').as_bytes())
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "external account binding key is not base64url",
                )
            })?;
        let key_id = key_id.into();
        if key_id.is_empty() || hmac_key.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "external account binding needs a key id and a key",
            ));
        }
        Ok(Self { key_id, hmac_key })
    }

    /// Read the HMAC key from a file so it never appears in argv or config.
    pub fn from_file(key_id: impl Into<String>, path: &Path) -> io::Result<Self> {
        Self::new(key_id, &fs::read_to_string(path)?)
    }

    /// The `externalAccountBinding` member of a newAccount request.
    pub(crate) fn bind(&self, account: &AccountKey, new_account_url: &str) -> Value {
        let protected = b64(
            json!({"alg": "HS256", "kid": self.key_id, "url": new_account_url})
                .to_string()
                .as_bytes(),
        );
        let payload = b64(account.jwk().to_string().as_bytes());
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.hmac_key);
        let tag = hmac::sign(&key, format!("{protected}.{payload}").as_bytes());
        json!({"protected": protected, "payload": payload, "signature": b64(tag.as_ref())})
    }
}

#[cfg(test)]
mod tests {
    use ring::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey};

    use super::*;

    fn unb64(text: &str) -> Vec<u8> {
        BASE64URL_NOPAD.decode(text.as_bytes()).unwrap()
    }

    #[test]
    fn jws_signature_verifies_against_the_published_jwk() {
        let (key, pkcs8) = AccountKey::generate().unwrap();
        let reloaded = AccountKey::from_pkcs8(&pkcs8).unwrap();
        assert_eq!(key.thumbprint(), reloaded.thumbprint());
        assert_eq!(key.thumbprint().len(), 43);

        let protected = json!({"alg": "ES256", "nonce": "n", "url": "https://ca.example/x"});
        for payload in [Some(json!({"a": 1})), None] {
            let jws: Value =
                serde_json::from_str(&key.jws(&protected, payload.as_ref()).unwrap()).unwrap();
            let signed = format!(
                "{}.{}",
                jws["protected"].as_str().unwrap(),
                jws["payload"].as_str().unwrap()
            );
            assert_eq!(jws["payload"] == "", payload.is_none());
            let jwk = key.jwk();
            let mut point = vec![4];
            point.extend(unb64(jwk["x"].as_str().unwrap()));
            point.extend(unb64(jwk["y"].as_str().unwrap()));
            UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, point)
                .verify(
                    signed.as_bytes(),
                    &unb64(jws["signature"].as_str().unwrap()),
                )
                .unwrap();
        }
    }

    #[test]
    fn jws_thumbprint_matches_the_rfc_7638_construction() {
        let (key, _) = AccountKey::generate().unwrap();
        let jwk = key.jwk();
        // serde_json orders object keys lexically, as RFC 7638 requires.
        let expected = b64(digest::digest(&digest::SHA256, jwk.to_string().as_bytes()).as_ref());
        assert_eq!(key.thumbprint(), expected);
    }

    #[test]
    fn jws_external_account_binding_is_hs256_over_the_account_jwk() {
        let (key, _) = AccountKey::generate().unwrap();
        // Padded and unpadded issuer text decode to the same key.
        for text in ["c2VjcmV0LWtleQ", "c2VjcmV0LWtleQ==\n"] {
            let eab = ExternalAccountBinding::new("kid-1", text).unwrap();
            let bound = eab.bind(&key, "https://ca.example/new-acct");
            let protected: Value =
                serde_json::from_slice(&unb64(bound["protected"].as_str().unwrap())).unwrap();
            assert_eq!(
                protected,
                json!({"alg": "HS256", "kid": "kid-1", "url": "https://ca.example/new-acct"})
            );
            let payload: Value =
                serde_json::from_slice(&unb64(bound["payload"].as_str().unwrap())).unwrap();
            assert_eq!(payload, key.jwk());
            let signed = format!(
                "{}.{}",
                bound["protected"].as_str().unwrap(),
                bound["payload"].as_str().unwrap()
            );
            hmac::verify(
                &hmac::Key::new(hmac::HMAC_SHA256, b"secret-key"),
                signed.as_bytes(),
                &unb64(bound["signature"].as_str().unwrap()),
            )
            .unwrap();
        }
        assert!(ExternalAccountBinding::new("", "c2VjcmV0").is_err());
        assert!(ExternalAccountBinding::new("kid", "not base64 !").is_err());
    }

    #[test]
    fn jws_account_key_file_is_created_private_and_reused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("acme-account.p8");
        let first = AccountKey::load_or_create(&path).unwrap();
        let second = AccountKey::load_or_create(&path).unwrap();
        assert_eq!(first.thumbprint(), second.thumbprint());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        fs::write(&path, b"garbage").unwrap();
        assert!(AccountKey::load_or_create(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"garbage");
    }
}
