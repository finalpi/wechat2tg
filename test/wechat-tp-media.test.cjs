/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const crypto = require('node:crypto')
const {
  validateTpMediaUrl,
  parseWechatTpMediaCandidates,
  fetchWechatTpMedia,
  tryDownloadWechatTpMedia,
} = require('../dist/util/WechatTpMedia')

function encryptAesEcb(plain, keyHex) {
  const cipher = crypto.createCipheriv('aes-128-ecb', Buffer.from(keyHex, 'hex'), null)
  return Buffer.concat([cipher.update(plain), cipher.final()])
}

function makeRangeFetcher(mapByUrl, expectedAuthKey) {
  const rangesSeen = []
  const fetcher = async (url, headers) => {
    assert.equal(headers.authkey, expectedAuthKey)
    assert.equal(headers['Accept-Encoding'], 'identity')
    const entry = mapByUrl[url]
    if (!entry) return {status: 404, headers: {}, body: Buffer.alloc(0)}
    if (entry.status && entry.status !== 206 && entry.status !== 200) {
      return {status: entry.status, headers: entry.headers || {}, body: Buffer.alloc(0)}
    }
    const m = String(headers.Range || '').match(/^bytes=(\d+)-(\d+)$/)
    assert(m, `missing Range header: ${headers.Range}`)
    rangesSeen.push(headers.Range)
    const start = Number(m[1])
    const end = Math.min(Number(m[2]), entry.cipher.length - 1)
    const slice = entry.cipher.subarray(start, end + 1)
    return {
      status: 206,
      headers: {
        'x-errno': '0',
        'content-range': `bytes ${start}-${end}/${entry.cipher.length}`,
        'content-length': String(slice.length),
      },
      body: slice,
    }
  }
  return {fetcher, rangesSeen}
}

test('tryDownloadWechatTpMedia downloads multi-chunk OpenIM file with strict size and MD5 verification', async () => {
  const keyHex = '00112233445566778899aabbccddeeff'
  const authKey = '0A2B6F4E2D4D77415141414141'
  const plain = crypto.randomBytes(600 * 1024 + 123) // > 512 KiB -> 2 ranged 206 requests
  const md5 = crypto.createHash('md5').update(plain).digest('hex')
  const cipher = encryptAesEcb(plain, keyHex)
  const url = 'https://wwfile.work.weixin.qq.com/cgi-bin/download?f=abc&t=def&p=5'

  const xml = `25984981846857729@openim:
<msg>
  <appmsg appid="" sdkver="0">
    <title><![CDATA[demo_report.mov]]></title>
    <type>6</type>
    <appattach>
      <totallen><![CDATA[${plain.length}]]></totallen>
      <attachid></attachid>
      <fileext><![CDATA[mov]]></fileext>
      <cdnattachurl></cdnattachurl>
      <aeskey><![CDATA[${keyHex}]]></aeskey>
      <encryver>0</encryver>
      <tpurl><![CDATA[${url}]]></tpurl>
      <tpauthkey><![CDATA[${authKey}]]></tpauthkey>
    </appattach>
    <md5><![CDATA[${md5}]]></md5>
  </appmsg>
</msg>`

  const {fetcher, rangesSeen} = makeRangeFetcher({[url]: {cipher}}, authKey)
  const progressCalls = []
  const box = await tryDownloadWechatTpMedia(xml, 'file', fetcher, (done, total) => progressCalls.push([done, total]))
  assert(box)
  assert.equal(box.name, 'demo_report.mov')
  const out = await box.toBuffer()
  assert.equal(Buffer.compare(out, plain), 0)
  assert.equal(rangesSeen.length, 2)
  assert.equal(rangesSeen[0], 'bytes=0-524287')
  assert(progressCalls.length >= 2)
  assert.equal(progressCalls.at(-1)[0], cipher.length)
})

test('fetchWechatTpMedia downloads multi-chunk OpenIM files concurrently across 4 workers', async () => {
  const keyHex = '00112233445566778899aabbccddeeff'
  const authKey = '0A2B6F4E2D4D77415141414141'
  const plain = crypto.randomBytes(2200 * 1024 + 55) // 5 x 512 KiB chunks -> chunk 0 + 4 parallel chunks
  const md5 = crypto.createHash('md5').update(plain).digest('hex')
  const cipher = encryptAesEcb(plain, keyHex)
  const url = 'https://wwfile.work.weixin.qq.com/cgi-bin/download?f=par&t=tok&p=5'

  let inFlight = 0
  let maxInFlight = 0
  const base = makeRangeFetcher({[url]: {cipher}}, authKey)
  const delayedFetcher = async (u, h, timeout, maxBytes) => {
    inFlight++
    if (inFlight > maxInFlight) maxInFlight = inFlight
    await new Promise(r => setTimeout(r, 20))
    try {
      return await base.fetcher(u, h, timeout, maxBytes)
    } finally {
      inFlight--
    }
  }
  const result = await fetchWechatTpMedia({
    kind: 'file',
    url,
    authKey,
    aesKeyHex: keyHex,
    fileName: 'parallel.bin',
    expectedBytes: plain.length,
    expectedMd5: md5,
    strictSize: true,
  }, delayedFetcher)
  assert.equal(Buffer.compare(result.buffer, plain), 0)
  assert.equal(result.md5, md5)
  assert(maxInFlight >= 2, `expected concurrent workers, got maxInFlight=${maxInFlight}`)

  // Verify disk-backed streaming mode writes exact decrypted bytes without holding full Buffer in RAM
  const fs = require('node:fs'), os = require('node:os'), path = require('node:path')
  const tmpDir = path.join(os.tmpdir(), `wx2tg-tp-disk-${process.pid}-${Date.now()}`)
  try {
    const streamed = await fetchWechatTpMedia({
      kind: 'file',
      url,
      authKey,
      aesKeyHex: keyHex,
      fileName: 'parallel-disk.bin',
      expectedBytes: plain.length,
      expectedMd5: md5,
      strictSize: true,
    }, base.fetcher, undefined, {streamToDir: tmpDir, streamThresholdBytes: 512 * 1024})
    assert(streamed.filePath && fs.existsSync(streamed.filePath))
    assert.equal(streamed.buffer.length, 0)
    assert.equal(streamed.size, plain.length)
    assert.equal(streamed.md5, md5)
    assert.equal(Buffer.compare(await fs.promises.readFile(streamed.filePath), plain), 0)
    await streamed.cleanup()
    assert.equal(fs.existsSync(streamed.filePath), false)
  } finally {
    await fs.promises.rm(tmpDir, {recursive: true, force: true}).catch(() => undefined)
  }
})

test('tryDownloadWechatTpMedia parses OpenIM image XML (&amp; entities), prefers HD, falls back to tpurl, and sniffs PNG/JPG', async () => {
  const keyHex = 'fedcba98765432100123456789abcdef'
  const thumbKeyHex = '11112222333344445555666677778888'
  const authKey = '0A2B6F4E2D4D77415141'
  const pngPlain = Buffer.concat([Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), crypto.randomBytes(4096)])
  const jpgPlain = Buffer.concat([Buffer.from([0xff, 0xd8, 0xff, 0xe0]), crypto.randomBytes(2048)])
  const hdUrl = 'https://wwfile.work.weixin.qq.com/cgi-bin/download?f=img1&t=tok&p=1'
  const stdUrl = 'https://wwfile.work.weixin.qq.com/cgi-bin/download?f=img1&t=tok&p=2'
  const thumbUrl = 'https://wwfile.work.weixin.qq.com/cgi-bin/download?f=img1&t=tok&p=3'

  const xml = `<?xml version="1.0"?>
<msg>
  <img aeskey="${keyHex}" encryver="0" cdnmidimgurl="" length="0"
       tpthumburl="${thumbUrl.replace(/&/g, '&amp;')}" tpthumblength="100" tpthumbaeskey="${thumbKeyHex}"
       tpurl="${stdUrl.replace(/&/g, '&amp;')}" tplength="${jpgPlain.length}"
       tpauthkey="${authKey}"
       tphdurl="${hdUrl.replace(/&/g, '&amp;')}" tphdlength="${pngPlain.length}" />
</msg>`

  // Case 1: HD succeeds -> returns PNG
  const {fetcher: f1} = makeRangeFetcher({[hdUrl]: {cipher: encryptAesEcb(pngPlain, keyHex)}}, authKey)
  const box1 = await tryDownloadWechatTpMedia(xml, 'image', f1)
  assert.equal(box1.name, 'wecom-image.png')
  assert.equal(Buffer.compare(await box1.toBuffer(), pngPlain), 0)

  // Case 2: HD returns 404 -> falls back to tpurl -> returns JPG
  const {fetcher: f2} = makeRangeFetcher({
    [hdUrl]: {status: 404},
    [stdUrl]: {cipher: encryptAesEcb(jpgPlain, keyHex)},
  }, authKey)
  const box2 = await tryDownloadWechatTpMedia(xml, 'image', f2)
  assert.equal(box2.name, 'wecom-image.jpg')
  assert.equal(Buffer.compare(await box2.toBuffer(), jpgPlain), 0)
})

test('WechatTpMedia enforces SSRF host allowlist, x-errno, integrity checks, and ignores ordinary WeChat XML', async () => {
  assert.throws(() => validateTpMediaUrl('http://wwfile.work.weixin.qq.com/cgi-bin/download?f=1'), /不允许|不在允许列表/)
  assert.throws(() => validateTpMediaUrl('https://evil.example.com/cgi-bin/download?f=1'), /不在允许列表/)
  assert.throws(() => validateTpMediaUrl('https://127.0.0.1/cgi-bin/download?f=1'), /不在允许列表/)

  // Ordinary WeChat XML without tpurl returns empty candidates -> undefined
  const normalXml = '<msg><img aeskey="00112233445566778899aabbccddeeff" cdnmidimgurl="305f020100" length="1234" /></msg>'
  assert.equal(parseWechatTpMediaCandidates(normalXml, 'image').length, 0)
  assert.equal(await tryDownloadWechatTpMedia(normalXml, 'image'), undefined)

  // Reject non-zero x-errno
  const keyHex = '00112233445566778899aabbccddeeff'
  await assert.rejects(() => fetchWechatTpMedia({
    kind: 'file',
    url: 'https://wwfile.work.weixin.qq.com/cgi-bin/download?f=1',
    authKey: 'AUTHKEY123',
    aesKeyHex: keyHex,
  }, async () => ({
    status: 200,
    headers: {'x-errno': '-1'},
    body: Buffer.alloc(16),
  })), /x-errno=-1/)

  // Reject MD5 mismatch
  const plain = Buffer.from('hello enterprise wechat')
  const cipher = encryptAesEcb(plain, keyHex)
  await assert.rejects(() => fetchWechatTpMedia({
    kind: 'file',
    url: 'https://wwfile.work.weixin.qq.com/cgi-bin/download?f=1',
    authKey: 'AUTHKEY123',
    aesKeyHex: keyHex,
    expectedBytes: plain.length,
    expectedMd5: '0'.repeat(32),
    strictSize: true,
  }, async () => ({
    status: 200,
    headers: {'x-errno': '0'},
    body: cipher,
  })), /MD5 校验失败/)
})
