; НОВЫЙ КОД (бирюзовый, правило .kodaruls п.6): проверка инструкции `syscall`.
; Та же ABI, что у int 0x80 (rax = номер, rdi/rsi/rdx = аргументы),
; но вход в ядро — инструкцией syscall, как делает musl.
; Компиляция: автоматически в build.rs (nasm + ld).

BITS 64

section .rodata
msg:     db "Hello via syscall instruction!", 10
msg_len  equ $ - msg
ok_msg:  db "syscall: write returned length, exit works", 10
ok_len   equ $ - ok_msg

section .text
global _start
_start:
    ; write(1, msg, msg_len)
    mov eax, 1
    mov edi, 1
    lea rsi, [rel msg]
    mov edx, msg_len
    syscall

    ; Проверяем возврат: rax должен быть равен msg_len.
    cmp rax, msg_len
    jne .bad

    ; write(1, ok_msg, ok_len) — тоже через syscall.
    mov eax, 1
    mov edi, 1
    lea rsi, [rel ok_msg]
    mov edx, ok_len
    syscall

    ; exit(0)
    mov eax, 60
    xor edi, edi
    syscall

.bad:
    ; exit(1) — возврат из syscall неверен.
    mov eax, 60
    mov edi, 1
    syscall

hang:
    jmp hang
