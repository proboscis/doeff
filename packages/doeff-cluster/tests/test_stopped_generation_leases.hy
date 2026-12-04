;; 止まった世代の process の担い手(#3770 の続き — 2026-11-05 の node-h): 同じ名の新しい世代は、さらに古い世代がまだ退いている間に起きると
;; 重なりを名乗る(overlapsElder — 起動の script が自分の外のどれかの世代の dir の錠を持たれていると見た)。その名乗りは直前の世代の
;; 終わりの印でない(AL-D2e)ので、名乗りの時には担い手を外さない。直す前は、直前の世代が突然止まっていても(機体の memory の見張りに
;; 殺された)、その process の担い手を外す道がほかに無く、担い手は期限の切れたまま盤の行に残った。行から担い手が外れるのを待つ新しい
;; process の待ち(GET /watch?lease=<名>&vacate=<担い手>)は起きず、その lease を永久に取れなかった(担い手 101 本が 2 時間を越えて残った)。
;; coordinator は、退いた世代が lease の窓(ClusterTiming.lease-ms)を越えて黙った時にその世代を止まったと判じ、その世代の最新の報告の
;; process の担い手を外す(名乗りの 1 回の出来事に結ばない)。生きて報告し続ける退いた世代の担い手は外さず、延長も通す(AL-D2e)。
;;   1 A が退いている間に B が突然止まり、C が重なりを名乗る → B が黙って lease の窓を越えた拍に B の担い手が外れ、vacate の待ちが起きる。
;;     報告し続ける A の担い手は残り、延長も通る。A も後で黙れば、同じ判じで A の担い手も外れる。
;;   2 C の名乗りが B の沈黙の窓より後なら、名乗りの歩の中で外れる。
;;   3 次に起きる刻(tick-due)は、退いた世代の沈黙の窓が切れる刻を数える(静かな区間でも、その刻に起きて外す)。
;;   4・5 退きの寿命を宣言した service(worker より長く生きる)の process の担い手は、世代の黙りでも名乗りでも外さない(file の末の節)。
(require doeff-hy.macros [deftest defk val var <-])
(val MODULE-TAGS {:context "doeff-cluster-test" :role "test"})
(import tests.test_drain [Coord T])
(import tests.test_elder_process [generation-beat])
(import doeff_cluster [http-request])
(import doeff_cluster [lease-holder holder-tokens-prefix])
(import doeff_cluster [ClusterState])
(import dataclasses [replace])
(import doeff_cluster [JobSpec])
(import doeff_cluster._coordinator.intent.cluster_model [ClusterJob])
(import doeff_cluster [tick] doeff_cluster._coordinator.core.api_policy [tick-due])
(import doeff_cluster._shared.intent.due_model [DueAt DueNow DueNever])
(import doeff_cluster._coordinator.intent.cluster_model [Watcher WatchRefusal WatchStep])
(import doeff_cluster._coordinator.core.watch_policy [watch-of settle-watch])

(val LEASE-TTL-MS 30000)
;; A(退いている世代)・B(突然止まる世代)・C(重なりを名乗る新しい世代)の process の行。
(val A-ROWS [{"name" "w" "phase" "running" "pid" 100 "instance" "1-aaa"}])
(val B-ROWS [{"name" "w" "phase" "running" "pid" 200 "instance" "2-bbb"}])
(val C-ROWS [{"name" "w" "phase" "elder-runs"}])


(defk token-of [job instance]
  {:pre [(: job str) (: instance str)] :post [(: % str)] :tags {:context "doeff-cluster-test" :role "entry"}}
  "job の process(世代の名 instance)の子の土台が名乗る最初の token を求めるため(SemaphoreSession.next-token と同じ綴り)。"
  (+ (holder-tokens-prefix (lease-holder job instance)) "1"))


(defn #^ bool leased [#^ Coord c #^ str lock #^ str op #^ str token]  ; cannot be a defk: 模擬の世界の method を呼ぶ(状態を進める)
  "lease lock への操作 op を token で 1 つ当て、答えの ok を返す(期限は LEASE-TTL-MS)。"
  (get (c.call "POST" (+ "/leases/" lock) {"op" op "token" token "permits" 1 "ttlMs" LEASE-TTL-MS} :actor None) "ok"))


(defn #^ tuple holders-of [#^ Coord c #^ str lock]  ; cannot be a defk: 模擬の世界の状態を読む(leased と組で使う)
  "盤の lease lock の行の担い手の token(並べた列 — 行が無ければ空)。"
  (setv row (.row c.state.board (+ "semaphore/" lock)))
  (if (is row None) #() (tuple (sorted (get row.value "holders")))))


(defk vacate-woke [c lock holder]
  {:pre [(: c Coord) (: lock str) (: holder str)] :post [(: % bool)] :tags {:context "doeff-cluster-test" :role "program"}}
  "今の状態で GET /watch?lease=<lock>&vacate=<holder> の待ちを出した時、その歩で起きるかを知るため。"
  (<- request (http-request "GET" "/watch" {"lease" lock "vacate" holder} None))
  (<- watcher (| Watcher WatchRefusal None) (watch-of request c.now T))
  (assert (isinstance watcher Watcher) watcher)
  (<- step WatchStep (settle-watch watcher c.state c.now T))
  (and (is-not step.answer None) step.answer.changed))


(defk elder-retiring-while-b-holds []
  {:pre [] :post [(: % tuple)] :tags {:context "doeff-cluster-test" :role "program"}}
  "A(boot a)が w の process 1-aaa を走らせ、elder-lock を持つ。B(boot b)が A の退いている間に重なりを名乗り、w の process 2-bbb が
   writer-lock を持つ。A は退いた世代として報告を続ける。答え = #(模擬の世界 B の最後の報告の刻)。"
  (val c (Coord #()))
  (generation-beat c "a" A-ROWS)
  (assert (leased c "elder-lock" "claim" (! (token-of "w" "1-aaa"))))
  (c.advance 1)
  (generation-beat c "b" B-ROWS :overlaps True)
  (val heard-b c.now)
  (generation-beat c "a" A-ROWS)
  (assert (leased c "writer-lock" "claim" (! (token-of "w" "2-bbb"))))
  (assert (= (. (.row c.state.workers "node-a") boot) "b"))
  #(c heard-b))


(defk beats-of-a-and-c [c seconds]
  {:pre [(: c Coord) (: seconds int)] :post [(: % (| None))] :tags {:context "doeff-cluster-test" :role "program"}}
  "seconds 秒の間、1 秒ごとに A(退いた世代)と C(今の世代)が報告し、A の process が elder-lock を延ばす(B は黙ったまま)状態へ進めるため。"
  (val token (! (token-of "w" "1-aaa")))
  (for [_ (range seconds)]
    (c.advance 1)
    (generation-beat c "a" A-ROWS)
    (generation-beat c "c" C-ROWS :overlaps True)
    (assert (leased c "elder-lock" "renew" token) "報告を続ける退いた世代の process の延長は通る"))
  None)


(deftest test-a-suddenly-stopped-generation-loses-its-holders-once-silent-even-when-the-successor-overlaps-an-older-one
  ;; 失敗ケース(2026-11-05 07:51 JST の node-h): B が突然止まった後、C が A の退いている間に重なりを名乗る。直す前は B の担い手が
  ;; 期限の切れたまま行に残り、C の process の vacate の待ちが起きなかった。
  (<- #(c _) tuple (elder-retiring-while-b-holds))
  (c.advance 1)
  ;; B は止まった(以後報告しない)。C が名乗る — B の最後の報告から lease の窓の内。
  (generation-beat c "c" C-ROWS :overlaps True)
  (assert (= (. (.row c.state.workers "node-a") boot) "c"))
  (assert (= (holders-of c "writer-lock") #((! (token-of "w" "2-bbb")))) "名乗りの時はまだ外さない(B の沈黙が窓の内)")
  (assert (not (! (vacate-woke c "writer-lock" (lease-holder "w" "3-ccc")))))
  ;; B の沈黙が lease の窓を越えるまで A と C が報告を続ける。
  (! (beats-of-a-and-c c (+ (// T.lease-ms 1000) 2)))
  (assert (= (holders-of c "writer-lock") #()) #("止まった B の process の担い手が外れる" (holders-of c "writer-lock")))
  (assert (! (vacate-woke c "writer-lock" (lease-holder "w" "3-ccc"))) "C の process の vacate の待ちが起きる")
  (assert (= (holders-of c "elder-lock") #((! (token-of "w" "1-aaa")))) "報告を続ける A の担い手は残る")
  (assert (leased c "writer-lock" "claim" (! (token-of "w" "3-ccc"))) "C の process が取れる")
  ;; A も突然止まる: A の沈黙が窓を越えれば、同じ判じで A の担い手も外れる。
  (for [_ (range (+ (// T.lease-ms 1000) 2))]
    (c.advance 1)
    (generation-beat c "c" C-ROWS :overlaps True))
  (assert (= (holders-of c "elder-lock") #()) #("止まった A の process の担い手も外れる" (holders-of c "elder-lock")))
  (assert (= (holders-of c "writer-lock") #((! (token-of "w" "3-ccc")))) "今の世代 C の担い手は外さない"))


(deftest test-a-successor-naming-after-the-silence-window-frees-the-stopped-generation-holders-in-the-same-step
  ;; C が B の沈黙の窓より後に名乗れば、名乗りの歩の調停で外れる(次の拍を待たない)。
  (<- #(c _) tuple (elder-retiring-while-b-holds))
  (for [_ (range (+ (// T.lease-ms 1000) 2))]
    (+= c.now 1000)
    (generation-beat c "a" A-ROWS))
  (generation-beat c "c" C-ROWS :overlaps True)
  (assert (= (holders-of c "writer-lock") #()) (holders-of c "writer-lock"))
  (assert (= (holders-of c "elder-lock") #((! (token-of "w" "1-aaa")))) "報告を続ける A の担い手は残る"))


(deftest test-the-next-wake-counts-the-silence-window-of-a-retired-generation
  ;; 静かな区間(要求の無い間)でも、退いた世代の沈黙の窓が切れる刻に起きて外す: tick-due はその刻を答える。
  (<- #(c heard-b) tuple (elder-retiring-while-b-holds))
  (c.advance 1)
  (generation-beat c "c" C-ROWS :overlaps True)
  (<- due (| DueAt DueNow DueNever) (tick-due c.state c.now T))
  (assert (isinstance due DueAt) due)
  (assert (<= due.at (+ heard-b T.lease-ms 1)) #(due heard-b))
  (setv c.now (+ heard-b T.lease-ms 1))
  (<- ticked ClusterState (tick c.state c.now T))
  (setv c.state ticked)
  (assert (= (holders-of c "writer-lock") #()) (holders-of c "writer-lock")))


;; 世代より長く生きる process(2026-11-19 の本番): 退きの寿命を宣言した handoff の service(job_rules.outlives-worker)は、worker の process が
;; 消えても止まらず、自分で lease を延ばし続ける。その世代の黙り(sweep-stopped-generations)や次の世代の名乗り(board-without-generation-holders)
;; でその process の担い手を外すと、延長が lost と答えられ、生きている process の仕事が切れた(黙りの約 38 秒後に担い手が一斉に外れた)。
;; 直した後は、その job の process の担い手は外さず、延長が絶えた後は担い手自身の期限で外れる。
;;   4 B が黙っても、自分で延ばし続ける B の process(寿命を宣言した service)の担い手は残り、延長が通る。延長が絶えれば期限で外れて C が取れる。
;;   5 重なりを名乗らない新しい世代の名乗りでも、寿命を宣言した service の前の世代の process の担い手は外さない(宣言しない job は今まで通り外す)。

(defk outliving-declared [c]
  {:pre [(: c Coord)] :post [(: % None)] :tags {:context "doeff-cluster-test" :role "entry"}}
  "w を退きの寿命を宣言した handoff の service(worker より長く生きる job)として宣言した状態へ進めるため。"
  (setv c.state (replace c.state :jobs #((ClusterJob (JobSpec "w" "m" #() "rev" :handoff True :retired-ms 600000) :peak-mib 200 :settle-mib 100))))
  None)


(deftest test-a-silent-generation-keeps-the-holders-of-a-service-that-outlives-the-worker
  ;; 失敗ケース: 直す前は B の沈黙が窓を越えた拍に、自分で延ばしている B の process の担い手が外れ、延長が lost と答えられた。
  (<- #(c _) tuple (elder-retiring-while-b-holds))
  (! (outliving-declared c))
  (val b-token (! (token-of "w" "2-bbb")))
  (c.advance 1)
  (generation-beat c "c" C-ROWS :overlaps True)
  (for [_ (range (+ (// T.lease-ms 1000) 2))]
    (c.advance 1)
    (generation-beat c "a" A-ROWS)
    (generation-beat c "c" C-ROWS :overlaps True)
    (assert (leased c "writer-lock" "renew" b-token) "worker の消えた後も自分で延ばす process の延長は通る"))
  (assert (= (holders-of c "writer-lock") #(b-token)) #("B の沈黙で寿命を宣言した service の担い手を外さない" (holders-of c "writer-lock")))
  (assert (not (leased c "writer-lock" "claim" (! (token-of "w" "3-ccc")))) "B の process が持つ間は C の process は取れない")
  ;; B の process が止まる(延長が絶える): 担い手は自分の期限で外れ、C の process が取れる。
  (for [_ (range (+ (// LEASE-TTL-MS 1000) 2))]
    (c.advance 1)
    (generation-beat c "c" C-ROWS :overlaps True))
  (assert (not (leased c "writer-lock" "renew" b-token)) "期限の切れた担い手の延長は通らない")
  (assert (leased c "writer-lock" "claim" (! (token-of "w" "3-ccc"))) "延長の絶えた担い手は期限で外れ、C の process が取れる"))


(deftest test-a-new-generation-keeps-only-the-holders-of-a-service-that-outlives-the-worker
  ;; 重なりを名乗らない新しい世代 B の名乗り(前の世代 A の終わりの印)で、宣言しない job の担い手は今まで通り外し、寿命を宣言した
  ;; service の担い手は残す。
  (for [#(declared kept) #(#(False #()) #(True #("held")))]
    (val c (Coord #()))
    (when declared (! (outliving-declared c)))
    (generation-beat c "a" A-ROWS)
    (val a-token (! (token-of "w" "1-aaa")))
    (assert (leased c "elder-lock" "claim" a-token))
    (c.advance 1)
    (generation-beat c "b" B-ROWS)
    (assert (= (. (.row c.state.workers "node-a") boot) "b"))
    (val holders (holders-of c "elder-lock"))
    (assert (= (if holders #("held") #()) kept) #(declared holders))
    (assert (= (leased c "elder-lock" "renew" a-token) declared) #(declared "延長は寿命を宣言した service の process だけ通る"))))
