import {FormatUtils} from './FormatUtils'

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
 * Cleanly structures multi-attribute detail cards (contact/group profiles, status sheets).
 */
export function buildRichTableCardHtml(rows: RichTableRow[], options: RichTableCardOptions = {}): string {
    const blocks: string[] = []
    if (options.photoId) {
        blocks.push(`<img src="tg://photo?id=${FormatUtils.escapeHtml(options.photoId)}"/>`)
    }
    if (options.title) {
        blocks.push(`<h4><b>${FormatUtils.escapeHtml(options.title)}</b></h4>`)
    }
    if (options.subtitle) {
        blocks.push(`<footer>${FormatUtils.escapeHtml(options.subtitle)}</footer>`)
    }
    const validRows = rows.filter(row => row.label && row.value !== undefined && row.value !== '')
    if (validRows.length) {
        const useStriped = options.striped ?? validRows.length >= 3
        const attrs = [
            options.bordered !== false ? 'bordered' : '',
            useStriped ? 'striped' : '',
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

export interface RichStatusCardOptions {
    title: string
    subtitle?: string
    statusLabel: string
    statusValue: string
    note?: string
}

/**
 * Build a lightweight Bot API 10.1+ `sendRichMessage` card for single-state
 * toggles (e.g. /message, /forward) without heavy table borders.
 */
export function buildRichStatusCardHtml(options: RichStatusCardOptions): string {
    const blocks: string[] = [
        `<h4><b>${FormatUtils.escapeHtml(options.title)}</b></h4>`,
    ]
    if (options.subtitle) {
        blocks.push(`<footer>${FormatUtils.escapeHtml(options.subtitle)}</footer>`)
    }
    blocks.push('<hr/>')
    blocks.push(`<p>${FormatUtils.escapeHtml(options.statusLabel)}：<b>${FormatUtils.escapeHtml(options.statusValue)}</b></p>`)
    if (options.note) {
        blocks.push(`<footer>${FormatUtils.escapeHtml(options.note)}</footer>`)
    }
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
