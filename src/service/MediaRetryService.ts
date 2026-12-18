import {WebMessageStore} from '../webui/message-store'

/** Exponential backoff for durable Telegram→WeChat media re-delivery. */
export const MEDIA_RETRY_DELAYS_MS = [5 * 60_000, 15 * 60_000, 60 * 60_000, 3 * 60 * 60_000, 6 * 60 * 60_000, 12 * 60 * 60_000, 24 * 60 * 60_000] as const
export const MEDIA_RETRY_MAX_ATTEMPTS = 14

export interface MediaRetryState {
    attempts: number
    nextAt: number
    lastError?: string
    final?: boolean
}

export type MediaRetryOutcome = 'delivered' | 'retry' | 'final'

export interface MediaRetryDeps {
    store: WebMessageStore
    retry: (row: any) => Promise<MediaRetryOutcome>
    now?: () => number
    intervalMs?: number
    log?: (line: string) => void
}

export function parseMediaRetryState(details: string | null | undefined): MediaRetryState | undefined {
    try {
        const retry = JSON.parse(details || '{}')?.retry
        if (!retry || typeof retry !== 'object') return undefined
        const attempts = Math.max(0, Math.floor(Number(retry.attempts) || 0))
        const nextAt = Number(retry.nextAt)
        return {
            attempts,
            nextAt: Number.isFinite(nextAt) && nextAt > 0 ? nextAt : 0,
            ...(typeof retry.lastError === 'string' && retry.lastError ? {lastError: retry.lastError.slice(0, 300)} : {}),
            ...(retry.final ? {final: true} : {}),
        }
    } catch {
        return undefined
    }
}

export function mediaRetryDelayMs(attempts: number): number {
    const index = Math.min(Math.max(0, Math.floor(attempts) - 1), MEDIA_RETRY_DELAYS_MS.length - 1)
    return MEDIA_RETRY_DELAYS_MS[index]
}

export function withMediaRetryState(details: string | null | undefined, state: MediaRetryState | undefined): string {
    let parsed: any = {}
    try { parsed = details ? JSON.parse(details) : {} } catch { parsed = {} }
    if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) parsed = {}
    if (state) parsed.retry = state
    else delete parsed.retry
    return JSON.stringify(parsed)
}

/**
 * Re-delivers failed Telegram-origin media sends (video/file) that WeChat's
 * flaky upload path dropped. State lives in the inbox row's details document so
 * a restart never loses the queue, and a compare-and-swap claim keeps multiple
 * workers from sending the same message twice.
 */
export class MediaRetryService {
    private timer?: NodeJS.Timeout
    private busy = false

    start(deps: MediaRetryDeps): void {
        if (this.timer) return
        this.timer = setInterval(() => void this.tick(deps), deps.intervalMs ?? 60_000)
        this.timer.unref?.()
    }

    stop(): void {
        if (this.timer) clearInterval(this.timer)
        this.timer = undefined
    }

    async tick(deps: MediaRetryDeps): Promise<number> {
        if (this.busy) return 0
        this.busy = true
        let retried = 0
        try {
            const now = deps.now?.() ?? Date.now()
            const rows = await deps.store.all(`SELECT * FROM inbox WHERE hidden=0 AND direction='outgoing' AND attachmentId IS NOT NULL
                AND details LIKE '%"origin":"telegram"%' AND status IN ('unknown','failed') AND telegramStatus<>'excluded'
                ORDER BY id ASC LIMIT 25`)
            for (const row of rows) {
                const state = parseMediaRetryState(row.details)
                if (state?.final) continue
                if (state?.nextAt && state.nextAt > now) continue
                if ((state?.attempts || 0) >= MEDIA_RETRY_MAX_ATTEMPTS) {
                    await deps.store.run('UPDATE inbox SET details=? WHERE id=?', [withMediaRetryState(row.details, {...state, attempts: state?.attempts || 0, nextAt: 0, final: true}), row.id])
                    continue
                }
                const attempts = (state?.attempts || 0) + 1
                const claimed: MediaRetryState = {...state, attempts, nextAt: now + mediaRetryDelayMs(attempts)}
                if (!await deps.store.claimMediaRetry(row.id, row.details, withMediaRetryState(row.details, claimed))) continue
                retried++
                let outcome: MediaRetryOutcome = 'retry'
                try {
                    outcome = await deps.retry({...row, details: withMediaRetryState(row.details, claimed)})
                } catch (error: any) {
                    deps.log?.(`媒体重试失败 id=${row.id}: ${error?.message || error}`)
                }
                if (outcome === 'delivered') {
                    await deps.store.run('UPDATE inbox SET details=?, status=\'submitted\', telegramStatus=\'synced\' WHERE id=? AND status<>\'submitted\'', [withMediaRetryState(row.details, undefined), row.id])
                } else if (outcome === 'final') {
                    await deps.store.run('UPDATE inbox SET details=? WHERE id=?', [withMediaRetryState(row.details, {...claimed, nextAt: 0, final: true}), row.id])
                }
            }
        } finally {
            this.busy = false
        }
        return retried
    }
}
