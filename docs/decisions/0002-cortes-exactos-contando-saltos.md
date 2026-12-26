# ADR 0002: cortar a un hilo siempre en la misma instrucción

Fecha: 2026-12-26 · Estado: aceptado

## Contexto

Cambiar de hilo solo en las llamadas al sistema no encuentra la carrera más corriente: leer un valor y escribirlo
después sin llamar a nadie entre medias. Hay que poder quitar la CPU a mitad de una cuenta, y **siempre en la misma
instrucción**. Un temporizador no vale, porque nunca salta en el mismo sitio.

## Decisión

Se cuentan los **saltos condicionales** ejecutados, con el contador de la CPU y desde dentro de la máquina.

- La CPU avisa tarde. Se para antes de llegar y el final se hace **instrucción a instrucción**.
- Cuánto se retrasa depende del código. Se acerca a mitades y cada parada enseña cuánto dejar para la siguiente. Si se
  pasa del punto se sabe seguro, y la ejecución se repite con más margen.
- El kernel baja solo el ritmo de los contadores que avisan mucho: ese freno se quita dentro de la máquina.

## El contador se equivoca, y cómo se convive con ello

Los Ryzen adelantan instrucciones con bloqueo por su cuenta, y si tienen que deshacerlas cuentan de más. Evitarlo
pide tocar registros de la CPU como root, así que:

- un segundo contador dice si pudo pasar. Esa ejecución es **dudosa**, y se repite hasta que dos coincidan;
- **a quien calcula no se le corta**. El error solo importa si el trozo acaba en corte: si acaba en una llamada al
  sistema, da igual lo que dijera el contador. Hay que cortar a quien espera a otro dando vueltas, y se le reconoce
  mirando, tras 65.536 saltos, si ejecuta `pause`. Quien espere de otra manera corre hasta 2²⁷ antes de perder la CPU.

Antes de la última regla, una prueba de vault-sync no se repetía casi nunca y tardaba 24 s; con ella se repite, en 3 o 4.

Los cortes cuestan milisegundos y son un presupuesto: 32 de entrada y uno más por cada ocho llamadas al sistema.
Pasados esos son cada vez más raros, para que los programas largos acaben.

## Medido (Ryzen 7 7700X, Linux 7.0)

- Sin bloqueos, ningún error en unas 450.000 medidas y 31.000 millones de saltos. Los contadores de instrucciones,
  en cambio, no son exactos.
- El aviso llega entre 6 y 20 saltos tarde lo normal, y hasta 1.700 en un bucle vacío.
- Un paso suelto cuesta unos 4,4 µs, y el doble si el hilo tiene un contador puesto aunque esté parado.
- Con instrucciones de bloqueo, una medida de cada cien mil salió mal, y el segundo contador la delató.

## Consecuencias

- Hace falta un procesador que deje contar saltos dentro de una máquina virtual. Los servidores de GitHub no lo
  ofrecen, así que las pruebas con máquinas se lanzan en un equipo propio. En Intel está escrito y **sin probar**.
- Queda un hueco conocido: un cálculo de más de 2²⁷ saltos seguidos con muchos bloqueos puede no repetirse. `check`
  lo detecta y dice en qué paso se separa.
- Para cerrarlo del todo, una semilla tendría que guardar también dónde cayó cada corte la primera vez, y buscar esos
  registros al repetir.
