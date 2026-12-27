// Los temporizadores de Linux, uno a uno. Todo lo que comprueba vale también en un ordenador normal.
#define _GNU_SOURCE
#include <errno.h>
#include <poll.h>
#include <pthread.h>
#include <semaphore.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/signalfd.h>
#include <sys/time.h>
#include <sys/timerfd.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define CHECK(condition)                                                  \
    do {                                                                  \
        if (!(condition)) {                                               \
            printf("line %d: %s (errno %d)\n", __LINE__, #condition, errno); \
            exit(1);                                                      \
        }                                                                 \
    } while (0)

static const long MS = 1000000;
static volatile sig_atomic_t rang;
static volatile int last_value;
static sem_t noticed;

static void on_signal(int number) {
    (void)number;
    rang++;
}

static void on_value(int number, siginfo_t *info, void *context) {
    (void)number;
    (void)context;
    CHECK(info->si_code == SI_TIMER);
    last_value = info->si_value.sival_int;
    rang++;
}

static void on_thread(union sigval value) {
    last_value = value.sival_int;
    sem_post(&noticed);
}

static void handle(int number, int flags) {
    struct sigaction action = {.sa_handler = on_signal, .sa_flags = flags};
    CHECK(sigaction(number, &action, NULL) == 0);
    rang = 0;
}

static struct itimerspec spec(long first, long interval) {
    struct itimerspec it = {{interval / 1000, interval % 1000 * MS}, {first / 1000, first % 1000 * MS}};
    return it;
}

static void rest(long milliseconds) {
    struct timespec time = {milliseconds / 1000, milliseconds % 1000 * MS};
    while (nanosleep(&time, &time) != 0) CHECK(errno == EINTR);
}

static long now(void) {
    struct timespec time;
    clock_gettime(CLOCK_MONOTONIC, &time);
    return time.tv_sec * 1000 + time.tv_nsec / MS;
}

static void set(int timer, long first, long interval) {
    struct itimerspec it = spec(first, interval);
    CHECK(timerfd_settime(timer, 0, &it, NULL) == 0);
}

static void set_real(long first, long interval) {
    struct itimerval it = {{interval / 1000, interval % 1000 * 1000}, {first / 1000, first % 1000 * 1000}};
    CHECK(setitimer(ITIMER_REAL, &it, NULL) == 0);
}

static void files(void) {
    uint64_t laps = 0;
    int timer = timerfd_create(CLOCK_MONOTONIC, TFD_NONBLOCK);
    CHECK(timer >= 0);
    CHECK(read(timer, &laps, 8) == -1 && errno == EAGAIN);

    long start = now();
    set(timer, 500, 0);
    struct pollfd wanted = {.fd = timer, .events = POLLIN};
    CHECK(poll(&wanted, 1, 5) == 0);
    CHECK(poll(&wanted, 1, -1) == 1 && now() - start >= 500);
    CHECK(read(timer, &laps, 4) == -1 && errno == EINVAL);
    CHECK(read(timer, &laps, 8) == 8 && laps == 1);
    CHECK(read(timer, &laps, 8) == -1 && errno == EAGAIN);

    // Las vueltas que nadie mira se cuentan juntas.
    set(timer, 20, 20);
    rest(90);
    CHECK(read(timer, &laps, 8) == 8 && laps >= 4);
    struct itimerspec left;
    CHECK(timerfd_gettime(timer, &left) == 0);
    CHECK(left.it_interval.tv_nsec == 20 * MS && left.it_value.tv_nsec <= 20 * MS);
    CHECK(poll(&wanted, 1, -1) == 1);
    set(timer, 0, 0);
    CHECK(poll(&wanted, 1, 0) == 0);
    CHECK(timerfd_gettime(timer, &left) == 0 && left.it_value.tv_nsec == 0);

    // Una fecha, y otra que ya ha pasado.
    int dated = timerfd_create(CLOCK_REALTIME, 0);
    struct itimerspec date = {0};
    clock_gettime(CLOCK_REALTIME, &date.it_value);
    date.it_value.tv_sec += 1;
    CHECK(timerfd_settime(dated, TFD_TIMER_ABSTIME | TFD_TIMER_CANCEL_ON_SET, &date, NULL) == 0);
    start = now();
    CHECK(read(dated, &laps, 8) == 8 && laps == 1 && now() - start >= 990);
    date.it_value.tv_sec -= 60;
    CHECK(timerfd_settime(dated, TFD_TIMER_ABSTIME, &date, NULL) == 0);
    CHECK(read(dated, &laps, 8) == 8 && laps == 1);
    CHECK(timerfd_settime(0, 0, &date, NULL) == -1 && errno == EINVAL);
    CHECK(timerfd_settime(99, 0, &date, NULL) == -1 && errno == EBADF);
    date.it_value.tv_nsec = -1;
    CHECK(timerfd_settime(dated, 0, &date, NULL) == -1 && errno == EINVAL);

    // Es el mismo en un hijo y en una copia, y sigue mientras quede una abierta.
    set(dated, 30, 0);
    int copy = dup(dated);
    close(dated);
    pid_t child = fork();
    if (child == 0) _exit(read(copy, &laps, 8) == 8 && laps == 1 ? 7 : 1);
    int status;
    CHECK(waitpid(child, &status, 0) == child && WEXITSTATUS(status) == 7);
    close(copy);

    // Cerrado, deja de salir en `epoll`.
    int group = epoll_create1(0);
    struct epoll_event event = {.events = EPOLLIN | EPOLLET, .data.fd = timer};
    CHECK(epoll_ctl(group, EPOLL_CTL_ADD, timer, &event) == 0);
    set(timer, 10, 0);
    CHECK(epoll_wait(group, &event, 1, 5000) == 1 && event.data.fd == timer);
    CHECK(epoll_wait(group, &event, 1, 20) == 0);
    set(timer, 10, 10);
    close(timer);
    CHECK(epoll_wait(group, &event, 1, 100) == 0);
    close(group);
}

static void interval_timer(void) {
    handle(SIGALRM, 0);
    set_real(20, 20);
    while (rang < 5) pause();
    struct itimerval left;
    CHECK(getitimer(ITIMER_REAL, &left) == 0 && left.it_interval.tv_usec == 20000);
    set_real(0, 0);

    // Quien solo calcula también se entera.
    rang = 0;
    set_real(30, 30);
    volatile unsigned long work = 0;
    while (rang < 3) work++;
    set_real(300, 0);
    rang = 0;
    while (!rang) {
    }

    CHECK(alarm(10) == 0);
    CHECK(alarm(1) == 10);
    struct timespec hour = {3600, 0}, rest_of_it;
    CHECK(nanosleep(&hour, &rest_of_it) == -1 && errno == EINTR);
    CHECK(rest_of_it.tv_sec >= 3590 && rest_of_it.tv_sec < 3600);
    CHECK(alarm(0) == 0);

    // Un hijo no hereda la alarma, y otro programa sí.
    alarm(1);
    pid_t child = fork();
    if (child == 0) _exit(alarm(0));
    int status;
    while (waitpid(child, &status, 0) != child) CHECK(errno == EINTR);
    CHECK(WIFEXITED(status) && WEXITSTATUS(status) == 0);
    alarm(0);
    child = fork();
    if (child == 0) {
        signal(SIGALRM, SIG_DFL);
        alarm(1);
        execl("/proc/self/exe", "timers", "wait", NULL);
        _exit(1);
    }
    CHECK(waitpid(child, &status, 0) == child);
    CHECK(WIFSIGNALED(status) && WTERMSIG(status) == SIGALRM);
}

static void *write_later(void *pipe) {
    rest(200);
    CHECK(write(*(int *)pipe, "x", 1) == 1);
    return NULL;
}

static void *post_later(void *semaphore) {
    rest(200);
    sem_post(semaphore);
    return NULL;
}

// Una llamada cortada por una señal se repite sola si el manejador lo pidió, y si no acaba con EINTR.
static void restarts(void) {
    int ends[2];
    char byte;
    CHECK(pipe(ends) == 0);
    handle(SIGALRM, 0);
    // Repetida: una sola podría llegar justo antes de ponerse a esperar.
    set_real(20, 20);
    CHECK(read(ends[0], &byte, 1) == -1 && errno == EINTR);
    sem_t semaphore;
    sem_init(&semaphore, 0, 0);
    CHECK(sem_wait(&semaphore) == -1 && errno == EINTR);

    sigset_t alarms;
    sigemptyset(&alarms);
    sigaddset(&alarms, SIGALRM);
    set_real(0, 0);
    handle(SIGALRM, SA_RESTART);
    pthread_t other;
    // El otro hilo no quiere la señal: tiene que llegarle a este.
    pthread_sigmask(SIG_BLOCK, &alarms, NULL);
    CHECK(pthread_create(&other, NULL, write_later, &ends[1]) == 0);
    pthread_sigmask(SIG_UNBLOCK, &alarms, NULL);
    set_real(20, 20);
    CHECK(read(ends[0], &byte, 1) == 1 && rang >= 1);
    pthread_sigmask(SIG_BLOCK, &alarms, NULL);
    pthread_join(other, NULL);
    CHECK(pthread_create(&other, NULL, post_later, &semaphore) == 0);
    pthread_sigmask(SIG_UNBLOCK, &alarms, NULL);
    rang = 0;
    CHECK(sem_wait(&semaphore) == 0 && rang >= 1);
    // `poll` no se repite nunca.
    struct pollfd wanted = {.fd = ends[0], .events = POLLIN};
    CHECK(poll(&wanted, 1, -1) == -1 && errno == EINTR);
    set_real(0, 0);
    pthread_join(other, NULL);
}

// Señales tapadas: quien las espera a propósito, y las llamadas que las destapan mientras esperan.
static void blocked(void) {
    handle(SIGALRM, 0);
    sigset_t alarms, none;
    sigemptyset(&none);
    sigemptyset(&alarms);
    sigaddset(&alarms, SIGALRM);
    sigprocmask(SIG_BLOCK, &alarms, NULL);
    int number;
    set_real(20, 0);
    CHECK(sigwait(&alarms, &number) == 0 && number == SIGALRM);
    struct timespec little = {0, 30 * MS};
    CHECK(sigtimedwait(&alarms, NULL, &little) == -1 && errno == EAGAIN);
    set_real(10, 0);
    CHECK(sigtimedwait(&alarms, NULL, &(struct timespec){5, 0}) == SIGALRM);

    int file = signalfd(-1, &alarms, 0);
    struct signalfd_siginfo info;
    set_real(20, 0);
    CHECK(read(file, &info, sizeof info) == sizeof info && info.ssi_signo == SIGALRM);
    close(file);
    CHECK(rang == 0);

    set_real(20, 0);
    CHECK(sigsuspend(&none) == -1 && errno == EINTR && rang == 1);
    set_real(20, 0);
    CHECK(ppoll(NULL, 0, NULL, &none) == -1 && errno == EINTR && rang == 2);
    int group = epoll_create1(0);
    struct epoll_event event;
    set_real(20, 0);
    CHECK(epoll_pwait(group, &event, 1, -1, &none) == -1 && errno == EINTR && rang == 3);
    close(group);
    sigprocmask(SIG_UNBLOCK, &alarms, NULL);
}

static void numbered(void) {
    struct sigaction action = {.sa_sigaction = on_value, .sa_flags = SA_SIGINFO};
    sigaction(SIGUSR1, &action, NULL);
    rang = 0;
    struct sigevent event = {.sigev_notify = SIGEV_SIGNAL, .sigev_signo = SIGUSR1};
    event.sigev_value.sival_int = 41;
    timer_t one, other;
    CHECK(timer_create(CLOCK_MONOTONIC, &event, &one) == 0);
    event.sigev_value.sival_int = 42;
    CHECK(timer_create(CLOCK_REALTIME, &event, &other) == 0);
    // Los dos a la vez y con la misma señal: llegan los dos avisos.
    struct itimerspec it = spec(20, 0);
    CHECK(timer_settime(one, 0, &it, NULL) == 0 && timer_settime(other, 0, &it, NULL) == 0);
    while (rang < 2) rest(5);
    CHECK(last_value == 41 || last_value == 42);

    sigset_t users;
    sigemptyset(&users);
    sigaddset(&users, SIGUSR1);
    sigprocmask(SIG_BLOCK, &users, NULL);
    it = spec(10, 10);
    rang = 0;
    CHECK(timer_settime(one, 0, &it, NULL) == 0);
    rest(95);
    sigprocmask(SIG_UNBLOCK, &users, NULL);
    CHECK(rang >= 1);
    CHECK(timer_settime(one, 0, &(struct itimerspec){0}, &it) == 0 && it.it_interval.tv_nsec == 10 * MS);
    CHECK(timer_delete(one) == 0 && timer_delete(other) == 0);

    sigprocmask(SIG_BLOCK, &users, NULL);
    CHECK(timer_create(CLOCK_MONOTONIC, &event, &one) == 0);
    it = spec(10, 1000);
    CHECK(timer_settime(one, 0, &it, NULL) == 0);
    rest(3500);
    sigprocmask(SIG_UNBLOCK, &users, NULL);
    CHECK(timer_getoverrun(one) == 3);
    CHECK(timer_delete(one) == 0);

    event.sigev_notify = SIGEV_NONE;
    CHECK(timer_create(CLOCK_MONOTONIC, &event, &one) == 0);
    it = spec(5000, 0);
    CHECK(timer_settime(one, 0, &it, NULL) == 0);
    rest(1000);
    CHECK(timer_gettime(one, &it) == 0 && it.it_value.tv_sec >= 3 && it.it_value.tv_sec <= 4);
    CHECK(timer_delete(one) == 0);

    // glibc lanza un hilo que espera las señales y otro por cada aviso.
    sem_init(&noticed, 0, 0);
    struct sigevent threaded = {.sigev_notify = SIGEV_THREAD, .sigev_notify_function = on_thread};
    threaded.sigev_value.sival_int = 77;
    CHECK(timer_create(CLOCK_MONOTONIC, &threaded, &one) == 0);
    CHECK(timer_create(CLOCK_MONOTONIC, &threaded, &other) == 0);
    it = spec(20, 20);
    CHECK(timer_settime(one, 0, &it, NULL) == 0);
    it = spec(20, 0);
    CHECK(timer_settime(other, 0, &it, NULL) == 0);
    for (int i = 0; i < 4; i++) CHECK(sem_wait(&noticed) == 0);
    CHECK(last_value == 77);
    CHECK(timer_delete(one) == 0 && timer_delete(other) == 0);
}

int main(int count, char **arguments) {
    if (count > 1 && strcmp(arguments[1], "wait") == 0) {
        for (;;) pause();
    }
    long start = now();
    files();
    interval_timer();
    restarts();
    blocked();
    numbered();
    printf("every timer works, in %ld ms\n", now() - start);
    return 0;
}
