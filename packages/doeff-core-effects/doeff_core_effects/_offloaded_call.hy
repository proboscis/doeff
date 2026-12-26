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
;;;   - ThreadPerCall = an Executor that starts one thread per call (the default, needing neither an owner nor cleanup). No upper limit is put on the number of threads so that, even if a call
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
;;;     whatever runs then. retire-idle (one pool) and retire-idle-threads (every pool of the process, POOLS) end the idle threads now and hand them back to join, for a
;;;     caller that measures what the process holds (open fds) and needs that moment to fall before its window, not inside it.
;;;   - ThreadStarter = the one thread that starts the threads of both Executors, so that submit never waits for a thread to start. Thread.start returns only after the new
;;;     thread has run its first lines (it sets an event from inside the new thread), and the caller of submit is the scheduler's thread, so that wait stopped every task of the
;;;     scheduler. In a host process with 140 threads, whose file reads, child processes and transcript reads each start a thread, the main loop's ready report came 55 to 83 seconds
;;;     apart while its thread used 2 to 3% of a CPU, and the stack dumps found it in Thread.start's wait under ThreadPerCall.submit (2026-11-13). submit now only puts the
;;;     thread that is not started on the starter's queue. The starter itself is started by the first submit of the process (and again in the child of a fork, where it does
;;;     not exist). A thread that cannot be started (RuntimeError at the OS thread limit) fails its call's Future instead of raising from submit.
(require doeff-hy.macros [defk deff <- val])
(val MODULE-TAGS {:context "sql" :role "foundation"})
(import collections.abc [Callable])
(import concurrent.futures [Executor Future])
(import os)
(import queue [Empty SimpleQueue])
(import threading)
(import weakref)
(import doeff [PyVM])
(import doeff_core_effects._scheduler [CreateExternalPromise Wait TaskCancelledError])

;; A mark that the answer has not been handed over yet (to tell it apart from work whose answer is None).
(val NOT-DELIVERED (object))
;; Seconds an idle thread of ReusedThreads waits for the next call (it ends when passed - header comment).
(val _IDLE-SECONDS 60.0)
;; Every ReusedThreads of the process (weak - a pool nobody holds goes away), so retire-idle-threads can reach the idle threads of all of them.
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

  (deff hand [self thread future]  ; cannot be a defk: Executor's entry (called inside submit - outside the VM)
    {:pre [(: self ThreadStarter) (: thread threading.Thread) (: future Future)] :post [(: % "None")]}
    "To put a thread that is not started on the queue, and start the starter thread when it is not running (the first hand-over of the process, and the first in the child of a fork).
     Only that one start waits on the caller's thread."
    ;; Weak: the new thread can answer its first call before Thread.start returns on the starter, and a strong reference held across that start kept the answer alive
    ;; after the caller had let go of it. The caller holds the Future until it reads the answer, so a Future gone before a failed start has no one to tell.
    (.put self.pending #(thread (weakref.ref future)))
    (when (not (self.running))
      (with [_ self.lock]
        (when (not (self.running))
          (setv self.thread (threading.Thread :target self.serve :name "doeff-thread-starter" :daemon True))
          (.start self.thread)))))

  (deff running [self]  ; cannot be a defk: a read of the starter thread (outside the VM)
    {:pre [(: self ThreadStarter)] :post [(: % bool)]}
    "Whether the starter thread is running (a thread copied into the child of a fork is not alive there)."
    (and (is-not self.thread None) (.is-alive self.thread)))

  (deff serve [self]  ; cannot be a defk: the starter thread's body (outside the VM)
    {:pre [(: self ThreadStarter)] :post [(: % "None")]}
    "To start the handed threads one at a time for as long as the process runs. A thread that cannot be started fails the Future of its call, unless the Future was cancelled first.
     It holds the Future only weakly (see hand), and drops its reference to the thread before waiting for the next."
    (while True
      (setv #(thread handed) (.get self.pending))
      (try
        (.start thread)
        (except [error Exception]
          (setv future (handed))
          (when (and (is-not future None) (.set-running-or-notify-cancel future))
            (.set-exception future error))
          (setv future None)))
      (setv thread None)))

  (deff forget [self]  ; cannot be a defk: the after-fork entry of os.register_at_fork (outside the VM)
    {:pre [(: self ThreadStarter)] :post [(: % "None")]}
    "In the child of a fork, to drop the parent's queue (its calls belong to the parent and must not run twice), its lock (another parent thread may have held it at the fork) and its starter thread."
    (setv self.pending (SimpleQueue)
          self.lock (threading.Lock)
          self.thread None)))


;; The starter shared by every Executor of the process (header comment).
(val STARTER (ThreadStarter))
(when (hasattr os "register_at_fork") (os.register-at-fork :after-in-child STARTER.forget))  ; absent on Windows, which has no fork


(defclass ThreadPerCall [Executor]
  "An Executor that starts one daemon thread per call (header comment). It is a resource handler, so not a value type."

  (deff __init__ [self [on-start None]]  ; cannot be a defk: initialization of a resource class
    {:pre [(: self ThreadPerCall) (: on-start (| None (get Callable #([] None))))] :post [(: % "None")]}
    "To hold a hand (on-start - lowering the thread's IO priority, etc.) called once before the thread runs the call (None = do nothing)."
    (setv self.on-start on-start))

  (deff submit [self call #* args]  ; cannot be a defk: Executor's entry (a concurrent.futures promise - outside the VM)
    {:pre [(: self ThreadPerCall) (: call "callable (args) -> value") (: args tuple)] :post [(: % Future)]}
    "To run call on a new thread and hand over its end as a Future (a Future cancelled before starting is not run; on-start is called inside the thread before call).
     The thread is started by STARTER, so the caller does not wait for it to start (header comment)."
    (setv future (Future))
    (.hand STARTER
           (threading.Thread :target (fn []
                                       (when (.set-running-or-notify-cancel future)
                                         (try
                                           (when (is-not self.on-start None)
                                             (.on-start self))
                                           (.set-result future (call #* args))
                                           (except [error BaseException]
                                             (.set-exception future error)))))
                             :name "doeff-offloaded-call"
                             :daemon True)
           future)
    future))


(defclass ReusedThreads [Executor]
  "An Executor that hands a call to the idle daemon thread that went idle last and starts one thread only when none is idle (header comment). It is a resource handler, so not a value type.
   waiters = the inboxes of the idle threads, the one that went idle last at the end. idle = the number of idle threads not yet assigned a call. started = the number of threads started (read by tests)."

  (deff __init__ [self [idle-seconds _IDLE-SECONDS] [on-start None]]  ; cannot be a defk: initialization of a resource class
    {:pre [(: self ReusedThreads) (: idle-seconds float) (: on-start (| None (get Callable #([] None))))] :post [(: % "None")]}
    "To hold the seconds an idle thread waits for the next call, a hand (on-start - lowering the thread's IO priority, etc.) called once on each new thread before its first call (None = do nothing;
     a reused thread keeps what on-start set, so it is not called again per call), and start the idle threads and the counts empty."
    (setv self.on-start on-start
          self.idle-seconds idle-seconds
          self.idle-lock (threading.Lock)
          self.waiters []
          self.idle-threads {}
          self.idle 0
          self.started 0)
    (.add POOLS self))

  (deff submit [self call #* args]  ; cannot be a defk: Executor's entry (a concurrent.futures promise - outside the VM)
    {:pre [(: self ReusedThreads) (: call "callable (args) -> value") (: args tuple)] :post [(: % Future)]}
    "To hand call to the thread that went idle last, or start one thread if none is idle, and hand over its end as a Future (a Future cancelled before starting is not run).
     The call is put in the inbox and a new thread is handed to STARTER outside the lock - the caller does not wait for it to start (header comment)."
    (setv future (Future)
          job #(future call args))
    (with [_ self.idle-lock]
      (setv inbox (when self.waiters (.pop self.waiters))
            fresh (is inbox None))
      (if fresh
          (setv self.started (+ self.started 1))
          (do (.pop self.idle-threads (id inbox) None)
              (setv self.idle (- self.idle 1)))))
    ;; A new thread gets the call through its own inbox too, not as an argument of Thread: Thread keeps its arguments until the thread ends, and they would
    ;; keep the Future and its answer alive while the thread is idle (header comment).
    (when fresh
      (setv inbox (SimpleQueue)))
    (.put inbox job)
    (when fresh
      (.hand STARTER (threading.Thread :target self.serve :args #(inbox) :name "doeff-offloaded-call" :daemon True) future))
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
        (.append self.waiters inbox)
        (setv (get self.idle-threads (id inbox)) (threading.current-thread))
        (setv self.idle (+ self.idle 1)))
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
                (.pop self.idle-threads (id inbox) None)
                (setv self.idle (- self.idle 1))))
            (when taken
              (.get inbox)))))
      (when (is job None)
        (return None))))

  (deff retire-idle [self]  ; cannot be a defk: lock entry of a resource class (the idle threads wait outside the VM)
    {:pre [(: self ReusedThreads)] :post [(: % list)]}
    "To end every thread that is idle now instead of at the end of its idle wait, and return those threads (the caller joins them). What a thread holds until it ends (its
     thread-local values, and under the free-threaded build the objects it made that another thread dropped last) is let go when it ends, so this moves that moment to now (header comment).
     A retired thread is taken off the idle stack under the lock, so a call submitted at the same moment starts a new thread and is not handed to it."
    (with [_ self.idle-lock]
      (setv inboxes self.waiters
            threads (lfor inbox inboxes (.pop self.idle-threads (id inbox)))
            self.waiters []
            self.idle (- self.idle (len inboxes))))
    (for [inbox inboxes]
      (.put inbox None))
    threads))


(defn #^ int retire-idle-threads [#^ float timeout]
  "To end the idle threads of every ReusedThreads of the process and wait at most timeout seconds for them to end (header comment). Returns the number of threads ended."
  (setv threads (lfor pool (list POOLS) thread (.retire-idle pool) thread))
  (for [thread threads]
    (.join thread timeout))
  (len threads))


(defclass Handoff []
  "The handler that hands the answer of one Executor job to the promise (it touches them taking a lock between the scheduler's thread and the job's thread). When the waiter is cancelled, work that has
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
          True (.submit self.pool self.interrupt))))))


(defk offloaded [pool call abandon [interrupt keep-going] [withdraw keep-going]]
  {:pre [(: pool Executor) (: call (get Callable #([] object))) (: abandon (get Callable #([object] None)))
         (: interrupt (get Callable #([] None))) (: withdraw (get Callable #([] None)))]
   :post [(: % "answer of call")]
   :tags {:context "sql" :role "foundation"}}
  "To run call on a pool thread and wait with a promise that only this task completes from outside (the scheduler's other tasks keep running). When the wait is cancelled,
   work that has not started is removed and an answer that did not arrive is cleaned up with abandon (both for a cancellation before the completion value arrives and for one after it arrives but before resumption).
   Running work is stopped with interrupt (default keep-going = let it run to completion without stopping - header comment). withdraw = a mark that never waits, called on the
   cancelling thread before Cancel returns (default keep-going = no mark; see give-up). The answer is taken out of the box Delivered and returned, and
   only the empty box is left in the scheduler's promise table (header comment)."
  (<- promise (CreateExternalPromise))
  (val handoff (Handoff pool abandon interrupt withdraw))
  (val job (.submit pool call))
  (.on-cancel promise (fn [] (.give-up handoff job)))
  (.add-done-callback job (fn [done] (.deliver handoff promise done)))
  (try
    (<- delivered (Wait promise.future))
    (except [TaskCancelledError]
      (.give-up handoff job)
      (raise)))
  (.take delivered))
