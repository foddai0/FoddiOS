#!/usr/bin/env python3
"""Helper servers for the network boot test, reached by the guest through
QEMU user networking at 10.0.2.2 (the host's loopback):

- DNS on UDP 127.0.0.1:5353: answers every A query with 10.0.2.2.
- HTTP on TCP 127.0.0.1:8080: serves a short page.
- HTTPS on TCP 127.0.0.1:8443 and 8444: the same page over TLS 1.3 for
  "foddios.test", with certificates from tools/tls-test (an ECDSA server
  key on 8443, an RSA one on 8444). "/big" serves 100,000 bytes.

Usage: tools/nethelper.py   (runs until killed)
"""
import http.server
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


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def do_GET(self):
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


def https_server(port, kind):
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.minimum_version = ssl.TLSVersion.TLSv1_3
    ctx.load_cert_chain(os.path.join(CERTS, f"chain-{kind}.pem"), os.path.join(CERTS, f"server-{kind}.key"))
    server = http.server.ThreadingHTTPServer(("127.0.0.1", port), Handler)
    server.socket = ctx.wrap_socket(server.socket, server_side=True)
    server.serve_forever()


threading.Thread(target=dns_server, daemon=True).start()
threading.Thread(target=https_server, args=(8443, "ec"), daemon=True).start()
threading.Thread(target=https_server, args=(8444, "rsa"), daemon=True).start()
http.server.ThreadingHTTPServer(("127.0.0.1", 8080), Handler).serve_forever()
