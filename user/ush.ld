/* Линкер-скрипт user-space программ Malinka.

   Базовый адрес совпадает с USER_CODE_BASE ядра (0x400000000000).
   .text/.rodata попадают в сегмент R E, .data/.bss — в отдельный
   PT_LOAD с флагом RW (ядро применяет W^X при загрузке ELF). */

ENTRY(_start)

SECTIONS
{
    . = 0x400000000000;

    .text : {
        *(.text*)
    }

    .rodata : {
        *(.rodata*)
        *(.eh_frame*)
    }

    . = ALIGN(0x1000);

    .data : {
        *(.data*)
        *(.got*)
    }

    .bss : {
        *(.bss*)
        *(COMMON)
    }
}
