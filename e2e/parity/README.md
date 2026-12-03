# HTTP parity

Run the inventory from the repository root. It checks each declared Go registration and the name of its reference test. The 26 registrations expand to 42 public method and path pairs. The 16 shared routes run under both `/share/{key}` and `/s/{slug}`.

```sh
python3 -B e2e/parity/inventory.py
```

The runner accepts paths to local executables. In an isolated network namespace with only loopback, pass the ordinary Go and Rust binaries directly. On a host with other interfaces, the two build helpers make temporary copies of the listeners and change their bind addresses to 127.0.0.1. They keep all handlers and router registrations from the checkout. The Rust helper needs the dependencies for Cargo.lock in the local Cargo cache.

```sh
work=$(mktemp -d)
python3 e2e/parity/build_go.py "$work/go-proxy"
python3 e2e/parity/build_rust.py "$work/rust-proxy" --target-dir "$work/target"
python3 -B e2e/parity/run.py --go "$work/go-proxy" --rust "$work/rust-proxy" --matrix "$work/results.tsv"
```

To run the Go baseline alone, omit `--rust`. Each backend gets a new upstream fixture, YAML file, web directory and private upload and ZIP directories. Both use the same test secret. The runner connects to numeric loopback addresses, passes only the environment settings declared by the fixture and removes its temporary files on exit.

## Coverage

[routes.tsv](routes.tsv) lists the Go and Rust functions for each registered route. Each matrix row gives the prefix, operation and fixture version. For example, `HEAD {share}/raw` with prefix `s` tests `HEAD /s/slug-open/raw`. Every route has a declared-method request, plain HEAD, plain OPTIONS and CORS preflight. The ZIP and chunk scenarios follow generated jobs and live upload sessions beyond those routing checks.

[go-tests.tsv](go-tests.tsv) maps each Go test file to related HTTP cases and Rust modules. Some unit tests exercise internals such as idle timers. The HTTP comparison uses independent processes and records their externally visible behavior.

| Case | Fixture and assertions |
| --- | --- |
| read, cache | Inline v2 albums and v3 timeline columns, trash, EXIF, date rollover, duration, expiry, a transient upstream failure and cached authorization. |
| shell, static and CORS | SPA fallback, public OpenGraph tags, protected and expired pages, redirects, file bytes, conditional and partial requests, CORS allowlist. |
| media, download quality | Raw cover and individual image, preview and fullsize, public and private TTL, attachment name, video bytes and range boundaries. |
| password, cookie exchange | Invalid and valid passwords, v2 password queries, v3 login tokens, cookie attributes, stale cookie removal and replay across binaries in both directions. |
| environment aliases | Legacy Immich URL, proxy port and public URL variables override YAML. A prefixed environment variable disables metadata. |
| operator options, rate limits | Effective download and metadata flags, browser requests and raw embeds, disabled chunk support, separate password and general limits. |
| ZIP busy, ZIP retry, ZIP failed | Processing and terminal states, progress bounds, concurrent job limit, share ownership, a 503 followed by success, a permanent error and staging cleanup. The reader verifies both archive entries in request order. |
| transfers, chunks | Direct bytes and checksums, v2 explicit album addition, v3 automatic addition, duplicate response, existing and missing checksums, upstream probe failure, upload permission, two-piece assembly, repeated first piece, quota, cancel, cross-share isolation, bad checksum and spool cleanup. |

## Comparison rules

The runner compares status, JSON values, redirect location, selected response headers and body bytes. It compares Allow, Vary and CORS header lists as sets. It validates Content-Length against the received bytes when present. JSON whitespace and ZIP container size can differ between implementations. For ZIP responses the runner compares member names, compression methods and uncompressed bytes. It parses the creation timestamp and compares progress against the job that issued it. Concurrent workers can finish different numbers of files before a permanent error.

A failed assertion or response difference makes the command exit with status 1. The TSV stores the first difference per case. The real Immich, Caddy, Traefik and Playwright runs belong to Sol's Docker matrix.
