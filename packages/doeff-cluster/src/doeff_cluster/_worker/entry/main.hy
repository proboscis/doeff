;;; doeff worker の composition root。coordinator から job と task を受け、子 process として管理する。
;;;
;;;   hy -m doeff_cluster._worker.entry.main --coordinator URL --name NAME [--provides a,b] [--exclusive a] --repo REPO --state-dir DIR
;;;     [--room-file FILE] [--prepare-file FILE] [--memory-mib N] --env-roots-cap BYTES --env-min-free BYTES [--root-link-dirs DIRS]
;;;     [--tree-mount TEMPLATE] [--tree-unmount TEMPLATE] --code-store DIR --uv-cache DIR
;;;
;;; --provides = この worker が提供する能力の名(`,` で並べる)・--exclusive = 専用の能力(provides の一部 — このどれかを要る job / task
;;; だけを受ける)。置き場所の名ではなく能力を名乗る(ADR-DOE-CLUSTER-001 R4b)。旧い --labels は受け付けない。
;;; worker が job を受けるのは coordinator からだけ — 宣言の file から生の entry と args の job を直に起こす口(旧い --desired)は無い
;;; (job は Program の値 1 つ・ADR-DOE-CLUSTER-001 R1・R7)。
;;;
;;; 入口の組み立ては 2 つに分ける: handler の組を選ぶ(production-handlers — 本番の組)と、その組の上で worker の
;;; Program を回す(worker-on)。模擬の環境(sim/local.hy の worker の世代)は、同じ worker-on を偽の宿の組(sim-host)の上で回す。
(require doeff-hy.macros [deff defk <- val var])
(val MODULE-TAGS {:context "worker" :role "main"})
(import argparse)
(import hy)
(import posixpath)
(import sys)
(import pathlib [Path])
(import doeff [run with-handlers])
(import doeff_core_effects [await-handler slog-handler state :as session-store])
(import doeff_core_effects [FileFailed MakeDirectory PathKind PathStat ReadText StatPath WriteText]
        doeff_core_effects._file_effects [file-done])
(import doeff_core_effects [os-file-handler offloaded-tree-handler offloaded-file-handler])
(import doeff_cluster._foundation.compute_pool [worker-compute-handler])
(import doeff_core_effects [subprocess-handler])
(import doeff_core_effects [os-warm-process-handler])
(import doeff_core_effects [os-proc-table-handler])
(import doeff_core_effects [process-exit-handler])
(import doeff_core_effects [os-random-handler])
(import doeff_core_effects [os-signal-stop-handler])
(import doeff_core_effects [EnvEntry ReadEnvironment ReadMachineName])
(import doeff_core_effects [RandomBytes])
(import doeff_core_effects [scheduled Spawn])
(import doeff_time [GetMonotonic async-time-handler sync-time-handler])
(import doeff_cluster._shared.core.clock [now-epoch-ms monotonic-ms-of])
(import doeff_cluster._worker.protocol.tick_pauses [tick-pauses])
(import doeff_cluster._worker.protocol.worker_wakes [no-wakes])
(import doeff_cluster._worker.protocol.coordinator_link [LinkState coordinator-link lifeline-turn lifeline-settled lifeline-ready-written])
(import doeff_cluster._worker.core.beat_policy [LIFELINE-PERIOD-SECONDS])
(import doeff_cluster._foundation.lifeline [LifelineSettings start-lifeline event-pause])
(import doeff_core_effects [http-production-handler])
(import doeff_cluster._foundation.coordinator_http [CONNECT-SECONDS PREFERRED-RECHECK-SECONDS RESEND-PAUSE-SECONDS])
(import doeff_cluster._shared.core.resend [IDEMPOTENT-DEADLINE-SECONDS])
(import doeff_cluster._shared.protocol.coordinator_route [RouteCell RouteOptions route-of])
(import doeff_cluster._shared.protocol.supplied_values [KUBE-API SERVICE-ACCOUNT-DIR SERVICE-ACCOUNT-TOKEN-FILE])
(import doeff_cluster._foundation.in_cluster_api [SERVICE-ACCOUNT-CA-PATH in-cluster-api-routed])
(import doeff_cluster._worker.protocol.pod_labels [PodLabelCell PodLabelSettings pod-job-labels])
(import doeff_cluster._shared.core.launch_rules [worker-commit-env-name])
(import doeff_cluster._worker.core.room_rules [RoomReading RoomState WorkerRoom room-of-text room-warm-services-of room-service-shares-of])
(import doeff_cluster._worker.core.load_rules [HostLoad load-paths-under])
(import doeff_cluster._worker.entry.host_load [os-host-counters])
(import doeff_cluster._worker.core.launch [CHILD-ENV-ALLOWED CHILD-ENV-PREFIXES child-environ-names])
(import doeff_cluster._worker.protocol.lease_release [lease-release])
(import doeff_cluster._foundation.process_versions [this-process-versions clock-ticks])
(import doeff_cluster._foundation.file_notices [file-notices])
(import doeff_cluster._shared.intent.protocol [ClusterTiming])
(import doeff_cluster._shared.core.timing_rules [SelfStopSpans ReassignTooEarly timing-outlasts-the-self-stop])
(import doeff_cluster._shared.core.capabilities [capabilities-of])
(import doeff_cluster._worker.core.program [run-worker])
(import doeff_cluster._worker.intent.worker_model [WorkerPolicy WorkerState CodeLayout])
(import doeff_cluster._worker.core.shim_timing [ShimSpans ShimOutlastsTheKill shim-spans shim-ends-before-the-kill])
(import doeff_cluster._worker.protocol.process_host [HostSettings process-host])
(import doeff_cluster._worker.protocol.memory_watch [MemoryWatchSettings MemoryCell memory-watch-loop])
(import doeff_cluster._worker.protocol.eviction_line [EvictionSettings CliLayerSettings CommandLayerSettings BoxLayerSettings])
(import doeff_cluster._worker.core.eviction_rules [EVICTION-MARGIN-BYTES CLI-TURN-BYTES CLI-TURN-SLOTS kernel-bytes-of layer-memory-max
                                                  layout-limited-layers layer-floors-of layout-layer-names pods-dir-of])
(import doeff_cluster._worker.protocol.supplied_hold [SuppliedHoldSettings SuppliedHoldCell supplied-hold-loop])
(import doeff_cluster._worker.protocol.warm_host [WarmSettings warm-host])
(import doeff_cluster._worker.protocol.hosted_host [HostedCell HostedSettings hosted-host])
(import doeff_cluster._worker.core.hosted_rules [SOCKET-VAR :as HOSTED-SOCKET-VAR hosted-root-of hosted-socket-of])
(import doeff_cluster._worker.entry.hosted_socket [hosted-serve-loop])
(import doeff_cluster._foundation.line_socket [LineInbox open-line-inbox])
(import doeff_cluster._worker.core.places [worker-places])
(import doeff_cluster._worker.protocol.probes [ProbeSettings probe-host])
(import doeff_cluster._worker.protocol.code_store [CodeSettings code-host PREPARE-TOOL])
(import doeff_cluster._worker.protocol.world [local-host])
(import doeff_cluster._worker.protocol.leaving_observer [leaving-observer])
(import doeff_cluster._worker.protocol.memory_observer [memory-observer])
(import doeff_cluster._worker.protocol.env_store [EnvSettings env-host])
(import doeff_cluster._worker.core.env_upkeep [prepare-layer-dir])
(import doeff_cluster._worker.protocol.process_clock [process-clock])
(import doeff_cluster._worker.core.job_cgroup [CGROUP-ROOT SHARED-CGROUP job-cgroup-procs layer-cpu-pressure layer-subgroup-procs service-shares-of])
(import doeff_cluster._worker.protocol.job_cgroup [job-cgroup-placer])
(import doeff_cluster._worker.core.boot_timing [BOOT-STARTED-VAR BOOT-EXEC-VAR read-boot-marks])
(import doeff_cluster._shared.core.native_wheel [current-platform])
(import doeff_cluster._worker.protocol.status_file [status-file])
(import doeff_cluster._foundation.host_contract [HOST-CONTRACT])
(import doeff_cluster._shared.core.run_context_rules [worker-context-environ])
(import doeff_cluster._worker.entry.line_stamp [WORKER-LOG-ENV-NAMES worker-log-plan process-lines])
(import doeff_cluster._worker.core.task_record [TaskRecordTarget])
(import doeff_cluster._worker.core.worker_settings [TASK-RECORD-ENV-NAMES TASK-RECORD-SERVICE-VAR default-settings-file
                                                    merged-worker-settings parse-env-file resolve-task-record-target])


;; この process の世代を書く Pod の中の file の名(無ければ書かない — readinessProbe が読む)。
(val BOOT-FILE-VAR "DOEFF_WORKER_BOOT_FILE")
;; 子の job を置く兄弟の cgroup の名(無ければ子を本体と同じ cgroup で起こす・worker/core/job_cgroup)。
(val JOB-CGROUP-VAR "DOEFF_WORKER_JOB_CGROUP")
;; 機体の測り(CPU の刻み・memory・PSI)を読む、/proc と同じ並びの代わりの dir(無ければ /proc — worker/core/load_rules の
;; load-paths-under)。手元の 1 台の cluster が静かな機体の代役を置いて渡す(sim/machine の QuietMachine)。task の層の PSI は替えない。
(val LOAD-DIR-VAR "DOEFF_WORKER_LOAD_DIR")
;; 常駐の job の shim を置く兄弟の cgroup の名(無ければ置き分けない・worker/core/job_cgroup の service の類)。
(val SERVICE-CGROUP-VAR "DOEFF_WORKER_SERVICE_CGROUP")
;; 常駐の job の CPU の取り分の名と重み(空白で並べた「<名>=<重み>」— 無ければ services の層を分けない・worker/core/job_cgroup の「取り分」)。
(val SERVICE-SHARES-VAR "DOEFF_WORKER_SERVICE_SHARES")
;; 兄弟の cgroup.procs を書く cgroup v2 の見えの根(起動の script の層 — deploy/boot.sh の WORKER_CGROUP_LAYOUT が書ける見えを置く。無ければ
;; /sys/fs/cgroup)。在れば job の子へも渡す(子が自分の子を、機体の配備が宣言した層へ置けるように)。
(val CGROUP-DIR-VAR "DOEFF_WORKER_CGROUP_DIR")
;; host の cgroupfs を書ける形で置いた場所(機体の配備の cgroup の層の部品 cgroup-layers〔上に載る系の宣言〕が置く)と、cgroup の層の宣言
;; (deploy/boot.sh の「cgroup の層」)。両方と CGROUP-DIR-VAR が在り、worker の container が kubelet の kubepods の下に居る Pod の worker は、
;; 見張りの回ごとに kubelet の追い出しの線までの空きを数え、jobs の層(JOB-CGROUP-VAR)の memory.max をその空きから掛け直す
;; (worker/protocol/eviction_line — 宣言の jobs の memory.max はその上限)。
(val CGROUP-HOST-VAR "WORKER_CGROUP_HOST")
(val CGROUP-LAYOUT-VAR "WORKER_CGROUP_LAYOUT")
;; keeper の版の準備を置く兄弟の cgroup の名(deploy/boot.sh の keeper_swap — 層の宣言に memory.max が在る時だけ使う)と、keeper が世代に
;; 渡す準備の空きの file(worker/protocol/eviction_line の room-file)と、機体の宣言の余裕(kernel の memory の綴り — 追い出しの線の手前に
;; 残す余裕の床・無ければ worker/core/eviction_rules の EVICTION-MARGIN-BYTES)。
(val PREPARE-CGROUP-VAR "DOEFF_WORKER_PREPARE_CGROUP")
(val PREPARE-ROOM-FILE-VAR "DOEFF_WORKER_PREPARE_ROOM_FILE")
;; keeper の読む版の file。この名と、keeper がこの世代に渡した版(shared/core/launch_rules の worker-commit-env-name — deploy/boot.sh の
;; keeper_start)が両方在る世代は、版の file の版が自分の版と違い準備がまだ走っていない間、準備の足しうる量を新しい受けの外に取り置く
;; (worker/core/eviction_rules の頭の註の準備を待つ間の取り置き)。
(val VERSION-FILE-VAR "WORKER_VERSION_FILE")
;; keeper がこの世代を退かせる時に置く印の file(deploy/boot.sh が keeper の世代にだけ渡す — keeper_retire の draining)。印を読んだ後の
;; 見張りは cgroup の層の memory.max と keeper の file を書かない(worker/protocol/eviction_line の頭の註の退いた世代)。
(val RETIRED-FILE-VAR "DOEFF_WORKER_RETIRED_FILE")
(val EVICTION-MARGIN-VAR "WORKER_EVICTION_MARGIN")
;; 会話の CLI の層(上に載る系の仕事を余りの空きで受ける機体の限る層 — 層の名は上に載る系の会話の受け手と同じ clis)の天井の機体の
;; 宣言(kernel の memory の綴り)。在る機体だけ、worker は見張りの回ごとに clis の層の memory.max を宣言の静的な値(床)と天井の間で
;; 掛け直す(worker/core/eviction_rules の頭の註の会話の CLI の層)。天井は job の子へ CLI-CEILING-CHILD-VAR(byte の数)で渡す — turn-host が
;; 生かす CLI の本数の上限を天井から導く(起動の時の clis の memory.max は、その刻の空きで決まった値なので本数の元にならない)。
(val CLI-LAYER "clis")
;; 上に載る系の命令の層の名(deploy/boot.sh の層の宣言 — memory.max を worker/core/eviction_rules の頭の註の命令の層で掛け直す)。
(val COMMAND-LAYER "commands")
(val CLI-CEILING-VAR "WORKER_CLI_LAYER_CEILING")
(val CLI-CEILING-CHILD-VAR "DOEFF_WORKER_CLI_CEILING")
;; 上に載る系が会話の CLI の層に残させる余白(byte の数)を書く file の機体の宣言(絶対の path — worker/core/eviction_rules の頭の註の帳面の 2')。
;; worker は見張りの回ごとに読み、clis の今の使いの上に、置いた task の取り置きと jobs の層の受けより先に残す。数は上に載る系が持ち、worker は
;; 写しを持たない。path は job の子へ CLI-KEPT-FILE-CHILD-VAR で渡す(書くのは上に載る系の子)。CLI-CEILING-VAR の無い機体の宣言は起動を断る。
(val CLI-KEPT-FILE-VAR "WORKER_CLI_KEPT_FILE")
(val CLI-KEPT-FILE-CHILD-VAR "DOEFF_WORKER_CLI_KEPT_FILE")
;; 会話の CLI の層の需要の余白の機体の宣言(worker/core/eviction_rules の頭の註の会話の CLI の層の帳面の 5): 会話の CLI 1 本の要り(kernel の
;; memory の綴り)と、使いに出る前に受けてよい本数 k(0 以上の整数)。余白 = 1 本の要り × k。無ければ eviction_rules の CLI-TURN-BYTES と
;; CLI-TURN-SLOTS。CLI-CEILING-VAR の無い機体(clis を掛け直さない)の宣言は起動を断る。
(val CLI-TURN-BYTES-VAR "WORKER_CLI_TURN_BYTES")
(val CLI-TURN-SLOTS-VAR "WORKER_CLI_TURN_SLOTS")
;; container の中の限る層(jobs と clis の外で memory.max を持つ層)の余地の機体の宣言(空白で並べた「<層の名>=<kernel の memory の綴り>」 —
;; worker/core/eviction_rules の頭の註の container の中の限る層)。名指した層だけ、worker は回ごとに memory.max を回収で返らない量 + 余地
;; (宣言の静的な値を天井)に掛け直す。CLI-CEILING-VAR の無い機体(container の中の空きを数えない)・層の宣言に memory.max の無い層・
;; jobs と clis・余地が静的な値より大きい宣言は起動を断る。
(val LAYER-FLOORS-VAR "WORKER_LAYER_FLOORS")
;; task の層(jobs)の天井の機体の宣言(kernel の memory の綴り)。在る機体だけ、worker は jobs の層の memory.max を宣言の静的な値で切らず、
;; 追い出しまでの空きと container の中の空きで決めた値を天井で切る(worker/core/eviction_rules の頭の註の jobs の層の天井)。container の中の
;; 空きを数えるのは会話の CLI の層を掛け直す機体だけなので、CLI-CEILING-VAR の無い機体の宣言は起動を断る。
(val JOBS-CEILING-VAR "WORKER_JOBS_LAYER_CEILING")
;; 実行環境の service も、その root の待ちの子から分けて起こすか(WorkerPolicy.warm-services)。値は on か off
;; (無ければ枠の file の自分の行の warmServices・それも無ければ off)。それ以外の綴りは起動を断る(黙って off に倒れない)。
(val WARM-SERVICES-VAR "DOEFF_WORKER_WARM_SERVICES")
;; 温める表の行の root にも待ちの子を起こすか(WorkerPolicy.warm-table-children)。値は on か off(無ければ on — 今までどおり)。
;; task の来ない機体の配備が off にする。それ以外の綴りは起動を断る(黙って倒れない)。
(val WARM-TABLE-CHILDREN-VAR "DOEFF_WORKER_WARM_TABLE_CHILDREN")
;; この worker の Pod の metadata.uid(worker の雛形が downward API で置く)。在り、node の名(--node)も在る時だけ、
;; 置かれた常駐の job を自分の Pod の label に写す(worker/protocol/pod_labels)。Pod の外の worker には無い。
(val POD-UID-VAR "POD_UID")
;; 起動の時に機体の環境から 1 度読む名(子へ渡す --pass-env の名と版の識別の env のキーの外)の表。machine-env を読む所(.get machine-env <名>)は
;; この表の名だけを読む — 表に無い名は machine-env に入らず、機体が宣言しても読みはいつも空になる(11-12 に入れた CLI-KEPT-FILE-VAR が
;; 11-29 まで一度も効かなかった)。表と読む所の揃いは tests/test_worker_machine_env_names が守る。
(val MACHINE-ENV-NAMES
  (+ #(BOOT-FILE-VAR BOOT-STARTED-VAR BOOT-EXEC-VAR JOB-CGROUP-VAR LOAD-DIR-VAR SERVICE-CGROUP-VAR SERVICE-SHARES-VAR CGROUP-DIR-VAR
       CGROUP-HOST-VAR CGROUP-LAYOUT-VAR WARM-SERVICES-VAR WARM-TABLE-CHILDREN-VAR POD-UID-VAR PREPARE-CGROUP-VAR PREPARE-ROOM-FILE-VAR
       VERSION-FILE-VAR RETIRED-FILE-VAR EVICTION-MARGIN-VAR CLI-CEILING-VAR CLI-KEPT-FILE-VAR JOBS-CEILING-VAR CLI-TURN-BYTES-VAR
       CLI-TURN-SLOTS-VAR LAYER-FLOORS-VAR TASK-RECORD-SERVICE-VAR)
     ;; TASK-RECORD-ENV-NAMES の残りの名(job の log の送り先)はこの名の列に在る。
     WORKER-LOG-ENV-NAMES))


(defk pod-label-parts [pod-uid node]
  {:pre [(: pod-uid (| str None)) (: node str)] :post [(: % (| tuple None))] :tags {:context "worker" :role "main"}}
  "Pod の job の label の答え手(worker/protocol/pod_labels)の設定と入れ物を、Pod の uid と node の名が揃った
   worker にだけ作るため(答え = #(設定 入れ物)・None = 写さない — Pod の外の worker)。身元と宛先は k8s が Pod に置く ServiceAccount の dir と
   自区画の API server。"
  (if (and pod-uid node)
      #((PodLabelSettings :api KUBE-API :token-file SERVICE-ACCOUNT-TOKEN-FILE
                          :namespace-file (+ SERVICE-ACCOUNT-DIR "/namespace") :node node :pod-uid pod-uid)
        (PodLabelCell))
      None))


(defk cli-ceiling-bytes [machine-env]
  {:pre [(: machine-env dict)] :post [(: % (| int None))] :tags {:context "worker" :role "main"}}
  "機体の宣言の会話の CLI の層の天井(CLI-CEILING-VAR)を byte の数にするため(None = 宣言が無い — 掛け直さない)。max・読めない綴りは
   起動を断る(ValueError — 天井の無いまま貸さない)。"
  (val declared (.get machine-env CLI-CEILING-VAR))
  (when (not declared)
    (return None))
  (<- read (| int None) (kernel-bytes-of declared))
  (when (is read None)
    (raise (ValueError (.format "{} は byte の数で書く(max は天井にならない)" CLI-CEILING-VAR))))
  read)


(defk cli-turn-bytes [machine-env]
  {:pre [(: machine-env dict)] :post [(: % int) (>= % 0)] :tags {:context "worker" :role "main"}}
  "会話の CLI 1 本の要り(CLI-TURN-BYTES-VAR の註 — 需要の余白の元で、需要の余白の貸しが clis に残す量の元)を機体の宣言から求めるため。
   無い欄は既定の値。max・読めない綴りは起動を断る(ValueError)。"
  (val declared (.get machine-env CLI-TURN-BYTES-VAR))
  (when (not declared)
    (return CLI-TURN-BYTES))
  (<- read (| int None) (kernel-bytes-of declared))
  (when (is read None)
    (raise (ValueError (.format "{} は byte の数で書く(max は 1 本の要りにならない)" CLI-TURN-BYTES-VAR))))
  read)


(defk cli-turn-room-bytes [machine-env]
  {:pre [(: machine-env dict)] :post [(: % int) (>= % 0)] :tags {:context "worker" :role "main"}}
  "会話の CLI の層の需要の余白(1 本の要り × k — CLI-TURN-BYTES-VAR の註)を機体の宣言から求めるため。無い欄は既定の値。max・読めない
   綴り・0 以上の整数でない本数は起動を断る(ValueError)。"
  (<- need int (cli-turn-bytes machine-env))
  (var slots CLI-TURN-SLOTS)
  (val counted (.strip (.get machine-env CLI-TURN-SLOTS-VAR "")))
  (when counted
    (when (not (.isdigit counted))
      (raise (ValueError (.format "{} は 0 以上の整数で書く: {!r}" CLI-TURN-SLOTS-VAR counted))))
    (:= slots (int counted)))
  (* need slots))


(defk box-layers-of [machine-env cgroup-dir layout jobs]
  {:pre [(: machine-env dict) (: cgroup-dir str) (: layout str) (: jobs str)] :post [(: % tuple)] :tags {:context "worker" :role "main"}}
  "container の中の空きから取り置く限る層(jobs と clis の外で memory.max を持つ層 — BoxLayerSettings の tuple)を、層の宣言と機体の宣言の
   層の余地(LAYER-FLOORS-VAR)から作るため。余地を名指した層が限る層に無い・余地が静的な値より大きい宣言は起動を断る(ValueError)。"
  (<- limited tuple (layout-limited-layers layout #(jobs CLI-LAYER)))
  (<- floors tuple (layer-floors-of (.get machine-env LAYER-FLOORS-VAR "")))
  (val names (tuple (gfor layer limited layer.name)))
  (for [declared floors]
    (when (not-in declared.name names)
      (raise (ValueError (.format "{} の層 {} は {} の memory.max を持つ jobs と {} の外の層でない" LAYER-FLOORS-VAR declared.name
                                  CGROUP-LAYOUT-VAR CLI-LAYER)))))
  (var layers #())
  (for [layer limited]
    (val floor (next (gfor f floors :if (= f.name layer.name) f.bytes) None))
    (when (and (is-not floor None) (> floor layer.cap-bytes))
      (raise (ValueError (.format "{} の層 {} の余地 {} が memory.max {} より大きい" LAYER-FLOORS-VAR layer.name floor layer.cap-bytes))))
    (:= layers (+ layers #((BoxLayerSettings :name layer.name :dir (+ cgroup-dir "/" layer.name) :cap-bytes layer.cap-bytes
                                             :floor-bytes floor)))))
  layers)


(defk cli-layer-settings-of [machine-env cgroup-dir layout jobs]
  {:pre [(: machine-env dict) (: cgroup-dir str) (: layout str) (: jobs (| str None))] :post [(: % (| CliLayerSettings None))]
   :tags {:context "worker" :role "main"}}
  "会話の CLI の層の掛け直しの設定を作るため(CLI-CEILING-VAR の註): 天井の宣言が無ければ None。天井が在るのに、層の宣言に clis の
   memory.max(床)か jobs の層が無い・天井が床より小さい起動は断る(ValueError)。天井の無い機体が需要の余白か層の余地を宣言した起動も
   断る(掛け直さない層の宣言を黙って捨てない)。container の中の空きから取り置く層は box-layers-of。"
  (<- ceiling (| int None) (cli-ceiling-bytes machine-env))
  (when (is ceiling None)
    (val stray (lfor name #(CLI-TURN-BYTES-VAR CLI-TURN-SLOTS-VAR LAYER-FLOORS-VAR CLI-KEPT-FILE-VAR) :if (.strip (.get machine-env name "")) name))
    (when stray
      (raise (ValueError (.format "{} は {} を宣言した機体だけが置ける" (.join "・" stray) CLI-CEILING-VAR))))
    (return None))
  (<- floor (| int None) (layer-memory-max layout CLI-LAYER))
  (when (or (is floor None) (not jobs))
    (raise (ValueError (.format "{} を宣言した機体は、{} に {} の層の memory.max と jobs の層を置く" CLI-CEILING-VAR CGROUP-LAYOUT-VAR CLI-LAYER))))
  (when (< ceiling floor)
    (raise (ValueError (.format "{} {} が {} の層の memory.max {} より小さい" CLI-CEILING-VAR ceiling CLI-LAYER floor))))
  (<- turn-room int (cli-turn-room-bytes machine-env))
  (<- turn int (cli-turn-bytes machine-env))
  (<- layers tuple (box-layers-of machine-env cgroup-dir layout jobs))
  (<- kept-file str (cli-kept-file-of machine-env))
  (CliLayerSettings :dir (+ cgroup-dir "/" CLI-LAYER) :floor-bytes floor :ceiling-bytes ceiling :container-dir cgroup-dir
                    :turn-room-bytes turn-room :turn-bytes turn :layers layers :kept-file kept-file))


(defk cli-layer-cpu-pressure [machine-env]
  {:pre [(: machine-env dict)] :post [(: % (| str None))] :tags {:context "worker" :role "main"}}
  "機体の測りが会話の CLI の層の CPU の PSI を読む file を決めるため(worker/core/load_rules の頭の註 — 名乗るだけで worker は使わない):
   層の宣言 CGROUP-LAYOUT-VAR に CLI-LAYER が在り、層の親 CGROUP-DIR-VAR が在る機体は <層の親>/clis/cpu.pressure。どちらかが無い機体は
   None(読まない)。天井の宣言(CLI-CEILING-VAR)の有無に依らない — 層を床の静的な上限のまま置く機体でも CLI はこの層で走る。"
  (val cgroup-dir (.get machine-env CGROUP-DIR-VAR ""))
  (<- names tuple (layout-layer-names (.get machine-env CGROUP-LAYOUT-VAR "")))
  (if (and cgroup-dir (in CLI-LAYER names))
      (+ cgroup-dir "/" CLI-LAYER "/cpu.pressure")
      None))


(defk hosted-layers-of [machine-env]
  {:pre [(: machine-env dict)] :post [(: % (| dict None))] :tags {:context "worker" :role "main"}}
  "預かりの process を置ける cgroup の層(層の名 → cgroup.procs — worker/protocol/hosted_host の HostedSettings.layers)を起動の時に 1 度
   だけ決めるため: 層の親 CGROUP-DIR-VAR と層の宣言 CGROUP-LAYOUT-VAR が在る機体は、宣言の層のうち cgroup.procs の在る層(会話の CLI の
   層 clis と同じ綴り <層の親>/<名>)。どちらかが無い機体(native の機体・macOS)は None(層を頼まれても今の置き方のまま起こす)。"
  (val cgroup-dir (.get machine-env CGROUP-DIR-VAR ""))
  (<- names tuple (layout-layer-names (.get machine-env CGROUP-LAYOUT-VAR "")))
  (when (or (not cgroup-dir) (not names))
    (return None))
  (var layers {})
  (for [name names]
    (val procs (+ cgroup-dir "/" name "/cgroup.procs"))
    (<- seen (| PathStat FileFailed) (StatPath procs))
    (when (and (isinstance seen PathStat) (= seen.kind PathKind.FILE))
      (:= layers (| layers {name procs}))))
  layers)


(deff hosted-inbox-of [path]  ; cannot be a defk: 起動の時に Program の外で口の受けの thread を立てる(Program の外の資源)
  {:pre [(: path str)] :post [(: % (| LineInbox None))] :tags {:context "worker" :role "main"}}
  "預かりの process の口(worker/entry/hosted_socket)の受けを開くため。開けなければ訳を 1 行出して None(口を持たずに起きる — job は
   今の形〔自分の木の中に起こす〕へ戻る。口の無い事で worker の起動を止めない)。"
  (try
    (open-line-inbox path)
    (except [error OSError]
      (print (.format "worker: 預かりの process の口 {} を開けない — 口を持たずに起きます: {!r}" path error) :file sys.stderr :flush True)
      None)))


(defk cli-kept-file-of [machine-env]
  {:pre [(: machine-env dict)] :post [(: % str)] :tags {:context "worker" :role "main"}}
  "上に載る系が clis に残させる余白の file の宣言(CLI-KEPT-FILE-VAR の註)を読むため(\"\" = 宣言が無い)。絶対の path でない宣言は起動を断る
   (ValueError — 子と worker の作業 dir が違うと別の file を読む)。"
  (val declared (.strip (.get machine-env CLI-KEPT-FILE-VAR "")))
  (when (and declared (not (.startswith declared "/")))
    (raise (ValueError (.format "{} は絶対の path で書く: {!r}" CLI-KEPT-FILE-VAR declared))))
  declared)


(defk cli-ceiling-environ [machine-env]
  {:pre [(: machine-env dict)] :post [(: % dict)] :tags {:context "worker" :role "main"}}
  "会話の CLI の層の天井(CLI-CEILING-VAR の註 — byte の数)と、clis に残させる余白の file(CLI-KEPT-FILE-VAR の註)を job の子へ渡す env に
   するため。宣言が無い物は渡さない。"
  (<- ceiling (| int None) (cli-ceiling-bytes machine-env))
  (<- kept-file str (cli-kept-file-of machine-env))
  (| (if (is ceiling None) {} {CLI-CEILING-CHILD-VAR (str ceiling)})
     (if kept-file {CLI-KEPT-FILE-CHILD-VAR kept-file} {})))


(defk jobs-ceiling-bytes [machine-env cap clis]
  {:pre [(: machine-env dict) (: cap (| int None)) (: clis (| CliLayerSettings None))] :post [(: % (| int None))]
   :tags {:context "worker" :role "main"}}
  "機体の宣言の task の層の天井(JOBS-CEILING-VAR)を byte の数にするため(None = 宣言が無い — jobs の層は宣言の静的な値 cap で切る)。
   max・読めない綴り・jobs の層の memory.max(cap)が無い・会話の CLI の層を掛け直さない(clis が None — container の中の空きを数えない)・
   天井が cap より小さい宣言は起動を断る(ValueError — container の中の空きを見ずに静的な値の上へ広げない)。"
  (val declared (.get machine-env JOBS-CEILING-VAR))
  (when (not declared)
    (return None))
  (<- read (| int None) (kernel-bytes-of declared))
  (when (is read None)
    (raise (ValueError (.format "{} は byte の数で書く(max は天井にならない)" JOBS-CEILING-VAR))))
  (when (or (is cap None) (is clis None))
    (raise (ValueError (.format "{} を宣言した機体は、{} に jobs の層の memory.max を置き、{} も宣言する" JOBS-CEILING-VAR CGROUP-LAYOUT-VAR
                                CLI-CEILING-VAR))))
  (when (< read cap)
    (raise (ValueError (.format "{} {} が jobs の層の memory.max {} より小さい" JOBS-CEILING-VAR read cap))))
  read)


(defk eviction-settings-of [machine-env node in-pod]
  {:pre [(: machine-env dict) (: node str) (: in-pod bool)] :post [(: % (| EvictionSettings None))] :tags {:context "worker" :role "main"}}
  "機体の memory の見張りが追い出しの線を数え、jobs の層の上限を掛け直すための設定を、起動の時に 1 度だけ作るため(CGROUP-HOST-VAR の
   註)。in-pod = API server を区画の CA で検める口を組む Pod の worker か(Node の宣言をその口で読む)。Pod の外・node の名が無い・
   host の cgroupfs か cgroup の層が無い・kubelet の kubepods の下に居ない worker は None(線を数えず、機体の MemAvailable で見張る)。
   jobs の層の宣言の値を読めない起動は断る(ValueError — 上限の無いまま掛け直さない)。準備の層(PREPARE-CGROUP-VAR)は層の宣言に
   memory.max が在る時だけ数え、機体の宣言の余裕(EVICTION-MARGIN-VAR)を読めない起動も断る(ValueError)。jobs の層の天井
   (JOBS-CEILING-VAR)は jobs-ceiling-bytes が読む。版の file と自分の版は、keeper の読む準備の空きの file と揃って在る世代だけ渡す
   (VERSION-FILE-VAR の註)。"
  (val host-root (.get machine-env CGROUP-HOST-VAR))
  (val cgroup-dir (.get machine-env CGROUP-DIR-VAR))
  (when (or (not in-pod) (not node) (not host-root) (not cgroup-dir))
    (return None))
  (<- pods-dir (| str None) (pods-dir-of cgroup-dir host-root))
  (when (is pods-dir None)
    (return None))
  (val layout (.get machine-env CGROUP-LAYOUT-VAR ""))
  (val jobs (.get machine-env JOB-CGROUP-VAR))
  (<- cap (| int None) (layer-memory-max layout (or jobs "")))
  (val prepare (.get machine-env PREPARE-CGROUP-VAR))
  (<- prepare-cap (| int None) (layer-memory-max layout (or prepare "")))
  (val declared (.get machine-env EVICTION-MARGIN-VAR))
  (var margin EVICTION-MARGIN-BYTES)
  (when declared
    (<- read (| int None) (kernel-bytes-of declared))
    (when (is read None)
      (raise (ValueError (.format "{} は byte の数で書く(max は余裕にならない)" EVICTION-MARGIN-VAR))))
    (:= margin read))
  (<- clis (| CliLayerSettings None) (cli-layer-settings-of machine-env cgroup-dir layout jobs))
  (<- jobs-ceiling (| int None) (jobs-ceiling-bytes machine-env cap clis))
  (<- command-cap (| int None) (layer-memory-max layout COMMAND-LAYER))
  (val room-file (if (is prepare-cap None) None (.get machine-env PREPARE-ROOM-FILE-VAR)))
  (val version-file (.get machine-env VERSION-FILE-VAR))
  (<- commit-var str (worker-commit-env-name))
  (val own-version (.get machine-env commit-var))
  (val keeps (and room-file version-file own-version))
  (EvictionSettings :clis clis :commands (if (is command-cap None) None (CommandLayerSettings :dir (+ cgroup-dir "/" COMMAND-LAYER) :cap-bytes command-cap :name COMMAND-LAYER))
                    :version-file (if keeps version-file None) :own-version (if keeps own-version None)
                    :retired-file (or (.get machine-env RETIRED-FILE-VAR) None)
                    :api KUBE-API :token-file SERVICE-ACCOUNT-TOKEN-FILE :node node :pods-dir pods-dir :host-root host-root
                    :jobs-dir (if jobs (+ cgroup-dir "/" jobs) None) :jobs-cap-bytes cap :jobs-ceiling-bytes jobs-ceiling
                    :prepare-dir (if (is prepare-cap None) None (+ cgroup-dir "/" prepare)) :prepare-cap-bytes prepare-cap
                    :room-file room-file :margin-bytes margin
                    ;; 持つ区画の上限を書く層の dir の親(ADR-DOE-CLUSTER-005 R3 — 層 <名> は cgroup-dir/<名>)。
                    :layers-dir cgroup-dir))


(defk boot-file-written [path boot]
  {:pre [(: path (| str None)) (: boot str)] :post [(: % None)] :tags {:context "worker" :role "main"}}
  "この process の世代を Pod の中の file へ書くため(BOOT-FILE-VAR — 無ければ書かない)。readinessProbe が「coordinator の見る worker が
   この Pod の物か」を比べる(drain_client.ready-of)— 同じ node の前の Pod と名が同じなので、名だけでは見分けられない。書きは file の
   effect(置き換えで書く — 読み手が書きかけを見ない)で、答え手は入口が並べる os-file-handler。"
  (when path
    (<- (file-done (WriteText path (+ boot "\n") :replace True))))
  None)


(defn #^ (| bool str) warm-services-of [#^ (| str None) value]  ; cannot be a defk: 起動の setv の連なり(Program の外)で値を読む
  "WARM-SERVICES-VAR の値を方策の真偽に読むため。無い = 偽・on = 真・off = 偽。それ以外は起動を断る訳の文を返す。"
  (cond
    (is value None) False
    (= value "on") True
    (= value "off") False
    True (.format "{} は on か off で書く: {!r}" WARM-SERVICES-VAR value)))


(defn #^ (| bool str) warm-table-children-of [#^ (| str None) value]  ; cannot be a defk: 起動の setv の連なり(Program の外)で値を読む
  "WARM-TABLE-CHILDREN-VAR の値を方策の真偽に読むため。無い = 真・on = 真・off = 偽。それ以外は起動を断る訳の文を返す。"
  (cond
    (is value None) True
    (= value "on") True
    (= value "off") False
    True (.format "{} は on か off で書く: {!r}" WARM-TABLE-CHILDREN-VAR value)))


(defk boot-warm-services [room-file name value]
  {:pre [(: room-file str) (: name str) (: value (| str None))] :post [(: % (| bool str))] :tags {:context "worker" :role "main"}}
  "起動の時に service も待ちの子から分けるかを決めるため: 環境変数の値(value — WARM-SERVICES-VAR)が在ればそれ、
   無ければ枠の file(room-file — 空 = 読まない)の自分の行の warmServices、どちらも無ければ偽。枠の file は名の固定した ConfigMap の
   file で、中身を変えても Pod は作り直されない — 版の file の入れ替えで起きる新しい世代が読むので、機体ごとに Pod を作り直さずに入れられる。
   綴りの誤りは起動を断る訳の文を返す。file を読めない時は無いと同じ(枠の読み — boot-room が断るか引数へ戻る)。"
  (var found None)
  (when (and (is value None) room-file)
    (<- text (ReadText room-file))
    (when (isinstance text str)
      (<- read (| bool None str) (room-warm-services-of text name))
      (:= found read)))
  (cond
    (is-not value None) (warm-services-of value)
    (is found None) False
    True found))


(defk boot-room [room-file name memory-mib]
  {:pre [(: room-file str) (: name str) (: memory-mib (| int None))]
   :post [(: % (| WorkerRoom str))]
   :tags {:context "worker" :role "main"}}
  "起動の時に名乗る枠を決めるため: 枠の file(room-file — 空 = 読まない)の自分の行が読めればその値、読めなければ
   引数の値(--memory-mib — 省けば名乗らず、組の印は無し)。0 未満の --memory-mib は起動を断る訳の文(coordinator の heartbeat の本文の
   型と同じ範囲 — 外れた値で名乗り続けて断られない)。file を読めない事は最初の heartbeat の前の読み直し(coordinator_link.room-noted)が
   log に出し、heartbeat の roomFile で名乗る。task の置き先は手書きの数でなく機体の測った空きから coordinator が数えるので、枠に task の
   数は無い。"
  (var reading None)
  (when room-file
    (<- text (ReadText room-file))
    (:= reading (RoomReading :state RoomState.UNREADABLE :room None :reason (if (isinstance text FileFailed) text.detail "")))
    (when (isinstance text str)
      (<- read RoomReading (room-of-text text name))
      (:= reading read)))
  (cond
    (and (is-not reading None) (is-not reading.room None)) reading.room
    (and (is-not memory-mib None) (< memory-mib 0)) (.format "--memory-mib {} は 0 以上で名乗る" memory-mib)
    True (WorkerRoom :memory-mib memory-mib)))


(defk job-cgroup-placed [sibling [root CGROUP-ROOT] [var JOB-CGROUP-VAR]]
  {:pre [(: sibling (| str None)) (: root str) (: var str)] :post [(: % (| str None))] :tags {:context "worker" :role "main"}}
  "子の job を置く兄弟の cgroup の cgroup.procs の path を起動の時に 1 度だけ決めるため(var の値 — JOB-CGROUP-VAR か SERVICE-CGROUP-VAR・
   無ければ None で、子を包まない)。root = 書ける cgroup v2 の見えの根(CGROUP-DIR-VAR)。自分の cgroup は /proc/self/cgroup を file の
   効果で読む(答え手は入口が並べる os-file-handler)。読めない・兄弟が無い起動は断る(ValueError — 子を本体の cgroup で黙って走らせない。
   機体の配備が兄弟を作り忘れた事を起動の失敗で見せる)。"
  (if (is sibling None)
      None
      (do (<- own (| str FileFailed) (ReadText "/proc/self/cgroup"))
          (when (isinstance own FileFailed)
            (raise (ValueError (.format "{} を読めない: {}" own.path own.detail))))
          (<- procs str (job-cgroup-procs own sibling root))
          (<- seen (| PathStat FileFailed) (StatPath procs))
          (when (or (isinstance seen FileFailed) (!= seen.kind PathKind.FILE))
            (raise (ValueError (.format "{}={} の兄弟の cgroup が無い({})— 機体の配備が作る" var sibling procs))))
          procs)))


(defk job-shared-placed [procs]
  {:pre [(: procs (| str None))] :post [(: % (| str None))] :tags {:context "worker" :role "main"}}
  "jobs の層(procs = job-cgroup-placed の答えの層の cgroup.procs・None = 置き分けない)の下に、job の名の無い子を置く共有の子
   (worker/core/job_cgroup の SHARED-CGROUP)を起動の時に 1 度だけ作り、その cgroup.procs を答えるため(job-cgroup-placer が名の無い子を
   すべてそこへ入れる — 層そのものに process を残さないので、層の子へ io を掛けられる)。作れない起動は断る(ValueError — 置けない子を
   本体の cgroup で黙って走らせない)。"
  (if (is procs None)
      None
      (do (<- shared str (layer-subgroup-procs procs SHARED-CGROUP))
          (<- made (| FileFailed None) (MakeDirectory (posixpath.dirname shared)))
          (when (isinstance made FileFailed)
            (raise (ValueError (.format "jobs の層の共有の子 {} を作れない: {}" made.path made.detail))))
          shared)))



(defk service-shares-placed [text procs [room-file ""] [name ""]]
  {:pre [(: text (| str None)) (: procs (| str None)) (: room-file str) (: name str)] :post [(: % tuple)] :tags {:context "worker" :role "main"}}
  "機体の配備が名乗った常駐の job の CPU の取り分(text = SERVICE-SHARES-VAR の値・無ければ枠の file の自分の行の serviceShares)を
   起動の時に 1 度だけ読み、services の層
   (procs = job-cgroup-placed の答えの層の cgroup.procs)の下に共有の子と取り分の子を作るため(worker/core/job_cgroup の「取り分」)。
   答え = #(層の dir 取り分の並び 名の無い常駐の置き場の cgroup.procs)— 名乗らない機体は #(None #() procs)(今どおり層そのもの)。
   読めない宣言・services の層の無い機体・子を作れない起動は断る(ValueError — 名乗った取り分を黙って捨てない)。cpu の掛けと重みは
   宿 process_host が常駐の job を起こす前に試す(前の世代の process が層に残る間は掛からない)。"
  (var shares None)
  (when (is-not text None)
    (<- parsed (| tuple str) (service-shares-of text))
    (:= shares parsed))
  (when (and (is text None) room-file)
    (<- body (| str FileFailed) (ReadText room-file))
    (when (isinstance body FileFailed)
      (raise (ValueError (.format "serviceShares: {} を読めない: {}" room-file body.detail))))
    (<- parsed (| tuple str None) (room-service-shares-of body name))
    (:= shares parsed))
  (when (is shares None)
    (return #(None #() procs)))
  (when (isinstance shares str)
    (raise (ValueError (.format "{} / serviceShares を読めない: {}" SERVICE-SHARES-VAR shares))))
  (when (is procs None)
    (raise (ValueError (.format "{} は {} の層の下を分ける — 層の名が無い" SERVICE-SHARES-VAR SERVICE-CGROUP-VAR))))
  (val layer (posixpath.dirname procs))
  (for [name #(SHARED-CGROUP #* (gfor share shares (get share 0)))]
    (<- made (| FileFailed None) (MakeDirectory (posixpath.join layer name)))
    (when (isinstance made FileFailed)
      (raise (ValueError (.format "services の層の子 {} を作れない: {}" made.path made.detail)))))
  #(layer shares (! (layer-subgroup-procs procs SHARED-CGROUP))))


(defk cgroup-dir-environ [cgroup-dir]
  {:pre [(: cgroup-dir (| str None))] :post [(: % dict)] :tags {:context "worker" :role "main"}}
  "書ける cgroup v2 の見えの根(CGROUP-DIR-VAR)を job の子へ渡す env にするため(子が自分の子を、機体の配備が
   宣言した層へ置けるように)。無ければ渡さない。"
  (if (is cgroup-dir None) {} {CGROUP-DIR-VAR cgroup-dir}))


(defk machine-name-of [node]
  {:pre [(: node str)] :post [(: % str)] :tags {:context "worker" :role "main"}}
  "task の終わりの行が名乗る機体の名(resource の host.name と欄 node — worker/core/task_record)を決めるため: 起動の引数 --node(k8s の
   node の名・機体の配備が置く NODE_NAME)が在ればそれ、無ければ OS の host の名(ReadMachineName — 答え手は入口が並べる subprocess-handler)。"
  (when node
    (return node))
  (<- name str (ReadMachineName))
  name)


(defk boot-settings-env [settings-file machine-env]
  {:pre [(: settings-file (| str None)) (: machine-env dict)] :post [(: % (get tuple #(dict (| str None))))]
   :tags {:context "worker" :role "main"}}
  "起動の時に設定の file(settings-file)があれば読み、container の env(machine-env)の上に重ねた dict と、読めなかった訳(正常・不在は None)を返すため。"
  (when (is settings-file None)
    (return #(machine-env None)))
  (<- st (| PathStat FileFailed) (StatPath settings-file))
  (when (isinstance st FileFailed)
    (return #(machine-env (.format "設定の file {} を読めない: {}" settings-file st.detail))))
  (when (and (isinstance st PathStat) (= st.kind PathKind.MISSING))
    (return #(machine-env None)))
  (<- raw (| str FileFailed) (ReadText settings-file))
  (when (isinstance raw FileFailed)
    (return #(machine-env (.format "設定の file {} を読めない: {}" settings-file raw.detail))))
  (<- parsed (| dict str) (parse-env-file raw))
  (when (isinstance parsed str)
    (return #(machine-env (.format "設定の file {} が崩れている: {}" settings-file parsed))))
  (<- merged dict (merged-worker-settings machine-env parsed))
  #(merged None))


(defk task-record-target-of [machine-env node]
  {:pre [(: machine-env dict) (: node str)] :post [(: % (| TaskRecordTarget str None))] :tags {:context "worker" :role "main"}}
  "task の終わりの行の送り先を、機体の env から決めるため(worker/core/task_record・worker/core/worker_settings): 行の service.name
   (TASK-RECORD-SERVICE-VAR)が無い・空なら送らない(None)。在るのに job の log の送り先の基の URL(DOEFF_JOB_LOG_OTLP)が無い・URL の形で
   ない・配備の属性(DOEFF_JOB_LOG_ATTRIBUTES)の並べ方が崩れている時は、送らずに訳の文を返す(値は文に出さない)。
   node = 起動の引数 --node(空なら OS の host の名 — machine-name-of)。"
  (val service (.strip (.get machine-env TASK-RECORD-SERVICE-VAR "")))
  (when (not service)
    (return None))
  (<- machine str (machine-name-of node))
  (<- target (| TaskRecordTarget str None) (resolve-task-record-target machine-env machine))
  target)


(defk pass-env-names [names]
  {:pre [(: names str)] :post [(: % tuple)] :tags {:context "worker" :role "main"}}
  "起動の引数 --pass-env(名を `,` で並べる)を、子 process へ渡す環境変数の名の列にするため。"
  (tuple (gfor n (.split names ",") :if (.strip n) (.strip n))))


(defk machine-environment [names]
  {:pre [(: names tuple)] :post [(: % dict)] :tags {:context "worker" :role "main"}}
  "起動の時に要る機体の環境変数(子へ渡す名・版の識別の env のキー・世代の file の名)を、在る分だけ名 → 値で読むため。読みは
   ReadEnvironment の effect で、答え手は入口が並べる subprocess-handler(本物 = os.environ)— 入口の層で os.environ を直に読まない(DOEFF106)。"
  (<- found (ReadEnvironment :names names))
  (dfor entry found entry.name entry.value))


(defk allowed-environment []
  {:pre [] :post [(: % dict)] :tags {:context "worker" :role "main"}}
  "worker の環境のうち、実行環境の job の子へ継ぐ許可表の名(CHILD-ENV-ALLOWED と LC_*)を在る分だけ名 → 値で読むため(heartbeat で
   子の環境の名を名乗る材料 — 子を起こす宿 process_host と同じ読み)。答え手は入口が並べる subprocess-handler(本物 = os.environ)。"
  (<- found (ReadEnvironment (tuple (sorted CHILD-ENV-ALLOWED)) :prefixes CHILD-ENV-PREFIXES))
  (dfor entry found entry.name entry.value))


(defk boot-name []
  {:pre [] :post [(: % str)] :tags {:context "worker" :role "main"}}
  "この process の世代の名(16 byte の乱数の 16 進 32 字 — 以前の uuid4 の hex と同じ長さ)を決めるため。乱数は RandomBytes の effect で、
   答え手は入口が並べる os-random-handler。"
  (<- noise (RandomBytes 16))
  (.hex noise))


(defk passed-environment [names environ]
  {:pre [(: names str) (: environ dict)] :post [(: % dict)]}
  "子 process へ渡す worker の環境変数(名を `,` で並べる)— 機体の設定(家や作業場所の path・預かり所の URL)を job に届けるため。
   実行環境の job の子は worker の環境を許可表でしか継がない(handlers.child-environment)ので、機体の設定は worker が名で宣言する。
   名乗った名が worker の環境に無ければ起動を止める(黙って欠いたまま job を走らせない)。資格の値そのものは渡さない(file の path を渡す)。"
  (<- wanted tuple (pass-env-names names))
  (val missing (lfor n wanted :if (not-in n environ) n))
  (when missing
    (raise (ValueError (+ "--pass-env の名が worker の環境に無い: " (.join "," missing)))))
  (dfor n wanted n (get environ n)))


(defk parse-labels [text]
  {:pre [(: text str)] :post [(: % dict)] :tags {:context "worker" :role "main" :reads "env"}}
  "起動の引数 `名=版,…`(--tools)を、heartbeat で名乗る道具の名 → 版にするため。"
  (dict (gfor kv (.split text ",") :if kv (.split kv "=" 1))))


(defk production-handlers [host probes link link-cell link-options watch-cell lease-cell status-path codes envs warm boot-file memory-cell
                           [job-procs None] [pod-labels None] [hosted None] [hosted-cell None]]
  {:pre [(: host HostSettings) (: probes ProbeSettings) (: link LinkState) (: link-cell RouteCell) (: link-options RouteOptions)
         (: watch-cell RouteCell) (: lease-cell RouteCell) (: status-path str) (: codes CodeSettings) (: envs EnvSettings)
         (: warm WarmSettings) (: boot-file (| str None)) (: memory-cell MemoryCell) (: job-procs (| str None))
         (: pod-labels (| tuple None)) (: hosted (| HostedSettings None)) (: hosted-cell (| HostedCell None))
         (= (is hosted None) (is hosted-cell None))]
   :post [(: % list)] :tags {:context "worker" :role "main"}}
  "本番の handler の組(外側が先 — with-handlers の順)。process-host・warm-host・probe-host・code-host・env-host の session の値(子の表・
   待ちの子の表・検めの記録・木と root の準備の記録)は外側の session-store が持つ。status-file は焼きの経過の秒を CodeTimings で問うので、
   code-host はその外側に置く。coordinator-link は状態の報告を受けた後、同じ効果を外側の status-file へ回す。待ちの子へ頼む効果
   (ForkFromWarm・PollWarmChild・SignalWarmChild・WriteWarmChildInput — process-host が出す)の本物の答え手は os-warm-process-handler(#3646)で、
   service の子の入力の pipe の書き口の表を session に持つので session-store の内側に置く。木の数えと消しと
   様子つきの歩き(MeasureTree・RemoveTree・StatTree)は offloaded-tree-handler が thread で待つ — env-host の掃除の task が詰まった disk の
   上で木を数え・消す間も、10 万の file の bytecode の保存先を歩く間も、調整ループ(heartbeat)は回り続ける(#3715)。歩きの答えから
   消す物を選ぶ純粋な計算(Compute)は worker-compute-handler が pool の thread で待つ(数十万の entry の選びの間も同じく回る)。tick が触る同期の file の効果(WriteText・ReadText・StatPath・ListDirectory・MakeDirectory・RenamePath・ReadDiskFree)も offloaded-file-handler が thread で待つ。止めの合図(SIGTERM・SIGINT)は核の os-signal-stop-handler が答える — 信号の受け手を
   最初の止めの問いで据え、その箱を session-store に置く(#3871 の単位 3)。Pod の止まりの観測(ObserveLeaving — local-host が問う)は
   leaving-observer が世代の file(boot-file — 無ければ止まりを読まない)の隣の印を、この process の世代(link.boot)と比べて答える(AL-D2p —
   印の書き手と形の module leaving_mark は読まない)。機体の memory の見張りが読む process の表と、止める SignalPid は os-proc-table-handler
   が答える(見張りが問う job の根 ObserveJobRoots は process-host・/proc/meminfo などの読みは offloaded-file-handler)。
   機体の memory の逼迫の観測(ObserveMemoryTight — local-host が問う)は memory-observer が、見張りと分ける入れ物 memory-cell の様子で答える
   (task の起動の見送り — policy の ready-tree-step)。子の job を置く兄弟の cgroup(job-procs — jobs の層の共有の子の cgroup.procs)が在れば、
   job-cgroup-placer を subprocess-handler のすぐ内側に置き、内側の宿が起こす子をすべて兄弟の cgroup へ入れる(本体は残る)。
   Pod の job の label(pod-labels = pod-label-parts の #(設定 入れ物))が在れば、pod-job-labels を coordinator-link の
   すぐ内側に置き(拍の宣言の読みの答えを受け取って label に写す)、自区画の API server 宛ての要求だけを区画の CA で検める
   in-cluster-api-routed を http-production-handler のすぐ内側に置く(coordinator への要求は外側の client のまま)。
   預かりの process の宿(hosted = 設定・hosted-cell = 表の入れ物)は一番内側に置く — 拍の宣言の読み(coordinator-link が答える)と世界の
   観測(local-host が答える)の答えを読んで持ち主不在の止めを判じ、起こす子は外側の job-cgroup-placer・subprocess-handler を通る。"
  (+
  [await-handler (async-time-handler) (http-production-handler)]
  (if (is pod-labels None) [] [(in-cluster-api-routed KUBE-API SERVICE-ACCOUNT-CA-PATH)])
  [slog-handler subprocess-handler]
  (if (is job-procs None) [] [(job-cgroup-placer job-procs)])
  [os-proc-table-handler
   process-exit-handler
   ;; 預かりの process の宿が id の乱数を RandomBytes で求める(worker/protocol/hosted_host の launched)。
   os-random-handler
   os-file-handler os-host-counters offloaded-tree-handler offloaded-file-handler worker-compute-handler (session-store) os-warm-process-handler os-signal-stop-handler no-wakes (env-host envs) (code-host codes) (status-file status-path)
   (lease-release lease-cell link-options) (coordinator-link link link-cell link-options watch-cell)]
  (if (is pod-labels None) [] [(pod-job-labels (get pod-labels 0) (get pod-labels 1))])
  [(probe-host probes) (warm-host warm) (process-host host) (leaving-observer boot-file link.boot) (memory-observer memory-cell) local-host tick-pauses]
  (if (is hosted None) [] [(hosted-host hosted hosted-cell)])))


(defk timing-checked [fence-ms policy timing]
  {:pre [(: fence-ms int) (: policy WorkerPolicy) (: timing ClusterTiming)] :post [(: % SelfStopSpans)]
   :tags {:context "worker" :role "main"}}
  "起動の組み立てが時間の不変条件を破るなら名指しで断るため — job を走らせる前に止める。答え = C4 の判じた内訳。
   C4(shared/core/timing_rules・#2806): 移し替え(timing の reassign-after-ms)が、この worker の止め切り(fence + heartbeat の返事の上限 +
   接続の上限 + 子の停止の猶予)より前になる起動(--fence や --stop-grace を長くし過ぎた等)。
   shim の期限(worker/core/shim_timing・#2940): 子の shim の期限(shim の猶予 + 掃除の余裕)が worker の KILL(停止の猶予)より後になる
   起動(--stop-grace を掃除の余裕より短くした等 — shim が子孫を片づける前に worker が shim を殺す)。"
  (val spans (SelfStopSpans :fence-ms fence-ms :reply-ms timing.client-reply-ms :connect-ms (int (* CONNECT-SECONDS 1000))
                              :stop-grace-ms policy.stop-grace-ms :kill-grace-ms policy.kill-grace-ms))
  (<- broken (get tuple #(ReassignTooEarly ...)) (timing-outlasts-the-self-stop timing.reassign-after-ms spans))
  (when broken
    (val b (get broken 0))
    (raise (ValueError (.format "時間の不変条件 C4 を破る起動: 移し替え {} ms が worker の止め切り {} ms(fence {} + 返事の上限 {} + 接続の上限 {} + 停止の猶予 {} + {})より前"
                                b.reassign-ms b.needed-ms spans.fence-ms spans.reply-ms spans.connect-ms spans.stop-grace-ms spans.kill-grace-ms))))
  (<- shim ShimSpans (shim-spans policy))
  (<- late (get tuple #(ShimOutlastsTheKill ...)) (shim-ends-before-the-kill shim))
  (when late
    (val l (get late 0))
    (raise (ValueError (.format "shim の期限が worker の KILL より後になる起動: shim の期限 {} ms(shim の猶予 {} + 掃除の余裕 {})が停止の猶予 {} ms を越える"
                                l.deadline-ms shim.shim-grace-ms shim.sweep-margin-ms l.kill-ms))))
  spans)


(defk worker-on [handlers policy]
  {:pre [(: handlers list) (: policy WorkerPolicy)] :post [(: % WorkerState)] :tags {:context "worker" :role "main"}}
  "handler の組 handlers(外側が先)の上で worker の調整ループ(run-worker)を回すため — 止まれの合図で全 job を回収して終わる。
   組を選ぶのは composition root(本番 = main の production-handlers・模擬の環境 = sim/local.hy の偽の宿)。"
  (<- state WorkerState (with-handlers handlers (run-worker policy)))
  state)


(defk worker-watching-memory [policy watch cell hold link hold-cell [inbox None]]
  {:pre [(: policy WorkerPolicy) (: watch MemoryWatchSettings) (: cell MemoryCell) (: hold (| SuppliedHoldSettings None)) (: link LinkState)
         (: hold-cell SuppliedHoldCell) (: inbox (| LineInbox None))]
   :post [(: % WorkerState)] :tags {:context "worker" :role "main"}}
  "機体の memory の見張り(worker/protocol/memory_watch)と、値の写しの係(worker/protocol/supplied_hold — hold が在る時だけ・
   ADR-DOE-CLUSTER-004)を調整ループの外の背景の task として起こしてから、調整ループを回すため。どちらも同じ
   handler の組の下で走る(job の根は process-host・表は os-proc-table-handler・API server への要求は in-cluster-api-routed が答える)。
   預かりの process の口(inbox — 開けた worker だけ)の背景の task も同じ組の下で起こす(頼みは hosted-host が答える)。"
  (<- (Spawn (memory-watch-loop watch cell) :daemon True))
  (when (is-not inbox None)
    (<- (Spawn (hosted-serve-loop inbox) :daemon True)))
  (when (is-not hold None)
    (<- (Spawn (supplied-hold-loop hold link hold-cell) :daemon True)))
  (<- state WorkerState (run-worker policy))
  state)


(defk worker-on-watching-memory [handlers policy watch cell hold link hold-cell [inbox None]]
  {:pre [(: handlers list) (: policy WorkerPolicy) (: watch MemoryWatchSettings) (: cell MemoryCell) (: hold (| SuppliedHoldSettings None))
         (: link LinkState) (: hold-cell SuppliedHoldCell) (: inbox (| LineInbox None))]
   :post [(: % WorkerState)] :tags {:context "worker" :role "main"}}
  "本番の組 handlers の上で、機体の memory の見張りと値の写しの係と調整ループを回すため(worker-on の本番の形 — 模擬の環境は見張りも
   係も持たない)。"
  (<- state WorkerState (with-handlers handlers (worker-watching-memory policy watch cell hold link hold-cell inbox)))
  state)


(deff main []  ; cannot be a defk: console script の main(`hy -m doeff_cluster._worker.entry.main` の __main__ と boot.sh の旧い名の入口が素の関数として呼ぶ)
  {:pre [] :post [(: % None)] :tags {:context "worker" :role "main" :reads "env"}}
  "worker の process の入口: 起動の引数と機体の環境変数から組み立て、本番の handler の組の上で調整ループを回すため。"
  ;; import の終わりの刻(この関数は module の import が済んでから呼ばれる — 起動の内訳の 1 行の 4 番目の刻・#3676)。
  (setv imported-ms (run (with-handlers [(sync-time-handler)] (now-epoch-ms))))
  (setv parser (argparse.ArgumentParser :description "doeff worker(実験)"))
  (.add-argument parser "--coordinator" :required True
                 :help "job を割り当てる coordinator の URL。`,` で並べると前から順に試す(Mac は LAN・tailnet の順)")
  (.add-argument parser "--name" :required True :help "coordinator に名乗る worker の名前")
  (.add-argument parser "--provides" :default "" :help "提供する能力の名(a,b)")
  (.add-argument parser "--exclusive" :default "" :help "専用の能力(provides の一部・a,b)— このどれかを要る仕事だけを受ける")
  (.add-argument parser "--node" :default "" :help "この worker の置かれた k8s の node の名(coordinator が node の label から能力を導く)")
  (.add-argument parser "--no-job-adoption" :action "store_true"
                 :help "常駐の job を次の世代へ引き取らせない(ADR-DOE-CLUSTER-007 の戻し — 持ち主の socket と記録を置かず、記録も読まない)")
  (.add-argument parser "--pod-ip" :default ""
                 :help "この worker の Pod の IP(k8s の downward API の status.podIP — coordinator が job の Service の振り先に書く)")
  (.add-argument parser "--pinned-to-node" :action "store_true"
                 :help "この worker の Pod は自分の node の外で動けない(nodeSelector などで node に縛られ、同じ名の新しい世代は node が API server に
                        届き直すまで起きない)。途絶しても動かし続けてよい印の在る job を、coordinator が返事の timing で渡す長い柵
                        (pinned-keep-fence-ms)まで止めない — coordinator と API server が同時に届かない間も job を動かし続ける。縛られていない worker に
                        付けると、追い出しの後に他の node で起きた新しい世代と 2 か所で走りうる")
  (.add-argument parser "--labels" :default None :help "受け付けない(旧い形 — --provides / --exclusive で能力を名乗る)")
  (.add-argument parser "--memory-mib" :type int :default None
                 :help "常駐の job に使ってよい memory の予算(MiB・0 以上)。coordinator は置いた job の settle の和 + 新しい job の settle が
                        この値以下の時だけ置く。省けば名乗らず、memory で縛られない(枠の file の外の機体の worker)。--room-file が在れば file の値が勝つ")
  (.add-argument parser "--room-file" :default ""
                 :help "枠の file(JSON — worker の名 → memoryMiB・pools)。渡すと起動の時と heartbeat の前に読み直し、自分の名の行の
                        値を名乗る — 枠の変更で worker を起こし直さない。空 = 読まない")
  (.add-argument parser "--settings-file" :default ""
                 :help "設定の file(1 行 1 設定 `名=値` — worker/core/worker_settings)。task の回収ごとに読み直し、container の env より
                        優先する(Pod を作り直さずに設定の変更を反映する)。空で --room-file が在る時は同じ dir の worker-settings.env を読む")
  (.add-argument parser "--prepare-file" :default ""
                 :help "準備の file(JSON — state・provides・sinceMs・stage・reason。worker/core/prepare_rules)。渡すと置き換えの知らせで
                        読み直し、file の能力を --provides に足して名乗り、準備の状態を heartbeat の prepare で名乗る — 準備を起動の前に
                        待たずに、済んだ後で能力を足す。空 = 読まない")
  (.add-argument parser "--fence" :type float :default (/ (. (ClusterTiming) fence-ms) 1000)
                 :help "連絡が途絶えて自分の job を止めるまでの秒(最初に coordinator へ届くまで。以後は coordinator の値)")
  (.add-argument parser "--repo" :required True :help "コードを取り出す git repo")
  (.add-argument parser "--state-dir" :required True :help "コードの cache・状態の置き場(世代ごと)")
  (.add-argument parser "--shared-dir" :default None
                 :help "世代をまたいで分け合う置き場(log・Python・Rust の wheel・mirror と錠 — 同じ機体に同じ名の worker の 2 つの世代が並ぶ時・AL-D2。省けば --state-dir)")
  (.add-argument parser "--overlaps-elder" :action "store_true"
                 :help "同じ名の前の世代がまだ走っている間に起きた(起動の script が前の世代の dir の錠を持たれていると見た時に渡す — heartbeat に載せ、coordinator は前の世代の lease を外さない・AL-D2e)")
  (.add-argument parser "--no-warm" :action "store_true" :help "bytecode の準備を省く")
  (.add-argument parser "--stop-grace" :type float :default 10.0)
  (.add-argument parser "--import-roots" :default "."
                 :help "業務の repo の木の中の import の根(`,` で並べる・前が先)— worker_model.CodeLayout")
  (.add-argument parser "--base-pythonpath" :default ""
                 :help "土台の import の路(機体の絶対 path を `,` で並べる・木の根の後ろ)— worker_model.CodeLayout(pod は空)")
  (.add-argument parser "--repo-keys" :default ""
                 :help "実行環境の task の鍵の表(JSON の file — URL → deploy key の file。表に無い URL は鍵なしで clone する・空 = 鍵を使わない)")
  (.add-argument parser "--repo-access" :default ""
                 :help "鍵の表を組み直す起動の script(準備の前ごとに ROLE=access で撃ち、表の file の今の値で組み直す・空 = 組み直さない)")
  (.add-argument parser "--uv" :default "uv" :help "実行環境の準備と子の起動に使う uv の命令")
  ;; 実行環境の root の置き場の 2 つの量(#3732 — 既定の値は deploy/boot.sh の 1 か所・ここは必ずの引数)。
  (.add-argument parser "--env-roots-cap" :type int :required True
                 :help "実行環境の roots の合計の上限(byte・hardlink を重ねて数える)— 越えた時は固定されていない root を古い順に消す")
  (.add-argument parser "--env-min-free" :type int :required True
                 :help "root の dir の在る共有の disk の空きの最低(byte)— 割った時は固定されていない root を古い順に消し、戻らなければ準備を disk-full で断る")
  ;; 掃除が消さない root の、worker の外の使い手の置き場(値は deploy/boot.sh の WORKER_ROOT_LINK_DIRS)。
  (.add-argument parser "--root-link-dirs" :default ""
                 :help "下に置いた symlink の先の root を掃除が消さない dir(`,` で並べる — 機体の配備が置く設定の dir の木など・空 = 読まない)")
  ;; repo の木を読み専用の mount で置く・外す命令の雛形(値は deploy/boot.sh の WORKER_TREE_MOUNT・WORKER_TREE_UNMOUNT — 空 = 今までの
  ;; 写しか展開で置く)。
  (.add-argument parser "--tree-mount" :default ""
                 :help "root の repo の木を読み専用の mount で置く命令の雛形(語の中の {commit} と {dir} を埋める・断ったら写しか展開で置く・空 = 置かない)")
  (.add-argument parser "--tree-unmount" :default ""
                 :help "mount で置いた木を外す命令の雛形({dir} を埋める — root を退ける・消す前に撃つ・空 = 外さない)")
  ;; bytecode の保存先の dir(#3858 — 値は deploy/boot.sh の DOEFF_HY_CODE_STORE の 1 か所・焼く道具は同じ値を環境変数で読む)。
  (.add-argument parser "--code-store" :required True
                 :help "source の中身で引く bytecode の保存先の dir(掃除が 7 日使われない entry を消す・`off` = 保存先を使わない)")
  ;; uv の cache の dir(#3858 — 値は deploy/boot.sh の DOEFF_UV_CACHE_DIR の 1 か所・実行環境の準備の uv の子の UV_CACHE_DIR)。
  (.add-argument parser "--uv-cache" :required True
                 :help "実行環境の準備の uv の子が使う cache の dir(UV_CACHE_DIR・空きが最低を割った時に prune する)")
  (.add-argument parser "--tools" :default "" :help "この worker が名乗る道具(名=版,… — 実行環境の宣言の tools と照らす)")
  (.add-argument parser "--memory-guard" :choices ["on" "off"] :default "on"
                 :help "機体の memory が尽きかけた時に、job の木のいちばん大きい単位を止めるか(off = 測りの log だけ)")
  (.add-argument parser "--pass-env" :default ""
                 :help "子 process へ渡す worker の環境変数の名(`,` で並べる — 機体の設定の path や URL。無い名は起動を止める)")
  (setv args (.parse-args parser))
  ;; 能力の名乗りを起動の時点で検める(旧い --labels・名として受けられない値・provides の外の exclusive は起動しない)。
  (when (is-not args.labels None)
    (.error parser "旧い --labels は受け付けない — 置き場所の label ではなく、提供する能力を --provides(専用なら --exclusive)で名乗る"))
  (try
    (setv provides (capabilities-of (lfor n (.split args.provides ",") :if n n) "--provides")
          exclusive (capabilities-of (lfor n (.split args.exclusive ",") :if n n) "--exclusive"))
    (except [error ValueError]
      (.error parser (str error))))
  (when (not (<= (set exclusive) (set provides)))
    (.error parser (.format "--exclusive {} は --provides {} の一部で名乗る" (list exclusive) (list provides))))
  ;; 起動の時に名乗る枠: 枠の file が在れば file の自分の行(読めなければ引数)、無ければ引数。以後の読み直しは
  ;; coordinator への口(room-noted)。
  (setv room (run (with-handlers [os-file-handler] (boot-room args.room-file args.name args.memory-mib))))
  (when (isinstance room str)
    (.error parser room))
  (setv layout (CodeLayout :import-roots (tuple (gfor r (.split args.import-roots ",") :if r r))
                           :base-paths (tuple (gfor p (.split args.base-pythonpath ",") :if p p))))
  (setv state-dir (Path args.state-dir)
        shared-dir (Path (or args.shared-dir args.state-dir))
        ;; この process の世代(boot)は起動の時に 1 度だけ決める — 置き場(log の名の世代の印)・coordinator への名乗り・Pod の中の file が
        ;; 同じ値を読む。
        boot (run (with-handlers [os-random-handler] (boot-name)))
        ;; 世代ごとの置き場と分け合う置き場と、分け合う log の dir の中の名に入れる世代の印(AL-D2c・AL-D2j — worker/core/places の 1 か所で決める)。
        places (run (worker-places (str state-dir) (str shared-dir) boot))
        hy-command (str (/ (. (Path sys.executable) parent) "hy"))
        ;; job と検めの shim を起こす素の python。worker は hy の命令で動くので sys.executable は hy の script
        ;; (hy の cmdline が差し替え、元の interpreter を hy.sys_executable に残す)— shim は .hy を読まないので Hy を読み込まずに起こす
        ;; (shim の import が 1 本 約 7 MB 軽い)。hy の命令を通さずに起きた時は sys.executable が素の python。
        interpreter (getattr hy "sys_executable" sys.executable)
        ;; 版ごとのコードの木の置き場と準備(worker/protocol/code_store の言い換えが読む — #2466)。
        codes (CodeSettings :repo args.repo :cache places.code :hy-command (if args.no-warm None hy-command) :tool PREPARE-TOOL
                            :layout layout)
        ;; この process の doeff の版を持つ環境変数の名(起動の script が自己起動した commit — heartbeat の doeffCommit)。
        commit-var (run (worker-commit-env-name))
        ;; 起動の時に要る機体の環境変数(子へ渡す名・世代の file の名・自分の行の送り先・自分の版)を在る分だけ 1 度読む(答え手 = subprocess-handler)。
        machine-env (run (with-handlers [subprocess-handler]
                           (machine-environment (+ (run (pass-env-names args.pass-env))
                                                   MACHINE-ENV-NAMES
                                                   #(commit-var)))))
        ;; service も待ちの子から分けるか(機体の配備が WARM-SERVICES-VAR か枠の file の自分の行の warmServices で
        ;; 入れる・無ければ今までどおり)。
        warm-services (run (with-handlers [os-file-handler]
                             (boot-warm-services args.room-file args.name (.get machine-env WARM-SERVICES-VAR))))
        ;; 温める表の行の root にも待ちの子を起こすか(task の来ない機体の配備が WARM-TABLE-CHILDREN-VAR で切る)。
        warm-table-children (warm-table-children-of (.get machine-env WARM-TABLE-CHILDREN-VAR))
        policy (WorkerPolicy :stop-grace-ms (int (* args.stop-grace 1000))
                             :warm-services (if (isinstance warm-services bool) warm-services (.error parser warm-services))
                             :warm-table-children (if (isinstance warm-table-children bool) warm-table-children
                                                      (.error parser warm-table-children))
                             :overlaps-elder args.overlaps-elder)
        ;; 子と検めの shim の時間(猶予と掃除の余裕 — 方針から導く 1 か所・#2940)。破る組は下の timing-checked が断る。
        shim (run (shim-spans policy))
        ;; 起動の内訳の刻(Pod の起動・boot.sh の始まり・exec・import の終わり — 最初の heartbeat の答えの後に口が 1 行で出す・#3676)。
        ;; process の始まりは /proc を file の効果で読む(答え手 = os-file-handler と process_clock)。
        boot-marks (run (with-handlers [(sync-time-handler) os-file-handler (process-clock (run (clock-ticks)))]
                          (read-boot-marks machine-env imported-ms)))
        ;; 預かりの process の置き場の根(分け合う dir の下 — 次の世代が覚え直す)と、この世代の口(worker/core/hosted_rules)。口を開けない
        ;; 世代は口を持たずに起き、job の子へ口の path を渡さない。
        hosted-root (run (hosted-root-of (str shared-dir)))
        hosted-socket (run (hosted-socket-of hosted-root places.generation))
        hosted-inbox (hosted-inbox-of hosted-socket)
        hosted (HostedSettings :root hosted-root :generation places.generation
                               :layers (run (with-handlers [os-file-handler] (hosted-layers-of machine-env))))
        hosted-cell (HostedCell)
        ;; 子 process(service の env)が coordinator と自分の名を知る口。資格は渡さない。書ける cgroup の見えの根と会話の CLI の層の天井が
        ;; 在れば子へも渡す。
        host-env (| (run (passed-environment args.pass-env machine-env))
                    (run (worker-context-environ args.coordinator args.name))
                    (run (cgroup-dir-environ (.get machine-env CGROUP-DIR-VAR)))
                    (run (cli-ceiling-environ machine-env))
                    (if (is hosted-inbox None) {} {HOSTED-SOCKET-VAR hosted-socket}))
        ;; job の子へ渡す環境変数の名(許可表の名のうち worker の環境に在る物 + 上の host-env の名 — heartbeat の childEnviron で名乗る)。
        child-environ (run (child-environ-names (run (with-handlers [subprocess-handler] (allowed-environment))) host-env))
        ;; 兄弟の cgroup.procs を書く cgroup v2 の見えの根(起動の script の層が置く・無ければ /sys/fs/cgroup)。
        cgroup-root (.get machine-env CGROUP-DIR-VAR CGROUP-ROOT)
        ;; 常駐の job の shim を置く兄弟の cgroup(機体の配備が名を渡した時だけ)。
        service-layer-procs (run (with-handlers [os-file-handler]
                                   (job-cgroup-placed (.get machine-env SERVICE-CGROUP-VAR) cgroup-root SERVICE-CGROUP-VAR)))
        ;; 常駐の job の CPU の取り分(機体の配備が名乗った時だけ — 名の無い常駐・待ちの子・root の準備は層の共有の子へ)。
        #(service-layer service-shares service-procs) (run (with-handlers [os-file-handler]
                                                               (service-shares-placed (.get machine-env SERVICE-SHARES-VAR)
                                                                                      service-layer-procs args.room-file args.name)))
        ;; 実行環境の準備の process を置く兄弟の cgroup(準備の層 — 機体の配備が名を渡した時だけ・EnvSettings の prepare-procs の註)。
        prepare-procs (run (with-handlers [os-file-handler]
                             (job-cgroup-placed (.get machine-env PREPARE-CGROUP-VAR) cgroup-root PREPARE-CGROUP-VAR)))
        ;; 子の job を置く兄弟の cgroup(機体の配備が名を渡した時だけ)。測りがこの層の CPU の PSI を読む(load-paths)。
        job-procs (run (with-handlers [os-file-handler] (job-cgroup-placed (.get machine-env JOB-CGROUP-VAR) cgroup-root)))
        ;; 名の無い子(shim の外の git・uv・待ちの子・入口の検め)を置く jobs の層の共有の子(task は job の名の子 — process_host の job-subgroup)。
        shared-procs (run (with-handlers [os-file-handler] (job-shared-placed job-procs)))
        ;; 待ちの子の置き場の根(#3646 — 起こす宿 warm_host と task を分ける宿 process_host が同じ値を読む)。
        warm-dir places.warm
        ;; 設定の file(明示の --settings-file、空なら --room-file の隣の worker-settings.env — Pod を作り直さずに設定を読む)。
        settings-file (run (default-settings-file args.settings-file args.room-file))
        #(boot-env settings-error) (run (with-handlers [os-file-handler] (boot-settings-env settings-file machine-env)))
        task-record-node (run (with-handlers [subprocess-handler] (machine-name-of args.node)))
        task-record-env (tuple (gfor k TASK-RECORD-ENV-NAMES :if (in k machine-env) #(k (get machine-env k))))
        ;; task の終わりの行の送り先(worker/core/task_record — 設定の file と container の env から決める。送らない時は None・使えない値の時は訳の文)。
        task-record (run (resolve-task-record-target boot-env task-record-node))
        ;; job の子 process の置き場と起こし方(worker/protocol/process_host の言い換えが読む — #2464)。
        host (HostSettings :log-dir places.logs :generation places.generation :jobs-dir places.jobs
                           :program-dir places.programs :python interpreter :hy-command hy-command
                           :extra-env (tuple (gfor k (sorted host-env) (EnvEntry :name k :value (get host-env k)))) :layout layout
                           :program-env HOST-CONTRACT.program-env :shim shim :warm-dir warm-dir
                           :notice-env HOST-CONTRACT.notice-env :service-procs service-procs :job-procs job-procs
                           :service-layer service-layer :service-shares service-shares
                           ;; task の終わりの行の送り先と、回収ごとに読み直す設定の file(Pod を作り直さずに反映する)。
                           :task-record (if (isinstance task-record TaskRecordTarget) task-record None)
                           :settings-file settings-file
                           :task-record-env task-record-env
                           :task-record-node task-record-node
                           ;; 常駐の job の持ち主の記録と引き取り(ADR-DOE-CLUSTER-007 — 旗 --no-job-adoption で外す)。
                           :adopt-jobs (not args.no-job-adoption))
        ;; root ごとの待ちの子の置き場と起こし方(worker/protocol/warm_host の言い換えが読む — #3646)。
        warm (WarmSettings :warm-dir warm-dir :log-dir places.logs :generation places.generation :uv args.uv
                           ;; service だけが分かれる root の待ちの子を置く cgroup(版の切り替えの道を task の層の CPU の枠に置かない)。
                           :service-procs service-procs)
        ;; 実行環境(runtime env)の root の準備(別の process・worker は再起動しない)。
        envs (EnvSettings :state (str state-dir) :hy-command hy-command :platform (current-platform) :code-prepare PREPARE-TOOL
                          :repo-keys args.repo-keys :repo-access args.repo-access :uv args.uv :uv-cache args.uv-cache :roots-cap-bytes args.env-roots-cap
                          :min-free-bytes args.env-min-free
                          ;; 下の symlink の先の root を掃除が消さない dir(worker の外の使い手 — env_store の root-users)。
                          :link-dirs (tuple (gfor d (.split args.root-link-dirs ",") :if d d))
                          ;; repo の木を読み専用の mount で置く・外す命令の雛形(空 = 置かない)。
                          :tree-mount args.tree-mount :tree-unmount args.tree-unmount
                          ;; bytecode の保存先の dir(掃除が 7 日使われない entry を消す — `off` は保存先を使わない設定)。
                          :code-store (if (= args.code-store "off") None args.code-store)
                          ;; 世代をまたいで分け合う dir(Python・wheel・mirror と錠 — AL-D2)。
                          :shared (str shared-dir)
                          :prepare-procs prepare-procs
                          ;; 準備の層の無い機体で service の root の準備を置く cgroup(版の切り替えの道を task の層の CPU の枠に置かない)。
                          :service-procs service-procs
                          ;; 先の組みの入口が memory を読む層(準備の層か jobs の層 — core/env_upkeep の warm-refusal)。
                          :prepare-layer-dir (run (prepare-layer-dir cgroup-root (.get machine-env PREPARE-CGROUP-VAR)
                                                                     (.get machine-env JOB-CGROUP-VAR))))
        ;; 入口の検め(service の job の木を worker の実行環境で読み込めるか — 起こす前に試す)。
        probes (ProbeSettings :python interpreter :hy-command hy-command :layout layout
                              :probe-dir places.probe :shim shim))
  ;; この process の Python の出力(sys.stdout・sys.stderr)の行を、job の log と同じ送り先へも送る(機体の上で
  ;; 直に動く worker の log は機体の file にしか無く、Pod の worker の log は Pod の入れ替えで消えた)。job の名 worker/<名>・世代 boot で
  ;; 名乗る。送り先が在り、stdout と stderr が同じ file の時(機体の形)か、Pod の中(POD-UID-VAR が在る — k8s の container の stdout と
  ;; stderr は別の 2 本の pipe で、同じ container の log に入る)の時に差し替え、以後の行を stdout の file へ刻つきで書く(Pod は 2 つを
  ;; 1 本にまとめる — coordinator の入口と同じ merged)。fd 1・2 は替えない — 子孫は元の file を継ぐ。
  ;; 終わりは process の終わり — 下の断りの traceback も送る。
  (process-lines (worker-log-plan machine-env args.name boot) :merged (in POD-UID-VAR machine-env))
  ;; 設定の file が読めない・形が崩れていれば 1 行名乗り、container の env で続ける(worker は止めない・値は出さない)。
  (when (is-not settings-error None)
    (print (.format "worker: {}" settings-error) :file sys.stderr :flush True))
  ;; task の終わりの行の service.name が在るのに送り先の値が使えなければ、送らない訳を 1 行名乗る(worker は止めない)。
  (when (isinstance task-record str)
    (print (.format "worker: task の終わりの行を送らない — {}" task-record) :file sys.stderr :flush True))
  ;; 時間の不変条件 C4(#2806)と shim の期限(#2940)を破る起動は、job を走らせる前に名指しで断る。
  (run (timing-checked (int (* args.fence 1000)) policy (ClusterTiming)))
  ;; coordinator への口(worker/protocol/coordinator_link — #2427)。拍から拍へ持ち越す値は入れ物 link に、宛先の状態は heartbeat と
  ;; 名指しの待ちと lease の返しで別の入れ物に置く(同じ並び)。送り方は一巡し直さない(前の httpx の client を持つ口と同じ —
  ;; 届かない拍は次の拍で送り直す)。世代(boot — 上で決めた値)は Pod の中の file にも書く(readinessProbe が比べる)。
  ;; 起動の刻は壁の時計と単調な時計の両方で読む(最後の連絡とみなす初めの刻 — 沈黙は 2 つの時計の長い方で計る)。
  ;; 機体の memory の見張り(5 秒ごとに job ごとの memory を数え、尽きかけたら大きい単位を止める)の入れ物は、
  ;; 見張りの背景の task と、逼迫の観測の答え手 memory-observer(本番の組)と、heartbeat の測り(追い出しの線)が分けるので、組と link より
  ;; 先に作る。
  (setv memory-cell (MemoryCell))
  (setv started-ms (run (with-handlers [(sync-time-handler)] (now-epoch-ms)))
        started-mono-ms (monotonic-ms-of (run (with-handlers [(sync-time-handler)] (GetMonotonic))))
        link (LinkState args.name provides (int (* args.fence 1000)) places.tasks boot
                        started-ms started-ms started-mono-ms
                        :versions (run (this-process-versions)) :tools (run (parse-labels args.tools)) :handles-envs True :exclusive exclusive
                        :node args.node :pod-ip args.pod-ip :boot-marks boot-marks :overlaps-elder args.overlaps-elder
                        ;; node に縛られた worker は印の在る job を長い柵まで動かし続ける(heartbeat_rules.held-keep-fence-ms)。
                        :pinned-to-node args.pinned-to-node
                        ;; ServiceAccount の token の古さを heartbeat で名乗る(Pod の外の worker は file が無く、名乗らない)。
                        :token-file SERVICE-ACCOUNT-TOKEN-FILE
                        ;; 枠の file を heartbeat の前に読み直す(空 = 読まない)。
                        :room-file (or args.room-file None)
                        ;; 準備の file を置き換えの知らせで読み直し、準備で足す能力と準備の状態を名乗る(空 = 読まない)。知らせの見張りは
                        ;; OS の変わりの知らせ(foundation/file_notices — Linux = inotify・macOS = kqueue)で、置き換わった周に送る間隔を待たずに名乗る。
                        :prepare-file (or args.prepare-file None)
                        :prepare-notices (if args.prepare-file (run (file-notices (str (.absolute (Path args.prepare-file))))) None)
                        ;; 起動の時に名乗る memory の予算(枠の file の行か --memory-mib — None = 名乗らない)。
                        :memory-mib room.memory-mib
                        ;; 会話のターンに残す線の file(枠の file の行の keepLineFile — 空 = 読まない。heartbeat の前に枠の file と一緒に読み直す)。
                        :keep-line-file room.keep-line-file
                        ;; 自分の doeff の版を heartbeat で名乗る(無ければ名乗らない)。
                        :doeff-commit (.get machine-env commit-var "")
                        ;; 機体の空き(/proc の CPU の使い・memory の空き・PSI)を測って heartbeat で名乗る。/proc の無い macOS の機体は
                        ;; OS の口(印 HostLoad — 答え手 os-host-counters)で CPU と memory を測って名乗る(PSI は無い)。
                        ;; task の層が在れば、その層の CPU の PSI も名乗る(優先度を下げた process の待ちを除いた、task 自身の待ち)。
                        ;; 会話の CLI の層が在れば、その層の CPU の PSI も名乗る(上に載る系の会話の置き先が読む)。
                        :load-paths (if (.startswith (current-platform) "darwin-")
                                        (HostLoad :os "macOS")
                                        (run (load-paths-under (.get machine-env LOAD-DIR-VAR "/proc")
                                                               (if (is job-procs None) None (run (layer-cpu-pressure job-procs)))
                                                               :cli-cpu-pressure (run (cli-layer-cpu-pressure machine-env)))))
                        ;; kubelet の下の worker は、見張りの数えた追い出しまでの空きを memory の空きとして名乗る。
                        :eviction memory-cell.eviction
                        ;; job の子へ渡す環境変数の名を heartbeat で名乗る(上に載る系が宣言し直す前に job の読む名と照らす)。
                        :child-environ child-environ
                        ;; heartbeat を拍から切り離し、desired の変化は名指しの待ちで受ける(#1933 — 待つ口の無い coordinator
                        ;; には拍ごとに送る)。
                        :watch True)
        link-options (RouteOptions :reply-seconds (/ (. (ClusterTiming) client-reply-ms) 1000.0)
                                   :watch-seconds (/ (. (ClusterTiming) watch-max-ms) 1000.0) :connect-seconds CONNECT-SECONDS :resend-deadline-seconds IDEMPOTENT-DEADLINE-SECONDS :resend-pause-seconds RESEND-PAUSE-SECONDS :connect-retries 0
                                   :recheck-ms (int (* PREFERRED-RECHECK-SECONDS 1000)) :actor args.name)
        link-cell (RouteCell (run (route-of args.coordinator started-ms)))
        watch-cell (RouteCell (run (route-of args.coordinator started-ms)))
        lease-cell (RouteCell (run (route-of args.coordinator started-ms))))
  (run (with-handlers [os-file-handler] (boot-file-written (.get machine-env BOOT-FILE-VAR) boot)))
  (setv ;; 置かれた常駐の job を自分の Pod の label に写す(Pod の uid と node の名が在る worker だけ)。
        pod-labels (run (pod-label-parts (.get machine-env POD-UID-VAR) args.node))
        ;; 値の写しの係(ADR-DOE-CLUSTER-004 — 区画の CA で API server を検める口 in-cluster-api-routed を組む Pod の worker だけ。Pod の外の
        ;; worker は ServiceAccount を持たず、API server から値を読まない)。
        hold (if (is pod-labels None) None (SuppliedHoldSettings :worker args.name))
        hold-cell (SuppliedHoldCell)
        ;; 機体の memory の見張りの設定。追い出しの線(CGROUP-HOST-VAR の註)は、Node の宣言を読む口 in-cluster-api-routed を組む Pod の
        ;; worker(pod-labels が在る)だけが数える。
        ;; /proc/meminfo の無い macOS の機体は数えだけの回(memory_watch の頭の註 — 表は libproc で読み、様子・止め・追い出しの線は無い)。
        watch (MemoryWatchSettings :guard (= args.memory-guard "on")
                                   :meminfo-path (if (.startswith (current-platform) "darwin-") None "/proc/meminfo")
                                   :eviction (run (eviction-settings-of machine-env args.node (is-not pod-labels None)))
                                   ;; 層ごとの memory.current を log に出す層の名(起動の script が層を作った worker だけ — CGROUP-DIR-VAR)。
                                   :layers (if (.get machine-env CGROUP-DIR-VAR)
                                               (run (layout-layer-names (.get machine-env CGROUP-LAYOUT-VAR "")))
                                               #())))
  ;; handler の組を選び(本番の組)、その組の上で worker の Program を回す。
  (setv handlers (run (production-handlers host probes link link-cell link-options watch-cell lease-cell
                                           places.status codes envs warm (.get machine-env BOOT-FILE-VAR) memory-cell
                                           :job-procs shared-procs :pod-labels pod-labels :hosted hosted :hosted-cell hosted-cell)))
  ;; 生存の合図の thread(scheduler の外の OS の thread)。拍の側の送りが送信間隔 × 1.5 を過ぎても来ない時に、
  ;; 拍が最後に送った本文を送り直す(判断は coordinator への口の lifeline-turn)。返事の上限は生存の窓の半分(遅い返事を待つ間に次の
  ;; 送りを始められなくならない)。時計の読みは引数なしの sync-time-handler(拍と同じ機体の時計)。ready を許す返事が届いた送りの後は、
  ;; 送りの後の書きの thread が ready の file を新しくする(lifeline-ready-written — 拍の止まる間も Pod の Ready を heartbeat に揃える。
  ;; 書きは os-file-handler でその thread の上で待つ — 送りの thread を disk の待ちで塞がない)。
  (setv stop-lifeline (run (start-lifeline (LifelineSettings :turn (fn [] (lifeline-turn link))
                                                             :settle (fn [status detail text] (lifeline-settled link status detail text))
                                                             :aside (fn [] (lifeline-ready-written link))
                                                             :handlers [(sync-time-handler) os-file-handler]
                                                             :period-seconds LIFELINE-PERIOD-SECONDS
                                                             :reply-seconds (/ (. (ClusterTiming) lease-ms) 2000.0)
                                                             :connect-seconds CONNECT-SECONDS :headers {"X-Actor" args.name}
                                                             :pause event-pause :transport None))))
  ;; 世代(boot)と log の名の世代の印を名乗る — log の読み手が、分け合う log の dir の file をこの process の物と見分ける(AL-D2j)。
  (print (.format "worker: 起動します boot={} log-generation={}" boot places.generation) :file sys.stderr :flush True)
  (try
    (run (scheduled (worker-on-watching-memory handlers policy watch memory-cell hold link hold-cell hosted-inbox)))
    (finally
      ;; 名指しの待ちと拍の外の送りと memory の見張りの背景の task を止める(worker の終わり — 次の待ちも heartbeat も読みも送らない)。
      ;; 生存の合図の thread も止める(全 job を回収した worker の lease を延ばさない)。
      (setv link.watch.closing True link.beating.closing True memory-cell.closing True hold-cell.closing True)
      ;; 預かりの process の口を閉じる(預かりの process は止めない — 次の世代が覚え直す)。
      (when (is-not hosted-inbox None)
        (.close hosted-inbox))
      (stop-lifeline)))
  (print "worker: 全 job を回収しました" :file sys.stderr :flush True))


(when (= __name__ "__main__")
  (main))
