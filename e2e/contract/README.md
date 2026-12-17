# Rust HTTP contract

Run `just test-contract` from the repository root. The recipe builds a loopback-only copy of the Rust server for local testing. Python starts a fresh Immich fixture, web directory and temporary storage for each version and configuration. It checks both public URL formats.

CI also builds the Rust server from v1.20.0, runs the same cases against both binaries and checks that existing cookies still work. To compare two binaries in an isolated environment:

```sh
python3 e2e/contract/run.py --server /path/to/candidate --reference /path/to/v1.20-rust --legacy-reference-cookies --legacy-reference-facade --matrix results.tsv
```

The [route inventory](routes.tsv) lists each method, path, expected fixture status and handler. Add new routes there and exercise their success and denial cases. When the contract changes intentionally, document the change in the [API specification](../../docs/specs/api.md) and review the comparison baseline.

## Coverage

| Case | Fixture and assertions |
| --- | --- |
| read, cache | Inline v2 albums and v3 timeline columns, trash, EXIF, date rollover, duration, expiry, a transient upstream failure and cached authorization. |
| shell, static and CORS | SPA fallback, public OpenGraph tags, protected and expired pages, redirects, file bytes, conditional and partial requests, CORS allowlist. |
| media, download quality | Raw cover and individual image, preview and fullsize, public and private TTL, attachment name, video bytes and range boundaries. |
| password, session isolation, cookie exchange | Wrong and valid passwords, v2 password queries, v3 login tokens, cookie attributes, session rotation and isolation between links and instances, and rejection of legacy cookies. |
| environment aliases | Legacy Immich URL, proxy port and public URL variables override YAML. A prefixed environment variable disables metadata. |
| operator options, rate limits | Effective download and metadata flags, browser requests and raw embeds, disabled chunk support, separate password and general limits. |
| ZIP busy, ZIP retry, ZIP failed | Processing and terminal states, progress bounds, concurrent job limit, share ownership, a 503 followed by success, a permanent error and staging cleanup. The reader verifies both archive entries in request order. |
| transfers, chunks | Direct bytes, omission of upload checksum headers and duplicate IDs, album association in v2 and v3, upload permission, two-piece assembly, retry, quota, cancellation, isolation and spool cleanup. |

## Comparison rules

The runner compares status, JSON values, redirect location, selected response headers and body bytes. It compares Allow, Vary and CORS header lists as sets. It compares cookie attributes after replacing the session value, which is random. The legacy reference runs the common password flow with its original cookie format. The suite checks the expected upload responses and headers for each version. The v1.20.0 reference predates `allowPlayback`, so the comparison uses its implicit value of `true` for the shared scenarios. The video download case checks the original `inline` header on v1.20.0 and requires `attachment` on the candidate before comparing the other fields. Candidate-only cases cover removed routes, local ZIP progress and bounded creation, local upload chunks and fresh permission checks at completion, and monthly gallery loading. It validates Content-Length against the received bytes when present. JSON whitespace and ZIP container size can differ between implementations. For ZIP responses the runner compares member names, compression methods and uncompressed bytes. It parses the creation timestamp and compares progress against the job that issued it. Concurrent workers can finish different numbers of files before a permanent error.

A failed assertion or response difference makes the command exit with status 1. The TSV stores the first difference per case. The real Immich, Caddy, Traefik and Playwright runs run in the [Compose suite](../README.md).
