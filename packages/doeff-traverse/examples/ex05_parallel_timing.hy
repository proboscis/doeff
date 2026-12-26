;;; Example 5: Parallel execution — same program, swappable backend + strategy.
;;;
;;; The pipeline performs a SlowCompute effect per item.
;;; Both the execution strategy AND the compute backend are handlers:
;;;
;;;   - sequential / parallel: how items are dispatched
;;;   - async-backend / sync-backend: how each SlowCompute is executed
;;;
;;; Same program runs with any combination.

(require doeff-hy.macros [defk defp defhandler <- traverse])
(import doeff [do :as _doeff-do])
(import doeff [run EffectBase])

(import doeff_core_effects [try-handler :as try_handler Await])
(import doeff_core_effects [await-handler :as await_handler])
(import doeff_core_effects [scheduled])

(import doeff_traverse [Traverse :as _doeff_traverse_Traverse])
(import doeff_traverse [Reduce])
(import doeff_traverse [sequential parallel fail-handler :as fail_handler])

(import time [time sleep])


;; ===========================================================================
;; SlowCompute effect — "compute x, takes ~100ms"
;; The logic doesn't know HOW this is executed.
;; ===========================================================================

(defclass SlowCompute [EffectBase]
  (defn __init__ [self x]
    (.__init__ (super))
    (setv self.x x)))


;; ===========================================================================
;; Pipeline — uses SlowCompute effect, no backend knowledge
;; ===========================================================================

(defk add [acc x]
  "Fold step: sum the computed values."
  {:pre [(: acc int) (: x int)]
   :post [(: % int)]}
  (+ acc x))

(defk pipeline [items]
  {:pre [(: items list)]
   :post [(: % int)]}
  (<- results
    (traverse
      (<- x (Iterate items))
      (<- y (SlowCompute x))    ;; effect — handler decides how
      y))
  (<- total (Reduce add 0 results))
  total)


;; ===========================================================================
;; Backend 1: async (non-blocking, benefits from parallelism)
;; ===========================================================================

(setv _ns {})
(exec "
import asyncio
async def _async_sleep_compute(x):
    await asyncio.sleep(0.1)
    return x * 10
" _ns)
(setv _async-impl (get _ns "_async_sleep_compute"))

(defhandler async-backend
  "Handle SlowCompute via async sleep (non-blocking)."
  (SlowCompute [x]
    (<- result (Await (_async-impl x)))
    (resume result)))


;; ===========================================================================
;; Backend 2: sync (blocking, no parallelism benefit)
;; ===========================================================================

(defhandler sync-backend
  "Handle SlowCompute via sync sleep (blocking)."
  (SlowCompute [x]
    (sleep 0.1)
    (resume (* x 10))))


;; ===========================================================================
;; Run: same program, different combinations
;; ===========================================================================

(setv items (list (range 1 11)))
(defp program
  {:post [(: % int)]}
  "The pipeline over items."
  (<- answer int (pipeline items))
  answer)

(defn with-stack [stack program]
  (setv body program)
  (for [h stack]
    (setv body (h body)))
  (scheduled body))

(defn timed-run [label stack]
  (setv t0 (time))
  (setv result (run (with-stack stack program)))
  (setv dt (round (- (time) t0) 2))
  (print (+ label (str result) " in " (str dt) "s")))

;; async backend + sequential: 10 × 100ms = ~1.0s
(timed-run "async + sequential:   "
  [try_handler async-backend fail_handler await_handler sequential])

;; async backend + parallel(10): all at once = ~0.1s
(timed-run "async + parallel(10): "
  [try_handler async-backend fail_handler await_handler (parallel 10)])

;; async backend + parallel(3): 4 batches = ~0.4s
(timed-run "async + parallel(3):  "
  [try_handler async-backend fail_handler await_handler (parallel 3)])

;; sync backend + sequential: 10 × 100ms = ~1.0s (same as async seq)
(timed-run "sync + sequential:    "
  [try_handler sync-backend fail_handler sequential])
