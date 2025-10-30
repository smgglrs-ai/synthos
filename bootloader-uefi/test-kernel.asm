; Simple test kernel for UEFI bootloader testing
; Just has a minimal entry point that loops

section .text
global _start

_start:
    ; Infinite loop
    jmp _start
