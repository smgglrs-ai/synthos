+++
title = "Runaway Harness Audit"
weight = 25
+++

# The Runaway Harness Audit (2026-12-23)

Proactive audit of the marathon-harness class across every swept crate, triggered by
sweep-070 (the first SOUND full-crate Kani 0.69 sweep, 2026-12-23): 487 catalyst
harnesses, **16 failures** — 13 unwind-bound artifacts (annotated on main, 2adf786)
plus **3 new findings**, two of which were *functional*, not bounds-related. The
lesson that motivated this audit: bounds problems were discovered DURING an
expensive 5.6-hour sweep instead of being audited cheaply beforehand. This page is
that audit — plus the [harness-author checklist](/verification/kani-proofs/#runaway-prevention-checklist)
so the class does not return.

Branch: `synthos-runaway-audit` (cut from main @ 8776846). All validation on
fishtank under Kani 0.69 with the sweep discipline: serial, capped, durable logs
under `~/synthos-sweep-logs/audit-*`, exact-PID kills.

## The two failure classes in sweep-070

**Class A — unwind-bound artifacts (14 of 16).** Kani 0.67 emitted no unwinding
assertions, so loops over the `--default-unwind 10` bound were silently truncated:
the December-3 "479/479 green" was partially vacuous. Kani 0.69 emits the assertions;
the failures are the *correct* behavior refusing silent truncation. Fix: per-harness
`#[kani::unwind(n)]` sized above the loop's actual trip count.

**Class B — real functional findings (2 of 16).** The first sound sweep immediately
caught a kernel bug and a harness-claim bug in the SMP INIT-IPI encodings (below).
This is the payoff of soundness: the vacuous baseline never checked these.

## The 16 sweep-070 failures — dispositions

| # | Harness | Sweep result | Disposition | Verdict post-fix |
|---|---|---|---|---|
| 1 | `interrupts::verify_print_hex_max` | unwinding assertion (16-nibble loop) | `#[kani::unwind(17)]` (2adf786) | **SUCCESSFUL** 3 s (audit run) |
| 2 | `interrupts::verify_print_hex_zero` | unwinding assertion (16-nibble loop) | `#[kani::unwind(17)]` (2adf786) | **SUCCESSFUL** 3 s (audit run) |
| 3 | `interrupts::verify_print_hex_safety` | unwinding assertion (16-nibble loop) | `#[kani::unwind(17)]` (2adf786) | **SUCCESSFUL** 3 s (audit run; re-validated 09:00 also green) |
| 4 | `ipc::verify_revocation_requires_ownership` | unwinding assertion (16-entry table zeroing) | `#[kani::unwind(32)]` (2adf786) | **SUCCESSFUL** 22 s (audit run) |
| 5 | `ipc::verify_revoked_capability_validation` | unwinding assertion (16-entry table zeroing) | `#[kani::unwind(32)]` (2adf786) | **SUCCESSFUL** 25 s (audit run) |
| 6 | `ipc::verify_shared_memory_requires_capability` | unwinding assertion (16-entry table zeroing) | `#[kani::unwind(32)]` (2adf786) | **SUCCESSFUL** 21 s (audit run) |
| 7 | `kprint::verify_load_error_exhaustive` | unwinding assertion (variant-name loop) | `#[kani::unwind(32)]` (2adf786) | **SUCCESSFUL** 2 s (audit run) |
| 8 | `kprint::verify_ipc_error_exhaustive` | unwinding assertion (variant-name loop) | `#[kani::unwind(32)]` (2adf786) | **SUCCESSFUL** 1 s (audit run) |
| 9 | `kprint::verify_paging_error_exhaustive` | unwinding assertion (variant-name loop) | `#[kani::unwind(32)]` (2adf786) | **SUCCESSFUL** 2 s (audit run) |
| 10 | `kprint::verify_print_u64_buffer_size` | unwinding assertion (20-digit loop) | `#[kani::unwind(21)]` (2adf786) | **SUCCESSFUL** 1 s (audit run) |
| 11 | `loader::polymer::verify_load_error_uniqueness` | unwinding assertion (11-variant loop) | `#[kani::unwind(13)]` (2adf786) | **SUCCESSFUL** 2 s (audit run) |
| 12 | `main_harnesses::verify_print_str_iteration` | unwinding assertion (symbolic-100 byte loop) | `#[kani::unwind(102)]` (2adf786) | **SUCCESSFUL** 1 s (audit run) |
| 13 | `scheduler::verify_multiple_process_registration` | unwinding assertion (16-entry zeroing) | `#[kani::unwind(32)]` (2adf786) → **re-scoped on this branch** (capacity 9, `unwind(12)`) | **type-slim re-scope (SYNTHOS-093, 2026-12-25): SUCCESSFUL — the harness completes and rejoins the default sweep set** — see below |
| 14 | `syscall::ipc_syscalls::verify_call_reply_data_packing` | unwinding assertion (56-byte zero-check loop) | **NEW**: `#[kani::unwind(57)]` (this branch) | **SUCCESSFUL** 3 s (audit run) |
| 15 | `smp::verify_init_ipi_encoding` | **FUNCTIONAL**: `trigger == 1` failed | **NEW**: harness claim was wrong — the canonical INIT *assert* 0x4500 is EDGE-triggered; claim corrected to `trigger == 0` | **SUCCESSFUL** 1 s (audit run) |
| 16 | `smp::verify_init_deassert_encoding` | **FUNCTIONAL**: `trigger == 1` failed | **NEW**: **kernel bug** — INIT *deassert* was sent edge-triggered (0x0500); SDM 8.4.4.1 requires LEVEL (0x8500) or the target APIC can miss the deassert. `send_init_ipi` fixed; harness constant updated | **SUCCESSFUL** 2 s (audit run) |

### The re-scope case: `verify_multiple_process_registration`

The historical 61GB-class harness is the one member of the 16 that could NOT be fixed
by annotation. The audit validation (fishtank, Kani 0.69, 16G cap) confirmed the
2adf786 prediction and went further: with `#[kani::unwind(32)]` allowing the *full*
16-entry `alloc_slice::<ProcessEntry>` zeroing (~6 KB entries) to unroll, CBMC OOM'd
at 63 s — the annotation made the model bigger, not smaller. Annotating a genuinely
oversized model is the wrong tool; this is the re-scope case the audit's charter
anticipated.

Re-scoped on this branch per the 080/082 playbook: capacity 9 is the *minimal* table
in which the SYNTHOS-082 property (PIDs 1..=8 all registered, none
out-of-range-by-construction) holds — pid N lands at index N, so index 8 needs len 9.
That puts the harness in the same model class as the sibling `with_capacity(8)`
scheduler cluster, which completes. `#[kani::unwind(12)]` (9-trip zeroing + margin).

**The re-scope verdict — the giant survives it (evidence, fishtank 0.69, solo,
niced, `KANI_MEM_LIMIT` caps, durable logs `~/synthos-sweep-logs/audit-mpr-*`):**

| Attempt | Model | Cap | Outcome |
|---|---|---|---|
| 2adf786 annotation | capacity 16, `unwind(32)` | 16 G | CBMC OOM at 63 s — the annotation enlarged the model |
| Re-scope (this branch) | capacity 9, `unwind(12)` | 32 G | watchdog kill at 72 m 36 s, 38 GB |
| Re-scope (this branch) | capacity 9, `unwind(12)` | 48 G | watchdog kill at 69 m 36 s, 53 GB |

The bounds themselves are SOUND: symex completes in 63 s, the unwinding assertion
passes at `unwind(12)`, and 5,113 VCCs (360 after simplification) are generated
every time. The wall is SAT-phase memory: the ~6 KB `ProcessEntry` payload × 9 slots
drives cadical's clause database past 53 GB even at minimal capacity. This is a
*structural* giant — neither annotation nor capacity re-scoping tames it.

**Disposition (updated 2026-12-25, SYNTHOS-093)**: the structural re-scope
LANDED — not by cfg-guarding fields out of `ProcessEntry`, but by slimming the
two fat TYPES it carries, under `cfg(kani)`, at the array-bound consts (the
established house pattern):

- `polymer-format` `MAX_MANIFEST_*` / `MAX_SERVICE_*`: 16/8/8/8/4 → 1/1/1/1/1
  (the `Option<ProcessManifest>` payload was **712 of the measured 1232 bytes**
  of `ProcessEntry` — the old "~6 KB" claim in kernel_tables.rs was wrong and
  is corrected in-tree). No Kani harness anywhere reaches manifest-parsing or
  -validation code (grepped: polymer-format-verify duplicates sources and does
  not depend on the crate; bootloader-uefi-verify, harness-stubs, libsynthos,
  libdatapath carry zero manifest references), so the bounded instance asserts
  the same properties over identical code paths.
- `catalyst` `MAX_WAIT_SOURCES`: 8 → 2 (the `wait_events` sources array, 160
  bytes; no harness reaches the wait_events syscall paths).

Result: the cfg(kani) `ProcessEntry` is **528–536 bytes (measured by assert
bracket, was 1232)** — a 2.3× width cut; the program expression dropped
285,707 → 119,711 steps and sliced assignments 228,393 → 94,236 with the VCC
structure unchanged (5,113 VCCs, 360 after simplification — the property is
the same). Acceptance (fishtank, Kani 0.69, solo, niced, capped):
SUCCESSFUL — the harness completes and rejoins the default sweep set — 57 m 17 s wall under the 32 G solo (sweep-budget class; the -j3/64G sweep absorbs it as its heaviest member) cap, peak 31.9 GB (decision procedure 3,374 s).
The 16 G tier-0 budget still kills it (24 m 34 s at 17.5 GB — far deeper
than the fat model ever got, but over) — it stays on the CI tier-0 skip
list; at sweep budget scale the verdict above governs its sweep-set
membership. The 082 registration property keeps its partial in-sweep cover
from the sibling `with_capacity(8)` cluster regardless.

The INIT-IPI finding (#16) is the first functional kernel bug a Kani sweep has caught
in this project: benign under QEMU (which ignores trigger mode for INIT), potentially
AP-stalling on real hardware (SYNTHOS-071). The harnesses existed to pin exactly this
encoding and had never actually decided the claim — 0.67 truncated nothing here (no
loops), but the harnesses were only *added* to the sweep's reach when 0.69 ran the
full crate soundly... and they failed on first contact.

## Pass 1 — empirical profile (sweep-070 data)

Sweep-070: 487 harnesses, serial, 5h39m wall, every harness reached a verdict.
Kani "Verification Time" totals 20,240 s (~99% of wall — solver pipeline dominates).

| Bucket | Count |
|---|---|
| VT > 1 min | 32 |
| VT > 10 min | 13 |
| VT > 1 h | **0** |
| top-20 share of total VT | **91%** |

CBMC phase attribution across the sweep: symex 1,472 s, SSA conversion 14,728 s,
SAT solving 2,572 s. Two cost regimes account for the heavy tail:

1. **SSA-conversion-bound (model size)** — concrete-sequence harnesses over the big
   table models (`Scheduler::with_capacity(8)`, `IpcSystem::with_capacity(4)`,
   `MemCapTable`): thousands of VCCs each (3,000–6,000), every one cheap, the
   aggregate expensive. Bounded, sound, no runaway risk.
2. **Solver-bound (bit-blasting)** — a handful of VCCs (21–22) that each carry a
   bit-blasted symbolic-u64 divider. This is the true runaway class: historically
   ~7 h under Kani 0.67, still 1,085–1,446 s under 0.69.

### Top-20 slowest — classification

| Rank | Harness | VT (s) | Class | Action |
|---|---|---|---|---|
| 1 | `ipc::verify_capability_table_capacity` | 2,575 | SSA/model size (2,992 VCCs; 4 pools × 16-entry zeroing + 16 concrete grants) | none — annotated `unwind(32)`, sound; re-scope candidate only if sweep budget ever matters |
| 2 | `rt::verify_admission_accepts` | 1,446 | **runaway class** — symbolic-u64 division, 21 VCCs all solver time | **RE-SCOPED** (concrete periods {3, 100}; symbolic-period property is the Verus twin) |
| 3 | `scheduler::verify_quantum_reset_on_schedule` | 1,259 | SSA/model size (3,797 VCCs) | none |
| 4 | `rt::verify_edf_queue_symbolic_deadlines` | 1,096 | SSA-bound; bounded loops (≤4 trips), 3 symbolic-deadline comparisons | none — monitor (no division, no symbolic bounds) |
| 5 | `rt::verify_task_utilization_fp` | 1,085 | **runaway class** — symbolic-u64 division | **RE-SCOPED** (concrete periods {3, 100}) |
| 6 | `scheduler::verify_smp_yield_returns_to_queue` | 1,060 | SSA/model size | none |
| 7 | `scheduler::verify_block_removes_current` | 1,030 | SSA/model size | none |
| 8 | `scheduler::verify_yield_requeues` | 1,023 | SSA/model size | none |
| 9 | `scheduler::verify_block_requires_current` | 863 | SSA/model size | none |
| 10 | `verification::verify_end_to_end_syscall_ipc_workflow` | 820 | SSA/model size | none |
| 11 | `scheduler::verify_max_processes_limit` | 809 | SSA/model size | none |
| 12 | `scheduler::verify_clear_resets_per_cpu` | 807 | SSA/model size | none |
| 13 | `scheduler::verify_smp_block_clears_per_cpu` | 796 | SSA/model size | none |
| 14 | `scheduler::verify_no_double_scheduling` | 581 | SSA/model size | none |
| 15 | `scheduler::verify_unblock_adds_to_queue` | 557 | SSA/model size | none |
| 16 | `ipc::verify_send_unblocks_to_runnable_not_running` | 555 | SSA/model size | none |
| 17 | `scheduler::verify_block_clears_current` | 550 | SSA/model size | none |
| 18 | `scheduler::verify_block_sets_state` | 543 | SSA/model size | none |
| 19 | `scheduler::verify_unblock_sets_state` | 543 | SSA/model size | none |
| 20 | `ipc::verify_receive_returns_none_on_empty_queue` | 402 | SSA/model size | none |

Historical context — marathons this project has already killed: first-fit admission
(8 h 35 m in symex → 0.52 s after re-scope), the 082 grant harness, `EdfQueue::insert`,
the EDF symbolic-division family (~7 h under 0.67 → the two re-scopes here finish it).

## Pass 2 — static audit (all swept crates, no runs)

All 1,275 `#[kani::proof]` harnesses in catalyst (487), catalyst-verified,
libsynthos, libdatapath, plus bootloader-uefi-verify / polymer-format-verify /
harness-stubs, scanned for the playbook patterns: symbolic-bound loops
(`for i in 0..symbolic`), `.len()`-re-read bounds, loops over MAX_* consts beyond
the default unwind, symbolic u64 division/modulo, and CAS loops without annotations.

**New latent findings fixed on this branch** (none were reachable by sweep-070,
which covered only catalyst):

| Crate | Harness | Loop | Fix | Validation (0.69, audit run) |
|---|---|---|---|---|
| catalyst-verified | `interrupts::verify_print_hex_safety` | 16-nibble loop — the exact twin of the catalyst failure class, in the second crate | `#[kani::unwind(17)]` | **SUCCESSFUL** 14 s |
| catalyst-verified | `input_routing::event_queue_bounded` | `while i < MAX_QUEUED` = 32 trips (cfg(kani) const is NOT shrunk here) | `#[kani::unwind(33)]` | **SUCCESSFUL** 2 s |
| catalyst-verified | `activations::verify_exp_monotone_grid` | `-10i32..10` = 20 trips; `exp_f32` itself is loop-free | `#[kani::unwind(21)]` (resumption re-audit) | **SUCCESSFUL** 1 s |
| catalyst-verified | `activations::verify_exp_reciprocal` | `-6i32..6` = 12 trips | `#[kani::unwind(13)]` (resumption re-audit) | **SUCCESSFUL** 2 s |
| catalyst-verified | `cell_protocol::verify_ring_fifo_no_loss_no_reorder` | `0..(RING_SLOTS * 2)` = 16 trips (RING_SLOTS = 8 in BOTH cfgs; enqueue/dequeue loop-free) | `#[kani::unwind(17)]` (resumption re-audit) | **SUCCESSFUL** 43 s |
| libdatapath | `nat::verify_nat_only_ip_and_checksum_changed` | Ethernet-header loop, 14 trips | `#[kani::unwind(15)]` | **SUCCESSFUL** 6 s |
| libdatapath | `ipv4::verify_forward_decrements_ttl_and_fixes_checksum` | 14..34 compare loop, 20 trips | `#[kani::unwind(21)]` | **SUCCESSFUL** 7 s |
| libdatapath | `ipv6::verify_forward_decrements_hop_limit_only` | `while i < IPV6_FRAME_MIN` = 54 trips (14 + 40; plus two 16-trip `read_addr` loops via `parse`) | `#[kani::unwind(55)]` (resumption re-audit) | **SUCCESSFUL** 3 s |
| libdatapath | `config::verify_decode_route6_roundtrip` | /128 address copy loops, 16 trips | `#[kani::unwind(17)]` | **SUCCESSFUL** 5 s |

The four "(resumption re-audit)" rows were missed by the first static pass and caught
by a mechanical re-scan during session resumption (every `#[kani::proof]` body with a
`for`/`while` and no `#[kani::unwind]` between the `proof` attribute and the `fn`
line, then trip-count review of each survivor) — they were the only >10-trip
survivors. Every remaining unannotated looped harness is bounded ≤ 10 trips,
either empirically (the catalyst ones all passed sweep-070 under `--default-unwind 10`)
or by inspection (cfg(kani)-shrunk consts: `MAX_POOLS` 2, `MAX_DAMAGE_RECTS` 4,
`MAX_RULES` 2; small concrete ranges: 2×3 matmul grids, 8-trip error arrays,
`MAX_VMAS_PER_PROCESS` = 8).

The re-scoped runaway-class harnesses (top-10 sweep costs #2 and #5):

| Harness | Before (sweep-070) | After (audit run) |
|---|---|---|
| `rt::verify_admission_accepts` | 1,446 s solver time | **SUCCESSFUL in 2 s** (concrete periods {3, 100}) |
| `rt::verify_task_utilization_fp` | 1,085 s solver time | **SUCCESSFUL in 1 s** (concrete periods {3, 100}) |

All nine were silently truncated under Kani 0.67 — i.e. those properties were
vacuous: bytes 10..13 of the NAT'd Ethernet header were never compared, the route
roundtrip only ever covered 10 of 16 address bytes, the event queue was never
actually filled, the exp monotonicity grid never checked its upper half, and the
cell ring never completed a full wraparound.

**Tight-but-correct bounds noted, left alone**: `libdatapath::checksum_offload::
verify_v6_pseudo_header_seed_equivalence` (`unwind(16)` for a 16-trip loop) and
`libdatapath::vlan::verify_strip_tag_shifts_payload` (`unwind(70)` for 70 trips).
CBMC semantics allow `n == trip_count`; the annotation passes with zero margin.
House style for new annotations remains `trip_count + 1`.

**Verified-clean patterns**: all other flagged candidates resolve to concrete
bounds ≤ 10 (cfg(kani)-shrunk consts: `MAX_QUEUE_SIZE` 64→4, `MAX_SERVICES` 16→4,
`MAX_DAMAGE_RECTS` 32→4, `MAX_REGIONS` 8→3, `MAX_POOLS` 4→2, `table_capacity()` 4,
`SIZE` 4, `MAX_CPUS` 4, `RING_SLOTS` 8, `MAX_CELLS` 2), assume-pruned symbolic
bounds (`verify_print_u64_powers_of_ten`'s `exponent`, `rewrite.rs`'s
`data_len ≤ 4`), or annotated CAS protocols (`verify_pml4_share_count_protocol`,
`unwind(10)`, 126 s — the bounded-CAS precedent).

## The bar, restated

- **No harness in any swept crate can run away under `--default-unwind 10`**: every
  loop with a trip count above 10 now carries an explicit `#[kani::unwind(n)]`
  sized above the trip count, with a comment stating the derivation.
- **No harness path divides by a symbolic u64**: the two remaining offenders are
  re-scoped to concrete divisors on this branch; the general properties are Verus
  twins (catalyst-verified/rt_model.rs), unbounded.
- **A genuinely-unbounded harness is a re-scope candidate, not an annotation
  candidate.** None remain: the heaviest harness (2,575 s) is SSA-bound model
  size with a sound verdict, not a runaway.

## Forecast

With the division family re-scoped (−2,531 s VT), 15 of the 16 sweep failures
completing soundly, and MPR excluded from the default budget (it cannot complete
under any per-harness sweep cap — see the re-scope case), the next full catalyst
sweep should run **~5 h wall, 486 of 487 verdicts in-budget, no marathon risk** —
versus 5 h 39 m for sweep-070 with 16 failures. The heavy tail is now purely
SSA/model-size, bounded by construction (concrete sequences over cfg(kani)-shrunk
tables). A materially faster sweep would require re-scoping the `Scheduler`-model
harnesses (smaller `with_capacity`, or Kani's `--restrict-vct`) — a coverage trade,
not a soundness fix, and out of scope here. MPR's structural re-scope
(cfg(kani)-slim `ProcessEntry`) is the one open follow-up from this audit.

## Validation evidence

Fishtank, Kani 0.69.0 (source-built at `~/kani-src-root/kani-0.69.0`), serial,
niced, capped per harness, `--default-unwind 10` pinned by `run-kani.sh` on every
path (the standalone-path pin is itself an audit fix). Durable logs:
`~/synthos-sweep-logs/audit-runaway-20261223-115017.log` (23-harness driver),
`~/synthos-sweep-logs/audit-resume-*.log` (the 4 resumption re-audit harnesses),
and `~/synthos-sweep-logs/audit-mpr-*.log` (the MPR annotation attempt, capacity-9
re-scope at 32 G, and the 48 G solo run).

27 validation runs total; 26 green, 1 excluded (the structural giant). Every
harness that completed verified SUCCESSFUL — the only *check* failure of the sound
era is the real kernel bug (#16), which is the system working. The one harness that
cannot complete (MPR) is bounded correctly and dies only on solver memory, with the
three-tier OOM evidence and the follow-up recorded above.
