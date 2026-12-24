# Small, freestanding Win64 console programs for the QEMU text test only.
# Each ends via a different path back to the kernel.
.text
.globl entry
entry:
.ifdef fault
    ud2
.else
.ifdef hang
1:  pause
    jmp 1b
.else
    movl $37, value(%rip)
    movl value(%rip), %eax
    ret
.data
value: .long 0
.endif
.endif
