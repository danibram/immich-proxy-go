"""Check the inventory against the registrations in the Go router."""
import csv
from pathlib import Path
import re

DIR = Path(__file__).resolve().parent
ROOT = DIR.parents[1]
source = (ROOT / "proxy/cmd/server/main.go").read_text()
before, share = source.split("shareRoutes := func(r chi.Router) {", 1)
share, after = share.split('r.Route("/share/{key}", shareRoutes)', 1)
api, tail = share.split('r.With(generalLimiter.Limit).Get("/raw"', 1)
tail = 'r.With(generalLimiter.Limit).Get("/raw"' + tail


def registrations(text, prefix):
    pairs = re.findall(r'\br(?:\.With\([^)]*\))?\.(Get|Post|Delete|Put|Head|Options|Patch)\("([^"]*)"', text)
    return {(method.upper(), prefix + path) for method, path in pairs}


actual = registrations(before + after, "") | registrations(api, "{share}/api") | registrations(tail, "{share}")
with (DIR / "routes.tsv").open() as f:
    rows = list(csv.DictReader(f, delimiter="\t"))
listed = {(r["method"], r["path"]) for r in rows}
assert len(rows) == len(listed), "Duplicate inventory entry"
if actual != listed:
    raise SystemExit(f"Go only {actual - listed}. Inventory only {listed - actual}.")
prefixes = re.findall(r'r.Route\("([^"]+)", shareRoutes\)', source)
assert sorted(prefixes) == ["/s/{key}", "/share/{key}"], prefixes
go_tests = "\n".join(p.read_text() for p in (ROOT / "proxy").rglob("*_test.go"))
for row in rows:
    test = row["go_test"]
    if test != "router only" and f"func {test}(" not in go_tests:
        raise SystemExit(f"Missing Go test {test}")
with (DIR / "go-tests.tsv").open() as stream:
    mapped_files = {row["file under proxy/internal"] for row in csv.DictReader(stream, delimiter="\t")}
internal = ROOT / "proxy/internal"
test_files = {str(path.relative_to(internal)) for path in internal.rglob("*_test.go")}
if mapped_files != test_files:
    raise SystemExit(f"Go test correspondence differs: {sorted(mapped_files ^ test_files)}")

route_count = sum(2 if "{share}" in path else 1 for _, path in listed)
print(f"{len(rows)} registrations, {route_count} method/path pairs")
