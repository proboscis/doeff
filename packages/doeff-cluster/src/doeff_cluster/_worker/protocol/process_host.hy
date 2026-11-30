;;; worker の job の子 process の言い換え(handlers.hy の ProcessHost を置き換えた・#2464)— StartJob・SignalJob・ReapJob・RetireJob・NoticeJob と
;;; 観測 ObserveProcesses を、汎用の子 process の効果(StartProcess・PollProcess・SignalProcess・StopProcess・WriteProcessInput・ReadEnvironment・
;;; ReadInterpreter)と file system の効果(MakeDirectory・RemoveTree・WriteText)へ言い換える。I/O を持たない — 本物は外側の
;;; subprocess-handler と os-file-handler、模擬は台本と memory の答え手。
;;;
;;; 子は shim の下で専用の process group に起こし(process-group)、標準入力の pipe をこの worker の答え手が握る(hold-stdin — worker が
;;; kill -9 で死ぬと pipe が閉じ、shim が job の group を止める)。終わりを回収する時に group の残りを止める(reap-group)。
;;; 同じ pipe は退きの知らせ(#3672)も運ぶ: RetireJob・NoticeJob が 1 行(retirement-line)を書き、shim が job の知らせの pipe へ中継する
;;; (job の中の答え手 = worker/entry/retirement_notices の pipe-retirement-notices)。
;;; 起こし方(命令の並び・cwd・子の環境変数)の判断は worker/core/launch の job-launch。
;;;
;;; process の世代の名(instance): <試行の番号>-<12 桁>。12 桁は worker の pid・起こした時刻・job の名・試行の番号の sha256 の頭
;;; (前の uuid4 の頭 12 桁と同じ形 — 乱数の効果を使わず、再起動した worker でも pid が違うので重ならない)。
;;;
;;; 実行環境の job の作業 dir(回収した job の物と、起こす前に残っていた前の job の物)は、拍の中では置き場(jobs-dir の下の
;;; SET-ASIDE-DIR)へ名を付け替えるだけにし、木の消し(RemoveTree)は拍の外の task が行う(作業 dir は 14 万
;;; file・3.4 GiB に育ち、回収の拍が消しの終わりを 40〜250 秒待って、ほかの job の起動・止め・状態の報告を道連れに止めた)。消しの task は
;;; 同時に 1 つで、置き場の中身を全部消す(前の process が残した物も拾う)。走っている間に退けた物は、task の終わりの後の拍が次の task に渡す。
(require doeff-hy.macros [defhandler defk <- val var])
(require doeff-hy.record [defrecord defenum defwire])
(val MODULE-TAGS {:context "worker" :role "protocol"})
(import dataclasses [dataclass replace])
(import enum [StrEnum])  ; defenum の展開が名指す
(import hashlib)
(import pathlib [Path])
(import posixpath)
(import doeff_core_effects [slog])
(import doeff_core_effects [FileFailed ListDirectory MakeDirectory PathKind PathStat ReadText RemoveTree RenamePath StatPath WriteText]
        doeff_core_effects._file_effects [file-done])
(import doeff_core_effects [Spawn CreatePromise CompletePromise FailPromise Promise])
(import doeff_core_effects [HttpRequest HttpResponse HttpFailed])
(import doeff_time [WaitWithin])
(import doeff_core_effects [EnvEntry ProcessOutcome ReadEnvironment ReadInterpreter RunProcess StartProcess PollProcess StopProcess SignalProcess ProcessSignal ProcessStarted ProcessNotStarted ProcessRunning ProcessExited ProcessNotChild ProcessSignalRefused WriteProcessInput ProcessInputWritten])
(import doeff_core_effects [ChildLifetime ReadProcTable TakeWarmChild WarmTaken])
(import doeff_hy._wire [Malformed parse-json dump-json])
(import doeff_cluster._worker.intent.worker_model [DesiredJobs DesiredUnreadable ReadDesired])
(import doeff_cluster._worker.core.job_owners [JobOwnerRecord RECORD-SUFFIX owners-dir-of owner-record-path owner-socket-dir-of owner-socket-of
                                               take-line adoptable-spec])
(import doeff_cluster._shared.core.job_rules [spec-hash])
(import doeff_cluster._worker.intent.worker_model [NoticeJob])
(import doeff_cluster._shared.core.clock [now-epoch-ms])
(import doeff_cluster._worker.intent.worker_model [CodeLayout ProcessView StartJob JobStarted JobNotStarted SignalJob ReapJob RetireJob StopStage
                                                 StopReason SpecChanged Undeclared HandoffAbandoned Retired CutOff WorkerStopping])
(import doeff_cluster._worker.protocol.observations [ObserveProcesses ObserveJobRoots ObserveEnvDisk])
(import doeff_cluster._worker.core.memory_rules [JobRoot])
(import doeff_cluster._shared.intent.job_model [JobSpec])
(import doeff_cluster._worker.core.job_cgroup [job-subgroup-name layer-subgroup-procs placed-argv share-procs shares-argv swept-groups sweep-argv])
(import doeff_cluster._worker.intent.worker_model [WakeSet WorkerWakes])
(import doeff_cluster._worker.core.worker_due [wakes-with])
(import doeff_cluster._shared.intent.due_model [DueAt DueNow DueNever])
(import doeff_core_effects [AwaitProcessExit])
(import doeff_core_effects [AwaitWarmChildExit])
(import doeff_cluster._worker.core.launch [JobLaunch child-entry-place job-launch orphan-seconds-of spec-program-file CHILD-ENV-ALLOWED CHILD-ENV-PREFIXES])
(import doeff_cluster._worker.core.shim_timing [ShimSpans shim-deadline-ms])
(import doeff_core_effects [ForkFromWarm PollWarmChild SignalWarmChild WriteWarmChildInput WarmRefused WarmRunning WarmExited WarmLost])
(import doeff_cluster._worker.core.warm_rules [WarmPlace warm-place])
(import doeff_cluster._worker.protocol.env_store [root-entry-place root-venv-path])
(import doeff_cluster._worker.core.task_record [TaskEnd TaskRecordTarget TaskUsage cpu-seconds-of peak-mib-of task-record-body
                                                task-record-refusal])
(import doeff_cluster._worker.core.worker_settings [merged-worker-settings parse-env-file resolve-task-record-target])
(import doeff_cluster._worker.intent.worker_model [Outcome])


(defrecord HostSettings
  "job の子 process の置き場と起こし方の設定(worker の組み立ての入口 main が作る): log-dir = 子の出力の file の dir(世代をまたいで分け合う)・
   generation = log-dir の中の名に入れる世代の印(worker/core/places の WorkerPlaces.generation — AL-D2j)・jobs-dir = 実行環境の
   job の作業 dir の親・program-dir = 詰めた Program の cache の dir・python = shim を起こす interpreter(hy を通さない素の python)
   ・hy-command = 木の job の hy・extra-env = 子へ渡す worker の文脈(名前・coordinator — 資格は渡さない)・layout = 業務の repo の木の形・
   program-env = 詰めた Program の file を子へ渡す環境変数の名(宿の契約 HOST-CONTRACT)・shim = shim の時間の内訳(worker の方針から
   shim_timing.shim-spans が導く — 子の shim の猶予と、回収の時に shim を待つ秒が同じ値を読む・#2940)。"
  (#^ str log-dir)
  (#^ str generation)
  (#^ str jobs-dir)
  (#^ str program-dir)
  (#^ str python)
  (#^ str hy-command)
  (#^ (get tuple #(EnvEntry ...)) extra-env)
  (#^ CodeLayout layout)
  (#^ str program-env)
  (#^ ShimSpans shim)
  ;; 待ちの子の置き場の根(#3646 — warm_rules.warm-dir-of・待ちの子を起こす宿 warm_host と同じ値)。task を分ける頼みの socket を root の
  ;; キーから導く(warm_rules.warm-place)。
  (#^ str warm-dir)
  ;; 退きの知らせの pipe の読み口の fd の番号を子へ渡す環境変数の名(宿の契約 HOST-CONTRACT の notice-env — #3672)。shim がこの名で
  ;; job へ渡し、worker が標準入力へ書いた行をその pipe へ中継する。
  (#^ str notice-env)
  ;; 常駐の job(JobSpec.once が偽)の shim を置く兄弟の cgroup の cgroup.procs(worker/core/job_cgroup の
  ;; service の類・入口 main が DOEFF_WORKER_SERVICE_CGROUP から 1 度だけ決める)。None = 置き分けない(子は外の job-cgroup-placer の置き場か、
  ;; worker と同じ cgroup)。
  (setv #^ (| str None) service-procs None)
  ;; task(JobSpec.once)を job の名の子へ置く jobs の層の cgroup.procs(worker/core/job_cgroup の「job ごとの子」・入口 main が
  ;; DOEFF_WORKER_JOB_CGROUP から 1 度だけ決める)。None = 置き分けない(task は外の job-cgroup-placer の置き場)。
  (setv #^ (| str None) job-procs None)
  ;; 常駐の job の CPU の取り分(worker/core/job_cgroup の「取り分」・入口 main が DOEFF_WORKER_SERVICE_SHARES から 1 度だけ決める):
  ;; service-layer = services の層の dir・service-shares = #(名 重み) の並び。None・空 = 分けない(service-procs が層そのもの)。分ける時の
  ;; service-procs は層の共有の子。
  (setv #^ (| str None) service-layer None)
  (setv #^ (get tuple #((get tuple #(str int)) ...)) service-shares #())
  ;; task の終わりの行の送り先(worker/core/task_record・入口 main が設定の file と container の env から決める初期値 / 既定値)。None = 送らない。
  (setv #^ (| TaskRecordTarget None) task-record None)
  ;; worker の設定の file(ConfigMap の volume mount で kubelet が入れ替える `名=値` の file — worker/core/worker_settings)。None = 読まない。
  (setv #^ (| str None) settings-file None)
  ;; task の終わりの行の送り先解決の土台になる container の env(#(名 値) の並び — 設定の file に無い key のフォールバック)。
  (setv #^ (get tuple #((get tuple #(str str)) ...)) task-record-env #())
  ;; task の終わりの行が名乗る解決済みの機体の名(resource の host.name と欄 node)。
  (setv #^ str task-record-node "")
  ;; 常駐の job の持ち主の記録と引き取り(ADR-DOE-CLUSTER-007 R1-R4): 真 = 常駐の job の shim に持ち主の socket を持たせて記録を書き、
  ;; 観測ごとに記録を読んで前の世代の job を引き取り、次の世代に引き取られた job を手放す。偽(既定 — 入口 main が旗 --no-job-adoption
  ;; の無い時に真を渡す)= 今までどおり世代ごとに起こす。
  (setv #^ bool adopt-jobs False))


(defrecord ForkedFrom
  "待ちの子から分けて起こした子の印(#3646): start-ticks = 分かれた子 A の /proc の起動の刻(pid の使い回しを見分ける)・exit-path = A が
   終了コードを書く file・holds-input = A の入力の pipe を握って頼んだ(service — 退きの知らせをそこへ書く・頼みの欄を受ける版の待ちの子から分けた task —
   worker の消失だけを EOF で知らせる)。
   観測・止め・回収は pid とこの印で問う(汎用の子 process の効果ではなく、待ちの子の効果)。"
  (#^ int start-ticks)
  (#^ str exit-path)
  (setv #^ bool holds-input False))


(defrecord StopAsked
  "起こした子へ送った止めの合図の記録(#3713): requested-ms = 最初の合図(SignalJob)を送った刻(epoch ms)・killed = KILL まで送ったか
   (= 猶予を使い切った)・reason = 止める訳(最初の合図の訳 — KILL も同じ訳)。止めの計時の行が、合図から終わりまでの秒・猶予の使い切り・
   訳を名乗るため。"
  (#^ int requested-ms)
  (#^ bool killed)
  (#^ StopReason reason))


(defrecord Started
  "StartJob で起こした子: view = 観測・fork = 待ちの子から分けた子の印(入れ物 shim で起こした子は None)・stop = 止めの合図の記録
   (None = まだ止めていない — #3713)・group = task を置いた job の名の子の cgroup の dir(回収の時に CPU 秒と memory の山を読む —
   worker/core/task_record。None = 子に置いていない)。"
  (#^ ProcessView view)
  (#^ (| ForkedFrom None) fork)
  (setv #^ (| StopAsked None) stop None)
  (setv #^ (| str None) group None)
  ;; 持ち主の記録(ADR-DOE-CLUSTER-007 R2 — worker/core/job_owners): 常駐の job を起こした・引き取った世代が書いた記録。回収の時に消し、
  ;; 次の世代が引き取った(記録の持ち主が替わった)時は合図なしに表から外す。None = 記録を持たない子。
  (setv #^ (| JobOwnerRecord None) owner None))


;; 止めの計時の行(#3713)の段: TERM / KILL = 止めの合図を送った刻・REAPED = 終わった子を回収した刻。
(defenum StopMoment TERM KILL REAPED)
;; 止めの計時の行の名(他の計時の行と同じく、名 + 欄の形 — 本文は持たない)。
(val STOP-TIMING-LOG "worker: job の止めの計時")
;; 止めの合図を OS が断った行(EPERM — 例: AppArmor が container の中の process どうしの signal を拒む機体)。子は走ったままで、
;; 止めの計時の行の killed は KILL を「送れた」時だけ真にする(断られた KILL を送った事にしない)。
(val STOP-REFUSED-LOG "worker: job の止めの合図を OS が断った")
;; 起こせなかった job の行の名(名 + 欄 job・via(shim か warm:<root のキー>)・detail の形)。
(val JOB-NOT-STARTED-LOG "worker: job を起こせなかった")
;; 退けた作業 dir の置き場の名(jobs-dir の下 — 名の付け替えが同じ file system の中の 1 手で済む。job の作業 dir の名は job-work-dir が
;; job の名から作り、. で始まらない)。
(val SET-ASIDE-DIR ".set-aside")
;; 置き場の消しの終わりの行の名(名 + 欄 removed = 消した物の数・failed = 消せなかった物の数・took-ms = task の起こしから終わりまでの ms)。
(val SET-ASIDE-CLEARED-LOG "worker: 退けた作業 dir の消しの終わり")
;; 作業 dir を置き場へ退けられず、拍の中で消した時の行の名(名 + 欄 path・detail)。
(val SET-ASIDE-FAILED-LOG "worker: 作業 dir を退けられず拍の中で消した")
;; 終わった job の子を消した時の行の名(worker/core/job_cgroup の掃き — 名 + 欄 group = 子の名・rbytes・wbytes = 子が居た間の全部の
;; device の読み書きの byte・devices = device ごとの <major:minor>=<読み>/<書き>)。機体の disk への書きを job の名で数える読みの元。
(val JOB-CGROUP-IO-LOG "worker: job の cgroup の読み書き")
;; 掃きを走らせられなかった行の名(名 + 欄 detail)。task はそのまま起こす(消し残しは次の掃きが拾う)。
(val JOB-CGROUP-SWEEP-FAILED-LOG "worker: job の cgroup の掃きが走らない")
;; task の終わりの行を送れなかった時の行の名(worker/core/task_record の取りこぼし — 名 + 欄 job・detail)。回収と task はそのまま進む。
(val TASK-RECORD-FAILED-LOG "worker: task の終わりの行を送れない")
;; 設定の file を読めない・形が崩れた時の行の名(worker/core/worker_settings — 名 + 欄 path・detail。値は出さない)。直前の正常値または env を維持。
(val SETTINGS-FILE-FAILED-LOG "worker: 設定の file を読めない")
;; task の終わりの行の 1 回の POST の秒の上限(送りは拍の外の task — 上限が縛るのは送りの task の残る長さだけ)。
(val TASK-RECORD-TIMEOUT-SECONDS 5.0)
;; 掃きの秒の上限(sh の rmdir と cat だけ — 越えたら諦めて次の掃きに回す)。
(val SWEEP-TIMEOUT-SECONDS 10.0)
;; services の層の取り分を整えた時の行の名(worker/core/job_cgroup の「取り分」— 欄 state = on〔cpu を掛けて重みを書いた〕・deferred〔層に
;; process が残り掛けを見送った〕・failed〔script が走らない・子を作れない〕)。
(val SERVICE-SHARES-LOG "worker: services の層の取り分")
;; 取り分を整える script の時間の上限(秒 — 子の dir の作りと数個の file の書きだけ)。
(val SHARES-TIMEOUT-SECONDS 10.0)
;; 旧世代が退いた後に次の job の起動が無くても有効化する。未有効の間だけ、5 秒後の観測で再試行する。
(val SHARES-RETRY-MS 5000)


(defk stop-reason-word [reason]
  {:pre [(: reason StopReason)] :post [(: % str)] :tags {:context "worker" :role "protocol"}}
  "止めの訳を計時の行の reason の語にするため(#3713 — 語の綴りはここ 1 か所)。"
  (match reason
    (SpecChanged) "spec-changed"
    (Undeclared) "undeclared"
    (HandoffAbandoned) "handoff-abandoned"
    (Retired) "retired"
    (CutOff) "cut-off"
    (WorkerStopping) "worker-stopping"))


;; 退きの知らせになる止めの訳(#3672 — retirement_model の AwaitRetirement の答えの値)。
(val RETIREMENT-NOTICES #((Retired) (HandoffAbandoned)))


(defk retirement-line [notice]
  {:pre [(: notice (| Retired HandoffAbandoned))] :post [(: % str)] :tags {:context "worker" :role "protocol"}}
  "退きの知らせを、worker が shim の標準入力へ書く 1 行にするため(#3672 — 語は止めの訳の語 stop-reason-word と同じ綴り・行の終わりは改行。
   shim は行をそのまま job の知らせの pipe へ中継し、job の中の答え手 pipe-retirement-notices が retirement-of-word で読む)。"
  (<- word str (stop-reason-word notice))
  (+ word "\n"))


(defk retirement-of-word [word]
  {:pre [(: word str)] :post [(: % (| Retired HandoffAbandoned))] :tags {:context "worker" :role "protocol"}}
  "知らせの pipe の 1 行の語(改行を除いた物)を退きの知らせに読むため(retirement-line の逆 — 綴りは stop-reason-word の 1 か所)。知らない
   語は名指しで断る(ValueError — 黙って既定の知らせに倒れない)。"
  (var found None)
  (for [notice RETIREMENT-NOTICES]
    (<- spelled str (stop-reason-word notice))
    (when (= spelled word)
      (:= found notice)))
  (when (is found None)
    (raise (ValueError (.format "退きの知らせの語ではない: {!r}" word))))
  found)


(defk silent-ms-of [reason]
  {:pre [(: reason StopReason)] :post [(: % (| int None))] :tags {:context "worker" :role "protocol"}}
  "途絶で止めた時だけ、最後に届いた coordinator の返事からの ms を計時の行に載せるため(他の訳は None)。"
  (match reason
    (CutOff) reason.silent-ms
    _ None))


(defk noted-stop [moment name pid asked now-ms]
  {:pre [(: moment StopMoment) (: name str) (: pid int) (: asked StopAsked) (: now-ms int)] :post [(: % None)]
   :tags {:context "worker" :role "protocol"}}
  "job の止めの 1 刻を計時の行 1 つにするため(#3713 — 止めの合図から子の終わりまでの秒・KILL まで行ったか・止めた訳を worker の log で読む):
   stage = 段・job = job の名・pid = 子の pid・wall-ms = この刻(epoch ms)・elapsed-ms = 最初の止めの合図からの ms・killed = KILL を送ったか・
   reason = 止めた訳の語・silent-ms = 途絶で止めた時の、最後に届いた coordinator の返事からの ms(他の訳は None)。"
  (<- word str (stop-reason-word asked.reason))
  (<- silent (| int None) (silent-ms-of asked.reason))
  (<- (slog STOP-TIMING-LOG :level "info" :stage moment.value :job name :pid pid :wall-ms now-ms :elapsed-ms (- now-ms asked.requested-ms)
            :killed asked.killed :reason word :silent-ms silent))
  None)


(defk tell-retirement [started notice]
  {:pre [(: started Started) (: notice (| Retired HandoffAbandoned))] :post [(: % Started)] :tags {:context "worker" :role "protocol"}}
  "退きの知らせ notice を子へ送り、観測の notice に残した子を返すため(#3672): shim の下の子は shim の標準入力の pipe へ 1 行
   (retirement-line)を書く — shim がその行を job の知らせの pipe へ中継する。待ちの子から分けた service は、握った入力の pipe へ同じ行を
   書く — 分けた子 A が同じ部品で中継する。分けた task(入れ替えの対象でない)は知らせの口を持たないので書かない。
   書けなかった(子が終わっていた)時も観測には残す — 終わりは ObserveProcesses が運ぶ。"
  (<- line str (retirement-line notice))
  (cond
    (is started.fork None) (<- (WriteProcessInput :pid started.view.pid :text line))
    started.fork.holds-input (<- (WriteWarmChildInput :pid started.view.pid :start-ticks started.fork.start-ticks :text line)))
  (replace started :view (replace started.view :notice notice)))


(defk job-work-dir [settings name]
  {:pre [(: settings HostSettings) (: name str)] :post [(: % str)] :tags {:context "worker" :role "protocol"}}
  "実行環境の job の子の cwd(job の名ごとの空の dir)を、起こす時と回収する時が同じ綴りで作るため。"
  (+ settings.jobs-dir "/" (.replace name "/" "_")))


(defrecord SetAsideClearing
  "走っている置き場の消しの task(頭の註): done = task が消した物の数を渡す約束・started-ms = task を起こした刻(epoch ms)。"
  (#^ Promise done)
  (#^ int started-ms))


(defrecord SetAside
  "退けた作業 dir の置き場の記録(頭の註): clearing = 走っている(か最後に起こした)消しの task(None = まだ起こしていない)・
   unhanded = その task を起こした後に退けた物が置き場に在るか(在れば task の終わりの後の拍が次の task を起こす)・count = この process で
   退けた数(置き場の中の名を重ねない番号)。"
  (setv #^ (| SetAsideClearing None) clearing None)
  (setv #^ bool unhanded False)
  (setv #^ int count 0))


(defk set-aside-place [settings]
  {:pre [(: settings HostSettings)] :post [(: % str)] :tags {:context "worker" :role "protocol"}}
  "退けた作業 dir の置き場の path を、退ける時と消す時が同じ綴りで作るため。"
  (+ settings.jobs-dir "/" SET-ASIDE-DIR))


(defk set-aside-work-dir [settings work serial]
  {:pre [(: settings HostSettings) (: work str) (: serial int)] :post [(: % bool)] :tags {:context "worker" :role "protocol"}}
  "作業 dir work を置き場へ退けるため(名の付け替え 1 回 — 木の消しは拍の外の task・頭の註)。serial = この process の中で退けた順の番号
   (同じ job の名を同じ ms に 2 度退けても名が重ならない)。答え = 置き場へ退けたか(作業 dir が無ければ False)。退けられなかった
   (付け替えの断り)時は、作業 dir を残さないよう拍の中で消し、その訳を 1 行出す(起こす job の cwd を空にする約束を守る)。"
  (<- seen (| PathStat FileFailed) (StatPath work :follow-symlinks False))
  (if (or (isinstance seen FileFailed) (= seen.kind PathKind.MISSING))
      False
      (do (<- place str (set-aside-place settings))
          (<- (file-done (MakeDirectory place)))
          (<- now int (now-epoch-ms))
          (<- moved (| None FileFailed) (RenamePath work (.format "{}/{}.{}.{}" place (posixpath.basename work) now serial)))
          (if (isinstance moved FileFailed)
              (do (<- (slog SET-ASIDE-FAILED-LOG :level "warning" :path work :detail moved.detail))
                  (<- (RemoveTree work))  ; 消せなかった断りは捨てる(前の形と同じ)
                  False)
              True))))


(defk clearing-set-aside [settings started-ms done]
  {:pre [(: settings HostSettings) (: started-ms int) (: done Promise)] :post [(: % None)] :tags {:context "worker" :role "protocol"}}
  "置き場の中身を全部消し(木の消しは本番の offloaded-tree-handler が thread で待つ)、消した物の数を done へ渡し、終わりの行を出すため
   (拍の外の task — 頭の註)。消せなかった物は数えて残す(次の task が消し直す)。失敗も done へ渡す(渡さないと消しが走り続けていると
   読まれ、次の task が起きない — 失敗は拍が答えを読んだ時に上がる)。"
  (try
    (<- place str (set-aside-place settings))
    (<- entries (| tuple FileFailed) (ListDirectory place))
    (var removed 0)
    (var failed 0)
    (when (not (isinstance entries FileFailed))
      (for [entry entries]
        (<- gone (| None FileFailed) (RemoveTree (posixpath.join place entry.name)))
        (if (isinstance gone FileFailed)
            (:= failed (+ failed 1))
            (:= removed (+ removed 1)))))
    (<- now int (now-epoch-ms))
    (<- (slog SET-ASIDE-CLEARED-LOG :level "info" :removed removed :failed failed :took-ms (- now started-ms)))
    (<- (CompletePromise done removed))
    (except [error Exception]
      (<- (FailPromise done error))))
  None)


(defk clearing-running [clearing]
  {:pre [(: clearing (| SetAsideClearing None))] :post [(: % bool)] :tags {:context "worker" :role "protocol"}}
  "置き場の消しの task が走っているかを、待たずに読むため(待つ秒 0 の WaitWithin — task が渡した失敗はここで上がる)。"
  (if (is clearing None)
      False
      (do (<- answer (WaitWithin clearing.done.future 0.0))
          (is answer None))))


(defk clearing-progressed [settings aside]
  {:pre [(: settings HostSettings) (: aside SetAside)] :post [(: % SetAside)] :tags {:context "worker" :role "protocol"}}
  "置き場の消しを進めるため: 走っている task に渡していない物(aside.unhanded)が在って task が走っていなければ、新しい task を起こす
   (拍は待たない — 頭の註)。答え = 次の記録。"
  (if (not aside.unhanded)
      aside
      (do (<- running bool (clearing-running aside.clearing))
          (if running
              aside
              (do (<- now int (now-epoch-ms))
                  (<- done Promise (CreatePromise))
                  (<- (Spawn (clearing-set-aside settings now done) :daemon True))
                  (replace aside :clearing (SetAsideClearing :done done :started-ms now) :unhanded False))))))


(defk work-dir-set-aside [settings work aside]
  {:pre [(: settings HostSettings) (: work str) (: aside SetAside)] :post [(: % SetAside)] :tags {:context "worker" :role "protocol"}}
  "作業 dir work を置き場へ退け、消しの task を進めるため(回収の時と、起こす前に前の job の作業 dir が残っていた時 — 頭の註)。
   答え = 次の記録(work が無ければ aside のまま)。"
  (<- moved bool (set-aside-work-dir settings work aside.count))
  (if moved
      (do (<- progressed SetAside (clearing-progressed settings (replace aside :count (+ aside.count 1) :unhanded True)))
          progressed)
      aside))


(defk job-log-stem [settings name attempt]
  {:pre [(: settings HostSettings) (: name str) (: attempt int)] :post [(: % str)] :tags {:context "worker" :role "protocol"}}
  "job の子の出力の file と、待ちの子から分けた子の exit の file の共通の頭(<log-dir>/<job の名>.<世代の印>.<試みの番号> — task の名前
   task/<id> の / は _)を、起こす時と読む時が同じ綴りで作るため。log-dir は世代をまたいで分け合い、試みの番号は worker の process ごとに
   1 から数えるので、世代の印が無いと 2 つの世代が同じ file に書き足す(AL-D2j)。"
  (.format "{}/{}.{}.{}" settings.log-dir (.replace name "/" "_") settings.generation attempt))


(defk process-instance [attempt worker-pid started-ms name]
  {:pre [(: attempt int) (: worker-pid int) (: started-ms int) (: name str)] :post [(: % str)] :tags {:context "worker" :role "protocol"}}
  "process の世代の名(頭の註)を、起こすたびに新しく・worker を起こし直しても重ならない形で振るため。"
  (val digest (.hexdigest (hashlib.sha256 (.encode (.format "{}:{}:{}:{}" worker-pid started-ms name attempt) "utf-8"))))
  (.format "{}-{}" attempt (cut digest 0 12)))


(defk shim-argv [settings spec argv [job-procs None]]
  {:pre [(: settings HostSettings) (: spec JobSpec) (: argv tuple) (: job-procs (| str None))] :post [(: % tuple)]
   :tags {:context "worker" :role "protocol"}}
  "shim の argv を、常駐の job(once が偽)なら service の兄弟の cgroup へ、task なら job の名の子(job-procs — job-subgroup の答え・
   None = 置き分けない)へ移ってから起こす形に包むため(worker/core/job_cgroup の service の類と「job ごとの子」)。置き分けない子は argv の
   まま。外の job-cgroup-placer は既に包んだ argv を包み直さないので、包んだ子は共有の子を経ずに直に移る(placed-argv)。"
  (<- service-procs (| str None) (service-procs-of settings spec))
  (val procs (if spec.once job-procs service-procs))
  (when (is procs None)
    (return argv))
  (<- placed tuple (placed-argv procs argv))
  placed)



(defk service-procs-of [settings spec]
  {:pre [(: settings HostSettings) (: spec JobSpec)] :post [(: % (| str None))] :tags {:context "worker" :role "protocol"}}
  "常駐の job を置く cgroup.procs を決めるため(worker/core/job_cgroup の「取り分」): job の取り分 spec.cpu-share を機体が名乗っていれば
   services の層の下のその名の子、それ以外は settings.service-procs(取り分を名乗る機体は層の共有の子・名乗らない機体は層そのもの)。"
  (<- procs (| str None) (share-procs settings.service-layer settings.service-shares spec.cpu-share settings.service-procs))
  procs)


(defk ready-shares [settings]
  {:pre [(: settings HostSettings)] :post [(: % bool)] :tags {:context "worker" :role "protocol"}}
  "常駐の job を起こす前に、services の層の取り分を整えるため(worker/core/job_cgroup の「取り分」— 子を作り、層に cpu を掛けて子へ重みを
   書く)。取り分を名乗らない機体は何もしない。層に前の世代の process が残って掛けられない時と、script が走らない時は行を書いて進む
   (job は共有の子か取り分の子で起きる — 重みが効かないだけで、置き場は作ってある)。有効化できたかを返し、見送った時は観測が再試行する。"
  (when (or (is settings.service-layer None) (not settings.service-shares))
    (return True))
  (<- argv tuple (shares-argv settings.service-layer settings.service-shares))
  (<- ran ProcessOutcome (RunProcess :argv argv :timeout SHARES-TIMEOUT-SECONDS))
  (val state (if (or (not ran.started) ran.timed-out (!= ran.exit-code 0)) "failed" (.strip ran.stdout)))
  (when (!= state "on")
    (<- (slog SERVICE-SHARES-LOG :level (if (= state "failed") "warning" "info") :state state :layer settings.service-layer
              :detail (or ran.start-error (.strip ran.stderr) (.format "exit {} timed-out {}" ran.exit-code ran.timed-out)))))
  (= state "on"))


(defk retry-shares [settings]
  {:pre [(: settings HostSettings)] :post [(: % bool)] :tags {:context "worker" :role "protocol"}}
  "未有効の取り分を観測の期限で再試行するため。親の直下が空になるまでは file を読むだけで、旧世代の process を止めたり移したりしない。"
  (<- procs (| str FileFailed) (ReadText (posixpath.join settings.service-layer "cgroup.procs")))
  (when (isinstance procs FileFailed)
    (<- (slog SERVICE-SHARES-LOG :level "warning" :state "failed" :layer settings.service-layer :detail procs.detail))
    (return False))
  (if (.strip procs) False (! (ready-shares settings))))


(defk job-subgroup [settings spec kept]
  {:pre [(: settings HostSettings) (: spec JobSpec) (: kept tuple)] :post [(: % (| str None))] :tags {:context "worker" :role "protocol"}}
  "task を置く job の名の子の cgroup.procs を用意するため(worker/core/job_cgroup の「job ごとの子」): 先に層を掃き(終わった job の子を
   io.stat を読んでから消し、消した子ごとに JOB-CGROUP-IO-LOG を 1 行書く・層の子へ io を掛け損ねていれば試し直す)、job の子を作る。
   kept = 消さない job の名(走っている job — 起こしたばかりの shim はまだ子へ移っていないので、空でも消さない)。常駐の job と、置き分け
   ない worker(job-procs が None)は None。掃きが走らなくても子を作る。子を作れなければ None(task は共有の子で起こす — 黙らずに行を書く)。"
  (when (or (not spec.once) (is settings.job-procs None))
    (return None))
  (var keep #())
  (for [name kept]
    (:= keep #(#* keep (! (job-subgroup-name name)))))
  (<- argv tuple (sweep-argv settings.job-procs keep))
  (<- swept ProcessOutcome (RunProcess :argv argv :timeout SWEEP-TIMEOUT-SECONDS))
  (if (or (not swept.started) swept.timed-out (!= swept.exit-code 0))
      (<- (slog JOB-CGROUP-SWEEP-FAILED-LOG :level "warning"
                :detail (or swept.start-error (.strip swept.stderr) (.format "exit {} timed-out {}" swept.exit-code swept.timed-out))))
      (do (<- groups tuple (swept-groups swept.stdout))
          (for [#(group totals) groups]
            (<- (slog JOB-CGROUP-IO-LOG :level "info" :group group
                      :rbytes (sum (gfor row totals (get row 1))) :wbytes (sum (gfor row totals (get row 2)))
                      :devices (.join "," (gfor row totals (.format "{}={}/{}" #* row))))))))
  (<- procs str (layer-subgroup-procs settings.job-procs (! (job-subgroup-name spec.name))))
  (<- made (| FileFailed None) (MakeDirectory (posixpath.dirname procs)))
  (when (isinstance made FileFailed)
    (<- (slog JOB-CGROUP-SWEEP-FAILED-LOG :level "warning" :detail (.format "{} を作れない: {}" made.path made.detail)))
    (return None))
  procs)


(defk task-group-usage [group]
  {:pre [(: group (| str None))] :post [(: % TaskUsage)] :tags {:context "worker" :role "protocol"}}
  "task を置いた job の名の子 group(None = 子に置いていない)の CPU 秒と memory の山を読むため(worker/core/task_record — 読めない値は
   None)。"
  (when (is group None)
    (return (TaskUsage :cpu-seconds None :peak-mib None)))
  (<- stat (| str FileFailed) (ReadText (posixpath.join group "cpu.stat")))
  (<- peak (| str FileFailed) (ReadText (posixpath.join group "memory.peak")))
  (var cpu None)
  (var mib None)
  (when (not (isinstance stat FileFailed))
    (:= cpu (! (cpu-seconds-of stat))))
  (when (not (isinstance peak FileFailed))
    (:= mib (! (peak-mib-of peak))))
  (TaskUsage :cpu-seconds cpu :peak-mib mib))


(defk task-stop-word [outcome stop]
  {:pre [(: outcome Outcome) (: stop (| StopAsked None))] :post [(: % (| str None))] :tags {:context "worker" :role "protocol"}}
  "worker が止めを求めて終わった task の、終わりの行の止めた訳の語を決めるため(worker/core/task_record の欄 stopped — 機体の memory の
   訳が無い時に使う): 止めを求めずに終わった task は None・止めの合図の記録が在ればその訳の語(stop-reason-word)・記録の無い止めは
   outcome の語 stopped。"
  (cond (!= outcome Outcome.STOPPED) None
        (is stop None) Outcome.STOPPED.value
        True (! (stop-reason-word stop.reason))))


(defk sent-task-record [request job]
  {:pre [(: request HttpRequest) (: job str)] :post [(: % None)] :tags {:context "worker" :role "protocol"}}
  "task の終わりの行の POST request を 1 回出し、届かなかった・断られた時に job の名を名指した行を 1 つ出すため(拍の外の task —
   worker/core/task_record の取りこぼし)。撃ち直さない。答え手が何を投げても行にする(task も worker も止めない)。"
  (var refusal None)
  (try
    (<- answer (| HttpResponse HttpFailed) request)
    (:= refusal (match answer
                  (HttpFailed) answer.detail
                  (HttpResponse) (! (task-record-refusal answer.status answer.text))
                  _ (.format "HTTP の答えでない: {!r}" answer)))
    (except [error Exception]
      (:= refusal (.format "{}: {}" (. (type error) __name__) error))))
  (when (is-not refusal None)
    (<- (slog TASK-RECORD-FAILED-LOG :level "warning" :job job :detail refusal)))
  None)


(defk current-task-record-target [settings [fallback None]]
  {:pre [(: settings HostSettings) (: fallback (| TaskRecordTarget None))]
   :post [(: % (get tuple #((| TaskRecordTarget None) bool)))]
   :tags {:context "worker" :role "protocol"}}
  "設定の file(settings.settings-file)と container の env(settings.task-record-env)から、今の task の終わりの行の送り先を解決するため
   (優先の順: file > env)。答え = #(送り先 か None, 正常に読めたか)。settings-file が None の時は settings.task-record をそのまま返す。
   file が存在しない時は env のみで解決する。読み込み失敗・書式崩れ・不正値の時は警告 log(値は出さない)を出して #(fallback False) を返す。"
  (when (is settings.settings-file None)
    (return #(settings.task-record True)))
  (val path settings.settings-file)
  (val base-env (dfor #(k v) settings.task-record-env k v))
  (<- st (| PathStat FileFailed) (StatPath path))
  (when (isinstance st FileFailed)
    (<- (slog SETTINGS-FILE-FAILED-LOG :level "warning" :path path :detail st.detail))
    (return #(fallback False)))
  (var file-values {})
  (when (not (and (isinstance st PathStat) (= st.kind PathKind.MISSING)))
    (<- raw (| str FileFailed) (ReadText path))
    (when (isinstance raw FileFailed)
      (<- (slog SETTINGS-FILE-FAILED-LOG :level "warning" :path path :detail raw.detail))
      (return #(fallback False)))
    (<- parsed (| dict str) (parse-env-file raw))
    (when (isinstance parsed str)
      (<- (slog SETTINGS-FILE-FAILED-LOG :level "warning" :path path :detail parsed))
      (return #(fallback False)))
    (:= file-values parsed))
  (<- merged dict (merged-worker-settings base-env file-values))
  (<- resolved (| TaskRecordTarget str None) (resolve-task-record-target merged settings.task-record-node))
  (when (isinstance resolved str)
    (<- (slog SETTINGS-FILE-FAILED-LOG :level "warning" :path path :detail resolved))
    (return #(fallback False)))
  #(resolved True))


(defk recorded-task-end [settings started outcome exit-code stop-reason [resolved-target None] [has-resolved False]]
  {:pre [(: settings HostSettings) (: started Started) (: outcome Outcome) (: exit-code (| int None)) (: stop-reason (| str None))
         (: resolved-target (| TaskRecordTarget None)) (: has-resolved bool)] :post [(: % None)]
   :tags {:context "worker" :role "protocol"}}
  "回収する task の終わりの行を、設定の送り先へ拍の外の task で 1 回送るため(worker/core/task_record — 常駐の job と、送り先の無い worker は
   送らない)。settings.settings-file が在る時は回収のたびに設定の file を読み直す(has-resolved True の時は呼び手が解決済みの値を使う)。
   拍は送りの終わりを待たない — 送り先が遅い・届かない時も、回収と次の job の起動と状態の報告を止めない。"
  (val view started.view)
  (when (not view.spec.once)
    (return None))
  (var target resolved-target)
  (when (not has-resolved)
    (<- #(fresh _ok) (get tuple #((| TaskRecordTarget None) bool)) (current-task-record-target settings settings.task-record))
    (:= target fresh))
  (when (is target None)
    (return None))
  (<- now int (now-epoch-ms))
  (<- usage TaskUsage (task-group-usage started.group))
  ;; 止めた訳: 機体の memory の訳(stop-reason)が先、無ければ worker が止めを求めた訳の語。
  (<- asked (| str None) (task-stop-word outcome started.stop))
  (val end (TaskEnd :job view.name :kind view.spec.task-name :attempt view.attempt :started-ms view.started-ms :ended-ms now
                    :exit-code exit-code :usage usage :stopped (if (is stop-reason None) asked stop-reason)))
  (<- body dict (task-record-body target end))
  (val request (HttpRequest "POST" target.endpoint :headers {"Content-Type" "application/json"} :body body
                            :timeout-seconds TASK-RECORD-TIMEOUT-SECONDS :max-retries 0 :failures-as-values True))
  (<- (Spawn (sent-task-record request view.name) :daemon True))
  None)


(defk start-job [settings action [job-procs None]]
  {:pre [(: settings HostSettings) (: action StartJob) (: job-procs (| str None))] :post [(: % (| Started JobNotStarted))]
   :tags {:context "worker" :role "protocol" :spells "env"}}
  "StartJob を汎用の効果で答えるため: 出力の file の dir を作り、起こし方(job-launch)を決め、実行環境の job は使った印と空の作業 dir を
   作ってから起こす。道は判断が決めた欄のとおり(黙って別の道へ倒れない): warm-key の在る task は、その root の待ちの子へ頼んで分ける
   (ForkFromWarm — socket は root のキーから warm-place で導く・cwd と入口の後ろの引数は shim の道と同じ job-launch の値・env は shim の
   道と同じ root の venv まで含めた job-launch の entry-env)、
   それ以外は shim の下の子を専用の group に起こす。起こした子(観測と、分けた子の印)を返す。起こせなければ(待ちの子が分けるのを
   断った・shim を起こせない)その訳の JobNotStarted を返す(例外にすると worker の process ごと落ち、機体の上の
   job を全部道連れにした。断りの数えと起こし直しは判断の層 — policy の record-after・warm-child-actions)。
   job-procs = task を置く job の名の子の cgroup.procs(job-subgroup の答え・None = 置き分けない)。shim の道は shim をそこへ移してから起こし、
   待ちの子の道は、頼みの cgroup を受ける版の待ちの子(action.warm-places)の時だけ分けた子 A をそこへ移す(受けない版の子は待ちの子の
   cgroup — 共有の子 — に残る)。常駐の job は、置く前に services の層の取り分を整え(ready-shares)、取り分の子か共有の子へ置く
   (service-procs-of)。"
  (val spec action.spec)
  (when (not spec.once)
    (<- (ready-shares settings)))
  (<- service-procs (| str None) (service-procs-of settings spec))
  (<- (file-done (MakeDirectory settings.log-dir)))
  (<- facts (ReadInterpreter))
  (<- started-ms int (now-epoch-ms))
  (<- instance str (process-instance action.attempt facts.pid started-ms spec.name))
  ;; 実行環境の job だけが worker の環境の許可表の名と LC_* を継ぐ(木の job は StartProcess の EXTEND で worker の環境を全部継ぐ)。
  (var allowed #())
  (when spec.runtime-env
    (<- read tuple (ReadEnvironment (tuple (sorted CHILD-ENV-ALLOWED)) :prefixes CHILD-ENV-PREFIXES))
    (:= allowed read))
  (<- work str (job-work-dir settings spec.name))
  ;; 子へ渡す Program の cache の file(版ごとの file — service は宣言の行の版・task は task の行の版・launch.spec-program-file)。
  (var program-path None)
  (when spec.program
    (<- cached Path (spec-program-file (Path settings.program-dir) spec))
    (:= program-path (str cached)))
  ;; 子へ送る入口の名: 入口の検めと同じ選び(child-entry-place)の置き場の名 — 実行環境の job は root の完成の印の置き場
  ;; (子は root の版の doeff で起きる)・木の job は worker 自身の置き場(子は worker の hy で起きる)。shim の下の道と待ちの子から
  ;; 分ける道が同じ名を使う。
  (var root-place None)
  (var venv None)
  (when spec.runtime-env
    (<- found (| str None) (root-entry-place action.code-path))
    (:= root-place found)
    ;; 子を起こす hy と PATH・VIRTUAL_ENV の venv も root の完成の印から読む(木の外の venv か、前の形の root の木の中の venv)。
    (<- root-venv str (root-venv-path action.code-path))
    (:= venv root-venv))
  (<- place (| str None) (child-entry-place spec.runtime-env root-place))
  (val entry (.entry-at spec place))
  (<- stem str (job-log-stem settings spec.name action.attempt))
  ;; 常駐の job を shim の下で起こす時は、次の世代が引き取る持ち主の socket と終了コードの file を shim に持たせる(ADR-DOE-CLUSTER-007
  ;; R1 — 引き取った世代は shim を回収できないので、終わりを file で読む)。socket の path が上限を越える job は持たせない(引き取れない)。
  (var owner-socket None)
  ;; 待ちの子から分ける job は、印 ownerForks を名乗る版の待ちの子(action.warm-owners)へだけ頼む(印の無い版は知らない欄を断る)。
  (when (and settings.adopt-jobs (not spec.once) (or (is action.warm-key None) action.warm-owners))
    (<- found (| str None) (owner-socket-of settings.log-dir instance))
    (:= owner-socket found)
    (when (is-not found None)
      (<- folder str (owner-socket-dir-of settings.log-dir))
      (<- (MakeDirectory folder :mode 0o700))))
  (val shim-exit (if (or (is owner-socket None) (is-not action.warm-key None)) None (+ stem ".exit")))
  (<- plan JobLaunch (job-launch spec action.code-path instance action.attempt :entry entry :venv venv :python settings.python :hy-command settings.hy-command
                                 :extra-env (dfor e settings.extra-env e.name e.value) :layout settings.layout
                                 :allowed-env (dfor e allowed e.name e.value) :worker-pid facts.pid
                                 :program-path program-path
                                 :program-env settings.program-env :work-dir work :shim-grace-ms settings.shim.shim-grace-ms
                                 :notice-env settings.notice-env :owner-socket (if (is action.warm-key None) owner-socket None) :exit-path shim-exit))

  (when plan.last-used
    ;; 使った印(掃除は最後に使った時刻の古い root から消す — env_upkeep.sweep-choice)。
    (<- (file-done (WriteText plan.last-used "" :replace True))))
  ;; 前の job の作業 dir は、呼び手(process-host の StartJob の節)が置き場へ退けた後なので、ここでは空の dir を作るだけ。
  (when plan.work-dir
    (<- (file-done (MakeDirectory plan.work-dir))))
  (val log (+ stem ".log"))
  ;; task を置く job の名の子の dir(回収の時に使いを読む — Started.group): shim の道は job-procs へ移す task・待ちの子の道は頼みの cgroup を
  ;; 受ける版の待ちの子から分ける task だけ(下の cgroup-procs と同じ条件)。
  (val group (if (and spec.once (is-not job-procs None) (or (is action.warm-key None) action.warm-places))
                 (posixpath.dirname job-procs)
                 None))
  (var started None)
  (if (is-not action.warm-key None)
      (do (<- place WarmPlace (warm-place settings.warm-dir action.warm-key))
          (val exit-path (+ stem ".exit"))
          ;; 常駐の job(service)は入れ物 shim の 4 つの役を分けた子 A に揃える: 入力の pipe を握る(worker の
          ;; 消失の検知と退きの知らせ — shim の hold-stdin)・知らせの中継(shim の --notice-env)・service の兄弟の cgroup(shim-argv の
          ;; placed-argv と同じ cgroup.procs)。log の刻と孫の回収と終了コードは task と同じ A の見張りが持つ。
          (val service (not spec.once))
          ;; worker より長く生きる service(launch の outlives-worker)は、A に入力の EOF を退きとして待たせる
          ;; (入れ物 shim の --orphan-seconds と同じ値。印 orphanForks の無い版の待ちの子へは頼まない — warm_rules の warm-start)。
          (<- orphan (| float None) (orphan-seconds-of spec))
          ;; task も、頼みの欄を受ける版の待ちの子(action.warm-places — 印 serviceForks)へは、worker が握る自分だけの入力の pipe を頼む。
          ;; 頼まないと A は待ちの子の標準入力を継ぎ、worker が終わった待ちの子を回収してその pipe(hold-stdin)を閉じた時に、EOF を
          ;; worker の消失と読んで走っている task へ TERM を送る(11-08 15:25Z の node-a — 待ちの子 1 つの終わりで、そこから分けた task が
          ;; 全部 SIGTERM で終わった)。握った pipe の EOF は worker の消失と A の終わりだけ。受けない版へは知らない欄を送らない。
          (val held (or service action.warm-places))
          (<- forked (ForkFromWarm :socket-path place.socket :entry entry :args plan.entry-args :cwd plan.cwd :env plan.entry-env
                                   :log-path log :exit-path exit-path :grace-seconds (/ settings.shim.shim-grace-ms 1000)
                                   :hold-input held :notice-env (if service settings.notice-env None) :orphan-seconds orphan
                                   :cgroup-procs (cond service service-procs
                                                       action.warm-places job-procs
                                                       True None)
                                   :owner-socket owner-socket))
          (if (isinstance forked WarmRefused)
              (:= started (JobNotStarted :name spec.name :warm-key action.warm-key :detail (+ "待ちの子が分けるのを断った: " forked.detail)
                                         :at-ms started-ms))
              (do (<- owner (| JobOwnerRecord None) (owner-recorded settings spec instance action.attempt forked.pid started-ms owner-socket
                                                                    exit-path :start-ticks forked.start-ticks))
                  (:= started (Started :view (ProcessView spec.name spec action.attempt forked.pid started-ms :instance instance)
                                       :fork (ForkedFrom :start-ticks forked.start-ticks :exit-path exit-path :holds-input held)
                                       :group group :owner owner)))))
      (do (<- argv tuple (shim-argv settings spec plan.argv job-procs))
          ;; 持ち主の socket を持つ shim は起こした worker より長く生きうる(次の世代が引き取る — 起こした worker の消失は shim が標準入力の
          ;; EOF で知り、引き取られていなければ今までどおり止める)ので、worker の終わりで group を止める lifeline に載せない。
          (<- answer (StartProcess :argv argv :cwd plan.cwd :env plan.env :env-mode plan.env-mode :stdout-path log :stderr-path log
                                   :process-group True :hold-stdin True :reap-group True
                                   :lifetime (if (is owner-socket None) ChildLifetime.WITH-STARTER ChildLifetime.OUTLIVES-STARTER)))
          (if (isinstance answer ProcessNotStarted)
              (:= started (JobNotStarted :name spec.name :warm-key None :detail (+ "子を起こせない: " answer.detail) :at-ms started-ms))
              (do (<- owner (| JobOwnerRecord None) (owner-recorded settings spec instance action.attempt answer.pid started-ms owner-socket
                                                                    shim-exit))
                  (:= started (Started :view (ProcessView spec.name spec action.attempt answer.pid started-ms :instance instance) :fork None
                                       :group group :owner owner))))))
  (val via (if (is action.warm-key None) "shim" (+ "warm:" action.warm-key)))
  (match started
    (JobNotStarted) (<- (slog JOB-NOT-STARTED-LOG :level "warning" :job spec.name :via via :detail started.detail))
    ;; 起こした job の記録(新しい版の job は worker を再起動せず、worker が展開した版の木の子 process で走ることを worker の記録で示すため):
    ;; job の名・版・木の path・子の pid・worker の pid・道(shim か待ちの子か)・子の出力の file を 1 行。env と引数の値は書かない(資格を運びうる)。
    (Started) (<- (slog (.format "worker: job-start name={} revision={} tree={} pid={} worker-pid={} via={} log={}"
                                 spec.name spec.revision action.code-path started.view.pid facts.pid via log))))
  started)


;; --- 常駐の job の持ち主の記録と引き取り(ADR-DOE-CLUSTER-007 R1-R4)--------------------------------------

;; 引き取りの行の名(名 + 欄 job・instance・pid・from = 前の持ち主の世代)。
(val JOB-ADOPTED-LOG "worker: job-adopted")
;; 次の世代に引き取られて表から外した行の名(名 + 欄 job・instance・pid・to = 次の持ち主の世代)。
(val JOB-RELEASED-LOG "worker: job-released")
;; 引き取らなかった行の名(R6 — 名 + 欄 job・instance・reason・detail)。
(val JOB-NOT-ADOPTED-LOG "worker: job-not-adopted")
;; 持ち主の記録を書けなかった行の名(名 + 欄 job・instance・detail)。job はそのまま走り、次の世代は引き取らずに今までの入れ替えへ進む。
(val OWNER-RECORD-FAILED-LOG "worker: job の持ち主の記録を書けない")


(defwire JobOwnerRecordWire
  "持ち主の記録の file(worker/core/job_owners の置き場の <instance>.json)の綴り。"
  {:tags {:context "worker" :role "protocol" :reads "json"} :names :camel :unknown :ignore}
  (#^ str job)
  (#^ str instance)
  (#^ int attempt)
  (#^ str spec-hash)
  (setv #^ (| int None) placement None)
  (#^ int pid)
  (#^ int start-ticks)
  (#^ str socket)
  (#^ str exit-path)
  (#^ int started-ms)
  (#^ str generation))


(defk owner-record-text [record]
  {:pre [(: record JobOwnerRecord)] :post [(: % str)] :tags {:context "worker" :role "protocol"}}
  "持ち主の記録を file の中身にするため。"
  (<- text str (dump-json (JobOwnerRecordWire :job record.job :instance record.instance :attempt record.attempt :spec-hash record.spec-hash
                                              :placement record.placement :pid record.pid :start-ticks record.start-ticks
                                              :socket record.socket :exit-path record.exit-path :started-ms record.started-ms
                                              :generation record.generation)))
  text)


(defk owner-record-of [text]
  {:pre [(: text str)] :post [(: % (| JobOwnerRecord Malformed))] :tags {:context "worker" :role "protocol"}}
  "持ち主の記録の file の中身を型に読むため。"
  (<- wire (| JobOwnerRecordWire Malformed) (parse-json JobOwnerRecordWire text))
  (if (isinstance wire Malformed)
      wire
      (JobOwnerRecord :job wire.job :instance wire.instance :attempt wire.attempt :spec-hash wire.spec-hash :placement wire.placement
                      :pid wire.pid :start-ticks wire.start-ticks :socket wire.socket :exit-path wire.exit-path
                      :started-ms wire.started-ms :generation wire.generation)))


(defk owner-record-written [settings record]
  {:pre [(: settings HostSettings) (: record JobOwnerRecord)] :post [(: % bool)] :tags {:context "worker" :role "protocol"}}
  "持ち主の記録を置き換えで書くため(置き場が無ければ作る)。答え = 書けたか(書けなければ訳の行を出す — job は止めない)。"
  (<- folder str (owners-dir-of settings.log-dir))
  (<- (MakeDirectory folder :mode 0o700))
  (<- path str (owner-record-path folder record.instance))
  (<- body str (owner-record-text record))
  (<- written (| FileFailed None) (WriteText path body :replace True))
  (when (isinstance written FileFailed)
    (<- (slog OWNER-RECORD-FAILED-LOG :level "warning" :job record.job :instance record.instance :detail written.detail))
    (return False))
  True)


(defk owner-recorded [settings spec instance attempt pid started-ms socket exit-path [start-ticks None]]
  {:pre [(: settings HostSettings) (: spec JobSpec) (: instance str) (: attempt int) (: pid int) (: started-ms int) (: socket (| str None))
         (: exit-path (| str None)) (: start-ticks (| int None))]
   :post [(: % (| JobOwnerRecord None))] :tags {:context "worker" :role "protocol"}}
  "起こした常駐の job の持ち主の記録を書くため(R2)。答え = 書いた記録(持ち主の socket を持たない子・すぐ終わった子・書けなかった子は None —
   次の世代は引き取らない)。start-ticks = 待ちの子が答えた見張りの起こした刻の印(None = process の表から読む — shim の道)。"
  (when (or (is socket None) (is exit-path None))
    (return None))
  (var ticks start-ticks)
  (when (is ticks None)
    (<- read (| int None) (start-ticks-of pid))
    (:= ticks read))
  (when (is ticks None)
    (return None))
  (val record (JobOwnerRecord :job spec.name :instance instance :attempt attempt :spec-hash (spec-hash spec) :placement spec.placement
                              :pid pid :start-ticks ticks :socket socket :exit-path exit-path :started-ms started-ms
                              :generation settings.generation))
  (<- written bool (owner-record-written settings record))
  (if written record None))


(defk owner-record-removed [settings record]
  {:pre [(: settings HostSettings) (: record JobOwnerRecord)] :post [(: % None)] :tags {:context "worker" :role "protocol"}}
  "回収した job の持ち主の記録と、見張りが消し損ねた持ち主の socket を消すため(消せなくても回収は進む — 次の世代は印の違う pid を
   引き取らない)。"
  (<- folder str (owners-dir-of settings.log-dir))
  (<- path str (owner-record-path folder record.instance))
  (<- (RemoveTree path))
  (<- (RemoveTree record.socket))
  None)


(defk start-ticks-of [pid]
  {:pre [(: pid int)] :post [(: % (| int None))] :tags {:context "worker" :role "protocol"}}
  "起こした見張りの start-ticks を machine の process の表から読むため(None = もう居ない — hosted_host の同じ名の読みと同じ形)。"
  (<- rows tuple (ReadProcTable))
  (next (gfor row rows :if (= row.pid pid) row.start-ticks) None))


(defk owner-records [settings]
  {:pre [(: settings HostSettings)] :post [(: % tuple)] :tags {:context "worker" :role "protocol"}}
  "置き場の持ち主の記録を全部読むため(置き場が無い・読めない = 空。読めない記録は飛ばす — 書きかけは置き換えで書くので残らない)。"
  (<- folder str (owners-dir-of settings.log-dir))
  (<- seen (| PathStat FileFailed) (StatPath folder))
  (when (or (isinstance seen FileFailed) (= seen.kind PathKind.MISSING))
    (return #()))
  (<- listed (| tuple FileFailed) (ListDirectory folder))
  (when (isinstance listed FileFailed)
    (return #()))
  (var found #())
  (for [entry (sorted listed :key (fn [e] e.name))]
    (when (.endswith entry.name RECORD-SUFFIX)
      (<- text (| str FileFailed) (ReadText (+ folder "/" entry.name)))
      (when (isinstance text str)
        (<- record (| JobOwnerRecord Malformed) (owner-record-of text))
        (when (isinstance record JobOwnerRecord)
          (:= found (+ found #(record)))))))
  found)


(defk adopted-job [settings record spec]
  {:pre [(: settings HostSettings) (: record JobOwnerRecord) (: spec JobSpec)] :post [(: % (| Started None))]
   :tags {:context "worker" :role "protocol"}}
  "記録 record の job を引き取るため(R3): 見張りの持ち主の socket へ、この世代の入力の pipe を添えた引き取りの頼みを送り、受けられたら
   記録の持ち主をこの世代へ書き替えて、待ちの子から分けた子と同じ印(起こした刻・exit の file・入力の pipe)で表に載せる子を返す。
   受けられなければ訳の行を出し、見張りがもう居なければ記録を消して None。"
  (<- line str (take-line settings.generation))
  (<- answer (| WarmTaken WarmRefused) (TakeWarmChild :socket-path record.socket :pid record.pid :start-ticks record.start-ticks :line line))
  (when (isinstance answer WarmRefused)
    (<- (slog JOB-NOT-ADOPTED-LOG :level "warning" :job record.job :instance record.instance :reason "refused" :detail answer.detail))
    (return None))
  (val owned (replace record :generation settings.generation))
  (<- (owner-record-written settings owned))
  (<- (slog JOB-ADOPTED-LOG :level "info" :job record.job :instance record.instance :pid record.pid :from record.generation))
  (Started :view (ProcessView spec.name spec record.attempt record.pid record.started-ms :instance record.instance)
           :fork (ForkedFrom :start-ticks record.start-ticks :exit-path record.exit-path :holds-input True)
           :owner owned))


(defk owners-observed [settings table wanted]
  {:pre [(: settings HostSettings) (: table dict) (: wanted (| tuple None))] :post [(: % dict)] :tags {:context "worker" :role "protocol"}}
  "観測の頭で持ち主の記録を読み、子の表を受け渡しの後の表にするため(R3・R4): 記録の持ち主が別の世代へ替わった子は合図なしに外し
   (手放し)、wanted(この世代の最後に読めた宣言の job — 止まり始めた・退いた・途絶で絞った拍は None)に同じ指紋と割り当てで在る、
   別の世代の記録の job を引き取る。前の世代が並ぶ間に起きた世代が最初の掃除を済ませる前(実行環境の root の置き場の観測が掃除の前)は
   引き取らない — その拍の判断は宣言を空として読み、引き取った job を止める(worker/core/program の holding-for-sweep)。"
  (when (not settings.adopt-jobs)
    (return table))
  (<- records tuple (owner-records settings))
  (when (not records)
    (return table))
  ;; 手放す子 = 自分が持つ記録の子のうち、記録の持ち主が別の世代へ替わった物(job の名 → 次の持ち主の記録)。
  (val taken (dfor #(name started) (.items table)
                   :if (is-not started.owner None)
                   :setv record (next (gfor r records :if (= r.instance started.view.instance) r) None)
                   :if (and (is-not record None) (!= record.generation settings.generation))
                   name record))
  (for [#(name record) (.items taken)]
    (<- (slog JOB-RELEASED-LOG :level "info" :job name :instance record.instance :pid record.pid :to record.generation)))
  (var kept (dfor #(name started) (.items table) :if (not-in name taken) name started))
  (when (is wanted None)
    (return kept))
  (var swept None)
  (for [record records]
    (<- spec (| JobSpec None) (adoptable-spec record wanted settings.generation (frozenset kept)))
    (when (is-not spec None)
      (when (is swept None)
        (<- disk (ObserveEnvDisk))
        (:= swept (or (is disk None) disk.swept)))
      (when (not swept)
        (return kept))
      (<- started (| Started None) (adopted-job settings record spec))
      (when (is-not started None)
        (:= kept (| kept {spec.name started})))))
  kept)


(defhandler process-host [#^ HostSettings settings]
  ;; 引数に残す理由: 置き場の dir と起こし方は worker の process ごとの設定(main が引数から作る)。
  ;; 起こした子の表(job の名 → Started — 観測と、待ちの子から分けた子の印。終わりを観測した子の観測は exit-code を持つ)。
  (session var table {})
  ;; 退けた作業 dir の置き場と、その消しの task の記録(頭の註)。
  (session var aside (SetAside))
  ;; 有効化までだけ観測の期限を持つ。常駐の起動の後で旧世代が退いた場合も、起動をもう一度要求せずに取り分を有効にする。
  (session var shares-ready (or (is settings.service-layer None) (not settings.service-shares)))
  (session var shares-read-ms None)
  ;; 設定の file から最後に正常に解決できた task の終わりの行の送り先(file が一時的に読めない・崩れた時のフォールバック)。
  (session var last-task-record settings.task-record)
  ;; この世代の最後に読めた宣言の job(ADR-DOE-CLUSTER-007 R3 — 引き取る job の選びの材料)。None = 引き取らない拍(まだ読めていない・
  ;; 止まり始めた・退いた世代・途絶で絞った宣言)。
  (session var wanted None)
  ;; 引き取れない常駐の子を名指した instance(R6 — 退いた世代になった拍に 1 度だけ行を出す)。
  (session var named (frozenset))
  (StartJob [spec attempt code-path warm-key warm-places warm-owners]
    (when (in spec.name table) (raise (RuntimeError f"{spec.name} は既に動いています")))
    ;; 実行環境の job は空の作業 dir で起こす — 前の job の作業 dir が残っていれば置き場へ退ける(消しは拍の外)。
    (when spec.runtime-env
      (<- work str (job-work-dir settings spec.name))
      (<- moved SetAside (work-dir-set-aside settings work aside))
      (:= aside moved))
    ;; 起こせなかった子は表に載せず、その答えを返す(判断がその job だけの失敗に数える)。
    ;; task は job の名の子へ置く(走っている job の子は掃きで消さない — worker/core/job_cgroup の「job ごとの子」)。
    (<- job-procs (| str None) (job-subgroup settings spec (tuple table)))
    (<- begun (| Started JobNotStarted) (start-job settings (StartJob spec attempt code-path :warm-key warm-key :warm-places warm-places
                                                                               :warm-owners warm-owners)
                                                   job-procs))
    (if (isinstance begun JobNotStarted)
        (resume begun)
        (do (:= table (| table {spec.name begun}))
            (resume (JobStarted :name spec.name :pid begun.view.pid)))))
  (SignalJob [name pid stage reason]
    ;; 孫 process まで届くよう process group へ送る(group で起こした子 — SignalProcess は立てた時の表で group へ送る)。待ちの子から
    ;; 分けた子は、分けた子 A(group の先頭)へ起動の刻を照らしてから送る(使い回された pid へ送らない)。
    (val started (.get table name))
    (val signal (if (= stage StopStage.TERM) ProcessSignal.TERM ProcessSignal.KILL))
    (<- answer
      (if (and started (is-not started.fork None) (= started.view.pid pid))
          (SignalWarmChild :pid pid :start-ticks started.fork.start-ticks :signal signal)
          (SignalProcess :pid pid :signal signal)))
    ;; OS が送りを断った合図は warning の行に出し、KILL を送った事に数えない(子は走ったまま — 2026-11-01 に node-c で、断られた KILL が
    ;; killed=True と書かれ、退いた job が 27 分 生き残った)。
    (val refused (isinstance answer ProcessSignalRefused))
    (when refused
      (<- (slog STOP-REFUSED-LOG :level "warning" :job name :pid pid :stage stage.value)))
    ;; 止めの計時(#3713): 最初の合図の刻・KILL を送ったか・止めた訳を子の表に残し、合図ごとに 1 行。表に無い子(別の世代の pid)は
    ;; この合図の刻と訳から数える。
    (<- now int (now-epoch-ms))
    (val ours (and started (= started.view.pid pid)))
    (val killed (and (= stage StopStage.KILL) (not refused)))
    (val asked (if (and ours (is-not started.stop None))
                   (replace started.stop :killed (or started.stop.killed killed))
                   (StopAsked :requested-ms now :killed killed :reason reason)))
    (when ours
      (:= table (| table {name (replace started :stop asked)})))
    ;; 行の段は送った合図の段(断られた KILL も段は kill — killed の欄が送れたかを名乗る)。
    (<- (noted-stop (if (= stage StopStage.KILL) StopMoment.KILL StopMoment.TERM) name pid asked now))
    (resume None))
  (ReapJob [name pid outcome exit-code stop-reason]
    (val started (.get table name))
    (when (and started (= started.view.pid pid))
      ;; 終わりを観測していない子(止め切れていない)は、止めて回収する(group の残りも — reap-group)。観測した子は回収の時に
      ;; group の残りを止め、標準入力の pipe を閉じている。止めの合図から shim の期限(shim の猶予 + 掃除の余裕)まで待ってから
      ;; group へ KILL を送る — shim が job の子孫を片づけ終える前に shim を殺さない(#2940)。拍の判断(policy の plan-job)は終わりを
      ;; 観測した子にだけ ReapJob を出すので、本番の拍はこの枝を通らない(通るのは終わりを待たずに回収する呼び手だけ)。待ちの子から
      ;; 分けた子は、分けた子 A が shim と同じ見張りで子孫を片づけるので、group へ KILL を送るだけ(終わりは exit の file が残す)。
      (when (is started.view.exit-code None)
        (if (is-not started.fork None)
            (<- (SignalWarmChild :pid pid :start-ticks started.fork.start-ticks :signal ProcessSignal.KILL))
            (do (<- deadline int (shim-deadline-ms settings.shim))
                (<- (StopProcess :pid pid :stop-grace (/ deadline 1000))))))
      ;; 止めの計時(#3713): 止めの合図を送った子の回収(= 終わりを観測した後)を 1 行 — 合図からの ms・KILL まで行ったか・止めた訳。
      (when (is-not started.stop None)
        (<- now int (now-epoch-ms))
        (<- (noted-stop StopMoment.REAPED name pid started.stop now)))
      ;; task の終わりの行(worker/core/task_record): job の名の子は次の掃きまで残るので、ここで CPU 秒と memory の山を読める。
      ;; 設定の file が在る時は回収のたびに読み直し、正常に読めた送り先を last-task-record へ保つ。
      (when started.view.spec.once
        (<- #(target ok) (get tuple #((| TaskRecordTarget None) bool)) (current-task-record-target settings last-task-record))
        (when ok
          (:= last-task-record target))
        (<- (recorded-task-end settings started outcome exit-code stop-reason :resolved-target target :has-resolved True)))
      ;; 実行環境の job の作業 dir(worker が作った物だけ)は、終わった後に置き場へ退け、拍の外の task が消す(頭の註 — 拍は消しの終わりを
      ;; 待たない)。
      (when started.view.spec.runtime-env
        (<- work str (job-work-dir settings name))
        (<- moved SetAside (work-dir-set-aside settings work aside))
        (:= aside moved))
      ;; 持ち主の記録(R2)は回収した子の分を消す(次の世代が終わった job を引き取りに行かない)。
      (when (is-not started.owner None)
        (<- (owner-record-removed settings started.owner)))
      (:= table (dfor #(k v) (.items table) :if (!= k name) k v)))
    (resume None))
  (RetireJob [name pid new-name]
    ;; 入れ替え: 動いている process を止めずに名から外す(表の鍵と観測の名を new-name へ移す)。同じ名で新しい process を起こせる。
    ;; 外すと同時に子へ「退く」を知らせる(#3672 — 新の起動・新の Ready・旧の止めの合図のどれよりも前)。
    (val started (.get table name))
    (when (and started (= started.view.pid pid))
      ;; 退いた刻(寿命の上限 retired-ms を数える起点 — #4072 の D-2)。
      (<- retired-at int (now-epoch-ms))
      (<- told Started (tell-retirement (replace started :view (replace started.view :name new-name :retired-from name
                                                                         :retired-at-ms retired-at))
                                        (Retired)))
      (:= table (| (dfor #(k v) (.items table) :if (!= k name) k v) {new-name told})))
    (resume None))
  (NoticeJob [name pid notice]
    ;; 退いた子への知らせの変わり目(入れ替えの諦めの取り消し・諦めが解けた後の もう一度の退き — #3672)。
    (val started (.get table name))
    (when (and started (= started.view.pid pid))
      (<- told Started (tell-retirement started notice))
      (:= table (| table {name told})))
    (resume None))
  (ReadDesired [env-report stopping]
    ;; 拍の宣言の読みを外側へ渡し、引き取る job の選びの材料に覚える(R3 — hosted_host と同じ挟み方)。読めない回は前の宣言のまま。
    (<- desired (| DesiredJobs DesiredUnreadable) effect)
    (cond
      (or stopping (and (isinstance desired DesiredJobs) (or desired.superseded (is-not desired.cut-off None)))) (:= wanted None)
      (isinstance desired DesiredJobs) (:= wanted desired.jobs))
    ;; 退いた世代になった拍(返事の superseded)に、記録を持たない常駐の子を 1 度ずつ名指す(R6 — 次の世代はこの子を引き取れず、
    ;; 今までの入れ替えで copy を起こす。黙って二重に持たない)。
    (when (and settings.adopt-jobs (isinstance desired DesiredJobs) desired.superseded)
      (val unowned (tuple (gfor #(name started) (.items table)
                                :if (and (is started.owner None) (not started.view.spec.once) (is started.view.exit-code None)
                                         (not-in started.view.instance named))
                                started)))
      (for [started unowned]
        (<- (slog JOB-NOT-ADOPTED-LOG :level "warning" :job started.view.name :instance started.view.instance :reason "unowned"
                  :detail "持ち主の記録を持たない子(記録を書く前の版で起こした・socket の path が長すぎる・記録を書けなかった)")))
      (:= named (| named (frozenset (gfor started unowned started.view.instance)))))
    (resume desired))
  (ObserveProcesses []
    ;; 持ち主の記録の受け渡し(R3・R4): 次の世代に引き取られた子を外し、前の世代の子を引き取る。
    (<- owned dict (owners-observed settings table wanted))
    (:= table owned)
    (when (not shares-ready)
      (<- now int (now-epoch-ms))
      (when (or (is shares-read-ms None) (< now shares-read-ms) (>= now (+ shares-read-ms SHARES-RETRY-MS)))
        (<- enabled bool (retry-shares settings))
        (:= shares-ready enabled)
        (:= shares-read-ms now)))
    ;; 終わりを観測していない子だけを問う(終わりを答えた子は答え手が回収して忘れるので、ここに exit-code を残す)。待ちの子から分けた子は
    ;; 起動の刻と exit の file で問う(A の終わり = exit の file の値・印の無い終わりは -1)。
    (var seen {})
    (for [#(name started) (.items table)]
      (cond
        (is-not started.view.exit-code None) (setv (get seen name) started)
        (is-not started.fork None)
          (do (<- polled (PollWarmChild :pid started.view.pid :start-ticks started.fork.start-ticks :exit-path started.fork.exit-path))
              (setv (get seen name) (match polled
                                      (WarmExited) (replace started :view (replace started.view :exit-code polled.exit-code))
                                      (WarmLost) (replace started :view (replace started.view :exit-code -1))
                                      (WarmRunning) started)))
        True
          (do (<- polled (PollProcess started.view.pid))
              (setv (get seen name) (if (isinstance polled ProcessExited)
                                        (replace started :view (replace started.view :exit-code polled.exit-code))
                                        started)))))
    (:= table seen)
    ;; 消しの task が走っていた間に退けた物は、その task の終わりの後の観測で次の task に渡す(頭の註)。
    (<- progressed SetAside (clearing-progressed settings aside))
    (:= aside progressed)
    (resume (tuple (gfor started (.values seen) started.view))))
  (ObserveJobRoots []
    ;; 機体の memory の見張りの問い: 終わりをまだ観測していない子の根を、表のまま答える(子を問い直さない)。
    (resume (tuple (gfor started (.values table) :if (is started.view.exit-code None)
                         (JobRoot :name started.view.name :pid started.view.pid :started-ms started.view.started-ms
                                  :retired-from started.view.retired-from)))))
  (WorkerWakes []
    ;; 周の間の待ちを起こす物(#3871 の単位 4): 終わりをまだ観測していない子の終わりを待つ効果を足す。待ちの子から分けた子は起動の刻を
    ;; 照らして待つ(pid の使い回しの終わりでは起きない)。
    (<- outer WakeSet effect)
    (val exits (tuple (gfor started (.values table)
                            :if (is started.view.exit-code None)
                            (if (is-not started.fork None)
                                (AwaitWarmChildExit :pid started.view.pid :start-ticks started.fork.start-ticks)
                                (AwaitProcessExit started.view.pid)))))
    ;; 走っている消しの task に渡していない物が置き場に在れば、その task の終わりでも起きる(次の観測が次の task を起こす)。
    (val bells (if (and aside.unhanded (is-not aside.clearing None)) #(aside.clearing.done.future) #()))
    (val share-due (cond shares-ready (DueNever)
                        (is shares-read-ms None) (DueNow)
                        True (DueAt :at (+ shares-read-ms SHARES-RETRY-MS))))
    (<- merged WakeSet (wakes-with outer share-due bells exits))
    (resume merged)))
