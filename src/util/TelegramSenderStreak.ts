export interface SenderStreakConfig {
    /** Max gap between consecutive messages from the same sender to keep collapsing (default 5 minutes). */
    windowMs?: number
    /** Max tracked chat/topic lanes to bound memory usage. */
    maxLanes?: number
    /** Clock function for deterministic testing. */
    now?: () => number
}

export interface SenderStreakCheck {
    chatId: number
    threadId?: number
    senderId?: string
    senderHeader?: string
    isReply?: boolean
    enabled?: boolean
}

export interface SenderStreakRecord {
    chatId: number
    threadId?: number
    senderId?: string
    senderHeader?: string
}

interface StreakEntry {
    senderKey: string
    senderHeader: string
    timestampMs: number
    dayKey: string
}

const DEFAULT_WINDOW_MS = 5 * 60 * 1000
const DEFAULT_MAX_LANES = 2048

let collapseConsecutiveSenderEnabled = true

/**
 * Runtime-dynamic flag controlling whether consecutive messages from the same
 * sender in the same Telegram chat/topic collapse repeated sender names
 * (mirroring native Telegram group message grouping).
 */
export function isCollapseConsecutiveSenderEnabled(): boolean {
    return collapseConsecutiveSenderEnabled
}

export function setCollapseConsecutiveSenderEnabled(enabled: boolean): void {
    collapseConsecutiveSenderEnabled = enabled !== false
}

function laneKey(chatId: number, threadId?: number): string {
    const normalizedThread = typeof threadId === 'number' && Number.isSafeInteger(threadId) && threadId > 1
        ? threadId
        : 0
    return `${chatId}:${normalizedThread}`
}

function normalizeSenderKey(senderId?: string, senderHeader?: string): string {
    const id = typeof senderId === 'string' ? senderId.trim() : ''
    if (id) return id
    return typeof senderHeader === 'string' ? senderHeader.trim() : ''
}

function localDayKey(timestampMs: number): string {
    const d = new Date(timestampMs)
    return `${d.getFullYear()}-${d.getMonth()}-${d.getDate()}`
}

/**
 * Tracks the last delivered sender per Telegram `(chatId, threadId)` lane so
 * consecutive messages from the same WeChat sender omit repeated name headers
 * until another sender speaks, the user replies in Telegram, a reply/card
 * interrupts the run, a calendar day changes, or the grouping window expires.
 */
export class TelegramSenderStreak {
    private readonly windowMs: number
    private readonly maxLanes: number
    private readonly now: () => number
    private readonly lanes = new Map<string, StreakEntry>()

    constructor(options: SenderStreakConfig = {}) {
        this.windowMs = options.windowMs ?? DEFAULT_WINDOW_MS
        this.maxLanes = options.maxLanes ?? DEFAULT_MAX_LANES
        this.now = options.now ?? Date.now
    }

    shouldCollapse(params: SenderStreakCheck): boolean {
        const enabled = params.enabled ?? collapseConsecutiveSenderEnabled
        if (!enabled) return false
        const header = typeof params.senderHeader === 'string' ? params.senderHeader.trim() : ''
        if (!header || params.isReply) return false
        const senderKey = normalizeSenderKey(params.senderId, header)
        if (!senderKey) return false

        const key = laneKey(params.chatId, params.threadId)
        const prev = this.lanes.get(key)
        if (!prev) return false

        const nowMs = this.now()
        if (prev.senderKey !== senderKey || prev.senderHeader !== header) return false
        if (nowMs - prev.timestampMs > this.windowMs || nowMs + 60_000 < prev.timestampMs) return false
        if (prev.dayKey !== localDayKey(nowMs)) return false
        return true
    }

    record(params: SenderStreakRecord): void {
        const header = typeof params.senderHeader === 'string' ? params.senderHeader.trim() : ''
        const senderKey = normalizeSenderKey(params.senderId, header)
        const key = laneKey(params.chatId, params.threadId)
        if (!header || !senderKey) {
            this.lanes.delete(key)
            return
        }
        const nowMs = this.now()
        // Refresh insertion order for simple LRU eviction.
        this.lanes.delete(key)
        this.lanes.set(key, {
            senderKey,
            senderHeader: header,
            timestampMs: nowMs,
            dayKey: localDayKey(nowMs),
        })
        while (this.lanes.size > this.maxLanes) {
            const oldest = this.lanes.keys().next().value
            if (oldest === undefined) break
            this.lanes.delete(oldest)
        }
    }

    reset(chatId: number, threadId?: number): void {
        if (!Number.isFinite(chatId)) return
        this.lanes.delete(laneKey(chatId, threadId))
    }

    clear(): void {
        this.lanes.clear()
    }
}
