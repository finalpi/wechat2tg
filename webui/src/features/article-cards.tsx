import {useEffect,useLayoutEffect,useRef,useState} from 'react'
import {Smartphone} from 'lucide-react'
import {Button} from '@/components/ui/button'
import {Card,CardHeader,CardTitle,CardDescription,CardContent} from '@/components/ui/card'
import {Separator} from '@/components/ui/separator'
import {Spinner} from '@/components/ui/spinner'
import {messagesApi,type Article} from '@/lib/messages-api'
import {captureScrollAnchor,compensateScrollAnchorDelta,findMessageViewport,type ScrollAnchorSnapshot} from '@/lib/scroll-anchor'
import {cn} from '@/lib/utils'
import {useI18n} from '@/lib/i18n'
import {WechatH5Dialog,type WechatH5Target} from './wechat-h5-viewer'

function Cover({token,path,hero}:{token:string;path?:string;hero:boolean}) {
  const host = useRef<HTMLDivElement>(null)
  const collapseAnchor = useRef<ScrollAnchorSnapshot | null>(null)
  const [visible,setVisible] = useState(false),[url,setUrl] = useState(''),[failed,setFailed] = useState(false)
  const valid = Boolean(path && /^\/api\/media\/article\/[1-9]\d*\/\d{1,2}$/.test(path))
  const markFailed = ()=>{
    if(hero)collapseAnchor.current = captureScrollAnchor(host.current)
    setFailed(true)
  }
  useLayoutEffect(()=>{
    if(!failed || !collapseAnchor.current)return
    const snap = collapseAnchor.current
    collapseAnchor.current = null
    compensateScrollAnchorDelta(snap, -snap.height)
  },[failed])
  useEffect(()=>{
    if(!valid || !host.current)return
    if(!('IntersectionObserver' in window)){setVisible(true);return}
    const viewport = findMessageViewport(host.current)
    const observer = new IntersectionObserver(entries=>{if(entries.some(entry=>entry.isIntersecting)){setVisible(true);observer.disconnect()}},{root:viewport,rootMargin:'600px 0px 400px 0px'})
    observer.observe(host.current)
    return()=>observer.disconnect()
  },[valid,path])
  useEffect(()=>{
    if(!valid || !visible)return
    const controller = new AbortController()
    let objectUrl = ''
    setUrl('');setFailed(false);collapseAnchor.current = null
    messagesApi.blob(token,path!,controller.signal).then(blob=>{
      if(controller.signal.aborted)return
      objectUrl = URL.createObjectURL(blob);setUrl(objectUrl)
    }).catch(()=>{if(!controller.signal.aborted)markFailed()})
    return()=>{controller.abort();if(objectUrl)URL.revokeObjectURL(objectUrl)}
  },[token,path,valid,visible])
  if(!valid || failed)return null
  return <div ref={host} data-article-cover={hero?'hero':'thumbnail'} aria-busy={!url} className={cn('flex items-center justify-center overflow-hidden bg-muted',hero?'aspect-[2.35/1] w-full':'size-20 shrink-0 rounded-lg')}>
    {url?<img src={url} alt="" decoding="async" className="size-full object-cover" onError={markFailed} />:<Spinner />}
  </div>
}
function link(value?:string) {
  try {const url = new URL(value || '');return ['http:','https:'].includes(url.protocol) && !url.username && !url.password ? url.href : undefined} catch {return undefined}
}

/** WeChat-style article bundle, without invented counters or remote browser requests. */
export function ArticleCards({token,articles}:{token:string;articles:Article[]}) {
  const {t} = useI18n()
  const [h5Target,setH5Target] = useState<WechatH5Target | null>(null)
  return <Card className="overflow-hidden" data-slot="article-bundle">
    <CardContent className="p-0">
      {articles.map((article,index)=>{
        const href = link(article.url),Wrapper = href?'a':'div',title = article.title || article.url || t('文章', 'Article')
        return <section key={index} data-slot="article-item">
          {index>0 && <Separator />}
          <Wrapper href={href} aria-label={href?article.title || article.url:undefined} target={href?'_blank':undefined} rel={href?'noopener noreferrer':undefined}
            className={cn('outline-none transition-colors hover:bg-muted/30 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring',index===0?'block':'flex items-center gap-4 p-4')}>
            {index===0 && <Cover key={article.coverPath} token={token} path={article.coverPath} hero />}
            <CardHeader className={cn('min-w-0 flex-1',index===0?'gap-2 p-4 pb-2.5':'gap-2 p-0')}>
              <CardTitle variant="article" className="break-words">{title}</CardTitle>
              {article.description && <CardDescription className="line-clamp-2 whitespace-pre-wrap">{article.description}</CardDescription>}
            </CardHeader>
            {index>0 && <Cover key={article.coverPath} token={token} path={article.coverPath} hero={false} />}
          </Wrapper>
          {href && (
            <div className={cn('flex items-center justify-end px-3 pb-2.5',index>0 && 'pt-0')}>
              <Button
                type="button"
                variant="ghost"
                size="sm"
                className="h-6 rounded-lg px-2 text-[11px] text-muted-foreground hover:text-primary"
                onClick={()=>setH5Target({title,url:href})}
              >
                <Smartphone data-icon="inline-start" className="size-3" />
                {t('微信模拟打开', 'Open in WeChat View')}
              </Button>
            </div>
          )}
        </section>
      })}
    </CardContent>
    <WechatH5Dialog token={token} target={h5Target} onClose={()=>setH5Target(null)} />
  </Card>
}
