"""Check the Go command line, repository YAML profiles and structured HTTP logs."""
import csv
import json
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, "/cases")
from runtime import comparable, request

writer = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
writer.writerow(("case", "go", "rust", "comparison"))
binaries = ("/binaries/go", "/binaries/rust")
for args, code in ((["-h"], 0), (["--help"], 0), (["--unknown"], 2), (["--config"], 2)):
    help_text = []
    for binary in binaries:
        proc = subprocess.run([binary, *args], capture_output=True, timeout=5)
        assert proc.returncode == code and not proc.stdout, (binary, args, proc.returncode)
        help_text.append(proc.stderr.replace(binary.encode(), b"<program>"))
    assert help_text[0] == help_text[1], args
    writer.writerow((" ".join(args), code, code, "equal"))

for profile in sorted(Path("/profiles").glob("*.yaml")):
    observed = []
    for binary in binaries:
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work)
            (folder / "index.html").write_text("<html><head></head><body></body></html>")
            with socket.socket() as sock:
                sock.bind(("127.0.0.1", 0))
                port = sock.getsockname()[1]
            env = {"HOME": work, "TMPDIR": work, "PORT": str(port), "IMMICH_URL": "http://127.0.0.1:1",
                   "IPP_SECURITY_UPLOAD_SPOOL_DIR": str(folder / "spool")}
            with (folder / "log").open("w+") as log:
                proc = subprocess.Popen([binary, "-config=" + str(profile), "--web-dir", work],
                                        env=env, cwd=work, stdout=log, stderr=subprocess.STDOUT)
                try:
                    for _ in range(100):
                        try:
                            reply = request(port, "GET", "/?key=private-fixture&sort=asc",
                                            headers={"User-Agent": "ParityViewer"})
                            break
                        except OSError:
                            if proc.poll() is not None:
                                raise RuntimeError(f"{binary} exited {proc.returncode}")
                            time.sleep(.05)
                    else:
                        raise AssertionError(f"{profile.name} did not start")
                    assert reply.status == 200 and b"ipp-" in reply.body
                    observed.append(comparable(reply, "GET"))
                    for _ in range(40):
                        log.seek(0)
                        rows = [json.loads(line) for line in log if line.startswith("{")]
                        records = [r for r in rows if r.get("msg") == "request"]
                        if records:
                            break
                        time.sleep(.025)
                    row = records[-1]
                    assert row["status"] == 200 and row["bytes"] == len(reply.body)
                    assert row["user_agent"] == "ParityViewer" and "private-fixture" not in str(row)
                    assert "sort=asc" in row["query"] and row["remote_addr"].startswith("127.0.0.1")
                finally:
                    proc.terminate()
                    proc.wait(5)
    assert observed[0] == observed[1], profile.name
    writer.writerow((profile.name, 200, 200, "equal"))
