import {useEffect,useLayoutEffect,useRef,useState} from 'react'
import {CfWechat} from '@/components/campfire-icons'
import {Spinner} from '@/components/ui/spinner'
import {messagesApi,type Article} from '@/lib/messages-api'
import {captureScrollAnchor,compensateScrollAnchorDelta,findMessageViewport,type ScrollAnchorSnapshot} from '@/lib/scroll-anchor'
import {cn} from '@/lib/utils'
import {useI18n} from '@/lib/i18n'
import {WechatH5Dialog,type WechatH5Target} from './wechat-h5-viewer'

function Cover({token,path,variant}:{token:string;path?:string;variant:'hero'|'compact'|'mini'}) {
  const host = useRef<HTMLDivElement>(null)
  const collapseAnchor = useRef<ScrollAnchorSnapshot | null>(null)
  const [visible,setVisible] = useState(false),[url,setUrl] = useState(''),[failed,setFailed] = useState(false)
  const valid = Boolean(path && /^\/api\/media\/article\/[1-9]\d*\/\d{1,2}$/.test(path))
  const markFailed = ()=>{
    if(variant==='hero')collapseAnchor.current = captureScrollAnchor(host.current)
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
  return <div
    ref={host}
    data-article-cover={variant==='hero'?'hero':'thumbnail'}
    aria-busy={!url}
    className={cn(
      'flex shrink-0 items-center justify-center overflow-hidden bg-muted',
      variant==='hero'
        ? 'aspect-[2.35/1] max-h-40 w-full rounded-[8px]'
        : variant==='compact'
          ? 'h-[68px] w-24 rounded-[8px]'
          : 'size-12 rounded-[6px]',
    )}
  >
    {url?<img src={url} alt="" decoding="async" className="size-full object-cover" onError={markFailed} />:<Spinner className="size-3.5" />}
  </div>
}
function link(value?:string) {
  try {const url = new URL(value || '');return ['http:','https:'].includes(url.protocol) && !url.username && !url.password ? url.href : undefined} catch {return undefined}
}

/** Compact, borderless Campfire-harmonious article bundle:
 *  - Single article uses a crisp horizontal thumbnail (keeps low-res covers sharp)
 *  - Multi-article bundles cap the lead hero cover inside the standard message width */
export function ArticleCards({token,articles}:{token:string;articles:Article[]}) {
  const {t} = useI18n()
  const [h5Target,setH5Target] = useState<WechatH5Target | null>(null)
  const single = articles.length === 1
  return <div className="flex min-w-0 flex-col" data-slot="article-bundle">
    {articles.map((article,index)=>{
      const href = link(article.url)
      const Wrapper = href?'a':'div'
      const title = article.title || article.url || t('文章', 'Article')
      const useHero = !single && index === 0
      return <section
        key={index}
        data-slot="article-item"
        className={cn('group/item relative', index > 0 && 'mt-2 border-t border-border/60 pt-2')}
      >
        <Wrapper
          href={href}
          aria-label={href?article.title || article.url:undefined}
          target={href?'_blank':undefined}
          rel={href?'noopener noreferrer':undefined}
          className={cn(
            'group/art -mx-1 rounded-[8px] px-1 py-0.5 outline-none transition-colors hover:bg-foreground/[0.04] focus-visible:ring-2 focus-visible:ring-ring',
            useHero ? 'flex flex-col gap-2' : 'flex items-start gap-3',
          )}
        >
          {useHero && <Cover key={article.coverPath} token={token} path={article.coverPath} variant="hero" />}
          <div className="flex min-w-0 flex-1 flex-col gap-1">
            <h4 className={cn('break-words font-semibold leading-snug text-foreground group-hover/art:underline', single || useHero ? 'text-[14px]' : 'text-[13px]')}>
              {title}
            </h4>
            {article.description && (
              <p className="line-clamp-2 whitespace-pre-wrap text-[12px] leading-relaxed text-muted-foreground">
                {article.description}
              </p>
            )}
          </div>
          {!useHero && <Cover key={article.coverPath} token={token} path={article.coverPath} variant={single ? 'compact' : 'mini'} />}
        </Wrapper>
        {href && (
          <button
            type="button"
            aria-label={t('站内打开', 'Open in built-in viewer')}
            title={t('站内打开', 'Open in built-in viewer')}
            className="absolute bottom-1 right-1 flex size-6 items-center justify-center rounded-full border border-border bg-background/95 text-muted-foreground opacity-0 shadow-2xs transition-opacity hover:text-foreground group-hover/item:opacity-100 focus-visible:opacity-100 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
            onClick={e => {e.preventDefault(); e.stopPropagation(); setH5Target({title,url:href})}}
          >
            <CfWechat className="size-3.5" />
          </button>
        )}
      </section>
    })}
    <WechatH5Dialog token={token} target={h5Target} onClose={()=>setH5Target(null)} />
  </div>
}
