FROM --platform=$BUILDPLATFORM node:22-alpine AS web-builder

WORKDIR /app/web

COPY web/package*.json ./

RUN npm ci

COPY web/ ./

RUN npm run build

FROM rust:1.91-alpine AS rust-builder
RUN apk add --no-cache musl-dev
WORKDIR /app/proxy-rs
COPY proxy-rs/Cargo.toml proxy-rs/Cargo.lock ./
COPY proxy-rs/src/ ./src/
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/app/proxy-rs/target,sharing=locked \
    touch src/main.rs && cargo build --locked --release && cp target/release/immich-public-proxy /app/immich-proxy

FROM alpine:3.23 AS rust

WORKDIR /app

RUN apk --no-cache add ca-certificates tzdata

RUN adduser -D -g '' appuser

COPY --from=web-builder /app/web/dist /app/web/dist

RUN chown -R appuser:appuser /app

USER appuser

EXPOSE 3000

HEALTHCHECK --interval=30s --timeout=3s --start-period=5s --retries=3 \
    CMD wget --no-verbose --tries=1 --spider http://localhost:3000/healthcheck || exit 1

COPY --from=rust-builder /app/immich-proxy /app/immich-proxy

ENTRYPOINT ["/app/immich-proxy"]
CMD ["--web-dir", "/app/web/dist"]
