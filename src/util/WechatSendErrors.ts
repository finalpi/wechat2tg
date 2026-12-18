const TRANSPORT_ERROR_PATTERN = /(?:Client\.Timeout exceeded|context deadline exceeded|net\/http:\s*(?:request canceled|timeout)|request canceled|i\/o timeout|unexpected EOF|\bEOF\b|connection reset|broken pipe|use of closed network connection|socket hang up)/i
const TRANSPORT_ERROR_CODES = new Set(['ETIMEDOUT', 'ECONNRESET', 'ECONNREFUSED', 'EPIPE', 'EAI_AGAIN', 'ENOTFOUND', 'UND_ERR_CONNECT_TIMEOUT'])
const OVERSIZED_VIDEO_PATTERN = /(?:^|[^0-9])ret\s*=\s*-104(?:[^0-9]|$)/

/** Transport failures where the wx2tg-server upload stopped without a message receipt. */
export function isWechatNetworkError(error: any): boolean {
    const message = String(error?.message || error || '')
    if (TRANSPORT_ERROR_PATTERN.test(message)) return true
    return TRANSPORT_ERROR_CODES.has(String(error?.code || ''))
}

/** WeChat's explicit rejection of an oversized video message (ret=-104). */
export function isWechatOversizedVideoError(error: any): boolean {
    return OVERSIZED_VIDEO_PATTERN.test(String(error?.message || error || ''))
}

// sgshort media uploads are flaky for multi-megabyte videos: EOF / closed
// connections are common, so keep retrying with exponential backoff.
export const WECHAT_TRANSPORT_RETRY_DELAYS_MS = [2000, 5000, 15000, 30000, 60000] as const
