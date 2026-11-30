;; worker の世代の入れ替えで、次の世代が前の世代の常駐の job の process を起こし直さずに引き取る形の検(ADR-DOE-CLUSTER-007)。
;; 本番の process-host を本物の答え手(subprocess-handler・os-file-handler・os-proc-table-handler・os-warm-process-handler)の上で、同じ
;; log の dir を分け合う 2 つの世代として続けて回す(keeper が同じ container に並べる 2 つの世代と同じ — 世代の印だけが違う)。前の世代が
;; 常駐の job を 10 本起こし、次の世代は同じ宣言を読んで観測するだけで、process を起こさない。
;;
;; 守る事と、その失敗ケース:
;; - 次の世代は 10 本を pid と instance を変えずに引き取り、自分の観測に載せ、その止め(SignalJob)が job に届き、終わりを exit の file で読む
;;   (law a-swap-keeps-each-job-process — 失敗ケース = 次の世代が自分の copy を起こす今までの形・引き取りの後も前の世代が持ち主のまま)
;; - 入れ替えの前後で同じ job の process の木は同じ数のままで、その memory(RSS の和)は入れ替えの前の 1.1 倍を越えない
;;   (law a-job-has-one-process-through-a-swap)
;; - 前の世代(起こした worker の標準入力)が消えても、引き取られた job は止まらない
;; - 引き取られた子は前の世代の観測から合図なしに外れ、process は動き続ける(R4)
;; - 宣言の指紋が違う job は引き取らない(版の入れ替えは今までの道)
(require doeff-hy.macros [deftest defk defhandler <- val var])
(require doeff-hy.record [defrecord])
(val MODULE-TAGS {:context "doeff-cluster-test" :role "test"})
(import collections.abc [Callable])
(import os)
(import signal)
(import sys)
(import time)
(import dataclasses [dataclass replace])  ; defrecord の展開が名指す
(import pathlib [Path])
(import pytest)
(import doeff_core_effects [os-proc-table-handler os-warm-process-handler ReadProcTable])
(import doeff_core_effects._os_process [STARTED-CHILDREN])
(import doeff_cluster [JobSpec])
(import doeff_cluster [StartJob SignalJob ReapJob StopStage ReadDesired]
        doeff_cluster._worker.intent.worker_model [DesiredJobs Outcome Undeclared])
(import doeff_cluster [ObserveProcesses])
(import doeff_cluster._worker.protocol.observations [ObserveEnvDisk])
(import doeff_cluster._worker.core.job_owners [owners-dir-of owner-record-path])
(import doeff_cluster._worker.protocol.process_host [HostSettings JOB-NOT-ADOPTED-LOG])
(import doeff_core_effects [SlogEffect])
(import doeff [Program with-handlers])
(import doeff_core_effects [state slog-handler scheduled os-file-handler subprocess-handler])
(import doeff_time [sync-time-handler])
(import doeff_cluster [process-host])
(import tests.host_rig [host-settings])

;; この file の待ちは実時間が対象(本物の shim と job の process の起動と終わり — 名簿 tests/realtime_tests.toml)。
(val pytestmark pytest.mark.realtime)
(val LINUX (.startswith sys.platform "linux"))
(val NOT-LINUX "/proc の process の表と unix socket の fd の受け渡しは Linux の worker の物")

(val JOBS 10)
;; job の process の起動・引き取り・終わりを待つ上限(秒)。
(val LIMIT-SECONDS 30.0)
;; 前の世代の消失の後、引き取られた job が止められていない事を見るまでの秒(shim が EOF を読んで止める道の長さより十分長い)。
(val QUIET-SECONDS 1.0)
;; 前の世代と次の世代の印。
(val OLD "0b6f5e2a9c1d")
(val NEW "5c1d9e8f7a6b")
;; job の本体: 止められるまで眠る module(木の job として python -m で起こす)。
(val SLEEPER "import time\nwhile True:\n    time.sleep(60)\n")


(defrecord Swap
  "次の世代の筋書きの見え方: adopted = 引き取った観測・trees = 引き取りの後の job ごとの process の木(見張りの pid → 行)・quiet = 前の世代の
   消失の後の観測・ended = 次の世代の止めの後の観測。"
  (#^ tuple adopted)
  (#^ dict trees)
  (#^ tuple quiet)
  (#^ tuple ended))


(defrecord Start
  "前の世代の筋書きの見え方: views = 起こした job の観測・trees = job ごとの process の木。"
  (#^ tuple views)
  (#^ dict trees))


(defk on-host [settings program around]
  {:pre [(: settings HostSettings) (: program Program) (: around tuple)] :post [(: % (| Start Swap tuple))]
   :tags {:context "doeff-cluster-test" :role "entry"}}
  "1 つの世代の宿(process-host と本物の答え手 — tests/host_rig の run-on-host と同じ並び)で Program を回し、筋書きの見え方を返すため。
   around = process-host と本物の答え手の間に置く handler(process の表・待ちの子の効果・宣言の代役)。"
  (<- answer (scheduled (with-handlers [(state) (sync-time-handler) slog-handler os-file-handler subprocess-handler #* around (process-host settings)]
                                       program)))
  answer)


(defhandler declared [#^ tuple jobs]
  {:tags {:context "doeff-cluster-test" :role "foundation"}}
  ;; 拍の宣言の読みと実行環境の root の置き場の観測の代役(coordinator への口と env-host の外側の答え手): 宣言は jobs のまま・置き場は
  ;; 持たない(木の job だけの worker — 掃除の前の待ちが無い)。引数に残す理由: 筋書きごとの宣言(世界そのもの)。
  (ReadDesired [env-report stopping]
    (resume (DesiredJobs :jobs jobs)))
  (ObserveEnvDisk []
    (resume None)))


(defk generation-settings [state generation]
  {:pre [(: state Path) (: generation str)] :post [(: % HostSettings)] :tags {:context "doeff-cluster-test" :role "program"}}
  "同じ state dir(分け合う log の dir)の上の 1 つの世代の宿の設定(引き取りを有効にし、木の job を python で起こす)を作るため。"
  (<- base HostSettings (host-settings state :hy-command sys.executable :generation generation))
  (replace base :adopt-jobs True))


(defk service-specs [code-path count]
  {:pre [(: code-path Path) (: count int)] :post [(: % tuple)] :tags {:context "doeff-cluster-test" :role "program"}}
  "眠る module を code-path に置き、それを入口にする常駐の handoff の job の宣言を count 本作るため。"
  (.write-text (/ code-path "sleeper.py") SLEEPER :encoding "utf-8")
  (tuple (gfor i (range count) (JobSpec (.format "svc-{}" i) "sleeper" #() "rev-a" :handoff True))))


(defk observed-until [wanted]
  {:pre [(: wanted Callable)] :post [(: % tuple)] :tags {:context "doeff-cluster-test" :role "program"}}
  "観測を繰り返し、wanted が観測の列を受けるまで待って、その列を返すため(期限を過ぎたら AssertionError)。"
  (val deadline (+ (time.monotonic) LIMIT-SECONDS))
  (var views #())
  (while True
    (<- seen tuple (ObserveProcesses))
    (:= views seen)
    (when (wanted views) (break))
    (when (> (time.monotonic) deadline) (raise (AssertionError (.format "観測が揃わない: {}" views))))
    (time.sleep 0.1))
  views)


(defk tree-of [rows root]
  {:pre [(: rows tuple) (: root int)] :post [(: % tuple)] :tags {:context "doeff-cluster-test" :role "judgment"}}
  "process の表 rows のうち、root とその子孫の行を求めるため。"
  (var found #())
  (var frontier (frozenset #(root)))
  (while frontier
    (:= found (+ found (tuple (gfor r rows :if (in r.pid frontier) r))))
    (:= frontier (frozenset (gfor r rows :if (in r.ppid frontier) r.pid))))
  found)


(defk job-trees [views]
  {:pre [(: views tuple)] :post [(: % dict)] :tags {:context "doeff-cluster-test" :role "program"}}
  "見張りの pid ごとに、その process の木の行を読むため(同じ job の process の数と memory の和を数える)。"
  (<- rows tuple (ReadProcTable))
  (var trees {})
  (for [v views]
    (<- tree tuple (tree-of rows v.pid))
    (:= trees (| trees {v.pid tree})))
  trees)


(defk counts-of [trees]
  {:pre [(: trees dict)] :post [(: % dict)] :tags {:context "doeff-cluster-test" :role "judgment"}}
  "見張りの pid → その木の process の数。"
  (dfor #(pid rows) (.items trees) pid (len rows)))


(defk rss-of [trees]
  {:pre [(: trees dict)] :post [(: % int)] :tags {:context "doeff-cluster-test" :role "judgment"}}
  "job の process の木の RSS の和(byte)。"
  (sum (gfor rows (.values trees) r rows r.rss-bytes)))


(defk identities-of [views]
  {:pre [(: views tuple)] :post [(: % list)] :tags {:context "doeff-cluster-test" :role "judgment"}}
  "観測を #(job の名 pid instance) の並びにするため(2 つの世代の観測を比べる)。"
  (sorted (gfor v views #(v.name v.pid v.instance))))


(defk old-generation-started [specs code-path]
  {:pre [(: specs tuple) (: code-path str)] :post [(: % Start)] :tags {:context "doeff-cluster-test" :role "program"}}
  "前の世代: 常駐の job を全部起こし、全部の観測と process の木を返すため。"
  (for [spec specs]
    (<- (StartJob spec 1 code-path)))
  (<- views tuple (observed-until (fn [vs] (= (len vs) (len specs)))))
  ;; 見張りが job を起こし終えた(各 job の木が見張りと job の 2 つ)のを待ってから量る — 起こしの途中の木と比べない。
  (val deadline (+ (time.monotonic) LIMIT-SECONDS))
  (var trees {})
  (while True
    (<- read dict (job-trees views))
    (:= trees read)
    (when (all (gfor rows (.values trees) (>= (len rows) 2))) (break))
    (when (> (time.monotonic) deadline) (raise (AssertionError (.format "job が起きない: {}" trees))))
    (time.sleep 0.1))
  (Start :views views :trees trees))


(defk settled [views]
  {:pre [(: views tuple)] :post [(: % Start)] :tags {:context "doeff-cluster-test" :role "program"}}
  "起こし終えた job の process が起動の後の読み込みを終える間(QUIET-SECONDS)を置いてから、入れ替えの前の process の木を量るため
   (起こした直後の木は RSS が伸びている途中で、比べの元にならない)。"
  (time.sleep QUIET-SECONDS)
  (<- trees dict (job-trees views))
  (Start :views views :trees trees))


(defk starter-gone [views]
  {:pre [(: views tuple)] :post [(: % None)] :tags {:context "doeff-cluster-test" :role "program"}}
  "前の世代の worker の消失(起こした shim の標準入力の EOF — 本物の worker の kill -9 と同じ)を作るため。前の世代の答え手の子の表は
   この検の process の物なので、そこから shim の標準入力の pipe を閉じる。"
  (for [found (gfor view views (.find STARTED-CHILDREN view.pid))]
    (when (is-not found None)
      (.close (. (get found 0) stdin))))
  None)


(defk new-generation-swapped [old-views]
  {:pre [(: old-views tuple)] :post [(: % Swap)] :tags {:context "doeff-cluster-test" :role "program"}}
  "次の世代: 宣言を読んで観測で全部を引き取り、前の世代を消し、引き取った job を止めて終わりを読み、回収するまでの見え方を返すため
   (process は起こさない)。"
  (<- (ReadDesired :env-report None :stopping False))
  (<- adopted tuple (observed-until (fn [vs] (= (len vs) (len old-views)))))
  (<- trees dict (job-trees adopted))
  (<- (starter-gone old-views))
  (time.sleep QUIET-SECONDS)
  (<- quiet tuple (ObserveProcesses))
  (for [v adopted]
    (<- (SignalJob v.name v.pid StopStage.TERM (Undeclared))))
  (<- ended tuple (observed-until (fn [vs] (all (gfor v vs (is-not v.exit-code None))))))
  (for [v ended]
    (<- (ReapJob v.name v.pid Outcome.EXITED v.exit-code)))
  (Swap :adopted adopted :trees trees :quiet quiet :ended ended))


(defn stopped [pids]
  "検の後に残った job の process の group を止めるため(失敗した筋書きの後に眠る process を残さない)。"
  (for [pid pids]
    (try (os.killpg pid signal.SIGKILL)
         (except [ProcessLookupError] None))))


(deftest test-a-swap-of-a-worker-with-ten-handoff-jobs-keeps-each-pid [tmp-path]
  {:skip-if (not LINUX) :skip-reason NOT-LINUX}
  (val code (/ tmp-path "code"))
  (.mkdir code)
  (<- specs tuple (service-specs code JOBS))
  (val tools #(os-proc-table-handler os-warm-process-handler (declared specs)))
  (<- old HostSettings (generation-settings tmp-path OLD))
  (<- new HostSettings (generation-settings tmp-path NEW))
  (<- started (on-host old (old-generation-started specs (str code)) tools))
  (<- before (on-host old (settled started.views) tools))
  (try
    (do (<- swap (on-host new (new-generation-swapped before.views) tools))
        ;; 同じ pid と instance を引き取り、process を起こさない(job の process の木の数も memory も入れ替えの前のまま)。
        (assert (= (! (identities-of swap.adopted)) (! (identities-of before.views))) #(before.views swap.adopted))
        (assert (= (! (counts-of swap.trees)) (! (counts-of before.trees))) #(before.trees swap.trees))
        (assert (<= (! (rss-of swap.trees)) (* 1.1 (! (rss-of before.trees)))) #((! (rss-of before.trees)) (! (rss-of swap.trees))))
        ;; 前の世代が消えても、引き取られた job は走り続ける。
        (assert (all (gfor v swap.quiet (is v.exit-code None))) swap.quiet)
        ;; 次の世代の止めが届き、終わりを exit の file から読む(TERM で終わった job の値)。
        (assert (= (sorted (gfor v swap.ended v.exit-code)) (* [-15] JOBS)) swap.ended)
        ;; 回収した job の持ち主の記録は消える。
        (assert (= (list (.iterdir (Path (! (owners-dir-of new.log-dir))))) []) "持ち主の記録が残った"))
    (finally (stopped (gfor v before.views v.pid)))))


(defk taken-then-observed [spec code-path record-dir]
  {:pre [(: spec JobSpec) (: code-path str) (: record-dir Path)] :post [(: % Swap)] :tags {:context "doeff-cluster-test" :role "program"}}
  "前の世代: job を起こし、持ち主の記録を次の世代の物へ書き替えてから(次の世代が引き取った後の拍)観測した見え方を返すため
   (adopted = 起こした観測・quiet = 書き替えの後の観測)。"
  (<- (StartJob spec 1 code-path))
  (<- views tuple (observed-until (fn [vs] (= (len vs) 1))))
  (val path (/ record-dir (+ (. (get views 0) instance) ".json")))
  (.write-text path (.replace (.read-text path :encoding "utf-8") OLD NEW) :encoding "utf-8")
  (<- after tuple (ObserveProcesses))
  (Swap :adopted views :trees {} :quiet after :ended #()))


(deftest test-a-job-taken-by-the-next-generation-leaves-the-old-generation-without-a-signal [tmp-path]
  {:skip-if (not LINUX) :skip-reason NOT-LINUX}
  (val code (/ tmp-path "code"))
  (.mkdir code)
  (<- specs tuple (service-specs code 1))
  (val tools #(os-proc-table-handler os-warm-process-handler (declared specs)))
  (<- old HostSettings (generation-settings tmp-path OLD))
  (<- folder str (owners-dir-of old.log-dir))
  (<- seen (on-host old (taken-then-observed (get specs 0) (str code) (Path folder)) tools))
  (val pid (. (get seen.adopted 0) pid))
  (try
    (do (assert (= seen.quiet #()) seen.quiet)
        ;; 合図を送らないので、process は動き続ける。
        (os.kill pid 0))
    (finally (stopped [pid]))))


(defk read-and-observed []
  {:pre [] :post [(: % tuple)] :tags {:context "doeff-cluster-test" :role "program"}}
  "次の世代: 宣言を読んで観測した列を返すため。"
  (<- (ReadDesired :env-report None :stopping False))
  (<- seen tuple (ObserveProcesses))
  seen)


(deftest test-a-job-whose-declaration-changed-is-not-adopted [tmp-path]
  {:skip-if (not LINUX) :skip-reason NOT-LINUX}
  (val code (/ tmp-path "code"))
  (.mkdir code)
  (<- specs tuple (service-specs code 1))
  (val changed (tuple (gfor s specs (replace s :revision "rev-b"))))
  (<- old HostSettings (generation-settings tmp-path OLD))
  (<- new HostSettings (generation-settings tmp-path NEW))
  (<- before (on-host old (old-generation-started specs (str code)) #(os-proc-table-handler os-warm-process-handler (declared specs))))
  (try
    (do (<- seen (on-host new (read-and-observed) #(os-proc-table-handler os-warm-process-handler (declared changed))))
        (assert (= seen #()) seen))
    (finally (stopped (gfor v before.views v.pid)))))


(defhandler retired-declared [#^ tuple jobs #^ list noted]
  {:tags {:context "doeff-cluster-test" :role "foundation"}}
  ;; 退いた世代への宣言の読みと、行の受け手と、process の表の代役: 宣言は jobs のまま superseded(次の世代が名乗った後の返事)・
  ;; job-not-adopted の行の欄(job・reason)を noted に足す・process の表は空(起こした見張りの起こした刻が読めない — 記録を書けない子)。
  ;; 引数に残す理由: 筋書きごとの宣言と、検が読む行の入れ物。
  (ReadDesired [env-report stopping]
    (resume (DesiredJobs :jobs jobs :superseded True)))
  (ObserveEnvDisk []
    (resume None))
  (ReadProcTable []
    (resume #()))
  (SlogEffect []
    (when (= effect.msg JOB-NOT-ADOPTED-LOG)
      (.append noted #((get effect.kwargs "job") (get effect.kwargs "reason"))))
    (resume None)))


(defk started-then-retired [spec code-path]
  {:pre [(: spec JobSpec) (: code-path str)] :post [(: % tuple)] :tags {:context "doeff-cluster-test" :role "program"}}
  "記録を書けない常駐の job を起こし、退いた世代の宣言を 2 度読んで、起こした観測を返すため。"
  (<- (StartJob spec 1 code-path))
  (<- views tuple (observed-until (fn [vs] (= (len vs) 1))))
  (<- (ReadDesired :env-report None :stopping False))
  (<- (ReadDesired :env-report None :stopping False))
  views)


(deftest test-a-job-without-a-record-is-named-when-its-generation-retires [tmp-path]
  {:skip-if (not LINUX) :skip-reason NOT-LINUX}
  (val code (/ tmp-path "code"))
  (.mkdir code)
  (<- specs tuple (service-specs code 1))
  (<- old HostSettings (generation-settings tmp-path OLD))
  (val noted [])
  (<- views (on-host old (started-then-retired (get specs 0) (str code)) #(os-warm-process-handler (retired-declared specs noted))))
  (try
    (assert (= noted [#("svc-0" "unowned")]) noted)
    (finally (stopped (gfor v views v.pid)))))
