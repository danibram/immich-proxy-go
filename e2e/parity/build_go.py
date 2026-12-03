"""Build the current Go router with a loopback listener for parity tests."""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("out", type=Path)
args = parser.parse_args()
proxy = Path(__file__).resolve().parents[2] / "proxy"
main = proxy / "cmd/server/main.go"
source = main.read_text()
original = 'addr := fmt.Sprintf(":%d", cfg.Proxy.Port)'
if source.count(original) != 1:
    raise SystemExit("Check the Go listener before building the loopback binary")
with tempfile.TemporaryDirectory() as tmp:
    modified = Path(tmp) / "main.go"
    modified.write_text(source.replace(original, original.replace('":%d"', '"127.0.0.1:%d"')))
    overlay = Path(tmp) / "overlay.json"
    overlay.write_text(json.dumps({"Replace": {str(main): str(modified)}}))
    subprocess.run(["go", "build", "-mod=readonly", f"-overlay={overlay}", "-o",
                    str(args.out.resolve()), "./cmd/server"], cwd=proxy, check=True)
