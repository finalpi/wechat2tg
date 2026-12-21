import {useEffect,useState} from 'react'
import {Menu,Settings,Download,RefreshCw,LogOut,Maximize,Minimize,Languages} from 'lucide-react'
import {Button} from '@/components/ui/button'
import {ThemeToggle} from '@/components/theme-toggle'
import type {ThemeTransitionTrigger} from '@/lib/theme-system'
import {Dialog,DialogTrigger,DialogContent,DialogHeader,DialogTitle,DialogDescription,DialogClose} from '@/components/ui/dialog'
import {Alert,AlertDescription} from '@/components/ui/alert'
import type {usePwa} from '@/lib/use-pwa'
import {useI18n} from '@/lib/i18n'
import {TelegramHomeScreen} from './telegram-home-screen'

export function ChatMenu({theme,onToggleTheme,onManage,onLogout,miniApp,pwa}:{
  theme:'light'|'dark';onToggleTheme:(trigger?:ThemeTransitionTrigger)=>void;onManage:()=>void;onLogout:()=>void;miniApp:boolean;pwa:ReturnType<typeof usePwa>
}) {
  const {isEn, toggleLocale, t} = useI18n()
  const [help,setHelp] = useState(false)
  const [fullscreen,setFullscreen] = useState(Boolean(document.fullscreenElement))
  const [error,setError] = useState('')
  useEffect(()=>{const changed=()=>setFullscreen(Boolean(document.fullscreenElement));document.addEventListener('fullscreenchange',changed);return()=>document.removeEventListener('fullscreenchange',changed)},[])
  const toggleFullscreen = async()=>{
    try {if(document.fullscreenElement)await document.exitFullscreen();else await document.documentElement.requestFullscreen()}
    catch {setError(t('当前浏览器无法进入全屏，聊天专注模式仍可正常使用。', 'Fullscreen is unavailable in this browser; focus mode still works normally.'))}
  }
  return <Dialog><DialogTrigger asChild><Button variant="ghost" size="icon" aria-label={t('聊天菜单', 'Chat menu')}><Menu /></Button></DialogTrigger>
    <DialogContent><DialogHeader><DialogTitle>{t('快捷菜单', 'Quick Menu')}</DialogTitle><DialogDescription>{t('语言、主题切换、全屏与应用安装。', 'Language, theme, fullscreen, and app install.')}</DialogDescription></DialogHeader>
      <div className="flex flex-col gap-2">
        <DialogClose asChild><Button variant="outline" onClick={onManage}><Settings data-icon="inline-start" />{t('管理设置', 'Manage Settings')}</Button></DialogClose>
        <Button variant="outline" onClick={toggleLocale}><Languages data-icon="inline-start" />{isEn ? '语言：切换到中文' : 'Language: Switch to English'}</Button>
        <ThemeToggle theme={theme} onToggle={onToggleTheme} variant="outline" iconClassName="size-4" aria-label={t('切换主题', 'Toggle theme')}>{t('切换主题', 'Toggle Theme')}</ThemeToggle>
        {!miniApp && document.fullscreenEnabled && <Button variant="outline" onClick={()=>void toggleFullscreen()}>{fullscreen?<Minimize />:<Maximize />}{fullscreen?t('退出浏览器全屏', 'Exit Fullscreen'):t('浏览器全屏', 'Browser Fullscreen')}</Button>}
        {miniApp && <TelegramHomeScreen />}
        {!miniApp && !pwa.installed && <Button variant="outline" onClick={()=>{setHelp(true);void pwa.install().then(ok=>{if(ok)setHelp(false)})}}><Download data-icon="inline-start" />{t('安装应用', 'Install App')}</Button>}
        {!miniApp && pwa.installed && <p className="text-sm text-muted-foreground">{t('已在独立应用窗口中打开', 'Running in standalone app window')}</p>}
        {!miniApp && pwa.updateReady && <Button onClick={()=>void pwa.applyUpdate()}><RefreshCw data-icon="inline-start" />{t('更新应用', 'Update App')}</Button>}
        {help && <Alert><AlertDescription>{window.isSecureContext?t('Chrome / Edge 可从浏览器菜单安装。iPhone / iPad 请在 Safari 中点分享，再选择“添加到主屏幕”。安装后默认进入聊天。', 'Install from the browser menu in Chrome/Edge. On iPhone/iPad, tap Share in Safari and choose "Add to Home Screen".'):t('安装需要受信任的 HTTPS 地址。普通内网 HTTP 地址只能作为网页使用；请用已有的 HTTPS 入口打开。', 'Installation requires a trusted HTTPS URL. Plain HTTP origins work as a regular web page; open via HTTPS to install.')}</AlertDescription></Alert>}
        {(error || pwa.error) && <Alert variant="destructive"><AlertDescription>{error || pwa.error}</AlertDescription></Alert>}
        <Button variant="ghost" onClick={onLogout}><LogOut data-icon="inline-start" />{t('退出登录', 'Sign Out')}</Button>
      </div>
    </DialogContent>
  </Dialog>
}
