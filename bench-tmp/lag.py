"""実物の handler で、書きから知らせまでの時間と CPU を、直す前(old)と後(new)で比べる。引数 = old|new 本数 毎秒の書き"""
import importlib.util, os, sys, tempfile, threading, time
sys.path.insert(0, "packages/doeff-events/tests")
from events_test_support import run_scheduled
from doeff import do
from doeff_core_effects import Await, Spawn, Wait
from doeff_events import CloseFileWatch, NextFileChanges, WatchFiles
import asyncio
which, N, RATE = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
if which == "old":
    s = importlib.util.spec_from_file_location("doeff_events._handlers.old_os_files", "bench-tmp/old_os_files.py"); m = importlib.util.module_from_spec(s); s.loader.exec_module(m)
else:
    import doeff_events._handlers.os_files as m
sent, lag, out = {}, [], {}
@do
def reader(w, d):
    while True:
        c = yield NextFileChanges(w)
        if not c.paths: return None
        t = sent.pop(d, None)
        if t: lag.append((time.monotonic() - t) * 1000)
@do
def program(t):
    ws, ts, begin = [], [], time.monotonic()
    for i in range(N):
        d = f"{t}/{i}"; os.mkdir(d); w = yield WatchFiles(d); ws.append((w, d))
    out["start"] = (time.monotonic() - begin) / N * 1000
    for w, d in ws: ts.append((yield Spawn(reader(w, d))))
    yield Await(asyncio.sleep(0.5)); stop = threading.Event()
    def write():
        i = 0
        while not stop.is_set():
            d = ws[i % N][1]; sent.setdefault(d, time.monotonic())
            with open(d + "/f", "a") as f: f.write("x")
            i += 1; time.sleep(1 / RATE)
    if RATE: threading.Thread(target=write, daemon=True).start()
    a = time.process_time(); yield Await(asyncio.sleep(8)); out["cpu"] = (time.process_time() - a) / 8
    stop.set(); yield Await(asyncio.sleep(0.3))
    for w, _ in ws: yield CloseFileWatch(w)
    for x in ts: yield Wait(x)
with tempfile.TemporaryDirectory() as t: run_scheduled(m.os_file_watch_handler()(program(t)))
lag.sort(); q = lambda p: round(lag[min(len(lag) - 1, int(len(lag) * p))]) if lag else "-"
print(f"LAG {which} 本数 {N} 書き/秒 {RATE} core {out['cpu']:.4f} 知らせ 中央 {q(.5)} 95% {q(.95)} 最大 {q(1)} ms ({len(lag)} 件) 見張り 1 本を始める {out['start']:.2f} ms", flush=True)
os._exit(0)
