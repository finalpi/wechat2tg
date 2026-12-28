import {useEffect, useState} from 'react'
import {Badge} from '@/components/ui/badge'
import {Button} from '@/components/ui/button'
import {Input} from '@/components/ui/input'
import {Label} from '@/components/ui/label'
import {OptionPicker} from '@/components/ui/option-picker'
import {ApiError, request} from '@/lib/api'
import {useI18n} from '@/lib/i18n'

type Mode = 'inherit' | 'auto' | 'compatible' | 'enhanced'
type Snapshot = {available: false} | {available: true; revision: string; global: Mode; chats: Record<string, Mode>; envOverridden: boolean}
const endpoint = '/api/config/telegram-display'

export function TelegramDisplayOverrides({token}: {token: string}) {
  const {t} = useI18n()
  const modes: Record<Mode, string> = {
    inherit: t('继承', 'Inherit'),
    auto: t('自动', 'Auto'),
    compatible: t('兼容', 'Compatible'),
    enhanced: t('增强', 'Enhanced'),
  }
  const [snapshot, setSnapshot] = useState<Snapshot>({available: false})
  const [scope, setScope] = useState('')
  const [mode, setMode] = useState<Mode>('inherit')
  const [status, setStatus] = useState('')
  const [busy, setBusy] = useState(false)
  useEffect(() => {
    const controller = new AbortController()
    void request<Snapshot>(endpoint, token, {signal: controller.signal}).then(data => {
      if (!controller.signal.aborted) setSnapshot(data)
    }).catch(() => {if (!controller.signal.aborted) setStatus(t('无法读取 Telegram 展示覆盖。', 'Unable to load Telegram display overrides.'))})
    return () => controller.abort()
  }, [token, t])

  function choose(value: string) {
    setScope(value)
    setMode(snapshot.available ? (value ? snapshot.chats[value] : snapshot.global) ?? 'inherit' : 'inherit')
    setStatus('')
  }

  async function save() {
    if (!snapshot.available || busy) return
    const value = scope.trim()
    const chatId = value ? Number(value) : undefined
    if (value && (!/^-?[1-9]\d*$/.test(value) || !Number.isSafeInteger(chatId))) {setStatus(t('请输入有效的 Telegram 聊天 ID。', 'Please enter a valid Telegram chat ID.')); return}
    setBusy(true)
    try {
      setSnapshot(await request<Snapshot>(endpoint, token, {method: 'PATCH', body: JSON.stringify({chatId, mode, revision: snapshot.revision})}))
      setStatus(t('已保存，立即生效。', 'Saved and applied immediately.'))
    } catch (error) {
      if (error instanceof ApiError && error.status === 409) {
        try {setSnapshot(await request<Snapshot>(endpoint, token))} catch { /* Keep the current form if refresh fails. */ }
        setStatus(t('配置已变更，请核对后再保存。', 'Settings changed elsewhere. Review and save again.'))
      } else setStatus(t('保存失败，原设置未变更。', 'Save failed. Existing settings unchanged.'))
    } finally {setBusy(false)}
  }

  const globalEnvLocked = snapshot.available && snapshot.envOverridden && scope.trim() === ''
  return <section className="flex flex-col gap-3">
    <div className="flex items-center gap-1.5">
      <h3 className="text-sm font-medium text-muted-foreground">{t('Telegram 展示覆盖', 'Telegram Display Overrides')}</h3>
      {globalEnvLocked && (
        <Badge variant="secondary" title={t('全局模式由环境变量 TELEGRAM_DISPLAY_MODE 提供', 'Global mode set by env TELEGRAM_DISPLAY_MODE')} className="h-4 px-1.5 text-[10px] font-normal">
          {t('环境变量', 'ENV')}
        </Badge>
      )}
    </div>
    {!snapshot.available ? <p className="text-xs text-muted-foreground">{t('绑定 Telegram 后可用', 'Available after connecting Telegram')}</p> : <>
      <div className="flex flex-wrap items-end gap-2">
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="display-chat-id">{t('聊天 ID（留空为全局）', 'Chat ID (empty = global)')}</Label>
          <Input id="display-chat-id" value={scope} maxLength={17} disabled={busy} placeholder={t('留空编辑全局', 'Global')} onChange={e => choose(e.target.value)} />
        </div>
        <OptionPicker
          value={mode}
          disabled={busy || globalEnvLocked}
          ariaLabel={t('展示模式', 'Display mode')}
          size="sm"
          options={Object.entries(modes).map(([key, label]) => ({value: key, label}))}
          onChange={value => setMode(value as Mode)}
        />
        <Button type="button" variant="outline" size="sm" disabled={busy || globalEnvLocked} onClick={() => void save()}>{t('保存', 'Save')}</Button>
      </div>
      <div className="flex flex-wrap gap-1">
        <Button type="button" variant="ghost" size="sm" disabled={busy} onClick={() => choose('')}>{t('全局：{mode}', 'Global: {mode}', {mode: modes[snapshot.global]})}</Button>
        {Object.entries(snapshot.chats).map(([id, value]) => <Button type="button" key={id} variant="ghost" size="sm" disabled={busy} onClick={() => choose(id)}>{id}: {modes[value]}</Button>)}
      </div>
    </>}
    {status && <p role="status" className="text-xs text-muted-foreground">{status}</p>}
  </section>
}
