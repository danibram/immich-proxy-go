"""Measure reused HTTP connections against a private seeded Immich v3 instance."""
import hashlib
import http.client
import json
import math
import os
import statistics
import sys
import time
from urllib.parse import urlencode

case, peer = sys.argv[1:3]
large = case == "album"
key = os.environ["LARGE_SHARE_KEY" if large else "DEFAULT_SHARE_KEY"]
count = 40 if large else 128


def connection(host):
    return http.client.HTTPConnection(host, 2283 if host == "immich-server" else 3000, timeout=30)


def read(conn, host):
    direct = host == "immich-server"
    headers = {"Accept-Encoding": "identity"}
    query = {}
    if large:
        path = "/api/shared-links/me"
    else:
        asset = os.environ["VIDEO_ASSET_ID" if case == "video" else "FIRST_ASSET_ID"]
        if case == "video":
            tail = "video/playback"
            headers["Range"] = "bytes=0-16383"
        else:
            tail = "thumbnail" if direct else "thumbnail.webp"
            query["size"] = "thumbnail"
        path = f"/api/assets/{asset}/{tail}"
    if direct:
        query["key"] = key
        headers["x-immich-share-key"] = key
    else:
        path = f"/share/{key}" + path
    if query:
        path += "?" + urlencode(query)
    conn.request("GET", path, headers=headers)
    r = conn.getresponse()
    body = r.read()
    assert r.status == (206 if case == "video" else 200) and body, (case, host, r.status)
    if case == "video":
        assert len(body) == 16384 and r.getheader("Content-Range", "").startswith("bytes 0-16383/")
    return body


def album_walk(conn):
    # Immich v3 returns the album header and the timeline columns on separate endpoints.
    def get(path, **params):
        query = urlencode({"key": key, **params})
        conn.request("GET", f"{path}?{query}", headers={"x-immich-share-key": key, "Accept-Encoding": "identity"})
        response = conn.getresponse()
        assert response.status == 200, (path, response.status)
        return response.read()

    link = get("/api/shared-links/me")
    album_id = json.loads(link)["album"]["id"]
    header = get(f"/api/albums/{album_id}")
    buckets = get("/api/timeline/buckets", albumId=album_id)
    columns = [get("/api/timeline/bucket", albumId=album_id, timeBucket=bucket["timeBucket"])
               for bucket in json.loads(buckets)]
    return [link, header, buckets, *columns]


def cpu_ticks():
    return sum(map(int, open("/proc/1/stat").read().split(") ", 1)[1].split()[11:13]))


walk = large and peer == "immich-server"
reference = "before" if large else "immich-server"
oracle = connection(reference)
expected = read(oracle, reference)
oracle.close()
conn = connection(peer)


def fetch_sample():
    return album_walk(conn) if walk else [read(conn, peer)]


first = fetch_sample()
if walk:
    expected_ids = [a["id"] for a in json.loads(expected)["album"]["assets"]]
    observed_ids = [asset_id for column in first[3:] for asset_id in json.loads(column)["id"]]
    assert observed_ids == expected_ids and len(expected_ids) == int(os.environ["LARGE_ASSET_COUNT"])
elif large:
    full = json.loads(first[0])
    assert full == json.loads(expected) and len(full["album"]["assets"]) == int(os.environ["LARGE_ASSET_COUNT"])
else:
    assert first[0] == expected
digests = [hashlib.sha256(part).digest() for part in first]
durations = []
start_cpu = cpu_ticks()
for _ in range(count):
    start = time.perf_counter_ns()
    sample = fetch_sample()
    durations.append((time.perf_counter_ns() - start) / 1e6)
    assert [hashlib.sha256(part).digest() for part in sample] == digests
end_cpu = cpu_ticks()
conn.close()
cpu_ms = (end_cpu - start_cpu) * 1000 / os.sysconf("SC_CLK_TCK") / count
print(count, sum(map(len, first)), round(statistics.median(durations), 3),
      round(sorted(durations)[math.ceil(.95 * count) - 1], 3),
      "-" if peer == "immich-server" else round(cpu_ms, 3), sep="\t")
