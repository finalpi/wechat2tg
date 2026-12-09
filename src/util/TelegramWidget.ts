import * as zlib from 'node:zlib'
import {FormatUtils} from './FormatUtils'
import {telegramDisplay} from './TelegramPresentation'
import {readWechatRedPacket} from './WechatRedPacket'
import {readWechatTransfer} from './WechatTransfer'
import {telegramCallbackButtons, type TelegramCallbackButton} from './TelegramKeyboard'

export const WIDGET_MAX_RAW_BYTES = 32_768
export const WIDGET_MAX_ZLIB_BYTES = 4_096

export interface WidgetValidationResult {
    ok: boolean
    rawBytes: number
    compressedBytes: number
}

/**
 * Validate raw UTF-8 byte length (<= 32,768) and zlib level-9 compressed size
 * (<= 4,096) against the official Bot API 10.4 `sendWidget` limits.
 */
export function validateTelegramWidgetHtml(html: string): WidgetValidationResult {
    const buf = Buffer.from(html, 'utf8')
    const rawBytes = buf.length
    if (rawBytes < 1 || rawBytes > WIDGET_MAX_RAW_BYTES) {
        return {ok: false, rawBytes, compressedBytes: 0}
    }
    const compressedBytes = zlib.deflateSync(buf, {level: 9}).length
    return {
        ok: compressedBytes <= WIDGET_MAX_ZLIB_BYTES,
        rawBytes,
        compressedBytes,
    }
}

export interface RedPacketWidgetInput {
    title: string
    sender?: string
    statusText?: string
}

/**
 * WeChat-inspired red-envelope HTML Widget (zero external requests, inline SVG,
 * self-contained CSS). Designed for Bot API 10.4 private-chat bubbles.
 */
export function buildRedPacketWidgetHtml(input: RedPacketWidgetInput): string {
    const title = FormatUtils.escapeHtml((input.title || '恭喜发财，大吉大利').trim().slice(0, 120))
    const sender = FormatUtils.escapeHtml((input.sender || '').trim().slice(0, 64))
    const status = FormatUtils.escapeHtml((input.statusText || '点击下方按钮拆开').trim().slice(0, 48))
    return `<style>
body{margin:0;font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",Roboto,sans-serif}
.c{border-radius:12px;overflow:hidden;background:linear-gradient(145deg,#ef6844,#d83c26);color:#fff}
.t{display:flex;align-items:center;gap:12px;padding:14px 14px 12px}
.i{width:40px;height:40px;flex:0 0 40px;border-radius:10px;background:rgba(255,226,154,.2);display:flex;align-items:center;justify-content:center}
.m{min-width:0;flex:1}
.h{font-size:15px;font-weight:600;line-height:1.3;word-break:break-word}
.s{margin-top:3px;font-size:12px;color:rgba(255,244,230,.86)}
.f{display:flex;justify-content:space-between;align-items:center;padding:6px 14px;background:rgba(0,0,0,.12);font-size:11px;color:rgba(255,244,230,.88)}
</style>
<div class="c">
<div class="t">
<div class="i"><svg viewBox="0 0 32 32" width="24" height="24"><rect x="4" y="4" width="24" height="24" rx="5" fill="#f7c86a"/><path d="M4 12 Q16 20 28 12" fill="none" stroke="#d83c26" stroke-width="2"/><circle cx="16" cy="16" r="4" fill="#d83c26"/></svg></div>
<div class="m"><div class="h">${title}</div><div class="s">${status}</div></div>
</div>${sender ? `\n<div class="f"><span>${sender}</span></div>` : ''}
</div>`
}

export interface TransferWidgetInput {
    amountText: string
    label: string
    memo?: string
    sender?: string
    received?: boolean
}

/**
 * WeChat-inspired transfer HTML Widget (amber/gold active card, softened when
 * already received). Zero network dependencies, inline SVG.
 */
export function buildTransferWidgetHtml(input: TransferWidgetInput): string {
    const amount = FormatUtils.escapeHtml((input.amountText || '¥0.00').trim().slice(0, 32))
    const label = FormatUtils.escapeHtml((input.label || '微信转账').trim().slice(0, 48))
    const memo = FormatUtils.escapeHtml((input.memo || '').trim().slice(0, 100))
    const sender = FormatUtils.escapeHtml((input.sender || '').trim().slice(0, 64))
    const bg = input.received
        ? 'linear-gradient(145deg,#d6a86e,#c29155)'
        : 'linear-gradient(145deg,#f7a531,#e48312)'
    return `<style>
body{margin:0;font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",Roboto,sans-serif}
.c{border-radius:12px;overflow:hidden;background:${bg};color:#fff}
.t{display:flex;align-items:center;gap:12px;padding:14px 14px 12px}
.i{width:40px;height:40px;flex:0 0 40px;border-radius:50%;border:2px solid rgba(255,255,255,.78);display:flex;align-items:center;justify-content:center}
.m{min-width:0;flex:1}
.a{font-size:18px;font-weight:700;line-height:1.2}
.s{margin-top:3px;font-size:12px;color:rgba(255,250,242,.92);word-break:break-word}
.f{display:flex;justify-content:space-between;align-items:center;padding:6px 14px;background:rgba(0,0,0,.11);font-size:11px;color:rgba(255,250,242,.88)}
</style>
<div class="c">
<div class="t">
<div class="i"><svg viewBox="0 0 24 24" width="20" height="20" fill="none" stroke="#fff" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M7 10h10l-3-3"/><path d="M17 14H7l3 3"/></svg></div>
<div class="m"><div class="a">${amount}</div><div class="s">${memo || label}</div></div>
</div>${(memo && label) || sender ? `\n<div class="f">${memo && label ? `<span>${label}</span>` : ''}${sender ? `<span>${sender}</span>` : ''}</div>` : ''}
</div>`
}

export interface MiniProgramWidgetInput {
    title: string
    appName?: string
    description?: string
    sender?: string
}

/**
 * Native-themed WeChat Mini Program HTML Widget adapting automatically to
 * Telegram's light/dark bubble palette via `--tg-theme-*` CSS variables.
 */
export function buildMiniProgramWidgetHtml(input: MiniProgramWidgetInput): string {
    const title = FormatUtils.escapeHtml((input.title || '').trim().slice(0, 140))
    const appName = FormatUtils.escapeHtml((input.appName || '').trim().slice(0, 64))
    const desc = FormatUtils.escapeHtml((input.description || '').trim().slice(0, 160))
    const sender = FormatUtils.escapeHtml((input.sender || '').trim().slice(0, 64))
    return `<style>
body{margin:0;font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",Roboto,sans-serif;color:var(--tg-theme-text-color,#1f2329)}
.c{padding:12px 14px 10px;background:var(--tg-theme-bg-color,transparent)}
.top{display:flex;align-items:center;gap:6px;font-size:12px;color:var(--tg-theme-hint-color,#8a8f99);margin-bottom:8px}
.b{display:inline-flex;align-items:center;justify-content:center;width:18px;height:18px;border-radius:50%;background:var(--tg-theme-button-color,#3390ec);color:var(--tg-theme-button-text-color,#fff)}
.h{font-size:15px;font-weight:600;line-height:1.35;word-break:break-word}
.d{margin-top:4px;font-size:13px;color:var(--tg-theme-subtitle-text-color,var(--tg-theme-hint-color,#6e747c));line-height:1.4;word-break:break-word}
.f{margin-top:10px;padding-top:7px;border-top:1px solid var(--tg-theme-section-separator-color,rgba(128,128,128,.2));display:flex;justify-content:space-between;font-size:11px;color:var(--tg-theme-hint-color,#8a8f99)}
</style>
<div class="c">${appName ? `\n<div class="top"><span class="b"><svg viewBox="0 0 24 24" width="11" height="11" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round"><path d="M9 15a3 3 0 1 1 3-3v0a3 3 0 1 0 3 3"/></svg></span><span>${appName}</span></div>` : ''}
<div class="h">${title || appName}</div>${desc ? `<div class="d">${desc}</div>` : ''}${sender ? `\n<div class="f"><span>${sender}</span></div>` : ''}
</div>`
}

export function buildWechatWidgetForMessage(params: {
    sourceType?: string
    sourceText?: string
    sender?: string
    hasRedPacketCover?: boolean
}): string | undefined {
    const type = String(params.sourceType || '')
    const source = String(params.sourceText || '')
    if (!source) return undefined

    if (type === 'red_packet' && !params.hasRedPacketCover) {
        const packet = readWechatRedPacket(source, false)
        if (!packet) return undefined
        return buildRedPacketWidgetHtml({
            title: packet.title || '微信红包',
            sender: params.sender,
            statusText: packet.claimable ? '点击下方按钮拆开' : '请在微信中查看',
        })
    }

    if (type === 'transfer') {
        const packet = readWechatTransfer(source)
        if (!packet) return undefined
        const label = packet.received ? '已收款' : packet.claimable ? '待收款' : '请在微信查看'
        return buildTransferWidgetHtml({
            amountText: `¥${(packet.amountFen / 100).toFixed(2)}`,
            label,
            memo: packet.memo,
            sender: params.sender,
            received: packet.received,
        })
    }

    if (type === '10' || type === 'MiniApp' || /<weappinfo(?:\s|>)/i.test(source)) {
        const titleMatch = /<title>(?:<!\[CDATA\[)?([\s\S]*?)(?:\]\]>)?<\/title>/i.exec(source)
        const appMatch = /<sourcedisplayname>(?:<!\[CDATA\[)?([\s\S]*?)(?:\]\]>)?<\/sourcedisplayname>/i.exec(source)
        const descMatch = /<des>(?:<!\[CDATA\[)?([\s\S]*?)(?:\]\]>)?<\/des>/i.exec(source)
        const title = titleMatch?.[1]?.trim()
        if (!title) return undefined
        return buildMiniProgramWidgetHtml({
            title,
            appName: appMatch?.[1]?.trim(),
            description: descMatch?.[1]?.trim(),
            sender: params.sender,
        })
    }

    return undefined
}

function isWidgetRejected(error: unknown): boolean {
    const candidate = error as {response?: {error_code?: unknown; description?: unknown}; error_code?: unknown; description?: unknown}
    const res = candidate?.response ?? candidate
    const code = typeof res?.error_code === 'number' ? res.error_code : undefined
    const desc = typeof res?.description === 'string' ? res.description : ''
    if (code === 404) {
        return /^(?:Not Found|(?:Error|Bad Request): Not Found)$/i.test(desc)
            || /sendWidget|unknown method|unsupported/i.test(desc)
    }
    return code === 400 && /widget|private chat|html|compress|unsupported|not allowed|bad request/i.test(desc)
}

export interface SendWidgetRequest {
    chatId: number
    threadId?: number
    html: string
    caption?: string
    replyId?: number
    inlineKeyboard?: unknown
}

/**
 * Attempt Bot API 10.4 `sendWidget` in private chats (`chatId > 0`).
 * Returns `{ message_id }` on success, or `undefined` when ineligible or
 * cleanly rejected so callers fall back transparently to standard delivery.
 */
export async function trySendTelegramWidget(
    callApi: (method: string, payload: Record<string, unknown>) => Promise<unknown>,
    req: SendWidgetRequest,
): Promise<{message_id: number} | undefined> {
    // Production Telegram Bot API currently restricts sendWidget to private chats.
    if (!Number.isSafeInteger(req.chatId) || req.chatId <= 0) return undefined
    if (!telegramDisplay.allows('widget', req.chatId)) return undefined
    const check = validateTelegramWidgetHtml(req.html)
    if (!check.ok) return undefined

    const buttons: TelegramCallbackButton[] = telegramCallbackButtons(req.inlineKeyboard)
    const payload: Record<string, unknown> = {
        chat_id: req.chatId,
        html: req.html,
        ...(typeof req.threadId === 'number' && Number.isSafeInteger(req.threadId) && req.threadId > 1
            ? {message_thread_id: req.threadId}
            : {}),
        ...(req.caption ? {caption: req.caption, parse_mode: 'HTML', show_caption_above_media: true} : {}),
        ...(req.replyId ? {reply_parameters: {message_id: req.replyId}} : {}),
        ...(buttons.length ? {reply_markup: {inline_keyboard: [buttons]}} : {}),
    }

    try {
        const res = await callApi('sendWidget', payload) as {message_id?: unknown} | undefined
        const id = Number(res?.message_id)
        if (Number.isSafeInteger(id) && id > 0) return {message_id: id}
        return undefined
    } catch (error) {
        if (isWidgetRejected(error)) {
            telegramDisplay.reject('widget', req.chatId)
            return undefined
        }
        throw error
    }
}
