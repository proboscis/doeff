;; 本番の coordinator への口(worker/protocol/coordinator_link)の heartbeat の切り離し(beat_policy・名指しの待ちの背景の task — #1933・
;; #2427)。httpx の MockTransport の後ろの偽の coordinator へ本物の口で話す(実時間 — 生存の窓 400 ms・間隔 100 ms に縮める)。待ちの背景の
;; task は run をまたいで生きないので、筋書き(拍を何度か打つ Program)を 1 回の run で回す。
;;
;; - 待ちを使えるまで(返事に版が無い・待ちがまだ答えていない)は拍ごとに送る。
;; - 待ちが答えた後は、間隔の内の拍では送らず、間隔が過ぎれば送る。待ちが「変わった」と答えれば間隔の内でも次の拍で送る。
;; - /watch が 404 なら拍ごとに戻る(1 行出す)。背景の task が思わぬ例外で止まれば、1 行出して拍ごとに戻る(黙って待ちを失わない)。
;; - 止めの合図で背景の task が止まる。待ちを使わない口(既定)は背景の task を起こさない。
;; - 宣言の読みは拍の間の眠りを起こす呼び鈴を添え、呼び鈴は鳴るまで拍をまたいで同じ物・「変わった」で 1 度だけ鳴る(#2692)。
(require doeff-hy.macros [defhandler defk deftest <- val var])
(val MODULE-TAGS {:context "doeff-cluster-test" :role "test"})
(import collections.abc [Callable])
(import os)
(import subprocess)
(import threading)
(import time)
(import urllib.parse [parse-qsl])
(import pathlib [Path])
(import httpx)
(import doeff [Program with-handlers])
(import doeff_core_effects [await-handler slog-handler])
(import doeff_core_effects [os-file-handler])
(import doeff_core_effects [subprocess-handler])
(import doeff_core_effects [scheduled])
(import doeff_cluster [promise-or-timeout])
(import doeff_time [Delay async-time-handler])
(import doeff_cluster [ReadDesired]
        doeff_cluster._worker.intent.worker_model [DesiredJobs])
(import doeff_core_effects [HttpRequest])
(import doeff_cluster [coordinator-link]
        doeff_cluster._worker.protocol.coordinator_link [bell-rung])
(import tests.link_rig [LinkRig LINK-ROUTE])
(import tests.transport_http [transport-http])
(import pytest)

;; この file の待ちは実時間が対象(何が対象かは名簿 tests/realtime_tests.toml のこの file の行)— realtime を名乗る file の中の眠りを、
;; 検の眠りの規則(doeff-linter の DOEFF211)は当てない。
(val pytestmark pytest.mark.realtime)

(val TIMING {"lease_ms" 400 "fence_ms" 20000})   ; 間隔 = 400 / 4 = 100 ms


(defclass FakeCoordinator []
  "heartbeat に版つき(revision が None なら版の欄の無い旧い形)の返事をし、/watch に mode で答える偽の coordinator。
   mode = unchanged(少し待って「変わっていない」)・changed(最初の確かめの後に 1 度だけ「変わった」)・missing(404)・
   broken(待ちの答え手が思わぬ例外で落ちる)・gated(gate-open が立った後に 1 度だけ「変わった」— 変化の刻を検が決める)。
   beats = 受けた heartbeat の数・watches = 受けた待ちの数・draining = heartbeat の返事の drain の印(既定 False)・handover-pending =
   返事の handoverPending(前の世代の job をまだ受け取れない — AL-D2k・既定 False)。"
  (defn #^ None __init__ [self #^ str mode #^ (| int None) [revision 3] #^ bool [draining False] #^ bool [handover-pending False]
                          #^ bool [superseded False] #^ (| list None) [jobs None]]
    (setv self.mode mode self.revision revision self.beats 0 self.watches 0 self.changed-sent False self.gate-open False
          self.draining draining self.handover-pending handover-pending self.superseded superseded
          self.jobs (if (is jobs None) [] jobs) self.lock (threading.Lock)))

  (defn #^ httpx.Response handle [self #^ httpx.Request request]
    (if (= request.url.path "/heartbeat")
        (do (with [self.lock] (+= self.beats 1))
            (httpx.Response 200 :json (| {"jobs" self.jobs "tasks" [] "warm" [] "timing" TIMING "draining" self.draining}
                                         (if (is self.revision None) {} {"revision" self.revision})
                                         (if self.handover-pending {"handoverPending" True} {})
                                         (if self.superseded {"superseded" True} {}))))
        (do (with [self.lock] (+= self.watches 1))
            (setv query (dict (parse-qsl (.decode request.url.query "ascii"))))
            (cond
              (= self.mode "missing") (httpx.Response 404 :json {"error" "知らない要求"})
              (= self.mode "broken") (raise (RuntimeError "壊れた待ち"))
              (= (get query "timeoutSeconds") "0.0") (httpx.Response 200 :json {"revision" self.revision "changed" False})
              (and (or (= self.mode "changed") (and (= self.mode "gated") self.gate-open)) (not self.changed-sent))
                (do (setv self.changed-sent True)
                    (httpx.Response 200 :json {"revision" (+ self.revision 1) "changed" True}))
              True (do (time.sleep 0.05)
                       (httpx.Response 200 :json {"revision" self.revision "changed" False}))))))

  (defn #^ int beat-count [self]
    (with [self.lock] (setv n self.beats))
    n))


(defk watching-link [coordinator tmp [watch True]]
  {:pre [(: coordinator FakeCoordinator) (: tmp Path) (: watch bool)] :post [(: % LinkRig)] :tags {:context "doeff-cluster-test" :role "entry"}}
  "待ちを使う(watch)本物の口を、偽の coordinator へ向けて作るため。"
  (LinkRig "http://coord" "w" #() 20000 :task-dir (str (/ tmp "tasks")) :transport (httpx.MockTransport coordinator.handle) :watch watch))


(defhandler yielding-http
  ;; 検の HTTP の答え手(transport-http)は同期で答えるので、要求の前に scheduler へ譲る(本番の http-production-handler は Await で譲る —
  ;; 譲らないと「変わっていない」が続く待ちの背景の task が筋書きの拍を止める)。
  (HttpRequest [method url headers params body]
    (<- (Delay 0.01))
    (<- answer (HttpRequest method url :headers headers :params params :body body :failures-as-values True))
    (resume answer)))


(defk on-link [link scenario]
  {:pre [(: link LinkRig) (: scenario Program)] :post [(: % (| bool tuple list dict None))] :tags {:context "doeff-cluster-test" :role "entry"}}
  "筋書きを、口の handler と検の答え手と非同期の時計の下で回し、その答えを返すため(待ちの背景の task が筋書きの Delay の間に進む)。
   scheduler は内側にもう 1 つ置く — 待ちの背景の task は筋書きの終わりで一緒に終わり、deftest の scheduler へ漏れない。"
  ;; 環境変数の読み(ReadEnvironment — 準備の file の名 DOEFF_WORKER_READY_FILE)は、共有の run-on-link(link_rig.hy)と同じ本物の
  ;; subprocess-handler — 答え手が無いと名乗りが落ち、待ちが起きない(#3014 で読みが effect になった)。
  (<- answer (scheduled (with-handlers [await-handler (async-time-handler) (transport-http link.transport) yielding-http os-file-handler
                                        subprocess-handler slog-handler
                                        (coordinator-link link.state link.cell LINK-ROUTE link.watch-cell)]
                                       scenario)))
  answer)


(defk polls [times]
  {:pre [(: times int)] :post [(: % None)] :tags {:context "doeff-cluster-test" :role "program"}}
  "拍を times 回打つため。"
  (for [n (range times)]
    (<- (ReadDesired)))
  None)


(defk settle [condition [seconds 2.0]]
  {:pre [(: condition Callable) (: seconds float)] :post [(: % bool)] :tags {:context "doeff-cluster-test" :role "program"}}
  "背景の task の進みを待つため(condition が真になるまで・上限 seconds — 待つ間は Delay で背景の task に譲る)。"
  (var waited 0.0)
  (while (and (not (condition)) (< waited seconds))
    (<- (Delay 0.01))
    (:= waited (+ waited 0.01)))
  (condition))


(defk counted [scenario coordinator]
  {:pre [(: scenario Program) (: coordinator FakeCoordinator)] :post [(: % int)] :tags {:context "doeff-cluster-test" :role "program"}}
  "筋書きを走らせ、その間に偽の coordinator が受けた heartbeat の数を返すため。"
  (val before (.beat-count coordinator))
  (<- scenario)
  (- (.beat-count coordinator) before))


(deftest test-a-reply-without-a-revision-keeps-a-heartbeat-every-tick [tmp-path]
  ;; 版の欄の無い返事(待つ口の無い旧い coordinator)には背景の task を起こさず、拍ごとに送る。
  (val coordinator (FakeCoordinator "unchanged" :revision None))
  (val link (! (watching-link coordinator tmp-path)))
  (<- (on-link link (polls 5)))
  (assert (= (.beat-count coordinator) 5) coordinator.beats)
  (assert (not link.state.watch.running))
  (assert (= coordinator.watches 0)))


(defk missing-route [link]
  {:pre [(: link LinkRig)] :post [(: % bool)] :tags {:context "doeff-cluster-test" :role "program"}}
  "1 拍で待ちを起こし、口が無いと分かるのを待ってから 4 拍打つため。答え = 口が無いと分かったか。"
  (<- (ReadDesired))
  (<- known bool (settle (fn [] link.state.watch.unsupported)))
  (<- (polls 4))
  known)


(deftest test-a-missing-watch-route-falls-back-to-a-heartbeat-every-tick [tmp-path capsys]
  (val coordinator (FakeCoordinator "missing"))
  (val link (! (watching-link coordinator tmp-path)))
  (assert (! (on-link link (missing-route link))))
  (assert (= (.beat-count coordinator) 5) coordinator.beats)
  (assert (in "待ちの口が無い" (. (.readouterr capsys) err))))


(defk confirmed-skips [link coordinator]
  {:pre [(: link LinkRig) (: coordinator FakeCoordinator)] :post [(: % tuple)] :tags {:context "doeff-cluster-test" :role "program"}}
  "待ちが答えた後の拍の数え: #(待ちを使えたか 間隔の内の 2 拍で送った数 間隔の後の拍までに送った数 止めの合図で背景の task が止まったか)。"
  (<- (ReadDesired))
  (<- watching bool (settle (fn [] (and link.state.watch.running link.state.watch.confirmed))))
  (<- inside int (counted (polls 2) coordinator))
  (<- (Delay 0.15))
  (<- after int (counted (polls 1) coordinator))
  (setv link.state.watch.closing True)
  (<- stopped bool (settle (fn [] (not link.state.watch.running)) 1.0))
  #(watching inside (+ inside after) stopped))


(deftest test-a-confirmed-watch-skips-beats-inside-the-interval [tmp-path]
  ;; 待ちが答えた後: 間隔(100 ms)の内の拍は送らず、間隔が過ぎた拍で送る。反例 — 待ちを使わない口は拍ごとに送る。
  (val coordinator (FakeCoordinator "unchanged"))
  (val link (! (watching-link coordinator tmp-path)))
  (val got (! (on-link link (confirmed-skips link coordinator))))
  (val watching (get got 0))
  (val inside (get got 1))
  (val total (get got 2))
  (val stopped (get got 3))
  (assert watching)
  (assert (<= inside 1) inside)
  (assert (>= total 1) total)
  (assert stopped)
  (val plain (FakeCoordinator "unchanged"))
  (val every (! (watching-link plain (/ tmp-path "plain") :watch False)))
  (<- (on-link every (polls 3)))
  (assert (= (.beat-count plain) 3) plain.beats)
  (assert (not every.state.watch.running)))


(defk changed-beats [link coordinator]
  {:pre [(: link LinkRig) (: coordinator FakeCoordinator)] :post [(: % tuple)] :tags {:context "doeff-cluster-test" :role "program"}}
  "待ちが「変わった」と答えた後の 1 拍: #(起こしの印が立ったか その拍で送った数 送った後に印が下りたか)。"
  (<- (ReadDesired))
  (<- woken bool (settle (fn [] link.state.watch.woken)))
  (<- sent int (counted (polls 1) coordinator))
  (val lowered (not link.state.watch.woken))
  (setv link.state.watch.closing True)
  #(woken sent lowered))


(deftest test-a-changed-watch-makes-the-next-tick-beat [tmp-path]
  ;; 待ちが「変わった」と答えたら、間隔の内でも次の拍で送る(desired の変化に拍 1 つの内に起きる)。
  (val coordinator (FakeCoordinator "changed"))
  (val link (! (watching-link coordinator tmp-path)))
  (val got (! (on-link link (changed-beats link coordinator))))
  (val woken (get got 0))
  (val sent (get got 1))
  (val lowered (get got 2))
  (assert woken)
  (assert (= sent 1) sent)
  (assert lowered))


(defk dead-watch [link coordinator]
  {:pre [(: link LinkRig) (: coordinator FakeCoordinator)] :post [(: % tuple)] :tags {:context "doeff-cluster-test" :role "program"}}
  "背景の task が落ちた後の 3 拍: #(落ちたと分かったか 3 拍で送った数)。"
  (<- (ReadDesired))
  (<- dead bool (settle (fn [] (and link.state.watch.failure (not link.state.watch.running)))))
  (<- sent int (counted (polls 3) coordinator))
  #(dead sent))


(deftest test-a-dead-watch-task-is-told-and-falls-back [tmp-path capsys]
  ;; 背景の task が思わぬ例外で止まれば理由を出し、拍は気づいて拍ごとの heartbeat に戻る(黙って待ちを失わない)。
  (val coordinator (FakeCoordinator "broken"))
  (val link (! (watching-link coordinator tmp-path)))
  (val got (! (on-link link (dead-watch link coordinator))))
  (val dead (get got 0))
  (val sent (get got 1))
  (assert dead)
  (assert (= sent 3) sent)
  (val err (. (.readouterr capsys) err))
  (assert (in "壊れた待ち" err) err)
  (assert (in "拍ごとの heartbeat に戻ります" err) err))


(defk bell-of [read]
  {:pre [(: read DesiredJobs)] :post [(: % tuple)] :tags {:context "doeff-cluster-test" :role "judgment"}}
  "宣言の読みが添えた呼び鈴の #(promise の番号 もう鳴ったか) — 番号が同じなら同じ呼び鈴(Future は読むたびに作り直される)。"
  (val changed read.changed)
  (if (is changed None)
      #(None False)
      (do (<- rung (promise-or-timeout changed 0.0))
          #(changed.promise-id (is rung True)))))


(defk coalesced-bells [link coordinator]
  {:pre [(: link LinkRig) (: coordinator FakeCoordinator)] :post [(: % tuple)] :tags {:context "doeff-cluster-test" :role "program"}}
  "待ちが答えた後の読み 2 つ → 変化 → 読み 1 つの呼び鈴: #(1 つ目 2 つ目 変化の後の 1 つ目の呼び鈴 変化の後の読みの呼び鈴 重ねて鳴らした時の
   例外の有無)。"
  (<- (ReadDesired))
  (<- (settle (fn [] (and link.state.watch.running link.state.watch.confirmed))))
  (<- first DesiredJobs (ReadDesired))
  (<- second DesiredJobs (ReadDesired))
  (setv coordinator.gate-open True)
  (<- (settle (fn [] link.state.watch.woken)))
  (<- after-first tuple (bell-of first))
  ;; 同じ眠りの間に「変わった」がもう 1 度来た(鳴らす呼び鈴はもう手放している — 2 度鳴らして例外にならない)。
  (var repeated "")
  (try
    (<- (bell-rung link.state.watch))
    (except [error Exception]
      (:= repeated (repr error))))
  (<- third DesiredJobs (ReadDesired))
  (<- after-third tuple (bell-of third))
  (<- before-first tuple (bell-of second))
  (setv link.state.watch.closing True)
  #(before-first after-first after-third repeated))


(deftest test-a-read-carries-one-bell-until-a-change-rings-it-once [tmp-path]
  ;; 待ちを使える口の宣言の読みは、拍の間の眠りを起こす呼び鈴を添える。呼び鈴は鳴るまで拍をまたいで同じ物(拍ごとに作らない)で、
  ;; 待ちの「変わった」で 1 度だけ鳴り、次の読みは新しい呼び鈴を添える。同じ眠りの間に変化が重なっても鳴らすのは 1 度(#2692)。
  ;; 反例: 呼び鈴を拍ごとに作る形は 1 つ目と 2 つ目の番号が違う・鳴らした呼び鈴を手放さない形は 2 度目で例外。
  (val coordinator (FakeCoordinator "gated"))
  (val link (! (watching-link coordinator tmp-path)))
  (val got (! (on-link link (coalesced-bells link coordinator))))
  (val second (get got 0))
  (val first (get got 1))
  (val third (get got 2))
  (val repeated (get got 3))
  (assert (is-not (get first 0) None) got)
  (assert (= (get first 0) (get second 0)) got)
  (assert (get first 1) got)
  (assert (!= (get third 0) (get first 0)) got)
  (assert (not (get third 1)) got)
  (assert (= repeated "") got))


(defk first-read-bell [link]
  {:pre [(: link LinkRig)] :post [(: % tuple)] :tags {:context "doeff-cluster-test" :role "program"}}
  "起動の直後の最初の読み(待ちの口をまだ確かめていない)の呼び鈴と、待ちが最初に「変わった」と答えた後のその呼び鈴: #(読んだ時に待ちを
   確かめていたか 呼び鈴の番号 鳴ったか)。"
  (<- first DesiredJobs (ReadDesired))
  (val confirmed-at-read link.state.watch.confirmed)
  (<- (settle (fn [] link.state.watch.woken)))
  (<- rung tuple (bell-of first))
  (setv link.state.watch.closing True)
  #(confirmed-at-read (get rung 0) (get rung 1)))


(deftest test-the-first-read-before-the-watch-is-confirmed-carries-a-bell-the-first-change-rings [tmp-path]
  ;; 起動の直後の最初の読みは、待ちの口を確かめる前でも呼び鈴を添え、待ちの最初の「変わった」で鳴る(#3871 の単位 4 の後 — 周期の周が
  ;; 無いので、呼び鈴が無いと次の heartbeat の期限まで宣言の変化に気づかない。cc3-w56 が単位 5 で見つけた)。待ちの口の無い coordinator
  ;; では鳴らないだけで、heartbeat の期限で起きる(test-the-link-adds-the-heartbeat-deadline-even-without-the-watch)。
  (val coordinator (FakeCoordinator "changed"))
  (val link (! (watching-link coordinator tmp-path)))
  (val got (! (on-link link (first-read-bell link))))
  (assert (not (get got 0)) got)
  (assert (is-not (get got 1) None) got)
  (assert (get got 2) got))


(deftest test-a-draining-reply-keeps-the-pod-ready [#^ Path tmp-path monkeypatch]
  ;; 失敗ケース(#4177 — 2026-10-09 08:15〜08:27 の本番): drain は coordinator の配りの状態で、Pod の健康ではない。drain 中の返事を
  ;; 受けた worker も readiness の file に ready を書き、Pod の readinessProbe(deploy/boot.sh の ROLE=ready — image に焼いた script が file の
  ;; 中身だけを読む)は Ready と答える。直す前: drain 中は draining を書いて NotReady — drain が Pod の作り直しをまたいで残る形(#4177)で、
  ;; 「Pod の Ready を待ってから drain を外す」手順と 12 分待ち合った。
  (val path (/ tmp-path "doeff-worker-ready"))
  (.setenv monkeypatch "DOEFF_WORKER_READY_FILE" (str path))
  (val coordinator (FakeCoordinator "unchanged" :draining True))
  (val link (! (watching-link coordinator tmp-path :watch False)))
  (<- (on-link link (polls 1)))
  (assert (= (.read-text path :encoding "utf-8") "ready\n") (.read-text path :encoding "utf-8"))
  (val boot-sh (str (/ (. (Path __file__) parent parent) "deploy" "boot.sh")))
  (val probe (subprocess.run ["sh" boot-sh] :env {"PATH" (os.environ.get "PATH" "") "ROLE" "ready" "DOEFF_WORKER_READY_FILE" (str path)}
                             :capture-output True))
  (assert (= probe.returncode 0) probe))


(deftest test-a-generation-that-cannot-take-the-elder-jobs-yet-keeps-the-pod-not-ready [#^ Path tmp-path monkeypatch]
  ;; 失敗ケース(AL-D2k — 2026-10-11 18:44 JST の node-h): 同じ名の前の世代がまだ動かしている job を、この世代が
  ;; まだ受け取れない間(返事の handoverPending)は、worker は readiness の file に ready を書かず、Pod の readinessProbe は NotReady と
  ;; 答える(Deployment は前の世代の Pod の削除を始めず、Service の振り先は前の世代の Pod のまま)。直す前: 最初の返事で ready を書き、
  ;; 前の世代の Pod が振り先から外れた後、その Pod で動く job へ 2〜7 分 届かなかった。
  (val path (/ tmp-path "doeff-worker-ready"))
  (.setenv monkeypatch "DOEFF_WORKER_READY_FILE" (str path))
  (val coordinator (FakeCoordinator "unchanged" :handover-pending True))
  (val link (! (watching-link coordinator tmp-path :watch False)))
  (<- (on-link link (polls 1)))
  (assert (not (.exists path)) "受け取れない間は ready を書かない")
  ;; 拍の止まる間に生存の合図の thread の送りの後の書きが ready の file を新しくする許しも置かない(coordinator_link の頭の註)。
  (assert (is link.state.life.ready-file None) link.state.life.ready-file)
  (val boot-sh (str (/ (. (Path __file__) parent parent) "deploy" "boot.sh")))
  (val probe (subprocess.run ["sh" boot-sh] :env {"PATH" (os.environ.get "PATH" "") "ROLE" "ready" "DOEFF_WORKER_READY_FILE" (str path)}
                             :capture-output True))
  (assert (!= probe.returncode 0) probe)
  ;; 受け取れる姿になった(handoverPending の無い返事)→ ready を書く。
  (setv coordinator.handover-pending False)
  (<- (on-link link (polls 1)))
  (assert (= (.read-text path :encoding "utf-8") "ready\n") (.read-text path :encoding "utf-8"))
  (assert (= link.state.life.ready-file (str path)) link.state.life.ready-file)
  ;; また受け取れなくなった返事は、許しを下ろす(thread の送りの後の書きが、拍の古い許しで Ready を延ばさない)。
  (setv coordinator.handover-pending True)
  (<- (on-link link (polls 1)))
  (assert (is link.state.life.ready-file None) link.state.life.ready-file))


(deftest test-a-superseded-reply-without-jobs-does-not-make-the-pod-ready [#^ Path tmp-path monkeypatch]
  ;; 失敗ケース(2026-12-02 の RollingUpdate): 退いた世代(superseded=True)で job が空の返事では ready の file を書かない
  ;; (新しい Pod が追い越された直後に job 0 件のまま Ready になり、Deployment が旧い Pod を消し始めるのを防ぐ)。
  ;; 一方、旧い Pod がまだ job を動かしている間(superseded=True ∧ jobs 非空)は ready を保つ(ready-settled は偽のまま)。
  (val path (/ tmp-path "doeff-worker-ready"))
  (.setenv monkeypatch "DOEFF_WORKER_READY_FILE" (str path))
  (val coordinator (FakeCoordinator "unchanged" :draining True :superseded True :jobs []))
  (val link (! (watching-link coordinator tmp-path :watch False)))
  (<- (on-link link (polls 1)))
  (assert (not (.exists path)) "superseded で job が空の返事は ready を書かない")
  (assert (is link.state.life.ready-file None) link.state.life.ready-file)
  (assert (not link.state.ready-settled) link.state.ready-settled)
  (val boot-sh (str (/ (. (Path __file__) parent parent) "deploy" "boot.sh")))
  (val probe (subprocess.run ["sh" boot-sh] :env {"PATH" (os.environ.get "PATH" "") "ROLE" "ready" "DOEFF_WORKER_READY_FILE" (str path)}
                             :capture-output True))
  (assert (!= probe.returncode 0) probe)
  ;; 旧い世代が job をまだ動かしている(superseded=True ∧ jobs 非空)→ ready を書くが、確定点 ready-settled は偽のまま。
  (setv coordinator.jobs [{"name" "w" "entry" "m" "revision" "r1" "peakMiB" 100}])
  (<- (on-link link (polls 1)))
  (assert (= (.read-text path :encoding "utf-8") "ready\n") (.read-text path :encoding "utf-8"))
  (assert (= link.state.life.ready-file (str path)) link.state.life.ready-file)
  (assert (not link.state.ready-settled) link.state.ready-settled)
  ;; 今の世代へ戻れば ready も ready-settled も真。
  (setv coordinator.superseded False coordinator.draining False coordinator.jobs [])
  (<- (on-link link (polls 1)))
  (assert link.state.ready-settled link.state.ready-settled))
