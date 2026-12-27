// La alarma puede sonar entre mirar si ha sonado y ponerse a esperarla: entonces no llega ninguna más.
#include <signal.h>
#include <sys/time.h>
#include <unistd.h>

static volatile sig_atomic_t rang;

static void on_alarm(int number) {
    (void)number;
    rang = 1;
}

int main(void) {
    struct itimerval soon = {.it_value = {.tv_usec = 10000}};
    signal(SIGALRM, on_alarm);
    setitimer(ITIMER_REAL, &soon, 0);
    if (!rang) pause();
    return 0;
}
