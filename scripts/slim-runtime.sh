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
rm -rf sqlite3/deps/sqlite-autoconf-*.tar.gz wx-voice/silk/libSKP_SILK_SDK.a \
    @jimp/*/test bmp-js/test pixelmatch/test jimp/browser/examples \
    quickjs-emscripten/dist/index.global.js mqtt/dist zod/src
find . -type f \( -name '*.mjs.map' -o -name '*.cjs.map' -o -name '*.d.mts' -o -name '*.d.cts' \) -exec rm -f {} +
