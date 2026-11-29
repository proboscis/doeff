;; task の今の使いと山を、木の rss の和でなく job の名の子 cgroup の anon + shmem で数える(worker/core/memory_rules の頭の註の task の今の
;; 使いの数え — 2026-11-30)。
;;
;; 実例: 本番の test_changed.sh の task(2026-11-30 01:46 JST)で、待ちの子から分かれた入口 B は rss 685〜702 MiB・PSS 142〜145 MiB
;; (読み込んだ module と heap の頁を待ちの子と copy-on-write で分け合う)。見張りは task の木の rss の和を今の使いと山にしたので、木の
;; rss の和は PSS の和の約 3.1 倍(955/304・799/181 MiB)になり、heartbeat の taskMemoryMiB・taskPeakMiB と coordinator の学ぶ要りを
;; 押し上げた。cgroup は頁を最初に触った cgroup に課金するので、job の子の memory.stat の anon + shmem は B が書いて写した頁だけを数える。
;;   - 子 cgroup に置いた task/1(A 13 MiB → B rss 700 MiB → 命令 50 MiB)の今の使いと山は、子の anon 100 MiB + shmem 5 MiB = 105 MiB
;;     (前の形では木の rss の和 763 MiB で赤)。
;;   - 子の無い task/2(shim → 本体)は木の rss の和のまま数え、heartbeat が欄 taskMemoryByTreeRss で名指す。
;;   - memory.stat を読めない子・anon の行の無い綴りは木の rss の和に戻る(数えを落とさない)。
(require doeff-hy.macros [deftest defk defhandler <- val var])
(val MODULE-TAGS {:context "doeff-cluster-test" :role "test"})
(import doeff [with-handlers])
(import doeff_core_effects [SlogEffect])
(import doeff_core_effects [state])
(import doeff_core_effects [MemoryFile MemoryFiles])
(import doeff_core_effects [memory-file-handler])
(import doeff_core_effects [ProcRow])
(import doeff_core_effects [scripted-proc-table-handler])
(import doeff_time [DelayEffect SimClock sim-time-handler])
(import doeff_cluster [now-epoch-ms])
(import doeff_cluster [ObserveJobRoots])
(import doeff_cluster._worker.core.memory_rules [JobRoot JobUse MIB charged-bytes-of charged-uses])
(import doeff_cluster._worker.core.load_rules [MachineLoad task-uses-of])
(import doeff_cluster._worker.protocol.heartbeat [measured-json])
(import doeff_cluster._worker.protocol.memory_watch [MemoryWatchSettings MemoryCell memory-watch-loop])

(val GROUP "/sys/fs/cgroup/jobs/task-1")
;; 子 cgroup の memory.stat(file = page cache は数えない・anon 100 MiB・shmem 5 MiB)。
(val STAT (.format "anon {}\nfile {}\nkernel {}\nshmem {}\n" (* 100 MIB) (* 900 MIB) (* 3 MIB) (* 5 MIB)))


(defk row [pid ppid mib comm]
  {:pre [(: pid int) (: ppid int) (: mib int) (: comm str)] :post [(: % ProcRow)] :tags {:context "doeff-cluster-test" :role "judgment"}}
  "台本の表の 1 行を作るため(起動の刻は pid と同じ値)。"
  (ProcRow :pid pid :ppid ppid :start-ticks pid :rss-bytes (* mib MIB) :comm comm))


(defk task-rows []
  {:pre [] :post [(: % tuple)] :tags {:context "doeff-cluster-test" :role "judgment"}}
  "台本の表: task/1 = 待ちの子から分けた A 20(見張り 13 MiB)→ B 21(rss 700 MiB — 待ちの子と分け合う頁)→ 命令 22(50 MiB)、task/2 =
   shim 30(10 MiB)→ 本体 31(700 MiB)。"
  (<- tini ProcRow (row 1 0 1 "tini"))
  (<- watch ProcRow (row 20 1 13 "python"))
  (<- entry ProcRow (row 21 20 700 "python"))
  (<- command ProcRow (row 22 21 50 "git"))
  (<- shim ProcRow (row 30 1 10 "python"))
  (<- body ProcRow (row 31 30 700 "python"))
  #(tini watch entry command shim body))


(defk node-files [stat]
  {:pre [(: stat (| str None))] :post [(: % MemoryFiles)] :tags {:context "doeff-cluster-test" :role "judgment"}}
  "機体 32 GiB・空き 20 GiB の /proc/meminfo と、PSI・container の memory と、task/1 の子 cgroup の memory.stat(stat — None = 置かない)。"
  (val meminfo (.format "MemTotal:       {} kB\nMemFree:        1024 kB\nMemAvailable:   {} kB\n" (* 32 1024 1024) (* 20 1024 1024)))
  (val pressure "some avg10=1.50 avg60=1.00 avg300=0.50 total=1\nfull avg10=0.50 avg60=0.20 avg300=0.10 total=2\n")
  (MemoryFiles :dirs #("/proc" "/proc/pressure" "/sys" "/sys/fs" "/sys/fs/cgroup" "/sys/fs/cgroup/jobs" GROUP)
               :files (+ #((MemoryFile :path "/proc/meminfo" :content (.encode meminfo))
                           (MemoryFile :path "/proc/pressure/memory" :content (.encode pressure))
                           (MemoryFile :path "/sys/fs/cgroup/memory.current" :content (.encode (str (* 4 1024 MIB))))
                           (MemoryFile :path "/sys/fs/cgroup/memory.peak" :content (.encode (str (* 5 1024 MIB)))))
                         (if (is stat None) #() #((MemoryFile :path (+ GROUP "/memory.stat") :content (.encode stat)))))))


(defhandler task-world [#^ MemoryCell cell #^ int run-until-ms]
  "見張りの外側の偽の世界: job の根は task/1(job の名の子 cgroup に置いた)と task/2(子に置いていない)。仮想時計の Delay を数え、
   run-until-ms 以後の待ちで見張りに止めの合図を出す。log の行は捨てる。"
  {:tags {:context "doeff-cluster-test" :role "foundation"}}
  ;; 引数に残す理由: 止めの合図を出す入れ物と見張りを止める刻は検ごとに決める台本の値(Ask で読む設定ではない)。
  (ObserveJobRoots []
    (resume #((JobRoot :name "task/1" :pid 20 :group GROUP) (JobRoot :name "task/2" :pid 30))))
  (SlogEffect []
    ;; 見張りの 1 回の失敗(例外を 1 行にして次の回へ進む)は検を落とす — 黙って数えない回を通さない。
    (when (in "失敗" effect.msg)
      (raise (AssertionError (.format "{}: {}" effect.msg (dict effect.kwargs)))))
    (resume None))
  (DelayEffect []
    (<- now int (now-epoch-ms))
    (when (>= now run-until-ms)
      (setv cell.closing True))
    (reperform effect)))


(defk watched-cell [stat meminfo-path]
  {:pre [(: stat (| str None)) (: meminfo-path (| str None))] :post [(: % MemoryCell)] :tags {:context "doeff-cluster-test" :role "program"}}
  "本物の見張りを偽の世界と仮想時計の下で 3 回ほど回し、入れ物を返すため(meminfo-path が None = 数えだけの回)。"
  (val cell (MemoryCell))
  (<- rows tuple (task-rows))
  (<- files MemoryFiles (node-files stat))
  (<- (with-handlers [(state) (sim-time-handler :clock (SimClock)) (memory-file-handler files) (scripted-proc-table-handler rows)
                      (task-world cell 11000)]
        (memory-watch-loop (MemoryWatchSettings :meminfo-path meminfo-path) cell)))
  cell)


(defk mib-by-job [uses]
  {:pre [(: uses tuple)] :post [(: % dict)] :tags {:context "doeff-cluster-test" :role "judgment"}}
  "job ごとの memory(JobUse の列)を job の名 → #(MiB 子 cgroup で数えたか) にするため。"
  (dfor u uses u.job #((// u.bytes MIB) u.charged)))


(deftest test-a-task-in-its-own-cgroup-is-counted-by-anon-and-shmem-not-by-the-shared-pages-of-its-tree
  ;; 失敗ケース: 前の形では task/1 は木の rss の和 13 + 700 + 50 = 763 MiB(B の 700 MiB の大半は待ちの子と分け合う頁)。
  (<- cell MemoryCell (watched-cell STAT "/proc/meminfo"))
  (<- uses dict (mib-by-job cell.eviction.uses))
  (assert (= uses {"task/1" #(105 True) "task/2" #(710 False)}) uses)
  ;; 山(heartbeat の taskPeakMiB)も同じ数えの走り出しからの最大。
  (<- peaks dict (dfor u cell.eviction.peaks u.job (// u.bytes MIB)))
  (assert (= peaks {"task/1" 105 "task/2" 710}) peaks)
  ;; heartbeat: taskMemoryMiB は同じ値、子の無い task だけを taskMemoryByTreeRss で名指す。
  (<- told tuple (task-uses-of cell.eviction.uses cell.eviction.uses-at-ms cell.eviction.uses-at-ms))
  (val load (MachineLoad :at-ms 0 :cpus 4 :cpu-busy 0.1 :memory-total-mib 32768 :memory-available-mib 20480
                         :cpu-some-avg10 0.0 :cpu-full-avg10 None :memory-some-avg10 0.0 :memory-full-avg10 None :task-uses told))
  (<- measured dict (measured-json load))
  (assert (= (get measured "taskMemoryMiB") {"1" 105 "2" 710}) measured)
  (assert (= (get measured "taskMemoryByTreeRss") ["2"]) measured))


(deftest test-the-counting-only-round-also-counts-a-task-by-its-cgroup
  ;; /proc/meminfo の無い機体(数えだけの回)も同じ数え(子の memory.stat を読める機体なら)。
  (<- cell MemoryCell (watched-cell STAT None))
  (<- uses dict (mib-by-job cell.eviction.uses))
  (assert (= uses {"task/1" #(105 True) "task/2" #(710 False)}) uses))


(deftest test-an-unreadable-memory-stat-falls-back-to-the-tree-rss
  ;; 子の memory.stat が無い(読めない)時は木の rss の和に戻り、名指される。
  (<- cell MemoryCell (watched-cell None "/proc/meminfo"))
  (<- uses dict (mib-by-job cell.eviction.uses))
  (assert (= uses {"task/1" #(763 False) "task/2" #(710 False)}) uses)
  (val load (MachineLoad :at-ms 0 :cpus 4 :cpu-busy 0.1 :memory-total-mib 32768 :memory-available-mib 20480
                         :cpu-some-avg10 0.0 :cpu-full-avg10 None :memory-some-avg10 0.0 :memory-full-avg10 None
                         :task-uses (! (task-uses-of cell.eviction.uses cell.eviction.uses-at-ms cell.eviction.uses-at-ms))))
  (<- measured dict (measured-json load))
  (assert (= (sorted (get measured "taskMemoryByTreeRss")) ["1" "2"]) measured))


(deftest test-the-memory-stat-reading-takes-anon-and-shmem-only
  (<- whole (| int None) (charged-bytes-of STAT))
  (assert (= whole (* 105 MIB)) whole)
  ;; shmem の行の無い kernel は anon だけ・anon の行の無い綴りと読めない file は None(呼び手が木の rss に戻る)。
  (<- anon-only (| int None) (charged-bytes-of (.format "anon {}\nfile 7\n" (* 3 MIB))))
  (<- no-anon (| int None) (charged-bytes-of "file 7\nshmem 9\n"))
  (<- unread (| int None) (charged-bytes-of None))
  (<- garbled (| int None) (charged-bytes-of "anon many\n"))
  (assert (= #(anon-only no-anon unread garbled) #((* 3 MIB) None None None))))


(deftest test-only-the-jobs-read-from-a-cgroup-are-replaced-and-the-order-is-by-size
  (val uses #((JobUse :job "task/a" :pid 1 :bytes (* 900 MIB) :processes 3) (JobUse :job "task/b" :pid 2 :bytes (* 400 MIB) :processes 2)))
  (<- replaced tuple (charged-uses uses {#("task/a" 1) (* 120 MIB) #("task/a" 99) (* 1 MIB)}))
  (assert (= (tuple (gfor u replaced #(u.job (// u.bytes MIB) u.charged u.processes)))
             #(#("task/b" 400 False 2) #("task/a" 120 True 3)))
          replaced))
