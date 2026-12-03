# ADR-010: Share Link Expiration Validation

## Status
Accepted

## Context
Immich shared links can have an expiration date. While Immich validates this server-side, we add a double-check for defense in depth.

## Decision
The proxy checks the expiration time on the shared link. Reading an expired link returns HTTP 410. [Shared link handler](../../proxy-rs/src/share/read.rs)

Applied to:
- `GetSharedLink`
- `GetAlbum`
- `DownloadAssets` (bulk download)

## Consequences
### Positive
- Defense in depth (don't rely solely on Immich)
- Clear error message and status code (410 Gone)
- Reduces unnecessary requests to Immich for expired links

### Negative
- Slight time skew between proxy and Immich could cause inconsistencies
- Extra check adds minimal latency
