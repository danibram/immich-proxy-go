# ADR-011: Trashed Asset Filtering

## Status
Accepted

## Context
Assets in Immich can be moved to trash. These shouldn't be visible in shared links.

## Decision
The proxy filters trashed assets when building the public share response. Direct media requests use the credentials for that share. ZIP jobs validate the selection against the visible assets before preparing or serving the file. [Share model](../../proxy-rs/src/immich/model.rs) · [Media](../../proxy-rs/src/share/media.rs) · [ZIP jobs](../../proxy-rs/src/download.rs)

## Consequences
### Positive
- Consistent with Immich behavior
- Users don't see deleted content
- No information leakage about trashed assets

### Negative
- Requires checking each asset's status
- Immich may already filter these (redundant check)
