// Lo que el procesador y `/proc` podrían contar de más: números al azar y cosas que mide el kernel.
#define _GNU_SOURCE
#include <cpuid.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

static int show(int folder, const char *path) {
    char text[4096];
    int file = openat(folder, path, O_RDONLY);
    ssize_t size;
    if (file < 0) {
        return 1;
    }
    printf("== %s\n", path);
    while ((size = read(file, text, sizeof(text))) > 0) {
        fwrite(text, 1, size, stdout);
    }
    close(file);
    return size != 0;
}

static int asks[2];

// Un hilo que pierde la CPU cerca de un `CPUID` tiene que perderla siempre en el mismo sitio.
static void *ask(void *mine) {
    unsigned a, b, c, d;
    for (int i = 0; i < 400; i++) {
        __cpuid_count(i % 2 ? 1 : 7, 0, a, b, c, d);
        if ((i % 2 ? c >> 30 : b >> 18) & 1) {
            *(int *)mine += 1;
        }
        if (i % 100 == 0) {
            usleep(1);
        }
    }
    return 0;
}

int main(void) {
    pthread_t threads[2];
    char path[64];
    int failed = 0, folder;
    for (int i = 0; i < 2; i++) {
        failed |= pthread_create(&threads[i], 0, ask, &asks[i]);
    }
    snprintf(path, sizeof(path), "/proc/self/task/%d/status", gettid());
    failed |= show(AT_FDCWD, "/proc/self/status");
    failed |= show(AT_FDCWD, "/proc/thread-self/status");
    failed |= show(AT_FDCWD, path);
    failed |= show(AT_FDCWD, "/proc/1/status");
    failed |= show(AT_FDCWD, "/proc/1/stat");
    failed |= show(AT_FDCWD, "/proc/1/cmdline");
    failed |= show(AT_FDCWD, "/proc/self/statm");
    folder = open("/proc/self", O_RDONLY | O_DIRECTORY);
    failed |= show(folder, "status");
    failed |= show(folder, "stat");
    failed |= show(AT_FDCWD, "/proc/cpuinfo");
    failed |= show(AT_FDCWD, "/proc/sys/kernel/random/uuid");
    failed |= show(AT_FDCWD, "/proc/sys/kernel/random/uuid");
    for (int i = 0; i < 2; i++) {
        failed |= pthread_join(threads[i], 0);
    }
    printf("random instructions seen: %d\n", asks[0] + asks[1]);
    return failed;
}
