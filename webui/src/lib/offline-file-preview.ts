import {unzipSync, type Unzipped} from 'fflate'

export type OfflinePreviewKind =
  | 'pdf'
  | 'docx'
  | 'xlsx'
  | 'pptx'
  | 'csv'
  | 'tsv'
  | 'json'
  | 'markdown'
  | 'text'
  | 'zip'
  | 'image'
  | 'audio'
  | 'video'
  | 'unsupported'

export type DocxBlock =
  | {type: 'heading'; level: number; text: string}
  | {type: 'paragraph'; text: string}
  | {type: 'table'; rows: string[][]}

export interface TableSheet {
  name: string
  rows: string[][]
  truncatedRows?: boolean
  truncatedCols?: boolean
}

export interface SlidePreview {
  index: number
  title?: string
  lines: string[]
}

export interface ZipEntryPreview {
  path: string
  size: number
  isDir: boolean
}

export type ParsedOfflinePreview =
  | {kind: 'pdf'}
  | {kind: 'image'}
  | {kind: 'audio'}
  | {kind: 'video'}
  | {kind: 'text'; text: string; truncated: boolean; encoding: string; isJson?: boolean}
  | {kind: 'markdown'; text: string; truncated: boolean; encoding: string}
  | {kind: 'table'; sheets: TableSheet[]; encoding?: string}
  | {kind: 'docx'; blocks: DocxBlock[]; plainText: string}
  | {kind: 'pptx'; slides: SlidePreview[]; plainText: string}
  | {kind: 'zip'; entries: ZipEntryPreview[]; totalEntries: number; totalUncompressed: number}
  | {kind: 'unsupported'; reason: string}

const TEXT_EXTENSIONS = new Set([
  'txt', 'log', 'ini', 'conf', 'cfg', 'env', 'properties', 'toml', 'yaml', 'yml', 'xml', 'svg',
  'html', 'htm', 'css', 'scss', 'less', 'js', 'mjs', 'cjs', 'jsx', 'ts', 'mts', 'cts', 'tsx',
  'py', 'rs', 'go', 'java', 'kt', 'kts', 'c', 'h', 'cc', 'cpp', 'cxx', 'hpp', 'cs', 'swift',
  'rb', 'php', 'sh', 'bash', 'zsh', 'fish', 'ps1', 'bat', 'cmd', 'sql', 'graphql', 'gql',
  'vue', 'svelte', 'astro', 'dockerfile', 'makefile', 'gitignore', 'gitattributes', 'editorconfig',
  'gradle', 'cmake', 'lua', 'r', 'dart', 'scala', 'ex', 'exs', 'erl', 'zig', 'nim', 'tex', 'diff', 'patch',
])

const IMAGE_EXTENSIONS = new Set(['png', 'jpg', 'jpeg', 'gif', 'webp', 'bmp', 'ico', 'avif'])
const AUDIO_EXTENSIONS = new Set(['mp3', 'wav', 'm4a', 'ogg', 'oga', 'opus', 'aac', 'flac', 'weba'])
const VIDEO_EXTENSIONS = new Set(['mp4', 'webm', 'mov', 'm4v', 'ogv'])
const ZIP_EXTENSIONS = new Set(['zip', 'jar', 'apk', 'epub', 'ipa'])
const SPREADSHEET_EXTENSIONS = new Set(['xls', 'xlsx', 'xlsm', 'xlsb', 'ods', 'fods', 'et'])
const SPREADSHEET_MIMES = new Set([
  'application/vnd.ms-excel',
  'application/msexcel',
  'application/x-msexcel',
  'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
  'application/vnd.ms-excel.sheet.macroenabled.12',
  'application/vnd.ms-excel.sheet.binary.macroenabled.12',
  'application/vnd.oasis.opendocument.spreadsheet',
  'application/wps-office.xls',
  'application/wps-office.xlsx',
])

const MAX_TEXT_DECODE_BYTES = 2 * 1024 * 1024
const MAX_OFFICE_PARSE_BYTES = 30 * 1024 * 1024
const MAX_TABLE_ROWS = 500
const MAX_TABLE_COLS = 50
const MAX_ZIP_ENTRIES = 1000

export function getFileExtension(name?: string): string {
  const clean = (name || '').trim().split(/[?#]/)[0]
  const base = clean.split(/[/\\]/).pop() || ''
  const dot = base.lastIndexOf('.')
  if (dot <= 0 || dot === base.length - 1) return ''
  return base.slice(dot + 1).toLowerCase()
}

export function detectPreviewKind(name?: string, mime?: string): OfflinePreviewKind {
  const ext = getFileExtension(name)
  const lowerMime = (mime || '').split(';')[0].trim().toLowerCase()

  if (ext === 'pdf' || lowerMime === 'application/pdf') return 'pdf'
  if (
    ext === 'docx' ||
    lowerMime === 'application/vnd.openxmlformats-officedocument.wordprocessingml.document'
  ) return 'docx'
  if (
    SPREADSHEET_EXTENSIONS.has(ext) ||
    SPREADSHEET_MIMES.has(lowerMime)
  ) return 'xlsx'
  if (
    ext === 'pptx' ||
    lowerMime === 'application/vnd.openxmlformats-officedocument.presentationml.presentation'
  ) return 'pptx'
  if (ext === 'csv' || lowerMime === 'text/csv') return 'csv'
  if (ext === 'tsv' || lowerMime === 'text/tab-separated-values') return 'tsv'
  if (ext === 'json' || ext === 'jsonc' || lowerMime === 'application/json') return 'json'
  if (ext === 'md' || ext === 'markdown' || lowerMime === 'text/markdown') return 'markdown'
  if (ZIP_EXTENSIONS.has(ext) || lowerMime === 'application/zip' || lowerMime === 'application/x-zip-compressed') {
    return 'zip'
  }
  if (IMAGE_EXTENSIONS.has(ext) || (lowerMime.startsWith('image/') && lowerMime !== 'image/svg+xml')) {
    return 'image'
  }
  if (AUDIO_EXTENSIONS.has(ext) || lowerMime.startsWith('audio/')) return 'audio'
  if (VIDEO_EXTENSIONS.has(ext) || lowerMime.startsWith('video/')) return 'video'
  if (
    TEXT_EXTENSIONS.has(ext) ||
    lowerMime.startsWith('text/') ||
    lowerMime === 'application/xml' ||
    lowerMime === 'application/javascript' ||
    lowerMime === 'application/x-javascript' ||
    lowerMime === 'application/x-yaml' ||
    lowerMime === 'application/toml' ||
    lowerMime === 'image/svg+xml'
  ) {
    return 'text'
  }
  return 'unsupported'
}

export function canOfflinePreview(name?: string, mime?: string): boolean {
  return detectPreviewKind(name, mime) !== 'unsupported'
}

export function getFileBadgeLabel(name?: string, mime?: string): string {
  const ext = getFileExtension(name)
  if (ext) return ext.toUpperCase().slice(0, 6)
  const kind = detectPreviewKind(name, mime)
  if (kind === 'unsupported') return 'FILE'
  return kind.toUpperCase()
}

function decodeTextBytes(bytes: Uint8Array): {text: string; encoding: string} {
  // Strip UTF-8 BOM if present
  if (bytes.length >= 3 && bytes[0] === 0xef && bytes[1] === 0xbb && bytes[2] === 0xbf) {
    return {text: new TextDecoder('utf-8').decode(bytes.subarray(3)), encoding: 'UTF-8'}
  }
  if (bytes.length >= 2 && bytes[0] === 0xff && bytes[1] === 0xfe) {
    return {text: new TextDecoder('utf-16le').decode(bytes.subarray(2)), encoding: 'UTF-16LE'}
  }
  if (bytes.length >= 2 && bytes[0] === 0xfe && bytes[1] === 0xff) {
    return {text: new TextDecoder('utf-16be').decode(bytes.subarray(2)), encoding: 'UTF-16BE'}
  }
  try {
    const text = new TextDecoder('utf-8', {fatal: true}).decode(bytes)
    return {text, encoding: 'UTF-8'}
  } catch {
    try {
      const text = new TextDecoder('gb18030').decode(bytes)
      return {text, encoding: 'GB18030'}
    } catch {
      return {text: new TextDecoder('utf-8').decode(bytes), encoding: 'UTF-8'}
    }
  }
}

function parseDelimitedText(text: string, delimiter: ',' | '\t'): TableSheet {
  const rows: string[][] = []
  let row: string[] = []
  let cell = ''
  let inQuotes = false
  let truncatedRows = false
  let truncatedCols = false

  const pushCell = () => {
    if (row.length < MAX_TABLE_COLS) {
      row.push(cell)
    } else {
      truncatedCols = true
    }
    cell = ''
  }

  const pushRow = () => {
    if (rows.length >= MAX_TABLE_ROWS) {
      truncatedRows = true
      row = []
      return false
    }
    rows.push(row)
    row = []
    return true
  }

  for (let i = 0; i < text.length; i++) {
    const ch = text[i]
    if (inQuotes) {
      if (ch === '"') {
        if (text[i + 1] === '"') {
          cell += '"'
          i++
        } else {
          inQuotes = false
        }
      } else {
        cell += ch
      }
    } else if (ch === '"' && cell.length === 0) {
      inQuotes = true
    } else if (ch === delimiter) {
      pushCell()
    } else if (ch === '\r') {
      if (text[i + 1] === '\n') i++
      pushCell()
      if (!pushRow()) break
    } else if (ch === '\n') {
      pushCell()
      if (!pushRow()) break
    } else {
      cell += ch
    }
  }
  if (!truncatedRows && (cell.length > 0 || row.length > 0)) {
    pushCell()
    pushRow()
  }

  // Normalize column counts across rows
  const colCount = rows.reduce((max, r) => Math.max(max, r.length), 0)
  for (const r of rows) {
    while (r.length < colCount) r.push('')
  }

  return {name: 'Sheet1', rows, truncatedRows, truncatedCols}
}

function parseXml(bytes: Uint8Array): Document {
  const text = new TextDecoder('utf-8').decode(bytes)
  return new DOMParser().parseFromString(text, 'application/xml')
}

function extractParagraphText(pEl: Element): string {
  const parts: string[] = []
  const walk = (node: Node) => {
    if (node.nodeType !== Node.ELEMENT_NODE) return
    const el = node as Element
    const local = el.localName
    if (local === 't') {
      parts.push(el.textContent || '')
      return
    }
    if (local === 'tab') {
      parts.push('\t')
      return
    }
    if (local === 'br' || local === 'cr') {
      parts.push('\n')
      return
    }
    for (let i = 0; i < el.childNodes.length; i++) {
      walk(el.childNodes[i])
    }
  }
  walk(pEl)
  return parts.join('')
}

function parseDocx(bytes: Uint8Array): ParsedOfflinePreview {
  const files: Unzipped = unzipSync(bytes, {
    filter: file => file.name === 'word/document.xml',
  })
  const docBytes = files['word/document.xml']
  if (!docBytes) {
    return {kind: 'unsupported', reason: '未找到 Word 文档正文内容。'}
  }
  const doc = parseXml(docBytes)
  const body = doc.getElementsByTagNameNS('*', 'body')[0]
  if (!body) {
    return {kind: 'unsupported', reason: '无法解析 Word 文档结构。'}
  }

  const blocks: DocxBlock[] = []
  const plainLines: string[] = []

  for (let i = 0; i < body.children.length; i++) {
    const child = body.children[i]
    if (child.localName === 'p') {
      const text = extractParagraphText(child).trim()
      if (!text) continue
      const pStyle = child.getElementsByTagNameNS('*', 'pStyle')[0]
      const styleVal = pStyle?.getAttribute('w:val') || pStyle?.getAttribute('val') || ''
      const headingMatch = /^(?:Heading|标题)\s*(\d)$/i.exec(styleVal)
      if (headingMatch) {
        const level = Math.min(4, Math.max(1, Number(headingMatch[1])))
        blocks.push({type: 'heading', level, text})
      } else {
        blocks.push({type: 'paragraph', text})
      }
      plainLines.push(text)
    } else if (child.localName === 'tbl') {
      const rows: string[][] = []
      const trNodes = Array.from(child.children).filter(el => el.localName === 'tr')
      for (const tr of trNodes.slice(0, MAX_TABLE_ROWS)) {
        const row: string[] = []
        const tcNodes = Array.from(tr.children).filter(el => el.localName === 'tc')
        for (const tc of tcNodes.slice(0, MAX_TABLE_COLS)) {
          const cellParagraphs = Array.from(tc.children)
            .filter(el => el.localName === 'p')
            .map(p => extractParagraphText(p).trim())
            .filter(Boolean)
          row.push(cellParagraphs.join('\n'))
        }
        if (row.length > 0) {
          rows.push(row)
          plainLines.push(row.join('\t'))
        }
      }
      if (rows.length > 0) {
        blocks.push({type: 'table', rows})
      }
    }
  }

  return {kind: 'docx', blocks, plainText: plainLines.join('\n\n')}
}

async function parseSpreadsheet(bytes: Uint8Array, ext: string): Promise<ParsedOfflinePreview> {
  try {
    // Dynamically import SheetJS CE (@e965/xlsx) in a separate lazy chunk — 100% offline.
    // Supports legacy binary .xls (BIFF5/BIFF8), .xlsx, .xlsm, .xlsb, .ods, .et, and HTML/XML-exported .xls.
    const XLSX = await import('@e965/xlsx')
    const wb = XLSX.read(bytes, {
      type: 'array',
      cellFormula: false,
      cellHTML: false,
      cellStyles: false,
      sheetRows: MAX_TABLE_ROWS + 1,
    })
    if (!wb.SheetNames.length) {
      return {kind: 'unsupported', reason: '未找到电子表格工作表内容。'}
    }
    const sheets: TableSheet[] = wb.SheetNames.map(sheetName => {
      const sheet = wb.Sheets[sheetName]
      if (!sheet) return {name: sheetName, rows: []}
      const rawRows = XLSX.utils.sheet_to_json<unknown[]>(sheet, {
        header: 1,
        raw: false,
        defval: '',
      })
      const truncatedRows = rawRows.length > MAX_TABLE_ROWS
      const slicedRows = truncatedRows ? rawRows.slice(0, MAX_TABLE_ROWS) : rawRows
      let truncatedCols = false
      let maxCols = 0
      const stringRows = slicedRows.map(row => {
        const arr = Array.isArray(row) ? row : []
        if (arr.length > MAX_TABLE_COLS) truncatedCols = true
        const limited = arr.slice(0, MAX_TABLE_COLS).map(cell => (cell == null ? '' : String(cell)))
        if (limited.length > maxCols) maxCols = limited.length
        return limited
      })
      const normalizedRows = stringRows.map(r => {
        if (r.length >= maxCols) return r
        return [...r, ...new Array<string>(maxCols - r.length).fill('')]
      })
      return {name: sheetName, rows: normalizedRows, truncatedRows, truncatedCols}
    })
    return {kind: 'table', sheets}
  } catch {
    // Fallback to lightweight fflate XML parser for .xlsx if SheetJS fails
    if (ext === 'xlsx') return parseXlsx(bytes)
    return {kind: 'unsupported', reason: '表格解析失败（可能已加密或格式受损），请下载后查看。'}
  }
}

function colRefToIndex(ref: string): number {
  const letters = ref.replace(/[^A-Za-z]/g, '').toUpperCase()
  let idx = 0
  for (let i = 0; i < letters.length; i++) {
    idx = idx * 26 + (letters.charCodeAt(i) - 64)
  }
  return Math.max(0, idx - 1)
}

function parseXlsx(bytes: Uint8Array): ParsedOfflinePreview {
  const files: Unzipped = unzipSync(bytes, {
    filter: file =>
      file.name === 'xl/workbook.xml' ||
      file.name === 'xl/_rels/workbook.xml.rels' ||
      file.name === 'xl/sharedStrings.xml' ||
      /^xl\/worksheets\/sheet\d+\.xml$/i.test(file.name),
  })

  // Shared strings table
  const sharedStrings: string[] = []
  if (files['xl/sharedStrings.xml']) {
    const ssDoc = parseXml(files['xl/sharedStrings.xml'])
    const siList = ssDoc.getElementsByTagNameNS('*', 'si')
    for (let i = 0; i < siList.length; i++) {
      const tNodes = siList[i].getElementsByTagNameNS('*', 't')
      let combined = ''
      for (let j = 0; j < tNodes.length; j++) {
        combined += tNodes[j].textContent || ''
      }
      sharedStrings.push(combined)
    }
  }

  // Relationship map rId -> target path
  const relMap = new Map<string, string>()
  if (files['xl/_rels/workbook.xml.rels']) {
    const relsDoc = parseXml(files['xl/_rels/workbook.xml.rels'])
    const rels = relsDoc.getElementsByTagNameNS('*', 'Relationship')
    for (let i = 0; i < rels.length; i++) {
      const id = rels[i].getAttribute('Id')
      const target = rels[i].getAttribute('Target')
      if (id && target) {
        const normalized = target.replace(/^\/+/, '').startsWith('xl/')
          ? target.replace(/^\/+/, '')
          : `xl/${target.replace(/^\/+/, '')}`
        relMap.set(id, normalized)
      }
    }
  }

  // Resolve sheets in workbook order
  const sheetSpecs: Array<{name: string; path: string}> = []
  if (files['xl/workbook.xml']) {
    const wbDoc = parseXml(files['xl/workbook.xml'])
    const sheetEls = wbDoc.getElementsByTagNameNS('*', 'sheet')
    for (let i = 0; i < sheetEls.length; i++) {
      const name = sheetEls[i].getAttribute('name') || `Sheet ${i + 1}`
      const rId =
        sheetEls[i].getAttribute('r:id') ||
        sheetEls[i].getAttributeNS('http://schemas.openxmlformats.org/officeDocument/2006/relationships', 'id') ||
        ''
      const path = (rId && relMap.get(rId)) || `xl/worksheets/sheet${i + 1}.xml`
      if (files[path]) {
        sheetSpecs.push({name, path})
      }
    }
  }

  if (sheetSpecs.length === 0) {
    Object.keys(files)
      .filter(k => /^xl\/worksheets\/sheet\d+\.xml$/i.test(k))
      .sort((a, b) => a.localeCompare(b, undefined, {numeric: true}))
      .forEach((path, i) => sheetSpecs.push({name: `Sheet ${i + 1}`, path}))
  }

  if (sheetSpecs.length === 0) {
    return {kind: 'unsupported', reason: '未找到 Excel 工作表内容。'}
  }

  const sheets: TableSheet[] = sheetSpecs.map(spec => {
    const sheetDoc = parseXml(files[spec.path])
    const rowEls = sheetDoc.getElementsByTagNameNS('*', 'row')
    const rows: string[][] = []
    let maxCols = 0
    let truncatedRows = false
    let truncatedCols = false

    const limit = Math.min(rowEls.length, MAX_TABLE_ROWS)
    if (rowEls.length > MAX_TABLE_ROWS) truncatedRows = true

    for (let r = 0; r < limit; r++) {
      const rowEl = rowEls[r]
      const cells = rowEl.getElementsByTagNameNS('*', 'c')
      const rowArr: string[] = []
      for (let c = 0; c < cells.length; c++) {
        const cellEl = cells[c]
        const ref = cellEl.getAttribute('r') || ''
        const colIdx = ref ? colRefToIndex(ref) : c
        if (colIdx >= MAX_TABLE_COLS) {
          truncatedCols = true
          continue
        }
        const type = cellEl.getAttribute('t') || ''
        let val = ''
        if (type === 's') {
          const vText = cellEl.getElementsByTagNameNS('*', 'v')[0]?.textContent || ''
          const ssIdx = Number(vText)
          val = Number.isInteger(ssIdx) && ssIdx >= 0 && ssIdx < sharedStrings.length
            ? sharedStrings[ssIdx]
            : vText
        } else if (type === 'inlineStr') {
          const tNodes = cellEl.getElementsByTagNameNS('*', 't')
          for (let j = 0; j < tNodes.length; j++) val += tNodes[j].textContent || ''
        } else if (type === 'b') {
          val = cellEl.getElementsByTagNameNS('*', 'v')[0]?.textContent === '1' ? 'TRUE' : 'FALSE'
        } else {
          val = cellEl.getElementsByTagNameNS('*', 'v')[0]?.textContent || ''
        }
        rowArr[colIdx] = val
        if (colIdx + 1 > maxCols) maxCols = colIdx + 1
      }
      rows.push(rowArr)
    }

    const normalizedRows = rows.map(rowArr => {
      const out = new Array<string>(maxCols).fill('')
      for (let i = 0; i < maxCols; i++) {
        if (rowArr[i] !== undefined) out[i] = rowArr[i]
      }
      return out
    })

    return {name: spec.name, rows: normalizedRows, truncatedRows, truncatedCols}
  })

  return {kind: 'table', sheets}
}

function parsePptx(bytes: Uint8Array): ParsedOfflinePreview {
  const files: Unzipped = unzipSync(bytes, {
    filter: file => /^ppt\/slides\/slide\d+\.xml$/i.test(file.name),
  })
  const slideKeys = Object.keys(files).sort((a, b) => {
    const na = Number(/slide(\d+)\.xml$/i.exec(a)?.[1] || 0)
    const nb = Number(/slide(\d+)\.xml$/i.exec(b)?.[1] || 0)
    return na - nb
  })
  if (slideKeys.length === 0) {
    return {kind: 'unsupported', reason: '未找到幻灯片正文内容。'}
  }

  const slides: SlidePreview[] = []
  const plainChunks: string[] = []

  slideKeys.forEach((key, i) => {
    const doc = parseXml(files[key])
    const paragraphs = doc.getElementsByTagNameNS('*', 'p')
    const lines: string[] = []
    for (let j = 0; j < paragraphs.length; j++) {
      const tNodes = paragraphs[j].getElementsByTagNameNS('*', 't')
      let text = ''
      for (let k = 0; k < tNodes.length; k++) {
        text += tNodes[k].textContent || ''
      }
      const trimmed = text.trim()
      if (trimmed) lines.push(trimmed)
    }
    const title = lines.length > 0 ? lines[0] : undefined
    const bodyLines = lines.length > 1 ? lines.slice(1) : []
    slides.push({index: i + 1, title, lines: bodyLines})
    plainChunks.push(`# Slide ${i + 1}\n${lines.join('\n')}`)
  })

  return {kind: 'pptx', slides, plainText: plainChunks.join('\n\n')}
}

/** Fast zero-decompression ZIP Central Directory reader (handles large ZIPs in <1ms). */
function parseZipDirectory(bytes: Uint8Array): ParsedOfflinePreview {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength)
  // Find End of Central Directory (EOCD) signature 0x06054b50 from end (max comment = 65535)
  const minOffset = Math.max(0, bytes.length - 22 - 65535)
  let eocdOffset = -1
  for (let i = bytes.length - 22; i >= minOffset; i--) {
    if (view.getUint32(i, true) === 0x06054b50) {
      eocdOffset = i
      break
    }
  }
  if (eocdOffset < 0) {
    return {kind: 'unsupported', reason: '无法读取压缩包目录，请下载后查看。'}
  }

  const totalEntries = view.getUint16(eocdOffset + 10, true)
  const cdOffset = view.getUint32(eocdOffset + 16, true)
  const entries: ZipEntryPreview[] = []
  let totalUncompressed = 0
  let ptr = cdOffset

  for (let i = 0; i < totalEntries && ptr + 46 <= bytes.length; i++) {
    if (view.getUint32(ptr, true) !== 0x02014b50) break
    const flags = view.getUint16(ptr + 8, true)
    const uncompressedSize = view.getUint32(ptr + 24, true)
    const nameLen = view.getUint16(ptr + 28, true)
    const extraLen = view.getUint16(ptr + 30, true)
    const commentLen = view.getUint16(ptr + 32, true)
    const nameStart = ptr + 46
    const nameEnd = nameStart + nameLen
    if (nameEnd > bytes.length) break

    const nameBytes = bytes.subarray(nameStart, nameEnd)
    const isUtf8 = (flags & 0x0800) !== 0
    const path = isUtf8
      ? new TextDecoder('utf-8').decode(nameBytes)
      : decodeTextBytes(nameBytes).text

    totalUncompressed += uncompressedSize
    if (entries.length < MAX_ZIP_ENTRIES) {
      entries.push({
        path,
        size: uncompressedSize,
        isDir: path.endsWith('/'),
      })
    }
    ptr = nameEnd + extraLen + commentLen
  }

  entries.sort((a, b) => {
    if (a.isDir !== b.isDir) return a.isDir ? -1 : 1
    return a.path.localeCompare(b.path)
  })

  return {kind: 'zip', entries, totalEntries, totalUncompressed}
}

export async function parseOfflineFile(blob: Blob, name?: string, mime?: string): Promise<ParsedOfflinePreview> {
  const kind = detectPreviewKind(name, mime)

  if (kind === 'pdf') return {kind: 'pdf'}
  if (kind === 'image') return {kind: 'image'}
  if (kind === 'audio') return {kind: 'audio'}
  if (kind === 'video') return {kind: 'video'}
  if (kind === 'unsupported') {
    return {kind: 'unsupported', reason: '此文件格式暂不支持在线预览，请直接下载查看。'}
  }

  if (kind === 'text' || kind === 'json' || kind === 'markdown' || kind === 'csv' || kind === 'tsv') {
    const truncated = blob.size > MAX_TEXT_DECODE_BYTES
    const slice = truncated ? blob.slice(0, MAX_TEXT_DECODE_BYTES) : blob
    const bytes = new Uint8Array(await slice.arrayBuffer())
    const {text, encoding} = decodeTextBytes(bytes)

    if (kind === 'csv' || kind === 'tsv') {
      const sheet = parseDelimitedText(text, kind === 'tsv' ? '\t' : ',')
      return {kind: 'table', sheets: [sheet], encoding}
    }
    if (kind === 'markdown') {
      return {kind: 'markdown', text, truncated, encoding}
    }
    if (kind === 'json') {
      if (!truncated) {
        try {
          const pretty = JSON.stringify(JSON.parse(text), null, 2)
          return {kind: 'text', text: pretty, truncated: false, encoding, isJson: true}
        } catch {
          // Fall through to raw text if invalid JSON / JSONC
        }
      }
      return {kind: 'text', text, truncated, encoding, isJson: true}
    }
    return {kind: 'text', text, truncated, encoding}
  }

  if (kind === 'zip') {
    const bytes = new Uint8Array(await blob.arrayBuffer())
    return parseZipDirectory(bytes)
  }

  if (blob.size > MAX_OFFICE_PARSE_BYTES) {
    return {kind: 'unsupported', reason: '文件超过 30 MB 离线预览上限，请直接下载查看。'}
  }

  const bytes = new Uint8Array(await blob.arrayBuffer())
  const ext = getFileExtension(name)
  try {
    if (kind === 'docx') return parseDocx(bytes)
    if (kind === 'xlsx') return await parseSpreadsheet(bytes, ext)
    if (kind === 'pptx') return parsePptx(bytes)
  } catch {
    return {kind: 'unsupported', reason: '文件解析失败（可能已加密或损坏），请下载后查看。'}
  }

  return {kind: 'unsupported', reason: '此文件格式暂不支持离线预览，请直接下载查看。'}
}
