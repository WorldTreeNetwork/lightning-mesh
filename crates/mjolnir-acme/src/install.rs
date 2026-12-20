// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 World Tree Network Foundation and the Lightning Mesh contributors
// Lightning Mesh is dual-licensed (AGPL-3.0-or-later or commercial); see LICENSE
// and COMMERCIAL-LICENSE.md at the repository root.

//! Putting an issued certificate where the TLS listener reads it.
//!
//! A chain is checked against the host's own key and name before anything on
//! disk changes. Each file is replaced by an atomic rename, so a reader sees
//! the old file or the new one, never a partial write. The pair is two files,
//! so one crash window remains between the two renames; [`installed`] closes
//! it by finishing an interrupted install on the next look.

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use thiserror::Error;

use crate::cert::{CertError, CertInfo, HostKey, parse_certificate, pem_certificates};

#[derive(Debug, Error)]
pub enum InstallError {
    #[error(transparent)]
    Certificate(#[from] CertError),
    #[error("issued certificate is for a different key than this host's")]
    WrongKey,
    #[error("issued certificate does not name {0}")]
    WrongName(String),
    #[error("issued certificate is expired or dated implausibly far ahead")]
    NotValidNow,
    #[error("certificate install failed: {0}")]
    Io(#[from] io::Error),
}

/// Tolerated disagreement between this host's clock and the issuer's.
const CLOCK_SKEW_SECS: u64 = 86_400;

/// Where the listener reads its PEM chain and PKCS#8 key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsPaths {
    pub cert: PathBuf,
    pub key: PathBuf,
}

impl TlsPaths {
    fn staged(path: &Path) -> PathBuf {
        let mut name = path.as_os_str().to_owned();
        name.push(".new");
        PathBuf::from(name)
    }
}

fn write_atomic(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(".tmp");
    let temporary = PathBuf::from(temporary);
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(mode);
    }
    #[cfg(not(unix))]
    let _ = mode;
    // A leftover temporary may carry looser permissions from another writer.
    let _ = fs::remove_file(&temporary);
    let mut file = options.open(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&temporary, path)?;
    sync_parent(path);
    Ok(())
}

fn sync_parent(path: &Path) {
    // Best effort: make the rename itself durable where the platform allows.
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty())
        && let Ok(dir) = fs::File::open(parent)
    {
        let _ = dir.sync_all();
    }
}

/// Atomically write a file only its owner can read (keys, tokens, accounts).
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic(path, bytes, 0o600)
}

/// Atomically write a world-readable file (certificates, status records).
pub fn write_public(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic(path, bytes, 0o644)
}

/// Check that the chain's leaf is this host's certificate: its key, its name,
/// unexpired at `now` (Unix seconds) and not dated implausibly far ahead.
pub fn check_chain(
    chain_pem: &[u8],
    key: &HostKey,
    fqdn: &str,
    now: u64,
) -> Result<CertInfo, InstallError> {
    let leaf = parse_certificate(&pem_certificates(chain_pem)?[0])?;
    if leaf.spki_der != key.spki_der() {
        return Err(InstallError::WrongKey);
    }
    if !leaf.covers(fqdn) {
        return Err(InstallError::WrongName(fqdn.to_owned()));
    }
    // The issuer's clock, not this host's, stamps notBefore. An issuer that
    // does not backdate hands out a certificate that starts a few seconds
    // after the order began, and a router's clock may run behind. Allow a
    // day of skew; refuse only what is expired or wildly in the future.
    if now >= leaf.not_after || leaf.not_before > now.saturating_add(CLOCK_SKEW_SECS) {
        return Err(InstallError::NotValidNow);
    }
    Ok(leaf)
}

/// Verify, then replace the listener's key and chain. Nothing is written
/// unless the chain belongs to `key` and names `fqdn`.
pub fn install(
    paths: &TlsPaths,
    chain_pem: &[u8],
    key: &HostKey,
    fqdn: &str,
    now: u64,
) -> Result<CertInfo, InstallError> {
    let leaf = check_chain(chain_pem, key, fqdn, now)?;
    let staged_cert = TlsPaths::staged(&paths.cert);
    // Stage the chain first: it is the marker that lets an interrupted
    // install be finished. Then the key, then the chain into place.
    write_public(&staged_cert, chain_pem)?;
    write_private(&paths.key, key.to_pem().as_bytes())?;
    fs::rename(&staged_cert, &paths.cert)?;
    sync_parent(&paths.cert);
    Ok(leaf)
}

/// The certificate in `chain_pem`, if its leaf is for `key_pem` and names
/// `fqdn`. Reads nothing and changes nothing: for a listener deciding whether
/// a pair it just read is whole. A pair caught between the two renames of
/// [`install`] (new key, old chain) does not match.
pub fn matching(chain_pem: &[u8], key_pem: &[u8], fqdn: &str) -> Option<CertInfo> {
    pair(chain_pem, key_pem).filter(|leaf| leaf.covers(fqdn))
}

/// The leaf of `chain_pem`, if it is for `key_pem`, whatever name it carries.
pub fn pair(chain_pem: &[u8], key_pem: &[u8]) -> Option<CertInfo> {
    let key = HostKey::from_pem(key_pem).ok()?;
    let leaf = parse_certificate(&pem_certificates(chain_pem).ok()?[0]).ok()?;
    (leaf.spki_der == key.spki_der()).then_some(leaf)
}

/// The installed certificate, if the key and chain on disk are a matching
/// pair for `fqdn`. An install interrupted between its two renames is
/// completed here. Anything else that does not line up reads as "none", which
/// makes the caller issue afresh.
pub fn installed(paths: &TlsPaths, fqdn: &str) -> Option<CertInfo> {
    let key = HostKey::from_pem(&fs::read(&paths.key).ok()?).ok()?;
    let matches = |path: &Path| -> Option<CertInfo> {
        let leaf = parse_certificate(&pem_certificates(&fs::read(path).ok()?).ok()?[0]).ok()?;
        (leaf.spki_der == key.spki_der() && leaf.covers(fqdn)).then_some(leaf)
    };
    if let Some(leaf) = matches(&paths.cert) {
        return Some(leaf);
    }
    let staged = TlsPaths::staged(&paths.cert);
    let leaf = matches(&staged)?;
    fs::rename(&staged, &paths.cert).ok()?;
    sync_parent(&paths.cert);
    Some(leaf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cert::{fixtures::self_signed, pem};

    const NAME: &str = "host.example.net";
    // 2025-01-02T04:00:00Z, inside the fixture certificate's validity.
    const NOW: u64 = 1_735_790_400 + 86_400;

    fn chain(key: &HostKey, name: &str) -> Vec<u8> {
        pem(
            "CERTIFICATE",
            &self_signed(key, name, "250102040000Z", "20250402040000Z"),
        )
        .into_bytes()
    }

    fn paths(dir: &Path) -> TlsPaths {
        TlsPaths {
            cert: dir.join("hello.crt"),
            key: dir.join("hello.key"),
        }
    }

    #[test]
    fn install_writes_a_matching_pair_with_a_private_key_file() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        assert!(installed(&paths, NAME).is_none());
        let key = HostKey::generate().unwrap();
        // ECDSA signatures are randomized: build the chain once and compare it.
        let issued = chain(&key, NAME);
        let leaf = install(&paths, &issued, &key, NAME, NOW).unwrap();
        assert_eq!(installed(&paths, NAME), Some(leaf));
        assert!(installed(&paths, "other.example.net").is_none());
        assert!(fs::read(&paths.cert).unwrap() == issued);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&paths.key), 0o600);
            assert_eq!(mode(&paths.cert), 0o644);
        }
        let leftovers: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(leftovers.len(), 2, "no staging files remain: {leftovers:?}");
    }

    #[test]
    fn install_refuses_foreign_key_wrong_name_and_expired_without_touching_disk() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        let key = HostKey::generate().unwrap();
        install(&paths, &chain(&key, NAME), &key, NAME, NOW).unwrap();
        let before = (
            fs::read(&paths.cert).unwrap(),
            fs::read(&paths.key).unwrap(),
        );

        let other = HostKey::generate().unwrap();
        assert!(matches!(
            install(&paths, &chain(&other, NAME), &key, NAME, NOW),
            Err(InstallError::WrongKey)
        ));
        assert!(matches!(
            install(&paths, &chain(&key, "evil.example"), &key, NAME, NOW),
            Err(InstallError::WrongName(_))
        ));
        // Long before notBefore, and at notAfter. A few seconds before
        // notBefore is ordinary clock skew and is accepted.
        check_chain(&chain(&key, NAME), &key, NAME, 1_735_790_400 - 30).unwrap();
        for now in [0, 1_735_790_400 - 2 * 86_400, 1_735_790_400 + 90 * 86_400] {
            assert!(matches!(
                install(&paths, &chain(&key, NAME), &key, NAME, now),
                Err(InstallError::NotValidNow)
            ));
        }
        assert!(matches!(
            install(&paths, b"junk", &key, NAME, NOW),
            Err(InstallError::Certificate(CertError::NoCertificate))
        ));
        let after = (
            fs::read(&paths.cert).unwrap(),
            fs::read(&paths.key).unwrap(),
        );
        assert!(
            before == after,
            "a refused install leaves the pair untouched"
        );
    }

    #[test]
    fn install_interrupted_between_renames_is_finished_on_the_next_look() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        let old = HostKey::generate().unwrap();
        install(&paths, &chain(&old, NAME), &old, NAME, NOW).unwrap();

        // Reproduce the crash window: new key in place, new chain only staged.
        let new = HostKey::generate().unwrap();
        let issued = chain(&new, NAME);
        write_public(&TlsPaths::staged(&paths.cert), &issued).unwrap();
        write_private(&paths.key, new.to_pem().as_bytes()).unwrap();

        let leaf = installed(&paths, NAME).expect("install is completed");
        assert_eq!(leaf.spki_der, new.spki_der());
        assert!(fs::read(&paths.cert).unwrap() == issued);
        assert!(!TlsPaths::staged(&paths.cert).exists());
    }

    #[test]
    fn install_mismatched_pair_with_nothing_staged_reads_as_none() {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(dir.path());
        let key = HostKey::generate().unwrap();
        install(&paths, &chain(&key, NAME), &key, NAME, NOW).unwrap();
        let stranger = HostKey::generate().unwrap();
        write_private(&paths.key, stranger.to_pem().as_bytes()).unwrap();
        assert!(installed(&paths, NAME).is_none());
    }
}
