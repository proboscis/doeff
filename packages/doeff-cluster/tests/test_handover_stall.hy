;; 世代をまたぐ受け渡しの止まりを名指す(10-22 15:45〜16:08 JST の node-h): 前の世代がまだ走っている間に名乗った
;; 新しい世代(overlapsElder)で、受け渡しを止めている job(handoff の job が今の世代で Ready でない・recreate の job が受け取れる
;; phase に無い)の名・最後の結末と、受け渡しの始まりの刻を Worker の status.handover に載せ、始まりから HANDOVER-STALL-MS を越えたら
;; stalled と GET /metrics の doeff_worker_handover_stalled{worker} で知らせる。直す前は status.handover が elder・ready・leaving
;; だけを持ち、止めている job の名も始まりの刻も出ず、計器も無かった(新しい世代の handoff の job が落ち続けた 23 分、見えたのは
;; job の落ちの行だけ)。
(require doeff-hy.macros [deftest defk val var <-])
(val MODULE-TAGS {:context "doeff-cluster-test" :role "test"})
(import tests.room_rows [ROOM-JSONS])
(import doeff [run])
(import doeff_cluster._coordinator.core.cluster_policy [HANDOVER-STALL-MS])
(import doeff_cluster._coordinator.protocol.durable_kv [full-kv state-from-kv])
(import doeff_cluster._coordinator.core.metrics_policy [metrics-text])
(import doeff_cluster._shared.core.job_rules [spec-hash])
(import doeff_cluster._shared.intent.job_model [JobPhase])
(import doeff_cluster._worker.core.policy [plan statuses])
(import doeff_cluster._worker.core.worker_rules [code-key])
(import doeff_cluster._worker.intent.worker_model [CodeState CodeView ProbeState ProbeView StartJob WorkerPolicy WorldView])
(import doeff_cluster._worker.protocol.declared [declared-job-specs declared-reply-of-json])
(import tests.test_drain [Coord service K3S T])


(defn #^ dict new-beat [#^ Coord c #^ str worker #^ list statuses]  ; cannot be a defk: 模擬の世界の method を呼ぶ(状態を進める)
  "今の世代(boot new)の heartbeat(前の世代がまだ走っている間に起きたと名乗る)。"
  (c.call "POST" "/heartbeat" {"name" worker "provides" K3S "measured" (get ROOM-JSONS 10) "versions" {} "boot" "new"
                               "statuses" statuses "overlapsElder" True "stopping" False}
          :actor None))


(defn #^ (| dict None) handover [#^ Coord c #^ str worker]  ; cannot be a defk: 模擬の世界の method を呼ぶ
  (.get (get (c.call "GET" (+ "/resources/Worker/" worker)) "status") "handover"))


(defn #^ dict metric-lines [#^ Coord c #^ str prefix]  ; cannot be a defk: 模擬の世界の method を呼ぶ
  "GET /metrics の本文(metrics-text)の行のうち prefix で始まる物(sample の綴り → 値)。"
  (dfor line (.splitlines (metrics-text c.state c.now T))
        :if (.startswith line prefix)
        :setv #(sample value) (.rsplit line " " 1)
        sample (float value)))


(defn #^ None hold-both [#^ Coord c #^ int seconds #^ list new-statuses]  ; cannot be a defk: 模擬の世界の時計と method を進める
  "前の世代と今の世代の両方が lease の内に報告し続ける間に、時計を seconds 秒進める(前の世代が黙れば受け渡しの待ちは外れる)。"
  (for [_ (range (// seconds 5))]
    (c.advance 5)
    (c.beat "node-a" ["w"] :boot "old")
    (new-beat c "node-a" new-statuses)))


(defk writer-on-old []
  {:pre [] :post [(: % Coord)] :tags {:context "doeff-cluster-test" :role "program"}}
  "書き手 w(handoff)が node-a の前の世代(boot old)で動き Ready(active)。"
  (val c (Coord #("node-a")))
  (c.beat "node-a" :boot "old")
  (c.call "POST" "/resources/Service" {"name" "w" "spec" (! (service))} :expect 201)
  (c.beat "node-a" ["w"] :boot "old")
  (c.ready "node-a" "w" :role "active")
  (c.advance 1)
  c)


(deftest test-a-crashing-handoff-job-of-the-new-generation-is-named-as-what-holds-the-handover
  ;; 失敗ケース(10-22 の node-h): 新しい世代の handoff の job w の process が落ち続ける(backoff・続けて落ちた回数・最後の終わりの
  ;; code・detail)。受け渡しは w が今の世代で Ready になるまで外れない。status.handover に w の名と最後の結末と始まりの刻が出る。
  (<- c (writer-on-old))
  (val crashing (| (c.row "node-a" "w") {"instance" "node-a-w-new" "phase" "backoff" "failures" 3 "lastExitCode" 1
                                        "detail" "HomeStampDiffers: 設定 dir の版が違う"}))
  (setv (get c.boots "node-a") "new")
  (val started c.now)
  (val first (new-beat c "node-a" [crashing]))
  (assert (get first "handoverPending") first)
  (var h (handover c "node-a"))
  (assert (is-not h None) "前の世代が w を動かしている間は status.handover が在る")
  (assert (= (get h "blocking") [{"job" "w" "update" "handoff" "phase" "backoff" "failures" 3 "lastExitCode" 1
                                  "detail" "HomeStampDiffers: 設定 dir の版が違う"}])
          h)
  (assert (= (get h "sinceMs") started) h)
  (assert (not (get h "stalled")) h)
  ;; 上限の手前では知らせない(計器の値は 0)。
  (hold-both c (- (// HANDOVER-STALL-MS 1000) 30) [crashing])
  (assert (not (get (handover c "node-a") "stalled")))
  (assert (= (get (metric-lines c "doeff_worker_handover_stalled") "doeff_worker_handover_stalled{worker=\"node-a\"}") 0.0))
  ;; 上限を越えた → stalled と計器 1。始まりの刻は動かない。
  (hold-both c 60 [crashing])
  (:= h (handover c "node-a"))
  (assert (get h "stalled") h)
  (assert (= (get h "sinceMs") started) h)
  (assert (= (get (metric-lines c "doeff_worker_handover_stalled") "doeff_worker_handover_stalled{worker=\"node-a\"}") 1.0))
  (assert (>= (get (metric-lines c "doeff_worker_handover_pending_seconds") "doeff_worker_handover_pending_seconds{worker=\"node-a\"}")
              (/ HANDOVER-STALL-MS 1000)))
  ;; 新しい世代の process が Ready になった → 止めている job が無くなり、知らせも消える(受け渡しそのものは leaving まで続く)。
  (val ready-row (| crashing {"phase" "running" "failures" 0 "lastExitCode" None "detail" ""}))
  (c.call "POST" "/resources/Service/w/readiness"
          {"worker" "node-a" "pid" 2 "revision" (get ready-row "runningRevision") "instance" "node-a-w-new" "attempt" "1"
           "specHash" (get ready-row "specHash") "placement" (get ready-row "placement") "ready" True "role" "standby"}
          :actor None)
  (val settled (new-beat c "node-a" [ready-row]))
  (assert (not (.get settled "handoverPending" False)) settled)
  (:= h (handover c "node-a"))
  (assert (not-in "blocking" h) h)
  (assert (not (get h "stalled")) h)
  (assert (not-in "doeff_worker_handover_stalled{worker=\"node-a\"}" (metric-lines c "doeff_worker_handover_stalled"))))


(deftest test-a-recreate-job-not-yet-settled-is-named-and-the-start-survives-a-reload
  ;; recreate の job r は、今の世代が受け取れる phase(elder-runs など)を報告するまで受け渡しを止める — 準備中(preparing)の r の名と
  ;; phase が出る。始まりの刻は保存の行(superseded/<名>/<世代>)に残り、coordinator を作り直しても同じ刻を出す。
  (val c (Coord #("node-a")))
  (c.beat "node-a" :boot "old")
  (c.call "POST" "/resources/Service" {"name" "r" "spec" (! (service {"update" "recreate"}))} :expect 201)
  (c.beat "node-a" ["r"] :boot "old")
  (c.advance 1)
  (val old-row (c.row "node-a" "r"))
  (setv (get c.boots "node-a") "new")
  (val started c.now)
  (val preparing {"name" "r" "phase" "preparing" "desiredRevision" (get old-row "desiredRevision")})
  (assert (get (new-beat c "node-a" [preparing]) "handoverPending"))
  (val h (handover c "node-a"))
  (assert (= (lfor b (get h "blocking") #((get b "job") (get b "update") (get b "phase"))) [#("r" "recreate" "preparing")]) h)
  (assert (= (get h "sinceMs") started) h)
  (c.advance 3)
  (c.beat "node-a" ["r"] :boot "old")
  (val kv (! (full-kv c.state)))
  (setv c.state (! (state-from-kv kv c.now)))
  (assert (= (get (handover c "node-a") "sinceMs") started) "読み直しても始まりの刻は同じ")
  ;; 始まりの欄の前に保存した行(since_ms が無い)は始まりを知らない — 止めている job は名指し、始まりは前の世代の次の報告の刻から数える。
  (setv c.state (! (state-from-kv (dfor #(k v) (.items kv)
                                        k (if (.startswith k "superseded/") (dfor #(f x) (.items v) :if (!= f "since_ms") f x) v))
                                  c.now)))
  (val unknown (handover c "node-a"))
  (assert (and (not-in "sinceMs" unknown) (= (len (get unknown "blocking")) 1)) unknown)
  (c.advance 1)
  (c.beat "node-a" ["r"] :boot "old")
  (assert (= (get (handover c "node-a") "sinceMs") c.now)))


(deftest test-a-retired-pod-spawning-a-newer-generation-cannot-hijack-the-new-pod-during-rolling-update
  ;; 失敗ケース(2026-12-02 の RollingUpdate): 旧い Pod(10.0.0.1)が recreate の job r と handoff の job w を動かしている間に
  ;; 新しい Pod(10.0.0.2・boot new-1・bootAt 2000)が名乗った後、旧い Pod の keeper が版の file の替わりを見て旧い Pod の中に
  ;; 新しい世代(10.0.0.1・boot old-2・bootAt 3000)を起こした。
  ;; 直す前: coordinator が bootAt だけを比べて old-2 を今の世代にし、new-1 を退いた世代へ落として jobs と warm を空で返した。
  ;; 直した後: 退いた別の Pod(10.0.0.1)から来た old-2 は OLDER(superseded)のまま退け、new-1 は今の世代に留まって job の準備と
  ;; 入口の検めまで進み、recreate の job r を elder-runs として報告し、handoff の job w の起動(StartJob)へ進める。
  (val c (Coord #()))
  (c.call "POST" "/heartbeat" {"name" "node-a" "provides" K3S "measured" (get ROOM-JSONS 10) "versions" {}
                               "boot" "old-1" "bootAt" 1000 "podIp" "10.0.0.1" "statuses" [] "stopping" False}
          :actor None)
  (c.call "POST" "/resources/Service" {"name" "r" "spec" (! (service {"update" "recreate"}))} :expect 201)
  (c.call "POST" "/resources/Service" {"name" "w" "spec" (! (service {"update" "handoff"}))} :expect 201)
  (c.call "POST" "/heartbeat" {"name" "node-a" "provides" K3S "measured" (get ROOM-JSONS 10) "versions" {}
                               "boot" "old-1" "bootAt" 1000 "podIp" "10.0.0.1"
                               "statuses" [(c.row "node-a" "r") (c.row "node-a" "w")] "stopping" False}
          :actor None)
  (c.ready "node-a" "w" :role "active")
  (c.advance 1)

  ;; 新しい Pod(10.0.0.2)の世代 new-1 が重なり(overlapsElder)で名乗る。
  (val first-new (c.call "POST" "/heartbeat" {"name" "node-a" "provides" K3S "measured" (get ROOM-JSONS 10) "versions" {}
                                              "boot" "new-1" "bootAt" 2000 "podIp" "10.0.0.2"
                                              "statuses" [] "overlapsElder" True "stopping" False}
                         :actor None))
  (assert (not (.get first-new "superseded" False)) first-new)
  (assert (get first-new "handoverPending") first-new)
  (assert (= (. (.row c.state.workers "node-a") boot) "new-1"))

  ;; 12-02 の引き金: 旧い Pod(10.0.0.1)の中で keeper が新しい世代 old-2(bootAt 3000 > 2000)を起こして名乗る。
  (c.advance 1)
  (val hijack (c.call "POST" "/heartbeat" {"name" "node-a" "provides" K3S "measured" (get ROOM-JSONS 10) "versions" {}
                                           "boot" "old-2" "bootAt" 3000 "podIp" "10.0.0.1"
                                           "statuses" [] "overlapsElder" True "stopping" False}
                      :actor None))
  (assert (get hijack "superseded") hijack)
  (assert (= (get hijack "jobs") []) hijack)
  (assert (= (get hijack "warm") []) hijack)
  (assert (= (. (.row c.state.workers "node-a") boot) "new-1"))

  ;; 新しい Pod(10.0.0.2・boot new-1)は今の世代のまま job を受け取り続け、recreate の r は elderRuns=True で準備と検めの後に
  ;; 状態の行 elder-runs を報告し、handoff の w は StartJob へ進む。
  (c.advance 1)
  (val new-reply (c.call "POST" "/heartbeat" {"name" "node-a" "provides" K3S "measured" (get ROOM-JSONS 10) "versions" {}
                                              "boot" "new-1" "bootAt" 2000 "podIp" "10.0.0.2"
                                              "statuses" [] "overlapsElder" True "stopping" False}
                         :actor None))
  (assert (not (.get new-reply "superseded" False)) new-reply)
  (val declared (! (declared-reply-of-json new-reply)))
  (val specs (! (declared-job-specs declared)))
  (assert (= (sorted (lfor s specs s.name)) ["r" "w"]) specs)
  (val r-spec (next (gfor s specs :if (= s.name "r") s)))
  (val w-spec (next (gfor s specs :if (= s.name "w") s)))
  (assert r-spec.elder-runs r-spec)
  (assert (not w-spec.elder-runs) w-spec)

  (val world (WorldView :processes #()
                        :codes (tuple (gfor s specs (CodeView (code-key s) CodeState.READY "/tree")))
                        :probes (tuple (gfor s specs (ProbeView (spec-hash s) ProbeState.PASSED)))))
  (val policy (WorkerPolicy :overlaps-elder True))
  (val actions (! (plan c.now specs world {} policy)))
  (val started (lfor a actions :if (isinstance a StartJob) a.spec.name))
  (assert (= started ["w"]) actions)
  (val rows (! (statuses c.now specs world {} policy)))
  (val r-status (next (gfor row rows :if (= row.name "r") row)))
  (assert (= r-status.phase JobPhase.ELDER-RUNS) r-status)

  ;; 同じ Pod(10.0.0.2)の中の keeper による版上げ(new-2・bootAt 4000)は通る。
  (c.advance 1)
  (val in-pod (c.call "POST" "/heartbeat" {"name" "node-a" "provides" K3S "measured" (get ROOM-JSONS 10) "versions" {}
                                           "boot" "new-2" "bootAt" 4000 "podIp" "10.0.0.2"
                                           "statuses" [] "overlapsElder" True "stopping" False}
                      :actor None))
  (assert (not (.get in-pod "superseded" False)) in-pod)
  (assert (= (. (.row c.state.workers "node-a") boot) "new-2"))

  ;; 新しい Pod が lease の窓を越えて黙った後は、旧い Pod(10.0.0.1)の世代が REVIVED で今の世代へ戻れる。
  (c.advance (+ (// T.lease-ms 1000) 2))
  (val revived (c.call "POST" "/heartbeat" {"name" "node-a" "provides" K3S "measured" (get ROOM-JSONS 10) "versions" {}
                                            "boot" "old-2" "bootAt" 3000 "podIp" "10.0.0.1"
                                            "statuses" [] "stopping" False}
                       :actor None))
  (assert (not (.get revived "superseded" False)) revived)
  (assert (= (. (.row c.state.workers "node-a") boot) "old-2")))
