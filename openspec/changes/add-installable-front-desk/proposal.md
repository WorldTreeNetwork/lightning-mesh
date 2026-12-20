# Add installable front desk

> **ACTIVE BUILD**

**Rigor:** standard. Activated by Duke in conversation, 2026-12-20. Bead
`mjolnir-mesh-b6j.1.1` (child of `mjolnir-mesh-b6j.1`,
[`add-https-aliases`](../add-https-aliases/proposal.md)).

## Why

Each router serves the same hello.mesh web app two ways:

- plain `http://hello.mesh`, the walk-up front door. It is not a secure
  context.
- its own HTTPS name under the mesh zone, once a certificate is installed
  ([`add-https-aliases`](../add-https-aliases/proposal.md)).

Public certificates expire (90 days today, 45 from 2028) and renewal needs the
internet. Meshes must keep working through long offline periods. The first,
cheap layer is to let the HTTPS page keep a copy of itself while the
certificate is valid, and to get it onto the phone's Home Screen, so the page
still opens later.

Whether a cached page still opens after the certificate has expired is not
known on real phones. A separate spike tests that. This change ships the
pieces that spike needs.

## What

1. **Service worker, secure origins only.** Hand-written, no Workbox.
   - It caches the app shell and static assets, one cache per build.
   - Cache-first for the shell, so the page opens with no network and with a
     server whose certificate has gone invalid.
   - A failed update leaves the working cached version in place.
   - It never touches `/api/*` and never falls back from `https://` to
     `http://`.
   - On `http://hello.mesh` it does not register, and nothing breaks.
2. **Install.** A web app manifest and PNG icons, so Chrome on Android offers
   install and iOS can Add to Home Screen. Chrome's prompt is offered as a
   button. iOS Safari, which has no prompt, gets a short Share → Add to Home
   Screen hint, only in Safari and only when not already installed.
3. **Storage persistence.** `navigator.storage.persist()` is requested when
   the user installs or opens the installed app. The page shows whether the
   offline copy is protected from eviction.
4. **Validity nudge.** On the HTTPS front desk, the page shows how long this
   origin's certificate stays valid offline, from `https_names`, and, when not
   installed, asks the user to install before that date. The last known
   expiry is remembered so the installed app can show it offline.
5. **Trusted entry.** On walk-up HTTP, when this router has a valid HTTPS
   name, the page offers the HTTPS link and a QR code for it. The copy says
   honestly that the HTTP page can be changed in transit, so a QR printed or
   shown by an operator is the trusted path.
6. **Cookie rule (permanent).** The app sets no cookies on HTTPS origins, or
   only `__Host-` prefixed ones. A test enforces it.

mjolnir-hello serves `service-worker.js` and the manifest with correct types
and `Cache-Control: no-cache`.

## Impact

- Capabilities: ADDED `installable-front-desk`.
- Code: `hello-mesh-web/` (service worker, manifest, icons, front-desk
  component, QR encoder generalised from version 2 to versions 1–10),
  `crates/mjolnir-hello/src/routes.rs` and `main.rs` (content type and cache
  header only).
- Router flash: the added bytes are reported in `tasks.md`.

## User journey & surfaces

A resident on the house mesh, phone in hand.

1. **Working.**
   - On `http://hello.mesh` they see "Open the secure front desk" with the
     HTTPS link and a QR code.
   - On the HTTPS front desk they see "Works offline until 14 March (84
     days)", with "Install" (Android) or the Share hint (iOS Safari).
   - After install the page says the offline copy is kept.
2. **Empty.** No HTTPS name on this router: the HTTP page shows nothing new.
   On the HTTPS page with no matching name in the directory, the install
   offer still shows, without a date.
3. **Failed.**
   - Browser refuses persistence: "the browser may clear the offline copy if
     the phone runs low on space".
   - Update fetch fails: the previous version keeps opening.
   - Certificate expired: the HTTP page offers no HTTPS link (as Services
     already does).
4. **Off.** Plain HTTP, or a browser without service workers: no service
   worker, no offline copy, page works as today.

## Out of scope

- Any identity or key storage change, including non-extractable WebCrypto
  keys on the HTTPS origin. Key delegation is a separate change.
- WebRTC, WebTransport or any pinned connection after certificate expiry.
- iroh in WebAssembly.
- The hostname convention. It is being reworked; the app reads names from
  `https_names` and `location`, never a name shape.
- Live mesh data offline (`/api/*` is never cached).
