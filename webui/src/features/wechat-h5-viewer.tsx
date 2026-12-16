import {useEffect, useState} from 'react'
import {Check, Copy, ExternalLink, Maximize2, RefreshCw, Smartphone, X} from 'lucide-react'
import {Badge} from '@/components/ui/badge'
import {Button} from '@/components/ui/button'
import {Dialog, DialogContent, DialogDescription, DialogTitle} from '@/components/ui/dialog'
import {Spinner} from '@/components/ui/spinner'
import {messagesApi, type H5ResolveResult} from '@/lib/messages-api'
import {useI18n} from '@/lib/i18n'
import {cn} from '@/lib/utils'

export interface WechatH5Target {
  title: string
  url: string
  wxId?: string
}

export function WechatH5Dialog({
  token,
  target,
  onClose,
}: {
  token: string
  target: WechatH5Target | null
  onClose: () => void
}) {
  const {t} = useI18n()
  const [session, setSession] = useState<H5ResolveResult | null>(null)
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState('')
  const [copied, setCopied] = useState(false)
  const [wideMode, setWideMode] = useState(false)
  const [reloadNonce, setReloadNonce] = useState(0)

  useEffect(() => {
    if (!target) {
      setSession(null)
      setError('')
      setLoading(false)
      return
    }
    const controller = new AbortController()
    setLoading(true)
    setError('')
    setSession(null)
    messagesApi
      .resolveH5(token, target.url, target.wxId, controller.signal)
      .then(res => {
        if (!controller.signal.aborted) {
          setSession(res)
          setLoading(false)
        }
      })
      .catch(err => {
        if (!controller.signal.aborted) {
          setError(err instanceof Error ? err.message : t('加载网页失败', 'Failed to load page'))
          setLoading(false)
        }
      })
    return () => controller.abort()
  }, [token, target?.url, target?.wxId, reloadNonce])

  const activeUrl = session?.resolvedUrl || target?.url || ''

  const copyDirectUrl = () => {
    if (!activeUrl) return
    void navigator.clipboard?.writeText(activeUrl).then(() => {
      setCopied(true)
      window.setTimeout(() => setCopied(false), 2000)
    })
  }

  return (
    <Dialog open={Boolean(target)} onOpenChange={open => !open && onClose()}>
      <DialogContent
        showCloseButton={false}
        className={cn(
          'flex h-[88dvh] flex-col gap-0 overflow-hidden rounded-2xl p-0 transition-[max-width] duration-200',
          wideMode ? 'sm:max-w-5xl' : 'sm:max-w-[460px]',
        )}
      >
        <div className="flex shrink-0 items-center justify-between gap-2 border-b border-border/70 bg-card px-3.5 py-2.5">
          <div className="flex min-w-0 items-center gap-2">
            <Smartphone className="size-4 shrink-0 text-primary" />
            <DialogTitle className="truncate text-sm font-semibold">
              {target?.title || t('微信网页', 'WeChat Web Page')}
            </DialogTitle>
            {session && (
              <Badge variant={session.usedWechatAuth ? 'secondary' : 'outline'} className="shrink-0 text-[11px]">
                {session.usedWechatAuth ? t('已注入微信授权', 'WeChat Auth Injected') : t('微信 H5 环境', 'WeChat H5 View')}
              </Badge>
            )}
          </div>
          <DialogDescription className="sr-only">{t('微信内置浏览器 H5 模拟视图', 'Simulated WeChat in-app H5 browser view')}</DialogDescription>
          <div className="flex shrink-0 items-center gap-1">
            <Button
              type="button"
              variant="ghost"
              size="icon"
              className="hidden size-7 rounded-lg sm:inline-flex"
              title={wideMode ? t('切换手机视图', 'Mobile view') : t('切换宽屏视图', 'Wide view')}
              aria-label={wideMode ? t('切换手机视图', 'Mobile view') : t('切换宽屏视图', 'Wide view')}
              onClick={() => setWideMode(v => !v)}
            >
              <Maximize2 className="size-3.5" />
            </Button>
            <Button
              type="button"
              variant="ghost"
              size="icon"
              className="size-7 rounded-lg"
              title={t('重新获取微信授权并刷新', 'Refresh with WeChat auth')}
              aria-label={t('刷新', 'Refresh')}
              disabled={loading}
              onClick={() => setReloadNonce(n => n + 1)}
            >
              <RefreshCw className={cn('size-3.5', loading && 'animate-spin')} />
            </Button>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              className="h-7 rounded-lg px-2 text-xs"
              title={t('复制免登直达链接', 'Copy direct link')}
              disabled={!activeUrl}
              onClick={copyDirectUrl}
            >
              {copied ? <Check data-icon="inline-start" /> : <Copy data-icon="inline-start" />}
              {copied ? t('已复制', 'Copied') : t('复制链接', 'Copy Link')}
            </Button>
            {activeUrl && (
              <Button variant="ghost" size="icon" asChild className="size-7 rounded-lg" title={t('在新标签页打开', 'Open in new tab')}>
                <a href={activeUrl} target="_blank" rel="noopener noreferrer" referrerPolicy="no-referrer" aria-label={t('在新标签页打开', 'Open in new tab')}>
                  <ExternalLink className="size-3.5" />
                </a>
              </Button>
            )}
            <Button
              type="button"
              variant="ghost"
              size="icon"
              className="size-7 rounded-lg"
              aria-label={t('关闭', 'Close')}
              onClick={onClose}
            >
              <X className="size-4" />
            </Button>
          </div>
        </div>

        <div className="relative flex min-h-0 flex-1 flex-col bg-muted/35">
          {loading && (
            <div className="flex flex-1 flex-col items-center justify-center gap-2.5 text-xs text-muted-foreground">
              <Spinner />
              <span>{t('正在换取微信访问凭证…', 'Requesting WeChat access token…')}</span>
            </div>
          )}
          {!loading && error && (
            <div className="flex flex-1 flex-col items-center justify-center gap-3 px-6 text-center">
              <p className="text-sm text-foreground">{error}</p>
              <div className="flex items-center gap-2">
                <Button type="button" variant="secondary" size="sm" onClick={() => setReloadNonce(n => n + 1)}>
                  {t('重试', 'Retry')}
                </Button>
                {activeUrl && (
                  <Button variant="outline" size="sm" asChild>
                    <a href={activeUrl} target="_blank" rel="noopener noreferrer" referrerPolicy="no-referrer">
                      {t('浏览器直接打开', 'Open in Browser')}
                      <ExternalLink data-icon="inline-end" />
                    </a>
                  </Button>
                )}
              </div>
            </div>
          )}
          {!loading && !error && session && (
            <iframe
              key={`${session.entryPath}-${reloadNonce}`}
              src={session.entryPath}
              title={target?.title || t('微信网页', 'WeChat Web Page')}
              sandbox="allow-scripts allow-forms allow-popups"
              referrerPolicy="no-referrer"
              className="size-full flex-1 border-0 bg-background"
            />
          )}
        </div>
      </DialogContent>
    </Dialog>
  )
}
