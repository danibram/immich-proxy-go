"""Build a local copy of the Rust server that binds to loopback."""
import argparse
import hashlib
from pathlib import Path
import shutil
import subprocess
import tempfile

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("out", type=Path)
parser.add_argument("--target-dir", type=Path, help="Reuse a separate parity build directory")
args = parser.parse_args()
crate = Path(__file__).resolve().parents[2] / "proxy-rs"
with tempfile.TemporaryDirectory() as directory:
    work = Path(directory)
    for name in ("Cargo.toml", "Cargo.lock"):
        shutil.copyfile(crate / name, work / name)
    shutil.copytree(crate / "src", work / "src")
    fingerprint = hashlib.sha256()
    for path in sorted(work.rglob("*")):
        if path.is_file():
            fingerprint.update(str(path.relative_to(work)).encode() + b"\0")
            fingerprint.update(hashlib.sha256(path.read_bytes()).digest())
    print(f"Rust source SHA-256 {fingerprint.hexdigest()}", flush=True)
    server = work / "src/server.rs"
    source = server.read_text()
    listener = 'TcpListener::bind(("0.0.0.0", port))'
    if source.count(listener) != 1:
        raise SystemExit("Check the Rust listener before building the loopback binary")
    server.write_text(source.replace(listener, listener.replace("0.0.0.0", "127.0.0.1")))
    target = args.target_dir.resolve() if args.target_dir else work / "target"
    if target.is_relative_to(crate):
        raise SystemExit("Use a separate target directory for parity builds")
    subprocess.run(["cargo", "build", "--locked", "--offline", "--target-dir", str(target)],
                   cwd=work, check=True)
    shutil.copy2(target / "debug/immich-public-proxy", args.out)
