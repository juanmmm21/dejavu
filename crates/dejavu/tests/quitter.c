// Un hilo que acaba con `pthread_exit`: la libc carga entonces una biblioteca que el programa no enlaza.
#include <pthread.h>

static void *quit(void *value) { pthread_exit(value); }

int main(void) {
    int value = 0;
    void *result = 0;
    pthread_t thread;
    if (pthread_create(&thread, 0, quit, &value) != 0 || pthread_join(thread, &result) != 0) {
        return 1;
    }
    return result == &value ? 0 : 1;
}
