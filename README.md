# TouchCursorMCP

An MCP server that lets an AI agent see and operate a Windows PC —
screenshots, per-window captures, input injection, callouts and pins —
inside a sharing scope the owner controls. Two entrances: a standard
port (8377) with SSH-style Ed25519 public-key authentication for
operators who hold a key, and a public port (8378, loopback only) with
Bearer tokens / OAuth 2.1 for standard MCP clients.

It is a separate companion to [TouchCursor](https://github.com/agent-myu/TouchCursor) —
TouchCursor itself stays a small, network-free touch pad. While this bridge is
running it raises an "MCP active" flag next to TouchCursor, which then yields
the cursor and shows the state in its tray.

See [SPEC.md](SPEC.md) for the design. AI agents connecting to it
should read [docs/FOR-AI.md](docs/FOR-AI.md) first.

## Agent skill

The `skill/` folder holds the Muse skill (SKILL.md plus the signed
client script) for operating a PC through this bridge. It is the master
copy; the operator's installed copy under `~/workspace/custom-skills/`
is refreshed from here.

## Quick start

1. Run `TouchCursorMCP.exe` from TouchCursor. It writes a default
   `TouchCursorMCP.ini` next to itself on first run and keeps running
   (the ini is the bridge's own record; you normally never edit it).
2. Register the operator's key by pairing: run `mcp-call pair` on the
   client side, compare the 6-digit code with the one shown on the PC,
   and click 許可 (approve). The bridge stores the key for you.
3. It listens on `0.0.0.0:8377` by default (set `bind` in the ini to
   `127.0.0.1` for local only, or to the machine's Tailscale address to
   restrict it to a tailnet).
