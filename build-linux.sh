#!/usr/bin/env bash
# Builds furl for Linux (x86-64) and puts what people get into dist/: furl-<version>-linux-x64.tar.gz, with its checksum beside it. Nothing is
# published. Runs on any Linux and in the Git Bash of Windows. All it needs is Rust (https://rustup.rs): no C compiler, no Linux on Windows.
#
#   ./build-linux.sh                  the package
#   ./build-linux.sh --program-only   only the program, target/x86_64-unknown-linux-gnu/release/furl
#
# In the end the program packs and unpacks itself, on Windows with WSL if that is installed: LINUX=name says which of the systems there does it, or none.
#
# The program works on every Linux with glibc 2.17 or newer (all large distributions since 2014), whatever the one has that it is built on: it is linked
# against stand-ins of the system's libraries, made from tools/linux/glibc-2.17.txt.
set -euo pipefail
export MSYS_NO_PATHCONV=1 MSYS2_ARG_CONV_EXCL='*' # or Git Bash would turn paths of Linux into some of Windows
cd "$(dirname "$0")"
target=x86_64-unknown-linux-gnu
fail() { echo "build-linux.sh: $*" >&2; exit 1; }
# as programs of Windows want them
native() { if command -v cygpath >/dev/null; then cygpath -m "$1"; else echo "$1"; fi; }

version=$(sed -n 's/^version = "\([0-9]*\.[0-9]*\.[0-9]*\)".*/\1/p' Cargo.toml | head -1)
[ -n "$version" ] || fail "no version in Cargo.toml"
command -v cargo >/dev/null || fail "there is no cargo; https://rustup.rs has it"
channel=$(sed -n 's/^channel = "\(.*\)"/\1/p' rust-toolchain.toml)
rustup target list --installed --toolchain "$channel" 2>/dev/null | grep -qx "$target" || rustup target add --toolchain "$channel" "$target"
sysroot=$(rustc --print sysroot | tr -d '\r')
host=$(rustc -vV | tr -d '\r' | sed -n 's/^host: //p')
linker=$sysroot/lib/rustlib/$host/bin/rust-lld
[ -e "$linker" ] || linker=$linker.exe
[ -e "$linker" ] || fail "this toolchain has no rust-lld"

# ---- the stand-ins: libraries with the right names and versions, and nothing in them
root=$(native "$PWD")
stubs=target/linux-libraries
rm -rf "$stubs" && mkdir -p "$stubs"
compile() { rustc --crate-name part --target "$target" --emit=obj -C panic=abort -o "$2" "$1"; }
awk -v folder="$stubs" '
    /^#/ || /^$/ { next }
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
    [ "$name" != ld-linux-x86-64 ] || name=libloader
    "$linker" -flavor gnu -shared -soname "$library" --version-script="$stubs/$library.map" -o "$stubs/$name.so" "$stubs/$library.o"
done < "$stubs/list"
compile tools/linux/start.rs "$stubs/start.o"

# ---- the program
# Messages about mistakes name the source file that they come from. Where that lies on this PC, with the name of its user, is nobody's business.
separator=$'\x1f'
flags=(-C target-cpu=x86-64-v3 -C linker=rust-lld -C linker-flavor=ld.lld
    -C "link-arg=-L$root/$stubs" -C "link-arg=$root/$stubs/start.o" -C link-arg=-lloader
    -C link-arg=--dynamic-linker=/lib64/ld-linux-x86-64.so.2 -C link-arg=-znoexecstack
    "--remap-path-prefix=$(native "$HOME")=~" "--remap-path-prefix=$root=.")
[ "$root" = "$PWD" ] || flags+=("--remap-path-prefix=$(cygpath -w "$HOME")=~" "--remap-path-prefix=$(cygpath -w "$PWD")=.")
encoded=$(printf "%s$separator" "${flags[@]}")
CARGO_ENCODED_RUSTFLAGS=${encoded%"$separator"} cargo build --release --locked --target "$target" -p furl-cli
program=target/$target/release/furl
name=$(basename "$HOME")
if grep -aqF "$(native "$HOME")" "$program" || grep -aqF "$root" "$program" || grep -aqF "/$name/" "$program"; then
    fail "$program contains paths of this PC"
fi

# ---- whether it works
try=target/linux-try
rm -rf "$try" && mkdir -p "$try" && cp "$program" LICENSE "$try"
steps='./furl a try.furl furl LICENSE -q && ./furl t try.furl -q && ./furl x try.furl -o out -q && cmp furl out/furl && cmp LICENSE out/LICENSE'
if [ "$(uname -s)" = Linux ]; then
    (cd "$try" && sh -c "$steps") || fail "the program does not work"
elif [ "${LINUX:-}" != none ] && wsl.exe ${LINUX:+-d "$LINUX"} -e true >/dev/null 2>&1; then
    wsl.exe ${LINUX:+-d "$LINUX"} --cd "$root/$try" -e sh -c "$steps" || fail "the program does not work"
else
    echo "build-linux.sh: there is no Linux here, so nobody has tried the program" >&2
fi
rm -rf "$try"
[ "${1:-}" != --program-only ] || { ls -l "$program"; exit 0; }

# ---- what people get
name=furl-$version-linux-x64
rm -rf "dist/$name" "dist/$name.tar.gz" "dist/$name.tar.gz.sha256" && mkdir -p "dist/$name"
cp "$program" "dist/$name/furl"
cp LICENSE "dist/$name/LICENSE"
cp THIRD-PARTY-NOTICES.md "dist/$name/THIRD-PARTY-NOTICES.md"
sed "s/{version}/$version/g" tools/linux/README.txt > "dist/$name/README"
sed -i 's/\r$//' "dist/$name/"{LICENSE,THIRD-PARTY-NOTICES.md,README}
# The same files give the same archive: no names of users, no times but that of the commit. Windows does not know which files are programs.
when=${SOURCE_DATE_EPOCH:-$(git log -1 --format=%ct 2>/dev/null || date +%s)}
pack=(tar --format=ustar --owner=0 --group=0 --numeric-owner --mtime="@$when" -C dist)
"${pack[@]}" --mode=755 -cf "dist/$name.tar" --no-recursion "$name" "$name/furl"
"${pack[@]}" --mode=644 -rf "dist/$name.tar" "$name/LICENSE" "$name/README" "$name/THIRD-PARTY-NOTICES.md"
gzip -9n "dist/$name.tar"
(cd dist && sha256sum "$name.tar.gz" | sed 's/\*/ /' > "$name.tar.gz.sha256")
ls -l "dist/$name.tar.gz" "dist/$name/furl"
cat "dist/$name.tar.gz.sha256"
