; The BIOS part of the stand-in for another system (tools/mkother.sh): boot
; code for the first sector of its disk. It loads the first sector of the
; system's own data partition and prints the text found there on COM1, so
; the test sees that both are as the system left them.

bits 16
org 0x7c00

DATA_LBA equ 239616         ; its reserved partition (tools/mkother.sh)

start:
    cli
    xor ax, ax
    mov ds, ax
    mov es, ax
    mov ss, ax
    mov sp, 0x7c00
    sti
    mov [drive], dl         ; the disk we were started from
    mov si, hello
    call print
    mov si, packet
    mov ah, 0x42
    mov dl, [drive]
    int 0x13
    jc failed
    mov si, 0x8000
    call print
halt:
    hlt
    jmp halt
failed:
    mov si, error
    call print
    jmp halt

print:                      ; the text at SI, up to its zero
    lodsb
    test al, al
    jz .done
    mov ah, al
    mov dx, 0x3fd
.wait:
    in al, dx
    test al, 0x20
    jz .wait
    mov al, ah
    mov dx, 0x3f8
    out dx, al
    jmp print
.done:
    ret

align 4
packet:
    db 16, 0
    dw 1                    ; sectors
    dw 0x8000, 0            ; to 0000:8000
    dq DATA_LBA
drive: db 0
hello: db 13, 10, "OTHER: boot code running", 13, 10, 0
error: db "OTHER: cannot read its partition", 13, 10, 0

times 440 - ($ - $$) db 0
