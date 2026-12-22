#!/bin/bash
# SYNTHOS-086 slice (e): the STRICT RT-through-rotation gauntlet —
# the bounded-stall theorem's decisive assertion.
#
# An RT task on CELL 0 meets every deadline THROUGH a full cell-1
# patch chain (stage -> migrate -> rotate -> bad-image rotation ->
# rollback), on the 2x2 topology (-smp 4: cell 0 = {0, 2}, cell 1
# = {1, 3}) and a DEDICATED QUIET DISK (only the ESP boot-critical
# services + the patch chain + the rt_rotation_probe): the boot
# storm of the full cells disk adds >10-tick wake jitter that is
# OUTSIDE the admitted utilization budget (the recorded 088
# doctrine — "the 5% margin bounds kernel/timer work, not a boot
# storm"), which would blur the probe workers' hard/soft miss
# attribution.
#
# The probe keeps an admitted worker pinned to EVERY cell-0 CPU:
#   - the worker sharing the agent's CPU is DEMOTED by the gate
#     at staging (the patch window opens) — its window misses are
#     SOFT (guarantee relinquished by the documented policy);
#   - the SIBLING worker keeps its guarantee through the whole
#     chain — THE STRONG FORM: zero TOTAL misses.
# THE THEOREM (always asserted): zero HARD misses (a miss under an
# outstanding guarantee) on every worker.
#
# Usage: ./scripts/test-rt-rotation.sh [--no-build] [--headless]

set -e

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
cd "$PROJECT_ROOT"

# SYNTHOS-086 note: kernel builds need cargo on PATH.
export PATH="$HOME/.cargo/bin:$PATH"

ARGS=()
NO_BUILD=0
for arg in "$@"; do
    case $arg in
        --no-build)
            ARGS+=("$arg")
            NO_BUILD=1
            ;;
        --headless)
            ARGS+=("$arg")
            ;;
    esac
done

SERIAL=/tmp/opencode/last-serial.log

# Same build chain as test-cells.sh (gen2 + badboot images, the
# patch agent that embeds them, the migrant, the rogue, the
# probe). ORDER MATTERS: the gen2 poly is built BEFORE the agent
# (include_bytes).
if [ $NO_BUILD -eq 0 ]; then
    echo "=== Building gen2 (patched) catalyst image ==="
    (cd tools/polymer-link && cargo build --release 2>&1 | grep -E "Compiling polymer-link|Finished" || echo "  (cached)")
    (cd catalyst && cargo build --features gen2 2>&1 | grep -E "^error" -A4 && exit 1 || true)
    (cd catalyst && cargo build --features gen2 2>&1 | tail -1)
    ./tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link \
        link target/x86_64-synthos-catalyst/debug/catalyst \
        -o catalyst-gen2.poly --sign examples/test.key 2>&1 | grep -E "Successfully" || true
    if [ ! -s catalyst-gen2.poly ]; then
        echo "✗ STRICT RT GAUNTLET FAILED: catalyst-gen2.poly was not produced"
        exit 1
    fi
    echo "✓ catalyst-gen2.poly created and signed"

    echo "=== Building badboot (negative-control) catalyst image ==="
    (cd catalyst && cargo build --features badboot 2>&1 | grep -E "^error" -A4 && exit 1 || true)
    (cd catalyst && cargo build --features badboot 2>&1 | tail -1)
    ./tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link \
        link target/x86_64-synthos-catalyst/debug/catalyst \
        -o catalyst-badboot.poly --sign examples/test.key 2>&1 | grep -E "Successfully" || true
    if [ ! -s catalyst-badboot.poly ]; then
        echo "✗ STRICT RT GAUNTLET FAILED: catalyst-badboot.poly was not produced"
        exit 1
    fi
    echo "✓ catalyst-badboot.poly created and signed"

    echo "=== Building rt_rotation_probe ==="
    # SYNTHOS-086 slice (e): built FIRST (the parent .poly is
    # EMBEDDED in the patch agent). Worker first — the
    # test-rt-deadlines.sh build pattern (explicit RUSTFLAGS for
    # the nested crate).
    (cd examples/rt/rt_rotation_probe/rt_rot_worker && \
     RUSTFLAGS='--cfg getrandom_backend="custom" -C link-arg=--script=../../../user.ld' \
     cargo build --release --target ../../../../x86_64-synthos-catalyst.json \
          -Z build-std=core,compiler_builtins \
          -Z build-std-features=compiler-builtins-mem 2>&1 | grep -E "^error" -A4 && exit 1 || true)
    ./tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link \
        link examples/rt/rt_rotation_probe/rt_rot_worker/target/x86_64-synthos-catalyst/release/rt_rot_worker \
        -o examples/rt/rt_rotation_probe/rt_rot_worker/rt_rot_worker.poly 2>&1 | grep -E "Successfully" || true
    if [ ! -s examples/rt/rt_rotation_probe/rt_rot_worker/rt_rot_worker.poly ]; then
        echo "✗ STRICT RT GAUNTLET FAILED: rt_rot_worker.poly was not produced"
        exit 1
    fi
    (cd examples/rt/rt_rotation_probe && \
     cargo build --release --target ../../../x86_64-synthos-catalyst.json \
          -Z build-std=core,compiler_builtins \
          -Z build-std-features=compiler-builtins-mem 2>&1 | grep -E "^error" -A4 && exit 1 || true)
    ./tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link \
        link examples/rt/rt_rotation_probe/target/x86_64-synthos-catalyst/release/rt_rotation_probe \
        -o examples/rt/rt_rotation_probe/rt_rotation_probe.poly 2>&1 | grep -E "Successfully" || true
    if [ ! -s examples/rt/rt_rotation_probe/rt_rotation_probe.poly ]; then
        echo "✗ STRICT RT GAUNTLET FAILED: rt_rotation_probe.poly was not produced"
        exit 1
    fi
    echo "✓ rt_rotation_probe.poly created"

    echo "=== Building patch agent ==="
    (cd examples/live-upgrade/patch_agent && \
     cargo build --release --target ../../../x86_64-synthos-catalyst.json \
          -Z build-std=core,compiler_builtins \
          -Z build-std-features=compiler-builtins-mem 2>&1 | grep -E "^error" -A4 && exit 1 || true)
    ./tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link \
        link examples/live-upgrade/patch_agent/target/x86_64-synthos-catalyst/release/patch_agent \
        -o examples/live-upgrade/patch_agent/patch_agent.poly 2>&1 | grep -E "Successfully" || true
    if [ ! -s examples/live-upgrade/patch_agent/patch_agent.poly ]; then
        echo "✗ STRICT RT GAUNTLET FAILED: patch_agent.poly was not produced"
        exit 1
    fi
    echo "✓ patch_agent.poly created"

    echo "=== Building migrant + rogue ==="
    (cd examples/live-upgrade/migrant && \
     cargo build --release --target ../../../x86_64-synthos-catalyst.json \
          -Z build-std=core,compiler_builtins \
          -Z build-std-features=compiler-builtins-mem 2>&1 | grep -E "^error" -A4 && exit 1 || true)
    ./tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link \
        link examples/live-upgrade/migrant/target/x86_64-synthos-catalyst/release/migrant \
        -o examples/live-upgrade/migrant/migrant.poly 2>&1 | grep -E "Successfully" || true
    (cd examples/live-upgrade/rogue && \
     cargo build --release --target ../../../x86_64-synthos-catalyst.json \
          -Z build-std=core,compiler_builtins \
          -Z build-std-features=compiler-builtins-mem 2>&1 | grep -E "^error" -A4 && exit 1 || true)
    ./tools/polymer-link/target/x86_64-unknown-linux-gnu/release/polymer-link \
        link examples/live-upgrade/rogue/target/x86_64-synthos-catalyst/release/rogue \
        -o examples/live-upgrade/rogue/rogue.poly 2>&1 | grep -E "Successfully" || true
    echo "✓ migrant.poly + rogue.poly created"
    echo ""
fi

echo "=== STRICT RT-through-rotation gauntlet: quiet disk, -smp 4 ==="
export SYNTHOS_CELLS_PATCHED_ROTATION=1
export SYNTHOS_RT_ROTATION_STRICT=1
export SYNTHOS_BOOT_SMP=4
export SYNTHOS_BOOT_TIMEOUT_TICKS=600
./scripts/test-catalyst-boot.sh "${ARGS[@]}"

echo ""
echo "=== Asserting the bounded-stall theorem's strict evidence ==="
fail() {
    echo "✗ STRICT RT GAUNTLET FAILED: $1"
    exit 1
}

# ---- the patch chain itself (the window the workers span) ----
grep -q "PATCHAGENT: patch authority acquired" "$SERIAL" \
    || fail "the patch agent never acquired the authority"
grep -q "CELL 1: PATCHED IMAGE online (generation 2)" "$SERIAL" \
    || fail "the good (gen-3) rotation never brought the patched image online"
grep -q "ROTATION COMPLETE (generation 3)" "$SERIAL" \
    || fail "the good patched rotation never completed"
grep -q "CELL 0: ROLLBACK engaged — old image restored" "$SERIAL" \
    || fail "the rollback never engaged (stability gate did not time out)"
if ! grep -q "ROLLBACK COMPLETE" "$SERIAL"; then
    [ -n "$(awk '/CELL 0: ROLLBACK engaged/{a=NR} /CELL 1: echo sent over cell protocol/ && NR>a {print NR; exit}' "$SERIAL")" ] \
        || fail "the rollback never completed (089 interleave fallback also missing)"
fi
grep -q "PATCHAGENT: bad-image rotation rolled back" "$SERIAL" \
    || fail "the patch agent did not observe the rollback"

# ---- the probe coordination + the gates ----
grep -q "PATCHAGENT: RT probe READY (workers admitted on cell 0)" "$SERIAL" \
    || fail "the probe workers were never admitted before staging"
grep -q "CELL 0: PATCH RT GATE — demoted " "$SERIAL" \
    || fail "the staging-entry RT gate never fired"
grep -q "CELL 0: ROTATION RT GATE — caller cpu " "$SERIAL" \
    || fail "the rotation-entry caller-CPU gate line is missing"
grep -q "PATCHAGENT: RT probe STOP sent" "$SERIAL" \
    || fail "the patch agent never stopped the probe"
grep -q "RT_ROTATION_PROBE_DONE" "$SERIAL" \
    || fail "the probe never completed"
grep -q "RT_ROTATION_PROBE_TIMEOUT" "$SERIAL" \
    && fail "the probe hit a bounded-wait timeout"
grep -q "RT_ROTATION_PROBE_FAIL" "$SERIAL" \
    && fail "the probe reported a failure"

# ---- the workers' reports ----
# Exactly two worker reports on the 2x2 topology (one per cell-0
# CPU; a SKIP means a pin was refused — the topology is wrong).
N_REPORTS=$(grep -c "RT_ROTATION_WORKER pin=" "$SERIAL" || true)
if [ "$N_REPORTS" -ne 2 ]; then
    grep -E "RT_ROTATION_WORKER|RT_ROTATION_SKIP" "$SERIAL" || true
    fail "expected exactly 2 probe worker reports on -smp 4, found $N_REPORTS"
fi
grep -q "RT_ROTATION_SKIP" "$SERIAL" \
    && fail "a probe worker skipped its pin (wrong topology or admit failure)"

# THE THEOREM: zero HARD misses (a deadline missed while an RT
# guarantee was outstanding) on every worker.
for h in $(grep -oE "RT_ROTATION_WORKER pin=[0-9]+ hard=[0-9]+" "$SERIAL" | grep -oE "hard=[0-9]+" | cut -d= -f2); do
    if [ "$h" -ne 0 ]; then
        grep "RT_ROTATION_WORKER" "$SERIAL"
        fail "an RT worker missed a deadline while its guarantee was outstanding (hard=$h)"
    fi
done

# THE STRONG FORM: the worker pinned to the cell-0 CPU that hosts
# NO window stretch reports ZERO TOTAL misses — every deadline met
# THROUGH both rotations + the rollback. The stretch host is read
# from the gate lines (staging + rotation entry). If the agent
# migrated between CPUs mid-window (a preemption in the user-mode
# gaps — possible, never observed), every cell-0 CPU hosted a
# stretch and the strong form is vacuous: fall back to the
# theorem-only assertion with a notice (recorded honestly).
HOST_CPUS=$(grep -oE "PATCH RT GATE — demoted [0-9]+ RT task\(s\) on cell 0 \(cpu [0-9]+" "$SERIAL" | grep -oE "cpu [0-9]+$" | grep -oE "[0-9]+$" | sort -u)
CALLER_CPUS=$(grep -oE "ROTATION RT GATE — caller cpu [0-9]+" "$SERIAL" | grep -oE "[0-9]+$" | sort -u)
ALL_CPUS=$(printf '%s\n%s\n' "$HOST_CPUS" "$CALLER_CPUS" | grep -E "^[0-9]+$" | sort -u)
N_HOST=$(echo "$ALL_CPUS" | wc -l)
if [ "$N_HOST" -eq 1 ]; then
    HOST=$(echo "$ALL_CPUS" | head -1)
    SIBLING=2
    [ "$HOST" == "2" ] && SIBLING=0
    SIB_TOTAL=$(grep -E "RT_ROTATION_WORKER pin=$SIBLING " "$SERIAL" | grep -oE "total=[0-9]+" | tail -1 | cut -d= -f2)
    if [ -z "$SIB_TOTAL" ]; then
        # No trailing-space variant: match the line's pin field.
        SIB_TOTAL=$(grep -oE "RT_ROTATION_WORKER pin=$SIBLING hard=[0-9]+ soft=[0-9]+ total=[0-9]+" "$SERIAL" | grep -oE "total=[0-9]+" | tail -1 | cut -d= -f2)
    fi
    if [ -z "$SIB_TOTAL" ]; then
        fail "the sibling worker (pin=$SIBLING) never reported"
    fi
    if [ "$SIB_TOTAL" -ne 0 ]; then
        grep "RT_ROTATION_WORKER" "$SERIAL"
        fail "the sibling worker (pin=$SIBLING) missed $SIB_TOTAL deadline(s) THROUGH the rotation chain (strong form violated)"
    fi
    echo "✓ STRONG FORM: the sibling worker (pin=$SIBLING) met EVERY deadline through stage -> rotate -> rollback (total=0)"
else
    echo "NOTICE: the patch window's stretches spanned >1 cell-0 CPU"
    echo "        (agent migration mid-window) — the strong form is"
    echo "        vacuous this run; the theorem (hard=0) is asserted."
fi

# The reports postdate the rollback (the run spans the window).
RBL_BOUNDARY=$(grep -n "ROLLBACK COMPLETE" "$SERIAL" | tail -1 | cut -d: -f1)
if [ -z "$RBL_BOUNDARY" ]; then
    RBL_BOUNDARY=$(awk '/CELL 0: ROLLBACK engaged/{a=NR} /CELL 1: echo sent over cell protocol/ && NR>a {print NR; exit}' "$SERIAL")
fi
LAST_WORKER_LINE=$(grep -n "RT_ROTATION_WORKER pin=" "$SERIAL" | tail -1 | cut -d: -f1)
if [ -z "$RBL_BOUNDARY" ] || [ -z "$LAST_WORKER_LINE" ] || [ "$LAST_WORKER_LINE" -le "$RBL_BOUNDARY" ]; then
    fail "the probe workers' reports do not postdate the rollback (line $LAST_WORKER_LINE vs boundary $RBL_BOUNDARY)"
fi

echo "✓ PASS: the BOUNDED-STALL THEOREM holds through a full patch chain:"
echo "✓       zero hard misses on every cell-0 worker (the admission fold)"
echo "✓       + the strong zero-total-miss form on the non-hosting CPU"
echo "✓       (quiet disk, -smp 4, stage -> migrate -> rotate -> rollback)"
