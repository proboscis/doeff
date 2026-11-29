;;; 機体の memory の見張りの判断— 機体と container の memory の読みの綴りを数にし、job ごとの memory を process の木で
;;; 数え、機体の memory が尽きかけた時に先に止める木を選ぶ。I/O を持たない(読みは worker/protocol/memory_watch が効果で集める)。
;;;
;;; 何のためか: node-a と node-h で、1 つの job が memory を食うと機体の全体が reclaim の thrash で数十秒〜数十分止まり、worker も coordinator も
;;; 応えなくなった(4 回・OOM kill は起きない)。誰が食ったかは 10 分ごとの測りの間に落ちて読めなかった。見張りは 5 秒ごとに job ごとの
;;; memory を数えて最大を残し、機体の空きが閾を割ったら job の木の中のいちばん大きい単位を、kernel より先に止める。
;;;
;;; 止める単位(_kill-units — 根 = shim か待ちの子 A は止めない):
;;;   task(名が task/ で始まる job)  根の下の全部で 1 つ(TASK — task は 1 回の仕事なので丸ごと止める)。
;;;   常駐の job  根から、いちばん大きい子の木が今の木の DOMINANT-SHARE 以上で、今の process 自身の rss 以上の間は、その子へ下りる
;;;               (包みの uv・job の本体・memory を食った子へ)。着いた所を集まりの点とする。単位 = 下りなかった兄弟の木(BRANCH — shim が
;;;               引き取った孤児も)と、集まりの点の子ごとの木(BRANCH — 子を並べて走らせる job なら子の木 1 本ずつ)と、集まりの点の
;;;               process だけ(子が在れば BODY — job の本体・子が無ければ LEAF — 食った道具そのもの)。
;;; 止める順(victim-of): BRANCH・LEAF・TASK のいちばん大きい物が先(job の本体を止めると、その job の子が全部止まる)。それが
;;; min-victim-bytes 未満の時だけ BODY のいちばん大きい物。
;;; 急ぎの task(2026-11-11): 置き先が heartbeat の返事の task の行で運ぶ優先(priority)が URGENT-PRIORITY 以上の task の単位は、ほかの
;;; 止める候補が 1 つも無い時だけ選ぶ(victim-of の urgent)。訳: 本番へ届ける急ぎの task は機体の中でいちばん大きい単位になりやすく、
;;; 大きさの順だけで選ぶと、同じ機体で作り直せる task が走り続ける間に急ぎの task が止められた(2026-11-11 の 15〜16 時に 14 分で 5 本)。
;;; 要りの越えの止め(eviction_rules の over-need-tasks)も同じに、急ぎの task を後に並べる。
;;; 止める候補: task の単位と、宣言の外の process(返事の宣言に名の無い根 — 宣言から外れて止まる途中の process。退いた世代の改名した
;;; process は退く前の job の宣言で判じる — declared-roots)の単位は全部。常駐の job の単位は、その job の今の memory が基準の大きさ(steady-base — 下)の steady-ratio 倍以上の
;;; 時だけ。平常の大きさで動く常駐の job を止めても、機体の空きの不足が worker の外(他の Pod)から来た時は
;;; 直らず、起こし直された job が同じ大きさに戻ってまた止められるだけだから(10-24 node-a で 2 時間に 11 回)。平常の大きさより
;;; steady-ratio 倍未満の速さで太る job は止める候補にならない(平常の大きさが後を追う)— 見張りが止めるのは、平常から急に跳ねた物。
;;; 基準の大きさ(steady-base — 2026-11-12): 平常の大きさ(JobSteady — 前の最大の行の間ごとの最大のいちばん大きい物)と、宣言の memory の
;;; 山(下の宣言の内)の大きい方。常駐の job は必ず宣言の山を持つので、基準は必ず在る(worker は宣言の山 peakMiB の無い job の行を持つ
;;; 返事を読めない返事として断る — worker/protocol/declared.declared-job-spec。coordinator も欄の無い宣言・保存の行を置かない —
;;; 2026-11-15。前は基準の無い常駐の job を候補にしたので、旧い保存の行から読んだ宣言の山の無い job は、worker の起動の直後の DANGER の
;;; 機体で平常の大きさで動いていても止められえた)。宣言の山を基準に入れる訳: 平常の大きさは worker の process の中だけに
;;; 在り、worker の起動で空になる。見張りが止めた間の最大は平常に残さないので、DANGER のまま止められ続ける job は平常の大きさを
;;; 覚えられない。前は平常の大きさがまだ無い job を、宣言の山を少しでも越えていれば候補にしたので、宣言 565 MiB で 591 MiB の常駐の job
;;; が、worker の起動の直後の DANGER の機体で 7 分に 5 回止められ、起こし直しが止まった(2026-11-11 19:14〜19:21 UTC — 不足は worker の
;;; 外から来ていて、止めても空きは戻らなかった)。宣言の山は worker の起動をまたいで残る(heartbeat の返事が運ぶ)ので、起動の直後も
;;; 暇な時間(平常の大きさが宣言より小さい)の後も、宣言の山の steady-ratio 倍未満の job は止める候補にならない。
;;; 宣言の内(within-declared? — 2026-11-11): 常駐の job の今の memory が宣言の memory の山(JobRoot.declared-bytes —
;;; job の宣言の peak-mib を coordinator が heartbeat の返事で運ぶ)以下なら、平常の大きさに依らず、その job の単位を止める候補にしない
;;; (平常の比べからも群れの止めからも外す — 置き先が宣言の山を数えて置いた job は、宣言の内で動く限り止めない。暇な時間の後に宣言の内で
;;; 太った job が、観測から決まる平常の大きさの steady-ratio 倍を越えて止められうるのは保証にならない)。宣言を越えた job は
;;; 基準の大きさ(上)で判じる。宣言の外の process と task は全部が候補(上の止める候補)。
;;; 群れの止め(swarm-of): 止める候補の単位が無い(どれも min-victim-bytes 未満か平常の大きさの job の物)のに、
;;; 1 つの job の木が機体の全量の swarm-share 以上を持ち、worker の外の使用量より大きい時は、その job の BODY 以外の単位を大きい順に、
;;; 機体の空きを DANGER の線(danger-available)の上へ min-victim-bytes ぶん戻す量まで足して、まとめて止める。訳: CLI を多数並べて走らせる常駐の
;;; job は、CLI の木と、shim に引き取られた道具の子が数百の小さい単位に割れ、1 つずつはどれも 512 MiB 未満なのに、和は機体の
;;; 半分を越える(2026-10-23 20:36〜20:46 UTC の node-h — 見張りの最大の単位 260 MiB のまま機体の空き 11 GB・PSI full 68% で機体ごと
;;; 約 3 分止まり、その job が止まって終わって子の CLI の仕事が全部切れた)。BODY(job の本体)は止めない — 群れの止めは job の
;;; 子を減らして、job そのものと残りの子を生かす。worker の外の使用量より小さい job を止めない訳は平常の大きさの止めと同じ(不足が
;;; worker の外から来た時に、job の子を止めても戻らない)。平常の大きさは問わない(群れの job は止める単位を小さく割るので、平常の
;;; 大きさの比べでは止める候補にならず、DANGER のまま機体が止まる)。宣言の内の job(上の宣言の内)には当てない。
;;; task の今の使いの数え(charged-uses — 2026-11-30): job の名の子 cgroup に置いた task(JobRoot.group)の今の使いは、木の rss の和でなく
;;; 子の memory.stat の anon + shmem(charged-bytes-of)で数える。訳: 待ちの子から分かれた task の木は、待ちの子が読み込んだ module と heap
;;; の頁を copy-on-write で分け合い、rss はその頁を process ごとに数える — 木の rss の和は PSS の和の約 3.1 倍で(955/304・799/181 MiB)、
;;; 書いて写した頁の無い待ちの B だけで 685〜702 MiB を名乗り、task の今の使いと山と coordinator の学ぶ要りを押し上げた。cgroup は頁を
;;; 最初に触った cgroup に課金するので、待ちの子(共有の子)の頁は task に数わらず、task が書いて写した頁だけが数わる(ADR-DOE-CLUSTER-006 が
;;; Pod の run に定めた学びの値と同じ数え方 — page cache は数えない)。子の無い task(job の子へ置き分けない worker・子を作れなかった・
;;; 頼みの cgroup を受けない版の待ちの子から分けた)と、memory.stat を読めない子だけは木の rss の和のまま数え、JobUse.charged が偽になる
;;; (heartbeat が欄 taskMemoryByTreeRss に名乗る)。止める単位の大きさは今までどおり木の rss で数える(止めの選びは process の木の単位)。
(require doeff-hy.macros [defk val])
(require doeff-hy.record [defrecord defenum])
(val MODULE-TAGS {:context "worker" :role "judgment"})
(import dataclasses [dataclass replace])  ; dataclass = defrecord の展開が名指す
(import enum [StrEnum])  ; defenum の展開が名指す
(import bisect [bisect-left])
(import operator [attrgetter])
(import itertools [accumulate chain groupby islice repeat takewhile])
(import doeff_traverse [sequence])
(import doeff_core_effects [ProcRow])
(import doeff_cluster._shared.core.memory_limits [MIB MemoryLimits danger-line-mib compartments-ceiling-mib])


;; 機体の memory の様子(閉じた型): CALM = 余裕がある・TIGHT = 逼迫(log だけ — 次の段の重い task の見送りの印)・DANGER = 尽きかけ
;; (いちばん大きい単位を止める)。
(defenum MemoryLevel CALM TIGHT DANGER)

;; 止める単位の種類(閉じた型 — 頭の註): BRANCH = 子の木・LEAF = 子の無い集まりの点・BODY = 子の在る集まりの点の process だけ・
;; TASK = task の根の下の全部。
(defenum UnitKind BRANCH LEAF BODY TASK)

;; 根から下りる時の、いちばん大きい子の木が今の木に占める割合の最低。
(val DOMINANT-SHARE 0.5)
;; task の名の頭(doeff-cluster の task の job の名 — task/<id>)。
(val TASK-PREFIX "task/")
;; 待機の process の名乗り: 起こし手の命令の名(comm または cmdline の頭)・待ちの子の入口の module の名の末尾
;; (綴りの正本 = warm_rules.hy の warm-child-argv)・heartbeat の measured の欄 jobUses に名乗る予約の job の名。
(val WARM-LAUNCHER "uv")
(val WARM-ENTRY-SUFFIX ".warm_child")
(val WARM-JOB-NAME "warm-child")
;; 急ぎの優先の下限(頭の註の急ぎの task — coordinator の measured_room.KEEP-NOW-PRIORITY と同じ値。置き先が heartbeat の返事の task の行の
;; priority で運ぶ優先がこの値以上の task を、見張りはほかの候補が残る間は止めない)。
(val URGENT-PRIORITY 1)


(defrecord NodeMemory
  "機体の memory の読み: total-bytes = MemTotal・available-bytes = MemAvailable・some-avg10 / full-avg10 = /proc/pressure/memory の
   some と full の avg10(%)— PSI の無い機体は None。"
  {:check [(> total-bytes 0) (>= available-bytes 0)]}
  (#^ int total-bytes)
  (#^ int available-bytes)
  (#^ (| float None) some-avg10)
  (#^ (| float None) full-avg10))


(defrecord LayerMemory
  "container の cgroup の中の層 1 つ(deploy/boot.sh の「cgroup の層」)の memory の読み: name = 層の名・current-bytes = その層の
   memory.current(読めなければ None)。"
  (#^ str name)
  (#^ (| int None) current-bytes))


(defrecord ContainerMemory
  "worker の container の cgroup(v2)の memory の読み: current-bytes = memory.current・peak-bytes = memory.peak(読めない機体は None)・
   layers = 層ごとの memory.current(LayerMemory の列 — 宣言の順・層の無い worker は空)。"
  (#^ (| int None) current-bytes)
  (#^ (| int None) peak-bytes)
  (setv #^ (get tuple #(LayerMemory ...)) layers #()))


(defrecord JobRoot
  "worker が起こした job の根の process 1 つ(name = job の名・pid = 根の pid — shim か待ちの子から分けた子 A・started-ms = 根を起こした刻
   〔worker の壁の時計の epoch ms — None = 知らない〕・retired-from = 退いた世代の process の退く前の job の名〔退いた process は名を
   変えて走り続ける — None = 退いていない〕・declared-bytes = job の宣言の memory の山〔byte — None = 宣言の外の process。見張りが
   declared-roots で添える — 頭の註の宣言の内〕・group = task を置いた job の名の子の cgroup の dir〔None = 子に置いていない — 頭の註の
   task の今の使いの数え〕)。"
  (#^ str name)
  (#^ int pid)
  (setv #^ (| int None) started-ms None)
  (setv #^ (| str None) retired-from None)
  (setv #^ (| int None) declared-bytes None)
  (setv #^ (| str None) group None))


(defk declared-roots [roots declared]
  {:pre [(: roots tuple) (: declared dict)] :post [(: % tuple)] :tags {:context "worker" :role "judgment"}}
  "job の根(roots)に、宣言の memory の山(declared = job の名 → byte — 最後に読めた heartbeat の返事の物)を添えるため(頭の註の
   宣言の内)。退いた世代の process は退く前の job の名(retired-from)の宣言で引く(入れ替えの間も同じ job の宣言の内で動く)。宣言に名の
   無い根(task・宣言から外れて止まる途中の process)は宣言の外。"
  (tuple (gfor root roots (replace root :declared-bytes (.get declared (or root.retired-from root.name))))))


(defk task-root? [root]
  {:pre [(: root JobRoot)] :post [(: % bool)] :tags {:context "worker" :role "judgment"}}
  "job の根が task の物かを、名の頭(TASK-PREFIX)で判じるため。"
  (.startswith root.name TASK-PREFIX))


(defrecord JobUse
  "job 1 つの memory の今(job = job の名・pid = 根の pid・bytes = 根の木の rss の和か、charged が真なら job の子 cgroup の anon + shmem・
   processes = 木の process の数・declared-bytes = 根の宣言の memory の山〔JobRoot.declared-bytes — None = 宣言なし〕・charged = bytes を
   子の cgroup で数えたか〔頭の註の task の今の使いの数え〕)。"
  (#^ str job)
  (#^ int pid)
  (#^ int bytes)
  (#^ int processes)
  (setv #^ (| int None) declared-bytes None)
  (setv #^ bool charged False))


(defk within-declared? [job uses]
  {:pre [(: job str) (: uses tuple)] :post [(: % bool)] :tags {:context "worker" :role "judgment"}}
  "常駐の job(名 job)の今の memory(uses の同じ名の和)が宣言の memory の山以下かを判じるため(頭の註の宣言の内 — 真なら、その job の
   単位を止める候補にしない)。task・宣言の無い job・uses に無い job は偽。"
  (val declared (tuple (gfor use uses :if (and (= use.job job) (is-not use.declared-bytes None)) use.declared-bytes)))
  (and (not (.startswith job TASK-PREFIX)) (bool declared)
       (<= (sum (gfor use uses :if (= use.job job) use.bytes)) (max declared))))


(defrecord KillUnit
  "止める単位 1 つ(頭の註): job = 属する job の名・kind = 種類・head = 単位の頭の process・bytes = 単位の rss の和・
   members = 単位の process(頭が先)。"
  (#^ str job)
  (#^ UnitKind kind)
  (#^ ProcRow head)
  (#^ int bytes)
  (#^ (get tuple #(ProcRow ...)) members))


(defrecord JobSteady
  "job 1 つ(名ごと)の平常の大きさ: job = job の名・bytes = 前の最大の行の間ごとの job の memory の最大のいちばん大きい物(見張りが
   止めた間の最大は入れない — 跳ねた大きさを平常にしない)。"
  (#^ str job)
  (#^ int bytes))


(defk steady-sizes [windows]
  {:pre [(: windows tuple)] :post [(: % tuple)] :tags {:context "worker" :role "judgment"}}
  "前の最大の行の間ごとの job の最大(windows = 間ごとの JobSteady の列の列)を、job の名ごとの平常の大きさ(いちばん大きい物 — 名の
   昇順)にするため。"
  (val names (sorted (sfor window windows steady window steady.job)))
  (tuple (gfor name names
               (JobSteady :job name :bytes (max (gfor window windows steady window :if (= steady.job name) steady.bytes))))))


(defk declared-peak [job uses]
  {:pre [(: job str) (: uses tuple)] :post [(: % (| int None))] :tags {:context "worker" :role "judgment"}}
  "job(名 job)の宣言の memory の山(byte — uses の同じ名の declared-bytes)を引くため。None = 宣言の外の process(頭の註の止める候補)か
   task か uses に無い名。"
  (val declared (tuple (gfor use uses :if (and (= use.job job) (is-not use.declared-bytes None)) use.declared-bytes)))
  (if declared (max declared) None))


(defk steady-base [job declared steadies]
  {:pre [(: job str) (: declared int) (: steadies tuple)] :post [(: % int)] :tags {:context "worker" :role "judgment"}}
  "常駐の job(名 job・宣言の memory の山 declared byte)の今の memory を比べる基準の大きさを求めるため(頭の註の基準の大きさ): 平常の
   大きさ(steadies の同じ名)と宣言の山の大きい方。"
  (max (+ #(declared) (tuple (gfor s steadies :if (= s.job job) s.bytes)))))


(defk beyond-steady? [unit uses steadies limits]
  {:pre [(: unit KillUnit) (: uses tuple) (: steadies tuple) (: limits MemoryLimits)] :post [(: % bool)]
   :tags {:context "worker" :role "judgment"}}
  "単位が止める候補かを判じるため(頭の註): TASK と宣言の外の process(declared-peak が None)の単位は候補。常駐の job の単位は、その
   job の今の memory が宣言の memory の山以下なら候補でない(within-declared? — 頭の註の宣言の内)。宣言を越えた job の単位は、今の
   memory(uses の同じ名の和)が基準の大きさ(steady-base — 平常の大きさと宣言の山の大きい方)の steady-ratio 倍以上の時に候補。"
  (when (= unit.kind UnitKind.TASK)
    (return True))
  (<- declared (| int None) (declared-peak unit.job uses))
  (when (is declared None)
    (return True))
  (<- within bool (within-declared? unit.job uses))
  (when within
    (return False))
  (<- base int (steady-base unit.job declared steadies))
  (val now (sum (gfor use uses :if (= use.job unit.job) use.bytes)))
  (>= now (* limits.steady-ratio base)))


(defk spared-steady [units uses steadies limits]
  {:pre [(: units tuple) (: uses tuple) (: steadies tuple) (: limits MemoryLimits)] :post [(: % tuple)]
   :tags {:context "worker" :role "judgment"}}
  "min-victim-bytes 以上の単位を持つのに、基準の大きさ(steady-base)の steady-ratio 倍未満で動くので止める候補にしなかった job の
   基準の大きさ(JobSteady — 名の昇順)を並べるため(止める単位が無い時の log に、止めなかった job を名指す)。"
  ;; 大きさを先に問う(小さい単位は数万に割れうるので、単位ごとに beyond-steady? を呼ばない)。
  (val large (tuple (gfor unit units :if (>= unit.bytes limits.min-victim-bytes) unit)))
  (<- beyond tuple (sequence (gfor unit large (beyond-steady? unit uses steadies limits))))
  (<- declared tuple (spared-declared uses limits))
  (val names (sorted (- (frozenset (gfor #(unit candidate) (zip large beyond) :if (not candidate) unit.job))
                        (frozenset (gfor use declared use.job)))))
  ;; 宣言の外の process の単位は候補なので、ここに残る名は宣言の在る常駐の job だけ。
  (<- declareds tuple (sequence (gfor name names (declared-peak name uses))))
  (<- bases tuple (sequence (gfor #(name declared) (zip names declareds) (steady-base name declared steadies))))
  (tuple (gfor #(name base) (zip names bases) (JobSteady :job name :bytes base))))


(defk spared-declared [uses limits]
  {:pre [(: uses tuple) (: limits MemoryLimits)] :post [(: % tuple)] :tags {:context "worker" :role "judgment"}}
  "今の memory が min-victim-bytes 以上なのに、宣言の内で動くので止める候補にしなかった常駐の job の今(JobUse — 名の昇順・名ごとに
   1 つ)を並べるため(止める単位が無い時の log に、止めなかった job を名指す — 頭の註の宣言の内)。"
  (val names (sorted (sfor use uses :if (>= use.bytes limits.min-victim-bytes) use.job)))
  (<- within tuple (sequence (gfor name names (within-declared? name uses))))
  (tuple (gfor #(name inside) (zip names within) :if inside (next (gfor use uses :if (= use.job name) use)))))


(defk mib-of [size]
  {:pre [(: size int)] :post [(: % int)] :tags {:context "worker" :role "judgment"}}
  "log に書く byte の数を MiB(切り捨て)にするため。"
  (// size MIB))


(defk meminfo-kib [text key]
  {:pre [(: text str) (: key str)] :post [(: % int)] :tags {:context "worker" :role "judgment"}}
  "/proc/meminfo の中身から key の行の値(kB)を読むため。行が無い・数でないなら ValueError(黙って 0 にしない)。"
  (val found (lfor line (.splitlines text) :setv parts (.split line) :if (and parts (= (get parts 0) (+ key ":"))) parts))
  (when (or (not found) (< (len (get found 0)) 2) (not (.isdigit (get (get found 0) 1))))
    (raise (ValueError (.format "/proc/meminfo に {} の行が無いか数でない" key))))
  (int (get (get found 0) 1)))


(defk pressure-avg10 [text kind]
  {:pre [(: text str) (: kind str) (in kind #{"some" "full"})] :post [(: % float)] :tags {:context "worker" :role "judgment"}}
  "/proc/pressure/memory の中身から kind(some か full)の行の avg10(%)を読むため。行か欄が無いなら ValueError。"
  (val values (lfor line (.splitlines text) :setv parts (.split line) :if (and parts (= (get parts 0) kind))
                    field (cut parts 1 None) :if (.startswith field "avg10=") (cut field 6 None)))
  (when (not values)
    (raise (ValueError (.format "/proc/pressure/memory に {} の avg10 が無い" kind))))
  (float (get values 0)))


(defk node-memory-of [meminfo pressure]
  {:pre [(: meminfo str) (: pressure (| str None))] :post [(: % NodeMemory)] :tags {:context "worker" :role "judgment"}}
  "/proc/meminfo の中身と /proc/pressure/memory の中身(PSI の無い機体は None)を機体の memory の読みにするため。"
  (<- total int (meminfo-kib meminfo "MemTotal"))
  (<- available int (meminfo-kib meminfo "MemAvailable"))
  (var some None)
  (var full None)
  (when (is-not pressure None)
    (<- read-some float (pressure-avg10 pressure "some"))
    (<- read-full float (pressure-avg10 pressure "full"))
    (:= some read-some)
    (:= full read-full))
  (NodeMemory :total-bytes (* total 1024) :available-bytes (* available 1024) :some-avg10 some :full-avg10 full))


(defk cgroup-bytes-of [text]
  {:pre [(: text (| str None))] :post [(: % (| int None))] :tags {:context "worker" :role "judgment"}}
  "cgroup の memory の file 1 つの中身(読めなければ None)を byte の数にするため。数でない中身は None(memory.max の max など)。"
  (val stripped (if (is text None) "" (.strip text)))
  (if (.isdigit stripped) (int stripped) None))


(defk memory-level [node limits]
  {:pre [(: node NodeMemory) (: limits MemoryLimits)] :post [(: % MemoryLevel)] :tags {:context "worker" :role "judgment"}}
  "機体の memory の様子を閾で 3 つに分けるため(MemoryLimits の註)。PSI の無い機体は空きだけで判じる。"
  (val ratio (/ node.available-bytes node.total-bytes))
  (val full (if (is node.full-avg10 None) 0.0 node.full-avg10))
  (cond
    (< ratio limits.danger-available) MemoryLevel.DANGER
    (and (< ratio limits.danger-pressured-available) (>= full limits.danger-full-avg10)) MemoryLevel.DANGER
    (or (< ratio limits.tight-available) (>= full limits.tight-full-avg10)) MemoryLevel.TIGHT
    True MemoryLevel.CALM))


(defrecord ProcTree
  "process の表の木の形: by-pid = 行の pid の昇順(pid ごとに 1 行)・pids = その pid の列・children = ppid → 子の行(pid の昇順 — 子の
   在る process だけ)。行は二分探索で、子は 1 度で引く(子を毎回 表の全部から探すと行の数の 2 乗)。"
  (#^ (get tuple #(ProcRow ...)) by-pid)
  (#^ (get tuple #(int ...)) pids)
  (#^ (get dict #(int tuple)) children))


(defk proc-tree-of [rows]
  {:pre [(: rows tuple)] :post [(: % ProcTree)] :tags {:context "worker" :role "judgment"}}
  "表の行を、木をたどる並びつきの形にするため(ProcTree の註)。同じ pid の行が 2 つ在れば後の行を使う(pid ごとに 1 行なら、根の外の
   行は親が 1 つで、木をたどって 2 度は届かない — _walk-of の註)。"
  (val unique (.values (dfor r rows r.pid r)))
  (val by-pid (tuple (sorted unique :key (attrgetter "pid"))))
  (val by-parent (sorted unique :key (attrgetter "ppid" "pid")))
  (ProcTree :by-pid by-pid :pids (tuple (map (attrgetter "pid") by-pid))
            :children (dfor #(ppid kids) (groupby by-parent :key (attrgetter "ppid")) ppid (tuple kids))))


(defk row-of [tree pid]
  {:pre [(: tree ProcTree) (: pid int)] :post [(: % (| ProcRow None))] :tags {:context "worker" :role "judgment"}}
  "pid の行を引くため(表に無い = 読む間に終わった — None)。"
  (val at (bisect-left tree.pids pid))
  (if (and (< at (len tree.pids)) (= (get tree.pids at) pid)) (get tree.by-pid at) None))


(defrecord _TreeWalk
  "row を頭とする木を 1 度たどった結末: members = 木の process(頭が先の深さ優先・兄弟は pid の昇順)・sizes = members の各々を頭と
   する木の rss の和・counts = その木の process の数・kids = その子の members の位置(pid の昇順)— どれも members と同じ位置。
   深さ優先の順なので、位置 i を頭とする木は members の i から counts[i] 個の連なり — 子の木を数え直さずに大きさと process を
   引ける(子の木を 1 本ずつたどり直すと、shim が引き取った孤児が 8.2 万本の時に見張りの 1 回が main の
   scheduler を何十分も塞いだ)。"
  (#^ (get tuple #(ProcRow ...)) members)
  (#^ (get tuple #(int ...)) sizes)
  (#^ (get tuple #(int ...)) counts)
  (#^ (get tuple #(tuple ...)) kids))


(defk _walk-of [tree row]
  {:pre [(: tree ProcTree) (: row ProcRow)] :post [(: % _TreeWalk)] :tags {:context "worker" :role "judgment"}}
  "row を頭とする木を、木の process の数に比例する手間で数えるため(_TreeWalk の註)。深さごとの段を上から作り(段 = その深さの行・
   行ごとの子の数・次の段 — 次の段はこの段の行の子を順に繋いだ物なので、行 i の子は次の段の starts[i] から starts[i+1] の前まで)、
   下の段から木の大きさと数を足し上げ、上の段から深さ優先の位置を振り(子の位置 = 親の位置 + 1 + 前の兄弟の木の数)、位置の順に
   並べる。1 歩ごとに dict を引かず、段の列の切り出しで数える(10 万行で 1 秒を越えないため)。根へ戻る子は除く — 根の ppid が
   木の中を指す読みの食い違いでも回らない(表は pid ごとに 1 行なので、根の外の行に届く道は 1 つ)。"
  (val head row.pid)
  (val pid-of (attrgetter "pid"))
  ;; 根へ戻る子が居うるのは根の親の子の組だけ(そこだけ根を除く)。
  (val kids-of (fn [pid] (if (= pid row.ppid)
                             (tuple (gfor c (.get tree.children pid #()) :if (!= c.pid head) c))
                             (.get tree.children pid #()))))
  (val grow (fn [rows] (let [kids (tuple (map kids-of (map pid-of rows)))]
                         #(rows (tuple (map len kids)) (tuple (chain.from-iterable kids))))))
  (val levels (tuple (takewhile (fn [level] (get level 0))
                                (accumulate (repeat None) (fn [level _] (grow (get level 2))) :initial (grow #(row))))))
  (val starts (tuple (gfor level levels (tuple (accumulate (get level 1) :initial 0)))))
  ;; 段ごとの #(木の rss の和の列 木の process の数の列)(下の段から足し上げ、段の順に並べ直す — 最後は子の無い段の下の空)。
  (val tally (fn [below depth]
               (let [edges (get starts depth)
                     spans (tuple (zip edges (cut edges 1 None)))
                     #(sizes counts) below]
                 #((tuple (gfor #(r #(a b)) (zip (get (get levels depth) 0) spans)
                                (if (< a b) (+ r.rss-bytes (sum (cut sizes a b))) r.rss-bytes)))
                   (tuple (gfor #(a b) spans (if (< a b) (+ 1 (sum (cut counts a b))) 1)))))))
  (val tallies (tuple (reversed (tuple (accumulate (range (- (len levels) 1) -1 -1) tally :initial #(#() #()))))))
  ;; 段ごとの深さ優先の位置(上の段から)。
  (val place (fn [places depth]
               (let [edges (get starts depth)
                     counts (get (get tallies (+ depth 1)) 1)]
                 (tuple (chain.from-iterable (gfor #(at a b) (zip places edges (cut edges 1 None)) :if (< a b)
                                                   (islice (accumulate (cut counts a b) :initial (+ at 1)) (- b a))))))))
  (val placed (tuple (accumulate (range (- (len levels) 1)) place :initial #(0))))
  (val kid-places (tuple (gfor #(edges below) (zip starts (+ (cut placed 1 None) #(#())))
                               (tuple (gfor #(a b) (zip edges (cut edges 1 None)) (cut below a b))))))
  ;; 段の列を繋いで、位置の順に並べ直す。
  (val flat (fn [columns] (tuple (chain.from-iterable columns))))
  (val positions (flat placed))
  (val order (sorted (range (len positions)) :key (. positions __getitem__)))
  (val ordered (fn [column] (tuple (map (. column __getitem__) order))))
  (_TreeWalk :members (ordered (flat (gfor level levels (get level 0))))
            :sizes (ordered (flat (gfor t (cut tallies 0 -1) (get t 0))))
            :counts (ordered (flat (gfor t (cut tallies 0 -1) (get t 1))))
            :kids (ordered (flat kid-places))))


(defrecord _JobWalk
  "job 1 つの根と、その木を 1 度たどった結末(root = JobRoot・walk = _TreeWalk)。"
  (#^ JobRoot root)
  (#^ _TreeWalk walk))


(defk _job-walks [rows roots]
  {:pre [(: rows tuple) (: roots tuple)] :post [(: % tuple)] :tags {:context "worker" :role "judgment"}}
  "表を木の形にし、job の根ごとに木を 1 度だけたどるため(_JobWalk の列 — roots の順)。見張りの 1 回はこれを _uses-of と _units-of で
   分けて使い、表を並べ直す・木をたどるのを 1 度で済ませる。表に根の無い job(読む間に終わった)は入れない。"
  (<- tree ProcTree (proc-tree-of rows))
  (<- found tuple (sequence (gfor root roots (row-of tree root.pid))))
  (val present (tuple (gfor #(root r) (zip roots found) :if (is-not r None) #(root r))))
  (<- walked tuple (sequence (gfor #(_ r) present (_walk-of tree r))))
  (tuple (gfor #(#(root _) walk) (zip present walked) (_JobWalk :root root :walk walk))))


(defk _uses-of [walks]
  {:pre [(: walks tuple)] :post [(: % tuple)] :tags {:context "worker" :role "judgment"}}
  "job ごとの memory の今(JobUse)を、根の木の rss の和で数えるため(walks = _job-walks の答え)。大きい順。"
  (tuple (sorted (gfor w walks (JobUse :job w.root.name :pid w.root.pid :bytes (get w.walk.sizes 0) :processes (get w.walk.counts 0)
                                       :declared-bytes w.root.declared-bytes))
                 :key (fn [use] #((- use.bytes) use.job)))))


(defk charged-bytes-of [text]
  {:pre [(: text (| str None))] :post [(: % (| int None))] :tags {:context "worker" :role "judgment"}}
  "cgroup v2 の memory.stat の綴り text(None = 読めない)から anon + shmem の byte を数えるため(頭の註の task の今の使いの数え)。
   anon の行が無い・数でない時は None(呼び手は木の rss の和に戻る)。shmem の行の無い kernel は anon だけ。"
  (when (is text None)
    (return None))
  (val fields (dfor line (.splitlines text) :setv words (.split line) :if (= (len words) 2) (get words 0) (get words 1)))
  (val anon (.get fields "anon"))
  (val shmem (.get fields "shmem" "0"))
  (if (and (is-not anon None) (.isdigit anon) (.isdigit shmem))
      (+ (int anon) (int shmem))
      None))


(defk charged-uses [uses charged]
  {:pre [(: uses tuple) (: charged dict)] :post [(: % tuple)] :tags {:context "worker" :role "judgment"}}
  "job ごとの memory の今(uses = _uses-of の答え — 木の rss の和)を、job の子 cgroup で数えた byte(charged = #(job の名 根の pid) →
   anon + shmem — 子を読めた task だけ)で置き換えるため(頭の註の task の今の使いの数え)。置き換えた行は charged が真。大きい順。"
  (tuple (sorted (gfor use uses
                       (let [bytes (.get charged #(use.job use.pid))]
                         (if (is bytes None) use (replace use :bytes bytes :charged True))))
                 :key (fn [use] #((- use.bytes) use.job)))))


(defk _job-uses [rows roots]
  {:pre [(: rows tuple) (: roots tuple)] :post [(: % tuple)] :tags {:context "worker" :role "judgment"}}
  "job ごとの memory の今(JobUse)を、表と根から数えるため(_job-walks と _uses-of の組)。"
  (<- walks tuple (_job-walks rows roots))
  (<- uses tuple (_uses-of walks))
  uses)


(defrecord JobMeter
  "常駐の job 1 つ(task でない根の木)の CPU と memory の今(heartbeat の measured の欄 jobUses の 1 行): job = job の名・pid = 根の pid・
   cpu-ms = 木の process の CPU の累計の和(ProcRow.cpu-ms — 自分と待ち終えた子の utime + stime。同じ根の 2 回の読みの差が、その間に木が
   使った CPU)・rss-bytes = 木の rss の和・processes = 木の process の数・pss-bytes = 木の PSS の和(smaps_rollup — 読みが重いので
   見張りが pss-seconds ごとにだけ読む。None = まだ読んでいない・木の 1 本でも読めなかった・木が pss-process-limit を越えた)・
   pss-at-ms = その PSS を読んだ刻(None = pss-bytes が None)・body-anonymous-bytes = 同じ読みの、木の中で PSS の最も大きい process(job の
   本体)の Anonymous(None = pss-bytes が None)・started-ms = 根を起こした刻(epoch ms — None = 知らない。起動からの時間を読み手が数える)。"
  {:check [(>= cpu-ms 0) (>= rss-bytes 0) (> processes 0) (or (is pss-bytes None) (>= pss-bytes 0))
           (= (is pss-bytes None) (is pss-at-ms None) (is body-anonymous-bytes None))]}
  (#^ str job)
  (#^ int pid)
  (#^ int cpu-ms)
  (#^ int rss-bytes)
  (#^ int processes)
  (setv #^ (| int None) pss-bytes None)
  (setv #^ (| int None) pss-at-ms None)
  (setv #^ (| int None) body-anonymous-bytes None)
  (setv #^ (| int None) started-ms None))


(defk resident-walks [walks]
  {:pre [(: walks tuple)] :post [(: % tuple)] :tags {:context "worker" :role "judgment"}}
  "job の木(walks = _job-walks の答え)から常駐の job(task でない根)の物だけを選ぶため(roots の順)。"
  (tuple (gfor w walks :if (not (.startswith w.root.name TASK-PREFIX)) w)))


(defk warm-launcher? [command]
  {:pre [(: command str)] :post [(: % bool)] :tags {:context "worker" :role "judgment"}}
  "選ぶ決まり: cmdline の文 command が待ちの子の起こし手(頭の語の名が WARM-LAUNCHER で、名が WARM-ENTRY-SUFFIX で
   終わる語 — 待ちの子の入口の module — を持つ)か。"
  (val words (.split (.replace command "\x00" " ")))
  (and (bool words)
       (= (get (.rpartition (get words 0) "/") 2) WARM-LAUNCHER)
       (any (gfor word words (.endswith word WARM-ENTRY-SUFFIX)))))


(defk warm-members [rows launchers]
  {:pre [(: rows tuple) (: launchers tuple)] :post [(: % tuple)] :tags {:context "worker" :role "judgment"}}
  "待機の process に数えるプロセスを、表 rows から起こし手 launchers とその直の子(待ちの子の python)として拾うため(起こし手を先に)。
   待ちの子が fork した子とその子孫は数えない(job の木は job の行が数える)。"
  (val heads (frozenset (gfor r launchers r.pid)))
  (+ launchers (tuple (gfor r rows :if (and (in r.ppid heads) (not-in r.pid heads)) r))))


(defk warm-meter-of [members pss-read]
  {:pre [(: members tuple) (: pss-read (| tuple None))] :post [(: % (| JobMeter None))] :tags {:context "worker" :role "judgment"}}
  "待ちの子のメンバー members(起こし手と直の子)の CPU の累計と RSS の和、PSS から JobMeter(job = WARM-JOB-NAME)を作るため。
   members が無ければ None。pid は起こし手の pid(無ければ先頭の pid)。"
  (when (not members)
    (return None))
  (val head (get members 0))
  (val cpu-ms (sum (gfor m members m.cpu-ms)))
  (val rss-bytes (sum (gfor m members m.rss-bytes)))
  (val processes (len members))
  (JobMeter :job WARM-JOB-NAME :pid head.pid :cpu-ms cpu-ms :rss-bytes rss-bytes :processes processes
            :pss-bytes (if (is pss-read None) None (get pss-read 0))
            :pss-at-ms (if (is pss-read None) None (get pss-read 1))
            :body-anonymous-bytes (if (is pss-read None) None (get pss-read 2))))


(defk job-meters-of [walks pss [warm None]]
  {:pre [(: walks tuple) (: pss dict) (: warm (| JobMeter None))] :post [(: % tuple)] :tags {:context "worker" :role "judgment"}}
  "常駐の job ごとの CPU と memory の今(JobMeter の列 — 名の昇順)を、木(walks = resident-walks の答え)の rss と CPU の累計の和で数え、
   PSS は pss(#(job の名 根の pid) → #(PSS の和 読んだ刻 本体の Anonymous) — 見張りが最後に読めた物)から添えるため。根の pid の違う前の PSS は添えない
   (起こし直された job の前の木の値を今の木に付けない)。待ちの子 warm(JobMeter — 名 WARM-JOB-NAME)が在れば同じ列に添える。"
  (val resident-meters
    (tuple (gfor w walks
                 :setv key #(w.root.name w.root.pid)
                 :setv read (.get pss key)
                 (JobMeter :job w.root.name :pid w.root.pid :cpu-ms (sum (gfor m w.walk.members m.cpu-ms))
                           :rss-bytes (get w.walk.sizes 0) :processes (get w.walk.counts 0)
                           :pss-bytes (if (is read None) None (get read 0)) :pss-at-ms (if (is read None) None (get read 1))
                           :body-anonymous-bytes (if (is read None) None (get read 2)) :started-ms w.root.started-ms))))
  (val all-meters (if (is warm None) resident-meters (+ resident-meters #(warm))))
  (tuple (sorted all-meters :key (fn [meter] #(meter.job meter.pid)))))


(defk pss-bytes-of [text]
  {:pre [(: text str)] :post [(: % (| int None))] :tags {:context "worker" :role "judgment"}}
  "/proc/<pid>/smaps_rollup の中身 text の行 Pss: <kB> kB を byte にするため(行が無い・数でない = None — 読めないと数える)。"
  (<- size (| int None) (rollup-bytes-of text "Pss:"))
  size)


(defk anonymous-bytes-of [text]
  {:pre [(: text str)] :post [(: % (| int None))] :tags {:context "worker" :role "judgment"}}
  "/proc/<pid>/smaps_rollup の中身 text の行 Anonymous: <kB> kB を byte にするため(行が無い・数でない = None)。"
  (<- size (| int None) (rollup-bytes-of text "Anonymous:"))
  size)


(defk rollup-bytes-of [text head]
  {:pre [(: text str) (: head str)] :post [(: % (| int None))] :tags {:context "worker" :role "judgment"}}
  "smaps_rollup の中身 text の、頭が head の行(<head> <kB> kB)を byte にするため(行が無い・数でない = None)。"
  (val line (next (gfor l (.splitlines text) :if (.startswith l head) l) None))
  (val parts (if (is line None) [] (.split line)))
  (if (and (= (len parts) 3) (.isdigit (get parts 1)) (= (get parts 2) "kB"))
      (* (int (get parts 1)) 1024)
      None))


(defk largest-outside [rows walks]
  {:pre [(: rows tuple) (: walks tuple)] :post [(: % (| ProcRow None))] :tags {:context "worker" :role "judgment"}}
  "job の木の外(walks = _job-walks の答えのどの木にも居ない — worker の本体・init と、kubectl exec・readinessProbe・preStop の命令)で
   rss のいちばん大きい process を引くため(無ければ None)。見張りは木の外の process を止めないので、尽きかけの訳が木の外に在る時に
   誰が食ったかを log に残す(11-04 12:59 UTC の node-h — exec の grep 2 本の 69 GB は、kernel が OOM で止めた 1 本しか記録に残らなかった)。
   同じ大きさなら pid の小さい物。"
  (val inside (sfor w walks member w.walk.members member.pid))
  (min (gfor r rows :if (not-in r.pid inside) r) :key (fn [r] #((- r.rss-bytes) r.pid)) :default None))


(defrecord Gathering
  "常駐の job の木を下りた結末(頭の註): point = 集まりの点・sides = 下りなかった兄弟(根から順)— どちらも _TreeWalk の位置。"
  (#^ int point)
  (#^ (get tuple #(int ...)) sides))


(defk gathering-of [walk]
  {:pre [(: walk _TreeWalk)] :post [(: % Gathering)] :tags {:context "worker" :role "judgment"}}
  "常駐の job の集まりの点を求めるため(頭の註): いちばん大きい子の木が今の木の DOMINANT-SHARE 以上で、今の process 自身の rss 以上の間は
   その子へ下り、下りなかった兄弟を残す。子の木の大きさは walk の数え済みの物を引く(下りるたびに子の木をたどり直さない)。"
  (val down (fn [here]
              (let [kids (get walk.kids here)
                    top (max kids :key (fn [c] #((get walk.sizes c) (- (. (get walk.members c) pid)))) :default None)]
                (if (and (is-not top None) (>= (get walk.sizes top) (* DOMINANT-SHARE (get walk.sizes here)))
                         (>= (get walk.sizes top) (. (get walk.members here) rss-bytes)))
                    top
                    None))))
  ;; 下りた道(根の位置 0 から集まりの点まで)。
  (val path (tuple (takewhile (fn [p] (is-not p None)) (accumulate (repeat None) (fn [here _] (down here)) :initial 0))))
  (Gathering :point (get path -1)
             :sides (tuple (gfor #(here next) (zip path (cut path 1 None)) c (get walk.kids here) :if (!= c next) c))))


(defk units-of-job [walk root]
  {:pre [(: walk _TreeWalk) (: root JobRoot)] :post [(: % tuple)] :tags {:context "worker" :role "judgment"}}
  "job 1 つの止める単位を並べるため(頭の註)。根(walk の頭)は単位に入れない。"
  (<- task bool (task-root? root))
  (val members walk.members)
  (when task
    (return (if (> (len members) 1)
                #((KillUnit :job root.name :kind UnitKind.TASK :head (get members 1)
                            :bytes (- (get walk.sizes 0) (. (get members 0) rss-bytes)) :members (cut members 1 None)))
                #())))
  (<- gathering Gathering (gathering-of walk))
  (val point gathering.point)
  (val head (get members point))
  (val children (get walk.kids point))
  (val own (cond (= point 0) #()
                 children #((KillUnit :job root.name :kind UnitKind.BODY :head head :bytes head.rss-bytes :members #(head)))
                 True #((KillUnit :job root.name :kind UnitKind.LEAF :head head :bytes head.rss-bytes :members #(head)))))
  ;; 子の木(BRANCH)は walk の連なりを切り出す — 単位ごとに木をたどり直さない。
  (+ own (tuple (gfor at (+ gathering.sides children)
                      (KillUnit :job root.name :kind UnitKind.BRANCH :head (get members at) :bytes (get walk.sizes at)
                                :members (cut members at (+ at (get walk.counts at))))))))


(defk _units-of [walks]
  {:pre [(: walks tuple)] :post [(: % tuple)] :tags {:context "worker" :role "judgment"}}
  "全 job の止める単位を、大きい順に並べるため(walks = _job-walks の答え・同じ大きさは job の名・頭の pid の順)。"
  (<- found tuple (sequence (gfor w walks (units-of-job w.walk w.root))))
  ;; 大きい順(同じ大きさは job の名・頭の pid の順)— 安定な並べ替えを 2 度(下位の鍵から)。
  (tuple (sorted (sorted (chain.from-iterable found) :key (attrgetter "job" "head.pid")) :key (attrgetter "bytes") :reverse True)))


(defk _kill-units [rows roots]
  {:pre [(: rows tuple) (: roots tuple)] :post [(: % tuple)] :tags {:context "worker" :role "judgment"}}
  "全 job の止める単位を、表と根から並べるため(_job-walks と _units-of の組)。"
  (<- walks tuple (_job-walks rows roots))
  (<- units tuple (_units-of walks))
  units)


(defk victim-of [units uses steadies limits [urgent (frozenset)]]
  {:pre [(: units tuple) (: uses tuple) (: steadies tuple) (: limits MemoryLimits) (: urgent frozenset)] :post [(: % (| KillUnit None))]
   :tags {:context "worker" :role "judgment"}}
  "DANGER の時に止める単位を選ぶため(頭の註の順): 止める候補(beyond-steady? — uses = job ごとの今の memory・steadies = job ごとの平常の
   大きさ)の中で、BRANCH・LEAF・TASK のいちばん大きい物、それが min-victim-bytes 未満なら BODY のいちばん大きい物。どれも無ければ止めない
   (None — 食った物は job の外か、基準の大きさの steady-ratio 倍未満で動く常駐の job だけ)。units は大きい順。urgent = 急ぎの優先の task の job の名
   (eviction_rules の urgent-jobs — 頭の註の急ぎの task): その job の単位は、ほかの候補が 1 つも無い時だけ選ぶ。"
  ;; 大きさを先に問う(小さい単位は数万に割れうるので、単位ごとに beyond-steady? を呼ばない)。
  (val large (tuple (gfor u units :if (>= u.bytes limits.min-victim-bytes) u)))
  (<- beyond tuple (sequence (gfor u large (beyond-steady? u uses steadies limits))))
  (val all-candidates (tuple (gfor #(u candidate) (zip large beyond) :if candidate u)))
  ;; 急ぎの task の単位は、ほかの候補が残る間は選ばない(頭の註の急ぎの task)。
  (val ordinary (tuple (gfor u all-candidates :if (not-in u.job urgent) u)))
  (val candidates (if ordinary ordinary all-candidates))
  (val leaves (tuple (gfor u candidates :if (!= u.kind UnitKind.BODY) u)))
  (val bodies (tuple (gfor u candidates :if (= u.kind UnitKind.BODY) u)))
  (cond leaves (get leaves 0)
        bodies (get bodies 0)
        True None))


(defk swarm-need [node limits]
  {:pre [(: node NodeMemory) (: limits MemoryLimits)] :post [(: % int) (>= % limits.min-victim-bytes)]
   :tags {:context "worker" :role "judgment"}}
  "群れの止めで戻す量を求めるため(頭の註): 機体の空きを DANGER の線(全量 × danger-available)の上へ min-victim-bytes ぶん戻す量。
   線の上に居る時(PSI で DANGER)も min-victim-bytes。"
  (val line (int (* node.total-bytes limits.danger-available)))
  (max limits.min-victim-bytes (- (+ line limits.min-victim-bytes) node.available-bytes)))


(defk swarm-of [units uses node container-bytes limits]
  {:pre [(: units tuple) (: uses tuple) (: node NodeMemory) (: container-bytes (| int None)) (: limits MemoryLimits)]
   :post [(: % tuple)] :tags {:context "worker" :role "judgment"}}
  "DANGER で止める候補の単位が無い時に、まとめて止める単位を選ぶため(頭の註の群れの止め): uses(大きい順)の中で、木が機体の全量の
   swarm-share 以上で、worker の外の使用量(機体の使用量 − container-bytes — 読めなければ問わない)より大きく、宣言の内で動いていない
   (within-declared? — 頭の註の宣言の内)最初の job の、BODY 以外の単位(units — 大きい順)を、和が swarm-need に届くまで頭から足す
   (届かなければ全部)。当たる job が無い・単位が無ければ空。"
  (val used (- node.total-bytes node.available-bytes))
  (val outside (if (is container-bytes None) None (max 0 (- used container-bytes))))
  (val large (tuple (gfor use uses
                          :if (and (>= use.bytes (* limits.swarm-share node.total-bytes)) (or (is outside None) (> use.bytes outside)))
                          use)))
  (<- within tuple (sequence (gfor use large (within-declared? use.job uses))))
  (val job (next (gfor #(use inside) (zip large within) :if (not inside) use) None))
  (when (is job None)
    (return #()))
  (<- need int (swarm-need node limits))
  (val mine (tuple (gfor unit units :if (and (= unit.job job.job) (!= unit.kind UnitKind.BODY)) unit)))
  ;; 頭から、それより前の和が need に届くまで(届いた所で止める)。
  (tuple (gfor #(unit freed) (zip mine (accumulate (gfor unit mine unit.bytes) :initial 0)) :if (< freed need) unit)))
