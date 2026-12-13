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
ENV RUSTFLAGS="-C target-feature=-crt-static -C force-unwind-tables=no -C link-arg=-fuse-ld=lld"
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

# Build a slim FFmpeg (~4.6 MB) containing only the codecs/filters required by bridge-media,
# avoiding ~120 MB of unused Alpine desktop/encoder libraries (x265, SVT-AV1, X11, SDL2, etc.).
FROM alpine:3.21 AS ffmpeg-builder
ARG FFMPEG_VERSION=6.1.2
ARG FFMPEG_SHA256=3b624649725ecdc565c903ca6643d41f33bd49239922e45c9b1442c63dca4e38
RUN apk add --no-cache build-base pkgconf nasm yasm curl tar xz opus-dev libvpx-dev lame-dev zlib-dev \
    && mkdir -p /tmp/ff /out \
    && cd /tmp/ff \
    && curl -fsSL --retry 3 --retry-delay 2 "https://ffmpeg.org/releases/ffmpeg-${FFMPEG_VERSION}.tar.xz" -o ff.tar.xz \
    && echo "${FFMPEG_SHA256}  ff.tar.xz" | sha256sum -c - \
    && tar -xf ff.tar.xz --strip-components=1 \
    && ./configure \
        --prefix=/usr/local \
        --disable-everything \
        --disable-doc \
        --disable-debug \
        --disable-ffplay \
        --disable-ffprobe \
        --disable-network \
        --disable-autodetect \
        --disable-hwaccels \
        --disable-devices \
        --disable-avdevice \
        --disable-postproc \
        --enable-small \
        --enable-gpl \
        --enable-zlib \
        --enable-libopus \
        --enable-libvpx \
        --enable-libmp3lame \
        --enable-protocol=file,pipe \
        --enable-demuxer=ogg,mp3,aac,wav,amr,flac,mov,matroska,avi,flv,mpegts,mpegps,gif,image2,rawvideo,pcm_s16le,pcm_s16be,pcm_u8,pcm_f32le,caf,aiff,mjpeg,image_bmp_pipe,image_png_pipe,image_jpeg_pipe,image_webp_pipe,image_tiff_pipe \
        --enable-muxer=ogg,opus,mp3,pcm_s16le,image2,mjpeg,gif,null,mov,mp4,matroska,webm \
        --enable-decoder=opus,libopus,vorbis,mp3,mp3float,aac,aac_latm,amrnb,amrwb,flac,alac,pcm_s16le,pcm_s16be,pcm_s24le,pcm_s32le,pcm_u8,pcm_f32le,pcm_alaw,pcm_mulaw,adpcm_ms,adpcm_ima_wav,wmav2,h264,hevc,mpeg4,vp8,vp9,libvpx_vp8,libvpx_vp9,mjpeg,gif,png,webp,bmp,rawvideo,tiff \
        --enable-encoder=libopus,libmp3lame,pcm_s16le,mjpeg,png,gif \
        --enable-parser=h264,hevc,mpeg4video,vp8,vp9,mjpeg,aac,aac_latm,mpegaudio,opus,vorbis,flac,gif,png,webp,bmp \
        --enable-bsf=h264_mp4toannexb,hevc_mp4toannexb,aac_adtstoasc,vp9_superframe,null \
        --enable-filter=scale,fps,split,palettegen,paletteuse,format,null,transpose,hflip,vflip,rotate,setpts,pad,crop,copy,aresample,aformat,anull,asetpts,pan,volume \
    && make -j"$(nproc)" \
    && strip -s ffmpeg \
    && cp ffmpeg /out/ffmpeg \
    && rm -rf /tmp/ff

FROM alpine:3.21 AS runtime-base
# TGS is rasterized in Rust, so no glibc Lottie executable is needed on musl.
# Retain /app/dist/webui/public for v6 custom static-file bind mounts alongside /app/webui/dist.
COPY --from=ffmpeg-builder /out/ffmpeg /usr/local/bin/ffmpeg
RUN apk add --no-cache ca-certificates tzdata libgcc opus libvpx lame-libs \
    && ffmpeg -hide_banner -filters 2>/dev/null | grep -q palettegen \
    && ffmpeg -hide_banner -filters 2>/dev/null | grep -q paletteuse \
    && ffmpeg -hide_banner -decoders 2>/dev/null | grep -q libvpx-vp9 \
    && ffmpeg -hide_banner -encoders 2>/dev/null | grep -q libopus \
    && ffmpeg -hide_banner -encoders 2>/dev/null | grep -q libmp3lame \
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
