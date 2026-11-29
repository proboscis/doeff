;;; 複数の worker に job と task を割り当てる coordinator の型と effect。
;;;
;;; worker は数秒ごとに coordinator へ生存を知らせ(heartbeat)、自分に割り当てられた job と task を受け取る。
;;; 連絡が途絶えた worker は fence-ms で自分の job を止め、coordinator は reassign-after-ms が過ぎてから
;;; 別の worker へ割り当て直す(reassign-after-ms > fence-ms + 停止の猶予 でなければならない)。
;;;
;;; job(service)= 宣言が持つ常駐の仕事。task = RemoteJob が出した短い仕事。呼び手が問い合わせで lease を延ばし続ける
;;; 間だけ在り、途絶えれば coordinator が落とす(担い手の worker は次の heartbeat でその子 process を止める)。
;;; 盤(board)= service どうしが読み書きする共有の状態の、実験用の代役(本番では業務の系の側の共有の置き場に当たる)。
;;;
;;; 資源(2026-09-24): coordinator の状態は kind ごとの資源 — Service(宣言)・Worker・Task・Rollout — として外へ見せる。
;;; 各資源は resourceVersion(coordinator 全体で単調に増える番号)と generation(spec が変わるたびに増える)を持ち、
;;; 書きは資源 1 つずつの compare-and-set。誰が・いつ・何を・前後の版は出来事の記録(audit)に残る。
;;; 版と記録は「前の状態と後の状態の差」から 1 か所(resource_policy.stamp)で付けるので、どの経路の変化も漏れない。
(require doeff-hy.macros [val])
(require doeff-hy.record [defenum defrecord defwire])
(val MODULE-TAGS {:context "coordinator" :role "intent"})
(import dataclasses [dataclass field])
(import enum [StrEnum])
(import functools [partial])
(import typing [NamedTuple])
(import doeff [EffectBase])
(import doeff_hy._json_value [OpaqueJson])
(import doeff_hy._table [Table table-of])
(import doeff_cluster._coordinator.intent.task_table [ENDED-PHASES TaskTable task-table-of])
(import doeff_cluster._shared.intent.job_model [IdleBudget JobSpec])
(import doeff_cluster._shared.intent.protocol [ClusterTiming Request])
(import doeff_cluster._coordinator.intent.request_bodies [StatusRow DurationRow MeasuredLoad PrepareReport EnvSweepFailure])
(import doeff_cluster._shared.intent.detached_model [TaskLimit GroupLimit DetachedEnded DetachedOutbox DetachedOutboxAcked])
(import doeff_cluster._shared.intent.compartment_model [MachineCompartments HeldCompartment])


(defclass ComponentVersion [NamedTuple]
  "版 1 つ: 部品の名(python・cloudpickle・doeff)とその版の綴り。task を送れる worker を選ぶのに、送り手と worker の組を比べる。"
  (#^ str component)
  (#^ str version))


(defclass [(dataclass :frozen True)] ClusterJob []
  (#^ JobSpec spec)
  (setv #^ (get tuple #(str ...)) needs #())           ; 要る能力の名(名の順 — capabilities-of)。置く worker は needs ⊆ provides
  (setv #^ (| str None) pin None)     ; この worker にだけ置く
  (setv #^ (| (get dict #(str object)) None) run None)    ; 宣言の run(詰めた Program の置き場のキー・identity・版・describe)。表示と保存のため
  ;; --- Service の資源としての欄(2026-09-24) ---
  (setv #^ int replicas 1)            ; 0 = 宣言は残すが置かない(Rollout が旧を止める・新を起こす口)。1 = 置いて動かし続ける
  (setv #^ (| (get dict #(str object)) None) readiness None) ; {"windowSeconds": n} = ReportReady の「準備できた」が直近 n 秒以内にある時だけ Ready
  (setv #^ (| str None) owner None)   ; 宣言の所有者(依頼の主体の id・作業係の名)。誰が宣言したかの記録で、書き・消しの可否には使わない
  ;; --- 入れ替え(2026-09-24) ---
  ;; 入れ替えの形: "recreate"(新しい版の準備と入口の検めが済んでから旧を止め、止め終えてから新 — 既定)か "handoff"(新が Ready と
  ;; 数えられてから旧を止める — worker_model.JobSpec)。
  ;; 版は宣言の revision ただ 1 つ(Program を詰めた commit — 以前の image の版を追う baseFrom と、定義だけを別の commit で重ねる
  ;; overlay は消した。持つ行は宣言の口と読み直しで断る — cluster_policy.program-row-refusal)。
  (setv #^ str update "recreate")
  ;; --- memory と 1 台に縛る訳 ---
  ;; 起動の memory の山と落ち着いた値(MiB)。必ず持つ(既定の値は無い — 宣言の口も保存の読み直しも欄の無い行を断る・
  ;; cluster_policy.job-from-json・2026-11-15)。process の形ではない — JobSpec に入れず、指紋 spec-hash に入らない。
  (setv #^ int peak-mib (field :kw-only True))
  (setv #^ int settle-mib (field :kw-only True))
  (setv #^ (| str None) single-host None)  ; job を 1 台の worker に縛ってよい訳(無ければ None)
  ;; 暇な時の予算(宣言の行の idleBudget・規則は job_rules.idle-budget-read — 無ければ None)。読むのは Service の spec を読む使う側で、
  ;; coordinator は運んで保存し Service の spec に載せるだけ(置き方と process の形は読まない — 指紋 spec-hash に入らない)。
  (setv #^ (| IdleBudget None) idle-budget None))


(defenum GenerationOrder CURRENT OLDER NEWER REVIVED)


;; heartbeat の process の世代が、同じ名の今の世代に比べてどれか(cluster_policy.generation-order — 2026-09-27)。
;; CURRENT = 今の世代(初めての名・世代を名乗らない旧い worker を含む)・OLDER = 古い世代(名乗りとして受けない)・
;; NEWER = 新しい世代(今の世代を退かせる)・REVIVED = 古い世代だが、今の世代が lease の窓を越えて黙った後に届いた(今の世代に
;; 戻す — cluster_policy.heard-generation-order・2026-11-11)。


(defwire KnownExit
  "worker の上の宣言の在る job 1 つの、最後に終わったと知れた刻と今の世代の process(WorkerInfo.known-exits の 1 行 — 保存する・#3672):
   job = job の名(状態の報告の行の name)・at-ms = 最後に終わったと知れた刻(epoch ms・まだ知らなければ None)・has-process = 今の世代の
   最新の報告でこの job の行が pid を持つ(process が在る)か。作るのは cluster_policy.known-exits-after。機体が死んで世代が入れ替わった
   時は、process を持っていた job を新しい世代の起動の刻までに終わったと数える(実の終わりはそれ以前)。at-ms が None の行は has-process が
   真の行だけ(何も知らない job は列に載せない)。保存の行 worker/<名> の knownExits の 1 行 {job atMs hasProcess} はこの型で解く
   (coordinator/protocol/state_json.worker-generations-from-json)。"
  {:tags {:context "coordinator" :role "type" :reads "json"} :names :camel :unknown :reject}
  (#^ str job)
  (#^ (| int None) at-ms)
  (#^ bool has-process))


(defclass [(dataclass :frozen True)] WorkerInfo []
  (#^ str name)
  (#^ (get tuple #(str ...)) provides)                 ; 提供する能力の名(名の順 — クラスタの設定で名乗る)
  (#^ int last-seen-ms)
  (setv #^ (get tuple #(ComponentVersion ...)) versions #())        ; worker の Python / cloudpickle / doeff の版(task を送れる相手を選ぶ)
  ;; worker の process の世代(起動のたびに新しく振る・heartbeat の boot)。drain は頼まれた時の世代に付き、別の世代の heartbeat
  ;; (Pod を作り直した後の worker)が来たら解ける(2026-09-25)。旧い worker は None。
  ;; 世代の順(2026-09-27): boot の id(uuid)には順が無いので、coordinator が初めて見た順を世代の順とする。
  ;; boot = この名の今の世代・retired = この名の退いた世代(新しい順・cluster_policy.RETIRED-BOOTS-KEPT まで)。退いた世代の
  ;; heartbeat は worker の名乗りとして受けない(cluster_policy.superseded-boot)。どちらも保存する(読み直しの後も順を保つ)。
  (setv #^ (| str None) boot None)
  ;; worker が名乗る道具(外部の CLI・OS の library — 名と版・2026-09-26)。実行環境の宣言の tools と照らして置き先を選ぶ。
  (setv #^ (get tuple #(ComponentVersion ...)) tools #())
  ;; 実行環境の root の名乗り(2026-09-26・heartbeat の platform・envs・envCapacity)。保存しない(次の heartbeat で埋まる)。
  ;; platform = root のキーの材料(shared/core/native_wheel の current_platform)・env-ready / env-preparing = 準備済み / 準備中の root のキー・
  ;; env-failed = 準備に失敗した root(EnvFailed の tuple)・env-capacity = "ok" か "near"(準備の最低に近い — 置き方は ok と同じ)か "exhausted"(準備を始める空きが無い)。
  (setv #^ str platform "")
  (setv #^ (get frozenset str) env-ready (frozenset))
  (setv #^ (get frozenset str) env-preparing (frozenset))
  (setv #^ (get tuple #(EnvFailed ...)) env-failed #())
  (setv #^ str env-capacity "ok")
  ;; 先の組みを memory を測らずに始めた root のキー(heartbeat の envs.memoryUnmeasured — 温める表の行の memory-unmeasured の材料・#3748)。
  ;; 位置で渡す欄の後ろに置かない(retired と boot-at の前 — どちらも名で渡す)。
  (setv #^ (get frozenset str) env-memory-unmeasured (frozenset))
  ;; 準備済みの root の依存のキー(heartbeat の envs.readyDeps — 温める表の行が依存の部分まで揃ったか〔WarmState の deps-ready〕を
  ;; 照らす材料・名乗らない旧い worker は空 = 依存のキーで照らさず root のキーだけで照らす)。保存しない(次の heartbeat で埋まる)。
  ;; 位置で渡す欄の後ろに置かない(retired と boot-at の前 — どちらも名で渡す)。
  (setv #^ (get frozenset str) env-ready-deps (frozenset))
  ;; ServiceAccount の token の状態(heartbeat の accountToken — ok・stale = kubelet の置き直しが遅れた・expired・unreadable)。
  ;; 保存しない(次の heartbeat で埋まる)。位置で渡す欄の後ろに置かない(retired と boot-at の前)。
  (setv #^ str account-token "ok")
  ;; 枠の file の状態(heartbeat の roomFile — ok・unreadable・malformed — ok でない間 worker は前に名乗った枠のまま)。
  ;; 保存しない(次の heartbeat で埋まる)。位置で渡す欄の後ろに置かない(retired と boot-at の前)。
  (setv #^ str room-file "ok")
  ;; 今の世代の process の doeff の版(heartbeat の doeffCommit — 起動の script の WORKER_DOEFF_COMMIT。版を持たない
  ;; worker は空)。同じ Pod の中で版を入れ替える worker は Pod の env に版を持たないので、版の読み手は Worker の spec.doeffCommit を読む。
  ;; 保存しない(次の heartbeat で埋まる)。位置で渡す欄の後ろに置かない(retired と boot-at の前)。
  (setv #^ str doeff-commit "")
  ;; 常駐の job に使ってよい memory の予算(MiB — heartbeat の memoryMiB = 枠の file の行の値。名乗らない worker は
  ;; None)。job の側の枠: 置いた job と surge の settle の和 + 新しい job の settle がこの値以下の時だけ置く(cluster_policy.memory-misfit)。
  ;; None の worker(枠の file の外の機体 — Mac・node-h-native)は memory で縛らない。保存しない(次の heartbeat で埋まる)。
  ;; 位置で渡す欄の後ろに置かない(retired と boot-at の前)。
  (setv #^ (| int None) memory-mib None)
  ;; 機体の測った空き(heartbeat の measured — CPU の使い・memory の空き・PSI。測れない worker は None)。task の置き先はこの値から数える
  ;; (measured_room.measured-room — None の worker には task を置かない)。GET /state の worker の行にも写す。heartbeat ごとに変わる観測なので
  ;; 保存せず、Worker の資源の行にも入れない(入れると版が拍ごとに進む)。位置で渡す欄の後ろに置かない(retired と boot-at の前)。
  (setv #^ (| MeasuredLoad None) measured None)
  ;; job の子へ渡す環境変数の名(heartbeat の childEnviron・名の順 — 名乗らない旧い worker は None)。上に載る系が宣言し直す前に、job が
  ;; worker の環境から読む名と照らすため GET /state の worker の行に写す。置き方の判断には使わない。保存しない(次の heartbeat で埋まる)。
  ;; 位置で渡す欄の後ろに置かない(retired と boot-at の前)。
  (setv #^ (| (get tuple #(str ...)) None) child-environ None)
  ;; 準備の姿(heartbeat の prepare — 準備の状態・足した能力・その状態に入った刻・段・訳。準備の file を渡された worker だけが名乗り、
  ;; 名乗らない worker は None)。準備で足した能力は provides に入って届くので、置き方の判断には使わない — GET /state の worker の行と、
  ;; done でない間の Worker の status に写す(知らせる読み手が準備の遅れと落ちを読む)。保存しない(次の heartbeat で埋まる)。
  ;; 位置で渡す欄の後ろに置かない(retired と boot-at の前)。
  (setv #^ (| PrepareReport None) prepare None)
  ;; env の掃除の失敗(heartbeat の envSweepFailure — 落ちた片づけの名・訳・続き始めた刻。掃除が通れば None)。保存しない(次の heartbeat で
  ;; 埋まる)。GET /resources/Worker の status と GET /state の worker の行に写し、見張りが読めるようにする。位置で渡す欄の後ろに置かない。
  (setv #^ (| EnvSweepFailure None) env-sweep-failure None)
  ;; 退いた世代(boot の欄の説明 — 位置で渡す欄の後ろに置く)。
  (setv #^ (get tuple #(str ...)) retired #())
  ;; 今の世代の process の起動時刻(epoch ms・heartbeat の bootAt — 2026-09-27)。今の世代と来た世代の両方の起動時刻を知る時は、
  ;; 大きい方を新しい世代とする(cluster_policy.generation-order)。状態を失った coordinator に新しい世代が先に届いても、後から来た
  ;; 古い世代に今の世代を明け渡さない。起動時刻を名乗らない旧い worker・旧い形の置き場は None(初めて見た順へ落とす)。保存する。
  (setv #^ (| int None) boot-at None)
  ;; 専用の能力(provides の一部・名の順)。空でなければ、このどれかを needs に持つ job / task だけを置く(以前の dedicated の印)。
  (setv #^ (get tuple #(str ...)) exclusive #())
  ;; worker の置かれた node の名(heartbeat の node — k8s の downward API。k8s の外の機体は空)と、coordinator がその node の label から
  ;; 導いた能力(ClusterNaming の node-capabilities — worker の自己申告ではない)。置き先の判断は provides と derived の和を見る。
  (setv #^ str node "")
  (setv #^ (get tuple #(str ...)) derived #())
  ;; 最後の連絡の時刻(last-seen-ms)を、coordinator の生存の印と同じ拍(api_policy.mark-alive・ALIVE-MARK-MS ごと)で写した値 = 耐久の鍵
  ;; worker/<名> の lastSeenMs(2026-09-25)。last-seen-ms は heartbeat ごとに進むが保存の行には入れない — 書きは印の拍ごと(5 秒に
  ;; 1 回)。起動の時は、この値と alive-ms の差(止まる前の最後の印の時点の沈黙)を今から数え直す(api_policy.resume-after-downtime)。
  ;; まだ印の拍を通っていない worker は None(lastSeenMs を書かない)。以前は ClusterState の写像 seen-marks(worker 名 → 時刻)に
  ;; 持っていた — worker の保存の行の材料をこの記録 1 つに寄せた(#2903)。
  (setv #^ (| int None) seen-mark None)
  ;; 宣言の在る job ごとの、最後に終わったと知れた刻と今の世代の報告で process を持つか(KnownExit の列・job の名の順 — #3672)。
  ;; heartbeat ごとに cluster_policy.known-exits-after が作り直す。保存する(worker/<名> の knownExits — 状態の報告 statuses は保存しないので、
  ;; coordinator を作り直した後に最初に来る新しい世代の heartbeat も、前の世代で process を持っていた job をこの列から数える)。
  ;; 中身が替わるのは process の起き・終わり・世代の入れ替わりの時だけ(同じ世代の heartbeat をくり返しても保存の行は変わらない)。
  ;; 欄の無い保存の行は空の列として読む。
  (setv #^ (get tuple #(KnownExit ...)) known-exits #()))


(defrecord WorkerLoad
  "worker 1 台の担っている数(cluster_policy.load-of の値): jobs = 常駐の job の置き先と並べた置き先(surge)の数・tasks = 置かれた task
   (PLACED-PHASES)の数・settle-mib = 置いた job と surge の落ち着いた memory(ClusterJob.settle-mib)の和(MiB)・unseen = 置いた task のうち、worker の測った空き(measured)にまだ出ていない数(測った刻 −
   measured_room.TASK-RAMP-MS より後に置いた task — 測りの無い worker は 0)・reserved-mib = 置いた task の memory の予約の和(MiB —
   task ごとの max(0, 要り − 測りの名乗る今の使い)・measured_room.reserved-mib-of — 2026-11-02)。job の側の空き(memory-room-of・
   memory-misfit)は settle-mib と worker の memory-mib から、task の空き(task-room-of・task-memory-room-of)は worker の measured と
   tasks・unseen・reserved-mib から求める。jobs は置く順にだけ使う。unmeasured-mib = 置いた task のうち、worker の測りが今の使いを
   名乗らない task(置いた直後・測りの前の版の worker)の要りの和(MiB — 測った空きにまだ出ていない分。測りが使いを名乗る task のこれから
   伸びる分は入れない)。測った空きの門の外の task の置き先の順(measured_room の頭の註)が、伸びの見込みを引かない空きを数えるのに使う。"
  {:tags {:context "coordinator" :role "type"}}
  (#^ int jobs)
  (#^ int tasks)
  (#^ int settle-mib)
  (setv #^ int unseen 0)
  (setv #^ int reserved-mib 0)
  (setv #^ int unmeasured-mib 0))


(defclass [(dataclass :frozen True)] EnvFailed []
  "worker が名乗った root の準備の失敗 1 つ(キー・EnvFailureKind の値の綴り・理由・一時か)。"
  (#^ str key)
  (#^ str kind)
  (#^ str detail)
  (#^ bool retryable))


(defclass [(dataclass :frozen True)] WarmEntry []
  "温める表の行 1 つ(2026-09-26・WarmRuntimeEnv)。key = 宣言(platform を含まない)と needs の組のキー・runtime-env = 宣言の JSON・
   needs = 準備してほしい worker に要る能力・until-ms = 期限(過ぎた行は調停が消す)・holder = 頼んだ主体(記録と表示だけ)。
   能力の合う worker は heartbeat の返事で行を受け取り、job の準備より低い優先度で準備する。行の期限の内は掃除がその root を消さない。
   urgent-until-ms = 急ぎの名乗りの期限(2026-11-12 — 急ぎを名乗った最後の頼みの期限。この刻までは行を急ぎとして配る〔WarmOffer の
   urgent〕・0 = 名乗られていない)。行のキーは宣言と needs の組で、急ぎの名乗りを含まない — 同じ root を急ぎの送り手と平常の送り手が
   頼んでも行は 1 つで、平常の頼み直しは急ぎを消さず、急ぎの送り手が頼みを止めれば期限で平常へ戻る(名乗りは行の今の属性なので、別の
   表や追記の列にしない)。"
  (#^ str key)
  (#^ (get dict #(str object)) runtime-env)
  (#^ (get tuple #(str ...)) needs)
  (#^ int until-ms)
  (#^ str holder)
  (setv #^ int urgent-until-ms 0))


(defrecord ProgramRow
  "置き場に置いた詰めた Program 1 つ(PUT /programs/<sha> — 改訂 1 の F): blob = 詰めた Program(base64 の文字列)・versions = 詰めた
   送り手の版(名 → 版)・put-ms = 置いた時刻(参照の無い Program を猶予の後に消す — program_policy.sweep-programs)。#2447 で JSON の dict を
   この型にした。保存の JSON の形 {blob versions putMs} は cluster_policy の program-row-to-json / program-row-from-json。"
  (#^ str blob)
  (#^ (get dict #(str str)) versions)
  (#^ int put-ms))


(defrecord ResourceMeta
  "資源 1 つの版の記録(ClusterState.meta の値 — 鍵 = <種類>/<名>): resource-version = 版(書くたびに cluster の版を振る)・generation =
   spec の世代(spec が変わった時だけ進む)・created-by / created-ms・updated-by / updated-ms = 作った・最後に書いた送り手と時刻。#2447 で
   JSON の dict をこの型にした。保存の JSON の形 {resourceVersion generation createdBy createdMs updatedBy updatedMs} は cluster_policy の
   resource-meta-to-json / resource-meta-from-json。"
  (#^ int resource-version)
  (#^ int generation)
  (#^ str created-by)
  (#^ int created-ms)
  (#^ str updated-by)
  (#^ int updated-ms))


(defrecord BoardRow
  "盤の行 1 つ(ClusterState.board の値 — 鍵 = 盤の鍵): value = 書かれた値(JSON の値 — 業務の系の物なので中を読まない。null も値)・
   version = 行の版(行ごとに 1 から増える)・expires-ms = 期限(epoch ミリ秒 — PUT の ttlSeconds で付き、過ぎた行は調停が消す・
   無ければ None)・size = 値の JSON の byte 数(容量の上限の判断と計器に使う・保存しない — 読み直しの時に測り直す)。
   #2447 で、鍵ごとの 4 つの表(値・版・期限・大きさ)をこの型 1 つにまとめた。耐久の形 {value resourceVersion [expiresMs]} は
   durable_kv.board-entry。"
  (#^ object value)
  (#^ int version)
  (#^ (| int None) expires-ms)
  (#^ int size))


(defrecord RolloutTarget
  "Rollout の相手 1 つ(spec の from / to): kind = Service か Deployment・name・namespace = Deployment の名前空間(Service は None)・
   replicas = Deployment を新として起こす台数(無ければ None)・dry-run = Deployment を書かずに台数を記録だけする(Service は偽)。
   JSON の形は rollout_policy の target-to-json(Service は {kind name}・Deployment は {kind namespace name replicas dryRun})。"
  (#^ str kind)
  (#^ str name)
  (setv #^ (| str None) namespace None)
  (setv #^ (| int None) replicas None)
  (setv #^ bool dry-run False))


(defrecord RolloutSpec
  "Rollout の宣言(rollout_policy.validate-rollout-spec が送り手の本文から揃えた形 — 欠けた秒の欄は既定の値): from-target / to-target =
   旧と新・owner = 所有者・*-seconds = 段ごとの期限(新の Ready・旧の停止・観察・観察中の NotReady・戻し)・mark-deployment = 台数の
   持ち主の annotation を Deployment に付けるか・abort = 中止の指示(作った後に変えてよい唯一の欄)。#2447 で dict をこの型にした。
   JSON の形 {from to owner readyTimeoutSeconds … markDeployment abort} は rollout_policy の rollout-spec-to-json。"
  (#^ RolloutTarget from-target)
  (#^ RolloutTarget to-target)
  (#^ (| str None) owner)
  (#^ (| int float) ready-timeout-seconds)
  (#^ (| int float) stop-timeout-seconds)
  (#^ (| int float) observe-seconds)
  (#^ (| int float) fail-after-seconds)
  (#^ (| int float) rollback-timeout-seconds)
  (#^ bool mark-deployment)
  (#^ bool abort))


(defrecord RolloutHistory
  "Rollout の段の移り 1 つ(status.history の要素): phase = 入った段・at = 時刻・reason = 理由。"
  (#^ str phase)
  (#^ int at)
  (#^ str reason))


(defrecord RolloutStuck
  "戻し(RollingBack)が rollbackTimeoutSeconds を過ぎても終わらない印(status.stuck — 人を呼ぶ): step = 戻しの手順
   (restoreOld / stopNew)・reason = 理由・since-ms = 印を付けた時刻。"
  (#^ str step)
  (#^ str reason)
  (#^ int since-ms))


(defrecord RolloutDrift
  "完了した Rollout が台数を持つ Deployment の、宣言の台数と期待の食い違い(status.drift — 直さずに出すだけ): deployment = 「ns/名」・
   expected = 期待の台数・observed = 観測した宣言の台数・since-ms = 食い違いを最初に見た時刻・note = 説明の文。"
  (#^ str deployment)
  (#^ int expected)
  (#^ int observed)
  (#^ int since-ms)
  (#^ str note))


(defrecord RolloutStatus
  "Rollout の進み具合(RolloutRow.status — rollout_policy.rollout-step が段を進める): phase = 段(Pending から Complete / RolledBack)・
   phase-since-ms = 段に入った時刻・reason = 今の段の理由・history = 段の移り(直近 30 件)・created-ms / started-ms / completed-ms =
   作った・新を起こし始めた・終えた時刻・from-replicas = 戻す時の旧の台数・stopped-old-ms = 旧が止まった時刻・not-ready-since-ms /
   unknown-since-ms = 観察中に新が NotReady / 観測が Unknown になった時刻・rollback-step = 戻しの手順・failure = 戻しに入った理由・
   restored-old-ms = 旧が Ready に戻った時刻・stuck / stuck-cleared-ms = 戻しが終わらない印とそれが解けた時刻・last-action = 直前に
   実行した action と結末(op・target の「Kind:名」・ok・error・at・count ほか — action の種類で欄が違うので JSON の object のまま)・
   simulated = dry-run の相手の記録した台数(「Kind:名」→ 台数)・marked-deployment = 台数の持ち主の annotation を置いた ns/名・
   drift / drift-resolved-ms = 台数の食い違いとそれが解けた時刻。無い欄は None。#2447 で dict をこの型にした。JSON の形(在る欄だけの
   {phase phaseSinceMs reason history …})は rollout_policy の rollout-status-to-json / rollout-status-from-json。"
  (setv #^ str phase "Pending")
  (setv #^ (| int None) phase-since-ms None)
  (setv #^ (| str None) reason None)
  (setv #^ (get tuple #(RolloutHistory ...)) history #())
  (setv #^ (| int None) created-ms None)
  (setv #^ (| int None) started-ms None)
  (setv #^ (| int None) from-replicas None)
  (setv #^ (| int None) stopped-old-ms None)
  (setv #^ (| int None) not-ready-since-ms None)
  (setv #^ (| int None) unknown-since-ms None)
  (setv #^ (| int None) completed-ms None)
  (setv #^ (| str None) rollback-step None)
  (setv #^ (| str None) failure None)
  (setv #^ (| int None) restored-old-ms None)
  (setv #^ (| RolloutStuck None) stuck None)
  (setv #^ (| int None) stuck-cleared-ms None)
  (setv #^ (| (get dict #(str object)) None) last-action None)
  (setv #^ (| (get dict #(str int)) None) simulated None)
  (setv #^ (| str None) marked-deployment None)
  (setv #^ (| RolloutDrift None) drift None)
  (setv #^ (| int None) drift-resolved-ms None))


(defrecord RolloutRow
  "Rollout 1 つ(ClusterState.rollouts の値 — 鍵 = Rollout の名・保存する): spec = 宣言 RolloutSpec・status = 進み具合 RolloutStatus。
   #2447 で dict をこの型にした。
   保存の JSON の形 {spec status} は cluster_policy の rollout-row-to-json / rollout-row-from-json。"
  (#^ RolloutSpec spec)
  (#^ RolloutStatus status))


(defrecord AuditEvent
  "出来事の記録 1 件(ClusterState.audit の要素 — resource_policy.stamp が資源の版を進めるたびに 1 件): seq = 通し番号・at = 時刻・
   actor = 送り手・verb = create / adopt / update / status / delete・kind / name = 資源・from-version / to-version = 前と後の版
   (作った時は前が None・消した時は後が None)・generation = spec の世代・changes = 変わった欄(\"spec.<欄>\" か \"status.<欄>\" →
   [前 後] — 長い値は切る)。#2447 で JSON の dict をこの型にした。保存と見せる JSON の形 {seq at actor verb kind name fromVersion
   toVersion generation changes} は cluster_policy の audit-event-to-json / audit-event-from-json。"
  (#^ int seq)
  (#^ int at)
  (#^ str actor)
  (#^ str verb)
  (#^ str kind)
  (#^ str name)
  (#^ (| int None) from-version)
  (#^ (| int None) to-version)
  (#^ (| int None) generation)
  (#^ (get dict #(str object)) changes))


(defrecord EventsView
  "GET /events の答え(resource_policy.events-view — #2595): revision = coordinator 全体の版・seq = 出来事の通し番号の今の値・events = 問いの
   kind / name / since に合う出来事(古い順・limit 件まで)。JSON の形 {revision seq events} は coordinator/protocol/replies が綴る。"
  (#^ int revision)
  (#^ int seq)
  (#^ (get tuple #(AuditEvent ...)) events))


(defrecord ServiceView
  "状態の画面の Service 1 つ: job = 宣言・resource-version = 資源の版(版の記録が無ければ None)。"
  (#^ ClusterJob job)
  (#^ (| int None) resource-version))


(defrecord WorkerView
  "状態の画面の worker 1 つ: info = 名乗り・silent-ms = 最後の連絡からの長さ・live = heartbeat が lease の内か・draining = 期限の内の drain
   か(担い手の名簿の読み ReadRunners の正本 — 2026-09-26)・task-room = いま task を置ける空き(cluster_policy.task-room-of の答え)・
   task-memory-room-mib = いま置ける task の memory の要りの最大(MiB — cluster_policy.task-memory-room-of の答え・2026-11-02)・
   claimed-mib = 置いた task の memory の申告の和(MiB — cluster_policy.claimed-sums・ADR-DOE-CLUSTER-005 R5 の和)・used-mib = 同じ task の
   測った今の使いの和(MiB — 測りの task-memory-MiB。測りの無い・task の使いを名乗らない worker は None)。申告の和と測った使いの和の
   離れを外の見張りが読むため(2026-11-15 — 見張りの式と閾は監視の設定が持つ)。"
  (#^ WorkerInfo info)
  (#^ int silent-ms)
  (#^ bool live)
  (#^ bool draining)
  (#^ int task-room)
  (setv #^ int task-memory-room-mib 0)
  (setv #^ int claimed-mib 0)
  (setv #^ (| int None) used-mib None))


(defrecord StatusView
  "状態の画面の worker の最後の報告 1 つ: report = 報告・stale = lease より古いか(沈黙した worker の最後の報告は「いま動いている」の
   証拠にならないので古さを付けて見せる)。"
  (#^ WorkerReport report)
  (#^ bool stale))


(defrecord KeepMark
  "途絶しても動かし続けてよい印の約束 1 つ(#2804)= coordinator が worker へ「この job は途絶しても止めなくてよい」と返事で渡した事実。
   印を渡した担い手は coordinator に届かない間も job を動かし続けうるので、coordinator はこの約束が在る間、job を他の worker へ置かない
   (担い手の上の置き先を、沈黙・能力の変化・drain を問わず保つ — cluster_policy.place-jobs)。約束が外れるのは、担い手の今の世代の heartbeat が
   その job の印を持たないと知らせた時(keptWhenCutOff — 印の無い返事が届いた後)・Worker が消された時・担い手の沈黙が約束の期限
   (ClusterTiming.kept-reassign-after-ms — 縛られた担い手は長い柵から求めた期限・cluster_policy.kept-window-ms)を越えた時の 3 つ(後の 2 つは cluster_policy.sweep-keep-marks)。
   job = job の名・worker = 印を渡した担い手の名・boot = 渡した時の担い手の process の世代(表示 — 世代が替わった担い手は新しい世代の
   知らせで約束を外す)・since-ms = 初めて渡した時刻・pinned = 担い手が印を受けた heartbeat で node に縛られていると名乗った(その担い手は
   印の在る job を長い柵 ClusterTiming.pinned-keep-fence-ms まで動かし続けるので、約束の期限もその柵から求める — cluster_policy.kept-window-ms。
   欄の無い保存の行は偽)。保存する(durable_kv の keep/<名> — coordinator を作り直しても約束を忘れない)。
   読みの口: GET /state の keepMarks(#2883 — StateView.keep-marks)。"
  {:tags {:context "coordinator" :role "type"}}
  (#^ str job)
  (#^ str worker)
  (#^ (| str None) boot)
  (#^ int since-ms)
  (setv #^ bool pinned False))


(defrecord NeedsOverride
  "Service 1 つの置き先の一時の上書き(資源 NeedsOverride — 2026-10-27)。宣言(Service の spec・ClusterJob.needs)は
   書き換えない別の記録で、置き先の判断が効く needs をこの行から決める(cluster_policy.effective-needs)。以前は復旧の手が Service の
   spec.needs そのものを書き換えたので、元の needs・訳・期限が残らず、worker の能力の側だけが戻ると Service が置き先の無いまま残った
   (2026-10-26 22:45〜23:21 に 13 本)。coordinator は、期限 expires-ms の来た拍と、上書きの needs を満たす生きた worker が 0 になった拍
   (worker が作り直されて能力を名乗らなくなった拍)に、置き方の前に行を外し、同じ拍で宣言の needs で置き直す(resource_policy.lift-needs-overrides)。
   取り消しは DELETE。
   service = Service の名(資源の名と同じ)・needs = 上書きの間に効く needs(名の順)・reason = 上書きの訳(書き手の 1 行)・
   expires-ms = 期限(epoch ms)・writer = 上書きを書いた送り手(X-Actor — 持ち主)・since-ms = 書いた刻。保存する(durable_kv の
   needsoverride/<名>)。"
  {:tags {:context "coordinator" :role "type"}}
  (#^ str service)
  (#^ (get tuple #(str ...)) needs)
  (#^ str reason)
  (#^ int expires-ms)
  (#^ str writer)
  (#^ int since-ms))


(defrecord TaskClaim
  "置いた task 1 本の申告(ADR-DOE-CLUSTER-005 R4 — 2026-11-12): 置いた拍に task_claims.task-need-of で 1 度だけ決め、task が置いた phase
   (PLACED-PHASES)に居る間は変えない量。置いた task の予約の数え(cluster_policy.load-of)・場所の譲りの戻る量(yield-candidates)・heartbeat の
   返事の task の行の memoryMiB(worker が task の使いを比べる量 — tasks-for)はこの行を読む。拍ごとに数え直すと、古い行が保持の外へ出た拍や
   山が伸びた拍に、走っている task の申告が動き、急に要りの越えや空きの余りになる。task の行には持たない — task の行の memory-mib は
   送り手の見当で、同じ量の別の事実なので、置いた後の申告は別の表(ClusterState.claims — task の id で引く)に持つ。
   task = task の id(表の鍵と同じ)・memory-mib = memory の申告(MiB)・cpu-millis = CPU の申告(millicore — 全部の task で
   measured_room.TASK-CORES core)。保存する(durable_kv の claim/<id>)。"
  {:tags {:context "coordinator" :role "type"} :check [(>= memory-mib 0) (>= cpu-millis 0)]}
  (#^ str task)
  (#^ int memory-mib)
  (#^ int cpu-millis))


(defrecord ShapeFamily
  "仕事の形 1 つの族(ADR-DOE-CLUSTER-005 R4 の改め 2026-11-15): 送り手が SubmitDetached の family で名乗る、同じ程の memory を使う仕事の
   形の集まりの名(不透明な文字列 — 系は意味を読まない)。形に近い回の finished の行が無い task の申告は、同じ族の形の近い回の山から
   数える(task_table.family-peaks-of)。族は形から決まる事実(同じ形はいつも同じ族)なので、task の行にも申告の表にも持たず、形 → 族の
   別の表(ClusterState.shape-families — 形で引く)に持つ。shape = 形(表の鍵と同じ)・family = 族の名。保存する(durable_kv の family/<形>)。"
  {:tags {:context "coordinator" :role "type"} :check [(> (len shape) 0) (> (len family) 0)]}
  (#^ str shape)
  (#^ str family))


(defrecord SupersededRun
  "退いた世代(同じ名の新しい世代が名乗った後の旧い Pod)が、まだ走らせていると報告した入れ替え(handoff)の job の組(AL-D2)。旧い Pod の
   preStop の drain(drain_policy.superseded-worker-view)は、この組が空になるまで(退かせた process が走っている仕事を終えて自分で終わる
   まで)drained を返さない。worker = 名・boot = 退いた世代・jobs = 走っている handoff の job の名(名の順)・seen-ms = その世代の最後の
   報告の刻(lease の間 沈黙した世代 = Pod が消えた — 待たない)・overlapped = 同じ名の新しい世代が、この世代がまだ走っている間に
   起きたと名乗った(overlapsElder — AL-D2f)。真の組は recreate の job も持ち、新しい世代が起こせると報告するまでこの世代に残す
   (偽 = 新しい世代が名乗った時に止める今どおりの形 — Recreate・突然の停止の後)。leaving = この世代の Pod の止まりが始まった(その世代の
   preStop の drain か、止まり始めの名乗りが届いた — AL-D2k)。重なりの組は、この印が付くまで job を新しい世代へ渡さない: Service は
   worker の Pod を振り先にし、Terminating の Pod を振り先から外すので、印の前に渡すと、渡した job へは新しい Pod が Ready になるまで
   届かず、印の後まで残すと、残した job へは届かない。since-ms = この組を初めて書いた刻(重なりの組では受け渡しの待ちの始まり —
   status.handover の sinceMs と止まりの知らせ HANDOVER-STALL-MS の起点。この欄の前に保存した行は None)。
   保存する(durable_kv の superseded/<名>/<世代>)。"
  {:tags {:context "coordinator" :role "type"}}
  (#^ str worker)
  (#^ str boot)
  (#^ (get tuple #(str ...)) jobs)
  (#^ int seen-ms)
  (setv #^ bool overlapped False)
  (setv #^ bool leaving False)
  (setv #^ (| int None) since-ms None))


(defrecord GenerationRow
  "worker の名の 1 つの世代が報告した状態の行 1 つ(cluster_policy.elder-rows・resource_policy.carrying-row): boot = その行を報告した
   世代(分からなければ None)・row = 行(今の世代の報告か、ClusterObservations.elder-statuses の退いた世代の報告の job の行)。保存しない。"
  {:tags {:context "coordinator" :role "type"}}
  (#^ (| str None) boot)
  (#^ StatusRow row))


(defrecord HandoverBlocker
  "世代をまたぐ受け渡し(AL-D2k — cluster_policy.handover-pending)を止めている job 1 つ: 今の世代がまだ受け取れない
   job の名 job・入れ替えの形 update(handoff = 今の世代の process が Ready と数えられていない・recreate = 状態の行の phase が
   HANDOVER-SETTLED-PHASES に無い)と、今の世代の状態の行の最後の結末(phase・続けて落ちた回数 failures・最後の終わりの code
   last-exit-code・detail — 行が無ければ phase は None)。"
  {:tags {:context "coordinator" :role "type"}}
  (#^ str job)
  (#^ str update)
  (#^ (| str None) phase)
  (#^ (| int None) failures)
  (#^ (| int None) last-exit-code)
  (#^ str detail))


(defrecord GroupHeld
  "組の同時数の上限 1 つを数える升 1 つに置いている task の数(GET /state の組の画面 — cluster_policy.group-limit-views): worker = 置いた
   worker(範囲 worker の組だけ・cluster の組は None)・part = 区分(区分ごとに数える組だけ・それ以外は空)・count = 置いている
   (PLACED-PHASES の)task の数。"
  (#^ (| str None) worker)
  (#^ str part)
  (#^ int count))


(defrecord GroupLimitView
  "組 1 つの画面(GET /state の groupLimits — 2026-10-12): limit = 系が宣言した値(GroupLimit)・resource-version =
   資源 GroupLimit の版・held = 置いている数の升の列(数の在る升だけ — worker と区分の順)・queued = この組を名乗って待っている task の数。
   運用者が、組ごとの宣言の値と置いている数を 1 か所で読むため。"
  (#^ GroupLimit limit)
  (#^ (| int None) resource-version)
  (#^ (get tuple #(GroupHeld ...)) held)
  (#^ int queued))


(defrecord MachineCompartmentsView
  "machine 1 台の区画の画面(GET /state の machineCompartments — ADR-DOE-CLUSTER-005 R1・R2): row = 宣言の行(資源 MachineCompartments)・
   resource-version = その資源の版・memory-mib / memory-limit-mib / cpu-millis = 区画の和(outside を含む)・reported-total-mib = その
   machine の区画を持つ worker が測りで名乗った memory の総量の最大(None = 名乗った worker が無い)。coordinator は和を総量と並べて見せるだけで、
   和が総量を越えても断らない(R1 — 機体の大きさとの照らしは宣言する site の test)。運用者が machine ごとの区画を 1 か所で読むため。"
  {:tags {:context "coordinator" :role "type"}}
  (#^ MachineCompartments row)
  (#^ (| int None) resource-version)
  (#^ int memory-mib)
  (#^ int memory-limit-mib)
  (#^ int cpu-millis)
  (#^ (| int None) reported-total-mib))


(defenum UnplacedKind WAITING-PREVIOUS-HOLDER NO-ELIGIBLE-WORKER NO-ROOM)


;; 置き先が無い理由(cluster_policy.unplaced-kind)。WAITING-PREVIOUS-HOLDER = 前の担い手が止め終えるのを待っている(drain や
;; 入れ替えの正常な途中)・NO-ELIGIBLE-WORKER = 置ける worker が無い・NO-ROOM = 置ける worker に空きが無い(job の側の空きは memory —
;; 訳は UnplacedView.memory)。


(defrecord UnplacedView
  "置き先の無い Service 1 つの読み(cluster_policy.unplaced-views)。置き先の無い Service に人が気づくまでの長さが、
   止まりの長さになった(2026-10-26 22:45〜23:21 に 13 本)ので、外の見張りが理由の文を読み解かずに、種類・足りない能力・いつからを読むため。
   service = Service の名・kind = 置き先が無い理由の種類・needs = 効く needs(cluster_policy.effective-needs — 上書きの間は上書きの needs)・
   missing = needs のうち、生きていて drain 中でない worker のどれも名乗らない能力(名の順 — 空なら、能力は揃うが 1 台に揃わない・固定・
   専用の能力・空きのどれかで置けない)・pin = 固定の worker の名・since-ms = 置き先が無いと最初に見た拍の刻(ClusterState.unplaced-since)・
   memory = 生きていて条件を満たし drain 中でない worker ごとの、memory で置けない訳(cluster_policy.memory-misfit の文 — worker の名の順)。"
  {:tags {:context "coordinator" :role "type"}}
  (#^ str service)
  (#^ UnplacedKind kind)
  (#^ (get tuple #(str ...)) needs)
  (#^ (get tuple #(str ...)) missing)
  (#^ (| str None) pin)
  (#^ int since-ms)
  (setv #^ (get tuple #(str ...)) memory #()))


(defrecord StateView
  "GET /state の状態の画面(cluster_policy.state-view — #2595): now・services・workers・placements(job の名 → Placement)・unplaced(job の名 →
   置き先が無い理由)・statuses(worker の名 → StatusView)・tasks・board-keys = 盤の行の数・surges(job の名 → Placement)・events = 直近
   50 件の割り当ての移り変わり・revision・keep-marks = 途絶しても動かし続けてよい印の約束の列(job の名の順 — #2883: 版上げの後と障害の時に、
   どの job が約束で担い手に留まっているかを外から確かめるため・読みだけ)・coordinator-commit = 答えた coordinator の process が走っている
   doeff の版(ClusterState の running-commit — 読めなければ None で、JSON の欄 coordinatorCommit を書かない。版上げの Program が「新しい
   版の coordinator が答えた」を、宣言した版でなく答えた process の版で判じるため・#3772)・group-limits = 組の同時数の上限の画面の列
   (組の名の順 — GroupLimitView)・needs-overrides = 置き先の一時の上書きの列(Service の名の順 — NeedsOverride)・
   unplaced-detail = 置き先の無い Service の読みの列(Service の名の順 — UnplacedView — unplaced と同じ Service)・
   claims = 置いた task の申告の列(task の id の順 — TaskClaim)・
   machine-compartments = machine ごとの区画の画面(machine の名の順 — MachineCompartmentsView)・worker-compartments = 名簿の worker ごとの
   持つ区画(heartbeat の返事の compartments と同じ写し — 区画を持たない worker は空の列)。
   JSON の形は coordinator/protocol/replies が綴る。"
  (#^ int now)
  (#^ (get tuple #(ServiceView ...)) services)
  (#^ (get tuple #(WorkerView ...)) workers)
  (#^ (get Table Placement) placements)
  (#^ (get dict #(str str)) unplaced)
  (#^ (get dict #(str StatusView)) statuses)
  (#^ (get tuple #(TaskRecord ...)) tasks)
  (#^ int board-keys)
  (#^ (get Table Placement) surges)
  (#^ (get tuple #(object ...)) events)
  (#^ int revision)
  (#^ (get tuple #(KeepMark ...)) keep-marks)
  (#^ (| str None) coordinator-commit)
  (setv #^ (get tuple #(GroupLimitView ...)) group-limits #())
  (setv #^ (get tuple #(NeedsOverride ...)) needs-overrides #())
  (setv #^ (get tuple #(UnplacedView ...)) unplaced-detail #())
  (setv #^ (get tuple #(TaskClaim ...)) claims #())
  (setv #^ (get tuple #(MachineCompartmentsView ...)) machine-compartments #())
  (setv #^ (get dict #(str (get tuple #(HeldCompartment ...)))) worker-compartments (field :default-factory dict)))


(defenum DrainPhase
  (DRAINING "Draining")
  (DRAINED "Drained")
  (BLOCKED "Blocked"))

;; drain の進みの段。DRAINING = まだ残りが在る・DRAINED = 残りが 0(preStop が終わる)・BLOCKED = 待てば移せる job が在り、どれも移している
;; 途中でない。待っても移せない job(能力の合う別の worker が名簿に無い — DrainProgress.unmovable)は残りに数えない(#3669)。


(defrecord DrainProgress
  "drain の進み 1 つ(drain_policy.drain-view — #2595): worker・boot = drain を頼んだ世代・superseded = 退いた世代の待ちの答えか
   (superseded-worker-view)・since-ms / until-ms / actor = drain の頼みの記録(退いた世代の答えには無い — None)・phase・remaining = まだ
   残っている job と task の名・moving(job の名 → 並べた先の worker)・blocked(job の名 → 今は移せず待っている理由)・unmovable = 待っても
   移せないので待たない job の名(能力の合う別の worker が名簿に 1 台も無い — #3669)・moving-ready(job の名 → 並べた先の準備の理由)。
   対の欄は job の名から引く表なので dict で持つ。JSON の形は coordinator/protocol/replies が綴る。"
  (#^ str worker)
  (#^ (| str None) boot)
  (#^ bool superseded)
  (#^ (| int None) since-ms)
  (#^ (| int None) until-ms)
  (#^ (| str None) actor)
  (#^ DrainPhase phase)
  (#^ (get tuple #(str ...)) remaining)
  (#^ (get dict #(str str)) moving)
  (#^ (get dict #(str str)) blocked)
  (#^ (get tuple #(str ...)) unmovable)
  (#^ (get dict #(str str)) moving-ready))


(defrecord WorkerDrainView
  "GET /workers/<名> と drain の頼みの答え(drain_policy.worker-view・superseded-worker-view — #2595): info = 名乗り・alive = heartbeat が
   lease の内か・silent-ms・superseded = 退いた世代の待ちの答えか・drain = drain の進み(drain が無ければ None)・ready = 生きていて drain
   中でない(新しい Pod の readinessProbe が見る)。JSON の形は coordinator/protocol/replies が綴る。"
  (#^ WorkerInfo info)
  (#^ bool alive)
  (#^ int silent-ms)
  (#^ bool superseded)
  (#^ (| DrainProgress None) drain)
  (#^ bool ready))


(defrecord StateReply
  "GET /state の答え(#2595): view = 状態の画面(StateView)・audit = 直近の出来事
   (30 件)・drains = drain の画面(worker の名 → DrainProgress — drain_policy.drains-view)。JSON の形(view に audit と drains を足した
   object)は coordinator/protocol/replies が綴る。"
  (#^ StateView view)
  (#^ (get tuple #(AuditEvent ...)) audit)
  (#^ (get dict #(str DrainProgress)) drains))


(defrecord WorkerReport
  "worker 1 つの最新の状態の報告(ClusterObservations.statuses の行 — 鍵 = worker の名・保存しない): at = 受けた時刻(epoch ms)・endpoint =
   worker が名乗った宛先(名乗らない旧い worker は None)・jobs = job の行の列(heartbeat の statuses の行 StatusRow から、結果の
   欄 result と task の写しを外した物 — 持ち続けるのは process の姿だけ)。#2447 で dict をこの型にした。jobs の行の last-exit-at-ms は
   最後に終わったと知れた刻(WorkerInfo.known-exits の刻と行の刻の大きい方 — cluster_policy.worker-report・#3672)。pod-ip = 報告した
   世代の Pod の IP(heartbeat の podIp — 名乗らない worker は空。job の Service の振り先の材料 — core/endpoints_policy)。"
  (#^ int at)
  (#^ (| str None) endpoint)
  (#^ (get tuple #(StatusRow ...)) jobs)
  (setv #^ str pod-ip ""))


(defrecord JobCarrier
  "job の process を今動かしている worker の世代 1 つ(core/resource_policy.job-carriers の答えの要素 — 保存しない・その場で組む): worker =
   世代の worker の名・report = その世代の最新の報告(Pod の IP を持つ)・senders = その世代の上で job の process(running・role active の
   準備の報告を window の内に送った物)の #(worker 世代の名) の組。job の Service の振り先と Service の status.serving が同じ列を読む。"
  {:tags {:context "coordinator" :role "type"}}
  (#^ str worker)
  (#^ WorkerReport report)
  (#^ frozenset senders))


(defrecord ServiceBody
  "POST /resources/Service・PUT /resources/Service/<名> の本文を Service の宣言に解いた値(本文を解く所 coordinator/protocol/request_bodies が
   作る — #2448): name = 資源の名(POST は本文の name・PUT は path の名)・job = 宣言の行を読んだ job(owner は本文の owner のまま —
   所有者を決めるのは判断)・owner = 本文の owner(無ければ None・形は判断が valid-actor で検める)・resource-version = 読んだ時の版(PUT)。"
  (#^ (| str None) name)
  (#^ ClusterJob job)
  (#^ object owner)
  (#^ (| int None) resource-version))


(defrecord LegacyJobRow
  "旧い PUT /jobs の行 1 つを Service の宣言に解いた値: name = Service の名・version = 行の resourceVersion(無ければ None)・owner = 行の
   owner(無ければ None)・job = 行を読んだ job(replicas と readiness は行に在る時だけ行の値 — 無ければ判断が今の宣言の値で埋める)・
   replicas-given / readiness-given = 行にその欄が在ったか。"
  (#^ str name)
  (#^ object version)
  (#^ object owner)
  (#^ ClusterJob job)
  (#^ bool replicas-given)
  (#^ bool readiness-given))


(defrecord LegacyJobs
  "旧い PUT /jobs の本文を解いた値: rows = 行の列(LegacyJobRow)・actor = 送り手(header X-Actor が無い時)。"
  (#^ (get tuple #(LegacyJobRow ...)) rows)
  (#^ (| str None) actor))


(defrecord RefusedJob
  "受け付けない Service の行(2026-09-27・改訂 1 の C)。旧い宣言の形の行を読み直した時と、読めない行を、coordinator を落とさずに
   持っておく: name = Service の名・row = 元の行(保存と表示のため JSON のまま)・reason = 理由。置き先・Rollout・drain・計器は
   ClusterState.jobs(受け付けた job)だけを見て、これは見ない。PUT で新しい形に書き直せば jobs へ移る。"
  (#^ str name)
  (#^ (get dict #(str object)) row)
  (#^ str reason))


(defclass [(dataclass :frozen True)] Placement []
  "置き先 = job をどの worker に置いたか(配置)。依頼(Request)とは別の物。2026-09-25 に改名(永続化の鍵は durable_kv.hy)。"
  (#^ str job)
  (#^ str worker)
  (#^ int generation)                 ; この job の置き先が変わるたびに増える(heartbeat の返事の job の行の placement)
  (#^ int since-ms))


(defclass [(dataclass :frozen True)] Drain []
  "worker の drain(2026-09-25)= その worker を空けてよいかを問う印。drain 中の worker には新しい置き先を割り当てず、上の入れ替え
   (handoff)の Service は別の worker へ並べて(surge)Ready を待ってから移し、それ以外の Service は止めて移す。
   boot = 頼みの本文が運んだ worker の process の世代(別の世代の heartbeat が来たら解ける — Pod を作り直した後の worker は空けない)。
   None = 世代を付けない頼み: worker の名前に付き、世代が替わっても頼み手の DELETE か期限まで保つ(#4177)。
   until-ms = 期限(頼み直すたびに延びる・忘れられた drain が worker を空けたままにしない)。"
  (#^ str worker)
  (#^ int since-ms)
  (#^ int until-ms)
  (setv #^ (| str None) boot None)
  (setv #^ str actor ""))


(defenum HandoffPhase
  (WAITING "WaitingReady")
  (ABANDONED "Abandoned"))


;; 入れ替え(handoff)の見張りの段。WAITING = 新の世代が動き出し、Ready を待っている(旧は退いて動いている)・
;; ABANDONED = 期限の間 Ready にならず、入れ替えを諦めた(worker は新を止めて起こし直さず、旧を動かし続ける)。


(defrecord HandoffWatch
  "入れ替え(update = handoff)の Service 1 つの期限の見張り(2026-09-26 — handoff_policy)。coordinator の状態に Service の名ごとに持ち、
   保存する(durable_kv の handoff/<名>)— 作り直しの後も諦めを保ち、止まっていた時間は期限に数えない(resume-after-downtime)。
   declaration = 見張りを始めた時の宣言の指紋(handoff_policy.declaration-fingerprint)。宣言が変われば見張りを捨てる(諦めも解ける)。
   since-ms = 新の世代(今の宣言の spec の process)を担い手の報告に初めて見た coordinator の時刻(期限の起点)。
   abandoned-ms・reason・last-report = 諦めた時だけ: 時刻・期限と最後の NotReady の理由・新の世代の最後の ReportReady(偽)の reason。"
  (#^ str declaration)
  (#^ int since-ms)
  (setv #^ HandoffPhase phase HandoffPhase.WAITING)
  (setv #^ (| int None) abandoned-ms None)
  (setv #^ str reason "")
  (setv #^ (| str None) last-report None)

  (defn #^ (get dict #(str object)) to-json [self]  ; cannot be a defk: 保存の形へ写す dataclass の口(coordinator の純粋な関数が呼ぶ)
    "保存の形(durable_kv と state-to-json が使う)。"
    {"declaration" self.declaration "sinceMs" self.since-ms "phase" self.phase.value
     "abandonedMs" self.abandoned-ms "reason" self.reason "lastReport" self.last-report})

  (defn #^ (get dict #(str object)) status-json [self #^ int timeout-ms]  ; cannot be a defk: 資源の表示の形へ写す dataclass の口(coordinator の純粋な関数が呼ぶ)
    "Service の資源の status.handoff に載せる形(段が変わる時だけ変わる — 拍ごとに版と出来事の記録を進めない)。"
    (| {"phase" self.phase.value "sinceMs" self.since-ms "timeoutSeconds" (/ timeout-ms 1000)}
       (if (= self.phase HandoffPhase.ABANDONED)
           {"abandonedMs" self.abandoned-ms "reason" self.reason "lastNotReadyReport" self.last-report}
           {}))))


;; --- 版の判定(2026-09-29・#1013) -------------------------------------------------------------
;; Service ごとに「指定の版(spec.revision)が実際に仕事をしているか」を coordinator が答える(resource_policy.version-state)。
;; 材料の判定(running-process・入れ替えの見張り・停止の述語)の答えは、理由の文ではなく下の閉じた型で運ぶ — version-state は種類を
;; 網羅の match で状態へ写し、文を読んで分けない。

(defenum TaskUnplacedKind TASK-LIMITED TASK-UNDECLARED TASK-NO-COMPARTMENT TASK-COMPARTMENT-FULL)


;; 待っている task を置けない理由(cluster_policy.place-tasks が detail に書く文の種類 — cluster_policy.task-unplaced-text・ADR-DOE-CLUSTER-005 R8)。
;; 種類そのものも TaskRecord.unplaced-kind に持ち、GET /state の task 行の unplacedKind に出す(綴りの表は replies.TASK-UNPLACED-KIND-NAMES)。
;; 門の内の task(ungated でない)だけが待つ。TASK-LIMITED = task の名乗った組の同時数の上限(系の宣言の GroupLimit の値)に達している・
;; TASK-UNDECLARED = task の名乗った組が系の宣言に無い(受けた後に資源 GroupLimit が消された・宣言の前の保存から読み直した — 宣言される
;; まで待つ・2026-10-12)・TASK-NO-COMPARTMENT = 能力と版の合う置ける worker のどれも tasks 区画を持たない(資源 MachineCompartments の
;; どの行も名指さない — 宣言されるまで待つ)・TASK-COMPARTMENT-FULL = tasks 区画を持つ worker は在るが、どの区画も、置いた task の申告の
;; 和にこの task の申告(memory か CPU)を足すと区画の宣言を越える(置いた task が終わるまで待つ — R5)。2026-11-12 までの測った空きの
;; 理由(TASK-NO-ROOM・TASK-NO-MEMORY・TASK-RESERVED・TASK-BACKGROUND-RESERVED・TASK-UNMEASURED)は置き方が測った空きを読まなく
;; なったので無い(行き先は ADR-DOE-CLUSTER-005 の WAIT-REASON-DESTINATIONS)。


(defenum NotReadyKind
  NO-DECLARATION NO-REPLICAS WAITING-PREVIOUS-HOLDER NO-ELIGIBLE-WORKER NO-ROOM CARRIER-SILENT NOT-RUNNING
  REVISION-MISMATCH NO-INSTANCE SPEC-MISMATCH PLACEMENT-MISMATCH)


;; running-process が ok でない理由の種類(答えの dict の "kind")。宣言が無い・replicas 0・置き先が無い 3 種(UnplacedKind と同じ)・
;; 担い手の報告が古い(Unknown の間も同じ種類)・担い手の行の phase が running でない・版の違い・process の世代を報告しない・
;; 設定の指紋の違い・割り当ての世代の違い。


(defenum VersionState
  (CURRENT "Current")
  (UPDATING "Updating")
  (BLOCKED "Blocked")
  (STOPPED "Stopped")
  (UNKNOWN "Unknown"))


;; 版の判定の 5 値(Service の資源の status.version.state の綴り — 外へ見せる約束)。Current = 指定の版の process が仕事をしていて、
;; 退いた旧い process が生きていない(健康 readiness は含まない)・Updating = 指定の版へ移っている途中・Blocked = 待っても指定の版へ
;; 進まない・Stopped = 止めている・Unknown = 担い手の報告が途絶えていて分からない。


(defrecord VersionVerdict
  "版の判定の答え(resource_policy.version-state)。reason = 人が読む理由(Current は空)。"
  (#^ VersionState state)
  (#^ str reason))


(defrecord LiveProcess
  "Service の process が生きている行 1 つの事実(resource_policy.live-processes — 判定ではない)。revision = 動いている版
   (process を持つ行なら worker が必ず載せる。載せない行の None は埋めずにそのまま運ぶ)・retired = 入れ替えで退いた旧い process の
   行か(行の retiredFrom が Service の名)。"
  (#^ (| str None) revision)
  (#^ bool retired))


;; --- 保存しない k8s の観測(#2728 J1)---------------------------------------------------------------------------------------
;;
;; Rollout の調停の拍(core/program.rollout-tick)が k8s から読んだ物。ClusterState.observations(ClusterObservations)の表に置き、
;; 版の比べ(resource_policy.stamp の dirty-keys)と保存の差分(protocol/durable_kv の SOURCE-GROUPS)の外に在る — 観測を書いても
;; 資源の版も保存の行も動かない。k8s の JSON を型へ解くのは答え手(coordinator/protocol/kube)の 1 点で、core は型の値だけを読む。

(defwire DeploymentReading
  "k8s の Deployment を読んだ答え 1 つ(読みの束の答え — protocol/kube が k8s の JSON から解く・Rollout が見る欄だけ): spec-replicas = 宣言の台数・replicas /
   ready-replicas / available-replicas / updated-replicas = status の台数・generation = 宣言の世代・observed-generation = controller が
   見た世代・annotations = metadata.annotations(中を読まない — 資源の画面へそのまま写すだけ)。欄の名と順は GET /resources/Rollout の
   status.observed の行の形と同じ(coordinator/protocol/replies が dump で綴る)ので、既定値を持たせない(dump は既定値の欄を省く)。"
  {:tags {:context "coordinator" :role "type" :reads "json"} :names :camel :unknown :ignore}
  (#^ int spec-replicas)
  (#^ int replicas)
  (#^ int ready-replicas)
  (#^ int available-replicas)
  (#^ int updated-replicas)
  (#^ int generation)
  (#^ int observed-generation)
  (#^ OpaqueJson annotations))


(defrecord DeploymentSeen
  "読めた Deployment の観測(Rollout の相手の Ready / 止まったの判じと、台数の食い違いの材料): reading = k8s の答え・at = 読んだ時刻(epoch ms)。"
  (#^ DeploymentReading reading)
  (#^ int at))


(defrecord DeploymentUnreadable
  "読めなかった Deployment の観測(Rollout はこの相手を Unknown と扱い、台数を変えない): error = 理由・at = 試した時刻(epoch ms)。"
  (#^ str error)
  (#^ int at))


(defrecord NodeLabelsSeen
  "読めた node の label(worker の能力の導出の材料 — cluster_policy.with-derived-capabilities): labels = label の鍵 → 値・
   at = 読んだ時刻(epoch ms)。"
  (#^ (get Table str) labels)
  (#^ int at))


(defrecord JobServicePort
  "job の Service の口 1 つ(k8s の Service の spec.ports の行 — protocol/kube が JSON から解く): name = 口の名(EndpointSlice の口に同じ名で
   書く — kube-proxy は Service の口と slice の口を名で結ぶ)・target-port = Pod の中で job が待ち受ける口(数。名の targetPort は解く相手の
   Pod の口の名が無いので読みで外す)・protocol = TCP・UDP・SCTP。"
  {:tags {:context "coordinator" :role "type"}}
  (#^ str name)
  (#^ int target-port)
  (#^ str protocol))


(defrecord JobService
  "振り先を coordinator が書く job の Service 1 つ(label kube_service_model.JOB-ENDPOINTS-LABEL を持つ Service — protocol/kube が k8s の
   JSON から解く): namespace・name・uid = Service の uid(EndpointSlice の ownerReference — Service が消されれば k8s の GC が slice も
   消す)・job = label の値(振り先にする job の名)・ports = 口の列(Service の宣言の順)。"
  {:tags {:context "coordinator" :role "type"}}
  (#^ str namespace)
  (#^ str name)
  (#^ str uid)
  (#^ str job)
  (#^ (get tuple #(JobServicePort ...)) ports))


(defrecord JobServicesSeen
  "読めた namespace 1 つの job の Service の一覧(見張りの今 — core/endpoints_policy の振り先の宛て): services = Service の列(名の順)・
   at = 受け取った刻(epoch ms)。"
  {:tags {:context "coordinator" :role "type"}}
  (#^ (get tuple #(JobService ...)) services)
  (#^ int at))


(defrecord JobServicesUnreadable
  "読めなかった namespace 1 つの job の Service の一覧(届かない・断られた — その namespace の slice は書き直さず、前に書いた物が残る):
   error = 理由・at = 受け取った刻(epoch ms)。"
  {:tags {:context "coordinator" :role "type"}}
  (#^ str error)
  (#^ int at))


(defrecord JobEndpointSlice
  "coordinator が job の Service の振り先として書く EndpointSlice 1 つの宣言(core/endpoints_policy.wanted-slices が決め、protocol/kube が
   k8s の JSON へ綴る): namespace・service = Service の名(slice の名と label kubernetes.io/service-name の値)・service-uid = Service の
   uid(ownerReference)・job = 振り先の job の名・addresses = Ready で active な process の在る worker の世代の Pod の IP(重ねない・順)・
   ports = Service の口の列。"
  {:tags {:context "coordinator" :role "type"}}
  (#^ str namespace)
  (#^ str service)
  (#^ str service-uid)
  (#^ str job)
  (#^ (get tuple #(str ...)) addresses)
  (#^ (get tuple #(JobServicePort ...)) ports))


(defrecord SliceWritten
  "書けた slice 1 つ(ClusterObservations.endpoint-slices の行): slice = 書いた宣言・at = 書いた刻(epoch ms — 同じ宣言でも
   endpoints_policy.RESYNC-MS ごとに書き直し、手で変えた slice を戻す)。"
  {:tags {:context "coordinator" :role "type"}}
  (#^ JobEndpointSlice slice)
  (#^ int at))


(defrecord SliceRefused
  "書けなかった slice 1 つ(ClusterObservations.endpoint-slices の行 — endpoints_policy.RETRY-MS の後に書き直す): slice = 書こうとした
   宣言・error = 理由・at = 試した刻(epoch ms)。"
  {:tags {:context "coordinator" :role "type"}}
  (#^ JobEndpointSlice slice)
  (#^ str error)
  (#^ int at))


(defrecord NodeLabelsUnreadable
  "読めなかった node の label(その node の worker は前に導いた能力を保つ): error = 理由・at = 試した時刻(epoch ms)。"
  (#^ str error)
  (#^ int at))


;; --- 保存しない Service の process の報告(#2756 J2)-----------------------------------------------------------------------
;;
;; service の process が拍ごとに送る準備の報告(ReportReady)と計器の報告(ReportMetrics)。POST /resources/Service/<名>/readiness・
;; …/metrics の本文の JSON を道の型(coordinator/intent/request_bodies の ReadinessBody・MetricsBody)へ解くのは受け口の 1 点
;; (coordinator/protocol/request_bodies.body-of)で、core の受け取り(resource_policy.record-readiness・metrics_policy.record-metrics)は
;; 型の値に受けた時刻を添えてこの記録にする。ClusterState.observations の readiness・metrics の表に Service の名ごとに置く(process の
;; 世代ごとに最新 1 つ・置き先の process の報告は必ず残し、置き先でない送り手は直近の数世代 — 古い順の tuple・resource_policy.keep-report)。保存の差分(durable_kv の SOURCE-GROUPS)の外。readiness の表だけは Service の
;; status.ready の材料なので、版の比べ(resource_policy.dirty-keys)が読む(計器の表は読まない — 計器は資源の状態を変えない)。

(defrecord ReportOrigin
  "報告を送った process の世代と受けた時刻(準備の報告と計器の報告で同じ欄 — 数えるのは今の process の報告だけ・resource_policy.
   report-matches): worker = 担い手の worker・pid = process の番号・revision = 版・instance = 世代の名・attempt = 試行の番号(送られた型の
   まま — 資源の画面の status.lastReadiness が JSON へそのまま返す)・spec-hash = 起こした spec の指紋・placement = 割り当ての世代・
   at = coordinator が受けた時刻(epoch ms)。旧い process が欠いた欄は None。"
  (#^ str worker)
  (#^ (| int None) pid)
  (#^ str revision)
  (#^ (| str None) instance)
  (#^ (| str int None) attempt)
  (#^ (| str None) spec-hash)
  (#^ (| int None) placement)
  (#^ int at))


(defrecord ReadinessReport
  "準備の報告(ReportReady)1 つ: origin = 送り手の世代と受けた時刻・ready = 準備できたか・reason = 理由・role = active(仕事をしている)か
   standby(lease を他が持つ間の待機)。ready・reason・role の揃え方は shared/core/readiness_report.reported-readiness(fake と同じ)。"
  (#^ ReportOrigin origin)
  (#^ bool ready)
  (#^ str reason)
  (#^ str role))


(defrecord MetricsReport
  "計器の報告(ReportMetrics)1 つ(名と値の検めを通った物 — metrics_policy.metrics-refusal): origin = 送り手の世代と受けた時刻・
   counters / gauges = 計器の名 → 値・durations = 名 → 合計の秒と回数。報告に無い族は空の表。GET /metrics が名の順に綴る。"
  (#^ ReportOrigin origin)
  (#^ (get Table (| int float)) counters)
  (#^ (get Table (| int float)) gauges)
  (#^ (get Table DurationRow) durations))


(defrecord ClusterObservations
  "coordinator が外から読んだ・受けた、保存しない観測の置き場(ClusterState.observations — 上の 2 つの註)。deployments = 「ns/名」→
   Deployment の最後の観測・nodes = node の名 → label の最後の観測(どちらも読み直す間隔を決める at を持つ)・readiness = Service の名 →
   準備の報告の列・metrics = Service の名 → 計器の報告の列(どちらも process の世代ごとに最新 1 つ・古い順・置き先の process の報告は
   他の送り手に押し出されない — resource_policy.keep-report)・statuses = worker の名 → その worker の最新の状態の報告(heartbeat ごとに
   置き換える — #2904)・elder-statuses = 「<名>/<退いた世代>」→ 同じ名の新しい世代が名乗った後も job を動かしている退いた世代の
   最新の状態の報告(その世代の組 SupersededRun が持つ job の行だけ — 受け渡しの間、job を今動かしている process の行を Service の
   観測に出すため。鍵は保存の superseded/<名>/<世代> と同じで、組が外れた歩で一緒に外す — cluster_policy.elder-statuses-after)・
   retired-statuses = 「<名>/<退いた世代>」→ その世代から最後に受けた状態の報告の全部の行(報告の刻 at = その世代から最後に聞いた刻 —
   退いた世代が lease の窓を越えて黙った時に止まったと判じ、その報告の process の担い手を盤から外すため。外した歩で行も外す —
   cluster_policy.sweep-stopped-generations)。job-services = namespace → job の Service の一覧の最後の観測(見張りの今 — 名乗りの
   ClusterNaming.job-service-namespaces の namespace だけ)・endpoint-slices = 「namespace/Service の名」→ coordinator が最後に書いた・
   書けなかった EndpointSlice(core/endpoints_policy — 書き直しの要否の比べの相手)。"
  (setv #^ (get Table (| DeploymentSeen DeploymentUnreadable)) deployments (field :default-factory (partial table-of #())))
  (setv #^ (get Table (| NodeLabelsSeen NodeLabelsUnreadable)) nodes (field :default-factory (partial table-of #())))
  (setv #^ (get Table (get tuple #(ReadinessReport ...))) readiness (field :default-factory (partial table-of #())))
  (setv #^ (get Table (get tuple #(MetricsReport ...))) metrics (field :default-factory (partial table-of #())))
  (setv #^ (get Table WorkerReport) statuses (field :default-factory (partial table-of #())))
  (setv #^ (get Table WorkerReport) elder-statuses (field :default-factory (partial table-of #())))
  (setv #^ (get Table WorkerReport) retired-statuses (field :default-factory (partial table-of #())))
  (setv #^ (get Table (| JobServicesSeen JobServicesUnreadable)) job-services (field :default-factory (partial table-of #())))
  (setv #^ (get Table (| SliceWritten SliceRefused)) endpoint-slices (field :default-factory (partial table-of #()))))


(defrecord ObservedDeployment
  "資源の画面の Rollout の相手の Deployment 1 つ: key = 相手の鍵(rollout_policy.target-key)・seen = 最後の観測(まだ読んでいなければ None)。"
  (#^ str key)
  (#^ (| DeploymentSeen DeploymentUnreadable None) seen))


(defrecord ServiceObserved
  "資源の画面の Service の観測(resource_policy.resource-view — #2595): ready-reason = 準備の判定の理由・last-readiness = 最後に受けた準備の
   報告(無ければ None — JSON の形は coordinator/protocol/replies が綴る)・process = 置き先の worker で job を今動かしている process の
   行(世代の受け渡しの間は、新しい世代が running を報告するまで退いた世代の行 — resource_policy.carrying-row)・version = 版の判定・
   running = 生きている process の版の列・unplaced = 置き先が無ければその読み(UnplacedView — 置かれていれば None)・
   process-boot = process の行を報告した世代(分からなければ None)・process-elder = その行が退いた世代の物か。"
  (#^ str ready-reason)
  (#^ (| ReadinessReport None) last-readiness)
  (#^ (| StatusRow None) process)
  (#^ VersionVerdict version)
  (#^ (get tuple #(LiveProcess ...)) running)
  (setv #^ (| UnplacedView None) unplaced None)
  (setv #^ (| str None) process-boot None)
  (setv #^ bool process-elder False))


(defrecord WorkerObserved
  "資源の画面の Worker の観測: silent-ms = 最後の連絡からの長さ・alive = heartbeat が lease の内か。"
  (#^ int silent-ms)
  (#^ bool alive))


(defrecord TaskObserved
  "資源の画面の Task の観測: task = task の行(要約の JSON は protocol が綴る)。"
  (#^ TaskRecord task))


(defrecord RolloutObserved
  "資源の画面の Rollout の観測: observed = 相手の Deployment ごとの最後の観測(spec の from → to の順・Deployment の相手だけ)。
   JSON の形(鍵 → 観測の object か null)は coordinator/protocol/replies が綴る。"
  (#^ (get tuple #(ObservedDeployment ...)) observed))


(defrecord ResourceView
  "GET /resources/<種類>/<名> の資源 1 つ(resource_policy.resource-view — #2595): kind・name・meta = 版の記録(無ければ None)・spec と status =
   版を進める比べる単位(resource_policy.snapshot の行 — 差分が出来事の記録の changes に JSON の値のまま残るので、ここも JSON の値で持つ)・
   observed = 種類ごとの変わりやすい観測(比べる単位に入れない物)。JSON の形は coordinator/protocol/replies が綴る。"
  (#^ str kind)
  (#^ str name)
  (#^ (| ResourceMeta None) meta)
  (#^ (get dict #(str object)) spec)
  (#^ (get dict #(str object)) status)
  (#^ (| ServiceObserved WorkerObserved TaskObserved RolloutObserved None) observed))


(defrecord ResourceSchema
  "GET /resources の答え: 宣言の道具が書く前に読む、この coordinator の資源の spec が受ける欄の組。spec-fields = 種類の名 → 受ける欄の名
   (名の順 — 今は GroupLimit。受け口の検めが読む同じ値から答え、手で写した表を持たない)・coordinator-commit = この process の doeff の版
   (読めなければ None — JSON の欄を書かない)。宣言の道具は受けない欄を除いて書き、除いた欄を呼び手へ返す。"
  (#^ (get dict #(str (get tuple #(str ...)))) spec-fields)
  (setv #^ (| str None) coordinator-commit None))


(defrecord ResourceList
  "GET /resources/<種類> の答え: kind・revision = coordinator 全体の版・items = 資源の画面の列(鍵の順)。"
  (#^ str kind)
  (#^ int revision)
  (#^ (get tuple #(ResourceView ...)) items))


(defrecord RowConflict
  "旧い一括の宣言(PUT /jobs)で書けなかった行 1 つ(resource_policy.legacy-put-jobs — #2614): name・message = 理由・current = いまの版
   (版の食い違いの時だけ)。"
  (#^ str name)
  (#^ str message)
  (setv #^ (| int None) current None))


(defrecord ErrorReply
  "断った要求の答えの本文(#2614): message = 理由の文・current = いまの版(版の食い違いの時だけ)・conflicts = 書けなかった行・open = 終わって
   いない task の本数(上限の時だけ)・fault = coordinator の中の欠陥か(送り手の誤りでないことを名乗る)。JSON の形({error …})は
   coordinator/protocol/replies が綴り、付け足しの欄は在る時だけ書く。"
  (#^ str message)
  (setv #^ (| int None) current None)
  (setv #^ (| (get tuple #(RowConflict ...)) None) conflicts None)
  (setv #^ (| int None) open None)
  (setv #^ bool fault False))


(defrecord BoardTally
  "盤の行の集計(ClusterState.board-tally): rows = 行の数・bytes = 行の size の合計・expiring = 期限つきの行の数・floor = 期限つきの
   行の期限の下限(epoch ms — どの期限つきの行の expires-ms もこれより前でない・期限つきの行が無ければ None)。盤の書きごとに
   cluster_policy.board-written が足し引きして持ち回る(全行を読み直さない)。保存しない(読み直しで求め直す)。
   floor は下限で、ちょうどいちばん早い期限とは限らない: 書きは期限を足すたびに小さい方を取り、消し・期限の延ばしでは動かさない
   (いちばん早い行を消すたびに全行を読み直さない)。期限の来た行の掃除(cluster_policy.sweep-board)は、floor が来るまで全行を読まず、
   来た時に全行を読んで期限の来た行を消し、floor を残りのいちばん早い期限に求め直す。"
  (#^ int rows)
  (#^ int bytes)
  (#^ int expiring)
  (#^ (| int None) floor))


(defrecord BoardUsage
  "盤の使い方と上限(cluster_policy.board-usage — #2614): rows = 行の数・bytes = 値の合計の byte 数・expiring = 期限つきの行の数・
   max-rows / max-bytes / max-value-bytes = 上限。容量の判断・計器・容量で断った答えが読む。"
  (#^ int rows)
  (#^ int bytes)
  (#^ int expiring)
  (#^ int max-rows)
  (#^ int max-bytes)
  (#^ int max-value-bytes))


(defrecord BoardRead
  "GET /board の答え(#2614): entries = 前置きに合う行の #(鍵 盤の行) の組(鍵の順 — 盤の行の object のまま運ぶ。読みのたびに行ごとの
   写しを作らず、綴りの 1 点が行の object ごとに 1 度だけ綴った断片を使い回す — 2026-11-13)・with-versions = 版も見せるか(問いの
   withVersions)。JSON の形(鍵 → 値、または鍵 → {value resourceVersion})は coordinator/protocol/replies が綴る。"
  (#^ (get tuple #((get tuple #(str BoardRow)) ...)) entries)
  (#^ bool with-versions))


(defrecord BoardWritten
  "盤の書きが通った答え(cluster_policy.board-write — #2614): version = 行の新しい版(消した時は None)。"
  (#^ (| int None) version))


(defrecord BoardConflict
  "盤の compare-and-set が合わなかった答え(409): current = いまの値・version = いまの版・reason = lease の行を追い出せない理由
   (lease の行への直の書きの時だけ)。"
  (#^ object current)
  (#^ int version)
  (setv #^ (| str None) reason None))


(defrecord BoardRefused
  "盤の書きを断った答え: reason = 理由・usage = 盤の使い方(容量で断った時だけ — 507)。期限の誤りは 400。"
  (#^ str reason)
  (setv #^ (| BoardUsage None) usage None))


(defrecord TaskAccepted
  "POST /tasks の答え(cluster_policy.submit-task — #2614): id = 作った task の id。"
  (#^ str id))


(defrecord TaskProgress
  "GET /tasks/<id> の答え(cluster_policy.poll-task): いまの様子 — phase・worker・detail・result・failure-kind・retryable(TaskRecord の欄)。"
  (#^ str phase)
  (#^ (| str None) worker)
  (#^ str detail)
  (#^ (| str None) result)
  (#^ str failure-kind)
  (#^ bool retryable))


(defrecord TaskMissing
  "GET /tasks/<id> で task を知らない答え(呼び手が落とした・lease が切れた): id = 問われた id。JSON は {phase: missing}。"
  (#^ str id))


(defrecord TaskResultTaken
  "POST /tasks/<id>/result の答え(cluster_policy.absorb-task-result): accepted = この届けで結果を写したか(終わった task への 2 度目の
   届けは False)・phase = task のいまの段。"
  (#^ bool accepted)
  (#^ str phase))


(defrecord TaskDropped
  "DELETE /tasks/<id> の答え: id = 取り下げた task の id(知らない id でも答えは同じ)。"
  (#^ str id))


(defrecord DetachedSubmitted
  "PUT /detached/<key> の答え(detached_policy.submit-detached — #2614): key・id = task の id・created = この頼みで作ったか(同じ key の
   行が在れば False)・phase。"
  (#^ str key)
  (#^ str id)
  (#^ bool created)
  (#^ str phase))


(defrecord DetachedProgress
  "GET /detached/<key> の答え(detached_policy.detached-view): いまの様子 — key・id・phase・detail・result・worker・failure-kind・retryable。"
  (#^ str key)
  (#^ str id)
  (#^ str phase)
  (#^ str detail)
  (#^ (| str None) result)
  (#^ (| str None) worker)
  (#^ str failure-kind)
  (#^ bool retryable))


(defrecord DetachedUnknown
  "GET /detached/<key> で key の行が無い答え(JSON は {key phase: unknown})。"
  (#^ str key))


(defrecord DetachedWarming
  "GET /detached/<key> の 503: coordinator が起きた直後で、行の無い key を知らないと言えない(detached_policy.detached-read)。phase = warming
   の名(detached_model.WARMING-PHASE)・reason = 理由の文。"
  (#^ str key)
  (#^ str phase)
  (#^ str reason))


(defrecord DetachedCancelled
  "POST /detached/<key>/cancel の答え: cancelled = この頼みで取り消したか・phase = いまの段(行が無ければ unknown)。"
  (#^ str key)
  (#^ bool cancelled)
  (#^ str phase))


(defrecord DetachedRetargeted
  "POST /detached/<key>/retarget の答え(detached_policy.retarget-detached — 2026-11-17): moved = この頼みで置き先を替えたか・phase = いまの段
   (行が無ければ unknown)・needs = 答えの刻の needs(名の順 — 行が無ければ空)・detail = 替えなかった訳の 1 句(替えた時は空)。"
  (#^ str key)
  (#^ bool moved)
  (#^ str phase)
  (#^ (get tuple #(str ...)) needs)
  (#^ str detail))


(defrecord TargetView
  "Rollout の相手 1 つの観測(api_policy.target-view が作り rollout_policy.rollout-step が読む — #2614): ready = Ready | NotReady | Unknown・
   stopped = 止まっているか(観測が無い・古い時は None)・spec-replicas = 宣言の台数(知らなければ None)・reason = 人が読む理由。"
  (#^ str ready)
  (#^ (| bool None) stopped)
  (#^ (| int None) spec-replicas)
  (#^ str reason))


(defrecord ProgramStored
  "PUT /programs/<sha> の答え(program_policy.program-write — #2614): sha = 置いた Program のキー。"
  (#^ str sha))


(defrecord DetachedReleased
  "DELETE /detached/<key> の答え: released = この頼みで行を消したか(行が無ければ False)。"
  (#^ str key)
  (#^ bool released))


(defclass [(dataclass :frozen True)] ClusterNaming []
  "クラスタが外の系(k8s の Deployment・Node)と取り交わす名。どれも配備する側(composition root の引数)が決める。
   owner-annotation = Rollout が台数を持つ Deployment に付ける annotation の鍵。
   owner-scope      = その値の頭に付ける、このクラスタの名(「<scope>/Rollout/<名> replicas=<n>」)。
   node-capabilities = node の label から導く能力 #(#(label の鍵 値 能力の名) …)(ADR-DOE-CLUSTER-001 R4b・改訂 1 の I)。ここに在る能力は
                      worker が自分で名乗っても受けない — coordinator が worker の置かれた node の label を読んで足す(会社の機体の境界を
                      worker の自己申告に任せない)。既定 = company-machine を label doeff.dev/company-machine=true から。
   job-service-namespaces = job の Service(label kube_service_model.JOB-ENDPOINTS-LABEL を持つ Service)を見張り、その振り先の
                      EndpointSlice を coordinator が書く namespace の列(core/endpoints_policy)。既定 = 空(書かない)。"
  (setv #^ str owner-annotation "doeff-cluster/replicas-owned-by")
  (setv #^ str owner-scope "doeff-cluster")
  (setv #^ (get tuple #((get tuple #(str str str)) ...)) node-capabilities #(#("doeff.dev/company-machine" "true" "company-machine")))
  (setv #^ (get tuple #(str ...)) job-service-namespaces #()))


;; 受け入れる本文の版の範囲(送り手の版 PROTOCOL-FORMAT は shared/intent/protocol.hy)。
(setv ACCEPTED-FORMATS #(1))


(defclass [(dataclass :frozen True)] TaskRecord []
  "task 1 本。phase = queued | preparing | assigned | finished | code-failed | failed(切り離した task は + version-mismatch | lost | cancelled)。
   preparing = 実行環境の task を、その env を準備済みでない worker に置いた(worker が準備してから走る・冷たい起動)。worker が準備済みを
   名乗った拍に assigned へ進む。担い手の数・送る task・報告の吸い上げでは assigned と同じに扱う(PLACED-PHASES)。
   result = worker が返した結果の blob(TaskSucceeded / TaskFailed の cloudpickle)。finished で None なら結果なし。
   program = 詰めた Program の置き場のキー(sha256 — 本体は /programs/<sha>。service の宣言の行と同じ運び方 — ADR-DOE-CLUSTER-001 R3b)。
   行が在る間(終わって結果を保持している間も)置き場の Program を参照し続ける(program_policy.program-refs)。None = 2026-09-27 より前の
   形で読んだ終わった行(Program を持たない)。"
  (#^ str id)
  (#^ str name)
  (#^ (| str None) program)
  (#^ str revision)
  (#^ (get tuple #(ComponentVersion ...)) versions)   ; 送り手の版(名の順)
  (#^ (get tuple #(str ...)) needs)                    ; 要る能力の名(名の順)
  (#^ int lease-ms)
  (#^ int lease-until-ms)
  (#^ int submitted-ms)
  (setv #^ str phase "queued")
  (setv #^ (| str None) worker None)
  (setv #^ (| str None) result None)
  (setv #^ str detail "")
  (setv #^ (| int None) started-ms None)
  (setv #^ (| int None) finished-ms None)
  ;; --- 切り離した task(2026-09-25・SubmitDetached — detached_model.hy)---
  ;; detached = 呼び手の問い合わせと寿命を切り離した task。key = 呼び手の決めた job id(送り直しても同じ行)。
  ;; boot = 置いた時の worker の process の世代。lease は置いた世代の heartbeat だけが延ばし、置いた世代の heartbeat が lease の間
  ;; 止まったら phase = lost(走らせ直しを名乗った task は次の試行 — 下の rerun)。同じ名の別の世代の heartbeat は延ばしも lost にもしない(2026-09-27)。
  ;; retain-ms = 終わった後に結果を持っておく長さ。
  ;; 切り離した task だけが使う phase: version-mismatch | lost | cancelled。
  (setv #^ bool detached False)
  (setv #^ (| str None) key None)
  (setv #^ (| str None) boot None)
  (setv #^ int retain-ms 0)
  ;; reported = 置いた世代が状態の報告にこの task の行を一度でも載せた(子 process を起こした)。止まり始めた世代の報告から行が消えた時、
  ;; 報告済みの task は走らせ直さず lost で終え、未報告の task だけを置き直しの待ちへ戻す(cluster_policy の absorb-task-reports —
  ;; 2026-10-10 に作り直しの後の次の世代で 2 度走った)。この欄の無い旧い行は False で読む。
  (setv #^ bool reported False)
  ;; --- 実行環境(runtime env・2026-09-26)---
  ;; runtime-env = 宣言の JSON(runtime_env_model の runtime-env->json の形)。在れば worker の版と比べずに置き(版の突き合わせは
  ;; env の root の中の子 process が行う)、worker は env の root を準備してから走らせる。準備の失敗(phase env-failed)は
  ;; failure-kind と retryable を持つ。一時の失敗は、試した worker(avoid)を避けて env-attempts が ENV-RETRIES になるまで置き直す。
  (setv #^ (| (get dict #(str object)) None) runtime-env None)
  (setv #^ int env-attempts 0)
  (setv #^ (get tuple #(str ...)) avoid #())
  (setv #^ str failure-kind "")
  (setv #^ bool retryable False)
  ;; --- 子の環境変数(2026-09-28)---
  ;; environ = 送り手の effect の :environ(名の順の #(名 値) の tuple — service の JobSpec.environ と同じ形)。heartbeat の返事で worker へ
  ;; 運び、worker は service と同じ路(ProcessHost.launch)で子の環境変数に置く。この欄の無い行(2026-09-28 より前)は空で読む。
  (setv #^ (get tuple #((get tuple #(str str)) ...)) environ #())
  ;; --- 置く順と同時数(2026-10-11)---
  ;; priority = 置く順の優先(大きいほど先・既定 0)。待っている task は (優先の大きい順, id) で置く。負の優先の task(背景の仕事)は
  ;; worker の予約(measured_room.reserve-of)の半分(切り上げ)を使わない(置いた後にもその数の空きが残る worker にだけ置く・2026-10-14 に予約の全部から半分へ)— 背景の仕事が何本積まれても、予約の半分は
  ;; 優先 0 以上の task(配備の組み立てなど)に残る。limits = 名乗った同時数の上限の組(TaskLimit の tuple — 値と範囲は系の宣言の
  ;; GroupLimit・2026-10-12)。どちらも欄の無い旧い行は既定で読む。優先 KEEP-NOW-PRIORITY 以上の task は、memory の空きだけで置けなければ
  ;; 待った長さを問わず worker の空きを取っておく(measured_room の頭の註の急ぎの task の取っておき・2026-11-10)。
  (setv #^ int priority 0)
  (setv #^ (get tuple #(TaskLimit ...)) limits #())
  ;; --- 終わりの知らせ先(2026-10-21)---
  ;; notify = 送り手の名乗った知らせ先(空 = 知らせない)。終わりへ移った歩で出口(ClusterState.outbox)に 1 度だけ積む(detached_policy.outbox-noted)。
  ;; この欄の無い旧い行は空で読む。
  (setv #^ str notify "")
  ;; --- queued の期限超えの知らせ(2026-10-29)---
  ;; queued-noticed-ms = 知らせ先を名乗った task が queued のまま期限(ClusterTiming.queued-notice-ms)を越え、出口へ待ちの行を積んだ刻
  ;; (None = まだ積んでいない)。積んだ印で、待ち続けても・読み手が受領して行を外しても 2 度目を積まない(detached_policy.queued-noticed)。
  ;; この欄の無い旧い行は None で読む。
  (setv #^ (| int None) queued-noticed-ms None)
  ;; --- memory の要り(2026-11-02)---
  ;; memory-mib = 送り手の名乗った 1 本の山(MiB)。置き先は測った memory の空きから「要り − 今の使い」を予約し、要りが入る worker に
  ;; だけ置く(measured_room)。None = 名乗らない(切り離さない task・欄の前の行 — measured_room.UNDECLARED-TASK-MIB と見込む)。
  (setv #^ (| int None) memory-mib None)
  ;; --- 担い手が消えた時の走らせ直し(2026-11-04)---
  ;; rerun = 送り手が「担い手が消えたら走らせ直す」と名乗った(偽 = 今までどおり lost で終わる)。attempt = 何度目の試行か(1 から)。
  ;; 走らせ直すと key はそのまま・行の id だけが替わる(cluster_policy.gone-detached — 前の試行の process の報告と結果の届けを id で除く)。
  ;; 欄の無い旧い行は名乗らない・試行 1 で読む。
  (setv #^ bool rerun False)
  (setv #^ int attempt 1)
  ;; --- 予定した退きを走らせ直しの上限に数えない(2026-11-05)---
  ;; losses = 予定した退きの外で担い手が消えた試行と、worker の見張りが要りの越えで止めた試行の数(走らせ直しの上限 RERUN-LIMIT に数えた
  ;; 回数 — cluster_policy.gone-detached・over-need-detached)。
  ;; 予定した退き(止まり始めた世代の報告で消えた試行・drain の掛かった世代の lease 切れ)は worker の側の操作なので数えない。attempt は
  ;; 試行ごとに増える(行の id の番号)ので、数えた回数は別の欄で持つ。
  ;; retiring = 担い手の世代に drain が掛かったまま、その世代が退いた印(訳の 1 句 — 空 = 印なし)。世代つきの drain は新しい世代の
  ;; heartbeat で解ける(cluster_policy.absorb-boot)ので、前の世代の lease が切れる刻には drain の行がもう無い — 解ける拍に task へ写す。
  ;; rerun-note = この試行を積み直した訳(前の試行が予定した退きか消失かと、上限に数えた消失の数 — 空 = 最初の試行)。待つ間の detail の
  ;; 頭に残す(cluster_policy.waiting-detail — 置き先の無い拍の待ちの文で消さない)。
  ;; 欄の無い旧い行は losses = attempt − 1(前の試行を全部数えた)・印なし・訳なしで読む。
  (setv #^ int losses 0)
  (setv #^ str retiring "")
  (setv #^ str rerun-note "")
  ;; --- 形ごとの測った山(2026-11-10)---
  ;; shape = 送り手の名乗った仕事の形(不透明な文字列 — 同じ形の task は同じ程の memory を使うと送り手が約束する印・空 = 名乗らない)。
  ;; peak-mib = worker の測りが名乗ったこの task の今の使いの最大(MiB — None = まだ測りに出ていない)。置き先は task の要りを、この task の山と
  ;; 同じ形の行(保持の間の終わった行を含む)の山の最大から数え、同じ形に終わりまで走った行が在れば名乗りを下限にしない
  ;; (measured_room.learned-need)— 名乗りより大きく伸びた task は自分の山で予約を続け、同じ形の次の task はその山で置かれ、名乗りが
  ;; 実の山より大きい形は山 + 余裕で数える。欄の無い旧い行は名乗らない・測っていないで読む。
  (setv #^ str shape "")
  (setv #^ (| int None) peak-mib None)
  ;; --- 測った空きの門の外(2026-11-11)---
  ;; ungated = 送り手が門の外を名乗った task(SubmitDetached の ungated の註)。置き先は測った空きと予約を判じず、組の上限と能力・版・drain・
  ;; disk だけで置く(cluster_policy.place-tasks)。欄の無い旧い行は門の内で読む。
  (setv #^ bool ungated False)
  ;; --- 優先の高い task への場所の譲り(2026-11-11)---
  ;; preemptible = 送り手が「場所を譲るため止めてよい」と名乗った task(SubmitDetached の preemptible の註 — rerun も名乗る)。急ぎの優先の
  ;; task が memory の空きに入らない拍に、置き先がこの task(その task より優先の低い物)を止めて次の試行の待ちの行へ戻す
  ;; (cluster_policy.preempted-detached)。preempted-by = この試行を積み直した訳が場所の譲りなら、譲った相手の task の id(空 = 譲っていない)。
  ;; 欄の無い旧い行は名乗らない・譲っていないで読む。
  (setv #^ bool preemptible False)
  (setv #^ str preempted-by "")
  ;; --- 線の内の貸し(2026-11-12 — core/measured_room の頭の註)---
  ;; borrowed = この試行を、worker が線の内を貸す下の線で名乗った空きへ借りとして置いた(置き先が付ける — 場所を譲る名乗りの task だけ)。
  ;; 上に載る系が memory の不足で仕事を待たせる間、置き先は借りの task を止めて次の試行の待ちの行へ戻す(cluster_policy.reclaimed-detached)。
  ;; reclaimed = この試行を積み直した訳が借りの取り返しか(真 = 取り返した)。欄の無い旧い行は借りていない・取り返していないで読む。
  (setv #^ bool borrowed False)
  (setv #^ bool reclaimed False)
  ;; --- 置いた刻の測った空き(2026-11-12)---
  ;; placed-memory-available-mib / placed-measured-at-ms = 置き先がこの試行を worker に置いた拍に数えた、その worker の測った空き
  ;; (heartbeat の measured の memory-available-MiB と at-ms — None = 測りの無い worker に置いた・置いていない・引き取った行)。置いた時の
  ;; started-ms と同じくこの試行の置きの事実なので行に持ち、待ちの行へ戻す所で started-ms と一緒に消す。worker の measured は保存しない
  ;; 拍ごとの観測なので、task が終わった後に置いた刻の空きを読むにはこの写しを読む。欄の無い旧い行は None で読む。
  (setv #^ (| int None) placed-memory-available-mib None)
  (setv #^ (| int None) placed-measured-at-ms None)
  ;; --- 待ちの期限(2026-11-12)---
  ;; queue-limit-ms = 送り手の名乗った待ちの期限(SubmitDetached の queue-limit-seconds の註 — None = 期限なし)。queued のまま submitted-ms から
  ;; この長さを越えた行を、置き先は phase cancelled で終える(cluster_policy.settle-detached — 期限の刻は task-lapse-at)。欄の無い旧い行は期限なしで読む。
  (setv #^ (| int None) queue-limit-ms None)
  ;; --- 置けない訳の種類(2026-11-13)---
  ;; unplaced-kind = 待っている task の detail に書いた置けない訳の種類(TaskUnplacedKind — 文は task-unplaced-text がこの種類から作る)。
  ;; place-tasks が detail の文と同じ所で一緒に書き、置いた・別の訳の文で待つ・終えた行は None にする(待つ訳を書かない行は None)。
  ;; 外の読み手は GET /state の task 行の unplacedKind で種類を読み、文を照らさない。拍ごとの判断なので保存しない(読み直した後の最初の
  ;; place-tasks が書き直す — cluster_json.task-record-to-json)。
  (setv #^ (| TaskUnplacedKind None) unplaced-kind None))


;; 担い手の worker に置いた task の phase(担い手の数・送る task・報告の吸い上げ・lease の延長で同じに扱う)。
(setv PLACED-PHASES (frozenset #("assigned" "preparing")))


;; 終わった task の phase(ENDED-PHASES)は task の表の索引と分け合う(task_table — 切り離した終わりの行を走査の対象から外す)。


(defclass [(dataclass :frozen True)] ClusterState []
  (setv #^ (get tuple #(ClusterJob ...)) jobs #())
  (setv #^ (get Table WorkerInfo) workers (field :default-factory (partial table-of #())))
  (setv #^ (get Table Placement) placements (field :default-factory (partial table-of #()))) ; job の名 → Placement
  ;; task の表は TaskTable(書きのたびに派生の値の索引を差分で進める — task_table の頭の註)。
  (setv #^ (get Table TaskRecord) tasks (field :default-factory (partial task-table-of #())))
  (setv #^ int next-task 1)
  ;; task の id の頭(2026-09-27 — #757)。id = <頭><番号>。以前からの置き場は "t"(t1, t2 …)。置き場の無いところから起きた
  ;; coordinator は起動ごとに違う頭を振る(cluster_policy.fresh-task-prefix)— 前の coordinator が振った id(worker に blob が
  ;; 残り、子 process が走っているかもしれない)を振り直さない。保存する(counter の taskPrefix)。
  (setv #^ str task-prefix "t")
  (setv #^ (| BoardTally None) board-tally None)    ; board の集計(None = まだ持たない — board-usage が全行から求め、最初の書きで持ち始める)
  (setv #^ (get Table BoardRow) board (field :default-factory (partial table-of #())))    ; 盤の鍵 → BoardRow(行と一緒に保存)
  (setv #^ (get tuple #(object ...)) events #())                            ; 割り当ての移り変わり(直近 200 件・保存しない)
  ;; --- 資源(2026-09-24) ---
  (setv #^ (get Table ResourceMeta) meta (field :default-factory (partial table-of #())))      ; "Kind/名" → 資源の版の欄(resourceVersion・generation・作った / 書いた送り手と時刻)
  (setv #^ int revision 0)                              ; coordinator 全体の版の番号(書きのたびに 1 進む)
  (setv #^ (get tuple #(AuditEvent ...)) audit #())                             ; 出来事の記録 AuditEvent の列(kind ごとに件数の上限つき・保存する)
  (setv #^ int audit-seq 0)
  (setv #^ (get Table RolloutRow) rollouts (field :default-factory (partial table-of #())))  ; Rollout の名 → RolloutRow
  ;; --- 保存しない観測 ---
  ;; worker の最新の状態の報告(#2904)、Service の process の準備と計器の報告(#2756)、k8s の Deployment と node の label の最後の観測
  ;; (#2728)は最後の欄 observations(ClusterObservations)。
  ;; node の label から導く能力の名(ClusterNaming の node-capabilities の能力 — coordinator の起動で入れる・保存しない)。
  ;; worker の heartbeat の provides にこの名が在っても受けない(自己申告を断る — 改訂 1 の I)。
  (setv #^ (get frozenset str) derivable (frozenset))
  ;; この coordinator の process が走っている doeff の版(起動の時に入口が 1 度、環境変数 WORKER_DOEFF_COMMIT から読む — 入口の
  ;; with-running-commit。読めなければ None)。保存しない(process の世代ごとの事実)。GET /state の coordinatorCommit に載る(#3772)。
  (setv #^ (| str None) running-commit None)
  ;; 受け付けない Service の行(名 → RefusedJob — 改訂 1 の C)。保存する(元の行のまま)— 読み直しても同じ理由で受け付けない。
  (setv #^ (get Table RefusedJob) refused (field :default-factory (partial table-of #())))
  ;; 詰めた Program の置き場(sha → {"blob" "versions" "putMs"} — program_policy・改訂 1 の F)。保存する。
  (setv #^ (get Table ProgramRow) programs (field :default-factory (partial table-of #())))
  (setv #^ int started-ms 0)                            ; この coordinator の process が状態を読んだ時刻(観測が揃うまでの猶予)
  ;; coordinator が生きていた最後の時刻(ALIVE-MARK-MS ごとに耐久の鍵 counter へ書く)。起動の時に「止まっていた長さ」を測り、
  ;; 進行中の Rollout の段の起点と task の lease を、その長さだけずらす(api_policy.resume-after-downtime・2026-09-25)。
  ;; 同じ拍(mark-alive)で、各 worker の最後の連絡の時刻を WorkerInfo の欄 seen-mark に写す(耐久の鍵 worker/<名> の lastSeenMs)。
  ;; 以前は最後の連絡の時刻を保存せず、読み直しのたびに全 worker を「いま連絡があった」とみなしていたので、32 時間沈黙した
  ;; worker も coordinator が起き直すたびに生きていると出た(2026-09-25)。
  (setv #^ int alive-ms 0)
  ;; drain(2026-09-25): worker の名 → Drain と、入れ替えの Service を drain 中の worker から移す間の並べた置き先
  ;; (job の名 → Placement・surge)。surge の担い手は process を起こし(standby で待つ)、coordinator がそれを Ready と数えたら
  ;; placements をその置き先へ付け替える(旧い担い手は宣言から外れて止め、lease を返す)。どちらも保存する(durable_kv)。
  (setv #^ (get Table Drain) drains (field :default-factory (partial table-of #())))
  (setv #^ (get Table Placement) surges (field :default-factory (partial table-of #())))
  ;; 温める表(2026-09-26): 行のキー → WarmEntry。保存する(durable_kv の warm/<キー>)。
  (setv #^ (get Table WarmEntry) warms (field :default-factory (partial table-of #())))
  ;; 冷たい起動の数(実行環境の task を、準備済みの worker が 1 つも無いまま置いた回数 — 計器 doeff_worker_env_cold_start_total)。
  ;; 保存しない(counter は process の世代ごとに 0 から数える)。
  (setv #^ int env-cold-starts 0)
  ;; 入れ替え(handoff)の期限の見張り(2026-09-26): Service の名 → HandoffWatch。新の世代が動き出してから期限の間 Ready にならなければ
  ;; 諦めを記録し、heartbeat の返事の job に載せる(worker は新を止めて旧を残す — handoff_policy)。保存する(durable_kv)。
  (setv #^ (get Table HandoffWatch) handoffs (field :default-factory (partial table-of #())))
  ;; 生きていないと数えた worker の名(heartbeat が lease の外 — #1934)。調停の拍ごとに cluster_policy.note-liveness が時刻から
  ;; 求め直し、変わった拍だけ新しい値にする — Worker の資源の status の live と版は、この欄の変化で進む(時刻そのものを版の比べに
  ;; 入れると、何も変わらない拍の早い戻り(resource_policy.stamp)で切り替わりを取りこぼす)。保存しない(読み直しの後の最初の拍で
  ;; 求め直す)。位置の引数で作る呼び手を崩さないよう最後の欄に置く。
  (setv #^ (get frozenset str) silent (frozenset))
  ;; 外から読んだ・受けた保存しない観測(k8s の Deployment と node の label — #2728 J1・Service の process の準備と計器の報告 — #2756 J2・
  ;; worker の状態の報告 — #2904 J3b)。保存の差分(durable_kv の SOURCE-GROUPS)はこの欄を見ない。版の比べ(resource_policy.dirty-keys)が
  ;; 読むのは Service の status.ready の材料の readiness の表と、Service・Worker の status の材料の statuses の表。位置の引数の呼び手のため
  ;; 最後に置く。
  (setv #^ ClusterObservations observations (field :default-factory ClusterObservations))
  ;; 途絶しても動かし続けてよい印の約束(#2804): KeepMark の列(job の名の順・job ごとに 1 つ — 引くのは cluster_policy.keep-mark-of)。
  ;; 印を渡した担い手から job を他へ移さない約束で、担い手が印を持たないと知らせるか、Worker が消されるか、担い手の沈黙が約束の期限
  ;; (ClusterTiming.kept-reassign-after-ms)を越えるまで残る(宣言から job が消えても
  ;; 残す — 途絶した担い手が古い宣言のまま動かしているかもしれない)。保存する(durable_kv の keep/<名>)。位置の引数の呼び手のため最後に置く。
  (setv #^ (get tuple #(KeepMark ...)) keep-marks #())
  ;; 退いた世代が走らせている入れ替えの job(AL-D2): SupersededRun の列(名と世代の順)。退いた世代の heartbeat ごとに
  ;; cluster_policy.absorb-superseded-heartbeat が書き直し、空になれば外す。保存する(durable_kv の superseded/<名>/<世代>)。
  ;; 位置の引数の呼び手のため最後に置く。
  (setv #^ (get tuple #(SupersededRun ...)) superseded-runs #())
  ;; 組の同時数の上限(2026-10-12): 組の名で引く、系が宣言した GroupLimit の表(資源 GroupLimit — 宣言の道具が
  ;; 書く・書き換えない表 Table — 写像として持ち回らない)。task は組の名だけを名乗り、置き方(cluster_policy.task-misfit)はこの値で
  ;; 数える。受け口は宣言に無い組を名乗る task を断る。保存する(durable_kv の grouplimit/<名>)。位置の引数の呼び手のため最後に置く。
  (setv #^ (get Table GroupLimit) group-limits (field :default-factory (partial table-of #())))
  ;; 終わりの出口(2026-10-21): 結末の id(task の id)→ DetachedEnded。知らせ先を名乗った切り離した task が終わりへ
  ;; 移った歩で 1 行積み(detached_policy.outbox-noted — 終わりへの移りが通る 1 点)、読み手の受領(DELETE /outbox/<id>)か出口の保持の期限で
  ;; 外す。task の行の解放・保持の期限とは別(行が消えても出口の行は残る)。保存する(durable_kv の outbox/<id>)。位置の引数の呼び手のため最後に置く。
  (setv #^ (get Table DetachedEnded) outbox (field :default-factory (partial table-of #())))
  ;; 起き直しの後、まだ heartbeat を 1 つも受けていない間の、経過に数えなかった最後の刻(2026-10-21 — None =
  ;; 受けた後・起き直していない)。受付を始めてから Pod が Ready になり Service に載るまで(readinessProbe の周期 — 最大 10 秒)は、
  ;; worker の heartbeat が届かない。その間を沈黙に数えると、止まっていた長さだけずらした最後の連絡が lease で切れ、全 worker が
  ;; WorkerGone になって Service に載った後に WorkerBack で戻った(rev 47 2026-10-17 15:25 の実測)。読み直し(api_policy.resume-after-downtime)
  ;; が今の刻を置き、調停の歩ごとにその刻からの長さだけ時計をずらし(api_policy.unreached-shifted)、最初の heartbeat を受けた歩か
  ;; 待ちの上限(api_policy.REACH-WAIT-MS)で None に戻す。保存しない(起き直すたびに読み直しが置く)。位置の引数の呼び手のため最後に置く。
  (setv #^ (| int None) unreached-ms None)
  ;; Service の置き先の一時の上書き(2026-10-27): Service の名 → NeedsOverride(資源 NeedsOverride — 宣言は
  ;; 書き換えない)。置き先の判断は上書きの needs を効かせ(cluster_policy.effective-needs)、期限の拍か上書きの needs を満たす生きた worker
  ;; が 0 になった拍に、coordinator が行を外して宣言の needs で置き直す(resource_policy.lift-needs-overrides)。保存する(durable_kv の needsoverride/<名>)。位置の引数の呼び手のため最後に置く。
  (setv #^ (get Table NeedsOverride) needs-overrides (field :default-factory (partial table-of #())))
  ;; 置き先が無いと最初に見た拍の刻(2026-10-27): Service の名 → epoch ms。調停の拍ごとに cluster_policy.note-unplaced が
  ;; 置き先の無い Service に刻を置き、置かれた Service の行を外す(置かれないまま続く間は最初の刻を保つ)。GET /state の unplacedDetail と
  ;; Service の資源の status.unplaced の sinceMs に出る — 外の見張りが「いつから置き先が無いか」を読むため。保存しない(起き直した後は、
  ;; 起きた後の最初の拍から数える)。位置の引数の呼び手のため最後に置く。
  (setv #^ (get Table int) unplaced-since (field :default-factory (partial table-of #())))
  ;; 置いた task の申告(2026-11-12 — ADR-DOE-CLUSTER-005 R4): task の id → TaskClaim。task が置いた phase へ移った歩で 1 行書き、置いた
  ;; phase を出た歩で外す(task_claims.claims-noted — 置きと出が通る 1 点)。保存する(durable_kv の claim/<id>)。位置の引数の呼び手のため最後に置く。
  (setv #^ (get Table TaskClaim) claims (field :default-factory (partial table-of #())))
  ;; machine の用途の区画の宣言(ADR-DOE-CLUSTER-005 R1): machine の名 → MachineCompartments(資源 MachineCompartments — site の宣言の
  ;; 手順が書く)。heartbeat の返事は worker の持つ区画をここから写す(R2)。置き方はまだ読まない(置き方の切り替えの card)。保存する
  ;; (durable_kv の compartments/<名>)。位置の引数の呼び手のため最後に置く。
  (setv #^ (get Table MachineCompartments) machine-compartments (field :default-factory (partial table-of #())))
  ;; 仕事の形 → 族(2026-11-15 — ADR-DOE-CLUSTER-005 R4 の改め・ShapeFamily): 族を名乗る切り離した task を積んだ拍に 1 行書き
  ;; (detached_policy.submit-detached)、その形の task の行が 1 本も無くなった歩で外す(task_claims.families-noted)。保存する(durable_kv の
  ;; family/<形>)。位置の引数の呼び手のため最後に置く。
  (setv #^ (get Table ShapeFamily) shape-families (field :default-factory (partial table-of #()))))


(defclass [(dataclass :frozen True)] Fault []
  "coordinator の中の欠陥(要求の処理の中で上がった、送り手の誤りでない例外)の閉じた答えの形。受け口は 500 と本文
   {\"error\" …} で返し、coordinator は CoordinatorFault で log に 1 行出す。where = 例外が上がった所(file:行 関数)。"
  (#^ str method)
  (#^ str path)
  (#^ str error-type)
  (#^ str message)
  (#^ str where))


;; --- 版の変化を待つ読み(GET /watch — #1933)---------------------------------------------------
;;
;; 送り手は最後に知った coordinator 全体の版(ClusterState.revision — 資源の spec / status が変わるたびに進む・生存の時刻や lease の
;; 期限は入らない)を after で渡し、版がそれと違うようになるか、timeoutSeconds(ClusterTiming.watch-max-ms まで)が過ぎるまで返事を待つ。
;; 答え = {"revision" 今の版 "changed" 変わったか}。worker を名指せば、版が進んでもその worker の heartbeat の返事(温める表を除く)が
;; 変わらない間は起きない。調停ループ(coordinator.coordinator-step)が待ちの要求を持ち、書きの後(Persist の後)と歩ごとに判じる。
;; 期限の刻ちょうどに返す(coordinator は待ちの期限まで受付を待つ — wake_policy.watchers-due・#3865)。

;; 待ちの上限は worker も問いに載せる取り交わしの値なので ClusterTiming の watch-max-ms(shared/intent/protocol — #3865)。


(defrecord ClaimedSum
  "worker 1 台の tasks 区画に数える申告の和(cluster_policy.claimed-sums・取っておき・足りなさ — ADR-DOE-CLUSTER-005 R5・R6):
   memory-mib = memory の申告の和(MiB)・cpu-millis = CPU の申告の和(millicore)。保存しない拍の中の値(申告そのものは表 claims)。"
  {:tags {:context "coordinator" :role "type"}}
  (#^ int memory-mib)
  (#^ int cpu-millis))


(defrecord YieldCandidate
  "急ぎの task に場所を譲らせうる、worker に置いた task 1 本(cluster_policy.yield-candidates の答えの 1 行 — ADR-DOE-CLUSTER-005 R6 の
   場所の譲り): task = 置いた task の行・memory-mib と cpu-millis = 止めると tasks 区画の和から外れる申告(task_claims.claim-mib-of・
   claim-cpu-of)。保存しない拍の中の値。"
  {:tags {:context "coordinator" :role "type"} :check [(>= memory-mib 0) (>= cpu-millis 0)]}
  (#^ TaskRecord task)
  (#^ int memory-mib)
  (#^ int cpu-millis))


(defrecord YieldPlan
  "急ぎの task 1 本を置くために場所を譲らせる先(cluster_policy.yield-plan の答え — ADR-DOE-CLUSTER-005 R6 の場所の譲り): worker = 急ぎの
   task を置く worker・victims = その worker で止めて次の試行の待ちの行へ戻す task(YieldCandidate の tuple — 1 本以上)。"
  {:tags {:context "coordinator" :role "type"} :check [(> (len victims) 0)]}
  (#^ WorkerInfo worker)
  (#^ (get tuple #(YieldCandidate ...)) victims))


(defrecord PlacementClass
  "待っている task の置き方を決める入力のうち task の側の分(cluster_policy.placement-class の答え — 拍の中で同じ値の task は、置き先の数え
   〔負荷・組の升・取っておき〕が変わらない間は同じ判断になる。2026-11-12): row = 置き方の判断が読まない欄(id・名・Program・期限・detail・
   環境変数・知らせ先など)を空にした task の行と実行環境の宣言の JSON の文字列の組に振った番号(cluster_policy.placement-row — 同じ組には
   同じ番号。行の全部の欄の hash を、置き方の鍵を引くたびに求め直さないため — 2026-11-13)・unheard = 次の試行の task を、積み直した後に
   まだ連絡の無い worker の名(heard-since-rerun が偽 — 最初の試行は空)・keeps = 置けない時に worker の空きを取っておく task か
   (measured_room.keeps-room? — 待った長さで変わる)。保存しない拍の中の値。"
  {:tags {:context "coordinator" :role "type"}}
  (#^ int row)
  (#^ (get frozenset str) unheard)
  (#^ bool keeps))


(defrecord TaskOffer
  "heartbeat の返事で worker の process へ渡す task 1 つ(cluster_policy.tasks-for — 返事に載せる欄だけを TaskRecord から写す。lease の期限の
   ような拍ごとに変わる欄を持たないので、返事の等しさで worker の見え方を比べられる — watch_policy.worker-mark): id・name・revision・
   versions = 送り手の版・program = 詰めた Program の置き場のキー・detached / key / lease-ms / retain-ms / needs = 切り離した task が
   引き取りのために運ぶ欄(切り離していなければ使わない)・runtime-env = 実行環境の宣言(無ければ None)・environ = 子の環境変数・
   memory-mib = memory の要り(引き取った行が置き先の予約を続けるため — 名乗らない task は None)・rerun / attempt / losses / notify = 走らせ
   直しの名乗りと試行の番号と上限に数えた消失の数と知らせ先(引き取った行も同じ約束で続けるため)・priority / preemptible = 置き方の優先と
   場所を譲る名乗り(worker の memory の見張りが急ぎの task を後に止めるため・引き取った行も同じ約束で続けるため — 2026-11-11)・
   borrowed = 線の内の借りとして置いた印(TaskRecord.borrowed の写し — worker の jobs の層の広げ ADR-DOE-CLUSTER-005 R13 と
   引き取った行のため)。"
  (#^ str id)
  (#^ str name)
  (#^ str revision)
  (#^ (get tuple #(ComponentVersion ...)) versions)
  (#^ (| str None) program)
  (#^ bool detached)
  (#^ (| str None) key)
  (#^ int lease-ms)
  (#^ int retain-ms)
  (#^ (get tuple #(str ...)) needs)
  (#^ (| (get dict #(str object)) None) runtime-env)
  (#^ (get tuple #((get tuple #(str str)) ...)) environ)
  (setv #^ (| int None) memory-mib None)
  (setv #^ bool rerun False)
  (setv #^ int attempt 1)
  (setv #^ int losses 0)
  (setv #^ str notify "")
  (setv #^ int priority 0)
  (setv #^ bool preemptible False)
  (setv #^ bool borrowed False))


(defrecord WarmOffer
  "heartbeat の返事で worker へ配る温める表の行 1 つ(cluster_policy.warms-for): key = 行のキー・runtime-env = 宣言の JSON・urgent = 行が
   急ぎの名乗りの期限の内か(WarmEntry の urgent-until-ms — worker は真の行の root の待ちの子を、線を外した jobs の層の空きで判じる)。"
  (#^ str key)
  (#^ (get dict #(str object)) runtime-env)
  (setv #^ bool urgent False))


(defrecord HeartbeatReply
  "heartbeat の返事(cluster_policy.heartbeat-reply・superseded-reply — #2595): jobs = 動かす job の spec・tasks = 走らせる task・warm =
   温める表の行・timing = 時間の設定・draining = drain 中か・superseded = 退いた世代への返事か・formats = 受け入れる本文の形の版・
   revision = 返事を作った時の coordinator の版・handover-pending = 同じ名の前の世代がまだ動かしている job を、この世代がまだ受け取れない
   (cluster_policy.handover-pending — worker はこの間 Pod の ready の file を書かない・AL-D2k)・supplied = この worker に置かれうる常駐の
   job の宣言の :environ の、ConfigMap・Secret の参照の綴り(cluster_policy.supplied-for — worker は API server が答える間に値の写しを持つ・
   ADR-DOE-CLUSTER-004。None = 渡さない — 退いた世代への返事。綴りだけで値は載らない)。JSON の形は coordinator/protocol/replies が
   綴る(superseded・handover-pending は真の時だけ・supplied は None でない時だけ書く)。"
  (#^ (get tuple #(JobSpec ...)) jobs)
  (#^ (get tuple #(TaskOffer ...)) tasks)
  (#^ (get tuple #(WarmOffer ...)) warm)
  (#^ ClusterTiming timing)
  (#^ bool draining)
  (#^ bool superseded)
  (#^ (get tuple #(int ...)) formats)
  (#^ int revision)
  (setv #^ bool handover-pending False)
  (setv #^ (| (get tuple #(str ...)) None) supplied None)
  ;; この worker が持つ区画(ADR-DOE-CLUSTER-005 R2 — 資源 MachineCompartments の行からの写し・層の名の順)。空 = どの行もこの worker を
  ;; 名指さない(区画を持たない — worker は新しい上限を書かない)。None = 渡さない(名乗っていない worker・退いた世代への返事)。
  (setv #^ (| (get tuple #(HeldCompartment ...)) None) compartments None))


(defclass [(dataclass :frozen True)] Watcher []
  "GET /watch の待ち 1 件(調停ループが返事まで持つ)。request = 返事を返す相手の要求・after = 送り手が知っている版・deadline-ms =
   変わらなくても返す刻(epoch ms)・worker / boot = 名指した worker とその process の世代(None = coordinator 全体の版だけを見る)・
   mark = 名指した worker の heartbeat の返事の見え方(版 after の時の物 — まだ見ていなければ None)・lease = 空きを待つ名前付きの
   lease の名(None = 版の変化を待つ。名があれば版を見ず、その lease に空きがある時に起きる — 今空いていればすぐ・#3865 の後の単位)・
   vacate = lease の行から外れるのを待つ担い手の外の名(None = 空きを待つ。名があれば空きを見ず、その lease の行に頭が <vacate>/ でない
   token — 期限の切れた物も — が 1 つも無い時に起きる。今無ければすぐ。lease と組でだけ在る)。"
  (#^ Request request)
  (#^ int after)
  (#^ int deadline-ms)
  (setv #^ (| str None) worker None)
  (setv #^ (| str None) boot None)
  (setv #^ (| HeartbeatReply None) mark None)
  (setv #^ (| str None) lease None)
  (setv #^ (| str None) vacate None))


(defclass [(dataclass :frozen True)] WatchRefusal []
  "GET /watch の問いの読めない形(after の無い・整数でない・timeoutSeconds が数でない)— 400 で断る理由。"
  (#^ Request request)
  (#^ str reason))


(defclass [(dataclass :frozen True)] WatchAnswer []
  "GET /watch の答え: revision = 返す時の coordinator の版(送り手が次の after に使う)・changed = after から変わったか(偽 = 期限)。
   本文の JSON は {\"revision\" … \"changed\" …}(coordinator-step が返事の境で作る)。"
  (#^ int revision)
  (#^ bool changed))


(defclass [(dataclass :frozen True)] WatchStep []
  "待ち 1 件を今の状態で判じた答え: answer = 返す答え(まだ待つなら None)・watcher = 待ち続ける時の次の形(版を見直した後の物)。"
  (#^ (| WatchAnswer None) answer)
  (#^ Watcher watcher))


;; --- effect ----------------------------------------------------------------------

(defclass [(dataclass :frozen True)] CoordinatorFault [EffectBase]
  "coordinator の中の欠陥(Fault)を log に 1 行出す。結果は None。本番の受け口(coordinator_inbox.http-requests)は stderr へ、
   模擬の受け口(coordinator.protocol.request_queue.queued-requests)は列の faults へ書く。"
  (#^ Fault fault))


(defclass [(dataclass :frozen True)] SaveState [EffectBase]
  "調停の 1 まとまりの前の状態 before から後の状態 after への変化を耐久の場所へ写し、書き終えてから戻る(変化が無ければ何も書かない)。
   返事(Reply)はこの後にだけ出す: 返事を済ませた書きは coordinator が落ちても消えない。書けなければ例外(返事をせずに落ちる)。
   保存の綴り(キー → JSON の値の差分)は答え手の protocol(coordinator/protocol/store の durable-states — durable_kv)が作る。
   #2446 で、core の調停ループが KV の差分を組んで Persist に載せていた形から、型の値の前後を渡す形にした。"
  (#^ ClusterState before)
  (#^ ClusterState after))
