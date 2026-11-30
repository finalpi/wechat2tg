import {createHash} from 'node:crypto'
import type {Context} from 'telegraf'
import type {Message} from '../entity/Message'
import {isSameTelegramDestination,getTelegramThreadId} from '../util/TelegramTopicUtils'
import {transcribeWechatVoice} from './WechatVoiceTranscript'

export function wechatVoiceButton(account:string,talker:string,id:string){
    if(!account || !talker || !/^[1-9]\d{0,18}$/.test(id) || BigInt(id) > 9223372036854775807n)return undefined
    const digest = createHash('sha256').update(JSON.stringify([account,talker,id])).digest('hex').slice(0,32)
    return {text:'微信语音转文字',callback_data:`wvt:${digest}`}
}

export function voiceClickHandler(deps:{
    owner:()=>Promise<number>;account:()=>string
    stored:(chat:number,id:number,thread?:number)=>Promise<Message|null>
    binding:(chat:number,thread?:number)=>Promise<{wxId:string}|undefined>
    transcribe?:typeof transcribeWechatVoice
    warn:(reason:string)=>void
}){
    const pending = new Set<string>()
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
        const key = `${chat}:${id}`
        if(pending.has(key)){await answer('这条语音正在识别');return}
        pending.add(key)
        const current = ()=>deps.account() === account
        const reply = async(text:string)=>{
            if(current() && ctx.from.id === Number(await deps.owner()) && (await deps.binding(chat,thread))?.wxId === talker && current()){
                await ctx.telegram.sendMessage(chat,text,{message_thread_id:thread,reply_parameters:{message_id:id}})
            }
        }
        const run = async()=>{
            try {
                const text = await (deps.transcribe || transcribeWechatVoice)(account,talker,row.wxMsgId,current)
                // Plain text: a transcript is not Telegram markup.
                await reply(Array.from(text).slice(0,4096).join(''))
            } catch(error){
                const reason = error?.response?.status === 404 ? '协议服务没有语音转文字接口，请检查服务端版本' :
                    error?.message === 'voiceTranscriptionNotReady' ? '等候后原语音或识别结果仍未就绪，请稍后再试' :
                    error?.message === 'voiceTranscriptionRejected' ? '协议服务拒绝识别，请检查原语音是否已入库、格式和大小是否受支持' :
                    error?.message === 'voiceTranscriptionStopped' ? '等待识别结果超时或微信账号已切换' : '识别或发送结果失败，请检查连接后重试'
                deps.warn(reason)
                await reply(`微信语音转文字：${reason}`).catch(()=>undefined)
            } finally {pending.delete(key)}
        }
        await answer('正在使用微信语音识别…')
        // Native polling can outlive a Telegraf update. Do not block other clicks or message delivery.
        void run().catch(()=>deps.warn('后台识别任务未完成'))
    }
}