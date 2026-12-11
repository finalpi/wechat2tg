import {Bell, BellOff, BellRing, Volume2} from 'lucide-react'
import {Button} from '@/components/ui/button'
import {Switch} from '@/components/ui/switch'
import {Label} from '@/components/ui/label'
import {Alert, AlertDescription} from '@/components/ui/alert'
import {Badge} from '@/components/ui/badge'
import {Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle, DialogTrigger} from '@/components/ui/dialog'
import type {useBrowserNotifications} from '@/lib/browser-notifications'
import {cn} from '@/lib/utils'

export function NotificationSettingsDialog({
  notifications,
  rail = false,
}: {
  notifications: ReturnType<typeof useBrowserNotifications>
  rail?: boolean
}) {
  const {prefs, permission, active, feedback, secureContext, supported} = notifications
  const statusBadge = !supported
    ? '浏览器不支持'
    : !secureContext
      ? '需要 HTTPS'
      : permission === 'denied'
        ? '已被拦截'
        : active
          ? '已开启'
          : '未开启'

  return (
    <Dialog>
      <DialogTrigger asChild>
        <Button
          variant="ghost"
          size="icon"
          aria-label="浏览器消息通知"
          title={active ? '浏览器通知已开启（点击设置）' : '开启浏览器消息通知'}
          className={cn(
            'relative shrink-0 rounded-xl',
            rail && 'size-10 text-muted-foreground hover:bg-sidebar-accent hover:text-foreground',
            rail && active && 'bg-primary/15 text-primary ring-1 ring-primary/25 hover:bg-primary/20 hover:text-primary',
          )}
        >
          {active ? <BellRing className="size-[18px]" /> : permission === 'denied' ? <BellOff className="size-[18px]" /> : <Bell className="size-[18px]" />}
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
            <DialogTitle>浏览器消息通知</DialogTitle>
            <Badge variant={active ? 'default' : 'secondary'}>{statusBadge}</Badge>
          </div>
          <DialogDescription>
            收到新微信消息时在桌面弹出系统通知，点击通知可直接跳转到对应会话。
          </DialogDescription>
        </DialogHeader>

        <div className="flex flex-col gap-4 py-1">
          <div className="flex items-center justify-between gap-3 rounded-lg border bg-muted/30 px-3.5 py-3">
            <div className="flex flex-col gap-0.5">
              <Label htmlFor="wx-notify-enabled" className="text-sm font-medium">启用桌面消息通知</Label>
              <span className="text-xs text-muted-foreground">默认在后台或查看其他会话时提醒，不打扰当前对话。</span>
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
                <Label htmlFor="wx-notify-sound" className="text-sm">消息提示音</Label>
                <span className="text-xs text-muted-foreground">收到新消息时播放轻柔提示音</span>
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
              <Label htmlFor="wx-notify-foreground" className="text-sm">当前窗口前台也提醒</Label>
              <span className="text-xs text-muted-foreground">即使正在浏览当前会话也弹出通知</span>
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
                当前为非 HTTPS 地址，浏览器限制弹窗权限；页签标题未读数与会话列表红点仍会实时提醒。建议通过 HTTPS 或 localhost 访问以解锁系统弹窗。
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
              发送测试通知
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  )
}
