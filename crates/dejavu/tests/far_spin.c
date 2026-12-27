// Espera a otro hilo dando vueltas de más de 128 instrucciones, sin `pause` ni llamadas al sistema.
#include <pthread.h>
#include <stdatomic.h>

static atomic_int ready;

static void *finish(void *nothing) {
    atomic_store(&ready, 1);
    return nothing;
}

int main(void) {
    pthread_t other;
    volatile int slots[64] = {0};
    if (pthread_create(&other, 0, finish, 0) != 0) return 1;
    while (!atomic_load(&ready)) {
        for (int i = 0; i < 64; i++) slots[i] = i;
    }
    return pthread_join(other, 0) != 0 || slots[63] > 63;
}
