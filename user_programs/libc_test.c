/* Нагрузочный тест libc.
 *
 * Проверяет то, что не покрывает hello:
 *   - printf с форматированием (stdio, locale, TLS);
 *   - malloc/free маленький (heap/brk) и большой (mmap);
 *   - qsort (алгоритмы libc);
 *   - getenv (envp от ядра — пустой, ожидаем NULL);
 *   - time/clock_gettime (syscall, vDSO нет).
 *
 * Сборка musl:
 *   third_party/musl-out/bin/musl-gcc -static -O2 \
 *       -o user_programs/libc_test_musl.elf user_programs/libc_test.c
 * Сборка mlibc — см. комментарий в hello_mlibc.c.
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

/* Маркер напрямую в fd 1, минуя stdio: отделяет «main не запустился»
 * от «printf пишет в буфер, но не сбрасывает его». */
static void mark(const char *s) {
    write(1, s, strlen(s));
}

static int cmp_int(const void *a, const void *b) {
    int x = *(const int *)a;
    int y = *(const int *)b;
    return (x > y) - (x < y);
}

int main(void) {
    mark("[main entered]\n");
    printf("libc_test: start\n");
    mark("[after first printf]\n");
    fflush(stdout);
    mark("[after fflush]\n");

    /* 1. printf с разными типами. */
    int n = 42;
    const char *s = "text";
    printf("printf: dec=%d hex=%x str=%s char=%c ptr=%s\n",
           n, n, s, 'Z', s ? "nonnull" : "null");

    /* 2. malloc маленький (brk) и большой (mmap). */
    size_t small_sz = 64;
    char *small = malloc(small_sz);
    if (!small) {
        printf("FAIL: malloc small returned NULL\n");
        return 1;
    }
    memset(small, 'A', small_sz - 1);
    small[small_sz - 1] = '\0';
    printf("malloc small: %zu bytes ok, first=%c\n", small_sz, small[0]);
    free(small);

    size_t big_sz = 256 * 1024;
    char *big = malloc(big_sz);
    if (!big) {
        printf("FAIL: malloc big returned NULL\n");
        return 1;
    }
    memset(big, 'B', big_sz);
    printf("malloc big: %zu bytes ok, last=%c\n", big_sz, big[big_sz - 1]);
    free(big);

    /* 3. qsort. */
    int arr[8] = {5, 3, 9, 1, 7, 2, 8, 4};
    qsort(arr, 8, sizeof(int), cmp_int);
    printf("qsort:");
    for (int i = 0; i < 8; i++) {
        printf(" %d", arr[i]);
    }
    printf("\n");
    if (arr[0] != 1 || arr[7] != 9) {
        printf("FAIL: qsort order wrong\n");
        return 1;
    }

    /* 4. getenv: envp пустой, ожидаем NULL. */
    const char *home = getenv("HOME");
    printf("getenv(HOME) = %s\n", home ? home : "(null)");

    /* 5. time/clock_gettime. */
    time_t t = time(NULL);
    struct timespec ts;
    int rc = clock_gettime(CLOCK_MONOTONIC, &ts);
    printf("time=%ld clock_gettime rc=%d sec=%ld\n",
           (long)t, rc, (long)ts.tv_sec);

    printf("libc_test: done\n");
    fflush(stdout);
    mark("[main returning 0]\n");
    return 0;
}
