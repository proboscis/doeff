;; worker より長く生きる service(job_rules.outlives-worker — 退きの寿命 retired-ms を宣言した handoff の service)は、worker の process が
;; 突然消えても止まらない: 入れ物 shim は入力の EOF を退きとして受け(--orphan-seconds)、job へ退く知らせを中継して寿命の上限まで待つ。
;; 失敗ケース(2026-11-18〜21 の本番): process-host が shim を StartProcess の既定の寿命(ChildLifetime.WITH-STARTER)で起こしたので、
;; worker の消失の EOF で StartProcess の lifeline の見張りが shim の group へ TERM を送り、消失の 16〜91ms 後に job が止まった
;; (shim の「最長 … 秒待ちます」の行の直後に signal 15)。直した後は、その service だけ lifeline に載せない(OUTLIVES-STARTER)。
;;   1 process-host は outlives-worker の job の shim を OUTLIVES-STARTER で、他の job の shim を WITH-STARTER で起こす。
;;   2 本物の process: worker の役の process(tests/fixtures/host_starter — 本番の組み)を SIGKILL すると、寿命を宣言した service は
;;     生き続けて退く知らせ Retired を受け、寿命を宣言しない service は止まる。
(require doeff-hy.macros [deftest defk defhandler <- val var])
(val MODULE-TAGS {:context "doeff-cluster-test" :role "program"})
(import os)
(import signal)
(import subprocess)
(import sys)
(import time)
(import pathlib [Path])
(import doeff_core_effects [ChildLifetime StartProcess])
(import doeff_cluster [JobSpec WorkerPolicy StartJob])
(import doeff_cluster._worker.protocol.process_host [HostSettings])
(import tests.host_rig [host-settings run-on-host])
(import tests.test_entry_probe [process-alive])
(import pytest)

;; この file の待ちは実時間が対象(何が対象かは名簿 tests/realtime_tests.toml のこの file の行)— realtime を名乗る file の中の眠りを、
;; 検の眠りの規則(doeff-linter の DOEFF211)は当てない。
(val pytestmark pytest.mark.realtime)

(val LINUX (.startswith sys.platform "linux"))
(val NOT-LINUX "shim の子孫の引き取りと /proc は Linux だけ — worker の本番の範囲")
(val HY (str (/ (. (Path sys.executable) parent) "hy")))
;; job の木 = この package の dir(notice_listener と host_starter を tests.fixtures の下として読める)。
(val PACKAGE (str (. (Path __file__) parent parent)))
;; job の起動を待つ上限・worker の消失の後に job を見張る長さ・止まるのを待つ上限(秒)— 1 本の検の上限 60 秒の内に収める。
(val START-SECONDS 30.0)
(val WATCH-SECONDS 3.0)
(val STOP-SECONDS 15.0)


(defhandler lifetime-reached
  ;; 本物の答え手の手前で、process-host が出した StartProcess の寿命を答えにして、置いたスコープを終える(子は起こさない)。
  (StartProcess [lifetime]
    :finish-reason "外へ届いた StartProcess の寿命を検が読む"
    (finish #(lifetime))))


(defk started-once [spec]
  {:pre [(: spec JobSpec)] :post [(: % None)] :tags {:context "doeff-cluster-test" :role "program"}}
  "spec の job を 1 本起こす Program(寿命の検で、外へ届く StartProcess を読むため — 答えは handler lifetime-reached の終わりが返す)。"
  (<- (StartJob spec 1 PACKAGE))
  None)


(defk lifetime-of [settings spec]
  {:pre [(: settings HostSettings) (: spec JobSpec)] :post [(: % ChildLifetime)] :tags {:context "doeff-cluster-test" :role "program"}}
  "process-host が spec の job の shim を起こす StartProcess の寿命を求めるため。"
  (<- reached tuple (run-on-host settings (started-once spec) :around #(lifetime-reached)))
  (get reached 0))


(deftest test-the-process-host-keeps-only-the-outliving-service-off-the-lifeline [tmp-path]
  (<- settings HostSettings (host-settings tmp-path :hy-command HY))
  (val base (JobSpec "svc" "tests.fixtures.notice_listener" #("out") "rev-a"))
  (val cases #(#("寿命を宣言した handoff の service" (JobSpec "svc" "tests.fixtures.notice_listener" #("out") "rev-a" :handoff True :retired-ms 600000)
                 ChildLifetime.OUTLIVES-STARTER)
               #("寿命を宣言しない handoff の service" (JobSpec "svc" "tests.fixtures.notice_listener" #("out") "rev-a" :handoff True)
                 ChildLifetime.WITH-STARTER)
               #("recreate の service" base ChildLifetime.WITH-STARTER)))
  (for [#(label spec expected) cases]
    (<- got ChildLifetime (lifetime-of settings spec))
    (assert (= got expected) #(label got))))


(defk text-lines [path]
  {:pre [(: path Path)] :post [(: % tuple)] :tags {:context "doeff-cluster-test" :role "entry"}}
  "path の行の列(無ければ空)を読むため。"
  (if (.exists path) (tuple (.splitlines (.read-text path :encoding "utf-8"))) #()))


(defk worker-killed [tmp lifetime]
  {:pre [(: tmp Path) (: lifetime str)] :post [(: % tuple)] :tags {:context "doeff-cluster-test" :role "entry"}}
  "worker の役の process に寿命の宣言 lifetime(retired | plain)の service を起こさせ、job が待ち始めた後に SIGKILL する。
   #(shim の pid 知らせの file) を返すため。"
  (val out (/ tmp "notices"))
  (val pid-path (/ tmp "pid"))
  (val starter (subprocess.Popen [HY "-m" "tests.fixtures.host_starter" (str (/ tmp "state")) PACKAGE (str out) (str pid-path) lifetime]
                                 :cwd PACKAGE :stdin subprocess.DEVNULL :start-new-session True))
  (val deadline (+ (time.monotonic) START-SECONDS))
  (while (not (and (.exists pid-path) (in "Listening" (! (text-lines out)))))
    (when (or (> (time.monotonic) deadline) (is-not (.poll starter) None))
      (.kill starter)
      (raise (AssertionError #("job が待ち始めない" (.poll starter) (! (text-lines out))))))
    (time.sleep 0.05))
  (val shim (int (.strip (.read-text pid-path :encoding "utf-8"))))
  (.kill starter)
  (.wait starter)
  #(shim out))


(defk shim-stopped [shim]
  {:pre [(: shim int)] :post [(: % None)] :tags {:context "doeff-cluster-test" :role "entry"}}
  "検の後始末: shim(job の group の頭)がまだ生きていれば group ごと止める(次の検と作業木に残さない)。"
  (<- alive bool (process-alive shim))
  (when alive
    (try (os.killpg shim signal.SIGKILL) (except [ProcessLookupError] None)))
  None)


(deftest test-a-service-with-a-retired-lifetime-outlives-a-killed-worker [tmp-path]
  {:skip-if (not LINUX) :skip-reason NOT-LINUX}
  ;; 失敗ケース: 直す前は lifeline の TERM で job が消失の直後に止まった(知らせ Retired を受ける前か直後)。
  (<- #(shim out) tuple (worker-killed tmp-path "retired"))
  (try
    (time.sleep WATCH-SECONDS)
    (<- alive bool (process-alive shim))
    (assert alive #("worker の消失の後に寿命を宣言した service が止まった" (! (text-lines out))))
    (assert (in "Retired" (! (text-lines out))) #("退く知らせが job へ届かない" (! (text-lines out))))
    (finally (! (shim-stopped shim)))))


(deftest test-a-service-without-a-retired-lifetime-stops-with-a-killed-worker [tmp-path]
  {:skip-if (not LINUX) :skip-reason NOT-LINUX}
  ;; 対照: 寿命を宣言しない service は今まで通り worker の消失で止まる(shim の入力の EOF と lifeline の両方の道)。
  (<- #(shim out) tuple (worker-killed tmp-path "plain"))
  (try
    (val deadline (+ (time.monotonic) STOP-SECONDS))
    (var alive True)
    (while (and alive (< (time.monotonic) deadline))
      (<- now-alive bool (process-alive shim))
      (:= alive now-alive)
      (when alive (time.sleep 0.05)))
    (assert (not alive) #("worker の消失の後も寿命を宣言しない service が止まらない" (! (text-lines out))))
    (finally (! (shim-stopped shim)))))
