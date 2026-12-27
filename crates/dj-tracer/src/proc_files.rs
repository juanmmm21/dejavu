//! Lo que `/proc` cuenta del ordenador y de cada proceso, sin lo que cambia de una vez a otra.

use dj_core::MONOTONIC_START;
use std::time::Duration;

/// Memoria total y libre: cifras redondas, porque las de verdad cambian solas.
pub const MEMORY: u64 = 4 << 30;
pub const FREE_MEMORY: u64 = 2 << 30;
/// La unidad en la que Linux cuenta aquí el tiempo.
const TICKS_PER_SECOND: u128 = 100;
/// Campos de `stat` que mide el kernel, contando desde uno: fallos de página, tiempos de CPU, memoria residente, por
/// dónde va, procesador y esperas al disco.
const MEASURED: [usize; 16] = [
    10, 11, 12, 13, 14, 15, 16, 17, 24, 29, 30, 35, 39, 42, 43, 44,
];
const START: usize = 22;
/// El primero que va detrás del nombre.
const STATE: usize = 3;

/// Ficheros iguales para todos y durante toda la ejecución, con su ruta dentro de `/proc`.
/// `date` es la que ve el programa al empezar.
pub fn fixed(cpus: u32, date: u64) -> [(&'static str, String); 5] {
    let start = MONOTONIC_START.as_secs();
    let idle = MONOTONIC_START.as_secs() * u64::from(cpus);
    let zeros = " 0 0 0 0 0 0 0 0 0 0\n";
    let each: String = (0..cpus).map(|cpu| format!("cpu{cpu}{zeros}")).collect();
    let boot = date.saturating_sub(start);
    let (total, free) = (MEMORY >> 10, FREE_MEMORY >> 10);
    [
        ("uptime", format!("{start}.00 {idle}.00\n")),
        ("loadavg", "0.00 0.00 0.00 1/64 64\n".to_owned()),
        (
            "stat",
            format!(
                "cpu {zeros}{each}intr 0\nctxt 0\nbtime {boot}\nprocesses 1\nprocs_running 1\nprocs_blocked 0\n"
            ),
        ),
        (
            "meminfo",
            format!(
                "MemTotal: {total:>15} kB\nMemFree: {free:>16} kB\nMemAvailable: {free:>11} kB\n\
                 Buffers: {0:>16} kB\nCached: {0:>17} kB\nSwapTotal: {0:>14} kB\nSwapFree: {0:>15} kB\n",
                0
            ),
        ),
        (
            "sys/kernel/random/boot_id",
            "00000000-0000-4000-8000-000000000001\n".to_owned(),
        ),
    ]
}

/// De quién es el `stat` que se quiere abrir.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    Caller,
    CallingThread,
    /// Con el número que ve el programa.
    Process(i32),
    Thread(i32, i32),
}

/// `None` si la ruta no es la del `stat` de un proceso.
pub fn owner(path: &str) -> Option<Owner> {
    let who = path.strip_prefix("/proc/")?.strip_suffix("/stat")?;
    let number = |text: &str| text.parse().ok().filter(|number| *number > 0);
    match who.split_once("/task/") {
        Some((process, thread)) => Some(Owner::Thread(number(process)?, number(thread)?)),
        None if who == "self" => Some(Owner::Caller),
        None if who == "thread-self" => Some(Owner::CallingThread),
        None => Some(Owner::Process(number(who)?)),
    }
}

/// El `stat` de un proceso con lo medido a cero y el momento en que nació para el programa, desde que empezó.
pub fn without_measures(text: &[u8], born: Duration, running: bool) -> Option<Vec<u8>> {
    // El nombre puede llevar dentro espacios y paréntesis.
    let end = text.iter().rposition(|byte| *byte == b')')?;
    let rest = std::str::from_utf8(&text[end + 1..]).ok()?;
    let started = ((MONOTONIC_START + born).as_millis() * TICKS_PER_SECOND / 1000).to_string();
    let mut result = text[..=end].to_vec();
    for (index, field) in rest.split_ascii_whitespace().enumerate() {
        let field = match index + STATE {
            // Todos los que siguen vivos están parados por el trazador.
            STATE if field == "t" && running => "R",
            STATE if field == "t" => "S",
            START => &started,
            number if MEASURED.contains(&number) => "0",
            _ => field,
        };
        result.push(b' ');
        result.extend(field.as_bytes());
    }
    result.push(b'\n');
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stat(name: &str, state: &str) -> String {
        let rest: Vec<_> = (4..=52).map(|field| field.to_string()).collect();
        format!("12 ({name}) {state} {}\n", rest.join(" "))
    }

    #[test]
    fn keeps_everything_but_what_is_measured() {
        let text = stat("a) b (c", "t");
        let own = without_measures(text.as_bytes(), Duration::ZERO, true).unwrap();
        assert!(own.starts_with(b"12 (a) b (c) R "));
        let clean = without_measures(text.as_bytes(), Duration::from_millis(1510), false).unwrap();
        let clean = String::from_utf8(clean).unwrap();
        let fields: Vec<_> = clean
            .strip_prefix("12 (a) b (c) ")
            .unwrap()
            .split_ascii_whitespace()
            .collect();
        assert_eq!(fields.len(), 50);
        assert_eq!(fields[0], "S");
        for (index, field) in fields.iter().enumerate().skip(1) {
            let number = index + STATE;
            let expected = match number {
                START => 100_151,
                _ if MEASURED.contains(&number) => 0,
                _ => number,
            };
            assert_eq!(*field, expected.to_string(), "field {number}");
        }
    }

    #[test]
    fn knows_whose_file_it_is() {
        for (path, expected) in [
            ("/proc/self/stat", Some(Owner::Caller)),
            ("/proc/thread-self/stat", Some(Owner::CallingThread)),
            ("/proc/12/stat", Some(Owner::Process(12))),
            ("/proc/12/task/13/stat", Some(Owner::Thread(12, 13))),
            ("/proc/stat", None),
            ("/proc/-1/stat", None),
            ("/proc/12/status", None),
            ("/proc/net/stat", None),
            ("proc/12/stat", None),
        ] {
            assert_eq!(owner(path), expected, "{path}");
        }
    }
}
