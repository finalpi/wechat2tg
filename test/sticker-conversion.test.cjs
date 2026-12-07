/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const zlib = require('node:zlib')
const sharp = require('sharp')

const TgsUtilsModule = require('../dist/util/TgsUtils')
const TgsUtils = TgsUtilsModule.default
const {selectSubsampledFrames, computeNextTgsEncodePlan} = TgsUtilsModule
const {ConverterHelper, buildWebmGifFilter, computeNextWebmPlan} = require('../dist/util/FfmpegUtils')
const {StickerConverterQueue, stickerCacheGifPath} = require('../dist/util/StickerConverterQueue')

test('selectSubsampledFrames evenly reduces frame count while keeping original playback duration', () => {
  const frames = Array.from({length: 40}, (_, i) => `f_${String(i).padStart(3, '0')}.png`)
  const unchanged = selectSubsampledFrames(frames, 20, 20)
  assert.equal(unchanged.frames.length, 40)
  assert.equal(unchanged.fps, 20)

  const half = selectSubsampledFrames(frames, 20, 10)
  assert.equal(half.frames.length, 20)
  assert.equal(half.fps, 10)
  // Original duration: 40 / 20 = 2.0s; subsampled duration: 20 / 10 = 2.0s
  assert.equal(half.frames.length / half.fps, 2)
})

test('TgsUtils.tgsToGif renders Lottie frames only once even across multiple gifski size retries', async () => {
  const tmpDir = await fs.promises.mkdtemp(path.join(os.tmpdir(), 'tgs-unit-'))
  try {
    const inputPath = path.join(tmpDir, 'demo.tgs')
    const outputPath = path.join(tmpDir, 'demo.gif')
    await fs.promises.writeFile(inputPath, zlib.gzipSync(Buffer.from('{"v":"5.0","fr":20}')))

    let renderCalls = 0
    const encodePlans = []
    const tgs = new TgsUtils({
      renderFrames: async (jsonPath, outDir, opts) => {
        renderCalls++
        const raw = await fs.promises.readFile(jsonPath, 'utf8')
        assert.equal(raw, '{"v":"5.0","fr":20}')
        assert.equal(opts.width, 240)
        assert.equal(opts.threads, 2)
        for (let i = 0; i < 20; i++) {
          await fs.promises.writeFile(path.join(outDir, `frame_${String(i).padStart(3, '0')}.png`), 'png')
        }
      },
      encodeGif: async (frames, outPath, opts) => {
        encodePlans.push({frameCount: frames.length, ...opts})
        // First two attempts simulate >1MB output; 3rd attempt fits cleanly.
        const byteLen = encodePlans.length < 3 ? 1_800_000 : 420_000
        await fs.promises.writeFile(outPath, Buffer.alloc(byteLen, 1))
      },
    })

    const committed = await tgs.tgsToGif(inputPath, outputPath, {width: 240, height: 240})
    assert.equal(committed, outputPath)
    assert.equal(renderCalls, 1, 'lottie_to_png must run only ONCE across all gifski retries')
    assert.equal(encodePlans.length, 3)
    assert.equal(encodePlans[0].fast, true)
    assert.equal(encodePlans[1].fast, false, 'tight retry should disable --fast for better density')
    assert(encodePlans[1].quality < encodePlans[0].quality)
    assert((await fs.promises.stat(outputPath)).size, 420_000)
  } finally {
    await fs.promises.rm(tmpDir, {recursive: true, force: true})
  }
})

test('computeNextTgsEncodePlan and computeNextWebmPlan preserve FPS first and drop FPS only as a last resort', () => {
  // Moderate oversize (1.6x): reduces quality and size while keeping full 25fps
  const modTgs = computeNextTgsEncodePlan({size: 240, fps: 25, quality: 80, fast: true}, 1_650_000, 1_048_576)
  assert(modTgs && modTgs.quality < 65 && modTgs.size < 240 && modTgs.fps === 25 && modTgs.fast === false)

  // Extreme oversize (3.2x): drops FPS as well to guarantee <= 1MB
  const extTgs = computeNextTgsEncodePlan({size: 240, fps: 25, quality: 80, fast: true}, 3_400_000, 1_048_576)
  assert(extTgs && extTgs.fps < 25 && extTgs.size < 240 && extTgs.fast === false)

  const filter = buildWebmGifFilter(240, 20, 128)
  assert(filter.includes('palettegen=max_colors=128:stats_mode=diff:reserve_transparent=1'))
  assert(filter.includes('paletteuse=dither=bayer:bayer_scale=3:diff_mode=rectangle:alpha_threshold=128'))

  // Moderate WEBM oversize (1.6x): reduces maxSide & colors while keeping full 20fps
  const modWebm = computeNextWebmPlan({maxSide: 240, fps: 20, colors: 128}, 1_650_000, 1_048_576)
  assert(modWebm && modWebm.maxSide < 240 && modWebm.colors < 128 && modWebm.fps === 20)

  // Extreme WEBM oversize (3.0x): drops FPS too
  const extWebm = computeNextWebmPlan({maxSide: 240, fps: 20, colors: 128}, 3_150_000, 1_048_576)
  assert(extWebm && extWebm.fps < 20 && extWebm.maxSide < 240)
})

test('ConverterHelper.webpToGif resizes 512x512 WebP to <=240px GIF under 1MB and cleans up input', async () => {
  const tmpDir = await fs.promises.mkdtemp(path.join(os.tmpdir(), 'webp-unit-'))
  try {
    const inputPath = path.join(tmpDir, 'sticker.webp')
    const outputPath = path.join(tmpDir, 'sticker.gif')
    await sharp({
      create: {width: 512, height: 512, channels: 4, background: {r: 80, g: 160, b: 240, alpha: 1}},
    }).webp().toFile(inputPath)

    await new ConverterHelper().webpToGif(inputPath, outputPath)
    const meta = await sharp(outputPath).metadata()
    assert.equal(meta.format, 'gif')
    assert(meta.width <= 240 && meta.height <= 240)
    assert((await fs.promises.stat(outputPath)).size <= 1024 * 1024)
    assert.equal(fs.existsSync(inputPath), false, 'input temp file must be removed')
  } finally {
    await fs.promises.rm(tmpDir, {recursive: true, force: true})
  }
})

test('StickerConverterQueue hits stable uniqueId cache without download, deduplicates concurrent sends, and caps concurrency', async () => {
  const tmpDir = await fs.promises.mkdtemp(path.join(os.tmpdir(), 'sticker-q-'))
  try {
    const queue = new StickerConverterQueue(2)

    // 1. Concurrent sends of the SAME sticker deduplicate into a single conversion
    let sameRuns = 0
    const [a, b, c] = await Promise.all([1, 2, 3].map(() => queue.resolveGifBuffer({
      uniqueId: 'AgAD_same_01',
      cacheDir: tmpDir,
      downloadAndConvert: async target => {
        sameRuns++
        await new Promise(r => setTimeout(r, 40))
        await fs.promises.writeFile(target, Buffer.from('GIF89a-same'))
      },
    })))
    assert.equal(sameRuns, 1)
    assert.equal(a.buffer.toString(), 'GIF89a-same')
    assert.equal(b.buffer.toString(), 'GIF89a-same')
    assert.equal(c.buffer.toString(), 'GIF89a-same')

    // 2. Subsequent send hits stable cache directly (zero download/convert calls)
    let hitCalled = false
    const hit = await queue.resolveGifBuffer({
      uniqueId: 'AgAD_same_01',
      cacheDir: tmpDir,
      downloadAndConvert: async () => { hitCalled = true },
    })
    assert.equal(hitCalled, false)
    assert.equal(hit.cached, true)

    // 3. Oversized/corrupt cached GIF is evicted and reconverted
    await fs.promises.writeFile(stickerCacheGifPath('AgAD_bad', tmpDir), Buffer.alloc(1_200_000, 2))
    const repaired = await queue.resolveGifBuffer({
      uniqueId: 'AgAD_bad',
      cacheDir: tmpDir,
      downloadAndConvert: async target => {
        await fs.promises.writeFile(target, Buffer.from('GIF89a-ok'))
      },
    })
    assert.equal(repaired.cached, false)
    assert.equal(repaired.buffer.toString(), 'GIF89a-ok')

    // 4. Burst of 5 distinct stickers respects maxConcurrency = 2
    let active = 0
    let maxActive = 0
    await Promise.all(['s1', 's2', 's3', 's4', 's5'].map(id => queue.resolveGifBuffer({
      uniqueId: id,
      cacheDir: tmpDir,
      downloadAndConvert: async target => {
        active++
        if (active > maxActive) maxActive = active
        await new Promise(r => setTimeout(r, 35))
        await fs.promises.writeFile(target, Buffer.from(`GIF89a-${id}`))
        active--
      },
    })))
    assert.equal(maxActive, 2, 'conversion queue must cap concurrency at 2')
  } finally {
    await fs.promises.rm(tmpDir, {recursive: true, force: true})
  }
})
