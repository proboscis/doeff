;;; 実行環境の root の準備(env_prepare)の型・effect・定数 — 準備の Program(worker/core/env_prepare)が出し、worker の準備の係が答える(#2025 の 3 本目で分けた)。
(require doeff-hy.macros [defk <- val var])
(val MODULE-TAGS {:context "worker" :role "intent"})
(require doeff-hy.record [defenum defrecord])
(import dataclasses [dataclass])
(import enum [StrEnum])  ; defenum の展開が使う
(import doeff [EffectBase])
(import doeff_cluster._shared.intent.runtime_env_model [RuntimeEnv EnvFailure])
(import doeff_cluster._shared.intent.env_marker_model [BytecodeCounts])


(val ROOTS-PTH "_doeff_cluster_roots.pth")
;; root の .pyc の置き場を root の木の source だけに使う口(_foundation/pycache_scope.py)を venv へ写す時の module の名と、それを
;; 起動の時に入れる .pth の名(site は .pth を名の順に読む — 頭の 0 で venv のほかの .pth より先に包み、ほかの .pth が import する
;; venv の package も隣の __pycache__ から読む)。
(val PYCACHE-SCOPE-MODULE "_doeff_pycache_scope")
(val PYCACHE-SCOPE-PTH "00_doeff_pycache_scope.pth")
;; その .pth の中身(起動の時に口を import して install を呼ぶ 1 行)。import の前に継いだ置き場を外す — 口の module とそれが import する
;; 標準 library の .pyc を、継いだ別の root の置き場(PYTHONPYCACHEPREFIX・-X pycache_prefix)へ書かない(置き場は install が venv の
;; file から置き直す)。
(val PYCACHE-SCOPE-LINE (.format "import sys; sys.pycache_prefix = None; import {0}; {0}.install()\n" PYCACHE-SCOPE-MODULE))
;; root の薄い venv(共有の venv を使う root の venv)の site-packages に置き、共有の venv の site-packages を sys.path へ足す .pth の名
;; package は先に見えるようにする。共有の起動 hook は root の editable の検索 path を読んだ後に実行する。
(val SHARED-VENV-PTH "01_doeff_shared_venv.pth")
(val SHARED-HOOKS-PTH "zz_doeff_shared_hooks.pth")


;; --- 要求と答え ---------------------------------------------------------------------------

(defrecord KnownRoot
  "worker が既に完成させた root(木を写す元の候補)。platform = 完成マーカーに書いた、その root の platform(欄の無い印の root は
   None = 分からない・写し元にしない)・made-ms = 完成マーカーを置いた時刻(epoch ミリ秒 — 同じ repo を持つ root のうち最も新しく完成した物を写し元に選ぶため・
   #3677)・hy-version = 完成マーカーに書いた、その root の venv の Hy の compiler の版(欄の無い前の印の root と、venv に Hy の無い root は
   None = 分からない — #3706)。"
  (#^ RuntimeEnv env)
  (#^ str root)
  (#^ (| str None) platform)
  (#^ int made-ms)
  (#^ (| str None) hy-version))


(defrecord PrepareRequest
  "root 1 つの準備の要求。root = 最終の path(tmp から rename しない — venv が絶対 path を持つので)・known = 完成済みの root・
   min-free-bytes = 準備を始めてよい空きの下限・launched-ms = 準備の process を起こした刻(epoch ミリ秒 — 入口が要求の JSON の
   mtime から読む・None = 読めない。起こしてから最初の処理ステージまでの秒を印に載せるため・#3676)・compile-jobs = bytecode を焼く
   道具の並べる数(CompileTrees の jobs — recreate の job の旧い process が動いている間の準備だけ値を持つ・None = 道具の既定・2026-10-08)・
   memory-file = worker が組みの間の層の読みを置く file(入口が --memory から添える・None = 渡されない — memory.peak の無い kernel の
   組みの山の元・ReadLayerSample)。"
  (#^ RuntimeEnv env)
  (#^ str key)
  (#^ str platform)
  (#^ str root)
  (#^ (| int None) compile-jobs)
  (setv #^ tuple known #())
  (setv #^ int min-free-bytes 0)
  (setv #^ (| int None) launched-ms None)
  (setv #^ (| str None) memory-file None))


(defrecord StagePart
  "処理ステージの中の 1 区切りの秒と数(#3676 — 木の処理ステージと mirror の処理ステージの repo ごと)。name = repo の名・how = 置き方(木は
   TREE-COPY = 同じ repo を持つ別の root からの写し・TREE-EXPAND = mirror からの展開・TREE-MOUNT = 設定の命令の読み専用の mount、mirror は MIRROR-PRESENT = commit が在った・
   MIRROR-FETCHED = 取った)・seconds = 経過の秒・copied・removed・replaced = 木の file の数の内訳(TreePlaced と同じ意味・#3677 — mirror の
   区切りは 0)。"
  (#^ str name)
  (#^ str how)
  (#^ float seconds)
  (#^ int copied)
  (#^ int removed)
  (#^ int replaced))


(val TREE-COPY "copy")
(val TREE-EXPAND "expand")
;; 設定の命令(runtime-env.tree-mount)で commit の木を読み専用の mount として置いた(file を写さず、展開もしない)。
(val TREE-MOUNT "mount")
(val MIRROR-PRESENT "present")
(val MIRROR-FETCHED "fetched")


(defrecord TreeSource
  "木を写す元(同じ repo — 名と url の正体 — を持つ完成済みの root の中の、その repo の木)。dir = その木の dir・commit = その木が置いた commit(完成済みの
   root の宣言から読む)。"
  (#^ str dir)
  (#^ str commit))


(defrecord VenvCopied
  "venv を写した結果(依存のキー — dependency-key — の同じ完成済みの root の venv を使い回した)。linked = hardlink で写した file の数・
   rewritten = 写し元の root の絶対 path を新しい root の path に書き換えて新しく置いた file の数(script の頭・.pth・direct_url.json など)・
   symlinks = 置き直した symlink の数。"
  (#^ int linked)
  (#^ int rewritten)
  (#^ int symlinks))


(defrecord VenvRefused
  "venv を写せなかった訳(写しかけの venv は消してある — 準備は uv sync で venv を作る道へ戻る)。ShareVenv の答えでは、root の venv を
   共有にできなかった訳(root の venv は触る前のまま — 準備はその venv を root だけの venv として使う)。"
  (#^ str reason))


(defrecord VenvShared
  "root の venv を、依存のキーごとに 1 つの共有の venv を使う薄い venv にした結果。shared = 共有の venv の path・written = 薄い venv に
   置いた物の数(pyvenv.cfg・bin などの symlink・共有の site-packages を足す .pth・root の path を持つ .pth と editable の印 — 共有の
   venv の file には hardlink を張らない)・published = この準備が root の venv を共有の venv にしたか(False = 在った共有の venv を使った)。"
  (#^ str shared)
  (#^ int written)
  (#^ bool published))


(defrecord TreePlaced
  "木 1 つを置いた結果。how = 置き方(TREE-COPY = 写し元の木を hardlink で写し、変わった path だけ新しく置いた・TREE-EXPAND = mirror から
   全部展開した — 写し元が在っても、写し元の commit が mirror に無い・差が読めない・写せない時は展開し、その理由を reason に書く・
   TREE-MOUNT = 設定の命令で読み専用の mount として置いた — 数は 3 つとも 0。命令が断った時は写しか展開に戻り、断りを reason に書く)・
   copied = 写し元から hardlink で写して持ち越した file の数・removed = 写し元の木の file のうち、新しい木へ持ち越さなかった数(変わった・
   消えた path の旧い file — 写さないので、写し元の file はその場で書き換わらない)・replaced = 新しい中身を置いた file の数(変わった・
   増えた path。展開は木の file の全部)。持ち越した後の木の file の数 = copied + replaced(展開は replaced だけ)。"
  (#^ str how)
  (#^ int copied)
  (#^ int removed)
  (#^ int replaced)
  (setv #^ str reason ""))


(defrecord StageTime
  "処理ステージ 1 つの経過の秒(計器とマーカーに載せる)。files = その処理ステージが root に書いた file の数(翻訳が既に知っている数 —
   bytecode = 焼いた数 + 引き継いだ数・roots = .pth の 1 つ。数を知らない処理ステージは None = 数えていない・0 ではない — #3676)・
   parts = 処理ステージの中の区切りの秒(StagePart の列 — 今は木の処理ステージの repo ごとだけ)。"
  (#^ str name)
  (#^ float seconds)
  (setv #^ (| int None) files None)
  (setv #^ tuple parts #()))


(defrecord VolumeKind
  "root の置き場の disk の種類(#3676 — /proc/self/mountinfo の、root を含む最も深い mount の行): fs-type = file system の型の名
   (ext4・xfs・overlay 等)・device = mount の元(block device の名 — /dev/nvme0n1p2 等。網や仮想の fs は fs の言う名)・mount = mount の点。"
  (#^ str fs-type)
  (#^ str device)
  (#^ str mount))


(defrecord MirrorReady
  "repo の bare mirror の path。"
  (#^ str path))


;; commit を mirror に揃えた結果。
(defenum FetchState PRESENT FETCHED MISSING)


(defrecord RepoMirror
  "宣言の repo 1 つと、その bare mirror の path。"
  (#^ str name)
  (#^ str mirror))


(defrecord EnvMarker
  "完成マーカーの中身: 宣言・キー・処理ステージの秒・bytecode を作った interpreter・子の約束の版・bytecode の処理ステージの数と秒
   (bytecode — 焼く木が無かった準備は None = 記録が無い。印の JSON に欄を足しただけなので、欄を書かない作り手の印も同じ形式の版のまま)・
   volume = root の置き場の disk の種類(読めなければ None)・startup-seconds = 準備の process を起こしてから最初の処理ステージまでの秒
   (起こした刻を読めなければ None — #3676)・hy-version = root の venv の Hy の compiler の版(venv に Hy が無ければ None — 次の準備が
   bytecode の引き継ぎ元を選ぶ時に比べる・#3706)・build-memory-bytes = 組みの山の memory(byte — 準備の後の cgroup の memory.peak − 準備の前の
   memory.current。準備の間に container の memory.peak が上がらなかった・読めなかった組みは None — worker が先の組みを始める前の memory の
   見積もりに読む・#3748)・built = 組んだ native の wheel の数(build の口の報告の無い wheel が在れば None = 数えられない・#3860)・
   entry-place = root の中で子の入口の解ける置き場(job_model の CHILD-ENTRY-PLACES の 1 つ — 準備の確かめが読む。worker が子へ送る名を
   選ぶ時に印から読む)・pycache-prefix = root の .pyc の置き場(env_marker_model の ROOT-PYCACHE — 焼きが置き場を使った準備だけ。
   子は印でなく root の venv の口の file から読む — _foundation/pycache_scope。None = 焼く木の無かった準備・欄の無い前の印)。"
  (#^ RuntimeEnv env)
  (#^ str key)
  (#^ str platform)
  (#^ tuple stages)
  (#^ int downloaded)
  (#^ (| int None) built)
  (#^ str interpreter)
  (#^ int child-protocol)
  (setv #^ (| BytecodeCounts None) bytecode None)
  (setv #^ (| VolumeKind None) volume None)
  (setv #^ (| float None) startup-seconds None)
  (setv #^ (| str None) hy-version None)
  (setv #^ (| int None) build-memory-bytes None)
  (setv #^ (| str None) entry-place None)
  (setv #^ (| str None) pycache-prefix None))


;; native の wheel をどう用意したか(build の口の報告の観測 — #3860): BUILT = 口が組んだ・STORED = 口が保存先から引いた・
;; UNREPORTED = 口が報告を書かなかった(報告の約束の無い版の口 — 宣言の古い doeff の root。組んだか引いたかは分からない)。
(defenum WheelOrigin BUILT STORED UNREPORTED)


(defrecord WheelReady
  "native の wheel: path = uv build が --out-dir に出した wheel の file(venv へ入れる物)・origin = 口が組んだか(観測 — WheelOrigin)。"
  (#^ str path)
  (#^ WheelOrigin origin))


(defrecord SyncReport
  "依存を入れた結果。downloaded = cache に無く取りに行った package の数。"
  (#^ int downloaded))


(defrecord BytecodeTree
  "bytecode を焼く木 1 つ(CompileTrees の欄)。tree = repo の木の path・roots = 木の中の焼く根(宣言の import の根と、venv に editable で
   入る dir)・declared = 宣言の import の根を持つ repo の木か(その木の問題は env の失敗・editable で入るだけの木の問題は記録だけ)・
   inherit = 写し元の木(この木を写した、依存のキーの同じ完成済みの root の木 — 焼く道具が変わらない source の .pyc と閉包の表を引き継ぐ・
   ADR-DOE-BUILD-002 R3c。None = 引き継がない)。"
  (#^ str tree)
  (#^ tuple roots)
  (#^ bool declared)
  (setv #^ (| str None) inherit None)
  ;; 写し元の木と同じ commit の木か(inherit-same-commits — 焼く道具が全部の source を写し元と同じ中身と扱う。読み専用の mount で置いた
  ;; 木は root ごとに device が違い、同じ inode に見えないため)。
  (setv #^ bool inherit-same False))


(defrecord TreeProblem
  "1 回の焼きの、木 1 つの問題(tree = BytecodeTree の tree・detail = 焼く道具が言う理由 — その木には完成の印が無い)。"
  (#^ str tree)
  (#^ str detail))


(defrecord BytecodeReport
  "bytecode を作った結果。interpreter = 作った interpreter の path(root の venv の物であることを完成マーカーで読む)・counts = 焼く道具が
   報告した数と秒(全部の木の合計・処理ごとの秒・木ごとの数 — 完成マーカーに載せる)・problems = 焼き終えたが検めの通らない木の
   TreeProblem の列(要求の木の順)。"
  (#^ str interpreter)
  (#^ BytecodeCounts counts)
  (#^ tuple problems))


(defrecord ProbeReport
  "子と同じ起こし方で読んだ root の姿。child-protocol = root の中の子の入口の約束の版・
   misplaced = 根の最上位の名のうち、根の外(第三者の package 等)に解けた物・entry-place = 子の入口 job_entry の解ける最初の置き場
   (job_model の CHILD-ENTRY-PLACES の順 — どれにも解けなければ None)。"
  (#^ int child-protocol)
  (#^ tuple misplaced)
  (#^ (| str None) entry-place))


(defrecord EnvReady
  "準備の済んだ root。"
  (#^ RuntimeEnv env)
  (#^ str key)
  (#^ str root)
  (#^ tuple stages)
  (#^ int downloaded)
  (#^ (| int None) built)
  (#^ str interpreter))


(defrecord PrepareState
  "処理ステージの間で引き継ぐ途中の結果。"
  (setv #^ tuple mirrors #())
  (setv #^ tuple wheels #())
  (setv #^ int downloaded 0)
  ;; 組んだ native の wheel の数(None = 口の報告が無い wheel が在り数えられない — 0 で埋めない・#3860)。
  (setv #^ (| int None) built 0)
  (setv #^ str interpreter "")
  (setv #^ tuple stages #())
  (setv #^ (| BytecodeCounts None) bytecode None)
  ;; 今の処理ステージが root に書いた file の数と区切りの秒(prepare-env が StageTime へ移して次の処理ステージの前に空ける — #3676)。
  (setv #^ (| int None) written None)
  (setv #^ tuple parts #())
  (setv #^ (| VolumeKind None) volume None)
  ;; root の venv の Hy の compiler の版(bytecode の処理ステージが読み、引き継ぎ元の選びと完成マーカーへ渡す — #3706)。
  (setv #^ (| str None) hy-version None)
  ;; root の中で子の入口の解ける置き場(準備の確かめが読み、完成マーカーへ渡す)。
  (setv #^ (| str None) entry-place None)
  ;; root の .pyc の置き場(bytecode の処理ステージが焼きに使い、準備の確かめの子と完成マーカーへ渡す — None = 焼く木が無かった)。
  (setv #^ (| str None) pycache-prefix None)
  ;; venv を写した元(同じ依存のキーの完成済みの root か共有の venv — None = 写していない。写した準備は native・依存・wheel の処理
  ;; ステージを走らせない)。
  (setv #^ (| str None) venv-from None)
  ;; root の venv が使う共有の venv(None = まだ root だけの venv — share の処理ステージが共有にする)。
  (setv #^ (| str None) venv-shared None))


;; --- effect ------------------------------------------------------------------------------

(defclass [(dataclass :frozen True)] StageStarted [EffectBase]
  "処理ステージ name を始めた・または長い処理ステージ(bytecode)の中で区切りを 1 つ進めた(進みの印 — 準備を頼んだ worker が停滞を
   見分けるため・同じ名で何度出してもよい)。答え = None。"
  (#^ str name))


(defclass [(dataclass :frozen True)] PrepareNote [EffectBase]
  "準備を止めない所見を 1 行記録する(例: editable で入るだけの依存の repo の bytecode を焼けなかった — 2026-09-27)。答え = None。"
  (#^ str text)
  (defn #^ None __post_init__ [self]  ; cannot be a defk: dataclass の __post_init__ — 解いていない Program などの非文字列が記録へ混ざるのを構成時に断る
    (when (not (isinstance self.text str))
      (raise (TypeError (.format "PrepareNote.text は文字列: {!r}" self.text))))))


(defclass [(dataclass :frozen True)] DiskFree [EffectBase]
  "path を含む volume の空き(byte)。答え = int。"
  (#^ str path))


(defclass [(dataclass :frozen True)] ReadCgroupMemory [EffectBase]
  "worker の container の cgroup(v2)の memory の file 1 つ(name = memory.current か memory.peak)の値(byte)を読む(組みの山を測る — #3748)。
   答え = int か None(cgroup v1・file が無い・数でない)。"
  (#^ str name))


(defclass [(dataclass :frozen True)] ReadLayerSample [EffectBase]
  "worker が組みの間に読んだ組みの置かれる層の回収できない使い(path = 要求の memory-file — worker が拍ごとに置き換えで書く)を読む
   (memory.peak の無い kernel の組みの山)。答え = env_upkeep の LayerSample か None(file が無い・読めない・形が違う)。"
  (#^ str path))


(defclass [(dataclass :frozen True)] ReadVolume [EffectBase]
  "path を含む volume の disk の種類(#3676)。答え = VolumeKind か None(mount の表を読めない)。"
  (#^ str path))


(defclass [(dataclass :frozen True)] EnsureMirror [EffectBase]
  "url の bare mirror を用意する(無ければ clone・url ごとに排他)。答え = MirrorReady か EnvFailure(repo-unreachable)。worker は url を
   断らない — worker の鍵の表に同じ repo が在れば表の綴りと鍵で、無ければ宣言の綴りのまま鍵なしで clone する。"
  (#^ str url))


(defclass [(dataclass :frozen True)] FetchCommit [EffectBase]
  "commit を mirror に揃える(在れば何もしない・無ければ fetch)。答え = FetchState か EnvFailure(repo-unreachable)。"
  (#^ str mirror)
  (#^ str commit))


(defclass [(dataclass :frozen True)] MaterializeTree [EffectBase]
  "commit のツリーを dest に置く。source = 写し元の木(TreeSource)か None(mirror から展開する)。source が在れば、その commit の追跡 file の
   うち commit までに変わらない物だけを hardlink で写し(.venv・__pycache__・完成マーカーなど追跡しない物は写さない)、変わった path の
   新しい中身を mirror から置く(写し元の file はその場で書き換えない)。写せなければ展開に戻す。答え = TreePlaced。"
  (#^ str mirror)
  (#^ str commit)
  (#^ str dest)
  (#^ (| TreeSource None) source))




(defclass [(dataclass :frozen True)] CopyVenv [EffectBase]
  "同じ依存のキーの完成済みの root の venv(source)を、新しい root の venv(dest)へ写す。file は hardlink で写し、写し元の root の絶対 path
   (source-root)を持つ file(bin の script の頭・.pth・direct_url.json・editable の印)と symlink の先は新しい root(dest-root)の path に
   書き換えて新しく置く(写し元の file をその場で書き換えない)。答え = VenvCopied か VenvRefused(写しかけの dest は消す)。"
  (#^ str source)
  (#^ str dest)
  (#^ str source-root)
  (#^ str dest-root))


(defclass [(dataclass :frozen True)] UseSharedVenv [EffectBase]
  "依存のキーの名 name の共有の venv が在れば、root の venv(venv — root-venv)をそれを使う薄い venv として置く(共有の venv の file に
   hardlink を張らない — 薄い venv は pyvenv.cfg・共有の bin への symlink・共有の site-packages を足す .pth と、共有の venv が root の
   型として持つ root の path を持つ .pth・editable の印を root の path に書き換えた物だけ)。答え = VenvShared か None(その名の共有の
   venv が無い — 準備は venv を作る道へ進む)か VenvRefused(薄い venv を置けない — 置きかけは消してある)。"
  (#^ str name)
  (#^ str venv)
  (#^ str root))


(defclass [(dataclass :frozen True)] ShareVenv [EffectBase]
  "root だけの venv(venv — uv sync か写しで作った)を依存のキーの名 name の共有の venv にし、venv をそれを使う薄い venv に置き換える
   (共有の venv がまだ無ければ venv を共有の置き場へ移し、bin の script の頭を薄い venv の python で起きる形に直し、root の path を
   持つ .pth・editable の印を root の型として抜く — 在れば venv を消して在る物を使う)。答え = VenvShared か VenvRefused(venv は触る
   前のまま — root だけの venv として使う)か EnvFailure(venv を移した後に失敗し、root の venv が無い — 一時の失敗)。"
  (#^ str name)
  (#^ str venv)
  (#^ str root))


(defclass [(dataclass :frozen True)] EnsureNativeWheel [EffectBase]
  "native の wheel を build の口(doeff の tools/doeff_cargo_backend.py — Rust の部品を組む・引く入口の 1 つ)の保存先から用意する
   (`uv build --wheel` で source-dir — 宣言の paths の先頭の dir — を口へ渡す。口が source の中身の鍵で保存先を引き、無い時だけ組む・
   package ごとに排他)。out-dir = uv build の --out-dir(venv へ入れる wheel を出させる dir — root の下・native_wheel.wheel-out-dir)。
   答え = WheelReady か EnvFailure(native-build-failed)。"
  (#^ str package)
  (#^ str source-dir)
  (#^ str out-dir))


(defclass [(dataclass :frozen True)] SyncProject [EffectBase]
  "project の依存を lock どおりに venv へ入れる(venv = root の venv の path — project の木の外・runtime_env.root-venv・no-install = wheel で
   後から入れる package)。答え = SyncReport か EnvFailure(sync-failed・python-unavailable — lock-stale は --frozen の準備では出ない・#2730)。"
  (#^ str project-dir)
  (#^ str venv)
  (#^ str python)
  (#^ tuple groups)
  (#^ tuple no-install))


(defclass [(dataclass :frozen True)] InstallWheels [EffectBase]
  "wheel を依存なしで venv(root の venv の path)へ入れる。答え = None か EnvFailure(sync-failed)。"
  (#^ str project-dir)
  (#^ str venv)
  (#^ tuple wheels))


(defclass [(dataclass :frozen True)] WriteImportRoots [EffectBase]
  "venv(root の venv の path)の site-packages に import の根の .pth を置く(roots = 絶対 path・宣言の順)。答え = None。"
  (#^ str venv)
  (#^ tuple roots))


(defclass [(dataclass :frozen True)] ReadEditableRoots [EffectBase]
  "root の venv(venv の path)に editable で入る package の dir のうち、root の中に在る物(2026-09-27)。答え = root からの相対 path
   \"<repo の名>/<repo の中の相対の dir>\"(repo の根そのものは \"<repo の名>\")の tuple(venv の .pth の名の順・import の根の .pth は除く)。"
  (#^ str venv)
  (#^ str root))


(defclass [(dataclass :frozen True)] ReadHyVersion [EffectBase]
  "project の venv に入った Hy の compiler の版(site-packages の hy の dist-info の名から読む — Hy の .pyc は compiler の版が同じ時だけ
   引き継げるので、bytecode の引き継ぎ元の候補を比べるため・#3706 — venv = root の venv の path)。答え = 版の str か None(venv に
   site-packages か Hy が無い)。"
  (#^ str venv))


(defclass [(dataclass :frozen True)] CompileTrees [EffectBase]
  "焼く根を持つ repo の木の全部の bytecode を、root の venv の interpreter で 1 回の焼きで作る(project-dir = その venv の project・
   venv = root の venv の path・
   trees = BytecodeTree の列・entries = 焼く範囲の入口の module — 全部の木に共通で、import を木をまたいで辿った閉包だけを焼く・空 = 全部の
   木の根の下を全部 — 宣言の bytecode-entries・jobs = 焼く道具の並べる数 — None = 道具の既定 = cgroup の CPU の上限・天井 BAKE-JOBS-CEILING・2026-10-08)。
   答え = BytecodeReport(木ごとの問題は problems)か EnvFailure(焼く道具そのものが答えを返さなかった)。"
  (#^ str project-dir)
  (#^ str venv)
  (#^ tuple trees)
  (#^ tuple entries)
  (#^ (| int None) jobs)
  ;; root の .pyc の置き場(env_marker_model の ROOT-PYCACHE — 答え手が置き場を作り、root の venv の口の file へ書き、焼く道具へ
  ;; --pycache-prefix で渡す)と、写し元の木(BytecodeTree の inherit)の root の置き場(None = 写し元が無い。置き場の無い前の形の root なら、道具が木の中の
  ;; __pycache__ と記録から引き継ぐ)。
  (#^ str pycache)
  (setv #^ (| str None) inherit-pycache None))


(defclass [(dataclass :frozen True)] ProbeImports [EffectBase]
  "子と同じ起こし方で root を読む(venv = root の venv の path・roots = 絶対 path。root の .pyc の置き場は子と同じく root の venv の
   口が venv の file から読む — _foundation/pycache_scope)。答え = ProbeReport か EnvFailure(env-incompatible)。"
  (#^ str project-dir)
  (#^ str venv)
  (#^ tuple roots))


(defclass [(dataclass :frozen True)] WriteEnvMarker [EffectBase]
  "完成マーカーを root に置く(JSON にして別の file へ書いて置き換える)。答え = None。"
  (#^ str root)
  (#^ EnvMarker marker))


;; --- 純粋な判断 ---------------------------------------------------------------------------
