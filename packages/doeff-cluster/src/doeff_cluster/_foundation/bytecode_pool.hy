;;; 焼く物の列を 1 つの process の pool で用意する console の道具(worker の版の file — bytecode の準備の道具 worker/entry/code_prepare.hy
;;; が、準備する root の venv の python で子 process として起こす)。1 file ずつ独立で CPU だけを使うので、並列数の process に 1 つずつ
;;; 渡す(chunksize 1 — 束で渡すと遅い file を含む束を 1 core が抱える)。渡す順は呼び手が決める(大きい source から)。
;;;
;;;   python -m hy <worker のコード>/doeff_cluster/_foundation/bytecode_pool.hy --jobs N --store-module <code_store.py>
;;;       [--store <保存先の dir>] [--progress <進みの印の file>] [--path <dir> …] [--inherit <木> <写し元の木> …] [--same-commit <木> …] < 焼く物の行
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
;;; 写し元と同じ commit の木(--same-commit <木> — 準備が依存のキーと commit で同じと決めた木。読み専用の mount で置いた木は root ごとに
;;; device が違い、同じ inode に見えない)は、全部の source を写し元と同じ中身と扱う。
;;; 置いた .pyc は、写し元の引き継ぎの記録(RECORD-FILE — 写し元の root の準備がこの道具の終わりに木ごとに書いた、.pyc ごとの依る module・
;;; 保存先の entry・.pyc の inode と大きさ)の行が在り、記録の依る module(root の guard の bytecode_dependency_modules)が変わった module
;;; (標準入力の changed の行 — 準備の道具が閉包の歩みで求めた、写し元から変わった・増えた・消えた木の module)に無ければ、.pyc も source も
;;; 読まずに照らさずに残す(reused・保存先の印は keep-mark が記録の entry を直に進める)。依る module が変わった物・記録の行が無い物・記録を
;;; 使えない写し元の物は、pool の子が照らし(bake-one の頭の bytecode_is_current)、合わなければ保存先の道で用意する — 記録で決められなかった
;;; 訳と本数は引き継ぎの行に名乗る。仕事の量は写し元からの差の大きさになる(全部を保存先で引いて照らすと、変わらない約 3,250 本の照らしが
;;; CPU の飽和した機体で 36〜109 秒かかった — 2026-11-10)。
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
(import threading)
(import time)
(import concurrent.futures [ProcessPoolExecutor ThreadPoolExecutor as-completed])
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
;; 引き継ぎの記録(record-text の註)の file の名(木の記録の dir の隠し file — 閉包の表・完成の印と並ぶ)と、形の印(形を変えたら末尾の
;; 番号を上げる — 古い記録は読まず、訳を名乗って照らしへ回す)。
(setv RECORD-FILE ".doeff-bytecode-record.json")
(setv RECORD-TAG "doeff-cluster/bytecode-record/1")
;; 引き継ぎの hardlink と保存先の印の stat・utime を並べる thread の数(どれも CPU を使わず file system の往復を待つだけ — 約 3,500 本を
;; 親の 1 本で順に回すと、CPU の飽和した機体では往復の待ちが積もる)。
(setv CARRY-THREADS 16)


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


(defn #^ (| tuple None) kept-pyc [#^ str tree #^ str rel]  ; cannot be a defk: process の pool の子が呼ぶ照らし
  "木に既に在る source 1 つの .pyc が、今の source の hash と今の環境の macro の記録に合えば #(.pyc の中身 source の中身) を返すため
   (焼き直さずに残す — 中身は引き継ぎの記録の行の材料)。合わない・.pyc か source を読めない時は None(用意する)。照らし方は import の
   読みの口と同じ root の guard の bytecode_is_current(記録の macro の提供元は module 名から今の import の路で引き直す — prepare-path の
   後に呼ぶ)。照らしは pool の子が bake-one の頭で回す(前は親の 1 thread が約 3,460 本を順に照らし、静かな時で 3 秒・CPU の飽和時は
   約 9 秒かかった — 2026-11-24)。"
  (setv source (posixpath.join tree rel))
  (try
    (setv existing (.read-bytes (Path (own-pyc source)))
          data (.read-bytes (Path source)))
    (if (.bytecode-is-current (guard-module) source existing data) #(existing data) None)
    (except [OSError] None)))


(defn #^ bool current-pyc [#^ str tree #^ str rel]  ; cannot be a defk: root の版の doeff の macro を使わない道具の素の関数(頭の註)
  "木に既に在る source 1 つの .pyc が、今の source の hash と今の環境の macro の記録に合うか(kept-pyc が中身を返すか)。"
  (is-not (kept-pyc tree rel) None))


(defn #^ str records-dir [#^ (| str None) prefix #^ str tree]  ; cannot be a defk: 親が呼ぶ path の計算
  "木 1 つの焼きの記録の dir(worker/core/bake_plan の records-dir と同じ規則 — 置き場 prefix の下に木の絶対 path を写した dir・prefix が
   None なら木そのもの)。"
  (if (is prefix None) tree (posixpath.join prefix (.lstrip tree "/"))))


(defn #^ (| str None) entry-of [#^ (| str None) store #^ str source #^ bytes data #^ str name #^ CodeType code]  ; cannot be a defk: 子が呼ぶ素の関数
  "source の .pyc の code が入る保存先の code の entry の path(code_store の keep-code が印を進める file と同じ — 鍵の dir の下の
   <code_fingerprint>.code)。保存先を使わない回は None。"
  (when (is store None)
    (return None))
  (setv code-store (get sys.modules STORE-MODULE-NAME)
        key (.code-key code-store source data name hy.__version__ (or sys.implementation.cache-tag "") sys.flags.optimize))
  (posixpath.join (.entry-path code-store store key "") (+ (.code-fingerprint code-store code) code-store.CODE-SUFFIX)))


(defn #^ (| list None) record-row [#^ (| str None) store #^ str tree #^ str rel #^ str name #^ bytes data #^ bytes pyc]  ; cannot be a defk: 子が呼ぶ素の関数
  "木に置いた .pyc 1 つの引き継ぎの記録の行(record-text の註の形)を作るため — 依る macro の module(root の guard の
   bytecode_dependency_modules・判じられない物と古い guard は None)・保存先の entry の path・置いた .pyc の inode と大きさ。置いた .pyc を
   stat できない・code に戻せない時は None(行を持たない — 次の準備はその物を照らす)。"
  (setv source (posixpath.join tree rel)
        modules-of (getattr (guard-module) "bytecode_dependency_modules" None))
  (try
    (setv seen (os.stat (own-pyc source))
          code (marshal.loads (cut pyc PYC-HEAD-BYTES None)))
    (except [#(OSError EOFError ValueError TypeError)]
      (return None)))
  (when (not (isinstance code CodeType))
    (return None))
  (setv modules (if (callable modules-of) (modules-of source pyc) None))
  [(if (is modules None) None (sorted modules)) (entry-of store source data name code) seen.st-ino seen.st-size])


(defn #^ bool same-file [#^ str here #^ str there]  ; cannot be a defk: root の版の doeff の macro を使わない道具の素の関数(頭の註)
  "2 つの path が同じ file(同じ device の同じ inode)か — 準備が写し元の木から hardlink で写した source は、写し元の file と同じ file
   (中身が変わらない)。どちらかを読めなければ偽。"
  (try
    (os.path.samestat (os.stat here) (os.stat there))
    (except [OSError] False)))


(defn carry-pyc [#^ str tree #^ str source #^ str rel [#^ bool whole False]]  ; cannot be a defk: 焼く前に親の thread の pool が呼ぶ素の file の置き
  "新しい木 tree の source rel が写し元の木 source の rel と同じ中身なら、写し元の .pyc を tree の同じ置き場へ hardlink で置くため
   (答え = 置いた写し元の .pyc の stat — 写し元に .pyc が無い・置けない時は None で、その物は今までどおり保存先の道で用意する — 置き場が
   別の file system の時も)。同じ中身 = whole(木が写し元と同じ commit の木 — 頭の註 --same-commit)か、同じ file(same-file — 準備が
   写し元から hardlink で写した source)。読み専用の mount で置いた同じ commit の木は root ごとに device(st_dev)が違い、same-file が
   必ず偽になるので commit の同じさで決める(前は依存の repo の 563 本が毎回引き継がれず、依存の macro が変わった物として業務の木の
   全部が照らしへ落ちた — 2026-11-24)。別の名に link してから置き換える(写し元の .pyc と保存先の .pyc は書き換えない — R6)。既に同じ
   file が置かれていれば置き直さない。写し元の .pyc は写し元の root の置き場(--inherit-pycache-prefix)から引く。"
  (setv here (posixpath.join tree rel)
        origin (pyc-path (posixpath.join source rel) (get PYCACHE-PREFIXES "inherit"))
        target (own-pyc here)
        temporary (.format "{}.{}.{}.carry" target (os.getpid) (threading.get-ident)))
  (when (not (or whole (same-file here (posixpath.join source rel))))
    (return None))
  (try
    (setv seen (os.stat origin))
    (except [OSError]
      (return None)))
  (when (and (os.path.lexists target) (os.path.samestat (os.lstat target) seen))
    (return seen))
  (try
    (os.makedirs (posixpath.dirname target) :exist-ok True)
    (os.link origin temporary)
    (os.replace temporary target)
    seen
    (except [OSError]
      (when (os.path.lexists temporary)
        (os.unlink temporary))
      None)))


;; --- 引き継ぎの記録 -----------------------------------------------------------------------------
;; 完成した root の木ごとに、置いた .pyc 1 つ 1 行の記録を記録の dir(records-dir — 閉包の表と同じ dir)に残す(RECORD-FILE)。行 =
;; [依る macro の module の名の列か null・保存先の code の entry の path か null・.pyc の inode・.pyc の大きさ]。次の準備は、写し元と同じ
;; 中身の source(同じ file か同じ commit の木 — carry-pyc)から置いた .pyc の行が在り、置いた .pyc が行の inode と大きさのままなら、
;; .pyc と source を読まず marshal.loads もせず、行の module と changed の交わりだけで照らさずに残すかを決め(trust-of)、保存先の印も
;; 行の entry の path を直に stat・utime する(keep-mark)。前は残す物ごとに親の 1 thread が .pyc と source を全量読み、頭を組み、
;; marshal.loads で記録を読み直し(約 3,520 本で静かな時 6.1 秒・CPU の飽和時 18〜25 秒)、印を進める 1 時間ごとの回はさらに 3 度目の
;; 読みと marshal.loads を足した(+6 秒以上 — 2026-11-24)。行が無い・読めない写し元(記録を書く前の版の root など)の物は、訳と本数を
;; 引き継ぎの行に名乗って pool の子の照らし(bake-one の頭の kept-pyc)へ回す — 親の 1 thread の読み戻しへは落とさない。

(defn #^ str record-text [#^ dict rows]  ; cannot be a defk: 焼いた後に親が呼ぶ素の綴り
  "木 1 つの引き継ぎの記録の行(相対 path → 行)を記録の file の中身にするため(Hy の版と cache の印を載せる — 違う版の記録は読まない)。"
  (json.dumps {"tag" RECORD-TAG "hy" hy.__version__ "cacheTag" (or sys.implementation.cache-tag "") "rows" rows}
              :ensure-ascii False :sort-keys True))


(defn #^ bool record-row-shaped [row]  ; cannot be a defk: 親が呼ぶ素の形の検め
  "記録の 1 行が record-text の註の形か(壊れた行は使わない)。"
  (and (isinstance row list) (= (len row) 4)
       (or (is (get row 0) None) (and (isinstance (get row 0) list) (all (gfor m (get row 0) (isinstance m str)))))
       (or (is (get row 1) None) (isinstance (get row 1) str))
       (isinstance (get row 2) int) (isinstance (get row 3) int)))


(defn #^ tuple read-record [#^ str path]  ; cannot be a defk: 焼く前に親が呼ぶ素の読み
  "写し元の木の引き継ぎの記録の file を読むため。答え = #(相対 path → 行 の dict か None 使えない訳か None)。訳 = 無い(記録を書く前の
   版の写し元)・読めない・壊れている・版が違う(Hy の版か cache の印)。"
  (try
    (setv text (.read-text (Path path) :encoding "utf-8"))
    (except [FileNotFoundError]
      (return #(None "記録が無い")))
    (except [error OSError]
      (return #(None (.format "記録を読めない({})" (. (type error) __name__))))))
  (try
    (setv parsed (json.loads text))
    (except [ValueError]
      (return #(None "記録が壊れている"))))
  (cond
    (not (and (isinstance parsed dict) (= (.get parsed "tag") RECORD-TAG) (isinstance (.get parsed "rows") dict)))
      #(None "記録が壊れている")
    (or (!= (.get parsed "hy") hy.__version__) (!= (.get parsed "cacheTag") (or sys.implementation.cache-tag "")))
      #(None "記録の版が違う")
    (not (all (gfor #(k v) (.items (get parsed "rows")) (and (isinstance k str) (record-row-shaped v)))))
      #(None "記録が壊れている")
    True
      #((get parsed "rows") None)))


(defn #^ (| str None) write-record [#^ str path #^ str text]  ; cannot be a defk: 焼いた後に親が呼ぶ素の書き
  "引き継ぎの記録の file を、一時の file に書いてから置き換えるため(記録の dir が無ければ作る)。答え = 書けなかった理由か None。"
  (setv temporary (.format "{}.{}.tmp" path (os.getpid)))
  (try
    (os.makedirs (posixpath.dirname path) :exist-ok True)
    (.write-text (Path temporary) text :encoding "utf-8")
    (os.replace temporary path)
    None
    (except [error OSError]
      (when (os.path.lexists temporary)
        (os.unlink temporary))
      (.format "引き継ぎの記録を書けない(次の準備はこの木の .pyc を照らす): {}: {}" path error))))


(defn #^ str trust-of [row seen #^ frozenset changed]  ; cannot be a defk: 親が呼ぶ素の判断
  "写し元から置いた .pyc 1 つを照らさずに残せるかを、写し元の記録の行 row(None = 行が無い)と置いた写し元の .pyc の stat seen と
   changed から決めるため(.pyc と source は読まない)。答え = \"trusted\"(残す)・\"checked\"(依る module が変わった・記録の module で
   判じられない — 照らす)・\"no-row\"(行が無い — 照らす)・\"moved\"(写し元の .pyc が記録の後に置き換わった — 照らす)。"
  (cond
    (is row None) "no-row"
    (or (!= (get row 2) seen.st-ino) (!= (get row 3) seen.st-size)) "moved"
    (is (get row 0) None) "checked"
    (& (frozenset (get row 0)) changed) "checked"
    True "trusted"))


(defn #^ tuple keep-mark [#^ (| str None) store #^ str tree #^ str rel #^ str name #^ (| str None) entry]  ; cannot be a defk: 照らさずに残した物ごとに親の thread の pool が呼ぶ素の関数
  "照らさずに残した引き継ぎの .pyc の保存先の印を進めるため(R3c — 印が進まないと、使い続ける entry を掃除が 7 日で消す・R3b)。.pyc の
   時刻が code_store の TOUCH-AFTER-SECONDS より新しければ何もしない(続く root の準備は stat 1 回で済む)。古ければ .pyc の時刻を今に
   し(保存先の .pyc は R6 で木の .pyc と同じ file)、code の entry は記録の path(entry)を直に stat し、古ければ時刻を今にする。entry が
   記録に無い・保存先から消えている時だけ、.pyc と source を読み code_store の keep-code で印を進めるか足し直す(読み直し)。答え =
   #(印を進められなかった理由か None 読み直したか)。"
  (when (is store None)
    (return #(None False)))
  (setv code-store (get sys.modules STORE-MODULE-NAME)
        source (posixpath.join tree rel)
        cache (own-pyc source)
        after (* code-store.TOUCH-AFTER-SECONDS 1000000000))
  (try
    (setv at (. (os.stat cache) st-mtime-ns))
    (when (< (- (time.time-ns) at) after)
      (return #(None False)))
    (os.utime cache)
    (except [error OSError]
      (return #((.format "引き継いだ .pyc の保存先の印を進められない: {}" error) False))))
  (when (is-not entry None)
    (try
      (setv used (. (os.stat entry) st-mtime-ns))
      (when (>= (- (time.time-ns) used) after)
        (os.utime entry))
      (return #(None False))
      (except [FileNotFoundError]
        None)
      (except [error OSError]
        (return #((.format "引き継いだ .pyc の保存先の印を進められない: {}" error) False)))))
  (try
    (setv pyc (.read-bytes (Path cache))
          data (.read-bytes (Path source)))
    (except [error OSError]
      (return #((.format "引き継いだ .pyc の保存先の印を進められない: {}" error) True))))
  (setv body (cut pyc PYC-HEAD-BYTES None)
        key (.code-key code-store source data name hy.__version__ (or sys.implementation.cache-tag "") sys.flags.optimize))
  #((.keep-code code-store store key (marshal.loads body) body) True))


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


(defn #^ tuple bake-one [#^ (| str None) store share #^ bool look-only #^ str tree #^ str rel #^ str name]  ; cannot be a defk: process の pool の子が素の関数として呼ぶ
  "焼く物 1 つを用意し、#(結果 理由 引き継ぎの記録の行か None) を返すため(行は placed-row — 次の準備が照らさずに引き継ぐ材料)。
   結果 = \"reused\"(木に既に在る .pyc が今の source と macro に合う — 保存先を引かずに残した)・
   \"stored\"(保存先の code から .pyc を置いた — 置き方の理由は place-pyc)・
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
  (setv #(result reason) (bake-one-placed store share look-only tree rel name))
  #(result reason (placed-row store tree rel name result)))


(defn #^ (| list None) placed-row [#^ (| str None) store #^ str tree #^ str rel #^ str name #^ str result]  ; cannot be a defk: pool の子が呼ぶ素の関数
  "bake-one が .pyc を置いた(残した)物の引き継ぎの記録の行を、置いた .pyc と source を読んで作るため(record-row — pool の子で並べて
   回る)。置いていない物(failed・missed)と読めない物は None。"
  (when (not-in result #("stored" "fetched" "rebuilt" "reused"))
    (return None))
  (setv source (posixpath.join tree rel))
  (try
    (setv pyc (.read-bytes (Path (own-pyc source)))
          data (.read-bytes (Path source)))
    (except [OSError]
      (return None)))
  (record-row store tree rel name data pyc))


(defn #^ tuple bake-one-placed [#^ (| str None) store share #^ bool look-only #^ str tree #^ str rel #^ str name]  ; cannot be a defk: process の pool の子が素の関数として呼ぶ
  "bake-one の #(結果 理由) を決めるため(bake-one の註)。木に既に在る .pyc が今の source と macro に合えば(kept-pyc — 引き継いで照らしに
   回った物・同じ commit の木を hardlink で写した root)保存先を引かずに \"reused\"。"
  (when (is-not (kept-pyc tree rel) None)
    (return #("reused" None)))
  (setv source (posixpath.join tree rel))
  (try
    (with [f (open source "rb")] (setv data (.read f)))
    (except [error OSError]
      (return #("failed" (str error)))))   ; 読めない source の文は file の効果の断りと同じ形(OSError の文)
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
      (return #("stored" (joined-reasons (place-pyc store source (.data-pyc code-store head found)) shared-problem))))
    ;; 機体の保存先に合う code が無い — ほかの機体が焼いて分け合う保存先へ置いた code を取り寄せる(照らしは機体の保存先と同じ current)。
    (when sharing
      (setv #(shared fetch-reason) (shared-entry share store key current))
      (when (is-not shared None)
        (return #("fetched" (joined-reasons fetch-reason (place-pyc store source (.data-pyc code-store head shared))))))))
  (when look-only
    (return #("missed" fetch-reason)))
  (setv #(compiled reason) (compiled-pyc name source data))
  (when (is compiled None)
    (return #("failed" reason)))
  (setv placed (place-pyc store source compiled))
  ;; entry の中身は焼いた .pyc の頭の後ろの bytes そのもの — 次の root が entry から置く .pyc が今置いた .pyc と同じ bytes になり、保存先の
  ;; 1 つの file を分け合う(marshal し直すと bytes が変わり得る)。
  (setv body (cut compiled PYC-HEAD-BYTES None)
        code (marshal.loads body))
  (setv problem (if (is key None) None (.add-code code-store store key code body)))
  ;; 焼いたらすぐ分け合う保存先へ置く — 同じ root を同時に準備している機体が、この後の取り寄せで同じ物を焼かない。
  (setv shared-problem (if (and sharing (is (get SHARE-DOWN "reason") None)) (published share key code body) None))
  #("rebuilt" (joined-reasons fetch-reason problem placed shared-problem)))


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
  "work を 1 回り用意し、work の順の one の答えの列を返すため(jobs が 1 か 1 本だけならこの process で順に・それ以外は pool で)。
   2 本以上をこの process で順に回す時と、pool を起こせない時(fork できない等 — その時もこの process で順に回す)は、訳と本数を
   stderr の 1 行で名乗る(黙って 1 本の process に落ちない — 呼び手の入口が準備の記録へ出す)。"
  (when (and (<= jobs 1) (> (len work) 1))
    (print (.format "並べずにこの process で順に用意する: 訳=並列数が 1 本数={}" (len work)) :file sys.stderr :flush True))
  (if (or (<= jobs 1) (<= (len work) 1))
      (serial-results work one progress)
      (try
        (pooled work jobs paths one progress)
        (except [error OSError]
          (print (.format "並べずにこの process で順に用意する: 訳=pool を起こせない({}) 本数={}" error (len work))
                 :file sys.stderr :flush True)
          (serial-results work one progress)))))


(defn #^ tuple serial-results [#^ tuple work one #^ (| str None) progress]  ; cannot be a defk: pool を使わない素の回し
  "work をこの process で順に用意し、work の順の one の答えの列を返すため(pass-results)。"
  (tuple (gfor #(tree rel name) work
               :setv result (one tree rel name)
               :do (mark-progress progress)
               result)))


(defn #^ int fetch-jobs [#^ int jobs]  ; cannot be a defk: 焼く前に親が呼ぶ素の関数
  "1 回り目(焼かずに書くだけ)の process の数を、焼く並列数 jobs から決めるため(FETCH-JOBS-PER-JOB の註)。jobs が 1 なら 1(memory の
   空きが子 1 本も入れない時 — 並べない)。"
  (if (<= jobs 1) 1 (min FETCH-JOBS-CEILING (* jobs FETCH-JOBS-PER-JOB))))


(defn #^ tuple threaded [f #^ tuple args]  ; cannot be a defk: 親が file system の往復を並べる素の関数
  "args(引数の組の列)ごとの f の答えを、CARRY-THREADS 本の thread で並べて args の順に返すため(CARRY-THREADS の註)。"
  (if (<= (len args) 1)
      (tuple (gfor a args (f #* a)))
      (with [pool (ThreadPoolExecutor :max-workers (min CARRY-THREADS (len args)))]
        (tuple (.map pool (fn [a] (f #* a)) args)))))


(defn #^ tuple carry [#^ tuple items #^ dict inherits #^ frozenset changed #^ (| str None) store
                      #^ frozenset whole #^ dict records]  ; cannot be a defk: 焼く前に親が呼ぶ素の関数
  "写し元の木の在る木の items(#(木の path 相対 path module 名) の列)に、写し元の .pyc を置き(carry-pyc)、照らさずに残せる物
   (trust-of — 写し元の引き継ぎの記録の行で決める)の保存先の印を進めるため(頭の註 --inherit)。inherits = 木の path → 写し元の木の
   path(--inherit)・whole = 写し元と同じ commit の木の path(--same-commit)・records = 木の path → 写し元の記録の #(行の dict か None
   使えない訳か None)(read-record)。hardlink と印は thread で並べる(threaded)。答え = #(items と同じ順の、照らさずに残す物の記録の
   行か None の列 置いた数 照らしに回った数 記録で決められず照らしに回った物の 訳 → 本数 の dict 印を進められなかった理由の列
   印で .pyc を読み直した数 写し元から置けなかった数 引き継ぎの合計秒 hardlink の秒 照らし省略の判定の秒 保存先の印の秒)。"
  (setv t0 (time.monotonic)
        seens (threaded (fn [tree rel]
                          (setv source (.get inherits tree))
                          (if (is source None) None (carry-pyc tree source rel (in tree whole))))
                        (tuple (gfor #(tree rel _) items #(tree rel))))
        t1 (time.monotonic)
        verdicts (tuple (gfor #(#(tree rel _) seen) (zip items seens)
                              (if (is seen None)
                                  None
                                  (do (setv #(rows why) (get records tree))
                                      (if (is rows None)
                                          #(why None)
                                          (do (setv row (.get rows rel))
                                              #((trust-of row seen changed) row)))))))
        trusted (tuple (gfor v verdicts (if (and (is-not v None) (= (get v 0) "trusted")) (get v 1) None)))
        reread {}
        t2 (time.monotonic))
  (for [v verdicts]
    (when (and (is-not v None) (not-in (get v 0) #("trusted" "checked")))
      (setv (get reread (get v 0)) (+ (.get reread (get v 0) 0) 1))))
  (setv marks (threaded (fn [tree rel name entry] (keep-mark store tree rel name entry))
                        (tuple (gfor #(item row) (zip items trusted) :if (is-not row None) #(#* item (get row 1)))))
        t3 (time.monotonic)
        carried (sum (gfor s seens :if (is-not s None) 1))
        uncarried (sum (gfor #(#(tree _ _) s) (zip items seens) :if (and (is s None) (in tree inherits)) 1)))
  #(trusted carried (- carried (sum (gfor r trusted :if (is-not r None) 1))) reread
    (tuple (gfor #(m _) marks :if m m)) (sum (gfor #(_ slow) marks :if slow 1)) uncarried
    (- t3 t0) (- t1 t0) (- t2 t1) (- t3 t2)))


(defn #^ str reread-text [#^ dict reread]  ; cannot be a defk: 親が呼ぶ素の綴り
  "記録で決められず照らしに回った物の 訳 → 本数 を、引き継ぎの行の 1 欄(空白を含まない — 訳:本数 を , で並べる・無ければ -)にするため。
   訳 = no-row(写し元の記録に行が無い)・moved(写し元の .pyc が記録の後に置き換わった)・記録の file を使えない訳(read-record)。"
  (if reread
      (.join "," (gfor #(why n) (sorted (.items reread)) (.format "{}:{}" (.replace why " " "_") n)))
      "-"))


(defn #^ tuple bake [#^ tuple items #^ int jobs #^ tuple paths #^ (| str None) store #^ (| str None) progress share
                     #^ dict inherits #^ frozenset changed #^ float [init-s 0.0] #^ frozenset [whole (frozenset)]]  ; cannot be a defk: process の pool を回す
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
   inherits・changed = 写し元の木と、写し元から変わった module(頭の註 --inherit — carry)。whole = 写し元と同じ commit の木の path
   (頭の註 --same-commit)。写し元から置いた .pyc のうち、写し元の引き継ぎの記録で照らさずに残せる物は読まずに残し、残りは pool の子が
   照らす(bake-one の頭 — 合えば焼かずに残した物の列に入る)。置いた数と照らさずに残した数と、記録で決められなかった訳と本数と、内訳の
   秒は stderr で名乗る。用意し終えたら、木ごとの引き継ぎの記録を記録の dir へ書く(次の準備の写し元になる — 書けなければ理由を名乗る)。"
  (prepare-path paths)
  (setv check-start (time.monotonic)
        records (dfor #(tree source) (.items inherits)
                      tree (read-record (posixpath.join (records-dir (get PYCACHE-PREFIXES "inherit") source) RECORD-FILE))))
  (setv #(trusted carried checked-count reread carry-problems mark-reread uncarried carry-s link-s trust-s mark-s)
        (carry items inherits changed store whole records)
        check-s (- (time.monotonic) check-start carry-s)
        work (tuple (gfor #(i t) (zip items trusted) :if (is t None) i))
        trusted-count (- carried checked-count))
  (when inherits
    (print (.format (+ "写し元の木から引き継いだ .pyc: carried={} trusted={} checked={} carry_s={:.2f} (link={:.2f} trust={:.2f} mark={:.2f})"
                       " reread={} reread_why={} mark_reread={} uncarried={} same_commit_trees={}")
                    carried trusted-count checked-count carry-s link-s trust-s mark-s
                    (sum (.values reread)) (reread-text reread) mark-reread uncarried (len (& whole (frozenset inherits))))
           :file sys.stderr :flush True)
    (for [#(tree #(rows why)) (sorted (.items records))]
      (when (is rows None)
        (print (.format "写し元の引き継ぎの記録を使えない(この木の引き継いだ .pyc は pool の子が照らす): {}: {}" tree why)
               :file sys.stderr :flush True))))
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
  (setv record-start (time.monotonic)
        unrecorded (written-records items trusted work results)
        record-s (- (time.monotonic) record-start))
  (print (.format "焼きの内訳: init_s={:.2f} carry_s={:.2f} (link={:.2f} trust={:.2f} mark={:.2f}) check_s={:.2f} pool_s={:.2f} (fetch={:.2f} bake={:.2f}) record_s={:.2f} work={}"
                  init-s carry-s link-s trust-s mark-s check-s pool-s fetch-s bake-s record-s (len work))
         :file sys.stderr :flush True)
  ;; 保存先を使えなかった理由は、1 回り目で焼かずに返した物の理由(取り寄せの断り)も残す。焼けなかった理由は焼けなかった物の列に載る。
  #((tuple (gfor #(item result) (zip work results) :if (= (get result 0) "failed") #((get item 0) (get item 1) (get result 1))))
    (tuple (gfor #(item result) (zip work results) :if (= (get result 0) "stored") #((get item 0) (get item 1))))
    (+ (tuple (gfor #(i t) (zip items trusted) :if (is-not t None) #((get i 0) (get i 1))))
       (tuple (gfor #(item result) (zip work results) :if (= (get result 0) "reused") #((get item 0) (get item 1)))))
    (tuple (sorted (| (sfor r (+ first-results results) :if (and (!= (get r 0) "failed") (get r 1)) (get r 1))
                      (set carry-problems)
                      (set unrecorded))))
    (tuple (gfor #(item result) (zip work results) :if (= (get result 0) "fetched") #((get item 0) (get item 1))))))


(defn #^ tuple written-records [#^ tuple items #^ tuple trusted #^ tuple work #^ tuple results]  ; cannot be a defk: 焼いた後に親が呼ぶ素の関数
  "木ごとの引き継ぎの記録を、この回の置き場の記録の dir へ書くため(record-text の註)— 行 = 照らさずに残した物は写し元の行のまま、
   pool の子が用意した物は子の作った行(bake-one の答えの 3 つ目)。答え = 書けなかった理由の列。"
  (setv rows {})
  (for [#(#(tree rel _) row) (zip items trusted)]
    (setv (get (.setdefault rows tree {}) rel) row))
  (for [#(#(tree rel _) result) (zip work results)]
    (setv tree-rows (.setdefault rows tree {}))
    (if (is-not (get result 2) None)
        (setv (get tree-rows rel) (get result 2))
        (.pop tree-rows rel None)))
  (tuple (gfor #(tree tree-rows) (sorted (.items rows))
               :setv problem (write-record (posixpath.join (records-dir (get PYCACHE-PREFIXES "own") tree) RECORD-FILE)
                                           (record-text (dfor #(rel row) (.items tree-rows) :if (is-not row None) rel row)))
               :if (is-not problem None)
               problem)))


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
  (.add-argument parser "--same-commit" :action "append" :metavar "TREE"
                 :help "写し元の木と同じ commit の木(全部の source を写し元と同じ中身と扱う — 頭の註)")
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
        (bake items args.jobs (tuple (or args.path [])) args.store args.progress share inherits changed (- (time.monotonic) main-started)
              (frozenset (or args.same-commit []))))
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
