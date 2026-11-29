;; worker の実行環境の root の言い換え env-host(worker/protocol/env_store)の判断の検 — 準備の子 process を起こさない速い版(#2795)。
;;
;; env-host は本物の file system の答え手(os-file-handler)で tmp の dir の上に root を置き、準備は準備の道具(ENV-TOOL)を子 process として
;; 起こす。ここでは、その起こし方(StartProcess・PollProcess)にだけ同じ process の中の答え手 inline-env-tool を挟む: 起こした頼みを
;; 数え、検が終われと言うまで「走っている」と答え、終わる時に頼みの root へ完成マーカーと答えの file を本物の綴り(env-marker->json・
;; answer-json)で書く。準備の中身(git・uv・bytecode)は準備の Program の検(test_env_prepare.hy — 速い模擬)と、本物の縁の検
;; (test_env_careful.hy)が見る。
;;   6 同じキーの準備を 2 回頼む: 準備の道具は 1 回だけ起き(走っている準備を起こし直さない)、終われば READY
;;   8 先読み: 温める表の env を job の前に準備し、task が来た最初の拍で子を起こす(準備を待たない)— 温めていない env は準備を起こす
;;   9 roots の合計が上限を越える: 固定された root・project ごとの新しい 2 つ(今の版と戻し先の版)・worker が作っていない dir は残り、
;;     固定されていない古い root が消える。合計は root ごとの大きさの和で hardlink を重ねて数える(#3732)。共有の disk の空きが最低を
;;     割っても root は消さず、heartbeat で exhausted を名乗り、準備の頼みに空きの最低を載せる(準備の process が disk-full で断る)
;;   準備の期限(#3515): 進みの印が動いている job の準備は、起こしてから長くても止めない・完成の答えを書いて終わりの処理の途中の準備は
;;     期限の拍で止めない・進みの印が停滞の秒(600 秒)動かない準備は今どおり止める。時計は仮想の時計(sim-time-handler)で、進みの印の
;;     file の時刻は os.utime でその時計の物差しに置く。
(require doeff-hy.macros [deftest defk defhandler <- val var])
(require doeff-hy.record [defrecord])
(val MODULE-TAGS {:context "doeff-cluster-test" :role "test"})
(import dataclasses [dataclass replace])  ; dataclass は defrecord の展開が使う
(import json)
(import os)
(import shutil)
(import collections.abc [Callable])
(import pathlib [Path])
(import doeff [Program with-handlers])
(import doeff_core_effects [slog-handler state])
(import doeff_core_effects [SlogEffect])
(import doeff_core_effects [scheduled])
(import doeff_core_effects [os-file-handler])
(import doeff_core_effects [subprocess-handler])
(import doeff_core_effects [ReadText WriteText MakeDirectory RemoveTree CreatePromise CompletePromise Wait]
        doeff_core_effects._file_effects [file-done])
(import doeff_core_effects [StartProcess PollProcess StopProcess RunProcess ProcessOutcome ProcessStarted ProcessRunning ProcessExited
                            ProcessSignalRefused])
(import doeff_time [Delay SetTime SimClock sim-time-handler sync-time-handler])
(import doeff_cluster._shared.core.clock [datetime-of-epoch-ms])
(import doeff_cluster._shared.intent.runtime_env_model [EnvFailureKind])
(import doeff_cluster [RepoCheckout PythonProject RuntimeEnv]
        doeff_cluster._shared.intent.runtime_env_model [CHILD-PROTOCOL])
(import doeff_cluster [runtime-env-of-json env-key] doeff_cluster._shared.core.runtime_env_rules [runtime-env->json])
(import doeff_cluster [ENV-MARKER])
(import doeff_cluster [EnvMarker]
        doeff_cluster._worker.intent.env_prepare_model [EnvReady])
(import doeff_cluster._worker.core.env_prepare [env-marker->json])
(import doeff_cluster._worker.protocol.env_translation [answer-json])
(import doeff_cluster [env-host]
        doeff_cluster._worker.protocol.env_store [EnvSettings ENV-TOOL env-root WARM-REFUSED-LOG MEMORY-UNMEASURED-LOG
                                                   WITHDRAWN-LOG WITHDRAW-UNSTOPPED-LOG SWEPT-MARK])
(import doeff_cluster._worker.core.env_upkeep [DEFAULT-ROOT-BYTES DEFAULT-BUILD-MEMORY-BYTES prepare-layer-dir])
(import doeff_cluster._worker.core.job_cgroup [CLOSE-SCRIPT GROUP-SCRIPT PLACE-SCRIPT prepare-group-dir closing-argv])
(import doeff_cluster._worker.protocol.code_store [PREPARE-TOOL])
(import doeff_cluster [ObserveEnvs])
(import doeff_cluster._worker.protocol.declared [task-spec])
(import doeff_cluster [JobSpec])
(import doeff_cluster [CodeState CodeView PrepareEnv SweepEnvs WithdrawEnvs EnvReport StartJob WorkerPolicy WorldView]
        doeff_cluster._worker.intent.worker_model [WarmEnv WarmChildView WarmChildMark])
(import doeff_cluster [plan])
(import doeff_cluster._worker.core.policy [withdraw-env-actions])
(import doeff_cluster._worker.intent.worker_model [DeclarationRead NotYetRead EnvDisk])
(import doeff_cluster._worker.protocol.observations [ObserveEnvDisk])
(import doeff_cluster._shared.core.clock [now-epoch-ms])
(import doeff_cluster [code-key])
(import doeff_cluster [process-versions])
(import tests.program_rows [SAMPLE-TASK-PROGRAM])
(import tests.clock_fixtures [clock-at])

(val PLATFORM "linux-x86_64")
(val FIRST-PID 70000)   ; 準備の道具の偽の pid の始まり(本物の子の pid と取り違えないよう、答え手が立てた物だけを数える)


(defrecord ToolRun
  "走っている準備の道具 1 本に env-host が渡した file(argv から読む): request = 頼みの file・result = 答えの file・progress = 進みの印の file。"
  (#^ str request)
  (#^ str result)
  (#^ str progress))


(defclass ToolRuns []
  "inline-env-tool の記録: launches = 起こした準備の頼みの file の path(起こした順)・running = 偽の pid → ToolRun・
   released = 走っている準備を終わらせてよいか(検が立てる)・stopped = env-host が止めた準備の偽の pid(止めた順)。"
  (defn #^ None __init__ [self]
    (setv #^ (get tuple #(str ...)) self.launches #())
    (setv #^ (get dict #(int ToolRun)) self.running {})
    (setv #^ bool self.released False)
    (setv #^ (get tuple #(int ...)) self.stopped #())
    ;; 起こした準備の道具の argv(起こした順 — cgroup の層への包みを確かめる)。
    (setv #^ (get tuple #(tuple ...)) self.argvs #())
    ;; 準備の子の止めの argv(撃った順 — core/job_cgroup の CLOSE-SCRIPT)。
    (setv #^ (get tuple #(tuple ...)) self.closes #())
    ;; memory の上限で殺された(答えを書かずに -9 で終わる)とする準備の偽の pid(検が立てる)。
    (setv #^ (get frozenset int) self.killed (frozenset))
    ;; 起こした準備の道具の #(process-group reap-group)(起こした順 — 準備を group ごと止めるか)。
    (setv #^ (get tuple #(tuple ...)) self.grouped #())
    ;; 止めを OS が断る(ProcessSignalRefused で答える)とする準備の偽の pid(検が立てる)。
    (setv #^ (get frozenset int) self.unstoppable (frozenset))
    None))


(defk finish-preparation [request-path result-path]
  {:pre [(: request-path str) (: result-path str)] :post [(: % None)] :tags {:context "doeff-cluster-test" :role "program"}}
  "頼みの root に完成マーカーと、成功の答えの file を本物の綴りで書くため(準備の道具が全部の処理ステージを通った時と同じ形)。"
  (<- text str (ReadText request-path))
  (val request (json.loads text))
  (<- env RuntimeEnv (runtime-env-of-json (get request "env")))
  (val root (get request "root"))
  (<- (file-done (MakeDirectory root)))
  (<- marker dict (env-marker->json (EnvMarker :env env :key (get request "key") :platform (get request "platform") :stages #()
                                               :downloaded 0 :built 0 :interpreter "" :child-protocol CHILD-PROTOCOL)))
  (<- (file-done (WriteText (+ root "/" ENV-MARKER) (json.dumps marker :ensure-ascii False))))
  (<- answer dict (answer-json (EnvReady :env env :key (get request "key") :root root :stages #() :downloaded 0 :built 0
                                         :interpreter "")))
  (<- (file-done (WriteText result-path (json.dumps answer :ensure-ascii False))))
  None)


(defhandler inline-env-tool [#^ ToolRuns runs]
  ;; 引数に残す理由: 検ごとに別の記録(起こした数と、終わらせてよいかの印)を並べる。
  ;; 準備の道具(argv に ENV-TOOL)の起こし方だけに答え、ほかの子 process(uv の cache の prune)は外側の本物の答え手へ渡す。
  (StartProcess [argv cwd env env-mode env-drop stdout-path stderr-path process-group hold-stdin reap-group]
    (if (in ENV-TOOL argv)
        (do (val pid (+ FIRST-PID (len runs.launches)))
            (val request (get argv (+ (.index argv "--request") 1)))
            (val result (get argv (+ (.index argv "--result") 1)))
            (val progress (get argv (+ (.index argv "--progress") 1)))
            (setv runs.launches (+ runs.launches #(request)))
            (setv runs.argvs (+ runs.argvs #((tuple argv))))
            (setv runs.grouped (+ runs.grouped #(#(process-group reap-group))))
            (setv runs.running (| runs.running {pid (ToolRun :request request :result result :progress progress)}))
            (resume (ProcessStarted :pid pid)))
        (do (<- answer (StartProcess :argv argv :cwd cwd :env env :env-mode env-mode :env-drop env-drop :stdout-path stdout-path
                                     :stderr-path stderr-path :process-group process-group :hold-stdin hold-stdin
                                     :reap-group reap-group))
            (resume answer))))
  (PollProcess [pid]
    (cond
      (not-in pid runs.running)
        (do (<- answer (PollProcess pid))
            (resume answer))
      (in pid runs.killed)
        (do (setv runs.running (dfor #(k v) (.items runs.running) :if (!= k pid) k v))
            (resume (ProcessExited :pid pid :exit-code -9)))
      runs.released
        (do (val run (get runs.running pid))
            (<- (finish-preparation run.request run.result))
            (setv runs.running (dfor #(k v) (.items runs.running) :if (!= k pid) k v))
            (resume (ProcessExited :pid pid :exit-code 0)))
      True (resume (ProcessRunning :pid pid))))
  (RunProcess [argv]
    ;; 準備の子の止め(CLOSE-SCRIPT)を数えて成功と答える(本物の cgroup に触らない)。ほかの子は外側の本物の答え手へ渡す。
    (if (in CLOSE-SCRIPT argv)
        (do (setv runs.closes (+ runs.closes #((tuple argv))))
            (resume (ProcessOutcome :exit-code 0 :stdout "" :stderr "")))
        (do (<- answer effect)
            (resume answer))))
  (StopProcess [pid stop-grace]
    ;; 期限で止めた準備を数え、終わった子として答える(SIGTERM の終わり)。ほかの子は外側の本物の答え手へ渡す。
    (cond
      (and (in pid runs.running) (in pid runs.unstoppable))
        (do (setv runs.stopped (+ runs.stopped #(pid)))
            (resume (ProcessSignalRefused :pid pid)))
      (in pid runs.running)
        (do (setv runs.stopped (+ runs.stopped #(pid)))
            (setv runs.running (dfor #(k v) (.items runs.running) :if (!= k pid) k v))
            (resume (ProcessExited :pid pid :exit-code -15)))
      True
        (do (<- answer (StopProcess :pid pid :stop-grace stop-grace))
            (resume answer)))))


(val NO-CAP (** 2 62))   ; roots の合計の上限を掃除の起きない大きさに置く(掃除を見ない検)


(defk settings-at [base [roots-cap-bytes NO-CAP] [min-free-bytes 0] [cgroup-dir None]]
  {:pre [(: base Path) (: roots-cap-bytes int) (: min-free-bytes int) (: cgroup-dir (| str None))] :post [(: % EnvSettings)]
   :tags {:context "doeff-cluster-test" :role "program"}}
  "tmp の dir の上の env-host の設定(準備の道具は inline-env-tool が答えるので起きない・uv の cache の prune は何もしない true)。cgroup の dir は
   既定で tmp の中の無い dir(検の機体の本物の cgroup を読まない — memory は測れない側・#3748)。"
  (EnvSettings :state (str (/ base "state")) :uv-cache (str (/ base "state" "uv-cache")) :hy-command "hy" :platform PLATFORM :code-prepare PREPARE-TOOL :uv "true"
               :roots-cap-bytes roots-cap-bytes :min-free-bytes min-free-bytes
               :cgroup-dir (if (is cgroup-dir None) (str (/ base "no-cgroup")) cgroup-dir)))


(defk declared [n]
  {:pre [(: n int)] :post [(: % RuntimeEnv)] :tags {:context "doeff-cluster-test" :role "program"}}
  "project app(同じ url と path)の n 番目の commit の宣言。"
  (RuntimeEnv :repos #((RepoCheckout :name "app" :url "file:///remotes/app.git" :commit (* (str n) 40)))
              :project (PythonProject :repo "app" :path "." :lock-sha256 (* "0" 64) :python "3.14")
              :import-roots #("app/.")))


(defk declared-text [env]
  {:pre [(: env RuntimeEnv)] :post [(: % str)] :tags {:context "doeff-cluster-test" :role "program"}}
  "PrepareEnv に渡す宣言の JSON の文字列(worker の判断が渡すのと同じ — 鍵の順を揃える)。"
  (<- body dict (runtime-env->json env))
  (json.dumps body :sort-keys True :ensure-ascii False))


(defk env-key-of [env]
  {:pre [(: env RuntimeEnv)] :post [(: % str)] :tags {:context "doeff-cluster-test" :role "program"}}
  "宣言の env のキー(env-<キー> — worker の観測と PrepareEnv の鍵)。"
  (<- key str (env-key env PLATFORM))
  (+ "env-" key))


(defk view-of [views key]
  {:pre [(: views tuple) (: key str)] :post [(: % (| CodeView None))] :tags {:context "doeff-cluster-test" :role "judgment"}}
  "観測の列から key の観測を引くため(無ければ None)。"
  (next (gfor v views :if (= v.revision key) v) None))


;; --- 6 同じキーの準備を 2 回 ------------------------------------------------------------------------

(defk twice-then-release [runs key text]
  {:pre [(: runs ToolRuns) (: key str) (: text str)] :post [(: % tuple)] :tags {:context "doeff-cluster-test" :role "program"}}
  "同じキーの準備を 2 回頼んで観測し、終わらせてからもう 1 回観測するため。答え = #(走っている間の観測 終わった後の観測)。"
  (<- (PrepareEnv key text None))
  (<- (PrepareEnv key text None))
  (<- during tuple (ObserveEnvs))
  (setv runs.released True)
  (<- after tuple (ObserveEnvs))
  #(during after))


(defk two-keys [key text other-key other-text]
  {:pre [(: key str) (: text str) (: other-key str) (: other-text str)] :post [(: % tuple)]
   :tags {:context "doeff-cluster-test" :role "program"}}
  "反例の筋書き: 別のキーの準備を 1 回ずつ頼んで観測するため(準備は 2 本起きる)。"
  (<- (PrepareEnv key text None))
  (<- (PrepareEnv other-key other-text None))
  (<- views tuple (ObserveEnvs))
  views)


(deftest test-the-preparation-runs-in-its-own-group-under-the-prepare-layer-and-the-group-is-closed-at-the-end [tmp-path]
  ;; 失敗ケース(2026-11-02 18:56 JST の node-d): 準備の process(と、それが起こす焼く道具の子)は jobs の層で動く job と memory を分け合い、
  ;; 焼く子が層の上限で殺されて準備が落ちた。機体の配備が準備の層を名乗れば、準備の process をその層の下のこの準備の子
  ;; (prepare-group-dir — memory.oom.group=1)へ移してから exec する sh で包んで起こす(外の job-cgroup-placer は包み直さない)。
  ;; 失敗ケース(11-08 の node-d・node-f): 層に直に置いた準備の頭が OOM kill で止まり、残った子孫が uv の出力の pipe を持ち続けた。準備の
  ;; 頭が終わったら、その子の止め(CLOSE-SCRIPT)を 1 度撃つ。名乗らなければ包まず、止めも撃たない。
  (<- env RuntimeEnv (declared 1))
  (<- key str (env-key-of env))
  (<- text str (declared-text env))
  (val procs "/cg/pod/prepare/cgroup.procs")
  (for [#(where wrapped) [#("layer" True) #("none" False)]]
    (val runs (ToolRuns))
    (<- base EnvSettings (settings-at (/ tmp-path where)))
    (val settings (if wrapped (replace base :prepare-procs procs) base))
    (<- (with-handlers [(state) (sync-time-handler) slog-handler os-file-handler subprocess-handler (inline-env-tool runs) (env-host settings)]
          (twice-then-release runs key text)))
    (assert (= (len runs.argvs) 1) runs.argvs)
    (val argv (get runs.argvs 0))
    (if wrapped
        (do (<- group str (prepare-group-dir procs settings.state key))
            (assert (= (cut argv 4) #("/bin/sh" "-c" GROUP-SCRIPT group)) argv)
            (assert (.startswith group "/cg/pod/prepare/env-") group)
            (assert (= runs.closes #((! (closing-argv group)))) runs.closes))
        (do (assert (!= (get argv 0) "/bin/sh") argv)
            (assert (= runs.closes #()) runs.closes)))
    (assert (in ENV-TOOL argv) argv)))


(defk released-service-prepare [runs key text]
  {:pre [(: runs ToolRuns) (: key str) (: text str)] :post [(: % tuple)] :tags {:context "doeff-cluster-test" :role "program"}}
  "常駐の job(service)の root の準備を 1 回頼み、終わらせてから観測するため。"
  (<- (PrepareEnv key text None :service True))
  (setv runs.released True)
  (<- after tuple (ObserveEnvs))
  after)


(deftest test-a-service-roots-preparation-runs-in-the-service-cgroup-when-the-worker-has-no-prepare-layer [tmp-path]
  ;; 失敗ケース(2026-11-12): 準備の層の無い機体で、service の版の切り替えの root の準備(約 1 分の CPU)を jobs の層(task の CPU の枠
  ;; 1.5 CPU・cpu.idle)に置き、task と枠を分け合って 6 分 37 秒かかった。service の root の準備は service の兄弟の cgroup へ移してから
  ;; 起こす。準備の層を名乗る機体は層のまま(層の memory の守りを外さない)・兄弟の名が無ければ包まない。
  (<- env RuntimeEnv (declared 1))
  (<- key str (env-key-of env))
  (<- text str (declared-text env))
  (val services "/cg/pod/services/cgroup.procs")
  (val layer "/cg/pod/prepare/cgroup.procs")
  (for [#(where service-procs prepare-procs head) [#("services" services None "place")
                                                   #("layer" services layer "group")
                                                   #("none" None None "none")]]
    (val runs (ToolRuns))
    (<- base EnvSettings (settings-at (/ tmp-path where)))
    (val settings (replace base :service-procs service-procs :prepare-procs prepare-procs))
    (<- (with-handlers [(state) (sync-time-handler) slog-handler os-file-handler subprocess-handler (inline-env-tool runs) (env-host settings)]
          (released-service-prepare runs key text)))
    (assert (= (len runs.argvs) 1) runs.argvs)
    (val argv (get runs.argvs 0))
    (cond
      (= head "place") (assert (= (cut argv 4) #("/bin/sh" "-c" PLACE-SCRIPT services)) argv)
      (= head "group") (assert (= (cut argv 3) #("/bin/sh" "-c" GROUP-SCRIPT)) argv)
      True (assert (!= (get argv 0) "/bin/sh") argv))
    ;; service の root の準備は SCHED_IDLE にしない(nice 10 だけ — 重み 3 の task だけの core では置いた cgroup の取り分が届かず、
    ;; run queue の待ちが CPU の使いと同じだけ掛かった・2026-11-15)。
    (assert (not-in "chrt" argv) argv)
    (assert (in ENV-TOOL argv) argv)))


(deftest test-two-generations-preparing-one-key-get-two-groups []
  ;; 同じ機体に並ぶ 2 つの世代(state の dir が違う)が同じキーを準備しても、準備の子は分かれる(片方の止めがもう片方の木を止めない)。
  ;; 同じ世代の同じキーは同じ子(前の準備の残りを GROUP-SCRIPT が止めて消してから作る)。
  (val procs "/cg/pod/prepare/cgroup.procs")
  (<- old str (prepare-group-dir procs "/w/gen/a/state" "env-0123abcd"))
  (<- new str (prepare-group-dir procs "/w/gen/b/state" "env-0123abcd"))
  (<- again str (prepare-group-dir procs "/w/gen/a/state" "env-0123abcd"))
  (assert (!= old new) #(old new))
  (assert (= old again) #(old again)))


(deftest test-scenario-6-two-requests-of-one-key-launch-one-preparation [tmp-path]
  ;; 準備の道具は 1 回だけ起きる(走っている準備を起こし直さない)・走っている間は PREPARING・終われば root の path を持つ READY。
  ;; 反例: 別のキーの頼みは別の準備を起こす(数え方が頼みの回数を数えていることの確かめ)。
  (val runs (ToolRuns))
  (<- settings EnvSettings (settings-at tmp-path))
  (<- env RuntimeEnv (declared 1))
  (<- key str (env-key-of env))
  (<- text str (declared-text env))
  (<- seen tuple (with-handlers [(state) (sync-time-handler) slog-handler os-file-handler subprocess-handler (inline-env-tool runs)
                                 (env-host settings)]
                   (twice-then-release runs key text)))
  (assert (= (len runs.launches) 1) runs.launches)
  (<- during (| CodeView None) (view-of (get seen 0) key))
  (assert (and (is-not during None) (= during.state CodeState.PREPARING)) seen)
  (<- after (| CodeView None) (view-of (get seen 1) key))
  (<- root str (env-root settings key))
  (assert (and (is-not after None) (= after.state CodeState.READY) (= after.path root)) seen)
  ;; 反例: 別のキー
  (val other-runs (ToolRuns))
  (<- other RuntimeEnv (declared 2))
  (<- other-key str (env-key-of other))
  (<- other-text str (declared-text other))
  (<- (with-handlers [(state) (sync-time-handler) slog-handler os-file-handler subprocess-handler (inline-env-tool other-runs)
                      (env-host (EnvSettings :state (str (/ tmp-path "other")) :uv-cache (str (/ tmp-path "other" "uv-cache")) :hy-command "hy" :platform PLATFORM
                                             :code-prepare PREPARE-TOOL :uv "true" :roots-cap-bytes NO-CAP))]
        (two-keys key text other-key other-text)))
  (assert (= (len other-runs.launches) 2) other-runs.launches))


;; --- 8 先読み ---------------------------------------------------------------------------------------

(defk warm-then-first-tick [runs warm spec cold-spec]
  {:pre [(: runs ToolRuns) (: warm WarmEnv) (: spec JobSpec) (: cold-spec JobSpec)] :post [(: % tuple)]
   :tags {:context "doeff-cluster-test" :role "program"}}
  "worker の判断(plan)を env-host の観測の上で回す筋: job の無い拍の判断・先読みを頼んで終わらせた後の観測・task が来た最初の拍の
   判断・温めていない env の task の最初の拍の判断を返すため。温めた root には待ちの子も起きている(温める表の root は待ちの子を
   起こす — #3646)ので、task の来た拍の観測には、その root の準備済みの待ちの子を置く。"
  (val policy (WorkerPolicy))
  (<- before tuple (ObserveEnvs))
  (val warming (! (plan 0 #() (WorldView before #()) {} policy :warm #(warm))))
  (<- (PrepareEnv warm.key warm.runtime-env None :warm True))
  (setv runs.released True)
  (<- after tuple (ObserveEnvs))
  (val warmed (WorldView after #() :warm-children #((WarmChildView :key warm.key :pid 1 :started-ms 0
                                                                   :mark (WarmChildMark :threads 1 :vm-live #(0 0 0))))))
  (val first (! (plan 1 #(spec) warmed {} policy :warm #(warm))))
  (val cold-first (! (plan 2 #(cold-spec) warmed {} policy :warm #(warm))))
  #(warming after first cold-first))


(deftest test-scenario-8-a-warmed-root-starts-the-task-on-the-first-tick [tmp-path]
  ;; 温める表を受けた worker は job が無くても準備を起こす(先読み)・整った root は置き場の path を持つ READY・task が来た最初の拍で
  ;; 子を起こす(PrepareEnv を挟まない)。反例: 温めていない env の task は、最初の拍で準備を起こす(準備が task の待ちに入る)。
  (val runs (ToolRuns))
  (<- settings EnvSettings (settings-at tmp-path))
  (<- env RuntimeEnv (declared 1))
  (<- key str (env-key-of env))
  (<- text str (declared-text env))
  (val warm (WarmEnv :key key :runtime-env text))
  (val tasks (/ tmp-path "tasks"))
  (<- declared-1 dict (runtime-env->json env))
  (<- spec (task-spec {"id" "t8" "revision" "" "versions" (! (process-versions os.environ)) "program" SAMPLE-TASK-PROGRAM "runtimeEnv" declared-1}
                      tasks))
  (<- cold RuntimeEnv (declared 2))
  (<- declared-2 dict (runtime-env->json cold))
  (<- cold-spec (task-spec {"id" "t9" "revision" "" "versions" (! (process-versions os.environ)) "program" SAMPLE-TASK-PROGRAM "runtimeEnv" declared-2}
                           tasks))
  (<- seen tuple (with-handlers [(state) (sync-time-handler) slog-handler os-file-handler subprocess-handler (inline-env-tool runs)
                                 (env-host settings)]
                   (warm-then-first-tick runs warm spec cold-spec)))
  (assert (= (get seen 0) #((PrepareEnv warm.key warm.runtime-env None :warm True))) (get seen 0))
  (<- view (| CodeView None) (view-of (get seen 1) key))
  (<- root str (env-root settings key))
  (assert (and (is-not view None) (= view.state CodeState.READY) (= view.path root)) (get seen 1))
  (assert (= (get seen 2) #((StartJob spec 1 root :warm-key key))) (get seen 2))
  (assert (is-not cold-spec.runtime-env None) cold-spec)
  (assert (= (get seen 3) #((PrepareEnv (code-key cold-spec) cold-spec.runtime-env None))) (get seen 3))
  (assert (= (len runs.launches) 1) runs.launches))


;; --- 9 掃除 -----------------------------------------------------------------------------------------

(defk made-root [settings name env made-s used-s [build-memory None]]
  {:pre [(: settings EnvSettings) (: name str) (: env RuntimeEnv) (: made-s int) (: used-s int) (: build-memory (| int None))] :post [(: % Path)]
   :tags {:context "doeff-cluster-test" :role "program"}}
  "準備の済んだ root を置き場に置くため(完成マーカーは本物の綴り・作った時刻 = マーカーの時刻・使った時刻 = .last-used の時刻・
   build-memory = 印の組みの山の memory — #3748)。"
  (val root (/ (Path settings.state) "roots" name))
  (.mkdir root :parents True)
  (<- marker dict (env-marker->json (EnvMarker :env env :key name :platform PLATFORM :stages #() :downloaded 0 :built 0
                                               :interpreter "" :child-protocol CHILD-PROTOCOL :build-memory-bytes build-memory)))
  (.write-text (/ root ENV-MARKER) (json.dumps marker :ensure-ascii False))
  (os.utime (/ root ENV-MARKER) #(made-s made-s))
  (.write-text (/ root ".last-used") "")
  (os.utime (/ root ".last-used") #(used-s used-s))
  root)


;; 掃除の数えと消しはループの外の task で走る(#3715)— 筋書きは SweepEnvs を短い間を置いて撃ち続ける(worker の拍の代わり)。
(val SWEEP-ROUNDS 50)
(val SWEEP-PAUSE-SECONDS 0.02)


(defk swept-rounds [pinned]
  {:pre [(: pinned frozenset)] :post [(: % None)] :tags {:context "doeff-cluster-test" :role "program"}}
  "固定の集合 pinned で SweepEnvs を SWEEP-ROUNDS 回、SWEEP-PAUSE-SECONDS の間を置いて撃つため(掃除 1 回が数え・選び・消しまで進む)。"
  (for [_ (range SWEEP-ROUNDS)]
    (<- (SweepEnvs pinned))
    (<- (Delay SWEEP-PAUSE-SECONDS)))
  None)


(deftest test-scenario-9-the-sweep-keeps-pinned-recent-two-and-foreign-dirs [tmp-path]
  ;; 同じ project の root 4 つ: a(固定・最も古く使った)・b・c(1 つ前に動いていた版 = 戻し先)・d(今の版)。worker が作っていない dir
  ;; (キーの形の名で完成マーカーの無い dir と、別の名の dir)。roots の合計の上限を 0 に置く(越えた状態)。
  ;; 反例 = 直す前の形(project ごとに完成の時刻の最新 1 つだけを守る)は戻し先の c を消す — 下の c の断言が赤。
  (val runs (ToolRuns))
  (<- settings EnvSettings (settings-at tmp-path :roots-cap-bytes 0))
  (<- env-1 RuntimeEnv (declared 1))
  (<- env-2 RuntimeEnv (declared 2))
  (<- env-3 RuntimeEnv (declared 3))
  (<- env-4 RuntimeEnv (declared 4))
  (<- a Path (made-root settings "aaaaaaaaaaaaaaaaaaaaaaaa" env-1 100 1000))
  (<- b Path (made-root settings "bbbbbbbbbbbbbbbbbbbbbbbb" env-2 200 2000))
  (<- c Path (made-root settings "cccccccccccccccccccccccc" env-3 300 3000))
  (<- d Path (made-root settings "dddddddddddddddddddddddd" env-4 400 4000))
  (val foreign (/ (Path settings.state) "roots" "0123456789abcdef01234567"))
  (.mkdir foreign)
  (.write-text (/ foreign "keep.txt") "not ours\n")
  (val notes (/ (Path settings.state) "roots" "notes"))
  (.mkdir notes)
  (<- (scheduled (with-handlers [(state) (sync-time-handler) slog-handler os-file-handler subprocess-handler (inline-env-tool runs)
                                 (env-host settings)]
                   (swept-rounds (frozenset #((+ "env-" a.name)))))))
  (assert (.exists a) "固定された root は残る")
  (assert (not (.exists b)) "固定されていない古い root は消える")
  (assert (.exists c) "1 つ前に動いていた版の root(戻し先)は残る")
  (assert (.exists d) "今の版の root は残る")
  (assert (and (.exists foreign) (.exists notes)) "worker が作っていない dir は消さない")
  (assert (= runs.launches #()) runs.launches))


(val LIB-BYTES 2000)   ; 合計の上限の検で root ごとに置く file の大きさ(完成マーカーより大きく — 下の前提の断言)


(defk tree-bytes [root]
  {:pre [(: root Path)] :post [(: % int)] :tags {:context "doeff-cluster-test" :role "judgment"}}
  "root の下の file の大きさの和を、掃除の数え(MeasureTree — hardlink は重ねて数える)と同じ物差しで返すため(上限の値を検の中で決める)。"
  (sum (gfor #(top _ files) (os.walk root) name files (. (os.lstat (os.path.join top name)) st-size))))


(deftest test-roots-over-the-cap-lose-the-oldest-unpinned-root-and-hardlinks-count-twice [tmp-path]
  ;; 同じ project の root 4 つ(最後に使った時刻 a < b < c < d)に LIB-BYTES の file を 1 つずつ置き、d の file は c の file の hardlink
  ;; (root どうしが木と .pyc を共有する形 — #3671・#3727)。固定は無い。上限 = 重ねて数えた合計から a の半分を引いた値:
  ;;   - 重ねて数えると合計は上限を越え、古い a を 1 つ消せば上限の内へ戻る — a だけが消え、b・c・d は残る
  ;;   - inode を 1 度だけ数える合計(c と d の共有を 1 度)は上限の内(前提の断言)— 重ねて数える形は、それより早めに消す
  (val runs (ToolRuns))
  (<- probe EnvSettings (settings-at tmp-path))
  (<- env-1 RuntimeEnv (declared 1))
  (<- env-2 RuntimeEnv (declared 2))
  (<- env-3 RuntimeEnv (declared 3))
  (<- env-4 RuntimeEnv (declared 4))
  (<- a Path (made-root probe "aaaaaaaaaaaaaaaaaaaaaaaa" env-1 100 1000))
  (<- b Path (made-root probe "bbbbbbbbbbbbbbbbbbbbbbbb" env-2 200 2000))
  (<- c Path (made-root probe "cccccccccccccccccccccccc" env-3 300 3000))
  (<- d Path (made-root probe "dddddddddddddddddddddddd" env-4 400 4000))
  (for [root #(a b c)]
    (.write-bytes (/ root "lib.py") (* b"x" LIB-BYTES)))
  (os.link (/ c "lib.py") (/ d "lib.py"))
  (var sizes #())
  (for [root #(a b c d)]
    (<- size int (tree-bytes root))
    (:= sizes (+ sizes #(size))))
  (val counted (sum sizes))
  (val cap (- counted (// (get sizes 0) 2)))
  (assert (<= (- counted LIB-BYTES) cap) (.format "前提: inode を 1 度だけ数える合計 {} は上限 {} の内" (- counted LIB-BYTES) cap))
  (<- settings EnvSettings (settings-at tmp-path :roots-cap-bytes cap))
  (<- (scheduled (with-handlers [(state) (sync-time-handler) slog-handler os-file-handler subprocess-handler (inline-env-tool runs)
                                 (env-host settings)]
                   (swept-rounds (frozenset)))))
  (assert (not (.exists a)) "上限を越えた合計は、固定されていない最も古い root から消える")
  (assert (and (.exists b) (.exists c) (.exists d)) "上限の内へ戻ったら、それより新しい root は消さない")
  (assert (= (. (os.stat (/ d "lib.py")) st-nlink) 2) "共有の file は残る c と d の間で hardlink のまま"))


;; 世代の受け渡しの待ち(2026-11-29 15:39 JST〜 の zeus-native): 前の世代と重なって起きた世代は最初の掃除の swept まで job を受け取らない。
;; zeus-native の消しは 1 回 2〜7 時間かかり、消しの終わりを swept にした形では新しい世代が何時間も job を受け取らなかった。
;; swept は数えの答えを読んで消しの task を起こした所で真になり、消しが終わらなくても、その後に失敗しても戻らない。
;; 反例 = 直す前の形(swept = 消しの終わり)は、消しを止めた間の断言が赤。

(defclass AsideGate []
  "held-aside-removals の記録: promise = 脇の root の消しを止めておく Promise(筋書きが作る)・held = 止めた消しの path の列。"
  (defn #^ None __init__ [self]
    (setv self.promise None
          #^ tuple self.held #())
    None))


(defhandler held-aside-removals [#^ AsideGate gate]
  ;; 引数に残す理由: 検ごとに別の止めを並べる。脇へ退けた root(SWEPT-MARK を持つ path)の消しだけを、筋書きが Promise を満たすまで待たせる
  ;; (本番の何時間もかかる消しの代役)。他の消しは外側の os-file-handler へ渡す。
  (RemoveTree [path]
    (when (and (in SWEPT-MARK path) (is-not gate.promise None))
      (setv gate.held (+ gate.held #(path)))
      (<- (Wait gate.promise.future)))
    (<- answer effect)
    (resume answer)))


(defrecord HeldSweepSeen
  "消しを止めた掃除の見え方: held = 消しを止めている間の EnvDisk・released = 消しを通した後の EnvDisk。"
  (#^ EnvDisk held)
  (#^ EnvDisk released))


(defk sweep-held-at-removal [gate]
  {:pre [(: gate AsideGate)] :post [(: % HeldSweepSeen)] :tags {:context "doeff-cluster-test" :role "program"}}
  "脇の root の消しを止めたまま掃除を回して disk の観測を読み、消しを通してもう一度回して読むため。"
  (<- promise (CreatePromise))
  (setv gate.promise promise)
  (<- (swept-rounds (frozenset)))
  (<- held EnvDisk (ObserveEnvDisk))
  (<- (CompletePromise promise None))
  (<- (swept-rounds (frozenset)))
  (<- released EnvDisk (ObserveEnvDisk))
  (HeldSweepSeen :held held :released released))


(deftest test-the-first-sweep-counts-as-swept-once-its-removal-task-starts [tmp-path]
  ;; 上限 0 の置き場に同じ project の root 3 つ(古い順に a・b・c — 固定なし・新しい 2 つは残る)。数えの後に a を脇へ退けて消しの
  ;; task を起こし、消しは止めたまま。
  (val runs (ToolRuns))
  (val gate (AsideGate))
  (<- settings EnvSettings (settings-at tmp-path :roots-cap-bytes 0))
  (<- env-1 RuntimeEnv (declared 1))
  (<- env-2 RuntimeEnv (declared 2))
  (<- env-3 RuntimeEnv (declared 3))
  (<- (made-root settings "aaaaaaaaaaaaaaaaaaaaaaaa" env-1 100 1000))
  (<- (made-root settings "bbbbbbbbbbbbbbbbbbbbbbbb" env-2 200 2000))
  (<- (made-root settings "cccccccccccccccccccccccc" env-3 300 3000))
  (<- seen HeldSweepSeen
      (scheduled (with-handlers [(state) (sync-time-handler) slog-handler os-file-handler (held-aside-removals gate) subprocess-handler
                                 (inline-env-tool runs) (env-host settings)]
                   (sweep-held-at-removal gate))))
  (assert gate.held "前提: 脇へ退けた root の消しを止めた")
  (assert seen.held.swept "消しの task を起こしたら、消しの終わりを待たずに swept")
  (assert seen.released.swept "消しが終わった後も swept のまま"))


(defk report-after-sweeps [key text]
  {:pre [(: key str) (: text str)] :post [(: % dict)] :tags {:context "doeff-cluster-test" :role "program"}}
  "掃除の係を回してから新しい env の準備を頼み、heartbeat で名乗る root の姿を返すため。"
  (<- (swept-rounds (frozenset)))
  (<- (PrepareEnv key text None))
  (<- report dict (EnvReport))
  report)


(deftest test-a-shared-disk-below-the-free-minimum-sweeps-the-candidates-and-still-refuses-preparation [tmp-path]
  ;; 共有の disk の空きが最低を割る(最低を disk の大きさより上に置く)が、roots の合計は上限の内。同じ project の 3 つの版のうち、新しい
  ;; 2 つ(今の版 c と戻し先 b — #3732)の外の a を消す(#4051)。候補を全部消しても空きは最低に戻らないので、heartbeat は exhausted を
  ;; 名乗り、準備の頼みは空きの最低を載せる(準備の process の stage-disk がこの値で disk-full と断る — test_env_prepare の disk-full の検)。
  ;; 反例 = #4051 の前の形(空きでは消さない)は a を残す — 赤。#3732 の前の形(空きの割合で固定されていない root を全部消す)は戻し先 b も
  ;; 消す — 赤。
  (val runs (ToolRuns))
  (val floor (** 2 62))
  (<- settings EnvSettings (settings-at tmp-path :min-free-bytes floor))
  (<- env-1 RuntimeEnv (declared 1))
  (<- env-2 RuntimeEnv (declared 2))
  (<- env-3 RuntimeEnv (declared 3))
  (<- a Path (made-root settings "aaaaaaaaaaaaaaaaaaaaaaaa" env-1 100 1000))
  (<- b Path (made-root settings "bbbbbbbbbbbbbbbbbbbbbbbb" env-2 200 2000))
  (<- c Path (made-root settings "cccccccccccccccccccccccc" env-3 300 3000))
  (<- fresh RuntimeEnv (declared 5))
  (<- key str (env-key-of fresh))
  (<- text str (declared-text fresh))
  (<- report dict (scheduled (with-handlers [(state) (sync-time-handler) slog-handler os-file-handler subprocess-handler
                                             (inline-env-tool runs) (env-host settings)]
                               (report-after-sweeps key text))))
  (assert (not (.exists a)) "共有の disk の空きが最低を割ると、project の新しい 2 つの外の a を消す")
  (assert (and (.exists b) (.exists c)) "今の版 c と戻し先 b は残す")
  (assert (= (get report "capacity") "exhausted") report)
  (assert (= (len runs.launches) 1) runs.launches)
  (val request (json.loads (.read-text (Path (get runs.launches 0)))))
  (assert (= (get request "minFreeBytes") floor) request))


;; --- 準備の期限(#3515)------------------------------------------------------------------------------
;; 実例: 温い job の準備が 300 秒の期限(起こした時刻から数える合計)に掛かり、bytecode の処理ステージ(267.9 秒)の後の確かめを終えて
;; 完成の答えを書いた 0.4 秒後に prepare-timeout で止められた。期限は進みの印の時刻から数える停滞(600 秒)だけで、完成の答えを
;; 書いた準備は止めない。

(val CLOCK-START-MS 1760000000000)   ; 仮想の時計の起点(epoch ミリ秒 — 進みの印の file の時刻もこの物差しで置く)
(val ONE-SECOND-MS 1000)


(defrecord DeadlineSeen
  "期限の筋書きの観測: views = 期限を確かめた拍ごとの ObserveEnvs の答え(拍の順)・after = 子を終わらせた後の観測(終わらせない筋書きは #())。"
  (#^ (get tuple #((get tuple #(CodeView ...)) ...)) views)
  (#^ (get tuple #(CodeView ...)) after))


(defk at-second [seconds]
  {:pre [(: seconds int)] :post [(: % int)] :tags {:context "doeff-cluster-test" :role "judgment"}}
  "仮想の時計の起点から seconds 秒後の時刻(epoch ミリ秒)を返すため(筋書きの拍と進みの印の時刻を同じ物差しで書く)。"
  (+ CLOCK-START-MS (* seconds ONE-SECOND-MS)))


(defk move-clock [seconds]
  {:pre [(: seconds int)] :post [(: % None)] :tags {:context "doeff-cluster-test" :role "program"}}
  "仮想の時計を起点から seconds 秒後へ進めるため(env-host の今の時刻 = GetTime の答え)。"
  (<- at int (at-second seconds))
  (<- (SetTime (datetime-of-epoch-ms at)))
  None)


(defk running-tool [runs]
  {:pre [(: runs ToolRuns)] :post [(: % ToolRun)] :tags {:context "doeff-cluster-test" :role "judgment"}}
  "走っている準備の道具 1 本の file を返すため(1 本でなければ — env-host が止めた時など — 止めた pid を添えて落ちる)。"
  (val running (tuple (.values runs.running)))
  (assert (= (len running) 1) (.format "走っている準備の道具が 1 本でない(env-host が止めた pid: {})" runs.stopped))
  (get running 0))


(defk touch-progress [runs seconds]
  {:pre [(: runs ToolRuns) (: seconds int)] :post [(: % None)] :tags {:context "doeff-cluster-test" :role "program"}}
  "走っている準備の道具(1 本)の代わりに進みの印を触るため — 中身は処理ステージの名のまま、時刻を起点から seconds 秒後に置く
   (bytecode の処理ステージが repo の木ごとに印を触るのと同じ形)。"
  (<- run ToolRun (running-tool runs))
  (<- at int (at-second seconds))
  (.write-text (Path run.progress) "bytecode\n")
  (os.utime run.progress #((/ at 1000) (/ at 1000)))
  None)


(defk answer-while-running [runs]
  {:pre [(: runs ToolRuns)] :post [(: % None)] :tags {:context "doeff-cluster-test" :role "program"}}
  "走っている準備の道具(1 本)の代わりに、子を走らせたまま完成マーカーと完成の答えを書くため(答えを書き終えて終わりの処理の途中)。"
  (<- run ToolRun (running-tool runs))
  (<- (finish-preparation run.request run.result))
  None)


(defk observe-at [seconds]
  {:pre [(: seconds int)] :post [(: % tuple)] :tags {:context "doeff-cluster-test" :role "program"}}
  "仮想の時計を起点から seconds 秒後へ進めて観測するため。"
  (<- (move-clock seconds))
  (<- views tuple (ObserveEnvs))
  views)


(defk deadline-on [settings runs program]
  {:pre [(: settings EnvSettings) (: runs ToolRuns) (: program Program)] :post [(: % DeadlineSeen)]
   :tags {:context "doeff-cluster-test" :role "entry"}}
  "期限の筋書き program を、仮想の時計(起点 CLOCK-START-MS)と tmp の dir の上の env-host の下で走らせるため。"
  (<- clock SimClock (clock-at CLOCK-START-MS))
  (<- seen DeadlineSeen (with-handlers [(state) (sim-time-handler :clock clock) slog-handler os-file-handler subprocess-handler
                                        (inline-env-tool runs) (env-host settings)]
                          program))
  seen)


(defk warm-job-root [settings]
  {:pre [(: settings EnvSettings)] :post [(: % None)] :tags {:context "doeff-cluster-test" :role "program"}}
  "同じ lock と Python の完成済みの root を 1 つ置くため(次の準備は温い job の準備 — 依存と bytecode を引き継げる)。"
  (<- env RuntimeEnv (declared 1))
  (<- (made-root settings "aaaaaaaaaaaaaaaaaaaaaaaa" env 100 100))
  None)


;; (a) 完成の答えを書いた準備は、期限の拍で止めない。

(defk answered-scenario [runs key text]
  {:pre [(: runs ToolRuns) (: key str) (: text str)] :post [(: % DeadlineSeen)] :tags {:context "doeff-cluster-test" :role "program"}}
  "job の準備を起こし、子を走らせたまま完成の答えを書き、進みの印を触らずに起点から 2000 秒後(停滞の 600 秒も、前の冷たい期限の
   1800 秒も越える)に観測し、子を終わらせてもう 1 回観測するため。"
  (<- (PrepareEnv key text None))
  (<- (answer-while-running runs))
  (<- during tuple (observe-at 2000))
  (setv runs.released True)
  (<- after tuple (observe-at 2001))
  (DeadlineSeen :views #(during) :after after))


(deftest test-a-preparation-that-wrote-ready-is-not-stopped-at-the-deadline [tmp-path]
  (val runs (ToolRuns))
  (<- settings EnvSettings (settings-at tmp-path))
  (<- env RuntimeEnv (declared 2))
  (<- key str (env-key-of env))
  (<- text str (declared-text env))
  (<- seen DeadlineSeen (deadline-on settings runs (answered-scenario runs key text)))
  (<- during (| CodeView None) (view-of (get seen.views 0) key))
  (assert (= runs.stopped #()) (.format "完成の答えを書いた準備を止めた: {}" during))
  (assert (and (is-not during None) (= during.state CodeState.PREPARING)) during)
  (<- after (| CodeView None) (view-of seen.after key))
  (<- root str (env-root settings key))
  (assert (and (is-not after None) (= after.state CodeState.READY) (= after.path root)) after))


;; (b) 進みの印が動いている job の準備は、起こしてから 300 秒・600 秒・1800 秒を越えても止めない。

(defk moving-scenario [runs key text]
  {:pre [(: runs ToolRuns) (: key str) (: text str)] :post [(: % DeadlineSeen)] :tags {:context "doeff-cluster-test" :role "program"}}
  "温い job の準備を起こし、進みの印を触りながら(290 秒・690 秒・1790 秒)、前の温い期限 300 秒・停滞の 600 秒・前の冷たい期限
   1800 秒を越えた拍(301 秒・700 秒・1801 秒)で観測するため。"
  (<- (PrepareEnv key text None))
  (<- (touch-progress runs 290))
  (<- past-warm tuple (observe-at 301))
  (<- (touch-progress runs 690))
  (<- past-stall tuple (observe-at 700))
  (<- (touch-progress runs 1790))
  (<- past-cold tuple (observe-at 1801))
  (DeadlineSeen :views #(past-warm past-stall past-cold) :after #()))


(deftest test-a-moving-job-preparation-is-not-stopped-however-long-it-runs [tmp-path]
  (val runs (ToolRuns))
  (<- settings EnvSettings (settings-at tmp-path))
  (<- (warm-job-root settings))
  (<- env RuntimeEnv (declared 2))
  (<- key str (env-key-of env))
  (<- text str (declared-text env))
  (<- seen DeadlineSeen (deadline-on settings runs (moving-scenario runs key text)))
  (assert (= runs.stopped #()) (.format "進んでいる準備を止めた: {}" seen.views))
  (for [views seen.views]
    (<- view (| CodeView None) (view-of views key))
    (assert (and (is-not view None) (= view.state CodeState.PREPARING)) view)))


;; (c) 進みの印が停滞の秒(600 秒)動かない準備は、今どおり止める(止めなさすぎにしない)。

(defk stalled-scenario [runs key text]
  {:pre [(: runs ToolRuns) (: key str) (: text str)] :post [(: % DeadlineSeen)] :tags {:context "doeff-cluster-test" :role "program"}}
  "温い job の準備を起こし、100 秒後に進みの印を 1 回だけ触り、それから 601 秒後(起点から 701 秒)に観測するため。"
  (<- (PrepareEnv key text None))
  (<- (touch-progress runs 100))
  (<- stalled tuple (observe-at 701))
  (DeadlineSeen :views #(stalled) :after #()))


(deftest test-a-preparation-whose-mark-stands-still-for-the-stall-is-stopped [tmp-path]
  ;; 準備の層の在る機体では、止めた準備の子の残り(頭の外の子孫)も止める(CLOSE-SCRIPT を 1 度撃つ)。
  (val runs (ToolRuns))
  (<- base EnvSettings (settings-at tmp-path))
  (val settings (replace base :prepare-procs "/cg/pod/prepare/cgroup.procs"))
  (<- (warm-job-root settings))
  (<- env RuntimeEnv (declared 2))
  (<- key str (env-key-of env))
  (<- text str (declared-text env))
  (<- seen DeadlineSeen (deadline-on settings runs (stalled-scenario runs key text)))
  (assert (= runs.stopped #(FIRST-PID)) runs.stopped)
  (<- group str (prepare-group-dir settings.prepare-procs settings.state key))
  (assert (= runs.closes #((! (closing-argv group)))) runs.closes)
  (<- view (| CodeView None) (view-of (get seen.views 0) key))
  (assert (and (is-not view None) (= view.state CodeState.FAILED) (is-not view.failure None)
               (= view.failure.kind EnvFailureKind.PREPARE-TIMEOUT))
          view))


;; --- 先の組みの入口の断り(#3748)-----------------------------------------------------------------------
;; 先の組み(PrepareEnv :warm)を受けた env-host は、組みを始める前に共有の disk の空き・roots の合計・container の memory を読み、足りなければ
;; 準備の道具を起こさずに種類つき(no-disk-room・over-roots-cap・no-memory-room — 恒久)の失敗で断り、worker の log に 1 行出す。
;; memory を読めない台(cgroup v1・file が無い・上限 max)では断らずに組み、heartbeat の memoryUnmeasured に root のキーを載せる。
;; 宣言された job の準備(warm でない)は断らない。反例 = 直す前の env-host(先の組みも判じずに起こす)— 断る 3 本が赤。

(val GIB (** 1024 3))
(val MIB (** 1024 2))


(defclass LogLines []
  "noted-lines の記録: lines = 先の組みの断りの行と memory を測れない行の #(名 欄の dict) の列(出た順)。"
  (defn #^ None __init__ [self]
    (setv #^ (get tuple #(tuple ...)) self.lines #())
    None))


(defhandler noted-lines [#^ LogLines notes]
  ;; 引数に残す理由: 検ごとに別の記録を並べる。先の組みの 2 つの行だけを覚え、他の行は外側の slog-handler へ渡す。
  (SlogEffect []
    (if (in effect.msg #(WARM-REFUSED-LOG MEMORY-UNMEASURED-LOG))
        (do (setv notes.lines (+ notes.lines #(#(effect.msg (dict effect.kwargs)))))
            (resume None))
        (do (<- answer effect)
            (resume answer)))))


(defrecord WarmSeen
  "先の組みの筋書きの見え方: view = 頼んだ root の観測(無ければ None)・report = heartbeat で名乗る root の姿。"
  (#^ (| CodeView None) view)
  (#^ dict report))


(defk prepared-after-sweeps [key text warm]
  {:pre [(: key str) (: text str) (: warm bool)] :post [(: % WarmSeen)] :tags {:context "doeff-cluster-test" :role "program"}}
  "掃除の係を回して roots を数えさせてから(見積もりと roots の合計の元)、準備を頼み(warm = 先の組みか)、観測と heartbeat の名乗りを返すため。"
  (<- (swept-rounds (frozenset)))
  (<- (PrepareEnv key text None :warm warm))
  (<- views tuple (ObserveEnvs))
  (<- report dict (EnvReport))
  (<- view (| CodeView None) (view-of views key))
  (WarmSeen :view view :report report))


(defk cgroup-at [base current limit]
  {:pre [(: base Path) (: current str) (: limit str)] :post [(: % str)] :tags {:context "doeff-cluster-test" :role "program"}}
  "cgroup v2 の memory の file(memory.current・memory.max)を tmp の dir に置き、その dir を返すため。"
  (val dir (/ base "cgroup"))
  (.mkdir dir :parents True :exist-ok True)
  (.write-text (/ dir "memory.current") (+ current "\n"))
  (.write-text (/ dir "memory.max") (+ limit "\n"))
  (str dir))


(defk run-warm [settings runs notes key text warm]
  {:pre [(: settings EnvSettings) (: runs ToolRuns) (: notes LogLines) (: key str) (: text str) (: warm bool)] :post [(: % WarmSeen)]
   :tags {:context "doeff-cluster-test" :role "program"}}
  "本物の file system の上の env-host で prepared-after-sweeps を回すため。"
  (<- seen WarmSeen (scheduled (with-handlers [(state) (sync-time-handler) slog-handler (noted-lines notes) os-file-handler subprocess-handler
                                               (inline-env-tool runs) (env-host settings)]
                                 (prepared-after-sweeps key text warm))))
  seen)


(defk refused-kind [seen]
  {:pre [(: seen WarmSeen)] :post [(: % (| str None))] :tags {:context "doeff-cluster-test" :role "judgment"}}
  "観測が恒久の入口の断りなら種類の綴りを返すため(断りでなければ None)。"
  (match seen.view
    (CodeView :state CodeState.REFUSED :failure failure) :if (and (is-not failure None) (not failure.retryable)) failure.kind.value
    _ None))


(deftest test-a-warm-build-without-disk-room-is-refused-before-it-starts [tmp-path]
  ;; 共有の disk の空き < 空きの最低 + root 1 つの見積もり(同じ project の root が無いので既定の 256 MiB): 先の組みは準備の道具を起こさず
  ;; no-disk-room で断り、heartbeat の失敗に種類が載り、log に 1 行。同じ台で宣言された job の準備は断らない(起こす)。
  (val free (. (shutil.disk-usage tmp-path) free))
  (<- settings EnvSettings (settings-at tmp-path :min-free-bytes (- free (// DEFAULT-ROOT-BYTES 2))))
  (<- fresh RuntimeEnv (declared 5))
  (<- key str (env-key-of fresh))
  (<- text str (declared-text fresh))
  (val runs (ToolRuns))
  (val notes (LogLines))
  (<- seen WarmSeen (run-warm settings runs notes key text True))
  (assert (= (len runs.launches) 0) (.format "先の組みは始めない: {}" runs.launches))
  (<- kind (| str None) (refused-kind seen))
  (assert (= kind EnvFailureKind.NO-DISK-ROOM.value) seen)
  (assert (= (lfor f (get seen.report "failed") (get f "kind")) [EnvFailureKind.NO-DISK-ROOM.value]) seen.report)
  (assert (= (lfor #(name fields) notes.lines #(name (get fields "kind"))) [#(WARM-REFUSED-LOG EnvFailureKind.NO-DISK-ROOM.value)])
          notes.lines)
  ;; 反例: 宣言された job の準備(warm でない)は同じ台でも断らない。
  (val job-runs (ToolRuns))
  (<- (run-warm settings job-runs (LogLines) key text False))
  (assert (= (len job-runs.launches) 1) job-runs.launches))


(defrecord AskedAfterRefusal
  "先の組みの断りの後に job が同じ root を頼んだ見え方: refused / asked = 断りの直後と job の頼みの後の root の観測。"
  (#^ (| CodeView None) refused)
  (#^ (| CodeView None) asked))


(defk ask-after-refusal [settings key text made]
  {:pre [(: settings EnvSettings) (: key str) (: text str) (: made (| RuntimeEnv None))] :post [(: % AskedAfterRefusal)]
   :tags {:context "doeff-cluster-test" :role "program"}}
  "先の組みを断らせてから同じ root を job の準備として頼み、前後の観測を返すため(made = 断りの後に他の世代が組み上げた root の宣言 — None = 組まれていない)。"
  (<- (swept-rounds (frozenset)))
  (<- (PrepareEnv key text None :warm True))
  (<- before tuple (ObserveEnvs))
  (when (is-not made None)
    (<- (made-root settings (cut key (len "env-") None) made 100 1000)))
  (<- (PrepareEnv key text None :warm False))
  (<- after tuple (ObserveEnvs))
  (<- refused (| CodeView None) (view-of before key))
  (<- asked (| CodeView None) (view-of after key))
  (AskedAfterRefusal :refused refused :asked asked))


(defk run-ask-after-refusal [settings runs key text made]
  {:pre [(: settings EnvSettings) (: runs ToolRuns) (: key str) (: text str) (: made (| RuntimeEnv None))] :post [(: % AskedAfterRefusal)]
   :tags {:context "doeff-cluster-test" :role "program"}}
  "本物の file system の上の env-host 1 つで ask-after-refusal を回すため(断りと job の頼みが同じ記録を見る)。"
  (<- seen AskedAfterRefusal (scheduled (with-handlers [(state) (sync-time-handler) slog-handler os-file-handler subprocess-handler
                                                        (inline-env-tool runs) (env-host settings)]
                                          (ask-after-refusal settings key text made))))
  seen)


(deftest test-a-job-asking-for-a-refused-root-starts-preparing-at-once [tmp-path]
  ;; 先の組みの断りは準備の失敗の記録に入らない(観測は REFUSED)。同じ env-host に job が同じ root を頼めば、その頼みで組みが始まる(観測は
  ;; 準備中・準備の道具は 1 回だけ起きる)。
  (val free (. (shutil.disk-usage tmp-path) free))
  (<- settings EnvSettings (settings-at tmp-path :min-free-bytes (- free (// DEFAULT-ROOT-BYTES 2))))
  (<- fresh RuntimeEnv (declared 5))
  (<- key str (env-key-of fresh))
  (<- text str (declared-text fresh))
  (val runs (ToolRuns))
  (<- seen AskedAfterRefusal (run-ask-after-refusal settings runs key text None))
  (assert (= seen.refused.state CodeState.REFUSED) seen)
  (assert (= seen.asked.state CodeState.PREPARING) seen)
  (assert (= (len runs.launches) 1) runs.launches))


(deftest test-a-refusal-does-not-hide-a-root-another-generation-finished [tmp-path]
  ;; 断りの後に他の世代が同じ root を組み上げた(完成の印が在る)台で job が頼めば、断りの記録は消えて READY と読める。印の有無で断りを
  ;; 消し分けると REFUSED のまま残り、job は拍ごとに準備を撃ち続けて起きない。組み直しはしない(準備の道具は起きない)。
  (val free (. (shutil.disk-usage tmp-path) free))
  (<- settings EnvSettings (settings-at tmp-path :min-free-bytes (- free (// DEFAULT-ROOT-BYTES 2))))
  (<- fresh RuntimeEnv (declared 5))
  (<- key str (env-key-of fresh))
  (<- text str (declared-text fresh))
  (val runs (ToolRuns))
  (<- seen AskedAfterRefusal (run-ask-after-refusal settings runs key text fresh))
  (assert (= seen.refused.state CodeState.REFUSED) seen)
  (assert (= seen.asked.state CodeState.READY) seen)
  (assert (= (len runs.launches) 0) runs.launches))


(defk three-roots [settings small big]
  {:pre [(: settings EnvSettings) (: small int) (: big int)] :post [(: % tuple)] :tags {:context "doeff-cluster-test" :role "program"}}
  "同じ project の root 3 つ(作った・使った時刻 a < b < c)を置き、a に small byte・b と c に big byte の file を置くため。答え = #(a b c)。
   project ごとの新しい 2 つ(b と c)は掃除で消せない — 消せるのは a だけ。見積もりの元(最後に組んだ root)は c。"
  (<- env-1 RuntimeEnv (declared 1))
  (<- env-2 RuntimeEnv (declared 2))
  (<- env-3 RuntimeEnv (declared 3))
  (<- a Path (made-root settings "aaaaaaaaaaaaaaaaaaaaaaaa" env-1 100 1000))
  (<- b Path (made-root settings "bbbbbbbbbbbbbbbbbbbbbbbb" env-2 200 2000))
  (<- c Path (made-root settings "cccccccccccccccccccccccc" env-3 300 3000))
  (.write-bytes (/ a "lib.py") (* b"x" small))
  (.write-bytes (/ b "lib.py") (* b"x" big))
  (.write-bytes (/ c "lib.py") (* b"x" big))
  #(a b c))


(defrecord WarmRun
  "先の組みの筋書き 1 回の結果: seen = 見え方・launches = 起こした準備の道具の数・lines = 先の組みの行(#(名 欄) の列)。"
  (#^ WarmSeen seen)
  (#^ int launches)
  (#^ tuple lines))


(defk roots-room [tmp-path cap-of]
  {:pre [(: tmp-path Path) (: cap-of Callable)] :post [(: % WarmRun)] :tags {:context "doeff-cluster-test" :role "program"}}
  "root 3 つ(a は小さく、c は大きい)の台で、上限 = cap-of(合計 a c) の先の組みを回すため。答え = WarmRun。"
  (<- probe EnvSettings (settings-at tmp-path))
  (<- roots tuple (three-roots probe 1000 (* 64 1024)))
  (var sizes #())
  (for [root roots]
    (<- size int (tree-bytes root))
    (:= sizes (+ sizes #(size))))
  (val cap (cap-of (sum sizes) (get sizes 0) (get sizes 2)))
  (<- settings EnvSettings (settings-at tmp-path :roots-cap-bytes cap))
  (<- fresh RuntimeEnv (declared 5))
  (<- key str (env-key-of fresh))
  (<- text str (declared-text fresh))
  (val runs (ToolRuns))
  (val notes (LogLines))
  (<- seen WarmSeen (run-warm settings runs notes key text True))
  (assert (all (gfor root roots (.exists root))) "合計が上限の内なので掃除は消さない")
  (WarmRun :seen seen :launches (len runs.launches) :lines notes.lines))


(deftest test-a-warm-build-over-the-roots-cap-is-refused-after-counting-what-the-sweep-can-free [tmp-path]
  ;; roots の合計 = 上限(掃除は消さない)。組む root 1 つの見積もり = 最後に組んだ c の大きさ(64 KiB)・掃除で空けられる分 = a(1 KB 弱)。
  ;; 合計 + c − a > 上限 なので over-roots-cap で断る(準備の道具を起こさない・log に 1 行)。
  (<- run WarmRun (roots-room tmp-path (fn [total a c] total)))
  (val seen run.seen)
  (val launches run.launches)
  (val lines run.lines)
  (assert (= launches 0) launches)
  (<- kind (| str None) (refused-kind seen))
  (assert (= kind EnvFailureKind.OVER-ROOTS-CAP.value) seen)
  (assert (= (lfor #(name fields) lines #(name (get fields "kind"))) [#(WARM-REFUSED-LOG EnvFailureKind.OVER-ROOTS-CAP.value)]) lines))


(deftest test-a-warm-build-fits-the-roots-cap-once-the-unpinned-root-is-counted-as-freeable [tmp-path]
  ;; 反例(境): 上限 = 合計 + c − a(ちょうど)— 掃除で空けられる a を引けば上限の内なので組む。空けられる分を引かない判じなら断って赤。
  (<- run WarmRun (roots-room tmp-path (fn [total a c] (- (+ total c) a))))
  (val seen run.seen)
  (val launches run.launches)
  (val lines run.lines)
  (assert (= launches 1) launches)
  (<- kind (| str None) (refused-kind seen))
  (assert (is kind None) seen)
  (assert (= (lfor #(name _) lines name) [MEMORY-UNMEASURED-LOG]) lines))


(defk layer-room [tmp-path layer-files build-memory]
  {:pre [(: tmp-path Path) (: layer-files dict) (: build-memory int)] :post [(: % WarmRun)] :tags {:context "doeff-cluster-test" :role "program"}}
  "container は memory.max 4 GiB・memory.current 3.5 GiB(層の無い判じなら断る台)で、組みの置かれる層の file を layer-files(file の名 → 中身)で
   置いた台で先の組みを回すため。build-memory = 同じ project の前の組みの山(見積もりの元)。答え = WarmRun。"
  (<- cgroup str (cgroup-at tmp-path (str (+ (* 3 GIB) (* 512 MIB))) (str (* 4 GIB))))
  (val layer (/ tmp-path "cgroup" "jobs"))
  (.mkdir layer :parents True :exist-ok True)
  (for [#(name text) (.items layer-files)]
    (.write-text (/ layer name) (+ text "\n")))
  (<- base EnvSettings (settings-at tmp-path :cgroup-dir cgroup))
  (val settings (replace base :prepare-layer-dir (str layer)))
  (<- env-1 RuntimeEnv (declared 1))
  (<- (made-root settings "aaaaaaaaaaaaaaaaaaaaaaaa" env-1 100 1000 build-memory))
  (<- fresh RuntimeEnv (declared 5))
  (<- key str (env-key-of fresh))
  (<- text str (declared-text fresh))
  (val runs (ToolRuns))
  (val notes (LogLines))
  (<- seen WarmSeen (run-warm settings runs notes key text True))
  (WarmRun :seen seen :launches (len runs.launches) :lines notes.lines))


(defn layer-files [current limit file [slab 0]]  ; cannot be a defk: 検の値を組むだけの素の関数
  "cgroup の層の memory の file の中身(byte の数から): file = page cache(全部 inactive に置く)・slab = 回収できる slab。"
  {"memory.current" (str current) "memory.max" (str limit)
   "memory.stat" (.format "anon 1\ninactive_file {}\nfile {}\nslab_reclaimable {}" file file slab)})


(deftest test-a-warm-build-is-judged-by-the-layer-it-runs-in-not-by-the-whole-container [tmp-path]
  ;; 失敗ケース: jobs の層 1.5 GiB に組みを置く worker は、container の memory.current(常駐の job と page cache を含む 3.5 GiB)+ 山 1 GiB が
  ;; memory.max 4 GiB × 0.75 を越えても、層は working set 100 MiB + 山 1 GiB で入る。container で判じれば断って、宣言の後の準備まで待ちが残る。
  (<- run WarmRun (layer-room tmp-path (layer-files (* 300 MIB) (+ GIB (* 512 MIB)) (* 200 MIB)) GIB))
  (<- kind (| str None) (refused-kind run.seen))
  (assert (is kind None) run.seen)
  (assert (= run.launches 1) run.launches)
  (assert (= run.lines #()) run.lines))


(deftest test-a-warm-build-is-refused-when-the-layer-cannot-hold-it [tmp-path]
  ;; 層の回収できない使い 1 GiB(動く組みか task)+ 山 1 GiB > 層の memory.max 1.5 GiB: 断る。log の行は層の読み(page cache 200 MiB を除く)。
  (<- run WarmRun (layer-room tmp-path (layer-files (+ GIB (* 200 MIB)) (+ GIB (* 512 MIB)) (* 200 MIB)) GIB))
  (<- kind (| str None) (refused-kind run.seen))
  (assert (= kind EnvFailureKind.NO-MEMORY-ROOM.value) run.seen)
  (assert (= run.launches 0) run.launches)
  (assert (= (lfor #(name fields) run.lines #(name (get fields "memory_current") (get fields "memory_max") (get fields "peak_bytes")))
             [#(WARM-REFUSED-LOG GIB (+ GIB (* 512 MIB)) GIB)])
          run.lines))


(val MB 1000000)


(deftest test-a-layer-holding-only-reclaimable-leftovers-admits-a-build-and-real-use-is-refused [tmp-path]
  ;; 失敗ケース(2026-11-08 の node-e の準備の層 640M — process 0・anon 0): memory.current 234.8 MB = file 127.2 MB(active 64.9・inactive
  ;; 62.2)+ slab_reclaimable 107.6 MB。memory.current − inactive_file で数えると 172.5 MB > 上限の 4 分の 1(160 MiB)で、見積もり
  ;; 512 MiB(上限 × 0.75 = 480 MiB で切る)と足して上限を越え、名残だけで先の組みを永く断った。page cache と回収できる slab は、組みが
  ;; 要る時に kernel が回収するので数えない — 通す。回収できない使い(anon など)が上限の 4 分の 1 を越える層は今までどおり断る。
  (val limit (* 640 MIB))
  (val stat (.format "anon 0\nfile {}\nactive_file {}\ninactive_file {}\nslab_reclaimable {}\nslab_unreclaimable 0"
                     (int (* 127.2 MB)) (int (* 64.9 MB)) (int (* 62.2 MB)) (int (* 107.6 MB))))
  (val leftovers {"memory.current" (str (int (* 234.8 MB))) "memory.max" (str limit) "memory.stat" stat})
  (<- idle WarmRun (layer-room (/ tmp-path "idle") leftovers DEFAULT-BUILD-MEMORY-BYTES))
  (<- idle-kind (| str None) (refused-kind idle.seen))
  (assert (is idle-kind None) idle.seen)
  (assert (= idle.launches 1) idle.launches)
  ;; 同じ名残に anon 200 MiB(上限の 4 分の 1 = 160 MiB を越える)を足した層: 200 MiB + 480 MiB > 640 MiB で断る。
  (val anon (* 200 MIB))
  (val busy {"memory.current" (str (+ (int (* 234.8 MB)) anon)) "memory.max" (str limit) "memory.stat" (.replace stat "anon 0" (.format "anon {}" anon))})
  (<- used WarmRun (layer-room (/ tmp-path "busy") busy DEFAULT-BUILD-MEMORY-BYTES))
  (<- used-kind (| str None) (refused-kind used.seen))
  (assert (= used-kind EnvFailureKind.NO-MEMORY-ROOM.value) used.seen)
  (assert (= used.launches 0) used.launches)
  (assert (= (lfor #(name fields) used.lines #(name (get fields "memory_current"))) [#(WARM-REFUSED-LOG anon)]) used.lines))


(deftest test-an-idle-layer-admits-a-build-whose-estimate-is-above-the-layer-limit [tmp-path]
  ;; 準備の層 640 MiB で見積もり 1 GiB(container の山で測った値): 空いた層は通す — 組みは層の上限の内で走り、宣言の後の準備も同じ層で組む。
  ;; 見積もりを切らずに判じれば、準備の層の小さい機体は先の組みが一度も通らず赤。
  (<- run WarmRun (layer-room tmp-path (layer-files 0 (* 640 MIB) 0) GIB))
  (<- kind (| str None) (refused-kind run.seen))
  (assert (is kind None) run.seen)
  (assert (= run.launches 1) run.launches))


;; 失敗ケース(2026-11-05 の node-b): 層 1.5 GiB の working set 48 MB(組みの名残だけ)に、待ちの子と別の組みを含んで測った見積もり 1.59 GB が
;; project の最新の実測として残った。見積もりを層の上限でしか切らないと 48 MB + 1.59 GB > 1.61 GB で全部の先の組みを断り、宣言の後の準備に
;; 待ちが残る。上限の 4 分の 3(1.125 GiB)で切れば通す。
(deftest test-a-nearly-idle-layer-admits-a-build-whose-stale-estimate-nearly-fills-the-layer [tmp-path]
  (<- run WarmRun (layer-room tmp-path (layer-files (* 48 MIB) (+ GIB (* 512 MIB)) 0) 1593688064))
  (<- kind (| str None) (refused-kind run.seen))
  (assert (is kind None) run.seen)
  (assert (= run.launches 1) run.launches))


(deftest test-a-warm-build-is-refused-when-the-watch-lowered-the-layer-below-its-use [tmp-path]
  ;; 機体の memory の見張りが追い出しの線の手前で層の上限を使いの下まで下げた(working set 500 MiB > 上限 400 MiB): 機体が苦しいので断る。
  (<- run WarmRun (layer-room tmp-path (layer-files (* 500 MIB) (* 400 MIB) 0) (* 100 MIB)))
  (<- kind (| str None) (refused-kind run.seen))
  (assert (= kind EnvFailureKind.NO-MEMORY-ROOM.value) run.seen)
  (assert (= run.launches 0) run.launches))


(deftest test-an-unreadable-layer-falls-back-to-the-container-reading [tmp-path]
  ;; 層の上限が max(宣言に memory.max の無い層)の台は container の線で判じる(3.5 GiB + 1 GiB > 3 GiB — 断る)。測れない側に倒さない。
  (<- run WarmRun (layer-room tmp-path (layer-files (* 100 MIB) "max" 0) GIB))
  (<- kind (| str None) (refused-kind run.seen))
  (assert (= kind EnvFailureKind.NO-MEMORY-ROOM.value) run.seen)
  (assert (= run.launches 0) run.launches))


(defk write-layer [layer held]
  {:pre [(: layer Path) (: held int)] :post [(: % None)] :tags {:context "doeff-cluster-test" :role "program"}}
  "組みの置かれる層の memory の file を、回収できない使い held と page cache 100 MiB の読みに置くため(準備の間の層の動きの代わり)。"
  (.mkdir layer :parents True :exist-ok True)
  (for [#(name text) (.items (layer-files (+ held (* 100 MIB)) (* 640 MIB) (* 100 MIB)))]
    (.write-text (/ layer name) (+ text "\n")))
  None)


(defk sampled-while-running [runs layer key text]
  {:pre [(: runs ToolRuns) (: layer Path) (: key str) (: text str)] :post [(: % tuple)] :tags {:context "doeff-cluster-test" :role "program"}}
  "回収できない使い 20 MiB の層で job の準備を起こし、走っている間の拍で層を 300 → 470 → 100 MiB と動かして観測し、終わらせてからもう
   1 回観測するため。答え = #(準備の道具に渡した memory の file の path 終わった後の観測)。"
  (<- (write-layer layer (* 20 MIB)))
  (<- (PrepareEnv key text None))
  (for [held [(* 300 MIB) (* 470 MIB) (* 100 MIB)]]
    (<- (write-layer layer held))
    (<- (ObserveEnvs)))
  (val argv (get runs.argvs 0))
  (val memory (get argv (+ (.index argv "--memory") 1)))
  (setv runs.released True)
  (<- after tuple (ObserveEnvs))
  #(memory after))


(deftest test-the-host-samples-the-layer-of-a-running-preparation-for-its-build-peak [tmp-path]
  ;; 失敗ケース(2026-11-08 の node-d〜g — kernel 5.15 に memory.peak が無い): 組みの山を測る物が無く、完成の印の buildMemoryBytes が全部 null
  ;; だった。worker は準備を起こす前と、走っている間の拍ごとに組みの置かれる層の回収できない使いを読み、起こす前の読みと最大を準備の
  ;; process へ渡す file に書く(最大は戻らない — 100 MiB へ下がった拍の後も 470 MiB)。層の無い機体は file を書かない。
  (<- env RuntimeEnv (declared 1))
  (<- key str (env-key-of env))
  (<- text str (declared-text env))
  (val layer (/ tmp-path "cgroup" "prepare"))
  (val runs (ToolRuns))
  (<- base EnvSettings (settings-at (/ tmp-path "layer")))
  (val settings (replace base :prepare-layer-dir (str layer)))
  (<- seen tuple (with-handlers [(state) (sync-time-handler) slog-handler os-file-handler subprocess-handler (inline-env-tool runs)
                                (env-host settings)]
                  (sampled-while-running runs layer key text)))
  (setv #(memory after) seen)
  (assert (= (json.loads (.read-text (Path memory))) {"baseBytes" (* 20 MIB) "peakBytes" (* 470 MIB)}) memory)
  (<- ready (| CodeView None) (view-of after key))
  (assert (and (is-not ready None) (= ready.state CodeState.READY)) ready)
  (val bare-runs (ToolRuns))
  (<- bare EnvSettings (settings-at (/ tmp-path "bare")))
  (<- bare-seen tuple (with-handlers [(state) (sync-time-handler) slog-handler os-file-handler subprocess-handler (inline-env-tool bare-runs)
                                     (env-host bare)]
                       (sampled-while-running bare-runs (/ tmp-path "unused") key text)))
  (val bare-memory (get bare-seen 0))
  (assert (not (.exists (Path bare-memory))) bare-memory))


(deftest test-the-prepare-layer-wins-over-the-jobs-layer-and-no-layer-means-the-container []
  ;; 組みの process の置き場と同じ順: 準備の層 → jobs の層 → 層なし(None = container の読み)。
  (<- with-prepare (| str None) (prepare-layer-dir "/sys/fs/cgroup" "prepare" "jobs"))
  (<- with-jobs (| str None) (prepare-layer-dir "/sys/fs/cgroup" None "jobs"))
  (<- without (| str None) (prepare-layer-dir "/sys/fs/cgroup" None None))
  (assert (= with-prepare "/sys/fs/cgroup/prepare"))
  (assert (= with-jobs "/sys/fs/cgroup/jobs"))
  (assert (is without None)))


(defk memory-room [tmp-path current build-memory]
  {:pre [(: tmp-path Path) (: current int) (: build-memory (| int None))] :post [(: % WarmRun)] :tags {:context "doeff-cluster-test" :role "program"}}
  "memory.max 4 GiB・memory.current = current の台で先の組みを回すため。build-memory が在れば同じ project の root を 1 つ置き、印に組みの山を
   書く(見積もりの元)。答え = WarmRun。"
  (<- cgroup str (cgroup-at tmp-path (str current) (str (* 4 GIB))))
  (<- settings EnvSettings (settings-at tmp-path :cgroup-dir cgroup))
  (when (is-not build-memory None)
    (<- env-1 RuntimeEnv (declared 1))
    (<- (made-root settings "aaaaaaaaaaaaaaaaaaaaaaaa" env-1 100 1000 build-memory)))
  (<- fresh RuntimeEnv (declared 5))
  (<- key str (env-key-of fresh))
  (<- text str (declared-text fresh))
  (val runs (ToolRuns))
  (val notes (LogLines))
  (<- seen WarmSeen (run-warm settings runs notes key text True))
  (WarmRun :seen seen :launches (len runs.launches) :lines notes.lines))


(deftest test-a-warm-build-without-memory-room-is-refused-before-it-starts [tmp-path]
  ;; memory.current 2.75 GiB + 組みの山の見積もり(実測が無いので既定の 512 MiB)= 3.25 GiB > memory.max 4 GiB × 0.75 = 3 GiB: no-memory-room で
  ;; 断る(準備の道具を起こさない・log の行に memory の読みと見積もり)。
  (<- run WarmRun (memory-room tmp-path (+ (* 2 GIB) (* 768 MIB)) None))
  (val seen run.seen)
  (val launches run.launches)
  (val lines run.lines)
  (assert (= launches 0) launches)
  (<- kind (| str None) (refused-kind seen))
  (assert (= kind EnvFailureKind.NO-MEMORY-ROOM.value) seen)
  (assert (= (lfor #(name fields) lines #(name (get fields "kind") (get fields "memory_current") (get fields "memory_max") (get fields "peak_bytes")))
             [#(WARM-REFUSED-LOG EnvFailureKind.NO-MEMORY-ROOM.value (+ (* 2 GIB) (* 768 MIB)) (* 4 GIB) DEFAULT-BUILD-MEMORY-BYTES)])
          lines)
  (assert (= (get seen.report "memoryUnmeasured") []) seen.report))


(deftest test-the-memory-estimate-is-the-previous-build-peak-of-the-same-project [tmp-path]
  ;; 同じ memory の台でも、同じ project の前の組みの実測(印の buildMemoryBytes = 100 MiB)が在れば見積もりはそれ — 2.75 GiB + 100 MiB < 3 GiB
  ;; なので組む。実測を読まずに既定の値で判じれば断って赤。
  (<- run WarmRun (memory-room tmp-path (+ (* 2 GIB) (* 768 MIB)) (* 100 MIB)))
  (val seen run.seen)
  (val launches run.launches)
  (val lines run.lines)
  (assert (= launches 1) launches)
  (<- kind (| str None) (refused-kind seen))
  (assert (is kind None) seen)
  (assert (= lines #()) lines))


(deftest test-a-warm-build-on-a-host-whose-memory-cannot-be-read-starts-and-says-so [tmp-path]
  ;; memory の file が無い台(cgroup v1 の代わり — settings-at の既定)と、上限が max の台: 断らずに組み、heartbeat の memoryUnmeasured に root の
  ;; キーを載せ、log に理由の 1 行。読める台では memoryUnmeasured は空(上の 2 本)。
  (<- fresh RuntimeEnv (declared 5))
  (<- key str (env-key-of fresh))
  (<- text str (declared-text fresh))
  (val bare (cut key (len "env-") None))
  (val runs (ToolRuns))
  (val notes (LogLines))
  (<- settings EnvSettings (settings-at tmp-path))
  (<- seen WarmSeen (run-warm settings runs notes key text True))
  (assert (= (len runs.launches) 1) runs.launches)
  (assert (= (get seen.report "memoryUnmeasured") [bare]) seen.report)
  (assert (= (lfor #(name fields) notes.lines #(name (get fields "key"))) [#(MEMORY-UNMEASURED-LOG bare)]) notes.lines)
  ;; 上限が max(container の memory の上限が無い)
  (val other (/ tmp-path "other"))
  (.mkdir other)
  (<- cgroup str (cgroup-at other (str GIB) "max"))
  (<- unlimited EnvSettings (settings-at other :cgroup-dir cgroup))
  (val other-runs (ToolRuns))
  (val other-notes (LogLines))
  (<- unlimited-seen WarmSeen (run-warm unlimited other-runs other-notes key text True))
  (assert (= (len other-runs.launches) 1) other-runs.launches)
  (assert (= (get unlimited-seen.report "memoryUnmeasured") [bare]) unlimited-seen.report)
  (assert (in "max" (get (get (get other-notes.lines 0) 1) "reason")) other-notes.lines))


;; --- 旧が動いている間の準備の焼きの並べる数(2026-10-08)------------------------------------------------

(defk prepare-with-and-without-jobs [key text other-key other-text]
  {:pre [(: key str) (: text str) (: other-key str) (: other-text str)] :post [(: % None)]
   :tags {:context "doeff-cluster-test" :role "program"}}
  "並べる数を載せた準備(旧い process が動いている間の新しい版)と載せない準備を 1 つずつ頼むため(同時の上限 2 本の内 — 2 本とも起きる)。"
  (<- (PrepareEnv key text :compile-jobs 2))
  (<- (PrepareEnv other-key other-text :compile-jobs None))
  None)


(deftest test-the-prepare-request-carries-the-compile-jobs [tmp-path]
  ;; 失敗ケース(2026-10-08): env-host は準備の頼み(PrepareEnv)の並べる数を、準備の process への頼みの JSON(compileJobs)に載せる。
  ;; 載せない頼みは null(焼く道具の既定 = cgroup の CPU の上限・天井 BAKE-JOBS-CEILING)。直す前は PrepareEnv にも頼みの JSON にも並べる数が無かった。
  (val runs (ToolRuns))
  (<- settings EnvSettings (settings-at tmp-path))
  (<- env RuntimeEnv (declared 1))
  (<- other RuntimeEnv (declared 2))
  (<- key str (env-key-of env))
  (<- text str (declared-text env))
  (<- other-key str (env-key-of other))
  (<- other-text str (declared-text other))
  (<- (with-handlers [(state) (sync-time-handler) slog-handler os-file-handler subprocess-handler (inline-env-tool runs) (env-host settings)]
        (prepare-with-and-without-jobs key text other-key other-text)))
  (assert (= (len runs.launches) 2) runs.launches)
  (val requests (lfor path runs.launches (json.loads (.read-text (Path path)))))
  (assert (= (lfor r requests #((+ "env-" (get r "key")) (get r "compileJobs"))) [#(key 2) #(other-key None)]) requests))


(defk prepare-a-job-and-a-warm-root [key text other-key other-text]
  {:pre [(: key str) (: text str) (: other-key str) (: other-text str)] :post [(: % None)]
   :tags {:context "doeff-cluster-test" :role "program"}}
  "plan が 1 拍で返す並び(job の準備と先読みの準備・どちらも並べる数を載せない)を env-host へ頼むため(同時の上限 2 本の内 — 2 本とも起きる)。"
  (<- (PrepareEnv key text :compile-jobs None))
  (<- (PrepareEnv other-key other-text :compile-jobs None :warm True))
  None)


(deftest test-the-host-carries-the-compile-jobs-of-a-warm-preparation-unchanged [tmp-path]
  ;; 失敗ケース(2026-10-12): 「走っている準備の横で起こす先読みは天井を分けた数で
  ;; 焼く」を env-host の起こしの所に書くと、方策(policy の replace-step・start-step)が載せなかった並べる数 None を env-host が数に
  ;; 書き換え、焼きの並列数の既定(bake_plan の cpu-limit-of — pod の上限と天井)を通らない数で焼く(上限 8 の pod で下がり、上限 2 の
  ;; pod で越える)。検の一式と commit の時の検は、その差分をどれも通した。env-host は頼みの並べる数を、先読みでも、走っている準備の
  ;; 横でも書き換えずに準備の process へ運ぶ(None = 道具の既定)。
  (val runs (ToolRuns))
  (<- settings EnvSettings (settings-at tmp-path))
  (<- env RuntimeEnv (declared 1))
  (<- other RuntimeEnv (declared 2))
  (<- key str (env-key-of env))
  (<- text str (declared-text env))
  (<- other-key str (env-key-of other))
  (<- other-text str (declared-text other))
  (<- (with-handlers [(state) (sync-time-handler) slog-handler os-file-handler subprocess-handler (inline-env-tool runs) (env-host settings)]
        (prepare-a-job-and-a-warm-root key text other-key other-text)))
  (assert (= (len runs.launches) 2) runs.launches)
  (val requests (lfor path runs.launches (json.loads (.read-text (Path path)))))
  (assert (= (lfor r requests #((+ "env-" (get r "key")) (get r "compileJobs"))) [#(key None) #(other-key None)]) requests))


;; --- 準備の層の空きで絞る起こし ---------------------------------------------------------------------------
;; 失敗ケース(2026-11-09 の node-f): 準備の層 640M(1 本分)に job の準備 2 本を CPU の枠 2 だけで並べ、1 本 約 360 MB の準備が層の上限で
;; 互いを OOM kill し合い、env-incompatible と記録して起こし直し続けた(patrol-watch・rules・node-boot-facts が起きない)。準備の層を持つ
;; worker は、層の空きが準備の見込みの山以上の時だけ起こし、足りない間は断らずに待たせる。層の memory の上限で殺された準備は失敗に
;; せず、層が空いてから 1 本だけで起こし直す。

(defk layer-settings [tmp-path limit]
  {:pre [(: tmp-path Path) (: limit int)] :post [(: % EnvSettings)] :tags {:context "doeff-cluster-test" :role "program"}}
  "準備の層を持つ worker の設定を作るため: 準備の子は tmp の層の dir の下(prepare-procs)・層の memory の file は回収できない使い 0
   (page cache 100 MiB だけ)と上限 limit。"
  (val layer (/ tmp-path "cg" "prepare"))
  (.mkdir layer :parents True :exist-ok True)
  (for [#(name text) (.items (layer-files (* 100 MIB) limit (* 100 MIB)))]
    (.write-text (/ layer name) (+ text "\n")))
  (<- base EnvSettings (settings-at (/ tmp-path "w")))
  (replace base :prepare-procs (str (/ layer "cgroup.procs")) :prepare-layer-dir (str layer)))


(defrecord LayerSeen
  "準備の層の筋書きの見え方: views = 拍ごとの観測・launches = 拍ごとの、それまでに起こした準備の道具の数。"
  (#^ tuple views)
  (#^ tuple launches))


(defk two-jobs-in-one-layer [runs key text other-key other-text]
  {:pre [(: runs ToolRuns) (: key str) (: text str) (: other-key str) (: other-text str)] :post [(: % LayerSeen)]
   :tags {:context "doeff-cluster-test" :role "program"}}
  "job の準備 2 本を同じ拍に頼んで観測し、走っている準備を終わらせて 2 拍観測するため。"
  (<- (PrepareEnv key text None))
  (<- (PrepareEnv other-key other-text None))
  (<- first tuple (ObserveEnvs))
  (val first-launches (len runs.launches))
  (setv runs.released True)
  (<- second tuple (ObserveEnvs))
  (val second-launches (len runs.launches))
  (<- third tuple (ObserveEnvs))
  (LayerSeen :views #(first second third) :launches #(first-launches second-launches (len runs.launches))))


(deftest test-a-prepare-layer-for-one-preparation-runs-two-job-preparations-one-after-the-other [tmp-path]
  (<- env RuntimeEnv (declared 1))
  (<- other RuntimeEnv (declared 2))
  (<- key str (env-key-of env))
  (<- text str (declared-text env))
  (<- other-key str (env-key-of other))
  (<- other-text str (declared-text other))
  (val runs (ToolRuns))
  (<- settings EnvSettings (layer-settings tmp-path (* 640 MIB)))
  (<- seen LayerSeen (with-handlers [(state) (sync-time-handler) slog-handler os-file-handler subprocess-handler (inline-env-tool runs)
                                     (env-host settings)]
                       (two-jobs-in-one-layer runs key text other-key other-text)))
  ;; 1 拍目: 1 本だけ起き、もう 1 本は断らずに待つ(どちらも PREPARING)。
  (assert (= (get seen.launches 0) 1) seen.launches)
  (for [k [key other-key]]
    (<- view (| CodeView None) (view-of (get seen.views 0) k))
    (assert (and (is-not view None) (= view.state CodeState.PREPARING)) view))
  ;; 2 拍目: 先の準備が終わって READY、待っていた準備が起きる。3 拍目: 両方 READY。
  (assert (= (get seen.launches 1) 2) seen.launches)
  (<- done (| CodeView None) (view-of (get seen.views 1) key))
  (assert (and (is-not done None) (= done.state CodeState.READY)) done)
  (for [k [key other-key]]
    (<- view (| CodeView None) (view-of (get seen.views 2) k))
    (assert (and (is-not view None) (= view.state CodeState.READY)) view)))


(defk killed-in-a-shared-layer [runs settings key text other-key other-text]
  {:pre [(: runs ToolRuns) (: settings EnvSettings) (: key str) (: text str) (: other-key str) (: other-text str)] :post [(: % LayerSeen)]
   :tags {:context "doeff-cluster-test" :role "program"}}
  "2 本分の層で job の準備 2 本を起こし、先の 1 本を層の memory の上限で殺し(子の memory.events に oom_kill 1・答えなしの -9)、観測し、
   もう 1 本を終わらせて観測し、1 本だけで起こし直した準備もまた殺して観測するため。"
  (<- (PrepareEnv key text None))
  (<- (PrepareEnv other-key other-text None))
  (<- started tuple (ObserveEnvs))
  (<- group str (prepare-group-dir settings.prepare-procs settings.state key))
  (.mkdir (Path group) :parents True :exist-ok True)
  (.write-text (/ (Path group) "memory.events") "low 0\nhigh 0\nmax 3\noom 1\noom_kill 1\n")
  (setv runs.killed (frozenset [FIRST-PID]))
  (<- killed tuple (ObserveEnvs))
  (val killed-launches (len runs.launches))
  (setv runs.released True)
  (setv runs.killed (frozenset [FIRST-PID (+ FIRST-PID 2)]))
  (<- relaunched tuple (ObserveEnvs))
  (val relaunched-launches (len runs.launches))
  (<- again tuple (ObserveEnvs))
  (LayerSeen :views #(started killed relaunched again) :launches #(killed-launches relaunched-launches (len runs.launches))))


(deftest test-a-preparation-killed-for-memory-in-a-shared-layer-waits-and-is-relaunched-alone [tmp-path]
  (<- env RuntimeEnv (declared 1))
  (<- other RuntimeEnv (declared 2))
  (<- key str (env-key-of env))
  (<- text str (declared-text env))
  (<- other-key str (env-key-of other))
  (<- other-text str (declared-text other))
  (val runs (ToolRuns))
  (<- settings EnvSettings (layer-settings tmp-path (* 2 GIB)))
  (<- seen LayerSeen (with-handlers [(state) (sync-time-handler) slog-handler os-file-handler subprocess-handler (inline-env-tool runs)
                                     (env-host settings)]
                       (killed-in-a-shared-layer runs settings key text other-key other-text)))
  ;; 2 本分の層なので 2 本とも起きる。殺された準備は失敗(env-incompatible)にならず待ちに戻り(PREPARING)、もう 1 本が走っている間は
  ;; 起こし直さない。
  (<- killed (| CodeView None) (view-of (get seen.views 1) key))
  (assert (and (is-not killed None) (= killed.state CodeState.PREPARING)) killed)
  (assert (= (get seen.launches 0) 2) seen.launches)
  ;; もう 1 本が終わった拍で、殺された準備を 1 本だけで起こし直す。
  (<- other-done (| CodeView None) (view-of (get seen.views 2) other-key))
  (assert (and (is-not other-done None) (= other-done.state CodeState.READY)) other-done)
  (assert (= (get seen.launches 1) 3) seen.launches)
  ;; 1 本だけでもなお層の上限で殺された準備は、層に入らない準備として memory-killed の失敗(env-incompatible でない)。
  (<- failed (| CodeView None) (view-of (get seen.views 3) key))
  (assert (and (is-not failed None) (= failed.state CodeState.FAILED) (is-not failed.failure None)
               (= failed.failure.kind EnvFailureKind.MEMORY-KILLED))
          failed)
  (assert (= (get seen.launches 2) 3) seen.launches))


;; --- 宣言がもう求めない版の準備の取り下げ(2026-11-27 の zeus-native)-------------------------------------------
;; 準備の列は頼まれた順に同時 2 本まで。宣言が替わっても古い版の準備を捨てず、混んだ機体で古い版の準備が期限で止められては起こし直され、
;; 今の宣言の準備が待ち続けて版が入れ替わらなかった。WithdrawEnvs は宣言に無いキーの待ちを捨て、準備中を group ごと止めて枠を空け、
;; 同じ呼びの中で今の宣言の準備を起こす。反例 = 直す前の env-host(WithdrawEnvs を知らない — 古い 2 本が枠を持ち続ける)。

(defclass WithdrawLines []
  "noted-withdrawals の記録: lines = 取り下げの 2 つの行の #(名 欄の dict) の列(出た順)。"
  (defn #^ None __init__ [self]
    (setv #^ (get tuple #(tuple ...)) self.lines #())
    None))


(defhandler noted-withdrawals [#^ WithdrawLines notes]
  ;; 引数に残す理由: 検ごとに別の記録を並べる。取り下げの 2 つの行だけを覚え、他の行は外側の slog-handler へ渡す。
  (SlogEffect []
    (if (in effect.msg #(WITHDRAWN-LOG WITHDRAW-UNSTOPPED-LOG))
        (do (setv notes.lines (+ notes.lines #(#(effect.msg (dict effect.kwargs)))))
            (resume None))
        (do (<- answer effect)
            (resume answer)))))


(defrecord WithdrawSeen
  "取り下げの筋書きの見え方: before = 3 つの版を頼んだ後の観測・after = 取り下げた後の観測・again = もう 1 拍観測した後の観測・
   took-ms = WithdrawEnvs の呼びの頭から終わりまでの壁の時計の ms。"
  (#^ tuple before)
  (#^ tuple after)
  (#^ tuple again)
  (#^ int took-ms))


(defk three-versions-then-withdraw [keys texts wanted]
  {:pre [(: keys tuple) (: texts tuple) (: wanted frozenset)] :post [(: % WithdrawSeen)] :tags {:context "doeff-cluster-test" :role "program"}}
  "3 つの版の準備を頼まれた順に頼み(同時 2 本 — 3 本目は待つ)、宣言が今の版だけを求めるとして取り下げ、もう 1 拍観測するため。"
  (for [#(key text) (zip keys texts)]
    (<- (PrepareEnv key text None :service True)))
  (<- before tuple (ObserveEnvs))
  (<- began int (now-epoch-ms))
  (<- (WithdrawEnvs wanted))
  (<- ended int (now-epoch-ms))
  (<- after tuple (ObserveEnvs))
  (<- again tuple (ObserveEnvs))
  (WithdrawSeen :before before :after after :again again :took-ms (- ended began)))


(defk run-withdraw [settings runs notes count]
  {:pre [(: settings EnvSettings) (: runs ToolRuns) (: notes WithdrawLines) (: count int)] :post [(: % tuple)]
   :tags {:context "doeff-cluster-test" :role "program"}}
  "count 個の版の宣言を作り、最後の版だけを求める取り下げの筋書きを本物の file system の上の env-host で回すため。答え = #(キーの列 見え方)。"
  (var keys #())
  (var texts #())
  (for [n (range 1 (+ count 1))]
    (<- env RuntimeEnv (declared n))
    (<- key str (env-key-of env))
    (<- text str (declared-text env))
    (:= keys (+ keys #(key)))
    (:= texts (+ texts #(text))))
  (<- seen WithdrawSeen (with-handlers [(state) (sync-time-handler) slog-handler (noted-withdrawals notes) os-file-handler subprocess-handler
                                        (inline-env-tool runs) (env-host settings)]
                          (three-versions-then-withdraw keys texts (frozenset #((get keys -1))))))
  #(keys seen))


(deftest test-withdrawing-old-versions-frees-the-slots-for-the-declared-version-at-once [tmp-path]
  ;; 古い 2 つの版(1・2)が同時 2 本の枠を持ち、今の版(3)が待つ。取り下げで古い 2 本を group ごと止め、待ちの今の版を同じ呼びの中で
  ;; 起こす(枠が空くまで 60 秒以下 — 呼びの中)。取り下げた版は観測から消え、次の拍にも起こし直さない(準備の始まりは版ごとに 1 回)。
  ;; 取り下げは 1 本ずつ log に出る。
  (val runs (ToolRuns))
  (val notes (WithdrawLines))
  (<- settings EnvSettings (settings-at tmp-path))
  (<- #(keys seen) tuple (run-withdraw settings runs notes 3))
  (val old-1 (get keys 0))
  (val old-2 (get keys 1))
  (val current (get keys 2))
  (assert (= (len (set keys)) 3) keys)
  (assert (= (len (lfor v seen.before :if (= v.state CodeState.PREPARING) v)) 3) seen.before)
  (assert (= runs.stopped #(FIRST-PID (+ FIRST-PID 1))) runs.stopped)
  (assert (<= seen.took-ms 60000) seen.took-ms)
  (assert (= (len runs.launches) 3) runs.launches)
  (assert (.endswith (get runs.launches 2) (+ (cut current (len "env-") None) ".json")) runs.launches)
  (for [views #(seen.after seen.again)]
    (assert (is (! (view-of views old-1)) None) #(keys views))
    (assert (is (! (view-of views old-2)) None) #(keys views))
    (<- view (| CodeView None) (view-of views current))
    (assert (and (is-not view None) (= view.state CodeState.PREPARING)) views))
  (assert (= (sorted (gfor #(name fields) notes.lines #(name (get fields "key") (get fields "state"))))
             (sorted #(#(WITHDRAWN-LOG old-1 "running") #(WITHDRAWN-LOG old-2 "running"))))
          notes.lines))


(deftest test-withdrawing-drops-a-waiting-old-version-without-starting-it [tmp-path]
  ;; 待ちの古い版(枠が埋まって起きていない)は起こさずに捨てる。走っている今の版は止めない(同じキーの準備を 2 本動かさない)。
  (val runs (ToolRuns))
  (val notes (WithdrawLines))
  (<- base EnvSettings (settings-at tmp-path))
  (val settings (replace base :max-parallel 1))
  (<- current-env RuntimeEnv (declared 3))
  (<- old-env RuntimeEnv (declared 1))
  (<- current str (env-key-of current-env))
  (<- old str (env-key-of old-env))
  (<- current-text str (declared-text current-env))
  (<- old-text str (declared-text old-env))
  (val texts #(current-text old-text))
  (<- seen WithdrawSeen (with-handlers [(state) (sync-time-handler) slog-handler (noted-withdrawals notes) os-file-handler subprocess-handler
                                        (inline-env-tool runs) (env-host settings)]
                          (three-versions-then-withdraw #(current old) texts (frozenset #(current)))))
  (assert (= runs.stopped #()) runs.stopped)
  (assert (= (len runs.launches) 1) runs.launches)
  (assert (is (! (view-of seen.after old)) None) seen.after)
  (assert (= (lfor #(name fields) notes.lines #(name (get fields "key") (get fields "state"))) [#(WITHDRAWN-LOG old "waiting")])
          notes.lines))


(deftest test-a-withdrawn-preparation-the-os-will-not-stop-still-leaves-the-slot-and-says-so [tmp-path]
  ;; 止めを OS が断った古い版の準備(ProcessSignalRefused)も枠から外し、今の版を起こす。古い版のまま黙って枠を持たせず、warning の
  ;; 行に答えの型を名指す。
  (val runs (ToolRuns))
  (setv runs.unstoppable (frozenset #(FIRST-PID)))
  (val notes (WithdrawLines))
  (<- settings EnvSettings (settings-at tmp-path))
  (<- #(keys seen) tuple (run-withdraw settings runs notes 3))
  (assert (= (len runs.launches) 3) runs.launches)
  (assert (in #(WITHDRAW-UNSTOPPED-LOG (get keys 0) "ProcessSignalRefused")
              (lfor #(name fields) notes.lines #(name (get fields "key") (.get fields "answer"))))
          notes.lines))


(deftest test-the-preparation-starts-in-its-own-process-group-and-reaps-the-group [tmp-path]
  ;; 失敗ケース(2026-11-27 の zeus-native — 準備の層が無い機体): 期限の止めは頭の pid だけで、git・uv・焼く道具の子が残りうる。準備は
  ;; 自分の process group で起こし(StopProcess は group へ送る)、終わりの回収で group の残りも止める(reap-group)。
  (val runs (ToolRuns))
  (<- settings EnvSettings (settings-at tmp-path))
  (<- env RuntimeEnv (declared 1))
  (<- key str (env-key-of env))
  (<- text str (declared-text env))
  (<- (with-handlers [(state) (sync-time-handler) slog-handler os-file-handler subprocess-handler (inline-env-tool runs) (env-host settings)]
        (twice-then-release runs key text)))
  (assert (= runs.grouped #(#(True True))) runs.grouped))


(deftest test-the-worker-withdraws-only-preparations-the-last-read-declaration-no-longer-wants [tmp-path]
  ;; 判断(policy.withdraw-env-actions): 準備中の観測に今要るキー(宣言の job・走っている job・温める表)の外の root が在る拍だけ撃つ。
  ;; 宣言をまだ読めていない間は撃たない。温める表の準備・今の宣言の準備は取り下げない。
  (val tasks (/ tmp-path "tasks"))
  (<- current-env RuntimeEnv (declared 2))
  (<- old-env RuntimeEnv (declared 1))
  (<- warm-env RuntimeEnv (declared 4))
  (<- current-json dict (runtime-env->json current-env))
  (<- spec (task-spec {"id" "t1" "revision" "" "versions" (! (process-versions os.environ)) "program" SAMPLE-TASK-PROGRAM
                       "runtimeEnv" current-json}
                      tasks))
  (<- current str (env-key-of current-env))
  (<- old str (env-key-of old-env))
  (<- warm-key str (env-key-of warm-env))
  (<- warm-text str (declared-text warm-env))
  (val warm (WarmEnv :key warm-key :runtime-env warm-text))
  (val stale (WorldView #((CodeView old CodeState.PREPARING) (CodeView current CodeState.PREPARING) (CodeView warm-key CodeState.PREPARING)) #()))
  (val clean (WorldView #((CodeView current CodeState.PREPARING) (CodeView warm-key CodeState.PREPARING) (CodeView old CodeState.READY :path "/roots/old")) #()))
  (val read (DeclarationRead :jobs #(spec) :warm #(warm)))
  (assert (= (code-key spec) current) #((code-key spec) current))
  (<- fired tuple (withdraw-env-actions read stale))
  (assert (= fired #((WithdrawEnvs (frozenset #(current warm-key))))) fired)
  (<- quiet tuple (withdraw-env-actions read clean))
  (assert (= quiet #()) quiet)
  (<- unread tuple (withdraw-env-actions (NotYetRead) stale))
  (assert (= unread #()) unread))
