# ADR 0005: el punto sin retorno

Fecha: 2026-12-27 · Estado: aceptado

## Contexto

Con los futuros (ADR 0004) se ve si desde un paso el fallo ya es seguro, pero hay que ir probando pasos a mano. Lo que
interesa es el último desde el que el programa aún se salva: lo que hizo la semilla justo ahí es lo que lo condena.

## Decisión

- `dejavu last-chance --seed N` busca **el último paso desde el que algún futuro acaba bien**.
- **Por mitades.** Si desde un paso hay salida, desde los anteriores también: bastaría con hacer lo mismo hasta llegar a
  él. Una ejecución de un millón de pasos pide unos 20, no un millón.
- **Un paso con salida se decide con el primer futuro que se salva.** Solo los perdidos piden probarlos todos: 1000 si no
  se dice otra cosa.
- **Después se mira más allá.** Que fallen todos no demuestra que no haya salida, y un paso mal descartado taparía todos
  los siguientes. Al acabar se prueban los que están a 1, 2, 4, 8... pasos del primero perdido, y si alguno se salva se
  sigue buscando desde él.
- **Los dos finales se dan sin dudas** (ADR 0002). En `futures` lo que acaba bien no se mira más; aquí es la prueba.
- Primero se mira el paso 0: si desde el principio no se salva ninguno, el programa falla siempre y no hay nada que buscar.
- El futuro que se salva se repite desde la máquina del principio antes de darlo, como los que fallan.
- Cada paso se congela desde el principio. Con las ejecuciones medidas, volver a llegar cuesta mucho menos que probar los
  futuros.

## Medido (Ryzen 7 7700X)

- `bank`, semilla 6, 262 pasos: el 242, en 25 s con mil futuros por paso y 16 máquinas. Es el mismo que sale probando los
  pasos a mano: en el 242 se salvan 205 de cada mil y desde el 243 ninguno.
- Un fallo real, el cerrojo de vault-sync, semilla 122, 6172 pasos: el 2486, en 138 s con 60 futuros por paso y 10
  máquinas. Lo siguiente que hace la semilla es pedir el cerrojo y encontrarlo ocupado por la copia que se llevó un proceso
  recién lanzado, que es la causa que ya se conocía.
- Mirar más allá fue más de la mitad del tiempo en los dos casos, y no cambió el resultado en ninguno.

## Consecuencias

- El paso que sale tiene salida seguro, porque se enseña. Que sea el último es lo que se vio con los futuros probados: con
  más, puede aparecer otro más tarde.
- El paso siguiente queda señalado, pero aún no se dice qué hilos se cruzaron en él ni en qué líneas.
