import contextlib
from dataclasses import dataclass
from email.utils import parsedate_to_datetime
import http.client
import json
import os
from pathlib import Path
import re
import socket
import subprocess
import threading
import time

from fixture import Fixture, ORIGIN

HEADERS = set("""accept-ranges allow cache-control content-disposition content-encoding content-length
content-range content-security-policy content-type etag expires last-modified location permissions-policy
pragma referrer-policy retry-after set-cookie strict-transport-security vary x-content-type-options
x-frame-options x-robots-tag x-xss-protection""".split())


@dataclass
class Reply:
    status: int
    headers: dict
    body: bytes

    def json(self):
        return json.loads(self.body)


def request(port, method, path, body=None, headers=None):
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    headers = dict(headers or {})
    if isinstance(body, dict):
        headers["Content-Type"] = "application/json"
        body = json.dumps(body).encode()
    try:
        connection.request(method, path, body, headers)
        response = connection.getresponse()
        selected = {}
        for key, value in response.getheaders():
            key = key.lower()
            if key in HEADERS or key.startswith("access-control-"):
                selected[key] = ", ".join(filter(None, [selected.get(key), value]))
        return Reply(response.status, selected, response.read())
    finally:
        connection.close()


def comparable(reply, method, job_id=None, terminal=None):
    h = reply.headers.copy()
    body = reply.body
    if "set-cookie" in h:
        h["set-cookie"] = re.sub(r"^immich-share-(?:password|session)=[^;]+",
                                 "share-session=<session>", h["set-cookie"])
    if "last-modified" in h:
        parsedate_to_datetime(h["last-modified"])
        if h.get("content-type") == "application/zip":
            h["last-modified"] = "<zip creation time>"
    for key in ("vary", "allow", "access-control-allow-headers", "access-control-expose-headers",
                "access-control-allow-methods"):
        if key in h:
            h[key] = sorted({v.strip().lower() for v in h[key].split(",")})
    if method != "HEAD" and "content-length" in h and int(h["content-length"]) != len(body):
        raise AssertionError("Wrong Content-Length")
    if body and h.get("content-type", "").startswith("application/json"):
        body = reply.json()
        h.pop("content-length", None)
        if "jobId" in body:
            body = {**body, "jobId": "<job>"}
        if job_id and body.get("id") == job_id:
            body["id"] = "<job>"
        if terminal == "failed" and body.get("status") == terminal:
            body["progress"] = "<validated final count>"
    if h.get("content-type") == "application/zip":
        import io
        import zipfile
        with zipfile.ZipFile(io.BytesIO(body)) as archive:
            body = [(i.filename, i.compress_type, archive.read(i)) for i in archive.infolist()]
        h.pop("content-length", None)
    return reply.status, h, body


@contextlib.contextmanager
def serve(binary, work, version, profile="open"):
    work.mkdir()
    hardened = profile == "security"
    fixture = Fixture(version, header_only=hardened)
    thread = threading.Thread(target=fixture.serve_forever, daemon=True)
    thread.start()
    try:
        web = work / "web"
        (web / "assets").mkdir(parents=True)
        for name, data in {"index.html": b"<html><head></head><body>Fixture</body></html>",
                           "assets/demo.js": b"export const fixture = 1;\n",
                           "favicon.svg": b"<svg/>", "favicon.ico": b"fixture-icon"}.items():
            file = web / name
            file.write_bytes(data)
            os.utime(file, (1704067200, 1704067200))
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        spool = work / "spool"
        restricted = profile == "restricted"
        aliases = profile == "aliases"
        config = work / "config.yaml"
        config.write_text(f"""immich:
  url: http://127.0.0.1:{0 if aliases else fixture.server_port}
proxy:
  port: {0 if aliases else port}
  public_url: {"http://127.0.0.1:0" if aliases else ORIGIN}
options:
  share_media_cache_ttl: 123
  protected_media_cache_ttl: 45
  max_zoom_quality: fullsize
  allow_download: {str(not restricted).lower()}
  show_metadata: {str(not restricted and not hardened).lower()}
  require_metadata_for_files: {str(hardened).lower()}
  max_download_quality: {"preview" if profile == "preview" else "original"}
security:
  cookie_secret: local-fixture-secret
  force_secure_cookies: true
  session_ttl_seconds: {45 if hardened else 86400}
  legacy_password_query: {str(not hardened).lower()}
  validate_upload_content: {str(hardened).lower()}
  media_grant_ttl_seconds: {10 if hardened else 300}
  protected_media_grant_ttl_seconds: {0 if hardened else 300}
  enable_hsts: true
  hotlink_protection: {str(restricted).lower()}
  chunked_upload_enabled: {str(not restricted).lower()}
  max_upload_size: 1
  upload_chunk_size: 1
  max_chunked_upload_size: 4
  max_upload_sessions: 2
  max_upload_sessions_per_share: 1
  max_concurrent_download_jobs: 1
  upload_spool_dir: "{spool}"
  rate_limit: {2 if profile == "limited" else 1000}
  # The open profile runs hundreds of independent cases against one fast local origin.
  upstream_requests_per_second: {2000 if profile == "open" else 256}
  thumbnail_rate_limit: {1 if profile == "limited" else 1800}
  password_rate_limit: {1 if profile == "limited" else 100}
""")
        tmp = work / "tmp"
        tmp.mkdir()
        env = {"PATH": os.defpath, "HOME": str(work), "TMPDIR": str(tmp)}
        if aliases:
            env.update(IMMICH_URL=f"http://127.0.0.1:{fixture.server_port}", IPP_PORT=str(port),
                       PUBLIC_BASE_URL=ORIGIN, IPP_OPTIONS_SHOW_METADATA="false")
        with (work / "log").open("w+") as log:
            proc = subprocess.Popen([binary, "--config", str(config), "--web-dir", str(web)],
                                    cwd=work, env=env,
                                    stdout=log, stderr=subprocess.STDOUT)
            try:
                for _ in range(150):
                    if proc.poll() is not None:
                        log.seek(0)
                        raise RuntimeError(f"Proxy exited {proc.returncode}: {log.read()[-1500:]}")
                    try:
                        if request(port, "GET", "/healthcheck").status == 200:
                            break
                    except OSError:
                        pass
                    time.sleep(.04)
                else:
                    raise RuntimeError("Proxy did not answer its healthcheck")
                yield port, fixture, spool, tmp
            finally:
                fixture.release_media.set()
                proc.terminate()
                try:
                    proc.wait(3)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()
    finally:
        fixture.shutdown()
        thread.join()
        fixture.server_close()
