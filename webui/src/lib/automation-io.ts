import type {
  AutomationAction,
  AutomationEvent,
  AutomationScope,
} from '@/lib/automation-contracts'

export type WebhookRequestMode = 'json' | 'query' | 'text'
export type WebhookAuthMode = 'bearer' | 'header' | 'query'

export interface KvEntry {
  id: string
  key: string
  value: string
}

export interface InferredInputField {
  name: string
  sources: Array<'body' | 'query'>
  sample: string
  /** True when the field is a secondary fallback alias in an `a || b` chain. */
  isAlias: boolean
}

export interface ScriptIoContract {
  inputs: InferredInputField[]
  acceptsPlainText: boolean
  paramKeys: string[]
  actions: Array<'send' | 'reply' | 'solitaire.join' | 'solitaire.create' | 'webhook.post' | 'state'>
  returnKeys: string[]
}

export interface DryRunResult {
  ok: boolean
  matched: boolean
  mode?: string
  dryRun?: boolean
  actions: AutomationAction[]
  logs: string[]
  response?: unknown
  state?: Record<string, unknown>
  error?: string
  raw: unknown
}

const JS_IGNORED_PROPS = new Set([
  'length',
  'trim',
  'trimStart',
  'trimEnd',
  'toString',
  'valueOf',
  'toLowerCase',
  'toUpperCase',
  'slice',
  'substring',
  'substr',
  'split',
  'replace',
  'replaceAll',
  'match',
  'matchAll',
  'search',
  'includes',
  'startsWith',
  'endsWith',
  'indexOf',
  'lastIndexOf',
  'padStart',
  'padEnd',
  'repeat',
  'charAt',
  'charCodeAt',
  'concat',
  'join',
  'map',
  'filter',
  'reduce',
  'forEach',
  'find',
  'some',
  'every',
  'push',
  'pop',
  'shift',
  'unshift',
  'sort',
  'reverse',
  'flat',
  'flatMap',
  'keys',
  'values',
  'entries',
  'hasOwnProperty',
  'constructor',
  'prototype',
  '__proto__',
  'then',
  'catch',
  'finally',
])

const IDENT = '[A-Za-z_$][A-Za-z0-9_$]*'

/**
 * Removes JS comments while preserving string/template literals so comment examples
 * do not pollute static field extraction.
 */
export function stripJsComments(source: string): string {
  let out = ''
  let i = 0
  let quote: '' | "'" | '"' | '`' = ''
  while (i < source.length) {
    const ch = source[i]
    const next = source[i + 1] || ''
    if (quote) {
      out += ch
      if (ch === '\\' && i + 1 < source.length) {
        out += next
        i += 2
        continue
      }
      if (ch === quote) quote = ''
      i += 1
      continue
    }
    if (ch === "'" || ch === '"' || ch === '`') {
      quote = ch
      out += ch
      i += 1
      continue
    }
    if (ch === '/' && next === '/') {
      i += 2
      while (i < source.length && source[i] !== '\n') i += 1
      continue
    }
    if (ch === '/' && next === '*') {
      i += 2
      while (i < source.length && !(source[i] === '*' && source[i + 1] === '/')) {
        if (source[i] === '\n') out += '\n'
        i += 1
      }
      i += 2
      continue
    }
    out += ch
    i += 1
  }
  return out
}

export function genericSampleValue(fieldName: string): string {
  const lower = fieldName.toLowerCase()
  if (lower === 'title' || lower === 'subject' || lower === 'heading') return 'System Alert'
  if (lower === 'text' || lower === 'message' || lower === 'content' || lower === 'msg') {
    return 'Hello from Webhook'
  }
  if (lower === 'body' || lower === 'description' || lower === 'detail' || lower === 'summary') {
    return 'Event details'
  }
  if (lower.includes('url') || lower.includes('link')) return 'https://example.com'
  if (lower === 'status' || lower === 'state' || lower === 'level' || lower === 'severity') {
    return 'info'
  }
  if (lower === 'count' || lower === 'num' || lower === 'amount' || lower === 'port') return '1'
  if (lower === 'enabled' || lower === 'active' || lower === 'urgent') return 'true'
  if (lower === 'id' || lower.endsWith('id')) return 'item-001'
  return `sample_${fieldName}`
}

function escapeRegExp(s: string): string {
  return s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
}

function addFieldUsage(
  map: Map<string, {sources: Set<'body' | 'query'>; isAlias: boolean}>,
  name: string,
  src: 'body' | 'query',
  isAlias: boolean,
) {
  if (!name || JS_IGNORED_PROPS.has(name) || name.length > 64) return
  const existing = map.get(name)
  if (existing) {
    existing.sources.add(src)
    if (!isAlias) existing.isAlias = false
  } else {
    map.set(name, {sources: new Set([src]), isAlias})
  }
}

function extractDestructuredKeys(
  block: string,
  src: 'body' | 'query',
  map: Map<string, {sources: Set<'body' | 'query'>; isAlias: boolean}>,
) {
  for (const part of block.split(',')) {
    const cleaned = part.trim()
    if (!cleaned || cleaned.startsWith('...')) continue
    const keyPart = cleaned.split(/[=:]/)[0]?.trim() || ''
    if (/^[A-Za-z_$][A-Za-z0-9_$]*$/.test(keyPart)) {
      addFieldUsage(map, keyPart, src, false)
    }
  }
}

function collectPropertyReads(
  code: string,
  rootExpr: string,
  src: 'body' | 'query',
  map: Map<string, {sources: Set<'body' | 'query'>; isAlias: boolean}>,
) {
  // Match property reads: `root.foo`, `root?.foo`, `root['foo']`, `root?.["foo"]`
  const re = new RegExp(
    `(?:^|[^A-Za-z0-9_$.])${rootExpr}(?:\\?\\.|\\.)(${IDENT})|(?:^|[^A-Za-z0-9_$.])${rootExpr}(?:\\?\\.)?\\[\\s*(['"])([^'"\\]]+)\\2\\s*\\]`,
    'g',
  )
  let m: RegExpExecArray | null
  while ((m = re.exec(code)) !== null) {
    const key = m[1] || m[3] || ''
    if (!key) continue
    // Check if immediately preceded by `||` / `??` (including `|| (` or inside a fallback ternary branch)
    const lineStart = Math.max(code.lastIndexOf('\n', m.index), code.lastIndexOf(';', m.index)) + 1
    const stmtBefore = code.slice(lineStart, m.index + 1)
    const isFallbackInChain =
      /(?:\|\||\?\?)\s*\(?\s*$/.test(stmtBefore) ||
      /(?:\|\||\?\?)\s*\([^?:;\n]*\?[^:;\n]*$/.test(stmtBefore)
    addFieldUsage(map, key, src, isFallbackInChain)
  }
}

function extractReturnObjectKeys(code: string): string[] {
  const keys = new Set<string>()
  const re = /\breturn\s*\{([^;{}]{1,400})\}/g
  let m: RegExpExecArray | null
  while ((m = re.exec(code)) !== null) {
    const inside = m[1]
    // Extract top-level property names from `{ ok: true, reason: 'x', sent }`
    const keyRe = /(?:^|,)\s*(?:['"]([A-Za-z0-9_$-]+)['"]|([A-Za-z_$][A-Za-z0-9_$]*))\s*(?=:|\s*(?:,|$))/g
    let km: RegExpExecArray | null
    while ((km = keyRe.exec(inside)) !== null) {
      const k = km[1] || km[2]
      if (k && k.length <= 40) keys.add(k)
    }
  }
  return [...keys]
}

/**
 * Statically analyzes an automation handler script to infer structured inputs,
 * params keys, planned action types, and webhook JSON return fields.
 */
export function analyzeScriptIo(source: string, trigger: string): ScriptIoContract {
  const code = stripJsComments(source || '')
  const fieldMap = new Map<string, {sources: Set<'body' | 'query'>; isAlias: boolean}>()

  // 1. Collect aliases for `event.webhook.body` and `event.webhook.query`
  const bodyAliases = new Set<string>()
  const queryAliases = new Set<string>()

  const bodyAliasRe = new RegExp(
    `\\b(?:const|let|var)\\s+(${IDENT})\\s*=\\s*[^;\\n]*?event(?:\\?\\.)?\\.webhook(?:\\?\\.)?\\.body\\b`,
    'g',
  )
  let m: RegExpExecArray | null
  while ((m = bodyAliasRe.exec(code)) !== null) {
    // Only treat as direct body alias if not immediately accessing a sub-property (e.g. `const x = event.webhook.body.foo`)
    const tail = code.slice(m.index + m[0].length, m.index + m[0].length + 4)
    if (!/^(?:\?\.|\.|\[)/.test(tail)) {
      bodyAliases.add(m[1])
    }
  }

  const queryAliasRe = new RegExp(
    `\\b(?:const|let|var)\\s+(${IDENT})\\s*=\\s*[^;\\n]*?event(?:\\?\\.)?\\.webhook(?:\\?\\.)?\\.query\\b`,
    'g',
  )
  while ((m = queryAliasRe.exec(code)) !== null) {
    const tail = code.slice(m.index + m[0].length, m.index + m[0].length + 4)
    if (!/^(?:\?\.|\.|\[)/.test(tail)) {
      queryAliases.add(m[1])
    }
  }

  // Also handle `const wh = event.webhook` -> `wh.body` / `wh.query`
  const whAliases = new Set<string>()
  const whAliasRe = new RegExp(
    `\\b(?:const|let|var)\\s+(${IDENT})\\s*=\\s*event(?:\\?\\.)?\\.webhook\\b`,
    'g',
  )
  while ((m = whAliasRe.exec(code)) !== null) {
    const tail = code.slice(m.index + m[0].length, m.index + m[0].length + 4)
    if (!/^(?:\?\.|\.|\[)/.test(tail)) {
      whAliases.add(m[1])
    }
  }

  // Destructuring: `const { a, b } = event.webhook.body` or `= b`
  const destructBodyRe = /\{\s*([^{};]+)\s*\}\s*=\s*(?:[^;\n]*?event(?:\?\.)?\.webhook(?:\?\.)?\.body)\b/g
  while ((m = destructBodyRe.exec(code)) !== null) {
    extractDestructuredKeys(m[1], 'body', fieldMap)
  }
  const destructQueryRe = /\{\s*([^{};]+)\s*\}\s*=\s*(?:[^;\n]*?event(?:\?\.)?\.webhook(?:\?\.)?\.query)\b/g
  while ((m = destructQueryRe.exec(code)) !== null) {
    extractDestructuredKeys(m[1], 'query', fieldMap)
  }

  // Collect direct reads on `event.webhook.body` & `event.webhook.query`
  collectPropertyReads(code, 'event(?:\\?\\.)?\\.webhook(?:\\?\\.)?\\.body', 'body', fieldMap)
  collectPropertyReads(code, 'event(?:\\?\\.)?\\.webhook(?:\\?\\.)?\\.query', 'query', fieldMap)

  for (const wh of whAliases) {
    const esc = escapeRegExp(wh)
    collectPropertyReads(code, `${esc}(?:\\?\\.)?\\.body`, 'body', fieldMap)
    collectPropertyReads(code, `${esc}(?:\\?\\.)?\\.query`, 'query', fieldMap)
    // `const b = wh.body`
    const subBodyRe = new RegExp(`\\b(?:const|let|var)\\s+(${IDENT})\\s*=\\s*[^;\\n]*?${esc}(?:\\?\\.)?\\.body\\b`, 'g')
    while ((m = subBodyRe.exec(code)) !== null) {
      const tail = code.slice(m.index + m[0].length, m.index + m[0].length + 4)
      if (!/^(?:\?\.|\.|\[)/.test(tail)) bodyAliases.add(m[1])
    }
    const subQueryRe = new RegExp(`\\b(?:const|let|var)\\s+(${IDENT})\\s*=\\s*[^;\\n]*?${esc}(?:\\?\\.)?\\.query\\b`, 'g')
    while ((m = subQueryRe.exec(code)) !== null) {
      const tail = code.slice(m.index + m[0].length, m.index + m[0].length + 4)
      if (!/^(?:\?\.|\.|\[)/.test(tail)) queryAliases.add(m[1])
    }
  }

  for (const alias of bodyAliases) {
    const esc = escapeRegExp(alias)
    collectPropertyReads(code, esc, 'body', fieldMap)
    const dRe = new RegExp(`\\{\\s*([^{};]+)\\s*\\}\\s*=\\s*${esc}\\b`, 'g')
    while ((m = dRe.exec(code)) !== null) extractDestructuredKeys(m[1], 'body', fieldMap)
  }
  for (const alias of queryAliases) {
    const esc = escapeRegExp(alias)
    collectPropertyReads(code, esc, 'query', fieldMap)
    const dRe = new RegExp(`\\{\\s*([^{};]+)\\s*\\}\\s*=\\s*${esc}\\b`, 'g')
    while ((m = dRe.exec(code)) !== null) extractDestructuredKeys(m[1], 'query', fieldMap)
  }

  const acceptsPlainText =
    /typeof\s+(?:event(?:\?\.)?\.webhook(?:\?\.)?\.body|[A-Za-z_$][A-Za-z0-9_$]*)\s*===?\s*['"]string['"]/.test(code) ||
    /\.rawBody\b/.test(code)

  // 2. Collect `params.*` keys
  const paramKeys = new Set<string>()
  const paramRe = /\bparams(?:\?\.|\.)([A-Za-z_$][A-Za-z0-9_$]*)|\bparams(?:\?\.)?\[\s*(['"])([^'"\]]+)\2\s*\]/g
  while ((m = paramRe.exec(code)) !== null) {
    const k = m[1] || m[3]
    if (k && !JS_IGNORED_PROPS.has(k)) paramKeys.add(k)
  }

  // 3. Collect output actions
  const actions: ScriptIoContract['actions'] = []
  if (/\bapi\.send(?:Text)?\s*\(/.test(code)) actions.push('send')
  if (trigger !== 'webhook.received' && /\bapi\.reply(?:Text)?\s*\(/.test(code)) actions.push('reply')
  if (/\bapi\.solitaire\.join\s*\(/.test(code)) actions.push('solitaire.join')
  if (/\bapi\.solitaire\.create\s*\(/.test(code)) actions.push('solitaire.create')
  if (/\bapi\.webhook\.post\s*\(/.test(code)) actions.push('webhook.post')
  if (/\bapi\.state\.(?:get|set)\s*\(/.test(code)) actions.push('state')

  // 4. Collect return JSON keys
  const returnKeys = extractReturnObjectKeys(code)

  const inputs: InferredInputField[] = [...fieldMap.entries()].map(([name, meta]) => ({
    name,
    sources: [...meta.sources],
    sample: genericSampleValue(name),
    isAlias: meta.isAlias,
  }))

  // If every single field was marked alias (edge case), promote the first one to primary
  if (inputs.length > 0 && inputs.every(f => f.isAlias)) {
    inputs[0].isAlias = false
  }

  return {
    inputs,
    acceptsPlainText,
    paramKeys: [...paramKeys],
    actions,
    returnKeys,
  }
}

/**
 * Selects the default key-value rows for a Webhook rule from its inferred I/O contract.
 */
export function defaultFieldsForContract(
  contract: ScriptIoContract,
  mode: WebhookRequestMode = 'json',
): KvEntry[] {
  const sourceFilter: 'body' | 'query' = mode === 'query' ? 'query' : 'body'
  const matching = contract.inputs.filter(f => !f.isAlias && f.sources.includes(sourceFilter))
  const chosen = matching.length > 0
    ? matching
    : contract.inputs.filter(f => !f.isAlias)

  if (chosen.length === 0) {
    return [{id: 'f-0', key: 'text', value: 'Hello from Webhook'}]
  }
  return chosen.slice(0, 8).map((f, idx) => ({
    id: `f-${idx}`,
    key: f.name,
    value: f.sample,
  }))
}

export function coerceFieldValue(raw: string): unknown {
  const trimmed = raw.trim()
  if (trimmed === 'true') return true
  if (trimmed === 'false') return false
  if (trimmed === 'null') return null
  if (/^-?\d+(?:\.\d+)?$/.test(trimmed) && !/^0\d+/.test(trimmed)) {
    const n = Number(trimmed)
    if (Number.isSafeInteger(n) || !Number.isNaN(n)) return n
  }
  if ((trimmed.startsWith('{') && trimmed.endsWith('}')) || (trimmed.startsWith('[') && trimmed.endsWith(']'))) {
    try {
      return JSON.parse(trimmed)
    } catch {
      return raw
    }
  }
  return raw
}

export function kvToObject(entries: KvEntry[], coerce = false): Record<string, unknown> {
  const obj: Record<string, unknown> = {}
  for (const row of entries) {
    const k = row.key.trim()
    if (!k) continue
    obj[k] = coerce ? coerceFieldValue(row.value) : row.value
  }
  return obj
}

export function objectToKv(obj: Record<string, unknown>): KvEntry[] {
  return Object.entries(obj).map(([key, val], idx) => ({
    id: `kv-${idx}-${key}`,
    key,
    value: typeof val === 'string' ? val : JSON.stringify(val),
  }))
}

function shellSingleQuote(value: string): string {
  return `'${value.replace(/'/g, `'\\''`)}'`
}

export function maskSecretValue(secret: string): string {
  if (!secret) return ''
  if (secret.length <= 10) return '••••••••'
  return `${secret.slice(0, 6)}••••••${secret.slice(-4)}`
}

export interface WebhookSnippetOptions {
  baseUrl: string
  secret: string
  mode: WebhookRequestMode
  authMode: WebhookAuthMode
  fields: KvEntry[]
  plainText?: string
  rawJson?: string
  maskSecret?: boolean
}

export interface WebhookSnippetResult {
  method: 'POST' | 'GET'
  url: string
  curl: string
  query: Record<string, string>
  body: unknown
  rawBody: string
  headers: Record<string, string>
}

export function buildWebhookSnippet(opts: WebhookSnippetOptions): WebhookSnippetResult {
  const shownSecret = opts.maskSecret ? maskSecretValue(opts.secret) : opts.secret
  const method: 'POST' | 'GET' = opts.mode === 'query' ? 'GET' : 'POST'
  const queryParams = new URLSearchParams()
  const cleanQuery: Record<string, string> = {}

  if (opts.mode === 'query') {
    for (const row of opts.fields) {
      const k = row.key.trim()
      if (!k) continue
      queryParams.set(k, row.value)
      cleanQuery[k] = row.value
    }
  }
  if (opts.authMode === 'query' && shownSecret) {
    queryParams.set('secret', shownSecret)
  }

  const qs = queryParams.toString()
  const url = qs ? `${opts.baseUrl}?${qs}` : opts.baseUrl

  const lines: string[] = [`curl -X ${method} "${url}"`]
  if (opts.authMode === 'bearer' && shownSecret) {
    lines.push(`  -H "Authorization: Bearer ${shownSecret}"`)
  } else if (opts.authMode === 'header' && shownSecret) {
    lines.push(`  -H "X-Webhook-Secret: ${shownSecret}"`)
  }

  let body: unknown = {}
  let rawBody = ''
  const headers: Record<string, string> = {}

  if (opts.mode === 'json') {
    headers['content-type'] = 'application/json'
    if (opts.rawJson !== undefined) {
      rawBody = opts.rawJson.trim() || '{}'
      try {
        body = JSON.parse(rawBody)
      } catch {
        body = rawBody
      }
    } else {
      const obj = kvToObject(opts.fields, false)
      body = obj
      rawBody = JSON.stringify(obj)
    }
    lines.push(`  -H "Content-Type: application/json"`)
    lines.push(`  -d ${shellSingleQuote(rawBody)}`)
  } else if (opts.mode === 'text') {
    headers['content-type'] = 'text/plain; charset=utf-8'
    rawBody = opts.plainText ?? ''
    body = rawBody
    lines.push(`  -H "Content-Type: text/plain"`)
    lines.push(`  --data-raw ${shellSingleQuote(rawBody)}`)
  }

  return {
    method,
    url,
    curl: lines.join(' \\\n'),
    query: cleanQuery,
    body,
    rawBody,
    headers,
  }
}

/**
 * Generates a smart default curl command for a Webhook rule card based on
 * the fields actually referenced by the linked script.
 */
export function buildSmartWebhookCurl(
  baseUrl: string,
  secret: string,
  scriptSource: string,
  maskSecret = false,
): string {
  const contract = analyzeScriptIo(scriptSource, 'webhook.received')
  const hasBody = contract.inputs.some(f => !f.isAlias && f.sources.includes('body'))
  const hasQueryOnly = !hasBody && contract.inputs.some(f => !f.isAlias && f.sources.includes('query'))
  const mode: WebhookRequestMode = hasQueryOnly ? 'query' : 'json'
  const fields = defaultFieldsForContract(contract, mode)
  return buildWebhookSnippet({
    baseUrl,
    secret,
    mode,
    authMode: 'bearer',
    fields,
    maskSecret,
  }).curl
}

export function buildStructuredWebhookEvent(opts: {
  webhookId?: string
  method: 'POST' | 'GET'
  query: Record<string, string>
  body: unknown
  rawBody: string
  headers: Record<string, string>
}): AutomationEvent {
  let text = ''
  if (typeof opts.body === 'string') {
    text = opts.body
  } else if (opts.body && typeof opts.body === 'object' && !Array.isArray(opts.body)) {
    const rec = opts.body as Record<string, unknown>
    const pick = rec.text ?? rec.content ?? rec.message ?? rec.title
    text = typeof pick === 'string' ? pick : opts.rawBody.slice(0, 240)
  } else {
    text = opts.rawBody.slice(0, 240)
  }
  const wid = opts.webhookId || 'test'
  return {
    id: `test-webhook-${Date.now()}`,
    source: 'webhook',
    accountId: 'webhook',
    groupId: wid,
    type: 'webhook.received',
    text,
    sender: {id: 'webhook', name: 'Webhook'},
    timestamp: Date.now(),
    self: false,
    webhook: {
      id: wid,
      method: opts.method,
      headers: opts.headers,
      query: opts.query,
      body: opts.body,
      rawBody: opts.rawBody,
    },
  }
}

export function buildStructuredMessageEvent(opts: {
  trigger: 'message.received' | 'solitaire.received' | 'all'
  scope: AutomationScope
  senderName: string
  text: string
  solitaireTitle?: string
}): AutomationEvent {
  const isSol = opts.trigger === 'solitaire.received'
  return {
    id: `test-msg-${Date.now()}`,
    source: opts.scope.source,
    accountId: opts.scope.accountId,
    groupId: opts.scope.groupId,
    ...(opts.scope.topicId ? {topicId: opts.scope.topicId} : {}),
    type: isSol ? 'solitaire.received' : 'message.received',
    text: opts.text,
    sender: {id: 'tester_01', name: opts.senderName || 'Test User'},
    timestamp: Date.now(),
    self: false,
    ...(isSol
      ? {
          solitaire: {
            id: 'round-test-1',
            title: opts.solitaireTitle || opts.text.split('\n')[0] || 'Group Note',
            messageId: '90001',
            entryCount: 2,
          },
        }
      : {}),
  }
}

export function parseDryRunResult(raw: unknown): DryRunResult {
  if (!raw || typeof raw !== 'object') {
    return {
      ok: false,
      matched: false,
      actions: [],
      logs: [],
      error: String(raw ?? 'Invalid response'),
      raw,
    }
  }
  const r = raw as Record<string, unknown>
  return {
    ok: Boolean(r.ok),
    matched: Boolean(r.matched),
    mode: typeof r.mode === 'string' ? r.mode : undefined,
    dryRun: typeof r.dryRun === 'boolean' ? r.dryRun : undefined,
    actions: Array.isArray(r.actions) ? (r.actions as AutomationAction[]) : [],
    logs: Array.isArray(r.logs) ? r.logs.map(String) : [],
    response: r.response,
    state: r.state && typeof r.state === 'object' && !Array.isArray(r.state)
      ? (r.state as Record<string, unknown>)
      : undefined,
    error: typeof r.error === 'string' ? r.error : undefined,
    raw,
  }
}
