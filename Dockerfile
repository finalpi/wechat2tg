FROM rust:1.85-alpine AS builder-gifski
RUN apk add --no-cache git build-base pkgconf
RUN git clone --depth 1 --branch 1.34.0 https://github.com/ImageOptim/gifski.git /gifski
WORKDIR /gifski
RUN cargo build --release \
 && strip target/release/gifski \
 && cp target/release/gifski /usr/local/cargo/bin/gifski

FROM gcc:13 AS builder-lottie-to-png

RUN apt update && \
    apt install --assume-yes git cmake python3 python3-pip && \
    rm -rf /var/lib/apt/lists/*
RUN pip3 install --break-system-packages conan==2.0.10
RUN git clone --branch v1.1.1 https://github.com/ed-asriyan/lottie-converter.git /application

WORKDIR /application
RUN conan profile detect
RUN conan install . --build=missing -s build_type=Release
RUN cmake -DCMAKE_BUILD_TYPE=Release -DLOTTIE_MODULE=OFF CMakeLists.txt && cmake --build . --config Release \
 && strip /application/bin/lottie_to_png

FROM alpine:3.21 AS builder-ffmpeg
RUN apk add --no-cache \
    build-base \
    pkgconf \
    curl \
    tar \
    xz \
    lame-dev \
    libvpx-dev \
    opus-dev \
    x264-dev \
    zlib-dev \
 && if [ "$(uname -m)" = "x86_64" ]; then apk add --no-cache nasm; fi
WORKDIR /ffmpeg
RUN curl -fsSL https://ffmpeg.org/releases/ffmpeg-7.1.1.tar.xz | tar -xJ --strip-components=1 \
 && ./configure \
    --prefix=/usr/local \
    --disable-everything \
    --disable-doc \
    --disable-ffplay \
    --disable-ffprobe \
    --disable-network \
    --disable-autodetect \
    --enable-small \
    --enable-gpl \
    --enable-zlib \
    --enable-libmp3lame \
    --enable-libvpx \
    --enable-libopus \
    --enable-libx264 \
    --enable-avdevice \
    --enable-swscale \
    --enable-swresample \
    --enable-avfilter \
    --enable-protocol=file,pipe \
    --enable-indev=lavfi \
    --enable-demuxer=mov,matroska,ogg,mp3,wav,pcm_s16le,gif,image_webp_pipe,image2,image_png_pipe,image_jpeg_pipe,aac,flac,amr \
    --enable-muxer=mp3,ogg,opus,wav,pcm_s16le,gif,webm,matroska,mp4,image2,mjpeg,null \
    --enable-decoder=h264,hevc,mpeg4,vp8,vp9,libvpx_vp8,libvpx_vp9,gif,webp,png,mjpeg,bmp,rawvideo,mp3,mp3float,aac,opus,libopus,vorbis,flac,pcm_s16le,pcm_s16be,pcm_u8,pcm_f32le,amrnb,amrwb \
    --enable-encoder=libvpx_vp9,gif,png,mjpeg,rawvideo,libmp3lame,aac,libopus,opus,pcm_s16le,libx264 \
    --enable-parser=h264,hevc,vp8,vp9,aac,mpegaudio,opus,vorbis,gif,webp,png,mjpeg \
    --enable-bsf=h264_mp4toannexb,hevc_mp4toannexb,aac_adtstoasc \
    --enable-filter=scale,fps,pad,setsar,format,aformat,aresample,anull,null,trim,atrim,setpts,asetpts,palettegen,paletteuse,split,sine,testsrc,copy,acopy,crop,transpose,hflip,vflip \
 && make -j"$(nproc)" \
 && make install \
 && strip /usr/local/bin/ffmpeg

# Build native addons (sqlite3, sharp musl, wx-voice SILK) on the exact Alpine 3.21 musl ABI.
FROM node:22-alpine3.21 AS builder-app
RUN apk add --no-cache build-base python3 py3-setuptools
WORKDIR /app
COPY package*.json tsconfig.json ./
# The SDK is installed from the verified, lockfile-pinned local artifact.
COPY vendor/ ./vendor/
RUN npm ci --no-audit --no-fund
# Compile the lockfile-installed SDK voice codec with UB-safe flags for GCC 14 on arm64/musl.
RUN make -C node_modules/wx-voice/silk ADDED_CFLAGS="-O1 -fno-strict-aliasing -fwrapv -fsigned-char" \
 && test -x node_modules/wx-voice/silk/encoder \
 && test -x node_modules/wx-voice/silk/decoder
COPY src/ ./src/
COPY webui/ ./webui/
COPY scripts/ ./scripts/
# TypeORM's optional ts-node peer keeps TS tooling even with --omit=dev.
# This Alpine runtime executes compiled JS on musl only: remove dev loaders,
# unused glibc sharp binaries, node-gyp, @types, TypeORM browser copy, and
# type/map/doc files explicitly; do NOT omit all optional dependencies.
RUN npm run build \
 && npm prune --omit=dev --ignore-scripts --no-audit --no-fund \
 && rm -rf node_modules/typescript node_modules/ts-node \
           node_modules/node-gyp node_modules/@types \
           node_modules/typeorm/browser \
           node_modules/fluent-ffmpeg/coverage \
           node_modules/gifwrap/test \
           node_modules/@img/sharp-linux-* \
           node_modules/@img/sharp-libvips-linux-* \
 && sh scripts/slim-runtime.sh /usr/local/bin/node node_modules \
 && find node_modules -type f \( \
      -name '*.d.ts' -o -name '*.d.ts.map' -o -name '*.js.map' \
      -o -name '*.md' -o -name '*.markdown' \
    \) -delete \
 && for f in node_modules/.bin/*; do if [ -L "$f" ] && [ ! -e "$f" ]; then rm "$f" || exit 1; fi; done

FROM alpine:3.21 AS runtime
# Only copy the standalone node binary from builder-app so npm/yarn/corepack layers never ship.
RUN apk add --no-cache \
    ca-certificates \
    bash \
    tzdata \
    libstdc++ \
    libgcc \
    lame-libs \
    libvpx \
    opus \
    x264-libs
ENV NODE_ENV=production \
    MALLOC_ARENA_MAX=2 \
    NODE_OPTIONS=--max-old-space-size=256
WORKDIR /app
RUN mkdir -p /app/storage /app/save-files
COPY --from=builder-app /usr/local/bin/node /usr/local/bin/node
COPY --from=builder-ffmpeg /usr/local/bin/ffmpeg /usr/local/bin/ffmpeg
COPY --from=builder-gifski /usr/local/cargo/bin/gifski /usr/bin/gifski
COPY --from=builder-lottie-to-png /application/bin/lottie_to_png /usr/bin/lottie_to_png
COPY --from=builder-lottie-to-png /application/bin/lottie_common.sh /usr/bin
COPY --from=builder-lottie-to-png /application/bin/lottie_to_gif.sh /usr/bin
RUN chmod +x /usr/bin/lottie_to_png /usr/bin/lottie_common.sh /usr/bin/lottie_to_gif.sh

COPY --from=builder-app /app/node_modules ./node_modules
COPY --from=builder-app /app/dist ./dist
COPY package.json VERSION ./
# Preserve the documented MCP stdio entry point; omit other development scripts.
COPY scripts/wechat-mcp.cjs ./scripts/wechat-mcp.cjs
RUN ln -s /app/node_modules/wx-voice/bin.js /usr/local/bin/wx-voice
# Fail the build if pruning broke native codecs, SQLite, automation or WebUI assets.
# The check is mounted, not shipped in the runtime image, and uses synthetic data only.
RUN --network=none --mount=type=bind,source=scripts/test-docker-runtime.cjs,target=/tmp/test-docker-runtime.cjs \
    node /tmp/test-docker-runtime.cjs

CMD [ "node", "dist/app.js" ]
