#!/usr/bin/env bash
set -euo pipefail
network=${1:?Pass the seeded Docker network}
seed=${2:?Pass its absolute seed.env path}
candidate=${3:?Pass the candidate image tag}
baseline=${4:-ghcr.io/danibram/immich-proxy-go:1.20.0}
logging=(--log-driver "${IPP_PERF_LOG_DRIVER:-none}")
if [[ ${IPP_PERF_LOG_DRIVER:-} == local ]]; then
  logging+=(--log-opt max-size=10m --log-opt max-file=3)
fi
root=$(cd "$(dirname "$0")" && pwd)
scratch=$(mktemp -d)
subject=
cleanup() {
  if [[ -n "$subject" ]]; then docker rm -f "$subject" >/dev/null; fi
  rm -rf "$scratch"
}
trap cleanup EXIT
driver() {
  docker run --rm --network "$network" --env-file "$seed" \
    -v "$root/gallery.py:/gallery.py:ro" -v "$scratch:/work" \
    python:3.13-alpine python /gallery.py "$1"
}
counters() {
  docker exec "$subject" sh -ec 'awk "{print \$14+\$15}" /proc/1/stat; awk "/^VmHWM:/{print \$2}" /proc/1/status'
}
ticks=$(docker run --rm --network none python:3.13-alpine python -c 'import os; print(os.sysconf("SC_CLK_TCK"))')
printf 'round\tbackend\tvisits\tvisits_per_s\tp50_ms\tp95_ms\tcpu_ms_per_visit\tpeak_rss_mib\n'
orders=("baseline candidate" "candidate baseline" "baseline candidate" "candidate baseline")
round=0
for sequence in "${orders[@]}"; do
  round=$((round + 1))
  read -ra order <<< "$sequence"
  for backend in "${order[@]}"; do
    image=$baseline
    if [[ "$backend" == candidate ]]; then image=$candidate; fi
    subject=$(docker run -d --rm --no-healthcheck "${logging[@]}" --network "$network" --network-alias subject \
      --cpus=2 --cpuset-cpus=0,1 --memory=4g --memory-swap=4g -e IMMICH_URL=http://immich-server:2283 \
      -e IPP_COOKIE_SECRET=perf-local-only -e IPP_SECURITY_RATE_LIMIT=5000 "$image")
    for attempt in {1..30}; do
      if docker exec "$subject" wget -qO /dev/null http://127.0.0.1:3000/healthcheck; then break; fi
      sleep 0.2
    done
    driver warm
    before=$(counters | sed -n '1p')
    measured=$(driver measure)
    read -r visits rate p50 p95 <<< "$measured"
    after=$(counters)
    cpu=$(awk -v start="$before" -v hz="$ticks" -v n="$visits" 'NR==1 {printf "%.3f", ($1-start)*1000/hz/n}' <<< "$after")
    rss=$(awk 'NR==2 {printf "%.2f", $1/1024}' <<< "$after")
    printf '%s\t%s\t%s\t%s\t%s\n' "$round" "$backend" "$measured" "$cpu" "$rss"
    docker rm -f "$subject" >/dev/null
    subject=
  done
done
