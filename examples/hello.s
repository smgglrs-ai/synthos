.global _start
.section .text
_start:
    # Simple hello world that just exits
    # In a real program this would print, but for testing we just return
    mov $60, %rax  # sys_exit
    xor %rdi, %rdi # exit code 0
    syscall
    # Fallback infinite loop
    jmp .
