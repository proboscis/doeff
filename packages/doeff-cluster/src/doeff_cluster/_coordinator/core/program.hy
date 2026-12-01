;;; coordinator の調停ループの Program(層 core — #2022 で doeff_cluster/_coordinator.hy から移した)。
;;; 起動の入口(state の読み・handler の組・main)は doeff_cluster/_coordinator/entry/main.hy。
;;;
;;; doeff worker の coordinator(実験)。資源(Service・Worker・Task・Rollout)と盤を持ち、生きている worker へ割り当てる。
;;;
;;; HTTP(資源の口の詳細は api_policy.hy の冒頭):
;;;   GET/POST/PUT/DELETE /resources/<Kind>[/<名>]   資源ごとの compare-and-set(書きは X-Actor が要る)
;;;   POST   /resources/Service/<名>/readiness       service の ReportReady(送り手の process の世代つき)
;;;   POST   /resources/Service/<名>/metrics         service の ReportMetrics(同じ)
;;;   GET    /metrics                                今動いている process の計器(Prometheus の text・label service・worker)
;;;   GET    /events                                 出来事の記録(誰が・いつ・何を・前後の版)
;;;   PUT    /jobs          旧い口。資源ごとの compare-and-set に写す(一覧に無い Service は消さない)
;;;   POST   /heartbeat     worker の生存と状態 {name, provides, exclusive, versions, statuses, measured, …} → {"jobs": […], "tasks": […], "timing": …}
;;;   GET    /state         宣言・worker・割り当て・task・各 worker の最新の状態・直近の出来事
;;;   GET    /watch?after=<版>&timeoutSeconds=<秒>[&worker=<名>&boot=<世代>]
;;;                           版(state の revision)が after と違うようになるか期限(10 秒まで)まで待って {"revision" "changed"} を返す
;;;                           (watch_policy — worker を名指せば、その worker の heartbeat の返事が変わる時だけ起きる・#1933)
;;;   GET    /board?prefix=[&withVersions=1]   盤の行(鍵が prefix で始まる物)
;;;   PUT    /board/<鍵>     {"value": …, "expect"?: …, "expectVersion"?: …} compare-and-set。合わなければ 409
;;;   POST   /tasks · GET /tasks/<id> · DELETE /tasks/<id>   task を出す・問い合わせる(lease を延ばす)・落とす
;;;   POST   /tasks/<id>/result   task の子 process が終わる前に直に届ける結果(届かなければ worker の heartbeat が運ぶ — #1387)
;;;   PUT /detached/<key> · GET /detached/<key> · POST /detached/<key>/cancel · POST /detached/<key>/retarget · DELETE /detached/<key>
;;;                           切り離した task を送る(job id で冪等)・読む(lease に触らない)・取り消す・待っている task の置き先を替える・
;;;                           保持を解く(detached_policy)
;;;   GET    /livez · /readyz   k8s の probe。調停ループを通さず、HTTP の受付(handler)が受付の箱の待ちの様子だけで答える
;;;                             (probe-verdict — 待つと定めた刻までの待ちは止まりと数えない・#3865)。fsync・k8s の API の読みで
;;;                             ループが数秒遅れても落ちない(2026-09-25)。
;;;
;;; 形: 調停ループは doeff の Program(run-coordinator)。要求が無い間は、次の期限(wake_policy.next-wake)か要求か停止の合図まで
;;; 受付を 1 本で待つ(1 秒ごとに起きない・#3865)。並んでいる要求をまとめて受け(NextRequests)、純粋な判断
;;; (api_policy.respond / tick / plan-rollouts)で 1 件ずつ次の状態と返事を導き、まとまりの変化を 1 回で永続化してから
;;; (SaveState — 答え手の protocol が KV の差分に綴り、追記の log に 1 行・fsync 1 回)全員に返事をする(Reply)— group commit。返事を済ませた書き(版の番号を含む)は
;;; coordinator が落ちても消えない。永続化に失敗したら返事をせずに落ちる(送り手には失敗として見える)。
;;; k8s の Deployment と Node の見張り(FollowDeployments・FollowNodes — 時間で読みに行かず、変化の出来事で受付の箱が起きる・#3868・
;;; #4070)と台数の変更(ScaleDeployment)も effect。job の Service の振り先(EndpointSlice — 見張りは FollowJobServices・書きは
;;; ApplyEndpointSlice・判断は endpoints_policy)は、歩の返事を置いた後に揃える(endpoints-tick — k8s の API の待ちで返事を遅らせない)。
;;; I/O は handler の中だけ。
(require doeff-hy.macros [defk <- val var])
(require doeff-hy.record [defrecord])
(val MODULE-TAGS {:context "coordinator" :role "program"})
(import dataclasses [dataclass])  ; defrecord の展開が名指す
(import dataclasses [replace])
(import doeff_time [GetMonotonic])
(import doeff_cluster._shared.core.clock [now-epoch-ms datetime-of-epoch-ms monotonic-ms-of])
(import doeff_cluster._shared.intent.protocol [ClusterTiming NextRequests Reply CoordinatorStopRequested ServiceReached Request])
(import doeff_cluster._coordinator.intent.cluster_model [ClusterState ErrorReply ClusterNaming SaveState Fault CoordinatorFault Watcher WatchRefusal WatchAnswer WatchStep
                                                       DeploymentUnreadable NodeLabelsUnreadable JobServicesUnreadable SliceWritten SliceRefused])
(import doeff_cluster._coordinator.core.watch_policy [watch-of settle-watch watch-answer-body])
(import doeff_cluster._coordinator.core.cluster_policy [nodes-to-follow with-derived-capabilities])
(import doeff_cluster._coordinator.core.api_policy [respond tick plan-rollouts deployments-to-follow scale-service record-action mark-alive stamp-alive ROLLOUT-ACTOR
                                                   stall-of clocks-shifted unreached-shifted INGRESS-STALL-MIN-WORKERS ingress-stall-of ingress-shifted])
(import doeff_cluster._coordinator.intent.due_model [StepPace Stall IngressPause IngressStall])
(import doeff_cluster._coordinator.core.resource_policy [stamp])
(import doeff_cluster._coordinator.intent.request_bodies [ReadBody BodyUnreadable HeartbeatBody])
(import doeff_cluster._coordinator.intent.kube_model [ScaleDeployment AnnotateDeployment KubeUnavailable FollowDeployments FollowNodes
                                                    FollowJobServices ApplyEndpointSlice])
(import doeff_cluster._coordinator.core.endpoints_policy [wanted-slices due-slices slice-writes slice-line slice-key])
(import doeff_core_effects [slog])
(import doeff_core_effects [Spawn])
(import doeff_events [Publish NoticeSent NoticeGapMarked NoticeDropped])
(import doeff_cluster._coordinator.core.cluster_policy [liveness-moves liveness-now note-liveness])
(import doeff_cluster._shared.intent.due_model [DueAt DueNow DueNever])
(import doeff_cluster._coordinator.core.wake_policy [next-wake after-step wait-seconds planned-wake-ms count-unsettled])
(import doeff_cluster._coordinator.core.detached_policy [outbox-noted queued-noticed])
(import doeff_cluster._coordinator.core.task_claims [claims-noted families-noted])



;; --- 調停ループ(Program) -------------------------------------------------------------

;; heartbeat の返事の遅れの行の名と閾(2026-10-07 — 名 + 欄 at = 返事を置き終えた時刻(ISO)・worker = 送り手の worker の名・
;; elapsed-ms = 受付の箱に並んでから返事を置き終えるまでの ms・slowest = いちばん長かった区間の名・slowest-ms = その区間の ms)。
;; 閾は worker の拍の遅れの線(worker/core/program の TICK-LAG-MS)と同じ 5 秒で、生死の lease(10 秒)の手前で名指す。
;; 実例: 2026-10-07 13:16〜13:18 JST に worker の heartbeat の往復が 5.8 秒かかり、coordinator の生死の表で live が瞬いたが、
;; coordinator の log には遅れの行が無く、遅れが coordinator の側か網かを分けられなかった。
(val HEARTBEAT-LAG-LOG "coordinator: heartbeat の返事の遅れ")
(val HEARTBEAT-LAG-MS 5000)
;; 区間の名: Inbox = 受付の箱に並んでから取られるまで(前の歩でループが止まっていた待ち — 受付の箱が単調な時計で測る)・Respond = 歩の頭の
;; 調停と、まとまりの要求全部の判断・Rollout = Rollout の歩(k8s の台数の書きを含む — 走らなかった歩は 0)・SaveState = 生存の印と
;; 保存(fsync)・Reply = 返事を置くまで。区間の長さは単調な時計(GetMonotonic)の差で計る(壁の時計は NTP などで
;; 戻る・進むので、差が負や偽の長さになり、遅れの行が出ない・いちばん長い区間と別の区間を名指す・速い歩を遅いと名指す。worker の拍の
;; 遅れの計り #3825 と同じ)。壁の時計は歩の判断の now と、行を出す時の at だけ。単調な時計は要求を取った歩の頭と、heartbeat の在る歩でだけ
;; 要求の判断の後・Rollout の後(走った時)・保存の後・返事の後に読む(要求の無い歩は読まない)。計りだけの読みは GetMonotonic を直に出す
;; (worker の拍の遅れの計りと同じ)。


(defrecord StepMarks
  "要求を取った歩で読んだ単調な時計の読み(ms — 差だけが意味を持つ。起点は handler の定めで、刻を他と並べない): taken = 要求を取った刻
   (歩の頭)・judged = 要求の判断の後・rolled = Rollout の歩の後(走らなければ judged)・saved = 保存の後・replied = 返事を置き終えた後。"
  (#^ int taken)
  (#^ int judged)
  (#^ int rolled)
  (#^ int saved)
  (#^ int replied))


(defrecord LagSpan
  "返事までの区間 1 つ: name = 区間の名・ms = 長さ。"
  (#^ str name)
  (#^ int ms))


(defrecord HeardBeat
  "歩で返事を置く heartbeat 1 つ: worker = 送り手の worker の名・queued-ms = 受付の箱に並んでから取られるまでの ms。"
  (#^ str worker)
  (#^ int queued-ms))


(defrecord HeartbeatLag
  "heartbeat の返事の遅れの行の欄: elapsed-ms = 受付の箱に並んでから返事を置き終えるまで・slowest = いちばん長い区間の名・
   slowest-ms = その長さ。"
  (#^ int elapsed-ms)
  (#^ str slowest)
  (#^ int slowest-ms))


(defk heartbeat-lag [marks queued-ms]
  {:pre [(: marks StepMarks) (: queued-ms int)] :post [(: % HeartbeatLag)] :tags {:context "coordinator" :role "judgment"}}
  "歩で読んだ単調な時計の読みと、その heartbeat が受付の箱に並んだ ms から、遅れの行の欄(経過と、いちばん長い区間の名と長さ)を導くため。
   長さが並んだら先の区間を名指す。"
  (val spans #((LagSpan :name "Inbox" :ms queued-ms)
               (LagSpan :name "Respond" :ms (- marks.judged marks.taken))
               (LagSpan :name "Rollout" :ms (- marks.rolled marks.judged))
               (LagSpan :name "SaveState" :ms (- marks.saved marks.rolled))
               (LagSpan :name "Reply" :ms (- marks.replied marks.saved))))
  (val longest (max spans :key (fn [span] span.ms)))
  (HeartbeatLag :elapsed-ms (+ queued-ms (- marks.replied marks.taken)) :slowest longest.name :slowest-ms longest.ms))


(defk lap-ms [measuring]
  {:pre [(: measuring bool)] :post [(: % int)] :tags {:context "coordinator" :role "program"}}
  "要求を取った歩でだけ、区間の切れ目の単調な時計の読み(ms)を読むため。measuring が偽なら時刻を読まずに 0(要求の無い歩・heartbeat の
   無い歩に時刻の effect を足さない)。"
  (if measuring
      (do (<- at float (GetMonotonic))
          (monotonic-ms-of at))
      0))


(defk note-heartbeat-lags [heard marks]
  {:pre [(: heard tuple) (: marks StepMarks)] :post [(: % int)] :tags {:context "coordinator" :role "program"}}
  "歩で返事を置いた heartbeat のうち、受付の箱に並んでから返事を置き終えるまでが HEARTBEAT-LAG-MS を越えた物ごとに、時刻(ISO)・
   worker の名・かかった ms・いちばん長い区間の名を 1 行で log に出すため(遅れが coordinator の側か網かを分ける材料)。
   heard = HeardBeat の tuple。答え = 出した行の数。区間は単調な時計の読みの差で計り、行の時刻 at だけは、他の log と並べる壁の時計を
   行を出す時に読む(返事を置き終えた直後 — 行が出ない歩に壁の時計の読みを足さない)。"
  (var noted 0)
  (for [beat heard]
    (when (> (+ beat.queued-ms (- marks.replied marks.taken)) HEARTBEAT-LAG-MS)
      (<- lag HeartbeatLag (heartbeat-lag marks beat.queued-ms))
      (<- wall int (now-epoch-ms))
      (<- (slog HEARTBEAT-LAG-LOG :level "info" :at (.isoformat (datetime-of-epoch-ms wall)) :worker beat.worker
                :elapsed-ms lag.elapsed-ms :slowest lag.slowest :slowest-ms lag.slowest-ms))
      (:= noted (+ noted 1))))
  noted)


(defk deployment-observations [state now]
  {:pre [(: state ClusterState) (: now int)] :post [(: % tuple)] :tags {:context "coordinator" :role "program"}}
  "Rollout の判断が観測を要る Deployment(api_policy.deployments-to-follow)を見張り、前の歩の後に見張りが伝えた変化を待たずに受け取る
   ため(#3868 — 時間で読みに行かない。変化の刻に見張りが受付の箱を起こす)。答え = 観測の表への書き(変わった Deployment だけ)。
   見張りが届かない・断られた Deployment は読めなかった観測になり(Rollout は Unknown)、その理由を 1 行出す(同じ理由は続けて伝わらない
   ので、変わった時に 1 度)。見張る相手が無い歩でも見張りを揃える(相手から外れた Deployment の見張りを止める)。"
  (<- deployments tuple (deployments-to-follow state))
  (<- writes tuple (FollowDeployments :keys deployments :now-ms now))
  (for [write writes]
    (when (isinstance write.value DeploymentUnreadable)
      (<- (slog (.format "coordinator: k8s の Deployment {} を見張れない — {}(Rollout はこの相手を Unknown と扱う)"
                         write.key write.value.error)))))
  writes)


(defk node-observations [state now]
  {:pre [(: state ClusterState) (: now int)] :post [(: % tuple)] :tags {:context "coordinator" :role "program"}}
  "worker の置かれた node(cluster_policy.nodes-to-follow)を見張り、前の歩の後に見張りが伝えた label の変化を待たずに受け取るため
   (#4070 — 時間で読みに行かない。変化の刻に見張りが受付の箱を起こす)。答え = 観測の表への書き(変わった node だけ)。見張りが
   届かない・断られた・消された node は読めなかった観測になり(その node の worker は前に導いた能力を保つ)、その理由を 1 行出す(同じ
   理由は続けて伝わらないので、変わった時に 1 度)。見張る node が無い歩でも見張りを揃える(worker の居なくなった node の見張りを止める)。"
  (<- nodes tuple (nodes-to-follow state))
  (<- writes tuple (FollowNodes :names nodes :now-ms now))
  (for [write writes]
    (when (isinstance write.value NodeLabelsUnreadable)
      (<- (slog (.format "coordinator: k8s の Node {} を見張れない — {}(その node の worker は前に導いた能力を保つ)"
                         write.key write.value.error)))))
  writes)


(defk rollout-tick [state timing naming now]
  {:pre [(: state ClusterState) (: timing ClusterTiming) (: naming ClusterNaming) (: now int)] :post [(: % ClusterState)]}
  ;; 1. k8s の観測(Rollout の相手の Deployment の見張り・能力の導出の node の label — 改訂 1 の I)を、調停ループを止めずに受け取る
  ;;    (#2807・#3868)。
  (<- deployment-writes tuple (deployment-observations state now))
  (<- node-writes tuple (node-observations state now))
  ;; 観測は ClusterState.observations の表へ書く(版の比べと保存の差分の外 — #2728)。
  (val seen state.observations)
  (val observed (replace seen :deployments (.with-writes seen.deployments deployment-writes)
                              :nodes (.with-writes seen.nodes node-writes)))
  (val before (with-derived-capabilities (replace state :observations observed) naming.node-capabilities))
  ;; 2. 純粋な判断で段を進め、action を出す。
  (setv #(planned actions) (! (plan-rollouts before now timing naming)))
  (var current (stamp before planned ROLLOUT-ACTOR now timing))
  ;; 3. action を実行する。Service の台数は状態の書き換え(送り手 = rollout/<名>)、Deployment は k8s の API。
  (for [action actions]
    (setv target (.get action "target") who (+ "rollout/" (get action "rollout")))
    (cond
      (and target (= target.kind "Service"))
        (do (setv scaled (record-action (scale-service current target.name (get action "replicas")) action True None now))
            (:= current (stamp current scaled who now timing)))
      (= (get action "op") "scale")
        (try
          (<- written int (ScaleDeployment target.namespace target.name (get action "replicas")
                                           :dry-run target.dry-run))
          (:= current (stamp current (record-action current action True None now written) who now timing))
          (except [error KubeUnavailable]
            (:= current (stamp current (record-action current action False (str error) now) who now timing))))
      (= (get action "op") "annotate")
        (try
          (<- (AnnotateDeployment (get action "namespace") (get action "name") (get action "annotations")))
          (:= current (stamp current (record-action current action True None now) who now timing))
          (except [error KubeUnavailable]
            (:= current (stamp current (record-action current action False (str error) now) who now timing))))))
  current)


(defk endpoints-tick [state timing naming now]
  {:pre [(: state ClusterState) (: timing ClusterTiming) (: naming ClusterNaming) (: now int)] :post [(: % ClusterState)]
   :tags {:context "coordinator" :role "program"}}
  "job の Service の振り先(EndpointSlice — core/endpoints_policy の頭の註)を揃えるため: 名乗りの namespace の job の Service の一覧を
   見張り(FollowJobServices — 変わった namespace だけ受け取る)、今の振り先の slice のうち書く物を当てる(ApplyEndpointSlice)。書いた・
   書けなかった結末は観測の表 endpoint-slices に置く(保存しない — 起き直した coordinator は settled-from の後に書き直す)。振り先が
   変わった slice と書けなかった slice は 1 行出す(同じ振り先の書き直しは出さない)。読めない namespace は理由を 1 行出す(同じ理由は
   続けて伝わらないので、変わった時に 1 度)。"
  (<- service-writes tuple (FollowJobServices :namespaces naming.job-service-namespaces :now-ms now))
  (for [write service-writes]
    (when (isinstance write.value JobServicesUnreadable)
      (<- (slog (.format "coordinator: k8s の namespace {} の job の Service を見張れない — {}(その namespace の振り先は書き直さない)"
                         write.key write.value.error)))))
  (val seen state.observations)
  (val observed (if service-writes
                    (replace state :observations (replace seen :job-services (.with-writes seen.job-services service-writes)))
                    state))
  (<- wanted tuple (wanted-slices observed now timing))
  (<- due tuple (due-slices observed wanted now))
  (var outcomes #())
  (for [slice due]
    (<- key str (slice-key slice.namespace slice.service))
    (val prior (.row observed.observations.endpoint-slices key))
    (try
      (<- (ApplyEndpointSlice slice))
      (:= outcomes (+ outcomes #((SliceWritten :slice slice :at now))))
      (when (or (is prior None) (isinstance prior SliceRefused) (!= prior.slice slice))
        (<- line str (slice-line (SliceWritten :slice slice :at now)))
        (<- (slog line)))
      (except [error KubeUnavailable]
        (val refused (SliceRefused :slice slice :error (str error) :at now))
        (:= outcomes (+ outcomes #(refused)))
        (<- line str (slice-line refused))
        (<- (slog line)))))
  (<- writes tuple (slice-writes observed outcomes))
  (if writes
      (replace observed :observations (replace observed.observations
                                               :endpoint-slices (.with-writes observed.observations.endpoint-slices writes)))
      observed))


(defk fault-reply [fault]
  {:pre [(: fault Fault)] :post [(: % ErrorReply)] :tags {:context "coordinator" :role "judgment"}}
  ;; coordinator の中の欠陥(api_policy.respond が 500 の Fault で返した例外)を log に 1 行出し、送り手に見せる本文を返す — 本文は
  ;; 送り手の誤りでないことを名乗る(#1024 — #1005 では中の TypeError が 400 に畳まれ、log にも出なかった)。
  (<- (CoordinatorFault fault))
  (ErrorReply :message (.format "coordinator の中の欠陥: {}: {}({})" fault.error-type fault.message fault.where) :fault True))


(defk readable-body [request]
  {:pre [(: request Request)] :post [(: % "道の本文の型の値か BodyUnreadable")] :tags {:context "coordinator" :role "program"}}
  "要求 1 件の本文を道の型に読むため(ReadBody)。読みの中で上がった例外は値 BodyUnreadable にして返し、判断 respond の欠陥の囲みで
   400 か 500 かを決めさせる — 本文の読みは判断の囲みの外(#2445)なので、ここで値にしないと 1 件の要求の欠陥が調停ループの外まで抜け、
   coordinator の process ごと落ちる(#2796)。"
  (try
    (<- body (ReadBody request))
    body
    (except [error Exception]
      (BodyUnreadable :error error))))


(defk request-reply [state request now timing [settled False]]
  {:pre [(: state ClusterState) (: request Request) (: now int) (: timing ClusterTiming) (: settled bool)] :post [(: % tuple)]
   :tags {:context "coordinator" :role "program"}}
  ;; 版の変化を待つ読み(GET /watch)でない要求 1 件に答えるため: 判断(api_policy.respond)で次の状態と返事を導き、中の欠陥は log に
  ;; 1 行出して送り手に見せる本文にする。答え = #(次の状態 status 本文 heartbeat の送り手の名か None)— 名は返事の遅れの計り
  ;; (note-heartbeat-lags)が名指す worker(本文を heartbeat の型に読めた要求だけ)。
  ;; 本文は道の型に解いてから判断に渡す(答え手 = coordinator/protocol/request_bodies — #2445)。
  (<- read-body (readable-body request))
  (val sender (if (isinstance read-body HeartbeatBody) read-body.name None))
  ;; settled = state が同じ now で調停済み(coordinator-step が拍の頭の tick の答えのままの時に渡す)— 静かな heartbeat の早道の前提(#2655)。
  (<- result tuple (respond state request now timing read-body :settled settled))
  (val body (get result 2))
  (if (isinstance body Fault)
      (do (<- fault-body ErrorReply (fault-reply body))
          #((get result 0) (get result 1) fault-body sender))
      #(#* result sender)))


;; process の中の止まりの行の名(2026-10-16 — 名 + 欄 at = 止まりを見つけた歩の刻(ISO)・gap-ms = 経過に
;; 数えなかった長さ・busy-ms = 前の歩の長さ・overslept-ms = 予定の起きる刻からの寝過ごし)。機体ごとの止まり(2026-10-13 の node-a)の
;; 後に、coordinator が止まっていた事と、その長さだけ worker の沈黙・task の lease・Rollout の期限をずらした事を log から読めるように
;; する。保存の詰まり(busy-ms が大きい)と機体の止まり(overslept-ms が大きい)を読み分け、歩ごとに続けば止まりが続いていると分かる。
(val STALL-LOG "coordinator: 止まっていた長さを経過に数えない")


(defk stall-resumed [state now stall]
  {:pre [(: state ClusterState) (: now int) (: stall (| Stall None))] :post [(: % ClusterState)] :tags {:context "coordinator" :role "program"}}
  "coordinator が process の中で止まっていた(api_policy.stall-of の答え stall)なら、その長さを経過・沈黙に数えないように時計をずらし
   (起き直しと同じ api_policy.clocks-shifted)、1 行の log を出すため — 止まりの直後の歩で、止まる前に生きていた worker を lease 切れに
   数えない。止まっていなければ(None)同じ状態。"
  (if (is stall None)
      state
      (do (<- (slog STALL-LOG :level "info" :at (.isoformat (datetime-of-epoch-ms now)) :gap-ms stall.gap-ms :busy-ms stall.busy-ms
                    :overslept-ms stall.overslept-ms))
          (<- shifted ClusterState (clocks-shifted state now stall.gap-ms))
          shifted)))


;; 受けの止まりの行の名(2026-12-01 — 名 + 欄 at = 止まりを見つけた歩の刻(ISO)・quiet-ms = 生きた worker のどれからも
;; heartbeat が届いていない長さ・gap-ms = この歩で経過に数えなかった長さ・workers = 黙っていた生きた worker の数)。
(val INGRESS-STALL-LOG "coordinator: 受けの止まりで全 worker から届かない長さを経過に数えない")


(defk ingress-stall-resumed [state now timing pause has-heartbeat]
  {:pre [(: state ClusterState) (: now int) (: timing ClusterTiming)
         (: pause (| IngressPause None)) (: has-heartbeat bool)]
   :post [(: % tuple)] :tags {:context "coordinator" :role "program"}}
  "全部の生きた worker から heartbeat が届かない受けの止まり(api_policy.ingress-stall-of)なら、その長さを経過・沈黙に数えないように
   時計をずらし(api_policy.ingress-shifted)、1 行の log を出して #(ずらした状態 次の IngressPause ずらしたか) を返すため。"
  (<- stall (| IngressStall None) (ingress-stall-of state now timing pause has-heartbeat))
  (if (is stall None)
      #(state pause False)
      (do (<- (slog INGRESS-STALL-LOG :level "info" :at (.isoformat (datetime-of-epoch-ms now))
                    :quiet-ms stall.quiet-ms :gap-ms stall.gap-ms :workers stall.workers))
          (<- shifted ClusterState (ingress-shifted state now stall.gap-ms timing))
          #(shifted (IngressPause :since-ms stall.since-ms :shifted-ms now) True))))



;; 起き直しの後、worker から届くまでの長さを経過に数えなかった事の行の名(2026-10-21 — 名 + 欄 at = 数えるのを
;; 止めた歩の刻(ISO)・waited-ms = 読み直しからその歩までの長さ・by = 止めた訳(heartbeat = 最初の heartbeat を受けた・limit = 待ちの
;; 上限 api_policy.REACH-WAIT-MS を越えた)。配備の後に、Service に載るまでの長さと、その間に誰も消えたと数えなかった事を log から読む。
(val REACH-LOG "coordinator: 起き直しの後、worker から届くまでを経過に数えなかった")


(defk reach-resumed [state now]
  {:pre [(: state ClusterState) (: now int)] :post [(: % ClusterState)] :tags {:context "coordinator" :role "program"}}
  "起き直しの後まだ heartbeat を受けていない間なら、その長さを経過・沈黙に数えないように時計をずらし(api_policy.unreached-shifted)、
   待ちの上限を越えて数え始めた歩で 1 行の log を出すため。受けた後なら同じ状態。"
  (<- shifted ClusterState (unreached-shifted state now))
  (when (and (is-not state.unreached-ms None) (is shifted.unreached-ms None))
    (<- (slog REACH-LOG :level "info" :at (.isoformat (datetime-of-epoch-ms now)) :waited-ms (- now state.started-ms) :by "limit")))
  shifted)


(defk reach-noted [state now heard reached]
  {:pre [(: state ClusterState) (: now int) (: heard bool) (: reached bool)] :post [(: % ClusterState)] :tags {:context "coordinator" :role "program"}}
  "起き直しの後まだ届いていない間に、この歩で heartbeat を受けた(heard)か、外から接続を受けた(reached — ServiceReached: Pod が Ready に
   なり Service に載った印)なら、以後は従来どおり経過を数える状態にし、1 行の log を出すため。それ以外は同じ状態。
   接続を証拠にするのは、worker が死んでいる時に heartbeat を待ち続けない(死んだ worker を生きていると答えない・置き先にも選ばない —
   architecture.hy の条 L1・L2)ため: Service に載った後は、生きた worker は lease の内に届く。"
  (if (or (is state.unreached-ms None) (not (or heard reached)))
      state
      (do (<- (slog REACH-LOG :level "info" :at (.isoformat (datetime-of-epoch-ms now)) :waited-ms (- now state.started-ms)
                    :by (if heard "heartbeat" "service")))
          (replace state :unreached-ms None))))


(defk announce-liveness [events]
  {:pre [(: events tuple)] :post [(: % int)] :tags {:context "coordinator" :role "program"}}
  "worker の生死の出来事(WorkerGone・WorkerBack — #3864)を process の外へ出すため。届かなかった物は doeff-events が channel の欠けの
   印として持ち、受け手は戻った時に coordinator の状態から追いつく(ADR-DOE-EVENTS-002 R5)ので、ここは出し直さず 1 行だけ報告する。
   答え = 出した数。"
  (for [event events]
    (<- answer (| NoticeSent NoticeGapMarked NoticeDropped) (Publish event))
    (match answer
      (NoticeSent) None
      (NoticeGapMarked) (<- (slog (.format "coordinator: {} が知らせの broker に届かなかった — channel {} に欠けの印({})"
                                           (. (type event) __name__) answer.channel answer.detail)))
      (NoticeDropped) (<- (slog (.format "coordinator: {} が知らせの broker に届かず捨てた({})"
                                         (. (type event) __name__) answer.detail)))))
  (len events))


(defk announced-aside [events]
  {:pre [(: events tuple)] :post [(: % None)] :tags {:context "coordinator" :role "program"}}
  "worker の生死の出来事を、調停の歩の外の task で出すため(#3864 — 知らせの broker が答えない間も、coordinator の歩と要求への返事を
   止めない)。出る順は doeff-events の包みの 1 本の出口が守る(後から出した task は前の task の後に並ぶ)。出来事が無い歩は task を作らない。
   task は、調停ループが受付で要求を待つ間(NextRequests の答え手は scheduler の上で待つ — shared/protocol/inbox の raw-requests)に
   broker の答えを受けて進む(#4270)。"
  (when events
    (<- (Spawn (announce-liveness events))))
  None)


(defk coordinator-step [state timing naming watchers wait [pace None] [ingress-pause None]]
  {:pre [(: state ClusterState) (: timing ClusterTiming) (: naming ClusterNaming) (: watchers tuple) (: wait (| float None))
         (: pace (| StepPace None)) (: ingress-pause (| IngressPause None))]
   :post [(: % tuple)]}
  ;; 1 まとまり = 並んでいる要求を全部受ける(無ければ wait 秒まで待つ — None は期限なし)→ 1 件ずつ判断 → Rollout → 永続化 → 全員に
  ;; 返事。wait は調停ループが次に起きる刻から求める(wake_policy・#3865)。Rollout は毎歩回す: 相手の Deployment の変化は見張りが
  ;; 受付の箱を起こすので、起きた歩でその変化を判じる(#3868)。
  ;; watchers = 返事を待たせている版の変化の待ち(Watcher の tuple — watch_policy)。永続化の後に、前からの待ちとこのまとまりで
  ;; 来た待ちを今の状態で判じ(settle-watch)、起きた物に返事をし、残りを次の歩へ持ち越す。
  ;; pace = 前の歩の刻み(StepPace — 起動の最初の歩は None)。止まりの検出(api_policy.stall-of)の材料。
  ;; ingress-pause = 受けの止まり(api_policy.ingress-stall-of)の最中なら、その起点と最後のずらしの刻(None = 止まっていない)。
  ;; 返り値 = #(次の状態 まとまりの要求の数 待ち続ける待ちの tuple 歩の刻 時計をずらした後の歩の前の状態 次の ingress-pause)。
  ;; 5 つ目は、要求の無い歩が状態を変えたか(wake_policy.after-step)を比べる相手 — 届かない間・受けの止まりのずらしは、それだけでは
  ;; 次の判断を変えない(ずらした時計で同じ歩の tick が判じ済み)ので変化に数えない(数えると、歩ごとに今すぐの歩が続く)。
  (<- batch list (NextRequests wait))
  (<- now int (now-epoch-ms))
  ;; 返事の遅れの計りの起点: 要求を取った歩でだけ単調な時計を読む(区間は単調な時計の差で計る — HEARTBEAT-LAG-MS の註)。壁の時計の読みは
  ;; 判断の now の 1 つだけ。
  (<- taken-ms int (lap-ms (bool batch)))
  ;; coordinator が process の中で止まっていた(機体ごとの止まり・保存の fsync の詰まり)なら、調停の前にその
  ;; 長さだけ時計をずらす: 止まりの直後の歩で、止まる前に生きていた worker を lease 切れに数えず、job を移さない。保存(SaveState)は
  ;; 歩の前の状態との差を書くので、ずらした値も同じ 1 回で耐久になる。
  ;; 起き直しの後まだ heartbeat を受けていない間(Pod が Service に載るまで worker から届かない)は、前の歩から
  ;; 今までを同じく経過に数えない(reach-resumed — この間は止まりの検出を重ねない: 起点が前の歩の刻なので同じ長さを 2 度ずらす)。
  ;; 主の拍は遅れていないのに全部の生きた worker から heartbeat が届かない間は、受けの止まり(ingress-stall-resumed)として同じく
  ;; 経過に数えない。
  (val has-heartbeat (any (gfor r batch (and (= r.method "POST") (= r.parts #("heartbeat"))))))
  (var resumed state)
  (var next-pause ingress-pause)
  (var ingress-shifted? False)
  (if (is-not state.unreached-ms None)
      (do (<- reached-state ClusterState (reach-resumed state now))
          (:= resumed reached-state)
          (:= next-pause None))
      (do (<- stall (| Stall None) (stall-of pace now timing))
          (if (is-not stall None)
              (do (<- stalled-state ClusterState (stall-resumed state now stall))
                  (:= resumed stalled-state)
                  (when (is-not ingress-pause None)
                    (:= next-pause (IngressPause :since-ms ingress-pause.since-ms :shifted-ms now))))
              (do (<- ingress-ans tuple (ingress-stall-resumed state now timing ingress-pause has-heartbeat))
                  (:= resumed (get ingress-ans 0))
                  (:= next-pause (get ingress-ans 1))
                  (:= ingress-shifted? (get ingress-ans 2))))))
  (val base (if (or (is-not state.unreached-ms None) ingress-shifted?) resumed state))
  ;; 届かない間だけ、Service に載った(外から接続を受けた)かを聞く — 聞くのは起き直した後の数十秒だけ。
  (var reached False)
  (when (is-not state.unreached-ms None)
    (<- seen bool (ServiceReached))
    (:= reached seen))
  ;; 期限の経過(worker の沈黙・task の lease・readiness の window)は、まとまりの有無と無関係に毎歩調停する(2026-09-25)。
  ;; 以前は要求の無い歩だけだったので、読みの要求(GET)が続く間は調停が走らず、担い手の死んだ切り離した task が
  ;; lost にならなかった(読みは状態を変えないので調停しない)。書きの要求は今までどおり要求ごとに調停する(api_policy.settle)。
  (<- tick-answer ClusterState (tick resumed now timing))
  (var next tick-answer)
  (var replies #())
  (var waiting watchers)
  ;; 返事を置く heartbeat(HeardBeat の tuple)— 返事の遅れの計り(note-heartbeat-lags)の相手。
  (var heard #())
  (for [request batch]
    (<- watch (| Watcher WatchRefusal None) (watch-of request now timing))
    (match watch
      (Watcher) (:= waiting (+ waiting #(watch)))
      (WatchRefusal) (:= replies (+ replies #(#(request 400 (ErrorReply :message watch.reason)))))
      ;; 状態が歩の頭の tick の答えのままなら、同じ now で調停済み(前の要求が調停を通らずに状態を変えていない)。
      _ (do (<- answered tuple (request-reply next request now timing (is next tick-answer)))
            (:= next (get answered 0))
            (:= replies (+ replies #(#(request (get answered 1) (get answered 2)))))
            (val sender (get answered 3))
            (when (is-not sender None)
              (:= heard (+ heard #((HeardBeat :worker sender :queued-ms request.queued-ms))))))))
  ;; 最初の heartbeat を受けた歩の後は、従来どおり経過を数える(届き得るようになった)。
  (<- noted ClusterState (reach-noted next now (bool heard) reached))
  (:= next noted)
  ;; 受けの止まりの最中に有効な heartbeat を 1 件でも受けたか、生きた worker が INGRESS-STALL-MIN-WORKERS 未満になったら止まりを解く。
  (when (and (is-not next-pause None)
             (or (bool heard)
                 (< (len (lfor w (.rows next.workers) :if (not-in w.name next.silent) w)) INGRESS-STALL-MIN-WORKERS)))
    (:= next-pause None))
  ;; 返事の遅れの計り: heartbeat の在る歩でだけ区間の切れ目の単調な時計の読みを読む(区間の名は HEARTBEAT-LAG-MS の註)。
  (val measuring (bool heard))
  (<- judged-ms int (lap-ms measuring))
  (<- ticked ClusterState (rollout-tick next timing naming now))
  (:= next ticked)
  (<- rolled-ms int (lap-ms measuring))
  (<- marked ClusterState (mark-alive next now))
  (:= next marked)
  ;; 終わりの出口: この歩で終わりへ移った知らせ先つきの切り離した task を、保存の前に出口へ積む — 終わりへの道は
  ;; 歩の中の判断(tick・要求ごとの答え)に散っているが、どれもこの歩の前後の差に現れる(detached_policy.outbox-noted の註)。保存と同じ
  ;; 1 回で耐久になり、返事はその後なので、終わりを答えた task の出口の行が落ちた coordinator から消える事は無い。
  (:= next (outbox-noted state next now))
  ;; 置いた task の申告: この歩に置いた phase へ移った task に申告を書き、置いた phase を出た task の申告を外す(同じ前後の差の 1 点 —
  ;; task_claims の頭の註)。保存と同じ 1 回で耐久になる。
  (<- claimed ClusterState (claims-noted state next))
  (:= next claimed)
  ;; 形の族: この歩でその形の task の行が 1 本も無くなった形の族の行を外す(同じ前後の差 — task_claims.families-noted)。
  (<- familied ClusterState (families-noted state next))
  (:= next familied)
  ;; queued の期限超え: 知らせ先つきの task が queued のまま期限を越えた歩で、待ちの行を 1 度だけ積む(同じ保存で耐久)。
  (<- overdue ClusterState (queued-noticed next now timing))
  (:= next overdue)
  (<- (SaveState state next))
  (<- saved-ms int (lap-ms measuring))
  ;; worker の生死の出来事は保存の後に出す(#3864)。
  (<- (announced-aside (! (liveness-moves state next timing))))
  (for [#(request status body) replies]
    (<- (Reply request status body)))
  (when measuring
    (<- replied-ms int (lap-ms measuring))
    (<- (note-heartbeat-lags heard (StepMarks :taken taken-ms :judged judged-ms :rolled rolled-ms :saved saved-ms :replied replied-ms))))
  ;; 待ちへの返事は永続化の後(返した版の変化は coordinator が落ちても消えない — group commit と同じ)。
  (var kept #())
  (for [watcher waiting]
    (<- judged WatchStep (settle-watch watcher next now timing))
    (if (is judged.answer None)
        (:= kept (+ kept #(judged.watcher)))
        (do (<- body dict (watch-answer-body watcher judged.answer))
            (<- (Reply watcher.request 200 body)))))
  ;; job の Service の振り先は返事の後(k8s の API の待ちで返事を遅らせない — 観測の表だけを書くので保存の外)。
  (<- routed ClusterState (endpoints-tick next timing naming now))
  #(routed (len batch) kept now base next-pause))


(defk release-watchers [state watchers]
  {:pre [(: state ClusterState) (: watchers tuple)] :post [(: % int)] :tags {:context "coordinator" :role "program"}}
  ;; 止まる調停ループが、待たせている版の変化の待ちに「変わっていない」と今の版で返すため(送り手を受付の打ち切りまで待たせない)。
  ;; 答え = 返した数。
  (for [watcher watchers]
    (<- body dict (watch-answer-body watcher (WatchAnswer state.revision False)))
    (<- (Reply watcher.request 200 body)))
  (len watchers))


(defk run-coordinator [state timing naming]
  {:pre [(: state ClusterState) (: timing ClusterTiming) (: naming ClusterNaming)] :post [(: % ClusterState)]}
  ;; naming = 外の系と取り交わす名(Rollout の annotation・node の label から導く能力)。composition root(main・模擬環境)が渡す。
  ;; node の label から導く能力の名は、worker の自己申告として受けない(register-heartbeat が provides から外す — 改訂 1 の I)。
  (var current (replace state :derivable (frozenset (gfor row naming.node-capabilities (get row 2)))))
  (var watchers #())
  ;; 次に起きる刻(最初の歩は今すぐ)と、今すぐが要求なしに続いた歩の数(wake_policy.count-unsettled)。
  (var due (DueNow))
  (var streak 0)
  ;; 前の歩の判断の刻(止まりの検出の刻み StepPace の起点 — 最初の歩の前は無い)。
  (var judged None)
  ;; 受けの止まり(api_policy.ingress-stall-of)の最中なら、その起点と最後のずらしの刻(None = 止まっていない)。
  (var ingress-pause None)
  ;; 起動の時に、名簿の全部の今の生死を 1 度出す(#3864 — 沈黙の集合は保存の形に無いので、ここで今の刻から求める。保存する欄は
  ;; 変わらない。受け手の追いつきにも成る)。以後の歩は、変わった所だけを出す。
  (<- started int (now-epoch-ms))
  ;; 読み直しからここまでも、worker から届く前の長さとして経過に数えない(reach-resumed — 最初の生死の判断の前)。
  (<- reaching ClusterState (reach-resumed current started))
  (:= current (note-liveness reaching started timing))
  (<- (announced-aside (! (liveness-now current timing))))
  (while True
    (<- stopping bool (CoordinatorStopRequested))
    (when stopping
      ;; 止まる刻の生存の印を保存してから止まる(#3865 — 要求の無い間に眠る形では、眠りの間に印を書かない。起き直しの
      ;; resume-after-downtime が止まっていた長さを、最後の印から数えて多く見積もらないように)。
      (<- now int (now-epoch-ms))
      (<- marked ClusterState (stamp-alive current now))
      (<- (SaveState current marked))
      (<- (release-watchers marked watchers))
      (return marked))
    ;; 受付は、前の歩の後に決めた次に起きる刻まで待つ(期限が無ければ期限なし — 要求か停止の合図か外の出来事でだけ起きる・#3865)。
    (<- waiting-from int (now-epoch-ms))
    (<- wait (| float None) (wait-seconds due waiting-from))
    ;; 前の歩の刻み: 判断の刻・待ち始めた刻・予定の起きる刻(止まりの検出が予定の外の長さを測る — api_policy.stall-of)。
    (<- planned (| int None) (planned-wake-ms due waiting-from))
    (val pace (if (is judged None) None (StepPace :judged-ms judged :waited-ms waiting-from :planned-ms planned)))
    (<- stepped tuple (coordinator-step current timing naming watchers wait :pace pace :ingress-pause ingress-pause))
    (val after (get stepped 0))
    (:= watchers (get stepped 2))
    (:= ingress-pause (get stepped 5))
    ;; 次に起きる刻: 要求を受けずに状態を変えた歩の後は今すぐ、それ以外は次に起きる刻(after-step — 要求で変わった状態が落ち着いて
    ;; いなければ期限の関数が今すぐを返す)。今すぐが続けば、変わり続けた欄を名指して落ちる(count-unsettled)。
    (val woke (get stepped 3))
    (:= judged woke)
    (<- next-due (| DueAt DueNow DueNever) (next-wake after woke timing naming watchers))
    (val took (> (get stepped 1) 0))
    (val base (get stepped 4))
    (<- following (| DueAt DueNow DueNever) (after-step next-due (and (not took) (!= after base))))
    (<- counted int (count-unsettled streak following base after))
    (:= streak counted)
    (:= due following)
    (:= current after)))
