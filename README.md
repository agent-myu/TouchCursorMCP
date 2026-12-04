# TouchCursorMCP

An MCP-style bridge that lets myu (an AI agent) see and operate this Windows PC:
screenshots, per-window captures, and input injection, behind SSH-style
public-key authentication.

It is a separate companion to [TouchCursor](https://github.com/agent-myu/TouchCursor) —
TouchCursor itself stays a small, network-free touch pad. While this bridge is
running it raises an "MCP active" flag next to TouchCursor, which then yields
the cursor and shows the state in its tray.

See [SPEC.md](SPEC.md) for the design.

## Quick start

1. Run `TouchCursorMCP.exe` once — it writes a default `TouchCursorMCP.ini`
   next to itself and prints its own state to the console.
2. Add the operator's Ed25519 public key (base64) to `authorized_keys` in the ini.
3. Run it again. It listens on `127.0.0.1:8377` by default
   (set `bind` to the machine's Tailscale address to use it over a tailnet).
