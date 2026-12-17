# Configuration Specification

Configuration can be provided via:
1. YAML config file (`config.yaml`)
2. Environment variables (prefixed with `IPP_`)
3. Command line flags

## Config File Example

```yaml
immich:
  url: "http://immich:2283"
  media_redirect_origins: []

proxy:
  port: 3000
  public_url: "https://photos.example.com"

options:
  allow_download: true
  max_download_quality: original
  max_zoom_quality: preview
  show_metadata: true
  require_metadata_for_files: false
  cache_ttl: 3600
  share_media_cache_ttl: 0       # public-share thumbnails: CDN/browser cacheable when > 0
  protected_media_cache_ttl: 0   # protected-share thumbnails: browser-only cache when > 0

security:
  rate_limit: 1000
  thumbnail_rate_limit: 1800
  upstream_requests_per_second: 256
  max_concurrent_upstream_requests: 64
  max_temp_size: 8192
  max_zip_size: 2048
  min_free_space: 1024
  password_rate_limit: 5
  session_ttl_seconds: 86400
  media_grant_ttl_seconds: 60
  protected_media_grant_ttl_seconds: 15
  max_concurrent_downloads_per_share: 3
  legacy_password_query: true
  validate_upload_content: false
  max_upload_size: 100
  chunked_upload_enabled: true
  upload_chunk_size: 50          # MB per chunk; must stay under the CDN body cap
  max_chunked_upload_size: 2048  # MB, largest chunked file
  allowed_origins: ["https://photos.example.com"]
  enable_hsts: false
```

## Configuration Options

### Immich

| Option | Type | Default | Env Var | Description |
|--------|------|---------|---------|-------------|
| `immich.url` | string | `http://localhost:2283` | `IMMICH_URL` | Internal URL to Immich server |
| `immich.media_redirect_origins` | array of strings | `[]` | `IPP_IMMICH_MEDIA_REDIRECT_ORIGINS` | Extra origins allowed for media redirects. Use comma-separated origins in the environment variable. |

Use full origins such as `https://storage.example.com`, including the port if
it differs from the scheme's default. The proxy omits share credentials on
requests to these origins. JSON and upload requests stay on the Immich origin.

### Proxy

| Option | Type | Default | Env Var | Description |
|--------|------|---------|---------|-------------|
| `proxy.port` | int | `3000` | `IPP_PORT`, `PORT` | Port to listen on |
| `proxy.public_url` | string | `""` | `PUBLIC_BASE_URL`, `PUBLIC_URL` | Public URL for the proxy |

### Options

| Option | Type | Default | Description |
|--------|------|---------|-------------|
| `options.allow_download` | bool | `true` | Allow download endpoints when the Immich share also permits them |
| `options.max_download_quality` | string | `original` | Maximum image download quality: `preview`, `fullsize`, or `original`; video downloads remain original |
| `options.max_zoom_quality` | string | `preview` | Maximum zoom source: `preview` or `fullsize`; fullsize additionally requires `allowDownload` on the Immich share |
| `options.show_metadata` | bool | `true` | Show EXIF metadata in viewer |
| `options.require_metadata_for_files` | bool | `false` | Allow file downloads, ZIPs, full-size viewing and video playback only when both sides allow metadata |
| `options.cache_ttl` | int | `3600` | Cache TTL (seconds) for the proxy's static web assets |
| `options.share_media_cache_ttl` | int | `0` | `Cache-Control: public, max-age=<ttl>` for thumbnails of PUBLIC shares so a CDN/browser can cache them. `0` = no-store. See the Cloudflare section in the README |
| `options.protected_media_cache_ttl` | int | `0` | `Cache-Control: private, max-age=<ttl>` for thumbnails of password-protected shares — only the authenticated visitor's browser caches them; shared caches never do. `0` = no-store |

Both the proxy and Immich must allow downloads. Metadata appears in the gallery only when the proxy enables `show_metadata` and the link enables `showMetadata`. Hiding it changes the JSON response. Files may still contain EXIF or location data.

With `require_metadata_for_files` enabled, hiding metadata also blocks single and bulk downloads, full-size zoom and video playback. Immich may serve the original video during playback. Single-image embeds fall back to previews. The proxy does not scrub the bytes of previews or thumbnails.

Immich controls upload permission through `allowUpload`. The direct upload size limit includes multipart headers. The gallery reserves 4 KiB for them. If a file exceeds the remaining space, the gallery uses chunks when possible or reports that the file is too large. Chunked files use `security.max_chunked_upload_size`.

### Security

| Option | Type | Default | Env Var | Description |
|--------|------|---------|---------|-------------|
| `security.rate_limit` | int | `1000` | `IPP_SECURITY_RATE_LIMIT` | General share requests per IP per minute |
| `security.thumbnail_rate_limit` | int | `1800` | `IPP_SECURITY_THUMBNAIL_RATE_LIMIT` | Separate per-IP minute window for all thumbnail sizes |
| `security.upstream_requests_per_second` | int | `256` | `IPP_SECURITY_UPSTREAM_REQUESTS_PER_SECOND` | Sustained rate per process, with a burst of one second. Minimum 2 |
| `security.max_concurrent_upstream_requests` | int | `64` | `IPP_SECURITY_MAX_CONCURRENT_UPSTREAM_REQUESTS` | Active upstream requests per process, including response streams. Range 2 to 65536 |
| `security.max_temp_size` | int | `8192` | `IPP_SECURITY_MAX_TEMP_SIZE` | Shared MiB for upload chunks, staged downloads and retained ZIPs |
| `security.max_zip_size` | int | `2048` | `IPP_SECURITY_MAX_ZIP_SIZE` | MiB per archive, including ZIP headers. The same cap applies to its staged files |
| `security.min_free_space` | int | `1024` | `IPP_SECURITY_MIN_FREE_SPACE` | MiB to leave free on the destination filesystem. Set to 0 to disable this check |
| `security.password_rate_limit` | int | `5` | `IPP_SECURITY_PASSWORD_RATE_LIMIT` | Password attempts per minute per IP |
| `security.session_ttl_seconds` | int | `86400` | `IPP_SECURITY_SESSION_TTL_SECONDS` | Session lifetime in seconds, from 1 to 86400. Link expiry can shorten it |
| `security.media_grant_ttl_seconds` | int | `60` | `IPP_SECURITY_MEDIA_GRANT_TTL_SECONDS` | Public media authorization lifetime in seconds, from 0 to 300 |
| `security.protected_media_grant_ttl_seconds` | int | `15` | `IPP_SECURITY_PROTECTED_MEDIA_GRANT_TTL_SECONDS` | Password-protected media authorization lifetime in seconds, from 0 to 300 |
| `security.max_concurrent_downloads_per_share` | int | `3` | `IPP_SECURITY_MAX_CONCURRENT_DOWNLOADS_PER_SHARE` | Concurrent individual downloads, ZIP builds and ZIP deliveries per Immich link ID per process. If the ID is missing, each route has its own limit. Zero disables this limit. Excess requests return HTTP 429 |
| `security.legacy_password_query` | bool | `true` | `IPP_SECURITY_LEGACY_PASSWORD_QUERY` | Include the password in the upstream URL for legacy Immich requests that use a password header |
| `security.validate_upload_content` | bool | `false` | `IPP_SECURITY_VALIDATE_UPLOAD_CONTENT` | Check media signatures on direct, multipart and chunked uploads before forwarding |
| `security.max_upload_size` | int | `100` | `IPP_SECURITY_MAX_UPLOAD_SIZE` | Max direct request size in MiB |
| `security.allowed_origins` | []string | `[]` | `IPP_SECURITY_ALLOWED_ORIGINS` | CORS allowed origins |
| `security.enable_hsts` | bool | `false` | `IPP_SECURITY_ENABLE_HSTS` | Enable HSTS header |
| `security.hotlink_protection` | bool | `false` | `IPP_SECURITY_HOTLINK_PROTECTION` | Block direct API access (must come from web app) |
| `security.trust_proxy_headers` | bool | `false` | `IPP_SECURITY_TRUST_PROXY_HEADERS` | Accept a single client IP from a trusted reverse proxy. See [deployment](deployment.md) |
| `security.force_secure_cookies` | bool | `false` | `IPP_SECURITY_FORCE_SECURE_COOKIES` | Always mark auth cookies as `Secure` |
| `security.max_concurrent_download_jobs` | int | `5` | `IPP_SECURITY_MAX_CONCURRENT_DOWNLOAD_JOBS` | Max concurrent ZIP preparations, including those reading the album (`0` disables cap) |
| `security.chunked_upload_enabled` | bool | `true` | `IPP_SECURITY_CHUNKED_UPLOAD_ENABLED` | Accept chunked uploads (see below) |
| `security.upload_chunk_size` | int | `50` | `IPP_SECURITY_UPLOAD_CHUNK_SIZE` | Chunk size in MB; must stay under the smallest body cap on the path (max 95) |
| `security.max_chunked_upload_size` | int | `2048` | `IPP_SECURITY_MAX_CHUNKED_UPLOAD_SIZE` | Largest file (MB) a chunked upload may declare |
| `security.upload_spool_dir` | string | `""` | `IPP_SECURITY_UPLOAD_SPOOL_DIR` | Temporary upload directory, default `<temp dir>/ipp-upload-spool`. On startup the proxy removes recognized sessions. Unrelated files prevent it from opening the spool |
| `security.max_upload_sessions` | int | `20` | `IPP_SECURITY_MAX_UPLOAD_SESSIONS` | Live chunked sessions across all shares |
| `security.max_upload_sessions_per_share` | int | `0` | `IPP_SECURITY_MAX_UPLOAD_SESSIONS_PER_SHARE` | Live chunked sessions per Immich link ID, shared across key and slug. The proxy counts each route separately if the ID is missing. With `0`, the limit is half the global session cap rounded down, plus one. |
| `security.upload_session_ttl` | duration | `2h` | `IPP_SECURITY_UPLOAD_SESSION_TTL` | Idle lifetime of a chunked session before its chunks are deleted |

### Capacity and storage

Each of the three per-IP counters tracks up to 65,536 active addresses for 60 seconds. A full table refuses new addresses until entries expire. The proxy responds with `429` before calling Immich.

Every upstream send counts, including login, redirects, month reads and explicit retries. The proxy follows redirects only for reads. Point `immich.url` directly at the API server. Uploads, original downloads and ZIP work together can use at most half the rate and half the active requests. They can wait up to two seconds for rate capacity once admitted. Interactive requests and requests without a free slot fail immediately at capacity. The proxy reports local saturation as `503` with `Retry-After: 1`. A ZIP that has already started reports failure through its job status.

The disk budget charges each staged file and the ZIP separately. Allow room for both copies while assembling an archive. Retained ZIPs count until the last open response closes. The free-space check also accounts for pending writes. Filesystem overhead and other processes can still consume space. Give each replica separate temporary storage and size the combined budgets for the host.

### Chunked uploads

A CDN in front of the proxy caps request bodies: Cloudflare's free plan
rejects anything over 100 MB at the edge, so a video POSTed in one piece
never reaches the origin. With `chunked_upload_enabled`, the web client POSTs
each piece of the file (`upload_chunk_size`) to one endpoint tagged with a
`Content-Range`, and the proxy streams the reassembled file to Immich as one
ordinary upload on the piece that completes it. Endpoints and flow:
`docs/specs/api.md`.

The spool can use at most the smaller of `max_temp_size` and
`max_upload_sessions × max_chunked_upload_size`. With the defaults, chunks
share 8 GiB with downloads. The per-file limit cannot exceed 16384 MiB.
`max_upload_sessions_per_share` keeps one share from claiming
the whole pool. The proxy advertises the active limits to the SPA as
`ipp-upload-*` meta tags from the resolved spool state, not the config flag:
if the spool cannot open it advertises `ipp-upload-chunked-max: 0` and the
client sends every file in one request, capped by `max_upload_size`.

### Authorization and caching

A zero grant lifetime forces a fresh authorization from Immich on every media request. Cache hits never extend a grant. For thumbnails, the proxy caps HTTP cache lifetimes at the remaining grant, link and session lifetimes, rounded down to whole seconds. A cached response can remain available after revocation until its lifetime ends. Keep both HTTP cache settings at zero to prevent storage.

Set `legacy_password_query: false` when the upstream supports the password header or the login endpoint. Older servers that require a password in the URL may reject protected links. The proxy still sends the share key or slug in the upstream URL. Exclude paths, query strings, cookies, credentials and request bodies from logs on both sides of the proxy.

### Upload validation and storage

With `validate_upload_content` enabled, the proxy compares the declared MIME type with the file signature in the first 8 KiB. It rejects unrecognized or mismatched media with HTTP 415. This check cannot prove the whole file is valid or safe to open. Test the formats your clients send before enabling it.

The proxy stages direct uploads in an anonymous temporary file under the shared disk quota. It checks access again before forwarding. Multipart requests must have one `assetData` file with a name and MIME type. The proxy accepts the viewer's text fields `deviceAssetId`, `deviceId`, `fileCreatedAt` and `fileModifiedAt` once each, up to 4096 bytes per field. It rebuilds the form for Immich. Chunked uploads use their existing spool.

On Unix, the proxy disables chunked uploads if the spool directory belongs to another user or permits group or public writes. Use a dedicated directory owned by the proxy user with mode `0700`.

## Environment Variables

All config options can be set via environment variables:

```bash
# Direct mapping
export IMMICH_URL="http://immich:2283"
export IPP_PORT="3000"
export PUBLIC_BASE_URL="https://photos.example.com"

# Nested config (replace . with _)
export IPP_SECURITY_RATE_LIMIT="100"
export IPP_SECURITY_ALLOWED_ORIGINS="https://example.com,https://www.example.com"
export IPP_OPTIONS_MAX_DOWNLOAD_QUALITY="fullsize"
export IPP_OPTIONS_MAX_ZOOM_QUALITY="fullsize"
export IPP_SECURITY_TRUST_PROXY_HEADERS="true"
export IPP_SECURITY_FORCE_SECURE_COOKIES="true"
```

## Preset Profiles

Ready-to-use profile files live in:

- `config/profiles/read-only.yaml`
- `config/profiles/family-upload.yaml`
- `config/profiles/strict.yaml`

Guide: `config/profiles/README.md`

## Command Line Flags

```bash
./immich-proxy --config /path/to/config.yaml --web-dir /app/web/dist
```

| Flag | Description |
|------|-------------|
| `--config` | Path to config file |
| `--web-dir` | Path to web static files directory |

### Hotlink Protection Details

When `security.hotlink_protection: true`, the proxy validates that API requests come from the web interface using browser `Sec-Fetch-*` headers:

| Request Type | Headers | Result |
|--------------|---------|--------|
| `<img>` tag load | `Sec-Fetch-Dest: image`, `Sec-Fetch-Site: same-origin` | ✅ Allowed |
| `fetch()` API call | `Sec-Fetch-Dest: empty`, `Sec-Fetch-Site: same-origin` | ✅ Allowed |
| `<video>` tag load | `Sec-Fetch-Dest: video`, `Sec-Fetch-Site: same-origin` | ✅ Allowed |
| Direct URL in browser | `Sec-Fetch-Dest: document`, `Sec-Fetch-Site: none` | ❌ Blocked |
| curl/wget | No Sec-Fetch headers | ❌ Blocked |
| External site hotlink | `Sec-Fetch-Dest: image`, `Sec-Fetch-Site: cross-site` | ✅ Allowed* |

*Cross-site image loads are allowed because the browser correctly identifies them. To block external embedding, use CSP `frame-ancestors`.

**Note:** This is a deterrent against casual direct access, not a security guarantee. Headers can be spoofed.

### Analytics (PostHog)

Optional product analytics and feature flags. Disabled by default. All settings are read from `config.yaml` only and injected into `index.html` as CSP-safe meta tags when the proxy serves the SPA. The public Docker image does not embed any PostHog credentials.

| Option | Type | Default | Description |
|--------|------|---------|-------------|
| `analytics.posthog.enabled` | bool | `false` | Enable PostHog for this deployment |
| `analytics.posthog.api_key` | string | `""` | PostHog project API key (`phc_...`) |
| `analytics.posthog.host` | string | `https://us.i.posthog.com` | PostHog ingest host |
| `analytics.posthog.disable_session_recording` | bool | `true` | Disable session replay |
| `analytics.posthog.autocapture` | bool | `false` | Enable PostHog autocapture |

The browser loads the PostHog SDK only when `enabled` is true and `api_key` has a value. The content security policy allows the configured analytics hosts and keeps inline scripts blocked.

On shared galleries, the app disables session recording and autocapture even if the configuration enables them. It sends route templates such as `/share/:key`, filters event properties to SDK identifiers and selected application fields, and drops referrers and campaign parameters. Leave analytics disabled to prevent connections to PostHog.

**Feature flags** (examples in PostHog): `upload-ui` hides the upload button when off.

Older deployments can keep `security.cookie_secret`, `IPP_COOKIE_SECRET` or
`COOKIE_SECRET` during migration. The proxy now stores sessions in memory and
ignores these settings.

## Production Recommendations

```yaml
security:
  # Always set allowed origins in production
  allowed_origins: ["https://your-domain.com"]

  # Enable if always serving over HTTPS (or configure in reverse proxy)
  enable_hsts: true

  # Adjust based on your needs
  rate_limit: 1000
  password_rate_limit: 5
  max_upload_size: 100

  # Optional: block direct URL access to API
  hotlink_protection: false
```
