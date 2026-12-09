import type {GroupMember} from '../webui/mentions'

export interface ForcedMentionMatch {
    spanStart: number
    spanEnd: number
    member: GroupMember
}

export type DirectMentionResolution =
    | {status: 'none'}
    | {
        status: 'resolved'
        all: boolean
        at: string
        text: string
        members: GroupMember[]
        displayLabels: string[]
    }
    | {
        status: 'ambiguous'
        token: string
        spanStart: number
        spanEnd: number
        candidates: GroupMember[]
        originalText: string
        forced: ForcedMentionMatch[]
    }

const MAX_MENTIONS = 20
const MAX_AMBIGUOUS_CANDIDATES = 12
export const WECHAT_MENTION_SEPARATOR = '\u2005'

const BOUNDARY_BEFORE_AT = /[\s，。！？、；：（）()【】\[\]<>《》,;:!?"'“”‘’]/
const DELIMITER_AFTER_NAME = /[\s，。！？、；：,;:!?）)\]】》"'“”‘’]/
const TOKEN_CHAR_STOP = /[\s@，。！？、；：,;:!?）)\]】》"'“”‘’]/

export function isMentionableWechatGroup(binding?: {type?: number; wxId?: string} | null): boolean {
    return Boolean(binding && binding.type !== 0 && typeof binding.wxId === 'string' && binding.wxId.endsWith('@chatroom'))
}

/**
 * Detect reply-to-member mention syntax: a standalone `@` (optionally followed by whitespace + body),
 * e.g. `@ 收到` or `@`. Does NOT match `@张三 收到` (which falls through to explicit `@name` parsing).
 */
export function extractReplyMentionBody(rawText: string): {isReplyMention: boolean; body: string} {
    const trimmed = String(rawText ?? '').trim()
    const match = trimmed.match(/^@(?:\s+([\s\S]*))?$/)
    if (!match) return {isReplyMention: false, body: ''}
    return {isReplyMention: true, body: (match[1] || '').trim()}
}

export function memberSelectableList(members: GroupMember[], selfWxId?: string): GroupMember[] {
    const self = String(selfWxId || '').trim()
    return members.filter(m => m && m.wxId && (!self || m.wxId !== self))
}

function memberNames(member: GroupMember): string[] {
    const names = [member.displayName, member.nickname, member.name]
        .map(v => String(v || '').trim())
        .filter(Boolean)
    return [...new Set(names)]
}

export function filterGroupMembers(members: GroupMember[], query: string, selfWxId?: string): GroupMember[] {
    const list = memberSelectableList(members, selfWxId)
    const q = String(query || '').trim().toLowerCase()
    if (!q) return list

    const scored: Array<{member: GroupMember; rank: number}> = []
    for (const member of list) {
        const names = memberNames(member).map(n => n.toLowerCase())
        const wxIdLower = member.wxId.toLowerCase()
        if (names.includes(q) || wxIdLower === q) {
            scored.push({member, rank: 0})
        } else if (names.some(n => n.startsWith(q)) || wxIdLower.startsWith(q)) {
            scored.push({member, rank: 1})
        } else if (names.some(n => n.includes(q)) || wxIdLower.includes(q)) {
            scored.push({member, rank: 2})
        }
    }
    scored.sort((a, b) => a.rank - b.rank || a.member.name.localeCompare(b.member.name, 'zh-CN'))
    return scored.map(item => item.member)
}

export function matchMemberQuery(members: GroupMember[], query: string, selfWxId?: string): GroupMember[] {
    const list = memberSelectableList(members, selfWxId)
    const q = String(query || '').trim().toLowerCase()
    if (!q) return []

    const exact = list.filter(m =>
        memberNames(m).some(n => n.toLowerCase() === q) || m.wxId.toLowerCase() === q,
    )
    if (exact.length > 0) return exact

    const prefix = list.filter(m =>
        memberNames(m).some(n => n.toLowerCase().startsWith(q)),
    )
    if (prefix.length > 0) return prefix

    return []
}

function isValidAtBoundary(text: string, index: number): boolean {
    if (index === 0) return true
    const prev = text[index - 1]
    return BOUNDARY_BEFORE_AT.test(prev)
}

function isValidAfterBoundary(text: string, endIndex: number): boolean {
    if (endIndex >= text.length) return true
    return DELIMITER_AFTER_NAME.test(text[endIndex])
}

function isAllMentionToken(token: string): boolean {
    const lower = token.trim().toLowerCase()
    return lower === 'all' || lower === '所有人'
}

export function resolveDirectGroupMentions(
    rawText: string,
    members: GroupMember[],
    selfWxId?: string,
    forced: ForcedMentionMatch[] = [],
): DirectMentionResolution {
    const text = String(rawText ?? '')
    if (!text.includes('@')) return {status: 'none'}

    const selectable = memberSelectableList(members, selfWxId)
    // Pre-sort distinct candidate names longest-first so names containing spaces/punctuation match cleanly.
    const exactNameIndex: Array<{lower: string; len: number; members: GroupMember[]}> = []
    const byLowerName = new Map<string, GroupMember[]>()
    for (const member of selectable) {
        for (const name of memberNames(member)) {
            const lower = name.toLowerCase()
            const bucket = byLowerName.get(lower)
            if (bucket) {
                if (!bucket.some(m => m.wxId === member.wxId)) bucket.push(member)
            } else {
                byLowerName.set(lower, [member])
            }
        }
    }
    for (const [lower, list] of byLowerName) {
        exactNameIndex.push({lower, len: lower.length, members: list})
    }
    exactNameIndex.sort((a, b) => b.len - a.len)

    const forcedByStart = new Map<number, ForcedMentionMatch>()
    for (const item of forced) {
        forcedByStart.set(item.spanStart, item)
    }

    interface MatchedSpan {
        start: number
        end: number
        replacement: string
        member?: GroupMember
        all?: boolean
    }

    const matches: MatchedSpan[] = []
    let hasAll = false

    let i = 0
    while (i < text.length) {
        const atPos = text.indexOf('@', i)
        if (atPos < 0) break
        if (!isValidAtBoundary(text, atPos)) {
            i = atPos + 1
            continue
        }

        const forcedMatch = forcedByStart.get(atPos)
        if (forcedMatch) {
            matches.push({
                start: forcedMatch.spanStart,
                end: forcedMatch.spanEnd,
                replacement: `@${forcedMatch.member.name}`,
                member: forcedMatch.member,
            })
            i = forcedMatch.spanEnd
            continue
        }

        const afterPos = atPos + 1
        if (afterPos >= text.length) break

        // 1. Quoted mention: @"Name With Spaces" or @“名字”
        const openQuote = text[afterPos]
        if (openQuote === '"' || openQuote === '“') {
            const closeQuote = openQuote === '"' ? '"' : '”'
            const closePos = text.indexOf(closeQuote, afterPos + 1)
            if (closePos > afterPos + 1) {
                const query = text.slice(afterPos + 1, closePos).trim()
                const spanEnd = closePos + 1
                if (isAllMentionToken(query)) {
                    hasAll = true
                    matches.push({start: atPos, end: spanEnd, replacement: '@所有人', all: true})
                    i = spanEnd
                    continue
                }
                const found = matchMemberQuery(selectable, query)
                if (found.length === 1) {
                    matches.push({start: atPos, end: spanEnd, replacement: `@${found[0].name}`, member: found[0]})
                    i = spanEnd
                    continue
                }
                if (found.length > 1) {
                    return {
                        status: 'ambiguous',
                        token: query,
                        spanStart: atPos,
                        spanEnd,
                        candidates: found.slice(0, MAX_AMBIGUOUS_CANDIDATES),
                        originalText: text,
                        forced,
                    }
                }
                i = spanEnd
                continue
            }
        }

        // 2. Check @所有人 / @all
        const restLower = text.slice(afterPos).toLowerCase()
        if (restLower.startsWith('所有人') && isValidAfterBoundary(text, afterPos + 3)) {
            hasAll = true
            matches.push({start: atPos, end: afterPos + 3, replacement: '@所有人', all: true})
            i = afterPos + 3
            continue
        }
        if (restLower.startsWith('all') && isValidAfterBoundary(text, afterPos + 3)) {
            hasAll = true
            matches.push({start: atPos, end: afterPos + 3, replacement: '@所有人', all: true})
            i = afterPos + 3
            continue
        }

        // 3. Pass 1: longest exact member name match (handles spaces/brackets/emojis inside names)
        let exactHit: {len: number; members: GroupMember[]} | undefined
        for (const entry of exactNameIndex) {
            if (restLower.startsWith(entry.lower) && isValidAfterBoundary(text, afterPos + entry.len)) {
                exactHit = entry
                break
            }
        }
        if (exactHit) {
            const spanEnd = afterPos + exactHit.len
            if (exactHit.members.length === 1) {
                matches.push({
                    start: atPos,
                    end: spanEnd,
                    replacement: `@${exactHit.members[0].name}`,
                    member: exactHit.members[0],
                })
                i = spanEnd
                continue
            }
            return {
                status: 'ambiguous',
                token: text.slice(afterPos, spanEnd),
                spanStart: atPos,
                spanEnd,
                candidates: exactHit.members.slice(0, MAX_AMBIGUOUS_CANDIDATES),
                originalText: text,
                forced,
            }
        }

        // 4. Pass 2: delimited token match (exact wxId or prefix on displayName/nickname)
        let end = afterPos
        while (end < text.length && !TOKEN_CHAR_STOP.test(text[end])) {
            end++
        }
        if (end === afterPos) {
            i = afterPos
            continue
        }
        const token = text.slice(afterPos, end)
        const found = matchMemberQuery(selectable, token)
        if (found.length === 1) {
            matches.push({
                start: atPos,
                end,
                replacement: `@${found[0].name}`,
                member: found[0],
            })
        } else if (found.length > 1) {
            return {
                status: 'ambiguous',
                token,
                spanStart: atPos,
                spanEnd: end,
                candidates: found.slice(0, MAX_AMBIGUOUS_CANDIDATES),
                originalText: text,
                forced,
            }
        }
        i = end
    }

    if (matches.length === 0) return {status: 'none'}

    // Rebuild message text with WeChat's native U+2005 mention delimiter after each `@name`.
    // Consume one immediately following horizontal space so we don't produce double spacing.
    let out = ''
    let cursor = 0
    for (const m of matches) {
        out += text.slice(cursor, m.start)
        out += m.replacement + WECHAT_MENTION_SEPARATOR
        let nextCursor = m.end
        if (nextCursor < text.length && (text[nextCursor] === ' ' || text[nextCursor] === WECHAT_MENTION_SEPARATOR || text[nextCursor] === '\t')) {
            nextCursor++
        }
        cursor = nextCursor
    }
    out += text.slice(cursor)

    if (hasAll) {
        return {
            status: 'resolved',
            all: true,
            at: 'notify@all',
            text: out,
            members: [],
            displayLabels: ['@所有人'],
        }
    }

    const uniqueMembers: GroupMember[] = []
    const seen = new Set<string>()
    for (const m of matches) {
        if (m.member && !seen.has(m.member.wxId) && uniqueMembers.length < MAX_MENTIONS) {
            seen.add(m.member.wxId)
            uniqueMembers.push(m.member)
        }
    }
    if (uniqueMembers.length === 0) return {status: 'none'}

    return {
        status: 'resolved',
        all: false,
        at: uniqueMembers.map(m => m.wxId).join(','),
        text: out,
        members: uniqueMembers,
        displayLabels: uniqueMembers.map(m => `@${m.name}`),
    }
}

export function buildWechatMentionPayload(
    members: GroupMember[],
    selectedWxIds: string[],
    all: boolean,
    body: string,
): {text: string; at: string; displayLabels: string[]} {
    const cleanBody = String(body ?? '').trim()
    if (all) {
        return {
            text: cleanBody ? `@所有人${WECHAT_MENTION_SEPARATOR}${cleanBody}` : `@所有人${WECHAT_MENTION_SEPARATOR}`,
            at: 'notify@all',
            displayLabels: ['@所有人'],
        }
    }
    const byId = new Map(members.map(m => [m.wxId, m]))
    const chosen: GroupMember[] = []
    const seen = new Set<string>()
    for (const wxId of selectedWxIds) {
        if (seen.has(wxId) || chosen.length >= MAX_MENTIONS) continue
        const found = byId.get(wxId)
        if (found) {
            seen.add(wxId)
            chosen.push(found)
        }
    }
    const labels = chosen.map(m => `@${m.name}`)
    const prefix = labels.map(label => `${label}${WECHAT_MENTION_SEPARATOR}`).join('')
    return {
        text: cleanBody ? `${prefix}${cleanBody}` : prefix,
        at: chosen.map(m => m.wxId).join(','),
        displayLabels: labels,
    }
}
