#!/usr/bin/env bash
set -euo pipefail
export COMPOSE_DISABLE_ENV_FILE=1

project=${1:?Pass the isolated Go E2E project name}
runtime=${2:?Pass the absolute fixture directory}
rust_image=${3:?Pass the Rust image tag}
root=$(cd "$(dirname "$0")/../.." && pwd)
go_container=$(docker compose -p "$project" -f "$root/e2e/docker-compose.e2e.yml" ps -q proxy)
test -n "$go_container"
network=$(docker inspect -f '{{range $name, $network := .NetworkSettings.Networks}}{{$name}}{{end}}' "$go_container")
test "$network" = "${project}_default"
options=$(mktemp)
assets=$(mktemp)
peer=
cleanup() {
  if [[ -n "$peer" ]]; then docker rm -f "$peer" > /dev/null; fi
  rm -f "$options" "$assets"
}
trap cleanup EXIT
docker inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "$go_container" |
  awk '/^(IMMICH_URL|PUBLIC_BASE_URL|IPP_[A-Z_]+)=/' >"$options"
grep -Fxq 'IMMICH_URL=http://immich-server:2283' "$options"
docker exec "$go_container" sh -c 'cd /app/web/dist && find assets -type f | sort' >"$assets"
peer=$(docker run --detach --rm --network "$network" --network-alias peer-rust --env-file "$options" "$rust_image")
docker run --rm --network "$network" --env-file "$runtime/seed.env" \
  -v "$assets:/assets.txt:ro" -v "$root/scripts/parity/real-share.py:/check.py:ro" python:3.13-alpine python /check.py
