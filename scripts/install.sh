#!/usr/bin/env bash
# Instala dejavu para el usuario, sin root, aparte de la carpeta donde se compila. Se puede repetir para
# actualizarlo.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
bin="$HOME/.local/bin"
data="${XDG_DATA_HOME:-$HOME/.local/share}/dejavu"

scripts/guest.sh
cargo build --quiet --release --locked --package dejavu

# Se cambia de una vez: una máquina en marcha sigue con el fichero que ya tenía abierto.
place() {
    cp --sparse=always --preserve=mode "$1" "$2.new"
    mv "$2.new" "$2"
}
mkdir -p "$bin" "$data"
for part in vmlinux init tracer disk.ext4; do
    place "images/$part" "$data/$part"
done
place target/release/dejavu "$bin/dejavu"
place scripts/patrol.sh "$bin/dejavu-patrol"
"$bin/dejavu" run --data "$data" -- true
echo "installed $("$bin/dejavu" --version)"
