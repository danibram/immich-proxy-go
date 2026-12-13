import hashlib
import json
import threading
from collections import Counter
from email import policy
from email.parser import BytesParser
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlsplit

IMAGE, VIDEO, TRASH, ALBUM = [f"00000000-0000-4000-8000-{i:012}" for i in range(1, 5)]
ORIGINAL = {IMAGE: b"fixture original image", VIDEO: b"fixture original video"}
FILENAMES = {IMAGE: "portrait.jpg", VIDEO: "clip.mp4"}
THUMB = {s: f"fixture image {s}".encode() for s in ("thumbnail", "preview", "fullsize")}
PASSWORD = "fixture-password"
ORIGIN = "http://127.0.0.1:19876"
DUPLICATE_BYTES = b"existing fixture file"
DUP = hashlib.sha1(DUPLICATE_BYTES).hexdigest()
MIB = 1024 * 1024
FIRST = b"x" * MIB
TAIL = b"end"
CHECKSUM = hashlib.sha1(FIRST + TAIL).hexdigest()


def asset(asset_id):
    return {"id": asset_id, "type": "VIDEO" if asset_id == VIDEO else "IMAGE",
            "originalFileName": FILENAMES.get(asset_id, "trash.jpg"), "isTrashed": asset_id == TRASH,
            "originalPath": "fixture-internal", "fileCreatedAt": "2024-01-01T23:00:00Z",
            "exifInfo": {"model": "Fixture camera", "latitude": 51.0, "longitude": 3.0}}


def album(version):
    result = {"id": ALBUM, "albumName": "Winter & sun", "description": "Afternoon",
              "assetCount": 3, "albumThumbnailAssetId": IMAGE, "owner": {"name": "fixture-internal"}}
    if version == 2:
        result["assets"] = [asset(i) for i in (IMAGE, VIDEO, TRASH)]
    return result


def link_details(f, value, share):
    link = {"id": "test-link", "key": value, "type": "ALBUM", "album": album(f.version),
            "allowUpload": share != "readonly" and value not in f.upload_disabled, "allowDownload": share != "view",
            "showMetadata": share != "view", "token": "fixture-internal"}
    if share == "expired":
        link["expiresAt"] = "2020-01-01T00:00:00Z"
    if value in f.link_expiry:
        link["expiresAt"] = f.link_expiry[value]
    if share == "single":
        link.update(type="INDIVIDUAL", assets=[asset(IMAGE)])
        del link["album"]
    if share in {"null-entries", "null-assets", "empty-assets"}:
        assets = {"null-entries": [None, {}, asset(IMAGE)], "null-assets": None, "empty-assets": []}
        link.update(type="INDIVIDUAL", assets=assets[share])
        del link["album"]
    return link


class Fixture(ThreadingHTTPServer):
    def __init__(self, version, header_only=False):
        self.header_only = header_only
        super().__init__(("127.0.0.1", 0), Handler)
        self.version = version
        self.hits = Counter()
        self.uploads = []
        self.public_links = set()
        self.link_expiry = {}
        self.login_failure = {}
        self.denied_media = set()
        self.upload_disabled = set()
        self.errors = []
        self.lock = threading.Lock()
        self.started_media = threading.Event()
        self.release_media = threading.Event()


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def send(self, code, payload, kind="application/json", headers=None):
        data = payload if isinstance(payload, bytes) else json.dumps(payload).encode()
        self.send_response(code)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(data)))
        for k, v in (headers or {}).items():
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(data)

    def body(self):
        if self.headers.get("Transfer-Encoding", "").lower() == "chunked":
            data = bytearray()
            while True:
                size = int(self.rfile.readline().strip(), 16)
                if size == 0:
                    self.rfile.readline()
                    return bytes(data)
                data.extend(self.rfile.read(size))
                self.rfile.read(2)
        return self.rfile.read(int(self.headers.get("Content-Length", 0)))

    def dispatch(self):
        try:
            self.respond()
        except (BrokenPipeError, ConnectionResetError):
            return
        except Exception as exc:
            self.server.errors.append(str(exc))
            self.send(500, {"message": str(exc)})

    do_GET = do_POST = do_PUT = dispatch

    def respond(self):
        f = self.server
        path = urlsplit(self.path)
        q = dict((k, v[0]) for k, v in parse_qs(path.query).items())
        kind = "slug" if "slug" in q else "key"
        value = q.get(kind, "")
        prefix, _, share = value.partition("-")
        if prefix != kind or self.headers.get(f"x-immich-share-{kind}") != value:
            raise ValueError(f"{path.path} did not receive matching share query and header")
        password = self.headers.get("x-immich-share-password", "")
        if f.header_only and "password" in q:
            raise ValueError("Unexpected password in request URL")
        if not f.header_only and password != q.get("password", ""):
            raise ValueError("Password query and header differ")
        path = path.path
        with f.lock:
            f.hits[value, path] += 1
            count = f.hits[value, path]
        locked = share == "locked" and value not in f.public_links
        if path == "/api/shared-links/login" and self.command == "POST":
            supplied = json.loads(self.body())["password"]
            if f.version == 2:
                return self.send(404, {})
            if value in f.login_failure:
                status = f.login_failure[value]
                return self.send(status, {"message": "Fixture login failure"})
            if not locked:
                return self.send(400, {"message": "Shared link is not password protected"})
            if supplied != PASSWORD:
                return self.send(401, {})
            return self.send(201, link_details(f, value, share),
                             headers={"Set-Cookie": "immich_shared_link_token=test-token"})
        if locked:
            authorized = (password == PASSWORD if f.version == 2 or f.login_failure.get(value) == 400 else
                          self.headers.get("Cookie") == "immich_shared_link_token=test-token")
            if not authorized:
                return self.send(401, {"message": "Password required"})
        elif password and f.version == 2:
            return self.send(400, {"message": "Shared link is not password protected"})
        if path == "/api/shared-links/me":
            if share == "gone":
                return self.send(410, {})
            if share == "missing" or (share == "revoked" and count > 1):
                return self.send(404, {})
            if share == "error" or (share == "recover" and count == 1):
                return self.send(503, {})
            return self.send(200, link_details(f, value, share))
        if path == f"/api/albums/{ALBUM}" and self.command == "GET":
            if share == "album-error":
                return self.send(503, {})
            return self.send(200, album(f.version))
        if path == f"/api/albums/{ALBUM}/assets" and self.command == "PUT":
            if json.loads(self.body()) != {"ids": [IMAGE]}:
                raise ValueError("Unexpected album addition")
            if share == "attach-error":
                return self.send(503, {})
            return self.send(200, [])
        if path.startswith("/api/timeline/") and q.get("albumId") == ALBUM and f.version == 3:
            if share in ("paged", "short-zip"):
                months = {"2024-02-01": VIDEO, "2024-01-01": IMAGE, "2023-12-01": TRASH}
                if path.endswith("/buckets"):
                    return self.send(200, [{"timeBucket": m, "count": 1} for m in reversed(months)])
                month = q.get("timeBucket")
                if month not in months:
                    return self.send(404, {})
                return self.send(200, {"id": [months[month]], "isImage": [month != "2024-02-01"],
                                       "isTrashed": [month == "2023-12-01"]})
            bucket = "2024-01-01"
            if share == "null-buckets":
                if path.endswith("/buckets"):
                    return self.send(200, [None, {"timeBucket": None}])
                if path.endswith("/bucket") and "timeBucket=" in self.path:
                    return self.send(200, {"id": [IMAGE], "isImage": [True]})
            if path.endswith("/buckets"):
                return self.send(200, [{"timeBucket": bucket, "count": 3}])
            if path.endswith("/bucket") and q.get("timeBucket") == bucket:
                return self.send(200, {"id": [IMAGE, VIDEO, TRASH], "isImage": [True, False, True],
                                       "isTrashed": [False, False, True], "duration": [0, 3250],
                                       "localOffsetHours": [2], "ratio": [1.5],
                                       "fileCreatedAt": ["2024-01-01T23:00:00"]})
        if path == "/api/assets" and self.command == "POST":
            data = self.body()
            kind = self.headers.get("Content-Type", "")
            checksum = self.headers.get("x-immich-checksum")
            if kind.startswith("multipart/form-data"):
                envelope = BytesParser(policy=policy.default).parsebytes(
                    f"Content-Type: {kind}\r\n\r\n".encode() + data)
                fields = {p.get_param("name", header="content-disposition"): p for p in envelope.iter_parts()}
                part = fields["assetData"]
                data = part.get_payload(decode=True)
                if data == FIRST + TAIL:
                    if part.get_filename() != "upload.jpg" or part.get_content_type() != "image/jpeg":
                        raise ValueError("Chunked forward lost file metadata")
                    if fields["deviceId"].get_payload() != "web":
                        raise ValueError("Chunked forward lost device metadata")
            if share == "transient-upload" and count == 1:
                return self.send(503, {})
            if data == DUPLICATE_BYTES:
                return self.send(200, {"id": IMAGE, "status": "duplicate"})
            f.uploads.append((value, data, checksum))
            return self.send(201, {"id": IMAGE, "status": "created"})
        if path.startswith("/api/assets/"):
            _, _, _, asset_id, *rest = path.split("/")
            if asset_id == TRASH and not rest:
                return self.send(200, asset(TRASH))
            if asset_id not in ORIGINAL:
                return self.send(404, {"message": "Unknown fixture asset"})
            if not rest:
                return self.send(200, asset(asset_id))
            if rest == ["thumbnail"]:
                if value in f.denied_media:
                    return self.send(401, {"message": "Media unavailable"})
                size = q.get("size", "thumbnail")
                return self.send(200, THUMB[size], "image/webp" if size == "thumbnail" else "image/jpeg")
            if rest == ["original"]:
                if share == "retry" and asset_id == IMAGE and count == 1:
                    return self.send(503, {})
                if share == "failed" and asset_id == IMAGE:
                    return self.send(404, {})
                if share == "busy":
                    f.started_media.set()
                    if not f.release_media.wait(8):
                        raise ValueError("ZIP scenario did not release its fixture")
                return self.send(200, ORIGINAL[asset_id], "image/jpeg" if asset_id == IMAGE else "video/mp4",
                                 {"Content-Disposition": f'inline; filename="{FILENAMES[asset_id]}"'})
            if rest == ["video", "playback"] and asset_id == VIDEO:
                video = ORIGINAL[VIDEO]
                if self.headers.get("Range") == "bytes=1-3":
                    return self.send(206, video[1:4], "video/mp4",
                                     {"Content-Range": f"bytes 1-3/{len(video)}", "Accept-Ranges": "bytes"})
                return self.send(200, video, "video/mp4")
        raise ValueError(f"Unexpected fixture request {self.command} {path}")
