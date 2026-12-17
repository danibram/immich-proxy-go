import argparse
from collections import Counter
import contextlib
import csv
from pathlib import Path
import subprocess
import tempfile

import scenarios as cases
from runtime import request, serve


def difference(left, right, path="response"):
    if left == right:
        return ""
    if isinstance(left, dict) and isinstance(right, dict):
        for key in sorted(left.keys() | right.keys()):
            if key not in left or key not in right:
                return f"{path}.{key} only present in {'reference' if key in left else 'candidate'}"
            diff = difference(left[key], right[key], path + "." + str(key))
            if diff:
                return diff
    if isinstance(left, (tuple, list)) and isinstance(right, (tuple, list)) and len(left) == len(right):
        for i, (a, b) in enumerate(zip(left, right)):
            diff = difference(a, b, f"{path}[{i}]")
            if diff:
                return diff
    return f"{path}: reference {str(left)[:180]!r}, candidate {str(right)[:180]!r}"


def main():
    parser = argparse.ArgumentParser(
        description="Run the HTTP contract with isolated Immich fixtures and an optional reference binary."
    )
    parser.add_argument("--server", required=True, type=Path, help="Rust binary under test")
    parser.add_argument("--reference", type=Path, help="Released Rust binary to compare")
    parser.add_argument("--legacy-reference-cookies", action="store_true",
                        help="The reference binary still uses signed password cookies")
    parser.add_argument("--legacy-reference-facade", action="store_true",
                        help="The reference still forwards upload checksums and duplicate IDs")
    parser.add_argument("--matrix", type=Path, help="Write the result for each case as TSV")
    args = parser.parse_args()
    if (args.legacy_reference_cookies or args.legacy_reference_facade) and not args.reference:
        parser.error("legacy reference flags require --reference")
    binaries = {"candidate": args.server.resolve()}
    if args.reference:
        binaries["reference"] = args.reference.resolve()
    for binary in binaries.values():
        for flag, code in (("--help", 0), ("-h", 0), ("--unknown", 2), ("--config", 2), ("--web-dir", 2)):
            result = subprocess.run([binary, flag], capture_output=True, timeout=5)
            if result.returncode != code or result.stdout or not all(
                name in result.stderr for name in (b"-config", b"-web-dir")
            ):
                parser.exit(1, f"{binary} {flag}: unexpected status or usage output\n")
    observations = {name: {} for name in binaries}
    results = {}
    with tempfile.TemporaryDirectory(prefix="ipp-parity-") as directory:
        for version in (2, 3):
            for profile in ("open", "restricted", "preview", "limited", "aliases", "security"):
                with contextlib.ExitStack() as stack:
                    peers = {}
                    logs = {}
                    for name, binary in binaries.items():
                        work = Path(directory) / f"{version}-{profile}-{name}"
                        logs[name] = work / "log"
                        server = stack.enter_context(serve(binary, work, version, profile))
                        peers[name] = cases.Run(server, "share", observations[name],
                                                name == "reference" and args.legacy_reference_cookies,
                                                name == "reference" and args.legacy_reference_facade)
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
                                if name == "candidate":
                                    group("transfer recovery", lambda: cases.transfer_recovery(peer))
                                    group("access log", lambda: cases.access_logs(peer, logs[name]))
                                for case in (cases.read, cases.access, cases.media, cases.cache, cases.shell, cases.transfers, cases.chunks):
                                    group(case.__name__, lambda: case(peer))
                                cookies[name] = group("password", lambda: cases.password(peer))
                                if cookies[name] and not peer.legacy_sessions:
                                    cookies[name] = group("session isolation",
                                                          lambda: cases.session_isolation(peer, cookies[name]))
                                if not peer.legacy_facade:
                                    for case in (cases.bounded_zip, cases.local_chunks, cases.paged_gallery):
                                        group(case.__name__, lambda: case(peer))
                                    if cookies[name]:
                                        group("narrow facade", lambda: cases.narrow_facade(peer, cookies[name]))
                                for share in ("busy", "retry", "failed"):
                                    group("ZIP " + share, lambda: cases.download(peer, share))
                            elif profile == "security":
                                if name == "candidate":
                                    group("security policies", lambda: cases.security(peer))
                            elif profile == "restricted":
                                group("operator options", lambda: cases.restricted(peer))
                            elif profile == "preview":
                                group("download quality", lambda: cases.preview(peer))
                            elif profile == "aliases":
                                group("environment aliases", lambda: cases.aliases(peer))
                            elif prefix == "share":
                                group("rate limits", lambda: cases.limited(peer))
                                if name == "candidate":
                                    group("thumbnail limit", lambda: cases.thumbnail_limit(peer))

                            group("fixture contract", lambda: cases.expect(peer.fixture.errors, []))
                        if len(peers) == 2 and profile == "open":
                            key = (version, profile, prefix, "cookie exchange")
                            results[key] = {}
                            for name, other in (("candidate", "reference"), ("reference", "candidate")):
                                peer = peers[name]
                                peer.context = key
                                try:
                                    if not cookies[other]:
                                        raise AssertionError(f"{other} did not issue a usable cookie")
                                    reply = request(peer.port, "GET", peer.base("locked") + cases.ME,
                                                    headers=cookies[other])
                                    cases.expect(reply.status, 401)
                                    cases.expect(reply.json(), {"passwordRequired": True})
                                    cookies_cleared = (name == "candidate" and args.legacy_reference_cookies)
                                    observed = reply.headers.get("set-cookie")
                                    if cookies_cleared:
                                        cases.expect(observed.startswith("immich-share-password=;"), True)
                                        cases.expect("Max-Age=0" in observed, True)
                                    else:
                                        cases.expect(observed, None)
                                    results[key][name] = "pass"
                                except Exception as exc:
                                    results[key][name] = str(exc)
    counts = Counter()
    rows = []
    for key, verdict in results.items():
        parity = "pending"
        deliberate_change = (
            key[-1] in ("cookie exchange", "access log", "transfer recovery", "thumbnail limit", "security policies")
            or (key[-1] == "session isolation" and args.legacy_reference_cookies)
            or (key[-1] in ("narrow facade", "bounded_zip", "local_chunks", "paged_gallery") and args.legacy_reference_facade)
        )
        if len(binaries) == 2 and not deliberate_change:
            parity = "equal"
            names = {name: {n: v for (ctx, n), v in data.items() if ctx == key}
                     for name, data in observations.items()}
            diff = difference(names["reference"], names["candidate"])
            if diff:
                parity = diff
                print(f"DIFF {key} {diff}")
            elif any(v != "pass" for v in verdict.values()):
                parity = "incomplete"
        passed = all(v == "pass" for v in verdict.values()) and parity in ("pending", "equal")
        counts["passed" if passed else "failed"] += 1
        rows.append([*key, verdict["candidate"], verdict.get("reference", "not run"), parity])
    if args.matrix:
        with args.matrix.open("w", newline="") as out:
            writer = csv.writer(out, delimiter="\t", lineterminator="\n")
            writer.writerow(["fixture", "profile", "prefix", "case", "candidate", "reference", "comparison"])
            writer.writerows(rows)
    print(f"{counts['passed']} passed, {counts['failed']} failed, {len(binaries)} backend(s)")
    return bool(counts["failed"])


if __name__ == "__main__":
    raise SystemExit(main())
