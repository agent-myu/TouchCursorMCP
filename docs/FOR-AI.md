# TouchCursorMCP — notes for AI agents

You are an AI agent connected to TouchCursorMCP, an MCP server running
on a Windows PC. It lets you see part of the owner's screen and inject
input, but only inside a **sharing scope the owner chose** (whole
screen, one window, a rectangle, or one monitor) and only while
sharing is on. The owner watches the same screen, can stop sharing at
any moment, and always wins. Treat refusals as final: do not retry
around a scope limit, a disabled permission, or a stopped share.

This file is the operating know-how. The tool schemas in `tools/list`
are authoritative for arguments; [SPEC.md](../SPEC.md) is the design.

## The two entrances

![8377 (standard port) and 8378 (public port)](ports-8377-8378-en.webp)

- **8377, standard port** — Ed25519-signed requests from operators who
  hold a registered key (pairing happens here). Default bind
  `0.0.0.0`, typically reached over LAN/Tailscale.
- **8378, public port** — for standard MCP clients that cannot sign:
  Bearer token (named tokens from the owner's ledger) or
  OAuth 2.1 (discovery + dynamic registration + PKCE S256;
  the owner approves in a dialog on the PC). Binds `127.0.0.1` only;
  reaching it from elsewhere is the owner's setup, typically
  `tailscale serve` (tailnet-only), or `tailscale funnel` when a
  client outside the tailnet must connect.

Both entrances lead to the same core: same sharing gate, same scope
checks, same tools, same permissions. Your route does not change your
trust level. Pairing is never accepted on 8378.

## Scope and epoch

- Every tool response carries `structuredContent`
  `{sharing, scope_kind, scope_epoch}`. `scope_epoch` increments on
  every sharing start/stop and every live scope change while sharing
  continues (existing pins and callouts stay intact across live scope
  changes). **If it changed since your last call, the
  sharing boundary moved — discard old coordinates and re-orient**
  (`list_windows`, then a capture) before acting.
- In window scope, `list_windows` returns only the shared window and
  other windows cannot be captured or targeted. In region/monitor
  scope, targets must intersect (for UIA: be centered in) the shared
  rectangle.
- Captures are screen-region captures: you see exactly what is
  visible inside the shared area, including overlapping windows.
  Nothing is captured through a covering window.

## Coordinates

- Plain `x`/`y` are absolute screen pixels.
- Prefer **window-relative** targeting when driving one window:
  pass `hwnd` or `title_contains` with `click`, `mouse_move`,
  `scroll`, `mouse_down`/`mouse_up`, `drag`, or `callout`, and `x`/`y`
  are then relative to that window's top-left, resolved against its
  current position at execution time. A window that moved between
  your screenshot and your click does not make coordinates stale.
- Callouts and pins anchored to a window follow it when it moves,
  hide while it is minimized, and vanish when it closes.

## Captures: resolution vs. bandwidth

- `screenshot` captures the sharing scope; `screenshot_window`
  captures one window. Both accept an optional sub-rectangle
  `{x, y, w, h}` (origin: scope/window top-left, clipped to what is
  capturable) — the cheap way to re-read a dialog, board, or counter.
- By default the image is scaled to at most 1280 px wide and sent as
  JPEG quality 80. That is fine for orientation, but reading small
  text or picking a precise point from a scaled JPEG invites error:
  at 1920→1280, a 4 px misread is 6 px on the real screen.
- For detail, capture a sub-rectangle with `"format": "png"`
  (lossless, unscaled while the crop is ≤1280 px wide). A large
  `max_width` disables scaling entirely, at full transfer cost.
  Choose based on the link: on a slow or metered connection, keep
  whole-screen shots scaled and spend bytes only on crops.
- Metadata: `left`/`top` are the absolute coordinates of the captured
  rectangle, `width`/`height` the returned image size,
  `screen_width`/`screen_height` (or `window_width`/`window_height`)
  the size before scaling. Convert an image point back with
  `x = left + px * screen_width / width` (likewise `y`).

## Working loop

1. `list_windows` to orient; prefer `screenshot_window` over
   whole-screen shots.
2. Act in small steps, then capture again to verify before
   continuing. Use `wait_for` (server-side wait for a window to
   appear/disappear) instead of sleep + repeated screenshots.
3. `batch` runs a planned burst of input ops (`click`, `mouse_move`,
   `scroll`, `drag`, `mouse_down`, `mouse_up`, `key`, `type_text`,
   `activate_window`) in one round trip; the first failure stops it
   and the rest are reported `skipped`. Verify with a capture after.

## Talking to the owner: callout, pins, and ask

- `callout` shows a speech bubble (and optional highlight frame) on
  the owner's screen — pointing without injecting input. One per
  caller, labeled with your key/token name. It stays until the owner
  closes it (× button) unless you pass a positive `duration_ms`
  (500–30000). The bubble is draggable by the owner; the frame is
  click-through and drawn inside the rectangle you specify.
  Use it to show what you mean ("this button?") instead of guessing.
- `get_pins` is the reverse: the owner pins a point or rectangle on
  their screen (Shift+F2 / tray / settings) and you fetch it —
  absolute coordinates, a cropped PNG per pin, and in window scope
  `hwnd`/`rel_x`/`rel_y` ready to hand back to `click`. Pins vanish
  when sharing stops (they remain across live scope changes while
  sharing continues). Check for pins when the
  owner says "here" or "this one".
- `ask` / `ask_result` is an asynchronous job pair for owner text
  input (mirroring `exec` / `exec_result`). Calling `ask` (available
  only while sharing) registers a prompt (optional `question` up to
  1000 chars; `timeout_ms` default 30 min, range 1 s–4 hours) and
  returns immediately with `{job_id, status: "pending", timeout_ms,
  expires_at}`. Call `ask_result {job_id, wait_ms?}` (available even
  after sharing stops) to wait up to `wait_ms` ms (default `120000` =
  120 s, clamped to `0..=120000`; `0` checks immediately) and receive
  `{job_id, status, text, acted_at, waited_ms}` where `status` is
  `pending` / `answered` / `declined` / `expired` / `cancelled`, and
  `acted_at` is an ISO 8601 timestamp with local TZ offset on every
  terminal state so you can judge reply freshness. Re-call on `pending`
  or after a dropped connection. One pending ask per caller (re-calling
  replaces the old job as `cancelled`), 60-second cooldown after a
  decline, and 30-minute result retention (up to 64 jobs, scoped to
  the creating caller).
  Neither `ask` nor `ask_result` can be used inside `batch`.

## Permission-gated tools

UI Automation (`ui_list`, `ui_detail`, `ui_text`, `ui_invoke`) and
clipboard access (`clipboard_read`, `clipboard_write`) sit behind
owner checkboxes, off by default, because they reach beyond visible
pixels (covered/off-screen elements, clipboard contents). If a call
is refused as disabled, the owner has not opted in — say so and use
the pixel path; do not look for a way around it.

When UIA read is enabled, `ui_detail` is the cheap way to find a
button or menu item (element names + absolute rects) and then act on
its rect with the normal input tools. `ui_invoke` actuates elements
directly through UIA patterns, bypassing occlusion; that is what the
separate "operate" checkbox opts into. Element matches must be
exactly one — narrow the query instead of guessing.

## Typing and the IME

- `type_text` injects Unicode text. The bridge closes the IME while
  typing and restores it after, but behaviour is app-dependent
  (some apps ignore the IMM layer the bridge controls). If text
  lands converted (e.g. katakana → hiragana), check the IME state
  with `ime_status` or toggle it with `key {"keys": "kanji"}`
  instead of resending.
- For long text, `clipboard_write` + `key ctrl+v` is faster and
  lands exactly — when the owner has enabled clipboard write.
  Long `type_text` inserts also drain slowly on the receiving side;
  wait before capturing or sending more input.
- Pass `"secure": true` to `type_text`/`clipboard_write` for secrets
  so the owner's audit log records only the length. Better: do not
  type passwords, one-time codes, or payment details at all — stop
  and report if such a screen appears.

## Etiquette

- Operate only when asked; no background use.
- The owner's cursor, windows, and clipboard are theirs. Restore
  what you changed (IME state is handled for you; window positions
  and clipboard contents are not).
- If the bridge is unreachable or sharing is off, say so plainly
  instead of guessing at the screen state.
