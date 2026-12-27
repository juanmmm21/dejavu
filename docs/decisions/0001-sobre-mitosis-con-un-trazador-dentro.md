# ADR 0001: sobre mitosis, con un trazador dentro de la máquina

Fecha: 2026-12-26 · Estado: aceptado

## Contexto

Misma semilla, misma ejecución: todo lo que un programa ve y puede cambiar de una vez a otra tiene que salir de la
semilla. Hay tres sitios donde ponerse:

1. **Dentro del programa**, con una biblioteca que cambie hilos, reloj y red por otros simulados. Es lo más rápido,
   pero hay que escribir el programa para eso y no sirve con uno ya hecho.
2. **En el hipervisor**, haciendo determinista la máquina entera, kernel incluido. No se escapa nada, pero hay que
   dominar cada interrupción y cada reloj de Linux, y contar instrucciones desde fuera necesita permisos de root.
3. **Entre el programa y su kernel**, con `ptrace`: se ve cada llamada al sistema y se decide qué hilo corre.

## Decisión

El camino 3, **dentro de una máquina de mitosis**. El programa no se toca ni se recompila.

- La máquina tiene **una sola CPU** y el trazador deja correr **un hilo cada vez**. Quién va, y hasta dónde, lo dice
  la semilla.
- La máquina pone lo que `ptrace` solo no da: un sistema de ficheros idéntico en cada ejecución, un kernel propio con
  lo que haga falta, y permiso para contar saltos sin ser root en el ordenador (ADR 0002).
- Se prepara una vez, con el programa y sus bibliotecas ya dentro, y se congela. **Cada semilla corre en un clon**, así
  que ninguna ve lo que dejó otra. mitosis se usa como dependencia, fijada a un commit; el kernel y el `init` se
  compilan de ese mismo commit.
- El programa vive en sus propios espacios de procesos, montajes, nombre y red: sus identificadores empiezan siempre
  igual y la red es solo la interna.

## De dónde sale cada cosa

- **Hilos**: los `futex` se atienden en el trazador, sin llegar al kernel. A quién se despierta lo dice la semilla.
- **Llamadas que esperan**: se hacen, y si el hilo se duerme se cortan, se rebobinan y se repiten cuando algo cambia.
- **Hora**: un reloj virtual que empieza el 1 de enero de 2026, o el día que diga `--date`, que no cambia ninguna decisión de la
  semilla. Con un reloj anterior al propio programa fallan pruebas que en un ordenador normal no fallarían: la ronda usa el
  día del último commit. Avanza con lo que se ejecuta y salta hasta la
  próxima espera cuando nadie puede correr: dormir un minuto no cuesta nada. El kernel arranca sin vDSO, y leer el
  contador de ciclos de la CPU se intercepta.
- **Temporizadores**: vencen con el reloj virtual (ADR 0007).
- **Azar**: `getrandom`, `/dev/urandom` y los bytes que el kernel da a cada programa al nacer.
- **Direcciones de memoria**: sin aleatorizar.
- **Fechas de los ficheros**: las pone el kernel con su reloj, que el programa nunca ve. Antes de cada llamada se mueve
  a un hueco nuevo de 100 s, por el año 2200, y al leer una fecha se cambia por la hora virtual de cuando se abrió ese
  hueco. Un reloj parado no valdría: el kernel lo hace correr mientras trabaja.
- **Puertos**: al kernel se le deja un rango de uno solo cada vez que puede tener que elegir.
- **Red interna**: Linux retrasa los acuses de recibo hasta 40 ms, y quien envía trozos pequeños los espera. Se le pide
  a la ruta local que conteste en el acto, y así ningún dato llega cuando diga un temporizador de verdad.
- **`/proc`**: `uptime`, `stat`, `meminfo`, `loadavg` y `boot_id` son ficheros fijos. A quien abre el `stat` de un proceso
  se le da una copia sin tiempos de CPU ni memoria medida, y con la hora virtual en que nació.
- **Lo que aún no se sabe repetir se niega y se dice** (`io_uring`, `futex_waitv` y otras), en vez de dejarlo
  pasar en silencio.

## Buscar

- Unos fallos piden cambiar de hilo a cada paso y otros dejar que uno corra mucho rato. Cada semilla tiene **su propio
  carácter**, llevado a un extremo, y la mitad corre por prioridades en vez de a cara o cruz.
- Algunas semillas hacen vencer una espera con otros hilos aún por correr, como en un ordenador cargado. **Nunca
  adelantan más de 100 ms**: sin tope, un aviso a los 60 s del propio lanzador de pruebas de Rust adelantaba el
  reloj un minuto y hacía fallar una prueba que estaba bien.
- **Lo que se adelanta en total también tiene un presupuesto**: un segundo de entrada y 20 µs más por llamada al sistema.
  Cada vez que se gasta entero, los adelantos son la mitad de frecuentes. Los hilos de Python que esperan su cerrojo lo piden
  cada 5 ms, y sin este límite el reloj se iba muy por delante del trabajo: con una prueba de nanosql y otra de Raft,
  una de cada cinco semillas fallaba por tiempo sin que hubiera ningún error.
- Antes de dar una semilla se repite. Si no sale lo mismo paso a paso, se avisa.

## Consecuencias

- Solo se encuentran fallos de **orden, tiempo y azar**. Con un hilo cada vez, la memoria se ve siempre en orden: un
  `Relaxed` que solo falla en otro procesador no aparecerá.
- Un hilo que ya no puede avanzar porque todos esperan a otro es un bloqueo mutuo, y se detecta al momento.
- Cada llamada al sistema cuesta varias paradas. En pruebas de verdad suele ser de 20 a 30 veces más lento que fuera,
  y hasta 180.
- Solo Linux x86_64. Los programas externos que use el probado hay que pedirlos con `--with`; `/bin/sh` va siempre, y si
  falta alguno se dice cuál. También va siempre `libgcc_s.so.1`: glibc la carga ella sola cuando un hilo acaba con
  `pthread_exit`, `ldd` no la nombra y sin ella mata al programa. Lo hace Python con los hilos que siguen vivos al salir.
- **Sin cubrir**: `RDRAND`, `/proc/<pid>/status`, `/proc/sys/kernel/random/uuid`, los `stat` abiertos por ruta relativa y
  el `exec` desde un hilo que no es el primero.
