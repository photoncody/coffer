# syntax=docker/dockerfile:1

# --- Web UI -----------------------------------------------------------------
FROM node:24-alpine AS web
WORKDIR /src/web
COPY web/package.json web/package-lock.json ./
RUN npm ci --no-audit --no-fund
COPY web/ ./
RUN npm run build

# --- Server -----------------------------------------------------------------
FROM rust:1-alpine AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY docs ./docs
COPY --from=web /src/web/dist ./web/dist
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p coffer-server \
    && cp target/release/coffer /coffer

# --- Runtime ----------------------------------------------------------------
FROM alpine:3.22
RUN apk add --no-cache ca-certificates tzdata \
    && addgroup -g 1000 coffer \
    && adduser -D -H -u 1000 -G coffer coffer \
    && mkdir -p /data /games \
    && chown coffer:coffer /data
COPY --from=build /coffer /usr/local/bin/coffer

ENV COFFER_LIBRARY_PATH=/games \
    COFFER_DATA_PATH=/data \
    COFFER_BIND=0.0.0.0:8080
USER 1000:1000
EXPOSE 8080
VOLUME ["/data"]
HEALTHCHECK --interval=30s --timeout=5s --start-period=15s --retries=3 CMD ["coffer", "healthcheck"]
ENTRYPOINT ["coffer"]
CMD ["serve"]

LABEL org.opencontainers.image.title="Coffer" \
      org.opencontainers.image.description="Self-hosted DRM-free game library with a web UI and Windows client" \
      org.opencontainers.image.source="https://github.com/photoncody/coffer" \
      org.opencontainers.image.licenses="AGPL-3.0-only"
