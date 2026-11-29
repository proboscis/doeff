;; 実行環境の宣言(runtime_env_model)と準備の Program(env_prepare の prepare-env)の検 — 速い模擬(env_world の模擬の世界・仮想の時計)。
;;
;; 準備の段で確かめられる筋書き(設計 worker-runtime-env.md 節 5):
;;   2 送り手の repo の commit だけ変える → 新しい root・sync は増えるが download は 0
;;   3 lock を変える → 新しいキー・download が増える
;;   4 同じ lock・別の project の commit → 新しい root・download 0・native の build 0
;;   5 native の source を変える → build が 1 回だけ増え、次の root は wheel を使い回す
;;   7 repo を 3 つ → 3 つのツリーが兄弟に並び、import の根の順が宣言どおり・bytecode は 3 つの木を焼きの子 process 1 回で焼き、
;;     その前と後に進みの印を触る
;; 反例: キーから import の根を外すと根だけ違う宣言が同じ root になる・根と同じ最上位の名の第三者の package・失敗の組(節 3.6)・
;; bytecode の引き継ぎ元を dir の名の順で選ぶと、同じ commit の root が在っても古い commit の root から引き継ぐ(#3515 の B)。
;; 筋書き 1・2 の実行と 6(同時の準備)は worker と子の起動の検(E10 の便 2)で確かめる。
(require doeff-hy.macros [deftest defk defhandler <- val var])
(val MODULE-TAGS {:context "doeff-cluster-test" :role "test"})
(import dataclasses [replace])
(import hashlib)
(import json)
(import pytest)
(import pathlib [Path])
(import doeff [Program with-handlers])
(import doeff_core_effects [os-file-handler])
(import doeff_cluster._worker.protocol.env_translation [editable-dirs hy-dist-version SHARED-SCRIPT-HEAD])
(import posixpath)
(import doeff_core_effects [ReadMemoryFiles MemoryFiles])
(import doeff_core_effects [ListDirectory WriteText ReadText RemoveTree MakeDirectory FileFailed AcquireLock ReleaseLock LockHeld])
(import doeff_core_effects [state])
(import doeff_core_effects [Spawn Task Gather])
(import doeff_time [SimClock sim-time-handler GetMonotonic Delay])
(import doeff_cluster [RepoCheckout NativeWheel PythonProject EnvVar RuntimeEnv RuntimeEnvInvalid InvalidKind]
        doeff_cluster._shared.intent.runtime_env_model [ToolRequirement EnvFailure EnvFailureKind])
(import doeff_cluster [env-key dependency-key runtime-env-of-json] doeff_cluster._shared.core.runtime_env_rules [runtime-env->json]
        doeff_cluster._shared.core.runtime_env_rules [repo-source-material key-material])
(import doeff_cluster._worker.core.env_upkeep [PrepareLimits prepare-overdue LayerSample layer-sample->json])
(import doeff_cluster._worker.core.env_prepare [prepare-env build-memory-of] doeff_cluster [StageStarted MaterializeTree]
                                                                             doeff_cluster._worker.intent.env_prepare_model [PrepareRequest KnownRoot EnvReady ROOTS-PTH SHARED-VENV-PTH SHARED-HOOKS-PTH] doeff_cluster [ENV-MARKER])
(import doeff_cluster._sim.env_world [env-world EnvWorld EnvWorldLog WorldRemote WorldCommit WorldFile read-world-log world-files
                                set-uv-failure set-unreachable UvFailure UvFault BAKE-COMPILE-SECONDS BAKE-JOBS
                                BAKE-CLOSURE-SECONDS BAKE-SCAN-SECONDS])

(setv PLATFORM "linux-x86_64")
(import tests.env_fixtures [LOCK HY-2-LOCK APP-URL LIB-URL sha-of lock-sha app-commit lib-commit env-of base-world])


(defk prepare [env known]
  {:pre [(: env RuntimeEnv) (: known tuple)] :post [(: % (| EnvReady EnvFailure))]}
  "worker と同じ置き場(state/roots/<キー>)に root を準備する。"
  (<- key str (env-key env PLATFORM))
  (<- result (| EnvReady EnvFailure)
      (prepare-env (PrepareRequest :env env :key key :platform PLATFORM :root (.format "/state/roots/{}" key)
                                   :compile-jobs None :known known :min-free-bytes 1024)))
  result)


(defk marker-field [ready name]
  {:pre [(: ready EnvReady) (: name str)] :post [(: % (| str None))]}
  "完成した root の印の最上位の欄 name を読むため(worker の known-roots と同じく、次の準備の known へ印の値を渡す)。"
  (<- files tuple (world-files ready.root))
  (val marker (json.loads (next (gfor f files :if (= f.path (.format "{}/{}" ready.root ENV-MARKER)) f.text))))
  (get marker name))


(defk marker-hy-version [ready]
  {:pre [(: ready EnvReady)] :post [(: % (| str None))]}
  "完成した root の印に書いた Hy の compiler の版を読むため(#3706)。"
  (<- version (| str None) (marker-field ready "hyVersion"))
  version)


(defk known-of [#* ready]
  {:pre [(: ready tuple)] :post [(: % tuple)]}
  "完成した root の列 → 次の準備の known(どれも完成した root(EnvReady)であることを確かめてから読む・完成の時刻は列の順・platform と
   Hy の版は印から読む)。"
  (for [r ready]
    (assert (isinstance r EnvReady) r))
  (var known #())
  (for [#(made r) (enumerate ready)]
    (<- hy-version (| str None) (marker-hy-version r))
    (<- platform (| str None) (marker-field r "platform"))
    (:= known (+ known #((KnownRoot :env r.env :root r.root :platform platform :made-ms made :hy-version hy-version)))))
  known)


(defk tree-parts [ready]
  {:pre [(: ready EnvReady)] :post [(: % dict)]}
  "完成した root の印の木の処理ステージの repo ごとの区切り(置き方と file の数の内訳)を、repo の名 → 区切りの dict で読むため。"
  (<- files tuple (world-files ready.root))
  (val marker (json.loads (next (gfor f files :if (= f.path (.format "{}/{}" ready.root ENV-MARKER)) f.text))))
  (val tree (next (gfor s (get marker "stages") :if (= (get s "name") "tree") s)))
  (dfor p (get tree "parts") (get p "name") p))


;; --- 宣言の型・キー ------------------------------------------------------------------------

(deftest test-the-declaration-refuses-mistakes-before-sending
  ;; 宣言の誤りは送る前に RuntimeEnvInvalid(種類つき)で断る。
  (val sha (* "a" 40))
  (val lock (* "b" 64))
  (val project (PythonProject :repo "app" :path "." :lock-sha256 lock :python "3.14"))
  (val repo (RepoCheckout :name "app" :url APP-URL :commit sha))
  (for [#(kind make)
        [#(InvalidKind.BAD-COMMIT (fn [] (RepoCheckout :name "app" :url APP-URL :commit "main")))
         #(InvalidKind.INVALID-NAME (fn [] (RepoCheckout :name "App" :url APP-URL :commit sha)))
         #(InvalidKind.DUPLICATE-REPO (fn [] (RuntimeEnv :repos #(repo repo) :project project :import-roots #("app/."))))
         #(InvalidKind.UNKNOWN-REPO (fn [] (RuntimeEnv :repos #(repo) :project (replace project :repo "lib")
                                                       :import-roots #("app/."))))
         #(InvalidKind.UNKNOWN-REPO (fn [] (RuntimeEnv :repos #(repo) :project project :import-roots #("lib/."))))
         #(InvalidKind.BAD-PATH (fn [] (RuntimeEnv :repos #(repo) :project project :import-roots #("app/../x"))))
         #(InvalidKind.BAD-PATH (fn [] (PythonProject :repo "app" :path "/abs" :lock-sha256 lock :python "3.14")))
         #(InvalidKind.BAD-SHA256 (fn [] (PythonProject :repo "app" :path "." :lock-sha256 "x" :python "3.14")))
         #(InvalidKind.RESERVED-ENV-VAR (fn [] (EnvVar :name "PYTHONPATH" :value "/x")))
         #(InvalidKind.RESERVED-ENV-VAR (fn [] (EnvVar :name "DOEFF_RUNTIME_ENV" :value "{}")))
         #(InvalidKind.EMPTY (fn [] (RuntimeEnv :repos #() :project project :import-roots #("app/."))))]]
    (with [caught (pytest.raises RuntimeEnvInvalid)] (make))
    (assert (= caught.value.kind kind) (.format "{} のはずが {}" kind caught.value.kind))))


(deftest test-the-key-covers-what-changes-the-root-and-nothing-else
  ;; キーは root の中身を決める物(repo・project・import の根・形の版)と platform だけで決まる。
  (<- base RuntimeEnv (env-of "app-1" "lib-1" LOCK))
  (<- k-base str (env-key base PLATFORM))
  (<- k-roots str (env-key (replace base :import-roots #("app/vendor" "app/.")) PLATFORM))
  (<- k-vars str (env-key (replace base :env-vars #((EnvVar :name "MODE" :value "x"))
                                        :tools #((ToolRequirement :name "cli"))) PLATFORM))
  (<- k-platform str (env-key base "linux-aarch64"))
  (assert (!= k-base k-roots) "import の根の順だけ違う宣言は別の root")
  (assert (= k-base k-vars) "環境変数と道具は file を変えないのでキーに入らない")
  (assert (!= k-base k-platform))
  ;; 反例: キーの材料から import の根を外した作り方では、根だけ違う 2 つの宣言が同じキー(= 古い root で走る)になる。
  (<- m-base dict (key-material base PLATFORM))
  (<- m-roots dict (key-material (replace base :import-roots #("app/vendor" "app/.")) PLATFORM))
  (del (get m-base "importRoots") (get m-roots "importRoots"))
  (assert (= (json.dumps m-base :sort-keys True) (json.dumps m-roots :sort-keys True))))


(deftest test-the-declaration-round-trips-through-json
  ;; 通信の本文と子の環境変数に載せる JSON は宣言へ戻る(環境変数と道具も運ぶ)。
  (<- base RuntimeEnv (env-of "app-1" "lib-1" LOCK))
  (val env (replace base :env-vars #((EnvVar :name "MODE" :value "x")) :tools #((ToolRequirement :name "cli" :version ">=2"))))
  (<- encoded dict (runtime-env->json env))
  (<- decoded RuntimeEnv (runtime-env-of-json (json.loads (json.dumps encoded))))
  (assert (= decoded env))
  (with [caught (pytest.raises RuntimeEnvInvalid)]
    (<- _ (runtime-env-of-json {"repos" []})))
  (assert (= caught.value.kind InvalidKind.BAD-JSON)))


;; --- 準備の筋書き --------------------------------------------------------------------------
;; 筋書きは 1 つの handler の組(仮想の時計 + env-world)の下で走る defk に書き、確かめも中に置く(fake の状態はその組の間だけ)。

(defk run-in-world [world scenario]
  {:pre [(: world EnvWorld) (: scenario Program)] :post [(: % bool)]}
  "筋書き(引数なしの defk の呼び出し = Program)を仮想の時計と env-world の下で走らせる。"
  (<- handlers list (env-world world))
  (<- ok bool ((state) ((sim-time-handler :clock (SimClock)) (with-handlers handlers scenario))))
  ok)


(defk files-under [root]
  {:pre [(: root str)] :post [(: % dict)]}
  "root の下の模擬の file の path → 中身。"
  (<- files tuple (world-files root))
  (dfor f files f.path f.text))


(defk cold-scenario []
  {:pre [] :post [(: % bool)]}
  "冷たい準備: repo が兄弟に並び、依存を取りに行き、native を build し、根の .pth と完成マーカーを置く。"
  (<- env RuntimeEnv (env-of "app-1" "lib-1" LOCK))
  (<- started float (GetMonotonic))
  (<- ready (prepare env #()))
  (<- ended float (GetMonotonic))
  (assert (isinstance ready EnvReady) ready)
  (assert (= #(ready.downloaded ready.built) #(3 1)))
  (assert (>= (- ended started) 120.0) "冷たい sync と build でそれぞれ 60 秒(仮想の時間)")
  ;; bytecode を作った interpreter は root の venv の物(マーカーで読める)— root の venv は依存のキーの共有の venv を使う薄い venv で、
  ;; bin は共有の venv の bin への symlink なので、実の path は共有の venv の python。
  (assert (.startswith ready.interpreter "/state/venvs/") ready.interpreter)
  (assert (.endswith ready.interpreter "/bin/python") ready.interpreter)
  (<- files dict (files-under ready.root))
  (assert (in (.format "{}/app/uv.lock" ready.root) files))
  (assert (in (.format "{}/lib/native/core/lib.rs" ready.root) files))
  (assert (= (get files (.format "{}/.venv/lib/python3.14/site-packages/{}" ready.root ROOTS-PTH)) (.format "{0}/app\n{0}/app/vendor\n" ready.root)))
  (val marker (json.loads (get files (.format "{}/{}" ready.root ENV-MARKER))))
  (assert (= (get marker "key") ready.key))
  (assert (= (get marker "interpreter") ready.interpreter))
  (assert (= (lfor s (get marker "stages") (get s "name"))
             ["disk" "mirror" "tree" "lock" "venv" "native" "sync" "wheels" "share" "roots" "bytecode" "probe"]))
  True)


(deftest test-a-cold-root-is-prepared-and-marked
  (<- world EnvWorld (base-world))
  (<- ok bool (run-in-world world (cold-scenario)))
  (assert ok))


;; 組みの山の memory(#3748): 準備の Program は前後で cgroup の memory.current と memory.peak を読み、準備の間に peak が上がった時だけ
;; 「後の peak − 前の current」を印の buildMemoryBytes に書く(worker が次の先の組みの前に memory の見積もりとして読む)。読めない台は null。
(val BUILD-MEMORY (* 300 1024 1024))


(defk marked-build-memory []
  {:pre [] :post [(: % (| int None))]}
  "冷たい準備を 1 回して、印の buildMemoryBytes を返すため。"
  (<- env RuntimeEnv (env-of "app-1" "lib-1" LOCK))
  (<- ready (prepare env #()))
  (assert (isinstance ready EnvReady) ready)
  (<- files dict (files-under ready.root))
  (val marker (json.loads (get files (.format "{}/{}" ready.root ENV-MARKER))))
  (get marker "buildMemoryBytes"))


(defk run-for-value [world scenario]
  {:pre [(: world EnvWorld) (: scenario Program)] :post [(: % (| int None))]}
  "答えを返す筋書きを仮想の時計と env-world の下で走らせる。"
  (<- handlers list (env-world world))
  (<- value (| int None) ((state) ((sim-time-handler :clock (SimClock)) (with-handlers handlers scenario))))
  value)


(deftest test-the-ready-marker-carries-the-build-memory-peak
  ;; sync の間に container の memory.peak が「今 + 300 MiB」へ上がる台: 印の buildMemoryBytes = 300 MiB。memory の file の無い台は null。
  ;; 反例 = 山を印へ書かない形(欄が null)は 1 本目が赤。
  (<- base EnvWorld (base-world))
  (<- measured (| int None) (run-for-value (replace base :build-memory BUILD-MEMORY) (marked-build-memory)))
  (assert (= measured BUILD-MEMORY) measured)
  (<- unread (| int None) (run-for-value base (marked-build-memory)))
  (assert (is unread None) unread))


(deftest test-the-build-memory-is-unknown-when-the-peak-did-not-move
  ;; container の前の山の方が高く、準備の間に memory.peak が上がらなかった時は測れなかった(None)— 前の山を組みの山と読まない。
  (<- moved (| int None) (build-memory-of 100 500 900 None))
  (assert (= moved 800) moved)
  (<- still (| int None) (build-memory-of 100 900 900 None))
  (assert (is still None) still)
  (<- unread (| int None) (build-memory-of None 900 950 None))
  (assert (is unread None) unread)
  ;; memory.peak の在る kernel は、worker の層の読みが在っても今のまま container の memory.peak で読む。
  (<- peak-kernel (| int None) (build-memory-of 100 900 900 (LayerSample :base 0 :peak 400)))
  (assert (is peak-kernel None) peak-kernel))


;; 失敗ケース(2026-11-08 の node-d〜g — kernel 5.15 には memory.peak が無い): 組みの山を一度も測れず、完成の印の buildMemoryBytes は
;; node-e の root 10 個で全部 null、先の組みの見積もりは毎回既定の 512 MiB だった。memory.peak の読めない kernel では、worker が組みの間に
;; 拍ごとに読んだ組みの置かれる層の回収できない使いの最大 − 起こす前の読みを組みの山と読む。
(deftest test-the-build-memory-on-a-kernel-without-memory-peak-is-the-rise-of-the-sampled-layer
  (<- rose (| int None) (build-memory-of None None None (LayerSample :base (* 20 1024 1024) :peak (* 470 1024 1024))))
  (assert (= rose (* 450 1024 1024)) rose)
  (<- flat (| int None) (build-memory-of None None None (LayerSample :base (* 20 1024 1024) :peak (* 20 1024 1024))))
  (assert (is flat None) flat)
  (<- unsampled (| int None) (build-memory-of None None None None))
  (assert (is unsampled None) unsampled))


(val SAMPLE-FILE "/state/env-requests/sampled.memory")


(defk marked-build-memory-with-sample [sample]
  {:pre [(: sample (| LayerSample None))] :post [(: % (| int None))]}
  "worker が層の読みの file を置いた(sample — None なら置かない)台で冷たい準備を 1 回して、印の buildMemoryBytes を返すため。"
  (when (is-not sample None)
    (<- (MakeDirectory "/state/env-requests"))
    (<- body dict (layer-sample->json sample))
    (<- (WriteText SAMPLE-FILE (json.dumps body))))
  (<- env RuntimeEnv (env-of "app-1" "lib-1" LOCK))
  (<- key str (env-key env PLATFORM))
  (<- ready (prepare-env (PrepareRequest :env env :key key :platform PLATFORM :root (.format "/state/roots/{}" key)
                                         :compile-jobs None :min-free-bytes 1024 :memory-file SAMPLE-FILE)))
  (assert (isinstance ready EnvReady) ready)
  (<- files dict (files-under ready.root))
  (val marker (json.loads (get files (.format "{}/{}" ready.root ENV-MARKER))))
  (get marker "buildMemoryBytes"))


(deftest test-the-ready-marker-carries-the-sampled-build-memory-where-memory-peak-is-missing
  ;; memory.peak の file の無い台(base-world — kernel 5.15 と同じ)で、worker が層の読み(起こす前 20 MiB・最大 470 MiB)を置いた: 印の
  ;; buildMemoryBytes = 450 MiB。file が無い(層の無い機体)は null。反例 = 層の読みを読まない形は 1 本目が null で赤。
  (<- base EnvWorld (base-world))
  (<- measured (| int None) (run-for-value base (marked-build-memory-with-sample (LayerSample :base (* 20 1024 1024) :peak (* 470 1024 1024)))))
  (assert (= measured (* 450 1024 1024)) measured)
  (<- unread (| int None) (run-for-value base (marked-build-memory-with-sample None)))
  (assert (is unread None) unread))


;; 反例(2026-10-02 の本番 — #2730): project の lock の dev の組に、worker が読めない private の repo の git の依存
;; (custody-scripted・ssh)が在った。worker は dev の組を入れない(--no-default-groups)のに、準備の sync が lock を解き直す形
;; (--locked)だったので、入れない組の git の依存まで取りに行き、Host key verification failed で準備が全部止まった。lock の中身は宣言の
;; lock-sha256 で縛ってあるので、準備は lock をそのまま使う(--frozen)— 入れる組の行だけを取りに行く。
(val PRIVATE-URL "ssh://git@github.com/example/private.git")
(val DEV-GIT-LOCK (+ LOCK (.format "private-scripted==0.1 group=dev git={}\n" PRIVATE-URL)))


(defk dev-git-scenario []
  {:pre [] :post [(: % bool)]}
  "入れない dev の組に届かない git の依存が在る lock でも、準備が通り、その依存を取りに行かない事を確かめるため。"
  (<- env RuntimeEnv (env-of "app-dev-git" "lib-1" DEV-GIT-LOCK))
  (<- ready (prepare env #()))
  (assert (isinstance ready EnvReady) ready)
  (assert (= ready.downloaded 3) "取りに行くのは本体の依存 3 つだけ(dev の組の行は入れない)")
  True)


(deftest test-a-private-git-dependency-in-an-uninstalled-group-does-not-stop-the-prepare
  (<- base EnvWorld (base-world))
  (<- dev WorldCommit (app-commit "app-dev-git" DEV-GIT-LOCK "V = 5\n"))
  (val world (replace base
                      :remotes (tuple (gfor r base.remotes (if (= r.url APP-URL) (replace r :commits (+ r.commits #(dev))) r)))
                      :unreachable #(PRIVATE-URL)))
  (<- ok bool (run-in-world world (dev-git-scenario)))
  (assert ok))


;; 反例(2026-10-05 の本番 — #3695・cc1-w22 の実測): 準備の sync が --compile-bytecode を付けず、venv の第三者の package(.py 約 1,228)
;; は焼かれなかった。job が最初の import で焼き(4 回目の画面の job で 163 件)、起動の約 13.5 秒の過半を占めた。準備の sync が入れる時に
;; 焼けば、job は焼かずに読むだけになる。
(defk site-bytecode-scenario []
  {:pre [] :post [(: % bool)]}
  "準備した root の venv で、lock の第三者の package の最上位の名ごとに bytecode が在る事を確かめるため。"
  (<- env RuntimeEnv (env-of "app-1" "lib-1" LOCK))
  (<- ready (prepare env #()))
  (assert (isinstance ready EnvReady) ready)
  ;; sync した venv は share の処理ステージが共有の venv へ移すので、第三者の package は共有の venv(interpreter の在る venv)に在る。
  (val shared (posixpath.dirname (posixpath.dirname ready.interpreter)))
  (<- files dict (files-under (+ shared "/")))
  (val site (.format "{}/lib/python3.14/site-packages" shared))
  (val unbaked (lfor top ["httpx" "hy" "click"]
                     :if (not-in (.format "{}/{}/__pycache__/__init__.cpython-314.pyc" site top) files)
                     top))
  (assert (= unbaked []) (.format "準備の sync が焼いていない第三者の package: {}" unbaked))
  True)


(deftest test-the-prepare-sync-compiles-the-third-party-packages
  (<- world EnvWorld (base-world))
  (<- ok bool (run-in-world world (site-bytecode-scenario)))
  (assert ok))


;; 反例(2026-09-27 の本番): 宣言の import の根は業務の repo だけで、venv に editable で入る依存の package(lib の木の中)は焼かれず、
;; 子と入口の検めが毎回 source から compile した(Hy の macro の展開で import が壁時計 240 秒)。editable の .pth が root の中の
;; repo を指すなら、その dir も焼く範囲に入る。
(val LOCK-2 (+ LOCK "anyio==4.0.0 top=anyio\n"))
(val EDITABLE-LOCK (+ LOCK "lib==0.1.0 editable=../lib\nlib-extra==0.1.0 editable=../lib/extra/src\n"))


(defk editable-scenario []
  {:pre [] :post [(: % bool)]}
  "editable で入る依存の repo の木も、root の venv の interpreter で焼かれる(宣言の import の根に無くても)。"
  (<- env RuntimeEnv (env-of "app-editable" "lib-1" EDITABLE-LOCK))
  (<- ready (prepare env #()))
  (assert (isinstance ready EnvReady) ready)
  (<- log EnvWorldLog (read-world-log))
  (val trees (dfor #(tree roots) log.compiled-trees tree roots))
  (assert (= (get trees (.format "{}/app" ready.root)) #("." "vendor")) trees)
  (assert (= (.get trees (.format "{}/lib" ready.root)) #("." "extra/src"))
          (.format "editable の依存の木が焼かれていない: {}" trees))
  True)


(deftest test-the-editable-dirs-are-read-from-the-venv-pth-files [#^ Path tmp-path]
  ;; 本物の handler の読み: uv が editable の package ごとに置く .pth(dir の絶対 path 1 行)のうち root の中の dir だけ・import の根の
  ;; .pth と import の行と root の外の dir は除く。
  (val root (/ tmp-path "root"))
  (val site (/ root ".venv" "lib" "python3.14" "site-packages"))
  (for [d ["lib" "lib/packages/core/src" "app"]] (.mkdir (/ root d) :parents True :exist-ok True))
  (.mkdir site :parents True)
  (.mkdir (/ tmp-path "outside"))
  (.write-text (/ site "_editable_impl_lib.pth") (str (/ root "lib")))
  (.write-text (/ site "_editable_impl_lib_core.pth") (+ (str (/ root "lib/packages/core/src")) "\n"))
  (.write-text (/ site "_other.pth") (+ "import sys\n# note\n" (str (/ tmp-path "outside")) "\n"))
  (.write-text (/ site ROOTS-PTH) (str (/ root "app")))
  (<- dirs tuple (with-handlers [os-file-handler] (editable-dirs (str site) (str root))))
  (assert (= dirs #("lib" "lib/packages/core/src"))))


(defk listed-hy-version [site]
  {:pre [(: site str)] :post [(: % (| str None))]}
  "本物の file の一覧(ListDirectory)から翻訳の Hy の版の読み(hy-dist-version)の答えを返すため。"
  (<- entries tuple (ListDirectory site))
  (<- version (| str None) (hy-dist-version entries))
  version)


(deftest test-the-hy-version-is-read-from-the-venv-dist-info [#^ Path tmp-path]
  ;; 本物の handler の読み(#3706): site-packages の `hy-<版>.dist-info` の dir の名から版を読む。名が hy で始まる別の package
  ;; (hy_extra・hyperlink)と、同じ名の file は読まない。Hy の dist-info が無ければ None(引き継ぎ元を選ばない)。
  (val site (/ tmp-path "site-packages"))
  (for [d ["hy_extra-2.0.dist-info" "hyperlink-21.0.dist-info" "httpx-0.28.1.dist-info"]] (.mkdir (/ site d) :parents True))
  (.write-text (/ site "hy-9.9.dist-info") "")
  (<- missing (| str None) (with-handlers [os-file-handler] (listed-hy-version (str site))))
  (assert (is missing None) missing)
  (.mkdir (/ site "hy-1.1.0.dist-info"))
  (<- found (| str None) (with-handlers [os-file-handler] (listed-hy-version (str site))))
  (assert (= found "1.1.0") found))


;; 反例(構成レビュー 2026-09-27): editable で入るだけの依存の repo の bytecode は最適化で、焼けなくても env は作れる(子は import の時に
;; compile する)。source を持たない editable の根(native だけの package の dir)しか持たない repo で、焼く道具の「焼く物が無い」を
;; env の失敗にしない。宣言の根を持つ repo の失敗は今までどおり env の失敗(展開の失敗を捕まえるため)。
(val NATIVE-ONLY-LOCK (+ LOCK "lib-native-only==0.1.0 editable=../lib/native/core\n"))


(defk native-only-editable-scenario []
  {:pre [] :post [(: % bool)]}
  "source の無い editable の根だけの repo でも env は完成し、焼けなかったことは記録に残る。"
  (<- env RuntimeEnv (env-of "app-native-only" "lib-1" NATIVE-ONLY-LOCK))
  (<- ready (prepare env #()))
  (assert (isinstance ready EnvReady) (.format "editable だけの repo の焼きの失敗で env が失敗した: {}" ready))
  (<- log EnvWorldLog (read-world-log))
  (assert (any (gfor n log.notes (in "lib" n))) log.notes)
  True)


(deftest test-an-editable-only-repo-that-cannot-be-compiled-does-not-fail-the-env
  (<- world EnvWorld (base-world))
  (<- app WorldCommit (app-commit "app-native-only" NATIVE-ONLY-LOCK "V = 6\n"))
  (<- ok bool (run-in-world (replace world :remotes (tuple (gfor r world.remotes
                                                                 (if (= r.url APP-URL) (replace r :commits (+ r.commits #(app))) r))))
                            (native-only-editable-scenario)))
  (assert ok))


(deftest test-editable-dependencies-in-the-root-are-compiled-too
  (<- world EnvWorld (base-world))
  (<- app WorldCommit (app-commit "app-editable" EDITABLE-LOCK "V = 5\n"))
  (<- ok bool (run-in-world (replace world :remotes (tuple (gfor r world.remotes
                                                                 (if (= r.url APP-URL) (replace r :commits (+ r.commits #(app))) r))))
                            (editable-scenario)))
  (assert ok))


;; 失敗ケース(#3607 の H2): 準備の後の完成マーカーに、bytecode の処理ステージの焼いた数と処理ごとの秒が、焼く道具の報告(模擬の道具の
;; 全体の行と木ごとの行)と同じ値で載る — 次に準備が長い時、どの処理で時間を使ったかを印 1 つで読むため。印に書く所(prepare-env の
;; EnvMarker の bytecode・env-marker->json の欄)を外すと、欄が null か無くなって赤。木は名と数だけ(path は載せない)。
(defk bytecode-marker-scenario []
  {:pre [] :post [(: % bool)]}
  "業務の木(app)と editable の木(lib)を焼く準備の完成マーカーの bytecode の欄が、模擬の焼く道具の報告と同じ値である事を確かめるため。"
  (<- env RuntimeEnv (env-of "app-editable" "lib-1" EDITABLE-LOCK))
  (<- ready (prepare env #()))
  (assert (isinstance ready EnvReady) ready)
  (<- files dict (files-under ready.root))
  (val marker (json.loads (get files (.format "{}/{}" ready.root ENV-MARKER))))
  (assert (= (get marker "bytecode")
             {"stored" 0 "rebuilt" 4 "reused" 0 "failed" 0
              "scanSeconds" BAKE-SCAN-SECONDS "closureSeconds" BAKE-CLOSURE-SECONDS
              "compileSeconds" BAKE-COMPILE-SECONDS "bakeJobs" BAKE-JOBS
              "trees" [{"name" "app" "stored" 0 "rebuilt" 2 "reused" 0 "failed" 0}
                       {"name" "lib" "stored" 0 "rebuilt" 2 "reused" 0 "failed" 0}]})
          (get marker "bytecode"))
  True)


(deftest test-the-ready-marker-carries-the-bytecode-counts-and-seconds-the-baker-reported
  (<- world EnvWorld (base-world))
  (<- app WorldCommit (app-commit "app-editable" EDITABLE-LOCK "V = 5\n"))
  (<- ok bool (run-in-world (replace world :remotes (tuple (gfor r world.remotes
                                                                 (if (= r.url APP-URL) (replace r :commits (+ r.commits #(app))) r))))
                            (bytecode-marker-scenario)))
  (assert ok))


(defk commit-only-scenario []
  {:pre [] :post [(: % bool)]}
  "筋書き 2・4: project の repo の commit だけ変える(同じ lock)→ 新しい root・依存のキーは同じで、venv は前の root から写して使い回す
   (sync も download も build も 0 — venv を作らない)・木は前の root から写して変わった file だけ置く・中身の同じ source の bytecode は
   保存先から書く。"
  (<- first-env RuntimeEnv (env-of "app-1" "lib-1" LOCK))
  (<- first EnvReady (prepare first-env #()))
  (<- before EnvWorldLog (read-world-log))
  (<- second-env RuntimeEnv (env-of "app-2" "lib-1" LOCK))
  (<- known tuple (known-of first))
  (<- started float (GetMonotonic))
  (<- second (prepare second-env known))
  (<- ended float (GetMonotonic))
  (<- after EnvWorldLog (read-world-log))
  (assert (isinstance second EnvReady) second)
  (assert (!= second.root first.root) "新しい commit は新しい root")
  (assert (= #(second.downloaded second.built) #(0 0)))
  (<- first-deps str (dependency-key first-env PLATFORM))
  (<- second-deps str (dependency-key second-env PLATFORM))
  (assert (= first-deps second-deps) "project の commit だけが違う宣言は同じ依存のキー")
  (assert (= (- after.syncs before.syncs) 0) "同じ依存のキーの共有の venv を使うので、uv sync で venv を作らない")
  (<- venv-stage dict (stage-of second "venv"))
  (assert (= (get venv-stage "files") 4)
          #("薄い venv に置いたのは pyvenv.cfg・bin と wheels の symlink・共有の site-packages を足す .pth の 4 つ(共有の venv の file は張らない)"
            venv-stage))
  (<- app-part tuple (part-of second "app"))
  (<- lib-part tuple (part-of second "lib"))
  (assert (= #((get app-part 0) (get lib-part 0)) #("copy" "copy")) #("app も lib も前の root の木から写す" app-part lib-part))
  (assert (= (- after.diffs before.diffs) 2) "写す木ごとに、前の commit からの差を読む")
  (assert (= (- after.expanded before.expanded) 1) "mirror から置いた file は、変わった app/__init__.py の 1 つだけ")
  (assert (= #((- after.fetches before.fetches) (- after.head-fetches before.head-fetches)) #(1 0))
          "新しい commit は commit 1 つの fetch で取れるので、全部の head は取り直さない")
  (assert (= (- after.marks before.marks) 1)
          "commit 1 つの fetch は ref を動かさないので、取った commit を mirror の ref で指す(次の fetch の交渉の have — 指さないと古い ref からの歴史を取り直す)")
  (<- mirror-stage dict (stage-of second "mirror"))
  (assert (= (tuple (gfor p (get mirror-stage "parts") #((get p "name") (get p "how")))) #(#("app" "fetched") #("lib" "present")))
          #("mirror の段の印は repo ごとの揃え方を持つ" mirror-stage))
  (assert (> (- after.stored before.stored) 0) "中身の同じ source の bytecode は保存先から書く")
  (assert (< (- ended started) 60.0) "温い準備は冷たい秒を払わない")
  (<- files dict (files-under second.root))
  (assert (= (get files (.format "{}/app/app/__init__.py" second.root)) "V = 2\n"))
  (assert (not (any (gfor p files (and (in "/.venv/wheels/" p) (in first.root p))))) "写しは元の root の venv を持ち越さない")
  (assert (in (.format "{}/.venv/pyvenv.cfg" second.root) files) "venv は新しい root の下に在る")
  (assert (not (any (gfor #(p text) (.items files) (and (in "/.venv/" p) (.endswith p ".pth") (in first.root text)))))
          #("写した venv の .pth は前の root の path を持たない(.pth は新しい root を指す)" (lfor #(p text) (.items files) :if (and (in "/.venv/" p) (.endswith p ".pth") (in first.root text)) #(p text))))
  True)


(defk stage-of [ready name]
  {:pre [(: ready EnvReady) (: name str)] :post [(: % dict)]}
  "完成した root の印の処理ステージ name の行(秒と書いた file の数)を読むため。"
  (<- files tuple (world-files ready.root))
  (val marker (json.loads (next (gfor f files :if (= f.path (.format "{}/{}" ready.root ENV-MARKER)) f.text))))
  (next (gfor s (get marker "stages") :if (= (get s "name") name) s)))


(defk editable-venv-scenario []
  {:pre [] :post [(: % bool)]}
  "editable で入る依存の在る宣言で project の commit だけ変える: 写した venv の editable の .pth と import の根の .pth は新しい root の木を
   指し、前の root の venv の file は前の root を指したまま(写し元をその場で書き換えない)・前の root を消しても新しい root の
   venv の file は残る(hardlink)。"
  (<- first EnvReady (prepare-app "app-editable" "lib-1" #() EDITABLE-LOCK))
  (<- before EnvWorldLog (read-world-log))
  (<- known tuple (known-of first))
  (<- second (prepare-app "app-editable-2" "lib-1" known EDITABLE-LOCK))
  (<- after EnvWorldLog (read-world-log))
  (assert (isinstance second EnvReady) second)
  (assert (= (- after.syncs before.syncs) 0) "venv を写すので sync しない")
  (<- files dict (files-under second.root))
  (<- earlier dict (files-under first.root))
  (val site (.format "{}/.venv/lib/python3.14/site-packages" second.root))
  (val old-site (.format "{}/.venv/lib/python3.14/site-packages" first.root))
  (assert (= (get files (+ site "/_editable_impl_lib.pth")) (.format "{}/lib" second.root)) files)
  (assert (= (get files (+ site "/_editable_impl_lib_extra.pth")) (.format "{}/lib/extra/src" second.root)))
  (assert (= (get files (+ site "/" ROOTS-PTH)) (.format "{0}/app\n{0}/app/vendor\n" second.root)))
  (assert (= (get earlier (+ old-site "/_editable_impl_lib.pth")) (.format "{}/lib" first.root)) "写し元の .pth は前のまま")
  (assert (= (get earlier (+ old-site "/" ROOTS-PTH)) (.format "{0}/app\n{0}/app/vendor\n" first.root)) "写し元の根の .pth は前のまま")
  (<- (RemoveTree first.root))
  (<- left dict (files-under second.root))
  (assert (= (get left (+ site "/_editable_impl_lib.pth")) (.format "{}/lib" second.root)) "前の root を消しても写した venv は残る")
  True)


(defk venv-moved-into-tree [ready]
  {:pre [(: ready EnvReady)] :post [(: % None)]}
  "完成した root を、venv を木の外へ移して共有する前の形(venv が project の木の中の <root>/app/.venv に在り、全部の file を持つ)に
   作り直すため: 共有の venv の file(共有の印と root の型を除く)と root の薄い venv の file(共有の site-packages を足す .pth を除く)を
   木の中へ写し、中身の venv の path も木の中の path に替え、bin に venv の python を頭に書いた script を 1 つ足し、木の外の venv と
   共有の venv を消す。"
  (val outside (.format "{}/.venv" ready.root))
  (val inside (.format "{}/app/.venv" ready.root))
  (val shared (posixpath.dirname (posixpath.dirname ready.interpreter)))
  (<- common dict (files-under (+ shared "/")))
  (<- own dict (files-under (+ outside "/")))
  (val placed (| (dfor #(p text) (.items common) :if (not-in "/.doeff-" p) (+ inside (cut p (len shared) None)) text)
                 (dfor #(p text) (.items own) :if (not (.endswith p #(SHARED-VENV-PTH SHARED-HOOKS-PTH))) (+ inside (cut p (len outside) None)) text)
                 {(+ inside "/bin/hy") (.format "#!{}/bin/python\nimport hy\n" inside)}))
  (for [#(path text) (.items placed)]
    (<- made (| None FileFailed) (MakeDirectory (posixpath.dirname path)))
    (assert (is made None) made)
    (<- written (| None FileFailed) (WriteText path (.replace (.replace text (+ outside "/") (+ inside "/")) (+ shared "/") (+ inside "/"))))
    (assert (is written None) written))
  (<- (RemoveTree outside))
  (<- (RemoveTree shared))
  None)


(defk old-form-venv-scenario []
  {:pre [] :post [(: % bool)]}
  "venv が project の木の中に在る前の形の完成済みの root(次の掃除で消えるまで残る — 共有の venv はまだ無い)から、project の commit
   だけ変えた root を準備する: venv は前の形の root の木の中から写して使い回し(sync しない)、写した venv を共有の venv にして、新しい
   root には project の木の外の <root>/.venv に薄い venv を置く。写した file の venv の path は木の外の venv を、root の path は新しい
   root を指す(写し元の venv の path → 新しい venv・写し元の root → 新しい root の 2 段の書き換え)。共有の venv の bin の script は、
   script の在る dir の python で起きる頭に替わる。"
  (<- first EnvReady (prepare-app "app-editable" "lib-1" #() EDITABLE-LOCK))
  (<- (venv-moved-into-tree first))
  (<- before EnvWorldLog (read-world-log))
  (<- known tuple (known-of first))
  (<- second (prepare-app "app-editable-2" "lib-1" known EDITABLE-LOCK))
  (<- after EnvWorldLog (read-world-log))
  (assert (isinstance second EnvReady) second)
  (assert (= (- after.syncs before.syncs) 0) "前の形の root の木の中の venv を写すので sync しない")
  (<- files dict (files-under second.root))
  (val site (.format "{}/.venv/lib/python3.14/site-packages" second.root))
  (val shared (posixpath.dirname (posixpath.dirname second.interpreter)))
  (<- common dict (files-under (+ shared "/")))
  (assert (= (get common (+ shared "/bin/hy")) (+ (.decode SHARED-SCRIPT-HEAD "utf-8") "import hy\n"))
          "共有の venv の bin の script の頭は、script の在る dir(薄い venv の bin)の python で起こす")
  (assert (= (get files (+ site "/_editable_impl_lib.pth")) (.format "{}/lib" second.root)) "editable の .pth は新しい root の木")
  (assert (= (get files (+ site "/" ROOTS-PTH)) (.format "{0}/app\n{0}/app/vendor\n" second.root)))
  (assert (not (any (gfor p files (in "/app/.venv/" p)))) "新しい root の project の木の下に venv を置かない")
  (val copied (| (dfor #(p text) (.items files) :if (.startswith p (.format "{}/.venv/" second.root)) p text) common))
  (assert (not (any (gfor text (.values copied) (or (in (+ first.root "/") text) (in "/app/.venv/" text)))))
          #("写した venv の file は前の root の path も木の中の venv の path も持たない"
            (lfor #(p text) (.items copied) :if (or (in (+ first.root "/") text) (in "/app/.venv/" text)) #(p text))))
  True)


(deftest test-a-root-whose-venv-is-in-the-tree-still-lends-its-venv
  (<- world EnvWorld (base-world))
  (<- a1 WorldCommit (app-commit "app-editable" EDITABLE-LOCK "V = 5\n"))
  (<- a2 WorldCommit (app-commit "app-editable-2" EDITABLE-LOCK "V = 6\n"))
  (<- ok bool (run-in-world (replace world :remotes (tuple (gfor r world.remotes
                                                                 (if (= r.url APP-URL) (replace r :commits (+ r.commits #(a1 a2))) r))))
                            (old-form-venv-scenario)))
  (assert ok))


;; 共有の venv(依存のキーごとに 1 つ): 依存のキーの同じ 2 つ目の root の準備は、venv のために置く物(file と symlink)が 100 以下 —
;; 共有の venv の file に hardlink を張らない。反例 = 直す前の形(root ごとに venv を file ごとに写す)は、lock の package の file の数
;; (ここでは 1,200 を越える)だけ張った。
(val BIG-LOCK (+ EDITABLE-LOCK (.join "" (gfor i (range 400) (.format "pkg-{0}==1.0 top=pkg_{0}\n" i)))))


(defk venv-entries-now []
  {:pre [] :post [(: % frozenset)]}
  "置き場の venv の物(root の venv の下と共有の venv の置き場の下の file と symlink)の path の集合を読むため。"
  (<- store MemoryFiles (ReadMemoryFiles))
  (frozenset (gfor p (+ (tuple (gfor f store.files f.path)) (tuple (gfor l store.links l.path)))
                   :if (or (in "/.venv/" p) (.startswith p "/state/venvs/"))
                   p)))


(defk shared-venv-scenario []
  {:pre [] :post [(: % bool)]}
  "依存のキーの同じ 2 つ目の root を準備し、venv のために置いた物が 100 以下で、どれも 2 つ目の root の薄い venv の下に在り(共有の
   venv に足さない)、薄い venv の editable の .pth と import の根の .pth は 2 つ目の root を指す事を確かめるため。"
  (<- first EnvReady (prepare-app "app-big" "lib-1" #() BIG-LOCK))
  (<- before frozenset (venv-entries-now))
  (<- log-before EnvWorldLog (read-world-log))
  (<- known tuple (known-of first))
  (<- second (prepare-app "app-big-2" "lib-1" known BIG-LOCK))
  (<- after frozenset (venv-entries-now))
  (<- log-after EnvWorldLog (read-world-log))
  (assert (isinstance second EnvReady) second)
  (assert (= (- log-after.syncs log-before.syncs) 0) "共有の venv を使うので sync しない")
  (val shared (tuple (gfor p before :if (.startswith p "/state/venvs/") p)))
  (assert (> (len shared) 1200) #("共有の venv は lock の package の file を全部持つ(写せば 100 を越える)" (len shared)))
  (val placed (sorted (- after before)))
  (assert (<= (len placed) 100) #("2 つ目の root が venv のために置いた物" (len placed) placed))
  (assert (all (gfor p placed (.startswith p (.format "{}/.venv/" second.root))))
          #("2 つ目の root は共有の venv に何も足さない" (lfor p placed :if (not (.startswith p (.format "{}/.venv/" second.root))) p)))
  (<- files dict (files-under second.root))
  (val site (.format "{}/.venv/lib/python3.14/site-packages" second.root))
  (assert (= (get files (+ site "/_editable_impl_lib.pth")) (.format "{}/lib" second.root)) "editable の .pth は 2 つ目の root の木")
  (assert (= (get files (+ site "/" ROOTS-PTH)) (.format "{0}/app\n{0}/app/vendor\n" second.root)))
  (assert (in "site.addsitedir" (get files (+ site "/" SHARED-HOOKS-PTH))) "共有の site-packages を足す .pth が在る")
  True)


(deftest test-a-second-root-of-one-dependency-key-places-at-most-100-venv-files
  (<- world EnvWorld (base-world))
  (<- b1 WorldCommit (app-commit "app-big" BIG-LOCK "V = 7\n"))
  (<- b2 WorldCommit (app-commit "app-big-2" BIG-LOCK "V = 8\n"))
  (<- ok bool (run-in-world (replace world :remotes (tuple (gfor r world.remotes
                                                                 (if (= r.url APP-URL) (replace r :commits (+ r.commits #(b1 b2))) r))))
                            (shared-venv-scenario)))
  (assert ok))


(deftest test-a-commit-only-change-reuses-the-venv-with-paths-rewritten
  (<- world EnvWorld (base-world))
  (<- a1 WorldCommit (app-commit "app-editable" EDITABLE-LOCK "V = 5\n"))
  (<- a2 WorldCommit (app-commit "app-editable-2" EDITABLE-LOCK "V = 6\n"))
  (<- ok bool (run-in-world (replace world :remotes (tuple (gfor r world.remotes
                                                                 (if (= r.url APP-URL) (replace r :commits (+ r.commits #(a1 a2))) r))))
                            (editable-venv-scenario)))
  (assert ok))


;; 反例: lock が違えば依存のキーが違い、venv を写さず uv sync で作る(写すと前の lock の依存で走る)。pyproject.toml が違う時も写さない
;; (editable で入る project の入口の script は lock に出ない所が在る)。
(defk venv-not-reused-scenario []
  {:pre [] :post [(: % bool)]}
  "lock か project の pyproject.toml の違う版は venv を写さず、sync で作る事を確かめるため。"
  (<- first EnvReady (prepare-app "app-1" "lib-1" #()))
  (<- s1 EnvWorldLog (read-world-log))
  (<- known tuple (known-of first))
  (<- other (prepare-app "app-lock-2" "lib-1" known LOCK-2))
  (assert (isinstance other EnvReady) other)
  (<- s2 EnvWorldLog (read-world-log))
  (assert (= (- s2.syncs s1.syncs) 1) "lock が違えば sync で作る")
  (<- first-env RuntimeEnv (env-of "app-1" "lib-1" LOCK))
  (<- other-env RuntimeEnv (env-of "app-lock-2" "lib-1" LOCK-2))
  (<- k1 str (dependency-key first-env PLATFORM))
  (<- k2 str (dependency-key other-env PLATFORM))
  (assert (!= k1 k2))
  (<- lib-env RuntimeEnv (env-of "app-1" "lib-2" LOCK))
  (<- k3 str (dependency-key lib-env PLATFORM))
  (assert (!= k1 k3) "project でない repo の commit は依存のキーに入る")
  (<- renamed (prepare-app "app-pyproject-2" "lib-1" known))
  (assert (isinstance renamed EnvReady) renamed)
  (<- s3 EnvWorldLog (read-world-log))
  (assert (= (- s3.syncs s2.syncs) 1) "pyproject.toml が違えば写さず sync で作る")
  True)


(deftest test-a-different-lock-or-pyproject-does-not-reuse-the-venv
  (<- world EnvWorld (base-world))
  (<- l2 WorldCommit (app-commit "app-lock-2" LOCK-2 "V = 1\n"))
  (<- p2 WorldCommit (app-commit "app-pyproject-2" LOCK "V = 1\n"))
  (val renamed (replace p2 :files (tuple (gfor f p2.files (if (= f.path "pyproject.toml")
                                                               (WorldFile :path f.path :text "[project]\nname = \"app\"\n[project.scripts]\nrun = \"app:main\"\n")
                                                               f)))))
  (<- ok bool (run-in-world (replace world :remotes (tuple (gfor r world.remotes
                                                                 (if (= r.url APP-URL) (replace r :commits (+ r.commits #(l2 renamed))) r))))
                            (venv-not-reused-scenario)))
  (assert ok))


(deftest test-changing-only-the-project-commit-makes-a-warm-root
  (<- world EnvWorld (base-world))
  (<- ok bool (run-in-world world (commit-only-scenario)))
  (assert ok))


;; --- 木を前の root から写す(#3677 — #3671 の子 2)-----------------------------------------------------------------
;; 同じ repo(名と url の正体)を持つ最新の完成済みの root の木を repo ごとに hardlink で写し、変わった path だけを mirror から置く。展開した file の数は、
;; 変わった path の数(git diff --name-status)と同じ。直す前は repo 全体を git archive で展開した(同じ commit の木だけ写した)。

(defk prepare-app [app lib known [lock LOCK] [roots #("app/." "app/vendor")]]
  {:pre [(: app str) (: lib str) (: known tuple) (: lock str) (: roots tuple)] :post [(: % (| EnvReady EnvFailure))]}
  "app と lib の commit の名から宣言を作って準備する(筋書きを短く書くため)。"
  (<- env RuntimeEnv (env-of app lib lock roots))
  (<- result (| EnvReady EnvFailure) (prepare env known))
  result)


(defk source-files [ready repo]
  {:pre [(: ready EnvReady) (: repo str)] :post [(: % dict)]}
  "完成した root の repo の木の source の file(相対 path → 中身)を読むため。venv・焼いた .pyc・焼いた印は木の source でないので除く。"
  (val prefix (.format "{}/{}/" ready.root repo))
  (<- files tuple (world-files prefix))
  (dfor f files
        :if (not (or (in "/.venv/" f.path) (in "/__pycache__/" f.path) (.endswith f.path ".doeff-code-ready.json")))
        (cut f.path (len prefix) None) f.text))


(defk commit-files [commit]
  {:pre [(: commit WorldCommit)] :post [(: % dict)]}
  "commit の木の file(相対 path → 中身)。"
  (dfor f commit.files f.path f.text))


(defk part-of [ready repo]
  {:pre [(: ready EnvReady) (: repo str)] :post [(: % tuple)]}
  "完成した root の印の、repo の木の区切りを #(置き方 写した 消した 置き直した) で読むため。"
  (<- parts dict (tree-parts ready))
  (val part (get parts repo))
  #((get part "how") (get part "copied") (get part "removed") (get part "replaced")))


(defk one-file-scenario []
  {:pre [] :post [(: % bool)]}
  "lock が同じで 1 file だけ変わった版の準備: 展開した file の数・置き直した file の数が、変わった path の数(git diff --name-status と同じ数)
   だけで、できた木は新しい commit の木そのもの・前の root の木は前のまま。"
  (<- a1 WorldCommit (app-commit "app-1" LOCK "V = 1\n"))
  (<- a2 WorldCommit (app-commit "app-2" LOCK "V = 2\n"))
  (<- before dict (commit-files a1))
  (<- after dict (commit-files a2))
  (val changed (frozenset (gfor p (| (set before) (set after)) :if (!= (.get before p) (.get after p)) p)))
  (assert (= changed #{"app/__init__.py"}) changed)
  (<- first EnvReady (prepare-app "app-1" "lib-1" #()))
  (<- cold EnvWorldLog (read-world-log))
  (assert (= cold.expanded (+ (len before) 4)) "冷たい準備は両方の repo の file を全部置く(app は 5・lib は 4 file)")
  (<- known tuple (known-of first))
  (<- second (prepare-app "app-2" "lib-1" known))
  (assert (isinstance second EnvReady) second)
  (<- warm EnvWorldLog (read-world-log))
  (assert (= (- warm.expanded cold.expanded) (len changed)) "mirror から展開した file = 変わった path の数だけ")
  (<- app-part tuple (part-of second "app"))
  (assert (= app-part #("copy" (- (len before) (len changed)) (len changed) (len changed))) app-part)
  (<- lib-part tuple (part-of second "lib"))
  (assert (= lib-part #("copy" 4 0 0)) "変わらない lib は全部写して、置き直さない")
  (<- tree dict (source-files second "app"))
  (assert (= tree after) tree)
  (<- earlier dict (source-files first "app"))
  (assert (= earlier before) "写し元の root の木は前のまま")
  True)


(deftest test-a-one-file-change-places-only-that-file
  (<- world EnvWorld (base-world))
  (<- ok bool (run-in-world world (one-file-scenario)))
  (assert ok))


(defk mixed-commit [label files]
  {:pre [(: label str) (: files dict)] :post [(: % WorldCommit)]}
  "app の commit 1 つ(pyproject・uv.lock・vendor/tool.py に files — 相対 path → 中身 — を足した木)。"
  (<- sha str (sha-of label))
  (val common {"pyproject.toml" "[project]\nname = \"app\"\n" "uv.lock" LOCK "vendor/tool.py" "X = 1\n"})
  (WorldCommit :sha sha :files (tuple (gfor #(p t) (.items (| common files)) (WorldFile :path p :text t)))))


(val MIXED-OLD {"app/__init__.py" "V = 1\n" "app/gone.py" "G\n" "app/keep.py" "K\n" "docs/old/readme.md" "R\n"})
(val MIXED-NEW {"app/__init__.py" "V = 2\n" "app/keep.py" "K\n" "app/new.py" "N\n" "docs/new/readme.md" "R2\n"})


(defk mixed-scenario []
  {:pre [] :post [(: % bool)]}
  "変わった・消えた・増えた path が混ざる版の準備: 消えた path は新しい木に残らず(dir ごと)、増えた path は在り、数の内訳は
   持ち越した + 置き直した = 新しい木の file の数。"
  (<- new WorldCommit (mixed-commit "app-mixed-2" MIXED-NEW))
  (<- first (| EnvReady EnvFailure) (prepare-app "app-mixed-1" "lib-1" #()))
  (assert (isinstance first EnvReady) first)
  (<- known tuple (known-of first))
  (<- second (prepare-app "app-mixed-2" "lib-1" known))
  (assert (isinstance second EnvReady) second)
  ;; 旧い木 7 file のうち、変わった app/__init__.py と消えた 2 file(app/gone.py・docs/old/readme.md)は持ち越さない(3)。新しい中身を置くのは
  ;; app/__init__.py・増えた app/new.py・docs/new/readme.md(3)。持ち越す 4 + 置き直す 3 = 新しい木の 7 file。
  (<- app-part tuple (part-of second "app"))
  (assert (= app-part #("copy" 4 3 3)) app-part)
  (<- tree dict (source-files second "app"))
  (<- expected dict (commit-files new))
  (assert (= tree expected) tree)
  (<- left tuple (world-files (.format "{}/app/docs/old" second.root)))
  (assert (= left #()) "消えた path の dir も新しい木に残らない")
  True)


(deftest test-a-tree-copy-follows-added-deleted-and-changed-paths
  (<- world EnvWorld (base-world))
  (<- old WorldCommit (mixed-commit "app-mixed-1" MIXED-OLD))
  (<- new WorldCommit (mixed-commit "app-mixed-2" MIXED-NEW))
  (<- ok bool (run-in-world (replace world :remotes (tuple (gfor r world.remotes (if (= r.url APP-URL) (replace r :commits (+ r.commits #(old new))) r))))
                            (mixed-scenario)))
  (assert ok))


(defk expanded-from-scratch [label env known]
  {:pre [(: label str) (: env RuntimeEnv) (: known tuple)] :post [(: % None)]}
  "env を known のもとで準備し、app と lib の木が両方とも mirror からの展開(写し元が無い)である事を確かめ、できた root を消すため(label は
   失敗の名指し — 同じ宣言を別の known でやり直せるように消す)。"
  (<- ready (| EnvReady EnvFailure) (prepare env known))
  (assert (isinstance ready EnvReady) #(label ready))
  (<- app-part tuple (part-of ready "app"))
  (<- lib-part tuple (part-of ready "lib"))
  (assert (= #((get app-part 0) (get lib-part 0)) #("expand" "expand")) #(label app-part lib-part))
  (<- (RemoveTree ready.root))
  None)


(defk ineligible-sources-scenario []
  {:pre [] :post [(: % bool)]}
  "同じ repo(名と url の正体)を持たない root と platform を知らない印は木の写し元にしない — 全部を mirror から展開し、写さない。"
  (<- first EnvReady (prepare-app "app-1" "lib-1" #()))
  (<- known tuple (known-of first))
  (<- before EnvWorldLog (read-world-log))
  (<- same-env RuntimeEnv (env-of "app-2" "lib-1" LOCK))
  (val elsewhere (tuple (gfor k known (replace k :env (replace k.env :repos (tuple (gfor r k.env.repos
                                                                                        (replace r :url (.format "file:///remotes/other-{}.git" r.name)))))))))
  (<- (expanded-from-scratch "another url" same-env elsewhere))
  (<- (expanded-from-scratch "unknown platform" same-env (tuple (gfor k known (replace k :platform None)))))
  (<- after EnvWorldLog (read-world-log))
  (assert (= after.diffs before.diffs) "写さないので差も読まない")
  True)


(deftest test-a-root-without-the-same-repo-is-not-a-copy-source
  (<- world EnvWorld (base-world))
  (<- ok bool (run-in-world world (ineligible-sources-scenario)))
  (assert ok))


(defk copied-across-env-scenario []
  {:pre [] :post [(: % bool)]}
  "lock の sha256・import の根・platform だけが違う root も、同じ repo を持てば木の写し元にする(写すのは追跡する file だけで、木の中身は
   repo と commit で決まる)。できた木は新しい commit の木そのもので、venv・焼いた .pyc は写し元から渡らない(
   直す前は元の鍵(lock を含む)が違う root から写さず、uv.lock が替わるたびに全部を展開した)。"
  (<- first EnvReady (prepare-app "app-1" "lib-1" #()))
  (<- known tuple (known-of first))
  (<- a2 WorldCommit (app-commit "app-2" LOCK "V = 2\n"))
  (<- a3 WorldCommit (app-commit "app-3" (+ LOCK "rich==13.9.4 top=rich\n") "V = 3\n"))
  (<- l1 WorldCommit (lib-commit "lib-1" "fn a() {}\n"))
  (<- lock-env RuntimeEnv (env-of "app-3" "lib-1" (+ LOCK "rich==13.9.4 top=rich\n")))
  (<- roots-env RuntimeEnv (env-of "app-2" "lib-1" LOCK #("app/.")))
  (<- same-env RuntimeEnv (env-of "app-2" "lib-1" LOCK))
  (for [#(label env known-here commit) [#("lock" lock-env known a3)
                                        #("import root" roots-env known a2)
                                        #("platform" same-env (tuple (gfor k known (replace k :platform "linux-aarch64"))) a2)]]
    (<- ready (| EnvReady EnvFailure) (prepare env known-here))
    (assert (isinstance ready EnvReady) #(label ready))
    (<- app-part tuple (part-of ready "app"))
    (<- lib-part tuple (part-of ready "lib"))
    (assert (= #((get app-part 0) (get lib-part 0)) #("copy" "copy")) #(label app-part lib-part))
    (<- app-tree dict (source-files ready "app"))
    (<- app-files dict (commit-files commit))
    (assert (= app-tree app-files) #(label app-tree))
    (<- lib-tree dict (source-files ready "lib"))
    (<- lib-files dict (commit-files l1))
    (assert (= lib-tree lib-files) #(label lib-tree))
    (<- (RemoveTree ready.root)))
  True)


(deftest test-a-root-with-another-lock-is-a-copy-source
  (<- world EnvWorld (base-world))
  (<- ok bool (run-in-world world (copied-across-env-scenario)))
  (assert ok))


(defk diffed-sources [known]
  {:pre [(: known tuple)] :post [(: % frozenset)]}
  "app-6 の準備が写し元として読んだ commit の組(旧 新)を求め、できた root を消すため(同じ版は準備済みの root を使うので、並びを替えて
   やり直すために消す)。"
  (<- before EnvWorldLog (read-world-log))
  (<- third (prepare-app "app-6" "lib-1" known))
  (assert (isinstance third EnvReady) third)
  (<- after EnvWorldLog (read-world-log))
  (<- (RemoveTree third.root))
  (frozenset (cut after.diffed (len before.diffed) None)))


(defk latest-source-scenario []
  {:pre [] :post [(: % bool)]}
  "同じ repo を持つ root が複数在れば、最も新しく完成した物を写し元にする(known の並びに依らない)。"
  (<- first EnvReady (prepare-app "app-1" "lib-1" #()))
  (<- known-1 tuple (known-of first))
  (<- second EnvReady (prepare-app "app-2" "lib-1" known-1))
  (<- known tuple (known-of first second))
  (<- app-2 str (sha-of "app-2"))
  (<- app-6 str (sha-of "app-6"))
  (<- lib-1 str (sha-of "lib-1"))
  (val expected (frozenset #(#(app-2 app-6) #(lib-1 lib-1))))
  (<- forward frozenset (diffed-sources known))
  (assert (= forward expected) forward)
  (<- backward frozenset (diffed-sources (tuple (reversed known))))
  (assert (= backward expected) backward)
  True)


(deftest test-the-newest-root-holding-the-repo-is-the-copy-source
  (<- world EnvWorld (base-world))
  (<- six WorldCommit (app-commit "app-6" LOCK "V = 6\n"))
  (<- ok bool (run-in-world (replace world :remotes (tuple (gfor r world.remotes (if (= r.url APP-URL) (replace r :commits (+ r.commits #(six))) r))))
                            (latest-source-scenario)))
  (assert ok))


(val TOOLS-URL "file:///remotes/tools.git")


(defk with-tools [env tools]
  {:pre [(: env RuntimeEnv) (: tools str)] :post [(: % RuntimeEnv)]}
  "宣言 env に 3 つ目の repo(tools の commit の名 tools)を足すため(repo の組の違う宣言を作る)。"
  (<- tools-sha str (sha-of tools))
  (replace env :repos (+ env.repos #((RepoCheckout :name "tools" :url TOOLS-URL :commit tools-sha)))
               :import-roots (+ env.import-roots #("tools/src"))))


(defk per-repo-source-scenario []
  {:pre [] :post [(: % bool)]}
  "写し元は repo ごとに選ぶ: 3 つの repo の宣言は、app と lib を後に完成した 2 つの repo の root から、tools を前に完成した 3 つの repo の
   root から写す(repo の組が違う root も、共通の repo の木の写し元になる)。"
  (<- base RuntimeEnv (env-of "app-1" "lib-1" LOCK))
  (<- three-env RuntimeEnv (with-tools base "tools-1"))
  (<- older EnvReady (prepare three-env #()))
  (<- two-env RuntimeEnv (env-of "app-2" "lib-1" LOCK))
  (<- known-1 tuple (known-of older))
  (<- newer EnvReady (prepare two-env known-1))
  (<- newer-parts tuple (part-of newer "app"))
  (assert (= (get newer-parts 0) "copy") "repo の組の違う 3 つの repo の root からも写す")
  (<- known tuple (known-of older newer))
  (<- lock-base RuntimeEnv (env-of "app-3" "lib-1" (+ LOCK "rich==13.9.4 top=rich\n")))
  (<- target RuntimeEnv (with-tools lock-base "tools-1"))
  (<- before EnvWorldLog (read-world-log))
  (<- ready (| EnvReady EnvFailure) (prepare target known))
  (assert (isinstance ready EnvReady) ready)
  (<- after EnvWorldLog (read-world-log))
  (<- app-2 str (sha-of "app-2"))
  (<- app-3 str (sha-of "app-3"))
  (<- lib-1 str (sha-of "lib-1"))
  (<- tools-1 str (sha-of "tools-1"))
  (val diffed (frozenset (cut after.diffed (len before.diffed) None)))
  (assert (= diffed (frozenset #(#(app-2 app-3) #(lib-1 lib-1) #(tools-1 tools-1)))) diffed)
  (for [name ["app" "lib" "tools"]]
    (<- part tuple (part-of ready name))
    (assert (= (get part 0) "copy") #(name part)))
  True)


(deftest test-each-repo-picks-its-own-copy-source
  (<- world EnvWorld (base-world))
  (<- tools WorldCommit (lib-commit "tools-1" ""))
  (val tools-commit (replace tools :files #((WorldFile :path "src/tool/__init__.py" :text "Z = 3\n"))))
  (<- ok bool (run-in-world (replace world :remotes (+ world.remotes #((WorldRemote :url TOOLS-URL :commits #(tools-commit)))))
                            (per-repo-source-scenario)))
  (assert ok))


(defk missing-old-commit-scenario []
  {:pre [] :post [(: % bool)]}
  "写し元の commit が mirror に無い(mirror を作り直した・古い commit を片づけた)時は、写さず全部を展開し、理由を記録に残す。木は新しい
   commit の木そのもの。"
  (<- first EnvReady (prepare-app "app-1" "lib-1" #()))
  (<- mirrors tuple (world-files "/state/mirrors/"))
  (for [m mirrors :if (.endswith m.path "/fetched")]
    (<- (WriteText m.path "")))
  (<- known tuple (known-of first))
  (<- second (prepare-app "app-2" "lib-1" known))
  (assert (isinstance second EnvReady) second)
  (<- app-part tuple (part-of second "app"))
  (<- lib-part tuple (part-of second "lib"))
  (assert (= #((get app-part 0) (get lib-part 0)) #("expand" "copy")) "app の旧い commit は mirror に無い・lib は同じ commit を取り直すので写せる")
  (<- a2 WorldCommit (app-commit "app-2" LOCK "V = 2\n"))
  (<- tree dict (source-files second "app"))
  (<- expected dict (commit-files a2))
  (assert (= tree expected) tree)
  (<- log EnvWorldLog (read-world-log))
  (assert (any (gfor n log.notes (and (in "写し元の commit" n) (in "mirror に無い" n)))) log.notes)
  True)


(deftest test-a-missing-source-commit-falls-back-to-expanding
  (<- world EnvWorld (base-world))
  (<- ok bool (run-in-world world (missing-old-commit-scenario)))
  (assert ok))


(defk broken-source-scenario []
  {:pre [] :post [(: % bool)]}
  "写し元の root の file が欠けていて cp が失敗する時は、途中まで写した木を空にして全部を展開に戻す(欠けた file の分も正しく置く)。"
  (<- first EnvReady (prepare-app "app-1" "lib-1" #()))
  (<- (RemoveTree (.format "{}/app/vendor/tool.py" first.root)))
  (<- known tuple (known-of first))
  (<- second (prepare-app "app-2" "lib-1" known))
  (assert (isinstance second EnvReady) second)
  (<- app-part tuple (part-of second "app"))
  (<- lib-part tuple (part-of second "lib"))
  (assert (= #((get app-part 0) (get lib-part 0)) #("expand" "copy")) "欠けていない lib は写す")
  (<- a2 WorldCommit (app-commit "app-2" LOCK "V = 2\n"))
  (<- tree dict (source-files second "app"))
  (<- expected dict (commit-files a2))
  (assert (= tree expected) tree)
  (<- log EnvWorldLog (read-world-log))
  (assert (any (gfor n log.notes (and (in "hardlink で写せない" n) (in "app" n)))) log.notes)
  True)


(deftest test-a-broken-copy-source-falls-back-to-expanding
  (<- world EnvWorld (base-world))
  (<- ok bool (run-in-world world (broken-source-scenario)))
  (assert ok))


(deftest test-the-repo-identity-is-the-name-and-the-url-without-the-commit
  ;; 木の写し元を選ぶ repo の同一性(repo-source-material)は名と url の正体で、版(commit)が替わっても変わらず、url の正体と名で変わる。
  ;; 同じ repo の綴りの違い(https と scp の形)は同じ repo になる(#3693)。置き場の鍵 env-key は commit と綴りで変わる(意味を変えない)。
  (<- base RuntimeEnv (env-of "app-1" "lib-1" LOCK))
  (<- newer RuntimeEnv (env-of "app-2" "lib-2" LOCK))
  (val app (get base.repos 0))
  (<- i-base dict (repo-source-material app))
  (<- i-newer dict (repo-source-material (get newer.repos 0)))
  (assert (= i-base i-newer) "commit だけ違う repo は同じ repo")
  (<- e-base str (env-key base PLATFORM))
  (<- e-newer str (env-key newer PLATFORM))
  (assert (!= e-base e-newer) "置き場の鍵は commit で変わる")
  (<- i-url dict (repo-source-material (replace app :url "file:///remotes/other.git")))
  (<- i-name dict (repo-source-material (replace app :name "app-old")))
  (assert (and (!= i-base i-url) (!= i-base i-name) (!= i-url i-name)) #(i-url i-name))
  (val https (replace base :repos #((replace app :url "https://github.com/Owner/App.git") (get base.repos 1))))
  (val scp (replace base :repos #((replace app :url "git@GitHub.com:Owner/App") (get base.repos 1))))
  (<- i-https dict (repo-source-material (get https.repos 0)))
  (<- i-scp dict (repo-source-material (get scp.repos 0)))
  (assert (= i-https i-scp) "綴りの違う同じ repo は同じ repo")
  (<- e-https str (env-key https PLATFORM))
  (<- e-scp str (env-key scp PLATFORM))
  (assert (!= e-https e-scp) "置き場の鍵は綴りも含む(意味を変えない)"))


;; 失敗ケース(#3858): bytecode は source の中身で引く保存先から書くので、完成済みの root を知らない準備(新しい worker・空の /work・
;; テストの 1 台 — known が空)でも、中身の同じ source は焼かない。焼くのは前の版から中身の変わった app/__init__.py だけ。直す前は
;; 引き継ぎ元(前の root)が無いと全部を焼いた(模擬の道具の rebuilt が app と lib の全部で赤)。
(defk no-known-root-scenario []
  {:pre [] :post [(: % bool)]}
  "app の commit だけ変えた 2 つ目の準備を、1 つ目の root を知らせずに(known = 空)走らせ、焼く道具が app の変わった source だけを焼き、
   ほかを保存先から書く事を確かめるため。"
  (<- first-env RuntimeEnv (env-of "app-1" "lib-1" LOCK))
  (<- first EnvReady (prepare first-env #()))
  (<- before EnvWorldLog (read-world-log))
  (<- second-env RuntimeEnv (env-of "app-2" "lib-1" LOCK))
  (<- second (prepare second-env #()))
  (assert (isinstance second EnvReady) second)
  (<- after EnvWorldLog (read-world-log))
  (val baked (cut after.rebuilt (len before.rebuilt) None))
  (assert (= baked #(#((.format "{}/app" second.root) #("app/__init__.py")))) baked)
  (assert (> (- after.stored before.stored) 0) after)
  True)


(deftest test-a-root-with-no-known-root-bakes-only-the-changed-sources
  (<- world EnvWorld (base-world))
  (<- ok bool (run-in-world world (no-known-root-scenario)))
  (assert ok))


(defk lock-change-scenario []
  {:pre [] :post [(: % bool)]}
  "筋書き 3: lock を変える(Hy の版は同じ)→ 新しいキー・増えた package だけ download・bytecode は中身の同じ source を保存先から書き、
   変わった source だけを焼く(#3706・#3858 — 依存を 1 本足しただけで木の全部を焼き直さない)。"
  (<- env-1 RuntimeEnv (env-of "app-1" "lib-1" LOCK))
  (<- first EnvReady (prepare env-1 #()))
  (<- known tuple (known-of first))
  (<- before EnvWorldLog (read-world-log))
  (<- env-3 RuntimeEnv (env-of "app-3" "lib-1" (+ LOCK "rich==13.9.4 top=rich\n")))
  (<- changed (prepare env-3 known))
  (<- after EnvWorldLog (read-world-log))
  (assert (isinstance changed EnvReady) changed)
  (assert (!= changed.key first.key))
  (assert (= changed.downloaded 1))
  (assert (> (- after.stored before.stored) 0) "lock だけ違っても中身の同じ source は保存先から書く")
  ;; app の木で焼くのは、app-1 から変わった source(app/__init__.py)の 1 つだけ — 変わらない vendor/tool.py は保存先から書く。
  (<- hy-version (| str None) (marker-hy-version changed))
  (assert (= hy-version HY-VERSION) hy-version)
  (<- files tuple (world-files changed.root))
  (val marker (json.loads (next (gfor f files :if (= f.path (.format "{}/{}" changed.root ENV-MARKER)) f.text))))
  (val app-tree (next (gfor t (get marker "bytecode" "trees") :if (= (get t "name") "app") t)))
  (assert (= #((get app-tree "rebuilt") (get app-tree "stored")) #(1 1)) app-tree)
  True)


(deftest test-changing-the-lock-downloads-only-the-new-packages
  (<- world EnvWorld (base-world))
  (<- ok bool (run-in-world world (lock-change-scenario)))
  (assert ok))


(defk hy-change-scenario []
  {:pre [] :post [(: % bool)]}
  "lock の hy の行の版を変える → 完成マーカーに新しい venv の Hy の compiler の版が載る(#3706 — Hy の source の保存先の鍵は Hy の版を
   含むので、別の compiler で焼いた code は使わない — 鍵の確かめは doeff-hy の code_store の検)。"
  (<- env-1 RuntimeEnv (env-of "app-1" "lib-1" LOCK))
  (<- first EnvReady (prepare env-1 #()))
  (<- known tuple (known-of first))
  (<- env-hy RuntimeEnv (env-of "app-hy" "lib-1" HY-2-LOCK))
  (<- changed (prepare env-hy known))
  (assert (isinstance changed EnvReady) changed)
  (<- hy-version (| str None) (marker-hy-version changed))
  (assert (= hy-version "1.2.0") hy-version)
  True)


(deftest test-changing-the-hy-version-records-it-in-the-marker
  (<- world EnvWorld (base-world))
  (<- ok bool (run-in-world world (hy-change-scenario)))
  (assert ok))


(defk native-change-scenario []
  {:pre [] :post [(: % bool)]}
  "筋書き 5: native の source を変える → build が 1 回だけ増え、同じ source の次の root は wheel を使い回す。"
  (<- env-1 RuntimeEnv (env-of "app-1" "lib-1" LOCK))
  (<- first EnvReady (prepare env-1 #()))
  (<- before EnvWorldLog (read-world-log))
  (<- env-lib-2 RuntimeEnv (env-of "app-1" "lib-2" LOCK))
  (<- known-1 tuple (known-of first))
  (<- changed EnvReady (prepare env-lib-2 known-1))
  (<- mid EnvWorldLog (read-world-log))
  (<- env-2 RuntimeEnv (env-of "app-2" "lib-2" LOCK))
  (<- known-2 tuple (known-of first changed))
  (<- again EnvReady (prepare env-2 known-2))
  (<- after EnvWorldLog (read-world-log))
  (assert (= (- mid.builds before.builds) 1))
  (assert (= changed.built 1))
  (assert (= (- after.builds mid.builds) 0))
  (assert (= again.built 0))
  True)


(deftest test-changing-the-native-source-builds-once
  (<- world EnvWorld (base-world))
  (<- ok bool (run-in-world world (native-change-scenario)))
  (assert ok))


(defk concurrent-wheel-scenario []
  {:pre [] :post [(: % bool)] :tags {:context "runtime-env" :role "program"}}
  "同じ native の source(同じ wheel のキー)の 2 つの準備を並行させる筋: 錠を待つので build は 1 回で、両方とも完成する(#835)。"
  (<- before EnvWorldLog (read-world-log))
  (<- env-1 RuntimeEnv (env-of "app-1" "lib-1" LOCK))
  (<- env-2 RuntimeEnv (env-of "app-2" "lib-1" LOCK))
  (<- one Task (Spawn (prepare env-1 #())))
  (<- two Task (Spawn (prepare env-2 #())))
  (<- results list (Gather one two))
  (<- after EnvWorldLog (read-world-log))
  (assert (all (gfor r results (isinstance r EnvReady))) results)
  (assert (= (- after.builds before.builds) 1) (.format "build は 1 回のはずが {} 回" (- after.builds before.builds)))
  True)


(deftest test-two-concurrent-preparations-of-one-wheel-build-it-once
  (<- world EnvWorld (base-world))
  (<- ok bool (run-in-world world (concurrent-wheel-scenario)))
  (assert ok))


(defk three-repos-scenario []
  {:pre [] :post [(: % bool)]}
  "筋書き 7: repo を 3 つ → 3 つのツリーが root の下に兄弟で並び、import の根が宣言の順で .pth に並ぶ。"
  (<- base RuntimeEnv (env-of "app-1" "lib-1" LOCK))
  (<- tools-sha str (sha-of "tools-1"))
  (val env (replace base
                    :repos (+ base.repos #((RepoCheckout :name "tools" :url "file:///remotes/tools.git" :commit tools-sha)))
                    :import-roots #("tools/src" "app/." "lib/.")))
  (<- ready (prepare env #()))
  (assert (isinstance ready EnvReady) ready)
  (<- files dict (files-under ready.root))
  (for [name ["app" "lib" "tools"]]
    (assert (any (gfor p files (.startswith p (.format "{}/{}/" ready.root name)))) name))
  (assert (= (get files (.format "{}/.venv/lib/python3.14/site-packages/{}" ready.root ROOTS-PTH))
             (.format "{0}/tools/src\n{0}/app\n{0}/lib\n" ready.root)))
  True)


(deftest test-three-repos-sit-side-by-side-with-roots-in-declared-order
  (<- world EnvWorld (base-world))
  (<- tools WorldCommit (lib-commit "tools-1" ""))
  (val tools-commit (replace tools :files #((WorldFile :path "src/tool/__init__.py" :text "Z = 3\n"))))
  (<- ok bool (run-in-world (replace world :remotes (+ world.remotes #((WorldRemote :url "file:///remotes/tools.git"
                                                                                    :commits #(tools-commit)))))
                            (three-repos-scenario)))
  (assert ok))


(defclass StageMarks []
  "seen-stages の記録: names = 準備の Program が出した進みの印(StageStarted)の名(出した順)。"
  (defn #^ None __init__ [self]
    (setv #^ (get tuple #(str ...)) self.names #())
    None))


(defhandler seen-stages [#^ StageMarks marks]
  ;; 引数に残す理由: 検ごとに別の記録を持つ。進みの印の名を数え、外側の翻訳(env-world の env-translation)へそのまま渡す。
  (StageStarted [name]
    (setv marks.names (+ marks.names #(name)))
    (<- effect)
    (resume None)))


(defk one-bake-scenario []
  {:pre [] :post [(: % bool)]}
  "筋書き 7 の root(焼く根を持つ repo の木 3 つ)の準備で、bytecode の焼きの子 process が 1 回だけ起き、3 つの木を全部焼く事を確かめるため。"
  (<- before EnvWorldLog (read-world-log))
  (<- ok bool (three-repos-scenario))
  (<- after EnvWorldLog (read-world-log))
  (assert (= (- after.compiles before.compiles) 1)
          (.format "焼きの子 process は 1 回のはずが {} 回(木ごとに起こしている)" (- after.compiles before.compiles)))
  (assert (= (sorted (gfor #(tree _) after.compiled-trees (get (.rsplit tree "/" 1) 1))) ["app" "lib" "tools"]) after.compiled-trees)
  ok)


(deftest test-the-bytecode-stage-bakes-every-tree-in-one-call-and-marks-progress-around-it
  ;; 失敗ケース(c): 焼く根を持つ repo の木 3 つを、bytecode の焼きの子 process 1 回で焼く — 木ごとに起こすと、木 1 つの終わりを待つ間
  ;; ほかの core が遊ぶ。木ごとの呼びに戻すと、模擬の数え(焼きの呼びの回数)が 3 になって赤。
  ;; 進みの印: 1 回の焼きの前と後に触り直す(#3515 — 頭の印だけでは、bytecode を 267.9 秒焼いている準備も worker から停滞に見えた)。
  ;; = 頭の印 1 つ + 前と後の 2 つ。tree は頭の印 1 つ + repo ごとの頭(3 つ)。ほかの処理ステージは頭の印だけ。
  (<- world EnvWorld (base-world))
  (<- tools WorldCommit (lib-commit "tools-1" ""))
  (val tools-commit (replace tools :files #((WorldFile :path "src/tool/__init__.py" :text "Z = 3\n"))))
  (val marks (StageMarks))
  (<- handlers list (env-world (replace world :remotes (+ world.remotes #((WorldRemote :url "file:///remotes/tools.git"
                                                                                       :commits #(tools-commit)))))))
  (<- ok bool ((state) ((sim-time-handler :clock (SimClock)) (with-handlers (+ handlers [(seen-stages marks)]) (one-bake-scenario)))))
  (assert ok)
  (assert (= marks.names #("disk" "mirror" "tree" "tree" "tree" "tree" "lock" "venv" "native" "sync" "wheels" "share" "roots" "bytecode" "bytecode" "bytecode" "probe"))
          marks.names))


;; 新しい root の venv の Hy の compiler の版(LOCK の hy の行の版 — 完成マーカーに載る・#3706)。
(val HY-VERSION "1.1.0")


;; --- 失敗の組(節 3.6)と反例 ------------------------------------------------------------------

(defk failure-of [env]
  {:pre [(: env RuntimeEnv)] :post [(: % EnvFailure)]}
  "準備が失敗し、完成マーカーを置かなかったことを確かめて失敗を返す。"
  (<- result (prepare env #()))
  (assert (isinstance result EnvFailure) result)
  (<- key str (env-key env PLATFORM))
  (<- files dict (files-under (.format "/state/roots/{}" key)))
  (assert (not (any (gfor p files (.endswith p ENV-MARKER)))) "失敗した root に完成マーカーは無い")
  result)


(defk expect-failure [world env kind retryable]
  {:pre [(: world EnvWorld) (: env RuntimeEnv) (: kind EnvFailureKind) (: retryable bool)] :post [(: % bool)]}
  "world の下で env を準備すると kind の失敗(一時か恒久かも)になる。"
  (<- handlers list (env-world world))
  (<- failure EnvFailure ((state) ((sim-time-handler :clock (SimClock)) (with-handlers handlers (failure-of env)))))
  (assert (= failure.kind kind) (.format "{} のはずが {}: {}" kind failure.kind failure.detail))
  (assert (= failure.retryable retryable) failure)
  True)


(deftest test-each-failure-comes-back-as-its-kind
  (<- world EnvWorld (base-world))
  (<- env RuntimeEnv (env-of "app-1" "lib-1" LOCK))
  ;; 届かない(鍵の表に無い url は断らない — test-a-url-missing-from-the-key-table-is-cloned-without-a-key)
  (<- (expect-failure (replace world :unreachable (frozenset #(APP-URL))) env EnvFailureKind.REPO-UNREACHABLE True))
  ;; commit を push しない
  (<- unpushed RuntimeEnv (env-of "app-unpushed" "lib-1" LOCK))
  (<- (expect-failure world unpushed EnvFailureKind.COMMIT-MISSING False))
  ;; lock の hash を 1 文字変える
  (val h env.project.lock-sha256)
  (val wrong (+ (if (= (get h 0) "0") "1" "0") (cut h 1 None)))
  (<- (expect-failure world (replace env :project (replace env.project :lock-sha256 wrong)) EnvFailureKind.LOCK-MISMATCH False))
  ;; uv を失敗させる
  ;; 世界は uv の側の語で失敗を宣言し、業務の kind と一時かは翻訳が uv の出力と終わりから読み分ける。
  (for [#(fault kind retryable) [#(UvFault.LOCK-OUTDATED EnvFailureKind.LOCK-STALE False)
                                 #(UvFault.INDEX-UNREACHABLE EnvFailureKind.SYNC-FAILED True)
                                 #(UvFault.SDIST-BUILD-ERROR EnvFailureKind.SYNC-FAILED False)
                                 #(UvFault.NO-INTERPRETER EnvFailureKind.PYTHON-UNAVAILABLE True)
                                 ;; signal 9 で殺されたが cgroup の oom_kill は増えない = 今までどおり一時の native-build-failed
                                 #(UvFault.BUILD-KILLED EnvFailureKind.NATIVE-BUILD-FAILED True)
                                 ;; cgroup の memory の上限で殺された(signal 9・oom_kill が増えた)= 恒久の memory-killed(#3668)
                                 #(UvFault.BUILD-MEMORY-KILLED EnvFailureKind.MEMORY-KILLED False)
                                 #(UvFault.BUILD-ERROR EnvFailureKind.NATIVE-BUILD-FAILED False)]]
    (<- (expect-failure (replace world :uv-failure (UvFailure :fault fault :detail "uv の失敗")) env kind retryable)))
  ;; 空きを 0 にする
  (<- (expect-failure (replace world :disk-free 0) env EnvFailureKind.DISK-FULL True))
  ;; 子の約束の版が worker の扱える範囲の外
  (<- (expect-failure (replace world :child-protocol 99) env EnvFailureKind.ENV-INCOMPATIBLE False)))


(defk fetch-after-mirror-scenario [unreachable expected-kind expected-retryable]
  {:pre [(: unreachable frozenset) (: expected-kind EnvFailureKind) (: expected-retryable bool)] :post [(: % bool)]
   :tags {:context "runtime-env" :role "program"}}
  "mirror が在る状態で次の commit を取りに行く筋: 1 回目の準備で mirror を作り、届かない url を差し替えて、次の commit の準備の失敗を読む。"
  (<- env-1 RuntimeEnv (env-of "app-1" "lib-1" LOCK))
  (<- first (prepare env-1 #()))
  (assert (isinstance first EnvReady) first)
  (<- (set-unreachable unreachable))
  (<- unpushed RuntimeEnv (env-of "app-unpushed" "lib-1" LOCK))
  (<- failure EnvFailure (failure-of unpushed))
  (assert (= failure.kind expected-kind) (.format "{} のはずが {}: {}" expected-kind failure.kind failure.detail))
  (assert (= failure.retryable expected-retryable) failure)
  True)


(deftest test-a-fetch-that-cannot-reach-an-existing-mirror-is-unreachable-not-missing
  ;; mirror が在る状態で remote に届かなくなると、無い commit ではなく一時の届かない(repo-unreachable)で答える。
  (<- world EnvWorld (base-world))
  (<- ok bool (run-in-world world (fetch-after-mirror-scenario (frozenset #(APP-URL)) EnvFailureKind.REPO-UNREACHABLE True)))
  (assert ok)
  ;; 反例: 届く remote に commit が無い時は、恒久の commit-missing のまま。
  (<- missing-ok bool (run-in-world world (fetch-after-mirror-scenario (frozenset) EnvFailureKind.COMMIT-MISSING False)))
  (assert missing-ok))


;; --- 宣言の url の綴りと worker の鍵の表(2026-09-28 の事故 — daily-verify が 10 分落ちた)------------------------------
;; 送り手の checkout の remote が ssh(git@github.com:o/r.git)でも、鍵の表が同じ repo を https で持っていれば、同じ repo として
;; clone は表の綴りで行う(表は鍵の表 1 つ — 宣言の側に綴りの表を持たない)。鍵の表は url を断らない(2026-10-05 に断る分岐と
;; repo-denied を外した): 表に無い url は宣言の綴りのまま鍵なしで clone へ進む。

(val LIB-HTTPS "https://github.com/o/lib.git")


(defk https-lib-world []
  {:pre [] :post [(: % EnvWorld)]}
  "鍵の表の綴りを https に揃えた世界を作るため(lib の remote を LIB-HTTPS に置き換える — 鍵の表は世界の remote の url から作られる)。"
  (<- world EnvWorld (base-world))
  (replace world :remotes (tuple (gfor r world.remotes (if (= r.url LIB-URL) (replace r :url LIB-HTTPS) r)))))


(defk lib-spelled-env [url]
  {:pre [(: url str)] :post [(: % RuntimeEnv)]}
  "lib を url の綴りで名指す宣言を作るため(送り手の checkout の remote の綴りがそのまま入った宣言の再現)。"
  (<- env RuntimeEnv (env-of "app-1" "lib-1" LOCK))
  (replace env :repos (tuple (gfor r env.repos (if (= r.name "lib") (replace r :url url) r)))))


(defk cloned-as-scenario [env expected]
  {:pre [(: env RuntimeEnv) (: expected tuple)] :post [(: % bool)]}
  "宣言が準備でき(断られず)、mirror が expected の綴りの url で clone されたことを確かめるため — worker が取りに行った綴りを外から読む。"
  (<- ready (prepare env #()))
  (assert (isinstance ready EnvReady) ready)
  (<- mirrors dict (files-under "/state/mirrors"))
  (val urls (sorted (gfor [path text] (.items mirrors) :if (.endswith path "/remote-url") text)))
  (assert (= urls (sorted expected)) urls)
  True)


(deftest test-an-ssh-spelling-of-a-listed-https-repo-is-prepared-with-the-listed-spelling
  (<- world EnvWorld (https-lib-world))
  (<- env RuntimeEnv (lib-spelled-env "git@github.com:o/lib.git"))
  (<- ok bool (run-in-world world (cloned-as-scenario env #(APP-URL LIB-HTTPS))))
  (assert ok)
  ;; 反例: 鍵の表から外した repo を別の綴りで名指すと、表の綴りには引き当てず、宣言の綴りのまま clone する(断らない)。
  (<- unlisted bool (run-in-world (replace world :unlisted (frozenset #(LIB-HTTPS)))
                                  (cloned-as-scenario env #(APP-URL "git@github.com:o/lib.git"))))
  (assert unlisted)
  ;; 反例: 別の owner の同じ名の repo は同じ repo ではない — 表の綴り(o/lib)に引き当てず、宣言の綴り(p/lib)のまま clone する。
  (<- other RuntimeEnv (lib-spelled-env "git@github.com:p/lib.git"))
  (<- other-ok bool (run-in-world world (cloned-as-scenario other #(APP-URL "git@github.com:p/lib.git"))))
  (assert other-ok))


(deftest test-a-url-missing-from-the-key-table-is-cloned-without-a-key
  ;; 鍵の表は url に deploy key を結ぶだけで、url を断らない。表に無い url は鍵なしで clone へ進む。
  (<- world EnvWorld (base-world))
  (<- env RuntimeEnv (env-of "app-1" "lib-1" LOCK))
  ;; 表に無い非公開の repo(鍵なしでは読めない — 模擬では届かない url)は、断りではなく clone の失敗(一時の repo-unreachable)で返る。
  (<- (expect-failure (replace world :unlisted (frozenset #(LIB-URL)) :unreachable (frozenset #(LIB-URL)))
                      env EnvFailureKind.REPO-UNREACHABLE True))
  ;; lib だけ表に無い: 断らずに宣言の綴りで clone し、root を完成させる。
  (<- one bool (run-in-world (replace world :unlisted (frozenset #(LIB-URL))) (cloned-as-scenario env #(APP-URL LIB-URL))))
  (assert one)
  ;; 表が空(--repo-keys が空の worker): どの url も断らない。
  (<- empty bool (run-in-world (replace world :unlisted (frozenset (gfor r world.remotes r.url)))
                               (cloned-as-scenario env #(APP-URL LIB-URL))))
  (assert empty))


(deftest test-a-third-party-package-shadowing-a-root-is-refused
  ;; 反例: 第三者の package が根と同じ最上位の名(app)を持つと、根の module が隠れるので env-incompatible で断る。
  (<- world EnvWorld (base-world))
  (<- shadow RuntimeEnv (env-of "app-shadow" "lib-1" (+ LOCK "vendor-shadow==1.0 top=app\n")))
  (<- (expect-failure world shadow EnvFailureKind.ENV-INCOMPATIBLE False)))


(defclass StallMarks []
  "slow-trees の記録: stamps = 進みの印(StageStarted)を出した刻(GetMonotonic の秒・出した順)。"
  (defn #^ None __init__ [self]
    (setv #^ (get tuple #(str ...)) self.names #())
    (setv #^ (get tuple #(float ...)) self.stamps #())
    None))


(defhandler slow-trees [#^ StallMarks marks #^ float seconds]
  ;; 引数に残す理由: 検ごとに別の記録と秒を持つ。木 1 本の展開に seconds かかる世界の代役: 木を置く前に眠り、進みの印を出した刻を記録して通す。
  (MaterializeTree [mirror commit dest source]
    (<- (Delay seconds))
    (<- placed effect)
    (resume placed))
  (StageStarted [name]
    (<- now float (GetMonotonic))
    (setv marks.names (+ marks.names #(name)))
    (setv marks.stamps (+ marks.stamps #(now)))
    (<- effect)
    (resume None)))


(deftest test-three-slow-trees-are-never-stalled-when-each-one-is-within-the-window
  ;; 条 c54593ac6: repo 3 本の tree が 1 本 400 秒(合計 1200 秒 > stall-seconds 600)かかっても、印は repo ごとに触り直されるので、
  ;; 印と印の間は 1 本ぶんの 400 秒で、停滞の期限(prepare-overdue)に当たらない。repo ごとの印を外すと tree の頭の 1 回だけになり、
  ;; 次の印(lock の頭)まで 1200 秒空いて赤になる。
  (<- world EnvWorld (base-world))
  (<- tools WorldCommit (lib-commit "tools-1" ""))
  (val tools-commit (replace tools :files #((WorldFile :path "src/tool/__init__.py" :text "Z = 3\n"))))
  (val marks (StallMarks))
  (val limits (PrepareLimits))
  (<- handlers list (env-world (replace world :remotes (+ world.remotes #((WorldRemote :url "file:///remotes/tools.git"
                                                                                       :commits #(tools-commit)))))))
  (<- ok bool ((state) ((sim-time-handler :clock (SimClock))
                         (with-handlers (+ handlers [(slow-trees marks 400.0)]) (three-repos-scenario)))))
  (assert ok)
  (val tree-at (.index marks.names "tree"))
  (val after-tree (cut marks.stamps tree-at None))
  (assert (> (- (get marks.stamps (+ (.index marks.names "lock") 0)) (get marks.stamps tree-at)) limits.stall-seconds)
          "tree の処理ステージ全体は stall-seconds を越える")
  (for [#(before after) (zip marks.stamps (cut marks.stamps 1 None))]
    (<- overdue bool (prepare-overdue before after limits))
    (assert (not overdue) (.format "印の間が {} 秒空いた" (- after before))))
  (assert after-tree))


;; --- mirror の fetch を 1 本に並べる・取った量の記録・遅い道の行(2026-11-17 — HDD の上の mirror へ fetch が並んで disk を取り合い、
;; 準備が上限で止められた)---------------------------------------------------------------------------------------------------
;; 同じ mirror への commit の fetch は mirror の錠の中で 1 本ずつ打ち、錠を待つ間に同じ commit を取った準備の後の準備は fetch を打たない。
;; commit が mirror に在る準備は fetch を 0 回打つ。fetch ごとに取った量と秒、fetch を打たずに済んだ準備、遅い道(clone・全部の head の
;; fetch・ref を進められない・錠を待つ)を、git の命令を始める前に準備の記録の 1 行に出す。反例 = 直す前の形(錠の外で fetch・記録の
;; 行なし)は、並んだ 2 つの準備が同じ commit を 2 回 fetch して赤。

(defk notes-with [notes words]
  {:pre [(: notes tuple) (: words str)] :post [(: % tuple)]}
  "記録の行のうち words を含む物。"
  (tuple (gfor n notes :if (in words n) n)))


(defk mirror-path-of [url]
  {:pre [(: url str)] :post [(: % str)]}
  "url の模擬の mirror の dir(mirror の remote-url の file から引く)。"
  (<- mirrors dict (files-under "/state/mirrors"))
  (posixpath.dirname (next (gfor [path text] (.items mirrors) :if (and (.endswith path "/remote-url") (= text url)) path))))


(defk fetching-holder [mirror commit seconds]
  {:pre [(: mirror str) (: commit str) (: seconds float)] :post [(: % None)]}
  "別の準備の fetch の代役: mirror の錠を取り、後の準備が錠を待ち始める(待つ行を記録に出す)まで fetch を続け(seconds ごとに記録を
   読む・仮想の時間)、commit を mirror に取って錠を放す。"
  (<- held LockHeld (AcquireLock (posixpath.join "/state/locks" (+ "mirror-" (.removesuffix (posixpath.basename mirror) ".git")))))
  (var waiting False)
  (var rounds 0)
  (while (and (not waiting) (< rounds 1000))
    (:= rounds (+ rounds 1))
    (<- (Delay seconds))
    (<- log EnvWorldLog (read-world-log))
    (<- told tuple (notes-with log.notes "mirror の錠を別の準備が持つので待つ"))
    (:= waiting (bool told)))
  (<- fetched (| str FileFailed) (ReadText (posixpath.join mirror "fetched")))
  (<- (WriteText (posixpath.join mirror "fetched") (+ fetched commit "\n")))
  (<- (ReleaseLock held))
  None)


(defk concurrent-fetch-scenario []
  {:pre [] :post [(: % bool)] :tags {:context "runtime-env" :role "program"}}
  "mirror を作った後に、別の準備が mirror の錠を持って app-2 を fetch している間に、app-2 を待つ準備を始める筋: 後の準備は錠を待つ前に
   行を出し(mirror を揃える所で — 錠は clone と fetch で同じ)、錠を取った後に commit を読み直して fetch を打たない。"
  (<- env-1 RuntimeEnv (env-of "app-1" "lib-1" LOCK))
  (<- first (prepare env-1 #()))
  (assert (isinstance first EnvReady) first)
  (<- before EnvWorldLog (read-world-log))
  (<- app-2 str (sha-of "app-2"))
  (<- mirror str (mirror-path-of APP-URL))
  (<- env-2 RuntimeEnv (env-of "app-2" "lib-1" LOCK))
  (<- holder Task (Spawn (fetching-holder mirror app-2 1.0)))
  (<- waiter Task (Spawn (prepare env-2 #())))
  (<- results list (Gather holder waiter))
  (<- after EnvWorldLog (read-world-log))
  (assert (isinstance (get results 1) EnvReady) results)
  (val notes (cut after.notes (len before.notes) None))
  (assert (= (- after.fetches before.fetches) 0) #("錠の中で別の準備が取った commit は fetch しない" notes))
  (<- waited tuple (notes-with notes (.format "mirror の錠を別の準備が持つので待つ: url={}" APP-URL)))
  (assert (= (len waited) 1) #("後の準備は錠を待つ前に行を出す" notes))
  (<- shared tuple (notes-with notes (.format "fetch しない(commit は mirror に在る): mirror={} commit={}" mirror app-2)))
  (assert (= (len shared) 1) #("後の準備は先の fetch が取った commit を使う" notes))
  (assert (< (.index notes (get waited 0)) (.index notes (get shared 0))) notes)
  True)


(defk fetch-lines-scenario []
  {:pre [] :post [(: % bool)] :tags {:context "runtime-env" :role "program"}}
  "fetch ごとに取った量と秒の 1 行を出す筋(mirror を作った後に新しい app の commit を取る)。"
  (<- env-1 RuntimeEnv (env-of "app-1" "lib-1" LOCK))
  (<- first (prepare env-1 #()))
  (assert (isinstance first EnvReady) first)
  (<- before EnvWorldLog (read-world-log))
  (<- app-2 str (sha-of "app-2"))
  (<- env-2 RuntimeEnv (env-of "app-2" "lib-1" LOCK))
  (<- second (prepare env-2 #()))
  (assert (isinstance second EnvReady) second)
  (<- after EnvWorldLog (read-world-log))
  (val notes (cut after.notes (len before.notes) None))
  (assert (= (- after.fetches before.fetches) 1) notes)
  (<- mirror str (mirror-path-of APP-URL))
  (<- lines tuple (notes-with notes (.format "fetch: mirror={} ref={} code=0 objects=1 bytes=1024 seconds=30.0" mirror app-2)))
  (assert (= (len lines) 1) #("fetch の行は取った量と秒を持つ" notes))
  True)


(deftest test-each-fetch-is-logged-with-what-it-took
  (<- world EnvWorld (base-world))
  (<- ok bool (run-in-world (replace world :fetch-seconds 30.0) (fetch-lines-scenario)))
  (assert ok))


(deftest test-two-preparations-waiting-for-one-commit-fetch-it-once
  (<- world EnvWorld (base-world))
  (<- ok bool (run-in-world world (concurrent-fetch-scenario)))
  (assert ok))


(defk present-commits-scenario []
  {:pre [] :post [(: % bool)] :tags {:context "runtime-env" :role "program"}}
  "mirror を clone する準備の後に、同じ commit を持つ別の root の準備をする筋: clone は 1 回目だけで、2 回目は fetch を 0 回打つ。"
  (<- env-1 RuntimeEnv (env-of "app-1" "lib-1" LOCK))
  (<- first (prepare env-1 #()))
  (assert (isinstance first EnvReady) first)
  (<- middle EnvWorldLog (read-world-log))
  (<- clones tuple (notes-with middle.notes "mirror が無いので clone --bare で全部を取る"))
  (assert (= (len clones) 2) #("clone の前に repo ごとに 1 行" middle.notes))
  (assert (in (.format "url={} mirror=" APP-URL) (get clones 0)) clones)
  (<- env-2 RuntimeEnv (env-of "app-1" "lib-1" LOCK :roots #("app/.")))
  (<- second (prepare env-2 #()))
  (assert (isinstance second EnvReady) second)
  (<- after EnvWorldLog (read-world-log))
  (val notes (cut after.notes (len middle.notes) None))
  (assert (= #((- after.fetches middle.fetches) (- after.clones middle.clones)) #(0 0)) notes)
  (<- skipped tuple (notes-with notes "fetch しない(commit は mirror に在る)"))
  (assert (= (len skipped) 2) #("fetch を打たずに済んだ repo ごとに 1 行" notes))
  (<- cloned tuple (notes-with notes "clone --bare"))
  (assert (not cloned) notes)
  True)


(deftest test-a-preparation-whose-commits-are-in-the-mirror-fetches-nothing
  (<- world EnvWorld (base-world))
  (<- ok bool (run-in-world world (present-commits-scenario)))
  (assert ok))


(defk slow-paths-scenario []
  {:pre [] :post [(: % bool)] :tags {:context "runtime-env" :role "program"}}
  "遅い道の行: ref を進められない時と、commit 1 つの fetch で取れずに全部の head を取り直す時に、それぞれ訳・mirror・commit の行を
   その git の命令の前に出す。"
  (<- env-1 RuntimeEnv (env-of "app-1" "lib-1" LOCK))
  (<- first (prepare env-1 #()))
  (assert (isinstance first EnvReady) first)
  (<- marks EnvWorldLog (read-world-log))
  (<- refused tuple (notes-with marks.notes "refs/doeff-env/last-fetched を進められない(次の fetch は古い ref の have から取り直す)"))
  (assert (= (len refused) 2) #("ref を書けない fetch ごとに 1 行" marks.notes))
  (<- app-1 str (sha-of "app-1"))
  (assert (in app-1 (get refused 0)) refused)
  (<- unpushed RuntimeEnv (env-of "app-unpushed" "lib-1" LOCK))
  (<- failure EnvFailure (failure-of unpushed))
  (assert (= failure.kind EnvFailureKind.COMMIT-MISSING) failure)
  (<- after EnvWorldLog (read-world-log))
  (val notes (cut after.notes (len marks.notes) None))
  (assert (= (- after.head-fetches marks.head-fetches) 1) notes)
  (<- told tuple (notes-with notes (.format "commit 1 つの fetch で取れないので全部の head を取り直す: mirror=")))
  (assert (= (len told) 1) notes)
  (<- unpushed-sha str (sha-of "app-unpushed"))
  (assert (in unpushed-sha (get told 0)) told)
  (<- measured tuple (notes-with notes "全部の head の fetch: mirror="))
  (assert (= (len measured) 1) notes)
  (assert (< (.index notes (get told 0)) (.index notes (get measured 0))) #("行は全部の head の fetch を始める前" notes))
  True)


(deftest test-each-slow-fetch-path-is-told-before-it-starts
  (<- world EnvWorld (base-world))
  (<- ok bool (run-in-world (replace world :mark-refused True) (slow-paths-scenario)))
  (assert ok))
