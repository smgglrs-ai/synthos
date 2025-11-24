#!/bin/bash
set -e

echo "Running TSS/GDT verification harnesses..."
echo ""

echo "=== TSS STRUCTURE VERIFICATION (2 harnesses) ==="
for h in verify_tss_privilege_stack_table_size verify_tss_interrupt_stack_table_size; do
  echo "  Testing $h..."
  cargo kani --harness "$h" catalyst/src/syscall/tss.rs 2>&1 | grep "VERIFICATION" || true
done

echo ""
echo "=== STACK POINTER VERIFICATION (2 harnesses) ==="
for h in verify_kernel_stack_alignment verify_set_kernel_stack_preserves_alignment; do
  echo "  Testing $h..."
  cargo kani --harness "$h" catalyst/src/syscall/tss.rs 2>&1 | grep "VERIFICATION" || true
done

echo ""
echo "=== GDT SELECTOR VERIFICATION (2 harnesses) ==="
for h in verify_gdt_selector_layout verify_privilege_level_encoding; do
  echo "  Testing $h..."
  cargo kani --harness "$h" catalyst/src/syscall/tss.rs 2>&1 | grep "VERIFICATION" || true
done

echo ""
echo "=== USER ISOLATION VERIFICATION (3 harnesses) ==="
for h in verify_user_kernel_privilege_separation verify_kernel_stack_isolation verify_privilege_transition_properties; do
  echo "  Testing $h..."
  cargo kani --harness "$h" catalyst/src/syscall/tss.rs 2>&1 | grep "VERIFICATION" || true
done

echo ""
echo "All 9 TSS/GDT/Isolation harnesses tested!"
