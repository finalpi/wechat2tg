import {useEffect,useId,useRef,useState} from 'react'
import {Button} from '@/components/ui/button'
import {Card,CardHeader,CardTitle,CardDescription,CardContent,CardFooter} from '@/components/ui/card'
import {Field,FieldGroup,FieldLabel,FieldDescription,FieldSet,FieldLegend,FieldError} from '@/components/ui/field'
import {Dialog,DialogTrigger,DialogContent,DialogHeader,DialogTitle,DialogDescription,DialogFooter,DialogClose} from '@/components/ui/dialog'
import {Input} from '@/components/ui/input'
import {Textarea} from '@/components/ui/textarea'
import {Switch} from '@/components/ui/switch'
import {Tabs,TabsList,TabsTrigger,TabsContent} from '@/components/ui/tabs'
import {Select,SelectContent,SelectGroup,SelectItem,SelectTrigger,SelectValue} from '@/components/ui/select'
import {Alert,AlertDescription} from '@/components/ui/alert'
import {Badge} from '@/components/ui/badge'
import {Spinner} from '@/components/ui/spinner'
import {ApiError,request} from '@/lib/api'
import {tr,useI18n} from '@/lib/i18n'
import type {AutomationEvent,AutomationRule,AutomationRun,AutomationScope,AutomationScript,AutomationScopeIssue,Permission,RuleInput} from '@/lib/automation-contracts'

type Scope = AutomationScope & {name?:string}
interface Metadata {revision:string;scripts:AutomationScript[];rules:AutomationRule[];runs:AutomationRun[];samples:AutomationEvent[];scopes:Scope[];available:boolean;prompt:string;templates:{solitaire:string;reply:string}}
const key = (scope:AutomationScope)=>JSON.stringify([scope.source,scope.accountId,scope.groupId,scope.topicId || ''])
const cleanScope = ({source,accountId,groupId,topicId}:Scope):AutomationScope=>({source,accountId,groupId,...(topicId?{topicId}:{})})
const PERMISSION_KEYS:Permission[] = ['reply','send','solitaire.join','solitaire.create','state']
function permissionName(p:Permission):string {
  switch(p) {
    case 'reply': return tr('回复当前群','Reply to current group')
    case 'send': return tr('发送到授权目标群','Send to authorized target groups')
    case 'solitaire.join': return tr('参加微信接龙','Join WeChat solitaire')
    case 'solitaire.create': return tr('创建微信接龙','Create WeChat solitaire')
    case 'state': return tr('读写本规则持久状态','Read/write persistent rule state')
  }
}
const emptyRule:RuleInput = {name:'',scriptId:'',enabled:true,mode:'preview',scopes:[],targets:[],permissions:[],trigger:'all',keyword:'',senders:[],params:{},cooldownSeconds:10,maxActionsPerDay:20}
const completeScope = (scope:AutomationScope)=>Boolean(scope && ['wechat','telegram'].includes(scope.source)
  && typeof scope.accountId==='string' && scope.accountId.trim() && typeof scope.groupId==='string' && scope.groupId.trim())
function readScopeIssues(value:unknown):AutomationScopeIssue[] {
  if(!Array.isArray(value))return []
  return value.slice(0,60).filter((item):item is AutomationScopeIssue=>{
    if(!item || typeof item!=='object')return false
    const {path,code}=item
    return code==='required' && Array.isArray(path) && path.length===3 && ['scopes','targets'].includes(path[0])
      && Number.isInteger(path[1]) && path[1]>=0 && path[1]<30 && ['accountId','groupId'].includes(path[2])
  })
}
function getErrorNames():Record<string,string> {
  return {
    scopeRequired: tr('请选择至少一个监听群','Please select at least one group to monitor'),
    scopeIncomplete: tr('监听范围中有未选择的账号或群，请取消无效项后重新选择','Some monitored scopes are incomplete; remove invalid entries and re-select'),
    targetScopeIncomplete: tr('目标范围中有未选择的账号或群，请取消无效项后重新选择','Some target scopes are incomplete; remove invalid entries and re-select'),
    scriptRequired: tr('请选择要执行的函数','Please select a script to execute'),
    scriptNotPublished: tr('这个函数还未发布，请先在函数库发布版本','This script is not published yet; publish a version in the Script Library first'),
    scopeUnavailable: tr('所选群当前不可用，请刷新群列表并核对账号','The selected group is currently unavailable; refresh the group list and verify the account'),
    automationRuntimeUnavailable: tr('机器人尚未连接，暂时不能实际执行','Bot is not connected yet; live execution is temporarily unavailable'),
    automationValidation: tr('配置格式不正确，请检查参数、冷却时间和每日限额','Invalid configuration format; check parameters, cooldown, and daily limit'),
    conflict: tr('配置已被另一页面修改，请刷新后核对；当前输入保留。','Configuration was modified in another tab; refresh to check. Your current input is preserved.'),
    liveConfirmationRequired: tr('实际执行需要明确确认','Live execution requires explicit confirmation'),
    scriptInUse: tr('该函数仍被监听规则使用，不能删除','This script is still used by a rule and cannot be deleted'),
  }
}
function newRule(script:AutomationScript|undefined,meta:Metadata):RuleInput {
  const code = script?.versions[script.versions.length-1]?.source
  // Only exact built-in templates get known defaults. Never infer permissions
  // from arbitrary code, or re-grant permissions when loading an existing rule.
  if(script && code && code===meta.templates.solitaire)return {...emptyRule,scriptId:script.id,trigger:'solitaire.received',permissions:['solitaire.join'],params:{keyword:tr('午餐','Lunch'),entry:tr('我的报名内容','My entry')}}
  if(script && code && code===meta.templates.reply)return {...emptyRule,scriptId:script.id,trigger:'message.received',permissions:['reply'],params:{keyword:tr('帮助','help'),reply:tr('收到，稍后处理。','Got it, will handle shortly.')}}
  return {...emptyRule,scriptId:script?.id || ''}
}
function parseParams(raw:string):Record<string,unknown>|null {
  try {const value=JSON.parse(raw);return value && typeof value==='object' && !Array.isArray(value)?value:null} catch {return null}
}
function Parameters({raw,onChange}:{raw:string;onChange:(raw:string)=>void}) {
  const {t} = useI18n()
  const values=parseParams(raw)
  const [draftNumbers,setDraftNumbers]=useState<Record<string,string>>({})
  const names:Record<string,string>={keyword:t('函数关键词','Script Keyword'),entry:t('报名内容','Entry Text'),reply:t('回复内容','Reply Text'),targetPosition:t('目标位次','Target Position')}
  if(!values)return <FieldError>{t('参数格式不正确，请在高级设置中修正 JSON 对象。','Invalid parameter format; fix the JSON object in Advanced Settings.')}</FieldError>
  const fields=Object.entries(values).filter(([,value])=>['string','number','boolean'].includes(typeof value))
  return <FieldGroup className="gap-3">
    {fields.map(([key,value],index)=><Field key={key} orientation={typeof value==='boolean'?'horizontal':'vertical'}>
      <FieldLabel htmlFor={`automation-param-${index}`}>{names[key] || key}</FieldLabel>
      {typeof value==='boolean'?<Switch id={`automation-param-${index}`} checked={value} onCheckedChange={next=>onChange(JSON.stringify({...values,[key]:next},null,2))} />:
        typeof value==='number'?<Input id={`automation-param-${index}`} type="number" value={Object.prototype.hasOwnProperty.call(draftNumbers,key)?draftNumbers[key]:String(value)}
          onChange={e=>{const rawInput=e.target.value;setDraftNumbers(prev=>({...prev,[key]:rawInput}));if(!rawInput)return;const next=Number(rawInput);if(Number.isFinite(next))onChange(JSON.stringify({...values,[key]:next},null,2))}}
          onBlur={()=>{setDraftNumbers(prev=>{const next={...prev};delete next[key];return next})}} />:
        <Input id={`automation-param-${index}`} type="text" value={String(value)} onChange={e=>onChange(JSON.stringify({...values,[key]:e.target.value},null,2))} />}
    </Field>)}
    <FieldDescription>{fields.length?t('普通参数直接填写；新增或复杂参数可在高级设置中编辑。','Fill in simple parameters directly; add or edit complex parameters in Advanced Settings.'):t('没有普通参数。需要传参时，可在高级设置中添加 JSON 参数。','No simple parameters. Add JSON parameters in Advanced Settings if needed.')}</FieldDescription>
  </FieldGroup>
}
function Dropdown({label,value,items,onChange}:{label:string;value:string;items:Array<{value:string;label:string}>;onChange:(value:string)=>void}) {
  const {t} = useI18n()
  return <Field><FieldLabel>{label}</FieldLabel><Select value={value || '__none__'} onValueChange={value=>onChange(value==='__none__'?'':value)}><SelectTrigger aria-label={label}><SelectValue /></SelectTrigger><SelectContent><SelectGroup><SelectItem value="__none__">{t('请选择','Select…')}</SelectItem>{items.map(item=><SelectItem value={item.value} key={item.value}>{item.label}</SelectItem>)}</SelectGroup></SelectContent></Select></Field>
}
function ScopePicker({label,scopes,value,onChange,error,issues=[]}:{label:string;scopes:Scope[];value:AutomationScope[];onChange:(scopes:AutomationScope[])=>void;error?:string;issues?:AutomationScopeIssue[]}) {
  const {t} = useI18n()
  const [query,setQuery] = useState('')
  const invalidIndexes = value.flatMap((scope,index)=>completeScope(scope)?[]:[index+1])
  const positions = [...new Set([...invalidIndexes,...issues.map(issue=>issue.path[1]+1)])].sort((a,b)=>a-b)
  const search = useRef<HTMLInputElement>(null),errorId = useId(),invalid = Boolean(error) || positions.length>0
  useEffect(()=>{if(error)search.current?.focus()},[error])
  // Keep invalid existing selections removable, but never offer new incomplete rows.
  const candidates = [...new Map<string,Scope>([...value,...scopes.filter(completeScope)].map(s=>[key(s),s])).values()]
  return <FieldSet className="gap-2" data-invalid={invalid}><FieldLegend className="mb-0" variant="label">{label}</FieldLegend><FieldDescription>{t('只监听选中的群，Telegram 话题单独选择。','Only monitors selected groups; Telegram topics are selected individually.')}</FieldDescription>
    <Input ref={search} aria-label={t('搜索 {label}','Search {label}',{label})} aria-invalid={invalid} aria-describedby={invalid?errorId:undefined} placeholder={t('搜索群名','Search group name')} value={query} onChange={e=>setQuery(e.target.value)} />
    {invalid && <FieldError id={errorId}>{error || t('存在无效范围，请修复后保存','Invalid scopes found; fix before saving')}</FieldError>}
    {positions.length>0 && <FieldDescription>{t('第 {pos} 项范围不完整，请移除后重新选择。','Scope #{pos} is incomplete; remove and re-select.',{pos:positions.join(', ')})}</FieldDescription>}
    {invalidIndexes.length>0 && <Button type="button" variant="outline" size="sm" className="self-start" aria-label={t('移除无效 {label}','Remove invalid {label}',{label})} onClick={()=>onChange(value.filter(completeScope))}>{t('移除无效范围（{count}）','Remove invalid scopes ({count})',{count:invalidIndexes.length})}</Button>}
    {!candidates.length && <FieldDescription>{t('暂无可选群。请先登录微信 / Telegram，确认群目录或绑定已加载，再刷新配置。','No groups available yet. Sign in to WeChat / Telegram, ensure group directory or bindings are loaded, then refresh.')}</FieldDescription>}
    <div className="flex max-h-52 flex-col gap-2 overflow-y-auto">{candidates.filter(s=>!completeScope(s) || JSON.stringify(s).toLowerCase().includes(query.toLowerCase())).map(s=><Field orientation="horizontal" key={key(s)}><FieldLabel className="min-w-0 break-all">{s.source==='wechat'?t('微信','WeChat'):'Telegram'} · {s.name || s.groupId || t('未选择群（无效范围）','Unselected group (invalid scope)')}{s.topicId?t(' / 话题 {id}',' / Topic {id}',{id:s.topicId}):''}{(!completeScope(s) || !scopes.some(current=>key(current)===key(s))) && <span className="text-xs text-muted-foreground">{completeScope(s)?t('当前不可用，请核对账号或刷新目录','Currently unavailable; check account or refresh list'):t('范围不完整，请取消后重新选择','Incomplete scope; uncheck and re-select')}</span>}</FieldLabel><Switch aria-label={`${label} ${s.name || s.groupId || t('未选择群（无效范围）','Unselected group (invalid scope)')}`} checked={value.some(v=>key(v)===key(s))} onCheckedChange={checked=>onChange(checked?[...value,cleanScope(s)]:value.filter(v=>key(v)!==key(s)))} /></Field>)}</div>
  </FieldSet>
}
export function AutomationPanel({token}:{token:string}) {
  const {t, locale} = useI18n()
  const errorMap = getErrorNames()
  const scopeRequiredMsg = errorMap.scopeRequired
  const scopeIncompleteMsg = errorMap.scopeIncomplete
  const targetScopeIncompleteMsg = errorMap.targetScopeIncomplete
  const [meta,setMeta] = useState<Metadata|null>(null)
  const [tab,setTab] = useState('rules')
  const [advanced,setAdvanced] = useState(false)
  const busyRef = useRef(false)
  const ruleBaseline = useRef(JSON.stringify(emptyRule))
  const [scriptId,setScriptId] = useState(''),[name,setName] = useState(()=>tr('新函数','New Script')),[source,setSource] = useState('')
  const [ruleId,setRuleId] = useState(''),[rule,setRule] = useState<RuleInput>({...emptyRule}),[params,setParams] = useState(JSON.stringify(emptyRule.params,null,2))
  const [event,setEvent] = useState(''),[result,setResult] = useState('')
  const [requirement,setRequirement] = useState(''),[showPrompt,setShowPrompt] = useState(false)
  const [busy,setBusy] = useState(false),[error,setError] = useState(''),[notice,setNotice] = useState('')
  const [scopeIssues,setScopeIssues] = useState<AutomationScopeIssue[]>([])
  const [quickOpen,setQuickOpen] = useState(false)
  const [quickKind,setQuickKind] = useState<'solitaire'|'reply'>('solitaire')
  const [quickGroupKey,setQuickGroupKey] = useState('')
  const [quickKeyword,setQuickKeyword] = useState(()=>tr('用餐','Lunch'))
  const [quickPosition,setQuickPosition] = useState('5')
  const [quickEntry,setQuickEntry] = useState('')
  const [quickReply,setQuickReply] = useState(()=>tr('收到，稍后处理。','Got it, will handle shortly.'))
  const [quickLive,setQuickLive] = useState(false)
  const current = meta?.scripts.find(s=>s.id===scriptId)
  const dirty = !!source && (source!==current?.draft || name!==current?.name)
  const perform = async <T,>(action:()=>Promise<T>,message='')=>{
    if(busyRef.current)return
    busyRef.current=true;setBusy(true);setError('');setScopeIssues([]);setNotice('')
    try {const result=await action();if(message && result!==false)setNotice(message);return result}
    catch(e){
      const rawMsg=e instanceof Error?e.message:t('操作失败','Operation failed'),issues=e instanceof ApiError?readScopeIssues(e.issues):[]
      setError(getErrorNames()[rawMsg] || rawMsg);setScopeIssues(issues)
      if(issues.some(issue=>issue.path[0]==='scopes'))setTab('rules')
      if(issues.some(issue=>issue.path[0]==='targets')){setTab('rules');setAdvanced(true)}
    }
    finally {busyRef.current=false;setBusy(false)}
  }
  const [loadNonce,setLoadNonce] = useState(0)
  const reload = ()=>perform(async()=>{const next=await request<Metadata>('/api/automation',token);setMeta(next);return next})
  useEffect(()=>{
    const controller = new AbortController()
    setError('')
    void request<Metadata>('/api/automation',token,{signal:controller.signal}).then(next=>{
      if(controller.signal.aborted)return
      setMeta(next)
      if(next.scripts[0]){setScriptId(next.scripts[0].id);setName(next.scripts[0].name);setSource(next.scripts[0].draft)}
      else setSource(next.templates.solitaire)
      const fresh=newRule(next.scripts.find(s=>s.versions.length),next)
      ruleBaseline.current=JSON.stringify(fresh);setRule(fresh);setParams(JSON.stringify(fresh.params,null,2))
    }).catch(e=>{if(!controller.signal.aborted)setError(e instanceof Error ? e.message : tr('加载失败','Failed to load'))})
    return ()=>controller.abort()
  },[token,loadNonce])
  const ruleDirty = JSON.stringify({...rule,params:parseParams(params) || params})!==ruleBaseline.current
  useEffect(()=>{if(!dirty && !ruleDirty && !busy)return;const warn=(e:BeforeUnloadEvent)=>{e.preventDefault();e.returnValue=''};window.addEventListener('beforeunload',warn);return()=>window.removeEventListener('beforeunload',warn)},[dirty,ruleDirty,busy])
  const mutate = async (body:Record<string,unknown>)=>{
    if(!meta)throw Error(t('请先加载配置','Please load configuration first'))
    const next=await request<Metadata>('/api/automation',token,{method:'POST',body:JSON.stringify({...body,revision:meta.revision})});setMeta(next);return next
  }
  const chooseScript = (id:string)=>{
    if(dirty && !window.confirm(t('放弃未保存的函数草稿？','Discard unsaved script draft?')))return
    const script=meta?.scripts.find(s=>s.id===id);setScriptId(script ? id : '');setName(script?.name || t('新函数','New Script'));setSource(script?.draft || meta?.templates.solitaire || '')
  }
  const chooseRule = (id:string)=>{
    const saved=meta?.rules.find(r=>r.id===id)
    setRuleId(saved ? id : '');setError('');setScopeIssues([]);setNotice('');setResult('')
    if(saved){const {id:ignored,version,failures,lastRun,daily,...input}=saved;void ignored;void version;void failures;void lastRun;void daily;ruleBaseline.current=JSON.stringify(input);setRule(input);setParams(JSON.stringify(saved.params,null,2))}
    else if(meta){const fresh=newRule(meta.scripts.find(s=>s.id===scriptId && s.versions.length) || meta.scripts.find(s=>s.versions.length),meta);ruleBaseline.current=JSON.stringify(fresh);setRule(fresh);setParams(JSON.stringify(fresh.params,null,2))}
  }
  const selectRuleScript = (id:string)=>{
    if(!meta || id===rule.scriptId)return
    const fresh=newRule(meta.scripts.find(s=>s.id===id),meta)
    setRule({...rule,scriptId:id,permissions:fresh.permissions,trigger:fresh.trigger});setParams(JSON.stringify(fresh.params,null,2));setResult('')
  }
  const prepareRule = ():RuleInput=>{
    if(!rule.scopes.length)throw Error('scopeRequired')
    if(rule.scopes.some(scope=>!completeScope(scope)))throw Error('scopeIncomplete')
    if(rule.targets.some(scope=>!completeScope(scope))){setAdvanced(true);throw Error('targetScopeIncomplete')}
    const script=meta?.scripts.find(s=>s.id===rule.scriptId)
    if(!script)throw Error('scriptRequired')
    if(!script.versions.length)throw Error('scriptNotPublished')
    const values=parseParams(params)
    if(!values)throw Error(t('函数参数必须是 JSON 对象，请在高级设置中修正','Script parameters must be a JSON object; fix in Advanced Settings'))
    if(!Number.isInteger(rule.cooldownSeconds) || rule.cooldownSeconds<0 || rule.cooldownSeconds>86400)throw Error(t('冷却秒数必须是 0～86400 的整数','Cooldown seconds must be an integer between 0 and 86400'))
    if(!Number.isInteger(rule.maxActionsPerDay) || rule.maxActionsPerDay<1 || rule.maxActionsPerDay>500)throw Error(t('每日动作数必须是 1～500 的整数','Daily action limit must be an integer between 1 and 500'))
    const group=meta?.scopes.find(s=>key(s)===key(rule.scopes[0]))
    return {...rule,name:rule.name.trim() || `${group?.name || rule.scopes[0].groupId} · ${script.name}`.slice(0,100),params:values}
  }
  const saveRule = ()=>perform(async()=>{
    const input=prepareRule()
    const sep = t('、', ', ')
    const confirmLive=input.enabled && input.mode==='live' ? window.confirm(
      t(
        '确认实际执行？\n监听 {count} 个群 / 话题：{groups}\n允许操作：{perms}\n请先完成模拟测试。',
        'Confirm live execution?\nMonitoring {count} group(s)/topic(s): {groups}\nAllowed actions: {perms}\nPlease run a dry-run test first.',
        {
          count: input.scopes.length,
          groups: input.scopes.map(s=>meta?.scopes.find(item=>key(item)===key(s))?.name || s.groupId).join(sep),
          perms: input.permissions.map(p=>permissionName(p)).join(sep) || t('仅记录日志','Log only'),
        },
      ),
    ) : false
    if(input.enabled && input.mode==='live' && !confirmLive)return false
    const old=new Set(meta?.rules.map(r=>r.id))
    const next=await mutate({operation:'saveRule',...(ruleId?{id:ruleId}:{}),rule:input,confirmLive})
    if(!ruleId)setRuleId(next.rules.find(r=>!old.has(r.id))?.id || '')
    ruleBaseline.current=JSON.stringify(input)
    setRule(input)
  },t('监听已保存。','Rule saved.'))
  const toggleRuleQuick = (target:AutomationRule, patch:Partial<RuleInput>, confirmMsg?:string)=>perform(async()=>{
    const {id,version,failures,lastRun,daily,...base}=target
    void version;void failures;void lastRun;void daily
    const updated:RuleInput={...base,...patch}
    const needsLiveConfirm = updated.enabled && updated.mode==='live' && !(target.enabled && target.mode==='live')
    const prompt = confirmMsg || (needsLiveConfirm ? t('确认启用「{name}」的实际执行？请先确认已完成模拟测试。','Enable live execution for "{name}"? Make sure you have run a simulation test first.',{name:target.name}) : undefined)
    if(prompt && !window.confirm(prompt))return false
    const confirmLive=updated.enabled && updated.mode==='live'
    const next=await mutate({operation:'saveRule',id,rule:updated,confirmLive})
    if(ruleId===id){ruleBaseline.current=JSON.stringify(updated);setRule(updated)}
    return next
  },t('规则状态已更新。','Rule status updated.'))
  const createQuickRule = ()=>perform(async()=>{
    if(!meta)throw Error(t('请先加载配置','Please load configuration first'))
    const eligibleScopes = meta.scopes.filter(s => completeScope(s) && (quickKind !== 'solitaire' || s.source === 'wechat'))
    const chosen=eligibleScopes.find(s=>key(s)===quickGroupKey) || eligibleScopes[0]
    if(!chosen || !completeScope(chosen))throw Error(quickKind==='solitaire'?t('请先选择一个可用的微信群组','Please select an available WeChat group first'):t('请先选择一个可用的群组','Please select an available group first'))
    const willBeLive = quickLive && meta.available
    if(willBeLive && !window.confirm(t('确认创建并立即实际执行？\n监听群组：{group}\n请先确认规则条件符合预期。','Create and enable live execution immediately?\nMonitored group: {group}\nMake sure the rule conditions match your expectations.',{group:chosen.name || chosen.groupId})))return false
    const kw=quickKeyword.trim()
    const pos=Math.max(1,Math.min(200,Number(quickPosition) || 1))
    const entry=quickEntry.trim()
    const isSol=quickKind==='solitaire'
    const scriptName=isSol
      ? t('{group} · 自动接龙（第{pos}位）','{group} · Auto Solitaire (#{pos})',{group:chosen.name || chosen.groupId,pos}).slice(0,80)
      : t('{group} · 关键词回复','{group} · Keyword Reply',{group:chosen.name || chosen.groupId}).slice(0,80)
    const scriptSource=isSol
      ? `export default async function handler(event, api, params) {\n  if (event.type !== 'solitaire.received' || !event.solitaire) return\n  const title = String(event.solitaire.title || event.text || '')\n  if (params.keyword && !title.includes(String(params.keyword))) return\n  const count = event.solitaire.entryCount\n  if (!Number.isSafeInteger(count) || count < 1) {\n    api.log('Missing native entryCount, stopping auto-join')\n    return\n  }\n  const targetPos = Number(params.targetPosition || 1)\n  if (count < targetPos - 1) {\n    api.log('Current count ' + count + ' < target position ' + targetPos)\n    return\n  }\n  const entry = params.entry ? String(params.entry) : undefined\n  if (!event.solitaire.id) return\n  await api.solitaire.join({ solitaireId: event.solitaire.id, ...(entry ? { entry } : {}) })\n}`
      : `export default async function handler(event, api, params) {\n  if (event.type !== 'message.received') return\n  const text = String(event.text || '')\n  if (params.keyword && !text.includes(String(params.keyword))) return\n  if (params.reply) await api.replyText(String(params.reply))\n}`
    const oldIds=new Set(meta.scripts.map(s=>s.id))
    const afterSave=await request<Metadata>('/api/automation',token,{method:'POST',body:JSON.stringify({operation:'saveScript',revision:meta.revision,script:{name:scriptName,source:scriptSource}})})
    setMeta(afterSave)
    const createdScript=afterSave.scripts.find(s=>!oldIds.has(s.id)) || afterSave.scripts[afterSave.scripts.length-1]
    if(!createdScript)throw Error(t('创建函数失败','Failed to create script'))
    const afterPub=await request<Metadata>('/api/automation',token,{method:'POST',body:JSON.stringify({operation:'publishScript',revision:afterSave.revision,id:createdScript.id})})
    setMeta(afterPub)
    const ruleInput:RuleInput={
      name:scriptName,
      scriptId:createdScript.id,
      enabled:true,
      mode:willBeLive && afterPub.available ? 'live' : 'preview',
      scopes:[cleanScope(chosen)],
      targets:[],
      permissions:isSol ? ['solitaire.join'] : ['reply'],
      trigger:isSol ? 'solitaire.received' : 'message.received',
      keyword:'',
      senders:[],
      params:isSol ? {keyword:kw,targetPosition:pos,...(entry?{entry}:{})} : {keyword:kw,reply:quickReply.trim() || t('收到','Got it')},
      cooldownSeconds:10,
      maxActionsPerDay:20,
    }
    const finalMeta=await request<Metadata>('/api/automation',token,{method:'POST',body:JSON.stringify({operation:'saveRule',revision:afterPub.revision,rule:ruleInput,confirmLive:ruleInput.mode==='live'})})
    setMeta(finalMeta)
    setQuickOpen(false)
    return finalMeta
  },t('快捷自动化规则已创建并启用。','Quick automation rule created and enabled.'))
  const makeSample = ()=>{
    const scope=rule.scopes[0] || meta?.scopes[0] || {source:'wechat',accountId:'sample-account',groupId:'sample@chatroom'}
    const solitaire=scope.source==='wechat' && rule.trigger!=='message.received' && (rule.trigger==='solitaire.received' || meta?.scripts.find(s=>s.id===rule.scriptId)?.draft.includes('api.solitaire'))
    setEvent(JSON.stringify({...cleanScope(scope),id:'sample-message',type:solitaire?'solitaire.received':'message.received',text:String(parseParams(params)?.keyword || rule.keyword || (solitaire?t('#接龙 午餐','#Solitaire Lunch'):t('帮助','help'))),sender:{id:'sample-user',name:t('测试成员','Test Member')},timestamp:Date.now(),self:false,...(solitaire?{solitaire:{id:'sample-round',title:String(parseParams(params)?.keyword || rule.keyword || t('#接龙 午餐','#Solitaire Lunch')),messageId:'9007199254740993123'}}:{})},null,2))
  }
  if(!meta)return <div className="flex flex-col gap-3">{error?<><Alert variant="destructive"><AlertDescription>{error}</AlertDescription></Alert><Button variant="outline" className="self-start" onClick={()=>setLoadNonce(v=>v+1)}>{t('重试','Retry')}</Button></>:<Spinner />}</div>
  return <Card className="rounded-2xl border-border/80 bg-card/90 shadow-xs">
    <CardHeader><div className="flex flex-wrap items-center justify-between gap-2"><CardTitle>{t('群消息自动化','Group Automation')} <Badge variant="outline">{t('快捷 + 脚本','Quick + Scripts')}</Badge></CardTitle><div className="flex flex-wrap gap-2"><Dialog open={quickOpen} onOpenChange={setQuickOpen}><DialogTrigger asChild><Button size="sm" disabled={busy}>{t('一键新建规则','Quick Rule')}</Button></DialogTrigger><DialogContent className="max-h-[85dvh] overflow-y-auto"><DialogHeader><DialogTitle>{t('一键新建常用自动化','Create Quick Automation')}</DialogTitle><DialogDescription>{t('无需写代码或手动配置权限，选群填参数后自动生成并发布规则。','No coding or manual permission setup needed. Pick a group and fill in parameters to generate and publish a rule.')}</DialogDescription></DialogHeader><FieldSet disabled={busy}><FieldGroup className="gap-3"><Dropdown label={t('规则类型','Rule Type')} value={quickKind} onChange={v=>setQuickKind(v==='reply'?'reply':'solitaire')} items={[{value:'solitaire',label:t('群自动接龙（达到第 N 位自动报名）','Auto Solitaire (join at position N)')},{value:'reply',label:t('关键词自动回复','Keyword Auto-Reply')}]} /><Dropdown label={quickKind==='solitaire'?t('监听微信群','Monitored WeChat Group'):t('监听群组','Monitored Group')} value={quickGroupKey || (meta.scopes.find(s => completeScope(s) && (quickKind !== 'solitaire' || s.source === 'wechat')) ? key(meta.scopes.find(s => completeScope(s) && (quickKind !== 'solitaire' || s.source === 'wechat'))!) : '')} onChange={setQuickGroupKey} items={meta.scopes.filter(s => completeScope(s) && (quickKind !== 'solitaire' || s.source === 'wechat')).map(s=>({value:key(s),label:`${s.source==='wechat'?t('微信','WeChat'):'TG'} · ${s.name || s.groupId}`}))} /><Field><FieldLabel htmlFor="quick-kw">{t('标题 / 消息包含关键词（留空匹配全部）','Title / Message Keyword (empty matches all)')}</FieldLabel><Input id="quick-kw" value={quickKeyword} onChange={e=>setQuickKeyword(e.target.value)} placeholder={t('例如：用餐 或 午餐','e.g. Lunch or Dinner')} /></Field>{quickKind==='solitaire'?<><Field><FieldLabel htmlFor="quick-pos">{t('目标接龙位次（第几位报名）','Target Solitaire Position')}</FieldLabel><Input id="quick-pos" type="number" min={1} max={200} value={quickPosition} onChange={e=>setQuickPosition(e.target.value)} /><FieldDescription>{t('填 5 表示前 4 位报名后自动接第 5 位；填 1 表示出现就立刻接龙。','Enter 5 to auto-join as #5 after 4 entries; enter 1 to join immediately.')}</FieldDescription></Field><Field><FieldLabel htmlFor="quick-entry">{t('报名内容（留空默认用你的群昵称）','Entry Text (defaults to your group nickname)')}</FieldLabel><Input id="quick-entry" value={quickEntry} onChange={e=>setQuickEntry(e.target.value)} placeholder={t('留空自动使用本群昵称','Leave blank to use group nickname')} /></Field></>:<Field><FieldLabel htmlFor="quick-reply">{t('自动回复内容','Auto-Reply Text')}</FieldLabel><Textarea id="quick-reply" value={quickReply} onChange={e=>setQuickReply(e.target.value)} /></Field>}<Field orientation="horizontal"><FieldLabel htmlFor="quick-live">{t('创建后直接实际执行（关闭则仅预览日志）','Run live immediately (preview/log only if off)')}</FieldLabel><Switch id="quick-live" checked={quickLive} onCheckedChange={setQuickLive} /></Field></FieldGroup></FieldSet><DialogFooter><DialogClose asChild><Button variant="outline">{t('取消','Cancel')}</Button></DialogClose><Button disabled={busy} onClick={()=>void createQuickRule()}>{t('创建并生效','Create & Activate')}</Button></DialogFooter></DialogContent></Dialog><Button variant="outline" size="sm" disabled={busy} onClick={()=>void reload()}>{t('刷新','Refresh')}</Button></div></div><CardDescription>{t('上方直接一键开关或新建常用规则；下方可展开高级脚本与模拟测试。','Toggle or create quick rules above; configure advanced scripts and dry-run tests below.')}</CardDescription></CardHeader>
    <CardContent className="flex min-w-0 flex-col gap-4">
      {!meta.available && <Alert><AlertDescription>{t('微信离线时可编辑脚本与模拟测试，登录后即可启用自动执行。','You can edit scripts and run simulations while WeChat is offline; sign in to enable live execution.')}</AlertDescription></Alert>}
      {error && (![scopeRequiredMsg,scopeIncompleteMsg].includes(error) || tab!=='rules') && <Alert variant="destructive"><AlertDescription>{error}</AlertDescription></Alert>}
      {notice && <p role="status" className="text-sm text-muted-foreground">{notice}</p>}
      {meta.rules.length > 0 && <div className="flex flex-col gap-2">
        {meta.rules.map(item=>{
          const groupNames=item.scopes.map(s=>meta.scopes.find(c=>key(c)===key(s))?.name || s.groupId).join(t('、',', '))
          return <div key={item.id} className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-border/75 bg-background/50 px-3.5 py-2.5">
            <div className="flex min-w-0 flex-1 flex-col gap-0.5">
              <div className="flex flex-wrap items-center gap-1.5">
                <span className="truncate text-sm font-medium">{item.name}</span>
                <Badge variant={item.mode==='live'?'default':'secondary'}>{item.mode==='live'?t('实际执行','Live'):t('仅预览','Preview')}</Badge>
                <Badge variant="outline">{item.trigger==='solitaire.received'?t('接龙','Solitaire'):item.trigger==='message.received'?t('文本','Text'):t('全部','All')}</Badge>
                {item.failures > 0 && <Badge variant="destructive">{t('失败 {n} 次','{n} failures',{n:item.failures})}</Badge>}
              </div>
              <p className="truncate text-xs text-muted-foreground">{t('群：','Groups: ')}{groupNames || t('未指定','None')} · {t('今日','Today')} <span className="tabular-nums">{item.daily?.count ?? 0}/{item.maxActionsPerDay}</span></p>
            </div>
            <div className="flex items-center gap-2">
              <Button variant="outline" size="sm" disabled={busy} onClick={()=>void toggleRuleQuick(item,{mode:item.mode==='live'?'preview':'live'},item.mode==='live'?undefined:t('确认将「{name}」切为实际执行？','Switch "{name}" to live execution?',{name:item.name}))}>{item.mode==='live'?t('切回预览','Switch to Preview'):t('开启执行','Go Live')}</Button>
              <Button variant="ghost" size="sm" disabled={busy} onClick={()=>{chooseRule(item.id);setTab('rules')}}>{t('编辑','Edit')}</Button>
              <Switch aria-label={t('启用 {name}','Enable {name}',{name:item.name})} disabled={busy} checked={item.enabled} onCheckedChange={enabled=>void toggleRuleQuick(item,{enabled})} />
            </div>
          </div>
        })}
      </div>}
      <Tabs value={tab} onValueChange={setTab}>
        <TabsList className="flex h-auto flex-wrap"><TabsTrigger value="rules">{t('群消息监听','Rules')}</TabsTrigger><TabsTrigger value="runs">{t('运行记录','Runs')}</TabsTrigger><TabsTrigger value="scripts">{t('函数库','Scripts')}</TabsTrigger><TabsTrigger value="test">{t('模拟测试','Dry Run')}</TabsTrigger></TabsList>
        <TabsContent value="scripts">
          <FieldSet disabled={busy}><FieldGroup>
            <div className="flex flex-wrap items-end gap-3"><div className="min-w-48 flex-1"><Dropdown label={t('选择函数','Select Script')} value={scriptId} onChange={chooseScript} items={meta.scripts.map(s=>({value:s.id,label:s.name}))} /></div><Button variant="outline" onClick={()=>chooseScript('')}>{t('新建函数','New Script')}</Button></div>
            <Field><FieldLabel htmlFor="automation-name">{t('函数名称','Script Name')}</FieldLabel><Input id="automation-name" value={name} onChange={e=>setName(e.target.value)} maxLength={100} /></Field>
            <div className="flex flex-wrap gap-2"><Button variant="outline" onClick={()=>setSource(meta.templates.solitaire)}>{t('插入自动接龙模板','Insert Solitaire Template')}</Button><Button variant="outline" onClick={()=>setSource(meta.templates.reply)}>{t('插入关键词回复模板','Insert Keyword Reply Template')}</Button>{current && current.versions.length>1 && <Button variant="outline" onClick={()=>{if(current)setSource(current.versions[current.versions.length-2].source)}}>{t('上一版恢复为草稿','Restore Previous Version')}</Button>}</div>
            <Field><FieldLabel htmlFor="automation-source">{t('JavaScript 函数','JavaScript Script')} {dirty && t('· 未保存','· Unsaved')}</FieldLabel><Textarea id="automation-source" spellCheck={false} className="min-h-72 font-mono" value={source} onChange={e=>setSource(e.target.value)} /><FieldDescription>{t('入口签名：','Entry signature: ')}export default async function handler(event, api, params)</FieldDescription></Field>
            <div className="flex flex-wrap gap-2"><Button onClick={()=>void perform(async()=>{const old=new Set(meta.scripts.map(s=>s.id));const next=await mutate({operation:'saveScript',script:{...(scriptId?{id:scriptId}:{}),name,source}});if(!scriptId)setScriptId(next.scripts.find(s=>!old.has(s.id))?.id || '')},t('草稿已保存。','Draft saved.'))}>{t('保存草稿','Save Draft')}</Button><Button variant="secondary" disabled={!scriptId || dirty} onClick={()=>{if(window.confirm(t('确认发布当前函数版本？','Publish the current script version?')))void perform(()=>mutate({operation:'publishScript',id:scriptId}),t('已发布新版本。','New version published.'))}}>{t('发布函数版本','Publish Version')}</Button><Button variant="outline" disabled={!scriptId} onClick={()=>{if(window.confirm(t('确认删除此函数？','Delete this script?')))void perform(async()=>{const next=await mutate({operation:'deleteScript',id:scriptId});const first=next.scripts[0];setScriptId(first?.id || '');setName(first?.name || t('新函数','New Script'));setSource(first?.draft || '')})}}>{t('删除函数','Delete Script')}</Button></div>
            <FieldSet><FieldLegend>{t('AI 辅助编写','AI Script Assistant')}</FieldLegend><FieldDescription>{t('输入需求由 AI 生成脚本草稿，或复制提示词到外部 AI。','Describe what you need and let AI generate a draft script, or copy the prompt for an external AI.')}</FieldDescription><Field><FieldLabel htmlFor="automation-requirement">{t('我要实现的操作','What should this script do?')}</FieldLabel><Textarea id="automation-requirement" value={requirement} maxLength={4000} placeholder={t('例如：收到标题含午餐的微信接龙时，按第 5 位自动报名。','e.g. When a WeChat solitaire containing "Lunch" arrives, auto-join as #5.')} onChange={e=>setRequirement(e.target.value)} /></Field><div className="flex flex-wrap gap-2"><Button variant="outline" onClick={()=>void perform(async()=>{setShowPrompt(true);if(navigator.clipboard)await navigator.clipboard.writeText(meta.prompt+requirement)},t('提示词已复制。','Prompt copied.'))}>{t('复制 AI 提示词','Copy AI Prompt')}</Button><Button variant="outline" disabled={!requirement.trim()} onClick={()=>void perform(async()=>{const generated=await request<{source:string}>('/api/automation/generate',token,{method:'POST',body:JSON.stringify({requirement})});setSource(generated.source)},t('已生成脚本草稿，确认无误后保存并发布即可。','Script draft generated. Review, save, and publish when ready.'))}>{t('用配置的 AI 生成草稿','Generate Draft with AI')}</Button></div>{showPrompt && <Textarea aria-label={t('完整 AI 提示词','Full AI Prompt')} readOnly className="min-h-48 font-mono" value={meta.prompt+requirement} />}</FieldSet>
          </FieldGroup></FieldSet>
        </TabsContent>
        <TabsContent value="rules"><FieldSet disabled={busy}><FieldGroup className="gap-4">
          <div className="flex flex-wrap items-end gap-3"><div className="min-w-0 flex-1"><Dropdown label={t('已有监听','Existing Rules')} value={ruleId} onChange={chooseRule} items={meta.rules.map(r=>({value:r.id,label:`${r.enabled?'●':'○'} ${r.name} · ${r.mode==='live'?t('实际执行','Live'):t('预览','Preview')}`}))} /></div><Button variant="outline" onClick={()=>chooseRule('')}>{t('新建监听','New Rule')}</Button></div>
          <ScopePicker label={t('监听群组','Monitored Groups')} issues={scopeIssues.filter(issue=>issue.path[0]==='scopes')} error={[scopeRequiredMsg,scopeIncompleteMsg].includes(error)?error:undefined} scopes={meta.available?meta.scopes:[{source:'wechat',accountId:'sample-account',groupId:'sample@chatroom',name:t('离线模拟群（不会真实发送）','Offline Mock Group (no real sends)')}]} value={rule.scopes} onChange={scopes=>{setRule({...rule,scopes});setNotice('');setScopeIssues(current=>current.filter(issue=>issue.path[0]!=='scopes'));if([scopeRequiredMsg,scopeIncompleteMsg].includes(error))setError('')}} />
          <Dropdown label={t('什么时候触发','Trigger')} value={rule.trigger} onChange={trigger=>setRule({...rule,trigger:trigger as RuleInput['trigger']})} items={[{value:'all',label:t('收到文本或微信接龙','Text message or WeChat solitaire')},{value:'message.received',label:t('收到文本消息','Text message received')},{value:'solitaire.received',label:t('收到微信接龙','WeChat solitaire received')}]} />
          <Dropdown label={t('执行函数','Script')} value={rule.scriptId} onChange={selectRuleScript} items={meta.scripts.filter(s=>s.versions.length).map(s=>({value:s.id,label:s.name}))} />
          {!meta.scripts.some(s=>s.versions.length) && <Alert><AlertDescription>{t('还没有可用函数。','No published scripts yet.')}<Button variant="link" onClick={()=>setTab('scripts')}>{t('去函数库创建','Create in Script Library')}</Button>{t('可直接使用关键词回复或自动接龙模板，保存并发布后再选择。','Use a keyword reply or solitaire template, then save and publish to select it.')}</AlertDescription></Alert>}
          <FieldDescription>{t('切换函数会重置参数与权限；已有监听不会自动增加授权。','Switching scripts resets parameters and permissions; existing rules never gain permissions automatically.')}</FieldDescription>
          <Parameters raw={params} onChange={setParams} />
          <Dropdown label={t('允许的操作','Allowed Action')} value={!rule.permissions.length?'log':rule.permissions.length===1 && ['reply','solitaire.join'].includes(rule.permissions[0])?rule.permissions[0]:'custom'} onChange={value=>{if(value==='custom'){setAdvanced(true);return}setRule({...rule,permissions:value==='log'?[]:[value as Permission]})}} items={[{value:'log',label:t('仅记录日志','Log only')},{value:'reply',label:t('回复当前群','Reply to current group')},{value:'solitaire.join',label:t('参加当前群的微信接龙','Join WeChat solitaire in current group')},{value:'custom',label:t('自定义权限（高级设置）','Custom permissions (Advanced)')}]} />
          <Dropdown label={t('运行方式','Execution Mode')} value={rule.mode} onChange={mode=>setRule({...rule,mode:mode as RuleInput['mode']})} items={[{value:'preview',label:t('只预览，不发送','Preview only (do not send)')},{value:'live',label:t('实际执行（保存时需确认）','Live execution (requires confirmation)')}]} />
          <Field orientation="horizontal"><FieldLabel htmlFor="automation-enabled">{t('启用监听','Enable Rule')}</FieldLabel><Switch id="automation-enabled" checked={rule.enabled} onCheckedChange={enabled=>setRule({...rule,enabled})} /></Field>
          <div className="flex flex-wrap gap-2">
            <Button onClick={()=>void saveRule()}>{t('保存监听','Save Rule')}</Button>
            <Button variant="outline" onClick={()=>{makeSample();setTab('test')}}>{t('模拟这条规则','Simulate Rule')}</Button>
            <Dialog open={advanced} onOpenChange={setAdvanced}><DialogTrigger asChild><Button variant="outline">{t('高级设置','Advanced Settings')}</Button></DialogTrigger><DialogContent className="max-h-[85dvh] overflow-y-auto">
              <DialogHeader><DialogTitle>{t('高级设置','Advanced Settings')}</DialogTitle><DialogDescription>{t('按需调整关键词过滤、冷却时间与每日执行上限。','Adjust keyword filters, cooldowns, permissions, and daily action caps.')}</DialogDescription></DialogHeader>
              <FieldSet disabled={busy}><FieldGroup>
                <Field><FieldLabel htmlFor="automation-rule-name">{t('规则名称','Rule Name')}</FieldLabel><Input id="automation-rule-name" maxLength={100} value={rule.name} onChange={e=>setRule({...rule,name:e.target.value})} placeholder={t('留空按群名和函数自动命名','Leave blank to auto-name from group & script')} /></Field>
                <Field><FieldLabel htmlFor="automation-keyword">{t('额外筛选：消息或接龙标题包含','Extra Filter: Message or Solitaire Contains')}</FieldLabel><Input id="automation-keyword" value={rule.keyword} onChange={e=>setRule({...rule,keyword:e.target.value})} placeholder={t('留空不过滤，函数内仍可自行判断','Leave blank for no filter; script can still filter')} /></Field>
                <Field><FieldLabel htmlFor="automation-senders">{t('指定发送者 ID（可选，逗号分隔）','Specific Sender IDs (optional, comma-separated)')}</FieldLabel><Input id="automation-senders" value={rule.senders.join(',')} onChange={e=>setRule({...rule,senders:e.target.value.split(',').map(s=>s.trim()).filter(Boolean)})} /></Field>
                <Field><FieldLabel htmlFor="automation-params">{t('完整函数参数（JSON）','Full Script Parameters (JSON)')}</FieldLabel><Textarea id="automation-params" className="font-mono" value={params} onChange={e=>setParams(e.target.value)} /></Field>
                <FieldSet><FieldLegend variant="label">{t('能力授权','Permissions')}</FieldLegend><FieldDescription>{t('只授予函数需要的操作。跨群发送还必须选择目标群；原生接龙缺少稳定标识时停止。','Grant only what the script needs. Cross-group sends also require selecting target groups; native solitaire stops if stable IDs are missing.')}</FieldDescription>{PERMISSION_KEYS.map(p=><Field orientation="horizontal" key={p}><FieldLabel htmlFor={'automation-permission-'+p}>{permissionName(p)}</FieldLabel><Switch id={'automation-permission-'+p} checked={rule.permissions.includes(p)} onCheckedChange={checked=>setRule({...rule,permissions:checked?[...rule.permissions,p]:rule.permissions.filter(v=>v!==p)})} /></Field>)}</FieldSet>
                {(rule.permissions.includes('send') || rule.targets.some(scope=>!completeScope(scope)) || scopeIssues.some(issue=>issue.path[0]==='targets')) && <ScopePicker label={t('允许发送的目标群','Authorized Target Groups')} issues={scopeIssues.filter(issue=>issue.path[0]==='targets')} error={error===targetScopeIncompleteMsg?error:undefined} scopes={meta.scopes} value={rule.targets} onChange={targets=>{setRule({...rule,targets});setNotice('');setScopeIssues(current=>current.filter(issue=>issue.path[0]!=='targets'));if(error===targetScopeIncompleteMsg)setError('')}} />}
                <Field><FieldLabel htmlFor="automation-cooldown">{t('冷却秒数','Cooldown (seconds)')}</FieldLabel><Input id="automation-cooldown" type="number" min={0} max={86400} value={rule.cooldownSeconds} onChange={e=>setRule({...rule,cooldownSeconds:Number(e.target.value)})} /></Field>
                <Field><FieldLabel htmlFor="automation-quota">{t('每日最多动作数','Max Actions per Day')}</FieldLabel><Input id="automation-quota" type="number" min={1} max={500} value={rule.maxActionsPerDay} onChange={e=>setRule({...rule,maxActionsPerDay:Number(e.target.value)})} /></Field>
              </FieldGroup></FieldSet>
              <DialogFooter><DialogClose asChild><Button>{t('完成设置','Done')}</Button></DialogClose></DialogFooter>
            </DialogContent></Dialog>
            {ruleId && <Button variant="outline" onClick={()=>{if(window.confirm(t('删除这条监听？历史去重记录会保留，避免重复报名。','Delete this rule? Deduplication history is kept to prevent duplicate entries.')))void perform(async()=>{await mutate({operation:'deleteRule',id:ruleId});chooseRule('')})}}>{t('删除监听','Delete Rule')}</Button>}
          </div>
        </FieldGroup></FieldSet></TabsContent>
        <TabsContent value="test"><FieldSet disabled={busy}><FieldGroup>
          <Alert><AlertDescription>{t('模拟运行仅用于预览动作与日志，不会实际发送消息。','Dry-run mode only previews actions and logs; no real messages are sent.')}</AlertDescription></Alert>
          <div className="flex flex-wrap gap-2"><Button variant="outline" onClick={makeSample}>{t('生成模拟事件','Generate Sample Event')}</Button></div>
          <Dropdown label={t('选择最近的真实事件','Pick a Recent Real Event')} value="" onChange={id=>{const sample=meta.samples.find((_sample,i)=>String(i)===id);if(sample)setEvent(JSON.stringify(sample,null,2))}} items={meta.samples.map((s,i)=>({value:String(i),label:`${s.source} · ${s.groupId} · ${s.text.slice(0,40)}`}))} />
          <Field><FieldLabel htmlFor="automation-event">{t('测试事件 JSON（可编辑）','Test Event JSON (editable)')}</FieldLabel><Textarea id="automation-event" spellCheck={false} className="min-h-64 font-mono" value={event} onChange={e=>setEvent(e.target.value)} /></Field>
          <Button onClick={()=>void perform(async()=>{const script=meta.scripts.find(s=>s.id===rule.scriptId);if(!script)throw Error(t('请先在群消息监听选择函数','Select a script in Rules first'));let input:unknown;try{input=JSON.parse(event)}catch{throw Error(t('测试事件不是合法 JSON','Test event is not valid JSON'))};const response=await request('/api/automation/test',token,{method:'POST',body:JSON.stringify({...(ruleId?{id:ruleId}:{}),rule:prepareRule(),source:script.draft,event:input})});setResult(JSON.stringify(response,null,2))})}>{t('模拟运行（不会发送）','Run Dry-Run (No Sends)')}</Button>
          {result && <Field><FieldLabel htmlFor="automation-test-result">{t('动作预览与日志','Action Preview & Logs')}</FieldLabel><Textarea id="automation-test-result" readOnly className="min-h-48 font-mono" value={result} /></Field>}
        </FieldGroup></FieldSet></TabsContent>
        <TabsContent value="runs"><div className="flex flex-col gap-3">{!meta.runs.length && <Alert><AlertDescription>{t('尚无运行记录。保存并启用预览规则后，新消息会在这里显示动作计划；历史消息不会补跑。','No runs yet. After saving and enabling a preview rule, new messages will appear here; historical messages are not replayed.')}</AlertDescription></Alert>}{meta.runs.map(run=><Card key={run.id}><CardHeader><CardTitle className="flex flex-wrap items-center gap-2">{run.ruleName}<Badge variant={run.status==='failed' || run.status==='unknown'?'destructive':'secondary'}>{run.status}</Badge></CardTitle><CardDescription>{new Date(run.time).toLocaleString(locale)} · {run.event.source} · {run.event.groupId} · {run.mode}</CardDescription></CardHeader><CardContent><p className="break-all text-sm">{run.error || run.logs.join(' / ') || t('执行完成','Completed')}</p><Textarea aria-label={t('运行详情','Run details')} readOnly className="mt-3 font-mono" value={JSON.stringify({event:run.event,actions:run.actions,logs:run.logs},null,2)} /></CardContent><CardFooter><Button variant="outline" onClick={()=>{setEvent(JSON.stringify(run.event,null,2));chooseRule(run.ruleId);setTab('test')}}>{t('作为模拟输入（不重发）','Use as Dry-Run Input')}</Button></CardFooter></Card>)}</div></TabsContent>
      </Tabs>
    </CardContent><CardFooter><p className="text-xs text-muted-foreground">{t('同一轮接龙自动防重复报名；连续失败 3 次将自动暂停规则。','Duplicate joins in the same solitaire round are prevented automatically; 3 consecutive failures pause the rule.')}</p></CardFooter>
  </Card>
}
