#!/usr/bin/env python3
"""An IPv6-only network for the boot test, on one simulated Ethernet link.

QEMU sends the guest's frames as UDP datagrams (`-netdev socket,udp=...`):
this script receives them on 127.0.0.1:<local> and answers to
127.0.0.1:<remote>. It plays every other node of the link:

- a router (fe80::1): router advertisements for 2001:db8:1::/64 (on-link,
  autonomous) with the O flag, an MTU and an RDNSS option naming
  2001:db8:1::1;
- a DHCPv6 server answering information requests with the DNS server
  2001:db8:1::53;
- a DNS server on both addresses: www.foddios.test has AAAA
  2001:db8:1::1 and no A record;
- a web server on [2001:db8:1::1]:80 ("/" a short page, "/big" 100,000
  bytes), with a sliding window and retransmission;
- neighbour advertisements and echo replies for its addresses.

Usage: tools/net6peer.py LOCAL_PORT REMOTE_PORT   (runs until killed)
"""
import socket
import struct
import sys
import time

MAC = bytes.fromhex("020000000001")
LL = socket.inet_pton(socket.AF_INET6, "fe80::1")
GLOBAL = socket.inet_pton(socket.AF_INET6, "2001:db8:1::1")
DNS2 = socket.inet_pton(socket.AF_INET6, "2001:db8:1::53")
PREFIX = socket.inet_pton(socket.AF_INET6, "2001:db8:1::")
OURS = {LL, GLOBAL, DNS2}
ALL_NODES = socket.inet_pton(socket.AF_INET6, "ff02::1")
PAGE = b"Hello over IPv6!\nCiao via IPv6!\n"
BIG = b"".join(f"line {i}".ljust(49).encode() + b"\n" for i in range(2000))

local, remote = int(sys.argv[1]), int(sys.argv[2])
sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
sock.bind(("127.0.0.1", local))
sock.settimeout(0.2)
guest_mac = None


def csum(data):
    if len(data) % 2:
        data += b"\0"
    s = sum(struct.unpack(f"!{len(data) // 2}H", data))
    while s >> 16:
        s = (s & 0xFFFF) + (s >> 16)
    return ~s & 0xFFFF


def send6(src, dst, nh, payload, csum_at=None, hop=64):
    if csum_at is not None:
        payload = payload[:csum_at] + b"\0\0" + payload[csum_at + 2:]
        pseudo = src + dst + struct.pack("!IxxxB", len(payload), nh)
        c = csum(pseudo + payload)
        if c == 0 and nh == 17:
            c = 0xFFFF
        payload = payload[:csum_at] + struct.pack("!H", c) + payload[csum_at + 2:]
    if dst[0] == 0xFF:
        mac = b"\x33\x33" + dst[12:]
    else:
        mac = guest_mac or b"\xff" * 6
    header = struct.pack("!IHBB", 6 << 28, len(payload), nh, hop) + src + dst
    sock.sendto(mac + MAC + b"\x86\xdd" + header + payload, ("127.0.0.1", remote))


def router_advert(dst=ALL_NODES):
    ra = struct.pack("!BBHBBHII", 134, 0, 0, 64, 0x40, 1800, 0, 0)
    ra += struct.pack("!BB", 1, 1) + MAC
    ra += struct.pack("!BBBBIII", 3, 4, 64, 0xC0, 86400, 14400, 0) + PREFIX
    ra += struct.pack("!BBHI", 5, 1, 0, 1500)
    ra += struct.pack("!BBHI", 25, 3, 0, 600) + GLOBAL
    send6(LL, dst, 58, ra, 2, 255)


def dns_answer(q):
    end = 12
    while q[end] != 0:
        end += q[end] + 1
    name = []
    i = 12
    while q[i]:
        name.append(q[i + 1:i + 1 + q[i]].decode())
        i += 1 + q[i]
    qtype = struct.unpack("!H", q[end + 1:end + 3])[0]
    question = q[12:end + 5]
    if ".".join(name).lower() == "www.foddios.test" and qtype == 28:
        answer = b"\xc0\x0c" + struct.pack("!HHIH", 28, 1, 60, 16) + GLOBAL
        return q[:2] + struct.pack("!HHHHH", 0x8180, 1, 1, 0, 0) + question + answer
    return q[:2] + struct.pack("!HHHHH", 0x8180, 1, 0, 0, 0) + question


class Conn:
    def __init__(self, port, seq):
        self.port = port
        self.rcv_nxt = seq + 1
        self.iss = 1000
        self.snd_una = self.iss + 1
        self.data = b""
        self.sent = 0  # bytes of data sent (from snd_una - iss - 1)
        self.window = 0
        self.fin_sent = False
        self.done = False
        self.last = time.time()
        self.request = b""


conns = {}


def tcp_send(c, flags, seq, payload=b"", options=b""):
    off = (20 + len(options)) // 4
    seg = struct.pack("!HHIIBBHHH", 80, c.port, seq, c.rcv_nxt, off << 4, flags, 65535, 0, 0) + options + payload
    send6(GLOBAL, guest_ip, 6, seg, 16)


def tcp_output(c):
    base = c.iss + 1
    total = len(c.data)
    while True:
        offset = c.snd_una - base + c.sent
        if offset >= total:
            break
        in_flight = c.sent
        room = c.window - in_flight
        n = min(1400, total - offset, room)
        if n <= 0:
            break
        tcp_send(c, 0x18, base + offset, c.data[offset:offset + n])
        c.sent += n
    if c.data and c.snd_una - base + c.sent >= total and not c.fin_sent:
        tcp_send(c, 0x11, base + total)
        c.fin_sent = True
    c.last = time.time()


def tcp_input(src, seg):
    global guest_ip
    guest_ip = src
    sport, dport, seq, ack, off, flags, window = struct.unpack("!HHIIBBH", seg[:16])
    if dport != 80:
        return
    data = seg[(off >> 4) * 4:]
    if flags & 0x02:
        c = Conn(sport, seq)
        conns[sport] = c
        c.window = window
        tcp_send(c, 0x12, c.iss, options=struct.pack("!BBH", 2, 4, 1440))
        return
    c = conns.get(sport)
    if not c:
        return
    c.window = window
    if flags & 0x10:
        base = c.iss + 1
        acked = ack - c.snd_una
        if 0 < acked <= c.sent + (1 if c.fin_sent else 0):
            c.snd_una = ack
            c.sent = max(0, c.sent - acked)
    if data and seq == c.rcv_nxt:
        c.rcv_nxt += len(data)
        c.request += data
        if b"\r\n\r\n" in c.request and not c.data:
            path = c.request.split(b" ")[1]
            body = BIG if path == b"/big" else PAGE
            c.data = b"HTTP/1.0 200 OK\r\nContent-Length: %d\r\n\r\n" % len(body) + body
        tcp_send(c, 0x10, c.snd_una + c.sent)
    elif data:
        tcp_send(c, 0x10, c.snd_una + c.sent)
    if flags & 0x01 and seq + len(data) == c.rcv_nxt:
        c.rcv_nxt += 1
        tcp_send(c, 0x10, c.snd_una + c.sent + (1 if c.fin_sent else 0))
        c.done = True
    tcp_output(c)


def handle(frame):
    global guest_mac
    if len(frame) < 54 or frame[12:14] != b"\x86\xdd":
        return
    guest_mac = frame[6:12]
    ip = frame[14:]
    plen, nh, hop = struct.unpack("!HBB", ip[4:8])
    src, dst = ip[8:24], ip[24:40]
    p = ip[40:40 + plen]
    while nh in (0, 43, 60):
        nh, p = p[0], p[(p[1] + 1) * 8:]
    if nh == 58:
        kind = p[0]
        if kind == 133:
            router_advert()
        elif kind == 135 and p[8:24] in OURS and src != bytes(16):
            na = struct.pack("!BBHB3x", 136, 0, 0, 0x60) + p[8:24] + b"\x02\x01" + MAC
            send6(p[8:24], src, 58, na, 2, 255)
        elif kind == 128 and dst in OURS:
            send6(dst, src, 58, b"\x81" + p[1:], 2)
    elif nh == 17 and len(p) >= 8:
        sport, dport = struct.unpack("!HH", p[:4])
        data = p[8:]
        if dport == 547 and data[0] == 11:  # DHCPv6 information request
            opts, i = {}, 4
            while i + 4 <= len(data):
                code, n = struct.unpack("!HH", data[i:i + 4])
                opts[code] = data[i + 4:i + 4 + n]
                i += 4 + n
            reply = bytes([7]) + data[1:4]
            reply += struct.pack("!HH", 1, len(opts.get(1, b""))) + opts.get(1, b"")
            duid = b"\x00\x03\x00\x01" + MAC
            reply += struct.pack("!HH", 2, len(duid)) + duid
            reply += struct.pack("!HH", 23, 16) + DNS2
            send6(LL, src, 17, struct.pack("!HHHH", 547, 546, 8 + len(reply), 0) + reply, 6)
        elif dport == 53 and dst in OURS:
            answer = dns_answer(data)
            send6(dst, src, 17, struct.pack("!HHHH", 53, sport, 8 + len(answer), 0) + answer, 6)
    elif nh == 6 and dst == GLOBAL:
        tcp_input(src, p)


guest_ip = None
next_ra = time.time()
while True:
    try:
        frame, _ = sock.recvfrom(2048)
        handle(frame)
    except socket.timeout:
        pass
    now = time.time()
    if now >= next_ra:
        router_advert()
        next_ra = now + 10
    # Retransmit from the oldest unacknowledged byte after a second.
    for c in list(conns.values()):
        if c.done and c.snd_una >= c.iss + 1 + len(c.data):
            del conns[c.port]
        elif c.data and now - c.last > 1.0 and (c.sent or c.fin_sent):
            c.sent = 0
            c.fin_sent = False
            tcp_output(c)
