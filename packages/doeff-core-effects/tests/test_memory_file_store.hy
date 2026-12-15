;;; Tests of the shared file store MemoryFileStore (memory_file.hy header comment): the memory-file-handlers of several threads -- each running its own VM and
;;; scheduler -- answer from one store, so what one thread writes the others read, and a lock held on one thread makes the others wait until it is released
;;; there. MemoryFiles stays an immutable value (a copy read with ReadMemoryFiles does not change on later writes). The handler given MemoryFiles keeps its
;;; contents per VM as before (test_process_file_effects.hy).
(require doeff-hy.macros [defk <- val])
(import threading)
(import pytest)
(import time)
(import queue)
(import typing [TypeVar])
(import doeff [run with_handlers Program])
(import doeff_core_effects [scheduled state])
(import doeff_core_effects [FileFailed LockHeld LockBusy TryLock MemoryFiles MemoryFileStore ReadMemoryFiles ReadText WriteText AcquireLock ReleaseLock
                            memory-file-handler])

;; The type of the answer of the program that on runs (differs per scenario).
(val T (TypeVar "T"))
;; How long a test waits for the other thread at most (seconds) -- a wait that takes longer is a hang, not a slow answer.
(val PATIENCE 5.0)


(defn #^ T on [#^ (| MemoryFiles MemoryFileStore) files #^ (get Program T) program]
  "To run program once in a fresh VM with its own scheduler, its file effects answered from files."
  (run (scheduled (with_handlers [(state) (memory-file-handler files)] program))))


(defn #^ None in-thread [#^ (| MemoryFiles MemoryFileStore) files #^ Program program #^ queue.SimpleQueue box]
  "To run program on another thread (its own VM) and put its answer (or its exception) in box."
  (.start (threading.Thread :target (fn [] (try (.put box (on files program))
                                                (except [error BaseException]
                                                  (.put box error))))
                            :daemon True)))


(defn #^ None in-threads-at-once [#^ MemoryFileStore shared #^ (get list Program) programs #^ queue.SimpleQueue box]
  "To run each of programs on its own thread (its own VM), all starting together, and put each answer (or exception) in box."
  (setv start (threading.Barrier (len programs)))
  (for [program programs]
    (.start (threading.Thread :target (fn [[program program]]
                                        (.wait start PATIENCE)
                                        (try (.put box (on shared program))
                                             (except [error BaseException]
                                               (.put box error))))
                              :daemon True))))


(defk written-then-read [path text]
  {:pre [(: path str) (: text str)] :post [(: % (| str FileFailed))] :tags {:context "file-system" :role "program"}}
  "To write text at path and read it back."
  (<- (WriteText path text))
  (<- back (| str FileFailed) (ReadText path))
  back)


(defk waited-then-wrote [lock path]
  {:pre [(: lock str) (: path str)] :post [(: % (| LockHeld FileFailed))] :tags {:context "file-system" :role "program"}}
  "To take the lock (waiting while another thread holds it), write path while holding it, release it, and answer the lock taken (or the refusal of the write)."
  (<- held LockHeld (AcquireLock lock))
  (<- wrote (| None FileFailed) (WriteText path "after the wait"))
  (<- (ReleaseLock held))
  (if (isinstance wrote FileFailed) wrote held))


(defk announced-then-waited [mark lock path]
  {:pre [(: mark str) (: lock str) (: path str)] :post [(: % (| LockHeld FileFailed))] :tags {:context "file-system" :role "program"}}
  "To write mark (the sign that this thread has started), then take the lock, write path and release it as waited-then-wrote does."
  (<- (WriteText mark "started"))
  (<- got (| LockHeld FileFailed) (waited-then-wrote lock path))
  got)


(defk wrote-each [paths]
  {:pre [(: paths tuple)] :post [(: % None)] :tags {:context "file-system" :role "program"}}
  "To write each of paths, with the path itself as its text."
  (for [path paths]
    (<- (WriteText path path)))
  None)


(defn #^ None test-threads-read-what-other-threads-wrote []
  ;; A write on one thread is read on another, both ways, and the creator of the store reads both.
  (setv shared (MemoryFileStore (MemoryFiles :dirs #("/r"))))
  (setv box (queue.SimpleQueue))
  (in-thread shared (written-then-read "/r/from-thread" "thread") box)
  (assert (= (.get box :timeout PATIENCE) "thread"))
  (assert (= (on shared (ReadText "/r/from-thread")) "thread"))
  (assert (= (on shared (written-then-read "/r/from-main" "main")) "main"))
  (in-thread shared (ReadText "/r/from-main") box)
  (assert (= (.get box :timeout PATIENCE) "main"))
  (assert (= (sorted (gfor f (. (on shared (ReadMemoryFiles)) files) f.path)) ["/r/from-main" "/r/from-thread"])))


(defn #^ None test-a-copy-read-from-the-shared-store-does-not-change []
  ;; MemoryFiles stays an immutable value: what ReadMemoryFiles answered before a later write keeps the old contents.
  (setv shared (MemoryFileStore (MemoryFiles :dirs #("/r"))))
  (setv before (on shared (ReadMemoryFiles)))
  (on shared (WriteText "/r/a" "a"))
  (assert (= before.files #()) before)
  (assert (= (lfor f (. (on shared (ReadMemoryFiles)) files) f.path) ["/r/a"])))


(defn #^ None test-files-without-a-shared-store-stay-per-vm []
  ;; The handler given MemoryFiles keeps its contents in its own VM: the same initial value given to two runs is not shared.
  (setv initial (MemoryFiles :dirs #("/r")))
  (on initial (WriteText "/r/a" "a"))
  (assert (isinstance (on initial (ReadText "/r/a")) FileFailed)))


(defn [pytest.mark.realtime] #^ None test-a-lock-held-on-one-thread-makes-another-thread-wait-until-released []
  ;; The main thread holds the lock; the other thread's AcquireLock waits (it neither refuses nor takes it: the thread does not finish), writes nothing while
  ;; waiting, and goes on when the main thread releases it -- the release on one thread wakes the other thread's scheduler.
  (setv shared (MemoryFileStore (MemoryFiles :dirs #("/r"))))
  (setv held (on shared (AcquireLock "/r/lock")))
  (assert (isinstance held LockHeld) held)
  (setv box (queue.SimpleQueue))
  (in-thread shared (announced-then-waited "/r/started" "/r/lock" "/r/after") box)
  (setv deadline (+ (time.monotonic) PATIENCE))
  (while (and (isinstance (on shared (ReadText "/r/started")) FileFailed) (< (time.monotonic) deadline))
    (time.sleep 0.01))
  (assert (= (on shared (ReadText "/r/started")) "started"))
  ;; The other thread has started and stays unfinished while the lock is held.
  (with [(pytest.raises queue.Empty)]
    (.get box :timeout 0.2))
  (assert (isinstance (on shared (ReadText "/r/after")) FileFailed))
  (assert (= (on shared (TryLock "/r/lock")) (LockBusy :path "/r/lock")))
  (on shared (ReleaseLock held))
  (setv got (.get box :timeout PATIENCE))
  (assert (isinstance got LockHeld) got)
  (assert (= (on shared (ReadText "/r/after")) "after the wait"))
  ;; The other thread released it too: the lock is free (TryLock takes it), and nobody waits for it (its release leaves no lock behind).
  (setv again (on shared (TryLock "/r/lock")))
  (assert (isinstance again LockHeld) again)
  (on shared (ReleaseLock again))
  (assert (= (. (on shared (ReadMemoryFiles)) locks) #()) (on shared (ReadMemoryFiles))))


(defn #^ None test-writes-from-several-threads-at-once-are-all-kept []
  ;; Threads that write the same store at the same time lose none of each other's writes (memory_file.hy header comment -- a change is put in only over the
  ;; contents it was computed from, and the writer reads again and recomputes otherwise): every file each thread wrote is read back afterwards.
  (setv shared (MemoryFileStore (MemoryFiles :dirs #("/r"))))
  (setv per-thread (lfor t (range 4) (tuple (gfor i (range 25) (.format "/r/t{}-{}" t i)))))
  (setv box (queue.SimpleQueue))
  (in-threads-at-once shared (lfor paths per-thread (wrote-each paths)) box)
  (for [_ per-thread]
    (setv answer (.get box :timeout PATIENCE))
    (assert (is answer None) answer))
  (setv expected (sorted (gfor paths per-thread path paths path)))
  (assert (= (sorted (gfor f (. (on shared (ReadMemoryFiles)) files) f.path)) expected))
  (for [path expected]
    (assert (= (on shared (ReadText path)) path))))


(defn #^ None test-memory-file-handler-rejects-non-source []
  ;; Runtime precondition on FileStoreSource is preserved after changing memory-file-handler's return type annotation.
  (with [(pytest.raises AssertionError :match "expected FileStoreSource")]
    (memory-file-handler "not-a-source")))
