#!/usr/bin/env bash
# Runs the tests on Linux from a PC with Windows, in Git Bash, without a compiler or anything else on the Linux side: builds them here, against the
# stand-ins that build-linux.sh makes, and runs them in WSL, each test in a process of its own, twelve at once, in memory. Three to four minutes.
#
#   tools/linux/tests.sh [NAME of a test program...]          furl_engine furl_cli furl_backup cli archives codecs formats windows10 images restore inside versions elsewhere server served
#
# NO_AVX2=yes does the same with the build for processors without AVX2. EMULATOR="/mnt/.../qemu-x86_64-static -cpu Nehalem" has the test programs run in an emulator, which knows no other instructions than
# such a processor. That takes many times as long: LIMIT=7200 is how many seconds all of it may take.
# CPUS=0-15 keeps it on these processors of the Linux side: which ones of the PC they are is up to Windows, but it leaves half of a PC with 32 to others.
# LINUX=name says which system of WSL does it. It is not ended afterwards: wsl --terminate NAME. Tests of archives of other kinds need libarchive.so.13
# and 7z.so there, and say so: without these they do not count as failures. LIBRARIES=folder brings them along for a system that has not installed them. A few look for files under the path of this PC, for which a folder with that name is made.
set -euo pipefail
export MSYS_NO_PATHCONV=1 MSYS2_ARG_CONV_EXCL='*'
cd "$(dirname "$0")/../.."
target=x86_64-unknown-linux-gnu stubs=target/linux-libraries into=target processor=x86-64-v3
[ -z "${NO_AVX2:-}" ] || into=target/no-avx2 processor=x86-64-v2
root=$(cygpath -m "$PWD")
[ -e "$stubs/ld-linux-x86-64.so.2.map" ] || LINUX=none ./build-linux.sh --program-only
separator=$'\x1f'
flags=(-C linker=rust-lld -C linker-flavor=ld.lld
    -C "link-arg=-L$root/$stubs" -C "link-arg=$root/$stubs/start.o" -C link-arg=-lloader
    -C link-arg=--dynamic-linker=/lib64/ld-linux-x86-64.so.2 -C link-arg=-znoexecstack
    -C link-arg=--unresolved-symbols=ignore-all) # tests need more of the system than the program, and it is there when they run
encode() { local all; all=$(printf "%s$separator" "$@" "${flags[@]}"); echo "${all%"$separator"}"; }
built=$into/$target/tests.txt
mkdir -p "$into/$target"
CARGO_ENCODED_RUSTFLAGS=$(encode -C target-cpu=$processor) cargo test --no-run --profile sizes --target $target --target-dir $into -p furl-engine -p furl-cli -p furl-backup -p furl-tests \
    --message-format short 2>&1 | tee "$built" | grep -E "^error|warning: unused" || true
# what furl hands over to on a processor without AVX2: a test of the tool tries that
[ -n "${NO_AVX2:-}" ] || CARGO_ENCODED_RUSTFLAGS=$(encode -C target-cpu=x86-64-v2) cargo build -q --profile sizes --target $target --target-dir target/no-avx2 -p furl-cli
grep -q Executable "$built" || { tail -5 "$built"; exit 1; }
system=(); [ -z "${LINUX:-}" ] || system=(-d "$LINUX")
# the script for the other side comes from the end of this file
sed '1,/^exit$/d' "$0" > "$into/$target/tests.sh"
there() { wsl.exe "${system[@]}" -- wslpath -a "$1" | tr -d '\r\0'; }
here=$(there "$root")
[ -z "${LIBRARIES:-}" ] || libraries=$(there "$(cygpath -m "$LIBRARIES")")
python tools/benchlock.py --tests --limit ${LIMIT:-900} -- "$(cygpath -w "$SYSTEMROOT/System32/wsl.exe")" "${system[@]}" -- env ${libraries:+"LIBRARIES=$libraries"} ${EMULATOR:+"EMULATOR=$EMULATOR"} ${CPUS:+taskset -c "$CPUS"} bash "$here/$into/$target/tests.sh" "$here" "$root" "$into" "$@"
exit
# ---- on Linux: tests.sh SOURCES PATH-ON-WINDOWS FOLDER-WITH-THE-PROGRAMS [NAME...]
exec 2>&1 # wsl.exe writes both kinds of output from the same place on if they go to one file, so errors would stand where the results have been
here=$1 windows=${2//\//\\} folder=$3 into=$here/$3/x86_64-unknown-linux-gnu; shift 3 # wsl.exe takes backslashes away
all=(furl_engine furl_cli furl_backup cli archives codecs formats windows10 images restore inside versions elsewhere server served)
[ $# = 0 ] || all=("$@")
# never below /dev: Furl makes no images of anything there
export room=$(mktemp -d /tmp/furl-tests-XXXXXX)
mount -t tmpfs -o size=16g tmpfs "$room" 2>/dev/null || true
trap 'cd /; umount "$room" 2>/dev/null; rm -rf "$room"' EXIT
mkdir "$room/bin" "$room/t"
cp -r "$here"/{crates,docs,third_party,CHANGELOG.md,README.md} "$room/"
for c in furl-engine furl-cli; do
    mkdir -p "$room/crates/$c/$windows\\crates\\$c"
    ln -s ../furl-tests "$room/crates/$c/furl-tests"
done
grep Executable "$into/tests.txt" | sed 's/.*(\(.*\)).*/\1/; s/\\/\//g' | while read -r program; do
    name=$(basename "$program")
    cp "$here/$program" "$room/bin/${name%-*}"
done
cp "$into/sizes/furl" "$room/bin/furl"
[ "$folder" = target/no-avx2 ] || cp "$here/target/no-avx2/x86_64-unknown-linux-gnu/sizes/furl" "$room/bin/furl-no-avx2"
export FURL_PROGRAM=$room/bin/furl
chmod +x "$room"/bin/*
export PATH=$room/bin:$PATH
# Furl looks for 7z.so beside itself first
[ -z "${LIBRARIES:-}" ] || { cp "$LIBRARIES"/*.so* "$room/bin/"; export LD_LIBRARY_PATH=$room/bin; }
for b in "${all[@]}"; do
    case $b in furl_engine) d=furl-engine ;; cli | furl_cli) d=furl-cli ;; *) d=furl-tests ;; esac
    # one that cannot say which tests it has must not pass for one whose tests are all good
    if ! listed=$(cd "$room/crates/$d" && "$room/bin/$b" --list 2>&1) ||
        [ "$(grep -c ': test$' <<< "$listed")" != "$(sed -n 's/^\([0-9]*\) tests*, .*/\1/p' <<< "$listed")" ]; then
        echo "$b does not say which tests it has: ${listed: -500}"
        exit 1
    fi
    sed -n "s/: test\$//p" <<< "$listed" | sed "s|^|$b $d |" >> "$room/list"
done
one() {
    read -r b d t <<< "$1"
    own=$(mktemp -d "$room/t/XXXXXX")
    # one that was not found is none that went well
    if (cd "$room/crates/$d" && TMPDIR=$own timeout ${EMULATOR:+20}600 ${EMULATOR:-} "$room/bin/$b" --exact "$t") > "$own.out" 2>&1 &&
        grep -qE '^test result: ok\. (1 passed; 0 failed; 0|0 passed; 0 failed; 1) ignored' "$own.out"; then
        echo "good $b: $t"
    else
        echo "FAILED $b: $t: $(grep -m 1 -A 3 panicked "$own.out" | tail -n +2 | grep -v RUST_BACKTRACE | tr '\n' ' ' | cut -c1-400)"
    fi
    rm -rf "$own" "$own.out"
}
export -f one
xargs -a "$room/list" -d '\n' -P 12 -I{} bash -c 'one "$1"' _ {} > "$room/out"
grep '^FAILED' "$room/out" | sort
# What needs a library that is not installed here cannot work, which is no fault of Furl. It says so itself: the name of a test says nothing about why it has failed.
excused='^FAILED for want of nothing$'
[ -e "$room/bin/libarchive.so.13" ] || PATH=$PATH:/usr/sbin:/sbin ldconfig -p | grep -q 'libarchive\.so\.13' || excused+='\|^FAILED [^ ]*: [^ ]*: .*need the library libarchive\.so\.13\|^FAILED [^ ]*: behind_a_program: 7z: "7z\.exe" is not an archive'
ls "$room/bin/7z.so" /usr/{lib,libexec,lib64,local/lib}/7zip/7z.so 2> /dev/null | grep -q . || excused+='\|^FAILED [^ ]*: [^ ]*: a\.7z.*This archive is encrypted in a way that Furl does not support'
good=$(grep -c '^good' "$room/out") bad=$(grep -c '^FAILED' "$room/out") wanting=$(grep -c "$excused" "$room/out") count=$(wc -l < "$room/list")
echo "$good of $count passed, $bad failed, of these $wanting for want of a library that is not installed"
[ "$bad" = "$wanting" ] && [ $((good + bad)) = "$count" ]
