//! Una máquina congelada con el programa dentro, de la que sale un clon por ejecución.

use crate::pack::{self, PackError};
use dj_core::{FLUSH, Report, Settings};
use mitosis::{Boot, Limits, Running, Supervisor};
use mt_protocol::{Client, ClientError, Command, ExitStatus, Output};
use mt_vm::Template;
use std::fs::File;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

const COMMAND_LINE: &str = "console=ttyS0 reboot=k panic=-1 quiet nokaslr vdso=0";
const TRACER: &str = "/dejavu/tracer";
const ROOT: &str = "/dejavu/root";
/// Lo que se espera a que una máquina que ha cortado diga por qué.
const LAST_WORDS: Duration = Duration::from_secs(1);
const CLOSING: Duration = Duration::from_millis(5);
const CLOSING_TRIES: usize = 100;
const PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
/// Lo que se deja sin contar antes de cada corte, de menos a más: se sube cuando la CPU se pasa de largo.
const MARGINS: [u64; 4] = [64, 192, 1024, 6144];
const MAX_REPEATS: usize = 8;
const MAX_OUTPUT: usize = 64 << 20;

#[derive(Debug, thiserror::Error)]
pub enum LabError {
    #[error("cannot find {0}: prepare the machine with scripts/install.sh, or point --data to it")]
    Missing(PathBuf),
    #[error(transparent)]
    Pack(#[from] PackError),
    #[error("{path}: {source}")]
    File { path: PathBuf, source: io::Error },
    #[error("no program to run")]
    NoProgram,
    #[error(transparent)]
    Machine(#[from] mitosis::Error),
    #[error("talking to the machine: {0}")]
    Client(#[from] ClientError),
    #[error("seed {0} did not finish in time")]
    TooSlow(u64),
    #[error("seed {0} never ran the same way twice")]
    Unsettled(u64),
    #[error("seed {seed}: the tracer failed: {reason}")]
    Tracer { seed: u64, reason: String },
    #[error("cannot prepare the machine: {0}")]
    Preparation(String),
    #[error("one of the threads that try seeds failed")]
    Worker,
}

type Result<T> = std::result::Result<T, LabError>;

/// Los ficheros con los que se hace una máquina.
#[derive(Debug)]
pub struct Parts {
    kernel: PathBuf,
    init: PathBuf,
    tracer: PathBuf,
    disk: PathBuf,
}

impl Parts {
    pub fn find(directory: Option<&Path>) -> Result<Self> {
        let directory = directory.map_or_else(default_directory, Path::to_owned);
        let part = |name| {
            let path = directory.join(name);
            if path.is_file() {
                Ok(path)
            } else {
                Err(LabError::Missing(path))
            }
        };
        Ok(Self {
            kernel: part("vmlinux")?,
            init: part("init")?,
            tracer: part("tracer")?,
            disk: part("disk.ext4")?,
        })
    }
}

fn default_directory() -> PathBuf {
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    let home = || PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share");
    data.unwrap_or_else(home).join("dejavu")
}

#[derive(Clone, Copy, Debug)]
pub struct Plan<'a> {
    pub memory: u64,
    /// Máquinas a la vez, aparte de la congelada.
    pub jobs: usize,
    pub cpus: u32,
    pub max_steps: u64,
    pub timeout: Duration,
    pub files: &'a [PathBuf],
    pub environment: &'a [(String, String)],
    pub program: &'a [String],
}

#[derive(Debug)]
pub struct Trial {
    pub report: Report,
    pub output: Vec<u8>,
}

impl Trial {
    fn is_certain(&self) -> bool {
        self.report.doubtful == 0
    }
}

#[derive(Debug)]
pub struct Lab {
    supervisor: Supervisor,
    template: Template,
    timeout: Duration,
    settings: Settings,
}

impl Lab {
    pub fn prepare(parts: &Parts, plan: &Plan<'_>) -> Result<Self> {
        let (name, arguments) = plan.program.split_first().ok_or(LabError::NoProgram)?;
        let program = pack::find(name)?;
        let files = pack::files(&program, plan.files)?;
        let here = std::env::current_dir().map_err(|source| LabError::File {
            path: PathBuf::from("."),
            source,
        })?;
        let settings = Settings {
            seed: 0,
            max_steps: plan.max_steps,
            cpus: plan.cpus,
            log: false,
            margin: 0,
            root: ROOT.to_owned(),
            directory: pack::text(&here)?,
            arguments: [pack::text(&program)?]
                .into_iter()
                .chain(arguments.iter().cloned())
                .collect(),
            environment: [("PATH", PATH), ("HOME", "/root"), ("LANG", "C.UTF-8")]
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .into_iter()
                .chain(plan.environment.iter().cloned())
                .collect(),
        };

        let limits = Limits {
            // mitosis guarda para cada clon lo que puede escribir él y lo que hace crecer a la congelada, más lo que
            // gasta su proceso. Si en el ordenador no hay tanto libre, avisa aparte.
            memory: (2 * plan.memory + (128 << 20)) * (plan.jobs as u64 + 1),
            room: plan.memory,
            cpus: plan.jobs as u32 + 1,
        };
        let scratch = PathBuf::from("/var/tmp");
        let supervisor = Supervisor::new(scratch, Some(limits))?;
        let machine = supervisor.boot(Boot {
            kernel: &parts.kernel,
            init: &parts.init,
            disk: &parts.disk,
            memory: plan.memory,
            cpus: 1,
            command_line: COMMAND_LINE,
            verbose: false,
        })?;
        copy(&machine, &parts.tracer, TRACER)?;
        // La máquina contesta que ha copiado un fichero un instante antes de cerrarlo, y hasta entonces no se ejecuta.
        let mut result = set_clock(&machine);
        for _ in 0..CLOSING_TRIES {
            if !matches!(result, Err(LabError::Client(ClientError::Refused(_)))) {
                break;
            }
            std::thread::sleep(CLOSING);
            result = set_clock(&machine);
        }
        result?;
        for path in &files {
            copy(&machine, path, &format!("{ROOT}{}", pack::text(path)?))?;
        }
        // La carpeta de trabajo tiene que existir aunque no se copie nada en ella.
        let marker = format!("{ROOT}{}/.dejavu", settings.directory.trim_end_matches('/'));
        machine_client(&machine)?.write_file(marker.as_bytes(), None, io::empty())?;
        flush(&machine)?;
        let template = machine.freeze()?;
        Ok(Self {
            supervisor,
            template,
            timeout: plan.timeout,
            settings,
        })
    }

    /// Lo que hace el programa con esa semilla. Si la CPU pudo equivocarse contando, repite hasta que dos
    /// ejecuciones coinciden: dos errores iguales no se dan.
    pub fn run(&self, seed: u64, log: bool) -> Result<Trial> {
        self.settle(seed, log, self.try_once(seed, log)?)
    }

    /// Como `run`, con una ejecución ya hecha de esa semilla.
    pub fn settle(&self, seed: u64, log: bool, first: Trial) -> Result<Trial> {
        if first.is_certain() {
            return Ok(first);
        }
        let mut seen = vec![first.report.fingerprint];
        for _ in 0..MAX_REPEATS {
            let next = self.try_once(seed, log)?;
            if next.is_certain() || seen.contains(&next.report.fingerprint) {
                return Ok(next);
            }
            seen.push(next.report.fingerprint);
        }
        Err(LabError::Unsettled(seed))
    }

    /// Una sola ejecución, que puede no ser la que toca si sale dudosa. Si un corte se pasó de largo se sabe
    /// seguro, y se repite con más margen.
    pub fn try_once(&self, seed: u64, log: bool) -> Result<Trial> {
        for margin in MARGINS {
            let trial = self.attempt(seed, log, margin)?;
            if trial.report.missed == 0 {
                return Ok(trial);
            }
        }
        Err(LabError::Unsettled(seed))
    }

    fn attempt(&self, seed: u64, log: bool, margin: u64) -> Result<Trial> {
        let settings = Settings {
            seed,
            log,
            margin,
            ..self.settings.clone()
        };
        let failed = |reason: String| LabError::Tracer { seed, reason };
        let argument = serde_json::to_vec(&settings).map_err(|error| failed(error.to_string()))?;
        let machine = self.supervisor.clone_of(&self.template)?;
        let stream = machine.connect()?;
        // Es un tope por espera, y el trazador no escribe nada hasta el final: vale para el total.
        stream
            .set_read_timeout(Some(self.timeout))
            .map_err(|error| failed(error.to_string()))?;
        let command = Command {
            arguments: vec![TRACER.into(), argument],
            ..Command::default()
        };
        let (mut output, mut report) = (Vec::new(), Vec::new());
        let result = Client::new(stream).run(command, None, |chunk| {
            let (whole, part) = match chunk {
                Output::Stdout(part) => (&mut output, part),
                Output::Stderr(part) => (&mut report, part),
            };
            if whole.len() + part.len() > MAX_OUTPUT {
                return Err(io::Error::other("the program wrote too much"));
            }
            whole.extend_from_slice(part);
            Ok(())
        });
        let status = result.map_err(|error| match error {
            ClientError::Protocol(mt_protocol::ProtocolError::Io(error))
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                LabError::TooSlow(seed)
            }
            ClientError::Closed | ClientError::Protocol(_) => {
                machine.wait_for_end(Some(LAST_WORDS)).into()
            }
            error => error.into(),
        })?;
        if status != ExitStatus::Code(0) {
            return Err(failed(String::from_utf8_lossy(&report).trim().to_owned()));
        }
        let report = serde_json::from_slice(&report).map_err(|error| failed(error.to_string()))?;
        Ok(Trial { report, output })
    }
}

fn machine_client(machine: &Running) -> Result<Client> {
    Ok(Client::new(machine.connect()?))
}

/// Lo que se copie después llevará la misma fecha en todas las máquinas.
fn set_clock(machine: &Running) -> Result<()> {
    prepare_with(machine, vec![TRACER.into()])
}

/// Si no, cada clon se pondría a escribir por su cuenta lo que se copió en la congelada, y con unas decenas de MB
/// eso tarda más que el programa.
fn flush(machine: &Running) -> Result<()> {
    prepare_with(machine, vec![TRACER.into(), FLUSH.into()])
}

fn prepare_with(machine: &Running, arguments: Vec<Vec<u8>>) -> Result<()> {
    let command = Command {
        arguments,
        ..Command::default()
    };
    let mut said = Vec::new();
    let status = machine_client(machine)?.run(command, None, |chunk| {
        let (Output::Stdout(part) | Output::Stderr(part)) = chunk;
        said.extend_from_slice(part);
        Ok(())
    })?;
    if status == ExitStatus::Code(0) {
        return Ok(());
    }
    Err(LabError::Preparation(
        String::from_utf8_lossy(&said).trim().to_owned(),
    ))
}

fn copy(machine: &Running, from: &Path, to: &str) -> Result<()> {
    let open = || -> io::Result<(File, u32)> {
        let file = File::open(from)?;
        let mode = file.metadata()?.permissions().mode() & 0o777;
        Ok((file, mode))
    };
    let (file, mode) = open().map_err(|source| LabError::File {
        path: from.to_owned(),
        source,
    })?;
    machine_client(machine)?.write_file(to.as_bytes(), Some(mode), file)?;
    Ok(())
}
