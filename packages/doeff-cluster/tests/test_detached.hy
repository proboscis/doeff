;; 切り離した task(SubmitDetached / AwaitDetached / CancelDetached / ReleaseDetached — detached_model.hy)の契約の検。
;;
;; 同じ筋書き(doeff の Program)を 3 つの組で回す:
;;   sim         … 手元の runner sim-cluster(本物の coordinator の調停ループと本物の run-worker・偽の宿が task の Program を柵の中で
;;                 走らせる — 筋書きは検の側の呼び手として sim の送り手の口で話す)・仮想の時計。担い手の死は KillWorker
;;                 (2026-09-28 まで同じ VM の模擬 detached-local の組だった — 呼び手の外側の handler を継ぐので消した)
;;   coordinator … 本物の coordinator の判断(api_policy.respond / tick)を httpx.MockTransport の後ろに置き、本物の detached-cluster と
;;                 本物の coordinator への口(heartbeat・task の file・結果の報告)で話す。担い手は同じ VM で Program を走らせる・仮想の時計
;;   served      … 本物の coordinator の process(hy -m doeff_cluster._coordinator.entry.main・HTTP・追記の log。conftest の served_coordinator が
;;                 検の間で 1 つを共有する)・同じ担い手・実時間
;; 筋書き: 送って待つ / 同じ key の送り直し / 呼び手が消えても続き再接続 / 結果の後の担い手の死 / 走っている間の担い手の死 /
;;         lease は担い手が延ばす / 取り消し / Program の例外 / 知らない key と解放 / timeout / 版の不一致 / key の衝突。
;; その後に coordinator の判断(純粋な関数)と worker の途絶の検。
(require doeff-hy.macros [deftest defk defhandler <- val var])
(require doeff-hy.record [defrecord])
(import doeff_events [MemoryBroker])
(import dataclasses [dataclass])
(val MODULE-TAGS {:context "doeff-cluster-test" :role "test"})
(import tests.room_rows [ROOM-JSONS room-compartments])
;; heartbeat で名乗る worker の tasks 区画(ADR-DOE-CLUSTER-005 — 置き方は区画の申告の和で置く)。
(setv ROOMS (room-compartments #("w" "v" "other") 10))
(import collections.abc [Callable])
(import json)
(import time)
(import urllib.parse [urlsplit parse-qsl])
(import pathlib [Path])
(import httpx)
(import pytest)
(import doeff [with_handlers Program run])
(import doeff_core_effects [Ask])
(import doeff_core_effects [reader await-handler])
(import doeff_core_effects [os-file-handler])
(import doeff_core_effects [Spawn Cancel Task TaskCancelledError])
(import doeff_time [Delay SimClock sim-time-handler async-time-handler])
(import tests.clock_fixtures [clock-ms])
(import doeff_cluster [ClusterTiming])
(import doeff_cluster [ClusterState]
        doeff_cluster._coordinator.intent.cluster_model [ComponentVersion])
(import doeff_cluster [http-request])
(import doeff_cluster._coordinator.core.detached_policy [Reply submit-detached])
(import doeff_cluster [tick])
(import doeff_cluster [responded])
(import tests.link_rig [LinkRig])

(import doeff_cluster [JobStatus]
        doeff_cluster._worker.intent.worker_model [DesiredJobs CutOff] doeff_cluster [JobPhase])
(import doeff_cluster [TaskSucceeded])
(import doeff_cluster [decode-program]
        doeff_cluster._shared.protocol.program_codec [encode-outcome])
(import doeff_cluster._shared.core.remote_rules [failed-from])
(import os)
(import doeff_cluster [process-versions])
(import doeff_cluster [SubmitDetached AwaitDetached CancelDetached ReleaseDetached DetachedSubmitted DetachedSucceeded DetachedFailed DetachedLost DetachedCancelled DetachedVersionMismatch DetachedUnknown DetachedPending DetachedRefused DetachedUnreachable DetachedAwaited DetachedUnrunnable AwaitDetachedOutbox AckDetachedOutbox DetachedOutbox DetachedOutboxAcked])
(import doeff_cluster [detached-cluster])
(import doeff_core_effects [http-production-handler])
(import doeff_core_effects [HttpRequest HttpResponse])
(import tests.transport_http [transport-http route-cell detached-sender TEST-ROUTE])
(import doeff_cluster [sim-cluster SimWorker KillWorker ReadCoordinator])
(import doeff_cluster [ProcessesOf])
(import doeff_cluster [system-of])
(import tests.detached_rig [slow-add RigWorker MemoryCoordinator worker-tick worker-loop RIG-PROVIDES])
(import tests.program_rows [SAMPLE-TASK-PROGRAM program-placed task-body-of])

(setv OTHER-VERSIONS {"python" "0.0.0" "doeff" "0"})
;; 筋書きの task が要る能力: 3 つの組の担い手(sim の worker・RigWorker の既定)が共に提供する local。
(setv LOCAL (frozenset RIG-PROVIDES))
;; 3 つの組の担い手の名(筋書きの KillWorker が名指す)。
(val RUNNER "w1")
;; sim の組の系: job を持たない(筋書きだけが呼び手として coordinator に話し、task は worker が走らせる)。
(val NO-JOBS (system-of "detached-scenarios" #()))


(defk boom-body []
  {:pre [] :post [(: % int)] :tags {:context "doeff-cluster-test" :role "entry"}}
  (<- base int (Ask "base"))
  (raise (ValueError (.format "業務の失敗 base={}" base))))

(defk boom []
  {:pre [] :post [(: % int)] :tags {:context "doeff-cluster-test" :role "entry"}}
  "例外を投げる送る Program(自分の reader を並べる — 担い手は handler を足さない)。"
  (<- value int (with-handlers [(reader {"base" 100})] (boom-body)))
  value)


(defhandler rig-runner-loss [#^ RigWorker worker]
  ;; 担い手の死(sim の組の KillWorker と同じ effect に、coordinator・served の組の担い手で答える): heartbeat が止まり、走っていた
  ;; task も消える(coordinator は lease の後に lost とする)。答え = 消えた(終わっていなかった)task の数。
  (KillWorker [name]
    (val running (lfor n worker.handles :if (not-in n worker.done) n))
    (setv worker.dead True)
    (for [handle (.values worker.handles)] (<- (Cancel handle)))
    (when worker.loop (<- (Cancel worker.loop)))
    (resume (len running))))


;; --- 組 -----------------------------------------------------------------------------------------------------

(defrecord Rig
  "筋書きを回す組。kind = 組の名・handlers = 筋書きに被せる handler の組(外側が先 — sim は使わない)・worker = 担い手(sim は None)・
   slow / lease / poll = 時間の尺度・coordinator / url = key の task を coordinator が作った数と id の列を読む先(coordinator の組は
   手元の MemoryCoordinator・served の組は本物の process の URL・sim の組は coordinator の GET /state を読むので両方 None)・
   close = 筋書きの後に閉じる物・sim-workers = sim の組の worker(SimWorker の tuple — 他の組は None)。"
  (#^ str kind)
  (#^ list handlers)
  (#^ (| RigWorker None) worker)
  (#^ float slow)
  (#^ float lease)
  (#^ float poll)
  (setv #^ (| MemoryCoordinator None) coordinator None)
  (setv #^ (| str None) url None)
  (setv #^ Callable close (fn [] None))
  (setv #^ (| tuple None) sim-workers None))


(defk sim-rig [runner-versions]
  {:pre [(: runner-versions (| dict None))] :post [(: % Rig)] :tags {:context "doeff-cluster-test" :role "foundation"}}
  "sim の組を開くため: 担い手 = 能力 local の sim の worker 1 台(runner-versions = その worker の名乗る版 — None は送り手と同じ)。
   送る Program が自分の handler を並べる(sim の宿は柵の中で走らせ、足りない handler を補わない)。task の始まりは worker の拍(0.5 秒)と
   コードの準備の拍を挟むので、slow は他の組より長く取る(仮想の時計なので走る時間は増えない)。"
  (Rig :kind "sim" :handlers [] :worker None :slow 6.0 :lease 5.0 :poll 1.0
       :sim-workers #((SimWorker :name RUNNER :provides LOCAL :versions runner-versions))))


(defk coordinator-rig [tmp-path runner-versions]
  {:pre [(: tmp-path Path) (: runner-versions (| dict None))] :post [(: % Rig)] :tags {:context "doeff-cluster-test" :role "foundation"}}
  "coordinator の組を開くため: 本物の coordinator の判断を MockTransport の後ろに置き、担い手は同じ VM で走らせる(仮想の時計 —
   runner-versions = 担い手の名乗る版・None はこの process の版)。"
  (<- here dict (process-versions os.environ))
  (val clock (SimClock))
  (val coordinator (MemoryCoordinator clock))
  (val transport (httpx.MockTransport coordinator.handle))
  (val worker (RigWorker "http://coordinator" (/ tmp-path "tasks") (or runner-versions here) :transport transport))
  (val sender (detached-sender "r"))
  (Rig :kind "coordinator"
       :handlers [(sim-time-handler :clock clock) (transport-http transport) (rig-runner-loss worker)
                  (detached-cluster (route-cell) TEST-ROUTE sender :poll-seconds 0.5)]
       :worker worker :slow 3.0 :lease 5.0 :poll 0.5 :coordinator coordinator))


(defk served-rig [url tmp-path [runner-versions None]]
  {:pre [(: url str) (: tmp-path Path) (: runner-versions (| dict None))] :post [(: % Rig)] :tags {:context "doeff-cluster-test" :role "foundation"}}
  "served の組を開くため: 本物の coordinator の process(url)に HTTP で話す(実時間 — runner-versions = 担い手の名乗る版・None は
   この process の版)。"
  (<- here dict (process-versions os.environ))
  (val worker (RigWorker url (/ tmp-path "tasks") (or runner-versions here)))
  (val sender (detached-sender "r"))
  ;; 実時間: lease は heartbeat の間隔(0.2 秒)の十倍以上に取る(込んだ機体で heartbeat が遅れても消失と取り違えない)。
  (Rig :kind "served"
       :handlers [await-handler (async-time-handler) (http-production-handler) (rig-runner-loss worker)
                  (detached-cluster (route-cell url) TEST-ROUTE sender :poll-seconds 0.2)]
       :worker worker :slow 1.0 :lease 2.5 :poll 0.2 :url url))


(defk open-sim-rig [tmp-path request [runner-versions None]]
  {:pre [(: tmp-path Path) (: request pytest.FixtureRequest) (: runner-versions (| dict None))] :post [(: % Rig)]
   :tags {:context "doeff-cluster-test" :role "foundation"}}
  "名 sim の組を開くため(組を開く関数の形 (tmp-path request [runner-versions]) にそろえる)。"
  (<- rig Rig (sim-rig runner-versions))
  rig)


(defk open-coordinator-rig [tmp-path request [runner-versions None]]
  {:pre [(: tmp-path Path) (: request pytest.FixtureRequest) (: runner-versions (| dict None))] :post [(: % Rig)]
   :tags {:context "doeff-cluster-test" :role "foundation"}}
  "名 coordinator の組を開くため(組を開く関数の形にそろえる)。"
  (<- rig Rig (coordinator-rig tmp-path runner-versions))
  rig)


(defk open-served-rig [tmp-path request [runner-versions None]]
  {:pre [(: tmp-path Path) (: request pytest.FixtureRequest) (: runner-versions (| dict None))] :post [(: % Rig)]
   :tags {:context "doeff-cluster-test" :role "foundation"}}
  "名 served の組を開くため(組を開く関数の形にそろえる)。"
  ;; 本物の coordinator の process(conftest の served_coordinator・session で共有)は served の組の検が
  ;; 走る時にだけ起こす(sim と coordinator の組だけを走らせる時は起動の数秒を払わない)。
  (<- rig Rig (served-rig (.getfixturevalue request "served_coordinator") tmp-path runner-versions))
  rig)


;; 筋書き 1 つを 3 つの組で回す: 各 deftest は `:params {"rig_name" RIGS}` で組ごとの検に展開される
;; (検の名 = `<筋書きの検>[sim]` / `[coordinator]` / `[served]`)。組を開く関数は (tmp-path request [runner-versions]) を受ける。
;; params には組の名を渡し、開く関数は型の付いた表 RIG-OPENERS から引く — params の値は検査器から型が見えない(object)ので、
;; 関数そのものを渡すと呼ぶ所が型の赤になる(#1731)。検は頭で名が str であることを確かめる。
(val RIG-OPENERS
     {"sim" open-sim-rig "coordinator" open-coordinator-rig "served" open-served-rig})
(setv RIGS [(pytest.param "sim" :id "sim")
            (pytest.param "coordinator" :id "coordinator")
            (pytest.param "served" :id "served")])


(defk open-named [rig-name tmp-path request runner-versions]
  {:pre [(: rig-name str) (: tmp-path Path) (: request pytest.FixtureRequest) (: runner-versions (| dict None))] :post [(: % Rig)]
   :tags {:context "doeff-cluster-test" :role "foundation"}}
  "名で表から組を開く関数を引き、組を開くため(runner-versions = None なら組の既定の版)。"
  (<- rig Rig ((get RIG-OPENERS rig-name) tmp-path request runner-versions))
  rig)


(defk with-worker [rig scenario]
  {:pre [(: rig Rig) (: scenario Program)] :post [(: % bool)]}
  ;; 担い手を 1 拍名乗らせてから(送った時に置ける worker が在るように)heartbeat のループを走らせ、筋書きの後に止める。
  (setv worker rig.worker)
  (when worker
    (<- (worker-tick worker))
    (<- loop Task (Spawn (worker-loop worker rig.poll) :daemon True))
    (setv worker.loop loop))
  (<- scenario)
  (when (and worker (not worker.dead))
    (setv worker.dead True)
    (assert (is-not worker.loop None) "担い手のループは筋書きの前に走らせた")
    (<- (Cancel worker.loop)))
  True)


(defk run-on [rig scenario]
  {:pre [(: rig Rig) (: scenario Program)] :post [(: % bool)]}
  ;; sim の組は筋書きを sim-cluster の中で回す(担い手は sim の worker)。他の組は handler を被せ、担い手を並べて回す。
  (try
    (if (= rig.kind "sim")
        (<- (sim-cluster :notice-broker (MemoryBroker) :timing (ClusterTiming) NO-JOBS scenario :workers rig.sim-workers))
        (<- (with-handlers rig.handlers (with-worker rig scenario))))
    (finally
      (rig.close)))
  True)


(defk runs-of [rig key]
  {:pre [(: rig Rig) (: key str)] :post [(: % int)] :tags {:context "doeff-cluster-test" :role "program"}}
  "key の task を coordinator が作った数(冪等の検 — task-ids-of の列の長さ)。"
  (<- ids list (task-ids-of rig key))
  (len ids))


(defk task-ids-of [rig key]
  {:pre [(: rig Rig) (: key str)] :post [(: % list)] :tags {:context "doeff-cluster-test" :role "program"}}
  "key の task の id の列(担い手の job の名 task/<id> を引くため — sim の組は coordinator の GET /state を読み、coordinator の組は
   手元の coordinator の状態を、served の組は本物の process の GET /state を組の HTTP の handler で読む)。"
  (cond
    (= rig.kind "sim") (do (<- state dict (ReadCoordinator "/state"))
                           (lfor t (get state "tasks") :if (= (.get t "key") key) (get t "id")))
    (is-not rig.coordinator None) (lfor #(i t) (.items rig.coordinator.state.tasks) :if (= t.key key) i)
    (is-not rig.url None) (do (<- answer HttpResponse (HttpRequest "GET" (+ rig.url "/state")))
                              (lfor t (get (json.loads answer.text) "tasks") :if (= (.get t "key") key) (get t "id")))
    True (raise (ValueError (.format "組 {} は task の id を引けない" rig.kind)))))


(defk runner-holds [rig key]
  {:pre [(: rig Rig) (: key str)] :post [(: % bool)] :tags {:context "doeff-cluster-test" :role "program"}}
  "担い手が key の task を起こし、まだ終えていないか(KillWorker が「消えた task」として数える物 — sim の組は宿の process・他の組は
   担い手の把手)。"
  (<- ids list (task-ids-of rig key))
  (val names (lfor i ids (+ "task/" i)))
  (if (= rig.kind "sim")
      (do (var held False)
          (for [name names]
            (<- processes tuple (ProcessesOf name))
            (when (any (gfor p processes (is p.ended-ms None)))
              (:= held True)))
          held)
      (any (gfor name names (and (in name rig.worker.handles) (not-in name rig.worker.done))))))


(defk await-observed [rig key probe what]
  {:pre [(: rig Rig) (: key str) (: probe Callable) (: what str)] :post [(: % (| DetachedAwaited bool))]
   :tags {:context "doeff-cluster-test" :role "program"}}
  "probe(rig key)が None でない答えを返すまで rig.poll ごとに問い、その答えを返すため — 筋書きの次の一歩を、実時間の長さ(混んだ機体で
   伸びる)でなく出来事の観測で並べる(#2849)。lease の 4 倍の間に起きなければ what を名指して赤。"
  (var seen None)
  (var waited 0.0)
  (<- first (probe rig key))
  (:= seen first)
  (while (is seen None)
    (when (> waited (* rig.lease 4))
      (raise (AssertionError (.format "{} が {} 秒の内に起きない: key {}" what (* rig.lease 4) key))))
    (<- (Delay rig.poll))
    (:= waited (+ waited rig.poll))
    (<- again (probe rig key))
    (:= seen again))
  seen)


(defk assigned-or-none [rig key]
  {:pre [(: rig Rig) (: key str)] :post [(: % (| DetachedPending None))] :tags {:context "doeff-cluster-test" :role "program"}}
  "送りが coordinator に届き、task が担い手に割り当てられていればその答え(DetachedPending)— まだなら None。"
  (<- answer (AwaitDetached key :timeout-seconds 0.0))
  (if (and (isinstance answer DetachedPending) (= answer.phase "assigned")) answer None))


(defk held-or-none [rig key]
  {:pre [(: rig Rig) (: key str)] :post [(: % (| bool None))] :tags {:context "doeff-cluster-test" :role "program"}}
  "担い手が key の task を起こしていれば True — まだなら None。"
  (<- held bool (runner-holds rig key))
  (if held True None))



(defk run-scenario [rig scenario]
  {:pre [(: rig Rig) (: scenario Callable)] :post [(: % bool)]}
  "筋書き(Rig を受けて Program を返す関数)を組の上で回す。"
  (<- ok (run-on rig (scenario rig)))
  ok)


;; --- 筋書き ---------------------------------------------------------------------------------------------------

(defk submit-and-await [rig]
  {:pre [(: rig Rig)] :post [(: % bool)]}
  (<- submitted DetachedSubmitted (submit-detached-task (slow-add rig.slow 1) :needs LOCAL :key "k-basic" :lease-seconds rig.lease :memory-mib 1024))
  (assert (= submitted (DetachedSubmitted "k-basic" True)))
  (<- outcome (AwaitDetached "k-basic"))
  (assert (= outcome (DetachedSucceeded 101)) outcome)
  True)

(deftest test-submit-and-await-returns-the-value [rig-name tmp-path request]
  {:params {"rig_name" RIGS}}
  (assert (isinstance rig-name str) rig-name)
  (<- rig Rig (open-named rig-name tmp-path request None))
  (<- ok (run-scenario rig submit-and-await))
  (assert ok))


(defk resubmit-same-key [rig]
  {:pre [(: rig Rig)] :post [(: % bool)]}
  (<- first DetachedSubmitted (submit-detached-task (slow-add rig.slow 2) :needs LOCAL :key "k-idem" :lease-seconds rig.lease :memory-mib 1024))
  (<- second DetachedSubmitted (submit-detached-task (slow-add rig.slow 2) :needs LOCAL :key "k-idem" :lease-seconds rig.lease :memory-mib 1024))
  (assert (= #(first.created second.created) #(True False)))
  (<- outcome (AwaitDetached "k-idem"))
  (assert (= outcome (DetachedSucceeded 102)) outcome)
  ;; 終わった後の送り直しも同じ行(走らせ直さない)。
  (<- third DetachedSubmitted (submit-detached-task (slow-add rig.slow 2) :needs LOCAL :key "k-idem" :lease-seconds rig.lease :memory-mib 1024))
  (assert (not third.created))
  (<- runs int (runs-of rig "k-idem"))
  (assert (= runs 1) runs)
  True)

(deftest test-resubmitting-the-same-key-runs-once [rig-name tmp-path request]
  {:params {"rig_name" RIGS}}
  (assert (isinstance rig-name str) rig-name)
  (<- rig Rig (open-named rig-name tmp-path request None))
  (<- ok (run-scenario rig resubmit-same-key))
  (assert ok))


(defk submit-then-wait [key seconds lease]
  {:pre [(: key str) (: seconds float) (: lease float)] :post [(: % DetachedSucceeded)]}
  (<- (submit-detached-task (slow-add seconds 3) :needs LOCAL :key key :lease-seconds lease :memory-mib 1024))
  (<- outcome DetachedSucceeded (AwaitDetached key))
  outcome)

(defk task-longer-than-the-lease [rig]
  {:pre [(: rig Rig)] :post [(: % bool)]}
  ;; lease は担い手が延ばす: lease の 2 倍かかる task も、担い手が生きている限り消えない(呼び手の問い合わせは無くてよい)。
  (<- (submit-detached-task (slow-add (* rig.lease 2) 11) :needs LOCAL :key "k-long" :lease-seconds rig.lease :memory-mib 1024))
  (<- outcome (AwaitDetached "k-long"))
  (assert (= outcome (DetachedSucceeded 111)) outcome)
  True)

(deftest test-the-runner-extends-the-lease-of-a-long-task [rig-name tmp-path request]
  {:params {"rig_name" RIGS}}
  (assert (isinstance rig-name str) rig-name)
  (<- rig Rig (open-named rig-name tmp-path request None))
  (<- ok (run-scenario rig task-longer-than-the-lease))
  (assert ok))


(defk caller-vanishes-and-reconnects [rig]
  {:pre [(: rig Rig)] :post [(: % bool)]}
  ;; 呼び手(送って待つ task)を取り消す = 呼び手が消えた。task は続き、別の呼び手が同じ key で結果を受け取る。取り消すのは送りが
  ;; coordinator に届いて担い手に割り当てられた後(実時間の長さで代えない — 混んだ機体で送りが遅れると DetachedUnknown で揺れた・#2849)。
  (<- caller Task (Spawn (submit-then-wait "k-vanish" rig.slow rig.lease)))
  (<- (await-observed rig "k-vanish" assigned-or-none "送りの到着と割り当て"))
  (<- (Cancel caller))
  (<- early DetachedPending (AwaitDetached "k-vanish" :timeout-seconds 0.0))
  (assert (= #(early.key early.phase) #("k-vanish" "assigned")) early)   ; runner は組ごとの担い手の名
  (<- (Delay rig.slow))
  (<- outcome (AwaitDetached "k-vanish"))
  (assert (= outcome (DetachedSucceeded 103)) outcome)
  True)

(deftest test-task-survives-the-caller-and-a-new-caller-reconnects [rig-name tmp-path request]
  {:params {"rig_name" RIGS}}
  (assert (isinstance rig-name str) rig-name)
  (<- rig Rig (open-named rig-name tmp-path request None))
  (<- ok (run-scenario rig caller-vanishes-and-reconnects))
  (assert ok))


(defk submit-after-a-pause [key seconds lease]
  {:pre [(: key str) (: seconds float) (: lease float)] :post [(: % DetachedSucceeded)]}
  "送る前に seconds の間を置く呼び手(その間に取り消されれば送りは出ない — 失敗ケースが送りの前の取り消しを確かに作るため)。"
  (<- (Delay seconds))
  (<- outcome DetachedSucceeded (submit-then-wait key seconds lease))
  outcome)


(defk settled-or-none [rig key]
  {:pre [(: rig Rig) (: key str)] :post [(: % (| DetachedAwaited None))] :tags {:context "doeff-cluster-test" :role "program"}}
  "coordinator が key について答えられればその答え — 起きた直後で「知らない」と言えない間(DetachedUnreachable)は None。"
  (<- answer (AwaitDetached key :timeout-seconds 0.0))
  (if (isinstance answer DetachedUnreachable) None answer))


(defk caller-vanishes-before-the-submit-arrives [rig]
  {:pre [(: rig Rig)] :post [(: % bool)]}
  ;; 失敗ケース(#2849): 呼び手を、送りが coordinator に届く前に取り消す(呼び手は送る前の間に居る)。送りは届かず、key は知られない
  ;; (DetachedUnknown)・task は作られない。上の筋書きの「届いた後に取り消す」が、時間でなく割り当ての観測で並んでいる証拠
  ;; (この順を実時間の長さで代えると、混んだ機体ではこちらの答えになる)。
  (<- caller Task (Spawn (submit-after-a-pause "k-early" rig.slow rig.lease)))
  (<- (Cancel caller))
  ;; 届くなら届くだけの間(送る前の間・担い手の起こし・task の長さ)を置いてから、coordinator が答えられるまで待って問う。
  (<- (Delay (* rig.slow 3)))
  (<- early (await-observed rig "k-early" settled-or-none "coordinator の答え"))
  (assert (isinstance early DetachedUnknown) early)
  (<- made int (runs-of rig "k-early"))
  (assert (= made 0) made)
  True)

(deftest test-a-caller-cancelled-before-its-submit-arrives-leaves-no-task [rig-name tmp-path request]
  {:params {"rig_name" RIGS}}
  (assert (isinstance rig-name str) rig-name)
  (<- rig Rig (open-named rig-name tmp-path request None))
  (<- ok (run-scenario rig caller-vanishes-before-the-submit-arrives))
  (assert ok))


(defk result-outlives-the-runner [rig]
  {:pre [(: rig Rig)] :post [(: % bool)]}
  (<- (submit-detached-task (slow-add 0.0 4) :needs LOCAL :key "k-kept" :lease-seconds rig.lease :memory-mib 1024))
  (<- outcome (AwaitDetached "k-kept"))
  (assert (= outcome (DetachedSucceeded 104)) outcome)
  ;; 結果の後に担い手が死んでも、結果は保持する(lease が切れる時間を過ぎても)。
  (<- lost int (KillWorker RUNNER))
  (assert (= lost 0))
  (<- (Delay (* rig.lease 1.5)))
  (<- again (AwaitDetached "k-kept"))
  (assert (= again (DetachedSucceeded 104)) again)
  True)

(deftest test-result-is-kept-after-the-runner-dies [rig-name tmp-path request]
  {:params {"rig_name" RIGS}}
  (assert (isinstance rig-name str) rig-name)
  (<- rig Rig (open-named rig-name tmp-path request None))
  (<- ok (run-scenario rig result-outlives-the-runner))
  (assert ok))


(defk runner-dies-mid-run [rig]
  {:pre [(: rig Rig)] :post [(: % bool)]}
  (<- (submit-detached-task (slow-add (* rig.slow 10) 5) :needs LOCAL :key "k-lost" :lease-seconds rig.lease :memory-mib 1024))
  ;; 担い手を殺すのは、担い手が task を起こした後(実時間の長さで代えない — 混んだ機体で起こすのが遅れると lost が 0 で揺れた・#2849)。
  (<- (await-observed rig "k-lost" held-or-none "担い手の task の起こし"))
  (<- lost int (KillWorker RUNNER))
  (assert (= lost 1))
  (<- outcome (AwaitDetached "k-lost"))
  (assert (isinstance outcome DetachedLost) outcome)
  ;; 走らせ直さない(同じ key の送り直しは消えた行を返すだけ)。
  (<- again DetachedSubmitted (submit-detached-task (slow-add 0.0 5) :needs LOCAL :key "k-lost" :lease-seconds rig.lease :memory-mib 1024))
  (assert (not again.created))
  (<- still (AwaitDetached "k-lost"))
  (assert (isinstance still DetachedLost) still)
  True)

(deftest test-runner-death-loses-the-task-without-rerunning [rig-name tmp-path request]
  {:params {"rig_name" RIGS}}
  (assert (isinstance rig-name str) rig-name)
  (<- rig Rig (open-named rig-name tmp-path request None))
  (<- ok (run-scenario rig runner-dies-mid-run))
  (assert ok))


(defk runner-dies-and-the-named-task-runs-again [rig]
  {:pre [(: rig Rig)] :post [(: % bool)]}
  ;; 走らせ直しを名乗った task(2026-11-04): 担い手が死ぬと、同じ key の次の試行が次の担い手で走り、結末は次の試行の値。知らせ先へ試行が変わった
  ;; 行が届く。担い手が起き直して次の試行が走る順は test_detached_runners.hy の筋書き。lease が生死の窓より短くても、消えた担い手へ次の試行を置かない。
  ;; 知らせ先は自分だけの頭 r: — 筋書きの後も task は待ちの行に残り、後で lost で終わった行を、served の rig の盤を分ける
  ;; outbox-tells-a-lost-task の頭 l: の出口へ積まないため。
  (<- (submit-detached-task (slow-add (* rig.slow 10) 5) :needs LOCAL :key "k-rerun" :lease-seconds rig.lease :notify "r:c-a" :rerun True
                            :memory-mib 1024))
  (<- (await-observed rig "k-rerun" held-or-none "担い手の task の起こし"))
  (<- lost int (KillWorker RUNNER))
  (assert (= lost 1))
  (<- told (AwaitDetachedOutbox "r:" (* rig.lease 8) :kinds #(OUTBOX-RERAN)))
  (assert (= (lfor e told.entries #(e.key e.kind)) [#("k-rerun" OUTBOX-RERAN)]) told)
  (<- waiting (AwaitDetached "k-rerun" :timeout-seconds 0.0))
  (assert (and (isinstance waiting DetachedPending) (= waiting.phase "queued")) waiting)
  True)

(deftest test-runner-death-sends-a-named-task-back-to-the-queue [rig-name tmp-path request]
  {:params {"rig_name" RIGS}}
  (assert (isinstance rig-name str) rig-name)
  (<- rig Rig (open-named rig-name tmp-path request None))
  (<- ok (run-scenario rig runner-dies-and-the-named-task-runs-again))
  (assert ok))


(defk cancel-open-and-finished [rig]
  {:pre [(: rig Rig)] :post [(: % bool)]}
  (<- (submit-detached-task (slow-add (* rig.slow 10) 6) :needs LOCAL :key "k-cancel" :lease-seconds rig.lease :memory-mib 1024))
  (<- (Delay (* rig.slow 0.3)))
  (<- cancelled bool (CancelDetached "k-cancel"))
  (assert cancelled)
  (<- outcome (AwaitDetached "k-cancel"))
  (assert (= outcome (DetachedCancelled)) outcome)
  (<- twice bool (CancelDetached "k-cancel"))
  (assert (not twice))
  ;; 終わった後の取り消しは何もしない(結果は保持)。
  (<- (submit-detached-task (slow-add 0.0 7) :needs LOCAL :key "k-done" :lease-seconds rig.lease :memory-mib 1024))
  (<- done (AwaitDetached "k-done"))
  (assert (= done (DetachedSucceeded 107)) done)
  (<- late bool (CancelDetached "k-done"))
  (assert (not late))
  (<- kept (AwaitDetached "k-done"))
  (assert (= kept (DetachedSucceeded 107)) kept)
  (<- unknown bool (CancelDetached "k-never"))
  (assert (not unknown))
  True)

(deftest test-cancel-stops-an-open-task-and-keeps-a-finished-result [rig-name tmp-path request]
  {:params {"rig_name" RIGS}}
  (assert (isinstance rig-name str) rig-name)
  (<- rig Rig (open-named rig-name tmp-path request None))
  (<- ok (run-scenario rig cancel-open-and-finished))
  (assert ok))


(defk program-raises [rig]
  {:pre [(: rig Rig)] :post [(: % bool)]}
  (<- (submit-detached-task (boom) :needs LOCAL :key "k-boom" :lease-seconds rig.lease :memory-mib 1024))
  (<- outcome (AwaitDetached "k-boom"))
  (assert (isinstance outcome DetachedFailed) outcome)
  (assert (= outcome.kind "ValueError"))
  (assert (= outcome.message "業務の失敗 base=100"))
  (assert (isinstance outcome.error ValueError))
  True)

(deftest test-program-exception-is-a-failed-outcome [rig-name tmp-path request]
  {:params {"rig_name" RIGS}}
  (assert (isinstance rig-name str) rig-name)
  (<- rig Rig (open-named rig-name tmp-path request None))
  (<- ok (run-scenario rig program-raises))
  (assert ok))


(defk unknown-and-release [rig]
  {:pre [(: rig Rig)] :post [(: % bool)]}
  (<- nothing (AwaitDetached "k-nope"))
  (assert (= nothing (DetachedUnknown "k-nope")))
  (<- (submit-detached-task (slow-add 0.0 8) :needs LOCAL :key "k-release" :lease-seconds rig.lease :memory-mib 1024))
  (<- done (AwaitDetached "k-release"))
  (assert (= done (DetachedSucceeded 108)))
  (<- released bool (ReleaseDetached "k-release"))
  (assert released)
  (<- gone (AwaitDetached "k-release"))
  (assert (= gone (DetachedUnknown "k-release")))
  (<- again bool (ReleaseDetached "k-release"))
  (assert (not again))
  ;; 解放した key は送り直せる(新しい task)。
  (<- fresh DetachedSubmitted (submit-detached-task (slow-add 0.0 9) :needs LOCAL :key "k-release" :lease-seconds rig.lease :memory-mib 1024))
  (assert fresh.created)
  (<- rerun (AwaitDetached "k-release"))
  (assert (= rerun (DetachedSucceeded 109)))
  ;; まだ終わっていない task は解放できない(先に取り消す)。
  (<- (submit-detached-task (slow-add (* rig.slow 10) 1) :needs LOCAL :key "k-open" :lease-seconds rig.lease :memory-mib 1024))
  (var refused None)
  (try
    (<- (ReleaseDetached "k-open"))
    (except [error DetachedRefused] (:= refused error)))
  (assert (and refused (= refused.status 409)) refused)
  (<- (CancelDetached "k-open"))
  True)

(deftest test-unknown-key-and-release [rig-name tmp-path request]
  {:params {"rig_name" RIGS}}
  (assert (isinstance rig-name str) rig-name)
  (<- rig Rig (open-named rig-name tmp-path request None))
  (<- ok (run-scenario rig unknown-and-release))
  (assert ok))


(defk await-times-out [rig]
  {:pre [(: rig Rig)] :post [(: % bool)]}
  (<- (submit-detached-task (slow-add rig.slow 10) :needs LOCAL :key "k-timeout" :lease-seconds rig.lease :memory-mib 1024))
  (<- pending (AwaitDetached "k-timeout" :timeout-seconds (* rig.slow 0.2)))
  (assert (isinstance pending DetachedPending) pending)
  (<- outcome (AwaitDetached "k-timeout"))
  (assert (= outcome (DetachedSucceeded 110)) outcome)
  True)

(deftest test-await-with-a-timeout-returns-pending [rig-name tmp-path request]
  {:params {"rig_name" RIGS}}
  (assert (isinstance rig-name str) rig-name)
  (<- rig Rig (open-named rig-name tmp-path request None))
  (<- ok (run-scenario rig await-times-out))
  (assert ok))


(defk versions-differ [rig]
  {:pre [(: rig Rig)] :post [(: % bool)]}
  (<- submitted DetachedSubmitted (submit-detached-task (slow-add 0.0 1) :needs LOCAL :key "k-version" :lease-seconds rig.lease :memory-mib 1024))
  (assert submitted.created)
  (<- outcome (AwaitDetached "k-version"))
  (assert (isinstance outcome DetachedVersionMismatch) outcome)
  (assert (in "python" outcome.detail) outcome.detail)
  True)

(deftest test-version-mismatch-is-a-typed-outcome [rig-name tmp-path request]
  {:params {"rig_name" RIGS}}
  (assert (isinstance rig-name str) rig-name)
  (<- rig Rig (open-named rig-name tmp-path request OTHER-VERSIONS))
  (<- ok (run-scenario rig versions-differ))
  (assert ok))


;; --- 終わりの出口(detached_model の頭の註の出口)--------------------------------------------------
;; 知らせ先を名乗った task は、どの道で終わっても(値・例外・取り消し・走らなかった・担い手の死)出口に 1 行だけ積まれ、読みでは消えず、
;; 受領で消え、受領した行は戻らない。知らせ先の無い task と、別の頭の知らせ先の task は、その頭の読みに出ない。

(defk outbox-ends [rig prefix]
  {:pre [(: rig Rig) (: prefix str)] :post [(: % dict)] :tags {:context "doeff-cluster-test" :role "program"}}
  "知らせ先の頭 prefix の出口の行を待たずに読み、key → #(phase notify id) の表にするため(同じ key が 2 行在れば赤 — 1 度だけ)。"
  (<- outbox (AwaitDetachedOutbox prefix 0.0))
  (assert (isinstance outbox DetachedOutbox) outbox)
  (val keys (lfor e outbox.entries e.key))
  (assert (= (len keys) (len (set keys))) keys)
  (dfor e outbox.entries e.key #(e.phase e.notify e.id)))


(defk outbox-tells-each-end-once [rig]
  {:pre [(: rig Rig)] :post [(: % bool)]}
  (<- (submit-detached-task (slow-add 0.0 1) :needs LOCAL :key "k-ob-done" :lease-seconds rig.lease :notify "t:c-a" :memory-mib 1024))
  (<- done (AwaitDetached "k-ob-done"))
  (assert (= done (DetachedSucceeded 101)) done)
  (<- (submit-detached-task (boom) :needs LOCAL :key "k-ob-boom" :lease-seconds rig.lease :notify "t:c-a" :memory-mib 1024))
  (<- boomed (AwaitDetached "k-ob-boom"))
  (assert (isinstance boomed DetachedFailed) boomed)
  (<- (submit-detached-task (slow-add (* rig.slow 10) 1) :needs LOCAL :key "k-ob-cancel" :lease-seconds rig.lease :notify "t:c-a" :memory-mib 1024))
  (<- cancelled bool (CancelDetached "k-ob-cancel"))
  (assert cancelled)
  ;; 置き先の無い能力を要る task は走らずに終わる(place-tasks — task の process は 1 度も起きない)。
  (<- (submit-detached-task (slow-add 0.0 1) :needs (frozenset #{"nobody-provides"}) :key "k-ob-unrun" :lease-seconds rig.lease :notify "t:c-a" :memory-mib 1024))
  (<- unrun (AwaitDetached "k-ob-unrun"))
  (assert (isinstance unrun DetachedUnrunnable) unrun)
  (<- (submit-detached-task (slow-add 0.0 2) :needs LOCAL :key "k-ob-silent" :lease-seconds rig.lease :memory-mib 1024))
  (<- (submit-detached-task (slow-add 0.0 3) :needs LOCAL :key "k-ob-other" :lease-seconds rig.lease :notify "u:c-b" :memory-mib 1024))
  (<- (AwaitDetached "k-ob-silent"))
  (<- (AwaitDetached "k-ob-other"))
  (<- ends dict (outbox-ends rig "t:"))
  (assert (= (sorted ends) ["k-ob-boom" "k-ob-cancel" "k-ob-done" "k-ob-unrun"]) ends)
  (assert (= (get (get ends "k-ob-done") 0) "finished") ends)
  (assert (= (get (get ends "k-ob-boom") 0) "finished") ends)
  (assert (= (get (get ends "k-ob-cancel") 0) "cancelled") ends)
  (assert (in (get (get ends "k-ob-unrun") 0) #("failed" "code-failed")) ends)
  (assert (all (gfor #(phase notify id) (.values ends) (= notify "t:c-a"))) ends)
  ;; 読みは行を外さない。
  (<- again dict (outbox-ends rig "t:"))
  (assert (= again ends) again)
  ;; 終わった task への取り消しは出口に何も足さない(終わりへの移りは 1 度だけ)。
  (<- late bool (CancelDetached "k-ob-done"))
  (assert (not late))
  (for [#(key #(phase notify id)) (.items ends)]
    (<- acked (AckDetachedOutbox id))
    (assert (= acked (DetachedOutboxAcked :id id :acked True)) acked)
    (<- twice (AckDetachedOutbox id))
    (assert (= twice (DetachedOutboxAcked :id id :acked False)) twice))
  (<- after dict (outbox-ends rig "t:"))
  (assert (= after {}) after)
  (<- other dict (outbox-ends rig "u:"))
  (assert (= (sorted other) ["k-ob-other"]) other)
  True)

(deftest test-outbox-tells-each-end-once [rig-name tmp-path request]
  {:params {"rig_name" RIGS}}
  (assert (isinstance rig-name str) rig-name)
  (<- rig Rig (open-named rig-name tmp-path request None))
  (<- ok (run-scenario rig outbox-tells-each-end-once))
  (assert ok))


(defk outbox-tells-a-lost-task [rig]
  {:pre [(: rig Rig)] :post [(: % bool)]}
  ;; 担い手の死(task の process の外で決まる終わり)も出口に積まれる。出口の待ちは、終わりを待たずに掛けても終わった時に起きる。
  (<- (submit-detached-task (slow-add (* rig.slow 10) 5) :needs LOCAL :key "k-ob-lost" :lease-seconds rig.lease :notify "l:c-a" :memory-mib 1024))
  (<- (await-observed rig "k-ob-lost" held-or-none "担い手の task の起こし"))
  (<- empty (AwaitDetachedOutbox "l:" 0.0))
  (assert (= empty (DetachedOutbox :entries #())) empty)
  (<- lost int (KillWorker RUNNER))
  (assert (= lost 1))
  (<- told (AwaitDetachedOutbox "l:" (* rig.lease 8)))
  (assert (isinstance told DetachedOutbox) told)
  (assert (= (lfor e told.entries #(e.key e.phase)) [#("k-ob-lost" "lost")]) told)
  True)

(deftest test-outbox-tells-a-lost-task [rig-name tmp-path request]
  {:params {"rig_name" RIGS}}
  (assert (isinstance rig-name str) rig-name)
  (<- rig Rig (open-named rig-name tmp-path request None))
  (<- ok (run-scenario rig outbox-tells-a-lost-task))
  (assert ok))


(defk same-key-other-work [rig]
  {:pre [(: rig Rig)] :post [(: % bool)]}
  (<- (submit-detached-task (slow-add 0.0 1) :needs LOCAL :key "k-conflict" :name "a" :lease-seconds rig.lease :memory-mib 1024))
  (var refused None)
  (try
    (<- (submit-detached-task (slow-add 0.0 1) :needs LOCAL :key "k-conflict" :name "b" :lease-seconds rig.lease :memory-mib 1024))
    (except [error DetachedRefused] (:= refused error)))
  (assert (and refused (= refused.status 409)) refused)
  (<- outcome (AwaitDetached "k-conflict"))
  (assert (= outcome (DetachedSucceeded 101)))
  True)

(deftest test-same-key-for-other-work-is-refused [rig-name tmp-path request]
  {:params {"rig_name" RIGS}}
  (assert (isinstance rig-name str) rig-name)
  (<- rig Rig (open-named rig-name tmp-path request None))
  (<- ok (run-scenario rig same-key-other-work))
  (assert ok))


(defk same-key-other-needs [rig]
  {:pre [(: rig Rig)] :post [(: % bool)]}
  ;; 同じ key で要る能力(needs)だけが違う送り直しも別の仕事 — 409。
  (<- (submit-detached-task (slow-add (* rig.slow 10) 1) :key "k-needs" :needs LOCAL :lease-seconds rig.lease :memory-mib 1024))
  (var refused None)
  (try
    (<- (submit-detached-task (slow-add 0.0 1) :key "k-needs" :needs (| LOCAL #{"gpu"}) :lease-seconds rig.lease :memory-mib 1024))
    (except [error DetachedRefused] (:= refused error)))
  (assert (and refused (= refused.status 409)) refused)
  (<- (CancelDetached "k-needs"))
  True)

(deftest test-same-key-for-other-needs-is-refused [rig-name tmp-path request]
  {:params {"rig_name" RIGS}}
  (assert (isinstance rig-name str) rig-name)
  (<- rig Rig (open-named rig-name tmp-path request None))
  (<- ok (run-scenario rig same-key-other-needs))
  (assert ok))


(deftest test-submit-detached-task-refuses-empty-or-old-needs
  ;; 失敗ケース(#2564): SubmitDetached は構築関数 submit-detached-task(core)を通してだけ作る。needs が能力の名の空でない frozenset で
  ;; なければ(書き忘れの既定の空・明示の空・旧い Requirement の組の tuple・label の形の名)、送る前に TypeError で断る
  ;; (ADR-DOE-CLUSTER-001 R4b)。断るのは構築関数で、型(intent)は core の判断を読まない。handler を並べないので、断らずに出せば
  ;; UnhandledEffect になり pytest.raises の TypeError に当たらない。
  (with [raised (pytest.raises TypeError)]
    (<- (submit-detached-task (slow-add 0.0 1) "k" :memory-mib 1024)))
  (assert (in "SubmitDetached.needs" (str raised.value)) raised.value)
  (assert (in "空" (str raised.value)) raised.value)
  (with [raised (pytest.raises TypeError)]
    (<- (submit-detached-task (slow-add 0.0 1) "k" :needs (frozenset) :memory-mib 1024)))
  (assert (in "空" (str raised.value)) raised.value)
  ;; 旧い形: Requirement の (label value) の組の tuple。
  (with [raised (pytest.raises TypeError)]
    (<- (submit-detached-task (slow-add 0.0 1) "k" :needs #(#("kind" "k3s")) :memory-mib 1024)))
  (assert (in "frozenset" (str raised.value)) raised.value)
  (with [raised (pytest.raises TypeError)]
    (<- (submit-detached-task (slow-add 0.0 1) "k" :needs (frozenset ["kind=k3s"]) :memory-mib 1024)))
  (assert (in "kind=k3s" (str raised.value)) raised.value))


;; --- coordinator の判断(純粋な関数)と worker の途絶 -------------------------------------------------------------

(import doeff_cluster._coordinator.protocol.durable_kv [full-kv state-from-kv])
(import doeff_cluster._coordinator.protocol.state_json [state-to-json state-from-json])
(import doeff_cluster [load-state])
(import doeff_cluster [WalStore])
(import doeff_cluster [JobSpec])
(import doeff_cluster._worker.core.policy [kept-when-cut-off])
(import doeff_cluster._worker.protocol.declared [task-spec])
(import doeff_cluster [submit-detached-task])
(import doeff_cluster._coordinator.core.cluster_policy [RERUN-LIMIT])
(import doeff_cluster._coordinator.intent.cluster_model [TaskRecord])
(import doeff_cluster._coordinator.core.detached_policy [outbox-noted])
(import doeff_cluster [OUTBOX-ENDED OUTBOX-RERAN])

(setv T (ClusterTiming) V {"python" "3.14.0" "doeff" "1"})

(defk call [state method path now [body None]]
  {:pre [(: state ClusterState) (: method str) (: path str) (: now int) (: body (| (get dict #(str object)) None))] :post [(: % (get tuple #(ClusterState int (get dict #(str object)))))]
   :tags {:context "doeff-cluster-test" :role "entry"}}
  "coordinator の口へ 1 回問うため(本物の判断 responded): 返り値 #(状態 status 本文)。"
  (responded state (! (http-request method path {} body :actor "test")) now T))

(defk beat [state name now [boot "b1"] [statuses None] [boot-at None] [provides None] [stopping False]]
  {:pre [(: state ClusterState) (: name str) (: now int) (: boot str) (: statuses (| (get list (get dict #(str object))) None)) (: boot-at (| int None))
         (: provides (| (get list str) None)) (: stopping bool)]
   :post [(: % (get tuple #(ClusterState int (get dict #(str object)))))] :tags {:context "doeff-cluster-test" :role "entry"}}
  "worker name の heartbeat を 1 回送るため(版 V・能力 provides・世代 boot・起動時刻 boot-at・状態の報告 statuses・止まり始めの名乗り
   stopping): 返り値 #(状態 status 本文)。"
  (<- reply (get tuple #(ClusterState int (get dict #(str object)))) (call state "POST" "/heartbeat" now (| {"name" name "provides" (or provides ["net"]) "measured" (get ROOM-JSONS 10) "versions" V "boot" boot
                                                          "statuses" (or statuses []) "stopping" stopping}
                                                         (if (is boot-at None) {} {"bootAt" boot-at}))))
  reply)

(defk put-detached [state key now [lease 10.0] [retain 100.0] [extra None]]
  {:pre [(: state ClusterState) (: key str) (: now int) (: lease float) (: retain float) (: extra (| (get dict #(str object)) None))]
   :post [(: % (get tuple #(ClusterState int (get dict #(str object)))))]
   :tags {:context "doeff-cluster-test" :role "entry"}}
  "切り離した task を key で 1 回送るため(extra = 本文に足す欄): 返り値 #(状態 status 本文)。"
  ;; 詰めた Program を置き場に(版 V と一緒に)置いてから、本文は置き場のキーだけを運ぶ(service の宣言と同じ運び方)。
  (<- placed (get tuple #(ClusterState str)) (program-placed state V :now now))
  (<- reply (get tuple #(ClusterState int (get dict #(str object)))) (call (get placed 0) "PUT" (+ "/detached/" key) now (| {"program" (get placed 1) "revision" "r" "needs" ["net"]
                                                                        "leaseSeconds" lease "retainSeconds" retain "memoryMiB" 1024}
                                                                       (or extra {}))))
  reply)

(defk phase-of [state key]
  {:pre [(: state ClusterState) (: key str)] :post [(: % str)] :tags {:context "doeff-cluster-test" :role "entry"}}
  "key の切り離した task の phase を呼び手の読みで引くため。"
  ;; 読みの時刻は coordinator が起きてからの猶予(lease-ms)の後(猶予の内の知らない key は warming — detached_policy.detached-read)。
  (<- read (get tuple #(ClusterState int (get dict #(str object)))) (call state "GET" (+ "/detached/" key) (+ state.started-ms T.lease-ms)))
  (val phase (get (get read 2) "phase"))
  (assert (isinstance phase str) read)
  phase)


(deftest test-detached-task-goes-to-the-worker-with-its-boot-and-a-detached-flag
  (val reply-1 (! (beat (ClusterState :machine-compartments ROOMS) "w" 0)))
  (var s (get reply-1 0))
  (val reply-2 (! (put-detached s "job-1" 100)))
  (:= s (get reply-2 0))
  (val status (get reply-2 1))
  (val reply (get reply-2 2))
  (assert (= #(status (get reply "created")) #(200 True)))
  (setv task (.row s.tasks (get reply "task")))
  (assert (= #(task.phase task.worker task.boot) #("assigned" "w" "b1")))
  (val reply-3 (! (beat s "w" 200)))
  (:= s (get reply-3 0))
  (val body (get reply-3 2))
  (setv #(row) (get body "tasks"))
  (assert (get row "detached"))
  ;; worker の側: 途絶で止めない task の宣言になる
  (assert (. (! (task-spec row (Path "/tmp"))) detached)))


(deftest test-caller-reads-do-not-extend-the-lease-but-worker-heartbeats-do
  (val reply-4 (! (beat (ClusterState :machine-compartments ROOMS) "w" 0)))
  (var s (get reply-4 0))
  (val reply-5 (! (put-detached s "job-2" 0 :lease 10.0)))
  (:= s (get reply-5 0))
  (val reply (get reply-5 2))
  (setv id (get reply "task"))
  (val reply-6 (! (beat s "w" 9000)))
  (:= s (get reply-6 0))                     ; 担い手の heartbeat が lease を 19000 まで延ばす
  (val reply-7 (! (call s "GET" "/detached/job-2" 15000)))
  (:= s (get reply-7 0))   ; 呼び手の読みは lease に触らない
  (:= s (! (tick s 18000 T)))
  (assert (= (. (.row s.tasks id) phase) "assigned"))
  (:= s (! (tick s 19001 T)))                            ; 担い手が沈黙した = worker の死
  (assert (= (. (.row s.tasks id) phase) "lost"))
  (assert (in "lease" (. (.row s.tasks id) detail))))


(deftest test-a-detached-task-the-stopping-worker-had-started-is-lost-not-rerun-on-the-next-generation
  ;; 止まり始めた worker は走っている子 process を止め(-15)、止めた子は状態の報告から消える。報告に行が無い task を「その世代で
  ;; 一度も走っていない」と読んで置き直しの待ちへ戻すと、走った task が同じ名の次の世代に置かれ、もう 1 度走る(2026-10-10 17:56 の
  ;; worker の作り直しの後、t1126〜t1129 が 18:19 に次の世代へ置かれ、t1127・t1128 は 2 度目の実行で終わった — 置かれるまでの 23 分は
  ;; 「worker がいま連絡していない」の行のまま、回の宣言の読みを止めた)。その世代が行を一度でも報告した task は、止まりの報告で
  ;; 行が消えたら走らせ直さず lost で終える(走らせ直さない — 切り離した task の約束)。
  (val reply-a (! (beat (ClusterState :machine-compartments ROOMS) "w" 0)))
  (var s (get reply-a 0))
  (val reply-b (! (put-detached s "job-started" 0 :lease 10.0)))
  (:= s (get reply-b 0))
  (setv id (get (get reply-b 2) "task"))
  ;; 担い手の世代 b1 が子 process を起こし、行を報告する(走っている)。
  (val reply-c (! (beat s "w" 1000 :statuses [{"name" (+ "task/" id) "phase" "running" "detail" ""}])))
  (:= s (get reply-c 0))
  (assert (= (. (.row s.tasks id) phase) "assigned"))
  ;; b1 が止まり始め、子を止めた — 報告から行が消える。
  (val reply-d (! (beat s "w" 2000 :stopping True)))
  (:= s (get reply-d 0))
  (setv task (.row s.tasks id))
  (assert (= task.phase "lost") #(task.phase task.detail))
  (assert (in "止まり始め" task.detail) task.detail)
  ;; 同じ名の次の世代 b2 には置かれない(返事の task にも載らない)。
  (val reply-e (! (beat s "w" 3000 :boot "b2")))
  (:= s (get reply-e 0))
  (assert (= (get (get reply-e 2) "tasks") []) (get reply-e 2))
  (assert (= #((. (.row s.tasks id) phase) (. (.row s.tasks id) boot)) #("lost" "b1")) (.row s.tasks id)))


(deftest test-a-task-the-worker-stopped-for-memory-is-lost-with-the-reason-the-worker-told
  ;; 失敗ケース(2026-11-10 の node-h): worker が jobs の層の上限を使いより下げ、kernel が task を SIGKILL で止めても、lost の訳は「子 process
  ;; が結果を書かずに終わった(last=exited)」だけで、誰がなぜ止めたかが出なかった。worker は memory の訳で止めた終わりの状態の行の訳に
  ;; その訳を添え(worker/core/policy の stop-note)、coordinator は lost の訳にそのまま載せる。
  (val reply-a (! (beat (ClusterState :machine-compartments ROOMS) "w" 0)))
  (var s (get reply-a 0))
  (val reply-b (! (put-detached s "job-oom" 0 :lease 10.0)))
  (:= s (get reply-b 0))
  (val id (get (get reply-b 2) "task"))
  (val reply-c (! (beat s "w" 1000 :statuses [{"name" (+ "task/" id) "phase" "running" "detail" ""}])))
  (:= s (get reply-c 0))
  (val told "last=exited — 要りを越えて伸びた task を見張りが止めた(使い 3000 MiB・要り 1024 MiB — 機体の MemAvailable が上に載る系の残す線を 200 MiB 割った)")
  (val reply-d (! (beat s "w" 2000 :statuses [{"name" (+ "task/" id) "phase" "finished" "detail" told}])))
  (:= s (get reply-d 0))
  (val task (.row s.tasks id))
  (assert (= task.phase "lost") #(task.phase task.detail))
  (assert (in "要りを越えて伸びた task を見張りが止めた" task.detail) task.detail))


(deftest test-a-detached-task-the-stopping-worker-never-started-waits-for-the-next-generation
  ;; 対照(#2976 の I-3 の赤 R5 の形のまま): 置いた世代が一度も行を報告しないまま止まり始めた task は、置き直しの待ちへ戻り、
  ;; 同じ名の次の世代に置かれる(まだ走っていないので 2 度走らない)。
  (val reply-a (! (beat (ClusterState :machine-compartments ROOMS) "w" 0)))
  (var s (get reply-a 0))
  (val reply-b (! (put-detached s "job-unstarted" 0 :lease 10.0)))
  (:= s (get reply-b 0))
  (setv id (get (get reply-b 2) "task"))
  (val reply-c (! (beat s "w" 1000 :stopping True)))
  (:= s (get reply-c 0))
  (assert (= (. (.row s.tasks id) phase) "queued") (.row s.tasks id))
  (val reply-d (! (beat s "w" 2000 :boot "b2")))
  (:= s (get reply-d 0))
  (assert (= #((. (.row s.tasks id) phase) (. (.row s.tasks id) boot)) #("assigned" "b2")) (.row s.tasks id)))


(deftest test-a-restarted-worker-process-does-not-rerun-its-detached-tasks-and-they-are-lost-by-the-lease
  ;; 2026-09-27までは新しい世代の heartbeat が来た拍に lost にしていた。旧い世代がまだ動いている(Pod の
  ;; preStop の drain の間)こともあるので、旧い世代の task は旧い世代の heartbeat だけが延ばし、沈黙したら lease 切れで lost。
  (val reply-8 (! (beat (ClusterState :machine-compartments ROOMS) "w" 0)))
  (var s (get reply-8 0))
  (val reply-9 (! (put-detached s "job-3" 0 :lease 10.0)))
  (:= s (get reply-9 0))
  (val reply (get reply-9 2))
  (setv id (get reply "task"))
  ;; 同じ名の worker が別の process の世代で名乗る(結果の報告を持っていても、前の世代の物としては受け取らない・走らせ直さない)
  (val reply-10 (! (beat s "w" 1000 :boot "b2" :statuses [{"name" (+ "task/" id) "phase" "finished" "result" "R"}])))
  (:= s (get reply-10 0))
  (val body (get reply-10 2))
  (assert (= (get body "tasks") []))
  (assert (= (. (.row s.tasks id) phase) "assigned"))
  ;; 新しい世代の heartbeat は旧い世代の task の lease を延ばさない。旧い世代が戻らなければ lease 切れ(10 秒)で lost。
  (val reply-11 (! (beat s "w" 9000 :boot "b2")))
  (:= s (get reply-11 0))
  (:= s (! (tick s 10001 T)))
  (assert (= (. (.row s.tasks id) phase) "lost"))
  (assert (in "lease" (. (.row s.tasks id) detail))))


;; --- 担い手が消えた時の走らせ直し(2026-11-04)------------------------------------------------------
;; 走らせ直しを名乗った task は lost で終わらず、同じ key の次の試行の待ちの行へ戻る。行の id が替わるので、前の試行の process の報告と結果の
;; 届けは受けられず、前の試行の job は worker の返事から外れて止められる。名乗らない task は上の検のとおり lost のまま。

(val RERUN-BODY {"rerun" True "notify" "l:c-a"})


(defk placed-rerun [key]
  {:pre [(: key str)] :post [(: % tuple)] :tags {:context "doeff-cluster-test" :role "entry"}}
  "走らせ直しを名乗った task を worker w の世代 b1 に置いて走らせた状態を作るため: 返り値 #(状態 task の id)。"
  (val joined (! (beat (ClusterState :machine-compartments ROOMS) "w" 0)))
  (val put (! (put-detached (get joined 0) key 0 :lease 10.0 :extra RERUN-BODY)))
  (val id (get (get put 2) "task"))
  (val running (! (beat (get put 0) "w" 1000 :statuses [{"name" (+ "task/" id) "phase" "running" "detail" ""}])))
  (assert (= (. (.row (. (get running 0) tasks) id) phase) "assigned"))
  #((get running 0) id))


(defk row-of-key [state key]
  {:pre [(: state ClusterState) (: key str)] :post [(: % TaskRecord)] :tags {:context "doeff-cluster-test" :role "entry"}}
  "key の task の行(1 本だけ在る事も確かめる — 走らせ直しで同じ key の行を重ねない)。"
  (val rows (lfor t (.rows state.tasks) :if (= t.key key) t))
  (assert (= (len rows) 1) rows)
  (get rows 0))


(deftest test-a-named-task-whose-lease-lapsed-runs-as-the-next-attempt-on-the-next-generation
  (val placed (! (placed-rerun "job-rerun")))
  (val first-id (get placed 1))
  ;; 世代 b1 が沈黙したまま lease が切れる。同じ key の待ちの行へ戻り、id が替わる。
  (val lapsed (! (tick (get placed 0) 12000 T)))
  (val waiting (! (row-of-key lapsed "job-rerun")))
  (assert (= #(waiting.phase waiting.attempt waiting.worker waiting.boot waiting.reported) #("queued" 2 None None False)) waiting)
  (assert (!= waiting.id first-id) waiting)
  (assert (is (.row lapsed.tasks first-id) None) "前の試行の行は残さない")
  ;; 同じ名の次の世代 b2 に置かれ、返事に載り、結末は最後の試行の物になる。
  (val next-beat (! (beat lapsed "w" 13000 :boot "b2")))
  (val next-state (get next-beat 0))
  (val placed-row (! (row-of-key next-state "job-rerun")))
  (assert (= #(placed-row.phase placed-row.boot placed-row.attempt) #("assigned" "b2" 2)) placed-row)
  (val offers (get (get next-beat 2) "tasks"))
  (assert (= (lfor o offers (get o "id")) [waiting.id]) offers)
  (assert (= (lfor o offers #((get o "rerun") (get o "attempt") (get o "notify"))) [#(True 2 "l:c-a")]) offers)
  (val ended (! (beat next-state "w" 14000 :boot "b2" :statuses [{"name" (+ "task/" waiting.id) "phase" "finished" "result" "R2" "detail" ""}])))
  (val done (! (row-of-key (get ended 0) "job-rerun")))
  (assert (= #(done.phase done.result) #("finished" "R2")) done))


(deftest test-the-next-attempt-goes-only-to-a-worker-heard-since-the-rerun
  ;; lease が生死の窓より短い task: lease が切れた刻には、消えた worker をまだ生きていると数える。次の試行をそこへ置いて回数を使わない。連絡が戻れば置く。
  (val joined (! (beat (ClusterState :machine-compartments ROOMS) "w" 0)))
  (val put (! (put-detached (get joined 0) "job-short" 0 :lease 2.0 :extra RERUN-BODY)))
  (val id (get (get put 2) "task"))
  (val running (get (! (beat (get put 0) "w" 1000 :statuses [{"name" (+ "task/" id) "phase" "running" "detail" ""}])) 0))
  (val lapsed (! (tick running 3500 T)))
  (assert (< (- 3500 1000) T.lease-ms) "生死の窓の中で切れる")
  (val row (! (row-of-key lapsed "job-short")))
  (assert (= #(row.phase row.attempt row.worker) #("queued" 2 None)) row)
  (val heard (! (beat lapsed "w" 3600 :boot "b2")))
  (val placed (! (row-of-key (get heard 0) "job-short")))
  (assert (= #(placed.phase placed.attempt placed.boot) #("assigned" 2 "b2")) placed))


(deftest test-the-next-attempt-of-an-env-task-waits-for-a-worker-heard-since-the-rerun
  ;; 実行環境の宣言を持つ task も同じく待つ: 積み直した拍に連絡のある worker が無い(able が空)のを、宣言の道具の欠けと読んで
  ;; env-failed(tool-missing)で終えない(2026-11-13 日次の検証の t49996-r2 が積み直した 0.3 秒後に「宣言の道具 [] を名乗る worker が無い」で終わった)。
  (import tests.env_fixtures [LOCK env-of])
  (import doeff_cluster [RuntimeEnv])
  (import doeff_cluster._shared.core.runtime_env_rules [runtime-env->json])
  (<- env RuntimeEnv (env-of "app-1" "lib-1" LOCK))
  (<- declared (runtime-env->json env))
  (val joined (! (beat (ClusterState :machine-compartments ROOMS) "w" 0)))
  (val put (! (put-detached (get joined 0) "job-env-short" 0 :lease 2.0 :extra (| RERUN-BODY {"runtimeEnv" declared}))))
  (val id (get (get put 2) "task"))
  (val running (get (! (beat (get put 0) "w" 1000 :statuses [{"name" (+ "task/" id) "phase" "running" "detail" ""}])) 0))
  (val lapsed (! (tick running 3500 T)))
  (val row (! (row-of-key lapsed "job-env-short")))
  (assert (< (- 3500 1000) T.lease-ms) "worker は生死の窓の内だが、積み直した後の連絡はまだ無い")
  (assert (= #(row.phase row.attempt row.worker row.failure-kind) #("queued" 2 None "")) row)
  (val heard (! (beat lapsed "w" 3600 :boot "b2")))
  (val placed (! (row-of-key (get heard 0) "job-env-short")))
  ;; この worker は環境の準備済みを名乗っていないので、置かれた次の試行は preparing から始まる。
  (assert (= #(placed.phase placed.attempt placed.worker placed.boot) #("preparing" 2 "w" "b2")) placed)
  (val offers (get (get heard 2) "tasks"))
  (assert (= (lfor o offers (get o "id")) [row.id]) offers))


(deftest test-an-env-task-whose-tools-no-live-worker-names-ends-as-tool-missing
  ;; 上の待ちの対: 能力の合う生きた worker のどれも宣言の道具を名乗らなければ、待っても晴れないので tool-missing で終える。
  (import tests.env_fixtures [LOCK env-of])
  (import doeff_cluster [RuntimeEnv])
  (import doeff_cluster._shared.core.runtime_env_rules [runtime-env->json])
  (<- env RuntimeEnv (env-of "app-1" "lib-1" LOCK))
  (<- declared (runtime-env->json env))
  (val joined (! (beat (ClusterState :machine-compartments ROOMS) "w" 0)))
  (val put (! (put-detached (get joined 0) "job-env-tool" 0 :extra {"runtimeEnv" (| declared {"tools" [{"name" "rg" "version" "14"}]})})))
  (val ticked (! (tick (get put 0) 100 T)))
  (val row (! (row-of-key ticked "job-env-tool")))
  (assert (= #(row.phase row.failure-kind row.retryable) #("env-failed" "tool-missing" False)) row)
  (assert (in "rg=14" row.detail) row.detail))


(deftest test-a-previous-attempt-that-comes-back-from-silence-is-not-offered-and-its-result-is-not-taken
  ;; 沈黙は死ではない(memory が詰まって heartbeat だけが止まった — 2026-10-24 の node-h): 前の試行の子は動き続けている。戻った世代の報告も結果の届けも
  ;; 次の試行を終わらせず、返事から外れた job は worker が止める。同じ worker の同じ世代に次の試行を置いても、返事には新しい id だけが載る。
  (val placed (! (placed-rerun "job-silent")))
  (val first-id (get placed 1))
  (val lapsed (! (tick (get placed 0) 12000 T)))
  (val second-id (. (! (row-of-key lapsed "job-silent")) id))
  ;; 世代 b1 が戻り、前の試行の子を走らせていると報告する。
  (val back (! (beat lapsed "w" 13000 :boot "b1" :statuses [{"name" (+ "task/" first-id) "phase" "running" "detail" ""}])))
  (val back-state (get back 0))
  (assert (= (lfor o (get (get back 2) "tasks") (get o "id")) [second-id]) (get back 2))
  (val row (! (row-of-key back-state "job-silent")))
  (assert (= #(row.id row.phase row.attempt) #(second-id "assigned" 2)) row)
  ;; 前の試行の子が結果を直に届けても受けない(行が無い = 404)。報告の file の路も受けない。
  (val late (! (call back-state "POST" (.format "/tasks/{}/result" first-id) 14000 {"worker" "w" "instance" "i" "result" "OLD" "format" 1})))
  (assert (= (get late 1) 404) late)
  (val reported (! (beat back-state "w" 15000 :boot "b1" :statuses [{"name" (+ "task/" first-id) "phase" "finished" "result" "OLD" "detail" ""}])))
  (val after (! (row-of-key (get reported 0) "job-silent")))
  (assert (= #(after.phase after.result) #("assigned" None)) after)
  ;; 次の試行の結果だけを受ける。
  (val taken (! (call (get reported 0) "POST" (.format "/tasks/{}/result" second-id) 16000 {"worker" "w" "instance" "i" "result" "NEW" "format" 1})))
  (assert (= (get taken 1) 200) taken)
  (val done (! (row-of-key (get taken 0) "job-silent")))
  (assert (= #(done.phase done.result) #("finished" "NEW")) done))


(deftest test-a-named-task-a-stopping-worker-stopped-goes-back-to-the-queue
  ;; 止まり始めた worker が走っていた子を止めた道(名乗らない task は上の検のとおり lost)。
  (val placed (! (placed-rerun "job-stop")))
  (val stopped (! (beat (get placed 0) "w" 2000 :stopping True)))
  (val row (! (row-of-key (get stopped 0) "job-stop")))
  (assert (= #(row.phase row.attempt) #("queued" 2)) row)
  (assert (in "止まり始め" row.detail) row.detail)
  (assert (is (.row (. (get stopped 0) tasks) (get placed 1)) None) "前の試行の行は残さない"))


(deftest test-a-child-without-a-result-is-rerun-only-when-the-worker-is-stopping
  ;; 機体の停止は worker と子へ同時に止めの合図を送る: worker が止める前に、子が結果なしで終わった報告が止まり始めの heartbeat に載る。
  ;; 走らせ直す。止まり始めでない世代の子の消失(memory の見張り・OS)は task 自身が訳かもしれないので lost のまま。
  (val placed (! (placed-rerun "job-killed")))
  (val status [{"name" (+ "task/" (get placed 1)) "phase" "finished" "detail" "exit -15"}])
  (val stopped (! (beat (get placed 0) "w" 2000 :stopping True :statuses status)))
  (val row (! (row-of-key (get stopped 0) "job-killed")))
  (assert (= #(row.phase row.attempt) #("queued" 2)) row)
  (val alive (! (beat (get placed 0) "w" 2000 :statuses status)))
  (val lost (! (row-of-key (get alive 0) "job-killed")))
  (assert (= lost.phase "lost") lost)
  (assert (in "結果を書かずに" lost.detail) lost.detail))


;; --- 見張りが要りの越えで止めた試行の走らせ直し(2026-11-17)---------------------------------------------------
;; 要りは同じ形の近い回の山から見込む数なので、要りを越えて見張りに止められる回は必ず出る(設計の内の止め)。走らせ直しと場所の譲りを名乗る
;; task は、場所を譲らせた時と同じく次の試行へ戻り、止められた試行の山で次の要りを数える。以前は lost で、日次の回が止め 1 回でその夜の結末を
;; 失った(2026-11-14・11-16)。

(val PREEMPTIBLE-BODY (| RERUN-BODY {"preemptible" True}))
(val OVER-NEED-DETAIL "last=exited — 要りを越えて伸びた task を見張りが止めた(使い 3000 MiB・要り 1024 MiB — 機体の MemAvailable が上に載る系の残す線を 200 MiB 割った)")


(defk over-need-stopped [state id now [mib 3000]]
  {:pre [(: state ClusterState) (: id str) (: now int) (: mib int)] :post [(: % ClusterState)] :tags {:context "doeff-cluster-test" :role "entry"}}
  "worker w の世代 b1 が、task id の子を見張りが要りの越え(止めた時の使い mib)で止めた終わりを報告した後の状態を求めるため。"
  (get (! (beat state "w" now :statuses [{"name" (+ "task/" id) "phase" "finished" "detail" OVER-NEED-DETAIL "overNeedStopMiB" mib}])) 0))


(defk placed-with [key body [now 0] [shape None]]
  {:pre [(: key str) (: body dict) (: now int) (: shape (| str None))] :post [(: % tuple)] :tags {:context "doeff-cluster-test" :role "entry"}}
  "本文 body を足した task を worker w の世代 b1 に置いて走らせた状態を作るため(shape = 仕事の形): 返り値 #(状態 task の id)。"
  (val joined (! (beat (ClusterState :machine-compartments ROOMS) "w" now)))
  (val put (! (put-detached (get joined 0) key now :lease 10.0 :extra (| body (if shape {"shape" shape} {})))))
  (val id (get (get put 2) "task"))
  (val running (! (beat (get put 0) "w" (+ now 1000) :statuses [{"name" (+ "task/" id) "phase" "running" "detail" ""}])))
  #((get running 0) id))


(deftest test-a-preemptible-task-the-watch-stopped-over-its-need-goes-back-to-the-queue-with-the-stopped-peak
  (val placed (! (placed-with "job-over" PREEMPTIBLE-BODY)))
  (val first-id (get placed 1))
  (val stopped (! (over-need-stopped (get placed 0) first-id 2000)))
  (val row (! (row-of-key stopped "job-over")))
  ;; 次の試行の待ちの行へ戻り(id が替わる)、止めは走らせ直しの上限に数え、止められた試行の山を持ち越す。
  ;; 次の試行は同じ heartbeat の置きで置かれうる(連絡のあった worker — heard-since-rerun)。
  (assert (= #(row.attempt row.losses row.peak-mib) #(2 1 3000)) row)
  (assert (in row.phase #{"queued" "assigned"}) row)
  (assert (= row.id (.format "{}-r2" first-id)) row)
  (assert (is (.row stopped.tasks first-id) None) "前の試行の行は残さない")
  (assert (in "要りの越えで止めた" row.detail) row.detail)
  (assert (in "1/3 回" row.detail) row.detail)
  ;; 連絡のある worker へ次の試行が置かれ、返事に新しい id が載る。
  (val heard (! (beat stopped "w" 3000)))
  (val placed-row (! (row-of-key (get heard 0) "job-over")))
  (assert (= #(placed-row.phase placed-row.attempt placed-row.id) #("assigned" 2 row.id)) placed-row)
  (assert (= (lfor o (get (get heard 2) "tasks") (get o "id")) [row.id]) (get heard 2)))


(deftest test-the-next-attempt-after-an-over-need-stop-claims-the-stopped-peak-times-the-shape-margin
  ;; 同じ形に終わりまで走った回(山 1000 MiB)が在る形の task が、要り越えで 3000 MiB の時に止められた。次の試行の申告は
  ;; ⌈止められた山 × 形の余裕⌉ + PEAK-STEP-MIB(measured_room.learned-need)— 同じ要りで止めと置き直しを繰り返さない。
  (import math [ceil])
  (import doeff_cluster._coordinator.core.measured_room [SHAPE-PEAK-MARGIN PEAK-STEP-MIB])
  (val shape "daily-run")
  ;; 1 本目: 同じ形で終わりまで走り、worker が山 1000 MiB を名乗った。
  (val first (! (placed-with "job-shape-1" {} :shape shape)))
  (val first-id (get first 1))
  (val ended (get (! (call (get first 0) "POST" "/heartbeat" 2000
                           {"name" "w" "provides" ["net"] "versions" V "boot" "b1"
                            "measured" (| (get ROOM-JSONS 10) {"taskPeakMiB" {first-id 1000}})
                            "statuses" [{"name" (+ "task/" first-id) "phase" "finished" "result" "R" "detail" ""}]})) 0))
  (val done (.row ended.tasks first-id))
  (assert (= #(done.phase done.peak-mib) #("finished" 1000)) done)
  ;; 2 本目: 走らせ直しと場所の譲りを名乗り、要りを越えて止められた。
  (val put (! (put-detached ended "job-shape-2" 3000 :lease 10.0 :extra (| PREEMPTIBLE-BODY {"shape" shape}))))
  (val second-id (get (get put 2) "task"))
  (val running (get (! (beat (get put 0) "w" 4000 :statuses [{"name" (+ "task/" second-id) "phase" "running" "detail" ""}])) 0))
  (val stopped (! (over-need-stopped running second-id 5000 :mib 3000)))
  (val waiting (! (row-of-key stopped "job-shape-2")))
  ;; 次の試行は同じ heartbeat の置きで置かれうる(連絡のあった worker — heard-since-rerun)。
  (assert (= #(waiting.attempt waiting.peak-mib) #(2 3000)) waiting)
  (assert (in waiting.phase #{"queued" "assigned"}) waiting)
  (import doeff_cluster._coordinator.core.task_claims [claims-noted])
  (val heard (get (! (beat stopped "w" 6000)) 0))
  (val next-row (! (row-of-key heard "job-shape-2")))
  (assert (= next-row.phase "assigned") next-row)
  ;; 申告は 1 歩の前後の差で書く(本番の coordinator-step が保存の直前に呼ぶ 1 点 — 走っていた 1 本目の試行の前から数える)。
  (val noted (! (claims-noted running heard)))
  (val claim (.row noted.claims next-row.id))
  (assert (= claim.memory-mib (+ (ceil (* 3000 SHAPE-PEAK-MARGIN)) PEAK-STEP-MIB)) claim))


(deftest test-over-need-stops-count-toward-the-rerun-limit-and-end-lost-past-it
  ;; 同じ task が止められ続けたら、上限 RERUN-LIMIT 回の走らせ直しの後は今どおり lost(訳に上限を書く)。
  (var state (get (! (placed-with "job-greedy" PREEMPTIBLE-BODY)) 0))
  (var now 2000)
  (for [attempt (range 1 (+ RERUN-LIMIT 1))]
    (val row (! (row-of-key state "job-greedy")))
    (:= state (! (over-need-stopped state row.id now)))
    (val after (! (row-of-key state "job-greedy")))
    (assert (= #(after.attempt after.losses) #((+ attempt 1) attempt)) after)
    (assert (in after.phase #{"queued" "assigned"}) after)
    (:= now (+ now 1000))
    (:= state (! (running-on state "job-greedy" "b1" now)))
    (:= now (+ now 1000)))
  (val last (! (row-of-key state "job-greedy")))
  (:= state (! (over-need-stopped state last.id now)))
  (val ended (! (row-of-key state "job-greedy")))
  (assert (= ended.phase "lost") ended)
  (assert (in "上限" ended.detail) ended.detail)
  (assert (in "要りの越えで止めた" ended.detail) ended.detail))


(deftest test-a-task-without-the-rerun-and-preemptible-names-stopped-over-its-need-is-still-lost
  ;; 対照: 走らせ直しを名乗らない task と、走らせ直しだけを名乗り場所の譲りを名乗らない task は、要りの越えの止めの後も今どおり lost。
  (for [#(key body) #(#("job-plain" {}) #("job-rerun-only" RERUN-BODY))]
    (val placed (! (placed-with key body)))
    (val stopped (! (over-need-stopped (get placed 0) (get placed 1) 2000)))
    (val row (! (row-of-key stopped key)))
    (assert (= #(row.phase row.attempt row.id) #("lost" 1 (get placed 1))) row)
    (assert (in "結果を書かずに" row.detail) row.detail)
    (assert (in "要りを越えて伸びた task を見張りが止めた" row.detail) row.detail)))


(deftest test-a-task-that-keeps-losing-its-worker-ends-lost-at-the-rerun-limit
  ;; task 自身が担い手を落としている時に機体を落とし続けない: 上限の回数の後は lost で、訳を書く。
  (var state (get (! (placed-rerun "job-poison")) 0))
  (var now 1000)
  (for [attempt (range 1 (+ RERUN-LIMIT 1))]
    (:= now (+ now 11000))
    (:= state (! (tick state now T)))
    (assert (= (. (! (row-of-key state "job-poison")) attempt) (+ attempt 1)) state.tasks)
    (:= now (+ now 100))
    (:= state (get (! (beat state "w" now :boot (.format "b{}" (+ attempt 1)))) 0)))
  (:= now (+ now 11000))
  (:= state (! (tick state now T)))
  (val ended (! (row-of-key state "job-poison")))
  (assert (= ended.phase "lost") ended)
  (assert (in "上限" ended.detail) ended.detail))


;; --- 予定した退きは走らせ直しの上限に数えない(2026-11-05)---------------------------------------------
;; 版の入れ替え・Pod の作り直し・drain は worker の側の操作で、task の訳ではない。1 日に何度入れ替えても、走らせ直しを名乗った task が上限を
;; 使い切って lost にならない。数えるのは退きの外で担い手が消えた試行(drain の掛かっていない世代の lease 切れ = 沈黙)だけ。

(defk running-on [state key boot now]
  {:pre [(: state ClusterState) (: key str) (: boot str) (: now int)] :post [(: % ClusterState)] :tags {:context "doeff-cluster-test" :role "entry"}}
  "key の待っている試行を worker w の世代 boot に置き、子 process を起こした報告まで進めた状態を作るため。"
  (val placed (get (! (beat state "w" now :boot boot)) 0))
  (val row (! (row-of-key placed key)))
  (assert (= #(row.phase row.boot) #("assigned" boot)) row)
  (get (! (beat placed "w" (+ now 100) :boot boot :statuses [{"name" (+ "task/" row.id) "phase" "running" "detail" ""}])) 0))


(deftest test-attempts-a-stopping-generation-stopped-do-not-count-toward-the-rerun-limit
  ;; 止まり始めた世代が子を止めた道を上限より多く繰り返しても、待ちの行に戻り続け、数えた消失は 0 のまま。
  (var state (get (! (placed-rerun "job-rolled")) 0))
  (var now 1000)
  (for [n (range 1 (+ RERUN-LIMIT 3))]
    (val boot (.format "b{}" n))
    (:= now (+ now 1000))
    (:= state (get (! (beat state "w" now :boot boot :stopping True)) 0))
    (val row (! (row-of-key state "job-rolled")))
    (assert (= #(row.phase row.attempt row.losses) #("queued" (+ n 1) 0)) row)
    ;; 次の試行の detail は、退いた世代と上限に数えなかった事を名指す(「上限に近い」と見分ける)。
    (assert (in (.format "世代 {} が止まり始め" boot) row.detail) row.detail)
    (assert (in "上限に数えない" row.detail) row.detail)
    (:= now (+ now 1000))
    (:= state (! (running-on state "job-rolled" (.format "b{}" (+ n 1)) now))))
  (assert (= (. (! (row-of-key state "job-rolled")) phase) "assigned")))


(deftest test-a-child-without-a-result-on-a-stopping-generation-does-not-count
  ;; 止まり始めの heartbeat に載った、結果なしで終わった子の報告も予定した退き。
  (val placed (! (placed-rerun "job-killed-planned")))
  (val status [{"name" (+ "task/" (get placed 1)) "phase" "finished" "detail" "exit -15"}])
  (val row (! (row-of-key (get (! (beat (get placed 0) "w" 2000 :stopping True :statuses status)) 0) "job-killed-planned")))
  (assert (= #(row.phase row.attempt row.losses) #("queued" 2 0)) row)
  (assert (in "世代 b1 が止まり始め" row.detail) row.detail))


(deftest test-a-lease-that-lapses-while-the-generation-is-drained-does-not-count
  ;; preStop が今の世代 b1 に drain を頼み、Pod が消えて lease が切れる(次の世代はまだ名乗っていない)。drain の頼み手を名指す。
  (val placed (! (placed-rerun "job-drained")))
  (val drained (get (! (call (get placed 0) "POST" "/workers/w/drain" 1500 {"boot" "b1"})) 0))
  (val lapsed (! (tick drained 12000 T)))
  (val row (! (row-of-key lapsed "job-drained")))
  (assert (= #(row.phase row.attempt row.losses) #("queued" 2 0)) row)
  (assert (in "drain(頼み手 test)" row.detail) row.detail)
  (assert (in "上限に数えない" row.detail) row.detail))


(deftest test-a-lease-that-lapses-after-the-drained-generation-was-replaced-does-not-count
  ;; 本番の形: 世代 b1 に drain → Pod が作り直され、次の世代 b2 の heartbeat が drain を解く → その後に b1 の lease が切れる。drain の行は
  ;; もう無いが、解けた拍に付いた退きの印で上限に数えない。
  (val placed (! (placed-rerun "job-replaced")))
  (val drained (get (! (call (get placed 0) "POST" "/workers/w/drain" 1500 {"boot" "b1"})) 0))
  (val replaced (get (! (beat drained "w" 3000 :boot "b2")) 0))
  (assert (is (.row replaced.drains "w") None) "次の世代の heartbeat が drain を解く")
  (assert (in "世代 b1 に drain" (. (! (row-of-key replaced "job-replaced")) retiring)))
  (val row (! (row-of-key (! (tick replaced 12000 T)) "job-replaced")))
  (assert (= #(row.phase row.attempt row.losses row.retiring) #("queued" 2 0 "")) row)
  (assert (in "世代 b2 に替わった" row.detail) row.detail)
  ;; 退いた世代の Pod の preStop が、次の世代が名乗った後に drain を頼んだ形も同じ。
  (val placed-late (! (placed-rerun "job-late-prestop")))
  (val next-gen (get (! (beat (get placed-late 0) "w" 1500 :boot "b2")) 0))
  (val prestop (get (! (call next-gen "POST" "/workers/w/drain" 2000 {"boot" "b1"})) 0))
  (val late (! (row-of-key (! (tick prestop 12000 T)) "job-late-prestop")))
  (assert (= #(late.phase late.losses) #("queued" 0)) late)
  (assert (in "退いた世代 b1 が drain を頼んだ" late.detail) late.detail))


(deftest test-a-lease-that-lapses-without-a-drain-still-counts
  ;; 反例: 沈黙は死ではない。drain の掛かっていない世代の lease 切れ(memory が詰まって heartbeat が止まった形)は今までどおり数える。
  ;; drain を頼んで取り下げた後の lease 切れも数える(退きの印は drain が掛かっている間か、掛かったまま世代が退いた時だけ)。
  (val placed (! (placed-rerun "job-quiet-lapse")))
  (val row (! (row-of-key (! (tick (get placed 0) 12000 T)) "job-quiet-lapse")))
  (assert (= #(row.phase row.attempt row.losses) #("queued" 2 1)) row)
  (assert (in (.format "上限に数えた消失 1/{} 回" RERUN-LIMIT) row.detail) row.detail)
  (assert (not-in "上限に数えない" row.detail) row.detail)
  (val again (! (placed-rerun "job-cancelled-drain")))
  (val drained (get (! (call (get again 0) "POST" "/workers/w/drain" 1500 {"boot" "b1"})) 0))
  (val cancelled (get (! (call drained "DELETE" "/workers/w/drain" 2000)) 0))
  (val counted (! (row-of-key (! (tick cancelled 12000 T)) "job-cancelled-drain")))
  (assert (= #(counted.phase counted.losses) #("queued" 1)) counted))


(deftest test-planned-retirements-leave-the-whole-rerun-limit-for-real-losses
  ;; 入れ替えに当たった後も、上限は退きの外の消失だけで使い切る: 退き 2 回の後、沈黙の lease 切れ RERUN-LIMIT 回までは走らせ直し、その次で lost。
  (var state (get (! (placed-rerun "job-mixed")) 0))
  (var now 1000)
  (for [n (range 1 3)]
    (:= now (+ now 1000))
    (:= state (get (! (beat state "w" now :boot (.format "b{}" n) :stopping True)) 0))
    (:= now (+ now 1000))
    (:= state (! (running-on state "job-mixed" (.format "b{}" (+ n 1)) now))))
  (var boot 3)
  (for [loss (range 1 (+ RERUN-LIMIT 1))]
    (:= now (+ now 11000))
    (:= state (! (tick state now T)))
    (assert (= (. (! (row-of-key state "job-mixed")) losses) loss) (.rows state.tasks))
    (:= boot (+ boot 1))
    (:= now (+ now 100))
    (:= state (! (running-on state "job-mixed" (.format "b{}" boot) now))))
  (:= now (+ now 11000))
  (val ended (! (row-of-key (! (tick state now T)) "job-mixed")))
  (assert (= ended.phase "lost") ended)
  (assert (in "上限" ended.detail) ended.detail))


(deftest test-the-counted-losses-survive-the-saved-state-and-old-rows-count-every-attempt
  ;; 数えた消失と退きの印は状態の保存を越える。欄の無い旧い行は前の試行を全部数えた(losses = attempt − 1)と読む。
  (val placed (! (placed-rerun "job-saved")))
  (val lapsed (! (tick (get placed 0) 12000 T)))
  (val back (! (state-from-json (json.loads (json.dumps (! (state-to-json lapsed)))) 13000)))
  (assert (= (. (! (row-of-key back "job-saved")) losses) 1))
  (val saved (! (state-to-json lapsed)))
  (for [saved-row (get saved "tasks")]
    (.pop saved-row "losses"))
  (val old (! (state-from-json (json.loads (json.dumps saved)) 13000)))
  (val row (! (row-of-key old "job-saved")))
  (assert (= #(row.attempt row.losses) #(2 1)) row))


(deftest test-a-rerun-tells-the-outbox-once-and-is-not-told-as-an-end
  ;; 出口: 試行が変わった歩で行 reran を 1 つ。lost の終わりの行は積まない。種類を名乗らない読み手には出ない。最後の結末は終わりの行で 1 つ。
  (val placed (! (placed-rerun "job-told")))
  (val before (get placed 0))
  (val lapsed (! (tick before 12000 T)))
  (val noted (outbox-noted before lapsed 12000))
  (val rows (lfor e (.rows noted.outbox) #(e.key e.kind e.phase)))
  (assert (= rows [#("job-told" OUTBOX-RERAN "queued")]) rows)
  (val row (get (.rows noted.outbox) 0))
  (assert (in "試行 2" row.detail) row)
  (val second-id (. (! (row-of-key lapsed "job-told")) id))
  (val placed-next (get (! (beat noted "w" 13000 :boot "b2")) 0))
  (val finished (get (! (call placed-next "POST" (.format "/tasks/{}/result" second-id) 14000 {"worker" "w" "instance" "i" "result" "R" "format" 1})) 0))
  (val told (outbox-noted placed-next finished 14000))
  (assert (= (sorted (lfor e (.rows told.outbox) e.kind)) (sorted [OUTBOX-ENDED OUTBOX-RERAN])) (.rows told.outbox))
  ;; 知らせ先の無い task は積まない(走らせ直しは同じ)。
  (val joined (! (beat (ClusterState :machine-compartments ROOMS) "w" 0)))
  (val silent-put (! (put-detached (get joined 0) "job-quiet" 0 :extra {"rerun" True})))
  (val silent-run (get (! (beat (get silent-put 0) "w" 1000)) 0))
  (val silent-lapsed (! (tick silent-run 12000 T)))
  (assert (= (. (! (row-of-key silent-lapsed "job-quiet")) attempt) 2))
  (assert (= (.rows (. (outbox-noted silent-run silent-lapsed 12000) outbox)) #())))


(deftest test-a-task-that-does-not-name-rerun-stays-lost-and-the-field-survives-the-saved-state
  ;; 対照: 名乗らない task は lease 切れで lost(同じ id・試行 1)。名乗りと試行は状態の保存を越える・欄の形の誤りは断る。
  (val joined (! (beat (ClusterState :machine-compartments ROOMS) "w" 0)))
  (val put (! (put-detached (get joined 0) "job-plain" 0)))
  (val id (get (get put 2) "task"))
  (val run-state (get (! (beat (get put 0) "w" 1000)) 0))
  (val lapsed (! (tick run-state 12000 T)))
  (val plain (.row lapsed.tasks id))
  (assert (= #(plain.phase plain.attempt plain.rerun) #("lost" 1 False)) plain)
  (val refused (! (put-detached (get joined 0) "job-bad" 0 :extra {"rerun" "yes"})))
  (assert (= (get refused 1) 400) refused)
  (val kept (! (placed-rerun "job-kept")))
  (val rerun-state (! (tick (get kept 0) 12000 T)))
  (val back (! (state-from-json (json.loads (json.dumps (! (state-to-json rerun-state)))) 13000)))
  (val row (! (row-of-key back "job-kept")))
  (assert (= #(row.rerun row.attempt row.phase) #(True 2 "queued")) row))


(deftest test-a-coordinator-that-lost-its-state-adopts-the-attempt-and-the-promise
  ;; 状態を失った coordinator は、走っている試行の写しから同じ約束(走らせ直しの名乗り・試行の番号・知らせ先)で引き取る。
  (val placed (! (placed-rerun "job-adopt")))
  (val lapsed (! (tick (get placed 0) 12000 T)))
  (val second (! (beat lapsed "w" 13000 :boot "b2")))
  (val offer (get (get (get second 2) "tasks") 0))
  (val fresh (get (! (beat (ClusterState :machine-compartments ROOMS) "w" 20000 :boot "b2"
                           :statuses [{"name" (+ "task/" (get offer "id")) "phase" "running" "detail" "" "task" offer}])) 0))
  (val row (! (row-of-key fresh "job-adopt")))
  (assert (= #(row.rerun row.attempt row.notify row.phase) #(True 2 "l:c-a" "assigned")) row))


;; --- 同じ名の 2 つの世代(2026-09-27 04:44 JST の実測) ------------------------------------
;; worker の Pod を消すと、旧 Pod は preStop の drain(約 40 秒)の間も worker の process を動かし、新 Pod の worker は同じ名で名乗る。
;; 2 つの process が交互に heartbeat を送る。coordinator は初めて見た世代を新しい世代とし、退いた世代の heartbeat を断る。

(defk alternate [start name begin boots [statuses None]]
  {:pre [(: start ClusterState) (: name str) (: begin int) (: boots (get list str)) (: statuses (| (get dict #(str (get list (get dict #(str object))))) None))]
   :post [(: % (get tuple #(ClusterState int (get dict #(str (get dict #(str object)))))))]
   :tags {:context "doeff-cluster-test" :role "entry"}}
  "boots の順に 50 ms おきに heartbeat を送る。返り値 #(状態 最後の時刻 世代 → 最後の返事)。"
  (var s start)
  (var now begin)
  (val replies {})
  (for [boot boots]
    (:= now (+ now 50))
    (<- got (get tuple #(ClusterState int (get dict #(str object)))) (beat s name now :boot boot :statuses (.get (or statuses {}) boot [])))
    (:= s (get got 0))
    (setv (get replies boot) (get got 2)))
  #(s now replies))


(deftest test-an-old-generation-heartbeat-does-not-lose-a-task-placed-on-the-new-generation
  (val reply-12 (! (beat (ClusterState :machine-compartments ROOMS) "w" 0 :boot "old")))
  (var s (get reply-12 0))
  ;; 新 Pod の worker が 11 秒後に同じ名で名乗る。以後の task は新しい世代に置く。
  (val reply-13 (! (beat s "w" 11000 :boot "new")))
  (:= s (get reply-13 0))
  (val reply-14 (! (put-detached s "job-25" 11010)))
  (:= s (get reply-14 0))
  (val reply (get reply-14 2))
  (setv id (get reply "task"))
  (assert (= (. (.row s.tasks id) boot) "new"))
  ;; 旧 Pod の drain の間、2 つの世代が交互に heartbeat を送る(実測は 2 秒ごと・ここは 50 ms ごと)。
  (val reply-15 (! (alternate s "w" 11010 ["old" "new" "old" "new" "old"])))
  (:= s (get reply-15 0))
  (val now (get reply-15 1))
  (val replies (get reply-15 2))
  (setv task (.row s.tasks id))
  (assert (= #(task.phase task.boot) #("assigned" "new")) task.detail)
  ;; 新しい世代の返事にだけ載る(旧い世代は走らせない)。coordinator の見る世代は新しい世代のまま。
  (assert (= (lfor t (get replies "new" "tasks") (get t "id")) [id]))
  (assert (= (get replies "old" "tasks") []))
  (assert (get replies "old" "superseded"))
  (assert (= (. (.row s.workers "w") boot) "new"))
  ;; 旧い世代の heartbeat は新しい世代の task の lease を延ばさず、新しい世代の heartbeat が延ばす。
  (val reply-16 (! (beat s "w" (+ now 50) :boot "new")))
  (:= s (get reply-16 0))
  (assert (= (. (.row s.tasks id) lease-until-ms) (+ now 50 (. (.row s.tasks id) lease-ms)))))


(deftest test-a-task-on-the-old-generation-keeps-its-lease-and-result-while-the-old-generation-lives
  (val reply-17 (! (beat (ClusterState :machine-compartments ROOMS) "w" 0 :boot "old")))
  (var s (get reply-17 0))
  (val reply-18 (! (put-detached s "job-24" 0 :lease 10.0)))
  (:= s (get reply-18 0))
  (var reply (get reply-18 2))
  (setv done (get reply "task"))
  (val reply-19 (! (put-detached s "job-23" 0 :lease 10.0)))
  (:= s (get reply-19 0))
  (:= reply (get reply-19 2))
  (setv silent (get reply "task"))
  (val reply-20 (! (beat s "w" 6000 :boot "new")))
  (:= s (get reply-20 0))
  ;; 新しい世代が来ても、旧い世代に置いた task は lost にしない(旧い世代は drain の間まだ走らせている)。
  (assert (= (. (.row s.tasks done) phase) "assigned"))
  ;; 旧い世代の heartbeat は自分の世代の task の lease を延ばし、その task だけを返事に載せる。
  (val reply-21 (! (beat s "w" 9000 :boot "old")))
  (:= s (get reply-21 0))
  (val body (get reply-21 2))
  (assert (= (sorted (lfor t (get body "tasks") (get t "id"))) (sorted [done silent])))
  ;; 旧い世代の終わりの報告は受ける(結果を捨てない)。
  (val reply-22 (! (beat s "w" 12000 :boot "old"
                       :statuses [{"name" (+ "task/" done) "phase" "finished" "result" "R" "detail" ""}])))
  (:= s (get reply-22 0))
  (assert (= #((. (.row s.tasks done) phase) (. (.row s.tasks done) result)) #("finished" "R")))
  ;; 旧い世代が消えた(heartbeat が止まった)= lease 切れで lost。新しい世代の heartbeat は延ばさない。
  (val reply-23 (! (beat s "w" 20000 :boot "new")))
  (:= s (get reply-23 0))
  (:= s (! (tick s 22001 T)))
  (assert (= (. (.row s.tasks silent) phase) "lost"))
  (assert (in "lease" (. (.row s.tasks silent) detail)))
  ;; 新しい世代の生存はそのまま(旧い世代の沈黙は worker の沈黙ではない)。
  (assert (= (. (.row s.workers "w") boot) "new")))


(deftest test-the-old-generation-heartbeat-writes-the-peak-of-the-task-it-runs-across-the-generation-change
  ;; 失敗ケース: 旧い世代で始まった切り離した task が、新しい世代の名乗りの後に山 3,192 MiB まで伸びて終わったが、退いた世代の
  ;; heartbeat(absorb-superseded-heartbeat)が測りの taskPeakMiB を捨て、行の山は 315 MiB のまま残った。
  (val joined (! (beat (ClusterState :machine-compartments ROOMS) "w" 0 :boot "old")))
  (val put (! (put-detached (get joined 0) "job-across" 0 :lease 10.0)))
  (val id (get (get put 2) "task"))
  (val early (get (! (call (get put 0) "POST" "/heartbeat" 1000
                           {"name" "w" "provides" ["net"] "versions" V "boot" "old"
                            "measured" (| (get ROOM-JSONS 10) {"taskPeakMiB" {id 315}})
                            "statuses" [{"name" (+ "task/" id) "phase" "running" "detail" ""}]})) 0))
  (assert (= (. (.row early.tasks id) peak-mib) 315) (.row early.tasks id))
  ;; 新しい世代が名乗り、その世代に別の task を置く。
  (val renewed (get (! (beat early "w" 6000 :boot "new")) 0))
  (val put-new (! (put-detached renewed "job-new" 6000 :lease 10.0)))
  (val new-id (get (get put-new 2) "task"))
  (val placed-new (get (! (beat (get put-new 0) "w" 6500 :boot "new" :statuses [{"name" (+ "task/" new-id) "phase" "running" "detail" ""}])) 0))
  (assert (= (. (.row placed-new.workers "w") boot) "new"))
  ;; 退いた世代の heartbeat: 走っている task の山が伸びた(3,192 MiB)。今の世代の task の id を名乗っても、その行は書かない。
  (val grown (get (! (call placed-new "POST" "/heartbeat" 7000
                           {"name" "w" "provides" ["net"] "versions" V "boot" "old"
                            "measured" (| (get ROOM-JSONS 10) {"taskPeakMiB" {id 3192 new-id 9999}})
                            "statuses" [{"name" (+ "task/" id) "phase" "running" "detail" ""}]})) 0))
  (assert (= (. (.row grown.tasks id) peak-mib) 3192) (.row grown.tasks id))
  (assert (!= (. (.row grown.tasks new-id) peak-mib) 9999) (.row grown.tasks new-id))
  (assert (= (. (.row grown.workers "w") boot) "new"))
  ;; 退いた世代の終わりの報告と、終わった task の最後の山(刻みより小さい伸びでも終わりの山は書く — worker の log の山と同じ値)。
  (val ended (get (! (call grown "POST" "/heartbeat" 8000
                           {"name" "w" "provides" ["net"] "versions" V "boot" "old"
                            "measured" (| (get ROOM-JSONS 10) {"taskPeakMiB" {id 3200}})
                            "statuses" [{"name" (+ "task/" id) "phase" "finished" "result" "R" "detail" ""}]})) 0))
  (val done (.row ended.tasks id))
  (assert (= #(done.phase done.boot done.peak-mib) #("finished" "old" 3200)) done))


(deftest test-the-generation-order-survives-a-coordinator-restart
  (val reply-24 (! (beat (ClusterState :machine-compartments ROOMS) "w" 0 :boot "old")))
  (var s (get reply-24 0))
  (val reply-25 (! (beat s "w" 1000 :boot "new")))
  (:= s (get reply-25 0))
  (var again (! (state-from-kv (! (full-kv s)) 2000)))
  (assert (= #((. (.row again.workers "w") boot) (. (.row again.workers "w") retired)) #("new" #("old"))))
  ;; 読み直した後も、旧い世代の heartbeat は新しい世代を押しのけない。
  (val reply-26 (! (beat again "w" 2100 :boot "old")))
  (:= again (get reply-26 0))
  (val body (get reply-26 2))
  (assert (get body "superseded"))
  (assert (= (. (.row again.workers "w") boot) "new")))


;; --- 起動時刻で決める世代の新旧(2026-09-27 — #757)------------------------------------------------
;; 初めて見た順だけでは、置き場を失った coordinator に新しい世代が先に届くと、後から来た古い世代が今の世代になり、古い世代が
;; 止んだ後も新しい世代の heartbeat を断り続けて名が沈黙した。worker は heartbeat に process の起動時刻 bootAt を載せる。

(deftest test-an-empty-coordinator-that-hears-the-new-generation-first-keeps-the-new-generation
  (val reply-27 (! (beat (ClusterState :machine-compartments ROOMS) "w" 0 :boot "new" :boot-at 2000)))
  (var s (get reply-27 0))
  (val reply-28 (! (beat s "w" 50 :boot "old" :boot-at 1000)))
  (:= s (get reply-28 0))
  (val old-reply (get reply-28 2))
  ;; 古い世代の heartbeat は superseded の答え・今の世代は新しい世代のまま。
  (assert (get old-reply "superseded") old-reply)
  (assert (= (. (.row s.workers "w") boot) "new") (.row s.workers "w"))
  (assert (in "old" (. (.row s.workers "w") retired)))
  ;; 古い世代の preStop の drain は今の世代に付かない。
  (val reply-29 (! (call s "POST" "/workers/w/drain" 100 {"boot" "old"})))
  (:= s (get reply-29 0))
  (var view (get reply-29 2))
  (assert (is (.row s.drains "w") None) s.drains)
  (assert (get view "drain" "superseded") view)
  ;; 古い世代が止み、新しい世代だけが 5 秒ごとに heartbeat を送る → 60 秒後も新しい世代が生きていて ready。
  (for [t (range 5000 65000 5000)]
    (val beaten (! (beat s "w" t :boot "new" :boot-at 2000)))
    (:= s (get beaten 0))
    (val reply (get beaten 2))
    (assert (not (.get reply "superseded" False)) #(t reply)))
  (:= s (! (tick s 65000 T)))
  (val reply-30 (! (call s "GET" "/workers/w" 65000)))
  (:= view (get reply-30 2))
  (assert (= #((get view "alive") (get view "ready") (get view "boot")) #(True True "new")) view))


(deftest test-workers-that-do-not-name-a-boot-time-keep-the-first-seen-order
  ;; 起動時刻を名乗らない旧い worker は今までどおり(初めて見た順: 見ていない世代が新しい)。
  (val reply-31 (! (beat (ClusterState :machine-compartments ROOMS) "w" 0 :boot "a")))
  (var s (get reply-31 0))
  (val reply-32 (! (beat s "w" 50 :boot "b")))
  (:= s (get reply-32 0))
  (var reply (get reply-32 2))
  (assert (not (.get reply "superseded" False)))
  (assert (= #((. (.row s.workers "w") boot) (. (.row s.workers "w") retired)) #("b" #("a"))))
  (val reply-33 (! (beat s "w" 100 :boot "a")))
  (:= s (get reply-33 0))
  (:= reply (get reply-33 2))
  (assert (get reply "superseded"))
  ;; 片方だけが起動時刻を名乗る時も初めて見た順。
  (val reply-34 (! (beat s "v" 0 :boot "a" :boot-at 2000)))
  (:= s (get reply-34 0))
  (val reply-35 (! (beat s "v" 50 :boot "b")))
  (:= s (get reply-35 0))
  (assert (= (. (.row s.workers "v") boot) "b")))


(deftest test-a-newer-boot-time-takes-the-name-back-from-the-retired-list
  ;; 旧い coordinator が初めて見た順で退かせた世代でも、両方の起動時刻を知れば起動時刻の大きい方が今の世代。
  (val reply-36 (! (beat (ClusterState :machine-compartments ROOMS) "w" 0 :boot "new")))
  (var s (get reply-36 0))
  (val reply-37 (! (beat s "w" 50 :boot "old" :boot-at 1000)))
  (:= s (get reply-37 0))
  (assert (= #((. (.row s.workers "w") boot) (. (.row s.workers "w") retired)) #("old" #("new"))))
  (val reply-38 (! (beat s "w" 100 :boot "new" :boot-at 2000)))
  (:= s (get reply-38 0))
  (val reply (get reply-38 2))
  (assert (not (.get reply "superseded" False)) reply)
  (assert (= #((. (.row s.workers "w") boot) (. (.row s.workers "w") retired)) #("new" #("old")))))


(deftest test-the-boot-time-survives-the-state-file-and-the-durable-kv
  (val reply-39 (! (beat (ClusterState :machine-compartments ROOMS) "w" 0 :boot "old" :boot-at 1000)))
  (var s (get reply-39 0))
  (val reply-40 (! (beat s "w" 100 :boot "new" :boot-at 2000)))
  (:= s (get reply-40 0))
  (for [again [(! (state-from-kv (! (full-kv s)) 200)) (! (state-from-json (json.loads (json.dumps (! (state-to-json s)))) 200))]]
    (setv w (.row again.workers "w"))
    (assert (= #(w.boot w.retired w.boot-at) #("new" #("old") 2000)) w)
    ;; 読み直した後も、一度も見ていない古い世代は起動時刻で古いと分かる(名乗りとして受けない)。
    (setv #(again _ reply) (! (beat again "w" 300 :boot "older" :boot-at 500)))
    (assert (get reply "superseded") reply)
    (assert (= (. (.row again.workers "w") boot) "new")))
  ;; 起動時刻の欄の無い旧い形の置き場は、起動時刻を知らない(初めて見た順へ落とす)。
  (setv kv (! (full-kv s)))
  (del (get kv "worker/w" "bootAt"))
  (assert (is (. (.row (. (! (state-from-kv kv 200)) workers) "w") boot-at) None)))


;; --- 置き場を失った coordinator と走っている切り離した task(2026-09-27 — #757)----------------------------
;; worker は返事に載らない task の子 process を止め、結果の file と Program の cache を消す。置き場を失った coordinator は task の行を持たないので、
;; 以前は最初の返事で生きている worker の走っている切り離した task を全部止めさせた。worker は状態の報告に置かれた時の行を写し、
;; coordinator はそれを引き取る。

(deftest test-an-empty-coordinator-adopts-the-running-detached-task-a-worker-reports [tmp-path]
  (val reply-41 (! (beat (ClusterState :machine-compartments ROOMS) "w" 0 :boot-at 1000)))
  (var s (get reply-41 0))
  (val reply-42 (! (put-detached s "job-amnesia" 0 :lease 10.0 :retain 100.0)))
  (:= s (get reply-42 0))
  (val reply (get reply-42 2))
  (setv id (get reply "task"))
  (val reply-43 (! (beat s "w" 100 :boot-at 1000)))
  (:= s (get reply-43 0))
  (var body (get reply-43 2))
  (setv link (LinkRig "http://127.0.0.1:9" "w" #() 60000 :task-dir (str (/ tmp-path "tasks"))))
  (setv #(before) (.accept-tasks link (get body "tasks")))
  (setv rows (.report link #((JobStatus (+ "task/" id) JobPhase.RUNNING "r" "r" 42 1))))
  ;; 置き場を失った coordinator が起きる: 走っている task を同じ行で引き取り、同じ heartbeat の返事に載せる。
  (val reply-44 (! (beat (ClusterState :machine-compartments ROOMS) "w" 5000 :boot-at 1000 :statuses rows)))
  (var fresh (get reply-44 0))
  (:= body (get reply-44 2))
  (assert (= (lfor t (get body "tasks") (get t "id")) [id]) body)
  (setv #(after) (.accept-tasks link (get body "tasks")))
  (assert (= after before) "引き取った行の宣言の spec が変わった(worker は子 process を止める)")
  ;; 引き取った行は同じ置き場のキーを運ぶ(担い手の cache の Program を使い続ける — 状態を失った置き場に Program が無くてもよい)。
  (assert (= (get body "tasks" 0 "program") after.program SAMPLE-TASK-PROGRAM) body)
  (assert (.exists (/ tmp-path "tasks" (+ id ".program"))) "走っている task の Program の印が消えた")
  (assert (= (! (phase-of fresh "job-amnesia")) "assigned"))
  ;; 終わりの報告は呼び手の key で読める。
  (val reply-45 (! (beat fresh "w" 6000 :boot-at 1000
                           :statuses [{"name" (+ "task/" id) "phase" "finished" "result" "R" "detail" ""}])))
  (:= fresh (get reply-45 0))
  (setv #(_ _ view) (! (call fresh "GET" "/detached/job-amnesia" 6000)))
  (assert (= #((get view "phase") (get view "result")) #("finished" "R")) view)
  ;; 次に振る id は引き取った id と重ならない。
  (val reply-46 (! (put-detached fresh "job-next" 6100)))
  (:= fresh (get reply-46 0))
  (val other (get reply-46 2))
  (assert (!= (get other "task") id))
  ;; 行を持つ task(取り消した)は引き取らない — 取り消し・lost は今までどおり止める。
  (val reply-47 (! (call s "POST" "/detached/job-amnesia/cancel" 200)))
  (:= s (get reply-47 0))
  (val reply-48 (! (beat s "w" 300 :boot-at 1000 :statuses rows)))
  (:= s (get reply-48 0))
  (:= body (get reply-48 2))
  (assert (= (get body "tasks") []) body)
  ;; 写しの無い報告(旧い worker)は引き取らない。
  (val reply-49 (! (beat (ClusterState :machine-compartments ROOMS) "w" 5000 :statuses [{"name" (+ "task/" id) "phase" "running"}])))
  (:= body (get reply-49 2))
  (assert (= (get body "tasks") []) body))


;; 直すべき所(構成レビュー 2026-09-27): 起きた直後の読み・needs・終わった報告・id の振り直し・欠けた写し。

(defk placed-echo [tmp-path [needs None]]
  {:pre [(: tmp-path Path) (: needs (| (get list str) None))] :post [(: % (get tuple #(ClusterState str LinkRig JobSpec)))] :tags {:context "doeff-cluster-test" :role "entry"}}
  "もとの coordinator が task を置き、worker が受けて状態の報告に写しを添えるまで。返り値 #(もとの状態 id 報告を作る link 元の spec)。"
  (val caps (or needs ["net"]))
  (<- named (get tuple #(ClusterState int (get dict #(str object)))) (beat (ClusterState :machine-compartments ROOMS) "w" 0 :boot-at 1000 :provides caps))
  (<- placed (get tuple #(ClusterState str)) (program-placed (get named 0) V))
  (<- put (get tuple #(ClusterState int (get dict #(str object)))) (call (get placed 0) "PUT" "/detached/job-e" 0 {"program" (get placed 1) "revision" "r" "needs" caps
                                                                "leaseSeconds" 10.0 "retainSeconds" 100.0 "memoryMiB" 1024}))
  (val id (get (get put 2) "task"))
  (assert (isinstance id str) put)
  (<- seen (get tuple #(ClusterState int (get dict #(str object)))) (beat (get put 0) "w" 100 :boot-at 1000 :provides caps))
  (val link (LinkRig "http://127.0.0.1:9" "w" #() 60000 :task-dir (str (/ tmp-path "tasks"))))
  (val specs (.accept-tasks link (get (get seen 2) "tasks")))
  (assert (= (len specs) 1) specs)
  #((get seen 0) id link (get specs 0)))


(deftest test-a-just-started-coordinator-does-not-call-a-key-unknown-before-the-workers-report [tmp-path]
  (setv #(_ id link _) (! (placed-echo tmp-path)))
  (setv rows (.report link #((JobStatus (+ "task/" id) JobPhase.RUNNING "r" "r" 42 1))))
  (var fresh (ClusterState :started-ms 5000))
  ;; worker の最初の heartbeat より先に呼び手の読みが届く: 知らないと言わない(503・warming)。
  (val reply-50 (! (call fresh "GET" "/detached/job-e" 5000)))
  (:= fresh (get reply-50 0))
  (var status (get reply-50 1))
  (var view (get reply-50 2))
  (assert (= #(status (get view "phase")) #(503 "warming")) #(status view))
  (val reply-51 (! (beat fresh "w" 5100 :boot-at 1000 :statuses rows)))
  (:= fresh (get reply-51 0))
  (val reply-52 (! (call fresh "GET" "/detached/job-e" 5200)))
  (:= fresh (get reply-52 0))
  (:= status (get reply-52 1))
  (:= view (get reply-52 2))
  (assert (= #(status (get view "phase") (get view "task")) #(200 "assigned" id)) view)
  ;; 猶予(lease-ms)を過ぎた後の本当に知らない key は unknown。
  (val reply-53 (! (call fresh "GET" "/detached/never" (+ 5000 T.lease-ms))))
  (:= status (get reply-53 1))
  (:= view (get reply-53 2))
  (assert (= #(status (get view "phase")) #(200 "unknown")) view))


(deftest test-an-adopted-task-keeps-its-needs [tmp-path]
  (setv #(s id link spec) (! (placed-echo tmp-path ["cluster-net"])))
  (setv rows (.report link #((JobStatus (+ "task/" id) JobPhase.RUNNING "r" "r" 42 1))))
  (setv #(fresh _ _) (! (beat (ClusterState :machine-compartments ROOMS) "w" 5000 :boot-at 1000 :statuses rows :provides ["cluster-net"])))
  (assert (= (. (.row fresh.tasks id) needs) (. (.row s.tasks id) needs) #("cluster-net"))))


(deftest test-an-empty-coordinator-adopts-a-finished-task-with-its-result [tmp-path]
  ;; worker は返事に無い task の結果の file を消す — 終わった報告も引き取らないと結果を失い、呼び手は完走した仕事を送り直す。
  (setv #(_ id link _) (! (placed-echo tmp-path)))
  (setv #(row) (.report link #((JobStatus (+ "task/" id) JobPhase.FINISHED "r" "r" None 1))))
  (val reply-54 (! (beat (ClusterState :machine-compartments ROOMS) "w" 5000 :boot-at 1000 :statuses [(| row {"result" "R" "detail" ""})])))
  (var fresh (get reply-54 0))
  (setv #(_ _ view) (! (call fresh "GET" "/detached/job-e" 5000)))
  (assert (= #((get view "phase") (get view "result")) #("finished" "R")) view)
  ;; code-failed も同じ(終わりの理由が呼び手に届く)。
  (val reply-55 (! (beat (ClusterState :machine-compartments ROOMS) "w" 5000 :boot-at 1000
                           :statuses [(| row {"phase" "code-failed" "detail" "boom"})])))
  (:= fresh (get reply-55 0))
  (assert (= (. (.row fresh.tasks id) phase) "code-failed")))


(deftest test-a-coordinator-that-starts-without-a-store-does-not-reuse-task-ids [tmp-path]
  ;; 置き場の無いところから起きた coordinator が t1 から振り直すと、worker に残る前の t1 の blob で新しい t1 が走った
  ;; (以前の accept-tasks は blob の file が在れば書き直さなかった)。起動ごとに違う頭を振る。
  (setv #(_ id link _) (! (placed-echo tmp-path)))
  ;; 置き場も以前の形の file も無い — 以前の形の file を探す読みに os の file system が答える。
  (<- loaded (with-handlers [os-file-handler] (load-state (str (/ tmp-path "state.json")) (WalStore (str (/ tmp-path "wal"))) 123456)))
  (var fresh loaded)
  (val reply-56 (! (beat fresh "other" 123500)))
  (:= fresh (get reply-56 0))
  (val reply-57 (run (program-placed fresh V "TkVX" (+ 123500 T.lease-ms))))
  (:= fresh (get reply-57 0))
  (val sha (get reply-57 1))
  (val reply-58 (! (call fresh "PUT" "/detached/job-new" (+ 123500 T.lease-ms)
                               {"program" sha "revision" "r" "needs" ["net"] "leaseSeconds" 10.0 "memoryMiB" 1024})))
  (:= fresh (get reply-58 0))
  (val reply (get reply-58 2))
  (assert (!= (get reply "task") id) #(reply id))
  (assert (= fresh.task-prefix "t1e240-") fresh.task-prefix)
  ;; 頭は保存と読み直しで戻る(state JSON と durable kv)。
  (assert (= (. (! (state-from-kv (! (full-kv fresh)) 0)) task-prefix) "t1e240-"))
  (assert (= (. (! (state-from-json (json.loads (json.dumps (! (state-to-json fresh)))) 0)) task-prefix) "t1e240-"))
  ;; 以前からの置き場(頭の欄が無い)は今までどおり t<番号>。
  (assert (= (. (! (state-from-kv (! (full-kv (ClusterState))) 0)) task-prefix) "t")))


(deftest test-an-echo-without-revision-is-not-adopted-and-the-heartbeat-is-answered [tmp-path]
  (setv #(_ id link _) (! (placed-echo tmp-path)))
  (setv #(row) (.report link #((JobStatus (+ "task/" id) JobPhase.RUNNING "r" "r" 42 1))))
  (setv broken (| row {"task" (dfor #(k v) (.items (get row "task")) :if (not-in k #("revision")) k v)}))
  (setv #(fresh status body) (! (beat (ClusterState :machine-compartments ROOMS) "w" 5000 :statuses [broken])))
  (assert (= #(status (get body "tasks")) #(200 [])) #(status body))
  (assert (is (.row fresh.tasks id) None)))


(defk amnesia-scenario [coordinator]
  {:pre [(: coordinator MemoryCoordinator)] :post [(: % bool)]}
  (<- (submit-detached-task (slow-add 3.0 1) :needs LOCAL :key "k-amnesia" :lease-seconds 5.0 :memory-mib 1024))
  (<- (Delay 1.0))
  ;; coordinator が置き場を失って起き直す(task の行も worker の名乗りも無い)。呼び手はすぐ読む — worker の最初の heartbeat より
  ;; 先に届く読みも「知らない」と答えない(送り直させて並走させない)。
  (setv coordinator.state (ClusterState :started-ms (! (clock-ms coordinator.clock))))
  (<- outcome (AwaitDetached "k-amnesia"))
  (assert (= outcome (DetachedSucceeded 101)) outcome)
  True)


(deftest test-an-amnesic-coordinator-does-not-stop-the-running-detached-task [tmp-path]
  ;; 本物の coordinator への口 と本物の coordinator の判断で: 置き場を失った coordinator が起きても、担い手の worker は走っている
  ;; 切り離した task を止めず、呼び手は同じ key で結果を受け取る。
  (setv clock (SimClock)
        coordinator (MemoryCoordinator clock)
        transport (httpx.MockTransport coordinator.handle)
        worker (RigWorker "http://coordinator" (/ tmp-path "tasks") (! (process-versions os.environ)) :transport transport)
        sender (detached-sender "r")
        rig (Rig :kind "coordinator"
                 :handlers [(sim-time-handler :clock clock) (transport-http transport) (rig-runner-loss worker)
                            (detached-cluster (route-cell) TEST-ROUTE sender :poll-seconds 0.5)]
                 :worker worker :slow 3.0 :lease 5.0 :poll 0.5))
  (<- ok (run-on rig (amnesia-scenario coordinator)))
  (assert ok))


(deftest test-result-is-kept-after-the-worker-dies-until-release-or-retention
  (val reply-59 (! (beat (ClusterState :machine-compartments ROOMS) "w" 0)))
  (var s (get reply-59 0))
  (val reply-60 (! (put-detached s "job-4" 0 :lease 5.0 :retain 100.0)))
  (:= s (get reply-60 0))
  (val reply (get reply-60 2))
  (setv id (get reply "task"))
  (val reply-61 (! (beat s "w" 1000 :statuses [{"name" (+ "task/" id) "phase" "finished" "result" "R" "detail" ""}])))
  (:= s (get reply-61 0))
  (assert (= (. (.row s.tasks id) phase) "finished"))
  ;; 終わった行も置き場のキーを持つ(結果の保持の間は置き場の Program を参照し続け、行が消えたら掃除される)。
  (assert (= (. (.row s.tasks id) program) SAMPLE-TASK-PROGRAM))
  ;; 担い手が死んで lease の時間が過ぎても、結果はそのまま
  (:= s (! (tick s 60000 T)))
  (setv #(_ _ view) (! (call s "GET" "/detached/job-4" 60000)))
  (assert (= #((get view "phase") (get view "result")) #("finished" "R")))
  ;; 保持の期限(終わった時刻 1000 + 100 秒)を過ぎたら消える
  (:= s (! (tick s 101001 T)))
  (assert (= (! (phase-of s "job-4")) "unknown")))


(deftest test-detached-records-survive-a-coordinator-restart
  (val reply-62 (! (beat (ClusterState :machine-compartments ROOMS) "w" 0)))
  (var s (get reply-62 0))
  (val reply-63 (! (put-detached s "job-5" 0)))
  (:= s (get reply-63 0))
  (val reply-64 (! (put-detached s "job-6" 0)))
  (:= s (get reply-64 0))
  (var reply (get reply-64 2))
  (val reply-65 (! (beat s "w" 1000 :statuses [{"name" (+ "task/" (get reply "task")) "phase" "finished" "result" "R" "detail" ""}])))
  (:= s (get reply-65 0))
  (setv again (! (state-from-kv (! (full-kv s)) 2000)))
  (assert (= again.tasks s.tasks))
  (setv #(_ _ view) (! (call again "GET" "/detached/job-6" 2000)))
  (assert (= (get view "result") "R"))
  ;; 読み直した後の送り直しも同じ行
  (val reply-66 (! (put-detached again "job-5" 2000)))
  (:= reply (get reply-66 2))
  (assert (not (get reply "created"))))


(deftest test-drain-waits-until-the-detached-tasks-on-the-worker-are-done
  (val reply-67 (! (beat (ClusterState :machine-compartments ROOMS) "w" 0)))
  (var s (get reply-67 0))
  (val reply-68 (! (put-detached s "job-7" 0)))
  (:= s (get reply-68 0))
  (val reply (get reply-68 2))
  (setv id (get reply "task"))
  (val reply-69 (! (call s "POST" "/workers/w/drain" 100 {})))
  (:= s (get reply-69 0))
  (var view (get reply-69 2))
  (assert (= (get view "drain" "remaining") [(+ "task/" id)]))
  (assert (not (get view "drain" "drained")))
  ;; drain 中の worker には新しい task を置かない(置ける先が他に無ければ待つ)
  (val reply-70 (! (put-detached s "job-8" 200)))
  (:= s (get reply-70 0))
  (val other (get reply-70 2))
  (assert (= (. (.row s.tasks (get other "task")) phase) "queued"))
  (val reply-71 (! (beat s "w" 300 :statuses [{"name" (+ "task/" id) "phase" "finished" "result" "R" "detail" ""}])))
  (:= s (get reply-71 0))
  (val reply-72 (! (call s "GET" "/workers/w" 400)))
  (:= s (get reply-72 0))
  (:= view (get reply-72 2))
  (assert (get view "drain" "drained")))


(deftest test-remote-job-tasks-keep-their-caller-bound-lifetime
  ;; RemoteJob の task(/tasks)は今までどおり: 呼び手の問い合わせが lease を延ばし、drain は数えず、途絶で止める。
  (val reply-73 (! (beat (ClusterState :machine-compartments ROOMS) "w" 0)))
  (var s (get reply-73 0))
  (val reply-74 (run (program-placed s V)))
  (:= s (get reply-74 0))
  (val sha (get reply-74 1))
  (val reply-75 (! (call s "POST" "/tasks" 0 {"program" sha "revision" "r" "needs" ["net"]
                                               "name" "n" "leaseSeconds" 5.0})))
  (:= s (get reply-75 0))
  (var body (get reply-75 2))
  (setv id (get body "task"))
  (val reply-76 (! (beat s "w" 100)))
  (:= s (get reply-76 0))
  (:= body (get reply-76 2))
  (assert (not-in "detached" (get body "tasks" 0)))
  (val reply-77 (! (call s "POST" "/workers/w/drain" 100 {})))
  (:= s (get reply-77 0))
  (val view (get reply-77 2))
  (assert (get view "drain" "drained"))
  (val reply-78 (! (beat s "w" 5200)))
  (:= s (get reply-78 0))                   ; heartbeat は RemoteJob の lease を延ばさない
  (assert (is (.row s.tasks id) None)))


(deftest test-a-cut-off-worker-keeps-detached-tasks-and-stops-remote-job-tasks
  (setv detached (JobSpec "task/t1" "doeff_cluster._worker.entry.job_entry" #() "r" :once True :detached True)
        remote (JobSpec "task/t2" "doeff_cluster._worker.entry.job_entry" #() "r" :once True)
        writer (JobSpec "svc" "doeff_cluster._worker.entry.job_entry" #() "r" :handoff True)
        plain (JobSpec "plain" "doeff_cluster._worker.entry.job_entry" #() "r"))
  (assert (= (kept-when-cut-off #(detached remote writer plain) 60000 240000) #(detached writer)))
  ;; coordinator への口: 途絶が fence を越えたら、最後に受け取った宣言のうち切り離した task を動かし続ける
  (setv link (LinkRig "http://127.0.0.1:9" "w" #() 60000))
  (setv link.state.last-tasks #(detached remote) link.state.fence-ms 0 link.state.last-ok-ms (- (int (* 1000 (time.time))) (int (* 1000 1))))
  (val cut (.poll link))
  ;; 途絶で絞った宣言は、止めの訳 CutOff を運ぶ(#3713 — worker が止めた job の行に cut-off と黙った秒を出す)
  (assert (= cut.jobs #(detached)))
  (assert (isinstance cut.cut-off CutOff)))


(deftest test-detached-task-keeps-typed-needs-and-versions-through-the-saved-state
  ;; 口の答えは Reply(状態・status・本文)。task の行は needs を能力の名の名の順の tuple・版を ComponentVersion で持ち、保存と読み直しの
  ;; 後も同じ型。
  (val reply-79 (! (beat (ClusterState :machine-compartments ROOMS) "w" 0)))
  (var s (get reply-79 0))
  ;; 版は置き場に Program と一緒に置いた版(本文は版の写しを運ばない)。
  (val reply-80 (run (program-placed s V)))
  (:= s (get reply-80 0))
  (val sha (get reply-80 1))
  (setv reply (submit-detached s "job-typed" (! (task-body-of {"program" sha "revision" "r" "needs" ["x-tool" "cluster-net" "x-tool"] "memoryMiB" 1024}))
                               100))
  (assert (isinstance reply Reply))
  (assert (= #(reply.status reply.body.created) #(200 True)))
  (setv task (.row reply.state.tasks reply.body.id))
  (assert (= task.needs #("cluster-net" "x-tool")))
  (assert (all (gfor item task.needs (isinstance item str))))
  (assert (= task.versions #((ComponentVersion "doeff" "1") (ComponentVersion "python" "3.14.0"))))
  (assert (all (gfor item task.versions (isinstance item ComponentVersion))))
  (setv again (.row (. (! (state-from-kv (! (full-kv reply.state)) 0)) tasks) task.id))
  (assert (= again task))
  (assert (= again.needs #("cluster-net" "x-tool"))))


(deftest test-submit-refusals
  (val reply-81 (! (beat (ClusterState :machine-compartments ROOMS) "w" 0)))
  (var s (get reply-81 0))
  (val reply-82 (! (put-detached s "job-9" 0 :lease 0.0)))
  (var status (get reply-82 1))
  (assert (= status 400))
  (val reply-83 (! (put-detached s "job-9" 0 :retain (* 31 24 3600.0))))
  (:= status (get reply-83 1))
  (assert (= status 400))
  (val reply-84 (! (put-detached s "job-9" 0)))
  (:= s (get reply-84 0))
  (val reply-85 (! (call s "PUT" "/detached/job-9" 0 {"name" "other" "program" SAMPLE-TASK-PROGRAM "revision" "r" "needs" ["net"] "memoryMiB" 1024})))
  (:= status (get reply-85 1))
  (val body (get reply-85 2))
  (assert (= status 409) body))


(deftest test-bodies-without-needs-or-with-old-requires-are-refused-with-a-reason
  ;; 要る能力を書かない本文(needs が無い・空)と旧い形の requires の本文は、POST /tasks・PUT /detached・POST /warm のどれでも
  ;; 400 で理由を返し、状態を変えない(ADR-DOE-CLUSTER-001 R4b — どこにでも置ける仕事は無い・label の照合は受け付けない)。
  (import tests.env_fixtures [LOCK env-of])
  (import doeff_cluster [RuntimeEnv])
  (import doeff_cluster._shared.core.runtime_env_rules [runtime-env->json])
  (<- env RuntimeEnv (env-of "app-1" "lib-1" LOCK))
  (<- declared (runtime-env->json env))
  (val reply-86 (! (beat (ClusterState :machine-compartments ROOMS) "w" 0)))
  (var s (get reply-86 0))
  (val reply-87 (run (program-placed s V)))
  (:= s (get reply-87 0))
  (val sha (get reply-87 1))
  (val task {"program" sha "revision" "r" "leaseSeconds" 10.0 "memoryMiB" 1024})
  (val warm {"runtimeEnv" declared "ttlSeconds" 60 "holder" "svc-a"})
  (val routes [#("POST" "/tasks" task) #("PUT" "/detached/job-n" task) #("POST" "/warm" warm)])
  (for [#(method path base) routes]
    (for [#(extra reason) [#({} "空") #({"needs" []} "空") #({"requires" {"kind" "k3s"}} "旧い形の requires")
                           #({"requires" {"kind" "k3s"} "needs" ["net"]} "旧い形の requires")
                           #({"needs" ["kind=k3s"]} "label の形") #({"needs" {"kind" "k3s"}} "label の object")]]
      (setv #(after status body) (! (call s method path 10 (| base extra))))
      (assert (= status 400) #(method path extra status body))
      (assert (in reason (get body "error")) #(method path extra body))
      (assert (= after s) #(method path extra)))   ; 状態を変えない(値で比べる — POST /tasks は断っても調停を通る)
    ;; needs を書けば同じ本文が通る(断りは needs の欠けだけによる)。
    (setv #(_ passed-status passed-body) (! (call s method path 10 (| base {"needs" ["net"]}))))
    (assert (= passed-status 200) #(method path passed-status passed-body)))
  ;; 旧い形の env(handler の組の import path — ADR-DOE-CLUSTER-001 改訂 1 の J の 11)は、needs が揃っていても task の口で 400 と理由。
  (for [#(method path) [#("POST" "/tasks") #("PUT" "/detached/job-env")]]
    (val answer (! (call s method path 10 (| task {"needs" ["net"] "env" "m:e"}))))
    (assert (= (get answer 1) 400) #(method path answer))
    (assert (in "旧い形の env" (get answer 2 "error")) #(method path answer))
    (assert (= (get answer 0) s) #(method path))))


(deftest test-the-three-effects-have-no-env-or-requires-field
  ;; 入口 12(改訂 1 の J): task の effect は Program の値 1 つと needs だけを持つ。旧い欄 :env(handler の組の import path)と
  ;; :requires(label の照合)は構成子に無い — 欄の一覧に無いことを直に確かめる(frozen の dataclass は欄の外の名の引数を作る時点で
  ;; TypeError で断る。無い欄を名指して呼ぶ書き方は型検査が呼び出しの誤りとして断るので、欄の一覧を読む)。
  ;; WarmRuntimeEnv は温める実行の環境そのものを欄 env(RuntimeEnv)に持つ — 旧い :env(import path の文字列)とは別の欄なので、
  ;; env は型が RuntimeEnv であることを確かめ、requires だけ無いことを確かめる。
  (import dataclasses [fields])
  (import doeff_cluster [RemoteJob])
  (import doeff_cluster [WarmRuntimeEnv])
  (import doeff_cluster [RuntimeEnv])
  (for [#(effect gone) [#(SubmitDetached ["env" "requires"]) #(RemoteJob ["env" "requires"]) #(WarmRuntimeEnv ["requires"])]]
    (val names (frozenset (gfor f (fields effect) f.name)))
    (assert (in "needs" names) #(effect.__name__ names))
    (for [field gone]
      (assert (not-in field names) #(effect.__name__ field names))))
  (val warm-env (next (gfor f (fields WarmRuntimeEnv) :if (= f.name "env") f.type)))
  (assert (is warm-env RuntimeEnv) warm-env))


(deftest test-a-heartbeat-with-only-labels-is-refused
  ;; 旧い worker の名乗り(labels だけ・provides が無い)は 400 で理由を返し、worker を名簿に載せない。
  (val reply-88 (! (call (ClusterState) "POST" "/heartbeat" 0
                                   {"name" "old" "labels" {"kind" "k3s"} "measured" (get ROOM-JSONS 10) "versions" V "boot" "b1" "statuses" []})))
  (val after (get reply-88 0))
  (var status (get reply-88 1))
  (var body (get reply-88 2))
  (assert (= status 400) body)
  (assert (in "旧い形の labels" (get body "error")) body)
  (assert (not-in "old" (.keys after.workers)))
  ;; provides の外の exclusive・label の形の名も断る。
  (val reply-89 (! (call (ClusterState) "POST" "/heartbeat" 0
                               {"name" "w" "provides" ["net"] "exclusive" ["gpu"] "measured" (get ROOM-JSONS 10) "versions" V "statuses" []})))
  (:= status (get reply-89 1))
  (:= body (get reply-89 2))
  (assert (= status 400) body)
  (val reply-90 (! (call (ClusterState) "POST" "/heartbeat" 0
                               {"name" "w" "provides" ["kind=k3s"] "measured" (get ROOM-JSONS 10) "versions" V "statuses" []})))
  (:= status (get reply-90 1))
  (:= body (get reply-90 2))
  (assert (= status 400) body))
