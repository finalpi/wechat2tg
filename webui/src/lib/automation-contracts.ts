export interface AutomationScope {
  source: 'wechat' | 'telegram'
  accountId: string
  groupId: string
  topicId?: string
}

export const permissions = ['reply', 'send', 'solitaire.join', 'solitaire.create', 'state'] as const
export type Permission = (typeof permissions)[number]

export interface AutomationEvent extends AutomationScope {
  id: string
  type: 'message.received' | 'solitaire.received'
  text: string
  sender: {id: string; name: string}
  timestamp: number
  self: boolean
  solitaire?: {id?: string; title: string; messageId: string; entryCount?: number}
}

export interface RuleInput {
  name: string
  scriptId: string
  enabled: boolean
  mode: 'preview' | 'live'
  scopes: AutomationScope[]
  targets: AutomationScope[]
  permissions: Permission[]
  trigger: 'message.received' | 'solitaire.received' | 'all'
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
}

export interface ScriptVersion {version: number; source: string; createdAt: number}
export interface AutomationScript {id: string; name: string; draft: string; versions: ScriptVersion[]}
export interface AutomationAction {
  kind: 'reply' | 'send' | 'solitaire.join' | 'solitaire.create'
  text?: string
  target?: AutomationScope
  solitaireId?: string
  title?: string
  entry?: string
  tail?: string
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
