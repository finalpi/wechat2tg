"""Cutover and caption regressions with a loopback Bot API and a fake Pad."""
import base64
from contextlib import closing
import itertools
import json
from pathlib import Path
import queue
import sqlite3
import sys
import tempfile
import threading
import time

from test_bridge import HOST, CHAT, OWNER, OLD, MockApi, ThreadingHTTPServer, bridge, request, await_result

PNG = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=")


class Pad(MockApi):
    def do_POST(self):
        method = self.path.rsplit("/", 1)[-1]
        if method not in ("getFile", "photo.png", "UploadImg"):
            return super().do_POST()
        data = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        if method == "photo.png":
            self.server.downloading.set()
            self.server.release.wait(12)
            body = PNG
        elif method == "getFile":
            body = json.dumps({"ok": True, "result": {"file_id":"local", "file_path":"photo.png", "file_size":len(PNG)}}).encode()
        else:
            self.server.calls.append((method, json.loads(data)))
            body = json.dumps({"Code":0,"Success":True,"Message":"ok",
                               "Data":{"NewMsgId":122,"MsgId":112,"ClientMsgId":132,"CreateTime":int(time.time())}}).encode()
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def exercise(binary, mock, root, db):
    (root / ".env").touch()
    mock.calls = []
    mock.ids = itertools.count(100)
    mock.updates = queue.Queue()
    mock.ready = threading.Event()
    mock.release = threading.Event()
    mock.downloading = threading.Event()
    threading.Thread(target=mock.serve_forever, daemon=True).start()
    db.executescript("""
        CREATE TABLE bind_group(wxId TEXT,chatId INTEGER,name TEXT,alias TEXT,avatarHash TEXT,
        type INTEGER,isReceive INTEGER,isForwardOthers INTEGER);
        INSERT INTO bind_group VALUES('5555@chatroom',-42,'test','','',1,1,0);
        INSERT INTO bind_group VALUES('8888@chatroom',-43,'other','','',1,1,0);
        CREATE TABLE message(id INTEGER PRIMARY KEY,wxMsgId TEXT,conversationWxId TEXT,wxSenderId TEXT,
        msgId TEXT,chatId INTEGER,threadId INTEGER,tgBotMsgId INTEGER,createTime INTEGER);
        INSERT INTO message VALUES(1,'7111','5555@chatroom','wxid_sender','7',-42,null,0,111);
    """)
    def update(n, recipient, **fields):
        mock.updates.put({"update_id":n, "message":dict(fields, **{
            "message_id":fields.get("message_id",n), "chat":dict(CHAT,id=recipient),
            "date":int(time.time())-120, "from":OWNER})})

    def texts():
        return [m["Content"] for k,m in list(mock.calls) if k == "SendTxt"]

    with bridge(binary, root, mock) as (_, callback):
        payload={"Code":0,"Success":True,"Message":"", "Data":{"AddMsgs":[{"NewMsgId":7111,"MsgType":1,
            "CreateTime":int(time.time()),"FromUserName":{"string":OLD},"ToUserName":{"string":"wxid_me"},
            "Content":{"string":"wxid_sender:\nretry-undelivered"}}]}}
        request(callback, "/message/callback/wxid_me",payload)
        await_result("zero ID must not count as delivery",lambda:any(k=="sendMessage" and "retry-undelivered" in m.get("text","") for k,m in list(mock.calls)))
        photo={"photo":[{"file_id":"local","width":1,"height":1,"file_size":len(PNG)}],"caption":"with-caption"}
        update(1,-42,**photo)
        assert mock.downloading.wait(12), "mock download did not start"
        update(2,-43,text="other-chat")
        update(3,-42,text="after-photo")
        try:
            await_result("other chat is independent",lambda:"other-chat" in texts())
            assert not mock.release.is_set() and "after-photo" not in texts()
        finally:
            mock.release.set()
        await_result("same-chat FIFO",lambda:"after-photo" in texts())
        update(4,-42,message_id=1,**photo)
        update(5,-42,text="end")
        await_result("queue drained",lambda:"end" in texts())
        assert texts()==["other-chat","with-caption","after-photo","end"],texts()
        assert sum(k=="UploadImg" for k,m in mock.calls)==1
        row=db.execute("SELECT type,attachmentid,body FROM inbox WHERE remoteid='122'").fetchone()
        assert row and row[0]=="image" and row[1] and not row[2],row
        print("PASS backlog, zero delivery ID, per-chat ordering, attachment and caption deduplication")
        update(6,-42,text="🙂🙂",entities=[
            {"type":"custom_emoji","offset":2,"length":2,"custom_emoji_id":"5461028200781979412"}])
        update(7,-42,text="\\/hello")
        await_result("mapped and escaped", lambda: "/hello" in texts())
        assert texts()[-2:]==["🙂[微笑]","/hello"],texts()
        print("PASS UTF-16 custom emoji offsets, unchanged ordinary Unicode and escaped slash")


if __name__=="__main__":
    exe=Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory() as d, ThreadingHTTPServer((HOST,0),Pad) as mock:
        with closing(sqlite3.connect(Path(d)/"mock.db")) as db:
            try:
                exercise(exe,mock,Path(d),db)
            finally:
                mock.release.set()
                mock.shutdown()
