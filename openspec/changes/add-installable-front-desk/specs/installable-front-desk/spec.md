## ADDED Requirements

### Requirement: Offline app shell on secure origins only

hello.mesh SHALL register a service worker only in a secure context, and
SHALL NOT register one on plain `http://` origins. The service worker SHALL
cache the app shell and static build assets in one cache per build version
and SHALL serve them cache-first, so the page opens with no network and with a
server whose certificate is no longer valid. A new version SHALL take over
only after every one of its assets was cached; a failed update SHALL leave the
previous version serving. The service worker SHALL NOT cache `/api/*`, SHALL
handle only same-origin requests, and SHALL NOT fall back from an `https://`
URL to `http://`. The service worker script SHALL be served with
`Cache-Control: no-cache`.

#### Scenario: Opens with the server stopped

- GIVEN the HTTPS front desk was opened once and its service worker activated
- WHEN the router stops answering and the user opens the page again
- THEN the cached front desk renders

#### Scenario: Failed update keeps the working version

- GIVEN version A is installed and the server now publishes version B
- WHEN fetching B's assets fails
- THEN version A keeps serving and its cache is not deleted

#### Scenario: Plain HTTP registers nothing

- GIVEN `http://hello.mesh`
- WHEN the page loads
- THEN no service worker is registered and the page works as before

### Requirement: Installable front desk

The front desk SHALL serve a web app manifest (`application/manifest+json`)
with PNG icons so supporting browsers can install it. Where the browser
offers an install prompt, the page SHALL offer it as a button. In iOS Safari,
which has no prompt, the page SHALL show a short Share then Add to Home Screen
hint, only in Safari and only when the page is not already running installed.
After install, or when running installed, the page SHALL request persistent
storage and SHALL show whether the offline copy is protected from eviction.

#### Scenario: iOS hint only in Safari, not installed

- GIVEN an iPhone
- WHEN the HTTPS front desk opens in Safari as a tab
- THEN the Add to Home Screen hint shows; in another iOS browser, or when opened from the Home Screen, it does not

### Requirement: Offline validity and install nudge

On an HTTPS front desk, the page SHALL show how long this origin's
certificate remains valid offline, taken from the directory's `https_names`
entry whose name equals the page's host. When not running installed, it SHALL
ask the user to install before that date. The page SHALL remember the last
known expiry so the installed app can show it offline. The page SHALL NOT
derive or assume a hostname shape.

#### Scenario: Installed app opened offline

- GIVEN the front desk learned its certificate expires on date D
- WHEN the installed app opens with no network
- THEN it shows the offline validity until D

### Requirement: Trusted entry from walk-up HTTP

On plain HTTP, when this router's directory lists an HTTPS name that is not
expired, the page SHALL offer the `https://` link and a QR code for it. The
copy SHALL say that the HTTP page can be changed in transit and that a QR
code printed or shown by an operator is the trusted way in. An expired name
SHALL NOT be offered as a link.

#### Scenario: Valid name offered with QR

- GIVEN `http://hello.mesh` and a directory listing a non-expired HTTPS name N
- WHEN the page loads
- THEN it shows a link to `https://N/` and a QR code encoding it

### Requirement: Cookie rule on HTTPS origins (permanent)

The app SHALL set no cookies on HTTPS origins, from page script or server
responses, except cookies whose name begins with `__Host-`. This rule is
permanent: a later change may not relax it without replacing this
requirement. An automated check SHALL fail the build when client code or
mjolnir-hello sets any other cookie.

#### Scenario: Check catches a cookie

- GIVEN a change that writes `document.cookie = "session=…"` or sends `Set-Cookie: session=…`
- WHEN the tests run
- THEN they fail
