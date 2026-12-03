#!/usr/bin/env bash
set -euo pipefail

go_image=${1:?Pass the Go image tag}
rust_image=${2:?Pass the Rust image tag}
out=${3:?Pass the results directory}
root=$(cd "$(dirname "$0")/../.." && pwd)
mkdir -p "$out"
out=$(cd "$out" && pwd)
work=$(mktemp -d)
container=
cleanup() {
  if [[ -n "$container" ]]; then docker rm "$container" >/dev/null; fi
  rm -rf "$work"
}
trap cleanup EXIT
for backend in go rust; do
  image=$go_image
  if [[ $backend == rust ]]; then image=$rust_image; fi
  container=$(docker create "$image")
  docker cp "$container:/app/immich-proxy" "$work/$backend"
  docker rm "$container" >/dev/null
  container=
  docker run --rm --network none --entrypoint sh "$image" -c \
    'cd /app/web/dist && find . -type f -exec sha256sum {} + | sort -k 2' > "$out/$backend-web.sha256"
done
diff -u "$out/go-web.sha256" "$out/rust-web.sha256"
docker run --rm --network none -e PYTHONDONTWRITEBYTECODE=1 \
  -v "$work:/binaries:ro" -v "$root/e2e/parity:/cases:ro" -v "$root/config/profiles:/profiles:ro" \
  -v "$root/scripts/parity/cli.py:/cli.py:ro" python:3.13-alpine python /cli.py >"$out/cli.tsv"
docker run --rm --network none -e PYTHONDONTWRITEBYTECODE=1 \
  -v "$work:/binaries:ro" -v "$root/e2e/parity:/cases:ro" -v "$out:/results" \
  python:3.13-alpine python /cases/run.py --go /binaries/go --rust /binaries/rust --matrix /results/http.tsv
python3 "$root/scripts/parity/route-report.py" "$out/http.tsv" >"$out/routes.tsv"
if [[ ${IPP_PARITY_ZIP_EXPIRY:-false} == true ]]; then
  docker run --rm --network none -e PYTHONDONTWRITEBYTECODE=1 \
    -v "$work:/binaries:ro" -v "$root/e2e/parity:/cases:ro" \
    python:3.13-alpine python /cases/zip_expiry.py >"$out/zip-expiry.tsv"
fi
