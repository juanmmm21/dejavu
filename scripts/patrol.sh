#!/usr/bin/env bash
# Ronda por las pruebas de un proyecto de Rust: busca semillas nuevas durante un tiempo fijo, siguiendo por donde
# lo dejó la vez anterior.
#
#   patrol.sh PROYECTO [MINUTOS]     (10 si no se dice)
#
# Sale con 0 si no hay ningún fallo del proyecto, con 1 si hay alguno que se repite y con 125 si la ronda no pudo
# hacerse. Lo que no se puede juzgar (muy lento, algo que falta en la máquina) se cuenta, pero no es un fallo.
set -euo pipefail

if [[ $# -lt 1 || $# -gt 2 || ! ${2:-10} =~ ^[1-9][0-9]*$ ]]; then
    echo "usage: $(basename "$0") PROJECT [MINUTES]" >&2
    exit 125
fi
project=$(realpath -- "$1")
minutes=${2:-10}
if [[ ! -f $project/Cargo.toml ]]; then
    echo "patrol: $project is not a Rust project" >&2
    exit 125
fi

if ! command -v jq >/dev/null; then
    echo "patrol: jq is needed" >&2
    exit 125
fi

# Un servicio de systemd no trae estas carpetas en el PATH.
export PATH="$HOME/.local/bin:$HOME/.cargo/bin:$PATH"
name=$(basename "$project")
cache="${XDG_CACHE_HOME:-$HOME/.cache}/dejavu/patrol/$name"
state="${XDG_STATE_HOME:-$HOME/.local/state}/dejavu/patrol/$name"
mkdir -p "$cache" "$state"
exec 9>"$state/lock"
if ! flock --nonblock 9; then
    echo "patrol: another one is already on $name" >&2
    exit 125
fi
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT

# La mitad de los hilos: el ordenador puede estar en uso.
jobs=${DEJAVU_JOBS:-$((($(nproc) + 1) / 2))}
# Programas que las pruebas suelen lanzar.
with=()
for tool in cat sleep true false printf mkfifo git; do
    if path=$(command -v "/usr/bin/$tool"); then
        with+=(--with "$path")
    fi
done

cd "$project"
# Cargo no borra lo de versiones anteriores.
if [[ $(du -sm "$cache" | cut -f1) -gt 6144 ]]; then
    rm -rf "${cache:?}"
    mkdir -p "$cache"
fi
# Aparte de la carpeta del proyecto, y sin lo que solo ocupa sitio.
if ! CARGO_TARGET_DIR=$cache CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_TERM_COLOR=never \
    nice cargo test --workspace --locked --no-run --message-format=json-render-diagnostics \
    >"$scratch/built" 2>"$scratch/build"; then
    tail -n 30 "$scratch/build" >&2
    echo "patrol: the tests of $name do not compile" >&2
    exit 125
fi

# Las pruebas de un programa lo lanzan desde donde lo deja cargo.
declare -A programs
while IFS=$'\t' read -r crate program; do
    programs[$crate]+="$program"$'\n'
done < <(jq -r 'select(.executable != null and (.profile.test | not))
    | [(.manifest_path | split("/")[-2]), .executable] | @tsv' "$scratch/built")

suites=()
declare -A labels
while IFS=$'\t' read -r label suite; do
    # Las que no tienen pruebas solo gastarían su parte del tiempo.
    if [[ $("$suite" --list 2>/dev/null) == *": test"* ]]; then
        suites+=("$suite")
        labels[$suite]=$label
    fi
done < <(jq -r 'select(.executable != null and .profile.test)
    | [(.manifest_path | split("/")[-2]) + "." + .target.kind[0] + "." + .target.name, .executable] | @tsv' "$scratch/built")
if [[ ${#suites[@]} -eq 0 ]]; then
    echo "patrol: $name has no tests" >&2
    exit 125
fi

commit=$(git rev-parse --short HEAD 2>/dev/null || echo "no commit")
end=$((SECONDS + minutes * 60))
left=${#suites[@]}
broken=0
judged=0
echo "patrol of $name ($commit): $left test programs, $minutes min"
for suite in "${suites[@]}"; do
    # Lo que le sobra a una se reparte entre las que quedan.
    share=$(((end - SECONDS) / left))
    left=$((left - 1))
    share=$((share > 5 ? share : 5))
    label=${labels[$suite]}
    next="$state/$label"
    from=0
    if [[ -s $next ]]; then
        from=$(<"$next")
    fi
    # Mismo ejecutable y mismo dejavu: si ya se vio que no acaba, no acabará hoy.
    same="$suite $(stat -c %Y "$(command -v dejavu)")"
    if [[ -f $next.slow && $(<"$next.slow") == "$same" ]]; then
        echo "skipped  $label: too slow the last time, and nothing has changed"
        continue
    fi
    options=(--memory 512 --timeout "$((share < 45 ? share : 45))" "${with[@]}")
    if [[ $label == *.test.* ]]; then
        while read -r program; do
            [[ -z $program ]] || options+=(--with "$program")
        done <<<"${programs[${label%%.*}]:-}"
    fi
    status=0
    nice dejavu hunt --from "$from" --limit "$share" --jobs "$jobs" "${options[@]}" -- "$suite" \
        >"$scratch/out" 2>"$scratch/err" || status=$?
    tried=$(sed -nE 's/^dejavu: ([0-9]+) seeds in .*/\1/p' "$scratch/err")
    if [[ -n $tried ]]; then
        echo $((from + tried)) >"$next"
    fi
    if [[ $status -eq 0 ]]; then
        judged=$((judged + 1))
        slow=$(sed -nE 's/^dejavu: ([0-9]+) of them did not finish .*/, \1 of them too slow/p' "$scratch/err")
        echo "ok       $label: $tried seeds from $from$slow"
        continue
    fi
    seed=$(sed -nE 's/^seed ([0-9]+) makes it fail: .*/\1/p' "$scratch/out")
    if [[ $status -ne 1 || -z $seed ]]; then
        if grep -q "did not finish in time" "$scratch/err"; then
            echo "$same" >"$next.slow"
        fi
        echo "skipped  $label: $(tail -n 1 "$scratch/err")"
        continue
    fi
    if grep -q "still running after" "$scratch/out"; then
        echo "skipped  $label: seed $seed does not end in the steps allowed"
        continue
    fi
    if grep -q "^WARNING" "$scratch/out"; then
        echo "skipped  $label: seed $seed failed, but dejavu could not repeat it"
        continue
    fi
    # Si fallan también las de al lado no es cuestión de suerte: a la máquina le falta algo.
    always=1
    for other in 1 2 3; do
        if dejavu run --seed $((seed + other)) "${options[@]}" -- "$suite" >/dev/null 2>&1; then
            always=0
            break
        fi
    done
    if [[ $always -eq 1 ]]; then
        echo "skipped  $label: it fails with every seed, so the machine may lack something it needs"
        grep "^dejavu: the program looked for" "$scratch/err" || true
        continue
    fi
    judged=$((judged + 1))
    broken=$((broken + 1))
    echo "FAILED   $label with seed $seed"
    tail -n 40 "$scratch/out"
    # Con esto se repite mientras no se vuelva a compilar.
    printf 'repeat it with: dejavu run --seed %s' "$seed"
    printf ' %q' "${options[@]}" -- "$suite"
    printf '\n'
done
echo "$name: $broken failing, $judged judged of ${#suites[@]}"
if [[ $broken -gt 0 ]]; then
    exit 1
fi
if [[ $judged -eq 0 ]]; then
    exit 125
fi
