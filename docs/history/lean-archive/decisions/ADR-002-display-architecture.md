# ADR-002: Display Architecture

**Status:** Accepted
**Date:** 2026-06-24
**Phases:** SYNTHOS-055 through SYNTHOS-064

---

## Context

SynthOS has a console-server monomer that renders text to a GOP framebuffer via a typed IPC protocol (14 commands, 64-byte messages). The console-server writes pixels directly to the framebuffer, which works for a single text terminal but cannot support graphical UIs, multi-window composition, remote access, or GPU acceleration.

A display architecture is needed to bridge the gap between the current single-surface text console and a composited graphical desktop. This decision covers the display protocol, compositor design, input routing, service graph boot, and the migration path for the existing console-server.

---

## Decisions

### D1: Typed scene-graph display protocol

**Decision:** Display commands are typed IPC messages (SURFACE_CREATE, SET_TRANSFORM, DAMAGE, COMMIT) with pixel content in shared memory buffers. Not pixel streaming, not widget protocol.

**Rationale:**

- Same pattern as the existing console protocol (14 commands, 64-byte messages). The display protocol extends this model to graphical surfaces without changing the IPC infrastructure.
- Bandwidth-efficient for remote access: CTP sends structural commands (surface create, transform, damage rects), not raw pixel frames. A surface move is one 64-byte message, not a full frame retransmission.
- Structural accessibility: screen readers query the surface tree directly (surface ID, position, z-order, metadata) instead of parsing pixel content. Accessibility is a property of the protocol, not a bolt-on.
- All commands fit the existing 64-byte IPC message constraint. Pixel data lives in shared memory buffers, referenced by SHM handle in the command message.

**Rejected alternative:** Raw pixel streaming (SPICE/RDP style). No structural information available to the compositor or accessibility layer. Poor fit for management UIs where surface structure matters. Doesn't leverage the capability model (no per-surface access control on a pixel stream).

**Rejected alternative:** High-level widget protocol. Too opinionated — limits client rendering freedom, requires maintaining a widget set, and is much harder to formally verify (widget state machines vs. surface geometry).

### D2: Asynchronous compositor notifications (SYS_SEND, not SYS_CALL)

**Decision:** FRAME_DONE (compositor to client) and FOCUS_CHANGE (compositor to input-router) use fire-and-forget SYS_SEND. Client-to-compositor commands use SYS_CALL (request-reply).

**Rationale:**

- Prevents deadlock between compositor and input-router. If both use SYS_CALL to communicate with each other, neither can proceed when both are waiting for the other's reply. SYS_SEND is non-blocking — the sender continues immediately.
- FRAME_DONE is advisory (client may start next frame, or not). No reply needed. Making it synchronous would serialize rendering across all clients.
- FOCUS_CHANGE is a notification, not a request. The input-router updates its routing table and continues. No response is required.
- Client-to-compositor commands (SURFACE_CREATE, COMMIT) remain SYS_CALL because clients need confirmation (surface ID allocation, commit acknowledgment).

**Rejected alternative:** All-synchronous (SYS_CALL everywhere). Creates circular dependency: compositor calls input-router for focus query, input-router calls compositor for surface lookup. Under concurrent input and composition, both block waiting for each other. Classic dining philosophers.

### D3: Console-server becomes display protocol client (not retired)

**Decision:** Console-server retains its grid/font rendering code. Instead of writing to the framebuffer directly, it creates a display surface, renders text into a shared memory buffer, and submits frames via the display protocol.

**Rationale:**

- Reuses working code (~400 lines of grid layout, font rendering, cursor management). The rendering logic is identical — only the output target changes (shm buffer instead of raw framebuffer).
- Shell and other text programs keep using the ConsoleClient API unchanged. The migration is invisible to console clients.
- Keyboard input switches from direct kbd0 port reads to the input-router, but ConsoleClient abstracts this — existing programs call the same receive-input IPC.
- Console-server becomes one surface among many, composited like any other. Text terminals get multi-window, z-ordering, and remote access for free.

**Rejected alternative:** Retire console-server and build a terminal emulator from scratch on top of the display protocol. Wasteful — discards working, tested code. Breaks all existing programs that use ConsoleClient. No benefit over adapting the output path.

### D4: Damage accumulation before commit

**Decision:** Multiple SURFACE_DAMAGE IPC messages accumulate dirty regions per surface. SURFACE_COMMIT flushes atomically. The compositor maintains a DamageAccumulator (max 32 rects, merges to bounding box when exceeded).

**Rationale:**

- Fits the 64-byte IPC message constraint: one damage rect per message (x, y, width, height = 16 bytes of payload). Clients send as many SURFACE_DAMAGE messages as needed, then one SURFACE_COMMIT.
- Same pattern as Wayland's wl_surface.damage_buffer + commit. Proven model for batching partial updates.
- Atomic commit prevents partial rendering: the compositor never reads a half-updated buffer. Double-buffering (client writes buffer A while compositor reads buffer B) ensures tear-free composition.
- 32-rect cap with bounding-box fallback bounds compositor memory usage. A client damaging 33 small regions gets one merged rect — slightly more pixels composited, but bounded memory and O(1) merge.

**Rejected alternative:** Single damage rect per commit. Forces clients to compute the bounding box of all changes themselves. Wastes compositor work on unchanged pixels within the box. Multiple fine-grained rects allow the compositor to skip unchanged regions.

### D5: Manifest-driven Primer service graph (not static profiles)

**Decision:** Each monomer's Polymer manifest declares a [service] section with provides/requires/wants/optional fields. Primer builds a dependency DAG and spawns monomers in topological order with parallel tiers.

**Rationale:**

- SectionType::Manifest (0x21) already exists in the Polymer format. The service declaration is data embedded in the binary — no external configuration files to maintain or synchronize.
- The available .poly files on the ESP determine the boot configuration. Headless mode is not a profile — it is the absence of display monomers on disk. No display .poly files means no display stack spawned.
- Dependency DAG enables parallel boot: independent monomers (e.g., storage-server and input-router) spawn simultaneously. Dependent monomers (e.g., compositor requires display-protocol) wait for their dependencies.
- provides/requires is a hard dependency (blocks spawn). wants/optional is a soft dependency (proceed without). This covers both critical services (compositor needs shared memory) and optional features (compositor wants GPU driver).

**Rejected alternative:** Static boot profiles (TOML files selecting which monomers to spawn). Rigid — requires maintaining profile files that duplicate information already in the binaries. Doesn't adapt to what's actually available on disk. Adding a new monomer requires editing a profile, not just placing a .poly file.

**Rejected alternative:** Full systemd-style service manager with socket activation, cgroups, restart policies, and runlevels. Over-engineered for a microkernel with fewer than 32 services. The complexity budget is better spent on the display protocol and compositor. Restart policies can be added later to Primer without architectural changes.

---

## Consequences

### Positive

- Compositing enables multi-window, overlapping graphical UIs without kernel changes
- CTP carries display protocol natively — remote access without a separate protocol stack (no VNC/SPICE/RDP)
- GPU acceleration path provable via DualPipeline (Tempura pattern: software compositor verified first, GPU compositor proven equivalent)
- Session isolation for surfaces — multi-user desktop with no additional kernel changes (session_id on ProcessEntry already scopes capabilities)
- Console backward compatibility preserved — zero changes to shell or existing programs using ConsoleClient
- Headless mode emerges naturally from manifest-driven boot (no display monomers on ESP = no display stack)

### Negative

- Double-buffering per surface adds memory pressure (~8 MB per buffer at 1080p BGRA, ~33 MB at 4K)
- IPC latency added to the rendering path: client writes shm, sends COMMIT via IPC, compositor reads shm, writes framebuffer. Current path is a direct framebuffer write.
- Compositor is a single point of failure — no restart policy yet (Primer does not implement service restart in the initial design)

### Risks

- IPC throughput bottleneck with many concurrent clients submitting frames simultaneously. Mitigation: batch composition (one composite pass per vsync, not per incoming message). Compositor drains its message queue and composites once.
- CTP pixel bandwidth for graphical desktops over the network. Mitigation: LZ4 compression of shm buffer diffs, adaptive quality reduction under bandwidth pressure.
- Typed pool capacity for large surface buffers. A 4K BGRA surface is 33 MB — may require pool sizing tuning or dedicated large-buffer allocation. Mitigation: boot-configurable MAX_SHM_PAGES (ADR-001, D3).

---

## Implementation Sequence

```
SYNTHOS-055: Display protocol spec (typed IPC messages, shm buffer format)
    |
    +---> SYNTHOS-056: Software compositor (surface tree, damage, double-buffer)
    |         |
    |         +---> SYNTHOS-060: Virtio-GPU driver (scanout, dumb buffers)
    |         |         |
    |         |         +---> SYNTHOS-061: DualPipeline verification (SW == GPU)
    |         |
    |         +---> SYNTHOS-062: TUI dashboard (compositor client, replaces direct fb)
    |
    +---> SYNTHOS-057: Unified input subsystem (input-router, keyboard/mouse mux)
    |
    +---> SYNTHOS-059: CTP specification (needs SYNTHOS-052 session derivation)
              |
              +---> SYNTHOS-063: CTP web client (browser-based remote access)
              |
              +---> SYNTHOS-064: Graphical desktop (needs 056 + 057 + 059)

SYNTHOS-058: Primer service graph (independent, needs only SYNTHOS-047 done)
```

---

## References

### Related Components

- **SynthOS Console Protocol:** `monomers/console-server/src/protocol.rs`
- **SynthOS Session Model:** `docs/design/session-model.md`
- **Polymer Format (SectionType::Manifest):** `polymer-format/src/lib.rs`
- **Tempura DualPipeline:** `engine/src/dual_pipeline.rs`
- **ADR-001 Storage Stack:** `.lean/decisions/ADR-001-storage-stack.md`

### External References

- **Fuchsia Flatland:** fuchsia.dev/reference/fidl/fuchsia.ui.composition
- **Wayland Protocol Spec:** wayland.freedesktop.org/docs/html/
- **Vulkan WSI (Window System Integration):** registry.khronos.org/vulkan/
