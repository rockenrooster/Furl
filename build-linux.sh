#!/usr/bin/env bash
# Builds furl for Linux and puts what people get into dist/: furl-<version>-linux-x64.tar.gz, with its checksum beside it. Nothing is
# published. Runs on any Linux and in the Git Bash of Windows. All it needs is Rust (https://rustup.rs): no C compiler, no Linux on Windows.
#
#   ./build-linux.sh                  the package for x86-64
#   ./build-linux.sh --arm64          that for ARM64, furl-<version>-linux-arm64.tar.gz
#   ... --program-only                only the program, target/x86_64-unknown-linux-gnu/release/furl or target/aarch64-unknown-linux-gnu/release/furl
#
# That for x86-64 has a second program in it, furl-no-avx2, for processors without AVX2 (target/no-avx2/...). furl looks at the processor and lets that one take its place there.
#
# In the end the program packs and unpacks itself, on Windows with WSL if that is installed: LINUX=name says which of the systems there does it, or none.
# One for another processor than this PC has nobody can try here.
#
# The program works on every Linux with glibc 2.17 or newer (all large distributions since 2014), whatever the one has that it is built on: it is linked
# against stand-ins of the system's libraries, made from tools/linux/glibc-2.17.txt.
set -euo pipefail
export MSYS_NO_PATHCONV=1 MSYS2_ARG_CONV_EXCL='*' # or Git Bash would turn paths of Linux into some of Windows
cd "$(dirname "$0")"
processor=x86_64 people=x64 only= loader=ld-linux-x86-64.so.2 folder=/lib64
for option in "$@"; do
    case $option in
        --arm64) processor=aarch64 people=arm64 loader=ld-linux-aarch64.so.1 folder=/lib ;;
        --program-only) only=yes ;;
        *) echo "build-linux.sh: unknown option $option" >&2; exit 2 ;;
    esac
done
target=$processor-unknown-linux-gnu
fail() { echo "build-linux.sh: $*" >&2; exit 1; }
# as programs of Windows want them
native() { if command -v cygpath >/dev/null; then cygpath -m "$1"; else echo "$1"; fi; }

version=$(sed -n 's/^version = "\([0-9]*\.[0-9]*\.[0-9]*\)".*/\1/p' Cargo.toml | head -1)
[ -n "$version" ] || fail "no version in Cargo.toml"
command -v cargo >/dev/null || fail "there is no cargo; https://rustup.rs has it"
channel=$(sed -n 's/^channel = "\(.*\)"/\1/p' rust-toolchain.toml)
sysroot=$(rustc --print sysroot | tr -d '\r')
[ -d "$sysroot/lib/rustlib/$target/lib" ] || rustup target add --toolchain "$channel" "$target"
host=$(rustc -vV | tr -d '\r' | sed -n 's/^host: //p')
linker=$sysroot/lib/rustlib/$host/bin/rust-lld
[ -e "$linker" ] || linker=$linker.exe
[ -e "$linker" ] || fail "this toolchain has no rust-lld"

# ---- the stand-ins: libraries with the right names and versions, and nothing in them
root=$(native "$PWD")
stubs=target/linux-libraries
rm -rf "$stubs" && mkdir -p "$stubs"
compile() { rustc --crate-name part --target "$target" --emit=obj -C panic=abort -o "$2" "$1"; }
# Linux for ARM64 is younger than most of these versions: glibc has had it since 2.17, and all that was there then has that version.
awk -v folder="$stubs" -v processor="$processor" -v loader="$loader" '
    /^#/ || /^$/ { next }
    processor == "aarch64" && /^GLIBC_[0-9.]+:/ { if (library in seen) sub(/^GLIBC_[0-9.]+:/, ""); else { sub(/^GLIBC_[0-9.]+:/, "GLIBC_2.17:"); seen[library] = 1 } }
    /^\[ld-linux/ { $0 = "[" loader "]" }
    /^\[/ { library = substr($0, 2, length($0) - 2); print library; next }
    / *[A-Z]+_[0-9.]+:/ { version = $1; sub(":", "", version); $1 = ""; if (!(library in last)) last[library] = "" ; open_version() }
    { for (i = 1; i <= NF; i++) if ($i != "") add($i) }
    function open_version() {
        if (last[library] != "") printf "} %s;\n", before[library] > (folder "/" library ".map")
        before[library] = last[library]
        last[library] = version
        printf "%s { global:\n", version > (folder "/" library ".map")
    }
    function add(name,   kind) {
        kind = sub(/\*$/, "", name) ? "object" : "function"
        printf "%s;\n", name > (folder "/" library ".map")
        printf ".globl \"%s\"\n.type \"%s\",@%s\n\"%s\": .quad 0\n.size \"%s\",8\n", name, name, kind, name, name > (folder "/" library ".s")
    }
    END { for (library in last) printf "} %s;\n", before[library] > (folder "/" library ".map") }
' tools/linux/glibc-2.17.txt > "$stubs/list"
while read -r library; do
    { echo '#![no_std] #![crate_type = "lib"] core::arch::global_asm!(r#".text'; cat "$stubs/$library.s"; echo '"#);'; } > "$stubs/$library.rs"
    compile "$stubs/$library.rs" "$stubs/$library.o"
    # -lc looks for libc.so, and what the program asks for in the end is libc.so.6
    name=${library%%.so*}
    [ "$library" != "$loader" ] || name=libloader
    "$linker" -flavor gnu -shared -soname "$library" --version-script="$stubs/$library.map" -o "$stubs/$name.so" "$stubs/$library.o"
done < "$stubs/list"
compile tools/linux/start.rs "$stubs/start.o"

# ---- the program
# Messages about mistakes name the source file that they come from. Where that lies on this PC, with the name of its user, is nobody's business.
separator=$'\x1f'
flags=(-C linker=rust-lld -C linker-flavor=ld.lld
    -C "link-arg=-L$root/$stubs" -C "link-arg=$root/$stubs/start.o" -C link-arg=-lloader
    -C "link-arg=--dynamic-linker=$folder/$loader" -C link-arg=-znoexecstack
    "--remap-path-prefix=$(native "$HOME")=~" "--remap-path-prefix=$root=.")
[ "$root" = "$PWD" ] || flags+=("--remap-path-prefix=$(cygpath -w "$HOME")=~" "--remap-path-prefix=$(cygpath -w "$PWD")=.")
# build FOLDER FLAGS-FOR-THE-PROCESSOR...
build() {
    local folder=$1 encoded program=$1/$target/release/furl name
    shift
    encoded=$(printf "%s$separator" "$@" "${flags[@]}")
    CARGO_ENCODED_RUSTFLAGS=${encoded%"$separator"} cargo build --release --locked --target "$target" --target-dir "$folder" -p furl-cli
    name=$(basename "$HOME")
    if grep -aqF "$(native "$HOME")" "$program" || grep -aqF "$root" "$program" || grep -aqF "/$name/" "$program"; then
        fail "$program contains paths of this PC"
    fi
}
program=target/$target/release/furl second=
if [ $processor = aarch64 ]; then
    build target -C target-feature=+crc
else
    second=target/no-avx2/$target/release/furl
    build target -C target-cpu=x86-64-v3 -C "link-arg=-Map=$root/${program%/*}/furl.map"
    build target/no-avx2 -C target-cpu=x86-64-v2 -C "link-arg=-Map=$root/${second%/*}/furl.map"
fi

# ---- whether it works
try=target/linux-try
rm -rf "$try" && mkdir -p "$try" && cp "$program" LICENSE "$try"
if [ -n "$second" ]; then
    cp "$second" "$try/furl-no-avx2"
    python=
    for name in python3 python; do # on Windows the first one may be there and only lead to a shop
        [ -n "$python" ] || ! "$name" -c '' 2>/dev/null || python=$name
    done
    if [ -n "$python" ]; then
        # A single instruction that such a processor lacks would end the program there, and nobody here would notice.
        "$python" tools/no_avx2.py begins "$program" || fail "furl needs more than a CPU without AVX2 has before it starts furl-no-avx2"
        "$python" tools/no_avx2.py check "$second" || fail "furl-no-avx2 needs more than a processor without AVX2 has"
        # the usual program on a processor without AVX2, or so it believes: this one has to do all the work
        mkdir "$try/without" && cp "$second" "$try/without/furl-no-avx2"
        "$python" tools/no_avx2.py pretend "$program" "$try/without/furl" && chmod +x "$try/without/furl"
    else
        echo "build-linux.sh: there is no Python here, so nobody has looked for instructions that processors without AVX2 lack" >&2
    fi
fi
steps='set -e; for f in ./furl ./furl-no-avx2 ./without/furl; do [ -e $f ] || continue; rm -rf out try.furl; $f a try.furl furl LICENSE -q; ./furl t try.furl -q; $f x try.furl -o out -q'
steps+='; cmp furl out/furl; cmp LICENSE out/LICENSE; done'
if [ "$(uname -m)" != $processor ]; then
    echo "build-linux.sh: this PC has another processor, so nobody has tried the program" >&2
elif [ "$(uname -s)" = Linux ]; then
    (cd "$try" && sh -c "$steps") || fail "the program does not work"
elif [ "${LINUX:-}" != none ] && wsl.exe ${LINUX:+-d "$LINUX"} -e true >/dev/null 2>&1; then
    wsl.exe ${LINUX:+-d "$LINUX"} --cd "$root/$try" -e sh -c "$steps" || fail "the program does not work"
else
    echo "build-linux.sh: there is no Linux here, so nobody has tried the program" >&2
fi
rm -rf "$try"
[ -z "$only" ] || { ls -l "$program" $second; exit 0; }

# ---- what people get
name=furl-$version-linux-$people
rm -rf "dist/$name" "dist/$name.tar.gz" "dist/$name.tar.gz.sha256" && mkdir -p "dist/$name"
cp "$program" "dist/$name/furl"
[ -z "$second" ] || cp "$second" "dist/$name/furl-no-avx2"
cp LICENSE "dist/$name/LICENSE"
cp THIRD-PARTY-NOTICES.md "dist/$name/THIRD-PARTY-NOTICES.md"
if [ $processor = x86_64 ]; then
    needs="a CPU with SSE4.2 (Intel since 2009, AMD since 2011)" install='"furl" and "furl-no-avx2"' why=' "furl" uses "furl-no-avx2" automatically on CPUs without AVX2.'
else
    needs="an ARM64 processor (nearly all of them; ARMv8.0 only with CRC32)" install='"furl"' why=
fi
sed "s/{version}/$version/g; s/{processor}/$needs/; s/{programs}/$install/; s/{why}/$why/" tools/linux/README.txt > "dist/$name/README"
sed -i 's/\r$//' "dist/$name/"{LICENSE,THIRD-PARTY-NOTICES.md,README}
# The same files give the same archive: no names of users, no times but that of the commit. Windows does not know which files are programs.
when=${SOURCE_DATE_EPOCH:-$(git log -1 --format=%ct 2>/dev/null || date +%s)}
pack=(tar --format=ustar --owner=0 --group=0 --numeric-owner --mtime="@$when" -C dist)
"${pack[@]}" --mode=755 -cf "dist/$name.tar" --no-recursion "$name" "$name/furl" ${second:+"$name/furl-no-avx2"}
"${pack[@]}" --mode=644 -rf "dist/$name.tar" "$name/LICENSE" "$name/README" "$name/THIRD-PARTY-NOTICES.md"
gzip -9n "dist/$name.tar"
(cd dist && sha256sum "$name.tar.gz" | sed 's/\*/ /' > "$name.tar.gz.sha256")
ls -l "dist/$name.tar.gz" "dist/$name/furl"
cat "dist/$name.tar.gz.sha256"
