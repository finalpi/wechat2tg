/** Operational diagnostics without raw exception messages, request data or SQL parameters. */
function sanitizeTelegramReason(raw: unknown): string | undefined {
    if (typeof raw !== 'string') return undefined
    const cleaned = raw
        .replace(/https?:\/\/\S+/gi, '[url]')
        .replace(/\bbot\d+:[A-Za-z0-9_-]{20,}\b/g, '[bot-token]')
        .replace(/[\r\n\t]+/g, ' ')
        .trim()
    if (!cleaned) return undefined
    return cleaned.length > 160 ? `${cleaned.slice(0, 159)}…` : cleaned
}

export function safeErrorDetails(error: unknown) {
    const value = error && typeof error === 'object' ? error as Record<string, unknown> : {}
    const response = value.response && typeof value.response === 'object' ? value.response as Record<string, unknown> : undefined
    const allowedNames = new Set(['Error', 'TypeError', 'ReferenceError', 'RangeError', 'SyntaxError',
        'TelegramError', 'RPCError', 'FloodWaitError',
        'QueryFailedError', 'EntityMetadataNotFoundError', 'ConnectionIsNotSetError',
        'ConnectionNotFoundError', 'CannotExecuteNotConnectedError', 'FetchError', 'AbortError'])
    const rawName = typeof value.name === 'string' ? value.name : ''
    const hasTelegramResp = typeof response?.error_code === 'number' && Number.isFinite(response.error_code)
    const hasRpcCode = typeof value.errorMessage === 'string' && /^[A-Z0-9_]{3,64}$/.test(value.errorMessage)
    const name = rawName && rawName !== 'Error' && allowedNames.has(rawName)
        ? rawName
        : hasTelegramResp
            ? 'TelegramError'
            : hasRpcCode
                ? 'RPCError'
                : allowedNames.has(rawName)
                    ? rawName
                    : 'Error'

    const telegramCode = typeof response?.error_code === 'number' && Number.isFinite(response.error_code)
        ? String(response.error_code)
        : undefined
    const rpcCode = typeof value.errorMessage === 'string' && /^[A-Z0-9_]{3,64}$/.test(value.errorMessage)
        ? value.errorMessage
        : undefined
    const sysCode = typeof value.code === 'string' && /^(SQLITE_[A-Z_]+|ECONNREFUSED|ECONNRESET|ENOTFOUND|EAI_AGAIN|ETIMEDOUT|ENETUNREACH|EHOSTUNREACH|ENOENT|EACCES|EPERM)$/.test(value.code)
        ? value.code
        : undefined
    const code = telegramCode ?? rpcCode ?? sysCode

    // Messages can embed credentials, SQL, or user content; classify only known failures or safe Telegram API descriptions.
    const message = typeof value.message === 'string' ? value.message : ''
    const telegramDescription = sanitizeTelegramReason(response?.description)
    const constraint = message.length < 512 ? message.match(/^SQLITE_CONSTRAINT: UNIQUE constraint failed: ([A-Za-z_][A-Za-z0-9_.]*(?:, [A-Za-z_][A-Za-z0-9_.]*)*)$/)?.[1] : undefined
    const reason = telegramDescription
        ?? (rpcCode ? `Telegram RPC: ${rpcCode}` : undefined)
        ?? (constraint ? `unique constraint: ${constraint}` : /no such column/i.test(message) ? 'missing database column'
            : /no such table/i.test(message) ? 'missing database table'
            : /database is locked/i.test(message) ? 'database locked'
            : /database.*(?:not established|not initialized)/i.test(message) ? 'database not initialized'
            : /Cannot read properties of (?:undefined|null)/.test(message) ? 'missing object'
            : undefined)
    // Keep source locations, not the exception's first line, absolute paths or URLs.
    const locations = typeof value.stack === 'string' ? value.stack.split('\n').slice(1)
        .filter(line => /^\s+at /.test(line))
        .map(line => line.match(/[/\\]([A-Za-z0-9_-]+\.[cm]?[jt]s:\d+:\d+)\)?$/)?.[1])
        .filter(Boolean).slice(0, 8) : []
    return {name, code, reason, locations}
}
