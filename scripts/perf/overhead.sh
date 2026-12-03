#!/usr/bin/env bash
set -euo pipefail
network=${1:?Pass the seeded network}
seed=${2:?Pass the absolute seed.env from both E2E seed scripts}
candidate=${3:?Pass the candidate image tag}
baseline=${4:-ghcr.io/danibram/immich-proxy-go:1.20.0}
root=$(cd "$(dirname "$0")" && pwd)
subjects=()
cleanup() {
  for id in "${subjects[@]}"; do docker rm -f "$id" >/dev/null; done
}
trap cleanup EXIT
for peer in before after; do
  image=$baseline
  if [[ "$peer" == after ]]; then image=$candidate; fi
  subjects+=("$(docker run -d --rm --no-healthcheck --log-driver local --log-opt max-size=10m --log-opt max-file=3 \
    --cpus=2 --cpuset-cpus=0,1 --memory=4g --memory-swap=4g --network "$network" --network-alias "$peer" \
    -e IMMICH_URL=http://immich-server:2283 -e IPP_COOKIE_SECRET=perf-local-only -e IPP_SECURITY_RATE_LIMIT=5000 "$image")")
done
printf 'round\tcase\tpeer\tchecks\tbytes\tp50_ms\tp95_ms\tcpu_ms_per_req\n'
orders=("immich-server before after" "before after immich-server" "after immich-server before"
        "after before immich-server" "before immich-server after" "immich-server after before")
round=0
for sequence in "${orders[@]}"; do
  round=$((round + 1))
  for scenario in thumbnail video album; do
    for peer in $sequence; do
      options=(--network "$network" --env-file "$seed")
      case $peer in
        before) options+=(--pid "container:${subjects[0]}");;
        after) options+=(--pid "container:${subjects[1]}");;
      esac
      result=$(docker run --rm "${options[@]}" \
        -v "$root/overhead.py:/bench.py:ro" python:3.13-alpine python /bench.py "$scenario" "$peer")
      printf '%s\t%s\t%s\t%s\n' "$round" "$scenario" "$peer" "$result"
    done
  done
done
