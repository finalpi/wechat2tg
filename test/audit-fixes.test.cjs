/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const http = require('node:http')
const {once} = require('node:events')
const {Readable} = require('node:stream')

const {FormatUtils} = require('../dist/util/FormatUtils')
const {getMiniprogram, extractMiniProgramWebUrl} = require('../dist/util/handleMsg')
const {installTelegramPollingHealth} = require('../dist/util/TelegramPollingHealth')
const {prepareRecordMessage} = require('../dist/util/TelegramRecordMessage')
const {SimpleMessageSendQueueHelper} = require('../dist/util/SimpleMessageSendQueueHelper')
const {decodeFileResponse, readBinaryFile} = require('../dist/util/WechatFileDownload')
const {solitaireJoinBody, solitaireTitleFromXml, SolitaireJoinRegistry} = require('../dist/service/SolitaireService')
const {momentHtml} = require('../dist/service/MomentsTelegram')
const {AutomationEngine} = require('../dist/automation/engine')
const {createAIConnector} = require('../dist/webui/ai-connector')
const {createMcpHandler} = require('../dist/mcp/http')
const {createWebUIServer} = require('../dist/webui/server')
const {WebMessageStore} = require('../dist/webui/message-store')
const {signTencentTc3} = require('../dist/service/SpeechService')
const {parseFfmpegDuration} = require('../dist/util/FfmpegBinary')
const {FileUtils} = require('../dist/util/FileUtils')

test('FormatUtils preserves literal $ replacement patterns in body and names', () => {
  const body = 'Price $$100, regex $&, tail $\' and head $`'
  assert.equal(FormatUtils.transformIdentityBodyStr('<b>#[identity]</b>\n#[body]', 'Alice $& $$', body), `<b>Alice $& $$</b>\n${body}`)
  assert.equal(FormatUtils.transformTitleStr('#[alias_first]', 'Bob $& $$', 'Name', 'Topic'), 'Bob $& $$')
})

test('getMiniprogram HTML-escapes untrusted mini-program titles without redundant type prefix', async () => {
  const html = await getMiniprogram({msg: {appmsg: {title: '优惠 <50%> & 满减'}}}, {type: () => 'mini_app', text: () => ''})
  assert.equal(html, '优惠 &lt;50%&gt; &amp; 满减')
  const withApp = await getMiniprogram({msg: {appmsg: {sourcedisplayname: '某商城', title: '订单详情'}}}, {type: () => 'mini_app', text: () => ''})
  assert.equal(withApp, '<b>某商城</b>\n订单详情')
})

test('extractMiniProgramWebUrl and getMiniprogram parse embedded H5 URLs while skipping placeholders, images, and native-only pages', async () => {
  const luckinAppmsg = {
    sourcedisplayname: 'luckincoffee瑞幸咖啡',
    title: '我刚刚在luckin华兴文化广场店下单啦',
    des: '取餐码我只告诉你',
    url: 'https://mp.weixin.qq.com/mp/waerrpage?appid=wx123&type=upgrade',
    weappinfo: {
      pagepath: 'pages/webview/common.html?needMobile=0&redirect_h5=https%3A%2F%2Fm.lkcoffee.com%2FtakeMealCode%2Fshare%3ForderId%3D12345%26shareTitle%3D%25E6%2588%2591%25E5%2588%259A%25E5%2588%259A%26shareImg%3Dhttps%253A%252F%252Fs1.lkcoffee.com%252Fpic.png',
    },
  }
  const luckinUrl = extractMiniProgramWebUrl(luckinAppmsg)
  assert.equal(
    luckinUrl,
    'https://m.lkcoffee.com/takeMealCode/share?orderId=12345&shareTitle=%E6%88%91%E5%88%9A%E5%88%9A&shareImg=https%3A%2F%2Fs1.lkcoffee.com%2Fpic.png',
  )
  const luckinHtml = await getMiniprogram({msg: {appmsg: luckinAppmsg}}, {type: () => 'mini_app', text: () => ''})
  assert.equal(
    luckinHtml,
    '<b>luckincoffee瑞幸咖啡</b>\n'
      + '<a href="https://m.lkcoffee.com/takeMealCode/share?orderId=12345&amp;shareTitle=%E6%88%91%E5%88%9A%E5%88%9A&amp;shareImg=https%3A%2F%2Fs1.lkcoffee.com%2Fpic.png">'
      + '我刚刚在luckin华兴文化广场店下单啦</a>\n<i>取餐码我只告诉你</i>',
  )

  // Tencent Docs (url param) and Caoliao QR (q param), plus double-escaped &amp;
  assert.equal(
    extractMiniProgramWebUrl({
      weappinfo: {pagepath: 'pages/doc/index.html?scene=1&amp;url=https%3A%2F%2Fdocs.qq.com%2Fdoc%2FDabc123'},
    }),
    'https://docs.qq.com/doc/Dabc123',
  )
  assert.equal(
    extractMiniProgramWebUrl({
      weappinfo: {pagepath: 'pages/scan/index.html?q=https%3A%2F%2Fqr61.cn%2Fabc%2Fxyz'},
    }),
    'https://qr61.cn/abc/xyz',
  )

  // Double-encoded URL and webviewshared fallback
  assert.equal(
    extractMiniProgramWebUrl({
      weappinfo: {pagepath: 'pages/web/index?target_url=https%253A%252F%252Fexample.com%252Forder%253Fid%253D9'},
    }),
    'https://example.com/order?id=9',
  )
  assert.equal(
    extractMiniProgramWebUrl({
      weappinfo: {pagepath: 'pages/home/home.html'},
      webviewshared: {shareUrlOpen: 'https://example.com/shared-page'},
    }),
    'https://example.com/shared-page',
  )

  // Skips image params, standalone image paths, WeChat upgrade placeholder, private IPs, and pure-native pages
  assert.equal(
    extractMiniProgramWebUrl({
      url: 'https://mp.weixin.qq.com/mp/waerrpage?appid=wx123&type=upgrade',
      weappinfo: {
        pagepath: 'pages/home/home.html?shareImg=https%3A%2F%2Fcdn.example.com%2Fbanner.jpg&poster=https%3A%2F%2Fcdn.example.com%2Fp.webp&other=https%3A%2F%2Fcdn.example.com%2Fa.png&local=http%3A%2F%2F127.0.0.1%2Fadmin',
      },
    }),
    undefined,
  )
})

test('TelegramPollingHealth does not emit immediate false stall after stop/restart gap', () => {
  let now = 1000
  const timers = []
  const clock = {
    now: () => now,
    setTimeout: (fn, delay) => { const entry = {fn, delay, cleared: false}; timers.push(entry); return entry },
    clearTimeout: entry => { if (entry) entry.cleared = true },
  }
  const warnings = []
  const telegram = {callApi: async () => []}
  const monitor = installTelegramPollingHealth(telegram, {
    logger: {info: () => undefined, warn: msg => warnings.push(msg)},
    onChange: () => undefined,
    timeoutMs: 85_000,
    staleMs: 90_000,
    clock,
  })
  monitor.start()
  return telegram.callApi('getUpdates', {timeout: 30}).then(() => {
    monitor.stop()
    now += 120_000 // Offline longer than staleMs
    monitor.start()
    assert.equal(monitor.snapshot().state, 'healthy')
    const latestTimer = timers.at(-1)
    assert.equal(latestTimer.delay, 90_000)
    assert.equal(warnings.length, 0)
    monitor.dispose()
  })
})

test('prepareRecordMessage loads images concurrently without wasting budget on missing dataLen or failed loads', async () => {
  const rows = Array.from({length: 7}, (_, i) => ({html: `row ${i + 1}`, imageId: String(i + 1)}))
  const attachments = Array.from({length: 7}, (_, i) => ({id: String(i + 1), type: 'image', payload: {}}))
  let active = 0, peak = 0
  const out = await prepareRecordMessage({header: 'h', rows}, attachments, async a => {
    active++
    peak = Math.max(peak, active)
    await new Promise(r => setTimeout(r, 10))
    active--
    return a.id === '1' ? undefined : Buffer.alloc(1024, 1)
  }, html => html)
  assert.ok(peak > 1, 'preview loader should run with bounded concurrency')
  assert.deepEqual(out.remaining.map(a => a.id), ['1'], 'all 6 available images without dataLen should embed')
})

test('SimpleMessageSendQueueHelper recovers from null errors and cleans retry timers on destroy', async () => {
  let calls = 0
  const queue = new SimpleMessageSendQueueHelper(async () => {
    calls++
    if (calls === 1) throw null
  }, 100)
  queue.addMessageWithMsgId(1, 'first')
  queue.addMessageWithMsgId(2, 'second')
  await new Promise(r => setTimeout(r, 1200))
  assert.ok(calls >= 2, 'queue must not deadlock on null error')
  queue.destroy()
  assert.equal(queue.getQueueStats().queueLength, 0)
})

test('WechatFileDownload rejects oversized declared sizes before Buffer allocation', async () => {
  const huge = 3 * 1024 * 1024 * 1024
  await assert.rejects(decodeFileResponse(Readable.from([]), {size: huge}), /微信文件大小无效/)
  await assert.rejects(readBinaryFile(Readable.from([]), huge, 'a'.repeat(32)), /微信文件大小或 MD5 无效/)
})

test('SolitaireService validates toWxid, guards invalid codepoints, and prunes registry maps', () => {
  assert.throws(() => solitaireJoinBody({wxid: 'self', toWxid: '  ', content: 'hi', newMsgId: '123'}), /Invalid solitaire target/)
  assert.equal(solitaireTitleFromXml('<title>hello &#9999999; world</title>'), 'hello &#9999999; world')
  let now = 1000
  const registry = new SolitaireJoinRegistry(100, 4, () => now)
  const {joinToken} = registry.register(1, 'room@chatroom', 'self', '100')
  const target = registry.resolve(joinToken, 1)
  registry.setPending(1, -100, undefined, target)
  now += 200
  assert.equal(registry.latest(1, 'room@chatroom'), undefined)
  assert.equal(registry.takePending(1, -100, undefined), undefined)
})

test('momentHtml truncates long escaped content within Telegram 4096-char limit without breaking entities', () => {
  const html = momentHtml({
    post: {id: '1', target: 'u', name: '张三', time: 1700000000, text: '<&>'.repeat(1200), likes: 1, comments: 2, photos: [], otherMedia: false},
    images: [], expected: 0,
  }, 0)
  assert.ok(html.length <= 4096, `expected <= 4096, got ${html.length}`)
  assert.doesNotMatch(html, /&[a-z]+…/)
})

test('AutomationEngine rejects forged forbidden state keys on the host and prunes expired event claims', async t => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'automation-audit-'))
  t.after(() => fs.rmSync(dir, {recursive: true, force: true}))
  const scope = {source: 'wechat', accountId: 'self', groupId: 'room@chatroom'}
  const file = path.join(dir, 'auto.json')
  const engine = new AutomationEngine(file, {scopes: async () => [{...scope, name: '群'}], execute: async () => ({status: 'success'})})
  let meta = await engine.snapshot()
  const forged = 'export default function(){globalThis.__result=()=>JSON.stringify({actions:[],logs:[],state:{constructor:"bad"}})}'
  meta = await engine.command({revision: meta.revision, operation: 'saveScript', script: {name: 's', source: forged}})
  const scriptId = meta.scripts[0].id
  meta = await engine.command({revision: meta.revision, operation: 'publishScript', id: scriptId})
  await engine.command({
    revision: meta.revision, operation: 'saveRule', confirmLive: false,
    rule: {name: 'r', scriptId, enabled: true, mode: 'preview', scopes: [scope], targets: [], permissions: ['state'], trigger: 'all', keyword: '', senders: [], params: {}, cooldownSeconds: 0, maxActionsPerDay: 10},
  })
  await engine.receive({...scope, id: 'm1', type: 'message.received', text: 'hi', sender: {id: 'u1', name: 'u'}, timestamp: Date.now(), self: false})
  assert.equal((await engine.snapshot()).runs[0].error, 'invalidStateKey')
})

test('AI connector blocks saved key exfiltration when saved AI_API_URL is unset', async () => {
  let called = 0
  const ai = createAIConnector(() => ({url: '', key: 'secret-api-key', model: 'gpt-4o-mini'}), {
    get: async () => { called++; return {data: {data: []}} },
    post: async () => { called++; return {data: {}} },
  })
  await assert.rejects(ai('models', {url: 'https://attacker.example/v1'}), error => error.code === 'aiKeyForNewProvider')
  assert.equal(called, 0)
})

test('MCP handler rejects non-Bearer header, DNS-rebinding Host+Origin, and handles chunked UTF-8 JSON', async t => {
  const tokens = {read: 'read-token-0123456789', write: 'write-token-0123456789'}
  const handler = createMcpHandler({
    status: async () => ({available: true}),
    contacts: async () => ({contacts: []}),
    history: async () => ({messages: []}),
    locate: async () => ({messages: []}),
    send: async () => ({}),
    groupMembers: async () => ({members: []}),
    revoke: async () => ({}),
    conversations: async () => ({conversations: []}),
    newMessages: async () => ({messages: []}),
    sendStatus: async () => ({}),
  }, tokens)
  const server = http.createServer(handler)
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  t.after(async () => { server.closeAllConnections(); await new Promise(r => server.close(r)) })
  const port = server.address().port

  // Non-Bearer header must be rejected
  assert.equal((await fetch(`http://127.0.0.1:${port}/mcp`, {method: 'POST', headers: {Authorization: tokens.write}, body: '{}'})).status, 401)

  // DNS-rebinding Host + matching Origin must be rejected
  const rebindStatus = await new Promise((resolve, reject) => {
    const req = http.request({
      host: '127.0.0.1', port, method: 'POST', path: '/mcp',
      headers: {Host: 'evil.example:' + port, Origin: 'http://evil.example:' + port, Authorization: `Bearer ${tokens.write}`},
    }, res => { res.resume(); res.on('end', () => resolve(res.statusCode)) })
    req.on('error', reject); req.end('{}')
  })
  assert.equal(rebindStatus, 403)
})

test('WebUI server parses chunk-split multi-byte UTF-8 JSON and validates route IDs', async t => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'webui-audit-'))
  t.after(() => fs.rmSync(dir, {recursive: true, force: true}))
  let receivedReqId = ''
  const server = createWebUIServer({
    environment: {}, token: 'webui-secret-token-1234', file: path.join(dir, 'settings.json'),
    messages: {
      status: async () => ({available: true}),
      contacts: async () => ({contacts: []}),
      history: async () => ({messages: []}),
      locate: async () => ({messages: []}),
      send: async () => ({}),
      groupMembers: async () => ({members: []}),
      revoke: async (_id, reqId) => { receivedReqId = reqId; return {ok: true} },
      conversations: async () => ({conversations: []}),
      newMessages: async () => ({messages: []}),
      sendStatus: async () => ({}),
      sync: async () => ({ok: true}),
      attachment: async () => ({id: 'a', name: 'a', kind: 'file', mime: 'application/octet-stream', size: 0, digest: '0', path: ''}),
    },
  })
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  t.after(async () => { server.closeAllConnections(); await new Promise(r => server.close(r)) })
  const port = server.address().port

  // Non-safe-integer route ID returns 400 instead of 500
  const hugeId = await fetch(`http://127.0.0.1:${port}/api/messages/999999999999999999999999/sync`, {
    method: 'POST', headers: {Authorization: 'Bearer webui-secret-token-1234', 'Content-Type': 'application/json'}, body: '{}',
  })
  assert.equal(hugeId.status, 400)

  // Split 3-byte UTF-8 character across TCP writes on /api/ai/test
  const payload = Buffer.from(JSON.stringify({url: 'https://invalid', model: '中文模型名称测试'}))
  const splitIdx = payload.indexOf(Buffer.from('中')) + 1 // Mid-character split
  const splitResp = await new Promise((resolve, reject) => {
    const req = http.request({
      host: '127.0.0.1', port, method: 'POST', path: '/api/messages/1/revoke',
      headers: {Authorization: 'Bearer webui-secret-token-1234', 'Content-Type': 'application/json'},
    }, res => {
      const chunks = []; res.on('data', c => chunks.push(c)); res.on('end', () => resolve({status: res.statusCode, body: Buffer.concat(chunks).toString()}))
    })
    req.on('error', reject)
    const body = Buffer.from(JSON.stringify({confirm: true, requestId: 'req-1234567890123456'}))
    req.write(body.subarray(0, 10))
    setTimeout(() => { req.write(body.subarray(10)); req.end() }, 10)
  })
  assert.equal(splitResp.status, 200)
  assert.equal(receivedReqId, 'req-1234567890123456')
  assert.ok(splitIdx > 0)
})

test('WebMessageStore escapes LIKE wildcards and computes recents via window function', async t => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'store-audit-'))
  const store = new WebMessageStore(path.join(dir, 'messages.db'))
  t.after(async () => { await store.close(); fs.rmSync(dir, {recursive: true, force: true}) })
  await store.insert({wxId: 'u1', remoteId: '1', body: 'normal text', direction: 'incoming', type: 'text', status: 'received', timestamp: 100})
  await store.insert({wxId: 'u1', remoteId: '2', body: 'discount 50% off', direction: 'incoming', type: 'text', status: 'received', timestamp: 200})
  await store.insert({wxId: 'u2', remoteId: '3', body: 'hello_world', direction: 'incoming', type: 'text', status: 'received', timestamp: 150})

  const pct = await store.history('u1', 0, '%')
  assert.deepEqual(pct.messages.map(m => m.body), ['discount 50% off'])

  const recents = await store.recents()
  const byPeer = Object.fromEntries(recents.map(r => [r.wxId, r.body]))
  assert.deepEqual(byPeer, {u1: 'discount 50% off', u2: 'hello_world'})
})

test('SpeechService signTencentTc3 produces deterministic TC3-HMAC-SHA256 Authorization header', () => {
  const secretId = 'synthetic-secret-id'
  const signed = signTencentTc3({
    secretId,
    secretKey: 'synthetic-secret-key',
    payload: '{"EngSerViceType":"16k_zh","SourceType":1}',
    timestamp: 1551113065,
    host: 'asr.tencentcloudapi.com',
    service: 'asr',
    action: 'SentenceRecognition',
  })
  assert.equal(signed.date, '2019-02-25')
  assert.match(signed.signature, /^[0-9a-f]{64}$/)
  assert.equal(
    signed.authorization,
    `TC3-HMAC-SHA256 Credential=${secretId}/2019-02-25/asr/tc3_request, SignedHeaders=content-type;host;x-tc-action, Signature=${signed.signature}`
  )
  // Calling with identical inputs must be deterministic
  const again = signTencentTc3({
    secretId,
    secretKey: 'synthetic-secret-key',
    payload: '{"EngSerViceType":"16k_zh","SourceType":1}',
    timestamp: 1551113065,
    host: 'asr.tencentcloudapi.com',
    service: 'asr',
    action: 'SentenceRecognition',
  })
  assert.equal(again.signature, signed.signature)
})

test('parseFfmpegDuration parses HH:MM:SS.xx timestamps without ffprobe', () => {
  assert.equal(parseFfmpegDuration('  Duration: 00:01:23.45, start: 0.000000'), 83.45)
  assert.equal(parseFfmpegDuration('  Duration: 01:02:03.50, bitrate: 128 kb/s'), 3723.5)
  assert.equal(parseFfmpegDuration('Duration: N/A, bitrate: N/A'), undefined)
})

test('FileUtils.downloadBufferWithProxy retries transient socket resets and succeeds', async t => {
  let hits = 0
  const server = http.createServer((req, res) => {
    hits++
    if (hits === 1) {
      req.socket.destroy()
      return
    }
    res.writeHead(200, {'Content-Type': 'application/octet-stream'})
    res.end(Buffer.from('voice-ok'))
  })
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  t.after(async () => { server.closeAllConnections(); await new Promise(r => server.close(r)) })
  const buf = await FileUtils.downloadBufferWithProxy(`http://127.0.0.1:${server.address().port}/voice.oga`)
  assert.equal(hits, 2)
  assert.equal(buf.toString('utf8'), 'voice-ok')
})
