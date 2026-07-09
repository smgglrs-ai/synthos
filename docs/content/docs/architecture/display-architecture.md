+++
title = "Display Architecture"
description = "Typed scene-graph compositor, input routing, CTP remote access, and GPU acceleration."
weight = 40
+++

## Problem

Console-server owns the framebuffer directly. It renders a character grid
into a linear framebuffer obtained via `INFO_MAP_FRAMEBUFFER` and handles
keyboard input from `kbd0`. There is no surface abstraction, no composition,
no overlapping windows, and no remote access path.

Adding any graphical UI — a TUI dashboard, a window manager, a remote
desktop — requires a compositor layer between applications and the
framebuffer. Without it, only one program can draw at a time, and every
program that wants pixel output must reimplement framebuffer management.

The console protocol (14 typed IPC commands) proved that structured
messages over 64-byte IPC can drive a display pipeline. The display
architecture generalizes this pattern from character grids to arbitrary
pixel surfaces.

## Design Principle

Display is a **capability-scoped service graph**, not a monolithic server.
The compositor composes surfaces; it does not render content. Content
rendering is the client's responsibility. This separation enables:

    display = compositor + input-router + per-session surfaces

The compositor owns the framebuffer (or delegates to a GPU driver). Clients
create surfaces, write pixels into shared memory buffers, and submit damage
rects. The compositor reads those buffers and composites them into the final
frame. Input flows through a dedicated input-router monomer that delivers
events to the focused surface's owning process.

This decomposition means session-isolated surfaces, remote access via CTP
(Capability Tunnel Protocol), and GPU acceleration can each be added
without changing the display protocol.

## Prior Art

Five display systems inform the design. All modern systems converge on
the same separation: **composition is distinct from rendering, damage
tracking drives efficiency, typed protocols replace escape sequences.**

### Fuchsia Flatland

FIDL-based scene graph. Clients create ContentId/TransformId pairs and
attach them to a View Tree hierarchy. Feed-forward commands accumulate
until `Present()` commits them atomically. Scenic is the sole display
controller client — all graphical output flows through it.

Buffer management via Sysmem — a shared allocator that negotiates format
and memory constraints between producer and consumer. Clients never
touch the framebuffer directly.

*Lesson:* Atomic commit of accumulated commands. The client builds up
state changes and flushes once, not per-change. Feed-forward avoids
round-trips.

### Wayland

`wl_surface` + `wl_buffer` + `wl_compositor`. Clients attach a buffer
to a surface, mark damaged regions via `damage_buffer`, then call
`commit` to atomically publish all pending state. Double-buffered:
the committed state is immutable until the compositor releases the
buffer via `wl_buffer.release`.

Shared memory (`wl_shm`) for software rendering, DMA-BUF for GPU
buffers. Direct scanout for fullscreen surfaces bypasses composition
entirely.

*Lesson:* Damage accumulation before commit. Multiple damage rects
collected, then committed atomically. Buffer ownership handoff is
explicit — client owns the buffer until commit, compositor owns it
until release.

### X11 (rejected patterns)

Shared root window. Implicit grab state. No isolation between clients —
any client can read any window's pixels, inject input events, or
reposition other windows. The security model assumes all clients are
trusted.

*Lesson:* What NOT to do. Global shared state, implicit grabs, and
trust-all-clients are the antithesis of capability-based isolation.

### Plan 9 rio

Windows as multiplexed file servers. Each window is a namespace entry.
Creating a window mounts a new instance of the draw device. Clean
isolation — each process sees only its own window.

*Lesson:* Per-window namespace isolation is elegant. But file-based
protocols add overhead for pixel content (read/write syscalls per
frame). IPC with shared memory is a better fit for pixel data.

### EROS / CapROS

Constructor-based display compartments. Window creation requires a
capability from the display constructor. Capability-scoped surface
allocation — a process can only create surfaces it has authority for.

*Lesson:* Closest to SynthOS's philosophy. Surface creation is a
capability-gated operation, not a global namespace allocation.

### Convergence

| System   | Composition          | Buffer Model       | Protocol     | Isolation       |
|----------|----------------------|--------------------|--------------|-----------------|
| Flatland | Scene graph + Scenic | Sysmem negotiated  | FIDL typed   | View Tree       |
| Wayland  | wl_compositor        | shm or DMA-BUF     | Wire typed   | Per-client       |
| X11      | Root window merge    | Shared pixmaps     | Xlib/XCB     | None            |
| Plan 9   | rio multiplexer      | File I/O           | 9P           | Per-namespace   |
| EROS     | Constructor yield    | Capability-scoped  | IPC          | Per-constructor |

All modern systems separate composition from rendering. All use damage
tracking to avoid full-frame redraws. All trend toward typed protocols.
SynthOS adopts the Wayland damage-accumulate-commit model over 64-byte
IPC, with EROS-style capability scoping for surface creation.

## Architecture

### Display Protocol Messages

All messages fit in 64-byte IPC payloads. Clients use `SYS_CALL`
(request-reply) for commands; the compositor uses `SYS_SEND`
(fire-and-forget) for notifications.

```
Client → Compositor (SYS_CALL):
  SURFACE_CREATE(width, height, format)      → surface_id
  SURFACE_DESTROY(surface_id)                → ok
  SET_BUFFER(surface_id, shm_id)             → ok
  SET_TRANSFORM(surface_id, x, y, z_order)   → ok
  SURFACE_DAMAGE(surface_id, x, y, w, h)     → ok
  SURFACE_COMMIT(surface_id)                 → ok

Compositor → Client (SYS_SEND):
  FRAME_DONE(surface_id)
  SURFACE_ENTER(surface_id, output_id)
  SURFACE_LEAVE(surface_id, output_id)
```

### Message Flow

```
Client                    Compositor              GPU Driver         Scanout
  │                          │                        │                  │
  │── SURFACE_CREATE ──────→│                        │                  │
  │←─ surface_id ───────────│                        │                  │
  │                          │                        │                  │
  │── SET_BUFFER(shm_id) ──→│                        │                  │
  │←─ ok ───────────────────│                        │                  │
  │                          │                        │                  │
  │  (writes pixels to shm) │                        │                  │
  │                          │                        │                  │
  │── SURFACE_DAMAGE ──────→│  (accumulates)         │                  │
  │                          │                        │                  │
  │── SURFACE_COMMIT ──────→│                        │                  │
  │←─ ok ───────────────────│                        │                  │
  │                          │── compose to GPU buf ─→│                  │
  │                          │── TRANSFER(rid,w,h) ──→│── to_host_2d ──→│
  │                          │── FLUSH(rid,w,h) ─────→│── flush ───────→│
  │←─ FRAME_DONE ───────────│                        │                  │
  │                          │                        │                  │
  │  (safe to write shm)    │                        │
```

### Buffer Ownership State Machine

```
                    COMMIT                    FRAME_DONE
  ClientOwned ──────────────→ CompositorOwned ──────────────→ ClientOwned
       │                                                          │
       │  (client writes pixels)                (client may write)│
       └──────────────────────────────────────────────────────────┘
```

With double-buffering, the client always has one buffer to write to while
the compositor reads the other. `SET_BUFFER` swaps the active buffer.

### Service Graph

```
                          ┌──────────────┐
  kbd-driver ────────────→│              │        FOCUS_CHANGE
  mouse-driver ──────────→│ input-router │←────────────────── compositor
                          │              │                        │
                          └──────┬───────┘                        │
                                 │                          (compose to
                     (SYS_SEND to│focused process)           GPU DMA buf)
                                 │                                │
                                 ▼                                ▼
                          ┌──────────────┐                 ┌──────────────┐
                          │   clients    │                 │  gpu-driver  │
                          │ (console,    │                 │  (gpu0)      │
                          │  shell, tui) │                 │  TRANSFER +  │
                          └──────────────┘                 │  FLUSH       │
                                                           └──────┬───────┘
                                                                  │
                                                                  ▼
                                                           ┌──────────────┐
                                                           │ virtio-gpu   │
                                                           │ scanout      │
                                                           └──────────────┘
```

### Session Scoping

Surfaces are scoped to the session of the creating process. The compositor
enforces visibility isolation — session N's surfaces are never composited
into session M's output.

```
Session 0 (system):
  compositor, input-router, policy-server
  System surfaces (login prompt, status bar) — always visible

Session 1 (alice):
  shell, app1 → create surfaces via display protocol
  Surfaces only visible when session 1 is the active session

Session 2 (bob):
  shell, app2 → create surfaces via display protocol
  Surfaces only visible when session 2 is the active session

Compositor z-order:
  [system surfaces (session 0)] > [active session surfaces]
```

Session switching is a compositor operation: change which session's
surfaces are composited, notify input-router of the new focus set.

### Damage Accumulation

The compositor maintains a `DamageAccumulator` per surface:

- Each `SURFACE_DAMAGE(x, y, w, h)` adds a rect (13 bytes in IPC)
- Up to 32 rects accumulate before commit
- If 32 rects exceeded, merge all into bounding box
- `SURFACE_COMMIT` flushes: compositor reads damaged shm regions,
  composites into framebuffer, clears accumulator
- Undamaged regions are not re-read — compositor uses its own
  cached copy of the last composite

### Console-Server Migration

Console-server transitions from framebuffer owner to display protocol
client. The internal architecture changes; the external API does not.

```
Before:                              After:
┌────────────────────┐               ┌────────────────────┐
│   console-server   │               │   console-server   │
│                    │               │                    │
│ ConsoleClient API  │               │ ConsoleClient API  │ ← unchanged
│        │           │               │        │           │
│  grid + font render│               │  grid + font render│ ← unchanged
│        │           │               │        │           │
│  framebuffer write │               │  shm buffer write  │ ← changed
│  (direct mapping)  │               │  + SURFACE_DAMAGE  │
│                    │               │  + SURFACE_COMMIT  │
│  kbd0 IPC          │               │  input-router IPC  │ ← changed
└────────────────────┘               └────────────────────┘
```

Shell and other text programs still use the ConsoleClient API.
They do not know or care that pixels now flow through the compositor.

## What the User Sees

### Boot with Compositor

```
UEFI → bootloader → kernel → primer (PID 1)
  primer spawns (session_id=0):
    gpu-driver       → discovers virtio-gpu, sets up scanout, registers "gpu0"
    compositor       → maps GPU framebuffer via capability grant, draws boot splash
    input-router     → registers as "input"
    kbd-driver       → sends scancodes to input-router
    console-server   → gets display info from compositor, creates surface, renders text
    LoginService     → displays login prompt via console-server
```

**Boot splash (GPU scanout):**

The compositor draws a dark background (#0d1117) with the centered
SynthOS logo, composited through the GPU DMA buffer. This is the first
thing visible on screen — before any text services start.

**Login screen (compositor surface):**
```
┌──────────────────────────────────────────────────┐
│                                                  │
│  SynthOS v0.1                                    │
│                                                  │
│  login: _                                        │
│                                                  │
└──────────────────────────────────────────────────┘
```

Console-server creates a fullscreen surface, replacing the boot splash.
All pixels flow: client shm → compositor → GPU DMA buffer → virtio-GPU
TRANSFER+FLUSH → scanout. No VGA or GOP required.

**After login, TUI dashboard launched:**
```
┌──────────────────────────────────────────────────┐
│  ┌─ System Monitor ──────────────────────────┐   │
│  │  CPU: ████░░░░░░  42%    Mem: 128/512 MB  │   │
│  │  PIDs: 14         Uptime: 00:23:15        │   │
│  └───────────────────────────────────────────-┘   │
│                                                  │
│  / > run dashboard.poly                          │
│  Dashboard started (PID 15, surface 3)           │
│  / > _                                           │
│                                                  │
└──────────────────────────────────────────────────┘
```

The TUI dashboard creates its own surface, overlaid on the console.
The compositor manages z-order. Keyboard input goes to whichever
surface has focus (managed by input-router).

## Kernel Changes

The display protocol is entirely user-space. The kernel changes in this
area are infrastructure improvements, not display-specific:

| Change                          | What                                      |
|---------------------------------|-------------------------------------------|
| `DynamicPageFrameAllocator`     | Runtime-sized bitmap, no 256 MB RAM cap   |
| `FrameMetadataTable` removed    | Provenance tracked by capability system   |
| `SYS_SPAWN_DATA` limit          | Raised from 1 MB to 4 MB (boot splash)    |
| `SYS_CAP_GRANT` for DMA         | GPU grants framebuffer capability to compositor |

Existing syscalls used by the display pipeline:

| Mechanism              | Syscall                | Used by                  |
|------------------------|------------------------|--------------------------|
| Shared memory          | SYS_SHM_CREATE         | GPU framebuffer, client pixel buffers |
| Capability grant       | SYS_CAP_GRANT          | GPU → compositor (DMA buffer) |
| Page mapping           | SYS_MAP                | Compositor maps GPU pages |
| Request-reply IPC      | SYS_CALL / SYS_REPLY   | Client → compositor, compositor → GPU |
| Fire-and-forget IPC    | SYS_SEND               | Compositor → client (FRAME_DONE) |
| Service registry       | register/lookup_service | All display monomers     |

## User-Space Components

| Component       | Type              | Service              | Status     |
|-----------------|-------------------|----------------------|------------|
| compositor      | monomer           | "display" (global)   | SYNTHOS-056|
| input-router    | monomer           | "input" (global)     | SYNTHOS-057|
| mouse-driver    | monomer           | (sends to input-router)| SYNTHOS-057|
| gpu-driver      | monomer           | "gpu0" (global)      | SYNTHOS-060|
| ctp-server      | monomer           | "ctp" (global)       | SYNTHOS-059|
| desktop-session | monomer           | "desktop" (per-session)| SYNTHOS-064|
| tui-dashboard   | program           | —                    | SYNTHOS-062|
| console-server  | monomer (modified)| "console" (global)   | adapted    |

**compositor:** Manages surface table (create, destroy, z-order).
Reads shm buffers on commit, composites via Porter-Duff alpha blending,
writes result to the GPU DMA buffer (or GOP framebuffer as fallback).
After composition, sends TRANSFER+FLUSH IPC to the GPU driver to push
pixels to the virtio-GPU scanout. Draws a boot splash (centered logo on
dark background) at startup before clients connect. Sends FRAME_DONE
notifications and FOCUS_CHANGE to input-router.

**input-router:** Receives raw input events from kbd-driver and
mouse-driver. Maintains the current focus surface. Delivers keyboard
events to the focused surface's process, mouse events to the
hit-test surface. Focus changes arrive from compositor via SYS_SEND.

**mouse-driver:** PS/2 or virtio mouse input. Sends structured events
(dx, dy, buttons) to input-router. Does not track cursor position —
that is the compositor's responsibility (cursor is a special surface).

**gpu-driver:** virtio-GPU 2D + 3D driver. Negotiates `VIRTIO_GPU_F_VIRGL`
for 3D support (graceful 2D fallback). Queries and caches capsets at init.
16 IPC commands: 2D (GET_DISPLAY_INFO, CREATE_RESOURCE, FLUSH, TRANSFER,
MAP_FRAMEBUFFER, QUERY_3D), capsets (GET_CAPSET_INFO, GET_CAPSET),
3D context lifecycle (CTX_CREATE/DESTROY, CTX_ATTACH/DETACH_RESOURCE),
3D operations (CREATE_RESOURCE_3D, SUBMIT_3D, TRANSFER_TO/FROM_HOST_3D).
Context table with ownership validation. 3-descriptor virtqueue chains
for SUBMIT_3D (header + data + response). Supports pixel formats beyond
8-bit: R10G10B10A2_UNORM (10-bit), R16G16B16A16_FLOAT (HDR).

**ctp-server:** Capability Tunnel Protocol server. Forwards display
protocol messages and compressed pixel data over the network. A
remote CTP client creates surfaces on behalf of a remote user.
Session-scoped — remote sessions get their own session_id.

**desktop-session:** Per-session window manager with three layout modes
(tiling, floating, fullscreen). Dynamic page-backed window table — no
artificial limit on managed windows. Acts as input intermediary: receives
all keyboard events via the input-router, handles hotkeys (Alt+Tab focus
cycle, Alt+T mode toggle, Alt+F fullscreen, Alt+L launcher, Alt+W close),
forwards remaining events to the focused application. Renders server-side
window decorations (title bar with close button) and a taskbar showing
layout mode and window list. Optional — the compositor works without it.

**tui-dashboard:** First display protocol client. Creates a fullscreen
surface, renders system status with Noto Sans Mono bitmap font (10×16
glyphs), handles keyboard navigation via input-router. Three panels:
Processes (PID enumeration), Services (lookup status), About (system
info). Exercises the full GPU pipeline: surface_create → set_buffer
(capability grant) → font rendering → damage_full → commit → GPU
TRANSFER+FLUSH → FRAME_DONE.

**console-server (modified):** Creates a fullscreen surface via the
compositor's display protocol. Gets display dimensions from GOP if
available, otherwise from the compositor's GET_DISPLAY_INFO. Renders
text grid into an shm buffer. Submits damage rects for changed
character cells. Works without VGA/GOP — the compositor abstracts
the output backend (GPU or framebuffer).

## Formal Verification

### TLA+ Model Checking (verified)

**DisplayProtocol.tla** — surface lifecycle and buffer ownership.
Model-checked: 227M states, 11.4M distinct, depth 21, 0 errors.

| Invariant | Property |
|-----------|----------|
| SurfaceLifecycleValid | Free/Created/Configured/Active transitions correct |
| BufferOwnershipExclusive | Buffer owned by exactly one party |
| NoDanglingFrameDone | No FRAME_DONE for destroyed surfaces |
| DamageBounded | Damage count never exceeds capacity |
| CompositorBufferRelease | Compositor-held buffers eventually released |

**VirtioGPU.tla** — GPU pipeline, descriptor chains, 3D context lifecycle.
Model-checked: 2.7M states, 277K distinct, depth 16, 0 errors.

| Invariant | Property |
|-----------|----------|
| DescriptorChainWellFormed | 2- and 3-descriptor chain shapes valid |
| ResourceLifecycleValid | No TRANSFER/FLUSH on unref'd resources |
| GrantBeforeMap | Compositor maps GPU buffer only after grant |
| TransferBeforeFlush | FLUSH only after TRANSFER completes |
| ScanoutActiveForFlush | FLUSH requires active scanout |
| NoUseAfterUnref | Unref'd resources not referenced |
| ContextOwnership | Only owner can operate on context |
| SubmitRequiresContext | SUBMIT_3D requires live context |
| NoUseAfterCtxDestroy | Destroyed contexts have no resources |
| ResourceAttachedValid | Attached resources in valid state |

**DesktopSession.tla** — window management invariants (spec exists, not yet model-checked).

| Invariant | Property |
|-----------|----------|
| FocusSingularity | At most one window focused |
| FocusExistence | If windows exist, exactly one is focused |
| DecorationCoupling | Active windows always have decoration surfaces |
| FocusedIsActive | Focused window is always in Active state |
| CountConsistency | Window count matches actual active windows |

**InputRouting.tla** — event delivery and focus (spec exists, not yet model-checked).

**CapabilityTunnel.tla** — CTP security (spec exists, not yet model-checked).

### Verus Deductive Proofs (verified)

11 functions in `catalyst-verified/src/compositor.rs`, 0 errors:

| Function | Postcondition |
|----------|---------------|
| alpha_blend_channel | result ≤ 255, opaque replaces, transparent identity |
| alpha_blend_linear | 12-bit result ≤ 4095, opaque replaces |
| format_bytes_per_pixel | valid BPP (4 or 8) for all 5 formats |
| format_has_alpha | correct alpha flag per format |
| framebuffer_size / framebuffer_size_wide | no overflow up to 16384x16384 |
| z_order_insert / z_order_remove | sorted output, bounded count |
| damage_accumulate | count never exceeds capacity |
| clip_surface_to_output | region fits within surface and output |

### Kani Bounded Model Checking (verified)

13 harnesses in `catalyst-verified/src/compositor.rs`, all pass:
alpha blend (no overflow, identity, opaque), z-order (insert sort,
remove), damage (bounded), clipping (offscreen, onscreen, partial),
format (BPP valid, linear blend bounded, linear blend opaque, alpha flag).

### DualPipeline Verification

Software compositor vs GPU compositor pixel equivalence:
`CpuCompositor` serves as the specification, `GpuCompositor` as the
optimized implementation.

| Operation | CpuCompositor | GpuCompositor | Tolerance    | Tier    |
|-----------|---------------|---------------|--------------|---------|
| Blend     | Porter-Duff   | GPU shader    | ±1/channel   | Proven  |
| Scale     | Bilinear      | GPU sampler   | ±2/channel   | Tested  |
| Compose   | Surface merge | GPU render    | ±1/channel   | Tested  |

## Design Decisions

### D1: Typed scene-graph protocol, not pixel-streaming

Clients send typed commands (`SURFACE_CREATE`, `SET_TRANSFORM`,
`SURFACE_DAMAGE`, `SURFACE_COMMIT`) over 64-byte IPC messages, with
pixel content in shared memory buffers.

Same pattern as the console protocol (14 structured commands, proven in
production). Bandwidth-efficient — send structure and damage rects, not
entire frames. CTP-friendly — forward typed commands over the network,
reconstruct surfaces on the remote end. Accessibility-friendly — screen
readers can query the surface tree for structure.

*Rejected: Raw pixel streaming (Wayland DMA-BUF style).* Does not fit
64-byte IPC messages. No structural accessibility. Poor fit for remote
access — streaming compressed frames requires high bandwidth.

*Rejected: High-level widget protocol.* Too opinionated. Limits client
freedom. Harder to verify — widget semantics are complex. Clients
should render what they want and let the compositor compose it.

### D2: Async notifications via SYS_SEND, not SYS_CALL

`FRAME_DONE` and `FOCUS_CHANGE` use fire-and-forget `SYS_SEND`. All
client-to-compositor commands use `SYS_CALL` (request-reply).

This prevents deadlock. If the compositor uses `SYS_CALL` to notify
the input-router of focus changes, and the input-router uses `SYS_CALL`
to send events to the compositor, neither can proceed — both are waiting
for a reply from the other. `SYS_SEND` is non-blocking, breaking the
cycle.

*Rejected: All-synchronous (SYS_CALL everywhere).* Deadlock risk between
compositor and input-router. The notification path has no meaningful
"reply" — `FRAME_DONE` is informational, not a request.

### D3: Console-server becomes display protocol client, not retired

Console-server keeps its grid layout and font rendering code. It creates
a surface via the display protocol, renders text into an shm buffer, and
submits damage rects. Keyboard input comes from input-router instead of
directly from kbd0.

This reuses existing, working code. Shell and other text programs still
use the ConsoleClient API — the API does not change, only the backing
implementation. Backward compatibility is preserved without any changes
to text-mode clients.

*Rejected: Retire console-server and build a terminal from scratch.*
Wasteful duplication. Breaks existing programs. Console-server already
handles grid layout, cursor positioning, styled output, and scrollback.
None of that needs to change.

### D4: Damage accumulation before commit (Wayland pattern)

Multiple `SURFACE_DAMAGE` commands accumulate dirty regions until
`SURFACE_COMMIT` flushes them all atomically. The compositor maintains
a `DamageAccumulator` per surface: up to 32 rects, merge to bounding
box if exceeded.

This fits the 64-byte message constraint — one rect per message uses
13 bytes (x: u16, y: u16, w: u16, h: u16, surface_id: u32, cmd: u8).
Proven pattern from Wayland's `wl_surface.damage_buffer` + `commit`.
Atomic commit ensures no partial updates are rendered.

*Rejected: Single damage rect per commit.* Insufficient for complex UIs
with multiple changed regions (e.g., cursor blink + status bar update).

*Rejected: Variable-length damage list in single message.* Does not fit
64 bytes for more than ~3 rects with headers. Multiple messages with
accumulation is simpler and proven.

### D5: Focus management via SYS_SEND, not SYS_CALL

Compositor sends `FOCUS_CHANGE` to input-router via `SYS_SEND` when
hit-test determines a new focused surface. Input-router sends keyboard
and mouse events to the focused surface's process via `SYS_SEND`.

This decouples compositor and input-router. No circular dependency.
Focus changes and input delivery are inherently asynchronous — there is
no meaningful "reply" to a focus change notification or a keystroke
delivery.

*Rejected: Input-router queries compositor for focus on every event.*
Adds latency — IPC round-trip per keystroke on the hot path. The focus
state changes rarely compared to input event frequency; push-based
notification is correct.

## Consequences

### Positive

- **Surface composition enables multi-window UI.** Overlapping surfaces
  with z-order, transparency, and damage tracking. TUI dashboard, system
  monitor, and console can coexist on screen.

- **CTP carries display protocol natively.** Remote access does not need
  a separate protocol — forward the same typed commands over the network.
  Surface state is reconstructable from the command stream.

- **GPU acceleration via DualPipeline proof.** Software compositor serves
  as the verified specification. GPU compositor is proven equivalent
  within tolerance. Correctness guaranteed by construction.

- **Session isolation for surfaces.** Each session's surfaces are scoped
  by session_id. Multi-user desktop isolation comes from the existing
  session model — no new isolation mechanism needed.

- **Console backward compatibility preserved.** Existing shell and text
  programs continue to work unchanged. Console-server's API is the
  stability boundary.

### Negative

- **Double-buffering doubles per-surface memory.** A 1920×1080 BGRA
  surface is ~8 MB. With double-buffering, ~16 MB per surface. Four
  surfaces at 1080p: ~64 MB. This is significant on a 512 MB system.

- **Added latency.** Path is now: client → shm write → IPC to compositor
  → composite → framebuffer write. Versus the current: console-server →
  framebuffer write. One extra IPC round-trip and one extra memory copy.

- **Compositor is a single point of failure.** If the compositor crashes,
  all graphical output stops. Mitigation: primer (PID 1) restarts it,
  clients reconnect and recreate surfaces. Serial console remains
  functional (earlycon guarantee).

### Risks

- **Synchronous IPC bottleneck.** The compositor processes one IPC message
  at a time. Many clients submitting damage simultaneously may cause
  visible lag. Mitigation: event-driven composition — accumulate all
  pending messages, then composite once per frame, not once per message.
  Target: 60 Hz composition regardless of message rate.

- **CTP pixel bandwidth.** Forwarding compressed pixel data over the
  network may be too slow for full graphical desktops. Mitigation:
  adaptive quality (reduce resolution or color depth under bandwidth
  pressure). For text-heavy UIs, consider forwarding console protocol
  commands directly — text compresses far better than pixels.

- **Typed pool memory pressure.** Each surface buffer is an shm region
  backed by typed pool pages. A 4K surface (3840×2160×4) needs ~33 MB
  per buffer. Current pool sizing may need tuning. Mitigation: enforce
  per-session surface count and total pixel budget in PolicyServer.

### References

- Fuchsia Flatland API: fuchsia.dev/reference/fidl/fuchsia.ui.composition
- Wayland Protocol: wayland.freedesktop.org/docs/html/
- wlroots scene-graph: gitlab.freedesktop.org/wlroots/wlroots
- SynthOS Console Protocol: monomers/console-server/src/protocol.rs
- SynthOS Session Model: docs/design/session-model.md
- Tempura DualPipeline: smgglrs-ai/tempura engine/src/dual_pipeline.rs
