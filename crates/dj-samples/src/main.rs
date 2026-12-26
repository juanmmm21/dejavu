//! Programas pequeños, cada uno con un fallo de los que salen una vez de cada muchas. Los usan las pruebas y
//! sirven para enseñar dejavu.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::process::{Command, ExitCode};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

fn main() -> ExitCode {
    let name = std::env::args().nth(1).unwrap_or_default();
    match name.as_str() {
        "bank" => bank(),
        "philosophers" => philosophers(),
        "lost-wakeup" => lost_wakeup(),
        "early-timeout" => early_timeout(),
        "everything" => everything(),
        "spin" => spin(),
        "silent-spin" => silent_spin(),
        "grind" => grind(),
        "outsider" => outsider(),
        "forever" => forever(),
        _ => {
            eprintln!(
                "usage: dj-samples bank|philosophers|lost-wakeup|early-timeout|everything|spin|silent-spin|grind|outsider|forever"
            );
            ExitCode::from(2)
        }
    }
}

/// Leer el saldo y escribirlo después no es una sola operación: dos ingresos a la vez pueden perder uno.
fn bank() -> ExitCode {
    const DEPOSITS: u64 = 20;
    let balance = AtomicU64::new(0);
    thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                for _ in 0..DEPOSITS {
                    let before = balance.load(Ordering::SeqCst);
                    balance.store(before + 1, Ordering::SeqCst);
                }
            });
        }
    });
    let total = balance.into_inner();
    println!("balance: {total}, expected {}", 2 * DEPOSITS);
    ExitCode::from(u8::from(total != 2 * DEPOSITS))
}

/// Cada uno coge un tenedor y luego el otro, en distinto orden.
fn philosophers() -> ExitCode {
    let forks = [Mutex::new(0_u32), Mutex::new(0_u32)];
    thread::scope(|scope| {
        for (first, second) in [(0, 1), (1, 0)] {
            let forks = &forks;
            scope.spawn(move || {
                let mut left = forks[first]
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                let mut right = forks[second]
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                *left += 1;
                *right += 1;
            });
        }
    });
    println!("everyone ate");
    ExitCode::SUCCESS
}

/// Mira si está listo antes de coger el cerrojo: si el aviso llega entre medias, nadie lo oye.
fn lost_wakeup() -> ExitCode {
    let ready = AtomicBool::new(false);
    let (lock, bell) = (Mutex::new(()), Condvar::new());
    thread::scope(|scope| {
        scope.spawn(|| {
            ready.store(true, Ordering::SeqCst);
            bell.notify_one();
        });
        if !ready.load(Ordering::SeqCst) {
            let guard = lock.lock().unwrap_or_else(|error| error.into_inner());
            drop(bell.wait(guard));
        }
    });
    println!("woke up");
    ExitCode::SUCCESS
}

/// Da por hecho que en 50 ms hay respuesta de sobra.
fn early_timeout() -> ExitCode {
    let (sender, receiver) = mpsc::channel();
    let worker = thread::spawn(move || {
        let sum: u64 = (0..1000).sum();
        // Si nadie espera ya, la respuesta sobra.
        let _ = sender.send(sum);
    });
    let answer = receiver.recv_timeout(Duration::from_millis(50));
    let _ = worker.join();
    match answer {
        Ok(sum) => {
            println!("sum: {sum}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            println!("no answer: {error}");
            ExitCode::FAILURE
        }
    }
}

/// Todo lo que cambia de una ejecución a otra en un ordenador corriente, a la vista.
fn everything() -> ExitCode {
    println!("time: {:?}", SystemTime::now());
    println!("process: {}", std::process::id());
    println!("address: {:p}", &*Box::new(1));
    let names: HashMap<_, _> = (0..8).map(|number| (number, number)).collect();
    println!("map: {:?}", names.keys().collect::<Vec<_>>());
    match file_dates() {
        Ok(text) => println!("files: {text}"),
        Err(error) => println!("files failed: {error}"),
    }
    for file in [
        "self/stat",
        "uptime",
        "meminfo",
        "sys/kernel/random/boot_id",
    ] {
        match std::fs::read_to_string(format!("/proc/{file}")) {
            Ok(text) => println!("{file}: {}", text.trim_end()),
            Err(error) => println!("{file} failed: {error}"),
        }
    }
    let start = Instant::now();
    let order = Mutex::new(Vec::new());
    thread::scope(|scope| {
        for id in 0..6_u64 {
            let order = &order;
            scope.spawn(move || {
                let mut value = id;
                for _ in 0..40_000 {
                    value = value.wrapping_mul(6_364_136_223_846_793_005) ^ (value >> 7);
                    if value.is_multiple_of(1999) {
                        order
                            .lock()
                            .unwrap_or_else(|error| error.into_inner())
                            .push(id);
                    }
                }
                thread::sleep(Duration::from_millis(value % 7));
                order
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .push(100 + id);
            });
        }
    });
    println!("order: {:?}", order.into_inner());
    match children_and_sockets() {
        Ok(text) => println!("outside: {text}"),
        Err(error) => println!("outside failed: {error}"),
    }
    match pipe_number() {
        Ok(number) => println!("pipe: {number}"),
        Err(error) => println!("pipe failed: {error}"),
    }
    println!("took: {:?}", start.elapsed());
    ExitCode::SUCCESS
}

fn file_dates() -> std::io::Result<String> {
    let own = std::fs::metadata(std::env::current_exe()?)?.modified()?;
    let path = std::env::temp_dir().join(format!("dejavu-{}", std::process::id()));
    let before = SystemTime::now();
    std::fs::write(&path, "new")?;
    let new = std::fs::metadata(&path)?;
    let chosen = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    std::fs::File::options()
        .write(true)
        .open(&path)?
        .set_modified(chosen)?;
    let kept = std::fs::metadata(&path)?.modified()? == chosen;
    std::fs::remove_file(&path)?;
    let modified = new.modified()?;
    let fits = before <= modified && modified <= SystemTime::now();
    Ok(format!(
        "{own:?} {modified:?} {:?} fits: {fits}, kept: {kept}",
        new.created()?
    ))
}

/// El kernel los reparte de una cuenta que lleva para toda la máquina.
fn pipe_number() -> std::io::Result<u64> {
    let (reader, _writer) = std::io::pipe()?;
    let file = std::fs::File::from(std::os::fd::OwnedFd::from(reader));
    Ok(std::os::unix::fs::MetadataExt::ino(&file.metadata()?))
}

fn children_and_sockets() -> std::io::Result<String> {
    let listener = TcpListener::bind(("127.0.0.1", 4000))?;
    let server = thread::spawn(move || -> std::io::Result<()> {
        for _ in 0..3 {
            let (mut stream, _) = listener.accept()?;
            let mut text = [0; 5];
            stream.read_exact(&mut text)?;
            text.reverse();
            stream.write_all(&text)?;
        }
        Ok(())
    });
    let mut answers = Vec::new();
    for word in ["hello", "world", "again"] {
        let mut stream = TcpStream::connect(("127.0.0.1", 4000))?;
        stream.write_all(word.as_bytes())?;
        let mut answer = String::new();
        stream.read_to_string(&mut answer)?;
        answers.push(answer);
    }
    server
        .join()
        .map_err(|_| std::io::Error::other("the server panicked"))??;
    let ports = chosen_ports()?;
    let mut quiet = UnansweredSocket::open()?;
    let waited = quiet.wait();
    let own = std::env::current_exe()?;
    // Matar a uno no puede afectar al otro.
    let mut survivor = Command::new(&own).arg("spin").spawn()?;
    let mut victim = Command::new(&own).arg("forever").spawn()?;
    victim.kill()?;
    let killed = victim.wait()?;
    survivor.wait()?;
    let child = Command::new(own).arg("bank").output()?;
    Ok(format!(
        "{answers:?} ports {ports:?} {waited:?} {killed} {}",
        String::from_utf8_lossy(&child.stdout).trim()
    ))
}

/// Los que elige el sistema: al escuchar, al conectarse y al enviar sin más.
fn chosen_ports() -> std::io::Result<[u16; 4]> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let stream = TcpStream::connect(listener.local_addr()?)?;
    let [one, other] = [
        UdpSocket::bind(("127.0.0.1", 0))?,
        UdpSocket::bind(("127.0.0.1", 0))?,
    ];
    one.send_to(b"hello", other.local_addr()?)?;
    Ok([
        listener.local_addr()?.port(),
        stream.local_addr()?.port(),
        one.local_addr()?.port(),
        other.local_addr()?.port(),
    ])
}

/// Un socket al que nadie escribe, con un tope puesto en él y no en la llamada.
struct UnansweredSocket {
    ours: std::os::unix::net::UnixStream,
    _theirs: std::os::unix::net::UnixStream,
}

impl UnansweredSocket {
    fn open() -> std::io::Result<Self> {
        let (ours, theirs) = std::os::unix::net::UnixStream::pair()?;
        ours.set_read_timeout(Some(Duration::from_secs(30)))?;
        Ok(Self {
            ours,
            _theirs: theirs,
        })
    }

    fn wait(&mut self) -> Option<std::io::ErrorKind> {
        self.ours.read(&mut [0; 1]).err().map(|error| error.kind())
    }
}

/// Necesita un programa que no viene en la máquina.
fn outsider() -> ExitCode {
    match Command::new("sh").args(["-c", "sleep 1"]).status() {
        Ok(status) if status.success() => ExitCode::SUCCESS,
        _ => ExitCode::FAILURE,
    }
}

/// Como `spin`, pero sin avisar a la CPU de que solo espera.
fn silent_spin() -> ExitCode {
    let ready = Arc::new(AtomicBool::new(false));
    let theirs = Arc::clone(&ready);
    let other = thread::spawn(move || theirs.store(true, Ordering::SeqCst));
    while !ready.load(Ordering::SeqCst) {}
    let _ = other.join();
    println!("seen");
    ExitCode::SUCCESS
}

/// Cálculo largo lleno de instrucciones de bloqueo, que es donde los Ryzen cuentan saltos de más.
fn grind() -> ExitCode {
    let shared = AtomicU64::new(0);
    thread::scope(|scope| {
        for id in 0..3_u64 {
            let shared = &shared;
            scope.spawn(move || {
                for number in 0..3_000_000_u64 {
                    let mixed = (number ^ id).wrapping_mul(0x9e37_79b9_7f4a_7c15);
                    if mixed >> 63 == 1 {
                        shared.fetch_add(mixed >> 40, Ordering::SeqCst);
                    }
                }
            });
        }
    });
    println!("total: {}", shared.into_inner());
    ExitCode::SUCCESS
}

/// Espera dando vueltas, sin llamar nunca al sistema.
fn spin() -> ExitCode {
    let ready = Arc::new(AtomicBool::new(false));
    let theirs = Arc::clone(&ready);
    let other = thread::spawn(move || theirs.store(true, Ordering::SeqCst));
    while !ready.load(Ordering::SeqCst) {
        std::hint::spin_loop();
    }
    let _ = other.join();
    println!("seen");
    ExitCode::SUCCESS
}

fn forever() -> ExitCode {
    loop {
        thread::yield_now();
    }
}
