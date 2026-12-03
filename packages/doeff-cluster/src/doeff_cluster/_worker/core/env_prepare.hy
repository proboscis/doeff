;;; 実行環境(root)の準備の Program と、その effect(2026-09-26)。
;;;
;;; worker は宣言(runtime_env_model の RuntimeEnv)を受けると、env のキーの root をこの Program で準備し、完成マーカーを置いた
;;; root の中の子 process で task を走らせる。worker の process は変わらない(新しい commit・lock・native は新しい root を作るだけ)。
;;; I/O は全部 effect で、答えるのは env_handlers.hy の翻訳 env-translation 1 つ(本番と模擬で同じ)。翻訳は doeff の汎用の effect(子 process・
;;; file system)を出し直し、本番は本物の答え手・模擬は env_world の台本と memory の置き場が答える。
;;;
;;; 処理ステージ(失敗はその場で EnvFailure を値で返し、後の処理ステージを走らせない — どれも子 process を起こす前):
;;;   1 空き      DiskFree                                   空きが下限を切れば disk-full
;;;   2 mirror    EnsureMirror / FetchCommit                 repo-unreachable・commit-missing(URL は断らない — 鍵の表に無い URL は鍵なしで clone)
;;;   3 展開      MaterializeTree                            同じ repo(名と url の正体)を持つ完成済みの root の木を repo ごとに hardlink で写し、
;;;                                                          変わった path だけ新しく置く(追跡しない .venv・__pycache__・マーカーは写さない)・
;;;                                                          写し元が無ければ展開 — #3677
;;;   4 lock      FileSha256                                 展開した uv.lock が宣言の sha256 と違えば lock-mismatch
;;;   4b venv     FileSha256 / UseSharedVenv / CopyVenv      依存のキー(dependency-key)と project の pyproject.toml の同じ共有の venv が在れば、
;;;                                                          root の venv をそれを使う薄い venv として置く(venv の file を張らない — 5〜7 を
;;;                                                          走らせない)。無ければ、同じ依存のキーの前の形の完成済みの root の venv を hardlink
;;;                                                          で写して絶対 path を書き換える(写せば 5〜7 を走らせない)。写せなければ 5〜7 へ。
;;;                                                          venv は project の木の外の <root>/.venv(runtime_env.root-venv)— 木を読み専用で
;;;                                                          置けるように。前の形の root(venv が木の中)からも写す(venv-source-path)
;;;   7b 共有     ShareVenv                                  写した・作った root だけの venv を共有の venv の置き場へ移し、root の venv を
;;;                                                          薄い venv に置き換える(依存のキーごとに 1 つ — 次の root は 4b で使う)
;;;   5 native    EnsureNativeWheel                          build の口を通した wheel(--out-dir に出た file・無ければ口が組む — native-build-failed)
;;;   6 依存      SyncProject                                uv sync --frozen(sync-failed・python-unavailable — lock は宣言の sha256 で縛り済み・#2730)
;;;   7 wheel     InstallWheels                              native の wheel を入れる
;;;   8 根        WriteImportRoots                           venv に import の根の .pth を置く(宣言の順)
;;;   9 bytecode  ReadEditableRoots / ReadHyVersion /        root の venv の interpreter で、焼く根を持つ repo の木の全部を 1 回で作る
;;;               CompileTrees                               (.pyc は source の中身で引く保存先 — doeff-hy の code_store — から書き、
;;;                                                          無い物と今の macro に合わない物だけを焼く・版と root をまたぐ — #3858)。
;;;                                                          焼く範囲 = 宣言の import の根 + venv に editable で入る root の中の dir
;;;                                                          (宣言の bytecode-entries が在れば、木をまたいだ import の閉包だけ)。
;;;                                                          依存のキーの同じ root から写した木は、変わらない source の .pyc と
;;;                                                          閉包の表を写し元の木から引き継ぐ(R3c — inherit-trees)。
;;;                                                          焼いた数と処理ごとの秒は完成マーカーの bytecode の欄へ(#3607 の H2)。
;;;                                                          .pyc と焼きの記録は木の外の root の置き場(ROOT-PYCACHE)へ置き、
;;;                                                          置き場は root の venv の口の file と完成マーカーの pycachePrefix へ
;;;                                                          (子は起こし方に関わらず venv の口で置き場を読む)
;;;  10 確かめ    ProbeImports                               子の約束の版・根の最上位の名の解け先(env-incompatible)
;;;  11 完成      WriteEnvMarker                             完成マーカーを最後に置く(無い root は使わない)
;;;
;;; 時計は doeff-time の GetMonotonic(各処理ステージの秒をマーカーと答えに載せる)。#3676 から、印の処理ステージに書いた file の数と
;;; 区切りの秒(木の repo ごとの写し・展開)、印に置き場の disk の種類(ReadVolume)と起こしてから最初の処理ステージまでの秒(GetTime と
;;; 要求の launched-ms)を載せ、同じ値を計時の 1 行(PrepareNote)で記録する。
;;; 各処理ステージの頭で StageStarted を出す(worker は進みの印で準備の停滞を見分ける — env_upkeep.prepare-overdue)。1 つが長い
;;; bytecode の処理ステージは、1 回の焼きの前と後にも同じ名で出す(処理ステージの中でも進みが見える・#3515)。
(require doeff-hy.macros [defk defeffect <- val var])
(val MODULE-TAGS {:context "worker" :role "program"})
(require doeff-hy.record [defenum defrecord])
(import collections.abc [Callable])
(import dataclasses [dataclass replace])  ; dataclass は defrecord の展開が使う
(import datetime [datetime])
(import posixpath)
(import re)
(import doeff_time [GetMonotonic GetTime])
(import doeff_cluster._shared.intent.runtime_env_model [RuntimeEnv RepoCheckout EnvFailure EnvFailureKind CHILD-PROTOCOL
                                                       SUPPORTED-CHILD-PROTOCOLS])
(import doeff_cluster._shared.intent.job_model [CHILD-ENTRY-PLACES])
(import doeff_cluster._shared.core.runtime_env_rules [env-failure root-split runtime-env->json repo-source-material dependency-key])
(import doeff_cluster._shared.core.runtime_env [project-dir root-venv tree-venv ROOT-VENV])
(import doeff_cluster._shared.core.native_wheel [wheel-out-dir])
(import doeff_cluster._worker.core.env_upkeep [LayerSample])
(import doeff_cluster._worker.intent.env_prepare_model [PrepareRequest KnownRoot VenvCopied VenvRefused VenvShared CopyVenv UseSharedVenv ShareVenv StageTime StagePart TreeSource TreePlaced MIRROR-PRESENT MIRROR-FETCHED VolumeKind MirrorReady FetchState RepoMirror EnvMarker WheelOrigin WheelReady SyncReport BytecodeTree BytecodeReport ProbeReport EnvReady PrepareState StageStarted PrepareNote DiskFree ReadVolume ReadCgroupMemory ReadLayerSample EnsureMirror FetchCommit MaterializeTree EnsureNativeWheel SyncProject InstallWheels WriteImportRoots ReadEditableRoots ReadHyVersion CompileTrees ProbeImports WriteEnvMarker] doeff_cluster._shared.intent.env_marker_model [BytecodeCounts ENV-MARKER-FORMAT FileSha256 ROOT-PYCACHE])

(defk absolute-roots [env root]
  {:pre [(: env RuntimeEnv) (: root str)] :post [(: % tuple)]}
  "import の根の絶対 path(宣言の順)— .pth に並べる値。"
  (var out [])
  (for [r env.import-roots]
    (<- parts tuple (root-split r))
    (.append out (if (= (get parts 1) ".")
                     (.format "{}/{}" root (get parts 0))
                     (.format "{}/{}/{}" root (get parts 0) (get parts 1)))))
  (tuple out))


(defk repo-roots [env name]
  {:pre [(: env RuntimeEnv) (: name str)] :post [(: % tuple)]}
  "repo 1 つの中の import の根(repo の中の相対の dir・宣言の順)。bytecode を作る範囲を決めるため。"
  (var out [])
  (for [r env.import-roots]
    (<- parts tuple (root-split r))
    (when (= (get parts 0) name) (.append out (get parts 1))))
  (tuple out))


(defk editable-repo-roots [editable name]
  {:pre [(: editable tuple) (: name str)] :post [(: % tuple)]}
  "ReadEditableRoots の答えのうち repo name の中の dir(repo の中の相対の dir・repo の根は \".\"・答えの順)。"
  (var out [])
  (for [path editable]
    (val parts (.split path "/" 1))
    (when (= (get parts 0) name)
      (.append out (if (= (len parts) 1) "." (get parts 1)))))
  (tuple out))


(defk bytecode-roots [env editable name]
  {:pre [(: env RuntimeEnv) (: editable tuple) (: name str)] :post [(: % tuple)]}
  "repo name の中の焼く根: 宣言の import の根(宣言の順)の後に、venv に editable で入る dir のうち宣言に無い物(2026-09-27 —
   宣言の根は業務の repo だけなので、editable で入る依存の package(doeff の各 package の Hy)が焼かれず、子と入口の検めが毎回
   source から compile した)。"
  (<- declared tuple (repo-roots env name))
  (<- extra tuple (editable-repo-roots editable name))
  (+ declared (tuple (gfor r extra :if (not-in r declared) r))))


(defk repo-in [env wanted]
  {:pre [(: env RuntimeEnv) (: wanted dict)] :post [(: % (| RepoCheckout None))]}
  "宣言 env の repo のうち、木の同一性(repo-source-material — 名と url の正体)が wanted と同じ物を求めるため(無ければ None)。"
  (var found None)
  (for [r env.repos]
    (when (is found None)
      (<- material dict (repo-source-material r))
      (when (= material wanted) (:= found r))))
  found)


(defk tree-source [request repo]
  {:pre [(: request PrepareRequest) (: repo RepoCheckout)] :post [(: % (| TreeSource None))]}
  "宣言の repo 1 つの木を写す元を選ぶため: 同じ repo(名と url の正体 — 綴りでなく正体で比べる・#3693)を宣言に持つ完成済みの root の
   うち、最も新しく完成した物(同じ時刻なら root の path の大きい方 — 並びに依らず同じ root を選ぶ)の木と、その木が置いた commit(その
   root の宣言から読む)。無ければ None(木は mirror から展開する)。写し元は repo ごとに選び、lock の sha256・Python・組・native・import の
   根は比べない — 写すのは写し元の commit が追跡する file だけで、木の中身は repo と commit で決まる(venv・焼いた .pyc・native の組みの
   出力は追跡しない物なので、写し元の宣言が違っても新しい木へ渡らない)。直す前は環境の同一性(lock を含む元の鍵)で root を選び、
   uv.lock が替わるたびに全部の木を展開し直した。"
  (<- found (| tuple None) (source-root request repo))
  (if (is found None)
      None
      (TreeSource :dir (.format "{}/{}" (. (get found 0) root) (. (get found 1) name)) :commit (. (get found 1) commit))))


(defk source-root [request repo]
  {:pre [(: request PrepareRequest) (: repo RepoCheckout)] :post [(: % (| tuple None))] :tags {:context "worker" :role "judgment"}}
  "宣言の repo 1 つの木を写す元の root と、その root の宣言の同じ repo を #(KnownRoot RepoCheckout) で選ぶため(選び方は tree-source の
   註 — 同じ repo を持つ完成済みの root のうち最も新しく完成した物)。無ければ None。"
  (<- wanted dict (repo-source-material repo))
  (var best None)
  (var best-order None)
  (for [k request.known]
    (when (and (!= k.root request.root) (is-not k.platform None)
               (or (is best-order None) (> #(k.made-ms k.root) best-order)))
      (<- held (| RepoCheckout None) (repo-in k.env wanted))
      (when (is-not held None)
        (:= best #(k held))
        (:= best-order #(k.made-ms k.root)))))
  best)


(defk inherit-trees [request]
  {:pre [(: request PrepareRequest)] :post [(: % dict)] :tags {:context "worker" :role "judgment"}}
  "焼く道具に、変わらない source の .pyc と閉包の表を写し元の木から引き継がせる時の、repo の名 → 写し元の木の dir を求めるため
   (ADR-DOE-BUILD-002 R3c)。宣言の全部の repo の木の写し元(source-root)が 1 つの同じ root で、その root の platform と依存のキー
   (dependency-key — project の repo の commit の外の全部: uv.lock・他の repo の commit・python・import の根)が新しい root と同じ時だけ
   引き継ぐ — venv と Hy の版と木の外の macro の提供元が同じで、木の中の差は焼く道具が file の同じさで見分けられる。写し元の違う repo が
   混ざる・依存のキーが違う時は空(どの木も引き継がず、保存先から書く)。"
  (var chosen None)
  (var mixed False)
  (var held-of {})
  (for [repo request.env.repos]
    (<- found (| tuple None) (source-root request repo))
    (cond
      (is found None) (:= mixed True)
      (and (is-not chosen None) (!= (. (get found 0) root) chosen.root)) (:= mixed True)
      True (do (:= chosen (get found 0))
               (:= held-of (| held-of {repo.name (. (get found 1) name)})))))
  (if (or mixed (is chosen None) (!= chosen.platform request.platform))
      {}
      (do (<- theirs str (dependency-key chosen.env request.platform))
          (<- ours str (dependency-key request.env request.platform))
          (if (= theirs ours)
              (dfor #(name held) (.items held-of) name (.format "{}/{}" chosen.root held))
              {}))))


(defk env-marker->json [marker]
  {:pre [(: marker EnvMarker)] :post [(: % dict)]}
  "完成マーカーを file に書く JSON の値にする(file の境界の 1 か所)。bytecode の欄は焼いた数と処理ごとの秒(綴りは読み手の defwire
   BytecodeCounts の camel の名と同じ — 読み戻しは test_runtime_identity が確かめる・焼く木が無かった準備は null = 記録が無い — #3607 の H2)。
   dump を使わないのは、生成の型の宣言(.pyi)の defwire の型が dump の受ける型(WireValue)に当たらず、型の検査が通らないため。"
  (<- declared dict (runtime-env->json marker.env))
  (val counts marker.bytecode)
  (val bytecode (if (is counts None)
                    None
                    (| {"stored" counts.stored "rebuilt" counts.rebuilt "reused" counts.reused "failed" counts.failed
                        "scanSeconds" counts.scan-seconds "closureSeconds" counts.closure-seconds
                        "compileSeconds" counts.compile-seconds "bakeJobs" counts.bake-jobs
                        "trees" (lfor t counts.trees {"name" t.name "stored" t.stored "rebuilt" t.rebuilt "reused" t.reused
                                                      "failed" t.failed})}
                       (if (is counts.carried None) {} {"carried" counts.carried})
                       (if (is counts.trusted None) {} {"trusted" counts.trusted})
                       (if (is counts.checked None) {} {"checked" counts.checked})
                       (if (is counts.carry-seconds None) {} {"carrySeconds" counts.carry-seconds}))))
  ;; 処理ステージの files(root に書いた file の数 — 数えない処理ステージは null)・parts(区切りの秒)・volume(disk の種類)・
  ;; startupSeconds(起こしてから最初の処理ステージまで)は #3676 で足した欄(読み手の置き場の名指しは読まない — 報告だけ)。
  (val volume marker.volume)
  {"format" ENV-MARKER-FORMAT "key" marker.key "platform" marker.platform "env" declared
   "stages" (lfor s marker.stages {"name" s.name "seconds" (round s.seconds 3) "files" s.files
                                   "parts" (lfor p s.parts {"name" p.name "how" p.how "seconds" (round p.seconds 3)
                                                            "copied" p.copied "removed" p.removed "replaced" p.replaced})})
   "downloaded" marker.downloaded "built" marker.built
   "interpreter" marker.interpreter "childProtocol" marker.child-protocol
   "bytecode" bytecode
   "volume" (if (is volume None) None {"fsType" volume.fs-type "device" volume.device "mount" volume.mount})
   "startupSeconds" (if (is marker.startup-seconds None) None (round marker.startup-seconds 3))
   ;; hyVersion(venv の Hy の compiler の版 — 次の準備の引き継ぎ元の選びが読む・#3706)。置き場の名指し(decode-marker・known-roots の
   ;; 同一性)は読まない。
   "hyVersion" marker.hy-version
   ;; buildMemoryBytes(組みの山の memory — 先の組みを始める前の memory の見積もりに worker の掃除の数えが読む・#3748)。null = 測れなかった。
   "buildMemoryBytes" marker.build-memory-bytes
   ;; entryPlace(root の中で子の入口の解ける置き場 — worker が root へ送る子の入口と待ちの子の名を選ぶ)。欄の
   ;; 無い印(足す前の worker の印)は job_model の LEGACY-ENTRY-PLACE と読む(worker/protocol/env_store の root-entry-place)。
   "entryPlace" marker.entry-place
   ;; pycachePrefix(root の .pyc の置き場を使う root かの名乗り — 子は印でなく root の venv の口の file から置き場を読む・
   ;; _foundation/pycache_scope)。null と欄の無い印(足す前の worker の印)の root は木の中の __pycache__ を使う形。
   "pycachePrefix" marker.pycache-prefix
   ;; venv(root の venv の root からの相対 path — 子の起動・待ちの子・入口の検めが引く venv)。欄の無い印(venv を木の外へ移す前の
   ;; worker の印)の root は venv が project の木の中(runtime_env.tree-venv)と読む(launch の venv-of-marker)。
   "venv" ROOT-VENV})


;; /proc/self/mountinfo の 1 行: `<id> <親> <major:minor> <根> <mount の点> <選択> [<任意の欄>…] - <fs の型> <mount の元> <super の選択>`。
;; 名の中の空白・tab・改行・\ は 8 進の \ooo で書かれる。
(setv #^ (get re.Pattern str) MOUNT-ESCAPE (re.compile r"\\([0-7]{3})"))


(defk mount-unescaped [text]
  {:pre [(: text str)] :post [(: % str)]}
  "mountinfo の 8 進の書き換え(\\040 = 空白)を戻すため。"
  (.sub MOUNT-ESCAPE (fn [m] (chr (int (.group m 1) 8))) text))


(defk volume-of-mountinfo [text path]
  {:pre [(: text str) (: path str)] :post [(: % (| VolumeKind None))]}
  "mountinfo の中身から path を含む最も深い mount の fs の型と mount の元を返すため(#3676 — root の置き場が何の disk かを印に残す)。
   path は呼び手が symlink を解いた実の path で渡す。形の崩れた行は読まない・当たる行が無ければ None。"
  (var best None)
  (for [line (.splitlines text)]
    (val fields (.split line " "))
    (when (and (in "-" fields) (>= (len fields) 5))
      (val dash (.index fields "-"))
      (when (>= (len fields) (+ dash 3))
        (<- point str (mount-unescaped (get fields 4)))
        (val inside (or (= point "/") (= path point) (.startswith path (+ point "/"))))
        (when (and inside (or (is best None) (>= (len point) (len best.mount))))
          (<- device str (mount-unescaped (get fields (+ dash 2))))
          (:= best (VolumeKind :fs-type (get fields (+ dash 1)) :device device :mount point))))))
  best)


(defk mounts-under [text root]
  {:pre [(: text str) (: root str)] :post [(: % tuple)]}
  "mountinfo の中身から、root の下(root そのものは除く)の mount 点を深い順に返すため — root を退ける・消す前に、中に mount で
   置いた木を外す命令で外す(木の file を rmtree で 1 つずつ消さない・読み専用の mount の中の rmtree は落ちる)。形の崩れた行は読まない。"
  (val prefix (+ (.rstrip root "/") "/"))
  (var found #())
  (for [line (.splitlines text)]
    (val fields (.split line " "))
    (when (and (in "-" fields) (>= (len fields) 5))
      (<- point str (mount-unescaped (get fields 4)))
      (when (and (.startswith point prefix) (not-in point found))
        (:= found (+ found #(point))))))
  (tuple (sorted found :key (fn [p] (- (len p))))))


(defk timing-line [stages volume startup]
  {:pre [(: stages tuple) (: volume (| VolumeKind None)) (: startup (| float None))] :post [(: % str)]}
  "準備の計時の 1 行(準備の記録 — env_tool の log へ出る・#3676): 起こしてから最初の処理ステージまでの秒・disk の種類・処理ステージごとの
   秒と書いた file の数と区切り。読めない値は `-`。"
  (val parts (lfor s stages
                   (.format "{}={:.3f}s{}{}" s.name s.seconds
                            (if (is s.files None) "" (.format "/{}files" s.files))
                            (if s.parts
                                (.format "({})" (.join "," (gfor p s.parts (.format "{}:{}={:.3f}s[写{}・消{}・置{}]" p.name p.how p.seconds
                                                                                    p.copied p.removed p.replaced))))
                                ""))))
  (.format "計時: 起動→最初の処理ステージ {} 秒・disk {}・処理ステージ {}"
           (if (is startup None) "-" (.format "{:.3f}" startup))
           (if (is volume None) "-" (.format "{} {} ({})" volume.fs-type volume.device volume.mount))
           (.join " " parts)))


(defk bake-line [counts]
  {:pre [(: counts BytecodeCounts)] :post [(: % str)]}
  "焼きの 1 行(準備の記録 — env_tool の log へ出る): 焼いた数・保存先から書いた数・分け合う保存先から取り寄せた数と、焼いた並列数・焼きの
   秒を並べ、小さい node の焼きが並列数のせいで段の上限に近づいたか、ほかの機体が焼いた物を取り寄せて焼かずに済んだかを、機体ごとに記録から
   読ませるため(ADR-DOE-BUILD-002 R8)。並列数を名乗らない古い道具の回は `-`。写し元から引き継いだ回は carried・trusted・checked(と
   carry_s)も並べる。"
  (+ (.format "焼き: rebuilt={} stored={} fetched={} reused={} failed={} bake_jobs={} compile_s={:.2f} closure_s={:.2f}"
              counts.rebuilt counts.stored counts.fetched counts.reused counts.failed (if (is counts.bake-jobs None) "-" counts.bake-jobs)
              counts.compile-seconds counts.closure-seconds)
     (if (is counts.carried None)
         ""
         (.format " carried={} trusted={} checked={}" counts.carried counts.trusted counts.checked))
     (if (is counts.carry-seconds None)
         ""
         (.format " carry_s={:.2f}" counts.carry-seconds))))


(defk build-memory-of [current-before peak-before peak-after sampled]
  {:pre [(: current-before (| int None)) (: peak-before (| int None)) (: peak-after (| int None)) (: sampled (| LayerSample None))]
   :post [(: % (| int None))]}
  "組みの山の memory(byte)を、準備の前後の cgroup の読みから求めるため(#3748)。memory.peak は container の始まりからの最大で戻せない
   (同じ file を別に開いて読むので fd ごとの reset は使えない)ので、準備の間に memory.peak が上がった時だけ、上がった後の peak − 準備の前の
   current を組みの山と読む(組みが足した量の上の端 — 見積もりは早めに断る側)。上がらなかった(前の山の方が高い)・どれかが読めない時は
   None(測れなかった — 次の組みは既定の値か、前の実測で見積もる)。memory.peak の無い kernel(5.19 より前 — 準備の前の peak が読めない)は、
   worker が組みの間に拍ごとに読んだ組みの置かれる層の回収できない使い sampled(env_store の sample-layers)の最大 − 起こす前の読みを
   組みの山と読む(上がらなかった・読みが無い時は None)。memory.peak の在る kernel は sampled を読まない。"
  (match #(current-before peak-before peak-after sampled)
    #((int) (int) (int) _) :if (> peak-after peak-before) (- peak-after current-before)
    #(_ None _ (LayerSample :base base :peak peak)) :if (> peak base) (- peak base)
    _ None))


;; --- 処理ステージ ---------------------------------------------------------------------------
;; どれも (request state) → 次の state か EnvFailure。

(defk stage-disk [request state]
  {:pre [(: request PrepareRequest) (: state PrepareState)] :post [(: % (| PrepareState EnvFailure))]}
  "空きが下限を切っていれば準備を始めない(途中の ENOSPC で壊れた root を作らないため)。置き場の disk の種類も読んで印へ渡す(#3676)。"
  (<- free int (DiskFree request.root))
  (<- volume (| VolumeKind None) (ReadVolume request.root))
  (if (< free request.min-free-bytes)
      (do (<- failure EnvFailure (env-failure EnvFailureKind.DISK-FULL
                                              (.format "空き {} byte が下限 {} byte を切る" free request.min-free-bytes)))
          failure)
      (replace state :volume volume)))


(defk stage-mirrors [request state]
  {:pre [(: request PrepareRequest) (: state PrepareState)] :post [(: % (| PrepareState EnvFailure))]}
  "宣言した repo ごとに mirror を用意して commit を揃える(clone / fetch できない repo と、worker が取れない commit はここで止める —
   URL そのものは断らない)。repo ごとの秒と揃え方(在った・取った)を区切りとして印へ渡す(取り済みの commit でも段が 14〜18 秒かかった
   訳を repo ごとに読むため)。"
  (var mirrors [])
  (var failure None)
  (var parts #())
  (for [repo request.env.repos]
    (when (is failure None)
      (<- started float (GetMonotonic))
      (<- ready (| MirrorReady EnvFailure) (EnsureMirror repo.url))
      (match ready
        (EnvFailure) (:= failure ready)
        (MirrorReady :path path)
        (do (<- fetched (| FetchState EnvFailure) (FetchCommit path repo.commit))
            (match fetched
              (EnvFailure) (:= failure fetched)
              FetchState.MISSING
              (do (<- missing EnvFailure
                      (env-failure EnvFailureKind.COMMIT-MISSING
                                   (.format "repo {} の commit {} が remote に無い(push していない?)" repo.name repo.commit)))
                  (:= failure missing))
              _ (do (<- ended float (GetMonotonic))
                    (.append mirrors (RepoMirror :name repo.name :mirror path))
                    (:= parts (+ parts #((StagePart :name repo.name :how (if (= fetched FetchState.PRESENT) MIRROR-PRESENT MIRROR-FETCHED)
                                                    :seconds (- ended started) :copied 0 :removed 0 :replaced 0))))))))))
  (if (is failure None) (replace state :mirrors (tuple mirrors) :parts parts) failure))


(defk stage-trees [request state]
  {:pre [(: request PrepareRequest) (: state PrepareState)] :post [(: % PrepareState)]}
  "repo ごとのツリーを root の下に兄弟で並べる(同じ repo を持つ完成済みの root が在れば、その木を hardlink で写して変わった path だけ新しく
   置く — 無ければ mirror から展開する)。repo ごとの頭で進みの印を触り直す(StageStarted を同じ名で)。repo ごとの秒と置き方(写し・展開)と file の数の内訳(写した・消した・置き直した)を区切りとして
   印へ渡し、この処理ステージが root に書いた file の数は新しく置いた数の合計(hardlink は書かない・#3677)。写し元を渡したのに展開した
   木はその理由を、写し元が無くて展開した木はそのことを記録に残す。"
  (val mirrors (dfor m state.mirrors m.name m.mirror))
  (var parts #())
  (for [repo request.env.repos]
    (<- (StageStarted "tree"))
    (<- source (| TreeSource None) (tree-source request repo))
    (<- started float (GetMonotonic))
    (<- placed TreePlaced (MaterializeTree (get mirrors repo.name) repo.commit (.format "{}/{}" request.root repo.name) source))
    (<- ended float (GetMonotonic))
    (cond
      (is source None)
      (<- (PrepareNote (.format "repo {} の木は写し元が無い(同じ repo を持つ完成済みの root を知らない)ので展開した" repo.name)))
      placed.reason
      (<- (PrepareNote (.format "repo {} の木を写し元 {} から写せず展開した: {}" repo.name source.dir placed.reason))))
    (:= parts (+ parts #((StagePart :name repo.name :how placed.how :seconds (- ended started)
                                    :copied placed.copied :removed placed.removed :replaced placed.replaced)))))
  (replace state :parts parts :written (sum (gfor p parts p.replaced))))


(defk stage-lock [request state]
  {:pre [(: request PrepareRequest) (: state PrepareState)] :post [(: % (| PrepareState EnvFailure))]}
  "展開した uv.lock が宣言の sha256 と同じかを確かめる(宣言の project の path の誤りを展開の直後に捕まえるため)。"
  (<- pdir str (project-dir request.env request.root))
  (<- found (| str None) (FileSha256 (.format "{}/uv.lock" pdir)))
  (if (= found request.env.project.lock-sha256)
      state
      (do (<- failure EnvFailure
              (env-failure EnvFailureKind.LOCK-MISMATCH
                           (.format "{}/uv.lock の sha256 が宣言と違う(宣言 {} ・展開 {})" pdir request.env.project.lock-sha256 found)))
          failure)))


(defk venv-source [request]
  {:pre [(: request PrepareRequest)] :post [(: % (| KnownRoot None))] :tags {:context "worker" :role "judgment"}}
  "venv を写す元の root を選ぶため: 同じ platform の完成済みの root のうち、宣言の依存のキー(dependency-key — project の repo の commit を
   除いた uv.lock・他の repo の commit・python・組・native)が新しい root と同じ物で、最も新しく完成した物(同じ時刻なら root の path の
   大きい方 — tree-source と同じ順)。無ければ None(venv は uv sync で作る)。"
  (<- wanted str (dependency-key request.env request.platform))
  (var best None)
  (for [k request.known]
    (when (and (!= k.root request.root) (= k.platform request.platform)
               (or (is best None) (> #(k.made-ms k.root) #(best.made-ms best.root))))
      (<- held str (dependency-key k.env request.platform))
      (when (= held wanted) (:= best k))))
  best)


(defk venv-source-path [source]
  {:pre [(: source KnownRoot)] :post [(: % str)] :tags {:context "worker" :role "judgment"}}
  "写し元の完成済みの root の venv の path を選ぶため: root の直下の venv(root-venv)に pyvenv.cfg が在ればそれ、無ければ venv を木の外へ
   移す前の形の root の、project の木の中の venv(tree-venv — 次の掃除で消えるまで写し元に残る)。"
  (<- held (| str None) (FileSha256 (.format "{}/pyvenv.cfg" (! (root-venv source.root)))))
  (if (is-not held None)
      (! (root-venv source.root))
      (! (tree-venv source.env source.root))))


(defk shared-venv-name [request]
  {:pre [(: request PrepareRequest)] :post [(: % (| str None))]}
  "root の venv が使う共有の venv の名を決めるため: 依存のキー(dependency-key)と、新しい木の project の pyproject.toml の sha256 の頭 16 桁
   (依存のキーは uv.lock と他の repo の commit で venv の中身を決めるが、project 自身の pyproject.toml — editable で入る project の入口の
   script など — は lock に出ない所が在る)。pyproject.toml を読めなければ None(共有の venv を使わない)。"
  (<- wanted str (dependency-key request.env request.platform))
  (<- pdir str (project-dir request.env request.root))
  (<- own (| str None) (FileSha256 (.format "{}/pyproject.toml" pdir)))
  (if (is own None) None (.format "{}-{}" wanted (cut own 0 16))))


(defk stage-venv [request state]
  {:pre [(: request PrepareRequest) (: state PrepareState)] :post [(: % PrepareState)]}
  "依存のキーと project の pyproject.toml の同じ共有の venv(shared-venv-name)が在れば、root の venv をそれを使う薄い venv として置く
   (共有の venv の file に hardlink を張らない・native・依存・wheel の処理ステージを走らせない)。無ければ、同じ依存のキーの完成済みの
   root(共有の venv を使う前の形の root — 次の掃除で消えるまで残る)の venv を写して使い回す — 写した venv も sync した venv も share の
   処理ステージが共有の venv にする。依存のキーは uv.lock と他の repo の commit で venv の中身を決めるが、project 自身の pyproject.toml は
   lock に出ない所が在るので、写し元と新しい木の pyproject.toml の中身が同じ時だけ写す。写し元が無い・pyproject.toml が違う・写せない時は
   記録を 1 行残して uv sync の道へ戻る(写しは最適化 — 準備を止めない)。書いた file の数は薄い venv に置いた数か、書き換えて置いた数。"
  (<- name (| str None) (shared-venv-name request))
  (when (is-not name None)
    (<- used (| VenvShared VenvRefused None) (UseSharedVenv name (! (root-venv request.root)) request.root))
    (match used
      (VenvShared :shared shared :written written)
      (do (<- (PrepareNote (.format "venv は共有の venv {} を使う(薄い venv に置いた物 {})" shared written)))
          (return (replace state :venv-from shared :venv-shared shared :written written)))
      (VenvRefused :reason reason)
      (do (<- (PrepareNote (.format "共有の venv {} を使えず venv を作る: {}" name reason))))
      _ None))
  (<- source (| KnownRoot None) (venv-source request))
  (when (is source None)
    (return state))
  (<- pdir str (project-dir request.env request.root))
  (<- from-dir str (project-dir source.env source.root))
  (<- own (| str None) (FileSha256 (.format "{}/pyproject.toml" pdir)))
  (<- theirs (| str None) (FileSha256 (.format "{}/pyproject.toml" from-dir)))
  (when (or (is own None) (!= own theirs))
    (<- (PrepareNote (.format "venv を root {} から写さない: project の pyproject.toml が違う(写し元 {}・新しい木 {})" source.root theirs own)))
    (return state))
  (<- from-venv str (venv-source-path source))
  (<- copied (| VenvCopied VenvRefused)
      (CopyVenv from-venv (! (root-venv request.root)) source.root request.root))
  (match copied
    (VenvRefused :reason reason)
    (do (<- (PrepareNote (.format "venv を root {} から写せず uv sync で作る: {}" source.root reason)))
        state)
    (VenvCopied :linked linked :rewritten rewritten :symlinks symlinks)
    (do (<- (PrepareNote (.format "venv を同じ依存のキーの root {} から写した(hardlink {}・書き換え {}・symlink {})"
                                  source.root linked rewritten symlinks)))
        (replace state :venv-from source.root :written rewritten))))


(defk built-count [counted origin]
  {:pre [(: counted (| int None)) (: origin WheelOrigin)] :post [(: % (| int None))] :tags {:context "worker" :role "judgment"}}
  "組んだ native の wheel の数に、wheel 1 つの用意の観測(origin)を足すため。口の報告の無い wheel が 1 つでも在れば数えられない(None —
   0 で埋めない・#3860)。"
  (match origin
    WheelOrigin.UNREPORTED None
    WheelOrigin.BUILT (if (is counted None) None (+ counted 1))
    WheelOrigin.STORED counted))


(defk stage-native [request state]
  {:pre [(: request PrepareRequest) (: state PrepareState)] :post [(: % (| PrepareState EnvFailure))]}
  "native の package を、build の口(Rust の部品を組む・引く入口の 1 つ)を通した wheel で用意する — 口が source の中身の鍵で引くので、
   source が同じなら build し直さない(自前の鍵は持たない・#3860)。入れる wheel は uv build が root の下の --out-dir に出した file
   (wheel-out-dir — どの版の口でも出る)。venv を写した準備(venv-from)は wheel が venv に入っているので用意しない。"
  (when (is-not state.venv-from None)
    (return state))
  (var wheels [])
  (var built 0)
  (var failure None)
  (for [wheel request.env.project.native]
    (when (is failure None)
      (<- ready (| WheelReady EnvFailure)
          (EnsureNativeWheel wheel.package (.format "{}/{}/{}" request.root wheel.repo (get wheel.paths 0))
                             (wheel-out-dir request.root wheel.package)))
      (match ready
        (EnvFailure) (:= failure ready)
        (WheelReady :path path :origin origin) (do (.append wheels path)
                                                   (<- counted (| int None) (built-count built origin))
                                                   (:= built counted)))))
  (if (is failure None) (replace state :wheels (tuple wheels) :built built) failure))


(defk stage-sync [request state]
  {:pre [(: request PrepareRequest) (: state PrepareState)] :post [(: % (| PrepareState EnvFailure))]}
  "依存を lock どおりに入れる(native は wheel で後から入れるので除く)。依存を入れるのはここだけ(子の起動は --no-sync)。venv を写した
   準備(venv-from)は依存が入っているので入れない。"
  (when (is-not state.venv-from None)
    (return state))
  (<- pdir str (project-dir request.env request.root))
  (val project request.env.project)
  (<- report (| SyncReport EnvFailure)
      (SyncProject pdir (! (root-venv request.root)) project.python project.groups (tuple (gfor w project.native w.package))))
  (match report
    (EnvFailure) report
    (SyncReport :downloaded n) (replace state :downloaded n)))


(defk stage-wheels [request state]
  {:pre [(: request PrepareRequest) (: state PrepareState)] :post [(: % (| PrepareState EnvFailure))]}
  "native の wheel を venv へ入れる。"
  (<- pdir str (project-dir request.env request.root))
  (if (not state.wheels)
      state
      (do (<- done (InstallWheels pdir (! (root-venv request.root)) state.wheels))
          (if (isinstance done EnvFailure) done state))))


(defk stage-share [request state]
  {:pre [(: request PrepareRequest) (: state PrepareState)] :post [(: % (| PrepareState EnvFailure))]}
  "uv sync か写しで作った root だけの venv を、依存のキーと project の pyproject.toml の同じ root が使い回す共有の venv にし、root の
   venv をそれを使う薄い venv に置き換える(次の同じ名の root は venv の file を張らずに薄い venv だけを置く — stage-venv)。共有の venv を
   使っている準備(venv-shared)・pyproject.toml を読めない準備は何もしない。共有にできない時は記録を 1 行残して root だけの venv のまま
   続ける(共有は最適化 — 準備を止めない)。venv を移した後の失敗は一時の失敗(root の venv が無い)。書いた file の数は薄い venv に
   置いた数。"
  (when (is-not state.venv-shared None)
    (return state))
  (<- name (| str None) (shared-venv-name request))
  (when (is name None)
    (return state))
  (<- shared (| VenvShared VenvRefused EnvFailure) (ShareVenv name (! (root-venv request.root)) request.root))
  (match shared
    (EnvFailure) shared
    (VenvRefused :reason reason)
    (do (<- (PrepareNote (.format "venv を共有の venv {} にせず root だけの venv として使う: {}" name reason)))
        state)
    (VenvShared :shared path :written written :published published)
    (do (<- (PrepareNote (.format "venv を共有の venv {} に{}(薄い venv に置いた物 {})" path
                                  (if published "した" "せず、同じ名の在る共有の venv を使う") written)))
        (replace state :venv-shared path :written written))))


(defk stage-roots [request state]
  {:pre [(: request PrepareRequest) (: state PrepareState)] :post [(: % PrepareState)]}
  "import の根を venv の .pth に宣言の順で並べる(子に PYTHONPATH を置かずに根を解くため)。書く file は .pth の 1 つ(#3676)。"
  (<- roots tuple (absolute-roots request.env request.root))
  (<- (WriteImportRoots (! (root-venv request.root)) roots))
  (replace state :written 1))


(val BYTECODE-STAGE "bytecode")   ; bytecode の処理ステージの名(計器・マーカー・進みの印)


(defk bytecode-trees [request state editable]
  {:pre [(: request PrepareRequest) (: state PrepareState) (: editable tuple)] :post [(: % tuple)]}
  "焼く根を持つ repo ごとの焼く木(BytecodeTree の列・宣言の repo の順)を作るため — 焼く根 = 宣言の import の根と venv に editable で
   入る dir(bytecode-roots)・宣言の根を持つかで木の問題の扱いが分かれる(bytecode-outcome)。写し元の木(inherit-trees)が在れば
   木ごとに添える(ADR-DOE-BUILD-002 R3c)。"
  (<- inherits dict (inherit-trees request))
  (<- sames frozenset (if inherits (inherit-same-commits request) (frozenset)))
  (var trees #())
  (for [repo request.env.repos]
    (<- roots tuple (bytecode-roots request.env editable repo.name))
    (when roots
      (<- declared tuple (repo-roots request.env repo.name))
      (:= trees (+ trees #((BytecodeTree :tree (.format "{}/{}" request.root repo.name) :roots roots :declared (bool declared)
                                         :inherit (.get inherits repo.name)
                                         :inherit-same (and (in repo.name inherits) (in repo.name sames))))))))
  trees)


(defk inherit-same-commits [request]
  {:pre [(: request PrepareRequest)] :post [(: % frozenset)] :tags {:context "worker" :role "judgment"}}
  "写し元の木(inherit-trees)を持つ repo のうち、写し元の root の宣言の同じ repo と commit が同じ物の名を求めるため。同じ repo の同じ
   commit の木は中身が commit で決まる(tree-source の註)ので、焼く道具は file の同じさを読まずに全部の source を写し元と同じ中身と
   扱える — 読み専用の mount で置いた木は root ごとに device(st_dev)が違い、同じ inode に見えない(前は依存の repo の木の全部が
   変わった物と読まれ、業務の木の全部が照らしへ落ちた — 2026-11-24)。写し元の root が決まらない repo・commit の違う repo は入れない
   (今までどおり file の同じさで見分ける)。"
  (var same (frozenset))
  (for [repo request.env.repos]
    (<- found (| tuple None) (source-root request repo))
    (when (and (is-not found None) repo.commit (= (. (get found 1) commit) repo.commit))
      (:= same (| same (frozenset #(repo.name))))))
  same)


(defk bytecode-outcome [trees report state]
  {:pre [(: trees tuple) (: report (| BytecodeReport EnvFailure)) (: state PrepareState)] :post [(: % (| PrepareState EnvFailure))]}
  "1 回の焼きの答えを次の state か EnvFailure にするため: 宣言の根を持つ木の問題は env の失敗(展開の失敗を捕まえるため)、editable で
   入るだけの木の問題は PrepareNote に記録して続ける(その bytecode は最適化 — 子は import の時に compile する)。焼く道具そのものが答えを
   返さなかった時(EnvFailure)も、宣言の根を持つ木が在れば env の失敗、editable で入るだけの木しか無ければ記録して続ける。"
  (val declared (frozenset (gfor t trees :if t.declared t.tree)))
  (match report
    (EnvFailure)
      (if declared
          report
          (do (<- (PrepareNote (.format "editable で入るだけの repo の木 {} の bytecode を焼けない(import の時に作られる): {}"
                                        (.join " " (gfor t trees t.tree)) report.detail)))
              state))
    (BytecodeReport :interpreter used :counts counts :problems problems)
      (do (val fatal (tuple (gfor p problems :if (in p.tree declared) p)))
          (if fatal
              (do (<- failure EnvFailure
                      (env-failure EnvFailureKind.ENV-INCOMPATIBLE
                                   (.format "root の interpreter で bytecode を作れない: {}"
                                            (.join "; " (gfor p fatal (.format "{}: {}" p.tree p.detail))))))
                  failure)
              (do (for [p problems]
                    (<- (PrepareNote (.format "editable で入るだけの repo の木 {} の bytecode を焼けない(import の時に作られる): {}"
                                              p.tree p.detail))))
                  ;; 焼きの秒を並列数と並べて準備の記録の 1 行に残す(小さい node で並列数が memory で 1 本に絞られ、2333 本の焼きが
                  ;; 段の上限に近い 1639 秒かかった回の並列数が読めなかった — 2026-11-07)。bake-line は defk なので値を束ねてから
                  ;; 渡す(Program のまま渡すと log に `Call(<function bake_line …>)` が出て数が読めない — 2026-11-15 の本番の準備の log)。
                  (<- line str (bake-line counts))
                  (<- (PrepareNote line))
                  ;; 書いた file の数 = 焼いて置いた .pyc(rebuilt)と保存先の code から置いた .pyc(stored)(#3676・#3858 — どちらも
                  ;; 保存先の中身の同じ file への hardlink で置き、置けない時だけ中身を書く)。焼かずに残した
                  ;; .pyc(reused)は置いていないので足さない(#3675)。
                  (replace state :interpreter used :bytecode counts :written (+ counts.rebuilt counts.stored)))))))


(defk stage-bytecode [request state]
  {:pre [(: request PrepareRequest) (: state PrepareState)] :post [(: % (| PrepareState EnvFailure))]}
  "焼く根(宣言の import の根と、venv に editable で入る dir)を持つ repo の木の全部を、root の venv の interpreter で 1 回の焼きで作る
   (worker の Hy で作ると macro の展開が違い得るため)。木ごとに起こすと、木 1 つの終わりを待つ間ほかの core が遊ぶ — 焼く道具が全部の木の
   焼く物を 1 つの pool に大きい順に渡す。焼く範囲の入口(bytecode-entries)は全部の木に共通で、import を木をまたいで辿った閉包だけを
   焼く(業務の repo の module が import する依存の repo の module も入る — 入口が無ければ全部の木の根の下を全部焼く: repo の根を指す
   editable — flat layout の package — は tests や docs も焼くが、中身の同じ source は保存先から書く)。木の問題の扱いは
   bytecode-outcome。1 回の焼きの前と後に進みの印を触り直す(StageStarted を同じ名で — 印の中身は変えず時刻だけ進む)。.pyc は source の
   中身で引く保存先から書き、焼くのは中身の変わった file と macro の出所の変わった使う側だけ(#3858 — 前は前の root から引き継ぎ、
   引き継ぎ元の無い root と macro の file が変わった版は全部を焼き直した・負荷の高い時に 267.9 秒 — #3515)。保存先の上で、依存のキーの
   同じ root から写した木は、変わらない source の .pyc と閉包の表を写し元の木から引き継ぐ(inherit-trees・ADR-DOE-BUILD-002 R3c — 仕事は
   写し元からの差の大きさ)。
   焼く前に venv の Hy の compiler の版を読む(完成マーカーに残す — #3706)。"
  (<- pdir str (project-dir request.env request.root))
  (<- venv str (root-venv request.root))
  (<- editable tuple (ReadEditableRoots venv request.root))
  (<- hy-version (| str None) (ReadHyVersion venv))
  (val with-hy (replace state :hy-version hy-version))
  (<- trees tuple (bytecode-trees request with-hy editable))
  ;; .pyc と焼きの記録は木の外の root の置き場へ(ADR-DOE-BUILD-002 R3d — 木を読み専用で置ける・木の中へ hardlink を張らない)。写し元の
  ;; 木は inherit-trees が選んだ 1 つの root の木(<root>/<repo の dir>)なので、その root の置き場も同じ名で引ける。
  (val pycache (posixpath.join request.root ROOT-PYCACHE))
  (val inherited (next (gfor t trees :if (is-not t.inherit None) t.inherit) None))
  (val inherit-pycache (if (is inherited None) None (posixpath.join (posixpath.dirname inherited) ROOT-PYCACHE)))
  (if (not trees)
      with-hy
      (do (<- (StageStarted BYTECODE-STAGE))
          (<- report (| BytecodeReport EnvFailure)
              (CompileTrees pdir venv trees request.env.bytecode-entries request.compile-jobs pycache :inherit-pycache inherit-pycache))
          (<- (StageStarted BYTECODE-STAGE))
          (<- outcome (| PrepareState EnvFailure) (bytecode-outcome trees report with-hy))
          (match outcome
            (PrepareState) (replace outcome :pycache-prefix pycache)
            _ outcome))))


(defk stage-probe [request state]
  {:pre [(: request PrepareRequest) (: state PrepareState)] :post [(: % (| PrepareState EnvFailure))]}
  "子と同じ起こし方で root を読み、子の約束の版と根の名前の影を確かめる(cloudpickle の参照が送り手と同じ source に解けるため)。"
  (<- pdir str (project-dir request.env request.root))
  (<- roots tuple (absolute-roots request.env request.root))
  (<- report (| ProbeReport EnvFailure) (ProbeImports pdir (! (root-venv request.root)) roots))
  (match report
    (EnvFailure) report
    ;; 欄の名に - を含むので、型だけで受けて欄は属性で読む(match のキーワードの型は - の欄へ写らない)。
    (ProbeReport)
    (cond
      (not-in report.child-protocol SUPPORTED-CHILD-PROTOCOLS)
      (do (<- failure EnvFailure
              (env-failure EnvFailureKind.ENV-INCOMPATIBLE
                           (.format "root の子の入口の約束の版 {} を worker が扱えない(扱える版 = {})"
                                    report.child-protocol (sorted SUPPORTED-CHILD-PROTOCOLS))))
          failure)
      report.misplaced
      (do (<- failure EnvFailure
              (env-failure EnvFailureKind.ENV-INCOMPATIBLE
                           (.format "import の根の名が根の外に解ける(名前の影): {}" (.join " " report.misplaced))))
          failure)
      ;; 子の入口の置き場は完成の印に書き、worker が root へ送る名をそこから選ぶ— どの置き場にも入口の無い
      ;; root は、子を起こせない root として断る。
      (is report.entry-place None)
      (do (<- failure EnvFailure
              (env-failure EnvFailureKind.ENV-INCOMPATIBLE
                           (.format "root に子の入口 job_entry が無い(置き場 = {})" (.join " " CHILD-ENTRY-PLACES))))
          failure)
      True (replace state :entry-place report.entry-place))))


(defrecord Stage
  "処理ステージ 1 つ: 計器とマーカーに載せる名と、(request state) → 次の state か EnvFailure の defk。"
  (#^ str name)
  (#^ Callable run))


(val STAGES #((Stage :name "disk" :run stage-disk) (Stage :name "mirror" :run stage-mirrors)
               (Stage :name "tree" :run stage-trees) (Stage :name "lock" :run stage-lock)
               (Stage :name "venv" :run stage-venv)
               (Stage :name "native" :run stage-native) (Stage :name "sync" :run stage-sync)
               (Stage :name "wheels" :run stage-wheels) (Stage :name "share" :run stage-share)
               (Stage :name "roots" :run stage-roots)
               (Stage :name BYTECODE-STAGE :run stage-bytecode) (Stage :name "probe" :run stage-probe)))


;; --- Program -----------------------------------------------------------------------------

(defk prepare-env [request]
  {:pre [(: request PrepareRequest)] :post [(: % (| EnvReady EnvFailure))]}
  "宣言から root 1 つを準備する。どの処理ステージの失敗も値で返し、完成マーカーは全部が通った時にだけ最後に置く。処理ステージごとの秒・
   書いた file の数・区切りの秒と、起こしてから最初の処理ステージまでの秒を印に載せ、同じ値を計時の 1 行で記録する(#3676 — 失敗した
   準備も、通った処理ステージまでの 1 行を出す)。"
  (<- first-at datetime (GetTime))
  ;; 組みの山の memory の前の読み(#3748 — 後の読みと build-memory-of で山を求めて印へ)。
  (<- current-before (| int None) (ReadCgroupMemory "memory.current"))
  (<- peak-before (| int None) (ReadCgroupMemory "memory.peak"))
  (val startup (if (is request.launched-ms None)
                   None
                   (/ (- (* 1000 (.timestamp first-at)) request.launched-ms) 1000.0)))
  (var outcome (PrepareState))
  (var done #())
  (var volume None)
  (for [stage STAGES]
    (when (isinstance outcome PrepareState)
      (<- (StageStarted stage.name))
      (<- started float (GetMonotonic))
      (<- after (| PrepareState EnvFailure) (stage.run request outcome))
      (<- ended float (GetMonotonic))
      (:= outcome (match after
                    (EnvFailure) after
                    _ (do (val timed (StageTime :name stage.name :seconds (- ended started) :files after.written :parts after.parts))
                          (replace after :stages (+ after.stages #(timed)) :written None :parts #()))))
      (match outcome
        (PrepareState :stages stages :volume v) (do (:= done stages) (:= volume v))
        _ None)))
  (<- line str (timing-line done volume startup))
  (<- (PrepareNote line))
  (<- peak-after (| int None) (ReadCgroupMemory "memory.peak"))
  ;; memory.peak の無い kernel の組みの山の元(worker が組みの間に読んだ層の読み — 渡されなければ読まない)。
  (var sampled None)
  (when (is-not request.memory-file None)
    (<- read (| LayerSample None) (ReadLayerSample request.memory-file))
    (:= sampled read))
  (<- build-memory (| int None) (build-memory-of current-before peak-before peak-after sampled))
  (match outcome
    (EnvFailure) outcome
    _ (do (<- (WriteEnvMarker request.root
                              (EnvMarker :env request.env :key request.key :platform request.platform
                                         :stages outcome.stages :downloaded outcome.downloaded :built outcome.built
                                         :interpreter outcome.interpreter :child-protocol CHILD-PROTOCOL
                                         :bytecode outcome.bytecode :volume outcome.volume :startup-seconds startup
                                         :hy-version outcome.hy-version :build-memory-bytes build-memory
                                         :entry-place outcome.entry-place :pycache-prefix outcome.pycache-prefix)))
          (EnvReady :env request.env :key request.key :root request.root :stages outcome.stages
                    :downloaded outcome.downloaded :built outcome.built :interpreter outcome.interpreter))))
