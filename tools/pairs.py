"""How much more time one build of a codec takes than another one, to about half a percent, also on a PC that has other things to do.

    python tools/lab.py keep old          before the change, and after it: python tools/lab.py keep new
    python tools/pairs.py old new [--tests runs,lz2.code,...] [--what e,d] [--sets NAME,...] [--levels 2] [--starts 8] [--seconds 10]

e encodes, d decodes (of `sorted` only the sort is undone). The builds are programs of their own: linked into one, or timed one after the other, the
same code has shown differences of up to 19 %. They take turns block by block, in random order, on the same processor, the quietest one there
is at the moment. What counts of a block is the middle one of its ratios, weighted by its time. Both are started anew several times, because where a
program lies in memory can make it a percent quicker or slower for as long as it runs. The interval (95 %) comes from the differences between
starts. A build against itself has to show 0 % within it.

Whole programs are compared by bench/ab.py.
"""
import argparse, ctypes, json, math, os, random, shutil, statistics, subprocess, sys, tempfile, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import benchlock, sets as data

ntdll = ctypes.WinDLL("ntdll")


def idle_times():
    n = os.cpu_count()
    buffer, size = (ctypes.c_longlong * (6 * n))(), ctypes.c_ulong()
    ntdll.NtQuerySystemInformation(8, ctypes.byref(buffer), ctypes.sizeof(buffer), ctypes.byref(size))  # SystemProcessorPerformanceInformation
    return [buffer[6 * i] for i in range(n)]


def quietest():
    """The first thread of the core that has had the least to do, both of its threads together."""
    before = idle_times()
    time.sleep(0.2)
    idle = [b - a for a, b in zip(before, idle_times())]
    cores = [(min(idle[i:i + 2]), sum(idle[i:i + 2]), i) for i in range(0, len(idle), 2)]
    return max(cores)[2]


class Side:
    def __init__(self, exe, o, test, processor):
        command = [exe, "serve", o.picked, "--tests", test, "--processor", str(processor)]
        self.p = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1, creationflags=subprocess.HIGH_PRIORITY_CLASS)
        self.items = []
        for line in self.p.stdout:
            if line.startswith("ready"):
                return
            self.items.append(line)
        sys.exit(f"{exe} has come to an end")

    def do(self, what, i):
        self.p.stdin.write(f"{what} {i}\n")
        self.p.stdin.flush()
        return int(self.p.stdout.readline().split()[0])

    def close(self):
        self.p.stdin.close()
        self.p.wait()


def one_start(o, test, what):
    processor = quietest()
    sides = [Side(x, o, test, processor) for x in random.sample((o.a, o.b), 2)]
    if sides[0].p.args[0] != o.a:
        sides.reverse()
    n = len(sides[0].items)
    if n == 0 or n != len(sides[1].items):
        sys.exit(f"there is nothing to do for {test}, or not the same")
    times = [[[] for _ in range(n)] for _ in sides]
    for i in range(n):  # so that everything is in memory
        [s.do(what, i) for s in sides]
    begin, rounds = time.perf_counter(), 0
    while rounds < 3 or time.perf_counter() - begin < o.seconds / o.starts:
        for i in random.sample(range(n), n):
            for s in random.sample((0, 1), 2):
                times[s][i].append(sides[s].do(what, i))
        rounds += 1
    [s.close() for s in sides]
    weights = [statistics.median(t) for t in times[0]]
    ratios = [statistics.median(math.log(b / a) for a, b in zip(*pair)) for pair in zip(*times)]
    return 100 * sum(w * r for w, r in zip(weights, ratios)) / sum(weights), rounds, n


def trimmed(values):
    cut = len(values) // 5
    return statistics.mean(sorted(values)[cut:len(values) - cut])


def measure(o):
    o.picked = tempfile.mkdtemp(prefix="furl-pairs-")
    try:
        subprocess.run([o.a, "pick", *o.folders, "--to", o.picked, "--tests", o.tests, "--every", str(o.every), "--most", str(o.most)], check=True)
        take_turns(o)
    finally:
        shutil.rmtree(o.picked, ignore_errors=True)


def take_turns(o):
    for test in o.tests.split(","):
        for what in o.what.split(","):
            start = time.perf_counter()
            results = [one_start(o, test, what) for _ in range(o.starts)]
            values = [r[0] for r in results]
            middle, rng = trimmed(values), random.Random(1)
            off = sorted(abs(trimmed(rng.choices(values, k=len(values))) - middle) for _ in range(2000))
            half = off[int(0.95 * len(off))]
            verdict = "no difference to be seen" if abs(middle) <= half else "slower" if middle > 0 else "quicker"
            print(f"{test:12}{'encode' if what == 'e' else 'decode'}  {middle:+6.2f} % +- {half:.2f}   {verdict:26}"
                  f"{o.starts} starts, {results[0][1]} rounds of {results[0][2]} blocks, {time.perf_counter() - start:.0f} s", flush=True)


def main():
    if sys.argv[1:2] == ["--run"]:
        measure(argparse.Namespace(**json.loads(sys.argv[2])))
        return
    a = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument("a")
    a.add_argument("b")
    a.add_argument("--tests", default="runs,sorted,lz2,lz3,quick,samples")
    a.add_argument("--what", default="e,d")
    a.add_argument("--sets", default="sil-webster,sil-mozilla,sil-samba,py,x64,media,wav")
    a.add_argument("--levels", default="2,3")
    a.add_argument("--starts", type=int, default=8)
    a.add_argument("--seconds", type=float, default=8)
    a.add_argument("--every", type=int, default=5, help="of all blocks one in so many")
    a.add_argument("--most", type=int, default=6, help="megabytes for each test")
    o = a.parse_args()
    named = lambda x: x if os.path.exists(x) else os.path.join(data.LAB, "builds", x + ".exe")
    o.a, o.b = named(o.a), named(o.b)
    names = data.chosen(o.sets, data.load(), None)
    o.folders = [f for n in names for level in o.levels.split(",") if os.path.isdir(f := os.path.join(data.LAB, f"{n}-{level}"))]
    o.sets = None
    sys.exit(benchlock.run_alone([sys.executable, os.path.abspath(__file__), "--run", json.dumps(vars(o))], 900, 24.0))


if __name__ == "__main__":
    main()
