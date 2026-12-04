export interface TransferProgressOptions {
    /** Chat ID (negative for groups/supergroups -> slightly slower edit cadence). */
    chatId: number
    /** Delay before creating a new standalone progress message so fast transfers never flash. Default 1500ms. */
    initialDelayMs?: number
    /** Override minimum interval between edits in ms. Defaults to 5000ms (private) / 6000ms (group). */
    minIntervalMs?: number
    /** Minimum percentage step within the same phase before editing. Default 10. */
    minPercentDelta?: number
    /** Minimum interval allowed for a phase switch (e.g. download -> upload). Default 3000ms. */
    phaseSwitchMinIntervalMs?: number
    /** Optional existing message ID (e.g. button card message) to edit in place instead of sending a new one. */
    existingMessageId?: number
    /** Create a new progress message and return its message ID. */
    sendMessage?: (text: string) => Promise<number | undefined>
    /** Edit an existing progress message. */
    editMessage: (messageId: number, text: string) => Promise<void>
    /** Delete the progress message once transfer succeeds. */
    deleteMessage: (messageId: number) => Promise<void>
    /** Optional clock override for deterministic tests. */
    now?: () => number
    /** Optional logger callback on non-fatal Telegram edit/delete warnings. */
    onError?: (stage: 'send' | 'edit' | 'delete', error: unknown) => void
}

export function formatTransferBytes(bytes: number): string {
    if (!Number.isFinite(bytes) || bytes <= 0) return '0 B'
    const units = ['B', 'KB', 'MB', 'GB']
    const index = Math.min(Math.floor(Math.log(bytes) / Math.log(1024)), units.length - 1)
    const value = bytes / Math.pow(1024, index)
    return `${value >= 100 || index === 0 ? value.toFixed(0) : value.toFixed(1)} ${units[index]}`
}

export function formatProgressBar(percent: number, width = 10): string {
    const clamped = Math.max(0, Math.min(100, Math.round(Number.isFinite(percent) ? percent : 0)))
    const filled = Math.max(0, Math.min(width, Math.round((clamped / 100) * width)))
    return `[${'█'.repeat(filled)}${'░'.repeat(width - filled)}] ${clamped}%`
}

export function buildTransferProgressText(params: {
    prefix?: string
    stageLabel: string
    percent?: number
    transferredBytes?: number
    totalBytes?: number
    fileName?: string
}): string {
    const lines: string[] = []
    if (params.prefix) lines.push(params.prefix)
    lines.push(`⏳ ${params.stageLabel}`)
    if (params.percent !== undefined && Number.isFinite(params.percent)) {
        const bar = formatProgressBar(params.percent)
        if (params.totalBytes && params.totalBytes > 0) {
            const done = Math.min(params.totalBytes, Math.max(0, params.transferredBytes || 0))
            lines.push(`${bar} (${formatTransferBytes(done)} / ${formatTransferBytes(params.totalBytes)})`)
        } else {
            lines.push(bar)
        }
    }
    if (params.fileName) lines.push(params.fileName)
    return lines.join('\n')
}

function extractRetryAfterSeconds(error: unknown): number | undefined {
    const err = error as any
    const direct = Number(err?.parameters?.retry_after ?? err?.response?.parameters?.retry_after ?? err?.seconds)
    if (Number.isFinite(direct) && direct > 0) return direct
    const msg = String(err?.message || error || '')
    const match = msg.match(/retry after (\d+)/i) || msg.match(/FLOOD_WAIT_(\d+)/i)
    if (match) {
        const secs = Number(match[1])
        if (Number.isFinite(secs) && secs > 0) return secs
    }
    return undefined
}

function isMessageNotModified(error: unknown): boolean {
    return String((error as any)?.message || error || '').toLowerCase().includes('message is not modified')
}

/**
 * Low-frequency, single-flight Telegram progress message controller.
 * - Delays initial standalone message creation so fast transfers produce 0 Telegram calls.
 * - Throttles edits (>= 5s private / >= 6s group, >= 10% step within same phase).
 * - Automatically backs off on Telegram 429 / FLOOD_WAIT.
 * - Auto-deletes the progress message when transfer finishes cleanly; displays errors only on failure.
 */
export class TransferProgressTracker {
    private readonly nowFn: () => number
    private readonly minIntervalMs: number
    private readonly phaseSwitchMinIntervalMs: number
    private readonly minPercentDelta: number
    private readonly initialDelayMs: number
    private readonly startedAt: number

    private messageId?: number
    private lastPhase = ''
    private lastSentPercent = -1
    private lastSentText = ''
    private lastEditAt = 0
    private backoffUntil = 0
    private inFlight: Promise<void> | null = null
    private closed = false

    constructor(private readonly options: TransferProgressOptions) {
        this.nowFn = options.now ?? (() => Date.now())
        this.startedAt = this.nowFn()
        const isGroup = options.chatId < 0
        this.minIntervalMs = options.minIntervalMs ?? (isGroup ? 6000 : 5000)
        this.phaseSwitchMinIntervalMs = options.phaseSwitchMinIntervalMs ?? Math.min(3000, this.minIntervalMs)
        this.minPercentDelta = options.minPercentDelta ?? 10
        this.initialDelayMs = options.existingMessageId ? 0 : (options.initialDelayMs ?? 1500)
        this.messageId = options.existingMessageId
    }

    public getMessageId(): number | undefined {
        return this.messageId
    }

    /** Report progress (non-blocking). Safe to call on every chunk without flooding Telegram. */
    public update(phase: string, percent: number | undefined, text: string, force = false): void {
        if (this.closed || this.inFlight) return
        const now = this.nowFn()
        if (!force && now < this.backoffUntil) return
        if (!this.messageId && !force && now - this.startedAt < this.initialDelayMs) return
        if (text === this.lastSentText) return

        const clampedPercent = percent === undefined || !Number.isFinite(percent)
            ? undefined
            : Math.max(0, Math.min(100, Math.round(percent)))

        if (!force && this.lastEditAt > 0) {
            const elapsed = now - this.lastEditAt
            const phaseChanged = phase !== this.lastPhase
            if (phaseChanged) {
                if (elapsed < this.phaseSwitchMinIntervalMs) return
            } else {
                if (elapsed < this.minIntervalMs) return
                if (
                    clampedPercent !== undefined &&
                    this.lastSentPercent >= 0 &&
                    clampedPercent < 100 &&
                    clampedPercent - this.lastSentPercent < this.minPercentDelta
                ) {
                    return
                }
            }
        }

        // Reserve the slot immediately so concurrent chunk callbacks don't pile up.
        this.lastPhase = phase
        if (clampedPercent !== undefined) this.lastSentPercent = clampedPercent
        this.lastSentText = text
        this.lastEditAt = now

        this.inFlight = this.flushText(text).finally(() => {
            this.inFlight = null
        })
    }

    /** Stop accepting further progress edits and wait for any in-flight edit without deleting the message (e.g. before in-place media replacement). */
    public async stopWithoutDelete(): Promise<void> {
        this.closed = true
        if (this.inFlight) {
            await this.inFlight.catch(() => undefined)
        }
    }

    /** Wait for any in-flight Telegram edit and delete the progress message cleanly. */
    public async finishSuccess(): Promise<boolean> {
        this.closed = true
        if (this.inFlight) {
            await this.inFlight.catch(() => undefined)
        }
        const id = this.messageId
        if (!id) return true
        this.messageId = undefined
        try {
            await this.options.deleteMessage(id)
            return true
        } catch (error) {
            this.options.onError?.('delete', error)
            return false
        }
    }

    /** Wait for any in-flight edit and render a visible failure message (or send one if none existed yet). */
    public async finishFailure(errorText: string, customFinalizer?: (messageId?: number) => Promise<void>): Promise<void> {
        this.closed = true
        if (this.inFlight) {
            await this.inFlight.catch(() => undefined)
        }
        if (customFinalizer) {
            await customFinalizer(this.messageId)
            return
        }
        await this.flushText(errorText)
    }

    private async flushText(text: string): Promise<void> {
        if (this.messageId) {
            try {
                await this.options.editMessage(this.messageId, text)
            } catch (error) {
                if (isMessageNotModified(error)) return
                const retryAfter = extractRetryAfterSeconds(error)
                if (retryAfter) {
                    this.backoffUntil = this.nowFn() + (retryAfter + 1) * 1000
                }
                this.options.onError?.('edit', error)
            }
            return
        }

        if (!this.options.sendMessage) return
        try {
            const id = await this.options.sendMessage(text)
            if (typeof id === 'number' && Number.isSafeInteger(id) && id > 0) {
                this.messageId = id
            }
        } catch (error) {
            const retryAfter = extractRetryAfterSeconds(error)
            if (retryAfter) {
                this.backoffUntil = this.nowFn() + (retryAfter + 1) * 1000
            }
            this.options.onError?.('send', error)
        }
    }
}
