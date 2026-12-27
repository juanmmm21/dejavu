// Un proceso nuevo que espera dando vueltas desde su primera instrucción. Con `clone` a pelo, porque los hilos y los
// `fork` de glibc empiezan con una llamada al sistema.
#define _GNU_SOURCE
#include <sched.h>
#include <signal.h>
#include <sys/wait.h>

static volatile int ready;
static char stack[65536] __attribute__((aligned(16)));

static int spin(void *unused) {
    (void)unused;
    while (!ready) {
    }
    return 0;
}

int main(void) {
    int child = clone(spin, stack + sizeof stack, CLONE_VM | SIGCHLD, 0);
    ready = 1;
    return waitpid(child, 0, 0) == child ? 0 : 1;
}
