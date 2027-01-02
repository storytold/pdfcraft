#!/usr/bin/env python3
"""Check that an Apple notarization ticket lists every CDHash of a signed Mach-O.

The ArtCraft Launcher asks `codesign --verify --check-notarization -R=notarized`, which
looks the ticket up online and, by default, requires every architecture. A stapled ticket
can still list both slices after Apple's live ticket has dropped one, so membership is
checked against the ticket bytes rather than against `stapler validate` alone.
"""
from __future__ import annotations

import argparse
from pathlib import Path
import sys

HASH_LEN = 40  # SHA-256 CDHash truncated to 20 bytes, as codesign prints it


def normalize_hash(value: str) -> str:
    digest = value.strip().lower()
    if len(digest) != HASH_LEN or any(c not in "0123456789abcdef" for c in digest):
        raise ValueError(f"not a CDHash: {value}")
    return digest


def missing_hashes(ticket: bytes, required: list[str]) -> list[str]:
    missing = []
    for digest in required:
        if bytes.fromhex(digest) not in ticket:
            missing.append(digest)
    return missing


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ticket", type=Path, help="stapled Contents/CodeResources or a .ticket file")
    parser.add_argument("hashes", nargs="+", help="CDHash values that must appear in the ticket")
    args = parser.parse_args(argv)
    try:
        required = [normalize_hash(value) for value in args.hashes]
        ticket = args.ticket.read_bytes()
    except (OSError, ValueError) as err:
        print(f"error: {err}", file=sys.stderr)
        return 2
    missing = missing_hashes(ticket, required)
    if missing:
        print(
            "error: notarization ticket is missing CDHash "
            + ", ".join(missing),
            file=sys.stderr,
        )
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
