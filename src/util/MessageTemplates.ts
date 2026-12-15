import {FormatUtils} from './FormatUtils'

export const SENDER_LINK_URL = 'https://wx.invalid'

const STYLE_OFFICIAL_TEMPLATE = `<a href="${SENDER_LINK_URL}">#[name]</a>`
const STYLE_ROOM_TEMPLATE = `<a href="${SENDER_LINK_URL}">#[wechat_name]</a>`

export const MESSAGE_TEMPLATE_DEFAULTS = Object.freeze({
    CONTACT_MESSAGE: '',
    CONTACT_MESSAGE_GROUP: '',
    OFFICIAL_MESSAGE: STYLE_OFFICIAL_TEMPLATE,
    OFFICIAL_MESSAGE_GROUP: STYLE_OFFICIAL_TEMPLATE,
    ROOM_MESSAGE: STYLE_ROOM_TEMPLATE,
    ROOM_MESSAGE_GROUP: STYLE_ROOM_TEMPLATE,
    MESSAGE_DISPLAY: '#[identity]#[br]#[body]',
})

export function templateUsesMemberName(template?: string): boolean {
    return Boolean(template && (template.includes('member_name') || template.includes('member_tag') || template.includes('wechat_name')))
}

export type MessageTemplateKey = keyof typeof MESSAGE_TEMPLATE_DEFAULTS
export type MessageIdentityKind = 'contact' | 'official' | 'room'
export interface MessageIdentity {
    kind: MessageIdentityKind
    name: string
    alias?: string
    topic?: string
    memberName?: string
    bound?: boolean
    self?: boolean
}

export function messageIdentityKind(
    wxId: string,
    official?: boolean,
    threadId?: number,
    forumCategory?: 'contact' | 'room' | 'official' | 'unified',
): MessageIdentityKind {
    if (wxId.endsWith('@chatroom')) return 'room'
    if (wxId.endsWith('@openim')) return 'contact'
    if (wxId === 'app' || official === true || forumCategory === 'official') return 'official'
    if (official === false || forumCategory === 'contact') return 'contact'
    return threadId ? 'official' : 'contact'
}

/** All send paths use the same configured prefix; names are plain, untrusted text. */
export function messageIdentityTemplate(values: Record<string, unknown>, kind: MessageIdentityKind, bound = true): string {
    const key = `${kind.toUpperCase()}_MESSAGE${bound ? '_GROUP' : ''}` as MessageTemplateKey
    return resolveMessageTemplates(values)[key]
}

export function isFallbackSelfIdentity(values: Record<string, unknown>, identity: MessageIdentity): boolean {
    return !messageIdentityTemplate(values, identity.kind, identity.bound)
        && identity.kind === 'contact'
        && Boolean(identity.self)
}

export function formatMessageIdentity(values: Record<string, unknown>, identity: MessageIdentity): string {
    const html = (value = '') => FormatUtils.escapeHtml(value)
    const template = messageIdentityTemplate(values, identity.kind, identity.bound)
    // In 1-on-1 contact chats where the prefix is omitted by default, still tag
    // own (self-sent) messages so they remain distinguishable from the peer's.
    if (isFallbackSelfIdentity(values, identity)) {
        return `<a href="${SENDER_LINK_URL}">${html(identity.name || '我')}</a>`
    }
    return FormatUtils.transformTitleStr(template,
        html(identity.alias), html(identity.name), html(identity.topic), html(identity.memberName || identity.name))
}

/** Body is already Telegram HTML. Do not convert emoji here: the final send boundary owns it. */
export function formatMessageText(values: Record<string, unknown>, identity: MessageIdentity, body: string): string {
    return FormatUtils.transformIdentityBodyStr(resolveMessageTemplates(values).MESSAGE_DISPLAY,
        formatMessageIdentity(values, identity), body, identity.memberName || identity.name)
}

export function formatMessageQuote(values: Record<string, unknown>, identity: MessageIdentity, body: string): string {
    // Telegram does not allow nested blockquotes, including ones supplied by templates.
    const html = formatMessageText(values, identity, body).replace(/<\/?blockquote\b[^>]*>/gi, '')
    return `<blockquote>${html}</blockquote>`
}

export function resolveMessageTemplates(values: Record<string, unknown>): Record<MessageTemplateKey, string> {
    const result = {} as Record<MessageTemplateKey, string>
    for (const key of Object.keys(MESSAGE_TEMPLATE_DEFAULTS) as MessageTemplateKey[]) {
        const value = values[key]
        if (key === 'MESSAGE_DISPLAY') {
            result[key] = typeof value === 'string' && value.trim() ? value : MESSAGE_TEMPLATE_DEFAULTS[key]
        } else if (typeof value === 'string') {
            // Prefix templates allow explicit empty configuration to disable prefixes.
            result[key] = value.trim() ? value : ''
        } else {
            result[key] = MESSAGE_TEMPLATE_DEFAULTS[key]
        }
    }
    return result
}

/**
 * When a message contains the synthetic group-sender link (used for Telegram
 * hyperlink coloring), disable preview unless the body contains another real
 * HTTP(S) URL, in which case point the preview at that real URL instead.
 */
export function resolveSenderLinkPreview(html: string): {is_disabled: true} | {url: string} | undefined {
    if (!html.includes(SENDER_LINK_URL)) return undefined
    const withoutSenderLinks = html.replace(/<a\s+href=(["'])https:\/\/wx\.invalid\1[^>]*>[\s\S]*?<\/a>/gi, '')
    const match = /https?:\/\/[^\s"'<>]+/i.exec(withoutSenderLinks)
    if (match) return {url: match[0].replaceAll('&amp;', '&')}
    return {is_disabled: true}
}