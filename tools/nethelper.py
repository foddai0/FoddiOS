#!/usr/bin/env python3
"""Helper servers for the network boot test, reached by the guest through
QEMU user networking at 10.0.2.2 (the host's loopback):

- DNS on UDP 127.0.0.1:5353: answers every A query with 10.0.2.2.
- HTTP on TCP 127.0.0.1:8080: serves a short page.

Usage: tools/nethelper.py   (runs until killed)
"""
import http.server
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


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/plain")
        self.send_header("Content-Length", str(len(PAGE)))
        self.end_headers()
        self.wfile.write(PAGE)

    def log_message(self, *args):
        pass


threading.Thread(target=dns_server, daemon=True).start()
http.server.ThreadingHTTPServer(("127.0.0.1", 8080), Handler).serve_forever()
