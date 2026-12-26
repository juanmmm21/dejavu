# ADR 0003: congelar la máquina a mitad de una ejecución

Fecha: 2026-12-27 · Estado: aceptado

## Contexto

Para probar muchos futuros desde justo antes de un fallo hay que congelar la máquina en un paso elegido de una semilla
y seguir en clones. Con la misma semilla, un clon tiene que acabar **igual que la ejecución que nunca se paró**: si no,
lo que se vea desde ahí no dice nada de ella.

Al congelar, mitosis corta las conexiones con su agente, y el agente mata lo que colgase de ellas. El trazador colgaba.

## Decisión

- **Un paso es un turno repartido.** Se para entre dos turnos, cuando ningún hilo está corriendo.
- **El trazador se queda aparte.** Si se le pide parar, se lanza a sí mismo en otro grupo de procesos y sin las tuberías
  del agente, y se le habla por un socket en `/run`, fuera de la raíz del programa. En cada clon, otra copia le lleva la
  orden de seguir y trae el resultado. Sin pausa todo va como antes, en un solo proceso.
- **Lo que se congela no es dudoso.** Si la CPU pudo contar mal antes del paso, se repite hasta que dos ejecuciones
  coinciden, y solo entonces se congela. Las dudas y los cortes pasados de después se cuentan aparte y se resuelven
  repitiendo desde la congelada.
- El resultado de un clon cuenta **la ejecución entera**: huella, salida y registro desde el principio.
- `dejavu check --at PASO` compara una ejecución entera con otra congelada a mitad.

## Lo que un clon cambiaba, y ya no

- **La hora del kernel.** mitosis pone en hora a cada clon, y el trazador usa ese reloj para apuntar las fechas de los
  ficheros (ADR 0001). Al despertar lo devuelve a su hueco. Solo se notaba escribiendo en un fichero proyectado en
  memoria, que no pasa por ninguna llamada al sistema.
- **Los números de tuberías y sockets.** El kernel los reparte de una cuenta para toda la máquina, y lo que hace el agente
  al despertar gasta unos cuantos. `guest/own-inodes.patch` da su propia cuenta a los procesos con espacio de números
  aparte, que son los del programa.

Las dos se han comprobado quitando el arreglo: las pruebas fallan.

## Consecuencias

- Congelar un clon copia su memoria, así que hace falta sitio para una copia más por cada máquina parada.
- Solo se puede parar una vez por ejecución. El trazador ya vuelve a escuchar tras cada pausa: para otra más, bastaría
  con que la orden de seguir dijera hasta dónde.
- Comprobado en 18 ejecutables de pruebas de vault-sync y keepsake, congelados en el paso 1500 (`keys` acaba antes): todos
  siguen igual.
