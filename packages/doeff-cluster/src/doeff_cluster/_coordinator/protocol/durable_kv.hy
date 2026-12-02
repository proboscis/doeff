;;; coordinator の耐久の状態を「キー → JSON の値」の表として見る形(純粋な関数)。
;;;
;;; 永続化(coordinator/protocol/store.hy が帳簿 foundation/wal_store.hy と file の effect で行う)は、1 回の調停(要求のまとまり)ごとに変わったキーだけを追記の log に 1 行で書き、fsync を 1 回して
;;; から返事をする(group commit)。キーに分けるのは、変わった物だけを書くため: 大きな盤の区画(約 2.3 MB)の書きが
;;; Service や Rollout の書きに引きずられず、逆に Service の書きが盤全体を書き直さない。
;;;
;;; キー:
;;;   service/<名>  placement/<名>  worker/<名>  task/<id>  meta/<Kind/名>  rollout/<名>  grouplimit/<組>  needsoverride/<名>  claim/<task の id>  family/<形>  compartments/<machine>  audit/<番号 10 桁>  counter
;;;   drain/<worker の名>  surge/<名>(2026-09-25 — それより前の置き場には無い = 空として読む。旧い版の coordinator はこの鍵を読まずに無視する)
;;;   handoff/<名>(2026-09-26 — 入れ替えの期限の見張り HandoffWatch。無い置き場は空として読む)
;;;   outbox/<結末の id>(2026-10-21 — 切り離した task の終わりの出口の行 DetachedEnded。無い置き場は空として読む。旧い版の
;;;   coordinator はこの鍵を読まずに無視する — 出口を持たない今までの振る舞い)
;;;   keep/<名>(#2804 — 途絶しても動かし続けてよい印の約束 KeepMark {job worker boot since_ms pinned}。無い置き場は空として読む。旧い版の
;;;   coordinator はこの鍵を読まずに無視する — 印を約束しない今までの振る舞い)
;;;   superseded/<名>/<世代>(AL-D2 — 退いた世代が走らせている入れ替えの job の組 SupersededRun {worker boot jobs seen_ms overlapped leaving since_ms leaving_since_ms?}。無い置き場は
;;;   空として読む。旧い版の coordinator はこの鍵を読まずに無視する — 旧い Pod の preStop が入れ替えの job を待たない今までの振る舞い。since_ms・leaving_since_ms の無い行は None として読む)
;;;   board/<盤のキー> = {"value" … "resourceVersion" …}
;;; worker/<名> は最後の連絡の時刻 lastSeenMs を持つ(2026-09-25 — heartbeat ごとではなく api_policy.mark-alive の拍ごとの写し)。
;;; 世代の順 boot・retired と今の世代の起動時刻 bootAt(2026-09-27 — cluster_policy.generation-order)も持つ(無い鍵は世代・起動時刻を知らない)。
;;; 手書きの task の枠(taskReserve・backgroundRoom — 消した欄)は書かず、在る旧い行も欄を読まずに通す(task の置き先は heartbeat の
;;; 測った空きから数え、保存しない)。
;;; 最後に終わったと知れた刻と今の世代で process を持つ job の列 knownExits も持つ(#3672 — state_json.worker-generations-json。
;;; 中身が替わるのは process の起き・終わり・世代の入れ替わりの時だけで、heartbeat ごとには書かない。無い行は空の列として読む)。
;;; 保存しない物(状態の報告・readiness・k8s の観測)は入れない。
;;;
;;; 置き先の鍵の改名(2026-09-25): 置き先(job をどの worker に置いたか)の鍵は placement/<名>。改名の前に書いた置き場には
;;; 旧い接頭辞(LEGACY-PLACEMENT)の鍵が残っているので、読みは両方を読み(同じ名なら新しい鍵が勝つ)、起動時に
;;; legacy-key-moves の 2 つの書きで新しい鍵へ移す — 新しい鍵を書き終えてから旧い鍵を消す。
(require doeff-hy.macros [deff defk <- val var])
(require doeff-hy.record [defrecord])
(val MODULE-TAGS {:context "coordinator" :role "protocol"})
(import dataclasses [asdict dataclass replace])
(import json)
(import collections.abc [Callable])
(import functools [partial])
(import doeff_cluster._coordinator.intent.cluster_model [ClusterState WorkerInfo Placement Drain BoardRow KeepMark SupersededRun])
(import doeff_cluster._coordinator.intent.task_table [task-table-of])
(import doeff_cluster._coordinator.core.cluster_rules [component-versions-of])
(import doeff_cluster._coordinator.protocol.cluster_json [task-record-to-json task-record-from-json handoff-watch-from-json ended-to-json ended-from-json])
(import doeff_cluster._coordinator.core.cluster_policy [job-to-json job-from-json board-changes board-tally-of value-size
] doeff_cluster._coordinator.protocol.state_json [rollout-row-to-json rollout-row-from-json audit-event-to-json audit-event-from-json read-service-rows warm-entry-to-json warm-entry-from-json worker-capabilities-of worker-generations-json worker-generations-from-json program-row-to-json program-row-from-json resource-meta-to-json resource-meta-from-json read-each
                                               group-limit-from-json needs-override-from-json task-claim-spec task-claim-from-json shape-family-spec shape-family-from-json
                                               machine-compartments-from-json])
(import doeff_cluster._coordinator.core.resource_policy [needs-override-spec])
(import doeff_cluster._shared.core.detached_rules [group-limit-spec])
(import doeff_cluster._shared.core.compartment_rules [machine-compartments-spec])
(import doeff_hy._table [TableWrite table-of])

(setv BOARD "board/")
(setv PLACEMENT "placement/")
(setv DRAIN "drain/" SURGE "surge/" WARM "warm/" PROGRAM "program/")
(val HANDOFF "handoff/")
(val KEEP "keep/")
(val SUPERSEDED "superseded/")
;; 組の同時数の上限(2026-10-12 — 資源 GroupLimit 1 つに鍵 1 つ)。
(val GROUP-LIMIT "grouplimit/")
;; Service の needs の一時の上書き(2026-10-27 — 資源 NeedsOverride 1 つに鍵 1 つ。無い置き場は空として読む)。
(val NEEDS-OVERRIDE "needsoverride/")
;; machine の用途の区画の宣言(ADR-DOE-CLUSTER-005 — 資源 MachineCompartments 1 つに鍵 1 つ。無い置き場は空として読む)。
(val MACHINE-COMPARTMENTS "compartments/")
;; 切り離した task の終わりの出口(2026-10-21 — 出口の行 1 つに鍵 1 つ。鍵 = 結末の id)。
(val OUTBOX "outbox/")
;; 置いた task の申告(2026-11-12 — 申告 1 つに鍵 1 つ。鍵 = task の id。無い置き場は空として読む)。
(val CLAIM "claim/")
;; 仕事の形の族(2026-11-15 — 形 1 つに鍵 1 つ。鍵 = 形。無い置き場は空として読む)。
(val FAMILY "family/")
;; 改名の前の置き先の鍵(値の形は同じ)。起動時に読んで移すだけ。
(setv LEGACY-PLACEMENT "assignment/") ; 新しく書くのには使わない(語彙の規則の旧い語 — 読みの互換のためだけに残す)


(deff board-entry [#^ ClusterState state #^ str key]  ; cannot be a defk: SaveState の答え手 durable-states と起動の読み直し(Program の外)が呼ぶ純粋な綴り
  {:pre [(: state ClusterState) (: key str)] :post [(: % dict)] :tags {:context "coordinator" :role "protocol" :spells "json"}}
  "盤の行 1 つの耐久の形 {value resourceVersion [expiresMs]}。期限の無い行は expiresMs を持たない(2026-09-25 より前の形と同じ)。"
  (setv row (.row state.board key))
  (| {"value" row.value "resourceVersion" row.version}
     (if (is row.expires-ms None) {} {"expiresMs" row.expires-ms})))


(deff counter-json [#^ ClusterState state]  ; cannot be a defk: SaveState の答え手 durable-states と起動の読み直し(Program の外)が呼ぶ純粋な綴り
  {:pre [(: state ClusterState)] :post [(: % dict)] :tags {:context "coordinator" :role "protocol" :spells "json"}}
  "鍵 counter の値。"
  (| {"nextTask" state.next-task "revision" state.revision "auditSeq" state.audit-seq "aliveMs" state.alive-ms}
     ;; task の id の頭(以前からの "t" は書かない — 以前の形と同じ)。
     (if (= state.task-prefix "t") {} {"taskPrefix" state.task-prefix})))


(deff worker-json [#^ WorkerInfo w]  ; cannot be a defk: SaveState の答え手 durable-states と起動の読み直し(Program の外)が呼ぶ純粋な綴り
  {:pre [(: w WorkerInfo)] :post [(: % dict)] :tags {:context "coordinator" :role "protocol" :spells "json"}}
  "鍵 worker/<名> の値。lastSeenMs は生存の印の拍で写した w.seen-mark(heartbeat ごとに進む last-seen-ms は書かない — 書きは
   印の拍ごと・#2903 の前は ClusterState.seen-marks から引いた)。"
  (| {"name" w.name "provides" (list w.provides) "exclusive" (list w.exclusive) "node" w.node
      "versions" (dict w.versions)}
     (worker-generations-json w)
     (if (is w.seen-mark None) {} {"lastSeenMs" w.seen-mark})))


(defn #^ object as-stored [#^ object value]
  "そのまま保存する値(JSON の形で持っている行)の直列化 = 値そのもの。"
  value)


;; 鍵の組(#2716): 状態の欄の組 → その欄だけから作る鍵。組ごとに鍵の接頭辞が重ならない(counter・service/・placement/・worker/・
;; task/・meta/・rollout/・drain/・surge/・warm/・program/・handoff/・audit/)ので、組ごとに作った差分の和は、全部をまとめて作った差分と
;; 同じ。durable-delta は、欄が前後で全部同じ object の組の鍵を作らずに飛ばす — 状態は replace で作り直す(欄の写像をその場で書き換え
;; ない)ので、同じ object の欄から作る鍵は前後で同じ。並びは durable-sources の鍵の順。service/ は宣言の行の後に断った行(refused)を
;; 書き、同じ名なら後が勝つ。
;; 組の作り手の答え = 鍵 → #(元の値の tuple 直列化の関数)。
(val Sources (get dict #(str (get tuple #((get tuple #(object ...)) (get Callable #([] object)))))))


(defrecord SourceGroup
  "鍵の組 1 つ(#2716): fields = 組の鍵を決める ClusterState の欄の Python の名(getattr で前後を比べる)・build = その欄だけから
   組の鍵を作る(答えは Sources)。"
  (#^ (get tuple #(str ...)) fields)
  (#^ (get Callable #([ClusterState] Sources)) build)
  ;; 鍵の絞り(T7): 組の鍵が 1 つの Table 欄の行 1 つずつから作られる組だけ持つ — 表の鍵の列 keys の行だけから組の鍵を作る(答えは
  ;; build の答えのうち、その行から作った鍵だけ)。持たない組(None)は build で組の全鍵を作る。
  (setv #^ (| (get Callable #([ClusterState (get tuple #(str ...))] Sources)) None) keyed None))


(deff table-sources [#^ ClusterState state #^ str field row-source]  ; cannot be a defk: SourceGroup.build(durable-delta が Program の外の素の呼びで引く)の本体
  {:pre [(: state ClusterState) (: field str) (: row-source Callable)] :post [(: % dict)] :tags {:context "coordinator" :role "protocol" :spells "json"}}
  "Table 欄 field の全行から作った組の鍵(row-source は 表の鍵と行 → #(耐久の鍵 元の値の tuple 直列化の関数))。"
  (dfor #(k row) (.items (getattr state field)) :setv made (row-source k row) (get made 0) (get made 1)))


(deff table-sources-keyed [#^ ClusterState state #^ (get tuple #(str ...)) keys #^ str field row-source]  ; cannot be a defk: SourceGroup.keyed(同上)の本体
  {:pre [(: state ClusterState) (: field str) (: keys tuple) (: row-source Callable)] :post [(: % dict)] :tags {:context "coordinator" :role "protocol" :spells "json"}}
  "Table 欄 field の表の鍵 keys の行だけから作った組の鍵(無い鍵は飛ばす)。"
  (setv table (getattr state field))
  (dfor k keys :setv row (.row table k) :if (is-not row None) :setv made (row-source k row) (get made 0) (get made 1)))


(deff keep-mark-json [#^ KeepMark mark]  ; cannot be a defk: 組の作り手(durable-delta が Program の外の素の呼びで引く)の直列化
  {:pre [(: mark KeepMark)] :post [(: % dict)] :tags {:context "coordinator" :role "protocol" :spells "json"}}
  "印の約束 1 つの保存の行(keep/<名>)を作るため。欄 pinned は真の時だけ書く — 欄を知らない旧い版の coordinator へ戻しても、縛られた
   担い手への約束の無い置き場は今までどおり読める(旧い版は行を KeepMark #** v で読み、知らない欄で落ちる)。"
  (setv row (asdict mark))
  (if mark.pinned row (dfor #(k v) (.items row) :if (!= k "pinned") k v)))


(deff superseded-run-json [#^ SupersededRun run]  ; cannot be a defk: 組の作り手(durable-delta が Program の外の素の呼びで引く)の直列化
  {:pre [(: run SupersededRun)] :post [(: % dict)] :tags {:context "coordinator" :role "protocol" :spells "json"}}
  "退いた世代の組 1 つの保存の行(superseded/<名>/<世代>)を作るため。欄 leaving_since_ms は値の在る時だけ書く — 欄を知らない旧い版の
   coordinator へ戻しても、leaving でない組だけの置き場は今までどおり読める(旧い版は行を SupersededRun #** v で読み、知らない欄で落ちる)。"
  (setv row (asdict run))
  (if (is run.leaving-since-ms None)
      (dfor #(k v) (.items row) :if (!= k "leaving_since_ms") k v)
      row))


(defn #^ SourceGroup table-group [#^ str field #^ Callable row-source]
  "Table 欄 field の行 1 つが鍵 1 つを作る組(T7)— row-source は 表の鍵と行 → #(耐久の鍵 元の値の tuple 直列化の関数)。build は全行・
   keyed は与えた表の鍵の行(無い鍵は飛ばす)だけを同じ row-source で作るので、絞った答えは全部を作った答えの部分集合になる。"
  (SourceGroup :fields #(field)
               :build (partial table-sources :field field :row-source row-source)
               :keyed (partial table-sources-keyed :field field :row-source row-source)))


(val SOURCE-GROUPS
  #((SourceGroup :fields #("next_task" "revision" "audit_seq" "alive_ms" "task_prefix")
                 :build (fn #^ Sources [#^ ClusterState state]
                          {"counter" #(#(state.next-task state.revision state.audit-seq state.alive-ms state.task-prefix)
                                       (partial counter-json state))}))
    (SourceGroup :fields #("jobs" "refused")
                 :build (fn #^ Sources [#^ ClusterState state]
                          (setv #^ Sources declared (dfor j state.jobs (+ "service/" j.spec.name) #(#(j) (partial job-to-json j))))
                          (setv #^ Sources refused
                                (dfor r (.rows state.refused) (+ "service/" r.name) #(#(r.row) (partial as-stored r.row))))
                          (| declared refused)))
    (table-group "placements" (fn [k a] #((+ PLACEMENT k) #(#(a) (partial asdict a)))))
    (table-group "workers" (fn [k w] #((+ "worker/" w.name) #(#(w) (partial worker-json w)))))
    (table-group "tasks" (fn [k t] #((+ "task/" t.id) #(#(t) (partial task-record-to-json t)))))
    (table-group "meta" (fn [k m] #((+ "meta/" k) #(#(m) (partial resource-meta-to-json m)))))
    (table-group "rollouts" (fn [k r] #((+ "rollout/" k) #(#(r) (partial rollout-row-to-json r)))))
    (table-group "group_limits" (fn [k l] #((+ GROUP-LIMIT k) #(#(l) (partial group-limit-spec l)))))
    (table-group "needs_overrides" (fn [k o] #((+ NEEDS-OVERRIDE k) #(#(o) (partial needs-override-spec o)))))
    (table-group "machine_compartments" (fn [k m] #((+ MACHINE-COMPARTMENTS k) #(#(m) (partial machine-compartments-spec m)))))
    (table-group "drains" (fn [k d] #((+ DRAIN k) #(#(d) (partial asdict d)))))
    (table-group "surges" (fn [k a] #((+ SURGE k) #(#(a) (partial asdict a)))))
    (table-group "warms" (fn [k w] #((+ WARM k) #(#(w) (partial warm-entry-to-json w)))))
    (table-group "programs" (fn [k p] #((+ PROGRAM k) #(#(p) (partial program-row-to-json p)))))
    (table-group "handoffs" (fn [k w] #((+ HANDOFF k) #(#(w) w.to-json))))
    (table-group "outbox" (fn [k e] #((+ OUTBOX k) #(#(e) (partial ended-to-json e)))))
    (table-group "claims" (fn [k c] #((+ CLAIM k) #(#(c) (partial task-claim-spec c)))))
    (table-group "shape_families" (fn [k f] #((+ FAMILY k) #(#(f) (partial shape-family-spec f)))))
    (SourceGroup :fields #("keep_marks")
                 :build (fn #^ Sources [#^ ClusterState state]
                          (dfor m state.keep-marks (+ KEEP m.job) #(#(m) (partial keep-mark-json m)))))
    (SourceGroup :fields #("superseded_runs")
                 :build (fn #^ Sources [#^ ClusterState state]
                          (dfor r state.superseded-runs (+ SUPERSEDED r.worker "/" r.boot) #(#(r) (partial superseded-run-json r)))))
    (SourceGroup :fields #("audit")
                 :build (fn #^ Sources [#^ ClusterState state]
                          (dfor e state.audit (.format "audit/{:010d}" e.seq) #(#(e) (partial audit-event-to-json e)))))))


(defk durable-sources [state]
  {:pre [(: state ClusterState)] :post [(: % dict)] :tags {:context "coordinator" :role "protocol" :spells "json"}}
  "盤を除いた耐久の状態の鍵 → #(元の値の tuple 直列化の関数)。鍵と値の形の定義はここ 1 か所(durable-kv も durable-delta もここから作る)。
  元の値 = 鍵の値を決める状態の部品(dataclass・dict・数)。状態は replace で作り直すので、前と後で同じ物の部品は変わっていない。
  同じ鍵を 2 度書く所(service/ — 宣言の行の後に断った行)は、後の書きが勝つ(以前の形と同じ順)。"
  ;; 鍵の形の定義は上の SOURCE-GROUPS の組ごと(#2716)— ここはその和を組の順に並べるだけ(同じ鍵は後の組・後の行が勝つ)。
  (dict (gfor g SOURCE-GROUPS #(k source) (.items (g.build state)) #(k source))))


(defk durable-kv [state]
  {:pre [(: state ClusterState)] :post [(: % dict)] :tags {:context "coordinator" :role "protocol" :spells "json"}}
  "盤を除いた耐久の状態のキーの表。"
  ;; 鍵ごとの綴り(encode — SOURCE-GROUPS の遅延の関数)は deff のままの素の呼び。綴りを defk にするのは、列を回しながら <- して集める
  ;; 形の道具が決まってから(#2761 の表の「待つ側」)。
  (<- sources dict (durable-sources state))
  (dfor #(k #(_ encode)) (.items sources) k (encode)))


(defn #^ bool same-parts [#^ tuple before #^ tuple after]
  "元の値の tuple が部品ごとに同じ物か(同一性 — 等しさではない。等しいが別の物なら直列化して比べる側へ回す)。"
  (and (= (len before) (len after))
       (all (gfor #(x y) (zip before after) (is x y)))))


(defn #^ tuple built-pair [#^ SourceGroup g #^ ClusterState before #^ ClusterState after]
  "鍵の組 g の前と後の鍵(Sources の組)。鍵の絞り(g.keyed)を持つ組は、Table 欄の changed-keys が名乗る行の鍵だけ前後で作る(基を分け合う
   表は差分と消した鍵だけを読み、基を作り直した拍や基を分け合わない表は changed-keys が全部の鍵を比べるので、絞りは全鍵に落ちる)。
   持たない組は組の全鍵を作る。"
  (if (is g.keyed None)
      #((g.build before) (g.build after))
      (do (setv field (get g.fields 0))
          (setv keys (.changed-keys (getattr before field) (getattr after field)))
          #((g.keyed before keys) (g.keyed after keys)))))


(defn #^ dict source-groups-delta [#^ ClusterState before #^ ClusterState after]
  "盤を除いた耐久の状態の差分(変わったキー → 新しい値・消えたキーは None)。
   欄が前後で全部同じ object の組(SOURCE-GROUPS)は飛ばし、Table 欄は changed-keys だけ前後で比べる。"
  (setv groups (tuple (gfor g SOURCE-GROUPS
                            :if (not (all (gfor f g.fields (is (getattr before f) (getattr after f)))))
                            (built-pair g before after))))
  (setv written (dfor #(old new) groups
                      #(k #(parts encode)) (.items new)
                      :setv prior (.get old k)
                      :if (or (is prior None) (not (same-parts (get prior 0) parts)))
                      :setv value (encode)
                      :if (or (is prior None) (!= ((get prior 1)) value))
                      k value))
  (setv removed (dfor #(old new) groups k old :if (not-in k new) k None))
  (| written removed))


(defk durable-delta [before after]
  {:pre [(: before ClusterState) (: after ClusterState)] :post [(: % dict)] :tags {:context "coordinator" :role "protocol" :spells "json"}}
  "変わったキー → 新しい値(消えたキーは None)— 前と後を丸ごと durable-kv にして比べた答えと 1 字も違わない(#1843)。
  元の値が同じ物の鍵は直列化しない(1 拍で変わるのは一握りの鍵なので、拍の費用が状態の大きさに比例しない)。同じ物でない鍵は
  前と後を直列化して比べる(作り直したが中身の同じ値は差分に入れない)。盤は Table の changed-keys が名乗る行だけ前後で見る
  (cluster_policy.board-changes — 1 行の書きの歩で盤の全行を回らない)。"
  (setv #^ (get dict #(str (| (get dict #(str object)) None))) board
        (dfor key (board-changes before after)
              (+ BOARD key) (if (is-not (.row after.board key) None) (board-entry after key) None)))
  (| (source-groups-delta before after) board))


(defk full-kv [state]
  {:pre [(: state ClusterState)] :post [(: % dict)] :tags {:context "coordinator" :role "protocol" :spells "json"}}
  "盤を含む全部のキーの表(まとめ直しと移しの時だけ)。"
  (| (! (durable-kv state))
     (dfor k (.keys state.board) (+ BOARD k) (board-entry state k))))


(defk state-from-kv [kv now]
  {:pre [(: kv dict) (: now int)] :post [(: % ClusterState)] :tags {:context "coordinator" :role "protocol" :reads "json"}}
  "キーの表から状態を作り直す。worker の最後の連絡の時刻は保存した lastSeenMs(止まる前の最後の印の拍の値)。呼び手は
   api_policy.resume-after-downtime で止まっていた長さだけずらしてから使う。lastSeenMs の無い鍵(2026-09-25 より前の置き場・
   最後の印より後に加わった worker)は、最後の印の時刻(alive-ms)に連絡があったとみなす(ずらすと「いま」になる = 以前の形と同じ。
   生存を捨てると、最初に heartbeat を送った worker へ全 job が移り、元の担い手がまだ動いていれば二重に動く — 実測 2026-09-23)。
   印の時刻も無い置き場は now。"
  ;; 1 回の走査で接頭辞ごとのバケツへ仕分ける(20 回以上の全件走査を避ける)。
  (val buckets {})
  (for [#(k v) (.items kv)]
    (setv slash (.find k "/"))
    (when (> slash 0)
      (setv prefix (cut k 0 (+ slash 1)))
      (.append (.setdefault buckets prefix []) #((cut k (+ slash 1) None) v))))
  (val part (fn [prefix] (sorted (.get buckets prefix []))))
  (val counter (.get kv "counter" {}))
  (val alive-ms (.get counter "aliveMs" 0))
  (val unknown-seen (if (> alive-ms 0) alive-ms now))
  (val board-table (table-of (tuple (gfor #(k v) (part BOARD) (TableWrite k (BoardRow :value (get v "value") :version (get v "resourceVersion")
                                                                                       :expires-ms (.get v "expiresMs") :size (value-size (get v "value"))))))))
  ;; 読めない Service の行(旧い宣言の形)は落とさず RefusedJob にする(改訂 1 の C)。
  (val service-rows (read-service-rows (lfor #(_ v) (part "service/") v)))
  ;; 旧い形(labels だけ)の worker の行は読まない(state_json.state-from-json と同じ — 次の heartbeat で作り直す)。手書きの task の枠の
  ;; 欄(taskReserve・backgroundRoom・capacity)の在る行は欄を読まずに通す。
  (val stored-workers (tuple (gfor #(k w) (part "worker/") :if (in "provides" w) #(k w))))
  (<- generations tuple (read-each worker-generations-from-json stored-workers))
  (<- raw-tasks tuple (read-each task-record-from-json (tuple (part "task/"))))
  ;; 同じ runtime_env の dict は task の間で共有し、完了済み task が同じ実行環境宣言を何千部も memory に持たないようにする。
  (val shared-rt {})
  (val interned-tasks [])
  (for [#(k t) raw-tasks]
    (if (is-not t.runtime-env None)
        (do (setv fp (json.dumps t.runtime-env :ensure-ascii False :sort-keys True :separators #("," ":")))
            (setv canon (.setdefault shared-rt fp t.runtime-env))
            (.append interned-tasks #(k (if (is canon t.runtime-env) t (replace t :runtime-env canon)))))
        (.append interned-tasks #(k t))))
  (val tasks (tuple interned-tasks))
  (<- warms tuple (read-each warm-entry-from-json (tuple (part WARM))))
  (<- programs tuple (read-each program-row-from-json (tuple (part PROGRAM))))
  (<- audit tuple (read-each audit-event-from-json (tuple (part "audit/"))))
  (<- outbox tuple (read-each ended-from-json (tuple (part OUTBOX))))
  (ClusterState
    :jobs (get service-rows 0)
    :refused (get service-rows 1)
    :placements (table-of (tuple (gfor #(k v) (.items (dict (+ (part LEGACY-PLACEMENT) (part PLACEMENT)))) (TableWrite k (Placement #** v))))) ; 後に並ぶ新しい鍵が勝つ
    :workers (table-of (tuple (gfor #(#(k w) #(_ generation)) (zip stored-workers generations)
                   :setv caps (worker-capabilities-of w (.format "保存の worker {}" (get w "name")))
                   (TableWrite k (WorkerInfo (get w "name") (get caps 0)
                                 (.get w "lastSeenMs" unknown-seen)
                                 (component-versions-of (.get w "versions" {}))
                                 :exclusive (get caps 1) :node (.get w "node" "")
                                 :seen-mark (.get w "lastSeenMs")
                                 #** generation)))))
    :tasks (task-table-of (tuple (gfor #(k t) tasks (TableWrite k t))))
    :next-task (.get counter "nextTask" 1)
    :task-prefix (.get counter "taskPrefix" "t")
    :revision (.get counter "revision" 0)
    :audit-seq (.get counter "auditSeq" 0)
    :alive-ms alive-ms
    :meta (table-of (tuple (gfor #(k v) (part "meta/") (TableWrite k (resource-meta-from-json v)))))
    :rollouts (table-of (tuple (gfor #(k v) (part "rollout/") (TableWrite k (rollout-row-from-json v)))))
    :group-limits (table-of (tuple (gfor #(k v) (part GROUP-LIMIT) (TableWrite k (group-limit-from-json k v)))))
    :needs-overrides (table-of (tuple (gfor #(k v) (part NEEDS-OVERRIDE) (TableWrite k (needs-override-from-json k v)))))
    :machine-compartments (table-of (tuple (gfor #(k v) (part MACHINE-COMPARTMENTS) (TableWrite k (machine-compartments-from-json k v)))))
    :drains (table-of (tuple (gfor #(k v) (part DRAIN) (TableWrite k (Drain #** v)))))
    :surges (table-of (tuple (gfor #(k v) (part SURGE) (TableWrite k (Placement #** v)))))
    ;; 旧い形の温める表の行は読みが None を返す(読み直しで捨てる)。
    :warms (table-of (tuple (gfor #(k entry) warms (TableWrite k entry))))
    :programs (table-of (tuple (gfor #(k p) programs (TableWrite k p))))
    :handoffs (table-of (tuple (gfor #(k v) (part HANDOFF) (TableWrite k (handoff-watch-from-json v)))))
    :outbox (table-of (tuple (gfor #(k e) outbox (TableWrite k e))))
    :claims (table-of (tuple (gfor #(k v) (part CLAIM) (TableWrite k (task-claim-from-json k v)))))
    :shape-families (table-of (tuple (gfor #(k v) (part FAMILY) (TableWrite k (shape-family-from-json k v)))))
    :keep-marks (tuple (gfor #(_ v) (part KEEP) (KeepMark #** v)))
    :superseded-runs (tuple (gfor #(_ v) (part SUPERSEDED) (SupersededRun #** (| v {"jobs" (tuple (get v "jobs"))}))))
    :audit (tuple (gfor #(_ event) audit event))
    :board board-table
    :board-tally (board-tally-of board-table)
    :started-ms now))


(defk resume-delta [before after]
  {:pre [(: before ClusterState) (: after ClusterState)] :post [(: % dict)] :tags {:context "coordinator" :role "protocol" :spells "json"}}
  "起動の時に書く分: 読み直した状態(before)と、止まっていた長さだけ時計をずらした状態(after — api_policy.resume-after-downtime)の、
   値の違う鍵(盤を除く)。全量を durable-kv で作り直さず、変わった組と Table.changed-keys だけを直列化する。"
  (source-groups-delta before after))


(defk resume-writes [kv state]
  {:pre [(: kv dict) (: state ClusterState)] :post [(: % dict)] :tags {:context "coordinator" :role "protocol" :spells "json"}}
  "起動の時に書く分: 読み直した置き場(kv)と、止まっていた長さだけ時計をずらした状態(api_policy.resume-after-downtime)の、
   値の違う鍵(盤を除く)。ずらした値(worker の lastSeenMs・task の lease・Rollout の段の起点)と生きていた時刻(counter の aliveMs)を
   同じ 1 行で耐久にする。書かないと、ずらした値は次にその鍵が変わるまで置き場に載らず(沈黙している worker の鍵は二度と変わらない)、
   2 回目の再起動で 1 回目の止まっていた長さを沈黙・経過に数えてしまう(2026-09-25)。"
  (<- current dict (durable-kv state))
  (dfor #(k v) (.items current) :if (!= (.get kv k) v) k v))


(defk legacy-key-moves [kv]
  {:pre [(: kv dict)] :post [(: % list)] :tags {:context "coordinator" :role "protocol" :reads "json"}}
  "改名の前の置き先の鍵を新しい鍵へ移す書きの列(順に Persist する)。1 つめ = 新しい鍵がまだ無い分を新しい鍵で書く・
   2 つめ = 旧い鍵を消す。旧い鍵を消すのは、新しい鍵を書き終えた後だけ。同じ名の新しい鍵が既に在れば、そちらを残す。
   旧い鍵が無ければ空(2 回目以降の起動は何も書かない)。"
  (val legacy (sorted (gfor k kv :if (.startswith k LEGACY-PLACEMENT) k)))
  (when (not legacy)
    (return []))
  (val writes (dfor k legacy
                     :setv new (+ PLACEMENT (cut k (len LEGACY-PLACEMENT) None))
                     :if (not-in new kv)
                     new (get kv k)))
  (+ (if writes [writes] []) [(dfor k legacy k None)]))
