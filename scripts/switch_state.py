"""Switch a stopped, checkpointed SQLite storage snapshot. Never edit the input."""
import argparse
import base64
import hashlib
import json
import os
import re
import uuid
from pathlib import Path
import secrets
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
from contextlib import closing, contextmanager

MAIN = "db/wx2tg.db"
WEB = "db/webui-messages.db"
PUPPET = "db/puppet.db"
JOBS = "db/telegram-outbox.db"
RS = "wechat2tg.db"
LEDGER = ".wechat2tg-switch-v1.json"
MODES = ("off", "official_only", "categorized", "unified")
ROUTES = ("bind_group", "chat_topic", "official_account_topic")
LEGACY = (*ROUTES, "chat_forum", "official_account_forum", "message")
MODIFIABLE = ("configuration", "app_settings", "blacklist")


class Refuse(Exception):
    pass


def require(condition, reason):
    if not condition:
        raise Refuse(reason)


def ro(path):
    return sqlite3.connect(path.resolve().as_uri() + "?mode=ro&immutable=1", uri=True)


def exists(db, name, schema="main"):
    return bool(db.execute(f"SELECT 1 FROM {schema}.sqlite_master WHERE type='table' AND name=?", (name,)).fetchone())


def scalar(db, sql, args=()):
    row = db.execute(sql, args).fetchone()
    return row[0] if row else None


def cols(db, table, schema="main"):
    return {row[1].lower() for row in db.execute(f'PRAGMA {schema}.table_info("{table}")')}


def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as f:
        while part := f.read(1024 * 1024):
            h.update(part)
    return h.hexdigest()


def inventory(root):
    result = {}
    for path in root.rglob("*"):
        require(not path.is_symlink() and not getattr(path, "is_junction", lambda: False)(),
                "remove links from the offline copy before switching")
        if path.is_dir():
            continue
        require(path.is_file(), "unexpected non-file in input")
        if path.name.endswith(("-wal", "-journal", "-shm")):
            if not path.name.endswith("-shm"):
                require(path.stat().st_size == 0, "nonempty WAL/journal: checkpoint the stopped source before switching")
            continue
        rel = path.relative_to(root).as_posix()
        result[rel] = digest(path)
    return result


def inactive(files, active):
    if active == "v6":
        return {RS: files[RS]}
    return {k: v for k, v in files.items() if k.startswith("db/") and k.endswith(".db")}


def identity(root, engine):
    with closing(ro(root / (MAIN if engine == "v6" else RS))) as db:
        require(exists(db, "configuration"), "configuration table missing")
        row = db.execute("SELECT chatId,botId,forumTopicsMode FROM configuration ORDER BY id LIMIT 1").fetchone()
        require(row and row[0] > 0 and row[1] > 0, "initialize v6 owner and bot before switching")
        if engine == "rs":
            wx = scalar(db, "SELECT wxid FROM account_session LIMIT 1")
            if not wx:
                wx = scalar(db, "SELECT value FROM app_kv WHERE key='v6-wxid'")
        else:
            require((root/PUPPET).is_file(), "missing puppet.db: cannot verify account")
            with closing(ro(root/PUPPET)) as p:
                wx = scalar(p, "SELECT wxid FROM config LIMIT 1")
        require(wx, "missing WeChat account or logged out; reconcile identities first")
        return hashlib.sha256(json.dumps([row[0], row[1], wx]).encode()).hexdigest(), row[2]


def routes(db, mode):
    """Match the Rust import decision. Never select a destination by row order."""
    candidates = {}
    for table, priority in zip(ROUTES, (1, 3, 2)):
        if not exists(db, table) or mode == "off" and priority > 1:
            continue
        table_rows = db.execute(f"SELECT * FROM {table}")
        fields = [col[0].lower() for col in table_rows.description]
        for record in table_rows:
            r = dict(zip(fields, record))
            key, chat = r["wxid"], r["chatid"]
            if not key or not chat:
                continue
            topic = r.get("threadid")
            if priority > 1:
                if not topic or topic <= 1 or r["status"] != "ready":
                    continue
                if mode == "official_only" and priority == 3 and (
                        r["category"] != "official" or r["type"] or key.endswith("@openim")):
                    continue
            score = 4 if r.get("preferstandalone") else priority
            if key in candidates:
                require(candidates[key][0] != score, "ambiguous v6 route for a contact")
                if candidates[key][0] > score:
                    continue
            candidates[key] = (score, (chat, topic, int(r["isreceive"]), int(r["isforwardothers"])))
    result = {key: pair[1] for key, pair in candidates.items()}
    require(len({d[:2] for d in result.values()}) == len(result), "multiple active recipients share a destination")
    return result


def active_routes(db):
    return {r[0]: tuple(r[1:]) for r in db.execute(
        "SELECT wxid,tg_chat_id,tg_topic_id,enabled,forward_others FROM bindings")}



def seconds(stamp):
    """The v6 wire format needs integer seconds for revoke/reply timestamps."""
    stamp=int(stamp or 0)
    return stamp//1000 if stamp>100_000_000_000 else stamp


@contextmanager
def idle_consumer(root):
    """Hold the shared side of Rust's per-database OS lock while copying."""
    lock=root/(RS+".consumer.lock")
    if not lock.exists():
        yield
        return
    require(lock.is_file() and not lock.is_symlink(), "invalid consumer lock path")
    with lock.open("rb") as stream:
        if os.name=="nt":
            import ctypes
            from ctypes import wintypes
            import msvcrt
            kernel=ctypes.WinDLL("kernel32",use_last_error=True)
            acquire=kernel.LockFileEx
            acquire.argtypes=(wintypes.HANDLE,wintypes.DWORD,wintypes.DWORD,wintypes.DWORD,wintypes.DWORD,wintypes.LPVOID)
            acquire.restype=wintypes.BOOL
            overlapped=ctypes.create_string_buffer(64)
            held=acquire(msvcrt.get_osfhandle(stream.fileno()),1,0,0xffffffff,0xffffffff,overlapped)
            require(held, "stop the SQLite consumer before switching")
        else:
            import fcntl
            try:
                fcntl.flock(stream,fcntl.LOCK_SH|fcntl.LOCK_NB)
            except BlockingIOError as error:
                raise Refuse("stop the SQLite consumer before switching") from error
        yield


def fingerprint(files):
    """An input retry is successful only if the exact previous output is untouched."""
    return hashlib.sha256(json.dumps(sorted((k,v) for k,v in files.items() if k!=LEDGER),
                                     separators=(",",":")).encode()).hexdigest()


def check_messages(root, report):
    if not (root/JOBS).exists():
        return
    with closing(ro(root/JOBS)) as jobs:
        if not {"conversation","remoteid","state"} <= cols(jobs,"outbox"):
            return
        report["legacy_uncertain_messages"]=scalar(jobs, """
            SELECT COUNT(*) FROM (SELECT DISTINCT conversation,remoteId FROM outbox
            WHERE state='unknown' AND remoteId NOT IN ('','0'))""")


def sync_legacy_uncertain(root):
    """Translate unknown outcomes, including old v6 rows missing inbox tracking."""
    with closing(sqlite3.connect(root/RS,uri=True)) as db,db:
        if not (root/JOBS).exists():
            return
        snapshot(db,root/JOBS,"jobs")
        if not {"conversation","remoteid","state"} <= cols(db,"outbox","jobs"):
            return
        db.execute("""UPDATE inbox SET telegramstatus='unknown',telegramtracked=1
            WHERE (wxid,remoteid) IN (SELECT conversation,remoteId FROM jobs.outbox
            WHERE state='unknown' AND remoteId NOT IN ('','0')) AND COALESCE(revokestatus,'none')<>'revoked'
            AND COALESCE(telegramstatus,'none') NOT IN ('synced','excluded')
            AND NOT EXISTS (SELECT 1 FROM rs_outbox o WHERE o.wx_conversation_id=inbox.wxid
                            AND o.wx_msg_id=inbox.remoteid AND o.status IN ('sent','cancelled'))""")


def validate_attachments(root,report):
    """Database rows without cached files may be downloadable from Pad later."""
    with closing(ro(root/(WEB if report["from"]=="v6" else RS))) as db:
        ids={r[0] for r in db.execute("SELECT DISTINCT attachmentid FROM inbox WHERE attachmentid<>''")}
        report["attachments"]=len(ids)
        report["unavailable_attachments"]=sum(
            not safe_id(key) or not (root/"webui-media"/key).is_file() for key in ids)


def safe_id(key):
    return isinstance(key,str) and re.fullmatch(r"[A-Za-z0-9_.-]{1,160}",key) and ".." not in key and key!="."


def validate_export_media(db, root):
    """Build the SQL metadata v6 requires, including old files without sidecars."""
    directory=root/"webui-media"
    db.execute("""CREATE TABLE IF NOT EXISTS media(
                 id TEXT PRIMARY KEY,name TEXT,kind TEXT,mime TEXT,size INTEGER,digest TEXT)""")
    rows=db.execute("""SELECT attachmentId,type,details FROM inbox
                       WHERE attachmentId IS NOT NULL AND attachmentId<>'' ORDER BY id""").fetchall()
    ids={r[0]:(r[1],r[2]) for r in rows}
    ids.update({p.name[:-10]:(None,None) for p in directory.glob("*.meta.json") if p.name[:-10] not in ids})
    for media_id,(msg_kind,details) in ids.items():
        require(safe_id(media_id),"invalid attachment key")
        file=directory/media_id
        if not file.is_file():
            continue
        meta=directory/(media_id+".meta.json")
        values=json.loads(meta.read_text(encoding="utf-8")) if meta.is_file() else {}
        existing=db.execute("SELECT name,kind,mime,size,digest FROM media WHERE id=?",(media_id,)).fetchone()
        size=file.stat().st_size
        checksum=digest(file)
        if existing:
            name,kind,mime,length,old_digest=existing
            require(length in (None,0,size) and old_digest in (None,"",checksum),"attachment size or hash mismatch")
        else:
            name=kind=mime=None
        if not name:
            try:
                info=json.loads(details or "{}")
            except (TypeError,ValueError):
                info={}
            name=values.get("name") or (info.get("title") if isinstance(info,dict) else None)
        with file.open("rb") as handle:
            header=handle.read(16)
        if header.startswith(b"\xff\xd8\xff"):
            inferred=("image","image/jpeg",".jpg")
        elif header.startswith(b"\x89PNG"):
            inferred=("image","image/png",".png")
        elif header.startswith(b"GIF8"):
            inferred=("image","image/gif",".gif")
        elif header.startswith(b"OggS"):
            inferred=("voice" if msg_kind=="voice" else "audio","audio/ogg",".ogg")
        elif header[4:8]==b"ftyp":
            inferred=("video","video/mp4",".mp4")
        else:
            inferred=("file","application/octet-stream",".bin")
        kind=kind or values.get("kind") or inferred[0]
        mime=mime or values.get("mime") or inferred[1]
        name=str(name or f"{kind}-{media_id}{inferred[2]}").replace("\\","/").split("/")[-1]
        if not re.fullmatch(r"[a-f0-9-]{36}",media_id):
            # Old local attachment IDs cannot be addressed by v6. Keep the old bytes
            # and use a deterministic UUID alias in the exported history and cache.
            replacement=str(uuid.uuid5(uuid.NAMESPACE_OID,media_id+":"+checksum))
            dst=directory/replacement
            require(not dst.exists() or digest(dst)==checksum,"attachment alias collision")
            if not dst.exists():
                shutil.copy2(file,dst)
            db.execute("UPDATE inbox SET attachmentId=? WHERE attachmentId=?",(replacement,media_id))
            if exists(db,"transcript_media"):
                db.execute("UPDATE transcript_media SET attachmentId=? WHERE attachmentId=?",(replacement,media_id))
            media_id=replacement
        put(db,"media",{"id":media_id},{"name":name,"kind":kind,"mime":mime,"size":size,"digest":checksum})

def inspect(root, target, override):
    require(root.is_dir() and (root/MAIN).is_file() and (root/WEB).is_file(), "expected v6 storage/db snapshot")
    files = inventory(root)
    previous = "v6" if target == "rs" else "rs"
    state = None
    if LEDGER in files:
        state = json.loads((root/LEDGER).read_text(encoding="utf-8"))
        require(state["version"] == 1 and state["active"] == previous, "wrong source version or repeated direction")
        require(state["inactive"] == inactive(files, previous), "inactive database changed: reconcile divergent writers")
    else:
        require(previous == "v6" and RS not in files,
                "start with an original v6 snapshot; mixed databases without a baseline cannot be auto-merged")
    who, configured = identity(root, previous)
    if state:
        require(state["identity"] == who, "owner, bot or WeChat identity changed")
    mode = override or configured or "off"
    require(mode in MODES, "unsupported forum mode")
    report = {"from": previous, "to": target, "mode": mode, "identity": who[:12],
              "generation": (state or {}).get("generation", 0) + 1}
    with closing(ro(root/MAIN)) as v:
        report["overlapping_routes"] = sum(scalar(v, f"SELECT COUNT(*) FROM bind_group b JOIN {t} t ON t.wxId=b.wxId")
                                           for t in ROUTES[1:] if exists(v,t))
        old = routes(v,mode)
        new = {}
        report["v6_bindings"] = len(old)
        if RS in files:
            with closing(ro(root/RS)) as r:
                require(not scalar(r,"SELECT 1 FROM app_kv WHERE key IN ('wx-signed-out','tg-user-signed-out') AND value='1'"),
                        "signed out identity; reconcile login state before switching")
                require(not any(json.loads(row[0]) for row in r.execute(
                        "SELECT value FROM app_kv WHERE key LIKE 'telegram-inflight-v1:%'")),
                        "pending Telegram updates must be reconciled")
                owner=scalar(r,"SELECT value FROM app_kv WHERE key='account-owner'")
                if owner:
                    with closing(ro(root/PUPPET)) as p:
                        require(owner==scalar(p,"SELECT wxid FROM config LIMIT 1"),"WeChat owner mismatch")
                new = active_routes(r)
                report["rs_bindings"] = len(new)
                report["unresolved_requests"] = scalar(r, "SELECT COUNT(*) FROM send_reservations WHERE response IS NULL")
                report["ambiguous_routes"] = scalar(r, "SELECT COUNT(*) FROM retired_bindings WHERE reason IN ('legacy conflict','ambiguous')")
                require(not report["ambiguous_routes"], "resolve quarantined route conflicts first")
        report["route_changes"] = sum(old.get(k) != new.get(k) for k in old.keys() | new.keys())
        report["blacklist"] = scalar(v, "SELECT COUNT(*) FROM blacklist") if exists(v, "blacklist") else 0
    for engine, file, table, field in (("v6", JOBS, "outbox", "state"), ("rs", RS, "rs_outbox", "status")):
        if file in files:
            with closing(ro(root/file)) as db:
                if exists(db, table):
                    counts = dict(db.execute(f"SELECT {field},COUNT(*) FROM {table} GROUP BY {field}"))
                    # Only enforce active drain on the engine being left; stale inactive `rs_outbox`
                    # rows are cancelled safely during `v6 -> rs` refresh (matching `switch_postgres.sql`).
                    if engine == previous:
                        require(not set(counts).difference({"sent", "failed", "unknown", "cancelled", "skipped"}),
                                "drain in-flight and pending tasks before switching")
                    report[engine+"_jobs"] = counts
    with closing(ro(root/(WEB if previous == "v6" else RS))) as db:
        report["inbox"] = scalar(db, "SELECT COUNT(*) FROM inbox")
        report["cursor"] = scalar(db, "SELECT COALESCE(MAX(id),0) FROM inbox")
        require(not scalar(db, "SELECT EXISTS(SELECT 1 FROM inbox WHERE status='sending' OR revokeStatus='revoking')"),
                "unresolved send/revoke still in progress")
    check_messages(root,report)
    validate_attachments(root,report)
    return report, files, who, old if previous == "v6" else new


def overwrite_projection(db, table, schema, source_table=None):
    # The inactive database is fingerprint-checked, and only the output copy
    # is writable. Mirroring deletions matters for disabled users and tokens.
    source_table = source_table or table
    fields = cols(db, table) & cols(db, source_table, schema)
    require(fields and all(f.replace("_", "").isalnum() for f in fields), "incompatible table columns")
    names = ",".join(f'"{name}"' for name in sorted(fields))
    db.execute(f'DELETE FROM main."{table}"')
    db.execute(f'INSERT INTO main."{table}" ({names}) SELECT {names} FROM {schema}."{source_table}"')


def snapshot(db, path, alias):
    db.execute(f"ATTACH DATABASE ? AS {alias}", (path.resolve().as_uri()+"?mode=ro&immutable=1",))


def clone_table_with_schema(db, src, table):
    """Clone a SQLite table preserving PRIMARY KEY, UNIQUE constraints, and secondary indexes."""
    row = db.execute(
        f"SELECT sql FROM {src}.sqlite_master WHERE type='table' AND name=?",
        (table,),
    ).fetchone()
    db.execute(f'DROP TABLE IF EXISTS main."{table}"')
    if not row or not row[0]:
        return
    ddl = row[0]
    m = re.match(r"^\s*CREATE\s+TABLE\s+(?:IF\s+NOT\s+EXISTS\s+)?(?:\"[^\"]+\"|`[^`]+`|\[[^\]]+\]|[^\s(]+)", ddl, re.IGNORECASE)
    if m:
        ddl = f'CREATE TABLE main."{table}"' + ddl[m.end():]
    db.execute(ddl)
    db.execute(f'INSERT INTO main."{table}" SELECT * FROM {src}."{table}"')
    for (idx_sql,) in db.execute(
        f"SELECT sql FROM {src}.sqlite_master WHERE type='index' AND tbl_name=? AND sql IS NOT NULL",
        (table,),
    ).fetchall():
        im = re.match(
            r"^\s*CREATE\s+(UNIQUE\s+)?INDEX\s+(?:IF\s+NOT\s+EXISTS\s+)?(?:\"([^\"]+)\"|`([^`]+)`|\[([^\]]+)\]|([^\s]+))",
            idx_sql,
            re.IGNORECASE,
        )
        if im:
            uniq = im.group(1) or ""
            idx_name = next(g for g in im.groups()[1:] if g)
            rewritten = f'CREATE {uniq}INDEX IF NOT EXISTS main."{idx_name}"' + idx_sql[im.end():]
            db.execute(rewritten)


def refresh(root, expected):
    """Apply a new v6 generation, keeping Rust-only sessions, receipts and journals."""
    with closing(sqlite3.connect(root/RS, uri=True)) as db, db:
        for key, path in (("v", MAIN), ("w", WEB), ("p", PUPPET)):
            snapshot(db,root/path,key)
        db.execute("BEGIN IMMEDIATE")
        for table in MODIFIABLE:
            if exists(db,table,"v"):
                overwrite_projection(db,table,"v")
        for table in (*LEGACY, "media", "transcript_media", "telegram_recalls"):
            src = "v" if table in LEGACY else "w"
            if exists(db,table,src):
                clone_table_with_schema(db, src, table)
            else:
                db.execute(f'DROP TABLE IF EXISTS main."{table}"')
        if exists(db, "message"):
            db.execute("CREATE INDEX IF NOT EXISTS main.idx_v6_wx ON message(wxMsgId)")
            db.execute("CREATE INDEX IF NOT EXISTS main.idx_v6_tg ON message(chatId,tgBotMsgId)")
        overwrite_projection(db, "inbox", "w")
        for alias,filename,table in (("jobs",JOBS,"outbox"),("packets","db/red-packets.db","red_packets"),
                                     ("transfers_db","db/transfers.db","transfers")):
            if (root/filename).is_file():
                snapshot(db,root/filename,alias)
                if exists(db,table,alias):
                    clone_table_with_schema(db, alias, table)
        if (root/"db/moments.db").is_file():
            snapshot(db,root/"db/moments.db","m")
            for table in ("moments_contacts","moments_daily","moments_posts"):
                if exists(db,table,"m"):
                    clone_table_with_schema(db, "m", table)
            db.execute("""DELETE FROM app_kv WHERE key LIKE 'moments-daily:%' OR key LIKE 'moments:%'
                       OR key LIKE 'moments-imported:%' OR key LIKE 'moments-cursor:%' OR key LIKE 'moments-daily-cursor:%'""")
        # Retire every previously active route that vanished, including explicit
        # v6 deletions. Explicit reactivation by the current source clears its tombstone.
        db.execute("""INSERT OR REPLACE INTO retired_bindings (wxid,tg_chat_id,tg_topic_id,reason)
                      SELECT wxid,tg_chat_id,tg_topic_id,'v6 removed' FROM bindings""")
        db.execute("DELETE FROM bindings")
        db.executemany("DELETE FROM retired_bindings WHERE wxid=?", ((key,) for key in expected))
        if exists(db, "rs_outbox"):
            db.execute("UPDATE rs_outbox SET status='cancelled', updated_at=unixepoch() WHERE status IN ('pending','sending')")
        db.execute(
            "DELETE FROM app_kv WHERE key LIKE 'forum:%' OR key LIKE 'active-topic:%' "
            "OR key='official_forum_chat_id' OR key LIKE 'rp-state:%' OR key LIKE 'prefer-standalone:%'"
        )
        if exists(db, "contact", "p"):
            db.execute("DELETE FROM contacts WHERE NOT EXISTS(SELECT 1 FROM p.contact WHERE userName=contacts.wxid)")
            db.execute("DELETE FROM app_settings WHERE name LIKE 'official-menu:%'")
            db.execute("""INSERT OR REPLACE INTO contacts (wxid,nickname,remark,alias,avatar_url,verify_flag,kind,updated_at)
                SELECT userName,COALESCE(nickName,''),COALESCE(remark,''),COALESCE(alias,''),
                COALESCE(NULLIF(bigHeadImgUrl,''),smallHeadImgUrl,''),verifyFlag,
                CASE WHEN userName LIKE '%@openim' THEN 'enterprise'
                     WHEN verifyFlag IS NULL THEN 'unknown'
                     WHEN (verifyFlag & 8)<>0 THEN 'official'
                     ELSE 'personal' END,unixepoch() FROM p.contact WHERE userName<>'' AND userName NOT LIKE '%@chatroom' AND userName NOT LIKE '%@im.chatroom'""")
            if "officialmenu" in cols(db,"contact","p"):
                db.execute("""INSERT OR REPLACE INTO app_settings SELECT 'official-menu:' || userName,officialMenu
                    FROM p.contact WHERE officialMenu<>''""")
            if "servicetype" in cols(db,"contact","p"):
                db.execute("DELETE FROM app_settings WHERE name LIKE 'official-service-type:%'")
                db.execute("""INSERT OR REPLACE INTO app_settings SELECT 'official-service-type:' || userName,CAST(serviceType AS TEXT)
                    FROM p.contact WHERE userName<>'' AND serviceType IS NOT NULL""")
        if exists(db,"room","p"):
            db.execute("DELETE FROM rooms WHERE NOT EXISTS(SELECT 1 FROM p.room WHERE chatroomId=rooms.chatroom_id)")
            db.execute("DELETE FROM room_members WHERE chatroom_id NOT IN (SELECT chatroom_id FROM rooms)")
            db.execute("""INSERT OR REPLACE INTO rooms (chatroom_id,name,remark,avatar_url,updated_at)
                SELECT chatroomId,COALESCE(nickName,''),COALESCE(remark,''),COALESCE(smallHeadImgUrl,''),unixepoch() FROM p.room""")
            if "memberlist" in cols(db,"room","p"):
                for r_id, raw_ml in db.execute("SELECT chatroomId, memberList FROM p.room WHERE chatroomId<>'' AND memberList IS NOT NULL AND memberList<>''").fetchall():
                    try:
                        parsed_ml = json.loads(raw_ml)
                    except (ValueError, TypeError):
                        continue
                    if not isinstance(parsed_ml, list):
                        continue
                    db.execute("DELETE FROM room_members WHERE chatroom_id=?", (r_id,))
                    for m in parsed_ml:
                        if isinstance(m, str):
                            m_id = m.strip()
                            m_nick = ""
                            m_disp = ""
                        elif isinstance(m, dict):
                            m_id = str(m.get("UserName") or m.get("userName") or m.get("wxid") or m.get("string") or "").strip()
                            m_nick = str(m.get("NickName") or m.get("nickName") or "")
                            m_disp = str(m.get("DisplayName") or m.get("displayName") or "")
                        else:
                            continue
                        if not m_id:
                            continue
                        if not m_nick:
                            m_nick = scalar(db, "SELECT COALESCE(NULLIF(remark,''), nickname, '') FROM contacts WHERE wxid=? LIMIT 1", (m_id,)) or ""
                        db.execute(
                            "INSERT OR REPLACE INTO room_members(chatroom_id,wxid,nickname,display_name) VALUES(?,?,?,?)",
                            (r_id, m_id, m_nick, m_disp),
                        )

def put(db, table, keys, values):
    """Preserve fields outside the compatibility mapping, including v6 notice IDs."""
    columns = cols(db,table)
    require(all(k.lower() in columns for k in keys), "missing v6 key column")
    values = {k:v for k,v in values.items() if k.lower() in columns}
    where = " AND ".join(f'"{k}"=?' for k in keys)
    if scalar(db,f'SELECT 1 FROM "{table}" WHERE {where}', tuple(keys.values())):
        if values:
            assignments = ",".join(f'"{k}"=?' for k in values)
            db.execute(f'UPDATE "{table}" SET {assignments} WHERE {where}', (*values.values(), *keys.values()))
    else:
        values.update(keys)
        names = ",".join(f'"{k}"' for k in values)
        db.execute(f'INSERT INTO "{table}" ({names}) VALUES ({",".join("?" for _ in values)})',
                   tuple(values.values()))


def export_routes(db, expected, mode):
    old = routes(db,mode)
    for wx in old.keys() | {r[0] for r in db.execute("SELECT wxid FROM rs.retired_bindings")}:
        if expected.get(wx,())[:2] != old.get(wx,())[:2] or wx not in expected:
            for table in ROUTES:
                if exists(db,table):
                    db.execute(f'DELETE FROM "{table}" WHERE wxId=?',(wx,))
    for wx, (chat,topic,enabled,forward) in expected.items():
        row=db.execute("SELECT title,is_room,avatar_hash FROM rs.bindings WHERE wxid=?",(wx,)).fetchone()
        title,room,avatar=row
        common={"name":title,"type":room,"isReceive":enabled,"isForwardOthers":forward}
        if not topic:
            prior=db.execute("SELECT name,alias FROM bind_group WHERE wxId=?",(wx,)).fetchone()
            if prior and prior[1]:
                # Rust titles resolve to the alias. Keep the original WeChat name.
                common["name"]=prior[0]
                common["alias"]=title
            require(not scalar(db,"SELECT 1 FROM bind_group WHERE chatId=? AND wxId<>?", (chat,wx)),
                    "inactive standalone destination is owned by another contact")
            pref = scalar(db, "SELECT value FROM rs.app_kv WHERE key=?", ("prefer-standalone:" + wx,))
            if pref == "1" or (mode != "off" and old.get(wx, ())[:2] != (chat, None)):
                common["preferStandalone"]=1
            elif pref == "":
                common["preferStandalone"]=0
            if len(avatar or "") == 16:
                common["avatarDHash"]=avatar
            put(db,"bind_group",{"wxId":wx},{**common,"chatId":chat})
            continue
        require(mode!="off" and topic>1,"v6 mode cannot represent a Rust topic; reconcile /fold or /popout first")
        same=old.get(wx,())[:2] == (chat,topic)
        if same and exists(db,"official_account_topic") and scalar(db,
                "SELECT 1 FROM official_account_topic WHERE wxId=? AND chatId=? AND threadId=?",(wx,chat,topic)):
            put(db,"official_account_topic",{"wxId":wx},common)
            if not exists(db,"chat_topic") or not scalar(db,
                    "SELECT 1 FROM chat_topic WHERE wxId=? AND chatId=? AND threadId=?",(wx,chat,topic)):
                continue
        require(exists(db,"chat_topic") and exists(db,"chat_forum"),"v6 forum tables missing")
        category=scalar(db, "SELECT value FROM rs.app_kv WHERE key=?",("active-topic:"+wx,))
        if not category:
            category=scalar(db,"SELECT category FROM chat_forum WHERE chatId=?",(chat,))
        if not category:
            category=scalar(db,"SELECT SUBSTR(key,7) FROM rs.app_kv WHERE key LIKE 'forum:%' AND value=?",(str(chat),))
        if not category and scalar(db,"SELECT 1 FROM rs.app_kv WHERE key='official_forum_chat_id' AND value=?",(str(chat),)):
            category="official"
        if not category and exists(db,"official_account_forum") and scalar(db,"SELECT 1 FROM official_account_forum WHERE chatId=?",(chat,)):
            category="official"
        if not category and mode in ("unified","official_only"):
            category="unified" if mode=="unified" else "official"
        require(category in ("room","contact","official","unified"), "missing topic category")
        require(mode!="official_only" or category=="official","incompatible official_only topic")
        existing_forum = scalar(db,"SELECT chatId FROM chat_forum WHERE category=?",(category,))
        if existing_forum not in (None, chat):
            # Allow adopting a Rust-rebuilt forum when Rust recorded `forum:{category}` (or `official_forum_chat_id`) = chat
            # and no active Rust binding still targets the old deleted forum chatId.
            rs_forum = scalar(db,"SELECT value FROM rs.app_kv WHERE key=?",("forum:"+category,))
            rs_oa_forum = scalar(db,"SELECT value FROM rs.app_kv WHERE key='official_forum_chat_id'") if category=="official" else None
            old_in_use = scalar(db,"SELECT 1 FROM rs.bindings WHERE tg_chat_id=?",(existing_forum,))
            require((rs_forum == str(chat) or rs_oa_forum == str(chat)) and not old_in_use,
                    "v6 forum category already belongs to another destination")
        put(db,"chat_forum",{"category":category},{"chatId":chat,"creationStatus":"ready"})
        if category == "official" and exists(db,"official_account_forum"):
            oa_cols = cols(db,"official_account_forum")
            oa_vals = {"chatId": chat}
            if "creationstatus" in oa_cols:
                oa_vals["creationStatus"] = "ready"
            if "id" in oa_cols:
                put(db,"official_account_forum",{"id":1},oa_vals)
            else:
                db.execute("DELETE FROM official_account_forum")
                put(db,"official_account_forum",{"chatId":chat},oa_vals)
        if not same:
            common.update(randomId=str(secrets.randbelow(2**63-1)+1))
            if old.get(wx) and not old[wx][1]:
                common["migratedFromChatId"]=old[wx][0]
        put(db,"chat_topic",{"wxId":wx},{**common,"chatId":chat,"threadId":topic,"category":category,"status":"ready"})
    require(routes(db,mode)==expected,"v6 routing parity check failed")


def export_moments(root):
    target_db=root/"db/moments.db"
    if not target_db.is_file():
        with closing(ro(root/RS)) as db:
            if not scalar(db,"SELECT 1 FROM app_kv WHERE key LIKE 'moments:%' OR key LIKE 'moments-daily:%'"):
                return
        with closing(sqlite3.connect(target_db)) as db,db:
            db.executescript("""
                CREATE TABLE moments_contacts(scope TEXT NOT NULL,target TEXT NOT NULL,name TEXT NOT NULL,enabled INTEGER NOT NULL,PRIMARY KEY(scope,target));
                CREATE TABLE moments_posts(scope TEXT NOT NULL,target TEXT NOT NULL,id TEXT NOT NULL,published INTEGER NOT NULL,post TEXT NOT NULL,images TEXT NOT NULL,bytes INTEGER NOT NULL DEFAULT 0,PRIMARY KEY(scope,target,id));
                CREATE TABLE moments_daily(scope TEXT NOT NULL,target TEXT NOT NULL,last_attempt INTEGER NOT NULL,PRIMARY KEY(scope,target));
            """)
    with closing(ro(root/RS)) as src, closing(sqlite3.connect(target_db)) as dst,dst:
        require(exists(dst,"moments_contacts") and exists(dst,"moments_posts"),"unexpected v6 Moments schema")
        account=scalar(src,"SELECT value FROM app_kv WHERE key='account-owner'") or scalar(src,"SELECT value FROM app_kv WHERE key='v6-wxid'")
        owner=scalar(src,"SELECT chatId FROM configuration ORDER BY id LIMIT 1")
        scope=json.dumps([owner,account],ensure_ascii=False,separators=(",",":"))
        for key,raw in src.execute("SELECT key,value FROM app_kv WHERE key LIKE 'moments:%' OR key LIKE 'moments-daily:%'"):
            kind,account_id,target=key.split(":",2)
            if account_id!=account:
                continue
            name=scalar(src,"SELECT nickname FROM contacts WHERE wxid=?",(target,)) or target
            dst.execute("INSERT OR IGNORE INTO moments_contacts(scope,target,name,enabled) VALUES (?,?,?,0)",(scope,target,name))
            if kind=="moments-daily":
                dst.execute("UPDATE moments_contacts SET enabled=? WHERE scope=? AND target=?",(int(raw=="true"),scope,target))
                continue
            folder=root/"moments"/hashlib.sha256(f"{account}:{target}".encode()).hexdigest()
            for mid,post in json.loads(raw).items():
                require(mid.isdigit(),"invalid moments ID")
                photos=post.get("photos",[])
                images=[base64.b64encode(file.read_bytes()).decode("ascii")
                        for index in range(len(photos)) if (file:=folder/f"{mid}-{index}.jpg").is_file()]
                record=json.dumps({"post":{**post,"id":mid,"target":target,"name":name,"photos":[],"otherMedia":False},
                                   "expectedPhotos":len(photos)},ensure_ascii=False)
                data=json.dumps(images)
                dst.execute("""INSERT OR IGNORE INTO moments_posts(scope,target,id,published,post,images,bytes)
                    VALUES(?,?,?,?,?,?,?)""",(scope,target,mid,int(post["time"]),record,data,len(data)+len(record.encode())))



def export_directory(root):
    """Preserve v6-only columns. Never replace complete SDK records for a name change."""
    with closing(sqlite3.connect(root/PUPPET,uri=True)) as db,db:
        snapshot(db,root/RS,"rs")
        db.execute("BEGIN IMMEDIATE")
        if exists(db,"contact"):
            for wx,nick,remark,alias,url,flag in db.execute(
                    "SELECT wxid,nickname,remark,alias,avatar_url,verify_flag FROM rs.contacts WHERE wxid<>''"):
                if wx.endswith("@chatroom") or wx.endswith("@im.chatroom"):
                    continue
                fields={"remark":remark}
                if nick:
                    fields["nickName"]=nick
                if alias:
                    fields["alias"]=alias
                if flag is not None:
                    fields["verifyFlag"]=flag
                if url and not scalar(db,"SELECT bigHeadImgUrl FROM contact WHERE userName=?",(wx,)):
                    fields["bigHeadImgUrl"]=url
                menu=scalar(db,"SELECT value FROM rs.app_settings WHERE name=?",("official-menu:"+wx,))
                if menu:
                    fields["officialMenu"]=menu
                svc=scalar(db,"SELECT value FROM rs.app_settings WHERE name=?",("official-service-type:"+wx,))
                if svc and svc.lstrip("-").isdigit():
                    fields["serviceType"]=int(svc)
                put(db,"contact",{"userName":wx},fields)
        if exists(db,"room"):
            for room,name,remark,url in db.execute("SELECT chatroom_id,name,remark,avatar_url FROM rs.rooms"):
                fields={"remark":remark}
                if name:
                    fields["nickName"]=name
                if url:
                    fields["smallHeadImgUrl"]=url
                members=db.execute("SELECT wxid FROM rs.room_members WHERE chatroom_id=?",(room,)).fetchall()
                if members:
                    fields["memberList"]=json.dumps(
                        [m_id for (m_id,) in members if m_id],
                        ensure_ascii=False,
                    )
                put(db,"room",{"chatroomId":room},fields)


def export_receipts(db):
    """Restore v6 references with the original wire type and content when available."""
    for mid,wx,sender,cid,chat,thread,tid,ts in db.execute("""SELECT wx_msg_id,wx_conversation_id,
            wx_sender_id,wx_client_msg_id,tg_chat_id,tg_topic_id,tg_message_id,created_at
            FROM rs.message_links WHERE tg_message_id>0 AND wx_msg_id NOT IN ('','0')"""):
        found=db.execute("SELECT conversationWxId,wxMsgId,threadId FROM message WHERE chatId=? AND tgBotMsgId=?",
                         (chat,tid)).fetchall()
        if found:
            require(all(row==(wx,mid,thread) for row in found),"conflicting v6 Telegram receipt")
            continue
        row=db.execute("""SELECT body,sendername,type,source,timestamp FROM rs.inbox
                           WHERE wxid=? AND remoteid=?""",(wx,mid)).fetchone()
        body,name,kind,source,stamp=row or ("","","text",None,None)
        try:
            data=json.loads(source or "{}")
        except (ValueError,TypeError):
            data={}
        if not isinstance(data,dict):
            data={}
        raw=data.get("Content") or data.get("xml") or body
        if isinstance(raw,dict):
            raw=raw.get("string") or body
        code=data.get("MsgType") or {"text":1,"image":3,"voice":34,"video":43,
                    "emoji":47,"location":48,"contact":42,"file":49,"link":49}.get(kind,1)
        put(db,"message",{"chatId":chat,"tgBotMsgId":tid},
            {"conversationWxId":wx,"wxMsgId":mid,"wxSenderId":sender,"msgId":str(cid) if cid else None,
             "threadId":thread,"createTime":seconds(stamp or ts),"type":int(kind not in ("text","system")),
             "content":body,"sender":name or sender,"toWxid":data.get("ToUserName") if isinstance(
                 data.get("ToUserName"),str) else None,"source_type":str(code),"source_text":str(raw)})


def export_revoke_info(db):
    """v6 reads native receipt fields from source JSON. Rust also stores them in details."""
    db.execute("""UPDATE inbox SET timestamp=CAST(timestamp/1000 AS INTEGER)
        WHERE timestamp>100000000000""")
    rows=db.execute("""SELECT i.id,i.timestamp,i.source,i.details,l.wx_client_msg_id
        FROM inbox i LEFT JOIN rs.message_links l ON i.wxid=l.wx_conversation_id AND i.remoteid=l.wx_msg_id
        WHERE i.direction='outgoing' AND i.status='submitted' AND i.remoteId NOT IN ('','0')""")
    for ident,stamp,source,details,cid in rows:
        try:
            receipt=json.loads(details or "{}")
        except (TypeError,ValueError):
            receipt={}
        try:
            origin=json.loads(source or "{}")
        except (TypeError,ValueError):
            origin={"origin":source}
        if not isinstance(origin,dict):
            origin={"origin":origin}
        if not isinstance(receipt,dict):
            receipt={}
        native=origin.get("ClientMsgId") or origin.get("MsgId") or receipt.get("clientMsgId") or cid
        if not native or not str(native).isdigit() or int(native)<=0:
            continue
        origin["ClientMsgId"]=str(native)
        origin["CreateTime"]=seconds(origin.get("CreateTime") or receipt.get("createTime") or stamp)
        db.execute("UPDATE inbox SET source=? WHERE id=?",(json.dumps(origin,ensure_ascii=False),ident))

def export_stickers(root):
    with closing(ro(root/RS)) as src:
        rows = src.execute("SELECT key, value FROM app_kv WHERE key LIKE 'stickers:%'").fetchall()
        if not rows:
            return
        bot_id = scalar(src, "SELECT botId FROM configuration ORDER BY id LIMIT 1") or 0
        owner_id = scalar(src, "SELECT chatId FROM configuration ORDER BY id LIMIT 1") or 0
    if bot_id <= 0 or owner_id <= 0:
        return
    target = root / "telegram-sticker-collection.json"
    existing = {}
    if target.is_file():
        try:
            existing = json.loads(target.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            existing = {}
    if not isinstance(existing, dict):
        existing = {}
    items = existing.get("items")
    if not isinstance(items, dict):
        items = {}
        existing["items"] = items
    existing.setdefault("version", 1)
    prefix = f"{bot_id}:{owner_id}:"
    changed = False
    for key, raw in rows:
        try:
            payload = json.loads(raw)
        except (ValueError, TypeError):
            continue
        entries = payload.get("items") if isinstance(payload, dict) else None
        if not isinstance(entries, dict):
            continue
        set_name = payload.get("set_name") or payload.get("setName") or ""
        for digest, item in entries.items():
            full_key = digest if ":" in digest else prefix + digest
            if full_key not in items and isinstance(item, dict):
                items[full_key] = {
                    "status": item.get("status") or "added",
                    "setName": item.get("set_name") or item.get("setName") or set_name,
                    "addedAt": item.get("added_at") or item.get("addedAt") or int(time.time() * 1000),
                }
                changed = True
    if changed:
        target.write_text(json.dumps(existing, ensure_ascii=False, indent=2), encoding="utf-8")


def export_red_packets(root):
    entries = {}
    with closing(ro(root/RS)) as src:
        account = scalar(src, "SELECT value FROM app_kv WHERE key='account-owner'") or scalar(src, "SELECT value FROM app_kv WHERE key='v6-wxid'") or ""
        owner_id = 0
        if exists(src, "configuration"):
            cfg_owner = scalar(src, 'SELECT "chatId" FROM configuration ORDER BY id ASC LIMIT 1')
            if cfg_owner:
                try:
                    owner_id = int(cfg_owner)
                except (ValueError, TypeError):
                    owner_id = 0
        if exists(src, "red_packets"):
            rp_src_cols = cols(src, "red_packets")
            if {"key", "account", "state"}.issubset(rp_src_cols):
                for r in src.execute(
                    'SELECT key, token, account, owner, conversation, "remoteId", state, amount, reason, "updatedAt" FROM red_packets'
                ).fetchall():
                    st = str(r[6] or "").strip()
                    if st == "opened":
                        st = "received"
                    elif st == "opening":
                        st = "unknown"
                    if st not in ("received", "unavailable", "unknown"):
                        continue
                    entries[str(r[0])] = {
                        "key": str(r[0]),
                        "token": str(r[1] or r[0][:32]),
                        "account": str(r[2] or account),
                        "owner": int(r[3] or owner_id or 0),
                        "conversation": str(r[4] or ""),
                        "remoteId": str(r[5] or ""),
                        "state": st,
                        "amount": r[7],
                        "reason": r[8],
                        "updatedAt": int(r[9] or int(time.time() * 1000)),
                    }
        for key, raw in src.execute("SELECT key, value FROM app_kv WHERE key LIKE 'rp-state:%'").fetchall():
            parts = key.split(":")
            send_id = parts[-1].strip() if parts else ""
            if not send_id:
                continue
            try:
                data = json.loads(raw)
            except (ValueError, TypeError):
                continue
            if not isinstance(data, dict):
                continue
            st = str(data.get("state") or data.get("status") or "").strip()
            if st == "opened":
                st = "received"
            elif st == "opening":
                st = "unknown"
            if st not in ("received", "unavailable", "unknown"):
                continue
            acc = str(data.get("account") or (parts[1] if len(parts) >= 3 else "") or account).strip()
            if not acc:
                continue
            v6_key = hashlib.sha256(
                json.dumps([acc, send_id], separators=(",", ":")).encode("utf-8")
            ).hexdigest()
            amt = data.get("amountFen")
            if amt is None:
                amt = data.get("amount")
            reason = data.get("reason")
            updated_at = int(data.get("updatedAt") or int(time.time() * 1000))
            prev = entries.get(v6_key, {})
            merged_state = "received" if prev.get("state") == "received" else st
            entries[v6_key] = {
                "key": v6_key,
                "token": prev.get("token") or v6_key[:32],
                "account": acc,
                "owner": int(prev.get("owner") or owner_id or 0),
                "conversation": str(data.get("conversation") or prev.get("conversation") or ""),
                "remoteId": str(data.get("remoteId") or prev.get("remoteId") or ""),
                "state": merged_state,
                "amount": amt if amt is not None else prev.get("amount"),
                "reason": reason if reason is not None else prev.get("reason"),
                "updatedAt": max(updated_at, int(prev.get("updatedAt") or 0)),
            }
    if not entries:
        return
    target_db = root / "db/red-packets.db"
    target_db.parent.mkdir(parents=True, exist_ok=True)
    with closing(sqlite3.connect(target_db)) as dst, dst:
        dst.execute("""CREATE TABLE IF NOT EXISTS red_packets (
            key TEXT PRIMARY KEY, token TEXT NOT NULL UNIQUE, account TEXT NOT NULL, owner INTEGER NOT NULL,
            conversation TEXT NOT NULL, remoteId TEXT NOT NULL, xml TEXT, state TEXT NOT NULL,
            amount INTEGER, reason TEXT, chatId INTEGER, threadId INTEGER, updatedAt INTEGER NOT NULL)""")
        rp_cols = cols(dst, "red_packets")
        has_key_schema = {"key", "state"}.issubset(rp_cols)
        if not has_key_schema:
            return
        for item in entries.values():
            dst.execute(
                """INSERT INTO red_packets
                   (key, token, account, owner, conversation, remoteId, xml, state, amount, reason, updatedAt)
                   VALUES (?, ?, ?, ?, ?, ?, NULL, ?, ?, ?, ?)
                   ON CONFLICT(key) DO UPDATE SET
                       state = excluded.state,
                       amount = COALESCE(excluded.amount, red_packets.amount),
                       reason = COALESCE(excluded.reason, red_packets.reason),
                       xml = NULL,
                       updatedAt = excluded.updatedAt
                   WHERE red_packets.state NOT IN ('received')""",
                (
                    item["key"],
                    item["token"],
                    item["account"],
                    item["owner"],
                    item["conversation"],
                    item["remoteId"],
                    item["state"],
                    item["amount"],
                    item["reason"],
                    item["updatedAt"],
                ),
            )


def export(root, expected, mode):
    export_directory(root)
    export_moments(root)
    export_stickers(root)
    export_red_packets(root)
    with closing(sqlite3.connect(root/MAIN,uri=True)) as db,db:
        snapshot(db,root/RS,"rs")
        db.execute("BEGIN IMMEDIATE")
        for table in MODIFIABLE:
            if exists(db,table) and exists(db,table,"rs"):
                overwrite_projection(db,table,"rs")
        export_routes(db,expected,mode)
        if exists(db,"message"):
            export_receipts(db)
        else:
            require(not scalar(db,"SELECT 1 FROM rs.message_links WHERE tg_message_id>0"),"missing v6 message table")
    with closing(sqlite3.connect(root/WEB,uri=True)) as db,db:
        snapshot(db,root/RS,"rs")
        db.execute("BEGIN IMMEDIATE")
        overwrite_projection(db,"inbox","rs")
        db.execute("""UPDATE inbox SET telegramStatus=CASE telegramStatus
                      WHEN 'pending' THEN 'unknown' WHEN 'queued' THEN 'unknown' WHEN 'syncing' THEN 'unknown'
                      WHEN 'skipped' THEN 'unverified' ELSE telegramStatus END,
                      status=CASE WHEN status='sent' THEN 'submitted' ELSE status END""")
        export_revoke_info(db)
        for table in ("media","transcript_media","telegram_recalls"):
            if exists(db,table) and exists(db,table,"rs"):
                overwrite_projection(db,table,"rs")
        validate_export_media(db,root)


def switch(storage, target, output=None, mode=None, helper=None):
    source=Path(storage).resolve()
    with idle_consumer(source):
        return _switch(source,target,output,mode,helper)


def _switch(source,target,output,mode,helper):
    report,files,who,expected=inspect(source,target,mode)
    if output is None:
        return report
    destination=Path(output).resolve()
    if destination.is_dir() and (destination/LEDGER).is_file():
        state=json.loads((destination/LEDGER).read_text(encoding="utf-8"))
        require(state.get("source")==fingerprint(files) and state["active"]==target
                and state["generation"]==report["generation"] and state.get("mode")==report["mode"]
                and state.get("published")==fingerprint(inventory(destination)),
                "output diverged; choose a fresh output directory")
        return {**report, "published":True,"unchanged":True}
    require(not destination.exists() and source not in destination.parents and destination.parent.is_dir(),
            "use an unused sibling output directory")
    if target=="rs":
        helper=shutil.which(str(helper or "prepare-state"))
        require(helper,"install prepare-state or pass --prepare-state PATH")
        helper=str(Path(helper).resolve())
    with tempfile.TemporaryDirectory(prefix=".rs-state-",dir=destination.parent) as stage:
        dst=Path(stage)/"storage"
        shutil.copytree(source,dst,ignore=shutil.ignore_patterns("*-wal","*-journal","*-shm"),symlinks=True)
        require(inventory(dst)==files,"copy verification failed")
        (dst/".rs-switch-staging").touch()
        if target=="rs":
            env={k:v for k,v in os.environ.items() if k.upper() in ("SYSTEMROOT","PATH","TEMP","TMP","HOME","USERPROFILE")}
            if RS not in files:
                env["V6_SQLITE_DIR"]=str(dst/"db")
            else:
                refresh(dst,expected)
            subprocess.run([helper,report["mode"]],cwd=dst,env=env,check=True,timeout=600,
                           stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
            sync_legacy_uncertain(dst)
            with closing(ro(dst/RS)) as db:
                require(active_routes(db)==expected,"Rust active route validation failed")
        else:
            export(dst,expected,report["mode"])
        (dst/".rs-switch-staging").unlink()
        # Remove any stale `.engine-state.json` copied from an auto-handoff directory so target engine honors `.wechat2tg-switch-v1.json`.
        engine_state_path = dst/".engine-state.json"
        if engine_state_path.exists():
            engine_state_path.unlink()
        require(identity(dst,target)[0]==who, "output identity mismatch")
        with closing(ro(dst/(RS if target=="rs" else WEB))) as db:
            count,cursor=db.execute("SELECT COUNT(*),COALESCE(MAX(id),0) FROM inbox").fetchone()
            require((count,cursor)==(report["inbox"],report["cursor"]),"history totals changed")
        for path in [MAIN,WEB,RS]:
            with closing(ro(dst/path)) as db:
                require(scalar(db,"PRAGMA quick_check")=="ok","output database failed quick_check")
        current=inventory(dst)
        manifest={"mode":report["mode"],"published":fingerprint(current),"source":fingerprint(files),"version":1,"active":target,"identity":who,"generation":report["generation"],
                  "inactive":inactive(current,target)}
        (dst/LEDGER).write_text(json.dumps(manifest,sort_keys=True),encoding="utf-8")
        require(inventory(source)==files,"source changed while switching")
        require(not destination.exists(),"target appeared while switching")
        dst.rename(destination)
    report["published"]=True
    return report


def rehearse(storage, target, mode, helper):
    """Exercise both directions in a disposable directory, with no consumers."""
    with tempfile.TemporaryDirectory(prefix="rs-rehearsal-") as tmp:
        first=Path(tmp)/"first"
        second=Path(tmp)/"second"
        forward=switch(storage,target,first,mode,helper)
        reverse=switch(first,"v6" if target=="rs" else "rs",second,mode,helper)
        require(forward["identity"]==reverse["identity"] and forward["inbox"]==reverse["inbox"],
                "roundtrip verification failed")
        return {"rehearsed":True,"forward":forward,"reverse":reverse}


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--storage",required=True)
    parser.add_argument("--to",choices=("v6","rs"),required=True)
    operation=parser.add_mutually_exclusive_group()
    operation.add_argument("--rehearse",action="store_true",help="test both directions with no published output")
    operation.add_argument("--output",help="fresh sibling storage directory; omit for a read-only preview")
    parser.add_argument("--mode",choices=MODES,help="effective mode when overridden outside the database")
    parser.add_argument("--prepare-state",help="path to the matching Rust prepare-state binary")
    args=parser.parse_args()
    try:
        report=(rehearse(args.storage,args.to,args.mode,args.prepare_state) if args.rehearse
                else switch(args.storage,args.to,args.output,args.mode,args.prepare_state))
        print(json.dumps(report,sort_keys=True))
    except Refuse as err:
        sys.exit(f"Stopped: {err}")
    except (OSError,sqlite3.Error,subprocess.SubprocessError,ValueError,KeyError,TypeError) as err:
        sys.exit(f"Stopped: {type(err).__name__}. Check source integrity and matching schema versions.")


if __name__ == "__main__":
    main()
