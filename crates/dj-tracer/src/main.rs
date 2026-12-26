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
mod stage;
mod status;
mod tracer;

use dj_core::{FLUSH, FileTimes, Settings, World};
use stage::Stage;
use std::error::Error;
use std::io::{self, Write};
use std::process::ExitCode;
use tracer::Tracer;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    // Se lanza una vez sin nada más, antes de copiar los ficheros del programa: que su fecha no diga cuándo fue.
    let Some(argument) = std::env::args().nth(1) else {
        return Ok(dj_sys::set_kernel_clock(FileTimes::BEFORE)?);
    };
    if argument == FLUSH {
        dj_sys::flush_disks();
        return Ok(());
    }
    let settings: Settings = serde_json::from_str(&argument)?;
    let mut world = World::new(settings.seed);
    let Stage {
        program,
        doorbell,
        output,
        gate,
    } = stage::prepare(&settings, &mut world)?;
    let mut tracer = Tracer::new(&settings, world, program, &doorbell, gate)?;
    let outcome = tracer.run()?;
    let output = stage::read_output(output)?;
    let report = tracer.report(outcome, &output);
    io::stdout().write_all(&output)?;
    serde_json::to_writer(io::stderr().lock(), &report)?;
    Ok(())
}
