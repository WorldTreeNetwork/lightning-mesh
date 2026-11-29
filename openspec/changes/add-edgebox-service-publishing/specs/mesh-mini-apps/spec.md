## MODIFIED Requirements

### Requirement: Apps shelf on hello.mesh
<!-- base: d1ff189ad0b81951c348b29ceb8a2f0ad1eb5b1c openspec/specs/mesh-mini-apps/spec.md -->

hello.mesh SHALL present mini-apps in an Apps shelf on the front desk,
above the Services list. The shelf SHALL read `GET /api/apps` and the
directory services already polled for the page. A service SHALL appear as
an app tile only when `isMiniApp` is true. Tile name, description, icon
and embed mode SHALL come from the `/api/apps` record when present, else
from the service name and `embed: link`. Where this requirement falls back
to the service name, and the name is an owner-qualified edge name (`s-`
followed by 16 characters of `[a-z2-7]`) whose directory row carries TXT
`label`, the tile SHALL use that label instead. TXT `label` on any other
row SHALL be ignored. Manifest strings and the label SHALL render as
text (or `<img>` for an inlined icon), never as markup.

A card-mode tile that `canEmbed` SHALL create no iframe until the visitor
opens it. After open, insertion SHALL follow Sandboxed insertion, using
`pageOrigin = window.location.origin` (never the literal `hello.mesh`).
Iframe `src` and link `href` SHALL come only from `entryUrl(service)`.
Every tile SHALL keep an open-in-new-tab control
(`target="_blank" rel="noopener noreferrer"`) and SHALL show the entry
host as text beside the display name. A record with `manifest: null`
(missing, expired or invalid) SHALL show a link-out tile. A record with
`stale: true` and a kept manifest SHALL honour that manifest. Closing a
card SHALL remove the iframe element and its `message` listener. At most
one card SHALL be open at a time. Mini-apps SHALL NOT also appear in
Services. An empty Apps shelf SHALL be a compact line, not a full empty
card. `/api/apps` refresh SHALL ride the directory poll (5 s) or slower.
The page SHALL NOT add `<link rel="preconnect|prefetch|dns-prefetch|icon">`
to app entry origins. Apps SHALL NOT contact app hosts from the browser
except the entry URL of an opened card.

The tile set SHALL be the directory filtered by `isMiniApp`; `/api/apps`
is a per-service lookup. If that request fails or is not yet loaded, tiles
SHALL still render as link-out.

#### Scenario: Card tile opens on tap

- GIVEN `/api/apps` has a valid card-mode mini-app whose entry origin is not key-bearing
- WHEN the visitor opens its tile
- THEN a sandboxed iframe loads the entry URL and an open-in-new-tab control is visible

#### Scenario: Failed manifest is still a tile

- GIVEN a mini-app whose `/api/apps` record has no manifest
- WHEN Apps renders
- THEN a link-out tile using the service name is shown and no iframe is created
- AND when the service is an owner-qualified edge name with TXT `label`, the tile shows that label and the entry host beside it

#### Scenario: Page load does not fetch app hosts

- GIVEN three mini-apps in the directory
- WHEN a visitor loads hello.mesh
- THEN the page's network requests go only to a hello.mesh origin until a card is opened

#### Scenario: Unmarked services stay in Services

- GIVEN a web service with no `app=v1`
- WHEN hello.mesh renders
- THEN it appears in Services and not in Apps

#### Scenario: Two owners label their apps alike

- GIVEN two mini-app rows named `s-k3v7q2mhx4bnc6ta` and `s-p5w2n7dqa3ymz4rc`, both with TXT `label=Wiki` and neither with a manifest name
- WHEN Apps renders
- THEN two tiles titled “Wiki” are shown, each with its own `s-….mesh` entry host beside the title, and each opens its own entry URL

#### Scenario: A label on a legacy row changes nothing

- GIVEN a mini-app row named `notes` with TXT `label=Wiki` and no manifest
- WHEN Apps renders
- THEN the tile is titled `notes`
