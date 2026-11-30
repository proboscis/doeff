;;; doeff worker が管理する job の観測・記録・effect の型(判断の関数は worker/core/worker_rules — #2025 で分けた)。
;;;
;;; worker は「あるべき job の一覧」と「実際の子 process とコードの準備状況」を毎拍観測し、
;;; 差を埋める action を返す。action はそのまま effect として実行する。worker の記憶
;;; (JobRecord)は再起動で失われてよい一時的なもので、job の正本は宣言の側にある。
;;;
;;; job は 2 種類: service(once=False・終われば起動し直す常駐)と task(once=True・1 度だけ走らせて結果を返す)。
;;; job の宣言 JobSpec と段階 JobPhase は coordinator と共有の部品なので doeff_cluster._shared.intent.job_model、指紋 spec-hash は
;;; doeff_cluster._shared.core.job_rules に在る(#2025)。
(require doeff-hy.macros [val])
(require doeff-hy.record [defrecord defenum])
(val MODULE-TAGS {:context "worker" :role "intent"})
(import dataclasses [dataclass field])
(import enum [Enum StrEnum])  ; StrEnum = defenum の展開が名指す
(import doeff [EffectBase])
(import doeff_core_effects [Future AwaitProcessExit AwaitWarmChildExit])
(import doeff_cluster._shared.intent.runtime_env_model [EnvFailure])
(import doeff_cluster._shared.intent.job_model [JobSpec JobPhase])
(import doeff_cluster._shared.intent.due_model [DueAt DueNow DueNever])
(import doeff_cluster._shared.intent.compartment_model [HeldCompartment])


;; 業務の repo の木の形(2026-09-25 — クラスタの仕組みを業務の repo から切り出した時に、木の形を worker の引数へ出した)。
;;   import-roots = 子 process の PYTHONPATH に並べる木の中の dir(前が先)。bytecode の準備(code_prepare)も同じ根で module 名を決める。
;;   base-paths = 土台(worker の実行環境)の側の import の路 — 木の根の**後ろ**に並べる機体の絶対 path(2026-09-26)。pod は土台の
;;                package を image の venv に焼くので空。host の worker(node-h)は共有の venv に入れない土台の package(例 制御面の SDK)を
;;                ここで宣言する。業務の code は常に木の根が先に勝つ(同じ名の module は task の版の物)。子の PYTHONPATH は木の根
;;                と base-paths だけで、worker の process の PYTHONPATH は継がない(宣言の外の路が黙って混ざらない)。
;; 定義点はここ 1 つ(worker のコードの木・入口の検め・子 process の言い換えが同じ値を読む。値は worker の composition root が引数から作る)。
(defclass [(dataclass :frozen True)] CodeLayout []
  (setv #^ (get tuple #(str ...)) import-roots #("."))
  (setv #^ (get tuple #(str ...)) base-paths #())

  (defn #^ None __post-init__ [self]
    (when (not self.import-roots)
      (raise (ValueError "import-roots は 1 つ以上")))
    (for [path self.base-paths]
      (when (or (not (.startswith path "/")) (in ":" path) (in "," path))
        (raise (ValueError (.format "土台の import の路は機体の絶対 path(`:` と `,` を含まない): {!r}" path)))))
    (for [root self.import-roots]
      (when (or (.startswith root "/") (in ".." (.split root "/")) (in ":" root) (in "," root))
        (raise (ValueError (.format "import の根は木の中の相対の dir: {!r}" root))))))

  (defn #^ str pythonpath [self #^ str tree]
    "木の中の import の根と土台の import の路を PYTHONPATH の形に(`.` は木そのもの・木の根が先)。"
    (.join ":" (+ (lfor root self.import-roots (if (= root ".") tree (+ tree "/" root))) (list self.base-paths))))

  (defn #^ str roots-arg [self]
    "code_prepare の木 1 つの --roots の値。"
    (.join "," self.import-roots)))


(defclass CodeState [Enum]
  ;; REFUSED = 先の組みを始める前に worker が断った root(core/env_upkeep の warm-refusal)。組みを始めていないので準備の失敗ではなく、
  ;; 宣言された job の準備は断りの撃ち直しの間を待たない。
  (setv PREPARING "preparing" READY "ready" FAILED "failed" REFUSED "refused"))


(defclass [(dataclass :frozen True)] CodeView []
  "revision ごとに展開したコードの観測。path は READY の時だけ在る。failed-ms = FAILED か REFUSED になった時刻(epoch ms)。"
  (#^ str revision)
  (#^ CodeState state)
  (setv #^ (| str None) path None)
  (setv #^ str detail "")
  (setv #^ (| int None) failed-ms None)
  ;; 実行環境の root の準備の失敗か先の組みの断り(env の job だけ)。kind と一時かを coordinator へ運ぶ(置き直しと答えの型)。
  (setv #^ (| EnvFailure None) failure None)

  (defn #^ None __post-init__ [self]
    ;; 木の置き場は READY の時だけ在る事を、作る時に確かめるため(ready-path がこの対応に頼る)。
    (when (!= (= self.state CodeState.READY) (is-not self.path None))
      (raise (ValueError (.format "path は READY の時だけ在る: {} {} path={!r}" self.revision self.state.value self.path))))))


(defclass [(dataclass :frozen True)] ProcessView []
  "worker が起動した子 process 1 本の観測。exit-code が None なら終了を観測していない。"
  (#^ str name)
  (#^ JobSpec spec)
  (#^ int attempt)
  (#^ int pid)
  (#^ int started-ms)
  (setv #^ (| int None) exit-code None)
  ;; process の世代の名(worker が起こすたびに新しく振る・再起動した worker でも重ならない)。子 process へ渡し、子の readiness と
  ;; 計器の報告に載る。coordinator は「担い手が running と報告している process の名」と一致する報告だけを数える。
  (setv #^ str instance "")
  ;; 入れ替え(handoff)で退いた process: 元の job の名。退いた process は名を「<元の名>#retired-<世代の名>」へ移して動かし続け、
  ;; 新しい process が Ready と数えられた後に止める(宣言に寿命の上限 retired-ms が在れば、新の Ready で止めず、自分で終わるか上限を
  ;; 越えた時に止める — #4072 の D-2)。None = 退いていない。
  (setv #^ (| str None) retired-from None)
  ;; 退いた刻(epoch ミリ秒 — RetireJob を実行した process-host が書く)。寿命の上限 retired-ms を数える起点。None = 退いていない。
  (setv #^ (| int None) retired-at-ms None)
  ;; この process へ最後に知らせた退きの知らせ(#3672 — retirement_model の AwaitRetirement の答え): Retired = 退く(RetireJob が名から
  ;; 外す時に送る)・HandoffAbandoned = 退きを取り消した(入れ替えの諦め — NoticeJob)。None = 何も知らせていない。型は下の止めの訳の
  ;; 値なので文字列の注記(この class を作る時に名がまだ無い)。
  (setv #^ "Retired | HandoffAbandoned | None" notice None))


(defclass ProbeState [Enum]
  ;; QUEUED = 同じ木の検めの process が走っているので、その終わりを待っている(同じ木の検めは 1 本ずつ — 2026-09-27)。
  (setv QUEUED "queued" RUNNING "running" PASSED "passed" FAILED "failed"))


(defclass [(dataclass :frozen True)] ProbeView []
  "入口の検め(probe)1 回の観測(2026-09-25)。鍵 = 検めた job の spec-hash(版・入口・引数の指紋)。FAILED の detail は理由の 1 行、
   failed-ms = FAILED になった時刻(epoch ms — 撃ち直すまでの間を数える)。
   started-ms = 今の(RUNNING)または最後の検めの process を起こした時刻(epoch ms・まだ起こしていなければ None)・
   attempts = この spec を検めた回数(撃ち直すたびに 1 増える)・last-failure = 前の回の失敗の理由(撃ち直しの間も消さない — 2026-09-27)。"
  (#^ str spec-hash)
  (#^ ProbeState state)
  (setv #^ str detail "")
  (setv #^ (| int None) failed-ms None)
  (setv #^ (| int None) started-ms None)
  (setv #^ int attempts 1)
  (setv #^ str last-failure ""))


(defrecord ProbeStatus
  "状態の報告に載せる入口の検めの姿(2026-09-27): state = ProbeState の値・elapsed-seconds = 今の検めを起こしてからの秒
   (まだ起こしていなければ 0)・attempts = 回数・last-failure = 直前の失敗の理由(無ければ空)。"
  (#^ str state)
  (#^ int elapsed-seconds)
  (#^ int attempts)
  (#^ str last-failure))


(defclass [(dataclass :frozen True)] EnvDisk []
  "実行環境の root の置き場の disk の観測(2026-09-26): free = 共有の disk の空き(byte)・sweep-wanted = 掃除の係が拍を求めている
   (roots の合計が上限を越えている・最後に数えてから完成した root の集合が変わった・まだ数えていない・掃除が走っている —
   env_upkeep.sweep-wanted・#3732)・pinned = 掃除の係が今持っている固定の集合(root のキー env-<キー>)・swept = 起動から最初の掃除が
   数えの答えを読んで消しの task を起こすまで進んだか(消しの終わりは待たない・一度真になったら戻らない — 世代の受け渡しと keeper の
   世代入れ替えの確定点 committed の条件)。worker の判断は固定の集合が
   変わった時と、sweep-wanted が真の時に SweepEnvs を撃つ。"
  (#^ int free)
  (#^ bool sweep-wanted)
  (#^ (get frozenset str) pinned)
  (setv #^ bool swept False))


(defclass [(dataclass :frozen True)] WarmEnv []
  "coordinator の温める表から受けた env 1 つ(heartbeat の返事の warm)。key = この worker の root のキー(env-<キー>)・
   runtime-env = 宣言の JSON の文字列・urgent = 行の急ぎの名乗り(送り手の宣言 — 真なら判断は root の待ちの子を、上に載る系の残す線を
   外した jobs の層の空き WorldView.urgent-jobs-room で起こしてよいか判じる — warm_rules の warm-room-of)。worker は job の準備より低い
   優先度で準備する(準備済みなら何もしない)。"
  (#^ str key)
  (#^ str runtime-env)
  (setv #^ bool urgent False))


(defrecord ProgramUnfetched
  "Program を coordinator から取れなかった訳: detail = 訳の 1 行・gone = coordinator の答えが使える Program を渡さない(置かれていない 404・
   中身の sha256 がキーと違う — 待っても届かない。届かない・5xx は偽で、次の拍で取り直す)。"
  (#^ str detail)
  (#^ bool gone))


(defrecord ProgramGap
  "宣言の job 1 本の Program の file がこの worker の手元に無い(WorldView.program-gaps): job = job の名・failure = 最後に取れなかった訳
   (None = まだ取りに行っていない)。"
  (#^ str job)
  (setv #^ (| ProgramUnfetched None) failure None))


(defrecord OverNeedStop
  "見張りが要りの越えで止めた job の根 1 つ(MemoryStops.over-needs): job = process の名・pid = 根の pid・mib = 止めた時の task の使い(MiB)。"
  (#^ str job)
  (#^ int pid)
  (#^ int mib))


(defrecord MemoryStops
  "機体の memory の訳で job の process が止められた記録(WorldView.memory-stops — 状態の報告の訳に載せる): kills = 見張りが止めた job の根と
   止めた訳(#(process の名 根の pid 訳の文) の tuple — worker/protocol/memory_watch の MemoryKill)・oom-at-ms = jobs の層の memory.events の
   oom_kill が増えたのを読んだ刻(epoch ms の tuple — 古い順・見張りの印を残す間の物)・oom-unstamped = 見張りの最後の回の後に oom_kill が
   増えた(まだ刻が無い — 今の拍に起きた増えとして読む)・jobs-limit-bytes = 最後に jobs の層に掛けた memory.max(None = 掛けていない)・
   over-needs = kills のうち要りの越えで止めた物と、止めた時の使い(OverNeedStop の tuple — MemoryKill.over-need-mib)。"
  (setv #^ (get tuple #(tuple ...)) kills #())
  (setv #^ (get tuple #(OverNeedStop ...)) over-needs #())
  (setv #^ (get tuple #(int ...)) oom-at-ms #())
  (setv #^ bool oom-unstamped False)
  (setv #^ (| int None) jobs-limit-bytes None))


(defclass [(dataclass :frozen True)] WorldView []
  (#^ (get tuple #(CodeView ...)) codes)
  (#^ (get tuple #(ProcessView ...)) processes)
  ;; 入口の検めの観測(ProbeView)。既定は空(検めを知らない呼び手の WorldView をそのまま通す)。
  (setv #^ (get tuple #(ProbeView ...)) probes #())
  ;; 実行環境の root の置き場の disk(EnvDisk)。実行環境の job を扱わない worker は None(掃除をしない)。
  (setv #^ (| EnvDisk None) env-disk None)
  ;; root ごとの待ちの子の観測(WarmChildView — #3646)。起こした待ちの子が無ければ空。
  (setv #^ (get tuple #("WarmChildView" ...)) warm-children #())
  ;; この Pod の止まり(preStop の drain)が始まった(AL-D2p): preStop の入口が世代の file の隣に置いた印の世代が、この process の世代と
  ;; 同じ(worker/protocol/leaving_mark)。真の間、worker は handoff の job の新しい試行を起こさない(coordinator の返事の印 supersededBy に
  ;; 依らない — policy.start-step)。既定は偽(印を読まない呼び手・Pod の外の worker)。
  (setv #^ bool leaving False)
  ;; 機体の memory が逼迫(見張り worker/protocol/memory_watch の様子が TIGHT か DANGER)。真の間、worker の判断
  ;; (policy の ready-tree-step)は task(once)の起動を見送る(常駐の job は見送らない)。既定は偽(見張りを持たない呼び手・模擬の環境)。
  (setv #^ bool memory-tight False)
  ;; 機体の memory の見張りが止めた job の process の印(#(process の名 根の pid) の frozenset — 見張りが止めた単位の属する job の根)。
  ;; 判断(policy の plan-job)は終わった process を回収する時にこれを読み、見張りに止められた終わりを数える(続けて止められた job の
  ;; 起こし直しを止める — WorkerPolicy.memory-kill-limit)。既定は空(見張りを持たない呼び手・模擬の環境)。
  (setv #^ (get frozenset (get tuple #(str int))) memory-killed (frozenset))
  ;; jobs の層(job と待ちの子の置かれる cgroup)の今の空き = 見張りの最後の回に掛けた上限 − その回の使い(byte・負もありうる — 上限を
  ;; 使いより下げた続きの中)。判断(warm_rules の warm-child-roomless)は、待ちの子 1 本が入らない root の待ちの子を起こさず、その root の
  ;; task を入れ物 shim の冷えた道で起こす(入らない待ちの子は層の上限に当たって kernel の OOM kill で落ち、起こし直しの輪になった —
  ;; 2026-11-06 の node-d〜f)。None = 層が無い・見張りが上限を掛けない・まだ読めていない(空きで縛らない)。既定は None(模擬の環境)。
  (setv #^ (| int None) jobs-room None)
  ;; 急ぎの jobs の層の空き = 上に載る系(会話のターン)の残す線を外して決めた受けの上限 − 同じ使い(byte — 見張りの jobs-intake-urgent。
  ;; heartbeat が名乗る urgent-jobs-room と同じ数え方)。判断(warm_rules の warm-room-of)は、急ぎを名乗る温める行(WarmEnv の urgent)の
  ;; root の待ちの子だけをこの空きで判じる。None = 線が層を縮めていない・見張りが上限を掛けない・まだ読めていない(jobs-room で判じる)。
  ;; 既定は None(模擬の環境)。
  (setv #^ (| int None) urgent-jobs-room None)
  ;; 機体の memory の訳で job の process が止められた記録(MemoryStops — 見張りの止めの訳と jobs の層の kernel の OOM kill の刻)。判断
  ;; (policy の plan-job)は終わった process を回収する時に止めた訳を決め(stop-reason-of)、状態の報告の訳に載せる。既定は空(見張りを
  ;; 持たない呼び手・模擬の環境)。
  (setv #^ MemoryStops memory-stops (MemoryStops))
  ;; 宣言の job のうち、Program の file が手元に無い物(ProgramGap)。判断(policy の program-waits)は揃うまで job を起こさない — 子の入口は file を
  ;; 読めないと終了 code 3 で落ちる。既定は空(Program を取り寄せない呼び手)。
  (setv #^ (get tuple #(ProgramGap ...)) program-gaps #())
  ;; この worker の持つ区画(HeldCompartment の列 — 最後に読めた heartbeat の返事の写し・coordinator の MachineCompartments の行からの
  ;; 写しで、新しい事実ではない)。判断(policy の prepare-action)は、準備の区画(無ければ task の区画)の CPU の宣言(cpuMillis)から bytecode を焼く
  ;; 道具の並べる数を決める — container の CPU の上限(cgroup の cpu.max)を読まない。既定は空(区画を持たない worker・見張りを持たない
  ;; 呼び手・模擬の環境 — 道具の既定の並べる数のまま)。
  (setv #^ (get tuple #(HeldCompartment ...)) compartments #()))


(defclass StopStage [Enum]
  (setv TERM "term" KILL "kill"))


(defclass [(dataclass :frozen True)] StopProgress []
  (#^ int requested-ms)
  (#^ StopStage stage)
  (#^ int signalled-ms))


;; --- 止めの訳(#3713)— worker が job の process を止める訳の閉じた和。判断(policy の plan-job)が SignalJob に載せ、止めの計時の行が名乗る。
(defrecord SpecChanged
  "宣言の spec が、動いている process を起こした spec と違う(版・入口・引数ほか)— 旧を止めてから新を起こす。")

(defrecord Undeclared
  "job が宣言から外れた(coordinator の返事・宣言の file に無い)。")

(defrecord HandoffAbandoned
  "入れ替えの諦め(coordinator が期限で決めた)— 今の宣言の spec の新の process を止める。")

(defrecord Retired
  "入れ替えで退いた旧の process — 新が Ready と数えられた・元の job が宣言から消えた・handoff でなくなった。")

(defrecord CutOff
  "coordinator との連絡が柵(fence — 途絶しても動かし続けてよい印の在る job は keep-fence)を越えて途絶え、宣言を絞った
   (heartbeat_rules の desired-after-silence・desired-when-unreachable)。silent-ms = 最後に届いた返事からの ms。"
  (#^ int silent-ms))

(defrecord WorkerStopping
  "worker 自身の停止(止まれの合図)— 宣言を空として全 job を止める(core/program の worker-tick)。")

(val StopReason (| SpecChanged Undeclared HandoffAbandoned Retired CutOff WorkerStopping))


(defrecord JobStop
  "job の止めの進み(JobRecord.stopping): requested-ms = 最初に止めを求めた刻・stage = 最後に送った合図・signalled-ms = その刻・
   reason = 止める訳(KILL も最初の TERM と同じ訳を持ち回る — #3713)。"
  (#^ int requested-ms)
  (#^ StopStage stage)
  (#^ int signalled-ms)
  (#^ StopReason reason))


;; 起こしの見送りの訳(#3713): 宣言の job を、動いている process が無いのにこの拍で起こさない・起こせない訳。
;;   PREPARING = 木・root の準備待ち・PREPARE-FAILED = 準備の失敗(code-retry-ms の後の撃ち直しの間も)・DISK-FULL = 準備が disk の空き不足で
;;   失敗・PROBING = 入口の検め待ち・PROBE-FAILED = 入口の検めの失敗(撃ち直しの間も)・BACKOFF = 落ちた後の起こし直しの間・
;;   WARM-CHILD = 分かれ元の待ちの子の準備待ち・HANDOFF-ABANDONED = 入れ替えの諦め(宣言が変わるまで起こさない)・ELDER-RUNS = 準備と
;;   入口の検めは揃ったが、同じ名の前の世代がこの job を動かしている(印 elder-runs — coordinator が印を外すまで起こさない・AL-D2f)・
;;   LEAVING = この Pod の止まり(preStop の drain)が始まったので handoff の job の新しい試行を起こさない(WorldView.leaving — AL-D2p)・
;;   MEMORY-TIGHT = 機体の memory が逼迫(TIGHT か DANGER)の間、task を起こさない(WorldView.memory-tight — 常駐の job は見送らない)
;;   ・MEMORY-TIGHT-TIMEOUT = 逼迫での task の見送りが上限(WorkerPolicy.memory-tight-hold-limit-ms)を越えた。この worker では起こさず、
;;   一時の準備の失敗(env-failed・種類 memory-tight)として報告する(coordinator がこの worker を避けて置き直すか、回数が尽きたら終える)
;;   ・MEMORY-KILLED = 常駐の job が機体の memory の見張りに続けて止められた(WorkerPolicy.memory-kill-limit 回 —
;;   起動のたびに同じ memory の山を作る job は、起こし直しても同じ所で止められる。宣言の spec が変わるまで起こさない)
;;   ・PROGRAM-WAIT = Program の file がまだ手元に無い(WorldView.program-gaps — 取れた次の拍で起こす)。
(defenum StartHold PREPARING PREPARE-FAILED DISK-FULL PROBING PROBE-FAILED BACKOFF WARM-CHILD HANDOFF-ABANDONED ELDER-RUNS LEAVING MEMORY-TIGHT
         MEMORY-TIGHT-TIMEOUT MEMORY-KILLED PROGRAM-WAIT)


;; --- 待ちの子(#3646)-------------------------------------------------------------
;; 実行環境の root ごとに、その root の venv で module を前もって読み込み、まだ VM を起こさずに待つ常駐の子 process(入口 =
;; worker/entry/warm_child)。実行環境の task は、その root の待ちの子から fork で分かれて走る(読み込みの秒を task ごとに払わない)。
;; 待ちの子は env の値と資格を持たない(task の env は分かれる時に渡す)。

(defrecord WarmChildMark
  "待ちの子の準備完了の印(<S>/ready.json — 入口が読み込みの後に書く): threads = 書いた時の thread の数・vm-live = 生きた VM の数の 3 つ組。
   分かれる前に thread も VM も無い形(threads = 1・vm-live が全部 0)の時だけ準備済みに数える(条 WC3 — 判じるのは判断の層 1 か所)。
   services = 常駐の job(service)の頼み(入力の pipe・cgroup・知らせの中継)を受けられる版の待ちの子か(印の serviceForks —
   待ちの子は root の venv の版で走るので、印の無い古い版の待ちの子へ service を頼まない)。
   orphans = 頼みの orphan-seconds(worker の消失を退きとして扱い、寿命の上限まで待つ)を受けられる版の待ちの子か
   (印の orphanForks。頼みの形は知らない欄を断るので、印の無い版の待ちの子へ worker より長く生きる service を頼まない — 入れ物 shim で
   起こす)。pid = 印を書いた process(uv の下の python — 印の pid の欄。宿が準備完了の時の RSS を測る相手。欄の無い印は None)。"
  (#^ int threads)
  (#^ (get tuple #(int ...)) vm-live)
  (setv #^ bool services False)
  (setv #^ bool orphans False)
  ;; owners = 頼みの持ち主の socket(ownerSocket — ADR-DOE-CLUSTER-007 R1)を受けられる版の待ちの子か(印の ownerForks)。
  (setv #^ bool owners False)
  (setv #^ (| int None) pid None))


(defrecord WarmMarkUnreadable
  "準備完了の印の file は在るが、印の形に読めない(detail = 読めない訳)。入口は印を置き換えで書くので起きないはずの形 — 準備済みに
   数えず、待ちの子を止める(黙って「起こし中」のまま待たない)。"
  (#^ str detail))


(defrecord WarmLaunch
  "要る root の待ちの子の起こし方(判断の層が宣言から決める): root = READY の root の path・project = uv の --project(task の子と同じ規則
   launch.env-project-dir)・preload = 起動で読み込む module の名(名の順)・service = service だけが分かれる root の待ちの子か
   (warm_rules の service-only-warm-keys — 真なら宿は service の兄弟の cgroup に起こす。service の版の切り替えの道に在る子を、task の
   層の CPU の枠に置かない)。"
  (#^ str root)
  (#^ str project)
  (#^ (get tuple #(str ...)) preload)
  (setv #^ bool service False))


(defrecord WarmChildView
  "root ごとの待ちの子 1 つの観測。key = root のキー(env-<キー>)・pid = 待ちの子の process・started-ms = 起こした刻・mark = 準備完了の印
   (まだ書いていなければ None)・exit-code = 終わりを観測した code(走っていれば None)・ended-ms = 終わりを観測した刻・detail = 終わりの理由
   (log の最後の 1 行か、worker が止めた訳)・stop = worker が止め始めた後の進み(止めていなければ None)・refusals = この子を起こす前に、
   同じ root の待ちの子が続けて断った(起動を断った・分けるのを断った)回数(warm_rules の refusals-after が数える)・fork-refused = task を
   分けるのを断ったので worker が止めた子(StopWarmChild の refused)・size-bytes = この root の待ちの子が準備完了の時に測った RSS(byte —
   宿が印の pid の /proc から読み、同じ root の次の子へ引き継ぐ。まだ測っていなければ None — 判断は WorkerPolicy.warm-child-size-bytes の
   見積もりで数える)。"
  (#^ str key)
  (#^ int pid)
  (#^ int started-ms)
  (setv #^ (| WarmChildMark WarmMarkUnreadable None) mark None)
  (setv #^ (| int None) exit-code None)
  (setv #^ (| int None) ended-ms None)
  (setv #^ str detail "")
  (setv #^ (| StopProgress None) stop None)
  (setv #^ int refusals 0)
  (setv #^ bool fork-refused False)
  (setv #^ (| int None) size-bytes None))


(defclass Outcome [Enum]
  ;; EXITED = 停止を求めていないのに終了した・STOPPED = 停止を求めて終了を確認した
  (setv EXITED "exited" STOPPED "stopped"))


;; StartJob の答え: 起こせなかった事は例外でなく値で返す。待ちの子の混み(5 秒の内に答えない)や命令の無さで
;; 普通に起きる答えで、例外にすると worker-tick を抜けて worker の process ごと落ち、機体の上の job を全部道連れにした(10-24 02:42 JST)。
(defrecord JobStarted
  "StartJob で子を起こした: name = job の名・pid = 起こした子の pid。"
  (#^ str name)
  (#^ int pid))


(defrecord JobNotStarted
  "StartJob で子を起こせなかった(子の表に載せない): name = job の名・warm-key = 待ちの子から分けようとした root のキー(None = 入れ物 shim の
   道)・detail = 断りの訳・at-ms = 起こそうとした刻(epoch ms — 待ちの子が分けるのを断った時、その待ちの子より後の断りかを判断が照らす)。
   判断は job だけの失敗(failures と backoff)に数え、待ちの子の道の断りはその待ちの子の断りにも数える(policy の record-after・
   warm-child-actions)。"
  (#^ str name)
  (#^ (| str None) warm-key)
  (#^ str detail)
  (#^ int at-ms))


(defclass [(dataclass :frozen True)] JobRecord []
  "worker の一時的な記憶。process の生死はここではなく観測(ProcessView)が持つ。"
  (#^ str name)
  (setv #^ int attempts 0)
  (setv #^ (| int None) last-exit-ms None)
  (setv #^ (| Outcome None) last-outcome None)
  (setv #^ (| int None) last-exit-code None)
  (setv #^ (| JobStop None) stopping None)
  ;; 続けて exit code が 0 でなく終わった回数(失敗の数え方・状態の表示に使う)。exit code 0 の終わりは失敗ではないので 0 に戻す。
  ;; stable-run-ms 以上動いた process を入れ替えで名から外した時も 0 に戻す(unexpected-exits も — 報告の境と同じ)。
  (setv #^ int failures 0)
  ;; 最後に起動した時刻(十分長く動いた後の終了は数え直す)。
  (setv #^ (| int None) last-start-ms None)
  ;; 停止を求めずに続けて終わった回数(exit code を問わない — 起こし直しの間 backoff を伸ばす)。失敗の数え方とは別に持つ
  ;; (exit code 0 で終わってすぐ起こし直すサービスも、間を伸ばして起こし直しの連打を避ける)。
  (setv #^ int unexpected-exits 0)
  ;; 機体の memory の見張りに続けて止められた回数(WorkerPolicy.memory-kill-limit に達したら起こし直さない)と、最後に止められた process の
  ;; spec の指紋(spec-hash — 数えるのは同じ spec の間だけ。宣言が変われば新しい spec は起こす)。memory-kill-reset-ms 以上動いてから
  ;; 終わったら 0 に戻す(止められても、その前に仕事を回せた job は数え直す)。
  (setv #^ int memory-kills 0)
  (setv #^ (| str None) memory-killed-spec None)
  ;; 最後の StartJob が起こせなかった答え(起こせた StartJob で None に戻す)。続けて落ちた回数(failures・
  ;; unexpected-exits)にも数え、backoff はこの刻から数える(policy の in-backoff)。task は終わった事にしない(last-outcome を書かない —
  ;; backoff の後に起こし直す)。
  (setv #^ (| JobNotStarted None) not-started None)
  ;; 最後に名乗った起こしの見送りの訳(#3713 — 同じ訳が続く間は行を出さない・None = 見送っていない)。拍の Program が拍の終わりに書く。
  (setv #^ (| StartHold None) held None)
  ;; 機体の memory の逼迫で task の起動を最初に見送った刻(拍の終わりの held-records が書く・起こした StartJob で None に戻す)。
  ;; 逼迫が続いて WorkerPolicy.memory-tight-hold-limit-ms を越えた task は、この worker では起こさず一時の準備の失敗として報告する。
  (setv #^ (| int None) memory-tight-since-ms None)
  ;; 最後に回収した終わりを機体の memory の訳で止めた訳(ReapJob.stop-reason — None = memory の訳の止めではない)。状態の報告の訳に載せる
  ;; (task の終わりは coordinator の lost の訳になる)。
  (setv #^ (| str None) last-stop-reason None)
  ;; 最後に回収した終わりを見張りが要りの越えで止めていれば、止めた時の使い(MiB — ReapJob.over-need-mib・None = 要りの越えの止めではない)。
  ;; task の状態の報告が coordinator へ運ぶ(走らせ直しを名乗る task は次の試行へ戻る — coordinator の cluster_policy.over-need-detached)。
  (setv #^ (| int None) last-over-need-mib None))


(defclass [(dataclass :frozen True)] WorkerPolicy []
  (setv #^ int stop-grace-ms 10000)
  (setv #^ int kill-grace-ms 5000)
  ;; 入れ物 shim の掃除の余裕(#2940): shim の猶予(止めの合図から shim が job の group を強いて止めるまで)は、停止の猶予から
  ;; この余裕を引いた値(導く所は worker/core/shim_timing の shim-spans の 1 か所)。余裕は shim の掃除そのもの(ms の桁)と、拍の頭の時計の
  ;; 読みから止めの合図を実際に送るまでの遅れを覆い、shim の期限(猶予 + 余裕)を worker の KILL(停止の猶予の後の拍)より前に置く。
  (setv #^ int shim-sweep-margin-ms 1500)
  ;; 予期せず終わった job を起こし直すまでの間。続けて落ちるたびに倍にし(k8s の CrashLoopBackOff と同じ形)、上限で止める。
  ;; stable-run-ms より長く動いてから終わった時は 1 回目として数え直す。
  (setv #^ int restart-backoff-ms 2000)
  (setv #^ int restart-backoff-max-ms 60000)
  (setv #^ int stable-run-ms 60000)
  ;; コードの準備に失敗した版を作り直すまでの間(失敗が続く版で git と焼きを毎拍撃たない)。
  (setv #^ int code-retry-ms 30000)
  ;; recreate の job の旧い process が動いている間の新しい版の準備で、bytecode を焼く道具に渡す並べる数(--jobs・正の整数 — 2026-10-08)。
  ;; 旧い service と焼きが同じ Pod の memory の上限を分け合うので、道具の既定(cgroup の CPU の上限・天井 BAKE-JOBS-CEILING)より絞る。node-h の測り(MemoryMax 1650M =
  ;; Pod の 2Gi から旧い記録の service の anon 364MB を引いた値・CPU 400%・空の保存先から全部を焼く・1 回ずつ)で、回収できない anon の
  ;; 最高は並べる数 4 で 1.59GB(上限に当たった数 9・焼く時間 359 秒)、並べる数 2 で 358MB(上限に当たった数 0・414 秒)。2 なら旧と足して
  ;; 約 0.72GB で、Pod の上限に約 1.4GB の余りがある。旧が動いていない準備はこの値を使わない(道具の既定のまま — policy.replace-step だけが載せる)。
  (setv #^ int compile-jobs-while-replacing 2)
;; 周の間の待ちに周期の上限は無い — 次の期限・宣言の変化・子の終わり・止め・掃除の終わりの早い 1 つまで待つ(#3871 の単位 4)。
  ;; 呼び鈴で起きる時も、周の終わりからこの秒は空ける(変化が途切れなく続いても周は 1 秒に 1 / wake-gap-seconds 回まで — #2692)。
  (setv #^ float wake-gap-seconds 0.1)
  ;; 入れ替えで退いた process を job 1 つにつき同時に置く上限 R の既定(#4072 の D-3・正の整数 — job の宣言の readiness の retiredLimit が
  ;; 在ればそちら)。退いた process が居る間に宣言が変われば、R 未満なら今の process も退かせて新を並べ、R に達していれば退いた process
  ;; を止めずに、今の process も退かせずに待つ(同時に動くのは R + 1 まで — 条 C14。退いた process が回している仕事は切らない —
  ;; D-3 の改め)。退いた process が寿命の上限(JobSpec.retired-ms)まで残る job で、宣言し直しが重なると並ぶ数を抑える。
  (setv #^ int retired-limit 3)
  ;; 待ちの子が準備完了の印を書く前に終わる(起動を断る)事が同じ root で続いた時に、起こし直しを止めて、その root から分かれる task を
  ;; env-failed で終える回数(正の整数)。断りが決定的(import の失敗など)なら起こし直しても同じで、上限が無いと task は PREPARING のまま
  ;; worker の枠を取り続けた(2026-10-10 に 1,092 回・10 時間)。task を分けるのを断った待ちの子(worker が止める)も同じ数えに乗る
  ;; (warm_rules の ended-refusing)。
  (setv #^ int warm-refusal-limit 3)
  ;; 常駐の job(service — JobSpec.once が偽・実行環境を宣言した job)も、その root の待ちの子から分けて起こすか。
  ;; 分けた service は待ちの子が読み込んだ module の頁を共有する(何もしない job の本体 1 本 170 MB の 8 割が読み込んだ code と型)。
  ;; 偽 = 今までどおり入れ物 shim で冷えた起動。真でも、印で service を受けると名乗らない版の待ちの子と、断りの上限に届いた待ちの子の
  ;; root の service は入れ物 shim で起こす(warm_rules の service-start)。機体の配備が worker の環境変数 DOEFF_WORKER_WARM_SERVICES で入れる。
  (setv #^ bool warm-services False)
  ;; service のために待ちの子を起こす root の、実行環境の service の本数の下限(正の整数)。待ちの子そのものが
  ;; 読み込んだ頁を持つ(node-h の測りで RSS 約 500 MB)ので、service が 1〜2 本の root では分けても本体の合計が減らない。task か温める表の
  ;; ために待ちの子を起こす root の service は、本数によらず分ける(待ちの子は既に居る — warm_rules の service-warm-keys)。
  (setv #^ int warm-services-min 3)
  ;; 温める表の行の root にも、分かれる task が来る前から待ちの子を起こすか。偽 = 温める表の行は root を組むだけで、待ちの子は分かれる
  ;; task か service の分けが要る root にだけ起こす。task の来ない機体では温める表の待ちの子は分かれ元にならず、組みと同じ cgroup の層に
  ;; 1 つ約 550 MB 残り(行の期限 1 時間の間)、次の版の先の組みを no-memory-room で断らせた(2026-11-05 の node-g: 層の上限 1.5 GiB に
  ;; 誰も使わない待ちの子 2 つで working set 1.07〜1.34 GB・18 時間に task 0 本)。機体の配備が環境変数 DOEFF_WORKER_WARM_TABLE_CHILDREN で切る。
  (setv #^ bool warm-table-children True)
  ;; 待ちの子 1 本の大きさの見積もり(byte — その root の待ちの子の準備完了の時の RSS をまだ測っていない時に、jobs の層の空きと比べる値)。
  ;; 2026-11-06 の node-d〜f の見張りの log で準備完了の後の待ちの子は 519〜526 MiB(node-h の測りで約 500 MB)なので、少し上の 560 MiB。
  (setv #^ int warm-child-size-bytes (* 560 1024 1024))
  ;; 常駐の job が機体の memory の見張りに続けて止められた時に、起こし直しを止めて失敗(phase memory-killed)として報告する回数(正の整数)。
  ;; 起動のたびに同じ memory の山を作る job は、起こし直しても同じ所で止められ、要求を 1 件も回さずに起き直し続けた(2026-10-19 の本番の
  ;; worker で 1 つの job が起動から約 1 分で止められ、3 時間 13 分に 125 回・43 分に 37 回。失敗の数は約 1 分の走りで 1 に戻り、表に
  ;; 出なかった)。既定 5 = 起こし直しを止めた job が報告する失敗の数(見張りに止められた終わりは失敗に数える — failures)が、上に載る
  ;; 系の運転の見張りが「落ち続け」と数える閾(Service の status.failures が 5 以上)に届く数。3 では状態が memory-killed になっても失敗の数
  ;; 3 のままで、運転の画面に出なかった。backoff(2・4・8・16 秒)と約 1 分の走りで、起動から約 6 分で止める。
  (setv #^ int memory-kill-limit 5)
  ;; 見張りに止められる前にこれ以上動いた job は、止められた数を 1 から数え直す(仕事を回せた job)。stable-run-ms は起動から約 1 分で
  ;; 止められる job を「長く動いた」と数えてしまうので、別に長く持つ。見張りに止められた終わりの backoff と失敗の数もこの境で数え直す。
  (setv #^ int memory-kill-reset-ms 600000)
  ;; 機体の memory の逼迫で task(once)の起動を見送る上限(ms)。越えた task はこの worker では起こさず、一時の準備の失敗(env-failed・
  ;; 種類 memory-tight・retryable)として報告する — coordinator はこの worker を避けて別の worker へ置き直し、置き直しの回数が尽きたら
  ;; 理由つきで終える。上限が無いと、逼迫の続く worker に置かれた task は起こされずに何時間も残った(2026-11-08 の node-a: 日次の全体検証が
  ;; 動く間、見回りの task が 2 回続けて 15 分を越えて起こされなかった。10-24 にも同じ事例)。既定 10 分 = 見回りが
  ;; 「終わらない」と数える 15 分より前に別の worker へ回る長さ。
  (setv #^ int memory-tight-hold-limit-ms 600000)
  ;; 同じ名の前の世代がまだ走っている間に起きた世代か(起動の script の --overlaps-elder)。真の間は、起動から最初の掃除(SweepEnvs)が
  ;; 消しの task を起こすまで進む(EnvDisk.swept)まで前の世代から job を奪わず(StartJob と elder-runs の報告を待つ)、掃除で落ちても前の世代の job を
  ;; 止めない。
  (setv #^ bool overlaps-elder False)

  (defn #^ None __post-init__ [self]
    ;; 焼く道具の並べる数が正の整数である事を、方策を作る時に確かめるため(0 以下は道具が受けない — 準備が使い方の誤りで落ち続ける)。
    (when (< self.compile-jobs-while-replacing 1)
      (raise (ValueError (.format "compile-jobs-while-replacing は 1 以上: {}" self.compile-jobs-while-replacing))))
    ;; 退いた process の上限が正の整数である事(0 以下では今の process を退かせられず、入れ替えが進まない)。
    (when (< self.retired-limit 1)
      (raise (ValueError (.format "retired-limit は 1 以上: {}" self.retired-limit))))
    ;; 起動の断りの上限が正の整数である事(0 以下では待ちの子を 1 度も起こさずに task を終えてしまう)。
    (when (< self.warm-refusal-limit 1)
      (raise (ValueError (.format "warm-refusal-limit は 1 以上: {}" self.warm-refusal-limit))))
    ;; service のために待ちの子を起こす本数の下限が正の整数である事(0 以下では service の無い root にも待ちの子を起こす)。
    ;; 待ちの子の大きさの見積もりが正である事(0 以下では空きの無い層にも待ちの子を起こす)。
    (when (< self.warm-child-size-bytes 1)
      (raise (ValueError (.format "warm-child-size-bytes は 1 以上: {}" self.warm-child-size-bytes))))
    (when (< self.warm-services-min 1)
      (raise (ValueError (.format "warm-services-min は 1 以上: {}" self.warm-services-min))))
    ;; 見張りに止められた回数の上限が正の整数である事(0 以下では 1 度も起こさずに失敗にしてしまう)。
    (when (< self.memory-kill-limit 1)
      (raise (ValueError (.format "memory-kill-limit は 1 以上: {}" self.memory-kill-limit))))
    (when (< self.memory-kill-reset-ms 0)
      (raise (ValueError (.format "memory-kill-reset-ms は 0 以上: {}" self.memory-kill-reset-ms))))
    ;; 逼迫での見送りの上限が 0 以上である事(負では見送りの初めの拍に失敗にする)。
    (when (< self.memory-tight-hold-limit-ms 0)
      (raise (ValueError (.format "memory-tight-hold-limit-ms は 0 以上: {}" self.memory-tight-hold-limit-ms))))))


(defclass [(dataclass :frozen True)] JobStatus []
  (#^ str name)
  (#^ JobPhase phase)
  (#^ (| str None) desired-revision)
  (#^ (| str None) running-revision)
  (#^ (| int None) pid)
  (#^ int attempts)
  (setv #^ str detail "")
  ;; 落ちた事実(#3477): 続けて exit code が 0 でなく終わった回数(今の process が stable-run-ms 以上動いていれば 0)と、
  ;; 最後の終わりの code と時刻。coordinator は Service の status に欄で載せる(文の detail から読まない)。coordinator の見せる
  ;; last-exit-at-ms は最後に終わったと知れた刻 — 機体が死んで worker の世代が入れ替わった時は、新しい世代の起動の刻を上限として数える
  ;; (実の終わりはそれ以前・この記憶は世代とともに消えるので、worker は前の世代の終わりを報告しない・#3672)。世代が重なる時(退いた
  ;; 世代の process がまだ走る)は、退いた世代が報告したこの欄も大きい方の候補に入る。coordinator を作り直しても戻らない。注記: Service が
  ;; 別の worker へ置き直されると前の担い手の刻は出ない・沈黙が 7 日続いた worker を忘れるとその刻も消える・刻はこの worker の node の時計。
  (setv #^ int failures 0)
  (setv #^ (| int None) last-exit-code None)
  (setv #^ (| int None) last-exit-at-ms None)
  ;; 動いている process の世代(process が無ければ None): 起こした時に振った名・起こした spec の指紋・割り当ての世代。
  (setv #^ (| str None) instance None)
  (setv #^ (| str None) spec-hash None)
  (setv #^ (| int None) placement None)
  ;; 入れ替えで退いた process の行だけ: 元の job の名(coordinator は、その job がまだどこかで動いていると数える)。
  (setv #^ (| str None) retired-from None)
  ;; ENV-FAILED の行だけ: 準備の失敗の kind と一時か(coordinator が置き直すか・答えの型を決める)。
  (setv #^ (| EnvFailure None) failure None)
  ;; 宣言の spec の入口の検めが通っていない間(走っている・待っている・失敗した)だけ: その姿(入れ替えの途中で旧が動いている行も含む)。
  (setv #^ (| ProbeStatus None) probe None)
  ;; 終わった task の行だけ: 見張りが要りの越えで止めた終わりなら、止めた時の使い(MiB — JobRecord.last-over-need-mib)。coordinator は
  ;; 文の detail を読まず、この欄で要りの越えの止めを知る(走らせ直しを名乗る task を次の試行へ戻す)。
  (setv #^ (| int None) over-need-stop-mib None))


;; --- 宣言の読み取り -------------------------------------------------------------

(defrecord HeartbeatSent
  "coordinator への口が heartbeat を送った事実(宣言の読み ReadDesired の送りも、拍の外の背景の task の送りも):
   at = 送った刻(epoch ms の壁の時計 — 送りを始めた時刻・遅れの行に書く刻)・mono-ms = 送りを始めた単調な時計の読み(ms — 間の長さの
   計り用。壁の時計は戻りうるので、間は mono-ms の差で計る・#3825)・worker = 名乗った worker の名・lease-ms = 送った時に知っていた
   生存の窓(heartbeat の返事の timing の lease_ms — まだ返事が無ければ ClusterTiming の既定)。拍の Program が前の送りとの間を測り、
   窓に迫った間を名指す(#3850 — 隣り合う拍がどれも短いのに heartbeat の間が lease を越えた 2026-10-07 13:18 JST の worker-2)。"
  {:tags {:context "worker" :role "type"}}
  (#^ int at)
  (#^ int mono-ms)
  (#^ str worker)
  (#^ int lease-ms))


(defclass [(dataclass :frozen True)] DesiredJobs []
  (#^ (get tuple #(JobSpec ...)) jobs)
  ;; 温める env の列(WarmEnv — coordinator の温める表のうち、この worker の label に合う行)。宣言の file で動く worker は空。
  (setv #^ (get tuple #(WarmEnv ...)) warm #())
  ;; coordinator との途絶で宣言を絞った(#3713 — 絞りで外れた job を止める訳 CutOff)。None = 返事の宣言そのまま。
  (setv #^ (| CutOff None) cut-off None)
  ;; 宣言の変化の呼び鈴(#2692): この読みの後に宣言が変わった(名指しの待ちが「変わった」と答えた)時に満ちる Future。周の間の待ちは
  ;; これで起きる(#3871 の単位 4)。None = 変化を知らせる口が無い(待ちの口の無い coordinator — 周の間の待ちは heartbeat の期限で起きる)。
  ;; 値の比べには入れない(同じ宣言は呼び鈴が違っても同じ)。
  (setv #^ (| (get Future bool) None) changed (field :default None :compare False))
  ;; 前の読みの後からこの読みまでに送った heartbeat の事実(HeartbeatSent)の列 — 送った順。この読みの送りと、拍の外の背景の task の
  ;; 送り。空 = 送らなかった(前の返事の desired を使い続けた・途絶で送らずに絞った)。値の比べには入れない
  ;; (同じ宣言は送りの刻が違っても同じ)。
  (setv #^ (get tuple #(HeartbeatSent ...)) sends (field :default #() :compare False))
  ;; 返事がこの世代を退いた世代と名指した(返事の superseded — 同じ名の新しい世代が名乗った後)。Pod の job の
  ;; label の答え手(worker/protocol/pod_labels)は、退いた世代では label に触らない。途絶で絞った宣言は偽。値の比べには入れない。
  (setv #^ bool superseded (field :default False :compare False)))


(defclass [(dataclass :frozen True)] DesiredUnreadable []
  "宣言が読めない。空の宣言と取り違えて全 job を止めてはいけない。sends = 前の読みの後からこの読みまでに送った heartbeat(DesiredJobs.sends
   と同じ — 送ったが返事が読めなかった送りも数える)。"
  (#^ str reason)
  (setv #^ (get tuple #(HeartbeatSent ...)) sends (field :default #() :compare False)))


;; --- effect ----------------------------------------------------------------------

(defclass [(dataclass :frozen True)] ReadDesired [EffectBase]
  "結果は DesiredJobs | DesiredUnreadable。env-report = heartbeat に載せる root の姿(拍の Program が EnvReport で問うて渡す — None = 実行環境の
   root を名乗らない。#2427)・stopping = この worker が止まり始めた(拍の Program が核の StopRequested で読んで渡す — heartbeat で名乗り、
   coordinator はこの世代へ新しく置かない。止まり始めの拍は送る間隔を待たずに送る — #2819)。"
  (setv #^ (| (get dict #(str object)) None) env-report None)
  (setv #^ bool stopping False))


(defclass [(dataclass :frozen True)] ObserveWorld [EffectBase]
  "結果は WorldView。終了した process も Reap されるまで観測に残る。")


(defclass [(dataclass :frozen True)] PublishStatus [EffectBase]
  "状態の報告。cycle-complete = この拍で宣言の読み・観測・拍の action(掃除を含む)を 1 周回し切ったか(coordinator への口は
   受け渡しの待ちが解けてこの印が真になった時に世代の committed の印を書く)。"
  (#^ (get tuple #(JobStatus ...)) statuses)
  (setv #^ str note "")
  (setv #^ bool cycle-complete False))


(defrecord BootMarks
  "worker の起動の刻(epoch ミリ秒・None = 取れない — #3676。最初の heartbeat の答えの後に 1 行で出し、起動の遅さがどこに在るかを割る):
   pod-ms = Pod の起動(PID 1 の process の始まり — /proc/1/stat。Pod の中で boot.sh が PID 1 なら boot.sh の起こされた刻)・
   script-ms = boot.sh の始まり(boot.sh が最初に置く環境変数 — 起動の script の引き継ぎの exec をまたいで同じ値)・
   exec-ms = worker の exec(boot.sh が worker を exec する直前に置く環境変数 — boot.sh を通らない起動は None)・
   process-ms = OS の process の始まり(/proc/self/stat。exec では変わらないので、boot.sh から exec した worker では boot.sh の process の
   始まりの刻 — 順の断言には入れない)・imported-ms = worker の入口の module の import の終わり(入口 main の頭)。"
  (setv #^ (| int None) pod-ms None)
  (setv #^ (| int None) script-ms None)
  (setv #^ (| int None) exec-ms None)
  (setv #^ (| int None) process-ms None)
  (setv #^ (| int None) imported-ms None))


(defclass [(dataclass :frozen True)] ProcessStartedMs [EffectBase]
  "process pid(\"self\" か \"1\")の始まりの刻(epoch ミリ秒 — #3676)。答え = int か None(/proc を読めない機体)。"
  (#^ str pid))


(defrecord HostCounters
  "/proc の無い機体(macOS)の OS の口で読んだ CPU の刻みと memory の 1 回分(問い ReadHostCounters の答え — 測りの判断
   worker/core/load_rules の host-load-of が名乗る測りにする): cpus = 今 online の CPU の数・busy-ticks = 起動からの CPU の刻みの和の
   うち idle でない物・total-ticks = 起動からの CPU の刻みの和・nice-ticks = busy-ticks の内の nice > 0 の process の刻み・
   memory-total-bytes = 機体の memory の総量・memory-available-bytes = 追い出さずに使える量(使っていない頁と、捨てて取り返せる
   file の頁の和 — Linux の MemAvailable に当たる)。"
  {:check [(> cpus 0) (>= total-ticks busy-ticks nice-ticks 0) (>= memory-total-bytes memory-available-bytes 0)]}
  (#^ int cpus)
  (#^ int busy-ticks)
  (#^ int total-ticks)
  (#^ int nice-ticks)
  (#^ int memory-total-bytes)
  (#^ int memory-available-bytes))


(defclass [(dataclass :frozen True)] ReadHostCounters [EffectBase]
  "機体の CPU の刻みと memory を、/proc でなく OS の口で読む(/proc の無い機体 — macOS の worker の測り)。答え = HostCounters か
   str(読めない訳 — その機体の OS の口が無い・呼びが断った)。")


;; --- action(判断の結果。そのまま effect として実行する) -------------------------

(defclass [(dataclass :frozen True)] PrepareCode [EffectBase]
  "revision のコードを展開し始める。完了は ObserveWorld の CodeView で観測する。compile-jobs = bytecode を焼く道具の並べる数(--jobs —
   準備の区画(無ければ task の区画)の CPU の宣言から判断が決める・policy の compartment-jobs。recreate の job の旧い process が動いている間の準備は
   WorkerPolicy.compile-jobs-while-replacing との小さい方。None = 区画を持たない worker — 道具の既定 = cgroup の CPU の上限・天井 BAKE-JOBS-CEILING)。"
  (#^ str revision)
  (#^ (| int None) compile-jobs))


(defclass [(dataclass :frozen True)] PrepareEnv [EffectBase]
  "実行環境(runtime env)の root を準備し始める(key = \"env-<キー>\"・runtime-env = 宣言の JSON の文字列・compile-jobs = bytecode を焼く
   道具の並べる数 — PrepareCode と同じ)。完了は ObserveWorld の CodeView(鍵 = key・READY の path = root)で観測する。worker のループは待たない。"
  (#^ str key)
  (#^ str runtime-env)
  (#^ (| int None) compile-jobs)
  ;; 先読み(温める表から)の準備か。先読みは job の準備より後に起こし、同時の準備の枠の 1 つを job に残し、期限は停滞だけ。
  (setv #^ bool warm False)
  ;; 常駐の job(service)の root の準備か。真なら宿は準備の process を service の兄弟の cgroup に置く(準備の層が在る機体は層のまま)
  ;; — service の版の切り替えの道を task の層の CPU の枠に置かない。
  (setv #^ bool service False))


(defclass [(dataclass :frozen True)] SweepEnvs [EffectBase]
  "実行環境の root の掃除の係へ固定の集合(root のキー env-<キー> — 走っている job・宣言の job・準備中・温める表)を渡し、roots の
   合計が上限を越えていれば掃除させる(消す root の選びは env_upkeep.sweep-choice・#3732)。root の置き場を上限の内に保つため。"
  (#^ (get frozenset str) pinned))


(defclass [(dataclass :frozen True)] WithdrawEnvs [EffectBase]
  "宣言がもう求めない root の準備(待ちと準備中)を取り下げる: wanted = 今要る root のキー(env-<キー> — 宣言の job・走っている job・
   温める表)。待ちは捨て、準備中は process group ごと止めて枠を空け、今の宣言の準備を起こす。取り下げた準備は再び頼まれるまで
   起こさない。同時の準備の枠を古い版の準備が埋め、今の宣言の準備が待ち続けた(2026-11-27 の zeus-native — 版の入れ替えが止まった)。"
  (#^ (get frozenset str) wanted))


(defclass [(dataclass :frozen True)] StartJob [EffectBase]
  "job の子を起こす。答え = JobStarted か JobNotStarted(起こせなかった — 例外にしない)。"
  (#^ JobSpec spec)
  (#^ int attempt)
  (#^ str code-path)
  ;; 待ちの子から分けて起こす task だけ: 分かれ元の待ちの子の root のキー(その task 自身の env のキー — 条 WC1)。None = 入れ物 shim で
  ;; 起こす(service・実行環境を持たない job)。どちらの道かは判断の層が決め、宿は欄のとおりに起こす(黙って別の道へ倒れない)。
  (setv #^ (| str None) warm-key None)
  ;; 分かれ元の待ちの子が、頼みの cgroup(cgroupProcs)を受ける版か(印の serviceForks — 待ちの子は root の版で走り、印の無い版は知らない欄を
  ;; 断る)。task だけが持つ印で、真の時だけ、宿は分けた task を job の名の子へ移す(worker/core/job_cgroup の「job ごとの子」— service は
  ;; services の層へ移す欄で足りる)。
  (setv #^ bool warm-places False)
  ;; 分かれ元の待ちの子が、頼みの持ち主の socket(ownerSocket — ADR-DOE-CLUSTER-007 R1)を受ける版か(印の ownerForks)。常駐の job だけが
  ;; 持つ印で、真の時だけ、宿は分けた job に持ち主の socket を持たせて記録を書く(次の世代が引き取る)。
  (setv #^ bool warm-owners False))


(defclass [(dataclass :frozen True)] SignalJob [EffectBase]
  "process group 全体へ signal を送る。受理は終了の確認ではない。reason = 止める訳(KILL も TERM と同じ訳 — #3713)。"
  (#^ str name)
  (#^ int pid)
  (#^ StopStage stage)
  (#^ StopReason reason))


(defclass [(dataclass :frozen True)] ReapJob [EffectBase]
  "process を観測の表から外す(終わりを観測していない process — exit-code が None — は止めて回収する)。memory-killed-spec = 機体の memory の見張りがこの process の木の単位を止めていれば、その
   process の spec の指紋(spec-hash — 記憶の数え record-after が読む)・止めていなければ None。stop-reason = 機体の memory の訳でこの process
   が止められた訳(見張りの止めか jobs の層の kernel の OOM kill — policy の stop-reason-of・None = memory の訳ではない)。over-need-mib = 見張りが
   要りの越えでこの process の木を止めていれば、止めた時の使い(MiB — MemoryStops.over-needs)・ほかは None。"
  (#^ str name)
  (#^ int pid)
  (#^ Outcome outcome)
  (#^ (| int None) exit-code)
  (setv #^ (| str None) memory-killed-spec None)
  (setv #^ (| str None) stop-reason None)
  (setv #^ (| int None) over-need-mib None))


(defclass [(dataclass :frozen True)] RetireJob [EffectBase]
  "動いている process を止めずに job の名から外す(名を new-name へ移す)。入れ替え(handoff)で新しい process を同じ名で並べて
   起こすため。退いた process は new-name の job として観測に残り、止めるのは方針の判断(新が Ready になった後)。名から外すと同時に
   その process へ退く知らせ(Retired — retirement_model の AwaitRetirement の答え)を送り、観測の notice に残す(#3672)。"
  (#^ str name)
  (#^ int pid)
  (#^ str new-name))


(defclass [(dataclass :frozen True)] NoticeJob [EffectBase]
  "退いた process(name = 退いた後の名)へ退きの知らせ notice を送り、観測の notice に残す(#3672): HandoffAbandoned = 退きを取り消した
   (入れ替えの諦めで旧が動き続ける)・Retired = もう一度退く(宣言が変わって諦めが解けた)。最初の退く知らせは RetireJob が送る。
   送れなくても(process が終わっていた)失敗にしない — 止めと落ちは別の観測が運ぶ。"
  (#^ str name)
  (#^ int pid)
  (#^ "Retired | HandoffAbandoned" notice))


(defclass [(dataclass :frozen True)] ProbeEntry [EffectBase]
  "spec の入口(factory と env)を、code-path の木と worker の実行環境で読み込めるかを試し始める(import と属性の在否だけ・呼ばない)。
   結果は ObserveWorld の ProbeView(鍵 = spec-hash)で観測する。"
  (#^ JobSpec spec)
  (#^ str code-path))


(defclass [(dataclass :frozen True)] EnvReport [EffectBase]
  "heartbeat で名乗る root の姿(準備済み・準備中・失敗のキーと disk の条件 — 形は worker/protocol/heartbeat の env-report)。
   拍の Program(worker/core/program の worker-tick)が毎拍 ReadDesired の前に問い、答えを ReadDesired の欄で coordinator への口へ渡す
   (#2467・#2427)。root を扱わない宿は None で答える。")


(defclass [(dataclass :frozen True)] ForgetProbes [EffectBase]
  "入口の検めの持ち主へ今の宣言の spec の指紋(spec-hash)の集合を渡し、集合に無い spec の検めの記録(答え・回数・前の回の失敗の
   理由・時間切れの印・待ち)を落とさせる(2026-09-27)。走っている検めの process は止めない(終わった後の答えを次の拍で落とす)。
   宣言から消えた spec の記録が worker の寿命の間ずっと増え続けないため。"
  (#^ (get frozenset str) keep))

(defclass [(dataclass :frozen True)] ReleaseLeases [EffectBase]
  "終了を確かめた process(job の名 job・世代の名 instance)が持っていた名前付きの lease を返す。process はもう書けないので、期限(TTL)を
   待たずに次の担い手が取れるようにする。答え手は待たずに答え、返しは拍の外の task が行う(拍は返しの往復を待たない —
   worker/protocol/lease_release)。届かなければ何もしない(期限で切れる)。job は子が名乗った名(起こした spec の名 — 退いた
   process も元の名)で、担い手の名は子の名乗りと同じ定義 lease_rules.lease-holder で作る。"
  (#^ str job)
  (#^ str instance))

(defclass [(dataclass :frozen True)] StartWarmChild [EffectBase]
  "root の待ちの子を起こし始める(#3646): key = root のキー・launch = 起こし方(root・uv の --project・起動で読む module)。終わった前の
   待ちの子が観測に残っていれば置き換える。準備完了は ObserveWorld の WarmChildView の印で観測する。"
  (#^ str key)
  (#^ WarmLaunch launch))


(defclass [(dataclass :frozen True)] StopWarmChild [EffectBase]
  "走っている待ちの子の process group へ stage の signal を送る(reason = 止めた訳 — 観測の detail に残る)。待ちの子から分かれた task には
   何も送らない(task は分かれた時に自分の session と process group を持つ — 条 WC2)。refused = 分けるのを断った待ちの子を止める
   (観測の fork-refused に残り、終わった後は断りに数える)。"
  (#^ str key)
  (#^ StopStage stage)
  (#^ str reason)
  (setv #^ bool refused False))


(defclass [(dataclass :frozen True)] ForgetWarmChild [EffectBase]
  "終わりを観測した待ちの子を観測の表から外す(もう要らない root の待ちの子 — 要る root は StartWarmChild が置き換える)。"
  (#^ str key))

(setv Action (| PrepareCode PrepareEnv SweepEnvs WithdrawEnvs StartJob SignalJob ReapJob RetireJob NoticeJob ReleaseLeases ProbeEntry ForgetProbes
                StartWarmChild StopWarmChild ForgetWarmChild))


;; 最後に読めた宣言(#3731)。起き直した worker は最初の宣言を読むまで NotYetRead — 読んだ空の宣言(DeclarationRead の空の列)と
;; 型で分ける。最初の DesiredJobs で DeclarationRead へ移り、途絶で絞った宣言(cut-off)も読んだ側のまま、DesiredUnreadable の拍は
;; 前の値のまま。掃除の判断(policy.sweep-actions)は NotYetRead の間 root を消さない(固定の集合が宣言の root を含まないため)。
(defrecord NotYetRead
  "worker が起きてから宣言をまだ一度も読めていない(最初の heartbeat の答えを読む前・DesiredUnreadable が続く間)。")

(defrecord DeclarationRead
  "最後に読めた宣言: jobs = JobSpec の列・warm = 温める env の列(WarmEnv)。宣言が読めない拍もこれを使い続ける。"
  (#^ (get tuple #(JobSpec ...)) jobs)
  (#^ (get tuple #(WarmEnv ...)) warm))


(defrecord TickMarks
  "拍 1 つで読んだ単調な時計の読み(ms — #3715・#3825): began = 拍の頭・env-reported = EnvReport の後・desired-read = ReadDesired の後・
   observed = 最初の ObserveWorld の後・ended = PublishStatus の後(拍の終わり)。壁の時計は戻りうるので区間の長さは単調な時計で計る。
   起点は handler の定めで、刻を他と並べない(差だけが意味を持つ)。"
  {:tags {:context "worker" :role "type"}}
  (#^ int began)
  (#^ int env-reported)
  (#^ int desired-read)
  (#^ int observed)
  (#^ int ended))


(defclass [(dataclass :frozen True)] WorkerState []
  (setv #^ (| NotYetRead DeclarationRead) declaration (field :default-factory NotYetRead))
  (setv #^ (get dict #(str JobRecord)) records (field :default-factory (fn [] {})))
  ;; heartbeat の間の計り(#3850): last-marks = 前の拍で読んだ単調な時計の読み(None = まだ拍が無い)・last-sent-mono-ms = 最後に
  ;; heartbeat を送った単調な時計の読み(HeartbeatSent.mono-ms — None = まだ送っていない)。値の比べには入れない(同じ宣言と記憶は
  ;; 時刻が違っても同じ)。
  (setv #^ (| TickMarks None) last-marks (field :default None :compare False))
  (setv #^ (| int None) last-sent-mono-ms (field :default None :compare False)))


;; --- 拍と拍の間の待ち(#2781)-----------------------------------------------------

(defrecord WakeSet
  "周の間の待ちを起こす物の組(#3871 の単位 4): due = 次の期限(DueAt・今すぐ DueNow・無し DueNever)・bells = 満ちたら起こす Future の列
   (掃除の task の終わりなど)・exits = 終わったら起こす子 process の待ちの効果の列(AwaitProcessExit・AwaitWarmChildExit の値)。"
  {:tags {:context "worker" :role "type"}}
  (#^ (| DueAt DueNow DueNever) due)
  (#^ (get tuple #((get Future object) ...)) bells)
  (#^ (get tuple #((| AwaitProcessExit AwaitWarmChildExit) ...)) exits))


(defclass [(dataclass :frozen True)] WorkerWakes [EffectBase]
  "結果は WakeSet。周の後に、周の間の待ちを起こす物を集めるため。状態を持つ handler(送り手の口・実行環境・process の host)が、外側の
   答え(この effect を外へ出し直した物)に自分の期限・呼び鈴・待つ子を足して返す。一番外の答え手(worker/protocol/worker_wakes の
   no-wakes)は空の組を返す — handler を並べ忘れると、その層の起きる物が組から消える。
   began = 終わった tick の頭の時刻(epoch ms)。tick の中の判断(heartbeat を送るか・fence・準備の停止など)は、どれもこの時刻以後に
   読んだ時刻で判定する。だから handler は期限をこの時刻を基準に組み立てる(worker/core/worker_due の now に渡す)— この時刻以前の
   期限はどの判断も見た後なので捨ててよく、この時刻より後の期限は、tick の終わりに既に過ぎていても残す(過ぎた期限で起きる次の tick が
   判定する)。tick の終わりに読み直した時刻を基準にすると、tick の後半が長い時に、まだどの判断も見ていない期限を捨てる(#4332 —
   heartbeat を送った tick の後半が送信間隔 2.5 秒を越えると、次の heartbeat の期限を捨てて fence の期限まで眠った)。
   began-mono-ms = 同じ tick の頭の、単調な時計の読み(ms)。began は tick の判断の時の壁の時計の枠の刻なので、その後に壁の時計が
   動いた時に handler が今の壁の時計の枠へ写し直せるよう、単調な読みを一緒に渡す(写し方 = 今の壁の時計 − heartbeat_rules.silent-ms —
   壁の時計だけの刻と比べる handler は began をそのまま使う)。"
  (#^ int began)
  (#^ int began-mono-ms))


(defclass WorkerUnsettled [Exception]  ; class にする理由: worker の調整ループを止める例外の型(検が pytest.raises で名指す — 欄も状態も足さない)
  "状態を変える周が上限を越えて続いた(今すぐもう 1 周が止まらない)。args = 続いた action の名を書いた文。")

(defclass [(dataclass :frozen True)] AwaitNextTick [EffectBase]
  "結果は None。調整ループが周の後に次の周まで待つため。答え手は worker/protocol/tick_pauses の tick-pauses(wakes の期限・changed と
   wakes の呼び鈴・待つ子の終わり・止めの合図の早い 1 つまで 1 本で待つ — #3871 の単位 4。本番の組も模擬の世界の宿も置く — 単位 5)。
   changed = 宣言の変化の呼び鈴・wakes = 周の後に集めた起きる物の組・stopping = 周の頭で止めを知っていたか(偽の周の後に止めが来て
   いれば、答え手は待たずに戻る — 周の頭の問いと待ちの間に来た合図を取りこぼさない)。
   began・began-mono-ms = 終わった周の頭の刻の対(WorkerWakes に渡した物と同じ — 壁の時計の epoch ms と、同じ刻の単調な時計の ms)。
   wakes の期限(DueAt)は壁の時計の枠の刻なので、答え手は「期限 − 今の壁の時計」で待たず、この対からの経過を沈黙と同じ計り
   (heartbeat_rules.silent-ms — 壁の時計と単調な時計の長い方)で数えて待ちの長さにする: 期限を組み立てた後・答え手が時計を読む前に
   壁の時計が戻っても、戻った分だけ待ちが延びない(延びると、途絶の柵の判断が戻った分だけ遅れる)。"
  (#^ WorkerPolicy policy)
  (#^ (| (get Future bool) None) changed)
  (#^ WakeSet wakes)
  (#^ int began)
  (#^ int began-mono-ms)
  (setv #^ bool stopping False))
