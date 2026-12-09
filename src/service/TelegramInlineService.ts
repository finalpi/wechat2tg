import {createHash} from 'node:crypto'
import {FormatUtils} from '../util/FormatUtils'
import {SENDER_LINK_URL} from '../util/MessageTemplates'
import type {GroupMember} from '../webui/mentions'
import {filterGroupMembers} from './TelegramGroupMentionService'

export interface InlineBoundRoom {
    id?: number
    chatId: number
    wxId: string
    name: string
    alias?: string
}

export type ParsedInlineQuery =
    | {kind: 'group_remark'; groupRef?: string; value: string}
    | {kind: 'group_name'; groupRef?: string; value: string}
    | {kind: 'group_nick'; groupRef?: string; value: string}
    | {kind: 'mention'; groupRef?: string; rawText: string}

export type ExtractedInlineAction =
    | {kind: 'mention'; targetWxId: string; roomWxId: string; text: string; mentionLabel: string; body: string}
    | {kind: 'group_remark'; roomWxId: string; value: string}
    | {kind: 'group_name'; roomWxId: string; value: string}
    | {kind: 'group_nick'; roomWxId: string; value: string}

export interface InlineArticleResult {
    type: 'article'
    id: string
    title: string
    description?: string
    thumbnail_url?: string
    reply_markup?: {
        inline_keyboard: Array<Array<Record<string, unknown>>>
    }
    input_message_content: {
        message_text: string
        parse_mode: 'HTML'
        link_preview_options: {is_disabled: true}
    }
}

const MAX_INLINE_RESULTS = 40

function shortResultId(seed: string): string {
    return createHash('sha256').update(seed).digest('hex').slice(0, 32)
}

export function roomDisplayTitle(room: Pick<InlineBoundRoom, 'alias' | 'name' | 'wxId'>): string {
    return String(room.alias || room.name || room.wxId).trim()
}

export function inlineRoomPrefix(bindGroupId?: number, roomWxId?: string): string {
    if (typeof bindGroupId === 'number' && Number.isSafeInteger(bindGroupId) && bindGroupId > 0) {
        return `#${bindGroupId}`
    }
    return roomWxId ? `#${roomWxId}` : ''
}

export function buildRoomListInlineResults(rooms: InlineBoundRoom[]): InlineArticleResult[] {
    return rooms.slice(0, MAX_INLINE_RESULTS).map(room => {
        const prefix = inlineRoomPrefix(room.id, room.wxId)
        const title = `${prefix} ${roomDisplayTitle(room)}`.trim()
        return {
            type: 'article',
            id: shortResultId(`roomlist:${room.wxId}`),
            title,
            description: `按最近聊天排序 · 输入 ${prefix} 选人 @，或点击后一键进入`,
            reply_markup: {
                inline_keyboard: [[
                    {text: '⚡ 进入该群 @ 成员', switch_inline_query_current_chat: `${prefix} `},
                ]],
            },
            input_message_content: {
                message_text: `<b>${FormatUtils.escapeHtml(roomDisplayTitle(room))}</b>（<code>${FormatUtils.escapeHtml(prefix)}</code>）`,
                parse_mode: 'HTML',
                link_preview_options: {is_disabled: true},
            },
        }
    })
}

export function buildInlineGroupShortcuts(bindGroupId?: number, roomWxId?: string): Array<Array<{text: string; switch_inline_query_current_chat: string}>> {
    const prefix = inlineRoomPrefix(bindGroupId, roomWxId)
    if (!prefix) return []
    return [
        [
            {text: '⚡ 快捷 @', switch_inline_query_current_chat: `${prefix} `},
            {text: '✏️ 改群备注', switch_inline_query_current_chat: `${prefix} 备注 `},
        ],
        [
            {text: '🏷 改群名称', switch_inline_query_current_chat: `${prefix} 群名 `},
            {text: '🪪 改群昵称', switch_inline_query_current_chat: `${prefix} 群昵称 `},
        ],
    ]
}

export function parseInlineQuery(rawQuery: string): ParsedInlineQuery {
    let rest = String(rawQuery ?? '').trim()
    let groupRef: string | undefined
    const refMatch = rest.match(/^#([^\s]+)(?:\s+([\s\S]*))?$/)
    if (refMatch) {
        groupRef = refMatch[1].trim()
        rest = (refMatch[2] || '').trim()
    }

    const actionMatch = rest.match(/^(群备注|备注|gremark|remark|群名称|群名|改群名|gname|name|群昵称|我的昵称|gnick|nick)(?:\s+([\s\S]*))?$/i)
    if (actionMatch) {
        const keyword = actionMatch[1].toLowerCase()
        const value = (actionMatch[2] || '').trim()
        if (['群备注', '备注', 'gremark', 'remark'].includes(keyword)) {
            return {kind: 'group_remark', groupRef, value}
        }
        if (['群名称', '群名', '改群名', 'gname', 'name'].includes(keyword)) {
            return {kind: 'group_name', groupRef, value}
        }
        return {kind: 'group_nick', groupRef, value}
    }

    return {kind: 'mention', groupRef, rawText: rest}
}

function sortRoomsByRecentActivity(
    rooms: InlineBoundRoom[],
    recentActivity?: Map<number, number> | number,
): InlineBoundRoom[] {
    const scoreOf = (chatId: number): number => {
        if (recentActivity instanceof Map) {
            return recentActivity.get(chatId) ?? recentActivity.get(Number(chatId)) ?? 0
        }
        if (typeof recentActivity === 'number') {
            return Number(chatId) === recentActivity ? 1 : 0
        }
        return 0
    }
    return [...rooms].sort((a, b) => {
        const diff = scoreOf(b.chatId) - scoreOf(a.chatId)
        if (diff !== 0) return diff
        return roomDisplayTitle(a).localeCompare(roomDisplayTitle(b), 'zh-CN')
    })
}

export function resolveInlineTargetRooms(
    rooms: InlineBoundRoom[],
    groupRef?: string,
    recentActivity?: Map<number, number> | number,
): InlineBoundRoom[] {
    const valid = rooms.filter(r => r && typeof r.wxId === 'string' && r.wxId.endsWith('@chatroom'))
    if (groupRef) {
        const exact = valid.filter(r =>
            (r.id !== undefined && String(r.id) === groupRef)
            || r.wxId === groupRef
            || String(r.chatId) === groupRef,
        )
        if (exact.length > 0) return sortRoomsByRecentActivity(exact, recentActivity)
        const q = groupRef.toLowerCase()
        const fuzzy = valid.filter(r =>
            roomDisplayTitle(r).toLowerCase().includes(q)
            || String(r.name || '').toLowerCase().includes(q),
        )
        return sortRoomsByRecentActivity(fuzzy, recentActivity)
    }
    return sortRoomsByRecentActivity(valid, recentActivity)
}

export function buildGroupManageInlineResults(
    kind: 'group_remark' | 'group_name' | 'group_nick',
    rooms: InlineBoundRoom[],
    value: string,
    groupRef?: string,
): InlineArticleResult[] {
    const meta = {
        group_remark: {
            code: 'gremark',
            icon: '✏️',
            label: '群备注',
            emptyHint: '请输入新的群备注（传 - 清空）',
            detail: '仅自己可见，修改后自动同步 Telegram 群标题',
            allowClear: true,
        },
        group_name: {
            code: 'gname',
            icon: '🏷',
            label: '群实际名称',
            emptyHint: '请输入新的群实际名称',
            detail: '群内所有人可见，修改后自动同步 Telegram 群标题',
            allowClear: false,
        },
        group_nick: {
            code: 'gnick',
            icon: '🪪',
            label: '我在本群的昵称',
            emptyHint: '请输入新的群昵称（传 - 清空）',
            detail: '修改我在微信群里的显示昵称',
            allowClear: true,
        },
    }[kind]

    if (!rooms.length) {
        return [{
            type: 'article',
            id: shortResultId(`empty:${kind}:${groupRef || ''}`),
            title: groupRef ? `未找到匹配「#${groupRef}」的已绑定微信群` : '暂无已绑定的微信群',
            description: '请先绑定微信群，或在群内发送 /info 点击快捷按钮',
            input_message_content: {
                message_text: '未找到匹配的已绑定微信群。',
                parse_mode: 'HTML',
                link_preview_options: {is_disabled: true},
            },
        }]
    }

    const trimmed = value.trim()
    if (!trimmed) {
        const samplePrefix = inlineRoomPrefix(rooms[0].id, rooms[0].wxId)
        const kw = kind === 'group_remark' ? '备注' : kind === 'group_name' ? '群名' : '群昵称'
        return [{
            type: 'article',
            id: shortResultId(`hint:${kind}:${samplePrefix}`),
            title: `${meta.icon} ${meta.emptyHint}`,
            description: `示例：${samplePrefix} ${kw} 新名称`,
            input_message_content: {
                message_text: `${meta.icon} 用法：在输入框继续填写新名称，例如 <code>${FormatUtils.escapeHtml(samplePrefix)} ${kw} 新名称</code>`,
                parse_mode: 'HTML',
                link_preview_options: {is_disabled: true},
            },
        }]
    }

    const isClear = meta.allowClear && (trimmed === '-' || trimmed.toLowerCase() === 'clear')
    const displayVal = isClear ? '（清空）' : trimmed
    const results: InlineArticleResult[] = []

    for (const room of rooms.slice(0, 15)) {
        const roomTitle = roomDisplayTitle(room)
        const url = `${SENDER_LINK_URL}/inline?a=${meta.code}&r=${encodeURIComponent(room.wxId)}&v=${encodeURIComponent(trimmed)}`
        const actionDesc = isClear ? `清空「${roomTitle}」的${meta.label}` : `修改「${roomTitle}」${meta.label} → ${displayVal}`
        results.push({
            type: 'article',
            id: shortResultId(`${meta.code}:${room.wxId}:${trimmed}`),
            title: `${meta.icon} ${actionDesc}`,
            description: meta.detail,
            input_message_content: {
                message_text: `<a href="${url}">${meta.icon}</a> ${FormatUtils.escapeHtml(actionDesc)}`,
                parse_mode: 'HTML',
                link_preview_options: {is_disabled: true},
            },
        })
    }
    return results
}

function splitMentionQuery(rawText: string): {memberQuery: string; body: string} {
    const trimmed = String(rawText ?? '').trim()
    if (!trimmed) return {memberQuery: '', body: ''}
    const spaceIdx = trimmed.search(/\s/)
    if (spaceIdx < 0) return {memberQuery: trimmed, body: ''}
    return {
        memberQuery: trimmed.slice(0, spaceIdx).trim(),
        body: trimmed.slice(spaceIdx + 1).trim(),
    }
}

export function buildMentionInlineResults(
    entries: Array<{room: InlineBoundRoom; members: GroupMember[]}>,
    rawText: string,
    selfWxId?: string,
    lockedSingleRoom = false,
): InlineArticleResult[] {
    const results: InlineArticleResult[] = []
    const cleanRaw = String(rawText ?? '').trim()
    const {memberQuery, body} = splitMentionQuery(cleanRaw)
    const tokenLower = memberQuery.toLowerCase()
    const wantsAll = !cleanRaw || tokenLower === 'all' || tokenLower === '所有人' || tokenLower === '@all' || tokenLower === '@所有人'

    const pushAllOption = (room: InlineBoundRoom, msgBody: string) => {
        const roomTitle = roomDisplayTitle(room)
        const url = `${SENDER_LINK_URL}/at?u=notify%40all&r=${encodeURIComponent(room.wxId)}${msgBody ? '&s=1' : ''}`
        const preview = msgBody ? `@所有人 ${msgBody}` : '@所有人'
        results.push({
            type: 'article',
            id: shortResultId(`all:${room.wxId}:${msgBody}`),
            title: `📢 ${preview}`,
            description: msgBody
                ? (lockedSingleRoom ? '直接发送并通知所有人' : `${roomTitle} · 直接发送并通知所有人`)
                : (lockedSingleRoom ? '选择后直接发送消息内容即可（也可加空格直接写正文）' : `${roomTitle} · 选择后输入消息内容`),
            input_message_content: {
                message_text: `<a href="${url}">@所有人</a>${msgBody ? ` ${FormatUtils.escapeHtml(msgBody)}` : ''}`,
                parse_mode: 'HTML',
                link_preview_options: {is_disabled: true},
            },
        })
    }

    if (wantsAll && entries.length > 0) {
        const allBody = (tokenLower === 'all' || tokenLower === '所有人' || tokenLower === '@all' || tokenLower === '@所有人') ? body : ''
        for (const entry of entries.slice(0, lockedSingleRoom ? 1 : 3)) {
            pushAllOption(entry.room, allBody)
        }
    }

    const seen = new Set<string>()
    for (const {room, members} of entries) {
        if (results.length >= MAX_INLINE_RESULTS) break
        const roomTitle = roomDisplayTitle(room)
        const cleanFull = cleanRaw.replace(/^@/, '')
        const cleanToken = memberQuery.replace(/^@/, '')

        // Pass 1: try matching the whole query (supports spaces in member names)
        let matched = cleanFull ? filterGroupMembers(members, cleanFull, selfWxId) : filterGroupMembers(members, '', selfWxId)
        let attachedBody = ''
        // Pass 2: if full query has whitespace and matched nothing (or user typed "name message"), match first token + attach body
        if (body && cleanToken) {
            const tokenMatches = filterGroupMembers(members, cleanToken, selfWxId)
            if (tokenMatches.length > 0) {
                matched = tokenMatches
                attachedBody = body
            }
        }

        for (const member of matched) {
            if (results.length >= MAX_INLINE_RESULTS) break
            const dedupeKey = `${room.wxId}:${member.wxId}`
            if (seen.has(dedupeKey)) continue
            seen.add(dedupeKey)

            const display = member.name || member.displayName || member.nickname || member.wxId
            const url = `${SENDER_LINK_URL}/at?u=${encodeURIComponent(member.wxId)}&r=${encodeURIComponent(room.wxId)}${attachedBody ? '&s=1' : ''}`
            const title = attachedBody ? `@${display} ${attachedBody}` : `@${display}`
            const descParts: string[] = []
            if (!lockedSingleRoom) descParts.push(roomTitle)
            if (member.nickname && member.nickname !== display) descParts.push(`昵称：${member.nickname}`)
            descParts.push(attachedBody ? '点击直接发送' : '点击后直接发消息内容')

            const item: InlineArticleResult = {
                type: 'article',
                id: shortResultId(`at:${room.wxId}:${member.wxId}:${attachedBody}`),
                title,
                description: descParts.join(' · '),
                input_message_content: {
                    message_text: `<a href="${url}">@${FormatUtils.escapeHtml(display)}</a>${attachedBody ? ` ${FormatUtils.escapeHtml(attachedBody)}` : ''}`,
                    parse_mode: 'HTML',
                    link_preview_options: {is_disabled: true},
                },
            }
            if (member.avatarUrl && /^https:\/\//i.test(member.avatarUrl)) {
                item.thumbnail_url = member.avatarUrl
            }
            results.push(item)
        }
    }

    // When query is empty, also append quick-edit hints at the bottom so users discover remark/name editing.
    if (!cleanRaw && entries.length >= 1 && results.length < MAX_INLINE_RESULTS - 2) {
        const room = entries[0].room
        const prefix = lockedSingleRoom ? `${inlineRoomPrefix(room.id, room.wxId)} ` : ''
        results.push(
            {
                type: 'article',
                id: shortResultId(`tip-remark:${room.wxId}`),
                title: '✏️ 修改群备注：输入 备注 新备注',
                description: `示例：${prefix}备注 新群备注（传 - 清空）`,
                input_message_content: {
                    message_text: `✏️ 请在输入框继续输入：<code>${FormatUtils.escapeHtml(prefix)}备注 新群备注</code>`,
                    parse_mode: 'HTML',
                    link_preview_options: {is_disabled: true},
                },
            },
            {
                type: 'article',
                id: shortResultId(`tip-name:${room.wxId}`),
                title: '🏷 修改群实际名称：输入 群名 新名称',
                description: `示例：${prefix}群名 新群名称`,
                input_message_content: {
                    message_text: `🏷 请在输入框继续输入：<code>${FormatUtils.escapeHtml(prefix)}群名 新群名称</code>`,
                    parse_mode: 'HTML',
                    link_preview_options: {is_disabled: true},
                },
            },
        )
    }

    return results
}

export function extractInlineActionFromMessage(msg: {
    text?: string
    entities?: Array<{type?: string; url?: string; offset?: number; length?: number}>
}): ExtractedInlineAction | undefined {
    const entities = Array.isArray(msg?.entities) ? msg.entities : []
    for (const entity of entities) {
        if (entity?.type !== 'text_link' || typeof entity.url !== 'string') continue
        if (!entity.url.startsWith(`${SENDER_LINK_URL}/`)) continue
        try {
            const parsed = new URL(entity.url)
            if (parsed.pathname === '/at') {
                const targetWxId = parsed.searchParams.get('u')?.trim() || ''
                const roomWxId = parsed.searchParams.get('r')?.trim() || ''
                if (!targetWxId) continue
                const fullText = String(msg.text || '').trim()
                let mentionLabel = ''
                let body = ''
                if (typeof entity.offset === 'number' && typeof entity.length === 'number' && entity.length > 0) {
                    mentionLabel = fullText.slice(entity.offset, entity.offset + entity.length).trim()
                    body = fullText.slice(entity.offset + entity.length).trim()
                } else if (parsed.searchParams.get('s') === '1') {
                    const m = fullText.match(/^(@\S+)\s+([\s\S]+)$/)
                    mentionLabel = m ? m[1] : fullText
                    body = m ? m[2].trim() : fullText
                } else {
                    mentionLabel = fullText
                    body = ''
                }
                return {
                    kind: 'mention',
                    targetWxId,
                    roomWxId,
                    text: fullText,
                    mentionLabel,
                    body,
                }
            }
            if (parsed.pathname === '/inline') {
                const action = parsed.searchParams.get('a')?.trim() || ''
                const roomWxId = parsed.searchParams.get('r')?.trim() || ''
                const value = parsed.searchParams.get('v') ?? ''
                if (!roomWxId) continue
                if (action === 'gremark') return {kind: 'group_remark', roomWxId, value}
                if (action === 'gname') return {kind: 'group_name', roomWxId, value}
                if (action === 'gnick') return {kind: 'group_nick', roomWxId, value}
            }
        } catch {
            // Ignore malformed synthetic URLs.
        }
    }
    return undefined
}
