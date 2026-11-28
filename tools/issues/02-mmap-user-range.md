---
title: "mmap/munmap/brk не проверяют user-диапазон: возможна порча ядра"
labels: security, memory
---

## Где

`src/syscall/mem.rs`:

- `sys_mmap` (строка 101): `MAP_FIXED` принимает любой `addr`, включая
  адреса higher-half (`0xffff8000...`);
- `sys_munmap` (269): `addr` не проверяется на принадлежность user space;
- `sys_brk` (297): не проверяется ни `addr_in_user_space`, ни пересечение
  с mmap-областью.

## Почему это проблема

`paging::map_page`/`unmap_page` работают с **активной** P4. Для
higher-half P4-записи общие с ядром (`create_user_p4` копирует entries
256–511, таблицы shared). Поэтому:

- `mmap(MAP_FIXED, addr=0xffffffff80000000)` перезапишет P1-запись
  **ядра** (или таблицу ядра) — тихая порча кода/данных ядра;
- `munmap(0xffffffff80000000, ...)` снесёт kernel-маппинг в общей
  таблице — падение всех процессов;
- `brk` может «дорасти» до mmap-области и выше (по 16 МиБ за вызов),
  перезаписывая чужие маппинги.

Это не гипотетика: достаточно одного syscall из user space.

## Предлагаемое решение

1. Во всех трёх вызовах проверять `crate::usercopy::addr_in_user_space`
   для `addr` и `addr+len-1` (с `checked_add`).
2. Запретить `MAP_FIXED` вне `[USER_MMAP_BASE, USER_SPACE_TOP)`.
3. `brk`: ограничить сверху началом mmap-области (`USER_MMAP_BASE`).
4. Добавить тест: `mmap`/`munmap`/`brk` с kernel-адресом должны
   возвращать `-EFAULT`/`-EINVAL`, система остаётся жива.
