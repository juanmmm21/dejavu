#!/usr/bin/env bash
# Prepara en images/ lo que corre dentro de la máquina: kernel, init, trazador y un disco vacío. El kernel y el
# init salen del mismo commit de mitosis que usa el programa.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
target=x86_64-unknown-linux-musl
source_dir=images/mitosis
revision="$(sed -n 's/^mitosis = .*rev = "\([0-9a-f]*\)".*/\1/p' Cargo.toml)"
[[ -n "$revision" ]] || { echo "no mitosis revision in Cargo.toml" >&2; exit 1; }
[[ -r /dev/kvm && -w /dev/kvm ]] || { echo "no access to /dev/kvm" >&2; exit 1; }

mkdir -p images
version="$revision $(cat guest/config.fragment guest/*.patch | sha256sum)"
if [[ "$(cat images/revision 2>/dev/null)" != "$version" ]]; then
    [[ -d "$source_dir" ]] || git clone --quiet https://github.com/juanmmm21/mitosis "$source_dir"
    git -C "$source_dir" fetch --quiet origin
    git -C "$source_dir" checkout --quiet --force --detach "$revision"
    cat guest/config.fragment >> "$source_dir/guest/kernel/config.fragment"
    # mitosis compila el código que encuentre ya descomprimido: se le deja cambiado.
    build="$source_dir/images/build"
    kernel="linux-$(sed -n 's/^VERSION=//p' "$source_dir/guest/kernel/build.sh")"
    if [[ ! -f "$build/$kernel.tar.xz" ]]; then
        mkdir -p "$build"
        curl -fsSL --retry 3 -o "$build/$kernel.part" "https://cdn.kernel.org/pub/linux/kernel/v6.x/$kernel.tar.xz"
        mv "$build/$kernel.part" "$build/$kernel.tar.xz"
    fi
    checksum="$(sed -n 's/^SHA256=//p' "$source_dir/guest/kernel/build.sh")"
    echo "$checksum  $build/$kernel.tar.xz" | sha256sum --check --quiet
    rm -rf "${build:?}/$kernel"
    tar -xf "$build/$kernel.tar.xz" -C "$build"
    for change in guest/*.patch; do
        patch --quiet --strip 1 --directory "$build/$kernel" < "$change"
    done
    "$source_dir/guest/kernel/build.sh"
    (cd "$source_dir" && cargo build --quiet --release --locked --package mt-agent --target "$target")
    cp "$source_dir/images/vmlinux" images/vmlinux
    cp "$source_dir/target/$target/release/mt-agent" images/init
    echo "$version" > images/revision
fi
if [[ ! -f images/disk.ext4 ]]; then
    rm -f images/disk.new
    truncate --size 8G images/disk.new
    mkfs.ext4 -q -F -m 0 -E lazy_itable_init=1,root_owner=0:0 images/disk.new
    mv images/disk.new images/disk.ext4
fi
cargo build --quiet --release --locked --package dj-tracer --target "$target"
cp "target/$target/release/dj-tracer" images/tracer.new
mv images/tracer.new images/tracer
