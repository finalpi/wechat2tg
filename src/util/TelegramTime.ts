import {FormatUtils} from './FormatUtils'

/**
 * Official Bot API 9.5 `<tg-time>` date_time format specifiers (`r|w?[dD]?[tT]?`).
 * Older Telegram clients ignore the tag and display its inner fallback text verbatim.
 */
export type TelegramTimeFormat =
    | 'r'
    | 'w'
    | 'd' | 'D'
    | 't' | 'T'
    | 'dt' | 'dT' | 'Dt' | 'DT'
    | 'wd' | 'wD' | 'wt' | 'wT'
    | 'wdt' | 'wdT' | 'wDt' | 'wDT'

const VALID_TIME_FORMAT = /^(?:r|w?[dD]?[tT]?)$/
const MIN_UNIX_SECONDS = 946684800 // 2000-01-01T00:00:00Z
const MAX_UNIX_SECONDS = 4102444800 // 2100-01-01T00:00:00Z

export function normalizeUnixSeconds(value: unknown): number | undefined {
    if (typeof value === 'number') {
        if (!Number.isFinite(value) || value <= 0) return undefined
        const seconds = value > 1e11 ? Math.floor(value / 1000) : Math.floor(value)
        return seconds >= MIN_UNIX_SECONDS && seconds <= MAX_UNIX_SECONDS ? seconds : undefined
    }
    if (typeof value === 'string') {
        const raw = value.trim()
        if (!raw) return undefined
        if (/^\d{10}(?:\d{3})?$/.test(raw)) {
            return normalizeUnixSeconds(Number(raw))
        }
        if (/^\d{4}-\d\d-\d\dT\d\d:\d\d.*(?:Z|[+-]\d\d:\d\d)$/i.test(raw)) {
            const parsed = Date.parse(raw)
            return Number.isFinite(parsed) ? normalizeUnixSeconds(parsed) : undefined
        }
    }
    return undefined
}

/**
 * Render a Telegram Bot API 9.5 `<tg-time>` HTML entity with a safe escaped
 * fallback text. Returns plain escaped fallback when unixSeconds is invalid.
 */
export function formatTelegramTimeHtml(
    unixSeconds: unknown,
    fallbackText: string,
    format?: TelegramTimeFormat,
): string {
    const escaped = FormatUtils.escapeHtml(fallbackText)
    const unix = normalizeUnixSeconds(unixSeconds)
    if (!unix || !escaped) return escaped
    const fmt = format && VALID_TIME_FORMAT.test(format) ? ` format="${format}"` : ''
    return `<tg-time unix="${unix}"${fmt}>${escaped}</tg-time>`
}
