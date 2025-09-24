#!/bin/bash
# SynthOS QEMU Test Runner
#
# This script runs the SynthOS kernel in QEMU for testing and development.

set -e

KERNEL_IMAGE="target/x86_64-unknown-none/debug/bootimage-catalyst.bin"

if [ ! -f "$KERNEL_IMAGE" ]; then
    echo "Kernel image not found. Building..."
    cargo bootimage --bin catalyst
fi

echo "Starting SynthOS Catalyst in QEMU..."
echo "Press Ctrl+A, X to exit QEMU"
echo "Serial output will appear below:"
echo "================================"

qemu-system-x86_64 \
    -drive format=raw,file="$KERNEL_IMAGE" \
    -serial stdio \
    -display none \
    -device isa-debug-exit,iobase=0xf4,iosize=0x04 \
    -m 64M \
    -cpu qemu64 \
    -no-reboot \
    -no-shutdown