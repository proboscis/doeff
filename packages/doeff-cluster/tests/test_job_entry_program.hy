;; 子 process の入口 job_entry(ADR-DOE-CLUSTER-001 R1・R2・改訂 1 の F — 2026-09-27)。本物の入口を subprocess で起こす。
;;
;; - service は Program の file(worker が /programs/<sha> から取った JSON {"blob" "versions"})を解いて (run program) するだけ。既定の
;;   handler を 1 つも足さない: 自分で handler を並べた Program は走り、並べない Program の effect は答えが無く 0 以外で終わる。
;; - 版の食い違いは最初の段で確かめる: この検の process(= declare と同じ venv)で詰めた Program を子が解ける。versions を書き換えた file・
;;   file の無い時は解かずに理由つきで止まる(service は 3・probe は 1)。
;; - 旧い引数(--factory・--env・--config — 計画 2.8 の入口 13・task の --blob・--versions)は argparse の error。再生の道具(入口 14)も
;;   旧い --config を argparse の error で理由つきで断り、版の合わない Program の file は解かずに 3 で止まる(記録 → 再生の通しの検は
;;   test_boundary_recorder.hy)。task の入口の検(同じ Program の file を読む)は test_remote.hy。
(require doeff-hy.macros [deftest defk <- val])
(import json)
(import os)
(import re)
(import select)
(import signal)
(import subprocess)
(import sys)
(import pathlib [Path])
(import doeff [Program])
(import doeff_cluster [encode-program])
(import doeff_cluster [process-versions])
(import tests.fixtures.envs [plain-foundation])
(import tests.fixtures.services [tally-program bare-program self-contained-program])
(import tests.fixtures.entry_programs [handoff-program])
(import doeff_cluster [TaskSucceeded])
(import doeff_cluster._shared.intent.remote_model [ProcessRan])
(import doeff_cluster._shared.protocol.program_codec [decode-outcome])

(val ROOT (str (. (Path __file__) (resolve) parent parent)))   ; この package の根(見本の module は tests.* の名)
(val HY (str (/ (. (Path sys.executable) parent) "hy")))


(defk program-file [path program versions]
  {:pre [(: path Path) (: program Program) (: versions dict)] :post [(: % str)] :tags {:context "doeff-cluster-test" :role "entry"}}
  "worker が /programs/<sha> から取って置くのと同じ形の file を書き、その path を返す。"
  (.write-text path (json.dumps {"blob" (encode-program program) "versions" versions}) :encoding "utf-8")
  (str path))


(defk entry [module #* args]
  {:pre [(: module str) (: args tuple)] :post [(: % subprocess.CompletedProcess)] :tags {:context "doeff-cluster-test" :role "entry"}}
  "hy -m <module> <args…> を子の文脈(DOEFF_WORKER_JOB)付きで起こす。"
  (val words (lfor a args :if (isinstance a str) a))
  (assert (= (len words) (len args)) #("子 process の引数は文字列だけ" args))
  (subprocess.run [HY "-m" module #* words]
                  :cwd ROOT :env (| (dict os.environ) {"PYTHONPATH" ROOT "DOEFF_WORKER_JOB" "entry-probe"})
                  :capture-output True :text True :timeout 120))


(deftest test-a-service-program-with-its-own-handlers-runs-and-reports-its-result [tmp-path]
  ;; この process で詰めた Program(土台の reader と scheduler を自分で並べる)を子が解いて走らせる。
  (<- path (program-file (/ tmp-path "p.json") (tally-program plain-foundation 2) (! (process-versions os.environ))))
  (<- done (entry "doeff_cluster._worker.entry.job_entry" "service" "--identity" (* "0" 16) "--program" path))
  (assert (= done.returncode 0) done.stderr)
  (assert (in "が終わった: 102" done.stderr) done.stderr)
  ;; 本体の中で handler を作る Program も同じ。
  (<- inner (program-file (/ tmp-path "q.json") (self-contained-program 5) (! (process-versions os.environ))))
  (<- again (entry "doeff_cluster._worker.entry.job_entry" "service" "--identity" (* "0" 16) "--program" inner))
  (assert (= again.returncode 0) again.stderr)
  (assert (in "が終わった: 15" again.stderr) again.stderr))


(deftest test-the-entry-adds-no-handler-so-an-unanswered-effect-ends-the-service [tmp-path]
  ;; 反例: handler を並べない Program の Ask "base" に答える物は子の中に無い(入口が既定の handler を足していない)。
  (<- path (program-file (/ tmp-path "p.json") (bare-program 1) (! (process-versions os.environ))))
  (<- done (entry "doeff_cluster._worker.entry.job_entry" "service" "--identity" (* "0" 16) "--program" path))
  (assert (!= done.returncode 0) done.stderr)
  (assert (in "Ask" done.stderr) done.stderr)
  (assert (not-in "が終わった" done.stderr) done.stderr))


(deftest test-a-program-file-from-another-version-is-refused-before-decoding [tmp-path]
  (<- path (program-file (/ tmp-path "p.json") (tally-program plain-foundation 2) (| (! (process-versions os.environ)) {"cloudpickle" "0.0.1"})))
  (<- done (entry "doeff_cluster._worker.entry.job_entry" "service" "--identity" (* "0" 16) "--program" path))
  (assert (= done.returncode 3) done.stderr)
  (assert (in "版が違うので Program を解かない" done.stderr) done.stderr)
  (assert (in "cloudpickle: 送り手 0.0.1" done.stderr) done.stderr)
  ;; worker が取れていない(file が無い)時も解かずに止まる。
  (<- missing (entry "doeff_cluster._worker.entry.job_entry" "service" "--identity" (* "0" 16) "--program" (str (/ tmp-path "absent.json"))))
  (assert (= missing.returncode 3) missing.stderr)
  (assert (in "Program の file" missing.stderr) missing.stderr))


;; Hy module の読みの行: 2 度目の task は全部を bytecode から読む(compile 0)。
(deftest test-a-task-reports-how-many-hy-modules-it-read-and-compiled [tmp-path]
  (<- path (program-file (/ tmp-path "p.json") (self-contained-program 5) (! (process-versions os.environ))))
  (val pattern "task: entry-probe の Hy module: 読んだ数 ([0-9]+)・task の compile ([0-9]+)・fork 前の compile ([0-9]+)")
  (<- first (entry "doeff_cluster._worker.entry.job_entry" "task" "--program" path "--result" (str (/ tmp-path "a"))))
  (assert (is-not (re.search pattern first.stderr) None) first.stderr)
  (<- done (entry "doeff_cluster._worker.entry.job_entry" "task" "--program" path "--result" (str (/ tmp-path "b"))))
  (val found (re.search pattern done.stderr))
  (assert (is-not found None) done.stderr)
  (assert (> (int (.group found 1)) 0) done.stderr)
  (assert (= (.group found 2) "0") done.stderr))


(deftest test-the-probe-decodes-the-program-without-running-it [tmp-path]
  ;; probe は版と復元だけを確かめる(走らせない — handler の無い Program でも通る)。
  (<- path (program-file (/ tmp-path "p.json") (bare-program 1) (! (process-versions os.environ))))
  (<- ok (entry "doeff_cluster._worker.entry.job_entry" "probe" "--program" path))
  (assert (= ok.returncode 0) ok.stderr)
  (assert (in "を解けた" ok.stderr) ok.stderr)
  (<- other (program-file (/ tmp-path "q.json") (bare-program 1) (| (! (process-versions os.environ)) {"doeff" "0.0.0"})))
  (<- refused (entry "doeff_cluster._worker.entry.job_entry" "probe" "--program" other))
  (assert (= refused.returncode 1) refused.stderr)
  (assert (in "版が違う" refused.stderr) refused.stderr)
  (<- missing (entry "doeff_cluster._worker.entry.job_entry" "probe" "--program" (str (/ tmp-path "absent.json"))))
  (assert (= missing.returncode 1) missing.stderr))


(deftest test-old-entry-arguments-are-refused-by-argparse
  ;; 計画 2.8 の入口 13: 旧い引数(関数の参照 + handler の組の import path + 設定)は入口に無い。
  (<- old (entry "doeff_cluster._worker.entry.job_entry" "service" "--factory" "m:f" "--env" "m:e" "--config" "{}"))
  (assert (= old.returncode 2) old.stderr)
  (assert (in "--identity" old.stderr) old.stderr)
  (<- extra (entry "doeff_cluster._worker.entry.job_entry" "service" "--identity" (* "0" 16) "--program" "p.json" "--env" "m:e"))
  (assert (= extra.returncode 2) extra.stderr)
  (assert (in "unrecognized arguments: --env m:e" extra.stderr) extra.stderr)
  (<- task (entry "doeff_cluster._worker.entry.job_entry" "task" "--program" "p.json" "--result" "r" "--env" "m:e"))
  (assert (= task.returncode 2) task.stderr)
  (assert (in "unrecognized arguments: --env m:e" task.stderr) task.stderr)
  ;; task の旧い入口(詰めた Program を --blob の file で・版を --versions で渡す形)も無い — service と同じ --program の file 1 つ(R3b)。
  (<- blob (entry "doeff_cluster._worker.entry.job_entry" "task" "--program" "p.json" "--result" "r" "--blob" "b" "--versions" "{}"))
  (assert (= blob.returncode 2) blob.stderr)
  (assert (in "unrecognized arguments: --blob b --versions {}" blob.stderr) blob.stderr)
  (<- bare (entry "doeff_cluster._worker.entry.job_entry" "task" "--blob" "b" "--result" "r"))
  (assert (= bare.returncode 2) bare.stderr)
  (assert (in "--program" bare.stderr) bare.stderr))


(deftest test-the-replay-entry-refuses-the-old-config-and-a-program-from-another-version [tmp-path]
  ;; 計画 2.8 の入口 14: 再生の道具は記録した Program をそのまま走らせる。旧い形(--config で設定を外から渡して Program を作り直す)は
  ;; argparse の error で理由つきで断る(必須の引数を揃えても断る)。
  (val recording (/ tmp-path "recording.jsonl"))
  (.write-text recording (+ (json.dumps {"k" "run" "format" 2 "startedMs" 0}) "\n") :encoding "utf-8")
  (val out (/ tmp-path "report.json"))
  (<- path (program-file (/ tmp-path "p.json") (bare-program 1) (! (process-versions os.environ))))
  (<- old (entry "doeff_cluster._shared.entry.replay_main" "--recording" (str recording) "--program" path "--out" (str out) "--config" "{}"))
  (assert (= old.returncode 2) old.stderr)
  (assert (in "--config は受け付けない" old.stderr) old.stderr)
  ;; 版の合わない Program の file(旧い記録・別の版の記録)は解かずに 3 で止まり、報告を書かない(改訂 1 の O)。
  (<- other (program-file (/ tmp-path "q.json") (bare-program 1) (| (! (process-versions os.environ)) {"cloudpickle" "0.0.1"})))
  (<- refused (entry "doeff_cluster._shared.entry.replay_main" "--recording" (str recording) "--program" other "--out" (str out)))
  (assert (= refused.returncode 3) refused.stderr)
  (assert (in "版が違うので Program を解かない" refused.stderr) refused.stderr)
  (assert (in "cloudpickle: 送り手 0.0.1" refused.stderr) refused.stderr)
  (assert (not (.exists out)) "版の合わない時は報告を書かない"))


;; exec の引き渡し(ADR-DOE-CLUSTER-001 R3c — 2026-11-30): Program が ExecHandoff を返した task は、入口が結果を書かずに doeff を読み込まない
;; runner(worker/entry/exec_runner)へ exec し、runner が命令の rc・timed-out・tail・seconds を ProcessRan として TaskSucceeded の形で
;; --result に書く。前の形では入口は ExecHandoff を値のまま書き(命令は走らない)、ProcessRan の型も無かった。
(defk handoff-task [tmp-path argv env drop timeout grace extra]
  {:pre [(: tmp-path Path) (: argv tuple) (: env dict) (: drop tuple) (: timeout (| float None)) (: grace float) (: extra dict)]
   :post [(: % tuple)] :tags {:context "doeff-cluster-test" :role "entry"}}
  "handoff-program を詰めた task を入口で走らせ、#(終わり 結果の値か None log の path) を返す(extra = 子の環境に足す変数)。"
  (val log (str (/ tmp-path "out" "command.log")))
  (val result (/ tmp-path "result"))
  (<- path (program-file (/ tmp-path "p.json") (handoff-program argv (str tmp-path) log env drop timeout grace)
                         (! (process-versions os.environ))))
  (val done (subprocess.run [HY "-m" "doeff_cluster._worker.entry.job_entry" "task" "--program" path "--result" (str result)]
                            :cwd ROOT :env (| (dict os.environ) {"PYTHONPATH" ROOT "DOEFF_WORKER_JOB" "entry-probe"} extra)
                            :capture-output True :text True :timeout 120))
  #(done (if (.exists result) (decode-outcome (.read-text result)) None) log))


(deftest test-a-task-that-returns-an-exec-handoff-runs-the-command-in-a-runner-and-writes-process-ran [tmp-path]
  (val argv #("sh" "-c" "echo out-$HANDOFF_ADDED; echo err >&2; echo dropped=${HANDOFF_DROPPED:-gone}; exit 3"))
  (<- seen tuple (handoff-task tmp-path argv {"HANDOFF_ADDED" "yes"} #("HANDOFF_DROPPED") 60.0 1.0 {"HANDOFF_DROPPED" "present"}))
  (val done (get seen 0))
  (val outcome (get seen 1))
  (val log (get seen 2))
  (assert (= done.returncode 0) #(done.returncode done.stdout done.stderr))
  (assert (in "runner へ exec で渡す" done.stderr) done.stderr)
  (assert (in "exec_runner: 命令が終わった rc=3" done.stderr) done.stderr)
  (assert (isinstance outcome TaskSucceeded) outcome)
  (val ran outcome.value)
  (assert (isinstance ran ProcessRan) ran)
  (assert (= #(ran.argv ran.rc ran.timed-out ran.log ran.start-error) #(argv 3 False log None)) ran)
  (assert (= ran.tail "out-yes\nerr\ndropped=gone\n") ran.tail)
  (assert (= (.read-text (Path log)) ran.tail))
  (assert (>= ran.seconds 0.0) ran))


(deftest test-the-runner-stops-the-command-group-at-the-time-limit [tmp-path]
  ;; 命令は自分の process group の先頭: 上限秒で group へ TERM が届き、背景の孫も止まる。
  (val pid-file (/ tmp-path "bg.pid"))
  (val argv #("sh" "-c" (.format "sleep 60 & echo $! > {}; wait" pid-file)))
  (<- seen tuple (handoff-task tmp-path argv {} #() 1.0 2.0 {}))
  (val done (get seen 0))
  (val outcome (get seen 1))
  (assert (= done.returncode 0) #(done.returncode done.stdout done.stderr))
  (val ran outcome.value)
  (assert (= #(ran.timed-out ran.rc) #(True -15)) ran)
  (val grandchild (int (.strip (.read-text pid-file))))
  (val stat (Path (.format "/proc/{}/stat" grandchild)))
  (assert (or (not (.exists stat)) (in ") Z " (.read-text stat))) (.format "背景の孫 {} が止まっていない" grandchild)))


(deftest test-a-command-that-cannot-start-is-written-with-its-reason [tmp-path]
  (<- seen tuple (handoff-task tmp-path #("/nonexistent/handoff-command") {} #() None 1.0 {}))
  (val done (get seen 0))
  (val outcome (get seen 1))
  (assert (= done.returncode 0) #(done.returncode done.stdout done.stderr))
  (val ran outcome.value)
  (assert (= ran.rc 127) ran)
  (assert (in "FileNotFoundError" ran.start-error) ran)
  (assert (in "命令を起こせない" ran.tail) ran))


(deftest test-a-stop-sent-to-the-runner-stops-the-command-and-writes-no-result [tmp-path]
  ;; worker の止め(TERM)は runner が命令の group へ渡し、結果を書かずに 128 + 15 で終わる(入口が既定の扱いで止まった時と同じ)。
  (val fifo (/ tmp-path "started"))
  (os.mkfifo fifo)
  (val log (str (/ tmp-path "command.log")))
  (val result (/ tmp-path "result"))
  (<- path (program-file (/ tmp-path "p.json")
                         (handoff-program #("sh" "-c" (.format "echo up > {}; exec sleep 60" fifo)) (str tmp-path) log {} #() None 2.0)
                         (! (process-versions os.environ))))
  (val reader (os.open fifo (| os.O-RDONLY os.O-NONBLOCK)))
  (val child (subprocess.Popen [HY "-m" "doeff_cluster._worker.entry.job_entry" "task" "--program" path "--result" (str result)]
                               :cwd ROOT :env (| (dict os.environ) {"PYTHONPATH" ROOT "DOEFF_WORKER_JOB" "entry-probe"})
                               :stderr subprocess.PIPE :text True))
  (try
    (assert (get (select.select [reader] [] [] 60) 0) "命令が 60 秒の内に起きない")
    (.send-signal child signal.SIGTERM)
    (val err (get (.communicate child :timeout 30) 1))
    (assert (= child.returncode 143) err)
    (assert (in "止めを受けて命令を止めた" err) err)
    (assert (not (.exists result)) "止めた task の結果が書かれた")
    (finally
      (os.close reader)
      (when (is (.poll child) None) (.kill child)))))
