/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const {Telegraf, Telegram} = require('telegraf')
const {
  isBotUiEmojiEnabled,
  setBotUiEmojiEnabled,
  runWithRawWechatContent,
  botUiPrefix,
  stripBotUiEmojis,
  formatBotUiButtonText,
  installBotUiEmojiInterceptor,
  installBotUiEmojiOnTelegraf,
} = require('../dist/util/BotUiEmoji')
const {telegramCallbackButtons, telegramInlineButtons} = require('../dist/util/TelegramKeyboard')
const {setWechatFileNotice} = require('../dist/util/WechatFileNotice')
const {decorateTransferMessage} = require('../dist/util/TransferMessage')

test('stripBotUiEmojis removes UI emojis and directional symbols while keeping HTML, newlines, and ✓', () => {
  assert.equal(stripBotUiEmojis('❌ 取消'), '取消')
  assert.equal(stripBotUiEmojis('➡️ 下一步（已选 2 人）'), '下一步（已选 2 人）')
  assert.equal(stripBotUiEmojis('◀ 上一页'), '上一页')
  assert.equal(stripBotUiEmojis('下一页 ▶'), '下一页')
  assert.equal(stripBotUiEmojis('⌫ 删除'), '删除')
  assert.equal(stripBotUiEmojis('✅ 接收转账 ¥12.34'), '接收转账 ¥12.34')
  assert.equal(stripBotUiEmojis('🧧 拆红包'), '拆红包')
  assert.equal(stripBotUiEmojis('▶️ 解析视频'), '解析视频')
  assert.equal(stripBotUiEmojis('🎙 微信语音转文字'), '微信语音转文字')
  assert.equal(stripBotUiEmojis('📥 下载文件'), '下载文件')
  assert.equal(stripBotUiEmojis('📂 展开聊天记录 2'), '展开聊天记录 2')
  assert.equal(stripBotUiEmojis('🚀 打开群组'), '打开群组')
  assert.equal(stripBotUiEmojis('🔁 兼容模式'), '兼容模式')
  assert.equal(stripBotUiEmojis('🔕 切换为屏蔽消息'), '切换为屏蔽消息')
  assert.equal(stripBotUiEmojis('✓ 张三'), '✓ 张三')
  assert.equal(
    stripBotUiEmojis('📄 <b>report.pdf</b>\n大小：<code>1.2 MiB</code>'),
    '<b>report.pdf</b>\n大小：<code>1.2 MiB</code>',
  )
  assert.equal(
    stripBotUiEmojis('<i>点「👥 点选 @ 群成员」可多选成员</i>'),
    '<i>点「点选 @ 群成员」可多选成员</i>',
  )
})

test('formatBotUiButtonText preserves entity-name buttons and toggles dynamically at runtime', () => {
  setBotUiEmojiEnabled(true)
  try {
    assert.equal(isBotUiEmojiEnabled(), true)
    assert.equal(formatBotUiButtonText('❌ 取消', 'atx:123'), '❌ 取消')
    assert.equal(formatBotUiButtonText('📥 下载文件', 'wfd:99'), '📥 下载文件')

    setBotUiEmojiEnabled(false)
    assert.equal(isBotUiEmojiEnabled(), false)
    assert.equal(formatBotUiButtonText('❌ 取消', 'atx:123'), '取消')
    assert.equal(formatBotUiButtonText('📥 下载文件', 'wfd:99'), '下载文件')
    assert.equal(formatBotUiButtonText('◀ 上一页', 'dl:tok:p:1'), '上一页')
    assert.equal(formatBotUiButtonText('✓ 🔥张三', 'atm:t1:0'), '✓ 🔥张三')
    assert.equal(formatBotUiButtonText('🚀 产品研发群', 'dl:tok:s:0'), '🚀 产品研发群')
    assert.equal(formatBotUiButtonText('🔥张三', 'us:wxid_123'), '🔥张三')
    assert.equal(formatBotUiButtonText('◀ 上一页', 'us:page-1'), '上一页')
  } finally {
    setBotUiEmojiEnabled(true)
  }
})

test('installBotUiEmojiInterceptor dynamically strips Bot UI emojis while preserving forwarded WeChat user emojis', async () => {
  const calls = []
  const telegram = {
    async callApi(method, payload) {
      calls.push({method, payload})
      return {message_id: calls.length}
    },
  }
  installBotUiEmojiInterceptor(telegram)
  // Idempotent second call must not double-wrap.
  installBotUiEmojiInterceptor(telegram)

  try {
    setBotUiEmojiEnabled(true)
    await telegram.callApi('sendMessage', {
      chat_id: -100,
      text: '✅ 已发送给 <b>@leat_b</b>',
      reply_markup: {inline_keyboard: [[{text: '❌ 取消', callback_data: 'atx:1'}]]},
    })
    assert.equal(calls.at(-1).payload.text, '✅ 已发送给 <b>@leat_b</b>')
    assert.equal(calls.at(-1).payload.reply_markup.inline_keyboard[0][0].text, '❌ 取消')

    // Flip off at runtime without restarting
    setBotUiEmojiEnabled(false)
    await telegram.callApi('sendMessage', {
      chat_id: -100,
      text: '✅ 已发送给 <b>@leat_b</b>',
      reply_markup: {
        inline_keyboard: [
          [{text: '✓ 🔥张三', callback_data: 'atm:1:0'}],
          [{text: '➡️ 下一步（已选 1 人）', callback_data: 'atg:1'}, {text: '❌ 取消', callback_data: 'atx:1'}],
        ],
      },
    })
    assert.equal(calls.at(-1).payload.text, '已发送给 <b>@leat_b</b>')
    assert.deepEqual(
      calls.at(-1).payload.reply_markup.inline_keyboard.map(r => r.map(b => b.text)),
      [['✓ 🔥张三'], ['下一步（已选 1 人）', '取消']],
    )

    // Rich message cards & blocks
    await telegram.callApi('sendRichMessage', {
      chat_id: -100,
      rich_message: {
        html: '<h4><b>✏️ 修改群备注</b></h4><p>请直接发送新的群备注</p>',
        blocks: [
          {type: 'paragraph', text: ['1. ', {type: 'button', button: {text: '🔥张三', callback_data: 'dl:t:s:0', style: 'link'}}]},
          {type: 'paragraph', text: [{type: 'button', button: {text: '◀ 上一页', callback_data: 'dl:t:p:1', style: 'link'}}]},
        ],
      },
      reply_markup: {inline_keyboard: [[{text: '🔁 兼容模式', callback_data: 'dl:t:c'}]]},
    })
    const richCall = calls.at(-1).payload
    assert.equal(richCall.rich_message.html, '<h4><b>修改群备注</b></h4><p>请直接发送新的群备注</p>')
    assert.equal(richCall.rich_message.blocks[0].text[1].button.text, '🔥张三')
    assert.equal(richCall.rich_message.blocks[1].text[0].button.text, '上一页')
    assert.equal(richCall.reply_markup.inline_keyboard[0][0].text, '兼容模式')

    // Forwarded WeChat user message keeps user's emojis in text, but strips Bot action button emojis
    await runWithRawWechatContent(() => telegram.callApi('sendMessage', {
      chat_id: -100,
      text: '朋友说：太棒了 🎉😂',
      reply_markup: {inline_keyboard: [[{text: '📥 下载文件', callback_data: 'wfd:88'}]]},
    }))
    assert.equal(calls.at(-1).payload.text, '朋友说：太棒了 🎉😂')
    assert.equal(calls.at(-1).payload.reply_markup.inline_keyboard[0][0].text, '下载文件')

    // Emoji capability probe is never altered
    await telegram.callApi('sendMessage', {
      chat_id: 123,
      text: '原生表情检测',
      reply_markup: {inline_keyboard: [[{text: '原生表情检测', icon_custom_emoji_id: '5368324170671202286'}]]},
    })
    assert.equal(calls.at(-1).payload.reply_markup.inline_keyboard[0][0].icon_custom_emoji_id, '5368324170671202286')

    // Flip back on at runtime
    setBotUiEmojiEnabled(true)
    await telegram.callApi('sendMessage', {
      chat_id: -100,
      text: '✅ 已恢复',
      reply_markup: {inline_keyboard: [[{text: '🔄 刷新信息', callback_data: 'gm:refresh'}]]},
    })
    assert.equal(calls.at(-1).payload.text, '✅ 已恢复')
    assert.equal(calls.at(-1).payload.reply_markup.inline_keyboard[0][0].text, '🔄 刷新信息')
  } finally {
    setBotUiEmojiEnabled(true)
  }
})

test('WechatFileNotice, TransferMessage, and telegramCallbackButtons honor botUiEmoji dynamically', async () => {
  try {
    setBotUiEmojiEnabled(false)
    assert.equal(botUiPrefix('📄 '), '')
    const fileMsg = {id: '42', chatId: -100, wxId: 'room@chatroom', type: 0, content: ''}
    setWechatFileNotice(fileMsg, '<msg><appmsg><title>spec.pdf</title><appattach><totallen>2048</totallen></appattach></appmsg></msg>')
    assert.equal(fileMsg.content, '<b>spec.pdf</b>\n大小：<code>2.00 KiB</code>')
    const normalized = telegramCallbackButtons(fileMsg.param.inline_keyboard)
    assert.equal(normalized[0].text, '下载文件')

    const transferMsg = {id: '43', chatId: -100, wxId: 'wx_peer', type: 0, content: ''}
    await decorateTransferMessage(transferMsg, '<msg/>', 'self', false)
    assert.equal(transferMsg.content.startsWith('<b>转账</b>'), true)

    setBotUiEmojiEnabled(true)
    const fileMsg2 = {id: '44', chatId: -100, wxId: 'room@chatroom', type: 0, content: ''}
    setWechatFileNotice(fileMsg2, '<msg><appmsg><title>spec.pdf</title><appattach><totallen>2048</totallen></appattach></appmsg></msg>')
    assert.equal(fileMsg2.content.startsWith('📄 <b>spec.pdf</b>'), true)
    assert.equal(telegramCallbackButtons(fileMsg2.param.inline_keyboard)[0].text, '📥 下载文件')

    // telegramInlineButtons preserves valid http(s) URL buttons, drops unsafe URLs, and honors botUiEmoji
    const rawInline = [
      {text: '🔗 打开页面', url: 'https://m.lkcoffee.com/takeMealCode/share?orderId=1', style: 'primary'},
      {text: 'bad js', url: 'javascript:alert(1)'},
      {text: 'bad cred', url: 'https://user:pass@example.com/'},
      {text: '📥 下载文件', callback_data: 'wfd:99', style: 'primary'},
    ]
    assert.deepEqual(telegramInlineButtons(rawInline), [
      {text: '🔗 打开页面', url: 'https://m.lkcoffee.com/takeMealCode/share?orderId=1', style: 'primary'},
      {text: '📥 下载文件', callback_data: 'wfd:99', style: 'primary'},
    ])
    setBotUiEmojiEnabled(false)
    assert.deepEqual(telegramInlineButtons(rawInline), [
      {text: '打开页面', url: 'https://m.lkcoffee.com/takeMealCode/share?orderId=1', style: 'primary'},
      {text: '下载文件', callback_data: 'wfd:99', style: 'primary'},
    ])
    // telegramCallbackButtons stays callback-only so MTProto sender never receives URL-only buttons
    assert.deepEqual(telegramCallbackButtons(rawInline), [
      {text: '下载文件', callback_data: 'wfd:99', style: 'primary'},
    ])
  } finally {
    setBotUiEmojiEnabled(true)
  }
})

test('installBotUiEmojiOnTelegraf intercepts per-update ctx.telegram created by Telegraf.handleUpdate', async () => {
  const originalCallApi = Telegram.prototype.callApi
  const captured = []
  Telegram.prototype.callApi = async function stubCallApi(method, payload) {
    captured.push({method, payload})
    return {message_id: captured.length}
  }
  try {
    const bot = new Telegraf('test-token')
    bot.botInfo = {id: 999, is_bot: true, first_name: 'wx2tg', username: 'wx2tg_test_bot'}
    installBotUiEmojiOnTelegraf(bot)
    // Idempotent second call must not register duplicate middleware
    installBotUiEmojiOnTelegraf(bot)

    let seenDistinctTelegram = false
    bot.command('info', async ctx => {
      seenDistinctTelegram = ctx.telegram !== bot.telegram
      await ctx.telegram.callApi('sendRichMessage', {
        chat_id: ctx.chat.id,
        rich_message: {
          blocks: [
            {type: 'details', summary: '🖼 头像', blocks: []},
            {type: 'paragraph', text: [{type: 'button', button: {text: '🔥张三', callback_data: 'dl:t1:s:0', style: 'link'}}]},
          ],
        },
        reply_markup: {inline_keyboard: [[{text: '🔁 兼容模式', callback_data: 'dl:t1:c'}]]},
      })
      await ctx.reply('✅ 已完成', {
        reply_markup: {inline_keyboard: [[{text: '❌ 取消', callback_data: 'atx:1'}]]},
      })
    })

    const update = id => ({
      update_id: id,
      message: {
        message_id: id,
        date: Math.floor(Date.now() / 1000),
        chat: {id: -1001234, type: 'supergroup', title: 'Test'},
        from: {id: 42, is_bot: false, first_name: 'Owner'},
        text: '/info',
        entities: [{offset: 0, length: 5, type: 'bot_command'}],
      },
    })

    setBotUiEmojiEnabled(false)
    await bot.handleUpdate(update(1))
    assert.equal(seenDistinctTelegram, true, 'Telegraf constructs a fresh ctx.telegram per update')
    assert.equal(captured.length, 2)
    assert.equal(captured[0].method, 'sendRichMessage')
    assert.equal(captured[0].payload.rich_message.blocks[0].summary, '头像')
    assert.equal(captured[0].payload.rich_message.blocks[1].text[0].button.text, '🔥张三')
    assert.equal(captured[0].payload.reply_markup.inline_keyboard[0][0].text, '兼容模式')
    assert.equal(captured[1].method, 'sendMessage')
    assert.equal(captured[1].payload.text, '已完成')
    assert.equal(captured[1].payload.reply_markup.inline_keyboard[0][0].text, '取消')

    // Toggling back on at runtime immediately restores emojis on subsequent updates
    setBotUiEmojiEnabled(true)
    await bot.handleUpdate(update(2))
    assert.equal(captured.length, 4)
    assert.equal(captured[2].payload.rich_message.blocks[0].summary, '🖼 头像')
    assert.equal(captured[2].payload.reply_markup.inline_keyboard[0][0].text, '🔁 兼容模式')
    assert.equal(captured[3].payload.text, '✅ 已完成')
    assert.equal(captured[3].payload.reply_markup.inline_keyboard[0][0].text, '❌ 取消')
  } finally {
    Telegram.prototype.callApi = originalCallApi
    setBotUiEmojiEnabled(true)
  }
})
