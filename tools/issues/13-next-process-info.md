---
title: "NextProcessInfo дублирует ProcessContext: три места ручного копирования"
labels: tech-debt, scheduler
---

## Где

`src/process_manager.rs:21` — `NextProcessInfo` (23 поля, почти копия
`ProcessContext`).
Ручное копирование полей в трёх местах:

- `switch_to_next_after_exit` (≈65),
- `block_current_and_switch` (≈972),
- `yield_current_and_switch` (≈1571).

## Почему это проблема

Добавление поля в `ProcessContext` требует не забыть его в
`NextProcessInfo` и во всех трёх копированиях. Это уже кусалось:
`fs_base` был продублирован, а применение `%fs` при вытеснении
отсутствовало (исправлено 2026-11-28). Следующее поле (`gs_base`,
FPU-состояние) с высокой вероятностью повторит историю.

## Предлагаемое решение

- `type NextProcessInfo = ProcessContext;` либо возвращать
  `(usize, ProcessContext)`.
- Копирование — одно место (например, `fn snapshot(&self) -> ProcessContext`).
- Проверить, что `apply_process_switch` принимает `&ProcessContext`
  и не требует отдельной структуры.
