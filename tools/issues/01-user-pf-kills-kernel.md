---
title: "user #PF роняет ядро вместо завершения процесса"
labels: bug, security
---

## Где

`src/interrupts.rs:703` — `page_fault_handler`:

```rust
if cs_rpl == PrivilegeLevel::Ring3 {
    ...
    crate::gdt::kernel_panic("Unexpected page fault in user mode");
}
```

## Почему это проблема

Любое обращение user-программы к невалидному адресу (NULL, освобождённая
память, выход за границу буфера) — это **штатная** ситуация: ядро должно
завершить процесс, а не систему. Сейчас обрабатывается только guard page
стека; все остальные #PF из ring 3 уходят в `kernel_panic`.

Последствие: одна ошибка в busybox/musl-программе останавливает всю ОС.
Для «полноценной ОС» и для запуска реальных программ (busybox sh) это
блокер.

## Предлагаемое решение

- В ветке ring 3: `panic_current("segfault")` (завершение процесса),
  а не `kernel_panic`.
- Отличить #PF в обработчике syscall (kernel mode, CS.RPL=0) — там
  действительно нужна диагностика, но и её лучше превращать в
  `-EFAULT`, если адрес пришёл из user space (см. issue про usercopy).
- Добавить в лог CR2/RIP/err_code для разбора (уже есть частично).
