# ADR 0008: `RDRAND`, `/proc` y cambiar de programa desde cualquier hilo

Fecha: 2026-12-27 · Estado: aceptado

## Contexto

Quedaban cuatro huecos por los que algo de fuera de la semilla llegaba al programa, o que lo paraban: los números al azar del
procesador, el `status` de un proceso, `random/uuid` y el `exec` desde un hilo que no es el primero.

## Decisión

- **`RDRAND` y `RDSEED` se esconden.** No hay manera de interceptarlas, pero los programas preguntan antes con `CPUID` si
  existen. KVM deja que `CPUID` falle fuera del kernel, y `guest/hide-random.patch` lo contesta ahí mismo sin esas dos. El
  trazador no se entera: no hay turnos de más, y las semillas de antes valen. mitosis no se toca. `/proc/cpuinfo` tampoco las
  nombra.
- **`status` y `statm`** se dan como el `stat`: una copia sin memoria medida, cambios de contexto ni señales en cola, que
  cuentan también las del trazador. Los procesadores que dice son los de `--cpus`, como en `sched_getaffinity`.
- **`random/uuid`** sale de la semilla, uno distinto cada vez que se abre.
- **Las rutas relativas** también se reconocen: hay bibliotecas que abren `/proc/self` y desde ahí `stat`.
- **`exec` desde cualquier hilo.** El kernel mata a los demás y no sigue hasta que el trazador los recoge; entonces el que
  queda toma el número del primero. Si el programa nuevo no existe, no muere nadie.

## El proceso 1

Era una copia del trazador, y en `/proc/1` enseñaba su memoria y la orden recibida, distintas al congelar a mitad. Ahora se
ejecuta de nuevo como `init`, sin argumentos ni entorno.

## Descartado

**Interceptar `CPUID` desde el trazador**, como el contador de ciclos. Cada uno sería un turno más, la prohibición se pierde
en cada `exec` y la señal que provoca destapa `SIGSEGV` a quien la tuviera tapada.

## Comprobado

- `tests/sealed.c`: 1000 semillas repetidas y 90 congeladas a mitad, todas iguales. `tests/exec_thread.c`: 400 repetidas, con seis
  cambios de programa seguidos y los demás hilos durmiendo, leyendo, dando vueltas o ya acabados. Python con `os.execv` desde
  un hilo, 10.
- La huella es la de antes en 80 ejecuciones de las muestras y en 20 de vault-sync y keepsake. En `everything`
  cambia porque imprime el número interno de una tubería, que ahora es otro; los pasos son los mismos.
- La velocidad no cambia: 1000 semillas de `bank`, dos veces cada una, en 8,3 s con las dos versiones.

## Consecuencias

- Un programa que use `RDRAND` sin preguntar a `CPUID` sigue recibiendo números de verdad, y dejavu no puede saberlo. `dejavu
  check` lo enseña.
- Hace falta un KVM que deje fallar a `CPUID`. Si no lo permite, el kernel de la máquina lo dice al arrancar y las dos se ven.
- Sin cubrir en `/proc`: `smaps`, `sched`, `schedstat` e `io`.
