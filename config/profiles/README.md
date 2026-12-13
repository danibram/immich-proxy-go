# Config Profiles

Ready-to-use configuration presets:

- `read-only.yaml`: public viewing, downloads disabled, metadata hidden.
- `family-upload.yaml`: downloads enabled, intended for trusted/private sharing.
- `strict.yaml`: hardened public exposure (low limits, hotlink protection, HSTS).

The strict and read-only profiles disable chunked uploads and cap direct requests at 25 MiB. Disable `allowUpload` on the Immich link for a read-only gallery. All profiles assume a trusted reverse proxy that replaces client IP headers. Set `trust_proxy_headers: false` for direct access. See the [deployment guide](../../docs/specs/deployment.md).

The strict profile limits sessions to one hour, rechecks media access on every request and omits passwords from upstream URLs. Verify that your Immich version supports header authentication or the login endpoint. This profile hides metadata and blocks downloads, full-size views and video playback. It checks upload signatures and accepts the gallery's multipart fields. See [upload validation](../../docs/specs/config.md#upload-validation-and-storage) for compatibility limits.

## Quick Use

From repo root:

```bash
cp config/profiles/strict.yaml config.yaml
```

Then update at least:

1. `immich.url`
2. `proxy.public_url`
3. `security.allowed_origins`

## Important

- Uploads are controlled by each shared link in Immich (`allowUpload`), not by a global proxy config flag.
- Downloads require both:
  - `options.allow_download: true` in proxy config
  - `allowDownload: true` on that shared link in Immich
- Metadata requires both:
  - `options.show_metadata: true` in proxy config
  - `showMetadata: true` on that shared link in Immich
