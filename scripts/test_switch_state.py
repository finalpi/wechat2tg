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


if __name__ == "__main__":
    unittest.main()
