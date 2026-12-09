/* eslint-disable @typescript-eslint/no-var-requires */
const test = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const vm = require('node:vm')
const ts = require('typescript')

function loadBrowserNotifications() {
    const src = fs.readFileSync(path.join(__dirname, '../webui/src/lib/browser-notifications.ts'), 'utf8')
    const out = ts.transpileModule(src, {
        compilerOptions: {
            target: ts.ScriptTarget.ES2021,
            module: ts.ModuleKind.CommonJS,
            esModuleInterop: true,
        },
    }).outputText
    const exports = {}
    const mod = {exports}
    vm.runInNewContext(out, {
        exports,
        module: mod,
        require: name => {
            if (name === 'react') return {useState: v => [typeof v === 'function' ? v() : v, () => {}], useEffect: () => {}, useCallback: fn => fn}
            return require(name)
        },
        console,
        setTimeout,
        clearTimeout,
    })
    return mod.exports
}

const plain = v => JSON.parse(JSON.stringify(v))

test('parseNotificationPrefs handles defaults, booleans, and corrupt JSON safely', () => {
    const {parseNotificationPrefs} = loadBrowserNotifications()
    assert.deepEqual(plain(parseNotificationPrefs(null)), {enabled: false, sound: true, notifyWhenActive: false})
    assert.deepEqual(plain(parseNotificationPrefs('{broken')), {enabled: false, sound: true, notifyWhenActive: false})
    assert.deepEqual(plain(parseNotificationPrefs(JSON.stringify({enabled: true, sound: false, notifyWhenActive: true}))), {
        enabled: true,
        sound: false,
        notifyWhenActive: true,
    })
})

test('shouldNotifyMessage respects permission, incoming-only, deduplication, background/inactive chat, and foreground toggle', () => {
    const {shouldNotifyMessage} = loadBrowserNotifications()
    const base = {
        prefs: {enabled: true, sound: true, notifyWhenActive: false},
        permission: 'granted',
        message: {id: 10, wxId: 'wxid_alice', direction: 'incoming', revokeStatus: undefined},
        activeWxId: 'wxid_alice',
        tabVisible: false,
        windowFocused: false,
        notifiedIds: new Set(),
        demo: false,
        miniApp: false,
    }

    // Background tab -> notify!
    assert.equal(shouldNotifyMessage(base), true)
    // Visible & focused on DIFFERENT chat -> notify!
    assert.equal(shouldNotifyMessage({...base, tabVisible: true, windowFocused: true, activeWxId: 'wxid_bob'}), true)
    // Visible & focused on SAME chat -> quiet by default, notify if notifyWhenActive=true
    assert.equal(shouldNotifyMessage({...base, tabVisible: true, windowFocused: true, activeWxId: 'wxid_alice'}), false)
    assert.equal(shouldNotifyMessage({
        ...base,
        prefs: {...base.prefs, notifyWhenActive: true},
        tabVisible: true,
        windowFocused: true,
        activeWxId: 'wxid_alice',
    }), true)
    // Outgoing, revoked, duplicate, demo, miniApp, disabled, or non-granted -> never notify
    assert.equal(shouldNotifyMessage({...base, message: {...base.message, direction: 'outgoing'}}), false)
    assert.equal(shouldNotifyMessage({...base, message: {...base.message, revokeStatus: 'revoked'}}), false)
    assert.equal(shouldNotifyMessage({...base, notifiedIds: new Set([10])}), false)
    assert.equal(shouldNotifyMessage({...base, demo: true}), false)
    assert.equal(shouldNotifyMessage({...base, miniApp: true}), false)
    assert.equal(shouldNotifyMessage({...base, permission: 'denied'}), false)
    assert.equal(shouldNotifyMessage({...base, prefs: {...base.prefs, enabled: false}}), false)
})

test('formatNotificationContent formats 1-on-1 text, group sender prefix, media labels, and truncates long bodies', () => {
    const {formatNotificationContent} = loadBrowserNotifications()

    const dm = formatNotificationContent(
        {wxId: 'wxid_a', type: 'text', body: '晚上一起吃饭吗？'},
        {wxId: 'wxid_a', name: '林同学', kind: 'contact'},
    )
    assert.deepEqual(plain(dm), {title: '林同学', body: '晚上一起吃饭吗？', tag: 'wx2tg:wxid_a'})

    const grp = formatNotificationContent(
        {wxId: '123@chatroom', type: 'image', body: '', senderDisplayName: '张伟'},
        {wxId: '123@chatroom', name: '项目核心群', kind: 'group'},
    )
    assert.deepEqual(plain(grp), {title: '项目核心群', body: '张伟: [图片]', tag: 'wx2tg:123@chatroom'})

    const fileMsg = formatNotificationContent(
        {wxId: 'wxid_b', type: 'file', body: '', details: {title: '季度报告.pdf'}},
        {wxId: 'wxid_b', name: '王总', kind: 'contact'},
    )
    assert.equal(fileMsg.body, '[文件] 季度报告.pdf')

    const longText = formatNotificationContent(
        {wxId: 'wxid_c', type: 'text', body: '测'.repeat(200)},
        {wxId: 'wxid_c', name: '测试', kind: 'contact'},
    )
    assert.equal(longText.body.length, 120)
    assert.ok(longText.body.endsWith('…'))
})
