import csv
from contextlib import closing
import http.client
import io
import json
import re
import time
import zipfile
from datetime import datetime, timedelta, timezone
from http.cookies import SimpleCookie
from pathlib import Path

from fixture import ALBUM, CHECKSUM, DUP, DUPLICATE_BYTES, FILENAMES, FIRST, IMAGE, MIB, ORIGINAL, ORIGIN, PASSWORD, TAIL, THUMB, TRASH, VIDEO
from runtime import comparable, request

ME = "/api/shared-links/me"
DETAIL = f"/api/assets/{IMAGE}"
THUMBNAIL = DETAIL + "/thumbnail.webp"
BULK = "/api/assets/download"
UPLOAD = "/api/upload"
ASSETS = "/api/assets"
FILES = {"assetIds": [IMAGE, VIDEO]}
FORM = {"Content-Type": "image/jpeg"}
FETCH = {"Sec-Fetch-Dest": "empty", "Sec-Fetch-Site": "same-origin"}
TABLE = Path(__file__).with_name("routes.tsv")
LEGACY_COOKIE = "Zml4dHVyZS1wYXNzd29yZA==.9EdOE6KL4Vp9tRnj70IW9WdrKQdx8h3vU0tksHMyPm8="


def expect(actual, wanted):
    if actual != wanted:
        raise AssertionError(f"expected {str(wanted)[:350]}, received {str(actual)[:350]}")


class Run:
    def __init__(self, server, prefix, observations, legacy_sessions=False, legacy_facade=False):
        self.port, self.fixture, self.spool, self.tmp = server
        self.prefix = prefix
        self.kind = "key" if prefix == "share" else "slug"
        self.observations = observations
        self.legacy_sessions = legacy_sessions
        self.legacy_facade = legacy_facade
        self.context = ""

    def base(self, share):
        return f"/{self.prefix}/{self.kind}-{share}"

    def call(self, name, method, path, status, body=None, headers=None, job_id=None, terminal=None):
        reply = request(self.port, method, path, body, headers)
        status_code, fields, data = comparable(reply, method, job_id, terminal)
        if self.legacy_facade and isinstance(data, dict) and "allowDownload" in data:
            data.setdefault("allowPlayback", True)
        if self.legacy_facade and name == "video quality":
            expect(fields["content-disposition"], 'inline; filename="clip.mp4"')
            fields["content-disposition"] = "attachment; filename=clip.mp4"
        self.observations[self.context, name] = status_code, fields, data
        expect(reply.status, status)
        return reply


def access_logs(r, log_path):
    share_marker = "synthetic-link-marker"
    job_marker = "dbdb0123456789ab0123456789ab0123"
    query_marker = "synthetic-query-marker"
    header_marker = "synthetic-header-marker"
    path = f"/{r.prefix}/{share_marker}/api/download/jobs/{job_marker}?value={query_marker}"
    with log_path.open() as log:
        log.seek(0, io.SEEK_END)
        reply = request(r.port, "GET", path, headers={"User-Agent": header_marker})
        expect(reply.status, 404)
        for _ in range(50):
            line = log.readline()
            if line:
                entry = json.loads(line)
                break
            time.sleep(.02)
        else:
            raise AssertionError("Missing request log")
    expect(entry["route"], "share.zip.status")
    expect(entry["method"], "GET")
    expect(entry["status"], 404)
    expect(any(marker in line for marker in (share_marker, job_marker, query_marker, header_marker)), False)
    expect(set(entry), {"bytes", "duration", "level", "method", "msg", "route",
                        "remote_addr", "status", "timestamp"})


def routes(r, group, global_routes):
    with TABLE.open() as stream:
        rows = list(csv.DictReader(stream, delimiter="\t"))
    for row in rows:
        pattern = row["path"]
        if ("{share}" not in pattern) != global_routes:
            continue
        method = row["method"]
        asset_id = VIDEO if "playback" in pattern else IMAGE
        path = (pattern.replace("{share}", r.base("open")).replace("{assetID}", asset_id)
                .replace("{jobID}", "0" * 32).replace("{uploadID}", "fixture-session")
                .replace("{ext}", "webp").replace("*", "demo.js" if global_routes else "viewer/1"))
        payload = None
        status = int(row["fixture_status"])
        headers = {}
        if method == "POST":
            if pattern.endswith("/download"):
                payload = {"assetIds": [IMAGE]}
            elif pattern.endswith("/password"):
                path, payload = r.base("locked") + ME + "/password", {"password": PASSWORD}
            elif pattern.endswith("/assets"):
                payload, headers = b"direct", FORM

        def normal():
            reply = r.call("response", method, path, status, payload, headers)
            if status == 302:
                expect(reply.headers.get("location"), "https://danibram.github.io/immich-proxy-go/")
                expect(reply.headers.get("referrer-policy"), "no-referrer")
            if status == 307:
                expect(reply.headers.get("location"), "/")
            if path == "/healthcheck":
                expect(reply.json(), {"status": "ok"})

        label = f"{method} {pattern}"
        group(label, normal)
        for verb in (("OPTIONS",) if path == "/" else ("HEAD", "OPTIONS")):
            def ordinary():
                reply = r.call("response", verb, path, 405)
                expect(reply.body, b"")
                if verb == "HEAD":
                    expect(reply.headers.get("content-length"), None)
                allowed = {method}
                if pattern == "/":
                    allowed = {"GET", "HEAD"}
                elif pattern == "{share}/api/assets/download":
                    allowed = {"GET", "POST"}
                expect(set(reply.headers["allow"].split(", ")), allowed)
            group(f"{verb} {pattern}", ordinary)

        def preflight():
            reply = r.call("response", "OPTIONS", path, 200, headers={
                "Origin": ORIGIN, "Access-Control-Request-Method": method,
                "Access-Control-Request-Headers": "Content-Type"})
            if method == "HEAD":
                expect(reply.headers.get("access-control-allow-origin"), None)
            else:
                expect(reply.headers.get("access-control-allow-origin"), ORIGIN)
                expect(reply.headers.get("access-control-allow-methods"), method)
        group(f"CORS {method} {pattern}" if pattern == "/" else f"CORS {pattern}", preflight)


def read(r):
    base = r.base("open")
    link = r.call("listing", "GET", base + ME, 200)
    if not r.legacy_facade:
        expect(link.json()["allowPlayback"], True)
    assets = link.json()["album"]["assets"]
    expect([a["id"] for a in assets], [IMAGE, VIDEO])
    expect(b"fixture-internal" in link.body, False)
    for name, ids in (("null-entries", ["", "", IMAGE]), ("null-assets", []), ("empty-assets", [])):
        records = r.call(name, "GET", r.base(name) + ME, 200).json()["assets"]
        expect([record["id"] for record in records], ids)
    if r.fixture.version == 3:
        buckets = r.call("null timeline buckets", "GET", r.base("null-buckets") + ME, 200).json()
        expect([a["id"] for a in buckets["album"]["assets"]], [IMAGE, IMAGE])
        expect(assets[0]["localDateTime"], "2024-01-02T01:00:00Z")
        expect(assets[0]["ratio"], 1.5)
        expect(assets[1]["duration"], "0:00:03.250000")
    detail = r.call("detail", "GET", base + DETAIL, 200).json()
    expect(detail["exifInfo"]["model"], "Fixture camera")
    expect(detail["exifInfo"].get("latitude", 0), 0)
    expect(detail["originalPath"], "")
    view = r.base("view")
    flags = r.call("flags", "GET", view + ME, 200).json()
    expect((flags["allowDownload"], flags["showMetadata"], flags["zoomQuality"]), (False, False, "preview"))
    expect(r.call("metadata off", "GET", view + DETAIL, 200).json().get("exifInfo"), None)
    r.call("download off", "GET", view + DETAIL + "/original", 403)
    r.call("fullsize off", "GET", view + THUMBNAIL + "?size=fullsize", 403)
    r.call("bulk off", "POST", view + BULK, 403, FILES)
    r.call("missing", "GET", r.base("missing") + ME, 404)
    r.call("upstream unavailable status", "GET", r.base("error") + ME, 500)
    for name, suffix, status in (("listing", ME, 410), ("thumbnail", THUMBNAIL, 404), ("raw", "/raw", 410)):
        r.call("expired " + name, "GET", r.base("expired") + suffix, status)
    r.call("unknown asset", "GET", base + f"/api/assets/{ALBUM}", 404)
    r.call("trashed download", "POST", base + BULK, 400, {"assetIds": [IMAGE, TRASH]})


def access(r):
    path = r.base("revoked") + ME + "?accessOnly=1"
    before = r.fixture.hits.copy()
    expect(r.call("active", "GET", path, 200).json(), {"id": "test-link", "expiresAt": None})
    r.call("revoked", "GET", path, 404)
    expect(dict(r.fixture.hits - before), {(r.kind + "-revoked", ME): 2})


def media(r):
    base = r.base("open")
    for size, ext in (("thumbnail", "webp"), ("preview", "jpg"), ("fullsize", "jpg")):
        got = r.call(size, "GET", base + DETAIL + f"/thumbnail.{ext}?size={size}", 200)
        expect(got.body, THUMB[size])
        if size != "fullsize":
            expect(got.headers.get("cache-control"), "public, max-age=123")
    for share, size in (("open", "thumbnail"), ("single", "fullsize")):
        expect(r.call("raw " + share, "GET", r.base(share) + "/raw", 200).body, THUMB[size])
    original = r.call("original", "GET", base + DETAIL + "/original", 200)
    expect(original.body, ORIGINAL[IMAGE])
    expect(original.headers.get("content-disposition", "").startswith("attachment"), True)
    video = base + f"/api/assets/{VIDEO}/video/playback"
    expect(r.call("video", "GET", video, 200).body, ORIGINAL[VIDEO])
    part = r.call("range", "GET", video, 206, headers={"Range": "bytes=1-3"})
    expect(part.body, ORIGINAL[VIDEO][1:4])
    expect(part.headers["content-range"], f"bytes 1-3/{len(ORIGINAL[VIDEO])}")


def cache(r):
    path = r.base("recover") + THUMBNAIL
    r.call("temporary upstream error", "GET", path, 500)
    for name in ("next request", "repeat thumbnail"):
        expect(r.call(name, "GET", path, 200).body, THUMB["thumbnail"])
    key = r.kind + "-recover"
    expect(r.fixture.hits[key, "/api/shared-links/me"], 2)
    expect(r.fixture.hits[key, f"/api/assets/{IMAGE}/thumbnail"], 2)


def static(r):
    path = "/assets/demo.js"
    full = r.call("asset bytes", "GET", path, 200)
    expect(full.body, b"export const fixture = 1;\n")
    expect(full.headers.get("cache-control"), "public, max-age=3600, immutable")
    part = r.call("partial static", "GET", path, 206, headers={"Range": "bytes=0-5"})
    expect(part.body, b"export")
    parts = request(r.port, "GET", path, headers={"Range": "bytes=0-5,-2"})
    expect(parts.status, 206)
    expect(parts.headers["content-type"].startswith("multipart/byteranges; boundary="), True)
    expect(int(parts.headers["content-length"]), len(parts.body))
    expect(parts.body.count(b"Content-Type: text/javascript"), 2)
    expect(b"\r\n\r\nexport\r\n" in parts.body, True)
    expect(b"\r\n\r\n;\n\r\n" in parts.body, True)
    unchanged = r.call("conditional static", "GET", path, 304,
                       headers={"If-Modified-Since": full.headers["last-modified"]})
    expect(unchanged.body, b"")
    cross = r.call("allowed origin", "GET", "/healthcheck", 200, headers={"Origin": ORIGIN})
    expect(cross.headers.get("access-control-allow-origin"), ORIGIN)
    expect(cross.headers.get("access-control-allow-credentials"), "true")


def shell(r):
    for share in ("open", "locked", "expired"):
        page = r.call(share, "GET", r.base(share), 200)
        expect(b'property="og:title"' in page.body, share == "open")
        if share == "open":
            expect((ORIGIN + r.base("open") + "/raw").encode() in page.body, True)
        expect(b'ipp-upload-chunk-size' in page.body, True)
    for method in ("HEAD", "OPTIONS"):
        reply = r.call("bare mount " + method, method, r.base("open"), 405)
        expect(reply.body, b"")
    r.call("unknown top level", "GET", "/not-registered", 404)
    r.call("download as asset ID", "GET", r.base("open") + BULK, 400)
    r.call("unknown api", "GET", r.base("open") + "/api/missing", 404)
    r.call("missing static fallback", "GET", "/assets/missing.js", 200)
    blocked = r.call("other origin", "OPTIONS", r.base("open") + ME, 200, headers={
        "Origin": "http://127.0.0.1:19877", "Access-Control-Request-Method": "GET"})
    expect(blocked.headers.get("access-control-allow-origin"), None)


def password(r):
    base = r.base("locked")
    expect(r.call("locked", "GET", base + ME, 401).json(), {"passwordRequired": True})
    r.call("wrong", "POST", base + ME + "/password", 401, {"password": "other"})
    share = r.kind + "-locked"
    before_me = r.fixture.hits[share, ME]
    before_login = r.fixture.hits[share, "/api/shared-links/login"]
    got = r.call("unlock", "POST", base + ME + "/password", 200, {"password": PASSWORD})
    if not r.legacy_facade:
        expect(r.fixture.hits[share, "/api/shared-links/login"] - before_login, 1)
        expect(r.fixture.hits[share, ME] - before_me, int(r.fixture.version == 2))
    expect(got.json(), {"valid": True})
    cookie_name = "immich-share-password" if r.legacy_sessions else "immich-share-session"
    cookie = SimpleCookie(got.headers["set-cookie"])[cookie_name]
    expect(cookie["path"], base)
    expect(cookie["max-age"], "86400")
    expect((bool(cookie["httponly"]), bool(cookie["secure"]), cookie["samesite"].lower()), (True, True, "strict"))
    if r.legacy_sessions:
        expect(cookie.value, LEGACY_COOKIE)
    else:
        expect(bool(re.fullmatch(r"[A-Za-z0-9_-]{43}", cookie.value)), True)
    header = {"Cookie": f"{cookie.key}={cookie.value}"}
    r.call("published cookie", "GET", base + ME, 200, headers=header)
    got = r.call("private thumbnail", "GET", base + THUMBNAIL, 200, headers=header)
    expect(got.headers.get("cache-control"), "private, max-age=45")
    expect(got.body, THUMB["thumbnail"])
    return header


def session_isolation(r, header):
    base = r.base("locked")
    other = "/s/slug-locked" if r.prefix == "share" else "/share/key-locked"
    cross = r.call("different protected link", "GET", other + ME, 401, headers=header)
    expect(cross.headers.get("set-cookie"), None)
    legacy = {"Cookie": f"immich-share-password={LEGACY_COOKIE}"}
    rejected = r.call("legacy cookie", "GET", base + ME, 401, headers=legacy)
    expired = SimpleCookie(rejected.headers["set-cookie"])["immich-share-password"]
    expect((expired.value, expired["max-age"], expired["path"]), ("", "0", base))
    expect("no-store" in rejected.headers["cache-control"], True)

    override = {**header, "X-Immich-Share-Password": "wrong"}
    r.call("wrong password header", "GET", base + ME, 401, headers=override)
    r.call("cookie still valid", "GET", base + ME, 200, headers=header)
    r.call("wrong renewal password", "POST", base + ME + "/password", 401,
           {"password": "other"}, headers=header)
    r.call("cookie still valid after failed renewal", "GET", base + ME, 200, headers=header)

    share = r.kind + "-locked"
    if r.fixture.version == 3:
        try:
            r.fixture.login_failure[share] = 503
            r.call("temporary upstream sign-in failure", "GET", base + ME, 502, headers=header)
            r.fixture.login_failure[share] = 400
            r.call("generic sign-in 400 does not make the link public", "GET", base + ME, 200, headers=header)
        finally:
            del r.fixture.login_failure[share]
        r.call("session survives upstream sign-in failures", "GET", base + ME, 200, headers=header)
    r.fixture.denied_media.add(share)
    try:
        r.call("link remains authorized during media failure", "GET", base + THUMBNAIL, 401, headers=header)
    finally:
        r.fixture.denied_media.remove(share)
    r.call("session survives media failure", "GET", base + ME, 200, headers=header)

    r.fixture.public_links.add(share)
    try:
        public = r.call("anonymous metadata confirms the same link became public", "GET", base + ME, 200)
        before_public_media = r.fixture.hits[share, ME]
        r.call("public metadata primes anonymous media", "GET", base + THUMBNAIL, 200)
        expect(r.fixture.hits[share, ME], before_public_media)
    finally:
        r.fixture.public_links.remove(share)
    revoked = r.call("old session after link locked again", "GET", base + ME, 401, headers=header)
    expect(revoked.headers.get("set-cookie"), None)
    before = r.fixture.hits[share, ME]
    r.call("media checks Immich after the link changed", "GET", base + THUMBNAIL, 200,
           headers={"X-Immich-Share-Password": PASSWORD})
    expect(r.fixture.hits[share, ME], before + 1)

    unlocked = r.call("new session", "POST", base + ME + "/password", 200,
                      {"password": PASSWORD})
    fresh = SimpleCookie(unlocked.headers["set-cookie"])["immich-share-session"]
    current = {"Cookie": f"{fresh.key}={fresh.value}"}
    expect(public.headers.get("set-cookie"), None)
    r.call("new session after the public transition", "GET", base + ME, 200, headers=current)

    renewed = r.call("renew session", "POST", base + ME + "/password", 200,
                     {"password": PASSWORD}, headers=current)
    cookie = SimpleCookie(renewed.headers["set-cookie"])["immich-share-session"]
    previous = current
    current = {"Cookie": f"{cookie.key}={cookie.value}"}
    expect(current != previous, True)
    r.call("previous session", "GET", base + ME, 401, headers=previous)
    r.call("current session", "GET", base + ME, 200, headers=current)

    r.call("expired upstream link", "POST", r.base("gone") + ME + "/password", 410,
           {"password": PASSWORD})
    r.call("limited sign-in body", "POST", base + ME + "/password", 400,
           {"password": PASSWORD, "extra": "x" * 8192})
    r.fixture.link_expiry[share] = (datetime.now(timezone.utc) + timedelta(seconds=30)).isoformat()
    try:
        short = request(r.port, "POST", base + ME + "/password", {"password": PASSWORD})
        expect(short.status, 200)
        short_cookie = SimpleCookie(short.headers["set-cookie"])["immich-share-session"]
        expect(0 < int(short_cookie["max-age"]) <= 30, True)
        thumb = request(r.port, "GET", base + THUMBNAIL,
                        headers={"Cookie": f"{short_cookie.key}={short_cookie.value}"})
        expect(thumb.status, 200)
        cache_age = int(thumb.headers["cache-control"].removeprefix("private, max-age="))
        expect(0 < cache_age <= int(short_cookie["max-age"]), True)
    finally:
        del r.fixture.link_expiry[share]
    return current


def transfers(r):
    share = r.kind + "-open"
    base = r.base("open")
    adds = (share, f"/api/albums/{ALBUM}/assets")
    before = r.fixture.hits[adds]
    data = b"fixture file"
    checksum = "2" * 40
    got = r.call("direct", "POST", base + ASSETS, 201, data, {**FORM, "x-immich-checksum": checksum})
    expect(got.json(), {"id": IMAGE, "status": "created"})
    expect(r.fixture.uploads[-1], (share, data, checksum if r.legacy_facade else None))
    expect(r.fixture.hits[adds] - before, int(r.fixture.version == 2))
    duplicate = request(r.port, "POST", base + ASSETS, DUPLICATE_BYTES,
                        {**FORM, "x-immich-checksum": DUP})
    expect(duplicate.status, 200)
    expect(duplicate.json(), {"id": IMAGE, "status": "duplicate"} if r.legacy_facade else {"status": "duplicate"})
    r.call("direct readonly", "POST", r.base("readonly") + ASSETS, 403, data, FORM)


def chunks(r):
    base = r.base("open")
    total = MIB + len(TAIL)
    headers = {"X-Upload-Id": "fixture-upload", "X-Upload-Filename": "upload.jpg",
               "X-Upload-Content-Type": "image/jpeg", "X-Upload-Checksum": CHECKSUM,
               "Content-Range": f"bytes 0-{MIB-1}/{total}"}
    tail = {**headers, "Content-Range": f"bytes {MIB}-{total-1}/{total}"}
    path = base + UPLOAD
    before = len(r.fixture.uploads)
    r.call("readonly", "POST", r.base("readonly") + UPLOAD, 403, b"x", {**headers, "Content-Range": "bytes 0-0/1"})
    r.call("first", "POST", path, 204, FIRST, headers)
    r.call("retry first", "POST", path, 204, FIRST, headers)
    r.call("quota", "POST", path, 429, b"x", {**headers, "X-Upload-Id": "fixture-second", "Content-Range": "bytes 0-0/1"})
    r.call("foreign session", "POST", r.base("other") + UPLOAD, 404, TAIL, tail)
    r.call("abort", "DELETE", path + "/fixture-upload", 204)
    expect([entry.name for entry in r.spool.rglob("*") if entry.is_file()], [])
    r.call("released session", "POST", path, 404, TAIL, tail)
    r.call("restart", "POST", path, 204, FIRST, headers)
    r.call("final", "POST", path, 201, TAIL, tail)
    expect(r.fixture.uploads[before:], [(r.kind + "-open", FIRST + TAIL, CHECKSUM if r.legacy_facade else None)])
    expect([entry.name for entry in r.spool.rglob("*") if entry.is_file()], [])
    r.call("bad checksum", "POST", path, 422, b"x", {**headers, "Content-Range": "bytes 0-0/1"})
    expect([entry.name for entry in r.spool.rglob("*") if entry.is_file()], [])


def narrow_facade(r, owner):
    base = r.base("locked")
    with r.fixture.lock:
        before = r.fixture.hits.copy()
    r.call("removed upload precheck", "POST", base + "/api/upload-check", 404, {"files": []}, owner)
    r.call("unknown gallery path", "GET", base + "/unknown", 404, headers=owner)
    with r.fixture.lock:
        expect(r.fixture.hits, before)

    competing_login = request(r.port, "POST", base + ME + "/password", {"password": PASSWORD})
    expect(competing_login.status, 200)
    other = {"Cookie": competing_login.headers["set-cookie"].split(";")[0]}
    job = request(r.port, "POST", base + BULK, FILES, owner)
    expect(job.status, 200)
    job_id = job.json()["jobId"]
    status = base + "/api/download/jobs/" + job_id

    def share_reads():
        with r.fixture.lock:
            return {key: count for key, count in r.fixture.hits.items() if not key[1].startswith("/api/assets/")}

    before = share_reads()
    r.call("owner reads local progress", "GET", status, 200, headers=owner, job_id=job_id)
    r.call("other session cannot read progress", "GET", status, 404, headers=other)
    r.call("anonymous cannot read protected progress", "GET", status, 404)
    expect(share_reads(), before)

    for _ in range(120):
        state = request(r.port, "GET", status, headers=owner).json()["status"]
        if state != "processing":
            break
        time.sleep(.025)
    expect(state, "ready")
    r.call("other session cannot collect the archive", "GET", status + "/file", 404, headers=other)
    r.call("anonymous cannot collect a protected archive", "GET", status + "/file", 404)
    expect(share_reads(), before)
    r.call("archive delivery revalidates the share", "GET", status + "/file", 200, headers=owner)
    expect(share_reads() != before, True)

    upload = base + UPLOAD
    total = MIB + len(TAIL)
    headers = {"X-Upload-Id": "owner-chunks", "X-Upload-Filename": "upload.jpg",
               "X-Upload-Content-Type": "image/jpeg"}
    r.call("owner starts upload", "POST", upload, 204, FIRST,
           {**owner, **headers, "Content-Range": f"bytes 0-{MIB-1}/{total}"})
    tail = {**headers, "Content-Range": f"bytes {MIB}-{total-1}/{total}"}
    r.call("second session has no local upload", "POST", upload, 404, TAIL, {**other, **tail})
    r.call("owner completes upload", "POST", upload, 201, TAIL, {**owner, **tail})
    r.call("trashed asset detail", "GET", base + ASSETS + "/" + TRASH, 404, headers=owner)


def bounded_zip(r):
    base = r.base("open")
    before = r.fixture.hits.copy()
    r.call("ZIP body limit", "POST", base + BULK, 413, b" " * (512 * 1024 + 1),
           {"Content-Type": "application/json"})
    r.call("ZIP asset count limit", "POST", base + BULK, 400, {"assetIds": [IMAGE] * 10001})
    expect(r.fixture.hits, before)


def local_chunks(r):
    base = r.base("open") + UPLOAD
    share = r.kind + "-open"
    total = 2 * MIB + len(TAIL)
    headers = {"X-Upload-Id": "local-chunks", "X-Upload-Filename": "upload.jpg",
               "X-Upload-Content-Type": "image/jpeg"}
    before = r.fixture.hits[share, ME]
    r.call("authorize first", "POST", base, 204, FIRST,
           {**headers, "Content-Range": f"bytes 0-{MIB-1}/{total}"})
    expect(r.fixture.hits[share, ME] - before, 1)
    r.call("intermediate local", "POST", base, 204, FIRST,
           {**headers, "Content-Range": f"bytes {MIB}-{2*MIB-1}/{total}"})
    expect(r.fixture.hits[share, ME] - before, 1)
    assets_before = r.fixture.hits[share, ASSETS]
    r.fixture.upload_disabled.add(share)
    try:
        r.call("permission denied on completion", "POST", base, 403, TAIL,
               {**headers, "Content-Range": f"bytes {2*MIB}-{total-1}/{total}"})
    finally:
        r.fixture.upload_disabled.remove(share)
    expect(r.fixture.hits[share, ME] - before, 2)
    expect(r.fixture.hits[share, ASSETS], assets_before)
    expect(list(r.spool.iterdir()), [])


def paged_gallery(r):
    base = r.base("paged") + ME
    share = r.kind + "-paged"
    r.call("invalid month", "GET", base + "?month=2024-02-29", 400)
    page = r.call("first page", "GET", base, 200, headers={"X-IPP-Timeline": "monthly"}).json()
    if r.fixture.version == 2:
        expect([a["id"] for a in page["album"]["assets"]], [IMAGE, VIDEO])
        expect(page.get("remainingMonths"), None)
        return
    expect([a["id"] for a in page["album"]["assets"]], [VIDEO])
    expect(page["remainingMonths"], ["2024-01-01", "2023-12-01"])
    expect(r.fixture.hits[share, "/api/timeline/buckets"], 1)
    expect(r.fixture.hits[share, "/api/timeline/bucket"], 1)
    second = r.call("next month", "GET", base + "?month=2024-01-01", 200).json()
    expect((second["linkId"], second["albumId"]), (page["id"], page["album"]["id"]))
    expect([a["id"] for a in second["assets"]], [IMAGE])
    expect(r.fixture.hits[share, "/api/timeline/bucket"], 2)
    expect(r.fixture.hits[share, "/api/timeline/buckets"], 1)
    older = r.call("trash ignored", "GET", base + "?month=2023-12-01", 200).json()
    expect(older["assets"], [])
    full = r.call("legacy list", "GET", base, 200).json()
    expect({a["id"] for a in full["album"]["assets"]}, {IMAGE, VIDEO})


def download(r, share):
    base = r.base(share)
    if share == "busy":
        r.fixture.started_media.clear()
        r.fixture.release_media.clear()
    result = r.call("create", "POST", base + BULK, 200, FILES)
    job = result.json()["jobId"]
    if not re.fullmatch("[0-9a-f]{32}", job):
        raise AssertionError("Unexpected job ID format")
    route = "/api/download/jobs/" + job
    try:
        if share == "busy":
            expect(r.fixture.started_media.wait(2), True)
            reads_before = r.fixture.hits[r.kind + "-" + share, ME]
            r.call("second job", "POST", base + BULK, 429, FILES)
            if not r.legacy_facade:
                expect(r.fixture.hits[r.kind + "-" + share, ME], reads_before)
            r.call("file before ready", "GET", base + route + "/file", 409)
            state = r.call("processing", "GET", base + route, 200, job_id=job).json()
            expect((state["progress"], state["total"], state["status"]), (0, 2, "processing"))
    finally:
        r.fixture.release_media.set()
    r.call("other share status", "GET", r.base("other") + route, 404)
    r.call("other share file", "GET", r.base("other") + route + "/file", 404)
    progress = 0
    for _ in range(120):
        poll = request(r.port, "GET", base + route)
        expect(poll.status, 200)
        state = poll.json()
        expect((state["id"], state["total"]), (job, 2))
        if not progress <= state["progress"] <= 2:
            raise AssertionError("Job progress went backwards or exceeded total")
        progress = state["progress"]
        if state["status"] != "processing":
            break
        time.sleep(.025)
    terminal = "failed" if share == "failed" else "ready"
    expect(state["status"], terminal)
    r.call("terminal", "GET", base + route, 200, job_id=job, terminal=terminal)
    if terminal == "failed":
        expect(bool(state.get("error")), True)
        r.call("failed file", "GET", base + route + "/file", 409)
    else:
        expect(progress, 2)
        got = r.call("archive", "GET", base + route + "/file", 200)
        expect("Winter & sun.zip" in got.headers["content-disposition"], True)
        with zipfile.ZipFile(io.BytesIO(got.body)) as archive:
            expect(archive.namelist(), [FILENAMES[IMAGE], FILENAMES[VIDEO]])
            for asset_id in (IMAGE, VIDEO):
                expect(archive.read(FILENAMES[asset_id]), ORIGINAL[asset_id])
                expect(archive.getinfo(FILENAMES[asset_id]).compress_type, zipfile.ZIP_STORED)
    if share == "retry":
        expect(r.fixture.hits[r.kind + "-retry", f"/api/assets/{IMAGE}/original"], 2)
    for _ in range(25):
        if not list(r.tmp.glob("immich-download-stage-*")):
            break
        time.sleep(.02)
    if list(r.tmp.glob("immich-download-stage-*")):
        raise AssertionError("ZIP staging directory survived completion")


def restricted(r):
    base = r.base("open")
    r.call("hotlink", "GET", base + ME, 403)
    info = r.call("browser listing", "GET", base + ME, 200, headers=FETCH).json()
    expect((info["allowDownload"], info["showMetadata"]), (False, False))
    r.call("original disabled", "GET", base + DETAIL + "/original", 403, headers=FETCH)
    r.call("raw embed", "GET", base + "/raw", 200)
    r.call("zoom allowed", "GET", base + THUMBNAIL + "?size=fullsize", 200, headers=FETCH)
    r.call("chunks disabled", "POST", base + UPLOAD, 404, b"x", FETCH)
    r.call("abort disabled", "DELETE", base + UPLOAD + "/fixture-upload", 404, headers=FETCH)


def preview(r):
    got = r.call("image quality", "GET", r.base("open") + DETAIL + "/original", 200)
    expect(got.body, THUMB["preview"])
    got = r.call("video quality", "GET", r.base("open") + f"/api/assets/{VIDEO}/original", 200)
    expect(got.body, ORIGINAL[VIDEO])
    if not r.legacy_facade:
        expect(got.headers["content-disposition"], "attachment; filename=clip.mp4")


def aliases(r):
    base = r.base("open")
    link = r.call("YAML override", "GET", base + ME, 200).json()
    expect(link["showMetadata"], False)
    expect(link["album"]["id"], ALBUM)
    page = r.call("legacy public URL", "GET", base, 200)
    expect((ORIGIN + base + "/raw").encode() in page.body, True)


def limited(r):
    base = r.base("locked")
    for i, status in enumerate((401, 429)):
        r.call(f"password {i}", "POST", base + ME + "/password", status, {"password": "wrong"})
    for i, status in enumerate((200, 200, 429)):
        r.call(f"listing {i}", "GET", r.base("open") + ME, status)
    r.call("thumbnail quota independent of listings", "GET", r.base("open") + THUMBNAIL, 200)

def transfer_recovery(r):
    if r.fixture.version == 3:
        key = (r.kind + "-short-zip", "/api/timeline/bucket")
        before = r.fixture.hits[key]
        download(r, "short-zip")
        # Creation and file retrieval each recheck only the two selected months.
        expect(r.fixture.hits[key] - before, 4)
    for headers in ({}, {"X-IPP-Timeline": "monthly"}):
        r.call("album failed " + str(len(headers)), "GET", r.base("album-error") + ME,
               502, headers=headers)
    if r.fixture.version == 2:
        r.call("attachment failed", "POST", r.base("attach-error") + ASSETS, 409,
               b"fixture file", FORM)
    path = r.base("transient-upload") + UPLOAD
    total = MIB + len(TAIL)
    headers = {"X-Upload-Id": "retry-tail", "X-Upload-Filename": "upload.jpg",
               "X-Upload-Content-Type": "image/jpeg", "X-Upload-Checksum": CHECKSUM,
               "Content-Range": f"bytes 0-{MIB-1}/{total}"}
    tail = {"X-Upload-Id": "retry-tail", "Content-Range": f"bytes {MIB}-{total-1}/{total}"}
    preflight = r.call("allowed chunk headers", "OPTIONS", path, 200, headers={
        "Origin": ORIGIN, "Access-Control-Request-Method": "POST",
        "Access-Control-Request-Headers": ", ".join(headers),
    })
    expect(preflight.headers.get("access-control-allow-origin"), ORIGIN)
    before = len(r.fixture.uploads)
    r.call("start", "POST", path, 204, FIRST, headers)
    alternate = "/s/slug-transient-upload" if r.prefix == "share" else "/share/key-transient-upload"
    r.call("same link quota", "POST", alternate + UPLOAD, 429, b"x",
           {**headers, "X-Upload-Id": "other-upload", "Content-Range": "bytes 0-0/1"})
    r.call("temporary error", "POST", path, 503, TAIL, tail)
    r.call("retry last chunk", "POST", path, 201, TAIL, tail)
    expect(r.fixture.uploads[before:], [(r.kind + "-transient-upload", FIRST + TAIL, None)])
    expect([entry.name for entry in r.spool.rglob("*") if entry.is_file()], [])


def thumbnail_limit(r):
    before = r.fixture.hits.copy()
    reply = r.call("thumbnail rejected", "GET", r.base("open") + THUMBNAIL, 429)
    expect(reply.headers["retry-after"], "60")
    expect(r.fixture.hits, before)


def security(r):
    base = r.base("open")
    info = r.call("private listing", "GET", base + ME, 200).json()
    expect((info["allowDownload"], info["showMetadata"], info["zoomQuality"]), (False, False, "preview"))
    expect(info["allowPlayback"], False)
    r.call("hidden metadata original", "GET", base + DETAIL + "/original", 403)
    r.call("hidden metadata ZIP", "POST", base + BULK, 403, FILES)
    r.call("hidden metadata zoom", "GET", base + THUMBNAIL + "?size=fullsize", 403)
    r.call("hidden metadata video", "GET", base + f"/api/assets/{VIDEO}/video/playback", 403)
    expect(r.call("preview embed", "GET", r.base("single") + "/raw", 200).body, THUMB["preview"])
    r.call("invalid upload signature", "POST", base + ASSETS, 415, b"wrong type", FORM)
    preview = r.call("limited public cache", "GET", base + THUMBNAIL, 200)
    age = int(preview.headers["cache-control"].removeprefix("public, max-age="))
    expect(0 < age <= 10, True)

    base = r.base("locked")
    login = r.call("short session", "POST", base + ME + "/password", 200, {"password": PASSWORD})
    cookie = SimpleCookie(login.headers["set-cookie"])["immich-share-session"]
    expect(cookie["max-age"], "45")
    headers = {"Cookie": f"{cookie.key}={cookie.value}"}
    key = r.kind + "-locked", ME
    for index in range(2):
        before = r.fixture.hits[key]
        thumb = r.call(f"revalidate {index}", "GET", base + THUMBNAIL, 200, headers=headers)
        expect("no-store" in thumb.headers["cache-control"], True)
        expect(r.fixture.hits[key] > before, True)

    before = r.fixture.hits[key]
    writes = len(r.fixture.uploads)
    with closing(http.client.HTTPConnection("127.0.0.1", r.port, timeout=5)) as conn:
        conn.putrequest("POST", base + ASSETS)
        conn.putheader("Cookie", headers["Cookie"])
        conn.putheader("Content-Type", "image/gif")
        conn.putheader("Content-Length", "6")
        conn.endheaders(b"GIF")
        for _ in range(200):
            if r.fixture.hits[key] > before:
                break
            time.sleep(.01)
        expect(r.fixture.hits[key] > before, True)
        r.call("confirm while uploading", "GET", base + ME + "?accessOnly=1", 200, headers=headers)
        r.fixture.link_expiry[key[0]] = "2020-01-01T00:00:00Z"
        try:
            conn.send(b"89a")
            expect(conn.getresponse().status, 410)
        finally:
            del r.fixture.link_expiry[key[0]]
    expect(len(r.fixture.uploads), writes)
    r.call("expired session after renewal", "GET", base + ME + "?accessOnly=1", 401, headers=headers)
