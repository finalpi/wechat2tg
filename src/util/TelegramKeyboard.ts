import {formatBotUiButtonText} from './BotUiEmoji'

export type TelegramButtonStyle = 'primary' | 'success' | 'danger'

export interface TelegramCallbackButton {
    text: string
    callback_data: string
    style?: TelegramButtonStyle
}

export interface TelegramUrlButton {
    text: string
    url: string
    style?: TelegramButtonStyle
}

export type TelegramInlineButton = TelegramCallbackButton | TelegramUrlButton

const VALID_BUTTON_STYLES = new Set<TelegramButtonStyle>(['primary', 'success', 'danger'])

export function normalizeTelegramButtonStyle(value: unknown): TelegramButtonStyle | undefined {
    return typeof value === 'string' && VALID_BUTTON_STYLES.has(value as TelegramButtonStyle)
        ? (value as TelegramButtonStyle)
        : undefined
}

export function styledCallbackButton(text: string, callback_data: string, style?: TelegramButtonStyle): TelegramCallbackButton {
    const validStyle = normalizeTelegramButtonStyle(style)
    return validStyle ? {text, callback_data, style: validStyle} : {text, callback_data}
}

export function styledUrlButton(text: string, url: string, style?: TelegramButtonStyle): TelegramUrlButton {
    const validStyle = normalizeTelegramButtonStyle(style)
    return validStyle ? {text, url, style: validStyle} : {text, url}
}

function isValidInlineUrl(value: unknown): value is string {
    if (typeof value !== 'string' || !value.trim() || value.length > 2048 || /[\u0000-\u001f\u007f\s]/.test(value)) {
        return false
    }
    try {
        const parsed = new URL(value)
        return ['http:', 'https:'].includes(parsed.protocol) && Boolean(parsed.hostname) && !parsed.username && !parsed.password
    } catch {
        return false
    }
}

/** One normalization boundary for text, media and their caption edits.
 * Legacy flat/query buttons and nested rows remain accepted; invalid entries
 * must never make the underlying message fail. */
export function telegramCallbackButtons(value:unknown):TelegramCallbackButton[] {
    if(!Array.isArray(value))return []
    return value.flat().flatMap(button=>{
        const data = button?.callback_data || button?.query
        if (!(typeof button?.text === 'string' && button.text.trim() && typeof data === 'string'
            && Buffer.byteLength(data,'utf8') > 0 && Buffer.byteLength(data,'utf8') <= 64)) {
            return []
        }
        return [styledCallbackButton(formatBotUiButtonText(button.text, data), data, button?.style)]
    })
}

/** Bot API inline button normalization accepting both callback_data and safe http(s) URL buttons. */
export function telegramInlineButtons(value: unknown): TelegramInlineButton[] {
    if (!Array.isArray(value)) return []
    return value.flat().flatMap<TelegramInlineButton>(button => {
        if (!(typeof button?.text === 'string' && button.text.trim())) return []
        const data = button?.callback_data || button?.query
        if (typeof data === 'string' && Buffer.byteLength(data, 'utf8') > 0 && Buffer.byteLength(data, 'utf8') <= 64) {
            return [styledCallbackButton(formatBotUiButtonText(button.text, data), data, button?.style)]
        }
        if (isValidInlineUrl(button?.url)) {
            return [styledUrlButton(formatBotUiButtonText(button.text), button.url, button?.style)]
        }
        return []
    })
}