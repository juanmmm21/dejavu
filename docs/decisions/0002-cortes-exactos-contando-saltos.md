# ADR 0002: cortar a un hilo siempre en la misma instrucción

Fecha: 2026-12-26 · Estado: aceptado

## Contexto

Cambiar de hilo solo en las llamadas al sistema no encuentra la carrera más corriente: leer un valor y escribirlo
después sin llamar a nadie entre medias. Hay que poder quitar la CPU a mitad de una cuenta, y **siempre en la misma
instrucción**. Un temporizador no vale, porque nunca salta en el mismo sitio.

## Decisión

Se cuentan los **saltos condicionales** ejecutados, con el contador de la CPU y desde dentro de la máquina.

- La CPU avisa tarde. Se para antes de llegar y el final se hace **instrucción a instrucción**. Ese
  camino lo hace el kernel de la máquina, con un parche de unas 70 líneas (`guest/step-branches.patch`): cuenta los
  saltos él solo y avisa al llegar. Yendo y viniendo del trazador cada paso costaba 4 µs y era el 80 % del tiempo.
  En 195 semillas comparadas, las huellas son las mismas de las dos maneras, salvo una que ya tenía dos antes del parche
  por el fallo de las vueltas que se cuenta abajo.
- Cuánto se retrasa depende del código. Se acerca a mitades y cada parada enseña cuánto dejar para la siguiente. Si se
  pasa del punto se sabe seguro, y la ejecución se repite con más margen.
- El kernel baja solo el ritmo de los contadores que avisan mucho: ese freno se quita dentro de la máquina.

## El contador se equivoca, y cómo se convive con ello

Los Ryzen adelantan instrucciones con bloqueo por su cuenta, y si tienen que deshacerlas cuentan de más. Evitarlo
pide tocar registros de la CPU como root, así que:

- un segundo contador dice si pudo pasar. Esa ejecución es **dudosa**, y se repite hasta que dos coincidan;
- **a quien calcula no se le corta**. Si el trozo acaba en una llamada al sistema, da igual lo que dijera el contador.
  Solo se corta a quien espera a otro dando vueltas.

A quien espera se le reconoce mirándolo a los 65.536 saltos, y después cada vez 16 veces más tarde: o ejecuta `pause`, o
da **dos vueltas seguidas idénticas**, con todos los registros iguales en cada instrucción. Cada mirada llega más lejos que la
anterior (ADR 0007). Quien espere de otra manera
corre 2³² saltos antes de perder la CPU.

- Una sola vuelta igual no basta. Sin optimizar, los contadores van en memoria y los registros coinciden aunque el
  programa avance. Con esa regla, una prueba de vault-sync tenía dos o tres pasados posibles.
- Haber mirado también deja la ejecución en duda, aunque no se corte: un poco más allá quizá se habría visto otra cosa.

Los cortes cuestan milisegundos y son un presupuesto: 32 de entrada y uno más por cada ocho llamadas al sistema.
Pasados esos son cada vez más raros, para que los programas largos acaben.

## Medido (Ryzen 7 7700X, Linux 7.0)

- Sin bloqueos, ningún error en unas 450.000 medidas y 31.000 millones de saltos. Los contadores de instrucciones,
  en cambio, no son exactos.
- El aviso llega entre 6 y 20 saltos tarde lo normal, y hasta 1.700 en un bucle vacío.
- Un paso suelto con `ptrace` cuesta unos 4,4 µs, y el doble si el hilo tiene un contador puesto aunque esté parado.
- Con instrucciones de bloqueo, una medida de cada cien mil salió mal, y el segundo contador la delató.

## Consecuencias

- Hace falta un procesador que deje contar saltos dentro de una máquina virtual. Los servidores de GitHub no lo
  ofrecen, así que las pruebas con máquinas se lanzan en un equipo propio. En Intel está escrito y **sin probar**.
- La misma semilla repetida 100 veces en `vs_core`, 60 en `vault_sync` y 40 en `vs_net`: siempre la misma huella.
- Si algún programa siguiera sin repetirse por el contador, queda otra salida: guardar los registros de cada corte y
  buscarlos al repetir.
