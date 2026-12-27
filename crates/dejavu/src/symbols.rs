//! De un hilo parado en la máquina a la línea del código en la que está, con los símbolos que hay fuera.

use addr2line::Loader;
use dj_core::{Module, Place};
use framehop::ExplicitModuleSectionInfo;
use framehop::x86_64::{CacheX86_64, UnwindRegsX86_64, UnwinderX86_64};
use object::elf::PF_X;
use object::{Object, ObjectSection, ObjectSegment, SegmentFlags};
use std::collections::HashMap;
use std::fmt::{self, Display, Formatter};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

const WORD: u64 = 8;
const PAGE: u64 = 4096;
/// Una pila que no se entiende puede dar vueltas.
const MOST_FRAMES: usize = 256;

/// El nombre de una función de la que no se sabe nada.
pub const UNKNOWN: &str = "?";

/// Una función a medio hacer, de las que hay en la pila de un hilo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub function: String,
    pub source: Option<Source>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub file: PathBuf,
    pub line: u32,
    /// Lo que pone en esa línea, si el fichero está y no se ha tocado desde que se compiló.
    pub text: Option<String>,
}

impl Display for Source {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        // Más corta desde donde se está trabajando.
        let here = std::env::current_dir().ok();
        let short = here.and_then(|here| self.file.strip_prefix(here).ok());
        let file = short.unwrap_or(&self.file);
        write!(formatter, "{}:{}", file.display(), self.line)
    }
}

impl Frame {
    /// Si es código de quien usa dejavu, y no de una biblioteca.
    pub fn is_own(&self) -> bool {
        self.source.as_ref().is_some_and(|it| is_own(&it.file))
    }
}

/// Una línea del código. Si sigue a la anterior (`.lock()`), con lo que lleva delante: sola no dice nada.
fn statement(text: &str, index: usize) -> Option<String> {
    let lines: Vec<_> = text.lines().take(index + 1).map(str::trim).collect();
    let start = lines.iter().rposition(|line| !line.starts_with('.'));
    let whole = lines.get(index).and(lines.get(start?..))?.concat();
    // Rust apunta a la primera línea del fichero lo que añade él, y ahí suele haber un comentario.
    (!whole.is_empty() && !whole.starts_with("//")).then_some(whole)
}

fn page(address: u64) -> u64 {
    address - address % PAGE
}

/// Las bibliotecas se compilan en otro sitio y dejan rutas que se reconocen; las de glibc ni siquiera son enteras.
fn is_own(file: &Path) -> bool {
    let text = file.to_string_lossy();
    let foreign = ["cargo/registry/", "cargo/git/", "/rustlib/src/"];
    file.is_absolute()
        && !["/rustc/", "/usr/"]
            .iter()
            .any(|start| text.starts_with(start))
        && !foreign.iter().any(|part| text.contains(part))
}

/// Un programa o una biblioteca.
struct Binary {
    lines: Option<Loader>,
    sections: ExplicitModuleSectionInfo<Rc<[u8]>>,
    /// Qué trozos del fichero son código y a qué dirección van. Se ponen en memoria por páginas enteras.
    segments: Vec<(Range<u64>, u64)>,
    built: Option<SystemTime>,
}

impl Binary {
    fn read(path: &Path) -> Option<Self> {
        let data = std::fs::read(path).ok()?;
        let file = object::File::parse(data.as_slice()).ok()?;
        let range = |name| {
            let section = file.section_by_name(name)?;
            Some(section.address()..section.address() + section.size())
        };
        let content = |name| {
            let section = file.section_by_name(name)?;
            Some(Rc::from(section.data().ok()?))
        };
        let is_code =
            |flags| matches!(flags, SegmentFlags::Elf { p_flags, .. } if p_flags.0 & PF_X.0 != 0);
        let segments = file.segments().filter(|it| is_code(it.flags()));
        let segments = segments.map(|segment| {
            let (start, size) = segment.file_range();
            (page(start)..start + size, page(segment.address()))
        });
        Some(Self {
            // Sin símbolos aún se puede seguir la pila hasta los de otro fichero.
            lines: Loader::new(path).ok(),
            sections: ExplicitModuleSectionInfo {
                text_svma: range(".text"),
                text: content(".text"),
                got_svma: range(".got"),
                eh_frame_svma: range(".eh_frame"),
                eh_frame: content(".eh_frame"),
                eh_frame_hdr_svma: range(".eh_frame_hdr"),
                eh_frame_hdr: content(".eh_frame_hdr"),
                debug_frame: content(".debug_frame"),
                ..ExplicitModuleSectionInfo::default()
            },
            segments: segments.collect(),
            built: std::fs::metadata(path).and_then(|it| it.modified()).ok(),
        })
    }

    /// Lo que se sumó a las direcciones del fichero para ponerlo donde está.
    fn base(&self, module: &Module) -> Option<u64> {
        let (range, address) = self
            .segments
            .iter()
            .find(|(range, _)| range.contains(&module.offset))?;
        let address = address + (module.offset - range.start);
        module.start.checked_sub(address)
    }

    /// La función que hay ahí y las que el compilador metió dentro, de dentro afuera.
    fn frames(&self, address: u64) -> Vec<Frame> {
        let Some(lines) = &self.lines else {
            return Vec::new();
        };
        let symbol = || {
            let name = lines.find_symbol(address).unwrap_or(UNKNOWN);
            addr2line::demangle_auto(name.into(), None).into_owned()
        };
        let mut all = Vec::new();
        // Unos símbolos estropeados valen lo mismo que ninguno.
        if let Ok(mut found) = lines.find_frames(address) {
            while let Ok(Some(frame)) = found.next() {
                let name = frame.function.as_ref();
                let name = name.and_then(|it| it.demangle().ok().map(|name| name.into_owned()));
                let source = frame.location.as_ref().and_then(|it| self.source(it));
                all.push(Frame {
                    function: without_hash(name.unwrap_or_else(symbol)),
                    source,
                });
            }
        }
        if all.is_empty() {
            all.push(Frame {
                function: without_hash(symbol()),
                source: None,
            });
        }
        all
    }

    fn source(&self, location: &addr2line::Location<'_>) -> Option<Source> {
        let (file, line) = (PathBuf::from(location.file?), location.line?);
        let text = is_own(&file).then(|| self.text(&file, line)).flatten();
        Some(Source { file, line, text })
    }

    fn text(&self, file: &Path, line: u32) -> Option<String> {
        let changed = std::fs::metadata(file).and_then(|it| it.modified()).ok()?;
        if changed > self.built? {
            return None;
        }
        let text = std::fs::read_to_string(file).ok()?;
        statement(&text, line.checked_sub(1)? as usize)
    }
}

/// Rust le pone detrás a cada función un número que no dice nada a quien lo lee.
fn without_hash(name: String) -> String {
    match name.rsplit_once("::h") {
        Some((start, hash))
            if hash.len() == 16 && hash.bytes().all(|it| it.is_ascii_hexdigit()) =>
        {
            start.to_owned()
        }
        _ => name,
    }
}

/// Los símbolos de todo lo que se ha ido viendo en memoria.
#[derive(Default)]
pub struct Symbols {
    binaries: HashMap<String, Option<Binary>>,
}

impl Symbols {
    fn load(&mut self, modules: &[Module]) {
        for module in modules {
            if !self.binaries.contains_key(&module.path) {
                let binary = Binary::read(Path::new(&module.path));
                self.binaries.insert(module.path.clone(), binary);
            }
        }
    }

    /// Lo que se sabe del código que hay en memoria, y cuánto se le sumó a sus direcciones.
    fn known<'a>(
        &'a self,
        modules: &'a [Module],
    ) -> impl Iterator<Item = (&'a Module, &'a Binary, u64)> {
        modules.iter().filter_map(|module| {
            let binary = self.binaries.get(&module.path)?.as_ref()?;
            Some((module, binary, binary.base(module)?))
        })
    }

    /// La función a la que pertenece una instrucción, y las que la contienen porque el compilador la metió dentro.
    pub fn functions(&mut self, address: u64, modules: &[Module]) -> Vec<Frame> {
        self.load(modules);
        let found = self
            .known(modules)
            .find(|(module, ..)| (module.start..module.end).contains(&address));
        found.map_or_else(Vec::new, |(_, binary, base)| binary.frames(address - base))
    }

    /// Lo que estaba haciendo un hilo, de dentro afuera: primero lo último a lo que se llamó.
    pub fn frames(&mut self, place: &Place, modules: &[Module]) -> Vec<Frame> {
        self.load(modules);
        let mut unwinder = UnwinderX86_64::new();
        for (module, binary, base) in self.known(modules) {
            unwinder.add_module(framehop::Module::new(
                module.path.clone(),
                module.start..module.end,
                base,
                binary.sections.clone(),
            ));
        }
        let addresses = addresses(&unwinder, place).into_iter();
        addresses
            .flat_map(|address| self.functions(address, modules))
            .collect()
    }
}

/// Por dónde iba cada función de la pila.
fn addresses(unwinder: &UnwinderX86_64<Rc<[u8]>>, place: &Place) -> Vec<u64> {
    let registers =
        UnwindRegsX86_64::new(place.instruction, place.stack_pointer, place.base_pointer);
    let mut cache = CacheX86_64::new();
    let mut read = |address: u64| {
        let start = address.checked_sub(place.stack_pointer).ok_or(())?;
        let start = usize::try_from(start).map_err(|_| ())?;
        let end = start.checked_add(WORD as usize).ok_or(())?;
        let word = place.stack.get(start..end).ok_or(())?;
        word.try_into().map(u64::from_le_bytes).map_err(|_| ())
    };
    let mut frames = unwinder.iter_frames(place.instruction, registers, &mut cache, &mut read);
    let mut all = Vec::new();
    // Si se pierde el hilo a mitad de la pila, vale lo que haya hasta ahí.
    while let Ok(Some(frame)) = frames.next() {
        all.push(frame.address_for_lookup());
        if all.len() == MOST_FRAMES {
            break;
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn libraries_are_not_own_code() {
        for (file, own) in [
            ("/home/alice/bank/src/main.rs", true),
            ("/rustc/abc/library/core/src/sync/atomic.rs", false),
            (
                "/home/alice/.cargo/registry/src/index/x-1.0/src/lib.rs",
                false,
            ),
            (
                "/home/alice/.rustup/toolchains/x/lib/rustlib/src/rust/library/std/src/fs.rs",
                false,
            ),
            ("./nptl/pthread_create.c", false),
            ("/usr/include/stdio.h", false),
        ] {
            assert_eq!(is_own(Path::new(file)), own, "{file}");
        }
    }

    #[test]
    fn a_line_that_goes_on_is_shown_with_its_beginning() {
        let text =
            "fn run() {\n    let left = forks[0]\n        .lock()\n        .unwrap();\n\n}\n";
        let said = |index| statement(text, index);
        assert_eq!(said(1).as_deref(), Some("let left = forks[0]"));
        assert_eq!(
            said(3).as_deref(),
            Some("let left = forks[0].lock().unwrap();")
        );
        assert_eq!(said(4), None);
        assert_eq!(said(9), None);
        assert_eq!(statement("//! A bank\n", 0), None);
        assert_eq!(statement(".lock()", 0), None);
    }

    #[test]
    fn the_number_of_a_function_is_left_out() {
        let name = |text: &str| without_hash(text.to_owned());
        assert_eq!(name("bank::run::h0123456789abcdef"), "bank::run");
        assert_eq!(name("bank::hello"), "bank::hello");
    }
}
