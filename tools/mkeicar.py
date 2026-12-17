#!/usr/bin/env python3
"""Writes the EICAR antivirus test file (68 bytes, see eicar.org) to stdout.

The boot tests put it on a disk image to check that securityd finds it and
moves it to the quarantine (A4, ADR-0035). It is harmless by design. It is
kept reversed and in base64 so that this script itself does not look like
the test file to other scanners.
"""
import base64
import sys

REVERSED = "KkgrSCQhRUxJRi1UU0VULVNVUklWSVROQS1EUkFETkFUUy1SQUNJRSR9NylDQzcpXlAoNDVYWlBcNFtQQUAlUCFPNVg="

sys.stdout.buffer.write(base64.b64decode(REVERSED)[::-1])
