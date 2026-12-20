# Tasks

Authoritative owed work is bead `mjolnir-mesh-b6j.1.1`.

- [x] Human activation (banner to ACTIVE BUILD) — Duke, 2026-12-20
- [x] Service worker (`src/service-worker.ts`), registered only in a secure context
- [x] Manifest and PNG icons; Chrome install button; iOS Safari hint
- [x] `navigator.storage.persist()` on install / installed launch; result shown
- [x] Offline validity and install nudge on the HTTPS front desk
- [x] Trusted entry on walk-up HTTP: HTTPS link and QR (QR encoder versions 1–10)
- [x] mjolnir-hello: manifest content type; `Cache-Control: no-cache` on the service worker and manifest
- [x] Cookie rule check (client and mjolnir-hello): `src/lib/front-desk/cookie-rule.spec.ts`, plus no-cookie assertions in the smoke tests
- [x] Browser test (`e2e/secure-front-desk.spec.ts`, real mjolnir-hello TLS): loads with server stopped, survives a failed update, valid update installs without deleting the old cache; `e2e/insecure-origin.spec.ts`: no registration on plain HTTP
- [x] Added bundle bytes: +39,268 (387,505 → 426,773, stored raw by rust-embed). Icons 26,906; service worker 1,838; manifest 582; app code about 9,900
- [ ] Phone spike: cached page after certificate expiry on real phones (`mjolnir-mesh-b6j.1.1.1`)

## Findings during build

- mjolnir-hello answers a missing static path with `index.html` and 200. The
  service worker's install therefore rejects HTML for any non-page asset, or
  a broken update would cache HTML as JavaScript.
- Desktop headless Chromium served the cached page when the same profile
  reopened the origin with the certificate no longer trusted (observation in
  the e2e test, not a phone result).
- The identity panel calls the HTTPS front desk a foreign origin and links to
  `https://hello.mesh` (`mjolnir-mesh-b6j.1.2`).
