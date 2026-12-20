// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 World Tree Network Foundation and the Lightning Mesh contributors
// Lightning Mesh is dual-licensed (AGPL-3.0-or-later or commercial); see LICENSE
// and COMMERCIAL-LICENSE.md at the repository root.

//! When to renew. Pure decisions over a clock, a certificate and a small
//! persisted history; no network and no disk.
//!
//! The default is aggressive (owner decision, 2026-12-20). A mesh may lose
//! its gateway for months, and a certificate's remaining life is its offline
//! runway. So a node renews as soon as its certificate is older than a short
//! floor, whenever it can reach the issuer, instead of waiting for the
//! issuer's suggested window late in the certificate's life.
//!
//! The floor and the caps below keep that inside issuer limits. Let's Encrypt
//! allows five certificates per exact set of names per seven days; this
//! policy spends at most three, so two remain for a person recovering a node
//! by hand.

use serde::{Deserialize, Serialize};

pub const DAY: u64 = 86_400;
/// A certificate younger than this is not renewed just for being renewable.
pub const RENEW_FLOOR_SECS: u64 = 7 * DAY;
/// Rolling window the issuance cap is counted over.
pub const ISSUANCE_WINDOW_SECS: u64 = 7 * DAY;
/// Most certificates this policy will obtain for one name per window.
pub const MAX_ISSUANCES_PER_WINDOW: usize = 3;
// Let's Encrypt: five certificates per exact set of names per seven days.
const _: () = assert!(MAX_ISSUANCES_PER_WINDOW < 5);
/// First retry delay after a failure; doubles per consecutive failure.
pub const FAILURE_BACKOFF_SECS: u64 = 15 * 60;
pub const MAX_FAILURE_BACKOFF_SECS: u64 = 12 * 3600;
/// Longest an issuer's own `Retry-After` is honoured for.
pub const MAX_ISSUER_HOLD_SECS: u64 = 7 * DAY;
/// How often the issuer's renewal information is re-read for a young
/// certificate.
pub const RENEWAL_INFO_INTERVAL_SECS: u64 = 6 * 3600;

/// What survives a restart. Small and rarely written: once per issuance and
/// once per change in failure state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenewalState {
    /// Unix seconds of recent successful issuances, oldest first.
    #[serde(default)]
    pub issued_at: Vec<u64>,
    /// Consecutive failed attempts since the last success.
    #[serde(default)]
    pub failures: u32,
    /// The last failure, for display. Never contains key material.
    #[serde(default)]
    pub last_error: Option<String>,
    /// No attempt before this instant: failure backoff or an issuer's hold.
    #[serde(default)]
    pub retry_not_before: Option<u64>,
}

impl RenewalState {
    pub fn record_success(&mut self, now: u64) {
        self.issued_at.push(now);
        // Keep only what the cap can still count.
        self.issued_at
            .retain(|at| now.saturating_sub(*at) < ISSUANCE_WINDOW_SECS);
        self.failures = 0;
        self.last_error = None;
        self.retry_not_before = None;
    }

    /// `issuer_hold` is the issuer's `Retry-After` in seconds, if it gave one.
    pub fn record_failure(&mut self, now: u64, error: &str, issuer_hold: Option<u64>) {
        self.failures = self.failures.saturating_add(1);
        let backoff = FAILURE_BACKOFF_SECS
            .saturating_mul(1u64 << (self.failures - 1).min(16))
            .min(MAX_FAILURE_BACKOFF_SECS);
        let hold = issuer_hold.unwrap_or(0).min(MAX_ISSUER_HOLD_SECS);
        self.retry_not_before = Some(now.saturating_add(backoff.max(hold)));
        self.last_error = Some(error.chars().take(240).collect());
    }

    pub fn failing(&self) -> bool {
        self.failures > 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// No usable certificate is installed.
    NoCertificate,
    /// The certificate is older than the floor.
    OlderThanFloor,
    /// The issuer's renewal window has opened (RFC 9773), for example ahead
    /// of a revocation.
    IssuerAsked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    /// The certificate is younger than the floor.
    Fresh,
    /// Backing off after a failure, or as long as the issuer asked.
    Backoff,
    /// The per-window issuance cap is spent.
    Cap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Issue(Reason),
    /// Nothing to do before `until` (Unix seconds).
    Wait {
        until: u64,
        hold: Hold,
    },
}

/// The installed certificate as the policy sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Installed {
    pub not_before: u64,
    pub not_after: u64,
}

/// Decide at `now`. `issuer_asked` is whether the issuer's renewal window
/// for the installed certificate has opened; pass `false` when unknown.
pub fn decide(
    now: u64,
    installed: Option<Installed>,
    state: &RenewalState,
    issuer_asked: bool,
) -> Decision {
    if let Some(until) = state.retry_not_before.filter(|until| *until > now) {
        return Decision::Wait {
            until,
            hold: Hold::Backoff,
        };
    }
    let recent: Vec<u64> = state
        .issued_at
        .iter()
        .copied()
        .filter(|at| now.saturating_sub(*at) < ISSUANCE_WINDOW_SECS && *at <= now)
        .collect();
    if recent.len() >= MAX_ISSUANCES_PER_WINDOW {
        let oldest = recent.iter().copied().min().unwrap_or(now);
        return Decision::Wait {
            until: oldest + ISSUANCE_WINDOW_SECS,
            hold: Hold::Cap,
        };
    }
    let Some(installed) = installed.filter(|cert| now < cert.not_after) else {
        return Decision::Issue(Reason::NoCertificate);
    };
    if issuer_asked {
        return Decision::Issue(Reason::IssuerAsked);
    }
    // Age is read from the certificate itself, so it needs no local record
    // and survives a wiped state file. An issuer that backdates notBefore by
    // an hour shortens the floor by that hour, which does not matter.
    let issued = installed.not_before;
    let due = issued.saturating_add(RENEW_FLOOR_SECS);
    if now >= due {
        Decision::Issue(Reason::OlderThanFloor)
    } else {
        Decision::Wait {
            until: due,
            hold: Hold::Fresh,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: u64 = 1_800_000_000;
    const NINETY: u64 = 90 * DAY;

    fn cert(issued: u64) -> Option<Installed> {
        Some(Installed {
            not_before: issued,
            not_after: issued + NINETY,
        })
    }

    fn issued(at: &[u64]) -> RenewalState {
        RenewalState {
            issued_at: at.to_vec(),
            ..RenewalState::default()
        }
    }

    #[test]
    fn renew_no_certificate_or_an_expired_one_issues_at_once() {
        let state = RenewalState::default();
        assert_eq!(
            decide(T0, None, &state, false),
            Decision::Issue(Reason::NoCertificate)
        );
        let expired = cert(T0 - NINETY);
        assert_eq!(
            decide(T0, expired, &state, false),
            Decision::Issue(Reason::NoCertificate)
        );
    }

    #[test]
    fn renew_is_aggressive_a_week_old_certificate_is_renewed_with_83_days_left() {
        let state = issued(&[T0]);
        assert_eq!(
            decide(T0 + RENEW_FLOOR_SECS - 1, cert(T0), &state, false),
            Decision::Wait {
                until: T0 + RENEW_FLOOR_SECS,
                hold: Hold::Fresh
            }
        );
        // Far outside any issuer-suggested window, with most of its life left.
        assert_eq!(
            decide(T0 + RENEW_FLOOR_SECS, cert(T0), &state, false),
            Decision::Issue(Reason::OlderThanFloor)
        );
        // Age comes from the certificate: a lost state file changes nothing.
        assert_eq!(
            decide(
                T0 + RENEW_FLOOR_SECS,
                cert(T0),
                &RenewalState::default(),
                false
            ),
            Decision::Issue(Reason::OlderThanFloor)
        );
    }

    #[test]
    fn renew_steady_state_spends_one_certificate_per_week() {
        // Simulate a node that is always online for a year, checking hourly.
        let mut state = RenewalState::default();
        let mut installed = None;
        let mut issued_times = Vec::new();
        let mut now = T0;
        while now < T0 + 365 * DAY {
            if let Decision::Issue(_) = decide(now, installed, &state, false) {
                state.record_success(now);
                installed = cert(now);
                issued_times.push(now);
            }
            now += 3600;
        }
        assert_eq!(issued_times.len(), 53, "first issuance plus one per week");
        for window_start in issued_times.iter() {
            let in_window = issued_times
                .iter()
                .filter(|t| **t >= *window_start && **t < window_start + ISSUANCE_WINDOW_SECS)
                .count();
            assert!(in_window <= 1);
        }
        // Offline runway after any renewal is the whole lifetime less a week.
        assert!(state.issued_at.len() <= MAX_ISSUANCES_PER_WINDOW);
    }

    #[test]
    fn renew_cap_holds_even_when_certificates_keep_disappearing() {
        // A node whose key file is wiped after every issuance would otherwise
        // issue every time it looked.
        let mut state = RenewalState::default();
        let mut count = 0;
        let mut now = T0;
        while now < T0 + ISSUANCE_WINDOW_SECS {
            if let Decision::Issue(reason) = decide(now, None, &state, true) {
                assert_eq!(reason, Reason::NoCertificate);
                state.record_success(now);
                count += 1;
            }
            now += 60;
        }
        assert_eq!(count, MAX_ISSUANCES_PER_WINDOW);
        assert_eq!(
            decide(T0 + 3 * 3600, None, &state, false),
            Decision::Wait {
                until: T0 + ISSUANCE_WINDOW_SECS,
                hold: Hold::Cap
            }
        );
        // The window rolls: one slot returns exactly a week after the first.
        assert_eq!(
            decide(T0 + ISSUANCE_WINDOW_SECS, None, &state, false),
            Decision::Issue(Reason::NoCertificate)
        );
    }

    #[test]
    fn renew_issuer_request_overrides_the_floor_but_not_the_cap_or_backoff() {
        let state = issued(&[T0]);
        assert_eq!(
            decide(T0 + DAY, cert(T0), &state, true),
            Decision::Issue(Reason::IssuerAsked)
        );
        let capped = issued(&[T0, T0 + 60, T0 + 120]);
        assert!(matches!(
            decide(T0 + DAY, cert(T0 + 120), &capped, true),
            Decision::Wait {
                hold: Hold::Cap,
                ..
            }
        ));
        let mut backing_off = issued(&[T0]);
        backing_off.record_failure(T0 + DAY, "boom", None);
        assert!(matches!(
            decide(T0 + DAY + 1, cert(T0), &backing_off, true),
            Decision::Wait {
                hold: Hold::Backoff,
                ..
            }
        ));
    }

    #[test]
    fn renew_failures_back_off_exponentially_and_respect_the_issuer_hold() {
        let mut state = RenewalState::default();
        let mut delays = Vec::new();
        for _ in 0..9 {
            state.record_failure(T0, "validation failed", None);
            delays.push(state.retry_not_before.unwrap() - T0);
        }
        assert_eq!(
            delays,
            [
                900, 1800, 3600, 7200, 14_400, 28_800, 43_200, 43_200, 43_200
            ]
        );
        // At most three attempts land in any hour: inside Let's Encrypt's
        // five failed validations per name per hour.
        assert!(delays[0] + delays[1] + delays[2] > 3600);
        assert!(state.failing());
        assert_eq!(
            decide(T0 + 43_199, None, &state, false),
            Decision::Wait {
                until: T0 + 43_200,
                hold: Hold::Backoff
            }
        );
        assert_eq!(
            decide(T0 + 43_200, None, &state, false),
            Decision::Issue(Reason::NoCertificate)
        );

        // A rate-limited issuer names its own, longer hold; cap a wild one.
        let mut limited = RenewalState::default();
        limited.record_failure(T0, "rateLimited", Some(2 * DAY));
        assert_eq!(limited.retry_not_before, Some(T0 + 2 * DAY));
        limited.record_failure(T0, "rateLimited", Some(u64::MAX));
        assert_eq!(limited.retry_not_before, Some(T0 + MAX_ISSUER_HOLD_SECS));

        limited.record_success(T0 + 3 * DAY);
        assert!(!limited.failing());
        assert_eq!(limited.retry_not_before, None);
        assert_eq!(limited.last_error, None);
        let long = "x".repeat(1000);
        limited.record_failure(T0, &long, None);
        assert_eq!(limited.last_error.unwrap().len(), 240);
    }

    #[test]
    fn renew_state_round_trips_and_tolerates_missing_fields() {
        let mut state = issued(&[T0]);
        state.record_failure(T0 + 5, "x", Some(60));
        let json = serde_json::to_string(&state).unwrap();
        assert_eq!(serde_json::from_str::<RenewalState>(&json).unwrap(), state);
        assert_eq!(
            serde_json::from_str::<RenewalState>("{}").unwrap(),
            RenewalState::default()
        );
    }

    #[test]
    fn renew_a_clock_behind_the_certificate_waits_instead_of_issuing() {
        // A router without a battery clock boots in the past until NTP syncs.
        let state = issued(&[T0]);
        let decision = decide(T0 - 30 * DAY, cert(T0), &state, false);
        assert_eq!(
            decision,
            Decision::Wait {
                until: T0 + RENEW_FLOOR_SECS,
                hold: Hold::Fresh
            }
        );
    }
}
