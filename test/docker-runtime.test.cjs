/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test'),assert = require('node:assert/strict')
const fs = require('node:fs'),path = require('node:path')
const dockerfile = fs.readFileSync(path.join(__dirname,'../Dockerfile'),'utf8').replace(/\r\n/g,'\n')
const runtime = dockerfile.split('FROM alpine:3.21 AS runtime\n')[1]

test('runtime starts from minimal Alpine without compilers or package managers',()=>{
  assert.match(dockerfile,/FROM rust:1\.85-alpine AS builder-gifski/)
  assert.match(dockerfile,/FROM alpine:3\.21 AS builder-ffmpeg/)
  assert.match(dockerfile,/FROM node:22-alpine3\.21 AS builder-app/)
  assert(runtime,'separate Alpine runtime stage required')
  assert.match(runtime,/NODE_ENV=production/)
  assert.match(runtime,/MALLOC_ARENA_MAX=2/)
  assert(!/npm (ci|install|prune)|COPY \. \./.test(runtime),'do not retain dependency downloads or a full checkout in final layers')
  assert(!/\b(gcc|g\+\+|make|python3|build-base)\b/.test(runtime),'compilers must not enter runtime stage')
  assert.match(runtime,/CMD \[ "node", "dist\/app\.js" \]/,'run node directly without an idle npm wrapper process')
})
test('production artifacts retain compiled native voice, minimal ffmpeg, media tools and MCP entry point',()=>{
  for(const pattern of [
    /--disable-ffprobe/,
    /--enable-libmp3lame/,
    /--enable-libvpx/,
    /--enable-libopus/,
    /make -C node_modules\/wx-voice\/silk/,
    /test -x node_modules\/wx-voice\/silk\/encoder/,
    /test -x node_modules\/wx-voice\/silk\/decoder/,
    /npm prune --omit=dev --ignore-scripts/,
    /rm -rf node_modules\/typescript node_modules\/ts-node/,
    /node_modules\/@img\/sharp-libvips-linux-\*/,
  ])assert.match(dockerfile,pattern)
  assert(!dockerfile.includes('--omit=optional'),'sharp platform binaries are runtime dependencies')
  for(const pattern of [
    /COPY --from=builder-app \/usr\/local\/bin\/node \/usr\/local\/bin\/node/,
    /COPY --from=builder-ffmpeg \/usr\/local\/bin\/ffmpeg \/usr\/local\/bin\/ffmpeg/,
    /COPY --from=builder-app \/app\/node_modules \.\/node_modules/,
    /COPY --from=builder-app \/app\/dist \.\/dist/,
    /COPY package\.json (?:package-lock\.json )?VERSION/,
    /COPY scripts\/wechat-mcp.cjs/,
    /COPY --from=builder-gifski .*\/usr\/bin\/gifski/,
    /COPY --from=builder-lottie-to-png .*lottie_to_png/,
    /ln -s \/app\/node_modules\/wx-voice\/bin.js \/usr\/local\/bin\/wx-voice/,
  ])assert.match(runtime,pattern)
})
test('every architecture must pass an offline smoke check in the actual final image',()=>{
  assert.match(runtime,/RUN --network=none --mount=type=bind,source=scripts\/test-docker-runtime.cjs,target=\/tmp\/test-docker-runtime.cjs/)
  assert.match(runtime,/node \/tmp\/test-docker-runtime.cjs/)
  assert(!runtime.includes('COPY scripts/test-docker-runtime.cjs'),'smoke fixtures do not ship')
})
test('Docker context excludes private local configuration and generated frontend output',()=>{
  const ignored = fs.readFileSync(path.join(__dirname,'../.dockerignore'),'utf8').trim().split(/\r?\n/)
  for(const entry of ['.git','**/node_modules','dist','webui/dist','.env','.env.*','home_*.env','storage','config','.ovis','.pi'])assert(ignored.includes(entry),entry)
})
