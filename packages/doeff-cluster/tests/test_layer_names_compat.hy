;; 層の名(turns・tasks・local-cmds)と旧名からの読み替え(layer_names.hy — 外す期日 2026-12-15)の検(card ki-1ebdda91992f)。
(require doeff-hy.macros [deftest <- val])
(import doeff_cluster._shared.core.layer_names [TURNS-LAYER TASKS-LAYER LOCAL-CMDS-LAYER LEGACY-LAYER-ALIASES
                                                TURNS-CEILING-VAR TURNS-CEILING-CHILD-VAR TURNS-KEPT-FILE-VAR TURNS-KEPT-FILE-CHILD-VAR
                                                TASKS-CEILING-VAR TASK-CGROUP-VAR LEGACY-CHILD-ENV-ALIASES
                                                canonical-layer layer-counterpart env-value-of layout-matched-layer])
(import doeff_cluster._shared.intent.compartment_model [HeldCompartment])
(import doeff_cluster._shared.core.compartment_rules [held-limit-bytes])
(import doeff_cluster._worker.entry.main [cli-layer-settings-of cli-layer-cpu-pressure cli-ceiling-environ])


(val OLD-TURNS (next (gfor #(old new) (.items LEGACY-LAYER-ALIASES) :if (= new TURNS-LAYER) old)))
(val OLD-TASKS (next (gfor #(old new) (.items LEGACY-LAYER-ALIASES) :if (= new TASKS-LAYER) old)))
(val OLD-CMDS (next (gfor #(old new) (.items LEGACY-LAYER-ALIASES) :if (= new LOCAL-CMDS-LAYER) old)))


(deftest test-new-and-legacy-layer-names-resolve-to-canonical
  (<- c-turns str (canonical-layer OLD-TURNS))
  (<- c-tasks str (canonical-layer OLD-TASKS))
  (<- c-cmds str (canonical-layer OLD-CMDS))
  (assert (= #(c-turns c-tasks c-cmds) #(TURNS-LAYER TASKS-LAYER LOCAL-CMDS-LAYER)))
  (<- pair (| str None) (layer-counterpart TURNS-LAYER))
  (assert (= pair OLD-TURNS))
  (<- held-new (| int None) (held-limit-bytes #((HeldCompartment :use "hosted" :layer TURNS-LAYER :memory-mib 1024 :memory-limit-mib 2048 :cpu-millis 0)) OLD-TURNS))
  (<- held-old (| int None) (held-limit-bytes #((HeldCompartment :use "hosted" :layer OLD-TURNS :memory-mib 1024 :memory-limit-mib 2048 :cpu-millis 0)) TURNS-LAYER))
  (assert (= held-new held-old (* 2048 1024 1024))))


(deftest test-worker-boot-accepts-both-new-and-legacy-layer-and-env-names
  (val new-layout f"worker:cpu.weight=1000 services:cpu.weight=1000 {TASKS-LAYER}:memory.max=5120M {TURNS-LAYER}:memory.max=16384M {LOCAL-CMDS-LAYER}:memory.max=4096M")
  (val old-layout f"worker:cpu.weight=1000 services:cpu.weight=1000 {OLD-TASKS}:memory.max=5120M {OLD-TURNS}:memory.max=16384M {OLD-CMDS}:memory.max=4096M")
  (val new-env {TURNS-CEILING-VAR "16G" TURNS-KEPT-FILE-VAR "/tmp/turns-kept" "WORKER_CGROUP_LAYOUT" new-layout "DOEFF_WORKER_CGROUP_DIR" "/cg"})
  (val old-env {"WORKER_CLI_LAYER_CEILING" "16G" "WORKER_CLI_KEPT_FILE" "/tmp/old-kept" "WORKER_CGROUP_LAYOUT" old-layout "DOEFF_WORKER_CGROUP_DIR" "/cg"})
  (<- s-new (cli-layer-settings-of new-env "/cg" new-layout TASKS-LAYER))
  (<- s-old (cli-layer-settings-of old-env "/cg" old-layout OLD-TASKS))
  (assert (= s-new.dir f"/cg/{TURNS-LAYER}") s-new)
  (assert (= s-old.dir f"/cg/{OLD-TURNS}") s-old)
  (<- p-new (| str None) (cli-layer-cpu-pressure new-env))
  (<- p-old (| str None) (cli-layer-cpu-pressure old-env))
  (assert (= p-new f"/cg/{TURNS-LAYER}/cpu.pressure"))
  (assert (= p-old f"/cg/{OLD-TURNS}/cpu.pressure"))
  (<- child-env dict (cli-ceiling-environ new-env))
  (assert (= (.get child-env TURNS-CEILING-CHILD-VAR) (str (* 16 1024 1024 1024))))
  (assert (= (.get child-env (get LEGACY-CHILD-ENV-ALIASES TURNS-CEILING-CHILD-VAR)) (str (* 16 1024 1024 1024))))
  (assert (= (.get child-env TURNS-KEPT-FILE-CHILD-VAR) "/tmp/turns-kept"))
  (assert (= (.get child-env (get LEGACY-CHILD-ENV-ALIASES TURNS-KEPT-FILE-CHILD-VAR)) "/tmp/turns-kept")))
