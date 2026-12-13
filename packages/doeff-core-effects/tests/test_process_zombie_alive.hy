;;; Counter-examples for reading a process (os-process-alive) and a process group (stop-for-cancel, group-gone-by) as alive in os_process.hy, when what is left
;;; has already ended and only waits to be reaped (state Z, or X while being reaped - ENDED-STATES of process_stat.hy). Signal 0 (os.kill / os.killpg) succeeds for such
;;; a process, so before the fix a finished grandchild waiting for a subreaper read as alive: the daily packages run saw survivors and SIGKILL counted for
;;; children that SIGTERM had already ended.
;;;
;;;   (1) An unreaped child that has ended (Z) is not alive.
;;;   (2) A running child is alive; a pid that only refuses the signal (another user) on a machine without a state reader stays alive.
;;;   (3) A group whose only members left are zombies: stop-for-cancel of a finished head answers NOT-RUNNING; with a running head, SIGTERM ends it and
;;;       group-gone-by answers True at the deadline, so stop-for-cancel answers TERMINATED without SIGKILL.
;;;   (4) The GROUP-POLL loop of group-gone-by does not walk the members (group-has-live-member) while signal 0 answers whether the group is empty.
;;; Zombies are made as children of the test process (setpgid into the head's group with Popen process_group), so nothing else reaps them before the test does.
(require doeff-hy.macros [defk deftest <- val])
(import os)
(import platform)
(import signal)
(import subprocess)
(import sys)
(import threading)
(import time)
(import unittest [mock])
(import pytest)
(import doeff [run])
(import doeff_core_effects._os_process :as os-process-module)
(import doeff_core_effects._os_process [os-process-alive stop-for-cancel group-gone-by CancelStop])

(defk wait-zombie [child]
  {:pre [(: child subprocess.Popen)] :post [(: % None)] :tags {:context "process" :role "foundation"}}
  "To wait until the child has ended without reaping it (waitid with WNOWAIT - the child stays a zombie for the test to read)."
  (os.waitid os.P-PID child.pid (| os.WEXITED os.WNOWAIT))
  None)


(defk zombie-in-group [pgid]
  {:pre [(: pgid int)] :post [(: % subprocess.Popen)] :tags {:context "process" :role "foundation"}}
  "To leave one zombie in process group pgid: a child of the test process that joins the group, ends at once, and is not reaped."
  (val member (subprocess.Popen ["true"] :process-group pgid))
  (<- (wait-zombie member))
  member)


(deftest test-an-unreaped-child-that-ended-is-not-alive
  (when (!= sys.platform "linux") (pytest.skip "the zombie state and process group members are read from /proc on Linux"))
  ;; (1) Failure case: signal 0 succeeds for a zombie, so before the fix os-process-alive answered True for a child that had ended.
  (val child (subprocess.Popen ["true"]))
  (try
    (run (wait-zombie child))
    ;; Signal 0 still succeeds for the zombie (it would raise ProcessLookupError if the pid were gone).
    (os.kill child.pid 0)
    (assert (is (run (os-process-alive child.pid)) False))
    (finally (.wait child))))


(deftest test-a-running-child-is-alive
  ;; (2) A process that has not ended stays alive (the state read does not turn a running one into ended).
  (val child (subprocess.Popen ["sleep" "30"]))
  (try
    (assert (is (run (os-process-alive child.pid)) True))
    (assert (is (run (os-process-alive (os.getpid))) True))
    (finally (.kill child) (.wait child))))


(deftest test-a-refused-pid-without-a-state-reader-stays-alive [monkeypatch]
  ;; (2) A pid of another user (signal 0 refused with EPERM) on a machine with no state reader (WarmProcUnavailable): the signal 0 answer is kept.
  (defk refuse [pid sig]
    {:pre [(: pid int) (: sig int)] :post [(: % None)] :tags {:context "process" :role "foundation"}}
    "Refuse every signal as the OS does for another user's process."
    (raise (PermissionError 1 "Operation not permitted")))
  (.setattr monkeypatch os "kill" (fn [pid sig] (run (refuse pid sig))))
  (.setattr monkeypatch platform "system" (fn [] "Plan9"))
  (assert (is (run (os-process-alive 4242)) True)))


(deftest test-a-finished-group-of-zombies-is-not-running
  (when (!= sys.platform "linux") (pytest.skip "the zombie state and process group members are read from /proc on Linux"))
  ;; (3) Failure case: the head was reaped and only a zombie is left in its group. Signal 0 to the group succeeds, so before the fix stop-for-cancel sent SIGTERM,
  ;; waited out the grace and answered KILLED.
  (val head (subprocess.Popen ["sleep" "30"] :process-group 0))
  (val member (run (zombie-in-group head.pid)))
  (try
    (.kill head)
    (.wait head)
    (assert (= (run (stop-for-cancel head True 0.5)) CancelStop.NOT-RUNNING))
    (finally (.wait member))))


(deftest test-a-group-left-with-zombies-at-the-deadline-is-terminated [monkeypatch]
  (when (!= sys.platform "linux") (pytest.skip "the zombie state and process group members are read from /proc on Linux"))
  ;; (3) Failure case: SIGTERM ends the head, the zombie member stays until reaped. Before the fix group-gone-by answered False at the deadline and
  ;; stop-for-cancel sent SIGKILL (KILLED - the daily packages run counted terminated=0, killed=2).
  (val head (subprocess.Popen ["sleep" "30"] :process-group 0))
  (val member (run (zombie-in-group head.pid)))
  (val sent (mock.Mock :wraps os.killpg))
  (.setattr monkeypatch os "killpg" sent)
  (try
    (assert (= (run (stop-for-cancel head True 0.3)) CancelStop.TERMINATED))
    (val signals (lfor c sent.call-args-list (get c.args 1)))
    (assert (in signal.SIGTERM signals))
    (assert (not-in signal.SIGKILL signals))
    (finally
      (when (is (.poll head) None) (.kill head) (.wait head))
      (.wait member))))


(deftest test-group-gone-by-answers-true-for-zombies-only
  (when (!= sys.platform "linux") (pytest.skip "the zombie state and process group members are read from /proc on Linux"))
  ;; (3) group-gone-by alone: the head ended by SIGTERM, a zombie left in the group - gone by the deadline.
  (val head (subprocess.Popen ["sleep" "30"] :process-group 0))
  (val member (run (zombie-in-group head.pid)))
  (try
    (os.killpg head.pid signal.SIGTERM)
    (assert (is (run (group-gone-by head (+ (time.monotonic) 0.3))) True))
    (finally
      (when (is (.poll head) None) (.kill head) (.wait head))
      (.wait member))))


(deftest test-the-group-poll-loop-does-not-walk-members [monkeypatch]
  (when (!= sys.platform "linux") (pytest.skip "the zombie state and process group members are read from /proc on Linux"))
  ;; (4) While the GROUP-POLL loop runs (a group member that ignores SIGTERM lives 0.4 s more, and the test itself reaps it once it exits so no external
  ;; subreaper is relied upon), only signal 0 is asked; the walk of /proc is not called once the group empties before the deadline.
  (val walks (mock.Mock :wraps os-process-module.group-has-live-member))
  (.setattr monkeypatch os-process-module "group_has_live_member" walks)
  (val head (subprocess.Popen ["sleep" "30"] :process-group 0))
  (try
    (val member (subprocess.Popen ["sh" "-c" "trap '' TERM; echo ready; exec sleep 0.4"] :process-group head.pid :stdout subprocess.PIPE))
    (val reaper (threading.Thread :target member.wait :daemon True))
    (try
      ;; The member has set its trap once it says ready.
      (assert (= (.readline member.stdout) b"ready\n"))
      (.start reaper)
      (os.killpg head.pid signal.SIGTERM)
      (val started (time.monotonic))
      (assert (is (run (group-gone-by head (+ started 5.0))) True))
      (val elapsed (- (time.monotonic) started))
      (assert (>= elapsed 0.2))
      (assert (<= elapsed 2.0))
      (assert (= walks.call-count 0))
      (finally
        (.close member.stdout)
        (when (is (.poll member) None) (.kill member))
        (when (.is-alive reaper) (.join reaper))
        (when (is (.poll member) None) (.wait member))))
    (finally
      (when (is (.poll head) None) (.kill head) (.wait head)))))
