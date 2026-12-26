#!/usr/bin/env python3
"""A notarization ticket must list every required slice CDHash."""
import importlib.util
from pathlib import Path
import unittest

HERE = Path(__file__).resolve().parent
SPEC = importlib.util.spec_from_file_location("ticket_hashes", HERE / "ticket_hashes.py")
MOD = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MOD)

ARM = "a" * 40
X86 = "b" * 40


def ticket_with(*hashes: str) -> bytes:
    body = bytes.fromhex("02001400") + bytes([len(hashes)])
    for digest in hashes:
        body += bytes.fromhex(digest)
    return b"prefix" + body + b"suffix"


class TicketHashTests(unittest.TestCase):
    def test_a_ticket_missing_a_slice_hash_is_rejected(self):
        self.assertEqual(MOD.missing_hashes(ticket_with(ARM, X86), [ARM, X86]), [])
        self.assertEqual(MOD.missing_hashes(ticket_with(ARM), [ARM, X86]), [X86])


if __name__ == "__main__":
    unittest.main()
