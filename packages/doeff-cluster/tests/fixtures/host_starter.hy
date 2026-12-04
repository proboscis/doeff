;;; worker の消失の検(tests/test_outliving_service.hy)で worker の役をする process: 本番の組み(tests/host_rig の run-on-host —
;;; process-host と本物の答え手 subprocess-handler・StartProcess の lifeline を含む)で job を 1 本起こし、shim の pid を file に書いて、
;;; 外から SIGKILL されるまで終わらずに待つ(worker の process が突然消える形)。
;;;
;;; 引数: <state の dir> <job の木> <知らせの file> <pid の file> <寿命の宣言 retired | plain>
;;;   retired = 退きの寿命 retired-ms を宣言した handoff の service(worker より長く生きる — job_rules.outlives-worker)
;;;   plain   = 寿命を宣言しない handoff の service(worker の消失ですぐ止める)
(require doeff-hy.macros [defk deff <- val])
(val MODULE-TAGS {:context "doeff-cluster-test" :role "program"})
(import signal)
(import doeff [run])
(import sys)
(import pathlib [Path])
(import doeff_cluster [JobSpec WorkerPolicy StartJob ObserveProcesses])
(import doeff_cluster._worker.protocol.process_host [HostSettings])
(import tests.host_rig [host-settings run-on-host])

;; 退きの寿命(ms — shim の --orphan-seconds は 600 秒)。検の上限より十分長い。
(val RETIRED-MS 600000)
;; 短い方針(検の時間のため): 停止の猶予 1000 ms・KILL の猶予 1000 ms・掃除の余裕 500 ms。
(val SHORT (WorkerPolicy :stop-grace-ms 1000 :kill-grace-ms 1000 :shim-sweep-margin-ms 500))


(defk started-and-held [tree out pid-path]
  {:pre [(: tree str) (: out str) (: pid-path str)] :post [(: % None)] :tags {:context "doeff-cluster-test" :role "program"}}
  "job を起こして shim の pid を pid-path へ書き、外から止められるまで待つため(待ちの間も process-host の子の表と shim の入力の
   pipe を握り続ける — 本番の worker と同じ)。"
  (<- (StartJob (spec-of out (get sys.argv 5)) 1 tree))
  (<- views tuple (ObserveProcesses))
  (.write-text (Path pid-path) (.format "{}\n" (. (get views 0) pid)) :encoding "utf-8")
  (while True (signal.pause))
  None)


(deff #^ JobSpec spec-of [#^ str out #^ str lifetime]  ; cannot be a defk: 宣言の値を組むだけの純粋な変換
  {:pre [(: out str) (: lifetime str)] :post [(: % JobSpec)] :tags {:context "doeff-cluster-test" :role "entry"}}
  "知らせの型の名を out へ足す notice_listener の handoff の service を、寿命の宣言 lifetime(retired | plain)で作るため。"
  (JobSpec "svc" "tests.fixtures.notice_listener" #(out) "rev-a" :handoff True
           :retired-ms (if (= lifetime "retired") RETIRED-MS None)))


(deff main []  ; cannot be a defk: 子の process の入口(`__main__` が素の関数として呼ぶ)
  {:pre [] :post [(: % None)] :tags {:context "doeff-cluster-test" :role "main"}}
  "worker の役の本体: 本番の組みで job を起こし、SIGKILL まで待つため。"
  (val #(state tree out pid-path) (cut sys.argv 1 5))
  (val hy-command (str (/ (. (Path sys.executable) parent) "hy")))
  (val settings (run-on-host-settings (Path state) hy-command))
  (run-on-host-sync settings (started-and-held tree out pid-path))
  None)


(deff #^ HostSettings run-on-host-settings [#^ Path state #^ str hy-command]  ; cannot be a defk: 入口が Program の外で設定を組む
  {:pre [(: state Path) (: hy-command str)] :post [(: % HostSettings)] :tags {:context "doeff-cluster-test" :role "entry"}}
  "検の state dir に本番と同じ置き方の設定を作るため(tests/host_rig の host-settings を 1 回の run で解く)。"
  (run (host-settings state :hy-command hy-command :policy SHORT)))


(deff run-on-host-sync [#^ HostSettings settings program]  ; cannot be a defk: 入口が Program を 1 度だけ回す
  {:pre [(: settings HostSettings)] :post [(: % None)] :tags {:context "doeff-cluster-test" :role "entry"}}
  "program を process-host と本物の答え手の下で回すため(tests/host_rig の run-on-host)。"
  (run (run-on-host settings program))
  None)


(when (= __name__ "__main__")
  (main))
