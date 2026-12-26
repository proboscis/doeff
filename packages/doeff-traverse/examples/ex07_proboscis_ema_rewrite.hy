;;; Example 7: Realistic rewrite of proboscis-ema news pipeline.
;;;
;;; Original (Python, news/pipeline.py):
;;;   - throttled_gather with semaphore (wrap_with_semaphore + async_gather)
;;;   - Try() per item → list[Result[T]]
;;;   - _normalize_movement_result + zip + filter
;;;   - PipelineResult with successful_price_movements / failed_price_movements
;;;   - Manual error classification (symbol_not_found, market_closed, etc.)
;;;
;;; Rewrite (Hy, doeff-traverse):
;;;   - traverse replaces throttled_gather + Try wrapping
;;;   - Reduce replaces manual success/failure counting
;;;   - Zip replaces manual zip + normalize
;;;   - Collection tracks per-item failure automatically
;;;   - No error handling in pipeline logic
;;;
;;; This example uses mock effects for demonstration.

(require doeff-hy.macros [defk defp <- traverse defhandler])
(import doeff [do :as _doeff-do])
(import doeff [run EffectBase])

(import doeff_core_effects [try-handler :as try_handler])
(import doeff_core_effects [scheduled])

(import doeff_traverse [Traverse :as _doeff_traverse_Traverse])
(import doeff_traverse [Fail Reduce Zip Inspect])
(import doeff_traverse [sequential parallel fail-handler :as fail_handler])
(import doeff_traverse [try-call :as try_call])


;; ===========================================================================
;; Effects — domain operations, no implementation
;; ===========================================================================

(defclass IndexNews [EffectBase]
  "Index a news event for signal generation."
  (defn __init__ [self event]
    (.__init__ (super))
    (setv self.event event)))

(defclass GenerateSignal [EffectBase]
  "Generate trading signals from an indexed event."
  (defn __init__ [self indexed-event]
    (.__init__ (super))
    (setv self.indexed-event indexed-event)))

(defclass FetchPrice [EffectBase]
  "Fetch price series for a signal's symbol.
   The backend reports a failure as Fail with SymbolNotFound or MarketClosed,
   so a reader of the failed items tells the kinds apart by type, not by message."
  (defn __init__ [self signal]
    (.__init__ (super))
    (setv self.signal signal)))

(defclass SymbolNotFound [ValueError]
  "FetchPrice failure: the backend does not know the symbol.")

(defclass MarketClosed [ValueError]
  "FetchPrice failure: the market for the symbol is closed.")


;; ===========================================================================
;; Pipeline logic — NO error handling, NO throttle, NO Try, NO Result
;;
;; Original proboscis-ema had:
;;   - wrap_with_semaphore() per task
;;   - Try() wrapping each computation
;;   - _normalize_movement_result() to convert exceptions
;;   - zip(signals, raw_movements) + filter by is_ok/is_err
;;   - PipelineResult with success/failure lists
;;
;; All of that is gone. Just data flow.
;; ===========================================================================

(defk index-event [event]
  "Index one news event."
  {:pre [(: event str)]
   :post [(: % dict)]}
  (<- result (IndexNews event))
  result)

(defk generate-signal [indexed]
  "Generate signal from one indexed event."
  {:pre [(: indexed dict)]
   :post [(: % dict)]}
  (<- result (GenerateSignal indexed))
  result)

(defk fetch-price [signal]
  "Fetch price data for one signal.
   None when a Fail handler resumes the failure with None (e.g. normalize_to_none)."
  {:pre [(: signal dict)]
   :post [(: % (| float None))]}
  (<- result (FetchPrice signal))
  result)

(defk count-pair [n pair]
  "Reduce step: count one valid (signal, price) pair."
  {:pre [(: n int) (: pair tuple)]
   :post [(: % int)]}
  (+ n 1))

(defk news-pipeline [events]
  "Full news pipeline: index → signals → prices → report.

   Original was ~100 lines with throttled_gather, Try, zip, filter.
   This is ~10 lines."
  {:pre [(: events list)]
   :post [(: % dict)]}
  ;; Stage 1: index each event
  (<- indexed
    (traverse
      (<- event (Iterate events :label "index"))
      (<- result (index-event event))
      result))

  ;; Stage 2: generate signals per indexed event
  (<- signals
    (traverse
      (<- idx (Iterate indexed :label "signal"))
      (<- sig (generate-signal idx))
      sig))

  ;; Stage 3: fetch prices per signal
  (<- prices
    (traverse
      (<- sig (Iterate signals :label "price"))
      (<- price (fetch-price sig))
      price))

  ;; Stage 4: zip signals with prices (failure union)
  (<- paired (Zip signals prices))

  ;; Stage 5: count successes via Reduce (only valid items are folded)
  (<- success-count (Reduce count-pair 0 paired))
  ;; Total - success = failed
  (setv fail-count (- (len events) success-count))

  ;; Inspect for post-hoc analysis
  (<- report (Inspect paired))

  {"paired" paired
   "success" success-count
   "fail" fail-count
   "report" report})


;; ===========================================================================
;; Mock backends
;; ===========================================================================

;; Simulate: some symbols not found, some markets closed
(setv _mock-prices
  {"AAPL" 150.0
   "GOOGL" 2800.0
   ;; BADCO → symbol not found
   ;; CLOSED → market closed
   "MSFT" 300.0})

(defhandler mock-backend
  "Mock handler for all domain effects."
  (IndexNews [event]
    (resume {"event" event "indexed" True}))

  (GenerateSignal [indexed-event]
    (resume {"symbol" (get indexed-event "event") "time" "2024-01-01"}))

  (FetchPrice [signal]
    (setv symbol (get signal "symbol"))
    (cond
      (= symbol "BADCO")
        (do
          (<- (Fail (SymbolNotFound (+ "symbol not found: " symbol))
                    :symbol symbol))
          ;; if Fail handler resumes (e.g., normalize-to-none), this continues
          (resume None))
      (= symbol "CLOSED")
        (do
          (<- (Fail (MarketClosed (+ "market closed for: " symbol))
                    :symbol symbol))
          (resume None))
      True
        (resume (get _mock-prices symbol)))))


;; ===========================================================================
;; Run
;; ===========================================================================

(defn with-stack [stack program]
  (setv body program)
  (for [h stack]
    (setv body (h body)))
  (scheduled body))

(setv events ["AAPL" "BADCO" "GOOGL" "CLOSED" "MSFT"])
(defp program
  {:post [(: % dict)]}
  "The news pipeline over events."
  (<- answer dict (news-pipeline events))
  answer)

;; Sequential + fail-handler (BADCO and CLOSED become failed items)
(print "=== sequential (failed items skipped) ===")
(setv out (run (with-stack
  [try_handler mock-backend fail_handler sequential]
  program)))
(print "Success:" (get out "success"))
(print "Failed:" (get out "fail"))
(print)

;; Parallel + same strategy
(print "=== parallel(3) (same result, faster) ===")
(setv out (run (with-stack
  [try_handler mock-backend fail_handler (parallel 3)]
  program)))
(print "Success:" (get out "success"))
(print "Failed:" (get out "fail"))
(print)

;; Inspect: per-item history across all stages
(import traceback :as tb)

(print "=== item history ===")
(for [item (get out "report")]
  (setv status (if item.failed "FAILED" "OK"))
  (print (+ "  [" (str item.index) "] " status ": " (str item.value)))
  (for [h item.history]
    (setv detail (if h.detail (+ " — " h.detail) ""))
    (setv stage (if h.stage (+ h.stage ": ") ""))
    (print (+ "      " stage h.event detail)))
  ;; Show traceback for failed items
  (when (and item.failed (isinstance item.value BaseException))
    (print "      --- traceback ---")
    (for [line (tb.format_exception item.value)]
      (print (+ "      " (.rstrip line))))))
