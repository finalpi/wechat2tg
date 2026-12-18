/* eslint-disable @typescript-eslint/no-var-requires -- CommonJS test runner. */
const test = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const {execFileSync} = require('node:child_process')
const {fitWechatVideo, WECHAT_VIDEO_SEND_LIMIT} = require('../dist/util/WechatVideo')
const {probeMediaDuration} = require('../dist/util/FfmpegBinary')

const ffmpeg = process.env.FFMPEG_PATH || 'ffmpeg'

function hasLibx264() {
  try {
    const encoders = execFileSync(ffmpeg, ['-hide_banner', '-encoders'], {stdio: ['ignore', 'pipe', 'pipe']}).toString()
    return /\blibx264\b/.test(encoders)
  } catch {
    return false
  }
}

test('video already under the WeChat limit is returned unchanged', async () => {
  const input = Buffer.from('not really a video')
  const result = await fitWechatVideo(input, 1024)
  assert.equal(result.compressed, false)
  assert.equal(result.overLimit, false)
  assert.equal(result.buffer, input)
})

test('invalid oversized input falls back to file delivery', async () => {
  const input = Buffer.from('not an mp4')
  const result = await fitWechatVideo(input, 4)
  assert.equal(result.compressed, false)
  assert.equal(result.overLimit, true)
  assert.equal(result.buffer, input)
})

test('oversized video is compressed under the WeChat limit and keeps its duration', {skip: !hasLibx264() && 'ffmpeg has no libx264'}, async () => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'wx-video-test-'))
  const source = path.join(directory, 'big.mp4')
  try {
    // 3 s of noisy 720p at a high quality lands well over the limit.
    execFileSync(ffmpeg, [
      '-hide_banner', '-loglevel', 'error', '-y',
      '-f', 'lavfi', '-i', 'testsrc2=size=1280x720:rate=30,noise=alls=30:allf=t',
      '-f', 'lavfi', '-i', 'sine=frequency=440',
      '-t', '3', '-c:v', 'libx264', '-preset', 'ultrafast', '-crf', '18',
      '-c:a', 'aac', '-shortest', source,
    ])
    const input = fs.readFileSync(source)
    assert.ok(input.length > WECHAT_VIDEO_SEND_LIMIT, `synthetic clip is ${input.length} bytes`)
    const percentUpdates = []
    const result = await fitWechatVideo(input, WECHAT_VIDEO_SEND_LIMIT, undefined, (percent, attempt) => percentUpdates.push([attempt, percent]))
    assert.equal(result.compressed, true)
    assert.equal(result.overLimit, false)
    assert.ok(result.buffer.length <= WECHAT_VIDEO_SEND_LIMIT, `compressed to ${result.buffer.length} bytes`)
    assert.ok(percentUpdates.length > 0, 'compression progress was reported')
    assert.ok(percentUpdates.every(([attempt, percent]) => attempt === 0 && percent >= 0 && percent <= 100))
    assert.equal(percentUpdates[0][1], 0)
    assert.ok(percentUpdates.at(-1)[1] >= 90, `compression progressed to ${percentUpdates.at(-1)[1]}%`)
    const output = path.join(directory, 'fitted.mp4')
    fs.writeFileSync(output, result.buffer)
    const duration = await probeMediaDuration(output)
    assert.ok(Math.abs(duration - 3) < 1, `duration ${duration}`)
  } finally {
    fs.rmSync(directory, {recursive: true, force: true})
  }
})
