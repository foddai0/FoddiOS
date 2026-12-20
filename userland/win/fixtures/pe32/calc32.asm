; calc32.exe: a 32-bit x86 Windows program made by hand, without a
; linker: the PE32 headers, one code section and one import section are
; written out below (from Microsoft's "PE Format" specification).
;
; It computes a value in 32-bit code and exits with it through
; KERNEL32.dll!ExitProcess, which winrun reaches through a thunk
; (ADR-0081). The computation proves the code runs in 32-bit mode: the
; one-byte `inc`/`dec` (0x40-0x4f) are REX prefixes in 64-bit mode. A
; long loop makes sure timer interrupts land in 32-bit code and the
; thread comes back to it.
;
; Built with `nasm -f bin`. Exit code 32 when the code ran as 32-bit code.

bits 32
BASE equ 0x10000000

%define rva(x) ((x) - idata + 0x2000)

        ; ---- DOS header: only "MZ" and the offset of the PE header matter.
mz:     db "MZ"
        times 0x3c - ($ - $$) db 0
        dd pe - $$

pe:     db "PE", 0, 0
        ; COFF header
        dw 0x14c                ; machine: i386
        dw 2                    ; sections
        dd 0, 0, 0              ; time stamp, symbol table, symbols
        dw opt_end - opt        ; optional header size
        dw 0x0103               ; relocations stripped, executable, 32-bit
opt:    dw 0x10b                ; PE32
        db 0, 0                 ; linker version
        dd 0x200, 0x200, 0      ; code, initialized and uninitialized data sizes
        dd 0x1000               ; entry point
        dd 0x1000, 0x2000       ; base of code, base of data
        dd BASE                 ; image base
        dd 0x1000, 0x200        ; section and file alignment
        dw 6, 0, 0, 0, 6, 0     ; OS, image and subsystem versions
        dd 0                    ; Win32 version
        dd 0x3000               ; size of image
        dd 0x200                ; size of headers
        dd 0                    ; checksum
        dw 3                    ; subsystem: console
        dw 0                    ; DLL characteristics
        dd 0x100000, 0x1000     ; stack reserve and commit
        dd 0x100000, 0x1000     ; heap reserve and commit
        dd 0                    ; loader flags
        dd 16                   ; data directories
        dd 0, 0                 ; export
        dd 0x2000, 40           ; import
        times 14 dd 0, 0
opt_end:
        ; Section table
        db ".text", 0, 0, 0
        dd 0x1000, 0x1000       ; virtual size and address
        dd 0x200, text          ; raw size and offset
        dd 0, 0, 0
        dd 0x60000020           ; code, execute, read
        db ".idata", 0, 0
        dd 0x1000, 0x2000
        dd 0x200, idata
        dd 0, 0, 0
        dd 0xc0000040           ; initialized data, read, write
        times 0x200 - ($ - $$) db 0

        ; ---- .text (RVA 0x1000)
text:
        xor eax, eax
        mov ecx, 8
.sum:   add eax, ecx            ; 8 + 7 + ... + 1 = 36
        dec ecx                 ; 0x49: REX.WB in 64-bit mode
        jnz .sum
        mov ecx, 4
.down:  dec eax                 ; 0x48: REX.W in 64-bit mode
        dec ecx
        jnz .down               ; 32
        ; Spin for a while (a fraction of a second) without changing EAX.
        mov edx, 20000000
.spin:  dec edx
        jnz .spin
        push eax
        call [BASE + rva(iat)]  ; ExitProcess(32)
        int3
        times 0x400 - ($ - $$) db 0

        ; ---- .idata (RVA 0x2000)
idata:
        dd rva(ilt), 0, 0, rva(dll), rva(iat)
        dd 0, 0, 0, 0, 0
ilt:    dd rva(hint), 0
iat:    dd rva(hint), 0
hint:   dw 0
        db "ExitProcess", 0
dll:    db "KERNEL32.dll", 0
        times 0x600 - ($ - $$) db 0
