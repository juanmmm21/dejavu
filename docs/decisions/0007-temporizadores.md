# ADR 0007: temporizadores

Fecha: 2026-12-27 · Estado: aceptado

## Contexto

`timerfd`, `setitimer`, `alarm` y `timer_create` se negaban: vencen con el reloj del kernel, que no es cosa de la semilla.
Los usan muchos programas, y a los que tienen un plan B se les probaba por un camino que fuera no siguen.

## Decisión

**Vencen con el reloj virtual, y el kernel solo guarda el recado.** Nunca hay un temporizador de verdad en marcha.

- **Vencen entre dos turnos.** Son un plazo más: el reloj salta hasta ellos si nadie puede correr, y algunas semillas los
  adelantan, con el tope de siempre (ADR 0001).
- **`timerfd`**: el fichero es el del kernel, así que `poll`, `epoll`, `dup`, los hijos y cerrarlo funcionan solos. El trazador
  tiene una copia y al vencer le pone la cuenta con `TFD_IOC_SET_TICKS`, que pide `CONFIG_CHECKPOINT_RESTORE`. Suelta la copia
  cuando nadie más lo tiene abierto: si no, seguiría saliendo en el `epoll` de quien lo cerró.
- **Los que avisan con una señal** los lleva el trazador enteros. El kernel daría la señal al hilo que estuviera corriendo, y
  aquí están todos parados: va al primero que no la tenga tapada, y si la tapan todos espera en la cola del proceso.
- **Como en Linux, uno periódico no vuelve a correr hasta que el programa se entera**, y las vueltas perdidas se cuentan
  entonces. Así, uno que nadie mira no esconde un bloqueo mutuo.
- **A quien solo calcula también le llega la señal**: su trozo se acorta para acabar cuando venza, a nanosegundo por salto.
- **Se siguen negando** los que cuentan tiempo de procesador (`ITIMER_PROF`, `CLOCK_PROCESS_CPUTIME_ID`), que aquí nadie mide.

## Lo que fallaba con las señales

Salió al probar los temporizadores, pero afectaba a cualquier señal:

- Una llamada cortada acababa siempre con `EINTR`. Ahora, si el manejador pidió `SA_RESTART`, se repite, y lo decide el kernel.
- Si el turno se quedaba en nada, la señal que iba a entregarse se perdía.
- Entrar en el manejador contaba distinto según cómo se llegara al corte, y 11 de cada 100 semillas no se repetían. Ahora es
  un paso aparte.
- La que llegaba justo antes de una espera no la cortaba, y `sigtimedwait` no respetaba su plazo.

## Esperar dando vueltas

- Si el único que puede correr espera así, el reloj avanza hasta el próximo plazo, 100 ms cada vez como mucho.
- Se miraban 128 instrucciones, y sin optimizar la vuelta de una cola sin cerrojos es más larga: `async-io` no acababa en 20 s
  con algunas semillas. Ahora cada mirada llega cuatro veces más lejos que la anterior.

## Comprobado

- `tests/timers.c` comprueba cada caso y pasa igual fuera de dejavu. 150 semillas repetidas y 56 congeladas a mitad, todas iguales.
- Con programas de verdad: `async-io`, `tokio` y Python con `setitimer` y `asyncio`.
- 90 ejecuciones de las muestras y 17 de 20 ejecutables de vault-sync y keepsake dan la misma huella que antes. En otros dos solo
  cambia cómo se apunta una llamada cortada, y el que falta no acababa a tiempo con la versión anterior.

## Consecuencias

- El manejador de `setitimer` ve `si_code` con `SI_TIMER`, y no `SI_KERNEL`.
- Un `timerfd` que solo exista dentro de un mensaje entre procesos, sin nadie que lo tenga abierto, no vence.
