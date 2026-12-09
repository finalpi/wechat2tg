import {randomBytes} from 'node:crypto'
import type {Context,Telegraf} from 'telegraf'
import {MomentsArchive,MomentsContact} from './MomentsArchive'
import {downloadMomentPhotos,fetchMomentsPage,momentsContactId,MomentsReadError} from './WechatMoments'
import type {Moment,MomentsSession} from './WechatMoments'
import {articleMessageRejected} from '../util/TelegramArticleMessage'
import {htmlToRichHtml} from '../util/TelegramRichCard'
import {formatTelegramTimeHtml} from '../util/TelegramTime'
import {momentsScope as scope,syncMoments} from './MomentsSync'
import type {MomentsCheckpoint} from './MomentsSync'
import {getTelegramThreadId} from '../util/TelegramTopicUtils'
import {runWithRawWechatContent} from '../util/BotUiEmoji'

type Button = {text:string;callback_data:string;style?:'primary'|'success'|'danger'}
type DisplayedMessage = {messageId:number;kind:'text'|'photo'|'rich';extraIds?:number[]}
type Online = {
    kind:'online'
    contact:MomentsContact
    posts:Moment[]
    index:number
    photoIndex:number
    cursor?:string
    md5:string
    tip:string
    photos:Map<string,Buffer[]>
}
type Reader = {kind:'archive';contact:MomentsContact;offset:number;photoIndex:number}
type Screen = Online | Reader | {kind:'settings'|'confirm';contact:MomentsContact}
    | {kind:'resume';contact:MomentsContact;checkpoint:MomentsCheckpoint}
type Destination = {chatId:number;threadId?:number;boundId:string}
type Delivery = {telegram:Context['telegram'];destination:Destination;active:()=>Promise<boolean>}
type Ticket = {session:MomentsSession;destination:Destination;screen:Screen;displayed?:DisplayedMessage;expires:number}
type Dependencies = {
    session:()=>Promise<MomentsSession|undefined>
    boundContact:(ctx:Context)=>Promise<MomentsContact|undefined>
    archive?:MomentsArchive
    fetchPage?:typeof fetchMomentsPage
    photos?:typeof downloadMomentPhotos
    rich?:{allowed:(chatId:number)=>boolean;rejected:(chatId:number)=>void}
}
const escape = (value:string)=>value.replace(/&/g,'&amp;').replace(/</g,'&lt;').replace(/>/g,'&gt;')
const label = (contact:MomentsContact)=>contact.name.replace(/\s+/g,' ').trim().slice(0,48) || contact.id.slice(0,48)
const sameSession = (a:MomentsSession|undefined,b:MomentsSession|undefined)=>Boolean(a && b && a.owner === b.owner && a.account === b.account && a.baseURL === b.baseURL)
const isGroup = (ctx:Context)=>ctx.chat?.type === 'group' || ctx.chat?.type === 'supergroup'
const thread = (ctx:Context)=>getTelegramThreadId(ctx.message ?? ctx.callbackQuery?.message)
const pad2 = (value:number)=>String(value).padStart(2,'0')
const messageIdOf = (value:unknown):number|undefined=>{
    const id = (value as {message_id?:unknown}|undefined)?.message_id
    return typeof id === 'number' && Number.isSafeInteger(id) && id > 0 ? id : undefined
}
const telegramError = (error:unknown):{code?:number;description:string}=>{
    const response = (error as {response?:{error_code?:number;description?:string}})?.response ?? (error as {error_code?:number;description?:string})
    return {
        code:typeof response?.error_code === 'number' ? response.error_code : undefined,
        description:typeof response?.description === 'string' ? response.description : '',
    }
}
const isNotModifiedError = (error:unknown)=>{
    const {code,description} = telegramError(error)
    return code === 400 && /message is not modified/i.test(description)
}
const isUneditableError = (error:unknown)=>{
    const {code,description} = telegramError(error)
    return code === 400 && /message to edit not found|message (?:can't|cannot|can not) be edited|message was deleted|there is no text in the message to edit|there is no media in the message to edit/i.test(description)
}

type PostProgress = {current:number;total:number;hasMore?:boolean}
type PostView = {
    post:Moment
    images:Buffer[]
    expected:number
    photoIndex?:number
    progress?:PostProgress
    archived?:boolean
    notes?:string[]
}
const postTitle = (view:PostView)=>`${view.post.name} · ${view.archived ? '本地归档' : '朋友圈'}`
const postDate = (post:Moment)=>{
    const d = new Date(post.time * 1000)
    return `${d.getFullYear()}-${pad2(d.getMonth() + 1)}-${pad2(d.getDate())} ${pad2(d.getHours())}:${pad2(d.getMinutes())}`
}
const progressLabel = (progress?:PostProgress)=>progress ? `${progress.current}/${progress.total}${progress.hasMore ? '+' : ''}` : ''
const postMetaLine = (view:PostView)=>{
    const progress = progressLabel(view.progress)
    return progress ? `${postDate(view.post)} · 第 ${progress} 条` : postDate(view.post)
}
const postMetaLineHtml = (view:PostView)=>{
    const dateHtml = formatTelegramTimeHtml(view.post.time,postDate(view.post),'dt')
    const progress = progressLabel(view.progress)
    return progress ? `${dateHtml} · 第 ${progress} 条` : dateHtml
}
const postStats = (view:PostView,sent:number,singlePhotoIndex?:number)=>{
    const {post,expected} = view
    let photoPart = ''
    if(expected) {
        if(singlePhotoIndex !== undefined && sent > 1)photoPart = `  ·  图片 ${singlePhotoIndex + 1}/${sent}${sent < expected ? `（共 ${expected} 张）` : ''}`
        else photoPart = `  ·  图片 ${sent}/${expected}`
    }
    return `赞 ${post.likes}  ·  评论 ${post.comments}${photoPart}`
}
const postNotes = (view:PostView)=>[...(view.post.otherMedia ? ['另有暂不支持预览的附件。'] : []),...(view.notes || [])]

function truncateHtmlEscaped(escaped:string,budget:number):string {
    if(escaped.length <= budget)return escaped
    const max = Math.max(0,budget - 1)
    let cut = escaped.slice(0,max)
    const amp = cut.lastIndexOf('&')
    if(amp >= 0 && !cut.slice(amp).includes(';'))cut = cut.slice(0,amp)
    if(cut.length > 0 && cut.charCodeAt(cut.length - 1) >= 0xd800 && cut.charCodeAt(cut.length - 1) <= 0xdbff)cut = cut.slice(0,-1)
    return cut + '…'
}

export function momentHtml(view:PostView,sent:number,maxLength = 4096,singlePhotoIndex?:number):string {
    const header = `<b>${escape(postTitle(view))}</b>\n${postMetaLineHtml(view)}`
    const notes = postNotes(view).map(note=>`\n${escape(note)}`).join('')
    const footer = `\n\n${postStats(view,sent,singlePhotoIndex)}${notes}`
    if(!view.post.text)return `${header}${footer}`
    const wrapper = '\n\n<blockquote></blockquote>'
    const budget = Math.max(0,maxLength - header.length - footer.length - wrapper.length)
    const escaped = truncateHtmlEscaped(escape(view.post.text),budget)
    return `${header}\n\n<blockquote>${escaped}</blockquote>${footer}`
}

export function momentRichPayload(view:PostView):Record<string,unknown> {
    const attachments:Record<string,unknown> = {}
    const media:Array<{id:string;media:{type:'photo';media:string}}> = []
    const photoTags:string[] = []
    view.images.forEach((source,index)=>{
        const id = `moment_${index}`
        attachments[id] = {source,filename:`moment-${index + 1}.jpg`}
        media.push({id,media:{type:'photo',media:`attach://${id}`}})
        photoTags.push(`<img src="tg://photo?id=${id}"/>`)
    })
    const blocks:string[] = [
        `<h4><b>${escape(postTitle(view))}</b></h4>`,
        `<footer>${postMetaLineHtml(view)}</footer>`,
        '<hr/>',
    ]
    if(view.post.text)blocks.push(`<p>${escape(view.post.text).replace(/\n/g,'<br>')}</p>`)
    if(photoTags.length === 1)blocks.push(photoTags[0])
    else if(photoTags.length > 1)blocks.push(`<tg-collage>${photoTags.join('')}</tg-collage>`)
    blocks.push(`<footer>${escape(postStats(view,photoTags.length))}</footer>`)
    for(const note of postNotes(view))blocks.push(`<footer>${escape(note)}</footer>`)
    const rich = {html:blocks.join('\n'),...(media.length ? {media} : {}),skip_entity_detection:true}
    // Telegraf needs an explicit JSON field for multipart requests. Text-only
    // requests are JSON and can pass the rich message as an object.
    return {...attachments,rich_message:media.length ? JSON.stringify(rich) : rich}
}

export class MomentsTelegram {
    private tickets = new Map<string,Ticket>()
    private busy = new Set<number>()
    private archive:MomentsArchive
    private jobs = new Set<string>()
    private checkingDaily = false
    constructor(private deps:Dependencies) {}
    private store() {return this.archive ||= this.deps.archive || new MomentsArchive()}
    private ownerContext(ctx:Context,session:MomentsSession) {
        return ctx.from?.id === session.owner && (isGroup(ctx) || (ctx.chat?.type === 'private' && ctx.chat.id === session.owner))
    }
    private delivery(ctx:Context,expected:MomentsSession,destination:Destination):Delivery {
        return {telegram:ctx.telegram,destination,active:async()=>{
            const current = await this.deps.session()
            if(!sameSession(current,expected) || !this.ownerContext(ctx,current)
                || ctx.chat?.id !== destination.chatId || thread(ctx) !== destination.threadId)return false
            // A card can only act on the individual still bound to this chat/topic.
            return (await this.deps.boundContact(ctx))?.id === destination.boundId
        }}
    }
    private async cleanupMessages(to:Delivery,ids:number[]) {
        if(!ids.length || typeof to.telegram.deleteMessage !== 'function')return
        const {chatId} = to.destination
        for(const id of ids) {
            if(!Number.isSafeInteger(id) || id <= 0)continue
            await to.telegram.deleteMessage(chatId,id).catch(()=>undefined)
        }
    }
    private saveTicket(token:string,session:MomentsSession,destination:Destination,screen:Screen,displayed?:DisplayedMessage) {
        for(const [key,value] of this.tickets)if(value.expires <= Date.now())this.tickets.delete(key)
        if(this.tickets.size >= 32)this.tickets.delete(this.tickets.keys().next().value)
        this.tickets.set(token,{session,destination,screen,displayed,expires:Date.now() + 20 * 60 * 1000})
    }
    private async show(
        to:Delivery,
        session:MomentsSession,
        screen:Screen,
        content:string | PostView,
        keys:(key:string,mode:{rich:boolean})=>Button[][],
        previous?:DisplayedMessage,
    ):Promise<DisplayedMessage|undefined> {
        const token = randomBytes(12).toString('hex'),active = to.active
        const {chatId,threadId} = to.destination
        if(!await active())return undefined
        let displayed:DisplayedMessage|undefined
        let richSent = false
        const richAllowedForPost = this.deps.rich?.allowed(chatId) ?? true
        const richAllowedForText = this.deps.rich?.allowed(chatId) === true
        const runDelivery = <T>(fn: () => Promise<T>): Promise<T> =>
            typeof content !== 'string' ? runWithRawWechatContent(fn) : fn()
        return runDelivery(async () => {
        if((typeof content !== 'string' && richAllowedForPost) || (typeof content === 'string' && richAllowedForText)) {
            const richMarkup = {inline_keyboard:keys(token,{rich:true}).filter(row=>row.length)}
            const isRichTextOnly = typeof content === 'string' || content.images.length === 0
            const richPayload = typeof content === 'string'
                ? {rich_message:{html:htmlToRichHtml(content),skip_entity_detection:true}}
                : momentRichPayload(content)
            let tryEditRich = Boolean(isRichTextOnly && previous?.kind === 'rich' && previous.messageId > 0)
            for(let attempt = 0;attempt < 2;attempt++) {
                try {
                    if(tryEditRich && previous?.messageId) {
                        const edited = await to.telegram.callApi('editMessageText' as any,{
                            chat_id:chatId,message_id:previous.messageId,reply_markup:richMarkup,rich_message:richPayload.rich_message,
                        } as any)
                        richSent = true
                        displayed = {messageId:messageIdOf(edited) ?? previous.messageId,kind:'rich'}
                        if(previous.extraIds?.length)await this.cleanupMessages(to,previous.extraIds)
                    } else {
                        const sent = await to.telegram.callApi('sendRichMessage' as any,{
                            chat_id:chatId,message_thread_id:threadId,protect_content:true,reply_markup:richMarkup,...richPayload,
                        } as any)
                        richSent = true
                        const sentId = messageIdOf(sent)
                        if(sentId)displayed = {messageId:sentId,kind:'rich'}
                        if(previous) {
                            const toDelete = [...(previous.extraIds || []),...(previous.messageId !== sentId ? [previous.messageId] : [])]
                            await this.cleanupMessages(to,toDelete)
                        }
                    }
                    break
                } catch(error) {
                    if(tryEditRich && isNotModifiedError(error)) {
                        richSent = true
                        displayed = {messageId:previous!.messageId,kind:'rich'}
                        break
                    }
                    if(tryEditRich && isUneditableError(error)) {
                        tryEditRich = false
                        continue
                    }
                    if(!articleMessageRejected(error))throw error // Ambiguous delivery is not safe to repeat.
                    this.deps.rich?.rejected(chatId)
                    break
                }
            }
        }
        if(!richSent) {
            const reply_markup = {inline_keyboard:keys(token,{rich:false}).filter(row=>row.length)}
            if(!await active())return undefined
            const hasImages = typeof content !== 'string' && content.images.length > 0
            const canUseSendPhoto = typeof to.telegram.sendPhoto === 'function'
            if(hasImages && canUseSendPhoto) {
                const photoIndex = Math.min(Math.max(0,content.photoIndex ?? 0),content.images.length - 1)
                const photo = content.images[photoIndex]
                const fullHtml = momentHtml(content,content.images.length,4096,photoIndex)
                if(fullHtml.length <= 1024) {
                    // Single photo card: edit in-place when previous message is also a photo card.
                    let edited = false
                    if(previous?.kind === 'photo' && previous.messageId > 0 && typeof to.telegram.editMessageMedia === 'function') {
                        try {
                            await to.telegram.editMessageMedia(chatId,previous.messageId,undefined,{
                                type:'photo',
                                media:{source:photo,filename:`moment-${photoIndex + 1}.jpg`},
                                caption:fullHtml,
                                parse_mode:'HTML',
                            },{reply_markup})
                            edited = true
                            displayed = {messageId:previous.messageId,kind:'photo'}
                            if(previous.extraIds?.length)await this.cleanupMessages(to,previous.extraIds)
                        } catch(error) {
                            if(isNotModifiedError(error)) {
                                edited = true
                                displayed = {messageId:previous.messageId,kind:'photo'}
                            } else if(!isUneditableError(error)) {
                                throw error
                            }
                        }
                    }
                    if(!edited) {
                        const sent = await to.telegram.sendPhoto(chatId,{source:photo,filename:`moment-${photoIndex + 1}.jpg`},{
                            message_thread_id:threadId,
                            caption:fullHtml,
                            parse_mode:'HTML',
                            protect_content:true,
                            reply_markup,
                        })
                        const sentId = messageIdOf(sent)
                        if(sentId)displayed = {messageId:sentId,kind:'photo'}
                        if(previous) {
                            const toDelete = [...(previous.extraIds || []),...(previous.messageId !== sentId ? [previous.messageId] : [])]
                            await this.cleanupMessages(to,toDelete)
                        }
                    }
                } else {
                    // Long caption (>1024 chars): send single photo + text card and clean up both on next navigation.
                    const photoSent = await to.telegram.sendPhoto(chatId,{source:photo,filename:`moment-${photoIndex + 1}.jpg`},{
                        message_thread_id:threadId,
                        protect_content:true,
                    }).catch(()=>undefined)
                    const photoId = messageIdOf(photoSent)
                    const textSent = await to.telegram.sendMessage(chatId,fullHtml,{
                        message_thread_id:threadId,
                        parse_mode:'HTML',
                        protect_content:true,
                        link_preview_options:{is_disabled:true},
                        reply_markup,
                    })
                    const textId = messageIdOf(textSent)
                    if(textId)displayed = {messageId:textId,kind:'text',extraIds:photoId ? [photoId] : undefined}
                    if(previous) {
                        const toDelete = [...(previous.extraIds || []),...(previous.messageId !== textId ? [previous.messageId] : [])]
                        await this.cleanupMessages(to,toDelete)
                    }
                }
            } else {
                const extraIds:number[] = []
                let html:string
                if(typeof content === 'string') {
                    html = content
                } else {
                    const album = await this.photos(to,content.images)
                    extraIds.push(...album.ids)
                    html = momentHtml(content,album.count)
                }
                if(!await active())return undefined
                let edited = false
                if(!extraIds.length && previous?.kind === 'text' && previous.messageId > 0 && typeof to.telegram.editMessageText === 'function') {
                    try {
                        await to.telegram.editMessageText(chatId,previous.messageId,undefined,html,{
                            parse_mode:'HTML',
                            link_preview_options:{is_disabled:true},
                            reply_markup,
                        })
                        edited = true
                        displayed = {messageId:previous.messageId,kind:'text'}
                        if(previous.extraIds?.length)await this.cleanupMessages(to,previous.extraIds)
                    } catch(error) {
                        if(isNotModifiedError(error)) {
                            edited = true
                            displayed = {messageId:previous.messageId,kind:'text'}
                        } else if(!isUneditableError(error)) {
                            throw error
                        }
                    }
                }
                if(!edited) {
                    const sent = await to.telegram.sendMessage(chatId,html,{
                        message_thread_id:threadId,
                        parse_mode:'HTML',
                        protect_content:true,
                        link_preview_options:{is_disabled:true},
                        reply_markup,
                    })
                    const sentId = messageIdOf(sent)
                    if(sentId)displayed = {messageId:sentId,kind:'text',extraIds:extraIds.length ? extraIds : undefined}
                    if(previous) {
                        const toDelete = [...(previous.extraIds || []),...(previous.messageId !== sentId ? [previous.messageId] : [])]
                        await this.cleanupMessages(to,toDelete)
                    }
                }
            }
        }
        this.saveTicket(token,session,to.destination,screen,displayed)
        return displayed ?? {messageId:0,kind:'text'}
        })
    }
    private button(key:string,action:string,text:string,style?:'primary'|'success'|'danger'):Button {return style ? {text,callback_data:`mom:${key}:${action}`,style} : {text,callback_data:`mom:${key}:${action}`}}
    private photoPagerRow(key:string,photoCount:number,photoIndex:number,rich:boolean):Button[] {
        if(rich || photoCount <= 1)return []
        const row:Button[] = []
        if(photoIndex > 0)row.push(this.button(key,'pprev','‹ 上一张'))
        row.push(this.button(key,'noop',`${photoIndex + 1}/${photoCount}`))
        if(photoIndex + 1 < photoCount)row.push(this.button(key,'pnext','下一张 ›'))
        return row
    }
    private postPagerRow(key:string,index:number,total:number,hasMore:boolean):Button[] {
        if(total <= 1 && !hasMore)return []
        const row:Button[] = []
        if(index > 0)row.push(this.button(key,'prev','‹ 上一条'))
        row.push(this.button(key,'noop',`${index + 1}/${total}${hasMore ? '+' : ''}`))
        if(index + 1 < total)row.push(this.button(key,'next','下一条 ›','primary'))
        else if(hasMore)row.push(this.button(key,'next','加载更多 ›','primary'))
        return row
    }
    private async photos(to:Delivery,images:Buffer[]):Promise<{count:number;ids:number[]}> {
        if(!images.length || !await to.active())return {count:0,ids:[]}
        const {chatId,threadId} = to.destination
        const options = {message_thread_id:threadId,protect_content:true}
        try {
            if(images.length === 1 && typeof to.telegram.sendPhoto === 'function') {
                const sent = await to.telegram.sendPhoto(chatId,{source:images[0],filename:'moment.jpg'},options)
                const id = messageIdOf(sent)
                return {count:1,ids:id ? [id] : []}
            }
            const sent = await to.telegram.sendMediaGroup(chatId,images.map((source,index)=>({type:'photo',media:{source,filename:`moment-${index + 1}.jpg`}})),options)
            const ids = Array.isArray(sent) ? sent.map(messageIdOf).filter((id):id is number=>Boolean(id)) : []
            return {count:images.length,ids}
        } catch {return {count:0,ids:[]}} // An uncertain send must not resend the album.
    }
    private cachePhotos(cache:Map<string,Buffer[]>,postId:string,images:Buffer[]) {
        if(cache.has(postId))cache.delete(postId)
        cache.set(postId,images)
        while(cache.size > 8)cache.delete(cache.keys().next().value)
    }
    private async startOnline(to:Delivery,session:MomentsSession,contact:MomentsContact,previous?:DisplayedMessage) {
        const screen:Online = {kind:'online',contact,posts:[],index:0,photoIndex:0,md5:'',tip:'',photos:new Map()}
        return this.online(to,session,screen,previous,{fetchInitial:true})
    }
    private async online(
        to:Delivery,
        session:MomentsSession,
        previousScreen:Online,
        previous?:DisplayedMessage,
        opts:{fetchInitial?:boolean;targetIndex?:number;targetPhotoIndex?:number} = {},
    ) {
        const active = to.active
        const screen:Online = {...previousScreen,posts:[...previousScreen.posts],photos:previousScreen.photos}
        const targetIndex = opts.targetIndex ?? screen.index
        let loadedMore = false
        if((opts.fetchInitial && !screen.posts.length) || (targetIndex >= screen.posts.length && screen.cursor)) {
            if(!await active())return undefined
            const result = await (this.deps.fetchPage || fetchMomentsPage)(session,screen.contact.id,screen.cursor,screen.md5)
            const seen = new Set(screen.posts.map(item=>item.id))
            const added = result.posts.filter(item=>!seen.has(item.id))
            screen.posts.push(...added)
            screen.cursor = result.next
            screen.md5 = result.md5 || screen.md5
            if(result.tip)screen.tip = result.tip
            loadedMore = added.length > 0
        }
        if(screen.posts.length) {
            screen.index = Math.min(Math.max(0,targetIndex),screen.posts.length - 1)
        } else {
            screen.index = 0
        }
        const post = screen.posts[screen.index]
        const notes = screen.tip ? [screen.tip] : []
        if(opts.targetIndex !== undefined && opts.targetIndex >= screen.posts.length && !loadedMore && post) {
            notes.push('已加载全部可见动态。')
        }
        let rendered:PostView|string = `<b>${escape(label(screen.contact))} · 朋友圈</b>\n${opts.fetchInitial ? '没有可查看的朋友圈。对方可能未发布，或当前微信账号不可见。' : '没有更多可查看的动态。'}` + (screen.tip ? `\n\n<i>${escape(screen.tip)}</i>` : '')
        let images:Buffer[] = []
        if(post) {
            const cached = screen.photos.get(post.id)
            if(cached) {
                images = cached
            } else {
                images = await (this.deps.photos || downloadMomentPhotos)(post,active)
                if(!await active())return undefined
                this.cachePhotos(screen.photos,post.id,images)
                try {await this.store().save(scope(session),post,images)}
                catch {notes.push('本条未能写入本地归档，请检查存储空间或归档上限。')}
            }
            screen.photoIndex = images.length ? Math.min(Math.max(0,opts.targetPhotoIndex ?? 0),images.length - 1) : 0
            rendered = {
                post,
                images,
                expected:post.photos.length,
                photoIndex:screen.photoIndex,
                progress:{current:screen.index + 1,total:screen.posts.length,hasMore:Boolean(screen.cursor)},
                notes,
            }
        } else {
            screen.photoIndex = 0
        }
        return this.show(to,session,screen,rendered,(key,{rich})=>[
            this.photoPagerRow(key,images.length,screen.photoIndex,rich),
            post ? this.postPagerRow(key,screen.index,screen.posts.length,Boolean(screen.cursor)) : [],
            [this.button(key,'archive','📦 本地归档'),this.button(key,'settings','⚙️ 保存设置')],
        ],previous)
    }
    private async archived(to:Delivery,session:MomentsSession,reader:Reader,previous?:DisplayedMessage) {
        const id = scope(session),target = reader.contact.id
        const count = await this.store().count(id,target)
        const offset = count > 0 ? Math.min(Math.max(0,reader.offset),count - 1) : 0
        const entry = count > 0 ? await this.store().at(id,target,offset) : undefined
        const photoIndex = entry?.images.length ? Math.min(Math.max(0,reader.photoIndex),entry.images.length - 1) : 0
        const nextReader:Reader = {...reader,offset,photoIndex}
        const rendered:PostView|string = entry ? {
            post:entry.post,
            images:entry.images,
            expected:entry.expectedPhotos,
            photoIndex,
            progress:{current:offset + 1,total:count,hasMore:false},
            archived:true,
        } : `<b>${escape(label(reader.contact))} · 本地归档</b>\n暂无已保存动态。`
        return this.show(to,session,nextReader,rendered,(key,{rich})=>[
            entry ? this.photoPagerRow(key,entry.images.length,photoIndex,rich) : [],
            entry ? this.postPagerRow(key,offset,count,false) : [],
            [this.button(key,'online','🌐 线上朋友圈'),this.button(key,'settings','⚙️ 保存设置')],
        ],previous)
    }
    private async settings(to:Delivery,session:MomentsSession,contact:MomentsContact,previous?:DisplayedMessage) {
        const id = scope(session),enabled = await this.store().enabled(id,contact.id),count = await this.store().count(id,contact.id)
        const html = `<b>${escape(label(contact))} · 朋友圈保存</b>\n\n每日同步：<b>${enabled ? '已开启' : '已关闭'}</b>\n本地归档：<b>${count}</b> 条\n\n<i>每天最多检查一次。关闭不会删除已有内容。</i>`
        return this.show(to,session,{kind:'settings',contact},html,key=>[
            [this.button(key,'saveall','💾 立即保存当前可见的全部动态','primary')],
            [this.button(key,enabled ? 'off' : 'on',enabled ? '⏹ 停止每日同步' : '▶️ 开启每日同步',enabled ? 'danger' : 'primary')],
            [this.button(key,'archive','📦 本地归档'),this.button(key,'online','🌐 线上朋友圈')],
            count ? [this.button(key,'clear','🗑 清空此人归档…','danger')] : [],
        ],previous)
    }
    async command(ctx:Context,save = false) {
        const session = await this.deps.session()
        if(!session || !this.ownerContext(ctx,session) || this.busy.has(session.owner))return
        this.busy.add(session.owner)
        let to:Delivery|undefined
        const reply = (text:string)=>ctx.reply(text,{message_thread_id:thread(ctx)})
        try {
            const contact = await this.deps.boundContact(ctx)
            if(!contact || !momentsContactId(contact.id)) {
                await reply('当前聊天未绑定单个微信联系人，请在已绑定该联系人的聊天或话题里使用此命令。');return
            }
            to = this.delivery(ctx,session,{chatId:ctx.chat.id,threadId:thread(ctx),boundId:contact.id})
            if(save)await this.startSave(to,session,contact);else await this.startOnline(to,session,contact)
        } catch(error) {
            if(to)await this.report(to,error)
            else await reply('暂时无法确认当前聊天绑定的联系人，请稍后再试。').catch(()=>undefined)
        } finally {this.busy.delete(session.owner)}
    }
    async callback(ctx:Context,key:string,action:string) {
        const ticket = this.tickets.get(key),session = await this.deps.session()
        if(!session || !this.ownerContext(ctx,session))return
        if(!ticket || ticket.expires <= Date.now() || !sameSession(ticket.session,session)) {
            await ctx.answerCbQuery('菜单已失效，请重新发送 /moments。');return
        }
        const to = this.delivery(ctx,session,ticket.destination)
        if(!await to.active()) {
            await ctx.answerCbQuery('原会话或联系人绑定已变更，请在当前聊天重新发送 /moments。');return
        }
        if(action === 'noop') {
            await ctx.answerCbQuery().catch(()=>undefined)
            return
        }
        if(this.busy.has(session.owner)){await ctx.answerCbQuery('正在处理，请稍候。');return}
        this.busy.add(session.owner)
        try {
            await ctx.answerCbQuery()
            const fallbackId = messageIdOf(ctx.callbackQuery?.message)
            const previous:DisplayedMessage|undefined = ticket.displayed ?? (fallbackId ? {
                messageId:fallbackId,
                kind:Boolean((ctx.callbackQuery?.message as {photo?:unknown}|undefined)?.photo) ? 'photo' : 'text',
            } : undefined)
            if(await this.navigate(to,session,ticket.screen,action,previous))this.tickets.delete(key)
        } catch(error) {await this.report(to,error)}
        finally {this.busy.delete(session.owner)}
    }
    private async navigate(to:Delivery,session:MomentsSession,screen:Screen,action:string,previous?:DisplayedMessage):Promise<boolean> {
        if(!await to.active())return false
        const {contact} = screen,id = scope(session)
        if(action === 'settings')return Boolean(await this.settings(to,session,contact,previous))
        if(action === 'saveall' && screen.kind === 'settings')return this.startSave(to,session,contact,undefined,previous)
        if(action === 'resume' && screen.kind === 'resume')return this.startSave(to,session,contact,screen.checkpoint,previous)
        if(action === 'archive')return Boolean(await this.archived(to,session,{kind:'archive',contact,offset:0,photoIndex:0},previous))
        if(action === 'online')return Boolean(await this.startOnline(to,session,contact,previous))
        if(screen.kind === 'online') {
            if(action === 'next' && (screen.index + 1 < screen.posts.length || screen.cursor))
                return Boolean(await this.online(to,session,screen,previous,{targetIndex:screen.index + 1,targetPhotoIndex:0}))
            if(action === 'prev' && screen.index > 0)
                return Boolean(await this.online(to,session,screen,previous,{targetIndex:screen.index - 1,targetPhotoIndex:0}))
            if(action === 'pnext')
                return Boolean(await this.online(to,session,screen,previous,{targetIndex:screen.index,targetPhotoIndex:screen.photoIndex + 1}))
            if(action === 'pprev' && screen.photoIndex > 0)
                return Boolean(await this.online(to,session,screen,previous,{targetIndex:screen.index,targetPhotoIndex:screen.photoIndex - 1}))
        }
        if(screen.kind === 'archive') {
            if(action === 'next')
                return Boolean(await this.archived(to,session,{...screen,offset:screen.offset + 1,photoIndex:0},previous))
            if(action === 'prev' && screen.offset > 0)
                return Boolean(await this.archived(to,session,{...screen,offset:screen.offset - 1,photoIndex:0},previous))
            if(action === 'pnext')
                return Boolean(await this.archived(to,session,{...screen,photoIndex:screen.photoIndex + 1},previous))
            if(action === 'pprev' && screen.photoIndex > 0)
                return Boolean(await this.archived(to,session,{...screen,photoIndex:screen.photoIndex - 1},previous))
        }
        if(screen.kind === 'settings' && (action === 'on' || action === 'off')) {
            await this.store().setEnabled(id,contact,action === 'on')
            return Boolean(await this.settings(to,session,contact,previous))
        }
        if(screen.kind === 'settings' && action === 'clear') {
            if(this.jobs.has(this.jobKey(session,contact)))throw new Error('朋友圈正在归档，请完成后再清空。')
            return Boolean(await this.show(to,session,{kind:'confirm',contact},
                `确定删除 <b>${escape(label(contact))}</b> 的本地归档？不会影响微信里的朋友圈，也不会删除已发送到 Telegram 的消息。`,
                key=>[[this.button(key,'delete','🗑 确认清空归档','danger'),this.button(key,'settings','❌ 取消')]],previous))
        }
        if(screen.kind === 'confirm' && action === 'delete') {
            if(this.jobs.has(this.jobKey(session,contact)))throw new Error('朋友圈正在归档，请完成后再清空。')
            await this.store().clear(id,contact.id)
            return Boolean(await this.settings(to,session,contact,previous))
        }
        return false
    }
    private jobKey(session:MomentsSession,contact:MomentsContact) {return JSON.stringify([session.owner,session.account,contact.id])}
    private async startSave(to:Delivery,session:MomentsSession,contact:MomentsContact,checkpoint?:MomentsCheckpoint,previous?:DisplayedMessage):Promise<boolean> {
        const key = this.jobKey(session,contact),screen = {kind:'settings' as const,contact}
        if(this.jobs.has(key) || this.jobs.size >= 2)return Boolean(await this.show(to,session,screen,'朋友圈正在归档，请稍后再试。',id=>[[this.button(id,'settings','⚙️ 保存设置')]],previous))
        this.jobs.add(key)
        let statusMessage:DisplayedMessage|undefined
        try {
            statusMessage = await this.show(to,session,screen,`正在保存 <b>${escape(label(contact))}</b> 当前可见的朋友圈。完成后会在这里更新。`,
                id=>[[this.button(id,'settings','⚙️ 保存设置')]],previous)
            if(!statusMessage){this.jobs.delete(key);return false}
        } catch(error) {this.jobs.delete(key);throw error}
        void (async()=>{
            if(!await to.active())return
            await this.store().rememberContact(scope(session),contact)
            const done = await syncMoments(this.store(),session,contact,'all',to.active,
                {fetchPage:this.deps.fetchPage,photos:this.deps.photos,checkpoint})
            const totalArchived = await this.store().count(scope(session),contact.id)
            const result = `新增 ${done.saved} 条（累计归档 ${totalArchived} 条）${done.missingPhotos ? `；${done.missingPhotos} 张图片未能保存` : ''}。`
            const summary:Screen = done.complete ? screen : {kind:'resume',contact,checkpoint:done.checkpoint}
            await this.show(to,session,summary,`<b>${escape(label(contact))} · ${done.complete ? '保存完成' : '保存已暂停'}</b>\n${result}${done.tip ? `\n<i>${escape(done.tip)}</i>` : ''}`,
                id=>[done.complete ? [] : [this.button(id,'resume','▶️ 继续保存','primary')],
                    [this.button(id,'archive','📦 本地归档'),this.button(id,'settings','⚙️ 保存设置')]],statusMessage)
        })().catch(error=>this.report(to,error)).finally(()=>this.jobs.delete(key)).catch(()=>undefined)
        return true
    }
    async checkDaily(now?:number) {
        if(this.checkingDaily || this.jobs.size)return
        this.checkingDaily = true
        try {
            const session = await this.deps.session()
            if(!session)return
            const account = scope(session),active = async()=>sameSession(session,await this.deps.session())
            for(const contact of await this.store().due(account,now ?? Date.now())) {
                if(!await active() || this.jobs.size)break
                if(!momentsContactId(contact.id))continue
                const key = this.jobKey(session,contact)
                this.jobs.add(key)
                try {
                    if(await this.store().claimDaily(account,contact.id,now ?? Date.now()))
                        await syncMoments(this.store(),session,contact,'daily',active,{fetchPage:this.deps.fetchPage,photos:this.deps.photos})
                } catch { /* No retry until the next daily slot. Never log private content. */ }
                finally {this.jobs.delete(key)}
            }
        } finally {this.checkingDaily = false}
    }
    private async report(to:Delivery,error:unknown) {
        // Do not echo raw protocol or Telegram response bodies into a chat.
        const code = (error as {response?:{error_code?:number}})?.response?.error_code
        const msg = error instanceof MomentsReadError ? error.message
            : code === 429 ? 'Telegram 发送太频繁，请稍后再试。'
                : code === 403 ? 'Telegram 拒绝发送，请检查 Bot 在当前聊天的发送权限。'
                    : error instanceof Error && /^[\u4e00-\u9fff][\u4e00-\u9fff]/.test(error.message) ? error.message
                        : `朋友圈操作暂时失败${Number.isSafeInteger(code) ? `（Telegram ${code}）` : ''}，请稍后再试。`
        if(await to.active())await to.telegram.sendMessage(to.destination.chatId,msg,{message_thread_id:to.destination.threadId,protect_content:true}).catch(()=>undefined)
    }
}

export function installMomentsTelegram(bot:Telegraf,deps:Dependencies) {
    const reader = new MomentsTelegram(deps)
    const tick = ()=>void reader.checkDaily().catch(()=>undefined)
    setInterval(tick,15 * 60 * 1000).unref()
    bot.command('moments',ctx=>reader.command(ctx))
    bot.command('savemoments',ctx=>reader.command(ctx,true))
    bot.action(/^mom:([a-f0-9]{24}):([a-z0-9]{1,10})$/,ctx=>reader.callback(ctx,ctx.match[1],ctx.match[2]))
}
