;;; Tests for cancelling a child-process request run by offloaded-subprocess-handler (os_process.hy) (the child-process-side
;;; user of the Handoff lock in offloaded_call.hy that #2792 L1276 made an RLock). Uses real children (/bin/sh, sleep, true).
;;;
;;;   (a) Cancel before the work starts: the work that spawns the child was handed to a thread, but the thread has not started it yet, and the
;;;       waiting task is cancelled. Handoff's give-up calls Future.cancel while holding the lock, and Future.cancel calls the completion
;;;       callback (deliver) on the same thread, so if the lock cannot be re-entered the scheduler thread stops right there. To reliably create
;;;       the before-start window, only this test replaces os_process's PROCESS-THREADS with GatedStart (an Executor that does not start work
;;;       until the gate opens). The cancelled work does not start even after the gate opens,
;;;       so the child is never spawned.
;;;   (b) Cancel while the child runs: the waiting task is cancelled after the child has written its own pid to a FIFO (so it is running).
;;;       The child is gone within the time limit (RunProcess timeout) plus the grace period -- both on the path that waits the same way
;;;       as subprocess.run (no process-group) and on the run-watched path
;;;       (process-group).
;;;   (c) Cancel while a child with no time limit runs: since there is no limit, the child would remain until it ends
;;;       naturally unless the cancel handling stops it (found in #2829 -- before, the answer was merely discarded). After the cancel, the child is
;;;       gone within RunProcess's stop-grace. On the process-group path, the grandchild the child started in the background is gone too (the whole group is stopped).
;;;   (d) When the (c) child ignores SIGTERM: it is stopped by SIGKILL after the stop-grace (the grandchild too, for a group).
;;;   (e) Counting stopped children: under metered-offloaded-subprocess-handler given a meter responder, cancelling (c) and (d) once each advances the meter's
;;;       counters process_cancel_terminated and process_cancel_killed by one each (rendering adds _total to the name). The counting happens outside the request's run (a new VM
;;;       on another thread), so the meter is a process-meter-handler (a per-test place name) that reads and writes the same place across runs.
;;;   (h) A call stuck before its child starts (the thread does not begin, or Popen does not return): the timeout answer comes at the limit, and a child that starts later is reaped.
;;;
;;; What is checked: the cancelled task ends with TaskCancelledError; the scheduler does not hang and moves on to the next task (a RunProcess of one child);
;;; no child is left over ((a) never starts; for (b)(c)(d) no pid is alive after the grace).
;;; The scenario runs in a new VM on a daemon thread separate from the test thread; if there is no answer in scenario-limit seconds, the test fails naming it -- even if the lock hangs,
;;; the test ends red with that thread left behind and does not stop the test suite (it does not wait for pytest's scaled per-test limit).
(require doeff-hy.macros [defhandler defk deff deftest <- val var])
(require doeff-hy.record [defrecord])
(import contextlib)
(import gc)
(import dataclasses [dataclass])
(import math)
(import os)
(import signal)
(import subprocess)
(import sys)
(import types)
(import unittest [mock])
(import threading)
(import time)
(import collections.abc [Callable])
(import concurrent.futures [Future])
(import pytest)
(import doeff [Program with_handlers])
(import doeff_core_effects [state])
(import doeff_core_effects [MeterSettings MeterSnapshot ReadMeter])
(import doeff_core_effects [process-meter-handler])
(import doeff_core_effects._os_process :as process-module)
(import doeff_core_effects [offloaded-subprocess-handler metered-offloaded-subprocess-handler]
        doeff_core_effects._os_process [CANCEL-TERMINATED-METRIC CANCEL-KILLED-METRIC])
(import doeff_core_effects._offloaded_call [ThreadPerCall run-detached])
(import doeff_core_effects [ProcessAlive ProcessOutcome RunProcess timed-out-outcome])
(import doeff_core_effects [scheduled CreateExternalPromise ExternalPromise Task Wait Spawn Cancel TaskCancelledError])

;; The waits in this file are about real time (what they are about is in this file's row of the roster tests/realtime_tests.toml) -- the sleep rule for tests
;; (DOEFF211 of doeff-linter) is not applied to sleeps in a file that declares itself realtime.
(val pytestmark pytest.mark.realtime)

;; Base (unscaled, scale=1.0) upper limit (seconds) for one scenario. It normally ends within 1 second. Past its scaled value, the scheduler thread is considered hung and the test fails.
(val BASE-SCENARIO-LIMIT 5.0)
;; Base (unscaled, scale=1.0) child's time limit in (b) (RunProcess timeout, seconds), grace (seconds) until the child is stopped and reaped after the limit, and interval (seconds) for asking whether it is alive.
(val BASE-CHILD-LIMIT 0.5)
(val BASE-GONE-GRACE 1.0)
(val POLL 0.02)
;; Root conftest.py's per_test_deadline base (seconds) and default load-scaling cap (ADR-DOE-ENFORCE-001 R6).
(val PER-TEST-BASE-DEADLINE 60.0)
(val DEADLINE-SCALE-CAP 8.0)
;; Template for a child that writes its own pid to $1 and then sleeps (exec, so the sleep has the same pid). The sleep seconds are scaled per load to remain strictly longer than child-limit + gone-grace.
(val PID-THEN-SLEEP-TEMPLATE "echo $$ > \"$1\"; exec sleep {}")
;; The child of the next task (the responder still runs children after the cancel) and its answer.
(val NEXT-ARGV #("true"))
(val NEXT-OUTCOME (ProcessOutcome :exit-code 0 :stdout "" :stderr ""))
;; Base (unscaled, scale=1.0) RunProcess's stop-grace for the (c)(d) child (seconds -- the grace from sending SIGTERM on cancel to SIGKILL).
(val BASE-CANCEL-GRACE 0.5)
;; Templates for the (c)(d) child: run without a time limit; if nobody stops it, it remains for unbounded-sleep-seconds (>= 30s, strictly above cancel-grace + gone-grace across all scales).
;; On the process-group path it starts one grandchild in the background and writes the child's and grandchild's pids to $1 (exec, so the sleep has the same pid as the child).
;; (d) ignores SIGTERM at the start (the ignore is inherited by the exec and the grandchild).
(val LONE-UNBOUNDED-TEMPLATE "echo $$ > \"$1\"; exec sleep {}")
(val GROUP-UNBOUNDED-TEMPLATE "sleep {0} & echo $$ $! > \"$1\"; exec sleep {0}")
(val IGNORE-TERM "trap '' TERM; ")


(defrecord CancelBudgets
  "Load-scaled wall-clock budgets and oracle-preserving child sleep durations derived from deadline_scale_factor (ADR-DOE-ENFORCE-001 R6):
   scale = validated factor (>= 1.0, finite); child-limit, cancel-grace, gone-grace, scenario-limit = scaled limits (seconds);
   child-sleep-seconds = (a)(b) sleep duration strictly above child-limit + gone-grace;
   unbounded-sleep-seconds = (c)(d)(e)(f) sleep duration strictly above cancel-grace + gone-grace."
  (#^ float scale)
  (#^ float child-limit)
  (#^ float cancel-grace)
  (#^ float gone-grace)
  (#^ float scenario-limit)
  (#^ int child-sleep-seconds)
  (#^ int unbounded-sleep-seconds))


(defk cancel-budgets [scale]
  {:pre [(: scale (| int float))] :post [(: % CancelBudgets)]
   :tags {:context "process-test" :role "judgment"}}
  "Compute load-scaled deadlines and oracle-preserving child sleep durations from deadline_scale_factor (scale >= 1.0, finite).
   Rejects non-finite values, booleans, and values below 1.0 with ValueError instead of silently falling back to 1.0."
  (when (or (isinstance scale bool) (not (math.isfinite scale)) (< scale 1.0))
    (raise (ValueError (.format "deadline_scale_factor must be a finite number >= 1.0, got {!r}" scale))))
  (val factor (float scale))
  (val child-limit (* BASE-CHILD-LIMIT factor))
  (val cancel-grace (* BASE-CANCEL-GRACE factor))
  (val gone-grace (* BASE-GONE-GRACE factor))
  (val scenario-limit (* BASE-SCENARIO-LIMIT factor))
  (val child-sleep-seconds (+ (math.ceil (+ child-limit gone-grace)) 5))
  (val unbounded-sleep-seconds (max 30 (+ (math.ceil (+ cancel-grace gone-grace)) 15)))
  (CancelBudgets :scale factor
                 :child-limit child-limit
                 :cancel-grace cancel-grace
                 :gone-grace gone-grace
                 :scenario-limit scenario-limit
                 :child-sleep-seconds child-sleep-seconds
                 :unbounded-sleep-seconds unbounded-sleep-seconds))


(defk pid-then-sleep-script [sleep-seconds]
  {:pre [(: sleep-seconds int)] :post [(: % str)]
   :tags {:context "process-test" :role "judgment"}}
  "Format the (a)(b) child script that writes its pid to $1 and sleeps sleep-seconds seconds."
  (.format PID-THEN-SLEEP-TEMPLATE sleep-seconds))


(defk unbounded-script [sleep-seconds grouped ignores-term]
  {:pre [(: sleep-seconds int) (: grouped bool) (: ignores-term bool)] :post [(: % str)]
   :tags {:context "process-test" :role "judgment"}}
  "Format the (c)(d) child script (with optional SIGTERM ignore and process-group grandchild) sleeping sleep-seconds seconds."
  (+ (if ignores-term IGNORE-TERM "")
     (.format (if grouped GROUP-UNBOUNDED-TEMPLATE LONE-UNBOUNDED-TEMPLATE) sleep-seconds)))


(defrecord BeforeStart
  "What scenario (a) saw: ended-by-cancel = whether the cancelled task ended with TaskCancelledError; held-cancelled = whether the Future of the work
   handed to the thread was cancelled; started = whether the work thread started the work after the gate opened; pid-written = whether the child woke up and wrote its pid;
   next-outcome = the answer of the next child run after the cancel."
  (#^ bool ended-by-cancel)
  (#^ bool held-cancelled)
  (#^ bool started)
  (#^ bool pid-written)
  (#^ ProcessOutcome next-outcome))


(defrecord WhileRunning
  "What scenario (b) saw: pid = the pid of the running child; ended-by-cancel = whether the cancelled task ended with TaskCancelledError;
   moved-on-seconds = seconds from the cancel to the next child's answer; next-outcome = the next child's answer; alive-at-deadline = whether the
   pid was still alive past the child's limit and grace."
  (#^ int pid)
  (#^ bool ended-by-cancel)
  (#^ float moved-on-seconds)
  (#^ ProcessOutcome next-outcome)
  (#^ bool alive-at-deadline))


(defrecord Unbounded
  "What scenarios (c)(d) saw: pids = the pids of the child (child and grandchild for a process-group); ended-by-cancel = whether the cancelled task ended with TaskCancelledError;
   moved-on-seconds = seconds from the cancel to the next child's answer; next-outcome = the next child's answer; survivors = the pids still alive past cancel-grace and
   gone-grace."
  (#^ (get tuple #(int ...)) pids)
  (#^ bool ended-by-cancel)
  (#^ float moved-on-seconds)
  (#^ ProcessOutcome next-outcome)
  (#^ (get tuple #(int ...)) survivors))


(defrecord CountedStops
  "What scenario (e) saw: pids = the stopped child leader pids (used to isolate caplog assertions from any earlier detached test);
   terminated, killed = the meter's counters (number stopped by SIGTERM, number that needed SIGKILL); survivors = the pids still alive after the grace of
   the two cancels."
  (#^ (get tuple #(int ...)) pids)
  (#^ float terminated)
  (#^ float killed)
  (#^ (get tuple #(int ...)) survivors))


(defclass GatedStart [ThreadPerCall]
  "Like ThreadPerCall in that each call starts one daemon thread, but an Executor that waits for the gate to open before the thread starts the work (turns the Future into running)
   (a test shell -- a resource, so not a value type). Passes the submitted Future to submitted, and whether the work started after the gate
   (the answer of set_running_or_notify_cancel -- False for a cancelled Future) to decided."

  (deff __init__ [self gate submitted decided scenario-limit]  ; cannot be a defk: initializing the resources of the test shell
    {:pre [(: self GatedStart) (: gate threading.Event) (: submitted (get ExternalPromise Future)) (: decided (get ExternalPromise bool)) (: scenario-limit float)]
     :post [(: % None)]}
    "To hold the gate, two promises that receive notifications, and the scaled gate wait limit (seconds)."
    (setv self.gate gate
          self.submitted submitted
          self.decided decided
          self.scenario-limit scenario-limit))

  (deff submit [self call #* args]  ; cannot be a defk: the Executor's interface (a concurrent.futures contract -- outside the VM)
    {:pre [(: self GatedStart) (: call Callable) (: args tuple)] :post [(: % Future)]}
    "To return a Future that runs call on a new thread after the gate opens, and to pass that Future to submitted."
    (setv future (Future))
    (.complete self.submitted future)
    (.start (threading.Thread :target self.start-after-gate :args #(future call args) :name "doeff-gated-call" :daemon True))
    future)

  (deff start-after-gate [self future call args]  ; cannot be a defk: the body of the work thread (outside the VM)
    {:pre [(: self GatedStart) (: future Future) (: call Callable) (: args tuple)] :post [(: % None)]}
    "To wait for the gate to open (up to self.scenario-limit seconds) and, if the Future was not cancelled, run call and put the answer in the Future."
    (.wait self.gate self.scenario-limit)
    (setv started (.set-running-or-notify-cancel future))
    (.complete self.decided started)
    (when started
      (try
        (.set-result future (call #* args))
        (except [error BaseException]
          (.set-exception future error))))))


(deff report-pid [fifo promise]  ; cannot be a defk: the body of a test-shell thread (waits outside the VM for the FIFO writer)
  {:pre [(: fifo str) (: promise (get ExternalPromise int))] :post [(: % None)]}
  "To read the pid the child wrote to the FIFO and pass it to the promise (the child waits to write until a reader opens, so the pid of the child that started is known without asking again)."
  (try
    (with [reader (open fifo :encoding "utf-8")]
      (.complete promise (int (.read reader))))
    (except [error Exception]
      (.fail promise error))))


(deff report-pids [fifo promise]  ; cannot be a defk: the body of a test-shell thread (waits outside the VM for the FIFO writer)
  {:pre [(: fifo str) (: promise (get ExternalPromise tuple))] :post [(: % None)]}
  "To read the whitespace-separated pids the child wrote to the FIFO (the child and, for a process-group, the grandchild) and pass them to the promise (the plural form of report-pid)."
  (try
    (with [reader (open fifo :encoding "utf-8")]
      (.complete promise (tuple (gfor word (.split (.read reader)) (int word)))))
    (except [error Exception]
      (.fail promise error))))


(defk ended-by-cancel [task]
  {:pre [(: task (get Task ProcessOutcome))] :post [(: % bool)]
   :tags {:context "process-test" :role "program"}}
  "To wait for the cancelled task and answer whether it ended by the cancel."
  (try
    (<- (Wait task))
    False
    (except [TaskCancelledError] True)))


(defk alive-at-deadline [pid deadline]
  {:pre [(: pid int) (: deadline float)] :post [(: % bool)]
   :tags {:context "process-test" :role "program"}}
  "To ask every POLL seconds until the child of pid is gone, and answer whether it was still alive past deadline (monotonic seconds)."
  (<- alive bool (ProcessAlive pid))
  (if (and alive (< (time.monotonic) deadline))
      (do (time.sleep POLL)
          (<- later bool (alive-at-deadline pid deadline))
          later)
      alive))


(defk survivors [pids deadline]
  {:pre [(: pids tuple) (: deadline float)] :post [(: % tuple)]
   :tags {:context "process-test" :role "program"}}
  "To answer which of pids were still alive past deadline (monotonic seconds) (asks alive-at-deadline for each -- the deadline is shared)."
  (var left #())
  (for [pid pids]
    (<- alive bool (alive-at-deadline pid deadline))
    (when alive
      (:= left (+ left #(pid)))))
  left)


(defk cancelled-before-the-call-starts [monkeypatch pid-file budgets]
  {:pre [(: monkeypatch pytest.MonkeyPatch) (: pid-file str) (: budgets CancelBudgets)] :post [(: % BeforeStart)]
   :tags {:context "process-test" :role "program"}}
  "Scenario (a) (see the header note): after handing the work that spawns the child to a thread, and before that thread starts the work, cancel the waiting task. After opening the gate,
   put back the real PROCESS-THREADS and run the next child."
  (<- submitted (CreateExternalPromise))
  (<- decided (CreateExternalPromise))
  (val gate (threading.Event))
  (.setattr monkeypatch process-module "PROCESS_THREADS" (GatedStart gate submitted decided budgets.scenario-limit))
  (<- script str (pid-then-sleep-script budgets.child-sleep-seconds))
  (<- task (Spawn (RunProcess :argv #("/bin/sh" "-c" script "sh" pid-file))))
  (<- held Future (Wait submitted.future))
  ;; Future.cancel inside the lock-holding give-up calls deliver on the same thread (with a lock that cannot be re-entered, it hangs here).
  (<- (Cancel task))
  (<- ended bool (ended-by-cancel task))
  (.set gate)
  (<- started bool (Wait decided.future))
  (.undo monkeypatch)
  (<- next (Spawn (RunProcess :argv NEXT-ARGV)))
  (<- after ProcessOutcome (Wait next))
  (BeforeStart :ended-by-cancel ended :held-cancelled (.cancelled held) :started started
               :pid-written (os.path.exists pid-file) :next-outcome after))


(defk cancelled-while-the-child-runs [fifo grouped budgets]
  {:pre [(: fifo str) (: grouped bool) (: budgets CancelBudgets)] :post [(: % WhileRunning)]
   :tags {:context "process-test" :role "program"}}
  "Scenario (b) (see the header note): cancel the waiting task after the child wrote its pid (while it runs), run the next child, and see whether the child
   is gone within the limit and the grace. grouped = whether to run with a process-group (the run-watched path)."
  (<- seen-pid (CreateExternalPromise))
  (os.mkfifo fifo)
  (.start (threading.Thread :target report-pid :args #(fifo seen-pid) :name "doeff-pid-reader" :daemon True))
  (<- script str (pid-then-sleep-script budgets.child-sleep-seconds))
  (<- task (Spawn (RunProcess :argv #("/bin/sh" "-c" script "sh" fifo) :timeout budgets.child-limit :process-group grouped)))
  (<- pid int (Wait seen-pid.future))
  (val cancelled-at (time.monotonic))
  (<- (Cancel task))
  (<- ended bool (ended-by-cancel task))
  (<- next (Spawn (RunProcess :argv NEXT-ARGV)))
  (<- after ProcessOutcome (Wait next))
  (val moved-on (- (time.monotonic) cancelled-at))
  (<- left bool (alive-at-deadline pid (+ cancelled-at budgets.child-limit budgets.gone-grace)))
  (WhileRunning :pid pid :ended-by-cancel ended :moved-on-seconds moved-on :next-outcome after :alive-at-deadline left))


(defk cancelled-without-a-time-limit [fifo grouped ignores-term budgets]
  {:pre [(: fifo str) (: grouped bool) (: ignores-term bool) (: budgets CancelBudgets)] :post [(: % Unbounded)]
   :tags {:context "process-test" :role "program"}}
  "Scenarios (c)(d) (see the header note): cancel the waiting task after a child with no time limit wrote its pid (while it runs), run the next child, and see whether the child (and
   grandchild) are gone within the grace. grouped = whether to run with a process-group (the run-watched path); ignores-term = whether the child and grandchild
   ignore SIGTERM. The pids remaining after the grace are named in the answer and stopped with SIGKILL as test cleanup (so a red run does not leave a long-running sleep)."
  (<- seen-pids (CreateExternalPromise))
  (os.mkfifo fifo)
  (.start (threading.Thread :target report-pids :args #(fifo seen-pids) :name "doeff-pid-reader" :daemon True))
  (<- script str (unbounded-script budgets.unbounded-sleep-seconds grouped ignores-term))
  (<- task (Spawn (RunProcess :argv #("/bin/sh" "-c" script "sh" fifo) :process-group grouped :stop-grace budgets.cancel-grace)))
  (<- pids tuple (Wait seen-pids.future))
  (val cancelled-at (time.monotonic))
  (<- (Cancel task))
  (<- ended bool (ended-by-cancel task))
  (<- next (Spawn (RunProcess :argv NEXT-ARGV)))
  (<- after ProcessOutcome (Wait next))
  (val moved-on (- (time.monotonic) cancelled-at))
  (<- left tuple (survivors pids (+ cancelled-at budgets.cancel-grace budgets.gone-grace)))
  (for [pid left]
    (with [(contextlib.suppress ProcessLookupError PermissionError)]
      (os.kill pid signal.SIGKILL)))
  (Unbounded :pids pids :ended-by-cancel ended :moved-on-seconds moved-on :next-outcome after :survivors left))


(defk meter-by [place deadline]
  {:pre [(: place str) (: deadline float)] :post [(: % MeterSnapshot)]
   :tags {:context "process-test" :role "program"}}
  "To read the two counters (number of children stopped by cancel) of the meter place every POLL seconds until both are at least 1, up to deadline, and answer the last
   snapshot read (the counting is done by the stopping thread, so it shows up a little after the child is gone)."
  (<- snapshot MeterSnapshot (with_handlers [(state) (process-meter-handler place (MeterSettings))] (ReadMeter)))
  (val counters snapshot.counters)
  (if (and (< (min (.get counters CANCEL-TERMINATED-METRIC 0.0) (.get counters CANCEL-KILLED-METRIC 0.0)) 1.0)
           (< (time.monotonic) deadline))
      (do (time.sleep POLL)
          (<- later MeterSnapshot (meter-by place deadline))
          later)
      snapshot))


(defk counted-cancels [term-fifo kill-fifo grouped place budgets]
  {:pre [(: term-fifo str) (: kill-fifo str) (: grouped bool) (: place str) (: budgets CancelBudgets)] :post [(: % CountedStops)]
   :tags {:context "process-test" :role "program"}}
  "Scenario (e) (see the header note): cancel one child that stops on SIGTERM and one that ignores SIGTERM (the (c)(d) scenario), and read the two counters of the meter place
   place."
  (<- by-term Unbounded (cancelled-without-a-time-limit term-fifo grouped False budgets))
  (<- by-kill Unbounded (cancelled-without-a-time-limit kill-fifo grouped True budgets))
  (<- snapshot MeterSnapshot (meter-by place (+ (time.monotonic) budgets.gone-grace)))
  (CountedStops :pids #((get by-term.pids 0) (get by-kill.pids 0))
                :terminated (.get snapshot.counters CANCEL-TERMINATED-METRIC 0.0)
                :killed (.get snapshot.counters CANCEL-KILLED-METRIC 0.0)
                :survivors (+ by-term.survivors by-kill.survivors)))


(defk settled-within [scenario what scenario-limit [handler offloaded-subprocess-handler]]
  {:pre [(: scenario Program) (: what str) (: scenario-limit float) (: handler Callable)] :post [(: % "the scenario's answer (the type depends on the scenario)")]
   :tags {:context "process-test" :role "program"}}
  "To run the scenario once, in a new VM on a daemon thread separate from the test thread, under handler (default offloaded-subprocess-handler) and scheduled,
   waiting for the answer up to scenario-limit seconds. Past it, fail naming what (the hung thread is left as a daemon -- see the header note)."
  (val running (.submit (ThreadPerCall) run-detached (scheduled (with_handlers [handler] scenario))))
  (try
    (.result running :timeout scenario-limit)
    (except [TimeoutError]
      (raise (AssertionError (.format "{} did not finish in {} seconds (the scheduler thread hung)" what scenario-limit))))))


(deftest test-a-run-cancelled-before-its-call-starts-moves-on-and-starts-no-child [monkeypatch tmp-path deadline-scale-factor]
  ;; (a) (header note): with a lock that cannot be re-entered, the scheduler thread hangs inside the cancel and the test goes red at budgets.scenario-limit.
  (<- budgets CancelBudgets (cancel-budgets deadline-scale-factor))
  (val pid-file (str (/ tmp-path "pid")))
  (<- seen BeforeStart (settled-within (cancelled-before-the-call-starts monkeypatch pid-file budgets)
                                       "cancel before the work starts"
                                       budgets.scenario-limit))
  (assert seen.ended-by-cancel seen)
  (assert seen.held-cancelled seen)
  ;; The cancelled work does not start even after the gate opens, and the child is never spawned.
  (assert (not seen.started) seen)
  (assert (not seen.pid-written) seen)
  (assert (= seen.next-outcome NEXT-OUTCOME) seen))


(deftest test-a-run-cancelled-while-its-child-runs-moves-on-and-leaves-no-child [#^ bool grouped tmp-path deadline-scale-factor]
  {:params {"grouped" [False True]}}
  ;; (b) (header note): the cancel moves on to the next task without waiting for the child to end, and the child is gone within the limit and the grace.
  (<- budgets CancelBudgets (cancel-budgets deadline-scale-factor))
  (val fifo (str (/ tmp-path "pid.fifo")))
  (<- seen WhileRunning (settled-within (cancelled-while-the-child-runs fifo grouped budgets)
                                        "cancel while the child runs"
                                        budgets.scenario-limit))
  (assert seen.ended-by-cancel seen)
  (assert (= seen.next-outcome NEXT-OUTCOME) seen)
  (assert (< seen.moved-on-seconds budgets.child-limit)
          (.format "{:.2f} seconds from the cancel to the next child's answer (waited for the child's limit of {} seconds)" seen.moved-on-seconds budgets.child-limit))
  (assert (not seen.alive-at-deadline)
          (.format "child {} remains after the limit of {} seconds and the grace of {} seconds" seen.pid budgets.child-limit budgets.gone-grace)))


(deftest test-a-cancelled-child-without-a-time-limit-is-stopped-within-the-grace [#^ bool grouped tmp-path deadline-scale-factor]
  {:params {"grouped" [False True]}}
  ;; (c) (header note): if the cancel handling does not stop the child, the child with no limit (and the grandchild) remains for unbounded-sleep-seconds and the test goes red.
  (<- budgets CancelBudgets (cancel-budgets deadline-scale-factor))
  (val fifo (str (/ tmp-path "pid.fifo")))
  (<- seen Unbounded (settled-within (cancelled-without-a-time-limit fifo grouped False budgets)
                                     "cancel of a child with no limit"
                                     budgets.scenario-limit))
  (assert seen.ended-by-cancel seen)
  (assert (= seen.next-outcome NEXT-OUTCOME) seen)
  (assert (< seen.moved-on-seconds budgets.cancel-grace)
          (.format "{:.2f} seconds from the cancel to the next child's answer (waited for the child to stop)" seen.moved-on-seconds))
  (assert (= seen.survivors #())
          (.format "of child and grandchild {}, {} remain after the cancel plus the grace of {} seconds and {} seconds" seen.pids seen.survivors budgets.cancel-grace budgets.gone-grace)))


(deftest test-a-cancelled-child-that-ignores-term-is-killed-after-the-grace [#^ bool grouped tmp-path deadline-scale-factor]
  {:params {"grouped" [False True]}}
  ;; (d) (header note): a child (and grandchild) that ignores SIGTERM remains and the test goes red unless SIGKILL is sent after the grace.
  (<- budgets CancelBudgets (cancel-budgets deadline-scale-factor))
  (val fifo (str (/ tmp-path "pid.fifo")))
  (<- seen Unbounded (settled-within (cancelled-without-a-time-limit fifo grouped True budgets)
                                     "cancel of a child that ignores SIGTERM"
                                     budgets.scenario-limit))
  (assert seen.ended-by-cancel seen)
  (assert (= seen.next-outcome NEXT-OUTCOME) seen)
  (assert (< seen.moved-on-seconds budgets.cancel-grace)
          (.format "{:.2f} seconds from the cancel to the next child's answer (waited for the child to stop)" seen.moved-on-seconds))
  (assert (= seen.survivors #())
          (.format "of child and grandchild {}, {} remain after the cancel plus the grace of {} seconds and {} seconds" seen.pids seen.survivors budgets.cancel-grace budgets.gone-grace)))


(deftest test-children-stopped-by-cancel-are-counted-by-how-they-stopped [#^ bool grouped tmp-path caplog deadline-scale-factor]
  {:params {"grouped" [False True]}}
  ;; (e) (header note): if stopped children are not counted, the counters stay at 0 (or absent) and the test goes red. The place name is separate per test (one per process).
  ;; The two stopped children each also appear as one line in the log, naming the head of argv (/bin/sh) and this test's child leader pids.
  (<- budgets CancelBudgets (cancel-budgets deadline-scale-factor))
  (val place (.format "test-offloaded-process-cancel:{}" tmp-path))
  (<- seen CountedStops (settled-within (counted-cancels (str (/ tmp-path "term.fifo")) (str (/ tmp-path "kill.fifo")) grouped place budgets)
                                        "counting of stopped children"
                                        budgets.scenario-limit
                                        (metered-offloaded-subprocess-handler (process-meter-handler place (MeterSettings)))))
  (assert (= seen.survivors #()) seen)
  (assert (= seen.terminated 1.0) (.format "the number stopped by SIGTERM is {} (should be 1)" seen.terminated))
  (assert (= seen.killed 1.0) (.format "the number that needed SIGKILL is {} (should be 1)" seen.killed))
  (val pid-markers (tuple (gfor pid seen.pids (.format ", pid {}, " pid))))
  (val lines (lfor record caplog.records
                   :if (and (= record.name process-module.__name__)
                            (any (gfor marker pid-markers (in marker (.getMessage record)))))
                   (.getMessage record)))
  (assert (and (= (len lines) 2) (all (gfor line lines (in "'/bin/sh'" line)))) lines))


;; (f) A machine where the OS refuses to send signals (EPERM -- on node-c on 2026-11-01 AppArmor refused signals between processes inside the container):
;; neither SIGTERM nor SIGKILL reaches the child that the cancel stops. The stop handling returns after the refused SIGKILL without waiting for the child to end (if it waited, the stopping
;; thread would not return until the child ended), does not count it as stopped, and names the failure to stop in one warning line. The child keeps running.
;; Counterexamples = the form that waits for the child after the refused SIGKILL (before the fix) goes red at budgets.scenario-limit; the form that sends to a non-group child with Popen's terminate
;; goes red with PermissionError.

(defrecord RefusedStop
  "What scenario (f) saw: alive = whether the child was still running after the stop handling; terminated, killed = the meter's counters (number stopped by cancel)."
  (#^ bool alive)
  (#^ float terminated)
  (#^ float killed))


(defk refused-cancel-stop [grouped place budgets]
  {:pre [(: grouped bool) (: place str) (: budgets CancelBudgets)] :post [(: % RefusedStop)]
   :tags {:context "process-test" :role "program"}}
  "Scenario (f): have the cancel handling stop a running child under a stand-in for a machine that refuses all signal sends (os.killpg and os.kill raise EPERM),
   and read the child's liveness and the counters of the meter place. The child is finally cleaned up with a real SIGKILL."
  (val child (subprocess.Popen ["sleep" (str budgets.unbounded-sleep-seconds)] :start-new-session grouped))
  (try
    (val watch (process-module.ChildWatch budgets.cancel-grace (process-meter-handler place (MeterSettings))))
    (with [_ (mock.patch.object os "killpg" :side-effect (PermissionError 1 "Operation not permitted"))
           _ (mock.patch.object os "kill" :side-effect (PermissionError 1 "Operation not permitted"))]
      (<- (process-module.stop-cancelled-child child grouped watch)))
    (val alive (is (.poll child) None))
    (<- snapshot MeterSnapshot (with_handlers [(state) (process-meter-handler place (MeterSettings))] (ReadMeter)))
    (RefusedStop :alive alive
                 :terminated (.get snapshot.counters CANCEL-TERMINATED-METRIC 0.0)
                 :killed (.get snapshot.counters CANCEL-KILLED-METRIC 0.0))
    (finally
      (.kill child)
      (.wait child))))


(deftest test-a-cancelled-child-whose-kill-the-os-refuses-is-not-waited-for-nor-counted [#^ bool grouped tmp-path caplog deadline-scale-factor]
  {:params {"grouped" [False True]}}
  ;; (f) (note above).
  (<- budgets CancelBudgets (cancel-budgets deadline-scale-factor))
  (val place (.format "test-offloaded-process-cancel-refused:{}" tmp-path))
  (<- seen RefusedStop (settled-within (refused-cancel-stop grouped place budgets)
                                       "stop on cancel on a machine that refuses signals"
                                       budgets.scenario-limit))
  (assert seen.alive seen)
  (assert (= #(seen.terminated seen.killed) #(0.0 0.0)) seen)
  (val lines (lfor record caplog.records :if (= record.name process-module.__name__) (.getMessage record)))
  (assert (and (= (len lines) 1) (in "could not stop" (get lines 0)) (in "'sleep'" (get lines 0))) lines))


;; (g) The read ends of the cancelled child's pipes close without the cyclic GC: on the run-watched path (process-group) the cancelled run's frame and error can stay in a
;; reference cycle, so a pipe stream that only its owner's death closes stays open until the next gc.collect (the 12-14 daily run: the 4 fds left by (c)[True] and (e)[True]
;; were closed by a later test's gc.collect, and its descriptor count went red). With the cyclic GC turned off, after the child and grandchild are gone and the readers have read EOF,
;; no fd of this process is still one of the pipes the child wrote its stdout and stderr to. Counterexample = the reader that returns at EOF without closing its stream
;; (before the fix) leaves both fds open and the test goes red at gone-grace. Linux only (the pipe is named by /proc/<pid>/fd).

(defn #^ frozenset pipe-names [#^ str fd-dir #^ tuple fds]
  "The names (pipe:[inode]) of the pipes among fds in fd-dir (/proc/<pid>/fd) - an fd that is not a pipe or is gone is left out."
  (frozenset (gfor fd fds
                   :setv target (try (os.readlink (os.path.join fd-dir fd)) (except [OSError] ""))
                   :if (.startswith target "pipe:")
                   target)))


(defn #^ frozenset held-pipe-names [#^ frozenset names]
  "Which of the pipe names an fd of this process still holds."
  (& names (pipe-names "/proc/self/fd" (tuple (os.listdir "/proc/self/fd")))))


(defk held-until [names deadline]
  {:pre [(: names frozenset) (: deadline float)] :post [(: % frozenset)]
   :tags {:context "process-test" :role "program"}}
  "To ask every POLL seconds until no fd of this process holds the pipes names, and answer those still held past deadline (monotonic seconds)."
  (val held (held-pipe-names names))
  (if (and held (< (time.monotonic) deadline))
      (do (time.sleep POLL)
          (<- later frozenset (held-until names deadline))
          later)
      held))


(defrecord ClosedPipes
  "What scenario (g) saw: output-pipes = the names of the pipes the child's stdout and stderr were (read while it ran); survivors = the child and grandchild pids still alive
   after the grace; held = the output pipes an fd of this process still held after the grace."
  (#^ frozenset output-pipes)
  (#^ (get tuple #(int ...)) survivors)
  (#^ frozenset held))


(defk cancelled-group-pipes [fifo budgets]
  {:pre [(: fifo str) (: budgets CancelBudgets)] :post [(: % ClosedPipes)]
   :tags {:context "process-test" :role "program"}}
  "Scenario (g): cancel a process-group child with no time limit (the (c) child) after reading which pipes its stdout and stderr are, and see whether this process still holds
   them past cancel-grace and gone-grace. Pids remaining after the grace are stopped with SIGKILL as test cleanup."
  (<- seen-pids (CreateExternalPromise))
  (os.mkfifo fifo)
  (.start (threading.Thread :target report-pids :args #(fifo seen-pids) :name "doeff-pid-reader" :daemon True))
  (<- script str (unbounded-script budgets.unbounded-sleep-seconds True False))
  (<- task (Spawn (RunProcess :argv #("/bin/sh" "-c" script "sh" fifo) :process-group True :stop-grace budgets.cancel-grace)))
  (<- pids tuple (Wait seen-pids.future))
  (val output-pipes (pipe-names (.format "/proc/{}/fd" (get pids 0)) #("1" "2")))
  (val cancelled-at (time.monotonic))
  (<- (Cancel task))
  (<- _ bool (ended-by-cancel task))
  (val deadline (+ cancelled-at budgets.cancel-grace budgets.gone-grace))
  (<- left tuple (survivors pids deadline))
  (for [pid left]
    (with [(contextlib.suppress ProcessLookupError PermissionError)]
      (os.kill pid signal.SIGKILL)))
  (<- held frozenset (held-until output-pipes deadline))
  (ClosedPipes :output-pipes output-pipes :survivors left :held held))


(deftest test-a-cancelled-group-run-closes-its-output-pipes-without-the-cyclic-gc [tmp-path deadline-scale-factor]
  {:skip-if (not (os.path.isdir "/proc/self/fd")) :skip-reason "the pipe is named by /proc/<pid>/fd (Linux)"}
  ;; (g) (note above).
  (<- budgets CancelBudgets (cancel-budgets deadline-scale-factor))
  (val fifo (str (/ tmp-path "pid.fifo")))
  (val collecting (gc.isenabled))
  (gc.collect)
  (gc.disable)
  (try
    (<- seen ClosedPipes (settled-within (cancelled-group-pipes fifo budgets)
                                         "cancel of a process-group child"
                                         budgets.scenario-limit))
    (finally
      (when collecting
        (gc.enable))))
  (assert (= (len seen.output-pipes) 2) seen)
  (assert (= seen.survivors #()) seen)
  (assert (= seen.held (frozenset)) (.format "the read ends of the cancelled child's output pipes {} stay open without gc.collect" (sorted seen.held))))


(defn #^ int open-descriptors []
  "The number of open fds of this process."
  (len (os.listdir "/proc/self/fd")))


(deftest test-a-collection-after-a-cancelled-group-run-closes-no-descriptor [tmp-path deadline-scale-factor]
  {:skip-if (not (os.path.isdir "/proc/self/fd")) :skip-reason "the pipe is named by /proc/<pid>/fd (Linux)"}
  ;; The 12-13 daily run's (29, 25) of test_process_exit_wait.hy::test_a_cancelled_wait_leaves_no_descriptor_and_no_warning in one test: that count's window
  ;; ends with a gc.collect, and before the fix the collection closed the stdout and stderr read ends of the process-group children that (c)[True] and (e)[True]
  ;; had cancelled earlier in the session (2 fds per cancel; measured on 60545b1a6 by naming each closed fd's pipe and the Popen that made it). With the cyclic GC
  ;; off until the count, once scenario (g)'s child is cancelled and gone, a gc.collect must not change the number of open fds. Counterexample = the reader that
  ;; returns at EOF without closing its stream (before the fix): (n, n - 2).
  (<- budgets CancelBudgets (cancel-budgets deadline-scale-factor))
  (val fifo (str (/ tmp-path "pid.fifo")))
  (val collecting (gc.isenabled))
  (gc.collect)
  (gc.disable)
  (try
    (<- seen ClosedPipes (settled-within (cancelled-group-pipes fifo budgets)
                                         "cancel of a process-group child"
                                         budgets.scenario-limit))
    (val before (open-descriptors))
    (gc.collect)
    (val after (open-descriptors))
    (finally
      (when collecting
        (gc.enable))))
  (assert (= seen.survivors #()) seen)
  (assert (= after before) #(before after)))


;; (h) A call that is stuck before its child starts: the RunProcess timeout counts from the call, so the timeout answer comes at the limit although no child exists to be timed.
;; Two places it can be stuck: the work thread does not begin (GatedStart holds the gate), and Popen does not return (HeldPopen). In the second the child appears later, when nobody waits for
;; it any more: the work thread stops and reaps it. Meanwhile the next child runs as usual. Counterexample = a limit that only the wait after Popen reads (before the fix): no answer until
;; the gate opens, red at budgets.scenario-limit.

(defclass HeldPopen [subprocess.Popen]
  "A Popen whose start of a sleep does not return until gate opens or hold seconds pass (the stand-in for a machine that cannot start a child). child = the sleep it started, first-wait = the
   seconds the first wait for that child was given. All four are set per test; other commands pass straight through. A test shell - a resource, so not a value type."
  (setv gate None
        hold 0.0
        child None
        first-wait None)

  (deff __init__ [self argv #** kwargs]  ; cannot be a defk: initializing a Popen (the subprocess contract - outside the VM)
    {:pre [(: self HeldPopen) (: argv list) (: kwargs dict)] :post [(: % None)]}
    "To hold back the start of a sleep, then start the real child."
    (setv self.held (= (get argv 0) "sleep"))
    (when self.held
      (.wait HeldPopen.gate HeldPopen.hold))
    (.__init__ (super) argv #** kwargs)
    (when self.held
      (setv HeldPopen.child self)))

  (deff note-wait [self timeout]  ; cannot be a defk: part of a Popen (outside the VM)
    {:pre [(: self HeldPopen) (: timeout (| int float None))] :post [(: % None)]}
    "To note the limit of the first wait for the held child."
    (when (and self.held (is HeldPopen.first-wait None))
      (setv HeldPopen.first-wait timeout)))

  (deff communicate [self [input None] [timeout None]]  ; cannot be a defk: the wait of a Popen (the subprocess contract - outside the VM)
    {:pre [(: self HeldPopen) (: input (| str None)) (: timeout (| int float None))] :post [(: % tuple)]}
    "To note the limit, then wait for real (run-communicated)."
    (.note-wait self timeout)
    (.communicate (super) :input input :timeout timeout))

  (deff wait [self [timeout None]]  ; cannot be a defk: the wait of a Popen (the subprocess contract - outside the VM)
    {:pre [(: self HeldPopen) (: timeout (| int float None))] :post [(: % int)]}
    "To note the limit, then wait for real (run-watched)."
    (.note-wait self timeout)
    (.wait (super) :timeout timeout)))


(defrecord StuckStart
  "What the scenarios of (h) saw: outcome = the answer of the stuck call; seconds = from the call to its answer; next-outcome = the answer of the next child, run while the first call
   was still stuck; begun-later = whether anything of the stuck call was still there after the gate opened (its work began, or its child was not reaped within the graces)."
  (#^ ProcessOutcome outcome)
  (#^ float seconds)
  (#^ ProcessOutcome next-outcome)
  (#^ bool begun-later))


(defk timed-run [argv grouped budgets]
  {:pre [(: argv tuple) (: grouped bool) (: budgets CancelBudgets)] :post [(: % tuple)] :tags {:context "process-test" :role "program"}}
  "To run argv once with the child limit and answer #(outcome seconds)."
  (val called-at (time.monotonic))
  (<- outcome ProcessOutcome (RunProcess :argv argv :timeout budgets.child-limit :process-group grouped :stop-grace budgets.cancel-grace))
  #(outcome (- (time.monotonic) called-at)))


(defk timed-out-before-the-thread-begins [monkeypatch pid-file budgets]
  {:pre [(: monkeypatch pytest.MonkeyPatch) (: pid-file str) (: budgets CancelBudgets)] :post [(: % StuckStart)]
   :tags {:context "process-test" :role "program"}}
  "Scenario (h), the work thread does not begin: read the timeout answer with the gate closed, run the next child on the real PROCESS-THREADS, then open the gate."
  (<- submitted (CreateExternalPromise))
  (<- decided (CreateExternalPromise))
  (val gate (threading.Event))
  (.setattr monkeypatch process-module "PROCESS_THREADS" (GatedStart gate submitted decided (* 2 budgets.scenario-limit)))
  (<- script str (pid-then-sleep-script budgets.child-sleep-seconds))
  (<- timed tuple (timed-run #("/bin/sh" "-c" script "sh" pid-file) False budgets))
  (.undo monkeypatch)
  (<- after ProcessOutcome (RunProcess :argv NEXT-ARGV))
  (.set gate)
  (<- started bool (Wait decided.future))
  (StuckStart :outcome (get timed 0) :seconds (get timed 1) :next-outcome after :begun-later (or started (os.path.exists pid-file))))


(defk reaped-by [deadline]
  {:pre [(: deadline float)] :post [(: % bool)] :tags {:context "process-test" :role "program"}}
  "To ask every POLL seconds until the held child was started and reaped (its returncode set by the thread that stops it), and answer whether it was by deadline (monotonic seconds)."
  (val reaped (and (is-not HeldPopen.child None) (is-not HeldPopen.child.returncode None)))
  (if (or reaped (>= (time.monotonic) deadline))
      reaped
      (do (time.sleep POLL)
          (<- later bool (reaped-by deadline))
          later)))


(defk timed-out-before-popen-returns [grouped budgets]
  {:pre [(: grouped bool) (: budgets CancelBudgets)] :post [(: % StuckStart)] :tags {:context "process-test" :role "program"}}
  "Scenario (h), Popen does not return: read the timeout answer while Popen is held, run the next child, then let Popen return and see whether its child is stopped and reaped."
  (<- timed tuple (timed-run #("sleep" (str budgets.unbounded-sleep-seconds)) grouped budgets))
  (<- after ProcessOutcome (RunProcess :argv NEXT-ARGV))
  (assert (is HeldPopen.child None) "Popen returned before the gate opened")
  (.set HeldPopen.gate)
  (<- reaped bool (reaped-by (+ (time.monotonic) budgets.cancel-grace budgets.gone-grace)))
  (StuckStart :outcome (get timed 0) :seconds (get timed 1) :next-outcome after :begun-later (not reaped)))


(deff hold-popen [monkeypatch hold]  ; cannot be a defk: swaps the subprocess module's Popen for the test (outside the VM)
  {:pre [(: monkeypatch pytest.MonkeyPatch) (: hold float)] :post [(: % None)]}
  "To put HeldPopen in place of Popen with a closed gate, holding each start of a sleep at most hold seconds."
  (for [#(name value) #(#("gate" (threading.Event)) #("hold" hold) #("child" None) #("first_wait" None))]
    (.setattr monkeypatch HeldPopen name value))
  (.setattr monkeypatch subprocess "Popen" HeldPopen))


(defk assert-timed-out-at-the-limit [seen budgets]
  {:pre [(: seen StuckStart) (: budgets CancelBudgets)] :post [(: % None)] :tags {:context "process-test" :role "judgment"}}
  "The checks both places of (h) share."
  (<- expected ProcessOutcome (timed-out-outcome "" ""))
  (assert (= seen.outcome expected) seen)
  (assert (<= budgets.child-limit seen.seconds (+ budgets.child-limit budgets.gone-grace)) seen)
  (assert (= seen.next-outcome NEXT-OUTCOME) seen)
  (assert (not seen.begun-later) seen)
  None)


(deftest test-a-run-whose-thread-does-not-begin-times-out-at-its-limit [monkeypatch tmp-path deadline-scale-factor]
  ;; (h) (note above).
  (<- budgets CancelBudgets (cancel-budgets deadline-scale-factor))
  (<- seen StuckStart (settled-within (timed-out-before-the-thread-begins monkeypatch (str (/ tmp-path "pid")) budgets)
                                      "timeout of a call whose thread does not begin"
                                      budgets.scenario-limit))
  (<- (assert-timed-out-at-the-limit seen budgets)))


(deftest test-a-run-whose-popen-does-not-return-times-out-and-its-late-child-is-reaped [#^ bool grouped monkeypatch deadline-scale-factor]
  {:params {"grouped" [False True]}}
  ;; (h) (note above).
  (<- budgets CancelBudgets (cancel-budgets deadline-scale-factor))
  (hold-popen monkeypatch (* 2 budgets.scenario-limit))
  (try
    (<- seen StuckStart (settled-within (timed-out-before-popen-returns grouped budgets)
                                        "timeout of a call whose Popen does not return"
                                        budgets.scenario-limit))
    (finally
      (.set HeldPopen.gate)))
  (<- (assert-timed-out-at-the-limit seen budgets)))


(deftest test-the-seconds-a-start-took-are-taken-from-the-wait-for-the-child [#^ bool grouped monkeypatch deadline-scale-factor]
  {:params {"grouped" [False True]}}
  ;; A start that takes half the limit and then returns: the child is waited for only the rest, so the call as a whole keeps to the limit.
  (<- budgets CancelBudgets (cancel-budgets deadline-scale-factor))
  (val held (/ budgets.child-limit 2))
  (hold-popen monkeypatch held)
  (<- timed tuple (settled-within (timed-run #("sleep" (str budgets.unbounded-sleep-seconds)) grouped budgets) "timeout of a slow start" budgets.scenario-limit))
  (assert (. (get timed 0) timed-out) timed)
  (assert (<= HeldPopen.first-wait (- budgets.child-limit held)) #(HeldPopen.first-wait held))
  (assert (is-not HeldPopen.child.returncode None) "the child was not reaped"))


(deftest test-oracle-invariants-at-max-scale
  ;; Checks scale=1.0..8.0 (up to DEADLINE-SCALE-CAP): baseline parity at 1.0, bounded limits at 8.0, and strict sleep-oracle preservation across the range.
  (<- unit CancelBudgets (cancel-budgets 1.0))
  (assert (= unit.child-limit BASE-CHILD-LIMIT) unit)
  (assert (= unit.cancel-grace BASE-CANCEL-GRACE) unit)
  (assert (= unit.gone-grace BASE-GONE-GRACE) unit)
  (assert (= unit.scenario-limit BASE-SCENARIO-LIMIT) unit)
  (assert (= unit.child-sleep-seconds 7) unit)
  (assert (= unit.unbounded-sleep-seconds 30) unit)

  (<- max-scaled CancelBudgets (cancel-budgets DEADLINE-SCALE-CAP))
  (assert (<= max-scaled.child-limit 4.0) max-scaled)
  (assert (<= max-scaled.cancel-grace 4.0) max-scaled)
  (assert (<= max-scaled.gone-grace 8.0) max-scaled)
  (assert (<= max-scaled.scenario-limit 40.0) max-scaled)
  (assert (< max-scaled.scenario-limit (* PER-TEST-BASE-DEADLINE DEADLINE-SCALE-CAP)) max-scaled)

  (for [scale #(1.0 1.5 2.0 4.0 4.7 6.5 DEADLINE-SCALE-CAP)]
    (<- budgets CancelBudgets (cancel-budgets scale))
    (assert (= budgets.child-limit (* BASE-CHILD-LIMIT scale)) budgets)
    (assert (= budgets.cancel-grace (* BASE-CANCEL-GRACE scale)) budgets)
    (assert (= budgets.gone-grace (* BASE-GONE-GRACE scale)) budgets)
    (assert (= budgets.scenario-limit (* BASE-SCENARIO-LIMIT scale)) budgets)
    (assert (> budgets.child-sleep-seconds (+ budgets.child-limit budgets.gone-grace)) budgets)
    (assert (> budgets.unbounded-sleep-seconds (+ budgets.cancel-grace budgets.gone-grace)) budgets)
    (assert (> budgets.scenario-limit (* 2.0 (+ budgets.cancel-grace budgets.gone-grace))) budgets)
    (assert (< budgets.scenario-limit (* PER-TEST-BASE-DEADLINE scale)) budgets)
    (<- pid-script str (pid-then-sleep-script budgets.child-sleep-seconds))
    (assert (in (.format "exec sleep {}" budgets.child-sleep-seconds) pid-script) pid-script)
    (when (> scale 1.0)
      (assert (not-in "exec sleep 5" pid-script) pid-script))
    (<- lone-script str (unbounded-script budgets.unbounded-sleep-seconds False False))
    (<- group-script str (unbounded-script budgets.unbounded-sleep-seconds True True))
    (assert (in (.format "exec sleep {}" budgets.unbounded-sleep-seconds) lone-script) lone-script)
    (assert (in (.format "sleep {} &" budgets.unbounded-sleep-seconds) group-script) group-script)))


(deftest test-cancel-budgets-reject-invalid-scales
  ;; Invalid scales (< 1.0, non-finite, or bool) must fail with ValueError instead of silently falling back to 1.0.
  (for [bad #(0.99 0.5 0.0 -1.0 (float "nan") (float "inf") (float "-inf") True False)]
    (setv rejected False)
    (try
      (<- _ (cancel-budgets bad))
      (except [ValueError]
        (setv rejected True)))
    (assert rejected (.format "expected ValueError for invalid scale {!r}" bad))))


(defk probe-value []
  {:pre [] :post [(: % str)] :tags {:context "process-test" :role "program"}}
  "Trivial program for verifying settled-within passes scaled scenario-limit."
  "ok")


(defhandler recording-handler [observed]
  "Test-only handler recording RunProcess parameters and returning immediate stub answers."
  (RunProcess [argv stdin timeout cwd env env-mode output-path env-drop process-group stop-grace stream-output]
    (setv (get observed "runs") (+ (get observed "runs") #({"argv" argv "timeout" timeout "stop-grace" stop-grace})))
    (resume NEXT-OUTCOME))
  (ProcessAlive [pid]
    (resume False))
  (ReadMeter []
    (resume (MeterSnapshot :counters {CANCEL-TERMINATED-METRIC 1.0 CANCEL-KILLED-METRIC 1.0} :gauges {} :durations {}))))


(defhandler run-recorder [observed]
  "Test-only passthrough handler recording RunProcess parameters while forwarding non-NEXT-ARGV runs."
  (RunProcess [argv stdin timeout cwd env env-mode output-path env-drop process-group stop-grace stream-output]
    (setv (get observed "runs") (+ (get observed "runs") #({"argv" argv "timeout" timeout "stop-grace" stop-grace})))
    (if (= argv NEXT-ARGV)
        (resume NEXT-OUTCOME)
        (do
          (<- outcome ProcessOutcome (RunProcess :argv argv :stdin stdin :timeout timeout :cwd cwd :env env :env-mode env-mode
                                                 :output-path output-path :env-drop env-drop :process-group process-group
                                                 :stop-grace stop-grace :stream-output stream-output))
          (resume outcome)))))


(deftest test-scaled-budgets-flow-to-all-cancel-paths [monkeypatch tmp-path]
  ;; At scale > 1.0 (8.0), no scenario or helper silently falls back to unscaled constants.
  (<- budgets CancelBudgets (cancel-budgets DEADLINE-SCALE-CAP))
  (val observed {"waited-timeout" None
                 "future-timeout" None
                 "gated-limit" None
                 "runs" #()
                 "deadlines" #()
                 "popen-argv" None
                 "watch-grace" None})

  ;; 1. GatedStart uses the passed scenario-limit (40.0) in gate.wait, not fixed 5.0.
  (val fake-gate (threading.Event))
  (.setattr monkeypatch fake-gate "wait" (fn [[timeout None]] (setv (get observed "waited-timeout") timeout) True))
  (<- submitted (CreateExternalPromise))
  (<- decided (CreateExternalPromise))
  (val gated (GatedStart fake-gate submitted decided budgets.scenario-limit))
  (val cancelled-future (Future))
  (.cancel cancelled-future)
  (.start-after-gate gated cancelled-future (fn [] None) #())
  (assert (= (get observed "waited-timeout") 40.0) observed)
  (.undo monkeypatch)

  ;; 2. settled-within passes budgets.scenario-limit (40.0) as Future.result timeout.
  (val fake-future (types.SimpleNamespace :result (fn [[timeout None]] (setv (get observed "future-timeout") timeout) "ok")))
  (.setattr monkeypatch ThreadPerCall "submit" (fn [self call #* args] fake-future))
  (<- settled-answer (settled-within (probe-value) "scaled probe" budgets.scenario-limit))
  (assert (= settled-answer "ok") settled-answer)
  (assert (= (get observed "future-timeout") 40.0) observed)
  (.undo monkeypatch)

  ;; 3. Record RunProcess effects and scaled deadlines across scenarios (a)-(f).
  (val module-obj (get sys.modules __name__))
  (val spy-handler (recording-handler observed))

  (val orig-gated-init GatedStart.__init__)
  (.setattr monkeypatch GatedStart "__init__"
            (fn [self gate sub dec limit]
              (setv (get observed "gated-limit") limit)
              (orig-gated-init self gate sub dec limit)))
  (.setattr monkeypatch os "mkfifo" (fn [path] None))
  (.setattr monkeypatch module-obj "report_pid" (fn [fifo promise] (.complete promise 12345)))
  (.setattr monkeypatch module-obj "report_pids" (fn [fifo promise] (.complete promise #(12345 12346))))

  (val orig-alive alive-at-deadline)
  (.setattr monkeypatch module-obj "alive_at_deadline"
            (fn [pid deadline]
              (setv (get observed "deadlines") (+ (get observed "deadlines") #(#("alive" (- deadline (time.monotonic))))))
              (orig-alive pid deadline)))

  (val orig-survivors survivors)
  (.setattr monkeypatch module-obj "survivors"
            (fn [pids deadline]
              (setv (get observed "deadlines") (+ (get observed "deadlines") #(#("survivors" (- deadline (time.monotonic))))))
              (orig-survivors pids deadline)))

  (val orig-meter-by meter-by)
  (.setattr monkeypatch module-obj "meter_by"
            (fn [place deadline]
              (setv (get observed "deadlines") (+ (get observed "deadlines") #(#("meter" (- deadline (time.monotonic))))))
              (orig-meter-by place deadline)))

  ;; Scenario (a): runs under real offloaded-subprocess-handler so GatedStart receives budgets.scenario-limit (40.0);
  ;; the cancelled RunProcess never starts because Cancel happens before the gate opens.
  (<- _ (with_handlers [offloaded-subprocess-handler (run-recorder observed)]
          (cancelled-before-the-call-starts monkeypatch (str (/ tmp-path "pid")) budgets)))
  (assert (= (get observed "gated-limit") 40.0) observed)
  (assert (in "exec sleep 17" (get (get (get (get observed "runs") 0) "argv") 2)) observed)

  ;; Re-apply patches cleared by cancelled-before-the-call-starts's (.undo monkeypatch)
  (.setattr monkeypatch os "mkfifo" (fn [path] None))
  (.setattr monkeypatch module-obj "report_pid" (fn [fifo promise] (.complete promise 12345)))
  (.setattr monkeypatch module-obj "report_pids" (fn [fifo promise] (.complete promise #(12345 12346))))
  (.setattr monkeypatch module-obj "process_meter_handler" (fn [place settings] spy-handler))
  (.setattr monkeypatch module-obj "alive_at_deadline"
            (fn [pid deadline]
              (setv (get observed "deadlines") (+ (get observed "deadlines") #(#("alive" (- deadline (time.monotonic))))))
              (orig-alive pid deadline)))
  (.setattr monkeypatch module-obj "survivors"
            (fn [pids deadline]
              (setv (get observed "deadlines") (+ (get observed "deadlines") #(#("survivors" (- deadline (time.monotonic))))))
              (orig-survivors pids deadline)))
  (.setattr monkeypatch module-obj "meter_by"
            (fn [place deadline]
              (setv (get observed "deadlines") (+ (get observed "deadlines") #(#("meter" (- deadline (time.monotonic))))))
              (orig-meter-by place deadline)))

  ;; Scenario (b)
  (setv (get observed "runs") #()
        (get observed "deadlines") #())
  (<- _ (with_handlers [spy-handler]
          (cancelled-while-the-child-runs (str (/ tmp-path "b.fifo")) True budgets)))
  (assert (= (get (get (get observed "runs") 0) "timeout") 4.0) observed)
  (assert (in "exec sleep 17" (get (get (get (get observed "runs") 0) "argv") 2)) observed)
  (assert (and (= (get (get (get observed "deadlines") 0) 0) "alive")
               (> (get (get (get observed "deadlines") 0) 1) 11.0))
          observed)

  ;; Scenarios (c) and (d)
  (setv (get observed "runs") #()
        (get observed "deadlines") #())
  (<- _ (with_handlers [spy-handler]
          (cancelled-without-a-time-limit (str (/ tmp-path "c.fifo")) True False budgets)))
  (assert (= (get (get (get observed "runs") 0) "stop-grace") 4.0) observed)
  (assert (in "sleep 30" (get (get (get (get observed "runs") 0) "argv") 2)) observed)
  (assert (and (= (get (get (get observed "deadlines") 0) 0) "survivors")
               (> (get (get (get observed "deadlines") 0) 1) 11.0))
          observed)

  ;; Scenario (e)
  (setv (get observed "runs") #()
        (get observed "deadlines") #())
  (<- _ (with_handlers [spy-handler]
          (counted-cancels (str (/ tmp-path "et.fifo")) (str (/ tmp-path "ek.fifo")) True "scaled-place" budgets)))
  (assert (= (get (get (get observed "runs") 0) "stop-grace") 4.0) observed)
  (assert (= (get (get (get observed "runs") 2) "stop-grace") 4.0) observed)
  (val meter-deadlines (tuple (gfor item (get observed "deadlines") :if (= (get item 0) "meter") (get item 1))))
  (assert (and (= (len meter-deadlines) 1) (> (get meter-deadlines 0) 7.0)) observed)

  ;; Scenario (f) refused-cancel-stop (assert ChildWatch receives scaled cancel-grace=4.0 without sleeping 4.0s in stop-for-cancel)
  (.setattr monkeypatch process-module "stop_cancelled_child"
            (fn [child grouped watch]
              (setv (get observed "popen-argv") child.args
                    (get observed "watch-grace") watch.stop-grace)
              (probe-value)))
  (<- _ (refused-cancel-stop True "scaled-refused-place" budgets))
  (assert (= (get observed "popen-argv") ["sleep" "30"]) observed)
  (assert (= (get observed "watch-grace") 4.0) observed))
