;;; coordinator の受け口の要求の本文の型(道ごと — #2445)。受付(foundation/coordinator_inbox)が受けた JSON の本文は、protocol の 1 点
;;; (coordinator/protocol/request_bodies)で道ごとの型に解かれ、core の判断は型の値だけを受ける。まだ型にしていない道の本文は JSON の
;;; object のまま運ぶ(道の群ごとに型へ移す — #2445 の子)。
;;;   LeaseBody       POST /leases/<名>           lease の操作 1 つ(lease_rules.lease-op)
;;;   TaskResultBody  POST /tasks/<id>/result     task の子 process が直に届ける結果(#1387)
;;;   DrainBody       POST /workers/<名>/drain    worker の Pod の drain の頼み
;;;   ReadinessBody   POST /resources/Service/<名>/readiness   service の process の準備できたの報告
;;;   MetricsBody     POST /resources/Service/<名>/metrics     service の process の計器の報告
;;;   ProgramBody     PUT /programs/<sha>         詰めた Program の置き
;;;   HeartbeatBody   POST /heartbeat             worker の生存・能力・版・状態の報告・実行環境の root の名乗り
;;;   ResourceBody    POST /resources/<種類>・PUT /resources/<種類>/<名>   資源の宣言の包み(name・spec・resourceVersion)
;;;   TaskBody        POST /tasks・PUT /detached/<key>   task と切り離した task の頼み
;;;   RetargetBody    POST /detached/<key>/retarget   待っている切り離した task の置き先の替え(2026-11-17)
;;;   WarmBody        POST /warm                  温める表の行
;;;   LegacyJobsBody  PUT /jobs                   旧い宣言の口(jobs の行の列と送り手)
;;;   BoardWrite      PUT /board/<鍵>             盤の行 1 つの compare-and-set(本文の型 BoardWireBody と、欄が在ったかの印)
;;; 知らない欄は読み捨てる(前の直の読みと同じ — 送り手の版が新しい欄を足しても断らない)。
(require doeff-hy.macros [val])
(require doeff-hy.record [defwire defrecord])
(val MODULE-TAGS {:context "coordinator" :role "type"})
(import dataclasses [dataclass])
(import doeff [EffectBase])


(defwire LeaseBody
  "POST /leases/<名> の本文: op = 操作(claim・renew・release・drop)・token = 担い手の印・permits = 同時の担い手の上限・
   ttl-ms = lease の長さ(0 = 操作の既定)。"
  {:tags {:context "coordinator" :role "type" :reads "json"} :names :camel :unknown :ignore}
  (#^ str op)
  (#^ str token)
  (setv #^ int permits 1)
  (setv #^ int ttl-ms 0))


(defwire TaskResultBody
  "POST /tasks/<id>/result の本文: worker = 送り手の子 process の担い手の名・result = 詰めた結果・instance = 送り手の世代の名・
   format = 本文の形の版(shared/protocol/task_result の task-result-request)。"
  {:tags {:context "coordinator" :role "type" :reads "json"} :names :camel :unknown :ignore}
  (#^ str worker)
  (#^ str result)
  (setv #^ str instance "")
  (setv #^ int format 1))


(defwire DrainBody
  "POST /workers/<名>/drain の本文: ttl-seconds = drain の期限(None = 既定 — 範囲の検めは drain_policy)・boot = 頼み手の worker の
   process の世代(None = 世代を名乗らない旧い頼み)。"
  {:tags {:context "coordinator" :role "type" :reads "json"} :names :camel :unknown :ignore}
  (setv #^ (| int float None) ttl-seconds None)
  (setv #^ (| str None) boot None))


(defwire DurationRow
  "計器の報告の duration 1 つ: sum = 合計の秒・count = 回数。"
  {:tags {:context "coordinator" :role "type" :reads "json"} :names :camel :unknown :ignore}
  (#^ (| int float) sum)
  (#^ (| int float) count))


(defwire MetricsPayload
  "計器の報告の中身: counters・gauges = 名 → 値・durations = 名 → DurationRow(None = 欄が無い — 空と読む・名の綴りと数の上限の
   検めは metrics_policy)。"
  {:tags {:context "coordinator" :role "type" :reads "json"} :names :camel :unknown :ignore}
  (setv #^ (| (get dict #(str (| int float))) None) counters None)
  (setv #^ (| (get dict #(str (| int float))) None) gauges None)
  (setv #^ (| (get dict #(str DurationRow)) None) durations None))


(defwire ReadinessBody
  "POST /resources/Service/<名>/readiness の本文: 送り手の process の世代(worker・revision・pid・instance・attempt・spec-hash・
   placement — job_context.RunContext の identity と同じ欄)と、ready = 準備できたか・reason = 理由・role = active か standby
   (None = 旧い報告 — active と読む)。"
  {:tags {:context "coordinator" :role "type" :reads "json"} :names :camel :unknown :ignore}
  (#^ str worker)
  (#^ str revision)
  (#^ bool ready)
  (setv #^ (| int None) pid None)
  (setv #^ (| str None) instance None)
  (setv #^ (| str int None) attempt None)
  (setv #^ (| str None) spec-hash None)
  (setv #^ (| int None) placement None)
  (setv #^ str reason "")
  (setv #^ (| str None) role None))


(defwire MetricsBody
  "POST /resources/Service/<名>/metrics の本文: 送り手の process の世代(ReadinessBody と同じ欄)と metrics = 計器の中身。"
  {:tags {:context "coordinator" :role "type" :reads "json"} :names :camel :unknown :ignore}
  (#^ str worker)
  (#^ str revision)
  (#^ MetricsPayload metrics)
  (setv #^ (| int None) pid None)
  (setv #^ (| str None) instance None)
  (setv #^ (| str int None) attempt None)
  (setv #^ (| str None) spec-hash None)
  (setv #^ (| int None) placement None))


(defwire ProgramBody
  "PUT /programs/<sha> の本文: blob = 詰めた Program(base64 の文字列)・versions = 詰めた送り手の版(名 → 版)。"
  {:tags {:context "coordinator" :role "type" :reads "json"} :names :camel :unknown :ignore}
  (#^ str blob)
  (setv #^ (| (get dict #(str str)) None) versions None))


(defwire BoardWireBody
  "PUT /board/<鍵> の本文の形: value = 書く値・expect = 比べる値(どちらも呼び手の任意の JSON — 盤は値の形を決めない)・expect-version =
   行の版で比べる(None = 比べない)・delete = 行を消す・ttl-seconds = 行の期限(None = 期限なし — 範囲の検めは board_rules)。"
  {:tags {:context "coordinator" :role "type" :reads "json"} :names :camel :unknown :ignore}
  (setv #^ object value None)
  (setv #^ object expect None)
  (setv #^ (| int None) expect-version None)
  (setv #^ bool delete False)
  (setv #^ (| int float None) ttl-seconds None))


(defrecord BoardWrite
  "盤の書き 1 つ(PUT /board/<鍵> の本文を解いた値): body = 本文の型の値・value-given / expect-given = 本文に value / expect の欄が
   在ったか(null の値と欄が無いことを分ける — expect が null なら『行が無い時だけ書く』・欄が無ければ比べない)。"
  {:tags {:context "coordinator" :role "type"}}
  (#^ BoardWireBody body)
  (#^ bool value-given)
  (#^ bool expect-given))


(defwire EnvFailedRow
  "heartbeat の root の名乗りの失敗の行 1 つ: key = env のキー・kind = 失敗の種類・detail = 理由・retryable = やり直してよいか。"
  {:tags {:context "coordinator" :role "type" :reads "json"} :names :camel :unknown :ignore}
  (#^ str key)
  (#^ str kind)
  (setv #^ str detail "")
  (setv #^ bool retryable False))


(defwire ProbeRow
  "状態の報告の行の入口の検めの姿(検めが通っていない間だけ載る — worker/protocol/heartbeat の status-row の probe): state = 検めの
   状態・elapsed-seconds = 今の検めの経過の秒・attempts = 回数・last-failure = 直前の失敗の理由。"
  {:tags {:context "coordinator" :role "type" :reads "json"} :names :camel :unknown :ignore}
  (#^ str state)
  (setv #^ int elapsed-seconds 0)
  (setv #^ int attempts 0)
  (setv #^ str last-failure ""))


(defwire StatusRow
  "heartbeat の状態の報告の行 1 つ(worker/protocol/heartbeat の status-row と同じ形 — #2447 で dict からこの型にした): name = job の名
   (task は task/<id>)・phase・desired-revision / running-revision・pid・attempts・detail・failures = 続けて落ちた回数(#3477)・
   last-exit-code / last-exit-at-ms = 最後の終わりの code と時刻(coordinator が持ち続ける行の last-exit-at-ms は最後に終わったと
   知れた刻 — 機体が死んで worker の世代が入れ替わった時は、新しい世代の起動の刻を上限として数える〔実の終わりはそれ以前〕。世代が
   重なる時〔退いた世代の process がまだ走る〕は、退いた世代の行のこの欄も大きい方の候補に入れる。coordinator を作り直しても戻らない
   〔worker の保存の行の knownExits から運ぶ〕。注記: Service が別の worker へ置き直されると前の担い手の刻は出ない・沈黙が 7 日続いた
   worker を忘れるとその刻も消える・刻は worker の node の時計・cluster_policy.known-exits-after と worker-report)・instance = process の世代・spec-hash・
   placement = 割り当ての世代・retired-from = 入れ替えで退いた process の元の名・failure-kind / retryable = 実行環境の準備の失敗
   (env-failed の行だけ)・probe = 入口の検めの姿・result = 終わった task の詰めた結果・task = 切り離した task の写し(引き取りが
   読む — 形の検めは cluster_policy.adopted-task)・over-need-stop-MiB = 機体の memory の見張りが要りの越えで止めた task の終わりの、止めた時の
   使い(MiB — 要りの越えの止めでなければ載らない。cluster_policy.absorb-detached-report が走らせ直しを名乗る task を次の試行へ戻す)。
   worker の載せない欄は None(黙って既定の値へ倒さない)。"
  {:tags {:context "coordinator" :role "type" :reads "json"} :names :camel :unknown :ignore}
  (setv #^ str name "")
  (setv #^ (| str None) phase None)
  (setv #^ (| str None) desired-revision None)
  (setv #^ (| str None) running-revision None)
  (setv #^ (| int None) pid None)
  (setv #^ int attempts 0)
  (setv #^ str detail "")
  (setv #^ (| int None) failures None)
  (setv #^ (| int None) last-exit-code None)
  (setv #^ (| int None) last-exit-at-ms None)
  (setv #^ (| str None) instance None)
  (setv #^ (| str None) spec-hash None)
  (setv #^ (| int None) placement None)
  (setv #^ (| str None) retired-from None)
  (setv #^ (| str None) failure-kind None)
  (setv #^ (| bool None) retryable None)
  (setv #^ (| ProbeRow None) probe None)
  (setv #^ (| str None) result None)
  (setv #^ (| dict None) task None)
  (setv #^ (| int None) over-need-stop-MiB None))


(defwire EnvsReport
  "heartbeat の実行環境の root の名乗り: ready・preparing = env のキーの列・failed = 失敗の行の列・memory-unmeasured = 先の組みを memory を
   測らずに始めた root のキーの列(#3748)・ready-deps = 準備済みの root の依存のキー(dependency-key)の列(worker/protocol/heartbeat の
   env-heartbeat-part と同じ形)。"
  {:tags {:context "coordinator" :role "type" :reads "json"} :names :camel :unknown :ignore}
  (setv #^ (get tuple #(str ...)) ready #())
  (setv #^ (get tuple #(str ...)) preparing #())
  (setv #^ (get tuple #(EnvFailedRow ...)) failed #())
  (setv #^ (get tuple #(str ...)) memory-unmeasured #())
  (setv #^ (get tuple #(str ...)) ready-deps #()))


(defwire MeasuredJob
  "heartbeat の measured の欄 jobUses の 1 行(worker/protocol/heartbeat の measured-json と同じ形・worker/core/memory_rules の JobMeter): 常駐の
   job 1 つの CPU と memory の今。job = job の名・pid = 根の pid・cpu-ms = 木の process の CPU の累計の和(自分と待ち終えた子の utime + stime の
   ms — 同じ job と pid の 2 回の読みの差が、その間に木が使った CPU。pid が変われば起こし直された別の木)・rss-MiB = 木の rss の和・processes =
   木の process の数・pss-MiB = 木の PSS の和(None = worker が読めなかった・まだ読んでいない)・pss-at-ms = その PSS を読んだ刻(worker の
   壁の時計の epoch ms — PSS は数十秒ごとにだけ読み直す)・body-anonymous-MiB = 同じ読みの、木の中で PSS の最も大きい process(job の本体)の
   Anonymous(None = PSS と同じ)・started-at-ms = 根を起こした刻(worker の壁の時計の epoch ms — None = 名乗らない。起動からの時間を数える)。"
  {:tags {:context "coordinator" :role "type" :reads "json"} :names :camel :unknown :ignore
   :check [(bool job) (> pid 0) (>= cpu-ms 0) (>= rss-MiB 0) (> processes 0) (or (is pss-MiB None) (>= pss-MiB 0))]}
  (#^ str job)
  (#^ int pid)
  (#^ int cpu-ms)
  (#^ int rss-MiB)
  (#^ int processes)
  (setv #^ (| int None) pss-MiB None)
  (setv #^ (| int None) pss-at-ms None)
  (setv #^ (| int None) body-anonymous-MiB None)
  (setv #^ (| int None) started-at-ms None))


(defwire MeasuredLoad
  "heartbeat の機体の測った空き(欄 measured — worker/protocol/heartbeat の measured-json と同じ形・worker/core/load_rules の
   MachineLoad): at-ms = 読んだ刻(worker の壁の時計の epoch ms)・cpus = CPU の数・cpu-busy = 前の読みからの CPU の使いの割合(0〜1 —
   None = まだ数えられない)・memory-total-MiB / memory-available-MiB = kubelet の下の worker は追い出しの線の大きさと追い出しまでの
   空き、それ以外は MemTotal / MemAvailable(MiB — worker/core/eviction_rules の line-memory)・cpu-some-avg10 / cpu-full-avg10 /
   memory-some-avg10 / memory-full-avg10 = PSI の avg10(%— None = PSI の無い機体・full の行の無い kernel の cpu)・cpu-nice = cpu-busy の
   内の nice > 0 の process の分(0〜1 — None = 名乗らない〔測りの前の版の worker・数えられない読み〕)・task-cpu-some-avg10 = task を
   置く cgroup の層の CPU の PSI の some の avg10(%— None = 層の無い・読めない・前の版の worker)・cli-cpu-some-avg10 = 上に載る系の
   会話の CLI を置く cgroup の層(clis)の CPU の PSI の some の avg10(%— None = 層の無い・読めない・前の版の worker。task の置き先は
   読まない — 上に載る系の会話の置き先が GET /state で読む)・task-memory-MiB =
   走っている task ごとの memory の今の使い(task の id → MiB — 見張りの最後の読みの task の job の名の子 cgroup の anon + shmem、子の無い
   task は木の rss の和。None = 名乗らない〔見張りの読みが古い・測りの前の版の worker〕— 置き先は名乗られない task の要りの全部を
   予約する)・task-memory-by-tree-rss = その内で木の rss の和で数えた task の id(None = 全部を子 cgroup で数えたか前の版の worker —
   置き先は読まず GET /state に写す・2026-11-30)・task-peak-MiB = task ごとの memory の山
   (task の id → MiB — 見張りの 5 秒ごとの読みの task の使い〔task-memory-MiB と同じ数え〕の、走り出しからの最大。worker の log の「job の memory の最大」と同じ値で、
   終わった task も終わりから暫く名乗る。None = 名乗らない〔見張りの読みが古い・前の版の worker〕— core/cluster_policy の task-peaks-noted が
   task の行の山を書く・2026-11-15)・jobs-room-MiB = task を置く cgroup の層
   (jobs)の今の空き(MiB — 層の memory.max − memory.current・負もありうる。None = 名乗らない〔層の無い・線の古い・前の版の worker〕—
   置き先は名乗った worker には要りがこの空きにも収まる task だけを置く・2026-11-09)・prepare-wait-MiB = worker の版の準備が空きを待つ間に、
   worker が新しい受けの外へ取り置いた量(MiB — None = 待っていない・前の版の worker。置き先は名乗った worker に新しく常駐の job を置かない —
   core/cluster_policy の memory-misfit・2026-11-10)・job-uses = 常駐の job ごとの CPU の累計と memory の今(MeasuredJob の列 — None =
   名乗らない〔見張りの読みが古い・前の版の worker〕。置き先は読まず、GET /state で測りの読み手が job ごとの CPU と PSS を 1 か所から読む・
   2026-11-10)・job-uses-at-ms = その見張りの読みの刻(worker の壁の時計の epoch ms — CPU の累計の差を割る間)・urgent-memory-available-MiB /
   urgent-jobs-room-MiB = worker が上に載る系の残す線を外して数えた memory の空きと jobs の層の空き(MiB — None = 線が空きを縮めていない・前の版の
   worker。置き先は急ぎの優先の task だけをこの空きで数える — core/measured_room の頭の註の急ぎの task の空き・2026-11-10)・
   lend-memory-available-MiB / lend-jobs-room-MiB = worker が線の内を貸す下の線で数えた memory の空きと jobs の層の空き(MiB — None = 貸さない・
   前の版の worker。置き先は場所を譲る名乗りの task だけを借りとしてこの空きで数える)・reclaim-MiB = 上に載る系が memory の不足で仕事を
   待たせている間に、機体の空きが線を割った量(MiB — None = 待っていない。置き先は借りの task をこの量まで止めて待ちの行へ戻す — どちらも
   core/measured_room の頭の註の線の内の貸し・2026-11-12)・hosted-lend-MiB = 区画の持つ clis の層が tasks 区画の外へ貸す量(MiB — 0 = 上に
   載る系が待っている・None = 貸さない〔区画が clis の層を持たない・取り返しの印が無い・前の版の worker〕。置き先は場所を譲る名乗りの task
   だけを区画の和を越えてこの量まで借りとして置き、区画と貸しを越えた借りを止めて待ちの行へ戻す — ADR-DOE-CLUSTER-005 R13・
   core/cluster_policy の borrowed-over・2026-11-15)。coordinator は保存せず、task の置き先を
   この値から数え(core/measured_room)、GET /state の worker の行に写す。"
  {:tags {:context "coordinator" :role "type" :reads "json"} :names :camel :unknown :ignore
   :check [(> cpus 0) (or (is cpu-busy None) (<= 0 cpu-busy 1)) (>= memory-total-MiB memory-available-MiB 0)
           (all (gfor v #(cpu-some-avg10 cpu-full-avg10 memory-some-avg10 memory-full-avg10 task-cpu-some-avg10 cli-cpu-some-avg10)
                      (or (is v None) (>= v 0))))
           (or (is cpu-nice None) (<= 0 cpu-nice 1)) (or (is prepare-wait-MiB None) (>= prepare-wait-MiB 0))
           (or (is reclaim-MiB None) (> reclaim-MiB 0)) (or (is hosted-lend-MiB None) (>= hosted-lend-MiB 0))
           (all (gfor told #(task-memory-MiB task-peak-MiB)
                      (or (is told None)
                          (all (gfor #(k v) (.items told)
                                     (and (isinstance k str) (isinstance v int) (not (isinstance v bool)) (>= v 0)))))))]}
  (#^ int at-ms)
  (#^ int cpus)
  (#^ int memory-total-MiB)
  (#^ int memory-available-MiB)
  (setv #^ (| float None) cpu-busy None)
  (setv #^ (| float None) cpu-some-avg10 None)
  (setv #^ (| float None) cpu-full-avg10 None)
  (setv #^ (| float None) memory-some-avg10 None)
  (setv #^ (| float None) memory-full-avg10 None)
  (setv #^ (| float None) cpu-nice None)
  (setv #^ (| float None) task-cpu-some-avg10 None)
  (setv #^ (| float None) cli-cpu-some-avg10 None)
  (setv #^ (| dict None) task-memory-MiB None)
  (setv #^ (| (get tuple #(str ...)) None) task-memory-by-tree-rss None)
  (setv #^ (| dict None) task-peak-MiB None)
  (setv #^ (| int None) jobs-room-MiB None)
  (setv #^ (| int None) prepare-wait-MiB None)
  (setv #^ (| (get tuple #(MeasuredJob ...)) None) job-uses None)
  (setv #^ (| int None) job-uses-at-ms None)
  (setv #^ (| int None) urgent-memory-available-MiB None)
  (setv #^ (| int None) urgent-jobs-room-MiB None)
  (setv #^ (| int None) lend-memory-available-MiB None)
  (setv #^ (| int None) lend-jobs-room-MiB None)
  (setv #^ (| int None) reclaim-MiB None)
  (setv #^ (| int None) hosted-lend-MiB None))


(defwire PrepareReport
  "heartbeat の準備の姿(欄 prepare — worker/protocol/heartbeat の prepare-json と同じ形・worker/core/prepare_rules の頭の註): state = 準備の
   状態(running = 続いている・done = 済んだ・failed = 落ちた・unreadable = 準備の file を読めない・malformed = file の形の誤り)・
   provides = 準備で足した能力の名の列(provides に足して名乗った物 — 写すだけ)・since-ms = その状態に入った刻(epoch ms・None = 書き手が
   書かなかった)・stage = 段の名(running の今の段・failed の落ちた段 — 空 = 無い)・reason = 訳の文(空 = 無い)。"
  {:tags {:context "coordinator" :role "type" :reads "json"} :names :camel :unknown :ignore
   :check [(in state #("running" "done" "failed" "unreadable" "malformed")) (or (is since-ms None) (>= since-ms 0))]}
  (#^ str state)
  (setv #^ (get tuple #(str ...)) provides #())
  (setv #^ (| int None) since-ms None)
  (setv #^ str stage "")
  (setv #^ str reason ""))


(defwire EnvSweepFailure
  "heartbeat の env 掃除の失敗(欄 envSweepFailure — worker/protocol/heartbeat の env-heartbeat-part と同じ形・worker/core/env_upkeep の
   SweepFailure): step = 落ちた片づけの名(空でない)・detail = 失敗の訳(例外の名と文の 1 行)・since-ms = 同じ失敗が続き始めた刻(epoch ms)。"
  {:tags {:context "coordinator" :role "type" :reads "json"} :names :camel :unknown :ignore
   :check [(bool step) (>= since-ms 0)]}
  (#^ str step)
  (#^ str detail)
  (#^ int since-ms))


(defwire HeartbeatBody
  "POST /heartbeat の本文(worker/protocol/heartbeat の heartbeat-body と env-heartbeat-part と同じ形): name = worker の名(空でない)・
   provides / exclusive = 能力の名の列(labels = 旧い形の名乗り — 判断が断る)・node・versions / tools = 名 → 版・platform・
   envs = root の名乗り・env-capacity = disk の条件・statuses = 状態の報告の行の列(StatusRow)・
   endpoint・boot = process の世代・boot-at = 起動時刻(epoch ms)・format = 本文の形の版・kept-when-cut-off = 途絶しても動かし続けてよい印を
   今持っている job の名の列(#2804 — None = 欄の無い古い worker = 印を知らない)・stopping = この世代が止まり始めた
   (drain の頼みを通らない止めの名乗り — 判断はこの世代を drain に載せる・#2819。名乗らない旧い worker は偽)・overlaps-elder = この
   世代は同じ名の前の世代がまだ走っている間に起きた(起動の script が前の世代の dir の錠を持たれていると見た — RollingUpdate・AL-D2e)。
   判断は新しい世代の名乗りで前の世代の process の lease を外さない(#3770 は前の世代が終わった時だけ — 前の世代が実は止まっていれば、
   lease の窓を越えて黙った後に外す・cluster_policy.sweep-stopped-generations)。名乗らない旧い worker は偽。
   account-token = worker の ServiceAccount の token の状態(ok・stale = 置き直しが遅れた・expired・unreadable。
   名乗らない worker(Pod の外・旧い worker)は ok)・room-file = 枠の file の状態(ok・unreadable・malformed — ok でない間 worker は
   前に名乗った枠のまま。file を読まない worker・旧い worker は ok)・doeff-commit = その process の doeff の版
   (起動の script の WORKER_DOEFF_COMMIT。版を持たない worker・旧い worker は空)・memory-MiB = 枠の file の行の
   常駐の job の memory の予算(欄 memoryMiB・0 以上の MiB。job の側の枠 — 置いた job の settle の和 + 新しい job の
   settle がこの値以下の時だけ置く。名乗らない worker(枠の file の外の機体)は None で、memory で縛らない)・measured = 機体の
   測った空き(MeasuredLoad — 測れない worker・旧い worker は None。task の置き先はこの値から数え、None の worker には task を置かない)・
   child-environ = worker が job の子へ渡す環境変数の名の列(名乗らない旧い worker は None — GET /state の worker の行に写すだけで、
   置き方の判断には使わない)・pod-ip = その世代の Pod の IP(欄 podIp — k8s の downward API の status.podIP か /etc/hosts の自分の名の行。
   名乗らない worker(Pod の外・旧い worker)は空。job の Service の振り先〔EndpointSlice〕の材料 — core/endpoints_policy)・
   pinned-to-node = この世代は node に縛られ、印の在る job を長い柵(ClusterTiming.pinned-keep-fence-ms)まで動かし続ける(起動の引数
   --pinned-to-node・止まり始めた世代は名乗らない — 判断は印の約束に残し、約束の期限をその柵から求める・cluster_policy.kept-window-ms。
   名乗らない旧い worker は偽)。prepare = 準備の姿(PrepareReport — 準備の file を渡された worker だけが名乗る。名乗らない worker・旧い
   worker は None。準備で足した能力は provides に入って届く — 判断は GET /state の worker の行と、done でない間の Worker の status に写す)。
   旧い worker が送る taskReserve・backgroundRoom・capacity(手書きの task の枠 — 消した欄)は欄に持たずに捨てる(:unknown :ignore)。"
  {:tags {:context "coordinator" :role "type" :reads "json"} :names :camel :unknown :ignore
   :check [(> (len name) 0) (or (is memory-MiB None) (>= memory-MiB 0))]}
  (#^ str name)
  (setv #^ (| (get tuple #(str ...)) None) provides None)
  (setv #^ (| (get tuple #(str ...)) None) exclusive None)
  (setv #^ object labels None)
  (setv #^ str node "")
  (setv #^ (| (get dict #(str str)) None) versions None)
  (setv #^ (| (get dict #(str str)) None) tools None)
  (setv #^ str platform "")
  (setv #^ (| EnvsReport None) envs None)
  (setv #^ str env-capacity "ok")
  (setv #^ (get tuple #(StatusRow ...)) statuses #())
  (setv #^ (| str None) endpoint None)
  (setv #^ (| str None) boot None)
  (setv #^ (| int None) boot-at None)
  (setv #^ int format 1)
  (setv #^ (| (get tuple #(str ...)) None) kept-when-cut-off None)
  (setv #^ bool stopping False)
  (setv #^ bool overlaps-elder False)
  (setv #^ bool pinned-to-node False)
  (setv #^ str account-token "ok")
  (setv #^ str room-file "ok")
  (setv #^ str doeff-commit "")
  ;; wire の名を memoryMiB にするため、欄の名は単位の綴りのまま(:camel の写しが memory-MiB → memoryMiB)。
  (setv #^ (| int None) memory-MiB None)
  (setv #^ (| MeasuredLoad None) measured None)
  (setv #^ (| (get tuple #(str ...)) None) child-environ None)
  (setv #^ str pod-ip "")
  (setv #^ (| PrepareReport None) prepare None)
  (setv #^ (| EnvSweepFailure None) env-sweep-failure None))


(defwire ResourceBody
  "資源の宣言(POST /resources/<種類> と PUT /resources/<種類>/<名>)の包み: name = 資源の名(POST だけ — 形の検めは resource_policy)・
   spec = 宣言の中身(JSON の object — Service の行は job-from-json・Rollout は validate-rollout-spec が読む。行の型は #2447)・
   resource-version = 読んだ時の版(PUT — 古い版の書きは 409)。"
  {:tags {:context "coordinator" :role "type" :reads "json"} :names :camel :unknown :ignore}
  (setv #^ (| str None) name None)
  (setv #^ (| dict None) spec None)
  (setv #^ (| int None) resource-version None))


(defwire TaskBody
  "POST /tasks と PUT /detached/<key> の本文: program = 置き場に置いた Program の sha・revision = 送り手の commit・name・needs = 要る能力の
   名の列・runtime-env = 実行環境の宣言(JSON の object)・environ = 子の環境変数(名 → 文字列)・lease-seconds / retain-seconds(None = 道の
   既定)・priority / limits(置き方の名乗り)・notify(終わりの知らせ先)・format。旧い形の欄(requires・env・blob・versions)は判断が理由つきで断る。欄の中身の規則(sha の形と置き場に在るか・needs の名・
   環境変数の名・宣言の形)は判断が読む — 判断の理由の文を前のまま保つため、ここでは欄の在否と大きな型だけを決める。"
  {:tags {:context "coordinator" :role "type" :reads "json"} :names :camel :unknown :ignore}
  (setv #^ object program None)
  (setv #^ object revision None)
  (setv #^ str name "")
  (setv #^ object needs None)
  (setv #^ object requires None)
  (setv #^ object env None)
  (setv #^ object blob None)
  (setv #^ object versions None)
  (setv #^ object runtime-env None)
  (setv #^ object environ None)
  (setv #^ object lease-seconds None)
  (setv #^ object retain-seconds None)
  ;; 置き方の名乗り(2026-10-11): priority = 置く順の優先(整数・None = 0)・limits = 同時数の上限の列(None = 無し)。形は判断が読む。
  (setv #^ object priority None)
  (setv #^ object limits None)
  ;; 終わりの知らせ先(2026-10-21 — 切り離した task だけが読む。None = 知らせない)。形は判断が読む。
  (setv #^ object notify None)
  ;; memory の要り(2026-11-02 — 1 本の山の MiB。置き先が測った空きから「要り − 今の使い」を予約する)。形は判断が読む。
  (setv #^ object memory-MiB None)
  ;; 仕事の形(2026-11-10 — 切り離した task だけが読む。None = 名乗らない。置き先が同じ形の測った山を要りに数える)。形は判断が読む。
  (setv #^ object shape None)
  ;; 仕事の形の族(2026-11-15 — 切り離した task だけが読む。None = 名乗らない。形に近い回の山が無い task の要りを族の近い回の山で数える)。
  ;; 形は判断が読む。
  (setv #^ object family None)
  ;; 測った空きの門の外の名乗り(2026-11-11 — 切り離した task だけが読む。None = 名乗らない。真なら置き先が空きを判じない)。形は判断が読む。
  (setv #^ object ungated None)
  ;; 場所を譲る名乗り(2026-11-11 — 切り離した task だけが読む。None = 名乗らない。真なら急ぎの task が止めて場所を空けてよい)。形は判断が読む。
  (setv #^ object preemptible None)
  ;; 待ちの期限(2026-11-12 — 切り離した task だけが読む。None = 期限なし。queued のまま待ってよい秒)。形は判断が読む。
  (setv #^ object queue-limit-seconds None)
  ;; 担い手が消えた時の走らせ直しの名乗り(2026-11-04 — 切り離した task だけが読む。None = 名乗らない)。形は判断が読む。
  (setv #^ object rerun None)
  (setv #^ object format 1))


(defwire RetargetBody
  "POST /detached/<key>/retarget の本文(2026-11-17 — 待っている切り離した task の置き先の替え): away = needs から外す能力の名の列・toward = 足す
   能力の名の列・reason = 替える訳の 1 行。名の規則と空の列の断りは判断が読む(detached_policy.retarget-detached)。"
  {:tags {:context "coordinator" :role "type" :reads "json"} :names :camel :unknown :ignore}
  (setv #^ object away None)
  (setv #^ object toward None)
  (setv #^ str reason ""))


(defwire WarmBody
  "POST /warm の本文: runtime-env = 温める実行環境の宣言・ttl-seconds = 行の期限・needs(と旧い requires)= 要る能力・holder = 頼み手
   (None = 送り手)・urgent = 急ぎの名乗り(shared/intent/warm_model の WarmRuntimeEnv の urgent — 欄の無い本文は偽)。中身の規則は
   warm_policy が読む。"
  {:tags {:context "coordinator" :role "type" :reads "json"} :names :camel :unknown :ignore}
  (setv #^ object runtime-env None)
  (setv #^ object ttl-seconds None)
  (setv #^ object needs None)
  (setv #^ object requires None)
  (setv #^ (| str None) holder None)
  (setv #^ bool urgent False))


(defwire LegacyJobsBody
  "旧い PUT /jobs の本文: jobs = 宣言の行の列(行の形は判断が読む — 行の型は #2447)・actor = 送り手(header X-Actor が無い時)。"
  {:tags {:context "coordinator" :role "type" :reads "json"} :names :camel :unknown :ignore}
  (#^ (get tuple #(dict ...)) jobs)
  (setv #^ (| str None) actor None))


(defrecord BodyMalformed
  "道の本文が型の約束の形でない(欠けた欄・型の違う値・JSON の object でない本文)— 受け口は 400 と reason で断る。"
  {:tags {:context "coordinator" :role "type"}}
  (#^ str reason))


(defrecord BodyUnreadable
  "道の本文の読み(ReadBody)の中で例外が上がった — 調停ループが値にして判断 respond へ渡し、respond が自分の欠陥の囲みの中で上げ直して、
   送り手の誤り(BodyInvalid → 400)か coordinator の欠陥(→ 500 の Fault・上がった所つき)かを 1 か所で決める(#2796 — 本文の読みが判断の
   外へ移った後、読みの中の例外が調停ループの外まで抜けて coordinator の process ごと落ちた)。error = 上がった例外。"
  {:tags {:context "coordinator" :role "type"}}
  (#^ Exception error))


;; 道の本文の答えの型の和(ReadBody の答え・判断 respond が受ける本文 — まだ型にしていない道は JSON の object)。
(setv RequestBody (| LeaseBody TaskResultBody DrainBody ReadinessBody MetricsBody ProgramBody BoardWrite HeartbeatBody ResourceBody TaskBody RetargetBody WarmBody LegacyJobsBody BodyMalformed (get dict #(str object))))


(defclass [(dataclass :frozen True)] ReadBody [EffectBase]
  "受けた要求 1 件(shared/intent/protocol の Request)の本文を、その道の型に解く。答え = 道の型の値(LeaseBody など)・まだ型にして
   いない道は JSON の object(本文が無ければ空)・形が合わなければ BodyMalformed。答え手 = coordinator/protocol/request_bodies。"
  (#^ object request))
