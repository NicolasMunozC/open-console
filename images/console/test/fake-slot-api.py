#!/usr/bin/env python3
# Test-only fake slot API (T6d): HTTP/1.1 + JSON over a Unix socket plus a
# WebSocket /events stream, mirroring the slot wire contract used by
# crates/oc-launcher. Controlled by the test script over a second Unix socket
# (not mounted into the console). Never used by product code.
import argparse
import base64
import hashlib
import json
import os
import signal
import socket
import struct
import sys
import threading
import time
import zlib

WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"

games = [
    {"source": "steam", "id": "100", "name": "Sendero de Faroles", "fully_installed": True},
    {"source": "steam", "id": "200", "name": "Islas de Papel", "fully_installed": True},
    {"source": "steam", "id": "300", "name": "Carrera Nocturna", "fully_installed": True},
    {"source": "manual", "id": "local-1", "name": "Taller de Faroles", "fully_installed": True},
]

details = {
    "steam:100": {
        "source": "steam", "id": "100", "name": "Sendero de Faroles", "fully_installed": True,
        "description": "Acompaña a una guardabosques que enciende faroles por un sendero de montaña.",
        "genres": ["Aventura", "Construcción"], "developer": "Estudio Farol",
        "images": {"cover": "/games/steam/100/images/cover", "wide": "/games/steam/100/images/wide",
                   "logo": "/games/steam/100/images/logo"},
    },
    "steam:200": {
        "source": "steam", "id": "200", "name": "Islas de Papel", "fully_installed": True,
        "description": "Pliega, recorta y despliega islas para cruzar el archipiélago.",
        "genres": ["Puzle"], "developer": "Taller Papel",
        "images": {"cover": "/games/steam/200/images/cover",
                   "wide": "/games/steam/200/images/wide"},
    },
    # Name-only game: detail route is absent (404) on purpose.
    # manual:local-1 claims an image that the server answers 404 for on purpose.
    "manual:local-1": {
        "source": "manual", "id": "local-1", "name": "Taller de Faroles", "fully_installed": True,
        "description": "Un juego añadido a mano, fuera de cualquier tienda.",
        "genres": ["Casual"], "developer": "Vecindario",
        "images": {"cover": "/games/manual/local-1/images/cover"},
    },
}


def make_png(w, h, top, bottom, accent=None):
    rows = []
    for y in range(h):
        t = y / max(1, h - 1)
        r = int(top[0] * (1 - t) + bottom[0] * t)
        g = int(top[1] * (1 - t) + bottom[1] * t)
        b = int(top[2] * (1 - t) + bottom[2] * t)
        row = bytearray([0])
        for x in range(w):
            rr, gg, bb = r, g, b
            if accent is not None:
                dx = (x - w * 0.5) / (w * 0.5)
                dy = (y - h * 0.45) / (h * 0.45)
                if dx * dx + dy * dy < 0.12:
                    rr, gg, bb = accent
            row += bytes((rr, gg, bb))
        rows.append(bytes(row))

    def chunk(tag, data):
        return (struct.pack(">I", len(data)) + tag + data
                + struct.pack(">I", zlib.crc32(tag + data) & 0xffffffff))

    raw = b"".join(rows)
    return (b"\x89PNG\r\n\x1a\n"
            + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(raw, 6))
            + chunk(b"IEND", b""))


images = {
    "steam:100:cover": (make_png(300, 450, (23, 48, 42), (47, 90, 74), (244, 184, 96)), "image/png", '"c100"'),
    "steam:100:wide": (make_png(960, 540, (16, 32, 28), (53, 72, 54), (240, 194, 106)), "image/png", '"w100"'),
    "steam:100:logo": (make_png(480, 160, (18, 28, 24), (32, 48, 40), (255, 233, 194)), "image/png", '"l100"'),
    "steam:200:cover": (make_png(300, 450, (44, 42, 74), (73, 64, 120), (242, 163, 107)), "image/png", '"c200"'),
    "steam:200:wide": (make_png(960, 540, (28, 38, 56), (58, 42, 34), (244, 184, 96)), "image/png", '"w200"'),
}

lock = threading.RLock()
state = {
    "console_name": "Sala de prueba",
    "profiles": [
        {"id": "a", "name": "Ana", "state": "free"},
        {"id": "b", "name": "Bea", "state": "free"},
        {"id": "c", "name": "Ciro", "state": "in_use", "console_name": "TV comedor",
         "message": "en uso en TV comedor"},
        {"id": "d", "name": "Dani", "state": "conflict"},
    ],
    "session": {"state": "idle"},
}
config = {
    "pick_delay": 0.0,
    "launch_delay": 0.0,
    "running_delay": 1.5,
    "close_delay": 0.8,
    "close_report_delay": 0.0,
    "fail_close": False,
    "fail_profile": None,
}
request_log = []
seq = 0
ws_clients = []
listener = None
listener_thread = None
server_stop = False
api_path = None


def snapshot():
    with lock:
        return {
            "ready": True,
            "console_name": state["console_name"],
            "profiles": [dict(p) for p in state["profiles"]],
            "session": json.loads(json.dumps(state["session"])),
        }


def next_seq():
    global seq
    with lock:
        seq += 1
        return seq


def ws_frame(text):
    payload = text.encode()
    n = len(payload)
    if n < 126:
        head = bytes([0x81, n])
    elif n < 65536:
        head = bytes([0x81, 126]) + struct.pack(">H", n)
    else:
        head = bytes([0x81, 127]) + struct.pack(">Q", n)
    return head + payload


def emit_snapshot():
    frame = {"type": "snapshot", "seq": next_seq(), "snapshot": snapshot()}
    raw = ws_frame(json.dumps(frame))
    with lock:
        clients = list(ws_clients)
    dead = []
    for c in clients:
        try:
            c.sendall(raw)
        except OSError:
            dead.append(c)
    if dead:
        with lock:
            for c in dead:
                if c in ws_clients:
                    ws_clients.remove(c)
        for c in dead:
            try:
                c.close()
            except OSError:
                pass
    return frame


def emit_ended(source, gid, reason):
    frame = {"type": "game_ended", "seq": next_seq(), "source": source, "id": gid,
             "reason": reason}
    raw = ws_frame(json.dumps(frame))
    with lock:
        clients = list(ws_clients)
    dead = []
    for c in clients:
        try:
            c.sendall(raw)
        except OSError:
            dead.append(c)
    for c in dead:
        with lock:
            if c in ws_clients:
                ws_clients.remove(c)
        try:
            c.close()
        except OSError:
            pass


def find_profile(pid):
    for p in state["profiles"]:
        if p["id"] == pid:
            return p
    return None


def game_name(source, gid):
    for g in games:
        if g["source"] == source and g["id"] == gid:
            return g["name"]
    return None


def schedule_running(source, gid):
    def run():
        delay = config.get("running_delay", 0.0)
        if delay is None or delay < 0:
            return
        time.sleep(delay)
        with lock:
            game = state["session"].get("game")
            if game and game["source"] == source and game["id"] == gid and game["state"] == "opening":
                game["state"] = "running"
                changed = True
            else:
                changed = False
        if changed:
            emit_snapshot()
    threading.Thread(target=run, daemon=True).start()


def read_http(conn):
    conn.settimeout(5)
    data = b""
    while b"\r\n\r\n" not in data:
        chunk = conn.recv(4096)
        if not chunk:
            break
        data += chunk
        if len(data) > 65536:
            break
    if b"\r\n\r\n" not in data:
        return None, None, b"", b""
    head, _, rest = data.partition(b"\r\n\r\n")
    lines = head.split(b"\r\n")
    parts = lines[0].decode("latin1").split()
    if len(parts) < 2:
        return None, None, head, rest
    method, path = parts[0], parts[1]
    headers = {}
    for line in lines[1:]:
        if b":" in line:
            k, v = line.split(b":", 1)
            headers[k.decode("latin1").strip().lower()] = v.decode("latin1").strip()
    length = int(headers.get("content-length", "0") or 0)
    body = rest
    while len(body) < length:
        chunk = conn.recv(4096)
        if not chunk:
            break
        body += chunk
    return method, path, headers, body[:length]


def http_json(conn, status, value, extra=None):
    body = json.dumps(value).encode()
    reason = {200: "OK", 304: "Not Modified", 404: "Not Found", 405: "Method Not Allowed",
              409: "Conflict", 500: "Internal Server Error"}.get(status, "OK")
    head = f"HTTP/1.1 {status} {reason}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {len(body)}\r\n"
    for k, v in (extra or {}).items():
        head += f"{k}: {v}\r\n"
    try:
        conn.sendall((head + "\r\n").encode() + body)
    except OSError:
        pass


def http_bytes(conn, status, ctype, body, extra=None):
    reason = {200: "OK", 304: "Not Modified", 404: "Not Found"}.get(status, "OK")
    head = f"HTTP/1.1 {status} {reason}\r\nConnection: close\r\nContent-Type: {ctype}\r\nContent-Length: {len(body)}\r\n"
    for k, v in (extra or {}).items():
        head += f"{k}: {v}\r\n"
    try:
        conn.sendall((head + "\r\n").encode() + (b"" if status == 304 else body))
    except OSError:
        pass


def error(conn, status, code, message):
    http_json(conn, status, {"error": {"code": code, "message": message}})


def handle_ws(conn, headers, rest):
    key = headers.get("sec-websocket-key", "")
    accept = base64.b64encode(hashlib.sha1((key + WS_GUID).encode()).digest()).decode()
    resp = ("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
            f"Sec-WebSocket-Accept: {accept}\r\n\r\n")
    try:
        conn.sendall(resp.encode())
    except OSError:
        return
    with lock:
        ws_clients.append(conn)
    frame = {"type": "snapshot", "seq": next_seq(), "snapshot": snapshot()}
    try:
        conn.sendall(ws_frame(json.dumps(frame)))
    except OSError:
        with lock:
            if conn in ws_clients:
                ws_clients.remove(conn)
        return
    conn.settimeout(1.0)
    try:
        while not server_stop:
            try:
                data = conn.recv(4096)
            except socket.timeout:
                continue
            except OSError:
                break
            if not data:
                break
    finally:
        with lock:
            if conn in ws_clients:
                ws_clients.remove(conn)
        try:
            conn.close()
        except OSError:
            pass


def handle_conn(conn):
    try:
        method, path, headers, body = read_http(conn)
        if method is None:
            return
        if path.split("?")[0] == "/events" and headers.get("upgrade", "").lower() == "websocket":
            handle_ws(conn, headers, body)
            return
        clean = path.split("?")[0]
        with lock:
            request_log.append({"method": method, "path": clean, "body": body.decode("utf-8", "replace")})
        parts = [p for p in clean.split("/") if p]
        if method == "GET" and clean == "/games":
            http_json(conn, 200, {"games": games})
            return
        if method == "GET" and len(parts) == 3 and parts[0] == "games":
            key = f"{parts[1]}:{parts[2]}"
            d = details.get(key)
            if d is None:
                error(conn, 404, "game_not_found", "game not found")
            else:
                http_json(conn, 200, d)
            return
        if method == "GET" and len(parts) == 5 and parts[0] == "games" and parts[3] == "images":
            source, gid, kind = parts[1], parts[2], parts[4]
            known = any(g["source"] == source and g["id"] == gid for g in games)
            img = images.get(f"{source}:{gid}:{kind}")
            if not known or kind not in ("cover", "wide", "logo") or img is None:
                error(conn, 404, "image_not_found", "image not found")
                return
            data, ctype, etag = img
            if headers.get("if-none-match") == etag:
                http_bytes(conn, 304, ctype, b"", {"ETag": etag})
            else:
                http_bytes(conn, 200, ctype, data, {"ETag": etag, "Cache-Control": "no-cache"})
            return
        if method == "GET" and clean == "/profiles":
            http_json(conn, 200, {"profiles": snapshot()["profiles"]})
            return
        if method == "GET" and clean == "/session":
            http_json(conn, 200, {"session": snapshot()["session"]})
            return
        if method == "POST" and clean == "/session/profile":
            try:
                payload = json.loads(body or b"{}")
            except ValueError:
                error(conn, 400, "invalid_json", "invalid json")
                return
            pid = payload.get("profile") or payload.get("id")
            with lock:
                p = find_profile(pid) if isinstance(pid, str) else None
                fail = config.get("fail_profile")
                delay = config.get("pick_delay", 0.0)
                if p is None:
                    err = (404, "profile_not_found", "profile not found")
                elif fail and fail[0] == pid:
                    err = (409, fail[1], "profile is not available")
                elif p["state"] == "in_use":
                    err = (409, "profile_in_use", "profile is in use")
                elif p["state"] in ("conflict", "unknown"):
                    err = (409, "profile_may_be_in_use", "profile is not available")
                else:
                    err = None
            if err:
                error(conn, *err)
                return
            if delay and delay > 0:
                time.sleep(delay)
                with lock:
                    p = find_profile(pid)
                    fail = config.get("fail_profile")
                    if p is None:
                        err = (404, "profile_not_found", "profile not found")
                    elif fail and fail[0] == pid:
                        err = (409, fail[1], "profile is not available")
                    elif p["state"] != "free":
                        err = (409, "profile_in_use", "profile is in use")
                    else:
                        err = None
                if err:
                    error(conn, *err)
                    return
            with lock:
                old = state["session"].get("profile")
                if old:
                    op = find_profile(old)
                    if op:
                        op["state"] = "free"
                        op.pop("console_name", None)
                        op.pop("message", None)
                p = find_profile(pid)
                p["state"] = "in_use"
                p["console_name"] = state["console_name"]
                p["message"] = f"en uso en {state['console_name']}"
                state["session"] = {"state": "active", "profile": pid}
            emit_snapshot()
            http_json(conn, 200, {"profile": pid, "state": "active"})
            return
        if method == "DELETE" and clean == "/session/profile":
            with lock:
                old = state["session"].get("profile")
                if old:
                    op = find_profile(old)
                    if op:
                        op["state"] = "free"
                        op.pop("console_name", None)
                        op.pop("message", None)
                state["session"] = {"state": "idle"}
            emit_snapshot()
            http_json(conn, 200, {"profile": None, "state": "idle"})
            return
        if method == "POST" and clean == "/session/launch":
            try:
                payload = json.loads(body or b"{}")
            except ValueError:
                error(conn, 400, "invalid_json", "invalid json")
                return
            source = payload.get("source", "")
            gid = str(payload.get("id", ""))
            with lock:
                if not state["session"].get("profile"):
                    err = (409, "launch_requires_active", "no active profile")
                elif state["session"].get("game") is not None:
                    err = (409, "game_running", "a game is already open")
                elif game_name(source, gid) is None:
                    err = (400, "invalid_game_id", "unknown game")
                else:
                    err = None
                delay = config.get("launch_delay", 0.0)
                if err is None:
                    state["session"]["game"] = {
                        "source": source, "id": gid, "name": game_name(source, gid),
                        "state": "opening",
                    }
            if err:
                error(conn, *err)
                return
            if delay and delay > 0:
                time.sleep(delay)
            emit_snapshot()
            schedule_running(source, gid)
            http_json(conn, 200, {"launched": {"source": source, "id": gid}})
            return
        if method == "POST" and clean == "/session/game-state":
            try:
                payload = json.loads(body or b"{}")
            except ValueError:
                error(conn, 400, "invalid_json", "invalid json")
                return
            source = str(payload.get("source", ""))
            gid = str(payload.get("id", ""))
            state_name = payload.get("state", "")
            if not source or not gid or state_name not in (
                "opening", "running", "closing", "ended"
            ):
                error(conn, 400, "invalid_game_state", "invalid game state report")
                return
            ended = None
            with lock:
                if state_name == "ended":
                    ended = (source, gid, payload.get("reason", "exited"))
                    g = state["session"].get("game")
                    if g and g.get("source") == source and str(g.get("id")) == gid:
                        state["session"].pop("game", None)
                else:
                    game = {
                        "source": source,
                        "id": gid,
                        "name": game_name(source, gid) or gid,
                        "state": state_name,
                    }
                    if payload.get("attention") is True:
                        game["attention"] = True
                    state["session"]["game"] = game
            if ended:
                emit_ended(*ended)
            emit_snapshot()
            http_json(conn, 200, {"ok": True, "changed": True})
            return
        if method == "POST" and clean == "/session/close-game":
            with lock:
                game = state["session"].get("game")
                if not game:
                    err = (409, "no_game", "no game")
                elif config.get("fail_close"):
                    err = (500, "internal_error", "close failed")
                else:
                    err = None
                    source, gid = game["source"], game["id"]
                    delay = config.get("close_delay", 0.0)
                    report_delay = config.get("close_report_delay", 0.0)
            if err:
                error(conn, *err)
                return
            if report_delay and report_delay > 0:
                time.sleep(report_delay)
            with lock:
                game = state["session"].get("game")
                if game and game["source"] == source and game["id"] == gid:
                    game["state"] = "closing"
            emit_snapshot()
            if delay and delay > 0:
                time.sleep(delay)
            with lock:
                game = state["session"].get("game")
                if game and game["source"] == source and game["id"] == gid:
                    state["session"].pop("game", None)
            emit_ended(source, gid, "closed")
            emit_snapshot()
            http_json(conn, 200, {"source": source, "id": gid, "outcome": "closed",
                                  "message": "the game was closed"})
            return
        error(conn, 404, "not_found", "no such route")
    except Exception as exc:  # noqa
        try:
            error(conn, 500, "internal_error", str(exc))
        except Exception:
            pass
    finally:
        try:
            conn.close()
        except OSError:
            pass


def accept_loop(sock):
    sock.settimeout(0.3)
    while not server_stop:
        try:
            conn, _ = sock.accept()
        except socket.timeout:
            continue
        except OSError:
            break
        threading.Thread(target=handle_conn, args=(conn,), daemon=True).start()


def bind_api(path):
    global listener, listener_thread
    try:
        os.unlink(path)
    except FileNotFoundError:
        pass
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.bind(path)
    os.chmod(path, 0o666)
    s.listen(32)
    listener = s
    listener_thread = threading.Thread(target=accept_loop, args=(s,), daemon=True)
    listener_thread.start()


def restart_api():
    global listener
    with lock:
        clients = list(ws_clients)
        ws_clients.clear()
    for c in clients:
        try:
            c.close()
        except OSError:
            pass
    if listener is not None:
        try:
            listener.close()
        except OSError:
            pass
        listener = None
    try:
        os.unlink(api_path)
    except FileNotFoundError:
        pass
    time.sleep(0.4)
    bind_api(api_path)
    return True


def control_command(msg):
    global ws_clients
    cmd = msg.get("cmd")
    if cmd == "ping":
        return {"ok": True, "pong": True}
    if cmd == "set":
        key = msg.get("key")
        value = msg.get("value")
        if key not in config:
            return {"ok": False, "error": "unknown key"}
        if key == "fail_profile":
            if value is None:
                config[key] = None
            else:
                config[key] = (value.get("id"), value.get("code", "profile_in_use"))
        else:
            config[key] = value
        return {"ok": True, "config": {k: (list(v) if isinstance(v, tuple) else v)
                                      for k, v in config.items()}}
    if cmd == "reset":
        with lock:
            for p in state["profiles"]:
                p["state"] = "free"
                p.pop("console_name", None)
                p.pop("message", None)
            state["session"] = {"state": "idle"}
            config["pick_delay"] = 0.0
            config["close_delay"] = 0.0
            config["close_report_delay"] = 0.0
            config["fail_close"] = False
            config["fail_profile"] = None
        emit_snapshot()
        return {"ok": True, "reset": True}
    if cmd == "game_state":
        want = msg.get("state")
        with lock:
            game = state["session"].get("game")
            if not game:
                return {"ok": False, "error": "no game"}
            game["state"] = want
        emit_snapshot()
        return {"ok": True, "state": want}
    if cmd == "attention":
        value = bool(msg.get("value"))
        with lock:
            game = state["session"].get("game")
            if not game:
                return {"ok": False, "error": "no game"}
            if value:
                game["attention"] = True
            else:
                game.pop("attention", None)
        emit_snapshot()
        return {"ok": True, "attention": value}
    if cmd == "end_game":
        reason = msg.get("reason", "exited")
        with lock:
            game = state["session"].get("game")
            if not game:
                return {"ok": False, "error": "no game"}
            source, gid = game["source"], game["id"]
            state["session"].pop("game", None)
        emit_ended(source, gid, reason)
        emit_snapshot()
        return {"ok": True, "ended": source, "id": gid}
    if cmd == "restart":
        restart_api()
        return {"ok": True}
    if cmd == "requests":
        if msg.get("clear"):
            with lock:
                request_log.clear()
            return {"ok": True}
        with lock:
            return {"ok": True, "requests": list(request_log)}
    if cmd == "snapshot":
        return {"ok": True, "snapshot": snapshot()}
    if cmd == "quit":
        return {"ok": True, "quit": True}
    return {"ok": False, "error": "unknown command"}


def control_loop(control_path):
    global server_stop
    try:
        os.unlink(control_path)
    except FileNotFoundError:
        pass
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.bind(control_path)
    os.chmod(control_path, 0o666)
    s.listen(16)
    while True:
        try:
            conn, _ = s.accept()
        except OSError:
            break
        data = b""
        conn.settimeout(5)
        try:
            while b"\n" not in data:
                chunk = conn.recv(4096)
                if not chunk:
                    break
                data += chunk
            try:
                msg = json.loads(data.decode().strip() or "{}")
                reply = control_command(msg)
            except Exception as exc:  # noqa
                reply = {"ok": False, "error": str(exc)}
            conn.sendall((json.dumps(reply) + "\n").encode())
            if reply.get("quit"):
                server_stop = True
                s.close()
                break
        except OSError:
            pass
        finally:
            try:
                conn.close()
            except OSError:
                pass


def main():
    global api_path, server_stop
    parser = argparse.ArgumentParser()
    parser.add_argument("--api-dir", required=True)
    parser.add_argument("--control", required=True)
    args = parser.parse_args()
    api_path = os.path.join(args.api_dir, "ocd.sock")
    os.makedirs(args.api_dir, exist_ok=True)

    def on_signal(signum, frame):
        global server_stop
        server_stop = True
        try:
            if listener is not None:
                listener.close()
        except OSError:
            pass
        try:
            os.unlink(api_path)
        except OSError:
            pass
        sys.exit(0)

    signal.signal(signal.SIGTERM, on_signal)
    signal.signal(signal.SIGINT, on_signal)
    bind_api(api_path)
    control_loop(args.control)


if __name__ == "__main__":
    main()
