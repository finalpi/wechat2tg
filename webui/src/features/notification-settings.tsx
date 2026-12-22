import {Volume2} from 'lucide-react'
import {CfBell, CfBellAlert, CfBellOff} from '@/components/campfire-icons'
import {Button} from '@/components/ui/button'
import {Switch} from '@/components/ui/switch'
import {Label} from '@/components/ui/label'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {Badge} from '@/components/ui/badge'
import {Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle, DialogTrigger} from '@/components/ui/dialog'
import type {useBrowserNotifications} from '@/lib/browser-notifications'
import {useI18n} from '@/lib/i18n'
import {cn} from '@/lib/utils'

export function NotificationSettingsDialog({
  notifications,
  rail = false,
}: {
  notifications: ReturnType<typeof useBrowserNotifications>
  rail?: boolean
}) {
  const {t} = useI18n()
  const {prefs, permission, active, feedback, secureContext, supported} = notifications
  const statusBadge = !supported
    ? t('浏览器不支持', 'Unsupported')
    : !secureContext
      ? t('需要 HTTPS', 'HTTPS required')
      : permission === 'denied'
        ? t('已被拦截', 'Blocked')
        : active
          ? t('已开启', 'Enabled')
          : t('未开启', 'Off')

  return (
    <Dialog>
      <DialogTrigger asChild>
        <Button
          variant="ghost"
          size="icon"
          aria-label={t('浏览器消息通知', 'Browser notifications')}
          title={active ? t('浏览器通知已开启（点击设置）', 'Notifications enabled (click to configure)') : t('开启浏览器消息通知', 'Enable browser notifications')}
          className={cn(
            'relative shrink-0',
            rail
              ? 'size-10 rounded-[12px] border border-transparent text-muted-foreground hover:bg-muted hover:text-foreground'
              : 'rounded-full',
            rail && active && 'text-foreground',
          )}
        >
          {active ? <CfBellAlert className={rail ? 'size-[19px]' : 'size-[17px]'} /> : permission === 'denied' ? <CfBellOff className={rail ? 'size-[19px]' : 'size-[17px]'} /> : <CfBell className={rail ? 'size-[19px]' : 'size-[17px]'} />}
          {active && (
            <span
              aria-hidden="true"
              className="absolute right-2 top-2 size-2 rounded-full bg-success ring-2 ring-sidebar"
            />
          )}
        </Button>
      </DialogTrigger>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <div className="flex items-center gap-2">
            <DialogTitle>{t('浏览器消息通知', 'Browser Notifications')}</DialogTitle>
            <Badge variant={active ? 'default' : 'secondary'}>{statusBadge}</Badge>
          </div>
          <DialogDescription>
            {t('收到新微信消息时在桌面弹出系统通知，点击通知可直接跳转到对应会话。', 'Show desktop alerts for incoming WeChat messages and jump straight to the chat on click.')}
          </DialogDescription>
        </DialogHeader>

        <div className="flex flex-col gap-4 py-1">
          <div className="flex items-center justify-between gap-3 rounded-lg border bg-muted/30 px-3.5 py-3">
            <div className="flex flex-col gap-0.5">
              <Label htmlFor="wx-notify-enabled" className="text-sm font-medium">{t('启用桌面消息通知', 'Enable desktop notifications')}</Label>
              <span className="text-xs text-muted-foreground">{t('默认在后台或查看其他会话时提醒，不打扰当前对话。', 'Alerts when tab is in background or viewing another chat.')}</span>
            </div>
            <Switch
              id="wx-notify-enabled"
              checked={active}
              onCheckedChange={checked => {
                if (checked) void notifications.enable()
                else notifications.disable()
              }}
            />
          </div>

          <div className="flex items-center justify-between gap-3 px-1">
            <div className="flex items-center gap-2">
              <Volume2 className="size-4 text-muted-foreground" />
              <div className="flex flex-col">
                <Label htmlFor="wx-notify-sound" className="text-sm">{t('消息提示音', 'Notification sound')}</Label>
                <span className="text-xs text-muted-foreground">{t('收到新消息时播放轻柔提示音', 'Play a soft chime when new messages arrive')}</span>
              </div>
            </div>
            <Switch
              id="wx-notify-sound"
              checked={prefs.sound}
              onCheckedChange={sound => notifications.update({sound})}
            />
          </div>

          <div className="flex items-center justify-between gap-3 px-1">
            <div className="flex flex-col">
              <Label htmlFor="wx-notify-foreground" className="text-sm">{t('当前窗口前台也提醒', 'Notify when chat is active')}</Label>
              <span className="text-xs text-muted-foreground">{t('即使正在浏览当前会话也弹出通知', 'Show notifications even for the currently open chat')}</span>
            </div>
            <Switch
              id="wx-notify-foreground"
              checked={prefs.notifyWhenActive}
              onCheckedChange={notifyWhenActive => notifications.update({notifyWhenActive})}
            />
          </div>

          {!secureContext && (
            <Alert>
              <AlertDescription className="text-xs">
                {t('当前为非 HTTPS 地址，浏览器限制弹窗权限；页签标题未读数与会话列表红点仍会实时提醒。建议通过 HTTPS 或 localhost 访问以解锁系统弹窗。', 'Non-HTTPS origin restricts browser notifications; tab unread counts and badges still update live. Open via HTTPS or localhost to enable system alerts.')}
              </AlertDescription>
            </Alert>
          )}

          {feedback && (
            <Alert>
              <AlertDescription className="text-xs">{feedback}</AlertDescription>
            </Alert>
          )}

          <div className="flex justify-end gap-2 pt-1">
            <Button variant="outline" size="sm" onClick={() => void notifications.sendTest()}>
              {t('发送测试通知', 'Send Test Notification')}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  )
}
