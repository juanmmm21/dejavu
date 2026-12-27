# ADR 0004: muchos futuros desde un mismo paso

Fecha: 2026-12-27 · Estado: aceptado

## Contexto

Con una semilla que falla y la máquina congelada en un paso (ADR 0003), falta saber si desde ahí el fallo ya era seguro o
solo una de las cosas que podían pasar. Para eso hay que seguir muchas veces desde el mismo punto, cada vez de otra manera.

## Decisión

- **Un futuro es otra semilla que decide a partir de ese paso.** Va en la orden de seguir. Sin él, continúa la de siempre.
- **Cambia todo lo que queda por decidir**: turnos, cortes, reloj, números aleatorios y también el carácter (ADR 0001). Lo
  que ya ha pasado no se toca: la hora, quién espera a qué y los números que el programa ya había pedido.
- **Los hilos que ya había reciben prioridades nuevas**, si el futuro las usa, y la cuenta de cortes gastados empieza de
  cero. Si no, desde un paso avanzado casi no habría cortes y todos los futuros se parecerían.
- **Sus números salen de fuentes aparte**: el futuro 6 no repite los números con los que empezó la semilla 6.
- **Se repite con tres números**: `dejavu run --seed N --at PASO --future M`. Antes de dar uno que falla, `dejavu futures`
  vuelve a la máquina del principio, congela otra vez y lo repite, que es lo que hará quien lo use.
- Los que no acaban a tiempo se cuentan aparte: no dicen ni que falle ni que no.

## Descartado

**Dejar igual los números aleatorios** y cambiar solo el orden y la hora. Separaría los fallos de orden de los de azar,
pero un fallo que dependa de un número aún por pedir parecería inevitable cuando no lo es.

## Medido (Ryzen 7 7700X, 16 máquinas a la vez)

- Mil futuros de `bank` tardan entre 3,2 y 3,8 s, a un ritmo parecido al de las semillas enteras.
- Con la semilla 6 de `bank`, de 262 pasos, fallan 9 de cada mil desde el paso 200, 58 desde el 240 y todos desde el 245.
- Repetidos dos veces 21 ejecutables de pruebas de vault-sync y keepsake desde el paso 1500: el mismo futuro sale siempre
  igual. Los 20 en los que además se probó otro futuro hicieron algo distinto.

## Consecuencias

- La proporción es la de los futuros que prueba dejavu, que busca extremos. No es la probabilidad de que falle en un
  ordenador normal.
- Que fallen todos no demuestra que no haya salida, solo que no apareció en los que se probaron.
