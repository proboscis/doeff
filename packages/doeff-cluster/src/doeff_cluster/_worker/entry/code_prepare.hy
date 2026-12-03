;;; 展開したコードの木の bytecode を、木の中だけに「実行時に source の hash を検める」方式で用意する道具。1 回の起動で幾つもの木を用意する。
;;;
;;; worker は版ごとに木を展開する。.pyc は source の中身で引く保存先(doeff-hy の code_store — 入口は 1 つ・版・木・root をまたいで中身の同じ
;;; source の code を引く)から書き、無い物・今の macro に合わない物だけを焼いて保存先へ足す(#3858 — 前は前の版の木から変わっていない file の
;;; .pyc を hardlink で引き継いだので、引き継ぎ元の root が無い時 — 新しい worker・空の /work・テストの 1 台 — は全部を焼き直した)。
;;; 保存先の上で、写し元の木(--inherit — 準備がこの木を hardlink で写した、依存のキーの同じ完成済みの root の木・ADR-DOE-BUILD-002 R3c)が
;;; 全部の木に在れば、写し元と同じ file(同じ inode)の source は、閉包の import の名を写し元の木の閉包の表(bake_plan の CLOSURE-TABLE)から
;;; 読み、.pyc は焼きの道具が写し元から置いて、依る macro の module が変わらなければ照らさずに残す — 仕事は写し元からの差の大きさになる。
;;; 検める方式(PEP 552 の checked hash)なので、保存先の code を誤って使っても import が source の hash を突き合わせて焼き直す — 古い
;;; bytecode が黙って使われることはない。Hy の source の code は、さらに展開が依った macro の記録を今の環境の macro の file と照らしてから使う。
;;; 共有の venv・doeff・標準 library には書かない(本番の image の焼き方 deploy/bytecode.py は木の外も歩き、実行時に検めない方式で焼くので、
;;; 中身の動く手元の環境には使えない)。
;;;
;;;   PYTHONDONTWRITEBYTECODE=1 hy <worker のコード>/doeff_cluster/_worker/entry/code_prepare.hy --revision <版> [--jobs N]
;;;       [--entries <module,…>] [--progress <進みの印の file>] --tree <木> --roots <根,…> [--tree … --roots … …]
;;;       [--inherit <写し元の木|空> …(木ごとに 1 つ・--tree の順)] [--inherit-same-commit <1|空> …(木ごとに 1 つ・--tree の順 —
;;;       1 = 写し元の木と同じ commit の木: 閉包の表と .pyc を、file の同じさを読まずに全部の source について引き継ぐ)]
;;;
;;; 木ごとの引数の揃え方(1 つだけ): --tree・--roots は --tree の順に並べる。--roots は木ごとに必ず 1 つ(import の根 — 木の中の dir・`,` で
;;; 並べる・前が先)。数が揃わなければ使い方の誤り(終わり 2)。保存先の dir は環境変数 DOEFF_HY_CODE_STORE(code_store の store-dir —
;;; worker の起動の script の既定は $WORK_DIR/state/doeff-hy-code-store・`off` なら保存先を使わずに全部を焼く)。
;;;
;;; 手順(全部の木を 1 回の process で — 木ごとに順に起こすと、木 1 つの終わりを待つ間ほかの core が遊ぶ):
;;;   1 走査      木ごとに ScanTree
;;;   2 閉包      --entries を渡すと、その module から import を静的に辿り(Hy の import / require と Python の import)、どの木の
;;;               module にも解ける所まで辿った閉包だけを用意する(ある木の module が import する別の木の module も入る)。木の外の module
;;;               (標準・第三者)は辿らない。閉包の外の module は子が import した時に作られる(用意する物が減るだけで正しさは変わらない)。
;;;               --entries が無ければ全部の木の根の下を全部用意する。
;;;               import の名は構文の読み(Hy の read-many・Python の ast.parse — 閉包の秒の大半)で求め、保存先に source の中身の鍵で
;;;               置く(種類 .imports — 形は bake_plan)。次の準備は中身の同じ source の entry を使い、中身の変わった file だけを読む。
;;;               一回り(closure-step の答え)の source と entry は、それぞれまとめて thread の pool で並べて読む(効果 ReadSources・
;;;               ReadStoreEntries — disk の 1 回の読みの待ちを積もらせない)。
;;;   進みの印  --progress の file の時刻を、走査の後・閉包の一回りごと・焼きの前と後に進め(効果 MarkProgress)、焼きの道具にも渡して
;;;             1 つ用意し終えるたびに進めさせる。呼び手の準備は印の
;;;             時刻で停滞を見分けるので、disk が遅いだけの歩みを止まりと読ませない。
;;;   3 用意      用意する物を全部の木から集め、source の大きい順に 1 つの process の pool へ 1 つずつ渡す(BakeSources — 答え手は焼きの
;;;               道具 _foundation/bytecode_pool.hy を子 process で起こす)— 1 file の秒の偏りが大きい(大半は Hy の macro の展開)ので、
;;;               名の順・束で渡すと最後に遅い file を 1 core で待つ。並列数の既定は cgroup の CPU の上限(pod の limits・天井 BAKE-JOBS-CEILING)で、
;;;               --jobs とともにこの process の居る cgroup の memory の空きで絞る(bake_plan の bake-jobs-of — 焼く子 1 本の山の見積もり
;;;               BAKE-CHILD-BYTES)。道具は 1 つずつ
;;;               保存先の code を引き(stored)、無ければ焼いて足す(rebuilt)。木に既に在る .pyc が今の source と macro に合う物は
;;;               焼かずに残す(reused — 同じ commit の木を hardlink で写した root)。
;;;   4 検めと印   木ごとに用意した後を走査し直し、用意するべき source ごとに .pyc が在ること(焼けなかった file は理由つきで印に載せる)を
;;;               検めてから、木の根に完成の印(MARKER)を置く。検めが通らない木には印を置かない。
;;;   置き場     --pycache-prefix = root の .pyc の置き場(ADR-DOE-BUILD-002 R3d)。在れば .pyc は木の中でなく PYTHONPYCACHEPREFIX と同じ並べ方で
;;;               置き場へ置き(焼きの道具の pyc-path)、閉包の表と完成の印も木の根でなく記録の dir(bake_plan の records-dir — 置き場の下に
;;;               木の dir を写した dir)へ置き、検めの .pyc は記録の dir を歩いて数える(placed-files)— 木には何も書かない。木は子の import の
;;;               路と同じ綴り(--tree の綴りを正規化した絶対 path — symlink を辿らない)で扱う(置き場の path は source の path の字面で決まる)。
;;;               --inherit-pycache-prefix = 写し元の木の root の置き場(その dir が無ければ、置き場を使う前の形の root として写し元の木の中の
;;;               __pycache__ と記録を読む)。
;;;
;;; 報告(stderr の slog の行): 木ごとに `tree=<--tree の綴り> stored=N rebuilt=N reused=N failed=N fetched=N problem=<文|->`、最後に全体の
;;; `stored=N rebuilt=N reused=N failed=N compile_s=… closure_s=… scan_s=… fetched=N`(用意する計画の file のうち stored = 保存先の code から
;;; 書いた・fetched = 分け合う保存先の code から書いた(ほかの機体が焼いた物 — ADR-DOE-BUILD-002 R8)・rebuilt = 焼いた・reused = 焼かずに
;;; 残した・failed = 焼けなかった — 5 つの和が計画の数・scan_s = 木の走査・closure_s = 閉包の歩み・compile_s = 保存先の引きと焼き)。--entries の在る時は閉包の歩みの後に `closure_modules=N closure_reread=N`(閉包の source の数・そのうち
;;; 構文を読み直した数)。検めの通らない木が 1 つでも在れば終わり 1(ほかの木の印は置く)。
;;; 実行環境の準備(worker/protocol/env_translation)は木ごとの行を読み、版ごとのコードの木の準備(worker/core/code_rules の script)は印の
;;; 有無を確かめる。
;;;
;;; 形: 純粋な判断と record(引数の揃え・閉包の歩み・import の名の entry の形・焼く順・報告の行)は worker/core/bake_plan.hy、走査と印は木の
;;; 効果(worker/protocol/tree_files の tree-files が汎用の file の効果へ出し直す — #2468)、保存先の entry の読み書きはこの file の効果
;;; ReadStoreEntry・WriteStoreEntry・DiscardStoreEntry(答え手 store-entries が code_store を呼ぶ)、焼きはこの file の効果 BakeSources(答え手
;;; pool-tool-baker が焼きの道具を汎用の子 process の効果 RunProcess で起こす — 生の process の pool は foundation の層だけが持つ)。
;;; main が本物の os-file-handler と subprocess-handler を被せる。経過の秒は doeff-time の GetMonotonic(main が sync-time-handler を被せる)。
;;;
;;; 版に依らず効く形: この file は worker の版の file だが、準備する root の venv の python と import の路で走る(import する doeff は
;;; root の版)。だから手順はこの file に置き、root の側から import するのは、cluster で動く job の doeff の版から変わっていない部品の
;;; 名前と引数の形だけ(code_plan の compile-plan・marker-content・tree-problem と bake_plan が読む module-name・imported-names、code_model の
;;; ScanTree・WriteMarker・Note、tree_files の tree-files、file_effects・process_effects の効果と file-done、os_file・os_process・handlers・
;;; doeff-time の答え手)。判断の module bake_plan と焼きの道具 bytecode_pool も worker の版の file なので、package の import でなく、この file の
;;; 位置から求めた path で読む・起こす(package の名 doeff_cluster._worker.core.bake_plan で引くと root の版の doeff の物になり、この module を
;;; 持たない古い版の root で落ちる)。保存先の入口 code_store も、root の版の doeff-hy は持たない版でありうるので、worker の版の doeff-hy の
;;; file を同じ checkout の中の位置から求めた path で読む(worker のコードは doeff の checkout の packages/doeff-cluster/src に在る)。
;;; 古い入口: root の側の worker/core/code_prepare の prepare-tree、code_plan の carry-pairs、code_model の LinkPycs と python_bytecode の
;;; compile-python-sources・prepare-compile-path は、版を上げていない worker の古い入口が呼ぶので名前と引数の形を変えない(消すのは全 worker の
;;; 版上げの後の別の変更)。
;;;
;;; 道具は worker 自身のコードから file の path で起動する(準備する版の木から -m で起動すると、道具を持たない
;;; 古い版では道具が見つからない — 2026-09-23 に node-a の版 8d7181f が bytecode 0 のまま完成品になった原因)。
(require doeff-hy.macros [defk deff defhandler val var <-])
(val MODULE-TAGS {:context "worker" :role "main"})
(import _thread)
(import argparse)
(import concurrent.futures [ThreadPoolExecutor])
(import hy)
(import importlib.machinery)
(import importlib.util)
(import json)
(import marshal)
(import os)

(import posixpath)
(import sys)
(import threading)
(import time)
(import dataclasses [dataclass])  ; dataclass は効果の型が使う
(import pathlib [Path])
(import types [ModuleType])
(import doeff [EffectBase run with-handlers])
(import doeff_time [GetMonotonic sync-time-handler])
(import doeff_core_effects [slog-handler])
(import doeff_core_effects [FileFailed ListDirectory MakeDirectory PathKind PathStat ReadText StatPath]
        doeff_core_effects._file_effects [file-done])
(import doeff_core_effects [os-file-handler])
(import doeff_core_effects [subprocess-handler])
(import doeff_core_effects [InterpreterFacts ProcessOutcome ReadInterpreter RunProcess])
(import doeff_cluster._worker.core.code_plan [MARKER compile-plan marker-content tree-problem])
(import doeff_cluster._worker.intent.code_model [ScanTree WriteMarker Note])
(import doeff_cluster._worker.protocol.tree_files [tree-files])


;; --- worker の版の file の置き場 ---------------------------------------------------------------

;; worker 自身のコードの doeff_cluster の dir(この file は doeff_cluster/_worker/entry/ に在る)。
(val WORKER-CODE (. (Path __file__) (resolve) parent parent parent))
;; 判断の module と、その module 名(package の名と重ならない名 — package の名で引くと root の版の物になる)。
(val BAKE-PLAN (str (/ WORKER-CODE "_worker" "core" "bake_plan.hy")))
(val BAKE-PLAN-MODULE "doeff_cluster_worker_bake_plan")
;; 焼きの道具(生の process の pool を持つ foundation の console の道具)。
(val POOL-TOOL (str (/ WORKER-CODE "_foundation" "bytecode_pool.hy")))
;; 保存先の入口(worker の版の doeff-hy の code_store — worker のコード doeff_cluster は doeff の checkout の packages/doeff-cluster/src/ に在る)と、
;; その module 名(root の版の doeff_hy_bytecode_guard._code_store と重ならない名)。
(val CODE-STORE (str (/ (. WORKER-CODE parent parent parent) "doeff-hy" "src" "doeff_hy_bytecode_guard" "_code_store.py")))
(val CODE-STORE-MODULE "doeff_cluster_worker_code_store")


(defk module-at [name path]
  {:pre [(: name str) (: path str)] :post [(: % ModuleType)] :tags {:context "worker" :role "main"}}
  "worker 自身のコード(と同じ checkout の doeff-hy)の file を、package の import でなく path で module として読むため(頭の註の「版に依らず
   効く形」)。name は sys.modules に置く名(record の dataclass が自分の module を引くため)。"
  (val loader (importlib.machinery.SourceFileLoader name path))
  (match (importlib.util.spec-from-file-location name path :loader loader)
    None (raise (ImportError (.format "{} を module として読めない" path)))
    spec (do (val module (importlib.util.module-from-spec spec))
             (setv (get sys.modules name) module)
             (.exec-module loader module)
             module)))


;; 純粋な判断と record(worker/core/bake_plan.hy — 名は plan.<名> で引く)と、保存先の入口(code_store — 名は store.<名> で引く)。
(val plan (run (module-at BAKE-PLAN-MODULE BAKE-PLAN)))
(val store (run (module-at CODE-STORE-MODULE CODE-STORE)))
;; 取るだけの形(--fetch-only)で取れない file が在るか分け合う保存先が読めない時の終了 code(呼び手と検が引く定数)。
(val FETCH-ONLY-EXIT-CODE plan.FETCH-ONLY-EXIT-CODE)


;; --- 焼きの並列数 -----------------------------------------------------------------------------

(defk usable-cpus []
  {:pre [] :post [(: % int)] :tags {:context "worker" :role "main"}}
  "この process が使える CPU の数(affinity と cgroup の上限の小さい方)— 焼きの並列数の既定。cgroup の cpu.max は file の効果で読む
   (答え手 = 入口の os-file-handler・無い / 読めない = 上限なし)。"
  (val available (if (hasattr os "sched_getaffinity") (len (os.sched-getaffinity 0)) (or (os.cpu-count) 1)))
  (<- cpu-max (ReadText "/sys/fs/cgroup/cpu.max"))
  (<- limit int (plan.cpu-limit-of (if (isinstance cpu-max str) cpu-max None) available))
  limit)


(defk usable-memory []
  {:pre [] :post [(: % (| int None))] :tags {:context "worker" :role "main"}}
  "この process の木が使える memory の空き(byte — この process の cgroup とその上の層の 上限 − 今の使い の最小・上限の無い層だけなら
   None)— 焼きの並列数を memory で絞る材料(plan.bake-jobs-of)。/proc/self/cgroup と層ごとの memory.max・memory.current は file の効果で
   読む(答え手 = 入口の os-file-handler・読めない file の層は数えない)。"
  (<- own (ReadText "/proc/self/cgroup"))
  (<- dirs tuple (plan.cgroup-levels-of (if (isinstance own str) own None) "/sys/fs/cgroup"))
  (var levels #())
  (for [d dirs]
    (<- cap (ReadText (posixpath.join d "memory.max")))
    (<- now (ReadText (posixpath.join d "memory.current")))
    (:= levels (+ levels #(#((if (isinstance cap str) cap None) (if (isinstance now str) now None))))))
  (<- room (| int None) (plan.memory-room-of levels))
  room)


;; --- 焼きの効果 --------------------------------------------------------------------------

(defclass [(dataclass :frozen True)] BakeSources [EffectBase]
  "用意する物を 1 つの process の pool で用意する。items = #(木の path 相対 path module 名) の列(この順に pool へ渡す)・jobs = 並列数・
   paths = 焼く process の import の路の先頭に足す dir(前が先)・code-store = 保存先の dir(None = 保存先を使わない)。答え = bake_plan の
   BakeAnswer(焼けなかった物・保存先の code から書いた物・在る .pyc が今の source と macro に合うので焼かずに残した物・保存先へ書けなかった
   理由)。"
  (#^ tuple items)
  (#^ int jobs)
  (#^ tuple paths)
  (#^ (| str None) code-store)
  ;; 写し元の木(#(木の path 写し元の木の path) の列)と、写し元から変わった module 名(ADR-DOE-BUILD-002 R3c — 空 = 引き継がない)。
  (setv #^ tuple inherits #())
  (setv #^ frozenset changed (frozenset))
  ;; 写し元の木と同じ commit の木の path(道具が全部の source を写し元と同じ中身と扱う — 読み専用の mount の木は同じ inode に見えない)。
  (setv #^ tuple same-commit #()))


(defclass [(dataclass :frozen True)] FetchSources [EffectBase]
  "取るだけの形(--fetch-only)で、用意する物を機体の保存先と分け合う保存先から取り寄せて .pyc を置く(焼かない — BakeSources を呼ばず
   bytecode_pool も起こさない)。items = #(木の path 相対 path module 名) の列・jobs = 取り寄せの並列数の上限・paths = import の路の
   先頭に足す dir(前が先)・code-store = 保存先の dir(None = 保存先を使わない)・inherits = 写し元の木(#(木の path 写し元の木の path) の列)・
   changed = 写し元から変わった module 名。答え = bake_plan の FetchAnswer。"
  (#^ tuple items)
  (#^ int jobs)
  (#^ tuple paths)
  (#^ (| str None) code-store)
  (setv #^ tuple inherits #())
  (setv #^ frozenset changed (frozenset)))


;; --- 保存先の entry の効果(閉包の import の名 — 答え手 store-entries が code_store を呼ぶ)----------------------------------

(defclass [(dataclass :frozen True)] WriteStoreEntry [EffectBase]
  "保存先へ entry を書く(一時の file に書いてから置き換える)。答え = 書けなかった理由か None。"
  (#^ str path)
  (#^ bytes data))


(defclass [(dataclass :frozen True)] DiscardStoreEntry [EffectBase]
  "壊れた entry を名指しの 1 行で除く(呼び手は作り直す)。答え = None。"
  (#^ str path)
  (#^ str problem))


;; --- 閉包の歩みの読みと進みの印の効果--------------------------------------------
;; 閉包の歩みは一回り(closure-step の答え)ごとに、訪ねる source と保存先の entry を全部まとめて読む。1 つずつ順に読むと、disk の 1 回の
;; 読みの待ちがそのまま積もる — 2026-10-26 に機体の USB の SSD の trim が読みを 1 回 50〜290 ms にした間、1 つずつ読む歩みは 202 秒・
;; 600 秒超(準備が止まりと判じられた)、並べて読む焼きは 3 秒だった。答え手(closure-reads)が並べて読む。

(defclass [(dataclass :frozen True)] ReadSources [EffectBase]
  "閉包の歩みの一回りで訪ねる source を全部読む(path の列 — 答え手が並べて読む)。答え = path の順の中身の列(読めない file は None —
   呼び手は何も import しない物として扱う)。"
  (#^ tuple paths))


(defclass [(dataclass :frozen True)] ReadStoreEntries [EffectBase]
  "保存先の entry を幾つも読む(path か None の列 — 答え手が並べて読む・当たれば entry の時刻を進める)。答え = path の順の中身の列
   (path が None・無い・読めない entry は None)。"
  (#^ tuple paths))


(defclass [(dataclass :frozen True)] SameFiles [EffectBase]
  "path の組(#(新しい木の path 写し元の木の path) の列)ごとに、2 つが同じ file(同じ inode — 準備が hardlink で写した、中身の変わらない
   source)かを読む(答え手が並べて読む)。答え = 組の順の bool の列(どちらかを読めない組は偽)。"
  (#^ tuple pairs))


(defclass [(dataclass :frozen True)] ParseImports [EffectBase]
  "閉包の一回りで保存先に entry の無い source の import の名を構文で読む(#(相対 path 中身) の列 — 答え手が並べて読む)。答え = 組の順の
   import の名の列(bake_plan の imported-names の答えの形)。"
  (#^ tuple sources))


(defclass [(dataclass :frozen True)] ReadClosureTable [EffectBase]
  "写し元の木の閉包の表の file を読む。答え = 中身か None(無い・読めない)。"
  (#^ str path))


(defclass [(dataclass :frozen True)] WriteClosureTable [EffectBase]
  "木の閉包の表の file を書く(一時の file に書いてから置き換える — 記録の dir は呼び手が先に作る)。答え = 書けなかった理由か None。"
  (#^ str path)
  (#^ str text))


(defclass [(dataclass :frozen True)] WriteReadyMark [EffectBase]
  "置き場を使う回の木の完成の印の file を記録の dir に書く(一時の file に書いてから置き換える・記録の dir は呼び手が先に作る — 置き場を使わない回は
   root の側の WriteMarker が木の根へ書く)。答え = 書けなかった理由か None。"
  (#^ str path)
  (#^ str text))



(defclass [(dataclass :frozen True)] MarkProgress [EffectBase]
  "準備の進みの印(呼び手の準備が渡す file)の時刻を進める。呼び手は印の時刻で準備の停滞を見分けるので、遅いが進んでいる歩みと焼きを
   止まりと読ませないため。答え = None(印の無い起動では何もしない)。")


;; --- Program -----------------------------------------------------------------------------

(defk bake-trees [shaped [inherits #()] * [literal False] [sames #()]]
  {:pre [(: shaped tuple) (: inherits tuple) (: literal bool) (: sames tuple)] :post [(: % tuple)] :tags {:context "worker" :role "main"}}
  "揃えた木の組(TreeArgs の列)を焼く木(BakeTree の列)にするため: 木の path を symlink を辿った絶対 path にする(読めなければ OSError)。
   inherits = 木の順の写し元の木(plan.tree-inherits の答え — 空 = どの木にも無い)。sames = 木の順の、写し元の木と同じ commit か
   (plan.tree-same-commits の答え — 空 = どの木も違う)。literal = 置き場を使う回(頭の註の「置き場」)— 木の
   path は綴りを正規化した絶対 path のまま(symlink を辿らない — 子の import の路と同じ字面)。"
  (var trees #())
  (for [#(i given) (enumerate shaped)]
    (<- seen PathStat (file-done (StatPath given.named)))
    (val path (if literal (posixpath.normpath (posixpath.abspath given.named)) seen.real-path))
    (val inherit (if inherits (get inherits i) None))
    (:= trees (+ trees #((plan.BakeTree :named given.named :path path :roots given.roots
                                        :inherit (if (and literal (is-not inherit None)) (posixpath.normpath inherit) inherit)
                                        :inherit-same (and (is-not inherit None) (bool sames) (get sames i)))))))
  trees)


(defk placed-files [root rel]
  {:pre [(: root str) (: rel str)] :post [(: % tuple)] :tags {:context "worker" :role "main"}}
  "記録の dir root の下(rel = root からの相対の dir・空 = root)の file の相対 path(posix)を、file の効果 ListDirectory で dir ごとに
   歩いて並べるため(無い・読めない dir は空 — 記録の dir は .pyc の無い木では無い)。"
  (<- listed (ListDirectory (if rel (posixpath.join root rel) root)))
  (var found #())
  (when (not (isinstance listed FileFailed))
    (for [entry listed]
      (val here (if rel (posixpath.join rel entry.name) entry.name))
      (cond
        (= entry.kind PathKind.DIRECTORY) (do (<- below tuple (placed-files root here))
                                              (:= found (+ found below)))
        (= entry.kind PathKind.FILE) (:= found (+ found #(here))))))
  found)


(defk scan-tree [tree prefix]
  {:pre [(: tree plan.BakeTree) (: prefix (| str None))] :post [(: % tuple)] :tags {:context "worker" :role "main"}}
  "木 1 つを走査の答え #(source の列 .pyc の列) にするため: source は木を走査し、.pyc は置き場を使う回なら記録の dir を歩いた物
   (木の走査と同じ綴り — plan.placed-pycs)、使わない回は木の中の __pycache__ の物(ScanTree の答えのまま)。"
  (<- scanned tuple (ScanTree tree.path))
  (if (is prefix None)
      scanned
      (do (<- records str (plan.records-dir prefix tree.path))
          (<- rels tuple (placed-files records ""))
          (<- pycs list (plan.placed-pycs rels sys.implementation.cache-tag))
          #((get scanned 0) pycs))))


(defk imports-entry-path [code-store rel text hy-version]
  {:pre [(: code-store (| str None)) (: rel str) (: text str) (: hy-version str)] :post [(: % (| str None))] :tags {:context "worker" :role "main"}}
  "source 1 つの import の名の entry の path を求めるため(source の中身の鍵 — 保存先を使わない時は None)。"
  (if (is code-store None)
      None
      (do (<- parts tuple (plan.imports-key-parts rel hy-version))
          (store.entry-path code-store (store.content-key parts (.encode text "utf-8")) store.IMPORTS-SUFFIX))))


(defk stored-imports [path data]
  {:pre [(: path (| str None)) (: data (| bytes None))] :post [(: % (| tuple None))] :tags {:context "worker" :role "main"}}
  "読んだ entry の中身を source 1 つの import の名にするため(entry が無い・保存先を使わない時は None)。形の違う entry は名指して除き
   None(呼び手は構文を読み直して書き直す)。"
  (match data
    None None
    _ (do (<- read (| tuple str) (plan.imports-of-entry data))
          (match read
            (tuple) read
            problem (do (<- (DiscardStoreEntry path problem))
                        None)))))


(defk store-imports [code-store rel text hy-version imports]
  {:pre [(: code-store (| str None)) (: rel str) (: text str) (: hy-version str) (: imports tuple)] :post [(: % (| str None))]
   :tags {:context "worker" :role "main"}}
  "読み直した source 1 つの import の名を保存先へ足すため(source の中身の鍵)。答え = 書けなかった理由か None(保存先を使わない時も None)。"
  (if (is code-store None)
      None
      (do (<- parts tuple (plan.imports-key-parts rel hy-version))
          (val path (store.entry-path code-store (store.content-key parts (.encode text "utf-8")) store.IMPORTS-SUFFIX))
          (<- data bytes (plan.imports-entry imports))
          (<- problem (| str None) (WriteStoreEntry path data))
          problem)))


(defk inherited-tables [trees hy-version [inherit-prefix None]]
  {:pre [(: trees tuple) (: hy-version str) (: inherit-prefix (| str None))] :post [(: % (| tuple None))] :tags {:context "worker" :role "main"}}
  "木ごとの写し元の閉包の表(相対 path → ClosureRow の dict)を読むため(ADR-DOE-BUILD-002 R3c)。全部の木に写し元の木と読める表が在る
   時だけ木の順の表の列、1 つでも欠ければ None(どの木も引き継がない — 欠けた木の消えた module が分からず、焼きの道具へ渡す changed を
   求められない)。表は写し元の木の記録の dir(inherit-prefix = 写し元の root の置き場 — None は写し元の木の根)に在る。"
  (var tables #())
  (for [tree trees]
    (var table None)
    (when (is-not tree.inherit None)
      (<- records str (plan.records-dir inherit-prefix tree.inherit))
      (<- text (| str None) (ReadClosureTable (posixpath.join records plan.CLOSURE-TABLE)))
      (when (is-not text None)
        (<- read (| dict None) (plan.closure-table-of text hy-version))
        (:= table read)))
    (:= tables (+ tables #(table))))
  (if (and tables (all (gfor t tables (is-not t None)))) tables None))


(defk read-imports [trees places code-store hy-version]
  {:pre [(: trees tuple) (: places tuple) (: code-store (| str None)) (: hy-version str)] :post [(: % tuple)]
   :tags {:context "worker" :role "main"}}
  "閉包の一回りで写し元から引き継げない source(places — #(木の番号 相対 path) の列)の import の名を読むため: source と保存先の entry を
   それぞれまとめて読み(答え手が並べて読む — 効果の頭の註)、保存先に中身の同じ source の entry が在ればそれを使い、無ければ構文を読んで
   保存先へ足す(頭の註の手順 2・#3858)。答え = places の順の #(import の名か None〔読めない source〕 構文を読み直したか 保存先へ書けなかった
   理由か None) の列。"
  (<- texts tuple (ReadSources (tuple (gfor place places (posixpath.join (. (get trees (get place 0)) path) (get place 1))))))
  (var paths #())
  (for [#(place text) (zip places texts)]
    (if (is text None)
        (:= paths (+ paths #(None)))
        (do (<- path (| str None) (imports-entry-path code-store (get place 1) text hy-version))
            (:= paths (+ paths #(path))))))
  (<- datas tuple (ReadStoreEntries paths))
  (var storeds #())
  (for [#(text path data) (zip texts paths datas)]
    (if (is text None)
        (:= storeds (+ storeds #(None)))
        (do (<- stored (| tuple None) (stored-imports path data))
            (:= storeds (+ storeds #(stored))))))
  ;; entry の無い source の構文の読みは一回りの分をまとめて答え手へ渡す(答え手が並べて読む — 冷えた機体では閉包の秒の大半)。
  (val misses (tuple (gfor #(place text stored) (zip places texts storeds) :if (and (is-not text None) (is stored None))
                           #((get place 1) text))))
  (<- parsed tuple (ParseImports misses))
  (val listed-of (dict (zip misses parsed)))
  (var answers #())
  (for [#(place text stored) (zip places texts storeds)]
    (val rel (get place 1))
    (cond
      (is text None) (:= answers (+ answers #(#(None False None))))
      (is stored None)
      (do (val listed (get listed-of #(rel text)))
          (<- problem (| str None) (store-imports code-store rel text hy-version listed))
          (:= answers (+ answers #(#(listed True problem)))))
      True (:= answers (+ answers #(#(stored False None))))))
  answers)


(defk closure-of-trees [trees sources entries code-store hy-version [inherit-prefix None]]
  {:pre [(: trees tuple) (: sources tuple) (: entries tuple) (: code-store (| str None)) (: hy-version str) (: inherit-prefix (| str None))]
   :post [(: % plan.ClosureWalk)]
   :tags {:context "worker" :role "main"}}
  "木ごとの焼く範囲(trees と同じ順の、相対 path の frozenset か None = 根の下を全部)を求めるため。entries が在れば、entries から import を
   静的に辿った、木をまたぐ閉包(source は module ごとに 1 度だけ読む — 読めない source は何も import しない物として扱う)。
   全部の木に写し元の木と閉包の表が在れば(inherited-tables)、写し元と同じ file の source は表の import の名を使い、source も保存先の
   entry も読まない(ADR-DOE-BUILD-002 R3c)。ほかの source の import の名は read-imports が読む。保存先へ書けなかった理由は Note に
   1 度ずつ出す(次の準備が読み直すだけ)。答え = 焼く範囲・次の準備に残す閉包の表の行・写し元から変わった module(plan.ClosureWalk)。"
  (if (not entries)
      (plan.ClosureWalk :scopes (tuple (gfor _ trees None)) :rows (tuple (gfor _ trees #())) :changed None)
      (do (<- index (plan.module-index trees sources))
          (<- tables (| tuple None) (inherited-tables trees hy-version inherit-prefix))
          (var seen (frozenset))
          (var frontier (frozenset entries))
          (var modules 0)
          (var reread 0)
          (var carried 0)
          (var unstored #())
          (var same (frozenset))
          (var visited #())
          (var rows #())
          (while frontier
            (<- found tuple (plan.closure-step index frontier seen))
            (:= seen (| seen (frozenset found)))
            (var places #())
            (for [m found]
              (<- place tuple (plan.module-place index m))
              (:= places (+ places #((tuple place)))))
            ;; 写し元の表に行の在る source は、写し元と同じ file かを一回りでまとめて読む(同じ file なら中身は写し元のまま)。写し元と
            ;; 同じ commit の木(BakeTree の inherit-same)の source は読まずに同じ中身と扱う — 読み専用の mount の木は root ごとに device が
            ;; 違い、同じ file に見えない(前は依存の repo の全 module が変わった物に入り、業務の木の全部が照らしへ落ちた — 2026-11-24)。
            (val candidates (if (is tables None) #() (tuple (gfor #(i rel) places :if (in rel (get tables i)) #(i rel)))))
            (val whole (frozenset (gfor c candidates :if (. (get trees (get c 0)) inherit-same) c)))
            (val asked (tuple (gfor c candidates :if (not-in c whole) c)))
            (<- flags tuple (SameFiles (tuple (gfor #(i rel) asked
                                                    #((posixpath.join (. (get trees i) path) rel) (posixpath.join (. (get trees i) inherit) rel))))))
            (:= same (| same whole (frozenset (gfor #(c f) (zip asked flags) :if f c))))
            (val reading (tuple (gfor place places :if (not-in place same) place)))
            (<- answers tuple (read-imports trees reading code-store hy-version))
            (val read-of (dict (zip reading answers)))
            (var imports #())
            (for [#(m place) (zip found places)]
              (val i (get place 0))
              (val rel (get place 1))
              (:= visited (+ visited #(#(i rel m))))
              (var listed #())
              (if (in place same)
                  (do (:= listed (. (get (get tables i) rel) imports))
                      (:= carried (+ carried 1))
                      (:= modules (+ modules 1))
                      (:= rows (+ rows #(#(i (plan.ClosureRow :rel rel :name m :imports listed))))))
                  (do (val read-names (get (get read-of place) 0))
                      (val again (get (get read-of place) 1))
                      (val unsaved (get (get read-of place) 2))
                      (when (is-not read-names None)
                        (:= listed read-names)
                        (:= modules (+ modules 1))
                        (:= rows (+ rows #(#(i (plan.ClosureRow :rel rel :name m :imports listed))))))
                      (when again
                        (:= reread (+ reread 1)))
                      (when (and (is-not unsaved None) (not-in unsaved unstored))
                        (:= unstored (+ unstored #(unsaved))))))
              (:= imports (+ imports #(listed))))
            (<- (MarkProgress))
            (<- named frozenset (plan.imported-modules index found imports))
            (:= frontier named))
          (for [problem unstored]
            (<- (Note (.format "import の名を保存先へ書けない(次の準備が読み直す): {}" problem))))
          (<- (Note (.format "closure_modules={} closure_reread={} closure_carried={}" modules reread carried)))
          (<- scopes tuple (plan.closure-scopes index seen (len trees)))
          (var changed None)
          (when (is-not tables None)
            (<- moved frozenset (plan.changed-modules visited same tables))
            (:= changed moved))
          (plan.ClosureWalk :scopes scopes
                            :rows (tuple (gfor k (range (len trees)) (tuple (gfor #(i row) rows :if (= i k) row))))
                            :changed changed))))


(defk prepare-trees-fetch-only [trees revision jobs entries code-store hy-version prefix started scanned-at closed
                                scopes plans walk order paths inherits]
  {:pre [(: trees tuple) (: revision str) (: jobs int) (: entries tuple) (: code-store (| str None)) (: hy-version str)
         (: prefix (| str None)) (: started float) (: scanned-at float) (: closed float)
         (: scopes tuple) (: plans tuple) (: walk plan.ClosureWalk) (: order tuple) (: paths tuple) (: inherits tuple)]
   :post [(: % tuple)]
   :tags {:context "worker" :role "main"}}
  "取るだけの形(--fetch-only)で全部の木を仕上げる: BakeSources を呼ばずに FetchSources だけで保存先と分け合う保存先から .pyc を置き、
   取れない file か分け合う保存先の障害が在れば 1 行の理由を問題に載せて完成の印を置かずに返す。"
  (<- bake-started float (GetMonotonic))
  (<- fetched-answer plan.FetchAnswer (FetchSources order jobs paths code-store inherits (or walk.changed (frozenset))))
  (<- (MarkProgress))
  (<- baked float (GetMonotonic))
  (<- (Note (.format "compile_s の内訳: plan_s={:.2f} tool_s={:.2f}" (- bake-started closed) (- baked bake-started))))
  (for [reason fetched-answer.unstored]
    (<- (Note (.format "保存先を使えない(hardlink で置けない .pyc は書いた): {}" reason))))
  (<- fetch-reason (| str None) (plan.fetch-failure-line fetched-answer))
  (var outcomes #())
  (for [#(tree scope tree-plan rows) (zip trees scopes plans walk.rows)]
    (<- stored int (plan.tree-count fetched-answer.stored tree.path))
    (<- fetched int (plan.tree-count fetched-answer.fetched tree.path))
    (<- reused int (plan.tree-count fetched-answer.reused tree.path))
    (<- missing int (plan.tree-count fetched-answer.missing tree.path))
    (var problem fetch-reason)
    (when (is problem None)
      (<- after tuple (scan-tree tree prefix))
      (<- after-sources list (plan.scoped-sources (get after 0) scope))
      (val after-pycs (frozenset (get after 1)))
      (<- checked (| str None) (tree-problem after-sources after-pycs (frozenset) tree.roots))
      (:= problem checked)
      (if (is problem None)
          (do (<- marker dict (marker-content revision True after-sources after-pycs [] tree.roots))
              (<- records str (plan.records-dir prefix tree.path))
              (when (is-not prefix None)
                (<- (file-done (MakeDirectory records))))
              (when entries
                (<- text str (plan.closure-table-text rows hy-version))
                (<- unwritten (| str None) (WriteClosureTable (posixpath.join records plan.CLOSURE-TABLE) text))
                (when (is-not unwritten None)
                  (<- (Note (.format "閉包の表を書けない(次の準備は全部を読む): {}: {}" tree.named unwritten)))))
              (if (is prefix None)
                  (<- (WriteMarker tree.path marker))
                  (do (<- refused (| str None) (WriteReadyMark (posixpath.join records MARKER)
                                                               (json.dumps marker :ensure-ascii False :indent 1)))
                      (when (is-not refused None)
                        (raise (OSError (.format "木の完成の印を書けない: {}: {}" tree.named refused)))))))
          (<- (Note (.format "検めが通らないので完成の印を置きません: {}: {}" tree.named problem)))))
    (val outcome (plan.TreeOutcome :named tree.named :stored stored :fetched fetched
                                   :rebuilt 0 :reused reused :failed missing :problem problem))
    (<- line str (plan.tree-line outcome))
    (<- (Note line))
    (:= outcomes (+ outcomes #(outcome))))
  (val summary (plan.BakeSummary :trees outcomes :scan-s (- scanned-at started) :closure-s (- closed scanned-at)
                                 :compile-s (- baked closed)))
  (<- total str (plan.total-line summary))
  (<- (Note total))
  outcomes)


(defk prepare-trees [trees revision jobs entries code-store hy-version * [prefix None] [inherit-prefix None] [fetch-only False]]
  {:pre [(: trees tuple) (: revision str) (: jobs int) (: entries tuple) (: code-store (| str None)) (: hy-version str)
         (: prefix (| str None)) (: inherit-prefix (| str None)) (: fetch-only bool)]
   :post [(: % tuple)]
   :tags {:context "worker" :role "main"}}
  "全部の木を 1 回で準備し、木ごとの結果(TreeOutcome の列・trees の順)を返す(頭の註の手順 1〜4)。検めが通った木には完成の印を置き、
   通らない木は印を置かずに理由を結果に載せる。経過の秒は全体の報告の行にだけ載せる。code-store = 保存先の dir(None = 使わない)・
   hy-version = この root の Hy の版(import の名の entry の鍵)。prefix = root の .pyc の置き場・inherit-prefix = 写し元の木の root の
   置き場(頭の註の「置き場」— None = 木の中)。fetch-only = 真なら焼かずに FetchSources で保存先と分け合う保存先から書くだけ
   (BakeSources を呼ばず、取れない file が 1 つでも在るか分け合う保存先が読めなければ 1 行の理由を問題に載せて印を置かない)。"
  (<- started float (GetMonotonic))
  (var scans #())
  (for [tree trees]
    (<- scanned tuple (scan-tree tree prefix))
    (:= scans (+ scans #(scanned))))
  (<- scanned-at float (GetMonotonic))
  (<- (MarkProgress))
  (<- walk plan.ClosureWalk (closure-of-trees trees (tuple (gfor s scans (tuple (get s 0)))) entries code-store hy-version inherit-prefix))
  (val scopes walk.scopes)
  ;; 写し元の .pyc の引き継ぎ(R3c)は、閉包の歩みが写し元から変わった module を求められた時だけ焼きの道具へ渡す。
  (val inherits (if (is walk.changed None) #() (tuple (gfor t trees #(t.path t.inherit)))))
  (<- closed float (GetMonotonic))
  ;; 木ごとの用意する物の計画と、その大きさ(読めない source は大きさ 0 — 焼きが理由つきで断る)。全部の木の物を大きい順に 1 つの pool で用意する。
  (var plans #())
  (var items #())
  (for [#(tree scanned scope) (zip trees scans scopes)]
    (<- sources list (plan.scoped-sources (get scanned 0) scope))
    (<- tree-plan list (compile-plan sources (frozenset (get scanned 1)) tree.roots))
    (:= plans (+ plans #(tree-plan)))
    (for [#(rel name) tree-plan]
      (<- stat (| PathStat FileFailed) (StatPath (posixpath.join tree.path rel)))
      (:= items (+ items #((plan.BakeItem :tree tree.path :rel rel :name name :size (match stat (PathStat :size size) size _ 0)))))))
  (<- order tuple (plan.bake-order items))
  (<- paths tuple (plan.trees-import-path trees))
  (<- (MarkProgress))
  (if fetch-only
      (do (<- fetched-outcomes tuple
              (prepare-trees-fetch-only trees revision jobs entries code-store hy-version prefix started scanned-at closed
                                        scopes plans walk order paths inherits))
          fetched-outcomes)
      (do (<- bake-started float (GetMonotonic))
          (<- answer plan.BakeAnswer (BakeSources order jobs paths code-store inherits (or walk.changed (frozenset))
                                                  (if inherits (tuple (gfor t trees :if t.inherit-same t.path)) #())))
          (<- (MarkProgress))
          (val failures answer.failed)
          (<- baked float (GetMonotonic))
          (<- (Note (.format "compile_s の内訳: plan_s={:.2f} tool_s={:.2f}" (- bake-started closed) (- baked bake-started))))
          (for [#(path rel reason) (cut failures 0 20)]
            (<- (Note f"  焼けない: {path}/{rel}: {reason}")))
          (for [reason answer.unstored]
            (<- (Note (.format "保存先を使えない(書けない code は次の準備が焼き直す・hardlink で置けない .pyc は書いた): {}" reason))))
          ;; 検め: 用意した結果を木から読み直す(焼きの答えを信じず、置かれた物を数える)。
          (var outcomes #())
          (for [#(tree scope tree-plan rows) (zip trees scopes plans walk.rows)]
            (<- failed list (plan.tree-failures failures tree.path))
            (<- after tuple (scan-tree tree prefix))
            (<- after-sources list (plan.scoped-sources (get after 0) scope))
            (val after-pycs (frozenset (get after 1)))
            (<- problem (| str None) (tree-problem after-sources after-pycs (frozenset (gfor f failed (get f 0))) tree.roots))
            (if (is problem None)
                (do (<- marker dict (marker-content revision True after-sources after-pycs failed tree.roots))
                    ;; 閉包の表は完成の印の前に置く(次の準備の写し元になるのは完成した root の木だけ — R3c)。
                    (<- records str (plan.records-dir prefix tree.path))
                    ;; 置き場の記録の dir は .pyc の無い木では無い — 記録を書く前に作る。
                    (when (is-not prefix None)
                      (<- (file-done (MakeDirectory records))))
                    (when entries
                      (<- text str (plan.closure-table-text rows hy-version))
                      (<- unwritten (| str None) (WriteClosureTable (posixpath.join records plan.CLOSURE-TABLE) text))
                      (when (is-not unwritten None)
                        (<- (Note (.format "閉包の表を書けない(次の準備は全部を読む): {}: {}" tree.named unwritten)))))
                    (if (is prefix None)
                        (<- (WriteMarker tree.path marker))
                        (do (<- refused (| str None) (WriteReadyMark (posixpath.join records MARKER)
                                                                     (json.dumps marker :ensure-ascii False :indent 1)))
                            (when (is-not refused None)
                              (raise (OSError (.format "木の完成の印を書けない: {}: {}" tree.named refused)))))))
                (<- (Note (.format "検めが通らないので完成の印を置きません: {}: {}" tree.named problem))))
            (<- stored int (plan.tree-count answer.stored tree.path))
            (<- fetched int (plan.tree-count answer.fetched tree.path))
            (<- reused int (plan.tree-count answer.reused tree.path))
            (val outcome (plan.TreeOutcome :named tree.named :stored stored :fetched fetched
                                           :rebuilt (- (len tree-plan) (len failed) reused stored fetched)
                                           :reused reused :failed (len failed) :problem problem))
            (<- line str (plan.tree-line outcome))
            (<- (Note line))
            (:= outcomes (+ outcomes #(outcome))))
          (val summary (plan.BakeSummary :trees outcomes :scan-s (- scanned-at started) :closure-s (- closed scanned-at)
                                         :compile-s (- baked closed)))
          (<- total str (plan.total-line summary))
          (<- (Note total))
          outcomes)))


;; --- 焼きの効果の訳し --------------------------------------------------------------------
;; 焼きの道具 _foundation/bytecode_pool.hy はこの file と同じく準備する root の venv の python で起こす(root の doeff の package からは
;; 名を import せず、root の guard は SourceFileLoader の口の持ち主として引く・保存先の入口は worker の版の code_store —
;; ADR-DOE-BUILD-002 R7)。用意する物を標準入力で渡し、
;; 結果の行を標準出力から読む。

(defhandler pool-tool-baker [progress [pycache None] [inherit-pycache None]]
  ;; 焼きの効果を、焼きの道具の子 process(この process と同じ interpreter)に訳す(main が被せる・子 process の効果は外側の
  ;; subprocess-handler が答える)。道具が 0 でない終わりで止まれば、焼きの失敗でなく道具の失敗として落ちる。
  ;; 引数に残す理由: 印の file の path は起動ごとの値(--progress・None = 印の無い起動)。焼きの道具は 1 つ用意するたびに印を進める —
  ;; 焼きの前後だけの印では、進んでいる焼き直しの全体が停滞の閾を越えて止められる。.pyc の置き場(--pycache-prefix・
  ;; --inherit-pycache-prefix — None = 木の中)も起動ごとの値。
  (BakeSources [items jobs paths code-store inherits changed same-commit]
    ;; interpreter は venv の prefix から求める(hy の起動は sys.executable を hy の入口に差し替えるので、sys.executable では起こせない)。
    (<- facts InterpreterFacts (ReadInterpreter))
    (<- argv tuple (plan.bake-argv (posixpath.join facts.prefix "bin" "python") POOL-TOOL jobs paths CODE-STORE code-store progress
                                   inherits :pycache pycache :inherit-pycache inherit-pycache :same-commit same-commit))
    (<- text str (plan.bake-input items changed))
    (<- outcome ProcessOutcome (RunProcess :argv argv :stdin text))
    (when (!= outcome.exit-code 0)
      (raise (RuntimeError (.format "焼きの道具が終わり {} で止まった: {}" outcome.exit-code
                                    (cut (+ outcome.stderr outcome.start-error) -2000 None)))))
    ;; 道具の stderr の行(保存先の壊れた entry の名指しなど — code_store が pool の子で出す)は、この道具の報告の行と並べて出す。
    (for [line (.splitlines outcome.stderr)]
      (when (.strip line)
        (<- (Note line))))
    (<- answer plan.BakeAnswer (plan.bake-answer outcome.stdout))
    (resume answer)))


;; --- 取るだけの形(--fetch-only)の効果の訳し --------------------------------------------------------
;; 焼きの効果 BakeSources を呼ばず、焼きの道具 bytecode_pool.hy も起こさずに、この process の中で機体の保存先と分け合う保存先
;; (DOEFF_HY_CODE_SHARE — ADR-DOE-BUILD-002 R8)から .pyc を置くだけ。source の compile は一切呼ばない。

(val FETCH-PYC-HEAD-BYTES 16)
(val FETCH-CHECKED-HASH-FLAGS 0b11)
(val FETCH-GUARD-HOOKS #("get_code" "source_to_code"))
(val FETCH-THREADS 8)


(deff fetch-guard-module []  ; cannot be a defk: 取るだけの形の照らしが呼ぶ素の関数(VM の外)
  {:pre [] :post [(: % ModuleType)]}
  "root の guard の module(SourceFileLoader の口の持ち主 — bytecode_is_current を出す module)を引くため(ADR-DOE-BUILD-002 R7)。"
  (for [hook FETCH-GUARD-HOOKS]
    (setv owner (.get sys.modules (getattr (getattr importlib.machinery.SourceFileLoader hook) "__module__" None)))
    (when (and (is-not owner None) (callable (getattr owner "bytecode_is_current" None)))
      (return owner)))
  (raise (RuntimeError "SourceFileLoader の口を包んだ guard の module が bytecode_is_current を出さない(doeff-hy の .pth が効いていない root)")))


(deff fetch-pyc-path [source prefix]  ; cannot be a defk: 取るだけの形が .pyc の置き場を求める素の関数
  {:pre [(: source str) (: prefix (| str None))] :post [(: % str)]}
  "source の .pyc の path(prefix = --pycache-prefix・None = 同じ dir の __pycache__)を求めるため。"
  (setv #(head tail) (posixpath.split source)
        name (+ (get (posixpath.splitext tail) 0) "." sys.implementation.cache-tag ".pyc"))
  (if (is prefix None)
      (posixpath.join head "__pycache__" name)
      (posixpath.join prefix (.lstrip head "/") name)))


(deff fetch-pyc-head [data]  ; cannot be a defk: 取るだけの形が PEP 552 の頭を組む素の関数
  {:pre [(: data bytes)] :post [(: % bytes)]}
  "source の中身 data の checked-hash 方式の .pyc の頭(16 byte)を組むため。"
  (+ importlib.util.MAGIC-NUMBER
     (.to-bytes FETCH-CHECKED-HASH-FLAGS 4 "little")
     (importlib.util.source-hash data)))


(deff fetch-write-pyc [source pyc prefix]  ; cannot be a defk: 取るだけの形が .pyc を置き換える素の関数
  {:pre [(: source str) (: pyc bytes) (: prefix (| str None))] :post [(: % None)]}
  "source の .pyc を一時 file から置き換えて書くため(hardlink の先を書き換えない)。"
  (setv cache (fetch-pyc-path source prefix))
  (os.makedirs (posixpath.dirname cache) :exist-ok True)
  (setv tmp (.format "{}.{}.{}.tmp" cache (os.getpid) (threading.get-ident)))
  (with [f (open tmp "wb")] (.write f pyc))
  (os.replace tmp cache)
  None)


(deff fetch-place-pyc [code-store source pyc prefix]  ; cannot be a defk: 取るだけの形が .pyc を置く素の関数
  {:pre [(: code-store (| str None)) (: source str) (: pyc bytes) (: prefix (| str None))] :post [(: % str)]}
  "保存先の同じ中身の file への hardlink(code_store の link-pyc)で .pyc を置き、置けなければ書くため。"
  (setv cache (fetch-pyc-path source prefix)
        problem (if (is code-store None) None (store.link-pyc code-store pyc cache)))
  (when (or (is code-store None) (is-not problem None))
    (fetch-write-pyc source pyc prefix))
  (or problem ""))


(deff fetch-current-pyc [guard tree rel prefix]  ; cannot be a defk: 取るだけの形が在る .pyc を照らす素の関数
  {:pre [(: guard ModuleType) (: tree str) (: rel str) (: prefix (| str None))] :post [(: % bool)]}
  "木に既に在る .pyc が今の source と今の環境の macro に合うか。"
  (setv source (posixpath.join tree rel))
  (try
    (setv existing (.read-bytes (Path (fetch-pyc-path source prefix)))
          data (.read-bytes (Path source)))
    (.bytecode-is-current guard source existing data)
    (except [OSError] False)))


(deff fetch-carry-pyc [tree origin-tree rel prefix inherit-prefix]  ; cannot be a defk: 取るだけの形が写し元の .pyc を引く素の関数
  {:pre [(: tree str) (: origin-tree str) (: rel str) (: prefix (| str None)) (: inherit-prefix (| str None))] :post [(: % bool)]}
  "写し元と同じ inode の source について、写し元の .pyc を hardlink で置くため。"
  (setv here (posixpath.join tree rel)
        there (posixpath.join origin-tree rel)
        origin (fetch-pyc-path there inherit-prefix)
        target (fetch-pyc-path here prefix)
        temporary (.format "{}.{}.{}.carry" target (os.getpid) (threading.get-ident)))
  (when (not (same-file #(here there)))
    (return False))
  (try
    (setv seen (os.stat origin))
    (except [OSError]
      (return False)))
  (when (and (os.path.lexists target) (os.path.samestat (os.lstat target) seen))
    (return True))
  (try
    (os.makedirs (posixpath.dirname target) :exist-ok True)
    (os.link origin temporary)
    (os.replace temporary target)
    True
    (except [OSError]
      (when (os.path.lexists temporary)
        (os.unlink temporary))
      False)))


(deff fetch-carried-current [guard tree rel changed prefix]  ; cannot be a defk: 取るだけの形が引き継ぎ .pyc を判じる素の関数
  {:pre [(: guard ModuleType) (: tree str) (: rel str) (: changed frozenset) (: prefix (| str None))] :post [(: % bool)]}
  "写し元から置いた .pyc を照らさずに残せるか。"
  (setv source (posixpath.join tree rel)
        modules-of (getattr guard "bytecode_dependency_modules" None))
  (try
    (setv pyc (.read-bytes (Path (fetch-pyc-path source prefix)))
          data (.read-bytes (Path source)))
    (except [OSError]
      (return False)))
  (when (or (not (callable modules-of)) (!= (cut pyc 0 FETCH-PYC-HEAD-BYTES) (fetch-pyc-head data)))
    (return False))
  (setv modules (modules-of source pyc))
  (and (is-not modules None) (not (& modules changed))))


(deff fetch-keep-mark [code-store tree rel name prefix]  ; cannot be a defk: 取るだけの形が保存先の印を進める素の関数
  {:pre [(: code-store (| str None)) (: tree str) (: rel str) (: name str) (: prefix (| str None))] :post [(: % (| str None))]}
  "引き継いで残した .pyc の保存先の印を進めるため。"
  (when (is code-store None)
    (return None))
  (setv source (posixpath.join tree rel)
        cache (fetch-pyc-path source prefix))
  (try
    (setv at (. (os.stat cache) st-mtime-ns))
    (when (< (- (time.time-ns) at) (* store.TOUCH-AFTER-SECONDS 1000000000))
      (return None))
    (setv pyc (.read-bytes (Path cache))
          data (.read-bytes (Path source)))
    (os.utime cache)
    (except [error OSError]
      (return (.format "引き継いだ .pyc の保存先の印を進められない: {}" error))))
  (setv body (cut pyc FETCH-PYC-HEAD-BYTES None)
        key (store.code-key source data name hy.__version__ (or sys.implementation.cache-tag "") sys.flags.optimize))
  (store.keep-code code-store key (marshal.loads body) body))


(deff fetch-touch-progress [progress]  ; cannot be a defk: 取るだけの形が進みの印を進める素の関数
  {:pre [(: progress (| str None))] :post [(: % None)]}
  (when (is-not progress None)
    (try
      (os.utime progress)
      (except [OSError]
        None)))
  None)


(deff fetch-open-scope [guard]  ; cannot be a defk: 取るだけの形が thread ごとの ImportScope を開く素の関数
  {:pre [(: guard ModuleType)] :post [(: % (| tuple None))]}
  "root の guard が IMPORT_SCOPE と ImportScope を出せば、この thread 用の memo を開いて #(holder scope token) を返す。"
  (setv holder (getattr guard "IMPORT_SCOPE" None)
        scope-of (getattr guard "ImportScope" None))
  (if (and (is-not holder None) (callable scope-of))
      (do (setv scope (scope-of)
                token (.set holder scope))
          #(holder scope token))
      None))


(deff fetch-close-scope [opened]  ; cannot be a defk: 取るだけの形が ImportScope を閉じる素の関数
  {:pre [(: opened (| tuple None))] :post [(: % None)]}
  (when (is-not opened None)
    (setv #(holder scope token) opened)
    (when (hasattr scope "close")
      (.close scope))
    (.reset holder token))
  None)


(deff fetch-one-shared [share code-store guard prefix progress lock share-down entry]  ; cannot be a defk: thread の pool で回す 1 本の取り寄せ
  {:pre [(: share store.Share) (: code-store str) (: guard ModuleType) (: prefix (| str None))
         (: progress (| str None)) (: lock _thread.LockType) (: share-down dict) (: entry tuple)]
   :post [(: % tuple)]}
  "分け合う保存先から 1 本の code を取り寄せて .pyc を置く。答え = #(種別 tree rel 理由か None 問題の列)。"
  (setv #(tree rel source data key head) entry)
  (with [lock]
    (when (is-not (get share-down "reason") None)
      (return #("down" tree rel None #()))))
  (setv opened (fetch-open-scope guard))
  (try
    (setv current (fn [d] (.bytecode-is-current guard source (store.data-pyc head d) data)))
    ;; 同じ中身(空の __init__.py 等)の前の 1 本が取り寄せたか、照らしの途中で保存先へ入った entry は、分け合う保存先へ問わずに使う
    ;; (fetch_shared_code は機体の保存先に既に在る名を飛ばす)。
    (setv local (store.current-data code-store key current
                                    :check-code (not (.endswith source store.HY-SOURCE-SUFFIXES))))
    (when (is-not local None)
      (fetch-touch-progress progress)
      (setv placed (fetch-place-pyc code-store source (store.data-pyc head local) prefix))
      (return #("stored" tree rel (or placed None) #())))
    (try
      (setv fetched (store.fetch-shared-code share code-store key current))
      (except [error store.ShareUnusable]
        (setv reason (str error))
        (with [lock]
          (when (is (get share-down "reason") None)
            (setv (get share-down "reason") reason)))
        (return #("unusable" tree rel reason #()))))
    (fetch-touch-progress progress)
    (if (is-not fetched.data None)
        (do (setv placed (fetch-place-pyc code-store source (store.data-pyc head fetched.data) prefix))
            #("fetched" tree rel (or placed None) fetched.problems))
        #("missing" tree rel None fetched.problems))
    (finally
      (fetch-close-scope opened))))


(deff fetch-only-items [items jobs paths code-store inherits changed progress prefix inherit-prefix]  ; cannot be a defk: 取るだけの形の本体(VM の外)
  {:pre [(: items tuple) (: jobs int) (: paths tuple) (: code-store (| str None)) (: inherits tuple)
         (: changed frozenset) (: progress (| str None)) (: prefix (| str None)) (: inherit-prefix (| str None))]
   :post [(: % plan.FetchAnswer)]}
  "items の全部を焼かずに機体の保存先と分け合う保存先から取り寄せて .pyc を置く(compile は呼ばない・bytecode_pool も起こさない)。"
  (setv guard (fetch-guard-module)
        old-path (list sys.path)
        old-dont-write sys.dont-write-bytecode
        inherit-map (dict (gfor #(t s) inherits #(t s)))
        stored []
        fetched []
        reused []
        missing []
        unstored []
        need-share []
        share-problem None
        opened None)
  (try
    (setv sys.dont-write-bytecode True)
    (setv (cut sys.path 0 0) (list paths))
    (setv opened (fetch-open-scope guard))
    (for [#(tree rel name) items]
      (setv origin (.get inherit-map tree)
            carried (and (is-not origin None) (fetch-carry-pyc tree origin rel prefix inherit-prefix)))
      (when (and carried (fetch-carried-current guard tree rel changed prefix))
        (setv mark-problem (fetch-keep-mark code-store tree rel name prefix))
        (when (is-not mark-problem None)
          (.append unstored mark-problem))
        (.append reused #(tree rel))
        (continue))
      (when (fetch-current-pyc guard tree rel prefix)
        (.append reused #(tree rel))
        (continue))
      (setv source (posixpath.join tree rel))
      (try
        (with [f (open source "rb")] (setv data (.read f)))
        (except [OSError]
          (.append missing #(tree rel))
          (continue)))
      (when (is code-store None)
        (.append missing #(tree rel))
        (continue))
      (setv key (store.code-key source data name hy.__version__ (or sys.implementation.cache-tag "") sys.flags.optimize)
            head (fetch-pyc-head data)
            current (fn [d] (.bytecode-is-current guard source (store.data-pyc head d) data))
            found (store.current-data code-store key current
                                      :check-code (not (.endswith source store.HY-SOURCE-SUFFIXES))))
      (if (is-not found None)
          (do (setv placed (fetch-place-pyc code-store source (store.data-pyc head found) prefix))
              (when placed
                (.append unstored placed))
              (.append stored #(tree rel))
              (fetch-touch-progress progress))
          (.append need-share #(tree rel source data key head))))
    (when need-share
      (setv share (store.share-from-env))
      (cond
        (is share None)
          (for [#(tree rel _ _ _ _) need-share]
            (.append missing #(tree rel)))
        (isinstance share str)
          (do (setv share-problem share)
              (for [#(tree rel _ _ _ _) need-share]
                (.append missing #(tree rel))))
        True
          (do (setv probe-problem (store.share-problem share))
              (if (is-not probe-problem None)
                  (do (setv share-problem probe-problem)
                      (for [#(tree rel _ _ _ _) need-share]
                        (.append missing #(tree rel))))
                  (do (setv lock (threading.Lock)
                            share-down {"reason" None}
                            worker (fn [e] (fetch-one-shared share code-store guard prefix progress lock share-down e))
                            results (if (or (<= jobs 1) (<= (len need-share) 1))
                                        (tuple (gfor e need-share (worker e)))
                                        (with [pool (ThreadPoolExecutor :max-workers (min FETCH-THREADS (len need-share)))]
                                          (tuple (.map pool worker need-share)))))
                      (for [#(kind tree rel detail problems) results]
                        (for [p problems]
                          (.append unstored p))
                        (cond
                          (= kind "stored")
                            (do (when detail
                                  (.append unstored detail))
                                (.append stored #(tree rel)))
                          (= kind "fetched")
                            (do (when detail
                                  (.append unstored detail))
                                (.append fetched #(tree rel)))
                          (= kind "unusable")
                            (do (when (is share-problem None)
                                  (setv share-problem detail))
                                (.append missing #(tree rel)))
                          True
                            (.append missing #(tree rel))))
                      (when (and (is share-problem None) (is-not (get share-down "reason") None))
                        (setv share-problem (get share-down "reason"))))))))
    (finally
      (fetch-close-scope opened)
      (setv (cut sys.path) old-path)
      (setv sys.dont-write-bytecode old-dont-write)))
  (plan.FetchAnswer :stored (tuple stored)
                    :fetched (tuple fetched)
                    :reused (tuple reused)
                    :missing (tuple missing)
                    :share-problem share-problem
                    :unstored (tuple (sorted (set unstored)))))


(defhandler store-fetcher [progress [pycache None] [inherit-pycache None]]
  ;; 取るだけの形(--fetch-only)の効果を、この process の中の保存先・分け合う保存先の取り寄せで答える(BakeSources も bytecode_pool も呼ばない)。
  (FetchSources [items jobs paths code-store inherits changed]
    (resume (fetch-only-items items jobs paths code-store inherits changed progress pycache inherit-pycache))))


;; --- 保存先の entry の効果の訳し ------------------------------------------------------------------
;; 保存先の entry の読み書きは保存先の入口 code_store の関数そのもの(使った印・一時の file からの置き換え・壊れた entry の名指しの定義点)。

(defhandler store-entries
  ;; 保存先の entry の効果を、worker の版の code_store の関数で答える(main が被せる)。
  (WriteStoreEntry [path data]
    (resume (store.write-entry path data)))
  (DiscardStoreEntry [path problem]
    (resume (store.discard-entry path problem))))


;; --- 閉包の歩みの読みと進みの印の効果の訳し--------------------------------------------
;; 一回りの読みを thread の pool で並べる。数は disk の待ちを重ねられる数で、CPU の数に依らない(読みは CPU を使わない)。2026-10-26 の
;; 本番の機体の保存先で、page cache に無い entry 400 本の読みは 1 つずつ 2.52 秒・32 本並べて 0.22 秒だった。

(val READ-THREADS 32)


(deff read-source [path]  ; cannot be a defk: thread の pool で回す読み(VM の外)
  {:pre [(: path str)] :post [(: % (| str None))]}
  "source 1 つを、前の読み(file の効果 ReadText の答え手 — UTF-8・読めない byte は置き換え)と同じ文字列に読むため(中身の鍵が前の
   準備の entry と揃う)。読めない file は None — 歩みは何も import しない物として扱う。"
  (try
    (.read-text (Path path) :encoding "utf-8" :errors "replace")
    (except [OSError]
      None)))


(deff read-entry-or-none [path]  ; cannot be a defk: thread の pool で回す読み(VM の外)
  {:pre [(: path (| str None))] :post [(: % (| bytes None))]}
  "保存先の entry 1 つを code_store の read-entry で読むため(path が None なら読まずに None)。"
  (if (is path None) None (store.read-entry path)))


(defk read-all [reader paths]
  {:pre [(: reader "path 1 つ → 答え の callable") (: paths tuple)] :post [(: % tuple)] :tags {:context "worker" :role "foundation"}}
  "一回りの読みを disk の待ちを重ねて済ませるため: paths を thread の pool で並べて読み、paths の順の答えの列にする。"
  (if (not paths)
      #()
      (with [pool (ThreadPoolExecutor :max-workers (min READ-THREADS (len paths)))]
        (tuple (.map pool reader paths)))))


;; 構文の読みを並べる thread の数。読みは CPU を使うので disk の待ちの READ-THREADS より少なく、GIL の無い root の python(3.14t)で効く。
;; 2026-11-15 に 16 core の機体で Hy の source 1,200 本を読んだ測り: 1 つずつ 1 本 34 ms・8 本並べて 13.5 ms・16 本並べて 16.4 ms
;; (並べすぎると遅くなる)。冷えた機体の閉包の歩みは、保存先に entry が無く約 3,500 本を読み直して 150 秒かかっていた。
(val PARSE-THREADS 8)


(deff parsed-imports [source]  ; cannot be a defk: thread の pool で回す構文の読み(VM の外)
  {:pre [(: source tuple)] :post [(: % tuple)]}
  "#(相対 path 中身) の source 1 つの import の名を bake_plan の imported-names で読むため。"
  (plan.imported-names (get source 0) (get source 1)))


(defk parse-all [sources]
  {:pre [(: sources tuple)] :post [(: % tuple)] :tags {:context "worker" :role "foundation"}}
  "一回りの構文の読みを CPU の上で並べて済ませるため: sources を PARSE-THREADS の thread の pool で読み、sources の順の答えの列にする。"
  (if (not sources)
      #()
      (with [pool (ThreadPoolExecutor :max-workers (min PARSE-THREADS (len sources)))]
        (tuple (.map pool parsed-imports sources)))))


(deff same-file [pair]  ; cannot be a defk: thread の pool で回す読み(VM の外)
  {:pre [(: pair tuple)] :post [(: % bool)]}
  "#(新しい木の path 写し元の木の path) の 2 つが同じ file(同じ device の同じ inode)か(どちらかを読めなければ偽)。"
  (try
    (os.path.samestat (os.stat (get pair 0)) (os.stat (get pair 1)))
    (except [OSError]
      False)))


(deff read-table [path]  ; cannot be a defk: 閉包の表の読み(VM の外 — 答え手が呼ぶ)
  {:pre [(: path str)] :post [(: % (| str None))]}
  "閉包の表の file を読むため(無い・読めない file は None — その木は写し元の表を持たない物として扱う)。"
  (try
    (.read-text (Path path) :encoding "utf-8")
    (except [OSError]
      None)))


(deff write-table [path text]  ; cannot be a defk: 閉包の表と記録の dir の完成の印の書き(VM の外 — 答え手が呼ぶ)
  {:pre [(: path str) (: text str)] :post [(: % (| str None))]}
  "焼きの記録の file を、一時の file に書いてから置き換えるため(書きかけを読ませない — 無い dir は答え手が先に作る)。答え = 書けなかった
   理由か None。"
  (setv temporary (.format "{}.{}.tmp" path (os.getpid)))
  (try
    (.write-text (Path temporary) text :encoding "utf-8")
    (os.replace temporary path)
    None
    (except [error OSError]
      (when (os.path.lexists temporary)
        (os.unlink temporary))
      (str error))))


(defhandler closure-reads
  ;; 閉包の歩みの読みの効果を、thread の pool で並べた読みに訳す(main が被せる)。閉包の表の読み書きもここで答える。
  (ReadSources [paths]
    (<- texts tuple (read-all read-source paths))
    (resume texts))
  (ReadStoreEntries [paths]
    (<- datas tuple (read-all read-entry-or-none paths))
    (resume datas))
  (SameFiles [pairs]
    (<- flags tuple (read-all same-file pairs))
    (resume flags))
  (ParseImports [sources]
    (<- parsed tuple (parse-all sources))
    (resume parsed))
  (ReadClosureTable [path]
    (resume (read-table path)))
  (WriteClosureTable [path text]
    (resume (write-table path text)))
  (WriteReadyMark [path text]
    (resume (write-table path text))))



(defhandler progress-marks [path]
  ;; 引数に残す理由: 印の file の path は起動ごとの値(呼び手の準備が --progress で渡す・None = 印の無い起動 — 何もしない)。
  ;; 印の時刻を今にするだけで中身は変えない(中身は呼び手の処理の名)。印の file が消えていても準備は止めない(印は見張りの材料)。
  (MarkProgress []
    (when (is-not path None)
      (try
        (os.utime path)
        (except [OSError]
          None)))
    (resume None)))


;; --- 入口 --------------------------------------------------------------------------------

(defn #^ None main []  ; cannot be a defk: console の入口(素の関数として呼ばれる)
  ;; file の読み(cgroup の上限・変わった path の一覧・木の path の解き)は本物の file の答え手(os-file-handler)の下で。
  (setv default-jobs (run (with-handlers [os-file-handler] (usable-cpus))))
  (setv parser (argparse.ArgumentParser))
  (.add-argument parser "--revision" :required True)
  (.add-argument parser "--jobs" :type int :default default-jobs
                 :help "焼きの並列数の上限(既定 = cgroup の CPU の上限・天井 BAKE-JOBS-CEILING — memory の空きが足りなければ減らす)")
  (.add-argument parser "--entries" :default "" :help "焼く範囲の入口の module(`,` で並べる・空 = 全部の木の根の下を全部)")
  (.add-argument parser "--tree" :action "append" :required True :help "焼く木(幾つでも — 木ごとの引数はこの順に並べる)")
  (.add-argument parser "--roots" :action "append" :help "木の中の import の根(`,` で並べる・前が先 — 木ごとに 1 つ)")
  (.add-argument parser "--progress" :default "" :help "進みの印の file(閉包の一回りと焼きの前後に時刻を進める・空 = 印を触らない)")
  (.add-argument parser "--pycache-prefix" :default ""
                 :help "root の .pyc の置き場(在れば .pyc と焼きの記録を木の外のここへ置く・空 = 木の中 — 頭の註の「置き場」)")
  (.add-argument parser "--inherit-pycache-prefix" :default ""
                 :help "写し元の木の root の .pyc の置き場(その dir が無ければ写し元の木の中を読む — 頭の註の「置き場」)")
  (.add-argument parser "--inherit" :action "append"
                 :help "写し元の木(依存のキーの同じ完成済みの root の、この木の写し元の木・空 = 無い — 木ごとに 1 つ・ADR-DOE-BUILD-002 R3c)")
  (.add-argument parser "--inherit-same-commit" :action "append"
                 :help "写し元の木と同じ commit の木か(`1` = 同じ・空 = 違うか決まらない — 木ごとに 1 つ・--inherit と並べる)")
  (.add-argument parser "--fetch-only" :action "store_true"
                 :help "焼かずに保存先と分け合う保存先から .pyc を置くだけ(取れない file か分け合う保存先の障害が在れば 1 行の訳を stderr に出して決まった 0 でない code で終わる)")
  (setv args (.parse-args parser))
  (setv shaped (run (plan.tree-arguments (tuple args.tree) (tuple (or args.roots [])))))
  (when (isinstance shaped str)
    (.error parser shaped))
  (setv inherits (run (plan.tree-inherits (len args.tree) (tuple (or args.inherit [])))))
  (when (isinstance inherits str)
    (.error parser inherits))
  (setv sames (run (plan.tree-same-commits (len args.tree) (tuple (or args.inherit-same-commit [])))))
  (when (isinstance sames str)
    (.error parser sames))
  ;; 焼く途中の import(Hy の require 等)が timestamp 方式の .pyc を書かないようにする。
  (setv sys.dont-write-bytecode True)
  ;; file の path で起動すると、道具の dir(worker 自身のコードの doeff_cluster/_worker/entry)が sys.path の先頭に入る。
  ;; 焼く木の module 名がそこで解けてしまわないよう外す。
  (setv here (. (.resolve (Path __file__)) parent))
  (setv (cut sys.path) (lfor p sys.path :if (not (and p (= (.resolve (Path p)) here))) p))
  (setv prefix (or args.pycache-prefix None)
        inherit-prefix (if (and args.inherit-pycache-prefix (os.path.isdir args.inherit-pycache-prefix)) args.inherit-pycache-prefix None))
  (setv trees (run (with-handlers [os-file-handler] (bake-trees shaped inherits :literal (is-not prefix None) :sames sames))))
  (setv entries (tuple (gfor e (.split args.entries ",") :if e e)))
  ;; 焼きの並列数: CPU から決めた数(か --jobs)を上限に、この process の居る cgroup の memory の空きで絞る(焼く子が層の上限で殺され、
  ;; pool が壊れて準備が落ちた — 2026-11-02 の node-d・頭の註の手順 3)。絞らなかった回も並列数を 1 行で名乗る(plan.jobs-line — 実行環境の
  ;; 準備が完成の印と準備の記録に載せる。前は絞った時だけ名乗り、準備はその行を記録に出さなかったので、2333 本を 1639 秒で焼いた回の
  ;; 並列数が読めなかった — 2026-11-07 の node-f)。
  (setv room (run (with-handlers [os-file-handler] (usable-memory)))
        jobs (run (plan.bake-jobs-of (max 1 args.jobs) room)))
  (print (run (plan.jobs-line jobs args.jobs room)) :file sys.stderr :flush True)
  ;; 木の効果は言い換え tree-files(worker/protocol/tree_files)が汎用の file の効果へ出し直し、本物の os-file-handler が答える(#2468)。
  ;; Note の行は slog-handler が stderr へ出す(worker が木ごとの問題と合計を読む)。
  ;; 保存先の dir は環境変数で決まる(code_store の store-dir — import の読みの口と同じ 1 つの解き方)。import の名の entry の鍵は、この root の
  ;; venv の Hy の版で読みが変わりうるので Hy の版を入れる。
  (setv code-store (store.store-dir))
  (setv outcomes (run (with-handlers [(sync-time-handler) slog-handler os-file-handler subprocess-handler tree-files
                                      (pool-tool-baker (or args.progress None) prefix inherit-prefix)
                                      (store-fetcher (or args.progress None) prefix inherit-prefix)
                                      store-entries closure-reads (progress-marks (or args.progress None))]
                                     (prepare-trees trees args.revision jobs entries code-store hy.__version__
                                                    :prefix prefix :inherit-prefix inherit-prefix :fetch-only args.fetch-only))))

  (setv failed (tuple (gfor t outcomes :if (is-not t.problem None) t)))
  (if args.fetch-only
      (when failed
        (print (. (get failed 0) problem) :file sys.stderr :flush True)
        (sys.exit plan.FETCH-ONLY-EXIT-CODE))
      (do (for [t failed]
            (print (.format "準備に失敗: {}: {}" t.named t.problem) :file sys.stderr :flush True))
          (when failed
            (sys.exit 1)))))


(when (= __name__ "__main__")
  (main))
