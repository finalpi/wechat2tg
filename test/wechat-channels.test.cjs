/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const {Readable} = require('node:stream')
const {
  parseFinderFeedXml,
  createIsaac64Keystream,
  decryptWechatChannelsBuffer,
  createChannelsDecryptTransform,
  hasMp4FtypMagic,
  selectChannelsDownloadTarget,
  formatChannelsCaption,
  formatChannelsProgressCaption,
  buildWechatChannelsPreview,
  WECHAT_CHANNELS_ENC_LEN,
} = require('../dist/util/WechatChannels')

test('parseFinderFeedXml preserves 64-bit objectId without float precision loss and unescapes media URLs', () => {
  const xml = `<?xml version="1.0"?>
  <msg>
    <appmsg>
      <type>51</type>
      <finderFeed>
        <objectId>15061030384696432870</objectId>
        <objectNonceId>nonce_123_abc</objectNonceId>
        <feedType>4</feedType>
        <nickname>示例频道 &amp; 官方</nickname>
        <username>v2_synthetic@finder</username>
        <desc><![CDATA[标题内容 <测试> #标签]]></desc>
        <mediaCount>1</mediaCount>
        <mediaList>
          <media>
            <mediaType>4</mediaType>
            <url>http://wxapp.tc.qq.com/251/20302/stodownload?a=1&amp;b=2</url>
            <thumbUrl>https://wxapp.tc.qq.com/251/20304/stodownload?t=1&amp;s=2</thumbUrl>
            <coverUrl>https://wxapp.tc.qq.com/251/20304/stodownload?c=1&amp;s=2</coverUrl>
            <width>1080.0</width>
            <height>1920.0</height>
            <videoPlayDuration>27</videoPlayDuration>
          </media>
        </mediaList>
      </finderFeed>
    </appmsg>
  </msg>`

  const parsed = parseFinderFeedXml(xml)
  assert.ok(parsed)
  assert.equal(parsed.isLive, false)
  assert.equal(parsed.objectId, '15061030384696432870')
  assert.equal(parsed.objectNonceId, 'nonce_123_abc')
  assert.equal(parsed.feedType, 4)
  assert.equal(parsed.nickname, '示例频道 & 官方')
  assert.equal(parsed.desc, '标题内容 <测试> #标签')
  assert.equal(parsed.mediaList.length, 1)
  assert.equal(parsed.mediaList[0].url, 'http://wxapp.tc.qq.com/251/20302/stodownload?a=1&b=2')
  assert.equal(parsed.mediaList[0].thumbUrl, 'https://wxapp.tc.qq.com/251/20304/stodownload?t=1&s=2')
  assert.equal(parsed.mediaList[0].videoPlayDuration, 27)
})

test('parseFinderFeedXml parses finderLive cards cleanly', () => {
  const xml = `<msg><appmsg><type>63</type><finderLive>
    <objectId>9988776655443322110</objectId>
    <nickname>直播间作者</nickname>
    <desc>正在直播</desc>
    <coverUrl>https://wxapp.tc.qq.com/live/cover.jpg?a=1&amp;b=2</coverUrl>
  </finderLive></appmsg></msg>`
  const parsed = parseFinderFeedXml(xml)
  assert.ok(parsed)
  assert.equal(parsed.isLive, true)
  assert.equal(parsed.objectId, '9988776655443322110')
  assert.equal(parsed.nickname, '直播间作者')
  assert.equal(parsed.mediaList[0].coverUrl, 'https://wxapp.tc.qq.com/live/cover.jpg?a=1&b=2')
})

test('ISAAC-64 keystream matches verified WeChat Channels vector and streaming decrypt only XORs first 128 KiB', async () => {
  const encryptedHeader = Buffer.from('65acb03a52ca15150d24905212201af4', 'hex')
  const decrypted = decryptWechatChannelsBuffer(encryptedHeader, '1274370112')
  assert.equal(decrypted.toString('hex'), '000000206674797069736f6d00000200')
  assert.equal(hasMp4FtypMagic(decrypted), true)

  // Round-trip streaming test spanning past 131072 bytes with arbitrary chunk boundaries
  const key = '1408037814'
  const ks = createIsaac64Keystream(key, WECHAT_CHANNELS_ENC_LEN)
  const plain = Buffer.alloc(WECHAT_CHANNELS_ENC_LEN + 4096)
  Buffer.from('000000206674797069736f6d00000200', 'hex').copy(plain, 0)
  for (let i = 16; i < plain.length; i++) plain[i] = i & 0xff

  const cipher = Buffer.from(plain)
  for (let i = 0; i < WECHAT_CHANNELS_ENC_LEN; i++) cipher[i] ^= ks[i]

  const chunks = []
  for (let pos = 0; pos < cipher.length; pos += 4099) {
    chunks.push(cipher.subarray(pos, Math.min(cipher.length, pos + 4099)))
  }
  const transform = createChannelsDecryptTransform(key, WECHAT_CHANNELS_ENC_LEN)
  const outChunks = []
  await new Promise((resolve, reject) => {
    Readable.from(chunks)
      .pipe(transform)
      .on('data', chunk => outChunks.push(chunk))
      .on('end', resolve)
      .on('error', reject)
  })
  const restored = Buffer.concat(outChunks)
  assert.equal(restored.equals(plain), true)
})

test('selectChannelsDownloadTarget prefers highest fitting H.264 spec and appends X-snsvideoflag', () => {
  const target = selectChannelsDownloadTarget({
    url: 'http://wxapp.tc.qq.com/251/20302/stodownload?encfilekey=abc',
    urlToken: '&token=xyz',
    mediaType: 4,
    videoPlayLen: 27,
    width: 1080,
    height: 1920,
    decodeKey: '1274370112',
    specs: [
      {fileFormat: 'xWT156', codingFormat: 'h265', width: 720, height: 1280, videoBitrate: 346, levelOrder: 100},
      {fileFormat: 'xWR112', codingFormat: 'h264', width: 720, height: 1280, videoBitrate: 542, levelOrder: 200},
      {fileFormat: 'xWR111', codingFormat: 'h264', width: 720, height: 1280, videoBitrate: 650, levelOrder: 100},
    ],
  }, 48 * 1024 * 1024)

  assert.ok(target)
  assert.equal(target.fileFormat, 'xWR111')
  assert.equal(target.url, 'http://wxapp.tc.qq.com/251/20302/stodownload?encfilekey=abc&token=xyz&X-snsvideoflag=xWR111')
  assert.equal(target.width, 720)
  assert.equal(target.height, 1280)
  assert.equal(target.isEncrypted, true)
})

test('formatChannelsCaption produces clean, minimal HTML with expandable blockquote for long descriptions', () => {
  const shortCaption = formatChannelsCaption('<a href="https://wx.invalid">好友</a>', {
    nickname: '示例频道',
    desc: '一段简短的描述 <测试>',
    durationSec: 27,
    isVideo: true,
    isFallback: false,
  })
  assert.equal(shortCaption, '<a href="https://wx.invalid">好友</a>\n<b>示例频道</b> · <code>视频号</code>\n一段简短的描述 &lt;测试&gt;')

  const longDesc = '很长的视频描述'.repeat(30)
  const longCaption = formatChannelsCaption('', {
    nickname: '示例频道',
    desc: longDesc,
    durationSec: 95,
    isVideo: true,
    isFallback: true,
  })
  assert.match(longCaption, /^<b>示例频道<\/b> · <code>视频号 · 1:35<\/code>\n<blockquote expandable>/)
  assert.match(longCaption, /<\/blockquote>$/)

  const liveCaption = formatChannelsCaption('', {
    nickname: '直播间',
    desc: '开播啦',
    isLive: true,
  })
  assert.equal(liveCaption, '<b>直播间</b> · <code>视频号直播</code>\n开播啦')

  const progressCaption = formatChannelsProgressCaption('<b>示例频道</b> · <code>视频号 · 0:27</code>\n精彩内容', {
    stageLabel: '正在下载并解密视频…',
    percent: 42,
    transferredBytes: 1024 * 1024,
    totalBytes: 2 * 1024 * 1024,
  })
  assert.match(progressCaption, /⏳ 正在下载并解密视频…\n<code>\[████░░░░░░\] 42% \(1\.0 MB \/ 2\.0 MB\)<\/code>$/)
})

test('buildWechatChannelsPreview builds photo preview card with resolve button without fetching video', async () => {
  const xml = `<msg><appmsg><type>51</type><finderFeed>
    <objectId>15061030384696432870</objectId>
    <feedType>4</feedType>
    <nickname>示例频道</nickname>
    <desc>测试简介</desc>
    <mediaList><media><mediaType>4</mediaType><thumbUrl>https://wxapp.tc.qq.com/251/20304/stodownload?a=1</thumbUrl><videoPlayDuration>27</videoPlayDuration></media></mediaList>
  </finderFeed></appmsg></msg>`
  const preview = await buildWechatChannelsPreview(xml, '', {
    downloadCover: async () => Buffer.from([0xff, 0xd8, 0xff]),
  })
  assert.ok(preview)
  assert.equal(preview.kind, 'photo')
  assert.equal(preview.canResolveVideo, true)
  assert.equal(preview.caption, '<b>示例频道</b> · <code>视频号 · 0:27</code>\n测试简介')
})
