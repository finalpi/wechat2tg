# syntax=docker/dockerfile:1.7

FROM node:22-alpine AS webui-builder
WORKDIR /webui
COPY webui/package.json webui/package-lock.json ./
RUN --mount=type=cache,id=webui-npm-cache,target=/root/.npm \
    npm ci --prefer-offline --no-audit --no-fund
COPY webui ./
RUN npm run build

FROM rust:1-alpine3.21 AS rust-builder
ARG TARGETARCH
ARG CARGO_PROFILE=release
RUN apk add --no-cache musl-dev gcc clang-dev lld
ENV RUSTFLAGS="-C target-feature=-crt-static -C link-arg=-fuse-ld=lld"
WORKDIR /build

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

RUN --mount=type=cache,id=cargo-registry-${TARGETARCH},target=/usr/local/cargo/registry \
    --mount=type=cache,id=cargo-git-${TARGETARCH},target=/usr/local/cargo/git \
    --mount=type=cache,id=cargo-target-${TARGETARCH},target=/build/target \
    OUT_DIR=$([ "$CARGO_PROFILE" = "release" ] && echo release || echo "$CARGO_PROFILE") && \
    cargo build --locked --profile "${CARGO_PROFILE}" --bin wechat2tg-rs && \
    mkdir -p /out/bin && \
    cp "/build/target/${OUT_DIR}/wechat2tg-rs" /out/bin/wechat2tg-rs && \
    ln /out/bin/wechat2tg-rs /out/bin/wechat-webui && \
    ln /out/bin/wechat2tg-rs /out/bin/prepare-state

FROM alpine:3.21 AS runtime-base
# TGS is rasterized in Rust, so no glibc Lottie executable is needed on musl.
# Retain /app/dist/webui/public for v6 custom static-file bind mounts alongside /app/webui/dist.
RUN apk add --no-cache ca-certificates tzdata ffmpeg libgcc \
    && ffmpeg -hide_banner -filters 2>/dev/null | grep -q palettegen \
    && ffmpeg -hide_banner -decoders 2>/dev/null | grep -q libvpx-vp9 \
    && mkdir -p /app/dist/webui/public /app/storage /app/save-files
ENV TZ=Asia/Shanghai \
    RUST_LOG=info \
    WEBUI_STATIC_DIR=/app/webui/dist \
    STORAGE_DIR=/app/storage \
    SAVE_FILES_DIR=/app/save-files
WORKDIR /app
EXPOSE 8056 17863
ENTRYPOINT ["/usr/local/bin/wechat2tg-rs"]

# Fast CI packaging stage: receives prebuilt static musl binary + webui/dist from native runners.
FROM runtime-base AS prebuilt
COPY bin/ /usr/local/bin/
COPY webui-dist/ /app/webui/dist/

# Default stage for standalone `docker build .` / `docker compose build`.
FROM runtime-base AS runtime
COPY --from=rust-builder /out/bin/ /usr/local/bin/
COPY --from=webui-builder /webui/dist /app/webui/dist
