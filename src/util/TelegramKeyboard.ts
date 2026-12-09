import {formatBotUiButtonText} from './BotUiEmoji'

export type TelegramButtonStyle = 'primary' | 'success' | 'danger'

export interface TelegramCallbackButton {
    text: string
    callback_data: string
    style?: TelegramButtonStyle
}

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