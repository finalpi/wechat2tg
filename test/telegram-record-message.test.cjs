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