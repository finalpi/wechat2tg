/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const http = require('node:http')
const fs = require('node:fs')
const os = require('node:os')
const path = require('node:path')
const {once} = require('node:events')
const QRCode = require('qrcode')
const sharp = require('sharp')

const {
  decodeBase64ImageInput,
  decodeQrCodeFromImage,
  followOfficialAccount,
  followOfficialAndOptionallySend,
  isValidOfficialAccountUsername,
  resolveOfficialAccountFromQr,
  sendTextToOfficialAccount,
  validateWechatOfficialQrUrl,
} = require('../dist/service/WechatOfficialFollowService')
const {createWebUIServer} = require('../dist/webui/server')

async function makeWideScreenshotWithQr(content) {
  const qrPng = await QRCode.toBuffer(content, {width: 240, margin: 2})
  // Simulate a wide desktop screenshot (780x280) with the QR code on the left side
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
    sleep: async () => undefined,
    ...overrides,
  }
}

test('decodeQrCodeFromImage decodes wide screenshots and validateWechatOfficialQrUrl enforces WeChat QR hosts', async () => {
  const qrUrl = 'http://weixin.qq.com/r/mp/SyntheticDemoCode1234'
  const widePng = await makeWideScreenshotWithQr(qrUrl)
  const decoded = await decodeQrCodeFromImage(widePng)
  assert.equal(decoded, qrUrl)

  const fromDataUrl = decodeBase64ImageInput(`data:image/png;base64,${widePng.toString('base64')}`)
  assert.equal(await decodeQrCodeFromImage(fromDataUrl), qrUrl)

  assert.equal(validateWechatOfficialQrUrl(qrUrl), qrUrl)
  assert.throws(() => validateWechatOfficialQrUrl('https://evil.example/r/demo'), /仅支持微信/)
  assert.throws(() => validateWechatOfficialQrUrl('http://user:pass@weixin.qq.com/r/demo'), /格式无效/)
  assert.equal(isValidOfficialAccountUsername('gh_demo12345678'), true)
  assert.equal(isValidOfficialAccountUsername('wxid_personal123'), false)
  assert.equal(isValidOfficialAccountUsername('12345@chatroom'), false)
})

test('resolveOfficialAccountFromQr rejects non-official personal QR codes and follow/send enforces gh_ prefix', async () => {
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
  assert.equal(resolved.appId, 'wx1234567890abcdef')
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

test('followOfficialAndOptionallySend follows, sends verification code, and returns official account auto-reply', async () => {
  const deps = makeFakeOfficialDeps()
  const qrPng = await makeWideScreenshotWithQr('http://weixin.qq.com/r/mp/VerifyFlowCode999')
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
    replies.push({id: 42, type: 'text', body: '验证成功，已解锁下载', createdAt: new Date().toISOString()})
    for (const fn of listeners) fn({type: 'messages', wxId: 'gh_demo12345678', ids: [42]})
  }, 50)

  const result = await followOfficialAndOptionallySend({
    imageBuffer: qrPng,
    message: '619164',
    followDelayMs: 0,
    waitReplyMs: 3000,
  }, deps, waiter)

  assert.equal(result.ok, true)
  assert.equal(result.username, 'gh_demo12345678')
  assert.equal(result.followed, true)
  assert.equal(result.sent, true)
  assert.equal(result.message, '619164')
  assert.equal(result.newMsgId, '9988776655')
  assert.equal(result.replies.length, 1)
  assert.match(result.replies[0].body, /验证成功/)
})

test('HTTP /api/open/* enforces scoped OPEN_API_KEY least privilege, capabilities discovery, and live config updates', {timeout: 15000}, async t => {
  const tmpDir = await fs.promises.mkdtemp(path.join(os.tmpdir(), 'wx-official-api-'))
  t.after(async () => fs.promises.rm(tmpDir, {recursive: true, force: true}))
  const deps = makeFakeOfficialDeps()
  const env = {
    OPEN_API_KEY: 'open-api-key-0123456789abcdef',
    BOT_TOKEN: 'synthetic-bot-token',
    API_ID: '12345',
    API_HASH: 'synthetic-api-hash',
  }
  const server = createWebUIServer({
    environment: env,
    token: 'webui-owner-token-0123456789abcdef',
    file: path.join(tmpDir, 'settings.json'),
    officialFollowDeps: deps,
    messages: {
      status: async () => ({}),
      contacts: async () => ({}),
      history: async () => ({
        messages: [{id: 7, direction: 'in', type: 'text', body: '已收到验证码 619164', createdAt: new Date().toISOString()}],
      }),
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
  const postJson = async (route, body, headers = {}) => {
    const res = await fetch(`${base}${route}`, {
      method: 'POST',
      headers: {'Content-Type': 'application/json', ...headers},
      body: JSON.stringify(body),
    })
    return {status: res.status, json: await res.json()}
  }

  // 1. Missing or wrong key is rejected
  const unauth = await postJson('/api/open/official/resolve', {qrUrl: 'http://weixin.qq.com/r/mp/Demo1'})
  assert.equal(unauth.status, 401)

  // 2. Scoped OPEN_API_KEY CANNOT access WebUI admin /api/config (least privilege)
  const adminDenied = await fetch(`${base}/api/config`, {
    headers: {Authorization: `Bearer ${env.OPEN_API_KEY}`},
  })
  assert.equal(adminDenied.status, 401)

  // 2b. Capabilities discovery works with OPEN_API_KEY
  const capsRes = await fetch(`${base}/api/open/capabilities`, {
    headers: {'X-API-Key': env.OPEN_API_KEY},
  })
  assert.equal(capsRes.status, 200)
  const caps = await capsRes.json()
  assert.deepEqual(caps.capabilities, ['official.resolve', 'official.follow', 'official.follow-and-send', 'official.send'])

  // 3. X-API-Key works on /api/open/official/resolve without leaking v1/v2 tickets
  const resolved = await postJson(
    '/api/open/official/resolve',
    {qrUrl: 'http://weixin.qq.com/r/mp/Demo1'},
    {'X-API-Key': env.OPEN_API_KEY},
  )
  assert.equal(resolved.status, 200)
  assert.equal(resolved.json.nickName, '示例公众号')
  assert.equal(resolved.json.v1, undefined)
  assert.equal(resolved.json.v2, undefined)

  // 4. One-shot follow-and-send with base64 QR screenshot + verification code + auto-reply capture
  const qrPng = await makeWideScreenshotWithQr('http://weixin.qq.com/r/mp/DemoOneShot')
  const oneShot = await postJson(
    '/api/open/official/follow-and-send',
    {
      qrImageBase64: qrPng.toString('base64'),
      message: '619164',
      followDelayMs: 0,
      waitReplyMs: 1000,
    },
    {Authorization: `Bearer ${env.OPEN_API_KEY}`},
  )
  assert.equal(oneShot.status, 200)
  assert.equal(oneShot.json.username, 'gh_demo12345678')
  assert.equal(oneShot.json.followed, true)
  assert.equal(oneShot.json.sent, true)
  assert.equal(oneShot.json.replies[0].body, '已收到验证码 619164')

  // 5. Direct /api/open/official/send rejects non-gh_ wxids
  const badTarget = await postJson(
    '/api/open/official/send',
    {username: 'wxid_friend_123', message: 'hi'},
    {'X-API-Key': env.OPEN_API_KEY},
  )
  assert.equal(badTarget.status, 400)
  assert.equal(badTarget.json.error, 'invalidOfficialUsername')

  // 6. Live update of OPEN_API_KEY via WebUI PATCH /api/config takes effect immediately without restartRequired
  const cfgRes = await fetch(`${base}/api/config`, {
    headers: {Authorization: 'Bearer webui-owner-token-0123456789abcdef'},
  })
  const cfg = await cfgRes.json()
  assert.equal(cfg.secrets.OPEN_API_KEY, true)
  assert.equal(cfg.values.OPEN_API_KEY, '')

  const rotatedKey = 'rotated-open-api-key-9876543210'
  const patchRes = await fetch(`${base}/api/config`, {
    method: 'PATCH',
    headers: {
      'Content-Type': 'application/json',
      Authorization: 'Bearer webui-owner-token-0123456789abcdef',
    },
    body: JSON.stringify({
      source: 'environment',
      revision: cfg.revision,
      values: {OPEN_API_KEY: rotatedKey},
    }),
  })
  const patched = await patchRes.json()
  assert.equal(patchRes.status, 200)
  assert.equal(patched.restartRequired, false)

  // Old key now fails, new key works immediately
  const oldKeyRes = await postJson('/api/open/official/resolve', {qrUrl: 'http://weixin.qq.com/r/mp/Demo2'}, {'X-API-Key': 'open-api-key-0123456789abcdef'})
  assert.equal(oldKeyRes.status, 401)
  const newKeyRes = await postJson('/api/open/official/resolve', {qrUrl: 'http://weixin.qq.com/r/mp/Demo2'}, {'X-API-Key': rotatedKey})
  assert.equal(newKeyRes.status, 200)
})
