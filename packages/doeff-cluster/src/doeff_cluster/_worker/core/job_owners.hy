;;; 常駐の job の持ち主の記録の判断(ADR-DOE-CLUSTER-007 R2-R4): 記録と持ち主の socket の置き場・引き取る job の選び・引き取りの行。
;;; I/O を持たない — 記録を書く・読む・引き取るのは宿 worker/protocol/process_host。
;;;
;;; 置き場: 子の出力の dir(HostSettings.log-dir — 世代をまたいで分け合う)の下の OWNERS-DIR/<instance>.json。worker の世代の dir の外に
;;; 在るので、keeper が退いた世代の dir を消しても残る。持ち主の socket は短い根の下(warm_rules の WARM-SOCKET-ROOT と同じ訳 — 分け合う
;;; dir の長さに依らず unix socket の上限の内)の doeff-owners-<log-dir の sha256 の頭 24 桁>/<instance>.sock。
;;;
;;; 引き取る job(adoptable-spec): 記録の持ち主が別の世代で、この世代がその job の名を持たず、この世代の最後に読めた宣言に同じ名・同じ
;;; 指紋(spec-hash)・同じ割り当て(placement)の job が在る物。宣言が変わった job(版の入れ替え)は引き取らない — 今までの入れ替えの道。
(require doeff-hy.macros [defk val])
(require doeff-hy.record [defrecord])
(val MODULE-TAGS {:context "worker" :role "judgment"})
(import dataclasses [dataclass])  ; defrecord の展開が名指す
(import hashlib)
(import doeff_cluster._shared.intent.job_model [JobSpec])
(import doeff_cluster._shared.core.job_rules [spec-hash])
(import doeff_cluster._worker.core.warm_rules [SOCKET-PATH-LIMIT WARM-SOCKET-ROOT])

;; 子の出力の dir の下の、持ち主の記録の置き場の名。
(val OWNERS-DIR "job-owners")
;; 記録の file の名の尾。
(val RECORD-SUFFIX ".json")
;; 持ち主の socket の dir の名に入れる、置き場の sha256 の頭の桁数(hosted_rules の SOCKET-DIGITS と同じ 96 bit)。
(val SOCKET-DIGITS 24)
;; 引き取らない訳の語(R6 — 行 worker: job-not-adopted の reason)。
(val NOT-ADOPTED-GONE "gone")
(val NOT-ADOPTED-REFUSED "refused")


(defrecord JobOwnerRecord
  "常駐の job 1 本の持ち主の記録(起こした世代が書き、引き取った世代が持ち主を書き替える): job = job の名・instance = process の世代の名・
   attempt = 試行の番号・spec-hash = 起こした宣言の指紋・placement = 割り当ての世代(None = 名乗らない)・pid と start-ticks = 見張り(shim)の
   pid と起こした刻の印(pid の使い回しを見分ける)・socket = 持ち主の socket・exit-path = 見張りが終了コードを書く file・started-ms = 起こした
   刻(epoch ms)・generation = 今の持ち主の worker の世代の印。"
  {:tags {:context "worker" :role "type"}}
  (#^ str job)
  (#^ str instance)
  (#^ int attempt)
  (#^ str spec-hash)
  (#^ (| int None) placement)
  (#^ int pid)
  (#^ int start-ticks)
  (#^ str socket)
  (#^ str exit-path)
  (#^ int started-ms)
  (#^ str generation))


(defk owners-dir-of [log-dir]
  {:pre [(: log-dir str)] :post [(: % str)] :tags {:context "worker" :role "judgment"}}
  "子の出力の dir から持ち主の記録の置き場を導くため(頭の註)。"
  (+ (.rstrip log-dir "/") "/" OWNERS-DIR))


(defk owner-record-path [owners-dir instance]
  {:pre [(: owners-dir str) (: instance str)] :post [(: % str)] :tags {:context "worker" :role "judgment"}}
  "置き場と process の世代の名から記録の file の path を導くため。"
  (+ owners-dir "/" instance RECORD-SUFFIX))


(defk owner-socket-dir-of [log-dir]
  {:pre [(: log-dir str)] :post [(: % str)] :tags {:context "worker" :role "judgment"}}
  "子の出力の dir から持ち主の socket の dir を導くため(頭の註 — 同じ機体の 2 つの worker が別の dir を持つ)。"
  (.format "{}/doeff-owners-{}" WARM-SOCKET-ROOT (cut (.hexdigest (hashlib.sha256 (.encode log-dir "utf-8"))) 0 SOCKET-DIGITS)))


(defk owner-socket-of [log-dir instance]
  {:pre [(: log-dir str) (: instance str)] :post [(: % (| str None))] :tags {:context "worker" :role "judgment"}}
  "持ち主の socket の path を導くため。unix socket の上限を越える path は None(その job は socket を持たずに起こす — 引き取れない訳は
   起こした世代の log と、次の世代の job-not-adopted の行が名指す)。"
  (<- folder str (owner-socket-dir-of log-dir))
  (val path (.format "{}/{}.sock" folder instance))
  (if (> (len (.encode path "utf-8")) SOCKET-PATH-LIMIT) None path))


(defk take-line [generation]
  {:pre [(: generation str) (> (len generation) 0)] :post [(: % str)] :tags {:context "worker" :role "judgment"}}
  "引き取りの頼みの 1 行(shim の owner_served が読む形 take <世代>)を作るため。"
  (.format "take {}\n" generation))


(defk adoptable-spec [record desired generation held]
  {:pre [(: record JobOwnerRecord) (: desired tuple) (: generation str) (: held frozenset)] :post [(: % (| JobSpec None))]
   :tags {:context "worker" :role "judgment"}}
  "記録 record の job を、この世代 generation が引き取る時の宣言(頭の註の引き取る job — 引き取らなければ None)。desired = この世代の
   最後に読めた宣言の job の列(止まり始めた・途絶で絞った拍の宣言は呼び手が渡さない)・held = この世代が今持つ job の名。"
  (when (or (= record.generation generation) (in record.job held))
    (return None))
  (for [spec desired]
    (when (and (= spec.name record.job) (not spec.once) (= spec.placement record.placement)
               (= (spec-hash spec) record.spec-hash))
      (return spec)))
  None)

