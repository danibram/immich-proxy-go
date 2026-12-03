# ADR AI Context (Compact)

Use this file first when loading architecture context into AI tools.
It summarizes accepted ADRs and points to the primary implementation files.

## Quick Matrix

| ADR | Decision (short) | Main config knobs | Primary implementation |
|-----|-------------------|-------------------|------------------------|
| [013](013-rust-backend.md) | Rust backend and SolidJS frontend | N/A | `proxy-rs/src/server.rs`, `web/src/*` |
| [002](002-security-headers.md) | Security headers + optional hotlink checks | `security.enable_hsts`, `security.hotlink_protection` | `proxy-rs/src/middleware.rs`, `proxy-rs/src/server.rs` |
| [003](003-rate-limiting.md) | In-memory per-IP rate limiting | `security.rate_limit`, `security.password_rate_limit`, `security.trust_proxy_headers` | `proxy-rs/src/middleware.rs`, `proxy-rs/src/server.rs` |
| [004](004-input-validation.md) | Strict param/body shape validation | N/A | `proxy-rs/src/server.rs`, `proxy-rs/src/share/read.rs` |
| [005](005-cors-configuration.md) | Explicit CORS allowlist/default deny | `security.allowed_origins`, `proxy.public_url` | `proxy-rs/src/server.rs` |
| [006](006-cookie-signing.md) | HMAC-signed share-password cookie | `security.cookie_secret`, `security.force_secure_cookies`, `security.trust_proxy_headers` | `proxy-rs/src/share/read.rs`, `proxy-rs/src/share/credentials.rs` |
| [007](007-proxy-headers.md) | Upstream header allowlist + no-cache for share content | N/A | `proxy-rs/src/share/read.rs`, `proxy-rs/src/static_files.rs` |
| [008](008-idor-protection.md) | Trust Immich for share-scoped object authorization | N/A | `proxy-rs/src/share/read.rs`, `proxy-rs/src/immich/mod.rs` |
| [009](009-bulk-download-zip.md) | Async ZIP jobs with progress | `options.allow_download`, `security.max_concurrent_download_jobs` | `proxy-rs/src/download.rs`, `web/src/api/client.ts` |
| [010](010-expiration-validation.md) | Proxy-side expiration check (defense in depth) | N/A | `proxy-rs/src/share/read.rs` |
| [011](011-trash-filtering.md) | Hide trashed assets from list/download flows | N/A | `proxy-rs/src/share/read.rs` |
| [012](012-slug-url-support.md) | Support `/share/{key}` and `/s/{slug}` | N/A | `proxy-rs/src/share/credentials.rs`, `proxy-rs/src/immich/mod.rs`, `web/src/pages/SharePage.tsx` |

## Notes For AI Agents

- Prefer this file + `docs/specs/config.md` for fast onboarding.
- For security behavior, also read ADRs [002](002-security-headers.md), [003](003-rate-limiting.md), [006](006-cookie-signing.md), [008](008-idor-protection.md), [011](011-trash-filtering.md).
- For routing/share behavior, read ADRs [010](010-expiration-validation.md) and [012](012-slug-url-support.md).
