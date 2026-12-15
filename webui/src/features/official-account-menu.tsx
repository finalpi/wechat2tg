import {useEffect, useState} from 'react'
import {Check, ChevronRight, ChevronUp, Copy, ExternalLink, RefreshCw, Smartphone} from 'lucide-react'
import {Button} from '@/components/ui/button'
import {Badge} from '@/components/ui/badge'
import {Dialog, DialogTrigger, DialogContent, DialogHeader, DialogTitle, DialogDescription} from '@/components/ui/dialog'
import {Collapsible, CollapsibleContent, CollapsibleTrigger} from '@/components/ui/collapsible'
import {messagesApi, type Contact, type OfficialMenuButton, type OfficialMenuResult} from '@/lib/messages-api'
import {createRefreshQueue, type MessageEventHub} from '@/lib/message-events'
import {WechatH5Dialog, type WechatH5Target} from './wechat-h5-viewer'

const tagLabels = {
  miniapp: '小程序',
  wechat: '微信网页',
  event: '微信内菜单',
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

function safeCopyUrl(button: OfficialMenuButton) {
  const http = safeHref(button.url)
  if (http) return http
  const raw = button.copyText?.trim()
  if (!raw || hasUnsafeUrlChars(raw)) return undefined
  if (raw.toLowerCase().startsWith('weixin://')) return raw
  return safeHref(raw)
}

function MenuItems({
  buttons,
  copiedKey,
  onCopyUrl,
  onOpenH5,
}: {
  buttons: OfficialMenuButton[]
  copiedKey: string
  onCopyUrl: (key: string, url: string) => void
  onOpenH5: (title: string, url: string) => void
}) {
  return (
    <div className="flex flex-col gap-1.5">
      {buttons.map((button, index) => {
        const itemKey = `${button.name}-${index}`
        if (button.kind === 'group') {
          return (
            <Collapsible key={itemKey}>
              <CollapsibleTrigger asChild>
                <Button variant="ghost" className="group h-10 w-full justify-between rounded-xl bg-muted/45 px-3 hover:bg-accent/80">
                  <span className="truncate font-medium">{button.name}</span>
                  <ChevronRight data-icon="inline-end" className="transition-transform group-data-[state=open]:rotate-90" />
                </Button>
              </CollapsibleTrigger>
              <CollapsibleContent className="pl-3 pt-1.5">
                <MenuItems buttons={button.children || []} copiedKey={copiedKey} onCopyUrl={onCopyUrl} onOpenH5={onOpenH5} />
              </CollapsibleContent>
            </Collapsible>
          )
        }

        const httpUrl = safeHref(button.url)
        const copyUrl = safeCopyUrl(button)
        const isCopied = copiedKey === itemKey
        const tag = button.kind === 'unsupported' ? tagLabels[button.reason ?? 'unknown'] : undefined

        if (httpUrl) {
          return (
            <div key={itemKey} className="flex items-center justify-between gap-1.5 rounded-xl bg-muted/45 px-3 py-2 transition-colors hover:bg-muted/75">
              <button
                type="button"
                onClick={() => onOpenH5(button.name, httpUrl)}
                className="flex min-w-0 flex-1 cursor-pointer items-center gap-2 text-left text-sm font-medium text-foreground transition-transform hover:text-primary active:scale-[0.99]"
              >
                <Smartphone className="size-3.5 shrink-0 text-primary" />
                <span className="truncate">{button.name}</span>
                {tag && <Badge variant="secondary">{tag}</Badge>}
              </button>
              <div className="flex shrink-0 items-center gap-1">
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  className="h-7 rounded-lg px-2 text-xs"
                  aria-label={`复制 ${button.name} 链接`}
                  onClick={() => onCopyUrl(itemKey, httpUrl)}
                >
                  {isCopied ? <Check data-icon="inline-start" /> : <Copy data-icon="inline-start" />}
                  {isCopied ? '已复制' : '复制'}
                </Button>
                <Button variant="ghost" size="icon" asChild className="size-7 rounded-lg" title="浏览器打开">
                  <a
                    href={httpUrl}
                    target="_blank"
                    rel="noopener noreferrer"
                    referrerPolicy="no-referrer"
                    aria-label={`浏览器打开 ${button.name}`}
                  >
                    <ExternalLink className="size-3.5 text-muted-foreground" />
                  </a>
                </Button>
              </div>
            </div>
          )
        }

        if (copyUrl) {
          return (
            <div key={itemKey} className="flex items-center justify-between gap-2 rounded-xl bg-muted/45 px-3 py-2">
              <span className="flex min-w-0 items-center gap-2 text-sm font-medium">
                <span className="truncate">{button.name}</span>
                {tag && <Badge variant="secondary">{tag}</Badge>}
              </span>
              <Button
                type="button"
                variant="ghost"
                size="sm"
                className="h-7 shrink-0 rounded-lg px-2 text-xs"
                aria-label={`复制 ${button.name} 链接`}
                onClick={() => onCopyUrl(itemKey, copyUrl)}
              >
                {isCopied ? <Check data-icon="inline-start" /> : <Copy data-icon="inline-start" />}
                {isCopied ? '已复制' : '复制链接'}
              </Button>
            </div>
          )
        }

        return (
          <div key={itemKey} className="flex items-center justify-between gap-2 rounded-xl bg-muted/30 px-3 py-2.5 text-sm text-muted-foreground">
            <span className="truncate">{button.name}</span>
            <span className="shrink-0 text-xs">{tag ? `${tag} · 无网页链接` : '无网页链接'}</span>
          </div>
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
  const [openGroupKey, setOpenGroupKey] = useState('')
  const [h5Target, setH5Target] = useState<WechatH5Target | null>(null)

  useEffect(() => {
    setResult(null)
    setFailed(false)
    setCopiedKey('')
    setToastText('')
    setOpenGroupKey('')
    setH5Target(null)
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

  const copyUrl = (key: string, url: string) => {
    void navigator.clipboard?.writeText(url).then(() => {
      setCopiedKey(key)
      setToastText(`已复制链接：${url.length > 44 ? `${url.slice(0, 44)}…` : url}`)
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
      <div className="flex shrink-0 items-center justify-between gap-2 px-3 pt-1.5 text-xs text-muted-foreground md:px-4">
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

  const openH5 = (title: string, url: string) => {
    setOpenGroupKey('')
    setH5Target({title: `${contact.name} · ${title}`, url, wxId: contact.wxId})
  }

  return (
    <nav className="shrink-0 px-3 pt-1.5 pb-0 md:px-4" aria-label="公众号菜单">
      {toastText && <p className="truncate px-1 pb-1 text-[11px] text-primary">{toastText}</p>}
      <div className="flex items-center gap-1.5">
        {result.menu.buttons.map((button, index) => {
          const topKey = `top-${button.name}-${index}`
          const httpUrl = safeHref(button.url)
          const itemCopyUrl = safeCopyUrl(button)

          if (httpUrl) {
            return (
              <div key={topKey} className="flex min-w-0 flex-1 items-center rounded-xl bg-card/85 px-1 shadow-2xs ring-1 ring-border/65">
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  title="在微信 H5 模拟视图打开"
                  className="h-8 min-w-0 flex-1 rounded-lg px-2 text-xs"
                  onClick={() => openH5(button.name, httpUrl)}
                >
                  <Smartphone data-icon="inline-start" className="text-primary" />
                  <span className="truncate">{button.name}</span>
                </Button>
                <Button
                  type="button"
                  variant="ghost"
                  size="icon"
                  className="size-7 shrink-0 rounded-lg text-muted-foreground hover:text-foreground"
                  aria-label={`复制 ${button.name} 链接`}
                  title="复制链接"
                  onClick={() => copyUrl(topKey, httpUrl)}
                >
                  {copiedKey === topKey ? <Check /> : <Copy />}
                </Button>
                <Button
                  variant="ghost"
                  size="icon"
                  asChild
                  className="size-7 shrink-0 rounded-lg text-muted-foreground hover:text-foreground"
                  title="浏览器打开"
                >
                  <a href={httpUrl} target="_blank" rel="noopener noreferrer" referrerPolicy="no-referrer" aria-label={`浏览器打开 ${button.name}`}>
                    <ExternalLink />
                  </a>
                </Button>
              </div>
            )
          }

          if (button.kind !== 'group') {
            if (itemCopyUrl) {
              const isCopied = copiedKey === topKey
              return (
                <Button
                  key={topKey}
                  type="button"
                  variant="ghost"
                  size="sm"
                  title="点击复制链接"
                  className="h-8 min-w-0 flex-1 rounded-xl bg-card/85 text-xs shadow-2xs ring-1 ring-border/65 hover:bg-accent"
                  onClick={() => copyUrl(topKey, itemCopyUrl)}
                >
                  <span className="truncate">{button.name}</span>
                  {isCopied ? <Check data-icon="inline-end" /> : <Copy data-icon="inline-end" />}
                </Button>
              )
            }
            return (
              <span
                key={topKey}
                title="此菜单为微信内事件，无网页链接"
                className="flex h-8 min-w-0 flex-1 select-none items-center justify-center truncate rounded-xl bg-muted/40 px-2.5 text-xs text-muted-foreground"
              >
                <span className="truncate">{button.name}</span>
              </span>
            )
          }

          return (
            <Dialog key={topKey} open={openGroupKey === topKey} onOpenChange={open => setOpenGroupKey(open ? topKey : '')}>
              <DialogTrigger asChild>
                <Button
                  variant="ghost"
                  size="sm"
                  className="h-8 min-w-0 flex-1 rounded-xl bg-card/85 text-xs font-medium shadow-2xs ring-1 ring-border/65 hover:bg-accent"
                >
                  <ChevronUp data-icon="inline-start" className="text-muted-foreground" />
                  <span className="truncate">{button.name}</span>
                </Button>
              </DialogTrigger>
              <DialogContent className="rounded-2xl sm:max-w-md">
                <DialogHeader>
                  <DialogTitle>{contact.name} · {button.name}</DialogTitle>
                  <DialogDescription>点击菜单可在微信 H5 模拟视图打开，也可复制或外部打开链接。</DialogDescription>
                </DialogHeader>
                {toastText && <p className="truncate text-xs text-primary">{toastText}</p>}
                <div className="wx-scroll max-h-[55dvh] overflow-y-auto pr-1">
                  <MenuItems buttons={button.children || []} copiedKey={copiedKey} onCopyUrl={copyUrl} onOpenH5={openH5} />
                </div>
              </DialogContent>
            </Dialog>
          )
        })}
      </div>
      <WechatH5Dialog token={token} target={h5Target} onClose={() => setH5Target(null)} />
    </nav>
  )
}
