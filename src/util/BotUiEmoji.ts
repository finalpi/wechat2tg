import {AsyncLocalStorage} from 'node:async_hooks'

let botUiEmojiEnabled = true
const rawWechatContentStorage = new AsyncLocalStorage<boolean>()
const WRAPPED_TELEGRAM = Symbol('botUiEmojiWrapped')
const WRAPPED_TELEGRAF = Symbol('botUiEmojiTelegrafWrapped')

/**
 * Runtime-dynamic flag controlling whether Telegram Bot UI messages, cards,
 * and inline buttons display emojis. Persisted via Configuration.botUiEmoji
 * and updated immediately on save without restarting.
 */
export function isBotUiEmojiEnabled(): boolean {
    return botUiEmojiEnabled
}

export function setBotUiEmojiEnabled(enabled: boolean): void {
    botUiEmojiEnabled = enabled !== false
}

/**
 * Mark an async scope as forwarding raw WeChat user content (e.g. incoming
 * friend/group messages or Moments post bodies). Inside this scope, user text
 * keeps its original emojis while Bot-owned inline keyboards still honor
 * `botUiEmoji`.
 */
export function runWithRawWechatContent<T>(fn: () => T): T {
    return rawWechatContentStorage.run(true, fn)
}

export function isInRawWechatContent(): boolean {
    return rawWechatContentStorage.getStore() === true
}

/**
 * Conditionally include a decorative Bot UI emoji prefix (e.g. `📄 `, `🧧 `, `💰 `)
 * when `botUiEmoji` is enabled, or return `''` when disabled.
 */
export function botUiPrefix(prefix: string): string {
    return botUiEmojiEnabled ? prefix : ''
}

// Matches Unicode emoji sequences (pictographics, flags, keycaps, ZWJ chains)
// plus geometric/technical icons used in Bot buttons (◀ ▶ ⏮ ⏭ ⏹ ⌫ ↩ ⚙ ✏ etc.),
// while deliberately preserving plain `✓` (U+2713), CJK, ASCII, numbers, `·`, `¥`, `@`.
const UI_EMOJI_RE = /(?:\p{Regional_Indicator}{2}|[#*0-9]\uFE0F?\u20E3|(?:\p{Extended_Pictographic}|[\u25C0\u25B6\u23EE\u23ED\u23F9\u23EF\u232B\u21A9\u21AA\u2699\u270F\u2705\u274C\u2795\u2796\u27A1\u2B05\u2B06\u2B07])[\uFE0E\uFE0F]?(?:\p{Emoji_Modifier})?(?:\u200D(?:\p{Extended_Pictographic}|[\u2640\u2642\u2695\u2696\u2708])[\uFE0E\uFE0F]?(?:\p{Emoji_Modifier})?)*)/gu

function stripFromPlainTextSegment(segment: string, isFirst = true, isLast = true): string {
    if (!segment) return segment
    const stripped = segment.replace(UI_EMOJI_RE, '')
    if (stripped === segment) return segment
    let out = stripped
        // Collapse horizontal whitespace introduced by removing an inline emoji,
        // without touching newlines or intentional spaces adjacent to HTML tags.
        .replace(/[ \t]{2,}/g, ' ')
        .replace(/([「『（(\[【])[ \t]+/g, '$1')
        .replace(/[ \t]+([」』）)\]】])/g, '$1')
        .replace(/\n[ \t]+/g, '\n')
        .replace(/[ \t]+\n/g, '\n')
    if (isFirst) out = out.replace(/^[ \t]+/, '')
    if (isLast) out = out.replace(/[ \t]+$/, '')
    return out
}

/**
 * Strip UI emojis from plain text or Telegram HTML while leaving HTML tags,
 * attributes, and newlines intact.
 */
export function stripBotUiEmojis(text: string): string {
    if (!text) return text
    const parts = text.split(/(<[^>]+>)/g)
    let changed = false
    const lastTextIndex = parts.length - 1
    for (let i = 0; i < parts.length; i += 2) {
        const next = stripFromPlainTextSegment(parts[i], i === 0, i === lastTextIndex)
        if (next !== parts[i]) {
            parts[i] = next
            changed = true
        }
    }
    if (!changed) return text
    // Clean up leading space immediately inside an opening HTML tag like `<b> 标题</b>`
    return parts.join('').replace(/(<(?:b|strong|i|em|u|ins|s|strike|del|code|blockquote|h[1-6]|p|footer)(?:\s[^>]*)?>)[ \t]+/gi, '$1')
}

export function formatBotUiText(text: string): string {
    return botUiEmojiEnabled ? text : stripBotUiEmojis(text)
}

/**
 * Directory items and group-member buttons carry WeChat user/group names
 * (which may legitimately contain user-chosen emojis). Keep those intact.
 */
function isEntityNameButton(button: Record<string, unknown>): boolean {
    const data = typeof button.callback_data === 'string' ? button.callback_data : ''
    if (!data) return false
    if (/^(?:dl:[^:]+:s:|atm:|atd:)/.test(data)) return true
    if (/^(?:us|of|ro):/.test(data) && !/:page-\d+$/.test(data)) return true
    return false
}

export function formatBotUiButtonText(text: string, callbackData?: string): string {
    if (botUiEmojiEnabled || !text) return text
    if (callbackData && isEntityNameButton({callback_data: callbackData})) return text
    const cleaned = stripFromPlainTextSegment(text).trim()
    return cleaned || text
}

function transformReplyMarkupObject(markup: Record<string, unknown>): Record<string, unknown> {
    if (!Array.isArray(markup.inline_keyboard)) return markup
    // Never alter TelegramEmojiProbe's custom-emoji detection button.
    const isEmojiProbe = markup.inline_keyboard.some((row: unknown) =>
        Array.isArray(row) && row.some((btn: unknown) =>
            Boolean(btn && typeof btn === 'object' && 'icon_custom_emoji_id' in btn),
        ),
    )
    if (isEmojiProbe) return markup

    let changed = false
    const nextRows = markup.inline_keyboard.map((row: unknown) => {
        if (!Array.isArray(row)) return row
        return row.map((btn: unknown) => {
            if (!btn || typeof btn !== 'object') return btn
            const record = btn as Record<string, unknown>
            if (typeof record.text !== 'string' || isEntityNameButton(record)) return btn
            const nextText = formatBotUiButtonText(record.text, typeof record.callback_data === 'string' ? record.callback_data : undefined)
            if (nextText === record.text) return btn
            changed = true
            return {...record, text: nextText}
        })
    })
    return changed ? {...markup, inline_keyboard: nextRows} : markup
}

function transformRichNode(node: unknown, stripPlainText: boolean): unknown {
    if (typeof node === 'string') {
        return stripPlainText ? stripBotUiEmojis(node) : node
    }
    if (Array.isArray(node)) {
        return node.map(item => transformRichNode(item, stripPlainText))
    }
    if (!node || typeof node !== 'object') return node
    const record = node as Record<string, unknown>
    if (record.type === 'button' && record.button && typeof record.button === 'object') {
        const btn = record.button as Record<string, unknown>
        if (typeof btn.text === 'string' && !isEntityNameButton(btn)) {
            const nextText = formatBotUiButtonText(btn.text, typeof btn.callback_data === 'string' ? btn.callback_data : undefined)
            if (nextText !== btn.text) {
                return {...record, button: {...btn, text: nextText}}
            }
        }
        return record
    }
    let changed = false
    const out: Record<string, unknown> = {...record}
    if (typeof record.html === 'string' && stripPlainText) {
        const nextHtml = stripBotUiEmojis(record.html)
        if (nextHtml !== record.html) {
            out.html = nextHtml
            changed = true
        }
    }
    if ('text' in record) {
        const nextText = transformRichNode(record.text, stripPlainText)
        if (nextText !== record.text) {
            out.text = nextText
            changed = true
        }
    }
    if ('summary' in record) {
        const nextSummary = transformRichNode(record.summary, stripPlainText)
        if (nextSummary !== record.summary) {
            out.summary = nextSummary
            changed = true
        }
    }
    if (Array.isArray(record.blocks)) {
        const nextBlocks = record.blocks.map(b => transformRichNode(b, stripPlainText))
        out.blocks = nextBlocks
        changed = true
    }
    return changed ? out : record
}

export function transformTelegramCallApiPayload(
    method: string,
    payload: Record<string, unknown> | undefined,
): Record<string, unknown> | undefined {
    if (botUiEmojiEnabled || !payload || typeof payload !== 'object') return payload
    const rawUserContent = isInRawWechatContent()
    let next: Record<string, unknown> | undefined
    const set = (key: string, value: unknown) => {
        if (!next) next = {...payload}
        next[key] = value
    }

    if (payload.reply_markup) {
        if (typeof payload.reply_markup === 'string') {
            try {
                const parsed = JSON.parse(payload.reply_markup)
                if (parsed && typeof parsed === 'object') {
                    const transformed = transformReplyMarkupObject(parsed as Record<string, unknown>)
                    if (transformed !== parsed) set('reply_markup', JSON.stringify(transformed))
                }
            } catch { /* ignore malformed JSON */ }
        } else if (typeof payload.reply_markup === 'object') {
            const transformed = transformReplyMarkupObject(payload.reply_markup as Record<string, unknown>)
            if (transformed !== payload.reply_markup) set('reply_markup', transformed)
        }
    }

    if (payload.rich_message) {
        if (typeof payload.rich_message === 'string') {
            try {
                const parsed = JSON.parse(payload.rich_message)
                const transformed = transformRichNode(parsed, !rawUserContent)
                if (transformed !== parsed) set('rich_message', JSON.stringify(transformed))
            } catch { /* ignore malformed JSON */ }
        } else if (typeof payload.rich_message === 'object') {
            const transformed = transformRichNode(payload.rich_message, !rawUserContent)
            if (transformed !== payload.rich_message) set('rich_message', transformed)
        }
    }

    if (!rawUserContent) {
        if (typeof payload.text === 'string' && /^(?:sendMessage|editMessageText|editEphemeralMessageText|answerCallbackQuery)$/.test(method)) {
            const stripped = stripBotUiEmojis(payload.text)
            if (stripped !== payload.text) set('text', stripped)
        }
        if (typeof payload.caption === 'string' && /^(?:sendPhoto|sendDocument|sendVideo|sendAudio|sendVoice|sendAnimation|sendWidget|editMessageCaption)$/.test(method)) {
            const stripped = stripBotUiEmojis(payload.caption)
            if (stripped !== payload.caption) set('caption', stripped)
        }
        if (method === 'editMessageMedia' && payload.media && typeof payload.media === 'object') {
            const media = payload.media as Record<string, unknown>
            if (typeof media.caption === 'string') {
                const stripped = stripBotUiEmojis(media.caption)
                if (stripped !== media.caption) set('media', {...media, caption: stripped})
            }
        }
    }

    return next ?? payload
}

/**
 * Idempotently wrap a Telegraf `telegram` instance's `callApi` so toggling
 * `botUiEmoji` takes effect immediately across every Bot API method.
 */
export function installBotUiEmojiInterceptor(telegram: {callApi?: (...args: any[]) => any} | undefined): void {
    if (!telegram || typeof telegram.callApi !== 'function') return
    if ((telegram as any)[WRAPPED_TELEGRAM]) return
    const originalCallApi = telegram.callApi.bind(telegram)
    telegram.callApi = function patchedCallApi(method: string, payload?: Record<string, unknown>, ...rest: any[]) {
        const transformed = transformTelegramCallApiPayload(method, payload)
        return originalCallApi(method, transformed, ...rest)
    }
    ;(telegram as any)[WRAPPED_TELEGRAM] = true
}

/**
 * Install the Bot UI emoji interceptor on both `bot.telegram` (proactive sends)
 * and every per-update `ctx.telegram` instance created by Telegraf's `handleUpdate`.
 */
export function installBotUiEmojiOnTelegraf(bot: {
    telegram?: {callApi?: (...args: any[]) => any}
    use?: (middleware: (ctx: any, next: () => Promise<void>) => any) => any
} | undefined): void {
    if (!bot) return
    installBotUiEmojiInterceptor(bot.telegram)
    if (typeof bot.use === 'function' && !(bot as any)[WRAPPED_TELEGRAF]) {
        ;(bot as any)[WRAPPED_TELEGRAF] = true
        bot.use((ctx, next) => {
            installBotUiEmojiInterceptor(ctx?.telegram)
            return next()
        })
    }
}
