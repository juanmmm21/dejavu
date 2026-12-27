//! Contar con palabras lo que se vio de cerca de una ejecución.

use crate::symbols::{Frame, Source, Symbols, UNKNOWN};
use dj_core::{Act, Module, Path, Sight, Stance, ThreadId, Trace, Turn};
use std::fmt::Write;
use std::io;

/// Funciones de quien usa dejavu que se enseñan de cada hilo: la que está a medias y quién la llamó.
const CALLERS: usize = 3;
/// Líneas y llamadas que se enseñan de cada vez que un hilo corre. Del resto solo se dice cuántas son.
const LINES: usize = 8;
const CALLS: usize = 6;
/// Letras que se enseñan de una línea. En una muy larga importa el final, que es donde está el hilo.
const WIDTH: usize = 100;

/// Una línea del código por la que ha pasado un hilo.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Passed {
    source: Source,
    times: u64,
}

/// Turnos seguidos de un mismo hilo. El primero va solo si `alone`: es el que decide, y no se puede perder entre los
/// demás.
fn stretches(turns: &[Turn], alone: bool) -> impl Iterator<Item = &[Turn]> {
    let (first, rest) = turns.split_at(usize::from(alone).min(turns.len()));
    let rest = rest.chunk_by(|one, other| one.thread == other.thread);
    first.chunks(1).chain(rest)
}

/// Cuenta una ejecución apuntada.
pub struct Teller<'a> {
    symbols: &'a mut Symbols,
    trace: &'a Trace,
}

impl<'a> Teller<'a> {
    /// `symbols` guarda lo que ya se haya leído, y sirve de una ejecución para otra.
    pub fn new(symbols: &'a mut Symbols, trace: &'a Trace) -> Self {
        Self { symbols, trace }
    }

    /// Dónde está cada hilo y quién lo llevó hasta ahí.
    pub fn threads(&mut self, sights: &[Sight]) -> String {
        sights.iter().map(|sight| self.thread(sight)).collect()
    }

    fn thread(&mut self, sight: &Sight) -> String {
        let since = match sight.ran {
            0 => "has not run yet".to_owned(),
            step => format!("{} since step {step}", stance(sight)),
        };
        let mut text = format!("  {}: {since}\n", name(sight));
        for (index, frame) in self.shown(sight).iter().enumerate() {
            let before = if index == 0 { "" } else { "called " };
            add(&mut text, &format!("{before}{}", place(frame)));
        }
        text
    }

    /// Lo que hicieron, hasta que la CPU haya cambiado de hilo `limit` veces.
    pub fn turns(&mut self, alone: bool, limit: usize) -> String {
        let trace = self.trace;
        let stretches = stretches(&trace.turns, alone).take(limit);
        stretches.map(|turns| self.stretch(turns)).collect()
    }

    fn stretch(&mut self, turns: &[Turn]) -> String {
        let (Some(first), Some(last)) = (turns.first(), turns.last()) else {
            return String::new();
        };
        let mut text = if first.step == last.step {
            format!("  step {}: thread {} runs\n", first.step, first.thread)
        } else {
            let (from, to) = (first.step, last.step);
            format!("  steps {from} to {to}: thread {} runs\n", first.thread)
        };
        let paths = || turns.iter().filter_map(|turn| turn.path.as_ref());
        let passed = self.passed(paths());
        for one in passed.iter().take(LINES) {
            let times = match one.times {
                1 => String::new(),
                times => format!(", {times} times"),
            };
            add(&mut text, &format!("{}{times}", line(&one.source)));
        }
        if passed.len() > LINES {
            add(
                &mut text,
                &format!("and {} more lines", passed.len() - LINES),
            );
        }
        if paths().any(|path| !path.whole) {
            add(&mut text, "and what it ran after that, too long to follow");
        }
        let deeds: Vec<_> = turns
            .iter()
            .flat_map(|turn| &turn.acts)
            .filter_map(deed)
            .collect();
        if !deeds.is_empty() {
            let more = deeds.len().saturating_sub(CALLS);
            let more = if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            };
            let shown = deeds[..deeds.len().min(CALLS)].join(", ");
            add(&mut text, &format!("system: {shown}{more}"));
        }
        match &last.after {
            Some(after) => {
                let frames = self.shown(after);
                let place = frames
                    .first()
                    .map_or_else(String::new, |it| format!(" {}", place(it)));
                add(&mut text, &format!("and is left {}{place}", stance(after)));
            }
            None => add(&mut text, "and ends"),
        }
        text
    }

    /// Las líneas de código propio por las que se pasó, por orden de la primera vez.
    fn passed<'p>(&mut self, paths: impl Iterator<Item = &'p Path>) -> Vec<Passed> {
        let mut all: Vec<Passed> = Vec::new();
        for path in paths {
            let modules = modules(self.trace, path.modules);
            // Una línea son varias instrucciones: se ha pasado por ella tantas veces como por la que más.
            let mut here: Vec<Passed> = Vec::new();
            for visit in &path.visits {
                let functions = self.symbols.functions(visit.address, modules);
                let own = functions.into_iter().find(Frame::is_own);
                let Some(source) = own.and_then(|frame| frame.source) else {
                    continue;
                };
                merge(&mut here, source, |times| times.max(visit.times));
            }
            for Passed { source, times } in here {
                merge(&mut all, source, |before| before + times);
            }
        }
        without_halves(all)
    }

    /// Las funciones propias en las que está un hilo. Si no hay ninguna, la última de fuera.
    fn shown(&mut self, sight: &Sight) -> Vec<Frame> {
        let modules = modules(self.trace, sight.place.modules);
        let frames = self.symbols.frames(&sight.place, modules);
        let first = frames.first().cloned();
        let own: Vec<_> = frames
            .into_iter()
            .filter(Frame::is_own)
            .take(CALLERS)
            .collect();
        if own.is_empty() {
            first.into_iter().collect()
        } else {
            own
        }
    }
}

fn modules(trace: &Trace, index: usize) -> &[Module] {
    trace.modules.get(index).map_or(&[], Vec::as_slice)
}

/// `count` da las veces que van a partir de las que había.
fn merge(all: &mut Vec<Passed>, source: Source, count: impl Fn(u64) -> u64) {
    match all.iter_mut().find(|it| it.source == source) {
        Some(found) => found.times = count(found.times),
        None => all.push(Passed {
            source,
            times: count(0),
        }),
    }
}

/// Una instrucción en varias líneas se cuenta entera y una vez, no a trozos cada vez más largos.
fn without_halves(all: Vec<Passed>) -> Vec<Passed> {
    let mut whole: Vec<Passed> = Vec::new();
    for passed in all {
        match (whole.last_mut(), &passed.source.text) {
            (Some(last), Some(text))
                if last.times == passed.times
                    && last.source.file == passed.source.file
                    && last
                        .source
                        .text
                        .as_ref()
                        .is_some_and(|half| text.starts_with(half.as_str())) =>
            {
                *last = passed;
            }
            _ => whole.push(passed),
        }
    }
    whole
}

fn add(text: &mut String, line: &str) {
    // Escribir en un `String` no falla nunca.
    let _ = writeln!(text, "      {line}");
}

fn name(sight: &Sight) -> String {
    let thread = ThreadId::to_string(&sight.thread);
    match sight.process {
        0 => format!("thread {thread}"),
        process if process == sight.thread => format!("thread {thread}, a process of its own"),
        process => format!("thread {thread}, in the process of thread {process}"),
    }
}

fn stance(sight: &Sight) -> String {
    match &sight.stance {
        Stance::Running => "stopped".to_owned(),
        Stance::Asking(call) => format!("about to call {call}"),
        Stance::Waiting(call) => format!("waiting in {call}"),
    }
}

fn line(source: &Source) -> String {
    match &source.text {
        Some(text) if text.chars().count() > WIDTH => {
            let end: Vec<_> = text.chars().rev().take(WIDTH).collect();
            let end: String = end.into_iter().rev().collect();
            format!("{source}  `...{end}`")
        }
        Some(text) => format!("{source}  `{text}`"),
        None => source.to_string(),
    }
}

fn place(frame: &Frame) -> String {
    match &frame.source {
        Some(source) if frame.is_own() => format!("at {}", line(source)),
        _ if frame.function == UNKNOWN => "somewhere in a library".to_owned(),
        _ => format!("in {}, from a library", frame.function),
    }
}

/// Lo que merece contarse de un turno. Que le quitaran la CPU ya se ve en dónde se quedó.
fn deed(act: &Act) -> Option<String> {
    match act {
        Act::Cut { .. } | Act::Cycles(_) => None,
        Act::Call { name, result, .. } => Some(match i32::try_from(-result) {
            Ok(code @ 1..=4095) => format!("{name} fails ({})", reason(code)),
            _ => format!("{name} = {result}"),
        }),
        Act::Exit { name, code } => Some(format!("{name}({code})")),
        Act::Create(id) => Some(format!("creates thread {id}")),
        Act::Signal { number, .. } => Some(format!("gets signal {number}")),
    }
}

fn reason(code: i32) -> String {
    let text = io::Error::from_raw_os_error(code).to_string();
    match text.split_once(" (os error") {
        Some((reason, _)) => reason.to_owned(),
        None => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn turn(step: u64, thread: ThreadId) -> Turn {
        Turn {
            step,
            thread,
            acts: Vec::new(),
            path: None,
            after: None,
        }
    }

    #[test]
    fn turns_are_told_by_thread_and_the_first_can_go_alone() {
        let turns = [turn(1, 0), turn(2, 0), turn(3, 0), turn(4, 1), turn(5, 0)];
        let sizes = |alone| -> Vec<_> { stretches(&turns, alone).map(<[Turn]>::len).collect() };
        assert_eq!(sizes(false), [3, 1, 1]);
        assert_eq!(sizes(true), [1, 2, 1, 1]);
        assert_eq!(stretches(&[], true).count(), 0);
    }

    #[test]
    fn a_line_is_told_once_with_its_times() {
        let source = |line| Source {
            file: PathBuf::from("/home/alice/bank/src/main.rs"),
            line,
            text: None,
        };
        let mut all = Vec::new();
        for (number, times) in [(3, 2), (4, 1), (3, 5)] {
            merge(&mut all, source(number), |before| before + times);
        }
        let times: Vec<_> = all.iter().map(|it| (it.source.line, it.times)).collect();
        assert_eq!(times, [(3, 7), (4, 1)]);
    }

    #[test]
    fn a_statement_in_several_lines_is_told_once() {
        let passed = |line, text: &str| Passed {
            source: Source {
                file: PathBuf::from("/home/alice/bank/src/main.rs"),
                line,
                text: Some(text.to_owned()),
            },
            times: 1,
        };
        let (half, whole, other) = (
            passed(1, "let left = forks[0]"),
            passed(2, "let left = forks[0].lock();"),
            passed(3, "*left += 1;"),
        );
        let told = without_halves(vec![half, whole.clone(), other.clone()]);
        assert_eq!(told, [whole, other]);
    }

    #[test]
    fn calls_that_fail_say_why() {
        let call = |result| Act::Call {
            name: "flock".to_owned(),
            arguments: [0; 4],
            result,
        };
        let failed = deed(&call(-11));
        assert_eq!(
            failed.as_deref(),
            Some("flock fails (Resource temporarily unavailable)")
        );
        assert_eq!(deed(&call(0)).as_deref(), Some("flock = 0"));
    }

    #[test]
    fn a_thread_without_symbols_is_told_anyway() {
        let trace = Trace::default();
        let after = Sight {
            thread: 2,
            process: 2,
            ran: 7,
            stance: Stance::Waiting("futex".to_owned()),
            place: dj_core::Place {
                instruction: 0x1000,
                stack_pointer: 0x2000,
                base_pointer: 0,
                stack: Vec::new(),
                modules: 0,
            },
        };
        let mut symbols = Symbols::default();
        let said = Teller::new(&mut symbols, &trace).threads(&[after]);
        assert_eq!(
            said,
            "  thread 2, a process of its own: waiting in futex since step 7\n"
        );
    }
}
