"""doeff-cluster の検の実行環境。

- 検は Hy の ``test_*.hy``(deftest)。集め手は root の ini の ``doeff_hy_test_files``(doeff-adr の plugin の 1 点)— この conftest は集めない。
  ``doeff_adr_hy_files``(executable ADR の pattern)には足さない — 足すと根の母集団の配線の検め(executable ADR の在処)が
  この package の検を「根で集めていない ADR」と数える(package の母集団は ``make test-packages`` が別に走らせる)。
- module 名は ``tests.<名>``(``tests/__init__.py`` の親 = この package の dir からの名 — doeff-adr の
  ``_import_base_for_path``)。
"""

from __future__ import annotations

import importlib.util
import subprocess
import sys
from collections.abc import Callable, Iterator
from pathlib import Path

# doeff-effect-analyzer の Python の front end(foundation_check が使う開発の道具 — doeff-cluster の実行時の依存ではない)。
# maturin の混ぜた project で、front end は Rust の拡張なしで読めるので、入っていなければ python/ を import の路に足す
# (packages/doeff-effect-analyzer/tests/python/conftest.py と同じ扱い)。
if importlib.util.find_spec("doeff_effect_analyzer") is None:
    sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "doeff-effect-analyzer" / "python"))

import pytest
from doeff_core_effects import scheduled

from doeff import Program, run

# 契約テストでない deftest の名: handler は各 deftest が本体の中で被せる。
PLAIN = "plain"

# worker が job の子へ渡す文脈の名の頭(shared/core/run_context_rules の DOEFF_WORKER_*・DOEFF_RUNTIME_ENV*・宿の契約の program-env と notice-env)。
JOB_CONTEXT_PREFIXES = ("DOEFF_WORKER_", "DOEFF_RUNTIME_ENV")
# worker の環境が持つ job の log の送り先の名の頭(DOEFF_JOB_LOG_OTLP・DOEFF_JOB_LOG_ATTRIBUTES — job_log_ship)。送り先は検が自分で置く。
JOB_LOG_PREFIXES = ("DOEFF_JOB_LOG_",)


@pytest.fixture(autouse=True)
def outside_any_job(monkeypatch: pytest.MonkeyPatch) -> None:
    """検の process から、外の job の文脈の名(JOB_CONTEXT_PREFIXES)と外の worker の log の送り先の名(JOB_LOG_PREFIXES)を外す — 検の
    process は job の外の、送り先を持たない worker の代わりを務めるため。

    本番の worker の環境にはこの名が無い(木の job の子は worker の環境を EXTEND で継ぐので、置かない事は雛形 deploy/ の側が守る —
    worker/core/launch の job-launch)。検の process が job の子の中(job が起こした shell の下など)で走ると、子へ渡る文脈と送り手の
    envKey と Program の file の名に、外の job の値が混ざった(2026-10-17 — test_job_context.hy の 2 件と test_worker_programs.hy の
    1 件が、job の外で緑・中で赤)。送り先の名は本番の worker の環境に在り子へ継ぐので、外の worker の上で走ると、検が起こす shim と
    worker と coordinator の子が送り先を継いで振る舞いを変えた(2026-11-08 — test_job_log_ship.py と test_line_stamp.py の 7 件が、
    送り先の無い所で緑・worker の上で赤)。読みは foundation の this-process-environ(DOEFF004)、外すのは MonkeyPatch(検の後に戻す)。
    """
    import hy  # noqa: F401  - Hy の module を import できるようにする
    from doeff_cluster._foundation.process_versions import this_process_environ

    environ = run(this_process_environ())
    for name in [name for name in environ if name.startswith((*JOB_CONTEXT_PREFIXES, *JOB_LOG_PREFIXES))]:
        monkeypatch.delenv(name)


@pytest.fixture
def doeff_interpreter_name() -> str:
    return PLAIN


@pytest.fixture
def doeff_interpreter(doeff_interpreter_name: str) -> Callable[[Program], object]:
    """deftest の Program を、:interpreters の名の handler の組の下で scheduler つきで 1 回回す。

    契約テストは deftest の ``:interpreters`` で handler を差し替える。名 → 組み立ての表は
    coordinator_contract_handlers.hy・host_reads_contract_handlers.hy・runtime_facts_contract_handlers.hy・
    file_contract_handlers.hy・tree_contract_handlers.hy・job_call_contract_handlers.hy・job_reach_contract_handlers.hy が持ち、
    ここはその表を引くだけ(名の無い deftest は今までどおり素のまま回す)。
    """
    if doeff_interpreter_name == PLAIN:
        compose: Callable[[Program], Program] = lambda program: program
    else:
        import hy  # noqa: F401  - Hy の module を import できるようにする

        from tests.coordinator_contract_handlers import INTERPRETERS as COORDINATOR_INTERPRETERS
        from tests.file_contract_handlers import INTERPRETERS as FILE_INTERPRETERS
        from tests.host_reads_contract_handlers import INTERPRETERS as HOST_READS_INTERPRETERS
        from tests.job_call_contract_handlers import INTERPRETERS as JOB_CALL_INTERPRETERS
        from tests.job_reach_contract_handlers import INTERPRETERS as JOB_REACH_INTERPRETERS
        from tests.runtime_facts_contract_handlers import INTERPRETERS as RUNTIME_FACTS_INTERPRETERS
        from tests.tree_contract_handlers import INTERPRETERS as TREE_INTERPRETERS

        compositions: dict[str, Callable[[Program], Program]] = {
            **COORDINATOR_INTERPRETERS,
            **FILE_INTERPRETERS,
            **HOST_READS_INTERPRETERS,
            **JOB_CALL_INTERPRETERS,
            **JOB_REACH_INTERPRETERS,
            **RUNTIME_FACTS_INTERPRETERS,
            **TREE_INTERPRETERS,
        }
        compose = compositions[doeff_interpreter_name]

    def interpret(program: Program) -> object:
        return run(scheduled(compose(program)))

    return interpret


@pytest.fixture(scope="session")
def served_coordinator(tmp_path_factory: pytest.TempPathFactory) -> Iterator[str]:
    """本物の coordinator の process 1 つを検の間で共有する(test_detached.hy の served の組・起動に数秒かかる)。

    scope は session: Hy の file の検は Module の node の下に無いので、module の scope を取れない。
    """
    import hy  # noqa: F401  - Hy の module を import できるようにする

    from tests.served_fixtures import start_coordinator

    url, process = run(start_coordinator(tmp_path_factory.mktemp("served")))
    yield url
    process.terminate()
    process.wait(timeout=30)


@pytest.fixture(scope="session")
def job_child_code_store(tmp_path_factory: pytest.TempPathFactory) -> None:
    """実行環境の job の子(丁寧な模擬の rig が本物の子 process で起こす物)が読む Hy の code を、既定の置き場に入れておく。

    本番の job の子は doeff_cluster を root の venv から読み、そこの code は準備が焼くか、最初の子が書く(子は bytecode を書ける)。
    rig の子は doeff_cluster を root の外の作業木から読み、作業木にも root にも書かない(PYTHONDONTWRITEBYTECODE=1)ので、
    起きるたびに Hy を source から compile し直していた(1 本 39 file・#2833)。ここで書ける子 1 本が job の子の入口を import し、
    Hy の code の置き場に足りない code を足す — 本番で最初の子が書く分を、先に 1 本で受け持つ。job の子は許可表で絞った環境で起き、
    HOME から同じ既定の置き場を引く。子は置き場を source の隣に使える .pyc が無い時だけ見るので、root の中に準備した bytecode を
    読む道は変わらない。2 回目の実行からは足す物がほぼ無い。

    書き手の子は環境を継ぎ(写さない — 環境を読まない)、書く設定だけを命令行で変える: `-X pycache_prefix` で .pyc を一時の dir へ
    (作業木には書かない)、`sys.dont_write_bytecode = False` で、根の conftest の固定が立てた PYTHONDONTWRITEBYTECODE を
    この子の中でだけ打ち消す(Hy の code の置き場への書きはこの値を見る)。

    scope は session: Hy の file の検は Module の node の下に無いので、module の scope を取れない(served_coordinator と同じ)。
    """
    import hy  # noqa: F401  - Hy の module を import できるようにする

    from doeff_cluster._worker.protocol.declared import JOB_ENTRY

    prefix = tmp_path_factory.mktemp("job-child-code")
    subprocess.run(
        [
            sys.executable,
            "-X",
            f"pycache_prefix={prefix}",
            "-c",
            f"import sys; sys.dont_write_bytecode = False; import hy, {JOB_ENTRY}",
        ],
        check=True,
        timeout=300,
    )


@pytest.fixture(scope="session")
def code_prepare_pycache(tmp_path_factory: pytest.TempPathFactory) -> Path:
    """焼く道具(_worker/entry/code_prepare.hy)自身の import の .pyc を 1 度だけ書いた dir(子の PYTHONPYCACHEPREFIX に渡す)。

    空の Hy の code の置き場(DOEFF_HY_CODE_STORE)で道具を起こす検は、根の conftest の固定(PYTHONDONTWRITEBYTECODE=1)の下で
    source の隣にも置き場にも使える code が無く、道具の import(約 28 本の Hy の module)を子のたびに source から compile し直していた
    (1 回 約 28 秒 — 負荷の高い日の回で 60 秒の上限を越えた)。ここで書ける子 1 本が小さな木で道具を起こし、道具の import の .pyc を
    一時の dir へ書く(checkout へは書かない)。置き場はこの子だけの一時の dir で、検の置き場は空のまま(検が見る hardlink の置き場を
    汚さない)。道具は焼く木の .pyc を --pycache-prefix の無い時は木の __pycache__ と置き場へ書くので、この dir を渡しても焼く先は変わらない
    (tests/test_code_prepare_content_store.py の rig と同じ形)。

    scope は session: Hy の file の検は Module の node の下に無いので、module の scope を取れない(served_coordinator と同じ)。
    """
    base = tmp_path_factory.mktemp("code-prepare-pycache")
    prefix, tree = base / "pyc", base / "tree"
    (tree / "pkg").mkdir(parents=True)
    (tree / "pkg" / "__init__.py").write_text("")
    (tree / "pkg" / "m.hy").write_text("(setv X 1)\n")
    tool = Path(__file__).resolve().parents[1] / "src" / "doeff_cluster" / "_worker" / "entry" / "code_prepare.hy"
    completed = subprocess.run(
        [
            "env", "-u", "PYTHONDONTWRITEBYTECODE", f"PYTHONPYCACHEPREFIX={prefix}", f"DOEFF_HY_CODE_STORE={base / 'store'}",
            sys.executable, "-m", "hy", str(tool), "--revision", "warm", "--tree", str(tree), "--roots", ".", "--jobs", "1",
        ],
        capture_output=True, text=True, cwd=tree, timeout=300, check=False,
    )
    assert completed.returncode == 0, completed.stderr
    return prefix


@pytest.fixture
def start_warm_child(job_child_code_store: None) -> Callable[..., subprocess.Popen[bytes]]:
    """待ちの子を起こす関数(tests/warm_child_rig.launch)— 温めた Hy の code の置き場を env に渡すため、job_child_code_store を要求する。
    待ちの子を起こす検は subprocess.Popen を直に使わず、これを通す(tests/test_warm_child_rig.py が止める)。"""
    from tests.warm_child_rig import launch

    return launch
