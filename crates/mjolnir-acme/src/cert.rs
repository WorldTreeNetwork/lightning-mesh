// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 World Tree Network Foundation and the Lightning Mesh contributors
// Lightning Mesh is dual-licensed (AGPL-3.0-or-later or commercial); see LICENSE
// and COMMERCIAL-LICENSE.md at the repository root.

//! Host-local TLS key, its PKCS#10 request, and the certificate fields the
//! installer and the renewal policy read. The TLS key is generated here, on
//! the serving host, and is only ever written to that host's own disk.
//!
//! Reading a certificate here is not path validation: browsers do that. It
//! answers "is this the certificate for my key and my name, and until when".

use std::io;

use data_encoding::{BASE64, BASE64URL_NOPAD};
use ring::{
    rand::SystemRandom,
    signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair},
};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer, pem::PemObject};
use thiserror::Error;

use crate::der::{self, concat, tlv};

const OID_EC_PUBLIC_KEY: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
const OID_PRIME256V1: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
const OID_ECDSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
const OID_EXTENSION_REQUEST: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x09, 0x0e];
const OID_SUBJECT_ALT_NAME: &[u8] = &[0x55, 0x1d, 0x11];
const OID_AUTHORITY_KEY_ID: &[u8] = &[0x55, 0x1d, 0x23];
const DNS_NAME: u8 = 0x82;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CertError {
    #[error("no PEM certificate found")]
    NoCertificate,
    #[error("certificate is not well-formed X.509 DER")]
    Malformed,
    #[error("PEM private key is not a P-256 PKCS#8 key")]
    Key,
}

/// An ECDSA P-256 TLS key that stays on this host. No `Debug`.
pub struct HostKey {
    pkcs8: Vec<u8>,
    pair: EcdsaKeyPair,
    rng: SystemRandom,
}

impl HostKey {
    pub fn generate() -> io::Result<Self> {
        let rng = SystemRandom::new();
        let document = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)
            .map_err(|_| io::Error::other("TLS key generation failed"))?;
        Self::from_pkcs8(document.as_ref()).map_err(io::Error::other)
    }

    pub fn from_pkcs8(pkcs8: &[u8]) -> Result<Self, CertError> {
        let rng = SystemRandom::new();
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8, &rng)
            .map_err(|_| CertError::Key)?;
        Ok(Self {
            pkcs8: pkcs8.to_vec(),
            pair,
            rng,
        })
    }

    pub fn from_pem(pem: &[u8]) -> Result<Self, CertError> {
        let key = PrivatePkcs8KeyDer::from_pem_slice(pem).map_err(|_| CertError::Key)?;
        Self::from_pkcs8(key.secret_pkcs8_der())
    }

    /// `PRIVATE KEY` PEM, for the host's own key file only.
    pub fn to_pem(&self) -> String {
        pem("PRIVATE KEY", &self.pkcs8)
    }

    /// The DER SubjectPublicKeyInfo a certificate for this key must carry.
    pub fn spki_der(&self) -> Vec<u8> {
        let algorithm = tlv(
            der::SEQUENCE,
            &concat(&[
                &tlv(der::OID, OID_EC_PUBLIC_KEY),
                &tlv(der::OID, OID_PRIME256V1),
            ]),
        );
        let point = concat(&[&[0], self.pair.public_key().as_ref()]);
        tlv(
            der::SEQUENCE,
            &concat(&[&algorithm, &tlv(der::BIT_STRING, &point)]),
        )
    }

    /// A PKCS#10 request for exactly one DNS name, carried as a
    /// subjectAltName extension request under an empty subject.
    pub fn csr_der(&self, fqdn: &str) -> io::Result<Vec<u8>> {
        if fqdn.is_empty() || fqdn.len() > 253 || !fqdn.is_ascii() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "CSR name must be a non-empty ASCII DNS name",
            ));
        }
        let names = tlv(der::SEQUENCE, &tlv(DNS_NAME, fqdn.as_bytes()));
        let extension = tlv(
            der::SEQUENCE,
            &concat(&[
                &tlv(der::OID, OID_SUBJECT_ALT_NAME),
                &tlv(der::OCTET_STRING, &names),
            ]),
        );
        let attribute = tlv(
            der::SEQUENCE,
            &concat(&[
                &tlv(der::OID, OID_EXTENSION_REQUEST),
                &tlv(der::SET, &tlv(der::SEQUENCE, &extension)),
            ]),
        );
        let info = tlv(
            der::SEQUENCE,
            &concat(&[
                &tlv(der::INTEGER, &[0]),
                &tlv(der::SEQUENCE, &[]),
                &self.spki_der(),
                &tlv(0xa0, &attribute),
            ]),
        );
        let signature = self
            .pair
            .sign(&self.rng, &info)
            .map_err(|_| io::Error::other("CSR signing failed"))?;
        Ok(tlv(
            der::SEQUENCE,
            &concat(&[
                &info,
                &tlv(der::SEQUENCE, &tlv(der::OID, OID_ECDSA_SHA256)),
                &tlv(der::BIT_STRING, &concat(&[&[0], signature.as_ref()])),
            ]),
        ))
    }
}

pub(crate) fn pem(label: &str, der: &[u8]) -> String {
    let body = BASE64.encode(der);
    let mut out = format!("-----BEGIN {label}-----\n");
    for line in body.as_bytes().chunks(64) {
        out.push_str(std::str::from_utf8(line).expect("base64 is ASCII"));
        out.push('\n');
    }
    out.push_str(&format!("-----END {label}-----\n"));
    out
}

/// The fields of one certificate this crate acts on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertInfo {
    /// Unix seconds.
    pub not_before: u64,
    /// Unix seconds.
    pub not_after: u64,
    /// subjectAltName dNSName entries, lowercased.
    pub dns_names: Vec<String>,
    /// The complete DER SubjectPublicKeyInfo.
    pub spki_der: Vec<u8>,
    /// The serial number's DER INTEGER contents.
    pub serial: Vec<u8>,
    pub authority_key_id: Option<Vec<u8>>,
}

impl CertInfo {
    /// Exact-name match. Wildcards never match: this system issues none.
    pub fn covers(&self, fqdn: &str) -> bool {
        let fqdn = fqdn.to_ascii_lowercase();
        self.dns_names.contains(&fqdn)
    }

    /// RFC 9773 §4.1 certificate identifier, when the issuer set a key id.
    pub fn ari_id(&self) -> Option<String> {
        let key_id = self.authority_key_id.as_ref()?;
        Some(format!(
            "{}.{}",
            BASE64URL_NOPAD.encode(key_id),
            BASE64URL_NOPAD.encode(&self.serial)
        ))
    }
}

/// DER certificates from a PEM chain, leaf first as ACME returns them.
pub fn pem_certificates(pem: &[u8]) -> Result<Vec<Vec<u8>>, CertError> {
    let certificates: Vec<Vec<u8>> = CertificateDer::pem_slice_iter(pem)
        .map(|item| item.map(|der| der.as_ref().to_vec()))
        .collect::<Result<_, _>>()
        .map_err(|_| CertError::Malformed)?;
    if certificates.is_empty() {
        return Err(CertError::NoCertificate);
    }
    Ok(certificates)
}

pub fn parse_certificate(der: &[u8]) -> Result<CertInfo, CertError> {
    parse(der).ok_or(CertError::Malformed)
}

fn parse(mut input: &[u8]) -> Option<CertInfo> {
    let mut certificate = der::take(&mut input, der::SEQUENCE)?.1;
    if !input.is_empty() {
        return None;
    }
    let mut tbs = der::take(&mut certificate, der::SEQUENCE)?.1;
    // Optional explicit version; v3 is required for the extensions we read.
    der::take(&mut tbs, 0xa0);
    let serial = der::take(&mut tbs, der::INTEGER)?.1.to_vec();
    der::take(&mut tbs, der::SEQUENCE)?; // Signature algorithm.
    der::take(&mut tbs, der::SEQUENCE)?; // Issuer.
    let mut validity = der::take(&mut tbs, der::SEQUENCE)?.1;
    let not_before = time(&mut validity)?;
    let not_after = time(&mut validity)?;
    der::take(&mut tbs, der::SEQUENCE)?; // Subject.
    let spki_der = der::take(&mut tbs, der::SEQUENCE)?.0.to_vec();

    let mut dns_names = Vec::new();
    let mut authority_key_id = None;
    while let Some((tag, _, contents)) = der::take_any(&mut tbs) {
        if tag != 0xa3 {
            continue; // Issuer/subject unique ids.
        }
        let mut outer = contents;
        let mut extensions = der::take(&mut outer, der::SEQUENCE)?.1;
        while !extensions.is_empty() {
            let mut extension = der::take(&mut extensions, der::SEQUENCE)?.1;
            let oid = der::take(&mut extension, der::OID)?.1;
            der::take(&mut extension, der::BOOLEAN); // Optional critical flag.
            let mut value = der::take(&mut extension, der::OCTET_STRING)?.1;
            if oid == OID_SUBJECT_ALT_NAME {
                let mut names = der::take(&mut value, der::SEQUENCE)?.1;
                while let Some((tag, _, name)) = der::take_any(&mut names) {
                    if tag == DNS_NAME {
                        dns_names.push(std::str::from_utf8(name).ok()?.to_ascii_lowercase());
                    }
                }
            } else if oid == OID_AUTHORITY_KEY_ID {
                let mut fields = der::take(&mut value, der::SEQUENCE)?.1;
                while let Some((tag, _, field)) = der::take_any(&mut fields) {
                    if tag == 0x80 {
                        authority_key_id = Some(field.to_vec());
                    }
                }
            }
        }
    }
    Some(CertInfo {
        not_before,
        not_after,
        dns_names,
        spki_der,
        serial,
        authority_key_id,
    })
}

/// UTCTime (`YYMMDDHHMMSSZ`) or GeneralizedTime (`YYYYMMDDHHMMSSZ`), as RFC
/// 5280 restricts them: seconds present, always Zulu.
fn time(input: &mut &[u8]) -> Option<u64> {
    let (tag, _, text) = der::take_any(input)?;
    let text = std::str::from_utf8(text).ok()?;
    let digits = text.strip_suffix('Z')?;
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (year, rest) = match (tag, digits.len()) {
        (der::UTC_TIME, 12) => {
            let yy: i64 = digits[..2].parse().ok()?;
            (if yy >= 50 { 1900 + yy } else { 2000 + yy }, &digits[2..])
        }
        (der::GENERALIZED_TIME, 14) => (digits[..4].parse().ok()?, &digits[4..]),
        _ => return None,
    };
    let field = |index: usize| -> Option<i64> { rest[index * 2..index * 2 + 2].parse().ok() };
    let (month, day, hour, minute, second) =
        (field(0)?, field(1)?, field(2)?, field(3)?, field(4)?);
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    // Gregorian date to days since 1970-01-01, using March-based eras.
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * m + 2) / 5 + day - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    u64::try_from(days * 86_400 + hour * 3600 + minute * 60 + second).ok()
}

/// Certificates for tests, here and in crates that serve what this one
/// installs. Compiled only for tests or with the `test-fixtures` feature.
#[cfg(any(test, feature = "test-fixtures"))]
pub mod fixtures {
    use super::*;

    /// A self-signed leaf for `fqdn` over `key`: the shape of a real
    /// certificate, so the installer and policy can be tested offline.
    pub fn self_signed(key: &HostKey, fqdn: &str, not_before: &str, not_after: &str) -> Vec<u8> {
        let algorithm = tlv(der::SEQUENCE, &tlv(der::OID, OID_ECDSA_SHA256));
        let extension = |oid: &[u8], value: &[u8]| {
            tlv(
                der::SEQUENCE,
                &concat(&[&tlv(der::OID, oid), &tlv(der::OCTET_STRING, value)]),
            )
        };
        let san = tlv(der::SEQUENCE, &tlv(DNS_NAME, fqdn.as_bytes()));
        let aki = tlv(der::SEQUENCE, &tlv(0x80, &[0xa1, 0xb2, 0xc3]));
        let extensions = tlv(
            der::SEQUENCE,
            &concat(&[
                &extension(OID_SUBJECT_ALT_NAME, &san),
                &extension(OID_AUTHORITY_KEY_ID, &aki),
            ]),
        );
        let tbs = tlv(
            der::SEQUENCE,
            &concat(&[
                &tlv(0xa0, &tlv(der::INTEGER, &[2])),
                &tlv(der::INTEGER, &[0x00, 0x87, 0x65]),
                &algorithm,
                &tlv(der::SEQUENCE, &[]),
                &tlv(
                    der::SEQUENCE,
                    &concat(&[
                        &tlv(der::UTC_TIME, not_before.as_bytes()),
                        &tlv(der::GENERALIZED_TIME, not_after.as_bytes()),
                    ]),
                ),
                &tlv(der::SEQUENCE, &[]),
                &key.spki_der(),
                &tlv(0xa3, &extensions),
            ]),
        );
        let signature = key.pair.sign(&key.rng, &tbs).unwrap();
        tlv(
            der::SEQUENCE,
            &concat(&[
                &tbs,
                &algorithm,
                &tlv(der::BIT_STRING, &concat(&[&[0], signature.as_ref()])),
            ]),
        )
    }

    /// The same leaf as a one-certificate PEM chain.
    pub fn self_signed_pem(key: &HostKey, fqdn: &str, not_before: &str, not_after: &str) -> String {
        pem(
            "CERTIFICATE",
            &self_signed(key, fqdn, not_before, not_after),
        )
    }
}

#[cfg(test)]
mod tests {
    use mjolnir_mesh::https_acme::csr_spki_sha256;
    use ring::{
        digest,
        signature::{ECDSA_P256_SHA256_ASN1, UnparsedPublicKey},
    };

    use super::{fixtures::self_signed, *};

    #[test]
    fn cert_csr_is_accepted_by_the_issuance_spki_parser_and_self_verifies() {
        let key = HostKey::generate().unwrap();
        let csr = key.csr_der("host.example.net").unwrap();
        // The owner authorization binds this exact hash (mjolnir-mesh parser).
        assert_eq!(
            csr_spki_sha256(&csr).unwrap().as_slice(),
            digest::digest(&digest::SHA256, &key.spki_der()).as_ref()
        );
        // Proof of possession: the request is signed by the key it names.
        let mut input = csr.as_slice();
        let mut request = der::take(&mut input, der::SEQUENCE).unwrap().1;
        let info = der::take(&mut request, der::SEQUENCE).unwrap().0;
        der::take(&mut request, der::SEQUENCE).unwrap();
        let signature = der::take(&mut request, der::BIT_STRING).unwrap().1;
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, key.pair.public_key().as_ref())
            .verify(info, &signature[1..])
            .unwrap();
        assert!(
            csr.windows(16).any(|w| w == b"host.example.net"),
            "the requested name is in the CSR"
        );
        assert!(key.csr_der("").is_err());
        assert!(key.csr_der("é.example").is_err());
    }

    #[test]
    fn cert_host_key_pem_round_trips_and_never_matches_another_key() {
        let key = HostKey::generate().unwrap();
        let pem = key.to_pem();
        assert!(pem.starts_with("-----BEGIN PRIVATE KEY-----\n"));
        assert!(pem.lines().all(|line| line.len() <= 64));
        assert_eq!(
            HostKey::from_pem(pem.as_bytes()).unwrap().spki_der(),
            key.spki_der()
        );
        assert_ne!(HostKey::generate().unwrap().spki_der(), key.spki_der());
        assert_eq!(HostKey::from_pem(b"not pem").err(), Some(CertError::Key));
    }

    #[test]
    fn cert_parses_validity_names_key_and_renewal_identifier() {
        let key = HostKey::generate().unwrap();
        let der = self_signed(&key, "Host.Example.NET", "250102040000Z", "20250402040000Z");
        let info = parse_certificate(&der).unwrap();
        // Independently: date -u -d 2025-01-02T04:00:00Z +%s (see https_acme ARI vector).
        assert_eq!(info.not_before, 1_735_790_400);
        assert_eq!(info.not_after, 1_735_790_400 + 90 * 86_400);
        assert_eq!(info.dns_names, ["host.example.net"]);
        assert!(info.covers("host.example.net") && info.covers("HOST.example.net"));
        assert!(!info.covers("other.example.net") && !info.covers("example.net"));
        assert_eq!(info.spki_der, key.spki_der());
        assert_eq!(info.serial, [0x00, 0x87, 0x65]);
        // base64url(a1 b2 c3) "." base64url(00 87 65), per RFC 9773 §4.1.
        assert_eq!(info.ari_id().as_deref(), Some("obLD.AIdl"));

        let chain = format!("{}{}", pem("CERTIFICATE", &der), pem("CERTIFICATE", &der));
        assert_eq!(
            pem_certificates(chain.as_bytes()).unwrap(),
            [der.clone(), der.clone()]
        );
        assert_eq!(pem_certificates(b""), Err(CertError::NoCertificate));
        for end in 0..der.len() {
            assert_eq!(parse_certificate(&der[..end]), Err(CertError::Malformed));
        }
    }
}
