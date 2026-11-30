"""入れ物 shim の持ち主の socket(worker/entry/shim の --owner-socket・--exit-path — ADR-DOE-CLUSTER-007 R1)を本物の process で確かめる。

worker の世代の入れ替えで、新しい世代は前の世代が起こした job の shim へ持ち主の socket で繋ぎ、自分の握る入力の pipe の読み口を添えた
行 take <世代> で引き取る(doeff-core-effects の TakeWarmChild と同じ頼み)。引き取った後は前の世代(起こした worker の標準入力)が消えても
job は止まらず、今の持ち主(引き取った世代の pipe)の行だけが job へ届き、今の持ち主が消えた時は今までどおり止める。検は worker の代わりに
shim を起こし(stdin を pipe で持つ = 起こした worker と同じ持ち方)、socket へ繋いで次の世代を演じる。job は知らせの pipe から 1 行を読むまで止まり、読んだ行を file に書いて 0 で終わる小さな script。

守る事と、その失敗ケース:
- 引き取った後に起こした worker の標準入力が EOF になっても job は止まらず、引き取った持ち主の知らせの行で job が自分で終わり、終了コードが
  exit の file に残る(失敗ケース = 標準入力だけが持ち主の shim — EOF で job が止まり、file を書かない)
- 引き取った持ち主が消えたら job を止める(law a-vanished-owner-still-stops-the-job — 失敗ケース = どの EOF の後も次の持ち主を待つ shim)
- 次の持ち主に引き取られた持ち主の行と EOF は job に届かない(失敗ケース = 退いた世代の消失が job を止める)
- fd の無い頼みと形の違う行は refused で断り、持ち主は替わらない
"""

import os
import socket
import subprocess
import sys
from dataclasses import dataclass, replace
from pathlib import Path

import pytest
from doeff_cluster._worker.entry.line_stamp import WriterEnds
from doeff_cluster._worker.entry.shim import (
    OWNER_LISTENING,
    REFUSED_LINE,
    RETIRED_LINE,
    TOOK_LINE,
    shim_flags,
)
from doeff_cluster._worker.entry.warm_watch import WatchPlan, plan_of, plan_text

MODULE_TAGS = {"context": "doeff-cluster-test", "role": "program"}

pytestmark = pytest.mark.skipif(
    not sys.platform.startswith("linux"), reason="子孫の引き取りと /proc は Linux だけ"
)

SHIM = "doeff_cluster._worker.entry.shim"
NOTICE_ENV = "SHIM_OWNER_TEST_NOTICE"
# shim の終わりを待つ上限(秒)。
END_LIMIT_SECONDS = 20.0
# 知らせの pipe の 1 行を読み、file に書いて 0 で終わる job(読むまで止まる — 止めの合図を受ければ書かずに終わる)。
READS_NOTICE = (
    "import os, sys\n"
    f"fd = int(os.environ[{NOTICE_ENV!r}].split(':')[0])\n"
    "os.set_blocking(fd, True)\n"
    "line = os.read(fd, 64)\n"
    "open(sys.argv[1], 'wb').write(line)\n"
)


def shim(tmp: Path) -> subprocess.Popen[bytes]:
    """worker と同じ持ち方(stdin の pipe・新しい session)で、持ち主の socket と exit の file を持つ shim を起こすため。"""
    return subprocess.Popen(
        [
            sys.executable,
            "-B",
            "-m",
            SHIM,
            "0.5",
            "--notice-env",
            NOTICE_ENV,
            "--owner-socket",
            str(tmp / "owner.sock"),
            "--exit-path",
            str(tmp / "exit"),
            "--",
            sys.executable,
            "-c",
            READS_NOTICE,
            str(tmp / "notice"),
        ],
        stdin=subprocess.PIPE,
        stderr=subprocess.PIPE,
        start_new_session=True,
    )


def listening(process: subprocess.Popen[bytes]) -> str:
    """shim が持ち主の socket の待ち受けを始めた印の行を標準エラーから読み、その path を返すため(shim は job を起こした後に開く)。"""
    assert process.stderr is not None
    line = process.stderr.readline().decode("utf-8", "replace")
    assert line.startswith(OWNER_LISTENING), line
    return line.removeprefix(OWNER_LISTENING).strip()


def connected(path: str) -> socket.socket:
    """持ち主の socket へ繋いだ接続を返すため。"""
    connection = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    connection.connect(path)
    return connection


@dataclass(frozen=True)
class Owner:
    """引き取った世代を演じる握り: input_fd = shim へ渡した入力の pipe の書き口(閉じると持ち主の消失)。"""

    input_fd: int

    def says(self, line: bytes) -> None:
        """持ち主の 1 行を shim へ書くため。"""
        os.write(self.input_fd, line)

    def vanishes(self) -> None:
        """持ち主の消失(握った書き口を閉じる — worker の kill -9 と同じ EOF)を作るため。"""
        os.close(self.input_fd)


def taken_over(path: str, generation: str) -> Owner:
    """次の世代を演じて、入力の pipe の読み口を添えた行 take <世代> を送り、行 took を受けて書き口を握るため。"""
    read_fd, write_fd = os.pipe()
    with connected(path) as connection:
        line = f"take {generation}\n".encode()
        socket.send_fds(connection, [line[:1]], [read_fd])
        connection.sendall(line[1:])
        assert connection.makefile("rb").readline() == TOOK_LINE
    os.close(read_fd)
    return Owner(input_fd=write_fd)


def starter_gone(process: subprocess.Popen[bytes]) -> None:
    """起こした worker の消失(kill -9 と同じ標準入力の EOF)を作るため。"""
    assert process.stdin is not None
    process.stdin.close()


@dataclass(frozen=True)
class Ended:
    """終わった shim の終了コード(code)と標準エラー(stderr)。"""

    code: int
    stderr: str


def ended(process: subprocess.Popen[bytes]) -> Ended:
    """shim の終わりを待ち、終了コードと標準エラーを返すため。"""
    _, stderr = process.communicate(timeout=END_LIMIT_SECONDS)
    return Ended(process.returncode, stderr.decode("utf-8", "replace"))


def test_a_taken_job_outlives_its_starter_and_hears_its_new_owner(tmp_path: Path) -> None:
    """引き取った後の標準入力の EOF では止まらず、引き取った持ち主の行で job が自分で終わり、終了コードが exit の file に残る。"""
    process = shim(tmp_path)
    owner = taken_over(listening(process), "g2")
    # 起こした worker の EOF で止められた job は知らせを読まずに終わる(下の notice と終了コードが違う)。
    starter_gone(process)
    owner.says(RETIRED_LINE)
    end = ended(process)
    code, stderr = end.code, end.stderr
    assert code == 0, stderr
    assert (tmp_path / "notice").read_bytes() == RETIRED_LINE
    assert (tmp_path / "exit").read_text(encoding="utf-8") == "0"
    assert not (tmp_path / "owner.sock").exists()


def test_the_end_of_the_current_owner_stops_the_job(tmp_path: Path) -> None:
    """引き取った持ち主が消えたら、今までの消失の道で job を止める(job は知らせを受けずに終わり、file を書かない)。"""
    process = shim(tmp_path)
    owner = taken_over(listening(process), "g2")
    starter_gone(process)
    owner.vanishes()
    end = ended(process)
    code, stderr = end.code, end.stderr
    assert code == 128 + 15, stderr
    assert "worker が消えたので job を止めます" in stderr
    assert not (tmp_path / "notice").exists()
    assert (tmp_path / "exit").read_text(encoding="utf-8") == "-15"


def test_a_superseded_owner_is_ignored(tmp_path: Path) -> None:
    """次の持ち主に引き取られた持ち主の行と EOF は job に届かない。今の持ち主の行だけが届く。"""
    process = shim(tmp_path)
    path = listening(process)
    first = taken_over(path, "g2")
    second = taken_over(path, "g3")
    # 退いた持ち主の行(job が読めば notice が stale になる)と EOF・起こした worker の EOF の後も、job は今の持ち主の行を待つ。
    first.says(b"stale\n")
    first.vanishes()
    starter_gone(process)
    second.says(RETIRED_LINE)
    end = ended(process)
    code, stderr = end.code, end.stderr
    assert code == 0, stderr
    assert (tmp_path / "notice").read_bytes() == RETIRED_LINE


def test_a_malformed_take_is_refused(tmp_path: Path) -> None:
    """fd の無い頼みと形の違う行は refused で断り、持ち主は替わらない(起こした worker の EOF で今までどおり止まる)。"""
    process = shim(tmp_path)
    path = listening(process)
    with connected(path) as bare:
        bare.sendall(b"take g2\n")
        assert bare.makefile("rb").readline() == REFUSED_LINE
    read_fd, write_fd = os.pipe()
    with connected(path) as odd:
        socket.send_fds(odd, [b"h"], [read_fd])
        odd.sendall(b"ello\n")
        assert odd.makefile("rb").readline() == REFUSED_LINE
    os.close(read_fd)
    os.close(write_fd)
    starter_gone(process)
    end = ended(process)
    code, stderr = end.code, end.stderr
    assert code != 0, stderr
    assert not (tmp_path / "notice").exists()


def test_the_owner_flags_take_a_path() -> None:
    """--owner-socket と --exit-path は path を 1 つ取り、無ければ・2 度なら名を挙げて断る。"""
    flags = shim_flags(["--owner-socket", "/x/o.sock", "--exit-path", "/x/exit", "--stamp-lines"])
    assert (flags.owner_socket, flags.exit_path, flags.stamp_lines) == (
        "/x/o.sock",
        "/x/exit",
        True,
    )
    with pytest.raises(SystemExit):
        shim_flags(["--owner-socket"])
    with pytest.raises(SystemExit):
        shim_flags(["--exit-path", "/a", "--exit-path", "/b"])


def test_the_watch_plan_of_a_warm_fork_carries_the_owner_socket() -> None:
    """待ちの子から分かれた子 A の見張りの組は、頼みの持ち主の socket を exec の引数を越えて運ぶ(A の見張りも shim と同じ shim_code で
    持ち主の socket を開く — 運ばなければ待ちの子から分けた常駐の job は引き取れない)。"""
    ends = WriterEnds(source=3, target=4, stop_read=5, stop_write=6)
    plan = WatchPlan(
        job=7,
        grace_seconds=1.0,
        exit_path="/x/exit",
        ends=ends,
        relay=None,
        orphan_seconds=None,
        owner_socket="/x/owner.sock",
    )
    assert plan_of(plan_text(plan)) == plan
    assert plan_of(plan_text(replace(plan, owner_socket=None))).owner_socket is None
