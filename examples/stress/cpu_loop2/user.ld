/* Linker script for cpu_loop2
 * Base address: 0x1000000 (same as cpu_loop1)
 * Per-process page tables (Phase 8) isolate each program's virtual address space
 */

ENTRY(_start)

SECTIONS
{
    . = 0x2000000;

    .text : ALIGN(4K) {
        *(.text .text.*)
    }

    .rodata : ALIGN(4K) {
        *(.rodata .rodata.*)
    }

    .data : ALIGN(4K) {
        *(.data .data.*)
    }

    .bss : ALIGN(4K) {
        *(.bss .bss.*)
        *(COMMON)
    }

    /DISCARD/ : {
        *(.comment)
        *(.gnu.hash)
        *(.eh_frame)
        *(.eh_frame_hdr)
    }
}
