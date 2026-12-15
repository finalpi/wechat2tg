import {useEffect, useState} from 'react'
import {Check, ChevronRight, Copy, ExternalLink, Menu, RefreshCw} from 'lucide-react'
import {Button} from '@/components/ui/button'
import {Badge} from '@/components/ui/badge'
import {Dialog, DialogTrigger, DialogContent, DialogHeader, DialogTitle, DialogDescription} from '@/components/ui/dialog'
import {Collapsible, CollapsibleContent, CollapsibleTrigger} from '@/components/ui/collapsible'
import {messagesApi, type Contact, type OfficialMenuButton, type OfficialMenuResult} from '@/lib/messages-api'
import {createRefreshQueue, type MessageEventHub} from '@/lib/message-events'

const tagLabels = {
  miniapp: '小程序',
  wechat: '微信链接',
  event: '微信菜单',
  unknown: '菜单项',
} as const

function hasUnsafeUrlChars(value: string) {
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i)
    if (code <= 0x20 || code === 0x5c || code === 0x7f) return true
  }
  return false
}

function safeHref(value?: string) {
  if (!value || hasUnsafeUrlChars(value)) return undefined
  try {
    const url = new URL(value)
    if (!['https:', 'http:'].includes(url.protocol) || url.username || url.password) return undefined
    return value
  } catch {
    return undefined
  }
}

function MenuItems({
  buttons,
  copiedKey,
  onCopy,
}: {
  buttons: OfficialMenuButton[]
  copiedKey: string
  onCopy: (key: string, value: string, label: string) => void
}) {
  return (
    <div className="flex flex-col gap-2">
      {buttons.map((button, index) => {
        const itemKey = `${button.name}-${index}`
        if (button.kind === 'group') {
          return (
            <Collapsible key={itemKey}>
              <CollapsibleTrigger asChild>
                <Button variant="outline" className="group w-full justify-between rounded-xl">
                  <span className="truncate">{button.name}</span>
                  <ChevronRight data-icon="inline-end" className="transition-transform group-data-[state=open]:rotate-90" />
                </Button>
              </CollapsibleTrigger>
              <CollapsibleContent className="pl-3 pt-2">
                <MenuItems buttons={button.children || []} copiedKey={copiedKey} onCopy={onCopy} />
              </CollapsibleContent>
            </Collapsible>
          )
        }

        const url = safeHref(button.url)
        const copyVal = url || button.copyText?.trim() || button.name
        const isCopied = copiedKey === itemKey
        const tag = button.kind === 'unsupported' ? tagLabels[button.reason ?? 'unknown'] : undefined

        if (url) {
          return (
            <div key={itemKey} className="flex items-center gap-1.5">
              <Button variant="outline" asChild className="h-auto min-h-10 min-w-0 flex-1 justify-between whitespace-normal rounded-xl">
                <a href={url} target="_blank" rel="noopener noreferrer" referrerPolicy="no-referrer">
                  <span className="flex min-w-0 items-center gap-2">
                    <span className="truncate">{button.name}</span>
                    {tag && <Badge variant="secondary">{tag}</Badge>}
                  </span>
                  <ExternalLink data-icon="inline-end" />
                </a>
              </Button>
              <Button
                type="button"
                variant="outline"
                size="icon"
                className="size-10 shrink-0 rounded-xl"
                aria-label={`复制 ${button.name} 链接`}
                title="复制链接"
                onClick={() => onCopy(itemKey, url, '链接')}
              >
                {isCopied ? <Check /> : <Copy />}
              </Button>
            </div>
          )
        }

        return (
          <Button
            key={itemKey}
            type="button"
            variant="outline"
            className="h-auto min-h-10 w-full justify-between whitespace-normal rounded-xl"
            onClick={() => onCopy(itemKey, copyVal, button.copyText && button.copyText !== button.name ? '内容' : '名称')}
          >
            <span className="flex min-w-0 items-center gap-2 text-left">
              <span className="truncate">{button.name}</span>
              {tag && <Badge variant="outline">{tag}</Badge>}
            </span>
            <span className="flex shrink-0 items-center gap-1 text-xs text-muted-foreground">
              {isCopied ? <Check /> : <Copy />}
              <span>{isCopied ? '已复制' : '复制'}</span>
            </span>
          </Button>
        )
      })}
    </div>
  )
}

export function OfficialAccountMenu({
  token,
  contact,
  events,
  onAuthError,
}: {
  token: string
  contact: Contact
  events: MessageEventHub
  onAuthError: (error: unknown) => void
}) {
  const [result, setResult] = useState<OfficialMenuResult | null>(null)
  const [failed, setFailed] = useState(false)
  const [reloading, setReloading] = useState(false)
  const [copiedKey, setCopiedKey] = useState('')
  const [toastText, setToastText] = useState('')

  useEffect(() => {
    setResult(null)
    setFailed(false)
    setCopiedKey('')
    setToastText('')
    if (contact.kind === 'group') return
    const controller = new AbortController()
    const queue = createRefreshQueue(
      async () => {
        const next = await messagesApi.officialMenu(token, contact.wxId, controller.signal)
        if (!controller.signal.aborted) {
          setResult(next)
          setFailed(false)
        }
      },
      error => {
        if (!controller.signal.aborted) {
          setFailed(true)
          onAuthError(error)
        }
      },
    )
    const unsubscribe = events.subscribe(event => {
      if (event.event === 'ready' || event.data.type === 'contacts') queue.schedule()
    })
    queue.flush()
    return () => {
      controller.abort()
      queue.dispose()
      unsubscribe()
    }
  }, [token, contact.wxId, contact.kind, events, onAuthError])

  const copyValue = (key: string, value: string, label: string) => {
    void navigator.clipboard?.writeText(value).then(() => {
      setCopiedKey(key)
      setToastText(`已复制${label}：${value.length > 36 ? `${value.slice(0, 36)}…` : value}`)
      window.setTimeout(() => {
        setCopiedKey(prev => (prev === key ? '' : prev))
        setToastText('')
      }, 2200)
    })
  }

  const manualReload = async () => {
    if (reloading) return
    setReloading(true)
    try {
      const next = await messagesApi.officialMenu(token, contact.wxId)
      setResult(next)
      setFailed(false)
    } catch (error) {
      setFailed(true)
      onAuthError(error)
    } finally {
      setReloading(false)
    }
  }

  const known = contact.category === 'official' || contact.category === 'service'
  if (!result?.available || !result.menu?.buttons.length) {
    if (!known || result?.available || result?.reason === 'notOfficial') return null
    let statusText = '正在加载菜单…'
    if (failed) statusText = '菜单加载失败'
    else if (result?.reason === 'notSynced') statusText = '暂未获取到公众号菜单'
    return (
      <div className="flex shrink-0 items-center justify-between gap-2 border-t border-border/75 bg-card/50 px-3 py-1.5 text-xs text-muted-foreground">
        <span>{statusText}</span>
        {(failed || result?.reason === 'notSynced') && (
          <Button type="button" variant="ghost" size="sm" className="h-6 rounded-lg px-2 text-xs" disabled={reloading} onClick={() => void manualReload()}>
            <RefreshCw data-icon="inline-start" className={reloading ? 'animate-spin' : undefined} />
            重新获取
          </Button>
        )}
      </div>
    )
  }

  return (
    <nav className="shrink-0 border-t border-border/75 bg-card/60 px-2.5 py-1.5 backdrop-blur-sm" aria-label="公众号菜单">
      {toastText && <p className="truncate px-1.5 pb-1 text-[11px] text-primary">{toastText}</p>}
      <div className="flex gap-1.5">
        {result.menu.buttons.map((button, index) => {
          const topKey = `top-${button.name}-${index}`
          const url = safeHref(button.url)
          if (url) {
            return (
              <div key={topKey} className="flex min-w-0 flex-1 items-center gap-0.5 rounded-xl border border-border/70 bg-background/60 p-0.5">
                <Button variant="ghost" size="sm" asChild className="min-w-0 flex-1 rounded-lg px-2">
                  <a href={url} target="_blank" rel="noopener noreferrer" referrerPolicy="no-referrer">
                    <span className="truncate">{button.name}</span>
                    <ExternalLink data-icon="inline-end" />
                  </a>
                </Button>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon"
                  className="size-7 shrink-0 rounded-lg text-muted-foreground hover:text-foreground"
                  aria-label={`复制 ${button.name} 链接`}
                  title="复制链接"
                  onClick={() => copyValue(topKey, url, '链接')}
                >
                  {copiedKey === topKey ? <Check /> : <Copy />}
                </Button>
              </div>
            )
          }
          if (button.kind !== 'group') {
            const copyVal = button.copyText?.trim() || button.name
            const isCopied = copiedKey === topKey
            return (
              <Button
                key={topKey}
                type="button"
                variant="outline"
                size="sm"
                title={`点击复制：${copyVal}`}
                className="min-w-0 flex-1 rounded-xl bg-background/60"
                onClick={() => copyValue(topKey, copyVal, button.copyText && button.copyText !== button.name ? '内容' : '名称')}
              >
                <span className="truncate">{button.name}</span>
                {isCopied ? <Check data-icon="inline-end" /> : <Copy data-icon="inline-end" />}
              </Button>
            )
          }
          return (
            <Dialog key={topKey}>
              <DialogTrigger asChild>
                <Button variant="outline" size="sm" className="min-w-0 flex-1 rounded-xl bg-background/60">
                  <Menu data-icon="inline-start" />
                  <span className="truncate">{button.name}</span>
                </Button>
              </DialogTrigger>
              <DialogContent className="rounded-2xl sm:max-w-md">
                <DialogHeader>
                  <DialogTitle>{contact.name} · {button.name}</DialogTitle>
                  <DialogDescription>点击网页项直接打开，小程序或菜单项点击即可复制链接或名称。</DialogDescription>
                </DialogHeader>
                {toastText && <p className="truncate text-xs text-primary">{toastText}</p>}
                <div className="wx-scroll max-h-[55dvh] overflow-y-auto pr-1">
                  <MenuItems buttons={button.children || []} copiedKey={copiedKey} onCopy={copyValue} />
                </div>
              </DialogContent>
            </Dialog>
          )
        })}
      </div>
    </nav>
  )
}
