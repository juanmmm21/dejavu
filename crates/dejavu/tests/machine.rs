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

/// Cada clon se pone en hora al nacer, y esa hora no puede acabar en las fechas de los ficheros. Con una llamada al
/// sistema de por medio no se notaría, así que escribe sin hacer ninguna.
#[test]
#[ignore = "needs /dev/kvm"]
fn files_written_through_memory_keep_the_clock_of_the_program() {
    let source = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/mapped.c");
    let program = Path::new(env!("CARGO_TARGET_TMPDIR")).join("mapped");
    let built = Command::new("cc")
        .arg("-o")
        .args([program.as_path(), Path::new(source)])
        .status();
    assert!(built.unwrap().success());
    assert_goes_on(&[program.as_os_str()], &[100, 120, 140]);
}

#[test]
#[ignore = "needs /dev/kvm"]
fn a_run_that_ends_before_the_step_is_said() {
    let output = dejavu("check", &["--at", "100000"], "bank");
    assert!(output.status.success());
    assert!(text(&output).contains("1 of them ended before that step"));
}
