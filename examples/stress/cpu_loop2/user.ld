/* Linker script for cpu_loop2 (custom base address)
 * Base address: 0x500000 (5MB) - different from cpu_loop1 (0x400000)
 * This allows loading both programs simultaneously for testing preemption
 */

ENTRY(_start)

SECTIONS
{
    . = 0x500000;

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
