# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [1.25.1] - 2026-12-17

### Security

- The proxy rechecks access after validating direct and chunked uploads. Opening the gallery during validation can no longer keep a revoked session active.
- The long URL and short URL for the same Immich link now share one quota for active chunked uploads. If Immich omits the link ID, the proxy counts each URL separately.

### Fixed

- Chunked uploads preserve filenames with accents, emoji and other Unicode characters.
- The gallery reserves 4 KiB for multipart headers and boundaries. It switches to chunks near the direct upload limit or warns before sending if the file cannot use chunks.
- When a share blocks video playback, the viewer shows a preview and a message without requesting the video.
- Browsers now save video downloads as attachments even when the download quality is set to `preview` or `fullsize`.

## [1.25.0] - 2026-12-13

### Security

- The proxy rechecks media access after 60 seconds for public links and 15 seconds for protected links by default. Set either lifetime to zero to check every request. Thumbnail cache lifetimes now respect the remaining grant, link and session lifetimes.
- Each share gets three concurrent download slots per instance by default. Individual downloads, ZIP preparation and ZIP delivery share those slots. Excess requests return HTTP 429.
- On Unix, the proxy disables chunked uploads if the spool belongs to another user or permits group or public writes. Give the proxy user its own directory with mode `0700`.
- The strict HTTPS profile now uses one-hour sessions, rechecks every media request, checks upload signatures and omits passwords from upstream URLs. Verify that your Immich version accepts the password header or the login endpoint before switching profiles.

### Added

- Operators can shorten sessions and disable legacy password query parameters. For compatibility, the defaults remain 24 hours and `legacy_password_query: true`.
- Enable `options.require_metadata_for_files` to block downloads, full-size views and video playback when the proxy or the share hides metadata. Previews remain available. The proxy does not remove embedded metadata.
- Enable `security.validate_upload_content` to compare media signatures with declared types for direct, multipart and chunked uploads. Direct uploads use temporary storage and recheck access before forwarding. The strict profile enables both file restrictions.

## [1.24.1] - 2026-12-13

### Security

- Collecting a protected ZIP now requires the same proxy session or explicit password that started the job. Another session on the same share receives HTTP 404.
- The proxy returns HTTP 404 for asset details when Immich marks the asset as trashed. Share previews skip known trashed covers and use the next visible photo when available.

### Fixed

- Converted downloads and ZIP entries keep the correct file extension when Immich includes parameters in the response content type.
- Static files and ZIP downloads now handle byte ranges consistently. A request for only the last zero bytes of a nonempty file returns HTTP 416.

## [1.24.0] - 2026-12-12

### Security

- The proxy limits requests to Immich across all shares. By default, each instance allows 256 requests per second and 64 active requests. Uploads, original downloads and ZIP jobs share up to half of each limit so visitors can still browse.
- Thumbnails have a separate limit of 1,800 requests per IP per minute. Per-IP limits return HTTP 429. When the instance runs out of capacity, it returns HTTP 503 with `Retry-After`.
- Shared galleries disable PostHog session recording and autocapture. Analytics events use route templates and omit share keys, slugs, filenames and album titles.

### Performance

- The gallery keeps visible thumbnails mounted while loading older months. The browser downloads originals and ZIPs directly without buffering entire files in the web app.
- ZIP preparation and delivery stop reading album pages once the proxy has verified every selected asset. The proxy rejects duplicate IDs.
- The web app skips checksums for direct uploads and loads the PostHog SDK only when analytics is enabled.

### Fixed

- Active video streams and downloads can continue past one minute. Upload requests have up to 15 minutes to complete while data keeps flowing.
- Multi-chunk uploads can retry the last chunk after transient forwarding errors. Immich v2 uploads report HTTP 409 when the file reached Immich but the proxy could not confirm album membership.
- Failed album reads now return an error instead of showing an empty gallery.

### Upgrading

- The repository Compose file binds port 3000 to `127.0.0.1`. Use a host reverse proxy or a shared private Docker network. When `trust_proxy_headers` is enabled, configure the edge to replace incoming client IP headers with a single verified address.
- Allow space for both staged files and completed ZIPs. The defaults are 8 GiB of shared temporary storage, 2 GiB per ZIP and 1 GiB of free space. The proxy retains up to 128 jobs and removes completed jobs after ten minutes.
- The strict and read-only profiles disable chunked uploads and cap direct requests at 25 MiB. Disable uploads on the Immich link for read-only access.
- Point `immich.url` directly at the Immich API. Only read requests follow redirects. See the [configuration guide](https://github.com/danibram/immich-proxy-go/blob/v1.24.0/docs/specs/config.md#capacity-and-storage) for tuning options.

## [1.23.0] - 2026-12-07

### Security

- Access logs use fixed route names and omit URLs and request headers. Share keys, slugs and query credentials stay out of request logs.
- ZIP progress and upload chunks are scoped to the visitor who started the transfer. The proxy checks current permissions before serving the ZIP or forwarding a completed upload.
- Immich media redirects can forward only the required range header to a configured storage origin. The proxy keeps share credentials on the Immich origin.

### Performance

- The gallery loads large Immich v3 albums one month at a time. Older clients can still request the complete album.
- Uploads check the share at the start and before forwarding. Intermediate chunks use the local upload session.
- ZIP requests have a 512 KiB body limit and a 10,000-asset cap. The proxy reserves a job slot before loading the album.

### Upgrading

- Upload clients should submit files through the upload endpoint. The old upload-check route has been removed. Immich still detects duplicates during upload.
- Log consumers should use the new `route` field. The proxy now reports the duration in seconds as a number, along with status and response bytes.

## [1.22.0] - 2026-12-06

### Security

- Password-protected shares now use a random session ID in the browser. The proxy keeps the password in memory and expires the session at the earlier of the session limit and the share's expiry.
- Immich authorization checks coordinate session and media permission revocation. A delayed result can no longer replace a newer authorization decision. Temporary login errors and access errors from media storage preserve existing share sessions.
- The proxy caps browser caching of thumbnails served with a session cookie at the session deadline.

### Upgrading

- Visitors with an open session will need to enter the album password again. Sessions live in one proxy process and expire when it restarts.
- The proxy ignores `security.cookie_secret`, `IPP_COOKIE_SECRET`, and `COOKIE_SECRET`. Remove those settings after upgrading all instances.

## [1.21.0] - 2026-12-03

### Gardening

This release makes the repository easier for people and coding agents to work in. A contributor changing a download rule can now find it in `share`, follow it through the ZIP workflow, and run the HTTP contract tests to see what a visitor would receive.

- Rust is the only backend. Local development, CI and Docker now build the same implementation. Anyone who needs to build the retired Go target can use the `v1.20.0` source tag.
- The backend groups code by responsibility. `share` owns the public view and transfer permissions, `download` owns ZIP jobs, `upload` owns upload sessions, and `immich` handles differences between Immich v2 and v3. The glossary and diagrams explain how the pieces fit together. [Domain glossary](https://github.com/danibram/immich-proxy-go/blob/v1.21.0/CONTEXT.md) · [Architecture guide](https://github.com/danibram/immich-proxy-go/blob/v1.21.0/docs/architecture.md)
- The gallery uses one description of an upload chunk. Its byte offset and length determine the HTTP range and whether it completes the file. Tests cover the last short chunk and the wait for Immich to acknowledge it.
- CI compares the public HTTP contract with the released Rust binary, including signed cookies, share permissions, response headers and ZIP contents. The release workflow checks that each native image serves both a health response and a gallery asset before publishing the multi-platform tag.

### Fixes

- A file that exceeds the chunked upload limit can now use a direct upload when it fits the direct limit. Pausing the upload queue during retry backoff also prevents a new file attempt until the visitor resumes.
- The upload sheet distinguishes sending bytes from waiting for Immich. Finishing the request body now triggers the processing indicator explicitly.
- Switching albums while a ZIP is being prepared keeps subsequent polls and the download URL on the share that created the job.
- When the browser cannot create a canvas for a protected image, the viewer now retries the image and can fall back to a smaller preview.

## [1.20.0] - 2026-12-03

### Changes

- The published amd64 and arm64 images now run the Rust proxy. Existing album URLs and configuration still work. The Go backend remains available with `docker build --target go .`.
- The gallery checks access in the background. Visitors can keep browsing while Immich responds. If Immich revokes access, the gallery closes or asks for the album password.
- Repeated thumbnail and video requests can reuse an access check for up to five minutes. Originals, uploads and ZIP downloads check permissions before serving the request.
- Multi-photo downloads show progress while the server packages the ZIP and while the browser receives it. A failed transfer appears in the download dialog.

## [1.19.0] - 2026-12-03

### Features

- Publish the project homepage and interactive album demo

## [1.18.0] - 2026-12-03

### Features

- Open the photo picker in one tap and start uploads from album drops

- Animate album header collapse and selection with a reversible horizontal flip


### Performance

- Begin uploading large selections while later files are still being prepared

## [1.17.0] - 2026-08-23

### Documentation

- 📝 Document the single-route chunked protocol

Rewrite the api.md chunked section for POST /upload + DELETE /upload/{id}
with the Content-Range and X-Upload-* headers, and drop the 4-route docs.
Document max_upload_sessions_per_share, the spool budget, and the
16384 MB upper bound on max_chunked_upload_size in config.md and config.yaml.


### Features

- ✨ Chunked uploads: split large files under Cloudflare's 100 MB cap

photos.dbr.io sits behind Cloudflare's free plan, which rejects request
bodies over 100 MB at the edge. Every video upload died there: upload-check
passed, the POST /api/assets that followed never reached the origin.

The client now slices any file over the chunk size (50 MB by default), PUTs
the pieces, and the proxy spools them to disk and streams the reassembled
file to Immich as one ordinary multipart upload. Same checksum dedupe, same
album association, same response relayed back, so the queue's state machine
is untouched: uploadAssetChunked slots in as deps.uploadFile.

Backend
- internal/upload: session store (in-memory map + per-session spool dir),
  temp-file-plus-rename chunk writes, lazy concatenating reader, TTL sweep
  on a 5 minute ticker, spool root wiped at startup.
- Four endpoints inside the existing /s/{key}/api group, so hotlink
  protection and the general rate limiter apply. Every one runs the same
  gates as UploadAsset and 404s a session opened under another share key.
- Completion verifies chunk presence and size, re-checks the declared SHA-1
  before contacting Immich (422 on mismatch), then streams through io.Pipe.
  Session dies on success and on 4xx; a 5xx keeps it so completion can be
  retried without resending bytes.
- Per-request read/write deadlines are cleared on the chunk and completion
  handlers: the server-wide 30s/60s values are sized for small API calls.
- Album-add plus response relay extracted from UploadAsset into
  relayUploadResponse, shared by both paths.

Frontend
- The XHR stall watchdog moved into sendWithWatchdog and is reused by
  uploadAsset and uploadChunk. Completion sends no body, so it gets only an
  absolute timeout.
- Progress is completedBytes + inFlightLoaded, capped at 99 until completion
  resolves; 99.9 marks "proxy is talking to Immich" and shows "Processing…".
- Two extra attempts per chunk for retryable errors; a permanent status
  aborts the session and rethrows so the queue classifies it (413 stays
  "too large"). Any terminal failure DELETEs the session.
- Files over the advertised maximum fail as 413 client-side, before a byte
  travels.

The proxy advertises chunk size, chunked maximum and single-request maximum
as ipp-upload-* meta tags; chunked-max 0 pins the client to single-shot.


### Refactor

- ♻️ Collapse chunked uploads to one Content-Range route

Replace the 4-route session protocol (create/PUT/complete/DELETE) with a
single POST /s/{key}/api/upload that carries every chunk, plus a small
DELETE /upload/{uploadId} abort. The chunk at offset 0 creates the session
and declares the file; the chunk that completes it triggers the forward to
Immich in the same request. Sessions are keyed by {shareKey, uploadId}.

Removing the interaction between routes closes the DELETE-vs-PUT and
complete-vs-GC bug classes and drops two round-trips.

Security fixes carried over from the review:
- Forward through the no-total-timeout media client (UploadAssetStreaming),
  so a multi-gigabyte upload is no longer killed by the 30s API client.
- Clear the server write deadline on every chunk and an idle read deadline
  (re-armed per Read) on the body, so a slow chunk still gets its 204 and a
  slowloris cannot pin a goroutine and an fd.
- Normalize the declared content type through mime.ParseMediaType, rejecting
  CR/LF, so nothing can be smuggled into the Immich multipart part header.
- Seal the session (remove it from the live map) before the forward, so no
  re-write, DELETE or sweep can change the verified bytes or unlink them
  mid-stream. A per-instance random spool dir keeps a re-created uploadId
  from colliding with an in-flight forward.
- Account committed spool bytes against a per-instance budget, guard
  concurrent writes to one index, and add a per-share session cap so one
  share cannot claim the whole pool. Only a successful write refreshes
  lastActivity, so a failed request cannot keep an idle slot alive.
- Robust Destroy/Sweep: removeAllRetry retries on ENOTEMPTY and logs a
  non-nil error instead of dropping it.
- NewStore refuses a non-empty dir it did not create; config validates an
  upper bound on max_chunked_upload_size and the spool dir.
- Truncated body is a 400 at Info; chunkReader guards a zero-length read.
- The SPA advertises chunking from the resolved store state, so a spool that
  failed to open falls back to single-shot instead of 404-ing large files.

- ♻️ Rewrite the web chunked uploader to the single-route protocol

The client now generates an upload id, slices the file by the advertised
chunk size, and POSTs each piece to /upload with a Content-Range; the first
chunk carries the file metadata headers. Per-chunk retry for retryable
errors, permanent 4xx aborts, and abort on any terminal failure (the server
cleans up on every outcome, so this is best-effort).

The final chunk carries the forward to Immich, so sendWithWatchdog gains
disableStallAfterUpload: once the body is fully sent the stall watchdog is
disarmed and only the absolute timeout governs the long forward. Progress is
committed plus in-flight over file size, capped at 99, then Processing once
the final chunk's bytes are sent.

The queue.uploadFile contract is unchanged. routeUpload now uses the larger
of the chunked and single caps as its hard ceiling.


### Security

- 🔒 Chunked upload: free the slot on a bad first chunk, widen the forward header timeout

A first chunk whose declared range did not match its length created the
session before the length check ran, so ~11 one-byte requests filled a
share's session cap and locked it out of uploads until the 2h TTL sweep.
Validate the range against the declared total and chunk size before
reserving a session, and DiscardIfEmpty frees a session whose first write
failed. The forward to Immich now uses a client with a 5m response-header
budget: its header phase begins after a multi-GB body is written, which the
30s media client could cut short and false-fail an upload that landed.


### Testing

- ✅ Test the single-route chunked protocol and its security fixes

Store-level tests (internal/upload, run with -race): cap and per-share
reservation, idempotent re-PUT accounting, concurrent same-index guard, the
spool budget, TTL sweep with accounting, seal hides a session from the sweep,
a foreign-dir NewStore refusal, and the DELETE-racing-write orphan check over
300 rounds.

Handler tests rewritten to the one-route protocol: lifecycle, wrong range and
misalignment, CRLF content type rejected before spooling, checksum mismatch,
cross-share isolation, per-share budget with no lastActivity refresh on a
failed request, oversize, idle sweep, re-PUT, disabled, first-chunk
validation, name sanitization, duplicate relay, abort, and a mid-forward
re-write refused with the forwarded bytes unchanged.

- ✅ Add a chunked-upload e2e case behind a body cap

A second Caddy site (caddy-chunked, port 8082) caps request bodies at 2 MB,
standing in for Cloudflare's edge limit. assert-chunked-upload.sh uploads a
noise PNG a few MB large through the reverse proxy: a single POST /assets is
rejected with 413 by the cap, the same file uploaded in 1 MB chunks is
accepted, and the stored original fetched back through the share has the same
SHA-1 as the fixture. Runs under caddy after the scenarios unless
--no-chunked-upload is passed.

## [1.16.1] - 2026-07-22

### Bug Fixes

- 🐛 Mobile hero actions were untappable under the sticky topbar

The redesigned mobile header put the actions in the hero's first row —
spatially under the expanded topbar, which is an EMPTY transparent sticky
strip (z-30) at that moment. Every tap on the '+' landed on the topbar and
died; a long-press 'worked' only because the incidental scroll collapsed
the header, moving the actions into the real topbar. Verified by hit-test
in production: elementFromPoint on the button center returned .topbar.

- The expanded mobile topbar no longer intercepts events
  (pointer-events: none until collapsed / selection mode).
- Touch targets bumped 38px -> 40px (PRODUCT.md floor).
- New e2e: mobile hit-test + tap on '+' opens the upload sheet (regression
  pin), desktop Add photos opens the sheet; upload modal gains a root
  testid.

## [1.16.0] - 2026-07-15

### Features

- ✨ Redesign the share header: one surface, two quiet actions

The topbar painted its own greener dark (backdrop saturate(180%) amplifying
the tinted bar background, always-on in wide mode) over the neutral gallery,
buried Download all behind a one-item overflow menu, and pushed a saturated
upload pill as the loudest element on screen — against PRODUCT.md's 'photos
lead; chrome recedes'.

- One surface: the bar is transparent over the photos and only gains a
  neutral scrim (blur, no saturate) when pinned/collapsed.
- Two actions, quiet: selection (icon) and Add photos (tonal, primary end
  slot). The overflow menu is gone; Download all is gone — downloads flow
  through selection (select icon -> select all -> download), which the
  header e2e now pins.
- Own accent: oklch(0.72 0.17 152) replaces raw #22c55e; accent glow token
  deleted; tonal fg token per theme.
- Mobile hero: three stacked rows (~180px) become one compact row; photos
  start immediately.

## [1.15.4] - 2026-07-15

### Bug Fixes

- 🐛 Group photos by their true local day (last photo of the day vanished)

The v3 timeline mapping faked localDateTime with the UTC fileCreatedAt,
ignoring the localOffsetHours column Immich already sends — so photos
taken late in the evening grouped under the wrong day. Worse: the
per-asset detail endpoint returns the CORRECT local time, and the viewer
lazily merges it into the store, so opening a boundary photo re-grouped
it live — the 'last photo of the day disappears after viewing it' bug.

Two layers:
- timeline.go applies localOffsetHours (tested at +2h and -5h30m).
- mergeAssetDetails keeps the timeline's grouping keys authoritative so
  a detail response can never move a photo between days mid-session.

## [1.15.3] - 2026-07-15

### Bug Fixes

- 🐛 Detect already-complete images after loader resets (stuck poster)

A browser-cached image can finish loading before the retry machine's
key/ladder reset runs (viewer opening, slide reuse). The reset cleared
loaded=false while the <img> already held the target src fully decoded —
no further load event ever fires for an unchanged src, so the blurry
poster stayed on top of a perfectly loaded image until a lucky remount.
The machine now takes the element via ref and, after every reset, checks
complete/naturalWidth against the current src in a microtask.

## [1.15.2] - 2026-07-15

### Bug Fixes

- 🐛 Remove the flash after opening a gallery photo with View Transitions

### Maintenance

- ⬆️ Upgrade Vitest and its V8 coverage provider to v4

## [1.15.1] - 2026-07-15

### Bug Fixes

- 🐛 Align Docker builder with Go 1.23

## [1.15.0] - 2026-07-15

### Documentation

- 📝 Explain what each API route is for

Every endpoint section now opens with its purpose: what it does, which part
of the client calls it and when, and the relevant limits (rate limiting,
caching, size caps). Adds the missing Get Asset Details section and the
downloadQuality/zoomQuality fields to the shared-links/me example.


### Features

- ✨ Add gallery view transitions

Animate shared photos between the virtual gallery and fullscreen viewer while preserving URL history, reduced-motion preferences, and unsupported-browser fallbacks.


### Miscellaneous

- **deps:** Bump actions/setup-node from 4 to 6

- **deps:** Bump actions/checkout from 4 to 6

- **deps:** Bump actions/setup-go from 5 to 6

- **deps:** Bump github.com/spf13/viper from 1.19.0 to 1.21.0 in /proxy

- **deps-dev:** Bump vite-plugin-solid from 2.11.10 to 2.11.12 in /web


### Other

- Merge pull request #1 from danibram/dependabot/github_actions/actions/setup-node-6

chore(deps): bump actions/setup-node from 4 to 6

- Merge pull request #2 from danibram/dependabot/github_actions/actions/checkout-6

chore(deps): bump actions/checkout from 4 to 6

- Merge pull request #3 from danibram/dependabot/github_actions/actions/setup-go-6

chore(deps): bump actions/setup-go from 5 to 6

- Merge pull request #6 from danibram/dependabot/go_modules/proxy/github.com/spf13/viper-1.21.0

chore(deps): bump github.com/spf13/viper from 1.19.0 to 1.21.0 in /proxy

- Merge pull request #10 from danibram/dependabot/npm_and_yarn/web/vite-plugin-solid-2.11.12

chore(deps-dev): bump vite-plugin-solid from 2.11.10 to 2.11.12 in /web

- Bump docker/build-push-action from 6 to 7

Bumps [docker/build-push-action](https://github.com/docker/build-push-action) from 6 to 7.
- [Release notes](https://github.com/docker/build-push-action/releases)
- [Commits](https://github.com/docker/build-push-action/compare/v6...v7)

---
updated-dependencies:
- dependency-name: docker/build-push-action
  dependency-version: '7'
  dependency-type: direct:production
  update-type: version-update:semver-major
...

Signed-off-by: dependabot[bot] <support@github.com>

- Merge pull request #15 from danibram/dependabot/github_actions/docker/build-push-action-7

Bump docker/build-push-action from 6 to 7

- Bump docker/login-action from 3 to 4

Bumps [docker/login-action](https://github.com/docker/login-action) from 3 to 4.
- [Release notes](https://github.com/docker/login-action/releases)
- [Commits](https://github.com/docker/login-action/compare/v3...v4)

---
updated-dependencies:
- dependency-name: docker/login-action
  dependency-version: '4'
  dependency-type: direct:production
  update-type: version-update:semver-major
...

Signed-off-by: dependabot[bot] <support@github.com>

- Merge pull request #16 from danibram/dependabot/github_actions/docker/login-action-4

Bump docker/login-action from 3 to 4

- Bump github.com/go-chi/cors from 1.2.1 to 1.2.2 in /proxy

Bumps [github.com/go-chi/cors](https://github.com/go-chi/cors) from 1.2.1 to 1.2.2.
- [Release notes](https://github.com/go-chi/cors/releases)
- [Commits](https://github.com/go-chi/cors/compare/v1.2.1...v1.2.2)

---
updated-dependencies:
- dependency-name: github.com/go-chi/cors
  dependency-version: 1.2.2
  dependency-type: direct:production
  update-type: version-update:semver-patch
...

Signed-off-by: dependabot[bot] <support@github.com>

- Merge pull request #9 from danibram/dependabot/go_modules/proxy/github.com/go-chi/cors-1.2.2

Bump github.com/go-chi/cors from 1.2.1 to 1.2.2 in /proxy

- Bump go.uber.org/zap from 1.27.0 to 1.28.0 in /proxy

Bumps [go.uber.org/zap](https://github.com/uber-go/zap) from 1.27.0 to 1.28.0.
- [Release notes](https://github.com/uber-go/zap/releases)
- [Changelog](https://github.com/uber-go/zap/blob/master/CHANGELOG.md)
- [Commits](https://github.com/uber-go/zap/compare/v1.27.0...v1.28.0)

---
updated-dependencies:
- dependency-name: go.uber.org/zap
  dependency-version: 1.28.0
  dependency-type: direct:production
  update-type: version-update:semver-minor
...

Signed-off-by: dependabot[bot] <support@github.com>

- Merge pull request #13 from danibram/dependabot/go_modules/proxy/go.uber.org/zap-1.28.0

Bump go.uber.org/zap from 1.27.0 to 1.28.0 in /proxy

- Merge pull request #39 from danibram/codex/gallery-view-transitions

✨ Add gallery view transitions

- 💄 Make the album header photo-first

- 🔥 Remove dead frontend code

- Merge pull request #40 from danibram/codex/album-first-header

💄 Make the album header photo-first

- Bump github.com/go-chi/chi/v5 from 5.1.0 to 5.3.1 in /proxy

Bumps [github.com/go-chi/chi/v5](https://github.com/go-chi/chi) from 5.1.0 to 5.3.1.
- [Release notes](https://github.com/go-chi/chi/releases)
- [Changelog](https://github.com/go-chi/chi/blob/master/CHANGELOG.md)
- [Commits](https://github.com/go-chi/chi/compare/v5.1.0...v5.3.1)

---
updated-dependencies:
- dependency-name: github.com/go-chi/chi/v5
  dependency-version: 5.3.1
  dependency-type: direct:production
  update-type: version-update:semver-minor
...

Signed-off-by: dependabot[bot] <support@github.com>

- Merge pull request #31 from danibram/dependabot/go_modules/proxy/github.com/go-chi/chi/v5-5.3.1

Bump github.com/go-chi/chi/v5 from 5.1.0 to 5.3.1 in /proxy


### Refactor

- ♻️ Harden gallery transition ownership

## [1.14.0] - 2026-07-13

### Documentation

- 📝 Sync docs with code

- config.md: document share_media_cache_ttl / protected_media_cache_ttl
  (missing since 1.5/1.6); cache_ttl is the static-asset TTL, not unused.
- api.md: overview gains asset-details, extensioned thumbnail, upload-check,
  /raw and /og-cover routes; document the CDN-cacheable thumbnail.{ext} form,
  video Range/206 seeking, the x-immich-checksum upload header and early
  200-duplicate response (the response example still showed the deleted
  'duplicate' field — it is {id, status}); new Pre-upload Check section.
- README: upload feature list reflects the current pipeline (optimistic grid,
  checksum dedupe, retries/offline); viewer list gains thumbhash placeholders
  and video seeking; config example includes the media cache TTLs.


### Other

- 🔥 Prune endpoint surface: 4 routes removed or merged

- Remove dead GET /albums/{albumID} (album details are embedded in
  /shared-links/me; the web client's getAlbum had no call sites)
- Remove GET /health alias; /healthcheck is the single health endpoint
- Sunset the legacy extensionless GET /assets/{id}/thumbnail — the
  pre-1.7 HTML that emitted those URLs was served no-store, so no
  client can still hold them; only /thumbnail.{ext} remains
- Merge GET {share}/og-cover into GET {share}/raw: ServeSingleImage now
  resolves album covers (album thumbnail asset → first asset) and
  ShareIndexHead points og:image at /raw. Covers of password-less
  shares keep the public max-age=3600 default (operator TTLs win);
  password-protected shares stay on the stricter private/no-store
  thumbnail policy

- Merge pull request #38 from danibram/codex/prune-endpoints

♻️ Prune endpoint surface: drop dead/alias/legacy routes, merge og-cover into raw

## [1.13.1] - 2026-07-13

### Bug Fixes

- 🐛 Fast swipes no longer swallow steps; history pushes debounced

Two mechanisms made rapid swiping feel stuck:
- A step requested mid-animation overwrote the pending one and killed its
  fallback timer, so N fast swipes advanced one image. The carousel now
  commits the in-flight step when a new gesture or step begins.
- One pushState per image navigation runs into browser rate limits under
  sustained fast swiping (Safari throws past ~100/30s). Pushes are now
  debounced 400ms — only the image the user settles on mints a history
  entry — wrapped in try/catch, and the stale suppress-flag bug (a popstate
  left it armed, eating the next legit navigation's entry) is gone:
  lastHistoryId alone dedupes popstate-driven changes.

Playwright's webServer now builds before serving and never reuses a
stale preview: specs were silently running against an old dist/.

## [1.13.0] - 2026-07-13

### Bug Fixes

- 🐛 Browser Back steps through viewed images before closing the viewer

Navigation replaced the hash in place and any popstate closed the viewer,
so Back always dumped the user to the gallery and then out of the share.
Google-Photos model instead: every viewed image pushes its own history
entry; popstate with an asset hash navigates the carousel there (resyncing
depth from the entry state, without re-pushing); explicit close unwinds
all our entries with a single history.go(-depth) so no hash residue is
left behind. E2e covers Back/Forward stepping and the unwind-on-close.


### Other

- 🛠️ Media reliability: no cached transient authz errors, tile/slide retries, thumbhash placeholders, streaming-safe media transport

Five-item image-loading reliability package:

1. shareAuthzCache no longer caches transient errors (upstream blip no
   longer kills every media request for a share for 60s after recovery).
2. Grid tiles and viewer slides retry a failed image once (marked
   &retry=1 so clean URLs stay CDN-cacheable), then downgrade size, then
   settle on a persistent placeholder instead of rendering nothing.
3. Grid loads the small webp `thumbnail` size; the viewer keeps loading
   `preview` but shows the browser-cached grid thumbnail as an instant
   poster underneath until the preview arrives (no blank slides).
4. The thumbhash already shipped by the timeline API is decoded (via the
   tiny `thumbhash` package, memoized) and painted behind tiles and
   slides while they load and in failure placeholders.
5. Media transport split: JSON/API keeps the 30s total-deadline client;
   media streaming uses a client with no total timeout (dial 10s,
   TLS 10s, response-header 30s, MaxIdleConnsPerHost 16) so long videos
   are not killed mid-body, the streaming copy aborts only after 60s
   without progress, and the video route forwards Range and passes
   206/Content-Range/Accept-Ranges through for seeking.

- Merge pull request #37 from danibram/codex/media-reliability

Media reliability: transient-error caching, tile/slide retries, thumbhash placeholders, streaming-safe transport


### Testing

- 🧪 Make retry e2e robust to initial-layout tile remounts

## [1.12.0] - 2026-07-13

### Features

- ✨ Configurable media quality tiers, viewer zoom, deep links, and atomic ZIP jobs

- options.max_download_quality (preview|fullsize|original, default original)
  caps image download quality; videos always keep original bytes. Converted
  downloads get a filename extension matching the served Content-Type.
- options.max_zoom_quality (preview|fullsize, default preview) gates the new
  viewer zoom. Full-size viewing additionally requires the Immich link's
  allowDownload — it is Immich's full-resolution disclosure gate; the proxy's
  download UI switch deliberately does not affect zoom.
- Viewer: pinch/wheel zoom with a tested useViewerZoom hook, fullscreen,
  #asset deep links with history handling (Back returns to the gallery),
  dark mode via prefers-color-scheme.
- /raw route serves an individual image share embeddable (no Sec-Fetch
  guard), permission-aware.
- ZIP download jobs rebuilt: assets stage atomically through a 4-worker
  pool with retries (408/429/5xx); a ready job always contains every
  requested file — no more silently incomplete archives. Entries use ZIP
  STORE (photos/videos don't recompress).
- Fullsize responses are always no-store; preview/thumbnail caching
  unchanged.
- e2e: new share-viewer-experience spec, wired into run.sh.

## [1.11.2] - 2026-07-10

### Bug Fixes

- 🐛 Return 413 for oversized uploads via errors.As on MaxBytesError

The handler compared err.Error() == "http: request body too large", but
the error arrives wrapped (wrapTransportError → *url.Error →
*http.MaxBytesError), so the branch never fired and oversized uploads
answered 500. Unwrap with errors.As instead, and add the missing
regression test (2 MB body against a 1 MB limit → 413 with the size
message). The upload mock now consumes the request body like real Immich
does, which is what lets MaxBytesReader trip in-test. (F1)


### Other

- Merge pull request #36 from danibram/codex/upload-review-fixes

Upload subsystem: apply code-quality review findings F1-F8


### Refactor

- ♻️ Move upload retries into the queue; collapse too-large; tile-local previews

Restructures the upload subsystem around single ownership (F2-F4, F7, F8):

- F4: the retry loop moves from client.uploadAssetWithRetry into
  UploadQueue.runUpload. The client keeps single-attempt uploadAsset
  (with the stall watchdog); the queue owns attempt/maxAttempts as item
  state, notifies the adaptive policy from ONE site, and fires
  onRetryScheduled itself (analytics). uploadAssetWithRetry,
  UploadRetryHooks and the onRetry relay are deleted (-16 lines in
  client.ts, plus the 92-line uploadAssetWithRetry test block, replaced
  by 4 queue-level retry tests). Retry tunables compose in the modal via
  the exported uploadRetryDelaysMs(), so the e2e localStorage hooks keep
  working unchanged.

- F3+F7: 'too-large' folds into 'failed' with a classified
  failureKind ('too-large' | 'error') + optional short failureDetail
  (e.g. "HTTP 500") set by the modal's classifyFailure at the edge.
  The raw ApiError.message (potentially a full HTML body) no longer
  reaches the item or the UI; captions are i18n (upload.tooLarge /
  upload.failed — the latter was a dead key, now used). The private
  TERMINAL set and all five 'failed' || 'too-large' pair-checks are
  gone; queue.ts exports isTerminal/isFailed as the single owner. The
  double caption bug (too-large rendering both the localized caption
  AND the raw string) is fixed. e2e specs updated deliberately:
  resilience now pins the 'Too large' caption (and asserts the raw body
  is absent); pipeline drops the impossible too-large tile check.

- F2: object-URL preview ownership moves into the tile: created on tile
  mount, revoked + broken-flag in tile-local onCleanup/signal. The
  previews Map, broken Set, releasePreviews/markBroken helpers and their
  four call-site threads are deleted (~45 lines); reconcile-by-id keeps
  tile identity stable so lifetimes are exactly right.

- F8: XHR error/timeout/abort registration folded into one loop over
  [xhr, xhr.upload] (settle guard already order-safe); pump() hoists the
  running set out of the loop; the two status==='uploading' Shows merge.


### Testing

- ✅ Fix vacuous modal tests, delete vestiges, extract mockLink helper

- F6: the drag test queried .border-dashed (a class that no longer
  exists) inside an if — it asserted nothing. It now requires .dropzone
  to exist and asserts the drag text change. The progress test asserts
  the rendered 50% after progressCallback(50). The two close-button
  tests are replaced by real assertions: clicking calls onClose exactly
  once, and while uploading the button is disabled and clicks are
  ignored. The 7x-repeated getSharedLink stub collapses into mockLink().

- F5: the unused UploadResult.duplicate stub and the api.uploadAsset
  mock notes: duplicate?: boolean is deleted from client.ts (previous
  commit) and its stub here; uploadAsset flipped from never-used to the
  only upload mock, since the modal now calls the single-attempt API
  (uploadAssetWithRetry mock deleted).

- Adapts to the new shapes: retrying is driven through the queue's
  retry loop via the ipp:upload-retry-delays-ms localStorage tunable
  (cleaned in beforeEach); permanent failures assert the localized
  captions ('Too large') and that raw response bodies never render.

## [1.11.1] - 2026-07-09

### Other

- Merge pull request #35 from danibram/codex/remove-native-bulk-check

♻️ Remove the never-activating native bulk-check path


### Refactor

- ♻️ Remove the never-activating native bulk-check path

Reverts the capability ladder added in #34. Immich is an external
dependency we don't change, so the native branch could never activate
against any server we target — it was dead code whose only effect was
making the upload-check handler harder to reason about. The checksum
probes are the one and only mechanism.

## [1.11.0] - 2026-07-09

### Features

- ✨ Use Immich's native bulk-upload-check when the server allows shared-link auth

/upload-check now runs a capability ladder instead of always probing:

1. Native: one POST /api/assets/bulk-upload-check answers the whole list.
   Current Immich (verified v3.0.1 + main) gates the route with
   @Authenticated({permission: AssetUpload}) WITHOUT sharedLink: true, so
   shared-link auth gets 401/403 today — an upstream Immich PR proposes
   allowing it, and this proxy is ready the moment a server ships it.
2. Fallback: the existing per-checksum probe technique (x-immich-checksum
   + intentionally-invalid multipart, bounded fan-out 8) — unchanged.

Capability is detected on first use with a ONE-item bulk request and cached
server-wide following the SupportsSharedLinkLogin pattern: supported ~1h,
unsupported 10min (fast pickup of upstream upgrades), transport errors and
ambiguous statuses (400/5xx) never cached. On a supported server the first
request costs detection + remainder (2 calls) and every later request exactly
one call for up to 500 items — Immich's AssetBulkUploadCheckDto declares no
array length limit (plain z.array on v3.0.1 and main), so no chunking is
needed.

Response semantics are identical on both paths (reject+duplicate ⇒
exists:true with assetId; anything else fails open as exists:false), so the
frontend contract is untouched — web/src has zero changes.

The e2e tester now hits /upload-check twice and run.sh asserts the proxy
logged the detection-and-fallback decision exactly once against the running
Immich (which rejects shared-link bulk checks), pinning the DETECTION +
FALLBACK + CACHE behavior end-to-end.


### Other

- Merge pull request #34 from danibram/codex/native-bulk-check

✨ Use Immich's native bulk-upload-check when the server allows shared-link auth

## [1.10.0] - 2026-07-09

### Bug Fixes

- 🐛 Add upload stall watchdog, retry with backoff, and retry-failed UI

A stalled TCP connection never fires load/error on its own, so one bad
upload froze the whole sequential queue forever (prod incident: family on
hotel wifi). The XHR now aborts after 30s without an upload.progress event
(plus a generous 10min absolute timeout as backstop) and transient failures
— network error, stall, 5xx, 429 — retry automatically with 1s/4s backoff.
Permanent 4xx (413/415) fail immediately; Immich's checksum dedupe makes
re-sends after ambiguous failures safe (verified in prod: 25 re-uploads
deduped at 0.24s each).

The modal shows retries honestly ("Retrying (2/3)…", i18n en+es), resets
the bar per attempt, keeps draining past permanently-failed files, and
offers a "Retry failed (n)" button for files that exhausted their retries.


### Documentation

- 📝 Document x-immich-checksum dedupe contract in the API spec


### Features

- ✨ Forward x-immich-checksum and add checksum-probe /upload-check endpoint

POST {share}/api/upload-check accepts {files:[{name,checksum}]} and answers
per-file {exists, assetId} without moving any file bytes: each checksum is
probed via a tiny POST /api/assets carrying x-immich-checksum and an
intentionally-invalid multipart (probe.xyz). Immich's AssetUploadInterceptor
short-circuits to 200 {status:duplicate} before consuming the body when the
checksum exists; otherwise the file filter rejects the probe with 400 before
creating anything (verified against Immich source at 2db1e02cdf; pinned by
e2e). Probes fan out with bounded concurrency (8), lists cap at 500, probe
failures fail open. Uploads now forward the client's x-immich-checksum so
Immich dedupes even mid-upload retries.

- ✨ Add hash-then-upload core: SHA-1 worker, adaptive pool, upload queue

- sha1.ts + hash.worker.ts: incremental SHA-1 over 5 MiB slices with
  @noble/hashes (same approach and library as Immich's own web client;
  crypto.subtle can't stream and is missing on plain-HTTP LAN installs).
- hasher.ts: lazy worker lifecycle with inline fallback and crash handling.
- pool.ts: adaptive concurrency policy — 3 parallel uploads, drops toward 1
  on consecutive stalls/retryable failures, recovers on successes; only one
  >50MB file in flight at a time.
- throughput.ts: EMA (α=0.1) throughput estimator + coarse ETA buckets.
- queue.ts: framework-agnostic state machine (pending → hashing → checking →
  queued → uploading → done|duplicate|failed|too-large) with pause/resume,
  offline-failure re-queueing, retry-failed, and batch dedupe-check wiring.
- client.ts: x-immich-checksum on uploads (every attempt), duplicate 200
  passthrough, POST /upload-check API.
- 60 unit tests across the new modules.


### Other

- 💄 Rewrite UploadModal as an optimistic tile-grid pipeline

Every selected file appears instantly as a preview tile (object URL,
revoked on removal/close — no leaks on 200-photo batches; HEIC that the
browser can't decode falls back to a placeholder via per-file feature
detection, not UA sniffing). Tiles advance pending → hashing → checking →
uploading (per-tile bar + retrying badge) → done | already-in-album |
failed | too-large, driven by the UploadQueue with the adaptive 3-wide
pool. Aggregate byte-weighted bar with 'N of M' and EMA-coarse ETA;
completion summary distinguishes uploaded / already in album / failed.
offline pauses the queue (in-flight rides, failures park instead of
failing), online resumes; beforeunload guards a non-empty queue. i18n
en+es for all new strings.

- Merge pull request #33 from danibram/codex/buttery-uploads

✨ Buttery uploads: optimistic tiles, hash-then-upload dedupe, adaptive pool


### Performance

- ⚡️ Skip redundant album-add on Immich v3 and log client aborts as info

Immich v3 auto-associates shared-link uploads with the album, so the
proxy's explicit album-add was one wasted round-trip plus a scary
'failed to add asset to album ... 403' warn per photo (the assets appeared
in the album seconds later). Detection reuses the shared-link login
machinery: /api/shared-links/login exists on v3+ only; the probe result is
cached server-wide. v2 keeps the explicit add. If the add is still
attempted and answers 403, that is the v3 auto-add — logged at debug, not
warn; genuine failures keep their warn.

Uploads whose client went away mid-stream (stall-watchdog abort, closed
tab, dropped wifi) now log 'upload aborted by client' at info instead of a
misleading upstream error, so the next incident is diagnosable from logs.


### Testing

- ✅ Add upload fault-injection e2e specs; fix corrupt PNG fixture and v3 drift

New share-upload-resilience.spec.ts drives the incident scenarios end to
end: a stalled first upload POST (route never fulfilled) must be aborted by
the watchdog, retried, completed, and the queue must proceed; a permanent
413 must fail after exactly one POST, not block the next file, and the
retry-failed button must re-attempt to completion. Watchdog/backoff shrink
via localStorage test hooks so a stall costs ~1.5s instead of 30s.

Two pre-existing suite breakages surfaced by immich-server:release drifting
to v3.0.1 (reproduced on main):
- assert-proxy.sh uploaded a 1x1 PNG with a corrupt IDAT (bad CRC);
  current Immich accepts the upload but AssetGenerateThumbnails fails with
  'vipspng: libpng read error', so the newest album asset never got a
  preview and the security matrix's public-thumbnail check 404'd forever.
  Replaced with a valid PNG (verified against Immich's own sharp/vips) and
  made the thumbnail assertion poll — preview generation is async.
- The stale-cookie-on-public-share thumbnail check pinned v2 behavior
  (upstream rejects a wrong password even on public shares). v3 ignores
  passwords on public shares entirely and 200s (verified directly against
  v3.0.1 with and without the password). The assertion now accepts both
  upstream generations and still forbids server errors; the follow-up
  assertion keeps pinning the cookie-cleanup path.

- ✅ Add upload-pipeline e2e specs: optimistic grid, zero-byte dedupe, offline, probe pin

- multi-file happy path asserts the optimistic tile grid before completion
- duplicate flow re-selects uploaded files and asserts 0 upload POSTs and
  0 bytes on the wire (network-event counting), tiles duplicate in seconds
- offline → pause (no failures marked) → online → auto-resume
- mixed PNG/JPEG/HEIC batch; HEIC placeholder via per-file feature detection
- upload-check probe contract pinned against the running Immich: unknown
  checksum creates nothing, known checksum returns the asset id, input caps
- wire the new spec into e2e/run.sh

- ✅ Measure dedupe savings via request.sizes(): Chromium hides multipart XHR bodies from postDataBuffer

- ✅ Measure upload bytes via the sent Content-Length header

Chromium exposes neither postDataBuffer nor sizes().requestBodySize for
multipart XHR bodies (verified with a standalone probe: both empty while
the wire carried 70,183 bytes); allHeaders()['content-length'] reports the
exact payload+framing size.

- ✅ Print dedupe-savings measurement to stdout for run evidence

## [1.9.0] - 2026-07-08

### Features

- ✨ Add pure timeline layout engine (justified rows, window math, anchoring)

computeTimelineLayout: date groups + asset ratios + container width ->
absolute row offsets and total height (greedy justified rows, ratio
clamps, per-group sections with headers). computeRowRange: binary search
of the visible row window. captureAnchor/restoreAnchor: keep the
top-visible asset stable across relayouts. Pure functions, unit tested.


### Other

- Merge pull request #30 from danibram/codex/virtual-window

♻️ Virtual window timeline: derive the gallery from scrollTop


### Performance

- ⚡️ Harden drag settle detection and cut per-frame reflow

- No scrollend listener: Chromium fires it after every programmatic
  scrollTop assignment, which ended the fast-scroll freeze between
  scrubber moves and loaded a window per intermediate position
  (497 requests per drag on the 520-asset album; 0 after this fix).
- Settle timer verifies on the next frame before unfreezing, so a
  main-thread stall with queued mousemove teleports can no longer
  burst-load mid-drag.
- boxTop (layout box offset in the scroll content) is cached and
  refreshed on measure/settle instead of forcing a reflow per scroll
  frame; rows get CSS containment so edge mounts stay local.


### Refactor

- ♻️ Derive the gallery from scrollTop: virtual window replaces per-tile lazy loading

The timeline now renders only the rows inside visible±1.5 viewports,
absolutely positioned inside a spacer of exact layout height. Mount =
load (img src set on mount), unmount = gone; image loads are deferred
while scrollTop teleports (scrubber drags) by freezing the load window
until scroll settles (scrollend or 150ms). Any transient glitch heals on
the next derivation pass because no per-tile load state accumulates.

Deleted: LazyThumbnail 5-state machine, viewportTracker sweep,
thumbnailLoader priority queue (+ their tests) and the scrubber's
hold() coupling. The scrubber now maps dates to exact layout offsets
instead of scanning the DOM.


### Testing

- ✅ Align gallery e2e assertions with the virtual window

- 'expected asset count' now asserts the meta count plus a bounded DOM
  (windowed gallery never mounts the whole album) and that the album end
  loads after scrolling there.
- lazy-load spec asserts request counts (window-sized on open, growing
  after scroll) instead of mounted-node counts.
- the concurrency-cap spec is replaced: with mount=load there is no
  client queue; the invariant is that a full-album teleport requests
  each thumbnail at most once and keeps the DOM window-sized.

- ✅ Add blank-tile stress spec + large-album seeder

5 cycles of aggressive scrubber drags (varying speeds and random
midpoints) then slow wheel through random sections on a ~520-asset
album; after every settle each visible tile must decode within 2s.
This is the regression class the derived window kills by construction.
Skips unless LARGE_SHARE_KEY is seeded (e2e/scripts/seed-large-album.sh).

## [1.8.0] - 2026-07-08

### Other

- 💄 Shorten OG fallback description to "Shared album"

- Merge pull request #27 from danibram/codex/scrub-load-gating

⚡️ Gate thumbnail loads on scroll settle while scrubbing

- Merge pull request #29 from danibram/codex/viewport-tracker

♻️ Extract gallery-level viewportTracker: one sweep owner instead of N observers


### Performance

- ⚡️ Gate thumbnail loads on scroll settle while scrubbing

Dragging the timeline scrubber through a 525-photo album teleports
scrollTop ~850px per mousemove; every LazyThumbnail passing through the
preload zone enqueued a load, mounted an <img> and fetched — ~506
thumbnail requests in one drag, dropping it to ~140ms/frame (~7fps).
The fetch/decode/raster storm was the cost: main-thread JS stayed ~90ms
for the whole drag.

Three coordinated changes, all at loader altitude:

- ThumbnailLoader.hold(settleMs): the scrubber renews a 150ms hold on
  every drag scroll write, so nothing starts mid-drag but the queue
  drains ~150ms after the grip stops — even mid-drag with the button
  still down. Wheel scrolling is untouched (only the scrubber holds).
- In-flight cancellation: LazyThumbnail now cancels 'loading' items
  that leave the 2.5-viewport cancel zone (previously only 'queued'
  ones), clearing img.src so the browser aborts the fetch and the
  loader slot frees for the visible viewport.
- Deferred, coalesced pump: starting the next job synchronously from a
  cancel let a scroll-jump sweep start stale queued jobs (pre-jump
  priorities) that the very next component's check aborted — a burst of
  ~11 doomed requests per teleport. One pump deferred to a fresh task
  runs after the whole sweep.

Measured on the e2e stack (525 assets, cold page, 60-move ~5s drag,
shield on, 2 runs):

                        before          after
  thumb reqs in drag    506             0-4
  avg frame during drag 138-150ms       55-60ms
  p95 frame             192-217ms       83ms
  frames >33ms          95-100%         71-79%
  first load after drop n/a (all sent)  91-97ms
  viewport filled after 0 (pre-loaded)  ~170ms

Holding the grip still mid-drag starts visible loads within ~100ms.
Gentle wheel scrolling is unchanged: same 514 requests, zero blank
visible tiles in both builds, frame stats within noise.

The fast-scroll concurrency e2e spec now counts live requests via
network events (request/requestfinished/requestfailed) instead of
inside the delayed route callback, which kept aborted requests
"active" until their artificial delay unwound.


### Refactor

- ♻️ Unify loader deferral, make cancel always reject, single reset path

Three internal simplifications, no behavior change intended:

- ThumbnailLoader: replace the two timer mechanisms (hold's settle
  timer + schedulePump's coalescing macrotask) with one deadline-based
  deferPump(). Deletes held/holdTimer/pumpScheduled and the !held check
  in pump(). An enqueue or release during a settle window can never
  shorten it: earlier-or-equal deadlines are already covered by the
  pending timer.

- ThumbnailLoader: cancel() now always rejects with AbortError. Task
  promises resolve only on release() (starts are signalled via onStart,
  which nothing awaited on the promise anyway), so cancelling a started
  job frees its slot and rejects instead of resolving silently. Deletes
  the started-branch in cancelJob that routed through releaseJob. The
  only consumer bumps its requestId before every cancel, so the
  rejections stay swallowed.

- LazyThumbnail: collapse the duplicated reset paths (asset change,
  cancel-zone exit) into abortToIdle(), and replace the status-based
  guards in handleImgLoad/handleImgError with the equivalent
  currentTask null check (non-null exactly while queued/loading,
  nulled on every cancel path).

Also un-exports SCROLL_SETTLE_MS (no external users) and fixes a
garbled comment in share-gallery.spec.ts.

- ♻️ Extract gallery-level viewportTracker to own the position sweep

Each LazyThumbnail owned an IntersectionObserver, a container scroll
listener, a window resize listener and an rAF-coalesced check — N photos
meant N of each, and the position-evaluation sweep was emergent rather
than owned. viewportTracker now owns it: ONE scroll listener, ONE
rAF-coalesced sweep and ONE IntersectionObserver per scroll root, running
opaque evaluate callbacks and ending each sweep with a loader pump.

Deleted from LazyThumbnail (~50 lines): the per-instance observer,
scroll/resize listeners, frameId/scheduleNearCheck plumbing and their
cleanup. Kept: the load-lifecycle state machine, the no-IO fallback
(load unconditionally) and effect re-registration when the
scrollContainer accessor changes.

Kept deliberately: the loader's deferred single-timer pump (now the
public pump(), the tracker's sweep-end entry) because it is the one
mechanism that both coalesces mid-sweep cancels and gates starts behind
a pending hold() deadline; and the scrubber's explicit hold() call,
because scrollTop-delta teleport detection cannot distinguish a scrub
teleport (~880px/frame, must gate) from a fast wheel fling
(~600px/frame, must keep loading).


### Testing

- ✅ Handle cancelled-task rejection synchronously in sweep test

stale.cancel() rejects its promise at cancel time; the rejects
expectation was attached only after an await, so vitest flagged an
unhandled rejection and failed the CI run despite 127/127 passing.
Attach the handler in the same synchronous block, and assert the
already-started job resolves (cancelling an active job releases its
slot rather than rejecting).

## [1.7.2] - 2026-07-07

### Bug Fixes

- 🐛 Shield the viewport from hover hit-testing while scrubbing

Since the scrubber track stopped capturing pointer events (1.7.1), the
cursor hit-tests straight into the gallery during a drag. The gallery is
scrolling fast underneath, so the browser recomputes :hover every frame
and fades thumb-veils in/out on each tile streaming past the cursor —
visible jank that didn't happen when the wide track soaked up the events.

Mount a transparent full-viewport shield only while isDragging: it
absorbs hit-testing (no :hover churn), keeps cursor: grabbing, and
unmounts on release, so idle clicks on photos are still never
intercepted. Strictly better than pre-1.7.1, where horizontal drift
during a drag already hovered the gallery outside the 64px strip.


### Other

- Merge pull request #26 from danibram/codex/scrub-drag-shield

🐛 Shield the viewport from hover hit-testing while scrubbing

## [1.7.1] - 2026-07-07

### Bug Fixes

- 🐛 Restrict timeline scrubber hit area to the grip

The scrubber track was a full-height, 64px-wide strip fixed to the right
edge with pointer-events enabled — and invisible (opacity 0) while idle.
Clicks meant for photos near the right edge were captured by the
invisible track and jumped the gallery to another date.

Make the track a positioning rail only (pointer-events: none) and
re-enable events solely on the 48px grip pill (the visible handle with
the arrows), moving touch-action/cursor there. The bubble label is
explicitly non-interactive. Dragging is unaffected: once the grip
starts a drag, movement is tracked at document level, and the scrubber
still fades in on scroll.


### Other

- Merge pull request #25 from danibram/codex/scrubber-hit-area

🐛 Restrict timeline scrubber hit area to the grip

## [1.7.0] - 2026-07-07

### Features

- ✨ Extensioned thumbnail URLs for default Cloudflare edge caching

Cloudflare's DEFAULT cache eligibility is extension-based: webp/jpg/jpeg/
avif/png are cached (and origin Cache-Control is honoured), while
extensionless API paths are marked DYNAMIC and never cached — regardless
of the Cache-Control the proxy sends. Until now, edge-caching thumbnails
required a manual Cache Rule in the Cloudflare dashboard.

Add a canonical extensioned route alongside the legacy one:

  GET /api/assets/{assetID}/thumbnail.{ext}   (ext ∈ webp|jpg → else 404)

registered in both share route groups (/share/{key} and /s/{slug}),
outside the rate-limited group like the legacy route. The handler is a
pure alias of GetThumbnail: same authorization, same passthrough of
Immich's response including Content-Type — the extension is advisory
for CDNs, the header wins.

The viewer now builds thumbnail URLs as thumbnail.webp?size=thumbnail
and thumbnail.jpg?size=preview, mirroring Immich's per-size encoding.
The extension is never derived from the asset's original filename:
iPhone HEIC originals would produce .heic URLs, which Cloudflare's
default list excludes.

Invariants kept:
- Legacy extensionless /thumbnail keeps working (old cached HTML/JS).
- thumbnailCacheControl untouched: public shares → public,max-age;
  password-protected → private,max-age (or no-store); the extension
  changes cache *eligibility*, never the *directives*, so protected
  thumbnails stay out of shared caches.

Tests: Go handler tests pin byte/header parity with the legacy route,
auth enforcement and cache headers on the extensioned route, and
rejection of .heic/.png/etc. Compose e2e security matrix gains the
same checks against a real Immich. README's Cloudflare section now
documents that no Cache Rule is needed on default setups, keeps the
old instructions for pre-1.7 clients / non-default CDNs, and warns
against Edge-TTL overrides that ignore origin cache-control.


### Other

- Merge pull request #23 from danibram/codex/protected-browser-cache

✨ Browser-cache protected-share thumbnails (private) (v1.6.0)

- Merge pull request #24 from danibram/codex/thumbnail-extension-urls

✨ Extensioned thumbnail URLs for default Cloudflare edge caching

## [1.6.0] - 2026-07-07

### Features

- ✨ Browser-cache thumbnails of password-protected shares

Extends media caching to protected shares safely. New
options.protected_media_cache_ttl marks their thumbnails
Cache-Control: private, max-age=<ttl> — so only the authenticated visitor's
own browser caches them (speeding up re-scrolling within a session), while
shared caches (CDNs) must not store them and therefore can never serve them
to a visitor who lacks the password. Pragma/Expires are cleared so the
directive is honored. Defaults to 0 (off); public-share edge caching is
unchanged.


### Other

- Merge pull request #22 from danibram/codex/cdn-thumbnail-cache

✨ Edge-cache public thumbnails (Cloudflare-friendly) (v1.5.0)

## [1.5.0] - 2026-07-07

### Features

- ✨ Edge-cache public thumbnails via Cache-Control

Every gallery scroll re-fetches thumbnails from Immich; behind a CDN we can
serve them from the edge instead. New options.share_media_cache_ttl makes the
proxy advertise Cache-Control: public, max-age=<ttl> for thumbnails — but only
for PUBLIC shares (no password on the request). Password-protected shares
always stay no-store, so a CDN can never hand their images to a visitor who
never entered the password. Originals and video remain uncached (downloads,
not repeat views). Defaults to 0 (off) — no behavior change unless enabled.

README documents the Cloudflare Cache Rule (match the thumbnail paths, honor
the origin cache-control) that keeps protected thumbnails out of the edge.


### Other

- Merge pull request #21 from danibram/codex/link-previews-multiarch

✨ Link previews (OpenGraph) + noindex + multi-arch images (v1.4.0)

## [1.4.0] - 2026-07-07

### Features

- ✨ Unfurl shared links and keep them out of search engines

Two additions to the public surface of a shared link:

- OpenGraph / Twitter-card meta. The proxy injects per-share <head> tags
  (album name, description, cover image, canonical URL) into the SPA shell so
  a shared link previews properly in Slack, WhatsApp, iMessage, etc. The cover
  is served by a dedicated /{share}/og-cover endpoint kept OUTSIDE the
  hotlink-protected /api group, because unfurl bots send no Sec-Fetch headers.
  Security: meta is only emitted, and the cover only served, when the link
  loads without interactive input — a password-protected album's name and
  cover never leak from its bare URL (a bot carries no password cookie).

- X-Robots-Tag: noindex, nofollow on every /share and /s response. A "public"
  album is meant to be shared by URL, not indexed by Google. The header covers
  crawlers that never run the SPA's JS.

Covered by Go tests (public emits OG, protected leaks nothing, cover 200 vs
404) and share-og.spec.ts in the e2e suite.


### Other

- Merge pull request #20 from danibram/codex/i18n-locale-detection

✨ Localization: browser locale detection + homepage language selector (v1.3.0)

- 📦 Publish multi-arch (amd64 + arm64) images

Self-hosters commonly run on ARM (Raspberry Pi, ARM VPS, Apple Silicon) but
the release only built for the runner's arch. Build and push
linux/amd64,linux/arm64 via buildx + QEMU, and cross-compile the Go binary
on the build host (TARGETOS/TARGETARCH) instead of emulating the compile, so
the multi-arch build stays fast. The web build (static assets) is pinned to
the build platform for the same reason.

## [1.3.0] - 2026-07-06

### Features

- ✨ Localize the app and detect the browser language

Add a small i18n layer (English + Spanish) so the gallery UI adapts to the
visitor's browser locale, with a manual language selector on the homepage.

- i18n/: English is the source-of-truth dictionary; its shape types every
  other locale (so a missing/renamed key is a compile error). Count- and
  grammar-dependent strings are functions, keeping pluralization per language.
- Locale is a reactive signal: t() reads it, so switching re-renders. It
  resolves from an explicit stored choice, then navigator.language(s), then
  English; document.documentElement.lang follows.
- Wire every user-facing string (share states, password prompt, top bar,
  viewer, EXIF sheet, upload modal, download progress, date labels) through
  t(). Dates already used toLocaleDateString and stay locale-aware.
- Homepage: all marketing copy is translated and a persisted <select> lets
  visitors switch language on demand.


### Other

- Merge pull request #19 from danibram/codex/fix-download-hotlink

🐛 Fix downloads under hotlink protection (v1.2.1)


### Testing

- ✅ Cover i18n with unit and e2e tests

- i18n unit test: locale switching, per-language pluralization, persistence,
  and a shape-parity check that guards the translated feature/security arrays.
- share-i18n.spec.ts: a Spanish browser renders the share UI in Spanish, an
  English browser in English, and the homepage selector switches + persists.
- Pin the Playwright browser locale to en-US so specs asserting English UI
  text are deterministic; run the i18n spec in the full suite.

## [1.2.1] - 2026-07-06

### Bug Fixes

- 🐛 Fix downloads failing under hotlink protection

Selecting photos and downloading (single original or multi-asset ZIP) hit
"Direct access not allowed" on any share with hotlink protection enabled,
and navigated the tab to the raw asset / job URL.

The download flow used window.open() to fetch the asset and ZIP URLs. A
window.open navigation sends Sec-Fetch-Dest: document, which the hotlink
middleware rejects; only app-originated fetches (Sec-Fetch-Dest: empty) are
allowed. The single working case was the viewer button, which used an
<a download> element.

Download through fetch()+blob and save via a synthetic <a download> instead,
so every path (viewer button, single selection, multi-select ZIP) carries
Sec-Fetch-Dest: empty and works whether or not hotlink protection is on.
Filenames come from the response Content-Disposition, falling back to the
original filename / a default.

Coverage: this slipped through because the download e2e ran with hotlink
protection off and via Playwright's API context (no Sec-Fetch: document).
Add share-download-hotlink.spec.ts — asserts direct navigation is 403 and
that viewer/single/ZIP downloads still succeed — and a hotlink-on proxy pass
in run.sh so CI exercises it.


### Other

- Merge pull request #18 from danibram/codex/immich-v3-support

✨ Immich v3 support + media password hardening (v1.2.0)

## [1.2.0] - 2026-07-06

### Bug Fixes

- 🐛 Fix uploads through slug share routes

Apply share key or slug authentication atomically in both query parameters and headers. Add PNG, JPEG, and HEIC E2E coverage for long and short share URLs.


### Features

- ✨ Support Immich v3 shared-link API

Immich v3.0.1 changed several shared-link contracts that broke the proxy:

- Albums and shared links no longer include their assets inline
  (assetCount > 0, assets: []). Rebuild the list through the timeline API
  (timeline/buckets + timeline/bucket) and map the columnar payload back to
  Asset objects. Immich v2 responses pass through unchanged.
- Asset duration became numeric milliseconds (was "H:MM:SS" string), which
  500'd INDIVIDUAL shares on decode. A dedicated immich.Duration type
  accepts string, number, or null and always re-emits the classic string.
- Password-protected shares no longer authenticate via the `password` query
  param; clients must POST /shared-links/login and replay the
  immich_shared_link_token cookie. Fetch and cache that token per share;
  v2 (no login endpoint) keeps using the query param.
- EXIF and original filename dropped out of listings. Expose a sanitized
  GET /api/assets/{id} and have the viewer fetch details lazily, merging
  them into the store. The timeline `ratio` field feeds gallery aspect
  ratios so no fake EXIF is synthesized.

Also fixes the video viewer collapsing to 0x0 in the flex stage and derives
ZIP entry names from Content-Disposition when timeline assets carry no
originalFileName.


### Other

- Merge pull request #17 from danibram/codex/fix-slug-share-uploads

🐛 Fix uploads through slug share routes


### Security

- 🔒 Enforce share passwords on media endpoints under Immich v3

Immich v3 stopped enforcing shared-link passwords on the media endpoints:
/assets/{id}/thumbnail and /video/playback return 200 with just the share
key, even for password-protected links (while /shared-links/me correctly
401s). Because the proxy deliberately skips loading the link on those hot
paths for scroll performance, protected thumbnails and video were served
without a password.

Authorize those requests in the proxy with a 60s per-share verdict cache,
so a protected share still requires the password while galleries pay one
upstream lookup per share per minute instead of one per tile.

Also normalize per-asset errors: a foreign/unknown asset id now returns a
uniform 404 "Asset not found" across every asset endpoint (was 500 on the
info route, and the thumbnail route forwarded Immich's raw error body,
leaking upstream phrasing). Not-found and not-permitted stay
indistinguishable to prevent asset-id enumeration.


### Testing

- ✅ Add Immich v3 e2e coverage for downloads, asset info, and IDOR

- share-download.spec.ts: single + bulk ZIP downloads through /share and /s,
  API and real-browser UI (viewer button, single selection, multi-select),
  asserting exact PNG/JPEG/HEIC bytes; a self-written ZIP reader avoids a new
  dependency.
- share-asset-info.spec.ts: sanitized asset-details endpoint and the viewer's
  lazy EXIF sheet, plus INDIVIDUAL-share inline assets with normalized
  durations.
- public-share-security.spec.ts: a foreign asset id must not be reachable via
  a valid share key across every per-asset endpoint (no 200, no 500, no
  upstream body leak).
- Seed an INDIVIDUAL share; shell matrix now checks EXIF on the per-asset
  endpoint instead of the (now asset-less) listing.

## [1.1.7] - 2026-06-01

### Bug Fixes

- 🐛 Fix landing page mock blocked by Content-Security-Policy

Replace external picsum.photos placeholders with self-contained CSS
gradients so the homepage gallery preview works under strict img-src.

## [1.1.6] - 2026-06-01

### Added

- ✅ Share security e2e matrix for password-protected albums

Add a consolidated shell security matrix (public happy path, dual protected
albums A/B, cross-password isolation, stale-cookie regressions, no 5xx on
basic routes), Playwright security specs with isolated API contexts, and
`--playwright-security-only` for a fast local release gate.

## [1.1.5] - 2026-06-01

### Bug Fixes

- ⚡ Stop doubling Immich calls for thumbnails with stale password cookies

Remove media-level stale-password retry; clear obsolete cookies on
shared-links/me instead so each thumbnail is a single upstream request.
Add shell e2e coverage for the regression.

## [1.1.4] - 2026-06-01

### Bug Fixes

- ⚡ Restore gallery scroll performance after v1.1.3 regression

Stop calling loadShareLink on every thumbnail and video request. Each media
call still forwards slug/key and password to Immich for auth; only the redundant
upstream round-trip is removed.

## [1.1.3] - 2026-06-01

### Bug Fixes

- 🔒 Fix password-protected share bypass via stale cookies and media endpoints

Scope share-password cookies per slug/key, enforce auth before thumbnails and
video, and only drop stale passwords on Immich's explicit public-share 400.
Fix frontend 401 handling for plain-text invalid password responses.

### Tests

- ✅ Add shell and Playwright e2e coverage for password-protected shares

## [1.1.2] - 2026-06-01

### Bug Fixes

- 🐛 Ignore stale share-password cookies on public shares

Retry Immich share, album, and media requests without the password when
Immich reports that the shared link is not password protected.

## [1.1.1] - 2026-06-01

### Bug Fixes

- 🩹 Fix GitHub release notes to include only latest tag

- 🐛 Unify PostHog active state and widen CSP when analytics is on

Centralize Active(), Origins(), and CSPDirective() in config; inject
enabled meta only when active; align frontend gate and CSP allowlist
for PostHog cloud hosts without passing API keys into middleware.

- 🐛 Fix slug 404 handling and polish timeline scrubber

- 🩹 Stabilize thumbnail reloads and align timeline pill


### Features

- ✨ Improve thumbnail loading priority during fast scroll


### Other

- 🔧 Bump version to 1.1.0 in package-lock.json

## [1.1.0] - 2026-06-01

### Features

- ✨ Move PostHog config to runtime proxy injection


### Other

- 🔧 Append Docker image tags to GitHub release notes

Release workflow now adds pull command and tag table after git-cliff output.

## [1.0.0] - 2026-06-01

### Bug Fixes

- 🐛 Fix CSP-blocked PostHog flag and missing share assets

Use a CSP-safe meta tag for PostHog runtime config, serve favicon.svg, and fall back to thumbnail size when preview is unavailable.


### Documentation

- 📝 Align ADRs with implementation and add compact AI context

- update ADRs for rate limits, cookie secure behavior, UUID wording, and trash filtering
- document ZIP job concurrency cap in ADR-009
- add docs/adrs/AI_CONTEXT.md as single-file architecture summary
- align UUID validator code comment with actual regex behavior

- 📝 Document E2E flows and align default cache TTL in config

README covers Playwright/share-matrix testing; config defaults static cache TTL to zero for development.


### Features

- ✨ Add config profiles and E2E security matrix

- enforce metadata visibility as proxy.show_metadata && sharedLink.showMetadata
- add Docker Compose E2E stack (Immich + proxy + Caddy/Traefik) with seed/assert scripts
- add Playwright external-base-url support and public share security check
- document preset profiles and integration E2E workflow

- ✨ Add optional PostHog analytics with privacy-safe tracking

Integrate PostHog across the Go proxy and SolidJS UI with a runtime
toggle, build-time credentials, feature flags, and aggregated events
that avoid share keys or filenames. Serve the SolidJS home page at /
and align module/registry paths with danibram/immich-proxy-go.

- ✨ Honor cache TTL for static assets and disable cache when zero

Wire Options.CacheTTL through the server and assert no-store headers in tests.

- ✨ Redesign public share album UI and viewer

Replace Header/SelectionBar with ShareTopBar, add timeline scrubber, lazy thumbnails, EXIF sheet, carousel viewer, and refreshed landing page.

- ✨ Improve viewer UX, typography, and local dev workflow

Switch to bundled Geist/Bricolage fonts, fix carousel nav and video controls overlap, and rebuild dist on dev-proxy start so :3000 serves fresh frontend assets.


### Miscellaneous

- Initialize OSS repository


### Other

- 🔧 Add release automation with git-cliff and GHCR publishing

Introduce VERSION tracking, changelog generation, just release helpers,
and a tag-triggered workflow that creates GitHub Releases and pushes
Docker images to ghcr.io.

- 🧹 Ignore design-reference assets and local session files

Keep generated design mocks and OMC session state out of version control.

- 🎨 Add album design tokens, Instrument fonts, and style modules

Introduce design-tokens CSS, album layout styles, and self-hosted typography for the share experience.


### Refactor

- ♻️ Extract share password cookie signing into sharecookie package

Centralize HMAC sign/verify used by auth handlers and share-key middleware.

- ♻️ Wrap Immich transport failures as ErrUpstreamUnavailable

Let handlers detect upstream outages with errors.Is instead of string matching.

- ♻️ Split share handler into focused source files

Replace monolithic share.go with auth, read, media, upload, download, and support modules; add loadShareLink helpers and remove dead code.


### Testing

- ✅ Split share handler tests by concern

Share mocks, helpers, and read/media/auth tests live in separate files for easier navigation.

- ✅ Add table-driven tests for effective share options

Cover global vs per-link download and metadata flags.

- ✅ Expand E2E seed matrix and shared shell helpers

Table-driven Immich albums, canonical seed.env keys, lib.sh utilities, and justfile targets for proxy option cases.

- ✅ Add Playwright share gallery and proxy-options specs

API-driven capability checks, table-driven option matrix, and shared E2E helpers.

## [unreleased]

<!-- generated by git-cliff -->
