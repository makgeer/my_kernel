---
title: "mprotect(PROT_NONE) + munmap теряет физический фрейм (утечка)"
labels: memory
---

## Где

`src/syscall/mem.rs:207` — `sys_mprotect`: для `PROT_NONE` снимает
`PRESENT`, сохраняя адрес фрейма в PTE.
`src/syscall/mem.rs:269` — `sys_munmap` освобождает фрейм только если
`paging::translate(page)` вернул адрес, а `translate` требует `PRESENT`.

## Почему это проблема

Последовательность `mprotect(p, len, PROT_NONE)` → `munmap(p, len)`
(типична для `malloc`/`free` в musl: память «отравляется» PROT_NONE
перед возвратом) оставляет физические страницы выделенными навсегда:
`translate` возвращает `None`, `pmm::dealloc_frame` не вызывается.

## Предлагаемое решение

- В `sys_munmap` читать адрес фрейма напрямую из PTE без требования
  `PRESENT` (например, `paging::frame_in_p4(p4, page)`), либо
- в `sys_mprotect(PROT_NONE)` не снимать `PRESENT`, а выставлять
  комбинацию флагов, при которой доступ запрещён, но PTE читается
  (например, оставить `PRESENT` и снять `USER_ACCESSIBLE` — тогда
  ring 3 получит #PF, а `translate` продолжит работать).
- Тест: `mmap` → `mprotect(PROT_NONE)` → `munmap`; счётчик свободных
  фреймов PMM не меняется.
