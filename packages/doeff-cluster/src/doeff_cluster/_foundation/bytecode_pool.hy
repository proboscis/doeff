;;; 焼く物の列を 1 つの process の pool で用意する console の道具(worker の版の file — bytecode の準備の道具 worker/entry/code_prepare.hy
;;; が、準備する root の venv の python で子 process として起こす)。1 file ずつ独立で CPU だけを使うので、並列数の process に 1 つずつ
;;; 渡す(chunksize 1 — 束で渡すと遅い file を含む束を 1 core が抱える)。渡す順は呼び手が決める(大きい source から)。
;;;
;;;   python -m hy <worker のコード>/doeff_cluster/_foundation/bytecode_pool.hy --jobs N --store-module <code_store.py>
;;;       [--store <保存先の dir>] [--progress <進みの印の file>] [--path <dir> …] [--inherit <木> <写し元の木> …] < 焼く物の行
;;;
;;; 標準入力 = 焼く物 1 つ 1 行の `<木の path>\t<相対 path>\t<module 名>`(この順に pool へ渡す)と、写し元から変わった module 1 つ
;;; 1 行の `changed\t<module 名>`(--inherit の在る時だけ)。
;;; 1 つの用意(bake-one): source の中身で保存先(doeff-hy の code_store — 版・作業木をまたいで中身で引く入口の 1 つ)を引き、鍵に並ぶ macro の
;;; 環境ごとの code のうち今の source と今の環境の macro に合う物が在れば(doeff-hy の bytecode-is-current — Hy の source は記録の macro の
;;; 提供元を今の import の路で引き直して照らす)その code から .pyc を置く(stored)。無い・合わない物は焼いて .pyc を置き、今の環境の code を
;;; 鍵に足す(rebuilt — 他の環境の code は上書きしない)。.pyc は、保存先に置いた中身の同じ file への hardlink で置く(code_store の link-pyc —
;;; root ごとに同じ中身を新しく書かない。置けなければ今どおり書く)。
;;; 分け合う保存先(code_store の share-from-env — 環境変数 DOEFF_HY_CODE_SHARE の指す file・ADR-DOE-BUILD-002 R8)が
;;; 名指されていれば、機体の保存先に合う code が無い物は、焼く前に分け合う保存先から鍵の entry を取り寄せ、同じ照らしに合えばその code から
;;; .pyc を置き(fetched — entry は機体の保存先へ手元の写しとして置く)、焼いた code はすぐ分け合う保存先へも置く。並びの多い機体が焼いて
;;; 置いた物を、同じ root を準備する並びの少ない機体が取り寄せて焼かない(前は機体ごとに同じ物を焼き直した — 2026-11-07 に 4 台が同じ root の
;;; 同じ 245 本をそれぞれ 166〜979 秒かけて焼いた)。用意は 2 回り: 1 回り目は焼かずに書けるだけ書き、2 回り目に残りを焼く(bake の註)。
;;; 分け合う保存先が届かない・鍵を断る・誤りを返す時は、名乗ってその回(子の process では残り)は機体の中で焼く — 準備は落とさない。
;;; 木に既に在る .pyc(同じ commit の木を hardlink で写した root)が今の source と macro に合う物は、pool へ渡さずに残す(reused)。
;;; 写し元の木(--inherit <木> <写し元の木> — 準備がこの木を hardlink で写した、依存のキーの同じ完成済みの root の木・ADR-DOE-BUILD-002
;;; R3c)が在れば、焼く前に、写し元の file と同じ file(同じ inode — 中身の変わらない source)の .pyc を写し元の木から hardlink で置く。
;;; 置いた .pyc は、頭(PEP 552 の checked hash)が今の source に合い、記録の依る module(root の guard の bytecode_dependency_modules)が
;;; 変わった module(標準入力の changed の行 — 準備の道具が閉包の歩みで求めた、写し元から変わった・増えた・消えた木の module)に無ければ、
;;; 照らさずに残す(reused・保存先の印は keep-mark が進める)。依る module が変わった物と記録を読めない物は、今までどおり照らし
;;; (bytecode_is_current)、合わなければ保存先の道で用意する。仕事の量は写し元からの差の大きさになる(全部を保存先で引いて照らすと、
;;; 変わらない約 3,250 本の照らしが CPU の飽和した機体で 36〜109 秒かかった — 2026-11-10)。
;;; 標準出力 = 1 つ 1 行で、焼けなかった物は `failed\t<木の path>\t<相対 path>\t<理由>`(理由の tab と改行は空白)、保存先の code から書いた
;;; 物は `stored\t<木の path>\t<相対 path>`、分け合う保存先の code から書いた物は `fetched\t<木の path>\t<相対 path>`、焼かずに残した物は
;;; `reused\t<木の path>\t<相対 path>`、保存先へ書けなかった理由と、分け合う保存先を使えなかった理由と、保存先の
;;; .pyc を木へ hardlink で置けなかった理由は `unstored\t<理由>`(理由ごとに 1 行 — 読み手は worker/core/bake_plan.hy の bake-answer)。焼いた
;;; 物は行を持たない(数は呼び手が引き算)。
;;; --store-module = worker の版の doeff-hy の code_store.py(root の版の doeff-hy は保存先の入口を持たない版でありうるので、worker の版の
;;; file を path で読む)・--store = 保存先の dir(無ければ保存先を使わずに全部を焼く — DOEFF_HY_CODE_STORE=off)。--path = 焼く process の
;;; import の路の先頭に足す dir(前が先 — 焼く source の macro が木の中の別の module を require するため・残すかの照らしも、記録の macro の
;;; 提供元をこの路で引き直す)。.pyc は source の隣の __pycache__ に置く(python_bytecode の pyc-path)。--pycache-prefix = root の .pyc の
;;; 置き場(在れば .pyc は木の中でなく、PYTHONPYCACHEPREFIX と同じ並べ方でここへ置く — 木の source の dir の絶対 path を置き場の下に写した
;;; dir の <名>.<cache の印>.pyc・ADR-DOE-BUILD-002 R3d)。--inherit-pycache-prefix = 写し元の木の root の置き場(在れば写し元の .pyc は
;;; そこから引く・無ければ写し元の木の中の __pycache__ から — 置き場を使う前の形の root)。
;;; --progress = 進みの印の file(呼び手の準備が停滞を見分ける印 — 1 つ用意し終えるたびに時刻を今にする・中身は変えない・無ければ触らない)。
;;; 印を焼きの前と後にしか進めないと、保存先に合う code の無い焼き直し(macro を変えた版の後の初めての準備 — 2026-10-27 の node-h-native で
;;; 2,400 本・並べる数 2)が 1 file ずつ進んでいても、焼きの全体が停滞の閾(600 秒)を越えて止められ、作り直しも同じ所で止められた。
;;;
;;; 版に依らず効く形: この道具は root の venv の python で走るが、root の版の doeff の package から名を import しない(doeff・
;;; doeff_core_effects・doeff-hy の macro も — 標準 library と hy だけ。defk・val を使わないのも、macro が root の版の doeff-hy の物になるため)。
;;; .pyc の path と PEP 552 の頭はここで組む。Hy の source の compile(展開が依った macro の記録を付ける)と、在る .pyc・保存先の code が
;;; 今の環境の macro に合うかの照らしだけは root の版の doeff-hy の古さの検め(guard)の物を使う(記録の形と照らし方は root の版の物 —
;;; import の時に照らすのも root の guard)。guard は module の名で引かず、root の guard が起動時(.pth)に SourceFileLoader に被せた口の
;;; 持ち主の module を sys.modules から引き、その bytecode_is_current と source_to_code_as_import を呼ぶ(guard-module)。口の持ち主の
;;; module の名は版で変わる(loader_hooks → 2026-10-29 の _loader_hooks)が、その module がこの 2 つの名を同じ引数の形で出す事は
;;; 2026-10-02 の #2463・#2598 から変わらず、doeff-hy の tests/test_guard_hook_owner_contract.py が守る。
;;; 前は guard と python_bytecode を module の名で import したので、worker の版と root の版の doeff が組になり、名の置き場を内側へ移した
;;; doeff(2026-10-29)の root で、それより古い worker の準備が import の誤りで必ず落ちた(2026-11-01・ADR-DOE-BUILD-002 R7)。
(setv MODULE-TAGS {:context "doeff-cluster" :role "foundation"})
(import argparse)
(import importlib.machinery)
(import importlib.util)
(import json)
(import marshal)
(import multiprocessing)
(import os)
(import posixpath)
(import sys)
(import time)
(import concurrent.futures [ProcessPoolExecutor as-completed])
(import concurrent.futures.process [BrokenProcessPool])
(import functools [partial])
(import pathlib [Path])
(import types [CodeType ModuleType])
(import hy)

;; PEP 552 の .pyc の頭の長さ(magic・flags・source の hash)— 頭の後ろが marshal した code(保存先の code の entry の中身)。
(setv PYC-HEAD-BYTES 16)
;; PEP 552 の hash 方式の .pyc の頭の flags: bit 0 = hash 方式・bit 1 = import の時に source の hash を検める(checked)。
(setv CHECKED-HASH-FLAGS 0b11)
;; worker の版の code_store を sys.modules に置く名(root の版の doeff_hy_bytecode_guard._code_store と重ならない名)。
(setv STORE-MODULE-NAME "doeff_cluster_worker_code_store")
;; root の guard が包む SourceFileLoader の口(持ち主の module を引く手がかり — 前が先)と、持ち主の module から呼ぶ名(頭の註)。
(setv GUARD-HOOKS #("get_code" "source_to_code"))
(setv GUARD-NAMES #("bytecode_is_current" "source_to_code_as_import"))
;; この process で分け合う保存先が使えなくなった理由(None = まだ使える)。process ごとの値 — fork の子は起こされた時の値を持ち、子で
;; 使えなくなっても他の子と親へは伝わらない(子ごとに 1 度だけ期限まで待つ)。
(setv SHARE-DOWN {"reason" None})
;; この回の .pyc の置き場(--pycache-prefix・--inherit-pycache-prefix — 頭の註。None = 木の中の __pycache__)。入口が pool を起こす前に
;; 1 度だけ置き、fork の子は起こされた時の値を持つ。
(setv PYCACHE-PREFIXES {"own" None "inherit" None})
;; 1 回り目(焼かずに機体の保存先と分け合う保存先から書くだけ)の process の数 = 焼く並列数 × FETCH-JOBS-PER-JOB(天井 FETCH-JOBS-CEILING)。
;; 1 回り目は CPU でなく分け合う保存先への往復(1 本ごとに一覧と取り寄せ)を待つので、焼く並列数のままだと冷えた機体が待ちを重ねられない —
;; 2026-11-15 に保存先から遠い region の新しい spot の機体(並べる数 8)は約 3,350 本の取り寄せに 271 秒かかり、1 本あたり 0.65 秒を process ごとに順に待った。
;; 焼かない子は焼く子の memory の山(bake_plan の BAKE-CHILD-BYTES)を持たないので、焼く並列数を決めた memory の空きの内に収まる。
(setv FETCH-JOBS-PER-JOB 4)
(setv FETCH-JOBS-CEILING 32)
;; 引き継ぎの表(木ごとに 1 つ — 木の記録の dir の隠し file・ADR-DOE-BUILD-002 R3c の改め 2026-12-04):置いた .pyc ごとに 1 行
;; `相対 path → [source の device inode 大きさ 時刻(ns) .pyc の device inode 大きさ 記録の依る module の list か null]`(.pyc の時刻は
;; keep-mark が進めるので載せない — .pyc は置き換えでしか変わらない R6 ので、同じ device の同じ inode は表を書いた時の中身)。次の準備は、写し元と同じ file の
;; source について、この行と stat だけで照らさずに残すかを決め、.pyc と source を読まない。前は 1 本ごとに .pyc と source を読んで頭と記録を
;; 照らしたので、読みの遅い置き場(回転の HDD の上の loop・約 50 回/秒)では約 4,630 本の照らしが 531 秒かかり、準備の止めの閾 600 秒に
;; 当たり続けた(zeus-native 2026-12-02〜04 に 37 回)。形の印(行の形か読み方を変えたら末尾の番号を上げる)と、
;; 表を読んでよい環境の印(Hy の版・cache の印・.pyc の magic — 違う表は読まない)を載せる。
(setv CARRY-TABLE ".doeff-carry-table.json")
(setv CARRY-TABLE-TAG "doeff-cluster/carry-table/1")
;; carry の歩みで進みの印を進める間隔(本数)— 読みの遅い置き場で引き継ぎが長くても、停滞の閾に当たらない。
(setv CARRY-PROGRESS-EVERY 64)


(defn #^ ModuleType guard-module []  ; cannot be a defk: root の版の doeff の macro を使わない道具の素の関数(頭の註)
  "root の guard の module — root の guard が起動時に SourceFileLoader に被せた口の持ち主を、module の名で import せずに引くため(頭の註)。
   口が包まれていない・持ち主が 2 つの名を出さない root は、焼いた .pyc に記録を付けられない(import が全部を compile し直す)ので落とす。"
  (for [hook GUARD-HOOKS]
    (setv owner (.get sys.modules (getattr (getattr importlib.machinery.SourceFileLoader hook) "__module__" None)))
    (when (and (is-not owner None) (all (gfor name GUARD-NAMES (callable (getattr owner name None)))))
      (return owner)))
  (raise (RuntimeError (.format "SourceFileLoader の口を包んだ guard の module が {} を出さない(doeff-hy の .pth が効いていない root)"
                                (.join "・" GUARD-NAMES)))))


(defn #^ str pyc-path [#^ str source #^ (| str None) [prefix None]]  ; cannot be a defk: 内包表記と process の pool の中で呼ぶ path の計算
  "source の path → import が探す .pyc の path(<名>.<cache の印>.pyc)。prefix = .pyc の置き場(None = 同じ dir の __pycache__)— 在れば
   PYTHONPYCACHEPREFIX の import と同じく、source の dir の絶対 path を置き場の下に写した dir(importlib の cache_from_source の規則 —
   path を正規化しないので、木は子の import の路と同じ綴りで渡す)。"
  (setv #(head tail) (posixpath.split source)
        name (+ (get (posixpath.splitext tail) 0) "." sys.implementation.cache-tag ".pyc"))
  (if (is prefix None)
      (posixpath.join head "__pycache__" name)
      (posixpath.join prefix (.lstrip head "/") name)))


(defn #^ str own-pyc [#^ str source]  ; cannot be a defk: 内包表記と process の pool の中で呼ぶ path の計算
  "この回の木の source の .pyc の path(この回の置き場 — 頭の註 --pycache-prefix)。"
  (pyc-path source (get PYCACHE-PREFIXES "own")))


(defn #^ bytes pyc-head [#^ bytes data]  ; cannot be a defk: process の pool の子が呼ぶ素の組み立て
  "source の中身 data の、import が source の hash で検める .pyc の頭(PEP 552 — magic・flags・source の hash 8 byte の PYC-HEAD-BYTES)。"
  (+ importlib.util.MAGIC-NUMBER
     (.to-bytes CHECKED-HASH-FLAGS 4 "little")
     (importlib.util.source-hash data)))


(defn #^ bytes checked-hash-pyc [#^ CodeType code #^ bytes data]  ; cannot be a defk: process の pool の子が呼ぶ素の組み立て
  "焼いた code を、import が source の hash で検める .pyc の中身にするため(PEP 552 — 頭 pyc-head、続けて marshal した code)。"
  (+ (pyc-head data) (marshal.dumps code)))


(defn #^ tuple compiled-pyc [#^ str name #^ str path #^ bytes data]  ; cannot be a defk: process の pool の子が呼ぶ焼き
  "source の中身 1 つを、import が検める方式の .pyc の中身にするため — #(.pyc の中身 None)、焼けない時は #(None 理由)(import の時に同じ
   誤りが出るので、ここでは記録だけ)。Hy の source は root の guard の source_to_code_as_import で、import と同じく module を置いた中で
   compile し、展開が依った macro の記録を付ける(記録の無い .pyc は import の時に guard が compile し直す)。"
  (try
    (setv code (.source-to-code-as-import (guard-module) (importlib.machinery.SourceFileLoader name path) data path))
    #((checked-hash-pyc code data) None)
    (except [error Exception]
      #(None (.format "{}: {}" (. (type error) __name__) (cut (str error) 0 200))))))


(defn #^ None prepare-path [#^ tuple paths]  ; cannot be a defk: process の pool の initializer(素の関数として呼ばれる)
  "焼く process の import の路の先頭に木の根を足し(前が先)、焼く途中の import が timestamp 方式の .pyc を書かないようにするため。"
  (setv sys.dont-write-bytecode True)
  (setv (cut sys.path 0 0) (list paths))
  (share-file-states)
  None)


(defn #^ None share-file-states []  ; cannot be a defk: process の pool の initializer から呼ぶ素の関数
  "この process の照らし(bytecode-is-current と焼き)の全部で、macro の提供元の file の状態を 1 度だけ読むため — root の guard の import の
   範囲の memo(持ち主の module の IMPORT_SCOPE と ImportScope — doeff-hy の _import_scope)を 1 つ置き、焼きの間は file を変わらない物と
   扱う(焼きの間に変わるのは .pyc だけで、macro の提供元の source は変わらない)。memo が無いと照らし 1 回ごとに提供元を stat し直し、
   保存先に当たる 3,180 本の照らしで stat が 5 万 7 千回になった(2026-11-08)。2 つの名を出さない古い root の guard では何もしない
   (照らしは今までどおり 1 回ごとに読む — 答えは変わらない)。"
  (setv guard (guard-module)
        holder (getattr guard "IMPORT_SCOPE" None)
        scope-of (getattr guard "ImportScope" None))
  ;; process ごとに新しい memo を置く(fork の子は親の memo を持ち越さない — 子の照らしは子の読みで決める)。
  (when (and (is-not holder None) (callable scope-of))
    (.set holder (scope-of)))
  None)


(defn #^ ModuleType store-module-at [#^ str path]  ; cannot be a defk: 入口が pool を起こす前に 1 度だけ呼ぶ素の読み(fork の子が引き継ぐ)
  "worker の版の code_store.py を path で module として読むため(頭の註 --store-module)。"
  (setv spec (importlib.util.spec-from-file-location STORE-MODULE-NAME path))
  (when (or (is spec None) (is spec.loader None))
    (raise (ImportError (.format "{} を module として読めない" path))))
  (setv module (importlib.util.module-from-spec spec))
  (setv (get sys.modules STORE-MODULE-NAME) module)
  (.exec-module spec.loader module)
  module)


(defn #^ (| list None) dependency-row [#^ str source #^ bytes pyc]  ; cannot be a defk: 親と pool の子が呼ぶ素の関数
  "置いた .pyc の記録の依る module(root の guard の bytecode_dependency_modules — Python の source は空)を、引き継ぎの表の行の欄に
   綴るため(名の順の list)。その名を出さない古い root の guard と、記録を module で判じられない .pyc は None(次の準備は照らしへ回す)。"
  (setv modules-of (getattr (guard-module) "bytecode_dependency_modules" None))
  (when (not (callable modules-of))
    (return None))
  (setv modules (modules-of source pyc))
  (if (is modules None) None (sorted modules)))


(defn #^ list table-row [source-stat pyc-stat #^ (| list None) modules]  ; cannot be a defk: 親と pool の子が呼ぶ素の組み立て
  "引き継ぎの表の 1 行(頭の註 CARRY-TABLE)を、source と .pyc の stat と記録の依る module から組むため。"
  [source-stat.st-dev source-stat.st-ino source-stat.st-size source-stat.st-mtime-ns pyc-stat.st-dev pyc-stat.st-ino pyc-stat.st-size
   modules])


(defn #^ tuple current-pyc [#^ str tree #^ str rel]  ; cannot be a defk: root の版の doeff の macro を使わない道具の素の関数(頭の註)
  "木に既に在る source 1 つの .pyc が、今の source の hash と今の環境の macro の記録に合うか — 合えば焼き直さずに残すため(.pyc か source を
   読めない時は偽 = 用意する)。照らし方は import の読みの口と同じ root の guard の bytecode_is_current(記録の macro の提供元は module 名から
   今の import の路で引き直す — prepare-path の後に呼ぶ)。答え = #(合うか 引き継ぎの表の行か None)— 行は読んだ .pyc から組む(読み直さない)。"
  (setv source (posixpath.join tree rel)
        cache (own-pyc source))
  (try
    (setv existing (.read-bytes (Path cache))
          data (.read-bytes (Path source)))
    (when (not (.bytecode-is-current (guard-module) source existing data))
      (return #(False None)))
    #(True (table-row (os.stat source) (os.stat cache) (dependency-row source existing)))
    (except [OSError] #(False None))))


(defn #^ (| tuple None) carry-pyc [#^ str tree #^ str source #^ str rel]  ; cannot be a defk: 焼く前に親が呼ぶ素の file の置き
  "新しい木 tree の source rel が写し元の木 source の rel と同じ file(同じ device の同じ inode — 準備が hardlink で写した、中身の変わらない
   source)なら、写し元の .pyc を tree の同じ置き場へ hardlink で置くため。答え = 置いた時は #(source の stat 写し元の .pyc の stat)
   (引き継ぎの表と照らす材料 — 読みは stat だけ)、写し元に .pyc が無い・置けない・同じ file でない時は None で、その物は今までどおり
   保存先の道で用意する — 置き場が別の file system の時も。別の名に link してから置き換える(写し元の .pyc と保存先の .pyc は書き換えない
   — R6)。既に同じ file が置かれていれば置き直さない。写し元の .pyc は写し元の root の置き場(--inherit-pycache-prefix)から引く。"
  (setv here (posixpath.join tree rel)
        origin (pyc-path (posixpath.join source rel) (get PYCACHE-PREFIXES "inherit"))
        target (own-pyc here)
        temporary (.format "{}.{}.carry" target (os.getpid)))
  (try
    (setv here-stat (os.stat here)
          there-stat (os.stat (posixpath.join source rel)))
    (except [OSError]
      (return None)))
  (when (not (os.path.samestat here-stat there-stat))
    (return None))
  (try
    (setv seen (os.stat origin))
    (except [OSError]
      (return None)))
  (when (and (os.path.lexists target) (os.path.samestat (os.lstat target) seen))
    (return #(here-stat seen)))
  (try
    (os.makedirs (posixpath.dirname target) :exist-ok True)
    (os.link origin temporary)
    (os.replace temporary target)
    #(here-stat seen)
    (except [OSError]
      (when (os.path.lexists temporary)
        (os.unlink temporary))
      None)))


(defn #^ bool table-trusted [row here-stat pyc-stat #^ frozenset changed]  ; cannot be a defk: 焼く前に親が呼ぶ素の判断
  "写し元の引き継ぎの表の行 row だけで(.pyc も source も読まずに)、置いた .pyc を照らさずに残せるか。行の source が今の source と同じ
   file の同じ大きさと時刻(here-stat — 写し元と同じ inode)で、行の .pyc が置いた .pyc と同じ inode と大きさ(pyc-stat — .pyc は置き換え
   でしか変わらない R6 ので、同じ inode は行を書いた時の中身)で、行の記録の依る module が判じられて changed と重ならない時だけ真。
   行が無い・形が違う・どれかが違う時は偽(今までどおり読んで決める — carried-current)。"
  (and (isinstance row list) (= (len row) 8)
       (= (cut row 0 7) (cut (table-row here-stat pyc-stat None) 0 7))
       (isinstance (get row 7) list)
       (all (gfor m (get row 7) (isinstance m str)))
       (not (& (frozenset (get row 7)) changed))))


(defn #^ tuple carried-current [#^ str tree #^ str rel #^ frozenset changed]  ; cannot be a defk: root の版の doeff の macro を使わない道具の素の関数(頭の註)
  "写し元から置いた .pyc を照らさずに残せるか(偽 = 照らしで決める — current-pyc)— 写し元の表に合う行の無い物だけを読んで決める。
   頭が今の source の checked hash の頭(pyc-head)と同じで、root の guard の bytecode_dependency_modules が答える記録の依る module
   (Python の source は空)が changed と重ならない時だけ真。その名を出さない古い root の guard と、記録を module で判じられない .pyc
   (None)は照らしへ回す。答え = #(残せるか 記録の依る module の list か None)。"
  (setv source (posixpath.join tree rel))
  (try
    (setv pyc (.read-bytes (Path (own-pyc source)))
          data (.read-bytes (Path source)))
    (except [OSError]
      (return #(False None))))
  (when (!= (cut pyc 0 PYC-HEAD-BYTES) (pyc-head data))
    (return #(False None)))
  (setv modules (dependency-row source pyc))
  #((and (is-not modules None) (not (& (frozenset modules) changed))) modules))


(defn #^ (| str None) keep-mark [#^ (| str None) store #^ str tree #^ str rel #^ str name]  ; cannot be a defk: 照らさずに残した物ごとに親が呼ぶ素の関数
  "照らさずに残した引き継ぎの .pyc の保存先の印を進めるため(R3c — 印が進まないと、使い続ける entry を掃除が 7 日で消す・R3b)。.pyc の
   時刻が code_store の TOUCH-AFTER-SECONDS より新しければ何もしない(続く root の準備は stat 1 回で済む)。古ければ .pyc の時刻を今に
   し(保存先の .pyc は R6 で木の .pyc と同じ file)、code の entry は code_store の keep-code で印を進めるか、無ければ足し直す。答え =
   印を進められなかった理由(None = 進めた・進めるまでもない・保存先を使わない)。"
  (when (is store None)
    (return None))
  (setv code-store (get sys.modules STORE-MODULE-NAME)
        source (posixpath.join tree rel)
        cache (own-pyc source))
  (try
    (setv at (. (os.stat cache) st-mtime-ns))
    (when (< (- (time.time-ns) at) (* code-store.TOUCH-AFTER-SECONDS 1000000000))
      (return None))
    (setv pyc (.read-bytes (Path cache))
          data (.read-bytes (Path source)))
    (os.utime cache)
    (except [error OSError]
      (return (.format "引き継いだ .pyc の保存先の印を進められない: {}" error))))
  (setv body (cut pyc PYC-HEAD-BYTES None)
        key (.code-key code-store source data name hy.__version__ (or sys.implementation.cache-tag "") sys.flags.optimize))
  (.keep-code code-store store key (marshal.loads body) body))


(defn #^ None write-pyc [#^ str source #^ bytes pyc]  ; cannot be a defk: process の pool の子が呼ぶ file の書き
  "source の .pyc をこの回の置き場へ置く(別の file へ書いて置き換える — hardlink の先の別の木の .pyc を書き換えない)。"
  (setv cache (own-pyc source))
  (os.makedirs (posixpath.dirname cache) :exist-ok True)
  (setv tmp (.format "{}.{}.tmp" cache (os.getpid)))
  (with [f (open tmp "wb")] (.write f pyc))
  (os.replace tmp cache)
  None)


(defn #^ str place-pyc [#^ (| str None) store #^ str source #^ bytes pyc]  ; cannot be a defk: process の pool の子が呼ぶ file の書き
  "source の .pyc を置くため: 保存先が在れば、保存先の中身の同じ file への hardlink で置き(code_store の link-pyc — root ごとに同じ中身を
   新しく書かない)、置けなかった・保存先を使わない時は write-pyc で書く。答え = hardlink で置けなかった理由(置けた・保存先を使わない時は空)。"
  (setv problem (if (is store None) None (.link-pyc (get sys.modules STORE-MODULE-NAME) store pyc (own-pyc source))))
  (when (or (is store None) (is-not problem None))
    (write-pyc source pyc))
  (or problem ""))


(defn #^ None mark-progress [#^ (| str None) progress]  ; cannot be a defk: 焼きの結果を待つ loop の中で呼ぶ素の file の触り
  "進みの印の file の時刻を今にするため(頭の註 --progress)。None = 印の無い起動 — 何もしない。印の file が消えていても焼きは止めない
   (印は見張りの材料)。"
  (when (is-not progress None)
    (try
      (os.utime progress)
      (except [OSError]
        None)))
  None)


(defn #^ (| str None) share-reason [#^ str problem]  ; cannot be a defk: process の pool の子が呼ぶ素の関数
  "分け合う保存先を使えなかった理由を、この process の以後の焼きで分け合う保存先を引かない印にして、報告の理由の文にするため
   (SHARE-DOWN — 届かない保存先へ 1 本ごとに期限まで待たない)。"
  (setv (get SHARE-DOWN "reason") problem)
  (.format "分け合う保存先を使えない(この process の残りは機体の中で焼く): {}" problem))


(defn #^ (| str None) joined-reasons [#* reasons]  ; cannot be a defk: process の pool の子が呼ぶ素の関数
  "理由の文(空と None を除く)を 1 つの文につなぐため(1 本の答えの理由は 1 つ — 報告は理由ごとに 1 行)。"
  (or (.join "; " (gfor r reasons :if r r)) None))


(defn #^ tuple shared-entry [share #^ str store #^ str key is-current]  ; cannot be a defk: process の pool の子が呼ぶ素の関数
  "分け合う保存先から鍵の entry を取り寄せ、今の環境に合う物の中身と理由の文を #(中身か None 理由か None) で返すため(code_store の
   fetch-shared-code — 合う entry は機体の保存先へ手元の写しとして置かれる)。保存先が使えなければ、この process では以後引かない。"
  (setv code-store (get sys.modules STORE-MODULE-NAME))
  (try
    (setv fetched (.fetch-shared-code code-store share store key is-current))
    #(fetched.data (joined-reasons #* fetched.problems))
    (except [error code-store.ShareUnusable]
      #(None (share-reason (str error))))))


(defn #^ (| str None) published [share #^ str key code #^ bytes body]  ; cannot be a defk: process の pool の子が呼ぶ素の関数
  "焼いた code を分け合う保存先へ置くため(code_store の publish-code — ほかの機体が同じ鍵の同じ記録の code を取り寄せて焼かない)。
   答え = 置けなかった理由か None(保存先が使えなければ、この process では以後引かない)。"
  (setv code-store (get sys.modules STORE-MODULE-NAME))
  (try
    (.publish-code code-store share key code body)
    None
    (except [error code-store.ShareUnusable]
      (share-reason (str error)))))


(defn #^ (| list None) placed-row [#^ str source source-stat #^ bytes pyc]  ; cannot be a defk: process の pool の子が呼ぶ素の組み立て
  "置いた .pyc の引き継ぎの表の行を、読んだ source の stat(読んだ file の fstat — 中身と同じ時点)と置いた .pyc の stat と、置いた .pyc
   の bytes の記録から組むため(読み直さない)。置いた .pyc の stat を読めなければ None(その物は表に載らず、次の準備は読んで照らす)。"
  (try
    (table-row source-stat (os.stat (own-pyc source)) (dependency-row source pyc))
    (except [OSError] None)))


(defn #^ tuple bake-one [#^ (| str None) store share #^ bool look-only #^ str tree #^ str rel #^ str name]  ; cannot be a defk: process の pool の子が素の関数として呼ぶ
  "焼く物 1 つを用意し、#(結果 理由) を返すため。結果 = \"stored\"(保存先の code から .pyc を置いた — 置き方の理由は place-pyc)・
   \"fetched\"(分け合う保存先の code から .pyc を置いた — ほかの機体が焼いた物)・
   \"rebuilt\"(焼いて .pyc を置き、code を保存先へ足した — 足せなかった・hardlink で置けなかった時は理由)・\"failed\"(焼けない・
   読めない — 理由)・\"missed\"(look-only の時だけ — どちらの保存先にも合う code が無く、焼かずに返した)。store = 保存先の dir
   (None = 引かず足さない)。share = 分け合う保存先(code_store の Share・None = 使わない — この process で使えなくなった後も引かない)。
   機体の保存先に合う code が無ければ分け合う保存先から取り寄せ、それにも無ければ焼いて、機体の保存先と分け合う保存先の両方へ足す。
   保存先の code から置く .pyc の bytes は code_store の data-pyc が
   組む(頭の後ろに entry の中身をそのまま — 同じ entry から置く .pyc が root をまたいで同じ bytes になり、保存先の 1 つの file を分け合う。
   組み方は code_store だけが知る)。
   保存先の鍵には macro の環境ごとの entry が並ぶ(doeff の版の違う書き手の物も — code_store の current-data)。今の source の hash と
   今の環境の macro に合う entry だけを使い、無ければ焼き直して今の環境の entry を鍵に足す(他の環境の entry は上書きしない —
   鍵 1 つに entry 1 つの形では、版の違う書き手と同じ鍵を交互に上書きし、同じ版の準備でも 1 回に 100〜600 本を
   焼き直した)。"
  (setv source (posixpath.join tree rel))
  (try
    (with [f (open source "rb")] (setv data (.read f) source-stat (os.fstat (.fileno f))))
    (except [error OSError]
      (return #("failed" (str error) None))))   ; 読めない source の文は file の効果の断りと同じ形(OSError の文)
  (setv code-store (get sys.modules STORE-MODULE-NAME))
  (setv key (if (is store None)
                None
                (.code-key code-store source data name hy.__version__ (or sys.implementation.cache-tag "") sys.flags.optimize)))
  ;; 保存先の entry は bytes のまま照らす(code_store の current-data — 頭の後ろに entry の中身を足した .pyc を、置く物そのままで照らす)。
  ;; 前は entry を code に戻し(marshal.loads)、照らすために .pyc へ組み直し(marshal.dumps)、照らしの中で guard がもう 1 度戻していた。
  ;; Python の source は guard が頭の hash しか読まないので、壊れた entry を code_store が code に戻して除く(check-code)。
  (setv sharing (and (is-not key None) (is-not share None) (is (get SHARE-DOWN "reason") None))
        fetch-reason None)
  (when (is-not key None)
    (setv guard (guard-module)
          head (pyc-head data)
          current (fn [d] (.bytecode-is-current guard source (.data-pyc code-store head d) data))
          found (.current-data code-store store key current
                               :check-code (not (.endswith source (. code-store HY-SOURCE-SUFFIXES)))))
    (when (is-not found None)
      ;; 2 回り目(look-only が偽 — 1 回り目で機体にも分け合う保存先にも無かった物)で機体の保存先に在るのは、
      ;; 先に焼いた file の require が compile して機体の保存先へ足した macro の定義元等。分け合う保存先へも置く。
      (setv shared-problem (if (and (not look-only) sharing) (published share key (marshal.loads found) found) None))
      (setv pyc (.data-pyc code-store head found))
      (return #("stored" (joined-reasons (place-pyc store source pyc) shared-problem) (placed-row source source-stat pyc))))
    ;; 機体の保存先に合う code が無い — ほかの機体が焼いて分け合う保存先へ置いた code を取り寄せる(照らしは機体の保存先と同じ current)。
    (when sharing
      (setv #(shared fetch-reason) (shared-entry share store key current))
      (when (is-not shared None)
        (setv pyc (.data-pyc code-store head shared))
        (return #("fetched" (joined-reasons fetch-reason (place-pyc store source pyc)) (placed-row source source-stat pyc))))))
  (when look-only
    (return #("missed" fetch-reason None)))
  (setv #(compiled reason) (compiled-pyc name source data))
  (when (is compiled None)
    (return #("failed" reason None)))
  (setv placed (place-pyc store source compiled))
  ;; entry の中身は焼いた .pyc の頭の後ろの bytes そのもの — 次の root が entry から置く .pyc が今置いた .pyc と同じ bytes になり、保存先の
  ;; 1 つの file を分け合う(marshal し直すと bytes が変わり得る)。
  (setv body (cut compiled PYC-HEAD-BYTES None)
        code (marshal.loads body))
  (setv problem (if (is key None) None (.add-code code-store store key code body)))
  ;; 焼いたらすぐ分け合う保存先へ置く — 同じ root を同時に準備している機体が、この後の取り寄せで同じ物を焼かない。
  (setv shared-problem (if (and sharing (is (get SHARE-DOWN "reason") None)) (published share key code body) None))
  #("rebuilt" (joined-reasons fetch-reason problem placed shared-problem) (placed-row source source-stat compiled)))


(defn #^ tuple pooled [#^ tuple work #^ int jobs #^ tuple paths one #^ (| str None) progress]  ; cannot be a defk: process の pool を回す
  "work(#(木の path 相対 path module 名) の列)を jobs 個の process の pool で用意し、work の順の bake-one の答えの列を返すため。子が
   途中で殺されて pool が壊れた時(BrokenProcessPool — cgroup の memory の上限の OOM kill・2026-11-02 の node-d)は、答えの届いた物は
   そのまま使い、答えの無い物だけをこの process で 1 つずつ用意し直す(殺された子の memory は返っているので、並べずに焼けば層の上限の
   内に収まる)。焼き直した数は stderr の 1 行で名乗る(呼び手の入口が報告の行と並べて出す)。"
  (with [pool (ProcessPoolExecutor :max-workers jobs :mp-context (multiprocessing.get-context "fork")
                                   :initializer prepare-path :initargs #(paths))]
    ;; 渡す順は submit の順(pool は受けた順に空いた process へ 1 つずつ渡す — map の chunksize 1 と同じ)。
    (setv futures (lfor #(tree rel name) work (.submit pool one tree rel name)))
    (try
      (for [_ (as-completed futures)]
        (mark-progress progress))
      (except [BrokenProcessPool]
        None)))
  ;; pool を閉じた後は、どの future も答えか断りを持つ。BrokenProcessPool の断りの物だけを焼き直す(ほかの断りは今どおり .result で上げる)。
  (setv lost (tuple (gfor f futures (isinstance (.exception f) BrokenProcessPool))))
  (when (any lost)
    (print (.format "焼く子が途中で止められ pool が壊れた — 答えの無い {} 本をこの process で 1 つずつ焼き直す" (sum lost))
           :file sys.stderr :flush True))
  (tuple (gfor #(f gone #(tree rel name)) (zip futures lost work)
               (if gone (rebaked one progress tree rel name) (.result f)))))


(defn #^ tuple rebaked [one #^ (| str None) progress #^ str tree #^ str rel #^ str name]  ; cannot be a defk: pool の後の素の焼き直し
  "pool が壊れて答えの無い物 1 つを、この process で用意し直して進みの印を進めるため(pooled)。答えは bake-one の答え。"
  (setv result (one tree rel name))
  (mark-progress progress)
  result)


(defn #^ tuple pass-results [#^ tuple work #^ int jobs #^ tuple paths one #^ (| str None) progress]  ; cannot be a defk: process の pool を回す
  "work を 1 回り用意し、work の順の one の答えの列を返すため(jobs が 1 か 1 本だけならこの process で順に・それ以外は pool で)。"
  (if (or (<= jobs 1) (<= (len work) 1))
      (tuple (gfor #(tree rel name) work
                   :setv result (one tree rel name)
                   :do (mark-progress progress)
                   result))
      (pooled work jobs paths one progress)))


(defn #^ int fetch-jobs [#^ int jobs]  ; cannot be a defk: 焼く前に親が呼ぶ素の関数
  "1 回り目(焼かずに書くだけ)の process の数を、焼く並列数 jobs から決めるため(FETCH-JOBS-PER-JOB の註)。jobs が 1 なら 1(memory の
   空きが子 1 本も入れない時 — 並べない)。"
  (if (<= jobs 1) 1 (min FETCH-JOBS-CEILING (* jobs FETCH-JOBS-PER-JOB))))


(defn #^ str records-of [#^ str tree #^ (| str None) prefix]  ; cannot be a defk: 親が呼ぶ path の計算
  "木 1 つの焼きの記録の dir(置き場 prefix の下に木の絶対 path を写した dir — bake_plan の records-dir と同じ規則・None は木そのもの)。"
  (if (is prefix None) tree (posixpath.join prefix (.lstrip tree "/"))))


(defn #^ dict table-scope []  ; cannot be a defk: 親が呼ぶ素の関数
  "引き継ぎの表を読んでよい環境の印(Hy の版・cache の印・.pyc の magic — 頭の註 CARRY-TABLE)。"
  {"tag" CARRY-TABLE-TAG "hy" hy.__version__ "cache" (or sys.implementation.cache-tag "")
   "magic" (.hex importlib.util.MAGIC-NUMBER)})


(defn #^ dict read-carry-table [#^ str tree #^ (| str None) prefix]  ; cannot be a defk: 焼く前に親が呼ぶ素の読み
  "写し元の木の引き継ぎの表を 相対 path → 行 の dict にするため(1 file の読み)。無い・JSON でない・環境の印が違う表は空(その木の物は
   今までどおり読んで照らす — 黙って照らさずに残す事はない)。"
  (try
    (with [f (open (posixpath.join (records-of tree prefix) CARRY-TABLE) "r" :encoding "utf-8")]
      (setv parsed (json.load f)))
    (except [#(OSError ValueError)]
      (return {})))
  (setv scope (table-scope))
  (if (and (isinstance parsed dict) (all (gfor #(k v) (.items scope) (= (.get parsed k) v))) (isinstance (.get parsed "rows") dict))
      (get parsed "rows")
      {}))


(defn #^ (| str None) write-carry-tables [#^ dict rows]  ; cannot be a defk: 焼いた後に親が呼ぶ素の書き
  "木ごとの引き継ぎの表を、木の記録の dir へ一時 file から置き換えて書くため(rows = 木の path → 相対 path → 行)。答え = 書けなかった
   理由か None(書けない時も準備は落とさない — 次の準備がその木の物を読んで照らすだけ)。"
  (setv problems [])
  (for [#(tree table) (.items rows)]
    (setv directory (records-of tree (get PYCACHE-PREFIXES "own"))
          path (posixpath.join directory CARRY-TABLE)
          temporary (.format "{}.{}.tmp" path (os.getpid)))
    (try
      (os.makedirs directory :exist-ok True)
      (with [f (open temporary "w" :encoding "utf-8")]
        (json.dump (| (table-scope) {"rows" table}) f :ensure-ascii False))
      (os.replace temporary path)
      (except [error OSError]
        (.append problems (.format "引き継ぎの表を書けない(次の準備はこの木の物を読んで照らす): {}" error)))))
  (if problems (.join "; " problems) None))


(defn #^ tuple carry [#^ tuple items #^ dict inherits #^ frozenset changed #^ (| str None) store #^ (| str None) [progress None]]  ; cannot be a defk: 焼く前に親が呼ぶ素の関数
  "写し元の木の在る木の items(#(木の path 相対 path module 名) の列)に、写し元の .pyc を置き(carry-pyc)、照らさずに残せる物の保存先の
   印を進めるため(頭の註 --inherit)。照らさずに残すかは、まず写し元の引き継ぎの表の行と stat だけで決め(table-trusted — .pyc も
   source も読まない)、表に合う行の無い物だけを読んで決める(carried-current)。CARRY-PROGRESS-EVERY 本ごとに進みの印を進める。
   答え = #(items と同じ順の、照らさずに残すか の列 置いた数 印を進められなかった理由の列 引き継ぎの合計秒 hardlink の秒 照らし省略の
   判定の秒 保存先の印の秒 items と同じ順の引き継ぎの表の行か None の列 表だけで残した数 読んで決めた数)。
   inherits = 木の path → 写し元の木の path(--inherit)。"
  (setv t0 (time.monotonic)
        tables (dfor source (set (.values inherits)) source (read-carry-table source (get PYCACHE-PREFIXES "inherit")))
        placed [])
  (for [#(index #(tree rel _)) (enumerate items)]
    (setv source (.get inherits tree))
    (.append placed (if (is source None) None (carry-pyc tree source rel)))
    (when (= (% (+ index 1) CARRY-PROGRESS-EVERY) 0)
      (mark-progress progress)))
  (setv t1 (time.monotonic)
        trusted []
        rows []
        from-table 0
        read 0)
  (for [#(index #(#(tree rel _) stats)) (enumerate (zip items placed))]
    (cond
      (is stats None)
        (do (.append trusted False) (.append rows None))
      (table-trusted (.get (get tables (get inherits tree)) rel) #* stats changed)
        (do (.append trusted True)
            (.append rows (table-row #* stats (get (.get (get tables (get inherits tree)) rel) 7)))
            (+= from-table 1))
      True
        (do (setv #(keep modules) (carried-current tree rel changed))
            (+= read 1)
            (.append trusted keep)
            (.append rows (if keep (table-row #* stats modules) None))))
    (when (= (% (+ index 1) CARRY-PROGRESS-EVERY) 0)
      (mark-progress progress)))
  (setv t2 (time.monotonic)
        marks (tuple (gfor #(item keep) (zip items trusted) :if keep (keep-mark store #* item)))
        t3 (time.monotonic))
  #((tuple trusted) (sum (gfor p placed (is-not p None))) (tuple (gfor m marks :if m m)) (- t3 t0) (- t1 t0) (- t2 t1) (- t3 t2)
    (tuple rows) from-table read))


(defn #^ tuple bake [#^ tuple items #^ int jobs #^ tuple paths #^ (| str None) store #^ (| str None) progress share
                     #^ dict inherits #^ frozenset changed #^ float [init-s 0.0]]  ; cannot be a defk: process の pool を回す
  "items(#(木の path 相対 path module 名) の列)のうち、在る .pyc が今の source と macro に合わない物をこの順に用意し、#(焼けなかった物の
   #(木の path 相対 path 理由) の列 保存先から書いた物の #(木の path 相対 path) の列 焼かずに残した物の #(木の path 相対 path) の列
   保存先へ書けなかった理由の列(重ねない・名の順) 分け合う保存先から書いた物の #(木の path 相対 path) の列)を返すため。jobs 個の
   process に 1 つずつ渡す。fork で起こす(spawn では子が Hy の module を
   import し直す前に関数を解けない・worker の版の code_store も fork で子へ引き継ぐ)。1 つ用意し終えるたびに(終わった順に)進みの印
   progress を進める(頭の註 --progress — 渡す順の先の遅い 1 file を待つ間も、ほかの process の終わりで印が進む)。
   share = 分け合う保存先(code_store の Share・None = 使わない)。在れば 2 回りで用意する: 1 回り目は焼かずに機体の保存先と
   分け合う保存先から書けるだけ書き(焼く 1 本の秒の間に取り寄せは数十本進む — 往復を待つだけなので fetch-jobs 個の process で)、2 回り目に残りを、焼く直前にもう 1 度取り寄せを試してから
   焼く。同じ root を同時に準備する並びの多い機体が先へ進んで置いた物を、並びの少ない機体が焼かずに取り寄せるため — 1 回りだけでは、
   準備を早く始めた機体は、遅れて始めた並びの多い機体が置く物を待たずに焼いてしまう。
   inherits・changed = 写し元の木と、写し元から変わった module(頭の註 --inherit — carry)。写し元から置いた .pyc のうち、照らさずに
   残せる物は照らさず、残りは今までどおり照らす(焼かずに残した物の列に入る)。置いた数と照らさずに残した数と内訳の秒は stderr で名乗る。"
  (prepare-path paths)
  (setv #(trusted carried carry-problems carry-s link-s trust-s mark-s carry-rows from-table read-count)
          (carry items inherits changed store progress)
        check-start (time.monotonic)
        checks (tuple (gfor #(i t) (zip items trusted) (if t #(True None) (current-pyc (get i 0) (get i 1)))))
        kept (tuple (gfor c checks (get c 0)))
        check-s (- (time.monotonic) check-start)
        work (tuple (gfor #(i k) (zip items kept) :if (not k) i))
        trusted-count (sum trusted)
        checked-count (- carried trusted-count))
  (when inherits
    (print (.format "写し元の木から引き継いだ .pyc: carried={} trusted={} checked={} carry_s={:.2f} (link={:.2f} trust={:.2f} mark={:.2f})"
                    carried trusted-count checked-count carry-s link-s trust-s mark-s)
           :file sys.stderr :flush True)
    (print (.format "引き継ぎの表: table_trusted={} read_judged={}" from-table read-count) :file sys.stderr :flush True))
  (mark-progress progress)
  (setv fetch-start (time.monotonic)
        first-results (if (is share None) #() (pass-results work (fetch-jobs jobs) paths (partial bake-one store share True) progress))
        fetch-s (- (time.monotonic) fetch-start)
        answered (dict (gfor #(item result) (zip work first-results) :if (!= (get result 0) "missed") #(item result)))
        rest (tuple (gfor item work :if (not-in item answered) item))
        bake-start (time.monotonic)
        rest-results (pass-results rest jobs paths (partial bake-one store share False) progress)
        bake-s (- (time.monotonic) bake-start)
        pool-s (+ fetch-s bake-s)
        answered (| answered (dict (zip rest rest-results)))
        results (tuple (gfor item work (get answered item))))
  (print (.format "焼きの内訳: init_s={:.2f} carry_s={:.2f} (link={:.2f} trust={:.2f} mark={:.2f}) check_s={:.2f} pool_s={:.2f} (fetch={:.2f} bake={:.2f}) work={}"
                  init-s carry-s link-s trust-s mark-s check-s pool-s fetch-s bake-s (len work))
         :file sys.stderr :flush True)
  ;; 引き継ぎの表(頭の註 CARRY-TABLE): 照らさずに残した物は carry の行、照らして残した物は照らしの行、用意した物は子の行。
  (setv table-rows {})
  (for [#(#(tree rel _) row) (zip items carry-rows)]
    (when (is-not row None)
      (setv (get (.setdefault table-rows tree {}) rel) row)))
  (for [#(#(tree rel _) check) (zip items checks)]
    (when (is-not (get check 1) None)
      (setv (get (.setdefault table-rows tree {}) rel) (get check 1))))
  (for [#(#(tree rel _) result) (zip work results)]
    (when (and (in (get result 0) #("stored" "fetched" "rebuilt")) (is-not (get result 2) None))
      (setv (get (.setdefault table-rows tree {}) rel) (get result 2))))
  (setv table-problem (write-carry-tables table-rows))
  ;; 保存先を使えなかった理由は、1 回り目で焼かずに返した物の理由(取り寄せの断り)も残す。焼けなかった理由は焼けなかった物の列に載る。
  #((tuple (gfor #(item result) (zip work results) :if (= (get result 0) "failed") #((get item 0) (get item 1) (get result 1))))
    (tuple (gfor #(item result) (zip work results) :if (= (get result 0) "stored") #((get item 0) (get item 1))))
    (tuple (gfor #(i k) (zip items kept) :if k #((get i 0) (get i 1))))
    (tuple (sorted (| (sfor r (+ first-results results) :if (and (!= (get r 0) "failed") (get r 1)) (get r 1))
                      (set carry-problems) (if table-problem #{table-problem} (set)))))
    (tuple (gfor #(item result) (zip work results) :if (= (get result 0) "fetched") #((get item 0) (get item 1))))))


(defn shared-store [#^ ModuleType code-store #^ (| str None) store]  ; cannot be a defk: 入口が pool を起こす前に 1 度だけ呼ぶ素の関数
  "この回に使う分け合う保存先(code_store の Share か None)を決め、どうしたかを stderr の 1 行で名乗るため(呼び手の入口が報告の行と
   並べて出す)。名指しが無い・機体の保存先を使わない回は None。名指しが在っても形が誤り・鍵の file が読めない・焼く前の 1 回の一覧の
   問いに答えない時は、理由を名乗って None(準備は機体の中で焼く — 届かない保存先へ 1 本ごとに期限まで待たない)。"
  (setv share (.share-from-env code-store))
  (cond
    (is share None) None
    (is store None)
      (do (print "分け合う保存先: 機体の保存先を使わない回なので使わない" :file sys.stderr :flush True)
          None)
    (isinstance share str)
      (do (print (.format "分け合う保存先: 使えない(機体の中で焼く): {}" share) :file sys.stderr :flush True)
          None)
    True
      (do (setv problem (.share-problem code-store share))
          (if (is problem None)
              (do (print (.format "分け合う保存先: {} から取り寄せ、焼いた物を置く" (.share-label code-store share)) :file sys.stderr :flush True)
                  share)
              (do (print (.format "分け合う保存先: {} を使えない(機体の中で焼く): {}" (.share-label code-store share) problem)
                         :file sys.stderr :flush True)
                  None)))))


(defn #^ None main []  ; cannot be a defk: console の入口(素の関数として呼ばれる)
  "標準入力の焼く物を用意し、焼けなかった物・保存先から書いた物・焼かずに残した物・保存先へ書けなかった理由を標準出力へ書くため
   (頭の註の形)。"
  (setv main-started (time.monotonic))
  (setv parser (argparse.ArgumentParser))
  (.add-argument parser "--jobs" :type int :required True :help "並列数")
  (.add-argument parser "--store-module" :required True :help "worker の版の doeff-hy の code_store.py")
  (.add-argument parser "--store" :default None :help "保存先の dir(無ければ保存先を使わない)")
  (.add-argument parser "--progress" :default None :help "進みの印の file(1 つ用意し終えるたびに時刻を進める・無ければ触らない)")
  (.add-argument parser "--path" :action "append" :help "焼く process の import の路の先頭に足す dir(前が先)")
  (.add-argument parser "--inherit" :action "append" :nargs 2 :metavar #("TREE" "SOURCE")
                 :help "木と、その写し元の木(依存のキーの同じ完成済みの root の木 — 頭の註)")
  (.add-argument parser "--pycache-prefix" :default None :help "root の .pyc の置き場(無ければ木の中の __pycache__ — 頭の註)")
  (.add-argument parser "--inherit-pycache-prefix" :default None
                 :help "写し元の木の root の .pyc の置き場(無ければ写し元の木の中の __pycache__ — 頭の註)")
  (setv args (.parse-args parser))
  (setv (get PYCACHE-PREFIXES "own") args.pycache-prefix
        (get PYCACHE-PREFIXES "inherit") args.inherit-pycache-prefix)

  ;; file の path で起動すると、道具の dir(worker 自身のコードの doeff_cluster/_foundation)が sys.path の先頭に入る。焼く木の module 名が
  ;; そこで解けてしまわないよう外す。
  (setv here (. (.resolve (Path __file__)) parent))
  (setv (cut sys.path) (lfor p sys.path :if (not (and p (= (.resolve (Path p)) here))) p))
  (setv code-store (store-module-at args.store-module))
  (guard-module)  ; guard の口の無い root は焼く前に落とす(焼いても記録を付けられない)
  (setv lines (.splitlines (.read sys.stdin))
        changed (frozenset (gfor line lines :if (.startswith line "changed\t") (cut line (len "changed\t") None)))
        items (tuple (gfor line lines
                           :if (not (.startswith line "changed\t"))
                           :setv parts (.split line "\t" 2)
                           :if (= (len parts) 3)
                           (tuple parts)))
        inherits (dict (gfor #(tree source) (or args.inherit []) #(tree source))))
  (setv share (shared-store code-store args.store))
  (setv #(failed stored reused unstored fetched)
        (bake items args.jobs (tuple (or args.path [])) args.store args.progress share inherits changed (- (time.monotonic) main-started)))
  (for [#(tree rel reason) failed]
    (print (.format "failed\t{}\t{}\t{}" tree rel (.join " " (.split reason))) :flush True))
  (for [#(tree rel) stored]
    (print (.format "stored\t{}\t{}" tree rel) :flush True))
  (for [#(tree rel) fetched]
    (print (.format "fetched\t{}\t{}" tree rel) :flush True))
  (for [#(tree rel) reused]
    (print (.format "reused\t{}\t{}" tree rel) :flush True))
  (for [reason unstored]
    (print (.format "unstored\t{}" (.join " " (.split reason))) :flush True)))


(when (= __name__ "__main__")
  (main))
