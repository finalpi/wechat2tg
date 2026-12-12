"""Offline v6 -> Rust -> v6 -> Rust smoke tests using no external accounts."""
import os
from pathlib import Path
import sqlite3
import tempfile
import unittest
from contextlib import closing

import switch_state as tool


def create(path, sql):
    with closing(sqlite3.connect(path)) as db:
        db.executescript(sql)


def read(path, sql):
    with closing(tool.ro(path)) as db:
        return db.execute(sql).fetchall()


def seed(root):
    (root / "db").mkdir(parents=True)
    create(root / tool.MAIN, """
        CREATE TABLE configuration(id INTEGER PRIMARY KEY,chatId INTEGER,botId INTEGER,forumTopicsMode TEXT);
        INSERT INTO configuration VALUES(1,10,20,'off');
        CREATE TABLE app_settings(name TEXT PRIMARY KEY,value TEXT);
        INSERT INTO app_settings VALUES('mcp-token','first'),('mcp','{"enabled":false}');
        CREATE TABLE blacklist(id INTEGER PRIMARY KEY,wxId TEXT UNIQUE,name TEXT,type INTEGER,note TEXT,
          source TEXT,createdAt INTEGER,updatedAt INTEGER);
        CREATE TABLE bind_group(id INTEGER PRIMARY KEY, wxId TEXT,chatId INTEGER,name TEXT,alias TEXT,avatarHash TEXT,
          type INTEGER,isReceive INTEGER,isForwardOthers INTEGER,preferStandalone INTEGER DEFAULT 0);
        INSERT INTO bind_group(wxId,chatId,name,type,isReceive,isForwardOthers) VALUES
           ('both',-42,'dual',0,1,0),('former',-43,'old',0,1,0),('gone',-44,'gone',0,1,0);
        CREATE TABLE official_account_topic(wxId TEXT PRIMARY KEY,chatId INTEGER,threadId INTEGER,
           name TEXT,status TEXT,isReceive INTEGER,isForwardOthers INTEGER);
        INSERT INTO official_account_topic VALUES('both',-77,13,'dual','ready',1,0);
        CREATE TABLE chat_forum(category TEXT PRIMARY KEY,chatId INTEGER,creationStatus TEXT);
        CREATE TABLE chat_topic(wxId TEXT PRIMARY KEY,category TEXT,chatId INTEGER,threadId INTEGER,name TEXT,
           type INTEGER,alias TEXT,status TEXT,isReceive INTEGER,isForwardOthers INTEGER,randomId TEXT);
        CREATE TABLE message (id INTEGER PRIMARY KEY,chatId INTEGER,threadId INTEGER,wxMsgId TEXT,wxSenderId TEXT,
           tgBotMsgId INTEGER,conversationWxId TEXT,msgId TEXT,createTime INTEGER);
        INSERT INTO message VALUES(1,-42,NULL,'zero','alice',0,'both',NULL,123);
    """)
    create(root / tool.WEB, """
        CREATE TABLE inbox(id INTEGER PRIMARY KEY,requestId TEXT UNIQUE,wxId TEXT NOT NULL,remoteId TEXT,senderId TEXT,
            senderName TEXT,body TEXT NOT NULL,direction TEXT NOT NULL,type TEXT,status TEXT NOT NULL,timestamp INTEGER NOT NULL,
            attachmentId TEXT,telegramStatus TEXT,source TEXT,details TEXT,telegramTracked INTEGER,bodyFormat TEXT,hidden INTEGER,
            revokeStatus TEXT,revokeRequestId TEXT,revokedAt INTEGER,revokeTelegramStatus TEXT,UNIQUE(wxId,remoteId));
        INSERT INTO inbox(id,wxId,body,direction,status,timestamp,remoteId,hidden,telegramTracked)
            VALUES(1,'both','hi','incoming','received',111,'r1',0,1);
        CREATE TABLE media(id TEXT PRIMARY KEY,name TEXT,kind TEXT,mime TEXT,size INTEGER,digest TEXT);
    """)
    create(root/tool.PUPPET,"CREATE TABLE config(wxid TEXT); INSERT INTO config VALUES('test_account');")
    create(root/tool.JOBS,"CREATE TABLE outbox(state TEXT); INSERT INTO outbox VALUES('unknown'),('sent');")


class SwitchTest(unittest.TestCase):
    def setUp(self):
        tmp=tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root=Path(tmp.name)
        self.v6=self.root/"v6"
        self.rs=self.root/"rs"
        self.back=self.root/"back"
        self.next=self.root/"again"
        seed(self.v6)
        self.binary=os.getenv("PREPARE_STATE", "prepare-state")

    def switch(self,src,target,dst,mode=None):
        return tool.switch(src,target,dst,mode,self.binary)

    def test_roundtrip(self):
        before=tool.inventory(self.v6)
        preview=tool.switch(self.v6,"rs")
        self.assertEqual(preview["overlapping_routes"],1)
        self.assertEqual(preview["v6_jobs"]["unknown"],1)
        self.switch(self.v6,"rs",self.rs)
        self.assertEqual(tool.inventory(self.v6),before)
        self.assertEqual(read(self.rs/tool.RS,"SELECT tg_chat_id,tg_topic_id FROM bindings WHERE wxid='both'"),[(-42,None)])
        create(self.rs/tool.RS,"""
            DELETE FROM bindings WHERE wxid IN ('former','gone');
            INSERT INTO retired_bindings VALUES ('former',-43,NULL,'displaced'),('gone',-44,NULL,'unbound');
            INSERT INTO bindings(wxid,tg_chat_id,title,enabled,updated_at) VALUES ('new',-43,'new',1,123);
            UPDATE app_settings SET value='rotated' WHERE name='mcp-token';
            INSERT INTO blacklist(wxId,name) VALUES('muted','hidden');
            UPDATE inbox SET revokeStatus='revoked',revokeTelegramStatus='synced' WHERE id=1;
            INSERT INTO inbox(id,wxid,remoteid,body,direction,status,timestamp,telegramtracked,telegramstatus)
              VALUES(2,'new','r2','ok','incoming','received',112,1,'synced');
            INSERT INTO message_links VALUES('r2','new','bob',NULL,-43,NULL,100,112);
        """)
        self.switch(self.rs,"v6",self.back)
        self.assertEqual(read(self.back/tool.MAIN,"SELECT wxId,chatId FROM bind_group ORDER BY wxId"),
                         [('both',-42),('new',-43)])
        self.assertEqual(read(self.back/tool.MAIN,"SELECT value FROM app_settings WHERE name='mcp-token'"),[('rotated',)])
        self.assertEqual(read(self.back/tool.MAIN,"SELECT wxId FROM blacklist"),[('muted',)])
        self.assertEqual(read(self.back/tool.WEB,"SELECT revokeStatus,revokeTelegramStatus FROM inbox WHERE id=1"),[('revoked','synced')])
        self.assertEqual(read(self.back/tool.MAIN,"SELECT tgBotMsgId FROM message WHERE wxMsgId='r2'"),[(100,)])
        create(self.back/tool.MAIN,"""
            UPDATE bind_group SET wxId='latest' WHERE chatId=-43;
            DELETE FROM blacklist;
            UPDATE app_settings SET value='second' WHERE name='mcp-token';
        """)
        self.switch(self.back,"rs",self.next)
        self.assertEqual(read(self.next/tool.RS,"SELECT wxid,tg_chat_id FROM bindings ORDER BY wxid"),[("both",-42),("latest",-43)])
        self.assertEqual(read(self.next/tool.RS,"SELECT value FROM app_settings WHERE name='mcp-token'"),[("second",)])
        self.assertEqual(read(self.next/tool.RS,"SELECT COUNT(*) FROM blacklist"),[(0,)])

    def test_modes(self):
        for i,mode in enumerate(tool.MODES):
            with self.subTest(mode=mode):
                dst=self.root/f"mode{i}"
                self.switch(self.v6,"rs",dst,mode)
                result=read(dst/tool.RS,"SELECT tg_chat_id FROM bindings WHERE wxid='both'")
                self.assertEqual(result,[(-42 if mode=="off" else -77,)])
        create(self.v6/tool.MAIN,"UPDATE bind_group SET preferStandalone=1 WHERE wxid='both';")
        self.switch(self.v6,"rs",self.rs,"unified")
        self.assertEqual(read(self.rs/tool.RS,"SELECT tg_chat_id FROM bindings WHERE wxid='both'"),[(-42,)])

    def test_logout_and_pending_guard(self):
        self.switch(self.v6,"rs",self.rs)
        create(self.rs/tool.RS,"INSERT INTO app_kv VALUES('wx-signed-out','1',1)")
        with self.assertRaisesRegex(tool.Refuse,"signed out"):
            self.switch(self.rs,"v6",self.back)
        create(self.rs/tool.RS,"DELETE FROM app_kv WHERE key='wx-signed-out';INSERT INTO app_kv VALUES('telegram-inflight-v1:20','[1]',1)")
        with self.assertRaisesRegex(tool.Refuse,"pending"):
            self.switch(self.rs,"v6",self.back)
        self.assertFalse(self.back.exists())

    def test_divergence(self):
        self.switch(self.v6,"rs",self.rs)
        create(self.rs/tool.MAIN,"DELETE FROM bind_group")
        with self.assertRaisesRegex(tool.Refuse,"inactive"):
            self.switch(self.rs,"v6",self.back)
        self.assertFalse(self.back.exists())

    def test_busy_and_ambiguous(self):
        create(self.v6/tool.JOBS,"INSERT INTO outbox VALUES('pending')")
        with self.assertRaisesRegex(tool.Refuse,"drain"):
            self.switch(self.v6,"rs",self.rs)
        create(self.v6/tool.JOBS,"DELETE FROM outbox WHERE state='pending'")
        create(self.v6/tool.MAIN,"UPDATE bind_group SET chatId=-42 WHERE wxId='former'")
        with self.assertRaisesRegex(tool.Refuse,"recipients"):
            self.switch(self.v6,"rs",self.rs)
        self.assertFalse(self.rs.exists())



    def test_legacy_constraints_media_contacts_receipts_and_retry(self):
        # v6 stores attachment metadata in SQL, but older Rust copies can have
        # just a file and an inbox reference. Verify both directions.
        import hashlib
        import json
        create(self.v6/tool.PUPPET,"""
            CREATE TABLE contact(userName TEXT PRIMARY KEY,nickName TEXT,remark TEXT,alias TEXT,verifyFlag INTEGER,
                smallHeadImgUrl TEXT,bigHeadImgUrl TEXT,officialMenu TEXT,signature TEXT);
            INSERT INTO contact VALUES('friend','Name','Old','alias',0,'small','big',NULL,'keep');
            CREATE TABLE room(chatroomId TEXT PRIMARY KEY,nickName TEXT,remark TEXT,smallHeadImgUrl TEXT,memberList TEXT);
            INSERT INTO room VALUES('abc@chatroom','Name','Old','image','[1,2]');
        """)
        create(self.v6/tool.MAIN,"""
            UPDATE bind_group SET alias='my alias' WHERE wxId='both';
            ALTER TABLE message ADD COLUMN content TEXT NOT NULL DEFAULT '';
            ALTER TABLE message ADD COLUMN source_text TEXT NOT NULL DEFAULT '';
            ALTER TABLE message ADD COLUMN source_type TEXT;
            ALTER TABLE message ADD COLUMN type INTEGER DEFAULT 0;
            ALTER TABLE message ADD COLUMN sender TEXT;
            CREATE UNIQUE INDEX idx_bind_group_chat_id_mock ON bind_group(chatId);
        """)
        create(self.v6/tool.WEB,"CREATE UNIQUE INDEX inbox_revoke_request ON inbox(revokeRequestId);")
        self.switch(self.v6,"rs",self.rs)
        repeated=self.switch(self.v6,"rs",self.rs)
        self.assertTrue(repeated["unchanged"])
        media=self.rs/"webui-media"
        media.mkdir()
        image=b"\x89PNG\r\n\x1a\n"+"sample".encode()
        (media/"historical-image").write_bytes(image)
        create(self.rs/tool.RS,"""
            UPDATE contacts SET remark='New' WHERE wxid='friend';
            UPDATE rooms SET remark='Updated' WHERE chatroom_id='abc@chatroom';
            UPDATE inbox SET attachmentid='historical-image',type='image' WHERE id=1;
            INSERT INTO inbox(id,wxid,remoteid,senderid,sendername,body,direction,status,type,timestamp,telegramtracked,
                telegramstatus,details,source) VALUES(2,'both','18446744073709551610','test_account','me','out',
                'outgoing','submitted','text',1700000000123,0,'synced','{"clientMsgId":123,"createTime":1700000000123}','webui');
            INSERT INTO message_links VALUES ('18446744073709551610','both','test_account',123,-42,NULL,29,1700000000123);
            INSERT INTO app_kv VALUES ('moments:test_account:friend','{"77":{"id":77,"time":123,"photos":[]}}',123);
            INSERT INTO app_kv VALUES ('moments-imported:10:test_account:friend','true',123);
        """)
        with self.assertRaisesRegex(tool.Refuse,"diverged"):
            self.switch(self.v6,"rs",self.rs)
        self.switch(self.rs,"v6",self.back)
        self.assertEqual(read(self.back/tool.PUPPET,"SELECT remark,signature FROM contact"),[('New','keep')])
        self.assertEqual(read(self.back/tool.PUPPET,"SELECT remark,memberList FROM room"),[('Updated','[1,2]')])
        self.assertEqual(read(self.back/tool.MAIN,"SELECT name,alias FROM bind_group WHERE wxId='both'"),[('dual','my alias')])
        self.assertEqual(read(self.back/tool.MAIN,"SELECT content,source_type,createTime FROM message WHERE tgBotMsgId=29"),
                         [('out','1',1700000000)])
        att,digest=read(self.back/tool.WEB,"SELECT i.attachmentId,m.digest FROM inbox i JOIN media m ON i.attachmentId=m.id")[0]
        self.assertRegex(att,r"^[a-f0-9-]{36}$")
        self.assertEqual((self.back/"webui-media"/att).read_bytes(),image)
        self.assertEqual(digest,hashlib.sha256(image).hexdigest())
        source=json.loads(read(self.back/tool.WEB,"SELECT source FROM inbox WHERE id=2")[0][0])
        self.assertEqual((source["ClientMsgId"],source["CreateTime"]),("123",1700000000))
        self.assertEqual(read(self.back/"db/moments.db","SELECT id FROM moments_posts"),[('77',)])
        create(self.back/tool.PUPPET,"DELETE FROM contact;DELETE FROM room;")
        self.switch(self.back,"rs",self.next)
        self.assertEqual(read(self.next/tool.RS,"SELECT * FROM contacts"),[])
        self.assertEqual(read(self.next/tool.RS,"SELECT * FROM rooms"),[])
        self.assertEqual(read(self.next/tool.RS,"SELECT id FROM moments_posts"),[('77',)])
        self.assertEqual(read(self.next/tool.RS,"SELECT key FROM app_kv WHERE key LIKE 'moments-imported:%'"),[])

    def test_quarantine_unknown_and_rehearsal(self):
        create(self.v6/tool.JOBS,"""
            ALTER TABLE outbox ADD COLUMN conversation TEXT;
            ALTER TABLE outbox ADD COLUMN remoteId TEXT;
            UPDATE outbox SET conversation='both',remoteId='r1' WHERE state='unknown';
        """)
        before=tool.inventory(self.v6)
        result=tool.rehearse(self.v6,"rs",None,self.binary)
        self.assertTrue(result["rehearsed"])
        self.assertEqual(tool.inventory(self.v6),before)
        self.switch(self.v6,"rs",self.rs)
        self.assertEqual(read(self.rs/tool.RS,"SELECT telegramStatus FROM inbox WHERE remoteId='r1'"),[("unknown",)])
        self.switch(self.rs,"v6",self.back)
        self.assertEqual(read(self.back/tool.WEB,"SELECT telegramStatus FROM inbox WHERE remoteId='r1'"),[("unknown",)])

    def test_attachment_checksum_refuses_publication(self):
        self.switch(self.v6,"rs",self.rs)
        (self.rs/"webui-media").mkdir()
        (self.rs/"webui-media"/"cached").write_bytes(b"changed")
        create(self.rs/tool.RS,"""
            UPDATE inbox SET attachmentid='cached' WHERE id=1;
            INSERT INTO media VALUES ('cached','1.png','image','image/png',7,'bad');
        """)
        with self.assertRaisesRegex(tool.Refuse,"attachment"):
            self.switch(self.rs,"v6",self.back)
        self.assertFalse(self.back.exists())

    def test_lease_guard_and_ledger(self):
        # Same kernel mechanism as Rust std::fs::File::try_lock.
        self.switch(self.v6,"rs",self.rs)
        lock=self.rs/(tool.RS+".consumer.lock")
        with lock.open("w+b") as held:
            if os.name=="nt":
                import msvcrt
                msvcrt.locking(held.fileno(),msvcrt.LK_NBLCK,1)
            else:
                import fcntl
                fcntl.flock(held,fcntl.LOCK_EX|fcntl.LOCK_NB)
            with self.assertRaisesRegex(tool.Refuse,"consumer"):
                self.switch(self.rs,"v6",self.back)
        self.assertFalse(self.back.exists())
        self.switch(self.rs,"v6",self.back)
        self.assertTrue((self.back/tool.LEDGER).exists())

    def test_mixed_identity_or_wal_refuses(self):
        self.switch(self.v6,"rs",self.rs)
        journal=self.rs/(tool.RS+"-wal")
        journal.write_bytes(b"simulated")
        with self.assertRaisesRegex(tool.Refuse,"checkpoint"):
            self.switch(self.rs,"v6",self.back)
        journal.unlink()
        create(self.rs/tool.RS,"UPDATE configuration SET botId=999")
        with self.assertRaisesRegex(tool.Refuse,"identity"):
            self.switch(self.rs,"v6",self.back)
        self.assertFalse(self.back.exists())

    def test_official_account_forum_notnull_and_creating_rollback(self):
        # Empty TypeORM-schema `official_account_forum` (`creationStatus TEXT NOT NULL` without default)
        # must succeed on `rs -> v6` rollback and populate `creationStatus = 'ready'`.
        create(self.v6/tool.MAIN,"""
            UPDATE configuration SET forumTopicsMode='official_only';
            CREATE TABLE official_account_forum (
                id INTEGER PRIMARY KEY,
                chatId INTEGER NOT NULL,
                creationStatus TEXT NOT NULL
            );
        """)
        self.switch(self.v6,"rs",self.rs)
        create(self.rs/tool.RS,"""
            INSERT INTO bindings(wxid,tg_chat_id,tg_topic_id,title,is_room,enabled,forward_others,avatar_hash,updated_at)
                VALUES ('gh_oaf_1',-100999888,42,'Official 1',0,1,0,'',1700000100);
            INSERT OR REPLACE INTO app_kv(key,value,updated_at) VALUES
                ('forum:official','-100999888',1700000100),
                ('active-topic:gh_oaf_1','official',1700000100);
        """)
        self.switch(self.rs,"v6",self.back)
        self.assertEqual(
            read(self.back/tool.MAIN,"SELECT chatId,creationStatus FROM official_account_forum WHERE id=1"),
            [(-100999888,"ready")],
        )
        # Existing row stuck in `'creating'` must also transition to `'ready'` on rollback.
        create(self.back/tool.MAIN,"UPDATE official_account_forum SET creationStatus='creating' WHERE id=1;")
        rs2=self.root/"rs2"
        back2=self.root/"back2"
        self.switch(self.back,"rs",rs2)
        self.switch(rs2,"v6",back2)
        self.assertEqual(
            read(back2/tool.MAIN,"SELECT chatId,creationStatus FROM official_account_forum WHERE id=1"),
            [(-100999888,"ready")],
        )


if __name__ == "__main__":
    unittest.main()
