//! Qué ficheros necesita un programa para correr en una máquina vacía.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, thiserror::Error)]
pub enum PackError {
    #[error("{path}: {source}")]
    File { path: PathBuf, source: io::Error },
    #[error("{0} is not in the PATH")]
    NotFound(String),
    #[error("{0} needs a library that is not installed: {1}")]
    Library(PathBuf, String),
    #[error("running ldd: {0}")]
    Ldd(#[source] io::Error),
    #[error("{0} is not valid UTF-8")]
    Name(PathBuf),
}

type Result<T> = std::result::Result<T, PackError>;

fn file<T>(path: &Path, result: io::Result<T>) -> Result<T> {
    result.map_err(|source| PackError::File {
        path: path.to_owned(),
        source,
    })
}

pub fn text(path: &Path) -> Result<String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| PackError::Name(path.to_owned()))
}

/// Ruta completa del programa, buscándolo en el `PATH` como haría una shell.
pub fn find(program: &str) -> Result<PathBuf> {
    if program.contains('/') {
        let path = Path::new(program);
        return file(
            path,
            std::path::absolute(path).and_then(|path| {
                std::fs::metadata(&path)?;
                Ok(path)
            }),
        );
    }
    let directories = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&directories)
        .map(|directory| directory.join(program))
        .find(|path| path.is_file())
        .ok_or_else(|| PackError::NotFound(program.to_owned()))
}

/// La usan muchos programas sin decirlo, para lanzar a otros.
const SHELL: &str = "/bin/sh";

/// La carga la propia libc la primera vez que un hilo acaba con `pthread_exit`, y `ldd` no la nombra. Sin ella
/// mata al programa.
const UNWINDER: &str = "libgcc_s.so.1";
const LIBC: &str = "libc.so.6";

/// El programa y lo que se haya pedido aparte, con las carpetas ya recorridas y las bibliotecas de todos.
pub fn files(program: &Path, extra: &[PathBuf]) -> Result<BTreeSet<PathBuf>> {
    let mut found = BTreeSet::from([program.to_owned()]);
    if Path::new(SHELL).exists() {
        found.insert(PathBuf::from(SHELL));
    }
    for path in extra {
        let path = file(path, std::path::absolute(path))?;
        walk(&path, &mut found)?;
    }
    let mut all = found.clone();
    for path in &found {
        if file(path, is_program(path))? {
            all.extend(libraries(path)?);
        }
    }
    all.extend(unwinder(&all));
    Ok(all)
}

/// Está siempre al lado de la libc; un programa estático no trae ninguna y no la necesita.
fn unwinder(found: &BTreeSet<PathBuf>) -> Option<PathBuf> {
    found
        .iter()
        .filter(|path| path.ends_with(LIBC))
        .map(|libc| libc.with_file_name(UNWINDER))
        .find(|path| path.exists())
}

/// Un ELF que se pueda ejecutar.
fn is_program(path: &Path) -> io::Result<bool> {
    let mut file = File::open(path)?;
    if file.metadata()?.permissions().mode() & 0o111 == 0 {
        return Ok(false);
    }
    let mut start = Vec::new();
    file.by_ref().take(4).read_to_end(&mut start)?;
    Ok(start == b"\x7fELF")
}

fn walk(path: &Path, found: &mut BTreeSet<PathBuf>) -> Result<()> {
    if !file(path, std::fs::metadata(path))?.is_dir() {
        found.insert(path.to_owned());
        return Ok(());
    }
    for entry in file(path, std::fs::read_dir(path))? {
        let entry = file(path, entry)?;
        // Un enlace a otra carpeta puede dar vueltas sin fin.
        let kind = file(path, entry.file_type())?;
        if !(kind.is_symlink() && entry.path().is_dir()) {
            walk(&entry.path(), found)?;
        }
    }
    Ok(())
}

fn libraries(program: &Path) -> Result<Vec<PathBuf>> {
    let output = Command::new("ldd")
        .arg(program)
        .env("LC_ALL", "C")
        .output()
        .map_err(PackError::Ldd)?;
    // Falla con los estáticos y con los que no son ELF, que no necesitan ninguna.
    if !output.status.success() {
        return Ok(Vec::new());
    }
    parse_ldd(&String::from_utf8_lossy(&output.stdout))
        .map_err(|missing| PackError::Library(program.to_owned(), missing))
}

fn parse_ldd(text: &str) -> std::result::Result<Vec<PathBuf>, String> {
    let mut found = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(name) = line.strip_suffix(" => not found") {
            return Err(name.to_owned());
        }
        let path = line.split_once(" => ").map_or(line, |(_, path)| path);
        if path.starts_with('/')
            && let Some((path, _)) = path.rsplit_once(" (0x")
        {
            found.push(PathBuf::from(path));
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_ldd_says() {
        let text = "\tlinux-vdso.so.1 (0x00007fff)\n\
                    \tlibc.so.6 => /lib/x86_64-linux-gnu/libc.so.6 (0x00007f)\n\
                    \t/lib64/ld-linux-x86-64.so.2 (0x00007f)\n";
        let expected = [
            "/lib/x86_64-linux-gnu/libc.so.6",
            "/lib64/ld-linux-x86-64.so.2",
        ];
        assert_eq!(parse_ldd(text), Ok(expected.map(PathBuf::from).to_vec()));
        assert_eq!(parse_ldd("\tstatically linked\n"), Ok(vec![]));
        let missing = parse_ldd("\tlibx.so.1 => not found\n");
        assert_eq!(missing, Err("libx.so.1".to_owned()));
    }

    #[test]
    fn adds_the_library_that_libc_loads_by_itself() {
        let place = tempfile::tempdir().unwrap();
        let [libc, unwinding] = [LIBC, UNWINDER].map(|name| place.path().join(name));
        std::fs::write(&libc, "").unwrap();
        let found = BTreeSet::from([libc]);
        assert_eq!(unwinder(&found), None);
        std::fs::write(&unwinding, "").unwrap();
        assert_eq!(unwinder(&found), Some(unwinding));
        assert_eq!(unwinder(&BTreeSet::new()), None);
    }

    #[test]
    fn walks_directories_without_following_links_to_others() {
        let place = tempfile::tempdir().unwrap();
        let inside = place.path().join("a/b");
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::write(inside.join("file"), "x").unwrap();
        std::os::unix::fs::symlink(place.path(), inside.join("loop")).unwrap();
        let mut found = BTreeSet::new();
        walk(place.path(), &mut found).unwrap();
        assert_eq!(found, BTreeSet::from([inside.join("file")]));
    }
}
