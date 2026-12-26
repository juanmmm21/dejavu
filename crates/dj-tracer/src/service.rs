//! Seguir al programa desde un proceso que no depende de quien lo pidió.
//!
//! Al congelar una máquina, el agente de mitosis pierde sus conexiones y mata lo que hubiera lanzado en ellas. El
//! trazador tiene que seguir vivo en los clones, así que se queda aparte y se le habla por un socket.

use crate::{Answer, Result};
use dj_core::{Order, Outcome, Report, Request, Settings};
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

/// Fuera de la raíz del programa, para que no lo encuentre.
const ADDRESS: &str = "/run/dejavu-tracer";

/// Lanza el trazador aparte y espera a que el programa se pare o acabe.
pub fn launch(settings: Settings) -> Result<Answer> {
    // Se abre aquí para que ya haya dónde llamar cuando el otro aún no ha arrancado.
    let listener = UnixListener::bind(ADDRESS)?;
    let order = settings.first_order();
    Command::new("/proc/self/exe")
        .arg(serde_json::to_string(&Request::Serve(settings))?)
        // El agente mata el grupo entero de lo que lanzó.
        .process_group(0)
        .stdin(OwnedFd::from(listener))
        // Con una copia de las tuberías del agente, este no sabría cuándo se ha acabado.
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    ask(order)
}

/// Pide seguir y espera a que el programa se pare o acabe.
pub fn ask(order: Order) -> Result<Answer> {
    let mut stream = UnixStream::connect(ADDRESS)
        .map_err(|error| format!("no program is paused in this machine: {error}"))?;
    send(&mut stream, &serde_json::to_vec(&order)?)?;
    let report = receive(&mut stream)
        .map_err(|error| format!("the tracer ended without saying why: {error}"))?;
    let report: std::result::Result<Report, String> = serde_json::from_slice(&report)?;
    let output = receive(&mut stream)?;
    Ok(Answer {
        report: report?,
        output,
    })
}

/// El socket que abrió [`launch`], que llega por la entrada estándar.
pub fn listener() -> io::Result<UnixListener> {
    Ok(io::stdin().as_fd().try_clone_to_owned()?.into())
}

/// Atiende a quien llame hasta que el programa acabe. `advance` lo hace seguir con cada orden que llega.
pub fn serve(
    listener: &UnixListener,
    mut advance: impl FnMut(Order) -> Result<Answer>,
) -> Result<()> {
    loop {
        let (mut stream, _) = listener.accept()?;
        let order = serde_json::from_slice(&receive(&mut stream)?)?;
        let (report, output) = match advance(order) {
            Ok(answer) => (Ok(answer.report), answer.output),
            Err(error) => (Err(error.to_string()), Vec::new()),
        };
        send(&mut stream, &serde_json::to_vec(&report)?)?;
        send(&mut stream, &output)?;
        if !report.is_ok_and(|report| report.outcome == Outcome::Paused) {
            return Ok(());
        }
    }
}

/// Cada mensaje lleva delante lo que mide.
fn send(stream: &mut impl Write, message: &[u8]) -> io::Result<()> {
    stream.write_all(&(message.len() as u64).to_le_bytes())?;
    stream.write_all(message)
}

fn receive(stream: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut size = [0; 8];
    stream.read_exact(&mut size)?;
    let size = u64::from_le_bytes(size);
    let mut message = Vec::new();
    let read = stream.take(size).read_to_end(&mut message)?;
    if read as u64 == size {
        Ok(message)
    } else {
        Err(io::ErrorKind::UnexpectedEof.into())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn messages_arrive_whole_and_apart() {
        let mut wire = Vec::new();
        for message in [&b"one"[..], b"", b"three"] {
            send(&mut wire, message).unwrap();
        }
        let mut wire = &wire[..];
        for message in [&b"one"[..], b"", b"three"] {
            assert_eq!(receive(&mut wire).unwrap(), message);
        }
        assert!(receive(&mut wire).is_err());
    }

    #[test]
    fn a_message_cut_short_is_an_error() {
        let mut wire = Vec::new();
        send(&mut wire, b"whole").unwrap();
        wire.pop();
        let error = receive(&mut &wire[..]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    }
}
