"""Measure four readers opening a locally seeded gallery through one proxy."""
import concurrent.futures
import hashlib
import http.client
import json
import math
import os
import statistics
import sys
import time
from pathlib import Path

ROOT = "/share/" + os.environ["DEFAULT_SHARE_KEY"] + "/api"
CLIENTS = 4
VISITS = 120
RANGE = "bytes=0-16383"
ORACLE = Path("/work/oracle.json")


def read(conn, path, status, headers=None):
    conn.request("GET", ROOT + path, headers=headers or {})
    response = conn.getresponse()
    body = response.read()
    if response.status != status:
        raise ValueError(f"{path.split('?')[0]} returned {response.status}")
    return body


def listing(conn):
    body = read(conn, "/shared-links/me", 200)
    assets = json.loads(body)["album"]["assets"]
    if len(assets) != int(os.environ["EXPECTED_ASSET_COUNT"]):
        raise ValueError("Unexpected album size")
    return assets


def media_requests(assets):
    photos = [asset["id"] for asset in assets if asset["type"] == "IMAGE"][:8]
    video = next(asset["id"] for asset in assets if asset["type"] == "VIDEO")
    if len(photos) != 8:
        raise ValueError("Expected eight photos")
    return [(f"/assets/{photo}/thumbnail.webp?size=thumbnail", 200, {}) for photo in photos] + [
        (f"/assets/{video}/video/playback", 206, {"Range": RANGE})
    ]


def fingerprint(body):
    return hashlib.sha256(body).hexdigest()


def visit(conn, expected):
    assets = listing(conn)
    seen = []
    for path, code, headers in media_requests(assets):
        body = read(conn, path, code, headers)
        if not body or (code == 206 and len(body) != 16384):
            raise ValueError("Unexpected media length")
        seen.append([path, fingerprint(body)])
    if expected is not None and seen != expected:
        raise ValueError("Media differs from reference")
    return seen


def worker(expected):
    conn = http.client.HTTPConnection("subject", 3000, timeout=30)
    try:
        times = []
        for _ in range(VISITS):
            start = time.perf_counter()
            visit(conn, expected)
            times.append((time.perf_counter() - start) * 1000)
        return times
    finally:
        conn.close()


if sys.argv[1] == "warm":
    conn = http.client.HTTPConnection("subject", 3000, timeout=30)
    try:
        expected = json.loads(ORACLE.read_text()) if ORACLE.exists() else None
        observed = visit(conn, expected)
        if expected is None:
            ORACLE.write_text(json.dumps(observed))
        for _ in range(3):
            visit(conn, observed)
    finally:
        conn.close()
else:
    expected = json.loads(ORACLE.read_text())
    start = time.perf_counter()
    with concurrent.futures.ThreadPoolExecutor(CLIENTS) as pool:
        durations = sorted(t for batch in pool.map(worker, [expected] * CLIENTS) for t in batch)
    elapsed = time.perf_counter() - start
    print(len(durations), round(len(durations) / elapsed, 2),
          round(statistics.median(durations), 2),
          round(durations[math.ceil(0.95 * len(durations)) - 1], 2), sep="\t")
