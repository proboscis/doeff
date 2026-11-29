;;; 系(System)の宣言の値と、coordinator へ渡す宣言の行(ADR-DOE-CLUSTER-001 の段 3)。
;;;
;;; job(常駐の service)は Program の値 1 つ(defk の関数を呼んだ結果 — R1)と、置き場所と台数と入れ替えの約束(needs・replicas・
;;; readiness・update・environ)と memory(peak-mib・settle-mib)と 1 台に縛る訳(single-host)を持つ。handler は Program の中(defk の本体の with-handlers)で作り、宣言には入れない(R3b)。系は doeff-hy の defsystem で
;;; 書き、土台を引数に受けて System の値を返す。土台 = 本体の Program を受け、自分の handler(と scheduler・時計)の下で走らせて答えを
;;; 返す module の最上位の defk(計画 10.1 — job は自分で scheduled を包まない。本番の土台は scheduler を含み、sim の土台は含まない):
;;;
;;;   (defk production-foundation [body]
;;;     (<- answer (scheduled (with-handlers [(state) (os-environ-reader) host-reader (sync-time-handler) …] body)))
;;;     answer)
;;;   (defk tally-program [foundation step]
;;;     (<- total (foundation (tally-body step)))
;;;     total)
;;;   (defsystem lab [foundation]
;;;     "見本の系"
;;;     (tally (tally-program foundation 2) :needs #{"net"} :replicas 1 :environ {"TALLY_BASE" "1"}))
;;;
;;; 手元で系を回すのは local.sim-cluster(sim の土台で作った同じ系の値を、本物の coordinator と worker の上で走らせる)。
;;;
;;; defsystem の展開が呼ぶのは job と system-of(doeff_cluster._shared.entry.service_build)。宣言の行は同じ module の system-declaration が作る:
;;;   - Program は encode-program で詰め、中身の sha256 を鍵に置き場(coordinator の /programs/<sha>)へ別に送る。行は sha だけを持つ
;;;     (改訂 1 の F)。
;;;   - 行の identity = 呼んだ関数の module:qualname・引数の正規 JSON(関数は {"ref": "module:qualname"})。spec-hash は identity・
;;;     revision・versions・environ から作り、詰めた文字列は比べない(改訂 1 の A — cloudpickle の出力は同じ Program でも揺れる)。
;;;   - describe = identity から作る表示の 1 行(coordinator は業務の code を持たず Program を解けないので、表示は宣言が運ぶ)。
;;; 旧い宣言(:env・:config・:env-config・:requires・関数の参照 + 設定)は受け付けない。
;;; 組の同時数の上限(2026-10-12): 系は task-limits(GroupLimit — 組の名・範囲・上限の値)を持ち、宣言は資源
;;; GroupLimit として coordinator へ書く。task は組の名だけを名乗る(値の持ち主は系の宣言 1 つ)。
;;; 置き場(#2540): この module は型だけ(CallShape・Job・System・RecordArgument・Declaration・UPDATE-FORMS・REPLICAS-VALUES)。identity と検めの判断は
;;; doeff_cluster._shared.core.service_rules、構成子と宣言の行の組み立ては doeff_cluster._shared.entry.service_build。
(require doeff-hy.macros [val])
(val MODULE-TAGS {:context "doeff-cluster" :role "intent"})
(require doeff-hy.record [defrecord])
(import collections.abc [Callable])
(import dataclasses [dataclass Field])
(import typing [Any ClassVar NotRequired Protocol TypedDict runtime-checkable])
;; 系の task-limits の要素の型(defsystem の展開はこの module から引く — 展開の import の綴りを増やさない)。
(import .detached_model [GroupLimit])
;; job の environ の要素の型(子の環境変数 1 つ)。
(import .runtime_env_model [EnvVar])
;; 暇な時の予算の型(defsystem の展開が service_model の名で引く — GroupLimit と同じ)。
(import .job_model [IdleBudget])

(val UPDATE-FORMS #("recreate" "handoff"))
;; job の望む台数として受ける値(coordinator の Service の replicas と同じ — 0 = 取り下げ・1 = 動かす)。
(val REPLICAS-VALUES #(0 1))


(defrecord CallShape
  "Program を作った呼び出しの形(defsystem の展開が残す — defk の呼び出しの結果からは引数を読めないため)。
   function = 呼んだ関数・args = 位置の引数の値・kwargs = 名の引数の値(Hy の名 → 値)。identity と describe の材料。"
  (#^ (get Callable #(... object)) function)
  (#^ (get list object) args)
  (#^ (get dict #(str object)) kwargs))


(defrecord Job
  "系の job 1 つ(常駐の service)。program = Program の値(R1)・call = それを作った呼び出しの形・needs = 要る能力の名(空でない
   frozenset — R4b)・replicas = 望む台数(0 = 取り下げ・1 = 動かす — 宣言し直しが Service に書く値)・readiness = {\"windowSeconds\" n …}
   か None・update = recreate | handoff・environ = 子の環境変数(EnvVar の tuple — 名の順)・peak-mib = 起動の memory の山(MiB)・
   settle-mib = 落ち着いた memory(MiB・山以下 — どちらも必ず宣言する)・single-host = 1 台の worker に縛ってよい訳
   (無ければ None — 置ける worker が 2 台以上を求める照らしの外にする)・idle-budget = 暇な時の予算(job_model.IdleBudget —
   規則は job_rules.idle-budget-read。無ければ None。読むのは Service の spec を読む使う側で、置き方と process の形は読まない)・
   cpu-share = worker の services の層の下の CPU の取り分の名(規則は job_rules.cpu-share-refusal。無ければ None = 取り分の無い共有の子)・filled = environ の名のうち宣言の時に埋める名(defsystem の印
   (filled) — 既定を持たず、宣言する者が上書きで値を渡す。上書きの後も空なら断るのは宣言する者の確かめ)。"
  (#^ str name)
  (#^ object program)
  (#^ CallShape call)
  (#^ (get frozenset str) needs)
  (#^ int replicas)
  (#^ (| (get dict #(str (| float str))) None) readiness)
  (#^ str update)
  (#^ (get tuple #(EnvVar ...)) environ)
  (#^ int peak-mib)
  (#^ int settle-mib)
  (setv #^ (| str None) single-host None)
  (setv #^ (| IdleBudget None) idle-budget None)
  (setv #^ (| str None) cpu-share None)
  (setv #^ (get frozenset str) filled (frozenset)))


(defrecord System
  "系 = job の組(defsystem の関数が返す値)。name = 系の名・jobs = Job の tuple(名は重ならない)・task-limits = 系が宣言する組の同時数の
   上限(GroupLimit の tuple — 組の名は重ならない。task は組の名だけを名乗り、値と範囲はここが持つ)。"
  (#^ str name)
  (#^ (get tuple #(Job ...)) jobs)
  (setv #^ (get tuple #(GroupLimit ...)) task-limits #()))


(defclass [runtime-checkable] RecordArgument [Protocol]
  "系の引数に渡せる record(defrecord・dataclass の値)の印 — 欄の宣言 __dataclass_fields__ を持つ値。"
  (setv #^ (get ClassVar (get dict #(str (get Field Any)))) __dataclass_fields__ {}))


(defclass RunSpec [TypedDict]
  "宣言の行の run(service の Program の参照と表示)— identity = 呼び出しの形の正規 JSON(service_rules.identity-of の答え)。"
  #^ str kind
  #^ str program
  #^ (get dict #(str object)) identity
  #^ (get dict #(str str)) versions
  #^ str describe)


(defclass DeclarationRow [TypedDict]
  "coordinator へ渡す宣言の行 1 つ(service_build.system-declaration が job ごとに書く鍵 — readiness 以下の NotRequired は在る時だけの鍵)。"
  #^ str name
  #^ str revision
  #^ (get list str) needs
  #^ int replicas
  #^ RunSpec run
  #^ (get dict #(str str)) environ
  #^ int peakMiB
  #^ int settleMiB
  #^ (get NotRequired (get dict #(str float))) readiness
  #^ (get NotRequired str) update
  #^ (get NotRequired (get dict #(str object))) runtimeEnv
  #^ (get NotRequired str) singleHost
  #^ (get NotRequired (get dict #(str (| int float)))) idleBudget
  #^ (get NotRequired str) cpuShare
  #^ (get NotRequired str) content)


(defrecord Declaration
  "system-declaration の答え: rows = coordinator へ渡す宣言の行(Service ごと)・programs = 行が参照する詰めた Program(sha → 文字列)・
   limits = 組の上限(系の task-limits — 資源 GroupLimit 1 つずつに書く。本文の形は declaration_requests が綴る)。declare は limits を
   書き、programs を /programs へ置いてから rows を書く。"
  (#^ (get list DeclarationRow) rows)
  (#^ (get dict #(str str)) programs)
  (setv #^ (get tuple #(GroupLimit ...)) limits #()))


(defrecord WithheldField
  "宣言の書きで、書いた先の coordinator が受けない欄 1 つ(系の宣言が coordinator より新しい doeff の欄を書くと、
   以前は組の上限の書きが 400 で断られ、系の宣言の全部が当たらなかった)。kind = 資源の種類(今は GroupLimit)・name = 資源の名(組の名)・
   field = 除いた欄の名・limit = 除く前の組の上限の全部(coordinator がその欄を受ける版に成った後に、除いた欄を含めて書き直す材料 —
   declare.withheld-limit-written)。除いた欄は黙って捨てず、宣言の答え DeclarationApplied の withheld に載せて呼び手へ返す。"
  (#^ str kind)
  (#^ str name)
  (#^ str field)
  (#^ GroupLimit limit))


(defrecord DeclarationApplied
  "受けない欄を除いて書く宣言(declare.apply-declaration-withholding)の答え: ok = 除いた残りが全部通ったか・withheld = 書いた先の
   coordinator が受けないので除いた欄(無ければ空 — 呼び手は除いた欄を知らせと負いに出す)・coordinator-commit = 書いた先の coordinator が
   答えた自分の doeff の版(答えなければ None)。"
  (#^ bool ok)
  (#^ (get tuple #(WithheldField ...)) withheld)
  (setv #^ (| str None) coordinator-commit None))
