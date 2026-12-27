//! El sitio donde corre el programa: procesos, red, nombre y ficheros aparte, y siempre iguales.

use crate::proc_files;
use dj_core::{FileTimes, Settings, World};
use dj_sys::Doorbell;
use std::fs::{self, File, OpenOptions};
use std::io::{self, PipeReader, PipeWriter, Read, Seek, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

const HOSTNAME: &str = "dejavu";
/// Lo que da `/dev/urandom`. Es un fichero, así que se acaba.
const RANDOM_SIZE: usize = 256 << 10;
const NOT_FOUND: i32 = 127;
/// El nombre con el que se ejecuta el primer proceso.
pub const INIT: &str = "init";

/// El programa, parado justo antes de empezar.
pub struct Stage {
    pub program: i32,
    pub doorbell: Doorbell,
    /// Lo que escribe el programa, por las dos salidas y en su orden.
    pub output: File,
    pub gate: Gate,
}

/// Lo que retiene al programa hasta que alguien lo sigue.
pub struct Gate(PipeWriter);

impl Gate {
    pub fn open(mut self) -> io::Result<()> {
        self.0.write_all(b"1")
    }
}

/// Lo escrito hasta ahora. El programa puede seguir escribiendo después: siempre lo hace al final.
pub fn read_output(mut output: &File) -> io::Result<Vec<u8>> {
    let mut text = Vec::new();
    output.rewind()?;
    output.read_to_end(&mut text)?;
    Ok(text)
}

pub fn prepare(settings: &Settings, world: &mut World) -> io::Result<Stage> {
    let root = Path::new(&settings.root);
    dj_sys::set_kernel_clock(FileTimes::BEFORE)?;
    let doorbell = Doorbell::new()?;
    never_throttle_counters()?;
    dj_sys::forbid_cycle_counter()?;
    dj_sys::unshare()?;
    dj_sys::make_mounts_private()?;
    dj_sys::set_hostname(HOSTNAME)?;
    dj_sys::bring_loopback_up()?;
    dj_sys::acknowledge_at_once()?;
    // Junta trozos pequeños si el anterior sigue de camino, y eso también depende del momento.
    fs::write("/proc/sys/net/ipv4/tcp_autocorking", "0")?;
    furnish(root, world)?;
    start_init(root, settings)?;

    // Aparte de la raíz del programa, para que no lo encuentre.
    let output = OpenOptions::new()
        .read(true)
        .append(true)
        .create(true)
        .open("/run/dejavu-output")?;
    let (closed, gate) = io::pipe()?;
    let program = dj_sys::fork(|| {
        let error = start(settings, root, &doorbell, &output, closed);
        // Lo lee quien mire la salida del programa.
        let _ = (&output).write_all(
            format!("dejavu: cannot run {:?}: {error}\n", settings.arguments).as_bytes(),
        );
        NOT_FOUND
    })?;
    dj_sys::rejoin_own_processes()?;
    Ok(Stage {
        program,
        doorbell,
        output,
        gate: Gate(gate),
    })
}

/// Linux deja de contar durante un rato si un contador avisa demasiado, y dentro de una máquina virtual todos los
/// avisos le parecen lentos. Aquí perder la cuenta es perder la repetición.
fn never_throttle_counters() -> io::Result<()> {
    // En este orden: con el segundo a cero, ya no deja cambiar el primero.
    fs::write("/proc/sys/kernel/perf_event_max_sample_rate", "1000000000")?;
    fs::write("/proc/sys/kernel/perf_cpu_time_max_percent", "0")
}

/// Lo que un programa espera encontrar en cualquier Linux.
fn furnish(root: &Path, world: &mut World) -> io::Result<()> {
    for directory in ["dev/shm", "proc", "tmp", "root"] {
        fs::create_dir_all(root.join(directory))?;
    }
    for name in ["null", "zero", "full"] {
        let place = root.join("dev").join(name);
        File::create(&place)?;
        dj_sys::mount(&Path::new("/dev").join(name), &place, None)?;
    }
    dj_sys::mount(Path::new("tmpfs"), &root.join("dev/shm"), Some(c"tmpfs"))?;
    let mut noise = vec![0; RANDOM_SIZE];
    world.fill_random(&mut noise);
    fs::write(root.join("dev/urandom"), &noise)?;
    fs::write(root.join("dev/random"), &noise)
}

/// El primer proceso de un espacio de números es especial: no le llegan las señales que no espera y hereda a los
/// huérfanos. Ese papel lo hace este, y no el programa.
fn start_init(root: &Path, settings: &Settings) -> io::Result<()> {
    let (mut ready, done) = io::pipe()?;
    let own = std::env::current_exe()?;
    dj_sys::fork(|| {
        let prepared = || -> io::Result<Command> {
            mount_proc(&root.join("proc"), settings)?;
            dj_sys::prepare_to_be_traced()?;
            let mut command = Command::new(&own);
            command.arg0(INIT).env_clear().current_dir("/");
            command.stdin(Stdio::null()).stderr(Stdio::null());
            command.stdout(done.try_clone()?);
            Ok(command)
        };
        // Solo sigue aquí si no se pudo, y quien espera se entera porque nadie le escribe.
        let _ = prepared().map(|mut command| command.exec());
        1
    })?;
    drop(done);
    ready
        .read_exact(&mut [0])
        .map_err(|_| io::Error::other("mounting /proc for the program failed"))
}

/// Lo que hace el primer proceso. El programa lo ve en `/proc/1`, y siendo una copia del trazador enseñaría su memoria y
/// la orden que recibió, que no son siempre iguales. Por eso se ejecuta de nuevo, sin nada de eso.
pub fn be_init() -> io::Result<()> {
    fs::write("/proc/self/comm", INIT)?;
    let mut out = io::stdout();
    out.write_all(b"1")?;
    out.flush()?;
    loop {
        if dj_sys::wait(-1, true).is_err() {
            std::thread::sleep(Duration::from_secs(1));
        }
    }
}

fn mount_proc(proc: &Path, settings: &Settings) -> io::Result<()> {
    dj_sys::mount(Path::new("proc"), proc, Some(c"proc"))?;
    let source = Path::new("/run/dejavu-proc");
    fs::create_dir_all(source)?;
    let processor = proc_files::without_random_instructions(&fs::read_to_string("/proc/cpuinfo")?);
    let files = proc_files::fixed(settings.cpus, settings.date)
        .into_iter()
        .chain([("cpuinfo", processor)]);
    for (index, (name, text)) in files.enumerate() {
        let file = source.join(index.to_string());
        fs::write(&file, text)?;
        dj_sys::mount(&file, &proc.join(name), None)?;
    }
    Ok(())
}

/// Solo vuelve si no se pudo.
fn start(
    settings: &Settings,
    root: &Path,
    doorbell: &Doorbell,
    output: &File,
    mut closed: PipeReader,
) -> io::Error {
    let mut prepared = || -> io::Result<Command> {
        let (program, arguments) = settings
            .arguments
            .split_first()
            .ok_or(io::ErrorKind::InvalidInput)?;
        dj_sys::enter_root(root)?;
        doorbell.release()?;
        let mut command = Command::new(program);
        command
            .args(arguments)
            .env_clear()
            .envs(
                settings
                    .environment
                    .iter()
                    .map(|(name, value)| (name, value)),
            )
            .current_dir(&settings.directory)
            .stdin(Stdio::null())
            .stdout(output.try_clone()?)
            .stderr(output.try_clone()?);
        // Cuando se abre es que ya lo están siguiendo.
        closed.read_exact(&mut [0])?;
        dj_sys::prepare_to_be_traced()?;
        Ok(command)
    };
    match prepared() {
        Ok(mut command) => command.exec(),
        Err(error) => error,
    }
}
