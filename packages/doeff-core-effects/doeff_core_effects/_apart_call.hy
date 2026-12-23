;;; run-apart: a mechanism that runs a program outside the scheduler thread of the task that fired it. The program's computation (VM steps and
;;; the plain functions inside the program) runs in a fresh VM on another thread; the effects the program emits are sent back to the firing task and answered by the handlers at the firing site.
;;;
;;; Why: the scheduler runs every task on a single thread, and tasks switch only at scheduler effects (wait, spawn, signal). A computation that continues without
;;; emitting effects (line-by-line parsing, recomputing sha256, building tuples) occupies the scheduler thread until it finishes, and makes every other task of the same run
;;; (requests waiting to be served) queue up behind it. On 2026-10-27 from 01:26 to 01:44 JST and from 02:08 to 02:16 JST, the maintenance worker of the record service (the
;;; forwarding function supplied by the user) occupied the scheduler thread twice for 4 minutes each, checking 190,000 rows read back from ClickHouse one row at a time, and the requests of both the main and the twin
;;; all waited for minutes (all DB connections were idle; the request waits were in the queue interval before the task started). Compute (compute_effects.hy) can run
;;; only pure programs (a VM with no handler attached), so a program that computes while emitting effects (SQL, meters, clock), like the forwarding function, could not be moved out.
;;;
;;; Shape:
;;;   - run-apart = a handler value applied to a program (ADR-DOE-API-001 R3, R16 - applied as (run-apart program), and can also be placed in a with-handlers list).
;;;     Inside the task of the program it is applied to, it starts a fresh VM (PyVM) on one daemon thread and runs the program under only a forwarding handler
;;;     (forwarding-handler). Every effect the program emits reaches this handler, which puts the effect on the lane (ApartLane) and waits for the answer (since it is
;;;     another thread, only that thread waits). The firing task hangs an externally completed promise on the lane and waits (Wait - the other tasks of the scheduler
;;;     keep running), fires the delivered effect itself (all handlers at the firing site answer - store, SQL, meters, clock, and scheduler effects too),
;;;     and returns the answer or the exception. The program's answer is the answer of run-apart, and the program's exception is the exception of run-apart.
;;;   - The answer goes back as the value the handler gave (both bridges - raw-asked): the firing site performs the effect without opening the answer by its declaration, and the <- that
;;;     emitted it in the program opens it (ADR-DOE-CORE-EFFECTS-003 R4), so a declared absence or failure reaches the program's own maybe / result as it does without the bridge.
;;;   - The effects of one program come one at a time (the next is not emitted while the VM waits for an answer), so the firing task answers them one at a time in the order they arrive.
;;;   - The computation runs on another thread, and on free-threaded Python it runs in parallel with the scheduler thread of the firing run. An effect round trip is slower by one thread handoff
;;;     (the externally completed promise and the Future) - use it for heavy computations with few effects (not for short per-request programs).
;;;   - Try is answered inside the VM on the other thread (a try-handler is placed in the VM - the Try's program stays on the other thread, and the inner handlers are re-acquired too).
;;;   - Effects answered at the firing site that carry a program as a value (the programs of Spawn, Gather, Race, and the program of SqlTransaction) have that program run by the
;;;     firing run. The computation inside returns to the scheduler thread of the firing run, and the program inside does not have, in the VM on the other thread, the handlers
;;;     that the program wrapped around it (the handlers inside run-apart) either - only the handlers at the firing site answer. Place heavy computations and effects that need the inner handlers
;;;     outside of it.
;;;   - Cancellation: when the firing task is cancelled, the lane is closed, and the effect waiting for an answer and the effects the program emits after the close throw ApartClosed into the
;;;     program (the program's finally runs, but effects inside the finally also become ApartClosed - so it cannot be used by a program that uses effects for cleanup).
;;;     A computation that emits no effects does not stop until it finishes (the thread is a daemon - it does not block process exit). The program's answer after the close
;;;     is discarded. The caller cancels the run-apart task when it no longer waits for the program (a daemon task is not cancelled at the end of the run).
;;;   - How to choose: a single pure computation whose entrance is visible -> Compute (compute_effects.hy - has a pool and meters). A blocking call of a driver -> offloaded
;;;     (offloaded_call.hy). A program that the user decides on and that computes for a long time while emitting effects -> run-apart (one thread per call, no limit and no meter -
;;;     the same shape as ThreadPerCall, so do not use it per request).
;;;     A program of several tasks, or one whose cleanup performs effects -> run-apart-scheduled (next item).
;;;   - run-apart-scheduled = a factory of a handler that gives the program a scheduler of its own on the other thread. run-apart sends every effect back, so a program that spawns
;;;     tasks has them run by the firing run, and each of its scheduler effects costs the firing run a step. Here the other thread's VM holds (scheduled (outlet (Try (program)))):
;;;     the scheduler effects and everything the program's own handlers answer stay on the other thread, and only an effect that gets past them crosses.
;;;       - Several tasks of the program may wait for answers at once, so each crossing effect is answered by a task of its own in the firing run (spawn site "apart:<effect type>"); a long
;;;         answer holds up only the task that asked.
;;;       - RunOutside(program) runs a program at the firing site on purpose, past the program's own handlers. It is how the program waits for a Task, Future or Promise of the firing run
;;;         and completes one: handles belong to the scheduler that made them and mean nothing (or another task) to the other one.
;;;         Read promise.future inside the carried program - (defk waited [promise] (<- answer (Wait promise.future)) answer) and (RunOutside (waited promise)) - and not while building the effect:
;;;         reading it registers the handle with the firing run's scheduler, which keeps its state locked while it waits for the other threads, so (RunOutside (Wait promise.future)) can
;;;         stop both threads for good (scheduler-thread confinement, ExternalPromise). A Task or a Future the firing run made already may be named directly.
;;;       - An effect that crosses must not carry a program or a handle that belongs to the other thread's scheduler: the firing run would run or wait for it there.
;;;       - Cancelling the firing task cancels the root task of the program's scheduler. The lane keeps answering until the program has unwound, so effects in its finally blocks work,
;;;         and the firing task ends after that. Cancelling a task of the program cancels the task that answers it, and waits for that one to unwind; an answer that was made before the
;;;         cancellation arrived is handed over (the next wait raises), so a resource it acquired is not lost. An effect asked by a task that is already cancelled is answered by a task
;;;         in the same state, so cleanup behaves as it does without the bridge: what does not wait, and what is shielded, is done.
;;;       - holds-virtual-clock: a virtual clock moves when its run has nothing to do, and cannot see that another thread still computes. With True the firing run's clock stands still while the
;;;         program can still take a step, and moves once every task of the program waits for an answer. The program reports each such moment, which costs the firing run a step, so
;;;         leave it False (the default) on a real clock.
;;;       - Give the program its own clock, state, file handlers and so on inside the call where they can live there. What has to exist once per process stays at the firing site.
;;; Where the mechanism comes from (precedents): waiting on an externally completed promise follows the same practice as offloaded in offloaded_call.hy; starting a fresh VM is the same as
;;; run-detached in offloaded_call.hy. Unlike Compute (pure programs only), the program may emit effects.
(require doeff-hy.macros [defk deff <- val])
(require doeff-hy.record [defrecord])
(import dataclasses [dataclass])  ; named by the expansion of defrecord
(import threading)
(import functools [partial])
(import concurrent.futures [Future])
(import doeff [Program Transfer TransferThrow with-handlers])
(import doeff.program [Perform ProgramHandler handler :as raw-handler])
(import doeff [PyVM])
(import collections.abc [Callable])
(import collections [deque])
(import doeff [EffectBase Pass])
(import doeff_core_effects._scheduler [AcquireSemaphore Cancel CompletePromise CreateExternalPromise CreatePromise CreateSemaphore Discard
                                       ExternalPromise FailPromise Gather Promise Race ReleaseSemaphore Semaphore ShieldEnter ShieldExit Spawn
                                       Task TaskCancelledError TaskCompleted TaskPriority Wait _QUIET-REPORT-PRIORITY _SchedulerIntrospection
                                       scheduled shielded])
(import doeff_core_effects._handlers [try-handler])

(val MODULE-TAGS {:context "scheduler" :role "foundation"})


(defclass ApartClosed [Exception]
  "The exception thrown at an effect emitted by the program on the other thread after the firing task was cancelled and the lane closed (the cancellation item of the header note).")


(defrecord ApartAsked
  "One effect emitted by the program on the other thread: effect = the emitted effect, reply = the Future that returns the answer (the firing task finishes it with a value or an exception)."
  (#^ object effect)
  (#^ Future reply))


(defrecord ApartDone
  "The program on the other thread answered: value = the program's answer."
  (#^ object value))


(defrecord ApartFailed
  "The program on the other thread failed: error = the exception it raised."
  (#^ BaseException error))


(defclass ApartLane []
  "The lane between the firing task and the VM on the other thread (header note). It is a resource, so not a value type. armed = the externally completed promise, hung by the firing task, that receives the next message
   (None = not hung) / asked = the Future of an effect that was handed over but has no answer yet (finished with ApartClosed on close -
   if the handed-over promise crosses with a cancellation, the other thread would wait forever for the answer) / closed = the mark that the firing task has left. The lock is a Condition between threads."

  (deff __init__ [self]  ; cannot be a defk: initialization of a resource class
    {:pre [(: self ApartLane)] :post [(: % None)]}
    (setv self.condition (threading.Condition)
          self.armed None
          self.asked None
          self.closed False))

  (deff arm [self promise]  ; cannot be a defk: a synchronous entry where the firing task (on the scheduler thread) hangs the receiver of the message
    {:pre [(: self ApartLane) (: promise ExternalPromise)] :post [(: % None)]}
    "To hang the promise that receives the next message, and wake the other thread waiting for a message."
    (with [_ self.condition]
      (setv self.armed promise)
      (.notify-all self.condition)))

  (deff deliver [self message]  ; cannot be a defk: a synchronous entry where the VM on the other thread puts a message (outside the VM)
    {:pre [(: self ApartLane) (: message (| ApartAsked ApartDone ApartFailed))] :post [(: % bool)]}
    "To hand over one message through the promise hung by the firing task (waits until one is hung). If closed, it hands nothing over and returns False."
    (with [_ self.condition]
      (while (and (is self.armed None) (not self.closed))
        (.wait self.condition))
      (when self.closed
        (return False))
      (setv promise self.armed
            self.armed None)
      (when (isinstance message ApartAsked)
        (setv self.asked message.reply)))
    (.complete promise message)
    True)

  (deff close [self]  ; cannot be a defk: a synchronous entry for when the firing task leaves (cleanup after cancellation)
    {:pre [(: self ApartLane)] :post [(: % None)]}
    "To close the lane (wake the other thread waiting for a message, hand over no further messages, and finish the effect that has no answer yet with ApartClosed)."
    (with [_ self.condition]
      (setv self.closed True
            self.armed None
            asked self.asked
            self.asked None)
      (.notify-all self.condition))
    (when (and (is-not asked None) (not (.done asked)))
      (.set-exception asked (ApartClosed "the firing task has left - the lane is closed")))))


(deff forwarding-handler [lane]  ; cannot be a defk: builds a responder to put in the VM on the other thread (waits on a Future outside the VM)
  {:pre [(: lane ApartLane)] :post [(: % Callable)]}
  "To build a responder that, in the VM on the other thread, sends every effect the program emits to the lane and resumes with the answer (or exception) the firing task returned."
  (defn forwarded [effect k]
    ;; Hand one effect to the firing task, wait for the answer, and resume (only this thread waits).
    (setv reply (Future))
    (if (.deliver lane (ApartAsked :effect effect :reply reply))
        (try
          (setv value (.result reply))
          (except [error BaseException]
            (return (yield (TransferThrow k error))))
          (else
            (return (yield (Transfer k value)))))
        (return (yield (TransferThrow k (ApartClosed "the firing task has left - the lane is closed"))))))
  (raw-handler forwarded))


(deff apart-thread [lane program]  ; cannot be a defk: the body of the daemon thread (starts a fresh VM from outside the VM)
  {:pre [(: lane ApartLane) (: program Program)] :post [(: % None)]}
  "To run the program in a fresh VM on another thread and put the answer or exception on the lane (Try is answered inside this VM - header note)."
  (try
    (setv value (.run (PyVM) (with-handlers [(forwarding-handler lane) try-handler] program)))
    (except [error BaseException]
      (.deliver lane (ApartFailed :error error))
      None)
    (else
      (.deliver lane (ApartDone :value value))
      None)))


(defn raw-asked [asked]
  "What the answering side binds for a crossing effect or program: an effect is performed as is, so its answer comes back as a value and the <- that emitted it on the
   other side opens it by the declaration (ADR-DOE-CORE-EFFECTS-003 R4). Binding the effect itself with <- here would open the answer at the firing place, and an absence
   would become an Absent with no receiver there instead of reaching the program's own maybe / result. A program (RunOutside) runs as is."
  (if (isinstance asked EffectBase) (Perform asked) asked))


(defk answered-here [asked]
  {:pre [(: asked ApartAsked)] :post [(: % None)] :tags {:context "scheduler" :role "foundation"}}
  "To answer an effect emitted by the program on the other thread with the firing task's handlers, and return the answer or exception to the Future. Cancellation of the firing task
   is raised (a Future with no answer yet is finished with ApartClosed by the lane close of run-apart)."
  (try
    (<- value (raw-asked asked.effect))
    (except [error TaskCancelledError]
      (raise))
    (except [error Exception]
      (.set-exception asked.reply error))
    (else
      (.set-result asked.reply value)))
  None)


(defk next-message [lane]
  {:pre [(: lane ApartLane)] :post [(: % (| ApartAsked ApartDone ApartFailed))] :tags {:context "scheduler" :role "foundation"}}
  "To hang an externally completed promise on the lane and wait for the next message from the other thread (only the firing task waits)."
  (<- promise (CreateExternalPromise))
  (.arm lane promise)
  (<- message (Wait promise.future))
  message)


(defk _apart [program]
  {:tp [T] :pre [(: program (get Program #(T object)))] :post [(: % T)] :tags {:context "scheduler" :role "foundation"}}
  "To run the program in a fresh VM on another thread, answer the effects it emits with this task's handlers, and return the program's answer (header note).
   The program's exception is raised as is. If this task is cancelled, the lane is closed (ApartClosed goes to the program - cancellation item of the header note).
   A scheduled is required outside (CreateExternalPromise and Wait)."
  (val lane (ApartLane))
  (.start (threading.Thread :target (fn [] (apart-thread lane program)) :name "doeff-apart" :daemon True))
  (try
    (while True
      (<- message (next-message lane))
      (match message
        (ApartDone :value value) (return value)
        (ApartFailed :error error) (raise error)
        (ApartAsked) (<- (answered-here message))))
    (finally
      (.close lane))))


(defclass _ApartHandler [partial]
  "The type of run-apart: to give a partial that passes the wrapped program to _apart the handler mark _doeff_is_handler_fn (without the mark, with-handlers would
   re-wrap it as a responder of effects - attached the same way as BodyWrapper in doeff_records)."
  (setv _doeff_is_handler_fn True))


;; A handler that runs a program outside the scheduler thread of the task that fired it (header note): (run-apart program) is a program that runs the program in a fresh VM on another thread,
;; answers the effects the program emits with the handlers at the site where it is applied, and returns the program's answer. The program's exception is raised as is. A
;; scheduled is required outside (CreateExternalPromise and Wait). It holds no configuration or per-call state, so it is a marked handler value rather than a factory
;; (ADR-DOE-API-001 R3, R16, ADR-DOE-API-002 R1 - same as maybe and result). The type is ProgramHandler, same as writer and try-handler (it keeps the answer's type).
(setv #^ ProgramHandler run-apart (_ApartHandler _apart))

;; A declaration that it answers nothing (__doeff_handles__ = ()), re-emits the program's effects at the site where it is applied, and emits the lane waits (CreateExternalPromise, Wait)
;; around that (the reading of the body wrapper by doeff-effect-analyzer - same as records-signal-handler in doeff_records).
(setv run-apart.__doeff_handles__ #()
      run-apart.__doeff_effects__ #(CreateExternalPromise Wait))


;; --- run-apart-scheduled (header note) ------------------------------------------------------------------------------------------------

(defclass [(dataclass :frozen True)] RunOutside [EffectBase]
  "Run program at the site where run-apart-scheduled was applied, past the handlers inside it (header note). Answer = the program's answer; its exception is raised.
   A promise of the firing run is waited for with a program that reads its .future there, never with (Wait promise.future) built here (header note: it can stop both threads)."
  (#^ (| Program EffectBase) program))

;; The handler that answers RunOutside (run-apart-scheduled) runs program outside itself: a closure check counts what it carries
;; against the handlers outside that handler, not where RunOutside was performed (doeff_core_effects._effects.runs_carried_by_answerer_of).
(setv RunOutside.__doeff_runs_carried_by_answerer__ (frozenset #{"program"}))


;; The effects the program's own scheduler answers. The two semaphore effects also carry semaphores of other owners (a cluster's), which are not the scheduler's - own-scheduler-answers?.
(val SCHEDULER-EFFECTS #(Spawn TaskCompleted Wait Gather Race Cancel Discard ShieldEnter ShieldExit CreatePromise CompletePromise FailPromise
                         CreateExternalPromise CreateSemaphore _SchedulerIntrospection))


(deff own-scheduler-answers? [effect]  ; cannot be a defk: asked by a raw handler for every effect
  {:pre [(: effect EffectBase)] :post [(: % bool)]}
  "Whether the scheduler on the other thread answers effect (a semaphore effect: only for a semaphore that scheduler made)."
  (if (isinstance effect #(AcquireSemaphore ReleaseSemaphore))
      (isinstance effect.semaphore Semaphore)
      (isinstance effect SCHEDULER-EFFECTS)))


(defrecord OutletValue
  "The answer of a crossing effect: value = what the firing site answered."
  (#^ object value))


(defrecord OutletError
  "The answer of a crossing effect: error = what the firing site raised (TaskCancelledError when the answering task was cancelled)."
  (#^ BaseException error))


(defclass OutletAsk []
  "One crossing effect. It is a resource shared by both threads, so not a value type. effect = the effect / reply = the external promise of the program's scheduler that takes the
   outcome / cancelled = the asking task was already cancelled when it asked (the effect is part of its cleanup) / outcome = the outcome once made (under the lane's lock) /
   late = the promise that takes the outcome after the asking task was cancelled (the cancellation ended reply)."
  (deff __init__ [self effect reply cancelled]  ; cannot be a defk: initialization of a resource class
    {:pre [(: self OutletAsk) (: effect (| Program EffectBase)) (: reply ExternalPromise) (: cancelled bool)] :post [(: % None)]}
    (setv self.effect effect
          self.reply reply
          self.cancelled cancelled
          self.outcome None
          self.late None)))


(defrecord OutletWithdrawn
  "The task that asked was cancelled: ask = the effect whose answering task is to be cancelled."
  (#^ OutletAsk ask))


(defrecord OutletQuiet
  "Every task of the program waits for an answer: seen = the number of answers the program had taken by then (OutletLane.given counts the ones handed over)."
  (#^ int seen))


(defrecord OutletStirred
  "An answer was handed to a program that had been quiet (wakes the firing task so that it holds the clock again).")


(defclass OutletLane []
  "The lane between the firing task and the scheduler on the other thread. It is a resource, so not a value type. messages = what the firing task has not taken yet / armed = the external
   promise the firing task waits on / asks = the crossing effects without an outcome / stop = the promise that cancels the program / stopping = the stop was asked for /
   given, seen = the answers handed to the program and taken by it / stirred = the promise the quiet reporter waits on / ready = a completed promise (outlet-handler asks with it whether the task is cancelled) / closed = the firing task has left.
   holds-clock = whether quiet moments are reported. The lock guards all of them; promises are completed outside it."

  (deff __init__ [self holds-clock]  ; cannot be a defk: initialization of a resource class
    {:pre [(: self OutletLane) (: holds-clock bool)] :post [(: % None)]}
    (setv self.lock (threading.Lock)
          self.holds-clock holds-clock
          self.messages (deque)
          self.armed None
          self.asks (set)
          self.stop None
          self.stopping False
          self.given 0
          self.seen 0
          self.stirred None
          self.ready None
          self.closed False))

  (deff open? [self]  ; cannot be a defk: called by the scheduler's stall check
    {:pre [(: self OutletLane)] :post [(: % bool)]}
    "Whether the firing task still answers (the program's wait for an answer is not a stall while it does)."
    (not self.closed))

  (deff send [self message]  ; cannot be a defk: a synchronous entry used from both threads
    {:pre [(: self OutletLane) (: message (| OutletAsk OutletWithdrawn OutletQuiet OutletStirred ApartDone ApartFailed))] :post [(: % None)]}
    "To leave a message for the firing task and wake it."
    (with [_ self.lock]
      (.append self.messages message)
      (setv armed self.armed
            self.armed None))
    (when (is-not armed None)
      (.complete armed None)))

  (deff take [self]  ; cannot be a defk: a synchronous entry of the firing task
    {:pre [(: self OutletLane)] :post [(: % tuple)]}
    "To take the messages left so far."
    (with [_ self.lock]
      (setv taken (tuple self.messages))
      (.clear self.messages))
    taken)

  (deff arm [self promise]  ; cannot be a defk: a synchronous entry of the firing task
    {:pre [(: self OutletLane) (: promise ExternalPromise)] :post [(: % bool)]}
    "To have promise completed by the next message. False = a message is already there (promise is not used)."
    (with [_ self.lock]
      (when self.messages
        (return False))
      (setv self.armed promise)
      True))

  (deff ask [self asked]  ; cannot be a defk: a synchronous entry of the program's scheduler thread
    {:pre [(: self OutletLane) (: asked OutletAsk)] :post [(: % bool)]}
    "To hand a crossing effect to the firing task. False = the firing task has left."
    (with [_ self.lock]
      (when self.closed
        (return False))
      (.add self.asks asked))
    (.send self asked)
    True)

  (deff settle [self asked outcome]  ; cannot be a defk: a synchronous entry of the answering task
    {:pre [(: self OutletLane) (: asked OutletAsk) (: outcome (| OutletValue OutletError))] :post [(: % None)]}
    "To hand the outcome of a crossing effect to the program (only the first outcome counts)."
    (with [_ self.lock]
      (when (is-not asked.outcome None)
        (return None))
      (setv asked.outcome outcome
            late asked.late)
      (.discard self.asks asked)
      (+= self.given 1))
    (.complete asked.reply None)
    (when (is-not late None)
      (.complete late None))
    (when (and self.holds-clock (not self.closed))
      (.send self (OutletStirred)))
    None)

  (deff withdraw [self asked late]  ; cannot be a defk: a synchronous entry of the program's scheduler thread
    {:pre [(: self OutletLane) (: asked OutletAsk) (: late ExternalPromise)] :post [(: % None)]}
    "To have the answering task of asked cancelled, and late completed once there is an outcome."
    (with [_ self.lock]
      (setv made (is-not asked.outcome None))
      (when (not made)
        (setv asked.late late)))
    (if made
        (.complete late None)
        (.send self (OutletWithdrawn :ask asked)))
    None)

  (deff hang-stirred [self promise]  ; cannot be a defk: a synchronous entry of the program's scheduler thread
    {:pre [(: self OutletLane) (: promise ExternalPromise)] :post [(: % int)]}
    "To have promise completed when the program takes its next answer. Answers the number of answers taken so far."
    (with [_ self.lock]
      (setv self.stirred promise)
      self.seen))

  (deff taken [self]  ; cannot be a defk: a synchronous entry of the program's scheduler thread
    {:pre [(: self OutletLane)] :post [(: % None)]}
    "To note that the program took one answer, so that its next quiet moment is reported."
    (with [_ self.lock]
      (+= self.seen 1)
      (setv stirred self.stirred
            self.stirred None))
    (when (is-not stirred None)
      (.complete stirred None))
    None)

  (deff accept-stop [self promise ready]  ; cannot be a defk: a synchronous entry of the program's scheduler thread
    {:pre [(: self OutletLane) (: promise ExternalPromise) (: ready Promise)] :post [(: % None)]}
    "To hang the promise that cancels the program (completed at once when the stop came first) and keep the completed promise ready."
    (with [_ self.lock]
      (setv self.stop promise
            self.ready ready
            stopping self.stopping))
    (when stopping
      (.complete promise STOPPED))
    None)

  (deff ask-stop [self]  ; cannot be a defk: a synchronous entry of the firing task
    {:pre [(: self OutletLane)] :post [(: % None)]}
    "To cancel the program. It counts as an answer handed over: the program has steps to take."
    (with [_ self.lock]
      (when self.stopping
        (return None))
      (setv self.stopping True
            stop self.stop)
      (+= self.given 1))
    (when (is-not stop None)
      (.complete stop STOPPED))
    None)

  (deff close [self]  ; cannot be a defk: a synchronous entry for when the firing task leaves
    {:pre [(: self OutletLane)] :post [(: % None)]}
    "To answer nothing any more: what is asked and what is still to be asked ends with ApartClosed, and the program is cancelled (nothing is left to do when it has ended)."
    (with [_ self.lock]
      (setv self.closed True
            self.armed None
            asks (tuple self.asks)))
    (for [asked asks]
      (.settle self asked (OutletError :error (ApartClosed "the firing task has left - the lane is closed"))))
    (.ask-stop self)
    None))


;; What the stop promise is completed with (tells the stop apart from the program's answer in the Race).
(val STOPPED (object))


(deff outlet-handler [lane]  ; cannot be a defk: builds a raw handler for the VM on the other thread
  {:pre [(: lane OutletLane)] :post [(: % Callable)]}
  "To build the responder placed right inside the program's scheduler: the scheduler's own effects pass to it, every other effect crosses to the firing task while only the asking task waits."
  (defn crossed [effect k]
    (when (own-scheduler-answers? effect)
      (return (yield (Pass effect k))))
    (setv reply (yield (CreateExternalPromise :source-alive lane.open?))
          cancelled False)
    ;; A cancelled task is cancelled again at each wait, so waiting for the answer would withdraw every effect of its cleanup. Whether it is cancelled is asked with a wait that has
    ;; nothing to wait for; then the answering task is put in the same state (outlet-answered) and this one waits for it shielded: what does not wait is answered, what waits is cancelled again.
    (try
      (yield (Wait lane.ready.future))
      (except [TaskCancelledError]
        (setv cancelled True)))
    (setv asked (OutletAsk (if (isinstance effect RunOutside) effect.program effect) reply cancelled)
          answer (Wait reply.future :priority TaskPriority.IDLE))
    (when (not (.ask lane asked))
      (return (yield (TransferThrow k (ApartClosed "the firing task has left - the lane is closed")))))
    (try
      ;; Parked without shielding a clock: the answer comes from the firing run, not from a thread at work.
      (yield (if cancelled (shielded answer) answer))
      (except [TaskCancelledError]
        ;; The answering task is cancelled too, and this task goes on only when that one has unwound.
        (setv late (yield (CreateExternalPromise :source-alive lane.open?)))
        (.withdraw lane asked late)
        (yield (shielded (Wait late.future :priority TaskPriority.IDLE)))))
    (.taken lane)
    (setv outcome asked.outcome)
    (return (yield (if (isinstance outcome OutletError)
                       (TransferThrow k outcome.error)
                       (Transfer k outcome.value)))))
  (raw-handler crossed))


(defk quiet-reported [lane]
  {:pre [(: lane OutletLane)] :post [(: % None)] :tags {:context "scheduler" :role "foundation"}}
  "To tell the firing task each time the program has nothing left to do but wait for answers. It runs as a daemon at the priority reserved below every priority of the program
   (_QUIET-REPORT-PRIORITY): it is reached only when no other task of the program can take a step, an IDLE one included, and a wait for a thread at work keeps it out (the shield of the
   scheduler's external waits)."
  (while True
    (<- stirred (CreateExternalPromise :source-alive lane.open?))
    (.send lane (OutletQuiet :seen (.hang-stirred lane stirred)))
    (<- (Wait stirred.future :priority TaskPriority.IDLE)))
  None)


(defk outlet-root [lane program]
  {:tp [T] :pre [(: lane OutletLane) (: program (get Program #(T object)))] :post [(: % T)] :tags {:context "scheduler" :role "foundation"}}
  "The root of the program's scheduler: runs the program as a task, and cancels that task when the firing task asks for the stop."
  (<- stop (CreateExternalPromise :source-alive lane.open?))
  (<- ready (CreatePromise))
  (<- (CompletePromise ready None))
  (.accept-stop lane stop ready)
  (when lane.holds-clock
    (<- (Spawn (quiet-reported lane) :priority _QUIET-REPORT-PRIORITY :daemon True)))
  (<- root (Spawn (with-handlers [(outlet-handler lane) try-handler] program)))
  (<- first (Race root stop.future :priority TaskPriority.IDLE))
  (when (is-not first STOPPED)
    (return first))
  (<- (Cancel root))
  (.taken lane)
  (<- answer (Wait root))
  answer)


(deff outlet-thread [lane program]  ; cannot be a defk: the body of the daemon thread (starts a fresh VM from outside the VM)
  {:pre [(: lane OutletLane) (: program Program)] :post [(: % None)]}
  "To run the program under a scheduler of its own in a fresh VM and leave its answer or exception on the lane. The scheduler unwinds the tasks the program left behind before this returns."
  (try
    (setv value (.run (PyVM) (scheduled (outlet-root lane program))))
    (except [error BaseException]
      (.send lane (ApartFailed :error error)))
    (else
      (.send lane (ApartDone :value value))))
  None)


(defk cancelled-here [own]
  {:pre [(: own Promise)] :post [(: % None)] :tags {:context "scheduler" :role "foundation"}}
  "To cancel the task that runs this (own = the promise of its own handle) and go on as a cancelled task: it stays cancelled, so its next unshielded wait raises."
  (<- task Task (Wait own.future))
  (try
    (<- (Cancel task))
    (except [TaskCancelledError]
      None))
  None)


(defk outlet-answered [lane asked own]
  {:pre [(: lane OutletLane) (: asked OutletAsk) (: own Promise)] :post [(: % None)] :tags {:context "scheduler" :role "foundation"}}
  "The task that answers one crossing effect with the handlers of the firing site. own = the promise of this task's handle."
  (try
    (when asked.cancelled
      (<- (cancelled-here own)))
    (<- value (raw-asked asked.effect))
    (except [error Exception]
      (.settle lane asked (OutletError :error error)))
    (else
      (.settle lane asked (OutletValue :value value))))
  None)


(defk outlet-cancelled [lane asked task]
  {:pre [(: lane OutletLane) (: asked OutletAsk) (: task Task)] :post [(: % None)] :tags {:context "scheduler" :role "foundation"}}
  "To cancel an answering task and see that its effect gets an outcome even when the task had not started (then its body never runs)."
  (<- (Cancel task))
  (try
    (<- (Wait task))
    (except [error TaskCancelledError]
      (.settle lane asked (OutletError :error error))))
  None)


(defk outlet-started [lane asked answering]
  {:pre [(: lane OutletLane) (: asked OutletAsk) (: answering dict)] :post [(: % None)] :tags {:context "scheduler" :role "foundation"}}
  "To start the answering task of one crossing effect and keep its handle in answering."
  (<- own Promise (CreatePromise))
  (<- task Task (Spawn (outlet-answered lane asked own) :site (+ "apart:" (. (type asked.effect) __name__))))
  (setv (get answering asked) task)
  (when asked.cancelled
    (<- (CompletePromise own task)))
  None)


(defk outlet-messages [lane quiet thread]
  {:pre [(: lane OutletLane) (: quiet bool) (: thread threading.Thread)] :post [(: % tuple)] :tags {:context "scheduler" :role "foundation"}}
  "To wait for the next messages of the program. While the program may still take a step (quiet = False) the wait shields a virtual clock."
  (val ready (.take lane))
  (when ready
    (return ready))
  (<- promise (CreateExternalPromise :source-alive thread.is-alive))
  (when (.arm lane promise)
    (<- (Wait promise.future :priority (if quiet TaskPriority.IDLE None))))
  (.take lane))


(defk _apart-scheduled [holds-clock program]
  {:tp [T] :pre [(: holds-clock bool) (: program (get Program #(T object)))] :post [(: % T)] :tags {:context "scheduler" :role "foundation"}}
  "To run the program under a scheduler of its own on another thread and answer only the effects that get past it (header note). A scheduled is required outside."
  (val lane (OutletLane holds-clock))
  (val thread (threading.Thread :target (fn [] (outlet-thread lane program)) :name "doeff-apart-scheduled" :daemon True))
  (val answering {})  ; crossing effect without an outcome -> its answering task
  (var seen -1)       ; the answers the program had taken at its last quiet moment (-1 = none reported)
  (var stopped None)  ; the cancellation of this task, once it came
  (var ending None)
  (.start thread)
  (try
    (while (is ending None)
      (var messages #())
      (try
        ;; Without the clock to hold, the program never shields it.
        (val waiting (outlet-messages lane (or (not holds-clock) (= seen lane.given)) thread))
        (<- arrived tuple (if (is stopped None) waiting (shielded waiting)))
        (:= messages arrived)
        (except [cancelled TaskCancelledError]
          (:= stopped cancelled)
          (.ask-stop lane)))
      (for [message messages]
        (match message
          (OutletAsk) (<- (outlet-started lane message answering))
          (OutletWithdrawn :ask ask) (when (in ask answering)  ; not there = its outcome came before the withdrawal
                                       (<- (Spawn (outlet-cancelled lane ask (get answering ask)) :site "apart:withdrawn")))
          (OutletQuiet :seen at) (:= seen at)
          (OutletStirred) None
          (| (ApartDone) (ApartFailed)) (:= ending message)))
      (for [asked (tuple answering)]
        (when (is-not asked.outcome None)
          (del (get answering asked)))))
    ;; What a daemon of the program still asked for has no one to take it.
    (for [task (.values answering)]
      (<- (Cancel task)))
    (finally
      (.close lane)))
  (when (and (isinstance ending ApartFailed) (or (is stopped None) (not (isinstance ending.error TaskCancelledError))))
    (raise ending.error))
  (when (is-not stopped None)
    (raise stopped))
  ending.value)


;; The declaration of doeff-effect-analyzer's __doeff_handles__ / __doeff_effects__ / __doeff_body_effects__, in one place for the factory and the handler it returns (as the factories of http_handlers do):
;; the effect it answers; the effects its answering clause emits (it runs the carried program where it is applied and emits nothing itself); the effects the loop of _apart-scheduled performs around the
;; program whether or not the program ever performs RunOutside (so a scheduled is required outside).
(setv APART-SCHEDULED-HANDLES #(RunOutside)
      APART-SCHEDULED-EFFECTS #()
      APART-SCHEDULED-BODY-EFFECTS #(CreateExternalPromise CreatePromise CompletePromise Wait Spawn Cancel ShieldEnter ShieldExit))


;; A factory that returns a handler (its return type is annotated like http-production-handler's: ProgramHandler is a Protocol, which a contract cannot check at run time).
(defn #^ ProgramHandler run-apart-scheduled [#^ bool [holds-virtual-clock False]]
  "To make a handler that runs a program under a scheduler of its own on another thread: ((run-apart-scheduled) program). Its tasks and the effects its own handlers answer stay there; only the
   effects that get past them are answered at the site where it is applied (header note). holds-virtual-clock = True under a virtual clock."
  (setv applied (_ApartHandler _apart-scheduled holds-virtual-clock)
        applied.__doeff_handles__ APART-SCHEDULED-HANDLES
        applied.__doeff_effects__ APART-SCHEDULED-EFFECTS
        applied.__doeff_body_effects__ APART-SCHEDULED-BODY-EFFECTS)
  applied)

(setv run-apart-scheduled.__doeff_handles__ APART-SCHEDULED-HANDLES
      run-apart-scheduled.__doeff_effects__ APART-SCHEDULED-EFFECTS
      run-apart-scheduled.__doeff_body_effects__ APART-SCHEDULED-BODY-EFFECTS)
