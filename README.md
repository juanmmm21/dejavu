# dejavu

**Runs a Linux program so that everything chance decides in it comes from a seed: which thread runs, what time it is and every random number. It hunts for the seed that breaks your tests, and from then on they break the same way every time.**

Some bugs show up once in a thousand runs and vanish when you look for them. dejavu does not need the program to be changed or recompiled.

```console
$ dejavu hunt --seeds 5000 -- ./bank
dejavu: 38 seeds in 0.2 s (158 per second)
balance: 20, expected 40
seed 6 makes it fail: exited with code 1
replayed, and it failed again step by step

$ dejavu run --seed 6 -- ./bank
balance: 20, expected 40
dejavu: seed 6: exited with code 1 (262 steps, 3 threads, fingerprint 2f9b0cb043473575)
```

`bank` is one of the samples in this repository: two threads deposit money without a lock. Run normally on the same computer, it failed 3 times in 5,000, and never when asked to. With seed 6 it always does.

---

## What it does

- **`dejavu hunt`** tries seeds, several machines at a time, until one makes the program fail: a bad exit code, a signal, a deadlock or a run that never ends. Before giving you a seed, it replays it.
- **`dejavu run --seed N`** repeats that run. With `--log`, it prints every system call, thread switch and signal, in order.
- **`dejavu futures --seed N --at STEP`** freezes that run after some steps and goes on from there many times, each with a different future. It counts how many fail, so you can see whether the bug could still be avoided at that point.
- **`dejavu last-chance --seed N`** finds the last step of a failing run from which some future still ends well. Whatever the seed did next is what doomed it.
- **`dejavu explain --seed N`** tells that step in words: where every thread was, which lines of your code the doomed run went through next, and what a future that ends well does instead.
- **`dejavu check`** runs each seed twice and compares every step. If they differ, it says where, and `--context N` shows the steps before. With `--at STEP`, the second run is frozen halfway, after that many steps, and goes on in a clone of the machine: it has to end exactly like the one that never stopped.

```console
$ dejavu futures --seed 6 --at 240 -- ./bank
dejavu: 1000 futures in 3.2 s (308 per second)
balance: 20, expected 40
58 of 1000 futures from step 240 of seed 6 fail
  58: exited with code 1
future 6 makes it fail: exited with code 1
replayed with --seed 6 --at 240 --future 6, and it failed again step by step
```

`dejavu run` takes the same three numbers to repeat one of those futures. To find the step where the money is lost for good:

```console
$ dejavu last-chance --seed 6 -- ./bank
seed 6 makes it fail: exited with code 1 (262 steps)
dejavu: step 0: future 0 ends well
dejavu: step 131: future 0 ends well
...
dejavu: step 242: future 1 ends well
...
dejavu: 13 steps looked at in 25.2 s
the last chance is step 242: from there, future 1 ends well
from step 243 on, none was found: 1000 futures tried from each step looked at
replayed with --seed 6 --at 242 --future 1, and it ended well again step by step
```

It searches by halves, so long runs need few steps, and then looks further ahead in case it gave one up too soon. Steps with a way out are settled by the first future that ends well; `--futures` sets how many have to fail to give one up.

`dejavu explain` does the same search, or takes its result, and shows how the threads crossed:

```console
$ dejavu explain --seed 6 --at 242 --future 1 -- ./bank
seed 6 makes it fail: exited with code 1 (262 steps)

after step 242:
  ...
  thread 1: stopped since step 242
      at src/main.rs:44  `balance.store(before + 1, Ordering::SeqCst);`
  ...

then seed 6 does this, and its first step is the one that dooms it:
  step 243: thread 2 runs
      src/main.rs:41  `scope.spawn(|| {`
      src/main.rs:42  `for _ in 0..DEPOSITS {`, 21 times
      src/main.rs:43  `let before = balance.load(Ordering::SeqCst);`, 20 times
      src/main.rs:44  `balance.store(before + 1, Ordering::SeqCst);`, 20 times
  ...
```

Thread 1 had read the balance and was about to write it. Thread 2 made its 20 deposits in between, and then thread 1 wrote over them. The full output goes on with the next steps and with the future that ends well. If the run ends in a deadlock, it also says where each thread waits.

It works with ordinary binaries, such as the test executables that `cargo test --no-run` leaves behind. The program and its libraries are copied into the machine; anything else it needs, like data files or other programs, is added with `--with PATH`. If the program looks for another one that is missing, dejavu names it.

## How it works

1. **One frozen machine, one clone per seed.** [mitosis](https://github.com/juanmmm21/mitosis) boots a small Linux machine, the program is copied into it and the machine is frozen. Each seed runs in a clone that is ready in about 4 ms, so no run sees what another left behind.
2. **One thread at a time.** Inside the machine, a tracer follows the program with `ptrace` and lets a single thread run. The seed decides which one goes next. Locks are handled by the tracer itself, so the seed also decides who gets them.
3. **Cuts in the middle of a computation.** Races often happen between two plain instructions. The tracer counts conditional branches with the processor's own counter, stops shortly before the chosen point and walks the rest one instruction at a time, so a thread always loses the CPU at exactly the same place. A small kernel patch does that walk without leaving the kernel.
4. **Nothing from outside.** File dates, ports chosen by the system, process start times, memory figures in `/proc`, the internal numbers of pipes and sockets and the timers of the local network would change on every run, so they come from the seed or are fixed. The random number instructions of the processor, `RDRAND` and `RDSEED`, are hidden: `CPUID` says they do not exist, and programs ask the system instead.
5. **Freezing halfway.** The whole machine can also be frozen at any step of a run, with the program, its files and its connections as they were. The tracer lives in a process of its own, so it wakes up in each clone and carries on. It can keep following the same seed, or take a new one for everything still to be decided: that is a future.
6. **A clock that belongs to the seed.** Time moves with the work done and jumps ahead when every thread is asleep: a one-minute sleep costs nothing. Timers (`timerfd`, `setitimer`, `alarm`, `timer_create`) follow the same clock, and their signals arrive between two turns, even in the middle of a computation. Some seeds make a timeout expire early, but never by more than a loaded computer could, and the total is limited too: the more time a run has skipped for the work it has done, the rarer it gets.
7. **From addresses to lines.** To explain a run, the tracer copies the registers and part of the stack of each thread, and follows the first turns one instruction at a time without moving where they are cut. Outside, the unwind tables and debug information of the program turn that into lines. The program needs no changes, only the debug information of a normal development build.
8. **Seeds with character.** Some switch threads at every chance and others let one run for a long time; half of them use priorities. Different bugs need different schedules.

## Measured

On a Ryzen 7 7700X with Linux 7.0 and 16 machines at a time, December 2026:

| Sample | Bug | Seeds that hit it |
| :--- | :--- | ---: |
| `bank` | Read and write without a lock | 21 of 5,000 |
| `lost-wakeup` | A notification sent before anyone waits for it | 4 of 5,000 |
| `philosophers` | Two locks taken in opposite order | 7 of 2,000 |

These small programs run at 250 to 290 seeds per second, and futures from a frozen step at a similar rate. Larger ones are slower than outside: around 20 to 30 times in most of the test suites measured, and up to 180 in the worst.

In the tests of two real projects it has found four bugs so far: a file lock that stayed held because a process being launched at that moment inherited it, a command that removes every lock and missed one that was being renewed, a change that did not always reach the other side of a synchronization, and a test that depended on the date of `/tmp`. Knowing where to look, three of them were then seen without dejavu too. The log of the failing run shows each one step by step.

`explain` was tried on the first of them, a run of 6,172 steps. In 142 seconds, with 60 futures per step, it showed the thread that asks for the lock and is refused, and the line of another file where a process was being launched at that moment. In the future that ends well, that process gets to its `execve` first and the lock is free.

## Limits

- It finds bugs of **order, time and randomness**. Threads never run truly at the same time, so a bug that only exists because two processors see memory in a different order will not appear.
- Some system calls are refused, and dejavu says which: `io_uring`, timers that count processor time and a few more.
- A program that runs `RDRAND` without asking `CPUID` first still gets real random numbers. dejavu cannot see it, but `dejavu check` shows that its runs differ.
- The network inside is only the loopback.
- Ryzen processors sometimes count too many branches in code full of atomic instructions. dejavu detects when that could have happened and repeats the run until two agree.
- The share of futures that fail is not the chance of failing on a normal computer: dejavu looks for extreme schedules on purpose.
- The step given by `last-chance` does have a way out, because dejavu shows it. That there is none later is what the futures it tried say, not a proof.
- `explain` shows what each thread did, not whose fault it is. It follows up to 20,000 instructions of each turn, and says so when there were more.
- Seeds and futures are only good for the same version of dejavu, of the program and of its libraries.

---

## Getting started

You need:

- An x86_64 Linux computer with read and write access to `/dev/kvm`, and a processor whose branch counter works inside virtual machines. It has only been tested on AMD.
- A systemd user session.
- Rust 1.95 or newer, git, curl, `patch`, `mkfs.ext4` and Docker, which is only used to build the kernel.

```bash
git clone https://github.com/juanmmm21/dejavu.git && cd dejavu
rustup target add x86_64-unknown-linux-musl
scripts/install.sh
```

The first time it builds the kernel. It installs the program in `~/.local/bin` and its files in `~/.local/share/dejavu`, without root.

To hunt in the tests of a Rust project:

```bash
cargo test --no-run                      # prints the path of each test executable
dejavu check --seeds 5 -- target/debug/deps/my_tests-0123456789abcdef
dejavu hunt --seeds 5000 -- target/debug/deps/my_tests-0123456789abcdef
```

Useful options: `--with PATH` copies a file or directory, `-e NAME=value` sets a variable, `--date YYYY-MM-DD` sets the day on which the program starts, `--cpus` changes how many processors the program believes it has, `--memory` sets the memory of each machine and `--jobs` how many run at once.

The clock starts on 1 January 2026 unless `--date` says otherwise. Give it a later day if the program takes for granted that some date has already passed: a test with data from last month fails with every seed if its clock is behind. The day does not change what a seed decides.

### Programs in Python

The interpreter is one more program: give dejavu its library and your code with `--with`. The global interpreter lock does not save a program like this one, where two threads add 20 each to the same total, reading it and writing it back:

```console
$ dejavu hunt --with /usr/lib/python3.14 --with race.py -- /usr/bin/python3 race.py
...
AssertionError: 20
seed 661 makes it fail: exited with code 1
replayed, and it failed again step by step
```

It was the only one of 676 seeds that failed, and 5,000 normal runs did not fail once. To hunt in a test suite, run `python3 -m pytest` the same way. Starting the interpreter takes thousands of steps that are always alike, so with short tests it pays to freeze the machine after them and try futures instead of seeds: `dejavu futures --seed 0 --at 7000`.

### Long hunts

To go on hunting for a while, `--limit SECONDS` tries as many seeds as fit in that time and skips the ones that are too slow.

`hunt`, `futures`, `last-chance` and `explain` exit with 0 if nothing failed, 1 if something did and 125 if dejavu itself could not do its work.

### Patrols

`scripts/install.sh` also installs `dejavu-patrol`, which goes through all the tests of a Rust project for a few minutes. It needs `jq`.

```console
$ dejavu-patrol ~/projects/notes 10
patrol of notes (54d11ff): 11 test programs, 10 min
ok       store.lib.store: 57 seeds from 162
FAILED   notes.lib.notes with seed 122
...
repeat it with: dejavu run --seed 122 ...
```

It builds the tests in its own directory and remembers the last seed of each one, so every patrol tries new ones. The clock starts on the day of the last commit. A test program that is too slow to run whole is split, and its tests go one by one from then on. A test that fails with every seed is not reported as a bug, because the machine probably lacks something it needs. It exits with 1 only for failures that repeat, which makes it easy to run from a timer.

## Repository layout

| Path | What it holds |
| :--- | :--- |
| `crates/dj-core` | What the seed decides: turns, clock, random numbers and fingerprint |
| `crates/dj-sys` | `ptrace`, counters and process memory; the only crate with `unsafe` |
| `crates/dj-tracer` | The tracer that runs inside the machine |
| `crates/dejavu` | The command line and the machines |
| `crates/dj-samples` | Small programs with bugs on purpose |
| `guest` | What is added to the kernel of the machine |
| `docs/decisions` | Why it is built this way (in Spanish) |

## Tests

```bash
cargo test --workspace     # without machines
scripts/kvm-test.sh        # hunts and replays the samples on real machines
```

## License

[MIT](LICENSE)
