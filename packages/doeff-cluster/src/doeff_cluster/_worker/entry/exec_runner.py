"""exec の引き渡しの runner: task の入口(job_entry)が、Program の返した ExecHandoff を受けて exec する、doeff を読み込まない入口。

待ちの子から分かれた入口 B は、待ちの子が読み込んだ module と heap の写しを持つ。B が命令 1 本の終わりを自分の doeff の VM の中で待つと、
写しを命令の終わりまで持ったまま命令の親に残る(本番の task で B の rss 685〜702 MiB・PSS 142〜145 MiB)。fork-server の子は exec する
(読み込んだ image を持つのは server だけ — Android の zygote・python の multiprocessing の forkserver)ので、B は命令を走らせる仕事を
この小さな入口へ exec して渡す:
  待ちの子 ── fork ──▶ A(見張り — warm_watch へ exec)── fork ──▶ B(job_entry)── exec ──▶ この入口 ── 命令(自分の process group)
この入口は標準の module と foundation の process_environ(標準の module だけを読む)だけを読む(warm_watch と同じく -I で起こし、探し道は B の sys.path をそのまま渡す)。pid・session・cgroup・
標準入出力・環境は B の物を継ぐ。命令は自分の process group の先頭として起こし(上限秒と止めで group ごとに止めるため)、標準出力と標準
エラーを log の file へ足し、上限秒を越えたら group へ TERM を送り、猶予の後に KILL を送る。この入口へ届いた TERM(worker の止め — A の
見張りが送る)も同じに命令の group へ渡して止め、結果は書かずに 128 + 15 で終わる(B が既定の扱いで止まった時と同じ — worker は止めた
task の結果を読まない)。命令が終わったら、結末を ProcessRan にして TaskSucceeded の形(job_entry の encode-outcome と同じ base64 の
pickle)で --result の file に置き換えで書き、0 で終わる。結果の届けは worker の heartbeat が file を運ぶ道(job_entry の頭の註)。

結果の綴り: doeff を読み込まないので、TaskSucceeded と ProcessRan の class を読まずに、2 つの class を module と名で引く pickle の op を
直に組む(protocol 2 の GLOBAL・NEWOBJ・BUILD — 凍った dataclass を pickle が組む時と同じ形。読み手の cloudpickle.loads は普通の
pickle.loads)。綴りの形は test(tests/test_exec_handoff.py)が decode-outcome で読み戻して守る。

使い方(job_entry が組む — 手では起こさない): <python> -I [-B] -c BOOT <探し道の JSON> <引き渡しの組の JSON>
"""

import base64
import contextlib
import json
import os
import pickle
import select
import signal
import struct
import subprocess
import sys
import time
from dataclasses import dataclass
from typing import NoReturn

from doeff_cluster._foundation.process_environ import child_environ

# 層 entry の文脈と役の名乗り(DOEFF104)— 隣の warm_watch.py と同じ。
MODULE_TAGS = {"context": "worker", "role": "main"}

# exec した interpreter が最初に走らせる 1 行: B の探し道を据えてから、この入口の main に引き渡しの組を渡す。
BOOT = (
    "import json, sys; sys.path[:] = json.loads(sys.argv[1]); "
    "from doeff_cluster._worker.entry.exec_runner import main; main(sys.argv[2])"
)
# 結果の 2 つの class の在り処(綴りの正本 = shared/intent/remote_model の TaskSucceeded と ProcessRan)。
RESULT_MODULE = "doeff_cluster._shared.intent.remote_model"
# 命令を起こせなかった時の終了 code(shell の「命令が無い」と同じ)。
START_FAILED_CODE = 127
# 止めの合図で終わる時の終了 code(TERM の既定の扱いと同じ 128 + 15)。
STOPPED_CODE = 128 + signal.SIGTERM
# log の末尾を読む時に file の後ろから読む byte の上限(字数 × 4 = UTF-8 の最長)。
TAIL_BYTES_PER_CHAR = 4


@dataclass(frozen=True)
class RunPlan:
    """引き渡しの組(job_entry が ExecHandoff と --result から綴る): argv・cwd・env(重ねる環境変数)・env_drop(落とす名)・
    timeout_seconds(None = 上限なし)・stop_grace_seconds・log_path・tail_chars は ExecHandoff と同じ・result_path = 結果を書く file。"""

    argv: tuple[str, ...]
    cwd: str
    env: dict[str, str]
    env_drop: tuple[str, ...]
    timeout_seconds: float | None
    stop_grace_seconds: float
    log_path: str
    tail_chars: int
    result_path: str


def plan_text(plan: RunPlan) -> str:
    """引き渡しの組を exec の引数 1 つ(JSON)に綴るため。"""
    return json.dumps(
        {
            "argv": list(plan.argv),
            "cwd": plan.cwd,
            "env": plan.env,
            "envDrop": list(plan.env_drop),
            "timeoutSeconds": plan.timeout_seconds,
            "stopGraceSeconds": plan.stop_grace_seconds,
            "logPath": plan.log_path,
            "tailChars": plan.tail_chars,
            "resultPath": plan.result_path,
        },
        ensure_ascii=False,
    )


def plan_of(text: str) -> RunPlan:
    """exec の引数の JSON を引き渡しの組に読むため(綴るのは同じ module の plan_text だけ — 形が違えば欄の名を挙げて落ちる)。"""
    match json.loads(text):
        case {
            "argv": [*argv],
            "cwd": str(cwd),
            "env": dict(env),
            "envDrop": [*env_drop],
            "timeoutSeconds": None | int() | float() as timeout,
            "stopGraceSeconds": int() | float() as grace,
            "logPath": str(log_path),
            "tailChars": int(tail_chars),
            "resultPath": str(result_path),
        } if all(isinstance(word, str) for word in (*argv, *env_drop, *env, *env.values())):
            return RunPlan(
                argv=tuple(argv),
                cwd=cwd,
                env=dict(env),
                env_drop=tuple(env_drop),
                timeout_seconds=None if timeout is None else float(timeout),
                stop_grace_seconds=float(grace),
                log_path=log_path,
                tail_chars=tail_chars,
                result_path=result_path,
            )
        case other:
            raise ValueError(f"引き渡しの組の形が違う: {sorted(other) if isinstance(other, dict) else type(other).__name__}")


def run_argv(plan: RunPlan) -> tuple[str, ...]:
    """B が exec する命令を組むため: B と同じ interpreter を -I(と、B が -B なら -B)で起こし、B の探し道と引き渡しの組を渡す。"""
    flags = ("-I", *(("-B",) if sys.flags.dont_write_bytecode else ()))
    return (interpreter(), *flags, "-c", BOOT, json.dumps(sys.path), plan_text(plan))


def interpreter() -> str:
    """B の python の interpreter の path を引くため: `hy -m` で起きた B の sys.executable は hy の script を指す(python の旗 -I を
    読めない)ので、venv(sys.prefix)の bin/python が在ればそれを、無ければ sys.executable を使う(待ちの子から分かれた B は python)。"""
    venv_python = os.path.join(sys.prefix, "bin", "python")
    return venv_python if os.path.isfile(venv_python) else sys.executable


@dataclass(frozen=True)
class Ran:
    """命令 1 本の結末(ProcessRan の欄と同じ — 綴る前の値): rc・timed_out・seconds・start_error(None = 起こせた)・stopped = 止めを
    受けて命令を止めた(結果を書かない)。"""

    rc: int
    timed_out: bool
    seconds: float
    start_error: str | None
    stopped: bool = False


@dataclass(frozen=True)
class EnvValue:
    """重ねる環境変数 1 つ(foundation の process_environ の NamedValue の形)。"""

    name: str
    value: str


def command_environ(plan: RunPlan) -> dict[str, str]:
    """命令の環境を組むため: この process の環境(B の環境 — 頼みの env)から env_drop の型に当たる名を落とし、env を重ねる(生の環境の
    読みは foundation の 1 か所 — process_environ の child_environ。doeff の RunProcess の env-mode EXTEND・env-drop と同じ規則)。"""
    return child_environ(plan.env_drop, tuple(EnvValue(name, value) for name, value in plan.env.items()))


class StopFlag:
    """この入口へ届いた TERM(worker の止め)を覚える部品(signal の扱いから呼ばれ、待ちの loop が読む)。"""

    def __init__(self) -> None:
        """まだ止めを受けていない状態で作るため。"""
        self.asked = False

    def __call__(self, _signum: int, _frame: object) -> None:
        """TERM を受けた印を立てるため(起こしの pipe が待ちの select を起こし、loop が命令の group へ渡す)。"""
        self.asked = True


@dataclass(frozen=True)
class Wakeups:
    """合図の起こし: read_fd = SIGCHLD と TERM の届いた印が溜まる pipe の読み口(signal.set_wakeup_fd — 待ちは sleep で刻まず、
    この fd の select で命令の終わりか止めか上限の早い方まで眠る)・stop = 止めの印。"""

    read_fd: int
    stop: StopFlag


def wakeups() -> Wakeups:
    """命令を起こす前に起こしの pipe と SIGCHLD・TERM の扱いを据えるため(起こした直後に終わった命令の SIGCHLD を落とさない)。"""
    read_fd, write_fd = os.pipe()
    os.set_blocking(read_fd, False)
    os.set_blocking(write_fd, False)
    signal.set_wakeup_fd(write_fd, warn_on_full_buffer=False)
    stop = StopFlag()
    signal.signal(signal.SIGCHLD, _ignored)
    signal.signal(signal.SIGTERM, stop)
    return Wakeups(read_fd=read_fd, stop=stop)


def _ignored(_signum: int, _frame: object) -> None:
    """SIGCHLD の扱い(何もしない — 届いた印は起こしの pipe に溜まり、待ちの select を起こす)。"""


def group_signalled(pid: int, signum: int) -> None:
    """命令の process group(先頭 = 命令の pid)へ合図を送るため(もう居なければ何もしない)。"""
    with contextlib.suppress(ProcessLookupError):
        os.killpg(pid, signum)


def waited(child: subprocess.Popen[bytes], seconds: float, wake: Wakeups, stoppable: bool) -> int | None:
    """命令の終わりを seconds まで待つため(stoppable なら、止めを受けた時にも戻る)。答え = 終了 code(まだ終わっていなければ None)。
    眠るのは起こしの pipe の select だけ(SIGCHLD・TERM・期限で起きる)。"""
    deadline = time.monotonic() + seconds
    while True:
        code = child.poll()
        if code is not None:
            return code
        left = deadline - time.monotonic()
        if left <= 0 or (stoppable and wake.stop.asked):
            return None
        select.select([wake.read_fd], [], [], None if left == float("inf") else left)
        with contextlib.suppress(BlockingIOError):
            while os.read(wake.read_fd, 512):
                pass


def stopped(child: subprocess.Popen[bytes], grace: float, wake: Wakeups) -> int:
    """命令の group へ TERM を送り、猶予の内に終わらなければ KILL を送って、終了 code を回収するため。"""
    group_signalled(child.pid, signal.SIGTERM)
    code = waited(child, grace, wake, False)
    if code is not None:
        return code
    group_signalled(child.pid, signal.SIGKILL)
    return child.wait()


def ran(plan: RunPlan, wake: Wakeups, log: int) -> Ran:
    """命令を自分の process group の先頭として起こし(標準入力は空・標準出力と標準エラーは log へ)、上限秒か止めまで待つため。上限を
    越えたら止めて timed_out を真にする。止めを受けた時は命令を止めてから終了 code を返す(呼び手が結果を書かずに終わる)。"""
    started = time.monotonic()
    try:
        child = subprocess.Popen(
            plan.argv,
            cwd=plan.cwd,
            env=command_environ(plan),
            stdin=subprocess.DEVNULL,
            stdout=log,
            stderr=log,
            process_group=0,
        )
    except OSError as error:
        detail = f"{type(error).__name__}: {error}"
        os.write(log, f"exec_runner: 命令を起こせない: {detail}\n".encode())
        return Ran(rc=START_FAILED_CODE, timed_out=False, seconds=0.0, start_error=detail)
    limit = float("inf") if plan.timeout_seconds is None else plan.timeout_seconds
    ended = waited(child, limit, wake, True)
    asked = ended is None and wake.stop.asked
    code = stopped(child, plan.stop_grace_seconds, wake) if ended is None else ended
    return Ran(rc=code, timed_out=ended is None and not asked, seconds=round(time.monotonic() - started, 1), start_error=None,
               stopped=asked)


def log_tail(path: str, chars: int) -> str:
    """log の末尾 chars 字を読むため(大きな log も後ろの数 KB だけ読む — 読めなければ空)。"""
    if chars == 0:
        return ""
    try:
        with open(path, "rb") as handle:
            handle.seek(0, os.SEEK_END)
            size = handle.tell()
            handle.seek(max(0, size - chars * TAIL_BYTES_PER_CHAR))
            data = handle.read()
    except OSError:
        return ""
    return data.decode("utf-8", errors="replace")[-chars:]


def _text(word: str) -> bytes:
    """pickle の BINUNICODE の op(字の値 1 つ)。"""
    data = word.encode("utf-8", errors="surrogatepass")
    return b"X" + struct.pack("<I", len(data)) + data


def _primitive(value: object) -> bytes:
    """pickle の op の列(None・bool・int・float・str・str の tuple の値 1 つ — memo を使わない)。"""
    if value is None:
        return pickle.NONE
    if isinstance(value, bool):
        return pickle.NEWTRUE if value else pickle.NEWFALSE
    if isinstance(value, int):
        return b"I" + str(value).encode("ascii") + b"\n"
    if isinstance(value, float):
        return b"G" + struct.pack(">d", value)
    if isinstance(value, str):
        return _text(value)
    if isinstance(value, tuple):
        return pickle.MARK + b"".join(_primitive(item) for item in value) + pickle.TUPLE
    raise TypeError(f"結果の欄の値の型が綴れない: {type(value).__name__}")


def _instance(name: str, fields: tuple[tuple[str, bytes], ...]) -> bytes:
    """凍った dataclass の値 1 つの pickle の op(class を module と名で引き、空の tuple で作り、欄の dict を BUILD で置く — pickle が凍った
    dataclass を組む時と同じ形。読み手は __setstate__ の無い class の __dict__ へ直に置くので、凍っていても組める)。"""
    head = pickle.GLOBAL + f"{RESULT_MODULE}\n{name}\n".encode("ascii") + pickle.EMPTY_TUPLE + pickle.NEWOBJ
    state = pickle.EMPTY_DICT + pickle.MARK + b"".join(_text(key) + op for key, op in fields) + pickle.SETITEMS
    return head + state + pickle.BUILD


def succeeded_blob(plan: RunPlan, result: Ran, tail: str) -> str:
    """結末を TaskSucceeded(ProcessRan(…)) の base64 の pickle(job_entry の encode-outcome と同じ形)に綴るため。"""
    process_ran = _instance(
        "ProcessRan",
        (
            ("argv", _primitive(plan.argv)),
            ("rc", _primitive(result.rc)),
            ("timed_out", _primitive(result.timed_out)),
            ("tail", _primitive(tail)),
            ("seconds", _primitive(result.seconds)),
            ("log", _primitive(plan.log_path)),
            ("start_error", _primitive(result.start_error)),
        ),
    )
    whole = pickle.PROTO + b"\x02" + _instance("TaskSucceeded", (("value", process_ran),)) + pickle.STOP
    return base64.b64encode(whole).decode("ascii")


def write_replacing(path: str, text: str) -> None:
    """別名に書いてから置き換える(書きかけを worker に読ませない — job_entry の WriteText :replace と同じ)。"""
    temporary = f"{path}.tmp-{os.getpid()}"
    with open(temporary, "w", encoding="ascii") as handle:
        handle.write(text)
    os.replace(temporary, path)


def run_plan(plan: RunPlan) -> int:
    """引き渡しの組の命令を走らせ、終われば結果を書いて 0 を、止めを受けたら結果を書かずに STOPPED_CODE を返すため。"""
    wake = wakeups()
    os.makedirs(os.path.dirname(plan.log_path) or ".", exist_ok=True)
    log = os.open(plan.log_path, os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o644)
    try:
        result = ran(plan, wake, log)
    finally:
        os.close(log)
    if result.stopped:
        print(f"exec_runner: 止めを受けて命令を止めた(rc {result.rc})— 結果は書かない", file=sys.stderr, flush=True)
        return STOPPED_CODE
    write_replacing(plan.result_path, succeeded_blob(plan, result, log_tail(plan.log_path, plan.tail_chars)))
    print(
        f"exec_runner: 命令が終わった rc={result.rc} timed-out={result.timed_out} seconds={result.seconds}",
        file=sys.stderr,
        flush=True,
    )
    return 0


def main(text: str) -> NoReturn:
    """exec した runner の入口(BOOT が呼ぶ): 引き渡しの組を読んで走らせ、その code で終わる。"""
    code = run_plan(plan_of(text))
    sys.stdout.flush()
    sys.stderr.flush()
    os._exit(code)
