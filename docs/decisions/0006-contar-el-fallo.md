# ADR 0006: contar el fallo

Fecha: 2026-12-27 · Estado: aceptado

## Contexto

El punto sin retorno (ADR 0005) dice en qué paso se condena una semilla, pero no qué hizo cada hilo ni en qué líneas. Con el
registro había que comparar llamadas al sistema a mano, y un cruce entre dos instrucciones corrientes no sale en él.

## Decisión

- `dejavu explain --seed N` busca el punto sin retorno y cuenta tres cosas: dónde está cada hilo en ese paso, qué hace la
  semilla a partir de ahí y qué hace en su lugar un futuro que se salva. Si acaba en bloqueo, también dónde espera cada uno.
- **Se mira en clones de la máquina congelada en ese paso**, no en la búsqueda: apuntar cuesta, y solo hace falta dos veces.
- **El trazador copia y fuera se entiende.** De cada hilo parado se lleva sus registros, hasta 32 KiB de pila y qué ficheros
  tiene en memoria. Los símbolos no entran en la máquina: se leen de los ejecutables del ordenador, que son los mismos.
- **La pila se recorre con la información de `.eh_frame`** (`framehop`) y las líneas salen de DWARF (`addr2line`). Los hilos
  casi siempre paran dentro de una biblioteca, y lo que interesa es quién la llamó desde código propio.
- **Los primeros turnos se siguen instrucción a instrucción.** Con saber dónde empieza y dónde acaba un turno no basta: en
  `bank`, el que condena hace los 20 ingresos de golpe, y empieza y acaba dentro de una biblioteca. Hay un tope de 20.000
  instrucciones por turno y 100.000 en total, y si se pasa se dice.
- **Mirar no puede cambiar nada.** Los saltos que se siguen uno a uno se descuentan de lo que le queda al hilo, así que el
  corte cae en el mismo sitio. La huella se compara con la de la búsqueda, y si no coincide se avisa.
- **Comprobado con el fallo real del cerrojo de vault-sync**, semilla 122, 6172 pasos, 142 s con 60 futuros por paso y 10 máquinas:
  señala el `flock` que falla y la línea de otro fichero desde la que se estaba lanzando un proceso.
- El texto de una línea solo se enseña si el fichero no ha cambiado desde que se compiló el programa.

## El primer turno del programa

Al probarlo, una semilla mirada de cerca se separaba de la normal. Al programa se le para dentro de su `exec`, y lo primero
que hace es salir de él. Corriendo hasta la siguiente llamada, esa salida era un turno entero; yendo instrucción a instrucción
no se veía. Ahora es siempre un turno entero.

Solo vale para ese primer hilo. Los que nacen después ya han salido de la llamada que los creó cuando se les para: tratarlos
igual los dejaba correr sin límite, y uno que esperase dando vueltas desde el principio no soltaba nunca la CPU.

## Consecuencias

- Sin información de depuración solo salen nombres de funciones, y sin símbolos ni eso. Con `line-tables-only`, que es como
  compila la ronda, sale todo.
- Es código propio el que no viene de la biblioteca estándar, de otra dependencia de Cargo ni de `/usr`.
- Cuenta lo que pasó, no de quién es la culpa: quién tiene un cerrojo o qué valor se perdió lo pone quien lo lee.
