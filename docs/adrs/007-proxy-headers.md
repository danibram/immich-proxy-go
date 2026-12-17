# ADR-007: Proxy Response Header Handling

## Status
Accepted

## Context
When proxying responses from Immich, we need to:
1. Avoid leaking sensitive information
2. Remove hop-by-hop headers that shouldn't be forwarded
3. Set appropriate cache headers

## Decision
Use an **allowlist** approach instead of blocklist:

The media handler forwards content type, length, disposition, encoding, range, range support, last-modified time and ETag. [Media response headers](../../proxy-rs/src/server/response.rs)

This automatically excludes:
- Hop-by-hop headers: `Connection`, `Transfer-Encoding`, `Upgrade`, etc.
- Sensitive headers: `Set-Cookie`, `Server`, `X-Powered-By`
- Internal headers: `X-Immich-Api-Version`

## Cache Policy
The proxy sets cache headers according to the response and the permissions on the link. Protected thumbnails can use the browser's private cache. The operator controls the separate public media TTL. [Media cache settings](../specs/config.md) · [API responses](../specs/api.md)

## Consequences
### Positive
- No accidental header leakage
- No hop-by-hop header issues
- Clear cache policy prevents private content caching

### Negative
- May need to add headers to allowlist if Immich adds new useful headers
- Strict no-cache may impact performance for repeat views
