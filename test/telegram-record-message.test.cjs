/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test'),assert = require('node:assert/strict'),http = require('node:http'),{once} = require('node:events')
const {Telegram} = require('telegraf'), sharp = require('sharp')
const {prepareRecordMessage} = require('../dist/util/TelegramRecordMessage')

test('Telegraf uploads record text and photo together; only unavailable attachments keep their buttons', {timeout:10000},async t=>{
  const layout = {header:'记录',rows:[{html:'<b>🔵 甲</b>\n你好'},{html:'🟢 乙',imageId:'2'},{html:'照片失效',imageId:'3'},{html:'结束'}]}
  const photos = ['2','3'].map(id=>({id,type:'image',payload:{dataLen:100,fileNo:'private-cdn-id',fileAesKey:'private-key'}}))
  const image = await sharp({create:{width:2,height:2,channels:3,background:'white'}}).jpeg().toBuffer()
  const out = await prepareRecordMessage(layout,photos,async a=>a.id === '2' ? image : undefined,html=>html)
  assert.deepEqual(out.remaining.map(a=>a.id),['3'])
  let body = ''
  const server = http.createServer(async(req,res)=>{
    assert(req.url.endsWith('/sendRichMessage'));for await(const chunk of req)body += chunk.toString()
    res.writeHead(200,{'Content-Type':'application/json'});res.end('{"ok":true,"result":{"message_id":99}}')
  })
  server.listen(0,'127.0.0.1');await once(server,'listening')
  t.after(async()=>{server.closeAllConnections();await new Promise(resolve=>server.close(resolve))})
  const telegram = new Telegram('123:synthetic',{apiRoot:`http://127.0.0.1:${server.address().port}`})
  await telegram.callApi('sendRichMessage',{...out.payload,chat_id:-100,message_thread_id:77,reply_parameters:JSON.stringify({message_id:78}),reply_markup:{inline_keyboard:[[{text:'下载图片',callback_data:'chrfw:99:root:3'}]]}})
  const rich = JSON.parse(body.match(/name="rich_message"\r\n\r\n([^\r]+)\r\n/)[1])
  assert.match(rich.html,/你好[\s\S]*tg:\/\/photo\?id=img_2[\s\S]*结束/)
  assert.equal(rich.media[0].media.media,'attach://img_2');assert.match(body,/name="img_2"; filename="img_2.jpg"/)
  assert.doesNotMatch(body,/private-cdn-id|private-key|attach:\/\/img_3/)
  assert.match(body,/name="reply_parameters"\r\n\r\n\{"message_id":78\}/)
})

test('structured record layout uses Plan 3 dividers, color dots, code time pills, collages and details', async () => {
  const image = await sharp({create:{width:2,height:2,channels:3,background:'white'}}).jpeg().toBuffer()
  const layout = {
    header: '群聊的聊天记录\n2026/12/01 ～ 2026/12/02 · 共 7 条 · 张三、李四',
    title: '群聊的聊天记录',
    meta: '2026/12/01 ～ 2026/12/02 · 共 7 条 · 张三、李四',
    multiDays: true,
    rows: [
      {html:'<b>张三</b>  <code>09:10</code>\n早安', day:'2026/12/01', time:'09:10', speakerHtml:'<b>张三</b>', speakerDot:'🔵', bodyHtml:'早安', turnBreak:true, showTime:true},
      {html:'今天开会吗', day:'2026/12/01', time:'09:10', speakerHtml:'<b>张三</b>', speakerDot:'🔵', bodyHtml:'今天开会吗', turnBreak:false, showTime:false},
      {html:'[图片]', imageId:'3', isImageOnly:true, day:'2026/12/01', time:'09:10', speakerHtml:'<b>张三</b>', speakerDot:'🔵', bodyHtml:'[图片]', turnBreak:false, showTime:false},
      {html:'[图片]', imageId:'4', isImageOnly:true, day:'2026/12/01', time:'09:10', speakerHtml:'<b>张三</b>', speakerDot:'🔵', bodyHtml:'[图片]', turnBreak:false, showTime:false},
      {html:'<b>李四</b>  <code>09:11</code>\n[图片]', imageId:'5', isImageOnly:true, day:'2026/12/02', time:'09:11', speakerHtml:'<b>李四</b>', speakerDot:'🟢', bodyHtml:'[图片]', turnBreak:true, showTime:true},
      {html:'<code>09:12</code>\n收到', day:'2026/12/02', time:'09:12', speakerHtml:'<b>李四</b>', speakerDot:'🟢', bodyHtml:'收到', turnBreak:false, showTime:true},
      {html:'<b>张三</b>  <code>09:15</code>\n好的', day:'2026/12/02', time:'09:15', speakerHtml:'<b>张三</b>', speakerDot:'🔵', bodyHtml:'好的', turnBreak:true, showTime:true},
    ],
  }
  const attachments = ['3','4','5'].map(id => ({id, type:'image', payload:{dataLen:100}}))
  const out = await prepareRecordMessage(layout, attachments, async a => a.id === '5' ? undefined : image, html => html)
  const html = JSON.parse(out.payload.rich_message).html
  assert.match(html, /^<h4>群聊的聊天记录<\/h4>\n<footer>2026\/12\/01 ～ 2026\/12\/02 · 共 7 条 · 张三、李四<\/footer>\n<hr\/>/)
  assert.match(html, /<footer>2026\/12\/01<\/footer>\n<p>🔵 <b>张三<\/b> {2}<code>09:10<\/code><br>早安<br>今天开会吗<\/p>/)
  assert.match(html, /<tg-collage><img src="tg:\/\/photo\?id=img_3"\/><img src="tg:\/\/photo\?id=img_4"\/><\/tg-collage>/)
  assert.match(html, /<hr\/>\n<footer>2026\/12\/02<\/footer>\n<p>🟢 <b>李四<\/b> {2}<code>09:11<\/code><br>\[图片\]<\/p>\n<p><code>09:12<\/code><br>收到<\/p>/)
  assert.match(html, /<hr\/>\n<p>🔵 <b>张三<\/b> {2}<code>09:15<\/code><br>好的<\/p>/)
  assert.doesNotMatch(html, /<details|<tg-button/)
  assert.deepEqual(out.remaining.map(a => a.id), ['5'])

  const longRows = Array.from({length: 14}, (_, i) => ({
    html: `<b>甲</b>  <code>09:${String(i).padStart(2,'0')}</code>\n第 ${i + 1} 条`,
    day: '2026/12/03', time: `09:${String(i).padStart(2,'0')}`,
    speakerHtml: '<b>甲</b>', bodyHtml: `第 ${i + 1} 条`, turnBreak: i === 0, showTime: true,
  }))
  const longOut = await prepareRecordMessage({header:'长记录', title:'长记录', meta:'2026/12/03 · 共 14 条', rows:longRows}, [], async()=>undefined, html=>html)
  assert.match(longOut.payload.rich_message.html, /<details><summary>展开全部 14 条消息<\/summary>[\s\S]*<\/details>/)
})