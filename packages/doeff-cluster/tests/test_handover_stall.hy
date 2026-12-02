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
(import tests.test_drain [Coord service K3S T])


(defn #^ dict new-beat [#^ Coord c #^ str worker #^ list statuses #^ str [boot "new"]]  ; cannot be a defk: 模擬の世界の method を呼ぶ(状態を進める)
  "今の世代(既定 boot new)の heartbeat(前の世代がまだ走っている間に起きたと名乗る)。"
  (c.call "POST" "/heartbeat" {"name" worker "provides" K3S "measured" (get ROOM-JSONS 10) "versions" {} "boot" boot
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


(defn #^ None hold-both [#^ Coord c #^ int seconds #^ list new-statuses #^ (| list None) [old-jobs None]
                         #^ (| dict None) [ready-body None] #^ str [boot "new"]]  ; cannot be a defk: 模擬の世界の時計と method を進める
  "前の世代と今の世代の両方が lease の内に報告し続ける間に、時計を seconds 秒進める(前の世代が黙れば受け渡しの待ちは外れる)。
   ready-body を渡せば、同じ拍で今の世代の readiness 報告も更新する(windowSeconds の切れを防ぐ)。"
  (setv old (if (is old-jobs None) ["w"] old-jobs))
  (for [_ (range (// seconds 5))]
    (c.advance 5)
    (c.beat "node-a" old :boot "old")
    (when (is-not ready-body None)
      (c.call "POST" "/resources/Service/w/readiness" ready-body :actor None))
    (new-beat c "node-a" new-statuses :boot boot)))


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


(deftest test-a-leaving-generation-whose-job-is-not-taken-over-stalls-after-leaving-started
  ;; 前の世代が leaving=true になった後も、今の世代が退く世代の handoff の job w を受け取れていない(起動 0 回 — statuses が空)まま
  ;; HANDOVER-STALL-MS を越えたら、status.handover.stalled と計器が立ち、blocking に w が載る。待ちの始まりは leaving になった刻で、
  ;; Pod readiness の handoverPending は leaving 後に立たない。
  (<- c (writer-on-old))
  (setv (get c.boots "node-a") "new")
  (val started c.now)
  (val first (new-beat c "node-a" []))
  (assert (get first "handoverPending") first)
  (assert (= (get (handover c "node-a") "sinceMs") started))
  ;; leaving より前に 100 秒進める(leaving の刻が started と別になる)。
  (hold-both c 100 [])
  (val left-at c.now)
  (c.call "POST" "/workers/node-a/drain" {"boot" "old"} :actor "drain@node-a")
  ;; leaving の後は handoverPending が偽のまま(新しい Pod が NotReady に落ちない)。
  (val after-leave (new-beat c "node-a" []))
  (assert (not (.get after-leave "handoverPending" False)) after-leave)
  (assert (get (c.call "GET" "/workers/node-a") "ready"))
  (var h (handover c "node-a"))
  (assert (get h "leaving") h)
  (assert (= (get h "blocking") [{"job" "w" "update" "handoff"}]) h)
  (assert (= (get h "sinceMs") left-at) h)
  (assert (not (get h "stalled")) h)
  ;; started からは上限を越えるが、leaving の刻からは上限の手前 → まだ stalled でない(計器は 0)。
  (hold-both c (- (// HANDOVER-STALL-MS 1000) 30) [])
  (:= h (handover c "node-a"))
  (assert (not (get h "stalled")) h)
  (assert (= (get h "sinceMs") left-at) h)
  (assert (= (get (metric-lines c "doeff_worker_handover_stalled") "doeff_worker_handover_stalled{worker=\"node-a\"}") 0.0))
  ;; leaving の刻から上限を越えた → stalled=true・blocking に w・計器 1。
  (hold-both c 60 [])
  (:= h (handover c "node-a"))
  (assert (and (get h "leaving") (get h "stalled")) h)
  (assert (= (get h "blocking") [{"job" "w" "update" "handoff"}]) h)
  (assert (= (get h "sinceMs") left-at) h)
  (assert (= (get (metric-lines c "doeff_worker_handover_stalled") "doeff_worker_handover_stalled{worker=\"node-a\"}") 1.0))
  (assert (>= (get (metric-lines c "doeff_worker_handover_pending_seconds") "doeff_worker_handover_pending_seconds{worker=\"node-a\"}")
              (/ HANDOVER-STALL-MS 1000)))
  ;; 永続化(durable_kv)を読み直しても leaving になった刻と stalled が保たれる。
  (val kv (! (full-kv c.state)))
  (setv c.state (! (state-from-kv kv c.now)))
  (:= h (handover c "node-a"))
  (assert (and (get h "stalled") (= (get h "sinceMs") left-at)) h)
  ;; leaving_since_ms の欄の前に保存した leaving の行は、始まり不明として blocking のみ載せ、前の世代の次の報告の刻から数える。
  (setv c.state (! (state-from-kv (dfor #(k v) (.items kv)
                                        k (if (.startswith k "superseded/")
                                              (dfor #(f x) (.items v) :if (!= f "leaving_since_ms") f x)
                                              v))
                                  c.now)))
  (val legacy (handover c "node-a"))
  (assert (and (not-in "sinceMs" legacy) (not (get legacy "stalled")) (= (len (get legacy "blocking")) 1)) legacy)
  (c.advance 1)
  (c.beat "node-a" ["w"] :boot "old")
  (assert (= (get (handover c "node-a") "sinceMs") c.now))
  ;; 今の世代が w を起こして Ready になったら、退く世代がまだ残っていても止まりの知らせが消える。
  (val ready-row (| (c.row "node-a" "w") {"instance" "node-a-w-new" "phase" "running" "failures" 0 "lastExitCode" None "detail" ""}))
  (new-beat c "node-a" [ready-row])
  (c.call "POST" "/resources/Service/w/readiness"
          {"worker" "node-a" "pid" 2 "revision" (get ready-row "runningRevision") "instance" "node-a-w-new" "attempt" "1"
           "specHash" (get ready-row "specHash") "placement" (get ready-row "placement") "ready" True "role" "standby"}
          :actor None)
  (:= h (handover c "node-a"))
  (assert (get h "leaving") h)
  (assert (not-in "blocking" h) h)
  (assert (not-in "sinceMs" h) h)
  (assert (not (get h "stalled")) h)
  (assert (not-in "doeff_worker_handover_stalled{worker=\"node-a\"}" (metric-lines c "doeff_worker_handover_stalled"))))


(deftest test-a-leaving-generation-draining-a-long-turn-does-not-stall-once-new-generation-is-ready
  ;; 正常な退き: leaving=true の後に今の世代の process が Ready で、退く世代が走っている長い仕事を
  ;; HANDOVER-STALL-MS を越えて消化している間は、stalled は false のままで blocking も計器も出ない。
  (<- c (writer-on-old))
  (val ready-row (| (c.row "node-a" "w") {"instance" "node-a-w-new" "phase" "running" "failures" 0 "lastExitCode" None "detail" ""}))
  (val ready-body {"worker" "node-a" "pid" 2 "revision" (get ready-row "runningRevision") "instance" "node-a-w-new" "attempt" "1"
                   "specHash" (get ready-row "specHash") "placement" (get ready-row "placement") "ready" True "role" "standby"})
  (setv (get c.boots "node-a") "new")
  (new-beat c "node-a" [ready-row])
  (c.call "POST" "/resources/Service/w/readiness" ready-body :actor None)
  (val settled (new-beat c "node-a" [ready-row]))
  (assert (not (.get settled "handoverPending" False)) settled)
  (c.call "POST" "/workers/node-a/drain" {"boot" "old"} :actor "drain@node-a")
  ;; 退く世代が長い仕事を消化し続け、HANDOVER-STALL-MS を大きく越える(30 分)。
  (hold-both c (+ (// HANDOVER-STALL-MS 1000) 600) [ready-row] :ready-body ready-body)
  (val h (handover c "node-a"))
  (assert (is-not h None) "退く世代が w を動かしている間は status.handover が在る")
  (assert (= (get h "elder") ["w"]) h)
  (assert (get h "leaving") h)
  (assert (not (get h "stalled")) h)
  (assert (not-in "blocking" h) h)
  (assert (not-in "sinceMs" h) h)
  (assert (not-in "doeff_worker_handover_stalled{worker=\"node-a\"}" (metric-lines c "doeff_worker_handover_stalled"))))


(deftest test-a-leaving-recreate-job-stalls-and-a-fresh-generation-does-not-inherit-an-ancient-leaving-start
  ;; 1) recreate の job r が leaving=true の後に HANDOVER-SETTLED-PHASES へ入れず backoff のまま上限を越えると stalled=true。
  ;; 2) その後に新しい第 3 世代が名乗った時は、古い世代の leaving の刻を引き継がず第 3 世代の名乗りの刻から数える。
  (val c (Coord #("node-a")))
  (c.beat "node-a" :boot "old")
  (c.call "POST" "/resources/Service" {"name" "r" "spec" (! (service {"update" "recreate"}))} :expect 201)
  (c.beat "node-a" ["r"] :boot "old")
  (c.advance 1)
  (val old-row (c.row "node-a" "r"))
  (setv (get c.boots "node-a") "new")
  (val stuck {"name" "r" "phase" "backoff" "desiredRevision" (get old-row "desiredRevision") "failures" 2 "lastExitCode" 1
              "detail" "boom"})
  (assert (get (new-beat c "node-a" [stuck]) "handoverPending"))
  (val left-at c.now)
  (c.call "POST" "/workers/node-a/drain" {"boot" "old"} :actor "drain@node-a")
  (assert (not (.get (new-beat c "node-a" [stuck]) "handoverPending" False)))
  (hold-both c (+ (// HANDOVER-STALL-MS 1000) 60) [stuck] :old-jobs ["r"])
  (val hr (handover c "node-a"))
  (assert (and (get hr "leaving") (get hr "stalled")) hr)
  (assert (= (get hr "sinceMs") left-at) hr)
  (assert (= (get hr "blocking") [{"job" "r" "update" "recreate" "phase" "backoff" "failures" 2 "lastExitCode" 1 "detail" "boom"}]) hr)
  (assert (= (get (metric-lines c "doeff_worker_handover_stalled") "doeff_worker_handover_stalled{worker=\"node-a\"}") 1.0))
  ;; 新しい第 3 世代 gen3 が名乗る → 古い left-at を引き継いで即 stalled にならない(起点は gen3 の名乗りの刻)。
  (c.advance 5)
  (val gen3-at c.now)
  (setv (get c.boots "node-a") "gen3")
  (new-beat c "node-a" [] :boot "gen3")
  (val fresh (handover c "node-a"))
  (assert (get fresh "leaving") fresh)
  (assert (not (get fresh "stalled")) fresh)
  (assert (= (get fresh "sinceMs") gen3-at) fresh)
  (assert (= (get (metric-lines c "doeff_worker_handover_stalled") "doeff_worker_handover_stalled{worker=\"node-a\"}") 0.0)))
