;;; cgroup の層の名の正本と、旧名からの読み替え(1 か所・外す期日: 2026-12-15・card ki-1ebdda91992f)。
;;;
;;; 何のため: 会話のターンの層を turns、task の層を tasks、spot へ出ない会話のローカル命令の層を local-cmds へ改める切り替えの間、
;;; 古い版と新しい版の worker・宣言・coordinator の区画が並んでも区画を見失わないよう、旧名と新名の読み替えをこの 1 か所だけに置く。
;;; 外す期日: 2026-12-15(全機体の宣言と worker の版が新名へ移り終えた後に、下の LEGACY-* の表を外す)。
(require doeff-hy.macros [defk val var])
(val MODULE-TAGS {:context "doeff-cluster" :role "judgment"})

;; 層の名の正本(役目の名)。
(val TURNS-LAYER "turns")
(val TASKS-LAYER "tasks")
(val LOCAL-CMDS-LAYER "local-cmds")

;; 環境変数の正本。
(val TURNS-CEILING-VAR "WORKER_TURNS_LAYER_CEILING")
(val TURNS-CEILING-CHILD-VAR "DOEFF_WORKER_TURNS_CEILING")
(val TURNS-KEPT-FILE-VAR "WORKER_TURNS_KEPT_FILE")
(val TURNS-KEPT-FILE-CHILD-VAR "DOEFF_WORKER_TURNS_KEPT_FILE")
(val TURNS-SLOT-BYTES-VAR "WORKER_TURNS_SLOT_BYTES")
(val TURNS-SLOTS-VAR "WORKER_TURNS_SLOTS")
(val TASKS-CEILING-VAR "WORKER_TASKS_LAYER_CEILING")
(val TASK-CGROUP-VAR "DOEFF_WORKER_TASK_CGROUP")

;; 旧名 → 正本の読み替え(外す期日: 2026-12-15)。この repo で区画の旧名を書くのはこの 1 か所だけ。
(val LEGACY-LAYER-ALIASES {"clis" TURNS-LAYER "jobs" TASKS-LAYER "commands" LOCAL-CMDS-LAYER})
(val LAYER-COUNTERPARTS
  (| LEGACY-LAYER-ALIASES (dfor #(old new) (.items LEGACY-LAYER-ALIASES) new old)))

(val LEGACY-ENV-ALIASES
  {"WORKER_CLI_LAYER_CEILING" TURNS-CEILING-VAR
   "WORKER_CLI_KEPT_FILE" TURNS-KEPT-FILE-VAR
   "WORKER_CLI_TURN_BYTES" TURNS-SLOT-BYTES-VAR
   "WORKER_CLI_TURN_SLOTS" TURNS-SLOTS-VAR
   "WORKER_JOBS_LAYER_CEILING" TASKS-CEILING-VAR
   "DOEFF_WORKER_JOB_CGROUP" TASK-CGROUP-VAR})
(val ENV-FALLBACKS (dfor #(old new) (.items LEGACY-ENV-ALIASES) new old))
(val LEGACY-MACHINE-ENV-NAMES (tuple (.keys LEGACY-ENV-ALIASES)))

;; 新しい worker が古い turn-host の子へも渡す旧名の環境変数(外す期日: 2026-12-15)。
(val LEGACY-CHILD-ENV-ALIASES
  {TURNS-CEILING-CHILD-VAR "DOEFF_WORKER_CLI_CEILING"
   TURNS-KEPT-FILE-CHILD-VAR "DOEFF_WORKER_CLI_KEPT_FILE"})


(defk canonical-layer [name]
  {:pre [(: name str)] :post [(: % str)] :tags {:context "doeff-cluster" :role "judgment"}}
  "層の名 name を正本へ揃えるため(旧名なら正本、正本やほかの名はそのまま)。"
  (.get LEGACY-LAYER-ALIASES name name))


(defk layer-counterpart [name]
  {:pre [(: name str)] :post [(: % (| str None))] :tags {:context "doeff-cluster" :role "judgment"}}
  "層の名 name の対になる新旧の別名(無ければ None)。"
  (.get LAYER-COUNTERPARTS name))


(defk env-value-of [machine-env canonical-var]
  {:pre [(: machine-env dict) (: canonical-var str)] :post [(: % (| str None))] :tags {:context "doeff-cluster" :role "judgment"}}
  "機体の環境 machine-env から正本 canonical-var を読み、無ければ読み替えの旧名を読むため。"
  (val primary (.get machine-env canonical-var))
  (when primary
    (return primary))
  (val legacy (.get ENV-FALLBACKS canonical-var))
  (if legacy (.get machine-env legacy) None))


(defk layout-matched-layer [names canonical-name]
  {:pre [(: names tuple) (: canonical-name str)] :post [(: % (| str None))] :tags {:context "doeff-cluster" :role "judgment"}}
  "層の宣言の名の一覧 names から正本 canonical-name(無ければ旧名)の実際に在る層の名を引くため。"
  (when (in canonical-name names)
    (return canonical-name))
  (val alias (.get LAYER-COUNTERPARTS canonical-name))
  (if (and alias (in alias names)) alias None))


(defk with-legacy-child-env [environ]
  {:pre [(: environ dict)] :post [(: % dict)] :tags {:context "doeff-cluster" :role "judgment"}}
  "子へ渡す環境変数 environ に、切り替えの間の旧名の写しを添えるため(外す期日: 2026-12-15)。"
  (var out (dict environ))
  (for [#(new old) (.items LEGACY-CHILD-ENV-ALIASES)]
    (when (in new out)
      (:= out (| out {old (get out new)}))))
  out)
