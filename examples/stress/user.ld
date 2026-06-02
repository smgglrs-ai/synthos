/* Linker script for SynthOS user programs
 * Base address: 0x400000 (4MB)
 * Each process has its own page tables, so all programs
 * can use the same virtual address.
 */

ENTRY(_start)

SECTIONS
{
    . = 0x400000;

    .rodata : ALIGN(4K) {
        *(.rodata .rodata.*)
    }

    .text : ALIGN(4K) {
        *(.text .text.*)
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
