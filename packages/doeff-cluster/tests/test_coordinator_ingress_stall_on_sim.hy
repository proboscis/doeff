;; coordinator の受けの止まり(主の拍は予定どおり回っているのに、全部の生きた worker から heartbeat が届かない —
;; 機体ごとの memory の逼迫等で 20〜50 秒、全経路の受けだけが止まる形)を、
;; 模擬の世界(sim-cluster — 本物の coordinator と本物の worker を仮想の時計で回す)で受ける側から確かめる失敗ケース。
;; 筋書きは coordinator を止めず(StallCoordinator / StopCoordinator を使わない — stall-of は当たらない)、
;; 全部の worker の網を CutWorker で lease を越えて切る事で「受けの止まり」を作る。
;;   1 全部の worker の網が lease を越えて(15 秒)切れても、その間と明けた後に WorkerGone は 0 回・pulse の置き先は
;;     同じ worker の同じ世代のまま(終わりの印に w1 だけを止めた時の WorkerGone・WorkerBack だけを受ける)。
;;   2 長い受けの止まり(35 秒)の最中に w3 が本当に死んだ時、止まりの間は WorkerGone を出さず、
;;     受けが戻って w1・w2 から届いた後の 1 lease の内に、死んだ w3 だけの WorkerGone が 1 度届く(w1・w2 は生きたまま)。
;;   3 1 つの worker(w1)だけが黙り、ほかの worker(w2・w3)から届いている時は、従来どおり lease で w1 の WorkerGone が出る。
;; 直す前は 1・2 とも、受けが切れて 1 lease の内に全 worker の WorkerGone が出る。
(require doeff-hy.macros [deftest defk <- val var])
(val MODULE-TAGS {:context "doeff-cluster-test" :role "test"})
(import doeff [EffectBase Program with-handlers])
(import doeff_time [Delay])
(import doeff_events [BrokerPatience EventBus MemoryBroker WaitForEvent broker-patience-handler memory-notice-handler notice-events-handler subscribed-event-handler])
(import doeff_cluster [now-epoch-ms ClusterTiming WorkerBack WorkerGone WORKER-NOTICE-READS KillWorker])
(import doeff_cluster [sim-cluster PartsOf SimWorker StallWorker ReadCoordinator CoordinatorRuns CutWorker]
        doeff_cluster._sim.local [SimParts])
(import tests.fixtures.envs [sim-foundation])
(import tests.fixtures.sim_programs [pulses])

(val T (ClusterTiming))
(val WORKERS #((SimWorker :name "w1" :provides (frozenset ["cluster-net"]))
               (SimWorker :name "w2" :provides (frozenset ["cluster-net"]))
               (SimWorker :name "w3" :provides (frozenset ["cluster-net"]))))
;; lease(10 秒)を越え、worker の fence(20 秒)より短い受けの止まり(job が自己停止せず置き先も動かない)。
(val SHORT-OUTAGE-SECONDS 15.0)
;; 機体ごとの止まり(20〜50 秒)に揃えた長い受けの止まり。
(val LONG-OUTAGE-SECONDS 35.0)
;; 明けた後に見る長さ: 移し替えの期限を越える(誤って沈黙と数えていれば job が移る)。
(val AFTER-SECONDS (+ (/ T.reassign-after-ms 1000) 10.0))
;; 終わりの印・単独の死で 1 台を止める長さ: 生死の期限(10 秒)を越え、移し替えの期限には届かない。
(val SOLO-SILENCE-SECONDS (+ (/ T.lease-ms 1000) 10.0))
(val KILL-AFTER-SECONDS 10.0)
(val READER "ingress-stall-reader")


(defk as-reader [broker body]
  {:pre [(: broker MemoryBroker) (: body (| Program EffectBase))] :post [(: % "body の答え")] :tags {:context "doeff-cluster-test" :role "program"}}
  "body を、coordinator と同じ broker の worker の生死の出来事の受け手として走らせるため。"
  (<- answer (with-handlers [(subscribed-event-handler (EventBus) READER #(WorkerGone WorkerBack))
                             (broker-patience-handler (BrokerPatience 3600.0))
                             (memory-notice-handler broker)
                             (notice-events-handler READER WORKER-NOTICE-READS)]
               body))
  answer)


(defk heard-until [last]
  {:pre [(: last type)] :post [(: % tuple)] :tags {:context "doeff-cluster-test" :role "program"}}
  "受けた生死の出来事を、受けた刻(epoch ms)と組にして、型 last の出来事まで並べるため。"
  (var heard #())
  (while True
    (<- came (WaitForEvent WorkerGone WorkerBack))
    (<- at int (now-epoch-ms))
    (:= heard (+ heard #(#(came at))))
    (when (isinstance came last)
      (return heard))))


(defk pulse-placement []
  {:pre [] :post [(: % tuple)] :tags {:context "doeff-cluster-test" :role "program"}}
  "coordinator の状態から、service pulse の置き先の worker と世代を読むため。"
  (<- state dict (ReadCoordinator "/state"))
  (val placed (get state "placements" "pulse"))
  #((get placed "worker") (get placed "generation")))


(defk cut-all-without-deaths []
  {:pre [] :post [(: % tuple)] :tags {:context "doeff-cluster-test" :role "program"}}
  "受け手として: 全 worker の網を SHORT-OUTAGE-SECONDS 切って明けた後まで待ち、終わりの印に w1 だけを止めて戻るまでに受けた
   出来事と、切る前後の pulse の置き先と、印を付けた刻を返すため。"
  (<- before tuple (pulse-placement))
  (for [w WORKERS]
    (<- (CutWorker w.name SHORT-OUTAGE-SECONDS)))
  (<- (Delay (+ SHORT-OUTAGE-SECONDS AFTER-SECONDS)))
  (<- after tuple (pulse-placement))
  (<- marked int (now-epoch-ms))
  (<- (StallWorker "w1" SOLO-SILENCE-SECONDS))
  (<- heard tuple (heard-until WorkerBack))
  #(heard before after marked))


(defk ingress-outage-without-deaths []
  {:pre [] :post [(: % tuple)] :tags {:context "doeff-cluster-test" :role "program"}}
  "全 worker が名乗って pulse が置かれた後に受け手に成り、誰も死なない受けの止まりの筋書きを回すため。"
  (<- (Delay 5.0))
  (<- parts SimParts (PartsOf))
  (<- seen tuple (as-reader parts.broker (cut-all-without-deaths)))
  (<- runs tuple (CoordinatorRuns))
  #(#* seen (len runs)))


(deftest test-an-ingress-outage-cutting-all-workers-past-the-lease-tells-no-worker-gone
  (<- seen tuple (sim-cluster :notice-broker (MemoryBroker) (pulses sim-foundation) (ingress-outage-without-deaths)
                              :timing T :workers WORKERS))
  (val heard (get seen 0))
  (val before (get seen 1))
  (val after (get seen 2))
  (val marked (get seen 3))
  (assert (= (get seen 4) 1) "受けの止まりは coordinator を作り直さない(同じ一生のまま)")
  ;; 受けたのは終わりの印の w1 の WorkerGone・WorkerBack だけ(受けの止まりの間と明けた後の WorkerGone は 0 回)。
  (assert (= (lfor #(event _at) heard #((type event) event.worker)) [#(WorkerGone "w1") #(WorkerBack "w1")]) heard)
  (assert (>= (get heard 0 1) marked) #("WorkerGone は印の後" heard marked))
  (assert (= after before) #("pulse の置き先は同じ worker の同じ世代のまま" before after)))


(defk cut-all-with-a-death []
  {:pre [] :post [(: % tuple)] :tags {:context "doeff-cluster-test" :role "program"}}
  "受け手として: 全 worker の網を LONG-OUTAGE-SECONDS 切り、途中で w3 を殺し、最初の WorkerGone までに受けた出来事と、
   受けが戻る刻と、その時の w1・w2 の生死を返すため。"
  (<- started int (now-epoch-ms))
  (for [w WORKERS]
    (<- (CutWorker w.name LONG-OUTAGE-SECONDS)))
  (<- (Delay KILL-AFTER-SECONDS))
  (<- (KillWorker "w3"))
  (<- heard tuple (heard-until WorkerGone))
  (<- state dict (ReadCoordinator "/state"))
  #(heard (+ started (int (* 1000 LONG-OUTAGE-SECONDS)))
    (get state "workers" "w1" "live")
    (get state "workers" "w2" "live")))


(defk ingress-outage-with-a-death []
  {:pre [] :post [(: % tuple)] :tags {:context "doeff-cluster-test" :role "program"}}
  "全 worker が名乗った後に受け手に成り、長い受けの止まりの最中に w3 が死ぬ筋書きを回すため。"
  (<- (Delay 5.0))
  (<- parts SimParts (PartsOf))
  (<- seen tuple (as-reader parts.broker (cut-all-with-a-death)))
  seen)


(deftest test-a-long-ingress-outage-recovers-and-tells-a-worker-that-died-during-it-gone
  (<- seen tuple (sim-cluster :notice-broker (MemoryBroker) (pulses sim-foundation) (ingress-outage-with-a-death)
                              :timing T :workers WORKERS))
  (val heard (get seen 0))
  (val recovered (get seen 1))
  (val w1-live (get seen 2))
  (val w2-live (get seen 3))
  (assert (= (lfor #(event _at) heard #((type event) event.worker)) [#(WorkerGone "w3")]) heard)
  (val gone-at (get heard 0 1))
  (assert (< recovered gone-at (+ recovered T.lease-ms 3500)) #("WorkerGone は受けが戻った後の 1 lease(+ heartbeat 間隔)の内" recovered gone-at))
  (assert (is w1-live True) "生きている w1 は生きたまま")
  (assert (is w2-live True) "生きている w2 は生きたまま"))


(defk cut-one-only []
  {:pre [] :post [(: % tuple)] :tags {:context "doeff-cluster-test" :role "program"}}
  "受け手として: w2・w3 が届いているまま w1 の網だけを SOLO-SILENCE-SECONDS 切り、WorkerBack までに受けた出来事を返すため。"
  (<- (CutWorker "w1" SOLO-SILENCE-SECONDS))
  (<- heard tuple (heard-until WorkerBack))
  heard)


(defk one-worker-silent-among-live []
  {:pre [] :post [(: % tuple)] :tags {:context "doeff-cluster-test" :role "program"}}
  "全 worker が名乗った後に受け手に成り、w1 だけが黙る筋書きを回すため。"
  (<- (Delay 5.0))
  (<- parts SimParts (PartsOf))
  (<- heard tuple (as-reader parts.broker (cut-one-only)))
  heard)


(deftest test-one-silent-worker-among-live-workers-is-still-told-gone-at-the-lease
  (<- heard tuple (sim-cluster :notice-broker (MemoryBroker) (pulses sim-foundation) (one-worker-silent-among-live)
                               :timing T :workers WORKERS))
  (assert (= (lfor #(event _at) heard #((type event) event.worker)) [#(WorkerGone "w1") #(WorkerBack "w1")]) heard)
  (val gone (get heard 0 0))
  (val gone-at (get heard 0 1))
  (assert (< gone.deadline-ms gone-at (+ gone.deadline-ms 1001)) #("w1 の期限の直後に WorkerGone" gone gone-at)))
