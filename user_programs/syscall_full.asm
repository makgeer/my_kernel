; syscall_full.asm — проверка полного стека системных вызовов.
;
; Сценарий:
;   1. getpid (#39)
;   2. open("/bin/hello.elf", O_RDONLY) (#2)
;   3. read(fd, buf, 64) (#0)
;   4. close(fd) (#3)
;   5. mmap(NULL, 4096, RW, PRIVATE|ANONYMOUS, -1, 0) (#9)
;   6. brk(0) (#12)
;   7. write(1, "SYS OK\n") (#1)
;   8. exit(0) (#60)
;
; При ошибке любого шага печатает "SYS FAIL\n" и завершается с кодом 1.

BITS 64

section .text
global _start

_start:
    ; --- getpid ---
    mov rax, 39
    int 0x80
    test rax, rax
    js fail

    ; --- open("/bin/hello.elf", O_RDONLY) ---
    mov rax, 2
    lea rdi, [rel path]
    xor rsi, rsi
    xor rdx, rdx
    int 0x80
    test rax, rax
    js fail
    mov r12, rax            ; fd

    ; --- read(fd, buf, 64) ---
    mov rax, 0
    mov rdi, r12
    lea rsi, [rel buf]
    mov rdx, 64
    int 0x80
    test rax, rax
    jle fail

    ; --- close(fd) ---
    mov rax, 3
    mov rdi, r12
    int 0x80
    test rax, rax
    jnz fail

    ; --- mmap(NULL, 4096, PROT_READ|PROT_WRITE,
    ;          MAP_PRIVATE|MAP_ANONYMOUS, -1, 0) ---
    mov rax, 9
    xor rdi, rdi
    mov rsi, 4096
    mov rdx, 3              ; PROT_READ | PROT_WRITE
    mov r10, 0x22           ; MAP_PRIVATE | MAP_ANONYMOUS
    mov r8, -1
    xor r9, r9
    int 0x80
    test rax, rax
    js fail
    mov r12, rax            ; адрес mmap-области

    ; Второй syscall между mmap и записью: проверяем, что контекст
    ; (в частности r12) переживает вход/выход из ring 0.
    mov rax, 39
    int 0x80

    ; Проверяем, что память действительно доступна на запись.
    mov rdx, 0x1122334455667788
    mov [r12], rdx
    mov rcx, [r12]
    cmp rcx, rdx
    jne fail

    ; --- brk(0) ---
    mov rax, 12
    xor rdi, rdi
    int 0x80
    test rax, rax
    js fail

    ; --- write(1, "SYS OK\n", 7) ---
    mov rax, 1
    mov rdi, 1
    lea rsi, [rel ok_msg]
    mov rdx, ok_len
    int 0x80

    ; --- exit(0) ---
    mov rax, 60
    xor rdi, rdi
    int 0x80
    hlt

fail:
    mov rax, 1
    mov rdi, 1
    lea rsi, [rel fail_msg]
    mov rdx, fail_len
    int 0x80

    mov rax, 60
    mov rdi, 1
    int 0x80
    hlt

section .data
path:     db "/bin/hello.elf", 0
ok_msg:   db "SYS OK", 10
ok_len    equ $ - ok_msg
fail_msg: db "SYS FAIL", 10
fail_len  equ $ - fail_msg

section .bss
buf:      resb 64
