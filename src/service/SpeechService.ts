import {createHash, createHmac} from 'node:crypto'
import axios from 'axios'
import {config} from '../config'

const ASR_HOST = 'asr.tencentcloudapi.com'
const ASR_SERVICE = 'asr'
const ASR_ACTION = 'SentenceRecognition'
const ASR_VERSION = '2019-06-14'
const ASR_REGION = 'ap-guangzhou'
const CONTENT_TYPE = 'application/json; charset=utf-8'

function sha256Hex(value: string): string {
    return createHash('sha256').update(value, 'utf8').digest('hex')
}

function hmacSha256(key: string | Buffer, value: string): Buffer {
    return createHmac('sha256', key).update(value, 'utf8').digest()
}

export function signTencentTc3(params: {
    secretId: string
    secretKey: string
    payload: string
    timestamp: number
    host?: string
    service?: string
    action?: string
}): {authorization: string; date: string; signature: string} {
    const host = params.host || ASR_HOST
    const service = params.service || ASR_SERVICE
    const action = (params.action || ASR_ACTION).toLowerCase()
    const date = new Date(params.timestamp * 1000).toISOString().slice(0, 10)
    const canonicalHeaders = `content-type:${CONTENT_TYPE}\nhost:${host}\nx-tc-action:${action}\n`
    const signedHeaders = 'content-type;host;x-tc-action'
    const canonicalRequest = [
        'POST',
        '/',
        '',
        canonicalHeaders,
        signedHeaders,
        sha256Hex(params.payload),
    ].join('\n')
    const credentialScope = `${date}/${service}/tc3_request`
    const stringToSign = [
        'TC3-HMAC-SHA256',
        String(params.timestamp),
        credentialScope,
        sha256Hex(canonicalRequest),
    ].join('\n')
    const secretDate = hmacSha256(`TC3${params.secretKey}`, date)
    const secretService = hmacSha256(secretDate, service)
    const secretSigning = hmacSha256(secretService, 'tc3_request')
    const signature = createHmac('sha256', secretSigning).update(stringToSign, 'utf8').digest('hex')
    const authorization = `TC3-HMAC-SHA256 Credential=${params.secretId}/${credentialScope}, SignedHeaders=${signedHeaders}, Signature=${signature}`
    return {authorization, date, signature}
}

export class SpeechService {
    private static instance?: SpeechService = undefined

    private constructor() {
        // Credentials are read on each request so runtime config updates take effect immediately.
    }

    public static getInstance(): SpeechService {
        if (!SpeechService.instance) {
            SpeechService.instance = new SpeechService()
        }
        return SpeechService.instance
    }

    public async getTranscript(audioBuffer: Buffer): Promise<string> {
        const secretId = config.TENCENT_SECRET_ID || ''
        const secretKey = config.TENCENT_SECRET_KEY || ''
        if (!secretId || !secretKey) {
            throw new Error('Tencent ASR credentials are not configured')
        }
        const payload = JSON.stringify({
            EngSerViceType: '16k_zh',
            SourceType: 1,
            Data: audioBuffer.toString('base64'),
            DataLen: audioBuffer.length,
            VoiceFormat: 'mp3',
        })
        const timestamp = Math.floor(Date.now() / 1000)
        const {authorization} = signTencentTc3({secretId, secretKey, payload, timestamp})
        const response = await axios.post(`https://${ASR_HOST}/`, payload, {
            timeout: 30000,
            maxContentLength: 1024 * 1024,
            maxRedirects: 0,
            headers: {
                Authorization: authorization,
                'Content-Type': CONTENT_TYPE,
                Host: ASR_HOST,
                'X-TC-Action': ASR_ACTION,
                'X-TC-Timestamp': String(timestamp),
                'X-TC-Version': ASR_VERSION,
                'X-TC-Region': ASR_REGION,
            },
        })
        const body = response.data?.Response
        if (body?.Error) {
            throw new Error(`[${body.Error.Code}] ${body.Error.Message}`)
        }
        return String(body?.Result || '')
    }
}
