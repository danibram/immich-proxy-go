"""Compare two local proxies reading the same seeded Immich database."""
import csv
import hashlib
import http.client
import io
import json
import os
import sys
import struct
import uuid
import zlib
import time
import zipfile

HOSTS = ("proxy", "peer-rust")
HEADERS = ("content-type", "content-disposition", "content-range", "accept-ranges", "content-encoding",
           "cache-control", "expires", "pragma", "x-robots-tag", "vary", "set-cookie")
writer = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
writer.writerow(("case", "http_status", "result", "body_sha256"))


def fetch(host, path, method="GET", data=None, headers=None):
    connection = http.client.HTTPConnection(host, 3000, timeout=30)
    sent = {"Sec-Fetch-Site": "same-origin", "Sec-Fetch-Dest": "empty", **(headers or {})}
    if isinstance(data, dict):
        sent["Content-Type"] = "application/json"
        data = json.dumps(data).encode()
    try:
        connection.request(method, path, data, sent)
        response = connection.getresponse()
        selected = {key: response.getheader(key) for key in HEADERS}
        if selected["vary"]:
            selected["vary"] = sorted({v.strip().lower() for v in selected["vary"].split(",")})
        return response.status, selected, response.read()
    finally:
        connection.close()


def normalized(body, kind):
    if kind == "application/json":
        return json.dumps(json.loads(body), separators=(",", ":"), sort_keys=True).encode()
    return body


def compare(name, replies, status=200):
    (code, headers, body), (other, other_headers, other_body) = replies
    assert code == other == status, (name, code, other, status)
    assert headers == other_headers, (name, [k for k in HEADERS if headers[k] != other_headers[k]])
    data = normalized(body, headers["content-type"])
    if headers["content-type"] == "application/json":
        assert json.loads(body) == json.loads(other_body), name
    else:
        assert data == other_body, name
    writer.writerow((name, status, "equal", hashlib.sha256(data).hexdigest()))
    return headers, body


def pair(name, path, status=200, **args):
    return compare(name, [fetch(h, path, **args) for h in HOSTS], status)


with open("/assets.txt") as files:
    for path in files:
        path = "/" + path.strip()
        pair(path, path)
pair("favicon", "/favicon.svg")
pair("landing page", "/")

for prefix, name in (("share", "DEFAULT_SHARE_KEY"), ("s", "DEFAULT_SHARE_SLUG")):
    root = "/" + prefix + "/" + os.environ[name]
    _, listing = pair(prefix + " listing", root + "/api/shared-links/me")
    assets = json.loads(listing)["album"]["assets"]
    photo = next(asset["id"] for asset in assets if asset["type"] == "IMAGE")
    video = next(asset["id"] for asset in assets if asset["type"] == "VIDEO")
    pair(prefix + " shell", root + "/")
    pair(prefix + " raw", root + "/raw")
    pair(prefix + " asset", root + "/api/assets/" + photo)
    pair(prefix + " thumbnail", root + "/api/assets/" + photo + "/thumbnail.webp?size=thumbnail")
    pair(prefix + " original", root + "/api/assets/" + photo + "/original")
    pair(prefix + " video range", root + "/api/assets/" + video + "/video/playback", 206,
         headers={"Range": "bytes=0-31"})
    archives = []
    for host in HOSTS:
        code, _, data = fetch(host, root + "/api/assets/download", "POST", {"assetIds": [photo, video]})
        assert code == 200
        job = root + "/api/download/jobs/" + json.loads(data)["jobId"]
        for _ in range(100):
            code, _, data = fetch(host, job)
            state = json.loads(data)
            assert code == 200 and state["status"] in {"processing", "ready"}
            if state["status"] == "ready":
                break
            time.sleep(.1)
        assert state["status"] == "ready" and state["progress"] == state["total"] == 2
        code, _, data = fetch(host, job + "/file")
        assert code == 200
        with zipfile.ZipFile(io.BytesIO(data)) as archive:
            members = [(i.filename, i.compress_type, hashlib.sha256(archive.read(i)).hexdigest())
                       for i in archive.infolist()]
        assert len(members) == 2
        archives.append(members)
    assert archives[0] == archives[1]
    writer.writerow((prefix + " ZIP members", 200, "equal", hashlib.sha256(json.dumps(archives[0]).encode()).hexdigest()))

base = "/s/" + os.environ["PASSWORD_PROTECTED_SHARE_SLUG"] + "/api/shared-links/me"
pair("protected", base, 401)
logins = [fetch(host, base + "/password", "POST", {"password": os.environ["E2E_SHARE_PASSWORD"]})
          for host in HOSTS]
compare("password accepted", logins)
swapped = [fetch(host, base, headers={"Cookie": other[1]["set-cookie"].split(";")[0]})
           for host, other in zip(HOSTS, reversed(logins))]
compare("cookie from the other backend", swapped)


def png_fixture():
    def chunk(kind, payload):
        return struct.pack(">I", len(payload)) + kind + payload + struct.pack(">I", zlib.crc32(kind + payload))
    pixel = os.urandom(3)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 1, 1, 8, 2, 0, 0, 0))
            + chunk(b"tEXt", b"fixture\0" + uuid.uuid4().hex.encode())
            + chunk(b"IDAT", zlib.compress(b"\0" + pixel)) + chunk(b"IEND", b""))


def form(data, name):
    boundary = "immich-parity"
    fields = {"deviceId": "parity", "deviceAssetId": name, "fileCreatedAt": "2024-01-02T03:04:05Z",
              "fileModifiedAt": "2024-01-02T03:04:05Z"}
    parts = [f'--{boundary}\r\nContent-Disposition: form-data; name="{k}"\r\n\r\n{v}\r\n'.encode()
             for k, v in fields.items()]
    parts.extend([f'--{boundary}\r\nContent-Disposition: form-data; name="assetData"; filename="{name}"\r\n'
                  'Content-Type: image/png\r\n\r\n'.encode(), data, f"\r\n--{boundary}--\r\n".encode()])
    return b"".join(parts), {"Content-Type": f"multipart/form-data; boundary={boundary}",
                             "x-immich-checksum": hashlib.sha1(data).hexdigest()}


root = "/share/" + os.environ["OVERRIDE_ON_SHARE_KEY"] + "/api"
for source in HOSTS:
    png = png_fixture()
    name = hashlib.sha1(png).hexdigest() + ".png"
    upload, headers = form(png, name)
    code, _, body = fetch(source, root + "/assets", "POST", upload, headers)
    assert code == 201 and json.loads(body)["id"], (source, code)
    new_id = json.loads(body)["id"]
    label = "Go upload" if source == "proxy" else "Rust upload"
    for _ in range(50):
        if fetch(source, root + "/assets/" + new_id + "/original")[0] == 200:
            break
        time.sleep(.1)
    _, original = pair(label + " original", root + "/assets/" + new_id + "/original")
    assert original == png, label
    _, check = pair(label + " deduplication", root + "/upload-check", method="POST",
                    data={"files": [{"name": name, "checksum": headers["x-immich-checksum"]}]})
    assert json.loads(check)["results"][0]["assetId"] == new_id
    _, dup = pair(label + " duplicate", root + "/assets", 200, method="POST", data=upload, headers=headers)
    assert json.loads(dup)["id"] == new_id
