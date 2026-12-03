#!/usr/bin/env bash

effective_bool() {
  if [[ "$1" == "true" && "$2" == "true" ]]; then
    printf 'true'
  else
    printf 'false'
  fi
}

e2e_global_download_enabled() {
  [[ "${EXPECT_DOWNLOAD_STATUS:-200}" == "200" ]]
}

e2e_global_metadata_enabled() {
  [[ "${EXPECT_METADATA_VISIBLE:-true}" == "true" ]]
}

expected_download_status_for_link() {
  local link_allow_download="$1"
  if e2e_global_download_enabled && [[ "${link_allow_download}" == "true" ]]; then
    echo "200"
  else
    echo "403"
  fi
}

expected_metadata_visible_for_link() {
  local link_show_metadata="$1"
  if e2e_global_metadata_enabled && [[ "${link_show_metadata}" == "true" ]]; then
    echo "true"
  else
    echo "false"
  fi
}

asset_ids_json() {
  printf '%s\n' "$@" | jq -R . | jq -s .
}

load_seed_file() {
  local line key
  while IFS= read -r line || [[ -n "$line" ]]; do
    key=${line%%=*}
    [[ "$line" == *=* && "$key" =~ ^[A-Z][A-Z0-9_]*$ ]] || return 1
    case "$key" in
      *_SHARE_KEY|*_SHARE_SLUG|*_ASSET_ID|ASSET_ID|*_ASSET_COUNT|*_ALBUM_ID|E2E_SHARE_PASSWORD|E2E_SHARE_PASSWORD_B)
        printf -v "$key" '%s' "${line#*=}" ;;
      *) return 1 ;;
    esac
  done < "$1"
}
