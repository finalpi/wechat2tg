import type {Context} from 'telegraf'
import {telegramDisplay} from './TelegramPresentation'
import {articleMessageRejected} from './TelegramArticleMessage'
import {htmlToRichHtml} from './DirectoryPageDelivery'
export {htmlToRichHtml}

export type RichCardReplyMarkup = {
    inline_keyboard: Array<Array<Record<string, unknown>>>
}

export type RichCardInput = {
    /** Standard Telegram Bot API HTML (used for fallback & auto-converted to rich HTML when richHtml/richMessage omitted). */
    html: string
    /** Optional explicit plain-text fallback when HTML parsing fails. */
    plain?: string
    /** Optional explicit native rich_message HTML string (<h4>, <p>, <hr/>, <footer>, <img>). */
    richHtml?: string
    /** Optional explicit structured rich_message object (e.g. { blocks: [...] }). */
    richMessage?: Record<string, unknown>
    /** Optional single binary photo attachment (e.g. avatar or card image). */
    photo?: {source: Buffer; filename: string; id?: string}
    reply_markup?: RichCardReplyMarkup
    protect_content?: boolean
    disable_web_page_preview?: boolean
}

export type RichCardDeliveryOptions = {
    chatId?: number
    threadId?: number
    /** When true, edit messageId in-place if possible. */
    edit?: boolean
    /** Existing message id to edit (when edit=true) or delete after sending replacement (when deletePrevious=true). */
    messageId?: number
    /** Delete previous messageId after sending a new message (e.g. photo <-> text transition). */
    deletePrevious?: boolean
    /** Force compatibility (HTML) mode. */
    compatibility?: boolean
}

export type RichCardResult = {
    ok: boolean
    mode: 'rich' | 'html' | 'plain' | 'none'
    messageId?: number
}

function apiError(error: unknown): {code?: number; description: string} {
    const candidate = error as {response?: {error_code?: unknown; description?: unknown}; error_code?: unknown; description?: unknown}
    const res = candidate?.response ?? candidate
    return {
        code: typeof res?.error_code === 'number' ? res.error_code : undefined,
        description: typeof res?.description === 'string' ? res.description : '',
    }
}

function isNotModified(error: unknown): boolean {
    const {code, description} = apiError(error)
    return code === 400 && /message is not modified/i.test(description)
}

function isUneditable(error: unknown): boolean {
    const {code, description} = apiError(error)
    return code === 400 && /message to edit not found|message (?:can't|cannot|can not) be edited|message was deleted|there is no text in the message to edit|there is no media in the message to edit/i.test(description)
}

function isRichRejected(error: unknown): boolean {
    if (articleMessageRejected(error)) return true
    const {code, description} = apiError(error)
    if (code === 404) {
        return /^(?:Not Found|(?:Error|Bad Request): Not Found)$/i.test(description)
            || /(?:method|sendRichMessage).*(?:not found|not available|unavailable|unsupported|unknown)|(?:unknown|unsupported) method/i.test(description)
    }
    return code === 400 && (
        /(?:message )?text is empty|text (?:is required|must be non-empty)/i.test(description)
        || (/(?:rich[ _-]?(?:message|text|block)|InputRichMessage)/i.test(description)
            && /invalid|unsupported|not supported|can't parse|cannot parse|failed to parse|expected|required|not allowed|must be|too (?:long|large)/i.test(description))
    )
}

function messageIdOf(value: unknown): number | undefined {
    const id = (value as {message_id?: unknown} | undefined)?.message_id
    return typeof id === 'number' && Number.isSafeInteger(id) && id > 0 ? id : undefined
}

async function deleteBestEffort(ctx: Pick<Context, 'telegram'>, chatId: number, messageId?: number): Promise<void> {
    if (!messageId || !Number.isSafeInteger(messageId) || messageId <= 0) return
    if (typeof ctx.telegram?.callApi !== 'function') return
    await (ctx.telegram.callApi as (m: string, p: Record<string, unknown>) => Promise<unknown>)('deleteMessage', {
        chat_id: chatId,
        message_id: messageId,
    }).catch(() => undefined)
}

/**
 * Rich-first delivery helper for interactive Bot UI cards.
 * Attempts Telegram native sendRichMessage / editMessageText({ rich_message })
 * when richMessage is allowed for the chat, falling back transparently to HTML
 * sendPhoto / editMessageText / sendMessage when in compatible mode or rejected.
 */
export async function deliverRichCard(
    ctx: Partial<Context> & {telegram?: Pick<Context['telegram'], 'callApi'>},
    input: RichCardInput,
    options: RichCardDeliveryOptions = {},
): Promise<RichCardResult> {
    const sourceMsg = (ctx.callbackQuery?.message ?? ctx.message) as {message_id?: number; message_thread_id?: number; chat?: {id: number}} | undefined
    const chatId = options.chatId ?? sourceMsg?.chat?.id ?? ctx.chat?.id
    if (chatId === undefined) return {ok: false, mode: 'none'}
    const rawThread = options.threadId ?? sourceMsg?.message_thread_id
    const threadOpts = typeof rawThread === 'number' && Number.isSafeInteger(rawThread) && rawThread > 1
        ? {message_thread_id: rawThread} : {}
    const messageId = options.messageId ?? (options.edit || options.deletePrevious ? sourceMsg?.message_id : undefined)
    const canRaw = typeof ctx.telegram?.callApi === 'function'
    const callApi = canRaw
        ? (method: string, payload: Record<string, unknown>) =>
            (ctx.telegram!.callApi as (m: string, p: Record<string, unknown>) => Promise<unknown>)(method, payload)
        : undefined
    const allowRich = Boolean(callApi && !options.compatibility && telegramDisplay.allows('richMessage', chatId))

    if (allowRich && callApi) {
        const photoId = input.photo ? (input.photo.id || 'card_photo') : undefined
        const richObj: Record<string, unknown> = input.richMessage
            ? input.richMessage
            : {
                html: input.richHtml ?? htmlToRichHtml(input.html, photoId),
                ...(input.photo && photoId ? {media: [{id: photoId, media: {type: 'photo', media: `attach://${photoId}`}}]} : {}),
                skip_entity_detection: true,
            }
        const attachments: Record<string, unknown> = input.photo && photoId
            ? {[photoId]: {source: input.photo.source, filename: input.photo.filename}}
            : {}
        const richField = input.photo ? JSON.stringify(richObj) : richObj

        let tryEdit = Boolean(options.edit && messageId && !input.photo)
        for (let attempt = 0; attempt < 2; attempt++) {
            try {
                if (tryEdit && messageId) {
                    const edited = await callApi('editMessageText', {
                        chat_id: chatId,
                        message_id: messageId,
                        rich_message: richField,
                        ...(input.reply_markup ? {reply_markup: input.reply_markup} : {}),
                    })
                    return {ok: true, mode: 'rich', messageId: messageIdOf(edited) ?? messageId}
                }
                const sent = await callApi('sendRichMessage', {
                    chat_id: chatId,
                    ...threadOpts,
                    ...(input.protect_content ? {protect_content: true} : {}),
                    ...(input.reply_markup ? {reply_markup: input.reply_markup} : {}),
                    ...attachments,
                    rich_message: richField,
                })
                const sentId = messageIdOf(sent)
                if ((options.deletePrevious || options.edit) && messageId && messageId !== sentId) {
                    await deleteBestEffort(ctx as Pick<Context, 'telegram'>, chatId, messageId)
                }
                return {ok: true, mode: 'rich', messageId: sentId}
            } catch (error) {
                if (tryEdit && isNotModified(error)) {
                    return {ok: true, mode: 'rich', messageId}
                }
                if (tryEdit && isUneditable(error)) {
                    tryEdit = false
                    continue
                }
                if (isRichRejected(error)) {
                    telegramDisplay.reject('richMessage', chatId)
                    break
                }
                return {ok: false, mode: 'none'}
            }
        }
    }

    // HTML / plain fallback
    if (callApi && input.photo && input.html.length <= 1024) {
        try {
            const sent = await callApi('sendPhoto', {
                chat_id: chatId,
                ...threadOpts,
                photo: {source: input.photo.source, filename: input.photo.filename},
                caption: input.html,
                parse_mode: 'HTML',
                ...(input.protect_content ? {protect_content: true} : {}),
                ...(input.reply_markup ? {reply_markup: input.reply_markup} : {}),
            })
            const sentId = messageIdOf(sent)
            if ((options.deletePrevious || options.edit) && messageId && messageId !== sentId) {
                await deleteBestEffort(ctx as Pick<Context, 'telegram'>, chatId, messageId)
            }
            return {ok: true, mode: 'html', messageId: sentId}
        } catch {
            // Fall through to text message.
        }
    }

    if (callApi) {
        let tryEdit = Boolean(options.edit && messageId)
        for (let attempt = 0; attempt < 2; attempt++) {
            try {
                if (tryEdit && messageId) {
                    const edited = await callApi('editMessageText', {
                        chat_id: chatId,
                        message_id: messageId,
                        text: input.html,
                        parse_mode: 'HTML',
                        ...(input.disable_web_page_preview ? {link_preview_options: {is_disabled: true}} : {}),
                        ...(input.reply_markup ? {reply_markup: input.reply_markup} : {}),
                    })
                    return {ok: true, mode: 'html', messageId: messageIdOf(edited) ?? messageId}
                }
                const sent = await callApi('sendMessage', {
                    chat_id: chatId,
                    ...threadOpts,
                    text: input.html,
                    parse_mode: 'HTML',
                    ...(input.protect_content ? {protect_content: true} : {}),
                    ...(input.disable_web_page_preview ? {link_preview_options: {is_disabled: true}} : {}),
                    ...(input.reply_markup ? {reply_markup: input.reply_markup} : {}),
                })
                const sentId = messageIdOf(sent)
                if ((options.deletePrevious || options.edit) && messageId && messageId !== sentId) {
                    await deleteBestEffort(ctx as Pick<Context, 'telegram'>, chatId, messageId)
                }
                return {ok: true, mode: 'html', messageId: sentId}
            } catch (error) {
                if (tryEdit && isNotModified(error)) {
                    return {ok: true, mode: 'html', messageId}
                }
                if (tryEdit && isUneditable(error)) {
                    tryEdit = false
                    continue
                }
                break
            }
        }
    }

    if (options.edit && typeof ctx.editMessageText === 'function') {
        try {
            const edited = await ctx.editMessageText(input.html, {
                parse_mode: 'HTML',
                ...(input.disable_web_page_preview ? {link_preview_options: {is_disabled: true}} : {}),
                ...(input.reply_markup ? {reply_markup: input.reply_markup as any} : {}),
            })
            return {ok: true, mode: 'html', messageId: messageIdOf(edited) ?? messageId}
        } catch (error) {
            if (isNotModified(error)) return {ok: true, mode: 'html', messageId}
            if (!isUneditable(error)) return {ok: false, mode: 'none'}
        }
    }

    if (typeof ctx.reply === 'function') {
        try {
            const sent = await ctx.reply(input.html, {
                parse_mode: 'HTML',
                ...threadOpts,
                ...(input.reply_markup ? {reply_markup: input.reply_markup as any} : {}),
            })
            return {ok: true, mode: 'html', messageId: messageIdOf(sent)}
        } catch {
            if (input.plain) {
                try {
                    const sent = await ctx.reply(input.plain, {
                        ...threadOpts,
                        ...(input.reply_markup ? {reply_markup: input.reply_markup as any} : {}),
                    })
                    return {ok: true, mode: 'plain', messageId: messageIdOf(sent)}
                } catch { /* ignore */ }
            }
        }
    }
    return {ok: false, mode: 'none'}
}
