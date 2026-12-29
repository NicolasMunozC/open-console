#!/usr/bin/python3
"""Fake Sunshine HTTPS server for ocd pairing tests.

Reproduces the relevant subset of Sunshine v2026.914.233613's web API:
basic auth, JSON content-type and CSRF rules, GET/POST /api/pin with a
delayed handshake answer, GET /api/clients/list, POST /api/clients/unpair
and POST /api/clients/unpair-all, plus the duplicate-certificate state file.

All state is driven by files under --control and --state. Never used by the
product; tests only.
"""

import argparse
import base64
import json
import os
import ssl
import sys
import threading
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse

LOCK = threading.Lock()
ARGS = None


def read_json(path, default):
    try:
        with open(path, "r", encoding="utf-8") as handle:
            return json.load(handle)
    except (OSError, json.JSONDecodeError):
        return default


def write_json(path, value):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    tmp = path + ".fake-tmp"
    with open(tmp, "w", encoding="utf-8") as handle:
        json.dump(value, handle, indent=4)
    os.replace(tmp, path)


def pending_path():
    return os.path.join(ARGS.control, "pending.json")


def log_request(entry):
    path = os.path.join(ARGS.control, "requests.log")
    with LOCK:
        with open(path, "a", encoding="utf-8") as handle:
            handle.write(json.dumps(entry) + "\n")


def control_path(name):
    return os.path.join(ARGS.control, name)


def state_devices():
    data = read_json(ARGS.state, {"root": {"uniqueid": "fake-console"}})
    root = data.get("root")
    if not isinstance(root, dict):
        return data, []
    devices = root.get("named_devices", [])
    if not isinstance(devices, list):
        devices = []
    return data, devices


def truthy(value):
    if isinstance(value, bool):
        return value
    return str(value).lower() == "true"


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, fmt, *args):
        pass

    def handle_error(self, request, client_address):
        pass

    def send_json(self, status, obj):
        body = json.dumps(obj).encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        try:
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError, ssl.SSLError, OSError):
            pass

    def authorized(self):
        override = control_path("password")
        path = override if os.path.exists(override) else ARGS.password
        try:
            with open(path, "r", encoding="utf-8") as handle:
                password = handle.read().strip()
        except OSError:
            password = ""
        expected = "Basic " + base64.b64encode(
            ("slot:" + password).encode("utf-8")
        ).decode("ascii")
        return self.headers.get("Authorization", "") == expected

    def require_auth(self):
        if self.authorized():
            return True
        self.send_json(401, {"status": False, "error": "Unauthorized"})
        return False

    def require_json_post(self):
        content_type = self.headers.get("Content-Type", "")
        content_type = content_type.split(";")[0].strip().lower()
        if content_type != "application/json":
            self.send_json(400, {"status": False, "error": "Content type mismatch"})
            return False
        if (
            "Origin" in self.headers
            or "Referer" in self.headers
        ):
            self.send_json(
                400,
                {"status": False, "error": "Missing CSRF token"},
            )
            return False
        return True

    def read_body(self):
        try:
            length = int(self.headers.get("Content-Length", "0"))
        except ValueError:
            length = 0
        return self.rfile.read(max(0, min(length, 65536)))

    def log_with_body(self, method, path, body_obj):
        redacted = None
        if isinstance(body_obj, dict):
            redacted = dict(body_obj)
            if "pin" in redacted:
                redacted["pin"] = "<redacted>"
        log_request(
            {
                "method": method,
                "path": path,
                "auth_ok": self.authorized(),
                "content_type": self.headers.get("Content-Type", ""),
                "has_origin": "Origin" in self.headers,
                "has_referer": "Referer" in self.headers,
                "body": redacted,
            }
        )

    def do_GET(self):
        path = urlparse(self.path).path
        self.log_with_body("GET", path, None)
        if not self.require_auth():
            return
        if path == "/api/clients/list":
            if os.path.exists(control_path("list_fail_after_unpair")) and os.path.exists(
                control_path("unpair.started")
            ):
                self.send_json(500, {"status": False})
                return
            if os.path.exists(control_path("list_fail_after_pin")) and os.path.exists(
                control_path("pin.started")
            ):
                self.send_json(500, {"status": False})
                return
            if os.path.exists(control_path("list_hang_after_pin")) and os.path.exists(
                control_path("pin.started")
            ):
                time.sleep(30)
                return
            if os.path.exists(control_path("conflicting_content_length")):
                body = b'{"named_certs":[],"status":true}'
                raw = (
                    b"HTTP/1.1 200 OK\r\n"
                    b"Content-Type: application/json\r\n"
                    b"Content-Length: %d\r\n"
                    b"Content-Length: %d\r\n"
                    b"Connection: close\r\n\r\n"
                    % (len(body), len(body) + 5)
                ) + body
                self.close_connection = True
                try:
                    self.wfile.write(raw)
                    self.wfile.flush()
                except (BrokenPipeError, ConnectionResetError, ssl.SSLError, OSError):
                    pass
                return
        if path == "/api/pin":
            if os.path.exists(control_path("hang_get")):
                time.sleep(30)
            with LOCK:
                pending = read_json(pending_path(), [])
            pairings = []
            for entry in pending:
                if not isinstance(entry, dict):
                    continue
                pairings.append(
                    {
                        "id": str(entry.get("id", "")),
                        "name": str(entry.get("name", "")),
                        "address": str(entry.get("address", "")),
                    }
                )
            self.send_json(200, {"pairings": pairings})
            return
        if path == "/api/clients/list":
            with LOCK:
                _, devices = state_devices()
            if os.path.exists(control_path("list_hide_uuid_after_unpair")) and os.path.exists(
                control_path("unpair.started")
            ):
                try:
                    with open(
                        control_path("list_hide_uuid_after_unpair"),
                        "r",
                        encoding="utf-8",
                    ) as handle:
                        hidden = handle.read().strip()
                except OSError:
                    hidden = ""
                if hidden:
                    devices = [
                        device
                        for device in devices
                        if not (
                            isinstance(device, dict)
                            and str(device.get("uuid", "")) == hidden
                        )
                    ]
            named_certs = []
            for device in devices:
                if not isinstance(device, dict):
                    continue
                named_certs.append(
                    {
                        "name": str(device.get("name", "")),
                        "uuid": str(device.get("uuid", "")),
                        "enabled": truthy(device.get("enabled", True)),
                    }
                )
            if os.path.exists(control_path("list_corrupt_after_unpair")) and os.path.exists(
                control_path("unpair.started")
            ):
                named_certs.append({"name": "damaged", "enabled": True})
            self.send_json(200, {"named_certs": named_certs, "status": True})
            return
        self.send_json(404, {"status": False, "error": "not found"})

    def do_POST(self):
        path = urlparse(self.path).path
        raw = self.read_body()
        try:
            body = json.loads(raw.decode("utf-8")) if raw else {}
        except (UnicodeDecodeError, json.JSONDecodeError):
            body = None
        self.log_with_body("POST", path, body)
        if not self.require_auth():
            return
        if not self.require_json_post():
            return
        if not isinstance(body, dict):
            self.send_json(400, {"status": False, "error": "Invalid JSON"})
            return
        if path == "/api/pin":
            self.handle_pin(body)
            return
        if path == "/api/clients/unpair":
            self.handle_unpair(body)
            return
        if path == "/api/clients/unpair-all":
            with LOCK:
                data, _ = state_devices()
                root = data.setdefault("root", {})
                root["named_devices"] = []
                if not root.get("uniqueid"):
                    root["uniqueid"] = "fake-console"
                write_json(ARGS.state, data)
            self.send_json(200, {"status": True})
            return
        self.send_json(404, {"status": False, "error": "not found"})

    def handle_pin(self, body):
        pairing_id = str(body.get("pairing_id", ""))
        pin = str(body.get("pin", ""))
        name = str(body.get("name", ""))
        try:
            valid_id = len(pairing_id) == 32 and all(
                ch in "0123456789abcdefABCDEF" for ch in pairing_id
            )
        except Exception:
            valid_id = False
        if not valid_id:
            self.send_json(
                400,
                {
                    "status": False,
                    "error": "pairing_id must contain exactly 32 hexadecimal characters",
                },
            )
            return
        if not (len(pin) == 4 and pin.isdigit()):
            self.send_json(
                400,
                {
                    "status": False,
                    "error": "PIN must contain exactly 4 numeric digits",
                },
            )
            return
        if not (1 <= len(name.encode("utf-8")) <= 128):
            self.send_json(
                400,
                {
                    "status": False,
                    "error": "Client name must contain between 1 and 128 bytes",
                },
            )
            return

        with LOCK:
            pending = read_json(pending_path(), [])
            target = None
            for entry in pending:
                if isinstance(entry, dict) and str(entry.get("id", "")) == pairing_id:
                    target = entry
                    break
        if target is None:
            self.send_json(200, {"status": False})
            return

        try:
            with open(control_path("pin.started"), "w", encoding="utf-8") as handle:
                handle.write(pairing_id)
        except OSError:
            pass

        delay_ms = int(target.get("delay_ms", 0))
        if target.get("hang") or os.path.exists(control_path("hang_pin")):
            time.sleep(30)
            return
        if delay_ms > 0:
            time.sleep(delay_ms / 1000.0)

        expected_pin = target.get("expected_pin")
        if expected_pin is not None and pin != str(expected_pin):
            with LOCK:
                pending = read_json(pending_path(), [])
                pending = [
                    entry
                    for entry in pending
                    if not (
                        isinstance(entry, dict)
                        and str(entry.get("id", "")) == pairing_id
                    )
                ]
                write_json(pending_path(), pending)
            self.send_json(200, {"status": False})
            return

        with LOCK:
            pending = read_json(pending_path(), [])
            pending = [
                entry
                for entry in pending
                if not (
                    isinstance(entry, dict)
                    and str(entry.get("id", "")) == pairing_id
                )
            ]
            write_json(pending_path(), pending)

        if target.get("answer_without_device") or os.path.exists(
            control_path("answer_without_device")
        ):
            self.send_json(200, {"status": True})
            return

        if os.path.exists(control_path("answer_false_without_device")):
            self.send_json(200, {"status": False})
            return

        new_uuid = str(target.get("new_uuid") or uuid.uuid4())
        cert = ""
        cert_file = target.get("client_cert_file")
        if cert_file:
            try:
                with open(cert_file, "r", encoding="utf-8") as handle:
                    cert = handle.read()
            except OSError:
                cert = ""
        if not cert:
            cert = str(target.get("client_cert", ""))

        with LOCK:
            data, devices = state_devices()
            root = data.setdefault("root", {})
            if not root.get("uniqueid"):
                root["uniqueid"] = "fake-console"
            devices = list(devices) if isinstance(devices, list) else []
            devices.append(
                {
                    "name": name,
                    "cert": cert,
                    "uuid": new_uuid,
                    "enabled": "true",
                }
            )
            root["named_devices"] = devices
            write_json(ARGS.state, data)
        self.send_json(200, {"status": True})

    def handle_unpair(self, body):
        target_uuid = str(body.get("uuid", ""))
        try:
            with open(control_path("unpair.started"), "w", encoding="utf-8") as handle:
                handle.write(target_uuid)
        except OSError:
            pass
        delay_ms = 0
        try:
            with open(control_path("unpair_delay_ms"), "r", encoding="utf-8") as handle:
                delay_ms = int(handle.read().strip() or "0")
        except (OSError, ValueError):
            delay_ms = 0
        if delay_ms > 0:
            time.sleep(delay_ms / 1000.0)
        if os.path.exists(control_path("unpair_http_error_once")):
            try:
                os.remove(control_path("unpair_http_error_once"))
            except OSError:
                pass
            self.send_json(500, {"status": False})
            return
        with LOCK:
            if os.path.exists(control_path("unpair_fail")):
                self.send_json(200, {"status": False})
                return
            data, devices = state_devices()
            kept = []
            removed = False
            for device in devices:
                if not isinstance(device, dict):
                    kept.append(device)
                    continue
                if str(device.get("uuid", "")) == target_uuid:
                    removed = True
                else:
                    kept.append(device)
            root = data.setdefault("root", {})
            root["named_devices"] = kept
            write_json(ARGS.state, data)
        self.send_json(200, {"status": removed})


def main():
    global ARGS
    parser = argparse.ArgumentParser()
    parser.add_argument("--control", required=True)
    parser.add_argument("--state", required=True)
    parser.add_argument("--password", required=True)
    parser.add_argument("--cert", required=True)
    parser.add_argument("--secret", required=True)
    parser.add_argument("--port", type=int, default=0)
    ARGS = parser.parse_args()
    os.makedirs(ARGS.control, exist_ok=True)

    server = ThreadingHTTPServer(("127.0.0.1", ARGS.port), Handler)
    server.daemon_threads = True
    server.allow_reuse_address = True
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(ARGS.cert, ARGS.secret)
    server.socket = context.wrap_socket(server.socket, server_side=True)
    port = server.server_address[1]
    tmp = control_path("port.tmp")
    with open(tmp, "w", encoding="utf-8") as handle:
        handle.write(str(port))
    os.replace(tmp, control_path("port"))
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
