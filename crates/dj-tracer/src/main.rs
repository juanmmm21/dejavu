//! Corre dentro de la máquina, lanza el programa y se queda entre él y el sistema: solo deja correr un hilo a la
//! vez, y todo lo que sería cosa del azar lo contesta con la semilla.
//!
//! Por la salida estándar va lo que escribió el programa y por la de errores, un informe en JSON.

mod calls;
mod instruction;
mod memory_map;
mod ports;
mod proc_files;
mod runner;
mod service;
mod stage;
mod status;
mod tracer;
mod watch;

use dj_core::{FileTimes, Order, Outcome, Report, Request, Settings, World};
use stage::Stage;
use std::error::Error;
use std::io::{self, Write};
use std::process::ExitCode;
use std::time::Duration;
use tracer::Tracer;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// Lo que se le cuenta a quien pidió la ejecución.
struct Answer {
    report: Report,
    /// Todo lo que ha escrito el programa desde el principio.
    output: Vec<u8>,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    if std::env::args().next().as_deref() == Some(stage::INIT) {
        return Ok(stage::be_init()?);
    }
    let argument = std::env::args().nth(1).ok_or("nothing was asked")?;
    let answer = match serde_json::from_str(&argument)? {
        Request::SetClock => return Ok(dj_sys::set_kernel_clock(FileTimes::BEFORE)?),
        Request::Flush => {
            dj_sys::flush_disks();
            return Ok(());
        }
        // Sin pausa no hace falta otro proceso.
        Request::Run(settings) if settings.pause_at.is_none() => {
            follow(&settings, |advance| advance(settings.first_order()))?
        }
        Request::Run(settings) => service::launch(settings)?,
        Request::GoOn(order) => service::ask(order)?,
        Request::Serve(settings) => return serve(&settings),
    };
    io::stdout().write_all(&answer.output)?;
    serde_json::to_writer(io::stderr().lock(), &answer.report)?;
    Ok(())
}

/// Lanza el programa y deja que `drive` lo haga seguir, una vez por cada orden.
fn follow<T>(
    settings: &Settings,
    drive: impl FnOnce(&mut dyn FnMut(Order) -> Result<Answer>) -> Result<T>,
) -> Result<T> {
    let mut world = World::new(settings.seed).starting(Duration::from_secs(settings.date));
    let Stage {
        program,
        doorbell,
        output,
        gate,
    } = stage::prepare(settings, &mut world)?;
    let mut tracer = Tracer::new(settings, world, program, &doorbell, gate)?;
    let mut paused = false;
    drive(&mut |order| {
        let pause_at = if paused {
            tracer.wake_up(order)?;
            None
        } else {
            settings.pause_at
        };
        let outcome = tracer.run(pause_at)?;
        paused = outcome == Outcome::Paused;
        let output = stage::read_output(&output)?;
        let report = tracer.report(outcome, &output);
        Ok(Answer { report, output })
    })
}

fn serve(settings: &Settings) -> Result<()> {
    let listener = service::listener()?;
    match follow(settings, |advance| Ok(service::serve(&listener, advance))) {
        Ok(served) => served,
        // No llegó a arrancar, y quien llamó sigue esperando.
        Err(error) => service::serve(&listener, |_| Err(error.to_string().into())),
    }
}
