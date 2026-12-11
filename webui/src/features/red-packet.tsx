import {useEffect,useRef,useState} from 'react'
import {Gift} from 'lucide-react'
import {Button} from '@/components/ui/button'
import {Alert,AlertDescription} from '@/components/ui/alert'
import {Dialog,DialogContent,DialogDescription,DialogFooter,DialogHeader,DialogTitle} from '@/components/ui/dialog'
import {messagesApi,messageError,type ChatMessage,type RedPacketResult} from '@/lib/messages-api'
import {cn} from '@/lib/utils'

function resultText(result:RedPacketResult) {
  if(result.state === 'received')return `已确认领取 ¥${((result.amountFen || 0) / 100).toFixed(2)}`
  if(result.state === 'opening')return '正在处理，请勿重复打开。'
  if(result.state === 'unknown')return '领取结果未知，请到微信核实；不会自动重复请求。'
  if(result.state === 'unavailable')return result.reason === 'routeUnavailable' ? '当前协议未提供可用的红包领取路由，请在微信打开。' : '微信未确认领取成功，红包可能已领完或过期，请在微信查看。'
  return '打开前需要确认，领取到当前微信账号。'
}

export function RedPacket({token,message}:{token:string;message:ChatMessage}) {
  const packet = message.details?.redPacket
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
  return <div ref={target} aria-label="微信红包" className="w-[244px] max-w-full overflow-hidden rounded-[6px] border border-black/[0.06] bg-white shadow-sm dark:border-white/[0.08] dark:bg-[#242424]">
    <button
      type="button"
      disabled={busy || !packet?.canOpen || result?.canOpen === false}
      onClick={()=>void inspect(true)}
      className={cn(
        'flex w-full items-center gap-3 px-3.5 py-3 text-left text-white transition-opacity disabled:cursor-default',
        dimmed ? 'bg-[#F8CFA0] dark:bg-[#9C6C3B]' : 'bg-gradient-to-br from-[#FA9D3B] to-[#F38629] hover:brightness-[0.97]',
      )}
    >
      {image ? (
        <img src={image} alt="红包封面" className="size-10 shrink-0 rounded-[4px] object-cover ring-1 ring-white/25" onError={()=>setImage('')} />
      ) : (
        <span className="flex size-10 shrink-0 items-center justify-center rounded-[4px] bg-[#E54D42] text-[#FDE2A6] shadow-inner" aria-label="红包">
          <Gift className="size-5" />
        </span>
      )}
      <span className="flex min-w-0 flex-1 flex-col gap-0.5">
        <span className="truncate text-[14px] font-medium leading-5">{packet?.title || '恭喜发财，大吉大利'}</span>
        <span className="truncate text-[11.5px] text-white/85">
          {result ? resultText(result) : packet?.canOpen ? '点击领取红包' : '请在微信客户端查看'}
        </span>
      </span>
    </button>
    <div className="flex items-center justify-between gap-2 px-3 py-1.5 text-[11px] text-muted-foreground">
      <span>微信红包</span>
      {result && <button type="button" disabled={busy} onClick={()=>void inspect(false)} className="text-[11px] text-[#07C160] hover:underline disabled:opacity-50">刷新状态</button>}
    </div>
    {error && <div className="px-2.5 pb-2"><Alert variant="destructive" className="py-1.5"><AlertDescription className="text-xs">{error}</AlertDescription></Alert></div>}
    <Dialog open={open} onOpenChange={value=>{setOpen(value);if(!value)consent.current = ''}}>
      <DialogContent><DialogHeader><DialogTitle>确认打开红包</DialogTitle><DialogDescription>将尝试领取“{packet?.title || '微信红包'}”到当前登录的微信账号。这不是仅查看封面；结果未知时不会重复请求。确认两分钟内有效。</DialogDescription></DialogHeader>
        <DialogFooter><Button variant="outline" onClick={()=>{consent.current = '';setOpen(false)}}>取消</Button><Button disabled={busy} onClick={()=>void claim()}>确认打开并领取</Button></DialogFooter>
      </DialogContent>
    </Dialog>
  </div>
}
