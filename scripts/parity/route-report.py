"""Join the executed HTTP matrix to the registrations in the Go router."""
import csv
from pathlib import Path
import sys

root = Path(__file__).resolve().parents[2]
with Path(sys.argv[1]).open() as matrix:
    data = {(r["fixture"], r["prefix"], r["case"]): r
            for r in csv.DictReader(matrix, delimiter="\t") if r["profile"] == "open"}
with (root / "e2e/parity/routes.tsv").open() as routes:
    rows = list(csv.DictReader(routes, delimiter="\t"))

writer = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
writer.writerow(("method", "path", "go", "rust", "go_test", "method_v2_v3", "head_v2_v3",
                 "options_v2_v3", "cors_v2_v3"))
for row in rows:
    pattern = row["path"]
    for prefix in ("share", "s") if "{share}" in pattern else ("share",):
        path = pattern.replace("{share}", "/" + prefix + ("/{key}" if prefix == "share" else "/{slug}"))
        verdicts = []
        for method in (row["method"], "HEAD", "OPTIONS", "CORS"):
            for version in ("2", "3"):
                obs = data[version, prefix, method + " " + pattern]
                assert (obs["go"], obs["rust"], obs["comparison"]) == ("pass", "pass", "equal"), obs
            verdicts.append("2/2")
        writer.writerow((row["method"], path, row["go"], row["rust"], row["go_test"], *verdicts))
