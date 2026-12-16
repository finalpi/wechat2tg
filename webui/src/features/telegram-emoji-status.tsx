import {useEffect, useRef, useState} from 'react'
import {CheckCircle2, HelpCircle, RefreshCw, ShieldAlert} from 'lucide-react'
import {api, ApiError, type EmojiCapabilityStatus} from '@/lib/api'
import {useI18n} from '@/lib/i18n'
import {Badge} from '@/components/ui/badge'
import {Button} from '@/components/ui/button'
import {Spinner} from '@/components/ui/spinner'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {Dialog, DialogClose, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle, DialogTrigger} from '@/components/ui/dialog'

export function TelegramEmojiStatus({token}: {token: string}) {
  const {t} = useI18n()
  const reasons = {
    notChecked: t('开启原生表情后，首次发送前会自动预检测资格。', 'Once enabled, eligibility is probed automatically before the first send.'),
    confirmed: t('Telegram 返回了有效的原生自定义表情实体。', 'Telegram returned valid custom emoji entities.'),
    buttonConfirmed: t('按钮图标预检测已确认当前机器人具备自定义表情发送资格。', 'Button icon probe confirmed custom emoji eligibility for this bot.'),
    buttonMissing: t('按钮图标预检测未保留自定义表情，当前使用兼容展示。', 'Button icon probe did not preserve custom emoji; using compatible display.'),
    missingEntities: t('消息已送达，Telegram 返回的消息未完整保留自定义表情。', 'Message delivered, but Telegram stripped custom emoji entities.'),
    rejected: t('Telegram 明确拒绝了原生自定义表情。', 'Telegram rejected native custom emoji.'),
    requestFailed: t('请求结果尚未确认，可稍后重新检测。', 'Probe result unconfirmed; retry later.'),
    expired: t('上次检测已过期，下次发送前将重新检测。', 'Last probe expired; will re-check before next send.'),
  }
  const [status, setStatus] = useState<EmojiCapabilityStatus | null>(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [open, setOpen] = useState(false)
  const mounted = useRef(true)
  useEffect(() => {
    mounted.current = true
    const controller = new AbortController()
    api.emojiCapability(token,controller.signal).then(setStatus).catch(e=>{
      if(!controller.signal.aborted)setError(e instanceof ApiError && e.code === 'telegramOffline' ? t('Telegram 尚未连接。', 'Telegram is not connected.') : t('读取检测状态失败。', 'Failed to read probe status.'))
    })
    return () => {mounted.current = false;controller.abort()}
  },[token, t])
  const refresh = async () => {
    setBusy(true);setError('')
    try {const value = await api.emojiCapability(token);if(mounted.current)setStatus(value)}
    catch {if(mounted.current)setError(t('读取检测状态失败。', 'Failed to read probe status.'))}
    finally {if(mounted.current)setBusy(false)}
  }
  const probe = async () => {
    setOpen(false);setBusy(true);setError('')
    try {
      const value = await api.probeEmojiCapability(token)
      if(mounted.current)setStatus(value)
    } catch(e) {
      if(mounted.current)setError(e instanceof ApiError && e.code === 'emojiProbeRateLimited' ? t('每分钟可检测一次，请稍后重试。', 'You can probe once per minute. Please try again shortly.') : t('检测请求未确认，请先查看机器人私聊中的消息，再刷新状态。', 'Probe unconfirmed. Check the bot private chat and refresh status.'))
    } finally {if(mounted.current)setBusy(false)}
  }
  const Icon = status?.state === 'supported' ? CheckCircle2 : status?.state === 'unsupported' ? ShieldAlert : HelpCircle
  return <section aria-label={t('Telegram 原生表情能力', 'Telegram custom emoji capability')} className="flex flex-col gap-3 rounded-xl border bg-muted/20 p-4">
    <header className="flex flex-wrap items-center gap-2"><Icon className="size-4 text-muted-foreground" /><h3 className="flex-1 text-sm font-medium">{t('原生表情能力', 'Native Custom Emoji')}</h3>
      <Badge variant="secondary">{status ? {supported:t('已确认支持', 'Supported'),unsupported:t('当前不支持', 'Unsupported'),unknown:t('尚未确认', 'Unknown')}[status.state] : t('未读取', 'Not loaded')}</Badge>
    </header>
    {status && <>
      <p className="text-sm">{reasons[status.reason]}</p>
      <p className="text-xs text-muted-foreground">{status.checkedAt ? t('上次检测：{time}', 'Last checked: {time}', {time: new Date(status.checkedAt).toLocaleString()}) : t('尚未检测', 'Not checked yet')}</p>
      {status.lastProbeFailed && <Alert><AlertDescription>{t('上次检测超时，请稍后重试。', 'Last probe timed out. Please retry later.')}</AlertDescription></Alert>}
    </>}
    {error && <Alert variant="destructive"><AlertDescription>{error}</AlertDescription></Alert>}
    <div className="flex flex-wrap gap-2">
      <Button variant="outline" size="sm" disabled={busy} onClick={refresh}><RefreshCw className="size-3" />{t('刷新状态', 'Refresh')}</Button>
      <Dialog open={open} onOpenChange={setOpen}><DialogTrigger asChild><Button variant="outline" size="sm" disabled={busy || status?.probing || !status?.available}>{busy && <Spinner />}{t('重新检测', 'Re-probe')}</Button></DialogTrigger>
        <DialogContent><DialogHeader><DialogTitle>{t('检测原生表情能力', 'Probe Custom Emoji Capability')}</DialogTitle><DialogDescription>{t('向机器人私聊发送一条静音测试消息，确认是否支持 Telegram 自定义表情。', 'Sends a silent test message in your bot private chat to check Telegram custom emoji support.')}</DialogDescription></DialogHeader>
          <DialogFooter><DialogClose asChild><Button variant="outline">{t('取消', 'Cancel')}</Button></DialogClose><Button onClick={probe}>{t('开始预检测', 'Start Probe')}</Button></DialogFooter>
        </DialogContent></Dialog>
    </div>
  </section>
}
