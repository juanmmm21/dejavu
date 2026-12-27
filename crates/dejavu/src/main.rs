mod date;
mod explain;
mod lab;
mod pack;
mod seeds;
mod symbols;
mod way_out;

use clap::{Args, Parser, Subcommand};
use dj_core::{Outcome, Report, Trace};
use explain::Teller;
use lab::{Lab, LabError, Moment, Origin, Parts, Plan, Trial};
use seeds::{Sweep, sweep};
use std::io::{self, Write};
use std::ops::Range;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use symbols::Symbols;
use way_out::{WayOut, last_way_out};

/// Fallo de dejavu y no del programa que se prueba, como hace Docker.
const OWN_FAILURE: u8 = 125;
const FOUND: u8 = 1;

#[derive(Parser)]
#[command(
    version,
    about = "Replay a program exactly from a seed, and hunt for the seeds that break it"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the program once with a seed: the same seed always does the same
    Run(RunArgs),
    /// Try many seeds until one makes the program fail
    Hunt(HuntArgs),
    /// Freeze a seed after some steps, try many futures from there and count how many fail
    Futures(FuturesArgs),
    /// Find the last step of a failing seed from which some future still ends well
    LastChance(LastChanceArgs),
    /// Tell how a failing seed fails: where every thread was at its last chance, and what doomed it
    Explain(ExplainArgs),
    /// Run the program twice with each seed and compare every step
    Check(CheckArgs),
    /// Proceso de una máquina: lo lanza el supervisor de mitosis.
    #[command(hide = true, name = mitosis::MACHINE_COMMAND)]
    Machine,
}

#[derive(Args)]
struct MachineArgs {
    /// Directory with the kernel, init, tracer and disk
    #[arg(long, env = "DEJAVU_DATA")]
    data: Option<PathBuf>,
    /// Memory of the machine in MiB
    #[arg(long, default_value_t = 256)]
    memory: u64,
    /// Processors the program believes it has
    #[arg(long, default_value_t = 4)]
    cpus: u32,
    /// Day on which the program starts
    #[arg(long, value_name = "YYYY-MM-DD", default_value = "2026-01-01", value_parser = date::seconds)]
    date: u64,
    /// Give up on a run after this many scheduling steps
    #[arg(long, default_value_t = 1_000_000)]
    max_steps: u64,
    /// Give up on a run after this many seconds of real time
    #[arg(long, default_value_t = 60)]
    timeout: u64,
    /// Copy this file or directory into the machine, at the same path; can be repeated
    #[arg(long = "with", value_name = "PATH")]
    files: Vec<PathBuf>,
    /// Set an environment variable; can be repeated
    #[arg(short, long = "env", value_name = "NAME=VALUE", value_parser = variable)]
    environment: Vec<(String, String)>,
    /// Program and its arguments
    #[arg(last = true, required = true)]
    program: Vec<String>,
}

#[derive(Args)]
struct RunArgs {
    #[arg(long, default_value_t = 0)]
    seed: u64,
    /// Follow the seed only for this many steps, and --future from there on
    #[arg(long, value_name = "STEP", requires = "future")]
    at: Option<u64>,
    /// One of the futures of that step, as given by `dejavu futures`
    #[arg(long, value_name = "NUMBER", requires = "at")]
    future: Option<u64>,
    /// Print what every thread did, on standard error
    #[arg(long)]
    log: bool,
    #[command(flatten)]
    machine: MachineArgs,
}

#[derive(Args)]
struct SeedArgs {
    /// How many seeds to try [default: 1000 to hunt, 1 to check]
    #[arg(long)]
    seeds: Option<u64>,
    /// First seed
    #[arg(long, default_value_t = 0)]
    from: u64,
    /// Machines at the same time
    #[arg(long, default_value_t = default_jobs())]
    jobs: usize,
}

impl SeedArgs {
    fn seeds(&self, default: u64) -> Range<u64> {
        self.from..self.from.saturating_add(self.seeds.unwrap_or(default))
    }

    fn jobs(&self, seeds: &Range<u64>) -> usize {
        useful_jobs(self.jobs, seeds)
    }
}

/// Más máquinas que ejecuciones no sirven de nada.
fn useful_jobs(wanted: usize, runs: &Range<u64>) -> usize {
    let needed = usize::try_from(runs.end - runs.start).unwrap_or(usize::MAX);
    wanted.min(needed).clamp(1, 64)
}

#[derive(Args)]
struct HuntArgs {
    #[command(flatten)]
    range: SeedArgs,
    /// Do not stop at the first failure: try every seed and count
    #[arg(long)]
    all: bool,
    /// Start no more seeds after this many seconds, and skip those that do not finish in time; without --seeds,
    /// there is no other limit
    #[arg(long, value_name = "SECONDS")]
    limit: Option<u64>,
    #[command(flatten)]
    machine: MachineArgs,
}

#[derive(Args)]
struct FuturesArgs {
    /// Seed that decides what happens up to that step
    #[arg(long)]
    seed: u64,
    /// Steps of that seed to keep: every future shares them
    #[arg(long, value_name = "STEP")]
    at: u64,
    /// How many futures to try
    #[arg(long, value_name = "COUNT", default_value_t = 1000, value_parser = clap::value_parser!(u64).range(1..))]
    futures: u64,
    /// First future
    #[arg(long, default_value_t = 0)]
    from: u64,
    /// Machines at the same time
    #[arg(long, default_value_t = default_jobs())]
    jobs: usize,
    #[command(flatten)]
    machine: MachineArgs,
}

#[derive(Args)]
struct LastChanceArgs {
    /// Seed that makes the program fail
    #[arg(long)]
    seed: u64,
    /// Give a step up for lost when this many futures from it fail
    #[arg(long, value_name = "COUNT", default_value_t = 1000, value_parser = clap::value_parser!(u64).range(1..))]
    futures: u64,
    /// Machines at the same time
    #[arg(long, default_value_t = default_jobs())]
    jobs: usize,
    #[command(flatten)]
    machine: MachineArgs,
}

#[derive(Args)]
struct ExplainArgs {
    /// Do not look for the last chance: it is this step, as given by `dejavu last-chance`
    #[arg(long, value_name = "STEP", requires = "future")]
    at: Option<u64>,
    /// The future of that step that ends well
    #[arg(long, value_name = "NUMBER", requires = "at")]
    future: Option<u64>,
    #[command(flatten)]
    search: LastChanceArgs,
}

#[derive(Args)]
struct CheckArgs {
    /// If two runs differ, show this many of the steps they shared before
    #[arg(long, default_value_t = 0)]
    context: usize,
    /// Run it whole the first time; the second, freeze the machine after this many steps and go on in a clone
    #[arg(long, value_name = "STEP")]
    at: Option<u64>,
    #[command(flatten)]
    range: SeedArgs,
    #[command(flatten)]
    machine: MachineArgs,
}

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error(transparent)]
    Lab(#[from] LabError),
    #[error("seed {seed} ends before step {step}")]
    EndsBefore { seed: u64, step: u64 },
    #[error("writing the result: {0}")]
    Output(#[from] io::Error),
    #[error("serving a machine: {0}")]
    Machine(#[from] mitosis::ControlError),
}

fn default_jobs() -> usize {
    // Buena parte del tiempo de una semilla es esperar a que se cree y se destruya su máquina.
    std::thread::available_parallelism().map_or(1, std::num::NonZero::get)
}

fn variable(text: &str) -> Result<(String, String), String> {
    match text.split_once('=') {
        Some((name, value)) if !name.is_empty() => Ok((name.to_owned(), value.to_owned())),
        _ => Err("it must look like NAME=value".to_owned()),
    }
}

fn main() -> ExitCode {
    let result = match Cli::parse().command {
        Command::Run(arguments) => run(&arguments),
        Command::Hunt(arguments) => look(&arguments),
        Command::Futures(arguments) => futures(&arguments),
        Command::LastChance(arguments) => last_chance(&arguments),
        Command::Explain(arguments) => explain(&arguments),
        Command::Check(arguments) => check(&arguments),
        Command::Machine => machine(),
    };
    match result {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("dejavu: {error}");
            ExitCode::from(OWN_FAILURE)
        }
    }
}

/// El supervisor deja su socket en la entrada estándar.
fn machine() -> Result<u8, Error> {
    let socket = io::stdin().as_fd().try_clone_to_owned()?;
    mitosis::serve_machine(UnixStream::from(socket))?;
    Ok(0)
}

impl MachineArgs {
    fn lab(&self, jobs: usize, moments: usize) -> Result<Lab, Error> {
        let parts = Parts::find(self.data.as_deref())?;
        let plan = Plan {
            memory: self.memory << 20,
            jobs,
            moments,
            cpus: self.cpus,
            date: self.date,
            max_steps: self.max_steps,
            timeout: Duration::from_secs(self.timeout),
            files: &self.files,
            environment: &self.environment,
            program: &self.program,
        };
        Ok(Lab::prepare(&parts, &plan)?)
    }
}

fn exit_code(outcome: Outcome) -> u8 {
    match outcome {
        Outcome::Exited(code) => code as u8,
        // Como hace una shell.
        Outcome::Killed(signal) => 128_u8.wrapping_add(signal as u8),
        Outcome::Deadlock | Outcome::TooLong | Outcome::Paused => FOUND,
    }
}

fn warn(report: &Report) {
    if !report.refused.is_empty() {
        eprintln!(
            "dejavu: refused because it cannot be replayed yet: {}",
            report.refused.join(", ")
        );
    }
    for name in &report.absent {
        // Si tampoco está en este ordenador, es que el programa ya cuenta con que puede faltar.
        if let Ok(path) = pack::find(name) {
            eprintln!(
                "dejavu: the program looked for {name}, which is not in the machine: add it with --with {}",
                path.display()
            );
        }
    }
}

fn run(arguments: &RunArgs) -> Result<u8, Error> {
    let (seed, log) = (arguments.seed, arguments.log);
    let (trial, past) = match arguments.at.zip(arguments.future) {
        Some((step, future)) => {
            let lab = arguments.machine.lab(1, 1)?;
            let moment = freeze(&lab, seed, log, step)?;
            let origin = Origin::future(&moment, future);
            (
                lab.run(origin)?,
                format!(", future {future} of step {step}"),
            )
        }
        None => {
            let lab = arguments.machine.lab(1, 0)?;
            (lab.run(Origin::Start { seed, log })?, String::new())
        }
    };
    let Trial { report, output } = trial;
    io::stdout().write_all(&output)?;
    let mut errors = io::stderr().lock();
    for line in &report.log {
        writeln!(errors, "{line}")?;
    }
    writeln!(
        errors,
        "dejavu: seed {seed}{past}: {} ({} steps, {} threads, fingerprint {:016x})",
        report.outcome, report.steps, report.threads, report.fingerprint
    )?;
    drop(errors);
    warn(&report);
    Ok(exit_code(report.outcome))
}

fn freeze(lab: &Lab, seed: u64, log: bool, step: u64) -> Result<Moment, Error> {
    lab.freeze_at(seed, log, step)?
        .ok_or(Error::EndsBefore { seed, step })
}

/// Lo que pasa desde ahí, si es un fallo. Los fallos no se dan con dudas; lo que acaba bien no se mira más.
fn failure(lab: &Lab, origin: Origin<'_>) -> Result<Option<Trial>, LabError> {
    let trial = lab.try_once(origin)?;
    if trial.report.outcome.is_success() {
        return Ok(None);
    }
    let trial = lab.settle(origin, trial)?;
    Ok((!trial.report.outcome.is_success()).then_some(trial))
}

fn look(arguments: &HuntArgs) -> Result<u8, Error> {
    let start = Instant::now();
    let seeds = arguments
        .range
        .seeds(arguments.limit.map_or(1000, |_| u64::MAX));
    let jobs = arguments.range.jobs(&seeds);
    let lab = arguments.machine.lab(jobs, 0)?;
    let ready = start.elapsed();
    let deadline = arguments
        .limit
        .and_then(|limit| Instant::now().checked_add(Duration::from_secs(limit)));
    let first = seeds.start;
    let unfinished = AtomicU64::new(0);
    let Sweep {
        tried,
        found: failures,
    } = sweep(seeds, jobs, arguments.all, deadline, |seed| {
        match failure(&lab, Origin::Start { seed, log: false }) {
            // Con el tiempo contado, una semilla lenta no puede echar a perder las demás.
            Err(LabError::TooSlow(_)) if deadline.is_some() => {
                unfinished.fetch_add(1, Ordering::Relaxed);
                Ok(None)
            }
            result => result,
        }
    })?;
    let spent = start.elapsed().saturating_sub(ready).as_secs_f64();
    eprintln!(
        "dejavu: {tried} seeds in {spent:.1} s ({:.0} per second)",
        tried as f64 / spent.max(0.001)
    );
    let unfinished = unfinished.into_inner();
    if unfinished > 0 {
        eprintln!("dejavu: {unfinished} of them did not finish in time and say nothing");
    }
    let Some((seed, first)) = failures.first() else {
        if unfinished == tried && tried > 0 {
            return Err(LabError::TooSlow(first).into());
        }
        println!("no seed made it fail");
        return Ok(0);
    };
    // Una semilla que no se repite no le sirve a nadie: se comprueba antes de darla.
    let again = lab.run(Origin::Start {
        seed: *seed,
        log: false,
    })?;
    io::stdout().write_all(&first.output)?;
    if failures.len() > 1 || arguments.all {
        println!("{} of {tried} seeds make it fail", failures.len());
    }
    println!("seed {seed} makes it fail: {}", first.report.outcome);
    if again.report.fingerprint == first.report.fingerprint {
        println!("replayed, and it failed again step by step");
    } else {
        println!(
            "WARNING: replaying it did not give the same run ({})",
            again.report.outcome
        );
    }
    warn(&first.report);
    Ok(FOUND)
}

fn futures(arguments: &FuturesArgs) -> Result<u8, Error> {
    let (seed, step) = (arguments.seed, arguments.at);
    let futures = arguments.from..arguments.from.saturating_add(arguments.futures);
    let jobs = useful_jobs(arguments.jobs, &futures);
    let lab = arguments.machine.lab(jobs, 1)?;
    let moment = freeze(&lab, seed, false, step)?;
    let start = Instant::now();
    let unfinished = AtomicU64::new(0);
    let Sweep { tried, found } = sweep(futures, jobs, true, None, |future| {
        let origin = Origin::future(&moment, future);
        match failure(&lab, origin) {
            Err(LabError::TooSlow(_)) => {
                unfinished.fetch_add(1, Ordering::Relaxed);
                Ok(None)
            }
            // Lo que escribió cada uno no se guarda: pueden ser miles.
            result => Ok(result?.map(|trial| (trial.report.outcome, trial.report.fingerprint))),
        }
    })?;
    let spent = start.elapsed().as_secs_f64();
    eprintln!(
        "dejavu: {tried} futures in {spent:.1} s ({:.0} per second)",
        tried as f64 / spent.max(0.001)
    );
    let unfinished = unfinished.into_inner();
    if unfinished > 0 {
        eprintln!("dejavu: {unfinished} of them did not finish in time and are not counted");
    }
    let finished = tried - unfinished;
    if finished == 0 {
        return Err(LabError::TooSlow(seed).into());
    }
    let Some((future, (outcome, fingerprint))) = found.first().copied() else {
        println!("none of the {finished} futures from step {step} of seed {seed} fails");
        return Ok(0);
    };
    // Se comprueba desde el principio, congelando otra vez, porque así es como se va a repetir.
    drop(moment);
    let moment = freeze(&lab, seed, false, step)?;
    let again = lab.run(Origin::future(&moment, future))?;
    io::stdout().write_all(&again.output)?;
    println!(
        "{} of {finished} futures from step {step} of seed {seed} fail",
        found.len()
    );
    for (outcome, count) in tally(found.iter().map(|(_, (outcome, _))| *outcome)) {
        println!("  {count}: {outcome}");
    }
    println!("future {future} makes it fail: {outcome}");
    if again.report.fingerprint == fingerprint {
        println!(
            "replayed with --seed {seed} --at {step} --future {future}, and it failed again step by step"
        );
    } else {
        println!(
            "WARNING: replaying it did not give the same run ({})",
            again.report.outcome
        );
    }
    warn(&again.report);
    Ok(FOUND)
}

/// Un futuro que acaba bien.
#[derive(Clone, Copy, Debug)]
struct Rescue {
    future: u64,
    fingerprint: u64,
}

/// La ejecución de una semilla que falla, y nada si no falla.
fn failed_run(lab: &Lab, seed: u64) -> Result<Option<Report>, Error> {
    let report = lab.run(Origin::Start { seed, log: false })?.report;
    warn(&report);
    if report.outcome.is_success() {
        println!("seed {seed} does not make it fail");
        return Ok(None);
    }
    println!(
        "seed {seed} makes it fail: {} ({} steps)",
        report.outcome, report.steps
    );
    Ok(Some(report))
}

/// Busca su última salida y la dice.
fn find_last_chance(
    lab: &Lab,
    arguments: &LastChanceArgs,
    failed: &Report,
) -> Result<Option<WayOut<Rescue>>, Error> {
    let seed = arguments.seed;
    let futures = 0..arguments.futures;
    let jobs = useful_jobs(arguments.jobs, &futures);
    let start = Instant::now();
    let mut probes = 0;
    let found = last_way_out(failed.steps, |step| {
        probes += 1;
        rescue(lab, seed, step, futures.clone(), jobs)
    })?;
    eprintln!(
        "dejavu: {probes} steps looked at in {:.1} s",
        start.elapsed().as_secs_f64()
    );
    let Some(WayOut { step, proof }) = &found else {
        println!("no future ends well, not even from the start");
        return Ok(None);
    };
    println!(
        "the last chance is step {step}: from there, future {} ends well",
        proof.future
    );
    if step + 1 < failed.steps {
        println!(
            "from step {} on, none was found: {} futures tried from each step looked at",
            step + 1,
            arguments.futures
        );
    }
    Ok(found)
}

fn last_chance(arguments: &LastChanceArgs) -> Result<u8, Error> {
    let seed = arguments.seed;
    let jobs = useful_jobs(arguments.jobs, &(0..arguments.futures));
    let lab = arguments.machine.lab(jobs, 1)?;
    let Some(failed) = failed_run(&lab, seed)? else {
        return Ok(0);
    };
    let Some(WayOut { step, proof }) = find_last_chance(&lab, arguments, &failed)? else {
        return Ok(FOUND);
    };
    let Rescue {
        future,
        fingerprint,
    } = proof;
    let moment = freeze(&lab, seed, false, step)?;
    let again = lab.run(Origin::future(&moment, future))?;
    if again.report.fingerprint == fingerprint {
        println!(
            "replayed with --seed {seed} --at {step} --future {future}, and it ended well again step by step"
        );
    } else {
        println!(
            "WARNING: replaying it did not give the same run ({})",
            again.report.outcome
        );
    }
    Ok(FOUND)
}

/// Turnos que se miran de cerca, y cuántas veces se cuenta que cambia el hilo que va.
const WATCHED: u64 = 48;
const TOLD: usize = 4;

fn explain(arguments: &ExplainArgs) -> Result<u8, Error> {
    let search = &arguments.search;
    let seed = search.seed;
    let jobs = useful_jobs(search.jobs, &(0..search.futures));
    let lab = search.machine.lab(jobs, 1)?;
    let Some(failed) = failed_run(&lab, seed)? else {
        return Ok(0);
    };
    let chance = match arguments.at.zip(arguments.future) {
        Some(chance) => Some(chance),
        None => find_last_chance(&lab, search, &failed)?.map(|it| (it.step, it.proof.future)),
    };
    // Sin salida no hay con qué comparar, pero dónde se quedó también dice algo.
    let step = chance.map_or(0, |(step, _)| step);
    let moment = freeze(&lab, seed, false, step)?;
    let watch = |future| -> Result<(Report, Trace), Error> {
        let origin = Origin::Moment {
            moment: &moment,
            future,
            watch: Some(WATCHED),
        };
        let mut report = lab.run(origin)?.report;
        let trace = report.trace.take().unwrap_or_default();
        Ok((report, trace))
    };
    let mut symbols = Symbols::default();
    let (doomed, trace) = watch(None)?;
    if doomed.fingerprint != failed.fingerprint {
        println!(
            "WARNING: replaying it did not give the same run ({})",
            doomed.outcome
        );
    }
    let mut teller = Teller::new(&mut symbols, &trace);
    if let Some((_, future)) = chance {
        println!("\nafter step {step}:");
        print!("{}", teller.threads(&trace.before));
        println!("\nthen seed {seed} does this, and its first step is the one that dooms it:");
        print!("{}", teller.turns(true, TOLD));
        let ending = teller.threads(&trace.ending);
        let (saved, trace) = watch(Some(future))?;
        let end = if saved.outcome.is_success() {
            "ends well".to_owned()
        } else {
            format!("does not end well either ({})", saved.outcome)
        };
        println!("\nfuture {future} does this instead, and {end}:");
        print!("{}", Teller::new(&mut symbols, &trace).turns(false, TOLD));
        tell_ending(&doomed, &ending);
    } else {
        tell_ending(&doomed, &teller.threads(&trace.ending));
    }
    Ok(FOUND)
}

fn tell_ending(report: &Report, ending: &str) {
    if !ending.is_empty() {
        println!("\nin the end, {}:", report.outcome);
        print!("{ending}");
    }
}

/// El primer futuro de ese paso que acaba bien, si hay alguno. Va contando lo que ve, porque puede tardar.
fn rescue(
    lab: &Lab,
    seed: u64,
    step: u64,
    futures: Range<u64>,
    jobs: usize,
) -> Result<Option<Rescue>, Error> {
    let moment = freeze(lab, seed, false, step)?;
    let unfinished = AtomicU64::new(0);
    let Sweep { tried, found } = sweep(futures, jobs, false, None, |future| {
        // Aquí hay que estar seguro de los dos finales: uno salva el paso y el otro ayuda a darlo por perdido.
        let result = lab.run(Origin::future(&moment, future));
        match result {
            Err(LabError::TooSlow(_)) => {
                unfinished.fetch_add(1, Ordering::Relaxed);
                Ok(None)
            }
            result => {
                let report = result?.report;
                Ok(report.outcome.is_success().then_some(report.fingerprint))
            }
        }
    })?;
    let unfinished = unfinished.into_inner();
    if let Some((future, fingerprint)) = found.first().copied() {
        eprintln!("dejavu: step {step}: future {future} ends well");
        return Ok(Some(Rescue {
            future,
            fingerprint,
        }));
    }
    if unfinished == tried {
        return Err(LabError::TooSlow(seed).into());
    }
    let finished = tried - unfinished;
    if unfinished > 0 {
        eprintln!(
            "dejavu: step {step}: all {finished} futures fail, and {unfinished} more did not finish in time"
        );
    } else {
        eprintln!("dejavu: step {step}: all {finished} futures fail");
    }
    Ok(None)
}

/// Cuántas veces sale cada final, del más corriente al más raro.
fn tally(outcomes: impl Iterator<Item = Outcome>) -> Vec<(Outcome, usize)> {
    let mut counts: Vec<(Outcome, usize)> = Vec::new();
    for outcome in outcomes {
        match counts.iter_mut().find(|(other, _)| *other == outcome) {
            Some((_, count)) => *count += 1,
            None => counts.push((outcome, 1)),
        }
    }
    counts.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    counts
}

fn check(arguments: &CheckArgs) -> Result<u8, Error> {
    let seeds = arguments.range.seeds(1);
    let jobs = arguments.range.jobs(&seeds);
    let lab = arguments
        .machine
        .lab(jobs, arguments.at.map_or(0, |_| jobs))?;
    let ended = AtomicU64::new(0);
    let differences = sweep(seeds, jobs, true, None, |seed| {
        let start = Origin::Start { seed, log: true };
        let moment = match arguments.at {
            Some(step) => lab.freeze_at(seed, true, step)?,
            None => None,
        };
        let again = moment.as_ref().map_or(start, |moment| Origin::Moment {
            moment,
            future: None,
            watch: None,
        });
        let (one, other) = (lab.try_once(start)?, lab.try_once(again)?);
        if arguments.at.is_some() && moment.is_none() {
            ended.fetch_add(1, Ordering::Relaxed);
        }
        if one.report.fingerprint == other.report.fingerprint {
            return Ok(None);
        }
        let difference = difference(&one, &other, arguments.context);
        // Puede ser solo que la CPU contó mal en una de las dos.
        match (lab.settle(start, one), lab.settle(again, other)) {
            (Ok(one), Ok(other)) if one.report.fingerprint == other.report.fingerprint => Ok(None),
            (Ok(_) | Err(LabError::Unsettled(_)), Ok(_) | Err(LabError::Unsettled(_))) => {
                Ok(Some(difference))
            }
            (Err(error), _) | (_, Err(error)) => Err(error),
        }
    })?;
    for (seed, difference) in &differences.found {
        println!("seed {seed}: {difference}");
    }
    let ended = ended.into_inner();
    if ended > 0 {
        println!("{ended} of them ended before that step, and were run whole both times");
    }
    println!(
        "{} of {} seeds did exactly the same twice",
        differences.tried - differences.found.len() as u64,
        differences.tried
    );
    Ok(if differences.found.is_empty() {
        0
    } else {
        FOUND
    })
}

/// Dónde se separan dos ejecuciones que tenían que ser iguales.
fn difference(one: &Trial, other: &Trial, context: usize) -> String {
    let report = &one.report;
    let logs = one.report.log.iter().zip(&other.report.log);
    match logs.enumerate().find(|(_, (one, other))| one != other) {
        Some((step, (one, other))) => {
            let shared = &report.log[step.saturating_sub(context)..step];
            let shared: String = shared.iter().map(|line| format!("    {line}\n")).collect();
            format!("the runs part at step {step}:\n{shared}  {one}\n  {other}")
        }
        None if one.output != other.output => "same steps, different output".to_owned(),
        None if one.report.log.len() != other.report.log.len() => {
            "one run went on after the other had ended".to_owned()
        }
        None => format!(
            "the runs part after the first {} steps, the ones that are kept",
            one.report.log.len()
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endings_are_counted_from_the_most_common() {
        let endings = [Outcome::Deadlock, Outcome::Exited(1), Outcome::Exited(1)];
        let expected = [(Outcome::Exited(1), 2), (Outcome::Deadlock, 1)];
        assert_eq!(tally(endings.into_iter()), expected);
    }
}
