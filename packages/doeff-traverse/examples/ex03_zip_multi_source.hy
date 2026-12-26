;;; Example 3: Zip — combining results from independent computations.
;;;
;;; Two independent Traversals + Zip.
;;; Different items may fail in different stages.
;;; Zip produces failure union.

(require doeff-hy.macros [defk defp <- fnk])
(import doeff [do :as _doeff-do])
(import doeff [run])

(import doeff_core_effects [try-handler :as try_handler])
(import doeff_core_effects [scheduled])

(import doeff_traverse [Traverse Reduce Zip Inspect])
(import doeff_traverse [sequential fail-handler :as fail_handler])
(import doeff_traverse [try-call :as try_call])


;; ---------------------------------------------------------------------------
;; Simulated computations (may fail)
;; ---------------------------------------------------------------------------

(defn compute-embedding [text]
  (when (in "error_embed" text)
    (raise (ValueError (+ "embedding failed for: " text))))
  [(* (len text) 0.1) (* (len text) 0.2)])

(defn generate-summary [text]
  (when (in "error_summary" text)
    (raise (ValueError (+ "summary failed for: " text))))
  (+ "summary of '" text "'"))

(defn score-pair [pair]
  (setv #(embedding summary) pair)
  (round (* (len summary) (get embedding 0)) 2))


;; ---------------------------------------------------------------------------
;; Pipeline: all kleisli arrows
;; ---------------------------------------------------------------------------

(defk embed [item]
  {:pre [(: item str)]
   :post [(: % list)]}
  (<- result (try_call compute-embedding item))
  result)

(defk summarize [item]
  {:pre [(: item str)]
   :post [(: % str)]}
  (<- result (try_call generate-summary item))
  result)

(defk score [pair]
  {:pre [(: pair tuple)]
   :post [(: % float)]}
  (score-pair pair))

(defk multi-source-pipeline [items]
  {:pre [(: items list)]
   :post [(: % dict)]}
  ;; Two independent traversals
  (<- embeddings (Traverse embed items))
  (<- summaries (Traverse summarize items))

  ;; Zip: item-indexed join. Failed in either → failed in result.
  (<- combined (Zip embeddings summaries))

  ;; Score valid pairs
  (<- scores (Traverse score combined))

  ;; Aggregate
  (<- total (Reduce (fnk [acc x] (+ acc x)) 0.0 scores))
  (<- count (Reduce (fnk [acc _] (+ acc 1)) 0 scores))
  (val avg-score (if count (round (/ total count) 2) 0))

  (<- report (Inspect scores))
  {"avg_score" avg-score "report" report})


;; ---------------------------------------------------------------------------
;; Run
;; ---------------------------------------------------------------------------

(defn run-it [program]
  (run (scheduled
    (sequential (fail_handler (try_handler program))))))

(setv items ["hello world"
             "error_embed here"
             "good data"
             "error_summary here"
             "more good data"])

(defp program
  {:post [(: % dict)]}
  "The multi-source pipeline over items."
  (<- answer dict (multi-source-pipeline items))
  answer)

(setv out (run-it program))

(print "Average score:" (get out "avg_score"))
(print)
(print "Per-item report:")
(for [item (get out "report")]
  (setv status (if item.failed "FAILED" "OK"))
  (print " " (+ "[" (str item.index) "] " status ": value=" (str item.value))))
