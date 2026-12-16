import {useEffect,useRef,useState} from 'react'
import {Download} from 'lucide-react'
import {Button} from '@/components/ui/button'
import {Alert,AlertDescription} from '@/components/ui/alert'
import {loadTelegramSDK} from '@/lib/telegram-mini-app'
import {createTelegramHomeScreen,initialHomeScreenState} from '@/lib/telegram-home-screen'
import {useI18n} from '@/lib/i18n'

export function TelegramHomeScreen() {
  const {t} = useI18n()
  const [state,setState] = useState(initialHomeScreenState)
  const controller = useRef<ReturnType<typeof createTelegramHomeScreen>|undefined>(undefined)
  useEffect(()=>{
    let disposed = false
    loadTelegramSDK().then(app=>{
      if(disposed)return
      controller.current = createTelegramHomeScreen(app,setState)
    }).catch(()=>{if(!disposed)setState({status:'unsupported',checking:false,pending:false,message:t('Telegram 接口不可用，请关闭后从机器人菜单重新打开。', 'Telegram SDK unavailable. Close and reopen from the bot menu.')})})
    return()=>{disposed = true;controller.current?.dispose();controller.current = undefined}
  },[t])
  const disabled = state.checking || state.pending || state.status === 'added' || state.status === 'unsupported'
  return <>
    <Button variant="outline" disabled={disabled} onClick={()=>controller.current?.add()}><Download data-icon="inline-start" />{state.status === 'added' ? t('已添加到主屏幕', 'Added to Home Screen') : t('添加到主屏幕', 'Add to Home Screen')}</Button>
    {state.message && <Alert><AlertDescription aria-live="polite">{state.message}</AlertDescription></Alert>}
  </>
}
