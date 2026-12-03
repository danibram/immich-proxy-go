"""Compare local proxy binaries using isolated loopback fixtures."""
import argparse
from collections import Counter
import contextlib
import csv
from pathlib import Path
import tempfile

import scenarios as cases
from runtime import serve


def difference(left, right, path="response"):
    if left == right:
        return ""
    if isinstance(left, dict) and isinstance(right, dict):
        for key in sorted(left.keys() | right.keys()):
            if key not in left or key not in right:
                return f"{path}.{key} only present in {'Go' if key in left else 'Rust'}"
            diff = difference(left[key], right[key], path + "." + str(key))
            if diff:
                return diff
    if isinstance(left, (tuple, list)) and isinstance(right, (tuple, list)) and len(left) == len(right):
        for i, (a, b) in enumerate(zip(left, right)):
            diff = difference(a, b, f"{path}[{i}]")
            if diff:
                return diff
    return f"{path}: Go {str(left)[:180]!r}, Rust {str(right)[:180]!r}"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--go", required=True, type=Path, help="Local Go binary")
    parser.add_argument("--rust", type=Path, help="Local Rust binary")
    parser.add_argument("--matrix", type=Path, help="Write the result for each case as TSV")
    args = parser.parse_args()
    binaries = {"go": args.go.resolve()}
    if args.rust:
        binaries["rust"] = args.rust.resolve()
    observations = {name: {} for name in binaries}
    results = {}
    with tempfile.TemporaryDirectory(prefix="ipp-parity-") as directory:
        for version in (2, 3):
            for profile in ("open", "restricted", "preview", "limited", "aliases"):
                with contextlib.ExitStack() as stack:
                    peers = {}
                    for name, binary in binaries.items():
                        work = Path(directory) / f"{version}-{profile}-{name}"
                        server = stack.enter_context(serve(binary, work, version, profile))
                        peers[name] = cases.Run(server, "share", observations[name])
                    cookies = {}
                    for prefix in ("share", "s"):
                        for name, peer in peers.items():
                            peer.prefix = prefix
                            peer.kind = "key" if prefix == "share" else "slug"

                            def group(label, fn):
                                key = (version, profile, prefix, label)
                                peer.context = key
                                try:
                                    result = fn()
                                    results.setdefault(key, {})[name] = "pass"
                                    return result
                                except Exception as exc:
                                    message = f"{type(exc).__name__}: {exc}"
                                    results.setdefault(key, {})[name] = message
                                    print(f"FAIL {name} {key} {message}")

                            if profile == "open":
                                if prefix == "share":
                                    cases.routes(peer, group, True)
                                    group("static and CORS", lambda: cases.static(peer))
                                cases.routes(peer, group, False)
                                for case in (cases.read, cases.media, cases.cache, cases.shell, cases.transfers, cases.chunks):
                                    group(case.__name__, lambda: case(peer))
                                cookies[name] = group("password", lambda: cases.password(peer))
                                for share in ("busy", "retry", "failed"):
                                    group("ZIP " + share, lambda: cases.download(peer, share))
                            elif profile == "restricted":
                                group("operator options", lambda: cases.restricted(peer))
                            elif profile == "preview":
                                group("download quality", lambda: cases.preview(peer))
                            elif profile == "aliases":
                                group("environment aliases", lambda: cases.aliases(peer))
                            elif prefix == "share":
                                group("rate limits", lambda: cases.limited(peer))

                            group("fixture contract", lambda: cases.expect(peer.fixture.errors, []))
                        if len(peers) == 2 and profile == "open":
                            key = (version, profile, prefix, "cookie exchange")
                            results[key] = {}
                            for name, other in (("go", "rust"), ("rust", "go")):
                                peer = peers[name]
                                peer.context = key
                                try:
                                    if not cookies[other]:
                                        raise AssertionError(f"{other} did not issue a usable cookie")
                                    peer.call("unlock with other cookie", "GET", peer.base("locked") + cases.ME,
                                              200, headers=cookies[other])
                                    results[key][name] = "pass"
                                except Exception as exc:
                                    results[key][name] = str(exc)
    counts = Counter()
    rows = []
    for key, verdict in results.items():
        parity = "pending"
        if len(binaries) == 2:
            parity = "equal"
            names = {name: {n: v for (ctx, n), v in data.items() if ctx == key}
                     for name, data in observations.items()}
            diff = difference(names["go"], names["rust"])
            if diff:
                parity = diff
                print(f"DIFF {key} {diff}")
            elif any(v != "pass" for v in verdict.values()):
                parity = "incomplete"
        passed = all(v == "pass" for v in verdict.values()) and parity in ("pending", "equal")
        counts["passed" if passed else "failed"] += 1
        rows.append([*key, verdict["go"], verdict.get("rust", "pending"), parity])
    if args.matrix:
        with args.matrix.open("w", newline="") as out:
            writer = csv.writer(out, delimiter="\t", lineterminator="\n")
            writer.writerow(["fixture", "profile", "prefix", "case", "go", "rust", "comparison"])
            writer.writerows(rows)
    print(f"{counts['passed']} passed, {counts['failed']} failed, {len(binaries)} backend(s)")
    return bool(counts["failed"])


if __name__ == "__main__":
    raise SystemExit(main())
