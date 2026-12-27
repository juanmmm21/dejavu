// Cambiar de programa desde un hilo que no es el primero: los demás mueren y el que queda pasa a ser el primero.
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/syscall.h>
#include <sys/wait.h>
#include <unistd.h>

#define CHECK(what)                                                  \
    do {                                                             \
        if (!(what)) {                                               \
            printf("line %d: %s (errno %d)\n", __LINE__, #what, errno); \
            fflush(stdout);                                          \
            _exit(1);                                                \
        }                                                            \
    } while (0)

enum { JOINS, QUITS, SPINS, READS, FIRST, ALONE, CASES };

static const char *program;
static int pipes[2];
static volatile int spinning = 1;

static void *spin(void *unused) {
    while (spinning) {
    }
    return unused;
}

static void *rest(void *unused) {
    for (;;) {
        sleep(1000);
    }
    return unused;
}

static void *read_forever(void *unused) {
    char byte;
    CHECK(read(pipes[0], &byte, 1) == 1);
    return unused;
}

static void replace(int next) {
    char number[16], pid[16];
    snprintf(number, sizeof(number), "%d", next);
    snprintf(pid, sizeof(pid), "%d", getpid());
    execl(program, program, number, pid, (char *)0);
    CHECK(!"replaced");
}

static void *replace_later(void *next) {
    // Si no se puede, nadie muere y todo sigue igual.
    CHECK(execl("/not/there", "there", (char *)0) == -1 && errno == ENOENT);
    CHECK(gettid() != getpid());
    replace((int)(long)next);
    return 0;
}

static void begin(void *(*body)(void *), void *value, pthread_t *thread) {
    pthread_t other;
    CHECK(pthread_create(thread ? thread : &other, 0, body, value) == 0);
}

static void step(int which) {
    pthread_t thread;
    void *next = (void *)(long)(which + 1);
    CHECK(pipe(pipes) == 0);
    switch (which) {
    case JOINS:
        begin(rest, 0, 0);
        begin(replace_later, next, &thread);
        pthread_join(thread, 0);
        break;
    case QUITS:
        begin(replace_later, next, 0);
        pthread_exit(0);
    case SPINS:
        begin(spin, 0, 0);
        begin(replace_later, next, 0);
        spin(0);
        break;
    case READS:
        begin(read_forever, 0, 0);
        begin(replace_later, next, 0);
        read_forever(0);
        break;
    case FIRST:
        // El primero también se lleva por delante a los demás.
        begin(spin, 0, 0);
        begin(read_forever, 0, 0);
        replace(which + 1);
        break;
    case ALONE:
        replace(which + 1);
    }
    CHECK(!"still here");
}

static int threads(void) {
    char text[4096], *found;
    int file = open("/proc/self/status", O_RDONLY);
    ssize_t size = read(file, text, sizeof(text) - 1);
    CHECK(size > 0);
    text[size] = 0;
    close(file);
    found = strstr(text, "Threads:");
    CHECK(found);
    return atoi(found + 8);
}

int main(int count, char **arguments) {
    program = arguments[0];
    if (count == 1) {
        // Una vez como hijo, y otra como el programa que se está probando.
        pid_t child = fork();
        int status;
        CHECK(child >= 0);
        if (child != 0) {
            CHECK(waitpid(child, &status, 0) == child);
            CHECK(WIFEXITED(status) && WEXITSTATUS(status) == 7);
        } else {
            setenv("CHILD", "yes", 1);
        }
        step(JOINS);
    }
    CHECK(getpid() == atoi(arguments[2]));
    CHECK(gettid() == getpid());
    CHECK(threads() == 1);
    if (atoi(arguments[1]) < CASES) {
        step(atoi(arguments[1]));
    }
    printf("%d is still itself\n", getpid());
    fflush(stdout);
    return getenv("CHILD") ? 7 : 0;
}
