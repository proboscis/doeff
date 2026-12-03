;;; bytecode の準備の道具(worker/entry/code_prepare.hy)が全部の木を 1 回で用意する手順の純粋な判断と、その record — 命令の木ごとの引数の
;;; 揃え・並列数・木をまたいだ import の閉包の歩み・import の名の保存先の entry の形(閉包の読みを source の中身で使い回す)・焼く順(大きい
;;; 順)・焼きの道具への受け渡しの行・報告の行。I/O と効果は持たない。
;;;
;;; 読まれ方: 入口はこの file を package の import でなく、入口の file の位置から求めた path で読む(module 名 doeff_cluster_worker_bake_plan
;;; — 入口は準備する root の venv の python で走るので、package で引くと root の版の doeff の物になり、この file を持たない古い版の root で
;;; 落ちる)。だからこの file が import してよいのも、cluster で動く job の doeff の版から変わっていない部品(code_plan の module-name・
;;; imported-names と doeff-hy の macro)と標準 library だけ。検は package の名で普通に import して判断を検める。
(require doeff-hy.macros [defk val])
(require doeff-hy.record [defrecord])
(val MODULE-TAGS {:context "worker" :role "judgment"})
(import bisect)
(import json)
(import math)
(import posixpath)
(import dataclasses [dataclass])  ; dataclass は defrecord の展開が使う
(import doeff_cluster._worker.core.code_plan [imported-names module-name])


;; --- record ------------------------------------------------------------------------------

(defrecord TreeArgs
  "命令の木 1 つの引数(揃えた後): named = --tree の綴り・roots = --roots の根(前が先)。"
  (#^ str named)
  (#^ tuple roots))


(defrecord BakeTree
  "焼く木 1 つ。named = 命令に書かれた木の綴り(報告の行の名 — 呼び手はこの綴りで木を引き当てる)・path = symlink を辿った絶対 path・
   roots = 木の中の import の根(前が先)・inherit = 写し元の木(--inherit — 準備がこの木を hardlink で写した、依存のキーの同じ完成済みの
   root の木・None = 無い)。"
  (#^ str named)
  (#^ str path)
  (#^ tuple roots)
  (setv #^ (| str None) inherit None)
  ;; 写し元の木と同じ commit の木か(--inherit-same-commit — 全部の source を写し元と同じ中身と扱う・読み専用の mount の木は root ごとに
  ;; device が違い同じ inode に見えないため)。
  (setv #^ bool inherit-same False))


(defrecord ClosureRow
  "閉包の表の 1 行(閉包の歩みが訪ねた source 1 つ): rel = 木の中の相対 path・name = module 名・imports = import の名(imported-names の
   答えの形 #(#(点の数 名 取り出す名の tuple) …))。"
  (#^ str rel)
  (#^ str name)
  (#^ tuple imports))


(defrecord ClosureWalk
  "閉包の歩みの答え: scopes = 木ごとの焼く範囲(木の順の、相対 path の frozenset か None = 根の下を全部)・rows = 木ごとの閉包の表の行
   (木の順の、ClosureRow の tuple — 次の準備が写し元の表として読む)・changed = 写し元から変わった木の module 名(写し元の木と表が全部の木に
   在る時だけ — 無ければ None で、焼きの道具へ写し元を渡さない)。"
  (#^ tuple scopes)
  (#^ tuple rows)
  (#^ (| frozenset None) changed))


(defrecord ModuleIndex
  "木をまたいだ module の索引: names = module 名(名の順)・places = 同じ順の #(木の番号 相対 path)。同じ名が幾つもの source に在れば、
   import の路の前の木(番号の小さい方)・同じ木の中では相対 path の名の順の先を採る。"
  (#^ tuple names)
  (#^ tuple places))


(defrecord BakeItem
  "焼く物 1 つ: tree = 木の path・rel = 木の中の相対 path・name = module 名・size = source の大きさ(byte — 焼く順を決める)。"
  (#^ str tree)
  (#^ str rel)
  (#^ str name)
  (#^ int size))


(defrecord TreeOutcome
  "木 1 つの結果(報告の行): 焼く計画の file のうち stored = 保存先の code から .pyc を書いた数・rebuilt = 焼いた数・reused = 在った .pyc が
   今の source と macro に合い焼かずに残した数・failed = 焼けなかった数・fetched = 分け合う保存先の code から .pyc を書いた数(ほかの機体が
   焼いた物 — stored + fetched + rebuilt + reused + failed = 焼く計画の数)・problem = 検めが通らない理由(印を置いていない)か None。"
  (#^ str named)
  (#^ int stored)
  (#^ int rebuilt)
  (#^ int reused)
  (#^ int failed)
  (#^ (| str None) problem)
  (setv #^ int fetched 0))


(defrecord BakeAnswer
  "焼きの道具の答え: failed = 焼けなかった物の #(木の path 相対 path 理由) の列・stored = 保存先の code から .pyc を書いた物の
   #(木の path 相対 path) の列・reused = 在った .pyc が今の source と今の環境の macro に合うので pool へ送らなかった物の
   #(木の path 相対 path) の列(#3675)・unstored = 焼いた code を保存先へ書けなかった理由と、保存先の .pyc を木へ hardlink で置けなかった
   理由(その .pyc は書いた)と、分け合う保存先を使えなかった理由の列(重ねない)・fetched = 分け合う保存先の code から .pyc を書いた物の
   #(木の path 相対 path) の列(ADR-DOE-BUILD-002 R8)。"
  (#^ tuple failed)
  (#^ tuple stored)
  (#^ tuple reused)
  (#^ tuple unstored)
  (setv #^ tuple fetched #()))


;; 取るだけの形(--fetch-only)で取れない file が在るか分け合う保存先が読めない時の終了 code(0 = 成功・1 = 通常の検め失敗・2 = 引数の誤りと分ける)。
(val FETCH-ONLY-EXIT-CODE 3)


(defrecord FetchAnswer
  "取るだけの形(--fetch-only)の答え: stored = 機体の保存先の code から .pyc を書いた物の #(木の path 相対 path) の列・
   fetched = 分け合う保存先の code から .pyc を書いた物の #(木の path 相対 path) の列・
   reused = 在った .pyc が今の source と今の環境の macro に合うので残した物の #(木の path 相対 path) の列・
   missing = どちらの保存先にも合う code が無く取れなかった物の #(木の path 相対 path) の列・
   share-problem = 分け合う保存先を読めない(ShareUnusable・設定の誤り)理由の文か None・
   unstored = 保存先の .pyc を hardlink で置けなかった・手元の写しを置けなかった理由の列(重ねない)。"
  (#^ tuple stored)
  (#^ tuple fetched)
  (#^ tuple reused)
  (#^ tuple missing)
  (#^ (| str None) share-problem)
  (#^ tuple unstored))


(defrecord BakeSummary
  "1 回の準備の結果: trees = 木ごとの TreeOutcome(命令の順)・経過の秒(scan-s = 木の走査・closure-s = 閉包の歩み・compile-s = 保存先の
   引きと焼き)。"
  (#^ tuple trees)
  (#^ float scan-s)
  (#^ float closure-s)
  (#^ float compile-s))


;; --- 命令の引数と並列数 ----------------------------------------------------------------------

;; 焼きの並列数の既定の天井。cpu.max の無い pod(node-h の worker — node の 36 CPU が使える)では、使える CPU の数で焼くと 36 本並べ、
;; 準備 1 回で 14 core(nice 10)を使って node の load 1 分を 170 まで上げ、同じ node の nice 0 の service が CPU を 34〜89% 待った
;; (2026-10-12 06:50 JST の測り)。上限の在る pod の worker(node-a 8・ほかは 2〜3)は今の並列数のまま。
(val BAKE-JOBS-CEILING 8)

(defk cpu-limit-of [cpu-max available]
  {:pre [(: cpu-max (| str None)) (: available int)] :post [(: % int)] :tags {:context "worker" :role "judgment"}}
  "cgroup v2 の cpu.max の中身(\"<quota> <period>\" か \"max <period>\")と使える CPU の数から、焼きの並列数を決めるため(pod の上限を
   越えないため — node の CPU の数で焼くと、上限 4 の pod で 16 並列になり周期の 97% が絞られた)。上限の無い pod でも BAKE-JOBS-CEILING
   を越えない(同じ node の service の CPU を奪わないため)。これは呼び手が --jobs を渡さない時の既定(区画を持たない worker の準備と、
   worker の外で走る起動の script の準備)。区画を持つ worker は、準備の区画(無ければ task の区画)の CPU の宣言から決めた数を --jobs で渡す
   (worker/core/policy の compartment-jobs — ADR-DOE-CLUSTER-005 R3)。"
  (val parts (if cpu-max (.split cpu-max) []))
  (val usable (if (and (= (len parts) 2) (!= (get parts 0) "max"))
                  (min available (math.ceil (/ (int (get parts 0)) (int (get parts 1)))))
                  available))
  (max 1 (min BAKE-JOBS-CEILING usable)))


;; 焼きの並列数の memory の見積もり(2026-11-02 の測り — 2 つの木の 2878 本〔2376 本と 502 本〕を保存先なしで並べる数 2 で焼き直した
;; 木の PSS: 焼く子 1 本の山 198〜316 MiB・入口(この道具の親)の山 191 MiB・焼きの道具の親 31 MiB・木の山 520 MiB)。memory 4 GiB の
;; node の worker(jobs の層 896 MiB を動く job が約 450 MiB 使う)で CPU の数 2 だけ子を並べ、子が層の上限で殺されて準備が落ちた
;; (2026-11-02 18:56 JST の node-d — BrokenProcessPool)。
;; 子 1 本の山(焼く子は fork の後に Hy の macro の module と焼く source を読み、子ごとに持つ)。
(val BAKE-CHILD-BYTES (* 320 1024 1024))
;; 子の外に要る分: 入口が読みを始めた後に閉包の歩みで伸びる分(約 100 MiB)と焼きの道具の親(約 31 MiB)に余裕を足した値。
(val BAKE-FIXED-BYTES (* 160 1024 1024))


(defk memory-room-of [levels]
  {:pre [(: levels tuple)] :post [(: % (| int None))] :tags {:context "worker" :role "judgment"}}
  "この process が居る cgroup(v2)と、その上の層の memory.max・memory.current の中身の組の列(levels = #(max の中身 current の中身) の列 —
   読めない file は None)から、この process の木が使える memory の空き(byte — 層ごとの 上限 − 今の使い の最小・負は 0)を求めるため。
   上限の無い(max)・読めない層は数えない。どの層も上限を持たなければ None(空きで並列数を絞らない)。"
  (val rooms (tuple (gfor #(cap now) levels
                          :if (and (isinstance cap str) (isinstance now str) (.isdigit (.strip cap)) (.isdigit (.strip now)))
                          (max 0 (- (int (.strip cap)) (int (.strip now)))))))
  (if rooms (min rooms) None))


(defk bake-jobs-of [jobs room]
  {:pre [(: jobs int) (>= jobs 1) (: room (| int None))] :post [(: % int) (>= % 1)] :tags {:context "worker" :role "judgment"}}
  "焼きの並列数を、CPU から決めた数(か呼び手の --jobs)jobs を上限に、memory の空き room(memory-room-of — None = 上限の無い層)で
   子が層の上限を越えない数へ絞るため: (空き − BAKE-FIXED-BYTES) ÷ BAKE-CHILD-BYTES の切り捨て。1 本も入らない空きでも 1(並べずに
   道具の親が 1 つずつ焼く — 子を立てない分だけ軽い)。"
  (if (is room None)
      jobs
      (max 1 (min jobs (// (- room BAKE-FIXED-BYTES) BAKE-CHILD-BYTES)))))


(defk jobs-line [jobs asked room]
  {:pre [(: jobs int) (: asked int) (: room (| int None))] :post [(: % str)] :tags {:context "worker" :role "judgment"}}
  "焼きの並列数の報告の行を作るため(焼くたびに 1 行 — 絞らなかった回も出す): bake_jobs = 焼いた並列数(bake-jobs-of の答え)・asked_jobs =
   CPU から決めた数か呼び手の --jobs・room_mib = memory の空き(memory-room-of — 上限の無い層だけなら `-`)・child_mib = 焼く子 1 本の山の
   見積もり。呼び手(実行環境の準備)はこの行の bake_jobs を完成の印と準備の記録に載せ、焼きの秒を並列数と並べて読ませる。"
  (.format "bake_jobs={} asked_jobs={} room_mib={} child_mib={}" jobs asked
           (if (is room None) "-" (// room (* 1024 1024))) (// BAKE-CHILD-BYTES (* 1024 1024))))


(defk cgroup-levels-of [own-cgroup root]
  {:pre [(: own-cgroup (| str None)) (: root str)] :post [(: % tuple)] :tags {:context "worker" :role "judgment"}}
  "/proc/self/cgroup の中身(cgroup v2 の行 `0::<path>` — 読めなければ None)から、この process の cgroup とその上の層の dir(root の下 —
   名前空間の根から見た path・近い順・root 自身を含む)を求めるため。v2 の行が無ければ root だけ(k8s の Pod の container は名前空間の根が
   自分の cgroup)。"
  (val lines (if (is own-cgroup None) [] (lfor line (.splitlines own-cgroup) :if (.startswith line "0::") (cut line 3 None))))
  (val parts (if (= (len lines) 1) (lfor p (.split (get lines 0) "/") :if p p) []))
  (tuple (gfor n (range (len parts) -1 -1) (posixpath.join root #* (cut parts 0 n)))))


(defk tree-arguments [trees roots]
  {:pre [(: trees tuple) (: roots tuple)] :post [(: % (| tuple str))] :tags {:context "worker" :role "judgment"}}
  "木ごとに並べた命令の引数(--tree・--roots の値の列)を木の組(TreeArgs の列)に揃えるため(揃え方は入口の頭の註)。揃わなければ
   使い方の誤りの文。"
  (cond
    (!= (len roots) (len trees))
      (.format "--roots は --tree ごとに 1 つ書く(木 {} に --roots {})" (len trees) (len roots))
    (any (gfor r roots (not (.strip r ","))))
      "--roots の値が空(import の根を 1 つ以上 `,` で並べる)"
    True
      (tuple (gfor #(i tree) (enumerate trees)
                   (TreeArgs :named tree :roots (tuple (gfor r (.split (get roots i) ",") :if r r)))))))


(defk tree-inherits [count inherits]
  {:pre [(: count int) (: inherits tuple)] :post [(: % (| tuple str))] :tags {:context "worker" :role "judgment"}}
  "--inherit の値の列(inherits — 木ごとに 1 つ・空の文字 = 写し元の無い木)を、木の順の写し元の木の列(str か None)に揃えるため。
   --inherit を書かない命令は全部 None。数が木の数と揃わなければ使い方の誤りの文。"
  (cond
    (not inherits) (tuple (gfor _ (range count) None))
    (!= (len inherits) count) (.format "--inherit は --tree ごとに 1 つ書く(木 {} に --inherit {})" count (len inherits))
    True (tuple (gfor i inherits (if i i None)))))


(defk tree-same-commits [count sames]
  {:pre [(: count int) (: sames tuple)] :post [(: % (| tuple str))] :tags {:context "worker" :role "judgment"}}
  "--inherit-same-commit の値の列(sames — 木ごとに 1 つ・`1` = 写し元の木と同じ commit・空の文字 = 違うか決まらない)を、木の順の bool
   の列に揃えるため。書かない命令は全部 False(今までどおり file の同じさで見分ける)。数が木の数と揃わない・値が `1` と空の外なら使い方の
   誤りの文。"
  (cond
    (not sames) (tuple (gfor _ (range count) False))
    (!= (len sames) count) (.format "--inherit-same-commit は --tree ごとに 1 つ書く(木 {} に --inherit-same-commit {})" count (len sames))
    (any (gfor s sames (not-in s #("1" "")))) (.format "--inherit-same-commit の値は 1 か空: {!r}" sames)
    True (tuple (gfor s sames (= s "1")))))


(defk trees-import-path [trees]
  {:pre [(: trees tuple)] :post [(: % tuple)] :tags {:context "worker" :role "judgment"}}
  "焼く process の import の路の先頭に足す dir(木の順・木の中は根の順)を求めるため — 焼く source の macro が同じ木や別の木の module を
   require するので、全部の木の根を足す。"
  (tuple (gfor tree trees root tree.roots (posixpath.normpath (posixpath.join tree.path root)))))


;; --- 木をまたいだ import の閉包 ------------------------------------------------------------------

(defk module-index [trees sources]
  {:pre [(: trees tuple) (: sources tuple)] :post [(: % ModuleIndex)] :tags {:context "worker" :role "judgment"}}
  "木ごとの source の相対 path の列(sources — trees と同じ順)から、木をまたいだ module の索引を作るため(import の根の外の source は
   module 名を持たないので入らない)。"
  (val named (sorted (gfor #(i #(tree rels)) (enumerate (zip trees sources))
                           rel rels
                           :setv name (module-name rel tree.roots)
                           :if (is-not name None)
                           #(name i rel))))
  (val firsts (tuple (gfor #(k entry) (enumerate named)
                           :if (or (= k 0) (!= (get (get named (- k 1)) 0) (get entry 0)))
                           entry)))
  (ModuleIndex :names (tuple (gfor e firsts (get e 0))) :places (tuple (gfor e firsts #((get e 1) (get e 2))))))


(defk closure-step [index frontier seen]
  {:pre [(: index ModuleIndex) (: frontier frozenset) (: seen frozenset)] :post [(: % tuple)]
   :tags {:context "worker" :role "judgment"}}
  "閉包の 1 歩: frontier(import された名)と、その上の package の名(import a.b.c は a と a.b の __init__ も走らせる)のうち、どれかの
   木の module に解け、まだ訪ねていない名を求めるため(名の順)。"
  (tuple (sorted (sfor name frontier
                       :setv parts (.split name ".")
                       n (range 1 (+ (len parts) 1))
                       :setv m (.join "." (cut parts 0 n))
                       :setv at (bisect.bisect-left index.names m)
                       :if (and (not-in m seen) (< at (len index.names)) (= (get index.names at) m))
                       m))))


(defk module-place [index name]
  {:pre [(: index ModuleIndex) (: name str)] :post [(: % tuple)] :tags {:context "worker" :role "judgment"}}
  "索引に在る module 名の置き場 #(木の番号 相対 path) を引くため(閉包の歩みが読む source を決める)。"
  (get index.places (bisect.bisect-left index.names name)))


(defk imported-modules [index found imports]
  {:pre [(: index ModuleIndex) (: found tuple) (: imports tuple)] :post [(: % frozenset)] :tags {:context "worker" :role "judgment"}}
  "訪ねた module(found — 索引に在る名)の source が import する名(imports — 同じ順の、imported-names の答えの形 #(#(点の数 名
   取り出す名の tuple) …) の列)を module 名に解くため。相対の名は module の package から解き、from a import x の a.x も入れる(x が
   module でなければどの木にも解けず、次の歩みで落ちる)。"
  (frozenset (gfor #(m named) (zip found imports)
                   :setv rel (get (get index.places (bisect.bisect-left index.names m)) 1)
                   :setv package (.split (if (.endswith rel #("__init__.py" "__init__.hy")) m (.join "." (cut (.split m ".") 0 -1))) ".")
                   #(dots target names) named
                   :setv base (if (> dots 0)
                                  (.join "." (+ (cut package 0 (max 0 (- (len package) (- dots 1)))) (if target [target] [])))
                                  target)
                   :if base
                   name (+ #(base) (tuple (gfor x names (+ base "." x))))
                   name)))


(defk closure-scopes [index seen count]
  {:pre [(: index ModuleIndex) (: seen frozenset) (: count int)] :post [(: % tuple)] :tags {:context "worker" :role "judgment"}}
  "閉包に入った module 名(seen)を、木ごとの相対 path の frozenset(木の番号の順・count 個)に分けるため。"
  (val places (tuple (gfor m seen (get index.places (bisect.bisect-left index.names m)))))
  (tuple (gfor i (range count) (frozenset (gfor p places :if (= (get p 0) i) (get p 1))))))


;; --- import の名の保存先の entry(閉包の歩みの読みを source の中身で使い回す・#3694・#3858)----------------------------
;; 閉包の歩みが訪ねた source ごとの import の名(imported-names の答え)を、doeff-hy の code_store の保存先に source の中身の鍵で置く(種類の
;; 末尾 .imports)。次の準備は、版・木・root が違っても中身の同じ source の entry を使い、構文の読み(Hy の read-many と Python の
;; ast.parse — 閉包の秒の大半)を中身の変わった file だけにする。前は木の根に表 1 つを残し、引き継ぎ元の木(--from)の表と変わった path の
;; 一覧(--changed)で使い回したので、引き継ぎ元の無い root(新しい worker・空の /work・テストの 1 台)は全部を読み直した。

;; entry の形の印(形か imported-names の読み方を変えたら末尾の番号を上げる — 古い entry は当たらなくなる)。
(val IMPORTS-TAG "doeff-cluster/import-names/1")


(defk imports-key-parts [rel hy-version]
  {:pre [(: rel str) (: hy-version str)] :post [(: % tuple)] :tags {:context "worker" :role "judgment"}}
  "source 1 つの import の名の entry の鍵の欄(code_store の content-key へ source の中身と渡す)— Python の source は ast の読み、Hy の
   source は Hy の読み手の版で読みが変わりうるので、Hy の版も入れる。"
  (if (.endswith rel ".py")
      #(IMPORTS-TAG "py" "")
      #(IMPORTS-TAG "hy" hy-version)))


(defk imports-entry [imports]
  {:pre [(: imports tuple)] :post [(: % bytes)] :tags {:context "worker" :role "judgment"}}
  "import の名(imported-names の答えの形 #(#(点の数 名 取り出す名の tuple) …))を entry の中身(JSON の境界の 1 点)に綴るため。"
  (.encode (json.dumps (lfor #(dots name names) imports [dots name (list names)]) :ensure-ascii False) "utf-8"))


(defk imports-of-entry [data]
  {:pre [(: data bytes)] :post [(: % (| tuple str))] :tags {:context "worker" :role "judgment"}}
  "entry の中身を import の名の列に読むため。JSON でない・形が違う entry は理由の文(呼び手は名指して除き、構文を読み直して書き直す)。"
  (var parsed None)
  (var problem None)
  (try
    (:= parsed (json.loads (.decode data "utf-8")))
    (except [error ValueError]
      (:= problem (.format "JSON でない: {}" error))))
  (var entries #())
  (when (is problem None)
    (match parsed
      (list) (for [e parsed]
               (match e
                 [(int) (str) (list)] :if (all (gfor x (get e 2) (isinstance x str)))
                   (:= entries (+ entries #(#((get e 0) (get e 1) (tuple (get e 2))))))
                 _ (:= problem (.format "import の名の形が違う行: {!r}" e))))
      _ (:= problem "import の名の列でない")))
  (if (is problem None) entries problem))


;; --- 閉包の表(写し元の木からの引き継ぎ・ADR-DOE-BUILD-002 R3c)----------------------------------------------------
;; 準備は木の根に、閉包の歩みが訪ねた source ごとの module 名と import の名の表を 1 つ残す(隠し file — 走査と git archive の中身に
;; 混ざらず、木を写す時にも写されない)。次の準備は、写し元の木(--inherit)の表のうち、写し元と同じ file(同じ inode)の source の行を
;; 使い、source も保存先の entry も読まない。表は、どの module が写し元から変わったか(焼きの道具へ渡す changed)を求める材料でもある。

;; 表の file の名(木の根)と、形の印(形か imported-names の読み方を変えたら末尾の番号を上げる — 古い表は読まない)。
(val CLOSURE-TABLE ".doeff-closure-table.json")
(val CLOSURE-TABLE-TAG "doeff-cluster/closure-table/1")


;; --- root の .pyc の置き場(ADR-DOE-BUILD-002 R3d)----------------------------------------------------------------
;; --pycache-prefix の在る回は、.pyc を木の中でなく PYTHONPYCACHEPREFIX と同じ並べ方で置き場へ置き(_foundation/bytecode_pool の pyc-path)、
;; 焼きの記録(閉包の表・木の完成の印)も木の根でなく、置き場の下に木の dir を写した dir(記録の dir)へ置く — 木には何も書かない。

(defk records-dir [prefix tree]
  {:pre [(: prefix (| str None)) (: tree str)] :post [(: % str)] :tags {:context "worker" :role "judgment"}}
  "木 1 つの焼きの記録(閉包の表・木の完成の印)と .pyc を写す dir を求めるため: 置き場 prefix の下に木の絶対 path を写した dir(木の .pyc が
   並ぶ所の根 — cache_from_source の規則)。prefix が None(置き場を使わない回・前の形の写し元)なら木そのもの。"
  (if (is prefix None) tree (posixpath.join prefix (.lstrip tree "/"))))


(defk placed-pycs [rels tag]
  {:pre [(: rels (| list tuple)) (: tag str)] :post [(: % list)] :tags {:context "worker" :role "judgment"}}
  "記録の dir の下の file の相対 path の列から、.pyc を木の走査の答えと同じ綴り(<dir>/__pycache__/<名>.<tag>.pyc — code_plan の
   compile-plan・tree-problem・marker-content が読む形)の列にするため(名の順)。隠し file と隠し dir の下(焼きの記録)と、tag の違う .pyc
   は数えない。"
  (sorted (gfor rel rels
                :setv parts (.split rel "/")
                :if (and (not (any (gfor p parts (.startswith p ".")))) (.endswith (get parts -1) (+ "." tag ".pyc")))
                (posixpath.join #* (cut parts 0 -1) "__pycache__" (get parts -1)))))


(defk closure-table-text [rows hy-version]
  {:pre [(: rows tuple) (: hy-version str)] :post [(: % str)] :tags {:context "worker" :role "judgment"}}
  "木 1 つの閉包の表の行(ClosureRow の列)を表の file の中身(JSON の境界の 1 点)に綴るため。Hy の source の import の名は Hy の読み手の
   版で変わりうるので、Hy の版を載せる。"
  (json.dumps {"tag" CLOSURE-TABLE-TAG
               "hy" hy-version
               "rows" (lfor r rows [r.rel r.name (lfor #(dots name names) r.imports [dots name (list names)])])}
              :ensure-ascii False))


(defk closure-table-of [text hy-version]
  {:pre [(: text str) (: hy-version str)] :post [(: % (| dict None))] :tags {:context "worker" :role "judgment"}}
  "表の file の中身を、相対 path → ClosureRow の dict にするため。JSON でない・形の印か Hy の版が違う・行の形が違う表は None(その木は
   写し元の表を持たない物として扱う — 全部を今までどおり読む)。"
  (var parsed None)
  (try
    (:= parsed (json.loads text))
    (except [ValueError]
      (:= parsed None)))
  (val rows (if (and (isinstance parsed dict) (= (.get parsed "tag") CLOSURE-TABLE-TAG) (= (.get parsed "hy") hy-version))
                (.get parsed "rows")
                None))
  (val shaped (and (isinstance rows list)
                   (all (gfor r rows
                              (and (isinstance r list) (= (len r) 3) (isinstance (get r 0) str) (isinstance (get r 1) str)
                                   (isinstance (get r 2) list)
                                   (all (gfor e (get r 2)
                                              (and (isinstance e list) (= (len e) 3) (isinstance (get e 0) int) (isinstance (get e 1) str)
                                                   (isinstance (get e 2) list) (all (gfor x (get e 2) (isinstance x str)))))))))))
  (if shaped
      (dfor r rows (get r 0) (ClosureRow :rel (get r 0) :name (get r 1)
                                         :imports (tuple (gfor e (get r 2) #((get e 0) (get e 1) (tuple (get e 2)))))))
      None))


(defk changed-modules [visited same tables]
  {:pre [(: visited tuple) (: same frozenset) (: tables tuple)] :post [(: % frozenset)] :tags {:context "worker" :role "judgment"}}
  "写し元から変わった木の module 名を求めるため: 閉包の歩みが訪ねた module(visited — #(木の番号 相対 path module 名) の列)のうち写し元と
   同じ file でない物(変わった・増えた)と、写し元の表の module(tables — 木の順の 相対 path → ClosureRow の dict)のうち、今の歩みで
   写し元と同じ file と確かめられなかった物(消えた・変わった・今の閉包の外に出た)。same = 写し元と同じ file と確かめた #(木の番号 相対 path)。"
  (| (frozenset (gfor #(i rel name) visited :if (not-in #(i rel) same) name))
     (frozenset (gfor #(i table) (enumerate tables) row (.values table) :if (not-in #(i row.rel) same) row.name))))


(defk scoped-sources [sources scope]
  {:pre [(: sources (| list tuple)) (: scope (| frozenset None))] :post [(: % list)] :tags {:context "worker" :role "judgment"}}
  "木の走査の source の列(sources)を、その木の焼く範囲(scope — 閉包の相対 path・None = 根の下を全部)に絞るため(焼く物と検めの対象)。"
  (if (is scope None) (list sources) (lfor s sources :if (in s scope) s)))


(defk tree-failures [failures tree]
  {:pre [(: failures tuple) (: tree str)] :post [(: % list)] :tags {:context "worker" :role "judgment"}}
  "1 回の焼きの焼けなかった物(#(木の path 相対 path 理由) の列)から、木 1 つの物を #(相対 path 理由) の列で取り出すため(検めと印に載せる)。"
  (lfor f failures :if (= (get f 0) tree) #((get f 1) (get f 2))))


(defk tree-count [listed tree]
  {:pre [(: listed tuple) (: tree str)] :post [(: % int)] :tags {:context "worker" :role "judgment"}}
  "1 回の用意の答えの #(木の path 相対 path) の列(保存先から書いた物・焼かずに残した物)のうち、木 1 つの物の数を求めるため(報告の行の
   stored と reused)。"
  (sum (gfor r listed :if (= (get r 0) tree) 1)))


;; --- 焼く順と焼きの道具への受け渡し --------------------------------------------------------------

(defk bake-order [items]
  {:pre [(: items tuple)] :post [(: % tuple)] :tags {:context "worker" :role "judgment"}}
  "焼く物(BakeItem の列)を、pool へ渡す順の #(木の path 相対 path module 名) の列にするため: source の大きい順(同じ大きさは木の path と
   相対 path の順)。1 file の秒の偏りが大きく(中央値 0.17 秒・最大 6〜25 秒 — 大半は Hy の macro の展開で、大きい source ほど長い)、
   遅い物を先に配ると、最後に 1 core だけが長い file を焼いて残りが遊ぶ時間が減る。"
  (tuple (gfor item (sorted items :key (fn [i] #((- i.size) i.tree i.rel))) #(item.tree item.rel item.name))))


(defk bake-argv [python tool jobs paths store-module store progress [inherits #()] * [pycache None] [inherit-pycache None] [same-commit #()]]
  {:pre [(: python str) (: tool str) (: jobs int) (: paths tuple) (: store-module str) (: store (| str None)) (: progress (| str None))
         (: inherits tuple) (: pycache (| str None)) (: inherit-pycache (| str None)) (: same-commit tuple)]
   :post [(: % tuple)] :tags {:context "worker" :role "judgment"}}
  "焼きの道具(tool = worker 自身のコードの _foundation/bytecode_pool.hy)を起こす命令を組むため(python = 入口と同じ venv の interpreter —
   準備する root の venv・jobs = 並列数・paths = 焼く process の import の路の先頭に足す dir・store-module = worker の版の doeff-hy の
   code_store.py・store = 保存先の dir — None は保存先を使わない・progress = 進みの印の file — 道具が 1 つ用意するたびに時刻を進める・
   None は印を触らない・inherits = #(木の path 写し元の木の path) の列 — 道具が写し元の .pyc を置いて照らさずに残す・ADR-DOE-BUILD-002 R3c・
   pycache = root の .pyc の置き場・inherit-pycache = 写し元の木の root の置き場 — None は木の中の __pycache__・R3d・same-commit = 写し元の
   木と同じ commit の木の path の列 — 道具が全部の source を写し元と同じ中身と扱う)。"
  (+ #(python "-m" "hy" tool "--jobs" (str jobs) "--store-module" store-module)
     (tuple (gfor tree same-commit a #("--same-commit" tree) a))
     (if (is store None) #() #("--store" store))
     (if (is pycache None) #() #("--pycache-prefix" pycache))
     (if (is inherit-pycache None) #() #("--inherit-pycache-prefix" inherit-pycache))

     (if (is progress None) #() #("--progress" progress))
     (tuple (gfor p paths a #("--path" p) a))
     (tuple (gfor #(tree source) inherits a #("--inherit" tree source) a))))


(defk bake-input [items [changed (frozenset)]]
  {:pre [(: items tuple) (: changed frozenset)] :post [(: % str)] :tags {:context "worker" :role "judgment"}}
  "焼く物(#(木の path 相対 path module 名) の列)を焼きの道具の標準入力(1 つ 1 行・tab で区切る・この順に焼く)にするため。写し元から
   変わった module(changed)は 1 つ 1 行の `changed\\t<module 名>`(名の順)。"
  (+ (.join "" (gfor #(tree rel name) items (.format "{}\t{}\t{}\n" tree rel name)))
     (.join "" (gfor name (sorted changed) (.format "changed\t{}\n" name)))))


(defk bake-answer [text]
  {:pre [(: text str)] :post [(: % BakeAnswer)] :tags {:context "worker" :role "judgment"}}
  "焼きの道具の標準出力(1 つ 1 行 — 焼けなかった物は `failed\\t<木の path>\\t<相対 path>\\t<理由>`・保存先の code から書いた物は
   `stored\\t<木の path>\\t<相対 path>`・分け合う保存先の code から書いた物は `fetched\\t<木の path>\\t<相対 path>`・焼かずに残した物は
   `reused\\t<木の path>\\t<相対 path>`・保存先へ書けなかった理由は `unstored\\t<理由>`)を BakeAnswer にするため。"
  (val rows (tuple (gfor line (.splitlines text) (.split line "\t" 3))))
  (BakeAnswer :failed (tuple (gfor r rows :if (and (= (len r) 4) (= (get r 0) "failed")) (tuple (cut r 1 None))))
              :stored (tuple (gfor r rows :if (and (= (len r) 3) (= (get r 0) "stored")) (tuple (cut r 1 None))))
              :reused (tuple (gfor r rows :if (and (= (len r) 3) (= (get r 0) "reused")) (tuple (cut r 1 None))))
              :fetched (tuple (gfor r rows :if (and (= (len r) 3) (= (get r 0) "fetched")) (tuple (cut r 1 None))))
              :unstored (tuple (gfor line (.splitlines text) :if (.startswith line "unstored\t") (cut line (len "unstored\t") None)))))


;; --- 報告の行 ------------------------------------------------------------------------------

(defk tree-line [outcome]
  {:pre [(: outcome TreeOutcome)] :post [(: % str)] :tags {:context "worker" :role "judgment"}}
  "木 1 つの報告の行を作るため(呼び手が木ごとの問題を読む形 — 問題の文の改行は空白にして 1 行に収める)。fetched は failed の後ろ —
   読み手(worker/protocol/env_translation の TREE-PATTERN)は欄の無い行も読む。"
  (.format "tree={} stored={} rebuilt={} reused={} failed={} fetched={} problem={}" outcome.named outcome.stored outcome.rebuilt
           outcome.reused outcome.failed outcome.fetched
           (if (is outcome.problem None) "-" (.replace outcome.problem "\n" " "))))


(defk total-line [summary]
  {:pre [(: summary BakeSummary)] :post [(: % str)] :tags {:context "worker" :role "judgment"}}
  "全体の報告の行を作るため(頭は stored=… rebuilt=… reused=… — 呼び手はこの行で合計を読む・秒は処理ごとに分けて名乗る)。fetched
   (分け合う保存先から書いた数)は末尾 — 読み手(env_translation の COMPILED-PATTERN)は欄の無い行も読む。"
  (.format "stored={} rebuilt={} reused={} failed={} compile_s={} closure_s={} scan_s={} fetched={}"
           (sum (gfor t summary.trees t.stored)) (sum (gfor t summary.trees t.rebuilt)) (sum (gfor t summary.trees t.reused))
           (sum (gfor t summary.trees t.failed))
           (round summary.compile-s 2) (round summary.closure-s 2) (round summary.scan-s 2)
           (sum (gfor t summary.trees t.fetched))))


(defk fetch-failure-line [answer]
  {:pre [(: answer FetchAnswer)] :post [(: % (| str None))] :tags {:context "worker" :role "judgment"}}
  "取るだけの形(--fetch-only)で分け合う保存先が読めないか、取れない file が 1 つでも在る時に、標準エラーへ出す 1 行の訳を作るため
   (全部揃っていれば None)。分け合う保存先が読めない時はその理由を 1 行にし、取れない file が在る時は取れなかった数と最初の file
   (木と相対 path の順の先頭 — 並列の終わりの順に依らない)を 1 行にする。"
  (cond
    (is-not answer.share-problem None)
      (.format "fetch-only: 分け合う保存先を読めないため焼かずに中止: {}" (.join " " (.split answer.share-problem)))
    answer.missing
      (do (val ordered (sorted answer.missing))
          (val first (get ordered 0))
          (.format "fetch-only: 取れない file が {} 本あるため焼かずに中止(最初: {}/{})"
                   (len ordered) (get first 0) (get first 1)))
    True None))
