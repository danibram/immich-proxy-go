"""Extract the completed E2E checks without copying fixture keys to the report."""
import argparse
import csv
from pathlib import Path
import re
import sys

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("version")
parser.add_argument("go_log", type=Path)
parser.add_argument("rust_log", type=Path)
parser.add_argument("--cases", type=Path)
args = parser.parse_args()
writer = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
writer.writerow(("immich", "backend", "edge", "scenario", "check", "result"))
executions = {}
for backend, log in (("go", args.go_log), ("rust", args.rust_log)):
    lines = re.sub(r"\x1b\[[0-9;]*[A-Za-z]", "", log.read_text()).splitlines()
    assert any("Large album ready: 520 assets" in line for line in lines), log
    rows = []
    executions[backend] = set()
    edge = scenario = None
    for line in lines:
        if base := re.match(r"\[assert\]\[(caddy|traefik)-(.*?)\] All base scenarios passed", line):
            rows.append((*base.groups(), "assert-proxy + assert-share-security", "pass"))
        if line.startswith("[e2e] Running") and "Playwright" in line:
            group = re.search(r"via (caddy|traefik) \([^)]*\)(?: - (\S+))?", line)
            edge, scenario = group.groups()
            tests = set()
        if case := re.fullmatch(r"\[\d+/\d+\] \[chromium\] › (e2e/[^ ]+) › (.+)", line):
            tests.add((edge, scenario or "hotlink", *case.groups()))
        if passed := re.fullmatch(r"\s*(\d+) passed \(.*\)", line):
            assert edge is not None, line
            assert len(tests) == int(passed.group(1)), (line, len(tests))
            executions[backend].update(tests)
            rows.append((edge, scenario or "hotlink", "Playwright", passed.group(1)))
            edge = None
    assert len(rows) == 14 and len(executions[backend]) == sum(
        int(row[3]) for row in rows if row[2] == "Playwright"
    ), log
    checks = (
        ("single-shot POST /assets rejected with 413", "POST /assets", "413"),
        ("uploading 3633058 bytes as 4 chunks of up to 1048576", "POST /upload", "4 chunks, 3633058 bytes"),
        ("downloaded original matches the fixture checksum", "GET original SHA-1", "01941c440fc759b63386c152e4422345092e550e"),
        ("chunked-upload e2e passed", "chunked round trip", "pass"),
    )
    for match, action, result in checks:
        assert any(match in line and (action != "GET original SHA-1" or result in line) for line in lines), match
        rows.append(("caddy", "2 MiB body cap", action, result))
    for row in rows:
        writer.writerow((args.version, backend, *row))
assert executions["go"] == executions["rust"]
if args.cases:
    with args.cases.open("w") as stream:
        cases = csv.writer(stream, delimiter="\t", lineterminator="\n")
        cases.writerow(("edge", "scenario", "spec", "test", "go", "rust"))
        for case in sorted(executions["go"]):
            cases.writerow((*case, "pass", "pass"))
