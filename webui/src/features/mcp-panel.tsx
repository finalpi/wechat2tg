import {useEffect, useState} from 'react'
import {ChevronRight} from 'lucide-react'
import {Button} from '@/components/ui/button'
import {Input} from '@/components/ui/input'
import {Textarea} from '@/components/ui/textarea'
import {Label} from '@/components/ui/label'
import {Switch} from '@/components/ui/switch'
import {Card, CardContent, CardDescription, CardHeader, CardTitle} from '@/components/ui/card'
import {Badge} from '@/components/ui/badge'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {Collapsible, CollapsibleContent, CollapsibleTrigger} from '@/components/ui/collapsible'
import {Spinner} from '@/components/ui/spinner'
import {api, type McpMetadata} from '@/lib/api'
import {useI18n} from '@/lib/i18n'

function TokenRow({scope, configured, envOverride, onAction}: {
  scope: 'read' | 'write'
  configured: boolean
  envOverride?: boolean
  onAction: (action: 'reveal' | 'rotate') => void
}) {
  const {t} = useI18n()
  const label = scope === 'write' ? t('读写 Token', 'Read/Write Token') : t('只读 Token', 'Read-Only Token')
  return (
    <div className="flex items-center justify-between rounded-xl border border-border/70 bg-background/45 p-3">
      <div className="flex items-center gap-2">
        <span className="text-sm font-medium">{label}</span>
        {configured ? <Badge variant="secondary">{t('已配置', 'Configured')}</Badge> : <Badge variant="outline">{t('未配置', 'Not Set')}</Badge>}
      </div>
      {envOverride ? <Badge variant="outline">{t('ENV 覆盖', 'ENV Override')}</Badge> : <div className="flex items-center gap-2">
        <Button variant="outline" size="sm" onClick={() => onAction('reveal')}>{t('显示', 'Reveal')}</Button>
        <Button variant="outline" size="sm" onClick={() => onAction('rotate')}>{t('重新生成', 'Rotate')}</Button>
      </div>}
    </div>
  )
}

export function McpPanel({token}: {token: string}) {
  const {t} = useI18n()
  const [meta, setMeta] = useState<McpMetadata | null>(null)
  const [enabled, setEnabled] = useState(false)
  const [endpoint, setEndpoint] = useState('')
  const [scriptPath, setScriptPath] = useState('')
  const [revealed, setRevealed] = useState<{role: string; token: string} | null>(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [toast, setToast] = useState('')
  const [loadNonce, setLoadNonce] = useState(0)

  useEffect(() => {
    let disposed = false
    setError('')
    api.mcpSettings(token).then(data => {
      if (disposed) return
      setMeta(data)
      setEnabled(data.enabled)
      setEndpoint(data.endpoint)
      setScriptPath(data.scriptPath)
    }).catch(e => {if (!disposed) setError(e instanceof Error ? e.message : t('加载失败。', 'Failed to load.'))})
    return () => {disposed = true}
  }, [token, loadNonce, t])

  const dirty = meta && (enabled !== meta.enabled || endpoint !== meta.endpoint || scriptPath !== meta.scriptPath)
  useEffect(() => {
    if(!dirty && !busy)return
    const warn=(event:BeforeUnloadEvent)=>{event.preventDefault();event.returnValue=''}
    window.addEventListener('beforeunload',warn)
    return()=>window.removeEventListener('beforeunload',warn)
  },[dirty,busy])

  const save = async () => {
    if (!meta || busy) return
    setBusy(true)
    setError('')
    setToast('')
    try {
      const next = await api.mcpUpdate(token, {revision: meta.revision, enabled, endpoint, scriptPath})
      setMeta(next)
      setEnabled(next.enabled)
      setEndpoint(next.endpoint)
      setScriptPath(next.scriptPath)
      setToast(t('已保存。', 'Saved.'))
    } catch (e) {
      setError(e instanceof Error ? e.message : t('保存失败。', 'Save failed.'))
    } finally {
      setBusy(false)
    }
  }

  const tokenAction = async (role: 'read' | 'write', action: 'reveal' | 'rotate') => {
    if (!meta || busy) return
    setBusy(true)
    setError('')
    try {
      const result = await api.mcpToken(token, {revision: meta.revision, role, action})
      setMeta(result)
      setRevealed({role, token: result.token})
    } catch (e) {
      setError(e instanceof Error ? e.message : t('操作失败。', 'Action failed.'))
    } finally {
      setBusy(false)
    }
  }

  if (!meta) {
    return <div className="flex flex-col items-center gap-3 p-8">{error ? <><Alert variant="destructive" className="max-w-sm"><AlertDescription>{error}</AlertDescription></Alert><Button variant="outline" onClick={() => setLoadNonce(v => v + 1)}>{t('重试', 'Retry')}</Button></> : <Spinner />}</div>
  }

  const tokenPlaceholder = revealed?.token || t('<粘贴上方读写或只读 Token>', '<paste read/write or read-only token>')
  const resolvedUrl = endpoint.trim() || `${window.location.origin}/mcp`
  const httpConfigJson = JSON.stringify({
    mcpServers: {
      wechat2tg: {
        url: resolvedUrl,
        headers: {
          Authorization: `Bearer ${tokenPlaceholder}`,
        },
      },
    },
  }, null, 2)
  const stdioConfigJson = JSON.stringify({
    mcpServers: {
      wechat2tg: {
        command: 'node',
        args: [scriptPath.trim() || '/absolute/path/to/wechat2tg/scripts/wechat-mcp.cjs'],
        env: {
          WECHAT_MCP_URL: resolvedUrl,
          WECHAT_MCP_TOKEN: tokenPlaceholder,
        },
      },
    },
  }, null, 2)
  const copySnippet = (text: string, label: string) => {
    void navigator.clipboard?.writeText(text).then(
      () => setToast(t('已复制 {label}。', 'Copied {label}.', {label})),
      () => setError(t('复制失败，请手动复制下方配置。', 'Copy failed. Please copy the JSON below manually.')),
    )
  }

  return (
    <Card className="rounded-2xl border-border/80 bg-card/90 shadow-xs">
      <CardHeader>
        <CardTitle>{t('MCP 接入', 'MCP Access')}</CardTitle>
        <CardDescription>{t('供 AI 客户端调用微信功能的接口。', 'Endpoint for external AI clients to access WeChat tools.')}</CardDescription>
      </CardHeader>
      <CardContent className="flex flex-col gap-5">
        <div className="flex items-center justify-between">
          <div className="flex flex-col gap-1">
            <Label>{t('启用 MCP', 'Enable MCP')}</Label>
            <p className="text-xs text-muted-foreground">{meta.envOverridden?.includes('MCP_ENABLED') ? t('当前由 MCP_ENABLED 覆盖；此开关仅保存数据库值。', 'Overridden by MCP_ENABLED env var; toggle updates database value only.') : t('关闭后客户端无法连接。', 'Clients cannot connect while disabled.')}</p>
          </div>
          <Switch checked={enabled} onCheckedChange={setEnabled} disabled={busy} />
        </div>

        <div className="flex flex-col gap-2">
          <Label>{t('访问地址', 'Endpoint URL')}</Label>
          <Input value={endpoint} placeholder={t('例如 https://example.com/mcp', 'e.g. https://example.com/mcp')} onChange={e => setEndpoint(e.target.value)} />
          <p className="text-xs text-muted-foreground">{t('远程访问需 HTTPS 结尾为 /mcp。', 'Remote access requires HTTPS ending with /mcp.')}</p>
        </div>

        <TokenRow scope="write" configured={meta.writeConfigured} envOverride={meta.envOverridden?.includes('MCP_TOKEN')} onAction={action => tokenAction('write', action)} />
        <TokenRow scope="read" configured={meta.readConfigured} envOverride={meta.envOverridden?.includes('MCP_READ_TOKEN')} onAction={action => tokenAction('read', action)} />

        {revealed && (
          <Alert>
            <AlertDescription className="break-all">
              {revealed.role === 'write' ? t('读写 Token：', 'Read/Write Token: ') : t('只读 Token：', 'Read-Only Token: ')}<span className="font-mono">{revealed.token}</span>
            </AlertDescription>
          </Alert>
        )}

        <div className="flex flex-col gap-2">
          <div className="flex items-center justify-between gap-2">
            <div className="flex flex-col gap-0.5">
              <Label>{t('HTTP 直连配置（推荐 · Cursor / Claude Code / Antigravity）', 'HTTP Direct Config (Recommended · Cursor / Claude Code / Antigravity)')}</Label>
              <p className="text-xs text-muted-foreground">{t('支持 Streamable HTTP 的现代 AI 客户端直接粘贴即可，无需本地脚本。', 'Modern Streamable HTTP MCP clients connect directly without any local script.')}</p>
            </div>
            <Button
              variant="outline"
              size="sm"
              className="shrink-0"
              onClick={() => copySnippet(httpConfigJson, t('HTTP 直连配置 JSON', 'HTTP config JSON'))}
            >
              {t('复制 JSON', 'Copy JSON')}
            </Button>
          </div>
          <Textarea
            readOnly
            aria-label={t('MCP HTTP 直连配置 JSON', 'MCP HTTP client config JSON')}
            className="min-h-36 font-mono text-xs"
            value={httpConfigJson}
          />
        </div>

        <Collapsible className="rounded-xl border border-border/70 bg-background/40">
          <CollapsibleTrigger className="group flex w-full cursor-pointer items-center justify-between gap-2 px-3.5 py-2.5 text-left text-xs font-medium text-muted-foreground transition-colors hover:text-foreground">
            <span>{t('旧版客户端 stdio 桥接模式（仅不支持 HTTP MCP 时需要）', 'Legacy stdio Bridge Mode (only for clients without HTTP MCP)')}</span>
            <ChevronRight className="size-3.5 shrink-0 transition-transform group-data-[state=open]:rotate-90" />
          </CollapsibleTrigger>
          <CollapsibleContent className="flex flex-col gap-4 border-t border-border/60 px-3.5 py-3.5">
            <div className="flex flex-col gap-1.5">
              <Label>{t('本地桥接脚本路径（wechat-mcp.cjs）', 'Local Bridge Script Path (wechat-mcp.cjs)')}</Label>
              <Input
                value={scriptPath}
                placeholder="/absolute/path/to/wechat2tg/scripts/wechat-mcp.cjs"
                onChange={e => setScriptPath(e.target.value)}
              />
              <p className="text-xs text-muted-foreground">
                {t('仅用于生成下方 stdio 转发配置，不影响服务端运行；不使用旧版 Claude Desktop 等 stdio 客户端可留空。', 'Only used to render the stdio snippet below; does not affect the server. Leave blank if using HTTP directly.')}
              </p>
            </div>
            <div className="flex flex-col gap-2">
              <div className="flex items-center justify-between gap-2">
                <Label>{t('stdio 客户端配置示例', 'stdio Client Config Example')}</Label>
                <Button
                  variant="outline"
                  size="sm"
                  onClick={() => copySnippet(stdioConfigJson, t('stdio 桥接配置 JSON', 'stdio config JSON'))}
                >
                  {t('复制 JSON', 'Copy JSON')}
                </Button>
              </div>
              <Textarea
                readOnly
                aria-label={t('MCP stdio 客户端配置 JSON', 'MCP stdio client config JSON')}
                className="min-h-40 font-mono text-xs"
                value={stdioConfigJson}
              />
            </div>
          </CollapsibleContent>
        </Collapsible>

        {error && <Alert variant="destructive"><AlertDescription>{error}</AlertDescription></Alert>}
        {toast && <p className="text-sm text-muted-foreground">{toast}</p>}

        <div className="flex justify-end">
          <Button onClick={save} disabled={busy || !dirty}>{busy && <Spinner />} {t('保存', 'Save')}</Button>
        </div>
      </CardContent>
    </Card>
  )
}
