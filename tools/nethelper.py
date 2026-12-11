#!/usr/bin/env python3
"""Helper servers for the network boot test, reached by the guest through
QEMU user networking at 10.0.2.2 (the host's loopback):

- DNS on UDP 127.0.0.1:5353: answers every A query with 10.0.2.2.
- HTTP on TCP 127.0.0.1:8080: serves a short page.
- HTTPS on TCP 127.0.0.1:8443 and 8444: the same page over TLS 1.3 for
  "foddios.test", with certificates from tools/tls-test (an ECDSA server
  key on 8443, an RSA one on 8444). "/big" serves 100,000 bytes and
  "/chunked" a chunked page.
- HTTPS on TCP 127.0.0.1:8445: a stand-in for the Claude API
  (api.anthropic.com) for the boot tests: GET /v1/models checks the key,
  POST /v1/messages streams a canned answer as server-sent events.

Usage: tools/nethelper.py   (runs until killed)
"""
import http.server
import json
import time
import os
import ssl
import socket
import struct
import threading

PAGE = b"Hello from the host!\nCiao dall'host!\n"


def dns_server():
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    s.bind(("127.0.0.1", 5353))
    while True:
        query, addr = s.recvfrom(512)
        if len(query) < 12:
            continue
        # Find the end of the question (name, type, class).
        end = 12
        while query[end] != 0:
            end += query[end] + 1
        question = query[12:end + 5]
        header = query[:2] + struct.pack(">HHHHH", 0x8180, 1, 1, 0, 0)
        answer = b"\xc0\x0c" + struct.pack(">HHIH", 1, 1, 60, 4) + bytes([10, 0, 2, 2])
        s.sendto(header + question + answer, addr)


# Deterministic content for "/big": line N is "line N" padded to 50 bytes.
BIG = b"".join(f"line {i}".ljust(49).encode() + b"\n" for i in range(2000))
CERTS = os.path.join(os.path.dirname(os.path.abspath(__file__)), "tls-test")


TEST_KEY = "sk-ant-api03-foddios-test"


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def chunk(self, data):
        self.wfile.write(b"%x\r\n%s\r\n" % (len(data), data))
        self.wfile.flush()

    def do_GET(self):
        if self.path == "/chunked":
            self.send_response(200)
            self.send_header("Transfer-Encoding", "chunked")
            self.send_header("Connection", "close")
            self.end_headers()
            for i in range(300):
                self.chunk(f"chunk {i}\n".encode())
            self.chunk(b"")
            self.close_connection = True
            return
        body = BIG if self.path == "/big" else PAGE
        self.send_response(200)
        self.send_header("Content-Type", "text/plain")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(body)
        self.close_connection = True

    def log_message(self, *args):
        pass


class ClaudeHandler(http.server.BaseHTTPRequestHandler):
    """Answers like the Claude Messages API, from canned text."""
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def reply_json(self, status, obj):
        body = json.dumps(obj).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(body)
        self.close_connection = True

    def authorized(self):
        if self.headers.get("x-api-key") != TEST_KEY or not self.headers.get("anthropic-version"):
            self.reply_json(401, {"type": "error", "error": {"type": "authentication_error", "message": "invalid x-api-key"}})
            return False
        return True

    def do_GET(self):
        if not self.authorized():
            return
        self.reply_json(200, {"data": [{"type": "model", "id": "claude-opus-5-5"}], "has_more": False})

    def event(self, obj):
        data = f"event: {obj['type']}\ndata: {json.dumps(obj)}\n\n".encode()
        self.wfile.write(b"%x\r\n%s\r\n" % (len(data), data))
        self.wfile.flush()

    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        request = json.loads(self.rfile.read(length) or b"{}")
        if not self.authorized():
            return
        if not request.get("stream") or not request.get("model") or not request.get("messages"):
            self.reply_json(400, {"type": "error", "error": {"type": "invalid_request_error", "message": "bad request"}})
            return
        question = request["messages"][-1]["content"]
        if isinstance(question, list):
            question = " ".join(b.get("text", "") for b in question)
        turns = len(request["messages"])
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Transfer-Encoding", "chunked")
        self.send_header("Connection", "close")
        self.end_headers()
        self.event({"type": "message_start", "message": {"id": "msg_test", "type": "message", "role": "assistant",
                    "model": request["model"], "content": [], "stop_reason": None}})
        self.event({"type": "ping"})
        index = 0
        web = any(t.get("name") == "web_search" for t in request.get("tools", [])) and "web" in question.lower()
        if web:
            self.event({"type": "content_block_start", "index": 0, "content_block":
                        {"type": "server_tool_use", "id": "srvtoolu_1", "name": "web_search", "input": {}}})
            self.event({"type": "content_block_delta", "index": 0, "delta":
                        {"type": "input_json_delta", "partial_json": json.dumps({"query": question})}})
            self.event({"type": "content_block_stop", "index": 0})
            self.event({"type": "content_block_start", "index": 1, "content_block":
                        {"type": "web_search_tool_result", "tool_use_id": "srvtoolu_1", "content": []}})
            self.event({"type": "content_block_stop", "index": 1})
            index = 2
        answer = (f"Ciao! Questa è la risposta di prova al messaggio {turns}: \"{question}\". "
                  "Le risposte arrivano a pezzi, come dal vero Claude.")
        self.event({"type": "content_block_start", "index": index, "content_block": {"type": "text", "text": ""}})
        for i in range(0, len(answer), 12):
            self.event({"type": "content_block_delta", "index": index,
                        "delta": {"type": "text_delta", "text": answer[i:i + 12]}})
            time.sleep(0.02)
        self.event({"type": "content_block_stop", "index": index})
        self.event({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 30}})
        self.event({"type": "message_stop"})
        self.wfile.write(b"0\r\n\r\n")
        self.close_connection = True


def https_server(port, kind, handler=Handler):
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.minimum_version = ssl.TLSVersion.TLSv1_3
    ctx.load_cert_chain(os.path.join(CERTS, f"chain-{kind}.pem"), os.path.join(CERTS, f"server-{kind}.key"))
    server = http.server.ThreadingHTTPServer(("127.0.0.1", port), handler)
    server.socket = ctx.wrap_socket(server.socket, server_side=True)
    server.serve_forever()


threading.Thread(target=dns_server, daemon=True).start()
threading.Thread(target=https_server, args=(8443, "ec"), daemon=True).start()
threading.Thread(target=https_server, args=(8444, "rsa"), daemon=True).start()
threading.Thread(target=https_server, args=(8445, "ec", ClaudeHandler), daemon=True).start()
http.server.ThreadingHTTPServer(("127.0.0.1", 8080), Handler).serve_forever()
