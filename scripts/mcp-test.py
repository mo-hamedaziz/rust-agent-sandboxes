"""MCP clients for task mcp:verify (ADR-0031), with the official Python MCP SDK: each client
launches `agent-cli mcp` over stdio, as any MCP host would.

    python scripts/mcp-test.py <agent-cli> <workspace>

Prints PASS/FAIL lines, and `SANDBOXES <pod> <pod> ...` for the caller to check their release.
"""
import asyncio
import sys

from mcp import ClientSession, StdioServerParameters
from mcp.client.stdio import stdio_client

CLI, WS = sys.argv[1], sys.argv[2]
failed = False
pods = []


def check(ok, what, detail=""):
    global failed
    print(("PASS " if ok else "FAIL ") + what + ("" if ok else f": {detail}"), flush=True)
    failed |= not ok


def messages(e):
    """Every message in an exception, including those grouped inside it (the SDK's task groups)."""
    inner = getattr(e, "exceptions", None)
    if inner:
        return " | ".join(messages(x) for x in inner)
    return f"{type(e).__name__}: {e}"


def params(*extra):
    return StdioServerParameters(command=CLI, args=["mcp", *extra])


def text(result):
    return "\n".join(c.text for c in result.content if getattr(c, "type", "") == "text")


async def bash(session, command):
    return text(await session.call_tool("bash", {"command": command}))


async def main():
    for part in (one_client, two_clients, named_workspace):
        try:
            await part()
        except BaseException as e:  # noqa: BLE001 - record it and go on with the next part
            check(False, f"sdk: {part.__name__} failed", messages(e))
    # Always, so the caller can check the release of what did start.
    print("SANDBOXES " + " ".join(p for p in pods if p), flush=True)


async def one_client():
    # 1. One client: tools, a command in gVisor, a file round trip.
    async with stdio_client(params()) as (r, w), ClientSession(r, w) as s:
        await s.initialize()
        names = sorted(t.name for t in (await s.list_tools()).tools)
        check(names == ["bash", "edit", "glob", "grep", "read", "write"],
              f"sdk: tools/list through agent-cli mcp ({', '.join(names)})", names)
        out = await bash(s, "uname -r; hostname; id -u")
        lines = out.splitlines()
        check("gvisor" in out and "1001" in out, "sdk: bash ran in a gVisor sandbox as uid 1001", out)
        host = next((l for l in lines if l.startswith("sandbox-")), "")
        pods.append(host)
        await s.call_tool("write", {"path": "x.txt", "content": "from the sdk\n"})
        back = text(await s.call_tool("read", {"path": "x.txt"}))
        check(back == "from the sdk\n", "sdk: write then read in /workspace", back)


async def two_clients():
    # 2. Two clients at once: two sandboxes.
    async with stdio_client(params()) as (r1, w1), ClientSession(r1, w1) as a, \
               stdio_client(params()) as (r2, w2), ClientSession(r2, w2) as b:
        await a.initialize()
        await b.initialize()
        ha, hb = (await bash(a, "hostname")).splitlines()[-1], (await bash(b, "hostname")).splitlines()[-1]
        pods.extend([ha, hb])
        check(ha != hb and ha.startswith("sandbox-") and hb.startswith("sandbox-"),
              f"sdk: two clients at once get two sandboxes ({ha}, {hb})", f"{ha} {hb}")
        seen = text(await b.call_tool("read", {"path": "x.txt"}))
        check("from the sdk" not in seen, "sdk: a new client does not see the first client's files", seen)


async def named_workspace():
    # 3. A named workspace: one client writes, the next one reads; a second one at the same time
    #    is refused.
    async with stdio_client(params("--workspace", WS)) as (r, w), ClientSession(r, w) as s:
        await s.initialize()
        await bash(s, "echo kept > note.txt")
        pods.append((await bash(s, "hostname")).splitlines()[-1])
        try:
            async with stdio_client(params("--workspace", WS)) as (r2, w2), ClientSession(r2, w2) as busy:
                await asyncio.wait_for(busy.initialize(), 60)
                refused = ""
        except BaseException as e:  # noqa: BLE001 - the SDK raises its own error types
            refused = messages(e)
        check("409" in refused or "in use" in refused,
              f"sdk: a second client on busy workspace {WS} is refused", refused or "accepted")
    async with stdio_client(params("--workspace", WS)) as (r, w), ClientSession(r, w) as s:
        await s.initialize()
        out = await bash(s, "cat note.txt")
        pods.append((await bash(s, "hostname")).splitlines()[-1])
        check("kept" in out, f"sdk: the next client on workspace {WS} finds the file", out)


asyncio.run(main())
sys.exit(1 if failed else 0)
