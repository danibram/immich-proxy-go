# Deployment Guide

## Project homepage

The proxy redirects `/` to the [project homepage on GitHub Pages](https://danibram.github.io/immich-proxy-go/).
Album URLs and `/healthcheck` stay on your proxy. A new homepage visit sends one redirect request to the proxy.
GitHub Pages serves the page, the sample media, and the interactive demo.

See [Publish the project homepage](homepage.md) to update the page or change its hosting.

The published amd64 and arm64 images contain the Rust server and the built web gallery. The existing GHCR image name is also used for Rust releases.

## Docker Deployment

### Docker Compose

```yaml
version: '3.8'
services:
  immich-public-proxy:
    image: ghcr.io/danibram/immich-proxy-go:latest
    environment:
      - IMMICH_URL=http://immich-server:2283
      - PUBLIC_BASE_URL=https://photos.example.com
      - IPP_SECURITY_ALLOWED_ORIGINS=https://photos.example.com
    ports:
      - "127.0.0.1:3000:3000"
    healthcheck:
      test: ["CMD", "wget", "--spider", "-q", "http://localhost:3000/healthcheck"]
      interval: 30s
      timeout: 3s
      retries: 3
```

### Build from Source

Run from the repository root. Docker builds the web assets and the Rust binary, then packages them in the same image.

```sh
docker build -t immich-public-proxy .
```

## Public access and resource limits

The repository Compose file publishes port 3000 on host loopback and limits the container to 2 CPUs, 1 GiB of memory and 256 tasks. A host proxy can use `127.0.0.1:3000`. The examples below use service names on a shared private Docker network.

Keep `security.trust_proxy_headers` off for direct clients. Behind a trusted edge, prevent direct access and replace incoming `X-Forwarded-For` and `X-Real-IP` with the verified client address. Then enable `IPP_SECURITY_TRUST_PROXY_HEADERS=true`. The proxy accepts one IP in `X-Forwarded-For`, falls back to `X-Real-IP` when absent and uses the socket peer for invalid or repeated values. If the edge sees a CDN address, establish the client address there first. Exclude share paths, query strings, cookies, password headers and request bodies from logs at the edge and between the proxy and Immich. For servers that accept header authentication or the login endpoint, set `security.legacy_password_query: false`.

The repository's Compose file uses environment variables. To use the strict HTTPS profile, edit a copy of it and mount it read-only at `/app/config.yaml`. Environment variables take precedence. Configure the public HTTPS origin before enabling HSTS or forcing secure cookies. With chunked uploads enabled, set `security.max_upload_sessions_per_share` to limit the number of sessions one share can occupy.

Each upload request has 15 minutes to produce a response, with a 30-second idle timeout on incoming data. Other handlers have 60 seconds to produce a response. Streaming responses can run longer while writes make progress within 60 seconds. Match edge timeouts and body limits to the configured direct and chunk sizes.

Give each process a private, disk-backed temporary directory. Set `TMPDIR` before starting the process and keep the upload spool exclusive to that instance. After a forced stop, discard the previous temporary volume or clean up abandoned ZIPs before restarting. The proxy only recovers space from recognized spool sessions at startup. See [capacity and storage](config.md#capacity-and-storage).

## Reverse Proxy Configuration

### Caddy

```caddyfile
photos.example.com {
    reverse_proxy immich-public-proxy:3000

    # Optional: Add HSTS at proxy level
    header Strict-Transport-Security "max-age=31536000; includeSubDomains"
}
```

### Traefik

```yaml
# docker-compose.yml with Traefik labels
services:
  immich-public-proxy:
    labels:
      - "traefik.enable=true"
      - "traefik.http.routers.ipp.rule=Host(`photos.example.com`)"
      - "traefik.http.routers.ipp.entrypoints=websecure"
      - "traefik.http.routers.ipp.tls.certresolver=letsencrypt"
      - "traefik.http.services.ipp.loadbalancer.server.port=3000"
```

### Nginx

```nginx
server {
    listen 443 ssl http2;
    server_name photos.example.com;
    access_log off;

    ssl_certificate /path/to/cert.pem;
    ssl_certificate_key /path/to/key.pem;

    location / {
        proxy_pass http://immich-public-proxy:3000;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_set_header X-Forwarded-For $remote_addr;
        proxy_read_timeout 910s;
        client_max_body_size 100m;
        proxy_set_header X-Forwarded-Proto $scheme;

        # For video streaming
        proxy_buffering off;
        proxy_request_buffering off;
    }
}
```

## Security Checklist

### Network
- [ ] Proxy NOT exposed directly to internet (behind reverse proxy)
- [ ] Immich only accessible from internal network
- [ ] TLS termination at reverse proxy

### Configuration
- [ ] `allowed_origins` explicitly set
- [ ] Rate limits configured appropriately
- [ ] Upload size limit set

### Headers
- [ ] HSTS enabled (at proxy or app level)
- [ ] CSP appropriate for your deployment

## Monitoring

### Health Endpoint

```bash
curl http://localhost:3000/healthcheck
# {"status":"ok"}
```

### Metrics to Monitor

- Request rate per endpoint
- Error rate (4xx, 5xx)
- Response latency
- Per-IP, upload and ZIP limits (429 responses)
- Upstream capacity (503 responses), disk space and failed ZIP jobs
- Memory usage

### Logging

The Rust backend writes one JSON record per request to stderr. The example Compose service uses Docker's local logging driver with up to three 10 MB files per container. Read them with `docker logs immich-public-proxy`. Docker rotates the files. [Local logging driver](https://docs.docker.com/engine/logging/drivers/local/).

Request records use fixed route names. They omit the URL and request headers. Duration is measured in seconds.

```json
{
  "level": "info",
  "timestamp": "2024-01-15T10:30:00Z",
  "msg": "request",
  "method": "GET",
  "route": "share.thumbnail",
  "status": 200,
  "duration": 0.0452,
  "bytes": 14450,
  "remote_addr": "192.168.1.100"
}
```

Filter for errors:
```bash
docker logs immich-public-proxy 2>&1 | jq 'select(.level == "error")'
```

## Troubleshooting

### Common Issues

**Thumbnails not loading (404)**
- Check Immich is accessible from the proxy container
- Verify `IMMICH_URL` is correct (internal URL, not public)

**CORS errors**
- Set `allowed_origins` to your public domain
- Check browser console for specific origin being blocked

**Password not persisting**
- Sign in again after a proxy restart or upgrade from signed password cookies
- Check `Secure` cookie flag if testing over HTTP

**Rate limiting in development**
- Increase `rate_limit` temporarily
- Check if you're behind a proxy that shares IPs
