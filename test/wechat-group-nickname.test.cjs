const test = require('node:test')
const assert = require('node:assert/strict')
const {
    GroupNicknameError,
    isEditableGroupChatId,
    normalizeGroupNicknameInput,
    setWechatGroupNickname,
} = require('../dist/service/WechatGroupNicknameService')

test('isEditableGroupChatId accepts valid @chatroom ids and rejects others', () => {
    assert.equal(isEditableGroupChatId('12345678@chatroom'), true)
    assert.equal(isEditableGroupChatId('wxid_friend'), false)
    assert.equal(isEditableGroupChatId('gh_official'), false)
    assert.equal(isEditableGroupChatId('@chatroom'), false)
    assert.equal(isEditableGroupChatId('123 456@chatroom'), false)
    assert.equal(isEditableGroupChatId(''), false)
})

test('normalizeGroupNicknameInput handles trimming, clearing, and validation', () => {
    assert.equal(normalizeGroupNicknameInput('  测试昵称  '), '测试昵称')
    assert.equal(normalizeGroupNicknameInput('-'), '')
    assert.equal(normalizeGroupNicknameInput('CLEAR'), '')
    assert.throws(() => normalizeGroupNicknameInput('line1\nline2'), GroupNicknameError)
    assert.throws(() => normalizeGroupNicknameInput('a'.repeat(65)), GroupNicknameError)
})

test('setWechatGroupNickname sends expected payload and handles clear / errors', async () => {
    const calls = []
    const res = await setWechatGroupNickname('987654321@chatroom', '值班同学', {
        getWxid: async () => 'wxid_self_test',
        setNickname: async body => {
            calls.push(body)
            return {data: {Success: true, Code: 0, Message: '成功', Data: {Ret: 0, OplogRet: {Count: 1, Ret: [0]}}}}
        },
    })
    assert.deepEqual(res, {chatRoomId: '987654321@chatroom', nickname: '值班同学'})
    assert.deepEqual(calls, [{Wxid: 'wxid_self_test', QID: '987654321@chatroom', Content: '值班同学'}])

    const cleared = await setWechatGroupNickname('987654321@chatroom', '-', {
        getWxid: async () => 'wxid_self_test',
        setNickname: async body => {
            calls.push(body)
            return {data: {Success: true, Code: 0, Message: '成功', Data: {Ret: 0, OplogRet: {Count: 1, Ret: [0]}}}}
        },
    })
    assert.deepEqual(cleared, {chatRoomId: '987654321@chatroom', nickname: ''})
    assert.deepEqual(calls[1], {Wxid: 'wxid_self_test', QID: '987654321@chatroom', Content: ''})

    await assert.rejects(
        () => setWechatGroupNickname('wxid_not_group', 'abc', {getWxid: async () => 'wxid_self_test'}),
        err => err instanceof GroupNicknameError && err.code === 'invalidGroup',
    )

    await assert.rejects(
        () => setWechatGroupNickname('987654321@chatroom', 'abc', {
            getWxid: async () => 'wxid_self_test',
            setNickname: async () => ({data: {Success: true, Code: 0, Message: '成功', Data: {Ret: 0, OplogRet: {Count: 1, Ret: [-1]}}}}),
        }),
        err => err instanceof GroupNicknameError && err.code === 'setNicknameFailed',
    )
})
