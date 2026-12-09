/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const fs = require('node:fs'), path = require('node:path'), vm = require('node:vm')
const {Message: WxMessage} = require('wx2tg-puppet')
const {MESSAGE_TEMPLATE_DEFAULTS: defaults, formatMessageIdentity, formatMessageText, formatMessageQuote} = require('../dist/util/MessageTemplates')

function historyRenderer(templates = {}) {
  const exports = {}
  vm.runInNewContext(fs.readFileSync(path.join(__dirname,'../dist/util/handleMsg.js'),'utf8'), {
    exports, console, Buffer,
    require: name => name === '../config' ? {config:{...defaults,...templates}} : require(path.join(__dirname,'../dist/util',name)),
  })
  return (items, context) => exports.getChatHistory({recordinfo:{datalist:{count:items.length,dataitem:items}}},
    {type:()=>WxMessage.Type.ChatHistroy,text:()=>''},WxMessage.Type,JSON.parse,'',context)
}
const item = (patch = {}) => ({datatype:1,sourcename:'原作者',sourcetime:'2026-11-13 09:10:11',datadesc:'正文 😀 [微笑]',...patch})

test('shared identity rendering honors all six configured prefixes, wrappers, defaults and body order', () => {
  const values = {...defaults, MESSAGE_DISPLAY:'#[body] | #[identity] | #[member_name]'}
  for(const kind of ['contact','official','room'])for(const bound of [false,true]){
    const key = `${kind.toUpperCase()}_MESSAGE${bound ? '_GROUP' : ''}`
    values[key] = `${key}:<b>#[name]#[br]</b>#[alias_first]#[(alias)]#[topic]#[member_name]`
    const identity = {kind,bound,name:'昵称 <&>',alias:'备注',topic:'群',memberName:'群昵称'}
    const prefix = `${key}:<b>昵称 &lt;&amp;&gt;#[br]</b>备注(备注)群群昵称`
    assert.equal(formatMessageIdentity(values,identity),prefix)
    assert.equal(formatMessageText(values,identity,'正文 😀 [微笑]'),`正文 😀 [微笑] | ${prefix} | 群昵称`)
    const blank = {...values,[key]:' \n '}
    assert.equal(formatMessageIdentity(blank,identity),'')
    const missing = {...values,[key]:undefined}
    assert.equal(formatMessageIdentity(missing,identity),kind === 'contact'
      ? ''
      : kind === 'official'
        ? '<a href="https://wx.invalid">昵称 &lt;&amp;&gt;</a>'
        : '<a href="https://wx.invalid">备注</a>')
  }
})

test('quote rendering escapes names once, honors body-only rules and retains user-chosen emoji', () => {
  const identity = {kind:'room',name:'<b>恶意</b> & "名"',memberName:'<群昵称>'}
  assert.equal(formatMessageQuote(defaults,identity,'安全 &lt;内容&gt; 😀 [微笑]'),
    '<blockquote><a href="https://wx.invalid">&lt;群昵称&gt;</a>\n安全 &lt;内容&gt; 😀 [微笑]</blockquote>')
  assert.equal(formatMessageQuote({...defaults,MESSAGE_DISPLAY:'#[body]'},identity,'正文'),'<blockquote>正文</blockquote>')
  assert.equal(formatMessageQuote({...defaults,ROOM_MESSAGE_GROUP:'⭐ #[name]',MESSAGE_DISPLAY:'<blockquote>#[identity]#[br]#[body]</blockquote>'},identity,'正文'),
    '<blockquote>⭐ &lt;b&gt;恶意&lt;/b&gt; &amp; &quot;名&quot;\n正文</blockquote>')
})

test('forwarded quote blocks use shared templates for every nested sender and preserve emoji and timestamps', async () => {
  const render = historyRenderer({ROOM_MESSAGE_GROUP:'<u>#[member_name]</u>',MESSAGE_DISPLAY:'#[body] — #[identity]'})
  const child = {recordinfo:{datalist:{count:1,dataitem:item({sourcename:'内层作者',datadesc:'内层正文 [微笑]'})}}}
  const result = await render([item({sourcename:'<原作者> & 明'}),item({datatype:17,datatitle:'内层 <&>',recordxml:child})],{kind:'room'})
  assert.match(result.content,/正文 😀 \[微笑\] — <u>&lt;原作者&gt; &amp; 明<\/u>/)
  assert.match(result.layout.rows[0].html,/正文 😀 \[微笑\] — <u>&lt;原作者&gt; &amp; 明<\/u> {2}<code>09:10<\/code>/)
  assert.doesNotMatch(result.layout.rows[0].html,/<tg-button/)
  assert.match(result.content,/<code>09:10<\/code>/)
  assert.match(result.content,/内层 &lt;&amp;&gt;/)
  assert(!result.content.includes('👤'))
  assert.equal(result.nestedRecords[0].id,'2')
  assert.match(result.nestedRecords[0].content,/内层正文 \[微笑\] — <u>内层作者<\/u>/)
  assert(!result.nestedRecords[0].content.includes('👤'))
})

test('record source group identity wins over the recipient and default/blank templates never reintroduce decorations', async () => {
  const render = historyRenderer({CONTACT_MESSAGE_GROUP:'contact #[name]',ROOM_MESSAGE_GROUP:' \n '})
  const result = await render([item({sourcename:'来源群昵称',dataitemsource:{realchatname:'source@chatroom'}}),item({sourcename:'私聊作者'})],{kind:'contact'})
  assert.match(result.content,/<b>来源群昵称<\/b> {2}<code>09:10<\/code>\n正文/)
  assert.match(result.content,/contact 私聊作者 {2}<code>09:10<\/code>\n正文/)
  assert.doesNotMatch(result.content,/style=|🔵|🟠|tg-button/)
  assert(!result.content.includes('👤'))
})

test('record times tolerate escaped separators, Unix seconds/millis and absent timestamps without dropping rows',async()=>{
  const render = historyRenderer(),seconds = 1794532211
  const result = await render([item({sourcetime:'2026-11-13&#x20;9:10:11'}),item({sourcetime:seconds,sourcename:'B'}),
    item({sourcetime:'',srcMsgCreateTime:seconds * 1000}),item({sourcetime:undefined,datadesc:'still present'})])
  assert.match(result.layout.rows[0].html,/09:10/)
  const timeText = html => (html.match(/<tg-time\b[^>]*>(.*?)<\/tg-time>/) || html.match(/<code>(.*?)<\/code>/))[1]
  assert.equal(timeText(result.layout.rows[1].html), timeText(result.layout.rows[2].html))
  assert.equal(result.layout.rows[1].unix, seconds)
  assert.equal(result.layout.rows[2].unix, seconds)
  assert.equal(result.layout.rows.length,4);assert.doesNotMatch(result.layout.rows[3].html,/undefined|NaN|<code>|<tg-time/)
  assert.match(result.layout.rows[0].html,/^<b>原作者<\/b> {2}<code>09:10<\/code>/)
  assert.equal(result.layout.rows[0].speakerDot,'🔵')
  assert.match(result.layout.rows[1].html,/^<b>B<\/b> {2}<tg-time unix="1794532211" format="t">/)
  assert.equal(result.layout.rows[1].speakerDot,'🟢')
  assert.match(result.layout.rows[2].html,/^<b>原作者<\/b> {2}<tg-time unix="1794532211" format="t">/)
  assert.equal(result.layout.rows[2].speakerDot,'🔵')
  // A missing date is a grouping boundary: do not silently merge records across an unknown day.
  assert.match(result.layout.rows[3].html,/^<b>原作者<\/b>\nstill present$/)
})

test('speaker runs group same-speaker turns cleanly with color dots for multi-speaker and standalone time pills', async()=>{
  const rows = [
    item({sourcename:'A',sourcetime:'2026-11-13 09:10:00',datadesc:'第一句'}),
    item({sourcename:'A',sourcetime:'2026-11-13 09:10:20',datatype:2}),
    item({sourcename:'A',sourcetime:'2026-11-13 09:12:00',datadesc:'隔两分钟'}),
    item({sourcename:'B',sourcetime:'2026-11-13 09:13:00',datadesc:'回复'}),
    item({sourcename:'C',sourcetime:'2026-11-13 09:14:00',datadesc:'插话'}),
    item({sourcename:'B',sourcetime:'2026-11-13 09:15:00',datadesc:'B'}),
  ]
  const result = await historyRenderer()(rows),html = Array.from(result.layout.rows,r=>r.html)
  assert.equal(result.layout.meta,'2026/11/13 · 共 6 条 · A、B、C')
  assert.equal(result.layout.rows[0].turnBreak,true)
  assert.equal(result.layout.rows[0].speakerDot,'🔵')
  assert.equal(result.layout.rows[1].turnBreak,false)
  assert.equal(result.layout.rows[1].imageId,'2')
  assert.equal(html[1],'[图片]')
  assert.equal(result.layout.rows[2].turnBreak,false)
  assert.equal(html[2],'<code>09:12</code>\n隔两分钟')
  assert.match(html[4],/^<b>C<\/b> {2}<code>09:14<\/code>\n插话$/)
  assert.equal(result.layout.rows[4].speakerDot,'🟠')
  assert.match(html[5],/^<b>B<\/b> {2}<code>09:15<\/code>\nB$/)
  assert.equal(result.layout.rows[5].speakerDot,'🟢')
  assert.doesNotMatch(html.join(''),/tg-button|callback_data|href=|style="color:/)
  const singleSpeaker = await historyRenderer()([item({sourcename:'A'}),item({sourcename:'A',datadesc:'二'})])
  assert.equal(singleSpeaker.layout.rows[0].speakerDot,undefined)
  assert.equal(singleSpeaker.layout.meta,'2026/11/13 · 共 2 条')
  const hidden = await historyRenderer({MESSAGE_DISPLAY:'#[body]'})(rows)
  assert.doesNotMatch(hidden.layout.rows[0].html,/tg-button|<b>A<\/b>/)
  assert.equal(hidden.layout.rows[0].speakerDot,undefined)
})

test('history HTML is escaped without changing attachment payloads, IDs or links', async () => {
  const render = historyRenderer({MESSAGE_DISPLAY:'<blockquote>#[identity]#[br]#[body]</blockquote>'})
  const rows = [item({datadesc:'<b>not markup</b> & [微笑]'}),item({datatype:5,datatitle:'Link <&>',link:'https://example.com/?a=1&b="2"'}),
    item({datatype:5,datatitle:'unsafe URL',link:'javascript:alert(1)'}),
    item({datatype:2,dataid:'image',cdndataurl:'synthetic-cdn',cdndatakey:'synthetic-key',datasize:32,datafmt:'jpg'}),
    item({datatype:8,datatitle:'file <&>.txt',cdndataurl:'synthetic-file',cdndatakey:'synthetic-key',datasize:32}),
    item({datatype:4,datatitle:'video <&>',cdndataurl:'synthetic-video',cdndatakey:'synthetic-key',datasize:64,sourcetime:'2026-11-14 10:20:00'})]
  const original = JSON.stringify(rows)
  const result = await render(rows)
  assert.match(result.content,/&lt;b&gt;not markup&lt;\/b&gt; &amp; \[微笑\]/)
  assert.match(result.content,/<a href="https:\/\/example.com\/\?a=1&amp;b=&quot;2&quot;">Link &lt;&amp;&gt;<\/a>/)
  assert(!result.content.includes('javascript:'))
  assert.equal((result.content.match(/<blockquote\b/g) || []).length,1)
  assert.match(result.content,/<i>── 2026\/11\/14 ──<\/i>/)
  assert.match(result.content,/<code>10:20<\/code>/)
  assert.deepEqual(Array.from(result.attachments,a=>[a.id,a.type]),[['4','image'],['5','file'],['6','video']])
  assert.equal(result.attachments[0].payload.fileNo,'synthetic-cdn')
  assert.equal(result.attachments[1].fileName,'file <&>.txt')
  assert.equal(result.attachments[2].payload.cdnDataUrl,'synthetic-video')
  assert.equal(JSON.stringify(rows),original)
})