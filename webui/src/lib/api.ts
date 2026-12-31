import {getLocale, tr} from './i18n'

export type FieldType = 'text' | 'password' | 'number' | 'select' | 'boolean' | 'textarea'
export type FieldSource = 'environment' | 'runtime'

export interface Field {
  key: string
  label: string
  description: string
  group: string
  type: FieldType
  source: FieldSource
  options?: string[]
  min?: number
  max?: number
  required?: boolean
}

export interface Group {
  id: string
  label: string
  caption: string
  icon: string
}

export interface ConfigSnapshot {
  revision: string
  values: Record<string, unknown>
  secrets: Record<string, boolean>
  envOverridden?: string[]
  restartRequired: boolean
  runtimeAvailable: boolean
  telegramEnabled?: boolean
  mode?: string
  demo?: boolean
  startedAt: string
  templateDefaults?: Record<string, string>
  fields: Field[]
  groups: Group[]
}

// PATCH returns the values/revision only; GET additionally provides the form schema.
export type ConfigUpdate = Omit<ConfigSnapshot, 'fields' | 'groups'>

export class ApiError extends Error {
  code: string
  status: number
  detail?: string
  constructor(message: string, code = 'serverError', status = 500, public issues?: unknown, detail?: string) {
    super(message)
    this.code = code
    this.status = status
    this.detail = detail
  }
}

export async function request<T>(path: string, token: string, init?: RequestInit): Promise<T> {
  let response: Response
  try {
    response = await fetch(path, {
      ...init,
      headers: {
        'Content-Type': 'application/json',
        Authorization: `Bearer ${token}`,
        'Accept-Language': getLocale(),
        ...(init?.headers || {}),
      },
    })
  } catch {
    throw new ApiError(tr('无法连接服务，请检查网络。', 'Unable to connect to the server. Please check your network.'), 'networkError')
  }
  if (response.status === 401) throw new ApiError(tr('访问令牌不正确，请重试。', 'Invalid access token. Please try again.'), 'unauthorized', 401)
  let body: any = {}
  try { body = await response.json() } catch { /* ignore */ }
  const detail = typeof body?.detail === 'string' && body.detail.trim() ? body.detail.trim() : undefined
  if (!response.ok) throw new ApiError(body?.error === 'demoReadOnly' ? tr('演示模式下此功能只读，不会调用真实服务。', 'Read-only in demo mode; real services will not be called.') : body?.error || 'serverError', body?.error || 'serverError', response.status, body?.issues, detail)
  return body as T
}

export const api = {
  emojiCapability: (token: string, signal?: AbortSignal) => request<EmojiCapabilityStatus>('/api/telegram/emoji-capability', token, {signal}),
  probeEmojiCapability: (token: string) => request<EmojiCapabilityStatus>('/api/telegram/emoji-capability', token, {method:'POST',body:JSON.stringify({confirm:true})}),
  getConfig: (token: string) => request<ConfigSnapshot>('/api/config', token),
  patchConfig: (token: string, source: FieldSource, revision: string, values: Record<string, unknown>) =>
    request<ConfigUpdate>('/api/config', token, {method: 'PATCH', body: JSON.stringify({source, revision, values})}),
  mcpSettings: (token: string) => request<McpMetadata>('/api/mcp/settings', token),
  mcpUpdate: (token: string, body: Record<string, unknown>) =>
    request<McpMetadata>('/api/mcp/settings', token, {method: 'PATCH', body: JSON.stringify(body)}),
  mcpToken: (token: string, body: Record<string, unknown>) =>
    request<McpTokenResult>('/api/mcp/token', token, {method: 'POST', body: JSON.stringify(body)}),
  aiModels: (token: string, body: Record<string, unknown>) =>
    request<AiModelsResult>('/api/ai/models', token, {method: 'POST', body: JSON.stringify(body)}),
  aiTest: (token: string, body: Record<string, unknown>) =>
    request<AiTestResult>('/api/ai/test', token, {method: 'POST', body: JSON.stringify(body)}),
}

export interface EmojiCapabilityStatus {
  available: boolean
  enabled: boolean
  mode: 'auto' | 'compatible' | 'enhanced'
  effective: boolean
  state: 'unknown' | 'supported' | 'unsupported'
  reason: 'notChecked' | 'confirmed' | 'buttonConfirmed' | 'buttonMissing' | 'missingEntities' | 'rejected' | 'requestFailed' | 'expired'
  checkedAt: number | null
  expiresAt: number | null
  probing: boolean
  retryAfter: number
  lastProbeFailed: boolean
}

export interface McpMetadata {
  envOverridden?: string[]
  enabled: boolean
  endpoint: string
  scriptPath: string
  revision: string
  writeConfigured: boolean
  readConfigured: boolean
  available: boolean
}

export interface McpTokenResult extends McpMetadata {
  role: 'read' | 'write'
  token: string
}

export interface AiModelsResult {
  models: string[]
  elapsedMs: number
}

export interface AiTestResult {
  ok: boolean
  model: string
  elapsedMs: number
  reply: string
  emptyReply: boolean
}
