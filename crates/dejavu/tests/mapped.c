// Escribe en un fichero a través de la memoria, sin llamar al sistema, y mira qué fecha le queda.
#include <fcntl.h>
#include <stdio.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>

enum { PAGE = 4096, PAGES = 16 };

int main(void) {
    int file = open("/tmp/mapped", O_RDWR | O_CREAT | O_TRUNC, 0600);
    if (file < 0 || ftruncate(file, PAGE * PAGES) != 0) {
        return 1;
    }
    char *memory = mmap(NULL, PAGE * PAGES, PROT_READ | PROT_WRITE, MAP_SHARED, file, 0);
    if (memory == MAP_FAILED) {
        return 1;
    }
    for (int page = 0; page < PAGES; page++) {
        memory[page * PAGE] = 1;
        getppid();
        struct stat found;
        if (fstat(file, &found) != 0) {
            return 1;
        }
        printf("%ld.%09ld\n", (long)found.st_mtim.tv_sec, found.st_mtim.tv_nsec);
    }
    return 0;
}
