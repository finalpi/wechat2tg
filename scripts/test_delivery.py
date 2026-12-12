"""A local Bot API that can accept a request and lose the reply."""
import itertools
import json
from pathlib import Path
import queue
import sqlite3
import sys
import tempfile
import threading
import time
from contextlib import closing
from http.server import ThreadingHTTPServer

from test_bridge import HOST, CHAT, BOT, OLD, MockApi, bridge, request, await_result


class Unreliable(MockApi):
    def do_POST(self):
        if not self.path.endswith("/sendMessage"):
            return super().do_POST()
        data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        text = data["text"]
        self.server.attempts.append(text)
        delivery = {"message_id": next(self.server.ids), "chat": CHAT,
                    "from": BOT, "date": int(time.time()), "text": text}
        status, response = 200, {"ok": True, "result": delivery}
        if "UNCONFIRMED" in text:
            status, response = 503, {"ok": False, "error_code": 503, "description": "unavailable"}
        elif "LAST-PART" in text and sum("LAST-PART" in s for s in self.server.attempts) == 1:
            status, response = 429, {"ok": False, "error_code": 429, "description": "rate",
                                     "parameters": {"retry_after": 1}}
        elif "CANCEL-ME" in text:
            status, response = 429, {"ok": False, "error_code": 429, "description": "rate",
                                     "parameters": {"retry_after": 45}}
        raw = json.dumps(response).encode()
        self.send_response(status)
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)


def verify(exe, root, db, mock):
    (root / ".env").write_text("SEND_TO_TG_RETRY_DELAY=100\nSEND_TO_TG_MAX_RETRIES=1\n",encoding="utf-8")
    mock.calls, mock.attempts = [], []
    mock.ids, mock.ready, mock.updates = itertools.count(300), threading.Event(), queue.Queue()
    threading.Thread(target=mock.serve_forever, daemon=True).start()
    db.executescript("""
        CREATE TABLE bind_group(wxId TEXT,chatId INTEGER,name TEXT,alias TEXT,avatarHash TEXT,
        type INTEGER,isReceive INTEGER,isForwardOthers INTEGER);
        INSERT INTO bind_group VALUES('5555@chatroom',-42,'test','','',1,1,0);
    """)

    def status(mid):
        return db.execute("SELECT status FROM rs_outbox WHERE wx_msg_id=?", (str(mid),)).fetchone()

    def inject(port, mid, text, kind=1):
        payload = {"NewMsgId": mid, "MsgType": kind, "CreateTime": int(time.time()),
                   "FromUserName": {"string": OLD}, "ToUserName": {"string": "wxid_me"},
                   "Content": {"string": "wxid_sender:\n" + text}}
        request(port, "/message/callback/wxid_me", {"Code": 0, "Success": True, "Message": "",
                                                   "Data": {"AddMsgs": [payload]}})

    with bridge(exe,root,mock) as (_, cb):
        inject(cb, 90001, "UNCONFIRMED")
        await_result("uncertain 5xx", lambda:status(90001)==("unknown",))
        inject(cb, 90002, "FIRST-PART "+"X"*5100+" LAST-PART")
        await_result("waiting for rate limit retry",lambda:status(90002)==("pending",)
                     and any("LAST-PART" in s for s in mock.attempts))
    with bridge(exe,root,mock) as (_, cb):
        await_result("resume suffix after restart", lambda:status(90002)==("sent",))
        assert sum("FIRST-PART" in s for s in mock.attempts)==1
        assert sum("LAST-PART" in s for s in mock.attempts)==2
        assert sum("UNCONFIRMED" in s for s in mock.attempts)==1
        print("PASS 503 retained as unknown and 429 resumes only unconfirmed suffix after restart")
        inject(cb, 90003, "CANCEL-ME")
        await_result("first delivery rejected",lambda:status(90003)==("pending",)
                     and any("CANCEL-ME" in s for s in mock.attempts))
        inject(cb,90004,'<sysmsg type="revokemsg"><revokemsg><newmsgid>90003</newmsgid>'
                        '<replacemsg>recalled</replacemsg></revokemsg></sysmsg>',10000)
        await_result("cancel queued original",lambda:status(90003)==("cancelled",))
        inject(cb,90005,"AFTER-RECALL")
        await_result("release next delivery",lambda:status(90005)==("sent",))
        assert sum("CANCEL-ME" in s for s in mock.attempts)==1
        print("PASS WeChat revoke cancels queued original and releases the next message")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer((HOST,0),Unreliable) as api:
        with closing(sqlite3.connect(Path(tmp)/"mock.db")) as conn:
            try:
                verify(Path(sys.argv[1]).resolve(strict=True),Path(tmp),conn,api)
            finally:
                api.shutdown()
