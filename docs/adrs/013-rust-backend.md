# ADR-013: Rust backend and SolidJS web gallery

## Status

Accepted. Supersedes the backend choice in [ADR-001](001-go-rewrite.md).

## Decision

Rust owns the public HTTP contract, share authorization, calls to Immich and temporary files for uploads and ZIPs. The SolidJS gallery renders the album and asks the proxy for data. Immich owns the library and its share permissions.

Release v1.20.0 shipped Rust as the default after testing the two backends against the same fixtures, real albums and browser flows. Maintaining a second implementation would require updating two sets of permission checks and handlers for every API change. Changes now go through the Rust contract suite and the Compose tests. Docker publishes the existing image name for amd64 and arm64.

## Compatibility and history

The URL formats, config file, environment variables, signed cookies and container entrypoint carry forward. The v1.19.0 image runs the previous Go server. Tag v1.20.0 preserves the last source tree with both backends and the tools that produced the migration reports.

[Module map](../../proxy-rs/CONTRACT.md) · [HTTP contract](../../e2e/contract/README.md) · [Tagged migration evidence](https://github.com/danibram/immich-proxy-go/tree/v1.20.0/docs/rust-parity)
