;;; Executable ADR: when a worker swaps its generation (the keeper of deploy/boot.sh starts the worker process of a new doeff version
;;; inside the same container), the new generation takes over the running processes of the resident jobs whose declaration did not
;;; change, instead of starting a second copy of each and retiring the old one. The process of a job outlives the worker generation that
;;; started it; only the supervisor changes.
;;;
;;; Situation (2026-11-19): a generation swap changes only the supervising code; the jobs' declarations and versions stay. Yet the job
;;; process is tied to the worker process that started it: the shim reads the worker's stdin pipe and stops the job at its end of file
;;; (worker/entry/shim.py (b)), the child is started WITH-STARTER (the lifeline TERMs its group when the worker ends), the worker keeps its
;;; job table only in memory, and the coordinator clears a handover only when the new generation reports its own Ready process for each
;;; handoff job (cluster_policy handover-blockers). So every swap started one more copy of every handoff job next to the old one, held
;;; both until the new one was Ready, and kept recreate jobs running in the old generation until the new one restarted them. On one
;;; machine (node-a) the services layer held 14.9 GiB anon with 17.5 GiB free, so a swap would have left 2-3 GiB; the swap was held, and
;;; four days earlier a handover had stood still for 45 minutes. A cap on the copies overlapping at once keeps the doubling per job and
;;; lengthens the swap with the number of jobs, so it is not taken.
;;;
;;; The generations of one worker are processes of one container (deploy/boot.sh, the keeper: --overlaps-elder), so they share the pid
;;; namespace and the cgroup tree; the hosted processes already outlive a generation and are read back by the next one through a record
;;; of pid and start ticks (worker/protocol/hosted_host). This record extends that form to the resident jobs.
;;;
;;; Standards compared (照らした標準):
;;;   - containerd and containerd-shim: the shim owns the container's process and serves a socket; containerd reconnects after its own
;;;     restart, finding the shims from their state dir. Taken: the watcher is the shim, the record is the state dir, the owner socket is
;;;     the reconnect point (R1-R3).
;;;   - systemd daemon-reexec: systemd replaces itself while units keep running, passing its state across exec. Not taken as the form: a
;;;     generation is a separate process so that a version that fails is rejected without touching the running one (deploy/boot.sh 3.);
;;;     its idea, that the supervisor is replaced and the supervised are not, is the law a-swap-keeps-each-job-process.
;;;   - kubelet restart: containers keep running and kubelet reads their state back from the runtime. The same split: the reader of state
;;;     (the new generation) never restarts what it finds alive.
;;;   - fd passing of the stdin pipe between generations (SCM_RIGHTS): not taken — every transfer needs both generations up and a crash
;;;     between the two loses the pipe and with it the job.
;;;
;;; Rollback: revert the commit that added this ADR. Until the adoption lands nothing changes; afterwards, starting the worker with
;;; --no-job-adoption returns to starting a copy per generation (the watcher keeps its stdin path, and the records are ignored).

(require doeff-adr.macros [defadr rule law])
(import doeff-adr.macros [fact interpretation counterexample])
(require doeff-hy.macros [deftest val])


;; Every kind of job process a generation swap meets, whether the new generation adopts it, and what happens otherwise (R6). None of them
;; falls silently to a second copy: an adoptable kind is adopted, and the others either never had two copies or are named in the log line
;; worker: job-not-adopted and the job's status row. Row: #(kind outcome what-happens-instead).
(val SWAP-KINDS
  #(#("a resident job (handoff or recreate) whose spec hash and placement are unchanged, started by a generation that writes the record"
      "adopted" "-")
    #("a resident job whose declaration changed with the swap (a new version, a new environ)"
      "not adopted" "the version change path of the handoff or recreate declaration, unchanged - out of this record")
    #("a resident job started by a worker version before this record (no record, no owner socket)"
      "not adopted" "the copy path of before, once per machine at the first swap onto this version; the retiring generation names it with reason unowned")
    #("a resident job whose watcher has ended, whose record is unreadable, or whose pid and start ticks no longer match"
      "not adopted" "the new generation starts the job afresh (there is no live process, so no second copy); the taking generation names the refused take with reason refused")
    #("a resident job whose watcher refuses the take because a stop of it has begun"
      "not adopted" "the stop finishes under the old generation and the new one starts the job after it; the taking generation names it with reason refused")
    #("a detached task (once)"
      "not adopted" "the old generation runs it to its end and the new generation never starts it (a task row names the generation that runs it), so no second copy exists")
    #("a task Pod (ADR-DOE-CLUSTER-006)"
      "not adopted" "ADR-DOE-CLUSTER-006 R6: a task Pod never outlives its owner process")
    #("a hosted process (worker/protocol/hosted_host)"
      "already adopted" "the hosted record, unchanged")
    #("any job when the old generation ends without a swap (a crash, kill -9, an OOM kill of the worker)"
      "not adopted" "the watcher's path for a vanished worker, unchanged: TERM, grace, cleanup - the coordinator's reassignment window is not lengthened")))

(val SWAP-OUTCOMES (frozenset #("adopted" "not adopted" "already adopted")))


(defadr ADR-DOE-CLUSTER-007
  :title "A new worker generation adopts the running processes of the resident jobs whose spec hash and placement are unchanged: each job's watcher (the shim, or the watch of a warm fork) is started to outlive its starter and listens on an owner socket of its own besides the starter's pipe; the worker writes a record of the watcher's pid, start ticks, instance, attempt, spec hash and placement; the new generation reads the records of its worker name, connects, takes the watcher over, and reports the same process with the same instance; the old generation drops a taken job without a signal; a job process therefore has one copy through a swap, and the kinds that cannot be adopted are listed and named"
  :status "proposed"
  :scope ["packages/doeff-cluster/src/doeff_cluster/_worker/entry/shim.py"
          "packages/doeff-core-effects/doeff_core_effects/_warm_effects.hy"
          "packages/doeff-core-effects/doeff_core_effects/_os_warm_process.hy"
          "packages/doeff-cluster/src/doeff_cluster/_worker/entry/warm_watch.py"
          "packages/doeff-cluster/src/doeff_cluster/_worker/entry/warm_child.py"
          "packages/doeff-cluster/src/doeff_cluster/_worker/protocol/process_host.hy"
          "packages/doeff-cluster/src/doeff_cluster/_worker/core/launch.hy"
          "packages/doeff-cluster/src/doeff_cluster/_worker/core/job_owners.hy"
          "packages/doeff-cluster/src/doeff_cluster/_sim/local.hy"
          "packages/doeff-cluster/src/doeff_cluster/_sim/child_processes.hy"
          "docs/adr/defadr_doeff_cluster_007_a_new_worker_generation_adopts_running_jobs.hy"]
  :problem
    [(fact
       "The shim reads the worker's stdin pipe and takes the end of file as the worker's end: it sends TERM to the job group, or with --orphan-seconds relays a retirement notice and sends TERM after those seconds. A warm fork's watch holds the same kind of pipe (holdInput). No other line reaches a running job, so a job cannot be handed to another worker process."
       :evidence "packages/doeff-cluster/src/doeff_cluster/_worker/entry/shim.py lines 11-16, 319-340; worker/protocol/process_host.hy 627-647 (origin/main 3c0dc8ace)")
     (fact
       "The worker starts the shim with StartProcess and no lifetime, that is WITH-STARTER: the lifeline TERMs the child's group when the worker process ends, whatever the shim's own flags say."
       :evidence "worker/protocol/process_host.hy 646-647; doeff-core-effects _process_effects.hy 117-120")
     (fact
       "The worker's job table lives only in its memory; no record of a job's pid is written. The hosted processes write one (pid and start ticks) and the next generation reads it back."
       :evidence "worker/protocol/hosted_host.hy lines 7-21")
     (fact
       "The coordinator clears a generation's handover for a handoff job only when the Ready instance is in the current generation's own status rows, and counts a readiness report only when worker, instance, attempt, spec hash and placement match the process the worker reports. The instance is per process (attempt and a hash of the starter's pid, start time and name), not per generation."
       :evidence "coordinator/core/cluster_policy.hy 3369-3398; coordinator/core/resource_policy.hy 229-238; worker/protocol/process_host.hy 12 and 355")
     (fact
       "Measured 2026-11-19 on one machine: services layer 14.9 GiB anon, 17.5 GiB free; a swap that doubles every handoff job leaves 2-3 GiB, and the swap was held. 2026-11-15: a handover stood still 45 minutes."
       :evidence "a resource observation of the machine taken before the swap was applied")]
  :context
    [(interpretation
       "The generations of one worker share a container: the keeper starts the new generation as a process next to the old one (deploy/boot.sh 73-97). A process can therefore be supervised by a sibling process; nothing needs to cross a Pod.")
     (interpretation
       "A cap on the copies a swap overlaps at once is not taken: each job is still held twice for its overlap and the swap lengthens with the number of jobs. Raising the services layer's limit is not taken: it moves the doubling into room other work needs. Both are out of this record.")
     (interpretation
       "Only a live handover is adopted: the old generation still runs when the new one takes. When a worker ends without a swap the watcher stops the job as today, so the coordinator's reassignment window (C4 timing-outlasts-the-self-stop) still bounds how long an unowned job may run.")]
  :decision
    [(rule R1 "Watcher: a resident job's watcher (shim.py, and warm_watch.py through the same shim_code) is started with ChildLifetime OUTLIVES-STARTER and with --owner-socket <path>: it listens there (umask 077) besides its stdin. The owner is the last party that took it: the stdin pipe at start, then the input pipe of each generation that takes it — the taker (doeff-core-effects TakeWarmChild, only while the pair of pid and start ticks runs) sends the line take <generation> with the read end of a new pipe attached (fd passing, as a warm fork's hold-input request), the watcher answers took and reads that pipe from then on, and the taker holds the write end as it holds a warm fork's input. Lines and end of file from a superseded owner are ignored; the previous owner learns of the take from the record (R4). Owner lines are those of the pipe today (retirement notices). End of file from the current owner takes the path for a vanished worker unchanged (TERM, grace, cleanup, or the orphan wait of --orphan-seconds). The watcher writes the job's exit code to the record's exit path by replacement before it exits (the warm fork's watch already does).")
     (rule R2 "Record: right after a resident job starts, the worker writes <work root>/job-owners/<worker name>/<instance>.json by replacement: job name, instance, attempt, spec hash, revision, placement, the watcher's pid and start ticks, the owner socket, the log path, the exit path, and the owner generation. The dir lies outside every generation dir, so the keeper's removal of a generation dir does not remove it; the record and the socket are removed when the job is reaped. The socket path stays within 107 bytes.")
     (rule R3 "Adoption: on every round a generation reads the records of its worker name. A record is adopted when its watcher lives (the process table has its pid with its start ticks), its job is in this generation's heartbeat reply with the same spec hash and placement, the generation does not hold it, and the watcher answers the take. The adopted job enters the process table as a non-child view (the start ticks and the exit path, as a warm fork's view) with the record's instance and attempt, and the generation writes itself as the record's owner. A generation never starts a job it holds by adoption, and does not start a job with a live record it has not yet tried to take.")
     (rule R4 "Release: a generation that reads taken from a watcher, or a record whose owner is another, newer generation, drops the job from its table without a signal and stops reporting it; its drain does not wait for it and its stops never reach it. Signals go to a watcher only from its owner and only after the start ticks match.")
     (rule R5 "Coordinator: nothing changes. The new generation reports the adopted process with its instance, attempt, spec hash and placement, so handover-blockers finds the Ready instance in the current generation's rows and the readiness reports keep matching. An adopted recreate job is running, a settled phase. The old generation no longer reports a taken job, so its superseded run shrinks to nothing.")
     (rule R6 "Kinds: SWAP-KINDS in this file lists every kind of job process a swap meets and what happens to it. A kind not adopted either never had two copies or is named: the generation that becomes retired logs once per process worker: job-not-adopted job= reason=unowned for each resident process it holds without a record, and the taking generation logs reason=refused for a take the watcher did not accept. Starting the worker with --no-job-adoption names every job with reason disabled.")
     (rule R7 "Simulation (not yet built; until it is, the simulator still swaps with copies and the tests below run against real processes): the local simulator is to keep one process table per simulated machine across generations (the generations of one SimWorker share it, as the container does), run the same records, takes and releases, so that its RollWorker swaps without copies.")]
  :laws
    [(law a-swap-keeps-each-job-process
       :statement "for_all worker w and resident job j running on w with spec hash h and placement p when a new generation g' of w starts, where the reply to g' names j with h and p: after the handover the process of j is the same (pid and start ticks) ∧ g' reports j running with the same instance ∧ g' supervises it (its signals reach j)"
       :counterexamples
         [(counterexample "The swap starts a second copy and retires the first - a swap of every handoff job leaves 2-3 GiB (2026-11-19)")
          (counterexample "The new generation adopts while the old one keeps signalling - the old one's drain stops a job the new one reports running")]
       :enforced-by ["packages/doeff-cluster/tests/test_worker_swap_adopts_running_jobs.hy::test-a-swap-of-a-worker-with-ten-handoff-jobs-keeps-each-pid"
                     "packages/doeff-cluster/tests/test_worker_swap_adopts_running_jobs.hy::test-a-job-taken-by-the-next-generation-leaves-the-old-generation-without-a-signal"
                     "packages/doeff-cluster/tests/test_worker_swap_adopts_running_jobs.hy::test-a-job-whose-declaration-changed-is-not-adopted"]
       :wiring "Wired (2026-12-01): the shim path with real processes; a warm fork's watch carries the owner socket in its plan (test_shim_owner_socket.py::test_the_watch_plan_of_a_warm_fork_carries_the_owner_socket) and serves it through the same shim_code")
     (law a-job-has-one-process-through-a-swap
       :statement "for_all swap of worker w and job j adopted by it: at no time do two processes of j run ∧ the peak of w's memory use during the swap ≤ 1.1 × its use before the swap"
       :counterexamples
         [(counterexample "Capping the copies a swap overlaps - each job still has two processes during its overlap")]
       :enforced-by ["packages/doeff-cluster/tests/test_worker_swap_adopts_running_jobs.hy::test-a-swap-of-a-worker-with-ten-handoff-jobs-keeps-each-pid"]
       :wiring "Wired (2026-12-01) for the shim path: the process trees of the jobs keep their count and their RSS sum stays within 1.1 times")
     (law an-unadopted-job-is-named
       :statement "for_all swap and resident job j not adopted by the new generation: j's kind is in SWAP-KINDS ∧ (j never had two processes ∨ the worker logged worker: job-not-adopted with j and the reason)"
       :counterexamples
         [(counterexample "A record that cannot be read falls to a second copy with no trace - the doubling returns unseen")]
       :enforced-by ["docs/adr/defadr_doeff_cluster_007_a_new_worker_generation_adopts_running_jobs.hy::test-adr-doe-cluster-007-every-kind-has-an-outcome"
                     "packages/doeff-cluster/tests/test_worker_swap_adopts_running_jobs.hy::test-a-job-without-a-record-is-named-when-its-generation-retires"]
       :wiring "Wired (2026-12-01)")
     (law a-vanished-owner-still-stops-the-job
       :statement "for_all watcher s whose current owner ends without a take: s stops its job with the grace and cleanup it uses today ∧ no lines of a superseded owner change s"
       :counterexamples
         [(counterexample "Waiting for a new owner after any end of file - a crashed worker's jobs outlive the coordinator's reassignment and run twice on two machines")]
       :enforced-by ["packages/doeff-cluster/tests/test_shim_owner_socket.py::test_the_end_of_the_current_owner_stops_the_job"
                     "packages/doeff-cluster/tests/test_shim_owner_socket.py::test_a_superseded_owner_is_ignored"]
       :wiring "Wired (2026-12-01)")]
  :enforcement
    [(deftest test-adr-doe-cluster-007-every-kind-has-an-outcome
       ;; Every row names a kind, a known outcome and what happens instead (R6); only the adopted rows have nothing instead.
       (for [row SWAP-KINDS]
         (assert (= (len row) 3) row)
         (assert (in (get row 1) SWAP-OUTCOMES) row)
         (assert (= (= (get row 1) "adopted") (= (get row 2) "-")) row))
       (assert (= (len (frozenset (gfor row SWAP-KINDS (get row 0)))) (len SWAP-KINDS))))]
  :plans [])
