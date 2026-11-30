import {axiosInstance} from 'wx2tg-puppet/dist/utils/axiosInstance'

const request = async (body:string, timeout:number) => (await axiosInstance.post('/Tools/VoiceToText',body,{
    timeout, headers:{'Content-Type':'application/json'}, transformRequest:[value=>value],
    maxRedirects:0, maxContentLength:256 * 1024,
})).data
const sleep = (ms:number) => new Promise<void>(resolve=>setTimeout(resolve,ms))

// v6.0.25 can report these two not-ready states as -8 rather than pending.
// The first is before upload; the second is a result lookup on the same native voice ID.
const notReadyMessages = new Set(['未找到唯一的本地语音消息，请检查 Talker、NewMsgID 和消息存储','微信响应缺少最终语音结果'])
const graceSeconds = [2,4,8]

/** Retry only known not-ready states, never an ambiguous transport failure. */
export async function transcribeWechatVoice(account:string, talker:string, id:unknown, isCurrent:()=>boolean,
    post = request, wait = sleep):Promise<string> {
    if(typeof id === 'number' && !Number.isSafeInteger(id))throw new Error('invalidVoiceLocator')
    const decimal = String(id ?? '')
    if(!account || !talker || !/^[1-9]\d{0,18}$/.test(decimal) || BigInt(decimal) > 9223372036854775807n)throw new Error('invalidVoiceLocator')
    // Go expects an unquoted int64; do not round the original server ID through a JS number.
    const body = `{"Wxid":${JSON.stringify(account)},"Talker":${JSON.stringify(talker)},"NewMsgID":${decimal}}`
    const deadline = Date.now() + 120000
    let graceRetries = 0
    for(let attempt = 1; attempt <= 12; attempt++){
        const remaining = deadline - Date.now()
        if(!isCurrent() || remaining <= 0)break
        const response = await post(body,Math.min(35000,remaining))
        if(!isCurrent())break
        let seconds:number
        if(response?.Code === -8 && response.Success === false && notReadyMessages.has(response.Message)){
            if(graceRetries >= graceSeconds.length)throw new Error('voiceTranscriptionNotReady')
            seconds = graceSeconds[graceRetries++]
        }else{
            if(response?.Code !== 0 || response.Success !== true)throw new Error('voiceTranscriptionRejected')
            const result = response.Data
            if(result?.Status === 'done' && typeof result.Text === 'string' && result.Text.trim())return result.Text.trim()
            seconds = result?.RetryAfterSeconds
            if(result?.Status !== 'pending' || !Number.isSafeInteger(seconds) || seconds < 1)throw new Error('invalidVoiceTranscriptionResponse')
        }
        if(attempt === 12 || seconds * 1000 >= deadline - Date.now())break
        await wait(seconds * 1000)
    }
    throw new Error('voiceTranscriptionStopped')
}