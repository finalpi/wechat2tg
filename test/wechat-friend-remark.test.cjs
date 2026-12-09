/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const {
  FriendRemarkError,
  isEditableFriendWxId,
  normalizeRemarkInput,
  isNewFriendAddedNotice,
  setWechatFriendRemark,
  fetchFriendCardProfile,
  formatNewFriendCardHtml,
  buildRemarkCallbackData,
} = require('../dist/service/WechatFriendRemarkService')

test('isEditableFriendWxId validates normal friend ids and rejects rooms/officials', () => {
  assert.equal(isEditableFriendWxId('wxid_demo123456'), true)
  assert.equal(isEditableFriendWxId('demo_alias_01'), true)
  assert.equal(isEditableFriendWxId('12345@chatroom'), false)
  assert.equal(isEditableFriendWxId('gh_demo001122'), false)
  assert.equal(isEditableFriendWxId(''), false)
  assert.equal(isEditableFriendWxId('wxid with space'), false)
  assert.equal(isEditableFriendWxId('wxid<bad>'), false)
})

test('normalizeRemarkInput handles trim, clear markers, and length cap', () => {
  assert.equal(normalizeRemarkInput('  产品经理  '), '产品经理')
  assert.equal(normalizeRemarkInput('-'), '')
  assert.equal(normalizeRemarkInput('CLEAR'), '')
  assert.throws(
    () => normalizeRemarkInput('a'.repeat(101)),
    err => err instanceof FriendRemarkError && err.code === 'remarkTooLong',
  )
})

test('isNewFriendAddedNotice matches Chinese and English new-friend system notices', () => {
  assert.equal(isNewFriendAddedNotice('你已添加了示例好友，现在可以开始聊天了。'), true)
  assert.equal(isNewFriendAddedNotice('我通过了你的朋友验证请求，现在我们可以开始聊天了'), true)
  assert.equal(isNewFriendAddedNotice('You have added Demo Friend as your WeChat contact. Start chatting!'), true)
  assert.equal(isNewFriendAddedNotice("I've accepted your friend request. Now let's chat!"), true)
  assert.equal(isNewFriendAddedNotice('你好，在吗？'), false)
})

test('setWechatFriendRemark calls SetRemarks and checks both outer Code and OplogRet', async () => {
  const calls = []
  const ok = await setWechatFriendRemark('wxid_friend01', '技术合作', {
    getWxid: async () => 'wxid_self01',
    setRemarks: async body => {
      calls.push(body)
      return {data: {Code: 0, Success: true, Data: {OplogRet: {Ret: [0]}}}}
    },
  })
  assert.deepEqual(ok, {wxId: 'wxid_friend01', remark: '技术合作'})
  assert.deepEqual(calls, [{Wxid: 'wxid_self01', ToWxid: 'wxid_friend01', Remarks: '技术合作'}])

  const cleared = await setWechatFriendRemark('wxid_friend01', '-', {
    getWxid: async () => 'wxid_self01',
    setRemarks: async body => {
      calls.push(body)
      return {data: {Code: 0, Success: true, Data: {OplogRet: {Ret: [0]}}}}
    },
  })
  assert.deepEqual(cleared, {wxId: 'wxid_friend01', remark: ''})
  assert.equal(calls[1].Remarks, '')

  await assert.rejects(
    () => setWechatFriendRemark('wxid_friend01', '失败测试', {
      getWxid: async () => 'wxid_self01',
      setRemarks: async () => ({data: {Code: 0, Success: true, Data: {OplogRet: {Ret: [-1]}}, Message: 'oplog error'}}),
    }),
    err => err instanceof FriendRemarkError && err.code === 'setRemarksFailed',
  )

  await assert.rejects(
    () => setWechatFriendRemark('999@chatroom', '群备注', {
      getWxid: async () => 'wxid_self01',
    }),
    err => err instanceof FriendRemarkError && err.code === 'invalidFriend',
  )
})

test('fetchFriendCardProfile merges live detail and avatar, and degrades cleanly on error', async () => {
  const full = await fetchFriendCardProfile(
    'wxid_friend02',
    {nickName: '旧昵称'},
    {
      getWxid: async () => 'wxid_self01',
      getContactDetail: async () => ({
        data: {
          Data: {
            ContactList: [{
              NickName: {string: '新昵称'},
              Remark: {string: '项目伙伴'},
              Alias: 'demo_wx_id',
              Sex: 1,
              Province: '广东',
              City: '深圳',
              Signature: '你好 <世界>',
              BigHeadImgUrl: 'https://wx.qlogo.cn/mmhead/demo/0',
            }],
          },
        },
      }),
      downloadAvatar: async () => Buffer.from('fake-jpeg-bytes'),
    },
  )
  assert.equal(full.nickName, '新昵称')
  assert.equal(full.remark, '项目伙伴')
  assert.equal(full.alias, 'demo_wx_id')
  assert.equal(full.sex, 1)
  assert.equal(full.region, '广东 · 深圳')
  assert.equal(full.signature, '你好 <世界>')
  assert(Buffer.isBuffer(full.avatarBuffer))

  const html = formatNewFriendCardHtml(full, '你已添加了新昵称，现在可以开始聊天了。')
  assert(html.includes('<b>项目伙伴</b>'))
  assert(html.includes('<code>男</code>'))
  assert(!html.includes('新好友'))
  assert(html.includes('昵称：新昵称'))
  assert(html.includes('微信号：<code>demo_wx_id</code>'))
  assert(html.includes('地区：广东 · 深圳'))
  assert(html.includes('你好 &lt;世界&gt;'))

  const fallback = await fetchFriendCardProfile(
    'wxid_friend03',
    {nickName: '降级好友', avatarUrl: 'https://wx.qlogo.cn/mmhead/fail/0'},
    {
      getWxid: async () => 'wxid_self01',
      getContactDetail: async () => {throw new Error('network down')},
      downloadAvatar: async () => {throw new Error('img down')},
    },
  )
  assert.equal(fallback.nickName, '降级好友')
  assert.equal(fallback.avatarBuffer, undefined)
})

test('buildRemarkCallbackData enforces validity and Telegram 64-byte callback limit', () => {
  assert.equal(buildRemarkCallbackData('wxid_friend01'), 'rmk:wxid_friend01')
  assert.equal(buildRemarkCallbackData('123@chatroom'), undefined)
  assert.equal(buildRemarkCallbackData('a'.repeat(65)), undefined)
})
