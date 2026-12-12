-- Explicit offline exchange on a PostgreSQL copy with BOTH initialized schemas.
-- psql -X -v target=rs [-v mode=off] [-v apply=true] -f scripts/switch_postgres.sql
\set ON_ERROR_STOP on
\if :{?apply}
\else
\set apply false
\endif
\if :{?mode}
\else
\set mode ''
\endif
BEGIN;
SET LOCAL lock_timeout='3s';
SET LOCAL search_path=pg_catalog,pg_temp,public;
SELECT set_config('bridge.target', :'target', true),set_config('bridge.mode', :'mode', true);
DO $guard$
BEGIN
  IF current_setting('bridge.target') NOT IN ('v6','rs') THEN RAISE EXCEPTION 'missing or invalid target'; END IF;
  IF NOT pg_try_advisory_xact_lock(7829571773306772)
     OR EXISTS (SELECT 1 FROM pg_stat_activity WHERE datname=current_database()
                AND pid<>pg_backend_pid() AND backend_type='client backend') THEN
    RAISE EXCEPTION 'stop other consumers and database clients before handoff';
  END IF;
END $guard$;
LOCK TABLE public.configuration,public.bind_group,public.chat_topic,public.official_account_topic,
    public.chat_forum,public.official_account_forum,public.message,public.inbox,public.outbox,
    wechat2tg_rs.bindings,wechat2tg_rs.retired_bindings,wechat2tg_rs.message_links,
    wechat2tg_rs.rs_outbox,wechat2tg_rs.app_kv,wechat2tg_rs.account_session IN ACCESS EXCLUSIVE MODE;
CREATE TABLE IF NOT EXISTS wechat2tg_rs.switch_ledger (
   singleton integer PRIMARY KEY CHECK(singleton=1),active text NOT NULL,
   generation bigint NOT NULL, identity_hash text NOT NULL, inactive_hash text NOT NULL
);
CREATE FUNCTION pg_temp.route_hash(side text) RETURNS text LANGUAGE SQL AS $$
 SELECT CASE WHEN side='rs' THEN md5(
   COALESCE((SELECT string_agg(md5(row_to_json(t)::text),'' ORDER BY wxid) FROM wechat2tg_rs.bindings t),'') ||
   COALESCE((SELECT string_agg(md5(row_to_json(t)::text),'' ORDER BY wxid) FROM wechat2tg_rs.retired_bindings t),''))
 ELSE md5(
   COALESCE((SELECT string_agg(md5(row_to_json(t)::text),'' ORDER BY id) FROM public.bind_group t),'') ||
   COALESCE((SELECT string_agg(md5(row_to_json(t)::text),'' ORDER BY "wxId") FROM public.chat_topic t),'') ||
   COALESCE((SELECT string_agg(md5(row_to_json(t)::text),'' ORDER BY "wxId") FROM public.official_account_topic t),'')) END
$$;
CREATE TEMP TABLE handoff AS
SELECT current_setting('bridge.target') AS target,
  COALESCE(NULLIF(current_setting('bridge.mode'),''),c."forumTopicsMode",'off') AS mode,
  c."chatId" AS owner,c."botId" AS bot,
  COALESCE((SELECT wxid FROM wechat2tg_rs.account_session WHERE id=1),
           (SELECT value FROM wechat2tg_rs.app_kv WHERE key='account-owner'),
           (SELECT senderid FROM public.inbox WHERE direction='outgoing' AND senderid<>'' ORDER BY id DESC LIMIT 1)) AS wx
FROM public.configuration c ORDER BY c.id LIMIT 1;
DO $guard$
DECLARE s record; prev record;
BEGIN
  SELECT * INTO STRICT s FROM handoff;
  IF s.owner IS NULL OR s.owner<=0 OR s.bot IS NULL OR s.bot<=0 OR COALESCE(s.wx,'')=''
     OR s.mode NOT IN ('off','official_only','categorized','unified') THEN
    RAISE EXCEPTION 'owner, bot, account or mode cannot be verified';
  END IF;
  IF EXISTS (SELECT 1 FROM wechat2tg_rs.app_kv WHERE
    (key='account-owner' AND value<>s.wx) OR (key IN ('wx-signed-out','tg-user-signed-out') AND value='1')
    OR (key LIKE 'telegram-inflight-v1:%' AND value::text IS DISTINCT FROM '{}')
    OR (key LIKE 'rp-state:%' AND value LIKE '%"state":"opening"%'))
    OR EXISTS(SELECT 1 FROM public.outbox WHERE state NOT IN ('sent','failed','unknown','cancelled','skipped'))
    OR (s.target='v6' AND EXISTS(SELECT 1 FROM wechat2tg_rs.rs_outbox WHERE status NOT IN ('sent','failed','unknown','cancelled')))
    OR EXISTS(SELECT 1 FROM public.inbox WHERE status='sending' OR revokestatus='revoking')
    THEN RAISE EXCEPTION 'account mismatch, signed out session or in-flight work'; END IF;
  IF to_regclass('public.red_packets') IS NOT NULL THEN
    DECLARE rp_opening boolean;
    BEGIN
      EXECUTE 'SELECT EXISTS(SELECT 1 FROM public.red_packets WHERE state=''opening'')' INTO rp_opening;
      IF rp_opening THEN
        RAISE EXCEPTION 'in-flight red packet opening';
      END IF;
    END;
  END IF;
  SELECT * INTO prev FROM wechat2tg_rs.switch_ledger WHERE singleton=1;
  IF FOUND THEN
    IF prev.active=s.target OR prev.inactive_hash<>pg_temp.route_hash(s.target)
        OR prev.identity_hash<>md5(concat_ws(':',s.owner,s.bot,s.wx)) THEN
      RAISE EXCEPTION 'invalid handoff direction, identity change or divergent writers';
    END IF;
  ELSIF s.target<>'rs' OR EXISTS(SELECT 1 FROM wechat2tg_rs.bindings)
        OR EXISTS(SELECT 1 FROM wechat2tg_rs.retired_bindings) THEN
    RAISE EXCEPTION 'first exchange requires v6 authority and empty Rust routing tables';
  END IF;
END $guard$;
CREATE TEMP VIEW candidates AS
 SELECT b."wxId" AS wxid,b."chatId" AS chat,NULL::bigint AS topic,
        COALESCE(NULLIF(b.alias,''),b.name,'') AS title,b.type=1 AS room,b."isReceive" AS enabled,
        b."isForwardOthers" AS others,CASE WHEN b."preferStandalone" THEN 4 ELSE 1 END AS priority,
        NULL::text AS category FROM public.bind_group b WHERE b."wxId"<>'' AND b."chatId"<>0
 UNION ALL
 SELECT t."wxId",t."chatId",t."threadId",COALESCE(NULLIF(t.alias,''),t.name,''),t.type=1,
        t."isReceive",t."isForwardOthers",3,t.category FROM public.chat_topic t,handoff h
 WHERE h.mode<>'off' AND t.status='ready' AND t."threadId">1 AND t."chatId"<>0
   AND (h.mode<>'official_only' OR (t.category='official' AND t.type=0 AND t."wxId" NOT LIKE '%@openim'))
 UNION ALL
 SELECT t."wxId",t."chatId",t."threadId",t.name,false,t."isReceive",t."isForwardOthers",2,'official'
 FROM public.official_account_topic t,handoff h WHERE h.mode<>'off' AND t.status='ready' AND t."threadId">1 AND t."chatId"<>0;
CREATE TEMP VIEW chosen AS SELECT * FROM candidates c WHERE priority=(SELECT max(priority) FROM candidates k WHERE k.wxid=c.wxid);
CREATE TEMP VIEW route_diff AS
 SELECT COALESCE(c.wxid,r.wxid) AS wxid FROM chosen c FULL JOIN wechat2tg_rs.bindings r USING(wxid)
 WHERE c.chat IS DISTINCT FROM r.tg_chat_id OR c.topic IS DISTINCT FROM r.tg_topic_id;
SELECT mode,target,(SELECT COUNT(*) FROM route_diff) AS differences,
 (SELECT COUNT(*) FROM public.inbox) AS history,
 (SELECT COUNT(*) FROM public.outbox WHERE state='unknown') AS legacy_unknown,
 (SELECT COUNT(*) FROM wechat2tg_rs.rs_outbox WHERE status='unknown') AS rust_unknown FROM handoff;
\if :apply
DO $switch$
DECLARE s record; now_sec bigint=extract(epoch FROM now())::bigint;
BEGIN
  SELECT * INTO STRICT s FROM handoff;
  IF EXISTS(SELECT 1 FROM chosen GROUP BY wxid HAVING COUNT(*)>1)
    OR EXISTS(SELECT 1 FROM chosen GROUP BY chat,topic HAVING COUNT(*)>1)
    OR EXISTS(SELECT 1 FROM wechat2tg_rs.retired_bindings WHERE reason IN ('ambiguous','legacy conflict'))
    THEN RAISE EXCEPTION 'ambiguous destinations'; END IF;
  IF s.target='rs' THEN
    UPDATE public.inbox i SET telegramstatus='unknown',telegramtracked=1
      WHERE COALESCE(i.telegramstatus,'none') NOT IN ('synced','excluded')
        AND COALESCE(i.revokestatus,'none')<>'revoked'
        AND EXISTS(SELECT 1 FROM public.outbox j WHERE j.state='unknown'
          AND j.remoteid=i.remoteid AND j.conversation=i.wxid AND j.remoteid NOT IN ('0',''));
    INSERT INTO wechat2tg_rs.retired_bindings(wxid,tg_chat_id,tg_topic_id,reason)
      SELECT wxid,tg_chat_id,tg_topic_id,'v6 removed' FROM wechat2tg_rs.bindings
      WHERE wxid NOT IN (SELECT wxid FROM chosen) ON CONFLICT(wxid) DO NOTHING;
    DELETE FROM wechat2tg_rs.retired_bindings WHERE wxid IN (SELECT wxid FROM chosen);
    DELETE FROM wechat2tg_rs.bindings WHERE wxid IN (SELECT wxid FROM route_diff);
    INSERT INTO wechat2tg_rs.bindings(wxid,tg_chat_id,tg_topic_id,title,is_room,enabled,forward_others,updated_at)
      SELECT wxid,chat,topic,title,room,enabled,others,now_sec FROM chosen
      ON CONFLICT(wxid) DO UPDATE SET title=excluded.title,is_room=excluded.is_room,
      enabled=excluded.enabled,forward_others=excluded.forward_others;
    UPDATE wechat2tg_rs.rs_outbox SET status='cancelled' WHERE status IN ('pending','sending');
    DELETE FROM wechat2tg_rs.app_kv
      WHERE key LIKE 'forum:%' OR key LIKE 'active-topic:%' OR key='official_forum_chat_id'
         OR key LIKE 'rp-state:%' OR key LIKE 'prefer-standalone:%'
         OR key LIKE 'moments-daily:%' OR key LIKE 'moments:%'
         OR key LIKE 'moments-imported:%' OR key LIKE 'moments-cursor:%' OR key LIKE 'moments-daily-cursor:%';
    INSERT INTO wechat2tg_rs.app_kv(key,value,updated_at)
      SELECT 'forum:'||category,"chatId"::text,now_sec FROM public.chat_forum
        WHERE "creationStatus"='ready' AND "chatId"<0 UNION ALL
      SELECT 'forum:official',"chatId"::text,now_sec FROM (
        SELECT "chatId" FROM public.official_account_forum
        WHERE "chatId"<0
          AND NOT EXISTS (
            SELECT 1 FROM public.chat_forum WHERE category='official' AND "creationStatus"='ready' AND "chatId"<0
          )
        LIMIT 1
      ) oaf UNION ALL
      SELECT 'active-topic:'||wxid,category,now_sec FROM chosen WHERE category IS NOT NULL;
  ELSE
    CREATE TEMP TABLE moving ON COMMIT DROP AS SELECT wxid FROM route_diff UNION SELECT wxid FROM wechat2tg_rs.retired_bindings;
    DELETE FROM public.bind_group WHERE "wxId" IN (SELECT wxid FROM moving);
    DELETE FROM public.chat_topic WHERE "wxId" IN (SELECT wxid FROM moving);
    DELETE FROM public.official_account_topic WHERE "wxId" IN (SELECT wxid FROM moving);
    INSERT INTO public.bind_group("wxId","chatId",name,type,"isReceive","isForwardOthers","preferStandalone")
      SELECT b.wxid,b.tg_chat_id,b.title,b.is_room::integer,b.enabled,b.forward_others,
        (EXISTS (SELECT 1 FROM wechat2tg_rs.app_kv k WHERE k.key='prefer-standalone:'||b.wxid AND k.value='1')
         OR s.mode <> 'off')
      FROM wechat2tg_rs.bindings b
        WHERE b.tg_topic_id IS NULL AND b.wxid IN (SELECT wxid FROM moving);
    -- Adopt forum IDs recorded by Rust, including rebuilt forums and official_forum_chat_id.
    INSERT INTO public.chat_forum(category,"chatId",title,"creationStatus")
      SELECT cat,chat_id,'WeChat','ready' FROM (
        SELECT substring(k.key from 7) AS cat, k.value::bigint AS chat_id
        FROM wechat2tg_rs.app_kv k
        WHERE k.key IN ('forum:room','forum:contact','forum:unified','forum:official')
          AND k.value ~ '^-[1-9][0-9]+$'
        UNION ALL
        SELECT 'official' AS cat, k.value::bigint AS chat_id
        FROM wechat2tg_rs.app_kv k
        WHERE k.key = 'official_forum_chat_id'
          AND k.value ~ '^-[1-9][0-9]+$'
          AND NOT EXISTS (SELECT 1 FROM wechat2tg_rs.app_kv f2 WHERE f2.key = 'forum:official' AND f2.value ~ '^-[1-9][0-9]+$')
        UNION ALL
        SELECT 'official' AS cat, oaf."chatId"::bigint AS chat_id
        FROM (SELECT "chatId" FROM public.official_account_forum WHERE "chatId"<0 LIMIT 1) oaf
        WHERE NOT EXISTS (
          SELECT 1 FROM wechat2tg_rs.app_kv f2
          WHERE f2.key IN ('forum:official', 'official_forum_chat_id') AND f2.value ~ '^-[1-9][0-9]+$'
        )
      ) src
      WHERE EXISTS (SELECT 1 FROM wechat2tg_rs.bindings b
            WHERE b.tg_chat_id=src.chat_id AND b.tg_topic_id>1)
        AND NOT EXISTS (SELECT 1 FROM public.chat_forum f WHERE f."chatId"=src.chat_id AND f.category <> src.cat)
      ON CONFLICT(category) DO UPDATE SET "chatId"=excluded."chatId","creationStatus"='ready'
        WHERE NOT EXISTS (SELECT 1 FROM wechat2tg_rs.bindings b WHERE b.tg_chat_id=public.chat_forum."chatId");
    IF EXISTS (SELECT 1 FROM public.chat_forum WHERE category='official' AND "creationStatus"='ready' AND "chatId"<0) THEN
      IF EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema='public' AND table_name='official_account_forum' AND column_name='id') THEN
        INSERT INTO public.official_account_forum(id,"chatId","creationStatus")
          SELECT 1,"chatId",'ready' FROM public.chat_forum WHERE category='official' AND "chatId"<0 LIMIT 1
          ON CONFLICT(id) DO UPDATE SET "chatId"=excluded."chatId","creationStatus"='ready';
      ELSE
        DELETE FROM public.official_account_forum;
        INSERT INTO public.official_account_forum("chatId")
          SELECT "chatId" FROM public.chat_forum WHERE category='official' AND "chatId"<0 LIMIT 1;
      END IF;
    END IF;
    INSERT INTO public.chat_topic("wxId","chatId","threadId",category,name,type,"isReceive","isForwardOthers",status,"randomId")
      SELECT r.wxid,r.tg_chat_id,r.tg_topic_id,f.category,r.title,r.is_room::integer,r.enabled,r.forward_others,
        'ready',('x'||substr(md5(r.wxid||':'||r.tg_topic_id),1,16))::bit(64)::bigint::text
      FROM wechat2tg_rs.bindings r JOIN public.chat_forum f ON f."chatId"=r.tg_chat_id
      WHERE r.tg_topic_id>1 AND r.wxid IN (SELECT wxid FROM moving) AND f."creationStatus"='ready';
    UPDATE public.bind_group b SET
        name=CASE WHEN COALESCE(b.alias,'')='' THEN r.title ELSE b.name END,
        alias=CASE WHEN COALESCE(b.alias,'')<>'' THEN r.title ELSE b.alias END,
        "isReceive"=r.enabled,"isForwardOthers"=r.forward_others
      FROM wechat2tg_rs.bindings r WHERE b."wxId"=r.wxid AND r.tg_topic_id IS NULL;
    UPDATE public.chat_topic t SET "isReceive"=r.enabled,"isForwardOthers"=r.forward_others
      FROM wechat2tg_rs.bindings r WHERE t."wxId"=r.wxid AND t."chatId"=r.tg_chat_id AND t."threadId"=r.tg_topic_id;
    UPDATE public.official_account_topic t SET "isReceive"=r.enabled,"isForwardOthers"=r.forward_others
      FROM wechat2tg_rs.bindings r WHERE t."wxId"=r.wxid AND t."chatId"=r.tg_chat_id AND t."threadId"=r.tg_topic_id;
    IF EXISTS (SELECT 1 FROM wechat2tg_rs.message_links l JOIN public.message m
           ON m."chatId"=l.tg_chat_id AND m."tgBotMsgId"=l.tg_message_id
           WHERE l.tg_message_id>0 AND (m."wxMsgId" IS DISTINCT FROM l.wx_msg_id
           OR m."conversationWxId" IS DISTINCT FROM l.wx_conversation_id
           OR m."threadId" IS DISTINCT FROM l.tg_topic_id)) THEN
      RAISE EXCEPTION 'conflicting historical Telegram receipt';
    END IF;
    INSERT INTO public.message("wxMsgId","wxSenderId","conversationWxId","msgId","chatId","threadId",
          "tgBotMsgId","createTime",content,sender,type,source_type,source_text)
      SELECT l.wx_msg_id,l.wx_sender_id,l.wx_conversation_id,l.wx_client_msg_id::text,l.tg_chat_id,l.tg_topic_id,
          l.tg_message_id,CASE WHEN COALESCE(i.timestamp,l.created_at)>100000000000
            THEN COALESCE(i.timestamp,l.created_at)/1000 ELSE COALESCE(i.timestamp,l.created_at) END,
          COALESCE(i.body,''),COALESCE(i.sendername,l.wx_sender_id),CASE WHEN i.type IN ('text','system') OR i.type IS NULL THEN 0 ELSE 1 END,
          CASE i.type WHEN 'image' THEN '3' WHEN 'voice' THEN '34' WHEN 'video' THEN '43'
            WHEN 'emoji' THEN '47' WHEN 'location' THEN '48' WHEN 'contact' THEN '42'
            WHEN 'file' THEN '49' WHEN 'link' THEN '49' ELSE '1' END,
          COALESCE(CASE WHEN i.source LIKE '{%' THEN (i.source::jsonb->>'Content') ELSE NULL END, i.body, '')
      FROM wechat2tg_rs.message_links l LEFT JOIN public.inbox i
         ON i.wxid=l.wx_conversation_id AND i.remoteid=l.wx_msg_id
      WHERE l.tg_message_id>0 AND l.wx_msg_id NOT IN ('','0') AND NOT EXISTS
      (SELECT 1 FROM public.message m WHERE m."chatId"=l.tg_chat_id AND m."tgBotMsgId"=l.tg_message_id);
    UPDATE public.inbox SET status='submitted' WHERE status='sent';
    UPDATE public.inbox i SET source = jsonb_build_object(
        'ClientMsgId', COALESCE(l.wx_client_msg_id::text, CASE WHEN i.details LIKE '{%' THEN i.details::jsonb->>'clientMsgId' ELSE NULL END),
        'CreateTime', CASE WHEN i.timestamp>100000000000 THEN i.timestamp/1000 ELSE i.timestamp END
      )::text
      FROM wechat2tg_rs.message_links l
      WHERE i.wxid=l.wx_conversation_id AND i.remoteid=l.wx_msg_id
        AND (i.source IS NULL OR i.source='' OR i.source NOT LIKE '{%')
        AND COALESCE(l.wx_client_msg_id::text, CASE WHEN i.details LIKE '{%' THEN i.details::jsonb->>'clientMsgId' ELSE NULL END) IS NOT NULL;
    UPDATE public.inbox SET telegramstatus='unverified' WHERE telegramstatus='skipped';
    UPDATE public.inbox SET telegramstatus='unknown', telegramtracked=1
      WHERE telegramstatus IN ('pending','queued','syncing');
    -- Export terminal/unknown red-packet claims recorded in Rust `app_kv` into `public.red_packets`
    -- so switching back to `v6` never allows duplicate red-packet open attempts.
    IF EXISTS (SELECT 1 FROM wechat2tg_rs.app_kv WHERE key LIKE 'rp-state:%') THEN
      CREATE TABLE IF NOT EXISTS public.red_packets (
        key text PRIMARY KEY,
        token text NOT NULL UNIQUE,
        account text NOT NULL,
        owner bigint NOT NULL,
        conversation text NOT NULL,
        remoteid text NOT NULL,
        xml text,
        state text NOT NULL,
        amount bigint,
        reason text,
        chatid bigint,
        threadid bigint,
        updatedat bigint NOT NULL
      );
      INSERT INTO public.red_packets (key, token, account, owner, conversation, remoteid, xml, state, amount, reason, updatedat)
      SELECT
        rp.v6_key,
        left(rp.v6_key, 32),
        rp.acc,
        s.owner,
        rp.conv,
        rp.rid,
        NULL,
        rp.norm_state,
        rp.amt,
        rp.rsn,
        rp.upd_ms
      FROM (
        SELECT
          encode(sha256(convert_to(format('[%s,%s]', to_json(acc)::text, to_json(send_id)::text), 'UTF8')), 'hex') AS v6_key,
          acc,
          conv,
          rid,
          norm_state,
          amt,
          rsn,
          upd_ms
        FROM (
          SELECT
            COALESCE(NULLIF(trim(COALESCE(j->>'account', split_part(k.key, ':', 2))), ''), s.wx) AS acc,
            trim(split_part(k.key, ':', 3)) AS send_id,
            COALESCE(j->>'conversation', '') AS conv,
            COALESCE(j->>'remoteId', '') AS rid,
            CASE COALESCE(NULLIF(trim(j->>'state'), ''), trim(j->>'status'), '')
              WHEN 'opened' THEN 'received'
              WHEN 'opening' THEN 'unknown'
              ELSE COALESCE(NULLIF(trim(j->>'state'), ''), trim(j->>'status'), '')
            END AS norm_state,
            CASE WHEN (j->>'amountFen') ~ '^[0-9]+$' THEN (j->>'amountFen')::bigint
                 WHEN (j->>'amount') ~ '^[0-9]+$' THEN (j->>'amount')::bigint
                 ELSE NULL END AS amt,
            NULLIF(COALESCE(j->>'reason', ''), '') AS rsn,
            CASE WHEN (j->>'updatedAt') ~ '^[0-9]+$' THEN (j->>'updatedAt')::bigint
                 ELSE now_sec * 1000 END AS upd_ms
          FROM wechat2tg_rs.app_kv k
          CROSS JOIN LATERAL (
            SELECT CASE WHEN k.value LIKE '{%' THEN k.value::jsonb ELSE '{}'::jsonb END AS j
          ) parsed
          WHERE k.key LIKE 'rp-state:%'
        ) raw_rp
        WHERE send_id <> '' AND acc <> '' AND norm_state IN ('received', 'unavailable', 'unknown')
      ) rp
      ON CONFLICT (key) DO UPDATE SET
        owner = CASE WHEN EXCLUDED.owner > 0 THEN EXCLUDED.owner ELSE public.red_packets.owner END,
        remoteid = CASE WHEN EXCLUDED.remoteid <> '' THEN EXCLUDED.remoteid ELSE public.red_packets.remoteid END,
        state = EXCLUDED.state,
        amount = COALESCE(EXCLUDED.amount, public.red_packets.amount),
        reason = COALESCE(EXCLUDED.reason, public.red_packets.reason),
        xml = NULL,
        updatedat = EXCLUDED.updatedat
      WHERE public.red_packets.state NOT IN ('received');
    END IF;
    -- Export Rust `app_kv` Moments daily switches & post archives back to `public.moments_*`
    -- using the exact `v6` scope format `[owner,"account"]` and `{"post":{...},"expectedPhotos":N}` envelope.
    IF EXISTS (SELECT 1 FROM wechat2tg_rs.app_kv WHERE key LIKE 'moments-daily:' || s.wx || ':%' OR key LIKE 'moments:' || s.wx || ':%') THEN
      CREATE TABLE IF NOT EXISTS public.moments_contacts (
        scope text NOT NULL,
        target text NOT NULL,
        name text NOT NULL,
        enabled integer NOT NULL,
        PRIMARY KEY (scope, target)
      );
      CREATE TABLE IF NOT EXISTS public.moments_posts (
        scope text NOT NULL,
        target text NOT NULL,
        id text NOT NULL,
        published bigint NOT NULL,
        post text NOT NULL,
        images text NOT NULL,
        bytes bigint NOT NULL DEFAULT 0,
        PRIMARY KEY (scope, target, id)
      );
      CREATE TABLE IF NOT EXISTS public.moments_daily (
        scope text NOT NULL,
        target text NOT NULL,
        last_attempt bigint NOT NULL,
        PRIMARY KEY (scope, target)
      );
      INSERT INTO public.moments_contacts (scope, target, name, enabled)
      SELECT
        format('[%s,%s]', s.owner, to_json(s.wx)::text),
        substring(k.key FROM length('moments-daily:' || s.wx || ':') + 1),
        substring(k.key FROM length('moments-daily:' || s.wx || ':') + 1),
        CASE WHEN k.value = 'true' THEN 1 ELSE 0 END
      FROM wechat2tg_rs.app_kv k
      WHERE k.key LIKE 'moments-daily:' || s.wx || ':%'
        AND substring(k.key FROM length('moments-daily:' || s.wx || ':') + 1) <> ''
      ON CONFLICT (scope, target) DO UPDATE SET enabled = EXCLUDED.enabled;
      INSERT INTO public.moments_contacts (scope, target, name, enabled)
      SELECT DISTINCT
        format('[%s,%s]', s.owner, to_json(s.wx)::text),
        substring(k.key FROM length('moments:' || s.wx || ':') + 1),
        substring(k.key FROM length('moments:' || s.wx || ':') + 1),
        0
      FROM wechat2tg_rs.app_kv k
      WHERE k.key LIKE 'moments:' || s.wx || ':%'
        AND substring(k.key FROM length('moments:' || s.wx || ':') + 1) <> ''
      ON CONFLICT (scope, target) DO NOTHING;
      INSERT INTO public.moments_posts (scope, target, id, published, post, images, bytes)
      SELECT
        format('[%s,%s]', s.owner, to_json(s.wx)::text),
        tgt,
        e.key,
        CASE WHEN (e.value->>'time') ~ '^[0-9]+$' THEN (e.value->>'time')::bigint
             WHEN (e.value->>'createTime') ~ '^[0-9]+$' THEN (e.value->>'createTime')::bigint
             WHEN (e.value->>'published') ~ '^[0-9]+$' THEN (e.value->>'published')::bigint
             ELSE 0 END,
        jsonb_build_object(
          'post', jsonb_build_object(
            'id', e.key,
            'target', tgt,
            'name', COALESCE(NULLIF(e.value->>'name', ''), tgt),
            'time', CASE WHEN (e.value->>'time') ~ '^[0-9]+$' THEN (e.value->>'time')::bigint
                         WHEN (e.value->>'createTime') ~ '^[0-9]+$' THEN (e.value->>'createTime')::bigint
                         WHEN (e.value->>'published') ~ '^[0-9]+$' THEN (e.value->>'published')::bigint
                         ELSE 0 END,
            'text', COALESCE(e.value->>'text', ''),
            'likes', COALESCE(e.value->'likes', '0'::jsonb),
            'comments', COALESCE(e.value->'comments', '0'::jsonb),
            'photos', '[]'::jsonb,
            'otherMedia', COALESCE(e.value->'otherMedia', 'false'::jsonb)
          ),
          'expectedPhotos', CASE WHEN jsonb_typeof(e.value->'photos') = 'array' THEN jsonb_array_length(e.value->'photos') ELSE 0 END
        )::text,
        '[]',
        0
      FROM wechat2tg_rs.app_kv k
      CROSS JOIN LATERAL (SELECT substring(k.key FROM length('moments:' || s.wx || ':') + 1) AS tgt) t
      CROSS JOIN LATERAL jsonb_each(CASE WHEN k.value LIKE '{%' THEN k.value::jsonb ELSE '{}'::jsonb END) AS e(key, value)
      WHERE k.key LIKE 'moments:' || s.wx || ':%'
        AND tgt <> ''
        AND e.key <> ''
      ON CONFLICT (scope, target, id) DO UPDATE SET
        published = CASE WHEN EXCLUDED.published > 0 THEN EXCLUDED.published ELSE public.moments_posts.published END,
        post = EXCLUDED.post;
    END IF;
  END IF;
  IF EXISTS(SELECT 1 FROM route_diff) THEN RAISE EXCEPTION 'route validation failed; affected forum must be configured in v6'; END IF;
  INSERT INTO wechat2tg_rs.switch_ledger VALUES (1,s.target,1,md5(concat_ws(':',s.owner,s.bot,s.wx)),
    pg_temp.route_hash(CASE WHEN s.target='rs' THEN 'v6' ELSE 'rs' END))
    ON CONFLICT(singleton) DO UPDATE SET active=excluded.active,generation=switch_ledger.generation+1,
      inactive_hash=excluded.inactive_hash;
END $switch$;
DROP VIEW pg_temp.route_diff;
DROP VIEW pg_temp.chosen;
DROP VIEW pg_temp.candidates;
DROP TABLE pg_temp.handoff;
DROP FUNCTION pg_temp.route_hash(text);
COMMIT;
\else
ROLLBACK;
\endif
