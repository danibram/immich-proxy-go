# Multi-stage build for Immich Public Proxy

# Stage 1: Build the web UI
# Pinned to the build host's platform: the output is static JS/CSS (arch
# independent), so there is no need to emulate npm on the target arch.
FROM --platform=$BUILDPLATFORM node:22-alpine AS web-builder

WORKDIR /app/web

# Copy package files
COPY web/package*.json ./

# Install dependencies
RUN npm ci

# Copy source files
COPY web/ ./

# Build the web UI
RUN npm run build

FROM rust:1.91-alpine AS rust-builder
RUN apk add --no-cache musl-dev
WORKDIR /app/proxy-rs
COPY proxy-rs/Cargo.toml proxy-rs/Cargo.lock ./
COPY proxy-rs/src/ ./src/
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    cargo build --locked --release && cp target/release/immich-public-proxy /app/immich-proxy

# Stage 3: Final image
FROM alpine:3.19 AS rust

WORKDIR /app

# Install ca-certificates for HTTPS requests
RUN apk --no-cache add ca-certificates tzdata

# Create non-root user
RUN adduser -D -g '' appuser

# Copy the web UI from web-builder
COPY --from=web-builder /app/web/dist /app/web/dist

# Set ownership
RUN chown -R appuser:appuser /app

# Switch to non-root user
USER appuser

# Expose port
EXPOSE 3000

# Health check
HEALTHCHECK --interval=30s --timeout=3s --start-period=5s --retries=3 \
    CMD wget --no-verbose --tries=1 --spider http://localhost:3000/healthcheck || exit 1

COPY --from=rust-builder /app/immich-proxy /app/immich-proxy

# Run the proxy
ENTRYPOINT ["/app/immich-proxy"]
CMD ["--web-dir", "/app/web/dist"]
