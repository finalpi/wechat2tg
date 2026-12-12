\set ON_ERROR_STOP on
DO $$ BEGIN
  IF EXISTS (SELECT 1 FROM pg_catalog.pg_class c
             JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace
             WHERE n.nspname IN ('public','wechat2tg_rs') AND c.relkind IN ('r','p','m')) THEN
    RAISE EXCEPTION 'use a disposable empty test database';
  END IF;
END $$;
CREATE SCHEMA wechat2tg_rs;
CREATE TABLE public.configuration (id serial PRIMARY KEY, "chatId" bigint, "botId" bigint, "forumTopicsMode" text);
INSERT INTO configuration VALUES (1,88,99,'off');
CREATE TABLE bind_group (id serial PRIMARY KEY,"wxId" text,"chatId" bigint,name text,alias text,type integer,"isReceive" boolean,"isForwardOthers" boolean,"preferStandalone" boolean);
INSERT INTO bind_group("wxId","chatId",name,type,"isReceive","isForwardOthers","preferStandalone")
 VALUES ('dual',-42,'a',0,true,false,false),('a',-43,'old',0,true,false,false);
CREATE TABLE chat_topic("wxId" text PRIMARY KEY,"chatId" bigint,"threadId" integer,category text,name text,alias text,type integer,"isReceive" boolean,"isForwardOthers" boolean,status text,"randomId" text);
CREATE TABLE official_account_topic("wxId" text PRIMARY KEY,"chatId" bigint,"threadId" integer,name text,"isReceive" boolean,"isForwardOthers" boolean,status text);
INSERT INTO official_account_topic VALUES ('dual',-77,13,'o',true,false,'ready');
CREATE TABLE chat_forum("chatId" bigint,category text PRIMARY KEY,title text NOT NULL,"creationStatus" text);
CREATE TABLE official_account_forum("chatId" bigint);
CREATE TABLE message("wxMsgId" text,"wxSenderId" text,"conversationWxId" text,"msgId" text,"chatId" bigint,"threadId" integer,"tgBotMsgId" integer,"createTime" bigint, content text NOT NULL, sender text, type integer DEFAULT 0, source_type text, source_text text);
CREATE TABLE inbox(id BIGSERIAL PRIMARY KEY, senderid text,direction text,status text,revokestatus text,telegramstatus text,
    wxid text NOT NULL, remoteid text, telegramtracked integer DEFAULT 0, timestamp bigint NOT NULL,
    body text NOT NULL,sendername text,type text,source text,details text,UNIQUE(wxid,remoteid));
CREATE TABLE outbox(state text,conversation text,remoteid text);
INSERT INTO outbox VALUES ('unknown','dual','uncertain');
INSERT INTO inbox(wxid,remoteid,timestamp,body,type,telegramstatus) VALUES
    ('dual','uncertain',1700000000,'unconfirmed','text','pending');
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
DO $$ BEGIN IF (SELECT telegramstatus FROM public.inbox WHERE remoteid='uncertain') IS DISTINCT FROM 'unknown' THEN RAISE EXCEPTION 'uncertain result not protected'; END IF; END $$;
INSERT INTO public.inbox(wxid,remoteid,timestamp,body,type,telegramstatus) VALUES
  ('b','m1',1700000000123,'sample','image','synced');
INSERT INTO wechat2tg_rs.message_links VALUES ('m1','sender','b',123,-43,NULL,7788,1700000000456);
UPDATE wechat2tg_rs.bindings SET wxid='b'  WHERE wxid='a';
INSERT INTO wechat2tg_rs.retired_bindings VALUES('a',-43,NULL,'displaced');
\set target v6
\ir switch_postgres.sql
DO $$ BEGIN IF (SELECT "wxId" FROM bind_group WHERE "chatId"=-43) IS DISTINCT FROM 'b' THEN RAISE EXCEPTION 'failed reverse'; END IF; END $$;
UPDATE bind_group SET "wxId"='latest' WHERE "wxId"='b';
\set target rs
\ir switch_postgres.sql
DO $$ BEGIN IF (SELECT wxid FROM wechat2tg_rs.bindings WHERE tg_chat_id=-43) IS DISTINCT FROM 'latest' THEN RAISE EXCEPTION 'failed refresh'; END IF; END $$;

DO $$ BEGIN
 IF (SELECT count(*) FROM public.message WHERE "tgBotMsgId"=7788 AND "createTime"=1700000000 AND content='sample' AND source_type='3') <> 1 THEN
   RAISE EXCEPTION 'receipt metadata lost';
 END IF;
END $$;

-- Legacy `official_account_forum` (without `public.chat_forum` row) must survive `v6 -> rs -> v6` rollback
-- even when Rust creates a new official topic in that legacy forum.
UPDATE public.configuration SET "forumTopicsMode"='official_only';
INSERT INTO public.official_account_forum VALUES (-100123456);
INSERT INTO wechat2tg_rs.bindings VALUES ('gh_new_official',-100123456,42,'New Official',false,true,false,1700000001);
INSERT INTO wechat2tg_rs.app_kv VALUES ('active-topic:gh_new_official','official',1700000001) ON CONFLICT(key) DO UPDATE SET value=excluded.value;
-- P0-2: RS moments KV must export to `public.moments_contacts` / `public.moments_posts` on `rs -> v6`.
INSERT INTO wechat2tg_rs.app_kv VALUES
  ('moments-daily:account:wx_friend', 'true', 1700000002),
  ('moments:account:wx_friend', '{"100":{"id":100,"time":1700000000,"text":"hello moments"}}', 1700000002),
  ('rp-state:wx_friend:1001', '{"status":"unknown","updatedAt":1700000000}', 1700000000)
ON CONFLICT(key) DO UPDATE SET value=excluded.value;
INSERT INTO public.inbox(wxid,remoteid,timestamp,body,type,telegramstatus) VALUES
  ('wx_friend','m_pending',1700000003,'in flight','text','pending');
\set target v6
\ir switch_postgres.sql
DO $$ BEGIN
 IF (SELECT "chatId" FROM public.chat_forum WHERE category='official') IS DISTINCT FROM -100123456 THEN
   RAISE EXCEPTION 'legacy official_account_forum not adopted into chat_forum';
 END IF;
 IF (SELECT "threadId" FROM public.chat_topic WHERE "wxId"='gh_new_official') IS DISTINCT FROM 42 THEN
   RAISE EXCEPTION 'new official topic lost on rs -> v6 rollback';
 END IF;
 IF (SELECT count(*) FROM public.moments_contacts WHERE scope='[88,"account"]' AND target='wx_friend' AND enabled=1) <> 1 THEN
   RAISE EXCEPTION 'moments_contacts not exported on rs -> v6';
 END IF;
 IF (SELECT count(*) FROM public.moments_posts
     WHERE scope='[88,"account"]' AND target='wx_friend' AND id='100' AND published=1700000000
       AND post::jsonb->'post'->>'target'='wx_friend' AND post::jsonb->'post'->>'id'='100') <> 1 THEN
   RAISE EXCEPTION 'moments_posts not exported in v6 envelope format on rs -> v6';
 END IF;
 IF (SELECT telegramstatus FROM public.inbox WHERE remoteid='m_pending') IS DISTINCT FROM 'unknown' THEN
   RAISE EXCEPTION 'pending inbox status not normalized to unknown on rs -> v6';
 END IF;
END $$;

-- P0-1: Switching `v6 -> rs` must cancel stale `rs_outbox` (`pending`/`sending`) and purge stale `rp-state:*`.
INSERT INTO wechat2tg_rs.rs_outbox VALUES ('pending'), ('sending'), ('sent');
\set target rs
\ir switch_postgres.sql
DO $$ BEGIN
 IF (SELECT count(*) FROM wechat2tg_rs.rs_outbox WHERE status IN ('pending','sending')) <> 0 THEN
   RAISE EXCEPTION 'stale rs_outbox rows not cancelled on v6 -> rs';
 END IF;
 IF (SELECT count(*) FROM wechat2tg_rs.app_kv WHERE key LIKE 'rp-state:%') <> 0 THEN
   RAISE EXCEPTION 'stale rp-state kv not purged on v6 -> rs';
 END IF;
END $$;
