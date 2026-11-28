---
title: "Документация отстаёт от кода: README, Documents.md, help/motd"
labels: docs
---

## Где

- `README.md` — нет `syscall`-инструкции, `mprotect`, `libc_test`,
  UEFI/ESP, двух libc-образов.
- `Documents.md` — таблица syscalls без `writev` (#20), `mprotect` (#10),
  `exit_group` (#231), `set_tid_address` (#218), `arch_prctl` (#158);
  раздел «План развития» устарел.
- `src/shell.rs` — `help`/motd не упоминают `libc_test`, различия
  образов `boot-musl.iso` / `boot-mlibc.iso`.

## Почему это проблема

Документация — единственный вход для нового участника. Сейчас она
описывает состояние до musl/mlibc и до UEFI: человек, клонировавший
репозиторий, не поймёт, какие syscalls есть, как собрать образ с
нужной libc и почему UEFI-загрузка выглядит иначе.

## Предлагаемое решение

- Обновить таблицу syscalls из `src/syscall/mod.rs` (единый источник).
- Добавить раздел «Сборка образов»: `--libc=musl|mlibc|both`, ESP,
  Secure Boot off.
- В `help`: `libc_test`, `run /bin/libc_test_musl.elf`.
- Проверить, что README не упоминает удалённые команды/файлы.
- Держать `Documents.md` в синхронизации при каждом новом syscall
  (чек-лист в PR).
