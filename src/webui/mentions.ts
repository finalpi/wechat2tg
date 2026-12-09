import {friendApi} from 'wx2tg-puppet/dist/api/FriendApi'
import {groupApi} from 'wx2tg-puppet/dist/api/GroupApi'
import {msgApi} from 'wx2tg-puppet/dist/api/MsgApi'
import {ResponseMsg} from 'wx2tg-puppet/dist/core/Message'
import {contactService as wxContactService} from 'wx2tg-puppet/dist/services/contact.service'
import {allowedAvatarURL} from '../util/AvatarURL'

export interface Mentions {memberIds?:string[];all?:boolean;inline?:boolean}
export interface GroupMember {wxId:string;name:string;nickname:string;displayName:string;hasAvatar:boolean;avatarUrl?:string}
const error = (code:string,status = 400)=>Object.assign(new Error(code),{code,status})
const validMemberId = (id: unknown): id is string => typeof id === 'string' && id.length <= 128 && /^[^\s,@<>]+(?:@openim)?$/.test(id)
export function normalizeMentions(input:any):Required<Mentions>{
    if(input === undefined)return {memberIds:[],all:false,inline:false}
    if(!input || typeof input !== 'object' || Array.isArray(input) || Object.keys(input).some(k=>!['memberIds','all','inline'].includes(k)) || (input.all !== undefined && typeof input.all !== 'boolean') || (input.inline !== undefined && typeof input.inline !== 'boolean') || (input.memberIds !== undefined && (!Array.isArray(input.memberIds) || input.memberIds.length > 20 || input.memberIds.some(id=>!validMemberId(id)))))throw error('invalidMentions')
    const memberIds = [...new Set<string>(input.memberIds || [])].sort(),all = input.all === true
    if(all && memberIds.length)throw error('mentionAllExclusive')
    return {memberIds,all,inline:Boolean((all || memberIds.length) && input.inline)}
}
const clean = (value:any)=>String(typeof value === 'object' ? value?.string || '' : value || '').replace(/[\r\n\x00-\x1f]/g,' ').trim().slice(0,160)
export function parseGroupMembers(data:any):GroupMember[]{
    const list = data?.NewChatroomData?.ChatRoomMember
    if(!Array.isArray(list))throw error('groupMembersUnavailable',503)
    const members = new Map<string,GroupMember>()
    for(const item of list){
        const wxId = clean(item.UserName),nickname = clean(item.NickName),displayName = clean(item.DisplayName)
        if(!validMemberId(wxId))continue
        const avatarUrl = [item.SmallHeadImgUrl,item.BigHeadImgUrl,item.HeadImgUrl].map(value=>typeof value === 'string' ? value : value?.string).find(value=>typeof value === 'string' && allowedAvatarURL(value))
        members.set(wxId,{wxId,name:displayName || nickname || wxId,nickname,displayName,hasAvatar:Boolean(avatarUrl),...(avatarUrl ? {avatarUrl} : {})})
    }
    return [...members.values()]
}
const usableMemberName = (value: string, wxId: string) => {
    const trimmed = clean(value)
    return trimmed && trimmed !== 'no name' && trimmed !== wxId ? trimmed : ''
}
async function enrichMissingMemberNames(self: string, roomWxId: string, list: GroupMember[], previous?: GroupMember[]) {
    const missing = list.filter(m => !usableMemberName(m.displayName, m.wxId) && !usableMemberName(m.nickname, m.wxId))
    if (!missing.length) return
    const prevById = new Map((previous || []).map(m => [m.wxId, m]))
    const stillMissing: GroupMember[] = []
    for (const m of missing) {
        const prev = prevById.get(m.wxId)
        const prevName = prev ? (usableMemberName(prev.displayName, m.wxId) || usableMemberName(prev.nickname, m.wxId) || usableMemberName(prev.name, m.wxId)) : ''
        if (prevName) {
            m.nickname = prev?.nickname || prevName
            m.displayName = prev?.displayName || m.displayName
            m.name = m.displayName || m.nickname
            if (!m.avatarUrl && prev?.avatarUrl) { m.avatarUrl = prev.avatarUrl; m.hasAvatar = true }
            continue
        }
        const stored = await wxContactService.getByUserName(m.wxId).catch(() => null)
        const storedNick = stored ? usableMemberName(stored.nickName, m.wxId) : ''
        if (storedNick) {
            m.nickname = storedNick
            m.name = m.displayName || storedNick
            const storedAvatar = [stored?.smallHeadImgUrl, stored?.bigHeadImgUrl].find(v => typeof v === 'string' && allowedAvatarURL(v))
            if (!m.avatarUrl && storedAvatar) { m.avatarUrl = storedAvatar; m.hasAvatar = true }
            continue
        }
        stillMissing.push(m)
    }
    if (!stillMissing.length || !self) return
    // Fetch remaining unnamed members (typically WeCom @openim) in one batched GetContractDetail call.
    const batch = stillMissing.slice(0, 20)
    const detailRes = await friendApi.GetContractDetail({
        Wxid: self,
        Towxids: batch.map(m => m.wxId).join(','),
        ChatRoom: roomWxId,
    } as any).catch(() => null)
    const data = detailRes?.data?.Data
    if (!data) return
    const resolvedById = new Map<string, {nick: string; avatar?: string}>()
    for (const raw of (Array.isArray(data.ContactList) ? data.ContactList : [])) {
        const id = clean(raw?.UserName)
        const nick = usableMemberName(clean(raw?.NickName), id)
        const avatar = [raw?.SmallHeadImgUrl, raw?.BigHeadImgUrl].find(v => typeof v === 'string' && allowedAvatarURL(v))
        if (id && nick) resolvedById.set(id, {nick, avatar})
    }
    for (const raw of (Array.isArray(data.OpenIMContactList) ? data.OpenIMContactList : [])) {
        const id = clean(raw?.tpUserName || raw?.UserName)
        const nick = usableMemberName(clean(raw?.nickname), id)
        const avatar = [raw?.smallHeadimg, raw?.bigHeadimg].find(v => typeof v === 'string' && allowedAvatarURL(v))
        if (id && nick && !resolvedById.has(id)) resolvedById.set(id, {nick, avatar})
    }
    for (const m of batch) {
        const hit = resolvedById.get(m.wxId)
        if (!hit) continue
        m.nickname = hit.nick
        m.name = m.displayName || hit.nick
        if (!m.avatarUrl && hit.avatar) { m.avatarUrl = hit.avatar; m.hasAvatar = true }
    }
}
export function createGroupMentionService(getSelf:()=>string){
    const cache = new Map<string,{at:number,members:GroupMember[]}>(),pending = new Map<string,Promise<GroupMember[]>>()
    const members = async(wxId:string,refresh = false)=>{
        if(!wxId.endsWith('@chatroom'))throw error('mentionsGroupOnly')
        const self = getSelf();if(!self)throw error('wechatOffline',503)
        const key = self + ':' + wxId,cached = cache.get(key)
        if(!refresh && cached && Date.now() - cached.at < 60000)return cached.members
        if(pending.has(key))return pending.get(key)
        const operation = (async()=>{
            try{
                const result = await groupApi.GetChatRoomMemberDetail({QID:wxId,Wxid:self})
                if(result.data.Code !== 0)throw error('groupMembersUnavailable',503)
                const list = parseGroupMembers(result.data.Data)
                await enrichMissingMemberNames(self, wxId, list, cached?.members)
                if(cache.size >= 100)cache.delete(cache.keys().next().value)
                cache.set(key,{at:Date.now(),members:list});return list
            }catch(e){throw error(e?.code === 'wechatOffline' ? 'wechatOffline' : 'groupMembersUnavailable',503)}
        })()
        pending.set(key,operation)
        try{return await operation}finally{pending.delete(key)}
    }
    const resolve = async(wxId:string,text:string,input:Required<Mentions>)=>{
        if(!wxId.endsWith('@chatroom'))throw error('mentionsGroupOnly')
        if(input.all)return {text:input.inline ? text : '@所有人\u2005' + text,mentions:{all:true,members:[],inline:input.inline},at:'notify@all'}
        const list = await members(wxId,true),selected = input.memberIds.map(id=>list.find(m=>m.wxId === id))
        if(selected.some(m=>!m))throw error('mentionMemberMissing')
        const content = input.inline ? text : selected.map(m=>'@' + m.name + '\u2005').join('') + text
        if(content.length > 4000)throw error('mentionTextTooLong')
        return {text:content,mentions:{all:false,members:selected,inline:input.inline},at:input.memberIds.join(',')}
    }
    const send = async(wxId:string,text:string,at:string)=>{
        const response = await msgApi.SendTxt({Wxid:getSelf(),ToWxid:wxId,Content:text,At:at,Type:1})
        if(response.data.Code !== 0)throw error('wechatSendRejected')
        const payload = response.data.Data?.List?.[0]
        return payload ? new ResponseMsg(payload) : null
    }
    return {members,resolve,send}
}