import type {Context} from 'telegraf'
import type {DirectoryMarkup, DirectoryRichMessage, DirectoryRichText, DirectoryView} from './DirectoryPager'

/**
 * Convert a standard Telegram HTML card (<b>, <i>, <code>, <blockquote>, <a>)
 * into clean Telegram native rich_message HTML (<h4>, <p>, <blockquote>, <footer>).
 */
export function htmlToRichHtml(html: string, photoId?: string): string {
    const normalized = html.replace(/\r\n?/g, '\n').trim()
    const blocks: string[] = []
    if (photoId) {
        blocks.push(`<img src="tg://photo?id=${photoId}"/>`)
    }
    const paragraphs = normalized.split(/\n{2,}/)
    paragraphs.forEach((raw, index) => {
        const chunk = raw.trim()
        if (!chunk) return
        if (/^<blockquote(?:\s+expandable)?>[\s\S]*<\/blockquote>$/i.test(chunk)) {
            blocks.push(chunk.replace(/\n/g, '<br>'))
            return
        }
        if (index === 0 && !chunk.includes('\n') && /^<b>[\s\S]+<\/b>(?:\s*·\s*(?:<i>|<code>)[\s\S]+(?:<\/i>|<\/code>))?$/.test(chunk)) {
            blocks.push(`<h4>${chunk}</h4>`)
            return
        }
        if (index === paragraphs.length - 1 && paragraphs.length > 1 && !chunk.includes('\n') && /^<i>[\s\S]+<\/i>$/.test(chunk)) {
            blocks.push(`<footer>${chunk.slice(3, -4)}</footer>`)
            return
        }
        blocks.push(`<p>${chunk.replace(/\n/g, '<br>')}</p>`)
    })
    return blocks.join('\n')
}

export type DirectoryReplyOptions = {
    parse_mode?: 'HTML';
    reply_markup?: DirectoryMarkup;
    message_thread_id?: number;
};
type TopicMessage = {message_id?: number; message_thread_id?: number; chat?: {id: number}; rich_message?: unknown};
export type DirectoryDeliveryContext = {
    reply(text: string, extra?: DirectoryReplyOptions): Promise<unknown>;
    editMessageText?(text: string, extra?: Omit<DirectoryReplyOptions, 'message_thread_id'>): Promise<unknown>;
    telegram?: Pick<Context['telegram'], 'callApi'>;
    chat?: {id: number};
    message?: TopicMessage;
    callbackQuery?: {message?: TopicMessage};
};
export type DirectoryCallbackContext = {
    answerCbQuery(text?: string): Promise<unknown>;
};
export type DirectoryDeliveryResult = 'sent' | 'edited' | 'unchanged' | 'failed';

export type DirectoryDetailAvatar = {image: Buffer; label: string};
export type DirectoryDetailContent = {html: string; plain: string; richHtml?: string; richAvatar?: Buffer};
type RichPayload = {chat_id: number; rich_message: DirectoryRichMessage | string; reply_markup?: DirectoryMarkup; profile_avatar?: {source: Buffer; filename: string}};
type DirectoryApiPayloads = {
    sendRichMessage: RichPayload & {message_thread_id?: number};
    sendPhoto: {chat_id: number; photo: {source: Buffer; filename: string}; caption?: string; parse_mode?: 'HTML'; reply_markup?: DirectoryMarkup; message_thread_id?: number};
    sendMessage: {chat_id: number; text: string} & DirectoryReplyOptions;
    editMessageText: (RichPayload | ({chat_id: number; text: string} & Omit<DirectoryReplyOptions, 'message_thread_id'>)) & {message_id: number};
    deleteMessage: {chat_id: number; message_id: number};
};

/**
 * Telegraf 4's types predate sendRichMessage / editMessageText.rich_message.
 * Keep the assertion at this raw API boundary; all callers use our typed subset
 * of the official Bot API schema, not an untyped Context or an SDK upgrade.
 */
function callDirectoryApi<M extends keyof DirectoryApiPayloads>(
    ctx: DirectoryDeliveryContext, method: M, payload: DirectoryApiPayloads[M],
): Promise<unknown> {
    if (!ctx.telegram) throw new Error('Telegram API unavailable')
    // SAFETY: callApi forwards named Bot API methods unchanged. The payload map
    // above follows the official rich schema missing from Telegraf 4's typings.
    const callApi = ctx.telegram.callApi as unknown as
        <K extends keyof DirectoryApiPayloads>(method: K, payload: DirectoryApiPayloads[K]) => Promise<unknown>
    return callApi.call(ctx.telegram, method, payload)
}

function sourceMessage(ctx: DirectoryDeliveryContext): TopicMessage | undefined {
    return ctx.callbackQuery ? ctx.callbackQuery.message : ctx.message
}

/** Message.rich_message is not yet declared by the installed Telegraf types. */
export function isRichDirectoryMessage(ctx: DirectoryDeliveryContext): boolean {
    return sourceMessage(ctx)?.rich_message != null
}

/** Callback acknowledgement is best-effort, including already-expired queries. */
export async function answerDirectoryCallback(ctx: DirectoryCallbackContext, text?: string): Promise<void> {
    try {
        await ctx.answerCbQuery(text)
    } catch {
        // A stale callback must not reject the surrounding update handler.
    }
}

function topicOptions(threadId?: number): {message_thread_id?: number} {
    return typeof threadId === 'number' && Number.isSafeInteger(threadId) && threadId > 1 ? {message_thread_id: threadId} : {}
}

/** Transport errors and nonnumeric status codes are deliberately not classified. */
function apiRejection(error: unknown): {code: number; description: string} | undefined {
    if (!error || typeof error !== 'object') return undefined
    const candidate = error as {response?: unknown; error_code?: unknown; description?: unknown}
    const response = candidate.response ?? candidate
    if (!response || typeof response !== 'object') return undefined
    const apiError = response as {error_code?: unknown; description?: unknown}
    return (apiError.error_code === 400 || apiError.error_code === 404) && typeof apiError.description === 'string'
        ? {code: apiError.error_code, description: apiError.description} : undefined
}

function formattingRejected(description: string): boolean {
    return /can't parse (?:entities|message text)|can't find end of (?:an? )?entity|unsupported (?:start|end) tag/i.test(description)
}

function richRejected(error: unknown): boolean {
    const rejection = apiRejection(error)
    if (!rejection) return false
    const {code, description} = rejection
    if (code === 404) {
        return /^(?:Not Found|(?:Error|Bad Request): Not Found)$/i.test(description)
            || /(?:method|sendRichMessage).*(?:not found|not available|unavailable|unsupported|unknown)|(?:unknown|unsupported) method/i.test(description)
    }
    return formattingRejected(description)
        // Older Bot API servers can ignore rich_message and demand legacy text.
        || /(?:message )?text is empty|text (?:is required|must be non-empty)/i.test(description)
        || (/(?:rich[ _-]?(?:message|text|block)|InputRichMessage)/i.test(description)
            && /invalid|unsupported|not supported|can't parse|cannot parse|failed to parse|expected|required|not allowed|must be|too (?:long|large)/i.test(description))
}

/**
 * At most four attempts: native -> HTML -> plain, with at most one transition
 * from edit to send after an explicit missing/uneditable message rejection.
 * Never retry an ambiguous transport error, 5xx, 429, or generic 403.
 */
export async function deliverDirectoryPage(
    ctx: DirectoryDeliveryContext, view: DirectoryView, edit = false, compatibility = false, onRichRejected?:()=>void,
): Promise<DirectoryDeliveryResult> {
    const message = sourceMessage(ctx)
    const {chatId, threadId} = view.state.scope
    // A legacy ctx.reply cannot choose a chat. Fail closed rather than route a
    // saved view elsewhere; raw calls always address the saved scope explicitly.
    if ((ctx.chat && ctx.chat.id !== chatId) || (message?.chat && message.chat.id !== chatId)) return 'failed'
    const raw = typeof ctx.telegram?.callApi === 'function'
    let editing = edit
    let format: 'rich' | 'html' | 'plain' = !compatibility && raw ? 'rich' : 'html'
    for (let attempt = 0; attempt < 4; attempt++) {
        try {
            if (raw) {
                const payload: RichPayload | DirectoryApiPayloads['sendMessage'] = format === 'rich'
                    ? {chat_id: chatId, rich_message: view.rich_message, reply_markup: view.rich_reply_markup}
                    : {
                        chat_id: chatId, text: format === 'html' ? view.html : view.plain,
                        reply_markup: view.reply_markup,
                        ...(format === 'html' ? {parse_mode: 'HTML' as const} : {}),
                    }
                if (editing) {
                    const messageId = message?.message_id
                    if (messageId === undefined || !Number.isSafeInteger(messageId) || messageId <= 0) return 'failed'
                    await callDirectoryApi(ctx, 'editMessageText', {...payload, message_id: messageId})
                } else if ('rich_message' in payload) {
                    await callDirectoryApi(ctx, 'sendRichMessage', {...payload, ...topicOptions(threadId)})
                } else {
                    await callDirectoryApi(ctx, 'sendMessage', {...payload, ...topicOptions(threadId)})
                }
            } else {
                const text = format === 'html' ? view.html : view.plain
                const options: DirectoryReplyOptions = {
                    reply_markup: view.reply_markup,
                    ...(format === 'html' ? {parse_mode: 'HTML' as const} : {}),
                }
                if (editing) {
                    if (!ctx.editMessageText) return 'failed'
                    await ctx.editMessageText(text, options)
                } else {
                    const topic = topicOptions(threadId)
                    // A legacy reply helper may inherit its source topic. Without
                    // an explicit saved topic to override it, do not drift there.
                    if (!topic.message_thread_id && topicOptions(message?.message_thread_id).message_thread_id) return 'failed'
                    await ctx.reply(text, {...options, ...topic})
                }
            }
            return editing ? 'edited' : 'sent'
        } catch (error) {
            const rejection = apiRejection(error)
            if (!rejection) return 'failed'
            if (rejection.code === 400 && editing) {
                if (/message is not modified/i.test(rejection.description)) return 'unchanged'
                if (/message to edit not found|message (?:can't|cannot|can not) be edited|message was deleted|there is no text in the message to edit/i.test(rejection.description)) {
                    editing = false
                    continue
                }
            }
            if (format === 'rich' && richRejected(error)) {
                onRichRejected?.()
                format = 'html'
                continue
            }
            if (format === 'html' && rejection.code === 400 && formattingRejected(rejection.description)) {
                format = 'plain'
                continue
            }
            return 'failed'
        }
    }
    return 'failed'
}

export async function deleteDirectoryMessage(ctx: DirectoryDeliveryContext, chatId?: number, messageId?: number): Promise<void> {
    if (typeof ctx.telegram?.callApi !== 'function') return
    if (chatId === undefined || messageId === undefined || !Number.isSafeInteger(messageId) || messageId <= 0) return
    try {
        await callDirectoryApi(ctx, 'deleteMessage', {chat_id: chatId, message_id: messageId})
    } catch {
        // Best-effort cleanup when replacing a photo/text message in-place.
    }
}

/**
 * Native result/back links stay inside the rich body. When triggered from a
 * callback with reply_markup, edit the originating message in-place first so
 * interactive flows do not spam extra messages.
 */
export async function replyDirectoryText(
    ctx: DirectoryDeliveryContext, text: string, reply_markup?: DirectoryMarkup, avatar?: DirectoryDetailAvatar,
    compatibility = false, onRichRejected?:()=>void,
): Promise<boolean> {
    const message = sourceMessage(ctx)
    const topic = topicOptions(message?.message_thread_id)
    const callbackMessageId = ctx.callbackQuery?.message?.message_id
    const canEdit = Boolean(callbackMessageId && Number.isSafeInteger(callbackMessageId) && callbackMessageId > 0 && reply_markup && !avatar)
    if (!compatibility && reply_markup && (avatar || ctx.callbackQuery && isRichDirectoryMessage(ctx)) && typeof ctx.telegram?.callApi === 'function') {
        const chatId = message?.chat?.id ?? ctx.chat?.id
        if (chatId === undefined || (ctx.chat && ctx.chat.id !== chatId)) return false
        const content: DirectoryRichText = /^https?:\/\/[^\s<>]+$/i.test(text)
            ? {type: 'url', text, url: text} : text
        const rich_message: DirectoryRichMessage = {blocks: [{type: 'paragraph', text: content}], skip_entity_detection: true}
        if (avatar) rich_message.blocks.push({type: 'details', summary: avatar.label,
            blocks: [{type: 'photo', photo: {type: 'photo', media: 'attach://profile_avatar'}}]})
        for (const row of reply_markup.inline_keyboard) {
            if (!row.length) continue
            const links: DirectoryRichText[] = []
            for (const button of row) {
                if (links.length) links.push('    ')
                links.push('url' in button
                    ? {type: 'url', text: button.text, url: button.url}
                    : {type: 'button', button: {...button, style: 'link'}})
            }
            rich_message.blocks.push({type: 'paragraph', text: links})
        }
        let editing = canEdit
        for (let attempt = 0; attempt < 2; attempt++) {
            try {
                if (editing && callbackMessageId) {
                    await callDirectoryApi(ctx, 'editMessageText', {chat_id: chatId, message_id: callbackMessageId, rich_message})
                } else {
                    // Telegraf 4 does not know rich_message is a JSON form field. Serialize
                    // it explicitly when uploading the collapsed avatar as an attachment.
                    await callDirectoryApi(ctx, 'sendRichMessage', {chat_id: chatId, rich_message: avatar ? JSON.stringify(rich_message) : rich_message,
                        ...(avatar ? {profile_avatar: {source: avatar.image, filename: 'profile-avatar.png'}} : {}), ...topic})
                }
                return true
            } catch (error) {
                const rejection = apiRejection(error)
                if (editing && rejection?.code === 400) {
                    if (/message is not modified/i.test(rejection.description)) return true
                    if (/message to edit not found|message (?:can't|cannot|can not) be edited|message was deleted|there is no text in the message to edit/i.test(rejection.description)) {
                        editing = false
                        continue
                    }
                }
                const avatarRejected = avatar && rejection?.code === 400
                    && /wrong file identifier\/HTTP URL specified|IMAGE_PROCESS_FAILED|PHOTO_INVALID|can't parse (?:input media|file)|failed to (?:process|decode) (?:image|photo)/i.test(rejection.description)
                if (!richRejected(error) && !avatarRejected) return false
                if(richRejected(error))onRichRejected?.()
                break
            }
        }
        try {
            if (canEdit && callbackMessageId) {
                try {
                    await callDirectoryApi(ctx, 'editMessageText', {chat_id: chatId, message_id: callbackMessageId, text, reply_markup})
                    return true
                } catch (editError) {
                    const rejection = apiRejection(editError)
                    if (rejection?.code === 400 && /message is not modified/i.test(rejection.description)) return true
                    if (!rejection || rejection.code !== 400 || !/message to edit not found|message (?:can't|cannot|can not) be edited|message was deleted|there is no text in the message to edit/i.test(rejection.description)) {
                        return false
                    }
                }
            }
            await callDirectoryApi(ctx, 'sendMessage', {chat_id: chatId, text, reply_markup, ...topic})
            return true
        } catch {
            return false
        }
    }
    if (canEdit && callbackMessageId && typeof ctx.telegram?.callApi === 'function') {
        const chatId = message?.chat?.id ?? ctx.chat?.id
        if (chatId !== undefined && (!ctx.chat || ctx.chat.id === chatId)) {
            try {
                await callDirectoryApi(ctx, 'editMessageText', {chat_id: chatId, message_id: callbackMessageId, text, reply_markup})
                return true
            } catch (error) {
                const rejection = apiRejection(error)
                if (rejection?.code === 400 && /message is not modified/i.test(rejection.description)) return true
                if (!rejection || rejection.code !== 400 || !/message to edit not found|message (?:can't|cannot|can not) be edited|message was deleted|there is no text in the message to edit/i.test(rejection.description)) {
                    return false
                }
            }
        }
    }
    try {
        const legacyTopic = topicOptions(ctx.callbackQuery?.message?.message_thread_id ?? ctx.message?.message_thread_id)
        await ctx.reply(text, {...legacyTopic, ...(reply_markup ? {reply_markup} : {})})
        return true
    } catch {
        return false
    }
}

/**
 * Contact detail cards use a clean Telegram photo + HTML caption card when an
 * avatar is available (replacing the previous list message in-place by deleting
 * it), or edit the callback message in-place when text-only.
 */
export async function replyDirectoryDetail(
    ctx: DirectoryDeliveryContext,
    detail: DirectoryDetailContent,
    reply_markup?: DirectoryMarkup,
    avatar?: Buffer,
    compatibility = true,
    onRichRejected?: () => void,
): Promise<boolean> {
    const message = sourceMessage(ctx)
    const topic = topicOptions(message?.message_thread_id)
    const chatId = message?.chat?.id ?? ctx.chat?.id
    if (chatId !== undefined && ctx.chat && ctx.chat.id !== chatId) return false
    const raw = typeof ctx.telegram?.callApi === 'function' && chatId !== undefined
    const callbackMessageId = ctx.callbackQuery?.message?.message_id
    const hasEditableCallback = Boolean(raw && callbackMessageId && Number.isSafeInteger(callbackMessageId) && callbackMessageId > 0)
    if (raw && !compatibility) {
        const richMedia = detail.richAvatar ?? avatar
        const photoId = richMedia ? 'profile_avatar' : undefined
        const richObj: Record<string, unknown> = {
            html: detail.richHtml ?? htmlToRichHtml(detail.html, photoId),
            ...(richMedia ? {media: [{id: 'profile_avatar', media: {type: 'photo', media: 'attach://profile_avatar'}}]} : {}),
            skip_entity_detection: true,
        }
        const richField = richMedia ? JSON.stringify(richObj) : richObj
        let editingRich = Boolean(hasEditableCallback && !richMedia)
        for (let attempt = 0; attempt < 2; attempt++) {
            try {
                if (editingRich && callbackMessageId) {
                    await (ctx.telegram!.callApi as (m: string, p: Record<string, unknown>) => Promise<unknown>)('editMessageText', {
                        chat_id: chatId,
                        message_id: callbackMessageId,
                        rich_message: richField,
                        ...(reply_markup ? {reply_markup} : {}),
                    })
                } else {
                    await (ctx.telegram!.callApi as (m: string, p: Record<string, unknown>) => Promise<unknown>)('sendRichMessage', {
                        chat_id: chatId,
                        rich_message: richField,
                        ...(richMedia ? {profile_avatar: {source: richMedia, filename: 'profile-avatar.jpg'}} : {}),
                        ...(reply_markup ? {reply_markup} : {}),
                        ...topic,
                    })
                    if (hasEditableCallback) await deleteDirectoryMessage(ctx, chatId, callbackMessageId)
                }
                return true
            } catch (error) {
                const rejection = apiRejection(error)
                if (editingRich && rejection?.code === 400) {
                    if (/message is not modified/i.test(rejection.description)) return true
                    if (/message to edit not found|message (?:can't|cannot|can not) be edited|message was deleted|there is no text in the message to edit/i.test(rejection.description)) {
                        editingRich = false
                        continue
                    }
                }
                const avatarRejected = richMedia && rejection?.code === 400
                    && /wrong file identifier\/HTTP URL specified|IMAGE_PROCESS_FAILED|PHOTO_INVALID|can't parse (?:input media|file)|failed to (?:process|decode) (?:image|photo)/i.test(rejection.description)
                if (!richRejected(error) && !avatarRejected) break
                if (richRejected(error)) onRichRejected?.()
                break
            }
        }
    }
    if (raw && avatar && detail.plain.length <= 1024 && detail.html.length <= 1024) {
        let format: 'html' | 'plain' = 'html'
        for (let attempt = 0; attempt < 2; attempt++) {
            try {
                await callDirectoryApi(ctx, 'sendPhoto', {
                    chat_id: chatId,
                    photo: {source: avatar, filename: 'profile-avatar.jpg'},
                    caption: format === 'html' ? detail.html : detail.plain,
                    ...(format === 'html' ? {parse_mode: 'HTML' as const} : {}),
                    ...(reply_markup ? {reply_markup} : {}),
                    ...topic,
                })
                if (hasEditableCallback) await deleteDirectoryMessage(ctx, chatId, callbackMessageId)
                return true
            } catch (error) {
                const rejection = apiRejection(error)
                if (!rejection) return false
                if (format === 'html' && rejection.code === 400 && formattingRejected(rejection.description)) {
                    format = 'plain'
                    continue
                }
                const photoRejected = rejection.code === 400
                    && /wrong file identifier\/HTTP URL specified|IMAGE_PROCESS_FAILED|PHOTO_INVALID|can't parse (?:input media|file)|failed to (?:process|decode) (?:image|photo)|caption is too long/i.test(rejection.description)
                if (!photoRejected) return false
                break
            }
        }
    }
    let format: 'html' | 'plain' = 'html'
    let editing = hasEditableCallback && !Boolean((ctx.callbackQuery?.message as {photo?: unknown} | undefined)?.photo)
    for (let attempt = 0; attempt < 4; attempt++) {
        try {
            const text = format === 'html' ? detail.html : detail.plain
            const options: DirectoryReplyOptions = {
                ...(format === 'html' ? {parse_mode: 'HTML' as const} : {}),
                ...(reply_markup ? {reply_markup} : {}),
                ...topic,
            }
            if (raw && editing && callbackMessageId) {
                const editOptions: Omit<DirectoryReplyOptions, 'message_thread_id'> = {
                    ...(format === 'html' ? {parse_mode: 'HTML' as const} : {}),
                    ...(reply_markup ? {reply_markup} : {}),
                }
                await callDirectoryApi(ctx, 'editMessageText', {chat_id: chatId, message_id: callbackMessageId, text, ...editOptions})
            } else if (raw) {
                await callDirectoryApi(ctx, 'sendMessage', {chat_id: chatId, text, ...options})
                if (hasEditableCallback) await deleteDirectoryMessage(ctx, chatId, callbackMessageId)
            } else {
                const legacyTopic = topicOptions(ctx.callbackQuery?.message?.message_thread_id ?? ctx.message?.message_thread_id)
                await ctx.reply(text, {...options, ...legacyTopic})
            }
            return true
        } catch (error) {
            const rejection = apiRejection(error)
            if (!rejection) return false
            if (editing && rejection.code === 400) {
                if (/message is not modified/i.test(rejection.description)) return true
                if (/message to edit not found|message (?:can't|cannot|can not) be edited|message was deleted|there is no text in the message to edit/i.test(rejection.description)) {
                    editing = false
                    continue
                }
            }
            if (format === 'html' && rejection.code === 400 && formattingRejected(rejection.description)) {
                format = 'plain'
                continue
            }
            return false
        }
    }
    return false
}