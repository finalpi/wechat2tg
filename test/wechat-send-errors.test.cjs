/* eslint-disable @typescript-eslint/no-var-requires -- CommonJS test runner. */
const test = require('node:test')
const assert = require('node:assert/strict')
const { isWechatNetworkError, isWechatOversizedVideoError, WECHAT_TRANSPORT_RETRY_DELAYS_MS } = require('../dist/util/WechatSendErrors')

const transportMessages = [
  '发送视频失败: Post "http://sgshort.wechat.com/mmtls/1": EOF',
  '发送视频失败: Post "http://extshort.weixin.qq.com/mmtls/1": context deadline exceeded (Client.Timeout exceeded while awaiting headers)',
  'Post "http://sgshort.wechat.com/mmtls/2": net/http: request canceled (Client.Timeout exceeded while awaiting headers)',
  'read tcp 1.2.3.4:443: connection reset by peer',
  'write: broken pipe',
]

test('upload transport failures are recognized and not treated as WeChat rejections', () => {
  for (const message of transportMessages) {
    const error = new Error(message)
    assert.equal(isWechatNetworkError(error), true, message)
    assert.equal(isWechatOversizedVideoError(error), false, message)
  }
})

test('ret=-104 oversized video rejection is recognized separately from transport failures', () => {
  const error = new Error('发送视频失败: 微信拒绝发送请求：ret=-104')
  assert.equal(isWechatOversizedVideoError(error), true)
  assert.equal(isWechatNetworkError(error), false)
  assert.equal(isWechatOversizedVideoError(new Error('发送视频失败: ret=-10400')), false)
})

test('generic WebUI timeout is not automatically retried as a transport upload failure', () => {
  assert.equal(isWechatNetworkError(new Error('timeout')), false)
  assert.equal(isWechatNetworkError({ message: 'offline' }), false)
  assert.deepEqual([...WECHAT_TRANSPORT_RETRY_DELAYS_MS], [2000, 5000, 15000, 30000, 60000])
})
