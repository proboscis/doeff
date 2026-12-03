"""bytecode の準備の道具(worker/entry/code_prepare.hy)は、写し元の木(--inherit — 準備がこの木を hardlink で写した、依存のキーの同じ
完成済みの root の木)が在れば、写し元と同じ file の source の .pyc と閉包の表を引き継ぎ、仕事を写し元からの差の大きさにする
(ADR-DOE-BUILD-002 R3c)。

直す前は、新しい commit の root の木の .pyc は 0 本から始まり、閉包の約 3,250 本の全部を、焼きの道具が 1 本ずつ保存先の entry を読んで
今の macro と照らしてから置き、閉包も約 3,250 本の source と .imports の entry を毎回読み直した。焼き直しはほぼ 0 本なのに、CPU の飽和した
機体で照らしが 36〜109 秒・閉包が 7〜72 秒かかった(2026-11-10)。直した後は、写し元と同じ file の source は照らさずに残し(依る macro の
module が変わらない物だけ)、閉包の import の名も写し元の表から読む。

台 = 9 つの Hy の source: macro の定義元(mac)・その macro を使う側(use)・macro の定義元を import だけする側(imp)・無関係(other)・
葉 5 つ(l1〜l5)と、全部を import する入口(app.main — --entries)。1 回目の木を焼いた後、2 回目の木は 1 回目の木の source を hardlink で
写し(準備の MaterializeTree と同じ — 変わる file だけを新しく書く)、--inherit で 1 回目の木を渡して焼く。

焼いた物の観測は test_code_prepare_content_store.py と同じ sitecustomize の compile の数え(道具の外から数える)と、道具の報告の行(木の
stored・rebuilt・reused と、焼きの道具の「写し元の木から引き継いだ .pyc: carried=… trusted=… checked=…」の行)。速さのため、道具自身の
import の .pyc は module の最初の 1 回だけ書かせて PYTHONPYCACHEPREFIX の dir に置く(content_store の test と同じ)。
"""

from __future__ import annotations

import os
import re
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path

import pytest

#: 準備の道具(本番の準備の処理ステージが起こす script と同じ file)。
TOOL = Path(__file__).resolve().parents[1] / "src" / "doeff_cluster" / "_worker" / "entry" / "code_prepare.hy"

_COMPILED_HOOK = """\
import os

_LOG = os.environ.get("BAKE_COMPILED_LOG")
if _LOG:
    import importlib.machinery as _machinery

    _original = _machinery.SourceFileLoader.source_to_code

    def source_to_code(self, data, path, *args, **kwargs):
        if isinstance(path, str) and path.endswith(".hy"):
            with open(_LOG, "a") as log:
                log.write(path + "\\n")
        return _original(self, data, path, *args, **kwargs)

    _machinery.SourceFileLoader.source_to_code = source_to_code

_AUDIT = os.environ.get("BAKE_AUDIT_LOG")
_AUDIT_ROOT = os.environ.get("BAKE_AUDIT_ROOT")
if _AUDIT and _AUDIT_ROOT:
    import sys as _sys

    def _audit(event, args):
        if event == "open" and args and isinstance(args[0], str) and args[0].startswith(_AUDIT_ROOT + "/"):
            mode = args[1] if len(args) > 1 and isinstance(args[1], str) else "r"
            if "r" in mode and not any(c in mode for c in "wax+") and args[0].endswith((".pyc", ".hy", ".py")):
                import multiprocessing as _mp

                role = "child" if _mp.parent_process() is not None else "main"
                with open(_AUDIT, "a") as log:
                    log.write(f"{os.getpid()}\\t{role}\\t{_sys.argv[0] if _sys.argv else ''}\\t{args[0]}\\n")

    _sys.addaudithook(_audit)
"""

_LEAVES = ("l1", "l2", "l3", "l4", "l5")
_HY_SOURCES = ("mac/macros.hy", "use/user.hy", "imp/importer.hy", "other/plain.hy", *(f"{leaf}/leaf.hy" for leaf in _LEAVES))

#: 読む側 — 子の job と同じく、用意した木を import して値を読む。
_IMPORT = """\
import sys
sys.path.insert(0, sys.argv[1])
import hy
sys.pycache_prefix = None
import app.main
print(app.main.total)
"""


def _files(salt: str, *, macro_add: int = 1, leaf: int = 0) -> dict[str, str]:
    """台の file の中身(salt = 件ごとに中身を変える註の行・macro_add = macro の展開の値・leaf = 葉の値を変える数)。"""
    files = {
        "app/__init__.py": f"# {salt}\n",
        "app/main.py": (
            f"# {salt}\nimport use.user\nimport imp.importer\nimport other.plain\n"
            + "".join(f"import {name}.leaf\n" for name in _LEAVES)
            + "total = use.user.value + imp.importer.value + other.plain.value + "
            + " + ".join(f"{name}.leaf.value" for name in _LEAVES)
            + "\n"
        ),
        "mac/__init__.py": f"# {salt}\n",
        "mac/macros.hy": f"; {salt}\n(defmacro answer [] (+ 1 {macro_add}))\n",
        "use/__init__.py": f"# {salt}\n",
        "use/user.hy": f"; {salt}\n(require mac.macros [answer])\n(setv value (answer))\n",
        "imp/__init__.py": f"# {salt}\n",
        "imp/importer.hy": f"; {salt}\n(import mac.macros)\n(setv value 10)\n",
        "other/__init__.py": f"# {salt}\n",
        "other/plain.hy": f"; {salt}\n(setv value 100)\n",
    }
    for name in _LEAVES:
        files[f"{name}/__init__.py"] = f"# {salt}\n"
        files[f"{name}/leaf.hy"] = f"; {salt}\n(setv value {1000 + leaf})\n"
    return files


def _write(root: Path, files: dict[str, str]) -> None:
    """file を置く。"""
    for rel, text in files.items():
        path = root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)


def _copy_tree(source: Path, dest: Path, changed: dict[str, str]) -> None:
    """source の木の source を dest へ hardlink で写し(__pycache__ と根の隠し file — 完成の印・閉包の表 — は写さない)、changed の file
    だけを新しく書く(準備の MaterializeTree と同じ形 — 変わった path の旧い file は写さない)。"""
    for path in sorted(source.rglob("*")):
        rel = path.relative_to(source)
        if path.is_dir() or "__pycache__" in rel.parts or rel.name.startswith(".") or rel.as_posix() in changed:
            continue
        (dest / rel).parent.mkdir(parents=True, exist_ok=True)
        os.link(path, dest / rel)
    _write(dest, changed)


@dataclass(frozen=True)
class _Rig:
    """件をまたいで使う物: hook = compile を数える sitecustomize の dir・prefix = 道具自身の import の .pyc の dir(checkout の外)。"""

    hook: Path
    prefix: Path


@dataclass(frozen=True)
class _Bake:
    """1 回の焼きの観測: compiled = compile の口を通った木の中の Hy の source(名の順)・counts = 木の報告の行の数・carried = 焼きの道具の
    引き継ぎの行の数(carried・trusted・checked — 行が無ければ空)。"""

    compiled: list[str]
    counts: dict[str, int]
    carried: dict[str, int]
    stderr: str


def _tool(
    tree: Path, store: Path, rig: _Rig, compiled: Path, *, inherit: Path | None, write: bool = False, jobs: int = 1,
    same_commit: bool = False, audit: Path | None = None,
) -> subprocess.CompletedProcess[str]:
    """本番の準備と同じ引数の形で道具を起こす(--entries app.main・在れば --inherit・same_commit なら --inherit-same-commit 1)。
    audit = 木の中の source と .pyc を読みで開いた process を 1 行ずつ書く file(sitecustomize の audit hook — 親か pool の子か)。"""
    return subprocess.run(
        [
            "env", *(["-u", "PYTHONDONTWRITEBYTECODE"] if write else ["PYTHONDONTWRITEBYTECODE=1"]), f"PYTHONPYCACHEPREFIX={rig.prefix}",
            f"DOEFF_HY_CODE_STORE={store}", f"PYTHONPATH={rig.hook}", f"BAKE_COMPILED_LOG={compiled}",
            *([f"BAKE_AUDIT_LOG={audit}", f"BAKE_AUDIT_ROOT={tree}"] if audit is not None else []),
            sys.executable, "-m", "hy", str(TOOL), "--revision", "r", "--tree", str(tree), "--roots", ".", "--jobs", str(jobs),
            "--entries", "app.main", *(["--inherit", str(inherit)] if inherit is not None else []),
            *(["--inherit-same-commit", "1"] if same_commit else []),
        ],
        capture_output=True, text=True, cwd=tree, timeout=180, check=False,
    )


def _bake(
    tree: Path, store: Path, rig: _Rig, *, inherit: Path | None, jobs: int = 1, same_commit: bool = False, audit: Path | None = None,
) -> _Bake:
    """道具を起こし、compile した木の中の Hy の source と報告の行の数を返す。"""
    compiled = tree.parent / f"{tree.name}.compiled.log"
    completed = _tool(tree, store, rig, compiled, inherit=inherit, jobs=jobs, same_commit=same_commit, audit=audit)
    assert completed.returncode == 0, completed.stderr
    lines = compiled.read_text().split() if compiled.exists() else []
    names = sorted({str(Path(line).relative_to(tree)) for line in lines if Path(line).is_relative_to(tree)})
    tree_line = next((line for line in completed.stderr.splitlines() if f"tree={tree} " in line), "")
    counts = {k: int(v) for k, v in (part.split("=", 1) for part in tree_line.split() if "=" in part) if v.isdigit()}
    carried_line = re.search(r"carried=(\d+) trusted=(\d+) checked=(\d+)", completed.stderr)
    carried = {} if carried_line is None else dict(zip(("carried", "trusted", "checked"), map(int, carried_line.groups())))
    extra = re.search(r"reread=(\d+) reread_why=(\S+) mark_reread=(\d+) uncarried=(\d+)", completed.stderr)
    if extra is not None:
        carried |= {"reread": int(extra.group(1)), "mark_reread": int(extra.group(3)), "uncarried": int(extra.group(4))}
    return _Bake(names, counts, carried, completed.stderr)


def _import_total(tree: Path, rig: _Rig, store: Path) -> int:
    """用意した木を子の job と同じく import し、app.main の合計を読む(子は bytecode を書かない)。"""
    completed = subprocess.run(
        ["env", f"PYTHONPYCACHEPREFIX={rig.prefix}", "PYTHONDONTWRITEBYTECODE=1", f"DOEFF_HY_CODE_STORE={store}",
         sys.executable, "-c", _IMPORT, str(tree)],
        capture_output=True, text=True, cwd=tree, timeout=180, check=False,
    )
    assert completed.returncode == 0, completed.stderr
    return int(completed.stdout.split()[-1])


def _pyc_files(tree: Path) -> dict[str, tuple[int, bytes]]:
    """木の .pyc ごとの #(inode 中身)(写し元の .pyc が書き換えられていない事を見る)。"""
    return {str(p.relative_to(tree)): (p.stat().st_ino, p.read_bytes()) for p in sorted(tree.rglob("*.pyc"))}


@pytest.fixture(scope="module")
def rig(tmp_path_factory: pytest.TempPathFactory) -> _Rig:
    """hook を置き、道具を 1 度だけ .pyc を書く設定で起こして、道具自身の import の .pyc を prefix の dir に作る。"""
    base = tmp_path_factory.mktemp("rig")
    hook, prefix, warm = base / "hook", base / "pyc", base / "warm"
    hook.mkdir()
    (hook / "sitecustomize.py").write_text(_COMPILED_HOOK)
    _write(warm, _files("warm"))
    completed = _tool(warm, base / "store", _Rig(hook, prefix), base / "warm.compiled.log", inherit=None, write=True)
    assert completed.returncode == 0, completed.stderr
    return _Rig(hook, prefix)


@dataclass(frozen=True)
class _First:
    """1 回目に焼いた木(写し元)・その保存先・件の註。"""

    tree: Path
    store: Path
    salt: str


@pytest.fixture
def first(tmp_path: Path, rig: _Rig) -> _First:
    """1 回目の木を空の保存先で焼く(全部を焼き、閉包の表を木の根に置く)。"""
    store, salt, tree = tmp_path / "store", tmp_path.name, tmp_path / "first"
    _write(tree, _files(salt))
    baked = _bake(tree, store, rig, inherit=None)
    assert baked.compiled == sorted(_HY_SOURCES), baked.compiled
    assert (tree / ".doeff-closure-table.json").is_file()
    return _First(tree, store, salt)


def test_a_five_changed_sources_are_the_only_work_and_the_rest_is_reused_unchecked(first: _First, rig: _Rig, tmp_path: Path) -> None:
    """受入(1): 写し元から source の 5 file だけが変わった版では、焼きの道具が保存先を引くか焼く数が変わった 5 本以下になり、残りは
    照らさずに reused になる(trusted = reused・checked = 0)。compile も変わった 5 本だけ。写し元の木の .pyc は書き換わらない。
    直す前は、写し元の .pyc を引き継がず、全部(計画の全数)を保存先で引いて照らした(reused 0)。"""
    before = _pyc_files(first.tree)
    changed = {f"{name}/leaf.hy": f"; {first.salt}\n(setv value {2000 + index})\n" for index, name in enumerate(_LEAVES)}
    second = tmp_path / "second"
    _copy_tree(first.tree, second, changed)
    baked = _bake(second, first.store, rig, inherit=first.tree)
    assert baked.compiled == sorted(changed), baked.compiled
    looked_up = baked.counts.get("stored", 0) + baked.counts.get("rebuilt", 0) + baked.counts.get("fetched", 0)
    assert looked_up <= len(changed), baked.counts
    assert baked.counts.get("reused", 0) >= len(_HY_SOURCES) - len(changed), baked.counts
    assert baked.carried.get("trusted") == baked.counts.get("reused") and baked.carried.get("checked") == 0, (baked.carried, baked.counts)
    assert "closure_carried=" in baked.stderr and "closure_reread=5 " in baked.stderr, baked.stderr
    assert _import_total(second, rig, first.store) == 2 + 10 + 100 + sum(2000 + i for i in range(len(_LEAVES)))
    assert _pyc_files(first.tree) == before


def test_b_a_changed_macro_definition_checks_its_users_again_instead_of_reusing(first: _First, rig: _Rig, tmp_path: Path) -> None:
    """受入(2): macro の定義元が変わった版では、その macro を使う側(use)は照らさずに reused にはならず、照らし直されて新しい展開で
    焼き直される(checked ≥ 1・compile に use が在る)。macro の定義元を import だけする側(imp)・無関係・葉は照らさずに残す。"""
    second = tmp_path / "second"
    _copy_tree(first.tree, second, {"mac/macros.hy": f"; {first.salt}\n(defmacro answer [] (+ 1 5))\n"})
    baked = _bake(second, first.store, rig, inherit=first.tree)
    assert baked.compiled == ["mac/macros.hy", "use/user.hy"], baked.compiled
    assert baked.carried.get("checked", 0) >= 1, baked.carried
    assert baked.carried.get("trusted", 0) >= len(_HY_SOURCES) - 2, baked.carried
    assert baked.counts.get("reused", 0) == baked.carried.get("trusted"), (baked.counts, baked.carried)
    assert _import_total(second, rig, first.store) == 6 + 10 + 100 + 5 * 1000


def test_c_without_a_source_tree_the_preparation_writes_from_the_store_as_before(first: _First, rig: _Rig, tmp_path: Path) -> None:
    """写し元を渡さない準備(写し元の無い root・依存のキーの違う root)は今までどおり保存先から書く: 引き継ぎの行は無く、焼き直しは 0。"""
    second = tmp_path / "second"
    _write(second, _files(first.salt))
    baked = _bake(second, first.store, rig, inherit=None)
    assert baked.carried == {} and baked.compiled == [], (baked.carried, baked.compiled)
    assert baked.counts.get("rebuilt") == 0 and baked.counts.get("stored", 0) >= len(_HY_SOURCES), baked.counts


def test_d_reported_counts_carries_carried_trusted_checked_and_carry_seconds(first: _First, rig: _Rig, tmp_path: Path) -> None:
    """焼きの道具の stderr の carried・trusted・checked・carry_s と内訳の行が env_translation の reported-counts・compile-notes と
    env_prepare の bake-line に読まれて BytecodeCounts と準備の記録に残り、写し元の無い回では None になること。"""
    from doeff import run
    from doeff_cluster._worker.core.env_prepare import bake_line
    from doeff_cluster._worker.intent.env_prepare_model import BytecodeTree
    from doeff_cluster._worker.protocol.env_translation import compile_notes, reported_counts

    second = tmp_path / "second"
    _copy_tree(first.tree, second, {"mac/macros.hy": f"; {first.salt}\n(defmacro answer [] (+ 1 7))\n"})
    baked = _bake(second, first.store, rig, inherit=first.tree)
    assert re.search(r"carried=\d+ trusted=\d+ checked=\d+ carry_s=[0-9.]+", baked.stderr), baked.stderr
    counts = run(reported_counts(baked.stderr, (BytecodeTree(tree=str(second), roots=(".",), declared=True),)))
    assert counts is not None
    assert counts.carried == baked.carried["carried"]
    assert counts.trusted == baked.carried["trusted"]
    assert counts.checked == baked.carried["checked"]
    assert counts.carry_seconds is not None
    assert counts.carry_seconds >= 0.0
    line = run(bake_line(counts))
    assert isinstance(line, str), line
    assert "Call(" not in line, line
    assert f"carried={counts.carried} trusted={counts.trusted} checked={counts.checked} carry_s=" in line, line
    notes = run(compile_notes(baked.stderr))
    assert any(n.startswith("写し元の木から引き継いだ .pyc:") and "carry_s=" in n for n in notes), notes
    assert any(n.startswith("焼きの内訳:") for n in notes), notes
    assert any(n.startswith("compile_s の内訳:") for n in notes), notes

    plain = tmp_path / "plain"
    _write(plain, _files(first.salt))
    plain_baked = _bake(plain, first.store, rig, inherit=None)
    plain_counts = run(reported_counts(plain_baked.stderr, (BytecodeTree(tree=str(plain), roots=(".",), declared=True),)))
    assert plain_counts is not None
    assert (plain_counts.carried, plain_counts.trusted, plain_counts.checked, plain_counts.carry_seconds) == (None, None, None, None)


#: 焼きの道具が木ごとに書く引き継ぎの記録(_foundation/bytecode_pool.hy の RECORD-FILE)。
_RECORD = ".doeff-bytecode-record.json"


def _copy_fresh(source: Path, dest: Path) -> None:
    """source の木の source を dest へ中身ごと新しく写す(hardlink にしない — 読み専用の mount で置いた同じ commit の木と同じく、写し元と
    同じ file には見えない。__pycache__ と根の隠し file は写さない)。"""
    for path in sorted(source.rglob("*")):
        rel = path.relative_to(source)
        if path.is_dir() or "__pycache__" in rel.parts or rel.name.startswith("."):
            continue
        (dest / rel).parent.mkdir(parents=True, exist_ok=True)
        (dest / rel).write_bytes(path.read_bytes())


def _reads(audit: Path) -> list[tuple[str, str]]:
    """audit の file の行を #(親か子か 読んだ path) の列にする(file が無ければ空 — 1 本も読んでいない)。"""
    if not audit.exists():
        return []
    return [(parts[1], parts[3]) for parts in (line.split("\t") for line in audit.read_text().splitlines()) if len(parts) == 4]


def _pool_parent_reads(audit: Path) -> list[str]:
    """焼きの道具(bytecode_pool.hy)の親の process が木の .pyc と source を読みで開いた path の列(閉包の歩みは準備の道具の別の
    process で、写し元と同じ中身と確かめられない source を読む — それは照らしでないので数えない)。"""
    if not audit.exists():
        return []
    return [
        parts[3] for parts in (line.split("\t") for line in audit.read_text().splitlines())
        if len(parts) == 4 and parts[1] == "main" and parts[2].endswith("bytecode_pool.hy")
    ]


def _recorded_entries(tree: Path) -> list[Path]:
    """木の引き継ぎの記録の行が指す保存先の code の entry(行ごとに 1 つ — null の行が在れば失敗)。"""
    import json

    rows = json.loads((tree / _RECORD).read_text())["rows"]
    assert rows and all(row[1] is not None for row in rows.values()), rows
    return sorted({Path(row[1]) for row in rows.values()})


def _age(paths: list[Path], seconds: int) -> None:
    """paths の時刻を seconds 秒前にする(保存先の印を進める回 — code_store の TOUCH_AFTER_SECONDS より古い物 — を作る)。"""
    import time

    at = time.time() - seconds
    for p in paths:
        os.utime(p, (at, at))


def test_e_a_same_commit_tree_on_another_device_is_carried_whole_without_reading(first: _First, rig: _Rig, tmp_path: Path) -> None:
    """受入 c8590982d・cd0bc6895: 写し元と同じ commit の木を、hardlink でなく中身ごと写した(読み専用の mount と同じく同じ file に
    見えない)木は、--inherit-same-commit 1 で全部の source を写し元と同じ中身と扱う: 閉包は 1 本も読み直さず、macro の変わらない版の
    引き継ぎは trusted = carried・checked = 0・記録で決められない物 0。照らさずに残した物の .pyc と source は、どの process も読まない
    (audit hook — 全量読みと marshal.loads をしない)。保存先の印を進める回(.pyc と entry が 1 日より古い)も、記録の entry を直に進めて
    読み直さない(mark_reread = 0)。
    直す前は同じ file に見えない木の全 module が changed に入り、macro を使う全部が照らしへ落ちた(依存の repo の 563 本・業務の木の
    3,460 本 — 2026-11-24)。反例 = --inherit-same-commit を渡さない同じ木は、引き継げない物(uncarried)が出て、閉包の表も引き継がない(closure_carried=0)。"""
    entries = _recorded_entries(first.tree)
    assert all(p.is_file() for p in entries), entries
    _age(sorted(first.tree.rglob("*.pyc")) + entries, 3 * 24 * 3600)
    before = {p: p.stat().st_mtime for p in entries}
    second, audit = tmp_path / "second", tmp_path / "second.audit"
    _copy_fresh(first.tree, second)
    baked = _bake(second, first.store, rig, inherit=first.tree, jobs=2, same_commit=True, audit=audit)
    assert baked.compiled == [], baked.compiled
    assert baked.carried.get("checked") == 0 and baked.carried.get("reread") == 0, (baked.carried, baked.stderr)
    assert baked.carried.get("trusted") == baked.carried.get("carried") == baked.counts.get("reused"), (baked.carried, baked.counts)
    assert baked.carried.get("uncarried") == 0 and baked.carried.get("mark_reread") == 0, baked.carried
    assert "closure_reread=0 " in baked.stderr, baked.stderr
    assert _reads(audit) == [], _reads(audit)
    assert [p for p in entries if p.stat().st_mtime <= before[p]] == [], "保存先の entry の印が進んでいない"
    assert (second / _RECORD).is_file()
    assert _import_total(second, rig, first.store) == 2 + 10 + 100 + 5 * 1000

    plain = tmp_path / "plain"
    _copy_fresh(first.tree, plain)
    unflagged = _bake(plain, first.store, rig, inherit=first.tree, jobs=2)
    assert unflagged.carried.get("uncarried", 0) > 0 and "closure_carried=0" in unflagged.stderr, unflagged.stderr


@pytest.mark.parametrize(
    ("case", "why"),
    [("missing", "記録が無い"), ("broken", "記録が壊れている"), ("unknown-commit", None), ("one-job", "並列数が_1")],
)
def test_f_each_fallback_names_its_reason_and_count_and_never_checks_in_the_parent(
    first: _First, rig: _Rig, tmp_path: Path, case: str, why: str | None,
) -> None:
    """受入 c66808718: 既定の動きの外へ落ちる道(写し元に記録の無い古い root・記録が壊れている・mount の木の commit が決まらない・
    並列の pool が立たない)は、どれも引き継ぎの行か 1 行の訳に訳と本数を出し、照らしは pool の子が回す(親の process は木の .pyc と
    source を読まない — 並列数 1 の回だけは訳を名乗って親が順に回す)。どの道でも準備は正しく終わり、落ちた root も自分の記録を書くので、
    その root を写し元にした次の準備は記録で決められない物が 0 に戻る。依存のキーの違う root(写し元を渡さない)は test_c の形。"""
    record = first.tree / _RECORD
    assert record.is_file()
    second, audit = tmp_path / "second", tmp_path / "second.audit"
    if case == "missing":
        record.unlink()
    elif case == "broken":
        record.write_text("{")
    if case == "unknown-commit":
        _copy_fresh(first.tree, second)
    else:
        _copy_tree(first.tree, second, {})
    jobs = 1 if case == "one-job" else 2
    baked = _bake(second, first.store, rig, inherit=first.tree, jobs=jobs, audit=audit)
    assert baked.compiled == [], baked.compiled
    assert _import_total(second, rig, first.store) == 2 + 10 + 100 + 5 * 1000
    if case in ("missing", "broken"):
        assert baked.carried.get("reread") == baked.carried.get("carried") > 0, baked.carried
        assert f"reread_why={why}:{baked.carried['carried']}" in baked.stderr, baked.stderr
        assert "写し元の引き継ぎの記録を使えない" in baked.stderr, baked.stderr
    if case == "unknown-commit":
        assert baked.carried.get("uncarried", 0) > 0 and baked.carried.get("carried") == 0, baked.carried
    if case == "one-job":
        assert baked.carried.get("reread") == 0, baked.carried
    else:
        reads = _reads(audit)
        assert any(role == "child" for role, _ in reads), reads
        assert _pool_parent_reads(audit) == [], _pool_parent_reads(audit)
    if case in ("missing", "broken", "one-job"):
        third = tmp_path / "third"
        _copy_tree(second, third, {})
        again = _bake(third, first.store, rig, inherit=second, jobs=2)
        assert again.carried.get("reread") == 0 and again.carried.get("checked") == 0, (again.carried, again.stderr)


def test_g_the_one_job_fallback_names_itself(first: _First, rig: _Rig, tmp_path: Path) -> None:
    """並列の pool を立てない回(並列数 1)は、親が順に用意する事を訳と本数の 1 行で名乗る(黙って 1 本の process に落ちない)。"""
    second, audit = tmp_path / "second", tmp_path / "second.audit"
    _copy_fresh(first.tree, second)
    baked = _bake(second, first.store, rig, inherit=first.tree, jobs=1, audit=audit)
    assert re.search(r"並べずにこの process で順に用意する: 訳=並列数が 1 本数=\d+", baked.stderr), baked.stderr
    # 名乗った回だけは焼きの道具の親が読む(test_f の「親は読まない」の数え方が親の読みを見分けられる事の裏づけ)。
    assert _pool_parent_reads(audit) != [], _reads(audit)
