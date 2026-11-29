;;; 書く先の coordinator が受けない欄を持つ宣言の書き(shared/entry/declare の apply-declaration-withholding・withheld-limit-written)と、
;;; 受ける欄の組を答える coordinator の GET /resources。
;;;
;;; 起きた事: 系の宣言が組の上限に新しい欄(cpuMillis)を書き、それを知らない古い coordinator が組の上限の書きを 400 で断ったので、宣言の
;;; 道具は行も書かずに偽で終わり、同じ系へのほかの変更も本番に出なくなった。
;;; 検: HTTP の答え手だけを台本の coordinator の代役に替える。代役は受ける欄の組 accepted を持ち、組の上限の書きを受け口と同じく
;;; その組の外の欄で 400 で断る(古い coordinator の模擬)。
;;; 失敗ケース: 欄を除かない書き(apply-declaration)は、古い代役の前で偽(直す前の形)。
(require doeff-hy.macros [deftest defhandler <- val])
(val MODULE-TAGS {:context "doeff-cluster-test" :role "test"})
(import json)
(import doeff [with-handlers])
(import doeff_core_effects [slog-discard-handler])
(import doeff_core_effects [HttpRequest HttpResponse])
(import doeff_cluster [GroupLimit system-of system-declaration ClusterState])
(import doeff_cluster._shared.entry.declare [apply-declaration apply-declaration-withholding withheld-limit-written])
(import doeff_cluster._shared.intent.service_model [DeclarationApplied WithheldField])
(import doeff_cluster._shared.core.detached_rules [GROUP-LIMIT-KEYS])
(import doeff_cluster._coordinator.core.resource_policy [resource-schema])
(import doeff_cluster._coordinator.protocol.replies [reply-json])

(val URL "http://coordinator.test")
(val SYSTEM (system-of "alpha" #() :task-limits #((GroupLimit :group "idle" :scope "worker" :limit 4 :cpu-millis 250)
                                                  (GroupLimit :group "heavy" :scope "worker" :limit 2))))
(val DECLARATION (system-declaration SYSTEM "rev" :versions {"python" "3"}))
;; cpuMillis を知らない古い coordinator の受ける欄。
(val OLD-KEYS #("limit" "perPart" "scope" "system"))


(defhandler stand-in-coordinator [#^ dict world]
  ;; coordinator の資源の口の代役: GET /resources は world の keys(None なら 404 — 組を答えない古い coordinator)を答え、組の上限は
  ;; 無い(GET は 404)ので POST で作る。POST の spec に keys の外の欄が在れば受け口と同じく 400 で断る。書いた本文は world の posts に積む。
  ;; 引数に残す理由: 代役の世界は検ごとに作る台本で、業務の Program が読む設定ではない。
  (HttpRequest [method url body]
    (val keys (get world "keys"))
    (cond
      (and (= method "GET") (= url (+ URL "/resources")))
        (resume (if (is keys None)
                    (HttpResponse 404 {} b"" "" url 0.0)
                    (HttpResponse 200 {} b"" (json.dumps {"specFields" {"GroupLimit" (list keys)} "coordinatorCommit" (get world "commit")})
                                  url 0.0)))
      (and (= method "GET") (in "/resources/GroupLimit/" url))
        (resume (HttpResponse 404 {} b"" "" url 0.0))
      (and (= method "POST") (.endswith url "/resources/GroupLimit"))
        (do (setv (get world "posts") (+ (get world "posts") #(body)))
            (resume (HttpResponse (if (- (set (get body "spec")) (set (or keys GROUP-LIMIT-KEYS))) 400 201) {} b"" "" url 0.0)))
      True (raise (AssertionError (.format "思わない要求: {} {}" method url))))))


(deftest test-the-strict-declare-is-refused-by-a-coordinator-that-does-not-know-a-field
  ;; 失敗ケース(直す前の形): 欄を除かない書きは、cpuMillis を知らない coordinator に組の上限を断られて偽(行も書かない)。
  (val world {"keys" OLD-KEYS "commit" "old-doeff" "posts" #()})
  (<- ok bool (with-handlers [slog-discard-handler (stand-in-coordinator world)]
                (apply-declaration URL DECLARATION "c-test")))
  (assert (not ok)))


(deftest test-the-withholding-declare-writes-the-rest-and-answers-the-withheld-field
  ;; 受けない欄だけを除いて書き、残り(cpuMillis の無い組・ほかの組)は全部通る。除いた欄は除く前の組の上限つきで答えに載る。
  (val world {"keys" OLD-KEYS "commit" "old-doeff" "posts" #()})
  (<- applied DeclarationApplied (with-handlers [slog-discard-handler (stand-in-coordinator world)]
                                   (apply-declaration-withholding URL DECLARATION "c-test")))
  (assert applied.ok applied)
  (assert (= applied.coordinator-commit "old-doeff"))
  (assert (= (tuple (gfor w applied.withheld #(w.kind w.name w.field))) #(#("GroupLimit" "idle" "cpuMillis"))) applied.withheld)
  (assert (= (. (get applied.withheld 0) limit cpu-millis) 250))
  (assert (= (tuple (gfor b (get world "posts") #((get b "name") (sorted (get b "spec")))))
             #(#("idle" ["limit" "scope" "system"]) #("heavy" ["limit" "scope" "system"])))
          (get world "posts")))


(deftest test-a-coordinator-without-the-schema-is-written-without-withholding
  ;; 組を答えない古い coordinator(GET /resources が 404)には除かずに書き、欄を知らなければ従来どおり断られる(黙って除かない)。
  (val world {"keys" None "commit" None "posts" #()})
  (<- applied DeclarationApplied (with-handlers [slog-discard-handler (stand-in-coordinator world)]
                                   (apply-declaration-withholding URL DECLARATION "c-test")))
  (assert (= applied.withheld #()))
  (assert (= (sorted (get (get (get world "posts") 0) "spec")) ["cpuMillis" "limit" "scope" "system"])))


(deftest test-the-withheld-limit-is-written-once-the-coordinator-accepts-the-field
  ;; 負いを閉じる回: coordinator がまだ欄を受けなければ書かずに None、受ける版に成ったら除いた欄を含めて書いて真。
  (<- first DeclarationApplied (with-handlers [slog-discard-handler (stand-in-coordinator {"keys" OLD-KEYS "commit" "old-doeff" "posts" #()})]
                                 (apply-declaration-withholding URL DECLARATION "c-test")))
  (val limit (. (get first.withheld 0) limit))
  (val still-old {"keys" OLD-KEYS "commit" "old-doeff" "posts" #()})
  (<- waiting (| bool None) (with-handlers [slog-discard-handler (stand-in-coordinator still-old)]
                              (withheld-limit-written URL "c-test" limit)))
  (assert (is waiting None))
  (assert (= (get still-old "posts") #()))
  (val upgraded {"keys" (tuple (sorted GROUP-LIMIT-KEYS)) "commit" "new-doeff" "posts" #()})
  (<- written (| bool None) (with-handlers [slog-discard-handler (stand-in-coordinator upgraded)]
                              (withheld-limit-written URL "c-test" limit)))
  (assert (is written True))
  (assert (= (get (get (get upgraded "posts") 0) "spec") {"scope" "worker" "limit" 4 "system" "alpha" "cpuMillis" 250})
          (get upgraded "posts")))


(deftest test-the-coordinator-answers-the-fields-its-intake-accepts
  ;; GET /resources の答えは受け口の検めが読む同じ組(GROUP-LIMIT-KEYS)から作る — 手で写した表を持たない。
  (<- schema object (resource-schema (ClusterState)))
  (<- body dict (reply-json schema))
  (assert (= (get body "specFields") {"GroupLimit" (sorted GROUP-LIMIT-KEYS)}) body)
  (assert (not-in "coordinatorCommit" body)))
