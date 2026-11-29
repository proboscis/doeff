;;; cluster を外から動かす契約の effect — 系を宣言する・Service の準備の状態を読む・job を落とす・worker や coordinator を止める
;;; (2026-10-03・ADR-DOE-CLUSTER-001 R8 の追補 (1)・#3020 の決め 1・#3029)。
;;;
;;;   (<- names (Redeclare system))            ; 系を宣言し直す(台数は job の :replicas — 答え = 宣言した Service の名の tuple)
;;;   (<- names (Redeclare system :environ {"tally" {"STEP" "3"}}))  ; その宣言し直しの job ごとの environ の上書きつき(#3131)
;;;   (<- r (RestartService "tally"))          ; 版を替えずに重ねて起こし直す(handoff の job — 答え = ServiceRestarted か RestartRefused)
;;;   (<- ready (ReadinessOf "tally"))         ; coordinator が数えている Service の準備の状態(ServiceReadiness)
;;;   (<- n (Crash "tally"))                   ; job の動いている process を全部 exit 1 で落とす(答え = 落とした数)
;;;   (<- r (AwaitReadiness "tally" "Ready" 60.0))      ; 準備の状態が Ready になるまで待つ(期限つき — 過ぎたら ReadinessWaitExpired・
;;;                                                      ;   担い手が落ちたと分かれば期限を待たずに ServiceFailed)
;;;   (<- p (AwaitJobProcess "tally" #(41) 60.0))       ; job の process のうち pid 41 の外の物が名乗られるまで待つ(起こし直しの次の process)
;;;
;;; 待つ effect は読み直しのループを Program に書かせないため(#3053 — 検と模擬は Delay を挟んで読み直さない)。期限は必ず
;;; 持ち、時間切れも値で返す(AwaitProcessEnded と同じ形 — 黙って待ち続けない)。sim は世界と coordinator の書きで起こし(読み直さない)、
;;; 手元の 1 台は handler が境界で coordinator を読んで待つ(detached-cluster の AwaitProcessEnded と同じ)。
;;;
;;; テストの Program はこの effect だけを使い、どの cluster に話すかを知らない。違いは handler が吸う(R8):
;;;   sim-cluster(sim/local.hy)… 同じ process の中の本物の coordinator と、偽の機体の上の本物の worker が答える。
;;;   手元の 1 台の cluster と k3s の cluster の handler は #3031〜#3034 で足す。壊す effect(Crash・KillWorker・StopWorker・
;;;   StopCoordinator・CrashCoordinator)に k3s の handler は答えない(R8 の追補 (3))。
;;;
;;; sim だけが答えられる観測(届いた報告の全部・process の履歴・網を切る・固める・5xx を返させる)は sim/local.hy に残す。
(require doeff-hy.macros [val])
(val MODULE-TAGS {:context "doeff-cluster" :role "intent"})
(require doeff-hy.macros [defeffect])
(require doeff-hy.record [defrecord])
(import dataclasses [dataclass])
(import doeff_cluster._shared.intent.service_model [System WithheldField])
(import doeff_cluster._shared.intent.job_model [JobPhase])


(defrecord ServiceReadiness
  "coordinator の Service の status の ready(ReadinessOf の答え)。state = Ready | NotReady | Unknown | Missing(Service が無い)・
   reason = その理由の 1 行。"
  (#^ str state)
  (#^ str reason))


(defeffect Redeclare
  "系を宣言し直す(版 = environ か引数を変えた系の値)。environ = その宣言し直しの job ごとの environ の上書き(job 名 → 名 → 値 —
   本番の declare と同じく宣言ごとにその系への上書きの全部で、足し合わせない。新しい系に無い job・宣言の :environ に無い名・文字列で
   ない値は断る — 最初の宣言と同じ規則・#3131)。dict のままなのは、sim-cluster の :environ と同じ形で、宣言を組む system-declaration
   の :environ がそのまま受けるため(環境変数の名と値は名前の決まった欄ではない)。None = handler の既定(sim-cluster は最初の宣言の
   上書き・手元の 1 台は上書き無し)。台数はこの effect の引数ではなく系の値が言う — 各 job の :replicas(0 = 取り下げ・1 = 動かす)が
   宣言の行に載り、3 つの handler(sim-cluster・手元の 1 台・配備)はそれを coordinator へ書く。取り下げは job の :replicas 0 の系を
   宣言し直す事(#3487 — 引数で台数を持つと、取り下げてあった Service へ台数を書かずに宣言し直した時に job が起きない取り違えが起きた・#3295)。
   revision = その宣言し直しの版(送り手の commit)。None = handler の既定(sim-cluster は最初の宣言の版)。置き先(needs・pin)を
   替える宣言し直しは、本番の declare と同じく新しい版で書く(coordinator は版を変えない置き先の書き換えを断る)。
   答え = 宣言した Service の名の tuple。"
  {:fields [(: system System) (: environ (| (get dict #(str (get dict #(str str)))) None) None) (: revision (| str None) None)]
   :answer (get tuple #(str ...))
   :tags {:context "doeff-cluster" :role "intent"}})

(defeffect DeclarationWithheld
  "Redeclare の宣言を書いた先の coordinator が受けない欄を除いて書いた、と呼び手へ知らせる(配備の handler deployed-cluster が、除いた残りを
   全部書けた後に出す)。services = 宣言した Service の名・withheld = 除いた欄(除く前の組の上限つき — coordinator がその欄を受ける版に
   成った後に declare.withheld-limit-written で書く材料)・coordinator-commit = 書いた先の coordinator の doeff の版(答えなければ None)。
   呼び手は知らせと負いに出す。答える handler の無い呼び手では答え手の無い effect として落ちる(除いた欄を黙って捨てない)。答え = None。"
  {:fields [(: services (get tuple #(str ...))) (: withheld (get tuple #(WithheldField ...))) (: coordinator-commit (| str None) None)]
   :answer None
   :tags {:context "doeff-cluster" :role "intent"}})

(defrecord ServiceRestarted
  "RestartService の答え(起こし直しを書いた): name = Service の名・mark = 書いた印(Service の spec の環境変数 RESTART_MARK の値 — 起こし直すたびに
   1 ずつ増える。宣言し直すと印は消える)。"
  (#^ str name)
  (#^ str mark))

(defrecord RestartRefused
  "RestartService の答え(起こし直しを書かなかった): name = Service の名・reason = 重ねて起こし直せない理由の 1 行(Service が無い・台数 0 の取り下げ・
   入れ替えの形が handoff でない)。何も書いていない。"
  (#^ str name)
  (#^ str reason))

(defeffect RestartService
  "Service name を、版を替えずに重ねて起こし直す(手で起こし直す時の「止めてから起こす」replicas 1→0→1 の替わり — 受ける相手の居ない間を作らない)。
   Service の spec の環境変数 RESTART_MARK を 1 つ進めて書く — 子の環境変数は spec の指紋(spec-hash)に入るので、入れ替えの形が handoff の job は
   新の process を旧と並べて起こし、新が Ready と数えられた後に旧を止める(版を替える入れ替えと同じ道)。印以外の spec(版・引数・台数・所有者・
   readiness)は読んだまま書く。入れ替えの形が recreate の job・台数 0 の job・無い Service には書かず RestartRefused を返す(recreate は重ねる道が無く、
   印を書くと止めてから起こすうえに次の宣言し直しでもう 1 度起こし直される)。印は次の宣言し直しで宣言の値へ戻る(handoff の job はその時も重なる)。
   答え = ServiceRestarted か RestartRefused。"
  {:fields [(: name str)]
   :answer (| ServiceRestarted RestartRefused)
   :tags {:context "doeff-cluster" :role "intent"}})

(defeffect ReadinessOf
  "coordinator が数えている Service name の準備の状態(ServiceReadiness)。"
  {:fields [(: name str)]
   :answer ServiceReadiness
   :tags {:context "doeff-cluster" :role "intent"}})

(defrecord ReadinessWaitExpired
  "timeout-seconds の間に Service name の準備の状態が state にならなかった(AwaitReadiness の答え — 時間切れも値で返す)。last = 最後に
   読んだ準備の状態(なぜ届かないかの手がかり)。"
  (#^ str name)
  (#^ str state)
  (#^ ServiceReadiness last)
  (#^ float waited-seconds))


;; AwaitReadiness が「落ちた」と数える担い手の行の phase(#3668 の (a)・cisco-c8 の可 2026-10-05 23:2x)。coordinator が版の判定を
;; Blocked にした時(status.version.state — 前の版の行・置き先の無さは Blocked に数えない判断を coordinator が先にしている)だけ読む。
;; 落ちて起こし直す途中(backoff)・止めを確かめられない(stop-unconfirmed)・終わった(finished)は数えない — Crash の後に Ready の戻りを
;; 待つ筋書きが早まって「落ちた」を受けないため。worker が撃ち直す env-failed(retryable)は coordinator が Updating と数えるので届かない。
;; 機体の memory の見張りに続けて止められて worker が起こし直さない job(memory-killed)も、待っても戻らないので「落ちた」と数える。
(val FAILED-PHASES (frozenset #(JobPhase.ENV-FAILED JobPhase.CODE-FAILED JobPhase.PROBE-FAILED JobPhase.HANDOFF-ABANDONED
                                JobPhase.MEMORY-KILLED)))


(defrecord ServiceFailed
  "Service name の担い手の行が、待っている間に FAILED-PHASES の phase で止まり、coordinator が版の判定を Blocked にした(AwaitReadiness の
   答え — 期限を待たずに、分かった時点で返す)。state = 待っていた準備の状態・phase = 担い手の行の phase(FAILED-PHASES のどれか)・
   failure-kind = env-failed の
   失敗の種類(EnvFailureKind の綴り — 他の phase では None)・reason = coordinator の版の判定の理由(status.version.reason)・last = 最後に
   読んだ準備の状態・waited-seconds = 待った秒。続けるか戻すかは使い手(回の Program)が決める。"
  (#^ str name)
  (#^ str state)
  (#^ JobPhase phase)
  (#^ (| str None) failure-kind)
  (#^ str reason)
  (#^ ServiceReadiness last)
  (#^ float waited-seconds))


(defrecord JobProcessSeen
  "job の process が名乗られた(AwaitJobProcess の答え)。pid = その process の番号(sim = sim の中の番号・手元の 1 台 = coordinator の
   /state に worker が名乗った pid)。"
  (#^ str job)
  (#^ int pid))


(defrecord JobProcessWaitExpired
  "timeout-seconds の間に job の process のうち pid が excluding に無い物が名乗られなかった(AwaitJobProcess の答え — 時間切れも値で返す)。"
  (#^ str job)
  (#^ (get tuple #(int ...)) excluding)
  (#^ float waited-seconds))


(defeffect AwaitReadiness
  "Service name の準備の状態(ReadinessOf と同じ読み)が state になるまで待つ。timeout-seconds = 待つ上限の秒(0 = 待たずに今の姿を
   読む)。答え = state になった時の ServiceReadiness・state になる前に担い手が落ちたと分かった時の ServiceFailed(期限を待たない)・
   ReadinessWaitExpired のどれか。"
  {:fields [(: name str) (: state str) (: timeout-seconds float)]
   :answer (| ServiceReadiness ServiceFailed ReadinessWaitExpired)
   :tags {:context "doeff-cluster" :role "intent"}})

(defeffect AwaitJobProcess
  "job の process のうち pid が excluding に無い物が名乗られるまで待つ(excluding が空なら最初の process — 起こし直しを見るには落とす前の
   pid を渡す)。timeout-seconds = 待つ上限の秒。答え = JobProcessSeen か JobProcessWaitExpired。"
  {:fields [(: job str) (: excluding (get tuple #(int ...))) (: timeout-seconds float)]
   :answer (| JobProcessSeen JobProcessWaitExpired)
   :tags {:context "doeff-cluster" :role "intent"}})

(defeffect Crash
  "job name の動いている process を全部 exit 1 で落とす(子の異常終了)。答え = 落とした数。"
  {:fields [(: name str)]
   :answer int
   :tags {:context "doeff-cluster" :role "intent"}})

(defeffect KillWorker
  "worker name が node ごと死ぬ — 動いている子 process は全部 exit -9 で止まり(中で Spawn した task も)、heartbeat が止まる
   (coordinator は lease の後に生きていないと数える)。答え = 止めた process の数(もう死んでいれば 0)。"
  {:fields [(: name str)]
   :answer int
   :tags {:context "doeff-cluster" :role "intent"}})

(defeffect StopWorker
  "worker name を優雅に止める(SIGTERM — 宣言を空として全 job を止めの手順で回収し、lease を返して抜ける)。抜けるまで待つ。答え = None。"
  {:fields [(: name str)]
   :answer None
   :tags {:context "doeff-cluster" :role "intent"}})

(defeffect StopCoordinator
  "coordinator を次の拍で優雅に止め(止めの合図 — 取った要求には返事を済ませる)、seconds 秒止めてから作り直す(同じ置き場から読み直す)。
   止まっている間の要求は接続の失敗。答え = None(止まるのは次の拍)。"
  {:fields [(: seconds float)]
   :answer None
   :tags {:context "doeff-cluster" :role "intent"}})

(defeffect CrashCoordinator
  "coordinator の次の Persist を失敗させる(fsync の失敗 — 返事をせずに落ちる。取った要求の送り手には接続の失敗・その拍の書きは置き場に
   残らない)。seconds 秒の後に同じ置き場から読み直して作り直す。答え = None(落ちるのは次の書き)。"
  {:fields [(: seconds float)]
   :answer None
   :tags {:context "doeff-cluster" :role "intent"}})
