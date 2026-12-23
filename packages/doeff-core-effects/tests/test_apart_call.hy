;;; Check for run-apart (apart_call.hy): the program's computation runs outside the scheduler thread of the task that fired it, and the effects the program issues are
;;; answered by the handler at the place that fired it.
;;;   - Other tasks of the run that fired it keep running during the computation (the clock tick advances at least MIN-TICKS times during COMPUTE-SECONDS). The computation runs in another thread, and the effect
;;;     answers come from the handler of the firing thread. Counterexample: firing the same program without run-apart, the tick does not advance during the computation (it occupies the thread).
;;;   - Failures pass in both directions: an effect refused by the responder is thrown to the program as an exception (the program can catch it), and an exception of the program is the exception of run-apart.
;;;   - The program of Try stays in another thread (it is not sent back to where it was fired).
;;;   - Cancelling the task that fired it closes the channel, and ApartClosed is thrown to the program that was waiting for an answer (the program's cleanup runs).
;;;   - run-apart-scheduled: the program's tasks and the effects its own handlers answer stay on the other thread. The three checks inner-spawn-runs-apart, cleanup-effect-is-answered and
;;;     only-escaping-effects-cross take the handler to check, and fail with run-apart (test-run-apart-fails-the-three-checks keeps that difference).
(require doeff-hy.macros [deftest defk <- val var])
(require doeff-hy.handle [defhandler])
(import os)
(import threading)
(import time)
(import pytest)
(import dataclasses [dataclass])
(import doeff [run with_handlers EffectBase Program])
(import collections.abc [Callable])
(import datetime [datetime timezone])
(import doeff_core_effects [CompletePromise CreatePromise Get Promise Put RunOutside Spawn Task TaskPriority Wait Cancel TaskCancelledError run-apart-scheduled shielded state])
(import doeff_core_effects [Try maybe result scheduled])
(import doeff_core_effects [await-handler])
(import doeff_time [Delay GetTime SimClock async-time-handler sim-time-handler])
(import doeff_core_effects [ApartClosed run-apart])
(import doeff_core_effects._scheduler [_QUIET-REPORT-PRIORITY])

;; The waits in this file are about real time on another thread (what they cover is in this file's row of tests/realtime_tests.toml) - the test-sleep rule
;; (DOEFF211 of doeff-linter) is not applied to sleeps inside a file that declares itself realtime.
(val pytestmark pytest.mark.realtime)

;; The seconds the program computes without issuing an effect, the seconds of the tick of the other tasks of the run that fired it, the lower bound of ticks that must advance during the computation, and the upper bound in seconds for waiting for the program's cleanup after cancelling
;; (seconds).
(val COMPUTE-SECONDS 0.5)
(val TICK-SECONDS 0.01)
(val MIN-TICKS 10)
(val CLOSE-SECONDS 5.0)


(defclass [(dataclass :frozen True)] AnsweringThread [EffectBase]
  "An effect that asks for the number of the thread that answered (to read whether the handler at the firing place answered).")


(defclass [(dataclass :frozen True)] Refused [EffectBase]
  "An effect that the responder at the firing place refuses (to read whether the refusal is passed to the program).")


(defhandler caller-answers
  ;; A responder that exists only at the firing place -- to read that the effects of a program in another thread are answered here.
  (AnsweringThread [] (resume (threading.get-ident)))
  (Refused [] (raise (ValueError "the responder at the firing place refused"))))


(defk next-count [n]
  {:pre [(: n int)] :post [(: % int)]}
  "One step of computation (a Program that issues no effect)."
  (+ n 1))


(defk computed-on [seconds]
  {:pre [(: seconds float)] :post [(: % tuple)]}
  "To compute for seconds seconds without issuing an effect, then issue an effect once at the end, and return #(number of steps, thread that computed, thread that answered)."
  (val until (+ (time.monotonic) seconds))
  (var steps 0)
  (while (< (time.monotonic) until)
    (<- counted int (next-count steps))
    (:= steps counted))
  (<- answered int (AnsweringThread))
  #(steps (threading.get-ident) answered))


(defk ticking [stop]
  {:pre [(: stop threading.Event)] :post [(: % int)]}
  "To count clock ticks until stop, as another task of the run that fired it."
  (var ticks 0)
  (while (not (.is-set stop))
    (<- (Delay TICK-SECONDS))
    (:= ticks (+ ticks 1)))
  ticks)


(defk with-ticker [program]
  {:pre [(: program Program)] :post [(: % tuple)]}
  "To start a task that counts ticks on the side, fire the program, and return #(the program's answer, number of ticks)."
  (val stop (threading.Event))
  (<- ticker (Spawn (ticking stop)))
  (<- answer program)
  (.set stop)
  (<- ticks int (Wait ticker))
  #(answer ticks))


(deftest test-the-program-computes-apart-and-its-effects-are-answered-here
  (<- seen tuple (with_handlers [await-handler (async-time-handler) caller-answers]
                                (with-ticker (run-apart (computed-on COMPUTE-SECONDS)))))
  (val answer (get seen 0))
  (val ticks (get seen 1))
  (val here (threading.get-ident))
  (assert (> (get answer 0) 0) answer)
  (assert (!= (get answer 1) here) "the computation ran in the firing thread")
  (assert (= (get answer 2) here) "the handler at the place that issued the effect did not answer")
  (assert (>= ticks MIN-TICKS) (.format "the tick of the run that fired it advanced only {} times during the computation" ticks)))


(deftest test-computing-in-place-holds-the-thread
  ;; Counterexample: the same program without run-apart stops the other tasks of the run that fired it during the computation.
  (<- seen tuple (with_handlers [await-handler (async-time-handler) caller-answers]
                                (with-ticker (computed-on COMPUTE-SECONDS))))
  (assert (<= (get seen 1) 1) (.format "the tick advanced {} times during the in-place computation" (get seen 1))))


(defk refusal-caught []
  {:pre [] :post [(: % str)]}
  "To fire an effect that the responder refuses, catch the refusal exception, and return its text."
  (try
    (<- (Refused))
    "not refused"
    (except [error ValueError]
      (str error))))


(defk broken []
  {:pre [] :post [(: % str)]}
  "A program that fails."
  (raise (KeyError "a program in another thread failed")))


(deftest test-failures-cross-in-both-directions
  (<- caught str (with_handlers [caller-answers] (run-apart (refusal-caught))))
  (assert (= caught "the responder at the firing place refused") caught)
  (var raised None)
  (try
    (<- (run-apart (broken)))
    (except [error KeyError]
      (:= raised error)))
  (assert (is-not raised None) "the program's exception does not rise from run-apart"))


(defk computed-thread []
  {:pre [] :post [(: % int)]}
  "To return the number of the thread that computed (run as the program of Try)."
  (threading.get-ident))


(defk thread-inside-try []
  {:pre [] :post [(: % int)]}
  "To return the number of the thread that computed inside the program of Try."
  (<- attempted (Try (computed-thread)))
  attempted.value)


(deftest test-try-runs-apart
  ;; Try answers inside the VM of another thread (if it were sent back to the firing place, the program of Try would run in the firing thread).
  (<- inside int (run-apart (thread-inside-try)))
  (assert (!= inside (threading.get-ident)) "the program of Try ran in the firing thread"))


(defk waits-long [closed]
  {:pre [(: closed threading.Event)] :post [(: % str)]}
  "To fire a long wait and set closed when the channel closes (to read whether the cleanup after cancelling reaches the program)."
  (try
    (<- (Delay 30.0))
    "woke up"
    (except [error ApartClosed]
      (.set closed)
      (raise))))


(defk cancelled-while-waiting [closed]
  {:pre [(: closed threading.Event)] :post [(: % bool)]}
  "To cancel the task that fired run-apart while the program waits for an effect answer, and return whether it ended by the cancellation."
  (<- task (Spawn (run-apart (waits-long closed))))
  (<- (Delay 0.2))
  (<- (Cancel task))
  (try
    (<- (Wait task))
    False
    (except [TaskCancelledError]
      True)))


(deftest test-cancelling-the-caller-closes-the-lane
  (val closed (threading.Event))
  (<- cancelled bool (with_handlers [await-handler (async-time-handler)] (cancelled-while-waiting closed)))
  (assert cancelled "the task that fired it did not end by the cancellation")
  (assert (.wait closed CLOSE-SECONDS) "the channel closed but ApartClosed did not reach the program"))


(deftest test-the-apart-thread-ends-without-raising
  ;; Whether an answer or an exception, the other thread does not end with an exception such as a postcondition violation.
  (val raised [])
  (val previous threading.excepthook)
  (setv threading.excepthook (fn [args] (.append raised args.exc-value)))
  (try
    (<- (run-apart (next-count 1)))
    (try
      (<- (run-apart (broken)))
      (except [error KeyError]
        None))
    (for [thread (threading.enumerate)]
      (when (= thread.name "doeff-apart")
        (.join thread CLOSE-SECONDS)))
    (finally
      (setv threading.excepthook previous)))
  (assert (= raised []) raised))


;; --- run-apart-scheduled --------------------------------------------------------------------------------------------------------------

;; The tasks the counted program spawns, and the spawn site that tells them apart from the tasks the bridge spawns.
(val INNER-TASKS 5)
(val INNER-SITE "inner-work")


(defclass [(dataclass :frozen True)] Noted [EffectBase]
  "An effect answered only at the firing place (leaves word there). Answer = the thread that answered."
  (#^ str word))


(defhandler noting [#^ (get list str) words]
  ;; Keeps the words that reached the firing place.
  (Noted [word]
    (.append words word)
    (resume (threading.get-ident))))


(defhandler crossings [#^ (get list str) names]
  ;; Names the effects of the program that reach the firing place: its state effects, its notes and its own spawns (told by their site - the bridge spawns too). Each goes on unchanged
  ;; (reperform - a Spawn performed again from here would give the child only the handlers outside this one).
  (Get [] (.append names "Get") (reperform effect))
  (Put [] (.append names "Put") (reperform effect))
  (Noted [] (.append names "Noted") (reperform effect))
  (Spawn [site]
    (when (= site INNER-SITE)
      (.append names "Spawn"))
    (reperform effect)))


(defk spawned-thread []
  {:pre [] :post [(: % int)]}
  "To return the thread that runs a task the program spawned."
  (<- task Task (Spawn (computed-thread)))
  (<- thread int (Wait task))
  thread)


(defk inner-spawn-runs-apart [apart]
  {:pre [(: apart Callable)] :post [(: % None)]}
  "Check (a): a task the program spawns runs on the other thread."
  (<- thread int (apart (spawned-thread)))
  (assert (!= thread (threading.get-ident)) "the task the program spawned ran in the firing thread")
  None)


(defk parked-with-cleanup []
  {:pre [] :post [(: % None)]}
  "To wait for good and issue effects while unwinding: one that does not wait, and a shielded one that does."
  (<- never Promise (CreatePromise))
  (try
    (<- (Noted "parked"))
    (<- (Wait never.future))
    (finally
      (<- (Noted "cleaned"))
      (<- (shielded (Delay 0.05)))
      (<- (Noted "waited"))))
  None)


(defk cancelled-once-parked [apart words]
  {:pre [(: apart Callable) (: words (get list str))] :post [(: % (get list str))]}
  "To cancel the firing task once the program is parked, wait for it to end, and return the words that had arrived by then."
  (<- task Task (Spawn (apart (parked-with-cleanup))))
  (while (not-in "parked" words)
    (<- (Delay TICK-SECONDS)))
  (<- (Delay 0.1))
  (<- (Cancel task))
  (try
    (<- (Wait task))
    (except [TaskCancelledError]
      None))
  (list words))


(defk cleanup-effect-is-answered [apart]
  {:pre [(: apart Callable)] :post [(: % None)]}
  "Check (b): after a cancellation the effects of the program's finally are answered, and the firing task ends only after them."
  (val words [])
  (<- arrived list (with_handlers [await-handler (async-time-handler) (noting words)] (cancelled-once-parked apart words)))
  (assert (= arrived ["parked" "cleaned" "waited"]) arrived)
  None)


(defk counted-work []
  {:pre [] :post [(: % int)]}
  "To count INNER-TASKS tasks in the program's own state, and issue one effect its handlers do not answer."
  (<- (Put "count" 0))
  (for [_ (range INNER-TASKS)]
    (<- task Task (Spawn (counted-once) :site INNER-SITE))
    (<- (Wait task)))
  (<- (Noted "once"))
  (<- count int (Get "count"))
  count)


(defk counted-once []
  {:pre [] :post [(: % None)]}
  "To add one to the count."
  (<- count int (Get "count"))
  (<- (Put "count" (+ count 1)))
  None)


(defk only-escaping-effects-cross [apart]
  {:pre [(: apart Callable)] :post [(: % None)]}
  "Check (c): what the program's scheduler and handlers answer does not reach the firing place."
  (val names [])
  ;; The firing place has a state of its own: what a child of run-apart counts ends up there.
  (<- count int (with_handlers [(state {"count" 0}) (noting []) (crossings names)] (apart (with_handlers [(state)] (counted-work)))))
  (assert (= names ["Noted"]) names)
  (assert (= count INNER-TASKS) count)
  None)


(deftest test-scheduled-apart-keeps-the-spawned-tasks
  (<- (inner-spawn-runs-apart (run-apart-scheduled))))


(deftest test-scheduled-apart-answers-the-cleanup-after-a-cancellation
  (<- (cleanup-effect-is-answered (run-apart-scheduled))))


(deftest test-scheduled-apart-sends-back-only-what-escapes
  (<- (only-escaping-effects-cross (run-apart-scheduled))))


(deftest test-run-apart-fails-the-three-checks
  ;; Counterexample: the checks tell the two bridges apart.
  (for [check [inner-spawn-runs-apart cleanup-effect-is-answered only-escaping-effects-cross]]
    (var failed None)
    (try
      (<- (check run-apart))
      (except [error AssertionError]
        (:= failed error)))
    (assert (is-not failed None) check)))


(deftest test-scheduled-apart-passes-failures-in-both-directions
  (<- caught str (with_handlers [caller-answers] ((run-apart-scheduled) (refusal-caught))))
  (assert (= caught "the responder at the firing place refused") caught)
  (var raised None)
  (try
    (<- ((run-apart-scheduled) (broken)))
    (except [error KeyError]
      (:= raised error)))
  (assert (is-not raised None) "the program's exception does not rise from run-apart-scheduled"))


(defk waited-for [promise]
  {:pre [(: promise Promise)] :post [(: % str)]}
  "To wait for a promise of the run this runs in (its .future is read there - header note of _apart_call.hy)."
  (<- word str (Wait promise.future))
  word)


(defk handed-over [here]
  {:pre [(: here Promise)] :post [(: % str)]}
  "To wait for a promise of the firing run while another task of the program gets its answer and completes that promise."
  (<- waiting Task (Spawn (RunOutside (waited-for here))))
  (<- (Noted "asked while the other waits"))
  (<- (RunOutside (CompletePromise here "handed")))
  (<- word str (Wait waiting))
  word)


(deftest test-a-waiting-answer-holds-up-only-its-task
  (<- here Promise (CreatePromise))
  (<- word str (with_handlers [(noting [])] ((run-apart-scheduled) (handed-over here))))
  (assert (= word "handed") word))


(defhandler slow-note [#^ (get list str) words]
  ;; An answer that takes long at the firing place and cleans up there.
  (Noted [word]
    (.append words (+ word " began"))
    (try
      (<- (Delay 30.0))
      (finally
        (.append words (+ word " unwound"))))
    (resume 0)))


(defk inner-task-cancelled []
  {:pre [] :post [(: % bool)]}
  "To cancel a task of the program while the firing place answers it, and return whether it ended by the cancellation."
  (<- task Task (Spawn (Noted "slow")))
  (<- (Delay 0.2))
  (<- (Cancel task))
  (try
    (<- (Wait task))
    False
    (except [TaskCancelledError]
      True)))


(deftest test-cancelling-an-inner-task-unwinds-its-answer-first
  (val words [])
  (val began (time.monotonic))
  (<- cancelled bool (with_handlers [await-handler (async-time-handler) (slow-note words)] ((run-apart-scheduled) (inner-task-cancelled))))
  (assert cancelled "the program's task did not end by the cancellation")
  (assert (= words ["slow began" "slow unwound"]) words)
  (assert (< (- (time.monotonic) began) 15.0) "the cancellation waited for the answer"))


(val SIM-START (datetime 2026 1 1 :tzinfo timezone.utc))


(defk computes-then-waits [times]
  {:pre [(: times (get list float))] :post [(: % None)]}
  "To compute between virtual waits, and note the virtual second after each."
  (for [_ (range 3)]
    (time.sleep 0.05)
    (<- (Delay 1.0))
    (time.sleep 0.05)
    (<- now datetime (GetTime))
    (.append times (.total-seconds (- now SIM-START))))
  None)


(defk far-timer []
  {:pre [] :post [(: % None)]}
  "A task of the firing run whose timer a clock that runs ahead would reach."
  (for [_ (range 1000)]
    (<- (Delay 0.5)))
  None)


(defk under-virtual-clock [apart program]
  {:pre [(: apart Callable) (: program Program)] :post [(: % None)]}
  "To run program apart beside far-timer."
  (<- timer Task (Spawn (far-timer)))
  (<- (apart program))
  (<- (Cancel timer))
  None)


(deftest test-the-virtual-clock-waits-for-the-program
  (val times [])
  (<- (with_handlers [(sim-time-handler :clock (SimClock SIM-START))]
        (under-virtual-clock (run-apart-scheduled :holds-virtual-clock True) (computes-then-waits times))))
  (assert (= times [1.0 2.0 3.0]) times)
  ;; Counterexample: a bridge that does not hold the clock lets it run on while the program computes.
  (val loose [])
  (<- (with_handlers [(sim-time-handler :clock (SimClock SIM-START))] (under-virtual-clock (run-apart-scheduled) (computes-then-waits loose))))
  (assert (!= loose [1.0 2.0 3.0]) loose))


(defk idle-work []
  {:pre [] :post [(: % None)]}
  "Work of an IDLE task of the program: a short real-time computation."
  (time.sleep 0.05)
  None)


(defk waits-around-idle-work [times spawned-first]
  {:pre [(: times (get list float)) (: spawned-first bool)] :post [(: % None)]}
  "To finish an IDLE task in each round of a virtual wait - spawned before the wait or after its answer - and note the virtual second after each round."
  (for [_ (range 3)]
    (if spawned-first
        (do (<- ahead Task (Spawn (idle-work) :priority TaskPriority.IDLE))
            (<- (Delay 1.0))
            (<- (Wait ahead)))
        (do (<- (Delay 1.0))
            (<- behind Task (Spawn (idle-work) :priority TaskPriority.IDLE))
            (<- (Wait behind))))
    (<- now datetime (GetTime))
    (.append times (.total-seconds (- now SIM-START))))
  None)


;; The quiet report must come after every task of the program that can take a step, an IDLE one included, in either order of queueing and under
;; both schedulers (the program's scheduler reads DOEFF_SCHEDULER when the thread starts).
(deftest test-the-virtual-clock-waits-for-the-idle-tasks-of-the-program
  (val before (.get os.environ "DOEFF_SCHEDULER"))
  (try
    (for [implementation ["python" "rust"]]
      (.__setitem__ os.environ "DOEFF_SCHEDULER" implementation)
      (for [spawned-first [True False]]
        (val times [])
        (run (scheduled (with_handlers [(sim-time-handler :clock (SimClock SIM-START))]
                          (under-virtual-clock (run-apart-scheduled :holds-virtual-clock True) (waits-around-idle-work times spawned-first)))
                        :implementation implementation))
        (assert (= times [1.0 2.0 3.0]) #(implementation spawned-first times))))
    (finally
      (if (is before None)
          (.pop os.environ "DOEFF_SCHEDULER" None)
          (.__setitem__ os.environ "DOEFF_SCHEDULER" before)))))


(deftest test-a-priority-at-or-below-the-quiet-report-is-refused
  (val floor (- 1 (** 2 63)))
  (for [priority [floor (- floor 10)]]
    (with [(pytest.raises ValueError)] (Spawn (idle-work) :priority priority))
    (with [(pytest.raises ValueError)] (Wait None :priority priority)))
  ;; One step above the reserved value stays a user's priority, and only the reserved type itself passes at the reserved value.
  (val above (Spawn (idle-work) :priority (+ floor 1)))
  (assert (= above.priority (+ floor 1)))
  (val own (Spawn (idle-work) :priority _QUIET-REPORT-PRIORITY))
  (assert (= own.priority floor)))


;; The answer of a crossing effect comes back to the program as a value: the <- that emitted it opens it by the declaration (ADR-DOE-CORE-EFFECTS-003 R4), not
;; the task that answers it at the firing place. Counterexample: the bridge opened the answer at the firing place, so an absence there became an Absent with no
;; receiver (UnhandledEffect) instead of the program's own maybe giving Nothing.
(require doeff-hy.macros [defeffect])

(defclass [(dataclass :frozen True)] Row []
  "A row that could be read (the success answer)."
  #^ str text)

(defclass [(dataclass :frozen True)] Missing []
  "No row (the declared absence)."
  #^ str key)

(defclass [(dataclass :frozen True)] Unreachable []
  "The store cannot be reached (the declared failure)."
  #^ str key)

(defeffect ReadRow
  "A read whose absence and failure are declared."
  {:fields [(: key str)]
   :answer (| Row Missing Unreachable)
   :absent [Missing]
   :failure [Unreachable]
   :tags {:context "apart-test" :role "intent"}})

(defhandler rows
  ;; The store at the firing place: "gone" is unreachable, any other key is missing.
  (ReadRow [key] (resume (if (= key "gone") (Unreachable key) (Missing key)))))

(defk row-read [key]
  {:pre [(: key str)] :post [(: % Row)]}
  "One read opened by the program's own <-."
  (<- row Row (ReadRow key))
  row)

(defk absent-folded []
  {:pre [] :post [(: % "Nothing (the absence folded by maybe)")]}
  "A missing read under the program's own maybe."
  (<- found (maybe (row-read "k")))
  found)

(defk failure-folded []
  {:pre [] :post [(: % "Err (the failure folded by result)")]}
  "An unreachable read under the program's own result."
  (<- found (result (row-read "gone")))
  found)

(deftest test-a-crossing-answer-is-opened-by-the-program
  ;; Err has no value equality, so the answers are compared by repr.
  (for [#(folded expected) [#(absent-folded "Nothing") #(failure-folded "Err(Unreachable(key='gone'))")]]
    (assert (= (repr (run (scheduled (with_handlers [rows] (folded))))) expected))
    (for [apart [(run-apart-scheduled) run-apart]]
      (val there (run (scheduled (with_handlers [rows] (apart (folded))))))
      (assert (= (repr there) expected) #(folded apart there)))))
