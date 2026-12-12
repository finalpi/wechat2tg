"""Offline bridge regressions. Run: python scripts/test_bridge.py <wechat2tg-rs binary>."""
import argparse
import itertools
import json
import os
import queue
import socket
import sqlite3
import subprocess
import tempfile
import threading
import time
import urllib.error
import urllib.request
from contextlib import closing, contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

HOST = "127.0.0.1"
BOT = {"id": 888, "first_name": "Mock", "username": "mock_bot", "is_bot": True}
OWNER = {"id": 42, "first_name": "Owner", "is_bot": False}
CHAT = {"id": -42, "type": "supergroup"}
OLD, OTHER, NEW = "5555@chatroom", "6666@chatroom", "7777@chatroom"
HTTP = urllib.request.build_opener(urllib.request.ProxyHandler({}))


class MockApi(BaseHTTPRequestHandler):
    def handle(self):
        try:
            super().handle()
        except ConnectionResetError:
            # Stopping the bridge interrupts any outstanding local getUpdates request.
            pass

    def log_message(self, *args):
        pass

    def do_GET(self):
        self.do_POST()

    def do_POST(self):
        method = self.path.split("?")[0].rsplit("/", 1)[-1]
        data = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        if method == "getUpdates":
            self.server.ready.set()
            try:
                result = [self.server.updates.get(timeout=0.1)]
            except queue.Empty:
                result = []
        else:
            payload = json.loads(data or b"{}")
            self.server.calls.append((method, payload))
            if method == "getMe":
                result = BOT
            elif method == "sendMessage":
                result = {"message_id": next(self.server.ids), "chat": CHAT, "from": BOT,
                          "text": payload["text"], "date": int(time.time())}
            else:
                result = True
        if self.path.startswith("/bot"):
            response = {"ok": True, "result": result}
        else:
            ident = next(self.server.ids)
            receipt = {"MsgId": ident, "NewMsgId": str(900000 + ident),
                       "ClientMsgId": ident, "CreateTime": int(time.time())}
            response = {"Code": 0, "Success": True, "Message": "ok",
                        "Data": {"List": [receipt]} if method == "SendTxt" else {}}
        if method == "GetDetail":
            cursor = int(payload["Maxid"])
            num = 18000000000000000000 if not cursor else cursor - 1
            xml = (f"<TimelineObject><id>{num}</id><username>friend</username>"
                   f"<createTime>1680000000</createTime><contentDesc>post-{num}</contentDesc></TimelineObject>")
            response["Data"] = {"ObjectList":[{"Username":"friend","Id":num,"ObjectDesc":{"buffer":xml}}]}
        body = json.dumps(response).encode()
        try:
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        except ConnectionError:
            pass  # Shutdown can interrupt an idle long poll.


def await_result(label, check):
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        try:
            result = check()
            if result:
                return result
        except (urllib.error.URLError, ConnectionError):
            pass
        time.sleep(0.05)
    raise AssertionError(f"Timed out waiting for {label}")


def request(port, path, payload=None):
    req = urllib.request.Request(
        f"http://{HOST}:{port}{path}",
        data=None if payload is None else json.dumps(payload).encode(),
        headers={"Content-Type": "application/json", "Authorization": "Bearer local-mock-token-012345"},
    )
    with HTTP.open(req, timeout=4) as response:
        return json.loads(response.read() or b"true")


@contextmanager
def bridge(binary, root, mock):
    with closing(socket.socket()) as web, closing(socket.socket()) as callbacks:
        web.bind((HOST, 0))
        callbacks.bind((HOST, 0))
        web_port, callback_port = web.getsockname()[1], callbacks.getsockname()[1]
    upstream = f"http://{HOST}:{mock.server_port}"
    env = {k: v for k, v in os.environ.items() if k.upper() in
           ("PATH", "SYSTEMROOT", "WINDIR", "TMP", "TEMP", "LD_LIBRARY_PATH")}
    env.update(TG_ENABLED="true", TG_OWNER_ID="42", BOT_TOKEN="888:mock", TG_API_BASE=upstream,
               WX_SERVER_URL=upstream + "/api", WX_WXID="wxid_me", WX_RECEIVE_MODE="callback",
               WX_CALLBACK_BIND=f"{HOST}:{callback_port}", AUTO_CREATE_GROUP="false",
               WEBUI_ENABLED="true", WEBUI_HOST=HOST, WEBUI_PORT=str(web_port),
               WEBUI_TOKEN="local-mock-token-012345", DATABASE_URL="sqlite://mock.db?mode=rwc")
    mock.ready.clear()
    with (root / "bridge.log").open("wb") as log:
        proc = subprocess.Popen([str(binary)], cwd=root, env=env, stdout=log,
                                stderr=subprocess.STDOUT, creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
        try:
            def ready():
                if proc.poll() is not None:
                    raise AssertionError(f"Bridge exited with {proc.returncode}")
                return mock.ready.is_set() and request(web_port, "/api/health")

            await_result("bridge startup", ready)
            yield web_port, callback_port
        except Exception:
            print((root / "bridge.log").read_text(encoding="utf8", errors="replace")[-1800:])
            raise
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()


def run(binary, root, mock, db):
    (root / ".env").touch()  # dotenv must not search parent directories.
    mock.calls = []
    mock.ids = itertools.count(100)
    mock.updates = queue.Queue()
    mock.ready = threading.Event()
    threading.Thread(target=mock.serve_forever, daemon=True).start()
    db.executescript("""
        CREATE TABLE bind_group(wxId TEXT,chatId INTEGER,name TEXT,alias TEXT,avatarHash TEXT,
                                type INTEGER,isReceive INTEGER,isForwardOthers INTEGER);
        INSERT INTO bind_group VALUES('5555@chatroom',-42,'test','','',1,1,0);
        INSERT INTO bind_group VALUES('8888@chatroom',-43,'legacy','','',1,1,0);
    """)

    def bindings(chat=-42):
        return db.execute("SELECT wxid FROM bindings WHERE tg_chat_id=?", (chat,)).fetchall()

    sequence = itertools.count(1)

    def update(number, text, reply=None, chat=-42):
        msg = {"message_id": number, "chat": dict(CHAT, id=chat), "date": int(time.time()),
               "from": OWNER, "text": text}
        if reply is not None:
            msg["reply_to_message"] = {"message_id": reply, "chat": CHAT, "from": BOT,
                                       "text": "Hello", "date": msg["date"]}
        mock.updates.put({"update_id": next(sequence), "message": msg})

    def sends(text):
        return [body for method, body in mock.calls
                if method == "SendTxt" and text in body.get("Content", "")]

    with bridge(binary, root, mock) as (web, callback):
        assert bindings() == [(OLD,)], bindings()
        inbound = [{"NewMsgId": 778899 + i, "MsgType": 1, "CreateTime": int(time.time()),
                    "FromUserName": {"string": room}, "ToUserName": {"string": "wxid_me"},
                    "Content": {"string": f"wxid_sender:\nHello {room}"}}
                   for i, room in enumerate((OLD, OTHER))]
        await_result("callback", lambda: request(callback, "/message/callback/wxid_me",
                     {"Code": 0, "Success": True, "Message": "", "Data": {"AddMsgs": inbound}}))
        link = await_result("message link", lambda: db.execute(
            "SELECT wx_sender_id,tg_message_id FROM message_links WHERE wx_msg_id='778899'").fetchone())
        statuses = dict(db.execute("SELECT wxid,telegramstatus FROM inbox"))
        assert statuses[OLD] == "synced" and statuses[OTHER] == "skipped", statuses
        assert not any(OTHER in str(body) for kind, body in mock.calls if kind == "sendMessage")
        print("PASS unbound messages are skipped")

        assert link[0] == "wxid_sender", link
        update(1, "@ OK", link[1])
        mention = await_result("native mention", lambda: sends("OK"))
        assert len(mention) == 1 and mention[0]["At"] == link[0] and mention[0]["ToWxid"] == OLD, mention
        print("PASS reply mentions the original sender")

        # A real sender receipt and an active sign-up sheet existed in the old chat.
        update(11, "original-message")
        await_result("sender receipt", lambda: db.execute(
            "SELECT wx_client_msg_id FROM message_links WHERE tg_chat_id=-42 AND tg_message_id=11").fetchone())
        sheet = dict(inbound[0], NewMsgId=919001, MsgType=49,
                     Content={"string": "wxid_sender:\n<msg><appmsg><title>Sign-up\n1. Amy\n2. Bob</title>"
                                        "<type>53</type></appmsg></msg>"})
        request(callback, "/message/callback/wxid_me",
                {"Code": 0, "Success": True, "Message": "", "Data": {"AddMsgs": [sheet]}})
        sheet_id = await_result("sign-up receipt", lambda: db.execute(
            "SELECT tg_message_id FROM message_links WHERE wx_msg_id='919001'").fetchone())[0]
        def sign_up_token():
            for method, data in list(mock.calls):
                if method != "sendMessage":
                    continue
                for row in (data.get("reply_markup") or {}).get("inline_keyboard", []):
                    for btn in row:
                        if btn.get("callback_data", "").startswith("sl:"):
                            return btn["callback_data"]
            return None

        button = await_result("sign-up button", sign_up_token)
        update(2, "/bind " + NEW)
        await_result("exclusive rebind", lambda: bindings() == [(NEW,)])
        update(12, "/join test")
        update(13, "/revoke", 11)
        mock.updates.put({"update_id": next(sequence), "callback_query": {
            "id": "expired-signup", "from": OWNER, "data": button, "message": {
                "message_id": sheet_id, "chat": CHAT, "date": int(time.time()), "from": BOT}}})
        update(3, "hello-new-target")
        outgoing = await_result("new recipient", lambda: sends("hello-new-target"))
        assert [row["ToWxid"] for row in outgoing] == [NEW], outgoing
        print("PASS rebind sends only to the new recipient")
        await_result("expired callback", lambda: any(
            m == "answerCallbackQuery" and d.get("callback_query_id") == "expired-signup"
            for m, d in mock.calls))
        forbidden = [m for m, _ in mock.calls if m in ("SendSolitaire", "Revoke")]
        assert not forbidden, forbidden
        print("PASS old /join, sign-up callback and /revoke cannot act after rebind")

        payload = {"wxId": NEW, "text": "submit-once", "requestId": "offline-local-123456"}
        first = request(web, "/api/messages", payload)
        second = request(web, "/api/messages", payload)
        try:
            request(web, "/api/messages", dict(payload, text="submit-once-conflict"))
        except urllib.error.HTTPError as err:
            assert err.code == 409, err
        else:
            raise AssertionError("Conflicting request ID should be rejected")
        assert first["id"] == second["id"], (first, second)
        assert len(sends("submit-once")) == 1, sends("submit-once")
        assert db.execute("SELECT COUNT(*) FROM inbox WHERE requestid=?",
                          (payload["requestId"],)).fetchone() == (1,)
        print("PASS repeated request ID sends only once")

        assert bindings(-43) == [("8888@chatroom",)]
        update(4, "/unbind", chat=-43)
        update(5, "/unbind")
        await_result("unbind", lambda: not bindings() and not bindings(-43))
    with bridge(binary, root, mock):
        assert not bindings(), bindings()
        assert not bindings(-43), bindings(-43)
        print("PASS old bindings stay removed across restart")

        db.execute("INSERT INTO contacts(wxid,nickname,verify_flag,updated_at) VALUES('friend','Friend',0,1)")
        db.commit()
        update(42, "/bind friend")
        await_result("bind Moments friend", lambda: bindings() == [("friend",)])
        update(43, "/moments")

        def pages():
            return [body for method, body in mock.calls
                    if method == "sendRichMessage" and "post-" in str(body)]

        await_result("first Moments page", pages)
        next_button = next(btn for row in pages()[0]["reply_markup"]["inline_keyboard"] for btn in row
                           if ":online:" in btn["callback_data"])

        def click(key):
            mock.updates.put({"update_id": next(sequence), "callback_query": {
                "from": OWNER, "id": key, "data": next_button["callback_data"],
                "message": {"message_id": 44, "chat": CHAT, "from": BOT, "date": int(time.time())}}})

        click("next")
        await_result("next Moments page", lambda: len(pages()) == 2)
        assert "post-17999999999999999999" in str(pages()[-1])
        update(45, "/bind " + NEW)
        await_result("rebind away from friend", lambda: bindings() == [(NEW,)])
        click("obsolete")
        await_result("obsolete card", lambda: any(method == "answerCallbackQuery"
                     and body.get("callback_query_id") == "obsolete" for method, body in mock.calls))
        assert len(pages()) == 2 and sum(method == "GetDetail" for method, _ in mock.calls) == 2
        print("PASS Moments pagination, exact uint64 cursor and stale card rejection")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    binary_path = parser.parse_args().binary.resolve(strict=True)
    with tempfile.TemporaryDirectory() as temp, ThreadingHTTPServer((HOST, 0), MockApi) as server:
        with closing(sqlite3.connect(Path(temp) / "mock.db")) as database:
            try:
                run(binary_path, Path(temp), server, database)
            finally:
                server.shutdown()
