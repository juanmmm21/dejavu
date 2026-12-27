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

/// La descripción del procesador sin lo que `CPUID` ya no cuenta (`guest/hide-random.patch`).
pub fn without_random_instructions(cpuinfo: &str) -> String {
    let hidden = |word: &&str| !matches!(*word, "rdrand" | "rdseed");
    let lines = cpuinfo.lines().map(|line| {
        let words: Vec<_> = line.split(' ').filter(hidden).collect();
        words.join(" ") + "\n"
    });
    lines.collect()
}

/// Un fichero que no se puede enseñar tal como lo escribe el kernel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Special {
    Stat(Owner),
    Status(Owner),
    Statm(Owner),
    /// Un identificador distinto cada vez que se abre.
    Uuid,
}

/// `None` si el de esa ruta se puede leer sin más.
pub fn special(path: &str) -> Option<Special> {
    let path = path.strip_prefix("/proc/")?;
    if path == "sys/kernel/random/uuid" {
        return Some(Special::Uuid);
    }
    let (who, name) = path.rsplit_once('/')?;
    let kind = match name {
        "stat" => Special::Stat,
        "status" => Special::Status,
        "statm" => Special::Statm,
        _ => return None,
    };
    owner(who).map(kind)
}

/// De qué proceso o hilo habla un fichero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    Caller,
    CallingThread,
    /// Con el número que ve el programa.
    Process(i32),
    Thread(i32, i32),
    /// Otro hilo del que pregunta.
    Sibling(i32),
}

fn owner(who: &str) -> Option<Owner> {
    let number = |text: &str| text.parse().ok().filter(|number| *number > 0);
    match who.split_once("/task/") {
        Some(("self", thread)) => Some(Owner::Sibling(number(thread)?)),
        Some((process, thread)) => Some(Owner::Thread(number(process)?, number(thread)?)),
        None if who == "self" => Some(Owner::Caller),
        None if who == "thread-self" => Some(Owner::CallingThread),
        None => Some(Owner::Process(number(who)?)),
    }
}

/// El `status` de un proceso sin lo medido y con los procesadores que cree tener el programa.
pub fn status_without_measures(text: &str, cpus: u32, running: bool) -> String {
    let mask = (1_u64 << cpus) - 1;
    let lines = text.lines().map(|line| {
        let Some((name, value)) = line.split_once(":\t") else {
            return format!("{line}\n");
        };
        let value = match name {
            "State" if value.starts_with('t') && running => "R (running)".to_owned(),
            "State" if value.starts_with('t') => "S (sleeping)".to_owned(),
            "VmHWM" | "VmRSS" | "RssAnon" | "RssFile" | "RssShmem" | "VmPTE" | "VmSwap" => {
                format!("{:>8} kB", 0)
            }
            "voluntary_ctxt_switches" | "nonvoluntary_ctxt_switches" => "0".to_owned(),
            // Las señales en cola de todo el usuario, y ahí entran las del trazador.
            "SigQ" => value
                .split_once('/')
                .map_or_else(|| value.to_owned(), |(_, limit)| format!("0/{limit}")),
            // El kernel separa los bits de 32 en 32.
            "Cpus_allowed" if cpus > 32 => format!("{:x},{:08x}", mask >> 32, mask as u32),
            "Cpus_allowed" => format!("{mask:x}"),
            "Cpus_allowed_list" if cpus == 1 => "0".to_owned(),
            "Cpus_allowed_list" => format!("0-{}", cpus - 1),
            _ => value.to_owned(),
        };
        format!("{name}:\t{value}\n")
    });
    lines.collect()
}

/// `statm` son siete cifras, y la segunda y la tercera dicen cuánto hay de verdad en memoria.
pub fn statm_without_measures(text: &str) -> String {
    let fields = text.split_ascii_whitespace().enumerate();
    let fields: Vec<_> = fields
        .map(|(index, field)| if matches!(index, 1 | 2) { "0" } else { field })
        .collect();
    fields.join(" ") + "\n"
}

/// Un identificador como los del kernel: aleatorio, de versión 4.
pub fn uuid(mut bytes: [u8; 16]) -> String {
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let digits = format!("{:032x}", u128::from_be_bytes(bytes));
    let parts = [0..8, 8..12, 12..16, 16..20, 20..32].map(|range| &digits[range]);
    parts.join("-") + "\n"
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
    fn a_status_only_loses_what_is_measured() {
        let text = "Name:\tcat\nState:\tt (tracing stop)\nPid:\t4\nSigQ:\t2/945\nVmSize:\t   17624 kB\nVmRSS:\t    7616 kB\n\
                    Cpus_allowed:\t1\nCpus_allowed_list:\t0\nvoluntary_ctxt_switches:\t323\n";
        assert_eq!(
            status_without_measures(text, 4, false),
            "Name:\tcat\nState:\tS (sleeping)\nPid:\t4\nSigQ:\t0/945\nVmSize:\t   17624 kB\nVmRSS:\t       0 kB\n\
             Cpus_allowed:\tf\nCpus_allowed_list:\t0-3\nvoluntary_ctxt_switches:\t0\n"
        );
        assert!(status_without_measures(text, 40, true).contains("\tff,ffffffff\n"));
        assert_eq!(
            statm_without_measures("4406 1904 1572 1232 0 107 0\n"),
            "4406 0 0 1232 0 107 0\n"
        );
    }

    #[test]
    fn a_uuid_says_it_is_random() {
        assert_eq!(uuid([0xff; 16]), "ffffffff-ffff-4fff-bfff-ffffffffffff\n");
        assert_eq!(uuid([0; 16]), "00000000-0000-4000-8000-000000000000\n");
    }

    #[test]
    fn hides_the_instructions_that_give_random_numbers() {
        let text = "processor\t: 0\nflags\t\t: fpu rdrand avx rdseed\n\n";
        let expected = "processor\t: 0\nflags\t\t: fpu avx\n\n";
        assert_eq!(without_random_instructions(text), expected);
    }

    #[test]
    fn knows_whose_file_it_is() {
        for (path, expected) in [
            ("/proc/self/stat", Some(Special::Stat(Owner::Caller))),
            (
                "/proc/thread-self/status",
                Some(Special::Status(Owner::CallingThread)),
            ),
            ("/proc/12/statm", Some(Special::Statm(Owner::Process(12)))),
            (
                "/proc/12/task/13/stat",
                Some(Special::Stat(Owner::Thread(12, 13))),
            ),
            (
                "/proc/self/task/13/status",
                Some(Special::Status(Owner::Sibling(13))),
            ),
            ("/proc/sys/kernel/random/uuid", Some(Special::Uuid)),
            ("/proc/stat", None),
            ("/proc/-1/stat", None),
            ("/proc/12/maps", None),
            ("/proc/net/stat", None),
            ("proc/12/stat", None),
        ] {
            assert_eq!(special(path), expected, "{path}");
        }
    }
}
