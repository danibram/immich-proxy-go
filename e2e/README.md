# E2E Stack (Immich + Proxy + Caddy/Traefik)

This E2E setup brings up:

- Immich (`immich-server` + `postgres` + `valkey`)
- `immich-public-proxy` (this repository image)
- Reverse proxy (`caddy` and/or `traefik`)
- Seed job that creates:
  - admin user
  - **24 JPEG images** (varied sizes/orientations, spread across dates) and **1 short MP4 video**
  - three public albums containing the full media set:
    - default-flags album (shared link created with Immich defaults)
    - override-on album (`allowDownload/allowUpload/showMetadata=true`)
    - override-off album (`allowDownload=false`, `allowUpload=false`)
  - plus one extra metadata-off link (`showMetadata=false`, `allowDownload=true`)
  - a private album (not reachable from public share routes)
  - a **password-protected** album/slug (`E2E_SHARE_PASSWORD`, default `e2e-secret-password`)
  - a **second password-protected** album B (`E2E_SHARE_PASSWORD_B`, default `another-e2e-password`) for cross-share isolation
- Shell assertion job (HTTP contract + proxy option matrix + **share security matrix**)
- **Chunked-upload case**: a second Caddy site (`caddy-chunked`, port 8082) with a
  2 MB request-body cap standing in for Cloudflare's edge limit, plus a shell
  job that proves a big file fails as one POST but succeeds chunked
- Optional **Playwright** browser tests (gallery, viewer, video, lazy loading, proxy/link UI gates, password security)

## Prerequisites

- Docker + Docker Compose plugin
- For Playwright: `cd web && npx playwright install chromium` (or `just install-playwright`)

## Run

From repository root:

```bash
# API/contract checks only (config matrix)
./e2e/run.sh --proxy caddy

# Full stack + Playwright UI suite (recommended)
./e2e/run.sh --proxy caddy --with-playwright

# Fast iteration: single proxy config, full Playwright
./e2e/run.sh --proxy caddy --with-playwright --no-config-cases

# CI / release gate: shell security matrix + Playwright security specs only (no gallery flake)
./e2e/run.sh --proxy caddy --no-config-cases --playwright-security-only
```

Using `just`:

```bash
just test-e2e-compose --proxy caddy --with-playwright
just test-e2e-compose --proxy caddy --with-playwright --no-config-cases
```

Other modes:

```bash
./e2e/run.sh --proxy traefik --with-playwright
./e2e/run.sh --proxy both
./e2e/run.sh --proxy caddy --keep-up --with-playwright --no-config-cases

# Just the chunked-upload case (fastest path to it): one scenario seeds, then
# the chunked case runs. --no-chunked-upload skips it in any run.
./e2e/run.sh --proxy caddy --no-config-cases
```

## Chunked upload

The chunked-upload case runs automatically under `--proxy caddy` (or `both`),
after the scenarios, unless `--no-chunked-upload` is passed. It:

1. Recreates the proxy with a 1 MB chunk size
   (`IPP_SECURITY_UPLOAD_CHUNK_SIZE=1`) and brings up `caddy-chunked`, a Caddy
   site with `request_body { max_size 2MB }` (the Cloudflare-cap stand-in).
2. Runs `e2e/scripts/assert-chunked-upload.sh` (service `chunked-tester`)
   against the upload-enabled override-on share. It generates a PNG larger than
   2 MB, then asserts:
   - a single `POST /assets` of the whole file is rejected with **413** by the
     body cap (the condition the feature exists for);
   - the same file uploaded chunked (each piece ≤ 1 MB) is **accepted**, with
     every chunk body under the cap;
   - the stored original, fetched back through the share, has the **same SHA-1**
     as the fixture (it landed byte-for-byte with the declared checksum).

The fixture is a few MB with a 1 MB chunk size, so the file needs several
chunks without a large download.

## Playwright Coverage

When `--with-playwright` is set:

| Spec | When it runs |
|------|----------------|
| `web/e2e/share-gallery.spec.ts` | Full UI: gallery load, slug route, lazy thumbnails, viewer navigation, video metadata |
| `web/e2e/share-proxy-options.spec.ts` | Download/upload/info visibility per share + global proxy flags |
| `web/e2e/share-upload.spec.ts` | PNG/JPEG/HEIC uploads through `/share` and `/s`, album association, and exact original bytes |
| `web/e2e/share-download.spec.ts` | Single + ZIP downloads through `/share` and `/s` — API and real browser UI (viewer button, single selection, multi-select ZIP) with exact PNG/JPEG/HEIC bytes |
| `web/e2e/share-download-hotlink.spec.ts` | Downloads with **hotlink protection enabled** — proves direct navigation is 403 and the app's fetch+blob viewer/selection/ZIP downloads still work (runs in a dedicated hotlink-on proxy pass) |
| `web/e2e/share-asset-info.spec.ts` | Lazy asset-details endpoint (Immich v3): sanitized EXIF via API + viewer info sheet in the browser |
| `web/e2e/share-i18n.spec.ts` | Locale auto-detection (Spanish vs English browser) for the share UI + homepage language selector with persistence |
| `web/e2e/share-og.spec.ts` | OpenGraph link-unfurl meta + cover image for public shares, no leak for password-protected shares, and `X-Robots-Tag: noindex` on share routes |
| `web/e2e/public-share-security.spec.ts` | Private album isolation via browser |
| `web/e2e/share-password-security.spec.ts` | Password gate UI, cross-album isolation, cookie scope, stale-password regressions, no 5xx on basic routes (thumbnail cold-path checks run in shell only — see note below) |

On the **config matrix**, the full gallery suite runs only for `downloads-on-metadata-on`. Other matrix scenarios run `share-proxy-options.spec.ts` only (faster, still validates global gates). Password security Playwright runs on every `--with-playwright` invocation.

**CI:** Rust, HTTP contract and frontend checks on main and pull requests. Full e2e is opt-in locally: `./e2e/run.sh --proxy caddy --no-config-cases --playwright-security-only`.

**Note:** Password API routes (`/api/shared-links/me`) are the authoritative gate. The shell security matrix checks cold thumbnail access **before** any unlock. Playwright runs after that matrix (which ends with an authorized thumbnail fetch), so Immich may already serve the same asset URL without a password; UI/API password tests remain in Playwright, thumbnail cold-path in shell only.

Smoke tests in `web/e2e/share.spec.ts` run against Vite preview (`just test-e2e`) without Docker.

## Config Matrix

1. `downloads-on-metadata-on` — full shell + Playwright suite
2. `downloads-off-metadata-on` — shell checks + Playwright proxy-options only
3. `downloads-on-metadata-off` — shell checks + Playwright proxy-options only

## What Is Tested (Shell)

1. Reverse-proxied `/healthcheck` is reachable.
2. Share page (`/share/{key}`) loads HTML UI.
3. `GET /share/{key}/api/shared-links/me` works through the proxy.
4. Default shared-link flags from Immich are detected and validated through behavior.
5. Explicit overrides (download/upload/metadata).
6. Shared-link payload redaction.
7. Album endpoint and private album isolation.
8. Invalid share key returns `404`.
9. **Share security matrix** (`e2e/scripts/assert-share-security.sh`):
   - Public shares load without auth; no HTTP 5xx on basic routes
   - Protected albums A and B reject direct API access (401, not 500)
   - Album A password does not unlock album B (header, cookie scope, fresh session)
   - Public shares still work with stale password header; stale cookie cleared on `shared-links/me`
   - Protected unlock + thumbnail after correct password; stale cookie must not bypass via media retry
10. Playwright mirrors the above in the browser (password gate UI, cross-album navigation, server error guard).

## Using the Seeded Share

After a run, generated IDs are written to:

```bash
e2e/runtime/seed.env
```

Includes `DEFAULT_SHARE_KEY`, `DEFAULT_SHARE_SLUG`, `PASSWORD_PROTECTED_SHARE_SLUG`, `E2E_SHARE_PASSWORD`, `VIDEO_ASSET_ID`, `EXPECTED_ASSET_COUNT`, override keys, etc.

Demo URLs:

- `http://localhost:8080/share/<DEFAULT_SHARE_KEY>` (Caddy)
- `http://localhost:8081/share/<DEFAULT_SHARE_KEY>` (Traefik)
- `http://localhost:8080/s/<DEFAULT_SHARE_SLUG>` (slug route)

## Environment Variables (Seed)

| Variable | Default | Description |
|----------|---------|-------------|
| `E2E_IMAGE_COUNT` | `24` | Number of fake photos to generate/upload |

## Performance comparisons

With the private stack running, pass its network, absolute seed file and candidate image to `scripts/perf/gallery.sh` or `scripts/perf/overhead.sh`. Both accept an optional fourth argument for the baseline image and default to the published Rust v1.20.0. Both benchmarks use the large album from `e2e/scripts/seed-large-album.sh`.
