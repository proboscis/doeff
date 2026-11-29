;;; worker の実行環境(runtime env)の root の言い換え(handlers.hy の EnvStore を置き換えた・#2467)— PrepareEnv・SweepEnvs と観測
;;; ObserveEnvs・ObserveEnvDisk・heartbeat の名乗り EnvReport を、汎用の子 process の効果(StartProcess・PollProcess・StopProcess)と
;;; file system の効果(StatPath・ReadText・WriteText・ListDirectory・StatTree・RenamePath・MakeDirectory・RemoveTree・ReadDiskUsage・MeasureTree)
;;; へ言い換える。I/O を持たない — 本物は外側の subprocess-handler と os-file-handler。
;;;
;;; 振る舞いは前の EnvStore と同じ:
;;;   * root を env のキーごとに準備する。準備は worker 自身の code の env_handlers を別の process として起こし(worker のループは待たない)、
;;;     完成マーカーの在る root だけを READY として観測する。root は分け合う dir(settings.shared — 無ければ state)の roots/<キー> の最終の
;;;     path に作る(venv が絶対 path を持つので rename しない)。同じ機体に同じ名の worker の 2 つの世代が並ぶ時、新しい世代は前の世代の
;;;     準備した root を準備し直さずに使う(AL-D2g)。マーカーの無い root は、準備の process がキーごとの錠の中で脇へ退けて作り直す
;;;     (もう片方の世代が準備している root を退けない — env_translation の prepared-once)。準備は同時に max-parallel 本まで・同じキーは 1 本。
;;;   * 先読み(warm): 温める表の root は job の準備より後に起こし、同時の枠の 1 つを job に残す(起こす順と数は env_rules.launch-order)。
;;;     期限は env_upkeep.prepare-overdue(先読みも job の準備も、進みの印が動かない長さだけ)。期限を判じる前に答えの file を読み、
;;;     完成を書いた準備(終わりの処理の途中)は止めない — 次の観測で終わりを読む。
;;;   * 掃除(sweep): roots の合計が上限(settings.roots-cap-bytes)を越えた時か、共有の disk の空きが最低 settings.min-free-bytes を
;;;     割った時に、固定されていない root を古い順に消す(選びは env_upkeep.sweep-choice — project ごとの新しい 2 つは残す・#3732・#4051。
;;;     候補を全部消しても空きが戻らない時は準備を disk-full で断る)・uv の cache を prune(待たない)・
;;;     7 日使われない wheel と、root の宣言が指さず 7 日使われない repo の bare mirror(url の錠を待たずに取れた物だけ)を消す。
;;;     消すのは worker が作った dir だけ。数えは前の数えと完成の時刻・使った時刻が同じ root を歩かずに
;;;     大きさを使い回す(env_upkeep の kept-bytes)。数え(root ごとの MeasureTree)と消し(木の RemoveTree)はループの外の
;;;     task で走らせ、ループは待たない(#3715 — 2026-10-06 05:24〜05:36 に root 25 個の数えと消しがループの中で 11 分走り、heartbeat が途絶えて
;;;     worker が自分で job を止めた)。task の中でも同期の effect は scheduler の thread を占めるので、木を相手にする effect(MeasureTree・
;;;     RemoveTree・bytecode の保存先の様子つきの歩き StatTree)は本番の offloaded-tree-handler が thread で待つ(
;;;     保存先を WalkTree と file ごとの StatPath で歩いた掃除が node-h で scheduler を 10〜19 秒止めた)。
;;;     選びは数えの答えが届いた拍で、その時の固定(宣言の root・走り中の process・準備中・温める表)と、同じ Pod の中の worker の外の
;;;     使い手(/proc の走っている process の作業 dir・引数・maps と、settings.link-dirs の下の link の先 — root-users)の root で行い、
;;;     選んだ root はその拍で . で始まる脇の名へ退けてから消す(消している間は選びにも完成品の観測にも出ない)。走っている掃除は同時に 1 つ。
;;;     固定は世代ごとに分け合う dir の root-pins/ へ file で知らせ合い、掃除はまだ走っている他の世代(状態の dir が在る)の固定も消さない
;;;     (AL-D2g)。
;;; 記録(待ち・準備中・失敗・固定の集合・掃除と prune の時刻・最後の観測)は handler の session の値で持つ。
(require doeff-hy.macros [defhandler defk <- val var])
(require doeff-hy.record [defrecord])
(val MODULE-TAGS {:context "worker" :role "protocol"})
(import dataclasses [dataclass replace])
(import hashlib)
(import json)
(import posixpath)
(import re)
(import doeff_core_effects [slog])
(import doeff_core_effects [Spawn CreatePromise CompletePromise Promise])
(import doeff_core_effects [Compute Computed ComputeFailed])
(import doeff_time [WaitWithin])
(import doeff_core_effects [PathKind PathStat FileFailed StatPath ReadText WriteText ListDirectory WalkTree StatTree RenamePath MakeDirectory RemoveTree ReadDiskUsage MeasureTree
                           TryLock LockHeld LockBusy ReleaseLock]
        doeff_core_effects._file_effects [file-done])
(import doeff_core_effects [EnvEntry EnvMode StartProcess PollProcess StopProcess ProcessNotStarted ProcessRunning ProcessExited ProcessNotChild AwaitProcessExit RunProcess ProcessOutcome])
(import doeff_cluster._shared.core.clock [now-epoch-ms])
(import doeff_cluster._shared.core.native_wheel [wheels-root])
(import doeff_cluster._shared.intent.env_marker_model [ENV-MARKER ROOT-PYCACHE])
(import doeff_cluster._shared.intent.runtime_env_model [EnvFailure RuntimeEnv RuntimeEnvInvalid])
(import doeff_cluster._shared.core.runtime_env_rules [runtime-env-of-json dependency-key])
(import doeff_cluster._worker.intent.worker_model [CodeState CodeView EnvDisk PrepareEnv SweepEnvs WithdrawEnvs EnvReport WakeSet WorkerWakes])
(import doeff_cluster._worker.core.worker_due [wakes-with prepare-stop-due sweep-interval-due])
(import doeff_cluster._shared.core.due_policy [earliest-due])
(import doeff_cluster._shared.intent.due_model [DueAt DueNow DueNever])
(import doeff_cluster._worker.protocol.observations [ObserveEnvs ObserveEnvDisk])
(import doeff_cluster._worker.core.worker_rules [ENV-KEY-PREFIX])
(import doeff_cluster._worker.core.launch [entry-place-of-marker venv-of-marker])
(import doeff_cluster._worker.core.job_cgroup [prepare-group-dir grouped-argv closing-argv placed-argv])
(import doeff_cluster._worker.core.env_upkeep [RootInfo RootsTally PrepareLimits SweepFailure sweep-candidates sweep-choice sweep-wanted sweep-due roots-bytes kept-bytes
                                              sweep-error-detail sweep-failure-after
                                              prepare-overdue env-capacity WHEEL-UNUSED-SECONDS CODE-STORE-UNUSED-SECONDS MIRROR-UNUSED-SECONDS unused-mirror-names MemoryUse LayerMemoryUse MemoryUnread WarmRoom
                                              LayerSample memory-use-of layer-memory-use-of unreclaimable-of layer-sample->json sampled-layer root-estimate build-memory-estimate reclaimable-bytes warm-refusal
                                              DEFAULT-BUILD-MEMORY-BYTES layer-need used-root-keys ROOT-NAME-PATTERN])
(import doeff_cluster._worker.core.env_rules [ReadyAnswer PrepareRoom launch-order prepare-request prepare-argv answer-of-text prepare-outcome
                                             overdue-failure root-project declared-project oom-kills-of memory-killed-failure])
(import doeff_cluster._worker.core.worker_due [due-after])
(import doeff_cluster._worker.protocol.heartbeat [env-report])
(import doeff_cluster._worker.protocol.env_translation [digest16 listed-url shared-venv-lock SHARED-VENVS unmounted-under])
(import doeff_cluster._shared.core.runtime_env [root-venv])


(val ENV-TOOL "doeff_cluster._worker.entry.env_tool")   ; 準備の process の入口(worker 自身の環境の module — root の路は worker に足さない)
(val PRUNE-EVERY-MS 1800000)    ; uv の cache の prune を起こし直す間隔の下限(node の disk を他の物が使うと掃除では下限に戻らず、拍ごとに起き続けるため)
;; 掃除の頭の行の名(#3713 — 名 + 欄の形: free-bytes = 共有の disk の空き・roots-bytes = roots の合計(hardlink を重ねて数える)・
;; cap-bytes = roots の合計の上限・pinned = 固定の数(worker の外の使い手の root も入る)・in-use = worker の外の使い手の root の数(root-users)・candidates = 消してよい root の数・chosen = 選んだ数 — #3732・walked = この数えで
;; 木を歩いた root の数 — 前の数えから大きさを使い回した root は数えない)。
(val SWEEP-LOG "worker: 掃除の選び")
;; 掃除の終わりの行の名(#3715 — 名 + 欄の形: removed = 脇へ退けて消した root の数・leftovers = 消した脇の dir と古い wheel の数・
;; took-ms = 数えの始めから消しの終わりまでの ms)。
(val SWEEP-DONE-LOG "worker: 掃除の終わり")
;; 掃除の片づけが例外で失敗した行の名(名 + 欄の形: step = 落ちた片づけの名・detail = 失敗の訳。worker の process は終わらせず、
;; 状態の報告 EnvReport → heartbeat の envSweepFailure にも載せて次の掃除を間を空けて撃ち直す)。
(val SWEEP-FAILED-LOG "worker: 掃除が失敗した")
;; 使われない repo の bare mirror を消した行の名(名 + 欄の形: mirror = mirrors/ の下の dir の名・unused-ms = 最後に使ってからの ms)。
(val MIRROR-SWEPT-LOG "worker: 使われない mirror を消した")
;; 鍵の表を読めず、mirror の名を決められないので mirror を消さなかった行の名(path = 鍵の表の file)。
(val MIRRORS-UNKEYED-LOG "worker: 鍵の表を読めない — mirror を消さない")
;; 使う root が無くなった共有の venv(か途中で止まった準備の作りかけ)を消した行の名(欄: venv = venvs/ の下の dir の名)。
(val VENV-SWEPT-LOG "worker: 使われない共有の venv を消した")
;; 共有の venv の作りかけの名の末尾(.<名>.making — env_translation の shared-of-venv)。
(val MAKING-SUFFIX ".making")
;; 消すと選んだ root を退ける脇の名の印(.<名>.swept.<時刻> — . で始まる名は完成品としても掃除の候補としても読まれない。worker が
;; 消しの途中で止まって残った脇の dir は、次の掃除の残りの片づけが消す)。
(val SWEPT-MARK ".swept.")
;; 先の組みを始めずに断った行の名(#3748 — #3713 の形 = 名 + 欄: key = root のキー・kind = 断りの種類〔EnvFailureKind の綴り〕・
;; free-bytes・min-free-bytes・root-bytes = root 1 つの見積もり・roots-bytes = roots の合計〔まだ数えていなければ -1〕・reclaimable-bytes・
;; cap-bytes・memory-current・memory-max〔測れなければ -1〕・peak-bytes = 組みの山の見積もり)。
(val WARM-REFUSED-LOG "worker: 先の組みを断った")
;; 固定を世代の間で知らせ合う file の dir の名(分け合う dir の下 — AL-D2g)。file 1 つが世代 1 つ: {"state" 世代の状態の dir "keys" 固定の
;; キーの列}。掃除は、状態の dir がまだ在る他の世代の固定も消さない。
(val PINS-DIR "root-pins")
;; 固定の file を書けなかった行の名(欄: path・detail — 掃除は止めない)。
(val PINS-UNWRITTEN-LOG "worker: 固定の file を書けない")
;; 先の組みの前に memory を測れなかった行の名(#3748 — 欄: key・reason = 訳)。断らずに組み、heartbeat の memoryUnmeasured に root のキーを載せる。
(val MEMORY-UNMEASURED-LOG "worker: 先の組みの memory を測れない")
;; 終わった準備の子の cgroup を消せなかった行の名(欄: key・group = 子の dir・detail = 止めの script の stderr)。
(val GROUP-UNCLOSED-LOG "worker: 準備の子の cgroup を消せない")
;; 消すと選んだ root の中の mount で置いた木を外せず、root を退けなかった行の名(欄: key・left = 外せなかった mount 点と訳)。
(val TREE-UNMOUNTED-LOG "worker: root の木の mount を外せない — root を消さずに残す")
;; 宣言がもう求めない root の準備を取り下げた行の名(欄: key・state = waiting〔待ちを捨てた〕か running〔準備中を group ごと止めた〕・pid)。
(val WITHDRAWN-LOG "worker: 宣言に無い版の準備を取り下げた")
;; 取り下げた準備の止めを OS が断った・止めても回収できなかった行の名(欄: key・pid・answer = StopProcess の答えの型 — 枠からは外す)。
(val WITHDRAW-UNSTOPPED-LOG "worker: 取り下げた準備を止め切れない — 枠から外す")
;; 準備の子の止めと消しを待つ秒の上限(止めの script は SIGKILL の後の退きを 5 秒まで待つ)。
(val CLOSE-TIMEOUT-SECONDS 10.0)
;; 準備の層の memory の上限で殺された準備を、失敗にせず待ちへ戻した行の名(欄: key・oom-kills = 準備の子の memory.events の oom_kill —
;; 層が空いてから 1 本だけで起こし直す)。
(val MEMORY-KILLED-LOG "worker: 準備が層の memory の上限で殺された — 層が空いてから 1 本で起こし直す")
;; 準備の層の空きが足りずに待っている準備が在る間、層を読み直す間隔(ms — 層の空きは worker の外の物〔keeper の版の準備〕の終わりでも
;; 戻り、その終わりは worker を起こさない)。
(val ROOM-RECHECK-MS 5000)


(defrecord EnvSettings
  "実行環境の root の置き場と準備の設定(worker の組み立ての入口 main が作る): state = worker の state の dir(準備の要求の置き場)・
   hy-command = 準備の process を起こす hy・platform = この worker の platform(準備の頼みに書く)・code-prepare = 焼く道具の file・
   repo-keys = 鍵の表の JSON の file(URL → deploy key — 表に無い URL は鍵なしで clone)・repo-access = 鍵の表を組み直す起動の script
   (準備の前ごとに ROLE=access で撃ち、表の file の今の値から JSON と git / ssh の設定を組み直す — 空 = 組み直さない)・
   uv = uv の命令・uv-cache = 準備の uv の子の
   cache の dir(UV_CACHE_DIR・prune もこの dir — 値は main の --uv-cache・起動の script が DOEFF_UV_CACHE_DIR を渡す・#3858)・
   roots-cap-bytes = roots の合計の上限(越えた時は固定されていない root を消す — #3732)・min-free-bytes = 共有の disk の空きの最低
   (割った時は固定されていない root を古い順に消し — #4051、戻るまでは準備を disk-full で断り、heartbeat で exhausted を名乗る)・limits = 準備の期限・max-parallel = 同時の準備の
   上限・tool = 準備の process の入口・cgroup-dir = worker の container の cgroup(v2)の dir(先の組みの前に memory.current と memory.max を
   読む — #3748)・code-store = source の中身で引く bytecode の保存先の dir(掃除が 7 日使われない entry を消す・None = 保存先を使わない
   設定 — 値は main の --code-store・起動の script が DOEFF_HY_CODE_STORE を渡す・#3858)・shared = 世代をまたいで分け合う dir(root の
   置き場 roots・固定の file・Python の置き場・Rust の wheel の保存先・mirror とその錠・wheel と root の錠 — 値は main の --shared-dir・
   None = state と同じ dir。同じ機体に同じ名の worker の 2 つの世代が並ぶ時、準備の要求は世代ごとの state に置き、root と重い cache を
   分け合う・AL-D2・AL-D2g)・prepare-procs = 準備の process を置く兄弟の cgroup(準備の層)の cgroup.procs(None = 置き直さない — 外側の
   job-cgroup-placer が jobs の層へ置く)。準備の層は機体の配備が準備のために取り置く memory の上限で、worker は走っている準備の分を
   jobs の上限から引く(worker/core/eviction_rules の prepare-reserve)。jobs の層で焼くと、動く job と memory を分け合い、焼く子が層の
   上限で殺されて準備が落ちた(2026-11-02 の node-d — jobs 896 MiB のうち動く job が約 450 MiB)。2 つの量の値は worker の
   起動の引数(main.hy の --env-roots-cap・--env-min-free — 既定は boot.sh)。prepare-layer-dir = 準備の process が置かれる cgroup の層の dir
   (先の組みの入口はこの層の memory で判じる — core/env_upkeep の warm-refusal。None = 層が無い機体・container の読みで判じる)・
   service-procs = 常駐の job(service)の root の準備(PrepareEnv の service)を置く service の兄弟の cgroup の cgroup.procs(準備の層が無い
   機体だけ使う・None = 置き直さない)。jobs の層は task の CPU の枠(機体の配備の cpu.max と cpu.idle)の下に在り、service の版の切り替えの
   準備(約 1 分の CPU)が task と枠を分け合うと 6 分を越えた。service の root の準備の process は nice 10 で起こす(SCHED_IDLE に
   しない — lowered-priority-argv。service の兄弟の中で、同じ core の動いている service には nice の重みで譲る)。"
  (#^ str state)
  (#^ str hy-command)
  (#^ str platform)
  (#^ str code-prepare)
  (#^ int roots-cap-bytes)
  (#^ str uv-cache)
  (setv #^ str repo-keys "")
  (setv #^ str repo-access "")
  (setv #^ str uv "uv")
  (setv #^ int min-free-bytes 0)
  (setv #^ PrepareLimits limits (PrepareLimits))
  (setv #^ int max-parallel 2)
  (setv #^ str tool ENV-TOOL)
  (setv #^ str cgroup-dir "/sys/fs/cgroup")
  (setv #^ (| str None) code-store None)
  (setv #^ (| str None) shared None)
  (setv #^ (| str None) prepare-procs None)
  (setv #^ (| str None) prepare-layer-dir None)
  (setv #^ (| str None) service-procs None)
  ;; root の worker の外の使い手の読み(掃除の選びの拍 — root-users): proc-dir = 走っている process を読む /proc の置き場・link-dirs =
  ;; 下に置いた symlink の先の root を消さない dir の列(機体の配備が置く設定の dir の木 — 値は main の --root-link-dirs・空 = 読まない)。
  (setv #^ str proc-dir "/proc")
  (setv #^ (get tuple #(str ...)) link-dirs #())
  ;; repo の木を読み専用の mount で置く・外す命令の雛形(空 = 置かない・外さない — 値は main の --tree-mount・--tree-unmount、起動の
  ;; script の WORKER_TREE_MOUNT・WORKER_TREE_UNMOUNT。準備の process へそのまま渡す — env_translation の頭の註)と、掃除が root を退ける
  ;; 前に root の下の mount 点を読む mount の表(この process の mountinfo)。
  (setv #^ str tree-mount "")
  (setv #^ str tree-unmount "")
  (setv #^ str mount-table "/proc/self/mountinfo"))


(defrecord PendingEnv
  "走っている準備 1 本の記録: pid = 準備の子・started-ms = 起こした時刻・result = 答えの file・progress = 進みの印の file・
   warm = 先読みの準備か(job がその root を求めたら job の準備へ上げる)・memory = 層の読みを準備の process へ渡す file・sample = 組みの
   置かれる層の回収できない使いの、起こす前の読みと準備の間の最大(層の無い・読めない機体は None — sample-layers)・group = 準備の層の
   下のこの準備の子の dir(層が無い機体は None — core/job_cgroup の「準備ごとの子」)・runtime-env と compile-jobs = 頼み(層の memory の
   上限で殺された時に待ちへ戻す)・need = 起こした時に層の空きから取り置いた見込みの山(byte — 層で絞らない worker は 0)・alone = 1 本
   だけで起こした準備か(層の memory の上限で殺されて起こし直した物)・service = 常駐の job の root の準備か(PrepareEnv の service)。"
  (#^ int pid)
  (#^ int started-ms)
  (#^ str result)
  (#^ str progress)
  (#^ bool warm)
  (setv #^ str memory "")
  (setv #^ (| LayerSample None) sample None)
  (setv #^ (| str None) group None)
  (setv #^ str runtime-env "")
  (setv #^ (| int None) compile-jobs None)
  (setv #^ int need 0)
  (setv #^ bool alone False)
  (setv #^ bool service False))


(defrecord WaitingEnv
  "起こすのを待っている準備 1 本の頼み(待ちの記録の値 — キー → この record): runtime-env = 宣言の JSON の文字列・compile-jobs = bytecode を
   焼く道具の並べる数(None = 道具の既定 — PrepareEnv と同じ・2026-10-08)・warm = 先読みの準備か・alone = 1 本だけで起こし直す準備か
   (準備の層の memory の上限で殺された準備 — env_rules の launch-order)・service = 常駐の job の root の準備か(PrepareEnv の service)。"
  (#^ str runtime-env)
  (#^ (| int None) compile-jobs)
  (#^ bool warm)
  (setv #^ bool alone False)
  (setv #^ bool service False))


(defk roots-dir [settings]
  {:pre [(: settings EnvSettings)] :post [(: % str)]}
  "root の置き場の dir を返すため — 分け合う dir(無ければ state)の roots。同じ機体に同じ名の worker の 2 つの世代が並ぶ時、新しい世代は
   前の世代の準備した root をそのまま使う(AL-D2g — 世代ごとの state に置くと、入れ替えのたびに全 root を準備し直した)。"
  (+ (or settings.shared settings.state) "/roots"))


(defk env-root [settings key]
  {:pre [(: settings EnvSettings) (: key str)] :post [(: % str)]}
  "env のキー(env-<キー>)の root の path を返すため。"
  (<- roots str (roots-dir settings))
  (+ roots "/" (cut key (len ENV-KEY-PREFIX) None)))


(defk read-marker [root]
  {:pre [(: root str)] :post [(: % (| dict None))]}
  "root の完成マーカーの中身を返すため(無い・読めなければ None)。"
  (<- text (ReadText (+ root "/" ENV-MARKER)))
  (if (isinstance text str)
      (try (json.loads text) (except [ValueError] None))
      None))


(defk root-entry-place [root]
  {:pre [(: root str)] :post [(: % (| str None))]}
  "root へ送る子の入口と待ちの子の名を選ぶため、root の完成の印から子の入口の置き場を読む(起こす宿・入口の
   確かめ・待ちの子の宿が読む。印の中身の読みは launch の entry-place-of-marker)。"
  (<- text (ReadText (+ root "/" ENV-MARKER)))
  (<- place (| str None) (entry-place-of-marker (if (isinstance text str) text None)))
  place)


(defk pycache-targets [aside]
  {:pre [(: aside tuple)] :post [(: % tuple)]}
  "脇へ退けた root の .pyc の置き場が RAM の dir の下の dir への symlink なら、その先の dir を消す物として並べるため(root の dir を
   消しても symlink の先は残る — env_translation の pycache-place)。置き場が root の中の dir・無い root は何も足さない。"
  (var found #())
  (for [root aside]
    (val place (+ root "/" ROOT-PYCACHE))
    (<- link (| PathStat FileFailed) (StatPath place :follow-symlinks False))
    (when (and (isinstance link PathStat) (= link.kind PathKind.SYMLINK))
      (<- seen (| PathStat FileFailed) (StatPath place))
      (when (and (isinstance seen PathStat) (= seen.kind PathKind.DIRECTORY))
        (:= found (+ found #(seen.real-path))))))
  found)


(defk root-venv-path [root]
  {:pre [(: root str)] :post [(: % str)]}
  "root へ送る子・待ちの子・入口の検めが引く root の venv の path を選ぶため、root の完成の印から読む(起こす宿・入口の確かめ・待ちの子の
   宿が読む。印の中身の読みは launch の venv-of-marker — 欄の無い前の形の root は project の木の中の venv)。"
  (<- text (ReadText (+ root "/" ENV-MARKER)))
  (<- venv str (venv-of-marker root (if (isinstance text str) text None)))
  venv)


(defk read-answer [path]
  {:pre [(: path str)] :post [(: % (| EnvFailure ReadyAnswer None))]}
  "準備の process が書いた答えの file を読むため(中身の読みは env_rules の answer-of-text)。file が無い・読めない(FileFailed)=
   答えをまだ書いていない(None)。準備の process は答えを別名に書いてから置き換えるので、書きかけは読まない。"
  (<- text (ReadText path))
  (match text
    (str) (do (<- answer (| EnvFailure ReadyAnswer) (answer-of-text text))
              answer)
    _ None))


(defk root-dirs [settings]
  {:pre [(: settings EnvSettings)] :post [(: % tuple)]}
  "root の置き場の直下の dir の名(. で始まる名を除く・名の順)を返すため。"
  (<- roots str (roots-dir settings))
  (<- entries (ListDirectory roots))
  (if (isinstance entries FileFailed)
      #()
      (tuple (gfor e entries :if (and (= e.kind PathKind.DIRECTORY) (not (.startswith e.name "."))) e.name))))


(defk known-roots [settings]
  {:pre [(: settings EnvSettings)] :post [(: % tuple)] :tags {:context "worker" :role "protocol" :spells "json"}}
  "完成した root の列(木を写す元の候補)を、頼みの JSON の形 {\"env\" 宣言 \"root\" path \"platform\" マーカーの platform \"madeMs\" 完成の時刻
   \"hyVersion\" マーカーの Hy の compiler の版} で返すため。写し元は repo ごとに、同じ repo を持つ root のうち完成の時刻が最も新しい物
   (#3677)。完成の時刻 = 完成マーカーの mtime(掃除の root-infos と同じ読み)。マーカーを読めても時刻を読めない root(読む間に掃除で
   消えた)は完成した root に数えない。Hy の版は報告の値で(#3706)、完成した root に数えるかには使わない — 欄の無い前の印の root は null で
   列に入る。"
  (<- names tuple (root-dirs settings))
  (<- roots str (roots-dir settings))
  (var known #())
  (for [name names]
    (val root (+ roots "/" name))
    (<- marker (read-marker root))
    (<- made (| int None) (modified-ms (+ root "/" ENV-MARKER)))
    (when (and (is-not marker None) (is-not made None))
      (:= known (+ known #({"env" (get marker "env") "root" root "platform" (.get marker "platform") "madeMs" made
                            "hyVersion" (.get marker "hyVersion")})))))
  known)


;; 鍵の表を組み直す子の上限の秒(表の行ごとに printf を数回撃つだけ — 届かなければ前の表のまま準備する)。
(val REPO-ACCESS-TIMEOUT 30.0)


(defk refreshed-repo-access [settings]
  {:pre [(: settings EnvSettings)] :post [(: % None)]}
  "準備の process を起こす前に、鍵の表をその時の値で組み直すため(起動し直さずに表の変更を読む)。表の file
   (WORKER_REPOS_FILE)の今の値から、起動の script の ROLE=access が鍵の表の JSON と git / ssh の設定を別名に書いてから置き換える。
   組み直せない(鍵の file が無い・形の違う url・時間切れ)時は、置き場の file は前の値のまま残るので、断りを log に 1 行書いて前の表で
   準備する(準備は止めない)。repo-access が空の worker(表を env だけで受ける)は何もしない。"
  (when (not settings.repo-access)
    (return None))
  (<- outcome ProcessOutcome (RunProcess :argv #("sh" settings.repo-access) :env #((EnvEntry :name "ROLE" :value "access"))
                                         :env-mode EnvMode.EXTEND :timeout REPO-ACCESS-TIMEOUT))
  (when (!= outcome.exit-code 0)
    (<- (slog "worker: 鍵の表を組み直せない — 前の表のまま準備する" :exit-code outcome.exit-code
              :detail (cut (.strip (or outcome.stderr outcome.start-error)) -300 None))))
  None)


(defk launch-prepare [settings key runtime-env compile-jobs warm [need 0] [alone False] [service False]]
  {:pre [(: settings EnvSettings) (: key str) (: runtime-env str) (: compile-jobs (| int None)) (: warm bool) (: need int) (: alone bool)
         (: service bool)]
   :post [(: % PendingEnv)]}
  "root の準備の process を 1 本起こして記録を返すため。マーカーの無い root(途中で止まった準備)は、準備の process がキーごとの錠を
   取ってから脇へ退ける(AL-D2g — root の置き場を分け合う他の世代がそのキーを準備している間に、ここで退けるとその準備を壊す)。
   compile-jobs = 焼く道具の並べる数(頼みの JSON の compileJobs に書く)・need = 層の空きから取り置く見込みの山・alone = 1 本だけで
   起こす準備か(記録に残す — PendingEnv)・service = 常駐の job の root の準備か(準備の層が無ければ service の兄弟の cgroup に置く)。"
  (<- root str (env-root settings key))
  (<- now-ms int (now-epoch-ms))
  (val requests (+ settings.state "/env-requests"))
  (<- (file-done (MakeDirectory requests)))
  (val declared (json.loads runtime-env))
  (val request (+ requests "/" key ".json"))
  (val result (+ requests "/" key ".result.json"))
  (val progress (+ requests "/" key ".progress"))
  (val log (+ requests "/" key ".log"))
  (val memory (+ requests "/" key ".memory"))
  (<- (RemoveTree result))     ; 無い file の断りは捨てる
  (<- (RemoveTree progress))
  (<- (RemoveTree memory))
  ;; 組みの山の元(memory.peak の無い kernel — sample-layers): 起こす前の層の回収できない使い。
  (<- base (| int None) (layer-held settings))
  (<- known tuple (known-roots settings))
  (<- body dict (prepare-request declared (cut key (len ENV-KEY-PREFIX) None) settings.platform root known settings.min-free-bytes
                                 compile-jobs))
  (<- (file-done (WriteText request (json.dumps body :ensure-ascii False))))
  (<- (refreshed-repo-access settings))
  (<- argv tuple (prepare-argv settings.hy-command settings.tool request result settings.state (or settings.shared settings.state)
                               settings.uv-cache settings.repo-keys
                               settings.code-prepare settings.uv progress settings.platform memory
                               :tree-mount settings.tree-mount :tree-unmount settings.tree-unmount :service service))
  ;; 準備の層が在れば、準備の process(と、それが起こす git・uv・焼く道具の子)を層の下のこの準備の子へ置く(EnvSettings の prepare-procs の
  ;; 註・core/job_cgroup の頭の註の「準備ごとの子」— OOM kill は木を丸ごと止め、終わりに closed-group が残りを止める)。
  (var placed argv)
  (var group None)
  (when (is-not settings.prepare-procs None)
    (<- dir str (prepare-group-dir settings.prepare-procs settings.state key))
    (<- wrapped tuple (grouped-argv dir argv))
    (:= group dir)
    (:= placed wrapped))
  ;; 準備の層が無い機体の service の root の準備は、service の兄弟の cgroup に置く(EnvSettings の service-procs の註 — 外側の
  ;; job-cgroup-placer は包んだ argv を包み直さない)。
  (when (and (is settings.prepare-procs None) service (is-not settings.service-procs None))
    (<- moved tuple (placed-argv settings.service-procs argv))
    (:= placed moved))
  ;; 子は worker の環境を継ぐ(env = None)。出力は標準出力と標準エラーを同じ log の末尾へ。準備は自分の process group で起こし、止め
  ;; (期限・取り下げ — StopProcess)は group へ送り、終わりの回収は group の残り(git・uv・焼く道具の子)も止める(reap-group)。頭の
  ;; pid だけを止めると、準備の層の無い機体(closed-group が何もしない)で子が残り、CPU と memory を持ち続けた(2026-11-27 の zeus-native)。
  (<- started (StartProcess :argv placed :stdout-path log :stderr-path log :process-group True :reap-group True))
  (when (isinstance started ProcessNotStarted)
    (raise (OSError started.detail)))
  (PendingEnv :pid started.pid :started-ms now-ms :result result :progress progress :warm warm :memory memory :group group
              :sample (if (is base None) None (LayerSample :base base :peak base))
              :runtime-env runtime-env :compile-jobs compile-jobs :need need :alone alone :service service))


(defk group-oom-kills [group]
  {:pre [(: group (| str None))] :post [(: % int)]}
  "準備の子 group(None = 準備の層が無い)の memory.events の oom_kill を読むため(子を消す前に読む — 子の下の process が memory の上限で
   殺された数。読めなければ 0)。"
  (when (is group None)
    (return 0))
  (<- text (ReadText (+ group "/memory.events")))
  (<- kills int (oom-kills-of (if (isinstance text str) text "")))
  kills)


(defk closed-group [key group]
  {:pre [(: key str) (: group (| str None))] :post [(: % None)]}
  "準備の頭が終わった(か止めた)準備 key の子 group(None = 準備の層が無い — 子を作っていない)の残りの process を止め、空になった子を
   消すため(core/job_cgroup の CLOSE-SCRIPT — 準備の単位より長く生きる process を残さない)。消せなければ log に名指す(次に同じキーを
   起こす時に GROUP-SCRIPT が止めて消し直す)。"
  (when (is group None)
    (return None))
  (<- argv tuple (closing-argv group))
  (<- closed ProcessOutcome (RunProcess :argv argv :timeout CLOSE-TIMEOUT-SECONDS))
  (when (or (not closed.started) (!= closed.exit-code 0))
    (<- (slog GROUP-UNCLOSED-LOG :level "warning" :key key :group group
              :detail (cut (.strip (or closed.stderr closed.start-error "")) -300 None))))
  None)


(defk layer-held [settings]
  {:pre [(: settings EnvSettings)] :post [(: % (| int None))]}
  "組みの置かれる cgroup の層(prepare-layer-dir)の回収できない使い(byte — unreclaimable-of)を読むため。層の無い機体・file が読めない・
   中身が数でない時は None。"
  (when (is settings.prepare-layer-dir None)
    (return None))
  (<- current (ReadText (+ settings.prepare-layer-dir "/memory.current")))
  (<- stat (ReadText (+ settings.prepare-layer-dir "/memory.stat")))
  (when (not (and (isinstance current str) (isinstance stat str) (.isdigit (.strip current))))
    (return None))
  (try
    (<- held int (unreclaimable-of (int (.strip current)) stat))
    (except [ValueError]
      (return None)))
  held)


(defk sample-layers [settings pending]
  {:pre [(: settings EnvSettings) (: pending dict)] :post [(: % dict)]}
  "走っている準備の組みの山を、memory.peak の無い kernel(5.19 より前 — node-d〜g の 5.15)でも測るため: 拍ごとに組みの置かれる層の
   回収できない使いを 1 度読み、準備ごとの最大を上げ、上がった準備の memory の file(layer-sample->json)を置き換えで書く。準備の
   process は完成の印を書く前にこの file を読み、memory.peak を読めない時の組みの山(最大 − 起こす前の読み)にする(env_prepare の
   build-memory-of)。層は同時に走る準備と待ちの子で分け合うので、山はその間の層の上がり(組みが足した量の上の端)。答え = 記録を
   上げた準備中の表。"
  (when (not pending)
    (return pending))
  (<- now (| int None) (layer-held settings))
  (var running pending)
  (for [#(key p) (.items pending)]
    (<- raised (| LayerSample None) (sampled-layer p.sample now))
    (when (and (is-not raised None) (!= raised p.sample))
      (<- body dict (layer-sample->json raised))
      ;; 書けなくても準備は止めない — 準備の process が前の中身か無い file を読み、測れなかった(None)側になる。
      (<- (WriteText p.memory (json.dumps body) :replace True))
      (:= running (| running {key (replace p :sample raised)}))))
  running)


(defk progressed-ms [pending]
  {:pre [(: pending PendingEnv)] :post [(: % int)]}
  "準備の最後の進み(進みの印の時刻 — 準備の process は処理ステージの頭と、bytecode の処理ステージの中の repo の木ごとに印を触る・
   印が無ければ起こした時刻)を返すため。"
  (<- seen (StatPath pending.progress))
  (if (or (isinstance seen FileFailed) (!= seen.kind PathKind.FILE))
      pending.started-ms
      (max pending.started-ms (int (* 1000 seen.modified)))))


(defk read-text-or-empty [path]
  {:pre [(: path str)] :post [(: % str)]}
  "止めた準備の進みの印と log の中身を失敗の文へ載せるため読む(無い・読めない file は空 — 理由を足すだけで、読めなくても止めは進める)。"
  (<- read (ReadText path))
  (if (isinstance read str) read ""))


(defk ready-views [settings busy]
  {:pre [(: settings EnvSettings) (: busy frozenset)] :post [(: % tuple)]}
  "完成マーカーの在る root の観測(READY)を返すため(busy = 準備中か失敗の記録の在るキー — 除く)。"
  (<- names tuple (root-dirs settings))
  (<- roots str (roots-dir settings))
  (var views #())
  (for [name names]
    (val key (+ ENV-KEY-PREFIX name))
    (when (not-in key busy)
      (val root (+ roots "/" name))
      (<- marker (read-marker root))
      (when (is-not marker None)
        (:= views (+ views #((CodeView key CodeState.READY :path root)))))))
  views)


(defk disk-free [settings]
  {:pre [(: settings EnvSettings)] :post [(: % int)]}
  "root の置き場の在る共有の disk の空き(byte)を返すため(heartbeat の名乗り・掃除の行・prune の判じが読む)。"
  (<- (file-done (MakeDirectory settings.state)))
  (<- usage (file-done (ReadDiskUsage settings.state)))
  usage.free)


(defk ready-keys [views]
  {:pre [(: views (| tuple None))] :post [(: % frozenset)]}
  "最後の観測(ObserveEnvs)の完成した root のキーの集合を返すため(まだ観測していなければ空)— 掃除の数えを起こすかの比べ(#3732)。"
  (frozenset (gfor view (or views #()) :if (= view.state CodeState.READY) view.revision)))


(defk ready-dependencies [settings views known]
  {:pre [(: settings EnvSettings) (: views (| tuple None)) (: known dict)] :post [(: % dict)]}
  "最後の観測の完成した root の依存のキー(dependency-key — heartbeat の readyDeps で名乗り、coordinator が温める表の行の依存の部分の揃いを
   照らすため)を、root のキー(env-<キー>)→ 依存のキーの dict で返す。known = 前の拍までに読んだ dict(完成した root の印は変わらないので、
   新しく完成した root の印だけを読む)。印を読めない・宣言の形が違う root は入れない(次の拍で読み直す)。"
  (var out {})
  (<- ready frozenset (ready-keys views))
  (for [revision (sorted ready)]
    (if (in revision known)
        (:= out (| out {revision (get known revision)}))
        (do (<- root str (env-root settings revision))
            (<- marker (| dict None) (read-marker root))
            (when (and (is-not marker None) (isinstance (.get marker "env") dict))
              (<- declared (| RuntimeEnv None) (declared-env-or-none (get marker "env")))
              (when (is-not declared None)
                (<- dependency str (dependency-key declared settings.platform))
                (:= out (| out {revision dependency})))))))
  out)


(defk declared-env-or-none [value]
  {:pre [(: value dict)] :post [(: % (| RuntimeEnv None))]}
  "完成の印の宣言の JSON を宣言に戻すため(形の違う印は None — 依存のキーを名乗らないだけで、root の観測は止めない)。"
  (try
    (<- env RuntimeEnv (runtime-env-of-json value))
    env
    (except [RuntimeEnvInvalid] None)))


(defk modified-ms [path]
  {:pre [(: path str)] :post [(: % (| int None))]}
  "path の mtime(epoch ミリ秒)を返すため(無ければ None)。"
  (<- seen (StatPath path))
  (if (or (isinstance seen FileFailed) (= seen.kind PathKind.MISSING)) None (int (* 1000 seen.modified))))


(defrecord MeasuredRoots
  "掃除の数え(ループの外の task)の答え: infos = root ごとの観測(大きさは MeasureTree で数えた byte か、前の数えから使い回した byte)・
   walked = この数えで木を歩いた(MeasureTree を呼んだ)root の数(掃除の頭の行の欄)・free = 数えの終わりに読んだ共有の disk の空き(byte)。"
  (#^ (get tuple #(RootInfo ...)) infos)
  (#^ int walked)
  (setv #^ int free 0))


(defk root-infos [settings known]
  {:pre [(: settings EnvSettings) (: known tuple)] :post [(: % MeasuredRoots)]}
  "掃除の候補(roots の直下の dir)を返すため。worker が作った root = キーの形の名で完成マーカーを持つ dir。大きさは、前の数え(known —
   RootInfo の列)と完成の時刻・最後に使った時刻が同じ root は使い回し(env_upkeep の kept-bytes)、それ以外の root だけ木を歩いて数える
   (全 root を掃除のたびに歩くと node の共有の disk の枠を取り合い、worker の本体の thread が block 層で待った)。"
  (<- names tuple (root-dirs settings))
  (<- roots str (roots-dir settings))
  (var infos #())
  (var walked 0)
  (for [name names]
    (val root (+ roots "/" name))
    (val key (+ ENV-KEY-PREFIX name))
    (<- marker (read-marker root))
    (val owned (and (is-not marker None) (bool (ROOT-NAME-PATTERN.fullmatch name))))
    (var made 0)
    (var size 0)
    (var project "")
    (var peak None)
    (when owned
      (<- marker-ms (modified-ms (+ root "/" ENV-MARKER)))
      (:= made (or marker-ms 0)))
    (<- used-ms (modified-ms (+ root "/.last-used")))
    (val used (if (is-not used-ms None) used-ms made))
    (when owned
      (<- kept (| int None) (kept-bytes known key made used))
      (if (is-not kept None)
          (:= size kept)
          (do (<- measured (MeasureTree root))
              (:= size (if (isinstance measured int) measured 0))
              (:= walked (+ walked 1))))
      (<- named str (root-project marker))
      (:= project named)
      ;; 組みの山の memory(印の buildMemoryBytes — 先の組みの前の memory の見積もり・#3748)。欄の無い前の印・null は None。
      (val raw (.get marker "buildMemoryBytes"))
      (:= peak (match raw
                 (bool) None
                 (int) raw
                 _ None)))
    (:= infos (+ infos #((RootInfo :key key :project project :made-ms made :last-used-ms used :bytes size
                                   :owned owned :build-memory-bytes peak)))))
  (MeasuredRoots :infos infos :walked walked))


(defrecord RemovedRoots
  "掃除の消し(ループの外の task — removing-leftovers)の答え: paths = 消した dir(脇へ退けた root・途中で止まった準備の残り・7 日使われない
   wheel・使われない mirror)。"
  (#^ (get tuple #(str ...)) paths))


(defrecord SweepFailed
  "掃除のループの外の task が例外で落ちた結末(CompletePromise で周期へ値として返す — FailPromise で周期の Program を終わらせない):
   step = 落ちた片づけの名・detail = 失敗の訳(例外の名と文の 1 行)。"
  (#^ str step)
  (#^ str detail))


(defrecord SweepPinned
  "固定の file の書き(ループの外の task — pinning-roots)が通った結末。")


(defrecord SweepPinning
  "走っている固定の file の書き: done = 答え(SweepPinned か SweepFailed)を受ける Promise・started-ms = 始めた時刻。"
  (#^ Promise done)
  (#^ int started-ms))


(defrecord SweepMeasuring
  "走っている掃除の数え: done = 答え(MeasuredRoots か SweepFailed)を受ける Promise・started-ms = 掃除を始めた時刻・ready = 数えを始めた拍の
   完成した root のキーの集合(数えの結び RootsTally に載せる — #3732)。"
  (#^ Promise done)
  (#^ int started-ms)
  (#^ (get frozenset str) ready))


(defrecord SweepRemoving
  "走っている掃除の選び・退け・消し・prune: done = 答え(SweepRemoved か SweepFailed)を受ける Promise・started-ms = 掃除を始めた時刻(数えの始め)。"
  (#^ Promise done)
  (#^ int started-ms))


(defrecord PinRecord
  "他の世代の固定の file 1 つの読み: path = file・state = その世代の状態の dir・keys = 固定のキー・alive = 状態の dir が在り、分け合う
   dir そのものでないか(無ければその世代は終わり、起動の script が dir を消した — 固定に数えず、掃除の残りの片づけが file を消す。
   分け合う dir を状態の dir と書いた file は、世代ごとの状態の dir の前の置き方の世代の物で、その dir は消えないので終わりを示せない)。"
  (#^ str path)
  (#^ str state)
  (#^ (get frozenset str) keys)
  (#^ bool alive))


(defk pins-dir [settings]
  {:pre [(: settings EnvSettings)] :post [(: % str)]}
  "固定を世代の間で知らせ合う file の dir を返すため(root の置き場と同じ分け合う dir の下)。"
  (+ (or settings.shared settings.state) "/" PINS-DIR))


(defk own-pin-file [settings]
  {:pre [(: settings EnvSettings)] :post [(: % str)]}
  "この世代の固定の file の path を返すため(名 = 状態の dir の sha256 の頭 16 字 — 世代ごとに違い、同じ世代の起き直しでは同じ)。"
  (<- place str (pins-dir settings))
  (+ place "/" (cut (.hexdigest (hashlib.sha256 (.encode settings.state))) 0 16) ".json"))


(defk wrote-pins [settings pinned]
  {:pre [(: settings EnvSettings) (: pinned frozenset)] :post [(: % None)] :tags {:context "worker" :role "protocol" :spells "json"}}
  "この世代の固定の集合を固定の file へ置き換えで書くため(root の置き場を分け合う他の世代の掃除が読む — AL-D2g)。書けなければ 1 行
   (PINS-UNWRITTEN-LOG)出して続ける(掃除は止めない)。"
  (<- place str (pins-dir settings))
  (<- (MakeDirectory place))
  (<- path str (own-pin-file settings))
  (<- written (WriteText path (json.dumps {"state" settings.state "keys" (sorted pinned)}) :replace True))
  (when (isinstance written FileFailed)
    (<- (slog PINS-UNWRITTEN-LOG :path path :detail written.detail)))
  None)


(defk pin-of-text [text]
  {:pre [(: text str)] :post [(: % (| tuple None))] :tags {:context "worker" :role "protocol" :reads "json"}}
  "固定の file の中身を #(状態の dir 固定のキーの frozenset) にするため(形の読めない中身は None)。"
  (val data (try (json.loads text) (except [ValueError] None)))
  (match data
    {"state" (str) "keys" (list)} #((get data "state") (frozenset (gfor k (get data "keys") :if (isinstance k str) k)))
    _ None))


(defk pin-records [settings]
  {:pre [(: settings EnvSettings)] :post [(: % tuple)]}
  "他の世代の固定の file を読むため(自分の file・読めない file は除く)。答え = PinRecord の列。"
  (<- place str (pins-dir settings))
  (<- own str (own-pin-file settings))
  (<- entries (ListDirectory place))
  (var records #())
  (when (not (isinstance entries FileFailed))
    (for [entry entries]
      (val path (+ place "/" entry.name))
      (when (and (= entry.kind PathKind.FILE) (.endswith entry.name ".json") (!= path own))
        (<- text (ReadText path))
        (when (isinstance text str)
          (<- read (| tuple None) (pin-of-text text))
          (when (is-not read None)
            (val state (get read 0))
            (val keys (get read 1))
            (<- seen (StatPath state))
            ;; 状態の dir を分け合う dir そのもの(世代ごとの状態の dir を持つ前の置き方)と書いた file は、終わった世代の物として読む — その
            ;; dir は世代が終わっても消えないので、在るかで読むと固定が残り続ける(2026-11-16 に k3s の 4 台で 10-26 の file が root 2 本・
            ;; 1.21 GB を守り続け、掃除の候補が 0 本になって先の組みの断りの手前に在った)。
            (val shared-place (.rstrip (or settings.shared settings.state) "/"))
            (val alive (and (not (isinstance seen FileFailed)) (!= seen.kind PathKind.MISSING) (!= (.rstrip state "/") shared-place)))
            (:= records (+ records #((PinRecord :path path :state state :keys keys :alive alive)))))))))
  records)


(defk others-pins [settings]
  {:pre [(: settings EnvSettings)] :post [(: % frozenset)]}
  "まだ走っている他の世代(状態の dir が在る)の固定のキーの集合を返すため(AL-D2g — 掃除が他の世代の使う root を退けない)。"
  (<- records tuple (pin-records settings))
  (frozenset (gfor r records :if r.alive k r.keys k)))


(defrecord PruneState
  "uv の cache の prune の記録: pid = 走っている prune の子(None = 走っていない)・started-ms = 最後に起こした時刻(0 = まだ起こしていない)。"
  (setv #^ (| int None) pid None)
  (setv #^ int started-ms 0))


(defrecord SweepRemoved
  "掃除の選び・退け・残りの片づけ・prune(ループの外の task — removing-sweep)の結末: keys = 脇へ退けた root のキー・
   paths = 消した path の列・prune = 次の PruneState・failures = 途中で落ちた片づけの失敗の列(全部通れば空)。"
  (#^ (get tuple #(str ...)) keys)
  (#^ (get tuple #(str ...)) paths)
  (#^ PruneState prune)
  (setv #^ (get tuple #(SweepFailed ...)) failures #()))


(defk sweep-aside-roots [settings]
  {:pre [(: settings EnvSettings)] :post [(: % tuple)]}
  "脇へ退けた root(.<名>.swept.<時刻>)と途中で止まった準備の残り(.<名>.broken.<時刻>)と、その RAM の .pyc の置き場(symlink の先)を消し、
   消した path の列を返すため。"
  (<- place str (roots-dir settings))
  (<- roots (ListDirectory place))
  (val aside (if (isinstance roots FileFailed)
                 #()
                 (tuple (gfor entry roots :if (and (.startswith entry.name ".") (or (in ".broken." entry.name) (in SWEPT-MARK entry.name)))
                              (+ place "/" entry.name)))))
  (<- placed tuple (pycache-targets aside))
  (val doomed (+ placed aside))
  (for [target doomed]
    (<- (RemoveTree target)))
  doomed)


(defk sweep-stale-wheels [settings now-ms]
  {:pre [(: settings EnvSettings) (: now-ms int)] :post [(: % tuple)]}
  "7 日使われない native の wheel(build の口の保存先)を消し、消した path の列を返すため。"
  (val root (wheels-root (or settings.shared settings.state)))
  (<- wheels (ListDirectory root))
  (var stale #())
  (when (not (isinstance wheels FileFailed))
    (for [entry wheels]
      (when (= entry.kind PathKind.DIRECTORY)
        (val path (+ root "/" entry.name))
        (<- at (modified-ms path))
        (when (and (is-not at None) (> (- now-ms at) (* 1000 WHEEL-UNUSED-SECONDS)))
          (:= stale (+ stale #(path)))))))
  (for [target stale]
    (<- (RemoveTree target)))
  stale)


(defk sweep-code-store [settings now-ms]
  {:pre [(: settings EnvSettings) (: now-ms int)] :post [(: % tuple)]}
  "7 日使われない bytecode の保存先の entry と空の dir(unused-store-entries)を消し、消した path の列を返すため。"
  (<- unused tuple (unused-store-entries settings.code-store now-ms))
  (for [target unused]
    (<- (RemoveTree target)))
  unused)


(defk sweep-ended-pins [settings]
  {:pre [(: settings EnvSettings)] :post [(: % tuple)]}
  "終わった世代(状態の dir が無い)の固定の file(AL-D2g)を消し、消した path の列を返すため。"
  (<- pins tuple (pin-records settings))
  (val ended (tuple (gfor r pins :if (not r.alive) r.path)))
  (for [target ended]
    (<- (RemoveTree target)))
  ended)


(defk sweep-mirrors [settings now-ms]
  {:pre [(: settings EnvSettings) (: now-ms int)] :post [(: % tuple)]}
  "root の宣言が指さず 7 日使われない repo の bare mirror(unused-mirrors)を消し、消した path の列を返すため。"
  (<- pins tuple (pin-records settings))
  (<- mirrors tuple (unused-mirrors settings pins now-ms))
  mirrors)


(defk sweep-leftovers [settings now-ms]
  {:pre [(: settings EnvSettings) (: now-ms int)] :post [(: % tuple)]}
  "脇の dir — 消すと選んで退けた root(.<名>.swept.<時刻>)と途中で止まった準備の残り(.<名>.broken.<時刻>)— と、7 日使われない native の
   wheel(build の口の保存先 — 口が使うたびに dir の中の印の file を置き換えて dir の時刻を進める)と、7 日使われない bytecode の
   保存先の entry(使うたびに entry の時刻を進める — doeff-hy の code_store・書きかけで残った一時の file も同じ)と中が全部 7 日動いて
   いない保存先の dir(unused-store-names)と、終わった世代の固定の
   file(AL-D2g)と、root の宣言が指さず 7 日使われない repo の bare mirror(unused-mirrors)と、使う root が無くなった共有の venv
   (unused-venvs)を消し、消した path の列を返すため。"
  (<- aside tuple (sweep-aside-roots settings))
  (<- wheels tuple (sweep-stale-wheels settings now-ms))
  (<- store tuple (sweep-code-store settings now-ms))
  (<- ended tuple (sweep-ended-pins settings))
  (<- mirrors tuple (sweep-mirrors settings now-ms))
  (<- venvs tuple (unused-venvs settings))
  (+ aside wheels store ended mirrors venvs))


(defk venv-users [settings]
  {:pre [(: settings EnvSettings)] :post [(: % frozenset)]}
  "置き場の root(. で始まらない dir — 準備中の root も)の venv が使う共有の venv の実の path の集合を返すため(薄い venv の bin は共有の
   venv の bin への symlink — env_translation の thin-venv)。"
  (<- names tuple (root-dirs settings))
  (<- roots str (roots-dir settings))
  (var used (frozenset))
  (for [name names]
    (<- venv str (root-venv (+ roots "/" name)))
    (val bin (+ venv "/bin"))
    (<- link (| PathStat FileFailed) (StatPath bin :follow-symlinks False))
    (when (and (isinstance link PathStat) (= link.kind PathKind.SYMLINK))
      (<- seen (| PathStat FileFailed) (StatPath bin))
      (when (isinstance seen PathStat)
        (:= used (| used (frozenset #((posixpath.dirname seen.real-path))))))))
  used)


(defk unused-venvs [settings]
  {:pre [(: settings EnvSettings)] :post [(: % tuple)]}
  "共有の venv の置き場の持ち主として、使う root が無くなった共有の venv と、途中で止まった準備が残した作りかけ(.<名>.making)を消し、
   消した path の列を返すため。どちらも共有の venv の錠(env_translation の shared-venv-lock — 準備が共有の venv を置き・薄い venv を root に
   置く間に持つ)を待たずに取れた時だけ、錠の中で root の使い(venv-users)を読み直して消す — 錠を取られている物(準備の最中)は次の
   掃除へ回す。錠を取れた時の作りかけは、置いていた準備がもう居ない残り。"
  (val shared (or settings.shared settings.state))
  (val place (posixpath.join shared SHARED-VENVS))
  (<- listed (ListDirectory place))
  (when (isinstance listed FileFailed)
    (return #()))
  (var removed #())
  (for [entry listed]
    (when (= entry.kind PathKind.DIRECTORY)
      (val making (and (.startswith entry.name ".") (.endswith entry.name MAKING-SUFFIX)))
      (val name (if making (cut entry.name 1 (- (len MAKING-SUFFIX))) entry.name))
      (val path (posixpath.join place entry.name))
      (when (or making (not (.startswith entry.name ".")))
        (<- got (| LockHeld LockBusy FileFailed) (TryLock (! (shared-venv-lock shared name))))
        (when (isinstance got LockHeld)
          (try
            (<- seen (| PathStat FileFailed) (StatPath path))
            (var used (frozenset))
            (when (not making)
              (<- found frozenset (venv-users settings))
              (:= used found))
            (when (and (isinstance seen PathStat) (not-in seen.real-path used))
              (<- gone (| None FileFailed) (RemoveTree path))
              (when (is gone None)
                (<- (slog VENV-SWEPT-LOG :level "info" :venv entry.name))
                (:= removed (+ removed #(path)))))
            (finally (<- (ReleaseLock got))))))))
  removed)


(defk mirrors-dir [settings]
  {:pre [(: settings EnvSettings)] :post [(: % str)]}
  "repo の bare mirror の置き場の dir を返すため(分け合う dir — 無ければ state — の mirrors。名は env_translation の EnsureMirror と同じ)。"
  (+ (or settings.shared settings.state) "/mirrors"))


(defk read-repo-keys [settings]
  {:pre [(: settings EnvSettings)] :post [(: % (| dict None))] :tags {:context "worker" :role "protocol" :reads "json"}}
  "mirror の名を EnsureMirror と同じく決めるため、鍵の表(settings.repo-keys の JSON — URL → deploy key)を読む。設定が空なら空の表・
   読めない・形の違う表は None(mirror の名を決められない — 呼び手は mirror を消さない)。"
  (when (not settings.repo-keys)
    (return {}))
  (<- text (ReadText settings.repo-keys))
  (val data (if (isinstance text str) (try (json.loads text) (except [ValueError] None)) None))
  (if (isinstance data dict) data None))


(defk declared-urls [declared]
  {:pre [(: declared dict)] :post [(: % tuple)] :tags {:context "worker" :role "protocol" :reads "json"}}
  "宣言の JSON(完成マーカーと準備の要求の env の欄)から repo の url の列を読むため(形の違う欄は飛ばす)。"
  (match declared
    {"repos" (list)} (tuple (gfor r (get declared "repos") :if (and (isinstance r dict) (isinstance (.get r "url") str)) (get r "url")))
    _ #()))


(defk mirror-names-of [url keys]
  {:pre [(: url str) (: keys dict)] :post [(: % tuple)]}
  "宣言の url 1 つが指しうる mirror の名の頭(digest16)を返すため: 宣言の綴りの名と、鍵の表の綴り(listed-url — EnsureMirror が mirror の
   名に使う綴り)の名。"
  (<- spelled str (digest16 url))
  (<- source (| str None) (listed-url url keys))
  (if (is source None)
      #(spelled)
      (do (<- listed str (digest16 source))
          #(spelled listed))))


(defk recent-requests [state now-ms]
  {:pre [(: state str) (: now-ms int)] :post [(: % tuple)] :tags {:context "worker" :role "protocol" :reads "json"}}
  "世代 1 つ(state = その世代の状態の dir)の準備の要求の file(env-requests/<キー>.json)のうち、MIRROR-UNUSED-SECONDS の内に書いた物の
   宣言(env の欄)の列を返すため(準備中の root の宣言 — 完成マーカーはまだ無い。準備は停滞の期限で止まるので、それより古い要求は
   準備中でない)。読めない file は飛ばす。"
  (val place (+ state "/env-requests"))
  (<- entries (ListDirectory place))
  (var declared #())
  (when (not (isinstance entries FileFailed))
    (for [entry entries]
      (val path (+ place "/" entry.name))
      (when (and (= entry.kind PathKind.FILE) (.endswith entry.name ".json") (not (.endswith entry.name ".result.json")))
        (<- at (| int None) (modified-ms path))
        (when (and (is-not at None) (<= (- now-ms at) (* 1000 MIRROR-UNUSED-SECONDS)))
          (<- text (ReadText path))
          (val data (if (isinstance text str) (try (json.loads text) (except [ValueError] None)) None))
          (when (isinstance data dict)
            (:= declared (+ declared #((.get data "env")))))))))
  declared)


(defk referenced-mirrors [settings pins keys now-ms]
  {:pre [(: settings EnvSettings) (: pins tuple) (: keys dict) (: now-ms int)] :post [(: % frozenset)]}
  "root の宣言が指す mirror の名の頭(digest16)の集合を返すため: 置き場の root(完成マーカーの宣言)と、この世代とまだ走っている他の
   世代(pins — PinRecord の列)の新しい準備の要求の宣言(recent-requests)の repo の url から。"
  (<- names tuple (root-dirs settings))
  (<- roots str (roots-dir settings))
  (var declared #())
  (for [name names]
    (<- marker (read-marker (+ roots "/" name)))
    (when (isinstance marker dict)
      (:= declared (+ declared #((.get marker "env"))))))
  (for [state (+ #(settings.state) (tuple (gfor r pins :if r.alive r.state)))]
    (<- requested tuple (recent-requests state now-ms))
    (:= declared (+ declared requested)))
  (var referenced (frozenset))
  (for [env (gfor d declared :if (isinstance d dict) d)]
    (<- urls tuple (declared-urls env))
    (for [url urls]
      (<- spelled tuple (mirror-names-of url keys))
      (:= referenced (| referenced (frozenset spelled)))))
  referenced)


(defk unused-mirrors [settings pins now-ms]
  {:pre [(: settings EnvSettings) (: pins tuple) (: now-ms int)] :post [(: % tuple)]}
  "repo の bare mirror の置き場の持ち主として、root の宣言が指さず MIRROR-UNUSED-SECONDS 使われない mirror を消し、消した path の列を
   返すため(選びは env_upkeep の unused-mirror-names・消しは mirror ごとに url の錠の中で — removed-mirror)。前は mirror を消す持ち主が
   居らず、宣言から外した repo の mirror が worker の volume に期限なく残った。鍵の表を読めない時は名を決められないので何も消さない。"
  (<- keys (| dict None) (read-repo-keys settings))
  (when (is keys None)
    (<- (slog MIRRORS-UNKEYED-LOG :path settings.repo-keys))
    (return #()))
  (<- place str (mirrors-dir settings))
  (<- listed (ListDirectory place))
  (when (isinstance listed FileFailed)
    (return #()))
  (var entries #())
  (for [entry listed]
    (when (= entry.kind PathKind.DIRECTORY)
      (<- at (| int None) (modified-ms (+ place "/" entry.name)))
      (when (is-not at None)
        (:= entries (+ entries #(#(entry.name at)))))))
  (<- referenced frozenset (referenced-mirrors settings pins keys now-ms))
  (<- chosen tuple (unused-mirror-names (tuple entries) referenced now-ms))
  (var removed #())
  (for [name chosen]
    (<- gone bool (removed-mirror settings name now-ms))
    (when gone
      (:= removed (+ removed #((+ place "/" name))))))
  removed)


(defk removed-mirror [settings name now-ms]
  {:pre [(: settings EnvSettings) (: name str) (: now-ms int)] :post [(: % bool)]}
  "選んだ mirror 1 つを、その url の錠(locks/mirror-<digest16> — EnsureMirror と同じ錠)を待たずに取れた時だけ、錠の中で時刻を読み直して
   まだ古ければ消すため。錠を取られている mirror(準備の clone・fetch の最中)は残して次の掃除へ回す — 待つと掃除の task が scheduler の
   thread を塞ぐ。読み直すのは、選んだ後に EnsureMirror が錠の中で使った印を進めた mirror を消さないため。答え = 消したか。"
  (val shared (or settings.shared settings.state))
  (<- place str (mirrors-dir settings))
  (val path (+ place "/" name))
  (<- got (| LockHeld LockBusy FileFailed) (TryLock (posixpath.join shared "locks" (+ "mirror-" (cut name 0 16)))))
  (match got
    (LockHeld) (try
                 (<- at (| int None) (modified-ms path))
                 (<- still tuple (unused-mirror-names (if (is at None) #() #(#(name at))) (frozenset) now-ms))
                 (when (not still)
                   (return False))
                 (<- gone (| None FileFailed) (RemoveTree path))
                 (when (isinstance gone FileFailed)
                   (return False))
                 (<- (slog MIRROR-SWEPT-LOG :level "info" :mirror name :unused-ms (- now-ms at)))
                 (return True)
                 (finally (<- (ReleaseLock got))))
    _ False))


(defk unused-store-entries [store now-ms]
  {:pre [(: store (| str None)) (: now-ms int)] :post [(: % tuple)]}
  "bytecode の保存先(store — None = 使わない設定)のうち、掃除が消す物(unused-store-names)の path の列を求めるため(保存先の dir が
   無ければ空)。保存先は file ごとの時刻まで StatTree の 1 つの呼びで読む — 本番は offloaded-tree-handler が thread で待つので、file が
   10 万を越える保存先を歩く間も調整ループ(tick と heartbeat)は回る(前は WalkTree と file ごとの StatPath を
   scheduler の thread で歩き、node-h で 10〜19 秒止めた)。歩きの答えからの選び(unused-store-names)も Compute で回す — 本番は
   thread-pool-compute-handler が thread で待つ(前は scheduler の thread で回し、50 万の entry の選びが数秒かかって、掃除の終わり際に
   調整ループを止めた — 2026-11-02 の node-h で掃除の終わりのたびに生存の合図の thread が拍の代わりに heartbeat を送った)。選びが落ちたら
   その例外を上げる(掃除の task の失敗として答えへ渡る)。"
  (if (is store None)
      #()
      (do (<- listed (| tuple FileFailed) (StatTree store))
          (match listed
            (FileFailed) #()
            entries (do (<- chosen (| Computed ComputeFailed) (Compute (unused-store-names entries now-ms)))
                        (when (isinstance chosen ComputeFailed)
                          (raise chosen.error))
                        (tuple (gfor name chosen.value (posixpath.join store name))))))))


(defk unused-store-names [entries now-ms]
  {:pre [(: entries tuple) (: now-ms int)] :post [(: % tuple)] :tags {:context "worker" :role "judgment"}}
  "bytecode の保存先の歩きの答え(StatTree — 保存先の dir からの相対の名・種類・時刻)から、掃除が消す物の相対の名の列(名の順)を求める
   ため: CODE-STORE-UNUSED-SECONDS より長く時刻の進んでいない file と、自分も下の物も全部その長さ動いていない dir(dir ごと消す — その下の
   file は名指さない)。source の code の entry は鍵ごとの dir の下に macro の環境ごとに並ぶ(doeff-hy の code_store)
   ので、file だけを消すと空の鍵の dir が版ごとの source の数だけ残り続ける。使った entry の在る dir と、作ったばかりの空の dir(書き手が
   entry を置く前)は残す。"
  (val limit-ms (* 1000 CODE-STORE-UNUSED-SECONDS))
  ;; 動いた物(file の使った印・dir の中の置き換え)と、その上の dir の全部 — 消さない。
  (val fresh (frozenset (gfor entry entries
                              :if (<= (- now-ms (int (* 1000 entry.modified))) limit-ms)
                              :setv parts (.split entry.name "/")
                              depth (range 1 (+ (len parts) 1))
                              (.join "/" (cut parts 0 depth)))))
  (val idle-dirs (frozenset (gfor entry entries :if (and (= entry.kind PathKind.DIRECTORY) (not-in entry.name fresh)) entry.name)))
  ;; 動いていない dir の下の物は、いちばん上の動いていない dir ごと消す(下を 1 つずつ名指さない)。
  (tuple (sorted (gfor entry entries
                       :if (and (not-in entry.name fresh)
                                (in entry.kind #(PathKind.FILE PathKind.DIRECTORY))
                                (not-in (posixpath.dirname entry.name) idle-dirs))
                       entry.name))))


(defk pinning-roots [settings pinned done]
  {:pre [(: settings EnvSettings) (: pinned frozenset) (: done Promise)] :post [(: % None)]}
  "この世代の固定の集合を固定の file へ書く仕事をループの外の task で行い、成功・失敗を値(SweepPinned か SweepFailed)として done へ返すため
   (例外を周期の Program へ上げない)。"
  (try
    (<- (wrote-pins settings pinned))
    (<- (CompletePromise done (SweepPinned)))
    (except [error Exception]
      (<- detail str (sweep-error-detail error))
      (<- (CompletePromise done (SweepFailed :step "write-pins" :detail detail)))))
  None)


(defk measuring-roots [settings known pinned write-pins done]
  {:pre [(: settings EnvSettings) (: known tuple) (: pinned frozenset) (: write-pins bool) (: done Promise)] :post [(: % None)]}
  "掃除の数え(root ごとの MeasureTree — root 1 つが数千の file の木)と必要なら固定の file の書きをループの外の task で行い、答えを
   値(MeasuredRoots か SweepFailed)として done へ渡すため(#3715)。
   known = 前の数えの root ごとの観測(変わっていない root は歩かない — root-infos)。
   例外は FailPromise にせず SweepFailed(落ちた片づけの名と訳)として返し、worker の process と job を終わらせない。"
  (var step "measure-roots")
  (try
    (when write-pins
      (:= step "write-pins")
      (<- (wrote-pins settings pinned)))
    (:= step "measure-roots")
    (<- measured MeasuredRoots (root-infos settings known))
    (<- free int (disk-free settings))
    (<- (CompletePromise done (replace measured :free free)))
    (except [error Exception]
      (<- detail str (sweep-error-detail error))
      (<- (CompletePromise done (SweepFailed :step step :detail detail)))))
  None)


(defk removing-leftovers [settings now-ms done]
  {:pre [(: settings EnvSettings) (: now-ms int) (: done Promise)] :post [(: % None)]}
  "掃除の消し(脇へ退けた root の木と残りの片づけ — sweep-leftovers)をループの外の task で行い、答えを値(RemovedRoots か SweepFailed)
   として done へ渡すため(#3715)。例外は FailPromise にせず SweepFailed として返す。"
  (try
    (<- removed tuple (sweep-leftovers settings now-ms))
    (<- (CompletePromise done (RemovedRoots :paths removed)))
    (except [error Exception]
      (<- detail str (sweep-error-detail error))
      (<- (CompletePromise done (SweepFailed :step "remove-leftovers" :detail detail)))))
  None)


(defk start-pinning [settings pinned now-ms]
  {:pre [(: settings EnvSettings) (: pinned frozenset) (: now-ms int)] :post [(: % SweepPinning)]}
  "固定の file の書きをループの外の task として起こすため。"
  (<- done Promise (CreatePromise))
  (<- (Spawn (pinning-roots settings pinned done) :daemon True))
  (SweepPinning :done done :started-ms now-ms))


(defk start-measuring [settings ready known pinned write-pins now-ms]
  {:pre [(: settings EnvSettings) (: ready frozenset) (: known tuple) (: pinned frozenset) (: write-pins bool) (: now-ms int)]
   :post [(: % SweepMeasuring)]}
  "掃除の数えをループの外の task として起こし、走っている数えの記録を返すため(ループは待たない — 答えは後の拍で sweep-answer が読む)。
   ready = この拍の完成した root のキーの集合・known = 前の数えの root ごとの観測(まだ数えていなければ空)。"
  (<- done Promise (CreatePromise))
  (<- (Spawn (measuring-roots settings known pinned write-pins done) :daemon True))
  (SweepMeasuring :done done :started-ms now-ms :ready ready))


(defk sweep-answer [work]
  {:pre [(: work (| SweepPinning SweepMeasuring SweepRemoving))]
   :post [(: % (| SweepPinned MeasuredRoots SweepRemoved SweepFailed None))]}
  "走っている掃除の答えを待たずに読むため(まだなら None — 待つ秒 0 の WaitWithin)。掃除の task は例外も SweepFailed として返すので、
   ここは周期の Program へ例外を上げない。"
  (<- answer (WaitWithin work.done.future 0.0))
  answer)


(defk set-aside [settings key now-ms]
  {:pre [(: settings EnvSettings) (: key str) (: now-ms int)] :post [(: % bool)]}
  "消すと選んだ root を . で始まる脇の名へ退けるため(名の付け替え 1 回 — 木の消しはループの外の task)。答え = 退けたか(root が
   もう無ければ False)。root の下に mount で置いた木は、退ける前に外す命令で外す(木の file を消しの rmtree で 1 つずつ消さない・
   外す頼みは脇の名の path を断る)。外せない mount が在る root は退けずに残す(読み専用の木の rmtree は落ちる — 次の掃除で選び直す)。"
  (<- root str (env-root settings key))
  (<- left tuple (unmounted-under settings.mount-table settings.tree-unmount root))
  (when left
    (<- (slog TREE-UNMOUNTED-LOG :key key :left (.join "; " left)))
    (return False))
  (<- roots str (roots-dir settings))
  (<- moved (RenamePath root (.format "{}/.{}{}{}" roots (cut key (len ENV-KEY-PREFIX) None) SWEPT-MARK now-ms)))
  (not (isinstance moved FileFailed)))


(defk process-paths [proc-dir pid]
  {:pre [(: proc-dir str) (: pid str)] :post [(: % tuple)]}
  "走っている process 1 つが使う path(作業 dir の実の path・引数の絶対 path・maps の file の path)を読むため。venv の bin/python は
   uv の Python への link なので、実行 file は数えず、引数と maps で見る。読めない物(終わった process・別の uid の maps)は飛ばす。"
  (val base (+ proc-dir "/" pid))
  (<- cwd (StatPath (+ base "/cwd")))
  (<- argv (ReadText (+ base "/cmdline")))
  (<- maps (ReadText (+ base "/maps")))
  (tuple (+ (if (and (isinstance cwd PathStat) (!= cwd.kind PathKind.MISSING)) [cwd.real-path] [])
            (if (isinstance argv str) (lfor arg (.split argv "\x00") :if (.startswith arg "/") arg) [])
            (if (isinstance maps str)
                (lfor line (.splitlines maps) :if (in " /" line) (.removesuffix (cut line (+ (.find line " /") 1) None) " (deleted)"))
                []))))


(defk link-targets [place]
  {:pre [(: place str)] :post [(: % tuple)]}
  "dir place の下の symlink の先の実の path を読むため(link の先の dir へは降りない・先の無い link と読めない dir は飛ばす)。"
  (<- entries (WalkTree place))
  (var targets #())
  (when (not (isinstance entries FileFailed))
    (for [entry entries]
      (when (= entry.kind PathKind.SYMLINK)
        (<- seen (StatPath (+ place "/" entry.name)))
        (when (and (isinstance seen PathStat) (!= seen.kind PathKind.MISSING))
          (:= targets (+ targets #(seen.real-path)))))))
  targets)


(defk root-users [settings]
  {:pre [(: settings EnvSettings)] :post [(: % frozenset)]}
  "掃除の選びの拍で、worker の外の使い手が今使っている root のキーを読むため: 同じ Pod の中の走っている process(settings.proc-dir の
   数字の名の dir — worker が起こしていない長い命令の監督・CLI・hook も入る)と、settings.link-dirs の下の symlink の先。判じは
   env_upkeep.used-root-keys。/proc が読めなければ process の分は空(link の分は読む)。"
  (<- roots str (roots-dir settings))
  (<- real (StatPath roots))
  (val places (if (isinstance real PathStat) #(roots real.real-path) #(roots)))
  (<- listed (ListDirectory settings.proc-dir))
  (var paths #())
  (when (not (isinstance listed FileFailed))
    (for [entry listed]
      (when (.isdigit entry.name)
        (<- used tuple (process-paths settings.proc-dir entry.name))
        (:= paths (+ paths used)))))
  (for [place settings.link-dirs]
    (<- linked tuple (link-targets place))
    (:= paths (+ paths linked)))
  (<- keys frozenset (used-root-keys places paths))
  keys)


(defk sweep-failed-of [step error]
  {:pre [(: step str) (: error Exception)] :post [(: % SweepFailed)]}
  "片づけの名 step と投げた例外 error から SweepFailed を作るため。"
  (<- detail str (sweep-error-detail error))
  (SweepFailed :step step :detail detail))


(defk run-leftover-step [step-name settings now-ms]
  {:pre [(: step-name str) (: settings EnvSettings) (: now-ms int)] :post [(: % tuple)]}
  "残りの片づけ 1 つを名で実行し、消した path の列を返すため。"
  (match step-name
    "remove-aside" (do (<- aside tuple (sweep-aside-roots settings)) aside)
    "remove-wheels" (do (<- wheels tuple (sweep-stale-wheels settings now-ms)) wheels)
    "remove-code-store" (do (<- store tuple (sweep-code-store settings now-ms)) store)
    "remove-ended-pins" (do (<- ended tuple (sweep-ended-pins settings)) ended)
    "remove-mirrors" (do (<- mirrors tuple (sweep-mirrors settings now-ms)) mirrors)
    "remove-venvs" (do (<- venvs tuple (unused-venvs settings)) venvs)
    _ (raise (ValueError (.format "知らない掃除の片づけ: {}" step-name)))))


(defk removing-sweep [settings measured busy free pinned write-pins prune preparing done]
  {:pre [(: settings EnvSettings) (: measured MeasuredRoots) (: busy frozenset) (: free int)
         (: pinned frozenset) (: write-pins bool) (: prune PruneState) (: preparing bool) (: done Promise)]
   :post [(: % None)]}
  "数えの答えが届いた後の掃除の全部(必要なら固定の file の書き・選び・脇への退け・残りの 6 つの片づけ・uv cache の prune)をループの外の
   task で行い、結末(SweepRemoved か SweepFailed)を値として done へ渡すため。1 つの片づけが例外で落ちても、他の独立な片づけは進め、
   落ちた片づけの名と訳を failures に全部集めて返す(例外を周期の Program へ上げず、握りつぶしもしない)。"
  (try
    (var failures #())
    (when write-pins
      (try
        (<- (wrote-pins settings pinned))
        (except [error Exception]
          (<- pin-err SweepFailed (sweep-failed-of "write-pins" error))
          (:= failures (+ failures #(pin-err))))))
    (var chosen #())
    (var total 0)
    (val cap settings.roots-cap-bytes)
    (val min-free settings.min-free-bytes)
    (try
      (<- counted int (roots-bytes measured.infos))
      (:= total counted)
      ;; root の置き場を分け合う他の世代の固定も消さない(AL-D2g)。
      (<- others frozenset (others-pins settings))
      ;; worker の外の使い手(同じ Pod の走っている process・設定の dir の link)が今使う root も消さない。
      (<- users frozenset (root-users settings))
      (val held (| busy others users))
      (<- candidates tuple (sweep-candidates measured.infos held))
      (<- picked tuple (sweep-choice measured.infos held cap free min-free))
      (:= chosen picked)
      ;; 掃除の選びの 1 行(#3713 — 何も選ばなかった回も出す)。
      (<- (slog SWEEP-LOG :level "info" :free-bytes free :min-free-bytes min-free :roots-bytes total :cap-bytes cap :pinned (len held)
                :in-use (len users) :candidates (len candidates) :chosen (len chosen) :walked measured.walked))
      (except [error Exception]
        (<- choose-err SweepFailed (sweep-failed-of "choose-roots" error))
        (:= failures (+ failures #(choose-err)))))
    (<- now-ms int (now-epoch-ms))
    (var aside #())
    (when chosen
      (try
        (for [key chosen]
          (<- (slog (.format "worker: 掃除 — 固定されていない root {} を消す(roots の合計 {} byte・上限 {} byte・空き {} byte・最低 {} byte)"
                             (cut key (len ENV-KEY-PREFIX) None) total cap free min-free)))
          (<- moved bool (set-aside settings key now-ms))
          (when moved
            (:= aside (+ aside #(key)))))
        (except [error Exception]
          (<- aside-err SweepFailed (sweep-failed-of "set-aside-roots" error))
          (:= failures (+ failures #(aside-err))))))
    (var removed #())
    (for [step-name #("remove-aside" "remove-wheels" "remove-code-store" "remove-ended-pins" "remove-mirrors" "remove-venvs")]
      (try
        (<- paths tuple (run-leftover-step step-name settings now-ms))
        (:= removed (+ removed paths))
        (except [error Exception]
          (<- step-err SweepFailed (sweep-failed-of step-name error))
          (:= failures (+ failures #(step-err))))))
    (var next-prune prune)
    (try
      (<- pruned PruneState (pruned-after settings prune preparing now-ms))
      (:= next-prune pruned)
      (except [error Exception]
        (<- prune-err SweepFailed (sweep-failed-of "prune-cache" error))
        (:= failures (+ failures #(prune-err)))))
    (<- (CompletePromise done (SweepRemoved :keys aside :paths removed :prune next-prune :failures failures)))
    (except [error Exception]
      (<- sweep-err SweepFailed (sweep-failed-of "sweep" error))
      (<- (CompletePromise done sweep-err))))
  None)


(defk start-removing [settings measured busy free pinned write-pins prune preparing started-ms]
  {:pre [(: settings EnvSettings) (: measured MeasuredRoots) (: busy frozenset) (: free int)
         (: pinned frozenset) (: write-pins bool) (: prune PruneState) (: preparing bool) (: started-ms int)]
   :post [(: % SweepRemoving)]}
  "数えの答えが届いた時に、選び・脇への退け・残りの片づけ・uv cache の prune をループの外の task として起こし、走っている消しの記録を
   返すため(周期の Program から全部の片づけを切り離す)。"
  (<- done Promise (CreatePromise))
  (<- (Spawn (removing-sweep settings measured busy free pinned write-pins prune preparing done) :daemon True))
  (SweepRemoving :done done :started-ms started-ms))


(defk noted-sweep-failure [previous failures now-ms]
  {:pre [(: previous (| SweepFailure None)) (: failures tuple) (: now-ms int)] :post [(: % tuple)]}
  "掃除の失敗の列 failures を 1 行ずつ warning の log に出し、#(次の SweepFailure 報告が変わったか write-pins が落ちたか) を返すため。"
  (var pin-failed False)
  (for [f failures]
    (<- (slog SWEEP-FAILED-LOG :level "warning" :step f.step :detail f.detail))
    (when (= f.step "write-pins")
      (:= pin-failed True)))
  (val primary (get failures 0))
  (<- next-fail SweepFailure (sweep-failure-after previous primary.step primary.detail now-ms))
  (val changed (or (is previous None) (!= previous.step next-fail.step) (!= previous.detail next-fail.detail)))
  #(next-fail changed pin-failed))


(defk pruned-after [settings prune preparing now-ms]
  {:pre [(: settings EnvSettings) (: prune PruneState) (: preparing bool) (: now-ms int)] :post [(: % PruneState)]}
  "消しの終わった拍で、共有の disk の空きが最低(min-free-bytes)を割っていれば uv の cache を prune するため(venv の中の file は
   hardlink なので残る — #3732 の前は掃除の下限で判じていた)。答え = 次の prune の
   記録。prune は uv の cache の lock を取るので、待つと root の準備の uv run が終わるまで worker のループ(heartbeat)が止まる — 別の
   process として起こして待たない。前の prune が走っている間と、root の準備が走っている間(preparing)と、前の prune から
   PRUNE-EVERY-MS の間は起こさない(準備と lock を競わない・他の物が使う node の disk では prune で下限に戻らないので、掃除ごとに
   起こし続けない)。"
  (var pid prune.pid)
  (when (is-not pid None)
    (<- polled (PollProcess pid))
    (when (not (isinstance polled ProcessRunning)) (:= pid None)))
  (<- free int (disk-free settings))
  (if (and (< free settings.min-free-bytes) (is pid None) (not preparing)
           (or (= prune.started-ms 0) (>= (- now-ms prune.started-ms) PRUNE-EVERY-MS)))
      (do (<- started (StartProcess :argv #(settings.uv "cache" "prune") :env-mode EnvMode.EXTEND
                                    :env #((EnvEntry :name "UV_CACHE_DIR" :value settings.uv-cache)) :process-group True))
          (PruneState :pid (if (isinstance started ProcessNotStarted) None started.pid) :started-ms now-ms))
      (PruneState :pid pid :started-ms prune.started-ms)))


(defk read-memory [settings]
  {:pre [(: settings EnvSettings)] :post [(: % (| MemoryUse LayerMemoryUse MemoryUnread))]}
  "先の組みの前に memory を読むため: 組みの置かれる cgroup の層(prepare-layer-dir)が読めればその層の読み、読めなければ worker の container の
   cgroup(v2)の memory.current と memory.max(#3748)。読めない file は None として渡す(cgroup v1 の path・file が無い機体は MemoryUnread)。"
  (when (is-not settings.prepare-layer-dir None)
    (<- layer-current (ReadText (+ settings.prepare-layer-dir "/memory.current")))
    (<- layer-limit (ReadText (+ settings.prepare-layer-dir "/memory.max")))
    (<- layer-stat (ReadText (+ settings.prepare-layer-dir "/memory.stat")))
    (<- layer (| LayerMemoryUse MemoryUnread)
        (layer-memory-use-of (if (isinstance layer-current str) layer-current None) (if (isinstance layer-limit str) layer-limit None)
                             (if (isinstance layer-stat str) layer-stat None)))
    (when (isinstance layer LayerMemoryUse)
      (return layer)))
  (<- current (ReadText (+ settings.cgroup-dir "/memory.current")))
  (<- limit (ReadText (+ settings.cgroup-dir "/memory.max")))
  (<- memory (| MemoryUse MemoryUnread) (memory-use-of (if (isinstance current str) current None) (if (isinstance limit str) limit None)))
  memory)


(defrecord WarmAdmission
  "先の組みの入口の判じの答え: refused = 断る時の失敗(始めてよければ None)・unmeasured = memory を測れなかった訳(測れたら None —
   heartbeat の memoryUnmeasured に root のキーを載せる)。"
  (#^ (| EnvFailure None) refused)
  (#^ (| str None) unmeasured))


(defk warm-admission [settings key runtime-env infos tally busy]
  {:pre [(: settings EnvSettings) (: key str) (: runtime-env str) (: infos tuple) (: tally (| RootsTally None)) (: busy frozenset)]
   :post [(: % WarmAdmission)]}
  "先の組み(PrepareEnv :warm)を始める前に、共有の disk の空き・roots の合計・memory を読んで断るかを決めるため(判じは env_upkeep の
   warm-refusal 1 つ — #3748)。見積もりは最後の掃除の数え(infos — root ごとの大きさと印の組みの山)から同じ project の物を読む(ループの中で
   木を歩かない — #3715)。断る時は 1 行(WARM-REFUSED-LOG)、memory を測れない時は理由の 1 行(MEMORY-UNMEASURED-LOG)を出す。
   busy = 固定の集合(掃除で空けられない root)。"
  (<- project str (declared-project (json.loads runtime-env)))
  (<- free int (disk-free settings))
  (<- root-bytes int (root-estimate infos project))
  (<- peak int (build-memory-estimate infos project))
  (<- reclaimable int (reclaimable-bytes infos busy))
  (<- memory (| MemoryUse LayerMemoryUse MemoryUnread) (read-memory settings))
  (val roots (match tally
               None None
               (RootsTally :bytes total) total))
  (val room (WarmRoom :free free :min-free settings.min-free-bytes :root-bytes root-bytes :roots roots :reclaimable reclaimable
                      :cap settings.roots-cap-bytes :memory memory :peak peak))
  (<- refused (| EnvFailure None) (warm-refusal room))
  ;; 行の欄の memory の読み(測れなければ -1)と、測れなかった訳。
  (val memory-current (match memory (MemoryUse :current current) current (LayerMemoryUse :unreclaimable held) held _ -1))
  (val memory-max (match memory (MemoryUse :limit limit) limit (LayerMemoryUse :limit limit) limit _ -1))
  (val unmeasured (match memory (MemoryUnread :reason reason) reason _ None))
  (match refused
    (EnvFailure :kind kind)
      (<- (slog WARM-REFUSED-LOG :level "info" :key (cut key (len ENV-KEY-PREFIX) None) :kind kind.value :free-bytes free
                :min-free-bytes settings.min-free-bytes :root-bytes root-bytes :roots-bytes (if (is roots None) -1 roots)
                :reclaimable-bytes reclaimable :cap-bytes settings.roots-cap-bytes :memory-current memory-current
                :memory-max memory-max :peak-bytes peak))
    None None)
  (when (and (is refused None) (is-not unmeasured None))
    (<- (slog MEMORY-UNMEASURED-LOG :level "info" :key (cut key (len ENV-KEY-PREFIX) None) :reason unmeasured)))
  (WarmAdmission :refused refused :unmeasured unmeasured))


(defk prepare-room [settings waiting pending infos]
  {:pre [(: settings EnvSettings) (: waiting dict) (: pending dict) (: infos tuple)] :post [(: % (| PrepareRoom None))]}
  "準備を層の下に置く worker(prepare-procs の在る — 準備の層を宣言した機体)の、準備の層の空きを読むため(env_rules の launch-order が
   起こす数をこの空きで絞る)。層で絞らない worker は None。空き = 層の memory.max − 層の回収できない使い − 走っている準備の取り置き
   (need)の和: 起こしたばかりの準備はまだ層を使っていないので、取り置きで数える(走っている準備の今の使いと二重に数える側に倒す —
   層を越えて並べるより、待たせる方を選ぶ)。待ちのキーの見込みの山 = 同じ project の前の組みの山の実測(infos — 最後の掃除の数えの
   印の buildMemoryBytes)、無ければ DEFAULT-BUILD-MEMORY-BYTES。どちらも層の上限の 4 分の 3 で切る(env_upkeep の layer-need — 先の組みの
   入口と同じ切り)。層を読めなければ空きは None(走っている準備が無い時だけ 1 本)。"
  (when (or (is settings.prepare-procs None) (is settings.prepare-layer-dir None))
    (return None))
  (<- current (ReadText (+ settings.prepare-layer-dir "/memory.current")))
  (<- limit (ReadText (+ settings.prepare-layer-dir "/memory.max")))
  (<- stat (ReadText (+ settings.prepare-layer-dir "/memory.stat")))
  (<- layer (| LayerMemoryUse MemoryUnread)
      (layer-memory-use-of (if (isinstance current str) current None) (if (isinstance limit str) limit None)
                           (if (isinstance stat str) stat None)))
  (val cap (match layer (LayerMemoryUse :limit limit) limit _ None))
  (<- default-need int (layer-need DEFAULT-BUILD-MEMORY-BYTES cap))
  (var needs {})
  (for [#(key entry) (.items waiting)]
    (<- project str (declared-project (json.loads entry.runtime-env)))
    (<- peak int (build-memory-estimate infos project))
    (<- need int (layer-need peak cap))
    (:= needs (| needs {key need})))
  (val reserved (sum (gfor p (.values pending) p.need)))
  (PrepareRoom :free (match layer (LayerMemoryUse :unreclaimable held :limit limit) (- limit held reserved) _ None)
               :default-need default-need :needs needs
               :alone (frozenset (gfor #(k w) (.items waiting) :if w.alone k))
               :running-alone (any (gfor p (.values pending) p.alone))))


(defk launch-waiting [settings waiting pending infos]
  {:pre [(: settings EnvSettings) (: waiting dict) (: pending dict) (: infos tuple)] :post [(: % tuple)]}
  "待っている準備のうち起こせる物を起こし、#(残りの待ち 準備中) を返すため(起こす順と数は env_rules.launch-order — 準備の層を持つ
   worker は層の空き prepare-room でも絞る・infos = 最後の掃除の数えの root ごとの観測〔見込みの山の元〕)。"
  (<- room (| PrepareRoom None) (prepare-room settings waiting pending infos))
  (<- order tuple (launch-order (tuple (gfor #(k w) (.items waiting) #(k w.warm))) (len pending)
                                (len (lfor p (.values pending) :if p.warm p)) settings.max-parallel room))
  (var left waiting)
  (var running pending)
  (for [key order]
    (val entry (get left key))
    (val need (if (is room None) 0 (.get room.needs key room.default-need)))
    (:= left (dfor #(k v) (.items left) :if (!= k key) k v))
    (<- started PendingEnv (launch-prepare settings key entry.runtime-env entry.compile-jobs entry.warm need entry.alone
                                                   :service entry.service))
    (:= running (| running {key started})))
  #(left running))


(defk withdrawn-envs [settings wanted waiting pending infos]
  {:pre [(: settings EnvSettings) (: wanted frozenset) (: waiting dict) (: pending dict) (: infos tuple)] :post [(: % tuple)]}
  "宣言がもう求めない root の準備(wanted の外のキー)を取り下げ、空いた枠に残りの待ちを起こすため(WithdrawEnvs — infos は
   launch-waiting と同じ)。答え = #(残りの待ち 準備中)。待ちは捨て、準備中は process group ごと止め(猶予 0 — 準備は途中で止めても
   次の準備が錠を取ってから脇へ退ける)、準備の子の cgroup も閉じる。止めを OS が断った・止めても回収できない準備も枠から外し
   (古い版の準備に枠を持たせ続けない)、log に訳を warning で名指す。取り下げは 1 本ずつ log に 1 行書く(古い版のまま黙って
   動き続けない)。"
  (var left (dfor #(k v) (.items waiting) :if (in k wanted) k v))
  (var running pending)
  (for [key waiting]
    (when (not-in key wanted)
      (<- (slog WITHDRAWN-LOG :level "info" :key key :state "waiting"))))
  (for [#(key p) (.items pending)]
    (when (not-in key wanted)
      (<- stopped (StopProcess :pid p.pid :stop-grace 0.0))
      (<- (closed-group key p.group))
      (:= running (dfor #(k v) (.items running) :if (!= k key) k v))
      (if (isinstance stopped #(ProcessExited ProcessNotChild))
          (<- (slog WITHDRAWN-LOG :level "info" :key key :state "running" :pid p.pid))
          (<- (slog WITHDRAW-UNSTOPPED-LOG :level "warning" :key key :pid p.pid :answer (. (type stopped) __name__))))))
  (<- launched tuple (launch-waiting settings left running infos))
  launched)


(defk observe-envs [settings waiting pending failed refused infos]
  {:pre [(: settings EnvSettings) (: waiting dict) (: pending dict) (: failed dict) (: refused dict) (: infos tuple)] :post [(: % tuple)]}
  "準備の子の終わりと期限を見て記録を進め、待ちを起こし、root の観測を返すため(refused = 先の組みの断りの記録 — 読むだけ・infos = 最後の
   掃除の数えの root ごとの観測 — 準備の層の見込みの山の元)。答え = #(待ち 準備中 失敗 観測の tuple)。
   準備の子(準備の層の下 — group)の oom_kill が増えて終わった準備(完成を書いていない)は、層を分け合った他の準備との取り合いで殺された
   ので、失敗にせず 1 本だけで起こし直す待ち(alone)へ戻す(2026-11-09 の node-f — 2 本が 1 本分の層で互いを殺し、env-incompatible と
   記録して起こし直し続けた)。1 本だけで起こしてなお殺された準備は、層に入らない準備として memory-killed の失敗にする。"
  (<- now-ms int (now-epoch-ms))
  (<- sampled dict (sample-layers settings pending))
  (var running sampled)
  (var failures failed)
  (var queued waiting)
  (for [#(key p) (.items sampled)]
    (<- polled (PollProcess p.pid))
    ;; 答えの file は期限を判じる前に読む: 完成を書き終えて終わりの処理の途中の準備を、期限の拍で止めない(#3515 — 完成を書いた
    ;; 0.4 秒後に prepare-timeout にしていた)。答えの file が無い・読めない = 答えを書いていない(None)。
    (<- answer (| EnvFailure ReadyAnswer None) (read-answer p.result))
    (if (isinstance polled ProcessRunning)
        (match answer
          ;; 完成を書いた準備は止めない — 次の観測で終わり(ProcessExited)と答えを読む。
          (ReadyAnswer) None
          _ (do (<- progressed int (progressed-ms p))
                (<- overdue bool (prepare-overdue (/ progressed 1000.0) (/ now-ms 1000.0) settings.limits))
                (when overdue
                  (<- (StopProcess :pid p.pid :stop-grace 0.0))
                  (<- (closed-group key p.group))
                  (:= running (dfor #(k v) (.items running) :if (!= k key) k v))
                  (val log-path (+ settings.state "/env-requests/" key ".log"))
                  (<- stage (read-text-or-empty p.progress))
                  (<- log-tail (read-text-or-empty log-path))
                  (<- failure (overdue-failure p.warm settings.limits stage log-path log-tail))
                  (<- (slog "worker: 準備を止めた(進みが止まった)" :key key :kind (str failure.kind) :detail failure.detail))
                  (:= failures (| failures {key #(failure now-ms)})))))
        (do (:= running (dfor #(k v) (.items running) :if (!= k key) k v))
            ;; 子を消す前に、子の下の process が memory の上限で殺された数を読む(完成を書いた準備は見ない)。
            (<- kills int (group-oom-kills (if (isinstance answer ReadyAnswer) None p.group)))
            ;; 頭が終わった準備の木の残り(頭の外で生きる子孫)を止める — 成功・失敗とも。
            (<- (closed-group key p.group))
            ;; 答えを書かずに終わった準備は、prepare-outcome が log の在処を添えた失敗にする。
            ;; 立てた覚えの無い子(ProcessNotChild)は終わりの番号が分からない — -1 で名指す。
            (val code (if (isinstance polled ProcessExited) polled.exit-code -1))
            (val exit-log (+ settings.state "/env-requests/" key ".log"))
            (<- outcome (| EnvFailure None) (prepare-outcome answer code exit-log))
            (cond
              (and (> kills 0) (not p.alone))
                (do (<- (slog MEMORY-KILLED-LOG :level "warning" :key key :oom-kills kills))
                    (:= queued (| queued {key (WaitingEnv :runtime-env p.runtime-env :compile-jobs p.compile-jobs :warm p.warm
                                                          :alone True :service p.service)})))
              (> kills 0)
                (do (<- failure EnvFailure (memory-killed-failure kills code exit-log))
                    (<- (slog "worker: 準備が失敗した" :key key :kind (str failure.kind) :detail failure.detail))
                    (:= failures (| failures {key #(failure now-ms)})))
              (is-not outcome None)
                (do (<- (slog "worker: 準備が失敗した" :key key :kind (str outcome.kind) :detail outcome.detail))
                    (:= failures (| failures {key #(outcome now-ms)})))))))
  (<- launched tuple (launch-waiting settings queued running infos))
  (val left (get launched 0))
  (val now-running (get launched 1))
  (<- ready tuple (ready-views settings (frozenset (+ (list now-running) (list failures) (list refused)))))
  (val views (tuple (+ (lfor key (+ (list now-running) (list left)) (CodeView key CodeState.PREPARING))
                       (lfor #(key #(failure failed-ms)) (.items failures)
                             (CodeView key CodeState.FAILED :detail failure.detail :failed-ms failed-ms :failure failure))
                       (lfor #(key #(refusal refused-ms)) (.items refused)
                             (CodeView key CodeState.REFUSED :detail refusal.detail :failed-ms refused-ms :failure refusal))
                       (list ready))))
  #(left now-running failures views))


(defhandler env-host [#^ EnvSettings settings]
  ;; 引数に残す理由: root の置き場と準備の道具は worker の process ごとの設定(main が引数から作る)。
  ;; 記録: 待ち(キー → WaitingEnv — 頼まれた順)・準備中(キー → PendingEnv)・失敗(キー → #(EnvFailure 時刻))・
  ;; 先の組みの断り(キー → #(EnvFailure 時刻) — 組みを始めていないので失敗と別に持つ)・固定の集合 pinned-roots(最後に受けた SweepEnvs の固定 — 判断の側の statuses の held と別の物)・最後の掃除の終わりの時刻・
  ;; 走っている掃除(数えか消し — 同時に 1 つ)・最後の数えの結び tally(RootsTally — まだ数えていなければ None・#3732)・prune の記録・
  ;; 最後の観測(heartbeat の名乗りが読む)・最後に名乗った disk の条件(None = まだ名乗っていない — env-capacity の戻りの幅が読む)。
  (session var waiting {})
  (session var pending {})
  (session var failed {})
  (session var refused {})
  (session var pinned-roots (frozenset))
  (session var swept-ms 0)
  ;; 起動から最初の掃除が、数えの答えを読んで消しの task を起こすまで進んだか(進んだら戻さない — EnvDisk.swept)。
  (session var sweep-reached False)
  (session var sweeping None)
  (session var tally None)
  (session var prune (PruneState))
  (session var views None)
  (session var disk-named None)
  ;; 最後の掃除の数えの root ごとの観測(RootInfo の列 — 先の組みの見積もりと、次の数えの大きさの使い回しが読む・#3748)
  ;; と、先の組みを memory を測らずに始めた root の
  ;; キーの集合(heartbeat の memoryUnmeasured — 測って始め直した root は外す)。
  (session var measured-infos #())
  (session var unmeasured (frozenset))
  ;; 完成した root の依存のキー(root のキー → 依存のキー — heartbeat の readyDeps・印を読み直さないため最後の名乗りの値を持つ)。
  (session var dependencies {})
  ;; 直前の掃除が例外で落ちた記録(None = 通っている・まだ落ちていない — EnvReport → heartbeat の envSweepFailure に載せる)・
  ;; 固定の file を書き直す必要があるか(changed で立て、ループの外の task へ渡す)・掃除の失敗か回復を次の拍で即座に名乗るための 1 回の起こし。
  (session var sweep-failure None)
  (session var pins-dirty False)
  (session var report-wake False)
  (PrepareEnv [key runtime-env compile-jobs warm service]
    ;; job の頼み(warm = False)は、同じ root の先読みが走っていれば job の準備へ上げ(同時の枠の数え方が job の物になる — 期限は
    ;; 先読みと同じ停滞の長さ・走っている焼きの並べる数は変えない)、待っていれば job の頼み(焼きの並べる数も)に置き換える。先の組み(warm)は
    ;; 始める前に空き・roots の上限・memory で断るかを判じ(warm-admission — #3748)、断れば断りの記録に種類つきで置く(heartbeat の env-failed
    ;; → 温める表の WarmFailure)。job の準備は断らない。断りの記録は完成の印の有無によらず頼みのたびに消す(他の世代が組んだ root を断りで隠さない)。
    (val wanted (WaitingEnv :runtime-env runtime-env :compile-jobs compile-jobs :warm warm :service service))
    (cond
      (in key pending)
        (when (and (. (get pending key) warm) (not warm))
          (:= pending (| pending {key (replace (get pending key) :warm False)})))
      (in key waiting)
        (when (not warm)
          (:= waiting (| waiting {key (replace wanted :alone (. (get waiting key) alone))})))
      True
        (do (:= refused (dfor #(k v) (.items refused) :if (!= k key) k v))
            (<- root str (env-root settings key))
            (<- marker (read-marker root))
            (when (is marker None)
              (:= failed (dfor #(k v) (.items failed) :if (!= k key) k v))
              (var admission (WarmAdmission :refused None :unmeasured None))
              (when warm
                (<- judged WarmAdmission
                    (warm-admission settings key runtime-env measured-infos tally (| pinned-roots (frozenset pending) (frozenset waiting))))
                (:= admission judged))
              (:= unmeasured (if (is admission.unmeasured None) (- unmeasured #{key}) (| unmeasured #{key})))
              (match admission.refused
                (EnvFailure)
                  (do (<- now-ms int (now-epoch-ms))
                      (:= refused (| refused {key #(admission.refused now-ms)})))
                None
                  (do (<- launched tuple (launch-waiting settings (| waiting {key wanted}) pending measured-infos))
                      (:= waiting (get launched 0))
                      (:= pending (get launched 1)))))))
    (resume None))
  (WithdrawEnvs [wanted]
    ;; 宣言がもう求めない root の準備を取り下げ(withdrawn-envs)、観測を次の ObserveEnvs で作り直させる。取り下げたキーの失敗と断りの
    ;; 記録は残す(再び頼まれた時の扱いは PrepareEnv のまま)。
    (<- withdrawn tuple (withdrawn-envs settings wanted waiting pending measured-infos))
    (:= waiting (get withdrawn 0))
    (:= pending (get withdrawn 1))
    (resume None))
  (ObserveEnvs []
    (<- observed tuple (observe-envs settings waiting pending failed refused measured-infos))
    (:= waiting (get observed 0))
    (:= pending (get observed 1))
    (:= failed (get observed 2))
    (:= views (get observed 3))
    (resume views))
  (ObserveEnvDisk []
    ;; 掃除の係が拍を求めているか(sweep-wanted)は最後の観測の完成した root の集合と最後の数えの結びと掃除の失敗の刻で判じる(#3732)。
    ;; swept = 起動から最初の掃除が、数えの答えを読んで消しの task を起こすまで進んだか(世代の受け渡しと確定点 committed の条件)。
    ;; 消しの終わりは待たない: 消しはループの外の task で走り、片づけの失敗は例外にせず記録するので worker を落とさない。zeus-native の
    ;; 消しは 1 回 2〜7 時間かかり(2026-11-26〜29 の took_ms 8.4〜26.4 百万)、終わりを待つと新しい世代が job を受け取らないまま
    ;; 前の世代と待ち合った(2026-11-29 15:39 JST〜)。一度真になったら戻さない(後の掃除の失敗で job を手放さない)。
    (<- free int (disk-free settings))
    (<- ready frozenset (ready-keys views))
    (<- now-ms int (now-epoch-ms))
    (val failed-ms (if (is sweep-failure None) None sweep-failure.at-ms))
    (<- wanted bool (sweep-wanted (is-not sweeping None) tally ready settings.roots-cap-bytes (< free settings.min-free-bytes)
                                  :failed-ms failed-ms :now-ms now-ms))
    (resume (EnvDisk :free free :sweep-wanted (or wanted (and pins-dirty (is failed-ms None))) :pinned pinned-roots
                     :swept sweep-reached)))
  (EnvReport []
    ;; heartbeat で名乗る root の姿(coordinator の置き先と温める表の読みが使う): 最後の観測(まだ無ければ今観測する)と disk の条件と
    ;; 掃除の失敗(形は env-report — sim の宿と同じ関数)。
    (when (is views None)
      (<- observed tuple (observe-envs settings waiting pending failed refused measured-infos))
      (:= waiting (get observed 0))
      (:= pending (get observed 1))
      (:= failed (get observed 2))
      (:= views (get observed 3)))
    (<- free int (disk-free settings))
    (<- capacity str (env-capacity free settings.min-free-bytes disk-named))
    (:= disk-named capacity)
    (<- read dict (ready-dependencies settings views dependencies))
    (:= dependencies read)
    (resume (env-report (or views #()) capacity unmeasured (frozenset (.values dependencies)) sweep-failure)))
  (SweepEnvs [pinned]
    ;; 固定の集合を持ち替え、掃除を 1 歩進める(#3715 — 固定の書き・数え・選び・退け・消し・prune の全部をループの外の task で走らせ、
    ;; ループは待たず、例外も SweepFailed として周期へ返し、worker の process と job を終わらせない・走っている掃除は同時に 1 つ):
    ;;   走っていない → 始める時(sweep-due — 失敗後は SWEEP-RETRY-MS の後・それ以外は未数え・完成した root の変化・空きの変化・上限越え)
    ;;                  なら数えを起こす。そうでなく固定が変わっていれば固定の書きだけを起こす
    ;;   固定の書き中 → 終わっていれば掃除を終える(失敗なら log と状態の報告に載せ、間を空けて撃ち直す)
    ;;   数えている   → 答えが届いていれば、失敗なら log と状態の報告に載せて終え、成功なら数えの結び(tally)を持ち替えて選び・退け・消し・
    ;;                  prune の task を起こす
    ;;   消している   → 終わっていれば、失敗した片づけが在れば全部 log に出して状態の報告に載せ、無ければ終わりの 1 行を出して失敗の報告を消す
    ;; 初期値の空との比べで「変わった」と判じる最初の SweepEnvs は、worker が最初の宣言を読んだ拍の物(読む前は判断の側
    ;; policy.sweep-actions が撃たない — #3731)。ここで二重に止めない。
    (val changed (!= pinned pinned-roots))
    (:= pinned-roots pinned)
    (when changed
      (:= pins-dirty True))
    (<- now-ms int (now-epoch-ms))
    (val failed-ms (if (is sweep-failure None) None sweep-failure.at-ms))
    (var failed-this-tick #())
    (match sweeping
      None
        (do (<- ready frozenset (ready-keys views))
            (var low False)
            (when (> settings.min-free-bytes 0)
              (try
                (<- free int (disk-free settings))
                (:= low (< free settings.min-free-bytes))
                (except [error Exception]
                  (<- detail str (sweep-error-detail error))
                  (:= failed-this-tick #((SweepFailed :step "disk-free" :detail detail))))))
            (when (not failed-this-tick)
              (<- due bool (sweep-due tally ready settings.roots-cap-bytes low changed now-ms swept-ms :failed-ms failed-ms))
              (cond
                due
                  (do (val measure-write-pins pins-dirty)
                      (:= pins-dirty False)
                      (<- measuring SweepMeasuring (start-measuring settings ready measured-infos pinned-roots measure-write-pins now-ms))
                      (:= sweeping measuring))
                (and pins-dirty (is failed-ms None))
                  (do (:= pins-dirty False)
                      (<- pinning SweepPinning (start-pinning settings pinned-roots now-ms))
                      (:= sweeping pinning))
                True None)))
      (SweepPinning)
        (do (<- pin-answer (| SweepPinned SweepFailed None) (sweep-answer sweeping))
            (match pin-answer
              (SweepPinned)
                (do (when (and (is-not sweep-failure None) (= sweep-failure.step "write-pins"))
                      (:= sweep-failure None)
                      (:= report-wake True))
                    (:= sweeping None))
              (SweepFailed)
                (do (:= failed-this-tick #(pin-answer))
                    (:= sweeping None))
              None None))
      (SweepMeasuring)
        (do (<- measure-answer (| MeasuredRoots SweepFailed None) (sweep-answer sweeping))
            (match measure-answer
              (SweepFailed)
                (do (:= failed-this-tick #(measure-answer))
                    (:= sweeping None))
              (MeasuredRoots)
                (do (<- total int (roots-bytes measure-answer.infos))
                    (:= tally (RootsTally :ready sweeping.ready :bytes total :below-min-free (< measure-answer.free settings.min-free-bytes)))
                    (:= measured-infos measure-answer.infos)
                    (val remove-write-pins pins-dirty)
                    (:= pins-dirty False)
                    ;; 固定には走っている準備(pending と waiting)も足す(判断の側の観測より新しいので)。数えの間に固定になった root も入る。
                    (<- removing SweepRemoving
                        (start-removing settings measure-answer (| pinned-roots (frozenset pending) (frozenset waiting)) measure-answer.free
                                        pinned-roots remove-write-pins prune (bool (or pending waiting)) sweeping.started-ms))
                    (:= sweeping removing)
                    (:= sweep-reached True))
              None None))
      (SweepRemoving)
        (do (<- remove-answer (| SweepRemoved SweepFailed None) (sweep-answer sweeping))
            (match remove-answer
              (SweepFailed)
                (do (:= failed-this-tick #(remove-answer))
                    (:= sweeping None))
              (SweepRemoved)
                (do (:= prune remove-answer.prune)
                    (if remove-answer.failures
                        (:= failed-this-tick remove-answer.failures)
                        (do (<- (slog SWEEP-DONE-LOG :level "info" :removed (len remove-answer.keys) :leftovers (- (len remove-answer.paths) (len remove-answer.keys))
                                      :took-ms (- now-ms sweeping.started-ms)))
                            (when (is-not sweep-failure None)
                              (:= sweep-failure None)
                              (:= report-wake True))
                            (:= swept-ms now-ms)))
                    (:= sweeping None))
              None None)))
    (when failed-this-tick
      (<- #(next-fail report-changed pin-failed) tuple (noted-sweep-failure sweep-failure failed-this-tick now-ms))
      (when pin-failed
        (:= pins-dirty True))
      (:= sweep-failure next-fail)
      (when report-changed
        (:= report-wake True))
      (:= swept-ms now-ms))
    (resume None))
  (WorkerWakes [began]
    ;; 周の間の待ちを起こす物(#3871 の単位 4): 準備の子と走っている prune の子の終わり(exits)・走っている掃除の task の終わりの Future
    ;; (bells)・準備の停滞の止めの期限と roots の数え直し・失敗の撃ち直しの間隔(due)を、外側の答えに足す。期限は tick の頭の時刻 began を基準に組み立てる
    ;; (準備の停滞と掃除の判断は tick の中で読んだ時刻で判定したので、began より後の期限はまだ判定していない — #4332)。
    (<- outer WakeSet effect)
    (var dues #())
    (for [p (.values pending)]
      (<- progressed int (progressed-ms p))
      (<- stop-due (| DueAt DueNever) (prepare-stop-due began progressed settings.limits))
      (:= dues (+ dues #(stop-due))))
    (val failed-ms (if (is sweep-failure None) None sweep-failure.at-ms))
    (<- interval-due (| DueAt DueNever) (sweep-interval-due began tally settings.roots-cap-bytes swept-ms :failed-ms failed-ms))
    ;; 準備の層の空きを待つ準備が在れば、ROOM-RECHECK-MS の後に層を読み直す(空きは worker の起こさない物の終わりでも戻る)。
    (<- room-due (| DueAt DueNever)
        (due-after began (if (and waiting (is-not settings.prepare-procs None)) #((+ began ROOM-RECHECK-MS)) #())))
    (val report-due (if report-wake #((DueNow)) #()))
    (when report-wake
      (:= report-wake False))
    (<- due (| DueAt DueNow DueNever) (earliest-due (+ dues #(interval-due room-due) report-due)))
    (val bells (if (is sweeping None) #() #(sweeping.done.future)))
    (val exits (+ (tuple (gfor p (.values pending) (AwaitProcessExit p.pid)))
                  (if (is prune.pid None) #() #((AwaitProcessExit prune.pid)))))
    (<- merged WakeSet (wakes-with outer due bells exits))
    (resume merged)))
