---
title: "kill не будит родителя, ожидающего wait4: вечная блокировка"
labels: bug, scheduler
---

## Где

`src/syscall/proc.rs:189` — `sys_kill` → `process_manager::terminate_by_pid`.
`src/process_manager.rs:511` — `ProcessManager::terminate` вызывает
`release_irq_owner` и `wake_senders_waiting_for`, но **не**
`set_exit_code_and_wake_parent`.

## Почему это проблема

`set_exit_code_and_wake_parent` вызывается из `exit` (syscall), поэтому
штатное завершение ребёнка будит родителя в `wait4`. Но если ребёнка
убивают через `kill` (или shell-команду `kill <pid>`), родитель,
заблокированный в `WaitKind::Child(pid)`, не разбудится: процесса-ребёнка
уже нет, `wait4` никогда не вернётся. Родитель остаётся `Blocked`
навсегда — утечка слота и зависание программы.

## Предлагаемое решение

- В `terminate()` (или в `terminate_by_pid`) выставлять `exit_pending`/
  `exit_code` (например, `-SIGKILL`) и будить процессы с
  `WaitKind::Child(pid)` — та же логика, что в
  `set_exit_code_and_wake_parent`, но с кодом «убит сигналом».
- Тест: родитель запускает ребёнка-цикл, ждёт `wait4`; из shell —
  `kill <pid>`; родитель должен получить статус и продолжить работу.
