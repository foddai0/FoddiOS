#!/usr/bin/env python3
"""Checks the TCP server side of netd from the host.

Waits for `marker` in the serial log, then talks to net-check's echo
server through the QEMU port forward on 127.0.0.1:`port`: three
connections at once, each sending 40 KB (more than netd's buffers) and
reading it all back. Then checks that a port nobody listens on (forwarded
as `closed_port`) is reset at once.

Usage: tcp-echo-check.py <serial-log> <marker> <port> <closed_port>
"""
import os
import socket
import sys
import threading
import time


def wait_for(log, marker, limit=120):
    end = time.time() + limit
    while time.time() < end:
        try:
            with open(log, "rb") as f:
                if marker.encode() in f.read():
                    return True
        except FileNotFoundError:
            pass
        time.sleep(0.5)
    return False


def echo(port, index, results):
    data = os.urandom(40_000)
    try:
        s = socket.create_connection(("127.0.0.1", port), timeout=30)
        s.settimeout(30)
        # Send in a thread: the server echoes as it reads, so reading must
        # go on at the same time.
        def sender():
            s.sendall(data)
            s.shutdown(socket.SHUT_WR)
        t = threading.Thread(target=sender)
        t.start()
        got = bytearray()
        while True:
            chunk = s.recv(65536)
            if not chunk:
                break
            got += chunk
        t.join()
        s.close()
        results[index] = bytes(got) == data
        if not results[index]:
            print(f"connection {index}: got {len(got)} bytes back, wanted {len(data)}")
    except OSError as e:
        print(f"connection {index}: {e}")
        results[index] = False


def main():
    log, marker, port, closed = sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4])
    if not wait_for(log, marker):
        print("the echo server never started")
        return 1
    time.sleep(0.5)
    results = [None] * 3
    threads = [threading.Thread(target=echo, args=(port, i, results)) for i in range(3)]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    if not all(results):
        return 1
    print("tcp-echo-check: 3 connections echoed 40000 bytes each")
    # A port with no listener: QEMU accepts on the host side, then the
    # guest's reset closes the connection.
    start = time.time()
    try:
        s = socket.create_connection(("127.0.0.1", closed), timeout=10)
        s.settimeout(10)
        got = s.recv(1)
        s.close()
    except OSError:
        got = b""
    if got != b"" or time.time() - start > 5:
        print("the closed port was not reset")
        return 1
    print("tcp-echo-check: closed port reset")
    return 0


sys.exit(main())
