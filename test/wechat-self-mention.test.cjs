/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const {
    detectWechatSelfMention,
    linkWechatSelfMentionsHtml,
    parseWechatAtUserList,
} = require('../dist/util/WechatSelfMention')

test('parseWechatAtUserList parses CDATA, whitespace, and trailing commas in order', () => {
    assert.deepEqual(
        parseWechatAtUserList('<msgsource><atuserlist><![CDATA[ , wxid_a , wxid_b , ]]></atuserlist></msgsource>'),
        ['wxid_a', 'wxid_b'],
    )
    assert.deepEqual(
        parseWechatAtUserList('<msgsource><atuserlist>notify@all</atuserlist></msgsource>'),
        ['notify@all'],
    )
    assert.deepEqual(parseWechatAtUserList('<msgsource></msgsource>'), [])
})

test('detectWechatSelfMention handles trimmed self wxid, notify@all, and positional index', () => {
    const direct = detectWechatSelfMention({
        msgSource: '<msgsource><atuserlist> wxid_other , wxid_me </atuserlist></msgsource>',
        selfWxId: 'wxid_me',
    })
    assert.equal(direct.mentionedSelf, true)
    assert.equal(direct.mentionedAll, false)
    assert.equal(direct.selfIndex, 1)

    const all = detectWechatSelfMention({
        msgSource: '<msgsource><atuserlist>notify@all</atuserlist></msgsource>',
        selfWxId: 'wxid_me',
    })
    assert.equal(all.mentionedSelf, false)
    assert.equal(all.mentionedAll, true)
    assert.equal(all.selfIndex, -1)

    const none = detectWechatSelfMention({
        msgSource: '<msgsource><atuserlist>wxid_other</atuserlist></msgsource>',
        selfWxId: 'wxid_me',
    })
    assert.equal(none.mentionedSelf, false)
    assert.equal(none.mentionedAll, false)
})

test('linkWechatSelfMentionsHtml links group nickname when global nickname differs', () => {
    const out = linkWechatSelfMentionsHtml('@新加坡\u2005@香蕉皮\u2005苟利国家生死以', {
        tgUserId: 123456,
        selfNames: ['新加坡', '全局昵称'],
        mentionedSelf: true,
        mentionedAll: false,
        selfIndex: 0,
    })
    assert.equal(
        out,
        '<a href="tg://user?id=123456">@新加坡</a>\u2005@香蕉皮\u2005苟利国家生死以',
    )
})

test('linkWechatSelfMentionsHtml links @所有人 when notify@all is present', () => {
    const out = linkWechatSelfMentionsHtml('@所有人\u2005今晚八点开会', {
        tgUserId: 123456,
        selfNames: ['全局昵称'],
        mentionedSelf: false,
        mentionedAll: true,
        selfIndex: -1,
    })
    assert.equal(out, '<a href="tg://user?id=123456">@所有人</a>\u2005今晚八点开会')
})

test('linkWechatSelfMentionsHtml resolves sender custom remark via atuserlist selfIndex and U+2005 tokens', () => {
    const out = linkWechatSelfMentionsHtml('@新加坡\u2005@香蕉皮\u2005苟利国家生死以', {
        tgUserId: 123456,
        selfNames: ['完全不匹配的全局昵称'],
        mentionedSelf: true,
        mentionedAll: false,
        selfIndex: 1,
    })
    assert.equal(
        out,
        '@新加坡\u2005<a href="tg://user?id=123456">@香蕉皮</a>\u2005苟利国家生死以',
    )
})

test('linkWechatSelfMentionsHtml falls back to @你 prefix when confirmed self-mention has no matchable token', () => {
    const out = linkWechatSelfMentionsHtml('这是一条没有空格分隔符的艾特', {
        tgUserId: 123456,
        selfNames: ['不存在的名字'],
        mentionedSelf: true,
        mentionedAll: false,
        selfIndex: 0,
    })
    assert.equal(out, '<a href="tg://user?id=123456">@你</a> 这是一条没有空格分隔符的艾特')
})

test('linkWechatSelfMentionsHtml ignores unmentioned messages and never touches existing HTML tags or links', () => {
    const unmentioned = linkWechatSelfMentionsHtml('@新加坡\u2005普通提及', {
        tgUserId: 123456,
        selfNames: ['新加坡'],
        mentionedSelf: false,
        mentionedAll: false,
    })
    assert.equal(unmentioned, '@新加坡\u2005普通提及')

    const withHtml = linkWechatSelfMentionsHtml(
        '<a href="https://example.com/@新加坡">@新加坡</a> <tg-emoji emoji-id="1">😀</tg-emoji> @新加坡\u2005你好',
        {
            tgUserId: 123456,
            selfNames: ['新加坡'],
            mentionedSelf: true,
            mentionedAll: false,
            selfIndex: 0,
        },
    )
    assert.equal(
        withHtml,
        '<a href="https://example.com/@新加坡">@新加坡</a> <tg-emoji emoji-id="1">😀</tg-emoji> <a href="tg://user?id=123456">@新加坡</a>\u2005你好',
    )
})
