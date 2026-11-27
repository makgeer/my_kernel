/* НОВЫЙ КОД (бирюзовый, правило .kodaruls п.6): тест musl на Malinka.
 * Сборка:
 *   third_party/musl-out/bin/musl-gcc -static -O2 -o user_programs/hello_musl.elf user_programs/hello_musl.c
 */
#include <unistd.h>
#include <string.h>

int main(int argc, char **argv) {
    const char *msg = "Hello from musl static binary on Malinka!\n";
    write(1, msg, strlen(msg));
    if (argc > 0 && argv[0]) {
        const char *p = "argv[0] = ";
        write(1, p, strlen(p));
        write(1, argv[0], strlen(argv[0]));
        write(1, "\n", 1);
    }
    return 0;
}
