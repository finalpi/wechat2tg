CREATE SCHEMA wechat2tg_rs;
CREATE TABLE public.configuration (id serial PRIMARY KEY, "chatId" bigint, "botId" bigint, "forumTopicsMode" text);
INSERT INTO configuration VALUES (1,88,99,'off');
CREATE TABLE bind_group (id serial PRIMARY KEY,"wxId" text,"chatId" bigint,name text,alias text,type integer,"isReceive" boolean,"isForwardOthers" boolean,"preferStandalone" boolean);
INSERT INTO bind_group("wxId","chatId",name,type,"isReceive","isForwardOthers","preferStandalone")
 VALUES ('dual',-42,'a',0,true,false,false),('a',-43,'old',0,true,false,false);
CREATE TABLE chat_topic("wxId" text PRIMARY KEY,"chatId" bigint,"threadId" integer,category text,name text,alias text,type integer,"isReceive" boolean,"isForwardOthers" boolean,status text,"randomId" text);
CREATE TABLE official_account_topic("wxId" text PRIMARY KEY,"chatId" bigint,"threadId" integer,name text,"isReceive" boolean,"isForwardOthers" boolean,status text);
INSERT INTO official_account_topic VALUES ('dual',-77,13,'o',true,false,'ready');
CREATE TABLE chat_forum("chatId" bigint,category text,"creationStatus" text);
CREATE TABLE official_account_forum("chatId" bigint);
CREATE TABLE message("wxMsgId" text,"wxSenderId" text,"conversationWxId" text,"msgId" text,"chatId" bigint,"threadId" integer,"tgBotMsgId" integer,"createTime" bigint);
CREATE TABLE inbox(id BIGSERIAL PRIMARY KEY, senderid text,direction text,status text,revokestatus text,telegramstatus text);
CREATE TABLE outbox(state text);
CREATE TABLE wechat2tg_rs.bindings (wxid text PRIMARY KEY,tg_chat_id bigint,tg_topic_id bigint,title text,is_room boolean,enabled boolean,forward_others boolean,updated_at bigint);
CREATE TABLE wechat2tg_rs.retired_bindings(wxid text PRIMARY KEY,tg_chat_id bigint,tg_topic_id bigint,reason text);
CREATE TABLE wechat2tg_rs.message_links(wx_msg_id text,wx_sender_id text,wx_conversation_id text,wx_client_msg_id bigint,tg_chat_id bigint,tg_topic_id bigint,tg_message_id bigint,created_at bigint);
CREATE TABLE wechat2tg_rs.rs_outbox(status text);
CREATE TABLE wechat2tg_rs.app_kv(key text PRIMARY KEY,value text,updated_at bigint);
CREATE TABLE wechat2tg_rs.account_session(id int,wxid text);
INSERT INTO wechat2tg_rs.account_session VALUES (1,'account');
\set target rs
\set apply false
\ir switch_postgres.sql
\set apply true
\ir switch_postgres.sql
DO $$ BEGIN IF (SELECT tg_chat_id FROM wechat2tg_rs.bindings WHERE wxid='dual') IS DISTINCT FROM -42 THEN RAISE EXCEPTION 'unexpected initial route'; END IF; END $$;
UPDATE wechat2tg_rs.bindings SET wxid='b' WHERE wxid='a';
INSERT INTO wechat2tg_rs.retired_bindings VALUES('a',-43,NULL,'displaced');
\set target v6
\ir switch_postgres.sql
DO $$ BEGIN IF (SELECT "wxId" FROM bind_group WHERE "chatId"=-43) IS DISTINCT FROM 'b' THEN RAISE EXCEPTION 'failed reverse'; END IF; END $$;
UPDATE bind_group SET "wxId"='latest' WHERE "wxId"='b';
\set target rs
\ir switch_postgres.sql
DO $$ BEGIN IF (SELECT wxid FROM wechat2tg_rs.bindings WHERE tg_chat_id=-43) IS DISTINCT FROM 'latest' THEN RAISE EXCEPTION 'failed refresh'; END IF; END $$;
