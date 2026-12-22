# Live Patching the Kernel and User Space

*Research item for SYNTHOS-086*
*Filed: 2026-11-23*

## Core Question

**Can SynthOS replace running code — kernel and user space — without a
reboot, without breaking a single verified guarantee?**

**Hypothesis:** Yes, but not the way Linux does it. Function-prologue
patching (kpatch/Ksplice) is incompatible with SynthOS's trust story:
our evidence is *per-version proofs* (Verus/Kani/TLA+ artifacts tied to
the exact binary the bootloader verified). Overwriting bytes in a
running kernel severs the correspondence between
`formal/contracts/registry.yaml` and live code. Instead, the cell
architecture (SYNTHOS-085) plus capability-named services already
contain the right mechanism: **replace whole components at verified
boundaries, never patch instructions in place.**

Two distinct protocols, one principle: *an update is a verified
refinement step, admitted or rejected before it runs.*

## Cross-disciplinary framing: tissue regeneration

| Biology (organism) | SynthOS (system) | Strength of analogy |
|---|---|---|
| Cells are replaced one at a time; the organ keeps functioning | Cell rotation / monomer reincarnation — one component at a time, system stays live | **Genuine** — this is the whole design |
| Replacement happens at the cell membrane, a selective boundary | Replacement happens at capability/IPC boundaries — the only interfaces components share | **Genuine** — membranes = capability gates |
| New cells are built from the same DNA blueprint, checked by proofreading enzymes | New binaries are built from source, checked by the contract registry (proofreaders) and ML-DSA-44 signatures (immune markers) | **Genuine** — patch admission control |
| Scar tissue (old cell retained during healing) | Old cell/monomer retained resident for rollback until the replacement passes the health gauntlet | **Reasonable** — rollback residency |
| Organ-level function never depends on one cell's internals | Clients hold service-slot capabilities, not PIDs or addresses | **Genuine** — already true |

Key reference: the biological claim is not that patching *inside* a
living cell is safe — it is that organisms never do it. They replace
whole cells through membrane boundaries. Instructive contrast:
viral RNA injection (in-place modification of a running cell's
program) is exactly what the immune system evolved to detect and
kill. Our design choice mirrors this: in-place code modification is
the *attack* pattern (rowhammer, kernel exploits); replacement
through verified boundaries is the *maintenance* pattern.

## Strategy 1: User space — supervised monomer reincarnation

Monomers are capability-named, manifest-constrained services talking
structured IPC. No client is coupled to a monomer's memory image, so
"hot patch" is a protocol, not a code-rewrite:

1. **Quiesce.** The health monitor (085 slice (d)) stops scheduling
   the monomer and drains its in-flight IPC queue. CellProtocol/the
   kernel IPC dispatcher is the interception point.
2. **Checkpoint.** The monomer's manifest declares a state ABI; it
   serializes state via a `checkpoint()` contract before exit.
3. **Reincarnate.** Spawn the new ML-DSA-44-signed binary, inject
   the checkpoint via `restore()`.
4. **Re-issue.** Clients hold capabilities to the *service slot*, so
   the kernel re-binds the slot to the new PID. Clients observe only
   a latency blip.

This is Erlang hot-code loading with capability enforcement — and it
is compatible with axioms 3–5 by construction (the manifest, not the
binary, defines allowed behavior; a patched monomer still runs inside
its old intent envelope unless the patch also carries an
intent-change delta, which must be admitted separately).

**Gaps to close:** manifests have no checkpoint/state-migration ABI
today; capability re-binding needs a verified protocol (no dangling
capabilities, no lost messages, at-most-once delivery across the
swap); device-owning monomers (GPU, NVMe, igb) need
drain/quiesce/re-init protocols on top of 085 slice (d)'s ownership
model.

## Strategy 2: Kernel — cell rotation

kpatch-style patching is rejected on principle (above). The
alternative is already 80% built:

- Per-cell kernel state is de-globalized (085 slice (a)).
- Static two-cell boot works on QEMU (085 slice (b)).
- CellProtocol provides capability-gated inter-cell transport (085
  slice (c)).
- Device ownership + heartbeat health monitoring + the
  temporal-isolation gauntlet (085 slice (d)) tell us when a cell is
  safe to quiesce.

**Cell rotation protocol:** to patch kernel code running in cell N,
(1) quiesce cell N — migrate its processes and shared objects (VMAs,
page tables, capability-table entries, IPC endpoints) to a freshly
booted replacement cell running the patched kernel image, (2) re-route
CellProtocol channels and device IRQ ownership to the replacement,
(3) retire cell N but keep it memory-resident as rollback until the
replacement passes the health gauntlet, (4) fence and reclaim.

The replacement cell boots through the *same verified, signed
bootloader path* as a cold boot — so the proofs-on-the-running-binary
story survives intact. Only the rotation supervisor (part of cell 0,
the existing capability authority) runs old code during the transition,
and it must be minimal and rarely change.

Note this deliberately reverses 085's scope cut: "NO dynamic cell
creation, NO cell migration" was the right call for making static
topology provable first. Rotation *is* cell creation + migration, now
taken up deliberately with the protocol specified and verified before
the mechanism is built — the same order 085 followed.

## The differentiator: verified patch admission

What Linux structurally cannot do: make the update itself a verified
refinement step.

Each patch carries its **contract deltas** — the diff to
`formal/contracts/registry.yaml`. Patch admission control checks that
the assume-guarantee chain still closes: every guarantee the old
version exported that a dependent (cell or monomer) still assumes must
be re-established by the new version's proofs. A patch that breaks the
chain is rejected *at patch time*. Combined with ML-DSA-44 patch
signatures (already the binary trust model), admission gives:

- **No unverified code paths** — the replacement runs a binary whose
  full proof stack was checked at admission.
- **No silent guarantee loss** — dependents' assumptions are checked,
  not hoped about.
- **Rollback is a state problem, not a proof problem** — the old
  image's proofs remain valid because it was never modified.

## Verification stack

- **TLA+:** two new protocol specs, modeled on CellProtocol.tla:
  - `MonomerUpgrade.tla` — safety: no dangling capabilities, no lost
    or duplicated IPC across the swap; liveness: upgrade terminates
    or rolls back.
  - `CellRotation.tla` — safety: no message loss/reorder during
    channel re-route; capability authority never transferred; at most
    one cell per core set at any instant. Liveness: rotation
    terminates.
- **Verus/Kani:** capability re-issue and slot re-binding lemmas on
  the kernel side (the arch-neutral code the 080 pattern already
  proves); bounded harnesses for the migration table transfers.
- **Gauntlet:** upgrade every monomer in a live boot (ping-pong IPC
  traffic sustained across each swap); rotate a kernel cell under RT
  load and assert deadline compliance (bounded-stall theorem below).

## The bounded-stall theorem (slice (e) closeout)

Slice (e)'s gated half — *rotation stall ≤ B, B folded into EDF
admission like the U_max margin, before rotation runs under RT
load* — is closed. The honest form of the theorem, derived from
the code:

**The verified code fact.** The syscall-driven rotation (and the
staging that precedes it) runs on the caller's CPU in KERNEL
mode. The timer ISR's preempt path requires user mode
(`interrupts.rs: timer_interrupt_inner` — the `from_user` gate),
so the hlt-polls that bound every wait are **tick-visible but not
dispatch-yielding**: the hosting CPU's ticks keep firing
(`sched.tick()` runs in full — sleep wakes, RT re-queueing into
owner queues, budget accounting), but the CPU cannot dispatch
user tasks for the window's duration. The naive reading — "cell
0's RT tasks run during the wait phases" — is therefore FALSE for
the hosting CPU. (The boot-time rotation is trivially exempt: it
runs pre-`start_scheduler`, when no user process exists and
`sys_rt_admit` — a syscall — cannot have admitted anything.)

**The bound B (worst case, on the hosting CPU).** Every wait is a
hard-capped hlt-poll at 100 Hz (1 tick = 10 ms), and interrupts
stay enabled throughout (no `cli` in the sequence; syscall entry
enables interrupts):

| Phase | Cap | Worst case |
|---|---|---|
| Staging (window opens) | data-proportional | ~600 KB gauntlet image: ML-DSA-44 verify + section copy + PML4 build — seconds; **not constant-bounded, recorded** |
| Quiesce-ack wait | 300 polls | ≤ 3 s |
| Multi-AP all-CPU acks | 300 polls | ≤ 3 s |
| State reset + channel reset + drain replay | lock-held section | µs (carry buffer = 4 × 8 messages) |
| re-SIPI per cell-1 CPU | 10 ms + 200 µs spins + 5000 × 100 µs spin-wait | ≤ 0.52 s per CPU |
| Health wait | 300 polls | ≤ 3 s |
| Round-trip wait | 100 polls | ≤ 1 s |
| Rollback (if the stability gate fails): reset + re-SIPI + health + round trip | as above | ≤ 4.5 s |

Forward window ≤ ~10 s; through a failed rotation + rollback ≤
~15 s; plus staging. Every phase is individually hard-capped —
the sequence cannot hang, only terminate late. FINDING recorded:
`start_one_ap`'s boot-done wait SPINS (`delay_us(100)` × ≤ 5000)
instead of hlt — CPU-burning and lock-free, so it costs sibling
CPUs only TCG host contention, not a lock-held stretch.

**The fold.** A multi-second hole cannot be a per-tick
utilization margin, so B folds into admission as a WINDOW, in
three parts:

1. **The gate** (`rotation.rs`): before each kernel-mode stretch
   begins, the RT tasks pinned to the CPU executing that stretch
   are demoted — cell 1 entirely (`rt_release_all`, the 088
   gate), the caller's cell-0 CPU at staging entry
   (`open_patch_window` → `rt_release_cpu`) and again at rotation
   entry (defense in depth against caller migration in the
   user-mode gaps between stage/migrate/rotate). Their guarantees
   are explicitly relinquished — the documented policy, mirroring
   the 088 target-cell choice.
2. **The admission refusal**: `sys_rt_admit` is refused while the
   window is open (fail-closed). A new guarantee can never be
   granted onto a stalled CPU. Honest gap: an agent that stages
   but never rotates leaves admission refused until reboot (the
   same one-shot-lifetime class as the staged flag; a failed
   stage closes its own window).
3. **The sibling margin**: cell-0 CPUs that host no stretch are
   structurally unaffected — their only interference is the
   lock-held shared sections, **B_np** (the cell-0 scheduler lock
   during the gate, the cell-protocol spinlock during the channel
   reset/drain, shared-region atomics) — microseconds « one 10 ms
   tick, inside the 082 U_max 5% kernel margin. The re-SIPI spins
   and ICR waits hold no locks (verified in `smp.rs`).

**The theorem.** *For every bounded kernel-mode stretch S of the
patch operation, all RT tasks pinned to the CPU executing S were
demoted before S began, and no new admission is accepted while
the window is open — therefore no deadline is ever missed while a
guarantee was outstanding.* Sibling CPUs keep their guarantees
with B_np interference only. Formal: TLA+ `CellRotation.tla`
(`NoGuaranteeAcrossStall` / `DeadlinesSurviveRotation`, negative
control `StallGate = FALSE` violating both). Gauntlet:
`scripts/test-rt-rotation.sh` (the strict quiet-disk form) and the
cells gauntlet's probe assertions (hard misses within the recorded
storm tolerance; strict hard = 0 on the quiet disk).


## Honest-gap ledger

- **Kernel state migration is the research frontier.** Scheduler
  queues, page-table ownership, capability-table transfer across
  cells. Per-cell state (085 slice (a)) removes the worst hazards,
  but the migration protocol needs its own TLA+ spec and its own
  honest gaps recorded as they are found. (086 closeout: the
  carried follow-ups are exit-path PT ownership, reattach_rollback
  exercising, and the drain residuals — see the item notes.)
- **Quiescence vs. EDF — CLOSED (SYNTHOS-086 slice (e) closeout).**
  A rotation stalls a cell's tasks; the bounded-stall theorem
  exists and is enforced before rotation runs under RT load (the
  gate + the admission-refusal window, above). The recorded
  residuals: the staging stretch is data-proportional (not
  constant-bounded), the window-refusal is system-wide
  (conservative), and an agent that stages but never rotates
  leaves admission refused until reboot.
- **Rollback residency cost.** Old cell kept memory-resident until
  stability — roughly doubles the rotating cell's footprint
  temporarily. Fine at microkernel-cell scale; state it explicitly.
- **Cross-version state ABIs.** A checkpoint written by version N
  must be readable by version N+1. This is a compat-surface problem
  the registry can bound (state-ABI contracts are versioned
  guarantees) but cannot eliminate.
- **The rotation supervisor is new TCB.** It runs old code and
  decides admission. It must be small, its own proofs stable, and it
  is the one component that cannot itself be rotated away — only
  versioned carefully.
- **Frame allocator / PT pool are still shared (recorded 085 gap) —
  CLOSED by SYNTHOS-089.** Cell 1's own frame grant and PT pool
  exist since the c1 rotation ("TSS stacks from cell 1's OWN
  grant"); the remaining shared pieces are the allocator-VIEW
  adoption across images (adopt_rotation_grant, the (e)-rollback
  fix) and the abandoned failed-image grant block.

## Prior art and why it is not enough

| System | Mechanism | Why SynthOS diverges |
|---|---|---|
| Ksplice/kpatch/livepatch | In-place function patching | Destroys per-version proof correspondence; x86-specific; consistency models are best-effort |
| Erlang/OTP | Hot code loading at message boundary | Right mechanism, unverified; we add contract admission and capability enforcement |
| K42 | Clustered objects, hot-swappable kernel objects | Closest kernel prior art; capability re-issue without formal admission control |
| Barrelfish (multikernel) | Per-core kernels, message passing | 085's foundation; did not pursue replacement/upgrade |
| MINIX 3 restart | Driver restart via reincarnation server | User-space only, no state migration guarantees, no verified admission |
| seL4 | Verified kernel, no live update | Proves static verification is the gold standard we must not dilute — hence replacement-not-patching |

## Slice plan

See `.lean/items/SYNTHOS-086.yml` for the actionable breakdown:
(a) monomer checkpoint/restore ABI + one supervised upgrade;
(b) verified capability re-issue (TLA+ + Verus);
(c) cell rotation on the two-cell QEMU topology;
(d) patch admission: contract-delta closure check + ML-DSA patch
signature + rejection path;
(e) rollback + health-gauntlet stability gate + bounded-stall theorem
under RT load.

## References

- Alberts, B., et al. (2014). *Molecular Biology of the Cell*, 6th ed. — tissue renewal at membrane boundaries; the "you never patch a living cell, you replace it" framing.
- Drake, J.W., et al. (1983). "The biochemistry of mutagenesis." *Annual Review of Biochemistry* — fidelity costs of in-place modification; the proofreading analogy for admission control.
- Arnold, J.R. (2005). "Ksplice: automatic rebootless kernel updates." MIT LCS. — the mechanism we reject, for the reason we state.
- Appuswamy, R., et al. (2013). "Nobody's perfect: reconciling the fault-tolerance and consistency." / Baumann, A., et al. (2009). "The multikernel: a new OS architecture for scalable multicore systems." SOSP — the cell foundation.
- ARM Ltd. (2010). "Hot code swapping in Erlang" practice notes; and the Erlang/OTP documentation on release handling — the reincarnation protocol pattern.
- Klein, G., et al. (2009). "seL4: formal verification of an OS kernel." SOSP — the standard our update mechanism must not dilute.
