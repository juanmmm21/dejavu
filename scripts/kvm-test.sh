#!/usr/bin/env bash
# Pruebas con máquinas de verdad: lanza las marcadas con #[ignore]. Necesitan /dev/kvm y un procesador que deje
# contar saltos dentro de la máquina, cosa que no ofrecen los servidores de CI.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
scripts/guest.sh
cargo build --quiet --locked --package dj-samples
# Cada prueba ya usa varias máquinas a la vez.
cargo test --locked --package dejavu --test machine "$@" -- --ignored --test-threads=3
