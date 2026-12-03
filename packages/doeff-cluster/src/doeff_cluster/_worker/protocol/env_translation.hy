;;; 実行環境(root)の準備の要求を汎用の effect へ訳す handler(env-translation)と、準備の process の要求と答えの JSON(2026-09-26・翻訳の形
;;; 2026-09-27・#2028 で env_handlers.hy から移した — 準備の process の入口 main は worker/entry/env_tool)。
;;;
;;; worker(worker/protocol/env_store の env-host)は root 1 つの準備を、worker 自身の環境の入口(worker/entry/env_tool)を別の process として
;;; 起こす(worker のループは待たない・worker の process は変わらない)。
;;; 準備の判断は env_prepare の prepare-env。env-translation は準備の要求(env_prepare の effect)を doeff の汎用の effect へ訳し直すだけで、
;;; 自分では I/O をしない(本番と模擬で同じ 1 つ):
;;;   子 process       RunProcess(git・uv・tar)— 本番 = subprocess-handler・模擬 = scripted-process-handler と env_world の台本
;;;   file system     StatPath・ReadText・ReadBytes・WriteText・AppendText・MakeDirectory・ListDirectory・WalkTree・LinkFile・RenamePath・
;;;                   RemoveTree・AcquireLock・ReleaseLock・ReadDiskFree — 本番 = os-file-handler・模擬 = memory-file-handler
;;; 設定は Ask で読む:
;;;   runtime-env.state         worker の世代ごとの state dir(probe/ を置く)
;;;   runtime-env.shared        世代をまたいで分け合う dir(mirrors/・wheels/・python/・locks/ を置く — 同じ機体に同じ名の worker の 2 つの
;;;                             世代が並ぶ時も重い cache を作り直さない・AL-D2。1 つの dir の形では state と同じ値)
;;;   runtime-env.uv-cache      uv の子の cache の dir(UV_CACHE_DIR — worker の --uv-cache・起動の script の DOEFF_UV_CACHE_DIR・既定は state の下の uv-cache)
;;;   runtime-env.repo-keys     鍵の表 = URL → deploy key の file(空文字 = 鍵なし)。URL を断る表ではない — 表に無い URL は宣言の綴りのまま
;;;                             鍵なしで clone する。宣言の url は同じ repo の別の綴り(ssh と https)でも表の項目に引き当て、clone と deploy key は
;;;                             表の綴りで引く(listed-url)
;;;   runtime-env.code-prepare  bytecode を作る道具(worker 自身の code の code_prepare.hy)の path
;;;   runtime-env.uv            uv の命令(既定 "uv" — PATH で引く)
;;;   runtime-env.progress      処理ステージの進みの印の file(空 = 書かない)
;;;   runtime-env.notes         準備の記録の行を足す file(入口の既定 /dev/stderr)
;;;   runtime-env.tree-mount    repo の木を読み専用の mount として置く命令の雛形(空白で語に分け、語の中の {commit} と {dir} を埋める —
;;;                             空 = 置かない)。命令が通れば木の file を写さない。断った・失敗した・置いた dir が空の時は、今までの写しか
;;;                             展開で置く(準備を止めない — 断りは準備の記録の行に残す)
;;;   runtime-env.tree-unmount  mount で置いた木を外す命令の雛形({dir} を埋める — 空 = 外さない)。途中で止まった root を脇へ退ける前に、
;;;                             root の下の mount 点(この process の mount の表)ごとに撃つ
;;;
;;; root の .pyc の置き場(CompileTrees の pycache — root の直下の ROOT-PYCACHE)は、焼く前に答え手が作る。worker の環境に
;;; PYCACHE-RAM-ENV(RAM の dir — tmpfs など)が在れば、置き場はその下の root ごとの dir(名 = 置き場の path の digest16)への symlink に
;;; する(.pyc の書きが disk に届かない — root の掃除 env_store の sweep-leftovers が symlink の先も消す)。置き場は root の venv が持つ:
;;; root の venv には、置き場を木の source だけに使う口(_foundation/pycache_scope.py — 標準 library と venv の package は隣の
;;; __pycache__ を読み続ける)を import の根の .pth と一緒に置き、口の隣の file(pycache_scope の PREFIX_FILE)へ置き場の path を書く
;;; (WriteImportRoots が空で置き、CompileTrees が焼く前に置き場を書く)。その venv の python は起こし方に関わらず起動の .pth でこの
;;; file を読むので、焼く道具・準備の確かめの子・worker が起こす子のどれにも PYTHONPYCACHEPREFIX を渡さない。uv sync の段は
;;; PYTHONDONTWRITEBYTECODE を置き、build hook(root の venv の外の build の環境の python)が木の source の .pyc を木の中へ書かない
;;; (--compile-bytecode は py_compile で書くので、入れた package は焼かれる)。
;;;
;;; git の子の環境は env-mode EXTEND(親を継いで足す)で、足すのは git-environment の 2 つだけ。uv の子は EXTEND に env-drop UV-DROP(呼び手の
;;; venv と uv の設定を持ち込まない)を添え、cache は runtime-env.uv-cache・Python は worker の state dir の下で共有する(UV_CACHE_DIR・UV_PYTHON_INSTALL_DIR)。uv 自身が
;;; process の間の錠を持つ。mirror は URL ごと、native の wheel は package ごとに file の錠(AcquireLock)で排他にする(wheel の鍵と保存先は build の口の物)。
;;; 木は、写し元(同じ repo を持つ完成済みの root の、その repo の木)が在れば、その commit の追跡する普通の file のうち新しい commit まで変わらない
;;; 物だけを LinkFiles(os.link — hardlink・1 回の効果)で写し、変わった path と symlink の新しい中身を git archive と tar で置く — .venv・__pycache__・
;;; 完成マーカーなど追跡しない物は写さず、変わる path の旧い file は写さないので、写し元の file をその場で書き換えない(#3677)。写しは
;;; 外の cp を起こさない(GNU の書き方 cp -al --parents -t は macOS の BSD の cp が断り、Mac の worker は毎回全部を展開して、消した root の
;;; 中身を APFS の local snapshot が 24 時間持った)。写し元が無い・写せない時は git archive と tar で全部を展開する。
;;; git archive と tar は StartProcess/PollProcess で起こし、待つ間 FIRST-WATCH-SECONDS から倍にして WATCH-SECONDS までの間隔ごとに子の書いた量(archive の大きさ・tar -v の一覧の大きさ)を読んで、
;;; 増えた時だけ進みの印(runtime-env.progress)を触る。量が増えない子は印を触らず、worker が停滞の窓で止める(時間だけで触る heartbeat は入れない)。
;;; 子の間の区切りでも触る: git archive の後・tar の展開の前、写しの link-unchanged の後・place-paths の前(stage-trees は repo ごとにも触る)。
(require doeff-hy.macros [defk deff defhandler <- val var])
(require doeff-hy.record [defrecord])
(val MODULE-TAGS {:context "worker" :role "protocol"})
(import dataclasses [dataclass])
(import hashlib)
(import json)
(import posixpath)
(import re)
(import shlex)
(import sys)
(import datetime [datetime])
(import doeff [Program Pure])
(import doeff_time [GetTime Delay])
(import doeff_core_effects [Ask])
(import doeff_core_effects [EnvEntry EnvMode ProcessOutcome ReadEnvironment RunProcess StartProcess PollProcess StopProcess ProcessStarted ProcessNotStarted ProcessRunning ProcessExited]
        doeff_core_effects._process_effects [NOT_STARTED_CODE :as _NOT-STARTED-CODE])
(import doeff_core_effects [PathKind FileFailed PathStat DirEntry LockHeld StatPath ReadText ReadBytes WriteText WriteBytes AppendText MakeDirectory ListDirectory WalkTree LinkFile LinkFiles MakeSymlink RenamePath RemoveTree AcquireLock TryLock LockBusy ReleaseLock ReadDiskFree])
;; uv の子に継がせない変数の型(UV-DROP)・足す変数・native の wheel の錠と build の口の報告の読みは、起動の script(worker/entry/boot_wheel)と
;; 共有する定義点 native_wheel の物。
(import doeff_cluster._shared.core.native_wheel [UV-DROP WHEEL-REPORT-ENV NotReported reported-built uv-environment :as uv-variables wheel-lock])
(import doeff_cluster._shared.intent.runtime_env_model [EnvFailure EnvFailureKind RepoLocation RuntimeEnv])
(import doeff_cluster._shared.intent.job_model [CHILD-ENTRY-PLACES])
(import doeff_cluster._shared.core.runtime_env_rules [runtime-env-of-json url-location])
(import doeff_cluster._worker.core.env_upkeep [LayerSample layer-sample-of-text])
(import doeff_cluster._worker.core.env_prepare [
                     
                      env-marker->json volume-of-mountinfo mounts-under prepare-env] doeff_cluster._worker.intent.env_prepare_model [StageStarted PrepareNote DiskFree ReadVolume ReadCgroupMemory ReadLayerSample VolumeKind EnsureMirror FetchCommit MaterializeTree CopyVenv VenvCopied VenvRefused UseSharedVenv ShareVenv VenvShared EnsureNativeWheel SyncProject InstallWheels WriteImportRoots ReadEditableRoots ReadHyVersion CompileTrees ProbeImports WriteEnvMarker MirrorReady FetchState WheelOrigin WheelReady SyncReport BytecodeTree TreeProblem BytecodeReport ProbeReport PrepareRequest KnownRoot TreeSource TreePlaced TREE-COPY TREE-EXPAND TREE-MOUNT EnvReady ROOTS-PTH PYCACHE-SCOPE-MODULE PYCACHE-SCOPE-PTH PYCACHE-SCOPE-LINE SHARED-VENV-PTH SHARED-HOOKS-PTH] doeff_cluster._shared.intent.env_marker_model [BytecodeCounts FileSha256 ENV-MARKER TreeCounts])
(import inspect)
(import doeff_cluster._foundation.pycache_scope :as pycache-scope)
;; venv へ写す置き場の口の source(worker 自身の file — import の時に 1 度だけ読む code の値。準備の file の効果の外: 模擬の世界の file にも
;; 同じ中身を書く)。
(val PYCACHE-SCOPE-SOURCE (inspect.getsource pycache-scope))

(val DETAIL-CHARS 600)
;; この process の mount の表(置き場の disk の種類を読む — #3676)。
(val MOUNT-TABLE "/proc/self/mountinfo")
;; git archive の 1 回の命令に渡す path の数(命令の引数の長さの上限 — 数千 file の差でも収まる数ずつ分ける)。
(val PATHS-PER-COMMAND 500)
;; 木を置く子(git archive・tar)の書いた量を読み直す間隔の上限(秒)。進みの印の停滞の窓(runtime-env の stall-seconds — 数百秒)よりずっと短い。
(val WATCH-SECONDS 5.0)
;; 子を起こした後の最初の読み直しの間隔(秒)。読み直すたびに倍にして WATCH-SECONDS まで延ばす — 初めから WATCH-SECONDS で眠ると、
;; 数十 ms で終わる子(数 file の git archive・tar)も 1 つ 5 秒かかり、準備 1 回の木の段が repo 1 つで 10 秒に延びた。
(val FIRST-WATCH-SECONDS 0.05)
;; 木を置く子が量を進めた時に進みの印へ書く名(木の処理ステージの名と同じ — 印の中身は診断だけで、読む側は時刻しか見ない)。
(val TREE-STAGE "tree")
;; git ls-tree の mode のうち、hardlink で写さない物(symlink・submodule の commit)— 変わらなくても mirror から置く(os.link は symlink を
;; 辿って先の file に名を付けるので、symlink のまま写せない)。
(val UNLINKED-MODES #("120000" "160000"))
;; uv の出力で「lock が古い」と「一時の失敗(network)」を見分ける語。
(val LOCK-STALE-PATTERN (re.compile r"(?i)lockfile .*needs to be updated|lock file .*needs to be updated|--locked"))
(val NETWORK-PATTERN (re.compile r"(?i)failed to fetch|error sending request|dns error|connection (?:refused|reset)|timed out|could not resolve|temporary failure|could not read from remote"))
(val PYTHON-PATTERN (re.compile r"(?i)no interpreter found|failed to download .*python|python .*not found|no python"))
(val PREPARED-PATTERN (re.compile r"Prepared (\d+) package"))
;; worker の container の cgroup(v2)の memory の出来事の数え(oom_kill = memory の上限で殺した process の数)。組みの子の終わりが memory の
;; 上限によるかを、子の前後のこの数の差で読む(#3668・memory-killed)。読めない機体(cgroup v1・file が無い)では差を 0 と読む。
(val CGROUP-MEMORY-EVENTS "/sys/fs/cgroup/memory.events")
(val OOM-KILL-PATTERN (re.compile r"(?m)^oom_kill (\d+)$"))
;; 同じ cgroup の memory の file の dir(組みの山を測る ReadCgroupMemory が memory.current と memory.peak を読む — #3748)。
(val CGROUP-DIR "/sys/fs/cgroup")
;; signal 9(SIGKILL)での子の終わりの番号(子 process の答えは負の signal の番号)。
(val KILLED-CODE -9)
;; 焼く道具(worker/entry/code_prepare.hy)の stderr の報告の行: 全体の行(stored=… rebuilt=… reused=… failed=… compile_s=… closure_s=…
;; scan_s=… fetched=… — 全部の欄を読む・#3607 の H2・#3675・#3858)と、木ごとの行(tree=<--tree の綴り> stored=… rebuilt=… reused=… failed=…
;; fetched=… problem=<文|->)。行の頭には slog の印(INFO など)が付く。木の綴りは root の下の path(空白を含まない)。秒は道具が小数 2 桁に丸めて書く。
;; fetched(分け合う保存先から書いた数 — ADR-DOE-BUILD-002 R8)の無い行は 0 と読む(分け合う保存先を知らない道具の行)。
(val COMPILED-PATTERN
  (re.compile r"stored=(\d+) rebuilt=(\d+) reused=(\d+) failed=(\d+) compile_s=([0-9.]+) closure_s=([0-9.]+) scan_s=([0-9.]+)(?: fetched=(\d+))?"))
(val TREE-PATTERN
  (re.compile r"(?m)tree=(\S+) stored=(\d+) rebuilt=(\d+) reused=(\d+) failed=(\d+)(?: fetched=(\d+))? problem=(.*)$"))
;; 焼いた並列数の行(bake_plan の jobs-line — 無ければ並列数を None と読む)。
(val BAKE-JOBS-PATTERN (re.compile r"bake_jobs=(\d+)"))
;; 写し元の木からの .pyc の引き継ぎの行(_foundation/bytecode_pool の bake — 引き継ぎの無い回は行が無いので None と読む)。
(val CARRIED-PATTERN (re.compile r"carried=(\d+) trusted=(\d+) checked=(\d+)(?: carry_s=([0-9.]+))?"))
;; 焼く道具の Note を slog-handler が stderr へ出す時の頭の印(例: `    INFO ...`)。準備の記録へ写す時に外す。
(val SLOG-PREFIX-PATTERN (re.compile r"^\s*(?:DEBUG|INFO|WARNING|ERROR)\s+"))
(val NO-TREE-LINE "焼く道具の報告にこの木の行が無い")
;; file system の effect の答えの型の和(失敗・様子・錠・中身・一覧・空きの byte・答えの無い書き)。
(val FILE-ANSWER (| FileFailed PathStat LockHeld str bytes tuple int None))

;; 準備の確かめ(処理ステージ 10)の本体。root の venv の hy で、cwd = 空の作業 dir から起こす(子と同じ起こし方)。
;; 出力 = JSON 1 行 {"childProtocol" 版 "misplaced" [根の外に解けた最上位の名] "entryPlace" 子の入口の置き場か null}。
;; 子の入口の約束の版は root の版ごとの置き場から読む — 新しい置き場を先に、無ければ前の置き場(それより前の doeff で宣言した root)。
;; 片方だけを読むと、worker の版と root の版の組によって約束の版を 0 と読み、起こせる root を env-failed にする(issue #2413 —
;; 2026-10-01 22:20 に service の宣言 1 つが env-failed)。置き場は 3 つ: 共有の区画を _shared へ隠した後(ce175be53 から)
;; ・隠す前の shared/intent(c56fa8634 から)・それより前。古い doeff の root が無くなったら後ろの置き場を外す。
(val CHILD-PROTOCOL-PLACES #("doeff_cluster._shared.intent.runtime_env_model" "doeff_cluster.shared.intent.runtime_env_model"
                             "doeff_cluster.runtime_env_model"))
;; 子の入口の置き場(job_model の CHILD-ENTRY-PLACES の順)のうち、root で job_entry の解ける最初の物を entryPlace に答える(
;; worker は完成の印のこの欄から、root へ送る子の入口と待ちの子の名を選ぶ)。find_spec は親の package を読み込むので、
;; 置き場の無い root では例外になる — 次の置き場へ進む。
(val PROBE-PROGRAM (.join "\n" [
  "(import importlib importlib.util json os sys)"
  "(setv protocol 0)"
  (.format "(for [place [{}]]" (.join " " (gfor p CHILD-PROTOCOL-PLACES (.format "\"{}\"" p))))
  "  (when (= protocol 0)"
  "    (try (setv protocol (getattr (importlib.import-module place) \"CHILD_PROTOCOL\")) (except [Exception] None))))"
  "(setv entry-place None)"
  (.format "(for [place [{}]]" (.join " " (gfor p CHILD-ENTRY-PLACES (.format "\"{}\"" p))))
  "  (when (is entry-place None)"
  "    (try (when (is-not (importlib.util.find-spec (+ place \".job_entry\")) None) (setv entry-place place))"
  "         (except [Exception] None))))"
  "(defn has-source [d] (any (gfor #(p ds fs) (os.walk d) f fs (.endswith f #(\".py\" \".hy\")))))"
  "(setv misplaced [])"
  "(for [root (cut sys.argv 1 None)]"
  "  (setv real (os.path.realpath root))"
  "  (for [entry (sorted (os.listdir root))]"
  "    (setv path (os.path.join root entry))"
  "    (setv name (cond (.startswith entry \".\") None (= entry \"__pycache__\") None"
  "                     (and (os.path.isfile path) (.endswith entry #(\".py\" \".hy\"))) (get (.rsplit entry \".\" 1) 0)"
  "                     (and (os.path.isdir path) (has-source path)) entry True None))"
  "    (when (and name (.isidentifier name))"
  "      (setv spec (try (importlib.util.find-spec name) (except [Exception] None)))"
  "      (setv places (cond (is spec None) [] spec.origin [spec.origin] spec.submodule-search-locations (list spec.submodule-search-locations) True []))"
  ;; 根の中 = 根の dir の下で、根の下の venv(第三者の package の置き場)の外。venv は root の直下(根の外)に在るが、木の中に venv を
  ;; 持つ前の形の root でも同じ答えにするため、根の下の .venv も外す。
  "      (when (not (any (gfor p places :setv rp (os.path.realpath p)"
  "                              (and (.startswith rp (+ real os.sep)) (not-in (+ os.sep \".venv\" os.sep) (cut rp (len real) None))))))"
  "        (.append misplaced name)))))"
  "(print (json.dumps {\"childProtocol\" protocol \"misplaced\" misplaced \"entryPlace\" entry-place}))"]))


(defrecord CommandResult
  "外の命令 1 回の結果(準備の要求の答えを作るため)。"
  (#^ int code)
  (#^ str stdout)
  (#^ str stderr)
  ;; 子の間に cgroup の memory の上限で殺された process の数(uv の子だけが数える — 他の子は 0)。
  (setv #^ int oom-kills 0))


;; --- 汎用の effect を出す道具 ------------------------------------------------------------------

(defk settled [answer what]
  {:pre [(: answer FILE-ANSWER) (: what str)] :post [(: % (| PathStat LockHeld str bytes tuple int None))]}
  "file の effect の答えから失敗(FileFailed)を例外にするため(準備を続けられない I/O の失敗 — 準備の process の失敗として worker が読む)。
   file の effect は答えの型を宣言しない(EffectBase の答えは Any)ので、呼び手は答えを束ねる所で (<- 名 (| 成功の型 FileFailed) effect) と
   型を書く(doeff-hy の _bind-yield が実行時に isinstance で確かめる — #1682)。"
  ;; 型紙の match で FileFailed の欄を取り出す(isinstance では型検査がこの関数の中で答えを狭めない — #1672)。
  (match answer
    (FileFailed :path path :detail detail) (raise (RuntimeError (.format "{}: {} — {}" what path detail)))
    _ answer))


(defk outcome-result [outcome]
  {:pre [(: outcome ProcessOutcome)] :post [(: % CommandResult)]}
  "子 process の答えを命令の結果にするため(起こせなかった理由は stderr に足す)。"
  (CommandResult :code outcome.exit-code :stdout outcome.stdout :stderr (+ outcome.stderr outcome.start-error)))


(defk uv-environment [state-dir uv-cache]
  {:pre [(: state-dir str) (: uv-cache str)] :post [(: % tuple)]}
  "uv の子の環境へ足す変数を作るため: 共有の cache は uv-cache の dir・Python と build の口の保存先は state dir の下に置く(呼び手の venv を外すのは env-drop UV-DROP)。
   変数の定義点は native_wheel.uv-environment の 1 つ — 起動の script が doeff-vm の wheel を組む時も同じ環境で組む。"
  (tuple (gfor v (uv-variables state-dir uv-cache) (EnvEntry :name v.name :value v.value))))


(defk project-uv-environment [state-dir uv-cache venv]
  {:pre [(: state-dir str) (: uv-cache str) (: venv str)] :post [(: % tuple)]}
  "root の project に uv sync・uv run --project を走らせる時、uv が venv を project の木の中(<project>/.venv)でなく root の venv(venv —
   木の外・runtime_env.root-venv)に置き・引くため: uv-environment に UV_PROJECT_ENVIRONMENT を足す(uv の子は呼び手の UV_* を
   継がない — UV-DROP — ので、ここで足す)。"
  (<- env tuple (uv-environment state-dir uv-cache))
  (+ env #((EnvEntry :name "UV_PROJECT_ENVIRONMENT" :value venv))))


(defk oom-kills-now []
  {:pre [] :post [(: % (| int None))]}
  "worker の container の cgroup の oom_kill の数を読むため(組みの子が memory の上限で殺されたかを前後の差で知る)。読めなければ None。"
  (<- read (| str FileFailed) (ReadText CGROUP-MEMORY-EVENTS))
  (match read
    (FileFailed) None
    _ (let [found (.search OOM-KILL-PATTERN read)]
        (if found (int (.group found 1)) None))))


(defk uv-command [args cwd env]
  {:pre [(: args tuple) (: cwd str) (: env tuple)] :post [(: % CommandResult)]}
  "uv を 1 回起こして結果を読むため(env = 親の環境から UV-DROP を外して足す変数)。組みの子が memory の上限で殺されたかを名乗る所は
   ここ 1 つ: 子の前後で cgroup の oom_kill を読み、差を結果に載せる(判断は memory-killed-of)。"
  (<- before (| int None) (oom-kills-now))
  (<- outcome ProcessOutcome (RunProcess :argv args :cwd cwd :env env :env-mode EnvMode.EXTEND :env-drop UV-DROP))
  (<- after (| int None) (oom-kills-now))
  (<- plain CommandResult (outcome-result outcome))
  (CommandResult :code plain.code :stdout plain.stdout :stderr plain.stderr
                 :oom-kills (if (and (is-not before None) (is-not after None)) (max 0 (- after before)) 0)))


(defk memory-killed-of [result what]
  {:pre [(: result CommandResult) (: what str)] :post [(: % (| EnvFailure None))]}
  "組みの子の終わりが cgroup の memory の上限によるなら memory-killed の失敗にするため(恒久 — 同じ上限の下で組み直しても殺される):
   signal 9 で終わり、子の間に oom_kill が増えた時だけ。それ以外(増えていない signal 9 を含む)は None — 呼び手が今の種類で答える。"
  (if (and (= result.code KILLED-CODE) (> result.oom-kills 0))
      (EnvFailure :kind EnvFailureKind.MEMORY-KILLED
                  :detail (.format "{} が signal 9 で終わり、cgroup の memory.events の oom_kill が {} 増えた(memory の上限で殺された)"
                                   what result.oom-kills)
                  :retryable False)
      None))


(defk git-environment [key-file]
  {:pre [(: key-file str)] :post [(: % tuple)]}
  "remote に触る git の子の環境へ足す変数を作るため(許可表の deploy key を使い、対話の問いを出さない — 親の環境は RunProcess の
   env-mode EXTEND が継ぐ)。worker が ssh の命令を持っていれば(起動の script が url ごとの Host の別名を書いた `ssh -F <設定>`)、
   鍵をそれに足す — 置き換えると別名が解けなくなる。"
  (<- seen tuple (ReadEnvironment #("GIT_SSH_COMMAND")))
  (val ssh (if seen (. (get seen 0) value) "ssh"))
  (+ #((EnvEntry :name "GIT_TERMINAL_PROMPT" :value "0"))
     (if key-file
         #((EnvEntry :name "GIT_SSH_COMMAND"
                     :value (.format "{} -i {} -o IdentitiesOnly=yes -o StrictHostKeyChecking=accept-new -o BatchMode=yes" ssh key-file)))
         #())))


(defk git [args env]
  {:pre [(: args tuple) (: env (| tuple None))] :post [(: % CommandResult)]}
  "git を 1 回起こして結果を読むため(env = 親の環境に足す変数 — None なら親の環境のまま)。"
  (<- outcome ProcessOutcome (RunProcess :argv (+ #("git") args) :env env :env-mode EnvMode.EXTEND))
  (<- result CommandResult (outcome-result outcome))
  result)


(defk tail-of [result]
  {:pre [(: result CommandResult)] :post [(: % str)]}
  "失敗の理由に載せる出力の末尾。"
  (val text (.strip (+ result.stderr "\n" result.stdout)))
  (cut text (- DETAIL-CHARS) None))


;; root の .pyc の置き場を RAM の dir に置く時の、その dir を名指す worker の環境変数(頭の註 — 無い・空なら置き場は root の中の dir)。
(val PYCACHE-RAM-ENV "DOEFF_PYCACHE_RAM_DIR")


(defk pycache-place [pycache]
  {:pre [(: pycache str)] :post [(: % None)]}
  "root の .pyc の置き場を作るため(頭の註): 既に在れば(準備のやり直し・symlink の先が消えていても)そのまま。無ければ PYCACHE-RAM-ENV の
   dir の下の root ごとの dir を作って置き場をその symlink にし、名指しが無ければ置き場そのものを dir として作る。"
  (<- seen (| PathStat FileFailed) (StatPath pycache :follow-symlinks False))
  (<- stat PathStat (settled seen "root の .pyc の置き場を読めない"))
  (when (= stat.kind PathKind.MISSING)
    (<- named tuple (ReadEnvironment #(PYCACHE-RAM-ENV)))
    (val ram (next (gfor e named :if (and (= e.name PYCACHE-RAM-ENV) e.value) e.value) None))
    (if (is ram None)
        (do (<- made (| None FileFailed) (MakeDirectory pycache))
            (<- (settled made "root の .pyc の置き場を作れない")))
        (do (<- name str (digest16 pycache))
            (val target (posixpath.join ram name))
            (<- made (| None FileFailed) (MakeDirectory target))
            (<- (settled made "RAM の dir に root の .pyc の置き場を作れない"))
            (<- linked (| None FileFailed) (MakeSymlink pycache target))
            (<- (settled linked "root の .pyc の置き場の symlink を置けない")))))
  None)


(defk digest16 [text]
  {:pre [(: text str)] :post [(: % str)]}
  "URL・キー・path から dir の名を作る(sha256 の頭 16 桁)。"
  (cut (.hexdigest (hashlib.sha256 (.encode text "utf-8"))) 0 16))


(defk listed-url [url repo-keys]
  {:pre [(: url str) (: repo-keys dict)] :post [(: % (| str None))]}
  "宣言の url が名指す repo の、鍵の表の綴り(表の項目の URL)を引くため。完全一致が先・無ければ正体(url-location — 綴りに依らない
   host・owner・name。手元の path は綴りのまま)が等しい項目がちょうど 1 つの時その項目。0 個・2 個以上(同じ repo を表が 2 つの綴りで
   持つ — どちらで取るか決められない)は None(宣言の綴りのまま鍵なしで取る)。
   表は鍵の表 1 つ: 宣言の側は送り手の checkout の remote の綴りのまま送り、worker が自分の表の綴りで取りに行く(2026-09-28 の事故 —
   ssh の remote の checkout から宣言した daily-verify が「表に無い URL」で 10 分落ちた)。"
  (if (in url repo-keys)
      url
      (do (<- wanted RepoLocation (url-location url))
          (var hits #())
          (for [key repo-keys]
            (<- location RepoLocation (url-location key))
            (when (= location wanted)
              (:= hits (+ hits #(key)))))
          (if (= (len hits) 1) (get hits 0) None))))


(defk kind-at [path]
  {:pre [(: path str)] :post [(: % PathKind)]}
  "path の種類を読むため(symlink は辿る)。"
  (<- seen (| PathStat FileFailed) (StatPath path))
  (<- stat PathStat (settled seen "stat できない"))
  stat.kind)


(defk locked [path body]
  {:pre [(: path str) (: body Program)] :post [(: % (| MirrorReady WheelReady EnvFailure))]}
  "錠 path を取って body(Program)を走らせ、放してから body の答えを返すため(wheel は package ごとの排他 — mirror は mirror-locked)。"
  (<- (MakeDirectory (posixpath.dirname path)))
  (<- got (| LockHeld FileFailed) (AcquireLock path))
  (<- held LockHeld (settled got "錠を取れない"))
  (try
    (<- answer (| MirrorReady WheelReady EnvFailure) body)
    (finally (<- (ReleaseLock held))))
  answer)


(defk finished-root [text]
  {:pre [(: text (| str FileFailed))] :post [(: % (| dict None))] :tags {:context "worker" :role "protocol" :reads "json"}}
  "完成マーカーの file の読み(ReadText の答え)から、完成した root の印を返すため(無い・読めない・形の違う印は None)。"
  (match text
    (str) (do (val data (try (json.loads text) (except [ValueError] None)))
              (if (and (isinstance data dict) (isinstance (.get data "interpreter") str)) data None))
    _ None))


(defk prepared-under-lock [request]
  {:pre [(: request PrepareRequest)] :post [(: % (| EnvReady EnvFailure))]}
  "キーの錠を持つ間に root を準備するため(prepared-once の中身): 完成マーカーが在れば準備し直さずにその root を答え、無ければ在る物
   (途中で止まった準備の残り)を脇の名 .<キー>.broken.<時刻> へ退けて(掃除の残りの片づけが消す)準備する。"
  (<- marker (| str FileFailed) (ReadText (posixpath.join request.root ENV-MARKER)))
  (<- done (| dict None) (finished-root marker))
  (when (is-not done None)
    (<- (PrepareNote (.format "準備済みの root を使う(準備し直さない — 同じ root を分け合う他の世代が準備した): {}" request.root)))
    (return (EnvReady :env request.env :key request.key :root request.root :stages #() :downloaded 0 :built None
                      :interpreter (get done "interpreter"))))
  (<- kind PathKind (kind-at request.root))
  (when (!= kind PathKind.MISSING)
    ;; 途中の root の中に mount で置いた木は、退ける前に外す(脇の名の path を外す頼みは断られ、掃除の rmtree が読み専用の木で落ちる)。
    ;; 外せなかった mount は記録の行に残して退ける(新しい root の木は同じ path の mount を頼み直すか、写しか展開で置く)。
    (<- unmount str (asked-text "runtime-env.tree-unmount"))
    (<- left tuple (unmounted-under MOUNT-TABLE unmount request.root))
    (for [line left]
      (<- (PrepareNote (.format "途中の root の木を外せないまま退ける: {}" line))))
    (<- now datetime (GetTime))
    (val aside (posixpath.join (posixpath.dirname request.root) (.format ".{}.broken.{}" request.key (int (* 1000 (.timestamp now))))))
    (<- moved (| None FileFailed) (RenamePath request.root aside))
    (<- (settled moved "途中の root を退けられない")))
  (<- prepared (| EnvReady EnvFailure) (prepare-env request))
  prepared)


(defk prepared-once [request]
  {:pre [(: request PrepareRequest)] :post [(: % (| EnvReady EnvFailure))]}
  "root 1 つを、キーごとの錠(分け合う dir の locks/root-<キー>)の中で準備するため(AL-D2g — 同じ機体に同じ名の worker の 2 つの世代が
   root の置き場を分け合う)。片方の世代が準備している間、もう片方の同じキーの準備は錠で待ち、錠を取った時には完成した root を
   準備し直さずに使う。途中の root を脇へ退けるのも錠を持つ間だけ(錠の外で退けると、もう片方の世代の走っている準備を壊す)。
   錠を待つ間は進みの印を触らないので、待ちが準備の停滞の期限(PrepareLimits.stall-seconds)を越えると worker が止めて、一時の失敗として
   次の頼みで起こし直す。"
  (<- shared str (Ask "runtime-env.shared"))
  (val lock (posixpath.join shared "locks" (+ "root-" request.key)))
  (<- (MakeDirectory (posixpath.dirname lock)))
  (<- got (| LockHeld FileFailed) (AcquireLock lock))
  (match got
    (FileFailed :path path :detail detail) (raise (RuntimeError (.format "錠を取れない: {} — {}" path detail)))
    (LockHeld) (try
                 (<- answer (| EnvReady EnvFailure) (prepared-under-lock request))
                 (return answer)
                 (finally (<- (ReleaseLock got))))))


(defk remove-if-present [path]
  {:pre [(: path str)] :post [(: % None)]}
  "path が在れば中身ごと消すため(書きかけの tmp の片づけ)。"
  (<- kind PathKind (kind-at path))
  (when (!= kind PathKind.MISSING)
    (<- gone (| None FileFailed) (RemoveTree path))
    (<- (settled gone "消せない")))
  None)


;; --- 要求ごとの訳し ------------------------------------------------------------------------

;; mirror を使った印の file(bare mirror の dir の直下 — git は知らない名を読まない)。
(val MIRROR-USED ".used")


(defk touched-mirror [mirror]
  {:pre [(: mirror str)] :post [(: % None)]}
  "mirror を使うたびに印の file を置き換えて mirror の dir の時刻を進めるため(native の wheel の .used と同じ作法)。worker の掃除
   (env_store の unused-mirrors)は、root の宣言が指さず dir の時刻が 7 日動かない mirror を消す — 印が無いと、fetch の無い使い
   (commit が在った・木を写した)では git が dir に書かず、使っている mirror の時刻が動かない。EnsureMirror は url の錠の中で進めるので、
   錠を取ってから時刻を読み直す掃除は、準備が今使う mirror を消さない。書けない(disk が満ちた等)時は準備を止めない — 時刻が進まない
   mirror も root の宣言が指す間は消えない。"
  (<- (WriteText (posixpath.join mirror MIRROR-USED) "" :replace True))
  None)


(defk mirror-of [url mirror env notes]
  {:pre [(: url str) (: mirror str) (: env tuple) (: notes str)] :post [(: % (| MirrorReady EnvFailure))]}
  "url の bare mirror を用意する(在ればそのまま・無ければ clone して置き換える)。clone できなければ一時の repo-unreachable。
   clone は repo の全部を取る遅い道なので、始める前に準備の記録へ訳・url・mirror の 1 行を出す。在る mirror の中が壊れていても
   作り直さない(壊れは fetch と木の置きの失敗として返る — 黙って全部を取り直さない)。"
  (<- kind PathKind (kind-at mirror))
  (if (!= kind PathKind.MISSING)
      (do (<- (touched-mirror mirror))
          (MirrorReady :path mirror))
      (do (<- (MakeDirectory (posixpath.dirname mirror)))
          (<- (AppendText notes (.format "env: mirror が無いので clone --bare で全部を取る: url={} mirror={}\n" url mirror)))
          (val tmp (+ mirror ".tmp"))
          (<- (remove-if-present tmp))
          (<- cloned CommandResult (git #("clone" "--bare" "--quiet" url tmp) env))
          (if (= cloned.code 0)
              (do (<- moved (| None FileFailed) (RenamePath tmp mirror))
                  (<- (settled moved "mirror を置けない"))
                  (<- (touched-mirror mirror))
                  (MirrorReady :path mirror))
              (do (<- detail str (tail-of cloned))
                  (<- (remove-if-present tmp))
                  (EnvFailure :kind EnvFailureKind.REPO-UNREACHABLE :retryable True
                              :detail (.format "{} を clone できない: {}" url detail)))))))


;; commit 1 つの fetch で取った commit を指す mirror の ref(次の fetch の交渉で have に出す — fetch-commit の註)。
(val FETCHED-REF "refs/doeff-env/last-fetched")


(defk mirror-locked [path body notes what]
  {:pre [(: path str) (: body Program) (: notes str) (: what str)] :post [(: % (| MirrorReady FetchState EnvFailure))]}
  "mirror の錠 path を取って body を走らせ、放してから答えを返すため(EnsureMirror の clone と FetchCommit の fetch — 同じ mirror への
   git の書きを 1 本に並べる)。錠を別の準備が持つ時は、待つ前に準備の記録へ訳と what(mirror と commit か url)の 1 行を出す — 黙って
   別の準備の fetch の終わりまで待たない。"
  (<- (MakeDirectory (posixpath.dirname path)))
  (<- tried (| LockHeld LockBusy FileFailed) (TryLock path))
  (var got tried)
  (when (isinstance tried LockBusy)
    (<- (AppendText notes (.format "env: mirror の錠を別の準備が持つので待つ: {}\n" what)))
    (<- waited (| LockHeld FileFailed) (AcquireLock path))
    (:= got waited))
  (<- held LockHeld (settled got "mirror の錠を取れない"))
  (try
    (<- answer (| MirrorReady FetchState EnvFailure) body)
    (finally (<- (ReleaseLock held))))
  answer)


(defk mirror-lock-path [shared-dir mirror]
  {:pre [(: shared-dir str) (: mirror str)] :post [(: % str)]}
  "mirror(shared-dir/mirrors/<名>.git)の錠の path を返すため — EnsureMirror が clone を守る url の錠と同じ file(locks/mirror-<名>)。"
  (posixpath.join shared-dir "locks" (+ "mirror-" (.removesuffix (posixpath.basename mirror) ".git"))))


(defk object-count [text]
  {:pre [(: text str)] :post [(: % tuple)]}
  "git count-objects -v の出力から #(object の数 byte) を読むため(loose と pack の和 — size は KiB)。読めない欄は 0。"
  (val fields (dfor line (.splitlines text) :setv parts (.split line ":" 1) :if (= (len parts) 2)
                    (.strip (get parts 0)) (.strip (get parts 1))))
  (val n (dfor name #("count" "in-pack" "size" "size-pack") name (if (.isdigit (.get fields name "")) (int (get fields name)) 0)))
  #((+ (get n "count") (get n "in-pack")) (* 1024 (+ (get n "size") (get n "size-pack")))))


(defk mirror-objects [mirror]
  {:pre [(: mirror str)] :post [(: % tuple)]}
  "mirror の object の #(数 byte) を読むため(fetch の前と後の差が、その fetch の取った量)。"
  (<- counted CommandResult (git #("-C" mirror "count-objects" "-v") None))
  (<- seen tuple (object-count (if (= counted.code 0) counted.stdout "")))
  seen)


(defk fetch-argv [mirror refspec no-tags]
  {:pre [(: mirror str) (: refspec str) (: no-tags bool)] :post [(: % tuple)]}
  "mirror へ git fetch origin refspec を打つ git の引数を組むため。no-tags = 真なら --no-tags(tag の自動の取り寄せをしない — commit 1 つの
   fetch は tag を要らず、付けないと remote の全部の ref の広告(head 約 2 万本の repo で ls-refs と照合に静かな時 +1.15 秒 — 2026-11-24)を
   毎回受け取る)。"
  (+ #("-C" mirror "fetch" "--quiet") (if no-tags #("--no-tags") #()) #("origin" refspec)))


(defk measured-fetch [mirror refspec env notes what [no-tags False]]
  {:pre [(: mirror str) (: refspec str) (: env tuple) (: notes str) (: what str) (: no-tags bool)] :post [(: % CommandResult)]}
  "mirror へ git fetch origin refspec を 1 回打ち、取った量(objects と byte)と秒を準備の記録へ 1 行出すため(what = 行の頭の語・
   no-tags = fetch-argv の註)。"
  (<- before tuple (mirror-objects mirror))
  (<- started datetime (GetTime))
  (<- argv tuple (fetch-argv mirror refspec no-tags))
  (<- result CommandResult (git argv env))
  (<- ended datetime (GetTime))
  (<- after tuple (mirror-objects mirror))
  (<- (AppendText notes (.format "env: {}: mirror={} ref={} code={} objects={} bytes={} seconds={:.1f}\n" what mirror refspec result.code
                                 (- (get after 0) (get before 0)) (- (get after 1) (get before 1))
                                 (- (.timestamp ended) (.timestamp started)))))
  result)


(defk has-commit [mirror commit]
  {:pre [(: mirror str) (: commit str)] :post [(: % bool)]}
  "mirror が commit を持つか。"
  (<- seen CommandResult (git #("-C" mirror "cat-file" "-e" (+ commit "^{commit}")) None))
  (= seen.code 0))


(defk fetched-under-lock [mirror commit repo-keys notes]
  {:pre [(: mirror str) (: commit str) (: repo-keys dict) (: notes str)] :post [(: % (| FetchState EnvFailure))]}
  "mirror の錠を持つ間に commit を揃えるため(fetch-commit の中身)。錠を待つ間に別の準備が同じ commit を取っていれば fetch を打たない。
   先に commit 1 つを fetch し、それで取れれば終える。取れない時だけ全部の head を取り直す(commit で引けない remote のため)— 前は取れても
   全部の head を取り、head の多い repo(1 万 5 千本)の新しい版の度に網の往復と ref の書きが 1 回増えた。
   commit 1 つの fetch は ref を動かさないので、取れた commit を FETCHED-REF で指す。git の交渉は ref の先から have を出すので、指さないと
   mirror の ref は最後に全部の head を取った時のまま古くなり、fetch の度にその時からの歴史を取り直した(head 1 万 5 千本の repo で
   ref が 1 週間古い mirror — 1 commit の fetch が 35,099 objects・75 MB・114 秒。指すと次の fetch は 3 秒)。指せなくても fetch は
   済んでいるので準備は止めないが、次の fetch が古い have から取り直すので記録の行に出す。全部の head の fetch も始める前に行を出す。"
  (<- present bool (has-commit mirror commit))
  (when present
    (<- (AppendText notes (.format "env: fetch しない(錠を待つ間に別の準備が取った): mirror={} commit={}\n" mirror commit)))
    (return FetchState.PRESENT))
  (<- url-read CommandResult (git #("-C" mirror "config" "--get" "remote.origin.url") None))
  (val url (.strip url-read.stdout))
  (<- env tuple (git-environment (.get repo-keys url "")))
  (<- (measured-fetch mirror commit env notes "fetch" :no-tags True))
  (<- by-commit bool (has-commit mirror commit))
  (if by-commit
      (do (<- marked CommandResult (git #("-C" mirror "update-ref" FETCHED-REF commit) None))
          (when (!= marked.code 0)
            (<- detail str (tail-of marked))
            (<- (AppendText notes (.format "env: {} を進められない(次の fetch は古い ref の have から取り直す): mirror={} commit={} {}\n"
                                           FETCHED-REF mirror commit detail))))
          FetchState.FETCHED)
      (do (<- (AppendText notes (.format "env: commit 1 つの fetch で取れないので全部の head を取り直す: mirror={} commit={}\n" mirror commit)))
          (<- all-heads CommandResult (measured-fetch mirror "+refs/heads/*:refs/heads/*" env notes "全部の head の fetch"))
          (<- again bool (has-commit mirror commit))
          (<- detail str (tail-of all-heads))
          (cond
            again FetchState.FETCHED
            (and (!= all-heads.code 0) (.search NETWORK-PATTERN detail))
            (EnvFailure :kind EnvFailureKind.REPO-UNREACHABLE :retryable True
                        :detail (.format "{} から fetch できない: {}" url detail))
            True FetchState.MISSING))))


(defk fetch-commit [mirror commit repo-keys lock notes]
  {:pre [(: mirror str) (: commit str) (: repo-keys dict) (: lock str) (: notes str)] :post [(: % (| FetchState EnvFailure))]}
  "commit を mirror に揃える(在れば PRESENT・fetch して在れば FETCHED・remote に無ければ MISSING・届かなければ一時の repo-unreachable)。
   在れば錠も fetch も無しで答える(記録に fetch しない行を出す)。無ければ mirror の錠 lock(EnsureMirror の url の錠と同じ)を取って
   fetched-under-lock — 同じ mirror への fetch は 1 本に並び、同じ commit を待つ準備は先の fetch の取った commit を使う(2026-11-17 —
   HDD の上の mirror への fetch が並んで disk を取り合い、準備が上限で止められた)。錠を別の準備が持つ時は、待つ前に記録へ行を出す。"
  (<- present bool (has-commit mirror commit))
  (if present
      (do (<- (AppendText notes (.format "env: fetch しない(commit は mirror に在る): mirror={} commit={}\n" mirror commit)))
          FetchState.PRESENT)
      (do (<- answer (| FetchState EnvFailure)
              (mirror-locked lock (fetched-under-lock mirror commit repo-keys notes) notes (.format "mirror={} commit={}" mirror commit)))
          answer)))


(defrecord PathChange
  "2 つの commit の差の 1 path(git diff --name-status の 1 組)。status = A(増えた)・M(中身か mode が変わった)・D(消えた)・
   T(種類が変わった — file が symlink になる等)のどれか(--no-renames なので名の変更は D と A)。path = repo の中の相対 path。"
  (#^ str status)
  (#^ str path))


(defrecord TreeDelta
  "写し元の commit から新しい commit への木の差。tracked = 写し元の commit が追跡する path の全部・unlinked = そのうち hardlink で写さない
   path(symlink・submodule の commit — UNLINKED-MODES)・changes = PathChange の列。"
  (#^ tuple tracked)
  (#^ frozenset unlinked)
  (#^ tuple changes))


(defrecord CopyRefused
  "写し元から木を写せない理由(写し元の commit が mirror に無い・差が読めない・写す命令の失敗)。呼び手は mirror から展開に戻す。"
  (#^ str reason))


(defk nul-words [text]
  {:pre [(: text str)] :post [(: % tuple)]}
  "git の -z の出力(NUL 区切り — path に空白や改行が在っても割れない)を語の列にするため(終わりの NUL の後の空は語に数えない)。"
  (tuple (gfor w (.split text "\0") :if w w)))


(defk tracked-entries [text]
  {:pre [(: text str)] :post [(: % (| tuple None))]}
  "git ls-tree -r -z の出力(1 つ = `<mode> <種類> <object>\\t<path>`)を #(mode path) の列にするため(形の違う 1 つが在れば None)。"
  (<- words tuple (nul-words text))
  (val entries (tuple (gfor word words :setv parts (.split word "\t" 1) (if (= (len parts) 2) parts None))))
  (if (all (gfor e entries (and (is-not e None) (= (len (.split (get e 0) " ")) 3))))
      (tuple (gfor #(meta path) entries #((get (.split meta " ") 0) path)))
      None))


(defk tree-delta [mirror old new]
  {:pre [(: mirror str) (: old str) (: new str)] :post [(: % (| TreeDelta CopyRefused))]}
  "写し元の commit(old)から新しい commit(new)への木の差を mirror の git から読むため: 写し元の commit の追跡 path の全部とその mode
   (ls-tree)と、変わった path(diff --name-status --no-renames)。old が mirror に無い・git の命令が失敗する・出力の形が違う時は、写せない
   理由を答える。"
  (<- have CommandResult (git #("-C" mirror "cat-file" "-e" (+ old "^{commit}")) None))
  (if (!= have.code 0)
      (CopyRefused :reason (.format "写し元の commit {} が mirror に無い" old))
      (do (<- diff CommandResult (git #("-C" mirror "diff" "--name-status" "--no-renames" "-z" old new) None))
          (<- listed CommandResult (git #("-C" mirror "ls-tree" "-r" "-z" old) None))
          (<- words tuple (nul-words diff.stdout))
          (<- entries (| tuple None) (tracked-entries listed.stdout))
          (val pairs (tuple (gfor i (range 0 (- (len words) 1) 2) (PathChange :status (get words i) :path (get words (+ i 1))))))
          (cond
            (or (!= diff.code 0) (!= listed.code 0))
            (do (<- detail str (tail-of (if (!= diff.code 0) diff listed)))
                (CopyRefused :reason (.format "{} から {} への差を git が読めない: {}" old new detail)))
            (or (= (% (len words) 2) 1) (not (all (gfor p pairs (in p.status #("A" "M" "D" "T"))))))
            (CopyRefused :reason (.format "git diff の出力の形が違う: {}" (cut diff.stdout 0 DETAIL-CHARS)))
            (is entries None)
            (CopyRefused :reason (.format "git ls-tree の出力の形が違う: {}" (cut listed.stdout 0 DETAIL-CHARS)))
            True (TreeDelta :tracked (tuple (gfor #(_ path) entries path))
                            :unlinked (frozenset (gfor #(mode path) entries :if (in mode UNLINKED-MODES) path))
                            :changes pairs)))))


(defk link-unchanged [source dest paths]
  {:pre [(: source str) (: dest str) (: paths tuple)] :post [(: % (| None CopyRefused))]}
  "写し元の木 source の path(追跡する普通の file で、新しい commit まで変わらない物)を、dest の同じ相対 path に hardlink で置くため
   (LinkFiles — os.link。親の dir も作る)を 1 回の効果で。外の cp を起こさないので、GNU の cp の無い機体(macOS)でも同じに写す。
   追跡しない物(.venv・__pycache__・完成マーカー・焼いた印)は path に無いので写さない。変わる path は渡されないので、dest にはその hardlink が
   無く、あとで新しい中身を書いても写し元の file には届かない。写せない file が 1 つでも在れば、写せない理由を答える。
   file ごとに LinkFile と MakeDirectory を出すと、約 2 万 file の木で効果が 2 万回を超え(答え手は 1 回ごとに thread を起こす)、load の高い
   機体で 22〜26 秒かかった — 素の os.link なら同じ木が約 1 秒。"
  (<- linked (| None FileFailed)
      (LinkFiles (tuple (gfor path paths #((posixpath.join source path) (posixpath.join dest path))))))
  (match linked
    (FileFailed :path path :detail detail)
    (CopyRefused :reason (.format "{} から {} へ hardlink で写せない: {} — {}" source dest path detail))
    _ None))


;; venv の file のうち、写し元の root の絶対 path を持ちうる物(uv が書く — bin の script の頭と activate・editable の .pth・direct_url.json・
;; pyvenv.cfg・editable の印 __editable__*)。これだけを読んで書き換え、ほかは hardlink で写す。
(val VENV-REWRITTEN-NAMES #("direct_url.json" "pyvenv.cfg" "_doeff_pycache_prefix"))
(val VENV-SCRIPT-MODE 0o755)


(defk venv-rewrites [name]
  {:pre [(: name str)] :post [(: % bool)]}
  "venv の中の相対 path name が、写し元の root の絶対 path を持ちうる file か(読んで書き換える候補か)を決めるため。"
  (val base (posixpath.basename name))
  (or (.startswith name "bin/") (.endswith base ".pth") (in base VENV-REWRITTEN-NAMES) (.startswith base "__editable__")))


(defk moved-path [path moves]
  {:pre [(: path str) (: moves tuple)] :post [(: % str)]}
  "写し元の venv の中の絶対 path を新しい root の path へ移すため: moves(#(写し元の dir 写し先の dir) の列 — 前ほど先に当てる)のうち、
   path がその dir そのものか下に在る最初の組で頭を替える。どれにも当たらなければ path のまま(venv の外 — uv の Python など)。venv の
   組を root の組より前に置くので、木の中の venv(前の形の root)を写す時も venv の path は木の外の venv へ移る。"
  (next (gfor #(old new) moves
              :if (or (= path old) (.startswith path (+ old "/")))
              (+ new (cut path (len old) None)))
        path))


(defk moved-bytes [content moves]
  {:pre [(: content bytes) (: moves tuple)] :post [(: % bytes)]}
  "venv の file の中身に書かれた写し元の絶対 path(後ろに / の付く頭)を、moves の組で新しい root の path へ 1 回の走査で替えるため
   (moved-path と同じ当て方 — 1 か所ごとに前の組を先に当てる。替えた後の中身をもう一度替えない)。"
  (val table (dfor #(old new) moves (.encode (+ old "/") "utf-8") (.encode (+ new "/") "utf-8")))
  (val pattern (re.compile (.join b"|" (gfor #(old _) moves (re.escape (.encode (+ old "/") "utf-8"))))))
  (.sub pattern (fn [m] (get table (.group m 0))) content))


(defk venv-entry [entry source dest source-root dest-root]
  {:pre [(: entry DirEntry) (: source str) (: dest str) (: source-root str) (: dest-root str)] :post [(: % (| str VenvRefused))]}
  "venv の歩きの答えの 1 つ(相対 path と種類)を dest へ写し、どう置いたか(dir・link・rewrite・symlink)を返すため: dir は作り、普通の
   file は hardlink で写す — 写し元の root の絶対 path を持つ file(venv-rewrites の候補のうち中身に path が在る物)だけ path を書き換えた
   中身を新しく置き(bin の下は実行できる mode)、symlink は辿った先の path を書き換えて置き直す(venv の中を指す lib64 などが写し元を
   指したまま残らないため)。書き換えは写し元の venv の path → dest、写し元の root → 新しい root の順に当てる(moved-path・moved-bytes —
   木の中に venv を持つ前の形の root から写しても、venv を指す path は木の外の dest を指す)。置けなければ VenvRefused。"
  (val from (posixpath.join source entry.name))
  (val to (posixpath.join dest entry.name))
  (val old (.encode (+ source-root "/") "utf-8"))
  (val moves #(#(source dest) #(source-root dest-root)))
  (var how "dir")
  (var done None)
  (match entry.kind
    PathKind.DIRECTORY
    (do (<- made (| None FileFailed) (MakeDirectory to))
        (:= done made))
    PathKind.SYMLINK
    (do (<- seen (| PathStat FileFailed) (StatPath from))
        (match seen
          (FileFailed) (:= done seen)
          (PathStat :real-path real)
          (do (<- target str (moved-path real moves))
              (<- made (| None FileFailed) (MakeSymlink to target))
              (:= how "symlink")
              (:= done made))))
    PathKind.FILE
    (do (<- rewrites bool (venv-rewrites entry.name))
        (<- content (| bytes FileFailed None) (if rewrites (ReadBytes from) (Pure None)))
        (match content
          (FileFailed) (:= done content)
          (bytes) :if (in old content)
          (do (<- moved bytes (moved-bytes content moves))
              (<- written (| None FileFailed)
                  (WriteBytes to moved
                              :mode (if (.startswith entry.name "bin/") VENV-SCRIPT-MODE None)))
              (:= how "rewrite")
              (:= done written))
          _ (do (<- linked (| None FileFailed) (LinkFile from to))
                (:= how "link")
                (:= done linked))))
    _ (:= done (VenvRefused :reason (.format "{} は普通の file・dir・symlink のどれでもない" from))))
  (match done
    (FileFailed :path path :detail detail) (VenvRefused :reason (.format "{}: {}" path detail))
    (VenvRefused) done
    _ how))


(defk venv-entries [source dest source-root dest-root entries]
  {:pre [(: source str) (: dest str) (: source-root str) (: dest-root str) (: entries tuple)] :post [(: % (| VenvCopied VenvRefused))]}
  "venv の歩きの答え entries を path の順に dest へ写し(venv-entry — dir は中身より先に来る)、置き方ごとの数を数えるため。最初の失敗で止める。"
  (var counts {"dir" 0 "link" 0 "rewrite" 0 "symlink" 0})
  (var refused None)
  (for [entry (sorted entries :key (fn [e] e.name))]
    (when (is refused None)
      (<- placed (| str VenvRefused) (venv-entry entry source dest source-root dest-root))
      (match placed
        (VenvRefused) (:= refused placed)
        _ (:= counts (| counts {placed (+ (get counts placed) 1)})))))
  (if (is refused None)
      (VenvCopied :linked (get counts "link") :rewritten (get counts "rewrite") :symlinks (get counts "symlink"))
      refused))


(defk copied-venv [source dest source-root dest-root]
  {:pre [(: source str) (: dest str) (: source-root str) (: dest-root str)] :post [(: % (| VenvCopied VenvRefused))]}
  "CopyVenv の答え: 写し元の venv を歩いて dest へ写す(venv-entries)。写し元を歩けない・写しの途中で失敗した時は写しかけの dest を消して
   VenvRefused を返す(準備は uv sync で venv を作る道へ戻る)。"
  ;; 共有の venv を使う薄い venv は写さない(共有の venv の錠の外で写すと、掃除が共有の venv を消す時に新しい root の使いを知らない)。
  (<- thin (| PathStat FileFailed) (StatPath (posixpath.join source "bin") :follow-symlinks False))
  (when (and (isinstance thin PathStat) (= thin.kind PathKind.SYMLINK))
    (return (VenvRefused :reason (.format "写し元 {} は共有の venv を使う薄い venv" source))))
  (<- (RemoveTree dest))     ; 前の途中で止まった準備の残り(無い dir の断りは捨てる)
  (<- listed (| tuple FileFailed) (WalkTree source))
  (<- made (| None FileFailed) (MakeDirectory dest))
  (<- answer (| VenvCopied VenvRefused)
      (match #(listed made)
        ;; 断りは値なので Pure で包む(<- は effect か program だけを受け、素の値を渡すと準備の process が落ちる)。
        #((FileFailed :path path :detail detail) _) (Pure (VenvRefused :reason (.format "写し元の venv を歩けない: {}: {}" path detail)))
        #(_ (FileFailed :path path :detail detail)) (Pure (VenvRefused :reason (.format "venv の dir を作れない: {}: {}" path detail)))
        _ (venv-entries source dest source-root dest-root listed)))
  (when (isinstance answer VenvRefused)
    (<- (RemoveTree dest)))
  answer)


;; --- 共有の venv(依存のキーごとに 1 つ — root の venv は、それを使う薄い venv)-----------------------------------------------
;; 置き場は分け合う dir の venvs/<名>(名 = env_prepare の shared-venv-name)。共有の venv を置く・使う・消すのは、その名の錠
;; (locks/venv-<名>)の中だけ: 準備は錠の中で共有の venv を置き、薄い venv を root に置いてから放す。掃除(env_store の unused-venvs)は
;; 錠を待たずに取れた時だけ、錠の中で root の薄い venv の使いを読み直し、使う root が無ければ消す。
(val SHARED-VENVS "venvs")
(val SHARED-VENV-LOCK-PREFIX "venv-")
;; 共有の venv の直下の印(JSON {"root" 共有にした root "venv" その root の venv の path})— 在れば置き終えた共有の venv。最後に書いてから
;; 置き場の名へ rename する。
(val SHARED-VENV-INFO ".doeff-shared-venv.json")
;; 共有の venv が持つ root の型の dir(共有にした root の path を持つ .pth と editable の印を、venv からの相対 path のまま移した物 —
;; 薄い venv は中身の root の path を自分の root へ書き換えて置く)。
(val SHARED-VENV-ROOT-FILES ".doeff-root-files")
;; 共有の venv の bin の script の頭(uv が書く venv の python の絶対 path の代わり): script の在る dir の python で起こす。bin は薄い venv
;; から symlink で引くので、$0 は薄い venv の bin の下の path — 薄い venv の python で起き、sys.prefix が薄い venv になる(realpath で
;; 辿ると共有の venv の python になるので辿らない)。後の 2 行は Python には文字列の式として読まれる(uv の relocatable と同じ形)。
(val SHARED-SCRIPT-HEAD (.encode "#!/bin/sh\n'''exec' \"$(dirname -- \"$0\")/python\" \"$0\" \"$@\"\n' '''\n" "utf-8"))


(defk shared-venv-path [shared-dir name]
  {:pre [(: shared-dir str) (: name str)] :post [(: % str)] :tags {:context "worker" :role "protocol"}}
  "依存のキーの名 name の共有の venv の path を、準備と掃除が同じ綴りで決めるため。"
  (posixpath.join shared-dir SHARED-VENVS name))


(defk shared-venv-lock [shared-dir name]
  {:pre [(: shared-dir str) (: name str)] :post [(: % str)] :tags {:context "worker" :role "protocol"}}
  "共有の venv name の錠の file の path を、準備と掃除が同じ綴りで決めるため。"
  (posixpath.join shared-dir "locks" (+ SHARED-VENV-LOCK-PREFIX name)))


(defk shared-script [content venv]
  {:pre [(: content bytes) (: venv str)] :post [(: % (| bytes None))] :tags {:context "worker" :role "protocol"}}
  "venv の bin の script の中身 content の頭が venv の python を絶対 path で起こす形(uv の `#!<venv>/bin/…` か、長い path の
   `#!/bin/sh` と `'''exec' '<venv>/bin/…'` の 3 行)なら、頭を SHARED-SCRIPT-HEAD に替えた中身を返すため。ほかの file は None。"
  (val bin (.encode (+ venv "/bin/") "utf-8"))
  (val lines (.split content b"\n" 3))
  (cond
    (.startswith content (+ b"#!" bin))
    (+ SHARED-SCRIPT-HEAD (get (.partition content b"\n") 2))
    (and (>= (len lines) 4) (= (get lines 0) b"#!/bin/sh") (.startswith (get lines 1) b"'''exec'") (in bin (get lines 1))
         (= (get lines 2) b"' '''"))
    (+ SHARED-SCRIPT-HEAD (get lines 3))
    True None))


(defk root-specific [name content root]
  {:pre [(: name str) (: content bytes) (: root str)] :post [(: % bool)] :tags {:context "worker" :role "protocol"}}
  "venv の中の相対 path name の file(中身 content)が、root ごとに違う file か(共有の venv から root の型へ抜く物か)を決めるため:
   root の path を持つ site-packages の .pth と editable の印(__editable__*)。direct_url.json は入れた元を書く記録なので共有の venv に残す。"
  (val base (posixpath.basename name))
  (and (not (.startswith name "bin/")) (or (.endswith base ".pth") (.startswith base "__editable__"))
       (in (.encode (+ root "/") "utf-8") content)))


(defk shared-entry [entry venv place final root]
  {:pre [(: entry DirEntry) (: venv str) (: place str) (: final str) (: root str)] :post [(: % (| str FileFailed))]}
  "共有の置き場へ移した venv(place — 元は venv)の歩きの答えの 1 つを共有の形にし、何をしたか(script・root-file・symlink・keep)を返す
   ため: bin の script は頭を替え(書き換えは置き換えで — 写した venv の hardlink の先の file を書き換えない)、root の path を持つ .pth と
   editable の印は root の型の dir へ移し、venv の中を絶対 path で指す symlink は共有の venv の最終の path(final)の中を指し直す。"
  (val at (posixpath.join place entry.name))
  (match entry.kind
    PathKind.FILE
    (do (<- rewrites bool (venv-rewrites entry.name))
        (<- content (| bytes FileFailed None) (if rewrites (ReadBytes at) (Pure None)))
        (cond
          (isinstance content FileFailed) content
          (is content None) "keep"
          True
          (do (<- script (| bytes None) (if (.startswith entry.name "bin/") (shared-script content venv) (Pure None)))
              (<- moved bool (root-specific entry.name content root))
              (cond
                (is-not script None)
                (do (<- written (| None FileFailed) (WriteBytes at script :mode VENV-SCRIPT-MODE :replace True))
                    (if (is written None) "script" written))
                moved
                (do (val to (posixpath.join place SHARED-VENV-ROOT-FILES entry.name))
                    (<- (MakeDirectory (posixpath.dirname to)))
                    (<- renamed (| None FileFailed) (RenamePath at to))
                    (if (is renamed None) "root-file" renamed))
                True "keep"))))
    PathKind.SYMLINK
    ;; 移した後の名で辿る — venv の中を相対 path で指す物(lib64 → lib)は移した先の中を指し、絶対 path で指す物は移す前の venv の
    ;; path(もう無い)を指す。
    (do (<- after (| PathStat FileFailed) (StatPath at))
        (val real (if (isinstance after PathStat) after.real-path ""))
        (if (or (= real venv) (.startswith real (+ venv "/")))
            (do (<- (RemoveTree at))
                (<- made (| None FileFailed) (MakeSymlink at (! (moved-path real #(#(venv final))))))
                (if (is made None) "symlink" made))
            "keep"))
    _ "keep"))


(defk shared-entries [venv place final root entries]
  {:pre [(: venv str) (: place str) (: final str) (: root str) (: entries tuple)] :post [(: % (| int FileFailed))]}
  "共有の置き場へ移した venv の歩きの答え entries を path の順に共有の形にし(shared-entry)、root の型へ抜いた file の数を返すため。
   最初の失敗で止める。"
  (var moved 0)
  (for [entry (sorted entries :key (fn [e] e.name))]
    (<- done (| str FileFailed) (shared-entry entry venv place final root))
    (match done
      (FileFailed) (return done)
      "root-file" (:= moved (+ moved 1))
      _ None))
  moved)


(defk thin-top-entry [entry shared venv moves]
  {:pre [(: entry DirEntry) (: shared str) (: venv str) (: moves tuple)] :post [(: % (| None FileFailed))]}
  "共有の venv の直下の 1 つ(lib と . で始まる物の外)を薄い venv に引くため: pyvenv.cfg は中身の path を書き換えて置き、symlink は
   共有の venv の中を指す物(lib64 → lib など)を薄い venv の中を指す symlink に、ほかの物(bin・include など)は共有の venv の物への
   symlink にする。"
  (val from (posixpath.join shared entry.name))
  (val to (posixpath.join venv entry.name))
  (cond
    (= entry.name "pyvenv.cfg")
    (do (<- body (| bytes FileFailed) (ReadBytes from))
        (if (isinstance body FileFailed)
            body
            (do (<- moved bytes (moved-bytes body moves))
                (<- written (| None FileFailed) (WriteBytes to moved))
                written)))
    (= entry.kind PathKind.SYMLINK)
    (do (<- seen (| PathStat FileFailed) (StatPath from))
        (val real (if (isinstance seen PathStat) seen.real-path from))
        (<- target str (if (or (= real shared) (.startswith real (+ shared "/"))) (moved-path real #(#(shared venv))) (Pure from)))
        (<- made (| None FileFailed) (MakeSymlink to target))
        made)
    True
    (do (<- linked (| None FileFailed) (MakeSymlink to from))
        linked)))


(defk thin-root-file [templates name venv moves]
  {:pre [(: templates str) (: name str) (: venv str) (: moves tuple)] :post [(: % (| None FileFailed))]}
  "共有の venv の root の型の file 1 つ(templates からの相対 path name)を、中身の共有にした root と venv の path をこの root と venv の
   path に書き換えて薄い venv の同じ相対 path に置くため。"
  (<- body (| bytes FileFailed) (ReadBytes (posixpath.join templates name)))
  (if (isinstance body FileFailed)
      body
      (do (val to (posixpath.join venv name))
          (<- (MakeDirectory (posixpath.dirname to)))
          (<- moved bytes (moved-bytes body moves))
          (<- written (| None FileFailed) (WriteBytes to moved))
          written)))


(defk thin-venv [shared venv root]
  {:pre [(: shared str) (: venv str) (: root str)] :post [(: % (| int FileFailed))]}
  "共有の venv shared を使う薄い venv を venv に置き、置いた物の数を返すため(共有の venv の file に hardlink を張らない): pyvenv.cfg・
   共有の venv の直下の物(bin・include など)への symlink(thin-top-entry)・site-packages の dir と共有の site-packages を足す .pth
   (SHARED-VENV-PTH)・root の型の file(thin-root-file)。置きかけで失敗したら置きかけを消して FileFailed を返す。"
  (<- info-text (| str FileFailed) (ReadText (posixpath.join shared SHARED-VENV-INFO)))
  (when (isinstance info-text FileFailed)
    (return info-text))
  (val info (json.loads info-text))
  (val moves #(#((get info "venv") venv) #((get info "root") root)))
  (<- site (| str None) (site-packages shared))
  (when (is site None)
    (return (FileFailed :path shared :detail "共有の venv に site-packages が無い")))
  (val site-rel (posixpath.relpath site shared))
  (val templates (posixpath.join shared SHARED-VENV-ROOT-FILES))
  (<- (RemoveTree venv))     ; 前の途中で止まった準備の残り(無い dir の断りは捨てる)
  (var count 0)
  (var failed None)
  (<- made (| None FileFailed) (MakeDirectory (posixpath.join venv site-rel)))
  (<- listed (| tuple FileFailed) (ListDirectory shared))
  (<- kind PathKind (kind-at templates))
  (<- walked (| tuple FileFailed) (if (= kind PathKind.DIRECTORY) (WalkTree templates) (Pure #())))
  (for [early #(made listed walked)]
    (when (and (is failed None) (isinstance early FileFailed)) (:= failed early)))
  (when (is failed None)
    (for [entry (sorted listed :key (fn [e] e.name))]
      ;; lib は薄い venv の site-packages の dir に替わる。. で始まる物(uv の venv の錠 .lock・共有の印と root の型)と
      ;; CACHEDIR.TAG は薄い venv へ引かない(uv が venv ごとに持つ錠を root の間で分け合わない)。
      (when (and (is failed None) (!= entry.name "lib") (!= entry.name "CACHEDIR.TAG") (not (.startswith entry.name ".")))
        (<- placed (| None FileFailed) (thin-top-entry entry shared venv moves))
        (if (isinstance placed FileFailed) (:= failed placed) (:= count (+ count 1))))))
  (when (is failed None)
    (<- added (| None FileFailed) (WriteText (posixpath.join venv site-rel SHARED-VENV-PTH) (+ site "\n")))
    (if (isinstance added FileFailed) (:= failed added) (:= count (+ count 1))))
  (when (is failed None)
    (<- added (| None FileFailed) (WriteText (posixpath.join venv site-rel SHARED-HOOKS-PTH)
                                             (.format "import site; site.addsitedir({!r})\n" site)))
    (if (isinstance added FileFailed) (:= failed added) (:= count (+ count 1))))
  (when (is failed None)
    (for [entry (sorted walked :key (fn [e] e.name))]
      (when (and (is failed None) (= entry.kind PathKind.FILE))
        (<- written (| None FileFailed) (thin-root-file templates entry.name venv moves))
        (if (isinstance written FileFailed) (:= failed written) (:= count (+ count 1))))))
  (when (is-not failed None)
    (<- (RemoveTree venv))
    (return failed))
  count)


(defk used-shared-venv [shared-dir name venv root]
  {:pre [(: shared-dir str) (: name str) (: venv str) (: root str)] :post [(: % (| VenvShared VenvRefused None))]}
  "UseSharedVenv の答え: 共有の venv name の錠の中で、置き終えた共有の venv(SHARED-VENV-INFO の在る)が在れば薄い venv を置く(thin-venv)。"
  (val shared (! (shared-venv-path shared-dir name)))
  (val lock (! (shared-venv-lock shared-dir name)))
  (<- (MakeDirectory (posixpath.dirname lock)))
  (<- got (| LockHeld FileFailed) (AcquireLock lock))
  (<- held LockHeld (settled got "共有の venv の錠を取れない"))
  (try
    (<- info PathKind (kind-at (posixpath.join shared SHARED-VENV-INFO)))
    (when (!= info PathKind.FILE)
      (return None))
    (<- placed (| int FileFailed) (thin-venv shared venv root))
    (return (match placed
              (FileFailed :path path :detail detail) (VenvRefused :reason (.format "薄い venv を置けない: {}: {}" path detail))
              _ (VenvShared :shared shared :written placed :published False)))
    (finally (<- (ReleaseLock held)))))


(defk shared-of-venv [shared-dir name venv root]
  {:pre [(: shared-dir str) (: name str) (: venv str) (: root str)] :post [(: % (| VenvShared VenvRefused EnvFailure))]}
  "ShareVenv の答え: 共有の venv name の錠の中で、共有の venv がまだ無ければ root の venv を作りかけの名(.<名>.making)へ移して共有の形に
   し(shared-entries)、印を書いてから共有の venv の名へ rename する。在れば root の venv を消す。どちらも最後に薄い venv を置く。移す前の
   失敗は VenvRefused(root の venv は前のまま)・移した後の失敗は作りかけを消して一時の EnvFailure。"
  (val shared (! (shared-venv-path shared-dir name)))
  (val making (posixpath.join shared-dir SHARED-VENVS (.format ".{}.making" name)))
  (val lock (! (shared-venv-lock shared-dir name)))
  (<- (MakeDirectory (posixpath.dirname lock)))
  (<- got (| LockHeld FileFailed) (AcquireLock lock))
  (<- held LockHeld (settled got "共有の venv の錠を取れない"))
  (try
    (<- bin (| PathStat FileFailed) (StatPath (posixpath.join venv "bin") :follow-symlinks False))
    (when (or (isinstance bin FileFailed) (!= bin.kind PathKind.DIRECTORY))
      (return (VenvRefused :reason (.format "venv {} に bin の dir が無い(薄い venv か作りかけ)" venv))))
    (<- info PathKind (kind-at (posixpath.join shared SHARED-VENV-INFO)))
    (var published False)
    (if (= info PathKind.FILE)
        (do (<- (RemoveTree venv)))
        (do (<- listed (| tuple FileFailed) (WalkTree venv))
            (when (isinstance listed FileFailed)
              (return (VenvRefused :reason (.format "venv を歩けない: {}: {}" listed.path listed.detail))))
            (<- (RemoveTree making))     ; 前の途中で止まった共有の残り(無い dir の断りは捨てる)
            (<- (RemoveTree shared))     ; 印の無い共有の venv(書きかけ — 錠の中なので使う root は無い)
            (<- (MakeDirectory (posixpath.dirname making)))
            (<- renamed (| None FileFailed) (RenamePath venv making))
            (when (isinstance renamed FileFailed)
              (return (VenvRefused :reason (.format "venv を共有の置き場へ移せない: {}: {}" renamed.path renamed.detail))))
            (<- shaped (| int FileFailed) (shared-entries venv making shared root listed))
            (<- marked (| None FileFailed)
                (if (isinstance shaped FileFailed)
                    (Pure shaped)
                    (WriteText (posixpath.join making SHARED-VENV-INFO)
                               (json.dumps {"root" root "venv" venv} :ensure-ascii False))))
            (<- placed (| None FileFailed) (if (isinstance marked FileFailed) (Pure marked) (RenamePath making shared)))
            (when (isinstance placed FileFailed)
              (<- (RemoveTree making))
              (return (EnvFailure :kind EnvFailureKind.SYNC-FAILED :retryable True
                                  :detail (.format "venv を共有の venv {} にできない(root の venv は無い): {}: {}"
                                                   shared placed.path placed.detail))))
            (:= published True)))
    (<- count (| int FileFailed) (thin-venv shared venv root))
    (return (match count
              (FileFailed :path path :detail detail)
              (EnvFailure :kind EnvFailureKind.SYNC-FAILED :retryable True
                          :detail (.format "共有の venv {} を使う薄い venv を置けない: {}: {}" shared path detail))
              _ (VenvShared :shared shared :written count :published published)))
    (finally (<- (ReleaseLock held)))))


(defk written-bytes [paths]
  {:pre [(: paths tuple)] :post [(: % int)]}
  "子の目に見える仕事の量として、paths の file の大きさの合計を読むため(まだ無い file は 0)。"
  (var total 0)
  (for [path paths]
    (<- seen (| PathStat FileFailed) (StatPath path))
    (match seen
      (PathStat :kind kind :size size) :if (= kind PathKind.FILE) (:= total (+ total size))
      _ None))
  total)


(defk run-watched [argv env out-path err-path watched progress poll-seconds]
  {:pre [(: argv tuple) (: env (| tuple None)) (: out-path str) (: err-path str) (: watched tuple) (: progress str) (: poll-seconds float)]
   :post [(: % CommandResult)]}
  "子を 1 つ起こし、終わるまで子の書いた量(watched の file の大きさの合計 — 子の出力 file・子が作る file)を読んで、
   前の読みより増えた時だけ進みの印(progress — 空なら書かない)を触るため。読み直しの間隔は FIRST-WATCH-SECONDS から倍にして
   poll-seconds で止める(すぐ終わる子を poll-seconds 待たない)。量が増えない子(止まった git・tar)は印を触らず、worker が停滞の窓で
   止める。時間だけで触る heartbeat ではない。出力は out-path・err-path の file に集め、終わったら読んで消す。"
  (<- (remove-if-present out-path))
  (<- (remove-if-present err-path))
  (<- started (| ProcessStarted ProcessNotStarted)
      (StartProcess :argv argv :env env :env-mode EnvMode.EXTEND :stdout-path out-path :stderr-path err-path))
  (var result None)
  (match started
    (ProcessNotStarted :detail detail) (:= result (CommandResult :code _NOT-STARTED-CODE :stdout "" :stderr detail))
    _ None)
  (var seen-bytes 0)
  (var wait (min FIRST-WATCH-SECONDS poll-seconds))
  (while (is result None)
    (<- polled (| ProcessRunning ProcessExited) (PollProcess started.pid))
    (match polled
      (ProcessExited :exit-code code)
      (do (<- out (| str FileFailed) (ReadText out-path))
          (<- err (| str FileFailed) (ReadText err-path))
          (:= result (CommandResult :code code :stdout (match out (FileFailed) "" text text) :stderr (match err (FileFailed) "" text text))))
      _ (do (<- now-bytes int (written-bytes watched))
            (when (> now-bytes seen-bytes)
              (:= seen-bytes now-bytes)
              (<- (touch-progress progress)))
            (<- (Delay wait))
            (:= wait (min poll-seconds (* wait 2))))))
  (<- (remove-if-present out-path))
  (<- (remove-if-present err-path))
  result)


(defk touch-progress [progress]
  {:pre [(: progress str)] :post [(: % None)]}
  "進みの印(progress — 空なら書かない)を触るため。区切りで 1 回だけ触り、時間で触り続けはしない。"
  (when progress
    (<- (write-replacing progress (+ TREE-STAGE "\n"))))
  None)


(defk archive-into [mirror commit dest pathspec progress]
  {:pre [(: mirror str) (: commit str) (: dest str) (: pathspec tuple) (: progress str)] :post [(: % None)]}
  "commit の木のうち pathspec の path(空なら木の全部)を git archive と tar で dest に新しい file として置くため。path は名のとおりに
   読ませ(GIT_LITERAL_PATHSPECS — 名の中の * ? [ を glob と読むと、変わっていない別の file まで置き直す)、tar は既に在る file を
   開いて書かず、消してから作る(tar の既定 — -U は dir まで消そうとして、中身の在る dir で失敗するので付けない)ので、hardlink の先を
   その場で書き換えない。2 つの子とも、書いた量が増えた時だけ進みの印を触る(run-watched): git archive は出力の tar の大きさ、tar は
   -v が 1 file ごとに書く一覧(GNU は標準出力・bsdtar は標準エラー)の大きさ。"
  (val archive (+ dest ".tar"))
  (val literal #((EnvEntry :name "GIT_LITERAL_PATHSPECS" :value "1")))
  (val git-argv (+ #("git" "-C" mirror "archive" "--format=tar" "-o" archive commit) (if pathspec (+ #("--") pathspec) #())))
  (<- packed CommandResult (run-watched git-argv literal (+ archive ".git-out") (+ archive ".git-err") #(archive) progress WATCH-SECONDS))
  (when (!= packed.code 0)
    (raise (RuntimeError (.format "git archive {} に失敗: {}" commit packed.stderr))))
  (<- (touch-progress progress))
  (val tar-out (+ archive ".tar-out"))
  (val tar-err (+ archive ".tar-err"))
  (<- unpacked CommandResult (run-watched #("tar" "-xvf" archive "-C" dest) None tar-out tar-err #(tar-out tar-err) progress WATCH-SECONDS))
  (when (!= unpacked.code 0)
    (raise (RuntimeError (.format "{} を展開できない: {}" archive (cut unpacked.stderr (- DETAIL-CHARS) None)))))
  (<- gone (| None FileFailed) (RemoveTree archive))
  (<- (settled gone "展開の tar を消せない"))
  None)


(defk place-paths [mirror commit dest paths progress]
  {:pre [(: mirror str) (: commit str) (: dest str) (: paths tuple) (: progress str)] :post [(: % None)]}
  "commit の木のうち paths を、命令の引数の長さの内の数ずつ archive-into で dest に置くため。"
  (for [start (range 0 (len paths) PATHS-PER-COMMAND)]
    (<- (archive-into mirror commit dest (cut paths start (+ start PATHS-PER-COMMAND)) progress)))
  None)


(defk files-under [dest]
  {:pre [(: dest str)] :post [(: % int)]}
  "dest の下の file(symlink を含む・dir は除く)の数を、置いた木の file の数として読むため。"
  (<- listed (| tuple FileFailed) (WalkTree dest))
  (<- entries tuple (settled listed "置いた木を読めない"))
  (len (tuple (gfor e entries :if (!= e.kind PathKind.DIRECTORY) e))))


(defk expanded-tree [mirror commit dest reason progress]
  {:pre [(: mirror str) (: commit str) (: dest str) (: reason str) (: progress str)] :post [(: % TreePlaced)]}
  "commit の木の全部を mirror から dest へ展開するため(写し元が無い時と、写し元から写せなかった時 — その理由 reason は答えに載せる)。"
  (<- (archive-into mirror commit dest #() progress))
  (<- placed int (files-under dest))
  (TreePlaced :how TREE-EXPAND :copied 0 :removed 0 :replaced placed :reason reason))


(defk copied-tree [mirror commit dest source progress]
  {:pre [(: mirror str) (: commit str) (: dest str) (: source TreeSource) (: progress str)] :post [(: % (| TreePlaced CopyRefused))]}
  "写し元の木から commit の木を作るため: 写し元の commit の追跡する普通の file のうち commit までに変わらない物を hardlink で写し、
   変わった・増えた path と、変わらない symlink・submodule の新しい中身だけ mirror から置く(変わった path の旧い file は写さないので
   消す必要も、書き換える事も無い)。写せなければ写せない理由を答え、呼び手が dest を空にして展開に戻す。"
  (<- delta (| TreeDelta CopyRefused) (tree-delta mirror source.commit commit))
  (match delta
    (CopyRefused) delta
    (TreeDelta :tracked tracked :unlinked unlinked :changes changes)
    (do (val gone (frozenset (gfor c changes :if (in c.status #("D" "M" "T")) c.path)))
        (val kept (tuple (gfor p tracked :if (not-in p gone) p)))
        (val linkable (tuple (gfor p kept :if (not-in p unlinked) p)))
        (val fresh (+ (tuple (gfor c changes :if (in c.status #("A" "M" "T")) c.path))
                      (tuple (gfor p kept :if (in p unlinked) p))))
        (<- linked (| None CopyRefused) (link-unchanged source.dir dest linkable))
        (match linked
          (CopyRefused) linked
          _ (do (<- (touch-progress progress))
                (<- (place-paths mirror commit dest fresh progress))
                (TreePlaced :how TREE-COPY :copied (len linkable) :removed (- (len tracked) (len kept)) :replaced (len fresh)))))))


(defk materialize [mirror commit dest source progress]
  {:pre [(: mirror str) (: commit str) (: dest str) (: source (| TreeSource None)) (: progress str)] :post [(: % TreePlaced)]}
  "commit の木を dest に置くため(source = 写し元の木 — 在れば hardlink で写して変わった path だけ新しく置き、無ければ・写せなければ mirror から
   全部を展開する。写せなかった理由は答えの reason)。途中まで写した dest は、展開に戻す前に空にする。"
  (<- (MakeDirectory dest))
  (if (is source None)
      (do (<- placed TreePlaced (expanded-tree mirror commit dest "" progress))
          placed)
      (do (<- tried (| TreePlaced CopyRefused) (copied-tree mirror commit dest source progress))
          (match tried
            (CopyRefused :reason reason)
            (do (<- (remove-if-present dest))
                (<- (MakeDirectory dest))
                (<- placed TreePlaced (expanded-tree mirror commit dest reason progress))
                placed)
            _ tried))))


;; 設定の命令(木を置く・外す — runtime-env.tree-mount・tree-unmount)1 回の秒の上限。命令は置き場の外の daemon への頼み 1 往復なので
;; ずっと短い — 答えない daemon で準備や掃除を止め続けない。
(val TREE-COMMAND-SECONDS 60.0)


(defk template-argv [template commit dir]
  {:pre [(: template str) (: commit str) (: dir str)] :post [(: % tuple)]}
  "設定の命令の雛形を起こす命令の語の列にするため: 空白で語に分け(sh と同じ引用の読み)、語の中の {commit} と {dir} を埋める
   (埋めた値は空白を含んでも 1 語のまま — 命令は sh を通さない)。"
  (tuple (gfor word (shlex.split template) (.replace (.replace word "{commit}" commit) "{dir}" dir))))


(defk tree-command [template commit dir]
  {:pre [(: template str) (: commit str) (: dir str)] :post [(: % CommandResult)]}
  "設定の命令(木を置く・外す)を 1 回撃って結果を読むため(秒の上限 TREE-COMMAND-SECONDS — 越えた子は止めて失敗と読む)。"
  (<- argv tuple (template-argv template commit dir))
  (<- outcome ProcessOutcome (RunProcess :argv argv :env None :env-mode EnvMode.EXTEND :timeout TREE-COMMAND-SECONDS))
  (<- result CommandResult (outcome-result outcome))
  result)


(defk mounted-tree [mount unmount commit dest]
  {:pre [(: mount str) (: unmount str) (: commit str) (: dest str)] :post [(: % (| TreePlaced str))]}
  "commit の木を設定の命令 mount で dest に読み専用の mount として置くため(木の file を 1 つも写さない・展開しない)。答え = 置いた結果か、
   置けなかった訳(呼び手は写しか展開に戻る)。命令が通っても dest が空か読めなければ置けなかった物と読み、外す命令 unmount を撃って
   から訳を返す(空の mount 点に写しを置かない)。"
  (<- result CommandResult (tree-command mount commit dest))
  (when (!= result.code 0)
    (<- detail str (tail-of result))
    (return (.format "木を置く命令が断った(終わり {}): {}" result.code detail)))
  (<- listed (| tuple FileFailed) (ListDirectory dest))
  (match listed
    (tuple) :if listed (TreePlaced :how TREE-MOUNT :copied 0 :removed 0 :replaced 0)
    _ (do (when unmount
            (<- (tree-command unmount commit dest)))
          "木を置く命令は通ったが、置いた dir が空か読めない")))


(defk placed-tree [mirror commit dest source progress mount unmount notes]
  {:pre [(: mirror str) (: commit str) (: dest str) (: source (| TreeSource None)) (: progress str) (: mount str) (: unmount str) (: notes str)]
   :post [(: % TreePlaced)]}
  "MaterializeTree に答えるため: 木を置く命令の設定(mount — 空 = 無い)が在れば木を読み専用の mount で置き、置けなければ訳を準備の
   記録の行に残して、今までどおり写し元からの写しか mirror からの展開で置く(準備を止めない — daemon の無い機体・daemon の store に
   まだ無い commit)。"
  (when mount
    (<- tried (| TreePlaced str) (mounted-tree mount unmount commit dest))
    (match tried
      (TreePlaced) (return tried)
      _ (do (<- (AppendText notes (.format "env: 木 {} を mount で置けず、写しか展開で置く: {}\n" dest tried)))
            (<- (remove-if-present dest)))))
  (<- placed TreePlaced (materialize mirror commit dest source progress))
  placed)


(defk unmounted-under [table unmount root]
  {:pre [(: table str) (: unmount str) (: root str)] :post [(: % tuple)]}
  "root を脇へ退ける・消す前に、root の下の mount 点(mount の表 table — この process の mountinfo)を、外す命令の雛形 unmount で深い順に
   外すため(mount で置いた木の file を rmtree で 1 つずつ消さない — 読み専用の mount の中の rmtree は落ちる。外す頼みは . で始まる脇の
   名の path を断るので、退ける前に撃つ)。答え = 外せなかった mount 点ごとの訳の文の列(空 = 全部外した・mount が無い・雛形が空。表を
   読めない機体は mount の無い物と読む)。"
  (when (not unmount)
    (return #()))
  (<- text (| str FileFailed) (ReadText table))
  ;; mount の表は実の path で書くので、root の綴りと symlink を解いた実の path の両方で引く。
  (<- seen (| PathStat FileFailed) (StatPath root))
  (val real (match seen (PathStat :real-path path) path _ root))
  (val table-text (match text (str) text _ ""))
  (<- spelled tuple (mounts-under table-text root))
  (<- resolved tuple (mounts-under table-text real))
  (val points (+ spelled (tuple (gfor p resolved :if (not-in p spelled) p))))
  (var left #())
  (for [point points]
    (<- result CommandResult (tree-command unmount "" point))
    (when (!= result.code 0)
      (<- detail str (tail-of result))
      (:= left (+ left #((.format "{}: 外す命令が断った(終わり {}): {}" point result.code detail))))))
  left)


(defk file-sha256 [path]
  {:pre [(: path str)] :post [(: % (| str None))]}
  "file の中身の sha256(file でなければ None)。"
  (<- kind PathKind (kind-at path))
  (if (!= kind PathKind.FILE)
      None
      (do (<- read (| bytes FileFailed) (ReadBytes path))
          (<- content bytes (settled read "読めない"))
          (.hexdigest (hashlib.sha256 content)))))


(defk wheel-in [out-dir]
  {:pre [(: out-dir str)] :post [(: % (| str None))]}
  "uv build が --out-dir に出した wheel の file の path を求めるため(名の順の先頭・無ければ None)。"
  (<- listed (| tuple FileFailed) (ListDirectory out-dir))
  (<- entries tuple (settled listed "wheel の --out-dir を読めない"))
  (val names (sorted (gfor e entries :if (.endswith e.name ".whl") e.name)))
  (if names (posixpath.join out-dir (get names 0)) None))


(defk origin-of-report [reported]
  {:pre [(: reported (| bool NotReported))] :post [(: % WheelOrigin)]}
  "build の口の報告の観測(native_wheel.reported-built の答え)を wheel の用意の由来の閉じた型にするため。"
  (match reported
    True WheelOrigin.BUILT
    False WheelOrigin.STORED
    (NotReported) WheelOrigin.UNREPORTED))


(defk wheel-of [package source-dir out-dir state-dir uv-cache uv]
  {:pre [(: package str) (: source-dir str) (: out-dir str) (: state-dir str) (: uv-cache str) (: uv str)]
   :post [(: % (| WheelReady EnvFailure))]}
  "native の wheel を build の口を通して用意するため: `uv build --wheel --out-dir out-dir` で source-dir を口へ渡し(口が source の中身の
   鍵で保存先を引き、無い時だけ組む — 自前の鍵は持たない・#3860)、uv が out-dir に出した wheel の file を答える(どの版の口でも出る)。
   口が報告の file(out-dir の隣・読んだら消す)に書く「組んだか」は観測だけ — 報告の約束の無い版の口(宣言の古い doeff の root)は
   書かないので、その時は WheelOrigin の UNREPORTED(準備は止めない)。signal での終了(OOM の kill 等)は一時、compiler の誤り・wheel が
   出ない・報告の行の形が違う事は恒久の native-build-failed。"
  (<- (remove-if-present out-dir))
  (<- made (| None FileFailed) (MakeDirectory out-dir))
  (<- (settled made "wheel の --out-dir を作れない"))
  (val report (+ out-dir ".report.jsonl"))
  (<- (remove-if-present report))
  (<- env tuple (uv-environment state-dir uv-cache))
  (<- built CommandResult (uv-command #(uv "build" "--wheel" "--out-dir" out-dir source-dir) source-dir
                                      (+ env #((EnvEntry :name WHEEL-REPORT-ENV :value report)))))
  (<- read (| str FileFailed) (ReadText report))
  (<- (remove-if-present report))
  (if (= built.code 0)
      (do (<- wheel (| str None) (wheel-in out-dir))
          (val reported (reported-built (match read (FileFailed) "" text text) package))
          (match #(wheel reported)
            #(None _) (EnvFailure :kind EnvFailureKind.NATIVE-BUILD-FAILED :retryable False
                                  :detail (.format "uv build が --out-dir {} に wheel を出さない" out-dir))
            #(_ (str)) (EnvFailure :kind EnvFailureKind.NATIVE-BUILD-FAILED :detail reported :retryable False)
            #(path _) (do (<- origin WheelOrigin (origin-of-report reported))
                          (WheelReady :path path :origin origin))))
      (do (<- detail str (tail-of built))
          (<- killed (| EnvFailure None) (memory-killed-of built "native の build"))
          (if (is-not killed None)
              killed
              (EnvFailure :kind EnvFailureKind.NATIVE-BUILD-FAILED :detail detail :retryable (< built.code 0))))))


(defk site-packages [venv]
  {:pre [(: venv str)] :post [(: % (| str None))]}
  "root の venv(venv の path)の site-packages の dir(<venv>/lib/python*/site-packages の名の順の先頭・無ければ None)。"
  (val lib (posixpath.join venv "lib"))
  (<- kind PathKind (kind-at lib))
  (if (!= kind PathKind.DIRECTORY)
      None
      (do (<- listed (| tuple FileFailed) (ListDirectory lib))
          (<- entries tuple (settled listed "venv の lib を読めない"))
          (var found None)
          (for [e entries]
            (when (and (is found None) (.startswith e.name "python"))
              (val site (posixpath.join lib e.name "site-packages"))
              (<- site-kind PathKind (kind-at site))
              (when (= site-kind PathKind.DIRECTORY) (:= found site))))
          found)))


(defk venv-sites [venv]
  {:pre [(: venv str)] :post [(: % tuple)]}
  "venv の import の先の site-packages の dir の列を返すため: venv の site-packages と、venv が共有の venv を使う薄い venv(bin が共有の
   venv の bin への symlink)なら共有の venv の site-packages(その順・無い物は入れない)。"
  (<- own (| str None) (site-packages venv))
  (<- bin (| PathStat FileFailed) (StatPath (posixpath.join venv "bin") :follow-symlinks False))
  (var shared None)
  (when (and (isinstance bin PathStat) (= bin.kind PathKind.SYMLINK))
    (<- seen (| PathStat FileFailed) (StatPath (posixpath.join venv "bin")))
    (when (isinstance seen PathStat)
      (<- found (| str None) (site-packages (posixpath.dirname seen.real-path)))
      (:= shared found)))
  (tuple (gfor s #(own shared) :if (is-not s None) s)))


(defk editable-dirs [site root]
  {:pre [(: site str) (: root str)] :post [(: % tuple)]}
  "site-packages の .pth(import の根の .pth を除く・名の順)が sys.path に足す dir のうち root の中に在る物 → root からの相対 path の
   tuple(editable で入る package の dir — bytecode を焼く範囲に足すため)。symlink は両側を解いて比べる(StatPath の real-path)。
   拾うのは dir の path を書いた .pth(uv・hatchling・maturin の editable の形)だけ。setuptools の finder 型の editable(.pth が
   import の行で finder を入れる形)は dir を書かないので拾えない(その package は焼かれず、import の時に作られる)。"
  (<- root-seen (| PathStat FileFailed) (StatPath root))
  (<- root-stat PathStat (settled root-seen "root を読めない"))
  (val base root-stat.real-path)
  (<- listed (| tuple FileFailed) (ListDirectory site))
  (<- entries tuple (settled listed "site-packages を読めない"))
  (var out [])
  (for [e entries]
    (when (and (.endswith e.name ".pth") (!= e.name ROOTS-PTH))
      (<- read (| str FileFailed) (ReadText (posixpath.join site e.name)))
      (<- text str (settled read "pth を読めない"))
      (for [line (.splitlines text)]
        (val entry (.strip line))
        ;; site の規則: 空行と # の行は読まない・import で始まる行は実行される code(dir ではない)。
        (when (and entry (not (.startswith entry "#")) (not (.startswith entry #("import " "import\t"))))
          (<- seen (| PathStat FileFailed) (StatPath (if (posixpath.isabs entry) entry (posixpath.join site entry))))
          (<- stat PathStat (settled seen "pth の dir を読めない"))
          (val real stat.real-path)
          (when (and (= stat.kind PathKind.DIRECTORY) (.startswith real (+ base "/")))
            (val rel (posixpath.relpath real base))
            (when (not-in rel out) (.append out rel)))))))
  (tuple out))


;; site-packages の Hy の dist-info の dir の名(`hy-<版>.dist-info` — 名は正規化済みで、別の package の名は `hy_…` か `hy` 以外で始まる)。
(val HY-DIST-PATTERN (re.compile r"hy-([^-/]+)\.dist-info"))


(defk hy-dist-version [entries]
  {:pre [(: entries tuple)] :post [(: % (| str None))] :tags {:context "worker" :role "protocol"}}
  "site-packages の一覧(DirEntry の列)から venv に入った Hy の compiler の版を読むため(bytecode の引き継ぎ元の候補を Hy の版で比べる —
   #3706)。hy の dist-info の dir が無ければ None(分からない)。2 つ在れば名の順の先頭(uv は 1 つしか置かない)。"
  (next (gfor e (sorted entries :key (fn [e] e.name))
              :setv found (.fullmatch HY-DIST-PATTERN e.name)
              :if (and found (= e.kind PathKind.DIRECTORY))
              (.group found 1))
        None))


(defk sync-failure [result]
  {:pre [(: result CommandResult)] :post [(: % EnvFailure)]}
  "uv sync の失敗を kind に分ける: cgroup の memory の上限で殺された = memory-killed・lock が古い = lock-stale・Python を取れない =
   python-unavailable・network = 一時の sync-failed・それ以外(sdist の build の失敗・解けない依存)= 恒久の sync-failed。"
  (<- detail str (tail-of result))
  (<- killed (| EnvFailure None) (memory-killed-of result "uv sync"))
  (cond
    (is-not killed None) killed
    (.search LOCK-STALE-PATTERN detail) (EnvFailure :kind EnvFailureKind.LOCK-STALE :detail detail :retryable False)
    (.search PYTHON-PATTERN detail) (EnvFailure :kind EnvFailureKind.PYTHON-UNAVAILABLE :detail detail :retryable True)
    (.search NETWORK-PATTERN detail) (EnvFailure :kind EnvFailureKind.SYNC-FAILED :detail detail :retryable True)
    True (EnvFailure :kind EnvFailureKind.SYNC-FAILED :detail detail :retryable False)))


;; root の venv で Hy を起こす命令の頭(uv run の後ろ)。bin/hy の script でなく venv の python で hy の module を起こす — script の頭の
;; shebang は venv の python を絶対 path で名指し、共有の venv を使う薄い venv では bin が共有の venv の bin への symlink なので、ある root の
;; venv で動いた uv が共有の bin の script をその root の python の shebang で書き直すと、同じ共有の venv を使う全部の root で script が別の
;; root の python と site で起きる(準備の確かめが別の root に解けた名を「根の外」と読み、正しい root を名前の影で断り続けた)。子の job は
;; venv の python を明示して起きるので、確かめと焼きも同じ起こし方にする。
(val VENV-HY #("python" "-m" "hy"))


(defk probe-argv [uv project-dir roots]
  {:pre [(: uv str) (: project-dir str) (: roots tuple)] :post [(: % tuple)]}
  "準備の確かめ(PROBE-PROGRAM)を root の venv の python で起こす命令を組むため(VENV-HY の註)。roots = 名前の影を見る import の根。"
  (+ #(uv "run" "--no-sync" "--frozen" "--project" project-dir) VENV-HY #("-c" PROBE-PROGRAM) roots))


(defk interpreter-of [venv]
  {:pre [(: venv str)] :post [(: % str)]}
  "root の venv(venv の path)の interpreter の実の path(symlink を辿った先)。"
  (<- seen (| PathStat FileFailed) (StatPath (posixpath.join venv "bin" "python")))
  (<- stat PathStat (settled seen "venv の interpreter を読めない"))
  stat.real-path)


(defk compile-argv [uv code-prepare project-dir trees entries jobs progress * [pycache None] [inherit-pycache None]]
  {:pre [(: uv str) (: code-prepare str) (: project-dir str) (: trees tuple) (: entries tuple) (: jobs (| int None)) (: progress str)
         (: pycache (| str None)) (: inherit-pycache (| str None))]
   :post [(: % tuple)]}
  "焼く道具(worker 自身の code の code_prepare.hy)を root の venv の hy で 1 回起こす命令を組むため: 木ごとに --tree・--roots を木の順に
   並べる(道具の揃え方)。entries は全部の木に共通。保存先の dir は道具が環境変数 DOEFF_HY_CODE_STORE から読む(worker の起動の script が
   置き、子へ継がれる)。jobs = 並べる数(在る時だけ --jobs N — recreate の job の旧い process が動いている間の準備・None = 道具の既定 =
   cgroup の CPU の上限・天井 BAKE-JOBS-CEILING・2026-10-08)。progress = 進みの印の file(在る時だけ --progress — 道具が閉包の一回りと
   焼きの前後に印の時刻を進めるので、disk が遅いだけの bytecode の処理ステージを停滞と読まない・空 = 印を書かない設定)。
   pycache = root の .pyc の置き場(在る時だけ --pycache-prefix — 道具は .pyc と焼きの記録を木の外のここへ置く)・inherit-pycache = 写し元の
   木の root の置き場(在る時だけ --inherit-pycache-prefix)。"
  (+ #(uv "run" "--no-sync" "--frozen" "--project" project-dir) VENV-HY #(code-prepare "--revision" "env")
     (if (is pycache None) #() #("--pycache-prefix" pycache))
     (if (is inherit-pycache None) #() #("--inherit-pycache-prefix" inherit-pycache))
     (if (is jobs None) #() #("--jobs" (str jobs)))
     (if entries #("--entries" (.join "," entries)) #())
     (if progress #("--progress" progress) #())
     (tuple (gfor t trees a #("--tree" t.tree "--roots" (.join "," t.roots)) a))
     ;; 写し元の木(ADR-DOE-BUILD-002 R3c)は、どれかの木に在る時だけ木ごとに 1 つ並べる(無い木は空の値)。
     (if (any (gfor t trees t.inherit))
         (tuple (gfor t trees a #("--inherit" (or t.inherit "")) a))
         #())
     ;; 写し元の木と同じ commit の木(BytecodeTree の inherit-same)は、どれかの木に在る時だけ木ごとに 1 つ並べる(`1` か空)。
     (if (any (gfor t trees (and t.inherit t.inherit-same)))
         (tuple (gfor t trees a #("--inherit-same-commit" (if (and t.inherit t.inherit-same) "1" "")) a))
         #())))


(defk reported-counts [text trees]
  {:pre [(: text str) (: trees tuple)] :post [(: % (| BytecodeCounts None))]}
  "焼く道具の stderr の全体の行と木ごとの行を、完成マーカーに載せる数と秒にするため(全体の行が無い・欄が欠けていれば None — 0 で
   埋めない)。木ごとの数は要求の木の順で、木の名は root の下の dir の名(path は載せない)。焼いた並列数は bake_jobs= の行から、
   写し元の木からの引き継ぎの数と秒は carried=… trusted=… checked=… の行から読む(行の無い回・古い道具は None)。"
  (val total (.search COMPILED-PATTERN text))
  (val jobs (.search BAKE-JOBS-PATTERN text))
  (val carried (.search CARRIED-PATTERN text))
  (if (is total None)
      None
      (do (val lines (tuple (.finditer TREE-PATTERN text)))
          (BytecodeCounts :stored (int (.group total 1)) :rebuilt (int (.group total 2)) :reused (int (.group total 3))
                          :fetched (int (or (.group total 8) 0))
                          :bake-jobs (if (is jobs None) None (int (.group jobs 1)))
                          :carried (if (is carried None) None (int (.group carried 1)))
                          :trusted (if (is carried None) None (int (.group carried 2)))
                          :checked (if (is carried None) None (int (.group carried 3)))
                          :carry-seconds (if (or (is carried None) (is (.group carried 4) None)) None (float (.group carried 4)))
                          :failed (int (.group total 4))
                          :compile-seconds (float (.group total 5))
                          :closure-seconds (float (.group total 6)) :scan-seconds (float (.group total 7))
                          :trees (tuple (gfor t trees m lines :if (= (.group m 1) t.tree)
                                              (TreeCounts :name (posixpath.basename t.tree) :stored (int (.group m 2))
                                                          :rebuilt (int (.group m 3)) :reused (int (.group m 4))
                                                          :failed (int (.group m 5)) :fetched (int (or (.group m 6) 0)))))))))


(defk compile-notes [text]
  {:pre [(: text str)] :post [(: % tuple)]}
  "焼く道具の stderr から、全体の行・木ごとの行・並列数の行のほかに出た所見の行(写し元の木から引き継いだ .pyc・焼きの内訳・
   compile_s の内訳・閉包の数・分け合う保存先・保存先や焼きの問題)を準備の記録へ残す順で取り出すため(slog の頭の印は外す)。"
  (var kept #())
  (for [raw (.splitlines text)]
    (val line (.strip (.sub SLOG-PREFIX-PATTERN "" raw)))
    (when (and line
               (is (.search COMPILED-PATTERN line) None)
               (is (.search TREE-PATTERN line) None)
               (is (.search BAKE-JOBS-PATTERN line) None))
      (:= kept (+ kept #(line)))))
  kept)


(defk compile-answer [result trees venv]
  {:pre [(: result CommandResult) (: trees tuple) (: venv str)] :post [(: % (| BytecodeReport EnvFailure))]}
  "焼く道具の終わりと stderr を CompileTrees の答えにするため: 全体の報告の行を全部の欄まで読め、終わりが 0(全部の木の検めが通った)か
   1(検めの通らない木が在る)なら BytecodeReport(数と秒・木ごとの行の problem を TreeProblem に — 行の無い木も問題)。道具は終わったが
   全体の行を読めない時は、その事を名指した EnvFailure(数を黙って 0 にしない)。それ以外(起こせない・途中で落ちた・使い方の誤り)は
   道具そのものの失敗の EnvFailure。"
  (<- counts (| BytecodeCounts None) (reported-counts result.stderr trees))
  (<- detail str (tail-of result))
  (cond
    (and (in result.code #(0 1)) (is-not counts None))
      (do (val said (tuple (gfor m (.finditer TREE-PATTERN result.stderr) #((.group m 1) (.strip (.group m 7))))))
          (<- interpreter str (interpreter-of venv))
          (BytecodeReport :interpreter interpreter :counts counts
                          :problems (tuple (gfor t trees
                                                 :setv line (next (gfor s said :if (= (get s 0) t.tree) (get s 1)) None)
                                                 :if (!= line "-")
                                                 (TreeProblem :tree t.tree :detail (if (is line None) NO-TREE-LINE line))))))
    ;; 報告を出せずに終わり、その間に cgroup の oom_kill が増えた: 焼きの子が memory の上限で殺された(道具の親は子の -9 で止まる —
    ;; 2026-11-09 の node-f で「焼きの道具が終わり -9 で止まった」を env-incompatible と記録した)。
    (> result.oom-kills 0)
      (EnvFailure :kind EnvFailureKind.MEMORY-KILLED :retryable False
                  :detail (.format "焼く道具が報告を出せずに終わり(終了 {})、cgroup の memory.events の oom_kill が {} 増えた(memory の上限で殺された): {}"
                                   result.code result.oom-kills detail))
    (in result.code #(0 1))
      (EnvFailure :kind EnvFailureKind.ENV-INCOMPATIBLE :retryable False
                  :detail (.format "焼く道具の全体の報告の行(stored=… rebuilt=… reused=… failed=… compile_s=… closure_s=… scan_s=…)を読めない: {}"
                                   detail))
    True
      (EnvFailure :kind EnvFailureKind.ENV-INCOMPATIBLE :retryable False
                  :detail (.format "root の interpreter で bytecode を作れない: {}" detail))))


(defk write-replacing [path text]
  {:pre [(: path str) (: text str)] :post [(: % None)]}
  "file を別名に書いてから置き換えるため(書きかけを読ませない)。"
  (<- written (| None FileFailed) (WriteText path text :replace True))
  (<- (settled written "書けない"))
  None)


(defk asked-text [key]
  {:pre [(: key str)] :post [(: % str)]}
  "文字列の設定(runtime-env.state・uv-cache・code-prepare・uv・progress・notes・tree-mount・tree-unmount)を読むため。Ask の答えは object なので、ここで str と確かめる
   (違う型が来たら、使う所ではなく読んだ所で落ちる)。"
  (<- value str (Ask key))
  value)


(defk asked-repo-keys []
  {:pre [] :post [(: % dict)]}
  "許可表(runtime-env.repo-keys = clone してよい URL → deploy key の file)を読むため。Ask の答えは object なので、ここで dict と確かめる。"
  (<- table dict (Ask "runtime-env.repo-keys"))
  table)


;; --- handler ------------------------------------------------------------------------------

(defhandler env-translation
  ;; 設定は Ask(runtime-env.*)で読む。state dir・uv の cache の dir・許可表・道具の path はセッションで 1 回読む。
  (session val state-dir (! (asked-text "runtime-env.state")))
  (session val shared-dir (! (asked-text "runtime-env.shared")))
  (session val uv-cache (! (asked-text "runtime-env.uv-cache")))
  (session val repo-keys (! (asked-repo-keys)))
  (session val code-prepare (! (asked-text "runtime-env.code-prepare")))
  (session val uv (! (asked-text "runtime-env.uv")))
  (session val progress (! (asked-text "runtime-env.progress")))
  (session val notes (! (asked-text "runtime-env.notes")))
  (session val tree-mount (! (asked-text "runtime-env.tree-mount")))
  (session val tree-unmount (! (asked-text "runtime-env.tree-unmount")))

  (StageStarted [name]
    ;; 進みの印: worker の env-host は印の file の時刻で準備の停滞を見分ける(空 = 印を書かない)。同じ名で
    ;; 出し直すと中身は変わらず時刻だけ進む。
    (when progress
      (<- (write-replacing progress (+ name "\n"))))
    (resume None))

  (DiskFree [path]
    (<- seen (| int FileFailed) (ReadDiskFree path))
    (<- free int (settled seen "空きを読めない"))
    (resume free))

  (ReadCgroupMemory [name]
    ;; 組みの山の memory(#3748): cgroup v2 の memory の file 1 つを数で読む。読めない(cgroup v1・file が無い)・数でなければ None。
    (<- text (| str FileFailed) (ReadText (+ CGROUP-DIR "/" name)))
    (val value (match text
                 (FileFailed) None
                 (str) :if (.isdigit (.strip text)) (int (.strip text))
                 _ None))
    (resume value))
  (ReadLayerSample [path]
    ;; 組みの山(memory.peak の無い kernel): worker が置き換えで書いた層の読み。無い・読めない file は None。
    (<- text (| str FileFailed) (ReadText path))
    (<- sample (| LayerSample None) (layer-sample-of-text (if (isinstance text str) text None)))
    (resume sample))
  (ReadVolume [path]
    ;; 置き場の disk の種類(#3676): mount の表(/proc/self/mountinfo)を読み、path の実の path(symlink を解く — 無い path はそのまま)を含む
    ;; 最も深い mount の行を引く。表を読めない機体(macOS 等)は None — 読めない表は行の無い表として引く(当たる行が無く None)。
    ;; 2 つの枝で答えの形を分けると、読めない枝が効果でない素の None を答えの読みへ渡し、VM が準備の process を落とす(2026-10-11 の
    ;; macOS の worker の準備の env-failed)。
    (<- table (| str FileFailed) (ReadText MOUNT-TABLE))
    (<- seen (| PathStat FileFailed) (StatPath path))
    (val real (match seen
                (PathStat) (if (= seen.kind PathKind.MISSING) path seen.real-path)
                _ path))
    (<- volume (| VolumeKind None) (volume-of-mountinfo (if (isinstance table str) table "") real))
    (resume volume))

  (EnsureMirror [url]
    ;; mirror の名・deploy key・clone の URL は鍵の表の綴り(同じ repo の別の綴り — ssh と https — も表の項目に引き当てる。完全一致の宣言では
    ;; 今までと同じ値 — 既存の mirror をそのまま使う)。表に無い URL は宣言の綴りのまま鍵なしで clone する(断らない)。
    (<- source (| str None) (listed-url url repo-keys))
    (val chosen (if (is source None) url source))
    (<- name str (digest16 chosen))
    (<- env tuple (git-environment (.get repo-keys chosen "")))
    (<- answer (| MirrorReady EnvFailure)
        (mirror-locked (posixpath.join shared-dir "locks" (+ "mirror-" name))
                       (mirror-of chosen (posixpath.join shared-dir "mirrors" (+ name ".git")) env notes) notes (.format "url={}" chosen)))
    (resume answer))

  (FetchCommit [mirror commit]
    (<- (touched-mirror mirror))
    (<- lock str (mirror-lock-path shared-dir mirror))
    (<- answer (| FetchState EnvFailure) (fetch-commit mirror commit repo-keys lock notes))
    (resume answer))

  (MaterializeTree [mirror commit dest source]
    (<- (touched-mirror mirror))
    (<- placed TreePlaced (placed-tree mirror commit dest source progress tree-mount tree-unmount notes))
    (resume placed))

  (CopyVenv [source dest source-root dest-root]
    (<- copied (| VenvCopied VenvRefused) (copied-venv source dest source-root dest-root))
    (resume copied))

  (UseSharedVenv [name venv root]
    (<- used (| VenvShared VenvRefused None) (used-shared-venv shared-dir name venv root))
    (resume used))

  (ShareVenv [name venv root]
    (<- shared (| VenvShared VenvRefused EnvFailure) (shared-of-venv shared-dir name venv root))
    (resume shared))

  (FileSha256 [path]
    (<- digest (| str None) (file-sha256 path))
    (resume digest))

  (EnsureNativeWheel [package source-dir out-dir]
    (<- wheel (| WheelReady EnvFailure)
        (locked (wheel-lock shared-dir package)
                (wheel-of package source-dir out-dir shared-dir uv-cache uv)))
    (resume wheel))

  (SyncProject [project-dir venv python groups no-install]
    (<- env tuple (project-uv-environment shared-dir uv-cache venv))
    ;; lock はそのまま使う(--frozen)。lock の中身は宣言の lock-sha256 で縛ってあり、確かめは宣言の側に在る。--locked は lock が
    ;; pyproject と合うかを解き直すので、入れない組(dev など)の git の依存まで取りに行き、worker が読めない private の repo が
    ;; 在ると準備が全部止まる(#2730 — 2026-10-02 の本番)。
    ;; --compile-bytecode: 入れた第三者の package を準備の時に焼く。無いと job が最初の import で焼き、起動の秒の過半になる(#3695 —
    ;; 2026-10-05 の本番の画面の job で 163 件・起動の約 13.5 秒の過半)。
    (val args (+ #(uv "sync" "--frozen" "--compile-bytecode" "--project" project-dir "--python" python "--no-default-groups")
                 (tuple (gfor g groups a ["--group" g] a))
                 (tuple (gfor n no-install a ["--no-install-package" n] a))))
    ;; PYTHONDONTWRITEBYTECODE(頭の註): 依存の build hook は root の venv の外の build の環境の python で木の source を import し、
    ;; 置き場の口を通らずに木の中の __pycache__ へ書く(2026-11-15 の本番の root で 6 個と guard の .pyc)。置き場へ向けずに書かせない
    ;; 訳: build の環境の python には口が無く、prefix は標準 library と build の依存の .pyc まで置き場へ書く — build の時だけの import の
    ;; .pyc は子が読まない。--compile-bytecode は py_compile で書くのでこの変数に止められない。
    (<- result CommandResult (uv-command args project-dir (+ env #((EnvEntry :name "PYTHONDONTWRITEBYTECODE" :value "1")))))
    (if (= result.code 0)
        (do (val found (.search PREPARED-PATTERN (+ result.stderr result.stdout)))
            (resume (SyncReport :downloaded (if found (int (.group found 1)) 0))))
        (do (<- failure EnvFailure (sync-failure result))
            (resume failure))))

  (InstallWheels [project-dir venv wheels]
    (<- env tuple (uv-environment shared-dir uv-cache))
    (<- result CommandResult (uv-command (+ #(uv "pip" "install" "--no-deps" "--python" (posixpath.join venv "bin" "python"))
                                            (tuple wheels))
                                         project-dir env))
    (if (= result.code 0)
        (resume None)
        (do (<- detail str (tail-of result))
            (resume (EnvFailure :kind EnvFailureKind.SYNC-FAILED :retryable False
                                :detail (.format "native の wheel を入れられない: {}" detail))))))

  (WriteImportRoots [venv roots]
    (<- site (| str None) (site-packages venv))
    (when (is site None)
      (raise (RuntimeError (.format "venv {} に site-packages が無い" venv))))
    (<- written (| None FileFailed) (WriteText (posixpath.join site ROOTS-PTH) (+ (.join "\n" roots) "\n")))
    (<- (settled written "import の根の .pth を書けない"))
    ;; root の .pyc の置き場を木の source だけに使う口(頭の註)。venv を写した root では写し元と同じ file なので、置き換えで書く。
    (<- module (| None FileFailed) (WriteText (posixpath.join site (+ PYCACHE-SCOPE-MODULE ".py")) PYCACHE-SCOPE-SOURCE :replace True))

    (<- (settled module "置き場の口を venv へ置けない"))
    (<- hook (| None FileFailed) (WriteText (posixpath.join site PYCACHE-SCOPE-PTH) PYCACHE-SCOPE-LINE :replace True))
    (<- (settled hook "置き場の口の .pth を書けない"))
    ;; 口が読む置き場の file は空で置く(置き場を使うのは CompileTrees が書いた後 — 写した venv が写し元の root の置き場を持ち越さない)。
    (<- prefix (| None FileFailed) (WriteText (posixpath.join site pycache-scope.PREFIX_FILE) "" :replace True))
    (<- (settled prefix "置き場の口の file を書けない"))
    (resume None))

  (PrepareNote [text]
    ;; 記録は準備を止めない所見なので、書けなくても(FileFailed)準備は続ける。
    (<- (AppendText notes (.format "env: {}\n" text)))
    (resume None))

  (ReadEditableRoots [venv root]
    (<- site (| str None) (site-packages venv))
    (if (is site None)
        (resume #())
        (do (<- found tuple (editable-dirs site root))
            (resume found))))

  (ReadHyVersion [venv]
    ;; 薄い venv の Hy は共有の venv の site-packages に在る(venv-sites)。
    (<- sites tuple (venv-sites venv))
    (var version None)
    (for [site sites]
      (when (is version None)
        (<- listed (| tuple FileFailed) (ListDirectory site))
        (<- entries tuple (settled listed "site-packages を読めない"))
        (<- found (| str None) (hy-dist-version entries))
        (:= version found)))
    (resume version))

  (CompileTrees [project-dir venv trees entries jobs pycache inherit-pycache]
    ;; 焼く道具は全部の木を 1 回で用意する(cwd = project の dir — 木はどれも絶対 path で渡す)。.pyc は source の中身で引く保存先から書き、
    ;; 無い物だけを焼く(#3858)。写し元の木(BytecodeTree の inherit — 依存のキーの同じ完成済みの root の木)が在れば、道具は変わらない
    ;; source の .pyc と閉包の表をそこから引き継ぐ(ADR-DOE-BUILD-002 R3c — 差の一覧は渡さず、道具が file の同じさで見分ける)。
    ;; .pyc と焼きの記録は木の外の root の置き場へ(頭の註 — 置き場を先に作り、root の venv の口の file へ書いてから焼く: 道具は
    ;; 引数の --pycache-prefix で置き場へ書き、root の venv で起きる道具の中の guard の照らしと import は口の file から子と同じ置き場を読む)。
    (<- (pycache-place pycache))
    (<- site (| str None) (site-packages venv))
    (when (is site None)
      (raise (RuntimeError (.format "venv {} に site-packages が無い" venv))))
    (<- named (| None FileFailed) (WriteText (posixpath.join site pycache-scope.PREFIX_FILE) (+ pycache "\n") :replace True))
    (<- (settled named "root の venv に置き場を書けない"))
    (<- env tuple (project-uv-environment shared-dir uv-cache venv))
    (<- args tuple (compile-argv uv code-prepare project-dir trees entries jobs progress :pycache pycache :inherit-pycache inherit-pycache))
    (<- result CommandResult (uv-command args project-dir (+ env #((EnvEntry :name "PYTHONDONTWRITEBYTECODE" :value "1")))))
    (<- extra tuple (compile-notes result.stderr))
    (for [line extra]
      (<- (AppendText notes (.format "env: {}\n" line))))
    (<- compiled (| BytecodeReport EnvFailure) (compile-answer result trees venv))
    (resume compiled))

  (ProbeImports [project-dir venv roots]
    ;; 置き場は root の venv の口が file から読む(頭の註 — 子と同じ起こし方)。
    (<- env tuple (project-uv-environment shared-dir uv-cache venv))

    (<- name str (digest16 project-dir))
    (val empty (posixpath.join state-dir "probe" name))
    (<- (remove-if-present empty))
    (<- made (| None FileFailed) (MakeDirectory empty))
    (<- (settled made "確かめの作業 dir を作れない"))
    (<- argv tuple (probe-argv uv project-dir (tuple roots)))
    (<- result CommandResult (uv-command argv
                                         empty (+ env #((EnvEntry :name "PYTHONDONTWRITEBYTECODE" :value "1")))))
    (<- (remove-if-present empty))
    (val lines (lfor line (.splitlines result.stdout) :if (.startswith (.strip line) "{") line))
    (if (and (= result.code 0) lines)
        (do (val seen (json.loads (get lines -1)))
            (resume (ProbeReport :child-protocol (int (get seen "childProtocol")) :misplaced (tuple (get seen "misplaced"))
                                 :entry-place (get seen "entryPlace"))))
        (do (<- detail str (tail-of result))
            (resume (EnvFailure :kind EnvFailureKind.ENV-INCOMPATIBLE :retryable False
                                :detail (.format "root で子と同じ起こし方ができない: {}" detail))))))

  (WriteEnvMarker [root marker]
    (<- content dict (env-marker->json marker))
    (<- (write-replacing (posixpath.join root ENV-MARKER) (json.dumps content :ensure-ascii False :indent 1)))
    (resume None)))


;; --- 準備の process の要求と答えの JSON(入口 worker/entry/env_tool が読み書きする)------------------------------

(defk request-of-json [data]
  {:pre [(: data dict)] :post [(: % PrepareRequest)]}
  "要求の JSON(worker の env-host が書く)→ PrepareRequest。"
  (<- env RuntimeEnv (runtime-env-of-json (get data "env")))
  (var known #())
  (for [k (.get data "known" [])]
    (<- known-env RuntimeEnv (runtime-env-of-json (get k "env")))
    ;; hyVersion = 完成マーカーの Hy の compiler の版(欄の無い前の印・文字でない値は None = 分からない — 引き継ぎ元にしない・#3706)。
    (val written (.get k "hyVersion"))
    (val hy-version (match written (str) written _ None))
    ;; platform = 完成マーカーの platform(欄の無い印・文字でない値は None = 分からない — 写し元にしない・#3677)。
    (val platform (match (.get k "platform") (str) (.get k "platform") _ None))
    (:= known (+ known #((KnownRoot :env known-env :root (get k "root") :platform platform :made-ms (int (get k "madeMs"))
                                    :hy-version hy-version)))))
  ;; compileJobs = 焼く道具の並べる数(null = 道具の既定)。頼みは同じ worker の env-host が必ず書く(2026-10-08)— 無い・整数でない値は断る。
  (val written-jobs (get data "compileJobs"))
  (val compile-jobs (match written-jobs
                      None None
                      (int) written-jobs
                      _ (raise (ValueError (.format "頼みの compileJobs は整数か null: {!r}" written-jobs)))))
  (PrepareRequest :env env :key (get data "key") :platform (get data "platform") :root (get data "root")
                  :compile-jobs compile-jobs :known known :min-free-bytes (int (.get data "minFreeBytes" 0))))


(defk answer-json [answer]
  {:pre [(: answer (| EnvReady EnvFailure))] :post [(: % dict)]}
  "準備の答え → 答えの JSON(worker の env-host が読む)。"
  (match answer
    (EnvFailure) {"failure" {"kind" answer.kind.value "detail" answer.detail "retryable" answer.retryable}}
    _ {"ready" {"key" answer.key "root" answer.root "interpreter" answer.interpreter
                "downloaded" answer.downloaded "built" answer.built}}))
