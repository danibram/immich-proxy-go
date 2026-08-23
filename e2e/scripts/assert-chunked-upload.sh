#!/usr/bin/env bash
set -Eeuo pipefail

# Chunked-upload e2e: prove WHY the feature exists and that it works end to end.
#
# The reverse proxy in front (caddy-chunked) caps request bodies at 2 MB, the
# stand-in for Cloudflare's free 100 MB edge limit. A file larger than the cap:
#   1. fails as one POST /assets  -> the proxy layer (Caddy) answers 413,
#   2. succeeds chunked           -> each piece is under the cap, the proxy
#      reassembles it and forwards it to Immich.
# Then the asset is downloaded back through the share and its SHA-1 is compared
# to the fixture's, proving it landed byte-for-byte with the declared checksum.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=lib.sh
source "${SCRIPT_DIR}/lib.sh"

BASE_URL="${BASE_URL:?BASE_URL is required}"
SEED_FILE="${SEED_FILE:-/runtime/seed.env}"
# Must match the proxy's IPP_SECURITY_UPLOAD_CHUNK_SIZE (1 MB) for this pass.
CHUNK_BYTES="${CHUNK_BYTES:-1048576}"
# Must be below the fixture size and match caddy-chunked's request_body max_size.
CADDY_MAX_BYTES="${CADDY_MAX_BYTES:-2097152}"

log() { printf '[chunked-e2e] %s\n' "$*"; }
die() { printf '[chunked-e2e][error] %s\n' "$*" >&2; exit 1; }

[[ -f "${SEED_FILE}" ]] || die "missing seed file ${SEED_FILE}"
# shellcheck disable=SC1090
source "${SEED_FILE}"

# The override-on share is created with allowUpload=true by the seed step.
SHARE_KEY="${OVERRIDE_ON_SHARE_KEY:?OVERRIDE_ON_SHARE_KEY missing from seed}"

wait_for_proxy() {
  log "waiting for ${BASE_URL}/healthcheck"
  local attempt=0
  until curl -sS -f "${BASE_URL}/healthcheck" >/dev/null 2>&1; do
    attempt=$((attempt + 1))
    (( attempt >= 60 )) && die "reverse proxy did not become ready"
    sleep 2
  done
}

FIXTURE="/tmp/chunked-fixture.png"

generate_fixture() {
  # Full-frame noise as a lossless PNG barely compresses, so it is reliably a
  # few MB, above the 2 MB Caddy cap and needing several 1 MB chunks. A flat
  # test pattern would compress well below the cap.
  ffmpeg -y -hide_banner -loglevel error \
    -f lavfi -i "color=c=gray:s=1200x1200:duration=1" \
    -vf "format=rgb24,noise=alls=100:allf=u" \
    -frames:v 1 "${FIXTURE}"
  FIXTURE_SIZE="$(stat -c %s "${FIXTURE}")"
  FIXTURE_SHA1="$(sha1sum "${FIXTURE}" | awk '{print $1}')"
  log "fixture ${FIXTURE_SIZE} bytes, sha1 ${FIXTURE_SHA1}"
  (( FIXTURE_SIZE > CADDY_MAX_BYTES )) || die "fixture must exceed the Caddy cap (${CADDY_MAX_BYTES}); got ${FIXTURE_SIZE}"
  (( FIXTURE_SIZE > CHUNK_BYTES )) || die "fixture must need more than one chunk"
}

assert_single_shot_rejected() {
  local now_iso status
  now_iso="$(date -u +"%Y-%m-%dT%H:%M:%SZ")"
  status="$(curl -sS -o /tmp/single.out -w '%{http_code}' -X POST \
    -F "assetData=@${FIXTURE};type=image/png;filename=chunked-e2e.png" \
    -F "deviceId=e2e-chunked" \
    -F "deviceAssetId=e2e-chunked-single-$(date -u +%s)" \
    -F "fileCreatedAt=${now_iso}" \
    -F "fileModifiedAt=${now_iso}" \
    "${BASE_URL}/share/${SHARE_KEY}/api/assets")"
  # Caddy returns 413 (Payload Too Large) once the body passes max_size.
  if [[ "${status}" != "413" ]]; then
    cat /tmp/single.out >&2 || true
    die "single-shot upload of a ${FIXTURE_SIZE}-byte file should be rejected by the body cap, got ${status}"
  fi
  log "single-shot POST /assets rejected with 413 (reproduces the CDN body cap)"
}

upload_chunked() {
  local upload_id="up-e2e-$(date -u +%s)-$RANDOM"
  local total="${FIXTURE_SIZE}"
  local num_chunks=$(( (total + CHUNK_BYTES - 1) / CHUNK_BYTES ))
  (( num_chunks >= 2 )) || die "expected a multi-chunk upload, computed ${num_chunks}"
  log "uploading ${total} bytes as ${num_chunks} chunks of up to ${CHUNK_BYTES}"

  local index start end len chunk_file status out
  for (( index = 0; index < num_chunks; index++ )); do
    chunk_file="/tmp/chunk-${index}.bin"
    dd if="${FIXTURE}" of="${chunk_file}" bs="${CHUNK_BYTES}" skip="${index}" count=1 status=none
    len="$(stat -c %s "${chunk_file}")"
    (( len <= CHUNK_BYTES )) || die "chunk ${index} is ${len} bytes, over the chunk size ${CHUNK_BYTES}"
    (( len <= CADDY_MAX_BYTES )) || die "chunk ${index} is ${len} bytes, over the Caddy cap"
    start=$(( index * CHUNK_BYTES ))
    end=$(( start + len - 1 ))

    local -a headers=(
      -H "X-Upload-Id: ${upload_id}"
      -H "Content-Range: bytes ${start}-${end}/${total}"
      -H "Content-Type: application/octet-stream"
    )
    if (( index == 0 )); then
      headers+=(
        -H "X-Upload-Filename: chunked-e2e.png"
        -H "X-Upload-Content-Type: image/png"
        -H "X-Upload-Checksum: ${FIXTURE_SHA1}"
        -H "X-Upload-Created-At: 2026-08-22T10:00:00Z"
        -H "X-Upload-Modified-At: 2026-08-22T10:00:00Z"
      )
    fi

    out="/tmp/chunk-${index}.out"
    status="$(curl -sS -o "${out}" -w '%{http_code}' -X POST \
      "${headers[@]}" \
      --data-binary "@${chunk_file}" \
      "${BASE_URL}/share/${SHARE_KEY}/api/upload")"

    if (( index < num_chunks - 1 )); then
      [[ "${status}" == "204" ]] || { cat "${out}" >&2 || true; die "chunk ${index}: expected 204, got ${status}"; }
    else
      if [[ "${status}" != "201" && "${status}" != "200" ]]; then
        cat "${out}" >&2 || true
        die "final chunk: expected 201/200 from Immich, got ${status}"
      fi
      ASSET_ID="$(jq -r '.id // empty' "${out}")"
      [[ -n "${ASSET_ID}" ]] || { cat "${out}" >&2 || true; die "final chunk response had no asset id"; }
    fi
  done
  log "chunked upload accepted, asset ${ASSET_ID}"
}

assert_checksum_round_trip() {
  # Pull the stored original back through the share and compare SHA-1s. This
  # proves the reassembled bytes Immich kept match the fixture exactly.
  local attempt status dl_sha1
  for attempt in $(seq 1 30); do
    status="$(curl -sS -o /tmp/downloaded.bin -w '%{http_code}' \
      "${BASE_URL}/share/${SHARE_KEY}/api/assets/${ASSET_ID}/original")"
    if [[ "${status}" == "200" ]]; then
      dl_sha1="$(sha1sum /tmp/downloaded.bin | awk '{print $1}')"
      if [[ "${dl_sha1}" == "${FIXTURE_SHA1}" ]]; then
        log "downloaded original matches the fixture checksum ${dl_sha1}"
        return
      fi
      die "downloaded checksum ${dl_sha1} != fixture ${FIXTURE_SHA1}"
    fi
    sleep 2
  done
  die "asset ${ASSET_ID} never became downloadable through the share (last status ${status})"
}

main() {
  wait_for_proxy
  generate_fixture
  assert_single_shot_rejected
  upload_chunked
  assert_checksum_round_trip
  log "chunked-upload e2e passed"
}

main "$@"
