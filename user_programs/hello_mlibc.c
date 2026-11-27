/* НОВЫЙ КОД (бирюзовый, правило .kodaruls п.6): тест mlibc на Malinka.
 * Сборка (mlibc linux sysdeps, статически, без PIE):
 *   gcc -nostdinc -isystem third_party/mlibc-out/include -O2 \
 *       -static -no-pie -nostartfiles \
 *       -o user_programs/hello_mlibc.elf user_programs/hello_mlibc.c \
 *       third_party/mlibc-out/lib/crt1.o third_party/mlibc-out/lib/crti.o \
 *       -Lthird_party/mlibc-out/lib -lc -lgcc \
 *       third_party/mlibc-out/lib/crtn.o
 */
#include <unistd.h>
#include <string.h>

int main(int argc, char **argv) {
    const char *msg = "Hello from mlibc static binary on Malinka!\n";
    write(1, msg, strlen(msg));
    if (argc > 0 && argv[0]) {
        const char *p = "argv[0] = ";
        write(1, p, strlen(p));
        write(1, argv[0], strlen(argv[0]));
        write(1, "\n", 1);
    }
    return 0;
}
