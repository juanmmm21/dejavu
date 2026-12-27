//! Con máquinas de verdad, sobre los programas de `dj-samples`. Las lanza `scripts/kvm-test.sh`.

#![allow(clippy::unwrap_used)]

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const DEJAVU: &str = env!("CARGO_BIN_EXE_dejavu");

fn dejavu(command: &str, options: &[&str], sample: &str) -> Output {
    let samples = PathBuf::from(DEJAVU).with_file_name("dj-samples");
    dejavu_with(command, options, &[samples.as_os_str(), sample.as_ref()])
}

fn dejavu_with(command: &str, options: &[&str], program: &[&OsStr]) -> Output {
    let data = concat!(env!("CARGO_MANIFEST_DIR"), "/../../images");
    Command::new(DEJAVU)
        .arg(command)
        .args(
            ["--data", data, "--jobs", "4"]
                .iter()
                .filter(|_| command != "run"),
        )
        .args(["--data", data].iter().filter(|_| command == "run"))
        .args(options)
        .arg("--")
        .args(program)
        .output()
        .unwrap()
}

fn text(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn assert_repeats(sample: &str, seeds: &str) {
    let output = dejavu("check", &["--seeds", seeds], sample);
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{}{errors}", text(&output));
}

/// La semilla que da la caza, comprobando que al repetirla falla igual.
fn hunt(sample: &str, seeds: &str, failure: &str) -> String {
    let output = dejavu("hunt", &["--seeds", seeds], sample);
    let said = text(&output);
    assert_eq!(output.status.code(), Some(1), "{said}");
    assert!(
        said.contains("replayed, and it failed again step by step"),
        "{said}"
    );
    let line = said.lines().find(|line| line.contains("makes it fail"));
    let (seed, reason) = line.unwrap().split_once(" makes it fail: ").unwrap();
    assert!(reason.starts_with(failure), "{said}");
    seed.strip_prefix("seed ").unwrap().to_owned()
}

#[test]
#[ignore = "needs /dev/kvm"]
fn races_repeat() {
    assert_repeats("bank", "100");
    assert_repeats("lost-wakeup", "100");
}

#[test]
#[ignore = "needs /dev/kvm"]
fn threads_that_spin_repeat() {
    assert_repeats("spin", "40");
    assert_repeats("silent-spin", "40");
}

#[test]
#[ignore = "needs /dev/kvm"]
fn long_computations_full_of_atomics_repeat() {
    assert_repeats("grind", "20");
}

#[test]
#[ignore = "needs /dev/kvm"]
fn clocks_random_numbers_sockets_and_killed_children_repeat() {
    assert_repeats("everything", "40");
}

#[test]
#[ignore = "needs /dev/kvm"]
fn a_seed_that_loses_money_always_loses_the_same() {
    let seed = hunt("bank", "3000", "exited with code 1");
    let runs = [0; 3].map(|_| dejavu("run", &["--seed", &seed], "bank"));
    for run in &runs {
        assert_eq!(run.status.code(), Some(1));
        assert_eq!(run.stdout, runs[0].stdout);
        assert_eq!(run.stderr, runs[0].stderr);
    }
}

#[test]
#[ignore = "needs /dev/kvm"]
fn the_program_starts_on_the_day_it_is_told() {
    let day = |options: &[&str], arguments: &[&str]| {
        let mut program: Vec<&OsStr> = vec!["/usr/bin/date".as_ref()];
        program.extend(arguments.iter().map(OsStr::new));
        let output = dejavu_with("run", options, &program);
        assert!(output.status.success(), "{output:?}");
        text(&output)
    };
    // La del reloj y la de un fichero que ya estaba.
    for arguments in [&["-u", "+%F"][..], &["-u", "-r", "/usr/bin/date", "+%F"]] {
        assert_eq!(day(&[], arguments), "2026-01-01\n");
        assert_eq!(day(&["--date", "2031-05-06"], arguments), "2031-05-06\n");
    }
}

#[test]
#[ignore = "needs /dev/kvm"]
fn finds_a_deadlock() {
    hunt("philosophers", "5000", "deadlock");
}

#[test]
#[ignore = "needs /dev/kvm"]
fn finds_a_timeout_that_comes_too_early() {
    hunt("early-timeout", "300", "exited with code 1");
}

#[test]
#[ignore = "needs /dev/kvm"]
fn another_seed_is_another_past() {
    let [one, other] = ["1", "2"].map(|seed| dejavu("run", &["--seed", seed], "everything"));
    assert!(one.status.success() && other.status.success());
    assert_ne!(one.stdout, other.stdout);
}

#[test]
#[ignore = "needs /dev/kvm"]
fn dates_of_files_follow_the_clock_of_the_program() {
    let output = dejavu("run", &["--seed", "3"], "everything");
    let said = text(&output);
    assert!(said.contains("fits: true, kept: true"), "{said}");
}

#[test]
#[ignore = "needs /dev/kvm"]
fn says_which_program_is_missing() {
    let without = dejavu("run", &[], "outsider");
    let said = String::from_utf8_lossy(&without.stderr);
    let line = said.lines().find(|line| line.contains("looked for sleep"));
    let (_, path) = line.unwrap().split_once("--with ").unwrap();
    let with = dejavu("run", &["--with", path], "outsider");
    assert!(with.status.success());
    assert!(!String::from_utf8_lossy(&with.stderr).contains("looked for"));
}

#[test]
#[ignore = "needs /dev/kvm"]
fn a_program_that_never_ends_is_given_up() {
    let output = dejavu("run", &["--max-steps", "2000"], "forever");
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("seed 0"));
}

#[test]
#[ignore = "needs /dev/kvm"]
fn a_hunt_with_a_limit_ends_on_its_own() {
    let start = std::time::Instant::now();
    let output = dejavu("hunt", &["--limit", "2"], "everything");
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    assert!(start.elapsed() < std::time::Duration::from_secs(20));
}

/// Congelada en cada uno de esos pasos, el programa acaba como si no se hubiera parado.
fn assert_goes_on(program: &[&OsStr], steps: &[u32]) {
    for step in steps {
        let at = step.to_string();
        let output = dejavu_with("check", &["--seeds", "4", "--at", &at], program);
        let said = text(&output);
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "step {step}: {said}{errors}");
        assert!(!said.contains("ended before"), "step {step}: {said}");
    }
}

#[test]
#[ignore = "needs /dev/kvm"]
fn a_frozen_run_goes_on_as_if_it_had_not_stopped() {
    let samples = PathBuf::from(DEJAVU).with_file_name("dj-samples");
    let sample = |name: &'static str| [samples.as_os_str(), name.as_ref()];
    assert_goes_on(&sample("everything"), &[0, 1, 300, 700, 1300]);
    assert_goes_on(&sample("bank"), &[100, 200]);
    assert_goes_on(&sample("grind"), &[70]);
}

/// Un programa de C de esta carpeta.
fn compiled(name: &str) -> PathBuf {
    let source = format!("{}/tests/{name}.c", env!("CARGO_MANIFEST_DIR"));
    let program = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let built = Command::new("cc")
        .arg("-o")
        .args([program.as_path(), Path::new(&source)])
        .status();
    assert!(built.unwrap().success());
    program
}

#[test]
#[ignore = "needs /dev/kvm"]
fn a_new_process_that_spins_from_the_start_gives_the_cpu_back() {
    let program = compiled("newborn");
    let options = ["--seeds", "60", "--timeout", "20"];
    let output = dejavu_with("check", &options, &[program.as_os_str()]);
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{}{errors}", text(&output));
}

#[test]
#[ignore = "needs /dev/kvm"]
fn a_thread_can_end_with_pthread_exit() {
    let program = compiled("quitter");
    let output = dejavu_with("run", &[], &[program.as_os_str()]);
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{}{errors}", text(&output));
}

/// Cada clon se pone en hora al nacer, y esa hora no puede acabar en las fechas de los ficheros. Con una llamada al
/// sistema de por medio no se notaría, así que escribe sin hacer ninguna.
#[test]
#[ignore = "needs /dev/kvm"]
fn files_written_through_memory_keep_the_clock_of_the_program() {
    let program = compiled("mapped");
    assert_goes_on(&[program.as_os_str()], &[100, 120, 140]);
}

#[test]
#[ignore = "needs /dev/kvm"]
fn a_run_that_ends_before_the_step_is_said() {
    let output = dejavu("check", &["--at", "100000"], "bank");
    assert!(output.status.success());
    assert!(text(&output).contains("1 of them ended before that step"));
}

/// Cuántos de 40 futuros de ese paso fallan.
fn failing_futures(sample: &str, seed: &str, step: u32) -> u32 {
    let step = step.to_string();
    let options = ["--seed", seed, "--at", &step, "--futures", "40"];
    let output = dejavu("futures", &options, sample);
    let said = text(&output);
    if said.contains("none of the 40 futures") {
        assert_eq!(output.status.code(), Some(0), "{said}");
        return 0;
    }
    assert_eq!(output.status.code(), Some(1), "{said}");
    assert!(said.contains("it failed again step by step"), "{said}");
    let line = said.lines().find(|line| line.contains(" of 40 futures"));
    let (count, _) = line.unwrap().split_once(' ').unwrap();
    count.parse().unwrap()
}

#[test]
#[ignore = "needs /dev/kvm"]
fn a_bug_can_be_avoided_until_it_cannot() {
    let seed = hunt("philosophers", "5000", "deadlock");
    let run = dejavu("run", &["--seed", &seed], "philosophers");
    let said = String::from_utf8_lossy(&run.stderr).into_owned();
    let (_, end) = said.rsplit_once('(').unwrap();
    let steps: u32 = end.split_once(' ').unwrap().0.parse().unwrap();
    assert!(failing_futures("philosophers", &seed, 0) < 40);
    assert_eq!(failing_futures("philosophers", &seed, steps - 1), 40);
}

/// El número que va detrás de `before`.
fn number_after(said: &str, before: &str) -> u32 {
    let (_, rest) = said.split_once(before).unwrap();
    let digits = rest.split(|letter: char| !letter.is_ascii_digit()).next();
    digits.unwrap().parse().unwrap()
}

#[test]
#[ignore = "needs /dev/kvm"]
fn the_last_chance_is_followed_by_steps_without_one() {
    let seed = hunt("philosophers", "5000", "deadlock");
    let options = ["--seed", &seed, "--futures", "40"];
    let output = dejavu("last-chance", &options, "philosophers");
    let said = text(&output);
    assert_eq!(output.status.code(), Some(1), "{said}");
    assert!(said.contains("it ended well again step by step"), "{said}");
    let step = number_after(&said, "the last chance is step ");
    assert!(failing_futures("philosophers", &seed, step) < 40);
    assert_eq!(failing_futures("philosophers", &seed, step + 1), 40);

    let future = number_after(&said, "future ").to_string();
    let step = step.to_string();
    let options = ["--seed", &seed, "--at", &step, "--future", &future];
    let rescued = dejavu("run", &options, "philosophers");
    assert!(rescued.status.success(), "{}", text(&rescued));
}

#[test]
#[ignore = "needs /dev/kvm"]
fn a_seed_that_ends_well_needs_no_last_chance() {
    let output = dejavu("last-chance", &["--seed", "3"], "everything");
    assert_eq!(output.status.code(), Some(0));
    assert!(text(&output).contains("seed 3 does not make it fail"));
}

#[test]
#[ignore = "needs /dev/kvm"]
fn a_program_that_always_fails_never_had_a_chance() {
    let options = ["--seed", "0", "--futures", "20"];
    let output = dejavu("last-chance", &options, "no-such-sample");
    let said = text(&output);
    assert_eq!(output.status.code(), Some(1), "{said}");
    assert!(said.contains("not even from the start"), "{said}");
}

#[test]
#[ignore = "needs /dev/kvm"]
fn a_future_repeats_and_another_is_different() {
    let run = |future| {
        let options = ["--seed", "3", "--at", "300", "--future", future];
        let output = dejavu("run", &options, "everything");
        assert!(output.status.success());
        output
    };
    let [one, again, other] = ["5", "5", "6"].map(run);
    assert_eq!(one.stdout, again.stdout);
    assert_eq!(one.stderr, again.stderr);
    assert_ne!(one.stdout, other.stdout);
}

#[test]
#[ignore = "needs /dev/kvm"]
fn a_seed_that_ends_before_the_step_has_no_futures() {
    let output = dejavu("futures", &["--seed", "0", "--at", "100000"], "bank");
    assert_eq!(output.status.code(), Some(125));
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(said.contains("seed 0 ends before step 100000"), "{said}");
}

/// Lo que se cuenta entre una línea que contiene `start` y la siguiente en blanco.
fn paragraph(said: &str, start: &str) -> String {
    let lines = said.lines().skip_while(|line| !line.contains(start));
    let lines: Vec<_> = lines.take_while(|line| !line.is_empty()).collect();
    assert!(!lines.is_empty(), "no {start:?} in {said}");
    lines.join("\n")
}

/// Uno leyó el saldo y aún no lo ha escrito, y el otro ingresa entre medias.
#[test]
#[ignore = "needs /dev/kvm"]
fn a_lost_deposit_is_explained_with_its_lines() {
    let seed = hunt("bank", "3000", "exited with code 1");
    let options = ["--seed", &seed, "--futures", "100"];
    let output = dejavu("explain", &options, "bank");
    let said = text(&output);
    assert_eq!(output.status.code(), Some(1), "{said}");
    assert!(!said.contains("WARNING"), "{said}");
    let source = "crates/dj-samples/src/main.rs:";
    let store = "`balance.store(before + 1, Ordering::SeqCst);`";
    let before = paragraph(&said, "after step ");
    assert!(before.contains(source), "{said}");
    assert!(before.contains(store), "{said}");
    let doomed = paragraph(&said, "dooms it");
    assert!(doomed.contains(store), "{said}");
    paragraph(&said, "does this instead, and ends well");
}

#[test]
#[ignore = "needs /dev/kvm"]
fn a_deadlock_is_explained_with_who_waits_where() {
    let seed = hunt("philosophers", "5000", "deadlock");
    let options = ["--seed", &seed, "--futures", "40"];
    let output = dejavu("explain", &options, "philosophers");
    let said = text(&output);
    let ending = paragraph(&said, "in the end, deadlock");
    assert_eq!(ending.matches("waiting in futex").count(), 3, "{said}");
    let second = "`let mut right = forks[second].lock()`";
    assert_eq!(ending.matches(second).count(), 2, "{said}");
}

/// Seguir un turno instrucción a instrucción no puede cambiar dónde se corta.
#[test]
#[ignore = "needs /dev/kvm"]
fn looking_closely_changes_nothing() {
    let seed = hunt("early-timeout", "300", "exited with code 1");
    for step in ["0", "60", "80", "90", "150"] {
        let options = ["--seed", &seed, "--at", step, "--future", "0"];
        let output = dejavu("explain", &options, "early-timeout");
        let said = text(&output);
        assert_eq!(output.status.code(), Some(1), "step {step}: {said}");
        assert!(!said.contains("WARNING"), "step {step}: {said}");
    }
}

/// El mismo programa pasa también fuera de dejavu: lo que comprueba es lo que hace Linux.
#[test]
#[ignore = "needs /dev/kvm"]
fn every_kind_of_timer_works_and_repeats() {
    let program = compiled("timers");
    assert!(Command::new(&program).status().unwrap().success());
    for seed in 0..12 {
        let seed = seed.to_string();
        let output = dejavu_with("run", &["--seed", &seed], &[program.as_os_str()]);
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{}{errors}", text(&output));
        assert!(!errors.contains("refused"), "{errors}");
    }
    let output = dejavu_with("check", &["--seeds", "40"], &[program.as_os_str()]);
    assert!(output.status.success(), "{}", text(&output));
    assert_goes_on(&[program.as_os_str()], &[60, 350, 520, 800]);
}

/// La alarma suena entre mirar si ha sonado y ponerse a esperarla.
#[test]
#[ignore = "needs /dev/kvm"]
fn finds_an_alarm_that_rings_too_early() {
    let program = compiled("early_alarm");
    let output = dejavu_with("hunt", &["--seeds", "5000"], &[program.as_os_str()]);
    let said = text(&output);
    assert_eq!(output.status.code(), Some(1), "{said}");
    assert!(said.contains("makes it fail: deadlock"), "{said}");
    assert!(said.contains("it failed again step by step"), "{said}");
}

#[test]
#[ignore = "needs /dev/kvm"]
fn a_wait_with_a_long_lap_is_noticed() {
    let program = compiled("far_spin");
    let options = ["--seeds", "60", "--timeout", "20"];
    let output = dejavu_with("check", &options, &[program.as_os_str()]);
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{}{errors}", text(&output));
}

/// Seis cambios seguidos desde hilos distintos, primero en un hijo y después en el propio programa.
#[test]
#[ignore = "needs /dev/kvm"]
fn any_thread_can_replace_the_program() {
    let program = compiled("exec_thread");
    assert!(Command::new(&program).status().unwrap().success());
    let options = ["--seeds", "60", "--timeout", "20"];
    let output = dejavu_with("check", &options, &[program.as_os_str()]);
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{}{errors}", text(&output));
    let run = dejavu_with("run", &["--seed", "1"], &[program.as_os_str()]);
    assert!(run.status.success(), "{}", text(&run));
    assert_goes_on(&[program.as_os_str()], &[300, 900]);
}

#[test]
#[ignore = "needs /dev/kvm"]
fn nothing_measured_or_random_reaches_the_program() {
    let program = compiled("sealed");
    // Cada una en su propia máquina recién arrancada.
    let run = |seed| dejavu_with("run", &["--seed", seed], &[program.as_os_str()]);
    let [one, again, other] = ["1", "1", "2"].map(run);
    let said = text(&one);
    assert!(one.status.success(), "{said}");
    assert_eq!(said, text(&again));
    assert_eq!(one.stderr, again.stderr);
    assert!(said.contains("random instructions seen: 0"), "{said}");
    assert!(!said.contains("rdrand"), "{said}");
    assert!(said.contains("Cpus_allowed_list:\t0-3"), "{said}");
    let uuids = |said: &str| {
        let sections = said.split("random/uuid\n").skip(1);
        let found: Vec<_> = sections.map(|it| it[..36].to_owned()).collect();
        assert_eq!(found.len(), 2, "{said}");
        found
    };
    let (mine, others) = (uuids(&said), uuids(&text(&other)));
    assert_ne!(mine[0], mine[1]);
    assert_ne!(mine[0], others[0]);
    let output = dejavu_with("check", &["--seeds", "60"], &[program.as_os_str()]);
    assert!(output.status.success(), "{}", text(&output));
    assert_goes_on(&[program.as_os_str()], &[60, 150]);
}
