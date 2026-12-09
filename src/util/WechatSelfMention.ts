import {FormatUtils} from './FormatUtils'

export interface SelfMentionDetection {
    mentionedSelf: boolean
    mentionedAll: boolean
    selfIndex: number
    atUserList: string[]
}

export interface LinkSelfMentionsOptions {
    tgUserId?: number | string
    selfNames?: Array<string | undefined | null>
    mentionedSelf: boolean
    mentionedAll: boolean
    selfIndex?: number
}

const HTML_SEGMENT_RE = /(<a\b[^>]*>[\s\S]*?<\/a>|<[^>]+>)/gi
const WECHAT_MENTION_SPACE = '\u2005'

function escapeRegex(value: string): string {
    return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
}

/**
 * Extract ordered, trimmed wxids from WeChat `<msgsource><atuserlist>...</atuserlist></msgsource>`.
 * Handles optional CDATA wrappers, whitespace, and leading/trailing commas.
 */
export function parseWechatAtUserList(msgSource?: string): string[] {
    if (!msgSource || typeof msgSource !== 'string') return []
    const match = msgSource.match(/<atuserlist\b[^>]*>([\s\S]*?)<\/atuserlist>/i)
    if (!match) return []
    const raw = match[1]
        .replace(/<!\[CDATA\[([\s\S]*?)\]\]>/g, '$1')
        .trim()
    if (!raw) return []
    return raw
        .split(',')
        .map(token => token.trim())
        .filter(Boolean)
}

/**
 * Detect whether a WeChat group message actually mentions the current account
 * (directly via wxid in `<atuserlist>` or via `notify@all`), avoiding puppet's
 * missing trim() and missing `notify@all` checks.
 */
export function detectWechatSelfMention(params: {
    msgSource?: string
    selfWxId?: string
    puppetMentionSelf?: boolean
}): SelfMentionDetection {
    const atUserList = parseWechatAtUserList(params.msgSource)
    const selfWxId = String(params.selfWxId || '').trim()
    const mentionedAll = atUserList.some(id => id.toLowerCase() === 'notify@all')
    const selfIndex = selfWxId ? atUserList.indexOf(selfWxId) : -1
    const mentionedSelf = selfIndex >= 0 || Boolean(params.puppetMentionSelf)
    return {mentionedSelf, mentionedAll, selfIndex, atUserList}
}

function validTelegramUserId(tgUserId?: number | string): string | undefined {
    if (tgUserId === undefined || tgUserId === null) return undefined
    const num = Number(tgUserId)
    if (!Number.isSafeInteger(num) || num <= 0) return undefined
    return String(num)
}

function mapTextSegments(html: string, fn: (segment: string) => string): string {
    const parts = html.split(HTML_SEGMENT_RE)
    for (let i = 0; i < parts.length; i += 2) {
        if (parts[i]) parts[i] = fn(parts[i])
    }
    return parts.join('')
}

/**
 * Turn real WeChat `@self` and `@所有人` mentions in an escaped Telegram HTML body
 * into real clickable Telegram `<a href="tg://user?id=...">` mentions.
 *
 * Resolution order:
 * 1. `@所有人` when `mentionedAll` is true.
 * 2. Any known self display name (group nickname, global nickname), longest-first.
 * 3. Positional fallback using `selfIndex` in `<atuserlist>` matched against native
 *    WeChat `@name\u2005` mention tokens (covers sender-side private remarks).
 * 4. Guaranteed non-destructive prefix `<a href="tg://user?id=...">@你</a> ` when
 *    WeChat confirmed self-mention (`mentionedSelf`) but no token could be matched.
 */
export function linkWechatSelfMentionsHtml(html: string, options: LinkSelfMentionsOptions): string {
    if (!html || (!options.mentionedSelf && !options.mentionedAll)) return html
    const userId = validTelegramUserId(options.tgUserId)
    if (!userId) return html

    const wrap = (label: string) => `<a href="tg://user?id=${userId}">${label}</a>`
    let result = html
    let linkedAll = false
    let linkedSelf = false

    if (options.mentionedAll) {
        result = mapTextSegments(result, segment => {
            const replaced = segment.replace(
                new RegExp(`@所有人(?=${WECHAT_MENTION_SPACE}|\\s|$|[，。！？,.!?:;：；、])`, 'g'),
                match => {
                    linkedAll = true
                    return wrap(match)
                },
            )
            return replaced
        })
    }

    if (options.mentionedSelf) {
        const uniqueNames = Array.from(
            new Set(
                (options.selfNames || [])
                    .map(name => String(name || '').trim())
                    .filter(Boolean),
            ),
        ).sort((a, b) => b.length - a.length)

        for (const name of uniqueNames) {
            const escaped = FormatUtils.escapeHtml(name)
            if (!escaped) continue
            const pattern = new RegExp(
                `@${escapeRegex(escaped)}(?=${WECHAT_MENTION_SPACE}|\\s|$|[，。！？,.!?:;：；、])`,
                'g',
            )
            result = mapTextSegments(result, segment => segment.replace(pattern, match => {
                linkedSelf = true
                return wrap(match)
            }))
            if (linkedSelf) break
        }

        // Positional fallback for sender-side custom remarks (WeChat puts wxids in
        // `<atuserlist>` in the same order as native `@name\u2005` tokens in text).
        if (!linkedSelf) {
            const tokenRe = new RegExp(`@[^${WECHAT_MENTION_SPACE}\\r\\n@]{1,64}(?=${WECHAT_MENTION_SPACE})`, 'g')
            const parts = result.split(HTML_SEGMENT_RE)
            const occurrences: Array<{partIndex: number; start: number; end: number; text: string}> = []
            for (let i = 0; i < parts.length; i += 2) {
                const seg = parts[i]
                if (!seg) continue
                tokenRe.lastIndex = 0
                let m: RegExpExecArray | null
                while ((m = tokenRe.exec(seg)) !== null) {
                    occurrences.push({
                        partIndex: i,
                        start: m.index,
                        end: m.index + m[0].length,
                        text: m[0],
                    })
                }
            }
            const targetIdx = typeof options.selfIndex === 'number' && options.selfIndex >= 0 && options.selfIndex < occurrences.length
                ? options.selfIndex
                : (occurrences.length === 1 ? 0 : -1)
            if (targetIdx >= 0) {
                const target = occurrences[targetIdx]
                const seg = parts[target.partIndex]
                parts[target.partIndex] = `${seg.slice(0, target.start)}${wrap(target.text)}${seg.slice(target.end)}`
                result = parts.join('')
                linkedSelf = true
            }
        }

        if (!linkedSelf && !linkedAll) {
            result = `${wrap('@你')} ${result}`
        }
    }

    return result
}
