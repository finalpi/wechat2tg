/* eslint-disable @typescript-eslint/no-var-requires */
const {test} = require('node:test')
const assert = require('node:assert/strict')
const http = require('node:http')
const {axiosInstance} = require('wx2tg-puppet/dist/utils/axiosInstance')
const {transcribeWechatVoice} = require('../dist/service/WechatVoiceTranscript')
const {wechatVoiceButton,voiceClickHandler} = require('../dist/service/WechatVoiceButton')
const ok = Data=>({Code:0,Success:true,Data})
const pending = ok({Status:'pending',RetryAfterSeconds:7,Text:'not final'})

test('protocol receives only the same exact locator on submit and pending poll', async t=>{
  const bodies = [],delays = []
  const server = http.createServer(async(req,res)=>{
    const chunks = [];for await(const chunk of req)chunks.push(chunk)
    bodies.push([req.method,req.url,req.headers['content-type'],Buffer.concat(chunks).toString()])
    res.setHeader('Content-Type','application/json')
    res.end(JSON.stringify(bodies.length === 1 ? pending : ok({Status:'done',Text:'测试语音'})))
  })
  await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve))
  const {baseURL,proxy} = axiosInstance.defaults
  axiosInstance.defaults.baseURL = `http://127.0.0.1:${server.address().port}/api`;axiosInstance.defaults.proxy = false
  t.after(async()=>{axiosInstance.defaults.baseURL = baseURL;axiosInstance.defaults.proxy = proxy;await new Promise(resolve=>server.close(resolve))})
  const text = await transcribeWechatVoice('self','room@chatroom','9223372036854775807',()=>true,undefined,async ms=>delays.push(ms))
  assert.equal(text,'测试语音');assert.deepEqual(delays,[7000]);assert.equal(bodies.length,2)
  assert.deepEqual(bodies[0],['POST','/api/Tools/VoiceToText','application/json','{"Wxid":"self","Talker":"room@chatroom","NewMsgID":9223372036854775807}'])
  assert.deepEqual(bodies[1],bodies[0])
})

test('invalid locators do not submit; rejected, malformed, and unconfirmed responses do not poll', async()=>{
  for(const id of [0,Number.MAX_SAFE_INTEGER + 1,'9223372036854775808','1e6','-1','01']){
    await assert.rejects(transcribeWechatVoice('self','friend',id,()=>true,()=>assert.fail('unexpected post')),/invalidVoiceLocator/)
  }
  for(const result of [null,{Code:-8,Success:false},ok({Status:'done',Text:' '}),ok({Status:'pending',RetryAfterSeconds:-1}),ok({Status:'other'})]){
    let posts = 0
    await assert.rejects(transcribeWechatVoice('self','friend','1',()=>true,async()=>{posts++;return result},()=>assert.fail('unexpected wait')))
    assert.equal(posts,1)
  }
})

test('not-yet-stored voice and not-yet-final result are handled internally until done',async()=>{
  const responses = [
    {Code:-8,Success:false,Message:'未找到唯一的本地语音消息，请检查 Talker、NewMsgID 和消息存储'},
    pending,
    {Code:-8,Success:false,Message:'微信响应缺少最终语音结果'},
    ok({Status:'done',Text:'12345。'}),
  ]
  const waits = [], bodies = []
  const text = await transcribeWechatVoice('self','friend','9223372036854775807',()=>true,async body=>{bodies.push(body);return responses.shift()},async ms=>waits.push(ms))
  assert.equal(text,'12345。');assert.deepEqual(waits,[2000,7000,4000]);assert.equal(bodies.length,4);assert.equal(new Set(bodies).size,1)
})

test('not-ready grace is bounded and permanent protocol failures are not retried',async()=>{
  for(const [message,expected] of [['微信响应缺少最终语音结果',4],['此语音不是支持的 SILK 格式',1],['未找到可用微信会话',1]]){
    let calls = 0;const waits = []
    await assert.rejects(transcribeWechatVoice('self','friend','1',()=>true,async()=>{calls++;return {Success:false,Code:-8,Message:message}},async ms=>waits.push(ms)),
      expected === 4 ? /voiceTranscriptionNotReady/ : /voiceTranscriptionRejected/)
    assert.equal(calls,expected);assert.deepEqual(waits,expected === 4 ? [2000,4000,8000] : [])
  }
})

test('polling has a finite budget and stops if the active account changes', async()=>{
  for(const switchAccount of [true,false]){
    let posts = 0,active = true
    await assert.rejects(transcribeWechatVoice('self','friend','1',()=>active,async()=>{posts++;return pending},async()=>{active = !switchAccount}),/voiceTranscriptionStopped/)
    assert.equal(posts,switchAccount ? 1 : 12)
  }
})

test('native button rejects foreign callbacks, transcribes once during polling and replies to the clicked voice in its topic',async()=>{
  const id = '9223372036854775807', talker = 'test@chatroom', account = 'self', owner = 11
  const calls = [], replies = [], answers = []
  const button = wechatVoiceButton(account,talker,id)
  const row = {chatId:-100,threadId:33,tgBotMsgId:42,wxMsgId:id,source_type:'voice',conversationWxId:talker}
  let complete, activeAccount = account,clock = 0
  const handle = voiceClickHandler({owner:async()=>owner,account:()=>activeAccount,now:()=>clock,stored:async()=>row,binding:async()=>({wxId:talker}),
    transcribe:async(...args)=>{calls.push(args);return new Promise(resolve=>{complete = resolve})},warn:()=>undefined})
  const ctx = {chat:{id:-100,is_forum:true},from:{id:owner},callbackQuery:{data:button.callback_data,message:{message_id:42,message_thread_id:33}},
    answerCbQuery:async text=>answers.push(text),telegram:{sendMessage:async(...args)=>replies.push(args)}}
  await handle({...ctx,from:{id:55}})
  await handle({...ctx,chat:{id:-101,is_forum:true}})
  await handle({...ctx,callbackQuery:{...ctx.callbackQuery,message:{message_id:42,message_thread_id:34}}})
  await handle({...ctx,callbackQuery:{...ctx.callbackQuery,data:wechatVoiceButton(account,talker,'2').callback_data}})
  activeAccount = 'other';await handle(ctx);activeAccount = account
  assert.equal(calls.length,0)
  await handle(ctx);await handle(ctx)
  assert.equal(calls.length,1);assert.deepEqual(calls[0].slice(0,3),[account,talker,id]);assert.match(answers.at(-1),/正在识别/)
  complete('<原生转写>');await new Promise(resolve=>setImmediate(resolve))
  assert.deepEqual(replies,[[-100,'<原生转写>',{message_thread_id:33,reply_parameters:{message_id:42}}]])
  await handle(ctx);assert.match(answers.at(-1),/已发/);assert.equal(calls.length,1)
  clock += 600001
  await handle(ctx);activeAccount = 'changed';complete('private');await new Promise(resolve=>setImmediate(resolve))
  assert.equal(replies.length,1)
})

test('quick rejection then double tap does not post errors; deliberate retry delivers one transcript',async()=>{
  let clock = 0,calls = 0,account = 'self'
  const replies = [],edits = [],answers = [],wxMsgId = '191',talker = 'friend'
  const button = wechatVoiceButton(account,talker,wxMsgId), other = {text:'Docs',url:'https://example.com'}
  const handle = voiceClickHandler({owner:async()=>1,account:()=>account,now:()=>clock,
    stored:async()=>({chatId:-10,tgBotMsgId:5,wxMsgId,source_type:'34',conversationWxId:talker}),binding:async()=>({wxId:talker}),
    transcribe:async()=>{if(++calls === 1)throw Error('voiceTranscriptionRejected');return 'done'},warn:()=>undefined})
  const ctx = {chat:{id:-10},from:{id:1},callbackQuery:{data:button.callback_data,message:{message_id:5,reply_markup:{inline_keyboard:[[button,other]]}}},
    answerCbQuery:async text=>answers.push(text),telegram:{sendMessage:async(_chat,text)=>replies.push(text),editMessageReplyMarkup:async(_chat,_id,_inline,markup)=>edits.push(markup.inline_keyboard)}}
  const settle = ()=>new Promise(resolve=>setImmediate(resolve))
  await handle(ctx);await settle();await handle(ctx);await settle()
  assert.equal(calls,1);assert.deepEqual(replies,[]);assert.equal(edits.length,1);assert.match(edits[0][0][0].text,/重试/);assert.deepEqual(edits[0][0][1],other)
  clock += 5001
  await handle(ctx);await settle();await handle(ctx);await settle()
  assert.equal(calls,2);assert.deepEqual(replies,['done']);assert.deepEqual(edits.at(-1),[[other]]);assert.match(answers.at(-1),/已发/)
})