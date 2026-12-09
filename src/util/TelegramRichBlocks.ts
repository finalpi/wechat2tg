import {FormatUtils} from './FormatUtils'
import type {WechatLocation} from './WechatLocation'

export interface RichTableRow {
    label: string
    value: string
    /** When true, value is already safe Telegram HTML and will not be double-escaped. */
    rawValueHtml?: boolean
}

export interface RichTableCardOptions {
    title?: string
    subtitle?: string
    footer?: string
    caption?: string
    photoId?: string
    bordered?: boolean
    striped?: boolean
    compact?: boolean
}

/**
 * Build a Bot API 10.1+ `sendRichMessage` HTML card with a native `<table>`.
 * Cleanly structures key-value detail cards (status, profile, toggle cards).
 */
export function buildRichTableCardHtml(rows: RichTableRow[], options: RichTableCardOptions = {}): string {
    const blocks: string[] = []
    if (options.photoId) {
        blocks.push(`<img src="tg://photo?id=${FormatUtils.escapeHtml(options.photoId)}"/>`)
    }
    if (options.title) {
        const sub = options.subtitle ? ` · <code>${FormatUtils.escapeHtml(options.subtitle)}</code>` : ''
        blocks.push(`<h4><b>${FormatUtils.escapeHtml(options.title)}</b>${sub}</h4>`)
    }
    const validRows = rows.filter(row => row.label && row.value !== undefined && row.value !== '')
    if (validRows.length) {
        const attrs = [
            options.bordered !== false ? 'bordered' : '',
            options.striped !== false ? 'striped' : '',
            options.compact !== false ? 'compact' : '',
        ].filter(Boolean).join(' ')
        const caption = options.caption ? `<caption>${FormatUtils.escapeHtml(options.caption)}</caption>` : ''
        const trs = validRows.map(row => {
            const label = FormatUtils.escapeHtml(row.label)
            const value = row.rawValueHtml ? row.value : FormatUtils.escapeHtml(row.value)
            return `<tr><th>${label}</th><td>${value}</td></tr>`
        }).join('')
        blocks.push(`<table${attrs ? ` ${attrs}` : ''}>${caption}${trs}</table>`)
    }
    if (options.footer) {
        blocks.push(`<footer>${FormatUtils.escapeHtml(options.footer)}</footer>`)
    }
    return blocks.join('\n')
}

export interface RichLocationCardOptions {
    /** Escaped sender/identity header (plain text; will be escaped). */
    senderName?: string
    /** Zoom level 0-24 (default 16). */
    zoom?: number
}

/**
 * Build a Bot API 10.1+ `sendRichMessage` HTML card with an inline `<tg-map>`
 * combining sender identity, POI title, address, and coordinates in one bubble.
 */
export function buildRichLocationCardHtml(location: WechatLocation, options: RichLocationCardOptions = {}): string | undefined {
    const {latitude, longitude} = location
    if (!Number.isFinite(latitude) || Math.abs(latitude) > 90 || !Number.isFinite(longitude) || Math.abs(longitude) > 180) {
        return undefined
    }
    const zoom = Math.max(0, Math.min(24, Math.round(options.zoom ?? 16)))
    const title = (location.title || location.address || '位置分享').trim()
    const address = (location.address || '').trim()
    const sender = (options.senderName || '').trim()

    const blocks: string[] = []
    const headTitle = sender
        ? `<b>${FormatUtils.escapeHtml(sender)}</b> · <code>位置</code>`
        : `📍 <b>${FormatUtils.escapeHtml(title)}</b>`
    blocks.push(`<h4>${headTitle}</h4>`)
    blocks.push(`<tg-map lat="${latitude}" long="${longitude}" zoom="${zoom}"/>`)

    const detailRows: RichTableRow[] = []
    if (sender && title) detailRows.push({label: '地点', value: title})
    if (address && address !== title) detailRows.push({label: '地址', value: address})
    detailRows.push({label: '坐标', value: `<code>${latitude.toFixed(6)}, ${longitude.toFixed(6)}</code>`, rawValueHtml: true})

    const tableHtml = buildRichTableCardHtml(detailRows, {bordered: true, striped: false, compact: true})
    if (tableHtml) blocks.push(tableHtml)
    return blocks.join('\n')
}

/**
 * Wrap multiple Rich HTML blocks inside a Bot API 10.5 expandable blockquote
 * (supports nested `<p>`, `<hr/>`, `<img>`, `<tg-collage>`, `<table>`).
 */
export function buildRichExpandableQuoteHtml(innerBlocksHtml: string, credit?: string): string {
    const body = innerBlocksHtml.trim()
    if (!body) return ''
    const cite = credit ? `\n<cite>${FormatUtils.escapeHtml(credit)}</cite>` : ''
    return `<blockquote expandable>\n${body}${cite}\n</blockquote>`
}
