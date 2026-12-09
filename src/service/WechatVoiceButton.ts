import {createHash} from 'node:crypto'
import type {Context} from 'telegraf'
import type {Message} from '../entity/Message'
import {isSameTelegramDestination,getTelegramThreadId} from '../util/TelegramTopicUtils'
import {transcribeWechatVoice} from './WechatVoiceTranscript'

export function wechatVoiceButton(account:string,talker:string,id:string){
    if(!account || !talker || !/^[1-9]\d{0,18}$/.test(id) || BigInt(id) > 9223372036854775807n)return undefined
    const digest = createHash('sha256').update(JSON.stringify([account,talker,id])).digest('hex').slice(0,32)
    return {text:'🎙 微信语音转文字',callback_data:`wvt:${digest}`,style:'primary' as const}
}

export function voiceClickHandler(deps:{
    owner:()=>Promise<number>;account:()=>string
    stored:(chat:number,id:number,thread?:number)=>Promise<Message|null>
    binding:(chat:number,thread?:number)=>Promise<{wxId:string}|undefined>
    transcribe?:typeof transcribeWechatVoice
    warn:(reason:string)=>void
    now?:()=>number
}){
    const pending = new Set<string>()
    const now = deps.now || Date.now
    // Callback updates may arrive after a fast rejection or a successful reply, not only while polling.
    // Retain only the outcome, never the transcript. A failed attempt can be retried deliberately.
    const recent = new Map<string,{until:number,notice:string}>()
    const remember = (key:string,notice:string,ttl:number)=>{
        recent.delete(key)
        recent.set(key,{until:now() + ttl,notice})
        if(recent.size > 2048)recent.delete(recent.keys().next().value)
    }
    return async (ctx:Context)=>{
        const callback = ctx.callbackQuery
        if(!callback || !('data' in callback) || !callback.message || !ctx.chat)return
        const answer = (text:string)=>ctx.answerCbQuery(text).catch(()=>undefined)
        if(!ctx.from?.id || ctx.from.id !== Number(await deps.owner())){await answer('仅机器人主人可用');return}
        const chat = ctx.chat.id, id = callback.message.message_id, account = deps.account()
        const thread = 'is_forum' in ctx.chat && ctx.chat.is_forum ? getTelegramThreadId(callback.message) : undefined
        if(!account){await answer('微信未登录');return}
        const row = await deps.stored(chat,id,thread), binding = await deps.binding(chat,thread)
        const talker = row?.conversationWxId
        if(!isSameTelegramDestination(row,chat,thread) || row.tgBotMsgId !== id || !['34','voice'].includes(String(row.source_type)) || !talker || binding?.wxId !== talker
            || wechatVoiceButton(account,talker,row.wxMsgId)?.callback_data !== callback.data){await answer('原语音记录不可用或绑定已变更');return}
        const key = `${chat}:${id}:${callback.data}`
        if(pending.has(key)){await answer('这条语音正在识别');return}
        const previous = recent.get(key)
        if(previous && previous.until > now()){await answer(previous.notice);return}
        recent.delete(key)
        pending.add(key)
        const current = ()=>deps.account() === account
        const allowed = async()=>current() && ctx.from.id === Number(await deps.owner()) && (await deps.binding(chat,thread))?.wxId === talker && current()
        // Keep any other buttons on the message intact. Remove only this action once delivered.
        const updateButton = async(label?:string)=>{
            if(!await allowed())return
            const rows = 'reply_markup' in callback.message ? callback.message.reply_markup?.inline_keyboard : undefined
            if(!rows?.some(row=>row.some(b=>'callback_data' in b && b.callback_data === callback.data)))return
            const inline_keyboard = rows.map(row=>row.flatMap(b=>
                'callback_data' in b && b.callback_data === callback.data ? (label ? [{...b,text:label}] : []) : [b]
            )).filter(row=>row.length)
            await ctx.telegram.editMessageReplyMarkup(chat,id,undefined,{inline_keyboard})
        }
        const run = async()=>{
            try {
                const text = await (deps.transcribe || transcribeWechatVoice)(account,talker,row.wxMsgId,current)
                // Plain text: a transcript is not Telegram markup.
                if(!await allowed())return
                await ctx.telegram.sendMessage(chat,Array.from(text).slice(0,4096).join(''),{message_thread_id:thread,reply_parameters:{message_id:id}})
                remember(key,'转写结果已发到这条语音下方',600000)
                // A failed keyboard edit must not turn an acknowledged transcript into a retryable failure.
                await updateButton().catch(()=>undefined)
            } catch(error){
                const reason = error?.response?.status === 404 ? '协议服务没有语音转文字接口，请检查服务端版本' :
                    error?.message === 'voiceTranscriptionNotReady' ? '等候后原语音或识别结果仍未就绪，请稍后再试' :
                    error?.message === 'voiceTranscriptionRejected' ? '协议服务拒绝识别，请检查原语音是否已入库、格式和大小是否受支持' :
                    error?.message === 'voiceTranscriptionStopped' ? '等待识别结果超时或微信账号已切换' : '识别或发送结果失败，请检查连接后重试'
                remember(key,reason,5000)
                deps.warn(reason)
                await updateButton('转写未完成 · 稍后点此重试').catch(()=>undefined)
            } finally {pending.delete(key)}
        }
        await answer('正在使用微信语音识别…')
        // Native polling can outlive a Telegraf update. Do not block other clicks or message delivery.
        void run().catch(()=>deps.warn('后台识别任务未完成'))
    }
}