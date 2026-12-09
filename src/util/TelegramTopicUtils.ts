// Bot API and GramJS encode forum context differently. Never infer a destination
// from the quoted message: cross-topic quotes must not change the recipient.
export function getTelegramThreadId(message: any): number | undefined {
    const value = message?.message_thread_id
        ?? (message?.replyTo?.forumTopic ? message.replyTo.replyToTopId ?? message.replyTo.replyToMsgId : undefined)
    return Number.isSafeInteger(value) && value > 0 ? value : undefined
}

/**
 * In Telegram Bot API, every message sent inside a Forum Topic carries a synthetic
 * `reply_to_message` pointing to the topic's `forum_topic_created` service message
 * (`message_id === message_thread_id`). Return `undefined` for those synthetic
 * topic-anchor replies so reply-gated commands (/revoke, /at, 收藏) behave identically
 * inside Forum Topics and standalone groups.
 */
export function getRealReplyToMessage(message: any): any | undefined {
    const reply = message?.reply_to_message
    if (!reply || typeof reply !== 'object') return undefined
    if (
        'forum_topic_created' in reply
        || 'forum_topic_edited' in reply
        || 'forum_topic_closed' in reply
        || 'forum_topic_reopened' in reply
        || 'general_forum_topic_hidden' in reply
        || 'general_forum_topic_unhidden' in reply
    ) {
        return undefined
    }
    const threadId = getTelegramThreadId(message)
    if (threadId && message?.is_topic_message && reply.message_id === threadId) {
        return undefined
    }
    return reply
}

export function isSameTelegramDestination(
    message: {chatId: number; threadId?: number | null} | undefined,
    chatId: number,
    threadId?: number
): boolean {
    return !!message && message.chatId === chatId && (message.threadId ?? undefined) === threadId
}

/**
 * Build a clickable Telegram deep link (`https://t.me/c/<internalId>/<msgId>`)
 * for supergroups / forum supergroups (chatId <= -1000000000000).
 * Basic legacy groups have no stable `t.me/c/` link, so return `undefined`.
 */
export function buildTelegramChatLink(
    chatId: number | null | undefined,
    messageId?: number | null,
    threadId?: number | null,
): string | undefined {
    if (typeof chatId !== 'number' || !Number.isSafeInteger(chatId) || chatId > -1000000000000) {
        return undefined
    }
    const internalId = String(Math.abs(chatId) - 1000000000000)
    if (!internalId || internalId === '0') return undefined
    const safeThread = typeof threadId === 'number' && Number.isSafeInteger(threadId) && threadId > 1 ? threadId : undefined
    const safeMsg = typeof messageId === 'number' && Number.isSafeInteger(messageId) && messageId > 0
        ? messageId
        : (safeThread ?? 1)
    if (safeThread && safeMsg !== safeThread) {
        return `https://t.me/c/${internalId}/${safeMsg}?thread=${safeThread}`
    }
    return `https://t.me/c/${internalId}/${safeMsg}`
}