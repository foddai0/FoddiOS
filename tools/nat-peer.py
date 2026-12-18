#!/usr/bin/env python3
"""A server on the host for the boot test of the NAT switch (V4).

QEMU's user-mode network hands a guest's TCP connections and UDP
datagrams to 10.0.2.2:<port> to 127.0.0.1:<port> on the host. A virtual
machine on FoddiOS's NAT switch reaches this script that way through
netd's address translation:

- TCP: any request gets a short HTTP answer whose body is
  "FoddiOS NAT test: TCP through NAT";
- UDP: a DNS server that answers every A question with 192.0.2.77
  (a documentation address, RFC 5737).

Usage: tools/nat-peer.py PORT   (runs until killed)
"""
import socket
import struct
import sys
import threading

ANSWER = socket.inet_aton("192.0.2.77")
BODY = b"FoddiOS NAT test: TCP through NAT\n"


def web(port):
    srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind(("127.0.0.1", port))
    srv.listen(4)
    while True:
        conn, _ = srv.accept()
        with conn:
            conn.settimeout(10)
            try:
                data = b""
                while b"\r\n\r\n" not in data:
                    chunk = conn.recv(1024)
                    if not chunk:
                        break
                    data += chunk
                head = b"HTTP/1.0 200 OK\r\nContent-Type: text/plain\r\n"
                head += b"Content-Length: %d\r\nConnection: close\r\n\r\n" % len(BODY)
                conn.sendall(head + BODY)
            except OSError:
                pass


def dns(port):
    srv = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    srv.bind(("127.0.0.1", port))
    while True:
        q, peer = srv.recvfrom(512)
        if len(q) < 12:
            continue
        ident, _flags, qd = struct.unpack("!HHH", q[:6])
        # The question: labels up to a zero byte, then type and class.
        end = 12
        while end < len(q) and q[end] != 0:
            end += 1 + q[end]
        end += 5
        if qd != 1 or end > len(q):
            continue
        question = q[12:end]
        qtype = struct.unpack("!H", q[end - 4:end - 2])[0]
        answers = 1 if qtype == 1 else 0
        r = struct.pack("!HHHHHH", ident, 0x8180, 1, answers, 0, 0) + question
        if answers:
            r += struct.pack("!HHHIH", 0xC00C, 1, 1, 60, 4) + ANSWER
        srv.sendto(r, peer)


def main():
    port = int(sys.argv[1])
    threading.Thread(target=dns, args=(port,), daemon=True).start()
    web(port)


if __name__ == "__main__":
    main()
