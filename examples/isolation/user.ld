ENTRY(_start)
SECTIONS
{
    . = 0x400000;
    .rodata : ALIGN(4K) { *(.rodata .rodata.*) }
    .text : ALIGN(4K) { *(.text .text.*) }
    .data : ALIGN(4K) { *(.data .data.*) }
    .bss : ALIGN(4K) { *(.bss .bss.*) *(COMMON) }
    /DISCARD/ : { *(.comment) *(.gnu.hash) *(.eh_frame) *(.eh_frame_hdr) }
}
