# Immich Public Proxy

Immich Public Proxy serves shared albums through a Rust backend and a SolidJS web gallery. Visitors connect to the proxy. The proxy uses each shared link to request content from your private Immich server.

[Visit the project homepage and try the interactive demo](https://danibram.github.io/immich-proxy-go/).

## URL Formats

The proxy supports two URL formats:

| Format | Usage | Example |
|--------|-------|---------|
| `/share/{key}` | Standard Immich share keys | `/share/AbCdEf123...` |
| `/s/{slug}` | Custom URL aliases (slugs) | `/s/my-wedding` |

Custom slugs are configured in Immich when creating a shared link. They provide memorable, human-readable URLs.

## Features

### Justified Photo Gallery

- **Google Photos / Flickr style** - Images maintain aspect ratio with rows filling the full width
- **Responsive layout** - Adapts fluidly from mobile to ultra-wide displays
- **Date grouping** - Photos organized by date with smart labels
- **Lazy loading** - Thumbnails load on-demand for fast initial page load
- **Video support** - Play indicator and duration badge

### Timeline Scrubber

- **Immich-style scrubber** - Horizontal bar indicator for quick navigation
- **Year markers** - Jump between years
- **Touch support** - Drag to scroll through the timeline
- **Real-time feedback** - Date label follows your position

### Photo Selection

- **Multi-select mode** - Select individual photos with checkboxes
- **Visual feedback** - Selected photos shrink with ring highlight
- **Select by date** - One-click to select all photos from a day
- **Long press** - Enter selection mode on mobile
- **Bulk download** - Download selected photos as ZIP with progress tracking
- **Respects permissions** - Hidden when downloads are disabled

### Asset Viewer

- **Fullscreen viewer** - Native fullscreen mode for photos and videos
- **Real zoom** - Wheel, double-click, pinch and pan with a configurable quality cap
- **Swipe navigation** - Navigate between photos on mobile
- **Deep links & browser Back** - Link directly to a photo and return naturally to the gallery
- **Keyboard shortcuts** - Arrow keys, zoom, fullscreen and Escape on desktop
- **Automatic dark mode** - Follows the device color scheme
- **EXIF metadata** - Camera info, location, and file details
- **Info panel** - Slide-out panel on desktop, bottom sheet on mobile
- **Thumbhash placeholders & retries** - No blank or permanently broken tiles on flaky networks
- **Video seeking** - Range/206 streaming passthrough

### Upload Support

- **Drag & drop** - Upload photos to shared albums
- **Optimistic grid** - Selected files appear instantly with per-tile states
- **Duplicate detection** - Immich detects duplicates after receiving the file. The gallery marks them as duplicates.
- **Resilient on bad networks** - Stall watchdog, automatic retries with backoff, offline pause/resume
- **Progress tracking** - Byte-weighted aggregate bar with smoothed ETA + per-tile progress
- **Batch upload** - Multiple files at once; 3 adaptive parallel uploads
- **Content-type validation** - Only allows images and videos

### Security

- **Rate limiting** - Configurable per-IP rate limits
- **Password protection** - Server-side sessions for password-protected links
- **Security headers** - CSP, X-Frame-Options, HSTS, and more
- **Input validation** - UUID validation, share key validation
- **CORS configuration** - Explicit origin allowlist
- **Header filtering** - Whitelist approach for proxied headers
- **Hotlink protection** - Optional blocking of direct URL access (API must be called from web app)

## Quick Start

### Docker Compose

```yaml
version: '3.8'
services:
  immich-public-proxy:
    image: ghcr.io/danibram/immich-proxy-go:latest
    environment:
      - IMMICH_URL=http://immich-server:2283
      - PUBLIC_BASE_URL=https://photos.example.com
      - IPP_SECURITY_ALLOWED_ORIGINS=https://photos.example.com
    ports:
      - "127.0.0.1:3000:3000"
```

Compose publishes port 3000 on loopback. Put the TLS reverse proxy on the same host or connect both containers to a private network. Keep Immich private. Enable `trust_proxy_headers` only after configuring the edge to replace client IP headers. Review [deployment](docs/specs/deployment.md) and [capacity and storage](docs/specs/config.md#capacity-and-storage) before opening the site to visitors.

### Build from source

From the repository root, use Rust 1.91 or later and Node.js 22.

```bash
(cd web && npm ci && npm run build)
cargo build --manifest-path proxy-rs/Cargo.toml --release --locked
./proxy-rs/target/release/immich-public-proxy --web-dir ./web/dist --config ./config.yaml
```

## Configuration

Create a `config.yaml`:

```yaml
immich:
  url: "http://immich:2283"

proxy:
  port: 3000
  public_url: "https://photos.example.com"

options:
  allow_download: true
  max_download_quality: original # preview, fullsize, original
  max_zoom_quality: preview      # preview, fullsize
  show_metadata: true
  require_metadata_for_files: false
  share_media_cache_ttl: 0       # >0: CDN/browser-cache public-share thumbnails (see Edge caching below)
  protected_media_cache_ttl: 0   # >0: browser-only cache for password-share thumbnails

security:
  rate_limit: 1000             # Requests per minute per IP
  thumbnail_rate_limit: 1800
  upstream_requests_per_second: 256
  max_concurrent_upstream_requests: 64
  max_temp_size: 8192
  max_zip_size: 2048
  min_free_space: 1024
  password_rate_limit: 5       # Password attempts per minute
  max_upload_size: 100         # Max size in MB for a single-request upload
  chunked_upload_enabled: true # Split larger files into chunks (see docs/specs/config.md)
  upload_chunk_size: 50        # MB per chunk; stay under the CDN body cap (Cloudflare free: 100 MB)
  max_chunked_upload_size: 2048 # MB, largest chunked file
  allowed_origins:             # CORS allowed origins
    - "https://photos.example.com"
  enable_hsts: false           # Enable HSTS header
  hotlink_protection: false    # Block direct URL access to API

# Optional PostHog (disabled by default — see docs/specs/config.md)
analytics:
  posthog:
    enabled: false
    api_key: ""
    host: "https://us.i.posthog.com"
    disable_session_recording: true
    autocapture: false
```

Predefined profiles are available in [config/profiles/README.md](config/profiles/README.md):

- `config/profiles/read-only.yaml`
- `config/profiles/family-upload.yaml`
- `config/profiles/strict.yaml`

Immich controls upload access for each link. Downloads require permission from both the proxy and Immich. Each share has three concurrent download slots by default, including ZIP preparation and delivery. A key and a slug that identify the same Immich link share both the download limit and the chunked upload quota.

Hiding gallery metadata leaves embedded EXIF in the file. Set `options.require_metadata_for_files: true` to block downloads, full-size views and video playback whenever either side hides metadata. The viewer shows a poster and explains why playback is disabled. Thumbnails and previews remain available. The proxy passes their bytes through from Immich.

The gallery reserves 4 KiB for multipart headers on direct uploads. It switches to chunks near the size limit when available. Chunked uploads support UTF-8 filenames.

The [strict HTTPS profile](config/profiles/strict.yaml) enables this restriction and checks upload signatures. It also checks media access with Immich on every request. Read the [configuration guide](docs/specs/config.md#security) before enabling it on an existing installation.

### Environment Variables

```bash
IMMICH_URL=http://immich:2283
IPP_PORT=3000
PUBLIC_BASE_URL=https://photos.example.com
IPP_SECURITY_ALLOWED_ORIGINS=https://photos.example.com
IPP_SECURITY_RATE_LIMIT=100
```

PostHog is configured in `config.yaml` only (see `analytics.posthog` in the example above).

## Development

Run `just install` once. In separate terminals, start `just dev-proxy` to serve the Rust backend on port 3000 and `just dev-web` for the Vite development server on port 5173. Open an album at `http://localhost:5173/s/<slug>`.

## Testing

From the repository root:

```sh
just test                  # Rust unit tests, HTTP contract and web unit tests
just lint                  # Clippy and TypeScript
just test-e2e              # Browser tests with Vite
just test-e2e-compose --proxy caddy --with-playwright
```

The HTTP contract uses local Immich v2 and v3 fixtures. The Compose suite runs a real Immich instance behind Caddy or Traefik. [HTTP contract](e2e/contract/README.md) · [Compose E2E](e2e/README.md)

## Documentation

- [Domain architecture and diagrams](docs/architecture.md)
- [API Specification](docs/specs/api.md)
- [Configuration Reference](docs/specs/config.md)
- [Deployment Guide](docs/specs/deployment.md)
- [Immich API Reference](docs/specs/immich-api.md)
- [Design System](docs/design-system.md)
- [Architecture Decisions](docs/adrs/README.md)

## Architecture

- `proxy-rs/` owns the HTTP API, share permissions, Immich requests, media streaming, ZIP jobs and upload storage. It uses Axum on Tokio and a shared reqwest client.
- `web/` owns the gallery, viewer, upload controls and background access checks. Vite builds the SolidJS and TypeScript sources into static files that the proxy serves.
- Immich stores the library and grants access through shared links. Both URL formats reach the same Rust handlers.

[Backend module map](proxy-rs/CONTRACT.md) · [Backend decision and migration history](docs/adrs/013-rust-backend.md)

## Security

This proxy implements multiple security layers:

| Feature | Description |
|---------|-------------|
| Rate Limiting | Token bucket per IP (configurable) |
| Security Headers | CSP, X-Frame-Options, HSTS, etc. |
| Input Validation | UUID format, share key format, thumbnail size |
| Share sessions | Random session IDs scoped to one link, with server-side expiry |
| CORS | Explicit origin allowlist |
| Header Filtering | Whitelist for proxied response headers |
| Upload Validation | Content-type validation (image/*, video/*) |
| Download Protection | Respects Immich `allowDownload` per shared link |
| Hotlink Protection | Block direct API access via Sec-Fetch headers |

See [ADRs](docs/adrs/) for detailed security design decisions.

## Deployment

### Behind Reverse Proxy (Recommended)

```
Internet → Caddy/Traefik/Nginx → immich-public-proxy → Immich
```

- Configure `allowed_origins` for your domain
- Restarting the proxy ends active share sessions
- Enable HSTS at proxy level or set `enable_hsts: true`

See [Deployment Guide](docs/specs/deployment.md) for full configuration examples.

### Edge caching thumbnails (CDN / Cloudflare)

Thumbnails are the highest-volume upstream traffic — every gallery scroll
re-fetches them from Immich. Set `options.share_media_cache_ttl` (seconds) to
let a CDN cache them at the edge:

```yaml
options:
  share_media_cache_ttl: 30   # or env IPP_OPTIONS_SHARE_MEDIA_CACHE_TTL
```

The proxy lets shared caches store public thumbnails only. It caps the advertised lifetime at the time left on the media grant, link and session. The default grant lasts 60 seconds for public links and 15 seconds for protected links. Both thumbnail caches default to `no-store`. Full-size views, downloads and video use `no-store` regardless of these settings.

The web viewer requests thumbnails with an image extension in the path —
`…/thumbnail.webp?size=thumbnail` and `…/thumbnail.jpg?size=preview` — because
Cloudflare's **default** cache eligibility is extension-based (webp/jpg are on
the list; extensionless API paths are marked `DYNAMIC` and never cached). With
these URLs a default Cloudflare setup edge-caches public thumbnails out of the
box — **no Cache Rule needed**. For eligible paths Cloudflare honours the
origin `Cache-Control`, which is exactly what keeps password-protected
thumbnails out of the cache (`no-store`, or `private` — see below). The
extension is advisory only: it always reflects Immich's thumbnail encoding
(never the original filename — iPhone HEIC originals would not be on
Cloudflare's default list), and the response `Content-Type` header wins. The
share key is in the path, so cache entries never cross shares.

Only for **pre-1.7 clients** (old cached HTML/JS still requesting the legacy
extensionless `…/thumbnail` path, which keeps working) or CDNs with
**non-default** eligibility config do you still need a **Cache Rule**:

- **When**: URI Path matches `/share/*/api/assets/*/thumbnail` OR `/s/*/api/assets/*/thumbnail`
- **Then**: *Cache eligibility → Eligible for cache*, and *Edge TTL → Use cache-control header if present*

> **Warning**: never configure a global Edge TTL **override** that ignores the
> origin cache-control. It would make Cloudflare cache password-protected
> thumbnails (which the proxy marks `no-store`/`private`) and serve them to
> visitors who never entered the password. Always use *"Use cache-control
> header if present"*.

For **password-protected** shares, `options.protected_media_cache_ttl` lets the
authenticated visitor's *own browser* cache thumbnails without exposing them to
shared caches: the proxy sends `Cache-Control: private, max-age=…`, which
Cloudflare (a shared cache) will not store but the browser will. A browser may reuse a cached response until its lifetime ends, even if the owner revokes the link earlier. Keep both cache settings at zero for sensitive shares.

## Open Source

- [Contributing Guide](CONTRIBUTING.md)
- [Code of Conduct](CODE_OF_CONDUCT.md)
- [Security Policy](SECURITY.md)

## License

[MIT](LICENSE)
