/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const http = require('node:http')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const {once} = require('node:events')
const {createCipheriv, createHash} = require('node:crypto')
const sharp = require('sharp')
const {Message: WxMessage} = require('wx2tg-puppet')

const {getChatHistory} = require('../dist/util/handleMsg')
const {prepareRecordMessage} = require('../dist/util/TelegramRecordMessage')
const {
  decryptRecordEmojiBuffer,
  downloadRecordEmojiBuffer,
  isAllowedRecordEmojiUrl,
  sniffRecordEmojiImage,
} = require('../dist/util/RecordEmoji')
const {streamCdnRecordItem} = require('../dist/util/WechatFileDownload')

const MIN_GIF = Buffer.concat([
  Buffer.from('GIF89a', 'ascii'),
  Buffer.from([0x01, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0x2c, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x02, 0x02, 0x44, 0x01, 0x00, 0x3b]),
])
const MIN_PNG = Buffer.from('89504e470d0a1a0a0000000d4948445200000001000000010802000000907753de', 'hex')
const AES_KEY_HEX = '00112233445566778899aabbccddeeff'
const md5Hex = buf => createHash('md5').update(buf).digest('hex')

function encryptAes128Cbc(plain, keyHex) {
  const key = Buffer.from(keyHex, 'hex')
  const cipher = createCipheriv('aes-128-cbc', key, key)
  return Buffer.concat([cipher.update(plain), cipher.final()])
}

function encryptAes128Ecb(plain, keyHex) {
  const key = Buffer.from(keyHex, 'hex')
  const cipher = createCipheriv('aes-128-ecb', key, null)
  return Buffer.concat([cipher.update(plain), cipher.final()])
}

test('RecordEmoji allowlist permits WeChat/WeCom hosts and blocks private or arbitrary hosts', () => {
  assert.equal(isAllowedRecordEmojiUrl('https://wwfile.work.weixin.qq.com/cgi-bin/download?fileid=1&type=2'), true)
  assert.equal(isAllowedRecordEmojiUrl('http://vweixinf.tc.qq.com/110/20401/stodownload?m=abc'), true)
  assert.equal(isAllowedRecordEmojiUrl('https://emoji.qpic.cn/demo.gif'), true)
  assert.equal(isAllowedRecordEmojiUrl('http://127.0.0.1:8080/secret'), false)
  assert.equal(isAllowedRecordEmojiUrl('https://evil.example/sticker.gif'), false)
  assert.equal(isAllowedRecordEmojiUrl('https://user:pass@emoji.qpic.cn/demo.gif'), false)
})

test('RecordEmoji decrypts WeCom tpurlstring (AES-128-CBC + authkey + &amp; entity), personal cdnurlstring, encrypturlstring, and ECB fallback', async () => {
  const gifMd5 = md5Hex(MIN_GIF)
  const pngMd5 = md5Hex(MIN_PNG)
  const cbcGif = encryptAes128Cbc(MIN_GIF, AES_KEY_HEX)
  const ecbPng = encryptAes128Ecb(MIN_PNG, AES_KEY_HEX)

  assert.equal(sniffRecordEmojiImage(MIN_GIF)?.ext, 'gif')
  assert.equal(sniffRecordEmojiImage(MIN_PNG)?.ext, 'png')
  assert.deepEqual(decryptRecordEmojiBuffer(cbcGif, AES_KEY_HEX, gifMd5)?.buffer, MIN_GIF)
  assert.deepEqual(decryptRecordEmojiBuffer(ecbPng, AES_KEY_HEX, pngMd5)?.buffer, MIN_PNG)
  assert.equal(decryptRecordEmojiBuffer(cbcGif, AES_KEY_HEX, '00000000000000000000000000000000'), undefined)

  // 1. WeCom sticker with entity-encoded URL (&amp;) as seen inside nested recordxml
  let seenUrl = ''
  let seenAuth = ''
  const wecomRes = await downloadRecordEmojiBuffer({
    md5: gifMd5,
    tpUrl: 'https://wwfile.work.weixin.qq.com/cgi-bin/download?fileid=abc&amp;type=2',
    authKey: 'demo-auth-token',
    aesKey: AES_KEY_HEX,
  }, {
    fetchBuffer: async (url, headers) => {
      seenUrl = url
      seenAuth = headers.authkey || ''
      return cbcGif
    },
  })
  assert.equal(seenUrl, 'https://wwfile.work.weixin.qq.com/cgi-bin/download?fileid=abc&type=2')
  assert.equal(seenAuth, 'demo-auth-token')
  assert.equal(wecomRes.ext, 'gif')
  assert.equal(wecomRes.isAnimated, true)
  assert.deepEqual(wecomRes.buffer, MIN_GIF)

  // 2. Personal WeChat plaintext cdnUrl
  const plainRes = await downloadRecordEmojiBuffer({
    md5: gifMd5,
    cdnUrl: 'http://vweixinf.tc.qq.com/110/20401/stodownload?m=1',
  }, {
    fetchBuffer: async () => MIN_GIF,
  })
  assert.equal(plainRes.ext, 'gif')
  assert.deepEqual(plainRes.buffer, MIN_GIF)

  // 3. Personal WeChat fallback from failed cdnUrl to encrypted encryptUrl
  const encRes = await downloadRecordEmojiBuffer({
    md5: gifMd5,
    cdnUrl: 'http://vweixinf.tc.qq.com/expired',
    encryptUrl: 'http://vweixinf.tc.qq.com/encrypted',
    aesKey: AES_KEY_HEX,
  }, {
    fetchBuffer: async url => {
      if (url.includes('expired')) throw new Error('404')
      return cbcGif
    },
  })
  assert.equal(encRes.ext, 'gif')
  assert.deepEqual(encRes.buffer, MIN_GIF)
})

test('getChatHistory and prepareRecordMessage parse datatype=37 stickers and large files across root and multi-level nested records (1 -> 1.2)', async () => {
  const gifMd5 = md5Hex(MIN_GIF)
  const fileMd5 = md5Hex(Buffer.from('nested-large-file-content'))

  // Build 3-level nested WeChat recordinfo XML: root -> nested(1) (direct <recordxml>) -> nested(1.2) (entity-escaped <recordxml>)
  const escapeXml = xml => xml.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;')
  const level2Xml = `<recordinfo>
    <title>三层嵌套记录</title>
    <datalist count="2">
      <dataitem datatype="8" dataid="lvl2-file">
        <sourcename>乙</sourcename>
        <sourcetime>2026-12-06 10:02:00</sourcetime>
        <datatitle>nested-archive.dmg</datatitle>
        <cdndataurl>3057020100044b3049</cdndataurl>
        <cdndatakey>${AES_KEY_HEX}</cdndatakey>
        <datasize>177496523</datasize>
        <fullmd5>${fileMd5}</fullmd5>
      </dataitem>
      <dataitem datatype="37" dataid="lvl2-emoji">
        <sourcename>甲</sourcename>
        <sourcetime>2026-12-06 10:03:00</sourcetime>
        <datadesc>[动画表情]</datadesc>
        <emojiitem>
          <md5>${gifMd5}</md5>
          <tpurlstring>https://wwfile.work.weixin.qq.com/cgi-bin/download?fileid=lvl2&amp;type=2</tpurlstring>
          <authkey>lvl2-auth</authkey>
          <aeskey>${AES_KEY_HEX}</aeskey>
          <uiemoticontype>2</uiemoticontype>
          <uiemoticonwidth>300</uiemoticonwidth>
          <uiemoticonheight>300</uiemoticonheight>
        </emojiitem>
      </dataitem>
    </datalist>
  </recordinfo>`

  const level1Xml = `<recordinfo>
    <title>二层嵌套记录</title>
    <datalist count="2">
      <dataitem datatype="37" dataid="lvl1-emoji">
        <sourcename>甲</sourcename>
        <sourcetime>2026-12-06 10:00:00</sourcetime>
        <datadesc>[动画表情]</datadesc>
        <emojiitem>
          <md5>${gifMd5}</md5>
          <cdnurlstring>http://vweixinf.tc.qq.com/lvl1.gif</cdnurlstring>
          <uiemoticontype>2</uiemoticontype>
        </emojiitem>
      </dataitem>
      <dataitem datatype="17" dataid="lvl1-nest">
        <sourcename>乙</sourcename>
        <sourcetime>2026-12-06 10:01:00</sourcetime>
        <datatitle>三层嵌套记录</datatitle>
        <recordxml>${escapeXml(level2Xml)}</recordxml>
      </dataitem>
    </datalist>
  </recordinfo>`

  const rootXml = `<recordinfo>
    <title>顶层聊天记录</title>
    <datalist count="2">
      <dataitem datatype="17" dataid="root-nest">
        <sourcename>甲</sourcename>
        <sourcetime>2026-12-06 09:50:00</sourcetime>
        <datatitle>二层嵌套记录</datatitle>
        <recordxml>${level1Xml}</recordxml>
      </dataitem>
      <dataitem datatype="37" dataid="root-emoji">
        <sourcename>乙</sourcename>
        <sourcetime>2026-12-06 09:55:00</sourcetime>
        <datadesc>[动画表情]</datadesc>
        <emojiitem>
          <md5>${gifMd5}</md5>
          <tpurlstring><![CDATA[https://wwfile.work.weixin.qq.com/cgi-bin/download?fileid=root&type=2]]></tpurlstring>
          <authkey><![CDATA[root-auth]]></authkey>
          <aeskey>${AES_KEY_HEX}</aeskey>
          <uiemoticontype>2</uiemoticontype>
        </emojiitem>
      </dataitem>
    </datalist>
  </recordinfo>`

  const rootJson = WxMessage.getXmlToJson(rootXml)
  const history = await getChatHistory(
    rootJson,
    {type: () => WxMessage.Type.ChatHistroy, text: () => rootXml},
    WxMessage.Type,
    WxMessage.getXmlToJson,
  )

  // Verify no [未知类型] anywhere in root, level 1, or level 2
  assert.doesNotMatch(history.content, /未知类型/)
  assert.equal(history.attachments.length, 1)
  assert.equal(history.attachments[0].type, 'emoji')
  assert.equal(history.attachments[0].id, '2')
  assert.equal(history.layout.rows[1].imageId, '2')
  assert.equal(history.layout.rows[1].isImageOnly, true)

  // Level 1 nested record ("1")
  assert.equal(history.nestedRecords.length, 1)
  const lvl1 = history.nestedRecords[0]
  assert.equal(lvl1.id, '1')
  assert.doesNotMatch(lvl1.content, /未知类型/)
  assert.equal(lvl1.attachments.length, 1)
  assert.equal(lvl1.attachments[0].type, 'emoji')
  assert.equal(lvl1.attachments[0].payload.cdnUrl, 'http://vweixinf.tc.qq.com/lvl1.gif')

  // Level 2 nested record ("1.2")
  assert.equal(lvl1.nestedRecords.length, 1)
  const lvl2 = lvl1.nestedRecords[0]
  assert.equal(lvl2.id, '1.2')
  assert.doesNotMatch(lvl2.content, /未知类型/)
  assert.equal(lvl2.attachments.length, 2)
  assert.equal(lvl2.attachments[0].type, 'file')
  assert.equal(lvl2.attachments[0].fileName, 'nested-archive.dmg')
  assert.equal(lvl2.attachments[0].payload.dataLen, 177496523)
  assert.equal(lvl2.attachments[1].type, 'emoji')
  assert.equal(lvl2.attachments[1].id, '2')

  // Verify prepareRecordMessage inlines the emoji sticker in level 2 while keeping the file button!
  const previewJpeg = await sharp({create: {width: 4, height: 4, channels: 3, background: 'white'}}).jpeg().toBuffer()
  const preparedLvl2 = await prepareRecordMessage(
    lvl2.layout,
    lvl2.attachments,
    async att => (att.type === 'emoji' ? previewJpeg : undefined),
    html => html,
  )
  assert(preparedLvl2, 'expected rich message for level 2 nested record')
  const rich = JSON.parse(preparedLvl2.payload.rich_message)
  assert.match(rich.html, /tg:\/\/photo\?id=img_2/)
  assert.deepEqual(preparedLvl2.remaining.map(a => a.id), ['1'])
  assert.equal(preparedLvl2.remaining[0].type, 'file')
})

test('streamCdnRecordItem uses fast binary octet-stream (disk & memory) with progress and falls back to JSON for older servers', {timeout: 15000}, async t => {
  const payload = Buffer.alloc(64 * 1024, 0x5a)
  const payloadMd5 = md5Hex(payload)
  let mode = 'binary'
  let lastAccept = ''

  const server = http.createServer((req, res) => {
    lastAccept = req.headers.accept || ''
    req.resume()
    req.on('end', () => {
      if (mode === 'binary') {
        res.writeHead(200, {
          'Content-Type': 'application/octet-stream',
          'Content-Length': String(payload.length),
        })
        // Stream in 2 chunks to exercise incremental progress reporting
        res.write(payload.subarray(0, 32 * 1024))
        setTimeout(() => res.end(payload.subarray(32 * 1024)), 10)
      } else if (mode === 'json') {
        res.writeHead(200, {'Content-Type': 'application/json'})
        res.end(JSON.stringify({Code: 0, Success: true, Data: {Image: payload.toString('base64')}}))
      } else if (mode === 'busy') {
        res.writeHead(503, {'Content-Type': 'text/plain'})
        res.end('file download busy')
      }
    })
  })
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  t.after(async () => {
    server.closeAllConnections()
    await new Promise(resolve => server.close(resolve))
  })
  const baseURL = `http://127.0.0.1:${server.address().port}`
  const tmpDir = await fs.promises.mkdtemp(path.join(os.tmpdir(), 'wx-rec-fast-'))
  t.after(async () => fs.promises.rm(tmpDir, {recursive: true, force: true}))

  // 1. Disk-backed binary stream (> streamThresholdBytes)
  const progressEvents = []
  const diskRes = await streamCdnRecordItem(baseURL, {Wxid: 'owner', DataType: 8, DataSize: payload.length, FullMd5: payloadMd5}, {
    size: payload.length,
    md5: payloadMd5,
    streamToDir: tmpDir,
    streamThresholdBytes: 1024,
    onProgress: (done, total) => progressEvents.push([done, total]),
  })
  assert.equal(lastAccept, 'application/octet-stream')
  assert(diskRes.filePath && fs.existsSync(diskRes.filePath))
  assert.equal(diskRes.size, payload.length)
  assert.deepEqual(await fs.promises.readFile(diskRes.filePath), payload)
  assert(progressEvents.length >= 2)
  assert.deepEqual(progressEvents[progressEvents.length - 1], [payload.length, payload.length])
  await diskRes.cleanup()
  assert.equal(fs.existsSync(diskRes.filePath), false)

  // 2. In-memory binary stream
  const memRes = await streamCdnRecordItem(baseURL, {Wxid: 'owner', DataType: 8, DataSize: payload.length, FullMd5: payloadMd5}, {
    size: payload.length,
    md5: payloadMd5,
  })
  assert.deepEqual(memRes.buffer, payload)

  // 3. Seamless JSON fallback when older server ignores Accept: application/octet-stream
  mode = 'json'
  const jsonRes = await streamCdnRecordItem(baseURL, {Wxid: 'owner', DataType: 8, DataSize: payload.length, FullMd5: payloadMd5}, {
    size: payload.length,
    md5: payloadMd5,
  })
  assert.equal(lastAccept, 'application/octet-stream')
  assert.deepEqual(jsonRes.buffer, payload)

  // 4. Busy 503 produces a clean user-facing error
  mode = 'busy'
  await assert.rejects(
    () => streamCdnRecordItem(baseURL, {Wxid: 'owner', DataType: 8, DataSize: payload.length, FullMd5: payloadMd5}, {
      size: payload.length,
      md5: payloadMd5,
    }),
    /通道忙/,
  )
})
