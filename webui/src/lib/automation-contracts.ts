export interface AutomationScope {
  source: 'wechat' | 'telegram'
  accountId: string
  groupId: string
  topicId?: string
  name?: string
  kind?: 'group' | 'contact'
}

export const permissions = ['reply', 'send', 'solitaire.join', 'solitaire.create', 'state', 'webhook'] as const
export type Permission = (typeof permissions)[number]

export interface AutomationWebhookConfig {
  id: string
  secret: string
}

export interface AutomationWebhookPayload {
  id: string
  method: string
  headers: Record<string, string>
  query: Record<string, string>
  body: unknown
  rawBody: string
}

export interface AutomationEvent {
  id: string
  source: 'wechat' | 'telegram' | 'webhook'
  accountId: string
  groupId: string
  topicId?: string
  type: 'message.received' | 'solitaire.received' | 'webhook.received'
  text: string
  sender: {id: string; name: string}
  timestamp: number
  self: boolean
  solitaire?: {id?: string; title: string; messageId: string; entryCount?: number}
  webhook?: AutomationWebhookPayload
}

export interface RuleInput {
  name: string
  scriptId: string
  enabled: boolean
  mode: 'preview' | 'live'
  scopes: AutomationScope[]
  targets: AutomationScope[]
  permissions: Permission[]
  trigger: 'message.received' | 'solitaire.received' | 'webhook.received' | 'all'
  keyword: string
  senders: string[]
  params: Record<string, unknown>
  cooldownSeconds: number
  maxActionsPerDay: number
}

export type AutomationRule = RuleInput & {
  id: string
  version: number
  failures: number
  lastRun?: number
  daily?: {day: string; count: number}
  webhook?: AutomationWebhookConfig
}

export interface ScriptVersion {version: number; source: string; createdAt: number}
export interface AutomationScript {id: string; name: string; draft: string; versions: ScriptVersion[]}
export interface AutomationAction {
  kind: 'reply' | 'send' | 'solitaire.join' | 'solitaire.create' | 'webhook.post'
  text?: string
  target?: AutomationScope
  solitaireId?: string
  title?: string
  entry?: string
  tail?: string
  url?: string
  body?: unknown
  headers?: Record<string, string>
}
export interface AutomationRun {
  id: string
  ruleId: string
  ruleName: string
  time: number
  mode: 'preview' | 'live'
  status: 'preview' | 'success' | 'skipped' | 'failed' | 'unknown'
  event: AutomationEvent
  actions: AutomationAction[]
  logs: string[]
  error?: string
}
export interface AutomationScopeIssue {
  path: ['scopes' | 'targets', number, 'accountId' | 'groupId']
  code: 'required'
}
