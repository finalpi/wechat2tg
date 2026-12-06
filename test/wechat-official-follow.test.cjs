/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const {once} = require('node:events')
const QRCode = require('qrcode')
const sharp = require('sharp')

const {
  decodeQrCodeFromImage,
  followOfficialAccount,
  isValidOfficialAccountUsername,
  resolveOfficialAccountFromQr,
  sendTextToOfficialAccount,
  validateWechatOfficialQrUrl,
  waitForOfficialAccountReplies,
} = require('../dist/service/WechatOfficialFollowService')
const {createWebUIServer} = require('../dist/webui/server')

async function makeWideScreenshotWithQr(content) {
  const qrPng = await QRCode.toBuffer(content, {width: 240, margin: 2})
  return sharp({create: {width: 780, height: 280, channels: 4, background: {r: 255, g: 255, b: 255, alpha: 1}}})
    .composite([{input: qrPng, left: 40, top: 20}])
    .png()
    .toBuffer()
}

function makeFakeOfficialDeps(overrides = {}) {
  const calls = []
  return {
    calls,
    getWxid: async () => 'synthetic-account',
    getA8Key: async body => {
      calls.push({op: 'getA8Key', body})
      return {data: {Code: 0, Success: true, Data: {FullURL: `${body.ReqUrl}@qr`}}}
    },
    searchFriend: async body => {
      calls.push({op: 'searchFriend', body})
      return {
        data: {
          Code: 0,
          Success: true,
          Data: {
            BaseResponse: {ret: 0},
            UserName: {string: 'v3_synthetic_official@stranger'},
            NickName: {string: '示例公众号'},
            Signature: '自动化测试简介',
            Alias: 'demo_mp',
            VerifyFlag: 8,
            BigHeadImgUrl: 'https://wx.qlogo.cn/mmhead/demo/0',
            AntispamTicket: 'v4_synthetic_ticket@stranger',
            CustomizedInfo: {
              BrandFlag: 2,
              ExternalInfo: JSON.stringify({Appid: 'wx1234567890abcdef'}),
            },
          },
        },
      }
    },
    sendFriendRequest: async body => {
      calls.push({op: 'sendFriendRequest', body})
      return {
        data: {
          Code: 0,
          Success: true,
          Data: {BaseResponse: {ret: 0}, Username: 'gh_demo12345678'},
        },
      }
    },
    sendTxt: async body => {
      calls.push({op: 'sendTxt', body})
      return {
        data: {
          Code: 0,
          Success: true,
          Data: {List: [{NewMsgId: '9988776655'}]},
        },
      }
    },
    ...overrides,
  }
}

test('decodeQrCodeFromImage decodes wide screenshots and validateWechatOfficialQrUrl enforces WeChat QR hosts', async () => {
  const qrUrl = 'http://weixin.qq.com/r/mp/SyntheticDemoCode1234'
  const widePng = await makeWideScreenshotWithQr(qrUrl)
  assert.equal(await decodeQrCodeFromImage(widePng), qrUrl)

  assert.equal(validateWechatOfficialQrUrl(qrUrl), qrUrl)
  assert.throws(() => validateWechatOfficialQrUrl('https://evil.example/r/demo'), /仅支持微信/)
  assert.throws(() => validateWechatOfficialQrUrl('http://user:pass@weixin.qq.com/r/demo'), /格式无效/)
  assert.equal(isValidOfficialAccountUsername('gh_demo12345678'), true)
  assert.equal(isValidOfficialAccountUsername('wxid_personal123'), false)
  assert.equal(isValidOfficialAccountUsername('12345@chatroom'), false)
})

test('resolveOfficialAccountFromQr rejects personal QR codes and follow/send enforces gh_ prefix', async () => {
  const personalDeps = makeFakeOfficialDeps({
    searchFriend: async () => ({
      data: {
        Code: 0,
        Success: true,
        Data: {
          BaseResponse: {ret: 0},
          UserName: {string: 'v3_person@stranger'},
          NickName: {string: '普通个人号'},
          VerifyFlag: 0,
          AntispamTicket: 'v4_person@stranger',
          CustomizedInfo: {BrandFlag: 0},
        },
      },
    }),
  })
  await assert.rejects(
    () => resolveOfficialAccountFromQr({qrUrl: 'http://weixin.qq.com/r/personal123'}, personalDeps),
    err => err.code === 'notOfficialAccount' && err.status === 400,
  )

  const deps = makeFakeOfficialDeps()
  const resolved = await resolveOfficialAccountFromQr({qrUrl: 'http://weixin.qq.com/r/mp/SyntheticDemoCode1234'}, deps)
  assert.equal(resolved.nickName, '示例公众号')
  const followed = await followOfficialAccount(resolved, undefined, deps)
  assert.equal(followed.username, 'gh_demo12345678')

  await assert.rejects(
    () => sendTextToOfficialAccount('wxid_not_official', '619164', undefined, deps),
    err => err.code === 'invalidOfficialUsername',
  )
  await assert.rejects(
    () => sendTextToOfficialAccount('12345@chatroom', '619164', undefined, deps),
    err => err.code === 'invalidOfficialUsername',
  )
})

test('waitForOfficialAccountReplies captures incoming official account replies via event subscription', async () => {
  const listeners = new Set()
  const replies = []
  const waiter = {
    subscribe: fn => {
      listeners.add(fn)
      return () => listeners.delete(fn)
    },
    fetchRecentIncoming: async () => [...replies],
  }
  setTimeout(() => {
    replies.push({id: 42, direction: 'in', type: 'text', body: '验证成功，已解锁下载', createdAt: new Date().toISOString()})
    for (const fn of listeners) fn({type: 'messages', wxId: 'gh_demo12345678', ids: [42]})
  }, 40)

  const got = await waitForOfficialAccountReplies('gh_demo12345678', Date.now() - 1000, 3000, waiter)
  assert.equal(got.length, 1)
  assert.match(got[0].body, /验证成功/)
})

test('HTTP /api/open/* searches followed official accounts, sends/receives messages, and enforces OPEN_API_KEY least privilege', {timeout: 15000}, async t => {
  const tmpDir = await fs.promises.mkdtemp(path.join(os.tmpdir(), 'wx-open-api-'))
  t.after(async () => fs.promises.rm(tmpDir, {recursive: true, force: true}))
  const deps = makeFakeOfficialDeps()
  const env = {
    OPEN_API_KEY: 'open-api-key-0123456789abcdef',
    BOT_TOKEN: 'synthetic-bot-token',
    API_ID: '12345',
    API_HASH: 'synthetic-api-hash',
  }
  const now = Date.now()
  const followedAccounts = [
    {wxId: 'gh_demo12345678', name: '示例研究社', nickname: '示例研究社', kind: 'contact'},
    {wxId: 'gh_news99998888', name: '示例资讯号', nickname: '示例资讯号', kind: 'contact'},
    {wxId: 'wxid_should_filter', name: '示例好友', nickname: '示例好友', kind: 'contact'},
  ]
  const storedMessages = [
    {id: 1, direction: 'outgoing', type: 'text', body: '旧消息', timestamp: now - 60_000},
    {id: 2, direction: 'incoming', type: 'text', body: '旧回复', timestamp: now - 50_000},
    {id: 3, direction: 'incoming', type: 'text', body: '验证成功 619164', timestamp: now + 100},
  ]
  const server = createWebUIServer({
    environment: env,
    token: 'webui-owner-token-0123456789abcdef',
    file: path.join(tmpDir, 'settings.json'),
    officialFollowDeps: deps,
    messages: {
      status: async () => ({}),
      contacts: async (query, kind) => {
        assert.equal(kind, 'official')
        const q = String(query || '').toLowerCase()
        const matched = followedAccounts.filter(c => !q || c.name.toLowerCase().includes(q) || c.wxId.toLowerCase().includes(q))
        return {contacts: matched, hasMore: false, offset: matched.length}
      },
      history: async wxId => {
        assert.equal(wxId, 'gh_demo12345678')
        return {messages: storedMessages}
      },
      locate: async () => ({}),
      send: async () => ({}),
      groupMembers: async () => ({}),
      revoke: async () => ({}),
      conversations: async () => ({}),
      newMessages: async () => ({}),
      sendStatus: async () => ({}),
    },
  })
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  t.after(async () => {
    server.closeAllConnections()
    await new Promise(resolve => server.close(resolve))
  })
  const base = `http://127.0.0.1:${server.address().port}`
  const authHeader = {'X-API-Key': env.OPEN_API_KEY}

  // 1. Missing key rejected; OPEN_API_KEY cannot access admin /api/config
  assert.equal((await fetch(`${base}/api/open/capabilities`)).status, 401)
  assert.equal((await fetch(`${base}/api/config`, {headers: {Authorization: `Bearer ${env.OPEN_API_KEY}`}})).status, 401)

  // 2. Capabilities discovery
  const caps = await (await fetch(`${base}/api/open/capabilities`, {headers: authHeader})).json()
  assert.deepEqual(caps.capabilities, ['official.accounts', 'official.send', 'official.messages'])

  // 3. Search followed official accounts (filters out non-gh_ contacts)
  const searchRes = await (await fetch(`${base}/api/open/official/accounts?q=${encodeURIComponent('示例')}`, {headers: authHeader})).json()
  assert.equal(searchRes.ok, true)
  assert.deepEqual(searchRes.accounts.map(a => a.username), ['gh_demo12345678', 'gh_news99998888'])

  // 4. Send message by official account name + capture incoming reply
  const sendByNameRes = await fetch(`${base}/api/open/official/send`, {
    method: 'POST',
    headers: {'Content-Type': 'application/json', Authorization: `Bearer ${env.OPEN_API_KEY}`},
    body: JSON.stringify({name: '示例研究社', message: '619164', waitReplyMs: 1000}),
  })
  assert.equal(sendByNameRes.status, 200)
  const sendByName = await sendByNameRes.json()
  assert.equal(sendByName.username, 'gh_demo12345678')
  assert.equal(sendByName.sent, true)
  assert.equal(sendByName.replies.length, 1)
  assert.equal(sendByName.replies[0].body, '验证成功 619164')

  // 5. Ambiguous name returns 409 with candidate list; missing returns 404; non-gh_ returns 400
  const ambigRes = await fetch(`${base}/api/open/official/send`, {
    method: 'POST',
    headers: {'Content-Type': 'application/json', ...authHeader},
    body: JSON.stringify({name: '示例', message: '619164'}),
  })
  assert.equal(ambigRes.status, 409)
  const ambig = await ambigRes.json()
  assert.equal(ambig.error, 'officialAmbiguous')
  assert.equal(ambig.candidates.length, 2)

  const missingRes = await fetch(`${base}/api/open/official/send`, {
    method: 'POST',
    headers: {'Content-Type': 'application/json', ...authHeader},
    body: JSON.stringify({name: '不存在的公众号', message: '619164'}),
  })
  assert.equal(missingRes.status, 404)

  const nonOfficialRes = await fetch(`${base}/api/open/official/send`, {
    method: 'POST',
    headers: {'Content-Type': 'application/json', ...authHeader},
    body: JSON.stringify({username: 'wxid_friend_123', message: 'hi'}),
  })
  assert.equal(nonOfficialRes.status, 400)

  // 6. Read incoming messages by name + afterId filter
  const msgsRes = await fetch(`${base}/api/open/official/messages?name=${encodeURIComponent('示例研究社')}&direction=incoming&afterId=2`, {headers: authHeader})
  assert.equal(msgsRes.status, 200)
  const msgs = await msgsRes.json()
  assert.equal(msgs.username, 'gh_demo12345678')
  assert.equal(msgs.messages.length, 1)
  assert.equal(msgs.messages[0].id, 3)
  assert.equal(msgs.messages[0].direction, 'in')
  assert.equal(msgs.messages[0].body, '验证成功 619164')

  // 7. Live update OPEN_API_KEY via WebUI PATCH /api/config takes effect immediately without restartRequired
  const cfg = await (await fetch(`${base}/api/config`, {headers: {Authorization: 'Bearer webui-owner-token-0123456789abcdef'}})).json()
  assert.equal(cfg.secrets.OPEN_API_KEY, true)
  const rotatedKey = 'rotated-open-api-key-9876543210'
  const patchRes = await fetch(`${base}/api/config`, {
    method: 'PATCH',
    headers: {'Content-Type': 'application/json', Authorization: 'Bearer webui-owner-token-0123456789abcdef'},
    body: JSON.stringify({source: 'environment', revision: cfg.revision, values: {OPEN_API_KEY: rotatedKey}}),
  })
  const patched = await patchRes.json()
  assert.equal(patchRes.status, 200)
  assert.equal(patched.restartRequired, false)
  assert.equal((await fetch(`${base}/api/open/capabilities`, {headers: {'X-API-Key': 'open-api-key-0123456789abcdef'}})).status, 401)
  assert.equal((await fetch(`${base}/api/open/capabilities`, {headers: {'X-API-Key': rotatedKey}})).status, 200)
})
