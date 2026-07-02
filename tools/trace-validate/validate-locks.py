#!/usr/bin/env python3
"""
Trace-to-Spec Lock Ordering Validator

Parses SynthOS serial trace output and validates lock ordering against
the formal specification from formal/tla/LOCK_ORDER.md.

Usage:
    python3 validate-locks.py < serial-output.log
    python3 validate-locks.py serial-output.log

Input format (from catalyst trace channel):
    T cpu=0 pid=1 sc=0xff0b arg1=1 ...   # lock event: sc=0xFFxx, arg1=event_type
    Where xx = LockId, arg1: 1=acquire, 2=release, 3=try_lock_fail

Output:
    Reports ordering violations, deadlock risks, and statistics.
"""

import sys
import re
from collections import defaultdict
from dataclasses import dataclass, field

# Lock IDs must match catalyst/src/lock_order.rs LockId enum
LOCK_NAMES = {
    0: "FRAME_ALLOCATOR",
    1: "PT_FRAME_ALLOCATOR",
    2: "SCHEDULER",
    3: "VMA_TABLE",
    4: "MEM_CAP_TABLE",
    5: "IO_CAP_TABLE",
    6: "SERVICE_REGISTRY",
    7: "CAPABILITY_AUTHORITY",
    8: "RAMFS",
    9: "FD_TABLE",
    10: "POLICY_SERVER_PID",
    11: "IDT",
    12: "PICS",
    13: "KEYBOARD_STATE",
    14: "APIC_VIRT_ADDR",
    15: "PAGE_TABLE",
    16: "IPC",
}

LOCK_LEVELS = {
    16: 2,  # IPC
    15: 1,  # PAGE_TABLE
}
# All others are level 0

ALLOWED_NESTING = {
    (16, 2),   # IPC -> SCHEDULER
    (16, 0),   # IPC -> FRAME_ALLOCATOR
    (15, 1),   # PAGE_TABLE -> PT_FRAME_ALLOCATOR
}

EVENT_NAMES = {1: "acquire", 2: "release", 3: "try_lock_fail"}

TRACE_LINE = re.compile(
    r"T\s+cpu=(\d+)\s+pid=(\d+)\s+sc=0x([0-9a-fA-F]+)\s+arg1=(\d+)"
)


@dataclass
class Violation:
    cpu: int
    timestamp: str
    held: list
    acquiring: int
    kind: str


@dataclass
class CpuState:
    held_stack: list = field(default_factory=list)
    acquire_count: int = 0
    release_count: int = 0
    try_fail_count: int = 0


def level_of(lock_id):
    return LOCK_LEVELS.get(lock_id, 0)


def validate(lines):
    cpu_states = defaultdict(CpuState)
    violations = []
    total_events = 0

    for line_no, line in enumerate(lines, 1):
        m = TRACE_LINE.search(line)
        if not m:
            continue

        cpu = int(m.group(1))
        sc_hex = m.group(3)
        sc = int(sc_hex, 16)

        if (sc & 0xFF00) != 0xFF00:
            continue

        lock_id = sc & 0xFF
        event = int(m.group(4))
        total_events += 1

        state = cpu_states[cpu]

        if event == 1:  # acquire
            state.acquire_count += 1

            for held_id in state.held_stack:
                held_level = level_of(held_id)
                new_level = level_of(lock_id)

                if new_level > held_level:
                    violations.append(Violation(
                        cpu=cpu,
                        timestamp=f"line {line_no}",
                        held=list(state.held_stack),
                        acquiring=lock_id,
                        kind="level_order",
                    ))

                if new_level == held_level == 0 and held_id != lock_id:
                    if (held_id, lock_id) not in ALLOWED_NESTING:
                        violations.append(Violation(
                            cpu=cpu,
                            timestamp=f"line {line_no}",
                            held=list(state.held_stack),
                            acquiring=lock_id,
                            kind="leaf_nesting",
                        ))

                if held_id == lock_id:
                    violations.append(Violation(
                        cpu=cpu,
                        timestamp=f"line {line_no}",
                        held=list(state.held_stack),
                        acquiring=lock_id,
                        kind="double_acquire",
                    ))

            state.held_stack.append(lock_id)

        elif event == 2:  # release
            state.release_count += 1
            if lock_id in state.held_stack:
                state.held_stack.remove(lock_id)

        elif event == 3:  # try_lock_fail
            state.try_fail_count += 1

    # Report
    print(f"=== Lock Trace Validation Report ===")
    print(f"Total lock events: {total_events}")
    print(f"CPUs observed: {sorted(cpu_states.keys())}")
    print()

    for cpu, st in sorted(cpu_states.items()):
        print(f"  CPU {cpu}: {st.acquire_count} acquires, "
              f"{st.release_count} releases, "
              f"{st.try_fail_count} try_lock failures")
        if st.held_stack:
            names = [LOCK_NAMES.get(lid, f"?{lid}") for lid in st.held_stack]
            print(f"    WARNING: locks still held at end: {names}")
    print()

    if violations:
        print(f"VIOLATIONS FOUND: {len(violations)}")
        for v in violations:
            held_names = [LOCK_NAMES.get(h, f"?{h}") for h in v.held]
            acq_name = LOCK_NAMES.get(v.acquiring, f"?{v.acquiring}")
            print(f"  [{v.kind}] CPU {v.cpu} at {v.timestamp}: "
                  f"acquiring {acq_name} while holding {held_names}")
        return 1
    else:
        print("No lock ordering violations detected.")
        return 0


def main():
    if len(sys.argv) > 1:
        with open(sys.argv[1]) as f:
            lines = f.readlines()
    else:
        lines = sys.stdin.readlines()

    sys.exit(validate(lines))


if __name__ == "__main__":
    main()
