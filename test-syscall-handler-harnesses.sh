#!/bin/bash
set -e

echo "Running syscall handler verification harnesses..."
echo ""

echo "=== SYSCALL DISPATCHER VALIDATION (4 harnesses) ==="
for h in verify_invalid_syscall_rejection verify_syscall_return_values verify_syscall_determinism verify_syscall_number_uniqueness; do
  echo "  Testing $h..."
  cargo kani --harness "$h" catalyst/src/syscall/handler.rs 2>&1 | grep "VERIFICATION" || true
done

echo ""
echo "=== SYSCALL IMPLEMENTATION VALIDATION (4 harnesses) ==="
for h in verify_debug_print_length_validation verify_debug_print_null_pointer verify_get_pid_returns_valid_id verify_error_code_distinctness; do
  echo "  Testing $h..."
  cargo kani --harness "$h" catalyst/src/syscall/handler.rs 2>&1 | grep "VERIFICATION" || true
done

echo ""
echo "All 8 syscall handler harnesses tested!"
