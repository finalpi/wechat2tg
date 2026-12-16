import {useEffect,useRef,useState} from 'react'
import {Gift} from 'lucide-react'
import {Button} from '@/components/ui/button'
import {Alert,AlertDescription} from '@/components/ui/alert'
import {Dialog,DialogContent,DialogDescription,DialogFooter,DialogHeader,DialogTitle} from '@/components/ui/dialog'
import {messagesApi,messageError,type ChatMessage,type RedPacketResult} from '@/lib/messages-api'
import {useI18n} from '@/lib/i18n'
import {cn} from '@/lib/utils'

export function RedPacket({token,message}:{token:string;message:ChatMessage}) {
  const {t} = useI18n()
  const packet = message.details?.redPacket
  const resultText = (result:RedPacketResult) => {
    if(result.state === 'received')return t('已领取 ¥{amount}', 'Claimed ¥{amount}', {amount: ((result.amountFen || 0) / 100).toFixed(2)})
    if(result.state === 'opening')return t('正在领取…', 'Opening…')
    if(result.state === 'unknown')return t('领取状态待确认，请在微信查看', 'Status unconfirmed; check WeChat')
    if(result.state === 'unavailable')return result.reason === 'routeUnavailable' ? t('请在微信客户端领取', 'Please claim in WeChat') : t('红包已领完或已过期', 'Red packet claimed or expired')
    return t('点击领取到当前微信账号', 'Click to claim into your WeChat account')
  }
  const [image,setImage] = useState(''),[error,setError] = useState(''),[busy,setBusy] = useState(false),[open,setOpen] = useState(false)
  const [result,setResult] = useState<RedPacketResult|null>(null)
  const target = useRef<HTMLDivElement>(null),active = useRef(true),inFlight = useRef(false),consent = useRef('')
  useEffect(()=>{active.current = true;return()=>{active.current = false}},[])
  useEffect(()=>{
    const controller = new AbortController()
    let objectUrl = '',started = false
    setImage('')
    const load = ()=>{
      if(started || !packet?.coverPath)return
      started = true
      messagesApi.blob(token,`/api/media/red-packet/${message.id}`,controller.signal).then(blob=>{
        if(controller.signal.aborted)return
        objectUrl = URL.createObjectURL(blob);setImage(objectUrl)
      }).catch(()=>undefined)
    }
    const observer = typeof IntersectionObserver === 'undefined' ? undefined : new IntersectionObserver(entries=>{if(entries.some(entry=>entry.isIntersecting))load()},{rootMargin:'200px'})
    if(observer && target.current)observer.observe(target.current);else load()
    return()=>{observer?.disconnect();controller.abort();if(objectUrl)URL.revokeObjectURL(objectUrl)}
  },[token,message.id,packet?.coverPath])
  const inspect = async(showConfirmation:boolean)=>{
    if(inFlight.current)return
    inFlight.current = true;setBusy(true);setError('')
    try {
      const value = await messagesApi.redPacket(token,message.id)
      if(active.current){setResult(value);if(showConfirmation && value.canOpen && value.confirmation){consent.current = value.confirmation;setOpen(true)}}
    } catch(e){if(active.current)setError(messageError(e))}
    finally{inFlight.current = false;if(active.current)setBusy(false)}
  }
  const claim = async()=>{
    if(inFlight.current || !consent.current)return
    const confirmation = consent.current
    consent.current = '';inFlight.current = true;setOpen(false);setBusy(true);setError('');setResult({state:'opening',canOpen:false})
    try {const value = await messagesApi.openRedPacket(token,message.id,confirmation);if(active.current)setResult(value)}
    catch(e){if(active.current){setResult({state:'unknown',canOpen:false});setError(messageError(e))}}
    finally{inFlight.current = false;if(active.current)setBusy(false)}
  }
  const dimmed = !packet?.canOpen || result?.state === 'received' || result?.canOpen === false
  return <div ref={target} aria-label={t('微信红包', 'WeChat Red Packet')} className="w-64 max-w-full overflow-hidden rounded-2xl border border-border/80 bg-card shadow-xs ring-1 ring-border/70">
    <button
      type="button"
      disabled={busy || !packet?.canOpen || result?.canOpen === false}
      onClick={()=>void inspect(true)}
      className={cn(
        'flex w-full cursor-pointer items-center gap-3 px-3.5 py-3 text-left transition-all duration-150 active:scale-[0.985] disabled:pointer-events-none disabled:cursor-default',
        dimmed
          ? 'bg-[#FA9D3B]/35 text-foreground dark:bg-[#F38629]/30 dark:text-foreground'
          : 'bg-[#FA9D3B] text-white hover:bg-[#F38629]',
      )}
    >
      {image ? (
        <img src={image} alt={t('红包封面', 'Red packet cover')} className="size-10 shrink-0 rounded-xl object-cover ring-1 ring-border/50" onError={()=>setImage('')} />
      ) : (
        <span className="flex size-10 shrink-0 items-center justify-center rounded-xl bg-destructive text-destructive-foreground shadow-xs" aria-label={t('红包', 'Red Packet')}>
          <Gift className="size-5" />
        </span>
      )}
      <span className="flex min-w-0 flex-1 flex-col gap-0.5">
        <span className="truncate text-sm font-medium leading-5">{packet?.title || t('恭喜发财，大吉大利', 'Best wishes & prosperity')}</span>
        <span className="truncate text-xs opacity-85">
          {result ? resultText(result) : packet?.canOpen ? t('点击领取红包', 'Tap to claim') : t('请在微信客户端查看', 'View in WeChat')}
        </span>
      </span>
    </button>
    <div className="flex items-center justify-between gap-2 px-3.5 py-1.5 text-[11px] text-muted-foreground">
      <span>{t('微信红包', 'WeChat Red Packet')}</span>
      {result && <button type="button" disabled={busy} onClick={()=>void inspect(false)} className="text-[11px] text-primary hover:underline disabled:opacity-50">{t('刷新状态', 'Refresh')}</button>}
    </div>
    {error && <div className="px-2.5 pb-2"><Alert variant="destructive" className="py-1.5"><AlertDescription className="text-xs">{error}</AlertDescription></Alert></div>}
    <Dialog open={open} onOpenChange={value=>{setOpen(value);if(!value)consent.current = ''}}>
      <DialogContent><DialogHeader><DialogTitle>{t('领取微信红包', 'Claim WeChat Red Packet')}</DialogTitle><DialogDescription>{t('将「{title}」领取到当前微信账号。', 'Claim "{title}" into your current WeChat account.', {title: packet?.title || t('微信红包', 'WeChat Red Packet')})}</DialogDescription></DialogHeader>
        <DialogFooter><Button variant="outline" onClick={()=>{consent.current = '';setOpen(false)}}>{t('取消', 'Cancel')}</Button><Button disabled={busy} onClick={()=>void claim()}>{t('确认打开并领取', 'Open & Claim')}</Button></DialogFooter>
      </DialogContent>
    </Dialog>
  </div>
}
