#!/usr/bin/env python3
"""Check a selected native PdfCraft CLI and print a generic headless client entry."""

import argparse
import asyncio
from contextlib import asynccontextmanager, suppress
import json
import os
from pathlib import Path
import re
import signal
import sys


class CheckError(Exception):
    pass


def configuration(executable, root, compact):
    if not executable.is_absolute() or not executable.is_file() or not os.access(executable, os.X_OK):
        raise CheckError("Select an existing executable by its absolute path.")
    if not root.is_absolute() or not root.is_dir():
        raise CheckError("Select an existing folder by its absolute path.")
    args = ["mcp", "--headless", "--root", str(root),
            "--automation-read-root", str(root), "--automation-write-root", str(root)]
    if compact:
        args.append("--compact")
    return {"command": str(executable), "args": args}


async def discover(process):
    def send(method, params, request_id=None):
        message = {"jsonrpc": "2.0", "method": method, "params": params}
        if request_id is not None:
            message["id"] = request_id
        process.stdin.write(json.dumps(message).encode() + b"\n")

    async def reply(request_id):
        try:
            response = json.loads(await process.stdout.readline())
            if (response["jsonrpc"] == "2.0" and type(response["id"]) is int and response["id"] == request_id
                    and "error" not in response and isinstance(response["result"], dict)):
                return response["result"]
        except (ValueError, KeyError, TypeError, RecursionError):
            pass
        raise CheckError(f"Invalid MCP reply to request {request_id}.")

    version = "2025-06-18"
    send("initialize", {"protocolVersion": version, "capabilities": {},
                        "clientInfo": {"name": "pdfcraft-config", "version": "1"}}, 1)
    info = await reply(1)
    server = info.get("serverInfo")
    if info.get("protocolVersion") != version or not isinstance(server, dict) or server.get("name") != "pdfcraft":
        raise CheckError("Expected a compatible PdfCraft MCP server.")
    capabilities = info.get("capabilities")
    if not isinstance(capabilities, dict) or not isinstance(capabilities.get("tools"), dict):
        raise CheckError("The server did not advertise tool discovery.")
    send("notifications/initialized", {})
    send("tools/list", {}, 2)
    tools = (await reply(2)).get("tools")
    if not isinstance(tools, list) or not tools or not all(
            isinstance(t, dict) and isinstance(t.get("name"), str) and t["name"] for t in tools):
        raise CheckError("The server did not advertise usable tools.")
    return len(tools)


@asynccontextmanager
async def launch(command):
    # Match the CLI's own startup environment without making it launch a
    # second process that inherits both pipes (including on Windows).
    env = os.environ.copy()
    env.pop("OPENSSL_IA32CAP" if os.name == "nt" else "OPENSSL_ia32cap", None)
    process = await asyncio.create_subprocess_exec(
        *command, env=env, start_new_session=os.name == "posix",
        stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.DEVNULL, limit=8 << 20)
    try:
        yield process
    finally:
        if process.returncode is None:
            with suppress(ProcessLookupError):
                if os.name == "posix":
                    os.killpg(process.pid, signal.SIGKILL)
                else:
                    process.kill()
            # A descendant may still hold stdout. Bound both the drain and
            # wait, preserving the original timeout or discovery error.
            process.stdin.close()
            with suppress(TimeoutError):
                async with asyncio.timeout(1):
                    while await process.stdout.read(65536):
                        pass
                    await process.wait()


async def check(command, args, timeout=10):
    async with asyncio.timeout(timeout):
        # A CLI without MCP can still exit successfully for 'mcp --help'.
        async with launch([*command, "mcp", "--help"]) as process:
            process.stdin.close()
            help_text = b""
            while chunk := await process.stdout.read(8192):
                help_text += chunk
                if len(help_text) > 65536:
                    raise CheckError("Unexpected CLI help output.")
            if await process.wait() or b"pdfcraft-cli mcp " not in help_text:
                raise CheckError("This CLI does not advertise MCP support.")
            flags = re.findall(rb"--[a-z-]+", help_text)
            if any(flag.encode() not in flags for flag in args if flag.startswith("--")):
                raise CheckError("This CLI lacks a required headless, file access or compact option.")
        async with launch([*command, *args]) as process:
            count = await discover(process)
            process.stdin.close()
            if await process.wait():
                raise CheckError("The MCP server exited unsuccessfully.")
            return count


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("executable", type=Path)
    parser.add_argument("--root", required=True, type=Path, help="existing folder for both reading and writing")
    parser.add_argument("--compact", action="store_true")
    options = parser.parse_args()
    try:
        entry = configuration(options.executable, options.root, options.compact)
        count = asyncio.run(check([entry["command"]], entry["args"]))
    except TimeoutError:
        parser.error("The local MCP check timed out.")
    except OSError as error:
        parser.error(f"Could not run the selected executable ({error.strerror}).")
    except CheckError as error:
        parser.error(str(error))
    print(f"Local check passed ({count} tools). No client was configured or tested.", file=sys.stderr)
    print(json.dumps({"mcpServers": {"pdfcraft": entry}}, indent=2))


if __name__ == "__main__":
    main()
