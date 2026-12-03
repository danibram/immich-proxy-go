"""Measure ZIP retention using the ordinary server clock in each Linux image."""
import argparse
from pathlib import Path
import tempfile
import time

from runtime import request, serve
from scenarios import BULK, FILES, expect


def measure(binary):
    with tempfile.TemporaryDirectory() as work:
        with serve(binary, Path(work) / "server", 3) as (port, _, _, tmp):
            base = "/share/key-open"
            result = request(port, "POST", base + BULK, FILES)
            expect(result.status, 200)
            path = base + "/api/download/jobs/" + result.json()["jobId"]
            for _ in range(100):
                if request(port, "GET", path).json()["status"] == "ready":
                    break
                time.sleep(.05)
            expect(request(port, "GET", path + "/file").status, 200)
            start = time.monotonic()
            expect(len(list(tmp.glob("immich-download-*.zip"))), 1)
            time.sleep(595)
            expect(request(port, "GET", path + "/file").status, 200)
            for _ in range(30):
                if request(port, "GET", path).status == 404:
                    break
                time.sleep(1)
            elapsed = time.monotonic() - start
            expect(request(port, "GET", path).status, 404)
            expect(request(port, "GET", path + "/file").status, 404)
            expect(list(tmp.iterdir()), [])
            return f"rust\t200\t{elapsed:.1f}\t404\t404\t0"


print("backend\tfile_at_595s\tfirst_404_seconds\tstatus_after\tfile_after\tremaining_files", flush=True)
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--server", type=Path, required=True)
print(measure(parser.parse_args().server.resolve()))
