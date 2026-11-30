"""job と worker の間に挟む見張り。job の子孫を引き取り、止める時・worker が消えた時・job が終わった時に片づけてから終わる。

worker は shim を新しい session(process group の先頭)として起動し、stdin をパイプでつなぐ。shim は job を同じ group の中で起動する。
shim は job を起こす前に自分を子孫の引き取り手にする(Linux の PR_SET_CHILD_SUBREAPER — #2940 の 2 段目)。job が別の session・process
group で起こした孫も、親が死ぬと PID 1 ではなく shim の子になる。shim の子の回収は main thread だけが行い(job が走っている間に引き取った
子が終われば、その場で回収する — zombie を溜めない)、job の終了コードは回収した時の status から読む。
3 つの道は、どれも main thread の同じ片づけ(settled)を 1 度だけ通ってから、job と同じ終了コードで終わる — 「shim が終わる ⇒ job の
子孫は 0」(条 C4b — packages/doeff-cluster/architecture.hy):
  (a) 止めの合図(worker が group へ送る TERM): 期限 = 合図 + 猶予(argv の 1 つ目 — worker の方針から worker/core/shim_timing の
      shim-spans が導く)を記し、job の終わりか期限の早い方まで待つ。
  (b) worker の消失(stdin の EOF — worker の kill -9 を含む): group へ TERM を送り(shim 自身にも届いて (a) と同じ期限が付く)、(a) と
      同じに待つ。worker の KILL は来ないので、shim が最後までやり切る。EOF を見る thread は合図を送るだけで回収しない。
      --orphan-seconds <秒> の時(退きの寿命 retired-ms を宣言した handoff の service)は、消失を「後継の分からない
      退き」として扱う: 止めの合図を送らず、job へ退く知らせの行 RETIRED-LINE を中継し、job が自分で終わるのを <秒> まで待つ(越えたら
      group へ TERM — (a) と同じ期限と片づけ)。worker の世代の入れ替え(drain で旧い世代の process を退かせ、寿命の上限まで回す)と、
      worker の落ちとで、job の寿命を変えない。待つ間も shim が job の親で、(c) の片づけを通ってから終わる(条 C4b は変わらない)。
  (c) job が自分で終わった: すぐ片づける(job が残した子孫 — 別の session の daemon を含む — も止める)。
片づけ: /proc を走査して PPid が shim の process を KILL → waitpid(-1, WNOHANG) で回収、を子が 0 になり waitpid が ECHILD を返すまで
繰り返す(KILL した子の子は shim に引き取られ、次の周で見つかる。期限までに終わらなかった job もここで KILL する)。走査・KILL・回収は
main thread でこの順に行う — 死んだ子は回収するまで zombie として pid を占めるので、pid の再利用で無関係な process を殺さない。
group へは KILL を送らない: shim 自身が group の先頭で、KILL は shim も止める(引き取った子孫には KILL の周で全部届く)。
引き取りを使えない時(Linux 以外・libc に prctl が無い・/proc を読めない — 部品 become_subreaper の答え。検は「使えない」と答える部品を
渡す): 理由を stderr に 1 行出し、今までの動き(process group への合図だけ)で続ける — 別の session の孫は止められない。期限を過ぎても
job が終わらなければ group へ KILL を送る(shim 自身も止まる)。
残る穴: shim 自身が外から KILL された時(worker の停止の猶予の後の KILL・手の kill -9)は、引き取った子孫が PID 1 へ逃げる。
macOS には親の死を子へ知らせる仕組み(Linux の PR_SET_PDEATHSIG)が無いので、worker の消失はパイプの EOF で知る。

job の出力(#3714): --stamp-lines の時は、job の stdout・stderr(worker が同じ log の file へ向けた物)を pipe で受け、1 行ごとに壁の
時計の刻の頭を付けて log へ書く(部品 worker/entry/line_stamp — 待ちの子から分かれた子 A と同じ部品)。環境に送り先(DOEFF_JOB_LOG_OTLP)
が在れば、同じ行を OTLP/HTTP の logs としても送る(job の write は止めない)。旗が無ければ、job の出力は
worker の向け替えのまま(入口の検め — worker が stdout の行を読んで判じる)。

退きの知らせ(#3672): --notice-env <名> の時は、job へ知らせの pipe の読み口を継がせ(fd の番号を環境変数 <名> で渡す — 宿の契約
HOST-CONTRACT の notice-env)、worker が標準入力へ書いた行(入れ替えで退く・その取り消し — worker/protocol/process_host の
retirement-line)をそのまま pipe へ中継する。行の中身は読まない(語を読むのは job の中の答え手)。job が pipe を閉じた・終わった後の
行は捨てる。旗が無ければ(入口の検め・待ちの子から分かれた子)標準入力の行は読み捨てる。標準入力の EOF は今までどおり (b) の道。

使い方: python -m doeff_cluster._worker.entry.shim <猶予秒> [--stamp-lines] [--notice-env <名>] [--orphan-seconds <秒>] -- <job の命令…>
(#2028 でここへ移した —
旧い path の doeff_cluster.shim は #2113 で消し、worker が送る名もこの名にした)
"""

import contextlib
import ctypes
import os
import select
import signal
import socket
import subprocess
import sys
import threading
import time
from collections.abc import Callable
from dataclasses import dataclass, replace
from io import BufferedReader
from types import FrameType

from doeff_cluster._foundation.process_environ import child_environ, named_environ
from doeff_cluster._worker.entry.line_stamp import (
    JOB_LOG_ENV_NAMES,
    OutputLines,
    RawLines,
    job_log_plan,
    stamped_lines,
)
from doeff_lifeline._watch import Group, Single, Target, signalled, watched_until_eof

# 層 entry の文脈と役の名乗り(DOEFF104・#2031)— 隣の入口 job_entry.hy と同じ。module は移さない(本番の worker が
# 版をまたいで名前で読む)。
MODULE_TAGS = {"context": "worker", "role": "main"}

# prctl の option の番号(linux/prctl.h の PR_SET_CHILD_SUBREAPER)— 子孫の引き取り手になる。
PR_SET_CHILD_SUBREAPER = 36
# 片づけの周の間の待ち(秒): KILL を届けた周は、子が死に切るのを短く待つ。届けられなかった周(残る子が KILL を受け付けない — 別の uid の
# setuid の子など)は、走査を詰めて CPU を使い切らないよう長く待つ(その子が自分で終わるのを待つ)。
SWEEP_PAUSE_SECONDS = 0.001
SWEEP_IDLE_SECONDS = 0.05
# worker の消失を退きとして扱う時に job の知らせの pipe へ書く 1 行(worker/protocol/process_host の retirement-line が Retired に書く行と同じ
# 綴り — 語は stop-reason-word の 1 か所。この入口は Hy の層を読み込まないので写しを置き、tests/test_shim_orphan.py が突き合わせる)。
RETIRED_LINE = b"retired\n"
# 持ち主の socket の答えの行(ADR-DOE-CLUSTER-007 R1): 引き取った・断った。引き取った行は doeff-core-effects の TakeWarmChild が読む
# TAKE-ACCEPTED と同じ綴り(この入口は Hy の層を読み込まないので写しを置き、tests/test_shim_owner_socket.py が突き合わせる)。
TOOK_LINE = b"took\n"
REFUSED_LINE = b"refused\n"
# 持ち主の socket の待ち受けを始めた時に標準エラーへ書く行の頭(後ろに path)。
OWNER_LISTENING = "shim: 持ち主の socket で待ち受けを始めた"
# 引き取りの接続が最初の行を送るまで待つ上限(秒)— 行を送らない接続で受けの thread を止めない。
TAKE_SECONDS = 5.0


@dataclass(frozen=True)
class Adopting:
    """子孫の引き取りが効いている — 片づけで別の session の孫まで止められる。"""


@dataclass(frozen=True)
class NotAdopting:
    """子孫の引き取りを使えない — reason = 理由(stderr の 1 行に載せる)。止めは process group への合図だけ。"""

    reason: str


Adoption = Adopting | NotAdopting


@dataclass(frozen=True)
class NoticeRelay:
    """退きの知らせの中継の口(#3672): env_name = job へ読み口の fd の番号を渡す環境変数の名・read_fd = job へ継がせる読み口(shim は job を
    起こした後に自分の写しを閉じる)・write_fd = shim が標準入力の行を書く口。"""

    env_name: str
    read_fd: int
    write_fd: int


@dataclass(frozen=True)
class NoticeVariable:
    """job へ足す環境変数 1 つ(知らせの pipe の印 — name = 環境変数の名・value = <fd の番号>:<pipe の inode>)。"""

    name: str
    value: str


@dataclass(frozen=True)
class ShimFlags:
    """猶予と「--」の間の旗の読み: stamp_lines = job の出力の 1 行ごとに刻を付けるか・notice_env = 知らせの pipe の fd を渡す環境変数の名
    (None = 中継しない)・orphan_seconds = worker の消失の後に job が自分で終わるのを待つ秒(None = 消失ですぐ止める — 頭の註の (b))・
    owner_socket = 持ち主の socket の path(None = 標準入力だけが持ち主 — 頭の註の持ち主の受け渡し)・exit_path = 終了コードを置き換えで
    書く file(None = 書かない — 起こした worker が回収して読む)。"""

    stamp_lines: bool
    notice_env: str | None
    orphan_seconds: float | None = None
    owner_socket: str | None = None
    exit_path: str | None = None


def open_relay(env_name: str) -> NoticeRelay:
    """知らせの pipe を作るため(読み口だけを job へ継がせる — os.pipe の口は継がない設定で作られ、Popen の pass_fds が読み口だけを継がせる)。
    書き口は待たない口にする: 知らせを読まない job(答え手を組まない古い job・AwaitRetirement を一度も問わない job)で pipe(約 64 KiB)が
    満ちても、標準入力を読む thread(watch_parent)が止まらず、worker の消失(標準入力の EOF)を読める。"""
    read_fd, write_fd = os.pipe()
    os.set_blocking(write_fd, False)
    return NoticeRelay(env_name=env_name, read_fd=read_fd, write_fd=write_fd)


def notice_variable(relay: NoticeRelay) -> NoticeVariable:
    """job へ渡す知らせの pipe の印を作るため(入れ物 shim と待ちの子から分かれた service が同じ綴りで渡す)。値は <fd の番号>:<pipe の
    inode>(環境変数は job の子孫にも継がれるので、受け手は fd が同じ pipe の時だけ読む — foundation/notice_pipe の open-notice-box)。"""
    return NoticeVariable(name=relay.env_name, value=f"{relay.read_fd}:{os.fstat(relay.read_fd).st_ino}")


@dataclass(frozen=True)
class Harvest:
    """終わった子を待たずに回収した結果: job_code = 回収した中に job が居ればその終了コード(signal で終わったなら負・居なければ None)・
    childless = 回収の後に子が 1 つも無い(waitpid が ECHILD を返した)。"""

    job_code: int | None
    childless: bool


class StopClock:
    """止めの期限(time.monotonic の秒)。TERM の handler だけが記す(Python の signal handler は main thread で走る)— 最初の合図の期限
    だけが効き、2 度目の合図で延びない。"""

    def __init__(self, grace: float) -> None:
        """止めの合図から job を待つ猶予(秒)を持ち、期限の無い(止めが始まっていない)状態で始めるため。"""
        self.grace = grace
        self._mut_deadline: float | None = None

    def begin(self, _signum: int, _frame: FrameType | None) -> None:
        """TERM の handler: 止めが始まった時刻から期限を記すため(main thread の待ちが読む)。"""
        if self._mut_deadline is None:
            self._mut_deadline = time.monotonic() + self.grace

    def deadline(self) -> float | None:
        """main thread の待ちが読む期限(止めが始まっていなければ None)を返すため。"""
        return self._mut_deadline


def become_subreaper() -> Adoption:
    """この process を子孫の引き取り手にする(job を起こす前に呼ぶ)。片づけは /proc の走査と libc の prctl に頼るので、どちらかが無ければ
    使えないと答える(OS の名では判じない)。"""
    if not os.path.exists("/proc/self/stat"):
        return NotAdopting("/proc を読めない")
    try:
        prctl = ctypes.CDLL(None, use_errno=True).prctl
    except (AttributeError, OSError) as missing:
        return NotAdopting(f"libc の prctl を読めない: {missing}")
    prctl.argtypes = (ctypes.c_int, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong, ctypes.c_ulong)
    prctl.restype = ctypes.c_int
    if prctl(PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) != 0:
        return NotAdopting(f"prctl(PR_SET_CHILD_SUBREAPER) が errno {ctypes.get_errno()} で断った")
    return Adopting()


def signal_wakeups() -> int:
    """TERM と SIGCHLD(子の終わり)が来たら読める fd を作り、その読む側を返す — main thread の待ち(select)を signal で起こすため。
    SIGCHLD は SIG_IGN にしない(子を回収できなくなる)— 起こすだけの handler を置く。"""
    readable, writable = os.pipe()
    os.set_blocking(readable, False)
    os.set_blocking(writable, False)
    signal.set_wakeup_fd(writable, warn_on_full_buffer=False)
    signal.signal(signal.SIGCHLD, lambda _signum, _frame: None)
    return readable


def drained(wake: int) -> None:
    """起こしの fd に溜まった印を読み捨てる(何が起きたかは、読み捨てた後に状態から読む)。"""
    with contextlib.suppress(BlockingIOError):
        while os.read(wake, 512):
            pass


def harvested(job: int) -> Harvest:
    """終わった子(引き取った孫を含む)を待たずに全部回収する — 回収は main thread だけが行う。"""
    job_code: int | None = None
    while True:
        try:
            pid, status = os.waitpid(-1, os.WNOHANG)
        except ChildProcessError:
            return Harvest(job_code=job_code, childless=True)
        if pid == 0:
            return Harvest(job_code=job_code, childless=False)
        if pid == job:
            job_code = os.waitstatus_to_exitcode(status)


def awaited(job: int, clock: StopClock, wake: int, leads_group: bool) -> int | None:
    """job の終わりか止めの期限の早い方まで待つ(main thread)。待つ間に終わった子はその場で回収する。答え = job の終了コード(期限が
    先なら None)。group の先頭でない shim は、止めが始まったら job へ TERM を回す(先頭なら合図は group で job にも届いている)。"""
    forwarded = leads_group
    while True:
        drained(wake)
        harvest = harvested(job)
        if harvest.job_code is not None:
            return harvest.job_code
        if harvest.childless:
            raise RuntimeError(f"shim: job {job} を回収する前に子が居なくなった")
        deadline = clock.deadline()
        if deadline is not None and not forwarded:
            os.kill(job, signal.SIGTERM)
            forwarded = True
        left = None if deadline is None else deadline - time.monotonic()
        if left is not None and left <= 0:
            return None
        select.select([wake], [], [], left)


def parent_of(pid: int) -> int | None:
    """/proc/<pid>/stat の PPid(読めない = もう居ない process は None)。comm に空白と括弧が入りうるので、最後の「)」の後を読む。"""
    try:
        with open(f"/proc/{pid}/stat", "rb") as handle:
            stat = handle.read()
    except OSError:
        return None
    return int(stat.rsplit(b")", 1)[1].split()[1])


def children_of(parent: int) -> tuple[int, ...]:
    """PPid が parent の process を /proc の走査で並べる(名前・session・group・環境では探さない)。"""
    return tuple(
        pid
        for pid in (int(name) for name in os.listdir("/proc") if name.isdigit())
        if parent_of(pid) == parent
    )


def killed(pid: int) -> bool:
    """片づけの KILL を自分の子 1 つへ送るため。答え = 届けたか(KILL を受け付けない子 — 別の uid の setuid の子など — は False)。"""
    try:
        os.kill(pid, signal.SIGKILL)
    except PermissionError:
        return False
    return True


def swept(job: int, job_code: int | None) -> int:
    """片づけ(引き取りが効いている時): PPid が自分の process を KILL して回収する周を、子が 0 になり waitpid が ECHILD を返すまで
    繰り返す。走査 → KILL → 回収はこの順(回収するまで死んだ子は zombie で pid を占める — 再利用された pid を殺さない)。
    job_code = 待ちの間に回収した job の終了コード(期限が先なら None — job もここで KILL して回収する)。答え = job の終了コード。"""
    me = os.getpid()
    code = job_code
    while True:
        delivered = [pid for pid in children_of(me) if killed(pid)]
        harvest = harvested(job)
        code = code if harvest.job_code is None else harvest.job_code
        if harvest.childless:
            break
        time.sleep(SWEEP_PAUSE_SECONDS if delivered else SWEEP_IDLE_SECONDS)
    if code is None:
        raise RuntimeError(f"shim: 片づけの後も job {job} の終了コードが無い")
    return code


def group_killed(job: int, leads_group: bool) -> int:
    """引き取りを使えない時の期限切れ: group の先頭なら group へ KILL(shim 自身も止まる — 今までの動き)、先頭でなければ job へ KILL
    して回収する。答え = job の終了コード。"""
    if leads_group:
        os.killpg(os.getpid(), signal.SIGKILL)
    else:
        os.kill(job, signal.SIGKILL)
    _, status = os.waitpid(job, 0)
    return os.waitstatus_to_exitcode(status)


def settled(job: int, job_code: int | None, adoption: Adoption, leads_group: bool) -> int:
    """3 つの道が 1 度だけ通る片づけ(main thread)。答え = job の終了コード。引き取りが効いていれば子孫を全部片づける。使えなければ
    今までの動き: 期限を過ぎても job が終わっていなければ group へ KILL、終わっていれば何もしない。"""
    match adoption:
        case Adopting():
            return swept(job, job_code)
        case NotAdopting():
            return job_code if job_code is not None else group_killed(job, leads_group)


def relayed(relay: NoticeRelay | None, line: bytes) -> None:
    """標準入力の 1 行を知らせの pipe へそのまま書くため(#3672 — 中継しない shim は捨てる)。job が pipe を閉じた・終わった後の行と、
    pipe が満ちている(job が読まない)時の行は捨てる(知らせを受ける相手が居ない・読まない — 止めと終わりは worker が別の観測で運ぶ)。
    書き口は待たない口(open_relay)なので、満ちた pipe で標準入力の読みを止めない。行は短い(PIPE_BUF 以下)ので、書きは全部か
    BlockingIOError かのどちらか(途中で切れない)。"""
    if relay is None:
        return
    with contextlib.suppress(BrokenPipeError, BlockingIOError):
        os.write(relay.write_fd, line)


def stop_targets(leads_group: bool) -> tuple[Target, ...]:
    """止めの合図を送る相手: group の先頭なら自分の group(job にも届く)、そうでなければ自分だけ。"""
    return (Group(os.getpid()),) if leads_group else (Single(os.getpid()),)


def worker_gone(leads_group: bool, relay: NoticeRelay | None, orphan_seconds: float | None) -> tuple[Target, ...]:
    """worker の消失(stdin の EOF)で止めの合図を送る相手を答えるため。orphan_seconds が在れば(頭の註の (b) の退き)、job へ退く知らせを
    中継し、orphan_seconds の後に止めの合図を送る timer を据えて、今は誰にも送らない(job が先に終われば main thread が片づけて抜ける)。"""
    if orphan_seconds is None:
        print("shim: worker が消えたので job を止めます", file=sys.stderr, flush=True)
        return stop_targets(leads_group)
    print(
        f"shim: worker が消えた — 退いた job として、自分で終わるのを最長 {orphan_seconds:g} 秒待ちます",
        file=sys.stderr,
        flush=True,
    )
    relayed(relay, RETIRED_LINE)
    timer = threading.Timer(orphan_seconds, orphan_expired, args=(leads_group, orphan_seconds))
    timer.daemon = True
    timer.start()
    return ()


def orphan_expired(leads_group: bool, orphan_seconds: float) -> None:
    """worker の消失の後 orphan_seconds を越えても job が終わらない時に、止めの合図を送るため(以後は (a) と同じ期限と片づけ)。"""
    print(f"shim: worker が消えてから {orphan_seconds:g} 秒を越えた — job を止めます", file=sys.stderr, flush=True)
    for target in stop_targets(leads_group):
        signalled(target, signal.SIGTERM)


class OwnerBoard:
    """今の持ち主(ADR-DOE-CLUSTER-007 R1): 番号 0 = 標準入力(起こした worker)、1 から = 持ち主の socket で引き取った世代の入力の pipe の
    順。読みの thread が持ち主ごとに 1 本ずつ在るので、錠の下で読み書きする。gone = 今の持ち主が引き取りを経ずに消えた(以後の引き取りは
    断る — 消えた持ち主の job は今までどおり止める・law a-vanished-owner-still-stops-the-job)。前の持ち主へは何も送らない: 前の世代は
    job の記録の持ち主の欄で引き取りを知る(R4)。"""

    def __init__(self) -> None:
        """標準入力を持ち主として始めるため。"""
        self._lock = threading.Lock()
        self._mut_owner = 0
        self._mut_gone = False

    def is_current(self, owner: int) -> bool:
        """持ち主 owner が今の持ち主か(退いた持ち主の行と EOF は読み捨てる)。"""
        with self._lock:
            return self._mut_owner == owner

    def vanished(self, owner: int) -> bool:
        """持ち主 owner の EOF を読んだ: 今の持ち主なら消えたと記して真(止めの道へ進む)、退いた持ち主なら偽(何もしない)。"""
        with self._lock:
            if self._mut_owner != owner:
                return False
            self._mut_gone = True
            return True

    def took(self) -> int | None:
        """次の持ち主の番号を振るため(今の持ち主が既に消えていれば None — 引き取らない)。"""
        with self._lock:
            if self._mut_gone:
                return None
            self._mut_owner += 1
            return self._mut_owner


@dataclass(frozen=True)
class OwnerLoss:
    """持ち主の口の読み手が使う、行と消失の扱い: leads_group = shim が group の先頭か・relay = 退きの知らせの中継の口・orphan_seconds =
    消失の後に job が自分で終わるのを待つ秒(worker_gone の引数)。"""

    leads_group: bool
    relay: NoticeRelay | None
    orphan_seconds: float | None


def owned_lines(owner: int, board: OwnerBoard, stream: BufferedReader, loss: OwnerLoss) -> None:
    """持ち主 owner の口を行ごとに読み、今の持ち主の行だけを知らせの pipe へ中継し(#3672)、今の持ち主の EOF(worker の消失 — kill -9 を
    含む)でだけ止めの道へ進む(worker_gone)。読みと EOF の合図は、StartProcess の見張りと同じ本体(doeff_lifeline._watch の
    watched_until_eof — #3866)。期限と片づけは main thread が受け持つ(この thread は回収しない)。"""

    def line_read(line: bytes) -> None:
        """今の持ち主の行だけを中継するため。"""
        if board.is_current(owner):
            relayed(loss.relay, line)

    def ended() -> tuple[Target, ...]:
        """今の持ち主の EOF だけで止めの合図の相手を答えるため(退いた持ち主の EOF は誰にも送らない)。"""
        return worker_gone(loss.leads_group, loss.relay, loss.orphan_seconds) if board.vanished(owner) else ()

    watched_until_eof(stream, line_read, ended)


def watch_parent(board: OwnerBoard, loss: OwnerLoss) -> None:
    """起こした worker の標準入力(持ち主 0)を読む thread の本体。"""
    owned_lines(0, board, sys.stdin.buffer, loss)


@dataclass(frozen=True)
class Take:
    """引き取りの頼み: input_fd = 次の持ち主が握る入力の pipe の読み口(頼みの最初の byte に添えて届いた fd)。"""

    input_fd: int


@dataclass(frozen=True)
class NoTake:
    """引き取りの頼みでない接続: reason = 断りの訳(shim の標準エラーの 1 行に載せる)。"""

    reason: str


def take_of(connection: socket.socket) -> Take | NoTake:
    """引き取りの接続の頼みを読むため: 最初の byte に入力の pipe の読み口が 1 つ添えて届き(fd の受け渡し — 待ちの子の hold-input の頼みと
    同じ形)、改行までの行が take <世代>。fd の無い頼み・2 つ以上の fd・違う行・期限までに来ない行は NoTake(添えた fd は閉じる)。"""
    connection.settimeout(TAKE_SECONDS)
    try:
        head, fds, _flags, _address = socket.recv_fds(connection, 1, 2)
        rest = connection.makefile("rb").readline() if head else b""
    except OSError as failed:
        return NoTake(f"頼みを読めない: {failed}")
    words = (head + rest).decode("utf-8", "replace").split()
    match (words, fds):
        case (["take", _generation], [fd]):
            return Take(input_fd=fd)
        case _:
            for fd in fds:
                os.close(fd)
            return NoTake(f"引き取りの頼みの形でない(語 {len(words)} 個・fd {len(fds)} 個)")


def owner_served(listener: socket.socket, board: OwnerBoard, loss: OwnerLoss) -> None:
    """持ち主の socket で引き取りを受ける thread の本体(R1): 接続ごとに頼みを読み、今の持ち主が居る間だけ、添えて届いた入力の pipe を
    次の持ち主にして行 took を答え、その pipe を読む thread を起こす。消えた持ち主の後の引き取りと形の違う頼みは行 refused で断る。"""
    while True:
        connection, _ = listener.accept()
        with connection:
            take = take_of(connection)
            match take:
                case Take(input_fd=fd):
                    owner = board.took()
                    if owner is None:
                        os.close(fd)
                        with contextlib.suppress(OSError):
                            connection.sendall(REFUSED_LINE)
                        continue
                    with contextlib.suppress(OSError):
                        connection.sendall(TOOK_LINE)
                    print(f"shim: 持ち主 {owner} が引き取った", file=sys.stderr, flush=True)
                    stream = os.fdopen(fd, "rb")
                    threading.Thread(target=owned_lines, args=(owner, board, stream, loss), daemon=True).start()
                case NoTake(reason=reason):
                    print(f"shim: 引き取りを断った({reason})", file=sys.stderr, flush=True)
                    with contextlib.suppress(OSError):
                        connection.sendall(REFUSED_LINE)


def owner_listener(path: str) -> socket.socket:
    """持ち主の socket を umask 077 の下で開くため(前の同じ path の残りは消してから — 同じ instance の shim は 1 つだけ)。"""
    with contextlib.suppress(FileNotFoundError):
        os.unlink(path)
    listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    previous = os.umask(0o077)
    try:
        listener.bind(path)
    finally:
        os.umask(previous)
    listener.listen(4)
    # 待ち受けを始めた印の 1 行(job の log に残る — 引き取りを待つ側と検は、この行を読んでから繋ぐ)。
    print(f"{OWNER_LISTENING} {path}", file=sys.stderr, flush=True)
    return listener


def exit_written(path: str, code: int) -> None:
    """job の終了コードを別名に書いてから置き換える(書きかけを読ませない — 起こしていない世代は回収できないので、この file で終わりを
    読む・R1)。"""
    temporary = f"{path}.tmp-{os.getpid()}"
    with open(temporary, "w", encoding="utf-8") as handle:
        handle.write(str(code))
    os.replace(temporary, path)


class PopenSpawner:
    """job の命令を exec で起こす部品(本物の shim の起こし方)。呼ぶと job の pid を返す。起こした Popen の object は部品の中に終わりまで
    持つ(捨てると後始末が job を回収し、終了コードを奪う)— 部品は shim-code の呼びの間、呼び手が持っている。relay = 退きの知らせの
    中継の口(#3672 — 在れば読み口を job へ継がせ、fd の番号を環境変数で渡し、起こした後に shim の写しを閉じる)。"""

    def __init__(self, command: list[str], relay: NoticeRelay | None) -> None:
        """job の命令と知らせの中継の口を持ち、まだ起こしていない状態で始めるため。"""
        self.command = command
        self.relay = relay
        self._mut_child: subprocess.Popen[bytes] | None = None

    def __call__(self) -> int:
        """job を同じ process group に起こし、pid を返すため(1 つの部品で 1 度だけ)。"""
        if self._mut_child is not None:
            raise RuntimeError("shim: 同じ部品で job を 2 度起こそうとした")
        match self.relay:
            case None:
                self._mut_child = subprocess.Popen(self.command, stdin=subprocess.DEVNULL)
            case NoticeRelay(read_fd=read_fd):
                # 環境の組は foundation の生の読み(child_environ — この process の環境に名を足す)が組む(入口は環境変数に直に触らない)。
                notice = notice_variable(self.relay)
                self._mut_child = subprocess.Popen(
                    self.command,
                    stdin=subprocess.DEVNULL,
                    pass_fds=(read_fd,),
                    env=child_environ((), (notice,)),
                )
                # 読み口は job だけが持つ(shim が写しを持ち続けると、job が終わった後も書きが詰まらずに溜まる)。
                os.close(read_fd)
        return self._mut_child.pid


def shim_code(
    grace: float,
    spawn: Callable[[], int],
    lines: OutputLines,
    adopt: Callable[[], Adoption],
    *,
    relay: NoticeRelay | None,
    orphan_seconds: float | None = None,
    owner_socket: str | None = None,
) -> int:
    """owner_socket = 持ち主の socket の path(ADR-DOE-CLUSTER-007 R1 — 次の世代の worker が繋いで引き取る口。None = 標準入力だけ)。
    job を起こし、3 つの道のどれかで片づけるまで見張って、job の終了コード(signal で終わったなら負)を返すため。grace = 止めの合図から
    job を待つ猶予(秒)・spawn = job を起こして pid を返す部品(本物の shim は PopenSpawner — 待ちの子から分かれた子は、読み込み済みの
    入口を fork で起こす部品を渡す)・lines = job の出力の書き手(刻を付ける StampedLines か、そのまま運ぶ RawLines — 書き手の thread は
    job を起こした後に始め、片づけの後に残りを読み切ってから止める。job の終わりの判定と止めの合図には触れない)・adopt = 子孫の引き取りを
    有効にする部品(検は「使えない」と答える物を渡す — tests/fixtures/shim_without_adoption)・relay = 退きの知らせの中継の口(#3672 —
    標準入力の行をそこへ流す。None = 読み捨てる — 入口の検めと待ちの子から分かれた子)・orphan_seconds = worker の消失の後に job が
    自分で終わるのを待つ秒(頭の註の (b) の退き — None = 消失ですぐ止める)。signal の据え付け(TERM・SIGCHLD・起こしの
    fd)は process 全体の設定なので、1 つの process で 1 回だけ、main thread から呼ぶ。返った後も stdin を読む補助の thread が残るので、
    呼び手は終了処理を経ずに os._exit で抜ける(exit-status)。"""
    try:
        adoption = adopt()
        match adoption:
            case NotAdopting(reason=reason):
                print(
                    f"shim: 子孫の引き取りを使えないので、process group への合図だけで止めます({reason})",
                    file=sys.stderr,
                    flush=True,
                )
            case Adopting():
                pass
        # group へ送ってよいのは shim が group の先頭の時だけ(worker は start_new_session で起動する)。
        # 先頭でなければ group は起動した側と共有なので、送ると起動した側まで止めてしまう — 子だけを止める。
        leads_group = os.getpgid(0) == os.getpid()
        clock = StopClock(grace)
        wake = signal_wakeups()
        signal.signal(signal.SIGTERM, clock.begin)
        # job は同じ process group に入る。書き手の thread は job を起こした後(fork の時の thread を 1 本に保つ)。
        job = spawn()
        lines.begin()
        board = OwnerBoard()
        loss = OwnerLoss(leads_group=leads_group, relay=relay, orphan_seconds=orphan_seconds)
        threading.Thread(target=watch_parent, args=(board, loss), daemon=True).start()
        # 持ち主の socket(ADR-DOE-CLUSTER-007 R1)は job を起こした後に開く(開いた時には job が在る — 引き取る世代は記録の pid を読む)。
        if owner_socket is not None:
            listener = owner_listener(owner_socket)
            threading.Thread(target=owner_served, args=(listener, board, loss), daemon=True).start()
        return settled(job, awaited(job, clock, wake, leads_group), adoption, leads_group)
    finally:
        lines.end()
        if owner_socket is not None:
            with contextlib.suppress(FileNotFoundError):
                os.unlink(owner_socket)


def exit_status(code: int) -> int:
    """job の終了コード(signal なら負)を、shim が os._exit に渡す 0〜255 の値にするため(signal は 128 + 番号)。"""
    return code if code >= 0 else 128 - code


def shim_flags(flags: list[str]) -> ShimFlags:
    """猶予と「--」の間の旗を読むため(--stamp-lines = job の出力の 1 行ごとに刻を付ける・--notice-env <名> = 退きの知らせの pipe の fd を
    その名の環境変数で job へ渡して中継する — #3672・--orphan-seconds <秒> = worker の消失を退きとして扱い、job が自分で終わるのをその秒
    まで待つ — 頭の註の (b)・--owner-socket <path> = 次の世代が引き取る持ち主の socket・--exit-path <path> = 終了コードを書く file —
    ADR-DOE-CLUSTER-007 R1。順は問わない)。知らない旗・名の無い --notice-env・path の無い --owner-socket と --exit-path・正の数でない
    --orphan-seconds・同じ旗の 2 度目は名を挙げて断る(黙ってそのままの形に倒れない)。"""
    match flags:
        case []:
            return ShimFlags(stamp_lines=False, notice_env=None, orphan_seconds=None)
        case ["--stamp-lines", *rest]:
            tail = shim_flags(rest)
            if tail.stamp_lines:
                raise SystemExit(f"shim: 旗 --stamp-lines が 2 度ある {flags}")
            return replace(tail, stamp_lines=True)
        case ["--notice-env", name, *rest] if not name.startswith("--"):
            tail = shim_flags(rest)
            if tail.notice_env is not None:
                raise SystemExit(f"shim: 旗 --notice-env が 2 度ある {flags}")
            return replace(tail, notice_env=name)
        case ["--orphan-seconds", seconds, *rest] if positive_seconds(seconds) is not None:
            tail = shim_flags(rest)
            if tail.orphan_seconds is not None:
                raise SystemExit(f"shim: 旗 --orphan-seconds が 2 度ある {flags}")
            return replace(tail, orphan_seconds=positive_seconds(seconds))
        case ["--owner-socket", path, *rest] if not path.startswith("--"):
            tail = shim_flags(rest)
            if tail.owner_socket is not None:
                raise SystemExit(f"shim: 旗 --owner-socket が 2 度ある {flags}")
            return replace(tail, owner_socket=path)
        case ["--exit-path", path, *rest] if not path.startswith("--"):
            tail = shim_flags(rest)
            if tail.exit_path is not None:
                raise SystemExit(f"shim: 旗 --exit-path が 2 度ある {flags}")
            return replace(tail, exit_path=path)
        case _:
            raise SystemExit(
                f"shim: 知らない旗 {flags}(猶予と「--」の間に置けるのは --stamp-lines と --notice-env <名> と"
                " --orphan-seconds <正の秒> と --owner-socket <path> と --exit-path <path> だけ)"
            )


def positive_seconds(word: str) -> float | None:
    """旗の値の語を正の有限の秒に読むため(読めない・0 以下・有限でない = None)。"""
    try:
        seconds = float(word)
    except ValueError:
        return None
    return seconds if 0 < seconds < float("inf") else None


def main(adopt: Callable[[], Adoption] = become_subreaper) -> None:
    """argv の猶予・旗・job の命令で job を起こし、3 つの道のどれかで片づけてから job と同じ終了コードで終わる。adopt = 子孫の引き取りを
    有効にする部品(検は「使えない」と答える物を渡す — tests/fixtures/shim_without_adoption)。"""
    grace = float(sys.argv[1])
    split = sys.argv.index("--")
    flags = shim_flags(sys.argv[2:split])
    # job の log の行を OTLP でも送るかは、この process の環境(worker が置いた送り先と job の文脈)で決める — 読みは foundation の層。
    lines = stamped_lines(job_log_plan(named_environ(JOB_LOG_ENV_NAMES))) if flags.stamp_lines else RawLines()
    relay = None if flags.notice_env is None else open_relay(flags.notice_env)
    code = shim_code(
        grace,
        PopenSpawner(sys.argv[split + 1 :], relay),
        lines,
        adopt,
        relay=relay,
        orphan_seconds=flags.orphan_seconds,
        owner_socket=flags.owner_socket,
    )
    if flags.exit_path is not None:
        exit_written(flags.exit_path, code)
    # 終了処理を経ずに抜ける: stdin を読んでいる補助の thread が残ったまま終了処理に入ると、Python が
    # abort して終了コードが -6 に化ける(job 自身の終了コードを worker へ正しく返せない — 実測 2026-09-23)。
    sys.stderr.flush()
    os._exit(exit_status(code))


if __name__ == "__main__":
    main()
