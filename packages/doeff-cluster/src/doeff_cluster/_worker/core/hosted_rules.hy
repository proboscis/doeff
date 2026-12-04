;;; 預かりの process(shared/intent/hosted_model — worker が job の process の木の外に起こす process)の判断: 置き場と口の path・id・層の
;;; 選び・持ち主の有無。I/O を持たない — 起こす・止める・覚え直すのは宿 worker/protocol/hosted_host。
;;;
;;; 置き場: 世代をまたいで分け合う dir(--shared-dir — 同じ機体の worker の 2 つの世代が並ぶ間も、次の世代が覚え直せる)の下の
;;; hosted/<id>。中に worker の記録(RECORD-NAME — id・pid・起こした刻の印・持ち主・層)と出力の file を置き、process の cwd にもする
;;; (process は socket や spool をここに置く)。worker が起き直したら、この dir を読んで覚え直す(待ちの子の置き場と同じ向き —
;;; warm_rules の warm-place)。
;;;
;;; 口: worker の世代ごとの unix socket。path は短い根の下(warm_rules の WARM-SOCKET-ROOT と同じ訳 — 分け合う dir の長さに依らず unix
;;; socket の上限の内)。job の子へ環境変数 SOCKET-VAR で渡す(job は自分を起こした世代の口へ頼む)。
;;;
;;; 持ち主の有無(hosted-owners): 持ち主の job の名が、この worker の最後に読めた宣言に在るか、この worker の job の process(退いた
;;; process を含む)が終わらずに居れば、持ち主は居る。どちらも無ければ居ない — 宣言から消え、process も全部終わった(居なくなった
;;; process の client は持ち主の job の process だけなので、client も無い)。時間の上限では判じない。job の process が落ちて起こし直しを
;;; 待つ間・版の入れ替えの間は宣言に名が在るので止めない。
;;;
;;; 終わった物の忘れ(hosted-ended-expired): 持ち主が居る間に自分で終わった預かりの process も、終わりを観測してから ENDED-KEEP-MS を
;;; 過ぎたら、宿が置き場を消して表から忘れる(Kubernetes の Job の ttlSecondsAfterFinished と同じ向き — 終わりの code と訳を頼み手が
;;; 一覧で読める間だけ保つ)。忘れないと置き場の dir と表の行が終わった数だけ積もり、置き場の根の走査と一覧の答えが積もった数に比例して
;;; 遅くなる(2026-12-01 の本番 — 置き場の dir 約 4 万個の 95% が 6 時間より前に終わった物で、一覧が答えずに切れた)。
(require doeff-hy.macros [defk val])
(require doeff-hy.record [defrecord])
(val MODULE-TAGS {:context "worker" :role "judgment"})
(import dataclasses [dataclass])  ; defrecord の展開が名指す
(import hashlib)
(import re)
(import doeff_cluster._shared.intent.hosted_model [HostedRefused])
(import posixpath)
(import doeff_cluster._worker.core.warm_rules [SOCKET-PATH-LIMIT WARM-SOCKET-ROOT])
(import doeff_cluster._worker.core.job_cgroup [SUBGROUP-NAME-MAX])

;; 分け合う dir の下の置き場の根の名。
(val HOSTED-DIR "hosted")
;; id の形(h- と 16 進 16 字 — 64 bit の乱数)。置き場の dir の名にそのまま入るので、形の外の名は頼みでも走査でも受けない。
(val ID-PREFIX "h-")
(val ID-BYTES 8)
(val ID-PATTERN (re.compile "h-[0-9a-f]{16}"))
;; 置き場の中の worker の記録と、process の標準出力・標準エラーの file の名。
(val RECORD-NAME "hosted.json")
(val OUTPUT-NAME "output.log")
;; process へ渡す環境変数の名(置き場の dir と id)。
(val PLACE-VAR "DOEFF_HOSTED_PLACE")
(val ID-VAR "DOEFF_HOSTED_ID")
;; job の子へ渡す、worker の口の socket の path の環境変数の名。
(val SOCKET-VAR "DOEFF_WORKER_HOSTED_SOCKET")
;; 止めの TERM から KILL までの猶予(ms)。
(val STOP-GRACE-MS 5000)
;; 終わった預かりの process を、終わりを観測してから忘れるまで保つ間(ms — 頭の註の終わった物の忘れ)。頼み手が終わりの code と訳を
;; 一覧で読む間(起こした直後に終わった物の訳を引く・掃除が終わった物を見分ける)より長く、積もる数(終わる数 × 保つ間)を小さく保つ。
(val ENDED-KEEP-MS 600000)
;; 口の socket の dir の名に入れる、置き場の根の sha256 の頭の桁数(warm_rules の WARM-SOCKET-DIGITS と同じ 96 bit)。
(val SOCKET-DIGITS 24)
;; 層の下の子の名の形(job_cgroup の job-subgroup-name と同じ字の組 — 名の長さの上限も同じ SUBGROUP-NAME-MAX)。
(val SUBGROUP-PATTERN (re.compile "[A-Za-z0-9_-]+"))
;; 層へ移れなかった預かりの process の終わりの code と、出力の file に書く訳の 1 行の頭(unplaced-detail が読む)。
(val UNPLACED-CODE 125)
(val UNPLACED-MARK "doeff-hosted-unplaced:")
;; 預かりの process を移る先へ移してから exec する sh($0 = 移る先の cgroup.procs)。sh の echo の書きの失敗は errno の文を落とす
;; (dash は何の断りも「I/O error」と出す)ので、書きは tee に任せ、tee の断りの文(path と strerror)を訳の 1 行にする。tee は $$(この
;; sh の pid — 部分 shell の中でも元の sh)を書くので、移るのはこの sh で、exec の後の命令も同じ cgroup に居る。
(val UNPLACED-SCRIPT
  (+ "why=$(echo $$ | tee \"$0\" 2>&1 >/dev/null) || { echo \"" UNPLACED-MARK " ${why:-$0 に書けない}\"; exit "
     (str UNPLACED-CODE) "; }; exec \"$@\""))


(defrecord HostedRecord
  "置き場の中の worker の記録 1 つ(起こした世代が書き、起き直した世代が読んで覚え直す): id・pid・start-ticks = process の起こした刻の印
   (machine の process の表の start-ticks — pid の使い回しを見分け、別の process へ合図を送らない)・owner = 持ち主の job の名・layer =
   置いた層の名(None = 置き分けていない)・place = 置き場の dir・started-ms = 起こした刻(epoch ms)・generation = 起こした worker の世代の印・
   subgroup = 置いた層の下の子の名(None = 層そのもの)。"
  {:tags {:context "worker" :role "type"}}
  (#^ str id)
  (#^ int pid)
  (#^ int start-ticks)
  (#^ str owner)
  (#^ (| str None) layer)
  (#^ str place)
  (#^ int started-ms)
  (#^ str generation)
  (setv #^ (| str None) subgroup None))


(defk hosted-root-of [shared]
  {:pre [(: shared str)] :post [(: % str)] :tags {:context "worker" :role "judgment"}}
  "分け合う dir(--shared-dir)から預かりの process の置き場の根を導くため(頭の註)。"
  (+ (.rstrip shared "/") "/" HOSTED-DIR))


(defk hosted-socket-dir-of [root]
  {:pre [(: root str)] :post [(: % str)] :tags {:context "worker" :role "judgment"}}
  "置き場の根から、口の socket を置く持ち主だけの dir(<短い根>/doeff-hosted-<根の sha256 の頭 24 桁>)を導くため。"
  (.format "{}/doeff-hosted-{}" WARM-SOCKET-ROOT (cut (.hexdigest (hashlib.sha256 (.encode root "utf-8"))) 0 SOCKET-DIGITS)))


(defk hosted-socket-of [root generation]
  {:pre [(: root str) (: generation str) (> (len generation) 0)] :post [(: % str)] :tags {:context "worker" :role "judgment"}}
  "置き場の根と worker の世代の印から、その世代の口の socket の path を導くため(同じ機体に並ぶ 2 つの世代は別の口を持つ)。上限を
   越える組み立ては ValueError で名指して断る(起動を断る — 黙って bind の断りまで運ばない)。"
  (val path (.format "{}/{}.sock" (! (hosted-socket-dir-of root)) generation))
  (val size (len (.encode path "utf-8")))
  (when (> size SOCKET-PATH-LIMIT)
    (raise (ValueError (.format "預かりの口の socket の path が {} byte で、unix socket の上限 {} byte を越える: {}" size SOCKET-PATH-LIMIT path))))
  path)


(defk hosted-id-of [noise]
  {:pre [(: noise bytes) (= (len noise) ID-BYTES)] :post [(: % str)] :tags {:context "worker" :role "judgment"}}
  "乱数の byte から預かりの process の id(h- と 16 進 16 字)を作るため。"
  (+ ID-PREFIX (.hex noise)))


(defk hosted-id? [text]
  {:pre [(: text str)] :post [(: % bool)] :tags {:context "worker" :role "judgment"}}
  "文字列が id の形か(頼みの id と走査の dir の名を、置き場の外を指さない形だけに絞るため)。"
  (is-not (.fullmatch ID-PATTERN text) None))


(defk hosted-place-of [root id]
  {:pre [(: root str) (: id str)] :post [(: % str)] :tags {:context "worker" :role "judgment"}}
  "置き場の根と id から 1 本の置き場の dir を導くため(形の外の id は ValueError — 置き場の外を指さない)。"
  (when (not (! (hosted-id? id)))
    (raise (ValueError (.format "預かりの process の id の形でない: {!r}" id))))
  (+ root "/" id))


(defk hosted-layer-procs [layers layer]
  {:pre [(: layers (| dict None)) (: layer (| str None))] :post [(: % (| str None HostedRefused))] :tags {:context "worker" :role "judgment"}}
  "頼みの層の名から、移る先の cgroup.procs の path を選ぶため。layers = 層の名 → cgroup.procs(None = 層の宣言の無い worker — native の
   機体・cgroup の無い macOS)。層を頼まない頼みと、層の宣言の無い worker では None(今の置き方のまま起こす — 頼み手の今の形
   〔層の dir が無ければ今の cgroup のまま〕と同じ)。宣言の在る worker で知らない層は断る(置けない process を黙って別の層で走らせない)。"
  (cond
    (or (is layer None) (is layers None)) None
    (in layer layers) (get layers layer)
    True (HostedRefused :detail (.format "この worker に cgroup の層 {!r} が無い(在る層: {})" layer (.join "," (sorted layers))))))


(defk hosted-subgroup-procs [procs subgroup]
  {:pre [(: procs str) (: subgroup (| str None))] :post [(: % (| str HostedRefused))] :tags {:context "worker" :role "judgment"}}
  "層の cgroup.procs(procs — hosted-layer-procs の答え)と頼みの子の名から、移る先の cgroup.procs を選ぶため。子の名が無ければ層そのもの。
   形の外の名(英数字・-・_ の外の字・空・SUBGROUP-NAME-MAX を越える)は断る(層の外や cgroup の file を指さない)。"
  (cond
    (is subgroup None) procs
    (and (<= (len subgroup) SUBGROUP-NAME-MAX) (is-not (.fullmatch SUBGROUP-PATTERN subgroup) None))
      (posixpath.join (posixpath.dirname procs) subgroup "cgroup.procs")
    True (HostedRefused :detail (.format "層の下の子の名の形でない: {!r}(英数字・-・_ で {} 字まで)" subgroup SUBGROUP-NAME-MAX))))


(defk inner-node-refusal [procs controllers]
  {:pre [(: procs str) (: controllers str)] :post [(: % (| HostedRefused None))] :tags {:context "worker" :role "judgment"}}
  "移る先の cgroup の cgroup.subtree_control の中身(controllers)から、そこへ process を置けるかを判じるため。cgroup v2 は子に controller を
   配る cgroup(中の node)へ process を移させない(no internal process — 書きは EBUSY で断られる)。配っていれば、移る前に path と訳で
   断る(失敗ケース: 層 clis の子に cpu を配る機体で、預けた process は移りの書きで落ち、頼み手は起動の合図の待ちが切れるまで知らなかった)。"
  (val handed (.split controllers))
  (when handed
    (return (HostedRefused :detail (.format "移る先 {} は子に controller({})を配る cgroup で、cgroup v2 は process を置かない(移りは EBUSY で断られる)— 層の下の子を名指す"
                                            (posixpath.dirname procs) (.join " " handed)))))
  None)


(defk hosted-placed-argv [procs argv]
  {:pre [(: procs str) (: argv tuple)] :post [(: % tuple)] :tags {:context "worker" :role "judgment"}}
  "預かりの process の argv を、移る先の cgroup.procs へ移ってから元の argv を exec する sh で包むため(UNPLACED-SCRIPT)。移れなければ
   sh は命令を走らせず、移る先の path と kernel の断りの文を UNPLACED-MARK の 1 行で出力の file へ書き、UNPLACED-CODE で終わる。"
  (+ #("/bin/sh" "-c" UNPLACED-SCRIPT procs) argv))


(defk unplaced-detail [code output]
  {:pre [(: code (| int None)) (: output str)] :post [(: % (| str None))] :tags {:context "worker" :role "judgment"}}
  "終わった預かりの process の終わりの code と出力の file の中身から、層へ移れずに終わった訳を読むため(UNPLACED-SCRIPT の 1 行 — 他の
   終わりは None)。"
  (when (!= code UNPLACED-CODE)
    (return None))
  (val lines (lfor line (.splitlines output) :if (.startswith line UNPLACED-MARK) (.strip (cut line (len UNPLACED-MARK) None))))
  (if lines (get lines -1) None))


(defk hosted-owners [jobs processes]
  {:pre [(: jobs tuple) (: processes tuple)] :post [(: % frozenset)] :tags {:context "worker" :role "judgment"}}
  "持ち主が居る job の名の集まりを作るため(頭の註): jobs = 最後に読めた宣言の job(JobSpec)・processes = この worker の job の
   process の観測(ProcessView — 終わっていない物の名と、退いた process の元の名)。"
  (frozenset (+ (tuple (gfor spec jobs spec.name))
                (tuple (gfor view processes :if (is view.exit-code None) view.name))
                (tuple (gfor view processes :if (and (is view.exit-code None) (is-not view.retired-from None)) view.retired-from)))))


(defk hosted-orphans [records owners]
  {:pre [(: records tuple) (: owners frozenset)] :post [(: % tuple)] :tags {:context "worker" :role "judgment"}}
  "持ち主の居ない預かりの process の id を並べるため。records = 覚えている記録(HostedRecord)の列・owners = hosted-owners の答え。"
  (tuple (gfor record records :if (not-in record.owner owners) record.id)))


(defk hosted-ended-expired [ended-ms now keep-ms]
  {:pre [(: ended-ms (| int None)) (: now int) (: keep-ms int)] :post [(: % bool)] :tags {:context "worker" :role "judgment"}}
  "終わった預かりの process を忘れる時かを判じるため(頭の註の終わった物の忘れ): ended-ms = 終わりを観測した刻(None = まだ終わって
   いない)・now = 今・keep-ms = 保つ間。"
  (and (is-not ended-ms None) (>= (- now ended-ms) keep-ms)))
