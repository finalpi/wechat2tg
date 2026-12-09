/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const {
  isMentionableWechatGroup,
  extractReplyMentionBody,
  filterGroupMembers,
  resolveDirectGroupMentions,
  buildWechatMentionPayload,
} = require('../dist/service/TelegramGroupMentionService')

const sampleMembers = [
  {wxId: 'wxid_self', name: '我自己', nickname: '我自己', displayName: '我自己', hasAvatar: false},
  {wxId: 'wxid_alice', name: 'Alice (产品)', nickname: 'Alice', displayName: 'Alice (产品)', hasAvatar: false},
  {wxId: 'wxid_z1', name: '张伟', nickname: '张伟A', displayName: '张伟', hasAvatar: false},
  {wxId: 'wxid_z2', name: '张伟', nickname: '张伟B', displayName: '张伟', hasAvatar: false},
  {wxId: 'wxid_ls', name: '李四光', nickname: '李四', displayName: '李四光', hasAvatar: false},
]

test('isMentionableWechatGroup only accepts WeChat @chatroom group bindings', () => {
  assert.equal(isMentionableWechatGroup({type: 1, wxId: '12345@chatroom'}), true)
  assert.equal(isMentionableWechatGroup({type: 0, wxId: 'wxid_friend'}), false)
  assert.equal(isMentionableWechatGroup({type: 0, wxId: 'gh_official'}), false)
  assert.equal(isMentionableWechatGroup(undefined), false)
})

test('extractReplyMentionBody detects leading @ reply syntax without matching explicit @name', () => {
  assert.deepEqual(extractReplyMentionBody('@ 收到，马上看'), {isReplyMention: true, body: '收到，马上看'})
  assert.deepEqual(extractReplyMentionBody('@'), {isReplyMention: true, body: ''})
  assert.deepEqual(extractReplyMentionBody('@张三 收到'), {isReplyMention: false, body: ''})
  assert.deepEqual(extractReplyMentionBody('收到'), {isReplyMention: false, body: ''})
})

test('resolveDirectGroupMentions handles exact names with spaces, unique prefix, multi-@, @all, and ignores emails', () => {
  // Exact name containing spaces/parens
  const r1 = resolveDirectGroupMentions('@Alice (产品) 请看需求', sampleMembers, 'wxid_self')
  assert.equal(r1.status, 'resolved')
  assert.equal(r1.at, 'wxid_alice')
  assert.equal(r1.text, '@Alice (产品)\u2005请看需求')

  // Unique prefix + punctuation boundary
  const r2 = resolveDirectGroupMentions('@李，下午三点开会', sampleMembers, 'wxid_self')
  assert.equal(r2.status, 'resolved')
  assert.equal(r2.at, 'wxid_ls')
  assert.equal(r2.text, '@李四光\u2005，下午三点开会')

  // Multiple mentions + quoted name
  const r3 = resolveDirectGroupMentions('@"Alice (产品)" @李四 一起评审', sampleMembers, 'wxid_self')
  assert.equal(r3.status, 'resolved')
  assert.equal(r3.at, 'wxid_alice,wxid_ls')
  assert.equal(r3.text, '@Alice (产品)\u2005@李四光\u2005一起评审')

  // @all -> notify@all
  const rAll = resolveDirectGroupMentions('@all 明天放假', sampleMembers, 'wxid_self')
  assert.equal(rAll.status, 'resolved')
  assert.equal(rAll.all, true)
  assert.equal(rAll.at, 'notify@all')
  assert.equal(rAll.text, '@所有人\u2005明天放假')

  // Email address and unknown @token are left alone
  assert.equal(resolveDirectGroupMentions('联系我 dev@example.com', sampleMembers, 'wxid_self').status, 'none')
  assert.equal(resolveDirectGroupMentions('@不存在的人 你好', sampleMembers, 'wxid_self').status, 'none')
  // Self is excluded
  assert.equal(resolveDirectGroupMentions('@我自己 你好', sampleMembers, 'wxid_self').status, 'none')
})

test('resolveDirectGroupMentions reports ambiguity for duplicate names and resolves via forced span override', () => {
  const amb = resolveDirectGroupMentions('@张伟 下午开会', sampleMembers, 'wxid_self')
  assert.equal(amb.status, 'ambiguous')
  assert.equal(amb.token, '张伟')
  assert.equal(amb.candidates.length, 2)

  // Resolving by exact span binds wxid_z2 even though both share displayName "张伟"
  const resolved = resolveDirectGroupMentions(
    amb.originalText,
    sampleMembers,
    'wxid_self',
    [{spanStart: amb.spanStart, spanEnd: amb.spanEnd, member: sampleMembers[3]}],
  )
  assert.equal(resolved.status, 'resolved')
  assert.equal(resolved.at, 'wxid_z2')
  assert.equal(resolved.text, '@张伟\u2005下午开会')
})

test('buildWechatMentionPayload and filterGroupMembers format payloads cleanly', () => {
  const filtered = filterGroupMembers(sampleMembers, '张', 'wxid_self')
  assert.equal(filtered.length, 2)

  const p1 = buildWechatMentionPayload(sampleMembers, ['wxid_alice', 'wxid_ls'], false, '请确认')
  assert.equal(p1.at, 'wxid_alice,wxid_ls')
  assert.equal(p1.text, '@Alice (产品)\u2005@李四光\u2005请确认')

  const pAll = buildWechatMentionPayload(sampleMembers, [], true, '周末愉快')
  assert.equal(pAll.at, 'notify@all')
  assert.equal(pAll.text, '@所有人\u2005周末愉快')
})
