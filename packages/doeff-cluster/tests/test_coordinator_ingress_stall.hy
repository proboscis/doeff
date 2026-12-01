;; coordinator の受けの止まり(主の拍は予定どおり回っているのに、全部の生きた worker から heartbeat が届かない)の判断
;; api_policy.ingress-stall-of・api_policy.ingress-shifted と、調停ループ(core/program.hy の run-coordinator)が出す
;; program.INGRESS-STALL-LOG の失敗ケース。
;;   1 1 台だけの系では受けの止まりと判じない(1 台の死と受けの止まりを見分けられない — 条 L1・L2 を守る)。
;;   2 1 台だけが黙り、ほかから lease // 2 の内に届いている時は受けの止まりと判じず、従来どおり lease で WorkerGone を出す。
;;   3 全部の生きた worker が lease // 2 を越えて黙ったまま誰かが lease を越えた時は受けの止まりと判じ、clocks-shifted で
;;     経過に数えず WorkerGone を出さない。
;;   4 受けの止まりの最中(IngressPause)は、期限の刻か heartbeat が来た歩だけでずらし、途中の読み要求ではずらさない。
;;   5 5 秒〜lease の間の短い受けの止まりが heartbeat で明けた歩も、その静寂をずらして他の worker の残り lease を守る。
;;   6 すでに沈黙していた worker(state.silent)は、受けの止まりのずらしで lease の内へ戻さない(偽の WorkerBack を出さない)。
;;   7 調停ループ(run-coordinator)の水準で、全 worker が黙った間は STALL-LOG でなく INGRESS-STALL-LOG(quiet_ms・gap_ms・
;;     workers)が出て WorkerGone は 0 件、heartbeat が戻ると受けの止まりが解ける。
(require doeff-hy.macros [defk deftest defhandler <- val])
(require doeff-hy.record [defrecord])
(val MODULE-TAGS {:context "doeff-cluster-test" :role "test"})
(import dataclasses [dataclass])  ; defrecord の展開が名指す
(import datetime [datetime timezone])
(import tests.room_rows [ROOM-JSONS])
(import doeff [run with-handlers])
(import doeff_core_effects [state SlogEffect scheduled])
(import doeff_time [Delay SimClock sim-time-handler])
(import doeff_events [MemoryBroker])
(import doeff_cluster [ClusterTiming NextRequests Reply Request CoordinatorStopRequested])
(import doeff_cluster [http-request ClusterState ClusterNaming SaveState tick responded run-coordinator])
(import doeff_cluster [WorkerGone WorkerBack])
(import doeff_cluster._coordinator.intent.due_model [IngressPause IngressStall])
(import doeff_cluster._coordinator.core.api_policy [ingress-stall-of ingress-shifted])
(import doeff_cluster._coordinator.core.cluster_policy [liveness-moves alive])
(import doeff_cluster._coordinator.core.program [STALL-LOG INGRESS-STALL-LOG])
(import doeff_cluster._coordinator.entry.handler_sets [memory-notices])
(import doeff_cluster [request-bodies reply-bodies kube-unavailable])

(val T (ClusterTiming))
(val V {"python" "3.14.0" "doeff" "1"})
(val NO-KUBE "検の coordinator は k8s を持たない")
(val START (datetime 2026 11 11 16 12 0 :tzinfo timezone.utc))


(defk beat-at [cur name now [boot "b1"]]
  {:pre [(: cur ClusterState) (: name str) (: now int) (: boot str)] :post [(: % ClusterState)]
   :tags {:context "doeff-cluster-test" :role "entry"}}
  "worker name が刻 now に heartbeat を送った後の状態を作るため。"
  (val body {"name" name "boot" boot "provides" ["net"] "measured" (get ROOM-JSONS 10) "versions" V "statuses" []})
  (get (responded cur (! (http-request "POST" "/heartbeat" {} body :actor name :peer name)) now T) 0))


(deftest test-a-single-worker-cluster-never-triggers-an-ingress-stall
  ;; 1 台だけの系では、その 1 台の死と受けの止まりを見分けられない — 受けの止まりと判じない。
  (val s (! (beat-at (ClusterState) "w1" 1000)))
  (val now (+ 1000 T.lease-ms 1))
  (assert (is (! (ingress-stall-of s now T None False)) None) "1 台だけの系は None")
  (val after (! (tick s now T)))
  (assert (= (! (liveness-moves s after T)) #((WorkerGone :worker "w1" :boot "b1" :deadline-ms (+ 1000 T.lease-ms))))))


(deftest test-one-silent-worker-while-another-beats-is-not-an-ingress-stall
  ;; w1 は 1000 で止まり、w2 は 9000 で届いた。w1 の期限(11001)では w2 の静寂が 2001 ms <= lease // 2 なので受けの止まりでない。
  (val s1 (! (beat-at (ClusterState) "w1" 1000)))
  (val s2 (! (beat-at s1 "w2" 9000)))
  (val now (+ 1000 T.lease-ms 1))
  (assert (is (! (ingress-stall-of s2 now T None False)) None) "ほかから届いている時は None")
  (val after (! (tick s2 now T)))
  (assert (= (! (liveness-moves s2 after T)) #((WorkerGone :worker "w1" :boot "b1" :deadline-ms (+ 1000 T.lease-ms))))))


(deftest test-all-live-workers-silent-past-half-lease-triggers-ingress-stall
  ;; w1(7600)・w2(8200)・w3(9900)の 3 台全員から届かず、w1 が期限を越える刻 17601 に受けの止まりを検出する。
  (val s1 (! (beat-at (ClusterState) "w1" 7600)))
  (val s2 (! (beat-at s1 "w2" 8200)))
  (val s3 (! (beat-at s2 "w3" 9900)))
  (val now (+ 7600 T.lease-ms 1))
  (val stall (! (ingress-stall-of s3 now T None False)))
  (assert (= stall (IngressStall :quiet-ms (- now 9900) :gap-ms (- now 9900) :workers 3 :since-ms 9900)) stall)
  (val shifted (! (ingress-shifted s3 now stall.gap-ms T)))
  (val after (! (tick shifted now T)))
  (assert (= (! (liveness-moves s3 after T)) #()) "受けの止まりの間は WorkerGone を出さない")
  (assert (= (. (.row after.workers "w3") last-seen-ms) now) "いちばん新しい w3 が now に揃う")
  (assert (= (. (.row after.workers "w1") last-seen-ms) (- now (- 9900 7600))) "w1 の相対の遅れを保つ"))


(deftest test-ingress-pause-only-shifts-on-expiry-or-heartbeat-not-on-reads
  ;; 受けの止まりの最中(IngressPause): 読みだけの歩(誰も期限切れでない・heartbeat 無し)ではずらさず、期限の刻と明けの heartbeat でずらす。
  (val s1 (! (beat-at (ClusterState) "w1" 7600)))
  (val s2 (! (beat-at s1 "w2" 9900)))
  (val t1 (+ 7600 T.lease-ms 1))
  (val first (! (ingress-stall-of s2 t1 T None False)))
  (assert (is-not first None))
  (val shifted1 (! (ingress-shifted s2 t1 first.gap-ms T)))
  (val pause1 (IngressPause :since-ms first.since-ms :shifted-ms t1))
  ;; 途中の読み(誰も期限を越えていない・heartbeat 無し)は None。
  (assert (is (! (ingress-stall-of shifted1 (+ t1 1000) T pause1 False)) None) "途中の読みではずらさない")
  ;; 次の期限の刻(w1 が再び期限を越える): 前回のずらし t1 からの差分だけをずらし、quiet-ms は元の起点 9900 から数える。
  (val t2 (+ (. (.row shifted1.workers "w1") last-seen-ms) T.lease-ms 1))
  (val second (! (ingress-stall-of shifted1 t2 T pause1 False)))
  (assert (= second (IngressStall :quiet-ms (- t2 9900) :gap-ms (- t2 t1) :workers 2 :since-ms 9900)) second)
  (val shifted2 (! (ingress-shifted shifted1 t2 second.gap-ms T)))
  (val pause2 (IngressPause :since-ms 9900 :shifted-ms t2))
  ;; 明けの heartbeat が途中の刻 t3 に届いた歩: t2 から t3 までをずらし、他 worker の残り lease を守る。
  (val t3 (+ t2 4000))
  (val recovery (! (ingress-stall-of shifted2 t3 T pause2 True)))
  (assert (= recovery (IngressStall :quiet-ms (- t3 9900) :gap-ms 4000 :workers 2 :since-ms 9900)) recovery))


(deftest test-a-short-ingress-outage-ending-before-expiry-shifts-on-first-heartbeat
  ;; lease より短い 6 秒の受けの止まり(> lease // 2)が w2 の heartbeat で明けた歩: 6 秒をずらして w1 の残り lease を守る。
  (val s1 (! (beat-at (ClusterState) "w1" 7600)))
  (val s2 (! (beat-at s1 "w2" 9900)))
  (val now (+ 9900 6000))
  (assert (is (! (ingress-stall-of s2 now T None False)) None) "誰も期限を越えず heartbeat も無い歩は None")
  (val stall (! (ingress-stall-of s2 now T None True)))
  (assert (= stall (IngressStall :quiet-ms 6000 :gap-ms 6000 :workers 2 :since-ms 9900)) stall))


(deftest test-ingress-shifted-never-resurrects-an-already-silent-worker
  ;; 受けの止まりの直前に死んで WorkerGone 済み(state.silent に居る)の w-dead は、受けの止まりのずらしで生き返らせない。
  (val s0 (! (beat-at (ClusterState) "w-dead" 1999)))
  (val s1 (! (beat-at s0 "w1" 9500)))
  (val s2 (! (beat-at s1 "w2" 11500)))
  ;; 12000 で w-dead だけが沈黙(w2 は 500 ms 前なので受けの止まりでない)。
  (val gone-at (+ 1999 T.lease-ms 1))
  (val s-dead (! (tick s2 gone-at T)))
  (assert (in "w-dead" s-dead.silent) s-dead.silent)
  ;; その後 19501 で w1 が期限を越え、受けの止まり(gap = 8001 ms)が起きる。
  (val stall-at (+ 9500 T.lease-ms 1))
  (val stall (! (ingress-stall-of s-dead stall-at T None False)))
  (assert (is-not stall None))
  (val shifted (! (ingress-shifted s-dead stall-at stall.gap-ms T)))
  (assert (not (alive stall-at (.row shifted.workers "w-dead") T.lease-ms)) "すでに沈黙の w-dead は lease の外のまま")
  (val after (! (tick shifted stall-at T)))
  (assert (= (! (liveness-moves s-dead after T)) #()) "偽の WorkerBack を出さない"))


;; --- 調停ループ(run-coordinator)水準の log と振る舞い ------------------------------------------------

(defrecord IngressLogLine
  "受けの止まりの行 1 つの欄(program.INGRESS-STALL-LOG)。"
  (#^ int quiet-ms)
  (#^ int gap-ms)
  (#^ int workers))


(defclass IngressScript []
  "台本の受付: 1 回目の取りで w1・w2・w3 の heartbeat を渡し、次の 2 回は予定の起きる刻まで待って空で返す(主の拍は遅れない —
   stall-of は当たらない)、4 回目で w1・w2 の heartbeat を返し、5 回目で止める。"
  (defn #^ None __init__ [self #^ list initial #^ list recovered]
    (setv self.initial initial self.recovered recovered self.takes 0 self.done False
          self.stalls [] self.ingress-stalls [])
    None))


(defhandler scripted-ingress [#^ IngressScript script]
  "受付・保存・log の代役: 予定どおりに起きる空の歩を重ねて受けの止まりを作り、出た行を覚える。"
  {:tags {:context "doeff-cluster-test" :role "foundation"}}
  (NextRequests [timeout-seconds limit]
    (setv script.takes (+ script.takes 1))
    (cond
      (= script.takes 1) (resume script.initial)
      (in script.takes #(2 3)) (do (<- (Delay (or timeout-seconds 0.0)))
                                   (resume []))
      (= script.takes 4) (do (<- (Delay 3.0))
                             (resume script.recovered))
      True (do (setv script.done True)
               (resume []))))
  (Reply [request status body] (resume None))
  (SaveState [before after] (resume None))
  (CoordinatorStopRequested [] (resume script.done))
  (SlogEffect []
    (val fields effect.kwargs)
    (cond
      (= effect.msg STALL-LOG)
        (setv script.stalls (+ script.stalls [fields]))
      (= effect.msg INGRESS-STALL-LOG)
        (setv script.ingress-stalls (+ script.ingress-stalls
                                       [(IngressLogLine :quiet-ms (get fields "quiet_ms")
                                                        :gap-ms (get fields "gap_ms")
                                                        :workers (get fields "workers"))])))
    (resume None)))


(defk hb-req [name]
  {:pre [(: name str)] :post [(: % Request)] :tags {:context "doeff-cluster-test" :role "entry"}}
  "worker name の POST /heartbeat の要求を作るため。"
  (! (http-request "POST" "/heartbeat" {} {"name" name "provides" ["net"] "measured" (get ROOM-JSONS 10) "versions" V}
                   :actor name :peer name :queued-ms 0)))


(deftest test-the-loop-logs-ingress-stall-with-quiet-duration-and-worker-count-and-emits-no-worker-gone
  (val initial [(! (hb-req "w1")) (! (hb-req "w2")) (! (hb-req "w3"))])
  (val recovered [(! (hb-req "w1")) (! (hb-req "w2"))])
  (val script (IngressScript initial recovered))
  (val final (run (scheduled ((sim-time-handler :clock (SimClock :current-time START))
                              ((scripted-ingress script)
                                (request-bodies (reply-bodies (with-handlers (memory-notices (MemoryBroker))
                                                                (with-handlers [(state) (kube-unavailable NO-KUBE)]
                                                                  (run-coordinator (ClusterState) T (ClusterNaming)))))))))))
  (assert (= script.stalls []) "主の拍は遅れていないので STALL-LOG は出ない")
  (assert (>= (len script.ingress-stalls) 2) script.ingress-stalls)
  (val first (get script.ingress-stalls 0))
  (assert (= first.workers 3) first)
  (assert (> first.quiet-ms T.lease-ms) first)
  (assert (= first.gap-ms first.quiet-ms) first)
  (val last (get script.ingress-stalls -1))
  (assert (> last.quiet-ms first.quiet-ms) #(first last))
  (assert (= last.workers 3) last)
  (assert (= final.silent (frozenset)) #("受けの止まりと回復の間、誰も WorkerGone にならない" final.silent)))
