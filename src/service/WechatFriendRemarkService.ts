import {friendApi} from 'wx2tg-puppet/dist/api/FriendApi'
import {configService as wxConfigService} from 'wx2tg-puppet/dist/services/config.service'
import {FormatUtils} from '../util/FormatUtils'
import {botUiPrefix} from '../util/BotUiEmoji'
import {FileUtils} from '../util/FileUtils'

const MAX_REMARK_LENGTH = 100

export class FriendRemarkError extends Error {
    constructor(
        public readonly code: string,
        message: string,
    ) {
        super(message)
        this.name = 'FriendRemarkError'
    }
}

export interface FriendCardProfile {
    wxId: string
    nickName: string
    remark?: string
    alias?: string
    sex?: number
    region?: string
    signature?: string
    avatarUrl?: string
    avatarBuffer?: Buffer
}

export interface FriendRemarkDeps {
    getWxid?: () => Promise<string>
    setRemarks?: (body: {Wxid: string; ToWxid: string; Remarks: string}) => Promise<{data: any}>
    deleteFriend?: (body: {Wxid: string; ToWxid: string}) => Promise<{data: any}>
    getContactDetail?: (body: {Wxid: string; Towxids: string; ChatRoom: string}) => Promise<{data: any}>
    downloadAvatar?: (url: string) => Promise<Buffer>
}

async function resolveDefaultWxid(): Promise<string> {
    const cfg = await wxConfigService.get()
    const wxid = String(cfg?.wxid || '').trim()
    if (!wxid) {
        throw new FriendRemarkError('wechatOffline', '微信尚未登录，请先登录微信')
    }
    return wxid
}

export function isEditableFriendWxId(wxId: string): boolean {
    const trimmed = String(wxId || '').trim()
    if (!trimmed || trimmed.length > 128) return false
    if (trimmed.endsWith('@chatroom')) return false
    if (trimmed.startsWith('gh_')) return false
    if (/[\s<>:"'\\/]/.test(trimmed)) return false
    return true
}

export function normalizeRemarkInput(raw: string): string {
    const trimmed = String(raw ?? '').trim()
    if (trimmed === '-' || trimmed.toLowerCase() === 'clear') return ''
    if (trimmed.length > MAX_REMARK_LENGTH) {
        throw new FriendRemarkError('remarkTooLong', `备注长度不能超过 ${MAX_REMARK_LENGTH} 个字符`)
    }
    return trimmed
}

export async function setWechatFriendRemark(
    toWxid: string,
    rawRemark: string,
    deps: FriendRemarkDeps = {},
): Promise<{wxId: string; remark: string}> {
    const target = String(toWxid || '').trim()
    if (!isEditableFriendWxId(target)) {
        throw new FriendRemarkError('invalidFriend', '仅支持修改普通微信好友的备注')
    }
    const remark = normalizeRemarkInput(rawRemark)
    const wxid = await (deps.getWxid ?? resolveDefaultWxid)()
    const callSetRemarks = deps.setRemarks ?? (body => friendApi.SetRemarks(body as any))
    const res = await callSetRemarks({
        Wxid: wxid,
        ToWxid: target,
        Remarks: remark,
    })
    const payload = res?.data
    const oplogRets = payload?.Data?.OplogRet?.Ret
    const firstOplogRet = Array.isArray(oplogRets) ? Number(oplogRets[0]) : undefined
    if (!payload?.Success || Number(payload?.Code) !== 0 || (firstOplogRet !== undefined && Number.isFinite(firstOplogRet) && firstOplogRet !== 0)) {
        const msg = String(payload?.Message || '修改好友备注失败')
        throw new FriendRemarkError('setRemarksFailed', msg)
    }
    return {wxId: target, remark}
}

const NON_DELETABLE_SYSTEM_IDS = new Set([
    'filehelper',
    'weixin',
    'fmessage',
    'medianote',
    'floatbottle',
    'qmessage',
    'qqmail',
    'newsapp',
    'mphelper',
])

export function isDeletableFriendWxId(wxId: string, selfWxId = ''): boolean {
    const target = String(wxId || '').trim()
    if (!isEditableFriendWxId(target)) return false
    if (selfWxId && target === selfWxId) return false
    if (NON_DELETABLE_SYSTEM_IDS.has(target)) return false
    return true
}

/** Delete a WeChat friend (irreversible on WeChat). */
export async function deleteWechatFriend(
    toWxid: string,
    deps: FriendRemarkDeps = {},
): Promise<{wxId: string}> {
    const target = String(toWxid || '').trim()
    const wxid = await (deps.getWxid ?? resolveDefaultWxid)()
    if (!isDeletableFriendWxId(target, wxid)) {
        throw new FriendRemarkError('invalidFriend', '仅支持删除普通微信好友（不可删除自己、群聊、公众号或系统账号）')
    }
    const callDelete = deps.deleteFriend ?? (body => friendApi.Delete(body as any))
    let res: {data: any}
    try {
        res = await callDelete({Wxid: wxid, ToWxid: target})
    } catch (err: any) {
        const msg = String(err?.message || '')
        const status = Number(err?.response?.status || 0)
        if (status === 404 || (err instanceof SyntaxError && /Unexpected token ['"]?</i.test(msg))) {
            throw new FriendRemarkError('endpointUnsupported', '当前 wx2tg-server 服务端未提供 /Friend/Delete 接口（404）')
        }
        throw err
    }
    const payload = res?.data
    const oplogRets = payload?.Data?.OplogRet?.Ret ?? payload?.Data?.Ret
    const firstOplogRet = Array.isArray(oplogRets) ? Number(oplogRets[0]) : undefined
    const baseRet = payload?.Data?.BaseResponse?.ret !== undefined ? Number(payload.Data.BaseResponse.ret) : undefined
    const failedOplog = firstOplogRet !== undefined && Number.isFinite(firstOplogRet) && firstOplogRet !== 0
    const failedBase = baseRet !== undefined && Number.isFinite(baseRet) && baseRet !== 0
    if (!payload?.Success || Number(payload?.Code) !== 0 || failedOplog || failedBase) {
        const msg = String(payload?.Message || '删除好友失败')
        throw new FriendRemarkError('deleteFriendFailed', msg)
    }
    return {wxId: target}
}

export function isNewFriendAddedNotice(rawText: string): boolean {
    const text = String(rawText || '').trim()
    if (!text) return false
    return /你已添加了[\s\S]{1,120}?，?现在可以开始聊天了/.test(text)
        || /我通过了你的朋友验证请求，现在我们可以开始聊天了/.test(text)
        || /You have added [\s\S]{1,120}? as your WeChat contact/i.test(text)
        || /I['’]ve accepted your friend request\.\s*Now let['’]s chat/i.test(text)
}

function formatRegion(country?: string, province?: string, city?: string): string {
    const parts = [province, city].map(v => String(v || '').trim()).filter(Boolean)
    if (parts.length > 0) return parts.join(' · ')
    return String(country || '').trim()
}

function isSafeAvatarUrl(url: string): boolean {
    try {
        const parsed = new URL(url)
        return (parsed.protocol === 'http:' || parsed.protocol === 'https:') && !parsed.username && !parsed.password
    } catch {
        return false
    }
}

export async function fetchFriendCardProfile(
    wxId: string,
    fallback: Partial<FriendCardProfile> = {},
    deps: FriendRemarkDeps = {},
): Promise<FriendCardProfile> {
    const target = String(wxId || '').trim()
    const profile: FriendCardProfile = {
        wxId: target,
        nickName: String(fallback.nickName || '').trim(),
        remark: String(fallback.remark || '').trim() || undefined,
        alias: String(fallback.alias || '').trim() || undefined,
        sex: fallback.sex,
        region: String(fallback.region || '').trim() || undefined,
        signature: String(fallback.signature || '').trim() || undefined,
        avatarUrl: String(fallback.avatarUrl || '').trim() || undefined,
    }

    try {
        const wxid = await (deps.getWxid ?? resolveDefaultWxid)()
        const getDetail = deps.getContactDetail ?? (body => friendApi.GetContractDetail(body as any))
        const res = await getDetail({Wxid: wxid, Towxids: target, ChatRoom: ''})
        const item = res?.data?.Data?.ContactList?.[0]
        if (item) {
            const nick = String(item.NickName?.string || item.NickName || '').trim()
            const remark = String(item.Remark?.string || item.Remark || '').trim()
            const alias = String(item.Alias || '').trim()
            const sig = String(item.Signature || '').trim()
            const region = formatRegion(item.Country, item.Province, item.City)
            const avatar = String(item.BigHeadImgUrl || item.SmallHeadImgUrl || '').trim()
            const sex = Number(item.Sex || 0)
            if (nick) profile.nickName = nick
            if (remark) profile.remark = remark
            if (alias) profile.alias = alias
            if (sig) profile.signature = sig
            if (region) profile.region = region
            if (avatar) profile.avatarUrl = avatar
            if (sex === 1 || sex === 2) profile.sex = sex
        }
    } catch {
        // Fallback metadata is still rendered even if live detail lookup fails.
    }

    if (profile.avatarUrl && isSafeAvatarUrl(profile.avatarUrl)) {
        try {
            const dl = deps.downloadAvatar ?? (url => FileUtils.getInstance().downloadUrl2Buffer(url))
            const buf = await dl(profile.avatarUrl)
            if (Buffer.isBuffer(buf) && buf.length > 0 && buf.length <= 5 * 1024 * 1024) {
                profile.avatarBuffer = buf
            }
        } catch {
            // Fall back to text card cleanly.
        }
    }

    return profile
}

export function formatNewFriendCardHtml(profile: FriendCardProfile, noticeText?: string): string {
    const displayName = profile.remark || profile.nickName || profile.alias || profile.wxId || '新好友'
    const sexLabel = profile.sex === 1 ? '男' : profile.sex === 2 ? '女' : ''
    const header = sexLabel
        ? `<b>${FormatUtils.escapeHtml(displayName)}</b> · ${sexLabel}`
        : `<b>${FormatUtils.escapeHtml(displayName)}</b>`
    const subtitle = noticeText?.trim()
        ? `${botUiPrefix('✅ ')}${FormatUtils.escapeHtml(noticeText.trim())}`
        : `${botUiPrefix('✅ ')}已添加为好友，现在可以开始聊天了`

    const meta: string[] = []
    if (profile.remark && profile.nickName && profile.remark !== profile.nickName) {
        meta.push(`昵称：${FormatUtils.escapeHtml(profile.nickName)}`)
    }
    const idValue = profile.alias || (profile.wxId && !profile.wxId.includes('@') ? profile.wxId : '')
    if (idValue) {
        meta.push(`微信号：<code>${FormatUtils.escapeHtml(idValue)}</code>`)
    }
    if (profile.region) {
        meta.push(`地区：${FormatUtils.escapeHtml(profile.region)}`)
    }
    if (profile.signature) {
        meta.push(`签名：${FormatUtils.escapeHtml(profile.signature.slice(0, 140))}`)
    }

    const lines = [header, subtitle]
    if (meta.length > 0) {
        lines.push('', ...meta)
    }
    return lines.join('\n')
}

export function buildRemarkCallbackData(wxId: string): string | undefined {
    const trimmed = String(wxId || '').trim()
    if (!isEditableFriendWxId(trimmed)) return undefined
    const data = `rmk:${trimmed}`
    return Buffer.byteLength(data, 'utf8') <= 64 ? data : undefined
}
