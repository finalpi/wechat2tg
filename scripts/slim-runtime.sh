#!/bin/sh
# Builder only. Run after npm prune, against the target architecture's own binaries.
set -eu
node_bin=${1:?expected staged node executable}
modules=${2:?expected staged node_modules directory}
strip --strip-unneeded "$node_bin"
cd "$modules"
strip --strip-unneeded sqlite3/build/Release/node_sqlite3.node wx-voice/silk/encoder wx-voice/silk/decoder

# Package-specific exclusions. Do not remove arbitrary src/, dist/, WASM or
# prebuilds: several production packages actually load code from those paths.
rm -rf sqlite3/deps sqlite3/src \
    wx-voice/silk/libSKP_SILK_SDK.a wx-voice/silk/src wx-voice/silk/interface \
    wx-voice/silk/doc wx-voice/silk/test wx-voice/silk/Makefile \
    @jitl/quickjs-wasmfile-debug-sync/dist/*.wasm* \
    @jitl/quickjs-wasmfile-debug-asyncify/dist/*.wasm* \
    @jitl/quickjs-wasmfile-release-asyncify/dist/*.wasm* \
    @modelcontextprotocol/sdk/dist/esm \
    pako/dist/pako.js pako/dist/pako.min.js pako/dist/pako.es5* \
    pako/dist/pako_deflate* pako/dist/pako_inflate* \
    axios/dist/browser \
    @jimp/*/test bmp-js/test pixelmatch/test jimp/browser/examples \
    quickjs-emscripten/dist/index.global.js mqtt/dist zod/src
if [ -d dayjs/locale ]; then
    find dayjs/locale -maxdepth 1 -type f \
        ! -name 'en.js' ! -name 'zh.js' ! -name 'zh-cn.js' ! -name 'zh-hk.js' ! -name 'zh-tw.js' \
        -delete
fi
find . -type f \( -name '*.mjs.map' -o -name '*.cjs.map' -o -name '*.d.mts' -o -name '*.d.cts' \) -exec rm -f {} +
