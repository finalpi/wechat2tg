/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const {
  WECHAT_LARGE_FILE_THRESHOLD,
  WECHAT_LARGE_FILE_MAX_BYTES,
  shouldUseWechatLargeFileUpload,
  resolveWechatLargeFileTimeoutMs,
  parseWechatLargeFileResponse,
  buildStreamingLargeFileMultipart,
  sendWechatLargeFile,
} = require('../dist/util/WechatLargeFile')

test('shouldUseWechatLargeFileUpload matches only wireType 49 at or above 25MiB-16 threshold', () => {
  assert.equal(shouldUseWechatLargeFileUpload(49, WECHAT_LARGE_FILE_THRESHOLD - 1), false)
  assert.equal(shouldUseWechatLargeFileUpload(49, WECHAT_LARGE_FILE_THRESHOLD), true)
  assert.equal(shouldUseWechatLargeFileUpload(49, 208 * 1024 * 1024), true)
  assert.equal(shouldUseWechatLargeFileUpload(3, 30 * 1024 * 1024), false)
  assert.equal(shouldUseWechatLargeFileUpload(43, 30 * 1024 * 1024), false)
})

test('resolveWechatLargeFileTimeoutMs scales with file size and clamps to 60m', () => {
  assert.equal(resolveWechatLargeFileTimeoutMs(30 * 1024 * 1024, 60_000), 180_000)
  assert.equal(resolveWechatLargeFileTimeoutMs(208 * 1024 * 1024, 60_000), 208 * 2500 + 60_000)
  assert.equal(resolveWechatLargeFileTimeoutMs(1024 * 1024 * 1024, 60_000), 1024 * 2500 + 60_000)
  assert.equal(resolveWechatLargeFileTimeoutMs(2 * 1024 * 1024 * 1024, 60_000), 3_600_000)
})

test('parseWechatLargeFileResponse extracts valid receipt and rejects non-zero responses', () => {
  const receipt = parseWechatLargeFileResponse({
    Code: 0,
    Success: true,
    Data: {
      BaseResponse: {Ret: 0},
      MsgId: 807112129,
      NewMsgId: '1245608994658487821',
      CreateTime: 1796367300,
      ToUserName: 'filehelper',
    },
  }, 'filehelper')
  assert.deepEqual(receipt, {
    newMsgId: '1245608994658487821',
    msgId: '807112129',
    createTime: 1796367300,
    toWxid: 'filehelper',
  })

  assert.throws(() => parseWechatLargeFileResponse({
    Code: -8,
    Success: false,
    Message: 'CDN apply rejected',
  }, 'filehelper'), /CDN apply rejected/)

  assert.throws(() => parseWechatLargeFileResponse({
    Code: 0,
    Success: true,
    Data: {
      BaseResponse: {Ret: -2},
    },
  }, 'filehelper'))
})

test('sendWechatLargeFile posts multipart form to /Msg/SendLargeFileBinary and validates limits', async () => {
  let capturedUrl = ''
  let capturedForm = null
  let capturedOpts = null

  const buf = Buffer.alloc(WECHAT_LARGE_FILE_THRESHOLD)
  const receipt = await sendWechatLargeFile(
    'filehelper',
    'wxid_sender',
    'sample-big.apk',
    buf,
    60_000,
    async (url, body, opts) => {
      capturedUrl = url
      capturedForm = body
      capturedOpts = opts
      return {
        data: {
          Code: 0,
          Success: true,
          Data: {
            BaseResponse: {Ret: 0},
            MsgId: 12345,
            NewMsgId: '987654321012345',
            CreateTime: 1700000001,
            ToUserName: 'filehelper',
          },
        },
      }
    }
  )

  assert.equal(capturedUrl, '/Msg/SendLargeFileBinary')
  assert.equal(capturedForm.get('wxid'), 'wxid_sender')
  assert.equal(capturedForm.get('toWxid'), 'filehelper')
  assert.equal(capturedForm.get('fileName'), 'sample-big.apk')
  assert.equal(capturedForm.get('file').size, buf.length)
  assert.equal(capturedOpts.maxBodyLength, Infinity)
  assert.equal(receipt.newMsgId, '987654321012345')

  await assert.rejects(
    () => sendWechatLargeFile('filehelper', 'wxid_sender', 'too-big.bin', Buffer.alloc(16), 60_000),
    /invalid large file buffer/
  )
  assert.equal(WECHAT_LARGE_FILE_MAX_BYTES, 1024 * 1024 * 1024)
})

test('buildStreamingLargeFileMultipart and sendWechatLargeFile stream disk files with exact Content-Length and progress', async () => {
  const tmpFile = path.join(os.tmpdir(), `wx2tg-stream-test-${process.pid}-${Date.now()}.bin`)
  const payload = Buffer.from('0123456789abcdef'.repeat(4096))
  await fs.promises.writeFile(tmpFile, payload)
  try {
    const progress = []
    const built = buildStreamingLargeFileMultipart({
      wxid: 'wxid_sender',
      toWxid: 'filehelper',
      fileName: 'big-"demo".apk',
      filePath: tmpFile,
      fileSize: payload.length,
      onUploadProgress: (done, total) => progress.push([done, total]),
    })
    const chunks = []
    for await (const c of built.stream) chunks.push(c)
    const wire = Buffer.concat(chunks)
    assert.equal(wire.length, built.contentLength)
    assert.match(built.contentType, /^multipart\/form-data; boundary=/)
    assert(wire.includes(Buffer.from('name="wxid"\r\n\r\nwxid_sender\r\n')))
    assert(wire.includes(Buffer.from('name="toWxid"\r\n\r\nfilehelper\r\n')))
    assert(wire.includes(Buffer.from('filename="big-\\"demo\\".apk"')))
    assert(wire.includes(payload))
    assert.deepEqual(progress.at(-1), [payload.length, payload.length])

    // Reject > 1 GiB without reading file
    await assert.rejects(
      () => sendWechatLargeFile('filehelper', 'wxid_sender', 'huge.iso', {filePath: tmpFile, size: WECHAT_LARGE_FILE_MAX_BYTES + 1}, 60_000),
      /1GB/
    )
  } finally {
    await fs.promises.unlink(tmpFile).catch(() => undefined)
  }
})
