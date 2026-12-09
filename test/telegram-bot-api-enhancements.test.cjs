/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs')
const path = require('node:path')
const vm = require('node:vm')
const http = require('node:http')
const {once} = require('node:events')
const sharp = require('sharp')
const {Telegraf} = require('telegraf')

const {
    normalizeTelegramButtonStyle,
    styledCallbackButton,
    telegramCallbackButtons,
} = require('../dist/util/TelegramKeyboard')
const {wechatVoiceButton} = require('../dist/service/WechatVoiceButton')
const {setWechatFileNotice} = require('../dist/util/WechatFileNotice')
const {formatTelegramTimeHtml, normalizeUnixSeconds} = require('../dist/util/TelegramTime')
const {recordTime} = require('../dist/util/RecordTime')
const {renderWechatCustomEmojiHtml, splitTelegramHtml} = require('../dist/util/WechatCustomEmoji')
const {momentHtml} = require('../dist/service/MomentsTelegram')
const {prepareRecordMessage} = require('../dist/util/TelegramRecordMessage')
const {
    extractWechatVideoMeta,
    isSupportedCoverImage,
    prepareVideoCoverAssets,
} = require('../dist/util/TelegramVideoCover')
const loadBotApiSender = () => {
    const exportsObj = {}
    const deps = {
        './MessageSender': {MessageSender: class { sendAction() {} }},
        telegraf: require('telegraf'),
        '../config': {config: {WECHAT_CUSTOM_EMOJI_ENABLED: false}},
        '../util/TelegramPresentation': require('../dist/util/TelegramPresentation'),
        '../util/MessageTemplates': require('../dist/util/MessageTemplates'),
        '../util/TelegramKeyboard': require('../dist/util/TelegramKeyboard'),
        '../util/TelegramMedia': require('../dist/util/TelegramMedia'),
        '../util/TelegramVideoCover': require('../dist/util/TelegramVideoCover'),
        'abort-controller': require('abort-controller'),
    }
    vm.runInNewContext(
        fs.readFileSync(path.join(__dirname, '../dist/message/TelegramBotApiMessageSender.js'), 'utf8'),
        {exports: exportsObj, require: id => deps[id] || require(id), Buffer, setTimeout, clearTimeout, globalThis, console},
    )
    return exportsObj.TelegramBotApiMessageSender
}
const TelegramBotApiMessageSender = loadBotApiSender()
const {
    buildRichExpandableQuoteHtml,
    buildRichLocationCardHtml,
    buildRichTableCardHtml,
} = require('../dist/util/TelegramRichBlocks')
const {
    deliverRichCard,
    dismissRichCard,
    editCardByRef,
    extractCardMessageRef,
} = require('../dist/util/TelegramRichCard')
const {telegramDisplay} = require('../dist/util/TelegramPresentation')
const {
    buildMiniProgramWidgetHtml,
    buildRedPacketWidgetHtml,
    buildTransferWidgetHtml,
    buildWechatWidgetForMessage,
    trySendTelegramWidget,
    validateTelegramWidgetHtml,
} = require('../dist/util/TelegramWidget')

test('TelegramKeyboard preserves valid Bot API 9.4 button styles and drops invalid ones', () => {
    assert.equal(normalizeTelegramButtonStyle('primary'), 'primary')
    assert.equal(normalizeTelegramButtonStyle('success'), 'success')
    assert.equal(normalizeTelegramButtonStyle('danger'), 'danger')
    assert.equal(normalizeTelegramButtonStyle('warning'), undefined)

    assert.deepEqual(styledCallbackButton('确认', 'ok:1', 'success'), {
        text: '确认',
        callback_data: 'ok:1',
        style: 'success',
    })
    assert.deepEqual(styledCallbackButton('普通', 'ok:2'), {
        text: '普通',
        callback_data: 'ok:2',
    })

    const normalized = telegramCallbackButtons([
        {text: '下载', callback_data: 'dl:1', style: 'primary'},
        {text: '取消', query: 'cn:1', style: 'danger'},
        {text: '未知样式', callback_data: 'uk:1', style: 'purple'},
    ])
    assert.deepEqual(normalized, [
        {text: '下载', callback_data: 'dl:1', style: 'primary'},
        {text: '取消', callback_data: 'cn:1', style: 'danger'},
        {text: '未知样式', callback_data: 'uk:1'},
    ])

    const voiceBtn = wechatVoiceButton('wxid_self', 'wxid_peer', '123456')
    assert.equal(voiceBtn.style, 'primary')

    const msg = {id: '999', chatId: -100, content: '', senderId: '', wxId: '', sender: '', type: 0}
    setWechatFileNotice(msg, '<msg><appmsg><title>report.pdf</title><appattach><totallen>2048</totallen></appattach></appmsg></msg>')
    assert.equal(msg.param.inline_keyboard[0].style, 'primary')
})

test('TelegramTime formats Bot API 9.5 <tg-time> safely and stays indivisible in splitTelegramHtml', () => {
    assert.equal(normalizeUnixSeconds(1700000000), 1700000000)
    assert.equal(normalizeUnixSeconds(1700000000123), 1700000000)
    assert.equal(normalizeUnixSeconds('2026-12-09T12:00:00Z'), 1796817600)
    assert.equal(normalizeUnixSeconds(0), undefined)

    assert.equal(
        formatTelegramTimeHtml(1700000000, '2023-11-15 06:13', 'dt'),
        '<tg-time unix="1700000000" format="dt">2023-11-15 06:13</tg-time>',
    )
    assert.equal(
        formatTelegramTimeHtml(NaN, 'A < B', 't'),
        'A &lt; B',
    )

    // Unzoned wall clock must not manufacture unix; actual Unix instant must include unix.
    assert.equal(recordTime('2026-12-09 09:10:00').unix, undefined)
    assert.equal(recordTime('1700000000').unix, 1700000000)

    const timeTag = formatTelegramTimeHtml(1700000000, '09:10', 't')
    const sample = `<b>张三</b> ${timeTag} ${'哈'.repeat(20)}`
    const chunks = splitTelegramHtml(sample, 16)
    assert.ok(chunks.length >= 2)
    assert.ok(chunks.some(c => c.includes(timeTag)), 'tg-time tag must never be split across chunks')
    for (const chunk of chunks) {
        const opens = (chunk.match(/<tg-time\b/g) || []).length
        const closes = (chunk.match(/<\/tg-time>/g) || []).length
        assert.equal(opens, closes)
    }

    // Custom emoji renderer must not rewrite inside <tg-time>.
    const protectedTag = '<tg-time unix="1700000000" format="t">[微笑]</tg-time>'
    assert.equal(renderWechatCustomEmojiHtml(protectedTag, true), protectedTag)

    // Moments HTML uses <tg-time> with exact fallback.
    const mHtml = momentHtml({
        post: {id: '1', target: 'u', name: '好友', time: 1700000000, text: '今天天气不错', likes: 2, comments: 1, photos: [], otherMedia: false},
        images: [],
        expected: 0,
    }, 0)
    assert.match(mHtml, /<tg-time unix="1700000000" format="dt">[^<]+<\/tg-time>/)
})

test('prepareRecordMessage emits <tg-time> for real unix rows and strips it in unstyled fallback', async () => {
    const layout = {
        header: '聊天记录',
        title: '聊天记录',
        meta: '2026/12/09 · 共 1 条',
        multiDays: true,
        rows: [
            {
                html: '<b>甲</b>',
                day: '2026/12/09',
                time: '13:45',
                unix: 1796795100,
                speakerHtml: '<b>甲</b>',
                speakerDot: '🔵',
                bodyHtml: '你好',
                turnBreak: true,
                showTime: true,
            },
        ],
    }
    const prepared = await prepareRecordMessage(layout, [], async () => undefined, html => html)
    assert.match(prepared.payload.rich_message.html, /<tg-time unix="1796795100" format="d">2026\/12\/09<\/tg-time>/)
    assert.match(prepared.payload.rich_message.html, /<tg-time unix="1796795100" format="t">13:45<\/tg-time>/)
    assert.ok(prepared.unstyled)
    assert.doesNotMatch(prepared.unstyled.rich_message.html, /<tg-time/)
    assert.match(prepared.unstyled.rich_message.html, /13:45/)
})

test('TelegramVideoCover extracts WeChat ImgBuf + XML meta and wires Bot API 8.3 cover + thumbnail over HTTP', async t => {
    const largePng = await sharp({create: {width: 800, height: 600, channels: 3, background: {r: 40, g: 120, b: 220}}})
        .png()
        .toBuffer()
    assert.equal(isSupportedCoverImage(largePng), true)
    assert.equal(isSupportedCoverImage(Buffer.from('not-an-image')), false)

    const xml = '<msg><videomsg playlength="15" cdnthumbwidth="720" cdnthumbheight="1280" length="102400" /></msg>'
    const extracted = extractWechatVideoMeta({msg: {ImgBuf: {buffer: largePng.toString('base64')}}}, xml)
    assert.equal(extracted.duration, 15)
    assert.equal(extracted.width, 720)
    assert.equal(extracted.height, 1280)
    assert.ok(Buffer.isBuffer(extracted.cover) && extracted.cover.length > 0)

    const assets = await prepareVideoCoverAssets(largePng)
    assert.ok(assets.cover && assets.cover.length > 0)
    assert.ok(assets.thumbnail && assets.thumbnail.length <= 200 * 1024)
    const coverMeta = await sharp(assets.cover).metadata()
    const thumbMeta = await sharp(assets.thumbnail).metadata()
    assert.equal(coverMeta.width, 800)
    assert.ok(thumbMeta.width <= 320 && thumbMeta.height <= 320)

    // Verify real Telegraf multipart wire for sendVideo (cover + thumbnail + styled button)
    const requests = []
    const server = http.createServer(async (req, res) => {
        const chunks = []
        for await (const chunk of req) chunks.push(chunk)
        requests.push({url: req.url, body: Buffer.concat(chunks).toString('latin1')})
        res.writeHead(200, {'content-type': 'application/json'})
        res.end(JSON.stringify({ok: true, result: {message_id: 77}}))
    })
    server.listen(0, '127.0.0.1')
    await once(server, 'listening')
    t.after(async () => {
        server.closeAllConnections()
        await new Promise(resolve => server.close(resolve))
    })

    const bot = new Telegraf('123:synthetic', {telegram: {apiRoot: `http://127.0.0.1:${server.address().port}`}})
    const sender = new TelegramBotApiMessageSender(bot)
    sender.sendAction = () => undefined

    await sender.sendFile(-100, {
        buff: Buffer.from('fake-mp4-bytes'),
        filename: 'clip.mp4',
        caption: '<b>测试视频</b>',
        fileType: 'video',
        width: 720,
        height: 1280,
        duration: 15,
        cover: largePng,
        supportsStreaming: true,
    }, {
        parse_mode: 'HTML',
        inline_keyboard: [{text: '重试', callback_data: 'wmr:1', style: 'primary'}],
    })

    const sendReq = requests.find(r => r.url.endsWith('/sendVideo'))
    assert.ok(sendReq, 'expected sendVideo request')
    assert.match(sendReq.body, /name="cover"; filename="cover\.jpg"/)
    assert.match(sendReq.body, /name="thumbnail"[\r\n]+attach:\/\//)
    assert.match(sendReq.body, /name="supports_streaming"[\r\n]+true/)
    assert.match(sendReq.body, /"style":"primary"/)

    // Verify editMessageMedia multipart wire for attach://video_cover + attach://video_thumb
    await bot.telegram.callApi('editMessageMedia', {
        chat_id: -100,
        message_id: 77,
        media: {
            type: 'video',
            media: {source: Buffer.from('fake-mp4-bytes'), filename: 'clip.mp4'},
            cover: 'attach://video_cover',
            thumbnail: 'attach://video_thumb',
        },
        video_cover: {source: assets.cover, filename: 'cover.jpg'},
        video_thumb: {source: assets.thumbnail, filename: 'thumb.jpg'},
        reply_markup: {inline_keyboard: []},
    })

    const editReq = requests.find(r => r.url.endsWith('/editMessageMedia'))
    assert.ok(editReq, 'expected editMessageMedia request')
    assert.match(editReq.body, /"cover":"attach:\/\/video_cover"/)
    assert.match(editReq.body, /"thumbnail":"attach:\/\/video_thumb"/)
    assert.match(editReq.body, /name="video_cover"; filename="cover\.jpg"/)
    assert.match(editReq.body, /name="video_thumb"; filename="thumb\.jpg"/)
})

test('TelegramRichBlocks builds valid Bot API 10.1–10.5 table, tg-map, and nested expandable quote HTML', () => {
    const table = buildRichTableCardHtml(
        [
            {label: '昵称', value: '张三 <Test>'},
            {label: '微信号', value: '<code>wxid_demo</code>', rawValueHtml: true},
            {label: '空项', value: ''},
        ],
        {title: '联系人详情', subtitle: '企微', photoId: 'profile_avatar', footer: '来自微信'},
    )
    assert.match(table, /^<img src="tg:\/\/photo\?id=profile_avatar"\/>/)
    assert.match(table, /<h4><b>联系人详情<\/b> · <code>企微<\/code><\/h4>/)
    assert.match(table, /<table bordered striped compact><tr><th>昵称<\/th><td>张三 &lt;Test&gt;<\/td><\/tr><tr><th>微信号<\/th><td><code>wxid_demo<\/code><\/td><\/tr><\/table>/)
    assert.doesNotMatch(table, /空项/)
    assert.match(table, /<footer>来自微信<\/footer>$/)

    const mapCard = buildRichLocationCardHtml(
        {latitude: 31.2304, longitude: 121.4737, title: '人民广场', address: '上海市黄浦区人民大道'},
        {senderName: '张三', zoom: 16},
    )
    assert.equal(
        mapCard,
        '<p>张三</p>\n<h4><b>人民广场</b></h4>\n<footer>上海市黄浦区人民大道</footer>\n<tg-map lat="31.2304" long="121.4737" zoom="16"/>',
    )
    const directMapCard = buildRichLocationCardHtml(
        {latitude: 28.69, longitude: 115.85, title: '沁悦荟·影视足道·SPA', address: '江西省南昌市红谷滩区卫东街道'},
        {zoom: 16},
    )
    assert.equal(
        directMapCard,
        '<h4><b>沁悦荟·影视足道·SPA</b></h4>\n<footer>江西省南昌市红谷滩区卫东街道</footer>\n<tg-map lat="28.69" long="115.85" zoom="16"/>',
    )
    assert.doesNotMatch(directMapCard, /位置|<table|地点|坐标/)
    assert.equal(buildRichLocationCardHtml({latitude: 999, longitude: 0, title: '', address: ''}), undefined)

    const quote = buildRichExpandableQuoteHtml('<p>第一段</p>\n<hr/>\n<p>第二段</p>', '原作者')
    assert.match(quote, /^<blockquote expandable>\n<p>第一段<\/p>[\s\S]*<cite>原作者<\/cite>\n<\/blockquote>$/)
})

test('deliverRichCard sends Bot API 10.2 ephemeral group cards, edits via editEphemeralMessageText, and falls back on rejection', async () => {
    const calls = []
    const ctx = {
        from: {id: 777},
        chat: {id: -100123456},
        message: {message_id: 10, chat: {id: -100123456}},
        telegram: {
            callApi: async (method, payload) => {
                calls.push({method, payload})
                if (method === 'sendRichMessage' || method === 'sendMessage') return {ephemeral_message_id: 55}
                return true
            },
        },
    }
    const sent = await deliverRichCard(ctx, {html: '<b>选择成员</b>'}, {ephemeral: true})
    assert.equal(sent.ok, true)
    assert.equal(sent.ephemeral, true)
    assert.equal(sent.messageId, 55)
    assert.equal(calls[0].method, 'sendRichMessage')
    assert.deepEqual(calls[0].payload.ephemeral_message_parameters, {receiver_user_id: 777})

    // Editing an ephemeral callback message uses editEphemeralMessageText
    const editCtx = {
        from: {id: 777},
        chat: {id: -100123456},
        callbackQuery: {message: {ephemeral_message_id: 55, is_ephemeral: true, chat: {id: -100123456}}},
        telegram: ctx.telegram,
    }
    const edited = await deliverRichCard(editCtx, {html: '<b>已选 1 人</b>'}, {edit: true, ephemeral: true})
    assert.equal(edited.ok, true)
    assert.equal(edited.ephemeral, true)
    assert.equal(calls[1].method, 'editEphemeralMessageText')
    assert.equal(calls[1].payload.receiver_user_id, 777)
    assert.equal(calls[1].payload.ephemeral_message_id, 55)

    // Ephemeral callback message has message_id=0 and ephemeral_message_id=55:
    // extractCardMessageRef + dismissRichCard must call deleteEphemeralMessage.
    const cancelCtx = {
        from: {id: 777},
        chat: {id: -100123456},
        callbackQuery: {message: {message_id: 0, ephemeral_message_id: 55, chat: {id: -100123456}}},
        telegram: ctx.telegram,
    }
    const ref = extractCardMessageRef(cancelCtx)
    assert.deepEqual(ref, {chatId: -100123456, ephemeralMessageId: 55, ephemeralUserId: 777})
    const editedByRef = await editCardByRef(ctx.telegram, ref, '<b>已发送</b>')
    assert.equal(editedByRef, true)
    assert.equal(calls[2].method, 'editEphemeralMessageText')
    const dismissed = await dismissRichCard(cancelCtx, '已取消')
    assert.equal(dismissed, true)
    assert.equal(calls[3].method, 'deleteEphemeralMessage')
    assert.deepEqual(calls[3].payload, {chat_id: -100123456, receiver_user_id: 777, ephemeral_message_id: 55})

    // When Bot API rejects ephemeral, deliverRichCard falls back transparently to normal sendMessage
    const fallbackCalls = []
    const fallbackCtx = {
        from: {id: 777},
        chat: {id: -100999888},
        message: {message_id: 11, chat: {id: -100999888}},
        telegram: {
            callApi: async (method, payload) => {
                fallbackCalls.push({method, payload})
                if (payload.ephemeral_message_parameters) {
                    const err = new Error('Bad Request: ephemeral messages not supported')
                    err.response = {error_code: 400, description: 'Bad Request: ephemeral messages not supported'}
                    throw err
                }
                return {message_id: 88}
            },
        },
    }
    const res = await deliverRichCard(fallbackCtx, {html: '<b>回退测试</b>'}, {ephemeral: true})
    assert.equal(res.ok, true)
    assert.equal(res.ephemeral, undefined)
    assert.equal(res.messageId, 88)
    assert.equal(fallbackCalls.length, 2)
    assert.equal(telegramDisplay.allows('ephemeral', -100999888), false)
})

test('TelegramWidget generates compact Bot API 10.4 HTML widgets, enforces private-chat guard, and falls back on rejection', async () => {
    const rpHtml = buildRedPacketWidgetHtml({title: '恭喜发财 <2026>', sender: '好友A', statusText: '点击下方按钮拆开'})
    const tfHtml = buildTransferWidgetHtml({amountText: '¥88.88', label: '待收款', memo: '晚饭 AA', sender: '好友B', received: false})
    const mpHtml = buildMiniProgramWidgetHtml({title: '查看订单详情', appName: '某商城', description: '包裹已签收', sender: '好友C'})

    for (const html of [rpHtml, tfHtml, mpHtml]) {
        const check = validateTelegramWidgetHtml(html)
        assert.equal(check.ok, true, `widget failed size check: raw=${check.rawBytes} zlib=${check.compressedBytes}`)
        assert.ok(check.compressedBytes < 2048, `expected compact zlib payload, got ${check.compressedBytes}`)
    }
    assert.match(rpHtml, /恭喜发财 &lt;2026&gt;/)
    assert.doesNotMatch(rpHtml, /微信红包/)
    assert.match(tfHtml, /¥88\.88/)
    assert.doesNotMatch(tfHtml, /微信转账/)
    assert.match(mpHtml, /--tg-theme-bg-color/)
    assert.doesNotMatch(mpHtml, /微信小程序/)

    // Auto-build from WeChat XML
    const builtTransfer = buildWechatWidgetForMessage({
        sourceType: 'transfer',
        sourceText: '<msg><appmsg><type>2000</type><wcpayinfo><paysubtype>1</paysubtype><feedesc>￥12.50</feedesc><pay_memo>咖啡</pay_memo><transferid>100</transferid><transcationid>200</transcationid></wcpayinfo></appmsg></msg>',
        sender: '同事',
    })
    assert.ok(builtTransfer && builtTransfer.includes('¥12.50'))

    // Group chat (chatId < 0) must skip sendWidget in production
    let groupCalled = false
    const groupRes = await trySendTelegramWidget(async () => { groupCalled = true; return {message_id: 1} }, {
        chatId: -100555,
        html: tfHtml,
    })
    assert.equal(groupRes, undefined)
    assert.equal(groupCalled, false)

    // Private chat (chatId > 0) sends sendWidget with styled inline button
    const calls = []
    const okRes = await trySendTelegramWidget(async (method, payload) => {
        calls.push({method, payload})
        return {message_id: 321}
    }, {
        chatId: 123456,
        html: tfHtml,
        inlineKeyboard: [{text: '接收转账', callback_data: 'tfo:abc', style: 'success'}],
    })
    assert.deepEqual(okRes, {message_id: 321})
    assert.equal(calls[0].method, 'sendWidget')
    assert.equal(calls[0].payload.reply_markup.inline_keyboard[0][0].style, 'success')

    // Rejection caches widget unsupported and returns undefined for clean fallback
    const rejRes = await trySendTelegramWidget(async () => {
        const err = new Error('Not Found')
        err.response = {error_code: 404, description: 'Not Found'}
        throw err
    }, {
        chatId: 654321,
        html: rpHtml,
    })
    assert.equal(rejRes, undefined)
    assert.equal(telegramDisplay.allows('widget', 654321), false)
})
