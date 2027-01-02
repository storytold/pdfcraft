#!/usr/bin/env python3
"""Exercise the setup helper with a synthetic local stdio server."""

import asyncio
import json
from pathlib import Path
import sys
import tempfile
import time
import unittest
from unittest.mock import Mock, patch

import mcp_config


def server(case, args):
    if args == ["mcp", "--help"]:
        if case != "disabled":
            print("pdfcraft-cli mcp --root --compact --automation-read-root --automation-write-root")
            if case != "old":
                print("--headless")
        return
    if case == "timeout":
        time.sleep(30)
        return
    init = json.loads(input())
    if init["method"] != "initialize":
        sys.exit(1)
    info = {"protocolVersion": init["params"]["protocolVersion"], "serverInfo": {"name": "pdfcraft"}}
    if case != "no-tools":
        info["capabilities"] = {"tools": {}}
    print(json.dumps({"jsonrpc": "2.0", "id": init["id"], "result": info}), flush=True)
    if json.loads(input())["method"] != "notifications/initialized":
        sys.exit(1)
    listing = json.loads(input())
    if listing["method"] != "tools/list":
        sys.exit(1)
    result = {"tools": [] if case == "empty" else [{"name": "list_documents"}]}
    print(json.dumps({"jsonrpc": "2.0", "id": 99 if case == "wrong-id" else listing["id"], "result": result}), flush=True)
    if sys.stdin.read() or case == "failed-exit":
        sys.exit(1)


class Configuration(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory(prefix="MCP ü ")
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve()
        self.entry = mcp_config.configuration(Path(sys.executable), self.root, compact=True)

    def check_cli(self, case, timeout=10):
        command = [sys.executable, "-B", __file__, "--server", case]
        return asyncio.run(mcp_config.check(command, self.entry["args"], timeout))

    def test_scoped_entry_and_handshake(self):
        args = json.loads(json.dumps(self.entry))["args"]
        for flag in ("--root", "--automation-read-root", "--automation-write-root"):
            self.assertEqual(args[args.index(flag) + 1], str(self.root))
        self.assertIn("--headless", args)
        self.assertIn("--compact", args)
        self.assertEqual(self.check_cli("ok"), 1)

    def test_missing_folder(self):
        with self.assertRaises(mcp_config.CheckError):
            mcp_config.configuration(Path(sys.executable), self.root / "missing", False)

    def test_reject_incompatible_or_failed_checks(self):
        for case in ("disabled", "old", "no-tools", "empty", "wrong-id", "failed-exit"):
            with self.subTest(case=case), self.assertRaises(mcp_config.CheckError):
                self.check_cli(case)

    def test_inherited_pipe_cannot_hide_a_discovery_error(self):
        async def run():
            process = Mock(returncode=None)

            async def no_eof(_size):
                await asyncio.Event().wait()

            process.stdout.read = no_eof
            with patch.object(asyncio, "create_subprocess_exec", return_value=process), patch.object(mcp_config.os, "killpg", create=True):
                async with mcp_config.launch(["synthetic"]):
                    raise mcp_config.CheckError("failed discovery")

        with self.assertRaisesRegex(mcp_config.CheckError, "failed discovery"):
            asyncio.run(asyncio.wait_for(run(), timeout=5))

    def test_stalled_server(self):
        with self.assertRaises(TimeoutError):
            self.check_cli("timeout", timeout=1)


if __name__ == "__main__":
    if sys.argv[1:2] == ["--server"]:
        server(sys.argv[2], sys.argv[3:])
    else:
        unittest.main()
