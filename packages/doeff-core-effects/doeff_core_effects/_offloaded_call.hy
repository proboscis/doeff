;;; The machinery that runs blocking calls (driver I/O, etc.) outside the scheduler's threads, with only the task that fired waiting on a promise completed from outside.
;;; Used by both PostgreSQL answerers - postgres-sql-handler (postgres_sql.hy) and pooled-postgres-sql-handler
;;; (pooled_postgres_sql.hy - the machinery written in #880 U2 was moved here).
;;;   - offloaded = runs call on an Executor thread and waits with CreateExternalPromise + Wait (the same practice as thread_pool_compute.hy). Only the task
;;;     that fired waits, and the scheduler's other tasks keep running - used under scheduled. When the wait is cancelled, Handoff does the cleanup: work that has not started
;;;     is removed, and an answer produced before or after the cancellation is handed exactly once to abandon (cleanup run on the Executor - returning a leased connection, etc.). For work that is already running and has
;;;     no answer yet, interrupt (a way of stopping run on the Executor - stopping a running child process, etc.) is run exactly once. Work that has no way of
;;;     stopping (the default keep-going) runs to completion, and its answer goes to abandon.
;;;   - The answer is put in a one-slot box Delivered and the promise is completed, and the box is emptied when handed to the waiter. The scheduler keeps the answer of a completed promise in its table until the sweep (every HANDLE_SWEEP_INTERVAL ids - doeff #502)
;;;     sees that all handles are gone. If completed with the answer itself, an answer the waiter has let go of
;;;     (rows of a ClickHouse read, file contents) stays until the sweep, and the Rust version's table is not even visible to gc (a read-path
;;;     job went from RssAnon 440 to 2464 MB in 3.5 hours, and the remaining type was SqlRows). The same practice as _AwaitedValue of await_handler.
;;;   - ThreadPerCall = the ReusedThreads whose threads end with their call instead of waiting for a next one (the default, needing neither an owner nor cleanup). No upper limit is put on the number of threads so that, even if a call
;;;     waits inside a thread for another resource (a connection permit), the next call of the side that holds that resource does not wait for a free thread and jam. The upper limit on concurrency is
;;;     held by the resource side that calls wait for (the permits of PostgresConnections). Threads are daemon - a call that does not stop (a long statement) does not hold up the end of the process.
;;;   - ReusedThreads = an Executor that hands a call to an idle thread and starts one thread only when there is none idle. Like ThreadPerCall
;;;     it has no upper limit and is daemon, and the only difference is that after a call the thread waits for _IDLE-SECONDS and is used for the next call. Starting a thread per call
;;;     made the start-up wait (a few ms on the caller's thread) proportional to the number of statements, and it took 20% of the custody's ordinary CPU. The number of concurrently running threads is the same as ThreadPerCall
;;;     (the peak number of calls), and a thread that stays idle past _IDLE-SECONDS ends. After finishing a call, a thread drops its references to the call and the answer
;;;     before waiting for the next (a waiting thread does not keep holding the answer - the same reason as Delivered above).
;;;     A call goes to the thread that went idle last (each idle thread waits on its own inbox, kept in a stack). When idle threads took calls in turn from one shared queue,
;;;     a burst of calls waiting for connection permits left one thread per call, and a later trickle of calls (one every few hundred ms) reached every one of them within its
;;;     idle limit, so none ended: a service kept 74 to 116 idle driver threads for hours, and under the free-threaded build each thread keeps its own allocator
;;;     heap, so its idle RSS grew with the thread count (about 4 MB per thread, 170 MB at 9 threads to 590 MB at 116). With the last idle thread taking the call, a
;;;     trickle runs on one thread and the rest of the burst ends after _IDLE-SECONDS.
;;;     What a thread holds until it ends is let go when it ends, not when its call ends: its thread-local values, and under the free-threaded build every object it made
;;;     whose last reference another thread dropped (biased reference counting queues that object to the thread that made it, and an idle thread blocked on its inbox frees
;;;     it only when it runs again, when it ends, or when the gc runs). So a burst of idle threads lets go of such things together _IDLE-SECONDS after the burst, inside
;;;     whatever runs then. retire (one pool) and retire-threads (every pool of the process, POOLS) end the threads now, for a caller that measures what the process
;;;     holds (open fds) and needs that moment to fall before its window. Before Python 3.14 the exit of the process does the same: a daemon thread that asks for the GIL
;;;     after finalization began is ended by pthread_exit, and inside a VM run that unwinds Rust frames and aborts the process (exit code -6, exception not rethrown).
;;;   - ThreadStarter = the one thread that starts the threads of both Executors, so that submit never waits for a thread to start. Thread.start returns only after the new
;;;     thread has run its first lines (it sets an event from inside the new thread), and the caller of submit is the scheduler's thread, so that wait stopped every task of the
;;;     scheduler. In a host process with 140 threads, whose file reads, child processes and transcript reads each start a thread, the main loop's ready report came 55 to 83 seconds
;;;     apart while its thread used 2 to 3% of a CPU, and the stack dumps found it in Thread.start's wait under ThreadPerCall.submit (2026-11-13). submit now only puts the
;;;     thread that is not started on the starter's queue. The starter itself is started by the first submit of the process (and again in the child of a fork, where it does
;;;     not exist). A thread that cannot be started (RuntimeError at the OS thread limit) fails its call's Future instead of raising from submit.
;;;   - Expiry = an answer for the waiter when the work has not begun by a deadline (the deadline of a call whose thread does not start, or whose work is stuck before the part that
;;;     has its own limit). The deadline is watched by the process's one Rust thread (_call_after of doeff-vm), not by a Python thread: starting a Python thread is what may be stuck.
(require doeff-hy.macros [defk deff <- val])
(require doeff-hy.record [defrecord])
(val MODULE-TAGS {:context "sql" :role "foundation"})
(import atexit)
(import collections.abc [Callable])
(import concurrent.futures [Executor Future])
(import dataclasses [dataclass])
(import os)
(import queue [Empty SimpleQueue])
(import sys)
(import threading)
(import time)
(import weakref)
(import doeff [PyVM])
(import doeff._vm [native])
(import doeff_core_effects._scheduler [CreateExternalPromise Wait TaskCancelledError])

;; A mark that the answer has not been handed over yet (to tell it apart from work whose answer is None).
(val NOT-DELIVERED (object))
;; Seconds an idle thread of ReusedThreads waits for the next call (it ends when passed - header comment).
(val _IDLE-SECONDS 60.0)
;; Every ReusedThreads of the process (weak - a pool nobody holds goes away), so retire-threads can reach the threads of all of them.
(val POOLS (weakref.WeakSet))


(defclass Delivered []
  "A one-slot box that hands one answer of a job exactly once from the promise table to the waiter (or the cleanup) (header comment). What stays in the table is the empty box, and the answer lives only
   while the receiver holds it. It is a resource handler, so not a value type."
  (setv __slots__ #("_mut_value"))

  (deff __init__ [self value]  ; cannot be a defk: initialization of a resource class
    {:pre [(: self Delivered) (: value "answer of the job")] :post [(: % "None")]}
    "To start holding the answer."
    (setv self._mut-value value))

  (deff take [self]  ; cannot be a defk: the box's entry touched by the scheduler's thread and the cancellation callback (a resource outside the VM)
    {:pre [(: self Delivered)] :post [(: % "answer of the job")]}
    "To hand over the answer once and drop the box's reference (None the second time)."
    (setv value self._mut-value)
    (setv self._mut-value None)
    value))


(defrecord Expiry
  "The answer a waiter gets when its job has not begun by a deadline.
   left = answers the seconds left until the deadline (0 once it has passed). claim = marks the job given up if it has not begun, and answers whether it did (it never waits; the job must see the mark at the moment it begins).
   answer = the answer handed to the waiter."
  {:tags {:context "sql" :role "type"}}
  (#^ (get Callable #([] float)) left)
  (#^ (get Callable #([] bool)) claim)
  (#^ object answer))


(deff run-detached [program]  ; cannot be a defk: entry run on the Executor's thread (starts a new VM from outside the VM)
  {:pre [(: program "Program that calls the driver")] :post [(: % "answer of program")]}
  "To turn a Program that holds blocking calls (the driver's statement procedure) into a value in a new VM on the Executor's thread."
  (.run (PyVM) program))


(deff keep-nothing [_value]  ; cannot be a defk: entry of cleanup run on the Executor's thread (cleanup for an answer that holds nothing)
  {:pre [(: _value "the answer that did not arrive")] :post [(: % "None")]}
  "Cleanup for when the answer that did not reach a cancelled waiter holds no resource (does nothing)."
  None)


(deff keep-going []  ; cannot be a defk: entry of a stopping method run on the Executor's thread (the default for work with nothing to stop)
  {:pre [] :post [(: % "None")]}
  "The way of stopping for when there is no means to stop running work once the waiter is cancelled (does nothing - the work runs to completion and its answer goes to abandon)."
  None)


(defclass ThreadStarter []
  "The thread that starts the threads of the Executors in the order they were handed over (header comment). It is a resource handler, so not a value type.
   pending = the threads not started yet, each with a weak reference to the Future of its first call. thread = the starter thread (None before the first hand-over)."

  (deff __init__ [self]  ; cannot be a defk: initialization of a resource class
    {:pre [(: self ThreadStarter)] :post [(: % "None")]}
    "To start the queue empty and the starter thread not yet started."
    (setv self.pending (SimpleQueue)
          self.lock (threading.Lock)
          self.thread None))

  (deff hand [self thread future [on-failure keep-going]]  ; cannot be a defk: Executor's entry (called inside submit - outside the VM)
    {:pre [(: self ThreadStarter) (: thread threading.Thread) (: future Future) (: on-failure (get Callable #([] None)))] :post [(: % "None")]}
    "To put a thread that is not started on the queue, and start the starter thread when it is not running (the first hand-over of the process, and the first in the child of a fork).
     Only that one start waits on the caller's thread. on-failure = called on the starter when the thread could not be started (default: do nothing)."
    ;; Weak: the new thread can answer its first call before Thread.start returns on the starter, and a strong reference held across that start kept the answer alive
    ;; after the caller had let go of it. The caller holds the Future until it reads the answer, so a Future gone before a failed start has no one to tell.
    (.put self.pending #(thread (weakref.ref future) on-failure))
    (when (not (self.running))
      (with [_ self.lock]
        (when (not (self.running))
          (setv self.thread (threading.Thread :target self.serve :name "doeff-thread-starter" :daemon True))
          (.start self.thread)))))

  (deff running [self]  ; cannot be a defk: a read of the starter thread (outside the VM)
    {:pre [(: self ThreadStarter)] :post [(: % bool)]}
    "Whether the starter thread is running (a thread copied into the child of a fork is not alive there)."
    (and (is-not self.thread None) (.is-alive self.thread)))

  (deff started-all-within [self timeout]  ; cannot be a defk: a wait outside the VM (retire-threads)
    {:pre [(: self ThreadStarter) (: timeout float)] :post [(: % bool)]}
    "To wait at most timeout seconds until every thread handed over before this call was started or failed to start (threads start in order, so a last one that runs says so)."
    (setv last (threading.Event))
    (.hand self (threading.Thread :target last.set :daemon True) (Future))
    (.wait last timeout))

  (deff serve [self]  ; cannot be a defk: the starter thread's body (outside the VM)
    {:pre [(: self ThreadStarter)] :post [(: % "None")]}
    "To start the handed threads one at a time for as long as the process runs. A thread that cannot be started fails the Future of its call, unless the Future was cancelled first, and calls on-failure.
     It holds the Future only weakly (see hand), and drops its reference to the thread before waiting for the next."
    (while True
      (setv #(thread handed on-failure) (.get self.pending))
      (try
        (.start thread)
        (except [error Exception]
          (on-failure)
          (setv future (handed))
          (when (and (is-not future None) (.set-running-or-notify-cancel future))
            (.set-exception future error))
          (setv future None)))
      (setv thread None
            on-failure None)))

  (deff forget [self]  ; cannot be a defk: the after-fork entry of os.register_at_fork (outside the VM)
    {:pre [(: self ThreadStarter)] :post [(: % "None")]}
    "In the child of a fork, to drop the parent's queue (its calls belong to the parent and must not run twice), its lock (another parent thread may have held it at the fork) and its starter thread."
    (setv self.pending (SimpleQueue)
          self.lock (threading.Lock)
          self.thread None)))


;; The starter shared by every Executor of the process (header comment).
(val STARTER (ThreadStarter))
(when (hasattr os "register_at_fork") (os.register-at-fork :after-in-child STARTER.forget))  ; absent on Windows, which has no fork


(defclass ReusedThreads [Executor]
  "An Executor that hands a call to the idle daemon thread that went idle last and starts one thread only when none is idle (header comment). It is a resource handler, so not a value type.
   waiters = the inboxes of the idle threads, the one that went idle last at the end. threads = inbox -> thread of the threads not retired, from the submit that made them. started = the number of threads started (read by tests)."

  (deff __init__ [self [idle-seconds _IDLE-SECONDS] [on-start None]]  ; cannot be a defk: initialization of a resource class
    {:pre [(: self ReusedThreads) (: idle-seconds float) (: on-start (| None (get Callable #([] None))))] :post [(: % "None")]}
    "To hold the seconds an idle thread waits for the next call, a hand (on-start - lowering the thread's IO priority, etc.) called once on each new thread before its first call (None = do nothing;
     a reused thread keeps what on-start set, so it is not called again per call), and start the idle threads and the counts empty."
    (setv self.on-start on-start
          self.idle-seconds idle-seconds
          self.idle-lock (threading.Lock)
          self.waiters []
          self.threads {}
          self.started 0)
    (.add POOLS self))

  (deff submit [self call #* args]  ; cannot be a defk: Executor's entry (a concurrent.futures promise - outside the VM)
    {:pre [(: self ReusedThreads) (: call "callable (args) -> value") (: args tuple)] :post [(: % Future)]}
    "To hand call to the thread that went idle last, or start one thread if none is idle, and hand over its end as a Future (a Future cancelled before starting is not run).
     The call is in the inbox before the lock is let go, so a retire at the same moment queues behind it. A new thread is handed to STARTER outside the lock - the caller
     does not wait for it to start (header comment)."
    (setv future (Future)
          thread None)
    ;; A new thread gets the call through its own inbox too, not as an argument of Thread: Thread keeps its arguments until the thread ends, and they would
    ;; keep the Future and its answer alive while the thread is idle (header comment).
    (with [_ self.idle-lock]
      (setv inbox (if self.waiters (.pop self.waiters) (SimpleQueue)))
      (.put inbox #(future call args))
      (when (not-in inbox self.threads)
        (setv thread (threading.Thread :target self.serve :args #(inbox) :name "doeff-offloaded-call" :daemon True)
              (get self.threads inbox) thread
              self.started (+ self.started 1))))
    (when (is-not thread None)
      (.hand STARTER thread future (fn [] (.pop self.threads inbox None))))
    future)

  (deff serve [self inbox]  ; cannot be a defk: the thread's body (outside the VM - runs the calls handed to its inbox)
    {:pre [(: self ReusedThreads) (: inbox SimpleQueue)] :post [(: % "None")]}
    "To run the calls handed to this thread's inbox one at a time (the first is already there when the thread starts), and end if idle-seconds pass while idle. When the wait times out, look under the lock whether this
     thread is still idle - if submit took it at the same moment it timed out, the call is on its way to the inbox and is not dropped. It is counted as idle before writing the answer to the
     Future - so that even if the caller that received the answer immediately issues the next call, this thread takes it and a new thread is not started."
    (setv job (.get-nowait inbox)
          primed False)
    (while True
      (setv #(future call args) job
            job None
            value None
            error None
            ;; A Future cancelled before starting is not run.
            ran (.set-running-or-notify-cancel future))
      (when ran
        (try
          (when (and (not primed) (is-not self.on-start None))
            (.on-start self))
          (setv primed True)
          (setv value (call #* args))
          (except [raised BaseException]
            (setv error raised))))
      (setv call None
            args None)
      (with [_ self.idle-lock]
        (when (in inbox self.threads)  ; a thread retired during its call takes no other: it ends on the None in its inbox
          (.append self.waiters inbox)))
      (cond
        (not ran) None
        (is-not error None) (.set-exception future error)
        True (.set-result future value))
      ;; Do not hold the call and the answer while waiting (header comment).
      (setv future None
            value None
            error None)
      (setv job
        (try
          (.get inbox :timeout self.idle-seconds)
          (except [Empty]
            (with [_ self.idle-lock]
              (setv taken (not (any (gfor waiter self.waiters (is waiter inbox)))))
              (when (not taken)
                (.remove self.waiters inbox)
                (.pop self.threads inbox)))
            (when taken
              (.get inbox)))))
      (when (is job None)
        (return None))))

  (deff retire [self]  ; cannot be a defk: lock entry of a resource class (the idle threads wait outside the VM)
    {:pre [(: self ReusedThreads)] :post [(: % list)]}
    "To end every thread, an idle one now and any other (one not started yet too) as soon as the call it was handed ends, and return those threads for the caller to join.
     A call handed over before this still runs, and a later one starts a new thread."
    (with [_ self.idle-lock]
      (setv retired self.threads
            self.threads {}
            self.waiters []))
    (for [inbox retired]
      (.put inbox None))
    (list (.values retired))))


(defclass ThreadPerCall [ReusedThreads]
  "The ReusedThreads whose threads do not wait for a next call (header comment). It is a resource handler, so not a value type."

  (deff __init__ [self]  ; cannot be a defk: initialization of a resource class
    {:pre [(: self ThreadPerCall)] :post [(: % "None")]}
    "To give the idle wait no time."
    (.__init__ (super) :idle-seconds 0.0)))


(defn #^ int retire-threads [#^ float timeout]
  "To end the threads of every ReusedThreads of the process and wait at most timeout seconds in all for them to end (header comment). Returns the number of threads retired."
  (setv deadline (+ (time.monotonic) timeout)
        threads (lfor pool (list POOLS) thread (.retire pool) thread))
  (when (any (gfor thread threads (is thread.ident None)))
    (.started-all-within STARTER timeout))
  (for [thread threads :if (is-not thread.ident None)]  ; a thread that never started cannot be joined
    (.join thread (max 0.0 (- deadline (time.monotonic)))))
  (len threads))


;; Registered when this module loads, so it runs after the exit hooks of the modules that use the pools (settle-at-exit of _clickhouse_http_sql). The half second bounds a call that does not stop.
(when (< sys.version-info #(3 14)) (atexit.register retire-threads 0.5))  ; from 3.14 on such a thread hangs instead of being ended


(defclass Handoff []
  "The handler that gives the waiter of one Executor job its answer exactly once: the job's answer, or the answer of an Expiry when the job has not begun by its deadline (it touches the promise
   taking a lock between the scheduler's thread, the job's thread and the deadline clock's thread). abandoned = the waiter no longer takes the job's answer, because it was cancelled (give-up) or was
   given the Expiry's answer (expire); an answer the job still produces then goes to abandon. When the waiter is cancelled, work that has
   not started is removed, an answer produced before or after the cancellation goes to abandon (cleanup run on the Executor - returning a leased connection, etc.), and work that is running with no answer yet
   goes to interrupt (a way of stopping run on the Executor), exactly once for either one."

  (deff __init__ [self pool abandon interrupt [withdraw keep-going]]  ; cannot be a defk: initialization of a resource class
    {:pre [(: self Handoff) (: pool Executor) (: abandon (get Callable #([object] None))) (: interrupt (get Callable #([] None)))
           (: withdraw (get Callable #([] None)))]
     :post [(: % "None")]}
    ;; The lock is an RLock that can be re-entered from the same thread: when give-up removes unstarted work while holding the lock, Future.cancel calls the completion
    ;; callback (deliver) on the same thread. With a non-reentrant lock the scheduler's thread stalled there and the whole run froze (a discovery).
    ;; The job's Future is not held: the Future's completion callback holds this handler and the promise, so if the handler held the Future it would be a reference cycle, and the handles of the promise and
    ;; of what abandon holds (bells, etc.) would not vanish until the cycle collection (gc), and the scheduler's sweep could not remove that row.
    ;; The Future is received as an argument of give-up (held by the cancellation callback and the wait's cleanup - both are let go of once the promise ends).
    (setv self.pool pool
          self.abandon abandon
          self.interrupt interrupt
          self.withdraw withdraw
          self.lock (threading.RLock)
          self.abandoned False
          self.delivered NOT-DELIVERED))

  (deff deliver [self promise future]  ; cannot be a defk: completion callback called from the job's thread (outside the VM)
    {:pre [(: self Handoff) (: promise "scheduler ExternalPromise") (: future Future)] :post [(: % "None")]}
    "To hand the end of the job to the promise (an answer produced after cancellation goes to cleanup)."
    (with [_ self.lock]
      (cond
        (.cancelled future) None
        (is-not (.exception future) None) (when (not self.abandoned) (.fail promise (.exception future)))
        self.abandoned (.submit self.pool self.abandon (.result future))
        True (do (setv self.delivered (Delivered (.result future)))
                 (.complete promise self.delivered)))))

  (deff give-up [self job]  ; cannot be a defk: the scheduler's cancellation callback (on_cancel - outside the VM), and the cleanup for when the wait exits by cancellation
    {:pre [(: self Handoff) (: job Future)] :post [(: % "None")]}
    "When the waiter is cancelled, remove work that has not started, send the answer already handed over to cleanup, and send work that is running with no answer yet to the stopping method
     (however many times it is called, either cleanup or the stopping method exactly once). The stopping method is run on the Executor so that even if stopping needs a wait (grace period), it does not
     block the scheduler's thread. The stopping method is also sent to work that has just finished running and is about to hand over its answer, so the stopping method must be a form that does nothing if there is nothing to stop.
     withdraw (a mark that never waits - setting a flag the running work reads) is called here on the cancelling thread, before Cancel returns to the canceller: anything the canceller does after
     its Cancel (releasing a lock the work waits on, etc.) then happens after the work can see the mark. Marking it from the Executor instead left a window in which the work read the mark
     before that thread ran, e.g. a batched transaction sent COMMIT after its waiter was cancelled."
    (with [_ self.lock]
      (when (not self.abandoned)
        (setv self.abandoned True)
        (self.withdraw)
        (setv removed (.cancel job))
        (cond
          removed None
          (is-not self.delivered NOT-DELIVERED) (.submit self.pool self.abandon (.take self.delivered))
          True (.submit self.pool self.interrupt)))))

  (deff arm [self job promise expiry]  ; cannot be a defk: starts the wait of a clock outside the VM
    {:pre [(: self Handoff) (: job Future) (: promise "scheduler ExternalPromise") (: expiry Expiry)] :post [(: % "the armed deadline (cancel)")]}
    "To have expire called at the deadline of expiry. If the clock's thread cannot be started (RuntimeError at the OS thread limit), the job is given up and the error is raised (nobody would be left to
     wait for it)."
    (try
      (native._call-after (expiry.left) (fn [] (.expire self job promise expiry)))
      (except [Exception]
        (.give-up self job)
        (raise))))

  (deff expire [self job promise expiry]  ; cannot be a defk: called from the clock's thread (outside the VM)
    {:pre [(: self Handoff) (: job Future) (: promise "scheduler ExternalPromise") (: expiry Expiry)] :post [(: % "None")]}
    "At the deadline, if the job has not begun (claim), remove it and hand expiry's answer to the promise. An answer the job still produces goes to abandon. A job that has begun, ended or
     was given up by a cancellation is left alone - its own path answers. It only takes locks held for a moment, so it does not hold up the clock."
    (with [_ self.lock]
      (when (and (not self.abandoned) (not (.done job)) (expiry.claim))
        (setv self.abandoned True)
        (.cancel job)
        (.complete promise (Delivered expiry.answer))))))


(defk offloaded [pool call abandon [interrupt keep-going] [withdraw keep-going] [expiry None]]
  {:pre [(: pool Executor) (: call (get Callable #([] object))) (: abandon (get Callable #([object] None)))
         (: interrupt (get Callable #([] None))) (: withdraw (get Callable #([] None))) (: expiry (| Expiry None))]
   :post [(: % "answer of call")]
   :tags {:context "sql" :role "foundation"}}
  "To run call on a pool thread and wait with a promise that only this task completes from outside (the scheduler's other tasks keep running). When the wait is cancelled,
   work that has not started is removed and an answer that did not arrive is cleaned up with abandon (both for a cancellation before the completion value arrives and for one after it arrives but before resumption).
   Running work is stopped with interrupt (default keep-going = let it run to completion without stopping - header comment). withdraw = a mark that never waits, called on the
   cancelling thread before Cancel returns (default keep-going = no mark; see give-up). expiry = the answer to give when the work has not begun by a deadline
   (default None = wait however long; see expire). The answer is taken out of the box Delivered and returned, and
   only the empty box is left in the scheduler's promise table (header comment)."
  (<- promise (CreateExternalPromise))
  (val handoff (Handoff pool abandon interrupt withdraw))
  (val job (.submit pool call))
  (.on-cancel promise (fn [] (.give-up handoff job)))
  (.add-done-callback job (fn [done] (.deliver handoff promise done)))
  (val alarm (if (is expiry None) None (.arm handoff job promise expiry)))
  (try
    (<- delivered (Wait promise.future))
    (except [TaskCancelledError]
      (.give-up handoff job)
      (raise))
    (finally
      (when (is-not alarm None)
        (.cancel alarm))))
  (.take delivered))
